# 0313: Value labels and editor size limits in the plug-in export layer

**Date:** 13 December 2026  
**Status:** Prototype in `ravet-plugin` (product description, text, CLAP export,
native table, standalone runner) and the VST3, AUv2, AUv3, AAX and LV2
adapters, with offline macOS arm64 evidence only (see
[work status](../WORK_STATUS.md#value-labels-and-editor-size)).

## Context

Porting DW-303 to the generic export layer
([decision 0281](0281-generic-export-layer.md)) found two gaps against its 0.1.x
adapters:

- **Value text.** Parameters could only show numbers, plus `On`/`Off` for
  unitless 0/1 toggles. DW-303's Waveform switch showed On/Off instead of
  Saw/Square, Quality On/Off instead of Economy/Full, and its three-way Sync
  0/1/2 instead of Internal/Host/MIDI clock. Its knobs have a plain 0 to 1
  range but showed 0 to 10 in 0.1.x.
- **Editor size.** A resizable editor accepted one to four times its declared
  size in each direction independently. DW-303 (1227 × 589) had a minimum of
  818 × 393 in 0.1.x and kept its aspect ratio; on the export layer hosts
  could not make it smaller than its declared size, could stretch it to any
  ratio, and the page letterboxed. The standalone window of a resizable
  editor had no limits at all.

Each format has its own way to list values and to constrain an editor, so the
product must declare them once and every adapter must apply them.

## Decision

### Value labels

- `Parameter::with_value_names(&[...])` names every value of a parameter with
  integer steps (integral minimum, `maximum - minimum == steps`), lowest
  first. Integer steps are required because CLAP enums must be stepped
  (integers), AU value strings index from the minimum and LV2 enumerations are
  usually integers; products declare a choice as `0..n-1`. At most 256 names,
  each nonblank, at most 64 bytes, no control characters, distinct ignoring
  case (so typed text matches one name).
- `Parameter::with_display_range(minimum, maximum)` maps the plain range
  linearly onto another for text only. State, automation, normalized host
  values and the processor keep plain values. A linear relabelling covers
  0–1 shown as 0–10 and reversed or offset scales without a formatting
  callback, which a `const` product description could not hold.
- A parameter takes one or the other, and the bypass parameter neither
  (`ProductError::InvalidValueLabels`). Defaults are unchanged: without either,
  text is as before.
- `ravet_plugin::text` applies them, so CLAP and every native-table adapter
  (`value_to_text`/`text_to_value`) show and parse the same text. Names are
  shown without the unit and parsed ignoring case; the plain number is also
  accepted. Display values use the existing decimal rules and unit.
- Formats that list values also learn which parameters are lists: CLAP
  `CLAP_PARAM_IS_ENUM`; VST3 `kIsList`; AUv2/AUv3 indexed value strings (already
  built from `value_to_text` for integer steps); AAX discrete steps with the
  display delegate's names; LV2 `lv2:enumeration` with a scale point per name,
  also for two values, which would otherwise be `lv2:toggled`. The native table
  carries the names in `RavetPluginValueNamesV1`, one record per parameter
  (`RavetPluginEntryV1::value_names`, a tail field read with
  `ravet_plugin_value_names`; earlier tables name no values), following the
  `legacy_state` pattern of [decision 0311](0311-legacy-state-keys.md). The
  display range needs no table field: only text uses it.
- The editor protocol's `info` message gains `valueNames` and `displayRange`.

### Editor size

- `Editor` gains `minimum_size: Option<(u32, u32)>` (at least 64, at most the
  declared size; only for resizable editors) and `keep_aspect_ratio`, with
  `Editor::new(html, width, height)`, `.resizable()`, `.with_minimum_size()` and
  `.keeping_aspect_ratio()`. The maximum stays four times the declared size.
- One rule, `Editor::constrain`, fits a host's proposal: each direction clamped
  to the limits, or with the aspect ratio kept, the widest width inside the
  proposal whose height (declared ratio, rounded half up) also fits, clamped to
  the limits. Fitting inside rather than covering keeps the editor within the
  space a host offers, as the standalone window's content constraints already
  do. Integer arithmetic makes it idempotent, so a host calling `adjust_size`
  then `set_size`, or `checkSizeConstraint` then `onSize`, gets a size the
  plug-in accepts.
- The C header implements the same rule as `ravet_plugin_editor_constrain`, on
  a new tail record `RavetPluginEditorSizeV1` (`editor_size`: minimum, maximum,
  aspect flag); a Rust test compiles the header and compares both over a grid
  of proposals. For earlier tables the helper keeps the 0.1 rule.
- Accepting a size is looser than choosing one: CLAP `set_size` and the
  table's `editor_resize` accept any size within the limits, off the ratio
  too, because some hosts impose sizes; the page then letterboxes as before.
- Per format: CLAP resize hints (`preserve_aspect_ratio` with the declared
  ratio) and `adjust_size`; VST3 `checkSizeConstraint`; AUv2 the Cocoa view's
  `setFrameSize:`; AUv3 `viewDidLayout`, asking the host for a fitted size with
  `preferredContentSize`; LV2 host `ui:resize` calls, asking the host for a
  fitted size through its `ui:resize` feature; AAX `GetMinimumViewSize` (Pro
  Tools opens AAX editors at their declared size and offers no user resizing);
  the standalone runner's content constraints, within the window's 320 × 240
  to 4096 × 4096, with `lock_aspect_ratio`.
- `Editor` literals naming only the four old fields stop compiling; products
  use `Editor::new` or `..Editor::new(html, width, height)`. Like
  [decision 0311](0311-legacy-state-keys.md), this is a 0.x source change.

## Consequences

- DW-303 declares its names, 0–10 knobs and an 818 × 393 minimum with a kept
  aspect ratio once, and every format shows them.
- Text for LV2 continuous parameters stays the plain value: LV2 has no text
  callback, so a display range reaches LV2 only through enumeration labels.
- AUv3 and LV2 can only ask a host for the fitted size; a host that ignores
  the request shows a letterboxed or clipped editor. LV2 cannot declare a
  minimum or aspect ratio in advance.
- No host has been run with these changes. Evidence is offline: Rust unit and
  in-process CLAP tests, the VST3 mock contracts, AUv2 and AUv3 mock contracts,
  AAX synthetic-host adapter tests and LV2 mock contracts with lilv, all on
  macOS arm64.
