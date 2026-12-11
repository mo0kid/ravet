# 0298: Auxiliary buses and sidechains in the plug-in export layer

**Date:** 6 November 2026  
**Status:** Prototype in `ravet-plugin` (product model, CLAP export, native
table) and in the VST3, AUv2, LV2 and AAX adapters. Evidence: offline only, on
macOS arm64 (see [work status](../WORK_STATUS.md#plugin-auxiliary-buses)). No
host, DAW or Windows/Linux adapter build has exercised it.

## Context

The lower layers already carried auxiliary buses: `ProcessConfig` holds up to
eight auxiliary layouts, `ravet-native` prepares up to nine buses, and
`ravet-clap` has `MultiBusBridge`. The export layer (`Product`, the CLAP export,
`RavetPlugin.h` and the four C++ adapters) exposed the main bus only, so
products could not offer sidechains or extra outputs. This should have been
part of the 0.1.0 export layer.

## Decision

- **Product model.** `Product::with_auxiliary_buses(&[AuxiliaryBus])`. Each bus
  has a name and input and output channel counts (0..64 each, at least one
  channel). An input-only bus is a sidechain; there is no separate flag. The
  same buses apply to every main layout. At most sixty-four buses
  (`MAXIMUM_AUXILIARY_BUSES`; see the amendments below), and at most
  `MAXIMUM_TOTAL_CHANNELS` (576) channels per direction over the main and
  auxiliary buses. New errors `TooManyAuxiliaryBuses` and
  `InvalidAuxiliaryBus(index)`.
- **One processor contract.** The processor always receives every declared bus,
  in declaration order and with the declared channel counts. Formats where a
  host can leave a bus disconnected or inactive supply silence and discard its
  outputs, so processors never see a changing bus set.
- **CLAP** uses `MultiBusBridge` for every product. Ports are the main bus
  (ID 0, flagged main), then each auxiliary bus with channels in that
  direction (ID 1 + declaration index).
- **Native table.** It stays version 1. `RavetPluginProductV1` gains
  `auxiliary_count` and `auxiliaries` (`RavetPluginAuxiliaryBusV1`). `prepare`
  requires `bus_count = 1 + auxiliary_count`, with the auxiliary layouts
  matching the product, and `process` requires the same buses.
- **Bypass policies.** Auxiliary outputs have no dry signal. `Hard` silences
  them while bypassed, `Crossfade` fades them, and `Frozen` (which now supports
  auxiliary buses) clears them and gives its zero-frame parameter block
  zero-frame auxiliary buses.
- **Formats.**
  - VST3: `kAux` buses, inactive by default.
  - AUv2: extra elements, all rendered once per cycle.
  - LV2: optional ports after every existing port, with sidechains marked
    `lv2:isSideChain`.
  - AAX: the first sidechain becomes the single mono side-chain input, and
    mono or stereo output-only buses become aux output stems. Shapes AAX
    cannot represent get silence, or have their outputs discarded, rather than
    failing the plug-in description.

  [Plug-in export](../plugin-export.md#auxiliary-buses-and-sidechains) has the
  full mapping table.
- **AUv2 without a main input.** Hosts and auval read input element 0 as the
  main input. When a product has no main input but has a sidechain, the
  sidechain is element 0. The advertised channel table therefore reports the
  sidechain's channel count as the input count (for example `[2,2]` for a
  stereo instrument with a stereo sidechain), while the adapter still matches
  the main bus internally. The alternative, no AU sidechain on instruments,
  was rejected. Hosts may read that input count as a main input; this needs
  checking in Logic.

## Alternatives considered

- **Sidechain inputs only.** This would not cover multi-output instruments, and
  the lower layers already support general buses.
- **Bumping the table to version 2.** No adapter outside this repository exists,
  and the adapters and product library are built together from the same
  source. The buses belong to version 1 as a late 0.1.0 feature.
- **Letting processors see which buses are connected.** This would vary the bus
  set per block and per format. The fixed set with silence keeps one contract.

## Amendment: sixteen auxiliary buses (10 December 2026)

A multi-output instrument needs a stereo main bus plus sixteen stereo
output-only stems in every format, so the limit rises from eight to sixteen.

- **Foundation.** `MAXIMUM_AUXILIARY_BUSES` is 16. A new
  `MAXIMUM_TOTAL_CHANNELS` (576, nine full 64-channel buses, the previous worst
  case) bounds the channels per direction over the main and auxiliary buses;
  `ProcessConfig::with_auxiliary_buses` rejects more with `UnsupportedLayout`
  and `Product::resolve` with `TooManyAuxiliaryBuses`. The native adapter, the
  CLAP `MultiBusBridge` and the `Frozen` bypass size their per-block channel
  tables by this total rather than by buses × 64, so their audio-thread stack
  use does not grow with the bus count.
- **`RavetNativeProcessorConfigV1`.** `buses` grows from 9 to 17 entries (104
  to 168 bytes). The `version` field states how many entries the caller's
  record holds: 1 means the first nine (bus count 1..9), exactly the original
  record, and 2 means all seventeen (bus count 1..17). Preparation reads only
  the entries the version guarantees, so a record built against the old
  header is never over-read, and a table built before this change rejects a
  version-2 record instead of misreading it. Writers use
  `RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count)` (Rust:
  `native_processor_config_version`), which keeps version 1 for up to nine
  buses so old product libraries still accept them. The adapters link the
  product library from the same build, but VST3, AUv2 and LV2 load it as a
  separate dynamic library, so this keeps a mismatched pair failing cleanly.
  The struct keeps its name; `RavetPluginEntryV1` and its `byte_size` are
  unchanged, and `RavetPluginProductV1.auxiliary_count` now allows 0..16.
- **Formats.** CLAP, VST3, AUv2 and LV2 present all sixteen buses as before.
  AAX keeps its single mono side-chain input; each mono or stereo output-only
  bus becomes an aux output stem, up to sixteen.

## Amendment: sixty-four auxiliary buses (11 December 2026)

A multi-output product needs a stereo main bus plus 44 stereo output-only
stems (90 channels), so the limit rises from sixteen to sixty-four.

- **Foundation.** `MAXIMUM_AUXILIARY_BUSES` is 64. `MAXIMUM_TOTAL_CHANNELS`
  stays 576 (nine full 64-channel buses): it bounds channels, not buses, and a
  stereo main bus plus sixty-four stereo buses needs only 130. Per-block
  channel tables therefore keep their size.
- **`RavetNativeProcessorConfigV1`.** `buses` grows from 17 to 65 entries (168
  to 552 bytes), with a version 3 for all sixty-five (bus count 1..65).
  Versions 1 (nine entries, 104 bytes) and 2 (seventeen, 168 bytes) keep their
  meaning and are still read. `RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count)`
  writes the oldest version that holds the buses (1 up to 9, 2 up to 17, else
  3), so products built against either older header still prepare whenever
  they could before, and an older table rejects a version-3 record instead of
  misreading it. `RavetPluginProductV1.auxiliary_count` allows 0..64.
- **Formats.** CLAP, VST3, AUv2, AUv3 and LV2 present all buses; AAX makes each
  mono or stereo output-only bus an aux output stem, up to sixty-four.
