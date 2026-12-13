#pragma once
/*
 * RAVET generic plug-in table, version 1 (decision 0281, 0.1.0 export layer).
 *
 * A product crate calls ravet_plugin::export_plugin!(MyPlugin). Besides the CLAP
 * entry, the macro exports `ravet_plugin_v1`, which returns this table. The
 * VST3, AUv2, AAX and LV2 adapters are written once against it, so any RAVET
 * product exports to every format without product-specific C++.
 *
 * Everything a format needs comes from here: product identity and per-format IDs,
 * layouts and auxiliary buses, parameters (metadata, text, normalization),
 * the versioned state envelope (with the product's migrate/import hooks), the
 * shared parameter cache, editor edits destined for the host, the processor
 * (already wrapped in the product's automation/bypass policies and denormal
 * flushing), and the web editor (opened by RAVET inside a host-provided native
 * view).
 *
 * Threads and ownership
 *  - "MAIN": the host's main/UI thread. "AUDIO": the thread that owns
 *    processing. Functions not marked may be called from any thread.
 *  - One instance per plug-in instance. create/destroy/prepare/deactivate/
 *    save_state/load_state/editor_* are MAIN; process/reset are AUDIO.
 *    prepare/deactivate require that processing has stopped.
 *  - process and reset never allocate, lock or block.
 *  - All strings are NUL-terminated UTF-8 owned by the library and valid for the
 *    library's lifetime, unless stated otherwise.
 *
 * Return codes: 0 success, 1 rejected (invalid argument or state), 2 the
 * product panicked; the instance is then faulted until the next prepare:
 * process, reset and timing return 2 (process silences its outputs) until a
 * successful prepare, which recreates the processor. Parameter, state and
 * editor functions keep working.
 */
#include <stddef.h>
#include <stdint.h>
#include "RavetNativeEvent.h"
#include "RavetNativeTransport.h"
#include "RavetNativeProcessor.h"

#ifdef __cplusplus
extern "C" {
#endif

enum { RAVET_PLUGIN_VERSION_1 = 1 };

/* The product's internal processing precision (RavetPluginProductV1::precision).
   The processor runs at this precision whatever the host's buffers are:
   process converts f32 host samples and process64 f64 host samples while
   copying them (f32 widens exactly; f64 narrows to the nearest float, so
   values beyond the float range become infinities). */
enum RavetPluginPrecisionV1 {
    RAVET_PLUGIN_PRECISION_F32 = 0,  /* f32 only: f64 host buffers are rejected */
    RAVET_PLUGIN_PRECISION_F64 = 1,  /* f64 for every host precision */
    RAVET_PLUGIN_PRECISION_BOTH = 2  /* the host's precision */
};

/* What the product's processor receives on its note input (decision 0302).
   Conversion happens inside the table: adapters pass the host's events as
   they arrive. */
enum RavetPluginNoteModelV1 {
    RAVET_PLUGIN_NOTE_MODEL_MIDI1 = 0,      /* MIDI 1 short messages (default) */
    RAVET_PLUGIN_NOTE_MODEL_EXPRESSIVE = 1, /* notes with IDs and per-note expressions */
    RAVET_PLUGIN_NOTE_MODEL_MIDI2 = 2       /* MIDI 2.0 channel voice UMP */
};

/* The product's note model and MPE zones (0.2.0). Adapters use it to offer
   per-note data to the host: VST3 note IDs and note expressions, the AUv2 MPE
   property and MIDI event lists. Member counts are 0..15 (both zones together
   at most 14); bend ranges are semitones, 0..96.
   sysex: 1 when the product carries SysEx. Adapters then pass host SysEx as
   RAVET_NATIVE_UMP SysEx7 packets (message type 3, group 0, two words, six
   payload bytes each, F0/F7 removed; RavetNativeSysEx.hpp splits them) and
   send the product's SysEx7 packets to the host as whole messages. */
typedef struct RavetPluginNotesV1 {
    uint32_t model;               /* RavetPluginNoteModelV1 */
    uint32_t raw_midi;            /* 1: converted originals are also delivered */
    uint32_t lower_members, upper_members;
    uint32_t member_bend_range, master_bend_range;
    uint32_t sysex;
} RavetPluginNotesV1;

/* One factory preset (0.2.0, decision 0307). Strings and the state envelope
   belong to the library and live as long as it. Names are unique, nonblank,
   at most 128 bytes; category is "" when the preset has none; tags (at most
   16, each at most 64 bytes, no commas) are NULL when tag_count is 0.
   Loading a preset is load_state with its envelope: it replaces the whole
   state, so parameters the preset does not set take their defaults. */
typedef struct RavetPluginPresetV1 {
    const char *name;
    const char *category;
    uint32_t tag_count;
    uint32_t state_length;
    const char *const *tags;
    const uint8_t *state;
} RavetPluginPresetV1;

/* The product's factory presets in the order hosts should list them (at most
   1024); presets is NULL when count is 0. */
typedef struct RavetPluginPresetsV1 {
    uint32_t count;
    uint32_t reserved;
    const RavetPluginPresetV1 *presets;
} RavetPluginPresetsV1;

/* Where an earlier version of the product, built with another framework,
   saved its state (0.2.0). Strings are "" and aax_chunk_id is 0 when absent.
   On restore, when RAVET's own key (AUv2 "RAVET", AAX chunk 'RvSt', LV2
   urn:ravet:lv2:state) is absent and the legacy key is present, adapters
   pass the legacy bytes to load_state, which hands them to the product's
   import. State is always saved under RAVET's key. */
typedef struct RavetPluginLegacyStateV1 {
    const char *au_key;           /* AUv2 ClassInfo key (CFData value) */
    const char *lv2_key;          /* LV2 state property URI (atom:Chunk value) */
    uint32_t aax_chunk_id;        /* AAX chunk ID */
    uint32_t reserved;
} RavetPluginLegacyStateV1;

/* The names of a parameter's values (0.2.0, decision 0313). name_count is 0
   for parameters whose values show as numbers; otherwise it is steps + 1 and
   the parameter has integer steps (minimum integral, maximum - minimum ==
   steps): names[i] is the text of value minimum + i. value_to_text returns
   these names and text_to_value accepts them (ignoring case), so adapters
   need the list only to declare list parameters to hosts (VST3 kIsList, LV2
   enumeration scale points). Names are nonblank, at most 64 bytes, at most
   256 per parameter and distinct ignoring case. */
typedef struct RavetPluginValueNamesV1 {
    uint32_t name_count;
    uint32_t reserved;
    const char *const *names;     /* NULL when name_count is 0 */
} RavetPluginValueNamesV1;

/* The sizes a resizable editor accepts (0.2.0, decision 0313), in the units
   of editor_open. Editors that are not resizable have minimum == maximum ==
   the product's editor size; products without an editor have zeros. With
   keep_aspect_ratio, adapters fit sizes to editor_width : editor_height. Use
   ravet_plugin_editor_constrain rather than reading this directly. */
typedef struct RavetPluginEditorSizeV1 {
    uint32_t minimum_width, minimum_height;
    uint32_t maximum_width, maximum_height;
    uint32_t keep_aspect_ratio;   /* 1: keep editor_width : editor_height */
    uint32_t reserved;
} RavetPluginEditorSizeV1;

/* Where a product's generated note events go (set_note_output). */
enum RavetPluginNoteOutputV1 {
    RAVET_PLUGIN_NOTE_OUTPUT_MIDI1 = 0,       /* RAVET_NATIVE_MIDI only (default) */
    RAVET_PLUGIN_NOTE_OUTPUT_NOTE_EVENTS = 1, /* notes with IDs, expressions, MIDI (VST3) */
    RAVET_PLUGIN_NOTE_OUTPUT_UMP = 2          /* RAVET_NATIVE_UMP (AUv2 event lists) */
};

enum RavetPluginCategoryV1 {
    RAVET_PLUGIN_EFFECT = 0,
    RAVET_PLUGIN_INSTRUMENT = 1,
    RAVET_PLUGIN_MIDI_EFFECT = 2
};

enum RavetPluginParameterFlagsV1 {
    RAVET_PLUGIN_PARAMETER_AUTOMATABLE = 1,
    RAVET_PLUGIN_PARAMETER_BYPASS = 2,
    /* Set by the processor only (meters, status); hosts cannot change it. */
    RAVET_PLUGIN_PARAMETER_READ_ONLY = 4,
    RAVET_PLUGIN_PARAMETER_HIDDEN = 8,
    RAVET_PLUGIN_PARAMETER_STEPPED = 16,
    /* 0.2.0: an ordinary (writable) parameter that the processor may also
       change itself; see take_parameter_changes. Earlier tables never set it. */
    RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE = 32
};

/* One supported main-bus layout: channel counts of the main input and output. */
typedef struct RavetPluginLayoutV1 {
    uint32_t inputs, outputs;
    /* AAX plug-in type ID for this layout. */
    uint32_t aax_type_id;
    uint32_t reserved;
} RavetPluginLayoutV1;

/* An audio bus beyond the main bus. inputs or outputs may be 0 (not both),
   each at most 64. An input-only bus is a sidechain. Names are unique within
   the product, nonblank and at most 64 bytes. */
typedef struct RavetPluginAuxiliaryBusV1 {
    const char *name;
    uint32_t inputs, outputs;
} RavetPluginAuxiliaryBusV1;

/* Product description and resolved per-format identities. */
typedef struct RavetPluginProductV1 {
    const char *name, *vendor, *version, *plugin_id, *url; /* url may be "" */
    uint32_t category;            /* RavetPluginCategoryV1 */
    uint32_t note_input;          /* 1 if the product takes notes/MIDI */
    uint32_t note_output;         /* 1 if the product emits notes/MIDI */
    uint32_t layout_count;        /* >= 1; preferred first */
    const RavetPluginLayoutV1 *layouts;
    /* Auxiliary buses, the same for every layout, in processing order. */
    uint32_t auxiliary_count;     /* 0..64 */
    const RavetPluginAuxiliaryBusV1 *auxiliaries; /* NULL when auxiliary_count is 0 */
    uint32_t parameter_count;     /* <= 1024 */
    int32_t bypass_index;         /* index of the host bypass parameter, or -1 */
    const char *clap_id;
    /* VST3 class IDs as the four 32-bit words of Steinberg's FUID. */
    uint32_t vst3_processor_cid[4], vst3_controller_cid[4];
    /* Four-character codes, big-endian packed (e.g. 'aufx'). */
    uint32_t au_type, au_subtype, au_manufacturer;
    uint32_t aax_manufacturer, aax_product;
    const char *lv2_uri;
    /* Web editor; editor_width/height are 0 when the product has no editor. */
    uint32_t editor_width, editor_height, editor_resizable;
    /* RavetPluginPrecisionV1. Zero (f32) in tables built before 0.2.0, where
       this field was reserved. */
    uint32_t precision;
} RavetPluginProductV1;

typedef struct RavetPluginParameterV1 {
    uint32_t id;                  /* permanent host ID */
    uint32_t flags;               /* RavetPluginParameterFlagsV1 */
    uint32_t scale;               /* 0 linear, 1 logarithmic */
    uint32_t steps;               /* 0 continuous, else steps+1 values */
    double minimum, maximum, default_value; /* physical */
    const char *key, *name, *unit;
} RavetPluginParameterV1;

/* An editor edit to report to the host, in order. */
enum RavetPluginEditKindV1 {
    RAVET_PLUGIN_EDIT_BEGIN = 0,
    RAVET_PLUGIN_EDIT_VALUE = 1,
    RAVET_PLUGIN_EDIT_END = 2
};
typedef struct RavetPluginEditV1 {
    uint32_t kind, index;
    double value;                 /* physical; VALUE only */
} RavetPluginEditV1;

/* Native view kinds for editor_open. */
enum RavetPluginViewKindV1 {
    RAVET_PLUGIN_VIEW_COCOA = 1,  /* NSView* */
    RAVET_PLUGIN_VIEW_WIN32 = 2,  /* HWND */
    RAVET_PLUGIN_VIEW_X11 = 3     /* X11 Window, passed as an integer */
};

typedef struct RavetPluginEntryV1 {
    uint32_t version, byte_size;
    const RavetPluginProductV1 *product;

    /* ---- Parameter metadata (pure, any thread) ---- */
    int32_t (*parameter)(uint32_t index, RavetPluginParameterV1 *out);
    /* Index for a host ID, or -1. */
    int32_t (*parameter_index)(uint32_t id);
    /* Text uses the product's formatting and unit; capacity includes the NUL.
       Text that does not fit is truncated at a character boundary, still
       NUL-terminated, and value_to_text returns 1. */
    int32_t (*value_to_text)(uint32_t index, double physical, char *text, uint32_t capacity);
    int32_t (*text_to_value)(uint32_t index, const char *text, double *physical);
    /* 0..1 mapping honouring scale and steps; results are clamped and snapped. */
    int32_t (*normalize)(uint32_t index, double physical, double *normalized);
    int32_t (*denormalize)(uint32_t index, double normalized, double *physical);

    /* ---- Instance lifetime (MAIN) ---- */
    void *(*create)(void);        /* NULL on failure */
    void (*destroy)(void *instance);

    /* ---- Parameter cache ----
       get_value and set_value: any thread, including a host's automation or
       parameter thread (both touch only lock-free shared state). set_value is a
       host-side change (not automation inside process); it updates the cache at once, so state saved afterwards
       includes it, and reaches the processor at the start of the next block.
       Values are clamped and snapped; set_value returns 1 for an unknown index
       or a nonfinite value, and get_value returns NaN for an unknown index. */
    double (*get_value)(const void *instance, uint32_t index);
    int32_t (*set_value)(void *instance, uint32_t index, double physical);

    /* ---- State (MAIN) ----
       save_state writes the versioned envelope: parameter values and the
       product instance's extra state. With data NULL it only reports the
       required size in *length; otherwise capacity must be at least that. A
       size query keeps the encoded bytes, and the next call with data returns
       exactly those bytes (a capacity too small reports the size and keeps
       them), so the two calls agree while the product runs.
       load_state accepts current and earlier envelopes and the product's import
       format; it applies all values or none (the product's extra state first),
       and the processor receives every value and a reset before its next block. */
    int32_t (*save_state)(void *instance, uint8_t *data, uint32_t capacity, uint32_t *length);
    int32_t (*load_state)(void *instance, const uint8_t *data, uint32_t length);

    /* ---- Processing ----
       prepare (MAIN): config as RavetNativeProcessorConfigV1 with bus_count
       1 + product->auxiliary_count and version
       RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count): buses[0] is one of
       product->layouts and buses[1 + i] equals auxiliaries[i] (inputs and outputs).
       process (AUDIO): bus_count equals the prepared count; bus 0 is the main
       bus, then every auxiliary bus in order, each with the prepared channel
       counts; samples are 32-bit float (process64 below takes double samples).
       The processor runs at product->precision, converting host samples where
       the precisions differ. The adapter passes every bus even when
       the host leaves one disconnected or inactive: it supplies silent inputs
       and discards that bus's outputs. Input
       events carry host automation (RAVET_NATIVE_PARAMETER_VALUE with the
       parameter's host ID and a physical value; the adapter converts normalized
       host values first; the value need not be exactly representable as float)
       and notes/MIDI. Parameter values are clamped, snapped and written to the
       cache; unknown IDs and nonfinite values are dropped. The table adds cached
       host-side changes and editor edits at offset 0 (at most 1024 events in
       total reach the processor; changes that do not fit wait for the next
       block), applies the product's automation and bypass policies, and
       flushes denormals. Output events: notes/MIDI the product generates.
       Parameter values the processor sets are not output events: they go to
       the cache (see take_parameter_changes).
       process returns the RavetNativeProcessorEntryV1 codes and fills result. */
    int32_t (*prepare)(void *instance, const RavetNativeProcessorConfigV1 *config);
    int32_t (*process)(void *instance, const RavetNativeProcessorBusV1 *buses, uint32_t bus_count,
                       uint32_t frames, const RavetNativeEventV1 *input, uint32_t input_count,
                       const RavetNativeTransportV1 *transport, RavetNativeEventV1 *output,
                       uint32_t output_capacity, RavetNativeProcessorResultV1 *result);
    int32_t (*reset)(void *instance);
    int32_t (*deactivate)(void *instance);
    /* Latency and tail of the prepared processor (MAIN or AUDIO, not during process). */
    int32_t (*timing)(void *instance, RavetNativeProcessorTimingV1 *timing);
    /* 1 when the prepared processor's latency changed since it was last read
       with timing(); the adapter then asks the host to restart (MAIN). */
    uint32_t (*latency_changed)(void *instance);

    /* ---- Editor → host edits ----
       The editor's begin/value/end edits, in order, for the adapter to report as
       host gestures and automation. Call from the thread that may report them
       (VST3: MAIN via performEdit; AU/AAX/LV2 per their rules). Returns the
       number written, at most capacity; unread edits stay queued (256 maximum). */
    uint32_t (*take_edits)(void *instance, RavetPluginEditV1 *edits, uint32_t capacity);

    /* ---- Editor view (MAIN) ----
       editor_open attaches the product's web editor to a host native view of
       the given kind and size in logical pixels (on Windows, the parent's
       physical pixels). RAVET injects the editor client and runs the editor
       protocol, including the product instance's editor session. One editor
       per instance. A view kind the platform cannot host
       returns 1: the table hosts RAVET_PLUGIN_VIEW_COCOA on macOS,
       RAVET_PLUGIN_VIEW_WIN32 (an HWND) on Windows and RAVET_PLUGIN_VIEW_X11
       (an X11 Window ID, cast to the pointer; the parent need not be an XEmbed
       socket) on Linux. Resizable editors accept sizes from their minimum
       (the product's editor size unless editor_size says otherwise) to four
       times the product's editor size: editor_open applies
       ravet_plugin_editor_constrain to its size, and editor_resize returns 1
       outside that range (it does not require the aspect ratio, which hosts
       that impose a size may not keep). Other editors keep their size. */
    int32_t (*editor_open)(void *instance, uint32_t view_kind, void *parent, uint32_t width, uint32_t height);
    int32_t (*editor_resize)(void *instance, uint32_t width, uint32_t height);
    void (*editor_close)(void *instance);
    /* Bring the editor up to date with the cache: call periodically on MAIN
       (e.g. from a 30 Hz timer) while the editor is open. The web view polls
       the cache itself; on Linux this also dispatches pending GTK work, which
       hosts that run no GLib main loop need. Nothing on macOS and Windows. */
    void (*editor_idle)(void *instance);

    /* ---- Host sample precision (0.2.0) ----
       Present when byte_size >= offsetof(RavetPluginEntryV1, process64) +
       sizeof(void *); earlier tables end at editor_idle and accept f32 only.
       prepare_precision (MAIN) is prepare with the host's buffer precision:
       host_sample_bits 32 (then use process; prepare is this call with 32) or
       64 (then use process64). 64 is rejected (1) for f32-only products; any
       other value is rejected. process64 (AUDIO) is process with double
       samples; it rejects (1, outputs silenced) unless the instance was
       prepared with 64, and process rejects unless prepared with 32. Adapters
       offering 64-bit processing to the host should do so when product->precision
       is RAVET_PLUGIN_PRECISION_F64 or RAVET_PLUGIN_PRECISION_BOTH. */
    int32_t (*prepare_precision)(void *instance, const RavetNativeProcessorConfigV1 *config,
                                 uint32_t host_sample_bits);
    int32_t (*process64)(void *instance, const RavetNativeProcessorBusV1 *buses, uint32_t bus_count,
                         uint32_t frames, const RavetNativeEventV1 *input, uint32_t input_count,
                         const RavetNativeTransportV1 *transport, RavetNativeEventV1 *output,
                         uint32_t output_capacity, RavetNativeProcessorResultV1 *result);

    /* ---- Note model (0.2.0) ----
       Present when byte_size >= offsetof(RavetPluginEntryV1, notes) +
       sizeof(void *); treat earlier tables as RAVET_PLUGIN_NOTE_MODEL_MIDI1
       without zones. Never NULL when present.
       Input: pass notes with host IDs as RAVET_NATIVE_NOTE_ON_WITH_ID /
       RAVET_NATIVE_NOTE_OFF_WITH_ID, note expressions as
       RAVET_NATIVE_NOTE_EXPRESSION, MIDI as RAVET_NATIVE_MIDI and UMP as
       RAVET_NATIVE_UMP; the table converts them to the model. Products with
       RAVET_PLUGIN_NOTE_MODEL_MIDI1 receive MIDI only, so adapters keep
       sending MIDI for them. Output: by default the table converts generated
       events to MIDI 1 (RAVET_NATIVE_MIDI), with MPE member channels for
       per-note expressions, so adapters deliver MIDI only. */
    const RavetPluginNotesV1 *notes;
    /* set_note_output (MAIN, processing stopped; present with notes): choose
       what generated events the table returns, as RavetPluginNoteOutputV1:
       MIDI1 (default); NOTE_EVENTS: RAVET_NATIVE_NOTE_ON/OFF_WITH_ID,
       RAVET_NATIVE_NOTE_EXPRESSION (pressure scoped to channel, key and ID;
       the others to the ID alone) and RAVET_NATIVE_MIDI; UMP: RAVET_NATIVE_UMP.
       It deactivates a prepared instance; prepare again before processing.
       Products with RAVET_PLUGIN_NOTE_MODEL_MIDI1 output unchanged events
       whatever the choice. Returns 1 for an unknown target. */
    int32_t (*set_note_output)(void *instance, uint32_t target);

    /* ---- Factory presets (0.2.0) ----
       Present when RAVET_PLUGIN_ENTRY_HAS(entry, presets); never NULL then
       (count may be 0). Earlier tables have no presets. Load preset i with
       load_state(instance, presets->presets[i].state,
       presets->presets[i].state_length) on MAIN. */
    const RavetPluginPresetsV1 *presets;

    /* ---- Legacy state keys (0.2.0) ----
       Present when RAVET_PLUGIN_ENTRY_HAS(entry, legacy_state); never NULL
       then. Earlier tables have no legacy keys. */
    const RavetPluginLegacyStateV1 *legacy_state;

    /* ---- Value names (0.2.0, decision 0313) ----
       Present when RAVET_PLUGIN_ENTRY_HAS(entry, value_names): one record per
       parameter, by index; NULL only when parameter_count is 0. Earlier tables
       name no values. Read through ravet_plugin_value_names. */
    const RavetPluginValueNamesV1 *value_names;

    /* ---- Editor size (0.2.0, decision 0313) ----
       Present when RAVET_PLUGIN_ENTRY_HAS(entry, editor_size); never NULL
       then. Earlier tables accept one to four times the editor size, without
       an aspect ratio. Read through ravet_plugin_editor_constrain. */
    const RavetPluginEditorSizeV1 *editor_size;
    /* ---- Processor parameter changes (0.2.0, decision 0312) ----
       Present when RAVET_PLUGIN_ENTRY_HAS(entry, take_parameter_changes);
       never NULL then. Earlier tables report no processor changes.
       During process the processor may set READ_ONLY and PROCESSOR_EDITABLE
       parameters. The table writes such a value (clamped and snapped) to the
       cache at once, so get_value, saved state and the editor follow, and
       marks the parameter. take_parameter_changes clears the marks of at most
       capacity parameters, in index order, and writes one record each:
       kind RAVET_PLUGIN_EDIT_VALUE, the index and the current physical value.
       Changes coalesce: a parameter changed several times since the last
       call appears once, with its latest value. Unread marks stay. Any
       thread, lock-free and allocation-free (callable on AUDIO right after
       process); each mark goes to exactly one caller. A load_state clears
       the marks.
       Adapters report a PROCESSOR_EDITABLE change to the host as a complete
       gesture (begin, value, end), like an editor edit, and a READ_ONLY one
       as a value only. The values are already in the cache: do not pass them
       to set_value. */
    uint32_t (*take_parameter_changes)(void *instance, RavetPluginEditV1 *changes, uint32_t capacity);
} RavetPluginEntryV1;

/* Whether a table of byte_size has the member `field` (a function or pointer). */
#define RAVET_PLUGIN_ENTRY_HAS(entry, field) \
    ((entry)->byte_size >= offsetof(RavetPluginEntryV1, field) + sizeof(void *))

/* Whether the product carries SysEx (RavetPluginNotesV1::sysex). */
static inline int ravet_plugin_sysex(const RavetPluginEntryV1 *entry) {
    return RAVET_PLUGIN_ENTRY_HAS(entry, notes) && entry->notes && entry->notes->sysex;
}

/* The factory presets of a table; NULL for tables without the field. */
static inline const RavetPluginPresetsV1 *ravet_plugin_presets(const RavetPluginEntryV1 *entry) {
    return RAVET_PLUGIN_ENTRY_HAS(entry, presets) ? entry->presets : NULL;
}

/* The legacy state keys of a table; NULL for tables without the field. */
static inline const RavetPluginLegacyStateV1 *ravet_plugin_legacy_state(const RavetPluginEntryV1 *entry) {
    return RAVET_PLUGIN_ENTRY_HAS(entry, legacy_state) ? entry->legacy_state : NULL;
}

/* The value names of parameter `index`, or NULL when its values show as
   numbers, the index is out of range or the table has no value names. */
static inline const RavetPluginValueNamesV1 *ravet_plugin_value_names(const RavetPluginEntryV1 *entry,
                                                                      uint32_t index) {
    if (!RAVET_PLUGIN_ENTRY_HAS(entry, value_names) || !entry->value_names ||
        index >= entry->product->parameter_count || !entry->value_names[index].name_count)
        return NULL;
    return &entry->value_names[index];
}

/* The editor's size limits: the table's record, or for earlier tables one to
   four times the editor size (fixed when not resizable), without an aspect. */
static inline RavetPluginEditorSizeV1 ravet_plugin_editor_size(const RavetPluginEntryV1 *entry) {
    const RavetPluginProductV1 *p = entry->product;
    RavetPluginEditorSizeV1 size = {p->editor_width, p->editor_height, p->editor_width,
                                    p->editor_height, 0, 0};
    if (RAVET_PLUGIN_ENTRY_HAS(entry, editor_size) && entry->editor_size) return *entry->editor_size;
    if (p->editor_resizable) {
        size.maximum_width = 4 * p->editor_width;
        size.maximum_height = 4 * p->editor_height;
    }
    return size;
}

/* Whether the editor accepts width x height: within its minimum and maximum
   in each direction (editor_resize's rule; the aspect ratio is not required). */
static inline int ravet_plugin_editor_accepts(const RavetPluginEntryV1 *entry, uint32_t width, uint32_t height) {
    const RavetPluginEditorSizeV1 s = ravet_plugin_editor_size(entry);
    return entry->product->editor_width && width >= s.minimum_width && width <= s.maximum_width &&
           height >= s.minimum_height && height <= s.maximum_height;
}

/* Fit a host's proposed editor size (*width x *height) to the sizes the editor
   accepts, in place; the rule of ravet_plugin::Editor::constrain. Without
   keep_aspect_ratio each direction is clamped to the minimum and maximum.
   With it, the result is the widest width inside the proposal whose height
   (width * editor_height / editor_width, rounded half up) also fits, then
   clamped to the range, so a proposal below the minimum grows to it.
   Constraining a result leaves it unchanged. No effect without an editor. */
static inline void ravet_plugin_editor_constrain(const RavetPluginEntryV1 *entry, uint32_t *width,
                                                 uint32_t *height) {
    const RavetPluginEditorSizeV1 s = ravet_plugin_editor_size(entry);
    const uint64_t w = entry->product->editor_width, h = entry->product->editor_height;
    uint64_t lower, upper, chosen, widest;
    if (!w || !h) return;
    if (!s.keep_aspect_ratio) {
        *width = *width < s.minimum_width ? s.minimum_width : *width > s.maximum_width ? s.maximum_width : *width;
        *height = *height < s.minimum_height ? s.minimum_height
                : *height > s.maximum_height ? s.maximum_height : *height;
        return;
    }
#define RAVET_PLUGIN_WIDEST_(y) ((w * (2 * (uint64_t)(y) + 1) - 1) / (2 * h))
    lower = s.minimum_height ? RAVET_PLUGIN_WIDEST_(s.minimum_height - 1) + 1 : 0;
    if (lower < s.minimum_width) lower = s.minimum_width;
    upper = RAVET_PLUGIN_WIDEST_(s.maximum_height);
    if (upper > s.maximum_width) upper = s.maximum_width;
    if (upper < lower) upper = lower;
    widest = RAVET_PLUGIN_WIDEST_(*height);
#undef RAVET_PLUGIN_WIDEST_
    chosen = *width < widest ? *width : widest;
    chosen = chosen < lower ? lower : chosen > upper ? upper : chosen;
    *width = (uint32_t)chosen;
    *height = (uint32_t)((2 * chosen * h + w) / (2 * w));
}

/* Take processor parameter changes (take_parameter_changes); 0 for tables
   without the field. */
static inline uint32_t ravet_plugin_take_parameter_changes(const RavetPluginEntryV1 *entry, void *instance,
                                                           RavetPluginEditV1 *changes, uint32_t capacity) {
    return RAVET_PLUGIN_ENTRY_HAS(entry, take_parameter_changes) && entry->take_parameter_changes
        ? entry->take_parameter_changes(instance, changes, capacity) : 0;
}

/* The smallest valid table: version 1 as built before 0.2.0, ending at
   editor_idle. Adapters accept byte_size >= this and read the host sample
   precision functions only when byte_size covers them. */
#define RAVET_PLUGIN_ENTRY_V1_BASE_SIZE offsetof(RavetPluginEntryV1, prepare_precision)

/* Current-thread floating-point scope, exported from the product library.
   mode: 0 preserve, 1 flush denormal operands and results (FTZ/DAZ or FZ).
   Runs callback(context) synchronously exactly once, restoring prior control
   AND sticky status on return. Nested calls are lexical. No allocation/locks.
   Returns 0 success, 1 invalid mode/NULL callback, 2 unsupported environment
   (callback not invoked, prior environment unchanged).
   Callback must return normally on this thread, never unwind/longjmp, and must
   obey its context's lifetime. No token, ownership or register bits escape.
   All exported process entry points already flush by default; use this function
   for additional native DSP outside those entry points. */
int32_t ravet_plugin_with_denormal_mode_v1(uint32_t mode,
    void (*callback)(void *context), void *context);

/* Exported by every product built with ravet_plugin::export_plugin!. */
const RavetPluginEntryV1 *ravet_plugin_v1(void);

#ifdef __cplusplus
}
#endif
