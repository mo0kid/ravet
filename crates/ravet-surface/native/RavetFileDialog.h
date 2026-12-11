#pragma once
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
#include <filesystem>
#include <functional>
#include <string>
#include <utility>
#include <vector>
namespace ravet::surface {
enum class FileDialogMode : uint32_t { open = 0, openMultiple = 1, save = 2, folder = 3 };
struct FileFilter {
    std::string name;                    // Label shown where the platform shows filter names.
    std::vector<std::string> extensions; // Without dots; empty allows all files.
};
struct FileDialogRequest {
    FileDialogMode mode = FileDialogMode::open;
    std::string title;                 // Empty uses the platform's default title.
    std::vector<FileFilter> filters;   // Ignored by folder dialogs.
    std::string suggestedName;         // Save dialogs only; a file name, not a path.
    std::filesystem::path directory;   // Initial folder; empty lets the platform choose.
    void* parent = nullptr;            // NSWindow / HWND / GtkWindow, or null.
};
enum class FileDialogStatus : uint32_t { selected = 0, cancelled = 1, failed = 2 };
using FileDialogResultCompletion = std::function<void(FileDialogStatus, std::vector<std::filesystem::path>)>;
// UI thread only, after native editor/toolkit initialization. On acceptance the
// callback is owned and invoked exactly once, later, from the platform's UI
// event loop and never from inside this call: Cocoa and GTK run their dialogs
// asynchronously; Windows queues the modal dialog on a zero-delay thread timer
// so it never nests inside a web view message handler. `selected` carries at
// least one path (exactly one unless the mode is openMultiple). Returns false,
// without invoking the callback, for a wrong thread, an unavailable toolkit or
// an invalid request. Callback must not throw.
bool showFileDialog(const FileDialogRequest&, FileDialogResultCompletion);

// Original single-file form, kept for C++ consumers.
struct FileDialogOptions {
    std::string title;
    std::string extension; // Single extension without dot; empty allows all files.
    void* parent = nullptr; // NSWindow / HWND / GtkWindow, or null.
};
using FileDialogCompletion = std::function<void(std::filesystem::path)>;
// As showFileDialog in open mode; the callback receives an empty path for
// cancellation or failure.
inline bool openFile(const FileDialogOptions& options, FileDialogCompletion callback) {
    if (!callback) return false;
    FileDialogRequest request;
    request.title = options.title;
    request.parent = options.parent;
    if (!options.extension.empty()) request.filters.push_back({options.extension, {options.extension}});
    return showFileDialog(request, [callback = std::move(callback)](FileDialogStatus status, std::vector<std::filesystem::path> paths) {
        callback(status == FileDialogStatus::selected && !paths.empty() ? std::move(paths.front()) : std::filesystem::path());
    });
}
// Whether an extension is accepted: 1..32 bytes of ASCII letters, digits, '_',
// '-' and '+', with single inner dots ("tar.gz"); no leading or trailing dot.
bool validFileDialogExtension(const std::string&);
}
extern "C" {
#endif
// C ABI used by ravet-webview's Rust binding. All strings are UTF-8 without NUL
// inside; nullable strings mean "not set". Everything is copied before return.
typedef struct RavetFileFilter {
    const char* name;
    const char* const* extensions;
    size_t extension_count;
} RavetFileFilter;
typedef struct RavetFileDialogRequest {
    uint32_t mode; // 0 open, 1 open multiple, 2 save, 3 folder
    const char* title;
    const char* suggested_name;
    const char* directory;
    const RavetFileFilter* filters;
    size_t filter_count;
    void* parent; // NSWindow / HWND / GtkWindow, or null.
} RavetFileDialogRequest;
// status: 0 selected (count >= 1), 1 cancelled, 2 failed. Paths are borrowed
// NUL-terminated UTF-8 for this call only.
typedef void (*RavetFileDialogComplete)(void* context, uint32_t status, const char* const* paths, size_t count);
// Returns 0 accepted (complete runs exactly once later, on the UI thread),
// 1 invalid request, 2 wrong thread, 3 toolkit unavailable. Not accepted means
// complete is never called and context stays with the caller.
uint32_t ravet_file_dialog_show(const RavetFileDialogRequest* request, void* context, RavetFileDialogComplete complete);
// Parent windows come from ravet_web_dialog_parent (embedded web view: its
// NSWindow or root HWND; null on Linux and when detached) and
// ravet_standalone_dialog_parent (NSWindow / HWND / GtkWindow).
#ifdef __cplusplus
}
#endif
