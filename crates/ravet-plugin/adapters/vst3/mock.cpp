// Independent C++ RavetPluginEntryV1 fixture; no Rust symbols required.
#include "RavetPlugin.h"
#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <new>
#include <vector>
namespace ravet_mock {
struct Instance {
    std::array<double, 5> values{{1., 0., 1., .5, .25}};
    // Product state beside the parameters, like a product's extra state; it
    // is saved (as 8 more bytes) only when nonzero.
    double extra = 0.;
    RavetNativeProcessorConfigV1 config{};
    bool active = false, editor = false, changed = false;
    uint32_t latency = 0, bits = 32;
    std::vector<RavetPluginEditV1> edits;
    // Parameters the processor changed since take_parameter_changes (fixed
    // storage: set during process).
    std::array<bool, 5> processorChanged{};
};
const RavetPluginLayoutV1 layouts[] = {{2, 2, 0, 0}, {1, 1, 0, 0}};
// A stereo sidechain and a stereo auxiliary output. The product declares none
// unless built with RAVET_VST3_MOCK_AUXILIARY (for validator runs); contracts
// switch them on for their auxiliary-bus checks.
extern const RavetPluginAuxiliaryBusV1 auxiliaries[2];
const RavetPluginAuxiliaryBusV1 auxiliaries[2] = {{"Sidechain", 2, 0}, {"Aux Out", 0, 2}};
#ifdef RAVET_VST3_MOCK_STEMS
// Stereo output-only buses "Out 1".. (validator runs): 64, the bus limit, unless
// RAVET_VST3_MOCK_STEMS gives another count (e.g. 44).
#if RAVET_VST3_MOCK_STEMS > 1
constexpr uint32_t defaultAuxiliaries = RAVET_VST3_MOCK_STEMS;
#else
constexpr uint32_t defaultAuxiliaries = RAVET_NATIVE_PROCESSOR_MAX_BUSES - 1;
#endif
static_assert(defaultAuxiliaries <= RAVET_NATIVE_PROCESSOR_MAX_BUSES - 1, "too many stems");
struct StemBuses {
    char names[defaultAuxiliaries][8]{};
    RavetPluginAuxiliaryBusV1 buses[defaultAuxiliaries]{};
    StemBuses() {
        for (uint32_t b = 0; b < defaultAuxiliaries; ++b) {
            std::snprintf(names[b], sizeof names[b], "Out %u", unsigned(b + 1));
            buses[b] = {names[b], 0, 2};
        }
    }
};
const StemBuses stems;
const RavetPluginAuxiliaryBusV1* const defaultBuses = stems.buses;
#elif defined(RAVET_VST3_MOCK_AUXILIARY)
constexpr uint32_t defaultAuxiliaries = 2;
constexpr const RavetPluginAuxiliaryBusV1* defaultBuses = auxiliaries;
#else
constexpr uint32_t defaultAuxiliaries = 0;
constexpr const RavetPluginAuxiliaryBusV1* defaultBuses = nullptr;
#endif
#ifdef RAVET_VST3_MOCK_F64
constexpr uint32_t defaultPrecision = RAVET_PLUGIN_PRECISION_F64;
#else
constexpr uint32_t defaultPrecision = RAVET_PLUGIN_PRECISION_F32;
#endif
RavetPluginProductV1 product = {
    "RAVET Generic Mock", "RAVET", "0.1.0", "org.ravet.generic.mock", "https://ravet.org",
    RAVET_PLUGIN_EFFECT, 1, 1, 2, layouts, defaultAuxiliaries, defaultBuses,
    5, 1, "org.ravet.generic.mock",
    {0x4a18eac1, 0xac247439, 0xb642f713, 0x26fd0fd1},
    {0x4a18eac2, 0xac247439, 0xb642f713, 0x26fd0fd1},
    0, 0, 0, 0, 0, "urn:ravet:generic-mock", 400, 240, 1, defaultPrecision
};
const RavetPluginParameterV1 parameters[] = {
    {101, 1, 0, 0, 0., 2., 1., "gain", "Gain", "x"},
    {102, 3 | RAVET_PLUGIN_PARAMETER_STEPPED, 0, 1, 0., 1., 0., "bypass", "Bypass", ""},
    // Processor-editable: mode 2 is a one-shot the processor ends (decision 0312).
    {103, 1 | RAVET_PLUGIN_PARAMETER_STEPPED | RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE, 0, 3, 0., 3., 1., "mode", "Mode", ""},
    {0x60000000, RAVET_PLUGIN_PARAMETER_HIDDEN, 0, 0, 0., 1., .5, "hidden", "Hidden", ""},
    {105, RAVET_PLUGIN_PARAMETER_READ_ONLY, 0, 0, 0., 1., .25, "meter", "Meter", ""}
};
int32_t parameter(uint32_t i, RavetPluginParameterV1* p) { if (i >= 5 || !p) return 1; *p = parameters[i]; return 0; }
int32_t index(uint32_t id) {
    for (uint32_t i = 0; i < 5; ++i) if (parameters[i].id == id) return int32_t(i);
    return -1;
}
double snap(uint32_t i, double v) {
    auto p = parameters[i]; v = std::clamp(v, p.minimum, p.maximum);
    return p.steps ? p.minimum + std::round((v - p.minimum) * p.steps / (p.maximum - p.minimum)) * (p.maximum - p.minimum) / p.steps : v;
}
int32_t normalize(uint32_t i, double p, double* n) {
    if (i >= 5 || !n || !std::isfinite(p)) return 1;
    *n = (snap(i, p) - parameters[i].minimum) / (parameters[i].maximum - parameters[i].minimum); return 0;
}
int32_t denormalize(uint32_t i, double n, double* p) {
    if (i >= 5 || !p || !std::isfinite(n)) return 1;
    *p = snap(i, parameters[i].minimum + std::clamp(n, 0., 1.) * (parameters[i].maximum - parameters[i].minimum)); return 0;
}
// Mode (index 2) names its four values.
const char* const modeNames[] = {"Clean", "Warm", "Hot", "Fuzz"};
const RavetPluginValueNamesV1 valueNames[5] = {{0, 0, nullptr}, {0, 0, nullptr}, {4, 0, modeNames},
                                               {0, 0, nullptr}, {0, 0, nullptr}};
// The 0.1 rule (one to four times, no aspect ratio); contracts change it.
RavetPluginEditorSizeV1 editorSize = {400, 240, 1600, 960, 0, 0};
int32_t text(uint32_t i, double p, char* out, uint32_t cap) {
    if (i >= 5 || !out || cap < 32) return 1;
    if (i == 1) std::snprintf(out, cap, "%s", p >= .5 ? "On" : "Off");
    else if (i == 2) std::snprintf(out, cap, "%s", modeNames[uint32_t(snap(i, p))]);
    else std::snprintf(out, cap, "%.6g", p); return 0;
}
int32_t parse(uint32_t i, const char* text, double* p) {
    if (i >= 5 || !text || !p) return 1;
    if (i == 1 && (!std::strcmp(text, "On") || !std::strcmp(text, "Off"))) { *p = !std::strcmp(text, "On"); return 0; }
    if (i == 2) for (uint32_t n = 0; n < 4; ++n) if (!std::strcmp(text, modeNames[n])) { *p = n; return 0; }
    char* end = nullptr; auto value = std::strtod(text, &end);
    if (end == text || *end || !std::isfinite(value)) return 1;
    *p = snap(i, value); return 0;
}
std::vector<void*> created;
void* opened = nullptr;
void* create() { auto* p = new(std::nothrow) Instance; if (p) created.push_back(p); return p; }
void destroy(void* p) { delete static_cast<Instance*>(p); }
double get(const void* p, uint32_t i) { return i < 5 ? static_cast<const Instance*>(p)->values[i] : 0.; }
int32_t set(void* p, uint32_t i, double v) {
    if (!p || i >= 5 || !std::isfinite(v)) return 1;
    static_cast<Instance*>(p)->values[i] = snap(i, v); return 0;
}
int32_t save(void* p, uint8_t* out, uint32_t cap, uint32_t* length) {
    if (!length) return 1;
    const auto extra = static_cast<Instance*>(p)->extra;
    *length = extra != 0. ? 56 : 48; if (!out) return 0;
    if (cap < *length) return 1;
    std::memcpy(out, "MOCK0001", 8);
    std::memcpy(out + 8, static_cast<Instance*>(p)->values.data(), 40);
    if (extra != 0.) std::memcpy(out + 48, &extra, 8);
    return 0;
}
int32_t load(void* p, const uint8_t* data, uint32_t length) {
    if (!data || (length != 48 && length != 56) || std::memcmp(data, "MOCK0001", 8)) return 1;
    std::array<double, 5> values{}; std::memcpy(values.data(), data + 8, 40);
    for (uint32_t i = 0; i < 5; ++i) if (!std::isfinite(values[i]) || snap(i, values[i]) != values[i]) return 1;
    double extra = 0.; if (length == 56) std::memcpy(&extra, data + 48, 8);
    if (!std::isfinite(extra)) return 1;
    static_cast<Instance*>(p)->values = values; static_cast<Instance*>(p)->extra = extra; return 0;
}
// Test access to an instance's extra state, as a processor would change it.
double extra(const void* p) { return static_cast<const Instance*>(p)->extra; }
void setExtra(void* p, double value) { static_cast<Instance*>(p)->extra = value; }
uint32_t preparedBuses = 0;
int32_t preparePrecision(void* p, const RavetNativeProcessorConfigV1* c, uint32_t bits);
int32_t prepare(void* p, const RavetNativeProcessorConfigV1* c) { return preparePrecision(p, c, 32); }
// 64 is accepted only when the product declares f64 or both precisions.
int32_t preparePrecision(void* p, const RavetNativeProcessorConfigV1* c, uint32_t bits) {
    if (bits != 32 && (bits != 64 || product.precision == RAVET_PLUGIN_PRECISION_F32)) return 1;
    if (!c || c->version != RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(c->bus_count) || c->bus_count != 1 + product.auxiliary_count || !c->maximum_frames || c->maximum_frames > 65536 ||
        !std::isfinite(c->sample_rate) || c->sample_rate <= 0. || c->sample_rate > 768000. ||
        c->buses[0].inputs != c->buses[0].outputs || c->buses[0].inputs < 1 || c->buses[0].inputs > 2) return 1;
    for (uint32_t i = 0; i < product.auxiliary_count; ++i)
        if (c->buses[1 + i].inputs != product.auxiliaries[i].inputs || c->buses[1 + i].outputs != product.auxiliaries[i].outputs) return 1;
    preparedBuses = c->bus_count;
    auto& s = *static_cast<Instance*>(p); s.config = *c; s.active = true; s.bits = bits; return 0;
}
// These test observations are control-thread-only after callbacks return.
std::array<RavetNativeEventV1, 1024> received{};
uint32_t receivedCount = 0, processCalls = 0, closed = 0, idled = 0;
template <class S>
int32_t processAs(void* p, const RavetNativeProcessorBusV1* b, uint32_t buses, uint32_t frames,
    const RavetNativeEventV1* input, uint32_t count, const RavetNativeTransportV1*,
    RavetNativeEventV1* output, uint32_t cap, RavetNativeProcessorResultV1* result) {
    auto& s = *static_cast<Instance*>(p);
    if (!s.active || s.bits != 8 * sizeof(S) || buses != s.config.bus_count || frames > s.config.maximum_frames || count > 1024 || cap < 1024) return 1;
    for (uint32_t i = 0; i < buses; ++i)
        if (b[i].input_channels != s.config.buses[i].inputs || b[i].output_channels != s.config.buses[i].outputs ||
            (frames && ((b[i].input_channels && !b[i].inputs) || (b[i].output_channels && !b[i].outputs)))) return 1;
    ++processCalls; receivedCount = count; std::copy_n(input, count, received.begin());
    result->status = 0; result->event_count = 0; uint32_t cursor = 0;
    for (uint32_t frame = 0; frame <= frames; ++frame) {
        while (cursor < count && input[cursor].offset == frame) {
            auto e = input[cursor++];
            if (e.kind == RAVET_NATIVE_PARAMETER_VALUE) {
                auto i = index(e.parameter_id); if (i >= 0) s.values[uint32_t(i)] = e.value;
                if (i == 2 && e.value == 3.) { s.latency = 32; s.changed = true; }
                // Mode 2 ends itself: the processor sets mode 0 and the meter.
                if (i == 2 && e.value == 2.) {
                    s.values[2] = 0.; s.values[4] = .75;
                    s.processorChanged[2] = s.processorChanged[4] = true;
                }
            } else output[result->event_count++] = e;
        }
        if (frame == frames) break;
        for (uint32_t channel = 0; channel < b->output_channels; ++channel) {
            auto in = static_cast<S* const*>(b->inputs)[channel];
            auto out = static_cast<S* const*>(b->outputs)[channel];
            out[frame] = in[frame] * S(s.values[1] >= .5 ? 1. : s.values[0]);
        }
        // With auxiliary buses: the auxiliary output copies the sidechain.
        if (buses == 3) for (uint32_t channel = 0; channel < 2; ++channel)
            static_cast<S* const*>(b[2].outputs)[channel][frame] = static_cast<S* const*>(b[1].inputs)[channel][frame];
    }
    return 0;
}
int32_t process(void* p, const RavetNativeProcessorBusV1* b, uint32_t buses, uint32_t frames,
    const RavetNativeEventV1* input, uint32_t count, const RavetNativeTransportV1* t,
    RavetNativeEventV1* output, uint32_t cap, RavetNativeProcessorResultV1* result) {
    return processAs<float>(p, b, buses, frames, input, count, t, output, cap, result);
}
int32_t process64(void* p, const RavetNativeProcessorBusV1* b, uint32_t buses, uint32_t frames,
    const RavetNativeEventV1* input, uint32_t count, const RavetNativeTransportV1* t,
    RavetNativeEventV1* output, uint32_t cap, RavetNativeProcessorResultV1* result) {
    return processAs<double>(p, b, buses, frames, input, count, t, output, cap, result);
}
int32_t reset(void*) { return 0; }
int32_t deactivate(void* p) { static_cast<Instance*>(p)->active = false; return 0; }
int32_t timing(void* p, RavetNativeProcessorTimingV1* t) { *t = {static_cast<Instance*>(p)->latency, 1, 24000}; static_cast<Instance*>(p)->changed = false; return 0; }
uint32_t changed(void* p) { return static_cast<Instance*>(p)->changed; }
uint32_t edits(void* p, RavetPluginEditV1* out, uint32_t cap) {
    auto& e = static_cast<Instance*>(p)->edits; auto n = uint32_t(std::min<size_t>(cap, e.size()));
    std::copy_n(e.begin(), n, out); e.erase(e.begin(), e.begin() + n); return n;
}
int32_t open(void* p, uint32_t, void*, uint32_t, uint32_t) { static_cast<Instance*>(p)->editor = true; opened = p; return 0; }
int32_t resize(void*, uint32_t, uint32_t) { return 0; }
void close(void* p) { static_cast<Instance*>(p)->editor = false; ++closed; }
void idle(void* p) {
    ++idled;
    auto& s = *static_cast<Instance*>(p);
    // Exercise the complete gesture queue once when the fixture editor idles.
    if (s.editor && s.values[0] != 1.5) {
        s.values[0] = 1.5;
        s.edits = {{RAVET_PLUGIN_EDIT_BEGIN, 0, 0.}, {RAVET_PLUGIN_EDIT_VALUE, 0, 1.5}, {RAVET_PLUGIN_EDIT_END, 0, 0.}};
    }
}
// MIDI 1 unless built with RAVET_VST3_MOCK_EXPRESSIVE (for validator runs);
// contracts switch the model for their note expression checks.
#ifdef RAVET_VST3_MOCK_EXPRESSIVE
RavetPluginNotesV1 notes = {RAVET_PLUGIN_NOTE_MODEL_EXPRESSIVE, 0, 15, 0, 48, 2, 1};
#else
RavetPluginNotesV1 notes = {RAVET_PLUGIN_NOTE_MODEL_MIDI1, 0, 0, 0, 48, 2, 1};
#endif
uint32_t noteOutput = RAVET_PLUGIN_NOTE_OUTPUT_MIDI1;
int32_t setNoteOutput(void*, uint32_t target) { if (target > RAVET_PLUGIN_NOTE_OUTPUT_UMP) return 1; noteOutput = target; return 0; }
// Three factory presets in the mock's state format ("MOCK0001", five doubles).
// Contracts clear `count` to check products without presets.
struct PresetState { char magic[8]; double values[5]; };
const PresetState presetStates[3] = {{{'M', 'O', 'C', 'K', '0', '0', '0', '1'}, {.5, 0., 2., .5, .25}},
                                     {{'M', 'O', 'C', 'K', '0', '0', '0', '1'}, {2., 0., 0., .5, .25}},
                                     {{'M', 'O', 'C', 'K', '0', '0', '0', '1'}, {1., 1., 3., .5, .25}}};
const char* const halfTags[] = {"quiet"};
const RavetPluginPresetV1 presetRecords[3] = {
    {"Half", "Utility", 1, 48, halfTags, reinterpret_cast<const uint8_t*>(&presetStates[0])},
    {"Double", "", 0, 48, nullptr, reinterpret_cast<const uint8_t*>(&presetStates[1])},
    {"Bypassed", "", 0, 48, nullptr, reinterpret_cast<const uint8_t*>(&presetStates[2])}};
RavetPluginPresetsV1 presets = {3, 0, presetRecords};
const RavetPluginLegacyStateV1 legacyState = {"", "", 0, 0};
uint32_t parameterChanges(void* p, RavetPluginEditV1* out, uint32_t cap) {
    auto& s = *static_cast<Instance*>(p); uint32_t n = 0;
    for (uint32_t i = 0; i < 5 && n < cap; ++i)
        if (s.processorChanged[i]) { s.processorChanged[i] = false; out[n++] = {RAVET_PLUGIN_EDIT_VALUE, i, s.values[i]}; }
    return n;
}
const RavetPluginEntryV1 table = {1, sizeof(RavetPluginEntryV1), &product,
    parameter, index, text, parse, normalize, denormalize, create, destroy, get, set,
    save, load, prepare, process, reset, deactivate, timing, changed, edits, open, resize, close, idle,
    preparePrecision, process64, &notes, setNoteOutput, &presets, &legacyState, valueNames, &editorSize,
    parameterChanges};
} // namespace ravet_mock
extern "C" const RavetPluginEntryV1* ravet_plugin_v1() { return &ravet_mock::table; }
