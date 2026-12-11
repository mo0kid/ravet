#include "RavetFileDialog.h"
#import <Cocoa/Cocoa.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
namespace ravet::surface {
namespace {
NSString* text(const std::string& value) { return value.empty() ? nil : [NSString stringWithUTF8String:value.c_str()]; }
}
// NSSavePanel and NSOpenPanel have no filter menu without an accessory view, so
// every filter's extensions are combined into one allowed set. An extension
// without a registered type is allowed through a dynamic UTType.
bool showFileDialog(const FileDialogRequest& request, FileDialogResultCompletion callback) {
    if (![NSThread isMainThread] || !callback) return false;
    const bool save = request.mode == FileDialogMode::save;
    NSSavePanel* panel = save ? [NSSavePanel savePanel] : [NSOpenPanel openPanel];
    if (!panel) return false;
    if (NSString* title = text(request.title)) { panel.title = title; panel.message = title; }
    panel.canCreateDirectories = YES;
    if (!save) {
        auto* open = (NSOpenPanel*)panel;
        const bool folder = request.mode == FileDialogMode::folder;
        open.allowsMultipleSelection = request.mode == FileDialogMode::openMultiple;
        open.canChooseDirectories = folder;
        open.canChooseFiles = !folder;
        open.resolvesAliases = YES;
    }
    if (request.mode != FileDialogMode::folder) {
        NSMutableArray<UTType*>* types = [NSMutableArray array];
        bool all = request.filters.empty();
        for (const auto& filter : request.filters) {
            if (filter.extensions.empty()) all = true;
            for (const auto& extension : filter.extensions) {
                NSString* name = text(extension);
                if (!name) return false;
                UTType* type = [UTType typeWithFilenameExtension:name];
                if (!type) type = [UTType typeWithFilenameExtension:name conformingToType:UTTypeData];
                if (!type) return false;
                [types addObject:type];
            }
        }
        if (!all && types.count) panel.allowedContentTypes = types;
        if (save && !all && types.count) panel.allowsOtherFileTypes = NO;
    }
    if (save) {
        if (NSString* name = text(request.suggestedName)) panel.nameFieldStringValue = name;
    }
    if (!request.directory.empty()) {
        if (NSString* path = text(request.directory.u8string())) panel.directoryURL = [NSURL fileURLWithPath:path isDirectory:YES];
    }
    auto shared = std::make_shared<FileDialogResultCompletion>(std::move(callback));
    NSWindow* parent = (__bridge NSWindow*)request.parent;
    // A sheet whose parent closes would otherwise never complete: end it as
    // cancelled when the parent is about to close.
    __block id observer = nil;
    void (^completion)(NSModalResponse) = ^(NSModalResponse response) {
        if (observer) [NSNotificationCenter.defaultCenter removeObserver:observer];
        observer = nil;
        std::vector<std::filesystem::path> paths;
        if (response == NSModalResponseOK) {
            NSArray<NSURL*>* urls = save ? (panel.URL ? @[panel.URL] : @[]) : ((NSOpenPanel*)panel).URLs;
            for (NSURL* url in urls)
                if (url.fileURL && url.path.UTF8String) paths.push_back(std::filesystem::u8path(url.path.UTF8String));
        }
        auto status = response != NSModalResponseOK ? FileDialogStatus::cancelled
            : paths.empty() ? FileDialogStatus::failed : FileDialogStatus::selected;
        auto call = std::move(*shared);
        *shared = nullptr;
        if (call) call(status, std::move(paths));
    };
    if (parent) {
        observer = [NSNotificationCenter.defaultCenter addObserverForName:NSWindowWillCloseNotification object:parent queue:nil
            usingBlock:^(NSNotification*) { if (panel.sheetParent == parent) [parent endSheet:panel returnCode:NSModalResponseCancel]; }];
        [panel beginSheetModalForWindow:parent completionHandler:completion];
    } else {
        [panel beginWithCompletionHandler:completion];
    }
    return true;
}
}
