//! Format identities derived deterministically from the plug-in ID.
//!
//! The derivations match the identities RAVET Foundry has generated since
//! 0.0.1, and never change within a major version. Products that must keep
//! identities from an earlier framework override them with [`IdentityOverrides`],
//! which also names where that framework saved state in formats whose
//! adapters look the state up by key, so sessions saved by it still load.
use crate::product::{Category, Product, ProductError};
use ravet_foundation::AudioLayout;
use sha2::{Digest, Sha256};

/// Identities a product keeps from elsewhere. Unset fields are derived.
///
/// Construct it with `..IdentityOverrides::NONE` so fields added later keep
/// their defaults.
///
/// The `legacy_*` fields name where an earlier version of the product, built
/// with another framework, saved its state in AUv2, AAX and LV2, whose
/// adapters look state up by key. When a session has no RAVET state under
/// RAVET's own key but has state under the legacy key, the adapter passes
/// those bytes to the state loader, which hands them to
/// [`PluginExport::import_state`](crate::PluginExport::import_state). State is
/// always saved under RAVET's key. CLAP, VST3 and the standalone runner store
/// one unnamed state stream, so they need no legacy key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IdentityOverrides<'a> {
    pub clap_id: Option<&'a str>,
    /// VST3 processor and controller class IDs, as four 32-bit words each.
    pub vst3_classes: Option<([u32; 4], [u32; 4])>,
    pub au_subtype: Option<[u8; 4]>,
    pub au_manufacturer: Option<[u8; 4]>,
    pub aax_manufacturer: Option<u32>,
    pub aax_product: Option<u32>,
    /// AAX plug-in type IDs (`AAX_eProperty_PlugInID_Native`), one per
    /// supported layout in layout order. Distinct and nonzero.
    pub aax_types: Option<&'a [u32]>,
    pub lv2_uri: Option<&'a str>,
    /// AUv2 `ClassInfo` dictionary key holding earlier state as data.
    pub legacy_au_state_key: Option<&'a str>,
    /// AAX chunk ID holding earlier state.
    pub legacy_aax_state_chunk: Option<u32>,
    /// LV2 state property URI holding earlier state as an `atom:Chunk`.
    pub legacy_lv2_state_key: Option<&'a str>,
}
impl IdentityOverrides<'_> {
    /// No overrides; every identity is derived.
    pub const NONE: Self = Self {
        clap_id: None,
        vst3_classes: None,
        au_subtype: None,
        au_manufacturer: None,
        aax_manufacturer: None,
        aax_product: None,
        aax_types: None,
        lv2_uri: None,
        legacy_au_state_key: None,
        legacy_aax_state_chunk: None,
        legacy_lv2_state_key: None,
    };
}

/// Resolved identities for every format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identities {
    pub clap_id: String,
    pub vst3_processor: [u32; 4],
    pub vst3_controller: [u32; 4],
    /// `aufx`, `aumu` or `aumf`, from the product category.
    pub au_type: [u8; 4],
    pub au_subtype: [u8; 4],
    pub au_manufacturer: [u8; 4],
    pub aax_manufacturer: u32,
    pub aax_product: u32,
    /// One AAX plug-in type ID per supported layout, in layout order.
    pub aax_types: Vec<(AudioLayout, u32)>,
    pub lv2_uri: String,
    /// Where an earlier version saved state; see [`IdentityOverrides`].
    pub legacy_au_state_key: Option<String>,
    pub legacy_aax_state_chunk: Option<u32>,
    pub legacy_lv2_state_key: Option<String>,
}

/// The `ClassInfo` keys RAVET's AUv2 adapter reads or writes itself.
const AU_RESERVED_KEYS: [&str; 7] = [
    "version",
    "type",
    "subtype",
    "manufacturer",
    "data",
    "name",
    "RAVET",
];
/// RAVET's own AAX state chunk ID (`RvSt`).
const AAX_STATE_CHUNK: u32 = u32::from_be_bytes(*b"RvSt");
/// RAVET's own LV2 state property.
const LV2_STATE_KEY: &str = "urn:ravet:lv2:state";

fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}
fn class_id(plugin_id: &str, role: &str) -> [u32; 4] {
    let hash = digest(&format!("{plugin_id}/{role}"));
    // Eight 4-byte words; the first four (i < 4) are used.
    let (words, _) = hash.as_chunks::<4>();
    core::array::from_fn(|i| u32::from_be_bytes(words[i]))
}
fn four_letters(text: &str) -> [u8; 4] {
    let hash = digest(text);
    core::array::from_fn(|i| b'A' + hash[i] % 26)
}
fn word(text: &str) -> u32 {
    let [a, b, c, d, ..] = digest(text);
    u32::from_be_bytes([a, b, c, d])
}
fn layout_key(layout: AudioLayout) -> String {
    match (layout.input_channels(), layout.output_channels()) {
        (1, 1) => "MONO".into(),
        (2, 2) => "STEREO".into(),
        (inputs, outputs) => format!("{inputs}x{outputs}"),
    }
}
fn valid_uri(uri: &str) -> bool {
    uri.contains(':')
        && uri.len() <= 1024
        && !uri
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "<>\"{}|\\^`".contains(c))
}
fn valid_code(code: [u8; 4]) -> bool {
    code.iter().all(|c| c.is_ascii_graphic() || *c == b' ') && code[0] != b' '
}

impl Identities {
    pub(crate) fn resolve(product: &Product<'_>) -> Result<Self, ProductError> {
        let id = product.plugin_id();
        let overrides = product.identity_overrides();
        let clap_id = overrides.clap_id.unwrap_or(id);
        if clap_id.is_empty() || clap_id.len() > 255 || clap_id.chars().any(char::is_control) {
            return Err(ProductError::InvalidIdentity("clap_id"));
        }
        let lv2_uri = overrides
            .lv2_uri
            .map(str::to_owned)
            .unwrap_or_else(|| format!("urn:{id}"));
        if !valid_uri(&lv2_uri) {
            return Err(ProductError::InvalidIdentity("lv2_uri"));
        }
        let (vst3_processor, vst3_controller) = overrides
            .vst3_classes
            .unwrap_or_else(|| (class_id(id, "processor"), class_id(id, "controller")));
        if vst3_processor == vst3_controller {
            return Err(ProductError::InvalidIdentity("vst3_classes"));
        }
        let au_subtype = overrides.au_subtype.unwrap_or_else(|| four_letters(id));
        let au_manufacturer = overrides
            .au_manufacturer
            .unwrap_or_else(|| four_letters(product.vendor()));
        for (field, code) in [
            ("au_subtype", au_subtype),
            ("au_manufacturer", au_manufacturer),
        ] {
            if !valid_code(code) {
                return Err(ProductError::InvalidIdentity(field));
            }
        }
        let aax_types: Vec<_> = match overrides.aax_types {
            Some(types) if types.len() != product.layouts().len() => {
                return Err(ProductError::InvalidIdentity("aax_types"));
            }
            Some(types) => product
                .layouts()
                .iter()
                .copied()
                .zip(types.iter().copied())
                .collect(),
            None => product
                .layouts()
                .iter()
                .map(|layout| (*layout, word(&format!("{id}/{}", layout_key(*layout)))))
                .collect(),
        };
        for (index, (_, type_id)) in aax_types.iter().enumerate() {
            if *type_id == 0 || aax_types[..index].iter().any(|(_, other)| other == type_id) {
                return Err(ProductError::InvalidIdentity("aax_types"));
            }
        }
        if let Some(key) = overrides.legacy_au_state_key
            && (key.is_empty()
                || key.len() > 255
                || key.chars().any(char::is_control)
                || AU_RESERVED_KEYS.contains(&key))
        {
            return Err(ProductError::InvalidIdentity("legacy_au_state_key"));
        }
        if overrides
            .legacy_aax_state_chunk
            .is_some_and(|chunk| chunk == 0 || chunk == AAX_STATE_CHUNK)
        {
            return Err(ProductError::InvalidIdentity("legacy_aax_state_chunk"));
        }
        if let Some(key) = overrides.legacy_lv2_state_key
            && (!valid_uri(key) || key == LV2_STATE_KEY)
        {
            return Err(ProductError::InvalidIdentity("legacy_lv2_state_key"));
        }
        Ok(Self {
            clap_id: clap_id.into(),
            vst3_processor,
            vst3_controller,
            au_type: *match product.category() {
                Category::Effect => b"aufx",
                Category::Instrument => b"aumu",
                Category::MidiEffect => b"aumf",
            },
            au_subtype,
            au_manufacturer,
            aax_manufacturer: overrides
                .aax_manufacturer
                .unwrap_or_else(|| word(&format!("{id}/MANUFACTURER"))),
            aax_product: overrides
                .aax_product
                .unwrap_or_else(|| word(&format!("{id}/PRODUCT"))),
            aax_types,
            lv2_uri,
            legacy_au_state_key: overrides.legacy_au_state_key.map(str::to_owned),
            legacy_aax_state_chunk: overrides.legacy_aax_state_chunk,
            legacy_lv2_state_key: overrides.legacy_lv2_state_key.map(str::to_owned),
        })
    }
}
