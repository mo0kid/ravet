//! CLAP SysEx for products that declare it
//! ([`Product::with_sysex`](crate::Product::with_sysex)).
//!
//! CLAP carries SysEx as `clap_event_midi_sysex`: a pointer to bytes that the
//! host owns (input) or the plug-in owns (output). Reading and creating these
//! events are the only `unsafe` operations in the CLAP export, and both are in
//! this module. Everything else converts between whole messages and the
//! SysEx7 packets the processor sees, as CLAP MIDI 2.0 events that the bridge
//! already carries.
use clack_plugin::events::{
    Event, UnknownEvent,
    event_types::{Midi2Event, MidiSysExEvent},
    io::{EventBuffer, OutputEvents},
};
use ravet_foundation::{SysExForm, UmpPacket, UmpSysExChunk};

/// Most bytes of SysEx the plug-in sends per block, including `F0` and `F7`.
/// A message that would exceed it is dropped.
pub const MAXIMUM_OUTPUT_SYSEX_BYTES: usize = 65536;

/// The host's bytes of an input SysEx event.
#[allow(unsafe_code)]
fn host_bytes(event: &MidiSysExEvent) -> &[u8] {
    if event.buffer_ptr().is_null() || event.buffer_size() == 0 {
        return &[];
    }
    // SAFETY: CLAP requires an input SysEx event's buffer to hold `size`
    // readable bytes for the whole process call. `event` borrows the host's
    // input event list, which lives only for that call, and the returned
    // slice borrows `event`, so it cannot outlive the buffer.
    unsafe { event.data() }
}

/// Push one whole SysEx message to the host.
#[allow(unsafe_code)]
fn push_message(output: &mut OutputEvents<'_>, time: u32, port: u16, bytes: &[u8]) -> bool {
    // SAFETY: `bytes` borrows the output arena, which is not cleared or
    // reallocated before the next process call (see `SysExOutput::forward`),
    // so it outlives both `try_push` and the host's reading of this block's
    // output events.
    let event = unsafe { MidiSysExEvent::new(time, port, bytes) };
    output.try_push(event).is_ok()
}

/// Copy a host SysEx event on note port `port` into `events` as SysEx7
/// packets. All or nothing: returns false, adding nothing, when the message is
/// not valid SysEx (a data byte above 127) or needs more than `room` events.
pub fn split_input(
    event: &MidiSysExEvent,
    port: u16,
    events: &mut EventBuffer,
    room: usize,
) -> bool {
    if event.port_index() != port {
        return false;
    }
    let mut bytes = host_bytes(event);
    if let [0xf0, rest @ ..] = bytes {
        bytes = rest;
    }
    if let [rest @ .., 0xf7] = bytes {
        bytes = rest;
    }
    let packets = bytes.len().div_ceil(6).max(1);
    if packets > room || bytes.iter().any(|byte| *byte > 127) {
        return false;
    }
    let time = event.header().time();
    for index in 0..packets {
        let chunk = &bytes[(index * 6).min(bytes.len())..((index + 1) * 6).min(bytes.len())];
        let form = match (index == 0, index + 1 == packets) {
            (true, true) => SysExForm::Complete,
            (true, false) => SysExForm::Start,
            (false, false) => SysExForm::Continue,
            (false, true) => SysExForm::End,
        };
        let Ok(chunk) = UmpSysExChunk::new(0, None, form, chunk) else {
            return false;
        };
        let packet = chunk.packet();
        let mut words = [0; 4];
        words[..packet.as_words().len()].copy_from_slice(packet.as_words());
        events.push(&Midi2Event::new(time, port, words));
    }
    true
}

/// Reassembles the processor's SysEx7 packets into whole CLAP SysEx events.
pub struct SysExOutput {
    /// This block's messages, back to back; never grows past its capacity, so
    /// earlier messages keep their addresses while later ones are added.
    arena: Vec<u8>,
    /// Start of the message in progress, if any.
    pending: Option<usize>,
    dropped: u64,
}

impl SysExOutput {
    /// Allocates the arena; call on a control thread.
    pub fn new() -> Self {
        Self {
            arena: Vec::with_capacity(MAXIMUM_OUTPUT_SYSEX_BYTES),
            pending: None,
            dropped: 0,
        }
    }

    /// Messages dropped: malformed or out-of-order packets, or more than
    /// [`MAXIMUM_OUTPUT_SYSEX_BYTES`] in a block.
    #[cfg(test)]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Forward `generated` to `output` in order, replacing SysEx7 packets on
    /// note port `port` with one SysEx event per complete message. Call once
    /// per process call: the previous block's messages are released here.
    pub fn forward(&mut self, generated: &EventBuffer, port: u16, output: &mut OutputEvents<'_>) {
        // A message still in progress moves to the front; the rest is released.
        match self.pending {
            Some(start) => {
                self.arena.copy_within(start.., 0);
                self.arena.truncate(self.arena.len() - start);
                self.pending = Some(0);
            }
            None => self.arena.clear(),
        }
        for event in generated {
            match sysex_chunk(event, port) {
                Some(chunk) => self.chunk(chunk, event.header().time(), port, output),
                None => {
                    let _ = output.try_push(event);
                }
            }
        }
    }

    fn chunk(&mut self, chunk: UmpSysExChunk, time: u32, port: u16, output: &mut OutputEvents<'_>) {
        let start = match (chunk.form(), self.pending) {
            (SysExForm::Complete | SysExForm::Start, previous) => {
                if let Some(previous) = previous {
                    self.abandon(previous);
                }
                let start = self.arena.len();
                if !self.append(&[0xf0]) {
                    self.dropped += 1;
                    return;
                }
                start
            }
            (_, Some(start)) => start,
            (_, None) => {
                self.dropped += 1;
                return;
            }
        };
        self.pending = Some(start);
        if !self.append(chunk.payload()) {
            self.abandon(start);
            return;
        }
        if matches!(chunk.form(), SysExForm::Complete | SysExForm::End) {
            self.pending = None;
            if !self.append(&[0xf7]) {
                self.abandon(start);
                return;
            }
            if !push_message(output, time, port, &self.arena[start..]) {
                self.dropped += 1;
            }
        }
    }

    /// Append without reallocating: false when the arena is full.
    fn append(&mut self, bytes: &[u8]) -> bool {
        if self.arena.len() + bytes.len() > self.arena.capacity() {
            return false;
        }
        self.arena.extend_from_slice(bytes);
        true
    }

    fn abandon(&mut self, start: usize) {
        self.arena.truncate(start);
        self.pending = None;
        self.dropped += 1;
    }
}

impl Default for SysExOutput {
    fn default() -> Self {
        Self::new()
    }
}

/// The SysEx7 chunk carried by a CLAP MIDI 2.0 event on `port`, if any.
fn sysex_chunk(event: &UnknownEvent, port: u16) -> Option<UmpSysExChunk> {
    let midi = event.as_event::<Midi2Event>()?;
    let words = midi.data();
    if midi.port_index() != port || words[0] >> 28 != 3 {
        return None;
    }
    let packet = UmpPacket::from_words(&words[..2]).ok()?;
    UmpSysExChunk::from_packet(packet).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(time: u32, form: SysExForm, payload: &[u8]) -> Midi2Event {
        let packet = UmpSysExChunk::new(0, None, form, payload).unwrap().packet();
        let mut words = [0; 4];
        words[..2].copy_from_slice(packet.as_words());
        Midi2Event::new(time, 0, words)
    }
    #[allow(unsafe_code)]
    fn messages(output: &EventBuffer) -> Vec<(u32, Vec<u8>)> {
        output
            .iter()
            .filter_map(|event| {
                let sysex = event.as_event::<MidiSysExEvent>()?;
                // SAFETY: the arena that holds the bytes is still alive and
                // has not been released by another `forward`.
                Some((event.header().time(), unsafe { sysex.data() }.to_vec()))
            })
            .collect()
    }

    #[test]
    fn messages_are_reassembled_across_blocks() {
        let mut sysex = SysExOutput::new();
        let mut generated = EventBuffer::with_capacity(8);
        generated.push(&packet(3, SysExForm::Complete, &[1, 2]));
        generated.push(&packet(4, SysExForm::Start, &[1, 2, 3, 4, 5, 6]));
        let mut output = EventBuffer::with_capacity(8);
        sysex.forward(&generated, 0, &mut output.as_output());
        assert_eq!(messages(&output), [(3, vec![0xf0, 1, 2, 0xf7])]);
        // The second message finishes in the next block.
        generated.clear();
        generated.push(&packet(0, SysExForm::End, &[7]));
        output.clear();
        sysex.forward(&generated, 0, &mut output.as_output());
        assert_eq!(
            messages(&output),
            [(0, vec![0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7])]
        );
        // A stray Continue is dropped; other events pass unchanged.
        generated.clear();
        generated.push(&packet(0, SysExForm::Continue, &[1]));
        generated.push(&Midi2Event::new(1, 0, [0x2090_3c64, 0, 0, 0]));
        output.clear();
        sysex.forward(&generated, 0, &mut output.as_output());
        assert_eq!(output.len(), 1);
        assert_eq!(sysex.dropped(), 1);
    }

    #[test]
    fn oversized_messages_are_dropped() {
        let mut sysex = SysExOutput::new();
        let mut generated = EventBuffer::with_capacity(2);
        let mut output = EventBuffer::with_capacity(2);
        generated.push(&packet(0, SysExForm::Start, &[0; 6]));
        sysex.forward(&generated, 0, &mut output.as_output());
        generated.clear();
        generated.push(&packet(0, SysExForm::Continue, &[0; 6]));
        // 65,536 bytes is reached after about 10,922 Continue packets.
        for _ in 0..MAXIMUM_OUTPUT_SYSEX_BYTES / 6 {
            sysex.forward(&generated, 0, &mut output.as_output());
        }
        assert_eq!(sysex.dropped(), 1);
        assert!(output.is_empty());
    }
}
