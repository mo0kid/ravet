//! The generic C table behind the VST3, AUv2, AAX and LV2 adapters.
//!
//! [`crate::export_plugin!`] exports `ravet_plugin_v1`, which returns the
//! [`RavetPluginEntryV1`] declared in `include/RavetPlugin.h` (feature
//! `native`). The adapters are written once against that header, so any
//! [`PluginExport`] reaches every format without product-specific C++. The
//! header is the contract; this module implements it:
//!
//! - **Static data.** Product description, per-format identities, layouts and
//!   parameter metadata are built once, on the first call of
//!   `ravet_plugin_v1`, and live as long as the library. An invalid product
//!   has no table (`NULL`).
//! - **Parameters.** Text uses [`crate::text`], the same formatting as CLAP.
//!   Normalization uses the parameter's range (scale and steps).
//! - **Instances.** Each instance owns a [`ParameterCache`], an [`EditQueue`]
//!   for editor edits, and the product's processor wrapped in its
//!   [automation and bypass policies](crate::policy) and denormal flushing.
//!   Host-side changes (`set_value`) and editor edits mark the parameter dirty;
//!   the next `process` delivers dirty values at offset 0, ahead of the host's
//!   events. `load_state` replaces the cache; before its next block the
//!   processor receives every value in a zero-frame block, followed by a reset.
//! - **Processing.** The processor runs at the product's [`Precision`]:
//!   `process` takes f32 host buffers and `process64` (after
//!   `prepare_precision` with 64 host bits) f64 buffers. Where host and
//!   internal precision differ, samples convert while being copied
//!   ([`ravet_native::HostSample`]). Native buses, events and
//!   transport are converted with [`ravet_native`]; host buffers are copied
//!   into prepared scratch, so aliasing hosts are safe. `process` and `reset`
//!   never allocate, lock or block. Host parameter values need not be exactly
//!   representable as `float`: they are clamped and snapped to the parameter's
//!   range, written to the cache, and events for unknown IDs or with nonfinite
//!   values are dropped.
//! - **Faults.** Every function catches panics and returns 2. After a panic,
//!   `process`, `reset` and `timing` return 2 (and `process` silences its
//!   outputs) until the next successful `prepare`, which recreates the
//!   processor; parameter, state and editor calls keep working.
//! - **Editor.** `editor_open` attaches the product's web editor, with the
//!   same editor host as the CLAP export, to the platform's view kind: a Cocoa
//!   `NSView` (`RAVET_PLUGIN_VIEW_COCOA`) on macOS, an `HWND`
//!   (`RAVET_PLUGIN_VIEW_WIN32`) on Windows and an X11 Window
//!   (`RAVET_PLUGIN_VIEW_X11`) on Linux. Other view kinds return 1. The web
//!   view polls the cache itself (every 50 ms); `editor_idle` dispatches
//!   pending GTK work on Linux and does nothing elsewhere.
//!
//! - **Presets.** `presets` lists the product's [factory presets](crate::preset)
//!   with each one's state envelope, encoded once with the static data;
//!   adapters load a preset by passing its envelope to `load_state`.
//! - **Legacy state.** `legacy_state` names the AUv2, AAX and LV2 keys an
//!   earlier version of the product saved state under
//!   ([`IdentityOverrides`](crate::IdentityOverrides)); adapters pass state
//!   found there to `load_state` when RAVET's own key is absent.
//! - **Value names and editor size.** `value_names` lists the names of each
//!   parameter's values ([`Parameter::with_value_names`](crate::Parameter::with_value_names)),
//!   and `editor_size` the editor's size limits and aspect ratio
//!   ([`Editor`](crate::Editor)); adapters fit host sizes with the header's
//!   `ravet_plugin_editor_constrain`, the same rule as
//!   [`Editor::constrain`](crate::Editor::constrain).
//! - **Processor parameter changes.** Values the processor sets for read-only
//!   and processor-editable parameters ([`crate::set_parameter`]) go straight
//!   to the cache during `process`; `take_parameter_changes` returns each
//!   changed parameter once, with its latest value, for the adapter to report
//!   to the host (decision 0312).
//!
//! The processor's zero-frame synchronization blocks discard any events the
//! processor generates in them.
use crate::{
    Category, Kernel, NoteModel, ParameterRole, PluginExport, Precision, ResolvedProduct,
    export::{
        Edit, EditQueue, FnHooks, Instance as ProductInstance, MAXIMUM_STATE_BYTES, ParameterCache,
        load_instance, save_instance,
    },
    policy::{Wrapped, wrap},
};
use ravet_foundation::{
    Event, EventData, ParameterId, ParameterScale, ProcessConfig, ProcessError, ProcessStatus,
    Processor, Sample, Tail, Transport,
};
use ravet_native::{
    HostSample, NativeAudioAdapter, NativePlanarBus, NativeProcessReport, encode_native_events,
};
/// The processor, event and transport records the table shares with
/// `RavetNativeProcessor.h`, `RavetNativeEvent.h` and `RavetNativeTransport.h`.
pub use ravet_native::{
    NativeBusLayoutV1, NativeEventV1, NativeProcessorBusV1, NativeProcessorConfigV1,
    NativeProcessorResultV1, NativeProcessorTimingV1, NativeTransportV1, native_event_kind,
};
use std::{
    cell::UnsafeCell,
    ffi::{CStr, CString, c_char, c_void},
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

/// Table version written to [`RavetPluginEntryV1::version`].
pub const VERSION: u32 = 1;
/// Most events the processor receives in one block: host events plus cached
/// changes. Cached changes that do not fit wait for the next block.
const MAXIMUM_EVENTS: usize = 1024;
// Synchronization sends every parameter in one block of MAXIMUM_EVENTS events.
const _: () = assert!(crate::MAXIMUM_PARAMETERS <= MAXIMUM_EVENTS);

/// `RavetPluginCategoryV1`.
pub mod category {
    pub const EFFECT: u32 = 0;
    pub const INSTRUMENT: u32 = 1;
    pub const MIDI_EFFECT: u32 = 2;
}
/// `RavetPluginParameterFlagsV1`.
pub mod parameter_flags {
    pub const AUTOMATABLE: u32 = 1;
    pub const BYPASS: u32 = 2;
    pub const READ_ONLY: u32 = 4;
    pub const HIDDEN: u32 = 8;
    pub const STEPPED: u32 = 16;
    /// The processor may change the parameter itself (decision 0312).
    pub const PROCESSOR_EDITABLE: u32 = 32;
}
/// `RavetPluginEditKindV1`.
pub mod edit_kind {
    pub const BEGIN: u32 = 0;
    pub const VALUE: u32 = 1;
    pub const END: u32 = 2;
}
/// `RavetPluginViewKindV1`.
pub mod view_kind {
    pub const COCOA: u32 = 1;
    pub const WIN32: u32 = 2;
    pub const X11: u32 = 3;
}

/// The view kind `editor_open` accepts on this platform.
pub const PLATFORM_VIEW_KIND: u32 = if cfg!(target_os = "macos") {
    view_kind::COCOA
} else if cfg!(target_os = "windows") {
    view_kind::WIN32
} else {
    view_kind::X11
};

/// `RavetPluginLayoutV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RavetPluginLayoutV1 {
    pub inputs: u32,
    pub outputs: u32,
    pub aax_type_id: u32,
    pub reserved: u32,
}

/// `RavetPluginAuxiliaryBusV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginAuxiliaryBusV1 {
    pub name: *const c_char,
    pub inputs: u32,
    pub outputs: u32,
}

/// Most buses a native block carries: the main bus and sixty-four auxiliaries.
const MAXIMUM_BUSES: usize = 1 + ravet_foundation::MAXIMUM_AUXILIARY_BUSES;

/// `RavetPluginProductV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginProductV1 {
    pub name: *const c_char,
    pub vendor: *const c_char,
    pub version: *const c_char,
    pub plugin_id: *const c_char,
    pub url: *const c_char,
    pub category: u32,
    pub note_input: u32,
    pub note_output: u32,
    pub layout_count: u32,
    pub layouts: *const RavetPluginLayoutV1,
    pub auxiliary_count: u32,
    pub auxiliaries: *const RavetPluginAuxiliaryBusV1,
    pub parameter_count: u32,
    pub bypass_index: i32,
    pub clap_id: *const c_char,
    pub vst3_processor_cid: [u32; 4],
    pub vst3_controller_cid: [u32; 4],
    pub au_type: u32,
    pub au_subtype: u32,
    pub au_manufacturer: u32,
    pub aax_manufacturer: u32,
    pub aax_product: u32,
    pub lv2_uri: *const c_char,
    pub editor_width: u32,
    pub editor_height: u32,
    pub editor_resizable: u32,
    /// [`precision`]: the processor's internal precision. Formerly reserved
    /// (zero, which is f32).
    pub precision: u32,
}

/// `RavetPluginNotesV1`: the product's note model and MPE zones.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RavetPluginNotesV1 {
    /// [`note_model`] code.
    pub model: u32,
    pub raw_midi: u32,
    pub lower_members: u32,
    pub upper_members: u32,
    pub member_bend_range: u32,
    pub master_bend_range: u32,
    /// 1 when the note ports carry SysEx as `RAVET_NATIVE_UMP` SysEx7 packets.
    pub sysex: u32,
}

/// `RavetPluginPresetV1`: one factory preset. Strings and the envelope live
/// as long as the library.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginPresetV1 {
    pub name: *const c_char,
    /// `""` when the preset has no category.
    pub category: *const c_char,
    pub tag_count: u32,
    pub state_length: u32,
    /// `tag_count` tags; null when there are none.
    pub tags: *const *const c_char,
    /// The preset's state envelope, for `load_state`.
    pub state: *const u8,
}

/// `RavetPluginPresetsV1`: the product's factory presets, in host order.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginPresetsV1 {
    pub count: u32,
    pub reserved: u32,
    /// `count` records; null when there are none.
    pub presets: *const RavetPluginPresetV1,
}

/// `RavetPluginLegacyStateV1`: where an earlier version of the product saved
/// state, for adapters to read when RAVET's own key is absent.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginLegacyStateV1 {
    /// AUv2 `ClassInfo` key; `""` when none.
    pub au_key: *const c_char,
    /// LV2 state property URI; `""` when none.
    pub lv2_key: *const c_char,
    /// AAX chunk ID; 0 when none.
    pub aax_chunk_id: u32,
    pub reserved: u32,
}

/// `RavetPluginValueNamesV1`: the names of one parameter's values.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginValueNamesV1 {
    /// 0, or the parameter's steps + 1.
    pub name_count: u32,
    pub reserved: u32,
    /// `name_count` names, lowest value first; null when there are none.
    pub names: *const *const c_char,
}

/// `RavetPluginEditorSizeV1`: the sizes a resizable editor accepts.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RavetPluginEditorSizeV1 {
    pub minimum_width: u32,
    pub minimum_height: u32,
    pub maximum_width: u32,
    pub maximum_height: u32,
    /// 1 when resizing keeps the editor's width-to-height ratio.
    pub keep_aspect_ratio: u32,
    pub reserved: u32,
}

/// `RavetPluginNoteOutputV1` codes for `set_note_output`.
pub mod note_output {
    pub const MIDI1: u32 = 0;
    pub const NOTE_EVENTS: u32 = 1;
    pub const UMP: u32 = 2;
}

/// `RavetPluginNoteModelV1` codes.
pub mod note_model {
    pub const MIDI1: u32 = 0;
    pub const EXPRESSIVE: u32 = 1;
    pub const MIDI2: u32 = 2;
}

/// `RavetPluginParameterV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct RavetPluginParameterV1 {
    pub id: u32,
    pub flags: u32,
    pub scale: u32,
    pub steps: u32,
    pub minimum: f64,
    pub maximum: f64,
    pub default_value: f64,
    pub key: *const c_char,
    pub name: *const c_char,
    pub unit: *const c_char,
}

/// `RavetPluginEditV1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RavetPluginEditV1 {
    pub kind: u32,
    pub index: u32,
    pub value: f64,
}

/// `RavetPluginEntryV1`: the table returned by `ravet_plugin_v1`. See
/// `include/RavetPlugin.h` for each function's contract.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RavetPluginEntryV1 {
    pub version: u32,
    pub byte_size: u32,
    pub product: *const RavetPluginProductV1,
    pub parameter: unsafe extern "C" fn(u32, *mut RavetPluginParameterV1) -> i32,
    pub parameter_index: extern "C" fn(u32) -> i32,
    pub value_to_text: unsafe extern "C" fn(u32, f64, *mut c_char, u32) -> i32,
    pub text_to_value: unsafe extern "C" fn(u32, *const c_char, *mut f64) -> i32,
    pub normalize: unsafe extern "C" fn(u32, f64, *mut f64) -> i32,
    pub denormalize: unsafe extern "C" fn(u32, f64, *mut f64) -> i32,
    pub create: extern "C" fn() -> *mut c_void,
    pub destroy: unsafe extern "C" fn(*mut c_void),
    pub get_value: unsafe extern "C" fn(*const c_void, u32) -> f64,
    pub set_value: unsafe extern "C" fn(*mut c_void, u32, f64) -> i32,
    pub save_state: unsafe extern "C" fn(*mut c_void, *mut u8, u32, *mut u32) -> i32,
    pub load_state: unsafe extern "C" fn(*mut c_void, *const u8, u32) -> i32,
    pub prepare: unsafe extern "C" fn(*mut c_void, *const NativeProcessorConfigV1) -> i32,
    #[allow(clippy::type_complexity)]
    pub process: unsafe extern "C" fn(
        *mut c_void,
        *const NativeProcessorBusV1,
        u32,
        u32,
        *const NativeEventV1,
        u32,
        *const NativeTransportV1,
        *mut NativeEventV1,
        u32,
        *mut NativeProcessorResultV1,
    ) -> i32,
    pub reset: unsafe extern "C" fn(*mut c_void) -> i32,
    pub deactivate: unsafe extern "C" fn(*mut c_void) -> i32,
    pub timing: unsafe extern "C" fn(*mut c_void, *mut NativeProcessorTimingV1) -> i32,
    pub latency_changed: unsafe extern "C" fn(*mut c_void) -> u32,
    pub take_edits: unsafe extern "C" fn(*mut c_void, *mut RavetPluginEditV1, u32) -> u32,
    pub editor_open: unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32, u32) -> i32,
    pub editor_resize: unsafe extern "C" fn(*mut c_void, u32, u32) -> i32,
    pub editor_close: unsafe extern "C" fn(*mut c_void),
    pub editor_idle: unsafe extern "C" fn(*mut c_void),
    pub prepare_precision:
        unsafe extern "C" fn(*mut c_void, *const NativeProcessorConfigV1, u32) -> i32,
    #[allow(clippy::type_complexity)]
    pub process64: unsafe extern "C" fn(
        *mut c_void,
        *const NativeProcessorBusV1,
        u32,
        u32,
        *const NativeEventV1,
        u32,
        *const NativeTransportV1,
        *mut NativeEventV1,
        u32,
        *mut NativeProcessorResultV1,
    ) -> i32,
    /// The note model; added in 0.2.0, after `process64`.
    pub notes: *const RavetPluginNotesV1,
    /// Where generated note events go ([`note_output`] codes); added in 0.2.0.
    pub set_note_output: unsafe extern "C" fn(*mut c_void, u32) -> i32,
    /// The factory presets; added in 0.2.0, after `set_note_output`. Never null.
    pub presets: *const RavetPluginPresetsV1,
    /// Legacy state keys; added in 0.2.0, after `presets`. Never null.
    pub legacy_state: *const RavetPluginLegacyStateV1,
    /// One record per parameter; added in 0.2.0, after `legacy_state`. Null
    /// only without parameters.
    pub value_names: *const RavetPluginValueNamesV1,
    /// Editor size limits; added in 0.2.0, after `value_names`. Never null.
    pub editor_size: *const RavetPluginEditorSizeV1,
    /// Parameters the processor changed (decision 0312); added in 0.2.0,
    /// after `editor_size`.
    pub take_parameter_changes:
        unsafe extern "C" fn(*mut c_void, *mut RavetPluginEditV1, u32) -> u32,
}

/// `RavetPluginPrecisionV1`: the product's internal processing precision.
pub mod precision {
    pub const F32: u32 = 0;
    pub const F64: u32 = 1;
    pub const BOTH: u32 = 2;
}

/// Prepared native scratch in the processor's internal precision.
#[doc(hidden)]
pub struct Engine(EngineKind);

enum EngineKind {
    F32(NativeAudioAdapter<f32>),
    F64(NativeAudioAdapter<f64>),
}

impl Engine {
    fn configuration(&self) -> ProcessConfig {
        match &self.0 {
            EngineKind::F32(adapter) => adapter.configuration(),
            EngineKind::F64(adapter) => adapter.configuration(),
        }
    }
    fn is_poisoned(&self) -> bool {
        match &self.0 {
            EngineKind::F32(adapter) => adapter.is_poisoned(),
            EngineKind::F64(adapter) => adapter.is_poisoned(),
        }
    }
}

/// A report for a block the selected kernel cannot run.
fn unsupported<'a>() -> NativeProcessReport<'a> {
    NativeProcessReport {
        status: ProcessStatus::Fault(ProcessError::BackendFailure),
        events: &[],
    }
}

/// Host sample precisions the table accepts.
#[doc(hidden)]
pub trait NativeHostSample: HostSample<f32> + HostSample<f64> {
    const F64: bool;
}
impl NativeHostSample for f32 {
    const F64: bool = false;
}
impl NativeHostSample for f64 {
    const F64: bool = true;
}

/// The processing path of one export precision ([`Kernel`]). Implemented by
/// RAVET for each [`Precision`]; not intended for direct use.
#[doc(hidden)]
pub trait NativeKernel<P>: 'static {
    /// The internal precision (`true` for f64) for host buffers of the given
    /// precision, or `None` when the product cannot process them.
    fn internal_f64(host_f64: bool) -> Option<bool>;
    /// Prepare `processor` at the internal precision.
    fn prepare(processor: &mut Wrapped<P>, config: ProcessConfig, f64: bool) -> Option<Engine>;
    /// Process host buffers of precision `H` with the prepared engine.
    ///
    /// # Safety
    /// As for [`NativeAudioAdapter::process_native_from`].
    unsafe fn process<'e, H: NativeHostSample>(
        engine: &'e mut Engine,
        processor: &mut Wrapped<P>,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'e>;
    fn reset(engine: &mut Engine, processor: &mut Wrapped<P>) -> Result<(), ProcessError>;
    fn deactivate(processor: &mut Wrapped<P>, f64: bool);
    fn latency(processor: &Wrapped<P>, f64: bool) -> u32;
    fn tail(processor: &Wrapped<P>, f64: bool) -> Tail;
}

/// Kernel methods for internal precision `S`.
macro_rules! precision_methods {
    ($s:ty, $variant:ident) => {
        fn prepare_at(processor: &mut Wrapped<P>, config: ProcessConfig) -> Option<Engine> {
            NativeAudioAdapter::<$s>::prepare(processor, config)
                .ok()
                .map(|adapter| Engine(EngineKind::$variant(adapter)))
        }
    };
}

/// f32 internal processing.
struct At32;
/// f64 internal processing.
struct At64;

trait AtPrecision<P> {
    fn prepare_at(processor: &mut Wrapped<P>, config: ProcessConfig) -> Option<Engine>;
}
impl<P> AtPrecision<P> for At32
where
    Wrapped<P>: Processor<f32>,
{
    precision_methods!(f32, F32);
}
impl<P> AtPrecision<P> for At64
where
    Wrapped<P>: Processor<f64>,
{
    precision_methods!(f64, F64);
}

/// Run one block on a prepared engine of precision `S`.
///
/// # Safety
/// As for [`NativeAudioAdapter::process_native_from`].
unsafe fn process_at<'e, S: Sample, H: HostSample<S>, P: Processor<S>>(
    adapter: &'e mut NativeAudioAdapter<S>,
    processor: &mut P,
    buses: &[NativePlanarBus<H>],
    frames: usize,
    events: &[Event],
    transport: Transport,
) -> NativeProcessReport<'e> {
    // SAFETY: forwarded under this function's contract.
    unsafe { adapter.process_native_from(processor, buses, frames, events, transport) }
}

fn tail_of<S: Sample, P: Processor<S>>(processor: &P) -> Tail {
    processor.tail()
}
fn latency_of<S: Sample, P: Processor<S>>(processor: &P) -> u32 {
    processor.latency_samples()
}
fn deactivate_at<S: Sample, P: Processor<S>>(processor: &mut P) {
    processor.deactivate();
}

impl<P: Processor<f32>> NativeKernel<P> for Kernel<0> {
    fn internal_f64(host_f64: bool) -> Option<bool> {
        (!host_f64).then_some(false)
    }
    fn prepare(processor: &mut Wrapped<P>, config: ProcessConfig, f64: bool) -> Option<Engine> {
        if f64 {
            return None;
        }
        At32::prepare_at(processor, config)
    }
    unsafe fn process<'e, H: NativeHostSample>(
        engine: &'e mut Engine,
        processor: &mut Wrapped<P>,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'e> {
        match &mut engine.0 {
            // SAFETY: forwarded under this function's contract.
            EngineKind::F32(adapter) => unsafe {
                process_at(adapter, processor, buses, frames, events, transport)
            },
            EngineKind::F64(_) => unsupported(),
        }
    }
    fn reset(engine: &mut Engine, processor: &mut Wrapped<P>) -> Result<(), ProcessError> {
        match &mut engine.0 {
            EngineKind::F32(adapter) => adapter.reset(processor),
            EngineKind::F64(_) => Err(ProcessError::BackendFailure),
        }
    }
    fn deactivate(processor: &mut Wrapped<P>, _: bool) {
        deactivate_at::<f32, _>(processor);
    }
    fn latency(processor: &Wrapped<P>, _: bool) -> u32 {
        latency_of::<f32, _>(processor)
    }
    fn tail(processor: &Wrapped<P>, _: bool) -> Tail {
        tail_of::<f32, _>(processor)
    }
}

impl<P: Processor<f64>> NativeKernel<P> for Kernel<1> {
    fn internal_f64(_: bool) -> Option<bool> {
        Some(true)
    }
    fn prepare(processor: &mut Wrapped<P>, config: ProcessConfig, f64: bool) -> Option<Engine> {
        if !f64 {
            return None;
        }
        At64::prepare_at(processor, config)
    }
    unsafe fn process<'e, H: NativeHostSample>(
        engine: &'e mut Engine,
        processor: &mut Wrapped<P>,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'e> {
        match &mut engine.0 {
            // SAFETY: forwarded under this function's contract.
            EngineKind::F64(adapter) => unsafe {
                process_at(adapter, processor, buses, frames, events, transport)
            },
            EngineKind::F32(_) => unsupported(),
        }
    }
    fn reset(engine: &mut Engine, processor: &mut Wrapped<P>) -> Result<(), ProcessError> {
        match &mut engine.0 {
            EngineKind::F64(adapter) => adapter.reset(processor),
            EngineKind::F32(_) => Err(ProcessError::BackendFailure),
        }
    }
    fn deactivate(processor: &mut Wrapped<P>, _: bool) {
        deactivate_at::<f64, _>(processor);
    }
    fn latency(processor: &Wrapped<P>, _: bool) -> u32 {
        latency_of::<f64, _>(processor)
    }
    fn tail(processor: &Wrapped<P>, _: bool) -> Tail {
        tail_of::<f64, _>(processor)
    }
}

impl<P: Processor<f32> + Processor<f64>> NativeKernel<P> for Kernel<2> {
    fn internal_f64(host_f64: bool) -> Option<bool> {
        Some(host_f64)
    }
    fn prepare(processor: &mut Wrapped<P>, config: ProcessConfig, f64: bool) -> Option<Engine> {
        if f64 {
            At64::prepare_at(processor, config)
        } else {
            At32::prepare_at(processor, config)
        }
    }
    unsafe fn process<'e, H: NativeHostSample>(
        engine: &'e mut Engine,
        processor: &mut Wrapped<P>,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'e> {
        // SAFETY: forwarded under this function's contract.
        unsafe {
            match &mut engine.0 {
                EngineKind::F32(adapter) => {
                    process_at(adapter, processor, buses, frames, events, transport)
                }
                EngineKind::F64(adapter) => {
                    process_at(adapter, processor, buses, frames, events, transport)
                }
            }
        }
    }
    fn reset(engine: &mut Engine, processor: &mut Wrapped<P>) -> Result<(), ProcessError> {
        match &mut engine.0 {
            EngineKind::F32(adapter) => adapter.reset(processor),
            EngineKind::F64(adapter) => adapter.reset(processor),
        }
    }
    fn deactivate(processor: &mut Wrapped<P>, f64: bool) {
        if f64 {
            deactivate_at::<f64, _>(processor);
        } else {
            deactivate_at::<f32, _>(processor);
        }
    }
    fn latency(processor: &Wrapped<P>, f64: bool) -> u32 {
        if f64 {
            latency_of::<f64, _>(processor)
        } else {
            latency_of::<f32, _>(processor)
        }
    }
    fn tail(processor: &Wrapped<P>, f64: bool) -> Tail {
        if f64 {
            tail_of::<f64, _>(processor)
        } else {
            tail_of::<f32, _>(processor)
        }
    }
}

/// Connects an export to its static table data. Implemented by
/// [`crate::export_plugin!`]; not intended for direct use.
#[doc(hidden)]
pub trait NativeExport: 'static {
    type Plugin: PluginExport;
    /// The processing path selected by the product's [`Precision`].
    type Kernel: NativeKernel<<Self::Plugin as PluginExport>::Processor>;
    /// The export's static data, built once; `None` for an invalid product.
    fn statics() -> Option<&'static NativeStatics>;
}

/// Static data of one export: the resolved product and the C records that
/// point into it. Built once and never freed.
#[doc(hidden)]
pub struct NativeStatics {
    product: ResolvedProduct<'static>,
    /// (host ID, declaration index), sorted by ID.
    ids: Vec<(u32, u32)>,
    _strings: Vec<CString>,
    parameters: Vec<RavetPluginParameterV1>,
    _layouts: Vec<RavetPluginLayoutV1>,
    _auxiliaries: Vec<RavetPluginAuxiliaryBusV1>,
    record: Box<RavetPluginProductV1>,
    _notes: Box<RavetPluginNotesV1>,
    /// Preset envelopes and tag arrays the preset records point into.
    _preset_states: Vec<Vec<u8>>,
    _preset_tags: Vec<Vec<*const c_char>>,
    _preset_records: Vec<RavetPluginPresetV1>,
    _presets: Box<RavetPluginPresetsV1>,
    _legacy_state: Box<RavetPluginLegacyStateV1>,
    _value_name_lists: Vec<Vec<*const c_char>>,
    _value_names: Vec<RavetPluginValueNamesV1>,
    _editor_size: Box<RavetPluginEditorSizeV1>,
    entry: Box<RavetPluginEntryV1>,
}

// SAFETY: the raw pointers point into immutable heap data owned by the same
// value (C strings, layouts, the boxed product record), which is never mutated
// or freed while shared.
#[allow(unsafe_code)]
unsafe impl Send for NativeStatics {}
// SAFETY: as for `Send`: shared access only reads immutable data.
#[allow(unsafe_code)]
unsafe impl Sync for NativeStatics {}

fn four_cc(code: [u8; 4]) -> u32 {
    u32::from_be_bytes(code)
}

impl NativeStatics {
    /// Build the static data of export `H`. Allocates; called once.
    pub fn new<H: NativeExport>() -> Option<Self> {
        let product = H::Plugin::PRODUCT.resolve().ok()?;
        let description = *product.product();
        let identities = product.identities().clone();
        let mut strings = Vec::new();
        let mut string = |text: &str| -> Option<*const c_char> {
            let owned = CString::new(text).ok()?;
            let pointer = owned.as_ptr();
            strings.push(owned);
            Some(pointer)
        };
        let parameters = description
            .parameters()
            .iter()
            .zip(product.parameter_ids())
            .map(|(parameter, id)| {
                let range = parameter.range();
                let mut flags = 0;
                if parameter.is_automatable() {
                    flags |= parameter_flags::AUTOMATABLE;
                }
                if parameter.role() == ParameterRole::Bypass {
                    flags |= parameter_flags::BYPASS;
                }
                if parameter.is_read_only() {
                    flags |= parameter_flags::READ_ONLY;
                }
                if parameter.is_hidden() {
                    flags |= parameter_flags::HIDDEN;
                }
                if parameter.is_processor_editable() {
                    flags |= parameter_flags::PROCESSOR_EDITABLE;
                }
                if range.intervals().is_some() {
                    flags |= parameter_flags::STEPPED;
                }
                Some(RavetPluginParameterV1 {
                    id: id.0,
                    flags,
                    scale: u32::from(range.scale() == ParameterScale::Logarithmic),
                    steps: range.intervals().map_or(0, u32::from),
                    minimum: f64::from(range.minimum()),
                    maximum: f64::from(range.maximum()),
                    default_value: f64::from(parameter.default()),
                    key: string(parameter.key())?,
                    name: string(parameter.name())?,
                    unit: string(parameter.unit())?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let layouts: Vec<_> = identities
            .aax_types
            .iter()
            .map(|(layout, aax_type_id)| RavetPluginLayoutV1 {
                inputs: layout.input_channels() as u32,
                outputs: layout.output_channels() as u32,
                aax_type_id: *aax_type_id,
                reserved: 0,
            })
            .collect();
        let auxiliaries = description
            .auxiliary_buses()
            .iter()
            .map(|bus| {
                Some(RavetPluginAuxiliaryBusV1 {
                    name: string(bus.name)?,
                    inputs: bus.inputs as u32,
                    outputs: bus.outputs as u32,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        // Without the `editor` feature no editor is offered, so adapters see 0 x 0.
        let editor = description.editor().filter(|_| cfg!(feature = "editor"));
        let record = Box::new(RavetPluginProductV1 {
            name: string(description.name())?,
            vendor: string(description.vendor())?,
            version: string(description.version())?,
            plugin_id: string(description.plugin_id())?,
            url: string(description.url())?,
            category: match description.category() {
                Category::Effect => category::EFFECT,
                Category::Instrument => category::INSTRUMENT,
                Category::MidiEffect => category::MIDI_EFFECT,
            },
            note_input: u32::from(description.notes().input),
            note_output: u32::from(description.notes().output),
            layout_count: layouts.len() as u32,
            layouts: layouts.as_ptr(),
            auxiliary_count: auxiliaries.len() as u32,
            auxiliaries: if auxiliaries.is_empty() {
                ptr::null()
            } else {
                auxiliaries.as_ptr()
            },
            parameter_count: parameters.len() as u32,
            bypass_index: product.bypass_index().map_or(-1, |index| index as i32),
            clap_id: string(&identities.clap_id)?,
            vst3_processor_cid: identities.vst3_processor,
            vst3_controller_cid: identities.vst3_controller,
            au_type: four_cc(identities.au_type),
            au_subtype: four_cc(identities.au_subtype),
            au_manufacturer: four_cc(identities.au_manufacturer),
            aax_manufacturer: identities.aax_manufacturer,
            aax_product: identities.aax_product,
            lv2_uri: string(&identities.lv2_uri)?,
            editor_width: editor.map_or(0, |editor| editor.width),
            editor_height: editor.map_or(0, |editor| editor.height),
            editor_resizable: u32::from(editor.is_some_and(|editor| editor.resizable)),
            precision: match description.precision() {
                Precision::F32 => precision::F32,
                Precision::F64 => precision::F64,
                Precision::Both => precision::BOTH,
            },
        });
        let zones = description.mpe();
        let notes = Box::new(RavetPluginNotesV1 {
            model: match description.note_model() {
                NoteModel::Midi1 => note_model::MIDI1,
                NoteModel::Expressive => note_model::EXPRESSIVE,
                NoteModel::Midi2 => note_model::MIDI2,
            },
            raw_midi: u32::from(description.raw_midi()),
            lower_members: zones.lower_members.into(),
            upper_members: zones.upper_members.into(),
            member_bend_range: zones.member_bend_range.into(),
            master_bend_range: zones.master_bend_range.into(),
            sysex: u32::from(description.sysex()),
        });
        let preset_states = (0..description.presets().len())
            .map(|index| product.preset_state(index))
            .collect::<Option<Vec<_>>>()?;
        let preset_tags = description
            .presets()
            .iter()
            .map(|preset| preset.tags.iter().map(|tag| string(tag)).collect())
            .collect::<Option<Vec<Vec<_>>>>()?;
        let preset_records = description
            .presets()
            .iter()
            .zip(&preset_states)
            .zip(&preset_tags)
            .map(|((preset, bytes), tags)| {
                Some(RavetPluginPresetV1 {
                    name: string(preset.name)?,
                    category: string(preset.category)?,
                    tag_count: tags.len() as u32,
                    state_length: u32::try_from(bytes.len()).ok()?,
                    tags: if tags.is_empty() {
                        ptr::null()
                    } else {
                        tags.as_ptr()
                    },
                    state: bytes.as_ptr(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let presets = Box::new(RavetPluginPresetsV1 {
            count: preset_records.len() as u32,
            reserved: 0,
            presets: if preset_records.is_empty() {
                ptr::null()
            } else {
                preset_records.as_ptr()
            },
        });
        let legacy_state = Box::new(RavetPluginLegacyStateV1 {
            au_key: string(identities.legacy_au_state_key.as_deref().unwrap_or(""))?,
            lv2_key: string(identities.legacy_lv2_state_key.as_deref().unwrap_or(""))?,
            aax_chunk_id: identities.legacy_aax_state_chunk.unwrap_or(0),
            reserved: 0,
        });
        let value_name_lists = description
            .parameters()
            .iter()
            .map(|parameter| {
                parameter
                    .value_names()
                    .iter()
                    .map(|name| string(name))
                    .collect()
            })
            .collect::<Option<Vec<Vec<_>>>>()?;
        let value_names: Vec<_> = value_name_lists
            .iter()
            .map(|names| RavetPluginValueNamesV1 {
                name_count: names.len() as u32,
                reserved: 0,
                names: if names.is_empty() {
                    ptr::null()
                } else {
                    names.as_ptr()
                },
            })
            .collect();
        let editor_size = Box::new(editor.map_or_else(
            RavetPluginEditorSizeV1::default,
            |editor| {
                let (minimum, maximum) = (editor.minimum(), editor.maximum());
                RavetPluginEditorSizeV1 {
                    minimum_width: minimum.0,
                    minimum_height: minimum.1,
                    maximum_width: maximum.0,
                    maximum_height: maximum.1,
                    keep_aspect_ratio: u32::from(editor.resizable && editor.keep_aspect_ratio),
                    reserved: 0,
                }
            },
        ));
        let mut entry = Box::new(Table::<H>::ENTRY);
        entry.product = &*record;
        entry.notes = &*notes;
        entry.presets = &*presets;
        entry.legacy_state = &*legacy_state;
        entry.value_names = if value_names.is_empty() {
            ptr::null()
        } else {
            value_names.as_ptr()
        };
        entry.editor_size = &*editor_size;
        let mut ids: Vec<_> = product
            .parameter_ids()
            .iter()
            .enumerate()
            .map(|(index, id)| (id.0, index as u32))
            .collect();
        ids.sort_unstable();
        Some(Self {
            product,
            ids,
            _strings: strings,
            parameters,
            _layouts: layouts,
            _auxiliaries: auxiliaries,
            record,
            _notes: notes,
            _preset_states: preset_states,
            _preset_tags: preset_tags,
            _preset_records: preset_records,
            _presets: presets,
            _legacy_state: legacy_state,
            _value_name_lists: value_name_lists,
            _value_names: value_names,
            _editor_size: editor_size,
            entry,
        })
    }
    /// The resolved product.
    pub fn product(&self) -> &ResolvedProduct<'static> {
        &self.product
    }
    /// The C product record.
    pub fn record(&self) -> &RavetPluginProductV1 {
        &self.record
    }
    /// The table.
    pub fn entry(&self) -> &RavetPluginEntryV1 {
        &self.entry
    }
    fn index(&self, id: u32) -> Option<usize> {
        self.ids
            .binary_search_by_key(&id, |(candidate, _)| *candidate)
            .ok()
            .map(|position| self.ids[position].1 as usize)
    }
}

/// The table of export `H`, or null for an invalid product. Used by
/// `ravet_plugin_v1`.
#[doc(hidden)]
pub fn entry<H: NativeExport>() -> *const RavetPluginEntryV1 {
    catch_unwind(|| H::statics().map_or(ptr::null(), |statics| &*statics.entry as *const _))
        .unwrap_or(ptr::null())
}

/// State shared by every thread of one instance (and its editor).
struct Shared {
    statics: &'static NativeStatics,
    /// Shared with the processor's [`crate::ParameterOutput`] layer.
    parameters: Arc<ParameterCache>,
    edits: EditQueue,
    /// One bit per parameter whose cached value the processor has not received.
    dirty: Box<[AtomicU64]>,
    /// A panic happened; processing calls fail until the next prepare.
    fault: AtomicBool,
    /// Latency of the prepared processor after its latest block.
    latency: AtomicU32,
    /// Latency last read with `timing`.
    reported: AtomicU32,
}

impl Shared {
    fn mark(&self, index: usize) {
        self.dirty[index / 64].fetch_or(1 << (index % 64), Ordering::AcqRel);
    }
    fn clear_dirty(&self) {
        for word in self.dirty.iter() {
            word.store(0, Ordering::Release);
        }
    }
    fn product(&self) -> &ResolvedProduct<'static> {
        &self.statics.product
    }
}

/// The prepared side of an instance, owned by the audio thread.
struct Prepared {
    engine: Engine,
    /// Host buffers are f64 (`process64`) rather than f32 (`process`).
    host_f64: bool,
    /// Events for the processor; always [`MAXIMUM_EVENTS`] long.
    events: Vec<Event>,
    /// Cache generation the processor last received in full.
    generation: u64,
    /// Host limits from the native configuration.
    host_events: usize,
    output_events: usize,
    /// Prepared (inputs, outputs) of the main bus and each auxiliary bus.
    layouts: [(u32, u32); MAXIMUM_BUSES],
    bus_count: usize,
}

struct AudioSide<P> {
    /// `None` after a panic until the next prepare recreates it.
    processor: Option<Wrapped<P>>,
    prepared: Option<Prepared>,
    /// Internal precision of the latest preparation (`true` for f64).
    f64: bool,
    /// Where generated note events go (`set_note_output`).
    note_output: crate::notes::NoteOutput,
}

struct Instance<P: PluginExport> {
    shared: Arc<Shared>,
    /// The product side of the instance, which creates its processors.
    product: Arc<dyn ProductInstance<P::Processor>>,
    /// State encoded by a size query, returned by the next `save_state` copy so
    /// the two calls agree even when the product's extra state changes between
    /// them. MAIN only; the mutex only makes the type `Sync`.
    saved: std::sync::Mutex<Option<Vec<u8>>>,
    /// Audio-thread state; touched by prepare/deactivate/timing only while
    /// processing is stopped, as the header requires.
    audio: UnsafeCell<AudioSide<P::Processor>>,
    /// Main-thread editor.
    #[cfg(all(
        feature = "editor",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ))]
    editor: UnsafeCell<Option<crate::editor_host::EditorHost<'static>>>,
}

/// The editor side of an instance: editor values become dirty parameters.
#[cfg(all(
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
struct NativeTarget {
    shared: Arc<Shared>,
    instance: Arc<dyn crate::InstanceState>,
}

#[cfg(all(
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
impl crate::editor_host::EditorTarget for NativeTarget {
    fn product(&self) -> &ResolvedProduct<'static> {
        self.shared.product()
    }
    fn parameters(&self) -> &ParameterCache {
        &self.shared.parameters
    }
    fn edit_queue(&self) -> &EditQueue {
        &self.shared.edits
    }
    fn editor_session(&self) -> Option<Box<dyn crate::EditorSession>> {
        self.instance.editor_session()
    }
    fn queued(&self, edits: &[Edit]) {
        for edit in edits {
            if let Edit::Value(index, _) = edit {
                self.shared.mark(*index);
            }
        }
    }
}

fn aligned<T>(pointer: *const T) -> bool {
    (pointer as usize).is_multiple_of(align_of::<T>())
}

/// Silence the declared outputs of valid buses after a rejected block.
///
/// # Safety
/// As for `process`: nonnull, aligned pointers must be valid for the declared
/// channels and frames.
#[allow(unsafe_code)]
unsafe fn silence<S: Sample>(buses: &[NativePlanarBus<S>], frames: usize) {
    if frames == 0 || frames > 65536 {
        return;
    }
    for bus in buses {
        if bus.output_channels > 64 || bus.outputs.is_null() || !aligned(bus.outputs) {
            continue;
        }
        for channel in 0..bus.output_channels as usize {
            // SAFETY: the caller guarantees the pointer array covers the channels.
            let output = unsafe { *bus.outputs.add(channel) };
            if !output.is_null() && aligned(output) {
                // SAFETY: the caller guarantees the channel covers `frames`.
                unsafe { slice::from_raw_parts_mut(output, frames) }.fill(S::default());
            }
        }
    }
}

/// The extern functions of export `H`.
struct Table<H>(PhantomData<fn() -> H>);

type Plugin<H> = <H as NativeExport>::Plugin;
type ProcessorOf<H> = <Plugin<H> as PluginExport>::Processor;
type KernelOf<H> = <H as NativeExport>::Kernel;

#[allow(unsafe_code)]
impl<H: NativeExport> Table<H> {
    const ENTRY: RavetPluginEntryV1 = RavetPluginEntryV1 {
        version: VERSION,
        byte_size: size_of::<RavetPluginEntryV1>() as u32,
        product: ptr::null(),
        parameter: Self::parameter,
        parameter_index: Self::parameter_index,
        value_to_text: Self::value_to_text,
        text_to_value: Self::text_to_value,
        normalize: Self::normalize,
        denormalize: Self::denormalize,
        create: Self::create,
        destroy: Self::destroy,
        get_value: Self::get_value,
        set_value: Self::set_value,
        save_state: Self::save_state,
        load_state: Self::load_state,
        prepare: Self::prepare,
        process: Self::process,
        reset: Self::reset,
        deactivate: Self::deactivate,
        timing: Self::timing,
        latency_changed: Self::latency_changed,
        take_edits: Self::take_edits,
        editor_open: Self::editor_open,
        editor_resize: Self::editor_resize,
        editor_close: Self::editor_close,
        editor_idle: Self::editor_idle,
        prepare_precision: Self::prepare_precision,
        process64: Self::process64,
        notes: ptr::null(),
        set_note_output: Self::set_note_output,
        presets: ptr::null(),
        legacy_state: ptr::null(),
        value_names: ptr::null(),
        editor_size: ptr::null(),
        take_parameter_changes: Self::take_parameter_changes,
    };

    /// Run a static (instance-free) function, returning 2 on panic.
    fn guard_static(operation: impl FnOnce(&'static NativeStatics) -> i32) -> i32 {
        catch_unwind(AssertUnwindSafe(|| match H::statics() {
            Some(statics) => operation(statics),
            None => 1,
        }))
        .unwrap_or(2)
    }

    /// Run an instance function; a panic faults the instance and returns `panicked`.
    fn guard<R>(
        instance: *const c_void,
        rejected: R,
        panicked: R,
        operation: impl FnOnce(&Instance<Plugin<H>>) -> R,
    ) -> R {
        let Some(owner) = Self::owner(instance) else {
            return rejected;
        };
        match catch_unwind(AssertUnwindSafe(|| operation(owner))) {
            Ok(result) => result,
            Err(_) => {
                owner.shared.fault.store(true, Ordering::Release);
                panicked
            }
        }
    }

    /// The instance behind `instance`, or `None` for a null or misaligned
    /// pointer (which no `create` returns).
    fn owner<'a>(instance: *const c_void) -> Option<&'a Instance<Plugin<H>>> {
        let instance = instance.cast::<Instance<Plugin<H>>>();
        if !aligned(instance) {
            return None;
        }
        // SAFETY: checked aligned, and `as_ref` rejects null; the header
        // requires a nonnull `instance` to come from this table's `create` and
        // not yet be destroyed.
        unsafe { instance.as_ref() }
    }

    fn parameter_of(
        statics: &'static NativeStatics,
        index: u32,
    ) -> Option<&'static crate::Parameter<'static>> {
        statics.product.product().parameters().get(index as usize)
    }

    unsafe extern "C" fn parameter(index: u32, output: *mut RavetPluginParameterV1) -> i32 {
        Self::guard_static(|statics| {
            match statics.parameters.get(index as usize) {
                Some(record) if !output.is_null() && aligned(output) => {
                    // SAFETY: checked nonnull and aligned; the caller owns the storage.
                    unsafe { output.write(*record) };
                    0
                }
                _ => 1,
            }
        })
    }

    extern "C" fn parameter_index(id: u32) -> i32 {
        catch_unwind(|| {
            H::statics()
                .and_then(|statics| statics.index(id))
                .map_or(-1, |index| index as i32)
        })
        .unwrap_or(-1)
    }

    unsafe extern "C" fn value_to_text(
        index: u32,
        physical: f64,
        text: *mut c_char,
        capacity: u32,
    ) -> i32 {
        Self::guard_static(|statics| {
            let Some(parameter) = Self::parameter_of(statics, index) else {
                return 1;
            };
            if text.is_null() || capacity == 0 {
                return 1;
            }
            // SAFETY: the caller provides `capacity` writable bytes.
            let output = unsafe { slice::from_raw_parts_mut(text.cast::<u8>(), capacity as usize) };
            output[0] = 0;
            let Some(formatted) = crate::text::format_value(parameter, physical) else {
                return 1;
            };
            let mut length = formatted.len().min(output.len() - 1);
            while !formatted.is_char_boundary(length) {
                length -= 1;
            }
            output[..length].copy_from_slice(&formatted.as_bytes()[..length]);
            output[length] = 0;
            i32::from(length < formatted.len())
        })
    }

    unsafe extern "C" fn text_to_value(index: u32, text: *const c_char, physical: *mut f64) -> i32 {
        Self::guard_static(|statics| {
            let Some(parameter) = Self::parameter_of(statics, index) else {
                return 1;
            };
            if text.is_null() || physical.is_null() || !aligned(physical) {
                return 1;
            }
            // SAFETY: the caller passes a NUL-terminated string.
            let Ok(text) = unsafe { CStr::from_ptr(text) }.to_str() else {
                return 1;
            };
            match crate::text::parse_value(parameter, text) {
                Some(value) => {
                    // SAFETY: checked nonnull and aligned.
                    unsafe { physical.write(f64::from(value)) };
                    0
                }
                None => 1,
            }
        })
    }

    fn map(
        index: u32,
        value: f64,
        output: *mut f64,
        operation: impl FnOnce(ravet_foundation::ParameterRange, f32) -> Option<f32>,
    ) -> i32 {
        Self::guard_static(|statics| {
            let Some(parameter) = Self::parameter_of(statics, index) else {
                return 1;
            };
            if output.is_null() || !aligned(output) {
                return 1;
            }
            match operation(parameter.range(), value as f32) {
                Some(result) => {
                    // SAFETY: checked nonnull and aligned.
                    unsafe { output.write(f64::from(result)) };
                    0
                }
                None => 1,
            }
        })
    }

    unsafe extern "C" fn normalize(index: u32, physical: f64, normalized: *mut f64) -> i32 {
        Self::map(index, physical, normalized, |range, value| {
            range.normalize(value)
        })
    }

    unsafe extern "C" fn denormalize(index: u32, normalized: f64, physical: *mut f64) -> i32 {
        Self::map(index, normalized, physical, |range, value| {
            range.denormalize(value)
        })
    }

    extern "C" fn create() -> *mut c_void {
        catch_unwind(|| {
            let Some(statics) = H::statics() else {
                return ptr::null_mut();
            };
            let product = &statics.product;
            let product_instance = Plugin::<H>::create_instance();
            let parameters = Arc::new(ParameterCache::new(product));
            let Some(processor) = wrap(
                product_instance.processor(),
                product,
                crate::notes::NoteOutput::Midi1,
                parameters.clone(),
            ) else {
                return ptr::null_mut();
            };
            let shared = Arc::new(Shared {
                statics,
                parameters,
                edits: EditQueue::new(),
                dirty: (0..product.parameter_ids().len().div_ceil(64))
                    .map(|_| AtomicU64::new(0))
                    .collect(),
                fault: AtomicBool::new(false),
                latency: AtomicU32::new(0),
                reported: AtomicU32::new(0),
            });
            let instance = Instance::<Plugin<H>> {
                shared,
                product: product_instance,
                saved: std::sync::Mutex::new(None),
                audio: UnsafeCell::new(AudioSide {
                    processor: Some(processor),
                    prepared: None,
                    f64: false,
                    note_output: crate::notes::NoteOutput::Midi1,
                }),
                #[cfg(all(
                    feature = "editor",
                    any(target_os = "macos", target_os = "windows", target_os = "linux")
                ))]
                editor: UnsafeCell::new(None),
            };
            Box::into_raw(Box::new(instance)).cast()
        })
        .unwrap_or(ptr::null_mut())
    }

    unsafe extern "C" fn destroy(instance: *mut c_void) {
        if instance.is_null() {
            return;
        }
        let _ = catch_unwind(AssertUnwindSafe(|| {
            // SAFETY: created by `create` and destroyed once, on MAIN.
            let owned = unsafe { Box::from_raw(instance.cast::<Instance<Plugin<H>>>()) };
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            drop(owned.editor.into_inner());
            let mut audio = owned.audio.into_inner();
            audio.prepared = None;
            if let Some(processor) = &mut audio.processor {
                KernelOf::<H>::deactivate(processor, audio.f64);
            }
        }));
    }

    unsafe extern "C" fn get_value(instance: *const c_void, index: u32) -> f64 {
        Self::guard(instance, f64::NAN, f64::NAN, |owner| {
            let parameters = &owner.shared.parameters;
            if (index as usize) < parameters.len() {
                f64::from(parameters.get(index as usize))
            } else {
                f64::NAN
            }
        })
    }

    unsafe extern "C" fn set_value(instance: *mut c_void, index: u32, physical: f64) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            let shared = &owner.shared;
            let Some(parameter) = shared.product().product().parameters().get(index as usize)
            else {
                return 1;
            };
            if !physical.is_finite() {
                return 1;
            }
            let Some(value) = parameter.range().canonicalize(physical as f32) else {
                return 1;
            };
            shared.parameters.set(index as usize, value);
            shared.mark(index as usize);
            0
        })
    }

    unsafe extern "C" fn save_state(
        instance: *mut c_void,
        data: *mut u8,
        capacity: u32,
        length: *mut u32,
    ) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            if length.is_null() || !aligned(length) {
                return 1;
            }
            let shared = &owner.shared;
            let mut saved = owner.saved.lock().unwrap_or_else(|e| e.into_inner());
            // A copy uses the bytes its size query encoded; otherwise encode now.
            let bytes = match saved.take() {
                Some(bytes) if !data.is_null() => bytes,
                _ => match save_instance(shared.product(), &shared.parameters, &*owner.product) {
                    Ok(bytes) => bytes,
                    Err(_) => return 1,
                },
            };
            let Ok(size) = u32::try_from(bytes.len()) else {
                return 1;
            };
            // SAFETY: checked nonnull and aligned.
            unsafe { length.write(size) };
            if data.is_null() || capacity < size {
                // Keep the bytes for the copy that follows.
                *saved = Some(bytes);
                return if data.is_null() { 0 } else { 1 };
            }
            // SAFETY: the caller provides `capacity` writable bytes.
            unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
            0
        })
    }

    unsafe extern "C" fn load_state(instance: *mut c_void, data: *const u8, length: u32) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            if (data.is_null() && length > 0) || u64::from(length) > MAXIMUM_STATE_BYTES {
                return 1;
            }
            let bytes = if length == 0 {
                &[][..]
            } else {
                // SAFETY: the caller provides `length` readable bytes.
                unsafe { slice::from_raw_parts(data, length as usize) }
            };
            let shared = &owner.shared;
            let hooks = FnHooks::of::<Plugin<H>>();
            i32::from(
                load_instance(
                    shared.product(),
                    &shared.parameters,
                    &*owner.product,
                    &hooks,
                    bytes,
                )
                .is_err(),
            )
        })
    }

    /// Send every cached value to the processor in a zero-frame block, then
    /// reset it. Returns 0, 1 if the processor rejected it, or 2 on panic.
    fn synchronize(
        shared: &Shared,
        processor: &mut Wrapped<ProcessorOf<H>>,
        prepared: &mut Prepared,
    ) -> i32 {
        let generation = shared.parameters.generation();
        shared.clear_dirty();
        // `Product::resolve` caps parameters at MAXIMUM_PARAMETERS (1,024),
        // which equals MAXIMUM_EVENTS, the length of `prepared.events`.
        let ids = shared.product().parameter_ids();
        for (index, id) in ids.iter().enumerate() {
            prepared.events[index] = Event {
                frame_offset: 0,
                data: EventData::ParameterValue {
                    id: *id,
                    value: shared.parameters.get(index),
                },
            };
        }
        let buses = prepared
            .layouts
            .map(|(inputs, outputs)| NativePlanarBus::<f32> {
                input_channels: inputs,
                output_channels: outputs,
                inputs: ptr::null(),
                outputs: ptr::null(),
            });
        // SAFETY: zero frames never dereference sample pointers.
        let status = unsafe {
            KernelOf::<H>::process(
                &mut prepared.engine,
                processor,
                &buses[..prepared.bus_count],
                0,
                &prepared.events[..ids.len()],
                Transport::default(),
            )
        }
        .status;
        prepared.generation = generation;
        let reset = KernelOf::<H>::reset(&mut prepared.engine, processor);
        if prepared.engine.is_poisoned() {
            return 2;
        }
        i32::from(matches!(status, ProcessStatus::Fault(_)) || reset.is_err())
    }

    unsafe extern "C" fn prepare(
        instance: *mut c_void,
        config: *const NativeProcessorConfigV1,
    ) -> i32 {
        // SAFETY: forwarded under the same contract.
        unsafe { Self::prepare_precision(instance, config, 32) }
    }

    unsafe extern "C" fn prepare_precision(
        instance: *mut c_void,
        config: *const NativeProcessorConfigV1,
        host_sample_bits: u32,
    ) -> i32 {
        let host_f64 = match host_sample_bits {
            32 => false,
            64 => true,
            _ => {
                // A rejected preparation leaves the instance unprepared, as for
                // any other invalid argument.
                return Self::guard(instance, 1, 2, |owner| {
                    // SAFETY: the header requires processing to have stopped.
                    unsafe { &mut *owner.audio.get() }.prepared = None;
                    1
                });
            }
        };
        Self::guard(instance, 1, 2, |owner| {
            // SAFETY: the header requires processing to have stopped.
            let audio = unsafe { &mut *owner.audio.get() };
            let shared = &owner.shared;
            audio.prepared = None;
            if config.is_null() || !aligned(config) {
                return 1;
            }
            // SAFETY: checked nonnull and aligned; `read` takes only the bus
            // entries the record's version holds.
            let native = unsafe { NativeProcessorConfigV1::read(config) };
            let main = native.buses[0];
            let product = shared.product().product();
            let auxiliaries = product.auxiliary_buses();
            let bus_count = 1 + auxiliaries.len();
            if native.bus_count as usize != bus_count
                || !product.layouts().iter().any(|layout| {
                    layout.input_channels() == main.inputs as usize
                        && layout.output_channels() == main.outputs as usize
                })
                || auxiliaries
                    .iter()
                    .zip(&native.buses[1..])
                    .any(|(bus, host)| {
                        bus.inputs != host.inputs as usize || bus.outputs != host.outputs as usize
                    })
            {
                return 1;
            }
            let mut layouts = [(0, 0); MAXIMUM_BUSES];
            for (layout, host) in layouts.iter_mut().zip(&native.buses[..bus_count]) {
                *layout = (host.inputs, host.outputs);
            }
            let Some(host) = native.to_configuration() else {
                return 1;
            };
            let Ok(config) = ProcessConfig::new(
                host.sample_rate(),
                host.maximum_frames(),
                MAXIMUM_EVENTS,
                host.layout(),
            ) else {
                return 1;
            };
            let Ok(config) = config.with_auxiliary_buses(host.auxiliary_buses()) else {
                return 1;
            };
            let config = config.with_output_events(host.maximum_output_events());
            if shared.fault.load(Ordering::Acquire) || audio.processor.is_none() {
                audio.processor = None;
                audio.processor = wrap(
                    owner.product.processor(),
                    shared.product(),
                    audio.note_output,
                    shared.parameters.clone(),
                );
            }
            let Some(processor) = &mut audio.processor else {
                return 1;
            };
            let Some(f64) = KernelOf::<H>::internal_f64(host_f64) else {
                return 1;
            };
            // Deactivate at the previous precision before preparing at the new one.
            if f64 != audio.f64 {
                KernelOf::<H>::deactivate(processor, audio.f64);
            }
            audio.f64 = f64;
            let Some(engine) = KernelOf::<H>::prepare(processor, config, f64) else {
                return 1;
            };
            let mut prepared = Prepared {
                engine,
                host_f64,
                events: vec![
                    Event {
                        frame_offset: 0,
                        data: EventData::ParameterValue {
                            id: ParameterId(0),
                            value: 0.0,
                        },
                    };
                    MAXIMUM_EVENTS
                ],
                generation: 0,
                host_events: host.maximum_events(),
                output_events: host.maximum_output_events(),
                layouts,
                bus_count,
            };
            shared.fault.store(false, Ordering::Release);
            match Self::synchronize(shared, processor, &mut prepared) {
                0 => {}
                code => {
                    if code == 2 {
                        shared.fault.store(true, Ordering::Release);
                    }
                    KernelOf::<H>::deactivate(processor, f64);
                    return code;
                }
            }
            let latency = KernelOf::<H>::latency(processor, f64);
            shared.latency.store(latency, Ordering::Release);
            shared.reported.store(latency, Ordering::Release);
            audio.prepared = Some(prepared);
            0
        })
    }

    unsafe extern "C" fn process(
        instance: *mut c_void,
        buses: *const NativeProcessorBusV1,
        bus_count: u32,
        frames: u32,
        input: *const NativeEventV1,
        input_count: u32,
        transport: *const NativeTransportV1,
        output: *mut NativeEventV1,
        output_capacity: u32,
        result: *mut NativeProcessorResultV1,
    ) -> i32 {
        // SAFETY: forwarded under the same contract, with f32 samples.
        unsafe {
            Self::process_with::<f32>(
                instance,
                buses,
                bus_count,
                frames,
                input,
                input_count,
                transport,
                output,
                output_capacity,
                result,
            )
        }
    }

    unsafe extern "C" fn process64(
        instance: *mut c_void,
        buses: *const NativeProcessorBusV1,
        bus_count: u32,
        frames: u32,
        input: *const NativeEventV1,
        input_count: u32,
        transport: *const NativeTransportV1,
        output: *mut NativeEventV1,
        output_capacity: u32,
        result: *mut NativeProcessorResultV1,
    ) -> i32 {
        // SAFETY: forwarded under the same contract, with f64 samples.
        unsafe {
            Self::process_with::<f64>(
                instance,
                buses,
                bus_count,
                frames,
                input,
                input_count,
                transport,
                output,
                output_capacity,
                result,
            )
        }
    }

    /// `process` and `process64`, with host samples `S`.
    ///
    /// # Safety
    /// As for `process` in the header, with sample pointers addressing `S`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn process_with<S: NativeHostSample>(
        instance: *mut c_void,
        buses: *const NativeProcessorBusV1,
        bus_count: u32,
        frames: u32,
        input: *const NativeEventV1,
        input_count: u32,
        transport: *const NativeTransportV1,
        output: *mut NativeEventV1,
        output_capacity: u32,
        result: *mut NativeProcessorResultV1,
    ) -> i32 {
        let empty = NativePlanarBus::<S> {
            input_channels: 0,
            output_channels: 0,
            inputs: ptr::null(),
            outputs: ptr::null(),
        };
        let mut planar = [empty; MAXIMUM_BUSES];
        let count = bus_count as usize;
        let valid_buses =
            (1..=MAXIMUM_BUSES).contains(&count) && !buses.is_null() && aligned(buses);
        if valid_buses {
            // SAFETY: checked nonnull and aligned; the caller passes `bus_count` buses.
            let records = unsafe { slice::from_raw_parts(buses, count) };
            for (out, bus) in planar.iter_mut().zip(records) {
                *out = NativePlanarBus::<S> {
                    input_channels: bus.input_channels,
                    output_channels: bus.output_channels,
                    inputs: bus.inputs.cast(),
                    outputs: bus.outputs.cast(),
                };
            }
        }
        let native = if valid_buses {
            &planar[..count]
        } else {
            &[][..]
        };
        let valid_result = !result.is_null() && aligned(result);
        if valid_result {
            // SAFETY: checked nonnull and aligned.
            unsafe {
                result.write(NativeProcessorResultV1 {
                    status: 2,
                    event_count: 0,
                })
            };
        }
        let code = Self::guard(instance, 1, 2, |owner| {
            let shared = &owner.shared;
            if shared.fault.load(Ordering::Acquire) {
                return 2;
            }
            // SAFETY: AUDIO owns processing; the header serializes these calls.
            let audio = unsafe { &mut *owner.audio.get() };
            let (Some(processor), Some(prepared)) = (&mut audio.processor, &mut audio.prepared)
            else {
                return 1;
            };
            let frames = frames as usize;
            let count = input_count as usize;
            if !valid_buses
                || prepared.host_f64 != S::F64
                || native.len() != prepared.bus_count
                || native
                    .iter()
                    .zip(&prepared.layouts)
                    .any(|(bus, layout)| (bus.input_channels, bus.output_channels) != *layout)
                || !valid_result
                || frames > prepared.engine.configuration().maximum_frames()
                || count > prepared.host_events
                || count > MAXIMUM_EVENTS
                || (output_capacity as usize) < prepared.output_events
                || output_capacity > 1024
                || (count > 0 && (input.is_null() || !aligned(input)))
                || (output_capacity > 0 && (output.is_null() || !aligned(output)))
            {
                return 1;
            }
            let records = if count == 0 {
                &[][..]
            } else {
                // SAFETY: checked nonnull and aligned; the caller passes `count` records.
                unsafe { slice::from_raw_parts(input, count) }
            };
            let transport = if transport.is_null() {
                Transport::default()
            } else if !aligned(transport) {
                return 1;
            } else {
                // SAFETY: checked nonnull and aligned.
                match unsafe { *transport }.to_transport() {
                    Ok(transport) => transport,
                    Err(_) => return 1,
                }
            };
            // Validate every host record before changing anything.
            let mut previous = 0;
            for record in records {
                let offset = record.offset as usize;
                if (frames == 0 && offset != 0) || (frames > 0 && offset >= frames) {
                    return 1;
                }
                if offset < previous {
                    return 1;
                }
                previous = offset;
                if record.kind != native_event_kind::PARAMETER_VALUE && record.to_event().is_err() {
                    return 1;
                }
            }
            if prepared.generation != shared.parameters.generation() {
                let code = Self::synchronize(shared, processor, prepared);
                if code != 0 {
                    return code;
                }
            }
            let mut length = 0;
            // Cached host-side and editor changes first, as many as fit. `length`
            // stays below `room + count` == MAXIMUM_EVENTS == `prepared.events.len()`,
            // and dirty bits are only set for declared parameter indices.
            let room = MAXIMUM_EVENTS - count;
            let ids = shared.product().parameter_ids();
            'dirty: for (word_index, word) in shared.dirty.iter().enumerate() {
                let mut bits = word.load(Ordering::Acquire);
                while bits != 0 {
                    if length == room {
                        break 'dirty;
                    }
                    let bit = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    word.fetch_and(!(1 << bit), Ordering::AcqRel);
                    let index = word_index * 64 + bit;
                    prepared.events[length] = Event {
                        frame_offset: 0,
                        data: EventData::ParameterValue {
                            id: ids[index],
                            value: shared.parameters.get(index),
                        },
                    };
                    length += 1;
                }
            }
            for record in records {
                let event = if record.kind == native_event_kind::PARAMETER_VALUE {
                    let Some(index) = shared.statics.index(record.parameter_id) else {
                        continue;
                    };
                    let parameter = &shared.product().product().parameters()[index];
                    let Some(value) = parameter.range().canonicalize(record.value as f32) else {
                        continue;
                    };
                    shared.parameters.set(index, value);
                    Event {
                        frame_offset: record.offset as usize,
                        data: EventData::ParameterValue {
                            id: ids[index],
                            value,
                        },
                    }
                } else {
                    // Validated above, so this never skips; it avoids a panic path.
                    let Ok(event) = record.to_event() else {
                        continue;
                    };
                    event
                };
                prepared.events[length] = event;
                length += 1;
            }
            // SAFETY: the caller guarantees valid bus pointers and samples.
            let report = unsafe {
                KernelOf::<H>::process(
                    &mut prepared.engine,
                    processor,
                    native,
                    frames,
                    &prepared.events[..length],
                    transport,
                )
            };
            let status = match report.status {
                ProcessStatus::Continue => 0,
                ProcessStatus::Silence => 1,
                ProcessStatus::Fault(_) => {
                    return if prepared.engine.is_poisoned() { 2 } else { 1 };
                }
            };
            let destination = if output_capacity == 0 {
                &mut [][..]
            } else {
                // SAFETY: checked nonnull and aligned; the caller provides the records.
                unsafe { slice::from_raw_parts_mut(output, output_capacity as usize) }
            };
            let Ok(generated) = encode_native_events(report.events, frames, destination) else {
                return 1;
            };
            let event_count = generated.len() as u32;
            shared.latency.store(
                KernelOf::<H>::latency(processor, audio.f64),
                Ordering::Release,
            );
            // SAFETY: checked nonnull and aligned.
            unsafe {
                result.write(NativeProcessorResultV1 {
                    status,
                    event_count,
                })
            };
            0
        });
        if code != 0 {
            if code == 2
                && let Some(owner) = Self::owner(instance)
            {
                owner.shared.fault.store(true, Ordering::Release);
            }
            if valid_result {
                // SAFETY: checked nonnull and aligned.
                unsafe {
                    result.write(NativeProcessorResultV1 {
                        status: 2,
                        event_count: 0,
                    })
                };
            }
            // SAFETY: the caller guarantees valid bus pointers and samples.
            unsafe { silence(native, frames as usize) };
        }
        code
    }

    unsafe extern "C" fn reset(instance: *mut c_void) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            let shared = &owner.shared;
            if shared.fault.load(Ordering::Acquire) {
                return 2;
            }
            // SAFETY: AUDIO owns processing; the header serializes these calls.
            let audio = unsafe { &mut *owner.audio.get() };
            let (Some(processor), Some(prepared)) = (&mut audio.processor, &mut audio.prepared)
            else {
                return 1;
            };
            let code = if prepared.generation != shared.parameters.generation() {
                Self::synchronize(shared, processor, prepared)
            } else if KernelOf::<H>::reset(&mut prepared.engine, processor).is_ok() {
                0
            } else if prepared.engine.is_poisoned() {
                2
            } else {
                1
            };
            if code == 2 {
                shared.fault.store(true, Ordering::Release);
            }
            code
        })
    }

    unsafe extern "C" fn set_note_output(instance: *mut c_void, target: u32) -> i32 {
        use crate::notes::NoteOutput;
        let target = match target {
            note_output::MIDI1 => NoteOutput::Midi1,
            note_output::NOTE_EVENTS => NoteOutput::NoteEvents,
            note_output::UMP => NoteOutput::Ump,
            _ => return 1,
        };
        Self::guard(instance, 1, 2, |owner| {
            // SAFETY: the header requires processing to have stopped.
            let audio = unsafe { &mut *owner.audio.get() };
            audio.note_output = target;
            audio.prepared = None;
            if let Some(processor) = &mut audio.processor {
                KernelOf::<H>::deactivate(processor, audio.f64);
                match processor.processor_mut() {
                    Some(policy) => policy.processor_mut().set_output(target),
                    // Uncertain ownership after a panic: the next prepare
                    // creates a processor with the new target.
                    None => audio.processor = None,
                }
            }
            0
        })
    }

    unsafe extern "C" fn deactivate(instance: *mut c_void) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            // SAFETY: the header requires processing to have stopped.
            let audio = unsafe { &mut *owner.audio.get() };
            audio.prepared = None;
            if let Some(processor) = &mut audio.processor {
                KernelOf::<H>::deactivate(processor, audio.f64);
            }
            0
        })
    }

    unsafe extern "C" fn timing(
        instance: *mut c_void,
        output: *mut NativeProcessorTimingV1,
    ) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            let shared = &owner.shared;
            // SAFETY: the header forbids calling timing during process.
            let audio = unsafe { &*owner.audio.get() };
            if output.is_null() || !aligned(output) || audio.prepared.is_none() {
                return 1;
            }
            if shared.fault.load(Ordering::Acquire) {
                return 2;
            }
            let Some(processor) = &audio.processor else {
                return 1;
            };
            let latency = KernelOf::<H>::latency(processor, audio.f64);
            let (tail_kind, tail_samples) = match KernelOf::<H>::tail(processor, audio.f64) {
                Tail::None => (0, 0),
                Tail::Samples(samples) => (1, samples),
                Tail::Infinite => (2, 0),
            };
            // SAFETY: checked nonnull and aligned.
            unsafe {
                output.write(NativeProcessorTimingV1 {
                    latency_samples: latency,
                    tail_kind,
                    tail_samples,
                })
            };
            shared.latency.store(latency, Ordering::Release);
            shared.reported.store(latency, Ordering::Release);
            0
        })
    }

    unsafe extern "C" fn latency_changed(instance: *mut c_void) -> u32 {
        Self::guard(instance, 0, 0, |owner| {
            let shared = &owner.shared;
            u32::from(
                shared.latency.load(Ordering::Acquire) != shared.reported.load(Ordering::Acquire),
            )
        })
    }

    unsafe extern "C" fn take_edits(
        instance: *mut c_void,
        edits: *mut RavetPluginEditV1,
        capacity: u32,
    ) -> u32 {
        Self::guard(instance, 0, 0, |owner| {
            if edits.is_null() || !aligned(edits) {
                return 0;
            }
            let queue = &owner.shared.edits;
            let mut written = 0;
            while written < capacity {
                let Some(edit) = queue.peek() else {
                    break;
                };
                let record = match edit {
                    Edit::Begin(index) => RavetPluginEditV1 {
                        kind: edit_kind::BEGIN,
                        index: index as u32,
                        value: 0.0,
                    },
                    Edit::Value(index, value) => RavetPluginEditV1 {
                        kind: edit_kind::VALUE,
                        index: index as u32,
                        value: f64::from(value),
                    },
                    Edit::End(index) => RavetPluginEditV1 {
                        kind: edit_kind::END,
                        index: index as u32,
                        value: 0.0,
                    },
                };
                // SAFETY: the caller provides `capacity` records.
                unsafe { edits.add(written as usize).write(record) };
                queue.pop();
                written += 1;
            }
            written
        })
    }

    unsafe extern "C" fn take_parameter_changes(
        instance: *mut c_void,
        changes: *mut RavetPluginEditV1,
        capacity: u32,
    ) -> u32 {
        Self::guard(instance, 0, 0, |owner| {
            if changes.is_null() || !aligned(changes) {
                return 0;
            }
            let parameters = &owner.shared.parameters;
            let mut written = 0;
            parameters.take_processor_changes(capacity as usize, |index| {
                let record = RavetPluginEditV1 {
                    kind: edit_kind::VALUE,
                    index: index as u32,
                    value: f64::from(parameters.get(index)),
                };
                // SAFETY: the caller provides `capacity` records, and at most
                // `capacity` are taken.
                unsafe { changes.add(written).write(record) };
                written += 1;
            }) as u32
        })
    }

    unsafe extern "C" fn editor_open(
        instance: *mut c_void,
        view_kind: u32,
        parent: *mut c_void,
        width: u32,
        height: u32,
    ) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            {
                use crate::editor_host::EditorHost;
                // SAFETY: editor functions run on MAIN only.
                let slot = unsafe { &mut *owner.editor.get() };
                let Some(parent) = ptr::NonNull::new(parent) else {
                    return 1;
                };
                let Some(editor) = owner.shared.product().product().editor() else {
                    return 1;
                };
                if view_kind != PLATFORM_VIEW_KIND || slot.is_some() {
                    return 1;
                }
                let target = NativeTarget {
                    shared: owner.shared.clone(),
                    instance: owner.product.clone(),
                };
                let Some(mut host) = EditorHost::create(target) else {
                    return 1;
                };
                let (width, height) = editor.constrain(width, height);
                if host.size() != (width, height) && !host.set_size(width, height) {
                    return 1;
                }
                // SAFETY: the header requires a live view of the platform's
                // kind on MAIN that stays alive until editor_close or destroy.
                unsafe { host.attach(parent) };
                host.set_visible(true);
                *slot = Some(host);
                0
            }
            #[cfg(not(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            )))]
            {
                let _ = (owner, view_kind, parent, width, height);
                1
            }
        })
    }

    unsafe extern "C" fn editor_resize(instance: *mut c_void, width: u32, height: u32) -> i32 {
        Self::guard(instance, 1, 2, |owner| {
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            {
                // SAFETY: editor functions run on MAIN only.
                let slot = unsafe { &mut *owner.editor.get() };
                let (Some(host), Some(editor)) =
                    (slot.as_mut(), owner.shared.product().product().editor())
                else {
                    return 1;
                };
                if !editor.accepts(width, height) {
                    return 1;
                }
                i32::from(!host.set_size(width, height))
            }
            #[cfg(not(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            )))]
            {
                let _ = (owner, width, height);
                1
            }
        })
    }

    unsafe extern "C" fn editor_close(instance: *mut c_void) {
        Self::guard(instance, (), (), |owner| {
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            {
                // SAFETY: editor functions run on MAIN only.
                let editor = unsafe { &mut *owner.editor.get() }.take();
                drop(editor);
            }
            #[cfg(not(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            )))]
            let _ = owner;
        })
    }

    unsafe extern "C" fn editor_idle(instance: *mut c_void) {
        // The web view polls the cache itself; Linux needs its GTK work pumped.
        Self::guard(instance, (), (), |owner| {
            #[cfg(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            ))]
            {
                // SAFETY: editor functions run on MAIN only.
                if let Some(host) = unsafe { &*owner.editor.get() } {
                    host.idle();
                }
            }
            #[cfg(not(all(
                feature = "editor",
                any(target_os = "macos", target_os = "windows", target_os = "linux")
            )))]
            let _ = owner;
        })
    }
}

#[cfg(test)]
mod tests;

/// Execute a C callback inside [`ravet_native_dsp::ScopedDenormalMode`].
/// Mode 0 preserves the current mode, 1 flushes denormal operands and results.
/// Returns 0 after the callback, 1 for invalid mode/null callback, or 2 if the
/// actual floating-point environment refuses the scope (callback not invoked).
/// The prior control and sticky status are restored before returning. This
/// bounded call allocates nothing and supports nested calls on the same thread.
/// Exported by `export_plugin!` as `ravet_plugin_with_denormal_mode_v1`.
///
/// # Safety
/// `context` must be valid for the callback, which executes synchronously once
/// on this thread. The callback must return normally: it must not unwind,
/// longjmp, change threads, or retain a scope beyond this call. Unsupported
/// architecture/environment returns 2 without calling it.
pub unsafe fn with_denormal_mode(
    mode: u32,
    callback: Option<unsafe extern "C" fn(*mut std::ffi::c_void)>,
    context: *mut std::ffi::c_void,
) -> i32 {
    let mode = match mode {
        0 => ravet_native_dsp::DenormalMode::Preserve,
        1 => ravet_native_dsp::DenormalMode::FlushBoth,
        _ => return 1,
    };
    let Some(callback) = callback else {
        return 1;
    };
    let Ok(_scope) = ravet_native_dsp::ScopedDenormalMode::enter(mode) else {
        return 2;
    };
    // SAFETY: the caller supplies the synchronous, non-unwinding callback/context.
    unsafe { callback(context) };
    0
}
