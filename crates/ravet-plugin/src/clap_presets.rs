//! Factory presets in the CLAP export: the entry with a preset-discovery
//! factory, and the plug-in's preset-load extension.
//!
//! The factory has one provider, whose ID is the plug-in's CLAP ID, with one
//! location, the plug-in itself ([`Location::Plugin`]), flagged as factory
//! content. Each preset's load key is its name. The category, then the tags,
//! become the preset's features. Everything here is safe code over clack.
//!
//! The provider ID equals the plug-in ID because REAPER 7.82 creates only a
//! provider whose ID is the ID of the plug-in being instantiated; it lists
//! nothing from a provider with any other ID. CLAP asks provider IDs only to
//! be unique, and they are a separate namespace from plug-in IDs.
use crate::clap::{ClapKernel, ClapMain, ClapPlugin, SampleOf};
use crate::export::{PluginExport, load_instance};
use crate::policy::Wrapped;
use crate::{Kernel, ResolvedProduct};
use clack_extensions::preset_discovery::{
    HostPresetLoad, PluginPresetLoadImpl,
    prelude::{
        Flags, IndexerInfo, Location, LocationInfo, MetadataReceiver, PresetDiscoveryFactoryImpl,
        PresetDiscoveryFactoryWrapper, ProviderDescriptor, ProviderImpl, ProviderInstance,
    },
};
use clack_plugin::{
    entry::{Entry, EntryFactories, EntryLoadError, SinglePluginEntry},
    prelude::*,
    utils::UniversalPluginId,
};
use ravet_foundation::Processor;
use std::ffi::{CStr, CString};
use std::marker::PhantomData;

/// The CLAP entry of export `P` with kernel `K`: the plug-in factory and, for
/// products with factory presets, the preset-discovery factory.
/// [`crate::export_plugin!`] exports it; in-process hosts and tests load it
/// with `PluginEntry::load_from_clack`.
pub struct ClapEntry<P: PluginExport, K: ClapKernel<P::Processor> = Kernel<0>>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    plugins: SinglePluginEntry<ClapPlugin<P, K>>,
    presets: Option<PresetDiscoveryFactoryWrapper<PresetFactory>>,
    _export: PhantomData<fn() -> (P, K)>,
}

impl<P: PluginExport, K: ClapKernel<P::Processor>> Entry for ClapEntry<P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    fn new(bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        Ok(Self {
            plugins: SinglePluginEntry::new(bundle_path)?,
            presets: P::PRODUCT
                .resolve()
                .ok()
                .and_then(|product| PresetFactory::new(&product))
                .map(PresetDiscoveryFactoryWrapper::new),
            _export: PhantomData,
        })
    }
    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        self.plugins.declare_factories(builder);
        if let Some(presets) = &self.presets {
            builder.register_factory(presets);
        }
    }
}

/// Discovery metadata of one preset.
struct PresetRecord {
    name: CString,
    features: Vec<CString>,
}

/// The preset-discovery factory of one product.
pub(crate) struct PresetFactory {
    descriptor: ProviderDescriptor,
    clap_id: CString,
    presets: Vec<PresetRecord>,
}

impl PresetFactory {
    /// `None` for a product without presets (no factory is offered).
    fn new(product: &ResolvedProduct<'_>) -> Option<Self> {
        let presets = product.product().presets();
        if presets.is_empty() {
            return None;
        }
        let clap_id = &product.identities().clap_id;
        // REAPER matches the provider to the plug-in by this ID (module docs).
        let descriptor = ProviderDescriptor::new(
            clap_id,
            &format!("{} factory presets", product.product().name()),
        )
        .with_vendor(product.product().vendor());
        let presets = presets
            .iter()
            .map(|preset| {
                let mut features = Vec::new();
                for feature in std::iter::once(preset.category).chain(preset.tags.iter().copied()) {
                    if !feature.is_empty()
                        && !features
                            .iter()
                            .any(|f: &CString| f.to_bytes() == feature.as_bytes())
                    {
                        features.push(CString::new(feature).ok()?);
                    }
                }
                Some(PresetRecord {
                    name: CString::new(preset.name).ok()?,
                    features,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            descriptor,
            clap_id: CString::new(clap_id.as_str()).ok()?,
            presets,
        })
    }
}

impl PresetDiscoveryFactoryImpl for PresetFactory {
    fn provider_count(&self) -> u32 {
        1
    }
    fn provider_descriptor(&self, index: u32) -> Option<&ProviderDescriptor> {
        (index == 0).then_some(&self.descriptor)
    }
    fn create_provider<'a>(
        &'a self,
        host_info: IndexerInfo<'a>,
        provider_id: &CStr,
    ) -> Option<ProviderInstance<'a>> {
        if Some(provider_id) != self.descriptor.id() {
            return None;
        }
        Some(ProviderInstance::new(
            host_info,
            &self.descriptor,
            move |mut indexer| {
                indexer.declare_location(LocationInfo {
                    name: c"Factory presets",
                    flags: Flags::IS_FACTORY_CONTENT,
                    location: Location::Plugin,
                })?;
                Ok(PresetProvider { factory: self })
            },
        ))
    }
}

struct PresetProvider<'a> {
    factory: &'a PresetFactory,
}

impl<'a> ProviderImpl<'a> for PresetProvider<'a> {
    fn get_metadata(
        &mut self,
        location: Location,
        receiver: &mut MetadataReceiver,
    ) -> Result<(), PluginError> {
        if location != Location::Plugin {
            return Err(PluginError::Message("RAVET presets live in the plug-in"));
        }
        for preset in &self.factory.presets {
            let receiver = receiver.begin_preset(Some(&preset.name), Some(&preset.name))?;
            receiver
                .add_plugin_id(UniversalPluginId::clap(&self.factory.clap_id))
                .set_flags(Flags::IS_FACTORY_CONTENT);
            for feature in &preset.features {
                receiver.add_feature(feature);
            }
        }
        Ok(())
    }
}

impl PluginPresetLoadImpl for ClapMain<'_> {
    fn load_from_location(
        &self,
        location: Location,
        load_key: Option<&CStr>,
    ) -> Result<(), PluginError> {
        let result = self.load_preset(location, load_key);
        if let Some(host) = self.host_handle().get_extension::<HostPresetLoad>() {
            match result {
                Ok(()) => host.loaded(self.host_handle(), location, load_key),
                Err(message) => {
                    host.on_error(self.host_handle(), location, load_key, 0, Some(message))
                }
            }
        }
        result.map_err(|_| PluginError::Message("RAVET preset was not loaded"))
    }
}

impl ClapMain<'_> {
    fn load_preset(
        &self,
        location: Location,
        load_key: Option<&CStr>,
    ) -> Result<(), &'static CStr> {
        if location != Location::Plugin {
            return Err(c"RAVET presets live in the plug-in");
        }
        let shared = self.shared();
        let product = shared.product();
        let bytes = load_key
            .and_then(|key| key.to_str().ok())
            .and_then(|name| product.preset_index(name))
            .and_then(|index| product.preset_state(index))
            .ok_or(c"unknown RAVET preset")?;
        load_instance(
            product,
            shared.parameters(),
            shared.instance_state(),
            shared.hooks(),
            &bytes,
        )
        .map_err(|_| c"RAVET preset was rejected")?;
        self.state_replaced();
        Ok(())
    }
}
