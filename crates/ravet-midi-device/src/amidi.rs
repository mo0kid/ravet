//! Android MIDI input through the NDK AMidi API (Android 10, API 29, and
//! later; decision 0316).
//!
//! Device discovery and opening stay in Java (`MidiManager.openDevice` is
//! asynchronous); the Java `MidiDevice` is then handed to [`AMidiInput::open`],
//! which reads one of the device's output ports on a reader thread:
//!
//! - **Byte-stream devices** ([`AndroidTransport::ByteStream`]) deliver MIDI
//!   1.0 bytes that may hold several messages, part of one, or running-status
//!   data; [`crate::MidiByteFramer`] frames them into a [`MidiReceiver`].
//! - **UMP devices** ([`AndroidTransport::Ump`], Android 13 and later, found
//!   with `MidiManager.getDevicesForTransport(TRANSPORT_UNIVERSAL_MIDI_PACKETS)`)
//!   deliver Universal MIDI Packets as big-endian 32-bit words;
//!   [`crate::UmpByteAssembler`] frames them into a [`UmpReceiver`].
//!
//! Android does not translate between the two transports: a device has one
//! default protocol, chosen by the device, and a UMP device's data reaches the
//! application only as UMP. AMidi has no blocking read, so the reader polls
//! every millisecond when idle; packets carry their arrival time on the
//! monotonic clock (as on other platforms), so placement jitters by up to the
//! poll interval. AMidi's own timestamps are not used.
use crate::{
    AndroidTransport, MidiByteFramer, MidiDeviceError, MidiReceiver, PreparedMidiInput,
    PreparedUmpInput, TimedUmp, UmpByteAssembler, UmpProtocol, UmpReceiver,
};
use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[repr(C)]
struct AMidiDevice {
    _private: [u8; 0],
}
#[repr(C)]
struct AMidiOutputPort {
    _private: [u8; 0],
}

const AMIDI_OPCODE_DATA: i32 = 1;
/// Largest read; Android's MIDI packets carry at most 1,015 data bytes.
const READ_BYTES: usize = 1024;
/// Sleep between polls when no data is pending.
const POLL: Duration = Duration::from_millis(1);

#[link(name = "amidi")]
unsafe extern "C" {
    fn AMidiDevice_fromJava(
        env: *mut c_void,
        midi_device: *mut c_void,
        device: *mut *mut AMidiDevice,
    ) -> i32;
    fn AMidiDevice_release(device: *const AMidiDevice) -> i32;
    fn AMidiOutputPort_open(
        device: *const AMidiDevice,
        port: i32,
        output_port: *mut *mut AMidiOutputPort,
    ) -> i32;
    fn AMidiOutputPort_close(output_port: *const AMidiOutputPort);
    fn AMidiOutputPort_receive(
        output_port: *const AMidiOutputPort,
        opcode: *mut i32,
        buffer: *mut u8,
        maximum_bytes: usize,
        received_bytes: *mut usize,
        timestamp: *mut i64,
    ) -> isize;
}

/// The receiving end of an [`AMidiInput`].
pub enum AndroidReceiver {
    Midi(MidiReceiver),
    Ump(UmpReceiver),
}

/// Reader counters, sampled with relaxed loads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AMidiStatistics {
    /// Successful reads with data.
    pub reads: u64,
    /// Bytes or messages the framer dropped (MIDI 1.0), or packets refused
    /// because the queue was full.
    pub dropped: u64,
    /// AMidi read errors.
    pub errors: u64,
}

#[derive(Default)]
struct Counters {
    reads: AtomicU64,
    dropped: AtomicU64,
    errors: AtomicU64,
}

/// An open AMidi output port and its reader thread. Dropping it stops the
/// reader, closes the port and releases the native device; drop it on a
/// thread attached to the Java VM (AMidi releases its Java reference there),
/// before the Java `MidiDevice` is closed.
pub struct AMidiInput {
    device: *mut AMidiDevice,
    port: *mut AMidiOutputPort,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: the raw handles are only used again in `drop`, after the reader
// thread that shares the port has been joined; AMidi handles are not tied to
// the thread that opened them.
unsafe impl Send for AMidiInput {}

/// The port pointer, moved to the reader thread.
struct Port(*mut AMidiOutputPort);
// SAFETY: AMidi output ports may be read from any thread; the owner joins the
// reader before closing the port.
unsafe impl Send for Port {}

impl AMidiInput {
    /// Open output port `port` of a Java `android.media.midi.MidiDevice` and
    /// start reading it into a queue of `capacity` packets (a power of two of
    /// 1 to 1,024 for byte streams, 1 to 4,096 for UMP).
    ///
    /// # Safety
    /// `env` must be the calling thread's valid `JNIEnv*`, and `midi_device` a
    /// valid local or global reference to an open `MidiDevice` that stays open
    /// until the returned input is dropped.
    pub unsafe fn open(
        env: *mut c_void,
        midi_device: *mut c_void,
        port: i32,
        transport: AndroidTransport,
        capacity: usize,
    ) -> Result<(Self, AndroidReceiver), MidiDeviceError> {
        if env.is_null() || midi_device.is_null() || port < 0 {
            return Err(MidiDeviceError::Unavailable);
        }
        // Queues first: nothing native is open if they fail.
        enum Sink {
            Midi(PreparedMidiInput, MidiByteFramer),
            Ump(PreparedUmpInput, UmpByteAssembler, UmpProtocol),
        }
        let (sink, receiver) = match transport {
            AndroidTransport::ByteStream => {
                let (producer, receiver) = PreparedMidiInput::new(capacity)?;
                (
                    Sink::Midi(producer, MidiByteFramer::new()),
                    AndroidReceiver::Midi(receiver),
                )
            }
            AndroidTransport::Ump(protocol) => {
                let (producer, receiver) =
                    PreparedUmpInput::new(capacity).map_err(|_| MidiDeviceError::Capacity)?;
                (
                    Sink::Ump(producer, UmpByteAssembler::new(), protocol),
                    AndroidReceiver::Ump(receiver),
                )
            }
        };
        let mut device = std::ptr::null_mut();
        // SAFETY: `env` and `midi_device` are valid by the caller's contract;
        // `device` is a valid out pointer.
        let status = unsafe { AMidiDevice_fromJava(env, midi_device, &mut device) };
        if status != 0 || device.is_null() {
            return Err(MidiDeviceError::Backend(format!(
                "AMidiDevice_fromJava failed ({status})"
            )));
        }
        let mut output = std::ptr::null_mut();
        // SAFETY: `device` was just connected; `output` is a valid out pointer.
        let status = unsafe { AMidiOutputPort_open(device, port, &mut output) };
        if status != 0 || output.is_null() {
            // SAFETY: `device` is connected and released once, on this
            // (JVM-attached) thread.
            unsafe { AMidiDevice_release(device) };
            return Err(MidiDeviceError::Backend(format!(
                "AMidiOutputPort_open failed ({status})"
            )));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let counters = Arc::new(Counters::default());
        let reader = Port(output);
        let (thread_stop, thread_counters) = (stop.clone(), counters.clone());
        let spawned = std::thread::Builder::new()
            .name("RAVET AMidi input".into())
            .spawn(move || {
                let reader = reader;
                let mut sink = sink;
                let mut buffer = [0u8; READ_BYTES];
                while !thread_stop.load(Ordering::Relaxed) {
                    let (mut opcode, mut length, mut timestamp) = (0i32, 0usize, 0i64);
                    // SAFETY: the port stays open until this thread is
                    // joined; the pointers address live locals.
                    let result = unsafe {
                        AMidiOutputPort_receive(
                            reader.0,
                            &mut opcode,
                            buffer.as_mut_ptr(),
                            buffer.len(),
                            &mut length,
                            &mut timestamp,
                        )
                    };
                    if result < 0 {
                        thread_counters.errors.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(POLL);
                        continue;
                    }
                    if result == 0 {
                        std::thread::sleep(POLL);
                        continue;
                    }
                    if opcode != AMIDI_OPCODE_DATA || length == 0 {
                        continue;
                    }
                    thread_counters.reads.fetch_add(1, Ordering::Relaxed);
                    let received = Instant::now();
                    let stamp = u64::try_from(timestamp).unwrap_or(0);
                    let bytes = &buffer[..length.min(READ_BYTES)];
                    match &mut sink {
                        Sink::Midi(producer, framer) => {
                            let before = framer.dropped();
                            framer.push(bytes, |message| {
                                if producer.capture_received(stamp / 1000, message, received)
                                    != crate::CaptureStatus::Accepted
                                {
                                    thread_counters.dropped.fetch_add(1, Ordering::Relaxed);
                                }
                            });
                            let framed = framer.dropped() - before;
                            if framed > 0 {
                                thread_counters.dropped.fetch_add(framed, Ordering::Relaxed);
                            }
                        }
                        Sink::Ump(producer, assembler, protocol) => {
                            assembler.push(bytes, |packet| {
                                let record = TimedUmp {
                                    timestamp: stamp,
                                    protocol: *protocol,
                                    packet,
                                };
                                if producer.try_push_received(record, received).is_err() {
                                    thread_counters.dropped.fetch_add(1, Ordering::Relaxed);
                                }
                            });
                        }
                    }
                }
            });
        let thread = match spawned {
            Ok(thread) => thread,
            Err(error) => {
                // SAFETY: opened above, closed and released once here.
                unsafe {
                    AMidiOutputPort_close(output);
                    AMidiDevice_release(device);
                }
                return Err(MidiDeviceError::Backend(error.to_string()));
            }
        };
        Ok((
            Self {
                device,
                port: output,
                stop,
                counters,
                thread: Some(thread),
            },
            receiver,
        ))
    }
    pub fn statistics(&self) -> AMidiStatistics {
        AMidiStatistics {
            reads: self.counters.reads.load(Ordering::Relaxed),
            dropped: self.counters.dropped.load(Ordering::Relaxed),
            errors: self.counters.errors.load(Ordering::Relaxed),
        }
    }
}

impl Drop for AMidiInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // SAFETY: the reader has stopped; the port and device were opened by
        // `open` and are closed and released exactly once.
        unsafe {
            AMidiOutputPort_close(self.port);
            AMidiDevice_release(self.device);
        }
    }
}
