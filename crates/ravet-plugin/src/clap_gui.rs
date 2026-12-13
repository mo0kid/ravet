//! The CLAP GUI extension: the product's web editor ([`EditorHost`]) embedded
//! in the host's Cocoa view (macOS), win32 window (Windows) or X11 window
//! (Linux). On Linux the editor registers a 10 ms host timer (timer-support)
//! while it exists, to dispatch the web view's GTK work.
use crate::{
    ResolvedProduct,
    clap::{ClapMain, ClapShared},
    editor_host::{EditorHost, EditorTarget},
    export::{Edit, EditQueue, ParameterCache},
};
use clack_extensions::{gui::*, params::HostParams};
use clack_plugin::prelude::*;
use std::ptr::NonNull;

pub(crate) type GuiState<'a> = EditorHost<'a>;

/// The CLAP side of an editor: queued edits ask the host to flush them.
struct ClapTarget<'a> {
    shared: &'a ClapShared,
    host: HostMainThreadHandle<'a>,
    params: Option<HostParams>,
}

impl EditorTarget for ClapTarget<'_> {
    fn product(&self) -> &ResolvedProduct<'static> {
        self.shared.product()
    }
    fn parameters(&self) -> &ParameterCache {
        self.shared.parameters()
    }
    fn edit_queue(&self) -> &EditQueue {
        self.shared.edit_queue()
    }
    fn editor_session(&self) -> Option<Box<dyn crate::EditorSession>> {
        self.shared.editor_session()
    }
    fn queued(&self, _: &[Edit]) {
        ClapMain::request_flush(&self.host, self.params);
    }
}

fn gui_size((width, height): (u32, u32)) -> GuiSize {
    GuiSize { width, height }
}

/// The embedded window API of this platform.
const PLATFORM_API: GuiApiType<'static> = if cfg!(target_os = "macos") {
    GuiApiType::COCOA
} else if cfg!(target_os = "windows") {
    GuiApiType::WIN32
} else {
    GuiApiType::X11
};

/// The host's parent window as a web view parent, if it has this platform's API.
fn parent(window: &Window) -> Option<NonNull<std::ffi::c_void>> {
    #[cfg(target_os = "macos")]
    let raw = window.as_cocoa_nsview();
    #[cfg(target_os = "windows")]
    let raw = window.as_win32_hwnd();
    // X11 Window IDs travel as pointer-sized integers.
    #[cfg(target_os = "linux")]
    let raw = window
        .as_x11_handle()
        .map(|id| std::ptr::without_provenance_mut(id as usize));
    raw.and_then(NonNull::new)
}

#[cfg(target_os = "linux")]
impl clack_extensions::timer::PluginTimerImpl for ClapMain<'_> {
    fn on_timer(&self, timer: clack_extensions::timer::TimerId) {
        if self.timer().get() == Some(timer)
            && let Ok(state) = self.gui().try_borrow()
            && let Some(state) = state.as_ref()
        {
            state.idle();
        }
    }
}

impl ClapMain<'_> {
    /// Start the Linux pump timer (no-op elsewhere or without timer-support).
    fn start_timer(&self) {
        #[cfg(target_os = "linux")]
        if self.timer().get().is_none()
            && let Some(timer) = self
                .host()
                .get_extension::<clack_extensions::timer::HostTimer>()
            && let Ok(id) = timer.register_timer(self.host(), 10)
        {
            self.timer().set(Some(id));
        }
    }
    fn stop_timer(&self) {
        #[cfg(target_os = "linux")]
        if let Some(id) = self.timer().take()
            && let Some(timer) = self
                .host()
                .get_extension::<clack_extensions::timer::HostTimer>()
        {
            let _ = timer.unregister_timer(self.host(), id);
        }
    }
}

impl PluginGuiImpl for ClapMain<'_> {
    fn is_api_supported(&self, configuration: GuiConfiguration) -> bool {
        configuration.api_type == PLATFORM_API && !configuration.is_floating
    }
    fn get_preferred_api(&self) -> Option<GuiConfiguration<'_>> {
        Some(GuiConfiguration {
            api_type: PLATFORM_API,
            is_floating: false,
        })
    }
    fn create(&self, configuration: GuiConfiguration) -> Result<(), PluginError> {
        if !self.is_api_supported(configuration) || self.gui().borrow().is_some() {
            return Err(PluginError::Message(
                "unsupported or already created editor",
            ));
        }
        let target = ClapTarget {
            shared: self.shared(),
            host: *self.host(),
            params: self.host_params(),
        };
        let editor = EditorHost::create(target).ok_or(PluginError::Message(
            "no editor, editor creation failed or wrong thread",
        ))?;
        *self.gui().borrow_mut() = Some(editor);
        self.start_timer();
        Ok(())
    }
    fn destroy(&self) {
        self.stop_timer();
        let editor = self.gui().borrow_mut().take();
        drop(editor);
    }
    fn set_scale(&self, scale: f64) -> Result<(), PluginError> {
        if scale.is_finite() && scale > 0.0 {
            Ok(())
        } else {
            Err(PluginError::Message("invalid editor scale"))
        }
    }
    fn get_size(&self) -> Option<GuiSize> {
        self.gui()
            .borrow()
            .as_ref()
            .map(|state| gui_size(state.size()))
    }
    fn can_resize(&self) -> bool {
        self.shared()
            .product()
            .product()
            .editor()
            .is_some_and(|editor| editor.resizable)
    }
    fn get_resize_hints(&self) -> Option<GuiResizeHints> {
        let editor = self.shared().product().product().editor()?;
        Some(GuiResizeHints {
            can_resize_horizontally: editor.resizable,
            can_resize_vertically: editor.resizable,
            strategy: if editor.resizable && editor.keep_aspect_ratio {
                AspectRatioStrategy::Preserve {
                    width: editor.width,
                    height: editor.height,
                }
            } else {
                AspectRatioStrategy::Disregard
            },
        })
    }
    fn adjust_size(&self, size: GuiSize) -> Option<GuiSize> {
        let editor = self.shared().product().product().editor()?;
        Some(gui_size(editor.constrain(size.width, size.height)))
    }
    /// Accepts any size in the editor's range, also one that does not keep
    /// its aspect ratio: hosts should call `adjust_size` first, and a host
    /// that imposes a size still gets a working editor.
    fn set_size(&self, size: GuiSize) -> Result<(), PluginError> {
        let editor = self
            .shared()
            .product()
            .product()
            .editor()
            .ok_or(PluginError::Message("no editor"))?;
        if !editor.accepts(size.width, size.height) {
            return Err(PluginError::Message("editor size out of range"));
        }
        let mut state = self.gui().borrow_mut();
        let state = state
            .as_mut()
            .ok_or(PluginError::Message("editor not created"))?;
        if !state.set_size(size.width, size.height) {
            return Err(PluginError::Message("editor resize failed"));
        }
        Ok(())
    }
    fn set_parent(&self, window: Window) -> Result<(), PluginError> {
        let parent = parent(&window).ok_or(PluginError::Message(
            "editor requires a parent window of the platform's API",
        ))?;
        let mut state = self.gui().borrow_mut();
        let state = state
            .as_mut()
            .ok_or(PluginError::Message("editor not created"))?;
        // SAFETY: the CLAP GUI contract requires the host to supply a live
        // window of the negotiated API on the main thread and keep it alive
        // until the editor is destroyed.
        #[allow(unsafe_code)]
        unsafe {
            state.attach(parent);
        }
        Ok(())
    }
    fn set_transient(&self, _: Window) -> Result<(), PluginError> {
        Err(PluginError::Message("floating editors are not supported"))
    }
    fn show(&self) -> Result<(), PluginError> {
        let state = self.gui().borrow();
        let state = state
            .as_ref()
            .filter(|state| state.is_attached())
            .ok_or(PluginError::Message("editor has no parent"))?;
        state.set_visible(true);
        Ok(())
    }
    fn hide(&self) -> Result<(), PluginError> {
        let state = self.gui().borrow();
        let state = state
            .as_ref()
            .ok_or(PluginError::Message("editor not created"))?;
        state.set_visible(false);
        Ok(())
    }
}
