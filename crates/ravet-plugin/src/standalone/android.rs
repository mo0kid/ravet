//! The standalone runner on Android ([decision 0316]), feature `android`.
//!
//! An Android application is a Java process, so the runner is a shared
//! library loaded by a small Java shell (`templates/android`, packaged by
//! `scripts/build-android.py`). The product crate exports the shell's native
//! methods with [`export_android!`](crate::export_android); they drive an
//! [`AndroidRunner`]:
//!
//! - **Audio.** [`AndroidRunner::start_audio`] opens the default output of
//!   cpal's AAudio host (f32, stereo, AAudio's default performance mode:
//!   cpal requests low latency only with its `realtime` feature, which is not
//!   enabled) at the
//!   rate the shell reads from `AudioManager` and runs the same [`Engine`] as
//!   the desktop runner: the product's processor wrapped as in the plug-in
//!   exports, at the product's declared precision. The callback is
//!   ravet-device's [`PreparedOutput`], which splits device callbacks into
//!   blocks of at most [`MAXIMUM_FRAMES`]; a panic
//!   silences the stream for good.
//! - **MIDI input.** The shell finds and opens MIDI devices with
//!   `MidiManager` (byte-stream devices, and on Android 13 and later UMP
//!   devices) and passes each `MidiDevice` to native code, which reads it
//!   with the NDK AMidi API (`ravet_midi_device::AMidiInput`). The receivers
//!   join the running engine without stopping it
//!   ([`AndroidRunner::add_midi_input`]). UMP packets go through the same
//!   routing and note-model conversion as on the desktop
//!   ([`route_ump`](super::route_ump)); MIDI 1.0 bytes are framed first
//!   (`ravet_midi_device::MidiByteFramer`). Android chooses the transport per
//!   device, so a MIDI 1.0 device gives MIDI 1.0 input (the fallback) and a
//!   UMP device gives UMP whatever the product's note model; a `Midi1`
//!   product loses MIDI 2.0 channel voice packets from a UMP MIDI 2.0 device.
//! - **Editor.** The shell shows the product's editor page (or the
//!   [generated parameter page](super::generic_page)) in an Android
//!   `WebView`, served from `https://editor.ravet.invalid/` with the product's
//!   assets, and relays the [editor protocol](crate::editor):
//!   [`AndroidRunner::message`] takes the page's messages and
//!   [`AndroidRunner::snapshot`] is polled for messages to the page.
//! - **State** is loaded when the runner is created and saved by
//!   [`AndroidRunner::save`] (the shell calls it when the activity stops)
//!   and on drop, in the application's private files directory.
//!
//! Limits: no audio input, no MIDI output, no device or MIDI port selection
//! (the default output; every MIDI device output port the shell opens), no
//! auxiliary buses, and no settings popup: Android routes audio itself. The
//! runner's logic builds and is tested on any host; only the JNI entry points
//! and AMidi are Android-only.
//!
//! [decision 0316]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0316-android-standalone-runner.md
use super::{
    Engine, Error, MAXIMUM_FRAMES, MAXIMUM_MIDI_INPUTS, RunnerShared, StandaloneKernel,
    generic_page,
    live_midi::{FIRST_LIVE_KEY, Input, InputChange, InputControl},
    load, save, selected_channels,
};
use crate::{PluginExport, editor_bridge::Bridge};
use ravet_device::{
    PreparedOutput,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait, StreamTrait},
    },
};
use ravet_midi_device::{MidiReceiver, UmpReceiver};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
};

#[cfg(target_os = "android")]
#[doc(hidden)]
#[allow(unsafe_code)]
pub mod jni;

/// The origin the shell serves the editor page and its assets from.
pub const EDITOR_ORIGIN: &str = "https://editor.ravet.invalid/";
/// Output channels the runner opens; phones and tablets mix to stereo.
pub const OUTPUT_CHANNELS: u16 = 2;
/// Sample rates the runner accepts from the shell.
pub const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8000..=192_000;

/// The receiving end of a MIDI input the shell opened.
pub enum AndroidMidiReceiver {
    /// MIDI 1.0 messages, framed from a byte-stream device.
    Midi(MidiReceiver),
    /// Universal MIDI Packets from a UMP device (Android 13 and later).
    Ump(UmpReceiver),
}

/// A native MIDI connection the runner keeps open while its receiver is in
/// the engine; dropping it disconnects. Dropped on the thread that removes
/// the input or stops audio.
pub trait MidiConnection: Send {
    /// Reads with data so far, for the status line; 0 when unknown.
    fn reads(&self) -> u64 {
        0
    }
}

impl MidiConnection for () {}

/// Audio callback counters, sampled with relaxed loads.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioStatistics {
    /// Device callbacks so far.
    pub callbacks: u64,
    /// Frames rendered so far.
    pub frames: u64,
    /// Callbacks whose output was not silent.
    pub audible_callbacks: u64,
    /// Largest absolute sample of the latest callback.
    pub peak: f32,
    /// Stream errors cpal reported.
    pub errors: u64,
    /// Callbacks that panicked (the stream then stays silent).
    pub panics: u64,
}

#[derive(Default)]
struct Counters {
    callbacks: AtomicU64,
    frames: AtomicU64,
    audible: AtomicU64,
    peak: AtomicU32,
    errors: AtomicU64,
    panics: AtomicU64,
}

impl Counters {
    fn snapshot(&self) -> AudioStatistics {
        AudioStatistics {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            audible_callbacks: self.audible.load(Ordering::Relaxed),
            peak: f32::from_bits(self.peak.load(Ordering::Relaxed)),
            errors: self.errors.load(Ordering::Relaxed),
            panics: self.panics.load(Ordering::Relaxed),
        }
    }
}

struct Audio {
    stream: cpal::Stream,
    control: InputControl,
    counters: Arc<Counters>,
    sample_rate: u32,
}

struct OpenMidi {
    key: u32,
    name: String,
    ump: bool,
    connection: Box<dyn MidiConnection>,
}

/// The product on Android: shared instance, editor bridge, audio stream and
/// MIDI inputs. Owned by the shell's main thread. See the
/// [module documentation](self).
pub struct AndroidRunner<P: PluginExport, K: StandaloneKernel<P::Processor> = crate::Kernel<0>> {
    shared: Arc<RunnerShared<P>>,
    bridge: Bridge<Arc<RunnerShared<P>>>,
    page: String,
    state_path: Option<PathBuf>,
    audio: Option<Audio>,
    inputs: Vec<OpenMidi>,
    next_key: u32,
    status: String,
    kernel: std::marker::PhantomData<fn() -> K>,
}

impl<P: PluginExport, K: StandaloneKernel<P::Processor>> AndroidRunner<P, K> {
    /// A runner for product `P`, loading the instance's state from
    /// `state_path` when it exists (`None` disables persistence). A state
    /// file that cannot be read is reported in [`AndroidRunner::status`] and
    /// otherwise ignored.
    pub fn new(state_path: Option<PathBuf>) -> Result<Self, Error> {
        let shared = RunnerShared::<P>::new()?;
        let mut status = "Stopped".to_owned();
        if let Some(path) = &state_path
            && let Err(error) = load(&shared, path)
        {
            status = format!("Stopped · could not load the saved state: {error}");
        }
        let page = crate::editor::page(&match shared.product.product().editor() {
            Some(editor) => editor.html.to_owned(),
            None => generic_page(&shared.product),
        });
        let bridge = Bridge::new(shared.clone());
        Ok(Self {
            shared,
            bridge,
            page,
            state_path,
            audio: None,
            inputs: Vec::new(),
            next_key: FIRST_LIVE_KEY,
            status,
            kernel: std::marker::PhantomData,
        })
    }
    pub fn shared(&self) -> &Arc<RunnerShared<P>> {
        &self.shared
    }
    /// The editor page with the editor client injected, served as
    /// `index.html` at [`EDITOR_ORIGIN`].
    pub fn page(&self) -> &str {
        &self.page
    }
    /// An editor asset by its relative path, with its content type (declared,
    /// or inferred from the extension).
    pub fn asset(&self, path: &str) -> Option<(&'static [u8], &'static str)> {
        self.shared
            .product
            .product()
            .editor_assets()
            .iter()
            .find(|asset| asset.path == path)
            .map(|asset| {
                let mime = if asset.mime.is_empty() {
                    content_type(asset.path)
                } else {
                    asset.mime
                };
                (asset.data, mime)
            })
    }
    /// A message from the editor page.
    pub fn message(&mut self, json: &str) {
        self.bridge.message(json);
        // There is no host to receive gestures; values are already cached.
        self.shared.discard_edits();
    }
    /// The next message for the editor page, if any. Also frees MIDI
    /// receivers the engine has handed back.
    pub fn snapshot(&mut self) -> Option<String> {
        if let Some(audio) = &mut self.audio {
            audio.control.collect();
        }
        self.bridge.snapshot()
    }
    /// Whether audio is running.
    pub fn is_running(&self) -> bool {
        self.audio.is_some()
    }
    /// Open the default audio output at `sample_rate` (the device's native
    /// rate from `AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE`, so AAudio need
    /// not resample) and run the product on it. `frames` requests a fixed
    /// callback size; 0 leaves it to AAudio (its burst size). Restarts a
    /// running stream; MIDI inputs close and must be added again.
    pub fn start_audio(&mut self, sample_rate: u32, frames: u32) -> Result<(), Error> {
        self.stop_audio();
        let result = self.open(sample_rate, frames);
        match &result {
            Ok(()) => self.status = self.running_status(),
            Err(error) => self.status = format!("Stopped · {error}"),
        }
        result
    }
    fn open(&mut self, sample_rate: u32, frames: u32) -> Result<(), Error> {
        if !SAMPLE_RATES.contains(&sample_rate) {
            return Err(format!("unsupported sample rate {sample_rate} Hz").into());
        }
        if frames as usize > MAXIMUM_FRAMES {
            return Err(format!("buffer of {frames} frames is above {MAXIMUM_FRAMES}").into());
        }
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("no audio output device")?;
        let channels = usize::from(OUTPUT_CHANNELS);
        let mut engine = Engine::<P, K>::with_kernel(
            self.shared.clone(),
            selected_channels(&[0], channels),
            Vec::new(),
            Vec::new(),
            None,
        )?;
        let control = engine.input_control();
        let mut renderer = PreparedOutput::new(engine, sample_rate, channels, MAXIMUM_FRAMES)?;
        let counters = Arc::new(Counters::default());
        let (callback_counters, error_counters) = (counters.clone(), counters.clone());
        let mut disabled = false;
        let config = cpal::StreamConfig {
            channels: OUTPUT_CHANNELS,
            sample_rate,
            buffer_size: if frames == 0 {
                cpal::BufferSize::Default
            } else {
                cpal::BufferSize::Fixed(frames)
            },
        };
        let stream = device.build_output_stream(
            config,
            move |output: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let counters = &callback_counters;
                counters.callbacks.fetch_add(1, Ordering::Relaxed);
                if disabled {
                    output.fill(0.0);
                    return;
                }
                let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    renderer.render(output)
                }));
                if rendered.is_err() {
                    output.fill(0.0);
                    disabled = true;
                    counters.panics.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                let peak = output
                    .iter()
                    .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
                counters.peak.store(peak.to_bits(), Ordering::Relaxed);
                if peak > 0.0 {
                    counters.audible.fetch_add(1, Ordering::Relaxed);
                }
                counters.frames.fetch_add(
                    (output.len() / usize::from(OUTPUT_CHANNELS)) as u64,
                    Ordering::Relaxed,
                );
            },
            move |_| {
                error_counters.errors.fetch_add(1, Ordering::Relaxed);
            },
            None,
        )?;
        stream.play()?;
        self.audio = Some(Audio {
            stream,
            control,
            counters,
            sample_rate,
        });
        Ok(())
    }
    /// Stop audio and close every MIDI input.
    pub fn stop_audio(&mut self) {
        if let Some(audio) = self.audio.take() {
            let _ = audio.stream.pause();
            // Dropping the stream stops callbacks and frees the engine with
            // its receivers.
            drop(audio);
        }
        // Then the native connections, on this thread.
        self.inputs.clear();
        self.status = "Stopped".into();
    }
    /// Add a MIDI input to the running engine; `connection` stays open until
    /// the input is removed or audio stops. Returns the input's key. Fails
    /// when audio is not running or [`MAXIMUM_MIDI_INPUTS`] inputs are open.
    pub fn add_midi_input(
        &mut self,
        name: &str,
        receiver: AndroidMidiReceiver,
        connection: Box<dyn MidiConnection>,
    ) -> Result<u32, Error> {
        let Some(audio) = &mut self.audio else {
            return Err("start audio before adding MIDI inputs".into());
        };
        audio.control.collect();
        let ump = matches!(receiver, AndroidMidiReceiver::Ump(_));
        let count = self.inputs.iter().filter(|input| input.ump == ump).count();
        if count >= MAXIMUM_MIDI_INPUTS {
            return Err(format!("at most {MAXIMUM_MIDI_INPUTS} MIDI inputs of each kind").into());
        }
        let key = self.next_key;
        let input = match receiver {
            AndroidMidiReceiver::Midi(receiver) => Input::Midi(receiver),
            AndroidMidiReceiver::Ump(receiver) => Input::Ump(receiver),
        };
        if audio.control.send(InputChange::Add(key, input)).is_err() {
            return Err("the engine's input queue is full; try again".into());
        }
        self.next_key = self.next_key.wrapping_add(1).max(FIRST_LIVE_KEY);
        self.inputs.push(OpenMidi {
            key,
            name: name.to_owned(),
            ump,
            connection,
        });
        self.status = self.running_status();
        Ok(key)
    }
    /// Remove a MIDI input; its connection closes on this thread. Unknown
    /// keys are ignored.
    pub fn remove_midi_input(&mut self, key: u32) {
        let Some(at) = self.inputs.iter().position(|input| input.key == key) else {
            return;
        };
        if let Some(audio) = &mut self.audio {
            // The queue has room for every slot twice; the receiver comes back
            // through `collect`.
            let _ = audio.control.send(InputChange::Remove(key));
            audio.control.collect();
        }
        drop(self.inputs.remove(at));
        self.status = self.running_status();
    }
    /// Names of the open MIDI inputs, with `(UMP)` after UMP inputs.
    pub fn midi_inputs(&self) -> Vec<String> {
        self.inputs
            .iter()
            .map(|input| {
                if input.ump {
                    format!("{} (UMP)", input.name)
                } else {
                    input.name.clone()
                }
            })
            .collect()
    }
    /// The audio callback counters while running.
    pub fn statistics(&self) -> Option<AudioStatistics> {
        self.audio.as_ref().map(|audio| audio.counters.snapshot())
    }
    fn running_status(&self) -> String {
        let Some(audio) = &self.audio else {
            return "Stopped".into();
        };
        let ump = self.inputs.iter().filter(|input| input.ump).count();
        let midi = match (self.inputs.len(), ump) {
            (0, _) => "no MIDI input".to_owned(),
            (1, 1) => "1 MIDI input (UMP)".to_owned(),
            (1, _) => "1 MIDI input (MIDI 1.0)".to_owned(),
            (count, 0) => format!("{count} MIDI inputs (MIDI 1.0)"),
            (count, ump) => format!("{count} MIDI inputs ({ump} UMP)"),
        };
        format!("Running · {} Hz · {midi}", audio.sample_rate)
    }
    /// One status line: running state, rate, MIDI inputs, and while running
    /// the callback counters and MIDI reads.
    pub fn status(&self) -> String {
        let Some(statistics) = self.statistics() else {
            return self.status.clone();
        };
        let reads: u64 = self
            .inputs
            .iter()
            .map(|input| input.connection.reads())
            .sum();
        format!(
            "{} · callbacks {} · frames {} · audible {} · peak {:.3} · errors {} · MIDI reads {reads}",
            self.status,
            statistics.callbacks,
            statistics.frames,
            statistics.audible_callbacks,
            statistics.peak,
            statistics.errors,
        )
    }
    /// Save the instance's state (no-op without a state path).
    pub fn save(&self) -> Result<(), Error> {
        match &self.state_path {
            Some(path) => save(&self.shared, path),
            None => Ok(()),
        }
    }
}

impl<P: PluginExport, K: StandaloneKernel<P::Processor>> Drop for AndroidRunner<P, K> {
    fn drop(&mut self) {
        self.stop_audio();
        let _ = self.save();
    }
}

/// What the JNI layer needs from a runner, without its product type.
#[doc(hidden)]
pub trait AnyRunner {
    fn page(&self) -> &str;
    fn asset(&self, path: &str) -> Option<(&'static [u8], &'static str)>;
    fn message(&mut self, json: &str);
    fn snapshot(&mut self) -> Option<String>;
    fn start_audio(&mut self, sample_rate: u32, frames: u32) -> Result<(), Error>;
    fn stop_audio(&mut self);
    fn add_midi_input(
        &mut self,
        name: &str,
        receiver: AndroidMidiReceiver,
        connection: Box<dyn MidiConnection>,
    ) -> Result<u32, Error>;
    fn remove_midi_input(&mut self, key: u32);
    fn status(&self) -> String;
    fn save(&self) -> Result<(), Error>;
}

impl<P: PluginExport, K: StandaloneKernel<P::Processor>> AnyRunner for AndroidRunner<P, K> {
    fn page(&self) -> &str {
        AndroidRunner::page(self)
    }
    fn asset(&self, path: &str) -> Option<(&'static [u8], &'static str)> {
        AndroidRunner::asset(self, path)
    }
    fn message(&mut self, json: &str) {
        AndroidRunner::message(self, json);
    }
    fn snapshot(&mut self) -> Option<String> {
        AndroidRunner::snapshot(self)
    }
    fn start_audio(&mut self, sample_rate: u32, frames: u32) -> Result<(), Error> {
        AndroidRunner::start_audio(self, sample_rate, frames)
    }
    fn stop_audio(&mut self) {
        AndroidRunner::stop_audio(self);
    }
    fn add_midi_input(
        &mut self,
        name: &str,
        receiver: AndroidMidiReceiver,
        connection: Box<dyn MidiConnection>,
    ) -> Result<u32, Error> {
        AndroidRunner::add_midi_input(self, name, receiver, connection)
    }
    fn remove_midi_input(&mut self, key: u32) {
        AndroidRunner::remove_midi_input(self, key);
    }
    fn status(&self) -> String {
        AndroidRunner::status(self)
    }
    fn save(&self) -> Result<(), Error> {
        AndroidRunner::save(self)
    }
}

/// The content type for an asset path's extension (as the desktop web views
/// infer it); `application/octet-stream` when unknown.
pub fn content_type(path: &str) -> &'static str {
    let extension = path
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("html" | "htm") => "text/html",
        Some("css") => "text/css",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests;
