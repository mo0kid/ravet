//! The C table, exercised through its function pointers in-process.
use super::*;
use crate::{
    AuxiliaryBus, BypassPolicy, Editor, EditorSession, InstanceState, Parameter, Product,
    StateFormat,
    state::{self, SavedState, StateError},
};
use ravet_foundation::{AudioLayout, PrepareError, ProcessBlock, ProcessError};
use std::sync::OnceLock;

const GAIN: u32 = 11;
const MODE: u32 = 12;
const CRASH: u32 = 13;
const BYPASS: u32 = 14;

const PARAMETERS: &[Parameter] = &[
    Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0)
        .with_id(GAIN)
        .with_unit("x"),
    Parameter::stepped("mode", "Mode", 0.0, 3.0, 3, 0.0).with_id(MODE),
    Parameter::toggle("crash", "Crash", false).with_id(CRASH),
    Parameter::bypass("bypass", "Bypass").with_id(BYPASS),
];

/// A version 1 envelope (gain stored doubled): gain 1.5, so 0.75 after migration.
const OLD_PRESET: [u8; 40] = [
    b'R', b'A', b'V', b'E', b'T', b'S', b'T', b'A', 1, 0, 0, 0, b'R', b'V', b'T', b'N', b'A', b'T',
    b'0', b'1', 1, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0, 0x00, 0x00, 0xc0, 0x3f, 0, 0, 0, 0,
];
const PRESETS: &[crate::Preset] = &[
    crate::Preset::values("Half", &[("gain", 0.5), ("mode", 2.0)])
        .with_category("Utility")
        .with_tags(&["quiet", "test"]),
    crate::Preset::state("Old", &OLD_PRESET),
];

/// Applies gain sample-accurately, panics while `crash` is on, reports
/// latency `mode × 10` and records the values it receives.
#[derive(Default)]
struct Recorder {
    config: Option<ProcessConfig>,
    gain: f32,
    mode: f32,
    crash: bool,
    resets: usize,
    values: Vec<(usize, u32, f32)>,
}

impl Recorder {
    fn apply(&mut self, frames: usize, event: &Event) {
        if let EventData::ParameterValue { id, value } = event.data {
            if self.values.len() < self.values.capacity() {
                self.values.push((frames, id.0, value));
            }
            match id.0 {
                GAIN => self.gain = value,
                MODE => self.mode = value,
                CRASH => self.crash = value >= 0.5,
                _ => {}
            }
        }
    }
}

impl Processor<f32> for Recorder {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        self.values = Vec::with_capacity(4096);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let state = ravet_native_dsp::current_float_state().unwrap();
        assert!(
            state.input_flush() && state.result_flush(),
            "native table default guard"
        );
        let Some(config) = self.config else {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::NotPrepared);
        };
        if let Err(error) = config.validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        let frames = block.audio.frames();
        let mut next = 0;
        for frame in 0..frames {
            while next < block.events.len() && block.events[next].frame_offset <= frame {
                self.apply(frames, &block.events[next]);
                next += 1;
            }
            for channel in 0..block.audio.output_channels() {
                let input = block.audio.input(channel).map_or(0.0, |c| c[frame]);
                block.audio.output_mut(channel).unwrap()[frame] = input * self.gain;
            }
        }
        for event in &block.events[next..] {
            self.apply(frames, event);
        }
        if self.crash {
            panic!("crash requested");
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {
        self.resets += 1;
    }
    fn deactivate(&mut self) {
        self.config = None;
    }
    fn latency_samples(&self) -> u32 {
        self.mode as u32 * 10
    }
    fn tail(&self) -> Tail {
        Tail::Samples(42)
    }
}

struct TestPlugin;
impl PluginExport for TestPlugin {
    type Processor = Recorder;
    const PRODUCT: Product<'static> = Product::new(
        "Native Test",
        "RAVET",
        "1.2.3",
        "org.ravet.native-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTNAT01",
            version: 2,
        },
    )
    .with_layouts(&[AudioLayout::STEREO, AudioLayout::MONO])
    .with_parameters(PARAMETERS)
    .with_bypass(BypassPolicy::Hard)
    .with_presets(PRESETS)
    .with_editor(Editor::new("<p>test</p>", 300, 200).resizable());
    fn create() -> Recorder {
        Recorder::default()
    }
    fn migrate_state(saved: &mut SavedState) -> Result<(), StateError> {
        // Version 1 stored gain doubled.
        for (id, value) in &mut saved.parameters {
            if id.0 == GAIN {
                *value /= 2.0;
            }
        }
        Ok(())
    }
    fn import_state(bytes: &[u8]) -> Option<SavedState> {
        match bytes {
            b"panic" => panic!("import hook panicked"),
            b"legacy" => Some(SavedState {
                version: 0,
                parameters: vec![(ParameterId(GAIN), 0.25)],
                extra: Vec::new(),
            }),
            _ => None,
        }
    }
}

struct Host;
impl NativeExport for Host {
    type Plugin = TestPlugin;
    type Kernel = crate::Kernel<0>;
    fn statics() -> Option<&'static NativeStatics> {
        static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
        STATICS.get_or_init(NativeStatics::new::<Host>).as_ref()
    }
}

fn table() -> &'static RavetPluginEntryV1 {
    // SAFETY: a nonnull table lives as long as the library.
    unsafe { entry::<Host>().as_ref() }.expect("table")
}

fn text(pointer: *const c_char) -> &'static str {
    // SAFETY: table strings are NUL-terminated and live forever.
    unsafe { CStr::from_ptr(pointer) }.to_str().unwrap()
}

fn config(frames: u32, layout: (u32, u32)) -> NativeProcessorConfigV1 {
    let mut config = NativeProcessorConfigV1 {
        version: 1,
        maximum_frames: frames,
        maximum_events: 64,
        maximum_output_events: 0,
        bus_count: 1,
        reserved: 0,
        sample_rate: 48_000.0,
        buses: [NativeBusLayoutV1::default(); ravet_native::NATIVE_PROCESSOR_MAXIMUM_BUSES],
    };
    config.buses[0] = NativeBusLayoutV1 {
        inputs: layout.0,
        outputs: layout.1,
    };
    config
}

/// A created and prepared stereo instance.
fn instance() -> *mut c_void {
    let table = table();
    let instance = (table.create)();
    assert!(!instance.is_null());
    // SAFETY: valid instance and configuration.
    let prepared = unsafe { (table.prepare)(instance, &config(512, (2, 2))) };
    assert_eq!(prepared, 0);
    instance
}

fn recorder(instance: *mut c_void) -> &'static Recorder {
    // SAFETY: test-only peek at a stopped instance created by this table.
    let owner = unsafe { &*instance.cast::<Instance<TestPlugin>>() };
    // SAFETY: no processing runs while the test inspects the instance.
    let audio = unsafe { &*owner.audio.get() };
    audio
        .processor
        .as_ref()
        .unwrap()
        .processor()
        .processor()
        .processor()
        .processor()
}

fn parameter_value(id: u32, offset: u32, value: f64) -> NativeEventV1 {
    NativeEventV1 {
        offset,
        kind: native_event_kind::PARAMETER_VALUE,
        parameter_id: id,
        value,
        ..NativeEventV1::default()
    }
}

struct Block {
    code: i32,
    output: [Vec<f32>; 2],
    result: NativeProcessorResultV1,
}

fn process(instance: *mut c_void, input: &[f32], events: &[NativeEventV1]) -> Block {
    let frames = input.len();
    let mut output = [vec![9.0f32; frames], vec![9.0f32; frames]];
    let inputs = [input.as_ptr(), input.as_ptr()];
    let outputs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
    let bus = NativeProcessorBusV1 {
        input_channels: 2,
        output_channels: 2,
        inputs: inputs.as_ptr().cast(),
        outputs: outputs.as_ptr().cast(),
    };
    let mut result = NativeProcessorResultV1 {
        status: 9,
        event_count: 9,
    };
    // SAFETY: every pointer is valid for the declared shape.
    let code = unsafe {
        (table().process)(
            instance,
            &bus,
            1,
            frames as u32,
            events.as_ptr(),
            events.len() as u32,
            ptr::null(),
            ptr::null_mut(),
            0,
            &mut result,
        )
    };
    Block {
        code,
        output,
        result,
    }
}

fn destroy(instance: *mut c_void) {
    // SAFETY: created by this table.
    unsafe { (table().destroy)(instance) };
}

#[test]
fn static_data_matches_the_resolved_product() {
    let table = table();
    assert_eq!(table.version, 1);
    assert_eq!(table.byte_size as usize, size_of::<RavetPluginEntryV1>());
    let resolved = TestPlugin::PRODUCT.resolve().unwrap();
    let identities = resolved.identities();
    // SAFETY: the record lives as long as the table.
    let record = unsafe { &*table.product };
    assert_eq!(text(record.name), "Native Test");
    assert_eq!(text(record.vendor), "RAVET");
    assert_eq!(text(record.version), "1.2.3");
    assert_eq!(text(record.plugin_id), "org.ravet.native-test");
    assert_eq!(text(record.url), "");
    assert_eq!(record.category, category::EFFECT);
    assert_eq!((record.note_input, record.note_output), (0, 0));
    assert_eq!(record.parameter_count, 4);
    assert_eq!(record.auxiliary_count, 0);
    assert!(record.auxiliaries.is_null());
    assert_eq!(record.bypass_index, 3);
    assert_eq!(text(record.clap_id), identities.clap_id);
    assert_eq!(record.vst3_processor_cid, identities.vst3_processor);
    assert_eq!(record.vst3_controller_cid, identities.vst3_controller);
    assert_eq!(record.au_type, u32::from_be_bytes(*b"aufx"));
    assert_eq!(record.au_subtype, u32::from_be_bytes(identities.au_subtype));
    assert_eq!(
        record.au_manufacturer,
        u32::from_be_bytes(identities.au_manufacturer)
    );
    assert_eq!(record.aax_manufacturer, identities.aax_manufacturer);
    assert_eq!(record.aax_product, identities.aax_product);
    assert_eq!(text(record.lv2_uri), identities.lv2_uri);
    assert_eq!(
        (
            record.editor_width,
            record.editor_height,
            record.editor_resizable
        ),
        // Without the `editor` feature the table offers no editor.
        if cfg!(feature = "editor") {
            (300, 200, 1)
        } else {
            (0, 0, 0)
        }
    );
    // SAFETY: layout_count records.
    let layouts = unsafe { slice::from_raw_parts(record.layouts, record.layout_count as usize) };
    assert_eq!(layouts.len(), 2);
    for (layout, (expected, aax)) in layouts.iter().zip(&identities.aax_types) {
        assert_eq!(layout.inputs as usize, expected.input_channels());
        assert_eq!(layout.outputs as usize, expected.output_channels());
        assert_eq!(layout.aax_type_id, *aax);
    }
}

#[test]
fn parameter_metadata_text_and_normalization() {
    let table = table();
    let mut record = RavetPluginParameterV1 {
        id: 0,
        flags: 0,
        scale: 9,
        steps: 9,
        minimum: 0.0,
        maximum: 0.0,
        default_value: 0.0,
        key: ptr::null(),
        name: ptr::null(),
        unit: ptr::null(),
    };
    // SAFETY: valid output record.
    unsafe {
        assert_eq!((table.parameter)(0, &mut record), 0);
        assert_eq!((record.id, record.scale, record.steps), (GAIN, 0, 0));
        assert_eq!(record.flags, parameter_flags::AUTOMATABLE);
        assert_eq!(
            (record.minimum, record.maximum, record.default_value),
            (0.0, 2.0, 1.0)
        );
        assert_eq!(
            (text(record.key), text(record.name), text(record.unit)),
            ("gain", "Gain", "x")
        );
        assert_eq!((table.parameter)(1, &mut record), 0);
        assert_eq!(record.steps, 3);
        assert_eq!(
            record.flags,
            parameter_flags::AUTOMATABLE | parameter_flags::STEPPED
        );
        assert_eq!((table.parameter)(3, &mut record), 0);
        assert_eq!(
            record.flags,
            parameter_flags::AUTOMATABLE | parameter_flags::BYPASS | parameter_flags::STEPPED
        );
        assert_eq!((table.parameter)(4, &mut record), 1);
        assert_eq!((table.parameter)(0, ptr::null_mut()), 1);
    }
    assert_eq!((table.parameter_index)(MODE), 1);
    assert_eq!((table.parameter_index)(BYPASS), 3);
    assert_eq!((table.parameter_index)(999), -1);

    let mut buffer = [0 as c_char; 32];
    let mut value = 0.0;
    // SAFETY: valid buffers.
    unsafe {
        assert_eq!((table.value_to_text)(0, 1.5, buffer.as_mut_ptr(), 32), 0);
        assert_eq!(text(buffer.as_ptr()), "1.50 x");
        assert_eq!((table.text_to_value)(0, buffer.as_ptr(), &mut value), 0);
        assert_eq!(value, 1.5);
        assert_eq!((table.value_to_text)(3, 1.0, buffer.as_mut_ptr(), 32), 0);
        assert_eq!(text(buffer.as_ptr()), "On");
        // Truncated text is NUL-terminated and reported.
        assert_eq!((table.value_to_text)(0, 1.5, buffer.as_mut_ptr(), 4), 1);
        assert_eq!(text(buffer.as_ptr()), "1.5");
        assert_eq!(
            (table.text_to_value)(0, c"nonsense".as_ptr(), &mut value),
            1
        );
        assert_eq!((table.value_to_text)(9, 1.0, buffer.as_mut_ptr(), 32), 1);
        assert_eq!((table.normalize)(0, 0.5, &mut value), 0);
        assert_eq!(value, 0.25);
        assert_eq!((table.normalize)(0, 7.0, &mut value), 0);
        assert_eq!(value, 1.0, "clamped");
        assert_eq!((table.denormalize)(1, 0.4, &mut value), 0);
        assert_eq!(value, 1.0, "snapped to a step");
        assert_eq!((table.normalize)(0, f64::NAN, &mut value), 1);
    }
}

#[test]
fn host_changes_reach_the_processor_and_saved_state() {
    let table = table();
    let instance = instance();
    let input = [0.5f32; 16];
    let block = process(instance, &input, &[]);
    assert_eq!(block.code, 0);
    assert_eq!(
        block.result,
        NativeProcessorResultV1 {
            status: 0,
            event_count: 0
        }
    );
    assert_eq!(block.output[0], input);

    // SAFETY: valid instance.
    unsafe {
        assert_eq!((table.set_value)(instance, 0, 1.5), 0);
        assert_eq!((table.get_value)(instance, 0), 1.5);
        assert_eq!((table.set_value)(instance, 0, f64::NAN), 1);
        assert_eq!((table.set_value)(instance, 9, 1.0), 1);
        assert!((table.get_value)(instance, 9).is_nan());
    }
    let mut length = 0;
    let mut bytes = vec![0u8; 256];
    // SAFETY: valid buffers.
    unsafe {
        assert_eq!(
            (table.save_state)(instance, ptr::null_mut(), 0, &mut length),
            0
        );
        assert_eq!(
            (table.save_state)(instance, bytes.as_mut_ptr(), 4, &mut length),
            1
        );
        assert_eq!(
            (table.save_state)(instance, bytes.as_mut_ptr(), 256, &mut length),
            0
        );
    }
    let product = TestPlugin::PRODUCT.resolve().unwrap();
    let restored = state::restore(&product, &bytes[..length as usize], &state::NoHooks).unwrap();
    assert_eq!(restored.values, [1.5, 0.0, 0.0, 0.0]);

    // The cached change arrives at offset 0 of the next block.
    let block = process(instance, &input, &[]);
    assert_eq!(block.output[0], [0.75; 16]);
    // Host automation keeps its offset, and need not be an exact float.
    let events = [
        parameter_value(999, 0, 1.0),
        parameter_value(GAIN, 4, 0.1),
        parameter_value(GAIN, 8, f64::INFINITY),
    ];
    let block = process(instance, &input, &events);
    assert_eq!(block.code, 0);
    assert_eq!(block.output[1][3], 0.75);
    assert_eq!(block.output[1][4], 0.5 * 0.1f32);
    assert_eq!(block.output[1][15], 0.5 * 0.1f32);
    // SAFETY: valid instance.
    assert_eq!(unsafe { (table.get_value)(instance, 0) }, f64::from(0.1f32));
    // Out-of-range offsets reject the block and silence it.
    let block = process(instance, &input, &[parameter_value(GAIN, 16, 1.0)]);
    assert_eq!(block.code, 1);
    assert_eq!(block.result.status, 2);
    assert_eq!(block.output[0], [0.0; 16]);
    destroy(instance);
}

#[test]
fn loading_state_resets_and_delivers_every_value() {
    let table = table();
    let instance = instance();
    let product = TestPlugin::PRODUCT.resolve().unwrap();
    let resets = recorder(instance).resets;
    let bytes = state::encode(&product, &[0.5, 2.0, 0.0, 0.0], &[]).unwrap();
    // SAFETY: valid buffers.
    unsafe {
        assert_eq!(
            (table.load_state)(instance, bytes.as_ptr(), bytes.len() as u32),
            0
        );
        assert_eq!((table.get_value)(instance, 1), 2.0);
        assert_eq!((table.load_state)(instance, b"junk".as_ptr(), 4), 1);
        assert_eq!((table.get_value)(instance, 1), 2.0, "nothing applied");
    }
    let before = recorder(instance).values.len();
    let block = process(instance, &[1.0; 8], &[]);
    assert_eq!(block.output[0], [0.5; 8]);
    let recorder = recorder(instance);
    assert_eq!(recorder.resets, resets + 1);
    // Every value except the consumed bypass, in a zero-frame block.
    assert_eq!(
        recorder.values[before..],
        [(0, GAIN, 0.5), (0, MODE, 2.0), (0, CRASH, 0.0)]
    );
    // Earlier versions migrate and foreign data imports.
    let mut old = state::encode(&product, &[1.0, 0.0, 0.0, 0.0], &[]).unwrap();
    old[20..24].copy_from_slice(&1u32.to_le_bytes());
    // SAFETY: valid buffers.
    unsafe {
        assert_eq!(
            (table.load_state)(instance, old.as_ptr(), old.len() as u32),
            0
        );
        assert_eq!((table.get_value)(instance, 0), 0.5);
        assert_eq!((table.load_state)(instance, b"legacy".as_ptr(), 6), 0);
        assert_eq!((table.get_value)(instance, 0), 0.25);
    }
    destroy(instance);
}

#[test]
fn legacy_state_keys_are_empty_without_overrides() {
    let table = table();
    // SAFETY: the table and its records live as long as the library.
    let legacy = unsafe { table.legacy_state.as_ref() }.expect("legacy state");
    assert_eq!((text(legacy.au_key), text(legacy.lv2_key)), ("", ""));
    assert_eq!((legacy.aax_chunk_id, legacy.reserved), (0, 0));
}

#[test]
fn factory_presets_are_listed_and_load_through_load_state() {
    let table = table();
    let product = TestPlugin::PRODUCT.resolve().unwrap();
    // SAFETY: the table and its records live as long as the library.
    let presets = unsafe { table.presets.as_ref() }.expect("presets");
    assert_eq!(presets.count, 2);
    // SAFETY: `count` records.
    let records = unsafe { slice::from_raw_parts(presets.presets, presets.count as usize) };
    assert_eq!(text(records[0].name), "Half");
    assert_eq!(text(records[0].category), "Utility");
    // SAFETY: `tag_count` tags.
    let tags = unsafe { slice::from_raw_parts(records[0].tags, records[0].tag_count as usize) };
    assert_eq!(
        tags.iter().map(|tag| text(*tag)).collect::<Vec<_>>(),
        ["quiet", "test"]
    );
    assert_eq!(text(records[1].category), "");
    assert_eq!((records[1].tag_count, records[1].tags), (0, ptr::null()));
    for (index, record) in records.iter().enumerate() {
        // SAFETY: `state_length` bytes.
        let bytes = unsafe { slice::from_raw_parts(record.state, record.state_length as usize) };
        assert_eq!(Some(bytes.to_vec()), product.preset_state(index));
    }
    let instance = instance();
    // SAFETY: valid instance and records.
    unsafe {
        (table.set_value)(instance, 2, 1.0);
        assert_eq!(
            (table.load_state)(instance, records[0].state, records[0].state_length),
            0
        );
        // Listed values apply; the others return to their defaults.
        assert_eq!((table.get_value)(instance, 0), 0.5);
        assert_eq!((table.get_value)(instance, 1), 2.0);
        assert_eq!((table.get_value)(instance, 2), 0.0);
        // An earlier-version envelope migrates like saved state.
        assert_eq!(
            (table.load_state)(instance, records[1].state, records[1].state_length),
            0
        );
        assert_eq!((table.get_value)(instance, 0), 0.75);
        assert_eq!((table.get_value)(instance, 1), 0.0);
    }
    let block = process(instance, &[1.0; 8], &[]);
    assert_eq!(block.output[0], [0.75; 8]);
    destroy(instance);
}

#[test]
fn hard_bypass_policy_applies_through_the_table() {
    let instance = instance();
    let input: Vec<f32> = (0..8).map(|i| i as f32).collect();
    // SAFETY: valid instance.
    unsafe { (table().set_value)(instance, 0, 2.0) };
    let block = process(instance, &input, &[parameter_value(BYPASS, 4, 1.0)]);
    assert_eq!(block.output[0], [0.0, 2.0, 4.0, 6.0, 4.0, 5.0, 6.0, 7.0]);
    assert!(
        recorder(instance)
            .values
            .iter()
            .all(|(_, id, _)| *id != BYPASS),
        "the bypass parameter is consumed"
    );
    destroy(instance);
}

#[test]
fn latency_changes_are_reported_until_read() {
    let table = table();
    let instance = instance();
    let mut timing = NativeProcessorTimingV1::default();
    // SAFETY: valid instance and output.
    unsafe {
        assert_eq!((table.latency_changed)(instance), 0);
        (table.set_value)(instance, 1, 3.0);
        process(instance, &[0.0; 4], &[]);
        assert_eq!((table.latency_changed)(instance), 1);
        assert_eq!((table.timing)(instance, &mut timing), 0);
        assert_eq!(
            timing,
            NativeProcessorTimingV1 {
                latency_samples: 30,
                tail_kind: 1,
                tail_samples: 42
            }
        );
        assert_eq!((table.latency_changed)(instance), 0);
    }
    destroy(instance);
}

#[test]
fn preparation_validates_the_configuration() {
    let table = table();
    let instance = (table.create)();
    // SAFETY: valid instance; configurations are valid memory.
    unsafe {
        assert_eq!((table.prepare)(instance, &config(512, (2, 1))), 1);
        let mut two_buses = config(512, (2, 2));
        two_buses.bus_count = 2;
        two_buses.buses[1] = NativeBusLayoutV1 {
            inputs: 2,
            outputs: 0,
        };
        assert_eq!((table.prepare)(instance, &two_buses), 1);
        assert_eq!((table.prepare)(instance, ptr::null()), 1);
        assert_eq!(process(instance, &[0.0; 4], &[]).code, 1, "not prepared");
        assert_eq!((table.prepare)(instance, &config(512, (1, 1))), 0);
        assert_eq!(process(instance, &[0.0; 4], &[]).code, 1, "wrong bus shape");
        assert_eq!((table.deactivate)(instance), 0);
        assert_eq!((table.reset)(instance), 1);
    }
    destroy(instance);
}

#[test]
fn null_and_misaligned_instances_are_rejected() {
    let table = table();
    let instance = instance();
    // An address no `create` returns; it is never dereferenced.
    let misaligned = instance.cast::<u8>().wrapping_add(1).cast::<c_void>();
    let mut length = 0;
    let mut timing = NativeProcessorTimingV1::default();
    for pointer in [ptr::null_mut(), misaligned] {
        // SAFETY: the table rejects these pointers before dereferencing them.
        unsafe {
            assert!((table.get_value)(pointer, 0).is_nan());
            assert_eq!((table.set_value)(pointer, 0, 1.0), 1);
            assert_eq!(
                (table.save_state)(pointer, ptr::null_mut(), 0, &mut length),
                1
            );
            assert_eq!((table.reset)(pointer), 1);
            assert_eq!((table.timing)(pointer, &mut timing), 1);
            assert_eq!((table.latency_changed)(pointer), 0);
            (table.editor_idle)(pointer);
        }
        assert_eq!(process(pointer, &[1.0; 8], &[]).code, 1);
    }
    // The real instance is untouched.
    assert_eq!(process(instance, &[1.0; 8], &[]).code, 0);
    destroy(instance);
}

#[test]
fn panics_return_2_and_fault_processing_until_prepare() {
    let table = table();
    let instance = instance();
    // SAFETY: valid instance.
    unsafe { (table.set_value)(instance, 2, 1.0) };
    let block = process(instance, &[1.0; 8], &[]);
    assert_eq!(block.code, 2);
    assert_eq!(block.result.status, 2);
    assert_eq!(block.output[0], [0.0; 8], "silenced");
    let mut timing = NativeProcessorTimingV1::default();
    // SAFETY: valid instance and output.
    unsafe {
        assert_eq!((table.reset)(instance), 2);
        assert_eq!((table.timing)(instance, &mut timing), 2);
        assert_eq!(process(instance, &[1.0; 8], &[]).code, 2);
        // Parameters and state keep working.
        assert_eq!((table.set_value)(instance, 2, 0.0), 0);
        let mut length = 0;
        assert_eq!(
            (table.save_state)(instance, ptr::null_mut(), 0, &mut length),
            0
        );
        // A panicking state hook returns 2 and applies nothing.
        assert_eq!((table.load_state)(instance, b"panic".as_ptr(), 5), 2);
        // Prepare recreates the processor and clears the fault.
        assert_eq!((table.prepare)(instance, &config(512, (2, 2))), 0);
    }
    let block = process(instance, &[1.0; 8], &[]);
    assert_eq!(block.code, 0);
    assert_eq!(block.output[0], [1.0; 8]);
    destroy(instance);
}

#[test]
fn processing_and_reset_allocate_nothing() {
    let table = table();
    let instance = instance();
    let product = TestPlugin::PRODUCT.resolve().unwrap();
    let bytes = state::encode(&product, &[0.5, 1.0, 0.0, 0.0], &[]).unwrap();
    let input = [0.25f32; 256];
    let mut output = [[0.0f32; 256]; 2];
    let inputs = [input.as_ptr(), input.as_ptr()];
    let outputs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
    let bus = NativeProcessorBusV1 {
        input_channels: 2,
        output_channels: 2,
        inputs: inputs.as_ptr().cast(),
        outputs: outputs.as_ptr().cast(),
    };
    let transport = NativeTransportV1::from_transport(Transport {
        tempo: Some(120.0),
        ..Transport::default()
    })
    .unwrap();
    let mut result = NativeProcessorResultV1 {
        status: 0,
        event_count: 0,
    };
    // A restore makes the next block synchronize every value.
    // SAFETY: valid buffers.
    unsafe { (table.load_state)(instance, bytes.as_ptr(), bytes.len() as u32) };
    let measured = allocation_counter::measure(|| {
        for i in 0..500 {
            let events = [
                parameter_value(GAIN, 3, 0.3 + f64::from(i % 7) * 0.1),
                parameter_value(BYPASS, 100, f64::from(i % 2)),
            ];
            // SAFETY: valid instance and buffers.
            unsafe {
                (table.set_value)(instance, 1, f64::from(i % 3));
                let code = (table.process)(
                    instance,
                    &bus,
                    1,
                    256,
                    events.as_ptr(),
                    2,
                    &transport,
                    ptr::null_mut(),
                    0,
                    &mut result,
                );
                assert_eq!(code, 0);
            }
        }
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table.reset)(instance) }, 0);
    });
    assert_eq!(measured.count_total, 0);
    assert!(output.iter().flatten().all(|s| s.is_finite()));
    destroy(instance);
}

#[cfg(all(
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
#[test]
fn editor_edits_flow_to_take_edits_and_the_processor() {
    use ravet_webview::Callbacks;
    let table = table();
    let instance = instance();
    // SAFETY: test-only access to the instance's shared state.
    let owner = unsafe { &*instance.cast::<Instance<TestPlugin>>() };
    let mut bridge = crate::editor_host::bridge(NativeTarget {
        shared: owner.shared.clone(),
        instance: owner.product.clone(),
    });
    bridge.message(r#"{"type":"ready","protocol":1}"#);
    assert!(bridge.snapshot().unwrap().contains("\"info\""));
    bridge.message(r#"{"type":"commit","key":"gain","value":0.5}"#);
    // SAFETY: valid instance.
    assert_eq!(unsafe { (table.get_value)(instance, 0) }, 0.5);
    let mut edits = [RavetPluginEditV1::default(); 2];
    // SAFETY: valid buffers.
    unsafe {
        assert_eq!((table.take_edits)(instance, edits.as_mut_ptr(), 2), 2);
        assert_eq!(
            edits[0],
            RavetPluginEditV1 {
                kind: edit_kind::BEGIN,
                index: 0,
                value: 0.0
            }
        );
        assert_eq!(
            edits[1],
            RavetPluginEditV1 {
                kind: edit_kind::VALUE,
                index: 0,
                value: 0.5
            }
        );
        assert_eq!((table.take_edits)(instance, edits.as_mut_ptr(), 2), 1);
        assert_eq!(edits[0].kind, edit_kind::END);
        assert_eq!((table.take_edits)(instance, edits.as_mut_ptr(), 2), 0);
    }
    let block = process(instance, &[1.0; 4], &[]);
    assert_eq!(block.output[0], [0.5; 4]);
    drop(bridge);
    destroy(instance);
}

#[test]
fn editor_open_rejects_unsupported_views() {
    let table = table();
    let instance = instance();
    let mut parent = 0u8;
    // SAFETY: the view kinds are rejected before the parent is used.
    unsafe {
        let parent = (&mut parent as *mut u8).cast();
        // Only the platform's own view kind is accepted (and only with the
        // editor feature); the others, unknown kinds and null parents are not.
        for kind in [view_kind::COCOA, view_kind::WIN32, view_kind::X11, 0, 4] {
            if kind != PLATFORM_VIEW_KIND {
                assert_eq!((table.editor_open)(instance, kind, parent, 300, 200), 1);
            }
        }
        assert_eq!(
            (table.editor_open)(instance, PLATFORM_VIEW_KIND, ptr::null_mut(), 300, 200),
            1
        );
        assert_eq!((table.editor_resize)(instance, 300, 200), 1, "not open");
        (table.editor_idle)(instance);
        (table.editor_close)(instance);
    }
    destroy(instance);
}

/// Compile a C program against the header and compare every offset and size
/// with these Rust definitions. Skipped when no C compiler is installed.
#[test]
fn rust_records_match_the_c_header() {
    use std::{mem::offset_of, process::Command};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut checks: Vec<(String, usize)> = Vec::new();
    macro_rules! check {
        ($c:literal, $rust:ty; $($field:ident),*) => {
            checks.push((format!("sizeof({})", $c), size_of::<$rust>()));
            $(checks.push((
                format!("offsetof({}, {})", $c, stringify!($field)),
                offset_of!($rust, $field),
            ));)*
        };
    }
    check!("RavetPluginLayoutV1", RavetPluginLayoutV1; inputs, outputs, aax_type_id, reserved);
    check!("RavetPluginProductV1", RavetPluginProductV1; name, vendor, version, plugin_id, url,
        category, note_input, note_output, layout_count, layouts, auxiliary_count, auxiliaries,
        parameter_count, bypass_index,
        clap_id, vst3_processor_cid, vst3_controller_cid, au_type, au_subtype, au_manufacturer,
        aax_manufacturer, aax_product, lv2_uri, editor_width, editor_height, editor_resizable,
        precision);
    check!("RavetPluginAuxiliaryBusV1", RavetPluginAuxiliaryBusV1; name, inputs, outputs);
    check!("RavetPluginParameterV1", RavetPluginParameterV1; id, flags, scale, steps, minimum,
        maximum, default_value, key, name, unit);
    check!("RavetPluginEditV1", RavetPluginEditV1; kind, index, value);
    check!("RavetPluginEntryV1", RavetPluginEntryV1; version, byte_size, product, parameter,
        parameter_index, value_to_text, text_to_value, normalize, denormalize, create, destroy,
        get_value, set_value, save_state, load_state, prepare, process, reset, deactivate, timing,
        latency_changed, take_edits, editor_open, editor_resize, editor_close, editor_idle,
        prepare_precision, process64, notes, set_note_output, presets, legacy_state, value_names,
        editor_size, take_parameter_changes);
    check!("RavetPluginValueNamesV1", RavetPluginValueNamesV1; name_count, reserved, names);
    check!("RavetPluginEditorSizeV1", RavetPluginEditorSizeV1; minimum_width, minimum_height,
        maximum_width, maximum_height, keep_aspect_ratio, reserved);
    check!("RavetPluginLegacyStateV1", RavetPluginLegacyStateV1; au_key, lv2_key, aax_chunk_id,
        reserved);
    check!("RavetPluginPresetV1", RavetPluginPresetV1; name, category, tag_count, state_length,
        tags, state);
    check!("RavetPluginPresetsV1", RavetPluginPresetsV1; count, reserved, presets);
    check!("RavetPluginNotesV1", RavetPluginNotesV1; model, raw_midi, lower_members,
        upper_members, member_bend_range, master_bend_range);
    check!("RavetNativeProcessorConfigV1", NativeProcessorConfigV1; version, maximum_frames,
        maximum_events, maximum_output_events, bus_count, reserved, sample_rate, buses);
    check!("RavetNativeProcessorBusV1", NativeProcessorBusV1; input_channels, output_channels,
        inputs, outputs);
    check!("RavetNativeEventV1", NativeEventV1; offset, kind, parameter_id, note_id, scope,
        channel, key, detail, value, words);
    check!("RavetNativeTransportV1", NativeTransportV1; present, flags, sample_position,
        beat_position, tempo, tempo_increment, beat_loop_start, beat_loop_end, sample_loop_start,
        sample_loop_end, bar_start, bar_number, signature_numerator, signature_denominator,
        reserved);
    let mut program = String::from(
        "#include <stdio.h>\n#include <stddef.h>\n#include \"RavetPlugin.h\"\nint main(void) {\n",
    );
    for (expression, _) in &checks {
        program.push_str(&format!("printf(\"%zu\\n\", (size_t){expression});\n"));
    }
    program.push_str("return 0; }\n");
    let directory =
        std::env::temp_dir().join(format!("ravet-plugin-layout-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("layout.c");
    let binary = directory.join("layout");
    std::fs::write(&source, program).unwrap();
    let compiled = Command::new(if cfg!(windows) { "clang" } else { "cc" })
        .arg("-std=c99")
        .arg("-Wall")
        .arg("-Werror")
        .arg("-I")
        .arg(root.join("include"))
        .arg("-I")
        .arg(root.join("../ravet-native/include"))
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .status();
    let Ok(status) = compiled else {
        eprintln!("no C compiler; layout check skipped");
        return;
    };
    assert!(status.success(), "the header must compile as C99");
    let output = Command::new(&binary).output().unwrap();
    let values: Vec<usize> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect();
    assert_eq!(values.len(), checks.len());
    for ((expression, rust), c) in checks.iter().zip(values) {
        assert_eq!(*rust, c, "{expression}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

/// Main output = main input + sidechain; the extra output = main input / 2.
#[derive(Default)]
struct Sidechained {
    config: Option<ProcessConfig>,
}
impl Processor<f32> for Sidechained {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        if let Err(error) = self.config.unwrap().validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        let frames = block.audio.frames();
        let auxiliary = block.auxiliary.as_deref_mut().unwrap();
        let mut sidechain = [0.0f32; 64];
        sidechain[..frames].copy_from_slice(auxiliary[0].input(0).unwrap());
        for channel in 0..2 {
            let input: Vec<f32> = block.audio.input(channel).unwrap().to_vec();
            for frame in 0..frames {
                block.audio.output_mut(channel).unwrap()[frame] = input[frame] + sidechain[frame];
                auxiliary[1].output_mut(channel).unwrap()[frame] = input[frame] / 2.0;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}
struct SidechainPlugin;
impl PluginExport for SidechainPlugin {
    type Processor = Sidechained;
    const PRODUCT: Product<'static> = Product::new(
        "Sidechain Test",
        "RAVET",
        "1.0.0",
        "org.ravet.sidechain-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTSDC01",
            version: 1,
        },
    )
    .with_auxiliary_buses(&[
        AuxiliaryBus::sidechain("Sidechain", 1),
        AuxiliaryBus::output("Direct", 2),
    ]);
    fn create() -> Sidechained {
        Sidechained::default()
    }
}
struct SidechainHost;
impl NativeExport for SidechainHost {
    type Plugin = SidechainPlugin;
    type Kernel = crate::Kernel<0>;
    fn statics() -> Option<&'static NativeStatics> {
        static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
        STATICS
            .get_or_init(NativeStatics::new::<SidechainHost>)
            .as_ref()
    }
}

#[test]
fn auxiliary_buses_reach_the_processor_through_the_table() {
    // SAFETY: a nonnull table lives as long as the library.
    let table = unsafe { entry::<SidechainHost>().as_ref() }.expect("table");
    // SAFETY: the record lives as long as the table.
    let record = unsafe { &*table.product };
    assert_eq!(record.auxiliary_count, 2);
    // SAFETY: the record points at `auxiliary_count` buses for the table's lifetime.
    let buses = unsafe { slice::from_raw_parts(record.auxiliaries, 2) };
    assert_eq!(
        buses
            .iter()
            .map(|bus| (text(bus.name), bus.inputs, bus.outputs))
            .collect::<Vec<_>>(),
        [("Sidechain", 1, 0), ("Direct", 0, 2)]
    );
    let instance = (table.create)();
    let mut prepare = config(64, (2, 2));
    // SAFETY: valid instance and configurations.
    unsafe {
        assert_eq!((table.prepare)(instance, &prepare), 1, "main bus only");
        prepare.bus_count = 3;
        prepare.buses[1] = NativeBusLayoutV1 {
            inputs: 1,
            outputs: 0,
        };
        prepare.buses[2] = NativeBusLayoutV1 {
            inputs: 0,
            outputs: 1,
        };
        assert_eq!(
            (table.prepare)(instance, &prepare),
            1,
            "wrong auxiliary shape"
        );
        prepare.buses[2].outputs = 2;
        assert_eq!((table.prepare)(instance, &prepare), 0);
    }
    let input = [1.0f32, 2.0, 3.0, 4.0];
    let side = [10.0f32, 20.0, 30.0, 40.0];
    let mut main = [vec![0.0f32; 4], vec![0.0f32; 4]];
    let mut direct = [vec![0.0f32; 4], vec![0.0f32; 4]];
    let main_inputs = [input.as_ptr(), input.as_ptr()];
    let main_outputs = [main[0].as_mut_ptr(), main[1].as_mut_ptr()];
    let side_inputs = [side.as_ptr()];
    let direct_outputs = [direct[0].as_mut_ptr(), direct[1].as_mut_ptr()];
    let native = [
        NativeProcessorBusV1 {
            input_channels: 2,
            output_channels: 2,
            inputs: main_inputs.as_ptr().cast(),
            outputs: main_outputs.as_ptr().cast(),
        },
        NativeProcessorBusV1 {
            input_channels: 1,
            output_channels: 0,
            inputs: side_inputs.as_ptr().cast(),
            outputs: ptr::null(),
        },
        NativeProcessorBusV1 {
            input_channels: 0,
            output_channels: 2,
            inputs: ptr::null(),
            outputs: direct_outputs.as_ptr().cast(),
        },
    ];
    let mut result = NativeProcessorResultV1 {
        status: 9,
        event_count: 9,
    };
    let run = |count: u32, result: &mut NativeProcessorResultV1| {
        // SAFETY: every pointer is valid for the declared shape.
        unsafe {
            (table.process)(
                instance,
                native.as_ptr(),
                count,
                4,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                0,
                result,
            )
        }
    };
    assert_eq!(run(1, &mut result), 1, "every prepared bus is required");
    assert_eq!(run(3, &mut result), 0);
    assert_eq!(main[0], [11.0, 22.0, 33.0, 44.0]);
    assert_eq!(main[1], main[0]);
    assert_eq!(direct[0], [0.5, 1.0, 1.5, 2.0]);
    assert_eq!(direct[1], direct[0]);
    // SAFETY: created by this table.
    unsafe { (table.destroy)(instance) };
}

/// A stereo instrument whose stereo output-only auxiliary buses carry
/// `bus number` (1..) on every sample; the main bus carries 0.5.
#[derive(Default)]
struct Stems {
    config: Option<ProcessConfig>,
}
impl Processor<f32> for Stems {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        if let Err(error) = self.config.unwrap().validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        for channel in 0..2 {
            block.audio.output_mut(channel).unwrap().fill(0.5);
        }
        for (index, bus) in block
            .auxiliary
            .as_deref_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            for channel in 0..2 {
                bus.output_mut(channel).unwrap().fill(index as f32 + 1.0);
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}
/// The most auxiliary buses a product may declare, all stereo outputs.
const STEM_BUSES: [AuxiliaryBus<'static>; ravet_foundation::MAXIMUM_AUXILIARY_BUSES] = {
    const NAMES: [&str; ravet_foundation::MAXIMUM_AUXILIARY_BUSES] = [
        "Out 1", "Out 2", "Out 3", "Out 4", "Out 5", "Out 6", "Out 7", "Out 8", "Out 9", "Out 10",
        "Out 11", "Out 12", "Out 13", "Out 14", "Out 15", "Out 16", "Out 17", "Out 18", "Out 19",
        "Out 20", "Out 21", "Out 22", "Out 23", "Out 24", "Out 25", "Out 26", "Out 27", "Out 28",
        "Out 29", "Out 30", "Out 31", "Out 32", "Out 33", "Out 34", "Out 35", "Out 36", "Out 37",
        "Out 38", "Out 39", "Out 40", "Out 41", "Out 42", "Out 43", "Out 44", "Out 45", "Out 46",
        "Out 47", "Out 48", "Out 49", "Out 50", "Out 51", "Out 52", "Out 53", "Out 54", "Out 55",
        "Out 56", "Out 57", "Out 58", "Out 59", "Out 60", "Out 61", "Out 62", "Out 63", "Out 64",
    ];
    let mut buses = [AuxiliaryBus::output("", 2); ravet_foundation::MAXIMUM_AUXILIARY_BUSES];
    let mut index = 0;
    while index < buses.len() {
        buses[index] = AuxiliaryBus::output(NAMES[index], 2);
        index += 1;
    }
    buses
};
/// A plug-in and native host declaring the first `$count` stem buses.
macro_rules! stems_export {
    ($plugin:ident, $host:ident, $count:expr) => {
        struct $plugin;
        impl PluginExport for $plugin {
            type Processor = Stems;
            const PRODUCT: Product<'static> = Product::new(
                "Stems Test",
                "RAVET",
                "1.0.0",
                "org.ravet.stems-test",
                Category::Instrument,
                StateFormat {
                    tag: *b"RVTSTM01",
                    version: 1,
                },
            )
            .with_auxiliary_buses(STEM_BUSES.split_at($count).0);
            fn create() -> Stems {
                Stems::default()
            }
        }
        struct $host;
        impl NativeExport for $host {
            type Plugin = $plugin;
            type Kernel = crate::Kernel<0>;
            fn statics() -> Option<&'static NativeStatics> {
                static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
                STATICS.get_or_init(NativeStatics::new::<$host>).as_ref()
            }
        }
    };
}
stems_export!(Stems16Plugin, Stems16Host, 16);
stems_export!(Stems44Plugin, Stems44Host, 44);
stems_export!(
    StemsMaxPlugin,
    StemsMaxHost,
    ravet_foundation::MAXIMUM_AUXILIARY_BUSES
);

/// Prepare and process every stem of `H`'s product (`stems` auxiliaries)
/// through its native table; older config versions that cannot hold the
/// buses are refused.
fn stems_through_the_table<H: NativeExport>(stems: usize) {
    // SAFETY: a nonnull table lives as long as the library.
    let table = unsafe { entry::<H>().as_ref() }.expect("table");
    // SAFETY: the record lives as long as the table.
    let record = unsafe { &*table.product };
    assert_eq!(record.auxiliary_count as usize, stems);
    // SAFETY: the record points at `auxiliary_count` buses for the table's lifetime.
    let buses = unsafe { slice::from_raw_parts(record.auxiliaries, stems) };
    for (index, bus) in buses.iter().enumerate() {
        assert_eq!(
            (text(bus.name), bus.inputs, bus.outputs),
            (format!("Out {}", index + 1).as_str(), 0, 2)
        );
    }
    let count = 1 + stems;
    let instance = (table.create)();
    let mut prepare = config(64, (0, 2));
    prepare.bus_count = count as u32;
    for bus in &mut prepare.buses[1..count] {
        *bus = NativeBusLayoutV1 {
            inputs: 0,
            outputs: 2,
        };
    }
    let version = ravet_native::native_processor_config_version(count as u32);
    // SAFETY: valid instance and configurations.
    unsafe {
        for older in 1..version {
            prepare.version = older;
            assert_eq!(
                (table.prepare)(instance, &prepare),
                1,
                "version {older} cannot hold {count} buses"
            );
        }
        prepare.version = version;
        assert_eq!((table.prepare)(instance, &prepare), 0);
    }
    let mut storage = vec![[0.0f32; 4]; 2 * count];
    let pointers: Vec<*mut f32> = storage.iter_mut().map(|c| c.as_mut_ptr()).collect();
    let native: Vec<NativeProcessorBusV1> = pointers
        .chunks(2)
        .map(|pair| NativeProcessorBusV1 {
            input_channels: 0,
            output_channels: 2,
            inputs: ptr::null(),
            outputs: pair.as_ptr().cast(),
        })
        .collect();
    let mut result = NativeProcessorResultV1 {
        status: 9,
        event_count: 9,
    };
    let run = |count: usize, result: &mut NativeProcessorResultV1| {
        // SAFETY: every pointer is valid for the declared shape.
        unsafe {
            (table.process)(
                instance,
                native.as_ptr(),
                count as u32,
                4,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                0,
                result,
            )
        }
    };
    assert_eq!(run(9, &mut result), 1, "every prepared bus is required");
    assert_eq!(run(count, &mut result), 0);
    assert_eq!(result.status, 0);
    assert_eq!(storage[0], [0.5; 4]);
    assert_eq!(storage[1], [0.5; 4]);
    for bus in 1..count {
        assert_eq!(storage[2 * bus], [bus as f32; 4], "stem {bus} left");
        assert_eq!(storage[2 * bus + 1], [bus as f32; 4], "stem {bus} right");
    }
    // SAFETY: created by this table.
    unsafe { (table.destroy)(instance) };
}

#[test]
fn stereo_output_buses_reach_the_processor_through_the_table() {
    stems_through_the_table::<Stems16Host>(16);
    stems_through_the_table::<Stems44Host>(44);
    stems_through_the_table::<StemsMaxHost>(ravet_foundation::MAXIMUM_AUXILIARY_BUSES);
}

/// Products declaring f64 and both precisions through the same table.
mod precisions {
    use super::*;
    use ravet_foundation::Sample;

    /// Adds its sample width in bytes to every input sample, so the output
    /// shows which precision ran: +4 for f32, +8 for f64.
    #[derive(Default)]
    struct Width {
        config: Option<ProcessConfig>,
    }

    trait Arithmetic: Sample {
        fn plus_width(self) -> Self;
    }
    impl Arithmetic for f32 {
        fn plus_width(self) -> f32 {
            self + 4.0
        }
    }
    impl Arithmetic for f64 {
        fn plus_width(self) -> f64 {
            self + 8.0
        }
    }

    fn run<S: Arithmetic>(
        width: &mut Width,
        block: &mut ProcessBlock<'_, '_, '_, S>,
    ) -> ProcessStatus {
        let Some(config) = width.config else {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::NotPrepared);
        };
        if let Err(error) = config.validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        for frame in 0..block.audio.frames() {
            let input = block.audio.input(0).unwrap()[frame];
            block.audio.output_mut(0).unwrap()[frame] = input.plus_width();
        }
        ProcessStatus::Continue
    }

    /// f64 only.
    #[derive(Default)]
    struct Wide(Width);
    impl Processor<f64> for Wide {
        fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
            self.0.config = Some(config);
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f64>) -> ProcessStatus {
            run(&mut self.0, block)
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {
            self.0.config = None;
        }
        fn latency_samples(&self) -> u32 {
            64
        }
    }

    /// Both precisions; latency reports the prepared one (32 or 64).
    #[derive(Default)]
    struct Dual {
        width: Width,
        bits: u32,
    }
    impl<S: Arithmetic> Processor<S> for Dual {
        fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
            self.width.config = Some(config);
            self.bits = 8 * size_of::<S>() as u32;
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, S>) -> ProcessStatus {
            run(&mut self.width, block)
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {
            self.width.config = None;
        }
        fn latency_samples(&self) -> u32 {
            self.bits
        }
    }

    const fn product(id: &'static str, precision: Precision) -> Product<'static> {
        Product::new(
            "Precision Test",
            "RAVET",
            "1.0.0",
            id,
            Category::Effect,
            StateFormat {
                tag: *b"RVTPRC01",
                version: 1,
            },
        )
        .with_layouts(&[AudioLayout::MONO])
        .with_precision(precision)
    }

    struct WidePlugin;
    impl PluginExport for WidePlugin {
        type Processor = Wide;
        const PRODUCT: Product<'static> = product("org.ravet.precision-f64", Precision::F64);
        fn create() -> Wide {
            Wide::default()
        }
    }
    struct WideHost;
    impl NativeExport for WideHost {
        type Plugin = WidePlugin;
        type Kernel = crate::Kernel<{ crate::precision_code(&WidePlugin::PRODUCT) }>;
        fn statics() -> Option<&'static NativeStatics> {
            static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
            STATICS.get_or_init(NativeStatics::new::<WideHost>).as_ref()
        }
    }

    struct DualPlugin;
    impl PluginExport for DualPlugin {
        type Processor = Dual;
        const PRODUCT: Product<'static> = product("org.ravet.precision-both", Precision::Both);
        fn create() -> Dual {
            Dual::default()
        }
    }
    struct DualHost;
    impl NativeExport for DualHost {
        type Plugin = DualPlugin;
        type Kernel = crate::Kernel<{ crate::precision_code(&DualPlugin::PRODUCT) }>;
        fn statics() -> Option<&'static NativeStatics> {
            static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
            STATICS.get_or_init(NativeStatics::new::<DualHost>).as_ref()
        }
    }

    fn table_of<H: NativeExport>() -> &'static RavetPluginEntryV1 {
        // SAFETY: a nonnull table lives as long as the library.
        unsafe { entry::<H>().as_ref() }.expect("table")
    }

    fn prepared(table: &RavetPluginEntryV1, bits: u32) -> *mut c_void {
        let instance = (table.create)();
        assert!(!instance.is_null());
        // SAFETY: valid instance and configuration.
        let code = unsafe { (table.prepare_precision)(instance, &config(16, (1, 1)), bits) };
        assert_eq!(code, 0, "prepare with {bits}-bit host buffers");
        instance
    }

    /// Process one mono block of host samples `S`; returns the code and output.
    fn block<S: Sample + From<f32>>(
        table: &RavetPluginEntryV1,
        instance: *mut c_void,
        input: &[S],
    ) -> (i32, Vec<S>) {
        let mut output = vec![S::from(9.0); input.len()];
        let inputs = [input.as_ptr()];
        let outputs = [output.as_mut_ptr()];
        let bus = NativeProcessorBusV1 {
            input_channels: 1,
            output_channels: 1,
            inputs: inputs.as_ptr().cast(),
            outputs: outputs.as_ptr().cast(),
        };
        let mut result = NativeProcessorResultV1 {
            status: 9,
            event_count: 9,
        };
        let process = if size_of::<S>() == 8 {
            table.process64
        } else {
            table.process
        };
        // SAFETY: every pointer is valid for the declared shape and precision.
        let code = unsafe {
            process(
                instance,
                &bus,
                1,
                input.len() as u32,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                0,
                &mut result,
            )
        };
        (code, output)
    }

    fn timing(table: &RavetPluginEntryV1, instance: *mut c_void) -> u32 {
        let mut timing = NativeProcessorTimingV1::default();
        // SAFETY: valid instance; processing has stopped.
        assert_eq!(unsafe { (table.timing)(instance, &mut timing) }, 0);
        timing.latency_samples
    }

    #[test]
    fn records_report_the_declared_precision() {
        // SAFETY: the records live as long as their tables.
        let record = |table: &RavetPluginEntryV1| unsafe { (*table.product).precision };
        assert_eq!(record(super::table()), crate::native::precision::F32);
        assert_eq!(
            record(table_of::<WideHost>()),
            crate::native::precision::F64
        );
        assert_eq!(
            record(table_of::<DualHost>()),
            crate::native::precision::BOTH
        );
        for table in [
            super::table(),
            table_of::<WideHost>(),
            table_of::<DualHost>(),
        ] {
            assert_eq!(table.byte_size as usize, size_of::<RavetPluginEntryV1>());
        }
    }

    #[test]
    fn f32_products_reject_f64_host_buffers() {
        let table = super::table();
        let instance = (table.create)();
        // SAFETY: valid instance and configuration.
        unsafe {
            assert_eq!(
                (table.prepare_precision)(instance, &config(16, (2, 2)), 64),
                1
            );
            assert_eq!(
                (table.prepare_precision)(instance, &config(16, (2, 2)), 48),
                1
            );
            assert_eq!(
                (table.prepare_precision)(instance, &config(16, (2, 2)), 32),
                0
            );
            (table.destroy)(instance);
        }
    }

    #[test]
    fn f64_products_process_in_f64_behind_f32_host_buffers() {
        let table = table_of::<WideHost>();
        let instance = prepared(table, 32);
        let input = [0.1f32, -1.5, 3.0e-3];
        let (code, output) = block(table, instance, &input);
        assert_eq!(code, 0);
        // Widened exactly, processed in f64 (+8), narrowed to the nearest f32.
        let expected: Vec<f32> = input.iter().map(|x| (f64::from(*x) + 8.0) as f32).collect();
        assert_eq!(output, expected);
        assert_eq!(timing(table, instance), 64);
        // The prepared host precision is binding: f64 buffers are rejected.
        let (code, output) = block(table, instance, &[0.1f64]);
        assert_eq!((code, output), (1, vec![0.0]));
        // SAFETY: created by this table.
        unsafe { (table.destroy)(instance) };
    }

    #[test]
    fn f64_products_take_f64_host_buffers_directly() {
        let table = table_of::<WideHost>();
        let instance = prepared(table, 64);
        let input = [0.1f64, 1.0e-300, -2.0];
        let (code, output) = block(table, instance, &input);
        assert_eq!(code, 0);
        assert_eq!(output, [0.1 + 8.0, 1.0e-300 + 8.0, 6.0]);
        // Precision beyond f32 survives: 0.1 + 8 is not an f32 value.
        assert_ne!(output[0], f64::from((0.1f64 + 8.0) as f32));
        let (code, output) = block(table, instance, &[0.5f32]);
        assert_eq!((code, output), (1, vec![0.0]));
        // SAFETY: created by this table.
        unsafe { (table.destroy)(instance) };
    }

    #[test]
    fn both_follows_the_host_precision_and_switches_on_prepare() {
        let table = table_of::<DualHost>();
        let instance = prepared(table, 32);
        assert_eq!(block(table, instance, &[1.0f32]), (0, vec![5.0]));
        assert_eq!(timing(table, instance), 32);
        // SAFETY: valid instance; processing has stopped.
        let code = unsafe { (table.prepare_precision)(instance, &config(16, (1, 1)), 64) };
        assert_eq!(code, 0);
        assert_eq!(block(table, instance, &[1.0f64]), (0, vec![9.0]));
        assert_eq!(timing(table, instance), 64);
        // SAFETY: valid instance; processing has stopped.
        let code = unsafe { (table.prepare)(instance, &config(16, (1, 1))) };
        assert_eq!(code, 0);
        assert_eq!(block(table, instance, &[1.0f32]), (0, vec![5.0]));
        // SAFETY: created by this table.
        unsafe { (table.destroy)(instance) };
    }
}

/// Product data owned by a stateful instance: a block counter its processors
/// advance, saved as extra state, and an editor session reporting it.
#[derive(Default)]
struct Machine {
    blocks: std::sync::atomic::AtomicU64,
    /// `load_extra` rejects state while set.
    refuse: AtomicBool,
}
struct MachineSession {
    machine: Arc<Machine>,
    sent: Option<u64>,
}
impl EditorSession for MachineSession {
    fn message(&mut self, data: &serde_json::Value) -> Option<serde_json::Value> {
        let add = data["add"].as_u64()?;
        let blocks = self.machine.blocks.fetch_add(add, Ordering::AcqRel) + add;
        Some(serde_json::json!({ "added": add, "blocks": blocks }))
    }
    fn update(&mut self) -> Option<serde_json::Value> {
        let blocks = self.machine.blocks.load(Ordering::Acquire);
        (self.sent != Some(blocks)).then(|| {
            self.sent = Some(blocks);
            serde_json::json!({ "blocks": blocks })
        })
    }
}
struct MachineInstance(Arc<Machine>);
impl InstanceState for MachineInstance {
    fn save_extra(&self) -> Result<Vec<u8>, StateError> {
        Ok(self.0.blocks.load(Ordering::Acquire).to_le_bytes().to_vec())
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), StateError> {
        if self.0.refuse.load(Ordering::Acquire) {
            return Err(StateError::Rejected);
        }
        // State without extra data leaves the machine as it is.
        if !extra.is_empty() {
            let bytes = <[u8; 8]>::try_from(extra).map_err(|_| StateError::Malformed)?;
            self.0
                .blocks
                .store(u64::from_le_bytes(bytes), Ordering::Release);
        }
        Ok(())
    }
    fn editor_session(&self) -> Option<Box<dyn EditorSession>> {
        Some(Box::new(MachineSession {
            machine: self.0.clone(),
            sent: None,
        }))
    }
}
impl crate::Instance<Counter> for MachineInstance {
    fn processor(&self) -> Counter {
        Counter {
            machine: self.0.clone(),
            gain: 1.0,
        }
    }
}
/// Counts processed blocks into its instance's machine and applies gain.
struct Counter {
    machine: Arc<Machine>,
    gain: f32,
}
impl Processor<f32> for Counter {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        for event in block.events.iter() {
            if let EventData::ParameterValue { id, value } = event.data
                && id.0 == GAIN
            {
                self.gain = value;
            }
        }
        if block.audio.frames() > 0 {
            self.machine.blocks.fetch_add(1, Ordering::AcqRel);
        }
        for channel in 0..block.audio.output_channels() {
            for frame in 0..block.audio.frames() {
                let input = block.audio.input(channel).map_or(0.0, |c| c[frame]);
                block.audio.output_mut(channel).unwrap()[frame] = input * self.gain;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}
struct StatefulPlugin;
impl PluginExport for StatefulPlugin {
    type Processor = Counter;
    const PRODUCT: Product<'static> = Product::new(
        "Stateful Test",
        "RAVET",
        "1.0.0",
        "org.ravet.stateful-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTSTF01",
            version: 1,
        },
    )
    .with_parameters(&[Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(GAIN)])
    .with_editor(Editor::new("<p>test</p>", 300, 200));
    fn create() -> Counter {
        Self::create_instance().processor()
    }
    fn create_instance() -> Arc<dyn crate::Instance<Counter>> {
        Arc::new(MachineInstance(Arc::new(Machine::default())))
    }
}
struct StatefulHost;
impl NativeExport for StatefulHost {
    type Plugin = StatefulPlugin;
    type Kernel = crate::Kernel<0>;
    fn statics() -> Option<&'static NativeStatics> {
        static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
        STATICS
            .get_or_init(NativeStatics::new::<StatefulHost>)
            .as_ref()
    }
}

mod stateful {
    use super::*;

    fn table() -> &'static RavetPluginEntryV1 {
        // SAFETY: a nonnull table lives as long as the library.
        unsafe { entry::<StatefulHost>().as_ref() }.expect("table")
    }
    fn create() -> *mut c_void {
        let table = table();
        let instance = (table.create)();
        assert!(!instance.is_null());
        // SAFETY: valid instance and configuration.
        assert_eq!(unsafe { (table.prepare)(instance, &config(64, (2, 2))) }, 0);
        instance
    }
    fn machine(instance: *mut c_void) -> Arc<Machine> {
        // SAFETY: test-only access to an instance created by this table.
        let owner = unsafe { &*instance.cast::<Instance<StatefulPlugin>>() };
        // SAFETY: no processing runs while the test inspects the instance.
        let audio = unsafe { &*owner.audio.get() };
        audio
            .processor
            .as_ref()
            .unwrap()
            .processor()
            .processor()
            .processor()
            .processor()
            .machine
            .clone()
    }
    fn run(instance: *mut c_void) -> Vec<f32> {
        let input = [1.0f32; 8];
        let mut output = [vec![0.0f32; 8], vec![0.0f32; 8]];
        let inputs = [input.as_ptr(), input.as_ptr()];
        let outputs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
        let bus = NativeProcessorBusV1 {
            input_channels: 2,
            output_channels: 2,
            inputs: inputs.as_ptr().cast(),
            outputs: outputs.as_ptr().cast(),
        };
        let mut result = NativeProcessorResultV1 {
            status: 0,
            event_count: 0,
        };
        // SAFETY: every pointer is valid for the declared shape.
        let code = unsafe {
            (table().process)(
                instance,
                &bus,
                1,
                8,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null_mut(),
                0,
                &mut result,
            )
        };
        assert_eq!(code, 0);
        output[0].clone()
    }
    fn save(instance: *mut c_void) -> Vec<u8> {
        let mut length = 0;
        // SAFETY: valid instance and buffers.
        unsafe {
            assert_eq!(
                (table().save_state)(instance, ptr::null_mut(), 0, &mut length),
                0
            );
            let mut bytes = vec![0; length as usize];
            assert_eq!(
                (table().save_state)(instance, bytes.as_mut_ptr(), length, &mut length),
                0
            );
            bytes.truncate(length as usize);
            bytes
        }
    }
    fn load(instance: *mut c_void, bytes: &[u8]) -> i32 {
        // SAFETY: valid instance and bytes.
        unsafe { (table().load_state)(instance, bytes.as_ptr(), bytes.len() as u32) }
    }

    #[test]
    fn extra_state_round_trips_with_the_parameters() {
        let source = create();
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().set_value)(source, 0, 0.5) }, 0);
        for _ in 0..3 {
            run(source);
        }
        assert_eq!(machine(source).blocks.load(Ordering::Acquire), 3);
        let bytes = save(source);
        let product = StatefulPlugin::PRODUCT.resolve().unwrap();
        let restored = state::restore(&product, &bytes, &state::NoHooks).unwrap();
        assert_eq!(restored.values, [0.5]);
        assert_eq!(restored.extra, 3u64.to_le_bytes());

        let target = create();
        assert_eq!(load(target, &bytes), 0);
        assert_eq!(machine(target).blocks.load(Ordering::Acquire), 3);
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().get_value)(target, 0) }, 0.5);
        // The processor shares the restored machine and gets the restored gain.
        assert_eq!(run(target), [0.5; 8]);
        assert_eq!(machine(target).blocks.load(Ordering::Acquire), 4);
        destroy_both(source, target);
    }

    #[test]
    fn a_copy_returns_the_bytes_its_size_query_encoded() {
        let instance = create();
        let mut length = 0;
        // SAFETY: valid instance and buffers.
        unsafe {
            assert_eq!(
                (table().save_state)(instance, ptr::null_mut(), 0, &mut length),
                0
            );
            run(instance); // the machine changes between the two calls
            let mut bytes = vec![0; length as usize];
            let mut written = 0;
            assert_eq!(
                (table().save_state)(instance, bytes.as_mut_ptr(), length, &mut written),
                0
            );
            assert_eq!(written, length);
            let product = StatefulPlugin::PRODUCT.resolve().unwrap();
            let restored = state::restore(&product, &bytes, &state::NoHooks).unwrap();
            assert_eq!(
                restored.extra,
                0u64.to_le_bytes(),
                "state at the size query"
            );
            // The next save sees the change.
            let restored = state::restore(&product, &save(instance), &state::NoHooks).unwrap();
            assert_eq!(restored.extra, 1u64.to_le_bytes());
            // A copy into too small a buffer reports the size and keeps the bytes.
            let mut small = [0u8; 4];
            assert_eq!(
                (table().save_state)(instance, small.as_mut_ptr(), 4, &mut written),
                1
            );
            assert_eq!(written, length);
            let mut bytes = vec![0; length as usize];
            assert_eq!(
                (table().save_state)(instance, bytes.as_mut_ptr(), length, &mut written),
                0
            );
        }
        destroy_single(instance);
    }

    #[test]
    fn rejected_extra_state_applies_nothing() {
        let source = create();
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().set_value)(source, 0, 2.0) }, 0);
        run(source);
        let bytes = save(source);
        let target = create();
        machine(target).refuse.store(true, Ordering::Release);
        assert_eq!(load(target, &bytes), 1);
        assert_eq!(machine(target).blocks.load(Ordering::Acquire), 0);
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().get_value)(target, 0) }, 1.0);
        // State saved without extra data keeps the machine.
        machine(target).refuse.store(false, Ordering::Release);
        run(target);
        let product = StatefulPlugin::PRODUCT.resolve().unwrap();
        let plain = state::encode(&product, &[2.0], &[]).unwrap();
        assert_eq!(load(target, &plain), 0);
        assert_eq!(machine(target).blocks.load(Ordering::Acquire), 1);
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().get_value)(target, 0) }, 2.0);
        destroy_both(source, target);
    }

    // The editor host exists only with the `editor` feature on desktop targets.
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    #[test]
    fn editor_sessions_reach_the_instance() {
        use ravet_webview::Callbacks;
        let instance = create();
        // SAFETY: test-only access to the instance's shared state.
        let owner = unsafe { &*instance.cast::<Instance<StatefulPlugin>>() };
        let mut bridge = crate::editor_host::bridge(NativeTarget {
            shared: owner.shared.clone(),
            instance: owner.product.clone(),
        });
        bridge.message(r#"{"type":"ready","protocol":1}"#);
        assert!(bridge.snapshot().unwrap().contains("\"info\""));
        assert!(bridge.snapshot().unwrap().contains("\"snapshot\""));
        assert_eq!(
            bridge.snapshot().unwrap(),
            r#"{"data":{"blocks":0},"type":"product"}"#
        );
        // Unchanged: the parameter snapshot again (the web view skips repeats).
        assert!(bridge.snapshot().unwrap().contains("\"snapshot\""));
        // A reply comes before updates.
        bridge.message(r#"{"type":"product","data":{"add":5}}"#);
        assert_eq!(
            bridge.snapshot().unwrap(),
            r#"{"data":{"added":5,"blocks":5},"type":"product"}"#
        );
        // Parameter changes take precedence over product updates.
        run(instance);
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table().set_value)(instance, 0, 0.25) }, 0);
        assert!(bridge.snapshot().unwrap().contains("0.25"));
        assert_eq!(
            bridge.snapshot().unwrap(),
            r#"{"data":{"blocks":6},"type":"product"}"#
        );
        // A reloaded page gets a new session, which sends everything again.
        bridge.message(r#"{"type":"ready","protocol":1}"#);
        assert!(bridge.snapshot().unwrap().contains("\"info\""));
        assert!(bridge.snapshot().unwrap().contains("\"snapshot\""));
        assert_eq!(
            bridge.snapshot().unwrap(),
            r#"{"data":{"blocks":6},"type":"product"}"#
        );
        drop(bridge);
        destroy_single(instance);
    }

    #[test]
    fn a_recreated_processor_keeps_the_instance() {
        let instance = create();
        run(instance);
        // SAFETY: test-only; mark the instance faulted as a panic would.
        unsafe { &*instance.cast::<Instance<StatefulPlugin>>() }
            .shared
            .fault
            .store(true, Ordering::Release);
        // SAFETY: valid instance and configuration.
        let prepared = unsafe { (table().prepare)(instance, &config(64, (2, 2))) };
        assert_eq!(prepared, 0);
        run(instance);
        assert_eq!(machine(instance).blocks.load(Ordering::Acquire), 2);
        destroy_single(instance);
    }

    fn destroy_single(instance: *mut c_void) {
        // SAFETY: created by this table.
        unsafe { (table().destroy)(instance) };
    }
    fn destroy_both(a: *mut c_void, b: *mut c_void) {
        destroy_single(a);
        destroy_single(b);
    }
}

/// Note models through the table (decision 0302).
mod note_models {
    use super::*;
    use crate::{MpeZones, NoteModel, NotePorts};
    use ravet_foundation::{EventData, MidiMessage, NoteExpression, NoteId, NotePhase, NoteTarget};
    use ravet_native::{decode_native_events, encode_native_events, native_event_kind};
    use std::mem::offset_of;
    use std::sync::Mutex;

    static SEEN: Mutex<Vec<Event>> = Mutex::new(Vec::new());

    /// Records its events and sends every note and expression back out.
    #[derive(Default)]
    struct Echo;
    impl Processor<f32> for Echo {
        fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
            // Test only: a lock on the audio thread is acceptable here.
            SEEN.lock().unwrap().extend_from_slice(block.events);
            for event in block.events {
                if matches!(
                    event.data,
                    EventData::NoteWithId { .. }
                        | EventData::NoteExpression { .. }
                        | EventData::Ump(_)
                ) && let Some(output) = block.output_events.as_mut()
                {
                    let _ = output.push(*event);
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
            "org.ravet.native-echo-test",
            Category::Instrument,
            StateFormat {
                tag: *b"RVTNEC01",
                version: 1,
            },
        )
        .with_notes(NotePorts {
            input: true,
            output: true,
        })
        .with_note_model(NoteModel::Expressive)
        .with_sysex(true)
        .with_mpe(MpeZones {
            lower_members: 3,
            ..MpeZones::NONE
        });
        fn create() -> Echo {
            Echo
        }
    }
    struct EchoHost;
    impl NativeExport for EchoHost {
        type Plugin = EchoPlugin;
        type Kernel = crate::Kernel<0>;
        fn statics() -> Option<&'static NativeStatics> {
            static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
            STATICS.get_or_init(NativeStatics::new::<EchoHost>).as_ref()
        }
    }

    fn midi(bytes: &[u8]) -> EventData {
        EventData::Midi(MidiMessage::from_bytes(bytes).unwrap())
    }

    #[test]
    fn the_table_converts_host_notes_and_generated_output() {
        // SAFETY: a nonnull table lives as long as the library.
        let table = unsafe { entry::<EchoHost>().as_ref() }.expect("table");
        assert!(
            table.byte_size as usize >= offset_of!(RavetPluginEntryV1, notes) + size_of::<usize>()
        );
        // SAFETY: present in this table and valid for its lifetime.
        let notes = unsafe { *table.notes };
        assert_eq!(
            notes,
            RavetPluginNotesV1 {
                model: note_model::EXPRESSIVE,
                raw_midi: 0,
                lower_members: 3,
                upper_members: 0,
                member_bend_range: 48,
                master_bend_range: 2,
                sysex: 1,
            }
        );
        let instance = (table.create)();
        let mut prepared = config(16, (0, 2));
        prepared.maximum_output_events = 64;
        // SAFETY: valid instance and configuration.
        assert_eq!(unsafe { (table.prepare)(instance, &prepared) }, 0);
        let target = NoteTarget {
            channel: Some(0),
            key: Some(60),
            id: Some(NoteId(500)),
        };
        let sysex = EventData::Ump(
            ravet_foundation::UmpSysExChunk::new(
                0,
                None,
                ravet_foundation::SysExForm::Complete,
                &[0x7d, 1, 2],
            )
            .unwrap()
            .packet(),
        );
        let host = [
            // A VST3-style note with a host ID and a tuning expression.
            Event {
                frame_offset: 0,
                data: EventData::NoteWithId {
                    id: NoteId(500),
                    phase: NotePhase::On,
                    channel: 0,
                    key: 60,
                    velocity: 1.0,
                },
            },
            Event {
                frame_offset: 1,
                data: EventData::NoteExpression {
                    target,
                    expression: NoteExpression::Tuning,
                    value: 12.0,
                },
            },
            // An MPE note on member channel 2.
            Event {
                frame_offset: 2,
                data: midi(&[0x92, 64, 127]),
            },
            // SysEx as a SysEx7 packet: delivered and echoed unchanged.
            Event {
                frame_offset: 3,
                data: sysex,
            },
        ];
        let mut records = [NativeEventV1::default(); 8];
        let records = encode_native_events(&host, 16, &mut records).unwrap();
        let mut output = [vec![0.0f32; 16], vec![0.0f32; 16]];
        let outputs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
        let bus = NativeProcessorBusV1 {
            input_channels: 0,
            output_channels: 2,
            inputs: ptr::null(),
            outputs: outputs.as_ptr().cast(),
        };
        let mut generated = [NativeEventV1::default(); 64];
        let mut result = NativeProcessorResultV1 {
            status: 9,
            event_count: 9,
        };
        SEEN.lock().unwrap().clear();
        // SAFETY: every pointer is valid for the declared shape.
        let code = unsafe {
            (table.process)(
                instance,
                &bus,
                1,
                16,
                records.as_ptr(),
                records.len() as u32,
                ptr::null(),
                generated.as_mut_ptr(),
                generated.len() as u32,
                &mut result,
            )
        };
        assert_eq!((code, result.status), (0, 0));
        let seen: Vec<_> = SEEN.lock().unwrap().iter().map(|e| e.data).collect();
        assert_eq!(
            seen,
            [
                host[0].data,
                host[1].data,
                EventData::NoteWithId {
                    id: NoteId(0),
                    phase: NotePhase::On,
                    channel: 2,
                    key: 64,
                    velocity: 1.0,
                },
                sysex,
            ]
        );
        let mut decoded = [Event {
            frame_offset: 0,
            data: midi(&[0xf8]),
        }; 64];
        let decoded =
            decode_native_events(&generated[..result.event_count as usize], 16, &mut decoded)
                .unwrap();
        let decoded: Vec<_> = decoded.iter().map(|e| (e.frame_offset, e.data)).collect();
        assert_eq!(
            decoded,
            [
                // The MPE configuration for the three-member lower zone.
                (0, midi(&[0xb0, 101, 0])),
                (0, midi(&[0xb0, 100, 6])),
                (0, midi(&[0xb0, 6, 3])),
                // The host's note moves to member channel 1, its tuning to a bend.
                (0, midi(&[0x91, 60, 127])),
                (1, midi(&[0xe1, 0x00, 0x50])),
                // The MPE note gets the next least recently used member, 2.
                (2, midi(&[0x92, 64, 127])),
                (3, sysex),
            ]
        );
        // VST3 asks for note events: the same input now comes back as notes
        // and expressions instead of MIDI.
        // SAFETY: valid instance, processing stopped.
        assert_eq!(unsafe { (table.set_note_output)(instance, 7) }, 1);
        // SAFETY: as above.
        let selected = unsafe { (table.set_note_output)(instance, note_output::NOTE_EVENTS) };
        assert_eq!(selected, 0);
        // SAFETY: valid instance and configuration.
        assert_eq!(unsafe { (table.prepare)(instance, &prepared) }, 0);
        // SAFETY: every pointer is valid for the declared shape.
        let code = unsafe {
            (table.process)(
                instance,
                &bus,
                1,
                16,
                records.as_ptr(),
                records.len() as u32,
                ptr::null(),
                generated.as_mut_ptr(),
                generated.len() as u32,
                &mut result,
            )
        };
        assert_eq!((code, result.status), (0, 0));
        let mut decoded = [Event {
            frame_offset: 0,
            data: midi(&[0xf8]),
        }; 64];
        let decoded =
            decode_native_events(&generated[..result.event_count as usize], 16, &mut decoded)
                .unwrap();
        let kinds: Vec<_> = generated[..decoded.len()].iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                native_event_kind::NOTE_ON_WITH_ID,
                native_event_kind::NOTE_EXPRESSION,
                native_event_kind::NOTE_ON_WITH_ID,
                native_event_kind::UMP,
            ]
        );
        assert_eq!(decoded[3].data, sysex);
        assert_eq!(
            decoded[1].data,
            EventData::NoteExpression {
                target: NoteTarget {
                    id: Some(NoteId(500)),
                    ..NoteTarget::default()
                },
                expression: NoteExpression::Tuning,
                value: 12.0,
            }
        );
        destroy_with(table, instance);
    }

    fn destroy_with(table: &RavetPluginEntryV1, instance: *mut c_void) {
        // SAFETY: created by this table.
        unsafe { (table.destroy)(instance) };
    }
}

/// A product with value names, a display range and a constrained editor.
struct LabelledPlugin;
impl PluginExport for LabelledPlugin {
    type Processor = Recorder;
    const PRODUCT: Product<'static> = Product::new(
        "Labelled Test",
        "RAVET",
        "1.0.0",
        "org.ravet.labelled-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTLBL01",
            version: 1,
        },
    )
    .with_parameters(&[
        Parameter::linear("drive", "Drive", 0.0, 1.0, 0.5).with_display_range(0.0, 10.0),
        Parameter::toggle("waveform", "Waveform", false).with_value_names(&["Saw", "Square"]),
        Parameter::stepped("sync", "Sync", 0.0, 2.0, 2, 0.0).with_value_names(&[
            "Internal",
            "Host",
            "MIDI clock",
        ]),
    ])
    .with_editor(
        Editor::new("<p>test</p>", 1227, 589)
            .resizable()
            .with_minimum_size(818, 393)
            .keeping_aspect_ratio(),
    );
    fn create() -> Recorder {
        Recorder::default()
    }
}
struct LabelledHost;
impl NativeExport for LabelledHost {
    type Plugin = LabelledPlugin;
    type Kernel = crate::Kernel<0>;
    fn statics() -> Option<&'static NativeStatics> {
        static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
        STATICS
            .get_or_init(NativeStatics::new::<LabelledHost>)
            .as_ref()
    }
}

#[test]
fn value_names_and_display_ranges_reach_the_table() {
    // SAFETY: a nonnull table lives as long as the library.
    let table = unsafe { entry::<LabelledHost>().as_ref() }.expect("table");
    let format = |index: u32, value: f64| {
        let mut buffer = [0 as c_char; 64];
        // SAFETY: 64 writable bytes.
        let status = unsafe { (table.value_to_text)(index, value, buffer.as_mut_ptr(), 64) };
        assert_eq!(status, 0);
        // SAFETY: NUL-terminated by value_to_text.
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_str()
            .unwrap()
            .to_owned()
    };
    let parse = |index: u32, text: &CStr| {
        let mut value = f64::NAN;
        // SAFETY: a NUL-terminated string and an aligned output.
        let status = unsafe { (table.text_to_value)(index, text.as_ptr(), &mut value) };
        (status == 0).then_some(value)
    };
    assert_eq!(format(0, 0.5), "5.00");
    assert_eq!(parse(0, c"7"), Some(f64::from(0.7_f32)));
    assert_eq!(format(1, 0.0), "Saw");
    assert_eq!(format(1, 1.0), "Square");
    assert_eq!(parse(1, c"square"), Some(1.0));
    assert_eq!(format(2, 2.0), "MIDI clock");
    assert_eq!(parse(2, c"Host"), Some(1.0));
    assert_eq!(parse(2, c"Clock"), None);

    // SAFETY: one record per parameter, living as long as the library.
    let records = unsafe { slice::from_raw_parts(table.value_names, 3) };
    assert_eq!(records[0].name_count, 0);
    assert!(records[0].names.is_null());
    let names = |record: &RavetPluginValueNamesV1| {
        // SAFETY: name_count strings.
        unsafe { slice::from_raw_parts(record.names, record.name_count as usize) }
            .iter()
            .map(|name| text(*name))
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&records[1]), ["Saw", "Square"]);
    assert_eq!(names(&records[2]), ["Internal", "Host", "MIDI clock"]);
    // The TestPlugin table names nothing but still has a record per parameter.
    // SAFETY: as above.
    let plain = unsafe { slice::from_raw_parts(table_records().0, table_records().1) };
    assert!(plain.iter().all(|record| record.name_count == 0));

    // SAFETY: never null.
    let size = unsafe { table.editor_size.as_ref() }.expect("editor size");
    if cfg!(feature = "editor") {
        assert_eq!(
            *size,
            RavetPluginEditorSizeV1 {
                minimum_width: 818,
                minimum_height: 393,
                maximum_width: 4908,
                maximum_height: 2356,
                keep_aspect_ratio: 1,
                reserved: 0,
            }
        );
    } else {
        assert_eq!(*size, RavetPluginEditorSizeV1::default());
    }
    // SAFETY: never null.
    let fixed = unsafe { table_size().as_ref() }.expect("editor size");
    if cfg!(feature = "editor") {
        assert_eq!(
            (
                fixed.minimum_width,
                fixed.maximum_width,
                fixed.keep_aspect_ratio
            ),
            (300, 1200, 0)
        );
    }
}

fn table_records() -> (*const RavetPluginValueNamesV1, usize) {
    let table = table();
    // SAFETY: the product record lives as long as the library.
    let count = unsafe { &*table.product }.parameter_count as usize;
    (table.value_names, count)
}

fn table_size() -> *const RavetPluginEditorSizeV1 {
    table().editor_size
}

#[test]
fn product_validation_rejects_bad_value_labels_and_editor_sizes() {
    use crate::ProductError;
    const BASE: Product<'static> = Product::new(
        "Labels",
        "RAVET",
        "1.0.0",
        "org.ravet.labels",
        Category::Effect,
        StateFormat {
            tag: *b"RVTLBL02",
            version: 1,
        },
    );
    let invalid = |parameter: Parameter<'static>| {
        let parameters: &'static [Parameter<'static>] = Box::leak(Box::new([parameter]));
        BASE.with_parameters(parameters).resolve().err()
    };
    let bad = Some(ProductError::InvalidValueLabels(0));
    let toggle = Parameter::toggle("t", "T", false);
    assert_eq!(invalid(toggle.with_value_names(&["A", "B"])), None);
    assert_eq!(invalid(toggle.with_value_names(&["A"])), bad, "count");
    assert_eq!(invalid(toggle.with_value_names(&["A", "a"])), bad, "case");
    assert_eq!(invalid(toggle.with_value_names(&["A", " "])), bad, "blank");
    assert_eq!(
        invalid(toggle.with_value_names(&["A", "B\n"])),
        bad,
        "control"
    );
    let long: &'static str = Box::leak("x".repeat(65).into_boxed_str());
    let names: &'static [&'static str] = Box::leak(Box::new(["A", long]));
    assert_eq!(invalid(toggle.with_value_names(names)), bad, "length");
    assert_eq!(
        invalid(Parameter::linear("l", "L", 0.0, 1.0, 0.0).with_value_names(&["A", "B"])),
        bad,
        "continuous"
    );
    assert_eq!(
        invalid(Parameter::stepped("s", "S", 0.0, 1.0, 2, 0.0).with_value_names(&["A", "B", "C"])),
        bad,
        "fractional steps"
    );
    assert_eq!(
        invalid(Parameter::bypass("b", "B").with_value_names(&["A", "B"])),
        bad,
        "bypass"
    );
    assert_eq!(
        invalid(
            toggle
                .with_value_names(&["A", "B"])
                .with_display_range(0.0, 1.0)
        ),
        bad,
        "both"
    );
    let knob = Parameter::linear("k", "K", 0.0, 1.0, 0.0);
    assert_eq!(invalid(knob.with_display_range(0.0, 10.0)), None);
    assert_eq!(invalid(knob.with_display_range(10.0, -10.0)), None);
    assert_eq!(invalid(knob.with_display_range(1.0, 1.0)), bad, "empty");
    assert_eq!(invalid(knob.with_display_range(0.0, f32::INFINITY)), bad);
    assert_eq!(
        invalid(Parameter::bypass("b", "B").with_display_range(0.0, 10.0)),
        bad
    );

    let editor = |editor: Editor<'static>| BASE.with_editor(editor).resolve().err();
    let page = Editor::new("<p>x</p>", 300, 200);
    assert_eq!(editor(page.resizable().with_minimum_size(64, 64)), None);
    assert_eq!(editor(page.resizable().with_minimum_size(300, 200)), None);
    assert_eq!(editor(page.keeping_aspect_ratio()), None);
    for invalid in [
        page.with_minimum_size(200, 100),
        page.resizable().with_minimum_size(63, 100),
        page.resizable().with_minimum_size(301, 100),
        page.resizable().with_minimum_size(100, 201),
    ] {
        assert_eq!(editor(invalid), Some(ProductError::InvalidEditor));
    }
}

/// `ravet_plugin_editor_constrain` in the C header agrees with
/// [`Editor::constrain`], and both keep their own results unchanged. Skipped
/// when no C compiler is installed.
#[test]
fn c_editor_constraint_matches_rust() {
    use std::process::Command;
    let editors = [
        Editor::new("x", 300, 200),
        Editor::new("x", 300, 200).resizable(),
        Editor::new("x", 300, 200)
            .resizable()
            .keeping_aspect_ratio(),
        Editor::new("x", 1227, 589)
            .resizable()
            .with_minimum_size(818, 393),
        Editor::new("x", 1227, 589)
            .resizable()
            .with_minimum_size(818, 393)
            .keeping_aspect_ratio(),
        Editor::new("x", 641, 97)
            .resizable()
            .with_minimum_size(64, 64)
            .keeping_aspect_ratio(),
        Editor::new("x", 4096, 64)
            .resizable()
            .keeping_aspect_ratio(),
    ];
    let proposals: Vec<(u32, u32)> = [0, 1, 63, 64, 100, 393, 589, 817, 818, 1000, 1227, 2000]
        .iter()
        .flat_map(|w| {
            [0, 1, 64, 97, 200, 392, 393, 589, 960, 2356, 2357, 20000]
                .iter()
                .map(move |h| (*w, *h))
        })
        .chain([(u32::MAX, u32::MAX), (4908, 2356), (16384, 16384)])
        .collect();
    let mut expected = Vec::new();
    let mut program = String::from(
        "#include <stdio.h>\n#include \"RavetPlugin.h\"\nint main(void) {\n\
         RavetPluginProductV1 p = {0}; RavetPluginEditorSizeV1 s = {0};\n\
         RavetPluginEntryV1 e = {0}; uint32_t w, h;\n\
         e.byte_size = sizeof e; e.product = &p; e.editor_size = &s;\n",
    );
    for editor in editors {
        let (minimum, maximum) = (editor.minimum(), editor.maximum());
        program.push_str(&format!(
            "p.editor_width = {}; p.editor_height = {}; p.editor_resizable = {};\n\
             s.minimum_width = {}; s.minimum_height = {}; s.maximum_width = {}; \
             s.maximum_height = {}; s.keep_aspect_ratio = {};\n",
            editor.width,
            editor.height,
            u32::from(editor.resizable),
            minimum.0,
            minimum.1,
            maximum.0,
            maximum.1,
            u32::from(editor.resizable && editor.keep_aspect_ratio),
        ));
        for (width, height) in &proposals {
            let result = editor.constrain(*width, *height);
            assert_eq!(editor.constrain(result.0, result.1), result, "stable");
            assert!(editor.accepts(result.0, result.1), "{result:?}");
            if editor.keep_aspect_ratio && editor.resizable {
                let exact =
                    f64::from(result.0) * f64::from(editor.height) / f64::from(editor.width);
                assert!((f64::from(result.1) - exact).abs() <= 0.5, "{result:?}");
            }
            expected.push(result);
            program.push_str(&format!(
                "w = {width}u; h = {height}u; ravet_plugin_editor_constrain(&e, &w, &h); \
                 printf(\"%u %u\\n\", w, h);\n"
            ));
        }
    }
    // A table without the field keeps the 0.1 rule: one to four times, no aspect.
    program.push_str(
        "e.byte_size = offsetof(RavetPluginEntryV1, value_names);\n\
         p.editor_width = 300; p.editor_height = 200; p.editor_resizable = 1;\n\
         w = 100; h = 5000; ravet_plugin_editor_constrain(&e, &w, &h); printf(\"%u %u\\n\", w, h);\n\
         return 0; }\n",
    );
    expected.push((300, 800));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let directory =
        std::env::temp_dir().join(format!("ravet-plugin-constrain-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let source = directory.join("constrain.c");
    let binary = directory.join("constrain");
    std::fs::write(&source, program).unwrap();
    let compiled = Command::new(if cfg!(windows) { "clang" } else { "cc" })
        .args(["-std=c99", "-Wall", "-Wextra", "-Werror", "-I"])
        .arg(root.join("include"))
        .arg("-I")
        .arg(root.join("../ravet-native/include"))
        .arg(&source)
        .arg("-o")
        .arg(&binary)
        .status();
    let Ok(status) = compiled else {
        eprintln!("no C compiler; constraint check skipped");
        return;
    };
    assert!(status.success(), "the header must compile as C99");
    let output = Command::new(&binary).output().unwrap();
    let actual: Vec<(u32, u32)> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let (w, h) = line.split_once(' ').unwrap();
            (w.parse().unwrap(), h.parse().unwrap())
        })
        .collect();
    assert_eq!(actual.len(), expected.len());
    for (index, (c, rust)) in actual.iter().zip(&expected).enumerate() {
        assert_eq!(c, rust, "case {index}");
    }
    let _ = std::fs::remove_dir_all(directory);
}

/// Parameter values the processor sets itself (decision 0312) through the table.
mod processor_changes {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const RUN: u32 = 21;
    const LEVEL: u32 = 22;
    const GAIN: u32 = 23;
    /// Parameter events the processor received for `RUN`.
    static RUN_EVENTS: AtomicUsize = AtomicUsize::new(0);

    const PARAMETERS: &[Parameter] = &[
        Parameter::toggle("run", "Run", false)
            .with_id(RUN)
            .processor_editable(),
        Parameter::linear("level", "Level", 0.0, 1.0, 0.0)
            .with_id(LEVEL)
            .read_only(),
        Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(GAIN),
    ];

    /// Stops itself in the block after the host starts it, and reports the
    /// block length (in thousands of frames) as its level.
    #[derive(Default)]
    struct Sequencer {
        running: bool,
    }
    impl Processor<f32> for Sequencer {
        fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
            assert_eq!(
                config.maximum_output_events(),
                crate::PARAMETER_OUTPUT_EVENTS
            );
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
            let mut started = false;
            for event in block.events {
                if let EventData::ParameterValue { id, value } = event.data
                    && id.0 == RUN
                {
                    RUN_EVENTS.fetch_add(1, Ordering::Relaxed);
                    started = value >= 0.5 && !self.running;
                    self.running = value >= 0.5;
                }
            }
            block.audio.clear_outputs();
            let frames = block.audio.frames();
            if frames == 0 {
                return ProcessStatus::Continue;
            }
            if self.running && !started {
                crate::set_parameter(block, 0, ParameterId(RUN), 0.0).unwrap();
                self.running = false;
            }
            crate::set_parameter(block, 0, ParameterId(LEVEL), frames as f32 / 1000.0).unwrap();
            ProcessStatus::Continue
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {}
    }

    struct SequencerPlugin;
    impl PluginExport for SequencerPlugin {
        type Processor = Sequencer;
        const PRODUCT: Product<'static> = Product::new(
            "Native Sequencer",
            "RAVET",
            "1.0.0",
            "org.ravet.native-sequencer",
            Category::Instrument,
            StateFormat {
                tag: *b"RVTNSEQ1",
                version: 1,
            },
        )
        .with_layouts(&[AudioLayout::STEREO_INSTRUMENT])
        .with_parameters(PARAMETERS);
        fn create() -> Sequencer {
            Sequencer::default()
        }
    }

    struct SequencerHost;
    impl NativeExport for SequencerHost {
        type Plugin = SequencerPlugin;
        type Kernel = crate::Kernel<0>;
        fn statics() -> Option<&'static NativeStatics> {
            static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
            STATICS
                .get_or_init(NativeStatics::new::<SequencerHost>)
                .as_ref()
        }
    }

    fn table() -> &'static RavetPluginEntryV1 {
        // SAFETY: a nonnull table lives as long as the library.
        unsafe { entry::<SequencerHost>().as_ref() }.expect("table")
    }

    fn run(instance: *mut c_void, frames: usize, events: &[NativeEventV1]) {
        let mut output = [vec![0.0f32; frames], vec![0.0f32; frames]];
        let outputs = [output[0].as_mut_ptr(), output[1].as_mut_ptr()];
        let bus = NativeProcessorBusV1 {
            input_channels: 0,
            output_channels: 2,
            inputs: ptr::null(),
            outputs: outputs.as_ptr().cast(),
        };
        let mut result = NativeProcessorResultV1 {
            status: 9,
            event_count: 9,
        };
        // SAFETY: every pointer is valid for the declared shape.
        let code = unsafe {
            (table().process)(
                instance,
                &bus,
                1,
                frames as u32,
                events.as_ptr(),
                events.len() as u32,
                ptr::null(),
                ptr::null_mut(),
                0,
                &mut result,
            )
        };
        assert_eq!((code, result.status), (0, 0));
    }

    fn take(instance: *mut c_void, capacity: usize) -> Vec<(u32, u32, f64)> {
        let mut records = vec![RavetPluginEditV1::default(); capacity];
        // SAFETY: `capacity` writable records.
        let count = unsafe {
            (table().take_parameter_changes)(instance, records.as_mut_ptr(), capacity as u32)
        };
        records[..count as usize]
            .iter()
            .map(|record| (record.kind, record.index, record.value))
            .collect()
    }

    #[test]
    fn processor_changes_reach_the_cache_and_are_taken_once() {
        let table = table();
        assert!(
            table.byte_size as usize
                >= std::mem::offset_of!(RavetPluginEntryV1, take_parameter_changes)
                    + size_of::<usize>()
        );
        let mut record = RavetPluginParameterV1 {
            id: 0,
            flags: 0,
            scale: 0,
            steps: 0,
            minimum: 0.0,
            maximum: 0.0,
            default_value: 0.0,
            key: ptr::null(),
            name: ptr::null(),
            unit: ptr::null(),
        };
        // SAFETY: valid output record.
        unsafe { (table.parameter)(0, &mut record) };
        assert_eq!(
            record.flags,
            parameter_flags::AUTOMATABLE
                | parameter_flags::STEPPED
                | parameter_flags::PROCESSOR_EDITABLE
        );
        // SAFETY: valid output record.
        unsafe { (table.parameter)(1, &mut record) };
        assert_eq!(record.flags, parameter_flags::READ_ONLY);

        let instance = (table.create)();
        assert!(!instance.is_null());
        // SAFETY: valid instance and configuration.
        assert_eq!(unsafe { (table.prepare)(instance, &config(64, (0, 2))) }, 0);
        RUN_EVENTS.store(0, Ordering::Relaxed);
        // The host starts the sequencer.
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table.set_value)(instance, 0, 1.0) }, 0);
        run(instance, 32, &[]);
        assert_eq!(
            take(instance, 8),
            [(edit_kind::VALUE, 1, f64::from(0.032f32))]
        );
        // It stops itself: the cache follows at once.
        run(instance, 16, &[]);
        // SAFETY: valid instance.
        assert_eq!(unsafe { (table.get_value)(instance, 0) }, 0.0);
        // One record per parameter, at most `capacity`, the rest kept.
        assert_eq!(take(instance, 1), [(edit_kind::VALUE, 0, 0.0)]);
        assert_eq!(
            take(instance, 8),
            [(edit_kind::VALUE, 1, f64::from(0.016f32))]
        );
        assert_eq!(take(instance, 8), []);
        // The processor never receives its own change back.
        run(instance, 16, &[]);
        assert_eq!(RUN_EVENTS.load(Ordering::Relaxed), 1);
        // Equal values are not changes; a restore clears pending ones.
        assert_eq!(take(instance, 8), []);
        run(instance, 8, &[]);
        let mut bytes = vec![0u8; 256];
        let mut length = 0;
        // SAFETY: valid instance and buffers.
        unsafe {
            assert_eq!(
                (table.save_state)(instance, bytes.as_mut_ptr(), 256, &mut length),
                0
            );
            assert_eq!((table.load_state)(instance, bytes.as_ptr(), length), 0);
        }
        assert_eq!(take(instance, 8), []);
        // A null buffer takes nothing and keeps the marks.
        run(instance, 4, &[]);
        // SAFETY: the table rejects the null buffer before writing.
        let taken = unsafe { (table.take_parameter_changes)(instance, ptr::null_mut(), 8) };
        assert_eq!(taken, 0);
        assert_eq!(
            take(instance, 8),
            [(edit_kind::VALUE, 1, f64::from(0.004f32))]
        );
        // SAFETY: created by this table.
        unsafe { (table.destroy)(instance) };
    }
}

/// The web editor shows values the processor sets: its snapshots read the cache.
#[cfg(all(
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
#[test]
fn the_editor_sees_processor_changes() {
    use ravet_webview::Callbacks;
    const LEVEL: u32 = 31;
    struct Meter;
    impl Processor<f32> for Meter {
        fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
            Ok(())
        }
        fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
            block.audio.clear_outputs();
            crate::set_parameter(block, 0, ParameterId(LEVEL), 0.75).unwrap();
            ProcessStatus::Continue
        }
        fn reset(&mut self) {}
        fn deactivate(&mut self) {}
    }
    struct MeterPlugin;
    impl PluginExport for MeterPlugin {
        type Processor = Meter;
        const PRODUCT: Product<'static> = Product::new(
            "Native Meter",
            "RAVET",
            "1.0.0",
            "org.ravet.native-meter",
            Category::Effect,
            StateFormat {
                tag: *b"RVTNMET1",
                version: 1,
            },
        )
        .with_parameters(&[Parameter::linear("level", "Level", 0.0, 1.0, 0.0)
            .with_id(LEVEL)
            .read_only()]);
        fn create() -> Meter {
            Meter
        }
    }
    struct MeterHost;
    impl NativeExport for MeterHost {
        type Plugin = MeterPlugin;
        type Kernel = crate::Kernel<0>;
        fn statics() -> Option<&'static NativeStatics> {
            static STATICS: OnceLock<Option<NativeStatics>> = OnceLock::new();
            STATICS
                .get_or_init(NativeStatics::new::<MeterHost>)
                .as_ref()
        }
    }
    // SAFETY: a nonnull table lives as long as the library.
    let table = unsafe { entry::<MeterHost>().as_ref() }.expect("table");
    let instance = (table.create)();
    // SAFETY: valid instance and configuration.
    assert_eq!(unsafe { (table.prepare)(instance, &config(8, (2, 2))) }, 0);
    // SAFETY: test-only access to the instance's shared state.
    let owner = unsafe { &*instance.cast::<Instance<MeterPlugin>>() };
    let mut bridge = crate::editor_host::bridge(NativeTarget {
        shared: owner.shared.clone(),
        instance: owner.product.clone(),
    });
    bridge.message(r#"{"type":"ready","protocol":1}"#);
    assert!(bridge.snapshot().unwrap().contains("\"info\""));
    let first = bridge.snapshot().unwrap();
    assert!(first.contains(r#""level":0"#), "{first}");
    let input = [0.0f32; 8];
    let mut output = [[0.0f32; 8]; 2];
    let inputs = [input.as_ptr(), input.as_ptr()];
    let [left, right] = &mut output;
    let outputs = [left.as_mut_ptr(), right.as_mut_ptr()];
    let bus = NativeProcessorBusV1 {
        input_channels: 2,
        output_channels: 2,
        inputs: inputs.as_ptr().cast(),
        outputs: outputs.as_ptr().cast(),
    };
    let mut result = NativeProcessorResultV1 {
        status: 9,
        event_count: 9,
    };
    // SAFETY: every pointer is valid for the declared shape.
    let code = unsafe {
        (table.process)(
            instance,
            &bus,
            1,
            8,
            ptr::null(),
            0,
            ptr::null(),
            ptr::null_mut(),
            0,
            &mut result,
        )
    };
    assert_eq!(code, 0);
    assert!(bridge.snapshot().unwrap().contains(r#""level":0.75"#));
    drop(bridge);
    // SAFETY: created by this table.
    unsafe { (table.destroy)(instance) };
}
