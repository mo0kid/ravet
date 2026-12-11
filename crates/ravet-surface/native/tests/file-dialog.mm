// Cocoa file dialog probe: panels are attached as sheets to an offscreen owned
// window and ended programmatically, so no user interaction is needed. It does
// not prove how a person sees or uses the panels.
#include "RavetFileDialog.h"
#import <Cocoa/Cocoa.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#include <iostream>
#include <string>
#include <vector>
using namespace ravet::surface;
namespace {
NSWindow* parent;
bool spin(bool (^done)(void)) {
    auto deadline = [NSDate dateWithTimeIntervalSinceNow:3];
    while (!done() && deadline.timeIntervalSinceNow > 0)
        [[NSRunLoop currentRunLoop] runMode:NSDefaultRunLoopMode beforeDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
    return done();
}
NSSavePanel* attached() {
    spin(^{ return parent.attachedSheet != nil; });
    return [parent.attachedSheet isKindOfClass:NSSavePanel.class] ? (NSSavePanel*)parent.attachedSheet : nil;
}
struct Abi {
    int calls = 0;
    uint32_t status = 99;
    std::vector<std::string> paths;
};
void abiDone(void* context, uint32_t status, const char* const* paths, size_t count) {
    auto* abi = static_cast<Abi*>(context);
    ++abi->calls;
    abi->status = status;
    for (size_t i = 0; i < count; ++i) abi->paths.push_back(paths[i]);
}
int fail(int code, const char* what) {
    std::cerr << "file dialog probe failed: " << what << "\n";
    return code;
}
}
int main() {
    @autoreleasepool {
        [NSApplication sharedApplication];
        parent = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 200, 100)
            styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
        // Original single-file API: cancellation reaches the callback once.
        int completions = 0;
        bool cancelled = false;
        if (!openFile({"RAVET test", "key", (__bridge void*)parent}, [&](std::filesystem::path path) {
                ++completions;
                cancelled = path.empty();
            })) return fail(1, "openFile refused");
        NSSavePanel* sheet = attached();
        if (!sheet) return fail(2, "no open sheet");
        if (completions) return fail(3, "completion ran before the sheet ended");
        [parent endSheet:sheet returnCode:NSModalResponseCancel];
        if (!spin(^{ return completions != 0; }) || completions != 1 || !cancelled) return fail(3, "open cancel");

        // Open multiple: configuration of the panel.
        FileDialogRequest multiple;
        multiple.mode = FileDialogMode::openMultiple;
        multiple.title = "Pick takes";
        multiple.filters = {{"Audio", {"wav", "aiff"}}, {"Custom", {"ravetfixture"}}};
        multiple.parent = (__bridge void*)parent;
        FileDialogStatus status = FileDialogStatus::selected;
        int calls = 0;
        if (!showFileDialog(multiple, [&](FileDialogStatus s, std::vector<std::filesystem::path>) { status = s; ++calls; }))
            return fail(4, "multiple refused");
        auto* open = (NSOpenPanel*)attached();
        if (![open isKindOfClass:NSOpenPanel.class] || !open.allowsMultipleSelection || open.canChooseDirectories
            || !open.canChooseFiles || open.allowedContentTypes.count != 3 || ![open.title isEqualToString:@"Pick takes"])
            return fail(5, "multiple panel configuration");
        if (![open.allowedContentTypes containsObject:[UTType typeWithFilenameExtension:@"wav"]])
            return fail(5, "wav type missing");
        [parent endSheet:open returnCode:NSModalResponseCancel];
        if (!spin(^{ return calls != 0; }) || calls != 1 || status != FileDialogStatus::cancelled) return fail(6, "multiple cancel");

        // Folder: directories only, no file types.
        FileDialogRequest folder;
        folder.mode = FileDialogMode::folder;
        folder.directory = std::filesystem::temp_directory_path();
        folder.parent = (__bridge void*)parent;
        calls = 0;
        if (!showFileDialog(folder, [&](FileDialogStatus s, std::vector<std::filesystem::path>) { status = s; ++calls; }))
            return fail(7, "folder refused");
        open = (NSOpenPanel*)attached();
        if (![open isKindOfClass:NSOpenPanel.class] || !open.canChooseDirectories || open.canChooseFiles || open.allowsMultipleSelection)
            return fail(8, "folder panel configuration");
        [parent endSheet:open returnCode:NSModalResponseCancel];
        if (!spin(^{ return calls != 0; }) || calls != 1 || status != FileDialogStatus::cancelled) return fail(9, "folder cancel");

        // Save through the C ABI: suggested name and directory reach the panel,
        // and accepting it returns that path.
        NSString* tmp = [NSTemporaryDirectory() stringByResolvingSymlinksInPath];
        std::string directory = tmp.UTF8String;
        const char* extensions[] = {"wav"};
        RavetFileFilter filter{"WAV audio", extensions, 1};
        RavetFileDialogRequest save{2, "Export", "Take 1.wav", directory.c_str(), &filter, 1, (__bridge void*)parent};
        Abi abi;
        if (ravet_file_dialog_show(&save, &abi, abiDone) != 0) return fail(10, "ABI save refused");
        NSSavePanel* savePanel = attached();
        if (!savePanel || [savePanel isKindOfClass:NSOpenPanel.class] || ![savePanel.nameFieldStringValue isEqualToString:@"Take 1.wav"]
            || ![savePanel.directoryURL.path.stringByResolvingSymlinksInPath isEqualToString:tmp] || savePanel.allowsOtherFileTypes)
            return fail(11, "save panel configuration");
        if (abi.calls) return fail(12, "ABI completion ran early");
        [parent endSheet:savePanel returnCode:NSModalResponseOK];
        if (!spin(^{ return abi.calls != 0; }) || abi.calls != 1 || abi.status != 0 || abi.paths.size() != 1)
            return fail(13, "save accept");
        auto chosen = std::filesystem::path(abi.paths[0]);
        if (chosen.filename() != "Take 1.wav") return fail(14, "save path name");

        // ABI refusals never call back.
        __block Abi refused;
        RavetFileDialogRequest bad{2, nullptr, "a/b.wav", nullptr, nullptr, 0, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1) return fail(15, "slash in name accepted");
        bad = {0, nullptr, "a.wav", nullptr, nullptr, 0, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1) return fail(15, "name on open accepted");
        const char* dotted[] = {".wav"};
        RavetFileFilter dottedFilter{"", dotted, 1};
        bad = {0, nullptr, nullptr, nullptr, &dottedFilter, 1, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1) return fail(15, "dotted extension accepted");
        bad = {3, nullptr, nullptr, nullptr, &filter, 1, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1) return fail(15, "folder filter accepted");
        bad = {0, nullptr, nullptr, "relative", nullptr, 0, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1) return fail(15, "relative directory accepted");
        bad = {7, nullptr, nullptr, nullptr, nullptr, 0, nullptr};
        if (ravet_file_dialog_show(&bad, &refused, abiDone) != 1 || ravet_file_dialog_show(nullptr, &refused, abiDone) != 1)
            return fail(15, "bad mode accepted");
        __block uint32_t threaded = 99;
        __block bool finished = false;
        RavetFileDialogRequest plain{0, nullptr, nullptr, nullptr, nullptr, 0, nullptr};
        [NSThread detachNewThreadWithBlock:^{ threaded = ravet_file_dialog_show(&plain, &refused, abiDone); finished = true; }];
        if (!spin(^{ return finished; }) || threaded != 2) return fail(16, "worker thread accepted");
        if (refused.calls) return fail(17, "refusal called back");
        if (!validFileDialogExtension("tar.gz") || validFileDialogExtension("a..b") || validFileDialogExtension("w v"))
            return fail(18, "extension rule");
        std::cout << "Cocoa open, multiple, folder and save sheets, C ABI marshalling and refusals passed\n";
        return 0;
    }
}
