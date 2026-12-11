# 0308: AUv3 on the generic export layer

**Date:** 11 December 2026  
**Status:** Prototype (macOS); offline evidence only.

## Context

The 0.2.0 plan (section 5) asks for AUv3 on the generic export layer, which
also carries the AUv3 parts of section 1 (MIDI event lists, the MPE property)
and section 2 (f64 products behind f32 host buffers). RAVET already had an
AUv3 reference ([decision 0153](0153-auv3-mobile-native-adapters.md)), but it
drives the older paired native-state ABI with one main bus and the Gain
product only. The generic AUv2 adapter
([decision 0284](0284-native-auv2-product-adapter.md)) shows the mappings a
product table needs on Apple's AU model.

## Decision

- **One `AUAudioUnit` subclass over `RavetPlugin.h`.** `adapters/auv3` is
  written against the same table as the other adapters and reuses the AUv2
  table check, metadata reader, bus map, transport rules and SysEx helpers.
  It needs no AudioUnitSDK. The earlier reference stays as it is.
- **Packaging.** The adapter is a dylib in the extension's `Frameworks`,
  beside the product dylib, with a stub executable (`NSExtensionMain`) and a
  minimal container app. In-process contracts load the shipped dylib.
  Objective-C class names carry a hash of the plug-in ID. The extension is
  sandboxed (PlugInKit requires it) and ad hoc signed; products sign for
  distribution.
- **Same semantics as AUv2.** Element order for auxiliary buses, channel
  capabilities, physical parameter values, state dictionary keys (the
  envelope under `RAVET` with the ClassInfo identity keys), bypass mapping,
  latency/tail refresh, MIDI output order and the `Midi2` choice of UMP output
  follow the AUv2 adapter, so a product behaves alike in both AU flavours.
- **The table's cache is the parameter store.** Tree observers write it;
  a main-run-loop timer publishes changes that did not come from the tree
  (render automation, editor, recall) without echoing them back.
- **Ramps continue across render calls**, unlike AUv2 (whose scheduled ramps
  must fit the current buffer), because AUv3 hosts send one ramp event for
  the whole duration. When a block would exceed 1,024 events, ramp points are
  thinned rather than the block rejected.
- **Editor.** Products with an editor are `com.apple.AudioUnit-UI`
  extensions whose principal class is an `AUViewController` hosting the web
  editor in its view; products without one are `com.apple.AudioUnit`
  extensions with a plain factory, so hosts show their generic view.
- **Identity.** By default the AUv3 shares the product's AU identity with the
  AUv2, so presets and sessions can move between them; `--au-subtype` gives a
  separate identity when both must be registered.
- **macOS only.** The editor hosting is AppKit; iOS is neither built nor
  claimed.

## Alternatives rejected

- **Extending the decision 0153 adapter.** Its native-state ABI has no
  auxiliary buses, note models, SysEx, precision or web editor; porting the
  table into it would have duplicated the AUv2 mappings anyway.
- **Building the adapter into the extension executable.** An executable
  cannot be loaded by in-process contracts, so they would test a copy rather
  than the shipped binary.
- **AUv2-style rejection of ramps that cross the buffer.** AUv3 hosts
  schedule ramps by duration, so rejection would drop ordinary automation.

## Consequences

- Six mocks, the Delay, the MPE Synth, the Evidence Synth and an f64 fixture
  pass in-process contracts, `auval -v` (out of process, as a version 3
  implementation) and an out-of-process host check on macOS arm64; see
  [work status](../WORK_STATUS.md#auv3-generic).
- No DAW has loaded these extensions. Logic, GarageBand and other hosts,
  iOS, x86_64, real-time deadlines and production signing remain open.
- Factory presets (`factoryPresets`, `currentPreset`) are not implemented;
  auval's bridge warns about `CurrentPreset`.
