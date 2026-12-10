//! Declared processing precision through the CLAP export, hosted in process.
#![cfg(feature = "clap")]
use clack_extensions::audio_ports::{AudioPortFlags, AudioPortInfoBuffer, PluginAudioPorts};
use clack_host::prelude::*;
use ravet_foundation::{PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, Kernel, PluginExport, Precision,
    Product, StateFormat, clap::ClapPlugin, precision_code,
};

const BLOCK: usize = 3;

/// Adds 8 to its input in f64.
#[derive(Default)]
struct Wide {
    config: Option<ProcessConfig>,
}
impl Processor<f64> for Wide {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f64>) -> ProcessStatus {
        if let Err(error) = self.config.unwrap().validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        for channel in 0..block.audio.output_channels() {
            for frame in 0..block.audio.frames() {
                let input = block.audio.input(channel).unwrap()[frame];
                block.audio.output_mut(channel).unwrap()[frame] = input + 8.0;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}

struct WidePlugin;
impl PluginExport for WidePlugin {
    type Processor = Wide;
    const PRODUCT: Product<'static> = Product::new(
        "Wide Test",
        "RAVET",
        "1.0.0",
        "org.ravet.wide-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTWDE01",
            version: 1,
        },
    )
    .with_precision(Precision::F64);
    fn create() -> Wide {
        Wide::default()
    }
}

type Export = ClapPlugin<WidePlugin, Kernel<{ precision_code(&WidePlugin::PRODUCT) }>>;

fn started(
    entry: &PluginEntry,
) -> (
    PluginInstance<ravet_clap_smoke::SmokeHost>,
    StartedPluginAudioProcessor<ravet_clap_smoke::SmokeHost>,
) {
    let mut instance = ravet_clap_smoke::instance(entry, c"org.ravet.wide-test").unwrap();
    let handle = instance.plugin_handle();
    let ports = handle.get_extension::<PluginAudioPorts>().unwrap();
    for input in [true, false] {
        let mut buffer = AudioPortInfoBuffer::new();
        let port = ports.get(&handle, 0, input, &mut buffer).unwrap();
        assert!(port.flags.contains(
            AudioPortFlags::IS_MAIN
                | AudioPortFlags::SUPPORTS_64BITS
                | AudioPortFlags::PREFERS_64BITS
        ));
    }
    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: 48000.0,
                min_frames_count: 1,
                max_frames_count: BLOCK as u32,
            },
        )
        .unwrap();
    let started = stopped.start_processing().unwrap();
    (instance, started)
}

#[test]
fn f64_products_take_f64_buffers_and_convert_f32_buffers() {
    let entry = PluginEntry::load_from_clack::<SinglePluginEntry<Export>>(c"wide.clap").unwrap();
    let (mut instance, mut started) = started(&entry);
    let mut input_ports = AudioPorts::with_capacity(2, 1);
    let mut output_ports = AudioPorts::with_capacity(2, 1);

    // f64 host buffers are used directly; 0.1 + 8 keeps f64 precision.
    let mut wide_in = [[0.1_f64, 1.0e-300, -2.0]; 2];
    let mut wide_out = [[f64::NAN; BLOCK]; 2];
    let inputs = input_ports.with_input_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f64_input_only(
            wide_in.iter_mut().map(InputChannel::variable),
        ),
    }]);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f64_output_only(wide_out.iter_mut().map(|c| &mut c[..])),
    }]);
    started
        .process(
            &inputs,
            &mut outputs,
            &InputEvents::empty(),
            &mut OutputEvents::void(),
            None,
            None,
        )
        .unwrap();
    assert_eq!(wide_out, [[0.1 + 8.0, 1.0e-300 + 8.0, 6.0]; 2]);

    // f32 host buffers widen exactly and narrow to the nearest f32.
    let mut narrow_in = [[0.1_f32, -1.5, 3.0e-3]; 2];
    let mut narrow_out = [[f32::NAN; BLOCK]; 2];
    let inputs = input_ports.with_input_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_input_only(
            narrow_in.iter_mut().map(InputChannel::variable),
        ),
    }]);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(narrow_out.iter_mut().map(|c| &mut c[..])),
    }]);
    started
        .process(
            &inputs,
            &mut outputs,
            &InputEvents::empty(),
            &mut OutputEvents::void(),
            None,
            None,
        )
        .unwrap();
    let expected = [0.1_f32, -1.5, 3.0e-3].map(|x| (f64::from(x) + 8.0) as f32);
    assert_eq!(narrow_out, [expected; 2]);

    let stopped = started.stop_processing();
    instance.deactivate(stopped);
}
