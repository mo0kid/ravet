# Native embedded-editor prototype

RAVET now has a Cargo-built macOS binding and an embedded CLAP gain editor.
`ravet-webview` isolates Cocoa/WebKit ownership and FFI from portable processing.
`ravet-surface/native` contains reusable C++ backends for macOS, Windows and
Linux, with native lifecycle probes. The Cargo Rust binding (`WebView`,
`StandaloneWindow`) builds all three: Cocoa/WebKit, Win32/WebView2 (set
`RAVET_WEBVIEW2_SDK` to an extracted WebView2 NuGet package; MSVC builds link
its `WebView2LoaderStatic.lib`, GNU builds ship its `WebView2Loader.dll` beside
the consuming binary) and GTK 3/WebKitGTK 4.1 (pkg-config; Linux hosts call
`ravet_webview::pump` from their UI loop). Generic plug-in exports host product
editors through it on all three platforms; see
[plug-in editors](plugin-export.md#editors) and the
[asset origin](#embedded-asset-origin). On
Windows/Linux the standalone window keeps Audio/MIDI settings in a JSON file
under the user's configuration directory, and its `snapshot` is unavailable;
the native accessibility companion is macOS only. The gain GUI example remains
macOS only. The umbrella crate does not depend on either native code or
JSON parsing. A general portable widget/layout API remains outside this increment.

## Rust ownership and build boundary

`ravet_webview::WebView::from_html` owns an embedded NSView and callback context.
Creation checks the Cocoa main thread. The type is neither Send nor Sync;
operations and destruction stay on that thread. Callback context is retained at
entry so a consumer can release its owner while a callback runs. Buffer snapshots
copy into native-owned storage before releasing that retention. Reentrant Rust
callbacks are skipped and panics are contained at the FFI boundary.

Drop invalidates the native timer, script handlers and navigation delegates,
stops loading, detaches the view, then releases callback state. Attaching to a
host view is the narrow unsafe operation: the parent must be a live NSView on the
main thread and remain valid until detach/destruction. The CLAP host supplies that
lifetime contract. The wrapper does not create an NSApplication, system window
or run loop; the embedding host must provide them.

On macOS, Cargo invokes Xcode's `xcrun clang++` and `ar`, compiles the Objective-C++
backend with ARC, and links Cocoa, WebKit and libc++. Native compilation targets
macOS 12 and arm64/x86_64 as selected by Cargo. Only the recorded macOS arm64
environment has been exercised; macOS 12 and x86_64 runtime compatibility are not
established by the compile flags. Cross-compilation from a non-macOS build host
is not provided. The crate exposes no native API on other operating systems.

The gain export's default `native-editor` Cargo feature includes this binding and
pins control-thread `serde_json` to 1.0.151 (MIT or Apache-2.0). Runtime transitive
dependencies are locked: serde_core (MIT/Apache-2.0), itoa (MIT/Apache-2.0), memchr
(MIT/Unlicense), and zmij (MIT). Their manifest licences were inspected locally.
These dependencies do not enter the portable processor graph. Build the export
with `--no-default-features` to omit its native editor and JSON dependency.
Workspace checks still build native workspace members on macOS and need Xcode.

## Gain editor and CLAP lifecycle

The macOS export advertises the CLAP GUI extension for **embedded Cocoa only**.
It creates a 480×390 logical-pixel editor, accepts resize requests through
1200×900, attaches to a host-owned NSView, and
supports hide/show and explicit destruction independently of audio processing.
Floating windows and resizing are rejected; positive scale hints are accepted
but Cocoa supplies logical scaling. Show requires an attached parent.

A self-contained HTML/CSS/JavaScript page is compiled into the library. No
repository path or separately installed assets are required. The page has a gain
slider, numeric multiplier, bypass checkbox, and stereo input/output sample peak
and RMS display. Slider input sends live values within one begin/end pointer
gesture; numeric
changes and bypass remain complete committed edits. The bounded queue reserves
end capacity and reports rejected updates. Pointer release/cancellation and blur
close the gesture; editor destruction queues end and requests a host callback.
Host automation updates unfocused controls.
Meters show the latest block without decay or peak retention; values above full
scale are capped only in the bar display, with actual dB values retained in text.

The Rust controls use [reusable attachments](parameter-attachments.md) for
metadata, canonical values and explicit gesture ownership.

The page posts `{type:"edit"|"begin"|"value"|"end", id, value}` messages. The Rust consumer validates
the bounded JSON shape and numeric fields, then uses the existing [control
bridge](editor-control.md) to queue complete edits or live gesture commands. Unknown parameters,
invalid input and queue overflow are displayed as errors; a successful value,
complete edit or new begin clears the error. End preserves an earlier failure. Requested values and coalesced meters return as JSON snapshots
on the main thread. JSON parsing, serialization and DOM work never run in audio
callbacks. A pending indicator means the host has not yet consumed all edits.

The page's CSP disallows external resources. The native navigation delegate
blocks external navigation. This is trusted packaged page code, not a sandbox
for arbitrary consumer scripts.

## Native backend contract

The C++ header retains local-file creation for existing consumers and adds
`ravet_web_create_html` with copied buffer snapshots. Every call/callback belongs
on the host UI thread (the Cocoa main thread on macOS). Windows/Linux bind their
UI-thread check to the first successful creation; the caller must choose the
correct thread. Local-file navigation stays under its asset root;
inline HTML permits `about:blank`. Callback message JSON is bounded to 65,536
bytes; inline page input is bounded to 1 MiB. Consumers of the raw C++ API own
pointer validity and callback lifetime. The Rust wrapper supplies those contracts
for its owned view and context.

No exception crosses this C ABI. `ravet_web_create`, `ravet_web_create_html` and
`ravet_web_eval` are `noexcept`, as are the backends' WebView2 handlers, window
procedures and GLib callbacks, so an allocation failure inside them terminates
the process (as a Rust allocation failure does) instead of unwinding into the
caller. Cocoa calls made off the main thread return their failure value (null,
false or no effect) rather than asserting. Page message bodies that JSON cannot
encode, such as a `Date`, are dropped. A message or snapshot callback may
destroy its own view. On Windows the `WebView2Loader.dll` loaded by the first
editor stays loaded for the rest of the process. See
[decision 0292](decisions/0292-webview-robustness-and-system-notices.md).

Opaque layer backing is configurable through finite clamped RGB values. The
WebKit under-page colour requires macOS 12. A 50 ms timer delivers validated JSON
objects/arrays through `window.ravetUpdate`. Identical strings are suppressed
after successful delivery; changed snapshots coalesce while one JavaScript
evaluation is in flight. Navigation clears the delivered snapshot. DOM updates
also avoid rewriting unchanged properties. No callback deadline or native heap
accounting is implied by this control-thread machinery.

Cocoa/WebKit and Linux/WebKitGTK disable browser context menus by default for
both local-file and inline HTML editors, including child frames and reloads.
A document-start listener cancels the `contextmenu` default action without
stopping event propagation or cancelling mouse/pointer events. Controls can
still implement right-click reset and custom menus; their `contextmenu` handlers
receive an event with `defaultPrevented` already set. This also applies to
standalone windows using the shared WebKit backend. There is currently no native
option to restore the browser menu; Windows/WebView2 retains its existing policy.
The hidden macOS context-menu probe checks synthetic DOM event cancellation,
reset/custom-handler delivery, left-click preservation and child-frame/reload
coverage for both creation paths; Linux runtime evidence for this policy is pending.

On macOS, editor web views accept the activating mouse press. A drag that begins
in an inactive editor window reaches the page on that first press, without a
separate click to focus it. The native AppKit first-mouse probe checks begin,
change and end delivery while another owned window is key. Host-specific
window routing still needs actual DAW validation. This probe briefly shows two
owned windows and requires an interactive Cocoa desktop session.

### Keyboard focus

Some hosts keep key status for their own shortcuts and do not make a plug-in
window key when it is clicked; Pro Tools does this. On macOS the web view
therefore watches which element has focus. When a text field (text-like
`<input>`, `<textarea>` or `contenteditable`) gains focus, it makes its window
key and itself first responder; when the field loses focus or is removed, it
gives key status back to the window that had it, if it took it. If the window
cannot become key, typing without the Command key is forwarded to the web view
while the field has focus; Command-key shortcuts stay with the host, and a
click in another window or switching applications blurs the field. Buttons,
knobs and other controls never take key status. Where the window is already
key, as in Logic and Live, nothing changes. Pages need no code for this. The
`ravet-web-keyboard-focus` probe checks the three cases with real AppKit
windows; it is not a DAW run. A host that consumes key events before AppKit
event monitors run cannot be helped this way. See
[decision 0286](decisions/0286-editor-keyboard-focus.md).

## Run the probes

Build the default bundle, then exercise the editor with a real Cocoa main loop:

```sh
python3 scripts/bundle-clap.py
cargo run -p ravet-editor-smoke --locked -- "target/clap/release/RAVET Gain.clap" target/editor.png
```

Use the bundler's printed path when `CARGO_TARGET_DIR` differs. The optional PNG
argument captures the rendered page. The probe uses a hidden host window and
loads only trusted RAVET bundles. It checks three create/attach/show/edit/gesture/
automation/meter/hide/destroy cycles, visible protocol errors, and further audio
processing after GUI destruction. Main-loop WebKit startup can be asynchronous;
run this native probe separately from other WebKit startup probes.

### Capture editor screenshots

The `capture` example opens the first plug-in in any trusted built CLAP bundle,
embeds its editor at the editor's own size in a hidden Cocoa parent, waits for
the page to receive product info and writes a WebKit PNG. An optional page
script, which must return `true`, sets values before the snapshot. The README
images were made this way:

```sh
python3 scripts/bundle-clap.py --plugin delay
python3 scripts/bundle-clap.py --plugin generic
cargo run -p ravet-editor-smoke --example capture --locked -- \
  "target/clap/release/RAVET Delay.clap" media/screenshots/delay-editor.png \
  "ravetPlugin.set('time',375);ravetPlugin.set('feedback',42);ravetPlugin.set('tone',6500);ravetPlugin.set('mix',30);ravetPlugin.set('ping_pong',1);ravetPlugin.set('division',4);true"
cargo run -p ravet-editor-smoke --example capture --locked -- \
  "target/clap/release/RAVET Gain Generic.clap" media/screenshots/gain-editor.png \
  "ravetPlugin.set('gain',1.4);true"
```

Snapshots are taken at the display's backing scale (2x on Retina). Capture runs
no audio and checks no host behaviour; it is a documentation tool, not a probe.

The original local-file C++ lifecycle probe remains available:

```sh
cmake -S crates/ravet-surface/native -B target/web-editor -DRAVET_WEB_EDITOR_TESTS=ON
cmake --build target/web-editor --parallel 4
ctest --test-dir target/web-editor --output-on-failure
```

Rust tests additionally cover wrong-thread creation, snapshot buffer bounds,
reentrant callback rejection, and copying before callback context destruction.
[Work status](WORK_STATUS.md) records executed results and an observed initial
concurrent-startup timeout. Native/main-loop and development-host evidence does
not establish broad DAW compatibility, native allocation behavior or real-time
deadlines. Separate [REAPER validation](host-validation.md) covers the tested
macOS gain editor session, controls, meters and FX-chain resize paths.
Windows/Linux evidence and requirements are described below.

## Windows and Linux C++ backends

The CMake library selects Cocoa/WebKit on macOS, Win32/WebView2 on Windows,
and GTK3/WebKitGTK 4.1 on Linux. None adds native dependencies to portable DSP.
See [decision 0014](decisions/0014-cross-platform-native-web.md). Consumers must
build their own format wrappers; this framework does not acquire VST3/AAX SDKs
or package proprietary products.

Windows parents are HWNDs. Build with `RAVET_WEBVIEW2_SDK` pointing at an
extracted official `Microsoft.Web.WebView2` NuGet package. Cargo MSVC builds of
`ravet-webview` link the package's `WebView2LoaderStatic.lib` (with `advapi32`
and `version`), so nothing ships beside the binary; the CMake library and GNU
(MinGW) builds load `WebView2Loader.dll` from beside the module that contains
the backend, and the caller packages that DLL. Either way retain the SDK's
LICENSE/NOTICE and redistribution obligations. The backend checks for
an installed WebView2 Runtime before returning a view. Browser/controller
creation then completes asynchronously through the host's STA message loop.
Attach immediately, keep the UI loop running, and keep context alive until
explicit destruction. The loader and runtime are native Microsoft dependencies;
no browser runtime is bundled by RAVET. The SDK 1.0.3650.58 backend cross-compiles with MinGW x64 and has run on
Windows 11 24H2 (WebView2 156) in a standalone window and in REAPER 7.82 as VST3
and CLAP editors. `NavigateToString` reaches the navigation filter as one
`data:text/html` URI, which the backend admits once per inline page. Set
`RAVET_WEB_DEBUG=<file>` to append runtime, environment, controller, navigation
and asset events to that file.

Once a backend has created a view it pins its own module
(`GET_MODULE_HANDLE_EX_FLAG_PIN` on Windows, `RTLD_NODELETE` on Linux).
WebView2 and GLib can deliver completion handlers, destroy notifications and
scheme requests after the last view is destroyed; a host that unloads the
plug-in library at that point (REAPER does with CLAP libraries on Linux, which
crashed in GLib before this) would otherwise call into unmapped code. A pinned
module stays loaded until the process exits.

Linux parents are X11 Window IDs cast to `void*`, including XWayland windows.
The parent need not be an XEmbed socket. The editor is a GtkPlug created for
the parent window; XEmbed leaves mapping the plug to its embedder, so the
backend maps the plug's window itself after showing it. REAPER 7.82 gives
plug-ins a plain child X window of its floating FX window (no XEmbed), and the
Delay editor was viewable, painted and interactive there in CLAP, VST3 and LV2
(see [work status](WORK_STATUS.md)). XEmbed focus messages are not emulated.
The backend selects X11 if it initializes GTK. It rejects an already initialized
Wayland GTK display; such hosts need an X11 GTK context, for example by launching
with `GDK_BACKEND=x11`. Native Wayland parenting is not provided. Dependencies
are GTK3, `webkit2gtk-4.1` >=2.40 and JSON-GLib, linked dynamically through
pkg-config. On Arch, the runtime WebKit package is `webkit2gtk-4.1`; distribution
package managers supply the dependent GTK/JSON libraries and their licences.

The web widget expands to fill the editor's allocation. On systems where
WebKit's accelerated DMA-BUF/GBM path fails to paint, build with
`-DRAVET_WEB_LINUX_SOFTWARE_RENDERING=ON` to use WebKit's non-accelerated
painting policy for these views. This CMake option defaults to `OFF` in the
framework, leaves the host's other views untouched and does not change the
browser sandbox. Software painting can change UI CPU cost; it does not change
DSP. The native paint probe checks actual GTK-rendered pixels and saves
`ravet-web-paint.png` in the test build directory, independently of JavaScript
message/DOM checks. It requires the web view to fill its host socket exactly;
the socket may differ from the requested 320x180 by up to two pixels, because a
compositor with fractional output scaling can round the toplevel size. See [WebKit's graphics architecture](https://docs.webkit.org/Ports/WebKitGTK%20and%20WPE%20WebKit/Graphics.html).

When a loaded SWELL host owns GDK event routing, the backend requests GTK via
its `SWELL_ExtendedAPI("LOAD_GTK")` capability before creating widgets. This
preserves the host dispatcher instead of replacing it with GTK's dispatcher.
Host libraries loaded locally are also detected. If that capability is absent
or fails, editor creation returns null; the consumer must handle this failure.
REAPER introduced this loader in 7.82. Earlier REAPER versions are therefore
outside this editor path. This requirement does not establish DAW support.

Detach, visibility changes and destruction trap X errors: hosts such as REAPER
destroy the parent window before detaching the editor, and GDK would otherwise
abort the process on the resulting BadWindow. With NVIDIA's driver under
XWayland, WebKit's DMA-BUF/GBM path painted nothing in REAPER 7.82;
`RAVET_WEB_LINUX_SOFTWARE_RENDERING=1` at build time fixed it.

Linux hosts call `ravet_web_pump()` on the UI thread, typically every 10 ms.
It dispatches at most 32 ready GLib iterations per call. A VST3 consumer can
register an `ITimerHandler` through the host's `IRunLoop`; a host without a UI
loop must decline attachment. The pump is a no-op on Windows/macOS. All callback
and object ownership obligations remain outside the audio thread. The editor's
50 ms snapshot timer is separate from this host pump interval.

Build and run the local-file probe on Linux with an X11 display:

```sh
cmake -S crates/ravet-surface/native -B target/web-linux -DRAVET_WEB_EDITOR_TESTS=ON
cmake --build target/web-linux --parallel 4
GDK_BACKEND=x11 ctest --test-dir target/web-linux --output-on-failure
```

`ravet-web-assets` (all three platforms) checks the
[asset origin](#embedded-asset-origin), and on Linux attaches the editor to a
plain X11 child window (not a socket) and checks that the plug is reparented,
viewable at the editor size and follows a resize.

The portable probe checks malformed snapshot rejection, identical snapshot
suppression, changed updates, viewport dimensions, restricted navigation, hide/show, reattachment,
three teardown cycles, callback-triggered destruction and no later callbacks.
It passed on Ubuntu 24.04 arm64 and x64 under local virtualization/emulation.
Those environments are not Omarchy/DAW evidence. For a root-only container probe,
WebKit sandboxing had to be disabled for that isolated test process; production
builds retain the default WebKit sandbox and require no such setting.

## Embedded asset origin

`ravet_web_create_assets` (Rust: `WebView::from_html_with_assets` with
`ravet_webview::Asset`) loads the page as `index.html` from a local origin that
also serves the caller's assets from memory, so editors can ship images,
fonts, scripts and styles of any size without inlining them into the 1 MiB page
or chunking them through 64 KiB snapshots:

| Platform | Origin | Mechanism |
|---|---|---|
| macOS | `ravet://editor/` | `WKURLSchemeHandler` on the view's configuration |
| Linux | `ravet-<id>://editor/` | WebKitGTK URI scheme on the default context; one scheme per loaded binary, because schemes are process-wide; registered secure and CORS-enabled |
| Windows | `https://editor.ravet.invalid/` | `WebResourceRequested` filter on a reserved `.invalid` host, answered before any network request |

Pages use relative URLs, so the origin does not matter to them. Only GET is
answered; unknown paths get 404; navigation stays inside the origin. The view
copies paths and content types; asset data must stay valid until the view is
destroyed (normally static data in the binary) and is copied once per request.
Limits: 4,096 assets, 64 MiB each, 256 MiB in total, paths of at most 512 bytes
from ASCII letters, digits and `._-/` without `.`, `..` or empty segments;
`index.html` is reserved. Snapshots and page messages keep their 64 KiB limit;
the origin is for static assets. `ravet-web-assets` loads a 1.5 MiB script, a
stylesheet and an SVG image, fetches an asset and a missing path, and checks
snapshot delivery, on each platform. Plug-in products declare assets with
`EditorAsset` ([plug-in editors](plugin-export.md#editor-assets)).

## Native file dialogs

`ravet_webview::FileDialog` opens native open, multiple-open, save and folder
dialogs ([decision 0306](decisions/0306-file-dialogs.md)). Build a request, then
show it unparented with `FileDialog::show`, on a standalone window with
`StandaloneWindow::show_file_dialog`, or on an embedded editor's window with
`WebView::show_file_dialog`:

```rust,ignore
use ravet_webview::{FileDialog, FileDialogResult, FileFilter};
window.show_file_dialog(
    FileDialog::save()
        .title("Export audio")
        .filter(FileFilter::new("WAV audio", ["wav"]))
        .suggested_name("Take 1.wav"),
    |result| {
        if let FileDialogResult::Selected(paths) = result {
            // write paths[0]
        }
    },
)?;
```

| Platform | Dialog | Parent |
|---|---|---|
| macOS | `NSOpenPanel` / `NSSavePanel` | a sheet on the window; unparented panels are free-standing |
| Windows | `IFileOpenDialog` / `IFileSaveDialog` | owned modal dialog on the root window |
| Linux | GTK 3 `GtkFileChooserDialog` | transient modal on a standalone window; embedded editors are unparented |

Threading: UI thread only. `show` never blocks and never calls the completion
from inside the call. The completion runs exactly once, later, from the UI
event loop, with `Selected` (one path, or one or more for `OpenMultiple`),
`Cancelled` or `Failed`. Keep the loop running: a host's run loop, `pump()` for
Linux plug-in editors, or `StandaloneWindow::pump`. On Windows the modal dialog
starts from a zero-delay thread timer, so it never nests inside a WebView2
message handler. On macOS, closing the parent window ends its sheet as
`Cancelled`; AppKit refuses a user close while a sheet is attached. Refusals
(`WrongThread`, `InvalidInput`, `Unavailable`) drop the completion unrun.

Requests: titles up to 256 bytes; up to 64 filters of up to 64 extensions,
written without dots (ASCII letters, digits, `_-+` and inner dots such as
`tar.gz`); a suggested name only for save dialogs; an absolute UTF-8 initial
folder; no filters for folder dialogs. macOS has no filter menu, so all
filters' extensions form one allowed set; Windows and Linux list each filter
and select the first. Windows save dialogs add the first extension when the
typed name has none. Linux matches extensions case-insensitively. Paths are
returned as the platform gives them (non-UTF-8 Linux names are kept).

### From an editor page

A page asks through its normal message bridge, and the consumer's `Callbacks`
recognise the request with `FileDialogPageRequest::parse` (other messages
return `None` and pass through):

```json
{"type":"ravet-file-dialog","id":7,"mode":"save","title":"Export",
 "suggestedName":"take.wav","directory":"/absolute/folder",
 "filters":[{"name":"WAV","extensions":["wav"]}]}
```

`mode` is `open`, `open-multiple`, `save` or `folder`; `id` is an integer the
page chooses (0 to 2^53 - 1). `FileDialogResult::page_reply(id)` formats the
answer, which the consumer delivers like any other state, normally in its next
snapshot:

```json
{"type":"ravet-file-dialog-result","id":7,"status":"selected","paths":["/absolute/folder/take.wav"]}
```

`status` is `selected`, `cancelled` or `failed`; a selection containing a path
that is not UTF-8 is reported as `failed`. A page cannot open a dialog by itself
and learns only the paths the user chose. The `ravet_webview::file_dialog` Rustdoc
has a complete `Callbacks` example.

### C++ and C

`RavetFileDialog.h` declares the same dialogs for native code:
`ravet::surface::showFileDialog` (C++), the original single-file `openFile`,
and the `ravet_file_dialog_show` C ABI that the Rust binding uses. They are
built into `ravet-webview` and the CMake `ravet-web-editor` library. Product
file types, titles and import policy remain consumer-supplied.

Evidence ([work status](WORK_STATUS.md#file-dialogs)): on macOS arm64 the
`ravet-file-dialog` CMake probe and the standalone-window section of
`scripts/check-window-lifecycle.py` attach each kind of panel as a sheet and end
it programmatically, including accepting a save panel. On Arch Linux x86_64
(GTK 3.24.52, Hyprland with XWayland), `tools/file-dialog/drive-gtk.py` runs
the `file-dialog-probe` example of `ravet-webview` and answers each GTK dialog
through AT-SPI accessibility actions: a save dialog accepted with its suggested
name, an open dialog with a file selected and accepted, an open-multiple dialog
cancelled and a folder dialog accepted return the expected results. The first
run found that every accepted Linux dialog reported `Failed` in GCC builds;
fixed ([work status](WORK_STATUS.md#host-evidence-0-2-0-linux)). Nobody has
clicked through the dialogs by hand, and the Windows dialogs have not been
shown on Windows itself.

## Rust-owned native C ABI

`ravet-webview/include/RavetWebEditor.h` exposes the macOS `ravet_editor_*` ABI
for native consumers linking a Rust static library that retains `ravet-webview`
(via `ravet_webview::link()`). The public gain-native example offers opt-in
`native-editor` for this linkage; its default remains DSP-only. The generic ABI
owns the existing Rust WebView, without product parameter/state or format policy.
Format consumers provide their own controller mappings. The optional
[VST3 gain editor](vst3.md) consumes this ABI; the optional [AUv2 Cocoa editor](audio-unit.md) consumes its embedded view.
AAX mapping remains separate.

Create from trusted UTF-8 HTML bytes (1..1 MiB, no NUL) with positive dimensions up to 16384
logical pixels and caller-owned callbacks. A nullable release callback consumes
foreign context once on every creation failure or after native teardown and the
last entered callback returns. Without release, the caller retains borrowed
context through that lifetime. Messages are borrowed bounded UTF-8 JSON bytes;
snapshots fill up to 65536 bytes and return a byte count without requiring NUL.
Empty/malformed/over-capacity snapshots are skipped. Foreign callbacks must not
throw; nested Rust callback entry is skipped. Asynchronous message/snapshot
callbacks can destroy their owner, with context release deferred to return.

Status codes are 0 success, 1 invalid input, 2 wrong thread, 3 native/panic failure.
Every operation belongs on the Cocoa main thread, with a live unique handle and
valid NSView parent. Wrong-thread destruction retains the handle for main-thread
retry. Accepted destruction consumes it even if a destructor panic returns 3;
never reuse a consumed handle. Null destruction is a no-op. The host supplies its
AppKit/run loop/window; no native I/O or processing thread is selected.

Build and run the actual public-header probe:

```sh
CARGO_BUILD_JOBS=2 cargo build -p ravet-gain-native --release --features native-editor --locked
cmake -S tools/native-validation -B target/native-editor-abi -DRAVET_GAIN_LIBRARY="$PWD/target/release/libravet_gain_native.a" -DRAVET_VALIDATE_WEB_EDITOR=ON
cmake --build target/native-editor-abi -j2
ctest --test-dir target/native-editor-abi --output-on-failure
```

On macOS 27.0.1 arm64, the compiled C++ client passes three create/attach/snapshot/
edit/hide/show/resize/detach/destroy cycles, wrong-thread creation/operation/
destruction retention, and both callback self-destruction paths. Release occurs
exactly once after callback return; subsequent polling produces no callbacks.
Rust fixtures cover snapshot bounds/UTF-8/NUL and failure ownership. This does not
establish other-platform, assistive-tech or DAW editor support. See
[decision 0076](decisions/0076-native-editor-abi.md).

The public gain reference additionally provides a UI-only
`ravet_gain_editor_meter_snapshot` codec in `RavetGainEditor.h`. It validates
twelve host-delivered normalized peak/RMS/diagnostic values and emits four
readings for local AccessibleMeter controls. This allocates on the UI thread;
it never reads a live DSP handle. Legacy gain-only snapshot remains available.
Native VST3 output-parameter delivery is described in [the format guide](vst3.md).

Hosted native graphs expose guarded main-thread editor creation through their
retained control. The separately owned audio node may run, while exclusive
editor borrowing prevents control retirement until GUI destruction. Core
callbacks can be serviced once per consumer main tick through the guard.
See [the hosting guide](plugin-hosting.md#main-owned-editors-for-hosted-graph-nodes)
and [decision 0116](decisions/0116-hosted-graph-editor-ownership.md).

## Default standalone Audio/MIDI settings

`ravet-webview::StandaloneWindow` supplies a main-thread macOS application window,
parent-borrowed `StandaloneEditor`, event pumping and a standard **Audio / MIDI…**
title-bar button. `StandaloneOptions::default().io_settings` is true. Every
standalone UI project should use this default; set `io_settings: false` explicitly
when a project needs to omit it. Embedded plug-in `WebView` editors keep their
host's device routing. Headless DSP/CLI fixtures do not create windows.

The embedded standalone page follows native window content resizing. Native
fixtures check actual browser viewport dimensions before testing layout bounds.
Set `StandaloneOptions::lock_aspect_ratio: true` to preserve the initial content
width/height ratio during native user resizing. The default is false, allowing
other applications to choose their layout policy. Programmatic `set_size` fits
the largest matching rectangle inside a request when locked; native user-resize
minima do not guarantee clamping a programmatic request. The synth/effect examples
enable the lock and
uniformly scale their entire design canvas, while the standard popup retains
its own native-size layout.

Products on the generic export layer declare their editor's size rule once, on
`ravet_plugin::Editor`: resizable or not, a minimum size, and whether resizing
keeps the declared aspect ratio
([decision 0313](decisions/0313-value-labels-and-editor-size.md)). The generic
standalone runner turns it into this window's content constraints (within
320 × 240 to 4096 × 4096) and `lock_aspect_ratio`; embedded plug-in editors
apply the same rule through each format's sizing calls, as listed in
[Editors](plugin-export.md#editors). A page that should fill any size still
needs a responsive layout: hosts may impose a size the rule would not choose.

`StandaloneWindow::content_size()` measures the owned content view in logical
points, returning finite positive width/height or `None`. Sample after pumping
rather than treating a size request as measured extent; native aspect fitting and
rounding may change it, while small programmatic requests can remain undersized.
This read uses the existing main-thread owner without
resizing or emitting callbacks. The [grid workspace](grid-layout.md) consumes
measured sizes with explicit Rust row/column tracks and ordinary labelled HTML,
retains one latest snapshot until WebKit's viewport agrees, and preserves the
default popup. Its explicit hidden-window fixture validates actual dimensions;
no audio/MIDI devices are opened.

`ContentConstraints` adds a portable finite min/max value and free/aspect size
resolver. The existing standalone owner installs it explicitly with
`set_content_constraints(Some(policy))`, immediately fits current content, and
rejects synchronous resize/policy reentry. `None` restores captured native user
bounds without another size request. The [constraint guide](window-constraints.md)
distinguishes native property/programmatic measurements from human drag and
documents the exact-window fixture. The default window policy remains absent;
the interactive grid workspace opts in. Windows and Linux windows take the same
policy; equal bounds make a fixed-size window there too, without a resize
border or maximize button
([fixed-size windows](window-constraints.md#fixed-size-windows)).

On macOS, copied `StandaloneWindowState` distinguishes a hidden live window from
monotonic close admission. `request_close()` uses the exact owned native action
with veto and synchronous reentry handling; borrowed editors remain alive until
dropped before the parent. The [window lifecycle guide](window-lifecycle.md)
documents notification-phase flags, retired-operation admission and an owned
window validation command. It introduces no implicit showing or global focus.

```rust,ignore
let window = ravet_webview::StandaloneWindow::new(
    ravet_webview::StandaloneOptions {
        title: "My RAVET instrument".into(),
        ..Default::default() // includes the standard settings popup
    },
)?;
let editor = window.embed(&trusted_html, callbacks)?;
editor.set_visible(true);
while window.pump(0.01) {}
drop(editor); // the parent window borrow prevents early window destruction
```

The default popup and semantic theme are injected before exactly one `</body>` in trusted local
HTML. The page must permit inline scripts/styles, stay within the 1 MiB document
bound and reserve the popup's DOM IDs (including `io-settings`, `audio-output`,
`audio-input`, `sample-rate`, `buffer-size`, `midi-inputs`, `midi-outputs`, `use-actual-rate`,
`start` and `stop`).
It wraps an existing inline `window.ravetUpdate` function after the page scripts.
Consumers must define that function before their closing body tag. An optional
`window.ravetSettingsWillOpen` hook can release on-screen notes before the dialog
opens. Escape, the close button and clicking outside close the modal popup.

The callback snapshot supplies this control-thread schema alongside application
state (`running` boolean and `status` string):

```json
{
  "running": false,
  "status": "Ready",
  "io": {
    "audio": true, "input": true, "midi": true,
    "outputs": [{"id":"device-id", "name":"Output", "channels":2,
      "rates":[44100,48000], "default_rate":48000, "nominal_rate":48000, "buffers":[64,128,256,512]}],
    "inputs": [{"id":"input-id", "name":"Input", "channels":2}],
    "midis": [{"id":"midi-id", "name":"Keyboard"}],
    "midi_outputs": [{"id":"midi-out-id", "name":"Synth"}],
    "note": "Stop audio to change audio settings; MIDI changes apply at once."
  }
}
```

Input/MIDI rows hide when unavailable or explicitly disabled by the consumer;
the MIDI output row appears only when the consumer lists `midi_outputs`.
Channel checklists group adjacent channels into pairs, with a mono final channel
when needed. MIDI inputs are independently selectable and initially unchecked.
Output rate options and buffer labels come from the consumer's supported-device
inventory; milliseconds are `1000 * frames / rate`, not measured latency. The
first device must be chosen explicitly when no saved available selection exists. New device selection resets its channel
selection to the first pair and its current `nominal_rate` (or `default_rate`
for older consumers), even when the old device's selected rate is supported.
Saved explicit rate preferences still restore when supported. Consumers should
populate `nominal_rate` from `ravet_device::device_nominal_sample_rate` and include
it in the supported `rates` list when applicable. Buffer zero means device default.

The popup sends JSON actions through the ordinary `Callbacks::message` bridge:
`{"type":"action","action":"refresh"}` and `stop`, or `start` with `output`,
`input` (empty string means no input device), `sample_rate`,
`buffer_size`, `output_pairs`, `input_pairs`, `midis` and `midi_outputs`. Pair arrays contain
zero-based first-channel indices such as `[0,2]`; MIDI IDs remain strings.
Device controls disable while running; a successful start closes the popup.
When the consumer's state also has `"live_midi": true`, the MIDI input and
output lists stay enabled while running, and each change sends
`{"type":"action","action":"midi","midis":[...],"midi_outputs":[...]}` (the
whole new selection) without stopping audio. The generic standalone runner
sets it; consumers without the field keep MIDI locked while running.
Failed starts retain it and show the consumer's status.
A consumer may additionally supply a top-level snapshot field:

```json
{ "sample_rate_mismatch": {
  "direction": "output", "device": "device-id", "requested": 48000, "actual": 96000
} }
```

The popup shows both rates for the currently selected exact device. For an output
(or an input sharing the selected output's ID), **Use device rate** selects and
saves `actual` without starting audio. The button is disabled when that rate is
absent from the advertised supported options. An independent input mismatch
shows its actual rate without changing output settings; the consumer selects
that input's nominal rate on retry. Equal-rate timeouts are still displayed.
Clear the signal on stop/new start, and keep it while the failed start is visible.
Running or old-device signals do not offer a rate change. The interactive examples
publish this field from the typed opening errors and prepare fresh DSP on Start.

The consumer validates
all messages and owns enumeration, configuration, opening, stopping and routing;
the window does not open devices or grant device permissions. Synthetic/demo
sources belong to the application UI, not the device-input selector.

The standard popup saves device IDs, active channel pairs, sample rate, buffer
size and MIDI inputs when its selections change. Native macOS preferences use
the `org.ravet.standalone.settings` suite and the window title as a stable key;
windows with the same title share these settings. A versioned JSON selection
is bounded to 8 KiB. Only available exact device/MIDI IDs are restored; missing
devices are left unselected. Unsupported rate/buffer values are not inserted
into the current device's supported options. Restore never starts audio.
Hidden fixtures use process-local memory and do not write user preferences.
Explicit `io_settings: false` omits persistence along with the popup/button.
`window.ravetStartAudio()` starts with the current selections, or opens settings
when an output has not been selected, allowing an application Start/Stop button.

The [standalone runner](plugin-export.md#standalone-runner) implements this
contract for any plug-in product. The [interactive examples](examples.md)
implement it themselves using CPAL and
bounded MIDI/control queues. Their hidden fixture checks native title-bar
activation, default injection, full opt-out, popup/channel/rate/buffer/MIDI
controls and all four example tabs without opening devices. The implementation
is currently macOS 12+ with Xcode command-line tools. This is a standalone window
prototype, not broader desktop/runtime or screen-reader support evidence.

## Explicit custom-content native semantics

The opt-in [native semantic companion](native-semantics.md) publishes checked copied
button/slider/static-text nodes on the original macOS editor owner. Complete native
getters/actions and shared Rust/WebKit acknowledgement are available; system AX
client discovery and screenreader validation remain separate. None preserves normal
WebKit traversal and the title-bar Audio/MIDI popup remains independent.
