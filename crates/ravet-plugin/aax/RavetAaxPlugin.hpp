#pragma once
// Generic AAX adapter over the RAVET plug-in table (RavetPlugin.h, decision 0281).
//
// One adapter for every product: descriptors, parameters, state, processing,
// MIDI, latency and the editor are read from `ravet_plugin_v1()` at run time.
// The AAX SDK is external and never redistributed; builds are unsigned (PACE
// wrapping is the plug-in vendor's own step). See docs/aax.md.
#include "RavetPlugin.h"
#include "RavetNativeSysEx.hpp"
#include "AAX.h"
#include "AAX_CEffectGUI.h"
#include "AAX_CEffectParameters.h"
#include <array>
#include <atomic>
#include <cstdint>
#include <memory>
#include <string>
#include <unordered_map>
#include <vector>

class AAX_ICollection;

namespace ravet::aax::plugin {

// AAX native processing buffers never exceed 1024 frames
// (AAX_eAudioBufferLengthNative_Max).
constexpr uint32_t kMaximumFrames = 1024;
constexpr uint32_t kMaximumEvents = 1024;
// Chunk carrying the RAVET state envelope unchanged ('RvSt').
constexpr AAX_CTypeID kStateChunkId = 0x52765374;
// Algorithm context fields, assigned at run time per layout: the private owner
// pointer, the frame count and the outputs always come first, then the main
// inputs, MIDI in, MIDI out and the side-chain index, each only when used.
constexpr uint32_t kMaximumFields = 7;
// Auxiliary buses in RavetPlugin.h, and buses per processor block.
constexpr uint32_t kMaximumAuxiliaries = 64;
constexpr uint32_t kMaximumBuses = 1 + kMaximumAuxiliaries;
static_assert(kMaximumBuses == RAVET_NATIVE_PROCESSOR_MAX_BUSES, "one bus record per native bus");
// Channels per auxiliary bus (each direction); only 1- and 2-channel
// output-only buses become AAX stems.
constexpr uint32_t kMaximumAuxiliaryChannels = 64;

// The table the adapter is built against. The default reads ravet_plugin_v1();
// tests may substitute another table before any descriptor is registered.
const RavetPluginEntryV1 *entry();
void setEntryForTesting(const RavetPluginEntryV1 *table);

// Host parameter ID of a table parameter: the SDK master-bypass ID
// (cDefaultMasterBypassID, "MasterBypassID") for the bypass role,
// otherwise "p" followed by the host ID in uppercase hexadecimal.
std::string parameterId(const RavetPluginEntryV1 &table, uint32_t index);
// Channel count to AAX stem format; 0 → None. Only 0, 1 and 2 are mapped.
bool stemFormat(uint32_t channels, AAX_EStemFormat &out);

// How one RAVET auxiliary bus reaches AAX. The processor always receives every
// bus with its declared channel counts (RavetPlugin.h); the route only decides
// where its samples come from and go.
enum class AuxiliaryRoute : uint8_t {
    // The first input-only bus: AAX's single side-chain (key) input. The mono
    // key feeds every channel of the bus; without a connected key the bus is
    // silent. Layouts without a main input then declare one (see BusPlan).
    SideChain,
    // An output-only bus of 1 or 2 channels: an AAX auxiliary output stem
    // (mono or stereo) named after the bus (see stemName), appended to the
    // host's outputs.
    Output,
    // Anything else (further input-only buses, buses with both inputs and
    // outputs, outputs with no AAX stem, stems the host refused or that no
    // description in this process recorded): silent
    // inputs, outputs written to adapter scratch and discarded.
    Unrouted,
};
struct AuxiliaryPlan {
    AuxiliaryRoute route = AuxiliaryRoute::Unrouted;
    uint32_t inputs = 0, outputs = 0;
    // Output: first host output channel of the stem (after the main outputs
    // and earlier stems) and its stem format.
    uint32_t hostChannel = 0;
    AAX_EStemFormat stem = AAX_eStemFormat_None;
};
struct BusPlan {
    uint32_t count = 0; // product->auxiliary_count
    std::array<AuxiliaryPlan, kMaximumAuxiliaries> buses{};
    bool sideChain = false;
    // Channels of the AAX main input stem. A layout without a main input
    // declares one matching its output stem when the product has a side-chain
    // (as JUCE does for instruments), so the key's index is never 0. Those
    // dummy inputs' samples are ignored: the processor's main bus keeps 0 inputs.
    uint32_t hostInputs = 0;
    uint32_t hostOutputs = 0; // main outputs plus every Output stem's channels
};
// Routes of the product's auxiliary buses for one main layout. At most
// `outputStems` output-only buses become stems (the rest are Unrouted): the
// number of AddAuxOutputStem calls the host accepted when it described this
// layout's effect (all of them while describing).
BusPlan busPlan(const RavetPluginEntryV1 &table, const RavetPluginLayoutV1 &layout,
                uint32_t outputStems = kMaximumAuxiliaries);
// Whether host output `channel` shares its (nonnull) buffer with an earlier
// host output. Pro Tools gives auxiliary output stems routed nowhere one shared
// buffer; the processor requires disjoint outputs (an overlap is a layout
// mismatch that silences the whole block), so a repeat is sent to scratch.
bool repeatsEarlierOutput(float *const *outputs, uint32_t channel);
// Output stems the host accepted for this layout's effect, recorded by
// describe() per (manufacturer, product, AAX type ID). 0 when this process
// never described it: an instance then writes no auxiliary stem buffers.
uint32_t acceptedOutputStems(const RavetPluginProductV1 &product, const RavetPluginLayoutV1 &layout);
// The AAX effect ID of a layout: plugin_id + ".aax.<inputs>x<outputs>" with
// the RAVET layout's channel counts (never the declared AAX stems).
std::string effectId(const RavetPluginProductV1 &product, const RavetPluginLayoutV1 &layout);
// Aux output stem name: the bus name plus " Mono" or " Stereo" unless it
// already names one (ASCII, case-insensitive), at most kMaximumStemName bytes
// (the bus name is cut at a UTF-8 boundary to fit the suffix).
constexpr size_t kMaximumStemName = 64;
std::string stemName(const char *bus, AAX_EStemFormat stem);

// Field indices of one registered layout.
struct FieldLayout {
    int32_t inputs = -1, midiInput = -1, midiOutput = -1, sideChain = -1;
    uint32_t count = 3;
};
FieldLayout fieldLayout(const RavetPluginEntryV1 &table, const RavetPluginLayoutV1 &layout);

// AUDIO-side state shared by the data model and the algorithm callback.
struct Owner {
    const RavetPluginEntryV1 *table = nullptr;
    void *instance = nullptr;
    FieldLayout fields{};
    uint32_t inputs = 0, outputs = 0;
    // Auxiliary buses: routes, and the records passed to process (bus 0 is
    // filled per block). Pointer tables and buffers are sized on MAIN in
    // EffectInit; the callback only rewrites entries.
    BusPlan plan{};
    std::array<RavetNativeProcessorBusV1, kMaximumBuses> buses{};
    std::vector<const float *> auxiliaryInputs;
    std::vector<float *> auxiliaryOutputs;
    std::vector<float> silent;  // kMaximumFrames zeros, never written
    std::vector<float> scratch; // one kMaximumFrames block per auxiliary output channel
    const AAX_ITransport *transport = nullptr;
    std::atomic<bool> ready{false};
    std::atomic<int32_t> lastStatus{0};
    std::atomic<uint32_t> midiRejected{0}, midiDropped{0};
    // Latency handshake: MAIN asks, AUDIO reads timing() between blocks,
    // MAIN reports the published value to the host.
    std::atomic<bool> timingRequested{false}, timingPublished{false};
    std::atomic<uint32_t> latency{0};
    std::array<RavetNativeEventV1, kMaximumEvents> input{}, output{};
    // SysEx for products that declare it: AAX carries it in packets of up to
    // four bytes, so input is split as a stream that may span blocks.
    ravet::native::SysExInput sysexIn;
    ravet::native::SysExOutput<> sysexOut;
};

// The data model: one per plug-in instance.
class Parameters final : public AAX_CEffectParameters {
public:
    explicit Parameters(const RavetPluginEntryV1 *table);
    ~Parameters() AAX_OVERRIDE;
    static AAX_IEffectParameters *AAX_CALLBACK create();
    // The algorithm callback registered for every layout.
    static void AAX_CALLBACK process(void *const instances[], const void *end);

    AAX_Result EffectInit() AAX_OVERRIDE;
    AAX_Result Uninitialize() AAX_OVERRIDE;
    AAX_Result UpdateParameterNormalizedValue(AAX_CParamID id, double value, AAX_EUpdateSource source) AAX_OVERRIDE;
    AAX_Result ResetFieldData(AAX_CFieldIndex field, void *data, uint32_t size) const AAX_OVERRIDE;
    AAX_Result TimerWakeup() AAX_OVERRIDE;
    AAX_Result NotificationReceived(AAX_CTypeID type, const void *data, uint32_t size) AAX_OVERRIDE;
    AAX_Result GetMasterBypassParameter(AAX_IString *id) const AAX_OVERRIDE;
    AAX_Result GetNumberOfChunks(int32_t *count) const AAX_OVERRIDE;
    AAX_Result GetChunkIDFromIndex(int32_t index, AAX_CTypeID *id) const AAX_OVERRIDE;
    AAX_Result GetChunkSize(AAX_CTypeID id, uint32_t *size) const AAX_OVERRIDE;
    AAX_Result GetChunk(AAX_CTypeID id, AAX_SPlugInChunk *chunk) const AAX_OVERRIDE;
    AAX_Result SetChunk(AAX_CTypeID id, const AAX_SPlugInChunk *chunk) AAX_OVERRIDE;
    AAX_Result CompareActiveChunk(const AAX_SPlugInChunk *chunk, AAX_CBoolean *equal) const AAX_OVERRIDE;

    const RavetPluginEntryV1 *table() const { return table_; }
    void *instance() const { return owner_ ? owner_->instance : nullptr; }
    Owner *owner() const { return owner_.get(); }
    // Report queued editor edits as AAX touch/set/release (MAIN).
    void reportEdits();
    void reportProcessorChanges();
    // Publish the table's latency to the host once AUDIO has read it (MAIN).
    void reportLatency();

private:
    // Bodies of the host methods above, run inside an exception guard.
    AAX_Result initialize();
    AAX_Result update(AAX_CParamID id, double value, AAX_EUpdateSource source);
    AAX_Result wake();
    AAX_Result writeChunk(AAX_SPlugInChunk *chunk) const;
    bool saveState(std::vector<uint8_t> &out) const;
    void reflectValues();
    // Routes and buffers of the auxiliary buses for the chosen layout (MAIN).
    void prepareBuses(const RavetPluginLayoutV1 &layout);
    const RavetPluginEntryV1 *table_;
    std::unique_ptr<Owner> owner_;
    std::unordered_map<std::string, uint32_t> indices_;
    std::vector<std::string> ids_;
    mutable std::vector<uint8_t> chunk_;
    // Size reported by the last GetChunkSize: the host's fData capacity.
    mutable uint32_t chunkCapacity_ = 0;
    std::vector<double> readOnly_;
    int32_t reportedLatency_ = -1;
    bool prepared_ = false;
};

// The editor: hosts the product's web editor in the AAX view container.
class Gui final : public AAX_CEffectGUI {
public:
    static AAX_IEffectGUI *AAX_CALLBACK create();
    AAX_Result GetViewSize(AAX_Point *size) const AAX_OVERRIDE;
    AAX_Result GetMinimumViewSize(AAX_Point *size) const AAX_OVERRIDE;
    AAX_Result TimerWakeup() AAX_OVERRIDE;
protected:
    void CreateViewContents() AAX_OVERRIDE {}
    void CreateViewContainer() AAX_OVERRIDE;
    void DeleteViewContainer() AAX_OVERRIDE;
private:
    Parameters *model() const;
    bool open_ = false;
};

// Registers one effect per supported layout from the table.
AAX_Result describe(AAX_ICollection &collection, const RavetPluginEntryV1 &table);

} // namespace ravet::aax::plugin
