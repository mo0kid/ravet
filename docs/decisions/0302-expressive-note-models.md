# 0302: Note models for MPE and MIDI 2.0 in the plug-in export layer

**Date:** 10 December 2026  
**Status:** Prototype in `ravet-plugin` (`ravet_plugin::notes`, the product
declaration, the CLAP export and the native table), the VST3 adapter (note
expressions) and the AUv2 adapter (MPE property, MIDI 2.0 event lists).
Evidence: offline only, on macOS arm64 (see
[work status](../WORK_STATUS.md#note-models)). No host has run it. It is the
first item of
[0.2.0 section 1](../releases/0.2.0.md#1-mpe-and-midi-20-in-every-format).

## Context

The generic exports (CLAP, VST3, AUv2, AAX and LV2) give a product bounded MIDI
1 short messages only (`EventData::Midi`). A product that wants MPE must parse
member channels itself, and no export carries MIDI 2.0 resolution or per-note
expression. The pieces below the export layer already exist:

- `ravet-foundation` events: `NoteWithId`, `NoteOffScoped`, `NoteChoke`,
  `NoteEnd`, `NoteExpression` (f64 values), scoped parameter values and
  modulation, and `Ump` packets.
- MIDI 2.0 channel voice codecs (`Midi2Message`), UMP framing and SysEx
  assembly ([MIDI](../midi.md)).
- The two-zone MPE receiver in `ravet-instrument` ([decision 0059](0059-two-zone-mpe-receiver.md)).
- The native event record `RavetNativeEventV1` already has tags for notes with
  IDs, note expressions, scoped parameters and UMP.

The formats differ:

| Format | Per-note data the host can send |
| --- | --- |
| CLAP | Note dialects CLAP (note IDs and note expressions), MIDI, MIDI-MPE and MIDI2 (UMP) |
| VST3 | Note events with note IDs, note expressions and poly pressure; no UMP |
| AUv2 | MIDI 1 events; MIDI event lists (UMP) where macOS and the host provide them; an MPE support property |
| AUv3 | MIDI event lists; not on the generic layer yet |
| AAX, LV2 | MIDI 1 only; MPE is multi-channel MIDI 1 |

The owner decided (10 December 2026) that a product chooses its model, either
notes with expressions or MIDI 2.0 messages, and may also ask for the original
MIDI and UMP alongside the converted events. MIDI 1 stays the default. MIDI 2.0
stays excluded from AAX and LV2 (9 November 2026).

## Decision

### Product declaration

`Product::with_note_model(NoteModel)` selects what the processor receives on
its note input and may send on its note output:

| Model | Processor receives |
| --- | --- |
| `NoteModel::Midi1` (default) | MIDI 1 short messages, exactly as in 0.1.0 |
| `NoteModel::Expressive` | Notes with IDs and per-note expressions at f64, with MPE already decoded |
| `NoteModel::Midi2` | MIDI 2.0 channel voice messages as UMP |

- `Product::with_raw_midi(true)` also delivers the original messages, before
  conversion, as `EventData::Midi` or `EventData::Ump`. Each original event
  carries the same frame offset as the converted events made from it, and
  comes before them. With `Midi1` the flag changes nothing.
- `Product::with_mpe(MpeZones)` declares the zones the product expects: lower
  and upper member counts, and pitch bend ranges (default 48 semitones on
  members and 2 on the master, as in MPE). It applies to `Expressive` input
  decoded from MIDI 1, and to MPE output. A host's RPN 6 (MPE configuration
  message) and RPN 0 (bend range) replace the declared values for that instance
  until the next reset.
- `Expressive` and `Midi2` products must have note input or output. The
  declaration is checked when the product is resolved.

### The expressive vocabulary

The existing foundation events, with one addition:

- `NoteWithId` on and off. Velocity is f32 0..=1. MIDI 1 velocity v becomes
  v / 127, and MIDI 2.0 16-bit velocity becomes v / 65535.
- `NoteExpression` with the existing seven kinds and ranges: volume, pan,
  tuning (semitones), vibrato, expression, brightness and pressure. Values are
  f64, so 32-bit MIDI 2.0 values keep their resolution.
- MIDI 2.0 per-note controllers that no standard expression covers arrive as
  the original UMP. (The proposal added an `EventData::NoteController` event
  for them; it was left out to avoid a new event kind in every crate and in the
  native record. It can be added later if VST3 custom note expressions need it.)
- Channel-wide messages that are not per-note (control changes other than
  CC 74 on MPE member channels, program change, channel pressure and bend on a
  non-MPE channel or the master channel) arrive as `EventData::Midi`, or as
  `EventData::Ump` when they came from MIDI 2.0.

### Note identities

- Notes that arrive with a host ID (CLAP, VST3) keep it.
- Notes that arrive as MIDI 1 or MIDI 2.0 get an ID from a per-instance counter
  that starts at 0, increases by one and wraps, skipping IDs that are still
  held. Expressions addressed by channel and key go to every held note with
  that channel and key, and a note-off releases the oldest of them. At most 256
  notes are tracked; when more are held, the oldest is forgotten and counted.
- On output, an adapter that must address notes by channel and key looks up the
  ID's channel and key from its note-on. Expressions for an unknown ID are
  dropped and counted.

### Conversion rules

Into `Expressive`:

- CLAP and VST3 note expressions map one to one. VST3 poly pressure becomes the
  pressure expression.
- MPE over MIDI 1, with the declared or negotiated zones: on member channels,
  pitch bend becomes tuning (bend / 8192 × the member bend range), channel
  pressure becomes pressure, and CC 74 becomes brightness, each sent to every
  held note on that channel. Master channel messages stay channel-wide.
- MIDI 2.0: per-note pitch bend becomes tuning, scaled by the per-note pitch
  bend sensitivity (RPN 00/07, shared by every note on the channel). The
  specification gives it no default, so RAVET assumes the declared member bend
  range (48 semitones unless the product says otherwise) until the host sends
  it. Poly pressure becomes pressure. Registered per-note controllers mirror
  the MIDI 1 control change numbers (M2-104-UM 1.1.2, appendix A): 10 pan,
  11 expression, 74 brightness and 77 vibrato depth become those expressions.
  Volume (7) is not mapped, because MIDI volume has no defined gain law and the
  expression is a linear gain. Values scale as v / 0xFFFFFFFF; bipolar values
  are centred on 0x80000000, and both extremes reach ±1.
- Plain MIDI 1 without MPE: notes become `NoteWithId`, poly pressure becomes
  pressure, and everything else stays `EventData::Midi`.

Into `Midi2`:

- CLAP MIDI2 dialect packets pass through unchanged.
- MIDI 1 and MPE from any format are translated to MIDI 2.0 protocol messages
  as the MIDI 2.0 specification's default translation describes (M2-104-UM
  1.1.2, appendix D.3), channel by channel: Min-Center-Max upscaling, a note-on
  with velocity 0 becomes a note-off with velocity 0x8000, RPN and NRPN
  sequences become one controller message, and bank select travels with the
  next program change. A data entry without its LSB is translated at the end of
  the block, as the specification's optional timeout allows. System messages
  keep their MIDI 1 form in UMP (message type 1). MPE is not turned into
  per-note controllers, so a `Midi2` product receiving MPE still sees MPE on
  member channels.
- CLAP and VST3 note expressions become per-note messages on the note's key:
  tuning becomes per-note pitch bend, pressure becomes poly pressure, and the
  others become registered per-note controllers where one is defined, or
  assignable ones in a documented range otherwise.

Out of a product (note output):

| Format | `Expressive` output | `Midi2` output |
| --- | --- | --- |
| CLAP | Note events and note expressions | MIDI2 events |
| VST3 | Note events and note expressions | Note events and note expressions converted from per-note messages |
| AUv2 | MPE over MIDI 1 | MIDI event lists when the host set an event-list callback, else MIDI 1 translation |
| AAX, LV2 | MPE over MIDI 1 | MIDI 1 translation (no MIDI 2.0 claim) |

CLAP receives the product's events unchanged. For the native table the adapter
chooses the output with `set_note_output` before preparing (MIDI 1 by default,
note events for VST3, UMP for AUv2 event lists). AudioToolbox bridges
event-list output to hosts that set only a legacy MIDI output callback.

To MIDI 1, values are downscaled by dropping low bits, as the specification
recommends, so MIDI 1 → MIDI 2.0 → MIDI 1 returns the original value. A value outside the
target's range is not clamped: the event is dropped and counted, as unknown IDs
are. MPE output allocates member channels with the declared zones, least
recently used first, and sends the MPE configuration message when the instance
is activated.

### Ports and host negotiation

- CLAP: `Expressive` ports offer the CLAP, MIDI-MPE and MIDI dialects and prefer
  CLAP; `Midi2` ports offer MIDI2, MIDI-MPE and MIDI and prefer MIDI2.
- VST3: `Expressive` and `Midi2` controllers implement `INoteExpressionController`
  for volume, pan, tuning, vibrato, expression and brightness (pressure arrives
  as poly pressure), and `INoteExpressionPhysicalUIMapping` (X → tuning,
  Y → brightness). `IMidiMapping` stays for MIDI 1 controllers.
- AUv2: report MPE support for `Expressive` and `Midi2` products. `Midi2`
  products report MIDI 2.0 as their MIDI protocol and accept MIDI event lists;
  AudioToolbox then delivers MIDI 1 input as MIDI 2.0 event lists too.
  `Expressive` products keep MIDI 1, the protocol MPE controllers use.
- AAX and LV2: MIDI 1 only, decoded as MPE with the declared zones.

### Native table

- The entry table gains a pointer, `notes`, to a `RavetPluginNotesV1` record
  (model, raw flag, zones and bend ranges), after `process64`. Adapters read it
  only when `byte_size` covers it (`RAVET_PLUGIN_ENTRY_HAS(entry, notes)`).
  Older tables are `Midi1`. (The proposal appended fields to the product
  record, which has no size field of its own; the entry's `byte_size` already
  gates additions.)
- `RavetNativeEventV1` needs no new tag: notes, expressions and UMP use the
  existing tags.
- The conversion code lives in Rust (`ravet-plugin`), not in each C++ adapter.
  Adapters pass the host's events as they arrive: notes and expressions as the
  existing tags, MIDI as `RAVET_NATIVE_MIDI`, and UMP as `RAVET_NATIVE_UMP`.
  One converter then serves every format, and its tests run without an SDK.

## Alternatives rejected

- **One fixed model for everyone.** Notes and expressions fit CLAP and VST3 but
  lose MIDI 2.0 messages a product may want verbatim. UMP everywhere loses
  CLAP and VST3 note IDs and makes every product parse MIDI 2.0. The owner chose
  to let the product pick.
- **Conversion in each C++ adapter.** Five copies of the MPE and MIDI 2.0 rules,
  each tested only where its SDK is present.
- **Clamping out-of-range values on output.** It would hide product bugs.
  Dropping and counting matches how the layer treats other unrepresentable
  output.

## Consequences

- Existing products are unchanged: `Midi1` is the default and the table field
  defaults to it.
- The conversion layer is new code on the audio thread. It must not allocate,
  and must stay within the existing 1,024 events per block. Converted events
  count toward that limit; a block whose conversion would exceed it is
  rejected as an over-full block is today.
- Per-note state (held notes, IDs, MPE zones, last expressions) becomes part of
  each instance and is reset with it. It is not saved.
- Evidence must come from named hosts. REAPER and Logic are the minimum, and
  Bitwig, Cubase and Studio One are wanted, because MPE handling differs by
  host. Converter tests alone do not establish host support.

## Resolved and open questions

- Resolved from M2-104-UM 1.1.2: the per-note pitch bend range is RPN 00/07,
  in 7.25 fixed point and shared by the channel, with no stated default; the
  registered per-note controllers are listed in appendix A. Output of other
  expressions uses registered per-note controllers only; no assignable range is
  reserved.
- Resolved from the macOS SDK headers: an AUv2 declares the protocol it wants
  with `kAudioUnitProperty_AudioUnitMIDIProtocol`, the host states its own with
  `kAudioUnitProperty_HostMIDIProtocol`, input arrives through
  `MusicDeviceMIDIEventList`, output goes through
  `kAudioUnitProperty_MIDIOutputEventListCallback`, and
  `kAudioUnitProperty_SupportsMPE` announces MPE.
- Open: whether Logic sends MIDI event lists to an AUv2, which only a host run
  can show.
