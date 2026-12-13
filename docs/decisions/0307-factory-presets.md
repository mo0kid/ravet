# 0307: Factory presets in the generic plug-in exports

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (product description, CLAP export,
native table) and the VST3, AUv2 and LV2 adapters, with offline macOS arm64
evidence (see [work status](../WORK_STATUS.md#factory-presets)) and REAPER
7.82 runs (see the amendments). AAX is excluded for now.

## Context

Products could save and restore state, but could not ship named presets:
hosts showed no factory list in any format, and CLAP's preset-discovery
mechanism, which lets hosts index a plug-in's presets without instantiating
it, was not offered. "Factory presets and CLAP preset discovery" is a 0.2.0
plan item. The formats disagree on what a preset is: CLAP indexes metadata
and loads by location and key, VST3 uses program lists selected through a
program-change parameter, AUv2 numbers factory presets, LV2 describes presets
in Turtle with port values and state, and AAX reads `.tfx` files.

## Decision

- **One description.** `Product::with_presets` takes `Preset`s: a name, an
  optional category and tags, and either parameter values by key (plus
  optional extra data for the product instance) or a complete state envelope.
  `Product::resolve` validates them, including that envelopes are this
  product's state and that values are representable.
- **A preset is a state envelope.** Each preset is encoded once
  (`ResolvedProduct::preset_state`) and every format loads it through the same
  path as saved state, with the product's migrate and import hooks and
  `InstanceState::load_extra`. Loading a preset replaces the whole state;
  unnamed parameters return to their defaults. No format-specific preset
  semantics reach the product.
- **CLAP.** `export_plugin!` exports `ClapEntry`, which adds a preset-discovery
  factory (only for products with presets) to the plug-in factory: one
  provider, one location (the plug-in itself, factory content), load key =
  preset name, category and tags as features. The plug-in implements
  `clap.preset-load` and reports `loaded` or `on_error` to the host. All of it
  is safe code over clack's wrappers.
- **The table.** `RavetPluginEntryV1` gains `presets` after
  `set_note_output`, gated by `byte_size` like `notes`: names, categories,
  tags and each envelope, owned by the library. Adapters load a preset with
  `load_state`; there is no new function.
- **VST3.** The controller implements `IUnitInfo` with one root unit and one
  program list, and a program-change parameter. A program change loads the
  preset into the controller's mirror and sends it to the component as
  controller state, the path `setState` already uses, so it works in and out
  of process.
- **AUv2.** `GetPresets` and `NewFactoryPresetSet` over AudioUnitSDK's
  `FactoryPresets` and `PresentPreset` handling.
- **LV2.** The Turtle generator writes `presets.ttl` with `pset:Preset`
  resources carrying port values and the envelope as the state property. Port
  values come from loading each preset into a scratch product instance at
  bundle time.

## Alternatives rejected

- **Parameter values only.** Products with instance state (decision 0300)
  could not ship presets of that state, and LV2 and CLAP would differ from the
  saved-state path.
- **Index-based keys and URIs.** Indices are stable only while the list is not
  reordered; names are unique by validation and survive reordering. Renaming
  a preset still breaks references.
- **CLAP preset files on disk.** File locations need installers and a file
  format; built-in presets need neither.
- **A `load_preset` table function.** `load_state` with the listed envelope
  already does exactly that.
- **AAX `.tfx` generation.** The format is Pro Tools-specific and has no
  public specification in the SDK; guessing it risks presets Pro Tools rejects
  or misreads. AAX user presets keep working through the state chunk.

## Consequences

- The VST3 program-change parameter starts at program 0 and ignores the
  current program, so a host writing parameter values back while restoring a
  session cannot replace it; choosing the first preset first needs another
  program in between.
- Categories and tags reach CLAP hosts only; VST3, AUv2 and LV2 show names.
- Building an LV2 bundle runs the product's instance creation and state
  hooks.
- clap-validator 0.4.1 deadlocks in its own metadata receiver when a location
  reports more than one preset, so its crawl and load tests cannot run on
  products with several presets; with one preset they pass.
- AUv2 saved state now names the present preset; it always named the product
  before (an adapter bug the new contracts found).
- No host or DAW has listed or loaded these presets yet.

## Amendment: VST3 program values (13 December 2026)

The program-change parameter converted values with
`round(value × (count − 1))`. REAPER 7.82's preset menu writes
`index / count`, so its third of three programs (2/3) rounded to the second.
The adapter now uses the VST 3 SDK's discrete conversion,
`min(stepCount, value × (stepCount + 1))` (with a 1e-6 allowance for inexact
thirds), which accepts both `index / stepCount` and `index / count`; the
parameter still reads `index / stepCount`. REAPER then lists and loads each of
the Delay's programs, but names the program after the one loaded for middle
programs, because it reads `index / stepCount` back with its own conversion
([work status](../WORK_STATUS.md#host-evidence-0-2-0-linux)). REAPER 7.82 asks
the CLAP preset-discovery factory for its provider count and descriptor but
never creates the provider, so it lists no CLAP factory presets.

## Amendment: CLAP provider ID (13 December 2026)

The CLAP provider's ID is now the plug-in's CLAP ID instead of
`<CLAP ID>.factory-presets`. REAPER 7.82 starts preset discovery when a CLAP
plug-in is instantiated and creates only the provider whose descriptor ID
equals that plug-in's ID (read from its `Clap_Plugin::StartPresetReaders`
on macOS arm64); it skipped RAVET's provider, which is why it called the
factory's `count` and `get_descriptor` and never `create`. CLAP asks only that
provider IDs be unique, and RAVET has one provider per plug-in, so using the
plug-in ID costs nothing and stays within the specification. With it, REAPER
lists the Delay's three CLAP presets and loads each
([work status](../WORK_STATUS.md#clap-presets-reaper)). This supersedes the
earlier amendment's last sentence. Hosts that index presets by provider ID
see a new provider; no release carried the old one.
