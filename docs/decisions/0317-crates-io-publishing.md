# 0317: Publishing RAVET on crates.io

**Status:** Accepted on 15 December 2026 (owner decision).

## Context

Since 0.1.0, RAVET has been distributed by Git tag
([decision 0279](0279-release-0-1-0-scope-and-distribution.md)), and every
package was `publish = false`. On 6 November 2026 the name `ravet` on crates.io
was reserved with a 0.0.0 placeholder that had no code. The 0.2.0 plan
deferred real publishing until the public crate set was chosen and the bundle
tool could be installed with `cargo install`.

After the 0.2.0 release, the owner decided to replace the placeholder so that
developers can find RAVET where they look for Rust crates: crates.io, and the
API documentation on docs.rs.

## Decision

- **Crates.** All 25 library crates under `crates/` are published at the same
  version: the umbrella `ravet` and the 24 `ravet-*` component crates. The
  umbrella depends on the components, and crates.io only accepts dependencies
  that are on crates.io. Examples and tools stay `publish = false`.
- **Version.** The first release is 0.2.0. It is the `v0.2.0` tag plus
  packaging-only changes: manifests and build plumbing, with no change to Rust
  or C++ behaviour. Each published crate records the commit it was packaged
  from. This replaces the plan's rule that the first published version must
  match a release tag exactly. Later versions are published from their release
  tags.
- **Test-only links.** Dev-dependencies between RAVET crates, and on examples
  and tools, are path-only. Cargo drops path-only dev-dependencies when it
  packages a crate, so the published crates have none of the test-only cycles
  (`ravet-graph` and `ravet-signal`, for example) or unpublished examples. The
  crates' own tests run from the repository.
- **Shared native sources.** `ravet-webview` used to compile C++ sources and
  embed a stylesheet from `ravet-surface` through sibling paths. A published
  crate cannot reach outside its own directory. `ravet-surface` now declares
  `links = "ravet_surface"`, and its build script reports its `native/` and
  `web/` directories. `ravet-webview` depends on it and reads them as
  `DEP_RAVET_SURFACE_NATIVE` and `DEP_RAVET_SURFACE_WEB`. This works the same in
  the workspace and from crates.io.
- **Bundling.** The bundle tool stays Python scripts in the repository. With
  the crates alone you can build products and in-process CLAP plug-ins.
  Assembling VST3, AU, AAX and LV2 bundles, and fetching vendor SDKs, still
  needs a RAVET checkout at the matching tag. A Cargo-installable bundle tool
  is later work.

## Consequences

- `ravet = { version = "0.2", features = [...] }` replaces the Git tag
  dependency for most projects. The Git form keeps working.
- Published versions cannot be deleted, only yanked. The 25 crate names are
  permanently RAVET's.
- Crate releases follow repository releases. Every crate is published at the
  release's version, in dependency order.
