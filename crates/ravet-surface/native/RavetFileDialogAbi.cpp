// Portable C ABI over showFileDialog: validation, copying and status mapping.
#include "RavetFileDialog.h"
#include <exception>
extern "C" bool ravet_web_is_main_thread();
namespace ravet::surface {
bool validFileDialogExtension(const std::string& extension) {
    if (extension.empty() || extension.size() > 32 || extension.front() == '.' || extension.back() == '.') return false;
    char previous = 0;
    for (char c : extension) {
        const bool word = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-' || c == '+';
        if (!word && !(c == '.' && previous != '.')) return false;
        previous = c;
    }
    return true;
}
}
namespace {
using namespace ravet::surface;
bool copyText(const char* text, size_t limit, std::string& out) {
    if (!text) return true;
    out = text;
    return out.size() <= limit;
}
bool validName(const std::string& name) {
    return name.find('/') == std::string::npos && name.find('\\') == std::string::npos && name != "." && name != "..";
}
}
extern "C" uint32_t ravet_file_dialog_show(const RavetFileDialogRequest* in, void* context, RavetFileDialogComplete complete) {
    try {
        if (!in || !complete || in->mode > 3 || in->filter_count > 64 || (in->filter_count && !in->filters)) return 1;
        if (!ravet_web_is_main_thread()) return 2;
        FileDialogRequest request;
        request.mode = static_cast<FileDialogMode>(in->mode);
        std::string directory;
        if (!copyText(in->title, 256, request.title) || !copyText(in->suggested_name, 255, request.suggestedName)
            || !copyText(in->directory, 4096, directory) || !validName(request.suggestedName)) return 1;
        if (!request.suggestedName.empty() && request.mode != FileDialogMode::save) return 1;
        if (!directory.empty()) {
            request.directory = std::filesystem::u8path(directory);
            if (!request.directory.is_absolute()) return 1;
        }
        if (request.mode != FileDialogMode::folder) {
            for (size_t i = 0; i < in->filter_count; ++i) {
                const auto& filter = in->filters[i];
                if (filter.extension_count > 64 || (filter.extension_count && !filter.extensions)) return 1;
                FileFilter copy;
                if (!copyText(filter.name, 128, copy.name)) return 1;
                for (size_t e = 0; e < filter.extension_count; ++e) {
                    if (!filter.extensions[e]) return 1;
                    std::string extension = filter.extensions[e];
                    if (!validFileDialogExtension(extension)) return 1;
                    copy.extensions.push_back(std::move(extension));
                }
                request.filters.push_back(std::move(copy));
            }
        } else if (in->filter_count) return 1;
        request.parent = in->parent;
        auto done = [context, complete](FileDialogStatus status, std::vector<std::filesystem::path> paths) {
            std::vector<std::string> text;
            if (status == FileDialogStatus::selected) {
                try {
                    for (auto& path : paths) {
                        // std::string in C++17, std::u8string in C++20: copy the bytes either way.
                        auto utf8 = path.u8string();
                        text.emplace_back(utf8.begin(), utf8.end());
                    }
                } catch (...) { text.clear(); status = FileDialogStatus::failed; }
                if (text.empty() && status == FileDialogStatus::selected) status = FileDialogStatus::failed;
            }
            std::vector<const char*> pointers;
            for (auto& item : text) pointers.push_back(item.c_str());
            complete(context, uint32_t(status), pointers.empty() ? nullptr : pointers.data(), pointers.size());
        };
        return showFileDialog(request, std::move(done)) ? 0 : 3;
    } catch (...) {
        return 3;
    }
}
