#include "RavetFileDialog.h"
#include "RavetGtk.h"  // last: redirects GTK names to loaded functions
namespace ravet::surface {
namespace {
// Owned by the dialog's response handler closure. If the dialog is destroyed
// without a response (for example with its parent), it reports cancellation.
struct DialogContext {
    FileDialogResultCompletion callback;
    bool responded = false;
    ~DialogContext() {
        if (!responded && callback) callback(FileDialogStatus::cancelled, {});
    }
};
std::string caseInsensitive(const std::string& extension) {
    std::string pattern = "*.";
    for (char c : extension) {
        const char lower = (c >= 'A' && c <= 'Z') ? char(c - 'A' + 'a') : c;
        const char upper = (c >= 'a' && c <= 'z') ? char(c - 'a' + 'A') : c;
        if (lower != upper) pattern += std::string("[") + lower + upper + "]";
        else pattern += c;
    }
    return pattern;
}
}
bool showFileDialog(const FileDialogRequest& request, FileDialogResultCompletion callback) {
    if (!callback || !ravet_gtk::load(ravet_gtk::Part::gtk) || !gdk_display_get_default()) return false;
    GtkFileChooserAction action = GTK_FILE_CHOOSER_ACTION_OPEN;
    const char* accept = "Open";
    if (request.mode == FileDialogMode::save) { action = GTK_FILE_CHOOSER_ACTION_SAVE; accept = "Save"; }
    if (request.mode == FileDialogMode::folder) { action = GTK_FILE_CHOOSER_ACTION_SELECT_FOLDER; accept = "Select"; }
    const char* defaults[] = {"Open", "Open", "Save", "Select Folder"};
    const char* title = request.title.empty() ? defaults[uint32_t(request.mode)] : request.title.c_str();
    auto* parent = static_cast<GtkWindow*>(request.parent);
    auto* dialog = gtk_file_chooser_dialog_new(title, parent, action, "Cancel", GTK_RESPONSE_CANCEL, accept, GTK_RESPONSE_ACCEPT, nullptr);
    if (!dialog) return false;
    auto* chooser = GTK_FILE_CHOOSER(dialog);
    gtk_file_chooser_set_select_multiple(chooser, request.mode == FileDialogMode::openMultiple);
    gtk_file_chooser_set_create_folders(chooser, TRUE);
    if (request.mode == FileDialogMode::save) {
        gtk_file_chooser_set_do_overwrite_confirmation(chooser, TRUE);
        if (!request.suggestedName.empty()) gtk_file_chooser_set_current_name(chooser, request.suggestedName.c_str());
    }
    if (!request.directory.empty()) gtk_file_chooser_set_current_folder(chooser, request.directory.c_str());
    if (request.mode != FileDialogMode::folder) {
        bool first = true;
        for (const auto& filter : request.filters) {
            auto* native = gtk_file_filter_new();
            std::string label = filter.name;
            for (const auto& extension : filter.extensions) {
                gtk_file_filter_add_pattern(native, caseInsensitive(extension).c_str());
                if (filter.name.empty()) label += (label.empty() ? "*." : " *.") + extension;
            }
            if (filter.extensions.empty()) gtk_file_filter_add_pattern(native, "*");
            gtk_file_filter_set_name(native, label.empty() ? "All files" : label.c_str());
            gtk_file_chooser_add_filter(chooser, native);  // takes the floating reference
            if (first) gtk_file_chooser_set_filter(chooser, native);
            first = false;
        }
    }
    if (parent) gtk_window_set_modal(GTK_WINDOW(dialog), TRUE);
    auto* owned = new DialogContext{std::move(callback), false};
    g_signal_connect_data(dialog, "response", G_CALLBACK(+[](GtkDialog* dialog, gint response, gpointer context) {
        auto* state = static_cast<DialogContext*>(context);
        if (state->responded) return;
        state->responded = true;
        auto callback = std::move(state->callback);
        std::vector<std::filesystem::path> paths;
        if (response == GTK_RESPONSE_ACCEPT) {
            GSList* names = gtk_file_chooser_get_filenames(GTK_FILE_CHOOSER(dialog));
            for (GSList* item = names; item; item = item->next) {
                if (item->data) paths.emplace_back(static_cast<const char*>(item->data));
                g_free(item->data);
            }
            g_slist_free(names);
        }
        // Destroying the dialog releases this context; callback was moved out.
        gtk_widget_destroy(GTK_WIDGET(dialog));
        // The status is decided before the call: as one call's arguments,
        // `paths.empty()` and the move into the by-value parameter are
        // unordered, and GCC moved first, so every accepted dialog failed.
        const auto status = response != GTK_RESPONSE_ACCEPT ? FileDialogStatus::cancelled
            : paths.empty() ? FileDialogStatus::failed : FileDialogStatus::selected;
        if (callback) callback(status, std::move(paths));
    }), owned, +[](gpointer context, GClosure*) { delete static_cast<DialogContext*>(context); }, GConnectFlags(0));
    gtk_widget_show(dialog);
    return true;
}
}
