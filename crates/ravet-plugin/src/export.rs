//! Format-independent parts of an export: the product's processor trait and the
//! shared parameter cache that every format adapter reads and writes.
use crate::{
    Product, ResolvedProduct,
    state::{self, SavedState, StateError, StateHooks},
};
use ravet_foundation::{
    AudioBuffer, Event, EventData, EventError, OutputEvents, ParameterId, ParameterRange,
    PrepareError, ProcessBlock, ProcessConfig, ProcessError, ProcessStatus, Processor, Sample,
    Tail,
};
use std::marker::PhantomData;
use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

/// A plug-in RAVET can export: a product description and the processor behind it.
///
/// Implement it on a marker type, so any existing processor can be exported
/// without a wrapper:
///
/// ```ignore
/// pub struct MyPlugin;
/// impl ravet_plugin::PluginExport for MyPlugin {
///     type Processor = MyProcessor;
///     const PRODUCT: Product<'static> = /* … */;
///     fn create() -> MyProcessor { MyProcessor::default() }
/// }
/// ravet_plugin::export_plugin!(MyPlugin);
/// ```
///
/// The processor receives parameter changes as `EventData::ParameterValue`
/// events carrying the product's host IDs and physical values, already clamped
/// and snapped to each parameter's range.
///
/// The processor implements `Processor<f32>`, `Processor<f64>` or both, as the
/// product's [`Precision`](crate::Precision) declares ([`Product::with_precision`]);
/// [`export_plugin!`](crate::export_plugin) checks this at compile time.
pub trait PluginExport: 'static {
    type Processor: Send + 'static;
    /// The product description. It is validated when a host creates the plug-in.
    const PRODUCT: Product<'static>;
    /// Create an unprepared processor. Called on the main thread.
    fn create() -> Self::Processor;
    /// Update state saved by an earlier product state version.
    fn migrate_state(_saved: &mut SavedState) -> Result<(), StateError> {
        Ok(())
    }
    /// Convert state without the RAVET envelope, for example from an earlier framework.
    fn import_state(_bytes: &[u8]) -> Option<SavedState> {
        None
    }
    /// Handle a product-channel message from the editor on the main thread.
    /// A returned value is sent back to the editor as a `product` message.
    /// Used only by the default [`create_instance`](Self::create_instance);
    /// products with their own [`Instance`] answer editors through its
    /// [`EditorSession`].
    fn editor_message(_data: &serde_json::Value) -> Option<serde_json::Value> {
        None
    }
    /// Create the product side of one plug-in instance. Called once per
    /// instance on the main thread, before its first processor.
    ///
    /// Formats create processors through [`Instance::processor`], possibly
    /// several times per instance (CLAP creates one per activation, and every
    /// format recreates the processor after a panic), so data that must
    /// outlive a processor, such as an emulated machine, belongs to the
    /// instance. The default instance has no product data: its processors
    /// come from [`create`](Self::create) and its editor messages go to
    /// [`editor_message`](Self::editor_message).
    fn create_instance() -> Arc<dyn Instance<Self::Processor>> {
        Arc::new(Stateless::<Self>(PhantomData))
    }
}

/// Product data and editor access of one plug-in instance, beside its
/// parameters (see [`PluginExport::create_instance`]). Called from the main
/// thread; implementations share data with their processors themselves,
/// without blocking the audio thread.
pub trait InstanceState: Send + Sync + 'static {
    /// The product's extra state, saved in the state envelope after the
    /// parameter values (at most [`state::MAXIMUM_EXTRA_BYTES`]).
    fn save_extra(&self) -> Result<Vec<u8>, StateError> {
        Ok(Vec::new())
    }
    /// Restore extra state saved by [`save_extra`](Self::save_extra), after
    /// [`PluginExport::migrate_state`] or [`PluginExport::import_state`]. State
    /// without extra data (including state saved before the product had any)
    /// passes an empty slice. Called before the parameter values are applied;
    /// an error rejects the whole state and applies nothing.
    fn load_extra(&self, _extra: &[u8]) -> Result<(), StateError> {
        Ok(())
    }
    /// A session for a newly loaded editor page, or `None` when the editor
    /// exchanges parameter values only. A page that reloads gets a new session.
    fn editor_session(&self) -> Option<Box<dyn EditorSession>> {
        None
    }
}

/// One instance: its [`InstanceState`] and the processors that run it.
pub trait Instance<P>: InstanceState {
    /// A new unprepared processor for this instance (main thread).
    fn processor(&self) -> P;
}

/// The product channel of one open editor page, on the main thread.
pub trait EditorSession {
    /// A `product` message from the page. A returned value is sent back as a
    /// `product` message.
    fn message(&mut self, _data: &serde_json::Value) -> Option<serde_json::Value> {
        None
    }
    /// Polled while the page is open (about 20 times per second): product
    /// data to send as a `product` message, or `None` when nothing changed.
    /// Parameter values take precedence when both changed, so a session that
    /// updates on every poll still lets parameter snapshots through.
    fn update(&mut self) -> Option<serde_json::Value> {
        None
    }
}

/// The default instance: no product data, processors from
/// [`PluginExport::create`], editor messages to [`PluginExport::editor_message`].
struct Stateless<P: ?Sized>(PhantomData<fn(&P)>);
impl<P: PluginExport + ?Sized> InstanceState for Stateless<P> {
    fn editor_session(&self) -> Option<Box<dyn EditorSession>> {
        Some(Box::new(StaticSession(P::editor_message)))
    }
}
impl<P: PluginExport + ?Sized> Instance<P::Processor> for Stateless<P> {
    fn processor(&self) -> P::Processor {
        P::create()
    }
}

struct StaticSession(fn(&serde_json::Value) -> Option<serde_json::Value>);
impl EditorSession for StaticSession {
    fn message(&mut self, data: &serde_json::Value) -> Option<serde_json::Value> {
        (self.0)(data)
    }
}

/// Encode the instance's parameter values and extra state as one envelope.
pub(crate) fn save_instance(
    product: &ResolvedProduct<'_>,
    parameters: &ParameterCache,
    instance: &dyn InstanceState,
) -> Result<Vec<u8>, StateError> {
    let extra = instance.save_extra()?;
    let mut values = vec![0.0; parameters.len()];
    parameters.read_into(&mut values);
    state::encode(product, &values, &extra)
}

/// Restore an envelope into the instance: extra state first, so a rejection
/// leaves the parameters untouched, then every parameter value.
pub(crate) fn load_instance(
    product: &ResolvedProduct<'_>,
    parameters: &ParameterCache,
    instance: &dyn InstanceState,
    hooks: &FnHooks,
    bytes: &[u8],
) -> Result<(), StateError> {
    let restored = state::restore(product, bytes, hooks)?;
    instance.load_extra(&restored.extra)?;
    parameters.restore(&restored.values);
    Ok(())
}

/// Largest state accepted from a host: the envelope's parameter and extra limits.
pub const MAXIMUM_STATE_BYTES: u64 =
    28 + 8 * state::MAXIMUM_SAVED_PARAMETERS as u64 + 4 + state::MAXIMUM_EXTRA_BYTES as u64;

/// A product's state hooks as function pointers, so format adapters can keep
/// them without being generic over the product.
#[derive(Clone, Copy)]
pub struct FnHooks {
    migrate: fn(&mut SavedState) -> Result<(), StateError>,
    import: fn(&[u8]) -> Option<SavedState>,
}
impl FnHooks {
    /// The hooks of export `P`.
    pub fn of<P: PluginExport>() -> Self {
        Self {
            migrate: P::migrate_state,
            import: P::import_state,
        }
    }
}
impl StateHooks for FnHooks {
    fn migrate(&self, saved: &mut SavedState) -> Result<(), StateError> {
        (self.migrate)(saved)
    }
    fn import(&self, bytes: &[u8]) -> Option<SavedState> {
        (self.import)(bytes)
    }
}

/// Current physical parameter values, shared by the main thread, the audio
/// thread and the editor. Lock-free and allocation-free after construction.
///
/// The main thread writes values when the host sets them, when state loads and
/// when the editor edits them, so saved state is always current. The audio thread
/// writes values it receives as automation, and values the processor sets
/// itself ([`set_by_processor`](Self::set_by_processor)). A restore increments
/// the generation, which tells the audio thread to resend every value to the
/// processor.
///
/// Processor changes also mark their parameter, so that the export can report
/// them to the host: [`take_processor_changes`](Self::take_processor_changes)
/// clears and returns the marks. Marks coalesce, so the host learns the latest
/// value of each changed parameter rather than every intermediate one.
pub struct ParameterCache {
    values: Box<[AtomicU32]>,
    generation: AtomicU64,
    /// One bit per parameter the processor changed since its last report.
    processor_changes: Box<[AtomicU64]>,
}

impl ParameterCache {
    /// A cache holding the product's defaults.
    pub fn new(product: &ResolvedProduct<'_>) -> Self {
        Self {
            values: product
                .defaults()
                .into_iter()
                .map(|value| AtomicU32::new(value.to_bits()))
                .collect(),
            generation: AtomicU64::new(0),
            processor_changes: (0..product.parameter_ids().len().div_ceil(64))
                .map(|_| AtomicU64::new(0))
                .collect(),
        }
    }
    pub fn len(&self) -> usize {
        self.values.len()
    }
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
    /// The value at a declaration index.
    pub fn get(&self, index: usize) -> f32 {
        f32::from_bits(self.values[index].load(Ordering::Acquire))
    }
    /// Store one canonical value at a declaration index.
    pub fn set(&self, index: usize, value: f32) {
        self.values[index].store(value.to_bits(), Ordering::Release);
    }
    /// Copy every value into `output`, in declaration order.
    pub fn read_into(&self, output: &mut [f32]) {
        for (slot, value) in output.iter_mut().zip(self.values.iter()) {
            *slot = f32::from_bits(value.load(Ordering::Acquire));
        }
    }
    /// Replace every value and increment the generation, so the audio thread
    /// resends all values to the processor.
    pub fn restore(&self, values: &[f32]) {
        for (slot, value) in self.values.iter().zip(values) {
            slot.store(value.to_bits(), Ordering::Release);
        }
        // Processor changes made before the restore are no longer current.
        for word in self.processor_changes.iter() {
            word.store(0, Ordering::Release);
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    /// Store a canonical value the processor set itself and mark the
    /// parameter for the next [`take_processor_changes`](Self::take_processor_changes).
    /// Any thread; lock-free.
    pub fn set_by_processor(&self, index: usize, value: f32) {
        self.values[index].store(value.to_bits(), Ordering::Release);
        self.mark_processor_change(index);
    }
    /// Mark a parameter as changed by the processor without changing its
    /// value, for example to report it again after the host refused it.
    pub fn mark_processor_change(&self, index: usize) {
        self.processor_changes[index / 64].fetch_or(1 << (index % 64), Ordering::AcqRel);
    }
    /// Whether any processor change waits to be taken.
    pub fn has_processor_changes(&self) -> bool {
        self.processor_changes
            .iter()
            .any(|word| word.load(Ordering::Acquire) != 0)
    }
    /// Clear the marks of at most `limit` parameters the processor changed,
    /// in declaration order, calling `report` with each index; read the value
    /// with [`get`](Self::get). Marks beyond `limit` stay for the next call.
    /// Returns the number reported. Any thread, lock-free and allocation-free;
    /// concurrent callers each receive distinct parameters.
    pub fn take_processor_changes(&self, limit: usize, mut report: impl FnMut(usize)) -> usize {
        let mut taken = 0;
        for (word_index, word) in self.processor_changes.iter().enumerate() {
            if taken == limit {
                break;
            }
            if word.load(Ordering::Acquire) == 0 {
                continue;
            }
            let mut bits = word.swap(0, Ordering::AcqRel);
            while bits != 0 {
                if taken == limit {
                    // Put back what this call cannot report.
                    word.fetch_or(bits, Ordering::AcqRel);
                    break;
                }
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                report(word_index * 64 + bit);
                taken += 1;
            }
        }
        taken
    }
}

/// Events the processor may add to its output beyond its note output
/// capacity, for parameter values ([`set_parameter`]).
pub const PARAMETER_OUTPUT_EVENTS: usize = 256;

/// Set a parameter from inside [`Processor::process`]: push a
/// `ParameterValue` event with the parameter's host ID and physical value at
/// `frame_offset` to the block's output events.
///
/// Only [read-only](crate::Parameter::read_only) and
/// [processor-editable](crate::Parameter::processor_editable) parameters can
/// be set; every export clamps and snaps the value to the parameter's range,
/// writes it to the parameter cache (so saved state and the editor follow)
/// and reports it to the host ([decision 0312]). Events for other parameters
/// are ignored. Products that declare such parameters always receive output
/// events, with room for [`PARAMETER_OUTPUT_EVENTS`] beyond their note output.
/// Real-time safe: the event goes to caller-owned storage.
///
/// Fails like [`OutputEvents::push`](ravet_foundation::OutputEvents::push):
/// offsets must not decrease within a block, and a block without output events
/// (a product with no such parameters and no note output) or a full one
/// rejects the event.
///
/// [decision 0312]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0312-processor-parameter-output.md
pub fn set_parameter<S: Sample>(
    block: &mut ProcessBlock<'_, '_, '_, S>,
    frame_offset: usize,
    id: ParameterId,
    value: f32,
) -> Result<(), EventError> {
    let Some(output) = block.output_events.as_mut() else {
        return Err(EventError::TooMany {
            count: 1,
            maximum: 0,
        });
    };
    output.push(Event {
        frame_offset,
        data: EventData::ParameterValue { id, value },
    })
}

/// The innermost layer of every export's processor: takes the parameter
/// values the product's processor sets ([`set_parameter`]) out of its output
/// events and writes them to the shared [`ParameterCache`]
/// ([`ParameterCache::set_by_processor`]).
///
/// Products without read-only or processor-editable parameters pass through
/// unchanged. Otherwise the processor is prepared with
/// [`PARAMETER_OUTPUT_EVENTS`] more output events than the export asked for,
/// in scratch allocated by `prepare`. After each block that does not fault,
/// global `ParameterValue` events for those parameters are clamped and
/// snapped, and change the cache when the value differs; other parameter
/// values and every `ParameterGesture` are dropped (exports make the host
/// gestures themselves). The remaining events go to the export's output, in
/// order; those beyond its capacity are dropped. Processing never allocates
/// or locks.
pub struct ParameterOutput<P> {
    processor: P,
    cache: Arc<ParameterCache>,
    /// (host ID, declaration index, range) of each parameter the processor
    /// may set, sorted by ID.
    settable: Box<[(u32, usize, ParameterRange)]>,
    generated: Vec<Event>,
}

impl<P> ParameterOutput<P> {
    /// Wrap `processor`, writing its parameter values to `cache` (main thread).
    pub fn new(processor: P, product: &ResolvedProduct<'_>, cache: Arc<ParameterCache>) -> Self {
        let mut settable: Vec<_> = product
            .product()
            .parameters()
            .iter()
            .zip(product.parameter_ids())
            .enumerate()
            .filter(|(_, (parameter, _))| parameter.is_processor_output())
            .map(|(index, (parameter, id))| (id.0, index, parameter.range()))
            .collect();
        settable.sort_unstable_by_key(|(id, _, _)| *id);
        Self {
            processor,
            cache,
            settable: settable.into_boxed_slice(),
            generated: Vec::new(),
        }
    }
    pub fn processor(&self) -> &P {
        &self.processor
    }
    pub fn processor_mut(&mut self) -> &mut P {
        &mut self.processor
    }
    /// Apply one generated parameter value to the cache.
    fn apply(&self, id: ParameterId, value: f32) {
        let Ok(position) = self
            .settable
            .binary_search_by_key(&id.0, |(candidate, _, _)| *candidate)
        else {
            return;
        };
        let (_, index, range) = self.settable[position];
        if let Some(value) = range.canonicalize(value)
            && self.cache.get(index).to_bits() != value.to_bits()
        {
            self.cache.set_by_processor(index, value);
        }
    }
}

impl<S: Sample, P: Processor<S>> Processor<S> for ParameterOutput<P> {
    fn prepare(&mut self, config: ProcessConfig) -> Result<(), PrepareError> {
        if self.settable.is_empty() {
            return self.processor.prepare(config);
        }
        let capacity = config.maximum_output_events() + PARAMETER_OUTPUT_EVENTS;
        let empty = Event {
            frame_offset: 0,
            data: EventData::ParameterValue {
                id: ParameterId(0),
                value: 0.0,
            },
        };
        self.generated = vec![empty; capacity];
        self.processor.prepare(config.with_output_events(capacity))
    }
    fn start_audio(&mut self) -> Result<(), ProcessError> {
        self.processor.start_audio()
    }
    fn stop_audio(&mut self) {
        self.processor.stop_audio();
    }
    fn process(&mut self, block: &mut ProcessBlock<'_, '_, '_, S>) -> ProcessStatus {
        if self.settable.is_empty() {
            return self.processor.process(block);
        }
        let frames = block.audio.frames();
        // A buffer without channels or frames always validates; matching keeps
        // the audio path free of panics.
        let Ok(empty) = AudioBuffer::separate(&[], &mut [], 0) else {
            block.clear_outputs();
            return ProcessStatus::Fault(ProcessError::LayoutMismatch);
        };
        let audio = std::mem::replace(&mut block.audio, empty);
        let mut generated = std::mem::take(&mut self.generated);
        let mut inner = ProcessBlock {
            audio,
            auxiliary: block.auxiliary.take(),
            output_events: Some(OutputEvents::new(&mut generated, frames)),
            events: block.events,
            transport: block.transport,
        };
        let status = self.processor.process(&mut inner);
        block.audio = inner.audio;
        block.auxiliary = inner.auxiliary;
        let count = inner.output_events.map_or(0, |output| output.len());
        if !matches!(status, ProcessStatus::Fault(_)) {
            for event in &generated[..count] {
                match event.data {
                    EventData::ParameterValue { id, value } => self.apply(id, value),
                    EventData::ParameterGesture { .. } => {}
                    _ => {
                        if let Some(caller) = block.output_events.as_mut() {
                            // Same frames and order; only capacity can refuse.
                            let _ = caller.push(*event);
                        }
                    }
                }
            }
        }
        self.generated = generated;
        status
    }
    fn reset(&mut self) {
        self.processor.reset();
    }
    fn try_reset(&mut self) -> Result<(), ProcessError> {
        self.processor.try_reset()
    }
    fn deactivate(&mut self) {
        self.processor.deactivate();
    }
    fn latency_samples(&self) -> u32 {
        self.processor.latency_samples()
    }
    fn tail(&self) -> Tail {
        self.processor.tail()
    }
}

/// One editor action on its way to the host and processor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Begin(usize),
    /// A canonical physical value.
    Value(usize, f32),
    End(usize),
}

impl Edit {
    pub fn index(self) -> usize {
        match self {
            Edit::Begin(index) | Edit::Value(index, _) | Edit::End(index) => index,
        }
    }
    fn encode(self) -> u64 {
        let (kind, index, value) = match self {
            Edit::Begin(index) => (1, index, 0),
            Edit::Value(index, value) => (2, index, value.to_bits()),
            Edit::End(index) => (3, index, 0),
        };
        kind | ((index as u64) << 8) | (u64::from(value) << 32)
    }
    fn decode(word: u64) -> Option<Self> {
        let index = ((word >> 8) & 0xff_ffff) as usize;
        match word & 0xff {
            1 => Some(Edit::Begin(index)),
            2 => Some(Edit::Value(index, f32::from_bits((word >> 32) as u32))),
            3 => Some(Edit::End(index)),
            _ => None,
        }
    }
}

/// Bounded single-producer, single-consumer queue of editor edits.
///
/// The main thread pushes; the thread that delivers parameter events to the host
/// (the audio thread, or the main thread while inactive) pops. Lock-free and
/// allocation-free after construction.
pub struct EditQueue {
    slots: Box<[AtomicU64]>,
    /// Next slot to read; written only by the consumer.
    head: AtomicUsize,
    /// Next slot to write; written only by the producer.
    tail: AtomicUsize,
}

impl EditQueue {
    /// Capacity in edits.
    pub const CAPACITY: usize = 256;

    pub fn new() -> Self {
        Self {
            slots: (0..Self::CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }
    /// Push every edit, or none if there is not enough room. Producer only.
    pub fn push(&self, edits: &[Edit]) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if Self::CAPACITY - tail.wrapping_sub(head) < edits.len() {
            return false;
        }
        for (offset, edit) in edits.iter().enumerate() {
            self.slots[tail.wrapping_add(offset) % Self::CAPACITY]
                .store(edit.encode(), Ordering::Relaxed);
        }
        self.tail
            .store(tail.wrapping_add(edits.len()), Ordering::Release);
        true
    }
    /// The oldest edit, without removing it. Consumer only.
    pub fn peek(&self) -> Option<Edit> {
        let head = self.head.load(Ordering::Relaxed);
        if head == self.tail.load(Ordering::Acquire) {
            return None;
        }
        Edit::decode(self.slots[head % Self::CAPACITY].load(Ordering::Relaxed))
    }
    /// Remove the oldest edit after it has been delivered. Consumer only.
    pub fn pop(&self) {
        let head = self.head.load(Ordering::Relaxed);
        if head != self.tail.load(Ordering::Acquire) {
            self.head.store(head.wrapping_add(1), Ordering::Release);
        }
    }
    pub fn is_empty(&self) -> bool {
        self.head.load(Ordering::Acquire) == self.tail.load(Ordering::Acquire)
    }
}

impl Default for EditQueue {
    fn default() -> Self {
        Self::new()
    }
}
