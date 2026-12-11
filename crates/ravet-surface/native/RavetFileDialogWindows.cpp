#include "RavetFileDialog.h"
#include <windows.h>
#include <shobjidl.h>
#include <map>
#include <memory>
namespace ravet::surface {
namespace {
std::wstring wide(const std::string& text) {
    if (text.empty()) return {};
    const int n = MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text.data(), int(text.size()), nullptr, 0);
    std::wstring result(n > 0 ? n : 0, 0);
    if (n > 0) MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, text.data(), int(text.size()), result.data(), n);
    return result;
}
template <class T> struct Com {
    T* p = nullptr;
    ~Com() { if (p) p->Release(); }
    T** put() { return &p; }
    T* operator->() const { return p; }
};
struct Pending {
    FileDialogRequest request;
    FileDialogResultCompletion callback;
};
// Thread timers live on the creating (UI) thread; only that thread touches this.
std::map<UINT_PTR, std::unique_ptr<Pending>>& pending() {
    static std::map<UINT_PTR, std::unique_ptr<Pending>> queue;
    return queue;
}
std::filesystem::path pathOf(IShellItem* item) {
    PWSTR name = nullptr;
    std::filesystem::path path;
    if (item && SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &name)) && name) path = name;
    CoTaskMemFree(name);
    return path;
}
FileDialogStatus run(const FileDialogRequest& request, std::vector<std::filesystem::path>& paths) {
    const bool save = request.mode == FileDialogMode::save;
    Com<IFileDialog> dialog;
    HRESULT hr = CoCreateInstance(save ? CLSID_FileSaveDialog : CLSID_FileOpenDialog, nullptr, CLSCTX_INPROC_SERVER,
        IID_IFileDialog, reinterpret_cast<void**>(dialog.put()));
    if (FAILED(hr)) return FileDialogStatus::failed;
    FILEOPENDIALOGOPTIONS options = 0;
    dialog->GetOptions(&options);
    options |= FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR;
    if (request.mode == FileDialogMode::open || request.mode == FileDialogMode::openMultiple) options |= FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST;
    if (request.mode == FileDialogMode::openMultiple) options |= FOS_ALLOWMULTISELECT;
    if (request.mode == FileDialogMode::folder) options |= FOS_PICKFOLDERS | FOS_PATHMUSTEXIST;
    if (save) options |= FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST;
    dialog->SetOptions(options);
    if (!request.title.empty()) dialog->SetTitle(wide(request.title).c_str());
    std::vector<std::wstring> names, specs;
    if (request.mode != FileDialogMode::folder && !request.filters.empty()) {
        for (const auto& filter : request.filters) {
            std::wstring spec;
            for (const auto& extension : filter.extensions) spec += (spec.empty() ? L"*." : L";*.") + wide(extension);
            if (spec.empty()) spec = L"*.*";
            names.push_back(filter.name.empty() ? spec : wide(filter.name));
            specs.push_back(spec);
        }
        std::vector<COMDLG_FILTERSPEC> table;
        for (size_t i = 0; i < specs.size(); ++i) table.push_back({names[i].c_str(), specs[i].c_str()});
        dialog->SetFileTypes(UINT(table.size()), table.data());
        dialog->SetFileTypeIndex(1);
        if (save && !request.filters.front().extensions.empty())
            dialog->SetDefaultExtension(wide(request.filters.front().extensions.front()).c_str());
    }
    if (save && !request.suggestedName.empty()) dialog->SetFileName(wide(request.suggestedName).c_str());
    if (!request.directory.empty()) {
        Com<IShellItem> folder;
        if (SUCCEEDED(SHCreateItemFromParsingName(request.directory.wstring().c_str(), nullptr, IID_IShellItem, reinterpret_cast<void**>(folder.put()))))
            dialog->SetFolder(folder.p);
    }
    HWND parent = static_cast<HWND>(request.parent);
    if (parent && !IsWindow(parent)) parent = nullptr;
    hr = dialog->Show(parent);
    if (hr == HRESULT_FROM_WIN32(ERROR_CANCELLED)) return FileDialogStatus::cancelled;
    if (FAILED(hr)) return FileDialogStatus::failed;
    if (request.mode == FileDialogMode::openMultiple) {
        Com<IFileOpenDialog> open;
        Com<IShellItemArray> items;
        if (FAILED(dialog->QueryInterface(IID_IFileOpenDialog, reinterpret_cast<void**>(open.put())))
            || FAILED(open->GetResults(items.put()))) return FileDialogStatus::failed;
        DWORD count = 0;
        items->GetCount(&count);
        for (DWORD i = 0; i < count; ++i) {
            Com<IShellItem> item;
            if (SUCCEEDED(items->GetItemAt(i, item.put()))) {
                auto path = pathOf(item.p);
                if (!path.empty()) paths.push_back(std::move(path));
            }
        }
    } else {
        Com<IShellItem> item;
        if (SUCCEEDED(dialog->GetResult(item.put()))) {
            auto path = pathOf(item.p);
            if (!path.empty()) paths.push_back(std::move(path));
        }
    }
    return paths.empty() ? FileDialogStatus::failed : FileDialogStatus::selected;
}
void CALLBACK fire(HWND, UINT, UINT_PTR id, DWORD) {
    KillTimer(nullptr, id);
    auto found = pending().find(id);
    if (found == pending().end()) return;
    auto job = std::move(found->second);
    pending().erase(found);
    std::vector<std::filesystem::path> paths;
    FileDialogStatus status = FileDialogStatus::failed;
    const HRESULT com = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    if (SUCCEEDED(com)) {
        try { status = run(job->request, paths); } catch (...) { paths.clear(); status = FileDialogStatus::failed; }
        CoUninitialize();
    }
    job->callback(status, std::move(paths));
}
}
// The modal dialog runs from a zero-delay thread timer so it never nests in the
// caller's stack (for example a WebView2 WebMessageReceived handler). Any
// standard GetMessage/DispatchMessage loop on the UI thread, including a host's
// or a nested modal loop, dispatches it.
bool showFileDialog(const FileDialogRequest& request, FileDialogResultCompletion callback) {
    if (!callback) return false;
    auto job = std::make_unique<Pending>(Pending{request, std::move(callback)});
    const UINT_PTR id = SetTimer(nullptr, 0, 0, fire);
    if (!id) return false;
    pending()[id] = std::move(job);
    return true;
}
}
