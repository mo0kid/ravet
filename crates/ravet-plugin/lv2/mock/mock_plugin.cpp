// A small C++ implementation of RavetPluginEntryV1 for testing format adapters
// before (and alongside) the Rust table. It is a stand-in for a product library
// and is swapped for the real one by pointing the build at another library.
//
// Product: "RAVET Mock", stereo (preferred) and mono effect with notes in/out.
//   0 gain    id 0x101  -60..12 dB, default 0, automatable
//   1 bypass  id 0x102  bypass toggle
//   2 mode    id 0x103  stepped 0..3 (Clean, Warm, Hot, Fuzz); latency = 32 × mode
//   3 level   id 0x104  read-only 0..1 (last block's peak output)
// Processing: out = in × gain (copy when bypassed); MIDI and SysEx input is echoed.
// A probe records what the adapter delivered, for tests.
//
// Built with RAVET_MOCK_PROCESSOR_EDITS=1 it is "RAVET Mock Edits"
// (urn:org.ravet.mock-edits): mode is processor-editable, and the processor
// turns mode 2 (Hot) back to 0 (Clean) itself (decision 0312).
//
// Built with RAVET_MOCK_AUXILIARY=1 it is "RAVET Mock Aux" (urn:org.ravet.mock-aux)
// with two auxiliary buses: "Sidechain" (2 inputs) and "Direct" (1 output).
// Direct = Sidechain left + Sidechain right; the main bus is unchanged. Its
// read-only "level" parameter is keyed "aux1_in_1" to collide with the first
// sidechain port symbol.
#include "RavetPlugin.h"

#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <vector>

#if defined(_WIN32)
#define MOCK_EXPORT extern "C" __declspec(dllexport)
#else
#define MOCK_EXPORT extern "C" __attribute__((visibility("default")))
#endif

struct RavetMockLogEntry {
    uint32_t call, frames;
    RavetNativeEventV1 event;
};

struct RavetMockProbe {
    uint32_t prepare_calls, deactivate_calls, process_calls, last_frames, max_frames_seen;
    RavetNativeProcessorConfigV1 config;
    uint32_t log_count;
    RavetMockLogEntry log[4096];
    uint32_t transport_count;
    RavetNativeTransportV1 transport[64];  // one per process call, absent → present=0xffffffff
    uint32_t editor_open_calls, editor_kind, editor_width, editor_height, editor_close_calls, editor_idle_calls,
        editor_resize_calls;
    void *editor_parent;
    uint32_t load_calls;
    // Last process call: bus count and each bus's channel counts.
    uint32_t last_bus_count;
    RavetNativeBusLayoutV1 last_buses[9];
    // Last nonzero-frame process call: every output channel pointer, bus by bus.
    uint32_t last_output_count;
    const float *last_outputs[64];
};

#ifndef RAVET_MOCK_AUXILIARY
#define RAVET_MOCK_AUXILIARY 0
#endif
#ifndef RAVET_MOCK_PROCESSOR_EDITS
#define RAVET_MOCK_PROCESSOR_EDITS 0
#endif

namespace {
constexpr uint32_t parameterCount = 4;
#if RAVET_MOCK_AUXILIARY == 2
// Stereo output-only buses "Out 1".., as a multi-output instrument's stems:
// RAVET_MOCK_STEM_COUNT of them, by default 64 (the most a product may declare).
#ifndef RAVET_MOCK_STEM_COUNT
#define RAVET_MOCK_STEM_COUNT 64
#endif
constexpr uint32_t auxiliaryCount = RAVET_MOCK_STEM_COUNT;
static_assert(auxiliaryCount >= 1 && auxiliaryCount <= RAVET_NATIVE_PROCESSOR_MAX_BUSES - 1, "stem count");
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
#if RAVET_MOCK_STEM_COUNT == 64
#define MOCK_NAME "RAVET Mock Stems"
#define MOCK_ID "org.ravet.mock-stems"
#else
#define MOCK_STEMS_TEXT2(n) #n
#define MOCK_STEMS_TEXT(n) MOCK_STEMS_TEXT2(n)
#define MOCK_NAME "RAVET Mock Stems " MOCK_STEMS_TEXT(RAVET_MOCK_STEM_COUNT)
#define MOCK_ID "org.ravet.mock-stems" MOCK_STEMS_TEXT(RAVET_MOCK_STEM_COUNT)
#endif
#define MOCK_LEVEL_KEY "level"
#elif RAVET_MOCK_AUXILIARY
constexpr uint32_t auxiliaryCount = 2;
const RavetPluginAuxiliaryBusV1 auxiliaries[auxiliaryCount] = {{"Sidechain", 2, 0}, {"Direct", 0, 1}};
#define MOCK_NAME "RAVET Mock Aux"
#define MOCK_ID "org.ravet.mock-aux"
#define MOCK_LEVEL_KEY "aux1_in_1"
#elif RAVET_MOCK_PROCESSOR_EDITS
constexpr uint32_t auxiliaryCount = 0;
const RavetPluginAuxiliaryBusV1 *const auxiliaries = nullptr;
#define MOCK_NAME "RAVET Mock Edits"
#define MOCK_ID "org.ravet.mock-edits"
#define MOCK_LEVEL_KEY "level"
#else
constexpr uint32_t auxiliaryCount = 0;
const RavetPluginAuxiliaryBusV1 *const auxiliaries = nullptr;
#define MOCK_NAME "RAVET Mock"
#define MOCK_ID "org.ravet.mock"
#define MOCK_LEVEL_KEY "level"
#endif
constexpr uint32_t modeFlags = RAVET_PLUGIN_PARAMETER_AUTOMATABLE | RAVET_PLUGIN_PARAMETER_STEPPED |
                               (RAVET_MOCK_PROCESSOR_EDITS ? RAVET_PLUGIN_PARAMETER_PROCESSOR_EDITABLE : 0u);
const RavetPluginLayoutV1 layouts[] = {{2, 2, 0, 0}, {1, 1, 0, 0}};
const char *modes[] = {"Clean", "Warm", "Hot", "Fuzz"};
RavetMockProbe probe{};
std::mutex probeLock;

const RavetPluginParameterV1 parameters[parameterCount] = {
    {0x101, RAVET_PLUGIN_PARAMETER_AUTOMATABLE, 0, 0, -60.0, 12.0, 0.0, "gain", "Gain", "dB"},
    {0x102, RAVET_PLUGIN_PARAMETER_AUTOMATABLE | RAVET_PLUGIN_PARAMETER_BYPASS | RAVET_PLUGIN_PARAMETER_STEPPED, 0, 1,
     0.0, 1.0, 0.0, "bypass", "Bypass", ""},
    {0x103, modeFlags, 0, 3, 0.0, 3.0, 1.0, "mode", "Mode", ""},
    {0x104, RAVET_PLUGIN_PARAMETER_READ_ONLY, 0, 0, 0.0, 1.0, 0.0, MOCK_LEVEL_KEY, "Level", ""},
};

const RavetPluginProductV1 product = {
    MOCK_NAME, "RAVET", "1.2.3", MOCK_ID, "https://example.org/ravet-mock",
    RAVET_PLUGIN_EFFECT, 1, 1, 2, layouts, auxiliaryCount, auxiliaries, parameterCount, 1, MOCK_ID,
    {0, 0, 0, 0}, {0, 0, 0, 0}, 0, 0, 0, 0, 0, "urn:" MOCK_ID,
    640, 360, 1, 0,
};

struct Instance {
    std::atomic<double> values[parameterCount];
    std::atomic<bool> pendingReset{false};
    double rate = 0;
    uint32_t maxFrames = 0, outputs = 0, latency = 0;
    std::atomic<uint32_t> latencyChanged{0};
    bool prepared = false, editor = false;
    std::mutex editsLock;
    std::vector<RavetPluginEditV1> edits;
    // The processor changed mode itself since the last take (decision 0312).
    std::atomic<bool> modeChanged{false};
    Instance() { for (uint32_t i = 0; i < parameterCount; ++i) values[i] = parameters[i].default_value; }
};
std::atomic<Instance *> lastInstance{nullptr};

double snap(uint32_t index, double value) {
    const auto &p = parameters[index];
    value = std::min(std::max(value, p.minimum), p.maximum);
    if (p.steps) {
        const double step = (p.maximum - p.minimum) / p.steps;
        value = p.minimum + std::round((value - p.minimum) / step) * step;
    }
    return value;
}

int32_t parameter(uint32_t index, RavetPluginParameterV1 *out) {
    if (index >= parameterCount || !out) return 1;
    *out = parameters[index];
    return 0;
}
int32_t parameterIndex(uint32_t id) {
    for (uint32_t i = 0; i < parameterCount; ++i) if (parameters[i].id == id) return int32_t(i);
    return -1;
}
int32_t valueToText(uint32_t index, double value, char *text, uint32_t capacity) {
    if (index >= parameterCount || !text || !capacity) return 1;
    value = snap(index, value);
    if (index == 1) std::snprintf(text, capacity, "%s", value >= 0.5 ? "On" : "Off");
    else if (index == 2) std::snprintf(text, capacity, "%s", modes[int(value)]);
    else std::snprintf(text, capacity, "%.1f%s%s", value, *parameters[index].unit ? " " : "", parameters[index].unit);
    return 0;
}
int32_t textToValue(uint32_t index, const char *text, double *value) {
    if (index >= parameterCount || !text || !value) return 1;
    *value = snap(index, std::atof(text));
    return 0;
}
int32_t normalize(uint32_t index, double physical, double *normalized) {
    if (index >= parameterCount || !normalized) return 1;
    const auto &p = parameters[index];
    *normalized = (snap(index, physical) - p.minimum) / (p.maximum - p.minimum);
    return 0;
}
int32_t denormalize(uint32_t index, double normalized, double *physical) {
    if (index >= parameterCount || !physical) return 1;
    const auto &p = parameters[index];
    *physical = snap(index, p.minimum + std::min(std::max(normalized, 0.0), 1.0) * (p.maximum - p.minimum));
    return 0;
}
void *create() {
    auto *instance = new Instance();
    lastInstance = instance;
    return instance;
}
void destroy(void *handle) {
    auto *instance = static_cast<Instance *>(handle);
    Instance *expected = instance;
    lastInstance.compare_exchange_strong(expected, nullptr);
    delete instance;
}
double getValue(const void *handle, uint32_t index) {
    return index < parameterCount ? static_cast<const Instance *>(handle)->values[index].load() : 0.0;
}
int32_t setValue(void *handle, uint32_t index, double value) {
    if (index >= parameterCount || !std::isfinite(value)) return 1;
    static_cast<Instance *>(handle)->values[index] = snap(index, value);
    return 0;
}
// State: "MOCKSTA1" then four little-endian doubles.
int32_t saveState(void *handle, uint8_t *data, uint32_t capacity, uint32_t *length) {
    if (!length) return 1;
    constexpr uint32_t size = 8 + 8 * parameterCount;
    *length = size;
    if (!data) return 0;
    if (capacity < size) return 1;
    std::memcpy(data, "MOCKSTA1", 8);
    for (uint32_t i = 0; i < parameterCount; ++i) {
        const double value = static_cast<Instance *>(handle)->values[i];
        std::memcpy(data + 8 + 8 * i, &value, 8);
    }
    return 0;
}
int32_t loadState(void *handle, const uint8_t *data, uint32_t length) {
    auto *instance = static_cast<Instance *>(handle);
    if (!data || length != 8 + 8 * parameterCount || std::memcmp(data, "MOCKSTA1", 8)) return 1;
    double values[parameterCount];
    for (uint32_t i = 0; i < parameterCount; ++i) {
        std::memcpy(&values[i], data + 8 + 8 * i, 8);
        if (!std::isfinite(values[i])) return 1;
    }
    for (uint32_t i = 0; i < parameterCount; ++i) instance->values[i] = snap(i, values[i]);
    instance->pendingReset = true;
    std::lock_guard<std::mutex> lock(probeLock);
    ++probe.load_calls;
    return 0;
}
uint32_t latencyFor(const Instance &instance) { return 32u * uint32_t(instance.values[2].load()); }
int32_t prepare(void *handle, const RavetNativeProcessorConfigV1 *config) {
    auto *instance = static_cast<Instance *>(handle);
    if (!config || config->version != RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(config->bus_count) ||
        config->bus_count != 1 + auxiliaryCount || !(config->sample_rate > 0)) return 1;
    for (uint32_t i = 0; i < auxiliaryCount; ++i)
        if (config->buses[1 + i].inputs != auxiliaries[i].inputs || config->buses[1 + i].outputs != auxiliaries[i].outputs)
            return 1;
    bool known = false;
    for (const auto &layout : layouts)
        known |= layout.inputs == config->buses[0].inputs && layout.outputs == config->buses[0].outputs;
    if (!known) return 1;
    instance->rate = config->sample_rate;
    instance->maxFrames = config->maximum_frames;
    instance->outputs = config->buses[0].outputs;
    instance->latency = latencyFor(*instance);
    instance->prepared = true;
    std::lock_guard<std::mutex> lock(probeLock);
    ++probe.prepare_calls;
    probe.config = *config;
    return 0;
}
int32_t process(void *handle, const RavetNativeProcessorBusV1 *buses, uint32_t busCount, uint32_t frames,
                const RavetNativeEventV1 *input, uint32_t inputCount, const RavetNativeTransportV1 *transport,
                RavetNativeEventV1 *output, uint32_t outputCapacity, RavetNativeProcessorResultV1 *result) {
    auto *instance = static_cast<Instance *>(handle);
    if (!instance->prepared || !result || busCount != 1 + auxiliaryCount || !buses || frames > instance->maxFrames) return 1;
    // Every auxiliary bus arrives with its prepared channel counts and, for a
    // nonzero block, nonnull channel pointers (silence/scratch when disconnected).
    for (uint32_t i = 0; i < auxiliaryCount; ++i) {
        const auto &bus = buses[1 + i];
        if (bus.input_channels != auxiliaries[i].inputs || bus.output_channels != auxiliaries[i].outputs) return 1;
        if (!frames) continue;
        const auto *const *in = static_cast<const float *const *>(bus.inputs);
        auto *const *out = static_cast<float *const *>(bus.outputs);
        for (uint32_t c = 0; c < bus.input_channels; ++c) if (!in || !in[c]) return 1;
        for (uint32_t c = 0; c < bus.output_channels; ++c) if (!out || !out[c]) return 1;
    }
    *result = {0, 0};
    {
        std::lock_guard<std::mutex> lock(probeLock);
        probe.last_bus_count = busCount;
        for (uint32_t i = 0; i < busCount && i < 9; ++i) probe.last_buses[i] = {buses[i].input_channels, buses[i].output_channels};
        if (frames) {
            probe.last_output_count = 0;
            for (uint32_t i = 0; i < busCount; ++i)
                for (uint32_t c = 0; c < buses[i].output_channels && probe.last_output_count < 64; ++c)
                    probe.last_outputs[probe.last_output_count++] = static_cast<float *const *>(buses[i].outputs)[c];
        }
        const uint32_t call = probe.process_calls++;
        probe.last_frames = frames;
        probe.max_frames_seen = std::max(probe.max_frames_seen, frames);
        for (uint32_t i = 0; i < inputCount && probe.log_count < 4096; ++i) probe.log[probe.log_count++] = {call, frames, input[i]};
        if (probe.transport_count < 64) {
            RavetNativeTransportV1 absent{};
            absent.present = 0xffffffffu;
            probe.transport[probe.transport_count++] = transport ? *transport : absent;
        }
    }
    for (uint32_t i = 0; i < inputCount; ++i) {
        const auto &event = input[i];
        if (event.offset >= std::max(frames, 1u)) return 1;
        if (event.kind == RAVET_NATIVE_PARAMETER_VALUE) {
            const int32_t index = parameterIndex(event.parameter_id);
            if (index >= 0) instance->values[index] = snap(uint32_t(index), event.value);
            if (RAVET_MOCK_PROCESSOR_EDITS && index == 2 && instance->values[2].load() == 2.0) {
                instance->values[2] = 0.0;
                instance->modeChanged = true;
            }
        } else if ((event.kind == RAVET_NATIVE_MIDI || event.kind == RAVET_NATIVE_UMP) && output &&
                   result->event_count < outputCapacity) {
            output[result->event_count++] = event;
        }
    }
    const uint32_t latency = latencyFor(*instance);
    if (latency != instance->latency) { instance->latency = latency; instance->latencyChanged = 1; }
    const double gain = std::pow(10.0, instance->values[0].load() / 20.0);
    const bool bypassed = instance->values[1].load() >= 0.5;
    const auto &bus = buses[0];
    const auto *const *in = static_cast<const float *const *>(bus.inputs);
    auto *const *out = static_cast<float *const *>(bus.outputs);
    float peak = 0;
    for (uint32_t c = 0; c < bus.output_channels && frames; ++c) {
        const float *source = in && c < bus.input_channels ? in[c] : nullptr;
        for (uint32_t f = 0; f < frames; ++f) {
            const float x = source ? source[f] : 0.f;
            out[c][f] = bypassed ? x : float(x * gain);
            peak = std::max(peak, std::fabs(out[c][f]));
        }
    }
    instance->values[3] = std::min(1.0, double(peak));
#if RAVET_MOCK_AUXILIARY == 2
    // Stem b (1..) carries b / 32 on both channels.
    for (uint32_t b = 1; b < busCount && frames; ++b)
        for (uint32_t c = 0; c < 2; ++c) std::fill_n(static_cast<float *const *>(buses[b].outputs)[c], frames, float(b) / 32.f);
#elif RAVET_MOCK_AUXILIARY
    if (frames) {
        const auto *const *sidechain = static_cast<const float *const *>(buses[1].inputs);
        float *direct = static_cast<float *const *>(buses[2].outputs)[0];
        for (uint32_t f = 0; f < frames; ++f) direct[f] = sidechain[0][f] + sidechain[1][f];
    }
#endif
    return 0;
}
int32_t reset(void *) { return 0; }
int32_t deactivate(void *handle) {
    static_cast<Instance *>(handle)->prepared = false;
    std::lock_guard<std::mutex> lock(probeLock);
    ++probe.deactivate_calls;
    return 0;
}
int32_t timing(void *handle, RavetNativeProcessorTimingV1 *timing) {
    auto *instance = static_cast<Instance *>(handle);
    if (!timing || !instance->prepared) return 1;
    *timing = {instance->latency, 0, 0};
    return 0;
}
uint32_t latencyChanged(void *handle) { return static_cast<Instance *>(handle)->latencyChanged.exchange(0); }
uint32_t takeEdits(void *handle, RavetPluginEditV1 *edits, uint32_t capacity) {
    auto *instance = static_cast<Instance *>(handle);
    std::lock_guard<std::mutex> lock(instance->editsLock);
    const uint32_t count = std::min<uint32_t>(capacity, uint32_t(instance->edits.size()));
    std::copy(instance->edits.begin(), instance->edits.begin() + count, edits);
    instance->edits.erase(instance->edits.begin(), instance->edits.begin() + count);
    return count;
}
int32_t editorOpen(void *handle, uint32_t kind, void *parent, uint32_t width, uint32_t height) {
    auto *instance = static_cast<Instance *>(handle);
    if (instance->editor || !parent) return 1;
    instance->editor = true;
    probe.editor_open_calls++; probe.editor_kind = kind; probe.editor_parent = parent;
    probe.editor_width = width; probe.editor_height = height;
    return 0;
}
int32_t editorResize(void *, uint32_t width, uint32_t height) {
    probe.editor_resize_calls++; probe.editor_width = width; probe.editor_height = height;
    return 0;
}
void editorClose(void *handle) { static_cast<Instance *>(handle)->editor = false; probe.editor_close_calls++; }
void editorIdle(void *) { probe.editor_idle_calls++; }

// Factory presets in the mock's state format ("MOCKSTA1", four doubles:
// gain, bypass, mode, level). "Loud Fuzz" is bypassed, so its lv2:enabled
// port value is 0.
struct PresetState { char magic[8]; double values[4]; };
static_assert(sizeof(PresetState) == 8 + 8 * parameterCount, "mock state layout");
const PresetState presetStates[] = {{{'M', 'O', 'C', 'K', 'S', 'T', 'A', '1'}, {-12.0, 0.0, 2.0, 0.0}},
                                    {{'M', 'O', 'C', 'K', 'S', 'T', 'A', '1'}, {6.0, 1.0, 3.0, 0.0}}};
const char *const quietTags[] = {"soft"};
const RavetPluginPresetV1 presetRecords[] = {
    {"Quiet", "Utility", 1, sizeof(PresetState), quietTags, reinterpret_cast<const uint8_t *>(&presetStates[0])},
    {"Loud Fuzz", "", 0, sizeof(PresetState), nullptr, reinterpret_cast<const uint8_t *>(&presetStates[1])},
};
const RavetPluginPresetsV1 presets = {2, 0, presetRecords};

// The property an "earlier version" of the mock saved its state under.
const RavetPluginLegacyStateV1 legacyState = {"", "urn:ravet:mock#legacy", 0, 0};

// Mode names its values (as valueToText shows them); the editor keeps its
// 640 x 360 aspect ratio from half to four times that size (decision 0313).
const RavetPluginValueNamesV1 valueNames[parameterCount] = {{0, 0, nullptr}, {0, 0, nullptr}, {4, 0, modes}, {0, 0, nullptr}};
const RavetPluginEditorSizeV1 editorSize = {320, 180, 2560, 1440, 1, 0};

// MIDI 1 notes that carry SysEx.
const RavetPluginNotesV1 notes = {RAVET_PLUGIN_NOTE_MODEL_MIDI1, 0, 0, 0, 0, 0, 1};

uint32_t takeParameterChanges(void *handle, RavetPluginEditV1 *changes, uint32_t capacity) {
    auto *instance = static_cast<Instance *>(handle);
    if (!instance || !changes || !capacity || !instance->modeChanged.exchange(false)) return 0;
    changes[0] = {RAVET_PLUGIN_EDIT_VALUE, 2, instance->values[2].load()};
    return 1;
}

const RavetPluginEntryV1 entry = {
    RAVET_PLUGIN_VERSION_1, sizeof(RavetPluginEntryV1), &product,
    parameter, parameterIndex, valueToText, textToValue, normalize, denormalize,
    create, destroy, getValue, setValue, saveState, loadState,
    prepare, process, reset, deactivate, timing, latencyChanged, takeEdits,
    editorOpen, editorResize, editorClose, editorIdle,
    nullptr, nullptr, &notes, nullptr, &presets, &legacyState, valueNames, &editorSize,
    takeParameterChanges,
};
} // namespace

MOCK_EXPORT const RavetPluginEntryV1 *ravet_plugin_v1(void) { return &entry; }

// ---- Test probe (not part of RavetPlugin.h) ----
MOCK_EXPORT RavetMockProbe *ravet_mock_probe(void) { return &probe; }
MOCK_EXPORT void ravet_mock_probe_reset(void) {
    std::lock_guard<std::mutex> lock(probeLock);
    const uint32_t opens = probe.editor_open_calls;
    std::memset(&probe, 0, sizeof probe);
    probe.editor_open_calls = opens;
}
MOCK_EXPORT void *ravet_mock_last_instance(void) { return lastInstance.load(); }
MOCK_EXPORT void ravet_mock_push_edit(void *handle, uint32_t kind, uint32_t index, double value) {
    auto *instance = static_cast<Instance *>(handle);
    std::lock_guard<std::mutex> lock(instance->editsLock);
    instance->edits.push_back({kind, index, value});
    if (kind == RAVET_PLUGIN_EDIT_VALUE && index < parameterCount) instance->values[index] = snap(index, value);
}
