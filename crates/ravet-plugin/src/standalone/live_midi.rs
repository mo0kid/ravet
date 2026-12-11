//! MIDI input changes while audio runs.
//!
//! The engine reads its MIDI inputs on the audio thread. The session adds and
//! removes inputs without stopping the stream by sending [`InputChange`]s
//! through a wait-free queue; the engine applies them at the start of its
//! next block. Slots are reserved up front ([`MAXIMUM_MIDI_INPUTS`] of each
//! kind), so applying a change never allocates, and removed receivers go back
//! to the session through a second queue to be freed off the audio thread.
use super::MAXIMUM_MIDI_INPUTS;
use ravet_midi_device::{MidiReceiver, UmpReceiver};

/// A MIDI input's receiving end, as the engine holds it.
pub(super) enum Input {
    Midi(MidiReceiver),
    Ump(UmpReceiver),
}

/// A change to the engine's inputs, identified by a session-chosen key.
pub(super) enum InputChange {
    Add(u32, Input),
    Remove(u32),
}

/// Queue room: every slot can be added and removed between two blocks.
const QUEUE: usize = 4 * MAXIMUM_MIDI_INPUTS;

/// Keys of the inputs an engine starts with: MIDI 1 inputs are numbered from
/// 0, UMP inputs from `UMP_KEYS`, and later additions from `FIRST_LIVE_KEY`.
pub(super) const UMP_KEYS: u32 = 1 << 16;
pub(super) const FIRST_LIVE_KEY: u32 = 1 << 17;

/// The engine's end: the inputs it reads, and the change queues.
pub(super) struct EngineInputs {
    pub(super) midi: Vec<(u32, MidiReceiver)>,
    pub(super) ump: Vec<(u32, UmpReceiver)>,
    changes: Option<rtrb::Consumer<InputChange>>,
    removed: Option<rtrb::Producer<Input>>,
}

impl EngineInputs {
    /// The inputs an engine starts with, with room for live changes.
    pub(super) fn new(midi: Vec<MidiReceiver>) -> Self {
        let mut slots = Vec::with_capacity(MAXIMUM_MIDI_INPUTS.max(midi.len()));
        slots.extend((0..).zip(midi));
        Self {
            midi: slots,
            ump: Vec::with_capacity(MAXIMUM_MIDI_INPUTS),
            changes: None,
            removed: None,
        }
    }
    pub(super) fn set_ump(&mut self, ump: Vec<UmpReceiver>) {
        self.ump.clear();
        self.ump.reserve(MAXIMUM_MIDI_INPUTS.max(ump.len()));
        self.ump.extend((UMP_KEYS..).zip(ump));
    }
    /// Connect a control; replaces an earlier one.
    pub(super) fn control(&mut self) -> InputControl {
        let (changes, consumer) = rtrb::RingBuffer::new(QUEUE);
        let (producer, removed) = rtrb::RingBuffer::new(QUEUE);
        self.changes = Some(consumer);
        self.removed = Some(producer);
        InputControl { changes, removed }
    }
    /// Apply pending changes; audio thread, allocation-free. An addition that
    /// finds no free slot is handed back like a removal.
    pub(super) fn apply(&mut self) {
        let Some(changes) = self.changes.as_mut() else {
            return;
        };
        while let Ok(change) = changes.pop() {
            let returned = match change {
                InputChange::Add(key, Input::Midi(receiver)) => {
                    if self.midi.len() < self.midi.capacity() {
                        self.midi.push((key, receiver));
                        None
                    } else {
                        Some(Input::Midi(receiver))
                    }
                }
                InputChange::Add(key, Input::Ump(receiver)) => {
                    if self.ump.len() < self.ump.capacity() {
                        self.ump.push((key, receiver));
                        None
                    } else {
                        Some(Input::Ump(receiver))
                    }
                }
                InputChange::Remove(key) => {
                    if let Some(at) = self.midi.iter().position(|(k, _)| *k == key) {
                        Some(Input::Midi(self.midi.swap_remove(at).1))
                    } else {
                        self.ump
                            .iter()
                            .position(|(k, _)| *k == key)
                            .map(|at| Input::Ump(self.ump.swap_remove(at).1))
                    }
                }
            };
            if let (Some(input), Some(removed)) = (returned, self.removed.as_mut()) {
                // The queue holds every slot twice over, so it has room; if it
                // somehow had none the receiver would be freed here.
                let _ = removed.push(input);
            }
        }
    }
}

/// The session's end of an engine's input queues.
pub(super) struct InputControl {
    changes: rtrb::Producer<InputChange>,
    removed: rtrb::Consumer<Input>,
}

impl InputControl {
    /// Queue a change; `Err` gives it back when the queue is full.
    pub(super) fn send(&mut self, change: InputChange) -> Result<(), InputChange> {
        self.changes
            .push(change)
            .map_err(|rtrb::PushError::Full(change)| change)
    }
    /// Free the receivers the engine handed back.
    pub(super) fn collect(&mut self) {
        while let Ok(input) = self.removed.pop() {
            drop(input);
        }
    }
}
