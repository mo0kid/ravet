//! Host selection among several declared main layouts through CLAP's
//! audio-ports-config extension, hosted in process.
#![cfg(feature = "clap")]
use clack_extensions::audio_ports::{AudioPortInfoBuffer, PluginAudioPorts};
use clack_extensions::audio_ports_config::{
    AudioPortsConfigBuffer, PluginAudioPortsConfig, PluginAudioPortsConfigInfo,
};
use clack_host::prelude::*;
use ravet_foundation::{
    AudioLayout, PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor,
};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, PluginExport, Product,
    StateFormat, clap::ClapPlugin,
};

/// Writes the prepared output channel count to every output sample.
#[derive(Default)]
struct Counter {
    config: Option<ProcessConfig>,
}
impl Processor<f32> for Counter {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let channels = block.audio.output_channels();
        for channel in 0..channels {
            block
                .audio
                .output_mut(channel)
                .unwrap()
                .fill(channels as f32);
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}

struct LayoutsPlugin;
impl PluginExport for LayoutsPlugin {
    type Processor = Counter;
    const PRODUCT: Product<'static> = Product::new(
        "Layouts Test",
        "RAVET",
        "1.0.0",
        "org.ravet.layouts-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTLAY01",
            version: 1,
        },
    )
    .with_layouts(&[AudioLayout::STEREO, AudioLayout::MONO]);
    fn create() -> Counter {
        Counter::default()
    }
}

fn main_channels(instance: &mut PluginInstance<ravet_clap_smoke::SmokeHost>) -> (u32, u32) {
    let handle = instance.plugin_handle();
    let ports = handle.get_extension::<PluginAudioPorts>().unwrap();
    let mut buffer = AudioPortInfoBuffer::new();
    let input = ports
        .get(&handle, 0, true, &mut buffer)
        .unwrap()
        .channel_count;
    let output = ports
        .get(&handle, 0, false, &mut buffer)
        .unwrap()
        .channel_count;
    (input, output)
}

#[test]
fn hosts_select_a_declared_layout_before_activation() {
    let entry = PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<LayoutsPlugin>>>(
        c"layouts.clap",
    )
    .unwrap();
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.layouts-test").unwrap();
    assert_eq!(main_channels(&mut instance), (2, 2));
    let handle = instance.plugin_handle();
    let configs = handle.get_extension::<PluginAudioPortsConfig>().unwrap();
    let info = handle
        .get_extension::<PluginAudioPortsConfigInfo>()
        .unwrap();
    assert_eq!(configs.count(&handle), 2);
    let mut buffer = AudioPortsConfigBuffer::new();
    let mono = configs.get(&handle, 1, &mut buffer).unwrap();
    assert_eq!((mono.id.get(), mono.name), (1, &b"Mono"[..]));
    assert_eq!((mono.input_port_count, mono.output_port_count), (1, 1));
    assert_eq!(mono.main_output.unwrap().channel_count, 1);
    assert_eq!(
        configs.get(&handle, 0, &mut buffer).unwrap().name,
        b"Stereo"
    );
    assert!(configs.get(&handle, 2, &mut buffer).is_none());
    assert_eq!(info.current_config(&handle).map(|id| id.get()), Some(0));
    let mut port = AudioPortInfoBuffer::new();
    assert_eq!(
        info.get(&handle, ClapId::new(1), 0, false, &mut port)
            .unwrap()
            .channel_count,
        1
    );
    assert!(configs.select(&handle, ClapId::new(5)).is_err());
    configs.select(&handle, ClapId::new(1)).unwrap();
    assert_eq!(info.current_config(&handle).map(|id| id.get()), Some(1));
    assert_eq!(main_channels(&mut instance), (1, 1));

    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: 48000.0,
                min_frames_count: 1,
                max_frames_count: 4,
            },
        )
        .unwrap();
    // No layout change while active.
    let handle = instance.plugin_handle();
    assert!(configs.select(&handle, ClapId::new(0)).is_err());
    let mut started = stopped.start_processing().unwrap();
    let mut input = [[0.5f32; 4]];
    let mut output = [[9.0f32; 4]];
    let mut input_ports = AudioPorts::with_capacity(1, 1);
    let mut output_ports = AudioPorts::with_capacity(1, 1);
    let inputs = input_ports.with_input_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_input_only(input.iter_mut().map(InputChannel::variable)),
    }]);
    let mut outputs = output_ports.with_output_buffers([AudioPortBuffer {
        latency: 0,
        channels: AudioPortBufferType::f32_output_only(output.iter_mut().map(|c| &mut c[..])),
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
    // The processor was prepared with the mono layout.
    assert_eq!(output, [[1.0; 4]]);
    let stopped = started.stop_processing();
    instance.deactivate(stopped);
    let handle = instance.plugin_handle();
    configs.select(&handle, ClapId::new(0)).unwrap();
    assert_eq!(main_channels(&mut instance), (2, 2));
}

/// Single-layout products do not offer the extension.
#[test]
fn single_layout_products_offer_no_configurations() {
    struct One;
    impl PluginExport for One {
        type Processor = Counter;
        const PRODUCT: Product<'static> = Product::new(
            "One Layout Test",
            "RAVET",
            "1.0.0",
            "org.ravet.one-layout-test",
            Category::Effect,
            StateFormat {
                tag: *b"RVTONE01",
                version: 1,
            },
        );
        fn create() -> Counter {
            Counter::default()
        }
    }
    let entry =
        PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<One>>>(c"one.clap").unwrap();
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.one-layout-test").unwrap();
    let handle = instance.plugin_handle();
    assert!(handle.get_extension::<PluginAudioPortsConfig>().is_none());
}
