//! Parameter values the processor sets itself (decision 0312): the cache's
//! change marks and the `ParameterOutput` layer every export wraps around the
//! product's processor.
use ravet_foundation::{
    AudioBuffer, AudioLayout, Event, EventData, MidiMessage, ParameterGesturePhase, ParameterId,
    PrepareError, ProcessBlock, ProcessConfig, ProcessError, ProcessStatus, Processor, Transport,
};
use ravet_plugin::{
    Category, PARAMETER_OUTPUT_EVENTS, Parameter, ParameterCache, ParameterOutput, Product,
    ProductError, StateFormat, set_parameter,
};
use std::sync::Arc;

const PARAMETERS: &[Parameter] = &[
    Parameter::toggle("run", "Run", true)
        .with_id(1)
        .processor_editable(),
    Parameter::linear("level", "Level", 0.0, 1.0, 0.0)
        .with_id(2)
        .read_only(),
    Parameter::stepped("step", "Step", 0.0, 4.0, 4, 0.0)
        .with_id(3)
        .processor_editable(),
    Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(4),
];
const PRODUCT: Product = Product::new(
    "Test",
    "Test",
    "1.0.0",
    "com.example.parameter-output",
    Category::Effect,
    StateFormat {
        tag: *b"TESTPOUT",
        version: 1,
    },
)
.with_parameters(PARAMETERS);

fn taken(cache: &ParameterCache, limit: usize) -> Vec<(usize, f32)> {
    let mut indices = Vec::new();
    cache.take_processor_changes(limit, |index| indices.push(index));
    indices
        .into_iter()
        .map(|index| (index, cache.get(index)))
        .collect()
}

#[test]
fn parameter_flags_and_validation() {
    let run = PARAMETERS[0];
    assert!(run.is_processor_editable() && run.is_processor_output() && !run.is_read_only());
    assert!(run.is_automatable(), "editable parameters stay automatable");
    assert!(PARAMETERS[1].is_processor_output() && !PARAMETERS[1].is_processor_editable());
    assert!(!PARAMETERS[3].is_processor_output());
    PRODUCT.resolve().unwrap();
    // The host's bypass belongs to the host.
    const BYPASS: &[Parameter] = &[Parameter::bypass("bypass", "Bypass").processor_editable()];
    assert_eq!(
        PRODUCT.with_parameters(BYPASS).resolve().unwrap_err(),
        ProductError::InvalidBypass(0)
    );
}

#[test]
fn cache_marks_coalesce_and_are_taken_once() {
    let product = PRODUCT.resolve().unwrap();
    let cache = ParameterCache::new(&product);
    assert!(!cache.has_processor_changes());
    assert!(taken(&cache, usize::MAX).is_empty());
    cache.set_by_processor(2, 1.0);
    cache.set_by_processor(0, 0.0);
    cache.set_by_processor(2, 3.0);
    assert!(cache.has_processor_changes());
    // Each parameter once, in declaration order, with its latest value.
    assert_eq!(taken(&cache, usize::MAX), [(0, 0.0), (2, 3.0)]);
    assert!(!cache.has_processor_changes());
    // A limit leaves the rest for the next call.
    cache.set_by_processor(0, 1.0);
    cache.set_by_processor(1, 0.5);
    cache.set_by_processor(2, 4.0);
    assert_eq!(taken(&cache, 2), [(0, 1.0), (1, 0.5)]);
    assert_eq!(taken(&cache, 0), []);
    assert_eq!(taken(&cache, 5), [(2, 4.0)]);
    // A refused report can be marked again without changing the value.
    cache.mark_processor_change(1);
    assert_eq!(taken(&cache, 5), [(1, 0.5)]);
    // Host and editor writes are not processor changes; a restore clears marks.
    cache.set(3, 2.0);
    cache.set_by_processor(0, 0.0);
    cache.restore(&[1.0, 0.0, 0.0, 1.0]);
    assert!(taken(&cache, usize::MAX).is_empty());
}

#[test]
fn marks_beyond_one_word_are_taken() {
    // 130 parameters: the marks span three words.
    let parameters: &'static [Parameter<'static>] = Vec::leak(
        (0..130)
            .map(|i| {
                let key: &'static str = String::leak(format!("p{i}"));
                Parameter::linear(key, key, 0.0, 1.0, 0.0).read_only()
            })
            .collect(),
    );
    let product = PRODUCT.with_parameters(parameters).resolve().unwrap();
    let cache = ParameterCache::new(&product);
    for index in [129, 0, 64, 63] {
        cache.set_by_processor(index, 0.25);
    }
    let indices: Vec<_> = taken(&cache, usize::MAX)
        .into_iter()
        .map(|(index, _)| index)
        .collect();
    assert_eq!(indices, [0, 63, 64, 129]);
}

/// Sets parameters as told by its input events: a `ParameterModulation`
/// event asks it to set that parameter to the amount; MIDI is echoed as a
/// note output; gestures are emitted as given.
#[derive(Default)]
struct Setter {
    config: Option<ProcessConfig>,
    fault: bool,
}
impl Processor<f32> for Setter {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        if let Err(error) = self.config.unwrap().validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        block.audio.clear_outputs();
        for event in block.events {
            let offset = event.frame_offset;
            match event.data {
                EventData::ParameterModulation { id, amount } => {
                    set_parameter(block, offset, id, amount).unwrap();
                }
                EventData::ParameterGesture { .. } | EventData::Midi(_) => {
                    block.output_events.as_mut().unwrap().push(*event).unwrap();
                }
                _ => {}
            }
        }
        if self.fault {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::BackendFailure);
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

fn set(offset: usize, id: u32, value: f32) -> Event {
    Event {
        frame_offset: offset,
        data: EventData::ParameterModulation {
            id: ParameterId(id),
            amount: value,
        },
    }
}

/// Run one 8-frame block; returns the events that reach the export's output.
fn run(
    wrapper: &mut ParameterOutput<Setter>,
    events: &[Event],
    output_capacity: usize,
) -> (ProcessStatus, Vec<Event>) {
    let input = [0.0f32; 8];
    let mut output = [0.0f32; 8];
    let mut outputs = [&mut output[..]];
    let inputs = [&input[..]];
    let audio = AudioBuffer::separate(&inputs, &mut outputs, 8).unwrap();
    let mut storage = vec![
        Event {
            frame_offset: 0,
            data: EventData::ParameterValue {
                id: ParameterId(0),
                value: 0.0
            }
        };
        output_capacity
    ];
    let mut block = ProcessBlock::new(audio, events, Transport::default());
    if output_capacity > 0 {
        block.output_events = Some(ravet_foundation::OutputEvents::new(&mut storage, 8));
    }
    let status = wrapper.process(&mut block);
    let generated = block
        .output_events
        .map(|output| output.as_slice().to_vec())
        .unwrap_or_default();
    (status, generated)
}

fn config(output_events: usize) -> ProcessConfig {
    ProcessConfig::new(48000.0, 8, 64, AudioLayout::MONO)
        .unwrap()
        .with_output_events(output_events)
}

#[test]
fn processor_values_reach_the_cache_and_other_events_pass_through() {
    let product = PRODUCT.resolve().unwrap();
    let cache = Arc::new(ParameterCache::new(&product));
    let mut wrapper = ParameterOutput::new(Setter::default(), &product, cache.clone());
    // Room for parameter values beside the export's own output capacity.
    wrapper.prepare(config(4)).unwrap();
    assert_eq!(
        wrapper.processor().config.unwrap().maximum_output_events(),
        4 + PARAMETER_OUTPUT_EVENTS
    );
    let midi = Event {
        frame_offset: 1,
        data: EventData::Midi(MidiMessage::from_bytes(&[0x90, 60, 100]).unwrap()),
    };
    let gesture = Event {
        frame_offset: 1,
        data: EventData::ParameterGesture {
            id: ParameterId(1),
            phase: ParameterGesturePhase::Begin,
        },
    };
    let (status, generated) = run(
        &mut wrapper,
        &[
            set(0, 1, 0.0),  // run: editable
            gesture,         // dropped
            midi,            // passes through
            set(2, 2, 7.0),  // level: read-only, clamped to 1
            set(3, 3, 2.4),  // step: snapped to 2
            set(4, 4, 2.0),  // gain: not settable, ignored
            set(5, 99, 1.0), // unknown, ignored
            set(6, 2, 1.0),  // the value it already set
        ],
        4,
    );
    assert_eq!(status, ProcessStatus::Continue);
    assert_eq!(generated, [midi]);
    assert_eq!(
        taken(&cache, usize::MAX),
        [(0, 0.0), (1, 1.0), (2, 2.0)],
        "gain is untouched"
    );
    assert_eq!(cache.get(3), 1.0);
    // Setting the value the cache already holds reports nothing.
    let (_, generated) = run(&mut wrapper, &[set(0, 1, 0.0)], 4);
    assert!(generated.is_empty());
    assert!(!cache.has_processor_changes());
}

#[test]
fn faulted_blocks_report_nothing() {
    let product = PRODUCT.resolve().unwrap();
    let cache = Arc::new(ParameterCache::new(&product));
    let mut wrapper = ParameterOutput::new(
        Setter {
            fault: true,
            ..Setter::default()
        },
        &product,
        cache.clone(),
    );
    wrapper.prepare(config(0)).unwrap();
    let (status, _) = run(&mut wrapper, &[set(0, 1, 0.0)], 0);
    assert!(matches!(status, ProcessStatus::Fault(_)));
    assert_eq!(cache.get(0), 1.0);
    assert!(!cache.has_processor_changes());
}

#[test]
fn products_without_processor_output_pass_through() {
    const PLAIN: &[Parameter] = &[Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(4)];
    let product = PRODUCT.with_parameters(PLAIN).resolve().unwrap();
    let cache = Arc::new(ParameterCache::new(&product));
    let mut wrapper = ParameterOutput::new(Setter::default(), &product, cache.clone());
    wrapper.prepare(config(0)).unwrap();
    assert_eq!(
        wrapper.processor().config.unwrap().maximum_output_events(),
        0,
        "no extra output for products that never set parameters"
    );
}

#[test]
fn processing_does_not_allocate() {
    let product = PRODUCT.resolve().unwrap();
    let cache = Arc::new(ParameterCache::new(&product));
    let mut wrapper = ParameterOutput::new(Setter::default(), &product, cache.clone());
    wrapper.prepare(config(0)).unwrap();
    let events = [set(0, 1, 0.0), set(1, 2, 0.5)];
    let input = [0.0f32; 8];
    let mut output = [0.0f32; 8];
    let measured = allocation_counter::measure(|| {
        let mut outputs = [&mut output[..]];
        let inputs = [&input[..]];
        let audio = AudioBuffer::separate(&inputs, &mut outputs, 8).unwrap();
        let mut block = ProcessBlock::new(audio, &events, Transport::default());
        assert_eq!(wrapper.process(&mut block), ProcessStatus::Continue);
        cache.take_processor_changes(usize::MAX, |_| {});
    });
    assert_eq!(measured.count_total, 0);
}
