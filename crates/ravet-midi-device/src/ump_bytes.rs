//! MIDI 1 byte messages to and from UMP words, for backends that carry UMP
//! but serve MIDI 1 consumers (Windows MIDI Services; see decision 0315).
//! Portable, and allocation-free after [`UmpToMidi1::new`].
use crate::{MAXIMUM_PACKET_BYTES, MidiDeviceError, validate_packet};
use ravet_foundation::{
    Midi2Kind, Midi2Message, MidiMessage, SysExForm, UmpMidi1, UmpPacket, UmpSysExChunk,
};

/// Most UMP words [`midi1_to_ump`] writes for one packet: a SysEx message of
/// [`MAXIMUM_PACKET_BYTES`] carries 1,022 data bytes in 171 two-word SysEx7
/// packets.
pub const MAXIMUM_PACKET_WORDS: usize = (MAXIMUM_PACKET_BYTES - 2).div_ceil(6) * 2;

/// Write one complete MIDI 1 packet (as [`validate_packet`] accepts) as MIDI
/// 1.0 protocol UMP on `group` (0 to 15): system messages as type 1, channel
/// voice as type 2 and SysEx as type 3 SysEx7 packets of up to six data bytes.
/// Returns the number of words written. No protocol conversion takes place.
pub fn midi1_to_ump(
    bytes: &[u8],
    group: u8,
    words: &mut [u32; MAXIMUM_PACKET_WORDS],
) -> Result<usize, MidiDeviceError> {
    validate_packet(bytes)?;
    if group > 15 {
        return Err(MidiDeviceError::InvalidPacket);
    }
    if let [0xf0, payload @ .., 0xf7] = bytes {
        let count = payload.len().div_ceil(6).max(1);
        for index in 0..count {
            let form = match (index == 0, index + 1 == count) {
                (true, true) => SysExForm::Complete,
                (true, false) => SysExForm::Start,
                (false, false) => SysExForm::Continue,
                (false, true) => SysExForm::End,
            };
            let chunk = &payload[index * 6..((index + 1) * 6).min(payload.len())];
            let packet = UmpSysExChunk::new(group, None, form, chunk)
                .map_err(|_| MidiDeviceError::InvalidPacket)?
                .packet();
            words[index * 2..index * 2 + 2].copy_from_slice(packet.as_words());
        }
        return Ok(count * 2);
    }
    let message = MidiMessage::from_bytes(bytes).map_err(|_| MidiDeviceError::InvalidPacket)?;
    let packet = UmpMidi1::new(group, message)
        .map_err(|_| MidiDeviceError::InvalidPacket)?
        .packet();
    words[0] = packet.as_words()[0];
    Ok(1)
}

/// Turns UMP packets from any group into MIDI 1 byte messages, as a MIDI 1
/// port that merges an endpoint's groups would see them:
///
/// - System (type 1) and MIDI 1 channel voice (type 2) messages unchanged.
/// - SysEx7 (type 3) reassembled per group into whole `F0 ... F7` messages of
///   up to [`MAXIMUM_PACKET_BYTES`]; longer or malformed sequences are dropped.
/// - MIDI 2.0 channel voice (type 4) by the default translation of the UMP
///   specification (M2-104-UM 1.1.2, appendix D.2): 16-bit velocities and
///   32-bit values keep their high bits, a note-on never gets velocity 0,
///   bank-selected program changes add bank select, and registered or
///   assignable controllers become RPN or NRPN controller sequences.
///   Per-note messages and relative controllers have no MIDI 1 form and are
///   dropped.
/// - Utility messages (type 0) are ignored; other types are dropped.
///
/// Dropped packets are counted ([`UmpToMidi1::dropped`]).
pub struct UmpToMidi1 {
    /// One SysEx message in progress per group, `F0` included.
    sysex: Box<[[u8; MAXIMUM_PACKET_BYTES]; 16]>,
    /// Bytes used per group; 0 when idle.
    used: [usize; 16],
    /// The group's message overflowed: skip to its end.
    overflowed: [bool; 16],
    dropped: u64,
}

impl Default for UmpToMidi1 {
    fn default() -> Self {
        Self::new()
    }
}

impl UmpToMidi1 {
    /// Allocates the SysEx storage (16 KiB); call outside callbacks.
    pub fn new() -> Self {
        Self {
            sysex: Box::new([[0; MAXIMUM_PACKET_BYTES]; 16]),
            used: [0; 16],
            overflowed: [false; 16],
            dropped: 0,
        }
    }
    /// Packets (or SysEx messages) dropped so far.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// Translate one packet, passing each resulting message to `emit`: up to
    /// four for a MIDI 2.0 controller, a whole message when a SysEx7 packet
    /// completes one, none for utility messages and incomplete SysEx.
    pub fn push(&mut self, packet: UmpPacket, mut emit: impl FnMut(&[u8])) {
        match packet.message_type() {
            0 => {}
            1 | 2 => match UmpMidi1::from_packet(packet) {
                Ok(midi) => emit(midi.message().as_bytes()),
                Err(_) => self.dropped += 1,
            },
            3 => self.sysex7(packet, emit),
            4 => {
                if !midi2_to_midi1(packet, &mut emit) {
                    self.dropped += 1;
                }
            }
            _ => self.dropped += 1,
        }
    }
    fn sysex7(&mut self, packet: UmpPacket, mut emit: impl FnMut(&[u8])) {
        let Ok(chunk) = UmpSysExChunk::from_packet(packet) else {
            self.dropped += 1;
            return;
        };
        let group = usize::from(chunk.group() & 15);
        let in_progress = self.used[group] > 0 || self.overflowed[group];
        match chunk.form() {
            SysExForm::Complete | SysExForm::Start => {
                if in_progress {
                    // An unfinished message is abandoned.
                    self.dropped += 1;
                }
                self.sysex[group][0] = 0xf0;
                self.used[group] = 1;
                self.overflowed[group] = false;
            }
            SysExForm::Continue | SysExForm::End if !in_progress => {
                self.dropped += 1;
                return;
            }
            _ => {}
        }
        if !self.overflowed[group] {
            let payload = chunk.payload();
            let used = self.used[group];
            if used + payload.len() + 1 > MAXIMUM_PACKET_BYTES {
                self.overflowed[group] = true;
                self.used[group] = 0;
            } else {
                self.sysex[group][used..used + payload.len()].copy_from_slice(payload);
                self.used[group] = used + payload.len();
            }
        }
        if matches!(chunk.form(), SysExForm::Complete | SysExForm::End) {
            if self.overflowed[group] {
                self.overflowed[group] = false;
                self.dropped += 1;
                return;
            }
            let length = self.used[group] + 1;
            self.sysex[group][length - 1] = 0xf7;
            self.used[group] = 0;
            emit(&self.sysex[group][..length]);
        }
    }
}

/// The default MIDI 2.0 to MIDI 1 translation of one type 4 packet; false
/// when it has no MIDI 1 form.
fn midi2_to_midi1(packet: UmpPacket, emit: &mut impl FnMut(&[u8])) -> bool {
    let Ok(message) = Midi2Message::from_packet(packet) else {
        return false;
    };
    let c = message.channel();
    let seven = |value: u32| (value >> 25) as u8;
    match message.kind() {
        Midi2Kind::NoteOn { key, velocity, .. } => {
            emit(&[0x90 | c, key, ((velocity >> 9) as u8).max(1)])
        }
        Midi2Kind::NoteOff { key, velocity, .. } => emit(&[0x80 | c, key, (velocity >> 9) as u8]),
        Midi2Kind::PolyPressure { key, value } => emit(&[0xa0 | c, key, seven(value)]),
        Midi2Kind::ControlChange { controller, value } => {
            emit(&[0xb0 | c, controller, seven(value)])
        }
        Midi2Kind::ChannelPressure { value } => emit(&[0xd0 | c, seven(value)]),
        Midi2Kind::PitchBend { value } => {
            let bend = value >> 18;
            emit(&[0xe0 | c, (bend & 127) as u8, (bend >> 7) as u8])
        }
        Midi2Kind::ProgramChange { program, bank } => {
            if let Some((msb, lsb)) = bank {
                emit(&[0xb0 | c, 0, msb]);
                emit(&[0xb0 | c, 32, lsb]);
            }
            emit(&[0xc0 | c, program])
        }
        Midi2Kind::Controller {
            registered,
            bank,
            index,
            value,
        } => {
            let (high, low) = if registered { (101, 100) } else { (99, 98) };
            emit(&[0xb0 | c, high, bank]);
            emit(&[0xb0 | c, low, index]);
            emit(&[0xb0 | c, 6, seven(value)]);
            emit(&[0xb0 | c, 38, ((value >> 18) & 127) as u8])
        }
        // No MIDI 1 equivalent (D.2.8).
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(bytes: &[u8], group: u8) -> Vec<u32> {
        let mut words = [0; MAXIMUM_PACKET_WORDS];
        let count = midi1_to_ump(bytes, group, &mut words).unwrap();
        words[..count].to_vec()
    }
    fn translate(translator: &mut UmpToMidi1, words: &[u32]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut rest = words;
        while let Some(&first) = rest.first() {
            let size = UmpPacket::word_count(first);
            let packet = UmpPacket::from_words(&rest[..size]).unwrap();
            translator.push(packet, |bytes| out.push(bytes.to_vec()));
            rest = &rest[size..];
        }
        out
    }

    #[test]
    fn short_messages_become_type_1_and_2_on_the_group() {
        assert_eq!(words(&[0x93, 60, 100], 0), [0x2093_3c64]);
        assert_eq!(words(&[0xc5, 7], 2), [0x22c5_0700]);
        assert_eq!(words(&[0xf8], 0), [0x10f8_0000]);
        assert_eq!(words(&[0xf2, 1, 2], 15), [0x1ff2_0102]);
        let mut buffer = [0; MAXIMUM_PACKET_WORDS];
        assert!(midi1_to_ump(&[0x90, 60, 100], 16, &mut buffer).is_err());
        assert!(midi1_to_ump(&[0x90, 200, 100], 0, &mut buffer).is_err());
        assert!(midi1_to_ump(&[0xf7], 0, &mut buffer).is_err());
    }

    #[test]
    fn sysex_becomes_sysex7_packets_and_back() {
        assert_eq!(words(&[0xf0, 0xf7], 0), [0x3000_0000, 0]);
        assert_eq!(words(&[0xf0, 1, 2, 3, 0xf7], 1), [0x3103_0102, 0x0300_0000]);
        let thirteen: Vec<u8> = [0xf0].into_iter().chain(1..=13).chain([0xf7]).collect();
        let packets = words(&thirteen, 0);
        // Start (6), continue (6), end (1).
        assert_eq!(packets.len(), 6);
        assert_eq!(packets[0] >> 16, 0x3016);
        assert_eq!(packets[2] >> 16, 0x3026);
        assert_eq!(packets[4] >> 16, 0x3031);
        let mut translator = UmpToMidi1::new();
        for length in [0, 1, 5, 6, 7, 12, 13, 600, MAXIMUM_PACKET_BYTES - 2] {
            let message: Vec<u8> = [0xf0]
                .into_iter()
                .chain((0..length).map(|i| (i % 128) as u8))
                .chain([0xf7])
                .collect();
            let packets = words(&message, 3);
            assert!(packets.len() <= MAXIMUM_PACKET_WORDS);
            assert_eq!(translate(&mut translator, &packets), [message]);
        }
        assert_eq!(translator.dropped(), 0);
    }

    #[test]
    fn short_messages_round_trip() {
        let mut translator = UmpToMidi1::new();
        for message in [
            &[0x80, 1, 2][..],
            &[0x9f, 127, 127],
            &[0xa0, 3, 4],
            &[0xb2, 7, 100],
            &[0xc3, 9],
            &[0xd4, 10],
            &[0xe5, 0, 64],
            &[0xf1, 5],
            &[0xf3, 3],
            &[0xf6],
            &[0xfa],
            &[0xfe],
            &[0xff],
        ] {
            let packets = words(message, 0);
            assert_eq!(translate(&mut translator, &packets), [message.to_vec()]);
        }
    }

    #[test]
    fn sysex_reassembles_per_group_and_drops_bad_sequences() {
        let mut translator = UmpToMidi1::new();
        let a = words(&[0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7], 0);
        let b = words(&[0xf0, 9, 9, 9, 9, 9, 9, 9, 0xf7], 1);
        // Interleaved groups: start A, start B, end A, end B.
        let interleaved = [a[0], a[1], b[0], b[1], a[2], a[3], b[2], b[3]];
        assert_eq!(
            translate(&mut translator, &interleaved),
            [
                vec![0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7],
                vec![0xf0, 9, 9, 9, 9, 9, 9, 9, 0xf7]
            ]
        );
        // A stray end, then a start abandoned by a new start.
        assert!(translate(&mut translator, &a[2..]).is_empty());
        assert_eq!(translator.dropped(), 1);
        let restarted = [a[0], a[1], a[0], a[1], a[2], a[3]];
        assert_eq!(translate(&mut translator, &restarted).len(), 1);
        assert_eq!(translator.dropped(), 2);
        // Longer than a MIDI 1 packet: start plus 171 continues.
        let mut long = vec![0x3016_0000, 0];
        for _ in 0..171 {
            long.extend([0x3026_0000, 0]);
        }
        long.extend([0x3030_0000, 0]);
        assert!(translate(&mut translator, &long).is_empty());
        assert_eq!(translator.dropped(), 3);
        // The group recovers.
        assert_eq!(translate(&mut translator, &a).len(), 1);
    }

    #[test]
    fn midi2_uses_the_default_translation() {
        let mut translator = UmpToMidi1::new();
        let channel_voice =
            |status: u32, index: u32, data: u32| [0x4000_0000 | status << 16 | index, data];
        // Note on, velocity 0xC924 -> 100; velocity 1 -> 1, not 0.
        assert_eq!(
            translate(&mut translator, &channel_voice(0x93, 60 << 8, 0xc924_0000)),
            [vec![0x93, 60, 100]]
        );
        assert_eq!(
            translate(&mut translator, &channel_voice(0x90, 60 << 8, 0x0001_0000)),
            [vec![0x90, 60, 1]]
        );
        assert_eq!(
            translate(&mut translator, &channel_voice(0x80, 60 << 8, 0x8000_0000)),
            [vec![0x80, 60, 64]]
        );
        assert_eq!(
            translate(&mut translator, &channel_voice(0xb1, 7 << 8, 0xffff_ffff)),
            [vec![0xb1, 7, 127]]
        );
        assert_eq!(
            translate(&mut translator, &channel_voice(0xd0, 0, 0x4000_0000)),
            [vec![0xd0, 32]]
        );
        // Centre bend.
        assert_eq!(
            translate(&mut translator, &channel_voice(0xe0, 0, 0x8000_0000)),
            [vec![0xe0, 0, 64]]
        );
        // Program 5 with bank 1/2 (bank valid flag set).
        assert_eq!(
            translate(
                &mut translator,
                &channel_voice(0xc0, 1, 5 << 24 | 1 << 8 | 2)
            ),
            [vec![0xb0, 0, 1], vec![0xb0, 32, 2], vec![0xc0, 5]]
        );
        // Registered controller bank 0 index 0 (pitch bend range).
        assert_eq!(
            translate(&mut translator, &channel_voice(0x20, 0, 0x0400_0000)),
            [
                vec![0xb0, 101, 0],
                vec![0xb0, 100, 0],
                vec![0xb0, 6, 2],
                vec![0xb0, 38, 0]
            ]
        );
        assert_eq!(translator.dropped(), 0);
        // Per-note pitch bend has no MIDI 1 form.
        assert!(translate(&mut translator, &channel_voice(0x60, 60 << 8, 0)).is_empty());
        assert_eq!(translator.dropped(), 1);
        // Utility NOOP is ignored without counting; SysEx8 is dropped.
        assert!(translate(&mut translator, &[0x0000_0000]).is_empty());
        assert!(translate(&mut translator, &[0x5000_0000, 0, 0, 0]).is_empty());
        assert_eq!(translator.dropped(), 2);
    }
}
