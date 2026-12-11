use super::*;
use crate::{Category, NotePorts, Parameter, Product, StateFormat};
use ravet_foundation::AudioLayout;
use ravet_midi_device::PreparedMidiInput;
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
            // Echo MIDI when the product has a note output.
            if let (EventData::Midi(_), Some(output)) = (event.data, block.output_events.as_mut()) {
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
    // SysEx is not a short message: dropped and counted.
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
    let stream = ClockStream::start(engine, ClockConfig::new(48000, 64, 2).unwrap()).unwrap();
    input.capture_received(0, &[0x92, 67, 80], Instant::now());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut echoed = None;
    while echoed.is_none() && Instant::now() < deadline {
        echoed = sent.pop().map(|packet| packet.as_bytes().to_vec());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(echoed, Some(vec![0x92, 67, 80]));
    // The clock keeps its rate: about 75 blocks in 100 ms (loose bounds for
    // a loaded test machine).
    let before = stream.statistics();
    std::thread::sleep(Duration::from_millis(100));
    let after = stream.statistics();
    let blocks = after.blocks - before.blocks;
    assert!((30..=120).contains(&blocks), "{blocks} blocks in 100 ms");
    assert_eq!(after.frames, after.blocks * 64);
    stream.stop();
}
