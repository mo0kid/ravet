use super::*;
use ravet_foundation::Transport;
use std::slice;
/// Concrete C-layout planar bus for one sample precision. Channel pointer arrays
/// cover the declared counts; samples cover active frames. Zero-frame processing
/// permits null arrays/sample pointers. Preparation order includes zero-sided buses.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NativePlanarBus<S: Sample> {
    pub input_channels: u32,
    pub output_channels: u32,
    pub inputs: *const *const S,
    pub outputs: *const *mut S,
}
/// A host buffer precision the adapter can exchange with internal precision `S`.
///
/// Implemented for `f32` and `f64` in both directions. Equal precisions copy
/// unchanged. f32 host samples widen exactly into f64 processing; f64 results
/// narrow to the nearest f32 with Rust `as` semantics: finite values beyond
/// the f32 range become infinities, NaN stays NaN, and results below the f32
/// normal range may round to subnormals or zero. f64 host samples narrow the
/// same way into f32 processing, and f32 results widen exactly.
pub trait HostSample<S: Sample>: Sample {
    /// The internal value for one host input sample.
    fn to_internal(self) -> S;
    /// The host value for one internal output sample.
    fn from_internal(sample: S) -> Self;
}
impl HostSample<f32> for f32 {
    fn to_internal(self) -> f32 {
        self
    }
    fn from_internal(sample: f32) -> f32 {
        sample
    }
}
impl HostSample<f64> for f64 {
    fn to_internal(self) -> f64 {
        self
    }
    fn from_internal(sample: f64) -> f64 {
        sample
    }
}
impl HostSample<f64> for f32 {
    fn to_internal(self) -> f64 {
        f64::from(self)
    }
    fn from_internal(sample: f64) -> f32 {
        sample as f32
    }
}
impl HostSample<f32> for f64 {
    fn to_internal(self) -> f32 {
        self as f32
    }
    fn from_internal(sample: f32) -> f64 {
        f64::from(sample)
    }
}
/// Render status and typed generated events borrowed until the next adapter call.
/// Faults expose no events. Consumers own format conversion/delivery/refusal.
#[derive(Debug)]
pub struct NativeProcessReport<'a> {
    pub status: ProcessStatus,
    pub events: &'a [Event],
}
fn aligned<S>(p: *const S) -> bool {
    (p as usize).is_multiple_of(align_of::<S>())
}
pub(crate) unsafe fn silence<S: Sample>(buses: &[NativePlanarBus<S>], frames: usize) {
    if buses.len() > crate::NATIVE_PROCESSOR_MAXIMUM_BUSES || frames > 65536 || frames == 0 {
        return;
    }
    for bus in buses {
        if bus.output_channels > 64 || bus.outputs.is_null() || !aligned(bus.outputs) {
            continue;
        }
        for channel in 0..bus.output_channels as usize {
            // SAFETY: `outputs` is nonnull and aligned, and the caller's array covers
            // `output_channels`.
            let output = unsafe { *bus.outputs.add(channel) };
            if !output.is_null() && aligned(output) {
                // SAFETY: nonnull and aligned; the caller guarantees the channel covers `frames`
                // samples.
                unsafe { slice::from_raw_parts_mut(output, frames) }.fill(S::default());
            }
        }
    }
}
impl<S: Sample> NativeAudioAdapter<S> {
    /// Validate the complete shape/event prefix before invoking the processor,
    /// copy every input before any host output write, and expose generated events.
    /// Pointer/shape/input faults silence supported declared output prefixes;
    /// backing tails are retained. Backend faults keep advanced processor history.
    /// A contained processing panic poisons this adapter until fresh preparation.
    /// Normal processing has no allocation; exceptional panic handlers may allocate.
    ///
    /// # Safety
    /// Use the same exclusively owned, prepared processor. All nonnull foreign
    /// pointer arrays/sample ranges must be live, aligned and valid for declared
    /// channels/frames, even on rejection; arrays/counts must not change during
    /// this call. Input/output sample ranges may alias; overlapping outputs reject.
    /// Metadata, events, processor and adapter storage must not overlap writable
    /// samples. No concurrent rendering, reset, control access or destruction.
    pub unsafe fn process_native<P: Processor<S>>(
        &mut self,
        processor: &mut P,
        buses: &[NativePlanarBus<S>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'_> {
        // SAFETY: forwarded unchanged under this function's contract.
        unsafe { self.convert(processor, buses, frames, events, transport, |x| x, |x| x) }
    }
    /// As [`process_native`](Self::process_native), with host buffers of
    /// precision `H` converted to and from the adapter's precision `S` while
    /// copying ([`HostSample`]). Inputs convert into prepared scratch before
    /// any output write, so aliasing rules are unchanged; no allocation occurs.
    ///
    /// # Safety
    /// As for [`process_native`](Self::process_native), with every sample
    /// pointer addressing `H` values.
    pub unsafe fn process_native_from<H: HostSample<S>, P: Processor<S>>(
        &mut self,
        processor: &mut P,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
    ) -> NativeProcessReport<'_> {
        // SAFETY: forwarded unchanged under this function's contract.
        unsafe {
            self.convert(
                processor,
                buses,
                frames,
                events,
                transport,
                H::to_internal,
                H::from_internal,
            )
        }
    }
    #[allow(clippy::too_many_arguments)]
    unsafe fn convert<H: Sample, P: Processor<S>>(
        &mut self,
        processor: &mut P,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
        to_internal: fn(H) -> S,
        from_internal: fn(S) -> H,
    ) -> NativeProcessReport<'_> {
        let result = if self.poisoned {
            Err(ProcessError::BackendFailure)
        } else {
            // SAFETY: this function's caller contract covers every pointer `render` reads or
            // writes.
            match catch_unwind(AssertUnwindSafe(|| unsafe {
                self.render(
                    processor,
                    buses,
                    frames,
                    events,
                    transport,
                    to_internal,
                    from_internal,
                )
            })) {
                Ok(result) => result,
                Err(_) => {
                    self.poisoned = true;
                    Err(ProcessError::BackendFailure)
                }
            }
        };
        match result {
            Ok((status, count)) => NativeProcessReport {
                status,
                events: &self.generated[..count],
            },
            Err(error) => {
                // SAFETY: this function's caller contract; `silence` rechecks null, alignment and
                // limits.
                unsafe { silence(buses, frames) };
                NativeProcessReport {
                    status: ProcessStatus::Fault(error),
                    events: &[],
                }
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    unsafe fn render<H: Sample, P: Processor<S>>(
        &mut self,
        processor: &mut P,
        buses: &[NativePlanarBus<H>],
        frames: usize,
        events: &[Event],
        transport: Transport,
        to_internal: fn(H) -> S,
        from_internal: fn(S) -> H,
    ) -> Result<(ProcessStatus, usize), ProcessError> {
        if frames > self.config.maximum_frames() {
            return Err(ProcessError::TooManyFrames {
                frames,
                maximum: self.config.maximum_frames(),
            });
        }
        if buses.len() != 1 + self.config.auxiliary_buses().len() {
            return Err(ProcessError::LayoutMismatch);
        }
        let layouts = std::iter::once(self.config.layout())
            .chain(self.config.auxiliary_buses().iter().copied());
        let mut ranges = [(0usize, 0usize); CHANNELS];
        let mut used = 0;
        for (bus, layout) in buses.iter().zip(layouts) {
            if bus.input_channels as usize != layout.input_channels()
                || bus.output_channels as usize != layout.output_channels()
            {
                return Err(ProcessError::LayoutMismatch);
            }
            if frames == 0 {
                continue;
            }
            if (bus.input_channels > 0 && (bus.inputs.is_null() || !aligned(bus.inputs)))
                || (bus.output_channels > 0 && (bus.outputs.is_null() || !aligned(bus.outputs)))
            {
                return Err(ProcessError::LayoutMismatch);
            }
            for channel in 0..bus.input_channels as usize {
                // SAFETY: `inputs` is nonnull and aligned, and the caller's array covers
                // `input_channels`.
                let input = unsafe { *bus.inputs.add(channel) };
                if input.is_null() || !aligned(input) {
                    return Err(ProcessError::LayoutMismatch);
                }
            }
            for channel in 0..bus.output_channels as usize {
                // SAFETY: `outputs` is nonnull and aligned, and the caller's array covers
                // `output_channels`.
                let output = unsafe { *bus.outputs.add(channel) };
                if output.is_null() || !aligned(output) {
                    return Err(ProcessError::LayoutMismatch);
                }
                let start = output as usize;
                let end = start
                    .checked_add(frames * size_of::<H>())
                    .ok_or(ProcessError::LayoutMismatch)?;
                if ranges[..used].iter().any(|&(a, b)| start < b && a < end) {
                    return Err(ProcessError::LayoutMismatch);
                }
                ranges[used] = (start, end);
                used += 1;
            }
        }
        let mut input_index = 0;
        for bus in buses {
            for channel in 0..bus.input_channels as usize {
                if frames > 0 {
                    // SAFETY: every input pointer was checked nonnull and aligned above, and covers
                    // `frames` samples by contract; it is copied before any output is written, so
                    // aliasing is safe.
                    let source = unsafe { slice::from_raw_parts(*bus.inputs.add(channel), frames) };
                    for (scratch, sample) in
                        self.inputs[input_index][..frames].iter_mut().zip(source)
                    {
                        *scratch = to_internal(*sample);
                    }
                }
                input_index += 1;
            }
        }
        let (status, count) = self.run(processor, frames, events, transport)?;
        let mut output_index = 0;
        for bus in buses {
            for channel in 0..bus.output_channels as usize {
                if frames > 0 {
                    // SAFETY: output pointers were checked nonnull, aligned and pairwise disjoint
                    // above and cover `frames` samples by contract; the prepared scratch never
                    // overlaps host samples.
                    let destination =
                        unsafe { slice::from_raw_parts_mut(*bus.outputs.add(channel), frames) };
                    for (sample, scratch) in destination
                        .iter_mut()
                        .zip(&self.outputs[output_index][..frames])
                    {
                        *sample = from_internal(*scratch);
                    }
                }
                output_index += 1;
            }
        }
        Ok((status, count))
    }
}
