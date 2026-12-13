//! Shows one native file dialog attached to a hidden standalone window and
//! prints how it ended, so a driver outside the process can answer it
//! (`tools/file-dialog/drive-gtk.py` does on Linux, through AT-SPI).
//!
//! ```text
//! cargo run -p ravet-webview --example file-dialog-probe -- \
//!     save "RAVET probe save" /tmp/dir "Take 1.wav"
//! ```
//!
//! Arguments: mode (`open`, `open-multiple`, `save` or `folder`), title,
//! initial folder (absolute), and for `save` a suggested name. Open dialogs
//! get a "WAV audio" filter. Prints `SHOWN` once the dialog is requested, then
//! one `RESULT selected <path>...`, `RESULT cancelled` or `RESULT failed`
//! line, and exits non-zero if nothing completed within 60 seconds.
use ravet_webview::{
    FileDialog, FileDialogResult, FileFilter, StandaloneOptions, StandaloneWindow,
};
use std::{cell::RefCell, io::Write, rc::Rc, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [mode, title, directory, rest @ ..] = arguments.as_slice() else {
        return Err("usage: file-dialog-probe MODE TITLE DIRECTORY [SUGGESTED-NAME]".into());
    };
    let mut dialog = match mode.as_str() {
        "open" => FileDialog::open(),
        "open-multiple" => FileDialog::open_multiple(),
        "save" => FileDialog::save(),
        "folder" => FileDialog::folder(),
        other => return Err(format!("unknown mode {other}").into()),
    }
    .title(title.as_str())
    .directory(directory.as_str());
    if matches!(mode.as_str(), "open" | "open-multiple") {
        dialog = dialog.filter(FileFilter::new("WAV audio", ["wav"]));
    }
    if let Some(name) = rest.first() {
        dialog = dialog.suggested_name(name.as_str());
    }
    let window = StandaloneWindow::new(StandaloneOptions {
        title: "RAVET file dialog probe".into(),
        io_settings: false,
        hidden: true,
        ..StandaloneOptions::default()
    })?;
    let result: Rc<RefCell<Option<FileDialogResult>>> = Rc::default();
    let slot = result.clone();
    window.show_file_dialog(dialog, move |ended| *slot.borrow_mut() = Some(ended))?;
    // The completion never runs inside the call.
    assert!(result.borrow().is_none());
    println!("SHOWN");
    std::io::stdout().flush()?;
    let started = Instant::now();
    while result.borrow().is_none() {
        if started.elapsed().as_secs() >= 60 {
            return Err("the dialog did not complete within 60 seconds".into());
        }
        window.pump(0.05);
    }
    match result.take() {
        Some(FileDialogResult::Selected(paths)) => {
            let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
            println!("RESULT selected {}", paths.join(" | "));
        }
        Some(FileDialogResult::Cancelled) => println!("RESULT cancelled"),
        Some(FileDialogResult::Failed) | None => println!("RESULT failed"),
    }
    Ok(())
}
