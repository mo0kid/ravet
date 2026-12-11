# 0311: Legacy state keys and AAX type IDs for products replacing earlier versions

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-plugin` (identity overrides, native table) and
the AUv2, AAX and LV2 adapters, with offline macOS arm64 evidence only (see
[work status](../WORK_STATUS.md#legacy-state-keys)).

## Context

DW-303 0.1.x was built with its own CLAP, VST3, AUv2, AAX and LV2 adapters.
Moving it to the generic export layer ([decision 0281](0281-generic-export-layer.md))
kept its format identities through `IdentityOverrides`, and its
`import_state` hook converts its state record. CLAP, VST3 and the standalone
runner hand that record to the hook, because they store one unnamed state
stream. The other formats look state up by key, and RAVET's adapters only
read their own:

- AUv2 restored only the `RAVET` `ClassInfo` key; 0.1.x saved `dw303State`.
- AAX accepted only chunk `RvSt`; 0.1.x saved chunk `D303`.
- LV2 read only `urn:ravet:lv2:state`; 0.1.x saved `<plug-in URI>#state`.
- AAX type IDs were always derived from the plug-in ID; 0.1.x used `D3n2`,
  and Pro Tools finds the plug-in of a session by manufacturer, product and
  type ID.

Sessions saved by 0.1.x would therefore load in AUv2, AAX and LV2 without
their pattern memory, and Pro Tools would not find the plug-in at all.

## Decision

- `IdentityOverrides` gains `aax_types` (one per layout, in layout order,
  distinct and nonzero) and three legacy state keys:
  `legacy_au_state_key`, `legacy_aax_state_chunk` and `legacy_lv2_state_key`.
  They are validated with the other identities and must differ from RAVET's
  own keys.
- The native table carries the keys in `RavetPluginLegacyStateV1`, a tail
  field of `RavetPluginEntryV1` (`legacy_state`, read through
  `ravet_plugin_legacy_state`); tables without it have no legacy keys. AAX
  type IDs already travel in `RavetPluginLayoutV1::aax_type_id`.
- On restore, an adapter passes the bytes under the legacy key to
  `load_state` when RAVET's key is absent; a session holding both loads
  RAVET's. AAX receives chunks one at a time, so `SetChunk` loads the legacy
  chunk whenever the host sets it: sessions saved by RAVET never contain it.
- State is always saved under RAVET's key. Writing the legacy key as well
  would let the earlier version open newer sessions, but would double the
  state in every session and keep two records in step; products that need
  that can ship an update of the earlier version instead.
- AUv3 has no legacy key: there were no earlier RAVET-less AUv3 sessions to
  read.
- `IdentityOverrides` should now be built with `..IdentityOverrides::NONE`;
  literals naming every field stop compiling when fields are added. This is
  a source change for products that listed every field (0.x API).

## Consequences

- DW-303 sets `dw303State`, `D303`, `<URI>#state` and type ID `D3n2`, and
  sessions from 0.1.x keep their pattern memory in every format.
- Once such a session is saved again it holds RAVET state only, which 0.1.x
  cannot read.
- No DAW has yet restored a session through a legacy key. Offline evidence:
  adapter contracts for all three formats, and state saved by the installed
  DW-303 0.1.0 AUv2 loading into a RAVET-built DW-303 component in process.
