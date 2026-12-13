# 0315: Windows MIDI Services for MIDI devices and the standalone runner

**Date:** 13 December 2026  
**Status:** Prototype in `ravet-midi-device` (`windows_midi`, `ump_bytes`) and
`ravet-plugin` (standalone runner). Evidence: unit tests on macOS and Linux,
Windows cross-builds, and runs in a Windows 11 24H2 VM; no Windows 11 25H2
machine and no MIDI hardware. See
[work status](../WORK_STATUS.md#windows-midi-services).

## Context

[Decision 0309](0309-standalone-midi2-sysex-precision.md) gave the standalone
runner UMP input through CoreMIDI and the ALSA sequencer, and left Windows on
WinMM (through midir) because Windows MIDI Services needs generated WinRT
bindings, a run-time check and a machine with the service.

Microsoft's API changed while that was open. The out-of-box App SDK
(`Microsoft.Windows.Devices.Midi2`, last release candidate RC4 in April 2026)
needed a separately installed runtime and a bootstrapper; its runtime
installers were withdrawn from the microsoft/MIDI releases on 1 October 2026.
The API now ships as `Windows.Devices.Midi2`, an ordinary WinRT API whose
metadata is locked since in-box Preview 11 and which will be part of Windows.
In-box Preview 15 (4 December 2026, NuGet `0.99.107-preview.15`) is the API
that ships. The service and its USB, loopback and diagnostic transports are
already in Windows 11 25H2; the API itself is not yet in System32 on released
builds. Until it is, it resolves only from a copy beside the executable (the
package's `Windows.Devices.Midi2.dll` and `.pri`, under Microsoft's preview
terms), or not at all.

Microsoft's `detect-midi-services` sample asks three questions, in order:
is this Windows 11 25H2 (build 26200) or later (24H2 has an older service that
will not get the API, so do not use a copy there either); does
`Windows.Devices.Midi2.MidiApi` resolve; and does
`MidiApi.EnsureServiceAvailable()` (which also starts the service) say it is
usable. A "no" means the old MIDI APIs.

## Decision

- **Bindings.** `ravet-midi-device` binds `Windows.Devices.Midi2` from the
  `.winmd` in Microsoft's NuGet package attached to the microsoft/MIDI GitHub
  release `inbox-preview-15`, pinned by SHA-256 (package and metadata).
  `scripts/generate-winmidi-bindings.py` downloads and checks it and runs
  `tools/winmidi-bindings`, which pins windows-bindgen 0.65.0 (the release
  that generates for windows-core 0.62.2, which cpal and midir already use) in
  its own lock file, outside the workspace. Only the types RAVET uses are
  generated (`src/windows_midi/bindings.rs`, checked in; `--check` compares).
  windows-bindgen 0.65 (and 0.66) emits wrappers for the API's
  `NoException` static methods that do not compile; the tool removes those
  wrappers, lists them in the file header, and the backend calls the five
  statics it needs through their generated vtables, checking each HRESULT.
  No package DLL is used or shipped.
- **Run-time loading.** Nothing links to the API. windows-core activates
  classes with `RoGetActivationFactory` and, when a class is not registered,
  `DllGetActivationFactory` from `Windows.Devices.Midi2.dll` searched with
  `LOAD_LIBRARY_SEARCH_DEFAULT_DIRS` (the executable's folder, System32; not
  the current directory). A missing API is an activation error, not a load
  failure, so binaries start everywhere.
- **Choice.** `windows_midi::choose_backend` asks Microsoft's three questions
  and keeps WinMM on any "no"; the API is not touched before Windows 25H2.
  `RAVET_WINDOWS_MIDI=winmm` forces WinMM (for devices on MIDI 1 drivers,
  which Hybrid Legacy API mode keeps out of Windows MIDI Services);
  `services` skips only the version check. The choice is made once per
  process (`windows_midi::backend`).
- **Ports.** With Windows MIDI Services chosen, `input_ports` and
  `output_ports` list its standard endpoints (native UMP and MIDI 1 byte
  devices; diagnostic loopbacks only through `endpoints(true)`), with port IDs
  `midisrv:` plus the endpoint device ID. WinMM ports are not listed beside
  them, because the service serves the same devices to WinMM. Group terminal
  blocks decide whether an endpoint is an input, an output or both; endpoints
  without blocks are both.
- **MIDI 1 consumers.** `open_input` on a `midisrv:` ID reads every group as
  MIDI 1 bytes (`UmpToMidi1`): MIDI 1 channel voice and system messages
  unchanged, SysEx7 reassembled per group into whole messages up to 1,024
  bytes, MIDI 2.0 channel voice by the UMP specification's default
  translation (as the plug-in exports' MIDI 1 output does); per-note and
  relative messages, and other types, are dropped. `open_output`
  sends each MIDI 1 message as MIDI 1.0 protocol UMP (`midi1_to_ump`: types 1
  and 2, SysEx as SysEx7) on the first group that receives from the host,
  whole packets per call within the endpoint's words per transmission.
- **UMP input.** `WindowsUmpInput` connects an endpoint as UMP, as
  `AlsaUmpInput` does on Linux. Packets keep the endpoint's protocol: the
  service does not translate for UMP clients, so MIDI 1 devices send MIDI 1.0
  channel voice (labelled `UmpProtocol::Midi1`) and MIDI 2.0 devices MIDI 2.0
  messages. Arrival times are taken on the monotonic clock in the service's
  callback; service timestamps are not used.
- **Runner.** `open_ump_input` uses `WindowsUmpInput` for `midisrv:` IDs, so
  `Expressive` and `Midi2` products get UMP input on Windows MIDI Services;
  the runner's routing already takes MIDI 1 and MIDI 2.0 channel voice. WinMM
  IDs, and UMP connections that fail, fall back to MIDI 1. `Midi1` products
  read `midisrv:` inputs through the MIDI 1 path above. The runner's outputs
  carry MIDI 1 messages everywhere, so on Windows MIDI Services they leave as
  MIDI 1.0 protocol UMP; no MIDI 2.0 protocol output is added.
- **Threads and `unsafe`.** Each connection has its own `MidiSession`.
  Messages arrive on service threads and reach their queue through a mutex
  that only closing contends; audio threads read the existing lock-free
  receivers. `unsafe` is confined to `src/windows_midi/services.rs` (vtable
  calls, adopting returned interface pointers, `RtlGetVersion`) and the
  generated bindings, with the crate's `unsafe_code = "deny"` allowed for
  those modules, as for the ALSA module.

## Alternatives rejected

- **The RC4 SDK (`Microsoft.Windows.Devices.Midi2`).** Its runtime installers
  are withdrawn and its namespace and ABI are superseded by the in-box API;
  binding it would target an API no machine will have.
- **windows-bindgen 0.10x.** Its output needs windows-core 0.101, a second
  copy beside the 0.62 that cpal and midir use. 0.66 has the same static
  method defect as 0.65.
- **Hand-written vtables for everything.** More `unsafe`, and nothing would
  tie the layouts to Microsoft's metadata.
- **Using the API on Windows 11 24H2 when a copy loads.** Microsoft says not
  to: that service will not receive the fixes the API expects.
- **Listing WinMM and Windows MIDI Services ports together.** Every device
  would appear twice, under two IDs.
- **Shipping `Windows.Devices.Midi2.dll` with RAVET.** Its preview terms put
  update duties on the distributor; whether a product ships it is that
  product's decision, and the run-time lookup already finds it beside the
  executable.

## Consequences

- On released Windows 11 25H2 without the API (until Windows includes it),
  and on 24H2 and Windows 10, RAVET uses WinMM as before.
- Port IDs differ between the two backends, so saved port selections do not
  carry over when a machine moves from WinMM to Windows MIDI Services.
- A multi-port MIDI 1 interface is one endpoint: input merges its ports and
  output goes to one group. UMP SysEx7 reaches products on group 0 only
  (decision 0309).
- Native MIDI 2.0 endpoints receive MIDI 1.0 protocol messages from the
  runner; whether a device in MIDI 2.0 protocol accepts them is untested.
- Diagnostic loopbacks are not in the port lists.
- The runner's status says "MIDI 2.0 input" for every UMP connection,
  including a MIDI 1 device's endpoint read as UMP.
- With `debug_assertions`, a generated `NoException` instance method that
  fails anyway would panic on a service thread (a windows-bindgen
  `debug_assert!`); release builds return the zero value.
