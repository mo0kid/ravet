# Android standalone runner

The generic [standalone runner](plugin-export.md#standalone-runner) also runs
a product on Android ([decision 0316](decisions/0316-android-standalone-runner.md)).
It is a **prototype**: it has run on an emulator, not on a phone or tablet, and
nothing here claims a device, latency or deadline. See
[work status](WORK_STATUS.md#android-standalone) for what was run.

An Android application is a Java process. The product's crate builds a native
library with `ravet-plugin`'s `android` feature, and a small Java shell
(`templates/android`) loads it, shows the editor in a `WebView` and connects
MIDI devices. `scripts/build-android.py` packages both into an APK without
Gradle.

This runner is for products exported with `export_plugin!` (`PluginExport`).
The separate C++ fixture in `examples/gain-mobile` ([AUv3 and mobile](mobile.md))
serves products exported through the native C table.

## What it does

| Area | Behaviour |
| --- | --- |
| Audio | The default output through cpal's AAudio host: stereo f32, at the device's native rate (`AudioManager.PROPERTY_OUTPUT_SAMPLE_RATE`), AAudio's default callback size and performance mode (cpal asks for low-latency mode only with its `realtime` feature, which RAVET does not enable). Callbacks are split into blocks of at most 4,096 frames. The engine is the desktop runner's: the product's processor with the exports' policies, note model and denormal guard, at the declared precision. |
| MIDI input | Every output port of every MIDI device the system lists, connected while the app is visible and as devices appear. Byte-stream devices give MIDI 1.0; on Android 13 (API 33) and later, UMP devices give Universal MIDI Packets. Data is read with the NDK AMidi API on a native thread. |
| Note models | MIDI 1.0 input and UMP go through the product's note model conversion, as on the desktop: `Expressive` and `Midi2` products get notes with IDs and expressions from MIDI 2.0 devices, and MPE from MIDI 1.0 devices. `Midi1` products get MIDI 1.0 messages; MIDI 2.0 channel voice packets from a UMP device are dropped. |
| SysEx | For products declaring `with_sysex`: MIDI 1.0 SysEx up to 1,024 bytes (collected across reads) and UMP SysEx7 on group 0. |
| Editor | The product's editor page (or the generated parameter page) in a `WebView`, served from `https://editor.ravet.invalid/` with the product's assets from memory; nothing else loads. The editor client works unchanged. |
| State | Loaded at start, saved when the app stops and when it is destroyed, in the app's private files directory (`state.ravet`). |
| Lifecycle | Audio and MIDI run while the activity is visible (`onStart` to `onStop`). Rotation and other configuration changes do not restart it. |
| Status | A status line above the editor (and in `logcat` under the `RAVET` tag every 2 s): rate, MIDI inputs, callback counts, peak level and MIDI reads. |

Android decides each device's transport: it does not translate a MIDI 1.0
device into UMP or the reverse, so "MIDI 1 fallback" means byte-stream devices
give MIDI 1.0 input to every product. UMP words arrive in big-endian byte
order.

## Make a product buildable for Android

In the product's `Cargo.toml`, enable the `android` feature for Android
targets only, and keep the library a `cdylib`:

```toml
[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
ravet-plugin = { version = "...", features = ["clap", "native"] }

[target.'cfg(target_os = "android")'.dependencies]
ravet-plugin = { version = "...", features = ["clap", "native", "android"] }
```

In its library, export the shell's native methods beside the plug-in entry
points:

```rust,ignore
ravet_plugin::export_plugin!(MyPlugin);
ravet_plugin::export_android!(MyPlugin);
```

`export_android!` expands to nothing except on Android, and to nothing
anywhere without the `android` feature. Do not enable `standalone` or `editor`
for Android: they need a desktop web view.

## Install the toolchain

```sh
python3 scripts/fetch-android-toolchain.py
```

This installs, verified against SHA-256 pins, into
`~/Library/Application Support/ravet/sdks/android` on macOS or
`~/.local/share/ravet/sdks/android` on Linux (or the directory given, or
`RAVET_ANDROID_HOME`):

| Component | Version |
| --- | --- |
| NDK | r29 (29.0.14206865) |
| SDK build-tools | 36.0.0 |
| SDK platform | android-36 (revision 2) |
| JDK | Eclipse Temurin 17.0.13+11 (`--no-jdk` uses a JDK 17+ already installed) |

It does not install an emulator or system images. The same NDK, build-tools
and platform can be passed to `scripts/build-mobile.py`. Add the Rust targets
you build for:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
```

## Build an APK

```sh
python3 scripts/build-android.py -p ravet-mpe-synth-plugin \
  --application-id ravet.examples.mpesynth --label "RAVET MPE Synth" \
  --abi arm64-v8a --release
```

The APK is written to `<target>/android/<package>/<package>-release.apk`.
Options:

- `--abi` (repeatable): `arm64-v8a` (default, phones and tablets), `x86_64`
  (emulators on x86 machines), `armeabi-v7a`.
- `--release`: optimized and stripped library. Without it, a debug build.
- `--keystore` with `RAVET_ANDROID_KEYSTORE_PASSWORD` and `--key-alias`: sign
  with your key. Without them, a debug key is generated in the output
  directory; such an APK installs on test devices but is not for distribution.
- `--version-code`: the Android version code (the version name is the Cargo
  package version).
- `--test-midi`: adds virtual MIDI devices for testing (below). Never ship
  such a build.

The app needs Android 10 (API 29) or later, the first version with AMidi.
UMP input needs Android 13 (API 33) or later.

Install and start it with `adb` from the SDK platform tools (not installed by
the fetcher):

```sh
adb install -r ravet-mpe-synth-plugin-release.apk
adb shell am start -n ravet.examples.mpesynth/ravet.standalone.RavetActivity
adb logcat -s RAVET
```

## Test MIDI without hardware

A `--test-midi` build adds two virtual devices that the app opens like any
other: "Test MIDI source" (a byte stream) and, on Android 15 (API 35) and
later, "Test UMP source". A broadcast sends hexadecimal bytes through them:

```sh
# A MIDI 1.0 note-on through the byte-stream device.
adb shell am broadcast -n ravet.examples.mpesynth/ravet.standalone.TestMidiInjector \
  --es bytes "90 3c 64"
# A MIDI 2.0 note-on through the UMP device (big-endian words).
adb shell am broadcast -n ravet.examples.mpesynth/ravet.standalone.TestMidiInjector \
  --es bytes "40 90 3c 00 80 00 00 00" --ez ump true
```

The status line then counts MIDI reads, and audible callbacks for an
instrument. The virtual UMP device passes bytes unchanged, so it does not test
the byte order of a USB MIDI 2.0 device.

## Limits

- Prototype; emulator evidence only. No phone, tablet, USB or Bluetooth MIDI
  device has been used.
- No audio input, MIDI output, auxiliary buses, background audio, or device
  and port selection (Android's current output; every MIDI device). No
  settings popup.
- MIDI input is placed one block late by arrival time, plus up to 1 ms of
  polling jitter; AMidi timestamps are not used.
- A `Midi1` product receives nothing from a UMP device that sends only MIDI
  2.0 channel voice messages.
- The shell is plain Java without AndroidX; the build uses no Gradle.
