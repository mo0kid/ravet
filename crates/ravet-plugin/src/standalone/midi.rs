//! MIDI for the standalone runner ([decision 0309], [decision 0315]): UMP
//! inputs per platform,
//! SysEx between MIDI 1 byte messages and the SysEx7 packets products see, and
//! the routing of UMP packets into the product's events.
//!
//! [decision 0309]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0309-standalone-midi2-sysex-precision.md
//! [decision 0315]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0315-windows-midi-services.md
use crate::NoteModel;
use ravet_foundation::{EventData, SysExForm, UmpMidi1, UmpPacket, UmpSysExChunk};
#[cfg(feature = "standalone")]
use ravet_midi_device::UmpReceiver;

/// Packets each UMP input holds between callbacks; long SysEx7 messages take
/// one packet per six bytes.
pub const UMP_CAPACITY: usize = 1024;

/// Most bytes of one SysEx message the runner sends to MIDI outputs, including
/// `F0` and `F7` (the MIDI 1 packet limit of `ravet-midi-device`). Longer
/// messages are dropped and counted.
pub const MAXIMUM_OUTPUT_SYSEX_BYTES: usize = ravet_midi_device::MAXIMUM_PACKET_BYTES;

/// Whether a product's note model asks for MIDI 2.0 input: `Expressive` and
/// `Midi2` products do, and get it where the platform has a UMP backend;
/// `Midi1` products always get MIDI 1, as in the plug-in exports.
pub fn wants_ump(model: NoteModel) -> bool {
    matches!(model, NoteModel::Expressive | NoteModel::Midi2)
}

/// A native UMP input connection; dropping it disconnects.
#[cfg(feature = "standalone")]
pub enum UmpConnection {
    #[cfg(target_os = "macos")]
    CoreMidi(ravet_core_midi::CoreUmpInput),
    #[cfg(target_os = "linux")]
    Alsa(ravet_midi_device::AlsaUmpInput),
    #[cfg(windows)]
    Windows(ravet_midi_device::WindowsUmpInput),
}

/// Open MIDI input `id` (an ID from [`ravet_midi_device::input_ports`]) as a
/// MIDI 2.0 protocol UMP input: CoreMIDI on macOS (the ID is the source's
/// unique ID; CoreMIDI translates MIDI 1 sources), the ALSA sequencer on Linux
/// 6.5 or later (the kernel translates MIDI 1 clients), and Windows MIDI
/// Services on Windows 11 25H2 or later for its `midisrv:` port IDs (packets
/// keep the endpoint's protocol: MIDI 1 devices send MIDI 1.0 channel voice,
/// which the note model converts as well). Fails where there is no UMP
/// backend, for WinMM port IDs, or when the backend is unavailable; the runner
/// then uses MIDI 1.
/// Android UMP input is opened from Java devices instead (the `android`
/// feature's runner).
#[cfg(feature = "standalone")]
pub fn open_ump_input(id: &str) -> Result<(UmpConnection, UmpReceiver), String> {
    #[cfg(target_os = "macos")]
    {
        // midir prints the signed CoreMIDI unique ID as unsigned.
        let source = id
            .parse::<i32>()
            .or_else(|_| id.parse::<u32>().map(|id| id as i32))
            .map_err(|_| format!("not a CoreMIDI unique ID: {id}"))?;
        let (input, receiver) = ravet_core_midi::CoreUmpInput::connect(
            "RAVET",
            "RAVET UMP input",
            source,
            ravet_midi_device::UmpProtocol::Midi2,
            UMP_CAPACITY,
        )
        .map_err(|error| error.to_string())?;
        Ok((UmpConnection::CoreMidi(input), receiver))
    }
    #[cfg(target_os = "linux")]
    {
        let (input, receiver) =
            ravet_midi_device::AlsaUmpInput::connect("RAVET UMP input", id, UMP_CAPACITY)
                .map_err(|error| error.to_string())?;
        Ok((UmpConnection::Alsa(input), receiver))
    }
    #[cfg(windows)]
    {
        let (input, receiver) =
            ravet_midi_device::WindowsUmpInput::connect("RAVET UMP input", id, UMP_CAPACITY)
                .map_err(|error| error.to_string())?;
        Ok((UmpConnection::Windows(input), receiver))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = id;
        Err("no UMP MIDI backend on this platform".into())
    }
}

/// The SysEx7 packets (group 0) carrying one complete MIDI 1 SysEx message
/// (`F0 ... F7`), six payload bytes per packet, in order. `None` when the bytes
/// are not a complete message with seven-bit data.
pub fn sysex7_packets(message: &[u8]) -> Option<SysEx7Packets<'_>> {
    let [0xf0, payload @ .., 0xf7] = message else {
        return None;
    };
    if payload.iter().any(|byte| *byte > 127) {
        return None;
    }
    Some(SysEx7Packets {
        payload,
        index: 0,
        count: payload.len().div_ceil(6).max(1),
    })
}

/// Iterator of [`sysex7_packets`]; allocates nothing.
#[derive(Clone, Debug)]
pub struct SysEx7Packets<'a> {
    payload: &'a [u8],
    index: usize,
    count: usize,
}

impl Iterator for SysEx7Packets<'_> {
    type Item = UmpPacket;
    fn next(&mut self) -> Option<UmpPacket> {
        let index = self.index;
        if index == self.count {
            return None;
        }
        self.index += 1;
        let form = match (index == 0, index + 1 == self.count) {
            (true, true) => SysExForm::Complete,
            (true, false) => SysExForm::Start,
            (false, false) => SysExForm::Continue,
            (false, true) => SysExForm::End,
        };
        let length = self.payload.len();
        let chunk = &self.payload[(index * 6).min(length)..((index + 1) * 6).min(length)];
        // Cannot fail: group 0 and at most six seven-bit bytes.
        UmpSysExChunk::new(0, None, form, chunk)
            .ok()
            .map(UmpSysExChunk::packet)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.index;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for SysEx7Packets<'_> {}

/// What the runner does with one UMP packet from an input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UmpRoute {
    /// Deliver this event to the product (its note model then converts it).
    Deliver(EventData),
    /// Utility messages (NOOP, jitter-reduction timestamps): not for products.
    Ignore,
    /// Not representable for this product: dropped and counted.
    Drop,
}

/// Route a UMP input packet for a product with `model` that does (or does
/// not) declare SysEx:
///
/// - Utility messages (type 0) are ignored.
/// - System messages (type 1), MIDI 1 channel voice (type 2) and MIDI 2.0
///   channel voice (type 4) go to the product's note model conversion, as
///   UMP. A `Midi1` product, which never receives UMP, gets type 1 and 2 as
///   MIDI 1 messages and loses type 4.
/// - SysEx7 (type 3) on group 0 is delivered to products that declare SysEx
///   ([decision 0304]); other groups and other products drop it.
/// - Everything else (SysEx8, flex data, stream messages) is dropped.
///
/// [decision 0304]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0304-sysex-in-plugin-exports.md
pub fn route_ump(packet: UmpPacket, model: NoteModel, sysex: bool) -> UmpRoute {
    match packet.message_type() {
        0 => UmpRoute::Ignore,
        1 | 2 if model == NoteModel::Midi1 => midi1_of(packet),
        1 | 2 | 4 if model != NoteModel::Midi1 => UmpRoute::Deliver(EventData::Ump(packet)),
        3 if sysex && packet.as_words()[0] >> 24 & 0xf == 0 => {
            UmpRoute::Deliver(EventData::Ump(packet))
        }
        _ => UmpRoute::Drop,
    }
}

/// A type 1 or 2 packet as a MIDI 1 message, for `Midi1` products.
fn midi1_of(packet: UmpPacket) -> UmpRoute {
    if packet.message_type() == 2
        && let Ok(midi) = UmpMidi1::from_packet(packet)
    {
        return UmpRoute::Deliver(EventData::Midi(midi.message()));
    }
    // System messages: status and up to two data bytes in the first word.
    let word = packet.as_words()[0];
    let bytes = [(word >> 16) as u8, (word >> 8) as u8, word as u8];
    for length in 1..=3 {
        if let Ok(message) = ravet_foundation::MidiMessage::from_bytes(&bytes[..length]) {
            return UmpRoute::Deliver(EventData::Midi(message));
        }
    }
    UmpRoute::Drop
}

/// Reassembles the product's SysEx7 output packets into whole MIDI 1 SysEx
/// messages for MIDI outputs, in fixed storage owned by the engine. Messages
/// may span blocks. Malformed sequences and messages longer than
/// [`MAXIMUM_OUTPUT_SYSEX_BYTES`] are dropped and counted.
pub struct SysExBytes {
    storage: Box<[u8; MAXIMUM_OUTPUT_SYSEX_BYTES]>,
    /// Bytes of the message in progress, `F0` included; 0 when idle.
    used: usize,
    /// The message in progress overflowed: skip to its end.
    overflowed: bool,
    dropped: u64,
}

impl Default for SysExBytes {
    fn default() -> Self {
        Self::new()
    }
}

impl SysExBytes {
    /// Allocates the storage; call on a control thread.
    pub fn new() -> Self {
        Self {
            storage: Box::new([0; MAXIMUM_OUTPUT_SYSEX_BYTES]),
            used: 0,
            overflowed: false,
            dropped: 0,
        }
    }
    /// Messages dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// Forget a message in progress (counted as dropped).
    pub fn reset(&mut self) {
        if self.used > 0 || self.overflowed {
            self.dropped += 1;
        }
        self.used = 0;
        self.overflowed = false;
    }
    /// Add one SysEx7 packet; returns the whole message (`F0 ... F7`) when the
    /// packet completes one. Never allocates.
    pub fn push(&mut self, packet: UmpPacket) -> Option<&[u8]> {
        let Ok(chunk) = UmpSysExChunk::from_packet(packet) else {
            self.dropped += 1;
            return None;
        };
        if chunk.stream().is_some() {
            self.dropped += 1;
            return None;
        }
        let in_progress = self.used > 0 || self.overflowed;
        match chunk.form() {
            SysExForm::Complete | SysExForm::Start => {
                if in_progress {
                    self.reset();
                }
                self.storage[0] = 0xf0;
                self.used = 1;
            }
            SysExForm::Continue | SysExForm::End if !in_progress => {
                self.dropped += 1;
                return None;
            }
            _ => {}
        }
        if !self.overflowed {
            let payload = chunk.payload();
            if self.used + payload.len() + 1 > MAXIMUM_OUTPUT_SYSEX_BYTES {
                self.overflowed = true;
                self.used = 0;
            } else {
                self.storage[self.used..self.used + payload.len()].copy_from_slice(payload);
                self.used += payload.len();
            }
        }
        if matches!(chunk.form(), SysExForm::Complete | SysExForm::End) {
            if self.overflowed {
                self.overflowed = false;
                self.dropped += 1;
                return None;
            }
            self.storage[self.used] = 0xf7;
            let length = self.used + 1;
            self.used = 0;
            return Some(&self.storage[..length]);
        }
        None
    }
}
