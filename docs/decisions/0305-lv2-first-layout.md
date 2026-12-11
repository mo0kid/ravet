# 0305: LV2 exports only the first declared layout

**Date:** 11 December 2026  
**Status:** Accepted (owner decision, 11 December 2026); documents the
existing behaviour.

## Context

Products may declare several main-bus layouts, preferred first
(`Product::with_layouts`). VST3, AUv2 and AAX let the host choose among them,
and CLAP now offers them through audio-port configurations. LV2 has no
standard way for a host to choose a port layout: a plug-in's ports are fixed by
its Turtle description. The two options were one plug-in URI per layout in the
same bundle, or exporting the first layout only.

## Decision

The LV2 export describes and runs the **first declared layout only**, under
the product's single plug-in URI (`urn:<plugin ID>` unless overridden). Other
layouts are not exported to LV2. This is documented as an LV2 limitation, not
planned work.

## Alternatives rejected

- **One plug-in URI per layout.** Hosts would list each product several times,
  and every extra URI becomes a permanent compatibility promise: removing one
  breaks saved sessions. A product that needs a distinct LV2 variant (for
  example a mono version) can declare a second product with its own identity.

## Consequences

- The 0.2.0 item "selection among several declared layouts" is complete for
  CLAP and closed for LV2 by this decision.
- A product's preferred layout decides its LV2 ports; reordering its layouts
  changes those ports and breaks saved LV2 connections.
