//! Framing for backends that deliver MIDI as unframed bytes: MIDI 1.0 byte
//! streams (running status, interleaved real-time bytes, SysEx split across
//! reads) and Universal MIDI Packets as big-endian 32-bit words.
//!
//! Android's MIDI service delivers both: a byte-stream device's reads may hold
//! several messages, part of one, or running-status data, and a UMP device's
//! reads hold UMP words in network byte order (decision 0316). The framers are
//! portable so they can be tested on any host. Neither allocates after
//! construction, locks or panics.
use crate::{MAXIMUM_PACKET_BYTES, UmpProtocol};
use ravet_foundation::UmpPacket;

/// Frames a MIDI 1.0 byte stream into complete messages.
///
/// - Channel voice messages may use running status; the status is kept until
///   a system common message, SysEx or another status replaces it.
/// - System real-time bytes (`F8`, `FA` to `FC`, `FE`, `FF`) are emitted at
///   once, even inside another message or SysEx, which they do not disturb.
/// - SysEx (`F0 ... F7`) is collected across reads up to
///   [`MAXIMUM_PACKET_BYTES`] including both delimiters and emitted whole.
///   Longer messages, SysEx interrupted by another status byte, and stray
///   `F7` bytes are dropped and counted.
/// - Data bytes without a status, and the undefined `F4`, `F5`, `F9` and `FD`,
///   are dropped and counted.
pub struct MidiByteFramer {
    /// Status of the message in progress or the running status; 0 when none.
    status: u8,
    data: [u8; 2],
    /// Data bytes collected for `status`.
    count: usize,
    /// Data bytes `status` needs.
    needed: usize,
    /// `status` is a channel voice status that may run.
    running: bool,
    sysex: Box<[u8; MAXIMUM_PACKET_BYTES]>,
    /// Bytes of the SysEx in progress, `F0` included; 0 when none.
    sysex_used: usize,
    /// The SysEx in progress is too long: skip to its end.
    sysex_overflow: bool,
    dropped: u64,
}

impl Default for MidiByteFramer {
    fn default() -> Self {
        Self::new()
    }
}

impl MidiByteFramer {
    /// Allocates the SysEx storage; create on a control thread.
    pub fn new() -> Self {
        Self {
            status: 0,
            data: [0; 2],
            count: 0,
            needed: 0,
            running: false,
            sysex: Box::new([0; MAXIMUM_PACKET_BYTES]),
            sysex_used: 0,
            sysex_overflow: false,
            dropped: 0,
        }
    }
    /// Bytes or messages dropped so far (each dropped SysEx counts once).
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
    /// Forget running status and any message in progress (a SysEx in progress
    /// counts as dropped), as after a device reconnects.
    pub fn reset(&mut self) {
        self.abandon_sysex();
        self.status = 0;
        self.count = 0;
        self.needed = 0;
        self.running = false;
    }
    fn in_sysex(&self) -> bool {
        self.sysex_used > 0 || self.sysex_overflow
    }
    fn abandon_sysex(&mut self) {
        if self.in_sysex() {
            self.dropped += 1;
        }
        self.sysex_used = 0;
        self.sysex_overflow = false;
    }
    /// Feed bytes; `emit` receives each complete message (a valid
    /// [`crate::validate_packet`] packet) in stream order.
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(&[u8])) {
        for &byte in bytes {
            self.byte(byte, &mut emit);
        }
    }
    fn byte(&mut self, byte: u8, emit: &mut impl FnMut(&[u8])) {
        match byte {
            // Real-time: interleaves with anything.
            0xf8 | 0xfa..=0xfc | 0xfe | 0xff => emit(&[byte]),
            0xf9 | 0xfd => self.dropped += 1,
            0xf0 => {
                self.abandon_sysex();
                self.clear_status();
                self.sysex[0] = 0xf0;
                self.sysex_used = 1;
            }
            0xf7 => {
                if !self.in_sysex() {
                    self.dropped += 1;
                } else if self.sysex_overflow {
                    self.abandon_sysex();
                } else {
                    // Room was kept for the terminator.
                    self.sysex[self.sysex_used] = 0xf7;
                    let length = self.sysex_used + 1;
                    self.sysex_used = 0;
                    emit(&self.sysex[..length]);
                }
            }
            0x80..=0xf6 => {
                // Any other status ends a SysEx without its terminator.
                self.abandon_sysex();
                self.clear_status();
                let (needed, running) = match byte {
                    0x80..=0xbf | 0xe0..=0xef => (2, true),
                    0xc0..=0xdf => (1, true),
                    0xf1 | 0xf3 => (1, false),
                    0xf2 => (2, false),
                    0xf6 => (0, false),
                    // F4 and F5 are undefined.
                    _ => {
                        self.dropped += 1;
                        return;
                    }
                };
                if needed == 0 {
                    emit(&[byte]);
                    return;
                }
                self.status = byte;
                self.needed = needed;
                self.running = running;
            }
            data => {
                if self.in_sysex() {
                    if self.sysex_overflow {
                        return;
                    }
                    // Keep one byte for F7.
                    if self.sysex_used + 1 >= MAXIMUM_PACKET_BYTES {
                        self.sysex_overflow = true;
                        self.sysex_used = 0;
                        return;
                    }
                    self.sysex[self.sysex_used] = data;
                    self.sysex_used += 1;
                    return;
                }
                if self.status == 0 {
                    self.dropped += 1;
                    return;
                }
                self.data[self.count] = data;
                self.count += 1;
                if self.count == self.needed {
                    let message = [self.status, self.data[0], self.data[1]];
                    emit(&message[..=self.needed]);
                    self.count = 0;
                    if !self.running {
                        self.clear_status();
                    }
                }
            }
        }
    }
    fn clear_status(&mut self) {
        if self.count > 0 {
            // An incomplete message.
            self.dropped += 1;
        }
        self.status = 0;
        self.count = 0;
        self.needed = 0;
        self.running = false;
    }
}

/// Assembles Universal MIDI Packets from bytes holding 32-bit words in
/// big-endian (network) order, the order Android delivers for UMP devices.
/// Words and packets may be split across reads. Each packet's length follows
/// from its message type ([`UmpPacket::word_count`]).
#[derive(Clone, Debug, Default)]
pub struct UmpByteAssembler {
    word: [u8; 4],
    /// Bytes of the word in progress.
    bytes: usize,
    words: [u32; 4],
    /// Words of the packet in progress.
    count: usize,
}

impl UmpByteAssembler {
    pub const fn new() -> Self {
        Self {
            word: [0; 4],
            bytes: 0,
            words: [0; 4],
            count: 0,
        }
    }
    /// Discard a partial word or packet, as after a device reconnects.
    pub fn reset(&mut self) {
        self.bytes = 0;
        self.count = 0;
    }
    /// Whether a partial word or packet is waiting for more bytes.
    pub fn is_partial(&self) -> bool {
        self.bytes > 0 || self.count > 0
    }
    /// Feed bytes; `emit` receives each complete packet in order.
    pub fn push(&mut self, bytes: &[u8], mut emit: impl FnMut(UmpPacket)) {
        for &byte in bytes {
            self.word[self.bytes] = byte;
            self.bytes += 1;
            if self.bytes < 4 {
                continue;
            }
            self.bytes = 0;
            self.words[self.count] = u32::from_be_bytes(self.word);
            self.count += 1;
            let size = UmpPacket::word_count(self.words[0]);
            if self.count == size {
                self.count = 0;
                // Cannot fail: the length matches the first word's type.
                if let Ok(packet) = UmpPacket::from_words(&self.words[..size]) {
                    emit(packet);
                }
            }
        }
    }
}

/// How a device delivers its data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AndroidTransport {
    /// MIDI 1.0 byte stream (`MidiManager.TRANSPORT_MIDI_BYTE_STREAM`).
    ByteStream,
    /// Universal MIDI Packets (`TRANSPORT_UNIVERSAL_MIDI_PACKETS`, API 33),
    /// labelled with the device's default protocol (MIDI 1.0 or 2.0 in UMP).
    Ump(UmpProtocol),
}

impl AndroidTransport {
    /// The transport for a `MidiDeviceInfo.getDefaultProtocol()` value: -1
    /// (unknown, a byte-stream device) gives [`AndroidTransport::ByteStream`],
    /// 17 and 18 (MIDI 2.0) give UMP MIDI 2.0, and 0 to 4 (MIDI-CI negotiation
    /// or MIDI 1.0 in UMP) give UMP MIDI 1.0. Other values are refused.
    pub fn from_default_protocol(protocol: i32) -> Option<Self> {
        match protocol {
            -1 => Some(Self::ByteStream),
            0..=4 => Some(Self::Ump(UmpProtocol::Midi1)),
            17 | 18 => Some(Self::Ump(UmpProtocol::Midi2)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(framer: &mut MidiByteFramer, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        framer.push(bytes, |message| {
            crate::validate_packet(message).expect("valid packet");
            out.push(message.to_vec());
        });
        out
    }

    #[test]
    fn several_messages_in_one_read() {
        let mut framer = MidiByteFramer::new();
        let out = frame(&mut framer, &[0x90, 60, 100, 0x80, 60, 0, 0xc2, 5]);
        assert_eq!(out, [vec![0x90, 60, 100], vec![0x80, 60, 0], vec![0xc2, 5]]);
        assert_eq!(framer.dropped(), 0);
    }

    #[test]
    fn running_status_and_split_reads() {
        let mut framer = MidiByteFramer::new();
        assert!(frame(&mut framer, &[0x91, 64]).is_empty());
        assert_eq!(frame(&mut framer, &[100, 67]), [vec![0x91, 64, 100]]);
        assert_eq!(
            frame(&mut framer, &[90, 64, 0]),
            [vec![0x91, 67, 90], vec![0x91, 64, 0]]
        );
        // Program change runs too.
        assert_eq!(
            frame(&mut framer, &[0xc0, 1, 2]),
            [vec![0xc0, 1], vec![0xc0, 2]]
        );
    }

    #[test]
    fn real_time_interleaves_without_breaking_messages() {
        let mut framer = MidiByteFramer::new();
        let out = frame(&mut framer, &[0x90, 0xf8, 60, 0xfe, 100, 62, 0xfa, 101]);
        assert_eq!(
            out,
            [
                vec![0xf8],
                vec![0xfe],
                vec![0x90, 60, 100],
                vec![0xfa],
                vec![0x90, 62, 101]
            ]
        );
    }

    #[test]
    fn system_common_cancels_running_status() {
        let mut framer = MidiByteFramer::new();
        let out = frame(&mut framer, &[0xb0, 7, 100, 0xf2, 1, 2, 7, 0xf6, 0xf3, 4]);
        assert_eq!(
            out,
            [
                vec![0xb0, 7, 100],
                vec![0xf2, 1, 2],
                vec![0xf6],
                vec![0xf3, 4]
            ]
        );
        // The data byte 7 after the song position had no status.
        assert_eq!(framer.dropped(), 1);
    }

    #[test]
    fn sysex_across_reads_with_real_time_inside() {
        let mut framer = MidiByteFramer::new();
        assert!(frame(&mut framer, &[0xf0, 0x7e, 0x7f]).is_empty());
        let out = frame(&mut framer, &[0x06, 0xf8, 0x01, 0xf7, 0x90, 1, 2]);
        assert_eq!(
            out,
            [
                vec![0xf8],
                vec![0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7],
                vec![0x90, 1, 2]
            ]
        );
    }

    #[test]
    fn interrupted_overlong_and_stray_sysex_are_dropped() {
        let mut framer = MidiByteFramer::new();
        // Interrupted by a status byte: the note still arrives.
        assert_eq!(
            frame(&mut framer, &[0xf0, 1, 2, 0x90, 60, 1]),
            [vec![0x90, 60, 1]]
        );
        assert_eq!(framer.dropped(), 1);
        // Stray terminator.
        assert!(frame(&mut framer, &[0xf7]).is_empty());
        assert_eq!(framer.dropped(), 2);
        // Exactly the limit passes, one more byte is dropped.
        let mut message = vec![0xf0];
        message.extend(std::iter::repeat_n(0x11, MAXIMUM_PACKET_BYTES - 2));
        message.push(0xf7);
        assert_eq!(frame(&mut framer, &message), [message.clone()]);
        let mut long = vec![0xf0];
        long.extend(std::iter::repeat_n(0x11, MAXIMUM_PACKET_BYTES - 1));
        long.push(0xf7);
        assert!(frame(&mut framer, &long).is_empty());
        assert_eq!(framer.dropped(), 3);
        // The framer recovers.
        assert_eq!(frame(&mut framer, &[0xe0, 0, 64]), [vec![0xe0, 0, 64]]);
    }

    #[test]
    fn undefined_and_orphan_bytes_are_dropped() {
        let mut framer = MidiByteFramer::new();
        assert!(frame(&mut framer, &[0x40, 0xf4, 0xf5, 0xf9, 0xfd]).is_empty());
        assert_eq!(framer.dropped(), 5);
        // An incomplete message replaced by another status is counted.
        assert_eq!(frame(&mut framer, &[0x90, 60, 0xd0, 9]), [vec![0xd0, 9]]);
        assert_eq!(framer.dropped(), 6);
        framer.push(&[0xf0, 1], |_| {});
        framer.reset();
        assert_eq!(framer.dropped(), 7);
        assert!(frame(&mut framer, &[5]).is_empty());
    }

    fn assemble(assembler: &mut UmpByteAssembler, bytes: &[u8]) -> Vec<Vec<u32>> {
        let mut out = Vec::new();
        assembler.push(bytes, |packet| out.push(packet.as_words().to_vec()));
        out
    }

    #[test]
    fn ump_words_are_big_endian_and_sized_by_type() {
        let mut assembler = UmpByteAssembler::new();
        // A MIDI 2.0 note-on (two words), a MIDI 1.0 channel voice packet (one
        // word) and a utility NOOP (one word).
        let bytes = [
            0x40, 0x90, 0x3c, 0x00, 0xff, 0xff, 0x00, 0x00, 0x20, 0x90, 0x3c, 0x64, 0x00, 0x00,
            0x00, 0x00,
        ];
        assert_eq!(
            assemble(&mut assembler, &bytes),
            [vec![0x4090_3c00, 0xffff_0000], vec![0x2090_3c64], vec![0]]
        );
        assert!(!assembler.is_partial());
    }

    #[test]
    fn ump_packets_split_across_reads() {
        let mut assembler = UmpByteAssembler::new();
        // A four-word SysEx8/mixed-data packet (type 5) fed one byte at a time.
        let words = [0x5001_0203u32, 0x0405_0607, 0x0809_0a0b, 0x0c0d_0e0f];
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        let mut out = Vec::new();
        for byte in &bytes[..15] {
            out.extend(assemble(&mut assembler, &[*byte]));
            assert!(assembler.is_partial());
        }
        out.extend(assemble(&mut assembler, &bytes[15..]));
        assert_eq!(out, [words.to_vec()]);
        // A partial packet is discarded by reset.
        assemble(&mut assembler, &[0x40, 0x90, 0x3c, 0x00, 0x12]);
        assembler.reset();
        assert_eq!(
            assemble(&mut assembler, &[0x10, 0xf8, 0, 0]),
            [vec![0x10f8_0000]]
        );
    }

    #[test]
    fn transports_from_android_default_protocols() {
        use AndroidTransport::*;
        assert_eq!(
            AndroidTransport::from_default_protocol(-1),
            Some(ByteStream)
        );
        for protocol in 0..=4 {
            assert_eq!(
                AndroidTransport::from_default_protocol(protocol),
                Some(Ump(UmpProtocol::Midi1))
            );
        }
        for protocol in [17, 18] {
            assert_eq!(
                AndroidTransport::from_default_protocol(protocol),
                Some(Ump(UmpProtocol::Midi2))
            );
        }
        for protocol in [-2, 5, 16, 19] {
            assert_eq!(AndroidTransport::from_default_protocol(protocol), None);
        }
    }

    #[test]
    fn framing_allocates_nothing() {
        let mut framer = MidiByteFramer::new();
        let mut assembler = UmpByteAssembler::new();
        let midi = [0xf0, 1, 2, 0xf7, 0x90, 60, 100, 61, 100, 0xf8];
        let ump = [0x40, 0x90, 0x3c, 0x00, 0xff, 0xff, 0x00, 0x00];
        let mut total = 0usize;
        let allocations = allocation_counter::measure(|| {
            framer.push(&midi, |m| total += m.len());
            assembler.push(&ump, |p| total += p.as_words().len());
        });
        assert_eq!(allocations.count_total, 0);
        assert_eq!(total, 4 + 3 + 3 + 1 + 2);
    }
}
