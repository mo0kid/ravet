# Rules for building a product on RAVET

These are the rules a plug-in or standalone product built on RAVET must
follow. They're short on purpose: each one links to the guide that explains
it. Read them before writing code, whether you're writing it yourself or
directing a coding assistant. If you use an assistant, give it this page.

The rules apply to RAVET 0.2. Where a rule names an API, its Rustdoc on
[docs.rs](https://docs.rs/ravet-plugin) has the exact signatures.

## 1. Start from a working project

- Create the project with [Foundry](foundry.md), or copy the structure of
  `examples/delay-plugin`. Don't start from an empty crate.
- Keep the product in its own Cargo workspace, outside the RAVET repository.
- Depend on RAVET crates at one version, from one source. For example:

  ```toml
  [dependencies]
  ravet-foundation = "0.2.0"
  ravet-signal = "0.2.0"   # if you use RAVET's DSP components
  ravet-plugin = { version = "0.2.0", features = ["clap", "native"] }
  ```

  Mixing crates.io, Git and path sources, or two revisions, builds two copies
  of the framework whose types don't match. See
  [getting started](getting-started.md#depend-on-ravet-from-another-project).
- Keep the generated `Cargo.lock` with the product.

## 2. Keep the DSP separate from the plug-in

- Write the sound as an ordinary `Processor` from `ravet-foundation`: `prepare`,
  `process`, `reset`, `deactivate`, plus `latency_samples` and `tail` when they
  aren't zero. It should know nothing about CLAP, VST3, AU, AAX or LV2.
- Describe the product in a separate crate root: a `const Product`, a marker
  type implementing `PluginExport`, and `export_plugin!` called exactly once.
- The product crate is a `cdylib` (add `rlib` so tests can link it). Use
  `unsafe_code = "deny"`, not `forbid`, because the plug-in entry point is a
  foreign function.

See [plug-in export](plugin-export.md#exporting-a-plug-in) and
[architecture](architecture.md).

## 3. Respect the audio thread

- Allocate in `prepare`, never in `process`. Size buffers and delay lines from
  `ProcessConfig` (sample rate, maximum block size, layout).
- `process` must not allocate, lock, block, do file or network I/O, or panic.
- On an error inside `process`, clear the outputs and return
  `ProcessStatus::Fault`. The exports turn that into silence, not a crash.
- Apply events at their `frame_offset`, not at the start of the block.
- Reject a layout you don't support in `prepare` with
  `PrepareError::UnsupportedLayout`.
- Don't set `panic = "abort"` in the release profile. RAVET catches panics at
  the host boundary, which needs unwinding.
- Add a test that measures allocations during `process`, as
  `examples/delay-plugin/tests/delay.rs` does with `allocation-counter`.

See [robustness at the host boundary](plugin-export.md#robustness-at-the-host-boundary).

## 4. Choose identities once and never change them

Everything a host remembers comes from the product description. Changing it
after release breaks your customers' sessions.

- **Plug-in ID:** a reverse-domain string such as `com.example.delay`. Every
  format identity (VST3 class IDs, AU subtype, AAX IDs, LV2 URI) is derived
  from it. Don't change it after release.
- **Parameter IDs:** give every parameter an explicit `.with_id(...)` that
  matches a constant in the processor. Never renumber or reuse an ID. Adding
  parameters is safe; removed IDs are dropped from old sessions.
- **Parameter keys** (such as `"feedback"`) are what the editor and presets use.
  Keep them stable too.
- **State format:** `StateFormat { tag, version }` with a unique 8-byte tag.
  When saved state changes shape, raise `version` and handle the old one in
  `StateHooks::migrate`.
- **Replacing a product built with another framework:** keep its identities
  with `IdentityOverrides`, and read its old sessions through the legacy state
  keys and `StateHooks::import`.

See [format identities](plugin-export.md#format-identities),
[saved state](plugin-export.md#saved-state) and the
[compatibility policy](compatibility.md).

## 5. Describe parameters precisely

- Use the constructor that matches the control: `Parameter::linear`,
  `logarithmic`, `stepped`, `toggle` or `bypass`, with a unit where there is
  one.
- A product has at most one bypass parameter and at most 1,024 parameters.
- The processor receives physical values, already clamped and snapped to the
  range. Don't rescale them.
- Factory presets are `Preset::values(name, &[(key, value), …])`. Unnamed
  parameters take their defaults.

See [parameters](parameters.md) and
[value names](plugin-export.md#value-names-and-display-ranges).

## 6. Build editors as one web page

- An editor is one HTML page of up to 1 MiB, usually
  `include_str!("../editor/index.html")`, given to `Product::with_editor`.
  Turn on the `editor` feature of `ravet-plugin`.
- Talk to the plug-in only through `window.ravetPlugin`, which RAVET injects:
  - `set(key, value)` for a single complete edit, such as a click;
  - `begin(key)`, `update(key, value)`, `end(key)` for a drag, so hosts
    record one gesture;
  - `on("values", …)` to follow automation and other changes.
- Keep messages under 64 KiB. Put static data such as images and fonts in
  [editor assets](plugin-export.md#editor-assets).
- Don't load anything from the network. The page must work offline.
- Keep layouts responsive: on Windows, display scaling gives a fixed-size page
  fewer CSS pixels than its declared size.

See [editors](plugin-export.md#editors) and the
[editor protocol](plugin-export.md#editor-protocol).

## 7. Build and check every format with the bundle tool

- Build bundles with `scripts/bundle-plugin.py` from a RAVET checkout at the
  same version as your dependencies:

  ```sh
  python3 scripts/bundle-plugin.py --package my-product \
    --manifest-path ../my-product/Cargo.toml \
    --formats clap,vst3,au,aax,lv2 --release --validate
  ```

- Format SDKs aren't downloaded or redistributed for you. AAX needs your own
  licensed Avid SDK, and production signing and notarization are your
  product's job.
- Run a standalone build with `ravet_plugin::run_standalone!` and the
  `standalone` feature.

See [building and bundling](bundle-plugin.md).

## 8. Test, then claim only what you tested

- Test the processor offline and deterministically: known input, known output.
- Load the CLAP build in the smoke host (`ravet-clap-smoke`) and run
  `clap-validator` if you have it, before trying a DAW.
- Then test in the hosts you'll support, in a disposable session. See
  [host validation](host-validation.md).
- Don't claim a host, platform or format works because the code compiles or
  offline tests pass. Check the [feature catalogue](FEATURES.md) before relying
  on a feature: many are marked *prototype*, and the
  [support matrix](support-matrix.md) lists what has been run where.

## 9. Things RAVET doesn't do

- VST2 isn't supported and won't be.
- In 0.2, ARA, iOS and a `cargo install` bundle tool are planned, not
  available. See the [0.3.0 plan](releases/0.3.0.md).
- Don't work around a missing feature by patching RAVET's crates inside your
  product. Ask on the [forum](https://ravet.discourse.group/) or open an issue.

## Licensing

RAVET is GPL-3.0-only. A closed-source product needs a
[commercial licence](https://djwaudio.co/ravet/licences/). It's free for
companies earning up to $50,000 a year. See [licensing](../LICENSING.md).
