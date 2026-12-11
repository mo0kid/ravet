# 0306: Native file dialogs with a Rust binding

**Date:** 11 December 2026  
**Status:** Prototype in `ravet-webview` (Rust API) and `ravet-surface/native`
(platform code). Evidence ([work status](../WORK_STATUS.md#file-dialogs)):
macOS arm64 programmatic sheet fixtures; a Windows probe built with mingw-w64
and run under Wine; the Linux dialog type-checked only. Not run on Windows or
Linux, and nobody has clicked through the dialogs on any platform.

## Context

The [0.2.0 plan](../releases/0.2.0.md#3-standalone-runner-carried-over-from-010)
asks for save, folder and multiple-selection file dialogs with Rust bindings.
RAVET had one C++ open-file chooser (`ravet::surface::openFile`) with an owned
completion, built only into the CMake editor library, with no Rust binding.
Standalone applications and web editors that import or export files had to
write their own platform code.

## Decision

- **The Rust API lives in `ravet-webview`.** That crate already builds the
  native editor code for Cargo, owns the UI-thread rules, and has the windows a
  dialog attaches to. `FileDialog` is a builder (`open`, `open_multiple`,
  `save`, `folder`, `title`, `filter`, `suggested_name`, `directory`), shown by
  `FileDialog::show` (unparented), `StandaloneWindow::show_file_dialog` or
  `WebView::show_file_dialog`. `ravet-surface` stays free of native builds.
- **Asynchronous everywhere, completion exactly once.** Showing never blocks and
  never calls back from inside the call; an accepted request calls its
  `FnOnce(FileDialogResult)` once, later, on the UI thread with `Selected`,
  `Cancelled` or `Failed`. Refusals return `WrongThread`, `InvalidInput` or
  `Unavailable` and drop the completion unrun. This matches the editor code,
  where page messages and snapshots are UI-thread callbacks and nothing waits.
- **Windows defers its modal dialog.** The common item dialogs
  (`IFileOpenDialog`/`IFileSaveDialog`) are modal. They start from a zero-delay
  thread timer instead of inside the call, so a request made from a WebView2
  `WebMessageReceived` handler does not run a nested modal loop inside it, and
  the completion is never synchronous on any platform. The timer is dispatched
  by any standard message loop on the thread, including a host's.
- **macOS uses sheets and ends them with their window.** A parented panel is a
  sheet. A sheet whose window closes would never complete, so the panel ends as
  cancelled on the parent's will-close notification.
- **Linux embedded editors are unparented.** They live in a `GtkPlug` inside a
  host's X11 window, which a GTK dialog cannot be transient for. Standalone
  windows parent normally. The added GTK functions load at run time through
  `RavetGtk.h` like the rest.
- **Filters are extensions only.** Extensions without dots from a small
  character set, so the same request means the same thing on each platform and
  cannot inject patterns. macOS has no filter menu without an accessory view;
  its allowed set is the union of all filters, which this decision accepts
  rather than adding a custom accessory view.
- **The page bridge is a parser and a formatter, not a channel.** A page asks
  with a `{"type":"ravet-file-dialog",...}` message through its existing bridge;
  `FileDialogPageRequest::parse` validates it and `FileDialogResult::page_reply`
  formats the answer. Delivering the reply stays with the consumer's snapshot,
  because the editor has no other push channel and the consumer already owns
  what the page sees. The parser is a small strict JSON reader inside the crate,
  so `ravet-webview` gains no dependency.
- **One C ABI under the Rust binding.** `ravet_file_dialog_show` validates and
  copies a plain C request and reports a status; the Rust side owns the boxed
  completion and reclaims it when a request is refused. C++ consumers keep
  `openFile` (now a wrapper) and gain `showFileDialog`. On Windows `openFile`
  now completes after it returns, as on the other platforms, rather than
  before.

## Consequences

- Consumers get one API for the four dialog kinds in standalone applications
  and editors. A page can request a dialog but cannot choose a path itself.
- A completion that is never reached (the process exits first, or a Linux or
  Windows parent goes away in a way the toolkit does not report) is leaked, not
  run. Documented in the module.
- Platform differences remain visible: macOS combines filters; Windows adds the
  first extension to typed save names; Linux matches extensions
  case-insensitively.
- Not done: XDG desktop portals (`GtkFileChooserNative`) for sandboxed Linux
  hosts, custom accessory views, and Wayland-native parenting.
