# 0300: Per-instance product state and editor sessions in the plug-in export layer

**Date:** 9 November 2026  
**Status:** Prototype in `ravet-plugin` (CLAP export and native table) and the
VST3 adapter. Evidence: offline only, on macOS arm64 (see
[work status](../WORK_STATUS.md#instance-state)). No host has exercised it yet.

## Context

The 0.1.0 export layer described a product with static functions only.
`PluginExport` had no per-instance object, so:

- the state envelope's product extra data (up to 16 MiB) was always written
  empty, and a product could not save anything besides parameter values;
- `editor_message` could not tell which instance an editor belonged to, and an
  editor received parameter values and replies to its own messages only.

That ruled out products whose state is more than parameters, such as an
emulated machine with its memory, front panel and display. The first such
product is an Eventide H3000 emulation, which needs its machine snapshot saved
with the session and a front-panel editor that sends key presses to its own
machine and receives the display. "Product extra state saved by the generic
exports" is also an open 0.2.0 item.

Processors cannot carry this state. Formats create a processor more than once
per instance: the CLAP export creates one per activation, and every format
recreates the processor after a panic.

## Decision

- **An instance object.** `PluginExport::create_instance` (provided) returns
  `Arc<dyn Instance<Self::Processor>>`, created once per plug-in instance on
  the main thread. `Instance<P>::processor` creates each processor, so the
  product hands its processors whatever they share with the instance.
- **The object-safe part.** `InstanceState` (`Send + Sync`) has three provided
  hooks, all called on the main thread:
  - `save_extra`: the envelope's extra data.
  - `load_extra`: called after migration or import and before parameter values
    are applied. An error rejects the whole state, as other restore failures
    do.
  - `editor_session`: an `EditorSession` per loaded editor page.

  Format code keeps it as `Arc<dyn InstanceState>`, so the CLAP shared state
  stays non-generic.
- **Editor sessions.** `EditorSession::message` replaces the static message
  hook for that page; `update` is polled with the snapshots, about 20 times per
  second, and its result is sent as a `product` message. Parameter changes go
  first when both changed, so a session that updates on every poll cannot
  starve parameter snapshots. A page that sends `ready` again gets a new
  session, which resends everything. The protocol is unchanged.
- **Compatibility.** The default instance (`Stateless`) has no extra data,
  creates processors with `PluginExport::create` and routes editor messages
  to `PluginExport::editor_message`, so existing products behave as before.
- **Two-call saves.** `save_state` keeps the bytes encoded for a size query
  and returns them on the copy that follows, so the two calls agree while a
  running product's extra state changes in between.
- **VST3.** The controller has its own table instance, which mirrors parameter
  values for the host. In process, the component registers its instance under
  a process-unique token and announces it to the controller
  (`RAVET.Instance`, `RAVET.Hello`), and the controller opens the editor on
  that instance. It collects editor edits from both instances. Out of process,
  or without a connection, the editor stays on the mirror.

## Rejected alternatives

- **An associated `Instance` type on `PluginExport`.** Associated type defaults
  are unstable, so every existing product would have had to name one.
- **Downcasting an untyped instance in the product.** The typed
  `Instance<P>::processor` keeps the cast in the CLAP export, which stores the
  instance once as `Box<dyn Any>` and recovers it exactly.
- **Processor-owned extra state.** Save and load run on the main thread while
  the audio thread owns the processor, and processors are recreated.

## Consequences

- Products with instance state get extra state in every generic format
  (CLAP, VST3, AUv2, AAX, LV2), because the adapters already pass the envelope
  through byte for byte.
- The LV2 editor still runs on a mirror instance in its own UI binary, so
  product sessions there see a separate instance; products needing the
  processing instance in their editor are not supported in LV2 editors.
- A VST3 controller's mirror also creates a product instance and loads state
  into it. Products with costly instances pay that once per controller.

## Amendment: VST3 controller state (13 December 2026)

A REAPER session save and reopen on Linux showed VST3 losing extra state that
the product changed while processing (a SysEx-set value in the RAVET Host
Fixture): the host restores the component's state, then the controller's, and
the controller sent its mirror's whole envelope to the component. The mirror
never sees extra state change on the component, so its stale copy replaced the
restored one. The controller now restores its mirror and sends the component
each writable parameter's value (`RAVET.Value`); it no longer sends the
envelope. Parameter values from controller state still reach a component that
missed edits while processing was suspended; the component's own state stays
authoritative for extra state. Out of process, extra state an editor changes on
the mirror therefore reaches the component only as far as it did before through
the component's saved state, which is none. The VST3 mock contracts cover the
restore order with a mock that saves extra data
([work status](../WORK_STATUS.md#host-evidence-0-2-0-linux)).
