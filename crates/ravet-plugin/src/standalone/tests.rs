use super::*;
use crate::{Category, NoteModel, NotePorts, Parameter, Precision, Product, StateFormat};
use ravet_foundation::{AudioLayout, Midi2Kind, Midi2Message, SysExForm, UmpPacket, UmpSysExChunk};
use ravet_midi_device::{PreparedMidiInput, PreparedUmpInput, TimedUmp, UmpProtocol};
use std::cell::RefCell;
use std::time::Duration;

thread_local! {
    // Rendering is synchronous, so each test sees only its own events.
    static SEEN: RefCell<Vec<(usize, EventData)>> = const { RefCell::new(Vec::new()) };
}

/// Outputs its level parameter as DC on both channels and records events.
#[derive(Default)]
struct Level {
    level: f32,
}
impl Processor<f32> for Level {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        for event in block.events {
            SEEN.with_borrow_mut(|seen| seen.push((event.frame_offset, event.data)));
            if let EventData::ParameterValue { value, .. } = event.data {
                self.level = value;
            }
            // Echo MIDI and SysEx7 when the product has a note output.
            let echo = match event.data {
                EventData::Midi(_) => true,
                EventData::Ump(packet) => packet.message_type() == 3,
                _ => false,
            };
            if let (true, Some(output)) = (echo, block.output_events.as_mut()) {
                let _ = output.push(*event);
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

struct LevelPlugin;
impl PluginExport for LevelPlugin {
    type Processor = Level;
    const PRODUCT: Product<'static> = Product::new(
        "Runner Test",
        "RAVET",
        "1.0.0",
        "org.ravet.runner-test",
        Category::Instrument,
        StateFormat {
            tag: *b"RVTRUN01",
            version: 1,
        },
    )
    .with_notes(NotePorts {
        input: true,
        output: false,
    })
    .with_layouts(&[AudioLayout::STEREO_INSTRUMENT])
    .with_parameters(&[Parameter::linear("level", "Level", 0.0, 1.0, 0.25).with_id(1)]);
    fn create() -> Level {
        Level::default()
    }
}

#[test]
fn start_requests_are_validated() {
    let request = StartRequest::parse(&json!({
        "type": "action", "action": "start", "output": "out", "input": "",
        "sample_rate": 48000, "buffer_size": 256, "output_pairs": [2],
        "input_pairs": [], "midis": ["a", "b", "a"], "midi_outputs": ["x"]
    }))
    .unwrap();
    assert_eq!(request.midi_outputs, ["x"]);
    assert_eq!(request.output_pairs, [2]);
    assert_eq!(request.midis, ["a", "b"]);
    for bad in [
        json!({"output": "", "sample_rate": 48000, "buffer_size": 0}),
        json!({"output": "o", "sample_rate": 4000, "buffer_size": 0}),
        json!({"output": "o", "sample_rate": 48000, "buffer_size": 8192}),
        json!({"output": "o", "sample_rate": 48000, "buffer_size": 0, "output_pairs": [1]}),
    ] {
        assert!(StartRequest::parse(&bad).is_err(), "{bad}");
    }
}

#[test]
fn selected_pairs_become_device_channels() {
    assert_eq!(selected_channels(&[2, 0], 6), [2, 3, 0, 1]);
    // A final odd channel is a mono pair; channels beyond the device are dropped.
    assert_eq!(selected_channels(&[4, 6], 5), [4]);
    assert_eq!(selected_channels(&[0, 0], 2), [0, 1]);
}

#[test]
fn inventories_follow_the_popup_schema() {
    let ranges = [
        cpal::SupportedStreamConfigRange::new(
            2,
            44100,
            96000,
            cpal::SupportedBufferSize::Range { min: 64, max: 1024 },
            cpal::SampleFormat::F32,
        ),
        // Other formats and channel counts do not count.
        cpal::SupportedStreamConfigRange::new(
            2,
            8000,
            192000,
            cpal::SupportedBufferSize::Unknown,
            cpal::SampleFormat::I16,
        ),
    ];
    let device = DeviceSummary::from_ranges("id".into(), "Out".into(), &ranges, 2, 48000, 96000);
    assert_eq!(device.rates, [44100, 48000, 88200, 96000]);
    assert_eq!(device.buffers, [64, 128, 256, 512, 1024]);
    let inventory = IoInventory {
        outputs: vec![device],
        inputs: Vec::new(),
        midis: vec![("m".into(), "Keys".into())],
        midi_outputs: vec![("o".into(), "Synth".into())],
    };
    let io = inventory.to_json(false, true, false, "note");
    // A product without a note output lists no MIDI outputs.
    assert_eq!(io["midi_outputs"].as_array().map(Vec::len), Some(0));
    assert_eq!(io["outputs"][0]["nominal_rate"], 96000);
    assert_eq!(io["midis"][0]["name"], "Keys");
    assert_eq!(
        (io["input"].as_bool(), io["note"].as_str()),
        (Some(false), Some("note"))
    );
}

#[test]
fn state_round_trips_through_a_file() {
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    shared.parameters().set(0, 0.75);
    let directory = std::env::temp_dir().join(format!("ravet-runner-{}", std::process::id()));
    let path = directory.join("nested/state.ravet");
    save(&shared, &path).unwrap();
    let restored = RunnerShared::<LevelPlugin>::new().unwrap();
    assert_eq!(restored.parameters().get(0), 0.25);
    load(&restored, &path).unwrap();
    assert_eq!(restored.parameters().get(0), 0.75);
    // A missing file is a first launch, not an error.
    load(&restored, &directory.join("missing")).unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    let default = default_state_path(restored.product()).unwrap();
    assert!(default.ends_with("RAVET/org.ravet.runner-test/state.ravet"));
}

#[test]
fn the_engine_routes_channels_and_places_midi_by_arrival() {
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    let (mut producer, receiver) = PreparedMidiInput::new(8).unwrap();
    // Stereo product onto device channels 2 and 3 of four.
    let engine = Engine::new(shared.clone(), vec![2, 3], Vec::new(), vec![receiver], None).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 4, 512).unwrap();
    SEEN.with_borrow_mut(Vec::clear);
    let mut buffer = vec![9.0f32; 4 * 480];
    output.render(&mut buffer);
    // The default value arrives on the first block.
    for frame in buffer.chunks(4) {
        assert_eq!(frame, [0.0, 0.0, 0.25, 0.25]);
    }
    // An editor edit reaches the next block; MIDI that arrived about 5 ms
    // before the callback lands in the middle of a 10 ms block.
    shared.parameters().set(0, 0.5);
    producer.capture_received(
        0,
        &[0x90, 60, 100],
        Instant::now() - Duration::from_millis(5),
    );
    // SysEx for a product that does not declare it: dropped and counted.
    producer.capture_received(0, &[0xf0, 1, 0xf7], Instant::now());
    SEEN.with_borrow_mut(Vec::clear);
    output.render(&mut buffer);
    assert_eq!(&buffer[..4], [0.0, 0.0, 0.5, 0.5]);
    let seen = SEEN.with_borrow(Clone::clone);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(matches!(
        seen[0],
        (0, EventData::ParameterValue { value: 0.5, .. })
    ));
    let (offset, data) = seen[1];
    assert!(matches!(data, EventData::Midi(_)));
    // 5 ms of a 10 ms block, give or take the test's own scheduling.
    assert!((100..=300).contains(&offset), "offset {offset}");
    let engine = output.into_processor();
    assert_eq!(engine.dropped_midi(), 1);
}

#[test]
fn a_mono_product_feeds_every_selected_channel() {
    struct Mono;
    impl PluginExport for Mono {
        type Processor = Level;
        const PRODUCT: Product<'static> = LevelPlugin::PRODUCT
            .with_layouts(&[AudioLayout::MONO_INSTRUMENT])
            .with_parameters(&[Parameter::linear("level", "Level", 0.0, 1.0, 0.25).with_id(1)]);
        fn create() -> Level {
            Level::default()
        }
    }
    let shared = RunnerShared::<Mono>::new().unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), Vec::new(), None).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 64).unwrap();
    let mut buffer = vec![9.0f32; 2 * 64];
    output.render(&mut buffer);
    assert!(buffer.iter().all(|sample| *sample == 0.25));
}

#[test]
fn the_generic_page_uses_the_editor_client_api() {
    let product = LevelPlugin::PRODUCT.resolve().unwrap();
    let page = generic_page(&product);
    assert!(
        page.contains("<h1>Runner Test</h1>") && page.contains("window.ravetPlugin.on(\"info\"")
    );
    assert_eq!(html_escape("<a&b>"), "&lt;a&amp;b&gt;");
}

#[test]
fn generated_midi_reaches_the_output_queue() {
    struct Echo;
    impl PluginExport for Echo {
        type Processor = Level;
        const PRODUCT: Product<'static> = LevelPlugin::PRODUCT.with_notes(NotePorts {
            input: true,
            output: true,
        });
        fn create() -> Level {
            Level::default()
        }
    }
    let shared = RunnerShared::<Echo>::new().unwrap();
    let (mut input, receiver) = PreparedMidiInput::new(8).unwrap();
    let (queue, mut sent) = PreparedMidiInput::new(8).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), vec![receiver], Some(queue)).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 64).unwrap();
    input.capture_received(0, &[0x91, 64, 90], Instant::now());
    let mut buffer = vec![0.0f32; 2 * 64];
    output.render(&mut buffer);
    assert_eq!(
        sent.pop().map(|packet| packet.as_bytes().to_vec()),
        Some(vec![0x91, 64, 90])
    );
    assert!(sent.pop().is_none());
}

// ---- MIDI 2.0, SysEx and precision (decision 0309) ------------------------

/// A product declaring a note model and SysEx, with a note output.
macro_rules! level_product {
    ($name:ident, $model:expr, $sysex:expr) => {
        struct $name;
        impl PluginExport for $name {
            type Processor = Level;
            const PRODUCT: Product<'static> = LevelPlugin::PRODUCT
                .with_notes(NotePorts {
                    input: true,
                    output: true,
                })
                .with_note_model($model)
                .with_sysex($sysex);
            fn create() -> Level {
                Level::default()
            }
        }
    };
}
level_product!(SysExMidi1, NoteModel::Midi1, true);
level_product!(SysExMidi2, NoteModel::Midi2, true);
level_product!(PlainExpressive, NoteModel::Expressive, false);

fn sysex7(form: SysExForm, payload: &[u8]) -> UmpPacket {
    UmpSysExChunk::new(0, None, form, payload).unwrap().packet()
}

fn note_on_ump(key: u8) -> UmpPacket {
    Midi2Message::new(
        0,
        0,
        Midi2Kind::NoteOn {
            key,
            velocity: 0x8000,
            attribute_type: 0,
            attribute: 0,
        },
    )
    .unwrap()
    .packet()
}

#[test]
fn midi1_sysex_splits_into_sysex7_packets_and_back() {
    for length in [0usize, 1, 5, 6, 7, 12, 13, 1000] {
        let mut message = vec![0xf0];
        message.extend((0..length).map(|i| (i % 128) as u8));
        message.push(0xf7);
        let packets: Vec<_> = sysex7_packets(&message).unwrap().collect();
        assert_eq!(packets.len(), length.div_ceil(6).max(1), "{length}");
        assert!(packets.iter().all(|p| p.message_type() == 3));
        let mut bytes = SysExBytes::new();
        let mut complete = None;
        for (index, packet) in packets.iter().enumerate() {
            let result = bytes.push(*packet).map(<[u8]>::to_vec);
            assert_eq!(result.is_some(), index + 1 == packets.len());
            complete = result.or(complete);
        }
        assert_eq!(complete.as_deref(), Some(&message[..]));
    }
    // Not a complete message, or eight-bit data.
    for bad in [
        &[0xf0, 1][..],
        &[1, 0xf7],
        &[0xf0, 0x80, 0xf7],
        &[0x90, 60, 1],
    ] {
        assert!(sysex7_packets(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn sysex_output_reassembly_drops_bad_sequences_and_long_messages() {
    let mut bytes = SysExBytes::new();
    // Continue or End without a Start.
    assert!(bytes.push(sysex7(SysExForm::End, &[1])).is_none());
    // A Start interrupted by a new message: the first is dropped.
    assert!(bytes.push(sysex7(SysExForm::Start, &[1, 2])).is_none());
    assert_eq!(
        bytes.push(sysex7(SysExForm::Complete, &[3])),
        Some(&[0xf0, 3, 0xf7][..])
    );
    assert_eq!(bytes.dropped(), 2);
    // A message over the 1,024-byte limit is dropped whole; the next works.
    assert!(bytes.push(sysex7(SysExForm::Start, &[0; 6])).is_none());
    for _ in 0..200 {
        assert!(bytes.push(sysex7(SysExForm::Continue, &[0; 6])).is_none());
    }
    assert!(bytes.push(sysex7(SysExForm::End, &[])).is_none());
    assert_eq!(bytes.dropped(), 3);
    assert_eq!(
        bytes.push(sysex7(SysExForm::Complete, &[])),
        Some(&[0xf0, 0xf7][..])
    );
    // SysEx8 is not MIDI 1 SysEx.
    let sysex8 = UmpSysExChunk::new(0, Some(1), SysExForm::Complete, &[1])
        .unwrap()
        .packet();
    assert!(bytes.push(sysex8).is_none());
    assert_eq!(bytes.dropped(), 4);
}

#[test]
fn ump_packets_route_by_note_model_and_sysex() {
    let utility = UmpPacket::from_words(&[0x0020_1234]).unwrap();
    let clock = UmpPacket::from_words(&[0x10f8_0000]).unwrap();
    let midi1 = UmpPacket::from_words(&[0x2090_3c64]).unwrap();
    let note = note_on_ump(60);
    let sysex = sysex7(SysExForm::Complete, &[1, 2]);
    let other_group = UmpPacket::from_words(&[0x3100_0000, 0]).unwrap();
    let flex = UmpPacket::from_words(&[0xd000_0000, 0, 0, 0]).unwrap();
    for model in [NoteModel::Expressive, NoteModel::Midi2] {
        assert_eq!(route_ump(utility, model, true), UmpRoute::Ignore);
        for packet in [clock, midi1, note] {
            assert_eq!(
                route_ump(packet, model, false),
                UmpRoute::Deliver(EventData::Ump(packet))
            );
        }
        assert_eq!(
            route_ump(sysex, model, true),
            UmpRoute::Deliver(EventData::Ump(sysex))
        );
        assert_eq!(route_ump(sysex, model, false), UmpRoute::Drop);
        assert_eq!(route_ump(other_group, model, true), UmpRoute::Drop);
        assert_eq!(route_ump(flex, model, true), UmpRoute::Drop);
    }
    // MIDI 1 products never receive UMP: MIDI 1 in UMP becomes bytes again.
    let midi1_route = route_ump(midi1, NoteModel::Midi1, false);
    assert!(
        matches!(midi1_route, UmpRoute::Deliver(EventData::Midi(m)) if m.as_bytes() == [0x90, 0x3c, 0x64]),
        "{midi1_route:?}"
    );
    let clock_route = route_ump(clock, NoteModel::Midi1, false);
    assert!(
        matches!(clock_route, UmpRoute::Deliver(EventData::Midi(m)) if m.as_bytes() == [0xf8]),
        "{clock_route:?}"
    );
    assert_eq!(route_ump(note, NoteModel::Midi1, false), UmpRoute::Drop);
    assert!(wants_ump(NoteModel::Midi2) && wants_ump(NoteModel::Expressive));
    assert!(!wants_ump(NoteModel::Midi1));
}

#[test]
fn device_midi1_sysex_reaches_products_that_declare_it() {
    let shared = RunnerShared::<SysExMidi1>::new().unwrap();
    let (mut producer, receiver) = PreparedMidiInput::new(8).unwrap();
    let (queue, mut sent) = PreparedMidiInput::new(8).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), vec![receiver], Some(queue)).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 480).unwrap();
    let mut buffer = vec![0.0f32; 2 * 480];
    output.render(&mut buffer);
    let message: Vec<u8> = [0xf0].into_iter().chain(1..=13).chain([0xf7]).collect();
    producer.capture_received(
        0,
        &[0x90, 60, 100],
        Instant::now() - Duration::from_millis(8),
    );
    producer.capture_received(0, &message, Instant::now() - Duration::from_millis(5));
    SEEN.with_borrow_mut(Vec::clear);
    output.render(&mut buffer);
    let seen = SEEN.with_borrow(Clone::clone);
    let packets: Vec<_> = seen
        .iter()
        .filter_map(|(offset, data)| match data {
            EventData::Ump(packet) => Some((*offset, *packet)),
            _ => None,
        })
        .collect();
    // Thirteen bytes: Start, Continue, End, all at the message's arrival.
    assert_eq!(packets.len(), 3, "{seen:?}");
    assert!(packets.iter().all(|(offset, _)| *offset == packets[0].0));
    assert!((100..=300).contains(&packets[0].0), "{packets:?}");
    let note = seen
        .iter()
        .find(|(_, data)| matches!(data, EventData::Midi(_)))
        .unwrap();
    assert!(note.0 < packets[0].0, "the note arrived first");
    // The product echoes the packets: one whole message reaches the outputs.
    let mut out = Vec::new();
    while let Some(packet) = sent.pop() {
        out.push(packet.as_bytes().to_vec());
    }
    assert_eq!(out, [vec![0x90, 60, 100], message]);
    assert_eq!(output.into_processor().dropped_midi(), 0);
}

#[test]
fn ump_input_lands_at_arrival_offsets_through_the_note_model() {
    // A MIDI 2.0 product receives MIDI 2.0 notes and SysEx7 unchanged.
    let shared = RunnerShared::<SysExMidi2>::new().unwrap();
    let (mut producer, receiver) = PreparedUmpInput::new(16).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), Vec::new(), None)
        .unwrap()
        .with_ump_inputs(vec![receiver]);
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 480).unwrap();
    let mut buffer = vec![0.0f32; 2 * 480];
    output.render(&mut buffer);
    let record = |packet| TimedUmp {
        timestamp: 0,
        protocol: UmpProtocol::Midi2,
        packet,
    };
    let now = Instant::now();
    let early = now - Duration::from_millis(8);
    let late = now - Duration::from_millis(3);
    producer
        .try_push_received(record(note_on_ump(64)), late)
        .unwrap();
    producer
        .try_push_received(record(note_on_ump(60)), early)
        .unwrap();
    let words = [0x0000_0000];
    producer
        .push_words_received(0, UmpProtocol::Midi2, &words, early)
        .unwrap();
    producer
        .try_push_received(record(sysex7(SysExForm::Complete, &[7])), late)
        .unwrap();
    // SysEx8 cannot reach a product: dropped and counted.
    let sysex8 = UmpSysExChunk::new(0, Some(1), SysExForm::Complete, &[1])
        .unwrap()
        .packet();
    producer.try_push_received(record(sysex8), late).unwrap();
    SEEN.with_borrow_mut(Vec::clear);
    output.render(&mut buffer);
    let seen = SEEN.with_borrow(Clone::clone);
    let umps: Vec<_> = seen
        .iter()
        .filter_map(|(offset, data)| match data {
            EventData::Ump(packet) => Some((*offset, *packet)),
            _ => None,
        })
        .collect();
    assert_eq!(umps.len(), 3, "{seen:?}");
    // Offsets follow arrival, not queue order: key 60 (8 ms before the
    // callback) first, near frame 96; key 64 and the SysEx near frame 336.
    assert_eq!(umps[0].1, note_on_ump(60));
    assert!((40..=200).contains(&umps[0].0), "{umps:?}");
    assert_eq!(umps[1].1, note_on_ump(64));
    assert!((260..=479).contains(&umps[1].0), "{umps:?}");
    assert_eq!(umps[2], (umps[1].0, sysex7(SysExForm::Complete, &[7])));
    assert_eq!(output.into_processor().dropped_midi(), 1);
}

#[test]
fn expressive_products_get_notes_with_ids_from_ump() {
    let shared = RunnerShared::<PlainExpressive>::new().unwrap();
    let (mut producer, receiver) = PreparedUmpInput::new(4).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), Vec::new(), None)
        .unwrap()
        .with_ump_inputs(vec![receiver]);
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 64).unwrap();
    let mut buffer = vec![0.0f32; 2 * 64];
    output.render(&mut buffer);
    producer
        .push_words(0, UmpProtocol::Midi2, note_on_ump(62).as_words())
        .unwrap();
    // No SysEx declared: SysEx7 is dropped.
    producer
        .push_words(
            0,
            UmpProtocol::Midi2,
            sysex7(SysExForm::Complete, &[]).as_words(),
        )
        .unwrap();
    SEEN.with_borrow_mut(Vec::clear);
    output.render(&mut buffer);
    let seen = SEEN.with_borrow(Clone::clone);
    assert!(
        seen.iter().any(|(_, data)| matches!(
            data,
            EventData::NoteWithId { key: 62, velocity, .. } if (*velocity - 0x8000 as f32 / 65535.0).abs() < 1e-6
        )),
        "{seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|(_, data)| matches!(data, EventData::Ump(_)))
    );
    assert_eq!(output.into_processor().dropped_midi(), 1);
}

/// An f64-only effect: adds a tiny offset that f32 arithmetic would lose,
/// then scales the difference up.
#[derive(Default)]
struct Precise {
    prepared: bool,
}
impl Processor<f64> for Precise {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        self.prepared = true;
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f64>) -> ProcessStatus {
        let frames = block.audio.frames().min(64);
        for channel in 0..block.audio.output_channels() {
            let mut input = [0.0f64; 64];
            input[..frames].copy_from_slice(&block.audio.input(channel).unwrap()[..frames]);
            for (output, x) in block
                .audio
                .output_mut(channel)
                .unwrap()
                .iter_mut()
                .zip(input)
            {
                *output = ((x + 1e-12) - x) * 1e6 + x;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}
struct PrecisePlugin;
impl PluginExport for PrecisePlugin {
    type Processor = Precise;
    const PRODUCT: Product<'static> = Product::new(
        "Precise",
        "RAVET",
        "1.0.0",
        "org.ravet.runner-precise",
        Category::Effect,
        StateFormat {
            tag: *b"RVTPRC01",
            version: 1,
        },
    )
    .with_layouts(&[AudioLayout::STEREO])
    .with_precision(Precision::F64);
    fn create() -> Precise {
        Precise::default()
    }
}

#[test]
fn device_samples_widen_exactly_and_narrow_to_the_nearest() {
    for sample in [0.0f32, -1.0, 0.1, f32::MIN_POSITIVE, f32::MAX] {
        assert_eq!(f64::from_device(sample), f64::from(sample));
        assert_eq!(f64::from_device(sample).to_device(), sample);
        assert_eq!(f32::from_device(sample).to_device(), sample);
    }
    assert_eq!(0.1f64.to_device(), 0.1f32);
    assert_eq!(1e300f64.to_device(), f32::INFINITY);
}

#[test]
fn f64_products_process_in_f64_behind_f32_device_buffers() {
    type K = crate::kernel_of!(PrecisePlugin);
    let shared = RunnerShared::<PrecisePlugin>::new().unwrap();
    let mut engine =
        Engine::<PrecisePlugin, K>::with_kernel(shared, vec![0, 1], vec![0, 1], Vec::new(), None)
            .unwrap();
    engine
        .prepare(ProcessConfig::new(48000.0, 64, 0, AudioLayout::STEREO).unwrap())
        .unwrap();
    let input = vec![0.5f32; 64];
    let inputs: [&[f32]; 2] = [&input, &input];
    let (mut left, mut right) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let render = |engine: &mut Engine<PrecisePlugin, K>, left: &mut [f32], right: &mut [f32]| {
        let mut outputs: [&mut [f32]; 2] = [left, right];
        let audio = AudioBuffer::separate(&inputs, &mut outputs, 64).unwrap();
        let mut block = ProcessBlock::new(audio, &[], Transport::default());
        engine.process(&mut block)
    };
    assert_eq!(
        render(&mut engine, &mut left, &mut right),
        ProcessStatus::Continue
    );
    // In f32, 0.5 + 1e-12 rounds back to 0.5 and the output would be 0.5;
    // in f64 the difference survives: 0.5 + 1e-6, narrowed once on output.
    let expected = (0.5f64 + ((0.5f64 + 1e-12) - 0.5) * 1e6) as f32;
    assert_ne!(expected, 0.5);
    assert!(
        left.iter().chain(&right).all(|s| *s == expected),
        "{left:?}"
    );
    // Rendering again allocates nothing.
    let counts = allocation_counter::measure(|| {
        render(&mut engine, &mut left, &mut right);
    });
    assert_eq!(counts.count_total, 0);
}

#[test]
fn both_products_follow_the_f32_device() {
    fn internal<P: PluginExport, K: StandaloneKernel<P::Processor>>() -> usize {
        std::mem::size_of::<K::Sample>()
    }
    struct Both;
    impl PluginExport for Both {
        type Processor = Level;
        const PRODUCT: Product<'static> = LevelPlugin::PRODUCT.with_precision(Precision::Both);
        fn create() -> Level {
            Level::default()
        }
    }
    // `Level` implements f32 only, so `kernel_of!` for an F64 declaration
    // would not compile; `Both` resolves to f32 processing.
    assert_eq!(internal::<Both, crate::kernel_of!(Both)>(), 4);
    assert_eq!(
        internal::<PrecisePlugin, crate::kernel_of!(PrecisePlugin)>(),
        8
    );
    assert_eq!(internal::<LevelPlugin, crate::kernel_of!(LevelPlugin)>(), 4);
}

#[test]
fn midi_paths_allocate_nothing_while_processing() {
    /// Echoes every event without recording it.
    #[derive(Default)]
    struct Quiet;
    impl Processor<f32> for Quiet {
        fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
            // Clearing outputs also clears output events, so it comes first.
            block.clear_outputs();
            if let Some(output) = block.output_events.as_mut() {
                for event in block.events {
                    let _ = output.push(*event);
                }
            }
            ProcessStatus::Continue
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {}
    }
    struct QuietPlugin;
    impl PluginExport for QuietPlugin {
        type Processor = Quiet;
        const PRODUCT: Product<'static> = SysExMidi2::PRODUCT;
        fn create() -> Quiet {
            Quiet
        }
    }
    let shared = RunnerShared::<QuietPlugin>::new().unwrap();
    let (mut midi, midi_receiver) = PreparedMidiInput::new(8).unwrap();
    let (mut ump, ump_receiver) = PreparedUmpInput::new(64).unwrap();
    let (queue, mut sent) = PreparedMidiInput::new(64).unwrap();
    let engine = Engine::new(
        shared,
        vec![0, 1],
        Vec::new(),
        vec![midi_receiver],
        Some(queue),
    )
    .unwrap()
    .with_ump_inputs(vec![ump_receiver]);
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    let mut buffer = vec![0.0f32; 2 * 256];
    output.render(&mut buffer);
    let message: Vec<u8> = [0xf0].into_iter().chain(0..40).chain([0xf7]).collect();
    for _ in 0..3 {
        midi.capture_received(0, &message, Instant::now());
        midi.capture_received(0, &[0x90, 60, 1], Instant::now());
        ump.push_words(0, UmpProtocol::Midi2, note_on_ump(61).as_words())
            .unwrap();
        for packet in sysex7_packets(&message).unwrap() {
            ump.push_words(0, UmpProtocol::Midi2, packet.as_words())
                .unwrap();
        }
        let counts = allocation_counter::measure(|| output.render(&mut buffer));
        assert_eq!(counts.count_total, 0);
        // Two whole SysEx messages (MIDI 1 and UMP input) went out.
        let mut sysex = 0;
        while let Some(packet) = sent.pop() {
            sysex += usize::from(packet.as_bytes() == message);
        }
        assert_eq!(sysex, 2);
    }
}

#[test]
fn the_runner_macros_name_the_declared_precision() {
    // Type-checks `run_standalone!` for an f64-only product without running it.
    let _ = || crate::run_standalone!(PrecisePlugin);
    let _ = || crate::run_standalone!(LevelPlugin, RunnerOptions::default());
}

/// CoreMIDI translates a MIDI 1 source (a midir virtual source) into MIDI 2.0
/// protocol UMP for the runner's UMP input, SysEx included. Needs the CoreMIDI
/// server, so it is ignored by default:
/// `cargo test -p ravet-plugin --features standalone coremidi -- --ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs the CoreMIDI server"]
fn coremidi_translates_a_midi1_source_into_ump_for_the_runner() {
    midi1_source_reaches_the_runner_as_ump(|connection| {
        matches!(connection, UmpConnection::CoreMidi(_))
    });
}

/// The ALSA sequencer translates a MIDI 1 source (a midir virtual sequencer
/// port) into MIDI 2.0 protocol UMP for the runner's UMP input, SysEx
/// included. Needs the ALSA sequencer (kernel 6.5 or later with
/// `CONFIG_SND_SEQ_UMP`, alsa-lib 1.2.10 or later), so it is ignored by default:
/// `cargo test -p ravet-plugin --features standalone alsa_translates -- --ignored`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs the ALSA sequencer with UMP support"]
fn alsa_translates_a_midi1_source_into_ump_for_the_runner() {
    midi1_source_reaches_the_runner_as_ump(|connection| {
        matches!(connection, UmpConnection::Alsa(_))
    });
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn midi1_source_reaches_the_runner_as_ump(expected: fn(&UmpConnection) -> bool) {
    use ravet_midi_device::midir::{self, os::unix::VirtualOutput};
    let name = format!("RAVET runner UMP probe {}", std::process::id());
    let mut source = midir::MidiOutput::new(&name)
        .unwrap()
        .create_virtual(&name)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let id = loop {
        let ports = ravet_midi_device::input_ports().unwrap();
        if let Some(port) = ports.into_iter().find(|port| port.name.contains(&name)) {
            break port.id;
        }
        assert!(Instant::now() < deadline, "virtual source not listed");
        std::thread::sleep(Duration::from_millis(10));
    };
    let (connection, mut receiver) = open_ump_input(&id).unwrap();
    assert!(expected(&connection));
    let message = [0xf0, 0x7d, 1, 2, 3, 4, 5, 6, 7, 0xf7];
    source.send(&[0x90, 60, 100]).unwrap();
    source.send(&message).unwrap();
    let mut packets = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while packets.len() < 3 && Instant::now() < deadline {
        match receiver.pop_received() {
            Some((record, received)) => {
                assert_eq!(record.protocol, UmpProtocol::Midi2);
                assert!(received <= Instant::now());
                packets.push(record.packet);
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    // The note as MIDI 2.0 channel voice, velocity upscaled (100 << 9 plus
    // the Min-Center-Max repeat bits).
    let note = Midi2Message::from_packet(packets[0]).unwrap();
    assert!(
        matches!(
            note.kind(),
            Midi2Kind::NoteOn { key: 60, velocity, .. } if velocity == crate::notes::scale_up(100, 7, 16) as u16
        ),
        "{note:?}"
    );
    // The SysEx as SysEx7 packets that the runner delivers and reassembles.
    let mut bytes = SysExBytes::new();
    let mut whole = None;
    for packet in &packets[1..] {
        assert!(matches!(
            route_ump(*packet, NoteModel::Midi2, true),
            UmpRoute::Deliver(EventData::Ump(_))
        ));
        whole = bytes.push(*packet).map(<[u8]>::to_vec).or(whole);
    }
    assert_eq!(whole.as_deref(), Some(&message[..]));
    drop(connection);
}

/// Windows MIDI Services: the runner's UMP input reads what a MIDI 1 output
/// sends through the service's diagnostic loopback (A to B). MIDI 1 messages
/// keep their protocol (type 2), and SysEx arrives as SysEx7 packets that the
/// runner delivers and reassembles. Needs the service and the API (on Windows
/// 11 24H2, `RAVET_WINDOWS_MIDI=services` and an app-local
/// `Windows.Devices.Midi2.dll`), so it is ignored by default:
/// `cargo test -p ravet-plugin --features standalone windows_midi -- --ignored`.
#[cfg(windows)]
#[test]
#[ignore = "needs Windows MIDI Services"]
fn windows_midi_services_loopback_reaches_the_runner_as_ump() {
    let endpoints = ravet_midi_device::windows_midi::endpoints(true).unwrap();
    let find = |suffix: &str| {
        endpoints
            .iter()
            .find(|e| e.diagnostic && e.id.to_ascii_lowercase().contains(suffix))
            .map(|e| e.id.clone())
            .expect("diagnostic loopback listed")
    };
    let (a, b) = (find("diag_loopback_a"), find("diag_loopback_b"));
    let (connection, mut receiver) = open_ump_input(&b).unwrap();
    assert!(matches!(connection, UmpConnection::Windows(_)));
    let mut output = ravet_midi_device::open_output(&a).unwrap();
    let message = [0xf0, 0x7d, 1, 2, 3, 4, 5, 6, 7, 0xf7];
    output.send(&[0x90, 60, 100]).unwrap();
    output.send(&message).unwrap();
    let mut packets = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    while packets.len() < 3 && Instant::now() < deadline {
        match receiver.pop_received() {
            Some((record, received)) => {
                assert!(received <= Instant::now());
                packets.push((record.protocol, record.packet));
            }
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    assert_eq!(packets.len(), 3, "{packets:?}");
    // The note stays MIDI 1.0 channel voice; the runner routes it to the
    // note model for MIDI 2.0 and expressive products.
    assert_eq!(packets[0].0, UmpProtocol::Midi1);
    assert_eq!(packets[0].1.as_words(), [0x2090_3c64]);
    for model in [NoteModel::Midi2, NoteModel::Expressive] {
        assert_eq!(
            route_ump(packets[0].1, model, false),
            UmpRoute::Deliver(EventData::Ump(packets[0].1))
        );
    }
    let mut bytes = SysExBytes::new();
    let mut whole = None;
    for (_, packet) in &packets[1..] {
        assert!(matches!(
            route_ump(*packet, NoteModel::Midi2, true),
            UmpRoute::Deliver(EventData::Ump(_))
        ));
        whole = bytes.push(*packet).map(<[u8]>::to_vec).or(whole);
    }
    assert_eq!(whole.as_deref(), Some(&message[..]));
    output.close();
    drop(connection);
}

// ---- The internal clock ----------------------------------------------------

#[test]
fn the_clock_schedule_does_not_drift_and_resyncs_after_stalls() {
    use clock::{BlockSchedule, MAXIMUM_LAG_BLOCKS};
    // 441 frames at 44.1 kHz: exactly 10 ms per block.
    let config = ClockConfig::new(44100, 441, 2).unwrap();
    assert_eq!(config.period(), Duration::from_millis(10));
    let start = Instant::now();
    let mut schedule = BlockSchedule::new(start, config);
    assert_eq!(schedule.deadline(), start);
    for block in 1..=1000u64 {
        let deadline = schedule.deadline();
        schedule.advance(deadline);
        assert_eq!(
            schedule.deadline() - start,
            Duration::from_millis(10 * block)
        );
    }
    // 512 frames at 48 kHz is 10.666... ms: deadlines come from the block
    // count, so rounding does not accumulate (a million blocks, to the ns).
    let config = ClockConfig::new(48000, 512, 2).unwrap();
    let mut schedule = BlockSchedule::new(start, config);
    for _ in 0..1_000_000 {
        let deadline = schedule.deadline();
        schedule.advance(deadline);
    }
    assert_eq!(
        schedule.deadline() - start,
        Duration::from_nanos(512_000_000 * 1_000_000_000 / 48000)
    );
    // A late block within the lag limit catches up; a longer stall restarts.
    let config = ClockConfig::new(48000, 480, 2).unwrap();
    let mut schedule = BlockSchedule::new(start, config);
    schedule.advance(start + Duration::from_millis(10 * MAXIMUM_LAG_BLOCKS));
    assert_eq!(schedule.deadline(), start + Duration::from_millis(10));
    assert_eq!(schedule.resyncs(), 0);
    let stalled = start + Duration::from_secs(5);
    schedule.advance(stalled);
    assert_eq!((schedule.deadline(), schedule.resyncs()), (stalled, 1));
}

#[test]
fn clock_configurations_are_bounded() {
    assert!(ClockConfig::new(48000, 512, 2).is_ok());
    for (rate, frames, channels) in [
        (4000, 512, 2),
        (48000, 0, 2),
        (48000, 8192, 2),
        (48000, 64, 0),
    ] {
        assert!(ClockConfig::new(rate, frames, channels).is_err());
    }
}

#[test]
fn clock_blocks_allocate_nothing() {
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    let (mut producer, receiver) = PreparedMidiInput::new(64).unwrap();
    let engine = Engine::new(shared.clone(), vec![0, 1], Vec::new(), vec![receiver], None).unwrap();
    let config = ClockConfig::new(48000, 256, 2).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    let mut buffer = vec![0.0f32; 2 * 256];
    let mut schedule = clock::BlockSchedule::new(Instant::now(), config);
    // The first block delivers every parameter value.
    clock::tick(&mut output, &mut buffer, &mut schedule, Instant::now());
    // The test product records its events; give it room first.
    SEEN.with_borrow_mut(|seen| {
        seen.clear();
        seen.reserve(1024);
    });
    let measured = allocation_counter::measure(|| {
        for block in 0..200u8 {
            shared.parameters().set(0, f32::from(block) / 255.0);
            producer.capture_received(0, &[0x90, block & 0x7f, 100], Instant::now());
            let now = schedule.deadline();
            clock::tick(&mut output, &mut buffer, &mut schedule, now);
        }
    });
    assert_eq!(measured.count_total, 0);
    assert_eq!(buffer[0], 199.0 / 255.0);
}

#[test]
fn start_requests_for_the_internal_clock_are_validated() {
    let start = |extra: Value| {
        let mut message = json!({
            "type": "action", "action": "start", "output": clock::CLOCK_OUTPUT_ID,
            "input": "", "sample_rate": 48000, "buffer_size": 0, "output_pairs": [0],
        });
        for (key, value) in extra.as_object().unwrap() {
            message[key] = value.clone();
        }
        StartRequest::parse(&message).unwrap()
    };
    let config = clock_request(&start(json!({})), true, 2).unwrap().unwrap();
    assert_eq!(
        (config.sample_rate(), config.frames(), config.channels()),
        (48000, 512, 2)
    );
    let config = clock_request(
        &start(json!({"buffer_size": 64, "sample_rate": 96000})),
        true,
        4,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        (config.sample_rate(), config.frames(), config.channels()),
        (96000, 64, 4)
    );
    // Off unless the application enables it.
    assert!(clock_request(&start(json!({})), false, 2).is_err());
    for bad in [
        json!({"input": "mic"}),
        json!({"sample_rate": 32000}),
        json!({"buffer_size": 100}),
        json!({"output_pairs": []}),
    ] {
        assert!(
            clock_request(&start(bad.clone()), true, 2).is_err(),
            "{bad}"
        );
    }
    // A device output is not the clock's business.
    assert_eq!(
        clock_request(&start(json!({"output": "speakers"})), true, 2).unwrap(),
        None
    );
}

#[test]
fn the_internal_clock_is_listed_as_an_output() {
    let inventory = IoInventory {
        outputs: vec![DeviceSummary::internal_clock(2)],
        ..IoInventory::default()
    };
    let io = inventory.to_json(false, true, false, "");
    let clock = &io["outputs"][0];
    assert_eq!(clock["id"], clock::CLOCK_OUTPUT_ID);
    assert_eq!(clock["nominal_rate"], 48000);
    assert_eq!(clock["rates"], json!([44100, 48000, 88200, 96000]));
    assert_eq!(clock["buffers"].as_array().map(Vec::len), Some(8));
}

#[test]
fn a_clock_stream_runs_midi_through_the_product_without_a_device() {
    struct Echo;
    impl PluginExport for Echo {
        type Processor = Level;
        const PRODUCT: Product<'static> = LevelPlugin::PRODUCT.with_notes(NotePorts {
            input: true,
            output: true,
        });
        fn create() -> Level {
            Level::default()
        }
    }
    let shared = RunnerShared::<Echo>::new().unwrap();
    let (mut input, receiver) = PreparedMidiInput::new(8).unwrap();
    let (queue, mut sent) = PreparedMidiInput::new(8).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), vec![receiver], Some(queue)).unwrap();
    // 64 frames at 48 kHz: a block every 1.33 ms.
    let started = Instant::now();
    let stream = ClockStream::start(engine, ClockConfig::new(48000, 64, 2).unwrap()).unwrap();
    input.capture_received(0, &[0x92, 67, 80], Instant::now());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut echoed = None;
    while echoed.is_none() && Instant::now() < deadline {
        echoed = sent.pop().map(|packet| packet.as_bytes().to_vec());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(echoed, Some(vec![0x92, 67, 80]));
    // The clock keeps its rate: 750 blocks a second since it started. It
    // catches up after a stall, so a short window on a loaded machine can see
    // a burst; measure from the start instead, with loose bounds.
    std::thread::sleep(Duration::from_millis(100));
    let after = stream.statistics();
    let expected = started.elapsed().as_secs_f64() * 48000.0 / 64.0;
    let blocks = after.blocks as f64;
    assert!(
        blocks >= expected * 0.4 && blocks <= expected + 8.0,
        "{blocks} blocks, {expected:.0} expected"
    );
    assert_eq!(after.frames, after.blocks * 64);
    stream.stop();
}

// ---- MIDI changes while running -------------------------------------------

#[test]
fn midi_inputs_change_while_the_engine_runs_without_allocating() {
    let shared = RunnerShared::<SysExMidi1>::new().unwrap();
    let (queue, mut sent) = PreparedMidiInput::new(64).unwrap();
    let mut engine = Engine::new(shared, vec![0, 1], Vec::new(), Vec::new(), Some(queue)).unwrap();
    let mut control = engine.input_control();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 480).unwrap();
    let mut buffer = vec![0.0f32; 2 * 480];
    output.render(&mut buffer);
    // Add an input while running: the next block reads it, allocating nothing.
    let (mut keys, receiver) = PreparedMidiInput::new(8).unwrap();
    let key = live_midi::FIRST_LIVE_KEY;
    assert!(
        control
            .send(live_midi::InputChange::Add(
                key,
                live_midi::Input::Midi(receiver)
            ))
            .is_ok()
    );
    keys.capture_received(0, &[0x90, 60, 100], Instant::now());
    let counts = allocation_counter::measure(|| output.render(&mut buffer));
    assert_eq!(counts.count_total, 0, "applying an addition allocated");
    assert_eq!(
        sent.pop().map(|p| p.as_bytes().to_vec()),
        Some(vec![0x90, 60, 100])
    );
    // Remove it: later messages are not read, and the receiver comes back to
    // be freed off the audio thread.
    assert!(control.send(live_midi::InputChange::Remove(key)).is_ok());
    let counts = allocation_counter::measure(|| output.render(&mut buffer));
    assert_eq!(counts.count_total, 0, "applying a removal allocated");
    keys.capture_received(0, &[0x80, 60, 0], Instant::now());
    output.render(&mut buffer);
    assert!(sent.pop().is_none(), "a removed input is still read");
    control.collect();
    // Removing an unknown key does nothing.
    assert!(
        control
            .send(live_midi::InputChange::Remove(key + 1))
            .is_ok()
    );
    output.render(&mut buffer);
}

#[test]
fn live_input_slots_are_bounded_and_hand_back_what_does_not_fit() {
    let mut inputs = live_midi::EngineInputs::new(Vec::new());
    let mut control = inputs.control();
    let mut producers = Vec::new();
    for key in 0..=MAXIMUM_MIDI_INPUTS as u32 {
        let (producer, receiver) = PreparedMidiInput::new(4).unwrap();
        producers.push(producer);
        assert!(
            control
                .send(live_midi::InputChange::Add(
                    key,
                    live_midi::Input::Midi(receiver)
                ))
                .is_ok()
        );
    }
    inputs.apply();
    // One more than the slots: it is handed back, not grown into.
    assert_eq!(inputs.midi.len(), MAXIMUM_MIDI_INPUTS);
    assert_eq!(inputs.midi.capacity(), MAXIMUM_MIDI_INPUTS);
    assert!(control.send(live_midi::InputChange::Remove(3)).is_ok());
    inputs.apply();
    assert_eq!(inputs.midi.len(), MAXIMUM_MIDI_INPUTS - 1);
    assert!(inputs.midi.iter().all(|(key, _)| *key != 3));
    control.collect();
}

// ---- Editing while audio is stopped ---------------------------------------

#[test]
fn edits_before_start_reach_the_processor_at_preparation() {
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    // The editor commits a value before any processor exists.
    let mut editor = crate::editor_host::bridge_for(shared.clone());
    editor.message(r#"{"type":"ready","protocol":1}"#);
    editor.message(r#"{"type":"commit","key":"level","value":0.8}"#);
    assert_eq!(shared.parameters().get(0), 0.8);
    SEEN.with_borrow_mut(Vec::clear);
    let engine = Engine::new(shared.clone(), vec![0, 1], Vec::new(), Vec::new(), None).unwrap();
    // Preparing delivers every value in a zero-frame block, before any audio.
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    let seen = SEEN.with_borrow(Clone::clone);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(matches!(
        seen[0],
        (0, EventData::ParameterValue { value: 0.8, .. })
    ));
    // The first audio block plays the edited value and resends nothing.
    SEEN.with_borrow_mut(Vec::clear);
    let mut buffer = vec![0.0f32; 2 * 256];
    output.render(&mut buffer);
    assert!(buffer.iter().all(|sample| *sample == 0.8));
    assert!(SEEN.with_borrow(Vec::is_empty));
    // An idle block delivers later edits without audio and allocates nothing.
    let mut engine = output.into_processor();
    Processor::<f32>::prepare(
        &mut engine,
        ProcessConfig::new(48000.0, 512, MAXIMUM_EVENTS, AudioLayout::STEREO_INSTRUMENT).unwrap(),
    )
    .unwrap();
    shared.parameters().set(0, 0.4);
    SEEN.with_borrow_mut(|seen| {
        seen.clear();
        seen.reserve(8);
    });
    let counts = allocation_counter::measure(|| {
        assert_eq!(engine.process_idle(), ProcessStatus::Continue);
    });
    assert_eq!(counts.count_total, 0);
    let seen = SEEN.with_borrow(Clone::clone);
    assert!(matches!(
        seen[..],
        [(0, EventData::ParameterValue { value: 0.4, .. })]
    ));
}

#[test]
fn zero_frame_blocks_leave_midi_for_the_next_audio_block() {
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    let (mut producer, receiver) = PreparedMidiInput::new(8).unwrap();
    let engine = Engine::new(shared, vec![0, 1], Vec::new(), vec![receiver], None).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    producer.capture_received(0, &[0x90, 60, 100], Instant::now());
    let mut engine = output.into_processor();
    Processor::<f32>::prepare(
        &mut engine,
        ProcessConfig::new(48000.0, 512, MAXIMUM_EVENTS, AudioLayout::STEREO_INSTRUMENT).unwrap(),
    )
    .unwrap();
    SEEN.with_borrow_mut(Vec::clear);
    engine.process_idle();
    assert!(SEEN.with_borrow(Vec::is_empty));
    output = ravet_device::PreparedOutput::new(engine, 48000, 2, 256).unwrap();
    let mut buffer = vec![0.0f32; 2 * 256];
    output.render(&mut buffer);
    let seen = SEEN.with_borrow(Clone::clone);
    assert!(
        seen.iter()
            .any(|(_, data)| matches!(data, EventData::Midi(_))),
        "{seen:?}"
    );
}

#[test]
fn the_editor_queue_never_drops_standalone_edits() {
    // Hundreds of commits within one pump (a preset applied by the page)
    // all reach the cache; nothing drains the queue between them.
    let shared = RunnerShared::<LevelPlugin>::new().unwrap();
    let mut editor = crate::editor_host::bridge_for(shared.clone());
    editor.message(r#"{"type":"ready","protocol":1}"#);
    for step in 0..=400 {
        let value = step as f32 / 400.0;
        editor.message(&format!(
            r#"{{"type":"commit","key":"level","value":{value}}}"#
        ));
        assert_eq!(shared.parameters().get(0), value);
    }
}

/// What a [`Panel`] product shares with the test: like a hardware panel
/// product, its editor session queues presses that the processor applies at
/// block start and publishes as the instance's extra state.
struct Probe {
    /// Presses queued by the editor session.
    pending: std::sync::atomic::AtomicU32,
    /// Presses applied by a processor: the saved extra state.
    memory: std::sync::atomic::AtomicU32,
    /// Processors alive, and the most alive at once.
    live: std::sync::atomic::AtomicI32,
    most_live: std::sync::atomic::AtomicI32,
    /// The level a processor held when its first audio block began.
    first_level: std::sync::atomic::AtomicU32,
}
impl Probe {
    const fn new() -> Self {
        use std::sync::atomic::{AtomicI32, AtomicU32};
        Self {
            pending: AtomicU32::new(0),
            memory: AtomicU32::new(0),
            live: AtomicI32::new(0),
            most_live: AtomicI32::new(0),
            first_level: AtomicU32::new(u32::MAX),
        }
    }
}
/// One probe per test, so the tests can run in parallel.
static PROBES: [Probe; 2] = [const { Probe::new() }; 2];
use std::sync::atomic::Ordering::SeqCst;

struct Panel<const N: usize> {
    level: f32,
    presses: u32,
    audio: bool,
}
impl<const N: usize> Panel<N> {
    fn new() -> Self {
        let probe = &PROBES[N];
        let live = probe.live.fetch_add(1, SeqCst) + 1;
        probe.most_live.fetch_max(live, SeqCst);
        Self {
            level: 0.0,
            presses: probe.memory.load(SeqCst),
            audio: false,
        }
    }
}
impl<const N: usize> Drop for Panel<N> {
    fn drop(&mut self) {
        PROBES[N].live.fetch_sub(1, SeqCst);
    }
}
impl<const N: usize> Processor<f32> for Panel<N> {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let probe = &PROBES[N];
        self.presses += probe.pending.swap(0, SeqCst);
        probe.memory.store(self.presses, SeqCst);
        if block.audio.frames() > 0 && !self.audio {
            self.audio = true;
            probe.first_level.store(self.level.to_bits(), SeqCst);
        }
        for event in block.events {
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

struct PanelInstance<const N: usize>;
impl<const N: usize> crate::InstanceState for PanelInstance<N> {
    fn save_extra(&self) -> Result<Vec<u8>, crate::state::StateError> {
        Ok(PROBES[N].memory.load(SeqCst).to_le_bytes().to_vec())
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), crate::state::StateError> {
        let bytes = <[u8; 4]>::try_from(extra).map_err(|_| crate::state::StateError::Malformed)?;
        PROBES[N].memory.store(u32::from_le_bytes(bytes), SeqCst);
        Ok(())
    }
    fn editor_session(&self) -> Option<Box<dyn crate::EditorSession>> {
        Some(Box::new(PanelSession::<N>(None)))
    }
}
impl<const N: usize> crate::Instance<Panel<N>> for PanelInstance<N> {
    fn processor(&self) -> Panel<N> {
        Panel::new()
    }
}
/// Queues presses; reports the applied count as product feedback.
struct PanelSession<const N: usize>(Option<u32>);
impl<const N: usize> crate::EditorSession for PanelSession<N> {
    fn message(&mut self, data: &Value) -> Option<Value> {
        if data["press"] == true {
            PROBES[N].pending.fetch_add(1, SeqCst);
        }
        None
    }
    fn update(&mut self) -> Option<Value> {
        let presses = PROBES[N].memory.load(SeqCst);
        (self.0 != Some(presses)).then(|| {
            self.0 = Some(presses);
            json!({ "presses": presses })
        })
    }
}

struct PanelPlugin<const N: usize>;
impl<const N: usize> PluginExport for PanelPlugin<N> {
    type Processor = Panel<N>;
    const PRODUCT: Product<'static> = LevelPlugin::PRODUCT;
    fn create() -> Panel<N> {
        Panel::new()
    }
    fn create_instance() -> Arc<dyn crate::Instance<Panel<N>>> {
        Arc::new(PanelInstance::<N>)
    }
}

/// A runner session with the internal clock and the editor bridge, as the
/// window wires them, without a window or devices.
fn panel_runner<const N: usize>() -> (
    Arc<RunnerShared<PanelPlugin<N>>>,
    RunnerCallbacks<PanelPlugin<N>, Kernel<0>, impl Callbacks>,
) {
    let shared = RunnerShared::<PanelPlugin<N>>::new().unwrap();
    let session = Session::<PanelPlugin<N>, Kernel<0>>::unscanned(shared.clone(), true);
    let mut callbacks = RunnerCallbacks {
        session: std::rc::Rc::new(std::cell::RefCell::new(session)),
        editor: crate::editor_host::bridge_for(shared.clone()),
        polls: 0,
    };
    callbacks.message(r#"{"type":"ready","protocol":1}"#);
    (shared, callbacks)
}

/// The messages the page receives over a few polls.
fn polled(callbacks: &mut impl Callbacks) -> Vec<Value> {
    (0..8)
        .filter_map(|_| callbacks.snapshot())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect()
}

fn start_clock(rate: u32, frames: u32) -> String {
    json!({"type": "action", "action": "start", "output": clock::CLOCK_OUTPUT_ID,
        "input": "", "sample_rate": rate, "buffer_size": frames, "output_pairs": [0],
        "input_pairs": [], "midis": [], "midi_outputs": []})
    .to_string()
}

/// Wait for the running processor's first audio block; its level then.
fn first_level(probe: &Probe) -> f32 {
    let deadline = Instant::now() + Duration::from_secs(5);
    while probe.first_level.load(SeqCst) == u32::MAX && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    f32::from_bits(probe.first_level.swap(u32::MAX, SeqCst))
}

#[test]
fn edits_while_stopped_apply_and_survive_into_every_start() {
    let probe = &PROBES[0];
    let (shared, mut callbacks) = panel_runner::<0>();
    let session = callbacks.session.clone();
    // Before the first Start: a parameter edit and two panel presses.
    callbacks.message(r#"{"type":"commit","key":"level","value":0.8}"#);
    for _ in 0..2 {
        callbacks.message(r#"{"type":"product","data":{"press":true}}"#);
    }
    session.borrow_mut().tick();
    // The idle processor applied the presses; the page sees the value and
    // the product's feedback while audio is stopped.
    assert_eq!(probe.memory.load(SeqCst), 2);
    let messages = polled(&mut callbacks);
    assert!(messages.iter().any(|m| {
        m["type"] == "snapshot"
            && m["parameters"]["level"]
                .as_f64()
                .is_some_and(|v| (v - 0.8).abs() < 1e-6)
    }));
    assert!(
        messages
            .iter()
            .any(|m| m["type"] == "product" && m["data"]["presses"] == 2)
    );
    // Start: the stream's fresh processor holds the value before its first block.
    callbacks.message(&start_clock(48000, 64));
    assert!(
        session.borrow().stream.is_some(),
        "{}",
        session.borrow().status
    );
    assert!(session.borrow().idle.is_none());
    assert_eq!(first_level(probe), 0.8);
    // Stop, edit, Start again at another rate and block size.
    callbacks.message(r#"{"type":"action","action":"stop"}"#);
    assert!(session.borrow().idle.is_some());
    callbacks.message(r#"{"type":"commit","key":"level","value":0.3}"#);
    callbacks.message(r#"{"type":"product","data":{"press":true}}"#);
    session.borrow_mut().tick();
    assert_eq!(probe.memory.load(SeqCst), 3);
    callbacks.message(&start_clock(96000, 128));
    assert_eq!(first_level(probe), 0.3);
    // A device change restarts without Stop; edits made while running carry over.
    shared.parameters().set(0, 0.6);
    callbacks.message(&start_clock(44100, 256));
    assert_eq!(first_level(probe), 0.6);
    // A refused start brings the idle processor back.
    callbacks.message(&start_clock(22050, 256));
    assert!(session.borrow().stream.is_none());
    assert!(session.borrow().idle.is_some());
    callbacks.message(r#"{"type":"product","data":{"press":true}}"#);
    session.borrow_mut().tick();
    assert_eq!(probe.memory.load(SeqCst), 4);
    session.borrow_mut().finish();
    // Never more than one processor of the instance at a time.
    assert_eq!(probe.most_live.load(SeqCst), 1);
    assert_eq!(probe.live.load(SeqCst), 0);
}

#[test]
fn edits_while_stopped_are_saved_on_quit() {
    let probe = &PROBES[1];
    let (shared, mut callbacks) = panel_runner::<1>();
    let session = callbacks.session.clone();
    // Run, stop, then edit and quit before any further pump.
    callbacks.message(&start_clock(48000, 64));
    assert!(session.borrow().stream.is_some());
    callbacks.message(r#"{"type":"action","action":"stop"}"#);
    callbacks.message(r#"{"type":"commit","key":"level","value":0.65}"#);
    for _ in 0..3 {
        callbacks.message(r#"{"type":"product","data":{"press":true}}"#);
    }
    // Quitting runs a last idle block, so the presses are in the state.
    session.borrow_mut().finish();
    assert_eq!(probe.live.load(SeqCst), 0);
    let directory = std::env::temp_dir().join(format!("ravet-quit-{}", std::process::id()));
    let path = directory.join("state.ravet");
    save(&shared, &path).unwrap();
    probe.memory.store(0, SeqCst);
    let restored = RunnerShared::<PanelPlugin<1>>::new().unwrap();
    load(&restored, &path).unwrap();
    std::fs::remove_dir_all(directory).unwrap();
    assert_eq!(restored.parameters().get(0), 0.65);
    assert_eq!(probe.memory.load(SeqCst), 3);
}

#[test]
fn window_constraints_follow_the_editor() {
    use crate::Editor;
    let page = Editor::new("<p>x</p>", 1227, 589);
    let limits = |editor: Option<Editor<'_>>, fixed: bool| {
        let (width, height) = editor.map_or((640.0, 420.0), |e| {
            (f64::from(e.width), f64::from(e.height))
        });
        window_constraints(editor, fixed, width, height)
            .map(|c| (c.minimum_size(), c.maximum_size()))
    };
    assert_eq!(
        limits(Some(page), true),
        Some(((1227.0, 589.0), (1227.0, 589.0)))
    );
    assert_eq!(limits(None, false), None);
    // Four times the size, capped at the window's 4096.
    assert_eq!(
        limits(Some(page.resizable()), false),
        Some(((1227.0, 589.0), (4096.0, 2356.0)))
    );
    assert_eq!(
        limits(
            Some(
                page.resizable()
                    .with_minimum_size(818, 393)
                    .keeping_aspect_ratio()
            ),
            false
        ),
        Some(((818.0, 393.0), (4096.0, 2356.0)))
    );
    // Minimums below the window's own are raised to it.
    let small = Editor::new("<p>x</p>", 400, 300)
        .resizable()
        .with_minimum_size(100, 100);
    assert_eq!(
        limits(Some(small), false),
        Some(((320.0, 240.0), (1600.0, 1200.0)))
    );
}

#[test]
fn processor_changes_reach_the_cache_without_coming_back() {
    /// Stops itself in the block after it is started, setting its run
    /// parameter, and records the run values it receives.
    #[derive(Default)]
    struct Sequencer {
        running: bool,
    }
    impl Processor<f32> for Sequencer {
        fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
            let mut started = false;
            for event in block.events {
                SEEN.with_borrow_mut(|seen| seen.push((event.frame_offset, event.data)));
                if let EventData::ParameterValue { value, .. } = event.data {
                    started = value >= 0.5 && !self.running;
                    self.running = value >= 0.5;
                }
            }
            if self.running && !started {
                crate::set_parameter(block, 0, ParameterId(1), 0.0).unwrap();
                self.running = false;
            }
            block.audio.clear_outputs();
            ProcessStatus::Continue
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {}
    }
    struct SequencerPlugin;
    impl PluginExport for SequencerPlugin {
        type Processor = Sequencer;
        const PRODUCT: Product<'static> =
            LevelPlugin::PRODUCT.with_parameters(&[Parameter::toggle("run", "Run", false)
                .with_id(1)
                .processor_editable()]);
        fn create() -> Sequencer {
            Sequencer::default()
        }
    }
    let shared = RunnerShared::<SequencerPlugin>::new().unwrap();
    let engine = Engine::new(shared.clone(), vec![0, 1], Vec::new(), Vec::new(), None).unwrap();
    let mut output = ravet_device::PreparedOutput::new(engine, 48000, 2, 64).unwrap();
    let mut buffer = vec![0.0f32; 2 * 64];
    output.render(&mut buffer);
    // The editor starts the sequencer; in its next block it stops itself.
    shared.parameters().set(0, 1.0);
    output.render(&mut buffer);
    output.render(&mut buffer);
    assert_eq!(shared.parameters().get(0), 0.0);
    // The editor's page sees the change: it polls the cache.
    let mut editor = crate::editor_host::bridge_for(shared.clone());
    use ravet_webview::Callbacks;
    editor.message(r#"{"type":"ready","protocol":1}"#);
    let _info = editor.snapshot();
    let snapshot = editor.snapshot().unwrap();
    assert!(snapshot.contains(r#""run":0"#), "{snapshot}");
    // The processor's own change is not sent back to it.
    SEEN.with_borrow_mut(Vec::clear);
    output.render(&mut buffer);
    output.render(&mut buffer);
    assert_eq!(SEEN.with_borrow(Clone::clone), []);
}
