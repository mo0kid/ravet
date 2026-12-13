//! Host tests of the Android runner's logic: the editor relay, state, and the
//! MIDI path the runner composes (framing, live inputs, note models). Audio
//! devices are not opened.
use super::*;
use crate::{
    Category, EditorAsset, NoteModel, NotePorts, Parameter, Product, StateFormat,
    standalone::live_midi::{Input, InputChange},
};
use ravet_foundation::{
    AudioLayout, EventData, PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor,
};
use ravet_midi_device::{
    MidiByteFramer, PreparedMidiInput, PreparedUmpInput, TimedUmp, UmpByteAssembler, UmpProtocol,
};
use std::{cell::RefCell, time::Instant};

thread_local! {
    // Already `const`; clippy 0.1.100 still reports it when checking Android
    // targets.
    #[allow(clippy::missing_const_for_thread_local)]
    static SEEN: RefCell<Vec<EventData>> = const { RefCell::new(Vec::new()) };
}

/// Records its events and outputs its level parameter as DC.
#[derive(Default)]
struct Probe {
    level: f32,
}
impl Processor<f32> for Probe {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        for event in block.events {
            SEEN.with_borrow_mut(|seen| seen.push(event.data));
            if let EventData::ParameterValue { value, .. } = event.data {
                self.level = value;
            }
        }
        for channel in 0..block.audio.output_channels() {
            block.audio.output_mut(channel).unwrap().fill(self.level);
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

const BASE: Product<'static> = Product::new(
    "Android Probe",
    "RAVET",
    "1.0.0",
    "org.ravet.android-probe",
    Category::Instrument,
    StateFormat {
        tag: *b"RVTAND01",
        version: 1,
    },
)
.with_notes(NotePorts {
    input: true,
    output: false,
})
.with_layouts(&[AudioLayout::STEREO_INSTRUMENT])
.with_parameters(&[Parameter::linear("level", "Level", 0.0, 1.0, 0.25).with_id(1)]);

struct Midi1Probe;
impl PluginExport for Midi1Probe {
    type Processor = Probe;
    const PRODUCT: Product<'static> = BASE;
    fn create() -> Probe {
        Probe::default()
    }
}

struct ExpressiveProbe;
impl PluginExport for ExpressiveProbe {
    type Processor = Probe;
    const PRODUCT: Product<'static> = BASE.with_note_model(NoteModel::Expressive);
    fn create() -> Probe {
        Probe::default()
    }
}

struct EditorProbe;
impl PluginExport for EditorProbe {
    type Processor = Probe;
    const PRODUCT: Product<'static> = BASE
        .with_editor(crate::Editor {
            html: "<html><head><title>x</title></head><body><img src=\"knob.png\"></body></html>",
            width: 400,
            height: 300,
            resizable: false,
        })
        .with_editor_assets(&[
            EditorAsset::new("knob.png", &[0x89, b'P', b'N', b'G']),
            EditorAsset {
                path: "data/table.bin",
                mime: "application/x-table",
                data: &[1, 2, 3],
            },
        ]);
    fn create() -> Probe {
        Probe::default()
    }
}

/// An engine for `P` on a stereo device, with its live-input control, as
/// `AndroidRunner::start_audio` builds it.
fn engine<P: PluginExport<Processor = Probe>>() -> (
    ravet_device::PreparedOutput<Engine<P>>,
    crate::standalone::live_midi::InputControl,
) {
    let shared = RunnerShared::<P>::new().unwrap();
    let mut engine = Engine::<P>::new(
        shared,
        selected_channels(&[0], 2),
        Vec::new(),
        Vec::new(),
        None,
    )
    .unwrap();
    let control = engine.input_control();
    let output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    (output, control)
}

fn render<P: PluginExport<Processor = Probe>>(
    output: &mut ravet_device::PreparedOutput<Engine<P>>,
) -> Vec<EventData> {
    SEEN.with_borrow_mut(Vec::clear);
    let mut buffer = vec![0.0f32; 2 * 256];
    output.render(&mut buffer);
    SEEN.with_borrow(Clone::clone)
}

#[test]
fn byte_stream_input_is_framed_and_joins_the_running_engine() {
    let (mut output, mut control) = engine::<Midi1Probe>();
    render(&mut output);
    // The shell's device is added while audio runs.
    let (mut producer, receiver) = PreparedMidiInput::new(64).unwrap();
    assert!(
        control
            .send(InputChange::Add(FIRST_LIVE_KEY, Input::Midi(receiver)))
            .is_ok()
    );
    // One Android read: a note with running status, a clock byte inside it
    // and the start of a SysEx that the next read finishes.
    let mut framer = MidiByteFramer::new();
    let now = Instant::now();
    for read in [&[0x90, 60, 0xf8, 100, 64, 90, 0xf0, 1][..], &[2, 0xf7]] {
        framer.push(read, |message| {
            producer.capture_received(0, message, now);
        });
    }
    let seen = render(&mut output);
    let midi: Vec<Vec<u8>> = seen
        .iter()
        .filter_map(|data| match data {
            EventData::Midi(message) => Some(message.as_bytes().to_vec()),
            _ => None,
        })
        .collect();
    // SysEx is dropped: the product does not declare it.
    assert_eq!(
        midi,
        [vec![0xf8], vec![0x90, 60, 100], vec![0x90, 64, 90]],
        "{seen:?}"
    );
    assert_eq!(framer.dropped(), 0);
    // Removing the input hands its receiver back.
    assert!(control.send(InputChange::Remove(FIRST_LIVE_KEY)).is_ok());
    render(&mut output);
    control.collect();
    assert_eq!(output.into_processor().dropped_midi(), 1);
}

/// A MIDI 2.0 note-on for key 62 on channel 0, velocity 0x8000, as an Android
/// UMP device delivers it (big-endian words).
const MIDI2_NOTE_ON: [u8; 8] = [0x40, 0x90, 62, 0x00, 0x80, 0x00, 0x00, 0x00];
/// A MIDI 1.0 channel voice packet in UMP: note-on key 65 velocity 100.
const MIDI1_UMP_NOTE_ON: [u8; 4] = [0x20, 0x90, 65, 100];

fn push_ump(bytes: &[u8], producer: &mut PreparedUmpInput, protocol: UmpProtocol) {
    let mut assembler = UmpByteAssembler::new();
    assembler.push(bytes, |packet| {
        producer
            .try_push(TimedUmp {
                timestamp: 0,
                protocol,
                packet,
            })
            .unwrap();
    });
    assert!(!assembler.is_partial());
}

#[test]
fn ump_device_input_reaches_expressive_products_as_notes() {
    let (mut output, mut control) = engine::<ExpressiveProbe>();
    render(&mut output);
    let (mut producer, receiver) = PreparedUmpInput::new(16).unwrap();
    assert!(
        control
            .send(InputChange::Add(FIRST_LIVE_KEY, Input::Ump(receiver)))
            .is_ok()
    );
    push_ump(&MIDI2_NOTE_ON, &mut producer, UmpProtocol::Midi2);
    let seen = render(&mut output);
    assert!(
        seen.iter().any(|data| matches!(
            data,
            EventData::NoteWithId { key: 62, velocity, .. }
                if (*velocity - 0x8000 as f32 / 65535.0).abs() < 1e-6
        )),
        "{seen:?}"
    );
}

#[test]
fn midi1_products_get_midi1_from_ump_devices_and_lose_midi2_voice() {
    let (mut output, mut control) = engine::<Midi1Probe>();
    render(&mut output);
    let (mut producer, receiver) = PreparedUmpInput::new(16).unwrap();
    assert!(
        control
            .send(InputChange::Add(FIRST_LIVE_KEY, Input::Ump(receiver)))
            .is_ok()
    );
    let mut bytes = MIDI1_UMP_NOTE_ON.to_vec();
    bytes.extend(MIDI2_NOTE_ON);
    push_ump(&bytes, &mut producer, UmpProtocol::Midi1);
    let seen = render(&mut output);
    let midi: Vec<Vec<u8>> = seen
        .iter()
        .filter_map(|data| match data {
            EventData::Midi(message) => Some(message.as_bytes().to_vec()),
            _ => None,
        })
        .collect();
    assert_eq!(midi, [vec![0x90, 65, 100]], "{seen:?}");
    assert_eq!(output.into_processor().dropped_midi(), 1);
}

#[test]
fn the_runner_relays_the_editor_protocol_and_serves_assets() {
    let mut runner = AndroidRunner::<EditorProbe>::new(None).unwrap();
    assert!(runner.page().contains("window.ravetPlugin"));
    assert!(runner.page().contains("<img src=\"knob.png\">"));
    assert_eq!(
        runner.asset("knob.png"),
        Some((&[0x89, b'P', b'N', b'G'][..], "image/png"))
    );
    assert_eq!(
        runner.asset("data/table.bin"),
        Some((&[1u8, 2, 3][..], "application/x-table"))
    );
    assert_eq!(runner.asset("missing.png"), None);
    // Nothing until the page is ready, then info and a snapshot.
    assert_eq!(runner.snapshot(), None);
    runner.message(r#"{"type":"ready","protocol":1}"#);
    let info = runner.snapshot().unwrap();
    assert!(info.contains("\"type\":\"info\""), "{info}");
    let snapshot = runner.snapshot().unwrap();
    assert!(snapshot.contains("\"level\":0.25"), "{snapshot}");
    runner.message(r#"{"type":"commit","key":"level","value":0.75}"#);
    assert_eq!(runner.shared().parameters().get(0), 0.75);
    assert!(runner.snapshot().unwrap().contains("\"level\":0.75"));
}

#[test]
fn products_without_editors_get_the_generated_page() {
    let runner = AndroidRunner::<Midi1Probe>::new(None).unwrap();
    assert!(runner.page().contains("window.ravetPlugin.on(\"info\""));
    assert!(runner.page().contains("Android Probe"));
}

#[test]
fn midi_inputs_need_running_audio_and_state_persists() {
    let directory = std::env::temp_dir().join(format!("ravet-android-{}", std::process::id()));
    let path = directory.join("state.ravet");
    let _ = std::fs::remove_dir_all(&directory);
    {
        let mut runner = AndroidRunner::<Midi1Probe>::new(Some(path.clone())).unwrap();
        assert!(!runner.is_running());
        assert_eq!(runner.status(), "Stopped");
        let (_, receiver) = PreparedMidiInput::new(4).unwrap();
        let refused =
            runner.add_midi_input("Keys", AndroidMidiReceiver::Midi(receiver), Box::new(()));
        assert!(refused.is_err());
        assert!(runner.midi_inputs().is_empty());
        runner.message(r#"{"type":"ready","protocol":1}"#);
        runner.message(r#"{"type":"commit","key":"level","value":0.5}"#);
        // Dropping the runner saves the state.
    }
    let runner = AndroidRunner::<Midi1Probe>::new(Some(path.clone())).unwrap();
    assert_eq!(runner.shared().parameters().get(0), 0.5);
    drop(runner);
    // An unreadable state is reported, not fatal.
    std::fs::write(&path, b"not a state").unwrap();
    let runner = AndroidRunner::<Midi1Probe>::new(Some(path)).unwrap();
    assert!(
        runner.status().contains("could not load"),
        "{}",
        runner.status()
    );
    drop(runner);
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn asset_content_types_follow_extensions() {
    assert_eq!(content_type("ui/app.JS"), "text/javascript");
    assert_eq!(content_type("fonts/a.woff2"), "font/woff2");
    assert_eq!(content_type("img/k.svg"), "image/svg+xml");
    assert_eq!(content_type("noextension"), "application/octet-stream");
}
