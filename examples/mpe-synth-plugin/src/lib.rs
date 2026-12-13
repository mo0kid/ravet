//! A small MPE sine instrument for the expressive note model ([decision 0302]).
//!
//! The product declares [`NoteModel::Expressive`] with a fifteen-member lower
//! MPE zone, so every generic export hands it notes with identities and
//! per-note expressions, whether the host sends CLAP note expressions, VST3
//! note expressions, MPE over MIDI 1 or MIDI 2.0. It is a reference for host
//! checks, not a musical instrument.
//!
//! [decision 0302]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0302-expressive-note-models.md
pub mod dsp;
use ravet_plugin::{
    Category, MpeZones, NoteModel, NotePorts, Parameter, PluginExport, Product, StateFormat,
};

/// Generic export of [`dsp::MpeSynth`]. No editor or audio input.
pub struct MpeSynthPlugin;
impl PluginExport for MpeSynthPlugin {
    type Processor = dsp::MpeSynth;
    const PRODUCT: Product<'static> = Product::new(
        "RAVET MPE Synth",
        "RAVET",
        "0.2.0",
        "org.ravet.mpe-synth",
        Category::Instrument,
        StateFormat {
            tag: *b"RVTMPE01",
            version: 1,
        },
    )
    .with_notes(NotePorts {
        input: true,
        output: false,
    })
    .with_note_model(NoteModel::Expressive)
    .with_mpe(MpeZones::LOWER)
    .with_parameters(&[Parameter::linear("level", "Level", 0.0, 1.0, 0.5).with_id(dsp::LEVEL.0)]);
    fn create() -> Self::Processor {
        dsp::MpeSynth::default()
    }
}
ravet_plugin::export_plugin!(MpeSynthPlugin);
// The Android standalone application's native library (Android targets only).
ravet_plugin::export_android!(MpeSynthPlugin);
