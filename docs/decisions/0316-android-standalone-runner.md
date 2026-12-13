# 0316: The standalone runner on Android

**Date:** 13 December 2026  
**Status:** Prototype in `ravet-plugin` (`android` feature,
`standalone::android`, `export_android!`), `ravet-midi-device` (`AMidiInput`,
`MidiByteFramer`, `UmpByteAssembler`), `templates/android` and
`scripts/build-android.py`/`scripts/fetch-android-toolchain.py`. Evidence:
host unit tests on macOS arm64, Android cross-builds, and one run on an
Android 16 x86_64 emulator with virtual MIDI devices (see
[work status](../WORK_STATUS.md#android-standalone)). No physical Android
device has run it.

## Context

The [0.2.0 plan](../releases/0.2.0.md) asks for UMP input in the standalone
runner on Android 13 or later, with MIDI 1 fallback.
[Decision 0309](0309-standalone-midi2-sysex-precision.md) left Android out: the
generic runner ([decision 0303](0303-standalone-runner.md)) is built on
`ravet-webview`'s desktop windows, and no NDK was installed.

RAVET already had an Android native-adapter fixture
([decision 0153](0153-auv3-mobile-native-adapters.md), `examples/gain-mobile`):
a C++ AAudio application for the native C table's Gain session, with its own
device lists, MIDI byte parsing at frame zero, no SysEx and no UMP, packaged by
`scripts/build-mobile.py` from an externally installed SDK and never run. It
serves products exported through the native C ABI. The generic runner serves
`PluginExport` products and shares its engine (note models, policies,
precision, live MIDI inputs) with the desktop runner, so this decision builds
the Android runner on that engine rather than on the C++ fixture.

What Android offers:

| Need | Android facility | Notes |
| --- | --- | --- |
| Audio output | AAudio (API 26) | cpal 0.18.2's AAudio host opens the default output without JNI, but reads a system property through JNI (`ndk-context`) after opening a stream; it requests low-latency mode only with its `realtime` feature |
| MIDI device list and opening | Java `MidiManager` only | `openDevice` is asynchronous; hot-plug through `DeviceCallback` |
| MIDI data | NDK AMidi (API 29) | `AMidiDevice_fromJava` on a Java `MidiDevice`; `AMidiOutputPort_receive` is non-blocking and returns one "message" per call: whatever the sender passed to one `send`, which for byte streams may be several MIDI messages, part of one, or running-status data |
| MIDI 2.0 | UMP transport (API 33) | `getDevicesForTransport(TRANSPORT_UNIVERSAL_MIDI_PACKETS)`; a device's default protocol is fixed by the device (`MidiDeviceInfo.getDefaultProtocol`), and Android does not translate between byte streams and UMP. Words arrive big-endian (the USB service swaps USB's little-endian words per word); data is whole packets, a multiple of 4 bytes |
| Virtual devices | `MidiDeviceService` (byte stream), `MidiUmpDeviceService` (API 35) | Used for tests only |
| Editor | Android `WebView` | Needs a Java subclass for request interception and a `@JavascriptInterface` object |

## Decision

- **A native library and a small Java shell, no Gradle.** The product crate
  calls `ravet_plugin::export_android!(Product)` beside `export_plugin!`; for
  Android targets it exports the shell's native methods
  (`Java_ravet_standalone_RavetNative_*`), and elsewhere it expands to nothing.
  The shell (`templates/android`, package `ravet.standalone`) is one activity
  plus the native declarations. `scripts/build-android.py` builds the library
  with Cargo and the NDK's clang, compiles the shell with javac, converts it
  with d8, links the manifest with aapt2, aligns and signs. There is no
  NativeActivity: the editor needs Java subclasses anyway.
- **The desktop engine, unchanged.** `AndroidRunner` creates the same
  `Engine` (processor wrapper, note model, kernel per declared precision,
  live MIDI input queues) and renders it through ravet-device's
  `PreparedOutput` in a cpal AAudio output callback, at the rate the shell reads
  from `AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE` and the default (burst) callback
  size, stereo. The runner builds the cpal stream itself instead of calling
  `ravet_device::open_output`: that function verifies the rate against cpal's
  default configuration, which on AAudio is a fixed guess rather than the
  device's rate. A panic silences the stream for good, as on the desktop.
  cpal reads the `aaudio.mixer_bursts` system property through JNI after
  opening a stream and panics without an `ndk-context`, so `create` registers
  the Java VM and the application context once per process (the emulator run
  found this). Panics are also written to logcat, since Android discards
  stderr.
- **Device discovery in Java, data in Rust through AMidi.** The shell lists
  byte-stream devices (and on API 33 and later UMP devices), opens every
  device with output ports, and passes each port with the device's default
  protocol to `addMidi`. `ravet_midi_device::AMidiInput` connects the Java
  device, opens the port and reads it on a thread that polls every
  millisecond when idle (AMidi has no blocking read):
  - byte-stream data goes through `MidiByteFramer` (running status,
    interleaved real-time bytes, SysEx across reads up to 1,024 bytes) into the
    runner's MIDI 1 queues;
  - UMP data goes through `UmpByteAssembler` (big-endian words, packet length
    by message type) into its UMP queues.
  The receivers join the running engine through the live-input queues of
  the desktop runner, without stopping audio. Packets carry their arrival time,
  placed one block late by `MidiBlockClock` as elsewhere; AMidi timestamps are
  not used. The AMidi device is released on the shell's main thread, before
  the Java device closes, because AMidi releases its Java reference there.
- **UMP or MIDI 1 is the device's choice.** Unlike CoreMIDI and ALSA, Android
  cannot open a MIDI 1.0 device as UMP or the reverse. A byte-stream device
  gives MIDI 1 input for every product: that is the fallback, through the
  note model as on the desktop. A UMP device gives UMP for every product:
  `Expressive` and `Midi2` products get its MIDI 2.0 channel voice through the
  note model; `Midi1` products get its MIDI 1.0 channel voice and system
  packets as MIDI 1 and lose MIDI 2.0 channel voice packets (dropped and
  counted; `route_ump`, as in [decision 0309](0309-standalone-midi2-sysex-precision.md)).
- **The editor in a WebView, on the asset origin.** The shell loads
  `https://editor.ravet.invalid/index.html` and answers every request itself:
  the page (the product's editor or the generated parameter page, with the
  editor client) and the product's assets from memory, 404 for anything else,
  no navigation. A shim before the editor client maps
  `window.webkit.messageHandlers.ravet.postMessage` to the bridge object, so
  the client script is unchanged. The editor-protocol side
  (`editor_bridge::Bridge`) is shared with the desktop web views. The shell
  polls for messages to the page every 16 ms and delivers them with
  `window.ravetUpdate`.
- **One thread owns the runner.** The shell calls every native method on its
  main thread (JavaScript-interface calls and WebView asset requests are
  posted there), and the runner lives in that thread's local storage, so the
  runner needs no lock and no `Send` bound. A call on another thread finds no
  runner and does nothing; panics are caught at the JNI boundary.
- **Lifecycle.** Audio starts in `onStart` and stops in `onStop` (MIDI inputs
  close with it); state is saved on `onStop` and on destroy, in the
  application's files directory. Configuration changes do not recreate the
  activity.
- **No settings popup.** Android routes audio to the current output itself,
  and every MIDI device is connected; the shell shows a status line instead.
  The AGENTS.md rule for standalone UI projects concerns `ravet-webview`
  windows, which do not exist on Android.
- **Pinned toolchain.** `scripts/fetch-android-toolchain.py` installs NDK r29
  (29.0.14206865), build-tools 36.0.0, platform android-36 and Temurin JDK
  17.0.13+11 from Google's SDK repository and Adoptium, verified against
  SHA-256 pins, into the RAVET SDK directory. It uses the same NDK, build-tools and platform
  versions as `scripts/build-mobile.py`, so one install serves both. The
  library targets API 29 (Android 10, the first with AMidi).
- **Test devices in the APK, opt-in.** `--test-midi` adds a virtual
  byte-stream device, a virtual UMP device (API 35) and a broadcast receiver
  that sends hexadecimal bytes through them, so an emulator run can exercise
  the whole MIDI path. Builds without the flag leave them out.

## Alternatives rejected

- **Reusing the C++ fixture of decision 0153.** It drives the native C table,
  not `PluginExport` products, and would duplicate the engine's MIDI, note
  model and precision handling in C++.
- **midir's Android backend for MIDI 1.** It lists byte-stream devices only
  and hands each AMidi read to the callback as one message, so several
  messages or running status in one read would be rejected.
- **Oboe.** A C++ dependency for what cpal's AAudio host already does.
- **Device discovery through JNI from Rust.** `openDevice` is asynchronous and
  needs a Java listener; doing it in the shell keeps the native side to plain
  calls.
- **`WebViewAssetLoader` and `WebMessageCompat`.** They are AndroidX, which
  needs Gradle or bundled AARs.

## Consequences

- No audio input, no MIDI output, no device or port selection, no auxiliary
  buses, no background audio (audio stops when the activity is not visible).
- AAudio's default performance mode: cpal asks for low-latency mode only with
  its `realtime` feature, which RAVET does not enable.
- MIDI input timing jitters by up to the 1 ms poll on top of the one-block
  placement; AMidi timestamps would remove the poll jitter.
- MIDI 1 SysEx input up to 1,024 bytes; UMP SysEx7 group 0 only.
- A `Midi1` product with a UMP MIDI 2.0 device receives no notes from it.
- The UMP byte order follows the AOSP USB service; it has been exercised only
  with a virtual UMP device, whose bytes the framework passes unchanged.
- An emulator is not a device: audio callbacks on the emulator say nothing
  about latency or deadlines on phones.
