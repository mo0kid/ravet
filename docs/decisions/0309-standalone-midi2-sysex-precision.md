# 0309: MIDI 2.0 input, SysEx and f64 processing in the standalone runner

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (`standalone` feature), `ravet-midi-device`
(UMP arrival times, ALSA sequencer UMP input) and `ravet-core-midi` (used
unchanged). Evidence: macOS arm64, including CoreMIDI runs with virtual
sources; the Linux code is compile-checked only. No hardware MIDI device has
been used. See [work status](../WORK_STATUS.md#standalone-midi2).

## Context

The generic runner ([decision 0303](0303-standalone-runner.md)) read MIDI 1
byte messages through midir, dropped SysEx, and required `Processor<f32>`.
Meanwhile the plug-in exports gained note models
([decision 0302](0302-expressive-note-models.md)), SysEx as SysEx7 packets
([decision 0304](0304-sysex-in-plugin-exports.md)) and f64 processing behind
f32 host buffers ([decision 0299](0299-configurable-export-precision.md)). The
[0.2.0 plan](../releases/0.2.0.md) asks for UMP input in the runner on every
desktop and mobile platform, with MIDI 1 fallback, and f64 processing behind
the f32 device buffers.

The backends differ:

| Platform | MIDI 2.0 input | State in RAVET before this change |
| --- | --- | --- |
| macOS | CoreMIDI event lists, protocol chosen per input port | `ravet-core-midi`: guarded UMP inputs by unique ID |
| Linux | ALSA sequencer UMP clients (kernel 6.5, alsa-lib 1.2.10) | None; midir uses the legacy sequencer API |
| Windows | Windows MIDI Services (WinRT SDK and a separately installed runtime) | None; midir uses WinMM |
| Android | AMidi with UMP on Android 13 and later | None; the runner and editors are not built for Android |

## Decision

- **Protocol by note model.** Products whose note model is `Expressive` or
  `Midi2` get MIDI 2.0 protocol UMP input where the platform has a backend;
  `Midi1` products always get MIDI 1, as the plug-in exports negotiate. The
  packets go through the same `NoteProcessor` conversion as in the exports, so
  an `Expressive` product receives notes with IDs and f64 expressions from
  either protocol. When a UMP connection fails for an input, that input falls
  back to MIDI 1. The popup's status names the protocol in use.
- **Backends.**
  - macOS: `ravet_core_midi::CoreUmpInput` with protocol 2.0, addressed by the
    unique ID midir lists (printed unsigned by midir, signed in CoreMIDI).
    CoreMIDI translates MIDI 1 sources, SysEx included.
  - Linux: a new `ravet_midi_device::AlsaUmpInput` declares a MIDI 2.0 UMP
    sequencer client and subscribes to the selected port (`client:port`); the
    kernel translates legacy clients. alsa-lib's UMP functions are looked up in
    `libasound.so.2` at run time (`libloading`), so programs still start on
    older systems and use MIDI 1 there. A reader thread polls with a 20 ms
    timeout. This is `ravet-midi-device`'s only `unsafe` code; the crate's lint
    moves from `forbid` to `deny` with the module allowed, as `ravet-core-midi`
    does.
  - Windows: not implemented. Windows MIDI Services is a WinRT API whose
    metadata ships in its SDK package rather than in the `windows` crate, and
    its runtime is installed separately; using it needs generated bindings, a
    runtime check and a Windows machine with the service to test on (Wine has
    none). WinMM MIDI 1 input stays. (Windows MIDI Services was added later
    by [decision 0315](0315-windows-midi-services.md).)
  - Android: not implemented. The runner, `ravet-device` and the editors are
    not built for Android, and no NDK is installed on the build machines.
- **Timing.** UMP queues record each packet's arrival on the monotonic clock
  (`UmpReceiver::pop_received`), so UMP and MIDI 1 input share `MidiBlockClock`
  placement, one block late. Backend timestamps (CoreMIDI host ticks, ALSA
  event times) are not used.
- **Routing UMP.** Utility messages are ignored. System, MIDI 1 channel voice
  and MIDI 2.0 channel voice packets go to the note model. SysEx7 on group 0
  goes to products that declare SysEx. SysEx8, mixed data, flex data and
  stream messages are dropped and counted.
- **SysEx in.** For products declaring `with_sysex`, a whole MIDI 1 SysEx
  message (up to 1,024 bytes, the `ravet-midi-device` packet limit) becomes
  SysEx7 packets at its arrival offset, all or nothing within the block's
  event limit. UMP SysEx7 packets keep their own arrival offsets, so one
  message may span blocks. Other products drop SysEx, as before.
- **SysEx out.** The engine reassembles the product's SysEx7 output in fixed
  storage and queues whole messages for the MIDI output sender thread, which
  sends MIDI 1 bytes. Messages longer than 1,024 bytes and malformed sequences
  are dropped and counted. MIDI outputs stay MIDI 1 on every platform.
- **Precision.** The engine is generic over a kernel (`StandaloneKernel`),
  chosen from the product's declared precision as `export_plugin!` does:
  `F64` products process in f64 and `F32` and `Both` in f32, because the
  device buffers are f32 (as for AUv2, AAX and LV2). Samples are converted in
  the copies the engine already makes between device buffers and its scratch
  buffers: f32 widens exactly, f64 narrows with Rust `as` semantics. Nothing
  allocates and nothing locks in the callback. `run_standalone!(P)` (or
  `run_kernel::<P, kernel_of!(P)>`) selects the kernel; `run::<P>` keeps
  processing in f32, so existing callers are unchanged.

## Alternatives rejected

- **UMP for `Midi1` products.** The converter passes events unchanged for
  `Midi1`, so a product would see MIDI 2.0 packets it does not expect.
- **MIDI 1 for `Expressive` products, as the AUv2 export negotiates.** The
  converter already decodes MIDI 2.0 (including MPE on member channels) into
  expressions, and UMP keeps 16-bit velocity and 32-bit controller values.
- **Linking alsa-lib's UMP symbols directly.** Binaries would fail to load
  against alsa-lib older than 1.2.10 instead of falling back to MIDI 1.
- **Changing `run::<P>` to follow the declared precision.** Without a stable
  way to name the precision kernel inside a generic function, that would have
  broken every caller; the macro does it for concrete products.

## Consequences

- Linux UMP input needs kernel 6.5 or later with `CONFIG_SND_SEQ_UMP` and
  alsa-lib 1.2.10 or later; it has been compile-checked but not yet run.
- Windows and Android have no MIDI 2.0 input; Windows keeps WinMM MIDI 1.
- MIDI 1 SysEx input is limited to 1,024-byte messages; longer messages split
  by a backend are rejected as invalid packets.
- `Precision::F64` products work with the runner only through
  `run_standalone!`, `run_kernel` or `check_hidden_kernel`.
- No hardware MIDI 1 or MIDI 2.0 device has exercised any of it.
- Update, 13 December 2026: [decision 0316](0316-android-standalone-runner.md)
  adds the runner on Android, with AMidi input from byte-stream and (Android
  13 and later) UMP devices.
