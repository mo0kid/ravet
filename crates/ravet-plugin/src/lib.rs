//! Product descriptions, format identities and versioned state for RAVET's
//! generic plug-in export layer ([decision 0281]).
//!
//! A [`Product`] describes a plug-in once: names, plug-in ID, category, bus
//! layouts, notes, precision and parameters. [`Product::resolve`] validates it,
//! resolves permanent parameter IDs and derives every format's identities. The
//! [`state`] module defines the one saved-state envelope all formats store, and
//! [`editor`] defines the message protocol between a plug-in and its web editor.
//!
//! ```
//! use ravet_plugin::{Category, Parameter, Product, StateFormat, state};
//!
//! const PARAMETERS: &[Parameter] = &[
//!     Parameter::linear("gain_db", "Gain", -60.0, 12.0, 0.0).with_unit("dB"),
//!     Parameter::bypass("bypass", "Bypass"),
//! ];
//! const PRODUCT: Product = Product::new(
//!     "Example Gain",
//!     "Example Audio",
//!     "1.0.0",
//!     "com.example.gain",
//!     Category::Effect,
//!     StateFormat { tag: *b"EXGAIN01", version: 1 },
//! )
//! .with_parameters(PARAMETERS);
//!
//! let product = PRODUCT.resolve().unwrap();
//! let bytes = state::encode(&product, &[-6.0, 0.0], &[]).unwrap();
//! let restored = state::restore(&product, &bytes, &state::NoHooks).unwrap();
//! assert_eq!(restored.values, [-6.0, 0.0]);
//! ```
//!
//! This crate is a prototype. It contains no format adapters yet; those follow
//! in the export layer's later steps. Everything here runs on control threads.
//!
//! [decision 0281]: https://github.com/mo0kid/ravet/blob/main/docs/decisions/0281-generic-export-layer.md
// Every unsafe block in library code states why it is sound.
#![deny(clippy::undocumented_unsafe_blocks)]

#[cfg(feature = "clap")]
pub mod clap;
#[cfg(all(
    feature = "clap",
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod clap_gui;
#[cfg(feature = "clap")]
mod clap_presets;
#[cfg(feature = "clap")]
mod clap_sysex;
pub mod editor;
#[cfg(any(
    feature = "clap",
    feature = "native",
    feature = "standalone",
    feature = "android"
))]
mod editor_bridge;
#[cfg(all(
    any(feature = "clap", feature = "native", feature = "standalone"),
    feature = "editor",
    any(target_os = "macos", target_os = "windows", target_os = "linux")
))]
mod editor_host;
pub mod export;
pub mod identity;
#[cfg(any(
    feature = "clap",
    feature = "native",
    feature = "standalone",
    feature = "android"
))]
pub mod notes;
pub mod policy;
pub mod preset;
pub mod product;
#[cfg(any(
    all(
        feature = "standalone",
        any(target_os = "macos", target_os = "windows", target_os = "linux")
    ),
    feature = "android"
))]
// With only `android`, the window-only items the shared runner docs link to
// (`run`, `RunnerOptions`, `open_ump_input`, ...) are not compiled.
#[cfg_attr(not(feature = "standalone"), allow(rustdoc::broken_intra_doc_links))]
pub mod standalone;
pub mod state;
pub mod text;

pub use export::{
    Edit, EditQueue, EditorSession, FnHooks, Instance, InstanceState, PARAMETER_OUTPUT_EVENTS,
    ParameterCache, ParameterOutput, PluginExport, set_parameter,
};

/// The processing precision an export runs, selected at compile time from the
/// product's declared [`Precision`] (`0` f32, `1` f64, `2` both). Used by
/// [`export_plugin!`]; not intended for direct use.
#[doc(hidden)]
pub struct Kernel<const PRECISION: u8>;

/// The kernel code of a product description, for [`export_plugin!`].
#[doc(hidden)]
pub const fn precision_code(product: &Product<'_>) -> u8 {
    product.precision() as u8
}
/// The [`Kernel`] type for a product's declared [`Precision`]: the processing
/// path `export_plugin!` selects, for naming it elsewhere (for example
/// `standalone::run_kernel::<MyPlugin, ravet_plugin::kernel_of!(MyPlugin)>`).
/// The product type must be concrete.
#[macro_export]
macro_rules! kernel_of {
    ($plugin:ty) => {
        $crate::Kernel<{ $crate::precision_code(&<$plugin as $crate::PluginExport>::PRODUCT) }>
    };
}

/// Run a product with the generic standalone runner at its declared
/// [`Precision`] (feature `standalone`): `run_standalone!(MyPlugin)` with
/// default options, or `run_standalone!(MyPlugin, options)`. Evaluates to
/// `Result<(), Box<dyn std::error::Error>>`. `Precision::F64` products process
/// in f64 behind the f32 device buffers; `F32` and `Both` process in f32.
///
/// ```ignore
/// fn main() -> Result<(), Box<dyn std::error::Error>> {
///     ravet_plugin::run_standalone!(MyPlugin)
/// }
/// ```
#[macro_export]
macro_rules! run_standalone {
    ($plugin:ty) => {
        $crate::run_standalone!($plugin, ::core::default::Default::default())
    };
    ($plugin:ty, $options:expr) => {
        $crate::standalone::run_kernel::<$plugin, $crate::kernel_of!($plugin)>($options)
    };
}
/// Export product `P` as the native library of an Android standalone
/// application (feature `android`; see [`standalone::android`]): the native
/// methods of the Java shell's `ravet.standalone.RavetNative` class, as
/// `Java_ravet_standalone_RavetNative_*` functions, processing at the
/// product's declared precision ([`kernel_of!`]). Expands to nothing unless
/// the target is Android, so a product may call it unconditionally beside
/// [`export_plugin!`]; without the `android` feature it expands to nothing
/// everywhere. `scripts/build-android.py` packages the library with the shell.
///
/// ```ignore
/// ravet_plugin::export_plugin!(MyPlugin);
/// ravet_plugin::export_android!(MyPlugin);
/// ```
#[cfg(feature = "android")]
#[macro_export]
macro_rules! export_android {
    ($plugin:ty) => {
        #[doc(hidden)]
        #[cfg(target_os = "android")]
        #[allow(unsafe_code, non_snake_case)]
        pub mod __ravet_android_export {
            #[allow(unused_imports)]
            use super::*;
            use glue::jni::{
                JNIEnv,
                objects::{JClass, JObject, JString},
                sys::{jboolean, jbyteArray, jint, jstring},
            };
            use $crate::standalone::android::jni as glue;
            type Kernel = $crate::kernel_of!($plugin);
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_create<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                context: JObject<'l>,
                files_dir: JString<'l>,
            ) -> jboolean {
                glue::create::<$plugin, Kernel>(&mut env, &context, &files_dir)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_page<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) -> jstring {
                glue::page(&mut env)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_asset<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                path: JString<'l>,
            ) -> jbyteArray {
                glue::asset(&mut env, &path)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_assetMime<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                path: JString<'l>,
            ) -> jstring {
                glue::asset_mime(&mut env, &path)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_message<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                json: JString<'l>,
            ) {
                glue::message(&mut env, &json)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_snapshot<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) -> jstring {
                glue::snapshot(&mut env)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_start<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                sample_rate: jint,
                frames: jint,
            ) -> jstring {
                glue::start(&mut env, sample_rate, frames)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_stop<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) {
                glue::stop(&mut env)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_addMidi<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                device: JObject<'l>,
                port: jint,
                protocol: jint,
                name: JString<'l>,
            ) -> jint {
                glue::add_midi(&mut env, &device, port, protocol, &name)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_removeMidi<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
                key: jint,
            ) {
                glue::remove_midi(&mut env, key)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_status<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) -> jstring {
                glue::status(&mut env)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_save<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) -> jstring {
                glue::save(&mut env)
            }
            #[unsafe(no_mangle)]
            pub extern "system" fn Java_ravet_standalone_RavetNative_destroy<'l>(
                mut env: JNIEnv<'l>,
                _: JClass<'l>,
            ) {
                glue::destroy(&mut env)
            }
        }
    };
}
/// Export product `P` as the native library of an Android standalone
/// application. Without `ravet-plugin`'s `android` feature this expands to
/// nothing, so a product may call it unconditionally; enable the feature for
/// Android targets to export the Java shell's native methods (see
/// `docs/android.md`).
#[cfg(not(feature = "android"))]
#[macro_export]
macro_rules! export_android {
    ($plugin:ty) => {};
}
pub use identity::{Identities, IdentityOverrides};
pub use policy::{AutomationPolicy, BypassPolicy, PolicyProcessor};
pub use preset::{Preset, PresetData};
pub use product::{
    AuxiliaryBus, Category, Editor, EditorAsset, MAXIMUM_BUS_NAME_BYTES,
    MAXIMUM_EDITOR_ASSET_BYTES, MAXIMUM_EDITOR_ASSETS, MAXIMUM_EDITOR_ASSETS_TOTAL_BYTES,
    MAXIMUM_EDITOR_HTML_BYTES, MAXIMUM_EDITOR_SCALE, MAXIMUM_KEY_BYTES, MAXIMUM_PARAMETERS,
    MAXIMUM_VALUE_NAME_BYTES, MAXIMUM_VALUE_NAMES, MpeZones, NoteModel, NotePorts, Parameter,
    ParameterRole, Precision, Product, ProductError, ResolvedProduct, StateFormat,
    derive_parameter_id,
};

#[cfg(feature = "native")]
#[allow(unsafe_code)]
pub mod native;

#[doc(hidden)]
#[cfg(feature = "clap")]
pub mod __private {
    pub use clack_plugin;
}

/// Export a [`PluginExport`] as a plug-in from this library crate.
///
/// Call it once, at the crate root of a `cdylib`, with the export type in
/// scope. With feature `clap` it exports the CLAP entry (`clap_entry`); with
/// feature `native` it exports `ravet_plugin_v1`, the generic C table
/// (module `native`, `include/RavetPlugin.h`) that the VST3, AUv2, AAX and LV2
/// adapters load. The calling crate must not `forbid(unsafe_code)`: the entry
/// points are foreign functions. `deny` is fine.
///
/// The product's declared [`Precision`] selects the processing path at compile
/// time: the processor must implement `Processor<f32>` for [`Precision::F32`],
/// `Processor<f64>` for [`Precision::F64`], and both for [`Precision::Both`],
/// or the export does not compile.
///
/// ```ignore
/// ravet_plugin::export_plugin!(MyPlugin);
/// ```
#[macro_export]
macro_rules! export_plugin {
    ($plugin:ty) => {
        #[doc(hidden)]
        #[allow(unsafe_code)]
        pub mod __ravet_plugin_export {
            #[allow(unused_imports)]
            use super::*;
            $crate::__export_clap!($plugin);
            $crate::__export_native!($plugin);
        }
    };
}

#[doc(hidden)]
#[cfg(feature = "clap")]
#[macro_export]
macro_rules! __export_clap {
    ($plugin:ty) => {
        $crate::__private::clack_plugin::clack_export_entry!(
            $crate::clap::ClapEntry<
                $plugin,
                $crate::Kernel<
                    { $crate::precision_code(&<$plugin as $crate::PluginExport>::PRODUCT) },
                >,
            >
        );
    };
}
#[doc(hidden)]
#[cfg(not(feature = "clap"))]
#[macro_export]
macro_rules! __export_clap {
    ($plugin:ty) => {};
}

#[doc(hidden)]
#[cfg(feature = "native")]
#[macro_export]
macro_rules! __export_native {
    ($plugin:ty) => {
        /// Connects the export to its static native table data.
        pub struct NativeExport;
        impl $crate::native::NativeExport for NativeExport {
            type Plugin = $plugin;
            type Kernel = $crate::Kernel<
                { $crate::precision_code(&<$plugin as $crate::PluginExport>::PRODUCT) },
            >;
            fn statics() -> ::core::option::Option<&'static $crate::native::NativeStatics> {
                static STATICS: ::std::sync::OnceLock<
                    ::core::option::Option<$crate::native::NativeStatics>,
                > = ::std::sync::OnceLock::new();
                STATICS
                    .get_or_init($crate::native::NativeStatics::new::<Self>)
                    .as_ref()
            }
        }
        /// Run a C callback under a current-thread denormal scope.
        /// See `include/RavetPlugin.h` for ownership and return codes.
        ///
        /// # Safety
        /// The callback/context must obey `ravet_plugin::native::with_denormal_mode`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn ravet_plugin_with_denormal_mode_v1(
            mode: u32,
            callback: Option<unsafe extern "C" fn(*mut ::core::ffi::c_void)>,
            context: *mut ::core::ffi::c_void,
        ) -> i32 {
            // SAFETY: forwarded unchanged under the caller's callback contract.
            unsafe { $crate::native::with_denormal_mode(mode, callback, context) }
        }
        /// The generic RAVET plug-in table (`include/RavetPlugin.h`), or null
        /// when the product description is invalid.
        #[unsafe(no_mangle)]
        pub extern "C" fn ravet_plugin_v1() -> *const $crate::native::RavetPluginEntryV1 {
            $crate::native::entry::<NativeExport>()
        }
    };
}
#[doc(hidden)]
#[cfg(not(feature = "native"))]
#[macro_export]
macro_rules! __export_native {
    ($plugin:ty) => {};
}
