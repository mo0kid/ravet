# 0312: Parameter values the processor sets itself

**Date:** 13 December 2026  
**Status:** Prototype in `ravet-plugin` (CLAP export, native table, standalone
runner) and the VST3, AUv2, AUv3, AAX and LV2 adapters, with offline macOS
arm64 evidence only (see
[work status](../WORK_STATUS.md#processor-parameter-output)).

## Context

The generic export layer ([decision 0281](0281-generic-export-layer.md))
carried parameter changes from the host and from the editor to the processor,
never the other way. A product whose processor changes a parameter, such as
DW-303's RUN, which its sequencer and its panel's RUN/STOP button change
inside the processor, left the host's value stale: automation recorded the
old value, a saved session restored it, and the host's control showed it.
Read-only parameters (meters and status) were documented as "written by the
processor", and some adapters already reflected them from the parameter
cache, but no processor could write the cache. DW-303 0.1.x, built with
another framework, reported such changes to CLAP, VST3, AU and AAX hosts.

The processor runs on the audio thread and owns no reference to the export's
cache; it receives `ProcessBlock`s, whose `output_events` are caller-owned and
bounded. Hosts want processor changes in different places and threads: CLAP
and VST3 as output events of the block, AU listeners and AAX automation on
the main thread, LV2 through output control ports.

## Decision

- **Product API.** The processor sets a parameter by pushing an
  `EventData::ParameterValue` event (host ID, physical value) into the block's
  `output_events`; `ravet_plugin::set_parameter(block, offset, id, value)`
  does this. It pushes into caller-owned storage, so it never allocates or
  locks.
- **Which parameters.** Read-only parameters (`Parameter::read_only`) and
  parameters marked `Parameter::processor_editable`. Values for any other
  parameter are ignored, so a processor cannot silently move a host-owned
  parameter. The bypass parameter cannot be processor-editable
  (`ProductError::InvalidBypass`).
- **One innermost layer for every format.** `ParameterOutput` wraps the
  product's processor inside the note-model, policy and denormal layers in
  CLAP, the native table and the standalone runner. Products with such
  parameters are prepared with `PARAMETER_OUTPUT_EVENTS` (256) more output
  events than their note output, so a product without a note output still has
  `output_events`. After every block that does not fault, the layer clamps and
  snaps each value and, when it differs from the cache, writes it to the
  shared `ParameterCache` and marks the parameter; gestures the processor
  emits are dropped, and its other events continue to the note output
  unchanged. Products without such parameters pass through untouched.
- **Coalescing marks, not a queue.** `ParameterCache` keeps one atomic bit
  per parameter. Formats take the marks (`take_processor_changes`) and read
  the current value, so a parameter changed many times between reports is
  reported once, with its latest value. A queue would preserve intermediate
  values, but it can overflow when a main-thread timer drains it, and a
  coalesced value is what hosts display and record anyway. A state load
  clears the marks.
- **Reported as edits.** A processor-editable change reaches the host as a
  complete gesture (begin, value, end), like an editor edit, so hosts record
  it as automation; a read-only change is a value only. Exports do not send
  the value back to the processor.
- **Per format:**
  - CLAP: `CLAP_EVENT_PARAM_GESTURE_BEGIN`/`PARAM_VALUE`/`GESTURE_END` (value
    only for read-only) in the block's output events, at the block's last
    frame, after the processor's own events; also from `params.flush`. A
    change the host's queue refuses is reported in the next block.
  - Native table: a new tail field, `take_parameter_changes`, guarded by
    `RAVET_PLUGIN_ENTRY_HAS` (read through `ravet_plugin_take_parameter_changes`),
    and a parameter flag, `RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE` (32).
    It returns one `RavetPluginEditV1` per changed parameter (kind `VALUE`,
    the current value) from any thread. Older tables report nothing.
  - VST3: on the audio thread after `process`, output parameter changes at
    the block's last frame; for editable parameters the component also tells
    the controller (`RAVET.Edit`), which performs `beginEdit`, `performEdit`
    and `endEdit` on its timer, so the host records automation.
  - AUv2: on the 30 Hz main-thread timer, `AUEventListenerNotify` with begin
    gesture, value change and end gesture (value change only for read-only).
    `GetParameter` already reads the cache.
  - AUv3: on its timer, `setValue:originator:atHostTime:eventType:` with
    touch, value and release on the parameter tree.
  - AAX: on `TimerWakeup`, `SetParameterNormalizedValue`, which posts touch,
    set and release to the automation delegate. Read-only values keep
    following the cache as before.
  - LV2: has no way for a plug-in to write its input control ports. Each
    processor-editable parameter gets a control output, `<symbol>_out`,
    after every other port, carrying the cache value after each block; the
    generic UI's mirror follows it. Read-only parameters already were control
    outputs.
  - Standalone runner and web editors: the editor polls the cache, so the
    panel shows processor changes; the runner does not send them back to the
    processor.

## Consequences

- DW-303 marks RUN `processor_editable()` and calls `set_parameter` when its
  sequencer or panel changes it; hosts and sessions follow in every format.
- Meters and other read-only values now work as documented in every format.
- Processor changes are not sample-accurate in the host: CLAP and VST3 place
  them at the block's last frame, AU and AAX report them on the next timer
  tick (about 33 ms), and intermediate values between reports are lost.
- While a host plays automation it may overwrite the processor's value with
  the recorded one; a processor must treat incoming parameter events as
  ordinary sets. In LV2 the host's input control keeps the host's value, so a
  host that resends its controls (the adapter itself resends them after each
  activation) returns the parameter to that value.
- Existing products need no source change and behave as before:
  `Parameter`, `ParameterCache` and the table only gained members, and tables
  built before this decision keep working with newer adapters.
- No DAW has been run. Evidence: Rust unit tests, an in-process CLAP host,
  VST3 contracts and the SDK validator on the mock module, AUv2 and AUv3
  in-process contracts, AAX synthetic-host tests and LV2 contracts with a
  mock that changes a parameter from its processor.
