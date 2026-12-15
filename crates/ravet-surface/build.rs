//! Passes this crate's `native/` and `web/` directories to dependents as
//! `links` metadata (`DEP_RAVET_SURFACE_NATIVE`, `DEP_RAVET_SURFACE_WEB`).
//! ravet-webview compiles the shared web view sources and embeds the theme
//! from here, in the workspace and from the published crates alike.
use std::{env, path::PathBuf};

fn main() {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:native={}", root.join("native").display());
    println!("cargo:web={}", root.join("web").display());
}
