# 0304: SysEx in the generic plug-in exports

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (product flag, native table field, CLAP
export), `ravet-native` (`RavetNativeSysEx.hpp`) and the VST3, AUv2 and LV2
adapters, with offline macOS arm64 and Linux x86_64 evidence. The AAX adapter is
checked with a synthetic host on macOS arm64 (AAX SDK 2.10.0) and as a Windows
x64 cross-build under Wine (SDK 2.8). See
[work status](../WORK_STATUS.md#plugin-sysex).

## Context

Until now the generic exports carried MIDI 1 short messages, notes and MIDI 2.0
channel voice, but no System Exclusive. AUv2, AAX and LV2 dropped host SysEx,
VST3 failed the whole block on a data event until 11 December 2026 and then
dropped it too, and products could not send any. The pieces existed: the
foundation splits and reassembles MIDI 2.0 SysEx7 packets
([decision 0051](0051-ump-short-sysex.md)), and the native table already
carries UMP records (`RAVET_NATIVE_UMP`). CLAP SysEx events point at byte
buffers owned by the host or the plug-in, so reading or creating them needs
`unsafe` code, which `ravet-clap` forbids and `ravet-plugin` allows only in
named places. The owner chose SysEx in every format, with that `unsafe`
confined to the CLAP export (11 December 2026).

## Decision

- **Opt-in per product.** `Product::with_sysex(true)` carries SysEx on the
  declared note ports, in both directions the product has. It needs a note
  input or output (`ProductError::SysExWithoutNotes`). Off by default: hosts'
  SysEx is dropped as before.
- **One form for every model.** The processor receives and sends SysEx as
  MIDI 2.0 SysEx7 packets (`EventData::Ump`, message type 3, group 0): one
  packet per six payload bytes, without `F0`/`F7`, in order at the frame where
  the message arrived. Products reassemble with `SysExAssembler` and split with
  `UmpSysExChunk`. No new event kind, and every note model passes the packets
  through unchanged in both directions.
- **The table carries packets.** `RavetPluginNotesV1::sysex` declares the
  flag. Adapters split host SysEx into `RAVET_NATIVE_UMP` records and
  reassemble the product's records into whole messages, with the shared,
  SDK-independent `RavetNativeSysEx.hpp` (`SysExInput`, `SysExOutput`).
- **Per format.**
  - CLAP: `clap_event_midi_sysex` in and out; MIDI 2.0 SysEx7 events also
    arrive through the existing MIDI2 path.
  - VST3: `kDataEvent` (`kMidiSysEx`) in and out.
  - AUv2: `MusicDeviceSysEx` and SysEx in MIDI packet lists in; SysEx7 in
    MIDI event lists in; out as its own MIDI packet list after the block's
    short messages, or as SysEx7 in event lists for `Midi2` products.
  - LV2: `midi:MidiEvent` atoms starting with `F0`, in and out.
  - AAX: SysEx split over packets of up to four bytes, in (as a stream that may
    span blocks) and out.
- **Bounded.** A message counts one event per packet against the block's event
  limit (1,024 in the adapters); a whole message that does not fit is dropped.
  Output reassembly uses a fixed 64 KiB arena per block; larger or malformed
  output is dropped and counted. Nothing allocates on the audio thread.
- **The `unsafe` code.** Two functions in `ravet-plugin`'s CLAP export
  (`clap_sysex.rs`): one borrows a host input buffer for the process call, one
  creates an output event pointing into the arena, which is not released before
  the next process call. `ravet-clap` stays free of `unsafe`.

## Alternatives rejected

- **A variable-length SysEx event kind in the table.** It would need
  pointer-carrying records and new ownership rules in every adapter; SysEx7
  packets reuse a record the table already validates.
- **SysEx in every format but CLAP.** It would avoid the `unsafe` exception at
  the cost of CLAP, the format RAVET exports most directly, lacking a feature
  the others have.
- **Deferring SysEx to 0.3.0.** Hardware-editor and patch-librarian products
  need it, and the building blocks were in place.

## Consequences

- SysEx timing is the arrival frame of the whole message; AUv2 legacy SysEx
  arrives at offset 0, and its output follows the block's short messages.
- AUv2 delivers SysEx split across MIDI packets as separate messages (AUBase
  passes each packet from `F0` to its end).
- The standalone runner still drops SysEx from MIDI devices. (Changed by
  [decision 0309](0309-standalone-midi2-sysex-precision.md): it now carries
  SysEx in both directions for products that declare it.)
- No host, DAW or hardware run has exercised any of it yet.
