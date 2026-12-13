//! ALSA sequencer UMP input on Linux (kernel 6.5 or later with
//! `CONFIG_SND_SEQ_UMP`, alsa-lib 1.2.10 or later).
//!
//! The functions are looked up in `libasound.so.2` at run time, so a program
//! that uses this module still starts against an older alsa-lib; connecting
//! then fails with [`MidiDeviceError::Unavailable`] and the caller can fall back
//! to the MIDI 1 path ([`crate::open_input`]). The client declares itself a
//! MIDI 2.0 UMP client, so the kernel converts events from MIDI 1 (legacy)
//! clients into MIDI 2.0 protocol UMP, SysEx included (as SysEx7 packets).
//!
//! A reader thread owns the sequencer handle while connected; it waits in
//! `poll` with a 20 ms timeout so closing does not depend on traffic. Packets
//! reach a [`PreparedUmpInput`] with their arrival time; ALSA event times are
//! not used. Every `unsafe` block carries its safety argument.
use crate::{MidiDeviceError, PreparedUmpInput, UmpProtocol, UmpReceiver};
use ravet_foundation::UmpPacket;
use std::{
    ffi::{CString, c_char, c_int, c_short, c_uint, c_ulong, c_void},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

const SND_SEQ_OPEN_INPUT: c_int = 2;
const SND_SEQ_NONBLOCK: c_int = 1;
const SND_SEQ_CLIENT_UMP_MIDI_2_0: c_int = 2;
const SND_SEQ_PORT_CAP_WRITE: c_uint = 1 << 1;
const SND_SEQ_PORT_CAP_SUBS_WRITE: c_uint = 1 << 6;
const SND_SEQ_PORT_TYPE_MIDI_GENERIC: c_uint = 1 << 1;
const SND_SEQ_PORT_TYPE_APPLICATION: c_uint = 1 << 20;
/// `snd_seq_ump_event_t::flags`: the event carries UMP words.
const SND_SEQ_EVENT_UMP: u8 = 1 << 5;
const POLLIN: c_short = 1;
const ENOSPC: c_int = 28;
/// Poll descriptors the reader watches; ALSA uses one for sequencer input.
const MAXIMUM_DESCRIPTORS: usize = 4;

/// `snd_seq_ump_event_t` (alsa-lib `seq_event.h`): type, flags, tag, queue,
/// an 8-byte timestamp union, source and destination addresses, then four UMP
/// words in the data union. 32 bytes, 4-byte aligned.
#[repr(C)]
struct UmpEvent {
    kind: u8,
    flags: u8,
    tag: u8,
    queue: u8,
    time: [u32; 2],
    source: [u8; 2],
    destination: [u8; 2],
    ump: [u32; 4],
}
const _: () = assert!(std::mem::size_of::<UmpEvent>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, count: c_ulong, timeout: c_int) -> c_int;
}

type Seq = c_void;

/// The alsa-lib functions this module calls, resolved from `libasound.so.2`.
struct Api {
    open: unsafe extern "C" fn(*mut *mut Seq, *const c_char, c_int, c_int) -> c_int,
    close: unsafe extern "C" fn(*mut Seq) -> c_int,
    set_client_name: unsafe extern "C" fn(*mut Seq, *const c_char) -> c_int,
    set_client_midi_version: unsafe extern "C" fn(*mut Seq, c_int) -> c_int,
    create_simple_port: unsafe extern "C" fn(*mut Seq, *const c_char, c_uint, c_uint) -> c_int,
    connect_from: unsafe extern "C" fn(*mut Seq, c_int, c_int, c_int) -> c_int,
    ump_event_input: unsafe extern "C" fn(*mut Seq, *mut *mut UmpEvent) -> c_int,
    poll_descriptors: unsafe extern "C" fn(*mut Seq, *mut PollFd, c_uint, c_short) -> c_int,
    /// Keeps the library loaded while the pointers above are in use.
    _library: libloading::Library,
}

impl Api {
    fn load() -> Result<Self, MidiDeviceError> {
        // SAFETY: loading alsa-lib runs its initialisers, which have no
        // preconditions; the library is the one CPAL and midir already link.
        let library = unsafe { libloading::Library::new("libasound.so.2") }
            .map_err(|_| MidiDeviceError::Unavailable)?;
        macro_rules! symbol {
            ($name:literal) => {
                // SAFETY: each symbol is declared with the signature alsa-lib
                // documents for it (`seq.h`, 1.2.10); the copied function
                // pointer is used only while `_library` keeps it loaded.
                *unsafe { library.get($name) }.map_err(|_| MidiDeviceError::Unavailable)?
            };
        }
        Ok(Self {
            open: symbol!(b"snd_seq_open\0"),
            close: symbol!(b"snd_seq_close\0"),
            set_client_name: symbol!(b"snd_seq_set_client_name\0"),
            set_client_midi_version: symbol!(b"snd_seq_set_client_midi_version\0"),
            create_simple_port: symbol!(b"snd_seq_create_simple_port\0"),
            connect_from: symbol!(b"snd_seq_connect_from\0"),
            ump_event_input: symbol!(b"snd_seq_ump_event_input\0"),
            poll_descriptors: symbol!(b"snd_seq_poll_descriptors\0"),
            _library: library,
        })
    }
}

/// An open sequencer handle, used by one thread at a time.
struct Handle {
    api: Api,
    seq: *mut Seq,
}
// SAFETY: an alsa-lib sequencer handle may be used from any thread as long as
// calls are not concurrent. The handle moves to the reader thread after setup
// and back for closing; it is never shared.
unsafe impl Send for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: `seq` came from a successful `snd_seq_open` and is closed
        // once, here, by its only owner.
        unsafe { (self.api.close)(self.seq) };
    }
}

fn status(value: c_int) -> Result<c_int, MidiDeviceError> {
    if value < 0 {
        Err(MidiDeviceError::Backend(format!(
            "ALSA sequencer error {value}"
        )))
    } else {
        Ok(value)
    }
}

/// Parse a midir ALSA port ID, `client:port`.
pub fn parse_port_id(id: &str) -> Option<(u8, u8)> {
    let (client, port) = id.split_once(':')?;
    Some((client.parse().ok()?, port.parse().ok()?))
}

/// A connected ALSA sequencer UMP input. Dropping it stops the reader thread
/// and closes the sequencer client; do that outside audio callbacks.
pub struct AlsaUmpInput {
    stop: Arc<AtomicBool>,
    overruns: Arc<AtomicU64>,
    thread: Option<JoinHandle<Handle>>,
}

impl AlsaUmpInput {
    /// Connect the sequencer port `id` (`client:port`, as midir lists ALSA
    /// ports) as a MIDI 2.0 UMP client. Packets are labelled
    /// [`UmpProtocol::Midi2`]; their timestamps are 0 (use
    /// [`UmpReceiver::pop_received`] for arrival times). Fails with
    /// [`MidiDeviceError::Unavailable`] when alsa-lib lacks the UMP API or the
    /// kernel refuses a UMP client.
    pub fn connect(
        client_name: &str,
        id: &str,
        capacity: usize,
    ) -> Result<(Self, UmpReceiver), MidiDeviceError> {
        let (source_client, source_port) = parse_port_id(id).ok_or(MidiDeviceError::Unavailable)?;
        let name = CString::new(client_name).map_err(|_| MidiDeviceError::InvalidPacket)?;
        let (mut producer, receiver) =
            PreparedUmpInput::new(capacity).map_err(|_| MidiDeviceError::Capacity)?;
        let api = Api::load()?;
        let mut seq = std::ptr::null_mut();
        let default = c"default";
        // SAFETY: `seq` is a valid out pointer and `default` is terminated.
        status(unsafe {
            (api.open)(
                &mut seq,
                default.as_ptr(),
                SND_SEQ_OPEN_INPUT,
                SND_SEQ_NONBLOCK,
            )
        })?;
        let handle = Handle { api, seq };
        // SAFETY: the handle is open; names are terminated and outlive the calls.
        unsafe {
            if (handle.api.set_client_midi_version)(seq, SND_SEQ_CLIENT_UMP_MIDI_2_0) < 0 {
                return Err(MidiDeviceError::Unavailable);
            }
            status((handle.api.set_client_name)(seq, name.as_ptr()))?;
            let port = status((handle.api.create_simple_port)(
                seq,
                name.as_ptr(),
                SND_SEQ_PORT_CAP_WRITE | SND_SEQ_PORT_CAP_SUBS_WRITE,
                SND_SEQ_PORT_TYPE_MIDI_GENERIC | SND_SEQ_PORT_TYPE_APPLICATION,
            ))?;
            status((handle.api.connect_from)(
                seq,
                port,
                c_int::from(source_client),
                c_int::from(source_port),
            ))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let overruns = Arc::new(AtomicU64::new(0));
        let (flag, lost) = (stop.clone(), overruns.clone());
        let thread = std::thread::Builder::new()
            .name("RAVET ALSA UMP input".into())
            .spawn(move || {
                read(&handle, &mut producer, &flag, &lost);
                handle
            })
            .map_err(|error| MidiDeviceError::Backend(error.to_string()))?;
        Ok((
            Self {
                stop,
                overruns,
                thread: Some(thread),
            },
            receiver,
        ))
    }
    /// Times the kernel reported an input overrun (events lost before reading).
    pub fn overruns(&self) -> u64 {
        self.overruns.load(Ordering::Relaxed)
    }
}

impl Drop for AlsaUmpInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            // The handle returns and closes here, after the reader stopped.
            drop(thread.join());
        }
    }
}

/// The reader loop: wait for input, then drain every pending UMP event.
fn read(handle: &Handle, producer: &mut PreparedUmpInput, stop: &AtomicBool, overruns: &AtomicU64) {
    let mut descriptors = [PollFd {
        fd: -1,
        events: 0,
        revents: 0,
    }; MAXIMUM_DESCRIPTORS];
    // SAFETY: the handle is open and owned by this thread; the array has
    // room for the count passed.
    let count = unsafe {
        (handle.api.poll_descriptors)(
            handle.seq,
            descriptors.as_mut_ptr(),
            MAXIMUM_DESCRIPTORS as c_uint,
            POLLIN,
        )
    };
    let count = count.clamp(0, MAXIMUM_DESCRIPTORS as c_int) as usize;
    while !stop.load(Ordering::Acquire) {
        if count == 0 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        } else {
            // SAFETY: `descriptors[..count]` was filled by alsa-lib.
            let ready = unsafe { poll(descriptors.as_mut_ptr(), count as c_ulong, 20) };
            if ready <= 0 {
                continue;
            }
        }
        loop {
            let mut event: *mut UmpEvent = std::ptr::null_mut();
            // SAFETY: the handle is open; `event` is a valid out pointer.
            let result = unsafe { (handle.api.ump_event_input)(handle.seq, &mut event) };
            if result == -ENOSPC {
                overruns.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if result < 0 {
                break;
            }
            // SAFETY: on success alsa-lib points `event` at a complete event
            // in its input buffer, valid until the next input call.
            let Some(event) = (unsafe { event.as_ref() }) else {
                continue;
            };
            if event.flags & SND_SEQ_EVENT_UMP == 0 {
                // A system announcement or other non-UMP event.
                continue;
            }
            let size = UmpPacket::word_count(event.ump[0]).min(4);
            let _ = producer.push_words_received(
                0,
                UmpProtocol::Midi2,
                &event.ump[..size],
                Instant::now(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn port_ids_follow_midir() {
        assert_eq!(parse_port_id("128:0"), Some((128, 0)));
        assert_eq!(parse_port_id("14"), None);
        assert_eq!(parse_port_id("300:0"), None);
    }

    /// A MIDI 2.0 sequencer client (a native UMP source, as a MIDI 2.0
    /// device or application presents itself) reaches the input with a
    /// 16-bit velocity and a per-note pitch bend unchanged, so no MIDI 1 step
    /// lies in between. Needs the ALSA sequencer with UMP support (kernel 6.5
    /// or later, alsa-lib 1.2.10 or later), so it is ignored by default:
    /// `cargo test -p ravet-midi-device native_ump -- --ignored`.
    #[test]
    #[ignore = "needs the ALSA sequencer with UMP support"]
    fn a_native_ump_source_reaches_the_input_unchanged() {
        type Output = unsafe extern "C" fn(*mut Seq, *mut UmpEvent) -> c_int;
        type Drain = unsafe extern "C" fn(*mut Seq) -> c_int;
        type ClientId = unsafe extern "C" fn(*mut Seq) -> c_int;
        const OPEN_OUTPUT: c_int = 1;
        const CAP_READ: c_uint = 1;
        const CAP_SUBS_READ: c_uint = 1 << 5;
        const QUEUE_DIRECT: u8 = 253;
        const ADDRESS_SUBSCRIBERS: u8 = 254;
        const ADDRESS_UNKNOWN: u8 = 253;
        // SAFETY: loading the system alsa-lib runs only its initialisers.
        let library = unsafe { libloading::Library::new("libasound.so.2") }.unwrap();
        // SAFETY: alsa-lib's symbol has this signature.
        let output: Output = *unsafe { library.get(b"snd_seq_ump_event_output\0") }.unwrap();
        // SAFETY: alsa-lib's symbol has this signature.
        let drain: Drain = *unsafe { library.get(b"snd_seq_drain_output\0") }.unwrap();
        // SAFETY: alsa-lib's symbol has this signature.
        let client_id: ClientId = *unsafe { library.get(b"snd_seq_client_id\0") }.unwrap();
        let api = Api::load().unwrap();
        let mut seq = std::ptr::null_mut();
        // SAFETY: `seq` is a valid out pointer and the name is terminated.
        assert!(unsafe { (api.open)(&mut seq, c"default".as_ptr(), OPEN_OUTPUT, 0) } >= 0);
        let source = Handle { api, seq };
        // SAFETY: the handle is open; names are terminated.
        let (client, port) = unsafe {
            assert!((source.api.set_client_midi_version)(seq, SND_SEQ_CLIENT_UMP_MIDI_2_0) >= 0);
            assert!((source.api.set_client_name)(seq, c"RAVET UMP test source".as_ptr()) >= 0);
            let port = (source.api.create_simple_port)(
                seq,
                c"RAVET UMP test source".as_ptr(),
                CAP_READ | CAP_SUBS_READ,
                SND_SEQ_PORT_TYPE_MIDI_GENERIC | SND_SEQ_PORT_TYPE_APPLICATION,
            );
            (client_id(seq), port)
        };
        assert!(client >= 0 && port >= 0);
        let (input, mut receiver) =
            AlsaUmpInput::connect("RAVET UMP test input", &format!("{client}:{port}"), 64).unwrap();
        // Group 0, channel 3: note on key 60 with velocity 0x1234, then a
        // per-note pitch bend on that key.
        let sent = [[0x4092_3c00, 0x1234_0000], [0x4062_3c00, 0x8765_4321]];
        for words in sent {
            let mut event = UmpEvent {
                kind: 0,
                flags: SND_SEQ_EVENT_UMP,
                tag: 0,
                queue: QUEUE_DIRECT,
                time: [0; 2],
                source: [0, port as u8],
                destination: [ADDRESS_SUBSCRIBERS, ADDRESS_UNKNOWN],
                ump: [words[0], words[1], 0, 0],
            };
            // SAFETY: the handle is open and the event is a complete UMP event.
            assert!(unsafe { output(seq, &mut event) } >= 0);
        }
        // SAFETY: the handle is open.
        assert!(unsafe { drain(seq) } >= 0);
        let mut received = Vec::new();
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while received.len() < sent.len() && Instant::now() < deadline {
            match receiver.pop_received() {
                Some((record, _)) => {
                    assert_eq!(record.protocol, UmpProtocol::Midi2);
                    received.push(record.packet.as_words().to_vec());
                }
                None => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
        assert_eq!(received, sent.map(|words| words.to_vec()).to_vec());
        assert_eq!(input.overruns(), 0);
        drop(input);
        drop(source);
    }
}
