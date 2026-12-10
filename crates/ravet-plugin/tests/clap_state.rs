//! Instance state through the CLAP export: extra state is saved and restored,
//! and every activation's processor belongs to the same instance.
#![cfg(feature = "clap")]
use clack_extensions::state::PluginState;
use clack_host::prelude::*;
use ravet_foundation::{PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor};
use ravet_plugin::{
    __private::clack_plugin::entry::SinglePluginEntry, Category, Instance, InstanceState,
    PluginExport, Product, StateFormat, clap::ClapPlugin, state,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Counts the processors created for its instance.
#[derive(Default)]
struct Counter(AtomicU64);
impl InstanceState for Counter {
    fn save_extra(&self) -> Result<Vec<u8>, state::StateError> {
        Ok(self.0.load(Ordering::Acquire).to_le_bytes().to_vec())
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), state::StateError> {
        let bytes = <[u8; 8]>::try_from(extra).map_err(|_| state::StateError::Rejected)?;
        self.0.store(u64::from_le_bytes(bytes), Ordering::Release);
        Ok(())
    }
}
struct Shared(Arc<Counter>);
impl InstanceState for Shared {
    fn save_extra(&self) -> Result<Vec<u8>, state::StateError> {
        self.0.save_extra()
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), state::StateError> {
        self.0.load_extra(extra)
    }
}
impl Instance<Silence> for Shared {
    fn processor(&self) -> Silence {
        self.0.0.fetch_add(1, Ordering::AcqRel);
        Silence
    }
}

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

struct StatefulPlugin;
impl PluginExport for StatefulPlugin {
    type Processor = Silence;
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
    );
    fn create() -> Silence {
        Silence
    }
    fn create_instance() -> Arc<dyn Instance<Silence>> {
        Arc::new(Shared(Arc::default()))
    }
}

fn activate_and_stop(instance: &mut PluginInstance<ravet_clap_smoke::SmokeHost>) {
    let stopped = instance
        .activate(
            |_, _| (),
            PluginAudioConfiguration {
                sample_rate: 48000.0,
                min_frames_count: 1,
                max_frames_count: 64,
            },
        )
        .unwrap();
    instance.deactivate(stopped);
}

fn saved_extra(instance: &mut PluginInstance<ravet_clap_smoke::SmokeHost>) -> Vec<u8> {
    let handle = instance.plugin_handle();
    let mut bytes = Vec::new();
    handle
        .get_extension::<PluginState>()
        .unwrap()
        .save(&handle, &mut bytes)
        .unwrap();
    let product = StatefulPlugin::PRODUCT.resolve().unwrap();
    state::restore(&product, &bytes, &state::NoHooks)
        .unwrap()
        .extra
}

#[test]
fn extra_state_and_processors_belong_to_the_instance() {
    let entry = PluginEntry::load_from_clack::<SinglePluginEntry<ClapPlugin<StatefulPlugin>>>(
        c"stateful.clap",
    )
    .unwrap();
    let mut source = ravet_clap_smoke::instance(&entry, c"org.ravet.stateful-test").unwrap();
    activate_and_stop(&mut source);
    activate_and_stop(&mut source);
    assert_eq!(saved_extra(&mut source), 2u64.to_le_bytes());

    let handle = source.plugin_handle();
    let mut bytes = Vec::new();
    let state = handle.get_extension::<PluginState>().unwrap();
    state.save(&handle, &mut bytes).unwrap();

    let mut target = ravet_clap_smoke::instance(&entry, c"org.ravet.stateful-test").unwrap();
    load(&mut target, &bytes).unwrap();
    assert_eq!(saved_extra(&mut target), 2u64.to_le_bytes());
    activate_and_stop(&mut target);
    assert_eq!(saved_extra(&mut target), 3u64.to_le_bytes());

    // Rejected extra state is an error and leaves the instance unchanged.
    let product = StatefulPlugin::PRODUCT.resolve().unwrap();
    let short = state::encode(&product, &[], &[1, 2, 3]).unwrap();
    assert!(load(&mut target, &short).is_err());
    assert_eq!(saved_extra(&mut target), 3u64.to_le_bytes());
}

fn load(
    instance: &mut PluginInstance<ravet_clap_smoke::SmokeHost>,
    bytes: &[u8],
) -> Result<(), ()> {
    let handle = instance.plugin_handle();
    let state = handle.get_extension::<PluginState>().unwrap();
    state.load(&handle, &mut &bytes[..]).map_err(|_| ())
}
