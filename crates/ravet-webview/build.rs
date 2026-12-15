use std::{env, path::PathBuf, process::Command};
fn run(command: &mut Command) {
    assert!(
        command
            .status()
            .expect("native build tool could not start")
            .success(),
        "native build command failed"
    );
}
/// ravet-surface's `native` directory, from its `links` metadata, so the
/// build also works from the published crates (no sibling paths).
fn native() -> PathBuf {
    PathBuf::from(
        env::var_os("DEP_RAVET_SURFACE_NATIVE")
            .expect("ravet-surface passes its native directory as links metadata"),
    )
}
/// A file in [`native`] as a UTF-8 string, for command arguments.
fn path(file: &str) -> String {
    native()
        .join(file)
        .into_os_string()
        .into_string()
        .expect("ravet-surface's path is UTF-8")
}
fn main() {
    // The settings popup embeds ravet-surface's theme (src/standalone.rs).
    let web = PathBuf::from(
        env::var_os("DEP_RAVET_SURFACE_WEB")
            .expect("ravet-surface passes its web directory as links metadata"),
    );
    println!("cargo:rerun-if-changed={}", web.join("theme.css").display());
    std::fs::copy(
        web.join("theme.css"),
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("theme.css"),
    )
    .expect("ravet-surface's theme.css copies into OUT_DIR");
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetWebView.mm").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetWebView.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetAccessibility.inc").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetObjcNames.h").display()
    );
    println!("cargo:rerun-if-changed=native/StandaloneWindow.mm");
    println!("cargo:rerun-if-changed=native/StandaloneWindowWindows.cpp");
    println!("cargo:rerun-if-changed=native/StandaloneWindowLinux.cpp");
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetWebViewWindows.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetWebViewLinux.cpp").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetGtk.h").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        native().join("RavetGtk.cpp").display()
    );
    for file in [
        "RavetFileDialog.h",
        "RavetFileDialog.mm",
        "RavetFileDialogAbi.cpp",
        "RavetFileDialogWindows.cpp",
        "RavetFileDialogLinux.cpp",
    ] {
        println!("cargo:rerun-if-changed={}", native().join(file).display());
    }
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {}
        Ok("windows") => return windows(),
        Ok("linux") => return linux(),
        _ => return,
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64",
        "x86_64" => "x86_64",
        _ => panic!("unsupported macOS architecture"),
    };
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Distinct Objective-C class names per build tree (see RavetObjcNames.h):
    // FNV-1a of OUT_DIR, which differs between an app and any plugin it hosts.
    let hash = out
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    let suffix = format!("-DRAVET_OBJC_SUFFIX=cargo_{hash:016x}");
    run(Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang++",
            suffix.as_str(),
            "-std=c++17",
            "-fobjc-arc",
            "-mmacosx-version-min=12.0",
            "-arch",
            arch,
            "-c",
            path("RavetWebView.mm").as_str(),
            "-o",
        ])
        .arg(out.join("webview.o")));
    run(Command::new("xcrun")
        .args([
            "--sdk",
            "macosx",
            "clang++",
            "-std=c++17",
            "-fobjc-arc",
            "-mmacosx-version-min=12.0",
            "-arch",
            arch,
            "-c",
            "native/StandaloneWindow.mm",
            "-o",
        ])
        .arg(out.join("window.o")));
    for (source, object) in [
        (path("RavetFileDialog.mm"), "dialog.o"),
        (path("RavetFileDialogAbi.cpp"), "dialog-abi.o"),
    ] {
        run(Command::new("xcrun")
            .args([
                "--sdk",
                "macosx",
                "clang++",
                "-std=c++17",
                "-fobjc-arc",
                "-mmacosx-version-min=12.0",
                "-arch",
                arch,
                "-c",
                source.as_str(),
                "-o",
            ])
            .arg(out.join(object)));
    }
    run(Command::new("xcrun")
        .args(["ar", "rcs"])
        .arg(out.join("libravet_webview.a"))
        .arg(out.join("webview.o"))
        .arg(out.join("window.o"))
        .arg(out.join("dialog.o"))
        .arg(out.join("dialog-abi.o")));
    if env::var_os("CARGO_FEATURE_SYSTEM_FONTS").is_some() {
        println!("cargo:rerun-if-changed=native/SystemFonts.mm");
        println!("cargo:rerun-if-changed=native/SystemFonts.h");
        let postscript = if env::var_os("CARGO_FEATURE_POSTSCRIPT_FONTS").is_some() {
            "-DRAVET_POSTSCRIPT_FONTS=1"
        } else {
            "-DRAVET_POSTSCRIPT_FONTS=0"
        };
        run(Command::new("xcrun")
            .arg("--sdk")
            .arg("macosx")
            .arg("clang++")
            .arg(postscript)
            .args([
                "-std=c++17",
                "-fobjc-arc",
                "-fobjc-arc-exceptions",
                "-mmacosx-version-min=12.0",
                "-arch",
                arch,
                "-c",
                "native/SystemFonts.mm",
                "-o",
            ])
            .arg(out.join("fonts.o")));
        run(Command::new("xcrun")
            .args(["ar", "rcs"])
            .arg(out.join("libravet_webview.a"))
            .arg(out.join("fonts.o")));
        println!("cargo:rustc-link-lib=framework=CoreText");
    }
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=ravet_webview");
    println!("cargo:rustc-link-lib=framework=Cocoa");
    println!("cargo:rustc-link-lib=framework=WebKit");
    println!("cargo:rustc-link-lib=framework=UniformTypeIdentifiers");
    println!("cargo:rustc-link-lib=c++");
}

/// Win32/WebView2 backend. `RAVET_WEBVIEW2_SDK` names an extracted
/// Microsoft.Web.WebView2 NuGet package. MSVC builds link its
/// `WebView2LoaderStatic.lib`, so nothing ships beside the binary; GNU (MinGW)
/// builds load its x64 `WebView2Loader.dll` from beside the binary that links
/// this crate.
fn windows() {
    println!("cargo:rerun-if-env-changed=RAVET_WEBVIEW2_SDK");
    let sdk = PathBuf::from(
        env::var_os("RAVET_WEBVIEW2_SDK")
            .expect("set RAVET_WEBVIEW2_SDK to the extracted Microsoft.Web.WebView2 NuGet package"),
    );
    let include = sdk.join("build/native/include");
    assert!(
        include.join("WebView2.h").exists(),
        "RAVET_WEBVIEW2_SDK has no build/native/include/WebView2.h"
    );
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include(include)
        .include(native())
        .define("NOMINMAX", None)
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .file(native().join("RavetWebViewWindows.cpp"))
        .file("native/StandaloneWindowWindows.cpp")
        .file(native().join("RavetFileDialogWindows.cpp"))
        .file(native().join("RavetFileDialogAbi.cpp"));
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu");
    if msvc {
        build
            .flag("/EHsc")
            .flag("/utf-8")
            .define("RAVET_WEBVIEW2_STATIC_LOADER", "1");
    } else {
        build.include(native().join("mingw"));
    }
    build.compile("ravet_webview");
    if msvc {
        let architecture = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "arm64",
            Ok("x86") => "x86",
            _ => "x64",
        };
        let loader = sdk.join("build/native").join(architecture);
        assert!(
            loader.join("WebView2LoaderStatic.lib").exists(),
            "RAVET_WEBVIEW2_SDK has no build/native/{architecture}/WebView2LoaderStatic.lib"
        );
        println!("cargo:rustc-link-search=native={}", loader.display());
        println!("cargo:rustc-link-lib=static=WebView2LoaderStatic");
        println!("cargo:rustc-link-lib=advapi32");
        println!("cargo:rustc-link-lib=version");
    }
    for library in ["ole32", "user32", "shell32", "shlwapi", "uuid", "gdi32"] {
        println!("cargo:rustc-link-lib={library}");
    }
}

/// GTK 3/WebKitGTK 4.1 backend, X11 only. Set
/// `RAVET_WEB_LINUX_SOFTWARE_RENDERING=1` for WebKit's non-accelerated painting.
///
/// GTK, WebKitGTK and json-glib are compiled against but not linked: RavetGtk.cpp
/// loads them with dlopen when the first editor or window opens, so binaries
/// load where they are missing (a Flatpak host's runtime, for one).
fn linux() {
    println!("cargo:rerun-if-env-changed=RAVET_WEB_LINUX_SOFTWARE_RENDERING");
    println!("cargo:rerun-if-env-changed=NM");
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include(native())
        .flag_if_supported("-Wno-misleading-indentation")
        .flag_if_supported("-Wno-deprecated-declarations");
    for (package, version) in [("webkit2gtk-4.1", "2.40"), ("json-glib-1.0", "1.0")] {
        let library = pkg_config::Config::new()
            .atleast_version(version)
            .cargo_metadata(false)
            .probe(package)
            .unwrap_or_else(|error| panic!("{package} development files are required: {error}"));
        build.includes(&library.include_paths);
    }
    let software = env::var("RAVET_WEB_LINUX_SOFTWARE_RENDERING").is_ok_and(|v| v == "1");
    build
        .define(
            "RAVET_WEB_LINUX_SOFTWARE_RENDERING",
            if software { "1" } else { "0" },
        )
        .file(native().join("RavetGtk.cpp"))
        .file(native().join("RavetWebViewLinux.cpp"))
        .file("native/StandaloneWindowLinux.cpp")
        .file(native().join("RavetFileDialogLinux.cpp"))
        .file(native().join("RavetFileDialogAbi.cpp"))
        .compile("ravet_webview");
    println!("cargo:rustc-link-lib=dl");
    check_unlinked_gtk();
}

/// A GTK, WebKit or json-glib function called without going through RavetGtk.h
/// would stay an undefined symbol, and the binary would fail to load wherever
/// that library is missing: the failure this backend exists to prevent.
fn check_unlinked_gtk() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let archive = out.join("libravet_webview.a");
    let nm = env::var("NM").unwrap_or_else(|_| "nm".into());
    let output = match Command::new(&nm)
        .args(["--undefined-only", "--format=just-symbols"])
        .arg(&archive)
        .output()
    {
        Ok(output) if output.status.success() => output,
        _ => {
            println!(
                "cargo:warning=`{nm}` could not list {}; unlinked GTK symbols were not checked",
                archive.display()
            );
            return;
        }
    };
    let unlinked: Vec<_> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|symbol| {
            ["g_", "gdk_", "gtk_", "webkit_", "jsc_", "json_"]
                .iter()
                .any(|prefix| symbol.starts_with(prefix))
        })
        .map(str::to_owned)
        .collect();
    assert!(
        unlinked.is_empty(),
        "add these to RavetGtk.h so they load at run time: {}",
        unlinked.join(" ")
    );
}
