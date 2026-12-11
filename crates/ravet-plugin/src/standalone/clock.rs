//! A clock-driven null device: processing without an audio device
//! ([decision 0310]).
//!
//! [`ClockStream`] runs a [`Processor<f32>`] on its own thread at a chosen
//! sample rate and block size, paced by the monotonic clock, and discards the
//! audio. Everything else a processor does still happens: MIDI in and out,
//! meters and editor feedback. The standalone runner offers it as the
//! [`CLOCK_OUTPUT_ID`] output when [`RunnerOptions::internal_clock`] is set, and
//! applications without a window can start one themselves around an
//! [`Engine`]:
//!
//! ```rust,ignore
//! use ravet_plugin::standalone::{Engine, RunnerShared, clock::{ClockConfig, ClockStream}};
//! let shared = RunnerShared::<MyPlugin>::new()?;
//! // Stereo product; no MIDI inputs or outputs.
//! let engine = Engine::new(shared.clone(), vec![0, 1], Vec::new(), Vec::new(), None)?;
//! let clock = ClockStream::start(engine, ClockConfig::new(48000, 256, 2)?)?;
//! std::thread::sleep(std::time::Duration::from_secs(1));
//! println!("{:?}", clock.statistics());
//! clock.stop();
//! ```
//!
//! Timing: block `n` is due `n * frames / sample_rate` seconds after the start,
//! computed from the block count so the schedule does not drift. The thread
//! sleeps until each deadline, so blocks start within the operating system's
//! sleep granularity (typically about a millisecond) of it; the thread has no
//! real-time priority. A block that runs late is followed immediately by the
//! next one until the schedule is met again; after a stall of more than
//! [`MAXIMUM_LAG_BLOCKS`] blocks the schedule restarts from the current time
//! instead of catching up in a burst ([`ClockStatistics::resyncs`]).
//!
//! [decision 0310]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0310-standalone-headless.md
//! [`RunnerOptions::internal_clock`]: super::RunnerOptions::internal_clock
//! [`Engine`]: super::Engine
use ravet_device::PreparedOutput;
use ravet_foundation::Processor;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

type Error = Box<dyn std::error::Error>;

/// The settings popup's output ID for the internal clock.
pub const CLOCK_OUTPUT_ID: &str = "ravet:internal-clock";
/// Sample rates the internal clock offers.
pub const CLOCK_RATES: [u32; 4] = [44100, 48000, 88200, 96000];
/// Block sizes the internal clock offers; 0 in a start request means 512.
pub const CLOCK_BUFFERS: [u32; 8] = [32, 64, 128, 256, 512, 1024, 2048, 4096];
/// The block size used when a start request leaves it to the device.
pub const CLOCK_DEFAULT_BUFFER: u32 = 512;
/// Blocks the clock may fall behind before it restarts its schedule.
pub const MAXIMUM_LAG_BLOCKS: u64 = 8;
/// Longest single sleep, so [`ClockStream::stop`] returns promptly.
const MAXIMUM_SLEEP: Duration = Duration::from_millis(5);

/// Rate, block size and channel count of a [`ClockStream`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockConfig {
    sample_rate: u32,
    frames: u32,
    channels: usize,
}

impl ClockConfig {
    /// 8,000..=192,000 Hz, 1..=4,096 frames per block and 1..=64 channels.
    pub fn new(sample_rate: u32, frames: u32, channels: usize) -> Result<Self, Error> {
        if !(8000..=192_000).contains(&sample_rate) {
            return Err("The internal clock needs a rate of 8,000 to 192,000 Hz".into());
        }
        if !(1..=4096).contains(&frames) {
            return Err("The internal clock needs 1 to 4,096 frames per block".into());
        }
        if !(1..=64).contains(&channels) {
            return Err("The internal clock needs 1 to 64 channels".into());
        }
        Ok(Self {
            sample_rate,
            frames,
            channels,
        })
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn frames(&self) -> u32 {
        self.frames
    }
    pub fn channels(&self) -> usize {
        self.channels
    }
    /// The time one block covers.
    pub fn period(&self) -> Duration {
        Duration::from_nanos(
            (u64::from(self.frames) * 1_000_000_000).div_ceil(u64::from(self.sample_rate)),
        )
    }
}

/// When each block is due: block `n` at `start + n * frames / rate`, without
/// accumulated rounding. Pure, so its timing is testable without sleeping.
#[derive(Clone, Copy, Debug)]
pub struct BlockSchedule {
    start: Instant,
    sample_rate: u32,
    frames: u32,
    /// Blocks rendered since `start`.
    blocks: u64,
    resyncs: u64,
}

impl BlockSchedule {
    /// A schedule whose first block is due at `start`.
    pub fn new(start: Instant, config: ClockConfig) -> Self {
        Self {
            start,
            sample_rate: config.sample_rate,
            frames: config.frames,
            blocks: 0,
            resyncs: 0,
        }
    }
    fn at(&self, blocks: u64) -> Instant {
        let nanos = u128::from(blocks) * u128::from(self.frames) * 1_000_000_000
            / u128::from(self.sample_rate);
        self.start + Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
    }
    /// When the next block is due.
    pub fn deadline(&self) -> Instant {
        self.at(self.blocks)
    }
    /// Record a rendered block at `now`. When `now` is more than
    /// [`MAXIMUM_LAG_BLOCKS`] blocks past the next deadline, the schedule
    /// restarts at `now` (counted in [`Self::resyncs`]).
    pub fn advance(&mut self, now: Instant) {
        self.blocks += 1;
        if now > self.at(self.blocks + MAXIMUM_LAG_BLOCKS) {
            self.start = now;
            self.blocks = 0;
            self.resyncs += 1;
        }
    }
    /// Times the schedule restarted after a stall.
    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }
}

/// Counters of a running [`ClockStream`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClockStatistics {
    /// Blocks rendered.
    pub blocks: u64,
    /// Frames rendered.
    pub frames: u64,
    /// Schedule restarts after stalls longer than [`MAXIMUM_LAG_BLOCKS`].
    pub resyncs: u64,
}

#[derive(Default)]
struct Counters {
    blocks: AtomicU64,
    frames: AtomicU64,
    resyncs: AtomicU64,
}

/// One block: render into the prepared buffer and advance the schedule.
/// Allocates nothing (tested).
pub(super) fn tick<P: Processor<f32>>(
    output: &mut PreparedOutput<P>,
    buffer: &mut [f32],
    schedule: &mut BlockSchedule,
    now: Instant,
) {
    output.render(buffer);
    schedule.advance(now);
}

/// A processor running on the internal clock; stops when dropped.
pub struct ClockStream {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    counters: Arc<Counters>,
    config: ClockConfig,
}

impl ClockStream {
    /// Prepare `processor` for `config` on the calling thread (so a prepare
    /// error is returned here), then run it on a new thread until
    /// [`Self::stop`] or drop. The rendered audio is discarded.
    pub fn start<P: Processor<f32> + Send + 'static>(
        processor: P,
        config: ClockConfig,
    ) -> Result<Self, Error> {
        let frames = config.frames as usize;
        let mut output =
            PreparedOutput::new(processor, config.sample_rate, config.channels, frames)
                .map_err(|error| format!("The product could not be prepared: {error:?}"))?;
        let mut buffer = vec![0.0f32; frames * config.channels];
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(Counters::default());
        let thread = std::thread::Builder::new()
            .name("ravet-internal-clock".into())
            .spawn({
                let (stop, counters) = (stop.clone(), counters.clone());
                move || {
                    let mut schedule = BlockSchedule::new(Instant::now(), config);
                    while !stop.load(Ordering::Acquire) {
                        let now = Instant::now();
                        let deadline = schedule.deadline();
                        if now < deadline {
                            std::thread::sleep((deadline - now).min(MAXIMUM_SLEEP));
                            continue;
                        }
                        tick(&mut output, &mut buffer, &mut schedule, Instant::now());
                        counters.blocks.fetch_add(1, Ordering::Relaxed);
                        counters
                            .frames
                            .fetch_add(u64::from(config.frames), Ordering::Relaxed);
                        counters
                            .resyncs
                            .store(schedule.resyncs(), Ordering::Relaxed);
                    }
                    // Deactivates the processor on this thread, as a device
                    // stream does when it stops.
                    drop(output.into_processor());
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            counters,
            config,
        })
    }
    pub fn config(&self) -> ClockConfig {
        self.config
    }
    pub fn statistics(&self) -> ClockStatistics {
        ClockStatistics {
            blocks: self.counters.blocks.load(Ordering::Relaxed),
            frames: self.counters.frames.load(Ordering::Relaxed),
            resyncs: self.counters.resyncs.load(Ordering::Relaxed),
        }
    }
    /// Stop the clock and wait for its thread, which deactivates and drops
    /// the processor.
    pub fn stop(mut self) {
        self.join();
    }
    fn join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ClockStream {
    fn drop(&mut self) {
        self.join();
    }
}
