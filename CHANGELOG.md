# Changelog

User-facing changes since the [0.0.1 source preview](docs/releases/0.0.1.md),
grouped in the style of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
See the [0.2.0 release notes](docs/releases/0.2.0-notes.md) and the
[0.2.0 plan with its known limits](docs/releases/0.2.0.md); earlier:
[0.1.0 release notes](docs/releases/0.1.0-notes.md).

## Unreleased

### Distribution

- RAVET is on crates.io. The umbrella `ravet` crate and the 24 `ravet-*`
  component crates are published at 0.2.0: the `v0.2.0` tag plus
  packaging-only changes. Depend on `ravet = { version = "0.2", features =
  [...] }`; the Git tag still works. Building VST3, AU, AAX and LV2 bundles
  still needs a repository checkout. See
  [decision 0317](docs/decisions/0317-crates-io-publishing.md).
- `ravet-surface` declares `links = "ravet_surface"` and reports its `native/`
  and `web/` directories to dependents. `ravet-webview` now depends on
  `ravet-surface` and finds the shared web view sources through that
  metadata instead of sibling paths. Dev-dependencies between RAVET crates
  are path-only, so packaging drops them.

## 0.2.0 — 2026-12-14

### Breaking

- `RavetPlugin.h`: `RavetPluginProductV1.reserved` is now `precision`
  (`RavetPluginPrecisionV1`; zero still means f32), and `RavetPluginEntryV1`
  gains `prepare_precision` and `process64` after `editor_idle`, so its
  `byte_size` grows. Adapters should accept tables of at least
  `RAVET_PLUGIN_ENTRY_V1_BASE_SIZE`, and read the new functions only when
  `byte_size` covers them.
- `ravet_plugin::clap::ClapPlugin` takes a second, defaulted kernel parameter.
  `ClapPlugin<P>` still names the f32 export; f64 products hosted in process
  name `ClapPlugin<P, Kernel<{ precision_code(&P::PRODUCT) }>>`.
- `ravet_native::NativeProcessorConfigV1::buses` holds 65 entries, and Rust
  has no `Default` for arrays that long: replace `buses: Default::default()`
  with `..Default::default()` or
  `[NativeBusLayoutV1::default(); NATIVE_PROCESSOR_MAXIMUM_BUSES]`. C and C++
  callers keep working (see the record versions below).
- `ravet_plugin::Editor` gains `minimum_size` and `keep_aspect_ratio` fields.
  Literals naming only `html`, `width`, `height` and `resizable` no longer
  compile: use `Editor::new(html, width, height)` with `.resizable()`, or end
  the literal with `..Editor::new(html, width, height)`.

### Added

- Parameters can name their values (`Parameter::with_value_names`, for
  parameters with integer steps) or show another scale
  (`Parameter::with_display_range`, for example a 0–1 knob shown as 0–10).
  Every format shows and parses the names or display values, and lists named
  parameters as such: CLAP `IS_ENUM`, VST3 `kIsList`, AU indexed value
  strings, AAX discrete steps and LV2 enumeration scale points (also for two
  values). The native table carries the names in `RavetPluginValueNamesV1`
  (`RavetPluginEntryV1::value_names`). See
  [plug-in export](docs/plugin-export.md#value-names-and-display-ranges) and
  [decision 0313](docs/decisions/0313-value-labels-and-editor-size.md).
- Resizable editors can declare a minimum size (`Editor::with_minimum_size`)
  and keep their aspect ratio (`Editor::keeping_aspect_ratio`). CLAP, VST3,
  AUv2, AUv3, LV2 and the standalone window fit host sizes to them, and AAX
  reports the minimum; the standalone window of a resizable editor is now
  limited to four times its size. The native table carries the limits in
  `RavetPluginEditorSizeV1` (`RavetPluginEntryV1::editor_size`), and
  `RavetPlugin.h` adds `ravet_plugin_editor_constrain` for adapters. See
  [Editors](docs/plugin-export.md#editors).

- Windows MIDI Services on Windows: `ravet-midi-device` lists and opens
  Windows MIDI Services (`Windows.Devices.Midi2`) endpoints on Windows 11 25H2
  or later when the API and service are present, and WinMM otherwise
  (`windows_midi::backend`; `RAVET_WINDOWS_MIDI=winmm|services` overrides).
  Endpoint port IDs start with `midisrv:`. MIDI 1 input and output on them are
  translated to and from UMP (`UmpToMidi1`, `midi1_to_ump`), and
  `WindowsUmpInput` connects them as UMP, which the standalone runner uses for
  `Expressive` and `Midi2` products. The API is found at run time, so
  binaries still start without it. Bindings are generated from Microsoft's
  pinned metadata (`scripts/generate-winmidi-bindings.py`). Prototype: runs in
  a Windows 11 24H2 VM only. See [MIDI](docs/midi.md#windows-midi-services-windows)
  and [decision 0315](docs/decisions/0315-windows-midi-services.md).
- Processors can set parameters themselves, and every export reports the
  change to the host. Mark a parameter `Parameter::processor_editable()` (or
  use a read-only one) and call `ravet_plugin::set_parameter` from `process`:
  the value goes to the parameter cache, so state and the editor follow, and
  hosts receive it as a complete edit gesture (a value for read-only
  parameters) — CLAP output events, VST3 output parameter changes and
  controller edits, AUv2 listener gestures, AUv3 tree automation events, AAX
  `SetParameterNormalizedValue`, and an LV2 control output `<symbol>_out`.
  The native table adds `take_parameter_changes` (a compatible tail field,
  read with `ravet_plugin_take_parameter_changes`) and
  `RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE`. See
  [plug-in export](docs/plugin-export.md#parameters-the-processor-changes) and
  [decision 0312](docs/decisions/0312-processor-parameter-output.md).
- REAPER host evidence tools: `session.py` (save, then reopen in a new REAPER
  process), `presets.py` (list and load factory presets through REAPER's
  preset API), and `fixture.py` with the RAVET Host Fixture test product
  (sidechain input, stem output, SysEx-set extra state, precision marker);
  see [host validation](docs/host-validation.md).
- The MPE synth's standalone `--check-ump` and `--check-live-midi` run on
  Linux with an ALSA sequencer virtual source.
- `ravet-webview` has a `file-dialog-probe` example, and
  `tools/file-dialog/drive-gtk.py` answers its GTK dialogs through AT-SPI.
- The standalone runner on Android (`ravet-plugin` feature `android`,
  `export_android!`): a product's processor on AAudio output, MIDI input
  through the NDK AMidi API from byte-stream devices (MIDI 1.0, the fallback)
  and on Android 13 and later from UMP devices, and the product's editor in an
  Android `WebView`, with a small Java shell in `templates/android`.
  `scripts/build-android.py` builds an APK without Gradle, and
  `scripts/fetch-android-toolchain.py` installs a pinned NDK r29, build-tools
  36.0.0, platform android-36 and JDK 17. `ravet-midi-device` gains
  `MidiByteFramer`, `UmpByteAssembler` and (Android) `AMidiInput`.
  `examples/mpe-synth-plugin` exports the Android library. Prototype: host
  tests and an emulator run only ([decision 0316](docs/decisions/0316-android-standalone-runner.md)).
- Products replacing an earlier version built with another framework keep
  its AAX type IDs (`IdentityOverrides::aax_types`) and name where it saved
  state: `legacy_au_state_key`, `legacy_aax_state_chunk` and
  `legacy_lv2_state_key`. The AUv2, AAX and LV2 adapters pass state found
  there to the product's `import_state` when RAVET's own key is absent; state
  is still saved under RAVET's key. The native table carries the keys in
  `RavetPluginLegacyStateV1` (`RavetPluginEntryV1::legacy_state`). See
  [plug-in export](docs/plugin-export.md#saved-state) and
  [decision 0311](docs/decisions/0311-legacy-state-keys.md).
- The standalone runner applies MIDI input and output changes from the
  settings popup while audio runs, instead of requiring Stop. The popup keeps
  its MIDI lists enabled while running when the consumer reports
  `live_midi`, and sends a `midi` action. See
  [plug-in export](docs/plugin-export.md#standalone-runner).
- Native file dialogs in Rust: `ravet_webview::FileDialog` opens open,
  multiple-open, save and folder dialogs with extension filters, a suggested
  save name and an initial folder, unparented or with
  `StandaloneWindow::show_file_dialog` and `WebView::show_file_dialog`. The
  completion runs once, later, on the UI thread. Editor pages can ask for one
  with a `ravet-file-dialog` message (`FileDialogPageRequest`,
  `FileDialogResult::page_reply`). C++ gains `ravet::surface::showFileDialog`
  and C the `ravet_file_dialog_show` ABI; `openFile` is unchanged for callers.
  Windows now uses the common item dialogs. Prototype: macOS fixtures and a
  Windows probe under Wine only ([decision 0306](docs/decisions/0306-file-dialogs.md)).
- Factory presets: `Product::with_presets` declares named presets (parameter
  values by key, or a complete state envelope; optional category and tags),
  loaded like saved state. CLAP exports a preset-discovery factory and
  `clap.preset-load`; VST3 a program list with a program-change parameter;
  AUv2 `FactoryPresets`/`PresentPreset`; LV2 a generated `presets.ttl`. AAX
  is not covered. `export_plugin!` now exports `ravet_plugin::clap::ClapEntry`
  (in-process hosts load `ClapEntry<MyPlugin>`; `SinglePluginEntry<ClapPlugin<_>>`
  still works but has no preset factory). `RavetPluginEntryV1` gains a
  `presets` tail field (`ravet_plugin_presets(entry)`). The Delay example
  ships three presets. See
  [plug-in export](docs/plugin-export.md#factory-presets) and
  [decision 0307](docs/decisions/0307-factory-presets.md).
- AUv3 export on the generic layer: `scripts/bundle-auv3.py` builds any
  `ravet_plugin_v1` product as a sandboxed macOS app extension inside a minimal
  container app (`adapters/auv3`), with auxiliary buses, parameter automation
  and ramps, state compatible with the AUv2 ClassInfo keys, MIDI and SysEx,
  MIDI event lists, the MPE property and MIDI 2.0 protocol by note model, f64
  products behind f32 buffers, and the web editor in an `AUViewController`.
  `--register` registers it temporarily, runs `auval` and an out-of-process
  check, and unregisters it. Offline macOS evidence only; no DAW run. See
  [AudioUnit exports](docs/audio-unit.md#auv3-app-extension-020-prototype) and
  [decision 0308](docs/decisions/0308-auv3-generic.md).
- Plug-in products can keep per-instance state beside their parameters with
  `PluginExport::create_instance`, which returns an `Instance` (new traits
  `Instance`, `InstanceState` and `EditorSession`):
  - `save_extra`/`load_extra` save the product's extra state in the state
    envelope in every generic format.
  - The formats create processors through the instance, so data that must
    outlive a processor (CLAP activations, recreation after a panic) stays
    with the instance.
  - Editor sessions answer a page's `product` messages and push `product`
    updates while it is open.
  - In process, the VST3 controller opens the editor on the component's
    instance instead of its parameter mirror.

  Products without `create_instance` behave as before. See
  [plug-in export](docs/plugin-export.md#instance-state-and-editor-sessions)
  and [decision 0300](docs/decisions/0300-plugin-instance-state.md).

- Plug-in products choose a note model with `Product::with_note_model`:
  `NoteModel::Midi1` (the default, unchanged), `Expressive` (notes with
  identities and f64 per-note expressions, MPE decoded) or `Midi2` (MIDI 2.0
  channel voice UMP). `Product::with_mpe(MpeZones)` declares MPE zones and bend
  ranges, and `Product::with_raw_midi` also delivers the original messages.
  Conversion is in the new `ravet_plugin::notes` module, for input and
  generated output. CLAP carries each model natively on both note ports. The
  native table converts output to MIDI 1, with MPE member channels for per-note
  expressions. VST3 products offer note expressions
  (`INoteExpressionController`, `INoteExpressionPhysicalUIMapping`) and send
  note events and note expressions. AUv2 products announce MPE, and `Midi2`
  products take and send MIDI 2.0 event lists. See
  [plug-in export](docs/plugin-export.md#note-models-mpe-and-midi-20) and
  [decision 0302](docs/decisions/0302-expressive-note-models.md).

- Plug-in products choose their processing precision with
  `Product::with_precision`: `F32` (the default), `F64` or `Both`.
  `export_plugin!` checks that the processor implements it.
  - `F64` processes in f64 in every format. It uses 64-bit host buffers in
    CLAP and VST3, and converts f32 host buffers elsewhere.
  - `Both` follows a VST3 host's 64-bit processing.

  New supporting APIs:
  - `ravet-native`: `NativeAudioAdapter::process_native_from` and
    `HostSample`, which convert host buffers while copying them.
  - `ravet-clap`: `MultiBusBridge::with_host_precision_conversion`.

  See [plug-in export](docs/plugin-export.md#processing-precision) and
  [decision 0299](docs/decisions/0299-configurable-export-precision.md).

- Plug-in products can declare up to sixty-four auxiliary buses (sidechain inputs,
  extra outputs, or both) with `Product::with_auxiliary_buses` and
  `AuxiliaryBus`, with at most 576 channels per direction over all buses
  (`MAXIMUM_TOTAL_CHANNELS`). CLAP, VST3, AUv2, LV2 and AAX exports present them in each
  format's own way, and the processor always receives every bus. The
  `RavetPlugin.h` product record gains `auxiliary_count`/`auxiliaries`. The
  `Frozen` bypass policy now works with auxiliary buses. See
  [plug-in export](docs/plugin-export.md#auxiliary-buses-and-sidechains) and
  [decision 0298](docs/decisions/0298-plugin-auxiliary-buses.md).

- `RavetPlugin.h`: `RavetPluginEntryV1` gains `notes`, a pointer to the new
  `RavetPluginNotesV1` record, and `set_note_output`, which chooses how
  generated note events come back (`RavetPluginNoteOutputV1`: MIDI 1, note
  events or UMP), after `process64`. Read them only when
  `RAVET_PLUGIN_ENTRY_HAS(entry, notes)` and
  `RAVET_PLUGIN_ENTRY_HAS(entry, set_note_output)`; earlier tables are MIDI 1.
- `ravet-native-dsp`: `DenormalProcessor::processor_mut` gives mutable access
  to the child while it is stopped and unprepared.

- CLAP: products with several declared main layouts offer them as audio-port
  configurations, so hosts can choose one while the plug-in is inactive. See
  [CLAP export](docs/plugin-export.md#clap-export).

- A generic standalone runner, `ravet_plugin::standalone::run` (new
  `standalone` feature): any plug-in product in a standalone window with its
  editor and the Audio/MIDI settings popup, device inventory (`IoInventory`),
  audio through `ravet-device`, MIDI in and out, and state saved on quit. See
  [standalone runner](docs/plugin-export.md#standalone-runner) and
  [decision 0303](docs/decisions/0303-standalone-runner.md).
- `ravet-midi-device`: `MidiPacket::received` (arrival on the monotonic clock),
  `PreparedMidiInput::capture_received` and `MidiBlockClock`, which maps arrival
  times to sample offsets one block late.
- Standalone runner: MIDI 2.0 (UMP) input for `Expressive` and `Midi2`
  products through CoreMIDI on macOS and the ALSA sequencer on Linux 6.5 or
  later, with MIDI 1 fallback (and MIDI 1 on Windows); SysEx in and out for
  products declaring `with_sysex`; and f64 processing behind the f32 device
  buffers for `Precision::F64` products through the new `run_standalone!`
  macro, `standalone::run_kernel`, `check_hidden_kernel` and `kernel_of!`.
  `standalone::run` still processes in f32. See
  [standalone runner](docs/plugin-export.md#standalone-runner) and
  [decision 0309](docs/decisions/0309-standalone-midi2-sysex-precision.md).
- `ravet-midi-device`: UMP packets record their arrival time
  (`UmpReceiver::pop_received`, `try_push_received`, `push_words_received`),
  and on Linux `AlsaUmpInput` connects an ALSA sequencer port as a MIDI 2.0
  UMP client, with alsa-lib's UMP functions loaded at run time. The crate's
  `unsafe_code` lint is now `deny` (was the workspace `forbid`) so that module
  can use `unsafe`.
- `ravet-webview`: `StandaloneWindow::embed_with_assets`; the settings popup
  lists MIDI outputs (`io.midi_outputs`) and sends `midi_outputs` with Start.
- Standalone runner: an opt-in internal clock (`RunnerOptions::internal_clock`)
  for processing without an audio device. The popup lists "Internal clock (no
  audio output)"; Start runs the product on `standalone::clock::ClockStream`,
  so MIDI, meters and editor feedback work without a device. Also
  `clock_request`, `DeviceSummary::internal_clock` and `check_hidden_with`. See
  [decision 0310](docs/decisions/0310-standalone-headless.md).
- `ravet-webview`: equal minimum and maximum content constraints make a
  fixed-size window on Windows (no sizing border or maximize button) and Linux
  (non-resizable GTK window) as on macOS, and a window not yet laid out
  accepts constraints by fitting its creation size. The standalone runner now
  fixes non-resizable editors' windows on every platform. See
  [fixed-size windows](docs/window-constraints.md#fixed-size-windows).

- An example MPE instrument, `examples/mpe-synth-plugin`, for host checks of the
  expressive note model. See [examples](docs/examples.md#mpe-sine-instrument).
- Plug-in products can carry MIDI SysEx with `Product::with_sysex`. The
  processor sees SysEx as MIDI 2.0 SysEx7 packets, whatever its note model, and
  every generic format converts them to and from its own SysEx: CLAP SysEx
  events, VST3 data events, AUv2 `MusicDeviceSysEx`, packet and event lists,
  LV2 MIDI atoms and AAX packets. The C table gains `RavetPluginNotesV1::sysex`
  and the shared helper `RavetNativeSysEx.hpp`. Offline evidence only; AAX is
  checked with a synthetic host on macOS and in a Windows cross-build under Wine. See [plug-in export](docs/plugin-export.md#sysex)
  and [decision 0304](docs/decisions/0304-sysex-in-plugin-exports.md).

### Fixed

- The standalone runner's editor works before the first Start and while audio
  is stopped. An idle processor runs zero-frame blocks on the main thread
  (`standalone::Engine::process_idle`), so product editor messages that the
  processor applies, such as panel presses, take effect, and their feedback
  updates. The changes reach the next Start and the state saved on quit. Each
  new processor receives every current value at preparation, as in the
  exports, instead of in its first audio block. A page that sends hundreds of
  edits at once no longer loses the later ones. `check_hidden_with` now loads
  and saves an explicit `RunnerOptions::state_path`. See
  [decision 0314](docs/decisions/0314-standalone-editing-while-stopped.md).
- Linux: accepting a GTK file dialog (`ravet_webview::FileDialog`, the C++
  `showFileDialog` and `openFile`) reported `Failed` instead of the chosen
  path when built with GCC: the status was computed in the same call that
  moved the paths out, and GCC moved first.
- VST3: restoring a session no longer resets product extra state. The
  controller's own state, which the host restores after the component's,
  sent its mirror's whole envelope to the component, whose extra state the
  mirror never saw change; it now sends parameter values only.
- CLAP: REAPER lists and loads factory presets. Its preset-discovery
  provider now has the plug-in's CLAP ID (it was `<CLAP ID>.factory-presets`);
  REAPER 7.82 creates only a provider whose ID equals the plug-in's ID, so it
  listed none. Hosts that keyed an index by the old provider ID see a new
  provider. `tools/reaper-validation/presets.py` gains `--ini` for the macOS
  audio device setting.
- VST3: a factory program is chosen with the SDK's discrete conversion,
  `min(stepCount, value × (stepCount + 1))`. REAPER's preset menu writes
  `index / count`, which loaded the wrong program (the second of three for the
  third).
- Linux: a fixed-size `StandaloneWindow` policy installed on a window that
  was already shown now resizes it to the fixed size; it kept its default
  size before.
- LV2 contract tests on Windows use a real hidden window as the UI parent,
  and require an editor widget only from the mock product.
- VST3: a host's SysEx (data event), chord or scale event no longer fails and
  silences the whole processing block. Chords and scales are dropped, and so
  is SysEx unless the product declares it.
- AUv2: saved state (`ClassInfo`) carries the present preset's name; it
  always carried the product name before.
- AAX: an auxiliary output stem whose host buffer repeats an earlier host
  output (Pro Tools gives stems routed nowhere one shared buffer) now writes
  to adapter scratch. The overlapping outputs were rejected as a layout
  mismatch, which silenced the whole plug-in.

### Changed

- `IdentityOverrides` has four new fields. Build it with
  `..IdentityOverrides::NONE`; struct literals naming every field no longer
  compile.
- C++ `ravet::surface::openFile` on Windows now opens the common item dialog
  after the call returns (from a thread timer) and completes then, as on macOS
  and Linux, instead of running its modal loop inside the call.
- Product extra state may be up to 256 MiB (`state::MAXIMUM_EXTRA_BYTES`,
  was 16 MiB), and the VST3 and AUv2 adapters accept state up to 257 MiB (was
  16 and 17 MiB), so the largest envelope fits. Instruments that save a whole
  machine snapshot (12 MiB or more per instance) exceeded the old limits, and
  hosts silently dropped their state.

- `MAXIMUM_AUXILIARY_BUSES` is 64 (was 8), and `ProcessConfig::with_auxiliary_buses`
  rejects more than `MAXIMUM_TOTAL_CHANNELS` (576) channels per direction over
  the main and auxiliary buses with `UnsupportedLayout`. `RavetNativeProcessorConfigV1`
  holds 65 bus layouts (552 bytes, was 9 and 104): `version` 1 still means the
  first nine entries and version 2 the first seventeen (the 168-byte record of
  the earlier 16-bus limit), so records built against either older header keep
  working; version 3 is required for 18 to 65 buses. Write
  `RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count)` (Rust:
  `native_processor_config_version`). See
  [decision 0298](docs/decisions/0298-plugin-auxiliary-buses.md).

- The `Hard`, `Crossfade` and `Frozen` bypass policies now delay the dry signal
  by the processor's reported latency. Bypassed output therefore stays aligned
  with the host's delay compensation, and crossfades no longer comb-filter.
  Products whose latency can rise after preparation declare
  `Product::with_maximum_latency`. See
  [plug-in export](docs/plugin-export.md#automation-and-bypass-policies) and
  [decision 0297](docs/decisions/0297-latency-compensated-bypass.md).

### Licensing

- Commercial licensing is open. Starter (free), Indie ($199) and Pro ($699 per
  developer per year) are ordered at <https://djwaudio.co/ravet/licences/> under
  the RAVET Commercial Licence Agreement version 1.0; see
  [LICENSING.md](LICENSING.md) and
  [decision 0301](docs/decisions/0301-commercial-licensing-launch.md). The GPL
  route is unchanged.

## 0.1.1 — 2026-11-11

### Fixed

- **Linux:** binaries no longer link GTK 3, WebKitGTK 4.1 or json-glib. The
  editor, standalone window and file dialog load them on first use, so a
  plug-in now loads and plays where they are missing (for example a Flatpak
  host whose runtime lacks WebKitGTK); only its editor is unavailable, and
  hosts show generic controls. WebKitGTK older than 2.40 is handled the same
  way. `ravet-webview`'s build script fails if a GTK, WebKit or json-glib
  function is called without going through `RavetGtk.h`.

## 0.1.0 — 2026-11-05

### Changed

- **Compatibility boundary:** the new export layer uses keyed or explicit
  permanent parameter IDs and the versioned `RAVETSTA` state envelope.
  Products moving from the 0.0.1 references must preserve identities/IDs and
  supply state imports explicitly; migration is not automatic. The forward
  compatibility policy starts at 0.1.0. See [upgrade notes](docs/releases/0.1.0-notes.md#upgrading-from-001)
  and [compatibility](docs/compatibility.md).
- The umbrella `ravet` dependency exposes every component except
  `ravet-embedded` through Cargo features. Internal library dependencies now
  have version requirements; the minimum Rust version is 1.88.
  See [getting started](docs/getting-started.md).
- `ravet-data` cryptography is opt-in through `crypto` and `entitlement`;
  XML-only use avoids those dependencies. See [control data](docs/control-data.md).
- [Starters](docs/project-starters.md) and [Foundry](docs/foundry.md) can select
  tagged RAVET sources; local paths remain the default before release.
- RAVET accepts no outside pull requests or code contributions. Bug reports,
  questions and host test results are welcome as issues. See
  [contribution policy](CONTRIBUTING.md).

### Added

- A generic [plug-in export layer](docs/plugin-export.md): one product
  description supplies identities, parameters, state migration/import hooks,
  automation and bypass policies, and a web editor (macOS, Windows and Linux;
  Windows/Linux evidence is REAPER-only). Native table
  adapters export [VST3](docs/vst3.md), [AUv2](docs/audio-unit.md),
  [AAX](docs/aax.md) and [LV2](docs/lv2.md), alongside generic CLAP.
- A [tempo-synced Delay example](docs/examples.md#tempo-synced-delay-plug-in)
  with ping-pong, feedback tone, parameter smoothing, typed editor values and
  eight explicit parameter IDs.
- [Linux builds and Windows cross-builds](docs/plugin-export.md#linux-and-windows-builds)
  for plug-in bundles, and a disposable
  [REAPER delay harness](docs/host-validation.md#scripted-ravet-delay-check-any-format-macoslinuxwindows)
  for parameter readback, saved-session recall and checked renders.
- [Editor assets](docs/plugin-export.md#editor-assets): products embed images,
  fonts, scripts and styles served to the editor from a local origin, beyond
  the 1 MiB page and 64 KiB message limits.
- A [REAPER editor harness](docs/support-matrix.md#editor-runs-on-windows-and-linux)
  and an X11 probe for Windows/Linux editor runs.
- A [support matrix](docs/support-matrix.md) separating named host runs from
  validators, and [hosted CI configuration](docs/runtime-validation.md)
  for portable crates and the Delay CLAP bundle on macOS and Windows.

### Removed

- The unused contributor terms, replaced by the no-outside-code policy in
  [CONTRIBUTING.md](CONTRIBUTING.md). No contribution was accepted under them.

### Fixed

- Unitless toggles now display On/Off; fractional parameter text and typed
  Delay values avoid rounding a dragged value to a misleading integer.
  See [parameter text](docs/plugin-export.md#clap-export).
- The generic VST3 adapter negotiates product preparation limits before
  accepting setup, avoids hidden MIDI-controller ID collisions, and includes
  rebuilt product libraries in incremental bundles. See [VST3](docs/vst3.md).
- Platform packaging fixes cover VST3 runtime/output paths, LV2 target-side
  Turtle generation and AAX cross-link arguments. The AAX test host's oversized
  block buffer overrun was corrected. See the
  [recorded builds](docs/WORK_STATUS.md#release-010-platform-builds).

All new format integrations remain prototypes within the matrix's recorded
scope. CI configuration does not establish a passing hosted run or DAW support.
