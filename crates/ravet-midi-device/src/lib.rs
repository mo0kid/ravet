//! Explicit MIDI 1.0 device connections outside the portable umbrella.
//!
//! Enumerate/connect/send/close on control or worker threads. Prepared packet
//! handoff copies bounded messages without framework allocation or locks; native
//! backend callbacks and output sends do not carry an audio-deadline guarantee.
//! Timestamp origins are connection-local microseconds, not audio sample time.
//! Each packet also records when it arrived on the process's monotonic clock
//! ([`MidiPacket::received`]); [`MidiBlockClock`] maps arrival times to sample
//! offsets of an audio block.
//! Packet capture and pop never panic or allocate; see decision 0295.
//!
//! On Linux, `AlsaUmpInput` connects an ALSA sequencer port as a MIDI 2.0 UMP
//! client (kernel 6.5 or later, alsa-lib 1.2.10 or later, loaded at run time);
//! see decision 0309.
//!
//! On Windows, ports come from Windows MIDI Services (`Windows.Devices.Midi2`)
//! where [`windows_midi`] chooses it (Windows 11 25H2 or later with the API
//! and service present), and from WinMM through midir otherwise. Its port IDs
//! start with [`windows_midi::ENDPOINT_ID_PREFIX`]; MIDI 1 input and output
//! on them are translated to and from UMP ([`UmpToMidi1`], [`midi1_to_ump`]),
//! and `WindowsUmpInput` connects them as UMP; see decision 0315. On Android,
//! `AMidiInput` reads a Java `MidiDevice` through the NDK AMidi API, as a MIDI
//! 1.0 byte stream or as UMP on Android 13 and later; see decision 0316.
//! [`MidiByteFramer`] and [`UmpByteAssembler`] frame such unframed bytes on any
//! platform. The ALSA, Windows MIDI Services and Android modules are the
//! crate's only `unsafe` code.
#![deny(clippy::undocumented_unsafe_blocks)]

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod alsa_ump;
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
mod amidi;
mod stream;
mod ump;
mod ump_bytes;
pub mod windows_midi;
#[cfg(target_os = "linux")]
pub use alsa_ump::{AlsaUmpInput, parse_port_id as parse_alsa_port_id};
#[cfg(target_os = "android")]
pub use amidi::{AMidiInput, AMidiStatistics, AndroidReceiver};
pub use midir;
use ravet_foundation::MidiMessage;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
pub use stream::{AndroidTransport, MidiByteFramer, UmpByteAssembler};
pub use ump_bytes::{MAXIMUM_PACKET_WORDS, UmpToMidi1, midi1_to_ump};
#[cfg(windows)]
pub use windows_midi::WindowsUmpInput;

/// Process-wide origin of arrival times stored in packet slots.
fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}
/// Signed nanoseconds from [`epoch`], as stored bits: arrival times may
/// precede the epoch, which is created on first use.
fn since_epoch(instant: Instant) -> u64 {
    let epoch = epoch();
    let nanos = |d: Duration| d.as_nanos().min(i64::MAX as u128) as i64;
    let signed = if instant >= epoch {
        nanos(instant - epoch)
    } else {
        -nanos(epoch - instant)
    };
    signed as u64
}
fn from_epoch(bits: u64) -> Instant {
    let signed = bits as i64;
    let epoch = epoch();
    if signed >= 0 {
        epoch + Duration::from_nanos(signed as u64)
    } else {
        epoch
            .checked_sub(Duration::from_nanos(signed.unsigned_abs()))
            .unwrap_or(epoch)
    }
}
pub use ump::{PreparedUmpInput, TimedUmp, UmpDelivery, UmpInputError, UmpProtocol, UmpReceiver};

/// Maximum complete MIDI 1.0 packet, including SysEx start/end delimiters.
pub const MAXIMUM_PACKET_BYTES: usize = 1024;

/// Rejected preparation, packet, device selection or native backend operation.
#[derive(Debug)]
pub enum MidiDeviceError {
    Capacity,
    InvalidPacket,
    Unavailable,
    Backend(String),
}
impl std::fmt::Display for MidiDeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MIDI device error: {self:?}")
    }
}
impl std::error::Error for MidiDeviceError {}
fn backend(error: impl std::fmt::Display) -> MidiDeviceError {
    MidiDeviceError::Backend(error.to_string())
}

/// Validate one explicit-status short message or a complete seven-bit SysEx.
/// No running status, fragmented SysEx, embedded real-time status, or UMP.
pub fn validate_packet(bytes: &[u8]) -> Result<(), MidiDeviceError> {
    if bytes.len() > MAXIMUM_PACKET_BYTES {
        return Err(MidiDeviceError::Capacity);
    }
    if bytes.first() == Some(&0xf0) {
        if bytes.len() >= 2
            && bytes.last() == Some(&0xf7)
            && bytes[1..bytes.len() - 1].iter().all(|byte| *byte < 128)
        {
            return Ok(());
        }
        return Err(MidiDeviceError::InvalidPacket);
    }
    MidiMessage::from_bytes(bytes)
        .map(|_| ())
        .map_err(|_| MidiDeviceError::InvalidPacket)
}

/// Owned stack packet returned from the ring; only `as_bytes()` is initialized data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiPacket {
    pub timestamp_microseconds: u64,
    length: usize,
    bytes: [u8; MAXIMUM_PACKET_BYTES],
    /// Signed nanoseconds from [`epoch`] at which the packet was captured.
    arrival: u64,
}
impl MidiPacket {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
    /// When the packet was captured, on the monotonic clock audio callbacks can
    /// read with [`Instant::now`]. The backend callback's scheduling delay is
    /// included; the connection-local timestamp is not used.
    pub fn received(&self) -> Instant {
        from_epoch(self.arrival)
    }
}

/// Maps MIDI arrival times to sample offsets of one audio block, one block
/// late: a block whose callback began at `callback` covers arrivals during the
/// preceding block period, spread proportionally over its frames. Events keep
/// their relative timing within a block instead of all landing at offset 0, at
/// the cost of one block of added latency. Arrivals before the window map to
/// offset 0 and arrivals after the callback began to the last frame. Copyable,
/// no allocation; create one per audio callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiBlockClock {
    start: Instant,
    period: Duration,
    frames: usize,
}
impl MidiBlockClock {
    /// The clock for a block of `frames` at `sample_rate` Hz whose callback
    /// began at `callback` (read with [`Instant::now`] at callback entry).
    /// A nonpositive or nonfinite rate gives a clock that maps everything to 0.
    pub fn new(callback: Instant, frames: usize, sample_rate: f64) -> Self {
        let seconds = if sample_rate.is_finite() && sample_rate > 0.0 {
            frames as f64 / sample_rate
        } else {
            0.0
        };
        let period = Duration::try_from_secs_f64(seconds).unwrap_or(Duration::ZERO);
        Self {
            start: callback.checked_sub(period).unwrap_or(callback),
            period,
            frames,
        }
    }
    /// The nearest frame offset, 0..frames (0 for an empty block), for an
    /// arrival time.
    pub fn offset(&self, received: Instant) -> usize {
        if self.frames == 0 || self.period.is_zero() {
            return 0;
        }
        let elapsed = received.saturating_duration_since(self.start);
        let fraction = elapsed.as_secs_f64() / self.period.as_secs_f64();
        ((fraction * self.frames as f64).round() as usize).min(self.frames - 1)
    }
}
struct Slot {
    timestamp: AtomicU64,
    arrival: AtomicU64,
    length: AtomicUsize,
    bytes: [AtomicU8; MAXIMUM_PACKET_BYTES],
}
#[repr(align(64))]
struct Counter(AtomicUsize);
struct Queue {
    slots: Vec<Slot>,
    head: Counter,
    tail: Counter,
    accepted: AtomicU64,
    dropped: AtomicU64,
    invalid: AtomicU64,
}
/// Relaxed snapshots may contain counts from adjacent packets; counters wrap.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiInputStatistics {
    pub accepted: u64,
    pub dropped_full: u64,
    pub invalid: u64,
}
impl Queue {
    fn statistics(&self) -> MidiInputStatistics {
        MidiInputStatistics {
            accepted: self.accepted.load(Ordering::Relaxed),
            dropped_full: self.dropped.load(Ordering::Relaxed),
            invalid: self.invalid.load(Ordering::Relaxed),
        }
    }
}
/// Unique callback producer. Prepare and destroy outside callbacks.
pub struct PreparedMidiInput {
    queue: Arc<Queue>,
}
/// Unique consumer. Pop preserves FIFO packets and their unconverted timestamps.
pub struct MidiReceiver {
    queue: Arc<Queue>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureStatus {
    Accepted,
    Full,
    Invalid,
}
impl PreparedMidiInput {
    /// Allocate a power-of-two capacity of 1..=1,024 complete packet slots.
    pub fn new(capacity: usize) -> Result<(Self, MidiReceiver), MidiDeviceError> {
        if !(1..=1024).contains(&capacity) || !capacity.is_power_of_two() {
            return Err(MidiDeviceError::Capacity);
        }
        let queue = Arc::new(Queue {
            slots: (0..capacity)
                .map(|_| Slot {
                    timestamp: AtomicU64::new(0),
                    arrival: AtomicU64::new(0),
                    length: AtomicUsize::new(0),
                    bytes: std::array::from_fn(|_| AtomicU8::new(0)),
                })
                .collect(),
            head: Counter(AtomicUsize::new(0)),
            tail: Counter(AtomicUsize::new(0)),
            accepted: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            invalid: AtomicU64::new(0),
        });
        Ok((
            Self {
                queue: queue.clone(),
            },
            MidiReceiver { queue },
        ))
    }
    /// Reject malformed packets; when full drop the newest complete packet.
    /// No allocation, deallocation, locking, I/O, or timestamp scheduling.
    /// The arrival time is the current [`Instant`].
    pub fn capture(&mut self, timestamp_microseconds: u64, bytes: &[u8]) -> CaptureStatus {
        self.capture_received(timestamp_microseconds, bytes, Instant::now())
    }
    /// [`PreparedMidiInput::capture`] with an explicit arrival time, for
    /// consumers that read the clock themselves and for tests.
    pub fn capture_received(
        &mut self,
        timestamp_microseconds: u64,
        bytes: &[u8],
        received: Instant,
    ) -> CaptureStatus {
        if validate_packet(bytes).is_err() {
            self.queue.invalid.fetch_add(1, Ordering::Relaxed);
            return CaptureStatus::Invalid;
        }
        let head = self.queue.head.0.load(Ordering::Relaxed);
        let tail = self.queue.tail.0.load(Ordering::Acquire);
        if head.wrapping_sub(tail) == self.queue.slots.len() {
            self.queue.dropped.fetch_add(1, Ordering::Relaxed);
            return CaptureStatus::Full;
        }
        // In bounds: the slot count is a nonzero power of two.
        let slot = &self.queue.slots[head & (self.queue.slots.len() - 1)];
        for (target, source) in slot.bytes.iter().zip(bytes) {
            target.store(*source, Ordering::Relaxed);
        }
        slot.length.store(bytes.len(), Ordering::Relaxed);
        slot.timestamp
            .store(timestamp_microseconds, Ordering::Relaxed);
        slot.arrival.store(since_epoch(received), Ordering::Relaxed);
        self.queue
            .head
            .0
            .store(head.wrapping_add(1), Ordering::Release);
        self.queue.accepted.fetch_add(1, Ordering::Relaxed);
        CaptureStatus::Accepted
    }
    pub fn statistics(&self) -> MidiInputStatistics {
        self.queue.statistics()
    }
}
impl MidiReceiver {
    /// Remove the oldest packet, or return None without blocking when empty.
    pub fn pop(&mut self) -> Option<MidiPacket> {
        let tail = self.queue.tail.0.load(Ordering::Relaxed);
        if tail == self.queue.head.0.load(Ordering::Acquire) {
            return None;
        }
        // In bounds: as for capture; stored lengths are validated <= 1,024.
        let slot = &self.queue.slots[tail & (self.queue.slots.len() - 1)];
        let length = slot.length.load(Ordering::Relaxed);
        let mut packet = MidiPacket {
            timestamp_microseconds: slot.timestamp.load(Ordering::Relaxed),
            length,
            bytes: [0; MAXIMUM_PACKET_BYTES],
            arrival: slot.arrival.load(Ordering::Relaxed),
        };
        for (target, source) in packet.bytes[..length].iter_mut().zip(&slot.bytes) {
            *target = source.load(Ordering::Relaxed);
        }
        self.queue
            .tail
            .0
            .store(tail.wrapping_add(1), Ordering::Release);
        Some(packet)
    }
    pub fn statistics(&self) -> MidiInputStatistics {
        self.queue.statistics()
    }
}

/// Backend-local identifiers; names need not be unique and IDs can change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiPortInfo {
    pub id: String,
    pub name: String,
}
/// MIDI input ports: Windows MIDI Services endpoints where
/// [`windows_midi`] chose it, else midir's ports.
pub fn input_ports() -> Result<Vec<MidiPortInfo>, MidiDeviceError> {
    #[cfg(windows)]
    if let Some(ports) = windows_midi::ports(true) {
        return ports;
    }
    let input = midir::MidiInput::new("RAVET enumerate inputs").map_err(backend)?;
    input
        .ports()
        .iter()
        .map(|port| {
            Ok(MidiPortInfo {
                id: port.id(),
                name: input.port_name(port).map_err(backend)?,
            })
        })
        .collect()
}
/// MIDI output ports, from the same backend as [`input_ports`].
pub fn output_ports() -> Result<Vec<MidiPortInfo>, MidiDeviceError> {
    #[cfg(windows)]
    if let Some(ports) = windows_midi::ports(false) {
        return ports;
    }
    let output = midir::MidiOutput::new("RAVET enumerate outputs").map_err(backend)?;
    output
        .ports()
        .iter()
        .map(|port| {
            Ok(MidiPortInfo {
                id: port.id(),
                name: output.port_name(port).map_err(backend)?,
            })
        })
        .collect()
}
/// Owned native connection. Close/drop outside callbacks; no implicit reconnect.
pub struct MidiInputStream {
    connection: InputConnection,
    queue: Arc<Queue>,
}
enum InputConnection {
    Midir(midir::MidiInputConnection<PreparedMidiInput>),
    #[cfg(windows)]
    Services(windows_midi::Midi1Input),
}
impl MidiInputStream {
    pub fn statistics(&self) -> MidiInputStatistics {
        self.queue.statistics()
    }
    /// Synchronize native teardown before returning producer ownership.
    pub fn close(self) -> PreparedMidiInput {
        match self.connection {
            InputConnection::Midir(connection) => connection.close().1,
            #[cfg(windows)]
            InputConnection::Services(input) => input.close(),
        }
    }
}
/// Connect the exact current input ID. All message classes reach validation.
/// Windows MIDI Services IDs ([`windows_midi::endpoint_id`]) are read as MIDI
/// 1 bytes through [`UmpToMidi1`], every group merged.
pub fn open_input(
    id: &str,
    capacity: usize,
) -> Result<(MidiInputStream, MidiReceiver), MidiDeviceError> {
    #[cfg(windows)]
    if let Some(endpoint) = windows_midi::endpoint_id(id) {
        let (prepared, receiver) = PreparedMidiInput::new(capacity)?;
        let queue = prepared.queue.clone();
        let input = windows_midi::open_midi1_input(endpoint, prepared)?;
        return Ok((
            MidiInputStream {
                connection: InputConnection::Services(input),
                queue,
            },
            receiver,
        ));
    }
    let mut input = midir::MidiInput::new("RAVET input").map_err(backend)?;
    input.ignore(midir::Ignore::None);
    let port = input
        .find_port_by_id(id)
        .ok_or(MidiDeviceError::Unavailable)?;
    let (prepared, receiver) = PreparedMidiInput::new(capacity)?;
    let queue = prepared.queue.clone();
    let connection = input
        .connect(
            &port,
            "RAVET input",
            |time, bytes, prepared| {
                prepared.capture(time, bytes);
            },
            prepared,
        )
        .map_err(backend)?;
    Ok((
        MidiInputStream {
            connection: InputConnection::Midir(connection),
            queue,
        },
        receiver,
    ))
}
/// Explicit virtual endpoint for Unix backend validation or consumer routing.
#[cfg(unix)]
pub fn open_virtual_input(
    name: &str,
    capacity: usize,
) -> Result<(MidiInputStream, MidiReceiver), MidiDeviceError> {
    use midir::os::unix::VirtualInput;
    let mut input = midir::MidiInput::new(name).map_err(backend)?;
    input.ignore(midir::Ignore::None);
    let (prepared, receiver) = PreparedMidiInput::new(capacity)?;
    let queue = prepared.queue.clone();
    let connection = input
        .create_virtual(
            name,
            |time, bytes, prepared| {
                prepared.capture(time, bytes);
            },
            prepared,
        )
        .map_err(backend)?;
    Ok((
        MidiInputStream {
            connection: InputConnection::Midir(connection),
            queue,
        },
        receiver,
    ))
}
/// Output sends are native backend calls on control/worker threads.
pub struct MidiOutputStream {
    connection: OutputConnection,
}
enum OutputConnection {
    Midir(midir::MidiOutputConnection),
    #[cfg(windows)]
    Services(windows_midi::Output),
}
/// Connect output `id`. Windows MIDI Services IDs are sent MIDI 1.0 protocol
/// UMP ([`midi1_to_ump`]) on the endpoint's first output group.
pub fn open_output(id: &str) -> Result<MidiOutputStream, MidiDeviceError> {
    #[cfg(windows)]
    if let Some(endpoint) = windows_midi::endpoint_id(id) {
        return Ok(MidiOutputStream {
            connection: OutputConnection::Services(windows_midi::open_output(endpoint)?),
        });
    }
    let output = midir::MidiOutput::new("RAVET output").map_err(backend)?;
    let port = output
        .find_port_by_id(id)
        .ok_or(MidiDeviceError::Unavailable)?;
    let connection = output.connect(&port, "RAVET output").map_err(backend)?;
    Ok(MidiOutputStream {
        connection: OutputConnection::Midir(connection),
    })
}
impl MidiOutputStream {
    /// Validate and immediately send a complete packet. Does not schedule time.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), MidiDeviceError> {
        validate_packet(bytes)?;
        match &mut self.connection {
            OutputConnection::Midir(connection) => connection.send(bytes).map_err(backend),
            #[cfg(windows)]
            OutputConnection::Services(output) => output.send(bytes),
        }
    }
    pub fn close(self) {
        match self.connection {
            OutputConnection::Midir(connection) => {
                connection.close();
            }
            #[cfg(windows)]
            OutputConnection::Services(output) => drop(output),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_counters_wrap_without_losing_slots() {
        let (mut input, mut receiver) = PreparedMidiInput::new(2).unwrap();
        input.queue.head.0.store(usize::MAX - 1, Ordering::Relaxed);
        input.queue.tail.0.store(usize::MAX - 1, Ordering::Relaxed);
        for time in 0..8 {
            assert_eq!(input.capture(time, &[0xf8]), CaptureStatus::Accepted);
            assert_eq!(receiver.pop().unwrap().timestamp_microseconds, time);
            assert!(receiver.pop().is_none());
        }
    }
}
