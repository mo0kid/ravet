//! Test product for the AUv3 precision contracts: an f64-only effect that
//! computes `(x + 1) - 1`. With f32 arithmetic a tiny input such as 1e-9 is
//! lost against 1 and the output is 0; in f64 it survives and narrows back to
//! roughly 1e-9 in the host's f32 buffer. Parameter ID 0x6636 ("f6") marks the
//! fixture for `tools/auv3-plugin-validation/contracts.mm`.
use ravet_foundation::{PrepareError, ProcessBlock, ProcessConfig, ProcessStatus, Processor};
use ravet_plugin::{Category, Parameter, PluginExport, Precision, Product, StateFormat};

/// The f64 processor.
#[derive(Default)]
pub struct Offset {
    config: Option<ProcessConfig>,
}

impl Processor<f64> for Offset {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        self.config = Some(config);
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f64>) -> ProcessStatus {
        let Some(config) = self.config else {
            block.clear_outputs();
            return ProcessStatus::Continue;
        };
        if let Err(error) = config.validate_block(block) {
            block.clear_outputs();
            return ProcessStatus::Fault(error);
        }
        for channel in 0..block.audio.output_channels() {
            for frame in 0..block.audio.frames() {
                let input = block
                    .audio
                    .input(channel)
                    .map_or(0.0, |samples| samples[frame]);
                block.audio.output_mut(channel).unwrap()[frame] = (input + 1.0) - 1.0;
            }
        }
        ProcessStatus::Continue
    }
    fn reset(&mut self) {}
    fn deactivate(&mut self) {
        self.config = None;
    }
}

/// The exported product.
pub struct OffsetPlugin;

impl PluginExport for OffsetPlugin {
    type Processor = Offset;
    const PRODUCT: Product<'static> = Product::new(
        "RAVET F64 Fixture",
        "RAVET Tests",
        "0.1.0",
        "org.ravet.test.f64",
        Category::Effect,
        StateFormat {
            tag: *b"RVTF6401",
            version: 1,
        },
    )
    .with_parameters(&[Parameter::linear("marker", "Marker", 0.0, 1.0, 0.0).with_id(0x6636)])
    .with_precision(Precision::F64);
    fn create() -> Offset {
        Offset::default()
    }
}

ravet_plugin::export_plugin!(OffsetPlugin);
