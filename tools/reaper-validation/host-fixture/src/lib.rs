//! RAVET Host Fixture: a generic-export test product for DAW evidence that the
//! example plug-ins cannot give. Every output channel reports one fact, so a
//! single render shows routing, precision and saved state:
//!
//! | Output | Content |
//! | --- | --- |
//! | main 1 | main input 1 × the Gain parameter |
//! | main 2 | precision marker: [`F64_MARKER`] from the f64 processor, [`F32_MARKER`] from the f32 one |
//! | stem 1 | sidechain input 1 |
//! | stem 2 | the latched value (product extra state), as a constant |
//!
//! The product declares a stereo main bus, a stereo sidechain input
//! ("Sidechain") and a stereo output bus ("Stem"), MIDI input with SysEx, and
//! [`Precision::Both`]. Built with the environment variable
//! `RAVET_HOST_FIXTURE_F64` set, it is instead "RAVET Host Fixture F64", an
//! f64-only product with its own plug-in ID.
//!
//! The latched value is per-instance product state, saved as the envelope's
//! extra data and changed only by the SysEx message `F0 7D 52 56 vv F7`
//! (non-commercial manufacturer ID `7D`, then "RV"), which sets it to
//! `vv / 127`. A restored session therefore shows saved extra state in the
//! stem's second channel even when no SysEx is played.
//!
//! The f64 marker 0.1 is not exactly representable in f32, so a 64-bit float
//! render tells whether an f64 result reached the host in f64 buffers
//! (exactly 0.1) or was narrowed to f32 at the format boundary
//! (`0.1f32`); the f32 marker 0.2 comes from the f32 processor.
use ravet_foundation::{
    AudioLayout, EventData, ParameterId, PrepareError, ProcessBlock, ProcessConfig, ProcessStatus,
    Processor, Sample, SysExForm, UmpSysExChunk,
};
use ravet_plugin::{
    AuxiliaryBus, Category, Instance, InstanceState, NotePorts, Parameter, PluginExport, Precision,
    Product, StateFormat, state::StateError,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Gain applied to main input 1 (0 to 1, default 1).
pub const GAIN: ParameterId = ParameterId(1);
/// Written to main output 2 by the f64 processor.
pub const F64_MARKER: f64 = 0.1;
/// Written to main output 2 by the f32 processor.
pub const F32_MARKER: f32 = 0.2;
/// SysEx payload prefix (without `F0`/`F7`) that latches the next byte.
pub const LATCH_PREFIX: [u8; 3] = [0x7d, 0x52, 0x56];

const F64_ONLY: bool = option_env!("RAVET_HOST_FIXTURE_F64").is_some();

/// The latched value of one instance, as `f64` bits.
#[derive(Default)]
pub struct Latch(AtomicU64);

impl Latch {
    /// The current latched value.
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Acquire))
    }
    fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Ordering::Release);
    }
}

impl InstanceState for Latch {
    fn save_extra(&self) -> Result<Vec<u8>, StateError> {
        Ok(self.get().to_le_bytes().to_vec())
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), StateError> {
        if extra.is_empty() {
            self.set(0.0);
            return Ok(());
        }
        let bytes = <[u8; 8]>::try_from(extra).map_err(|_| StateError::Rejected)?;
        let value = f64::from_le_bytes(bytes);
        if !(0.0..=1.0).contains(&value) {
            return Err(StateError::Rejected);
        }
        self.set(value);
        Ok(())
    }
}

/// One instance: its latch, shared with every processor it creates.
pub struct FixtureInstance(Arc<Latch>);

impl InstanceState for FixtureInstance {
    fn save_extra(&self) -> Result<Vec<u8>, StateError> {
        self.0.save_extra()
    }
    fn load_extra(&self, extra: &[u8]) -> Result<(), StateError> {
        self.0.load_extra(extra)
    }
}

impl Instance<Fixture> for FixtureInstance {
    fn processor(&self) -> Fixture {
        Fixture {
            config: None,
            gain: 1.0,
            latch: Arc::clone(&self.0),
        }
    }
}

/// The processor. It allocates nothing after preparation.
pub struct Fixture {
    config: Option<ProcessConfig>,
    gain: f64,
    latch: Arc<Latch>,
}

/// The latched value a SysEx packet sets, if it is the fixture's message.
pub fn latch_value(data: &EventData) -> Option<f64> {
    let EventData::Ump(packet) = data else {
        return None;
    };
    let chunk = UmpSysExChunk::from_packet(*packet).ok()?;
    match (chunk.form(), chunk.payload()) {
        (SysExForm::Complete, [a, b, c, value]) if [*a, *b, *c] == LATCH_PREFIX => {
            Some(f64::from(*value) / 127.0)
        }
        _ => None,
    }
}

trait Precise: Sample {
    const MARKER: Self;
    fn from_f64(value: f64) -> Self;
    fn to_f64(self) -> f64;
}
impl Precise for f32 {
    const MARKER: Self = F32_MARKER;
    fn from_f64(value: f64) -> Self {
        value as f32
    }
    fn to_f64(self) -> f64 {
        f64::from(self)
    }
}
impl Precise for f64 {
    const MARKER: Self = F64_MARKER;
    fn from_f64(value: f64) -> Self {
        value
    }
    fn to_f64(self) -> f64 {
        self
    }
}

impl Fixture {
    fn run<S: Precise>(&mut self, block: &mut ProcessBlock<'_, '_, '_, S>) -> ProcessStatus {
        let Some(config) = self.config else {
            block.clear_outputs();
            return ProcessStatus::Continue;
        };
        if let Err(error) = config.validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        // Events apply at the start of the block: the checks read steady values.
        for event in block.events {
            match event.data {
                EventData::ParameterValue { id: GAIN, value } => self.gain = f64::from(value),
                ref data => {
                    if let Some(value) = latch_value(data) {
                        self.latch.set(value);
                    }
                }
            }
        }
        let frames = block.audio.frames();
        for frame in 0..frames {
            let input = block
                .audio
                .input(0)
                .map_or(0.0, |samples| samples[frame].to_f64());
            if let Some(output) = block.audio.output_mut(0) {
                output[frame] = S::from_f64(input * self.gain);
            }
            if let Some(output) = block.audio.output_mut(1) {
                output[frame] = S::MARKER;
            }
        }
        let latched = S::from_f64(self.latch.get());
        if let Some(auxiliary) = block.auxiliary.as_deref_mut()
            && let [sidechain, stem, ..] = auxiliary
        {
            for frame in 0..frames {
                let input = sidechain
                    .input(0)
                    .map_or(S::default(), |samples| samples[frame]);
                if let Some(output) = stem.output_mut(0) {
                    output[frame] = input;
                }
                if let Some(output) = stem.output_mut(1) {
                    output[frame] = latched;
                }
            }
        }
        ProcessStatus::Continue
    }
}

impl Processor<f32> for Fixture {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        self.run(block)
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}

impl Processor<f64> for Fixture {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f64>) -> ProcessStatus {
        self.run(block)
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}

const BUSES: &[AuxiliaryBus] = &[
    AuxiliaryBus::sidechain("Sidechain", 2),
    AuxiliaryBus::output("Stem", 2),
];
const PARAMETERS: &[Parameter] =
    &[Parameter::linear("gain", "Gain", 0.0, 1.0, 1.0).with_id(GAIN.0)];

/// The exported product.
pub struct HostFixturePlugin;

impl PluginExport for HostFixturePlugin {
    type Processor = Fixture;
    const PRODUCT: Product<'static> = Product::new(
        if F64_ONLY {
            "RAVET Host Fixture F64"
        } else {
            "RAVET Host Fixture"
        },
        "RAVET Tests",
        "0.1.0",
        if F64_ONLY {
            "org.ravet.test.host-fixture-f64"
        } else {
            "org.ravet.test.host-fixture"
        },
        Category::Effect,
        StateFormat {
            tag: *b"RVTHFX01",
            version: 1,
        },
    )
    .with_layouts(&[AudioLayout::STEREO])
    .with_auxiliary_buses(BUSES)
    .with_notes(NotePorts {
        input: true,
        output: false,
    })
    .with_sysex(true)
    .with_parameters(PARAMETERS)
    .with_precision(if F64_ONLY {
        Precision::F64
    } else {
        Precision::Both
    });
    fn create() -> Fixture {
        FixtureInstance(Arc::default()).processor()
    }
    fn create_instance() -> Arc<dyn Instance<Fixture>> {
        Arc::new(FixtureInstance(Arc::default()))
    }
}

ravet_plugin::export_plugin!(HostFixturePlugin);

#[cfg(test)]
mod tests;
