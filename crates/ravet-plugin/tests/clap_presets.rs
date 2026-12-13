//! Factory presets through the CLAP export, in process: the preset-discovery
//! factory lists them, and the preset-load extension restores them and tells
//! the host.
#![cfg(feature = "clap")]
use clack_extensions::{
    params::PluginParams,
    preset_discovery::{HostPresetLoad, HostPresetLoadImpl, prelude::*},
};
use clack_host::prelude::*;
use clack_host::utils::{Timestamp, UniversalPluginId};
use ravet_foundation::{PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor};
use ravet_plugin::{
    Category, Instance, InstanceState, Parameter, PluginExport, Preset, Product, StateFormat,
    clap::ClapEntry, state,
};
use std::{
    cell::RefCell,
    ffi::{CStr, CString},
    sync::{Arc, Mutex},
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

/// Keeps the extra state it was given.
#[derive(Default)]
struct Extra(Mutex<Vec<u8>>);
impl InstanceState for Extra {
    fn save_extra(&self) -> Result<Vec<u8>, state::StateError> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), state::StateError> {
        *self.0.lock().unwrap() = extra.to_vec();
        Ok(())
    }
}
impl Instance<Silence> for Extra {
    fn processor(&self) -> Silence {
        Silence
    }
}

const PARAMETERS: &[Parameter] = &[
    Parameter::linear("gain", "Gain", 0.0, 2.0, 1.0).with_id(1),
    Parameter::stepped("mode", "Mode", 0.0, 3.0, 3, 0.0).with_id(2),
];
const PRESETS: &[Preset] = &[
    Preset::values("Quiet", &[("gain", 0.25)])
        .with_category("Utility")
        .with_tags(&["soft", "Utility", "trim"])
        .with_extra(b"quiet"),
    Preset::values("Mode Three", &[("mode", 3.0)]),
];

struct PresetPlugin;
impl PluginExport for PresetPlugin {
    type Processor = Silence;
    const PRODUCT: Product<'static> = Product::new(
        "Preset Test",
        "RAVET",
        "1.0.0",
        "org.ravet.preset-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTPRS01",
            version: 1,
        },
    )
    .with_parameters(PARAMETERS)
    .with_presets(PRESETS);
    fn create() -> Silence {
        Silence
    }
    fn create_instance() -> Arc<dyn Instance<Silence>> {
        Arc::new(Extra::default())
    }
}

struct PlainPlugin;
impl PluginExport for PlainPlugin {
    type Processor = Silence;
    const PRODUCT: Product<'static> = Product::new(
        "Plain Test",
        "RAVET",
        "1.0.0",
        "org.ravet.plain-test",
        Category::Effect,
        StateFormat {
            tag: *b"RVTPLN01",
            version: 1,
        },
    );
    fn create() -> Silence {
        Silence
    }
}

// ---- A host that records preset-load notifications ----

struct PresetHost;
impl HostHandlers for PresetHost {
    type Shared<'a> = Shared;
    type MainThread<'a> = Main;
    type AudioProcessor<'a> = ();
    fn declare_extensions(builder: &mut HostExtensions<Self>, _: &Shared) {
        builder.register::<HostPresetLoad>();
    }
}
struct Shared;
impl SharedHandler<'_> for Shared {
    fn request_restart(&self) {}
    fn request_process(&self) {}
    fn request_callback(&self) {}
}
#[derive(Default)]
struct Main {
    events: RefCell<Vec<String>>,
}
impl MainThreadHandler<'_> for Main {}
impl HostPresetLoadImpl for Main {
    fn on_error(&self, location: Location, key: Option<&CStr>, _: i32, message: Option<&CStr>) {
        self.events.borrow_mut().push(format!(
            "error {location:?} {key:?} {}",
            message.map_or("", |m| m.to_str().unwrap())
        ));
    }
    fn loaded(&self, location: Location, key: Option<&CStr>) {
        self.events
            .borrow_mut()
            .push(format!("loaded {location:?} {key:?}"));
    }
}

fn host_info() -> HostInfo {
    HostInfo::new("RAVET preset test", "RAVET", "", "1.0.0").unwrap()
}

// ---- The indexer side ----

#[derive(Default)]
struct Indexer {
    locations: Vec<(CString, Flags, bool)>,
}
impl IndexerImpl for Indexer {
    fn declare_filetype(&mut self, _: FileType) -> Result<(), HostError> {
        Err(HostError::Message("unexpected file type"))
    }
    fn declare_location(&mut self, location: LocationInfo) -> Result<(), HostError> {
        self.locations.push((
            location.name.to_owned(),
            location.flags,
            location.location == Location::Plugin,
        ));
        Ok(())
    }
    fn declare_soundpack(&mut self, _: Soundpack) -> Result<(), HostError> {
        Err(HostError::Message("unexpected sound pack"))
    }
}

#[derive(Debug, Default, PartialEq)]
struct Found {
    name: String,
    key: String,
    plugins: Vec<String>,
    flags: Option<Flags>,
    features: Vec<String>,
}
#[derive(Default)]
struct Receiver {
    presets: Vec<Found>,
    errors: usize,
}
impl MetadataReceiverImpl for Receiver {
    fn on_error(&mut self, _: i32, _: Option<&CStr>) {
        self.errors += 1;
    }
    fn begin_preset(&mut self, name: Option<&CStr>, key: Option<&CStr>) -> Result<(), HostError> {
        self.presets.push(Found {
            name: name.unwrap().to_str().unwrap().into(),
            key: key.unwrap().to_str().unwrap().into(),
            ..Found::default()
        });
        Ok(())
    }
    fn add_plugin_id(&mut self, id: UniversalPluginId) {
        let current = self.presets.last_mut().unwrap();
        current.plugins.push(format!(
            "{}:{}",
            id.abi.to_str().unwrap(),
            id.id.to_str().unwrap()
        ));
    }
    fn set_soundpack_id(&mut self, _: &CStr) {}
    fn set_flags(&mut self, flags: Flags) {
        self.presets.last_mut().unwrap().flags = Some(flags);
    }
    fn add_creator(&mut self, _: &CStr) {}
    fn set_description(&mut self, _: &CStr) {}
    fn set_timestamps(&mut self, _: Option<Timestamp>, _: Option<Timestamp>) {}
    fn add_feature(&mut self, feature: &CStr) {
        let current = self.presets.last_mut().unwrap();
        current.features.push(feature.to_str().unwrap().into());
    }
    fn add_extra_info(&mut self, _: &CStr, _: &CStr) {}
}

fn entry() -> PluginEntry {
    PluginEntry::load_from_clack::<ClapEntry<PresetPlugin>>(c"presets.clap").unwrap()
}

#[test]
fn discovery_lists_every_factory_preset_in_the_plugin() {
    let entry = entry();
    let factory = entry.get_factory::<PresetDiscoveryFactory>().unwrap();
    let descriptors: Vec<_> = factory.provider_descriptors().collect();
    assert_eq!(descriptors.len(), 1);
    let id = descriptors[0].id().unwrap().to_owned();
    // The plug-in's own ID: REAPER creates only a provider with that ID.
    assert_eq!(id.to_str().unwrap(), "org.ravet.preset-test");
    assert_eq!(
        descriptors[0].name().unwrap().to_str().unwrap(),
        "Preset Test factory presets"
    );
    assert_eq!(descriptors[0].vendor().unwrap().to_str().unwrap(), "RAVET");
    assert!(Provider::instantiate(Indexer::default(), &entry, c"other", &host_info()).is_err());

    let mut provider =
        Provider::instantiate(Indexer::default(), &entry, &id, &host_info()).unwrap();
    assert_eq!(
        provider.indexer().locations,
        [(
            c"Factory presets".to_owned(),
            Flags::IS_FACTORY_CONTENT,
            true
        )]
    );
    let mut receiver = Receiver::default();
    provider.get_metadata(Location::Plugin, &mut receiver);
    assert_eq!(receiver.errors, 0);
    let plugin = vec!["clap:org.ravet.preset-test".to_owned()];
    assert_eq!(
        receiver.presets,
        [
            Found {
                name: "Quiet".into(),
                key: "Quiet".into(),
                plugins: plugin.clone(),
                flags: Some(Flags::IS_FACTORY_CONTENT),
                // The category first; a tag repeating it is listed once.
                features: vec!["Utility".into(), "soft".into(), "trim".into()],
            },
            Found {
                name: "Mode Three".into(),
                key: "Mode Three".into(),
                plugins: plugin,
                flags: Some(Flags::IS_FACTORY_CONTENT),
                features: vec![],
            },
        ]
    );
    // File locations are not RAVET's.
    let mut files = Receiver::default();
    provider.get_metadata(Location::File { path: c"/tmp/x" }, &mut files);
    assert_eq!((files.presets.len(), files.errors), (0, 1));
}

#[test]
fn preset_load_restores_the_whole_state_and_tells_the_host() {
    let entry = entry();
    let mut instance = PluginInstance::<PresetHost>::new(
        |_| Shared,
        |_| Main::default(),
        &entry,
        c"org.ravet.preset-test",
        &host_info(),
    )
    .unwrap();
    let handle = instance.plugin_handle();
    let load = handle.get_extension::<PluginPresetLoad>().unwrap();
    let params = handle.get_extension::<PluginParams>().unwrap();
    load.load_from_location(&handle, Location::Plugin, Some(c"Quiet"))
        .unwrap();
    assert_eq!(params.get_value(&handle, ClapId::new(1)), Some(0.25));
    assert_eq!(params.get_value(&handle, ClapId::new(2)), Some(0.0));
    let mut bytes = Vec::new();
    handle
        .get_extension::<clack_extensions::state::PluginState>()
        .unwrap()
        .save(&handle, &mut bytes)
        .unwrap();
    let product = PresetPlugin::PRODUCT.resolve().unwrap();
    let saved = state::restore(&product, &bytes, &state::NoHooks).unwrap();
    assert_eq!(saved.extra, b"quiet");

    // A preset replaces everything: unlisted values return to defaults and
    // the extra state becomes the preset's (empty).
    load.load_from_location(&handle, Location::Plugin, Some(c"Mode Three"))
        .unwrap();
    assert_eq!(params.get_value(&handle, ClapId::new(1)), Some(1.0));
    assert_eq!(params.get_value(&handle, ClapId::new(2)), Some(3.0));

    // Unknown keys and file locations fail and change nothing.
    assert!(
        load.load_from_location(&handle, Location::Plugin, Some(c"Missing"))
            .is_err()
    );
    assert!(
        load.load_from_location(&handle, Location::File { path: c"/tmp/x" }, None)
            .is_err()
    );
    assert_eq!(params.get_value(&handle, ClapId::new(2)), Some(3.0));
    let events = instance.access_handler(|main: &Main| main.events.borrow().clone());
    assert_eq!(
        events,
        [
            "loaded Plugin Some(\"Quiet\")",
            "loaded Plugin Some(\"Mode Three\")",
            "error Plugin Some(\"Missing\") unknown RAVET preset",
            "error File { path: \"/tmp/x\" } None RAVET presets live in the plug-in",
        ]
    );
}

#[test]
fn products_without_presets_offer_neither_factory_nor_extension() {
    let entry = PluginEntry::load_from_clack::<ClapEntry<PlainPlugin>>(c"plain.clap").unwrap();
    assert!(entry.get_factory::<PresetDiscoveryFactory>().is_none());
    assert!(entry.get_plugin_factory().is_some());
    let mut instance = ravet_clap_smoke::instance(&entry, c"org.ravet.plain-test").unwrap();
    let handle = instance.plugin_handle();
    assert!(handle.get_extension::<PluginPresetLoad>().is_none());
}
