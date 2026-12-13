# Plug-in export layer

**Status:** Prototype, under construction for 0.1.0. The design is
[decision 0281](decisions/0281-generic-export-layer.md). The product
description, saved-state envelope, editor protocol, automation and bypass
policies, a generic CLAP export and the generic C table for the other formats
exist in `ravet-plugin` (umbrella features `plugin`, `plugin-clap` and
`plugin-native`; crate feature `native` for the table). Generic adapters over
that table exist as prototypes for
[VST3](vst3.md#generic-product-adapter-010-prototype),
[AUv2](audio-unit.md), [AUv3](audio-unit.md#auv3-app-extension-020-prototype),
[AAX](aax.md#generic-aax-adapter-010) and [LV2](lv2.md#generic-lv2-export). Product web editors open on macOS, Windows
and Linux ([decision 0293](decisions/0293-cross-platform-plugin-editors-and-asset-origin.md)),
and the [unified bundle tool](bundle-plugin.md) builds every format.

## Product description

A `Product` describes a plug-in once, usually as a `const`:

```rust
use ravet_plugin::{Category, Parameter, Product, StateFormat};

const PARAMETERS: &[Parameter] = &[
    Parameter::linear("gain_db", "Gain", -60.0, 12.0, 0.0).with_unit("dB"),
    Parameter::bypass("bypass", "Bypass"),
];
const PRODUCT: Product = Product::new(
    "Example Gain",
    "Example Audio",
    "1.0.0",
    "com.example.gain",
    Category::Effect,
    StateFormat { tag: *b"EXGAIN01", version: 1 },
)
.with_parameters(PARAMETERS);
```

`Product::resolve` validates the description on a control thread. It checks
names, the three-part version, the reverse-domain plug-in ID, layouts (effects
need audio input), auxiliary buses, at most 1,024 parameters, keys, defaults and
a single bypass toggle. It then resolves parameter IDs and format identities.

### Value names and display ranges

By default hosts show a parameter's plain value as a number, and unitless 0/1
toggles as `On`/`Off`. Two declarations change what every format shows
([decision 0313](decisions/0313-value-labels-and-editor-size.md)):

```rust
use ravet_plugin::Parameter;

const PARAMETERS: &[Parameter] = &[
    // Hosts show Saw/Square, and Internal/Host/MIDI clock.
    Parameter::toggle("waveform", "Waveform", false).with_value_names(&["Saw", "Square"]),
    Parameter::stepped("sync", "Sync", 0.0, 2.0, 2, 0.0)
        .with_value_names(&["Internal", "Host", "MIDI clock"]),
    // Plain 0..1 for the processor, shown and typed as 0..10.
    Parameter::linear("drive", "Drive", 0.0, 1.0, 0.5).with_display_range(0.0, 10.0),
];
```

- `with_value_names` names every value of a parameter with integer steps
  (integral minimum, `maximum - minimum == steps`), lowest first: one name per
  value, at most 256, each nonblank, at most 64 bytes and distinct ignoring
  case. Text is the name (no unit); typed text matches a name ignoring case
  and surrounding space, or the plain number. Formats that list values get the
  names: CLAP `CLAP_PARAM_IS_ENUM`, VST3 `kIsList`, AUv2/AUv3 indexed value
  strings, AAX discrete steps with the names as their text, LV2
  `lv2:enumeration` with a `lv2:scalePoint` per name (also for two values,
  which would otherwise be `lv2:toggled`).
- `with_display_range(minimum, maximum)` maps the plain range linearly onto
  another for text: values show on the display range with the usual decimals
  and unit, and typed numbers are read on it. The processor, state,
  automation and normalized host values keep the plain range. The bounds are
  finite and differ (a reversed range is allowed).
- Neither applies to the bypass parameter, and a parameter takes one or the
  other. `Product::resolve` rejects invalid declarations with
  `ProductError::InvalidValueLabels(index)`. The editor protocol's `info`
  message carries them as `valueNames` and `displayRange`.
- LV2 hosts without a text callback show the plain value of continuous
  parameters; the display range reaches LV2 only in enumeration scale-point
  labels.

### Auxiliary buses and sidechains

Besides the main bus, a product may declare up to sixty-four auxiliary buses: for
example a sidechain input, or the extra outputs of a multi-output instrument
(a stereo main bus plus sixty-four stereo stems, 130 channels, fits). All buses together carry
at most 576 channels per direction (`MAXIMUM_TOTAL_CHANNELS`).

```rust
use ravet_plugin::AuxiliaryBus;

const PRODUCT: Product = Product::new(/* … */)
    .with_auxiliary_buses(&[
        AuxiliaryBus::sidechain("Sidechain", 2), // input only
        AuxiliaryBus::output("Direct", 2),       // output only
    ]);
```

Each bus has a name (nonblank, at most 64 bytes, no control characters, unique
among the product's buses) and up to 64 input and 64 output channels; it needs
at least one channel. A bus with inputs only is a **sidechain**. Every main
layout uses the same auxiliary buses. `Product::resolve` rejects more than eight
buses (`ProductError::TooManyAuxiliaryBuses`) and invalid ones
(`ProductError::InvalidAuxiliaryBus(index)`).

The processor is prepared with `ProcessConfig::with_auxiliary_buses` in
declaration order and receives every bus in `ProcessBlock::auxiliary` on every
block, with the declared channel counts, in every format. A bus the host leaves
disconnected or inactive carries silence, and its outputs are discarded. The
bypass policies silence auxiliary outputs while bypassed (`Crossfade` fades
them); auxiliary inputs have no dry path.

How each format presents the buses:

| Format | Sidechain inputs | Other auxiliary buses |
|---|---|---|
| CLAP | An audio input port after the main port, named after the bus (ID 1 + declaration index). | Input and output ports in the same order and naming; zero-channel directions get no port. |
| VST3 | A `kAux` input bus, inactive until the host activates it. | `kAux` buses in each direction they have channels, inactive by default, with one fixed arrangement (mono, stereo, otherwise discrete speakers). `setBusArrangements` accepts every bus, or only the main bus (auxiliary buses then keep their arrangement). |
| AUv2 | Input element 1 onwards (after the main input), named after the bus. | Elements in each scope where they have channels, with fixed channel counts and the main bus's sample rate. Multiple output elements are rendered once per cycle. Without a main input, the first auxiliary input is element 0 and the advertised channel table reports its channel count. |
| LV2 | Audio input ports with `lv2:isSideChain` and `lv2:connectionOptional`, after every existing port. | Optional audio ports, symbols `aux<B>_in_<C>` / `aux<B>_out_<C>` (bus and channel from 1). Parameter keys that collide fall back to `p<id>`. Port groups per bus direction; sidechain groups are `pg:sideChainOf` the main group. |
| AAX | The first sidechain maps to the single AAX side-chain (key) input, which Pro Tools delivers as mono: the key feeds every channel of the bus. Layouts without a main input (instruments) declare a main input stem matching their output so the key can be addressed; the product still gets no main input. Further sidechains are silent. | Mono and stereo output-only buses become aux output stems named "<bus> Mono"/"<bus> Stereo" (unless the name already says so; at most 64 bytes), and disable multi-mono. Wider output buses, and buses with both inputs and outputs, have no AAX route: inputs are silent, outputs discarded. |

These mappings have offline evidence only (unit tests, mock tables, the VST3 SDK
validator and auval on mocks); no host or DAW routing has been checked. See
[decision 0298](decisions/0298-plugin-auxiliary-buses.md).

Each parameter has a permanent **key**: an ASCII letter or underscore followed
by up to 63 letters, digits or underscores. Its host ID is either explicit
(`with_id`), so existing sessions keep loading, or derived from the key by
32-bit FNV-1a with the top bit cleared. IDs never depend on declaration order.
Two parameters whose derived IDs collide are rejected; give one an explicit ID.

## Exporting a plug-in

Implement `PluginExport` on a marker type that names the processor and its
product, then call `export_plugin!` once at the root of a `cdylib` crate:

```rust
use ravet_plugin::{PluginExport, Product};

pub struct GainPlugin;
impl PluginExport for GainPlugin {
    type Processor = ravet_gain::GainProcessor;
    const PRODUCT: Product<'static> = /* the product description */;
    fn create() -> ravet_gain::GainProcessor {
        ravet_gain::GainProcessor::default()
    }
}
ravet_plugin::export_plugin!(GainPlugin);
```

Any existing `Processor<f32>` can be exported unchanged; products that
process in f64 declare a [processing precision](#processing-precision). The crate must not
`forbid(unsafe_code)`, because the plug-in entry point is a foreign function;
`deny` is fine. `examples/gain-plugin` exports the gain reference this way, and
`python3 scripts/bundle-clap.py --plugin generic` bundles it. The
[tempo-synced delay](examples.md#tempo-synced-delay-plug-in) in
`examples/delay-plugin` is a fuller example with explicit parameter IDs, host
tempo, a tail and a web editor; `--plugin delay` bundles it. The [deterministic instrument](synth-plugin.md) adds notes, MIDI echo, CC response and switchable nonzero latency through the same generic layer.

The processor receives parameter changes as `ParameterValue` events with the
product's host IDs and physical values, already clamped and snapped to range.
`migrate_state` and `import_state` supply the [state hooks](#saved-state).

### Parameters the processor changes

A processor can set two kinds of parameter itself
([decision 0312](decisions/0312-processor-parameter-output.md)):
[read-only](#product-description) ones (`Parameter::read_only`: meters, status)
and ones marked `Parameter::processor_editable()`, which the host and the
editor change too, for example a run button that the product's sequencer
stops:

```rust
use ravet_foundation::ParameterId;
use ravet_plugin::{Parameter, set_parameter};

const PARAMETERS: &[Parameter] = &[
    Parameter::toggle("run", "Run", false).with_id(1).processor_editable(),
    Parameter::linear("level", "Level", 0.0, 1.0, 0.0).with_id(2).read_only(),
];

// Inside Processor::process, at the frame where the sequence ends. It fails
// only when the output is full or the offset goes backwards.
let _ = set_parameter(block, frame, ParameterId(1), 0.0);
```

`set_parameter` pushes a `ParameterValue` event into the block's
`output_events`, caller-owned storage, so it never allocates or locks. Products
that declare such parameters always receive output events, with room for
`PARAMETER_OUTPUT_EVENTS` (256) beyond their note output. Every export takes
these events out of the processor's output, clamps and snaps the value and,
when it differs, writes it to the parameter cache: saved state (for editable
parameters), the host's value queries and the [editor](#editors) follow at
once. Values for other parameters are ignored, as are gestures the processor
emits; the bypass parameter cannot be processor-editable.

Hosts learn of the change as an edit: a complete gesture (begin, value, end)
for an editable parameter, which hosts record as automation, and a value for a
read-only one. Reports coalesce: a parameter changed several times before the
export reports it is reported once, with its latest value. The processor does
not receive its own change back from the export, though a host may send it
back as automation; treat parameter events as ordinary sets.

| Format | How the host learns of a processor change |
| --- | --- |
| CLAP | Gesture begin, value and gesture end output events (value only for read-only) at the block's last frame, after the processor's own events; also from `params.flush`. A change the host's queue refuses is reported in the next block. |
| VST3 | Output parameter changes at the block's last frame; for editable parameters the controller also performs `beginEdit`/`performEdit`/`endEdit` on its 30 Hz timer. See [VST3](vst3.md). |
| AUv2 | Begin gesture, value change and end gesture listener events (value change only for read-only) on the 30 Hz main-thread timer. See [Audio Units](audio-unit.md). |
| AUv3 | Touch, value and release automation events on the parameter tree on its timer. |
| AAX | `SetParameterNormalizedValue` (touch, set, release) on `TimerWakeup`; read-only values follow the cache as before. See [AAX](aax.md). |
| LV2 | A control output `<symbol>_out` per editable parameter, after every other port (read-only parameters already are outputs). LV2 has no way to change the host's input control. See [LV2](lv2.md). |
| Standalone | No host; the editor shows the change, and the runner does not send it back to the processor. |

Limits: changes are not sample-accurate in the host (block end in CLAP and
VST3, the next timer tick in AU and AAX) and intermediate values are lost.
While a host plays automation, or an LV2 host resends its input controls, the
host's value can replace the processor's.

### Automation and bypass policies

Every format runs the product's processor inside a `PolicyProcessor`, so these
policies behave the same in CLAP and in the [native table](#native-table):

```rust
use ravet_plugin::{AutomationPolicy, BypassPolicy};

const PRODUCT: Product = Product::new(/* … */)
    .with_parameters(PARAMETERS) // must include a Parameter::bypass
    .with_automation(AutomationPolicy::PerBlock)
    .with_bypass(BypassPolicy::Crossfade { milliseconds: 10.0 });
```

| Policy | Behaviour |
|---|---|
| `AutomationPolicy::SampleAccurate` (default) | Parameter events keep the host's frame offsets. |
| `AutomationPolicy::PerBlock` | Every parameter event (values, modulation, gestures, global or scoped) moves to offset 0, ahead of the block's other events, in its original order. |
| `BypassPolicy::Processor` (default) | The processor receives the bypass parameter and implements bypass itself. |
| `BypassPolicy::Hard` | The processor keeps running; the output switches to the dry input at the bypass event's offset. |
| `BypassPolicy::Crossfade { milliseconds }` | As `Hard`, with a linear crossfade (more than 0, at most 1,000 ms) starting at the event's offset. A reset completes a running crossfade. |
| `BypassPolicy::Frozen` | While bypassed the processor does not run, so its history is frozen. The input, delayed by the processor's latency, is copied to the output. Without latency this uses `AudioBuffer::pass_through` and needs no scratch storage. Parameter events still reach the processor in a zero-frame block; notes and other events are discarded. The switch happens on block boundaries, using the block's last bypass value. Auxiliary outputs are silent while bypassed. |

Every policy except `Processor` consumes the bypass parameter: the processor
never receives its events, and `Product::resolve` rejects the policy unless the
product declares a `Parameter::bypass` (`ProductError::BypassPolicyWithoutParameter`).
`Hard` and `Crossfade` keep one prepared dry copy per output channel; with
fewer inputs than outputs the last input feeds the remaining outputs, and an
instrument's dry signal is silence. **The dry signal is delayed by the
processor's latency** (`Processor::latency_samples`, read at the start of
each block), so it lines up with the processed signal and with the host's
delay compensation. The delay line is fed even while the plug-in is not
bypassed, and a reset clears it. Its capacity is fixed at `prepare`: the
larger of the latency reported then and `Product::with_maximum_latency`, at
most `MAXIMUM_BYPASS_LATENCY` (65,536 samples). Cached parameters and state
are applied after `prepare`. So if they can raise the latency, declare the
maximum:

```rust
const PRODUCT: Product = Product::new(/* … */)
    .with_parameters(PARAMETERS)
    .with_bypass(BypassPolicy::Hard)
    .with_maximum_latency(2048); // lookahead can be switched on later
```

If latency goes above the capacity, the dry signal is delayed only up to the
capacity until the next `prepare`. The export adapters ask the host to restart
when latency changes. If latency changes while active, the dry signal jumps
straight to the new delay. A declared maximum above the limit is rejected as
`ProductError::InvalidBypassPolicy`. Processing and reset never allocate under
any policy.

`AudioBuffer::pass_through` (in `ravet-foundation`) is also usable directly: with
separate storage it copies input channel *c*, or the last input, to output *c*;
in place it does nothing; with no inputs it clears the outputs.

### Processing precision

`Product::with_precision` chooses the precision the processor runs at, and the
processor must implement it. `export_plugin!` checks this at compile time:

| `Precision` | Processor implements | Runs at | Host buffers offered |
|---|---|---|---|
| `F32` (default) | `Processor<f32>` | f32 | f32 |
| `F64` | `Processor<f64>` | f64 in every format | f64 and f32 in CLAP (64-bit preferred) and VST3; f32 in AUv2, AUv3, AAX and LV2 |
| `Both` | both | the VST3 host's choice; f32 in other formats | f64 and f32 in VST3; f32 elsewhere |

The [standalone runner](#standalone-runner) follows the same table with f32
device buffers when started with `run_standalone!`: `F64` processes in f64,
`F32` and `Both` in f32.

Internal precision is independent of the host's buffers. An `F64` product
behind f32 buffers (AUv2, AAX, LV2, or a CLAP/VST3 host that keeps 32-bit
processing) still processes in f64. Samples convert while being copied into and
out of the prepared scratch the export already uses: f32 inputs widen exactly,
and f64 results narrow to the nearest f32, so values beyond the f32 range become
infinities and tiny values may round to zero. No extra copy or allocation
occurs. The [policies](#automation-and-bypass-policies) run at the same
precision, so latency-compensated dry signals keep f64 resolution.

Choose `F64` when the DSP benefits from it whatever the host buffers are, for
example feedback filters, long running sums or high-gain recursive structures.
Choose `Both` when f64 should only follow a host that already processes at
64 bits. A CLAP host picks buffer precision per block rather than before
activation, so `Both` products process f32 in CLAP. Hosting a non-f32 export in
process names the kernel: `ClapPlugin<P, Kernel<{ precision_code(&P::PRODUCT) }>>`.
The design is [decision 0299](decisions/0299-configurable-export-precision.md).

### Note models: MPE and MIDI 2.0

`Product::with_note_model` chooses what the processor receives on its note
input. The export converts the host's notes, MIDI 1, MPE and MIDI 2.0 before
the processor runs:

| `NoteModel` | Processor receives |
|---|---|
| `Midi1` (default) | MIDI 1 short messages (`EventData::Midi`), as before 0.2.0 |
| `Expressive` | `NoteWithId` notes and `NoteExpression` per-note values at f64, with MPE decoded; other channel messages as `Midi`, or `Ump` when they came from MIDI 2.0 |
| `Midi2` | MIDI 2.0 channel voice messages (`EventData::Ump`, message type 4); MIDI 1 is translated by the MIDI 2.0 default translation |

```rust
const PRODUCT: Product<'static> = Product::new(/* ... */ Category::Instrument, STATE)
    .with_note_model(NoteModel::Expressive)
    .with_mpe(MpeZones::LOWER);
```

- **Identities.** Host note IDs (CLAP) are kept. Notes that arrive as MIDI get
  an ID from a per-instance counter that starts at 0 and skips held IDs. At
  most 256 notes are tracked; when more are held, the oldest is forgotten.
- **MPE.** `MpeZones` declares the zones and bend ranges (MPE's defaults are 48
  semitones on members and 2 on the master). On member channels, pitch bend
  becomes the tuning expression in semitones, channel pressure becomes pressure
  and CC 74 becomes brightness, for every held note on that channel. A note that
  starts on a member channel first receives the channel's current values. A
  host's RPN 6 on a master channel configures a zone, and RPN 0 sets a bend
  range, for the instance until it is reset.
- **MIDI 2.0 into `Expressive`.** Velocities and values keep their resolution
  (16-bit velocity / 65535, 32-bit values / 0xFFFFFFFF). Per-note pitch bend
  uses RPN 00/07, the per-note pitch bend sensitivity, which the specification
  gives no default; until the host sends it, RAVET assumes the member bend
  range. Registered per-note controllers 10, 11, 74 and 77 become pan,
  expression, brightness and vibrato. Other per-note controllers arrive as UMP.
- **`Midi2`.** MIDI 1 values are upscaled with the specification's
  Min-Center-Max method. A note-on with velocity 0 becomes a note-off with
  velocity 0x8000. RPN and NRPN sequences become one registered or assignable
  controller; a data entry without its LSB is sent at the end of the block.
  Bank select is carried by the next program change. Host notes and note
  expressions become per-note messages: tuning becomes per-note pitch bend,
  pressure becomes poly pressure, and the others become registered per-note
  controllers. Volume, and tuning beyond the per-note range, are dropped and
  counted.
- **Raw messages.** `with_raw_midi(true)` also delivers each converted MIDI or
  UMP message unchanged, just before the events made from it. A message that
  is not converted is always delivered once, unchanged.

Converted events count toward the block's 1,024-event limit; a block whose
conversion exceeds it is rejected and silenced. Conversion allocates nothing
while processing.

**Output.** Events the processor generates go to CLAP unchanged: an
`Expressive` product's notes and note expressions become CLAP note events and
expressions (its output port offers the CLAP and MIDI dialects), and a `Midi2`
product's UMP becomes CLAP MIDI2 events. The native table converts output for
the adapter, which chooses the target with `set_note_output` before preparing:
VST3 asks for note events, AUv2 and AUv3 ask for UMP for `Midi2` products
when the host provides an event-list callback (block), and everything else
(AAX, LV2, other AU cases) gets MIDI 1, the default:

- notes become note on/off, with MPE member channels when the product declares
  zones (a free member channel used longest ago, else the one used longest
  ago); the MPE configuration message for the declared zones comes first after
  preparation or reset;
- expressions for a note on a member channel become channel messages (tuning
  becomes pitch bend over the member bend range, pressure channel pressure,
  brightness CC 74, pan CC 10, expression CC 11, vibrato CC 77); elsewhere only
  pressure is representable, as poly pressure;
- `Midi2` output follows the MIDI 2.0 default translation to MIDI 1 (high bits
  kept, a velocity that becomes 0 sent as 1, controllers as four-message RPN or
  NRPN, bank and program as three messages);
- velocities round to the nearest step, and a note-on never rounds to 0.

For **note events** (VST3), MIDI 1 and MIDI 2.0 notes become notes with
identities and per-note data becomes expressions: pressure is scoped to the
note's channel, key and identity (VST3 sends it as poly pressure), the other
expressions to the identity alone, which VST3 sends as note expressions. Scoped
note-offs and chokes become note-offs; unconverted MIDI 1 stays MIDI 1. For
**UMP** (AU event lists), notes and expressions become MIDI 2.0 messages and
MIDI 1 follows the default translation.

Volume, out-of-range tuning, per-note MIDI 2.0 messages and expressions for
notes that are not sounding are dropped and counted. Note-end notifications are
CLAP-only and are dropped silently. A block whose converted output does not fit
the output capacity delivers no generated events.

**Formats.**

| Format | Input reaching the converter | Host-facing support |
|---|---|---|
| CLAP | CLAP notes and note expressions, MIDI, MIDI2 | Dialects per model on both ports |
| VST3 | Note events with IDs and tuning, note expressions, poly pressure, MIDI controllers | `INoteExpressionController` (volume, pan, tuning, vibrato, expression, brightness) and `INoteExpressionPhysicalUIMapping` (X → tuning, Y → brightness) for non-MIDI 1 products; output as note events and note expressions |
| AUv2 | MIDI 1, and MIDI event lists (UMP) | `SupportsMPE` for non-MIDI 1 products; for `Midi2` products `AudioUnitMIDIProtocol` = MIDI 2.0 (AudioToolbox then delivers even MIDI 1 input as MIDI 2.0 event lists) and output through `MIDIOutputEventListCallback`, which AudioToolbox bridges to a legacy MIDI output callback |
| AUv3 | MIDI 1 render events, and MIDI event lists (UMP) | `supportsMPE` for non-MIDI 1 products; for `Midi2` products `AudioUnitMIDIProtocol` = MIDI 2.0 (the framework then translates legacy MIDI scheduled by the host to MIDI 2.0) and output through `MIDIOutputEventListBlock`; other products send MIDI 1 bytes through `MIDIOutputEventBlock`, or MIDI 1.0 UMP when the host set only an event-list block |
| AAX, LV2 | MIDI 1 on all 16 channels | MPE over MIDI 1; no MIDI 2.0 claim |

The native table carries the declaration in `RavetPluginEntryV1::notes`
(`RavetPluginNotesV1`), present when `byte_size` covers it
(`RAVET_PLUGIN_ENTRY_HAS(entry, notes)`); older tables are MIDI 1. Beside it,
`set_note_output` chooses the output target (`RavetPluginNoteOutputV1`).
[`examples/mpe-synth-plugin`](examples.md#mpe-sine-instrument) is an
`Expressive` instrument for host checks. No host or DAW has been tested yet.
The design is [decision 0302](decisions/0302-expressive-note-models.md).

### SysEx

A product that declares `with_sysex(true)` receives and sends MIDI System
Exclusive on its note ports, in every format and with every note model:

```rust
const PRODUCT: Product<'static> = Product::new(/* ... */)
    .with_notes(NotePorts { input: true, output: true })
    .with_sysex(true);
```

SysEx reaches the processor as MIDI 2.0 SysEx7 packets: `EventData::Ump` with
message type 3 and group 0, six payload bytes each, without `F0` and `F7`, in
order at the frame where the message arrived. Reassemble them with
`ravet_foundation::SysExAssembler`; send a message by pushing its
`UmpSysExChunk` packets (Complete, or Start, Continue… End) to the output
events. Each adapter converts between these packets and its format's SysEx:

| Format | Input | Output |
|---|---|---|
| CLAP | `clap_event_midi_sysex` on the note port; MIDI 2.0 SysEx7 events | `clap_event_midi_sysex`, one per whole message |
| VST3 | `kDataEvent` (`kMidiSysEx`) | `kDataEvent`, one per whole message |
| AUv2 | `MusicDeviceSysEx` and SysEx in MIDI packet lists (offset 0); SysEx7 in MIDI event lists | a MIDI packet list per message after the block's short messages; SysEx7 in event lists for `Midi2` products with UMP output |
| AUv3 | `AURenderEventMIDISysEx` (or a MIDI render event starting with `F0`) at its offset; SysEx7 in MIDI event lists | one `MIDIOutputEventBlock` call per message after the block's short messages; SysEx7 in event lists for UMP output |
| LV2 | `midi:MidiEvent` atoms starting with `F0` | `midi:MidiEvent` atoms |
| AAX | packets of up to four bytes, as a stream that may span blocks | packets of up to four bytes at the message's offset |

Limits:

- A message takes one event per packet from the block's event limit (1,024 in
  the adapters, `ravet_clap::MAXIMUM_EVENTS` in CLAP). A message that does not
  fit, or has a data byte above 127, is dropped whole.
- Output messages are reassembled in a fixed 64 KiB area per block; larger,
  malformed or out-of-order output is dropped and counted.
- Without `with_sysex`, hosts' SysEx is dropped and a product's SysEx7 output
  is not sent. The [standalone runner](#standalone-runner) carries SysEx
  between MIDI devices and products that declare it, up to 1,024 bytes per
  MIDI 1 message.
- Offline evidence only: unit tests on macOS and Linux, an in-process CLAP
  host, the VST3, AUv2, AUv3 and LV2 mock contracts, the shared C++ helper's tests
  and the AAX adapter tests on macOS and in a Windows cross-build under Wine
  (synthetic host). No host, DAW or hardware run.

The table declares the flag in `RavetPluginNotesV1::sysex`
(`ravet_plugin_sysex(entry)` in C); adapters use the SDK-independent
`RavetNativeSysEx.hpp` to split and reassemble. The design is
[decision 0304](decisions/0304-sysex-in-plugin-exports.md).

### Denormal guard

Every export wraps the policy processor in `ravet_native_dsp::DenormalProcessor`
with `DenormalMode::FlushBoth`: for the duration of each processing call,
denormal inputs and results are flushed to zero (FTZ/DAZ on x86-64, FZ on
AArch64), and the previous floating-point mode is restored afterwards, also on
unwinding. The product's processor and the policies therefore run with
denormals flushed in every format; products need no guard of their own. A
platform where the mode cannot be set fails activation (CLAP) or creation (the
native table) instead of processing without the guard.

The native product library additionally exports
`ravet_plugin_with_denormal_mode_v1(mode, callback, context)` from
`RavetPlugin.h`. Mode 0 preserves the current mode; mode 1 enters
`ScopedDenormalMode::FlushBoth`. It calls the C callback synchronously on the
calling thread and restores the exact prior control **and sticky status** on
return. Nested calls restore lexically. Returns 0 on success, 1 for an invalid
mode/null callback, or 2 for an unsupported actual environment without invoking
the callback. No allocation, token or arbitrary register setter is involved.

```c
static void process_native(void *context) { /* bounded DSP using context */ }
int32_t status = ravet_plugin_with_denormal_mode_v1(1, process_native, context);
```

The caller keeps the context valid and the callback must return normally on
this thread: no unwind, longjmp or retained scope. The symbol lives in the
exported product library; adapters need no separate call because their table
processing already has the guard. VST3 `Component::process`, AU render chunks,
AAX algorithm callbacks and LV2 `run` chunks dispatch through that same native
`process` pointer. CLAP process/active flush dispatch through the wrapped
bridge. Host event translation outside product DSP does not change the host's
floating-point policy. Native table tests observe flushing inside DSP, and the
instrument's C callback test checks nested scope entry and exact restoration.
See [the instrument](synth-plugin.md) and
[decision 0291](decisions/0291-instrument-midi-and-c-denormal-scope.md).

### Instance state and editor sessions

A product whose state is more than its parameters, such as an emulated
machine, keeps that state in an instance object
([decision 0300](decisions/0300-plugin-instance-state.md)).
`PluginExport::create_instance` creates one per plug-in instance, on the main
thread, and the formats create every processor through it:

```rust
use ravet_plugin::{EditorSession, Instance, InstanceState, state::StateError};
use std::sync::Arc;

struct MachineInstance(Arc<Machine>);
impl InstanceState for MachineInstance {
    fn save_extra(&self) -> Result<Vec<u8>, StateError> { /* snapshot */ }
    fn load_extra(&self, extra: &[u8]) -> Result<(), StateError> { /* restore */ }
    fn editor_session(&self) -> Option<Box<dyn EditorSession>> { /* per page */ }
}
impl Instance<MachineProcessor> for MachineInstance {
    fn processor(&self) -> MachineProcessor { MachineProcessor::new(self.0.clone()) }
}

impl PluginExport for MyPlugin {
    // …
    fn create() -> MachineProcessor { Self::create_instance().processor() }
    fn create_instance() -> Arc<dyn Instance<MachineProcessor>> {
        Arc::new(MachineInstance(Arc::new(Machine::new())))
    }
}
```

- **Processors.** A format may create several processors for one instance:
  the CLAP export creates one per activation, and every format recreates the
  processor after a panic. Anything that must outlive a processor belongs to
  the instance. Processors and the instance share it without blocking the
  audio thread (for example with `try_lock` or lock-free mailboxes).
- **Extra state.** `save_extra` fills the envelope's extra data (at most
  256 MiB) on every save. `load_extra` runs after `migrate_state` or
  `import_state` and before the parameter values are applied, and an error
  rejects the whole state. State without extra data, including state saved
  before the product had any, passes an empty slice.
- **Editor sessions.** `editor_session` returns an `EditorSession` for each
  loaded page; a page that reloads gets a new one. `message` answers the
  page's `product` messages. `update` is polled with the snapshots, about 20
  times per second, and a returned value is sent as a `product` message.
  Parameter changes go first when both changed.
- **Defaults.** Without `create_instance`, processors come from
  `PluginExport::create`, no extra state is saved, and `product` messages go
  to `PluginExport::editor_message`.
- **Which instance the editor sees.** CLAP, AUv2 and AAX editors run on the
  processing instance. A VST3 controller has its own table instance, which
  mirrors parameter values for the host. When the component runs in the same
  process, the adapter opens the editor on the component's instance instead
  (see [VST3](vst3.md)). LV2 editors run on a mirror in the UI binary, so their
  sessions see a separate instance.

### Factory presets

A product lists the presets it ships with in `Product::with_presets`
([decision 0307](decisions/0307-factory-presets.md)). A preset is either
parameter values by key, with optional extra data for the product
[instance](#instance-state-and-editor-sessions), or a complete state envelope
(for example one saved from the product and embedded with `include_bytes!`):

```rust
use ravet_plugin::Preset;

const PRESETS: &[Preset] = &[
    Preset::values("Slapback", &[("sync", 0.0), ("time", 90.0), ("mix", 25.0)])
        .with_category("Short")
        .with_tags(&["vocal"]),
    Preset::state("Old favourite", include_bytes!("presets/old-favourite.ravetstate")),
];
const PRODUCT: Product<'static> = Product::new(/* … */).with_presets(PRESETS);
```

Each preset becomes one state envelope (`ResolvedProduct::preset_state`), and
every format loads it exactly as it loads saved state: through the product's
`migrate_state` and `import_state` hooks and `InstanceState::load_extra`. A
preset therefore replaces the whole state: parameters it does not name return
to their defaults, and the instance's extra state becomes the preset's (empty
unless given with `with_extra`). An envelope from an earlier product state
version is migrated when loaded.

`Product::resolve` rejects (`ProductError::InvalidPreset(index)`) more than
1,024 presets; names that are blank, longer than 128 bytes, contain control
characters or repeat; categories over 128 bytes or with control characters;
more than 16 tags, or tags that are blank, longer than 64 bytes or contain
commas or control characters; unknown, repeated or read-only parameter keys;
values outside their parameter's range; and envelopes that are not this
product's state (another tag, a newer version, malformed bytes).

How each format offers them:

| Format | Listing | Loading |
|---|---|---|
| CLAP | The entry exports `clap.preset-discovery-factory/2` with one provider, whose ID is the plug-in's CLAP ID (REAPER creates only a provider with that ID), and one location, the plug-in itself, flagged as factory content. Each preset's load key is its name; its category and then its tags (without repeats) are its features. | `clap.preset-load` from that location and key; the host is told with `loaded`, or `on_error` for an unknown key or a file location. |
| VST3 | The controller's `IUnitInfo`: one root unit whose program list "Factory Presets" (ID 1) holds the presets in order. | A program-change parameter (`kIsProgramChange`, `kIsList`, after the other parameters; its ID is the highest free ID below the MIDI controller range). Choosing a program loads it into the controller's mirror, sends it to the component as controller state, and asks the host to reread parameter values. |
| AUv2 | `kAudioUnitProperty_FactoryPresets`, numbered from 0 in product order. | `kAudioUnitProperty_PresentPreset` with a preset number; the preset becomes the present preset, and saved state carries its name. |
| LV2 | `presets.ttl` in the bundle, listed in `manifest.ttl`: one `pset:Preset` per preset (URI: the plug-in URI, `#preset-` and the percent-encoded name), with its control-port values and the envelope as the state property. | The host's preset support (for example lilv's state API) sets the ports and restores the envelope. |
| AAX | Not offered; see the limits below. | — |

Limits:

- **CLAP keys and LV2 URIs are names.** Renaming a preset breaks host
  references to it; reordering does not.
- **VST3 program 0.** The program-change parameter starts at 0 and choosing
  the current program again does nothing, so a host that writes values back
  while restoring a session cannot replace it with a preset. Choosing the
  first preset before any other one therefore needs another program in
  between. Program names only: categories and tags are not exposed
  (`getProgramInfo` returns false), and `setUnitProgramData` is not
  implemented.
- **AUv2** lists names only; categories and tags have no AUv2 property.
- **LV2** port values are read at bundle time by loading each preset into a
  scratch instance of the product, so the build runs the product's state
  hooks. LV2 has no standard category or tag predicate; they are not written.
- **AAX** factory presets are `.tfx` files in a Pro Tools-specific format,
  which RAVET does not generate. AAX hosts keep their own user presets through
  the chunk the adapter already saves.
- **The native table** exposes the presets in `RavetPluginEntryV1::presets`
  (`ravet_plugin_presets(entry)` in C): names, categories, tags and each
  envelope, which adapters pass to `load_state`. Tables built before it have
  none.
- **Evidence is offline** (macOS arm64): unit tests, an in-process CLAP host,
  VST3/AUv2/LV2 mock contracts, the VST3 SDK validator, `auval` on two AUv2
  mocks, lilv and `lv2_validate` on LV2 bundles, and clap-validator on the
  Delay. clap-validator 0.4.1 deadlocks in its own metadata receiver when a
  location reports more than one preset (the Delay's crawl and load tests time
  out; with one preset they pass). REAPER 7.82 lists and loads the Delay's
  presets in VST3 and LV2 (Linux) and in CLAP (macOS arm64); no other DAW has
  been tried. See [work status](WORK_STATUS.md#factory-presets) and
  [CLAP presets in REAPER](WORK_STATUS.md#clap-presets-reaper).

### CLAP export

The `clap` feature (`plugin-clap` on the umbrella crate) builds the CLAP side:

- The descriptor, audio ports, MIDI input/output ports and parameters come from the product.
  Audio ports are the main bus (port 0, flagged main) followed by the
  [auxiliary buses](#auxiliary-buses-and-sidechains).
  Parameters with integer steps, and the bypass toggle, are marked stepped;
  parameters with [value names](#value-names-and-display-ranges) are also
  marked `CLAP_PARAM_IS_ENUM`.
- Parameter text uses `ravet_plugin::text`, shared with the native table.
  Value names and display ranges apply first. The
  bypass parameter and unitless 0/1 toggles read `On`/`Off`; hosts may type
  either the word or the number. Other values show two decimals below
  100, one from 100 (dropped when zero) and none for logarithmic values from
  1,000, so a fractional value never reads as a whole one.
- Host values are snapped to their ranges before the processor sees them, and
  recorded in a shared parameter cache. Values the host sets on the main thread
  update the cache immediately, so saving state never misses them.
- State uses the versioned envelope and the product's hooks. Loading state
  sends every value to the processor and resets it before the next block.
- [Factory presets](#factory-presets) are offered through the entry's
  preset-discovery factory and the `clap.preset-load` extension (only for
  products that declare presets). `ravet_plugin::clap::ClapEntry` is the
  entry `export_plugin!` exports; in-process hosts load it with
  `PluginEntry::load_from_clack::<ClapEntry<MyPlugin>>`.
- Latency is reported at activation; a later change requests a host restart.
  Tail follows `Processor::tail`. Activation applies cached controls before reporting latency; active parameter flushes also detect a latency change.
- Declared MIDI output prepares at most 1,024 generated events and delivers
  validated short MIDI/portable notes through port 0. Both advertised ports use
  the MIDI dialect. Unrepresentable output rejects the generated stream;
  host queue rejection discards the remaining suffix. Successful audio remains
  valid, and no event is replayed on a later block. Cached-state synchronization
  discards generated zero-frame events, as in the native table.
- Every processing call runs inside the product's
  [policies](#automation-and-bypass-policies) and the
  [denormal guard](#denormal-guard).
- A product with an editor gets the CLAP GUI extension when the `editor`
  feature is on: embedded `cocoa` views on macOS, `win32` on Windows and `x11`
  on Linux. On Linux the editor also registers a 10 ms host timer
  (timer-support) to pump GTK while it exists; see [editors](#editors).
- A block carries at most 1,024 events, counting queued editor values. A
  block with more host events is rejected: its outputs are silenced and its
  values are not applied, as in the [native table](#native-table). Editor
  values that do not fit wait for the next block. Only core-namespace events
  are passed to the processor, so the preallocated event buffer never grows
  on the audio thread.

Limits for now:

- Products with several declared layouts offer them as CLAP audio-port
  configurations (`audio-ports-config` and `audio-ports-config-info`), named
  "Mono", "Stereo" or "<in> in, <out> out". The host selects one while the
  plug-in is inactive; the first layout is the default, and the choice is not
  saved with the state. Single-layout products offer neither extension.
  Evidence: an in-process host test, and clap-validator's
  `layout-audio-ports-config` test on the Delay; no host run. LV2 has no
  equivalent and exports the first layout only
  ([decision 0305](decisions/0305-lv2-first-layout.md)).
- `Both` products process f32; see [processing precision](#processing-precision).
- Floating editor windows are not offered, and the CLAP `set_scale` hint is
  accepted but not applied (see [editors](#editors) for the Windows DPI limit).
- The automation reflection racing a concurrent state load can keep the
  automated value for that parameter.

### Native table

With the `native` feature, `export_plugin!` also exports
`ravet_plugin_v1`, which returns the `RavetPluginEntryV1` table declared in
[`crates/ravet-plugin/include/RavetPlugin.h`](../crates/ravet-plugin/include/RavetPlugin.h).
The VST3, AUv2, AUv3, AAX and LV2 adapters are written once against it. The header is
the contract; the Rust side (`ravet_plugin::native`) behaves as follows:

- **Static data.** The product record, per-format identities, layouts (with
  their AAX type IDs) and parameter records are built once, on the first call,
  and live as long as the library. An invalid product has no table (`NULL`).
- **Parameters.** Text uses the same formatting as CLAP; text that does not fit
  the caller's buffer is truncated at a character boundary and reported with 1.
  `normalize`/`denormalize` honour scale and steps and clamp and snap.
  `value_names` (after `legacy_state`; read it with
  `ravet_plugin_value_names(entry, index)`, which returns `NULL` for parameters
  shown as numbers and for older tables) lists each parameter's
  [value names](#value-names-and-display-ranges), so adapters can declare list
  parameters.
- **Instances** own the parameter cache, the editor edit queue and the
  processor inside its policies and denormal guard. `set_value` (a host-side
  change) and editor edits update the cache at once and mark the parameter;
  the next `process` delivers marked values at offset 0, ahead of the host's
  events. At most 1,024 events reach the processor per block; marked changes
  that do not fit wait for the next block. `save_state` writes the envelope
  from the cache. `load_state` applies all values or none, using the product's
  migrate and import hooks; before the next block the processor receives every
  value in a zero-frame block, then a reset (events the processor generates in
  that zero-frame block are discarded).
- **Precision.** `product->precision` reports the [processing
  precision](#processing-precision). `process` takes 32-bit float host
  buffers. `prepare_precision(instance, config, 64)` followed by `process64`
  takes double buffers (`F64` and `Both` products only); `prepare` is
  `prepare_precision` with 32. The host precision chosen at prepare is
  binding: the other process function rejects and silences its outputs. The
  processor runs at its own precision either way, converting where the two
  differ. These two functions follow `editor_idle`; adapters read them only
  when `byte_size` covers them and accept tables of at least
  `RAVET_PLUGIN_ENTRY_V1_BASE_SIZE` (the pre-0.2.0 layout).
- **Processing.** `prepare` takes the main bus followed by
  every [auxiliary bus](#auxiliary-buses-and-sidechains) with its declared
  channel counts (`bus_count = 1 + auxiliary_count`), and `process` takes the
  same buses; adapters supply silence for buses the host leaves disconnected.
  Buses, events and transport are
  converted by `ravet-native`; host buffers are copied into prepared scratch,
  so in-place hosts are safe. Host parameter values need not be exactly
  representable as `float`; they are clamped, snapped and written to the cache,
  and events for unknown IDs or with nonfinite values are dropped. `process`
  and `reset` never allocate. `latency_changed` reports a latency change after
  a block until the adapter reads `timing`.
- **Faults.** A null or misaligned instance pointer is rejected (1, or `NaN`
  from `get_value`) without being dereferenced. Every function catches panics
  and returns 2. After a panic,
  `process` (silencing its outputs), `reset` and `timing` return 2 until the next
  successful `prepare`, which recreates the processor; parameter, state and
  editor calls keep working.
- **Presets.** `presets` (after `set_note_output`; read it with
  `ravet_plugin_presets(entry)`, which returns `NULL` for older tables) lists
  the [factory presets](#factory-presets) with each one's envelope, encoded
  once with the static data. Adapters load a preset with `load_state`.
- **Editor.** `editor_open` attaches the product's web editor, using the same
  editor host as the CLAP GUI extension, to the platform's view kind:
  `RAVET_PLUGIN_VIEW_COCOA` (`NSView`) on macOS, `RAVET_PLUGIN_VIEW_WIN32`
  (`HWND`) on Windows and `RAVET_PLUGIN_VIEW_X11` (X11 Window ID) on Linux;
  other kinds return 1. Resizable editors accept their minimum size (the
  declared size unless the product sets one) to four times their declared
  size. `editor_size` (after `value_names`) carries these limits and the
  aspect-ratio flag; adapters fit host sizes with
  `ravet_plugin_editor_constrain(entry, &width, &height)`, which applies the
  same rule as `Editor::constrain` and falls back to one to four times without
  an aspect ratio for older tables. `editor_open` fits its size the same way;
  `editor_resize` accepts any size within the limits. `take_edits` returns the editor's begin/value/end edits for
  the adapter to report to the host. The web view polls the cache itself;
  `editor_idle` pumps GTK on Linux and does nothing elsewhere.
- **Processor changes.** Values the processor [sets
  itself](#parameters-the-processor-changes) go to the cache during `process`
  and mark the parameter. `take_parameter_changes` (after `legacy_state`;
  read it with `ravet_plugin_take_parameter_changes(entry, instance, …)`,
  which returns 0 for older tables) clears the marks and returns one
  `RAVET_PLUGIN_EDIT_VALUE` record per changed parameter, with its current
  value, from any thread. `RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE` (32)
  marks parameters the processor may change besides the host; adapters report
  their changes as complete gestures and read-only ones as values.

Named-host runs of the Delay through the native adapters are
recorded separately in the [support matrix](support-matrix.md); those runs do
not qualify arbitrary products. The table's own unit tests drive every function through the
table (including a C99 compile of the header that checks every record offset
against the Rust definitions), and `examples/delay-plugin/tests/native.rs` uses
the delay's exported table end to end.

### AAX export

The generic AAX adapter in `crates/ravet-plugin/aax` turns any product into an
unsigned `.aaxplugin` on macOS and Windows from the product's table
(`ravet_plugin_v1`): `python3 scripts/bundle-aax.py --plugin delay --aax-sdk
<external AAX SDK>`, or `--package <crate>` for another product crate. Vendors
sign (PACE-wrap) their own builds. See [AAX](aax.md#generic-aax-adapter-010) for
what maps where, the Windows commands, checks and limits.

## Standalone runner

With the `standalone` feature, `ravet_plugin::standalone::run::<P>(RunnerOptions)`
runs a product as a desktop application on the main thread until its window
closes ([decision 0303](decisions/0303-standalone-runner.md)):

```rust,ignore
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // At the product's declared precision; `standalone::run::<MyPlugin>`
    // processes in f32.
    ravet_plugin::run_standalone!(MyPlugin)
}
```

- **Window.** A `StandaloneWindow` named after the product (so the macOS menu
  reads "Quit <product>") shows the product's editor, with its assets, or a
  generated page with a slider per visible parameter. Products whose editor is
  not resizable get a fixed-size window (`RunnerOptions::fixed_size` overrides
  this): equal content constraints, which also remove the resize border and
  maximize button on Windows and make the GTK window non-resizable on Linux
  ([decision 0310](decisions/0310-standalone-headless.md)). A resizable
  editor's window keeps to the editor's minimum and maximum size, within the
  window's own 320 × 240 to 4096 × 4096, and to its aspect ratio when the
  editor keeps one ([decision 0313](decisions/0313-value-labels-and-editor-size.md)).
- **Settings popup.** The runner lists devices with `IoInventory::scan` (also
  usable on its own) and answers the popup's actions. Start opens the selected
  output, or a clocked duplex stream with an input, at the chosen rate and
  buffer size; the product's main channels map in order onto the selected
  device channels, and a mono product feeds every selected channel. A rate the
  device refuses is reported with `sample_rate_mismatch`.
- **Processing.** The callback runs the product's processor wrapped as in the
  plug-in exports (policies, note model, denormal guard). Editor edits reach
  the processor at the next block. Each new processor receives every current
  value in a zero-frame block at preparation and is then reset, as in the
  exports. Values the processor [sets itself](#parameters-the-processor-changes)
  reach the editor through the cache and are not sent back to the processor.
  MIDI inputs are placed at the offsets their
  arrival times map to, one block late (`MidiBlockClock`). Generated MIDI goes
  to the selected MIDI outputs through a sender thread, without its offsets.
- **MIDI changes while running.** MIDI inputs and outputs can be changed in the
  popup without stopping audio; device, rate, buffer and channel changes still
  need Stop. The engine reserves 16 slots for each kind of input and picks up
  additions and removals at its next block through a wait-free queue, without
  allocating; removed inputs are freed on the main thread. Inputs that stay
  selected keep their connections. New outputs replace the old set on the
  sender thread, and the sender runs whenever the product has a note output,
  even with no output selected at Start. A port that fails to open is named in
  the status and stays unconnected.
- **MIDI 2.0 input.** `Expressive` and `Midi2` products get UMP input where
  the platform has a UMP backend: CoreMIDI on macOS (MIDI 2.0 protocol; it
  translates MIDI 1 sources), the ALSA sequencer on Linux 6.5 or later with
  alsa-lib 1.2.10 or later (MIDI 2.0 protocol; the kernel translates MIDI 1
  clients), and Windows MIDI Services on Windows 11 25H2 or later when its
  API is present (each endpoint's own protocol: MIDI 1 devices send MIDI 1.0
  channel voice; [decision 0315](decisions/0315-windows-midi-services.md)).
  An input whose UMP connection fails, and WinMM inputs on other Windows
  machines, fall back to MIDI 1. `Midi1` products always get MIDI 1, which on
  Windows MIDI Services is the endpoint's UMP translated to MIDI 1 bytes.
  On Windows the popup lists Windows MIDI Services endpoints or WinMM ports,
  never both; `RAVET_WINDOWS_MIDI=winmm` forces WinMM
  ([MIDI guide](midi.md#windows-midi-services-windows)). Both protocols go through the product's [note model](#note-models-mpe-and-midi-20)
  conversion and the same arrival timing; the popup's status says which
  protocol is in use ("MIDI 2.0 input", "MIDI 1 input"). Utility messages are
  ignored; SysEx8, flex data and stream messages are dropped.
- **SysEx.** Products declaring [`with_sysex`](#sysex) receive SysEx from MIDI
  inputs as SysEx7 packets: a MIDI 1 message (up to 1,024 bytes) as a run of
  packets at its arrival offset, all or nothing within the block's 1,024
  events, and UMP SysEx7 packets at their own arrival offsets. Their SysEx7
  output is reassembled and sent to the selected MIDI outputs as whole messages
  of up to 1,024 bytes; longer or malformed output is dropped and counted
  (`Engine::dropped_sysex_output`). Other products drop SysEx.
- **Precision.** `run_standalone!(P)` (or `standalone::run_kernel::<P,
  ravet_plugin::kernel_of!(P)>`) processes at the product's declared
  precision: `Precision::F64` products process in f64 behind the f32 device
  buffers, converting while copying (f32 widens exactly, f64 narrows with Rust
  `as` semantics); `F32` and `Both` process in f32. `standalone::run::<P>`
  processes in f32 and needs `Processor<f32>`. `check_hidden_kernel` is the
  fixture form.
- **Engine ownership.** The product instance outlives streams; each Start
  prepares a fresh processor from it, and Stop drops it with the stream. The
  callback takes no locks and allocates nothing.
- **Editing while stopped.** The editor works fully before the first Start
  and whenever audio is stopped
  ([decision 0314](decisions/0314-standalone-editing-while-stopped.md)). An
  idle processor from the instance runs on the main thread, and after every
  window pump it gets a zero-frame block (`Engine::process_idle`). Parameter
  edits reach it, and products that act on editor messages in their processor
  apply them and publish feedback. For example, a front panel whose session
  queues presses for the processor to apply at block start. No time passes,
  and no audio or MIDI is processed. One processor of the instance exists at a
  time: the idle one is dropped before Start creates the stream's, and comes
  back after Stop or a failed Start. Edits made while stopped therefore reach
  the next Start, including after a device change, and on quit a last idle
  block runs before the state is saved. Products must accept zero-frame
  blocks, as the exports already require. State that only a processor holds is
  lost at every Start and Stop, as on a host's reactivation, so keep it in the
  instance.
- **No device.** With `RunnerOptions::internal_clock`, the popup also lists
  "Internal clock (no audio output)" (`clock::CLOCK_OUTPUT_ID`). Start runs
  the engine on a `clock::ClockStream` thread at the chosen rate (44.1 to
  96 kHz) and buffer (32 to 4,096 frames; 512 by default) and discards the
  audio, so MIDI in and out, meters and editor feedback work without an audio
  device. Blocks are scheduled from the block count, so the clock does not
  drift, but the thread sleeps between blocks and has no real-time priority.
  The clock has no audio input; `clock_request` validates its start action.
  Off by default. Without a window, an application can run
  `Engine::new(...)` on `ClockStream::start(...)` itself
  ([decision 0310](decisions/0310-standalone-headless.md)).
- **State.** Loaded at launch and saved on quit at
  `<data directory>/RAVET/<plugin ID>/state.ravet` (`default_state_path`;
  `RunnerOptions::state_path` changes or, when empty, disables it).
- **Fixtures.** `check_hidden::<P>(scripts, timeout)` runs the window hidden,
  without devices or saved state, until each script evaluates truthy.
  `check_hidden_with` takes other options, such as the internal clock. An
  explicit `RunnerOptions::state_path` is loaded at launch and saved when the
  checks end, so a fixture can check what a session saves; without one, no
  state is read or written.
- **Android.** With the `android` feature and `export_android!(P)`, the same
  engine runs in an Android app: AAudio output, MIDI 1.0 and (Android 13 and
  later) UMP input through AMidi, and the editor in a `WebView`, packaged by
  `scripts/build-android.py`. See [Android standalone runner](android.md)
  ([decision 0316](decisions/0316-android-standalone-runner.md)).

Limits: no auxiliary buses, no file dialogs, MIDI 1 outputs only (sent as
MIDI 1.0 protocol UMP to Windows MIDI Services endpoints), no MIDI 2.0 input
on Windows without the Windows MIDI Services API. Runtime
evidence is from macOS, Linux x86_64 (since 13 December 2026: the MPE synth's
hidden-window fixtures, including an ALSA sequencer source connected as MIDI
2.0 input) and a Windows 11 24H2 VM (the MPE synth's `--check`,
`--check-clock` and `--check-audio`; the Windows MIDI Services path only with
its version check overridden), plus one Android 16 emulator run
([decision 0309](decisions/0309-standalone-midi2-sysex-precision.md),
[decision 0315](decisions/0315-windows-midi-services.md),
[work status](WORK_STATUS.md#host-evidence-0-2-0-linux)).
`examples/mpe-synth-plugin` has a `standalone` feature and binary
(`ravet-mpe-synth`). It has the fixtures `--check`, `--check-audio`,
`--check-clock` and `--check-state`, and on macOS and Linux `--check-ump` and
`--check-live-midi`. The first four edit the level before Start, while running
and while stopped. `--check-audio` also changes the output to the internal
clock between two Starts. `--check-state` checks that an edit made while
stopped is saved on quit and shown at the next launch. `--check-ump` selects a
virtual source (CoreMIDI, or an ALSA sequencer port) and checks that it is
connected as MIDI 2.0 input; `--check-live-midi` does so while the internal
clock runs. `--internal-clock` offers the clock.

## Robustness at the host boundary

Exports run inside third-party hosts, so no panic or C++ exception may cross
into one ([decision 0287](decisions/0287-export-robustness-and-notices.md)):

- Table and CLAP entry points catch panics; the C++ adapters catch exceptions
  at every entry point that can allocate or call the table, and return the
  format's error. This relies on Rust's default `panic = "unwind"`. Do not set
  `panic = "abort"` in a product's release profile: a panic would then end
  the host process.
- Processing paths fault the block with silence instead of panicking, and do
  not allocate. A panic hook may still allocate and print while a fault is
  being handled; that happens only on the fault path.
- Every bundle script ships RAVET's licence, the third-party notices of the
  crates linked into the product, and the Rust standard library notice; see
  [dependency notices](dependency-notices.md).

## Linux and Windows builds

On Linux the bundle scripts run natively and produce CLAP, VST3 and LV2 bundles
(AAX is built on macOS and Windows only):

```sh
python3 scripts/bundle-clap.py --plugin delay        # target/clap/release/RAVET Delay.clap
python3 scripts/bundle-vst3.py --plugin delay --sdk /path/to/vst3sdk
python3 scripts/bundle-lv2.py --plugin delay --sdk /path/to/lv2
```

The CLAP bundle on Linux and Windows is the product library itself, renamed to
`<Name>.clap`. Editor products need GTK 3, WebKitGTK 4.1 and JSON-GLib
development packages on Linux, and on Windows the WebView2 SDK at build time
(`RAVET_WEBVIEW2_SDK`, an extracted `Microsoft.Web.WebView2` NuGet package; see
[bundle tool](bundle-plugin.md)) and the WebView2 Runtime on the user's
machine. MSVC builds link the SDK's static loader, so no `WebView2Loader.dll`
ships in any bundle.

### Windows cross-builds

`--target windows` on `bundle-clap.py`, `bundle-vst3.py`, `bundle-lv2.py` and
`bundle-aax.py` builds the x86_64 Windows bundles from Linux (or macOS)
([decision 0285](decisions/0285-linux-windows-plugin-builds.md)):

```sh
# Once: cargo-xwin and the Windows target. The first cargo-xwin run downloads
# Microsoft's CRT and Windows SDK and asks you to accept their licence.
cargo install --locked cargo-xwin
rustup target add x86_64-pc-windows-msvc
# Also needed: CMake, clang (clang-cl), and Wine for LV2 (optional otherwise).

python3 scripts/bundle-clap.py --plugin delay --target windows
python3 scripts/bundle-vst3.py --plugin delay --sdk /path/to/vst3sdk --target windows
python3 scripts/bundle-lv2.py --plugin delay --sdk /path/to/lv2 --target windows
python3 scripts/bundle-aax.py --plugin delay --aax-sdk /path/to/AAX_SDK --target windows
```

| Format | Windows bundle | Windows check to run there |
|---|---|---|
| CLAP | `target/clap/windows/release/RAVET Delay.clap` | `clap-validator.exe validate "RAVET Delay.clap"` |
| VST3 | `target/vst3/generic/delay/windows-release/VST3/Release/ravet_delay_vst3.vst3` | `validator.exe` from that build's `bin/` |
| LV2 | `target/lv2/windows/ravet_delay.lv2` | `ravet_lv2_contracts.exe` from `target/lv2/windows/generic-ravet_delay/` |
| AAX | `target/aax-plugin/windows-delay/RAVET Delay.aaxplugin` | `ravet_aax_check.exe` from the same directory (not Avid's validator) |

How it works:

- Rust is built with `cargo xwin build|rustc --target x86_64-pc-windows-msvc`.
  The C++ adapters are configured with
  `-DCMAKE_TOOLCHAIN_FILE=scripts/cmake/windows-xwin.cmake`, which wraps
  cargo-xwin's clang-cl toolchain file and restores the Windows system
  libraries it clears. The scripts take `PATH` and that toolchain's location
  from `cargo xwin env`; CMake's default generator (Makefiles) is used.
- The C runtime is linked statically on both sides (Rust
  `-C target-feature=+crt-static`, C++ `/MT`), so bundles and the cross-built
  tools need only system DLLs and run on Windows without the Visual C++
  Redistributable.
- Programs that must run at build time run under Wine
  (`CMAKE_CROSSCOMPILING_EMULATOR`): the LV2 Turtle generator (required) and
  the contract tests (skipped without Wine). Format validators are not run on
  the build machine.
- The VST3 SDK's Windows folder-icon step calls `attrib`; the scripts put a
  no-op `attrib` on `PATH`, so the bundle folder's system attribute is not set.

The official clap-validator Windows release needs the Visual C++
Redistributable; on a Windows installation without it, build clap-validator
from source with `cargo xwin build --release --target x86_64-pc-windows-msvc`
and `CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"`.
Native Windows builds (MSVC) use the commands in each format's guide; they have
not been run. Evidence for both platforms is in [work status](WORK_STATUS.md).

## Format identities

All identities derive from the plug-in ID, using the same derivations as RAVET
Foundry:

| Format | Identity |
|---|---|
| CLAP | The plug-in ID |
| VST3 | Processor and controller class IDs from SHA-256 of `<id>/processor` and `<id>/controller` |
| AU | Type from the category (`aufx`, `aumu`, `aumf`); subtype from the plug-in ID, manufacturer from the vendor (four letters each) |
| AAX | Manufacturer, product and one type ID per layout, from SHA-256 of `<id>/MANUFACTURER`, `<id>/PRODUCT`, `<id>/MONO`, `<id>/STEREO` or `<id>/<inputs>x<outputs>` |
| LV2 | `urn:<id>` |

`IdentityOverrides` keeps any of them from an earlier product, including the
AAX type IDs (`aax_types`, one per layout in layout order). Tests pin every
derivation, which never changes within a major version. Construct overrides
with `..IdentityOverrides::NONE` so fields added later keep their defaults.

## Saved state

`ravet_plugin::state` defines one little-endian envelope for every format:
magic `RAVETSTA`, envelope version, product tag and state version, parameter
ID/value pairs and optional product extra data (up to 256 MiB), written by the
product's [instance](#instance-state-and-editor-sessions). Read-only
parameters are not saved.

`state::restore` matches saved values to the current product by ID. Unknown IDs
(removed parameters) are dropped and missing ones take defaults. Values outside
the current range are rejected rather than clamped. State from a newer product
version is rejected. A product's `StateHooks` can `migrate` state written by an
earlier product state version, and `import` data without the RAVET magic, such
as sessions from another framework. Restoring never partially applies state.

CLAP, VST3 and the standalone runner store one unnamed state stream, so state
from another framework reaches `import` unchanged. AUv2, AAX and LV2 look
state up by key, and RAVET saves under its own: the `RAVET` `ClassInfo` key,
chunk `RvSt` and the `urn:ravet:lv2:state` property. A product replacing an
earlier version names that version's key in `IdentityOverrides`:

| Field | Read from |
|---|---|
| `legacy_au_state_key` | AUv2 `ClassInfo` key with a data value |
| `legacy_aax_state_chunk` | AAX chunk with that ID |
| `legacy_lv2_state_key` | LV2 state property with an `atom:Chunk` value |

On restore, the adapter passes the bytes under the legacy key to the state
loader when RAVET's key is absent (AAX: whenever the host sets that chunk),
and the product's `import` converts them. A session holding both keys loads
RAVET's. State is always saved under RAVET's key, so a session saved again
cannot be opened by the earlier version. The keys must differ from RAVET's
own. The AUv3 adapter has no legacy key: AUv3 sessions are new with RAVET.
No DAW has restored a session through a legacy key yet; adapter tests cover
the lookup.

These rules implement the saved-state section of the
[compatibility policy](compatibility.md).

## Editor protocol

`ravet_plugin::editor` defines the JSON messages between a plug-in and its web
editor, so products write no editor codec. Messages are objects with a `type`;
parameters are addressed by key, and values are physical unless sent as
`normalized`.

| Direction | `type` | Fields |
|---|---|---|
| Editor → plug-in | `ready` | `protocol` (currently 1) |
| | `begin`, `end` | `key` |
| | `set` | `key`, `value` or `normalized`, inside an open gesture |
| | `commit` | `key`, `value` or `normalized`: one complete edit |
| | `product` | `data`, product-defined |
| Plug-in → editor | `info` | `protocol`, product name/vendor/version/category, parameter metadata |
| | `snapshot` | `sequence`, all values by key, optional `telemetry` and `product` |
| | `changes` | `sequence`, changed values by key |
| | `product` | `data` |

`editor::parse` rejects messages over 64 KiB, malformed JSON, unknown types or
keys, edits to read-only parameters, nonfinite values, and a `protocol` other than
1. Values clamp and snap to the parameter's range. `Gestures` tracks open
gestures per editor: `set` needs an open gesture, `commit` is refused while one
is open on the same parameter, and `close_all` returns the gestures to end when
the editor closes. Several parameters may have gestures open at once.
`sequence` increases with each snapshot or change message, so editors can drop
stale updates.

The transport and injected JavaScript client are described below.

## Editors

`Product::with_editor(Editor::new(html, width, height))` gives a product a web
editor: one HTML page of up to 1 MiB, between 64 and 4096 pixels in each
direction, opening at `width` × `height`. By default the editor keeps that
size. Builder methods make it resizable
([decision 0313](decisions/0313-value-labels-and-editor-size.md)):

```rust
use ravet_plugin::Editor;

const EDITOR: Editor = Editor::new(include_str!("../editor/index.html"), 1227, 589)
    .resizable()                  // up to four times 1227 × 589
    .with_minimum_size(818, 393)  // down to 818 × 393 (default: 1227 × 589)
    .keeping_aspect_ratio();      // sizes keep 1227:589
```

- A resizable editor accepts sizes from its minimum (at least 64 in each
  direction and at most its declared size) to four times its declared size.
- With `keeping_aspect_ratio`, every format fits the host's proposed size to
  the declared ratio: the widest size inside the proposal whose height is the
  ratio's (rounded half up), clamped to the limits, so the page never
  letterboxes. `Editor::constrain` is the rule; fitting its result again
  changes nothing.
- How each format applies it: CLAP `get_resize_hints` (with
  `preserve_aspect_ratio` and the declared ratio) and `adjust_size`; VST3
  `checkSizeConstraint` and `onSize`; the AUv2 Cocoa view fits its own frame;
  AUv3 fits the editor in `viewDidLayout` and asks the host for the fitted size
  through `preferredContentSize`; LV2 fits host `ui:resize` calls and asks the
  host for the fitted size through its `ui:resize` feature; AAX reports the
  minimum through `GetMinimumViewSize` (Pro Tools opens AAX editors at
  `GetViewSize`, the declared size); the standalone window sets content
  constraints and locks its aspect ratio.
- CLAP `set_size` and the native table's `editor_resize` accept any size
  within the limits, also one off the ratio, so a host that imposes a size
  still gets a working (letterboxed) editor.
- `Editor` is a struct with public fields; `Editor::new` fills the new
  `minimum_size` (`None`) and `keep_aspect_ratio` (`false`) fields. Literals
  naming only `html`, `width`, `height` and `resizable` no longer compile:
  use `Editor::new` or end the literal with `..Editor::new(html, width, height)`.

The editor is built only with the `ravet-plugin` feature `editor` (umbrella
`plugin-editor`), which adds `ravet-webview`:

```toml
ravet-plugin = { version = "…", features = ["clap", "native", "editor"] }
```

Without it, `clap` and `native` build no web view: the CLAP export offers no
GUI extension and the native table reports a 0 × 0 editor, so adapters show
none. Products without an editor leave the feature off and link no WebKit or
Cocoa bindings. The delay and gain examples turn it on.

The editor opens in every format that has an embedded editor on the platform
([decision 0293](decisions/0293-cross-platform-plugin-editors-and-asset-origin.md)):

| Platform | Web view | CLAP | VST3 | LV2 | AAX | AUv2 |
|---|---|---|---|---|---|---|
| macOS | Cocoa/WebKit | `cocoa` | `NSView` | `CocoaUI` | `NSView` | Cocoa view |
| Windows | Win32/WebView2 | `win32` | `HWND` | `WindowsUI` | `HWND` | — |
| Linux | GTK 3/WebKitGTK 4.1 on X11 or XWayland | `x11` | `X11EmbedWindowID` | `X11UI` | — | — |

Windows needs the WebView2 Runtime installed (Windows 11 ships it); editor
sizes there are the host's physical pixels, and WebView2 scales page content by
the monitor's DPI, so above 100 % display scaling a fixed-size page has fewer
CSS pixels than its declared size. Keep layouts responsive; content-scale
negotiation is open work. On Linux the parent is an X11 window, which need not
be an XEmbed socket: the editor's GtkPlug is mapped inside plain host windows
such as REAPER's. GTK work is pumped by `editor_idle` (VST3 `IRunLoop` timer,
LV2 idle interface) or a CLAP host timer; hosts already running GTK on Wayland,
or built on GTK 2/GTK 4, are refused. Keyboard input in Windows and Linux
editors is not validated yet. Evidence and hosts are listed in the
[support matrix](support-matrix.md) and [work status](WORK_STATUS.md).

### Editor assets

Images, fonts, scripts and styles need not be inlined into the 1 MiB page or
sent through 64 KiB messages. Declare them as `EditorAsset`s and refer to them
by relative URL:

```rust,ignore
use ravet_plugin::{Editor, EditorAsset};

const ASSETS: &[EditorAsset] = &[
    EditorAsset::new("app.js", include_bytes!("../editor/app.js")),
    EditorAsset::new("img/knob.png", include_bytes!("../editor/img/knob.png")),
    // An explicit content type when the extension does not give one.
    EditorAsset { path: "data/curve.bin", mime: "application/octet-stream", data: include_bytes!("../editor/curve.bin") },
];
// Product::new(…).with_editor(Editor::new(…)).with_editor_assets(ASSETS)
```

The page then refers to each asset by its relative path, exactly as declared:
a stylesheet link to `style.css`, a script element for `app.js` and an image
whose source is `img/knob.png`.

With assets, the page itself is served as `index.html` from a local asset
origin that also serves them: `ravet://editor/` on macOS,
`ravet-<id>://editor/` on Linux and `https://editor.ravet.invalid/` on Windows.
Requests are answered from the binary's memory (GET only, 404 for unknown
paths); nothing is read from disk and nothing reaches the network. Products
without assets keep the inline page. Limits, checked by `Product::resolve`
(`ProductError::InvalidEditorAsset`): at most 4,096 assets, 64 MiB each and
256 MiB in total; paths of at most 512 bytes from ASCII letters, digits and
`._-/`, with no `.`, `..` or empty segment; `index.html` is reserved. An empty
`mime` infers the type from the extension (HTML, CSS, JavaScript, JSON, SVG,
PNG, JPEG, GIF, WebP, ICO, WOFF/WOFF2, TTF/OTF, WASM, WAV, MP3, text), else
`application/octet-stream`. Each request copies the asset once. The Gain
example ships `asset.css` this way.

RAVET injects its editor client into the page's `<head>`. The client speaks the
[editor protocol](#editor-protocol) and exposes `window.ravetPlugin`:

| Member | Purpose |
|---|---|
| `info` | Product and parameter metadata, or `null` until it arrives |
| `value(key)`, `normalized(key)` | Current physical or 0–1 value |
| `on("info" \| "values" \| "product", listener)` | Metadata, value updates (`{values, changed}`) and product messages |
| `set(key, value)`, `setNormalized(key, n)` | One complete edit |
| `begin(key)`, `update(key, value)`, `updateNormalized(key, n)`, `end(key)` | A continuous gesture |
| `send(data)` | A product-channel message; the instance's editor session (or `PluginExport::editor_message`) may reply |

On macOS, focusing a text field in the page takes keyboard focus from hosts
that keep it for their own shortcuts, such as Pro Tools, and gives it back when
the field loses focus; see [keyboard focus](native-editor.md#keyboard-focus).
The editor protocol is unchanged.

`examples/gain-plugin/editor/index.html` is a minimal example;
`examples/delay-plugin/editor/index.html` draws knobs and a division selector.

Editor edits update the parameter cache immediately, then travel through a
bounded lock-free queue (256 edits) to whichever thread delivers parameter
events. That thread sends the host gesture-begin, value and gesture-end events,
and gives the processor the values at the start of the block; host automation
later in the block still wins. A complete edit is queued all at once or not at
all. If the queue is full, the edit is dropped and the page keeps showing the
host's value. Closing the editor ends every gesture the page left open.

The web view asks the plug-in for its next message 20 times a second.
Queued messages (`info`, product replies) go first, then a snapshot, which is
rebuilt only when a value changes. Messages are limited to 64 KiB. A product with
so many parameters that `info` exceeds this receives no `info`. Static data
belongs in [editor assets](#editor-assets); larger dynamic data still has to be
split by the product.

## Build and distribute the product

Use the [unified bundle tool](bundle-plugin.md) to build one product crate and
assemble CLAP, VST3, native AUv2, AAX and LV2 bundles. AUv3 app extensions
are built separately with `scripts/bundle-auv3.py` ([AUv3](audio-unit.md#auv3-app-extension-020-prototype)). That guide documents SDK
settings/environment precedence, external manifests, output paths, vendor signing
hooks and optional format validators. [Foundry](foundry.md) generates consumer-owned
PluginExport projects and calls the same tool. Shipping, production signing and
host validation remain product responsibilities.
