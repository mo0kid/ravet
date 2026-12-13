//! Generic CLAP export of any [`PluginExport`].
//!
//! Use [`crate::export_plugin!`] rather than naming these types. Everything the
//! host sees comes from the product description: descriptor, audio and note
//! ports, parameters, saved state, latency and tail.
//!
//! Audio ports: the main bus is port 0 (ID 0, flagged main) in each direction
//! where it has channels, followed by the product's [auxiliary
//! buses](crate::AuxiliaryBus) with channels in that direction, in declaration
//! order (ID 1 + declaration index, named after the bus).
//!
//! Precision follows the product's [`Precision`](crate::Precision):
//! [`F64`](crate::Precision::F64) products flag every audio port as supporting
//! and preferring 64-bit buffers, process in f64, and convert f32 host buffers
//! while copying them; [`F32`](crate::Precision::F32) and
//! [`Both`](crate::Precision::Both) products offer f32 buffers only and
//! process in f32.
//!
//! Factory presets ([`Product::with_presets`](crate::Product::with_presets))
//! are offered through the preset-discovery factory of [`ClapEntry`] and the
//! `clap.preset-load` extension; see [`crate::preset`].
//!
//! Current limits: the first declared layout is used.
pub use crate::clap_presets::ClapEntry;
use crate::clap_sysex::{SysExOutput, split_input};
use crate::{
    Category, Kernel, NoteModel, ParameterRole, ResolvedProduct,
    export::{
        Edit, EditQueue, FnHooks, Instance, InstanceState, MAXIMUM_STATE_BYTES, ParameterCache,
        PluginExport, load_instance, save_instance,
    },
    policy::{Wrapped, wrap},
};
use clack_extensions::{
    audio_ports::{
        AudioPortFlags, AudioPortInfo, AudioPortInfoWriter, AudioPortType, PluginAudioPorts,
        PluginAudioPortsImpl,
    },
    audio_ports_config::{
        AudioPortConfigWriter, AudioPortsConfiguration, MainPortInfo, PluginAudioPortsConfig,
        PluginAudioPortsConfigImpl, PluginAudioPortsConfigInfo, PluginAudioPortsConfigInfoImpl,
    },
    latency::{HostLatency, PluginLatency, PluginLatencyImpl},
    note_ports::{
        NoteDialect, NoteDialects, NotePortInfo, NotePortInfoWriter, PluginNotePorts,
        PluginNotePortsImpl,
    },
    params::{
        HostParams, ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter,
        ParamRescanFlags, PluginAudioProcessorParams, PluginMainThreadParams, PluginParams,
    },
    state::{PluginState, PluginStateImpl},
    tail::{PluginTail, PluginTailImpl, TailLength},
};
use clack_plugin::{
    events::{
        UnknownEvent,
        event_types::{
            MidiSysExEvent, ParamGestureBeginEvent, ParamGestureEndEvent, ParamValueEvent,
            TransportEvent,
        },
        io::EventBuffer,
    },
    prelude::*,
    utils::Cookie,
};
use ravet_clap::{ClapSample, MAXIMUM_EVENTS, MultiBusBridge};
use ravet_foundation::{ProcessConfig, Processor, Tail};
use std::{
    any::Any,
    ffi::CStr,
    io::{Read, Write as _},
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
};

/// The CLAP processing path of one export precision ([`Kernel`]).
/// Implemented by RAVET for each [`Precision`](crate::Precision); not intended
/// for direct use.
#[doc(hidden)]
pub trait ClapKernel<P>: 'static {
    /// The internal sample precision.
    type Sample: ClapSample + Send;
    /// Flag ports as supporting and preferring 64-bit buffers, and convert
    /// host buffers of the other precision.
    const F64: bool;
}
impl<P: Processor<f32>> ClapKernel<P> for Kernel<0> {
    type Sample = f32;
    const F64: bool = false;
}
impl<P: Processor<f64>> ClapKernel<P> for Kernel<1> {
    type Sample = f64;
    const F64: bool = true;
}
/// CLAP hosts choose buffer precision per block rather than before
/// activation, so products implementing both precisions process f32 here.
impl<P: Processor<f32>> ClapKernel<P> for Kernel<2> {
    type Sample = f32;
    const F64: bool = false;
}

/// The internal sample type of export `P` with kernel `K`.
pub(crate) type SampleOf<P, K> = <K as ClapKernel<<P as PluginExport>::Processor>>::Sample;

/// The CLAP plug-in type for export `P`, processing with kernel `K`.
///
/// [`crate::export_plugin!`] selects `K` from the product's precision. The
/// default, `Kernel<0>`, is the f32 path; to host another precision in
/// process, name it as `ClapPlugin<P, Kernel<{ precision_code(&P::PRODUCT) }>>`
/// with the concrete export type `P` ([`crate::precision_code`]).
pub struct ClapPlugin<P, K = Kernel<0>>(PhantomData<fn() -> (P, K)>);

impl<P: PluginExport, K: ClapKernel<P::Processor>> Plugin for ClapPlugin<P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    type AudioProcessor<'a> = ClapAudio<'a, P, K>;
    type Shared<'a> = ClapShared;
    type MainThread<'a> = ClapMain<'a>;
    fn declare_extensions(builder: &mut PluginExtensions<Self>, _: Option<&ClapShared>) {
        builder
            .register::<PluginAudioPorts>()
            .register::<PluginNotePorts>()
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginLatency>()
            .register::<PluginTail>();
        if !P::PRODUCT.presets().is_empty() {
            builder.register::<clack_extensions::preset_discovery::PluginPresetLoad>();
        }
        // Hosts choose among several declared main layouts before activation.
        if P::PRODUCT.layouts().len() > 1 {
            builder
                .register::<PluginAudioPortsConfig>()
                .register::<PluginAudioPortsConfigInfo>();
        }
        #[cfg(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        ))]
        if P::PRODUCT.editor().is_some() {
            builder.register::<clack_extensions::gui::PluginGui>();
            // The Linux editor pumps GTK from a host timer.
            #[cfg(target_os = "linux")]
            builder.register::<clack_extensions::timer::PluginTimer>();
        }
    }
}

impl<P: PluginExport, K: ClapKernel<P::Processor>> DefaultPluginFactory for ClapPlugin<P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    fn get_descriptor() -> PluginDescriptor {
        use clack_plugin::plugin::features::{
            AUDIO_EFFECT, INSTRUMENT, MONO, NOTE_EFFECT, STEREO, SYNTHESIZER,
        };
        let product = P::PRODUCT;
        let id = product
            .identity_overrides()
            .clap_id
            .unwrap_or(product.plugin_id());
        let mut features = match product.category() {
            Category::Effect => vec![AUDIO_EFFECT],
            Category::Instrument => vec![INSTRUMENT, SYNTHESIZER],
            Category::MidiEffect => vec![NOTE_EFFECT],
        };
        if let Some(layout) = product.layouts().first() {
            match layout.output_channels() {
                1 => features.push(MONO),
                2 => features.push(STEREO),
                _ => {}
            }
        }
        let descriptor = PluginDescriptor::new(id, product.name())
            .with_vendor(product.vendor())
            .with_version(product.version())
            .with_features(features);
        if product.url().is_empty() {
            descriptor
        } else {
            descriptor.with_url(product.url())
        }
    }
    fn new_shared(_: HostSharedHandle<'_>) -> Result<ClapShared, PluginError> {
        let product = P::PRODUCT
            .resolve()
            .map_err(|_| PluginError::Message("invalid RAVET product description"))?;
        let parameters = Arc::new(ParameterCache::new(&product));
        let instance = P::create_instance();
        Ok(ClapShared {
            product,
            port_flags: if K::F64 {
                AudioPortFlags::SUPPORTS_64BITS | AudioPortFlags::PREFERS_64BITS
            } else {
                AudioPortFlags::empty()
            },
            parameters,
            hooks: FnHooks::of::<P>(),
            edits: EditQueue::new(),
            instance: instance.clone(),
            processors: Box::new(instance),
            latency: AtomicU32::new(0),
            restart: AtomicBool::new(false),
            fault: AtomicBool::new(false),
            layout: AtomicUsize::new(0),
            active: AtomicBool::new(false),
        })
    }
    fn new_main_thread<'a>(
        host: HostMainThreadHandle<'a>,
        shared: &'a ClapShared,
    ) -> Result<ClapMain<'a>, PluginError> {
        Ok(ClapMain {
            host,
            shared,
            params: host.get_extension::<HostParams>(),
            reported_latency: AtomicU32::new(0),
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            gui: std::cell::RefCell::new(None),
            #[cfg(all(feature = "editor", target_os = "linux"))]
            timer: std::cell::Cell::new(None),
        })
    }
}

/// State shared by every thread of one plug-in instance.
pub struct ClapShared {
    product: ResolvedProduct<'static>,
    /// Precision flags of every audio port.
    port_flags: AudioPortFlags,
    /// Shared with the processor's [`crate::ParameterOutput`] layer.
    parameters: Arc<ParameterCache>,
    hooks: FnHooks,
    /// Editor edits waiting to be delivered to the host and processor.
    edits: EditQueue,
    /// The product side of the instance: extra state and editor sessions.
    instance: Arc<dyn InstanceState>,
    /// The same instance as `Arc<dyn Instance<P::Processor>>`, which creates
    /// processors; erased because the shared state is not generic.
    processors: Box<dyn Any + Send + Sync>,
    /// Latency of the active processor.
    latency: AtomicU32,
    /// The processor's latency changed while active; the main thread requests a restart.
    restart: AtomicBool,
    /// The last processing call failed.
    fault: AtomicBool,
    /// Index of the main layout in use (audio-ports-config), 0 by default.
    layout: AtomicUsize,
    /// Between activate and deactivate; layouts cannot change meanwhile.
    active: AtomicBool,
}
impl PluginShared<'_> for ClapShared {}

impl ClapShared {
    pub fn product(&self) -> &ResolvedProduct<'static> {
        &self.product
    }
    pub fn parameters(&self) -> &ParameterCache {
        &self.parameters
    }
    #[cfg_attr(
        not(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        )),
        allow(dead_code)
    )]
    pub(crate) fn edit_queue(&self) -> &EditQueue {
        &self.edits
    }
    #[cfg_attr(
        not(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        )),
        allow(dead_code)
    )]
    pub(crate) fn editor_session(&self) -> Option<Box<dyn crate::EditorSession>> {
        self.instance.editor_session()
    }
    pub(crate) fn instance_state(&self) -> &dyn InstanceState {
        &*self.instance
    }
    pub(crate) fn hooks(&self) -> &FnHooks {
        &self.hooks
    }
    /// Whether the last processing call failed.
    pub fn faulted(&self) -> bool {
        self.fault.load(Ordering::Relaxed)
    }
    /// Deliver queued editor edits: gesture and value events to the host, and
    /// values to the processor at the start of `events`, adding at most `room`
    /// values. Stops early when the host's output queue or `room` is full; the
    /// rest are delivered next time.
    fn deliver_edits(&self, output: &mut OutputEvents, events: &mut EventBuffer, room: usize) {
        let mut room = room;
        while let Some(edit) = self.edits.peek() {
            if matches!(edit, Edit::Value(..)) && room == 0 {
                break;
            }
            let id = ClapId::new(self.product.parameter_ids()[edit.index()].0);
            let delivered = match edit {
                Edit::Begin(_) => output.try_push(ParamGestureBeginEvent::new(0, id)).is_ok(),
                Edit::End(_) => output.try_push(ParamGestureEndEvent::new(0, id)).is_ok(),
                Edit::Value(_, value) => {
                    let event = ParamValueEvent::new(0, id, Pckn::match_all(), f64::from(value));
                    let ok = output.try_push(event).is_ok();
                    if ok {
                        events.push(&event);
                        room -= 1;
                    }
                    ok
                }
            };
            if !delivered {
                break;
            }
            self.edits.pop();
        }
    }
    /// Report parameters the processor changed (decision 0312) at `time`:
    /// a value event for read-only parameters, and a complete gesture (begin,
    /// value, end) for processor-editable ones. A change the host's queue
    /// refuses is reported again next time.
    fn report_processor_changes(&self, output: &mut OutputEvents, time: u32) {
        let parameters = self.product.product().parameters();
        let mut refused = false;
        self.parameters.take_processor_changes(usize::MAX, |index| {
            if refused {
                self.parameters.mark_processor_change(index);
                return;
            }
            let id = ClapId::new(self.product.parameter_ids()[index].0);
            let value = f64::from(self.parameters.get(index));
            let gesture = !parameters[index].is_read_only();
            if gesture
                && output
                    .try_push(ParamGestureBeginEvent::new(time, id))
                    .is_err()
            {
                refused = true;
            } else {
                refused = output
                    .try_push(ParamValueEvent::new(time, id, Pckn::match_all(), value))
                    .is_err();
                if gesture {
                    let _ = output.try_push(ParamGestureEndEvent::new(time, id));
                }
            }
            if refused {
                self.parameters.mark_processor_change(index);
            }
        });
    }
    fn index(&self, id: ClapId) -> Option<usize> {
        self.product
            .parameter_index(ravet_foundation::ParameterId(id.get()))
    }
    /// Canonical value for a global parameter event, if it targets a known
    /// parameter and the value is finite.
    fn canonical(&self, id: ClapId, value: f64) -> Option<(usize, f32)> {
        let index = self.index(id)?;
        let parameter = &self.product.product().parameters()[index];
        Some((index, parameter.range().canonicalize(value as f32)?))
    }
}

/// Main-thread side of one plug-in instance.
pub struct ClapMain<'a> {
    host: HostMainThreadHandle<'a>,
    shared: &'a ClapShared,
    #[cfg_attr(
        not(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        )),
        allow(dead_code)
    )]
    params: Option<HostParams>,
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    gui: std::cell::RefCell<Option<crate::clap_gui::GuiState<'a>>>,
    /// The host timer that pumps the Linux editor, while one is registered.
    #[cfg(all(feature = "editor", target_os = "linux"))]
    timer: std::cell::Cell<Option<clack_extensions::timer::TimerId>>,
    /// Latency last reported to the host.
    reported_latency: AtomicU32,
}

impl<'a> PluginMainThread<'a, ClapShared> for ClapMain<'a> {
    fn on_main_thread(&self) {
        if self.shared.restart.swap(false, Ordering::AcqRel) {
            self.host.request_restart();
        }
    }
}

impl<'a> ClapMain<'a> {
    pub(crate) fn shared(&self) -> &'a ClapShared {
        self.shared
    }
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    pub(crate) fn host(&self) -> &HostMainThreadHandle<'a> {
        &self.host
    }
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    pub(crate) fn host_params(&self) -> Option<HostParams> {
        self.params
    }
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    pub(crate) fn gui(&self) -> &std::cell::RefCell<Option<crate::clap_gui::GuiState<'a>>> {
        &self.gui
    }
    #[cfg(all(feature = "editor", target_os = "linux"))]
    pub(crate) fn timer(&self) -> &std::cell::Cell<Option<clack_extensions::timer::TimerId>> {
        &self.timer
    }
    /// Ask the host to deliver queued editor edits.
    #[cfg_attr(
        not(all(
            feature = "editor",
            any(target_os = "macos", target_os = "windows", target_os = "linux")
        )),
        allow(dead_code)
    )]
    pub(crate) fn request_flush(host: &HostMainThreadHandle<'_>, params: Option<HostParams>) {
        match params {
            Some(params) => params.request_flush(host),
            None => host.request_process(),
        }
    }
    pub(crate) fn host_handle(&self) -> &HostMainThreadHandle<'a> {
        &self.host
    }
    /// After the whole state was replaced: the processor picks up the cache,
    /// and the host rereads parameter values.
    pub(crate) fn state_replaced(&self) {
        self.host.request_process();
        self.rescan_values();
    }
    fn rescan_values(&self) {
        if let Some(params) = self.host.get_extension::<HostParams>() {
            params.rescan(&self.host, ParamRescanFlags::VALUES);
        }
    }
}

fn port_type(channels: usize) -> Option<AudioPortType<'static>> {
    match channels {
        1 => Some(AudioPortType::MONO),
        2 => Some(AudioPortType::STEREO),
        _ => None,
    }
}

/// One CLAP audio port: (ID, name, channels, main).
type Port<'a> = (u32, &'a [u8], usize, bool);

/// The audio ports in one direction for a main layout, in the order
/// `MultiBusBridge` maps them: the main bus, then auxiliary buses, skipping
/// those without channels.
fn audio_ports<'a>(
    product: &crate::Product<'a>,
    layout: ravet_foundation::AudioLayout,
    input: bool,
) -> impl Iterator<Item = Port<'a>> {
    let main = if input {
        (layout.input_channels(), &b"Input"[..])
    } else {
        (layout.output_channels(), &b"Output"[..])
    };
    std::iter::once((0, main.1, main.0, true))
        .chain(
            product
                .auxiliary_buses()
                .iter()
                .enumerate()
                .map(move |(index, bus)| {
                    let channels = if input { bus.inputs } else { bus.outputs };
                    (index as u32 + 1, bus.name.as_bytes(), channels, false)
                }),
        )
        .filter(|port| port.2 > 0)
}

impl ClapShared {
    /// The main layout in use.
    fn current_layout(&self) -> ravet_foundation::AudioLayout {
        let layouts = self.product.product().layouts();
        layouts[self.layout.load(Ordering::Acquire).min(layouts.len() - 1)]
    }
}

/// A short name for a main layout: "Mono", "Stereo", or "<in> in, <out> out".
fn layout_name(layout: ravet_foundation::AudioLayout) -> String {
    let (inputs, outputs) = (layout.input_channels(), layout.output_channels());
    match (inputs, outputs) {
        (0 | 1, 1) if inputs <= outputs => "Mono".into(),
        (0 | 2, 2) => "Stereo".into(),
        _ => format!("{inputs} in, {outputs} out"),
    }
}

impl ClapMain<'_> {
    fn write_port(
        &self,
        layout: ravet_foundation::AudioLayout,
        index: u32,
        input: bool,
        writer: &mut AudioPortInfoWriter,
    ) {
        let Some((id, name, channels, main)) =
            audio_ports(self.shared.product.product(), layout, input).nth(index as usize)
        else {
            return;
        };
        writer.set(&AudioPortInfo {
            id: ClapId::new(id),
            name,
            channel_count: channels as u32,
            flags: self.shared.port_flags
                | if main {
                    AudioPortFlags::IS_MAIN
                } else {
                    AudioPortFlags::empty()
                },
            port_type: port_type(channels),
            in_place_pair: None,
        });
    }
}

impl PluginAudioPortsImpl for ClapMain<'_> {
    fn count(&self, input: bool) -> u32 {
        audio_ports(
            self.shared.product.product(),
            self.shared.current_layout(),
            input,
        )
        .count() as u32
    }
    fn get(&self, index: u32, input: bool, writer: &mut AudioPortInfoWriter) {
        self.write_port(self.shared.current_layout(), index, input, writer);
    }
}

impl PluginAudioPortsConfigImpl for ClapMain<'_> {
    fn count(&self) -> u32 {
        self.shared.product.product().layouts().len() as u32
    }
    fn get(&self, index: u32, writer: &mut AudioPortConfigWriter) {
        let product = self.shared.product.product();
        let Some(&layout) = product.layouts().get(index as usize) else {
            return;
        };
        let name = layout_name(layout);
        let main = |channels: usize| {
            (channels > 0).then(|| MainPortInfo {
                channel_count: channels as u32,
                port_type: port_type(channels),
            })
        };
        writer.write(&AudioPortsConfiguration {
            id: ClapId::new(index),
            name: name.as_bytes(),
            input_port_count: audio_ports(product, layout, true).count() as u32,
            output_port_count: audio_ports(product, layout, false).count() as u32,
            main_input: main(layout.input_channels()),
            main_output: main(layout.output_channels()),
        });
    }
    fn select(&self, config_id: ClapId) -> Result<(), PluginError> {
        let index = config_id.get() as usize;
        if index >= self.shared.product.product().layouts().len() {
            return Err(PluginError::Message(
                "unknown RAVET audio port configuration",
            ));
        }
        if self.shared.active.load(Ordering::Acquire) {
            return Err(PluginError::Message(
                "deactivate before changing the layout",
            ));
        }
        self.shared.layout.store(index, Ordering::Release);
        Ok(())
    }
}

impl PluginAudioPortsConfigInfoImpl for ClapMain<'_> {
    fn current_config(&self) -> Option<ClapId> {
        Some(ClapId::new(
            self.shared.layout.load(Ordering::Acquire) as u32
        ))
    }
    fn get(&self, config_id: ClapId, index: u32, input: bool, writer: &mut AudioPortInfoWriter) {
        if let Some(&layout) = self
            .shared
            .product
            .product()
            .layouts()
            .get(config_id.get() as usize)
        {
            self.write_port(layout, index, input, writer);
        }
    }
}

impl PluginNotePortsImpl for ClapMain<'_> {
    fn count(&self, input: bool) -> u32 {
        u32::from(if input {
            self.shared.product.product().notes().input
        } else {
            self.shared.product.product().notes().output
        })
    }
    fn get(&self, index: u32, input: bool, writer: &mut NotePortInfoWriter) {
        if index == 0 && PluginNotePortsImpl::count(self, input) != 0 {
            // Input converts every offered dialect to the product's note
            // model. Output carries the model's own events natively, plus any
            // MIDI 1 the product generates.
            let (supported_dialects, preferred_dialect) =
                match (input, self.shared.product.product().note_model()) {
                    (true, NoteModel::Expressive) => (
                        NoteDialects::CLAP | NoteDialects::MIDI | NoteDialects::MIDI_MPE,
                        NoteDialect::Clap,
                    ),
                    (true, NoteModel::Midi2) => (
                        NoteDialects::MIDI2 | NoteDialects::MIDI | NoteDialects::MIDI_MPE,
                        NoteDialect::Midi2,
                    ),
                    (false, NoteModel::Expressive) => {
                        (NoteDialects::CLAP | NoteDialects::MIDI, NoteDialect::Clap)
                    }
                    (false, NoteModel::Midi2) => {
                        (NoteDialects::MIDI2 | NoteDialects::MIDI, NoteDialect::Midi2)
                    }
                    _ => (NoteDialects::MIDI, NoteDialect::Midi),
                };
            writer.set(&NotePortInfo {
                id: ClapId::new(0),
                name: if input { b"MIDI input" } else { b"MIDI output" },
                supported_dialects,
                preferred_dialect: Some(preferred_dialect),
            });
        }
    }
}

/// CLAP marks a parameter stepped only when every step is an integer.
fn integer_steps(range: ravet_foundation::ParameterRange) -> bool {
    range.intervals().is_some_and(|steps| {
        range.minimum().fract() == 0.0
            && range.maximum().fract() == 0.0
            && range.maximum() - range.minimum() == f32::from(steps)
    })
}

impl PluginMainThreadParams for ClapMain<'_> {
    fn count(&self) -> u32 {
        self.shared.parameters.len() as u32
    }
    fn get_info(&self, index: u32, writer: &mut ParamInfoWriter) {
        let index = index as usize;
        let Some(parameter) = self.shared.product.product().parameters().get(index) else {
            return;
        };
        let range = parameter.range();
        let mut flags = ParamInfoFlags::empty();
        if parameter.is_automatable() {
            flags |= ParamInfoFlags::IS_AUTOMATABLE;
        }
        if integer_steps(range) {
            flags |= ParamInfoFlags::IS_STEPPED;
            // Named values are validated to have integer steps.
            if !parameter.value_names().is_empty() {
                flags |= ParamInfoFlags::IS_ENUM;
            }
        }
        if parameter.role() == ParameterRole::Bypass {
            flags |= ParamInfoFlags::IS_BYPASS | ParamInfoFlags::IS_STEPPED;
        }
        if parameter.is_hidden() {
            flags |= ParamInfoFlags::IS_HIDDEN;
        }
        if parameter.is_read_only() {
            flags |= ParamInfoFlags::IS_READONLY;
        }
        writer.set(&ParamInfo {
            id: ClapId::new(self.shared.product.parameter_ids()[index].0),
            flags,
            cookie: Cookie::empty(),
            name: parameter.name().as_bytes(),
            module: b"",
            min_value: f64::from(range.minimum()),
            max_value: f64::from(range.maximum()),
            default_value: f64::from(parameter.default()),
        });
    }
    fn get_value(&self, id: ClapId) -> Option<f64> {
        Some(f64::from(
            self.shared.parameters.get(self.shared.index(id)?),
        ))
    }
    fn value_to_text(
        &self,
        id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        let index = self.shared.index(id).ok_or(std::fmt::Error)?;
        let parameter = &self.shared.product.product().parameters()[index];
        crate::text::write_value(parameter, value, writer)
    }
    fn text_to_value(&self, id: ClapId, text: &CStr) -> Option<f64> {
        let index = self.shared.index(id)?;
        let parameter = &self.shared.product.product().parameters()[index];
        crate::text::parse_value(parameter, text.to_str().ok()?).map(f64::from)
    }
    fn flush(&self, input: &InputEvents, output: &mut OutputEvents) {
        // Inactive: editor values are already cached; report them to the host.
        let mut ignored = EventBuffer::new();
        self.shared.deliver_edits(output, &mut ignored, usize::MAX);
        // Processor changes from before deactivation that were not yet reported.
        self.shared.report_processor_changes(output, 0);
        // Store host values; activation sends the whole cache to the processor.
        for event in input {
            if let Some((index, value)) =
                global_value(event).and_then(|(id, value)| self.shared.canonical(id, value))
            {
                self.shared.parameters.set(index, value);
            }
        }
    }
}

/// Whether the audio thread copies `event` for the processor: core events
/// only (the bridge ignores the others), no larger than the largest standard
/// event. With at most [`MAXIMUM_EVENTS`] copies, the preallocated buffer
/// never grows on the audio thread.
fn copied(event: &UnknownEvent) -> bool {
    let header = event.header().as_raw();
    header.space_id == 0 && header.size as usize <= size_of::<TransportEvent>()
}

/// The parameter ID and value of a global parameter-value event.
fn global_value(event: &UnknownEvent) -> Option<(ClapId, f64)> {
    if event.header().as_raw().space_id != 0 || event.header().type_id() != ParamValueEvent::TYPE_ID
    {
        return None;
    }
    let event = event.as_event::<ParamValueEvent>()?;
    let raw = event.as_raw();
    if (raw.port_index, raw.channel, raw.key, raw.note_id) != (-1, -1, -1, -1) {
        return None;
    }
    Some((event.param_id()?, event.value()))
}

impl PluginStateImpl for ClapMain<'_> {
    fn save(&self, output: &mut clack_plugin::stream::OutputStream) -> Result<(), PluginError> {
        let shared = self.shared;
        let bytes = save_instance(&shared.product, &shared.parameters, &*shared.instance)
            .map_err(|_| PluginError::Message("RAVET state could not be encoded"))?;
        output.write_all(&bytes)?;
        Ok(())
    }
    fn load(&self, input: &mut clack_plugin::stream::InputStream) -> Result<(), PluginError> {
        let mut bytes = Vec::new();
        input
            .take(MAXIMUM_STATE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAXIMUM_STATE_BYTES {
            return Err(PluginError::Message("RAVET state is too large"));
        }
        let shared = self.shared;
        load_instance(
            &shared.product,
            &shared.parameters,
            &*shared.instance,
            &shared.hooks,
            &bytes,
        )
        .map_err(|_| PluginError::Message("RAVET state was rejected"))?;
        self.state_replaced();
        Ok(())
    }
}

impl PluginLatencyImpl for ClapMain<'_> {
    fn get(&self) -> u32 {
        self.shared.latency.load(Ordering::Acquire)
    }
}

/// Audio-thread side of one active plug-in instance.
pub struct ClapAudio<'a, P: PluginExport, K: ClapKernel<P::Processor>> {
    host: HostAudioProcessorHandle<'a>,
    shared: &'a ClapShared,
    bridge: MultiBusBridge<Wrapped<P::Processor>, SampleOf<P, K>>,
    /// Canonicalized copy of the host's input events.
    events: EventBuffer,
    generation: u64,
    /// Whether host SysEx on the note input becomes SysEx7 packets.
    sysex_input: bool,
    /// For products with SysEx and a note output: the processor's events
    /// before SysEx7 packets become whole SysEx events.
    generated: EventBuffer,
    sysex_output: Option<SysExOutput>,
}

impl<P: PluginExport, K: ClapKernel<P::Processor>> ClapAudio<'_, P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    /// Resend every cached value to the processor after a restore or activation.
    fn synchronize(&mut self) {
        let generation = self.shared.parameters.generation();
        if generation == self.generation {
            return;
        }
        self.events.clear();
        for (index, id) in self.shared.product.parameter_ids().iter().enumerate() {
            self.events.push(&ParamValueEvent::new(
                0,
                ClapId::new(id.0),
                Pckn::match_all(),
                f64::from(self.shared.parameters.get(index)),
            ));
        }
        let result = self
            .bridge
            .flush(&self.events.as_input(), &mut OutputEvents::void());
        self.shared.fault.store(result.is_err(), Ordering::Relaxed);
        self.bridge.reset();
        self.generation = generation;
    }
    /// Copy host events, snapping global parameter values to their ranges and
    /// recording them in the cache. Unknown parameters and nonfinite values are
    /// dropped, as are events [`copied`] excludes.
    fn canonicalize(&mut self, input: &InputEvents) {
        for (index, event) in input.iter().enumerate() {
            if self.sysex_input
                && let Some(sysex) = event.as_event::<MidiSysExEvent>()
            {
                // Room left after reserving a slot for every later host event.
                let later = input.len() as usize - index - 1;
                let room = MAXIMUM_EVENTS.saturating_sub(self.events.len() as usize + later);
                // A message that does not fit, or is not valid, is dropped.
                split_input(sysex, 0, &mut self.events, room);
                continue;
            }
            if !copied(event) {
                continue;
            }
            match global_value(event) {
                Some((id, value)) => {
                    if let Some((index, value)) = self.shared.canonical(id, value)
                        && let Some(parameter) = event.as_event::<ParamValueEvent>()
                    {
                        self.shared.parameters.set(index, value);
                        let mut copy = *parameter;
                        copy.set_value(f64::from(value));
                        self.events.push(&copy);
                    }
                }
                None => self.events.push(event),
            }
        }
    }
    /// Room for editor values beside the host's events, or `None` when the
    /// host sent more events than the processor accepts in one block.
    fn room(input: &InputEvents) -> Option<usize> {
        MAXIMUM_EVENTS.checked_sub(input.len() as usize)
    }
    fn after_processing(&self, ok: bool) {
        self.shared.fault.store(!ok, Ordering::Relaxed);
        let latency = self.bridge.processor().latency_samples();
        if latency != self.shared.latency.load(Ordering::Relaxed)
            && !self.shared.restart.swap(true, Ordering::AcqRel)
        {
            self.host.request_callback();
        }
    }
}

impl<'a, P: PluginExport, K: ClapKernel<P::Processor>>
    PluginAudioProcessor<'a, ClapShared, ClapMain<'a>> for ClapAudio<'a, P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    fn activate(
        host: HostAudioProcessorHandle<'a>,
        main: &ClapMain<'a>,
        shared: &'a ClapShared,
        config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let product = shared.product.product();
        let config = ProcessConfig::new(
            config.sample_rate,
            config.max_frames_count as usize,
            MAXIMUM_EVENTS,
            shared.current_layout(),
        )?
        .with_auxiliary_buses(&product.auxiliary_layouts())?
        .with_output_events(if product.notes().output {
            MAXIMUM_EVENTS
        } else {
            0
        });
        let processors = shared
            .processors
            .downcast_ref::<Arc<dyn Instance<P::Processor>>>()
            .ok_or(PluginError::Message(
                "RAVET instance does not match the plug-in",
            ))?;
        let processor = wrap(
            processors.processor(),
            &shared.product,
            crate::notes::NoteOutput::Native,
            shared.parameters.clone(),
        )
        .ok_or(PluginError::Message("denormal flushing is unavailable"))?;
        let note_port = product.notes().input.then_some(0);
        let clap_notes = note_port.filter(|_| product.note_model() != NoteModel::Midi1);
        let clap_note_output = product
            .notes()
            .output
            .then_some(0)
            .filter(|_| product.note_model() == NoteModel::Expressive);
        let bridge = MultiBusBridge::prepare(
            processor,
            config,
            note_port,
            product.notes().output.then_some(0),
        )
        .and_then(|bridge| bridge.with_clap_note_input_port(clap_notes))
        .and_then(|bridge| bridge.with_clap_note_output_port(clap_note_output))
        .map_err(|_| PluginError::Message("RAVET processor rejected activation"))?
        .with_host_precision_conversion(K::F64);
        let sysex_output = product.sysex() && product.notes().output;
        let mut audio = Self {
            host,
            shared,
            bridge,
            events: EventBuffer::with_capacity(MAXIMUM_EVENTS),
            generation: shared.parameters.generation().wrapping_sub(1),
            sysex_input: product.sysex() && product.notes().input,
            generated: EventBuffer::with_capacity(if sysex_output { MAXIMUM_EVENTS } else { 0 }),
            sysex_output: sysex_output.then(SysExOutput::new),
        };
        audio.synchronize();
        shared.restart.store(false, Ordering::Release);
        let latency = audio.bridge.processor().latency_samples();
        shared.latency.store(latency, Ordering::Release);
        if main.reported_latency.swap(latency, Ordering::AcqRel) != latency
            && let Some(host_latency) = main.host.get_extension::<HostLatency>()
        {
            host_latency.changed(&main.host);
        }
        shared.active.store(true, Ordering::Release);
        Ok(audio)
    }
    fn process(
        &mut self,
        process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.synchronize();
        self.events.clear();
        // Like the native table, reject an oversized block with silence rather
        // than grow the event buffer on the audio thread.
        let Some(room) = Self::room(events.input) else {
            ravet_clap::silence(&mut audio);
            self.after_processing(false);
            return Ok(ProcessStatus::Continue);
        };
        self.shared
            .deliver_edits(events.output, &mut self.events, room);
        self.canonicalize(events.input);
        let result = match self.sysex_output.as_mut() {
            Some(sysex) => {
                // Generated events go through the SysEx reassembly first.
                self.generated.clear();
                let result = self.bridge.process(
                    &mut audio,
                    &self.events.as_input(),
                    process.transport,
                    &mut self.generated.as_output(),
                );
                sysex.forward(&self.generated, 0, events.output);
                result
            }
            None => self.bridge.process(
                &mut audio,
                &self.events.as_input(),
                process.transport,
                events.output,
            ),
        };
        // After the processor's own events, at the block's last frame, so the
        // output stays in time order.
        self.shared
            .report_processor_changes(events.output, audio.frames_count().saturating_sub(1));
        self.after_processing(result.as_ref().is_ok_and(|r| r.delivery.reason.is_none()));
        Ok(ProcessStatus::Continue)
    }
    fn reset(&mut self) {
        self.synchronize();
        self.bridge.reset();
    }
    fn deactivate(mut self, _: &ClapMain<'a>) {
        self.bridge.deactivate();
        self.shared.active.store(false, Ordering::Release);
    }
}

impl<P: PluginExport, K: ClapKernel<P::Processor>> PluginAudioProcessorParams
    for ClapAudio<'_, P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    fn flush(&mut self, input: &InputEvents, output: &mut OutputEvents) {
        self.synchronize();
        self.events.clear();
        let Some(room) = Self::room(input) else {
            self.shared.fault.store(true, Ordering::Relaxed);
            return;
        };
        self.shared.deliver_edits(output, &mut self.events, room);
        self.canonicalize(input);
        let result = self.bridge.flush(&self.events.as_input(), output);
        self.shared.report_processor_changes(output, 0);
        self.after_processing(result.as_ref().is_ok_and(|r| r.delivery.reason.is_none()));
    }
}

impl<P: PluginExport, K: ClapKernel<P::Processor>> PluginTailImpl for ClapAudio<'_, P, K>
where
    Wrapped<P::Processor>: Processor<SampleOf<P, K>>,
{
    fn get(&self) -> TailLength {
        match self.bridge.processor().tail() {
            Tail::None => TailLength::Finite(0),
            Tail::Samples(samples) => {
                TailLength::Finite(samples.min(u64::from(u32::MAX - 1)) as u32)
            }
            Tail::Infinite => TailLength::Infinite,
        }
    }
}
