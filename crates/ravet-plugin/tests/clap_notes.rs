//! Note models through the CLAP export, hosted in process (decision 0302).
#![cfg(feature = "clap")]
use clack_extensions::note_ports::{
    NoteDialect, NoteDialects, NotePortInfoBuffer, PluginNotePorts,
};
use clack_host::events::{
    Match, Pckn,
    event_types::{MidiEvent, NoteExpressionEvent, NoteExpressionType, NoteOffEvent, NoteOnEvent},
    io::EventBuffer,
};
use clack_host::prelude::*;
use ravet_foundation::{
    Event, EventData, NoteExpression, NoteId, NotePhase, NoteTarget, PrepareError, ProcessBlock,
    ProcessConfig, ProcessStatus, Processor,
};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, MpeZones, NoteModel, PluginExport,
    Product, StateFormat, clap::ClapPlugin,
};
use std::sync::Mutex;

static SEEN: Mutex<Vec<Event>> = Mutex::new(Vec::new());

/// Silent instrument that records every event it receives.
#[derive(Default)]
struct Listener;
impl Processor<f32> for Listener {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        // Test only: a lock on the audio thread is acceptable here.
        SEEN.lock().unwrap().extend_from_slice(block.events);
        block.audio.clear_outputs();
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

struct ExpressivePlugin;
impl PluginExport for ExpressivePlugin {
    type Processor = Listener;
    const PRODUCT: Product<'static> = Product::new(
        "Expressive Test",
        "RAVET",
        "1.0.0",
        "org.ravet.expressive-test",
        Category::Instrument,
        StateFormat {
            tag: *b"RVTEXP01",
            version: 1,
        },
    )
    .with_note_model(NoteModel::Expressive)
    .with_mpe(MpeZones::LOWER);
    fn create() -> Listener {
        Listener
    }
}

fn target(channel: u8, key: u8, id: u32) -> NoteTarget {
    NoteTarget {
        channel: Some(channel),
        key: Some(key),
        id: Some(NoteId(id)),
    }
}

#[test]
fn expressive_instruments_receive_clap_notes_and_decoded_mpe() {
    let entry = PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<ExpressivePlugin>>>(
        c"expressive.clap",
    )
    .unwrap();
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.expressive-test").unwrap();
    let handle = instance.plugin_handle();
    let ports = handle.get_extension::<PluginNotePorts>().unwrap();
    let mut buffer = NotePortInfoBuffer::new();
    let port = ports.get(&handle, 0, true, &mut buffer).unwrap();
    assert_eq!(
        port.supported_dialects,
        NoteDialects::CLAP | NoteDialects::MIDI | NoteDialects::MIDI_MPE
    );
    assert_eq!(port.preferred_dialect, Some(NoteDialect::Clap));

    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: 48000.0,
                min_frames_count: 1,
                max_frames_count: 16,
            },
        )
        .unwrap();
    let mut started = stopped.start_processing().unwrap();
    let mut events = EventBuffer::with_capacity(8);
    // A CLAP note with a host identity and a tuning expression.
    events.push(&NoteOnEvent::new(
        0,
        Pckn::new(0u16, 0u16, 60u16, 77u32),
        0.75,
    ));
    events.push(&NoteExpressionEvent::new(
        2,
        Pckn::new(0u16, 0u16, 60u16, 77u32),
        NoteExpressionType::Tuning,
        -0.25,
    ));
    // MPE on member channel 2: note, then a full upward bend.
    events.push(&MidiEvent::new(4, 0, [0x91, 64, 127]));
    events.push(&MidiEvent::new(5, 0, [0xe1, 0x7f, 0x7f]));
    events.push(&NoteOffEvent::new(
        6,
        Pckn::new(0u16, 0u16, 60u16, 77u32),
        0.5,
    ));
    events.push(&MidiEvent::new(7, 0, [0x81, 64, 0]));
    let mut output = [[0.0f32; 16]; 2];
    let mut output_ports = AudioPorts::with_capacity(2, 1);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
    }]);
    SEEN.lock().unwrap().clear();
    started
        .process(
            &InputAudioBuffers::empty(),
            &mut outputs,
            &InputEvents::from_buffer(&events),
            &mut OutputEvents::void(),
            None,
            None,
        )
        .unwrap();
    let seen: Vec<_> = SEEN
        .lock()
        .unwrap()
        .iter()
        .map(|e| (e.frame_offset, e.data))
        .collect();
    assert_eq!(
        seen,
        [
            (
                0,
                EventData::NoteWithId {
                    id: NoteId(77),
                    phase: NotePhase::On,
                    channel: 0,
                    key: 60,
                    velocity: 0.75
                }
            ),
            (
                2,
                EventData::NoteExpression {
                    target: target(0, 60, 77),
                    expression: NoteExpression::Tuning,
                    value: -0.25
                }
            ),
            (
                4,
                EventData::NoteWithId {
                    id: NoteId(0),
                    phase: NotePhase::On,
                    channel: 1,
                    key: 64,
                    velocity: 1.0
                }
            ),
            (
                5,
                EventData::NoteExpression {
                    target: target(1, 64, 0),
                    expression: NoteExpression::Tuning,
                    value: 48.0
                }
            ),
            (
                6,
                EventData::NoteWithId {
                    id: NoteId(77),
                    phase: NotePhase::Off,
                    channel: 0,
                    key: 60,
                    velocity: 0.5
                }
            ),
            (
                7,
                EventData::NoteWithId {
                    id: NoteId(0),
                    phase: NotePhase::Off,
                    channel: 1,
                    key: 64,
                    velocity: 0.0
                }
            ),
        ]
    );
    let stopped = started.stop_processing();
    instance.deactivate(stopped);
}

/// Sends every note it receives back out, an octave up.
#[derive(Default)]
struct Echo;
impl Processor<f32> for Echo {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        for event in block.events {
            if let EventData::NoteWithId {
                id,
                phase,
                channel,
                key,
                velocity,
            } = event.data
                && let Some(output) = block.output_events.as_mut()
            {
                let data = EventData::NoteWithId {
                    id,
                    phase,
                    channel,
                    key: key + 12,
                    velocity,
                };
                let _ = output.push(Event {
                    frame_offset: event.frame_offset,
                    data,
                });
            }
        }
        block.audio.clear_outputs();
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

struct EchoPlugin;
impl PluginExport for EchoPlugin {
    type Processor = Echo;
    const PRODUCT: Product<'static> = Product::new(
        "Echo Test",
        "RAVET",
        "1.0.0",
        "org.ravet.echo-test",
        Category::Instrument,
        StateFormat {
            tag: *b"RVTECH01",
            version: 1,
        },
    )
    .with_notes(ravet_plugin::NotePorts {
        input: true,
        output: true,
    })
    .with_note_model(NoteModel::Expressive);
    fn create() -> Echo {
        Echo
    }
}

#[test]
fn expressive_output_reaches_clap_hosts_as_clap_notes() {
    let entry =
        PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<EchoPlugin>>>(c"echo.clap")
            .unwrap();
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.echo-test").unwrap();
    let handle = instance.plugin_handle();
    let ports = handle.get_extension::<PluginNotePorts>().unwrap();
    let mut buffer = NotePortInfoBuffer::new();
    let port = ports.get(&handle, 0, false, &mut buffer).unwrap();
    assert_eq!(
        port.supported_dialects,
        NoteDialects::CLAP | NoteDialects::MIDI
    );
    assert_eq!(port.preferred_dialect, Some(NoteDialect::Clap));
    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: 48000.0,
                min_frames_count: 1,
                max_frames_count: 16,
            },
        )
        .unwrap();
    let mut started = stopped.start_processing().unwrap();
    let mut events = EventBuffer::with_capacity(2);
    events.push(&NoteOnEvent::new(
        1,
        Pckn::new(0u16, 3u16, 60u16, 42u32),
        0.5,
    ));
    // A MIDI note gets RAVET's first identity, 0.
    events.push(&MidiEvent::new(2, 0, [0x90, 62, 127]));
    let mut generated = EventBuffer::with_capacity(4);
    let mut output = [[0.0f32; 16]; 2];
    let mut output_ports = AudioPorts::with_capacity(2, 1);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
    }]);
    started
        .process(
            &InputAudioBuffers::empty(),
            &mut outputs,
            &InputEvents::from_buffer(&events),
            &mut OutputEvents::from_buffer(&mut generated),
            None,
            None,
        )
        .unwrap();
    let notes: Vec<_> = generated
        .iter()
        .map(|event| {
            let note = event.as_event::<NoteOnEvent>().expect("a CLAP note-on");
            (
                event.header().time(),
                note.channel(),
                note.key(),
                note.note_id(),
                note.velocity(),
            )
        })
        .collect();
    assert_eq!(
        notes,
        [
            (
                1,
                Match::Specific(3),
                Match::Specific(72),
                Match::Specific(42),
                0.5
            ),
            (
                2,
                Match::Specific(0),
                Match::Specific(74),
                Match::Specific(0),
                1.0
            ),
        ]
    );
    let stopped = started.stop_processing();
    instance.deactivate(stopped);
}
