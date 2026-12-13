// Contract tests for the generic RAVET LV2 adapter, run against a packaged
// bundle. A minimal in-process LV2 host loads the bundle's actual adapter and
// UI modules.
//
//   ravet_lv2_contracts <bundle directory> <adapter file> <ui file or -> [--mock | --edits]
//
// --mock runs the full contracts against the mock product (it reads the mock's
// probe). --edits adds the processor parameter change contracts (decision
// 0312) for the "RAVET Mock Edits" variant to the smoke test. Without either,
// a product-independent smoke test runs: descriptor URI,
// Turtle port agreement, instantiate/activate/run with silence, state round
// trip and cleanup.
#include "RavetLv2Product.hpp"

#include "lv2/atom/atom.h"
#include "lv2/atom/util.h"
#include "lv2/buf-size/buf-size.h"
#include "lv2/core/lv2.h"
#include "lv2/midi/midi.h"
#include "lv2/options/options.h"
#include "lv2/state/state.h"
#include "lv2/time/time.h"
#include "lv2/ui/ui.h"
#include "lv2/urid/urid.h"

#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <map>
#include <sstream>
#include <string>
#include <vector>

using namespace ravet::lv2;

struct RavetMockLogEntry { uint32_t call, frames; RavetNativeEventV1 event; };
struct RavetMockProbe {
    uint32_t prepare_calls, deactivate_calls, process_calls, last_frames, max_frames_seen;
    RavetNativeProcessorConfigV1 config;
    uint32_t log_count;
    RavetMockLogEntry log[4096];
    uint32_t transport_count;
    RavetNativeTransportV1 transport[64];
    uint32_t editor_open_calls, editor_kind, editor_width, editor_height, editor_close_calls, editor_idle_calls,
        editor_resize_calls;
    void *editor_parent;
    uint32_t load_calls;
    uint32_t last_bus_count;
    RavetNativeBusLayoutV1 last_buses[9];
    uint32_t last_output_count;
    const float *last_outputs[64];
};

static int failures = 0, checks = 0;
#define CHECK(condition) do { ++checks; if (!(condition)) { ++failures; std::fprintf(stderr, "FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition); } } while (0)

static void *open(const std::string &path) {
#if defined(_WIN32)
    return LoadLibraryA(path.c_str());
#else
    return dlopen(path.c_str(), RTLD_NOW | RTLD_LOCAL);
#endif
}
static void *symbol(void *module, const char *name) {
#if defined(_WIN32)
    return reinterpret_cast<void *>(GetProcAddress(static_cast<HMODULE>(module), name));
#else
    return dlsym(module, name);
#endif
}

#if defined(__APPLE__)
#include <objc/message.h>
#include <objc/runtime.h>
constexpr uint32_t expectedView = RAVET_PLUGIN_VIEW_COCOA;
// A real (unattached) NSView: the UI messages its parent to find the child view.
static void *nativeParent() {
    dlopen("/System/Library/Frameworks/AppKit.framework/AppKit", RTLD_NOW | RTLD_GLOBAL);
    auto send = reinterpret_cast<id (*)(id, SEL)>(objc_msgSend);
    id view = send(reinterpret_cast<id>(objc_getClass("NSView")), sel_registerName("alloc"));
    return send(view, sel_registerName("init"));
}
#elif defined(_WIN32)
constexpr uint32_t expectedView = RAVET_PLUGIN_VIEW_WIN32;
#define NOMINMAX
#include <windows.h>
// A real, never-shown top-level window: editors create their child in it.
static void *nativeParent() {
    return CreateWindowExW(0, L"STATIC", L"ravet-lv2-contracts", WS_OVERLAPPEDWINDOW, 0, 0, 640, 480,
                           nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
}
#else
constexpr uint32_t expectedView = RAVET_PLUGIN_VIEW_X11;
static void *nativeParent() { return reinterpret_cast<void *>(uintptr_t(0x4200001)); }  // XQueryTree fails without a display
#endif

// ---- Minimal host ----
struct Host {
    std::vector<std::string> uris{""};
    LV2_URID_Map map{this, [](LV2_URID_Map_Handle h, const char *uri) -> LV2_URID {
                         auto *host = static_cast<Host *>(h);
                         for (size_t i = 1; i < host->uris.size(); ++i) if (host->uris[i] == uri) return LV2_URID(i);
                         host->uris.push_back(uri);
                         return LV2_URID(host->uris.size() - 1);
                     }};
    LV2_URID id(const char *uri) { return map.map(map.handle, uri); }
    int32_t maxBlock = 256;
    std::vector<LV2_Options_Option> options;
    LV2_Feature mapFeature{LV2_URID__map, &map}, optionsFeature{LV2_OPTIONS__options, nullptr};
    std::vector<const LV2_Feature *> features;
    Host() {
        options = {{LV2_OPTIONS_INSTANCE, 0, id(LV2_BUF_SIZE__maxBlockLength), sizeof(int32_t), id(LV2_ATOM__Int), &maxBlock},
                   {LV2_OPTIONS_INSTANCE, 0, 0, 0, 0, nullptr}};
        optionsFeature.data = options.data();
        features = {&mapFeature, &optionsFeature, nullptr};
    }
};

// Atom sequence builder over an 8-byte aligned buffer.
struct Sequence {
    std::vector<uint64_t> storage;
    explicit Sequence(size_t bytes = 8192) : storage(bytes / 8, 0) {}
    LV2_Atom_Sequence *seq() { return reinterpret_cast<LV2_Atom_Sequence *>(storage.data()); }
    void clear(Host &host) {
        std::fill(storage.begin(), storage.end(), 0);
        seq()->atom.type = host.id(LV2_ATOM__Sequence);
        seq()->atom.size = sizeof(LV2_Atom_Sequence_Body);
        seq()->body.unit = host.id(LV2_ATOM__frameTime);
    }
    void prepareOutput() { std::fill(storage.begin(), storage.end(), 0); seq()->atom.size = uint32_t(storage.size() * 8); }
    uint8_t *append(int64_t frame, LV2_URID type, uint32_t size) {
        auto *base = reinterpret_cast<uint8_t *>(seq());
        auto *event = reinterpret_cast<LV2_Atom_Event *>(base + sizeof(LV2_Atom) + seq()->atom.size);
        event->time.frames = frame;
        event->body.type = type;
        event->body.size = size;
        seq()->atom.size += uint32_t(sizeof(LV2_Atom_Event) + lv2_atom_pad_size(size));
        return reinterpret_cast<uint8_t *>(event + 1);
    }
    void midi(Host &host, int64_t frame, std::vector<uint8_t> bytes) {
        std::memcpy(append(frame, host.id(LV2_MIDI__MidiEvent), uint32_t(bytes.size())), bytes.data(), bytes.size());
    }
    // time:Position with every listed property as an atom:Double.
    void doublePosition(Host &host, int64_t frame, std::vector<std::pair<const char *, double>> values) {
        const uint32_t size = uint32_t(sizeof(LV2_Atom_Object_Body) + values.size() * (sizeof(LV2_Atom_Property_Body) + 8));
        auto *body = append(frame, host.id(LV2_ATOM__Object), size);
        auto *object = reinterpret_cast<LV2_Atom_Object_Body *>(body);
        object->id = 0;
        object->otype = host.id(LV2_TIME__Position);
        auto *cursor = body + sizeof(LV2_Atom_Object_Body);
        for (const auto &v : values) {
            auto *property = reinterpret_cast<LV2_Atom_Property_Body *>(cursor);
            property->key = host.id(v.first); property->context = 0;
            property->value.type = host.id(LV2_ATOM__Double); property->value.size = 8;
            std::memcpy(cursor + sizeof(LV2_Atom_Property_Body), &v.second, 8);
            cursor += sizeof(LV2_Atom_Property_Body) + 8;
        }
    }
    // time:Position with Float bpm/speed/beatsPerBar, Double beat, Long frame, Int beatUnit.
    void position(Host &host, int64_t frame, float bpm, float speed, double beat, int64_t sample) {
        struct Property { LV2_URID key; LV2_URID type; uint32_t size; uint64_t bits; };
        std::vector<Property> properties;
        auto f = [&](const char *key, float v) { uint64_t b = 0; std::memcpy(&b, &v, 4); properties.push_back({host.id(key), host.id(LV2_ATOM__Float), 4, b}); };
        f(LV2_TIME__beatsPerMinute, bpm);
        f(LV2_TIME__speed, speed);
        f(LV2_TIME__beatsPerBar, 4.f);
        { uint64_t b = 0; std::memcpy(&b, &beat, 8); properties.push_back({host.id(LV2_TIME__beat), host.id(LV2_ATOM__Double), 8, b}); }
        { uint64_t b = 0; std::memcpy(&b, &sample, 8); properties.push_back({host.id(LV2_TIME__frame), host.id(LV2_ATOM__Long), 8, b}); }
        { int32_t unit = 4; uint64_t b = 0; std::memcpy(&b, &unit, 4); properties.push_back({host.id(LV2_TIME__beatUnit), host.id(LV2_ATOM__Int), 4, b}); }
        const uint32_t size = uint32_t(sizeof(LV2_Atom_Object_Body) + properties.size() * (sizeof(LV2_Atom_Property_Body) + 8));
        auto *body = append(frame, host.id(LV2_ATOM__Object), size);
        auto *object = reinterpret_cast<LV2_Atom_Object_Body *>(body);
        object->id = 0;
        object->otype = host.id(LV2_TIME__Position);
        auto *cursor = body + sizeof(LV2_Atom_Object_Body);
        for (const auto &p : properties) {
            auto *property = reinterpret_cast<LV2_Atom_Property_Body *>(cursor);
            property->key = p.key; property->context = 0; property->value.type = p.type; property->value.size = p.size;
            std::memcpy(cursor + sizeof(LV2_Atom_Property_Body), &p.bits, 8);
            cursor += sizeof(LV2_Atom_Property_Body) + 8;
        }
    }
};

struct StateStore {
    std::map<uint32_t, std::vector<uint8_t>> values;
    std::map<uint32_t, uint32_t> types, flags;
    static LV2_State_Status store(LV2_State_Handle h, uint32_t key, const void *value, size_t size, uint32_t type, uint32_t flags) {
        auto *self = static_cast<StateStore *>(h);
        self->values[key].assign(static_cast<const uint8_t *>(value), static_cast<const uint8_t *>(value) + size);
        self->types[key] = type;
        self->flags[key] = flags;
        return LV2_STATE_SUCCESS;
    }
    static const void *retrieve(LV2_State_Handle h, uint32_t key, size_t *size, uint32_t *type, uint32_t *flags) {
        auto *self = static_cast<StateStore *>(h);
        auto found = self->values.find(key);
        if (found == self->values.end()) return nullptr;
        *size = found->second.size(); *type = self->types[key]; *flags = self->flags[key];
        return found->second.data();
    }
};

static std::string readFile(const std::string &path) {
    std::ifstream in(path);
    std::stringstream buffer;
    buffer << in.rdbuf();
    return buffer.str();
}

int main(int argc, char **argv) {
    if (argc < 4) { std::fprintf(stderr, "usage: ravet_lv2_contracts <bundle> <adapter> <ui> [--mock | --edits]\n"); return 2; }
    const std::string bundle = std::string(argv[1]) + "/";
    const bool mock = argc > 4 && std::string(argv[4]) == "--mock";
    const bool edits = argc > 4 && std::string(argv[4]) == "--edits";

    std::string error;
    const RavetPluginEntryV1 *entry = loadProduct(bundle + productFile, error);
    if (!entry) { std::fprintf(stderr, "product: %s\n", error.c_str()); return 1; }
    void *adapterModule = open(bundle + argv[2]);
    if (!adapterModule) { std::fprintf(stderr, "cannot load adapter %s\n", argv[2]); return 1; }
    auto descriptorFn = reinterpret_cast<const LV2_Descriptor *(*)(uint32_t)>(symbol(adapterModule, "lv2_descriptor"));
    CHECK(descriptorFn != nullptr);
    if (!descriptorFn) return 1;
    const LV2_Descriptor *descriptor = descriptorFn(0);
    CHECK(descriptor && std::string(descriptor->URI) == entry->product->lv2_uri);
    CHECK(descriptorFn(1) == nullptr);
    if (!descriptor) return 1;

    // Turtle agrees with the run-time port layout.
    const auto ports = portLayout(*entry);
    const std::string turtle = readFile(bundle + "plugin.ttl");
    const std::string manifest = readFile(bundle + "manifest.ttl");
    CHECK(manifest.find(std::string("<") + entry->product->lv2_uri + ">") != std::string::npos);
    CHECK(manifest.find(std::string("lv2:binary <") + argv[2] + ">") != std::string::npos);
    for (size_t i = 0; i < ports.size(); ++i) {
        const std::string expected = "lv2:index " + std::to_string(i) + " ;\n    lv2:symbol \"" + ports[i].symbol + "\"";
        CHECK(turtle.find(expected) != std::string::npos);
    }
    // Named values make an enumeration, even for two values (decision 0313).
    {
        RavetPluginParameterV1 toggle{};
        toggle.steps = 1; toggle.minimum = 0; toggle.maximum = 1;
        static const char *const names[] = {"Saw", "Square"};
        std::vector<RavetPluginValueNamesV1> records(entry->product->parameter_count, RavetPluginValueNamesV1{0, 0, nullptr});
        records[0] = {2, 0, names};
        RavetPluginEntryV1 copy = *entry;
        copy.value_names = records.data();
        const ValueKind named = valueKind(copy, 0, toggle);
        CHECK(named.enumeration && named.integral && !named.toggle);
        copy.value_names = nullptr;
        CHECK(valueKind(copy, 0, toggle).toggle && !valueKind(copy, 0, toggle).enumeration);
        copy.value_names = records.data();
        copy.byte_size = uint32_t(offsetof(RavetPluginEntryV1, value_names));  // an earlier table
        CHECK(valueKind(copy, 0, toggle).toggle);
    }

    Host host;
    const uint32_t inputs = entry->product->layouts[0].inputs, outputs = entry->product->layouts[0].outputs;
    const uint32_t frames = 1500;  // > maxBlockLength 256: exercises chunking
    std::vector<std::vector<float>> in(inputs, std::vector<float>(frames)), out(outputs, std::vector<float>(frames));
    uint32_t auxInputs = 0, auxOutputs = 0;  // auxiliary-bus channels, all buses
    for (const auto &port : ports) {
        if (port.kind == PortKind::AuxIn) ++auxInputs;
        if (port.kind == PortKind::AuxOut) ++auxOutputs;
    }
    std::vector<std::vector<float>> auxIn(auxInputs, std::vector<float>(frames)), auxOut(auxOutputs, std::vector<float>(frames));
    std::vector<float> controls(ports.size(), 0.f);
    Sequence events, midiOut(65536);
    LV2_Handle plugin = descriptor->instantiate(descriptor, 48000.0, bundle.c_str(), host.features.data());
    CHECK(plugin != nullptr);
    if (!plugin) return 1;
    void *dsp = nullptr;  // the mock's table instance behind `plugin`
    if (mock || edits) dsp = reinterpret_cast<void *(*)()>(symbol(open(bundle + productFile), "ravet_mock_last_instance"))();
    // Without urid:map (e.g. lv2apply) the plug-in runs; Atom ports and state are unused.
    {
        const LV2_Feature *none[] = {nullptr};
        LV2_Handle bare = descriptor->instantiate(descriptor, 48000.0, bundle.c_str(), none);
        CHECK(bare != nullptr);
        if (bare) {
            std::vector<std::vector<float>> bareIn(inputs, std::vector<float>(64, 0.25f)), bareOut(outputs, std::vector<float>(64, 9.f));
            std::vector<std::vector<float>> bareAuxIn(auxInputs, std::vector<float>(64, 0.25f)), bareAuxOut(auxOutputs, std::vector<float>(64, 9.f));
            std::vector<float> bareControls(ports.size(), 0.f);
            float notAnAtom = 0.f;  // lv2apply connects optional Atom ports to floats
            uint32_t i0 = 0, o0 = 0, a0 = 0, b0 = 0;
            for (uint32_t i = 0; i < ports.size(); ++i) {
                if (ports[i].kind == PortKind::AudioIn) descriptor->connect_port(bare, i, bareIn[i0++].data());
                else if (ports[i].kind == PortKind::AudioOut) descriptor->connect_port(bare, i, bareOut[o0++].data());
                else if (ports[i].kind == PortKind::AuxIn) descriptor->connect_port(bare, i, bareAuxIn[a0++].data());
                else if (ports[i].kind == PortKind::AuxOut) descriptor->connect_port(bare, i, bareAuxOut[b0++].data());
                else if (ports[i].kind == PortKind::EventsIn || ports[i].kind == PortKind::MidiOut) descriptor->connect_port(bare, i, &notAnAtom);
                else {
                    RavetPluginParameterV1 parameter{};
                    if (ports[i].kind != PortKind::Latency) entry->parameter(ports[i].parameter, &parameter);
                    bareControls[i] = ports[i].kind == PortKind::Enabled ? 1.f : float(parameter.default_value);
                    descriptor->connect_port(bare, i, &bareControls[i]);
                }
            }
            descriptor->activate(bare);
            for (int block = 0; block < 4; ++block) descriptor->run(bare, block ? 1 : 64);
            bool finite = notAnAtom == 0.f;
            for (auto &channel : bareOut) for (float v : channel) finite &= std::isfinite(v) && v != 9.f;
            for (auto &channel : bareAuxOut) for (float v : channel) finite &= std::isfinite(v) && v != 9.f;
            CHECK(finite);
            StateStore unused;
            const auto *iface = static_cast<const LV2_State_Interface *>(descriptor->extension_data(LV2_STATE__interface));
            CHECK(iface && iface->save(bare, StateStore::store, &unused, 0, nullptr) == LV2_STATE_ERR_NO_FEATURE);
            descriptor->deactivate(bare);
            descriptor->cleanup(bare);
        }
    }
    int32_t enabledPort = -1, latencyPort = -1, eventsPort = -1, midiPort = -1;
    std::map<std::string, uint32_t> bySymbol;
    uint32_t ai = 0, ao = 0, xi = 0, xo = 0;
    std::vector<uint32_t> auxInPorts, auxOutPorts;
    for (uint32_t i = 0; i < ports.size(); ++i) {
        bySymbol[ports[i].symbol] = i;
        switch (ports[i].kind) {
        case PortKind::AudioIn: descriptor->connect_port(plugin, i, in[ai++].data()); break;
        case PortKind::AudioOut: descriptor->connect_port(plugin, i, out[ao++].data()); break;
        case PortKind::AuxIn: auxInPorts.push_back(i); descriptor->connect_port(plugin, i, auxIn[xi++].data()); break;
        case PortKind::AuxOut: auxOutPorts.push_back(i); descriptor->connect_port(plugin, i, auxOut[xo++].data()); break;
        case PortKind::EventsIn: eventsPort = int32_t(i); descriptor->connect_port(plugin, i, events.seq()); break;
        case PortKind::MidiOut: midiPort = int32_t(i); descriptor->connect_port(plugin, i, midiOut.seq()); break;
        case PortKind::Latency: latencyPort = int32_t(i); descriptor->connect_port(plugin, i, &controls[i]); break;
        case PortKind::Parameter: case PortKind::Enabled: case PortKind::ParameterOut: case PortKind::ParameterReport: {
            RavetPluginParameterV1 parameter{};
            entry->parameter(ports[i].parameter, &parameter);
            controls[i] = float(parameter.default_value);
            if (ports[i].kind == PortKind::Enabled) { enabledPort = int32_t(i); controls[i] = 1.f; }
            descriptor->connect_port(plugin, i, &controls[i]);
        }
        }
    }
    CHECK(eventsPort >= 0 && latencyPort >= 0);
    for (uint32_t c = 0; c < inputs; ++c) for (uint32_t f = 0; f < frames; ++f) in[c][f] = 0.5f * std::sin(0.01f * float(f + 100 * c));
    for (uint32_t c = 0; c < auxInputs; ++c) for (uint32_t f = 0; f < frames; ++f) auxIn[c][f] = 0.25f * std::cos(0.02f * float(f + 50 * c));
    // Auxiliary ports come last but for the report ports of processor-editable
    // parameters, which follow them, so products without either keep their indexes.
    uint32_t reportPorts = 0;
    for (const auto &port : ports) if (port.kind == PortKind::ParameterReport) ++reportPorts;
    for (size_t i = 0; i < ports.size(); ++i) {
        if (ports[i].kind == PortKind::AuxIn || ports[i].kind == PortKind::AuxOut)
            CHECK(i >= ports.size() - reportPorts - auxInputs - auxOutputs && i < ports.size() - reportPorts);
        if (ports[i].kind == PortKind::ParameterReport) CHECK(i >= ports.size() - reportPorts);
    }
    CHECK(auxInputs + auxOutputs == [&] {
        uint32_t total = 0;
        for (uint32_t b = 0; b < entry->product->auxiliary_count; ++b)
            total += entry->product->auxiliaries[b].inputs + entry->product->auxiliaries[b].outputs;
        return total;
    }());
    auto run = [&](uint32_t n) {
        midiOut.prepareOutput();
        descriptor->run(plugin, n);
        events.clear(host);
    };
    const auto *stateIface = static_cast<const LV2_State_Interface *>(descriptor->extension_data(LV2_STATE__interface));
    CHECK(stateIface && stateIface->save && stateIface->restore);
    CHECK(descriptor->extension_data("urn:unknown") == nullptr);
    events.clear(host);
    descriptor->activate(plugin);

    // Decision 0312: the "RAVET Mock Edits" processor turns mode 2 (Hot) back to
    // 0 (Clean) itself. The value reaches the cache and the mode_out report
    // port; the host's own input keeps its value and does not re-trigger.
    if (edits) {
        void *instance = dsp;
        const uint32_t mode = bySymbol.at("mode"), report = bySymbol.at("mode_out");
        CHECK(ports[report].kind == PortKind::ParameterReport && ports[report].parameter == ports[mode].parameter);
        CHECK(report == ports.size() - 1 && ports[report].name == "Mode (Out)");
        CHECK(turtle.find("a lv2:OutputPort, lv2:ControlPort ;\n    lv2:index " + std::to_string(report) +
                          " ;\n    lv2:symbol \"mode_out\"") != std::string::npos);
        controls[mode] = 2.f;
        run(64);
        CHECK(controls[report] == 0.f && entry->get_value(instance, ports[mode].parameter) == 0.0);
        CHECK(controls[mode] == 2.f);
        controls[report] = 9.f;
        run(64);
        CHECK(controls[report] == 0.f && entry->get_value(instance, ports[mode].parameter) == 0.0);
        controls[mode] = 1.f;
        run(64);
        CHECK(controls[report] == 1.f);
        // The UI's mirror follows the report port, so the editor shows the change.
        void *uiModule = open(bundle + argv[3]);
        auto uiDescriptorFn = uiModule ? reinterpret_cast<const LV2UI_Descriptor *(*)(uint32_t)>(symbol(uiModule, "lv2ui_descriptor")) : nullptr;
        const LV2UI_Descriptor *ui = uiDescriptorFn ? uiDescriptorFn(0) : nullptr;
        CHECK(ui != nullptr);
        if (ui) {
            auto write = [](LV2UI_Controller, uint32_t, uint32_t, uint32_t, const void *) {};
            LV2_Feature parentFeature{LV2_UI__parent, nativeParent()};
            const LV2_Feature *uiFeatures[] = {&parentFeature, nullptr};
            LV2UI_Widget widget = nullptr;
            LV2UI_Handle handle = ui->instantiate(ui, descriptor->URI, bundle.c_str(), write, nullptr, &widget, uiFeatures);
            CHECK(handle != nullptr);
            if (handle) {
                void *mirror = reinterpret_cast<void *(*)()>(symbol(open(bundle + productFile), "ravet_mock_last_instance"))();
                const float hot = 2.f, clean = 0.f;
                ui->port_event(handle, mode, sizeof(float), 0, &hot);
                ui->port_event(handle, report, sizeof(float), 0, &clean);
                CHECK(mirror != instance && entry->get_value(mirror, ports[mode].parameter) == 0.0);
                ui->cleanup(handle);
            }
        }
        std::puts("PASS processor parameter changes: cache, report port, no re-trigger, UI mirror");
    }

    if (!mock) {
        if (std::string(entry->product->plugin_id)=="org.ravet.evidence-synth") {
            CHECK(inputs==0 && outputs==2 && midiPort>=0);
            events.midi(host,0,{0xb0,1,64}); events.midi(host,7,{0x90,60,127}); events.midi(host,17,{0x80,60,0});
            run(frames);
            const float amplitude=.25f*(64.f/127.f);
            for (const auto &channel:out) for (uint32_t f=0;f<frames;++f) {
                const float expected=f>=39 && f<103 ? ((f-39)%2 ? -amplitude : amplitude) : 0.f;
                CHECK(std::fabs(channel[f]-expected)<1e-7);
            }
            CHECK(controls[latencyPort]==32.f);
            uint32_t count=0;
            LV2_ATOM_SEQUENCE_FOREACH(midiOut.seq(),e) {
                CHECK(e->body.type==host.id(LV2_MIDI__MidiEvent) && e->body.size==3);
                const auto *bytes=static_cast<const uint8_t *>(LV2_ATOM_BODY_CONST(&e->body));
                const int expectedOffset[]={0,7,17}; const uint8_t expected[][3]={{0xb0,1,64},{0x90,60,127},{0x80,60,0}};
                CHECK(count<3);
                if (count<3) CHECK(e->time.frames==expectedOffset[count] && !std::memcmp(bytes,expected[count],3));
                ++count;
            }
            CHECK(count==3);
            controls[bySymbol.at("lookahead")]=0.f; run(frames); CHECK(controls[latencyPort]==0.f);
            std::puts("PASS evidence synth LV2 notes/CC, exact delayed audio/tail, Atom MIDI bytes/offsets, latency change");
        }
        run(frames);
        bool finite = true;
        for (auto &channel : out) for (float v : channel) finite &= std::isfinite(v);
        for (auto &channel : auxOut) for (float v : channel) finite &= std::isfinite(v);
        CHECK(finite);
        // Disconnected auxiliary ports (connectionOptional) still run.
        for (auto port : auxInPorts) descriptor->connect_port(plugin, port, nullptr);
        for (auto port : auxOutPorts) descriptor->connect_port(plugin, port, nullptr);
        run(frames);
        finite = true;
        for (auto &channel : out) for (float v : channel) finite &= std::isfinite(v);
        CHECK(finite);
        for (size_t c = 0; c < auxInPorts.size(); ++c) descriptor->connect_port(plugin, auxInPorts[c], auxIn[c].data());
        for (size_t c = 0; c < auxOutPorts.size(); ++c) descriptor->connect_port(plugin, auxOutPorts[c], auxOut[c].data());
        StateStore store;
        CHECK(stateIface->save(plugin, StateStore::store, &store, 0, nullptr) == LV2_STATE_SUCCESS);
        CHECK(store.values.size() == 1);
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &store, 0, nullptr) == LV2_STATE_SUCCESS);
        run(frames);
        // UI: open the product's editor in a native parent, idle, resize, close.
        const bool shipsUi = entry->product->editor_width && std::string(argv[3]) != "-";
        CHECK(shipsUi == (manifest.find("ui:binary") != std::string::npos));
        void *uiModule = shipsUi ? open(bundle + argv[3]) : nullptr;
        auto uiDescriptorFn = uiModule ? reinterpret_cast<const LV2UI_Descriptor *(*)(uint32_t)>(symbol(uiModule, "lv2ui_descriptor")) : nullptr;
        const LV2UI_Descriptor *ui = uiDescriptorFn ? uiDescriptorFn(0) : nullptr;
        CHECK(!shipsUi || (ui != nullptr) == (entry->product->editor_width != 0));
        if (ui) {
            struct Recorder { int writes = 0; } recorder;
            auto write = [](LV2UI_Controller c, uint32_t, uint32_t, uint32_t, const void *) { ++static_cast<Recorder *>(c)->writes; };
            void *parentView = nativeParent();
            LV2_Feature parentFeature{LV2_UI__parent, parentView};
            const LV2_Feature *uiFeatures[] = {&parentFeature, nullptr};
            LV2UI_Widget widget = nullptr;
            LV2UI_Handle handle = ui->instantiate(ui, descriptor->URI, bundle.c_str(), write, &recorder, &widget, uiFeatures);
            // Every platform hosts the editor in ui:parent (X11 on Linux and
            // other Unix, Cocoa on macOS, Win32 on Windows); the mock accepts
            // any parent, and without a matching child the parent is the widget.
#if defined(_WIN32)
            // A product's web editor needs the WebView2 runtime, which Wine
            // and some test machines lack; only the mock's widget is required.
            if (mock || (handle != nullptr && widget != nullptr)) CHECK(handle != nullptr && widget != nullptr);
            else std::printf("note: no editor widget (WebView2 runtime missing?)\n");
#else
            CHECK(handle != nullptr && widget != nullptr);
#endif
            std::printf("UI widget %p in parent %p\n", widget, parentView);
            if (handle) {
                for (uint32_t i = 0; i < ports.size(); ++i)
                    if (ports[i].kind == PortKind::Parameter || ports[i].kind == PortKind::Enabled)
                        ui->port_event(handle, i, sizeof(float), 0, &controls[i]);
                const auto *idle = static_cast<const LV2UI_Idle_Interface *>(ui->extension_data(LV2_UI__idleInterface));
                CHECK(idle != nullptr);
                for (int i = 0; idle && i < 10; ++i) CHECK(idle->idle(handle) == 0);
                CHECK(recorder.writes == 0);  // no editor interaction, so nothing written
                const auto *uiResize = static_cast<const LV2UI_Resize *>(ui->extension_data(LV2_UI__resize));
                if (uiResize && entry->product->editor_resizable)
                    CHECK(uiResize->ui_resize(handle, int(entry->product->editor_width * 2), int(entry->product->editor_height * 2)) == 0);
                ui->cleanup(handle);
            }
        }
        descriptor->deactivate(plugin);
        descriptor->cleanup(plugin);
        std::printf("ravet_lv2_contracts (smoke): %d checks, %d failures\n", checks, failures);
        return failures ? 1 : 0;
    }

    // ---- Mock product contracts ----
    auto *probe = reinterpret_cast<RavetMockProbe *(*)()>(symbol(open(bundle + productFile), "ravet_mock_probe"))();
    auto resetProbe = reinterpret_cast<void (*)()>(symbol(open(bundle + productFile), "ravet_mock_probe_reset"));
    auto lastInstance = reinterpret_cast<void *(*)()>(symbol(open(bundle + productFile), "ravet_mock_last_instance"));
    auto pushEdit = reinterpret_cast<void (*)(void *, uint32_t, uint32_t, double)>(symbol(open(bundle + productFile), "ravet_mock_push_edit"));
    CHECK(probe && resetProbe && lastInstance && pushEdit);
    if (!probe || !resetProbe || !lastInstance || !pushEdit) return 1;
    CHECK(dsp != nullptr);
    const bool auxiliary = entry->product->auxiliary_count != 0;  // the RavetMockAux variant
    const uint32_t gainPort = bySymbol.at("gain"), modePort = bySymbol.at("mode");
    // The aux variant keys "level" as "aux1_in_1", which the sidechain port owns.
    const uint32_t levelPort = bySymbol.at(auxiliary ? "p260" : "level");
    CHECK(ports[levelPort].kind == PortKind::ParameterOut && ports[levelPort].parameter == 3);
    CHECK(enabledPort >= 0 && midiPort >= 0);
    CHECK(ports.size() == 2 + 2 + 1 + 1 + 1 + 4 + (auxiliary ? 3 : 0));
    {
        // Indexes and symbols of the main ports do not depend on auxiliary buses.
        const char *symbols[] = {"in_1", "in_2", "out_1", "out_2", "events_in", "midi_out", "latency", "gain", "enabled", "mode"};
        for (uint32_t i = 0; i < 10; ++i) CHECK(ports[i].symbol == symbols[i]);
        CHECK(levelPort == 10);
    }
    CHECK(auxiliary == (turtle.find("lv2:isSideChain") != std::string::npos));
    CHECK(auxiliary == (turtle.find("@prefix pg:") != std::string::npos));  // groups only with auxiliary buses
    CHECK(turtle.find("lv2:designation lv2:enabled") != std::string::npos);
    CHECK(turtle.find("lv2:designation lv2:latency") != std::string::npos);
    CHECK(turtle.find("rdfs:label \"Fuzz\"") != std::string::npos);
    CHECK(turtle.find("units:unit units:db") != std::string::npos);
    CHECK(turtle.find("atom:supports time:Position, midi:MidiEvent") != std::string::npos);
    CHECK(turtle.find("a ui:") != std::string::npos);
    CHECK(probe->prepare_calls == 2 && probe->config.maximum_frames == 256 && probe->config.buses[0].inputs == 2 &&
          probe->config.buses[0].outputs == 2 && probe->config.sample_rate == 48000.0);
    CHECK(probe->config.bus_count == (auxiliary ? 3u : 1u));
    if (auxiliary)
        CHECK(probe->config.buses[1].inputs == 2 && probe->config.buses[1].outputs == 0 &&
              probe->config.buses[2].inputs == 0 && probe->config.buses[2].outputs == 1);

    // 1. First run sends every input control at offset 0, chunked at 256 frames.
    resetProbe();
    controls[gainPort] = -6.f;
    run(frames);
    CHECK(probe->process_calls == 6 && probe->max_frames_seen == 256);
    uint32_t parameterEvents = 0;
    for (uint32_t i = 0; i < probe->log_count; ++i) {
        const auto &e = probe->log[i];
        if (e.event.kind == RAVET_NATIVE_PARAMETER_VALUE) {
            ++parameterEvents;
            CHECK(e.call == 0 && e.event.offset == 0);
            if (e.event.parameter_id == 0x101) CHECK(e.event.value == -6.0);
            if (e.event.parameter_id == 0x102) CHECK(e.event.value == 0.0);  // enabled=1 → bypass off
        }
    }
    CHECK(parameterEvents == 3);  // gain, bypass, mode (level is read-only)
    const double gain = std::pow(10.0, -6.0 / 20.0);
    CHECK(std::fabs(out[0][1000] - float(in[0][1000] * gain)) < 1e-6f);
    CHECK(std::fabs(out[1][17] - float(in[1][17] * gain)) < 1e-6f);
    CHECK(controls[latencyPort] == 32.f);   // mode default 1
    CHECK(controls[levelPort] > 0.f);       // read-only parameter reaches its output port

    // 2. Unchanged controls send nothing; enabled=0 bypasses (inverted).
    resetProbe();
    run(frames);
    CHECK(probe->log_count == 0);
    controls[size_t(enabledPort)] = 0.f;
    run(frames);
    CHECK(probe->log_count == 1 && probe->log[0].event.parameter_id == 0x102 && probe->log[0].event.value == 1.0);
    CHECK(out[0][700] == in[0][700]);
    controls[size_t(enabledPort)] = 1.f;

    // 3. Stepped parameter and latency port.
    resetProbe();
    controls[modePort] = 3.f;
    run(64);
    CHECK(probe->log_count >= 1 && probe->log[probe->log_count - 1].event.parameter_id == 0x103 &&
          probe->log[probe->log_count - 1].event.value == 3.0);
    CHECK(controls[latencyPort] == 96.f);
    controls[modePort] = NAN;  // nonfinite control is ignored
    resetProbe();
    run(64);
    CHECK(probe->log_count == 0);
    controls[modePort] = 3.f;

    // 4. MIDI in (timed, chunk-relative) and echoed out at the absolute frame.
    resetProbe();
    events.clear(host);
    events.midi(host, 10, {0x90, 60, 100});
    events.midi(host, 300, {0x80, 60, 0});
    // SysEx (the mock declares it): one SysEx7 record, echoed as a whole message.
    events.midi(host, 301, {0xF0, 1, 2, 3, 4, 5, 6, 7, 0xF7});
    events.midi(host, 302, {0x90, 200, 1});    // invalid data byte: skipped
    midiOut.prepareOutput();
    descriptor->run(plugin, 512);
    events.clear(host);
    uint32_t midiEvents = 0;
    for (uint32_t i = 0; i < probe->log_count; ++i) {
        const auto &e = probe->log[i];
        if (e.event.kind != RAVET_NATIVE_MIDI) continue;
        ++midiEvents;
        if (midiEvents == 1) CHECK(e.call == 0 && e.event.offset == 10 && e.event.detail == 3 && e.event.words[0] == (0x90u | 60u << 8 | 100u << 16));
        if (midiEvents == 2) CHECK(e.call == 1 && e.event.offset == 300 - 256 && e.event.words[0] == (0x80u | 60u << 8));
    }
    CHECK(midiEvents == 2);
    std::vector<RavetNativeEventV1> sysex;
    for (uint32_t i = 0; i < probe->log_count; ++i)
        if (probe->log[i].event.kind == RAVET_NATIVE_UMP) sysex.push_back(probe->log[i].event);
    // Seven payload bytes: Start (1-6) and End (7), at the chunk-relative offset.
    CHECK(sysex.size() == 2 && sysex[0].offset == 301 - 256 && sysex[0].detail == 2);
    CHECK(sysex.size() == 2 && sysex[0].words[0] == 0x30160102u && sysex[0].words[1] == 0x03040506u);
    CHECK(sysex.size() == 2 && sysex[1].words[0] == 0x30310700u && sysex[1].words[1] == 0);
    {
        std::vector<std::pair<int64_t, uint32_t>> seen;
        std::vector<uint8_t> echoed;
        LV2_ATOM_SEQUENCE_FOREACH(midiOut.seq(), event) {
            CHECK(event->body.type == host.id(LV2_MIDI__MidiEvent));
            seen.push_back({event->time.frames, event->body.size});
            if (event->body.size > 3) {
                const auto *bytes = static_cast<const uint8_t *>(LV2_ATOM_BODY_CONST(&event->body));
                echoed.assign(bytes, bytes + event->body.size);
            }
        }
        CHECK(seen.size() == 3 && seen[0].first == 10 && seen[1].first == 300 && seen[0].second == 3);
        CHECK(seen.size() == 3 && seen[2].first == 301 && seen[2].second == 9);
        CHECK((echoed == std::vector<uint8_t>{0xF0, 1, 2, 3, 4, 5, 6, 7, 0xF7}));
    }

    // 5. time:Position → transport; extrapolated between reports; mid-block split.
    resetProbe();
    events.clear(host);
    events.position(host, 0, 120.f, 1.f, 8.0, 48000);
    midiOut.prepareOutput();
    descriptor->run(plugin, 240);
    events.clear(host);
    CHECK(probe->transport_count == 1);
    {
        const auto &t = probe->transport[0];
        CHECK((t.present & RAVET_TRANSPORT_TEMPO) && t.tempo == 120.0);
        CHECK((t.present & RAVET_TRANSPORT_PLAYING) && (t.flags & RAVET_TRANSPORT_FLAG_PLAYING));
        CHECK((t.present & RAVET_TRANSPORT_BEATS) && t.beat_position == 8.0);
        CHECK((t.present & RAVET_TRANSPORT_SAMPLES) && t.sample_position == 48000);
        CHECK((t.present & RAVET_TRANSPORT_SIGNATURE) && t.signature_numerator == 4 && t.signature_denominator == 4);
    }
    resetProbe();
    run(240);  // no new position: advanced by 240 frames at 120 bpm / 48 kHz = 0.01 beats
    CHECK(probe->transport_count == 1 && std::fabs(probe->transport[0].beat_position - 8.01) < 1e-9 &&
          probe->transport[0].sample_position == 48240);
    resetProbe();
    events.clear(host);
    events.position(host, 100, 90.f, 0.f, 2.0, 0);  // stops mid-block
    midiOut.prepareOutput();
    descriptor->run(plugin, 200);
    events.clear(host);
    CHECK(probe->process_calls == 2 && probe->transport_count == 2);
    CHECK(probe->transport[0].tempo == 120.0 && (probe->transport[0].flags & RAVET_TRANSPORT_FLAG_PLAYING));
    CHECK(probe->transport[1].tempo == 90.0 && !(probe->transport[1].flags & RAVET_TRANSPORT_FLAG_PLAYING) &&
          probe->transport[1].beat_position == 2.0);
    // Out-of-range host values saturate instead of overflowing integer
    // conversions or the extrapolated frame and bar (undefined behaviour).
    resetProbe();
    events.clear(host);
    events.doublePosition(host, 0, {{LV2_TIME__frame, 1e300}, {LV2_TIME__speed, 1e300}, {LV2_TIME__beat, 0.0},
                                    {LV2_TIME__bar, 1e300}, {LV2_TIME__barBeat, 0.0}, {LV2_TIME__beatsPerBar, 4.0},
                                    {LV2_TIME__beatUnit, 1e12}, {LV2_TIME__beatsPerMinute, 120.0}});
    run(240);
    run(240);  // extrapolated from the saturated report
    CHECK(probe->transport_count == 2);
    for (uint32_t i = 0; i < 2 && i < probe->transport_count; ++i) {
        const auto &t = probe->transport[i];
        CHECK((t.present & RAVET_TRANSPORT_SAMPLES) && t.sample_position == INT64_MAX);
        CHECK(!(t.present & RAVET_TRANSPORT_SIGNATURE) && !(t.present & RAVET_TRANSPORT_BAR));
    }
    events.doublePosition(host, 0, {{LV2_TIME__frame, -1e300}, {LV2_TIME__speed, 0.0}, {LV2_TIME__bar, -1e300}});
    resetProbe();
    run(64);
    CHECK(probe->transport_count == 1 && probe->transport[0].sample_position == INT64_MIN);
    events.position(host, 0, 120.f, 0.f, 0.0, 0);  // back to an ordinary stopped transport
    run(64);

    // 6. State: one atom:Chunk property; restore wins over stale ports.
    StateStore store;
    controls[gainPort] = -12.f;
    run(64);
    CHECK(stateIface->save(plugin, StateStore::store, &store, 0, nullptr) == LV2_STATE_SUCCESS);
    CHECK(store.values.size() == 1 && store.values.count(host.id(stateKey)) &&
          store.types[host.id(stateKey)] == host.id(LV2_ATOM__Chunk) &&
          (store.flags[host.id(stateKey)] & LV2_STATE_IS_POD) && (store.flags[host.id(stateKey)] & LV2_STATE_IS_PORTABLE));
    CHECK(store.values.begin()->second.size() == 40 && !std::memcmp(store.values.begin()->second.data(), "MOCKSTA1", 8));
    controls[gainPort] = 6.f;
    run(64);
    CHECK(entry->get_value(dsp, 0) == 6.0);  // port change reached the cache (saved state includes it)
    CHECK(stateIface->restore(plugin, StateStore::retrieve, &store, 0, nullptr) == LV2_STATE_SUCCESS);
    CHECK(entry->get_value(dsp, 0) == -12.0);
    resetProbe();
    run(64);  // port still at 6 dB: taken as baseline, restore stands
    CHECK(probe->log_count == 0 && entry->get_value(dsp, 0) == -12.0);
    controls[gainPort] = 3.f;
    run(64);  // a later port change wins
    CHECK(entry->get_value(dsp, 0) == 3.0);
    {
        StateStore wrong = store;
        wrong.types[host.id(stateKey)] = host.id(LV2_ATOM__Int);
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &wrong, 0, nullptr) == LV2_STATE_ERR_BAD_TYPE);
        StateStore corrupt = store;
        corrupt.values[host.id(stateKey)][0] = 'X';
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &corrupt, 0, nullptr) == LV2_STATE_ERR_UNKNOWN);
        StateStore empty;
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &empty, 0, nullptr) == LV2_STATE_SUCCESS);
        CHECK(entry->get_value(dsp, 0) == 3.0);
        // State an earlier version saved under the product's legacy property
        // loads when RAVET's property is absent, and never overrides it.
        const uint32_t legacyKey = host.id("urn:ravet:mock#legacy");
        StateStore legacy;
        legacy.values[legacyKey] = store.values[host.id(stateKey)];
        const double older = -6.0;
        std::memcpy(legacy.values[legacyKey].data() + 8, &older, sizeof older);
        legacy.types[legacyKey] = host.id(LV2_ATOM__Chunk);
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &legacy, 0, nullptr) == LV2_STATE_SUCCESS);
        CHECK(entry->get_value(dsp, 0) == -6.0);
        StateStore both = store;
        both.values[legacyKey] = legacy.values[legacyKey];
        both.types[legacyKey] = legacy.types[legacyKey];
        CHECK(stateIface->restore(plugin, StateStore::retrieve, &both, 0, nullptr) == LV2_STATE_SUCCESS);
        CHECK(entry->get_value(dsp, 0) == -12.0);
        run(64);  // the ports (still at 3 dB) become the baseline again
    }

    // 7. Zero-frame run delivers control changes; disconnected input reads silence.
    resetProbe();
    controls[gainPort] = 0.f;
    descriptor->run(plugin, 0);
    CHECK(probe->process_calls == 1 && probe->last_frames == 0 && probe->log_count == 1);
    descriptor->connect_port(plugin, 0, nullptr);
    run(32);
    CHECK(out[0][5] == 0.f);
    descriptor->connect_port(plugin, 0, in[0].data());
    CHECK(probe->last_bus_count == (auxiliary ? 3u : 1u));

    // 7b. Auxiliary buses: ports, Turtle, every bus in every block, and
    // silence/scratch for disconnected auxiliary ports.
    if (auxiliary) {
        CHECK(auxInPorts.size() == 2 && auxInPorts[0] == 11 && auxInPorts[1] == 12 && auxOutPorts.size() == 1 && auxOutPorts[0] == 13);
        CHECK(ports[11].symbol == "aux1_in_1" && ports[11].name == "Sidechain Left" && ports[11].sideChain);
        CHECK(ports[12].symbol == "aux1_in_2" && ports[12].name == "Sidechain Right" && ports[12].sideChain);
        CHECK(ports[13].symbol == "aux2_out_1" && ports[13].name == "Direct" && !ports[13].sideChain);
        auto block = [&](const std::string &symbol) {
            const auto at = turtle.find("lv2:symbol \"" + symbol + "\"");
            return at == std::string::npos ? std::string() : turtle.substr(at, turtle.find("\n  ]", at) - at);
        };
        for (const char *symbol : {"aux1_in_1", "aux1_in_2"}) {
            const std::string text = block(symbol);
            CHECK(text.find("lv2:portProperty lv2:connectionOptional, lv2:isSideChain") != std::string::npos);
        }
        CHECK(block("aux2_out_1").find("lv2:portProperty lv2:connectionOptional") != std::string::npos);
        CHECK(block("aux2_out_1").find("isSideChain") == std::string::npos);
        CHECK(turtle.find("a lv2:InputPort, lv2:AudioPort ;\n    lv2:index 11 ;") != std::string::npos);
        CHECK(turtle.find("a lv2:OutputPort, lv2:AudioPort ;\n    lv2:index 13 ;") != std::string::npos);
        CHECK(block("p260").find("lv2:name \"Level\"") != std::string::npos);
        // Port groups: the stereo sidechain is pg:sideChainOf the main input
        // group, which exists only because of it; Direct is a mono group.
        const std::string g = std::string(entry->product->lv2_uri) + "#";
        CHECK(turtle.find("  pg:mainInput <" + g + "main_in> ;\n") != std::string::npos);
        CHECK(block("in_1").find("pg:group <" + g + "main_in> ;\n    lv2:designation pg:left") != std::string::npos);
        CHECK(block("in_2").find("pg:group <" + g + "main_in> ;\n    lv2:designation pg:right") != std::string::npos);
        CHECK(block("out_1").find("pg:group") == std::string::npos);
        CHECK(block("aux1_in_1").find("pg:group <" + g + "aux1_in> ;\n    lv2:designation pg:left") != std::string::npos);
        CHECK(block("aux1_in_2").find("pg:group <" + g + "aux1_in> ;\n    lv2:designation pg:right") != std::string::npos);
        CHECK(block("aux2_out_1").find("pg:group <" + g + "aux2_out> ;\n    lv2:designation pg:center") != std::string::npos);
        CHECK(turtle.find("<" + g + "main_in>\n  a pg:InputGroup, pg:StereoGroup ;\n  lv2:symbol \"main_in\" ;\n"
                          "  rdfs:label \"Input\" .\n") != std::string::npos);
        CHECK(turtle.find("<" + g + "aux1_in>\n  a pg:InputGroup, pg:StereoGroup ;\n  lv2:symbol \"aux1_in\" ;\n"
                          "  rdfs:label \"Sidechain\" ;\n  pg:sideChainOf <" + g + "main_in> .\n") != std::string::npos);
        CHECK(turtle.find("<" + g + "aux2_out>\n  a pg:OutputGroup, pg:MonoGroup ;\n  lv2:symbol \"aux2_out\" ;\n"
                          "  rdfs:label \"Direct\" .\n") != std::string::npos);

        // Direct = Sidechain L + R, in every chunk; the main bus is unchanged.
        resetProbe();
        run(frames);
        CHECK(probe->process_calls == 6 && probe->last_bus_count == 3);
        CHECK(probe->last_buses[0].inputs == 2 && probe->last_buses[0].outputs == 2 && probe->last_buses[1].inputs == 2 &&
              probe->last_buses[1].outputs == 0 && probe->last_buses[2].inputs == 0 && probe->last_buses[2].outputs == 1);
        bool exact = true;
        for (uint32_t f = 0; f < frames; ++f) exact &= auxOut[0][f] == auxIn[0][f] + auxIn[1][f];
        CHECK(exact);
        CHECK(std::fabs(out[0][1000] - in[0][1000]) < 1e-6f && out[0][1000] != 0.f);  // gain 0 dB

        // A disconnected sidechain channel reads silence.
        descriptor->connect_port(plugin, auxInPorts[1], nullptr);
        run(frames);
        exact = true;
        for (uint32_t f = 0; f < frames; ++f) exact &= auxOut[0][f] == auxIn[0][f];
        CHECK(exact);
        descriptor->connect_port(plugin, auxInPorts[0], nullptr);
        run(frames);
        exact = true;
        for (uint32_t f = 0; f < frames; ++f) exact &= auxOut[0][f] == 0.f;
        CHECK(exact);

        // A disconnected auxiliary output goes to scratch; the main bus still runs.
        descriptor->connect_port(plugin, auxInPorts[0], auxIn[0].data());
        descriptor->connect_port(plugin, auxInPorts[1], auxIn[1].data());
        descriptor->connect_port(plugin, auxOutPorts[0], nullptr);
        std::fill(auxOut[0].begin(), auxOut[0].end(), 7.f);
        std::fill(out[0].begin(), out[0].end(), 7.f);
        resetProbe();
        run(frames);
        CHECK(probe->process_calls == 6 && probe->last_bus_count == 3);
        CHECK(auxOut[0][10] == 7.f);
        CHECK(std::fabs(out[0][1000] - in[0][1000]) < 1e-6f);
        descriptor->connect_port(plugin, auxOutPorts[0], auxOut[0].data());

        // A zero-frame run still passes every bus.
        resetProbe();
        descriptor->run(plugin, 0);
        controls[gainPort] = -1.f;
        descriptor->run(plugin, 0);
        CHECK(probe->process_calls == 1 && probe->last_frames == 0 && probe->last_bus_count == 3);
        controls[gainPort] = 0.f;
        run(32);
    }

    // 7c. Disconnected outputs (main and auxiliary) each get their own
    // scratch channel: the outputs the table receives never overlap.
    {
        std::vector<uint32_t> outputPorts;
        for (uint32_t i = 0; i < ports.size(); ++i)
            if (ports[i].kind == PortKind::AudioOut || ports[i].kind == PortKind::AuxOut) outputPorts.push_back(i);
        for (auto port : outputPorts) descriptor->connect_port(plugin, port, nullptr);
        resetProbe();
        run(frames);  // chunks of 256 frames
        CHECK(probe->last_output_count == outputPorts.size() && probe->last_frames > 0);
        bool disjoint = true;
        for (uint32_t i = 0; i < probe->last_output_count; ++i) {
            disjoint &= probe->last_outputs[i] != nullptr;
            for (uint32_t j = i + 1; j < probe->last_output_count; ++j) {
                const auto *a = probe->last_outputs[i], *b = probe->last_outputs[j];
                disjoint &= a + 256 <= b || b + 256 <= a;  // 256 = maximum block
            }
        }
        CHECK(disjoint);
        // Connected outputs are the host's buffers; null ones never are.
        for (uint32_t i = 0; i < probe->last_output_count; ++i) {
            for (auto &channel : out) CHECK(probe->last_outputs[i] < channel.data() || probe->last_outputs[i] >= channel.data() + frames);
            for (auto &channel : auxOut) CHECK(probe->last_outputs[i] < channel.data() || probe->last_outputs[i] >= channel.data() + frames);
        }
        uint32_t o = 0, x = 0;
        for (auto port : outputPorts)
            descriptor->connect_port(plugin, port, ports[port].kind == PortKind::AudioOut ? out[o++].data() : auxOut[x++].data());
        resetProbe();
        run(64);
        CHECK(probe->last_output_count == outputPorts.size() && probe->last_outputs[0] == out[0].data());
    }

    // 8. Deactivate/activate re-prepares.
    descriptor->deactivate(plugin);
    CHECK(probe->deactivate_calls == 1);
    descriptor->activate(plugin);
    CHECK(probe->prepare_calls == 1);  // probe reset above, so this is the re-prepare

    // ---- UI ----
    void *uiModule = open(bundle + argv[3]);
    CHECK(uiModule != nullptr);
    if (uiModule) {
        auto uiDescriptorFn = reinterpret_cast<const LV2UI_Descriptor *(*)(uint32_t)>(symbol(uiModule, "lv2ui_descriptor"));
        const LV2UI_Descriptor *ui = uiDescriptorFn ? uiDescriptorFn(0) : nullptr;
        CHECK(ui && std::string(ui->URI) == std::string(entry->product->lv2_uri) + "#ui");
        struct Written { uint32_t port; float value; };
        struct Recorder { std::vector<Written> writes; std::vector<std::pair<uint32_t, bool>> touches; int width = 0, height = 0; } recorder;
        auto write = [](LV2UI_Controller c, uint32_t port, uint32_t size, uint32_t protocol, const void *buffer) {
            if (size == sizeof(float) && protocol == 0) static_cast<Recorder *>(c)->writes.push_back({port, *static_cast<const float *>(buffer)});
        };
        LV2UI_Touch touch{&recorder, [](LV2UI_Feature_Handle h, uint32_t port, bool grabbed) {
                              static_cast<Recorder *>(h)->touches.push_back({port, grabbed});
                          }};
        LV2UI_Resize resize{&recorder, [](LV2UI_Feature_Handle h, int w, int height) {
                                static_cast<Recorder *>(h)->width = w; static_cast<Recorder *>(h)->height = height; return 0;
                            }};
        void *parentView = nativeParent();
        LV2_Feature parentFeature{LV2_UI__parent, parentView}, touchFeature{LV2_UI__touch, &touch}, resizeFeature{LV2_UI__resize, &resize};
        const LV2_Feature *uiFeatures[] = {&parentFeature, &touchFeature, &resizeFeature, nullptr};
        const LV2_Feature *noParent[] = {&touchFeature, nullptr};
        LV2UI_Widget widget = nullptr;
        if (ui) {
            CHECK(ui->instantiate(ui, descriptor->URI, bundle.c_str(), write, &recorder, &widget, noParent) == nullptr);
            CHECK(ui->instantiate(ui, "urn:other", bundle.c_str(), write, &recorder, &widget, uiFeatures) == nullptr);
            const uint32_t opensBefore = probe->editor_open_calls;
            LV2UI_Handle handle = ui->instantiate(ui, descriptor->URI, bundle.c_str(), write, &recorder, &widget, uiFeatures);
            CHECK(handle != nullptr);
            CHECK(probe->editor_open_calls == opensBefore + 1 && probe->editor_kind == expectedView &&
                  probe->editor_parent == parentView && probe->editor_width == 640 && probe->editor_height == 360);
            CHECK(widget == parentView);  // the mock adds no child view
            CHECK(recorder.width == 640 && recorder.height == 360);
            if (handle) {
                void *mirror = lastInstance();
                CHECK(mirror != dsp);
                const float gainValue = -20.f, enabledValue = 0.f;
                ui->port_event(handle, gainPort, sizeof(float), 0, &gainValue);
                ui->port_event(handle, uint32_t(enabledPort), sizeof(float), 0, &enabledValue);
                CHECK(entry->get_value(mirror, 0) == -20.0 && entry->get_value(mirror, 1) == 1.0);
                pushEdit(mirror, RAVET_PLUGIN_EDIT_BEGIN, 0, 0);
                pushEdit(mirror, RAVET_PLUGIN_EDIT_VALUE, 0, -3.0);
                pushEdit(mirror, RAVET_PLUGIN_EDIT_END, 0, 0);
                pushEdit(mirror, RAVET_PLUGIN_EDIT_VALUE, 1, 0.0);  // bypass off → enabled 1
                const auto *idle = static_cast<const LV2UI_Idle_Interface *>(ui->extension_data(LV2_UI__idleInterface));
                CHECK(idle && idle->idle(handle) == 0);
                CHECK(recorder.writes.size() == 2 && recorder.writes[0].port == gainPort && recorder.writes[0].value == -3.f &&
                      recorder.writes[1].port == uint32_t(enabledPort) && recorder.writes[1].value == 1.f);
                CHECK(recorder.touches.size() == 2 && recorder.touches[0].first == gainPort && recorder.touches[0].second &&
                      !recorder.touches[1].second);
                CHECK(probe->editor_idle_calls >= 1);
                const auto *uiResize = static_cast<const LV2UI_Resize *>(ui->extension_data(LV2_UI__resize));
                CHECK(uiResize && uiResize->ui_resize(handle, 800, 450) == 0 && probe->editor_width == 800 &&
                      probe->editor_height == 450);
                // Off the 640 x 360 aspect ratio or below the minimum: the editor
                // takes the fitted size and asks the host for it (decision 0313).
                CHECK(uiResize && uiResize->ui_resize(handle, 800, 500) == 0 && probe->editor_width == 800 &&
                      probe->editor_height == 450 && recorder.width == 800 && recorder.height == 450);
                CHECK(uiResize->ui_resize(handle, 10, 10) == 0 && probe->editor_width == 320 &&
                      probe->editor_height == 180 && recorder.width == 320 && recorder.height == 180);
                // The DSP side applies the written value as a normal control change.
                controls[gainPort] = recorder.writes[0].value;
                run(32);
                CHECK(entry->get_value(dsp, 0) == -3.0);
                const uint32_t closes = probe->editor_close_calls;
                ui->cleanup(handle);
                CHECK(probe->editor_close_calls == closes + 1);
            }
        }
    }

    descriptor->deactivate(plugin);
    descriptor->cleanup(plugin);
    std::printf("ravet_lv2_contracts (mock): %d checks, %d failures\n", checks, failures);
    return failures ? 1 : 0;
}
