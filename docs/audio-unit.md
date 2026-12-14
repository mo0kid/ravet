# AudioUnit exports (v2 and v3)

## Generic native adapter (0.1.0 prototype)

`adapters/auv2` builds any local product exporting `ravet_plugin_v1()` as an
AUv2 component, using Apple's external AudioUnitSDK directly. Effects derive
from `AUEffectBase`, instruments from `MusicDeviceBase`, and audio-backed MIDI
effects from `AUMIDIEffectBase`. This implements the native AU choice in
[decision 0281](decisions/0281-generic-export-layer.md); there is no VST3 module
inside this component.

```sh
CARGO_BUILD_JOBS=2 python3 scripts/bundle-au.py --plugin delay \
  --audio-unit-sdk /path/to/AudioUnitSDK --validate
```

This builds only the chosen product and the native adapter. The SDK path must
be an Apple source checkout with `include/AudioUnitSDK` and `src/AudioUnitSDK`
(1.4.0 was exercised), rather than JUCE's flattened SDK snapshot. Fetch it with

```sh
python3 scripts/fetch-audio-unit-sdk.py "$HOME/Library/Application Support/ravet/sdks/AudioUnitSDK"
```

which downloads Apple's `AudioUnitSDK-1.4.0` tag from GitHub, checks a SHA-256
pin before opening it, and extracts only `include/AudioUnitSDK`,
`src/AudioUnitSDK` and the Apache-2.0 `LICENSE.txt`. Point `[sdks] audio_unit`
in a [`ravet-sdks.toml`](bundle-plugin.md) at the result (for the per-user file
above, `audio_unit = "sdks/AudioUnitSDK"`) so builds need no flag. Nothing is
vendored in this repository. CMake, Xcode's command-line tools and
Python 3.11 or later are required. The default build architecture is the current
machine's architecture; recorded execution is macOS arm64 only. The
[support matrix](support-matrix.md) separates the component/validator receipts
from the manual Delay run in Logic Pro (version not recorded).

For a separate consumer, pass `--manifest-path /path/to/product/Cargo.toml`.
Its `cdylib` must use `export_plugin!` with `ravet-plugin` feature `native`
(umbrella `plugin-native`). Alternatively, `--product-library /path/to/product.dylib`
uses an already built trusted local library. The build runs a small metadata
tool that loads this library and calls `ravet_plugin_v1`; use trusted binaries.
`--build-dir` selects the output directory. The default delay output is
`target/au-native/delay/AU/ravet_au.component`.

The product table supplies the AudioComponents name, version and type/subtype/
manufacturer, parameter IDs, channel layouts and editor class identity. The
component contains its product dylib in `Contents/Frameworks`, with a unique
install name and a relative loader path. It includes RAVET/Apple licence
notices and receives an ad hoc signature. Production signing remains a consumer
responsibility. `--native-editor` is a legacy-reference option; the native
adapter automatically advertises an editor when the table declares one.

### Parameters, audio and state

AU parameters use the product's permanent host IDs and **physical values**.
Ranges, units, automation/read-only/hidden flags and logarithmic display hints
come from the table. Integer-spaced stepped ranges expose indexed value strings;
other stepped ranges retain their physical ranges and snap through the table.
String conversion properties call the product's text functions, so
[value names](plugin-export.md#value-names-and-display-ranges) are the indexed
value strings (every named parameter has integer steps) and display ranges reach
`ParameterStringFromValue`/`ParameterValueFromString`.

Main-thread host changes call `set_value`, so a state save before rendering
includes them. Non-main parameter changes, scheduled immediate/ramped parameters
and MIDI input enter a fixed 1,024-event render queue. Scheduling/MIDI producers
must be serialized with rendering, as must stopped prepare/reset/retirement.
Schedule lists preflight completely before queue mutation. Ramps expand to
per-sample physical events within this bound, with a boundary endpoint carried
to offset zero of the next render. Events beyond the current render boundary
reject the block; multi-block ramps are not implemented. Same-offset order is
preserved. The table owns automation/bypass policy and denormal handling.

The current audio profile is one main bus, planar native f32, 1..65,536 frames,
0..64 input channels and 1..64 output channels. All advertised layouts must
agree on whether an input bus exists. Mono packed f32 is also accepted. The
product's [auxiliary buses](plugin-export.md#auxiliary-buses-and-sidechains)
follow as extra input/output elements, named after the bus, with fixed channel
counts and the main element's sample rate. An unconnected or failing auxiliary
input is silent (a failing main input still faults the block); output elements
are rendered together once per render cycle. Without a main input, an
auxiliary input becomes input element 0 and the advertised channel table
reports its channel count as the input count, because hosts and auval read
input element 0 as the main input. Effect-based units without a main input
(MIDI effects, `aumf`) skip the SDK effect base's initialization, which reads
input element 0. The adapter needs AudioUnitSDK 1.4 or later; CMake stops with
a message on older copies (detected by `GetBufferListOrError`). There is no f64
negotiation. The product may
impose tighter limits. Malformed blocks fail with silence on supported output
prefixes; backing tails remain outside the processing range.

ClassInfo and ClassInfoFromDocument dictionaries store the unchanged versioned
`save_state` envelope as CFData under `RAVET`, alongside standard component
identity and preset-name keys. Restore validates the dictionary and delegates
all-or-none decoding/import/migration to `load_state`. Without a `RAVET` key,
restore reads the product's [legacy key](plugin-export.md#saved-state), if it
has one, so sessions from an earlier version load. The bypass property maps
to `bypass_index` and is included in complete state recall. This differs from
the historical VST3 wrapper's separate bypass preservation below.

Latency and tail are cached from `timing` after preparation and between render
calls. Changes schedule main-run-loop property notifications, including
`latency_changed` and tail changes without latency changes. Infinite tails use
positive infinity. Host beat/tempo, signature and transport callbacks are
validated through `RavetAuTransport.hpp` at block start. A transport sample
position within Float64 residue of an integer (REAPER reports, for example,
`3584.0000000000005`) is canonicalized to that integer. A malformed tuple,
including a genuinely fractional position, still makes the block output silence
and return an error without calling the product
([decision 0294](decisions/0294-au-transport-sample-residue.md)). Short MIDI input maps
to native MIDI events; declared note output uses the bounded
`kAudioUnitProperty_MIDIOutputCallback` path. Missing/rejecting output callbacks
do not undo audio or replay events; callback changes require an uninitialized
unit. Products that [declare SysEx](plugin-export.md#sysex) receive
`MusicDeviceSysEx` calls and SysEx in MIDI packet lists (AUBase passes each
packet from `F0` to its end) as SysEx7 records at offset 0, and SysEx7 in MIDI
event lists unchanged; their SysEx goes out as one MIDI packet list per message
after the block's short messages, or in MIDI 2.0 event lists for `Midi2`
products with UMP output. The mock contracts sent a ten-byte message through
every mock and got it back whole. MusicDevice StartNote/StopNote,
factory-program catalogues and MIDI-only zero-audio layouts are not implemented.

### Factory presets (0.2.0 prototype)

Products with [factory presets](plugin-export.md#factory-presets) answer
`kAudioUnitProperty_FactoryPresets` with their names, numbered from 0 in
product order. Setting `kAudioUnitProperty_PresentPreset` to one of those
numbers loads the preset's envelope (on the main thread), makes it the present
preset and notifies parameter listeners; an unknown number is rejected. Saved
state (`ClassInfo`) now carries the present preset's name; before, it always
carried the product name because the adapter read the property through the
wrong accessor. Offline evidence: contracts on all nine mocks and `auval` on
the effect and instrument mocks ("HAS FACTORY PRESETS" lists both). No host
preset menu has been checked yet.

### MPE and MIDI 2.0 (0.2.0 prototype)

For products whose [note model](plugin-export.md#note-models-mpe-and-midi-20)
is not MIDI 1, `kAudioUnitProperty_SupportsMPE` reads 1. `Midi2` products also
report `kAudioUnitProperty_AudioUnitMIDIProtocol` as MIDI 2.0; AudioToolbox then
delivers MIDI input, including `MusicDeviceMIDIEvent` calls, through
`MusicDeviceMIDIEventList` as MIDI 2.0 UMP (a MIDI 1 note-on with velocity 100
arrived as a MIDI 2.0 note-on with velocity 0xC924, the Min-Center-Max value).
Every complete UMP of an event list reaches the table at the call's offset;
a malformed or over-full list adds nothing. `kAudioUnitProperty_HostMIDIProtocol`
is accepted and recorded (hosts set it before the event-list callback). A
`Midi2` product whose host sets `kAudioUnitProperty_MIDIOutputEventListCallback`
before initializing asks the table for UMP output and sends one MIDI 2.0 event
list per sample offset, with the render's sample time plus the offset and the
offset as packet time stamp. When a host sets only the legacy
`kAudioUnitProperty_MIDIOutputCallback`, AudioToolbox installs its own
event-list callback and translates to MIDI 1 for the host: the contracts saw
the exact bytes and sample offset arrive there. Other products' output stays
MIDI 1 through the legacy callback. Offline evidence: the `--mock midi2`
contracts and `auval`, and the MPE synth example's contracts. Logic Pro 13.0.1
plays the MPE synth as both AUv2 and AUv3 from a ROLI Lightpad Block, keeping
the expressions of each note separate
([owner run](WORK_STATUS.md#logic-mpe-0-2-0)). Whether Logic sends MIDI 2.0
event lists to an AUv2 is still unknown.

### Cocoa lifetime and validation

The Cocoa factory calls `editor_open` with `VIEW_COCOA`, fits every
`setFrameSize:` to the product's size rule (`ravet_plugin_editor_constrain`: its
minimum to four times its size, keeping its aspect ratio when the product asks;
[decision 0313](decisions/0313-value-labels-and-editor-size.md)), and closes the editor before destroying the product. A 30 Hz
main-run-loop timer calls `editor_idle`, drains `take_edits`, and reports
begin/value/end gestures through `AUEventListenerNotify`. The same timer takes
the parameters the [processor changed
itself](plugin-export.md#parameters-the-processor-changes) (`take_parameter_changes`,
[decision 0312](decisions/0312-processor-parameter-output.md)): an editable
parameter becomes a begin gesture, value change and end gesture, a read-only
one a value change. `GetParameter` reads the cache, so hosts see the new value
at once. The NSView and timer
hold **weak lifetime tokens**. A host may retain the view after disposing the AU;
subsequent view resizing and destruction cannot reach the retired instance.
Control calls marked MAIN by the table are dispatched to the AppKit thread.
Hosts must provide a running main loop for these calls and notifications.

`--validate` runs in-process actual-component contracts; the supplied product
smoke fixture expects a stereo layout and, except for Evidence Synth, an editor. Other products can build
without this fixture. For the delay it also
checks the 120 BPM eighth-note impulse at sample 2,000 at 8 kHz, state saved
before render, complete bypass recall, offset-16 automation and dynamic tail.
It also replays REAPER 7.82's 48 kHz/512-frame calling pattern, with transport
samples one ulp off whole block starts: fixed 100 ms echoes must land at
exactly +4,800 and synced eighth-note echoes at 150 BPM at exactly +9,600. The
generic host callback reports 456 plus one ulp for every product.
The mock exercises effects, instruments and audio-backed MIDI effects:

```sh
python3 scripts/bundle-au.py --mock effect \
  --audio-unit-sdk /path/to/AudioUnitSDK --validate
python3 scripts/validate-au-mock.py \
  target/au-native/mock-effect/AU/ravet_au.component \
  --log target/au-native/mock-effect/auval.log
# Repeat with --mock instrument or --mock midi and the corresponding directory.
```

The validator script accepts only the test identities `aufx/RvT1/RvTs`,
`aumu/RvI1/RvTs` and `aumf/RvM1/RvTs`, refuses to overwrite an existing component,
and removes its temporary user Components installation in `finally`. It retries
only asynchronous discovery failures. On macOS 27.0.1 arm64/Xcode 27.1, all
three returned exit 0, `AU VALIDATION SUCCEEDED.` Actual-component contracts
also passed three retained-view disposal cycles per variant and the real delay.
See [work status](WORK_STATUS.md) for exact commands and evidence. These results
do not establish a DAW, device, callback deadline, sandbox, commercial-signing
or x86_64 support claim.

## AUv3 app extension (0.2.0 prototype)

`adapters/auv3` builds any local product exporting `ravet_plugin_v1()` as an
AUv3 app extension inside a minimal macOS container app. It is an
`AUAudioUnit` subclass written against the same native table as the AUv2
adapter, so the product needs no extra code. It uses only Apple's system
frameworks (AudioToolbox, AVFoundation, CoreAudioKit, CoreMIDI); no
AudioUnitSDK is needed. The design is
[decision 0308](decisions/0308-auv3-generic.md).

```sh
CARGO_BUILD_JOBS=2 python3 scripts/bundle-auv3.py --plugin delay --validate
```

The output is `target/auv3-native/<plugin>/AUv3/<Product>.app`:

```text
<Product>.app/Contents/MacOS/RavetAUv3Container        container app (shows nothing, exits)
<Product>.app/Contents/PlugIns/<Product>.appex/
    Contents/MacOS/RavetAUv3Extension                   NSExtensionMain stub
    Contents/Frameworks/libravet_auv3_<hash>.dylib      the adapter
    Contents/Frameworks/libravet_<hash>.dylib           the product
```

The adapter is a dylib rather than part of the extension executable so that
the in-process contracts can load the exact shipped binary. Its Objective-C
classes carry a per-product suffix, so several RAVET extensions can share a
host process. Options match the AUv2 script: `--manifest-path`,
`--product-library`, `--mock effect|instrument|midi|sidechain|stems|midi2` and
`--build-dir`. `--au-subtype XXXX` replaces the subtype, for example to keep an
installed AUv2 of the same product apart while validating (both formats share
the product's identity by default, and a host then sees two components with
one identity). The bundle is ad hoc signed, inside out; the extension carries
the `com.apple.security.app-sandbox` entitlement, which PlugInKit requires.
Production signing, notarization and distribution are the product's
responsibility.

Nothing is installed or registered unless `--register` is given. It registers
the container with LaunchServices (`lsregister -f`) and the extension with
PlugInKit (`pluginkit -a`) in place, waits for the AudioComponent registry,
runs `auval -v` and the out-of-process host check
(`tools/auv3-plugin-validation/host.mm`), and always unregisters
(`pluginkit -r`, `lsregister -u`). It refuses to start when a component with
the same type, subtype and manufacturer is already registered. Launching the
container app once also registers the extension, as for any AUv3.

### What the extension carries

| Area | AUv3 mapping |
|---|---|
| Identity | `AudioComponents` in the extension's Info.plist from the table (type, subtype, manufacturer, version, name); `sandboxSafe` true; principal class is the factory |
| Buses | Main bus, then one `AUAudioUnitBus` per auxiliary bus direction, named after the bus with fixed channel counts, as in AUv2. `channelCapabilities` lists the layouts (a sidechain at input bus 0 when there is no main input). Noninterleaved f32; auxiliary buses follow the main bus's sample rate. An unconnected or failing auxiliary input is silent; a failing main input faults the block. Several output buses render once per cycle and are copied out per bus |
| Parameters | `AUParameterTree` with the table's host IDs as addresses, keys as identifiers, physical ranges, units, flags and indexed value strings; text through the table. The table's cache is the storage: tree observers call `set_value`, and a 30 Hz main-run-loop timer publishes cache changes (render automation, editor, recall) back to the tree |
| Automation | `AURenderEventParameter` at its sample offset; `AURenderEventParameterRamp` expands to per-sample values and continues across render calls. When a block's events would exceed 1,024, ramp points are thinned to a stride that fits, always including each ramp's last value in the block |
| Bypass | `shouldBypassEffect` maps to the bypass parameter; without one, the adapter copies the dry input (silence for instruments) |
| MIDI in | `AURenderEventMIDI`, `AURenderEventMIDISysEx` and `AURenderEventMIDIEventList` (each complete UMP) at their offsets; dropped for products without note input |
| MIDI out | `MIDIOutputEventBlock` (MIDI 1 bytes, then each whole SysEx), or, for `Midi2` products whose host set `MIDIOutputEventListBlock` before allocation, MIDI 2.0 event lists, one per sample offset. A host that set only the event-list block receives MIDI 1.0 UMP for other products |
| MPE, MIDI 2.0 | `supportsMPE` for non-MIDI 1 note models; `AudioUnitMIDIProtocol` = MIDI 2.0 for `Midi2` products |
| State | `fullState`/`fullStateForDocument` hold the table's versioned envelope as data under `RAVET`, with `type`, `subtype`, `manufacturer`, `version` and `name`, the same keys as the AUv2 ClassInfo. Recall checks the identity, loads all or nothing, and refreshes tree observers |
| Latency, tail | Read from `timing` after allocation and after each block; changes are posted as KVO notifications on `latency` and `tailTime` |
| Transport | `musicalContextBlock` and `transportStateBlock`, with the AUv2 validation rules and sample-residue canonicalization ([decision 0294](decisions/0294-au-transport-sample-residue.md)) |
| Precision | f32 host buffers; `F64` products process in f64 inside the table, converting while copying |
| Editor | Products with an editor get a `com.apple.AudioUnit-UI` extension whose principal class is an `AUViewController`; its view hosts the web editor (`editor_open` with `VIEW_COCOA`) and resizes it in `viewDidLayout`, fitted to the product's size rule (minimum, maximum, aspect ratio); when the host's view size does not fit, the controller sets `preferredContentSize` to the fitted size, which hosts may or may not follow. Editor edits become touch/value/release automation events on the tree. Products without an editor get a `com.apple.AudioUnit` extension, so hosts show their generic view |
| Processor changes | On the 30 Hz timer, parameters the [processor changed itself](plugin-export.md#parameters-the-processor-changes) become touch/value/release automation events on the tree (a plain value for read-only parameters); the tree's value provider reads the cache |

Table calls marked MAIN run on the extension's main thread (the adapter
dispatches there from XPC queues). The render block touches only storage
prepared in `allocateRenderResources`; it neither allocates nor locks, but
hosts' MIDI output blocks may. Limits: 1,024 events per block, 1..65,536
frames, 1,024 parameters, 257 MiB state, macOS 12 or later (MIDI event lists).
The bridge's `auval` reports `WARNING: CurrentPreset property is deprectated` (sic);
factory presets are not implemented (as in AUv2).

### Validation

`--validate` runs `tools/auv3-plugin-validation/contracts.mm` on the built
extension: it loads the adapter dylib, registers its class inside the process
only, and drives it through the internal render block, the framework's render
and scheduling blocks and the AUv2 bridge (`AudioComponentInstanceNew`,
`MusicDeviceMIDIEvent`, `MusicDeviceSysEx`, ClassInfo). The mock contracts
check parameters and value strings, sample-accurate automation, ramps across
blocks, transport, bypass, state and foreign-identity refusal, latency KVO,
MIDI and SysEx echo, MIDI 2.0 event lists and the framework's MIDI 1 → 2.0
translation, multiple output buses, sidechains, and the editor's
open/idle/edits/close. For other products (`real`), they render, recall state
into a second instance, open the editor in a window when there is one, and for
the `tools/auv3-plugin-validation/f64-product` fixture check that an input of
1e-9 survives `(x + 1) - 1` (it would be 0 in f32).

On macOS 27.2.1 arm64 with Xcode 27.2, the six mocks, the Delay, the MPE Synth,
the Evidence Synth and the f64 fixture passed the in-process contracts and,
registered as above, `auval -v` ("AU VALIDATION SUCCEEDED", loaded out of
process as a version 3 implementation) and the out-of-process host check
(render, MIDI, state round trip into a second instance, remote view controller
size). See [work status](WORK_STATUS.md#auv3-generic). This is offline
evidence. Since then, Logic Pro 13.0.1 has loaded the MPE synth extension and
played it with MPE ([owner run](WORK_STATUS.md#logic-mpe-0-2-0)). The Delay ran
in Logic as AUv2 and AUv3 with its editor, value names, factory and user
presets, automation and reopened state, and Logic accepts the Host Fixture's
sidechain bus ([owner run](WORK_STATUS.md#logic-delay-0-2-0)). Audible
sidechain routing, multiple outputs and extra state are not host-checked in
AU, and no claim of real-time deadlines, x86_64 or production signing follows.

iOS is not built: the adapter's view controller and editor hosting use AppKit.
The older [AUv3/mobile reference](mobile.md) (Gain only, on the earlier
native-state ABI) remains separate.

## Historical gain and performance references (0.0.1)

The historical macOS AUv2 component uses the external Steinberg AU wrapper and Apple
AudioUnitSDK, embedding the same Rust-backed VST3 gain reference. SDKs remain
outside this repository. This is an exercised reference adapter with an optional
Cocoa editor. The separate [AUv3/mobile adapter](mobile.md) uses the reusable native ABI rather than this SDK wrapper; the generic [AUv3 extension](#auv3-app-extension-020-prototype) uses the product table.

The separate public [AUv2 performance instrument](performance-au.md) uses
`--plugin performance` with bounded MusicDevice note input and complete Level
state; Gain remains the default profile and retains its host-bypass policy.
Reusable [native AU schema/control/state helpers](native-au.md) supply its exact
parameter preflight and CONTROL-owned CF text/state validation.

### Build and validate the historical reference

```sh
CARGO_BUILD_JOBS=2 python3 scripts/bundle-au.py \
  --vst3-sdk /path/to/vst3sdk --audio-unit-sdk /path/to/AudioUnitSDK
# Optional embedded editor and actual component Cocoa-view checks:
CARGO_BUILD_JOBS=2 python3 scripts/bundle-au.py \
  --vst3-sdk /path/to/vst3sdk --audio-unit-sdk /path/to/AudioUnitSDK --native-editor
```

The script builds the external Apple static library in Release for the current
macOS architecture with deployment target 12.0, then builds and ad hoc signs the
component under `target/vst3/release/AU`. It includes SDK and RAVET licence notices.
No normal plug-in directory is modified. The component contains `plugin.vst3`
as a resource; both binaries must be distributed together. Only macOS arm64
with Xcode 27 and the installed SDKs has been exercised.

The validation executable loads the actual component, registers its factory
inside that process, instantiates it through AudioComponent APIs, and checks
stereo 48 kHz noninterleaved f32 rendering, gain smoothing, dry bypass, state
recall and untouched buffer tails. This requires no audio device or global
component registration. VST3 contracts and its official validator also run.
This evidence does not establish DAW discovery, auval, other architectures,
sandbox execution, callback deadlines or native allocation behavior.

### Historical parameter and state semantics

The component identity is effect `aufx`, subtype `RvGn`, manufacturer `Ravt`.
Mono and stereo configurations are advertised. Gain ID 1 uses normalized 0..1
AU API values: unity is 0.25, twice amplitude is 0.5; the SDK supplies physical
value display conversion. Rendering uses the shared prepared f32 gain DSP and
its 5 ms smoothing. The underlying [VST3 reference](vst3.md) defines its bounds.

The host bypass property controls dry output. AUv2 preset recall deliberately
preserves the current host bypass: the official wrapper restores processor
state, then queues the current bypass value over the stored value. This differs
from the complete gain/bypass VST3 and CLAP state contracts. Tests explicitly
assert restored gain and preserved host bypass. Consumers needing independent
preset bypass must define a separate automatable parameter and contract.

The optional Cocoa editor maps the embedded VST3 IPlugView through the external
SDK wrapper, as described below. Hosts may provide their generic parameter UI.
Instrument/MIDI ports, f64,
auxiliary buses and commercial signing remain pending for this AUv2 path. See
[decision 0022](decisions/0022-auv2-reference.md).

After the shared processor gained native VST3 f64 support, the AUv2 component
was rebuilt and its actual-bundle f32 parameter/audio/bypass/state/tail contracts
passed again. This validates the existing AU path; the VST3 sample-size declaration
does not establish AU f64 negotiation or rendering.

### Historical optional Cocoa editor

`--native-editor` embeds the Rust-owned gain/bypass/status WebKit page in the
nested VST3 and validates the component's actual `kAudioUnitProperty_CocoaUI`
class through `AUCocoaUIBase`. Default bundling remains DSP-only. The external
SDK owns AU-to-VST3 view/controller and AU parameter gesture notifications; no SDK
source is copied or modified. The shared [VST3 editor](vst3.md) owns its control
lifecycle and Rust UI codecs, including four input/output meters. The SDK's
prepared output-parameter transfer drains on its main-thread timer and updates
AU parameter storage/listeners and the embedded controller. This provides the
same twelve normalized peak/RMS/diagnostic triples (IDs 10..21) described in
[VST3 metering](vst3.md); metadata marks them readable without writable flags.
The wrapper may expose their AU parameter metadata regardless of the VST3 hidden
flag. Levels saturate at four for display; audio/native f64 meter precision is
unchanged. Host bypass can skip processor rendering and retain the previous
meter display. Empty/fault/stopped render paths also retain previous readings.
Timer/run-loop delivery is required, with per-parameter rather than complete-block
UI atomicity. Broader widget/platform/DAW validation remains separate.

Hosts supply the AppKit main thread/run loop and retain the AudioUnit while its
views live. Use `AUParameterSet` for notifying external UI changes; a raw
`AudioUnitSetParameter` alone does not notify this listener path. After bulk
preset recall, notify `kAUParameterListener_AnyParameter` through
`AUParameterListenerNotify` so listener caches receive current values, including
values needed by subsequent edits. Rendering still uses ordinary AU parameter
queues. Host bypass preservation across preset recall remains unchanged.

The exercised resize path is Cocoa `setFrame:`, which the SDK maps to IPlugView
`onSize`; inherited `setFrameSize:` did not reach that mapping in the probe and
is not claimed. Shared view limits are 360×300 through 1200×900 logical pixels.
Consumers own their host geometry integration and view teardown before disposing
the AudioUnit. The component creates no device or host window automatically.

On macOS 27.0.1 arm64/Xcode 27, an actual loaded component passes three custom
Cocoa view cycles with gain/bypass edits verified in f32 rendered audio,
notifying external host refresh, complete preset recall/refresh, subsequent edits
and `setFrame:` resizing. Output transfer reaches all four displayed RMS meters;
metadata/normalized values, gain-dependent outputs and injected nonfinite
diagnostics/recovery pass against the actual component. A shown disposable host window produces a readable
native screenshot; a hidden AU host window had returned a flat snapshot despite
working DOM checks. The probe closes its own window afterward. Earlier failures
from non-notifying setters/preset caches and `setFrameSize:` are retained in work
status. Separate component audio/state/bypass/tail and VST3 validator contracts
also pass. This does not establish DAW discovery, auval, focus/assistive-tech,
sandbox or other-architecture support. See
[decision 0078](decisions/0078-auv2-gain-editor.md).

### Historical optional factory programs

Add `--factory-programs` to enable Unity/Silence/Bypass factory presets from the
embedded VST3 catalogue. It combines with `--native-editor`; both options default
to disabled. A RAVET-owned AU subclass corrects count-minus-one selector mapping,
queues complete program controls and synchronizes the AU host bypass property.
External SDK sources remain unchanged; only their factory symbol is renamed
in this target. The local factory uses ordinary AUBase effect dispatch, with an
explicit ClassInfoFromDocument restore path; instrument/music/ProcessBufferLists
extensions are not advertised.

Factory preset indices are 0..2. Parameter ID 3 accepts finite normalized 0..1
at block start only, snapping nearest with ties upwards; nonzero sample offsets
are rejected. Explicit factory recall updates both gain and host bypass, whereas
ordinary saved-state/document recall retains the SDK's host-bypass preservation.
Negative custom-preset numbers retain AUBase metadata semantics and do not select
a factory sound. Control state remains the persisted record, rather than a
stable selected program identity. The custom page still has gain/bypass/status.

Actual component registration and three disposable lifecycles exercise names,
repeated/reversed selection, selector endpoints/ties, custom metadata, invalid
selection preservation, rendered controls/bypass and document restore. Default
build, audio/state/tail and optional editor regressions run separately. This is
macOS arm64 in-process reference evidence; DAW preset menus, auval, other
architectures, instruments and sample-offset AU program automation remain
unvalidated. See [decision 0085](decisions/0085-auv2-factory-programs.md).

See [decision 0100](decisions/0100-auv2-meter-transfer.md) for the scoped AU
meter transfer evidence. It does not establish real-time timer delivery or DAW
meter forwarding beyond this owned synthetic host.

## Generic instrument evidence — 5 November 2026

The [Evidence Synth](synth-plugin.md) passes actual MusicDevice component
checks for note/CC input, exact delayed click audio and finite tail, MIDI output
bytes/offsets, and latency property notifications, plus `auval` on macOS arm64.
The product fixture now handles this editor-free instrument. These are synthetic
host checks, with no new Logic Pro instrument evidence.
See the [receipt](WORK_STATUS.md#release-010-instrument-evidence).
