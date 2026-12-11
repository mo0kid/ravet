//! Native open, multiple-open, save and folder dialogs.
//!
//! [`FileDialog`] describes a dialog; [`FileDialog::show`] opens it without a
//! parent window, and [`crate::WebView::show_file_dialog`]
//! and [`crate::StandaloneWindow::show_file_dialog`]
//! attach it to an editor's or standalone window's native window.
//!
//! # Threading
//!
//! Dialogs are UI-thread only, like every other operation of this crate. Showing
//! one never blocks and never calls the completion from inside the call: the
//! completion runs exactly once, later, from the platform's UI event loop on the
//! same thread. macOS uses `NSOpenPanel`/`NSSavePanel` (a sheet when parented),
//! Linux a GTK 3 `GtkFileChooserDialog`, and Windows the `IFileOpenDialog` /
//! `IFileSaveDialog` common item dialogs. On Windows the modal dialog starts
//! from a zero-delay thread timer, so it does not nest inside the caller's
//! stack (for example a WebView2 message handler). The event loop must keep
//! running for the dialog to appear and complete: a host's run loop for
//! plug-in editors, [`crate::pump`] on Linux plug-in editors, or
//! [`crate::StandaloneWindow::pump`] for standalone
//! applications. A completion that is never reached (the process exits first,
//! or a parent window is destroyed with a macOS sheet still open) is dropped
//! without running when the platform releases it, or leaked if it never does.
//!
//! # Web editors
//!
//! A page can ask for a dialog by posting a JSON message through the editor
//! bridge; [`FileDialogPageRequest::parse`] recognises it and
//! [`FileDialogResult::page_reply`] formats the answer. Delivering the reply to
//! the page (normally in the next snapshot) is up to the consumer, as with any
//! other editor state. See `docs/native-editor.md` for the message shapes.
//!
//! ```no_run
//! use ravet_webview::{Callbacks, FileDialogPageRequest};
//! use std::{cell::RefCell, rc::Rc};
//!
//! struct Editor {
//!     replies: Rc<RefCell<Vec<String>>>,
//! }
//! impl Callbacks for Editor {
//!     fn message(&mut self, json: &str) {
//!         match FileDialogPageRequest::parse(json) {
//!             Some(Ok(request)) => {
//!                 let replies = self.replies.clone();
//!                 let id = request.id;
//!                 let shown = request.dialog.show(move |result| {
//!                     replies.borrow_mut().push(result.page_reply(id));
//!                 });
//!                 if let Err(error) = shown {
//!                     eprintln!("file dialog refused: {error}");
//!                 }
//!             }
//!             Some(Err(error)) => eprintln!("bad file dialog request: {error}"),
//!             None => { /* the editor's own messages */ }
//!         }
//!     }
//!     fn snapshot(&mut self) -> Option<String> {
//!         let replies = std::mem::take(&mut *self.replies.borrow_mut());
//!         Some(format!(r#"{{"fileDialogReplies":[{}]}}"#, replies.join(",")))
//!     }
//! }
//! ```
use std::path::{Path, PathBuf};

/// What a [`FileDialog`] chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileDialogMode {
    /// One existing file.
    Open,
    /// One or more existing files.
    OpenMultiple,
    /// A file name to write, which need not exist. The platform asks before
    /// replacing an existing file.
    Save,
    /// One existing folder. Filters are not allowed.
    Folder,
}

/// A named set of file name extensions.
///
/// An extension is written without its leading dot: 1 to 32 bytes of ASCII
/// letters, digits, `_`, `-` and `+`, with single inner dots (`tar.gz`). A
/// filter with no extensions allows every file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFilter {
    /// Label where the platform shows one (Windows and Linux; at most 128
    /// bytes). Empty shows the extension patterns.
    pub name: String,
    /// Extensions without dots; empty allows all files.
    pub extensions: Vec<String>,
}
impl FileFilter {
    /// A filter from a label and extensions without dots.
    pub fn new<S: Into<String>>(
        name: impl Into<String>,
        extensions: impl IntoIterator<Item = S>,
    ) -> Self {
        Self {
            name: name.into(),
            extensions: extensions.into_iter().map(Into::into).collect(),
        }
    }
}

/// Most filters per dialog.
pub const MAXIMUM_FILE_FILTERS: usize = 64;
/// Most extensions per filter.
pub const MAXIMUM_FILE_FILTER_EXTENSIONS: usize = 64;

/// A native file or folder dialog request.
///
/// ```
/// use ravet_webview::{FileDialog, FileFilter};
/// let dialog = FileDialog::save()
///     .title("Export audio")
///     .filter(FileFilter::new("WAV audio", ["wav"]))
///     .suggested_name("Take 1.wav");
/// assert!(dialog.validate().is_ok());
/// ```
///
/// Platform differences: macOS shows no filter menu, so the extensions of all
/// filters are combined into one allowed set; Windows and Linux offer each
/// filter separately with the first one selected. Windows save dialogs append
/// the first filter's first extension when the typed name has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDialog {
    mode: FileDialogMode,
    title: String,
    filters: Vec<FileFilter>,
    suggested_name: String,
    directory: Option<PathBuf>,
}
impl FileDialog {
    /// An empty request for this mode.
    pub fn new(mode: FileDialogMode) -> Self {
        Self {
            mode,
            title: String::new(),
            filters: Vec::new(),
            suggested_name: String::new(),
            directory: None,
        }
    }
    /// Choose one existing file.
    pub fn open() -> Self {
        Self::new(FileDialogMode::Open)
    }
    /// Choose one or more existing files.
    pub fn open_multiple() -> Self {
        Self::new(FileDialogMode::OpenMultiple)
    }
    /// Choose a file name to save to.
    pub fn save() -> Self {
        Self::new(FileDialogMode::Save)
    }
    /// Choose one existing folder.
    pub fn folder() -> Self {
        Self::new(FileDialogMode::Folder)
    }
    /// Window or panel title, at most 256 bytes. Empty uses the platform's.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }
    /// Add a filter. Not allowed for folder dialogs.
    pub fn filter(mut self, filter: FileFilter) -> Self {
        self.filters.push(filter);
        self
    }
    /// Initial file name of a save dialog (a name, not a path; at most 255
    /// bytes). Not allowed for other modes.
    pub fn suggested_name(mut self, name: impl Into<String>) -> Self {
        self.suggested_name = name.into();
        self
    }
    /// Initial folder: an absolute UTF-8 path of at most 4096 bytes. Without
    /// one the platform chooses (usually the last folder used).
    pub fn directory(mut self, directory: impl Into<PathBuf>) -> Self {
        self.directory = Some(directory.into());
        self
    }
    /// This request's mode.
    pub fn mode(&self) -> FileDialogMode {
        self.mode
    }
    /// The filters, in the order added.
    pub fn filters(&self) -> &[FileFilter] {
        &self.filters
    }
    /// Check the request without showing it. Showing checks it again.
    pub fn validate(&self) -> Result<(), FileDialogError> {
        let invalid = Err(FileDialogError::InvalidInput);
        if self.title.len() > 256 || self.title.contains('\0') {
            return invalid;
        }
        if !self.suggested_name.is_empty()
            && (self.mode != FileDialogMode::Save || !valid_name(&self.suggested_name))
        {
            return invalid;
        }
        if let Some(directory) = &self.directory {
            match directory.to_str() {
                Some(text)
                    if !text.is_empty()
                        && text.len() <= 4096
                        && !text.contains('\0')
                        && directory.is_absolute() => {}
                _ => return invalid,
            }
        }
        if self.filters.len() > MAXIMUM_FILE_FILTERS
            || (self.mode == FileDialogMode::Folder && !self.filters.is_empty())
        {
            return invalid;
        }
        for filter in &self.filters {
            if filter.name.len() > 128
                || filter.name.contains('\0')
                || filter.extensions.len() > MAXIMUM_FILE_FILTER_EXTENSIONS
                || !filter.extensions.iter().all(|e| valid_extension(e))
            {
                return invalid;
            }
        }
        Ok(())
    }
    /// Show the dialog without a parent window. See the [module](self)
    /// documentation for threading; `completion` runs exactly once, later, on
    /// this thread, unless an error is returned (then it is dropped unrun).
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    pub fn show(
        self,
        completion: impl FnOnce(FileDialogResult) + 'static,
    ) -> Result<(), FileDialogError> {
        native::show(self, std::ptr::null_mut(), Box::new(completion))
    }
}

/// Whether `extension` is an accepted filter extension (see [`FileFilter`]).
pub fn valid_extension(extension: &str) -> bool {
    let bytes = extension.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0] != b'.'
        && bytes[bytes.len() - 1] != b'.'
        && !extension.contains("..")
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+' | b'.'))
}
fn valid_name(name: &str) -> bool {
    name.len() <= 255 && !name.contains(['/', '\\', '\0']) && name != "." && name != ".."
}

/// How a shown dialog ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileDialogResult {
    /// The chosen paths: exactly one unless the mode was
    /// [`FileDialogMode::OpenMultiple`]. Save paths need not exist yet.
    Selected(Vec<PathBuf>),
    /// The user dismissed the dialog, or it closed with its parent.
    Cancelled,
    /// The platform reported an error after the dialog was accepted, or the
    /// chosen item had no file system path.
    Failed,
}
impl FileDialogResult {
    /// The first chosen path, if any.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Selected(paths) => paths.first().map(PathBuf::as_path),
            _ => None,
        }
    }
    /// The page reply for request `id`:
    /// `{"type":"ravet-file-dialog-result","id":ID,"status":S,"paths":[...]}`
    /// with status `selected`, `cancelled` or `failed`. A selection with a
    /// path that is not valid UTF-8 is reported as `failed`, since the page
    /// could not name it back.
    pub fn page_reply(&self, id: u64) -> String {
        let (status, paths) = match self {
            Self::Selected(paths) => match paths.iter().map(|p| p.to_str()).collect() {
                Some(paths) => ("selected", paths),
                None => ("failed", Vec::new()),
            },
            Self::Cancelled => ("cancelled", Vec::new()),
            Self::Failed => ("failed", Vec::new()),
        };
        let mut out = format!(
            r#"{{"type":"ravet-file-dialog-result","id":{id},"status":"{status}","paths":["#
        );
        for (i, path) in paths.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            json::write_string(&mut out, path);
        }
        out.push_str("]}");
        out
    }
}

/// Why a dialog was not shown. The completion is dropped without running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileDialogError {
    /// Not called on the UI thread.
    WrongThread,
    /// The request failed [`FileDialog::validate`].
    InvalidInput,
    /// The platform toolkit could not show a dialog (for example no GTK
    /// display on Linux, or a closed parent window).
    Unavailable,
}
impl std::fmt::Display for FileDialogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::WrongThread => "file dialogs must be shown on the UI thread",
            Self::InvalidInput => "invalid file dialog request",
            Self::Unavailable => "native file dialog unavailable",
        })
    }
}
impl std::error::Error for FileDialogError {}

/// A dialog requested by an editor page through its message bridge.
///
/// The page posts
/// `{"type":"ravet-file-dialog","id":7,"mode":"save","title":"Export",`
/// `"suggestedName":"take.wav","directory":"/abs/folder",`
/// `"filters":[{"name":"WAV","extensions":["wav"]}]}`.
/// `mode` is `open`, `open-multiple`, `save` or `folder`; `id` is an integer
/// from 0 to 2^53 - 1 chosen by the page; the other fields are optional. Other
/// fields are ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDialogPageRequest {
    /// The page's request id, echoed by [`FileDialogResult::page_reply`].
    pub id: u64,
    /// The validated dialog.
    pub dialog: FileDialog,
}
impl FileDialogPageRequest {
    /// `None` when `message` is not a file dialog request (its `type` is not
    /// `ravet-file-dialog`), so other messages can be handled as before;
    /// `Some(Err)` when it is one but malformed or invalid.
    pub fn parse(message: &str) -> Option<Result<Self, FileDialogError>> {
        let json::Value::Object(fields) = json::parse(message)? else {
            return None;
        };
        let field = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        match field("type") {
            Some(json::Value::String(kind)) if kind == "ravet-file-dialog" => {}
            _ => return None,
        }
        Some(Self::from_fields(&field).ok_or(FileDialogError::InvalidInput))
    }
    fn from_fields<'a>(field: &impl Fn(&str) -> Option<&'a json::Value>) -> Option<Self> {
        use json::Value;
        let id = match field("id")? {
            Value::Number(n) if *n >= 0.0 && n.fract() == 0.0 && *n <= 9_007_199_254_740_991.0 => {
                *n as u64
            }
            _ => return None,
        };
        let mode = match field("mode")? {
            Value::String(mode) => match mode.as_str() {
                "open" => FileDialogMode::Open,
                "open-multiple" => FileDialogMode::OpenMultiple,
                "save" => FileDialogMode::Save,
                "folder" => FileDialogMode::Folder,
                _ => return None,
            },
            _ => return None,
        };
        let text = |name: &str| match field(name) {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            _ => None,
        };
        let mut dialog = FileDialog::new(mode);
        if let Some(title) = text("title")? {
            dialog = dialog.title(title);
        }
        if let Some(name) = text("suggestedName")? {
            dialog = dialog.suggested_name(name);
        }
        if let Some(directory) = text("directory")? {
            dialog = dialog.directory(directory);
        }
        match field("filters") {
            None | Some(Value::Null) => {}
            Some(Value::Array(filters)) => {
                for filter in filters {
                    let Value::Object(filter) = filter else {
                        return None;
                    };
                    let get = |name: &str| filter.iter().find(|(k, _)| k == name).map(|(_, v)| v);
                    let name = match get("name") {
                        None | Some(Value::Null) => String::new(),
                        Some(Value::String(s)) => s.clone(),
                        _ => return None,
                    };
                    let extensions = match get("extensions") {
                        None | Some(Value::Null) => Vec::new(),
                        Some(Value::Array(list)) => list
                            .iter()
                            .map(|e| match e {
                                Value::String(s) => Some(s.clone()),
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>()?,
                        _ => return None,
                    };
                    dialog = dialog.filter(FileFilter { name, extensions });
                }
            }
            _ => return None,
        }
        dialog.validate().ok()?;
        Some(Self { id, dialog })
    }
}

/// Small strict JSON reader and string writer for the page bridge.
mod json {
    pub enum Value {
        Null,
        Bool(#[allow(dead_code)] bool),
        Number(f64),
        String(String),
        Array(Vec<Value>),
        Object(Vec<(String, Value)>),
    }
    /// Parse one complete value of at most 64 KiB and nesting depth 16.
    pub fn parse(text: &str) -> Option<Value> {
        if text.len() > 65_536 {
            return None;
        }
        let mut reader = Reader {
            bytes: text.as_bytes(),
            at: 0,
        };
        let value = reader.value(0)?;
        reader.space();
        (reader.at == reader.bytes.len()).then_some(value)
    }
    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }
    impl Reader<'_> {
        fn space(&mut self) {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                self.at += 1;
            }
        }
        fn peek(&self) -> Option<u8> {
            self.bytes.get(self.at).copied()
        }
        fn eat(&mut self, byte: u8) -> bool {
            self.space();
            let found = self.peek() == Some(byte);
            self.at += usize::from(found);
            found
        }
        fn literal(&mut self, word: &str, value: Value) -> Option<Value> {
            self.bytes[self.at..].starts_with(word.as_bytes()).then(|| {
                self.at += word.len();
                value
            })
        }
        fn value(&mut self, depth: usize) -> Option<Value> {
            if depth > 16 {
                return None;
            }
            self.space();
            match self.peek()? {
                b'n' => self.literal("null", Value::Null),
                b't' => self.literal("true", Value::Bool(true)),
                b'f' => self.literal("false", Value::Bool(false)),
                b'"' => self.string().map(Value::String),
                b'[' => {
                    self.at += 1;
                    let mut items = Vec::new();
                    if self.eat(b']') {
                        return Some(Value::Array(items));
                    }
                    loop {
                        items.push(self.value(depth + 1)?);
                        if self.eat(b']') {
                            return Some(Value::Array(items));
                        }
                        if !self.eat(b',') {
                            return None;
                        }
                    }
                }
                b'{' => {
                    self.at += 1;
                    let mut fields = Vec::new();
                    if self.eat(b'}') {
                        return Some(Value::Object(fields));
                    }
                    loop {
                        self.space();
                        let key = self.string()?;
                        if !self.eat(b':') {
                            return None;
                        }
                        fields.push((key, self.value(depth + 1)?));
                        if self.eat(b'}') {
                            return Some(Value::Object(fields));
                        }
                        if !self.eat(b',') {
                            return None;
                        }
                    }
                }
                _ => self.number(),
            }
        }
        fn number(&mut self) -> Option<Value> {
            let start = self.at;
            while matches!(
                self.peek(),
                Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
            ) {
                self.at += 1;
            }
            let text = std::str::from_utf8(&self.bytes[start..self.at]).ok()?;
            let first = text.bytes().next()?;
            if !(first == b'-' || first.is_ascii_digit()) {
                return None;
            }
            text.parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .map(Value::Number)
        }
        fn hex(&mut self) -> Option<u32> {
            let digits = self.bytes.get(self.at..self.at + 4)?;
            self.at += 4;
            u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
        }
        fn string(&mut self) -> Option<String> {
            if self.peek()? != b'"' {
                return None;
            }
            self.at += 1;
            let mut out = Vec::new();
            loop {
                let byte = self.peek()?;
                self.at += 1;
                match byte {
                    b'"' => return String::from_utf8(out).ok(),
                    b'\\' => {
                        let escaped = self.peek()?;
                        self.at += 1;
                        let c = match escaped {
                            b'"' => '"',
                            b'\\' => '\\',
                            b'/' => '/',
                            b'b' => '\u{8}',
                            b'f' => '\u{c}',
                            b'n' => '\n',
                            b'r' => '\r',
                            b't' => '\t',
                            b'u' => {
                                let high = self.hex()?;
                                let code = if (0xd800..0xdc00).contains(&high) {
                                    if self.bytes.get(self.at..self.at + 2) != Some(b"\\u") {
                                        return None;
                                    }
                                    self.at += 2;
                                    let low = self.hex()?;
                                    if !(0xdc00..0xe000).contains(&low) {
                                        return None;
                                    }
                                    0x10000 + ((high - 0xd800) << 10) + (low - 0xdc00)
                                } else {
                                    high
                                };
                                char::from_u32(code)?
                            }
                            _ => return None,
                        };
                        let mut buffer = [0; 4];
                        out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes());
                    }
                    0..=0x1f => return None,
                    _ => out.push(byte),
                }
            }
        }
    }
    /// Append `text` as a JSON string, escaping what a page script needs.
    pub fn write_string(out: &mut String, text: &str) {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '<' => out.push_str("\\u003c"),
                '\u{2028}' => out.push_str("\\u2028"),
                '\u{2029}' => out.push_str("\\u2029"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
#[allow(unsafe_code)]
pub(crate) mod native {
    use super::{FileDialog, FileDialogError, FileDialogMode, FileDialogResult};
    use std::{
        ffi::{CStr, CString, c_char, c_void},
        panic::{AssertUnwindSafe, catch_unwind},
        path::PathBuf,
    };
    #[repr(C)]
    struct NativeFilter {
        name: *const c_char,
        extensions: *const *const c_char,
        extension_count: usize,
    }
    #[repr(C)]
    struct NativeRequest {
        mode: u32,
        title: *const c_char,
        suggested_name: *const c_char,
        directory: *const c_char,
        filters: *const NativeFilter,
        filter_count: usize,
        parent: *mut c_void,
    }
    type Complete = extern "C" fn(*mut c_void, u32, *const *const c_char, usize);
    unsafe extern "C" {
        fn ravet_file_dialog_show(
            request: *const NativeRequest,
            context: *mut c_void,
            complete: Complete,
        ) -> u32;
    }
    pub(crate) type Completion = Box<dyn FnOnce(FileDialogResult)>;

    /// Show `dialog` with an optional native parent window (NSWindow, HWND or
    /// GtkWindow) that the caller has just obtained from a live owner.
    pub(crate) fn show(
        dialog: FileDialog,
        parent: *mut c_void,
        completion: Completion,
    ) -> Result<(), FileDialogError> {
        if !crate::is_main_thread() {
            return Err(FileDialogError::WrongThread);
        }
        dialog.validate()?;
        let invalid = |_| FileDialogError::InvalidInput;
        let optional = |text: &str| {
            (!text.is_empty())
                .then(|| CString::new(text))
                .transpose()
                .map_err(invalid)
        };
        let title = optional(&dialog.title)?;
        let suggested = optional(&dialog.suggested_name)?;
        let directory = optional(
            dialog
                .directory
                .as_ref()
                .and_then(|d| d.to_str())
                .unwrap_or(""),
        )?;
        let names = dialog
            .filters
            .iter()
            .map(|f| CString::new(f.name.as_str()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(invalid)?;
        let extensions = dialog
            .filters
            .iter()
            .map(|f| {
                f.extensions
                    .iter()
                    .map(|e| CString::new(e.as_str()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(invalid)?;
        let extension_pointers: Vec<Vec<*const c_char>> = extensions
            .iter()
            .map(|list| list.iter().map(|e| e.as_ptr()).collect())
            .collect();
        let filters: Vec<NativeFilter> = names
            .iter()
            .zip(&extension_pointers)
            .map(|(name, list)| NativeFilter {
                name: name.as_ptr(),
                extensions: list.as_ptr(),
                extension_count: list.len(),
            })
            .collect();
        let pointer =
            |text: &Option<CString>| text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
        let request = NativeRequest {
            mode: match dialog.mode {
                FileDialogMode::Open => 0,
                FileDialogMode::OpenMultiple => 1,
                FileDialogMode::Save => 2,
                FileDialogMode::Folder => 3,
            },
            title: pointer(&title),
            suggested_name: pointer(&suggested),
            directory: pointer(&directory),
            filters: filters.as_ptr(),
            filter_count: filters.len(),
            parent,
        };
        let context = Box::into_raw(Box::new(completion)).cast::<c_void>();
        // SAFETY: every pointer in `request` refers to CStrings and vectors that
        // outlive this call, and native code copies them before returning.
        // `parent` is null or a window the caller obtained from a live owner on
        // this UI thread. `context` is a uniquely owned Box handed to native
        // code, which calls `complete` with it exactly once if (and only if)
        // the request is accepted.
        let status = unsafe { ravet_file_dialog_show(&request, context, complete) };
        if status == 0 {
            return Ok(());
        }
        // SAFETY: not accepted, so native code never stored or used `context`;
        // reclaim the Box created above exactly once.
        drop(unsafe { Box::from_raw(context.cast::<Completion>()) });
        Err(match status {
            1 => FileDialogError::InvalidInput,
            2 => FileDialogError::WrongThread,
            _ => FileDialogError::Unavailable,
        })
    }

    /// Native completion: consumes the boxed Rust completion exactly once.
    pub(crate) extern "C" fn complete(
        context: *mut c_void,
        status: u32,
        paths: *const *const c_char,
        count: usize,
    ) {
        if context.is_null() {
            return;
        }
        // SAFETY: `context` is the Box leaked by `show` for an accepted request,
        // and native code calls this once per accepted request.
        let completion = unsafe { Box::from_raw(context.cast::<Completion>()) };
        let result =
            catch_unwind(|| convert(status, paths, count)).unwrap_or(FileDialogResult::Failed);
        let _ = catch_unwind(AssertUnwindSafe(move || completion(result)));
    }

    fn convert(status: u32, paths: *const *const c_char, count: usize) -> FileDialogResult {
        match status {
            0 if !paths.is_null() && count > 0 && count <= 1 << 20 => {}
            1 => return FileDialogResult::Cancelled,
            _ => return FileDialogResult::Failed,
        }
        // SAFETY: native code passes `count` path pointers valid for this call.
        let pointers = unsafe { std::slice::from_raw_parts(paths, count) };
        let mut out = Vec::with_capacity(count);
        for &pointer in pointers {
            if pointer.is_null() {
                return FileDialogResult::Failed;
            }
            // SAFETY: each non-null entry is a NUL-terminated string valid for
            // this call; its bytes are copied before returning.
            let bytes = unsafe { CStr::from_ptr(pointer) }.to_bytes();
            match path_from_bytes(bytes) {
                Some(path) if !bytes.is_empty() => out.push(path),
                _ => return FileDialogResult::Failed,
            }
        }
        FileDialogResult::Selected(out)
    }
    /// Native paths are bytes on Unix (kept as they are, even if not UTF-8)
    /// and UTF-8 converted from UTF-16 on Windows.
    fn path_from_bytes(bytes: &[u8]) -> Option<PathBuf> {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
        }
        #[cfg(not(unix))]
        {
            std::str::from_utf8(bytes).ok().map(PathBuf::from)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{cell::RefCell, rc::Rc};
        fn boxed(seen: &Rc<RefCell<Vec<FileDialogResult>>>) -> *mut c_void {
            let seen = seen.clone();
            let completion: Completion = Box::new(move |r| seen.borrow_mut().push(r));
            Box::into_raw(Box::new(completion)).cast()
        }
        #[test]
        fn completion_converts_native_results_once() {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let a = c"/tmp/a b.wav";
            let b = c"/tmp/\xc3\xa9.wav";
            let list = [a.as_ptr(), b.as_ptr()];
            complete(boxed(&seen), 0, list.as_ptr(), 2);
            complete(boxed(&seen), 1, std::ptr::null(), 0);
            complete(boxed(&seen), 2, std::ptr::null(), 0);
            complete(boxed(&seen), 0, std::ptr::null(), 0);
            let null = [std::ptr::null::<c_char>()];
            complete(boxed(&seen), 0, null.as_ptr(), 1);
            let empty = [c"".as_ptr()];
            complete(boxed(&seen), 0, empty.as_ptr(), 1);
            complete(boxed(&seen), 9, list.as_ptr(), 2);
            complete(std::ptr::null_mut(), 0, list.as_ptr(), 2);
            assert_eq!(
                *seen.borrow(),
                vec![
                    FileDialogResult::Selected(vec!["/tmp/a b.wav".into(), "/tmp/é.wav".into()]),
                    FileDialogResult::Cancelled,
                    FileDialogResult::Failed,
                    FileDialogResult::Failed,
                    FileDialogResult::Failed,
                    FileDialogResult::Failed,
                    FileDialogResult::Failed,
                ]
            );
            assert_eq!(Rc::strong_count(&seen), 1);
        }
        #[cfg(unix)]
        #[test]
        fn non_utf8_unix_paths_are_kept_as_bytes() {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let raw = c"/tmp/\xff.wav";
            let list = [raw.as_ptr()];
            complete(boxed(&seen), 0, list.as_ptr(), 1);
            let FileDialogResult::Selected(paths) = &seen.borrow()[0] else {
                panic!("expected a selection")
            };
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(paths[0].as_os_str().as_bytes(), b"/tmp/\xff.wav");
            assert_eq!(
                seen.borrow()[0].page_reply(1),
                r#"{"type":"ravet-file-dialog-result","id":1,"status":"failed","paths":[]}"#
            );
        }
        #[test]
        fn panicking_completion_is_contained() {
            let completion: Completion = Box::new(|_| panic!("fixture completion panic"));
            let context = Box::into_raw(Box::new(completion)).cast();
            complete(context, 1, std::ptr::null(), 0);
        }
        // macOS reports the Cocoa main thread; test threads are never it.
        #[cfg(target_os = "macos")]
        #[test]
        fn worker_thread_is_refused_and_completion_dropped() {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let held = seen.clone();
            assert_eq!(
                FileDialog::open().show(move |r| held.borrow_mut().push(r)),
                Err(FileDialogError::WrongThread)
            );
            assert!(seen.borrow().is_empty());
            assert_eq!(Rc::strong_count(&seen), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extensions_names_and_modes_are_validated() {
        for good in ["wav", "WAV", "tar.gz", "c++", "x_y-z", &"a".repeat(32)] {
            assert!(valid_extension(good), "{good:?}");
        }
        for bad in [
            "",
            ".wav",
            "wav.",
            "a..b",
            "*",
            "w v",
            "é",
            "a/b",
            &"a".repeat(33),
        ] {
            assert!(!valid_extension(bad), "{bad:?}");
        }
        assert!(FileDialog::open().validate().is_ok());
        assert!(
            FileDialog::open_multiple()
                .filter(FileFilter::new("Audio", ["wav", "aiff"]))
                .filter(FileFilter::new("All", Vec::<String>::new()))
                .directory(std::env::temp_dir())
                .validate()
                .is_ok()
        );
        let invalid = Err(FileDialogError::InvalidInput);
        assert_eq!(
            FileDialog::open().suggested_name("a.wav").validate(),
            invalid
        );
        assert_eq!(
            FileDialog::save().suggested_name("a/b.wav").validate(),
            invalid
        );
        assert_eq!(FileDialog::save().suggested_name("..").validate(), invalid);
        assert_eq!(
            FileDialog::save()
                .suggested_name("x".repeat(256))
                .validate(),
            invalid
        );
        assert!(
            FileDialog::save()
                .suggested_name("Take 1.wav")
                .validate()
                .is_ok()
        );
        assert_eq!(
            FileDialog::folder()
                .filter(FileFilter::new("", ["wav"]))
                .validate(),
            invalid
        );
        assert_eq!(FileDialog::open().directory("relative").validate(), invalid);
        assert_eq!(FileDialog::open().title("a\0b").validate(), invalid);
        assert_eq!(
            FileDialog::open().title("t".repeat(257)).validate(),
            invalid
        );
        let mut many = FileDialog::open();
        for _ in 0..=MAXIMUM_FILE_FILTERS {
            many = many.filter(FileFilter::new("", ["wav"]));
        }
        assert_eq!(many.validate(), invalid);
        assert_eq!(
            FileDialog::open()
                .filter(FileFilter::new(
                    "",
                    vec!["a"; MAXIMUM_FILE_FILTER_EXTENSIONS + 1]
                ))
                .validate(),
            invalid
        );
    }
    #[test]
    fn page_requests_are_recognised_parsed_and_validated() {
        assert!(FileDialogPageRequest::parse(r#"{"type":"edit","id":1}"#).is_none());
        assert!(FileDialogPageRequest::parse("not json").is_none());
        assert!(FileDialogPageRequest::parse("[1]").is_none());
        let directory = std::env::temp_dir();
        let mut message = String::from(
            r#"{"type":"ravet-file-dialog","id":42,"mode":"save","title":"Export \u00e9","suggestedName":"take.wav","filters":[{"name":"WAV","extensions":["wav"]},{"extensions":[]}],"directory":"#,
        );
        json::write_string(&mut message, directory.to_str().unwrap());
        message.push_str(r#","extra":{"nested":[true,false,null,-1.5e3]}}"#);
        let request = FileDialogPageRequest::parse(&message).unwrap().unwrap();
        assert_eq!(request.id, 42);
        assert_eq!(
            request.dialog,
            FileDialog::save()
                .title("Export é")
                .suggested_name("take.wav")
                .directory(directory)
                .filter(FileFilter::new("WAV", ["wav"]))
                .filter(FileFilter::new("", Vec::<String>::new()))
        );
        let multiple = FileDialogPageRequest::parse(
            r#"{"type":"ravet-file-dialog","id":0,"mode":"open-multiple"}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(multiple.dialog.mode(), FileDialogMode::OpenMultiple);
        for bad in [
            r#"{"type":"ravet-file-dialog","mode":"open"}"#,
            r#"{"type":"ravet-file-dialog","id":-1,"mode":"open"}"#,
            r#"{"type":"ravet-file-dialog","id":1.5,"mode":"open"}"#,
            r#"{"type":"ravet-file-dialog","id":9007199254740992,"mode":"open"}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"delete"}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"open","title":7}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"folder","filters":[{"extensions":["wav"]}]}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"open","filters":[{"extensions":[".wav"]}]}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"open","filters":{}}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"open","suggestedName":"a.wav"}"#,
            r#"{"type":"ravet-file-dialog","id":1,"mode":"open","directory":"relative"}"#,
        ] {
            assert_eq!(
                FileDialogPageRequest::parse(bad),
                Some(Err(FileDialogError::InvalidInput)),
                "{bad}"
            );
        }
    }
    #[test]
    fn json_reader_is_strict() {
        for bad in [
            "",
            "{",
            r#"{"a":1,}"#,
            r#"{"a" 1}"#,
            "[1 2]",
            r#""\x""#,
            "\"a\nb\"",
            r#""\ud800""#,
            "01x",
            "nul",
            "{} {}",
            ".5",
        ] {
            assert!(json::parse(bad).is_none(), "{bad:?}");
        }
        let deep = format!("{}{}", "[".repeat(18), "]".repeat(18));
        assert!(json::parse(&deep).is_none());
        let Some(json::Value::String(s)) = json::parse(r#""a\"\\\/\n\ud83c\udfb5""#) else {
            panic!("string")
        };
        assert_eq!(s, "a\"\\/\n🎵");
        assert!(json::parse(&format!("\"{}\"", "x".repeat(65_535))).is_none());
    }
    #[test]
    fn page_replies_escape_paths() {
        assert_eq!(
            FileDialogResult::Selected(vec!["/a/\"q\"\\<b>\n.wav".into(), "/c".into()])
                .page_reply(3),
            r#"{"type":"ravet-file-dialog-result","id":3,"status":"selected","paths":["/a/\"q\"\\\u003cb>\u000a.wav","/c"]}"#
        );
        assert_eq!(
            FileDialogResult::Cancelled.page_reply(4),
            r#"{"type":"ravet-file-dialog-result","id":4,"status":"cancelled","paths":[]}"#
        );
        assert_eq!(FileDialogResult::Failed.path(), None);
        assert_eq!(
            FileDialogResult::Selected(vec!["/x".into()]).path(),
            Some(Path::new("/x"))
        );
        // Replies parse back with the bridge's own reader.
        let reply = FileDialogResult::Selected(vec!["/\u{2028}é".into()]).page_reply(5);
        let Some(json::Value::Object(fields)) = json::parse(&reply) else {
            panic!("reply")
        };
        let Some((_, json::Value::Array(paths))) = fields.iter().find(|(k, _)| k == "paths") else {
            panic!("paths")
        };
        assert!(matches!(&paths[0], json::Value::String(p) if p == "/\u{2028}é"));
    }
}
