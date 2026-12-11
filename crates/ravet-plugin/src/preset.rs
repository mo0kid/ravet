//! Factory presets declared by a product ([decision 0307]).
//!
//! A [`Preset`] is a named state the product ships with: either parameter
//! values by key (with optional extra data for the product instance) or a
//! complete [state envelope](crate::state). Every preset becomes one state
//! envelope ([`ResolvedProduct::preset_state`]), and every format loads a
//! preset exactly as it loads saved state, through the product's migrate and
//! import hooks and its [`InstanceState::load_extra`](crate::InstanceState::load_extra).
//! So a preset replaces the whole state: parameters it does not list take their
//! defaults, and the product's extra state becomes the preset's extra data
//! (empty unless given).
//!
//! How the exports offer presets:
//!
//! | Format | Discovery | Loading |
//! |---|---|---|
//! | CLAP | `clap.preset-discovery-factory/2`: one provider, one location in the plug-in itself (factory content); load key = preset name; category and tags become preset features | `clap.preset-load` from that location and key; the host is told with `loaded` |
//! | Native table | `RavetPluginEntryV1::presets`: names, categories, tags and each envelope | the adapter's `load_state` with the envelope |
//!
//! The adapters built on the table document their own mappings (see the
//! plug-in export guide).
//!
//! [decision 0307]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0307-factory-presets.md
//! [`ResolvedProduct::preset_state`]: crate::ResolvedProduct::preset_state
use crate::product::{ResolvedProduct, StateFormat};
use crate::state::{self, StateError};

/// Most factory presets per product.
pub const MAXIMUM_PRESETS: usize = 1024;
/// Most bytes in a preset name or category.
pub const MAXIMUM_PRESET_NAME_BYTES: usize = 128;
/// Most tags per preset.
pub const MAXIMUM_PRESET_TAGS: usize = 16;
/// Most bytes in a preset tag.
pub const MAXIMUM_PRESET_TAG_BYTES: usize = 64;

/// What a factory preset restores.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PresetData<'a> {
    /// Physical parameter values by parameter key. Parameters not listed take
    /// their defaults; read-only parameters cannot be listed. `extra` is the
    /// product instance's extra data, empty by default.
    Values {
        values: &'a [(&'a str, f32)],
        extra: &'a [u8],
    },
    /// A complete state envelope for this product, for example one saved from
    /// the product and embedded with `include_bytes!`. It may be from an earlier
    /// product state version; loading migrates it like saved state.
    State(&'a [u8]),
}

/// A named factory preset; see the [module documentation](self).
///
/// ```
/// use ravet_plugin::Preset;
///
/// const PRESETS: &[Preset] = &[
///     Preset::values("Unity", &[("gain_db", 0.0)]),
///     Preset::values("Quiet", &[("gain_db", -24.0)])
///         .with_category("Utility")
///         .with_tags(&["soft", "trim"]),
/// ];
/// # assert_eq!(PRESETS[1].category, "Utility");
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset<'a> {
    /// Shown by hosts: nonblank, at most [`MAXIMUM_PRESET_NAME_BYTES`], no
    /// control characters, unique among the product's presets. CLAP hosts store
    /// it as the preset's load key, so renaming a preset breaks references
    /// hosts saved to it.
    pub name: &'a str,
    /// An optional category such as `"Bass"`; `""` for none. At most
    /// [`MAXIMUM_PRESET_NAME_BYTES`], no control characters.
    pub category: &'a str,
    /// Optional tags (at most [`MAXIMUM_PRESET_TAGS`], each nonblank, at most
    /// [`MAXIMUM_PRESET_TAG_BYTES`], no control characters or commas).
    pub tags: &'a [&'a str],
    pub data: PresetData<'a>,
}

impl<'a> Preset<'a> {
    /// A preset of parameter values by key; others take their defaults.
    pub const fn values(name: &'a str, values: &'a [(&'a str, f32)]) -> Self {
        Self {
            name,
            category: "",
            tags: &[],
            data: PresetData::Values { values, extra: &[] },
        }
    }
    /// A preset from a complete state envelope.
    pub const fn state(name: &'a str, envelope: &'a [u8]) -> Self {
        Self {
            name,
            category: "",
            tags: &[],
            data: PresetData::State(envelope),
        }
    }
    pub const fn with_category(mut self, category: &'a str) -> Self {
        self.category = category;
        self
    }
    pub const fn with_tags(mut self, tags: &'a [&'a str]) -> Self {
        self.tags = tags;
        self
    }
    /// The product instance's extra data for a [`PresetData::Values`] preset.
    /// A [`PresetData::State`] preset already carries its own and is returned
    /// unchanged.
    pub const fn with_extra(mut self, extra: &'a [u8]) -> Self {
        if let PresetData::Values { values, .. } = self.data {
            self.data = PresetData::Values { values, extra };
        }
        self
    }
}

fn valid_text(text: &str, limit: usize) -> bool {
    text.len() <= limit && !text.chars().any(char::is_control)
}

/// Whether `presets` are valid for a product with these parameters and state
/// format; the index of the first invalid preset otherwise.
pub(crate) fn validate(
    presets: &[Preset<'_>],
    parameters: &[crate::Parameter<'_>],
    format: StateFormat,
) -> Result<(), usize> {
    if presets.len() > MAXIMUM_PRESETS {
        return Err(MAXIMUM_PRESETS);
    }
    for (index, preset) in presets.iter().enumerate() {
        let tags_valid = preset.tags.len() <= MAXIMUM_PRESET_TAGS
            && preset.tags.iter().all(|tag| {
                !tag.trim().is_empty()
                    && valid_text(tag, MAXIMUM_PRESET_TAG_BYTES)
                    && !tag.contains(',')
            });
        let data_valid = match preset.data {
            PresetData::Values { values, extra } => {
                extra.len() <= state::MAXIMUM_EXTRA_BYTES
                    && values.iter().enumerate().all(|(position, (key, value))| {
                        !values[..position].iter().any(|(other, _)| other == key)
                            && parameters.iter().any(|parameter| {
                                parameter.key() == *key
                                    && !parameter.is_read_only()
                                    && parameter.range().canonicalize(*value) == Some(*value)
                            })
                    })
            }
            PresetData::State(envelope) => state::read(format, envelope).is_ok(),
        };
        if preset.name.trim().is_empty()
            || !valid_text(preset.name, MAXIMUM_PRESET_NAME_BYTES)
            || !valid_text(preset.category, MAXIMUM_PRESET_NAME_BYTES)
            || presets[..index]
                .iter()
                .any(|other| other.name == preset.name)
            || !tags_valid
            || !data_valid
        {
            return Err(index);
        }
    }
    Ok(())
}

/// The state envelope of `preset` for `product`. Allocates.
pub(crate) fn encode(
    product: &ResolvedProduct<'_>,
    preset: &Preset<'_>,
) -> Result<Vec<u8>, StateError> {
    match preset.data {
        PresetData::State(envelope) => Ok(envelope.to_vec()),
        PresetData::Values { values, extra } => {
            let mut physical = product.defaults();
            for (key, value) in values {
                let index = product
                    .parameter_index_by_key(key)
                    .ok_or(StateError::Malformed)?;
                physical[index] = *value;
            }
            state::encode(product, &physical, extra)
        }
    }
}
