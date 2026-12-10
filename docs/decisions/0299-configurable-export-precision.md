# 0299: Configurable processing precision in the plug-in export layer

**Date:** 9 November 2026  
**Status:** Prototype in `ravet-plugin` (CLAP export and native table),
`ravet-native`, `ravet-clap` and the VST3 adapter. Evidence: offline only, on
macOS arm64 (see [work status](../WORK_STATUS.md#export-precision)). No host or
DAW has exercised f64 processing through the generic exports.

## Context

`Product::with_precision` already declared `Precision::F32`, `F64` or `Both`,
but the 0.1.0 generic exports processed f32 only: `PluginExport::Processor`
required `Processor<f32>`, the CLAP export and the native table refused
f64-only products, and `Both` ran at f32. Lower layers already had f64 paths
(`NativeAudioAdapter<f64>`, `MultiBusBridge<P, f64>`, the VST3 bus map's 64-bit
mode and the AAX internal-precision model). The 0.2.0 plan makes precision an
option the product chooses. The owner also decided that internal precision may
differ from the host's buffer precision, because higher internal precision helps
some processing (feedback filters, long accumulations, high-gain recursive DSP)
even when the host only supplies f32 buffers.

## Decision

- **Declared precision selects the processing path.**
  - `F32`: unchanged default behaviour.
  - `F64`: f64 processing in every format.
  - `Both`: the processor implements both precisions, and processing follows
    the host's precision where the host chooses it before preparation.
- **Compile-time check.** `PluginExport::Processor` is now only `Send + 'static`.
  `export_plugin!` turns the product's precision into a const generic
  (`Kernel<{ precision_code(&P::PRODUCT) }>`). The kernel's trait
  implementations require `Processor<f32>`, `Processor<f64>` or both, so a
  processor that lacks the declared precision does not compile. No product
  information is duplicated, and `export_plugin!(MyPlugin)` is unchanged.
- **Conversion while copying.** Host buffers are already copied into prepared
  scratch, and conversion happens in that same copy:
  - `NativeAudioAdapter::process_native_from` and `HostSample` in
    `ravet-native`.
  - `MultiBusBridge::with_host_precision_conversion` in `ravet-clap`.

  f32 widens exactly. f64 narrows to the nearest f32 using Rust `as` semantics,
  so values beyond the f32 range become infinities and tiny values may round to
  subnormals or zero. Aliasing rules are unchanged and no extra allocation
  occurs.
- **Policies** (`PolicyProcessor`) implement `Processor<S>` for both precisions,
  with per-precision dry and delay storage. Only the prepared precision's
  storage is allocated. f32 arithmetic is unchanged, and gains stay f32.
- **CLAP.**
  - `F64` products flag every audio port `SUPPORTS_64BITS | PREFERS_64BITS`,
    take f64 buffers directly and convert f32 buffers.
  - `F32` and `Both` products offer f32 only. CLAP hosts pick buffer precision
    per block, not before activation, and one prepared processor cannot switch
    precision on the audio thread.
  - `ClapPlugin<P, K = Kernel<0>>` keeps `ClapPlugin<P>` valid for f32 products.
- **Native table** (still version 1, `byte_size` grows):
  - `RavetPluginProductV1.reserved` becomes `precision`
    (`RavetPluginPrecisionV1`); zero still means f32.
  - Two functions are appended: `prepare_precision(instance, config,
    host_sample_bits)` and `process64`. `prepare` is `prepare_precision` with
    32.
  - The host precision chosen at prepare is binding: the other process
    function rejects and silences its outputs.
  - `F32` products reject 64-bit host buffers.
  - `RAVET_PLUGIN_ENTRY_V1_BASE_SIZE` names the pre-0.2.0 table size. Every
    adapter now accepts tables of at least that size, and reads the new
    functions only when `byte_size` covers them.
- **Formats.**
  - VST3: `canProcessSampleSize(kSample64)` and 64-bit `setupProcessing` for
    `F64` and `Both` products; main and auxiliary buses then use `process64`.
  - AUv2, AAX and LV2 keep f32 host buffers. `F64` products process in f64
    behind them, converted by the table.
  - Standalone hosts use the processor directly, at whichever precision the
    host chooses.

## Alternatives rejected

- **A separate associated type or macro argument for precision.** Rust has no
  stable associated-type defaults, so every existing product would have had to
  change. A macro argument would duplicate the product's declaration and could
  disagree with it.
- **Per-block precision switching** for CLAP `Both`. Preparing both precisions
  would mean two processor states diverging, or re-preparing on the audio
  thread.
- **Conversion in the C++ adapters.** Each adapter would need its own scratch
  and conversion. The table already copies host buffers, so converting there
  costs nothing extra and serves every format.

## Consequences

- Breaking for C sources that named `RavetPluginProductV1::reserved`, and for
  code naming `ClapPlugin` with an explicit non-f32 kernel. Layouts are
  unchanged apart from the appended table functions.
- Precision claims stay offline until hosts are run:
  - a VST3 host with 64-bit processing enabled (for example Cubase, Nuendo or
    REAPER);
  - a CLAP host that honours `PREFERS_64BITS`.
- A product may report different latency and tail per precision. The table
  reads them from the prepared precision.
