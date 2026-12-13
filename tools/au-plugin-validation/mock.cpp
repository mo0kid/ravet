// Table-only test product: deliberately no Rust or format SDK dependency.
#include "RavetPlugin.h"
#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <pthread.h>

namespace {
constexpr uint32_t gainID = 101, bypassID = 707, choiceID = 999;
struct Instance {
    std::array<std::atomic<double>, 3> values{{1., 0., 0.}};
    uint32_t maximum = 0, buses = 0;
    bool prepared = false, editor = false, edited = false, changed = false;
    std::array<RavetPluginEditV1, 3> edits{};
    uint32_t editCount = 0;
    // Gain the processor changed itself (decision 0312), not yet taken.
    std::atomic<bool> gainChanged{false};
};
std::array<RavetNativeEventV1, 8> umps{};
std::atomic<uint32_t> noteOutput{RAVET_PLUGIN_NOTE_OUTPUT_MIDI1};
std::atomic<uint32_t> umpCount{0};
std::atomic<uint32_t> live{0}, opened{0}, closed{0}, idle{0}, threadFaults{0}, transportCalls{0}, processCalls{0};
void mainThread() { if (!pthread_main_np()) ++threadFaults; }
#if RAVET_MOCK_MIDI2
// A MIDI 2.0 instrument: asks for MIDI 2.0 event lists and records the UMP it receives.
constexpr uint32_t type = 0x61756d75, category = RAVET_PLUGIN_INSTRUMENT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST MIDI 2", *id = "org.ravet.test.auv2.midi2";
constexpr uint32_t subtype = 0x52763231;
constexpr uint32_t noteModel = RAVET_PLUGIN_NOTE_MODEL_MIDI2;
#elif RAVET_MOCK_STEMS == 44
// An instrument with 44 stereo output-only buses (output elements 1..44).
constexpr uint32_t type = 0x61756d75, category = RAVET_PLUGIN_INSTRUMENT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Stems 44", *id = "org.ravet.test.auv2.stems44";
constexpr uint32_t subtype = 0x52764f34;
#elif RAVET_MOCK_STEMS
// An instrument with 64 stereo output-only buses (output elements 1..64), the
// most a product may declare.
constexpr uint32_t type = 0x61756d75, category = RAVET_PLUGIN_INSTRUMENT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Stems", *id = "org.ravet.test.auv2.stems";
constexpr uint32_t subtype = 0x52764f31;
#elif RAVET_MOCK_INSTRUMENT_SIDECHAIN
constexpr uint32_t type = 0x61756d75, category = RAVET_PLUGIN_INSTRUMENT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Sidechain Instrument", *id = "org.ravet.test.auv2.instrument-sidechain";
constexpr uint32_t subtype = 0x52764331;
#elif RAVET_MOCK_MIDI_SIDECHAIN || RAVET_MOCK_MIDI_GENERATOR
// MIDI effects (aumf) without a main audio input, with and without a sidechain.
constexpr uint32_t type = 0x61756d66, category = RAVET_PLUGIN_MIDI_EFFECT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
#if RAVET_MOCK_MIDI_SIDECHAIN
constexpr const char *name = "RAVET AU TEST MIDI Sidechain", *id = "org.ravet.test.auv2.midi-sidechain";
constexpr uint32_t subtype = 0x52764e31;
#else
constexpr const char *name = "RAVET AU TEST MIDI Generator", *id = "org.ravet.test.auv2.midi-generator";
constexpr uint32_t subtype = 0x52764731;
#endif
#elif RAVET_MOCK_INSTRUMENT
constexpr uint32_t type = 0x61756d75, category = RAVET_PLUGIN_INSTRUMENT;
const RavetPluginLayoutV1 layouts[]{{0, 2, 0, 0}, {0, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Instrument", *id = "org.ravet.test.auv2.instrument";
constexpr uint32_t subtype = 0x52764931;
#elif RAVET_MOCK_MIDI
constexpr uint32_t type = 0x61756d66, category = RAVET_PLUGIN_MIDI_EFFECT;
const RavetPluginLayoutV1 layouts[]{{2, 2, 0, 0}, {1, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST MIDI", *id = "org.ravet.test.auv2.midi";
constexpr uint32_t subtype = 0x52764d31;
#elif RAVET_MOCK_SIDECHAIN
constexpr uint32_t type = 0x61756678, category = RAVET_PLUGIN_EFFECT;
const RavetPluginLayoutV1 layouts[]{{2, 2, 0, 0}, {1, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Sidechain", *id = "org.ravet.test.auv2.sidechain";
constexpr uint32_t subtype = 0x52765331;
#else
constexpr uint32_t type = 0x61756678, category = RAVET_PLUGIN_EFFECT;
const RavetPluginLayoutV1 layouts[]{{2, 2, 0, 0}, {1, 1, 0, 0}};
constexpr const char *name = "RAVET AU TEST Gain", *id = "org.ravet.test.auv2.gain";
constexpr uint32_t subtype = 0x52765431;
#endif
#if RAVET_MOCK_STEMS
// Stem b ("Out b") renders b / 32 on both channels.
constexpr uint32_t auxiliaryCount = RAVET_MOCK_STEMS == 44 ? 44 : 64;
struct StemBuses {
    char names[auxiliaryCount][8]{};
    RavetPluginAuxiliaryBusV1 buses[auxiliaryCount]{};
    StemBuses() {
        for (uint32_t b = 0; b < auxiliaryCount; ++b) {
            std::snprintf(names[b], sizeof names[b], "Out %u", unsigned(b + 1));
            buses[b] = {names[b], 0, 2};
        }
    }
};
const StemBuses stems;
const RavetPluginAuxiliaryBusV1 *const auxiliaries = stems.buses;
#elif RAVET_MOCK_SIDECHAIN
// Input elements: main, "Sidechain" (mono), "Duplex"; output elements: main,
// "Aux Out" (stereo), "Duplex". The processor reports what each bus received.
const RavetPluginAuxiliaryBusV1 auxiliaries[]{{"Sidechain", 1, 0}, {"Aux Out", 0, 2}, {"Duplex", 1, 1}};
constexpr uint32_t auxiliaryCount = 3;
#elif RAVET_MOCK_INSTRUMENT_SIDECHAIN || RAVET_MOCK_MIDI_SIDECHAIN
// No main input: the stereo sidechain is AU input element 0. The main output
// is (.25 + sidechain) * gain, so an unconnected sidechain changes nothing.
#define RAVET_MOCK_INPUTLESS_SIDECHAIN 1
const RavetPluginAuxiliaryBusV1 auxiliaries[]{{"Sidechain", 2, 0}};
constexpr uint32_t auxiliaryCount = 1;
#else
constexpr const RavetPluginAuxiliaryBusV1 *auxiliaries = nullptr;
constexpr uint32_t auxiliaryCount = 0;
#endif
const RavetPluginProductV1 product{
    name, "RAVET Tests", "0.1.0", id, "", category,
    category == RAVET_PLUGIN_EFFECT ? 0u : 1u, category == RAVET_PLUGIN_EFFECT ? 0u : 1u,
    2, layouts, auxiliaryCount, auxiliaries, 3, 1, id, {}, {}, type, subtype, 0x52765473, 0, 0, "urn:ravet:test", 320, 180, 1, 0
};
const RavetPluginParameterV1 parameters[]{
    // Processor-editable: a gain of exactly 1.75 is a one-shot the processor
    // turns down to .5 (decision 0312).
    {gainID, RAVET_PLUGIN_PARAMETER_AUTOMATABLE | RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE, 0, 0, 0, 2, 1, "gain", "Gain", ""},
    {bypassID, RAVET_PLUGIN_PARAMETER_AUTOMATABLE | RAVET_PLUGIN_PARAMETER_BYPASS | RAVET_PLUGIN_PARAMETER_STEPPED,
        0, 1, 0, 1, 0, "bypass", "Bypass", ""},
    {choiceID, RAVET_PLUGIN_PARAMETER_AUTOMATABLE | RAVET_PLUGIN_PARAMETER_STEPPED,
        0, 2, 0, 2, 0, "choice", "Choice", ""}
};
int32_t parameter(uint32_t i, RavetPluginParameterV1 *p) { if (i >= 3 || !p) return 1; *p = parameters[i]; return 0; }
int32_t index(uint32_t id) { for (int i = 0; i < 3; ++i) if (parameters[i].id == id) return i; return -1; }
int32_t normalize(uint32_t i, double value, double *out) {
    if (i >= 3 || !out || !std::isfinite(value)) return 1;
    value = std::clamp(value, parameters[i].minimum, parameters[i].maximum);
    if (parameters[i].steps) value = std::floor(value + .5);
    *out = value / parameters[i].maximum; return 0;
}
int32_t denormalize(uint32_t i, double value, double *out) {
    if (i >= 3 || !out || !std::isfinite(value)) return 1;
    value = std::clamp(value, 0., 1.) * parameters[i].maximum;
    *out = parameters[i].steps ? std::floor(value + .5) : value; return 0;
}
int32_t format(uint32_t i, double value, char *text, uint32_t capacity) {
    if (i >= 3 || !text || !capacity || !std::isfinite(value)) return 1;
    const char *choices[]{"First", "Second", "Third"};
    const auto n = i == 2 ? std::snprintf(text, capacity, "%s", choices[std::clamp(int(std::round(value)), 0, 2)]) :
        std::snprintf(text, capacity, "%.3f", value);
    return n < 0 || uint32_t(n) >= capacity;
}
int32_t parse(uint32_t i, const char *text, double *value) {
    if (i >= 3 || !text || !value) return 1;
    if (i == 2) {
        const char *choices[]{"First", "Second", "Third"};
        for (int j = 0; j < 3; ++j) if (!std::strcmp(text, choices[j])) { *value = j; return 0; }
    }
    char *end = nullptr; const auto decoded = std::strtod(text, &end);
    if (end == text || *end || !std::isfinite(decoded)) return 1;
    *value = decoded; return 0;
}
void *create() { mainThread(); ++live; return new Instance; }
void destroy(void *p) { mainThread(); --live; delete static_cast<Instance *>(p); }
double get(const void *p, uint32_t i) { return i < 3 ? static_cast<const Instance *>(p)->values[i].load() : 0; }
int32_t set(void *p, uint32_t i, double value) {
    mainThread(); double n = 0, canonical = 0;
    if (normalize(i, value, &n) || denormalize(i, n, &canonical)) return 1;
    static_cast<Instance *>(p)->values[i] = canonical; return 0;
}
struct State { char magic[8]; double values[3]; };
int32_t save(void *p, uint8_t *data, uint32_t capacity, uint32_t *length) {
    mainThread(); if (!length) return 1; *length = sizeof(State); if (!data) return 0;
    if (capacity < sizeof(State)) return 1;
    State state{{'R','A','V','E','T','T','S','T'}, {get(p, 0), get(p, 1), get(p, 2)}};
    std::memcpy(data, &state, sizeof(state)); return 0;
}
int32_t load(void *p, const uint8_t *data, uint32_t length) {
    mainThread(); if (!data || length != sizeof(State)) return 1;
    State state{}; std::memcpy(&state, data, sizeof(state));
    // "LEGACYST" stands for an earlier framework's state, which the product imports.
    if (std::memcmp(state.magic, "RAVETTST", 8) && std::memcmp(state.magic, "LEGACYST", 8)) return 1;
    for (uint32_t i = 0; i < 3; ++i) if (!std::isfinite(state.values[i]) || state.values[i] < 0 || state.values[i] > parameters[i].maximum) return 1;
    for (uint32_t i = 0; i < 3; ++i) static_cast<Instance *>(p)->values[i] = state.values[i];
    return 0;
}
int32_t prepare(void *p, const RavetNativeProcessorConfigV1 *config) {
    mainThread(); auto &s = *static_cast<Instance *>(p);
    if (!config || config->version != RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(config->bus_count) || config->bus_count != 1 + auxiliaryCount || !config->maximum_frames || config->maximum_events != 1024) return 1;
    bool layout = false;
    for (const auto &l : layouts) if (config->buses[0].inputs == l.inputs && config->buses[0].outputs == l.outputs) layout = true;
    if (!layout) return 1;
    for (uint32_t i = 0; i < auxiliaryCount; ++i)
        if (config->buses[1 + i].inputs != auxiliaries[i].inputs || config->buses[1 + i].outputs != auxiliaries[i].outputs) return 1;
    s.maximum = config->maximum_frames; s.buses = config->bus_count; s.prepared = true; return 0;
}
int32_t process(void *p, const RavetNativeProcessorBusV1 *bus, uint32_t count, uint32_t frames,
    const RavetNativeEventV1 *events, uint32_t eventCount, const RavetNativeTransportV1 *transport,
    RavetNativeEventV1 *out, uint32_t capacity, RavetNativeProcessorResultV1 *result) {
    auto &s = *static_cast<Instance *>(p); *result = {}; ++processCalls;
    if (!s.prepared || count != s.buses || frames > s.maximum) return 1;
    for (uint32_t i = 0; i < auxiliaryCount; ++i)
        if (bus[1 + i].input_channels != auxiliaries[i].inputs || bus[1 + i].output_channels != auxiliaries[i].outputs ||
            (frames && ((auxiliaries[i].inputs && !bus[1 + i].inputs) || (auxiliaries[i].outputs && !bus[1 + i].outputs)))) return 1;
    if (transport && transport->present == (RAVET_TRANSPORT_BEATS | RAVET_TRANSPORT_TEMPO | RAVET_TRANSPORT_PLAYING |
            RAVET_TRANSPORT_SAMPLES | RAVET_TRANSPORT_DETAILS) && transport->tempo == 123 && transport->beat_position == 5 &&
            transport->sample_position == 456 && transport->flags == RAVET_TRANSPORT_FLAG_PLAYING) ++transportCalls;
    uint32_t next = 0;
    for (uint32_t frame = 0; frame < frames; ++frame) {
        while (next < eventCount && events[next].offset == frame) {
            const auto &e = events[next++];
            if (e.kind == RAVET_NATIVE_PARAMETER_VALUE) {
                const auto i = index(e.parameter_id); if (i < 0) return 1;
                s.values[i] = e.value;
                if (i == 2) s.changed = true;
                if (i == 0 && e.value == 1.75) { s.values[0] = .5; s.gainChanged = true; }
            } else if (e.kind == RAVET_NATIVE_MIDI && result->event_count < capacity) out[result->event_count++] = e;
            // SysEx7 records (every mock declares SysEx) are echoed in any output mode.
            else if (e.kind == RAVET_NATIVE_UMP && e.words[0] >> 28 == 3) {
                if (result->event_count < capacity) out[result->event_count++] = e;
            } else if (e.kind == RAVET_NATIVE_UMP) {
                const auto n = umpCount.load(); if (n < umps.size()) umps[n] = e; umpCount = n + 1;
                // In UMP output mode the MIDI 2.0 mock echoes what it receives.
                if (noteOutput == RAVET_PLUGIN_NOTE_OUTPUT_UMP && result->event_count < capacity) out[result->event_count++] = e;
            }
        }
        const float gain = s.values[1] >= .5 ? 1.f : float(s.values[0].load());
        auto outputs = static_cast<float *const *>(bus->outputs);
        auto inputs = static_cast<const float *const *>(bus->inputs);
        for (uint32_t c = 0; c < bus->output_channels; ++c)
#if RAVET_MOCK_INPUTLESS_SIDECHAIN
            outputs[c][frame] = (.25f + static_cast<const float *const *>(bus[1].inputs)[c][frame]) * gain;
#else
            outputs[c][frame] = (bus->input_channels ? inputs[c][frame] : .25f) * gain;
#endif
#if RAVET_MOCK_STEMS
        for (uint32_t b = 1; b < count; ++b)
            for (uint32_t c = 0; c < 2; ++c) static_cast<float *const *>(bus[b].outputs)[c][frame] = float(b) / 32.f;
#endif
#if RAVET_MOCK_SIDECHAIN
        // Aux Out: left = sidechain + .125, right = main left input + .5.
        // Duplex out = duplex in * 2 - .0625. Silence is therefore visible.
        const auto sidechain = static_cast<const float *const *>(bus[1].inputs)[0][frame];
        const auto mainLeft = bus->input_channels ? inputs[0][frame] : 0.f;
        auto aux = static_cast<float *const *>(bus[2].outputs);
        aux[0][frame] = sidechain + .125f; aux[1][frame] = mainLeft + .5f;
        static_cast<float *const *>(bus[3].outputs)[0][frame] = static_cast<const float *const *>(bus[3].inputs)[0][frame] * 2 - .0625f;
#endif
    }
    return 0;
}
int32_t reset(void *) { return 0; }
int32_t deactivate(void *p) { mainThread(); static_cast<Instance *>(p)->prepared = false; return 0; }
int32_t timing(void *p, RavetNativeProcessorTimingV1 *t) {
    auto &s = *static_cast<Instance *>(p); if (!s.prepared) return 1;
    *t = {uint32_t(s.values[2].load()) * 48, 1, 480}; s.changed = false; return 0;
}
uint32_t changed(void *p) { return static_cast<Instance *>(p)->changed; }
uint32_t parameterChanges(void *p, RavetPluginEditV1 *out, uint32_t capacity) {
    auto &s = *static_cast<Instance *>(p);
    if (!capacity || !s.gainChanged.exchange(false)) return 0;
    out[0] = {RAVET_PLUGIN_EDIT_VALUE, 0, s.values[0].load()}; return 1;
}
uint32_t edits(void *p, RavetPluginEditV1 *out, uint32_t capacity) {
    mainThread(); auto &s = *static_cast<Instance *>(p); const auto n = std::min(capacity, s.editCount);
    std::copy_n(s.edits.begin(), n, out); s.editCount = 0; return n;
}
int32_t editorOpen(void *p, uint32_t kind, void *parent, uint32_t, uint32_t) {
    mainThread(); if (kind != RAVET_PLUGIN_VIEW_COCOA || !parent) return 1;
    auto &s = *static_cast<Instance *>(p); if (s.editor) return 1; s.editor = true; ++opened; return 0;
}
int32_t editorResize(void *, uint32_t, uint32_t) { mainThread(); return 0; }
void editorClose(void *p) { mainThread(); auto &s = *static_cast<Instance *>(p); if (s.editor) { s.editor = false; ++closed; } }
void editorIdle(void *p) {
    mainThread(); ++idle; auto &s = *static_cast<Instance *>(p);
    if (!s.edited) {
        s.edited = true; s.values[0] = 1.25;
        s.edits = {{{RAVET_PLUGIN_EDIT_BEGIN, 0, 0}, {RAVET_PLUGIN_EDIT_VALUE, 0, 1.25}, {RAVET_PLUGIN_EDIT_END, 0, 0}}};
        s.editCount = 3;
    }
}
#if !RAVET_MOCK_MIDI2
constexpr uint32_t noteModel = RAVET_PLUGIN_NOTE_MODEL_MIDI1;
#endif
const RavetPluginNotesV1 notes{noteModel, 0, 0, 0, 48, 2, 1};
int32_t setNoteOutput(void *, uint32_t target) {
    mainThread(); if (target > RAVET_PLUGIN_NOTE_OUTPUT_UMP) return 1; noteOutput = target; return 0;
}
// Factory presets are mock state blobs, loaded through load().
const State presetStates[]{{{'R','A','V','E','T','T','S','T'}, {.5, 0, 2}}, {{'R','A','V','E','T','T','S','T'}, {2, 0, 0}}};
const char *const quietTags[]{"quiet", "test"};
const RavetPluginPresetV1 presetRecords[]{
    {"Half", "Utility", 2, sizeof(State), quietTags, reinterpret_cast<const uint8_t *>(&presetStates[0])},
    {"Loud", "", 0, sizeof(State), nullptr, reinterpret_cast<const uint8_t *>(&presetStates[1])}};
const RavetPluginPresetsV1 presets{2, 0, presetRecords};
// Where the mock's "earlier version" saved state (AUv2 reads au_key).
const RavetPluginLegacyStateV1 legacyState{"mockState", "urn:ravet:mock#legacy", 0x4d6b5374, 0};
// The choice parameter names its values; the editor keeps its aspect ratio
// from half to four times its size (decision 0313).
const char *const choiceNames[]{"First", "Second", "Third"};
const RavetPluginValueNamesV1 valueNames[]{{0, 0, nullptr}, {0, 0, nullptr}, {3, 0, choiceNames}};
const RavetPluginEditorSizeV1 editorSize{160, 90, 1280, 720, 1, 0};
// No precision functions: adapters treat their null entries as f32 only.
const RavetPluginEntryV1 entry{1, sizeof(RavetPluginEntryV1), &product,
    parameter, index, format, parse, normalize, denormalize, create, destroy, get, set,
    save, load, prepare, process, reset, deactivate, timing, changed, edits,
    editorOpen, editorResize, editorClose, editorIdle, nullptr, nullptr, &notes, setNoteOutput, &presets, &legacyState,
    valueNames, &editorSize, parameterChanges};
}
extern "C" const RavetPluginEntryV1 *ravet_plugin_v1() { return &entry; }
// The UMP events received so far (at most 8 kept); returns how many arrived.
extern "C" uint32_t ravet_au_mock_note_output() { return noteOutput; }
extern "C" uint32_t ravet_au_mock_umps(RavetNativeEventV1 *out) {
    const auto n = umpCount.load(); for (uint32_t i = 0; i < n && i < umps.size(); ++i) out[i] = umps[i]; return n;
}
extern "C" void ravet_au_mock_stats(uint32_t *stats) {
    stats[0] = live; stats[1] = opened; stats[2] = closed; stats[3] = idle; stats[4] = threadFaults; stats[5] = transportCalls; stats[6] = processCalls;
}
