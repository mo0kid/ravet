//! A generic standalone runner: any [`PluginExport`] product as a desktop
//! application ([decision 0303]).
//!
//! [`run`] opens a [`StandaloneWindow`] named after the product, shows the
//! product's web editor (or a generated parameter page when it has none) with
//! the standard Audio/MIDI settings popup, and answers the popup itself:
//!
//! - **Device inventory.** [`IoInventory::scan`] lists audio outputs, inputs and
//!   MIDI inputs in the popup's schema; applications that build their own
//!   window can use it too.
//! - **Audio.** Start opens the selected output (and input, as a clocked
//!   duplex stream) with `ravet-device`, and runs the product's processor in
//!   the device callback, wrapped exactly as the plug-in exports wrap it
//!   (automation and bypass policies, note model, denormal guard). The
//!   product's main channels map, in order, onto the selected device channels.
//! - **Parameters.** Editor edits write the shared [`ParameterCache`]; the
//!   engine delivers changed values at the start of the next block, without
//!   locks or allocation in the callback. Each processor receives every
//!   current value in a zero-frame block at preparation and is then reset, as
//!   in the plug-in exports, so edits made while no audio ran are in place
//!   before its first audio block.
//! - **MIDI.** Selected inputs are read in the callback and each message is
//!   placed at the sample offset its arrival time maps to ([`MidiBlockClock`]),
//!   one block late, instead of at block start. Products whose note model is
//!   `Expressive` or `Midi2` get MIDI 2.0 protocol UMP input where the
//!   platform has a UMP backend ([`open_ump_input`]: CoreMIDI on macOS, the
//!   ALSA sequencer on Linux 6.5 or later, Windows MIDI Services on Windows
//!   11 25H2 or later) and MIDI 1 otherwise; `Midi1` products always get
//!   MIDI 1. Either way the events go through the product's note model
//!   conversion, as in the plug-in exports. On Windows the port lists come
//!   from Windows MIDI Services when it is usable and from WinMM otherwise
//!   ([decision 0315]).
//! - **SysEx.** For products declaring [`Product::with_sysex`], SysEx from
//!   MIDI inputs arrives as SysEx7 packets ([decision 0304]), and the
//!   product's SysEx7 output is reassembled and sent to the selected MIDI
//!   outputs as whole messages of up to 1,024 bytes.
//! - **Precision.** [`run_standalone!`](crate::run_standalone) and
//!   [`run_kernel`] process at the product's declared precision: f64 products
//!   process in f64 behind the f32 device buffers, converting while copying
//!   ([`DeviceSample`]). [`run`] processes in f32.
//! - **Engine ownership.** The product instance (parameters and extra state)
//!   belongs to the runner and outlives streams: every Start creates and
//!   prepares a fresh processor from the instance for the new device rate, and
//!   Stop or a device change drops it, so stream rebuilds never share a
//!   processor between threads or need a lock.
//! - **Editing while stopped.** Before the first Start and whenever audio is
//!   stopped, the runner keeps an idle processor from the instance on the main
//!   thread and runs it with a zero-frame block after every window pump
//!   ([`Engine::process_idle`]): parameter edits reach it, and products that
//!   act on editor messages in their processor (a panel queue drained at block
//!   start, say) apply them and publish feedback without audio, time passing
//!   or MIDI. Only one processor of the instance exists at a time: the idle
//!   one is dropped before Start creates the stream's and recreated after
//!   Stop. On quit, a last idle block runs before the state is saved
//!   ([decision 0314]).
//! - **State.** The instance's state is loaded at launch and saved when the
//!   window closes, in the per-user application-data directory
//!   ([`RunnerOptions::state_path`]).
//! - **No device.** With [`RunnerOptions::internal_clock`], the popup also lists
//!   an "Internal clock" output ([`clock::CLOCK_OUTPUT_ID`]): Start then runs the
//!   engine on a [`clock::ClockStream`] at the chosen rate and block size and
//!   discards the audio, so MIDI in and out, meters and editor feedback work
//!   without an audio device ([decision 0310]). Applications without a window
//!   can drive an [`Engine`] with a [`clock::ClockStream`] themselves.
//! - **Window size.** Products whose editor is not resizable get a fixed-size
//!   window ([`RunnerOptions::fixed_size`]) through the window's content
//!   constraints, on macOS, Windows and Linux. A resizable editor's window
//!   keeps to the editor's minimum and maximum size (within the window's own
//!   320 x 240 to 4096 x 4096) and, with
//!   [`Editor::keep_aspect_ratio`](crate::Editor::keep_aspect_ratio), to its
//!   aspect ratio ([decision 0313]).
//!
//! - **Android.** With the `android` feature (instead of `standalone`), the
//!   same [`Engine`] runs in an Android application: `standalone::android`
//!   and [`export_android!`](crate::export_android) ([decision 0316]).
//!
//! Limits: auxiliary buses are not routed; generated MIDI is sent without its
//! offsets; MIDI outputs carry MIDI 1 messages (a `Midi2` product's output is
//! translated), sent as MIDI 1.0 protocol UMP to Windows MIDI Services
//! endpoints ([decision 0315]). The internal clock and fixed-size windows are
//! described in [decision 0310].
//!
//! [decision 0303]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0303-standalone-runner.md
//! [decision 0313]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0313-value-labels-and-editor-size.md
//! [decision 0304]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0304-sysex-in-plugin-exports.md
//! [decision 0309]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0309-standalone-midi2-sysex-precision.md
//! [decision 0310]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0310-standalone-headless.md
//! [decision 0314]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0314-standalone-editing-while-stopped.md
//! [decision 0315]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0315-windows-midi-services.md
//! [decision 0316]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0316-android-standalone-runner.md
//! [`Product::with_sysex`]: crate::Product::with_sysex
mod midi;

/// The MIDI device crate the runner uses, for listing ports and for fixtures.
pub use ravet_midi_device as midi_device;

pub use midi::{
    MAXIMUM_OUTPUT_SYSEX_BYTES, SysEx7Packets, SysExBytes, UMP_CAPACITY, UmpRoute, route_ump,
    sysex7_packets, wants_ump,
};
#[cfg(feature = "standalone")]
pub use midi::{UmpConnection, open_ump_input};

use crate::{
    Kernel, NoteModel, PluginExport, ResolvedProduct,
    editor_bridge::EditorTarget,
    export::{Edit, EditQueue, EditorSession, FnHooks, Instance, ParameterCache},
    notes::NoteOutput,
    policy::{Wrapped, wrap},
};
use ravet_device::cpal::{self, traits::DeviceTrait};
#[cfg(feature = "standalone")]
use ravet_device::{
    ClockedDuplexOpenError, ClockedDuplexOptions, ClockedDuplexStream, OpenError, OutputStream,
};
use ravet_foundation::{
    AudioBuffer, Event, EventData, MidiMessage, OutputEvents, ParameterId, PrepareError,
    ProcessBlock, ProcessConfig, ProcessError, ProcessStatus, Processor, Sample, Transport,
};
#[cfg(feature = "standalone")]
use ravet_midi_device::MidiInputStream;
use ravet_midi_device::{MidiBlockClock, MidiReceiver, PreparedMidiInput, UmpReceiver};
#[cfg(feature = "standalone")]
use ravet_webview::{Callbacks, StandaloneOptions, StandaloneWindow};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[cfg(feature = "android")]
pub mod android;
pub mod clock;
mod live_midi;
#[cfg(feature = "standalone")]
use clock::ClockStream;
use clock::{CLOCK_BUFFERS, CLOCK_DEFAULT_BUFFER, CLOCK_OUTPUT_ID, CLOCK_RATES, ClockConfig};

type Error = Box<dyn std::error::Error>;

/// Events per block delivered to the product, as in the plug-in exports.
pub const MAXIMUM_EVENTS: usize = 1024;
/// Largest device block the runner prepares for.
pub const MAXIMUM_FRAMES: usize = 4096;
/// MIDI inputs selectable at once.
pub const MAXIMUM_MIDI_INPUTS: usize = 16;
/// Packets each MIDI input holds between callbacks.
#[cfg(feature = "standalone")]
const MIDI_CAPACITY: usize = 256;
/// Largest block the idle engine is prepared for; it only runs zero-frame
/// blocks.
#[cfg(feature = "standalone")]
const IDLE_FRAMES: usize = 512;

// ---- Device inventory ----------------------------------------------------

/// One audio device in the popup's schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSummary {
    pub id: String,
    pub name: String,
    /// Channels of the device's default configuration, at most 64.
    pub channels: u16,
    /// Supported f32 sample rates among the common ones and the nominal rate.
    pub rates: Vec<u32>,
    pub default_rate: u32,
    /// The device's current rate (`ravet_device::device_nominal_sample_rate`).
    pub nominal_rate: u32,
    /// Supported fixed buffer sizes among 32..=4096 (powers of two).
    pub buffers: Vec<u32>,
}

impl DeviceSummary {
    /// Summarize a device from its supported ranges and default configuration.
    pub fn from_ranges(
        id: String,
        name: String,
        ranges: &[cpal::SupportedStreamConfigRange],
        default_channels: u16,
        default_rate: u32,
        nominal_rate: u32,
    ) -> Self {
        let ranges: Vec<_> = ranges
            .iter()
            .filter(|range| {
                range.sample_format() == cpal::SampleFormat::F32
                    && range.channels() == default_channels
            })
            .collect();
        let mut rates = vec![
            8000,
            11025,
            16000,
            22050,
            32000,
            44100,
            48000,
            88200,
            96000,
            176400,
            192000,
            nominal_rate,
        ];
        rates.sort_unstable();
        rates.dedup();
        rates.retain(|rate| {
            (8000..=192000).contains(rate)
                && ranges
                    .iter()
                    .any(|r| r.min_sample_rate() <= *rate && *rate <= r.max_sample_rate())
        });
        let buffers = [32u32, 64, 128, 256, 512, 1024, 2048, 4096]
            .into_iter()
            .filter(|frames| {
                ranges.iter().any(|r| match r.buffer_size() {
                    cpal::SupportedBufferSize::Range { min, max } => min <= frames && frames <= max,
                    cpal::SupportedBufferSize::Unknown => true,
                })
            })
            .collect();
        Self {
            id,
            name,
            channels: default_channels.min(64),
            rates,
            default_rate,
            nominal_rate,
            buffers,
        }
    }
    /// The internal clock as a popup output ([`clock::CLOCK_OUTPUT_ID`]):
    /// `channels` (1..=64) for the product's main outputs, the
    /// [`clock::CLOCK_RATES`] and [`clock::CLOCK_BUFFERS`], 48 kHz by default.
    pub fn internal_clock(channels: u16) -> Self {
        Self {
            id: CLOCK_OUTPUT_ID.into(),
            name: "Internal clock (no audio output)".into(),
            channels: channels.clamp(1, 64),
            rates: CLOCK_RATES.to_vec(),
            default_rate: 48000,
            nominal_rate: 48000,
            buffers: CLOCK_BUFFERS.to_vec(),
        }
    }
    fn to_json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "channels": self.channels,
            "rates": self.rates, "default_rate": self.default_rate,
            "nominal_rate": self.nominal_rate, "buffers": self.buffers})
    }
}

/// Audio and MIDI devices for the standard settings popup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IoInventory {
    pub outputs: Vec<DeviceSummary>,
    pub inputs: Vec<DeviceSummary>,
    /// MIDI input ports as (ID, name).
    pub midis: Vec<(String, String)>,
    /// MIDI output ports as (ID, name).
    pub midi_outputs: Vec<(String, String)>,
}

impl IoInventory {
    /// Enumerate the current devices. Devices that cannot be queried are left
    /// out, as `ravet_device` leaves them out of its lists.
    pub fn scan() -> Result<Self, Error> {
        fn summarize(
            id: String,
            name: String,
            ranges: &[cpal::SupportedStreamConfigRange],
            device: Option<cpal::Device>,
            output: bool,
        ) -> Option<DeviceSummary> {
            let device = device?;
            let default = if output {
                device.default_output_config().ok()?
            } else {
                device.default_input_config().ok()?
            };
            let nominal =
                ravet_device::device_nominal_sample_rate(&device).unwrap_or(default.sample_rate());
            Some(DeviceSummary::from_ranges(
                id,
                name,
                ranges,
                default.channels(),
                default.sample_rate(),
                nominal,
            ))
        }
        let outputs = ravet_device::output_devices()?
            .into_iter()
            .filter_map(|d| {
                let device = ravet_device::output_device(Some(&d.id)).ok().flatten();
                summarize(d.id, d.name, &d.configurations, device, true)
            })
            .collect();
        let inputs = ravet_device::input_devices()?
            .into_iter()
            .filter_map(|d| {
                let device = ravet_device::input_device(Some(&d.id)).ok().flatten();
                summarize(d.id, d.name, &d.configurations, device, false)
            })
            .collect();
        let midis = ravet_midi_device::input_ports()
            .map(|ports| ports.into_iter().map(|p| (p.id, p.name)).collect())
            .unwrap_or_default();
        let midi_outputs = ravet_midi_device::output_ports()
            .map(|ports| ports.into_iter().map(|p| (p.id, p.name)).collect())
            .unwrap_or_default();
        Ok(Self {
            outputs,
            inputs,
            midis,
            midi_outputs,
        })
    }
    /// The popup's `io` object. `input` hides the input rows; `midi_in` and
    /// `midi_out` leave out the MIDI input and output lists.
    pub fn to_json(&self, input: bool, midi_in: bool, midi_out: bool, note: &str) -> Value {
        let ports = |ports: &[(String, String)], shown: bool| {
            if shown {
                ports
                    .iter()
                    .map(|(id, name)| json!({"id": id, "name": name}))
                    .collect()
            } else {
                Vec::new()
            }
        };
        json!({
            "audio": true,
            "input": input,
            "midi": midi_in || midi_out,
            "outputs": self.outputs.iter().map(DeviceSummary::to_json).collect::<Vec<_>>(),
            "inputs": self.inputs.iter().map(DeviceSummary::to_json).collect::<Vec<_>>(),
            "midis": ports(&self.midis, midi_in),
            "midi_outputs": ports(&self.midi_outputs, midi_out),
            "note": note,
        })
    }
}

// ---- Start requests ------------------------------------------------------

/// A validated `start` action from the settings popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartRequest {
    pub output: String,
    /// Empty: no input device.
    pub input: String,
    pub sample_rate: u32,
    /// 0: the device default.
    pub buffer_size: u32,
    /// Zero-based first channels of the selected output pairs.
    pub output_pairs: Vec<usize>,
    pub input_pairs: Vec<usize>,
    pub midis: Vec<String>,
    pub midi_outputs: Vec<String>,
}

impl StartRequest {
    /// Parse the popup's `start` action.
    pub fn parse(message: &Value) -> Result<Self, Error> {
        let output = message["output"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or("Choose an audio output")?
            .to_owned();
        let input = message["input"].as_str().unwrap_or("").to_owned();
        let sample_rate = u32::try_from(
            message["sample_rate"]
                .as_u64()
                .ok_or("Choose a sample rate")?,
        )?;
        let buffer_size = u32::try_from(
            message["buffer_size"]
                .as_u64()
                .ok_or("Choose a buffer size")?,
        )?;
        if !(8000..=192000).contains(&sample_rate) || buffer_size as usize > MAXIMUM_FRAMES {
            return Err("Unsupported sample rate or buffer size".into());
        }
        let pairs = |key: &str| -> Result<Vec<usize>, Error> {
            match message[key].as_array() {
                None => Ok(Vec::new()),
                Some(list) if list.len() <= 32 => list
                    .iter()
                    .map(|pair| {
                        pair.as_u64()
                            .filter(|first| *first < 64 && first % 2 == 0)
                            .map(|first| first as usize)
                            .ok_or_else(|| Error::from("Invalid channel pair"))
                    })
                    .collect(),
                Some(_) => Err("Too many channel pairs".into()),
            }
        };
        let midis = midi_port_ids(message, "midis")?;
        let midi_outputs = midi_port_ids(message, "midi_outputs")?;
        Ok(Self {
            output,
            input,
            sample_rate,
            buffer_size,
            output_pairs: pairs("output_pairs")?,
            input_pairs: pairs("input_pairs")?,
            midis,
            midi_outputs,
        })
    }
}

/// The distinct MIDI port IDs under `key` of a `start` or `midi` action.
fn midi_port_ids(message: &Value, key: &str) -> Result<Vec<String>, Error> {
    let mut ids = Vec::new();
    for id in message[key].as_array().map(Vec::as_slice).unwrap_or(&[]) {
        let id = id.as_str().ok_or("Invalid MIDI port ID")?;
        if !ids.iter().any(|known: &String| known == id) {
            ids.push(id.to_owned());
        }
    }
    if ids.len() > MAXIMUM_MIDI_INPUTS {
        return Err("Select at most 16 MIDI ports in each direction".into());
    }
    Ok(ids)
}

/// The internal clock's configuration for a start request, or `None` when the
/// request names a device output. `enabled` is
/// [`RunnerOptions::internal_clock`]; `channels` the clock's channel count
/// ([`DeviceSummary::internal_clock`]). The clock has no audio input, takes
/// one of [`clock::CLOCK_RATES`] and one of [`clock::CLOCK_BUFFERS`] (0 means
/// [`clock::CLOCK_DEFAULT_BUFFER`]), and needs at least one output pair, as a
/// device does.
pub fn clock_request(
    request: &StartRequest,
    enabled: bool,
    channels: usize,
) -> Result<Option<ClockConfig>, Error> {
    if request.output != CLOCK_OUTPUT_ID {
        return Ok(None);
    }
    if !enabled {
        return Err("The internal clock is not enabled for this application".into());
    }
    if !request.input.is_empty() {
        return Err(
            "The internal clock has no audio input; choose an audio output device to use an input"
                .into(),
        );
    }
    if !CLOCK_RATES.contains(&request.sample_rate) {
        return Err("The internal clock runs at 44.1, 48, 88.2 or 96 kHz".into());
    }
    let frames = match request.buffer_size {
        0 => CLOCK_DEFAULT_BUFFER,
        frames if CLOCK_BUFFERS.contains(&frames) => frames,
        _ => {
            return Err(
                "The internal clock needs a power-of-two buffer size from 32 to 4096".into(),
            );
        }
    };
    if selected_channels(&request.output_pairs, channels).is_empty() {
        return Err("Select at least one output channel pair".into());
    }
    ClockConfig::new(request.sample_rate, frames, channels).map(Some)
}

/// Device channels selected by pairs, in order: each pair contributes its
/// first channel and, when the device has it, the second. Duplicates and
/// channels beyond the device are left out.
pub fn selected_channels(pairs: &[usize], device_channels: usize) -> Vec<usize> {
    let mut channels = Vec::new();
    for &first in pairs {
        for channel in [first, first + 1] {
            if channel < device_channels && !channels.contains(&channel) {
                channels.push(channel);
            }
        }
    }
    channels
}

// ---- Processing precision ------------------------------------------------

/// A sample type the engine processes in, converted while copying from and to
/// the f32 device buffers ([decision 0299]).
///
/// [decision 0299]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0299-configurable-export-precision.md
pub trait DeviceSample: Sample + Send + 'static {
    /// From an f32 device sample; f64 widens exactly.
    fn from_device(sample: f32) -> Self;
    /// To an f32 device sample; f64 narrows to the nearest f32 with Rust `as`
    /// semantics (values beyond the f32 range become infinities).
    fn to_device(self) -> f32;
}
impl DeviceSample for f32 {
    fn from_device(sample: f32) -> Self {
        sample
    }
    fn to_device(self) -> f32 {
        self
    }
}
impl DeviceSample for f64 {
    fn from_device(sample: f32) -> Self {
        f64::from(sample)
    }
    fn to_device(self) -> f32 {
        self as f32
    }
}

/// The engine's processing precision for a product's declared [`Precision`]
/// ([`Kernel`]): `Kernel<0>` (`F32`) and `Kernel<2>` (`Both`, following the
/// f32 device buffers) process in f32, `Kernel<1>` (`F64`) in f64 behind the
/// f32 device buffers. Implemented by RAVET; name it with [`kernel_of!`].
///
/// [`Precision`]: crate::Precision
/// [`kernel_of!`]: crate::kernel_of
#[doc(hidden)]
pub trait StandaloneKernel<P>: 'static {
    /// The internal sample type.
    type Sample: DeviceSample;
    fn prepare(processor: &mut Wrapped<P>, config: ProcessConfig) -> Result<(), PrepareError>;
    fn process(
        processor: &mut Wrapped<P>,
        block: &mut ProcessBlock<'_, '_, '_, Self::Sample>,
    ) -> ProcessStatus;
    fn reset(processor: &mut Wrapped<P>);
    fn deactivate(processor: &mut Wrapped<P>);
    fn latency(processor: &Wrapped<P>) -> u32;
}

macro_rules! standalone_kernel {
    ($code:literal, $sample:ty) => {
        impl<P: 'static> StandaloneKernel<P> for Kernel<$code>
        where
            Wrapped<P>: Processor<$sample>,
        {
            type Sample = $sample;
            fn prepare(
                processor: &mut Wrapped<P>,
                config: ProcessConfig,
            ) -> Result<(), PrepareError> {
                Processor::<$sample>::prepare(processor, config)
            }
            fn process(
                processor: &mut Wrapped<P>,
                block: &mut ProcessBlock<'_, '_, '_, $sample>,
            ) -> ProcessStatus {
                processor.process(block)
            }
            fn reset(processor: &mut Wrapped<P>) {
                Processor::<$sample>::reset(processor);
            }
            fn deactivate(processor: &mut Wrapped<P>) {
                Processor::<$sample>::deactivate(processor);
            }
            fn latency(processor: &Wrapped<P>) -> u32 {
                Processor::<$sample>::latency_samples(processor)
            }
        }
    };
}
standalone_kernel!(0, f32);
standalone_kernel!(1, f64);
standalone_kernel!(2, f32);

// ---- The audio engine ----------------------------------------------------

/// Shared by the window (editor, popup) and the audio engine.
pub struct RunnerShared<P: PluginExport> {
    product: ResolvedProduct<'static>,
    /// Shared with the processor's [`crate::ParameterOutput`] layer.
    parameters: Arc<ParameterCache>,
    edits: EditQueue,
    instance: Arc<dyn Instance<P::Processor>>,
}

impl<P: PluginExport> RunnerShared<P> {
    /// The product's shared state with a new instance; fails for an invalid
    /// product description.
    pub fn new() -> Result<Arc<Self>, Error> {
        let product = P::PRODUCT.resolve()?;
        let parameters = Arc::new(ParameterCache::new(&product));
        Ok(Arc::new(Self {
            product,
            parameters,
            edits: EditQueue::new(),
            instance: P::create_instance(),
        }))
    }
    pub fn product(&self) -> &ResolvedProduct<'static> {
        &self.product
    }
    pub fn parameters(&self) -> &ParameterCache {
        &self.parameters
    }
    /// The instance's state envelope (parameters and product extra state).
    pub fn save_state(&self) -> Result<Vec<u8>, Error> {
        let instance: &dyn crate::export::InstanceState = &*self.instance;
        Ok(crate::export::save_instance(
            &self.product,
            &self.parameters,
            instance,
        )?)
    }
    /// Restore a saved envelope (or the product's import format).
    pub fn load_state(&self, bytes: &[u8]) -> Result<(), Error> {
        let instance: &dyn crate::export::InstanceState = &*self.instance;
        crate::export::load_instance(
            &self.product,
            &self.parameters,
            instance,
            &FnHooks::of::<P>(),
            bytes,
        )?;
        Ok(())
    }
    /// Drop edits the editor queued for a host; a standalone runner has none.
    fn discard_edits(&self) {
        while self.edits.peek().is_some() {
            self.edits.pop();
        }
    }
}

impl<P: PluginExport> EditorTarget for Arc<RunnerShared<P>> {
    fn product(&self) -> &ResolvedProduct<'static> {
        &self.product
    }
    fn parameters(&self) -> &ParameterCache {
        &self.parameters
    }
    fn edit_queue(&self) -> &EditQueue {
        &self.edits
    }
    fn editor_session(&self) -> Option<Box<dyn EditorSession>> {
        self.instance.editor_session()
    }
    /// The cache already holds the values and the next block (or idle tick)
    /// delivers them; a standalone runner has no host to send the edits to,
    /// so they are dropped at once and the queue never fills.
    fn queued(&self, _: &[Edit]) {
        self.discard_edits();
    }
}

/// The device processor: the product's wrapped processor with parameter and
/// MIDI delivery, channel routing and precision conversion. Processing
/// allocates nothing and takes no locks.
///
/// `K` is the processing precision ([`StandaloneKernel`]); the default,
/// `Kernel<0>`, processes in f32. Products declaring `Precision::F64` use
/// `kernel_of!(P)`, which processes in f64 behind the f32 device buffers.
pub struct Engine<P: PluginExport, K: StandaloneKernel<P::Processor> = Kernel<0>> {
    shared: Arc<RunnerShared<P>>,
    processor: Wrapped<P::Processor>,
    /// MIDI 1 and MIDI 2.0 (UMP) inputs, which the session may change while
    /// the stream runs.
    midi_inputs: live_midi::EngineInputs,
    /// The product declares SysEx ([`crate::Product::with_sysex`]).
    sysex: bool,
    model: NoteModel,
    /// Generated MIDI on its way to the sender thread.
    midi_out: Option<PreparedMidiInput>,
    /// Reassembly of generated SysEx7 packets for the sender thread.
    sysex_out: SysExBytes,
    generated: Vec<Event>,
    /// Device output channel for each product output channel.
    outputs: Vec<usize>,
    /// Device input channel for each product input channel (repeated when the
    /// selection has fewer channels).
    inputs: Vec<usize>,
    config: Option<ProcessConfig>,
    events: Vec<Event>,
    values: Vec<f32>,
    generation: u64,
    scratch_in: Vec<Vec<K::Sample>>,
    scratch_out: Vec<Vec<K::Sample>>,
    dropped_midi: u64,
}

impl<P: PluginExport> Engine<P>
where
    Wrapped<P::Processor>: Processor<f32>,
{
    /// A new f32 processor from the runner's instance. `outputs`/`inputs` are
    /// the selected device channels ([`selected_channels`]); `midi` the
    /// receivers of the selected MIDI 1 inputs; `midi_out`, when the product
    /// has a note output, the queue its generated MIDI messages are copied to
    /// (short messages and whole SysEx messages, without their offsets).
    /// Fails for products with auxiliary buses. [`Engine::with_kernel`] chooses
    /// another precision; [`Engine::with_ump_inputs`] adds UMP inputs.
    pub fn new(
        shared: Arc<RunnerShared<P>>,
        outputs: Vec<usize>,
        inputs: Vec<usize>,
        midi: Vec<MidiReceiver>,
        midi_out: Option<PreparedMidiInput>,
    ) -> Result<Self, Error> {
        Self::with_kernel(shared, outputs, inputs, midi, midi_out)
    }
}

impl<P: PluginExport, K: StandaloneKernel<P::Processor>> Engine<P, K> {
    /// [`Engine::new`] at precision `K`.
    pub fn with_kernel(
        shared: Arc<RunnerShared<P>>,
        outputs: Vec<usize>,
        inputs: Vec<usize>,
        midi: Vec<MidiReceiver>,
        midi_out: Option<PreparedMidiInput>,
    ) -> Result<Self, Error> {
        let product = shared.product.product();
        if !product.auxiliary_buses().is_empty() {
            return Err("The standalone runner does not route auxiliary buses yet".into());
        }
        let (sysex, model) = (product.sysex(), product.note_model());
        let processor = wrap(
            shared.instance.processor(),
            &shared.product,
            NoteOutput::Midi1,
            shared.parameters.clone(),
        )
        .ok_or("Denormal flushing is unavailable on this platform")?;
        let parameters = shared.parameters.len();
        Ok(Self {
            shared,
            processor,
            midi_inputs: live_midi::EngineInputs::new(midi),
            sysex,
            model,
            midi_out,
            sysex_out: SysExBytes::new(),
            generated: Vec::new(),
            outputs,
            inputs,
            config: None,
            events: Vec::new(),
            values: vec![f32::NAN; parameters],
            generation: u64::MAX,
            scratch_in: Vec::new(),
            scratch_out: Vec::new(),
            dropped_midi: 0,
        })
    }
    /// Also read these MIDI 2.0 protocol UMP inputs ([`midi::open_ump_input`]).
    /// Their packets go through [`midi::route_ump`] and the product's note
    /// model conversion, placed at their arrival offsets like MIDI 1 input.
    pub fn with_ump_inputs(mut self, ump: Vec<UmpReceiver>) -> Self {
        self.midi_inputs.set_ump(ump);
        self
    }
    /// The session's handle for adding and removing inputs while the stream
    /// runs; taken before the engine moves to its stream.
    fn input_control(&mut self) -> live_midi::InputControl {
        self.midi_inputs.control()
    }
    /// MIDI input that could not be delivered: packets that are neither short
    /// messages nor (for products declaring SysEx) SysEx, UMP the product
    /// cannot receive, and messages that did not fit a block.
    pub fn dropped_midi(&self) -> u64 {
        self.dropped_midi
    }
    /// Generated SysEx that could not be sent: malformed packet sequences and
    /// messages longer than [`midi::MAXIMUM_OUTPUT_SYSEX_BYTES`].
    pub fn dropped_sysex_output(&self) -> u64 {
        self.sysex_out.dropped()
    }
    /// A zero-frame block: parameter values changed since the last block
    /// reach the processor, and the product does its block-start work (such
    /// as draining queues its editor session fills, or publishing editor
    /// feedback) without time passing, audio or MIDI. The runner calls it on
    /// the main thread while audio is stopped; it allocates nothing and takes
    /// no locks. Faults like [`Processor::process`] before `prepare`.
    pub fn process_idle(&mut self) -> ProcessStatus {
        let mut outputs: [&mut [f32]; 0] = [];
        match AudioBuffer::separate(&[], &mut outputs, 0) {
            Ok(audio) => self.process(&mut ProcessBlock::new(audio, &[], Transport::default())),
            Err(_) => ProcessStatus::Fault(ProcessError::LayoutMismatch),
        }
    }
    /// Send every cached value to the freshly prepared processor in a
    /// zero-frame block, then reset it, as the plug-in exports do on
    /// activation: edits made while no processor ran (before Start, while
    /// stopped, or between streams) are in place before the first audio
    /// block, so smoothing starts from them and latency reflects them. Later
    /// blocks deliver only changes since. A fault here is left to the first
    /// block to report, as in the CLAP export.
    fn synchronize(&mut self) {
        self.values.fill(f32::NAN);
        self.generation = u64::MAX;
        let _ = self.process_idle();
        K::reset(&mut self.processor);
    }
    /// Changed parameter values since the last block, at offset 0: every
    /// cached value is compared (at most 1,024 atomic loads), and a restore
    /// (a new cache generation) resends them all.
    fn parameter_events(&mut self) -> usize {
        let cache = &self.shared.parameters;
        let generation = cache.generation();
        if generation != self.generation {
            self.generation = generation;
            self.values.fill(f32::NAN);
        }
        let ids = self.shared.product.parameter_ids();
        let mut count = 0;
        for (index, value) in self.values.iter_mut().enumerate() {
            let current = cache.get(index);
            if current.to_bits() != value.to_bits() && count < self.events.len() {
                *value = current;
                self.events[count] = Event {
                    frame_offset: 0,
                    data: EventData::ParameterValue {
                        id: ids[index],
                        value: current,
                    },
                };
                count += 1;
            }
        }
        count
    }
    /// MIDI 1 and UMP input placed at their arrival offsets, after `start`
    /// events, in offset order (arrival order among equal offsets). A MIDI 1
    /// SysEx message becomes SysEx7 packets for products declaring SysEx,
    /// all or nothing.
    fn midi_events(&mut self, start: usize, clock: MidiBlockClock) -> usize {
        let offset_of = |received| clock.offset(received);
        let mut count = start;
        self.midi_inputs.apply();
        for (_, receiver) in &mut self.midi_inputs.midi {
            while let Some(packet) = receiver.pop() {
                let offset = offset_of(packet.received());
                let bytes = packet.as_bytes();
                if bytes.first() == Some(&0xf0) {
                    let packets = match midi::sysex7_packets(bytes) {
                        Some(packets) if self.sysex => packets,
                        _ => {
                            self.dropped_midi += 1;
                            continue;
                        }
                    };
                    if count + packets.len() > self.events.len() {
                        self.dropped_midi += 1;
                        continue;
                    }
                    for packet in packets {
                        insert(
                            &mut self.events,
                            start,
                            &mut count,
                            offset,
                            EventData::Ump(packet),
                        );
                    }
                    continue;
                }
                let Ok(message) = MidiMessage::from_bytes(bytes) else {
                    self.dropped_midi += 1;
                    continue;
                };
                if count == self.events.len() {
                    self.dropped_midi += 1;
                    continue;
                }
                insert(
                    &mut self.events,
                    start,
                    &mut count,
                    offset,
                    EventData::Midi(message),
                );
            }
        }
        for (_, receiver) in &mut self.midi_inputs.ump {
            while let Some((record, received)) = receiver.pop_received() {
                match midi::route_ump(record.packet, self.model, self.sysex) {
                    UmpRoute::Deliver(data) if count < self.events.len() => {
                        insert(
                            &mut self.events,
                            start,
                            &mut count,
                            offset_of(received),
                            data,
                        );
                    }
                    UmpRoute::Ignore => {}
                    _ => self.dropped_midi += 1,
                }
            }
        }
        count
    }
}

/// Insert `data` at `offset` into the sorted events `events[start..*count]`,
/// after events with the same offset. The caller checked there is room.
fn insert(events: &mut [Event], start: usize, count: &mut usize, offset: usize, data: EventData) {
    let mut at = *count;
    while at > start && events[at - 1].frame_offset > offset {
        events[at] = events[at - 1];
        at -= 1;
    }
    events[at] = Event {
        frame_offset: offset,
        data,
    };
    *count += 1;
}

impl<P: PluginExport, K: StandaloneKernel<P::Processor>> Processor<f32> for Engine<P, K> {
    fn prepare(&mut self, device: ProcessConfig) -> Result<(), PrepareError> {
        self.config = None;
        let product = self.shared.product.product();
        let layout = product.layouts()[0];
        let config = ProcessConfig::new(
            device.sample_rate(),
            device.maximum_frames(),
            MAXIMUM_EVENTS,
            layout,
        )?
        .with_output_events(if product.notes().output {
            MAXIMUM_EVENTS
        } else {
            0
        });
        K::prepare(&mut self.processor, config)?;
        let frames = device.maximum_frames();
        let zero = K::Sample::default();
        self.scratch_in = vec![vec![zero; frames]; layout.input_channels()];
        self.scratch_out = vec![vec![zero; frames]; layout.output_channels()];
        self.events = vec![
            Event {
                frame_offset: 0,
                data: EventData::ParameterValue {
                    id: ParameterId(0),
                    value: 0.0,
                },
            };
            MAXIMUM_EVENTS
        ];
        self.generated = vec![self.events[0]; config.maximum_output_events()];
        self.sysex_out.reset();
        self.config = Some(config);
        self.synchronize();
        Ok(())
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, f32>) -> ProcessStatus {
        let callback = Instant::now();
        let Some(config) = self.config else {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::NotPrepared);
        };
        let frames = block.audio.frames();
        if frames > config.maximum_frames() {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::TooManyFrames {
                frames,
                maximum: config.maximum_frames(),
            });
        }
        let parameters = self.parameter_events();
        // MIDI waits for a block with frames, so a zero-frame block (idle, or
        // the synchronization at prepare) neither drops nor mistimes it.
        let count = if frames == 0 {
            parameters
        } else {
            let clock = MidiBlockClock::new(callback, frames, config.sample_rate());
            self.midi_events(parameters, clock)
        };
        // Inputs from the selected device channels, converted to the
        // processing precision.
        let device_inputs = block.audio.input_channels();
        for (channel, scratch) in self.scratch_in.iter_mut().enumerate() {
            let source = self
                .inputs
                .get(channel)
                .copied()
                .filter(|c| *c < device_inputs);
            match source.and_then(|c| block.audio.input(c)) {
                Some(input) => {
                    for (target, sample) in scratch[..frames].iter_mut().zip(&input[..frames]) {
                        *target = K::Sample::from_device(*sample);
                    }
                }
                None => scratch[..frames].fill(K::Sample::default()),
            }
        }
        let status = {
            let (ins, outs) = (self.scratch_in.len(), self.scratch_out.len());
            let mut input_refs: [&[K::Sample]; 64] = [&[]; 64];
            for (slot, scratch) in input_refs.iter_mut().zip(&self.scratch_in) {
                *slot = &scratch[..frames];
            }
            let mut output_refs: [&mut [K::Sample]; 64] = std::array::from_fn(|_| &mut [][..]);
            for (slot, scratch) in output_refs.iter_mut().zip(self.scratch_out.iter_mut()) {
                *slot = &mut scratch[..frames];
            }
            match AudioBuffer::separate(&input_refs[..ins], &mut output_refs[..outs], frames) {
                Ok(audio) => {
                    let mut product =
                        ProcessBlock::new(audio, &self.events[..count], Transport::default());
                    if !self.generated.is_empty() {
                        product.output_events =
                            Some(OutputEvents::new(&mut self.generated, frames));
                    }
                    let status = K::process(&mut self.processor, &mut product);
                    if let (Some(queue), Some(generated)) =
                        (&mut self.midi_out, &product.output_events)
                    {
                        for event in generated.as_slice() {
                            match event.data {
                                EventData::Midi(message) => {
                                    let _ = queue.capture_received(0, message.as_bytes(), callback);
                                }
                                EventData::Ump(packet)
                                    if self.sysex && packet.message_type() == 3 =>
                                {
                                    if let Some(message) = self.sysex_out.push(packet) {
                                        let _ = queue.capture_received(0, message, callback);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    status
                }
                Err(_) => ProcessStatus::Fault(ProcessError::LayoutMismatch),
            }
        };
        // Values the processor set itself (already in the cache, where the
        // editor sees them) are not sent back to it.
        let cache = &self.shared.parameters;
        let values = &mut self.values;
        cache.take_processor_changes(usize::MAX, |index| values[index] = cache.get(index));
        block.clear_outputs();
        if matches!(status, ProcessStatus::Fault(_)) {
            return status;
        }
        // Outputs onto the selected device channels; a mono product feeds all.
        let device_outputs = block.audio.output_channels();
        let mono = self.scratch_out.len() == 1;
        for (position, &device) in self.outputs.iter().enumerate() {
            let source = if mono { 0 } else { position };
            if device >= device_outputs || source >= self.scratch_out.len() {
                continue;
            }
            if let Some(output) = block.audio.output_mut(device) {
                for (target, sample) in output[..frames]
                    .iter_mut()
                    .zip(&self.scratch_out[source][..frames])
                {
                    *target = sample.to_device();
                }
            }
        }
        status
    }
    fn reset(&mut self) {
        K::reset(&mut self.processor);
    }
    fn deactivate(&mut self) {
        self.config = None;
        K::deactivate(&mut self.processor);
    }
    fn latency_samples(&self) -> u32 {
        K::latency(&self.processor)
    }
}

// ---- Running streams -----------------------------------------------------

#[cfg(feature = "standalone")]
enum Stream {
    Output(OutputStream),
    Duplex(ClockedDuplexStream),
    /// The internal clock; dropping it stops its thread.
    Clock(ClockStream),
}

#[cfg(feature = "standalone")]
impl Stream {
    fn pause(&self) {
        let _ = match self {
            Self::Output(stream) => stream.pause(),
            Self::Duplex(stream) => stream.pause(),
            Self::Clock(_) => Ok(()),
        };
    }
}

#[cfg(feature = "standalone")]
/// Popup state and the running stream, owned by the main thread.
struct Session<P: PluginExport, K: StandaloneKernel<P::Processor>> {
    shared: Arc<RunnerShared<P>>,
    inventory: IoInventory,
    status: String,
    mismatch: Option<Value>,
    stream: Option<Stream>,
    /// Open MIDI inputs, by port ID, with the engine's key for each.
    midi_inputs: Vec<OpenInput>,
    /// The running engine's input queues, for changes while it runs.
    input_control: Option<live_midi::InputControl>,
    next_input_key: u32,
    /// The selected MIDI outputs, while running.
    midi_outputs: Vec<String>,
    /// Status of the running stream, before the MIDI summary.
    running_status: String,
    sender: Option<MidiSender>,
    /// Offer the internal clock ([`RunnerOptions::internal_clock`]).
    clock: bool,
    /// The popup needs a fresh `io` snapshot.
    dirty: bool,
    /// While no stream runs: the product's processor, prepared and run with
    /// zero-frame blocks on the main thread ([`Session::tick`]), so editor
    /// edits and product messages take effect while audio is stopped. Never
    /// alive together with a stream's processor.
    idle: Option<Engine<P, K>>,
    /// The rate the idle engine is prepared at: the last started one.
    idle_rate: u32,
    kernel: std::marker::PhantomData<fn() -> K>,
}

#[cfg(feature = "standalone")]
impl<P: PluginExport, K: StandaloneKernel<P::Processor>> Session<P, K> {
    fn new(shared: Arc<RunnerShared<P>>, clock: bool) -> Self {
        let mut session = Self::unscanned(shared, clock);
        session.refresh();
        session
    }
    /// A stopped session with an empty inventory and its idle engine.
    fn unscanned(shared: Arc<RunnerShared<P>>, clock: bool) -> Self {
        let mut session = Self {
            shared,
            inventory: IoInventory::default(),
            status: String::new(),
            mismatch: None,
            stream: None,
            midi_inputs: Vec::new(),
            input_control: None,
            next_input_key: live_midi::FIRST_LIVE_KEY,
            midi_outputs: Vec::new(),
            running_status: String::new(),
            sender: None,
            clock,
            dirty: true,
            idle: None,
            idle_rate: 48000,
            kernel: std::marker::PhantomData,
        };
        session.start_idle();
        session
    }
    /// Prepare a fresh idle engine when no stream runs. A product the
    /// engine refuses (auxiliary buses) or that fails to prepare keeps
    /// editing parameters and state, which then apply at the next Start.
    fn start_idle(&mut self) {
        if self.stream.is_some() || self.idle.is_some() {
            return;
        }
        let layout = self.shared.product.product().layouts()[0];
        let engine = Engine::<P, K>::with_kernel(
            self.shared.clone(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            None,
        )
        .and_then(|mut engine| {
            let config = ProcessConfig::new(
                f64::from(self.idle_rate),
                IDLE_FRAMES,
                MAXIMUM_EVENTS,
                layout,
            )?;
            Processor::<f32>::prepare(&mut engine, config).map_err(|e| format!("{e:?}"))?;
            Ok(engine)
        });
        match engine {
            Ok(engine) => self.idle = Some(engine),
            Err(error) => eprintln!(
                "{}: edits apply at Start only ({error})",
                self.shared.product.product().name()
            ),
        }
    }
    /// Deactivate and drop the idle engine, before a stream's processor is
    /// created or the state is saved.
    fn stop_idle(&mut self) {
        if let Some(mut engine) = self.idle.take() {
            Processor::<f32>::deactivate(&mut engine);
        }
    }
    /// Run one zero-frame block on the idle engine, if any; called after
    /// every pump of the window.
    fn tick(&mut self) {
        if let Some(engine) = &mut self.idle {
            let _ = engine.process_idle();
        }
    }
    /// Stop audio and finish the session for quitting: edits that arrived
    /// since the last tick reach the product, then no processor remains, so
    /// the saved state includes everything edited while stopped.
    fn finish(&mut self) {
        self.stop();
        self.tick();
        self.stop_idle();
    }
    /// Channels of the internal clock: the product's main outputs, at least two.
    fn clock_channels(&self) -> u16 {
        let outputs = self.shared.product.product().layouts()[0].output_channels();
        u16::try_from(outputs.clamp(2, 64)).unwrap_or(2)
    }
    fn refresh(&mut self) {
        match IoInventory::scan() {
            Ok(inventory) => {
                self.status = match (inventory.outputs.is_empty(), self.clock) {
                    (true, false) => "No audio output available · the editor still works".into(),
                    (true, true) => {
                        "No audio output available · choose the internal clock to process without one".into()
                    }
                    (false, _) => "Ready · choose an output and press Start".into(),
                };
                self.inventory = inventory;
            }
            Err(error) => {
                self.status = error.to_string();
                self.inventory = IoInventory::default();
            }
        }
        if self.clock {
            let clock = DeviceSummary::internal_clock(self.clock_channels());
            self.inventory.outputs.push(clock);
        }
        self.dirty = true;
    }
    /// Stop audio; the idle engine takes over.
    fn stop(&mut self) {
        self.halt();
        self.start_idle();
        self.mismatch = None;
        self.status = "Stopped".into();
        self.dirty = true;
    }
    /// Stop and drop the stream (joining its processor) and close MIDI.
    fn halt(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.pause();
            drop(stream);
        }
        self.close_midi();
    }
    /// Start (or restart, after a device change) audio for the popup's
    /// `start` action.
    fn start(&mut self, message: &Value) {
        self.halt();
        self.mismatch = None;
        self.dirty = true;
        let request = match StartRequest::parse(message) {
            Ok(request) => request,
            Err(error) => {
                self.start_idle();
                self.status = error.to_string();
                return;
            }
        };
        // One processor per instance at a time: the idle engine goes before
        // the stream's processor is created (and prepared with every current
        // value), and comes back if the stream fails to open.
        self.stop_idle();
        match self.open(&request) {
            Ok(stream) => {
                self.running_status = match &stream {
                    Stream::Clock(clock) => format!(
                        "Running · {} Hz · {} frames · internal clock, no audio output",
                        request.sample_rate,
                        clock.config().frames()
                    ),
                    _ => format!("Running · {} Hz", request.sample_rate),
                };
                self.stream = Some(stream);
                self.idle_rate = request.sample_rate;
                self.midi_outputs = request.midi_outputs.clone();
                self.status = self.running_status();
            }
            Err(error) => {
                self.close_midi();
                self.start_idle();
                self.mismatch = rate_mismatch(error.as_ref(), &request);
                self.status = error.to_string();
            }
        }
        self.dirty = true;
    }
    /// Disconnect MIDI inputs and stop the sender, after the stream stopped.
    fn close_midi(&mut self) {
        for input in self.midi_inputs.drain(..) {
            input.close();
        }
        self.input_control = None;
        self.next_input_key = live_midi::FIRST_LIVE_KEY;
        self.midi_outputs.clear();
        if let Some(sender) = self.sender.take() {
            sender.stop();
        }
    }
    /// Connect the selected MIDI inputs: as MIDI 2.0 UMP where the product's
    /// note model asks for it and the platform has a UMP backend, else MIDI 1.
    /// The engine's keys follow [`live_midi::EngineInputs`]: MIDI 1 inputs in
    /// order from 0, UMP inputs from [`live_midi::UMP_KEYS`].
    fn open_midi(
        &mut self,
        ids: &[String],
    ) -> Result<(Vec<MidiReceiver>, Vec<UmpReceiver>), Error> {
        let (mut receivers, mut packets) = (Vec::new(), Vec::new());
        for id in ids {
            let (connection, input) = self.open_midi_input(id)?;
            let key = match input {
                live_midi::Input::Midi(receiver) => {
                    receivers.push(receiver);
                    receivers.len() as u32 - 1
                }
                live_midi::Input::Ump(receiver) => {
                    packets.push(receiver);
                    live_midi::UMP_KEYS + packets.len() as u32 - 1
                }
            };
            self.midi_inputs.push(OpenInput {
                id: id.clone(),
                key,
                connection,
            });
        }
        Ok((receivers, packets))
    }
    /// Connect one MIDI input, as UMP where the product wants it and the
    /// platform allows, else MIDI 1.
    fn open_midi_input(&self, id: &str) -> Result<(InputConnection, live_midi::Input), Error> {
        if midi::wants_ump(self.shared.product.product().note_model())
            && let Ok((connection, receiver)) = midi::open_ump_input(id)
        {
            return Ok((
                InputConnection::Ump(connection),
                live_midi::Input::Ump(receiver),
            ));
        }
        let (stream, receiver) = ravet_midi_device::open_input(id, MIDI_CAPACITY)?;
        Ok((
            InputConnection::Midi(stream),
            live_midi::Input::Midi(receiver),
        ))
    }
    /// The running status with the MIDI input summary.
    fn running_status(&self) -> String {
        let ump = self
            .midi_inputs
            .iter()
            .filter(|input| matches!(input.connection, InputConnection::Ump(_)))
            .count();
        let midi = match (ump > 0, self.midi_inputs.len() > ump) {
            (true, false) => " · MIDI 2.0 input",
            (true, true) => " · MIDI 2.0 and MIDI 1 input",
            (false, true) => " · MIDI 1 input",
            (false, false) => "",
        };
        format!("{}{midi}", self.running_status)
    }
    /// The popup's `midi` action: change the MIDI inputs and outputs while the
    /// stream runs, without stopping it. Inputs that stay selected keep their
    /// connections; the engine picks up additions and removals at its next
    /// block. A port that fails to open is reported and left unselected.
    fn set_midi(&mut self, message: &Value) {
        if self.stream.is_none() {
            return;
        }
        self.dirty = true;
        let (inputs, outputs) = match (
            midi_port_ids(message, "midis"),
            midi_port_ids(message, "midi_outputs"),
        ) {
            (Ok(inputs), Ok(outputs)) => (inputs, outputs),
            (Err(error), _) | (_, Err(error)) => {
                self.status = error.to_string();
                return;
            }
        };
        let mut errors = Vec::new();
        if let Some(mut control) = self.input_control.take() {
            control.collect();
            // Removals first, so their slots are free for additions.
            let mut index = 0;
            while index < self.midi_inputs.len() {
                if inputs.contains(&self.midi_inputs[index].id) {
                    index += 1;
                    continue;
                }
                let input = self.midi_inputs.remove(index);
                if control
                    .send(live_midi::InputChange::Remove(input.key))
                    .is_err()
                {
                    errors.push(format!("{}: busy, try again", input.id));
                    self.midi_inputs.insert(index, input);
                    index += 1;
                    continue;
                }
                input.close();
            }
            for id in &inputs {
                if self.midi_inputs.iter().any(|input| &input.id == id) {
                    continue;
                }
                match self.open_midi_input(id) {
                    Ok((connection, input)) => {
                        let key = self.next_input_key;
                        self.next_input_key += 1;
                        match control.send(live_midi::InputChange::Add(key, input)) {
                            Ok(()) => self.midi_inputs.push(OpenInput {
                                id: id.clone(),
                                key,
                                connection,
                            }),
                            Err(_) => errors.push(format!("{id}: busy, try again")),
                        }
                    }
                    Err(error) => errors.push(format!("{id}: {error}")),
                }
            }
            self.input_control = Some(control);
        }
        if self.shared.product.product().notes().output
            && outputs != self.midi_outputs
            && let Some(sender) = &self.sender
        {
            let mut ports = Vec::new();
            let mut opened = Vec::new();
            for id in &outputs {
                match ravet_midi_device::open_output(id) {
                    Ok(port) => {
                        ports.push(port);
                        opened.push(id.clone());
                    }
                    Err(error) => errors.push(format!("{id}: {error}")),
                }
            }
            sender.set_ports(ports);
            self.midi_outputs = opened;
        }
        self.status = self.running_status();
        if !errors.is_empty() {
            self.status = format!("{} · could not change {}", self.status, errors.join("; "));
        }
    }
    fn open(&mut self, request: &StartRequest) -> Result<Stream, Error> {
        let clock_channels = usize::from(self.clock_channels());
        if let Some(config) = clock_request(request, self.clock, clock_channels)? {
            let (receivers, packets) = self.open_midi(&request.midis)?;
            let midi_out = self.open_midi_outputs(request)?;
            let outputs = selected_channels(&request.output_pairs, clock_channels);
            let engine = Engine::<P, K>::with_kernel(
                self.shared.clone(),
                outputs,
                Vec::new(),
                receivers,
                midi_out,
            )?
            .with_ump_inputs(packets);
            let mut engine = engine;
            self.input_control = Some(engine.input_control());
            return Ok(Stream::Clock(ClockStream::start(engine, config)?));
        }
        let output = ravet_device::output_device(Some(&request.output))?
            .ok_or("The selected output is unavailable")?;
        let default = output.default_output_config()?;
        let config = cpal::StreamConfig {
            channels: default.channels(),
            sample_rate: request.sample_rate,
            buffer_size: if request.buffer_size == 0 {
                cpal::BufferSize::Default
            } else {
                cpal::BufferSize::Fixed(request.buffer_size)
            },
        };
        let (receivers, packets) = self.open_midi(&request.midis)?;
        let outputs = selected_channels(&request.output_pairs, usize::from(config.channels));
        if outputs.is_empty() {
            return Err("Select at least one output channel pair".into());
        }
        let input = if request.input.is_empty() {
            None
        } else {
            Some(
                ravet_device::input_device(Some(&request.input))?
                    .ok_or("The selected input is unavailable")?,
            )
        };
        let input_config = input
            .as_ref()
            .map(|d| d.default_input_config())
            .transpose()?;
        let inputs = input_config
            .as_ref()
            .map(|c| selected_channels(&request.input_pairs, usize::from(c.channels())))
            .unwrap_or_default();
        let midi_out = self.open_midi_outputs(request)?;
        let mut engine =
            Engine::<P, K>::with_kernel(self.shared.clone(), outputs, inputs, receivers, midi_out)?
                .with_ump_inputs(packets);
        self.input_control = Some(engine.input_control());
        let stream = match (input, input_config) {
            (Some(device), Some(input_config)) => {
                if input_config.sample_format() != cpal::SampleFormat::F32 {
                    return Err("The selected input's default format must be f32".into());
                }
                let options = ClockedDuplexOptions {
                    maximum_frames: MAXIMUM_FRAMES,
                    ..ClockedDuplexOptions::default()
                };
                let stream = ravet_device::open_clocked_duplex(
                    &device,
                    &output,
                    cpal::StreamConfig {
                        sample_rate: ravet_device::device_nominal_sample_rate(&device)?,
                        ..input_config.config()
                    },
                    config,
                    options.clock.capacity_frames,
                    engine,
                    options,
                )?;
                stream.play()?;
                Stream::Duplex(stream)
            }
            _ => {
                let stream = ravet_device::open_output(&output, config, MAXIMUM_FRAMES, engine)?;
                stream.play()?;
                Stream::Output(stream)
            }
        };
        Ok(stream)
    }
    /// Open the selected MIDI outputs and their sender thread, when the
    /// product has a note output; the engine's end of the queue. The sender
    /// runs even with no outputs selected, so outputs can be chosen while the
    /// stream runs.
    fn open_midi_outputs(
        &mut self,
        request: &StartRequest,
    ) -> Result<Option<PreparedMidiInput>, Error> {
        if !self.shared.product.product().notes().output {
            return Ok(None);
        }
        let mut ports = Vec::new();
        for id in &request.midi_outputs {
            ports.push(ravet_midi_device::open_output(id)?);
        }
        let (producer, receiver) = PreparedMidiInput::new(1024)?;
        self.sender = Some(MidiSender::start(ports, receiver));
        Ok(Some(producer))
    }
    fn snapshot(&mut self) -> Option<String> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        let product = self.shared.product.product();
        let input = product.layouts()[0].input_channels() > 0;
        let notes = product.notes();
        Some(
            json!({
                "running": self.stream.is_some(),
                "live_midi": true,
                "status": self.status,
                "sample_rate_mismatch": self.mismatch,
                "io": self.inventory.to_json(input, notes.input, notes.output, "Stop audio to change audio settings; MIDI changes apply at once."),
            })
            .to_string(),
        )
    }
}

#[cfg(feature = "standalone")]
/// An open MIDI input of the session.
struct OpenInput {
    id: String,
    /// The engine's key for its receiver.
    key: u32,
    connection: InputConnection,
}

#[cfg(feature = "standalone")]
enum InputConnection {
    Midi(MidiInputStream),
    Ump(UmpConnection),
}

#[cfg(feature = "standalone")]
impl OpenInput {
    fn close(self) {
        match self.connection {
            InputConnection::Midi(stream) => drop(stream.close()),
            // `UmpConnection` has no destructor where UMP input is unsupported.
            #[allow(clippy::drop_non_drop)]
            InputConnection::Ump(connection) => drop(connection),
        }
    }
}

#[cfg(feature = "standalone")]
/// Sends generated MIDI from the engine's queue to the selected outputs, off
/// the audio thread (MIDI output calls may block). Messages leave as soon as
/// the sender sees them, within about a millisecond of the block that made
/// them; their offsets within the block are not kept.
struct MidiSender {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    /// New output sets, swapped in by the sender thread.
    ports: std::sync::mpsc::Sender<Vec<ravet_midi_device::MidiOutputStream>>,
}

#[cfg(feature = "standalone")]
impl MidiSender {
    fn start(mut ports: Vec<ravet_midi_device::MidiOutputStream>, mut queue: MidiReceiver) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let (sets, changes) =
            std::sync::mpsc::channel::<Vec<ravet_midi_device::MidiOutputStream>>();
        let thread = std::thread::spawn(move || {
            loop {
                let stopping = flag.load(std::sync::atomic::Ordering::Acquire);
                while let Ok(set) = changes.try_recv() {
                    for port in std::mem::replace(&mut ports, set) {
                        port.close();
                    }
                }
                while let Some(packet) = queue.pop() {
                    for port in &mut ports {
                        let _ = port.send(packet.as_bytes());
                    }
                }
                if stopping {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            for port in ports {
                port.close();
            }
        });
        Self {
            stop,
            thread,
            ports: sets,
        }
    }
    /// Send generated MIDI to `ports` from now on; the previous ports close.
    fn set_ports(&self, ports: Vec<ravet_midi_device::MidiOutputStream>) {
        let _ = self.ports.send(ports);
    }
    fn stop(self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = self.thread.join();
    }
}

#[cfg(feature = "standalone")]
/// The popup's `sample_rate_mismatch` signal for a failed start.
fn rate_mismatch(
    error: &(dyn std::error::Error + 'static),
    request: &StartRequest,
) -> Option<Value> {
    let (direction, device, requested, actual) = match (
        error.downcast_ref::<OpenError>(),
        error.downcast_ref::<ClockedDuplexOpenError>(),
    ) {
        (Some(OpenError::SampleRateMismatch { requested, actual }), _)
        | (_, Some(ClockedDuplexOpenError::SampleRateMismatch { requested, actual })) => {
            ("output", &request.output, *requested, *actual)
        }
        (
            _,
            Some(ClockedDuplexOpenError::Input(OpenError::SampleRateMismatch {
                requested,
                actual,
            })),
        ) => ("input", &request.input, *requested, *actual),
        _ => return None,
    };
    Some(
        json!({"direction": direction, "device": device, "requested": requested, "actual": actual}),
    )
}

#[cfg(feature = "standalone")]
/// The window's callbacks: popup actions to the session, everything else to
/// the editor protocol. Snapshots alternate: a pending `io` state first, then
/// the editor's message (the popup ignores states without `io`, and the
/// editor client ignores messages without a known `type`).
struct RunnerCallbacks<P: PluginExport, K: StandaloneKernel<P::Processor>, E> {
    session: std::rc::Rc<std::cell::RefCell<Session<P, K>>>,
    editor: E,
    polls: u32,
}

#[cfg(feature = "standalone")]
impl<P: PluginExport, K: StandaloneKernel<P::Processor>, E: Callbacks> Callbacks
    for RunnerCallbacks<P, K, E>
{
    fn message(&mut self, json: &str) {
        if let Ok(value) = serde_json::from_str::<Value>(json)
            && value["type"] == "action"
        {
            let mut session = self.session.borrow_mut();
            match value["action"].as_str() {
                Some("start") => session.start(&value),
                Some("stop") => session.stop(),
                Some("refresh") => session.refresh(),
                Some("midi") => session.set_midi(&value),
                _ => {}
            }
            return;
        }
        self.editor.message(json);
    }
    fn snapshot(&mut self) -> Option<String> {
        self.polls = self.polls.wrapping_add(1);
        let mut session = self.session.borrow_mut();
        // Repeat the io state now and then for a reloaded page.
        if self.polls.is_multiple_of(40) {
            session.dirty = true;
        }
        if let Some(io) = session.snapshot() {
            return Some(io);
        }
        drop(session);
        self.editor.snapshot()
    }
}

// ---- The application -----------------------------------------------------

#[cfg(feature = "standalone")]
/// Options for [`run`].
#[derive(Clone, Debug, Default)]
pub struct RunnerOptions {
    /// Where the instance's state is loaded from at launch and saved on quit.
    /// `None` uses [`default_state_path`]; `Some` of an empty path disables
    /// persistence.
    pub state_path: Option<PathBuf>,
    /// Keep the window at the editor's size. `None` follows the product: fixed
    /// unless its editor is resizable. Applied through the window's content
    /// constraints on macOS, Windows and Linux.
    pub fixed_size: Option<bool>,
    /// Create the window hidden (fixtures); a hidden runner returns after one
    /// pump instead of waiting for the window to close.
    pub hidden: bool,
    /// List an "Internal clock (no audio output)" output in the settings popup
    /// ([`clock::CLOCK_OUTPUT_ID`]). Starting it runs the product on a
    /// [`clock::ClockStream`] at the chosen rate and block size and discards
    /// the audio, so MIDI, meters and editor feedback work without an audio
    /// device. Off by default: without it, Start needs an audio output.
    pub internal_clock: bool,
}

#[cfg(feature = "standalone")]
/// Run product `P` hidden, without opening devices or saved state, until every
/// script in `checks` evaluates truthy in the page (in order), or fail after
/// `timeout`. A fixture for the window, editor and settings popup. Processes
/// in f32 if a check starts audio; [`check_hidden_kernel`] chooses the
/// precision.
pub fn check_hidden<P: PluginExport>(
    checks: &[&str],
    timeout: std::time::Duration,
) -> Result<(), Error>
where
    Wrapped<P::Processor>: Processor<f32>,
{
    check_hidden_with::<P>(RunnerOptions::default(), checks, timeout)
}

#[cfg(feature = "standalone")]
/// [`check_hidden`] with other options (such as
/// [`RunnerOptions::internal_clock`]). The window is always hidden. Saved
/// state is disabled unless [`RunnerOptions::state_path`] names a file: then
/// it is loaded at launch and saved when the checks end, as [`run`] does on
/// quit, so a fixture can check what a session saves.
pub fn check_hidden_with<P: PluginExport>(
    options: RunnerOptions,
    checks: &[&str],
    timeout: std::time::Duration,
) -> Result<(), Error>
where
    Wrapped<P::Processor>: Processor<f32>,
{
    check_hidden_kernel_with::<P, Kernel<0>>(options, checks, timeout)
}

#[cfg(feature = "standalone")]
/// [`check_hidden`] at precision `K`, normally `kernel_of!(P)` (the product's
/// declared precision); works for products declaring `Precision::F64` only.
pub fn check_hidden_kernel<P: PluginExport, K: StandaloneKernel<P::Processor>>(
    checks: &[&str],
    timeout: std::time::Duration,
) -> Result<(), Error> {
    check_hidden_kernel_with::<P, K>(RunnerOptions::default(), checks, timeout)
}

#[cfg(feature = "standalone")]
/// [`check_hidden_with`] at precision `K`.
pub fn check_hidden_kernel_with<P: PluginExport, K: StandaloneKernel<P::Processor>>(
    options: RunnerOptions,
    checks: &[&str],
    timeout: std::time::Duration,
) -> Result<(), Error> {
    let options = RunnerOptions {
        hidden: true,
        // Never the user's default state file.
        state_path: Some(options.state_path.clone().unwrap_or_default()),
        ..options
    };
    let deadline = Instant::now() + timeout;
    let mut next = 0;
    let mut failure = None;
    run_with::<P, K>(options, |window| {
        while next < checks.len() {
            match window.eval(checks[next]) {
                Ok(true) => next += 1,
                Ok(false) if Instant::now() < deadline => return true,
                Ok(false) => {
                    failure = Some(format!("check {next} stayed false: {}", checks[next]));
                    return false;
                }
                Err(error) => {
                    failure = Some(error.to_string());
                    return false;
                }
            }
        }
        false
    })?;
    match failure {
        Some(message) => Err(message.into()),
        None => Ok(()),
    }
}

/// `<data directory>/RAVET/<plugin ID>/state.ravet`: the per-user application
/// support directory on macOS, `%APPDATA%` on Windows and
/// `$XDG_DATA_HOME` (else `~/.local/share`) on Linux. `None` when the
/// directory cannot be determined.
pub fn default_state_path(product: &ResolvedProduct<'_>) -> Option<PathBuf> {
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    let base = if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|h| h.join(".local/share")))
    }?;
    Some(
        base.join("RAVET")
            .join(product.product().plugin_id())
            .join("state.ravet"),
    )
}

/// A parameter page for products without an editor: one control per visible
/// parameter, using the editor client's `window.ravetPlugin` API.
pub fn generic_page(product: &ResolvedProduct<'_>) -> String {
    let name = html_escape(product.product().name());
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
body{{font:13px -apple-system,system-ui,sans-serif;margin:20px;color:#222;background:#f4f4f2}}
h1{{font-size:17px;margin:0 0 14px}}label{{display:grid;grid-template-columns:150px 1fr 90px;gap:10px;align-items:center;margin:8px 0}}
output{{font-variant-numeric:tabular-nums}}
@media (prefers-color-scheme:dark){{body{{color:#eee;background:#1d1d1f}}}}
</style></head><body><h1>{name}</h1><div id="parameters"></div><script>
window.ravetPlugin.on("info", info => {{
  const root = document.getElementById("parameters"); root.replaceChildren();
  for (const p of info.parameters) {{
    if (p.hidden || p.read_only) continue;
    const label = document.createElement("label"); label.textContent = p.name;
    const input = document.createElement("input"); input.type = "range"; input.min = 0; input.max = 1;
    input.step = p.steps ? 1 / p.steps : 0.001; input.id = "p-" + p.key;
    const value = document.createElement("output"); value.id = "v-" + p.key;
    input.oninput = () => window.ravetPlugin.setNormalized ? window.ravetPlugin.setNormalized(p.key, Number(input.value))
      : window.ravetPlugin.set(p.key, p.minimum + Number(input.value) * (p.maximum - p.minimum));
    label.append(input, value); root.append(label);
  }}
}});
window.ravetPlugin.on("values", () => {{
  const info = window.ravetPlugin.info; if (!info) return;
  for (const p of info.parameters) {{
    const input = document.getElementById("p-" + p.key), value = document.getElementById("v-" + p.key);
    if (!input) continue;
    const n = window.ravetPlugin.normalized(p.key); if (typeof n === "number" && document.activeElement !== input) input.value = n;
    const v = window.ravetPlugin.value(p.key); if (typeof v === "number") value.textContent = v.toFixed(3) + (p.unit ? " " + p.unit : "");
  }}
}});
</script></body></html>"#
    )
}

fn html_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn load(shared: &RunnerShared<impl PluginExport>, path: &Path) -> Result<(), Error> {
    match std::fs::read(path) {
        Ok(bytes) => shared.load_state(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn save(shared: &RunnerShared<impl PluginExport>, path: &Path) -> Result<(), Error> {
    let bytes = shared.save_state()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Write beside the file, then rename, so a crash never leaves half a state.
    let temporary = path.with_extension("ravet.tmp");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, path)?;
    Ok(())
}

#[cfg(feature = "standalone")]
/// Run product `P` as a standalone application on the main thread until its
/// window closes, processing in f32. See the [module documentation](self).
/// [`run_standalone!`](crate::run_standalone) (or [`run_kernel`] with
/// [`kernel_of!`](crate::kernel_of)) processes at the product's declared
/// precision instead, as the plug-in exports do.
pub fn run<P: PluginExport>(options: RunnerOptions) -> Result<(), Error>
where
    Wrapped<P::Processor>: Processor<f32>,
{
    run_kernel::<P, Kernel<0>>(options)
}

#[cfg(feature = "standalone")]
/// [`run`] at precision `K`: `kernel_of!(P)` processes `Precision::F64`
/// products in f64 behind the f32 device buffers, converting while copying.
pub fn run_kernel<P: PluginExport, K: StandaloneKernel<P::Processor>>(
    options: RunnerOptions,
) -> Result<(), Error> {
    let hidden = options.hidden;
    run_with::<P, K>(options, |_| !hidden)
}

#[cfg(feature = "standalone")]
/// [`run`], calling `tick` after each pump; returning false ends the run as
/// closing the window does.
fn run_with<P: PluginExport, K: StandaloneKernel<P::Processor>>(
    options: RunnerOptions,
    mut tick: impl FnMut(&StandaloneWindow) -> bool,
) -> Result<(), Error> {
    let shared = RunnerShared::<P>::new()?;
    let state_path = match &options.state_path {
        Some(path) if path.as_os_str().is_empty() => None,
        Some(path) => Some(path.clone()),
        None => default_state_path(&shared.product),
    };
    if let Some(path) = &state_path
        && let Err(error) = load(&shared, path)
    {
        eprintln!(
            "{}: could not load {}: {error}",
            shared.product.product().name(),
            path.display()
        );
    }
    let description = shared.product.product();
    let editor = description.editor();
    let (width, height) = editor.map_or((640.0, 420.0), |e| {
        (f64::from(e.width), f64::from(e.height))
    });
    let fixed = options
        .fixed_size
        .unwrap_or(editor.is_none_or(|e| !e.resizable));
    let (width, height) = (width.clamp(320.0, 4096.0), height.clamp(240.0, 4096.0));
    let window = StandaloneWindow::new(StandaloneOptions {
        title: description.name().to_owned(),
        width,
        height,
        lock_aspect_ratio: !fixed && editor.is_some_and(|e| e.resizable && e.keep_aspect_ratio),
        io_settings: true,
        hidden: options.hidden,
    })?;
    if let Some(constraints) = window_constraints(editor, fixed, width, height)
        && !window.set_content_constraints(Some(constraints))
    {
        eprintln!(
            "{}: could not constrain the window size",
            description.name()
        );
    }
    let html = crate::editor::page(&match editor {
        Some(editor) => editor.html.to_owned(),
        None => generic_page(&shared.product),
    });
    let assets: Vec<ravet_webview::Asset<'static>> = description
        .editor_assets()
        .iter()
        .map(|asset| ravet_webview::Asset {
            path: asset.path,
            mime: asset.mime,
            data: asset.data,
        })
        .collect();
    let session = std::rc::Rc::new(std::cell::RefCell::new(Session::<P, K>::new(
        shared.clone(),
        options.internal_clock,
    )));
    let callbacks = RunnerCallbacks {
        session: session.clone(),
        editor: crate::editor_host::bridge_for(shared.clone()),
        polls: 0,
    };
    let view = window.embed_with_assets(&html, &assets, callbacks)?;
    view.set_visible(true);
    loop {
        let open = window.pump(0.01);
        session.borrow_mut().tick();
        if (!open && window.state().is_none_or(|state| state.closed)) || !tick(&window) {
            break;
        }
    }
    session.borrow_mut().finish();
    drop(view);
    if let Some(path) = &state_path {
        save(&shared, path)?;
    }
    Ok(())
}

#[cfg(feature = "standalone")]
/// The standalone window's content limits: fixed at its size, or a resizable
/// editor's minimum and maximum within the window's 320 x 240 to 4096 x 4096.
/// `None` leaves the window unconstrained (no editor, not fixed).
fn window_constraints(
    editor: Option<crate::Editor<'_>>,
    fixed: bool,
    width: f64,
    height: f64,
) -> Option<ravet_webview::ContentConstraints> {
    if fixed {
        return ravet_webview::ContentConstraints::new(width, height, width, height);
    }
    let editor = editor.filter(|editor| editor.resizable)?;
    let (minimum, maximum) = (editor.minimum(), editor.maximum());
    let bound = |value: u32, low: f64| f64::from(value).clamp(low, 4096.0);
    ravet_webview::ContentConstraints::new(
        bound(minimum.0, 320.0).min(width),
        bound(minimum.1, 240.0).min(height),
        bound(maximum.0, 320.0).max(width),
        bound(maximum.1, 240.0).max(height),
    )
}

#[cfg(all(test, feature = "standalone"))]
mod tests;
