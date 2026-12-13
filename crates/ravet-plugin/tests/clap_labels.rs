//! Value names, display ranges and editor size limits through the CLAP
//! export, in process (decision 0313).
#![cfg(feature = "clap")]
use clack_extensions::params::{ParamInfoBuffer, ParamInfoFlags, PluginParams};
use clack_host::prelude::*;
use ravet_foundation::{PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor};
use ravet_plugin::{
    Category, Editor, Parameter, PluginExport, Product, StateFormat, clap::ClapEntry,
};

struct Silence;
impl Processor<f32> for Silence {
    fn prepare(&mut self, _: ProcessConfig) -> Result<(), PrepareError> {
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        block.clear_outputs();
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {}
}

const DRIVE: u32 = 1;
const WAVEFORM: u32 = 2;
const SYNC: u32 = 3;
const MODE: u32 = 4;

struct LabelPlugin;
impl PluginExport for LabelPlugin {
    type Processor = Silence;
    const PRODUCT: Product<'static> = Product::new(
        "Label Test",
        "RAVET",
        "1.0.0",
        "org.ravet.label-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTLBL03",
            version: 1,
        },
    )
    .with_parameters(&[
        Parameter::linear("drive", "Drive", 0.0, 1.0, 0.5)
            .with_id(DRIVE)
            .with_display_range(0.0, 10.0),
        Parameter::toggle("waveform", "Waveform", false)
            .with_id(WAVEFORM)
            .with_value_names(&["Saw", "Square"]),
        Parameter::stepped("sync", "Sync", 0.0, 2.0, 2, 0.0)
            .with_id(SYNC)
            .with_value_names(&["Internal", "Host", "MIDI clock"]),
        Parameter::stepped("mode", "Mode", 0.0, 2.0, 2, 0.0).with_id(MODE),
    ])
    .with_editor(
        Editor::new("<p>labels</p>", 1227, 589)
            .resizable()
            .with_minimum_size(818, 393)
            .keeping_aspect_ratio(),
    );
    fn create() -> Silence {
        Silence
    }
}

struct Host;
impl HostHandlers for Host {
    type Shared<'a> = Shared;
    type MainThread<'a> = ();
    type AudioProcessor<'a> = ();
}
struct Shared;
impl SharedHandler<'_> for Shared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}

fn instance(entry: &PluginEntry) -> PluginInstance<Host> {
    PluginInstance::<Host>::new(
        |_| Shared,
        |_| (),
        entry,
        c"org.ravet.label-test",
        &HostInfo::new("RAVET label test", "RAVET", "", "1.0.0").unwrap(),
    )
    .unwrap()
}

#[test]
fn hosts_see_value_names_and_display_values() {
    let entry = PluginEntry::load_from_clack::<ClapEntry<LabelPlugin>>(c"labels.clap").unwrap();
    let mut instance = instance(&entry);
    let handle = instance.plugin_handle();
    let params = handle.get_extension::<PluginParams>().unwrap();
    let mut text = [0_u8; 64];
    let mut show = |id: u32, value: f64| {
        String::from_utf8(
            params
                .value_to_text(&handle, ClapId::new(id), value, &mut text)
                .unwrap()
                .to_vec(),
        )
        .unwrap()
    };
    assert_eq!(show(DRIVE, 0.5), "5.00");
    assert_eq!(show(WAVEFORM, 0.0), "Saw");
    assert_eq!(show(WAVEFORM, 1.0), "Square");
    assert_eq!(show(SYNC, 0.0), "Internal");
    assert_eq!(show(SYNC, 1.0), "Host");
    assert_eq!(show(SYNC, 2.0), "MIDI clock");
    assert_eq!(show(MODE, 2.0), "2");
    let parse =
        |id: u32, text: &std::ffi::CStr| params.text_to_value(&handle, ClapId::new(id), text);
    assert_eq!(parse(DRIVE, c"7"), Some(f64::from(0.7_f32)));
    assert_eq!(parse(WAVEFORM, c"square"), Some(1.0));
    assert_eq!(parse(SYNC, c"MIDI clock"), Some(2.0));
    assert_eq!(parse(SYNC, c"Sideways"), None);

    let flags = |index: u32| {
        let mut buffer = ParamInfoBuffer::new();
        params.get_info(&handle, index, &mut buffer).unwrap().flags
    };
    assert!(!flags(0).contains(ParamInfoFlags::IS_STEPPED));
    for named in [1, 2] {
        assert!(flags(named).contains(ParamInfoFlags::IS_STEPPED | ParamInfoFlags::IS_ENUM));
    }
    assert!(flags(3).contains(ParamInfoFlags::IS_STEPPED));
    assert!(!flags(3).contains(ParamInfoFlags::IS_ENUM));
}

#[cfg(feature = "editor")]
#[test]
fn hosts_get_size_limits_and_the_aspect_ratio() {
    use clack_extensions::gui::{AspectRatioStrategy, GuiSize, PluginGui};
    let entry = PluginEntry::load_from_clack::<ClapEntry<LabelPlugin>>(c"labels.clap").unwrap();
    let mut instance = instance(&entry);
    let handle = instance.plugin_handle();
    let gui = handle.get_extension::<PluginGui>().unwrap();
    assert!(gui.can_resize(&handle));
    let hints = gui.get_resize_hints(&handle).unwrap();
    assert!(hints.can_resize_horizontally && hints.can_resize_vertically);
    assert_eq!(
        hints.strategy,
        AspectRatioStrategy::Preserve {
            width: 1227,
            height: 589
        }
    );
    let adjust = |width, height| {
        let size = gui.adjust_size(&handle, GuiSize { width, height }).unwrap();
        (size.width, size.height)
    };
    assert_eq!(adjust(100, 100), (818, 393), "grows to the minimum");
    assert_eq!(
        adjust(2000, 2000),
        (2000, 960),
        "fits inside, keeping the ratio"
    );
    assert_eq!(adjust(2000, 600), (1250, 600));
    assert_eq!(adjust(99_999, 99_999), (4908, 2356), "four times at most");
    assert_eq!(adjust(1227, 589), (1227, 589));
}
