// Windows file dialog probe. A watcher thread finds each dialog by its title and
// presses OK or Cancel through window messages, so no person is needed. It
// shows that requests reach the common item dialog and results come back; it
// does not prove how a person sees or uses the dialogs. Runs on Windows or
// under Wine.
//
// The watcher is a thread, not a timer of the probe's UI thread, and it presses
// again every half second until the completion arrives: on Windows 11 a single
// press posted from a thread timer never closed the dialog (it stayed open), so
// a press must not depend on the dialog's modal loop or on its readiness.
#include "RavetFileDialog.h"
#include <windows.h>
#include <atomic>
#include <cstdio>
#include <string>
#include <thread>
#include <vector>
using namespace ravet::surface;
extern "C" bool ravet_web_is_main_thread() { return true; }
namespace {
std::atomic<const wchar_t*> expectedTitle{nullptr};
std::atomic<WPARAM> expectedButton{0};
std::atomic<int> presses{0};
std::atomic<bool> watching{true};
void watch() {
    while (watching) {
        const wchar_t* title = expectedTitle;
        HWND dialog = title ? FindWindowW(nullptr, title) : nullptr;
        if (dialog && IsWindowVisible(dialog) && IsWindowEnabled(dialog)) {
            PostMessageW(dialog, WM_COMMAND, expectedButton, 0);
            ++presses;
            Sleep(500);
        } else {
            Sleep(100);
        }
    }
}
void expect(const wchar_t* title, WPARAM button) {
    expectedButton = button;
    expectedTitle = title;
}
struct Outcome {
    int calls = 0;
    FileDialogStatus status = FileDialogStatus::failed;
    std::vector<std::filesystem::path> paths;
};
bool runUntil(const Outcome& outcome) {
    const DWORD deadline = GetTickCount() + 15000;
    MSG message;
    while (!outcome.calls && GetTickCount() < deadline) {
        if (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        } else {
            Sleep(5);
        }
    }
    expectedTitle = nullptr;
    return outcome.calls == 1;
}
int fail(int code, const char* what) {
    std::fprintf(stderr, "file dialog probe failed: %s\n", what);
    return code;
}
bool show(FileDialogRequest request, Outcome& outcome) {
    return showFileDialog(request, [&outcome](FileDialogStatus status, std::vector<std::filesystem::path> paths) {
        ++outcome.calls;
        outcome.status = status;
        outcome.paths = std::move(paths);
    });
}
}
int main() {
    std::thread watcher(watch);
    struct Join {
        std::thread& thread;
        ~Join() { watching = false; thread.join(); }
    } join{watcher};
    auto directory = std::filesystem::temp_directory_path() / "ravet-file-dialog-probe";
    std::error_code error;
    std::filesystem::remove_all(directory, error);
    std::filesystem::create_directories(directory);

    // Save, accepted with the suggested name in the initial folder.
    FileDialogRequest save;
    save.mode = FileDialogMode::save;
    save.title = "RAVET probe save";
    save.suggestedName = "Take 1";
    save.directory = directory;
    save.filters = {{"WAV audio", {"wav"}}, {"", {}}};
    Outcome saved;
    if (!show(save, saved)) return fail(1, "save refused");
    if (saved.calls) return fail(2, "completion ran inside show");
    expect(L"RAVET probe save", IDOK);
    if (!runUntil(saved) || saved.status != FileDialogStatus::selected || saved.paths.size() != 1)
        return fail(3, "save accept");
    if (saved.paths[0].filename() != L"Take 1.wav") {
        std::fprintf(stderr, "chose %ls\n", saved.paths[0].c_str());
        return fail(4, "save name or default extension");
    }

    // Open multiple, cancelled.
    FileDialogRequest multiple;
    multiple.mode = FileDialogMode::openMultiple;
    multiple.title = "RAVET probe open";
    multiple.directory = directory;
    multiple.filters = {{"Audio", {"wav", "aiff"}}};
    Outcome opened;
    if (!show(multiple, opened)) return fail(5, "open refused");
    expect(L"RAVET probe open", IDCANCEL);
    if (!runUntil(opened) || opened.status != FileDialogStatus::cancelled || !opened.paths.empty())
        return fail(6, "open-multiple cancel");

    // Folder, cancelled. (An OK press with nothing selected leaves Wine's
    // folder picker open, so acceptance is not automated here.)
    FileDialogRequest folder;
    folder.mode = FileDialogMode::folder;
    folder.title = "RAVET probe folder";
    folder.directory = directory;
    Outcome picked;
    if (!show(folder, picked)) return fail(7, "folder refused");
    expect(L"RAVET probe folder", IDCANCEL);
    if (!runUntil(picked) || picked.status != FileDialogStatus::cancelled) return fail(8, "folder cancel");

    // C ABI: refusal never calls back.
    int refused = 0;
    RavetFileDialogRequest bad{2, nullptr, "a\\b.wav", nullptr, nullptr, 0, nullptr};
    if (ravet_file_dialog_show(&bad, &refused, [](void* c, uint32_t, const char* const*, size_t) { ++*static_cast<int*>(c); }) != 1 || refused)
        return fail(9, "ABI refusal");
    std::filesystem::remove_all(directory, error);
    std::printf("Windows save accept, open-multiple cancel, folder cancel and ABI refusal passed (%d presses)\n", presses.load());
    return 0;
}
