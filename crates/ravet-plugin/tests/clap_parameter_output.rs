//! Parameter values the processor sets itself (decision 0312), through the
//! CLAP export hosted in process: the host receives them as output events and
//! reads them back, and saved state includes processor-editable ones.
#![cfg(feature = "clap")]
use clack_extensions::params::PluginParams;
use clack_host::events::{
    Pckn,
    event_types::{ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent},
    io::EventBuffer,
};
use clack_host::prelude::*;
use ravet_foundation::{
    Event, EventData, ParameterGesturePhase, ParameterId, PrepareError, ProcessBlock,
    ProcessConfig, ProcessStatus, Processor,
};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, Parameter, PluginExport, Product,
    StateFormat, clap::ClapPlugin, set_parameter, state,
};
use std::sync::Mutex;

const RUN: u32 = 1;
const LEVEL: u32 = 2;
const GAIN: u32 = 3;

/// Parameter events the processor received, per block.
static SEEN: Mutex<Vec<Vec<(u32, f32)>>> = Mutex::new(Vec::new());

/// A sequencer: running after the host starts it, it stops itself in its
/// second running block. It reports a level every block, and tries to set a
/// parameter it may not set.
#[derive(Default)]
struct Sequencer {
    running: bool,
    blocks: usize,
}
impl Processor<f32> for Sequencer {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        // The export makes room for parameter output without a note output.
        assert_eq!(
            config.maximum_output_events(),
            ravet_plugin::PARAMETER_OUTPUT_EVENTS
        );
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let mut seen = Vec::new();
        for event in block.events {
            if let EventData::ParameterValue { id, value } = event.data {
                seen.push((id.0, value));
                if id.0 == RUN {
                    self.running = value >= 0.5;
                }
            }
        }
        // Test only: a lock on the audio thread is acceptable here.
        SEEN.lock().unwrap().push(seen);
        block.audio.clear_outputs();
        if self.running {
            self.blocks += 1;
            if self.blocks == 1 {
                set_parameter(block, 3, ParameterId(LEVEL), 0.5).unwrap();
                // Not processor-editable: ignored.
                set_parameter(block, 4, ParameterId(GAIN), 2.0).unwrap();
            } else {
                // Gestures from the processor are dropped; the export makes them.
                let output = block.output_events.as_mut().unwrap();
                output
                    .push(Event {
                        frame_offset: 2,
                        data: EventData::ParameterGesture {
                            id: ParameterId(RUN),
                            phase: ParameterGesturePhase::Begin,
                        },
                    })
                    .unwrap();
                set_parameter(block, 5, ParameterId(RUN), 0.0).unwrap();
                // Clamped to the range.
                set_parameter(block, 6, ParameterId(LEVEL), 7.0).unwrap();
                self.running = false;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

const PARAMETERS: &[Parameter] = &[
    Parameter::toggle("run", "Run", false)
        .with_id(RUN)
        .processor_editable(),
    Parameter::linear("level", "Level", 0.0, 1.0, 0.0)
        .with_id(LEVEL)
        .read_only(),
    Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(GAIN),
];

struct SequencerPlugin;
impl PluginExport for SequencerPlugin {
    type Processor = Sequencer;
    const PRODUCT: Product<'static> = Product::new(
        "Parameter Output Test",
        "RAVET",
        "1.0.0",
        "org.ravet.parameter-output-test",
        Category::Instrument,
        StateFormat {
            tag: *b"RVTPOUT1",
            version: 1,
        },
    )
    .with_parameters(PARAMETERS);
    fn create() -> Sequencer {
        Sequencer::default()
    }
}

/// One host output event, simplified for comparison.
#[derive(Debug, PartialEq)]
enum Out {
    Begin(u32, u32),
    Value(u32, u32, f64),
    End(u32, u32),
}

fn process<H: HostHandlers>(
    started: &mut StartedPluginAudioProcessor<H>,
    events: &EventBuffer,
) -> Vec<Out> {
    let mut output = [[0.0f32; 16]; 2];
    let mut output_ports = AudioPorts::with_capacity(2, 1);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
    }]);
    let mut generated = EventBuffer::with_capacity(16);
    started
        .process(
            &InputAudioBuffers::empty(),
            &mut outputs,
            &InputEvents::from_buffer(events),
            &mut OutputEvents::from_buffer(&mut generated),
            None,
            None,
        )
        .unwrap();
    generated
        .iter()
        .map(|event| {
            let time = event.header().time();
            if let Some(e) = event.as_event::<ParamGestureBeginEvent>() {
                Out::Begin(time, e.param_id().unwrap().get())
            } else if let Some(e) = event.as_event::<ParamGestureEndEvent>() {
                Out::End(time, e.param_id().unwrap().get())
            } else if let Some(e) = event.as_event::<ParamValueEvent>() {
                Out::Value(time, e.param_id().unwrap().get(), e.value())
            } else {
                panic!("unexpected output event")
            }
        })
        .collect()
}

#[test]
fn processor_changes_reach_the_host_cache_and_state() {
    let entry = PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<SequencerPlugin>>>(
        c"parameter-output.clap",
    )
    .unwrap();
    let mut instance =
        ravet_clap_smoke::instance(&entry, c"org.ravet.parameter-output-test").unwrap();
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
    SEEN.lock().unwrap().clear();

    // The host starts the sequencer: a read-only value comes back, without a
    // gesture, at the block's last frame; the gain change is ignored.
    let mut events = EventBuffer::with_capacity(1);
    events.push(&ParamValueEvent::new(
        0,
        ClapId::new(RUN),
        Pckn::match_all(),
        1.0,
    ));
    assert_eq!(process(&mut started, &events), [Out::Value(15, LEVEL, 0.5)]);

    // The sequencer stops itself: a complete gesture for the editable
    // parameter, then the clamped level.
    let none = EventBuffer::new();
    assert_eq!(
        process(&mut started, &none),
        [
            Out::Begin(15, RUN),
            Out::Value(15, RUN, 0.0),
            Out::End(15, RUN),
            Out::Value(15, LEVEL, 1.0),
        ]
    );

    // Nothing more to report, and the processor never receives its own
    // change back.
    assert_eq!(process(&mut started, &none), []);
    let seen = SEEN.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert_eq!(seen[0], [(RUN, 1.0)]);
    assert!(seen[1..].iter().all(Vec::is_empty), "{seen:?}");

    let stopped = started.stop_processing();
    instance.deactivate(stopped);

    // The host reads the processor's values back, and state saves them.
    let handle = instance.plugin_handle();
    let params = handle.get_extension::<PluginParams>().unwrap();
    assert_eq!(params.get_value(&handle, ClapId::new(RUN)), Some(0.0));
    assert_eq!(params.get_value(&handle, ClapId::new(LEVEL)), Some(1.0));
    assert_eq!(params.get_value(&handle, ClapId::new(GAIN)), Some(1.0));
    let mut bytes = Vec::new();
    handle
        .get_extension::<clack_extensions::state::PluginState>()
        .unwrap()
        .save(&handle, &mut bytes)
        .unwrap();
    let product = SequencerPlugin::PRODUCT.resolve().unwrap();
    let saved = state::restore(&product, &bytes, &state::NoHooks).unwrap();
    // Read-only values are not saved: the level restores to its default.
    assert_eq!(saved.values, [0.0, 0.0, 1.0]);
}
