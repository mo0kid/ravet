# Changelog

User-facing changes since the [0.0.1 source preview](docs/releases/0.0.1.md),
grouped in the style of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
See the [0.1.0 release notes](docs/releases/0.1.0-notes.md) and the
[release criteria](docs/releases/0.1.0.md).

## Unreleased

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

### Added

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

- Plug-in products can declare up to sixteen auxiliary buses (sidechain inputs,
  extra outputs, or both) with `Product::with_auxiliary_buses` and
  `AuxiliaryBus`, with at most 576 channels per direction over all buses
  (`MAXIMUM_TOTAL_CHANNELS`). CLAP, VST3, AUv2, LV2 and AAX exports present them in each
  format's own way, and the processor always receives every bus. The
  `RavetPlugin.h` product record gains `auxiliary_count`/`auxiliaries`. The
  `Frozen` bypass policy now works with auxiliary buses. See
  [plug-in export](docs/plugin-export.md#auxiliary-buses-and-sidechains) and
  [decision 0298](docs/decisions/0298-plugin-auxiliary-buses.md).

### Changed

- `MAXIMUM_AUXILIARY_BUSES` is 16 (was 8), and `ProcessConfig::with_auxiliary_buses`
  rejects more than `MAXIMUM_TOTAL_CHANNELS` (576) channels per direction over
  the main and auxiliary buses with `UnsupportedLayout`. `RavetNativeProcessorConfigV1`
  holds 17 bus layouts (168 bytes, was 9 and 104): `version` 1 still means the
  first nine entries, so records built against the old header keep working,
  and version 2 is required for 10 to 17 buses. Write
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
