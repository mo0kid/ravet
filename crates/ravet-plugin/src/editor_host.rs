//! The product's web editor in a RAVET web view (Cocoa/WebKit on macOS,
//! Win32/WebView2 on Windows, GTK/WebKitGTK on X11 Linux), shared by the CLAP
//! GUI extension and the native table's `editor_*` functions.
//!
//! The view speaks the [editor protocol](crate::editor) through
//! [`crate::editor_bridge`].
// A standalone-only build uses the bridge, not the plug-in editor host.
#![cfg_attr(not(any(feature = "clap", feature = "native")), allow(dead_code))]
pub(crate) use crate::editor_bridge::EditorTarget;
use crate::{Editor, editor, editor_bridge::Bridge};
use ravet_webview::{Asset, Callbacks, WebView};
use std::{ffi::c_void, ptr::NonNull};

/// Largest size, as a multiple of the product's editor size, for resizable editors.
pub(crate) const MAXIMUM_SCALE: u32 = 4;

/// The size an editor accepts for a requested size: the product's size when
/// not resizable, otherwise clamped to one to [`MAXIMUM_SCALE`] times it.
pub(crate) fn adjust_size(editor: Editor<'_>, width: u32, height: u32) -> (u32, u32) {
    if !editor.resizable {
        return (editor.width, editor.height);
    }
    (
        width.clamp(editor.width, editor.width * MAXIMUM_SCALE),
        height.clamp(editor.height, editor.height * MAXIMUM_SCALE),
    )
}

/// An open editor: its web view, whether it has a parent, and its size.
pub(crate) struct EditorHost<'a> {
    view: WebView<'a>,
    attached: bool,
    size: (u32, u32),
}

impl<'a> EditorHost<'a> {
    /// Create the product's editor, hidden and unattached, at its declared
    /// size. `None` when the product has no editor, off the main thread, or
    /// when the web view cannot be created.
    pub(crate) fn create(target: impl EditorTarget + 'a) -> Option<Self> {
        let description = target.product().product();
        let editor = description.editor()?;
        let html = editor::page(editor.html);
        let assets: Vec<Asset<'static>> = description
            .editor_assets()
            .iter()
            .map(|asset| Asset {
                path: asset.path,
                mime: asset.mime,
                data: asset.data,
            })
            .collect();
        let bridge = Bridge::new(target);
        let (width, height) = (f64::from(editor.width), f64::from(editor.height));
        // Products without assets keep the inline page (no asset origin).
        let view = if assets.is_empty() {
            WebView::from_html(&html, width, height, bridge)
        } else {
            WebView::from_html_with_assets(&html, &assets, width, height, bridge)
        }
        .ok()?;
        view.set_visible(false);
        Some(Self {
            view,
            attached: false,
            size: (editor.width, editor.height),
        })
    }
    /// Attach to a host view.
    ///
    /// # Safety
    /// `parent` must be a live `NSView` (macOS), `HWND` (Windows) or X11
    /// Window ID cast to a pointer (Linux), used on the main thread, that stays
    /// alive until this editor is dropped.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn attach(&mut self, parent: NonNull<c_void>) {
        // SAFETY: forwarded from the caller's contract.
        unsafe { self.view.attach(parent) };
        self.attached = true;
    }
    #[cfg_attr(not(feature = "clap"), allow(dead_code))]
    pub(crate) fn is_attached(&self) -> bool {
        self.attached
    }
    /// Main-thread housekeeping from the host's idle or timer callback: on
    /// Linux, dispatch the web view's pending GTK work.
    pub(crate) fn idle(&self) {
        ravet_webview::pump();
    }
    pub(crate) fn set_visible(&self, visible: bool) {
        self.view.set_visible(visible);
    }
    pub(crate) fn size(&self) -> (u32, u32) {
        self.size
    }
    /// Resize to an accepted size (see [`adjust_size`]).
    pub(crate) fn set_size(&mut self, width: u32, height: u32) -> bool {
        if !self.view.set_size(f64::from(width), f64::from(height)) {
            return false;
        }
        self.size = (width, height);
        true
    }
}

/// The editor-protocol side of an editor, for a web view the caller creates
/// (the standalone runner's window).
#[cfg(feature = "standalone")]
pub(crate) fn bridge_for(target: impl EditorTarget) -> impl Callbacks {
    Bridge::new(target)
}

/// The editor-protocol side of an editor without a web view, for tests.
#[cfg(all(test, feature = "native"))]
pub(crate) fn bridge(target: impl EditorTarget) -> impl Callbacks {
    Bridge::new(target)
}

impl<T: EditorTarget> Callbacks for Bridge<T> {
    fn message(&mut self, json: &str) {
        Bridge::message(self, json);
    }
    fn snapshot(&mut self) -> Option<String> {
        Bridge::snapshot(self)
    }
}
