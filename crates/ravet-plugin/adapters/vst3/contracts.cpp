#define RAVET_VST3_CONTRACT_TEST 1
#include "adapter.cpp"
#include "public.sdk/source/common/memorystream.h"
#include "public.sdk/source/vst/hosting/hostclasses.h"
#include "public.sdk/source/vst/hosting/parameterchanges.h"
#include "public.sdk/source/vst/hosting/eventlist.h"
#include <cstdio>
#include <cstdlib>
#include <atomic>
#include <new>
// Allocation failure injection: every host-facing method that allocates must
// report failure instead of letting std::bad_alloc unwind into the host.
static std::atomic<bool> failAllocations{false};
void* operator new(std::size_t size) {
    if (failAllocations.load(std::memory_order_relaxed)) throw std::bad_alloc();
    if (void* memory = std::malloc(size ? size : 1)) return memory;
    throw std::bad_alloc();
}
void operator delete(void* memory) noexcept { std::free(memory); }
void operator delete(void* memory, std::size_t) noexcept { std::free(memory); }
namespace ravet_mock {
extern std::array<RavetNativeEventV1, 1024> received;
extern uint32_t receivedCount, processCalls, closed, idled, preparedBuses;
extern std::vector<void*> created;
extern void* opened;
extern RavetPluginProductV1 product;
extern RavetPluginNotesV1 notes;
extern RavetPluginPresetsV1 presets;
extern RavetPluginEditorSizeV1 editorSize;
extern uint32_t noteOutput;
extern const RavetPluginAuxiliaryBusV1 auxiliaries[2];
double extra(const void* p);
void setExtra(void* p, double value);
}
using namespace ravet::plugin::vst3;
#define CHECK(x) do { if (!(x)) { std::fprintf(stderr, "FAIL line %d: %s\n", __LINE__, #x); std::abort(); } } while (0)
class Handler final : public FObject, public IComponentHandler {
public:
    std::vector<int> edits;
    uint32_t restarts = 0, valueRestarts = 0;
    tresult PLUGIN_API beginEdit(ParamID id) override { CHECK(id == 101); edits.push_back(0); return kResultOk; }
    tresult PLUGIN_API performEdit(ParamID id, ParamValue v) override { CHECK(id == 101 && v == .75); edits.push_back(1); return kResultOk; }
    tresult PLUGIN_API endEdit(ParamID id) override { CHECK(id == 101); edits.push_back(2); return kResultOk; }
    tresult PLUGIN_API restartComponent(int32 flags) override {
        if (flags == kParamValuesChanged) { ++valueRestarts; return kResultOk; }
        CHECK(flags == kLatencyChanged); ++restarts; return kResultOk;
    }
    OBJ_METHODS(Handler, FObject)
    DEFINE_INTERFACES DEF_INTERFACE(IComponentHandler) END_DEFINE_INTERFACES(FObject)
    REFCOUNT_METHODS(FObject)
};
// A stereo sidechain and a stereo auxiliary output after the main bus: kAux
// buses, not default-active, fixed arrangements, every bus passed to the table
// with silent inputs and discarded scratch outputs for buses the host leaves out.
static void auxiliaryContracts(FUnknown* host) {
    ravet_mock::product.auxiliary_count = 2; ravet_mock::product.auxiliaries = ravet_mock::auxiliaries;
    CHECK(validTable(entry()));
    auto component = owned(new ravet::plugin::vst3::Component);
    CHECK(component->initialize(host) == kResultOk);
    CHECK(component->getBusCount(kAudio, kInput) == 2 && component->getBusCount(kAudio, kOutput) == 2);
    BusInfo bus{};
    CHECK(component->getBusInfo(kAudio, kInput, 0, bus) == kResultOk && bus.busType == kMain && (bus.flags & BusInfo::kDefaultActive));
    CHECK(component->getBusInfo(kAudio, kInput, 1, bus) == kResultOk && bus.busType == kAux &&
          !(bus.flags & BusInfo::kDefaultActive) && bus.channelCount == 2 && utf8(bus.name) == "Sidechain");
    CHECK(component->getBusInfo(kAudio, kOutput, 1, bus) == kResultOk && bus.busType == kAux &&
          !(bus.flags & BusInfo::kDefaultActive) && bus.channelCount == 2 && utf8(bus.name) == "Aux Out");
    SpeakerArrangement mono = SpeakerArr::kMono, stereo = SpeakerArr::kStereo, arrangement = 0;
    SpeakerArrangement ins[] = {mono, stereo}, outs[] = {mono, stereo}, monoSidechain[] = {mono, mono};
    // Main-only lists set the main bus and keep the declared auxiliary arrangements.
    CHECK(component->setBusArrangements(&mono, 1, &mono, 1) == kResultOk);
    CHECK(component->getBusArrangement(kInput, 0, arrangement) == kResultOk && arrangement == mono);
    CHECK(component->getBusArrangement(kInput, 1, arrangement) == kResultOk && arrangement == stereo);
    CHECK(component->getBusArrangement(kOutput, 0, arrangement) == kResultOk && arrangement == mono);
    CHECK(component->getBusArrangement(kOutput, 1, arrangement) == kResultOk && arrangement == stereo);
    CHECK(component->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
    CHECK(component->getBusArrangement(kInput, 0, arrangement) == kResultOk && arrangement == stereo);
    // Wrong auxiliary arrangements, a mismatched main bus, and partial lists reject.
    SpeakerArrangement threeIns[] = {mono, stereo, stereo};
    CHECK(component->setBusArrangements(monoSidechain, 2, outs, 2) == kResultFalse);
    CHECK(component->setBusArrangements(&mono, 1, &stereo, 1) == kResultFalse);
    CHECK(component->setBusArrangements(ins, 2, &mono, 1) == kResultFalse);
    CHECK(component->setBusArrangements(threeIns, 3, outs, 2) == kResultFalse);
    CHECK(component->getBusArrangement(kInput, 0, arrangement) == kResultOk && arrangement == stereo);
    CHECK(component->setBusArrangements(ins, 2, outs, 2) == kResultOk);
    CHECK(component->getBusArrangement(kInput, 0, arrangement) == kResultOk && arrangement == mono);
    CHECK(component->getBusArrangement(kInput, 1, arrangement) == kResultOk && arrangement == stereo);
    CHECK(component->getBusArrangement(kOutput, 1, arrangement) == kResultOk && arrangement == stereo);
    ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
    CHECK(component->setupProcessing(setup) == kResultOk && ravet_mock::preparedBuses == 3);
    CHECK(component->activateBus(kAudio, kInput, 1, true) == kResultTrue);
    CHECK(component->activateBus(kAudio, kOutput, 1, true) == kResultTrue);
    CHECK(component->activateBus(kAudio, kInput, 2, true) != kResultTrue);
    CHECK(component->setActive(true) == kResultOk && component->setProcessing(true) == kResultOk);
    float mainIn[17], mainOut[17], left[17], right[17], auxLeft[17], auxRight[17];
    std::fill_n(mainIn, 17, 2.f); std::fill_n(left, 17, 3.f); std::fill_n(right, 17, 4.f);
    auto refill = [&] { std::fill_n(mainOut, 17, 99.f); std::fill_n(auxLeft, 17, 99.f); std::fill_n(auxRight, 17, 99.f); };
    float* mainInputs[] = {mainIn}; float* mainOutputs[] = {mainOut};
    float* sidechain[] = {left, right}; float* auxOutputs[] = {auxLeft, auxRight};
    AudioBusBuffers inputs[2]{}, outputs[2]{};
    inputs[0].numChannels = outputs[0].numChannels = 1; inputs[0].channelBuffers32 = mainInputs; outputs[0].channelBuffers32 = mainOutputs;
    inputs[1].numChannels = outputs[1].numChannels = 2; inputs[1].channelBuffers32 = sidechain; outputs[1].channelBuffers32 = auxOutputs;
    ProcessData data{}; data.numSamples = 16; data.symbolicSampleSize = kSample32; data.numInputs = data.numOutputs = 2;
    data.inputs = inputs; data.outputs = outputs;
    auto unchanged = [&] { return auxLeft[0] == 99.f && auxLeft[15] == 99.f && auxRight[15] == 99.f; };
    // Active buses: host buffers reach the processor (aux output copies the sidechain).
    refill(); outputs[1].silenceFlags = 3;
    CHECK(component->process(data) == kResultOk);
    CHECK(mainOut[0] == 2.f && mainOut[15] == 2.f && mainOut[16] == 99.f);
    CHECK(auxLeft[0] == 3.f && auxLeft[15] == 3.f && auxRight[15] == 4.f && auxLeft[16] == 99.f && outputs[1].silenceFlags == 0);
    // Inactive sidechain: the processor receives silence.
    CHECK(component->activateBus(kAudio, kInput, 1, false) == kResultTrue);
    refill(); CHECK(component->process(data) == kResultOk);
    CHECK(auxLeft[0] == 0.f && auxRight[15] == 0.f && auxLeft[16] == 99.f);
    // Fewer buses than declared: the omitted ones use prepared buffers.
    CHECK(component->activateBus(kAudio, kInput, 1, true) == kResultTrue);
    data.numInputs = data.numOutputs = 1;
    refill(); CHECK(component->process(data) == kResultOk && mainOut[15] == 2.f && unchanged());
    data.numInputs = data.numOutputs = 2;
    // Inactive auxiliary output: its host buffer is left alone, scratch is discarded.
    CHECK(component->activateBus(kAudio, kOutput, 1, false) == kResultTrue);
    refill(); CHECK(component->process(data) == kResultOk && mainOut[15] == 2.f && unchanged());
    // Null channel pointers on an active sidechain fall back to silence.
    CHECK(component->activateBus(kAudio, kOutput, 1, true) == kResultTrue);
    inputs[1].channelBuffers32 = nullptr;
    refill(); CHECK(component->process(data) == kResultOk && auxLeft[0] == 0.f && auxRight[15] == 0.f);
    inputs[1].channelBuffers32 = sidechain;
    // An auxiliary output aliasing the main output is rejected and silenced.
    auxOutputs[1] = mainOut;
    refill(); CHECK(component->process(data) == kResultFalse && mainOut[0] == 0.f && mainOut[15] == 0.f && auxLeft[15] == 0.f);
    auxOutputs[1] = auxRight;
    // Zero-frame flush with omitted audio directions.
    ProcessData flush{}; flush.symbolicSampleSize = kSample32;
    CHECK(component->process(flush) == kResultOk);
    CHECK(component->setProcessing(false) == kResultOk && component->setActive(false) == kResultOk);
    // Re-arranging the main bus keeps the auxiliary buses and their activation.
    SpeakerArrangement stereoIns[] = {stereo, stereo}, stereoOuts[] = {stereo, stereo};
    CHECK(component->setBusArrangements(stereoIns, 2, stereoOuts, 2) == kResultOk);
    CHECK(component->getBusInfo(kAudio, kInput, 1, bus) == kResultOk && bus.busType == kAux && utf8(bus.name) == "Sidechain");
    CHECK(component->terminate() == kResultOk);
    ravet_mock::product.auxiliary_count = 0; ravet_mock::product.auxiliaries = nullptr;
}
// `count` stereo output-only auxiliary buses (a multi-output instrument's
// stems): 1 + count output buses, a configuration with every bus, and every
// host output buffer mapped; more than the bus limit is refused.
static void stemOutputContracts(FUnknown* host, uint32_t count) {
    constexpr uint32_t limit = RAVET_NATIVE_PROCESSOR_MAX_BUSES - 1;
    std::vector<std::string> names;
    for (uint32_t i = 0; i <= limit; ++i) names.push_back("Out " + std::to_string(i + 1));
    std::vector<RavetPluginAuxiliaryBusV1> stems(limit + 1);
    for (uint32_t i = 0; i <= limit; ++i) stems[i] = {names[i].c_str(), 0, 2};
    ravet_mock::product.auxiliaries = stems.data();
    ravet_mock::product.auxiliary_count = limit + 1; CHECK(!validTable(entry()));
    ravet_mock::product.auxiliary_count = count; CHECK(validTable(entry()));
    const int32 buses = int32(count) + 1;
    const size_t busCount = size_t(buses);
    auto component = owned(new ravet::plugin::vst3::Component);
    CHECK(component->initialize(host) == kResultOk);
    CHECK(component->getBusCount(kAudio, kInput) == 1 && component->getBusCount(kAudio, kOutput) == buses);
    BusInfo bus{};
    for (int32 i = 1; i < buses; ++i)
        CHECK(component->getBusInfo(kAudio, kOutput, i, bus) == kResultOk && bus.busType == kAux &&
              bus.channelCount == 2 && utf8(bus.name) == names[size_t(i - 1)]);
    CHECK(component->getBusInfo(kAudio, kOutput, buses, bus) != kResultOk);
    ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
    // The mock accepts only RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(buses).
    CHECK(component->setupProcessing(setup) == kResultOk && ravet_mock::preparedBuses == uint32_t(buses));
    for (int32 i = 1; i < buses; ++i) CHECK(component->activateBus(kAudio, kOutput, i, true) == kResultTrue);
    CHECK(component->setActive(true) == kResultOk && component->setProcessing(true) == kResultOk);
    float mainIn[2][16];
    std::vector<std::array<std::array<float, 16>, 2>> samples(busCount);
    float* mainInputs[] = {mainIn[0], mainIn[1]};
    std::vector<std::array<float*, 2>> pointers(busCount);
    AudioBusBuffers inputs[1]{};
    std::vector<AudioBusBuffers> outputs(busCount);
    inputs[0].numChannels = 2; inputs[0].channelBuffers32 = mainInputs;
    for (int i = 0; i < 2; ++i) std::fill_n(mainIn[i], 16, 2.f);
    for (size_t b = 0; b < busCount; ++b) {
        for (int c = 0; c < 2; ++c) { samples[b][c].fill(99.f); pointers[b][c] = samples[b][c].data(); }
        outputs[b].numChannels = 2; outputs[b].channelBuffers32 = pointers[b].data();
    }
    ProcessData data{}; data.numSamples = 16; data.symbolicSampleSize = kSample32;
    data.numInputs = 1; data.numOutputs = buses; data.inputs = inputs; data.outputs = outputs.data();
    CHECK(component->process(data) == kResultOk);
    CHECK(samples[0][0][0] == 2.f && samples[0][1][15] == 2.f);
    // An auxiliary output aliasing another one is rejected and every output silenced.
    const size_t last = busCount - 1;
    pointers[last][1] = samples[last - 1][0].data();
    CHECK(component->process(data) == kResultFalse && samples[0][0][0] == 0.f && samples[last - 1][0][15] == 0.f);
    CHECK(component->setProcessing(false) == kResultOk && component->setActive(false) == kResultOk);
    CHECK(component->terminate() == kResultOk);
    ravet_mock::product.auxiliary_count = 0; ravet_mock::product.auxiliaries = nullptr;
}
// 64-bit processing: offered only for f64/both products with a table that has
// prepare_precision/process64; 64-bit buffers then reach process64 (including
// auxiliary buses), and the other sample size is rejected with silence.
static void precisionContracts(FUnknown* host) {
    {
        auto component = owned(new ravet::plugin::vst3::Component);
        CHECK(component->initialize(host) == kResultOk);
        CHECK(component->canProcessSampleSize(kSample32) == kResultTrue);
        CHECK(component->canProcessSampleSize(kSample64) == kResultFalse);
        ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample64;
        CHECK(component->setupProcessing(setup) == kResultFalse);
        CHECK(component->terminate() == kResultOk);
    }
    ravet_mock::product.precision = RAVET_PLUGIN_PRECISION_F64;
    ravet_mock::product.auxiliary_count = 2; ravet_mock::product.auxiliaries = ravet_mock::auxiliaries;
    // A table from before 0.2.0 (ending at editor_idle) stays f32-only.
    RavetPluginEntryV1 old = *entry(); old.byte_size = uint32_t(offsetof(RavetPluginEntryV1, prepare_precision));
    CHECK(validTable(&old) && !supports64(&old) && supports64(entry()));
    auto component = owned(new ravet::plugin::vst3::Component);
    CHECK(component->initialize(host) == kResultOk);
    CHECK(component->canProcessSampleSize(kSample64) == kResultTrue);
    SpeakerArrangement stereo = SpeakerArr::kStereo, ins[] = {stereo, stereo}, outs[] = {stereo, stereo};
    CHECK(component->setBusArrangements(ins, 2, outs, 2) == kResultOk);
    ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample64;
    CHECK(component->setupProcessing(setup) == kResultOk);
    CHECK(component->activateBus(kAudio, kInput, 1, true) == kResultTrue);
    CHECK(component->activateBus(kAudio, kOutput, 1, true) == kResultTrue);
    CHECK(component->setActive(true) == kResultOk && component->setProcessing(true) == kResultOk);
    // 0.1 + 1e-12 is not a float: the main output keeps it (gain 1).
    const double fine = 0.1 + 1e-12;
    double mainL[16], mainR[16], outL[16], outR[16], sideL[16], sideR[16], auxL[16], auxR[16];
    std::fill_n(mainL, 16, fine); std::fill_n(mainR, 16, -fine); std::fill_n(sideL, 16, 3.); std::fill_n(sideR, 16, 4.);
    std::fill_n(outL, 16, 99.); std::fill_n(outR, 16, 99.); std::fill_n(auxL, 16, 99.); std::fill_n(auxR, 16, 99.);
    double* mainInputs[] = {mainL, mainR}; double* mainOutputs[] = {outL, outR};
    double* sidechain[] = {sideL, sideR}; double* auxOutputs[] = {auxL, auxR};
    AudioBusBuffers inputs[2]{}, outputs[2]{};
    inputs[0].numChannels = outputs[0].numChannels = inputs[1].numChannels = outputs[1].numChannels = 2;
    inputs[0].channelBuffers64 = mainInputs; outputs[0].channelBuffers64 = mainOutputs;
    inputs[1].channelBuffers64 = sidechain; outputs[1].channelBuffers64 = auxOutputs;
    ProcessData data{}; data.numSamples = 16; data.symbolicSampleSize = kSample64; data.numInputs = data.numOutputs = 2;
    data.inputs = inputs; data.outputs = outputs;
    CHECK(component->process(data) == kResultOk);
    CHECK(outL[0] == fine && outL[15] == fine && outR[15] == -fine && auxL[15] == 3. && auxR[0] == 4.);
    // Inactive sidechain: double silence from prepared storage.
    CHECK(component->activateBus(kAudio, kInput, 1, false) == kResultTrue);
    CHECK(component->process(data) == kResultOk && auxL[0] == 0. && auxR[15] == 0.);
    CHECK(component->activateBus(kAudio, kInput, 1, true) == kResultTrue);
    // 32-bit data after a 64-bit setup is rejected and its outputs silenced.
    float floatL[16], floatR[16]; std::fill_n(floatL, 16, 99.f); std::fill_n(floatR, 16, 99.f);
    float* floatOutputs[] = {floatL, floatR};
    std::fill_n(outL, 16, 99.); outputs[0].channelBuffers32 = floatOutputs; data.symbolicSampleSize = kSample32;
    CHECK(component->process(data) == kResultFalse && outL[0] == 99.);
    data.symbolicSampleSize = kSample64;
    CHECK(component->setProcessing(false) == kResultOk && component->setActive(false) == kResultOk);
    // Back to 32-bit processing through prepare.
    setup.symbolicSampleSize = kSample32;
    CHECK(component->setupProcessing(setup) == kResultOk);
    CHECK(component->terminate() == kResultOk);
    ravet_mock::product.auxiliary_count = 0; ravet_mock::product.auxiliaries = nullptr;
    ravet_mock::product.precision = RAVET_PLUGIN_PRECISION_F32;
}
static void noteExpressionContracts(FUnknown* host) {
    auto controller = owned(new Controller);
    CHECK(controller->initialize(host) == kResultOk);
    // MIDI 1 products offer no note expressions.
    CHECK(controller->getNoteExpressionCount(0, 0) == 0);
    ravet_mock::notes.model = RAVET_PLUGIN_NOTE_MODEL_EXPRESSIVE;
    CHECK(controller->getNoteExpressionCount(0, 0) == 6 && controller->getNoteExpressionCount(0, 15) == 6);
    CHECK(controller->getNoteExpressionCount(1, 0) == 0 && controller->getNoteExpressionCount(0, 16) == 0);
    NoteExpressionTypeInfo info{};
    CHECK(controller->getNoteExpressionInfo(0, 0, 2, info) == kResultTrue && info.typeId == kTuningTypeID);
    CHECK(info.valueDesc.defaultValue == .5 && (info.flags & NoteExpressionTypeInfo::kIsBipolar));
    CHECK(controller->getNoteExpressionInfo(0, 0, 0, info) == kResultTrue && info.typeId == kVolumeTypeID && info.valueDesc.defaultValue == .25);
    CHECK(controller->getNoteExpressionInfo(0, 0, 6, info) == kResultFalse);
    // Tuning in semitones: 0.75 is +60; "-12" is 0.45.
    String128 text{}; CHECK(controller->getNoteExpressionStringByValue(0, 0, kTuningTypeID, .75, text) == kResultTrue);
    std::string narrow; for (auto c = text; *c; ++c) narrow.push_back(char(*c));
    CHECK(narrow == "60.000");
    String128 typed{}; const char* minus12 = "-12"; for (int i = 0; minus12[i]; ++i) typed[i] = TChar(minus12[i]);
    NoteExpressionValue value = 0.;
    CHECK(controller->getNoteExpressionValueByString(0, 0, kTuningTypeID, typed, value) == kResultTrue && std::abs(value - .45) < 1e-12);
    CHECK(controller->getNoteExpressionStringByValue(0, 0, kCustomStart, .5, text) == kResultFalse);
    PhysicalUIMap map[3] = {{kPUIXMovement, 0}, {kPUIYMovement, 0}, {kPUIPressure, 0}};
    PhysicalUIMapList list{3, map};
    CHECK(controller->getPhysicalUIMapping(0, 0, list) == kResultTrue);
    CHECK(map[0].noteExpressionTypeID == kTuningTypeID && map[1].noteExpressionTypeID == kBrightnessTypeID && map[2].noteExpressionTypeID == kInvalidTypeID);
    // A table from before 0.2.0 (ending at process64) has no note model.
    RavetPluginEntryV1 old = *entry(); old.byte_size = uint32_t(offsetof(RavetPluginEntryV1, notes));
    CHECK(validTable(&old) && noteModel(&old) == RAVET_PLUGIN_NOTE_MODEL_MIDI1 && noteModel(entry()) == RAVET_PLUGIN_NOTE_MODEL_EXPRESSIVE);
    CHECK(controller->terminate() == kResultOk);
    // The component asks expressive products for note events before preparing.
    {
        auto component = owned(new ravet::plugin::vst3::Component);
        CHECK(component->initialize(host) == kResultOk);
        ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
        ravet_mock::noteOutput = RAVET_PLUGIN_NOTE_OUTPUT_MIDI1;
        CHECK(component->setupProcessing(setup) == kResultOk && ravet_mock::noteOutput == RAVET_PLUGIN_NOTE_OUTPUT_NOTE_EVENTS);
        CHECK(component->terminate() == kResultOk);
    }
    ravet_mock::notes.model = RAVET_PLUGIN_NOTE_MODEL_MIDI1;
    {
        // MIDI 1 products keep MIDI output.
        auto component = owned(new ravet::plugin::vst3::Component);
        CHECK(component->initialize(host) == kResultOk);
        ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
        ravet_mock::noteOutput = RAVET_PLUGIN_NOTE_OUTPUT_MIDI1;
        CHECK(component->setupProcessing(setup) == kResultOk && ravet_mock::noteOutput == RAVET_PLUGIN_NOTE_OUTPUT_MIDI1);
        CHECK(component->terminate() == kResultOk);
    }
}
static std::string narrow(const TChar* text) {
    std::string out; for (auto c = text; *c; ++c) out.push_back(char(*c)); return out;
}
// Session restore: component state, the controller's copy of it, then
// controller state. Controller state carries parameter values to the
// component but never replaces product state the component saved beside them
// (the mock's extra field, which the controller's mirror never sees change).
static void controllerStateContracts(FUnknown* host) {
    const auto first = ravet_mock::created.size();
    auto component = owned(new ravet::plugin::vst3::Component); auto controller = owned(new Controller);
    CHECK(component->initialize(host) == kResultOk && controller->initialize(host) == kResultOk);
    void* own = ravet_mock::created[first];
    CHECK(component->connect(controller) == kResultOk && controller->connect(component) == kResultOk);
    ravet_mock::setExtra(own, 7.);
    CHECK(controller->setParamNormalized(101, .25) == kResultOk); // gain .5, sent to the component
    MemoryStream componentState; CHECK(component->getState(&componentState) == kResultOk);
    MemoryStream controllerState; CHECK(controller->getState(&controllerState) == kResultOk);
    CHECK(componentState.getSize() == 56 && controllerState.getSize() == 48);
    // Change everything, then restore the session.
    ravet_mock::setExtra(own, 0.); CHECK(controller->setParamNormalized(101, 1.) == kResultOk);
    componentState.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(component->setState(&componentState) == kResultOk);
    componentState.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(controller->setComponentState(&componentState) == kResultOk);
    controllerState.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(controller->setState(&controllerState) == kResultOk);
    CHECK(ravet_mock::extra(own) == 7.);
    MemoryStream restored; CHECK(component->getState(&restored) == kResultOk);
    CHECK(restored.getSize() == 56 && !std::memcmp(restored.getData(), componentState.getData(), 56));
    // Values only the controller state holds still reach the component.
    CHECK(controller->setParamNormalized(101, .75) == kResultOk); // gain 1.5
    MemoryStream later; CHECK(controller->getState(&later) == kResultOk);
    CHECK(controller->setParamNormalized(101, .25) == kResultOk);
    later.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(controller->setState(&later) == kResultOk);
    MemoryStream updated; CHECK(component->getState(&updated) == kResultOk);
    double gain = 0.; std::memcpy(&gain, static_cast<char*>(updated.getData()) + 8, 8);
    CHECK(gain == 1.5 && ravet_mock::extra(own) == 7. && controller->getParamNormalized(101) == .75);
    ravet_mock::setExtra(own, 0.);
    CHECK(controller->disconnect(component) == kResultOk && component->disconnect(controller) == kResultOk);
    CHECK(controller->terminate() == kResultOk && component->terminate() == kResultOk);
}
// Factory presets: the root unit's program list and the program-change
// parameter, which loads a preset into the controller's mirror and sends it
// to the component.
static void programContracts(FUnknown* host) {
    auto component = owned(new ravet::plugin::vst3::Component); auto controller = owned(new Controller);
    auto handler = owned(new Handler);
    CHECK(component->initialize(host) == kResultOk && controller->initialize(host) == kResultOk);
    CHECK(controller->setComponentHandler(handler) == kResultOk);
    CHECK(component->connect(controller) == kResultOk && controller->connect(component) == kResultOk);
    const int32 count = controller->getParameterCount();
    ParameterInfo info{}; CHECK(controller->getParameterInfo(count - 1, info) == kResultOk);
    // The hidden mock parameter holds 0x60000000, so the program change takes the next ID down.
    CHECK(info.id == 0x5fffffffu && info.stepCount == 2 && info.unitId == kRootUnitId);
    CHECK((info.flags & ParameterInfo::kIsProgramChange) && (info.flags & ParameterInfo::kIsList));
    const ParamID program = info.id;
    FUnknownPtr<IUnitInfo> units(controller->unknownCast());
    CHECK(units && units->getUnitCount() == 1);
    UnitInfo unit{}; CHECK(units->getUnitInfo(0, unit) == kResultTrue);
    CHECK(unit.id == kRootUnitId && unit.parentUnitId == kNoParentUnitId && unit.programListId == 1);
    CHECK(units->getUnitInfo(1, unit) == kResultFalse);
    CHECK(units->getProgramListCount() == 1);
    ProgramListInfo list{}; CHECK(units->getProgramListInfo(0, list) == kResultTrue);
    CHECK(list.id == 1 && list.programCount == 3 && narrow(list.name) == "Factory Presets");
    String128 name{};
    CHECK(units->getProgramName(1, 1, name) == kResultTrue && narrow(name) == "Double");
    CHECK(units->getProgramName(1, 3, name) == kResultFalse && units->getProgramName(2, 0, name) == kResultFalse);
    // Program 1 ("Double", gain 2): the mirror and the component both load it.
    CHECK(controller->setParamNormalized(program, .5) == kResultOk);
    CHECK(controller->getParamNormalized(101) == 1. && controller->getParamNormalized(103) == 0.);
    CHECK(controller->getParamNormalized(program) == .5 && handler->valueRestarts == 1);
    MemoryStream state; CHECK(component->getState(&state) == kResultOk);
    double gain = 0.; std::memcpy(&gain, static_cast<char*>(state.getData()) + 8, 8); CHECK(gain == 2.);
    // Writing the current program again changes nothing.
    CHECK(controller->setParamNormalized(101, .25) == kResultOk);
    CHECK(controller->setParamNormalized(program, .5) == kResultOk);
    CHECK(controller->getParamNormalized(101) == .25 && handler->valueRestarts == 1);
    // Program 2 ("Bypassed") and back to program 0 ("Half", gain .5, mode 2).
    CHECK(controller->setParamNormalized(program, 1.) == kResultOk && controller->getParamNormalized(102) == 1.);
    CHECK(controller->setParamNormalized(program, .1) == kResultOk);
    CHECK(controller->getParamNormalized(program) == 0. && controller->getParamNormalized(101) == .25);
    CHECK(controller->getParamNormalized(102) == 0. && controller->getParamNormalized(103) == 2. / 3.);
    MemoryStream half; CHECK(component->getState(&half) == kResultOk);
    std::memcpy(&gain, static_cast<char*>(half.getData()) + 8, 8); CHECK(gain == .5 && handler->valueRestarts == 3);
    // Values select programs as the SDK converts discrete values,
    // min(stepCount, value * (stepCount + 1)): REAPER's preset menu writes
    // program / count (1/3 and 2/3 of three), which must select programs 1
    // and 2, not round to 1 twice. The parameter then reads program / stepCount.
    CHECK(controller->setParamNormalized(program, 1. / 3.) == kResultOk);
    CHECK(controller->getParamNormalized(program) == .5 && controller->getParamNormalized(101) == 1.);
    CHECK(controller->setParamNormalized(program, 2. / 3.) == kResultOk);
    CHECK(controller->getParamNormalized(program) == 1. && controller->getParamNormalized(102) == 1.);
    CHECK(controller->setParamNormalized(program, .3333333) == kResultOk);
    CHECK(controller->getParamNormalized(program) == .5 && handler->valueRestarts == 6);
    CHECK(controller->setParamNormalized(program, .33) == kResultOk);
    CHECK(controller->getParamNormalized(program) == 0. && handler->valueRestarts == 7);
    CHECK(controller->disconnect(component) == kResultOk && component->disconnect(controller) == kResultOk);
    CHECK(controller->terminate() == kResultOk && component->terminate() == kResultOk);
    // Without presets there is no program list and no program-change parameter.
    ravet_mock::presets.count = 0;
    {
        auto plain = owned(new Controller); CHECK(plain->initialize(host) == kResultOk);
        CHECK(plain->getParameterCount() == count - 1);
        FUnknownPtr<IUnitInfo> plainUnits(plain->unknownCast());
        CHECK(plainUnits->getProgramListCount() == 0);
        CHECK(plainUnits->getUnitInfo(0, unit) == kResultTrue && unit.programListId == kNoProgramListId);
        CHECK(plain->terminate() == kResultOk);
    }
    // A table from before presets (ending at set_note_output) has none either.
    RavetPluginEntryV1 old = *entry(); old.byte_size = uint32_t(offsetof(RavetPluginEntryV1, presets));
    CHECK(validTable(&old) && !ravet_plugin_presets(&old));
    ravet_mock::presets.count = 3;
}
// Decision 0312: parameters the processor changes reach the host as output
// parameter changes, and editable ones also as controller edits (begin,
// perform, end) the host records; read-only ones as plain values.
class EditRecorder final : public FObject, public IComponentHandler {
public:
    std::vector<std::pair<int, ParamID>> calls; std::vector<ParamValue> values;
    tresult PLUGIN_API beginEdit(ParamID id) override { calls.push_back({0, id}); return kResultOk; }
    tresult PLUGIN_API performEdit(ParamID id, ParamValue v) override { calls.push_back({1, id}); values.push_back(v); return kResultOk; }
    tresult PLUGIN_API endEdit(ParamID id) override { calls.push_back({2, id}); return kResultOk; }
    tresult PLUGIN_API restartComponent(int32) override { return kResultOk; }
    OBJ_METHODS(EditRecorder, FObject)
    DEFINE_INTERFACES DEF_INTERFACE(IComponentHandler) END_DEFINE_INTERFACES(FObject)
    REFCOUNT_METHODS(FObject)
};
static void processorChangeContracts(FUnknown* host) {
    auto component = owned(new ravet::plugin::vst3::Component); auto controller = owned(new Controller);
    auto recorder = owned(new EditRecorder);
    CHECK(component->initialize(host) == kResultOk && controller->initialize(host) == kResultOk);
    CHECK(controller->setComponentHandler(recorder) == kResultOk);
    CHECK(component->connect(controller) == kResultOk && controller->connect(component) == kResultOk);
    ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
    CHECK(component->setupProcessing(setup) == kResultOk);
    CHECK(component->setActive(true) == kResultOk && component->setProcessing(true) == kResultOk);
    float left[16]{}, right[16]{}, outLeft[16]{}, outRight[16]{};
    float* ip[] = {left, right}; float* op[] = {outLeft, outRight};
    AudioBusBuffers in{}, out{}; in.numChannels = out.numChannels = 2; in.channelBuffers32 = ip; out.channelBuffers32 = op;
    ParameterChanges changes, reported; int32 qi = 0, pi = 0;
    changes.addParameterData(103, qi)->addPoint(0, 2. / 3., pi); // mode 2: the processor ends it
    ProcessData data{}; data.numSamples = 16; data.symbolicSampleSize = kSample32; data.numInputs = data.numOutputs = 1;
    data.inputs = &in; data.outputs = &out; data.inputParameterChanges = &changes; data.outputParameterChanges = &reported;
    CHECK(component->process(data) == kResultOk);
    // Output parameter changes, at the block's last frame, in index order.
    CHECK(reported.getParameterCount() == 2);
    auto mode = reported.getParameterData(0), meter = reported.getParameterData(1);
    int32 offset = -1; ParamValue value = -1.;
    CHECK(mode && mode->getParameterId() == 103 && mode->getPointCount() == 1);
    CHECK(mode->getPoint(0, offset, value) == kResultOk && offset == 15 && value == 0.);
    CHECK(meter && meter->getParameterId() == 105 && meter->getPoint(0, offset, value) == kResultOk && offset == 15 && value == .75);
    // Nothing more to report in the next block.
    ParameterChanges none; data.inputParameterChanges = nullptr; data.outputParameterChanges = &none;
    CHECK(component->process(data) == kResultOk && none.getParameterCount() == 0);
    // A host without output parameter changes still gets the controller
    // edit; changes before the next idle coalesce into one gesture.
    data.inputParameterChanges = &changes; data.outputParameterChanges = nullptr;
    CHECK(component->process(data) == kResultOk);
    // On MAIN, the controller performs the editable change as a complete
    // gesture and mirrors the read-only value without one.
    controller->idle();
    CHECK(recorder->calls == (std::vector<std::pair<int, ParamID>>{{0, 103}, {1, 103}, {2, 103}}));
    CHECK(recorder->values == std::vector<ParamValue>({0.}));
    CHECK(controller->getParamNormalized(103) == 0. && controller->getParamNormalized(105) == .75);
    controller->idle(); CHECK(recorder->calls.size() == 3);
    CHECK(component->setProcessing(false) == kResultOk && component->setActive(false) == kResultOk);
    CHECK(controller->disconnect(component) == kResultOk && component->disconnect(controller) == kResultOk);
    CHECK(controller->terminate() == kResultOk && component->terminate() == kResultOk);
}
int main() {
    CHECK(validTable(entry()));
    auto host = owned(new HostApplication);
    auto component = owned(new ravet::plugin::vst3::Component); auto controller = owned(new Controller);
    auto handler = owned(new Handler);
    CHECK(component->initialize(host) == kResultOk);
    CHECK(controller->initialize(host) == kResultOk);
    CHECK(controller->setComponentHandler(handler) == kResultOk);
    CHECK(component->connect(controller) == kResultOk);
    CHECK(controller->connect(component) == kResultOk);
    // Five product parameters, the MIDI controller lanes, the program change.
    CHECK(controller->getParameterCount() == 5 + 16 * 130 + 1);
    ParameterInfo info{}; CHECK(controller->getParameterInfo(1, info) == kResultOk);
    CHECK(info.id == 102 && info.stepCount == 1 && (info.flags & ParameterInfo::kIsBypass));
    CHECK(controller->getParameterInfo(2, info) == kResultOk && info.stepCount == 3);
    // Named values: a list parameter whose step names are the value names.
    CHECK(info.flags & ParameterInfo::kIsList);
    {
        String128 name{}; CHECK(controller->getParamStringByValue(103, 1. / 3., name) == kResultOk);
        CHECK(name[0] == u'W' && name[1] == u'a' && name[2] == u'r' && name[3] == u'm' && name[4] == 0);
        double step = -1.; CHECK(controller->getParamValueByString(103, name, step) == kResultOk && step == 1. / 3.);
        const TChar fuzz[] = {u'F', u'u', u'z', u'z', 0};
        CHECK(controller->getParamValueByString(103, const_cast<TChar*>(fuzz), step) == kResultOk && step == 1.);
    }
    CHECK(controller->getParameterInfo(0, info) == kResultOk && !(info.flags & ParameterInfo::kIsList));
    CHECK(controller->getParameterInfo(1, info) == kResultOk && !(info.flags & ParameterInfo::kIsList));
    CHECK(controller->getParameterInfo(3, info) == kResultOk && (info.flags & ParameterInfo::kIsHidden));
    CHECK(controller->getParameterInfo(4, info) == kResultOk && (info.flags & ParameterInfo::kIsReadOnly));
    CHECK(controller->normalizedParamToPlain(101, .75) == 1.5);
    CHECK(controller->plainParamToNormalized(101, 1.5) == .75);
    String128 text{}; CHECK(controller->getParamStringByValue(101, .75, text) == kResultOk);
    double value = 0.; CHECK(controller->getParamValueByString(101, text, value) == kResultOk && value == .75);
    CHECK(controller->setParamNormalized(101, .25) == kResultOk);
    MemoryStream state; CHECK(component->getState(&state) == kResultOk);
    CHECK(state.getSize() == 48 && !std::memcmp(state.getData(), "MOCK0001", 8));
    double saved = 0.; std::memcpy(&saved, static_cast<char*>(state.getData()) + 8, 8); CHECK(saved == .5);
    CHECK(controller->setParamNormalized(103, .51) == kResultOk && controller->getParamNormalized(103) == 2. / 3.);
    SpeakerArrangement mono = SpeakerArr::kMono, stereo = SpeakerArr::kStereo, bad = SpeakerArr::k51;
    CHECK(component->setBusArrangements(&bad, 1, &bad, 1) == kResultFalse);
    CHECK(component->setBusArrangements(&mono, 1, &stereo, 1) == kResultFalse);
    CHECK(component->setBusArrangements(&mono, 1, &mono, 1) == kResultOk);
    ProcessSetup setup{}; setup.sampleRate = 48000.; setup.maxSamplesPerBlock = 16; setup.symbolicSampleSize = kSample32;
    CHECK(component->setupProcessing(setup) == kResultOk);
    auto rejected = setup; rejected.sampleRate = 1234567.8;
    CHECK(component->setupProcessing(rejected) == kResultFalse);
    CHECK(component->canProcessSampleSize(kSample64) == kResultFalse);
    CHECK(component->setActive(true) == kResultOk);
    CHECK(component->getTailSamples() == 24000);
    CHECK(component->setProcessing(true) == kResultOk);
    float input[17], output[17]; std::fill_n(input, 17, 2.f); std::fill_n(output, 17, 99.f);
    float* ip[] = {input}; float* op[] = {output};
    AudioBusBuffers in{}, out{}; in.numChannels = out.numChannels = 1; in.channelBuffers32 = ip; out.channelBuffers32 = op;
    ParameterChanges changes; int32 qi = 0, pi = 0;
    auto gain = changes.addParameterData(101, qi); CHECK(gain); gain->addPoint(3, .75, pi);
    auto bypass = changes.addParameterData(102, qi); CHECK(bypass); bypass->addPoint(8, 1., pi);
    ParamID cc = 0, bend = 0, pressure = 0;
    CHECK(controller->getMidiControllerAssignment(0, 2, 74, cc) == kResultOk);
    CHECK(controller->getMidiControllerAssignment(0, 2, kPitchBend, bend) == kResultOk);
    CHECK(controller->getMidiControllerAssignment(0, 2, kAfterTouch, pressure) == kResultOk);
    CHECK(controller->getMidiControllerAssignment(1, 2, 74, cc) == kResultFalse);
    changes.addParameterData(cc, qi)->addPoint(4, 1., pi);
    changes.addParameterData(bend, qi)->addPoint(5, 1., pi);
    changes.addParameterData(pressure, qi)->addPoint(6, 1., pi);
    EventList events, generated;
    Event note{}; note.busIndex = 0; note.sampleOffset = 4; note.type = Event::kNoteOnEvent;
    note.noteOn = {2, 60, 0.f, .5f, 0, 7}; events.addEvent(note);
    note.sampleOffset = 12; note.type = Event::kNoteOffEvent; note.noteOff = {2, 60, .25f, 7, 0.f}; events.addEvent(note);
    // SysEx (the mock declares it) arrives as a SysEx7 record and is echoed
    // back as a whole data event.
    static const uint8 sysex[] = {0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7};
    Event sysexEvent{}; sysexEvent.busIndex = 0; sysexEvent.sampleOffset = 12; sysexEvent.type = Event::kDataEvent;
    sysexEvent.data = {uint32(sizeof sysex), DataEvent::kMidiSysEx, sysex}; events.addEvent(sysexEvent);
    ProcessData data{}; data.numSamples = 16; data.symbolicSampleSize = kSample32; data.numInputs = data.numOutputs = 1;
    data.inputs = &in; data.outputs = &out; data.inputParameterChanges = &changes; data.inputEvents = &events; data.outputEvents = &generated;
    CHECK(component->process(data) == kResultOk);
    CHECK(output[0] == 1.f && output[3] == 3.f && output[7] == 3.f && output[8] == 2.f && output[16] == 99.f);
    CHECK(ravet_mock::receivedCount == 8);
    CHECK(ravet_mock::received[7].kind == RAVET_NATIVE_UMP && ravet_mock::received[7].offset == 12 && ravet_mock::received[7].detail == 2);
    CHECK(ravet_mock::received[7].words[0] == 0x30047e7fu && ravet_mock::received[7].words[1] == 0x06010000u);
    CHECK(ravet_mock::received[1].kind == RAVET_NATIVE_MIDI && ravet_mock::received[1].offset == 4 && ravet_mock::received[1].words[0] == 0x7f4ab2);
    CHECK(ravet_mock::received[2].kind == RAVET_NATIVE_NOTE_ON_WITH_ID && ravet_mock::received[2].note_id == 7);
    CHECK(generated.getEventCount() == 6);
    Event result{}; generated.getEvent(0, result); CHECK(result.type == Event::kLegacyMIDICCOutEvent && result.sampleOffset == 4 && result.midiCCOut.controlNumber == 74);
    generated.getEvent(1, result); CHECK(result.type == Event::kNoteOnEvent && result.noteOn.noteId == 7);
    generated.getEvent(5, result);
    CHECK(result.type == Event::kDataEvent && result.sampleOffset == 12 && result.data.type == DataEvent::kMidiSysEx);
    CHECK(result.data.size == sizeof sysex && result.data.bytes && !std::memcmp(result.data.bytes, sysex, sizeof sysex));
    {
        // A product without SysEx has host SysEx dropped; the block still processes.
        ravet_mock::notes.sysex = 0;
        EventList only; only.addEvent(sysexEvent);
        ProcessData plain = data; plain.inputParameterChanges = nullptr; plain.inputEvents = &only;
        EventList none; plain.outputEvents = &none;
        CHECK(component->process(plain) == kResultOk && ravet_mock::receivedCount == 0 && none.getEventCount() == 0);
        ravet_mock::notes.sysex = 1;
    }
    ParameterChanges latencyChanges;
    latencyChanges.addParameterData(103, qi)->addPoint(0, 1., pi);
    data.inputParameterChanges = &latencyChanges; data.inputEvents = nullptr;
    CHECK(component->process(data) == kResultOk && component->getLatencySamples() == 32);
    CHECK(handler->restarts == 0); controller->idle(); CHECK(handler->restarts == 1);
    controller->idle(); CHECK(handler->restarts == 1);
    data.inputParameterChanges = &changes; data.inputEvents = &events;
    changes.addParameterData(101, qi)->addPoint(16, .5, pi);
    auto calls = ravet_mock::processCalls;
    CHECK(component->process(data) == kResultFalse && ravet_mock::processCalls == calls);
    CHECK(output[0] == 0.f && output[15] == 0.f && output[16] == 99.f);
    CHECK(component->setProcessing(false) == kResultOk);
    CHECK(component->setActive(false) == kResultOk);
    state.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(component->setState(&state) == kResultOk);
    state.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(controller->setComponentState(&state) == kResultOk);
    CHECK(controller->getParamNormalized(101) == .25);
    // Zero-frame flush with omitted audio directions; state remains byte-for-byte.
    CHECK(component->setBusArrangements(&stereo, 1, &stereo, 1) == kResultOk);
    CHECK(component->setActive(true) == kResultOk);
    ProcessData flush{}; flush.symbolicSampleSize = kSample32;
    CHECK(component->process(flush) == kResultOk);
    MemoryStream restored; CHECK(component->getState(&restored) == kResultOk);
    CHECK(restored.getSize() == state.getSize() && !std::memcmp(restored.getData(), state.getData(), size_t(state.getSize())));
    CHECK(component->setActive(false) == kResultOk);
    // Short streams reject without replacing the accepted envelope.
    MemoryStream invalid; const char badState[] = "bad"; invalid.write(const_cast<char*>(badState), 3, nullptr);
    invalid.seek(0, IBStream::kIBSeekSet, nullptr); CHECK(component->setState(&invalid) == kResultFalse);
    // Out of memory: refused, never thrown into the host; nothing is replaced.
    failAllocations = true;
    state.seek(0, IBStream::kIBSeekSet, nullptr);
    const bool stateRefused = component->setState(&state) == kResultFalse;
    MemoryStream unsaved; const bool saveRefused = component->getState(&unsaved) == kResultFalse;
    state.seek(0, IBStream::kIBSeekSet, nullptr);
    const bool controllerRefused = controller->setState(&state) == kResultFalse;
    const bool noComponent = ravet::plugin::vst3::Component::create(nullptr) == nullptr, noController = Controller::create(nullptr) == nullptr;
    const bool noView = controller->createView(ViewType::kEditor) == nullptr;
    failAllocations = false;
    CHECK(stateRefused && saveRefused && controllerRefused && noComponent && noController && noView);
    MemoryStream intact; CHECK(component->getState(&intact) == kResultOk);
    CHECK(intact.getSize() == state.getSize() && !std::memcmp(intact.getData(), state.getData(), size_t(state.getSize())));
    auto view = owned(controller->createView(ViewType::kEditor)); CHECK(view);
#if SMTG_OS_MACOS
    const auto platform = kPlatformTypeNSView;
#elif SMTG_OS_WINDOWS
    const auto platform = kPlatformTypeHWND;
#else
    const auto platform = kPlatformTypeX11EmbedWindowID;
#endif
    CHECK(view->attached(reinterpret_cast<void*>(1), platform) == kResultOk);
    // In process, the editor runs on the component's instance (created first).
    CHECK(ravet_mock::opened == ravet_mock::created.front());
    ViewRect constraint(0, 0, 1, 9000); CHECK(view->checkSizeConstraint(&constraint) == kResultOk);
    CHECK(constraint.getWidth() == 400 && constraint.getHeight() == 960);
    // A minimum below the editor size and a kept aspect ratio (decision 0313).
    ravet_mock::editorSize = {200, 120, 1600, 960, 1, 0};
    {
        ViewRect small(0, 0, 10, 10); CHECK(view->checkSizeConstraint(&small) == kResultOk);
        CHECK(small.getWidth() == 200 && small.getHeight() == 120);
        ViewRect wide(0, 0, 1000, 300); CHECK(view->checkSizeConstraint(&wide) == kResultOk);
        CHECK(wide.getWidth() == 500 && wide.getHeight() == 300);
        ViewRect huge(10, 20, 9000, 9000); CHECK(view->checkSizeConstraint(&huge) == kResultOk);
        CHECK(huge.left == 10 && huge.getWidth() == 1600 && huge.getHeight() == 960);
        ViewRect below(0, 0, 199, 120); CHECK(view->onSize(&below) == kResultFalse);
        ViewRect lower(0, 0, 200, 300); CHECK(view->onSize(&lower) == kResultOk);
    }
    ravet_mock::editorSize = {400, 240, 1600, 960, 0, 0};
    ViewRect rect(0, 0, 600, 300); CHECK(view->onSize(&rect) == kResultOk);
    controller->idle(); CHECK(ravet_mock::idled == 1 && handler->edits == std::vector<int>({0, 1, 2}));
    MemoryStream edited; CHECK(component->getState(&edited) == kResultOk);
    std::memcpy(&saved, static_cast<char*>(edited.getData()) + 8, 8); CHECK(saved == 1.5);
    CHECK(controller->disconnect(component) == kResultOk); CHECK(component->disconnect(controller) == kResultOk);
    CHECK(controller->terminate() == kResultOk); controller = nullptr;
    CHECK(ravet_mock::closed == 1);
    CHECK(view->onSize(&rect) == kResultFalse); CHECK(view->removed() == kResultOk);
    CHECK(component->terminate() == kResultOk);
    // A controller without a component opens the editor on its own instance.
    {
        auto lone = owned(new Controller); CHECK(lone->initialize(host) == kResultOk);
        auto own = ravet_mock::created.back();
        auto loneView = owned(lone->createView(ViewType::kEditor)); CHECK(loneView);
        CHECK(loneView->attached(reinterpret_cast<void*>(1), platform) == kResultOk);
        CHECK(ravet_mock::opened == own);
        CHECK(loneView->removed() == kResultOk && lone->terminate() == kResultOk);
    }
    auxiliaryContracts(host);
    for (uint32_t count : {16u, 44u, uint32_t(RAVET_NATIVE_PROCESSOR_MAX_BUSES - 1)}) stemOutputContracts(host, count);
    precisionContracts(host);
    noteExpressionContracts(host);
    programContracts(host);
    processorChangeContracts(host);
    controllerStateContracts(host);
    std::puts("PASS: generic VST3 contracts (metadata, layouts, auxiliary buses, 64-bit processing, note expressions, factory programs, processor parameter changes, controller state, timed audio/automation, MIDI/notes, envelope, edits, retained view)");
}
