// Generic AUv2 adapter. Product code and Apple's SDK remain separate libraries.
#include "Table.hpp"
#include "RavetAuAudioFormat.hpp"
#include "RavetAuMidiOutput.hpp"
#include "RavetNativeSysEx.hpp"
#include <algorithm>
#include "RavetAuTransport.hpp"
#include <AudioUnitSDK/AUEffectBase.h>
#include <AudioUnitSDK/AUMIDIEffectBase.h>
#include <AudioUnitSDK/MusicDeviceBase.h>
#include <CoreMIDI/CoreMIDI.h>
#import <AudioUnit/AUCocoaUIView.h>
#import <Cocoa/Cocoa.h>
#include <atomic>
#include <cstddef>
#include <exception>
#include <functional>
#include <memory>
#include <type_traits>
#include <vector>

namespace ravet::auv2 {
constexpr AudioUnitPropertyID lifetimeProperty = 0x52764155;
constexpr uint32_t eventCapacity = 1024;
constexpr uint32_t maximumStateBytes = 257 * 1024 * 1024; // the largest state envelope fits

// AU control methods may arrive on a worker. Only the table calls marked MAIN
// cross to the AppKit thread; scheduled events and render never dispatch.
template <class F> void mainCall(F function) {
    if (pthread_main_np()) { function(); return; }
    __block std::exception_ptr failure;
    dispatch_sync(dispatch_get_main_queue(), ^{
        try { function(); } catch (...) { failure = std::current_exception(); }
    });
    if (failure) std::rethrow_exception(failure);
}
inline CFStringRef string(const char *text) {
    return CFStringCreateWithCString(nullptr, text, kCFStringEncodingUTF8);
}
struct Life : std::enable_shared_from_this<Life> {
    const RavetPluginEntryV1 *entry;
    void *instance = nullptr;
    AudioUnit unit;
    bool editorOpen = false;
    std::function<void()> poll;
    void edits() {
        std::array<RavetPluginEditV1, 256> edits{};
        const auto count = std::min(entry->take_edits(instance, edits.data(), edits.size()), uint32_t(edits.size()));
        for (uint32_t i = 0; i < count; ++i) {
            const auto &edit = edits[i];
            RavetPluginParameterV1 p{};
            if (edit.index >= entry->product->parameter_count || entry->parameter(edit.index, &p)) continue;
            AudioUnitEvent event{};
            event.mArgument.mParameter = {unit, p.id, kAudioUnitScope_Global, 0};
            if (edit.kind == RAVET_PLUGIN_EDIT_BEGIN) event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture;
            else if (edit.kind == RAVET_PLUGIN_EDIT_END) event.mEventType = kAudioUnitEvent_EndParameterChangeGesture;
            else if (edit.kind == RAVET_PLUGIN_EDIT_VALUE) event.mEventType = kAudioUnitEvent_ParameterValueChange;
            else continue;
            AUEventListenerNotify(nullptr, nullptr, &event);
        }
    }
    // Parameters the processor changed (decision 0312): listeners hear a
    // complete gesture for editable parameters and a value change for
    // read-only ones. The values are already in the cache, which
    // GetParameter reads.
    void processorChanges() {
        std::array<RavetPluginEditV1, 64> changes{};
        for (;;) {
            const auto count = std::min(ravet_plugin_take_parameter_changes(entry, instance, changes.data(), uint32_t(changes.size())),
                                        uint32_t(changes.size()));
            for (uint32_t i = 0; i < count; ++i) {
                RavetPluginParameterV1 p{};
                if (changes[i].index >= entry->product->parameter_count || entry->parameter(changes[i].index, &p)) continue;
                AudioUnitEvent event{};
                event.mArgument.mParameter = {unit, p.id, kAudioUnitScope_Global, 0};
                const bool gesture = !(p.flags & RAVET_PLUGIN_PARAMETER_READ_ONLY);
                if (gesture) { event.mEventType = kAudioUnitEvent_BeginParameterChangeGesture; AUEventListenerNotify(nullptr, nullptr, &event); }
                event.mEventType = kAudioUnitEvent_ParameterValueChange; AUEventListenerNotify(nullptr, nullptr, &event);
                if (gesture) { event.mEventType = kAudioUnitEvent_EndParameterChangeGesture; AUEventListenerNotify(nullptr, nullptr, &event); }
            }
            if (count < changes.size()) break;
        }
    }
    void closeEditor() {
        if (editorOpen) { editorOpen = false; entry->editor_close(instance); edits(); }
    }
};
} // namespace ravet::auv2

@interface RAVET_AU_VIEW_CLASS : NSView {
    std::weak_ptr<ravet::auv2::Life> _life;
    BOOL _ownsEditor;
}
- (instancetype)initWithLife:(std::weak_ptr<ravet::auv2::Life>)life size:(NSSize)size;
@end
@implementation RAVET_AU_VIEW_CLASS
- (instancetype)initWithLife:(std::weak_ptr<ravet::auv2::Life>)life size:(NSSize)size {
    self = [super initWithFrame:NSMakeRect(0, 0, size.width, size.height)];
    if (self) {
        _life = life;
        const auto token = _life.lock();
        if (!token || !token->instance || token->editorOpen ||
            token->entry->editor_open(token->instance, RAVET_PLUGIN_VIEW_COCOA,
                (__bridge void *)self, uint32_t(size.width), uint32_t(size.height))) return nil;
        token->editorOpen = true;
        _ownsEditor = YES;
    }
    return self;
}
- (void)setFrameSize:(NSSize)size {
    if (!std::isfinite(size.width) || !std::isfinite(size.height)) return;
    const auto token = _life.lock();
    if (_ownsEditor && token && token->instance) {
        const auto &p = *token->entry->product;
        if (!p.editor_resizable) size = NSMakeSize(p.editor_width, p.editor_height);
        else {
            size.width = std::clamp(size.width, CGFloat(p.editor_width), CGFloat(p.editor_width) * 4);
            size.height = std::clamp(size.height, CGFloat(p.editor_height), CGFloat(p.editor_height) * 4);
        }
        if (token->entry->editor_resize(token->instance, uint32_t(size.width), uint32_t(size.height))) return;
    }
    [super setFrameSize:size];
}
- (void)dealloc {
    const auto token = _life.lock();
    if (_ownsEditor && token && token->instance) token->closeEditor();
}
@end

@interface RAVET_AU_FACTORY_CLASS : NSObject <AUCocoaUIBase>
@end
@implementation RAVET_AU_FACTORY_CLASS
- (unsigned)interfaceVersion { return 0; }
- (NSString *)description { return @"RAVET product editor"; }
- (NSView *)uiViewForAudioUnit:(AudioUnit)unit withSize:(NSSize)preferred {
    (void)preferred;
    if (!pthread_main_np()) return nil;
    ravet::auv2::Life *life = nullptr;
    UInt32 size = sizeof(life);
    if (AudioUnitGetProperty(unit, ravet::auv2::lifetimeProperty, kAudioUnitScope_Global, 0, &life, &size) || !life) return nil;
    const auto weak = life->weak_from_this();
    const auto token = weak.lock();
    if (!token || !token->instance) return nil;
    const auto &p = *token->entry->product;
    return [[RAVET_AU_VIEW_CLASS alloc] initWithLife:weak size:NSMakeSize(p.editor_width, p.editor_height)];
}
@end

namespace ravet::auv2 {
class EffectBase : public ausdk::AUEffectBase {
public: explicit EffectBase(AudioUnit unit) : AUEffectBase(unit, false) {}
};
class MidiBase : public ausdk::AUMIDIEffectBase {
public: explicit MidiBase(AudioUnit unit) : AUMIDIEffectBase(unit, false) {}
};
class InstrumentBase : public ausdk::MusicDeviceBase {
public: explicit InstrumentBase(AudioUnit unit) : MusicDeviceBase(unit, 0, 1) {}
};

template <class Base> class PluginAU final : public Base {
public:
    explicit PluginAU(AudioUnit unit) : Base(unit), entry_(checked(ravet_plugin_v1())), product_(*entry_.product) {
        this->CreateElements();
        // Element 0 of each scope is the main bus when it has that direction
        // (a main input exists only for audio-input products); then one element
        // per auxiliary bus with channels in that direction, in product order.
        if (product_.layouts[0].inputs) inputElements_.push_back({0, 0});
        outputElements_.push_back({0, 0});
        for (uint32_t i = 0; i < product_.auxiliary_count; ++i) {
            const auto &bus = product_.auxiliaries[i];
            if (bus.inputs) inputElements_.push_back({1 + i, bus.inputs});
            if (bus.outputs) outputElements_.push_back({1 + i, bus.outputs});
        }
        this->Inputs().SetNumberOfElements(UInt32(inputElements_.size()));
        if (outputElements_.size() != 1) this->Outputs().SetNumberOfElements(UInt32(outputElements_.size()));
        for (uint32_t i = 0; i < product_.layout_count; ++i)
            channels_.push_back({SInt16(product_.layouts[i].inputs), SInt16(product_.layouts[i].outputs)});
        // AUChannelInfo describes element 0 of each scope, and validators treat
        // input element 0 as the main input. Without a main input, element 0 is
        // the first auxiliary input (a sidechain), so advertise its fixed
        // count; the adapter still negotiates the main bus with channels_.
        advertised_ = channels_;
        if (!product_.layouts[0].inputs && !inputElements_.empty())
            for (auto &c : advertised_) c.inChannels = SInt16(inputElements_[0].channels);
        parameters_.resize(product_.parameter_count);
        for (uint32_t i = 0; i < product_.parameter_count; ++i) {
            auto &p = parameters_[i];
            if (entry_.parameter(i, &p) || entry_.parameter_index(p.id) != int32_t(i) ||
                !p.name || !p.unit || !std::isfinite(p.minimum) || !std::isfinite(p.maximum) ||
                p.minimum >= p.maximum || !std::isfinite(p.default_value))
                throw std::runtime_error("invalid AU parameter metadata");
            this->Globals()->SetParameter(p.id, p.default_value);
        }
        // Factory presets (0.2.0 tables): numbered in product order, named once.
        if (const auto *presets = ravet_plugin_presets(&entry_)) {
            if (presets->count > 1024 || (presets->count && !presets->presets))
                throw std::runtime_error("invalid RAVET preset list");
            for (uint32_t i = 0; i < presets->count; ++i) {
                const auto &preset = presets->presets[i];
                auto name = preset.name && preset.state ? string(preset.name) : nullptr;
                if (!name) throw std::runtime_error("invalid RAVET preset");
                factoryPresets_.push_back({SInt32(i), name});
            }
        }
        auto format = defaultFormat(product_.layouts[0].outputs);
        this->Output(0).SetStreamFormat(format);
        if (product_.layouts[0].inputs) this->Input(0).SetStreamFormat(defaultFormat(product_.layouts[0].inputs));
        for (const auto scope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) {
            const auto &elements = scope == kAudioUnitScope_Input ? inputElements_ : outputElements_;
            for (UInt32 k = 0; k < elements.size(); ++k) {
                if (!elements[k].bus) continue;
                auto &element = this->IOElement(scope, k);
                element.SetStreamFormat(defaultFormat(elements[k].channels));
                auto name = string(product_.auxiliaries[elements[k].bus - 1].name);
                if (!name) throw std::runtime_error("invalid AU element name");
                element.SetName(name); CFRelease(name);
            }
        }
        life_ = std::make_shared<Life>();
        life_->entry = &entry_; life_->unit = unit;
        mainCall([&] {
            life_->instance = entry_.create();
            if (!life_->instance) throw std::runtime_error("RAVET instance creation failed");
            life_->poll = [this] { poll(); };
            const std::weak_ptr<Life> weak = life_;
            timer_ = [NSTimer timerWithTimeInterval:1.0 / 30 repeats:YES block:^(NSTimer *) {
                // poll() makes table calls (which catch panics) and SDK
                // PropertyChanged notifications; none allocates or throws.
                if (const auto token = weak.lock(); token && token->instance) token->poll();
            }];
            [[NSRunLoop mainRunLoop] addTimer:timer_ forMode:NSRunLoopCommonModes];
        });
    }
    ~PluginAU() override {
        mainCall([&] {
            [timer_ invalidate]; timer_ = nil;
            const auto token = life_;
            token->closeEditor();
            void *instance = token->instance;
            // Invalidate before destruction, including any reentrant native
            // view callback triggered while the product tears down its UI.
            token->instance = nullptr;
            token->poll = {};
            if (prepared_) entry_.deactivate(instance);
            entry_.destroy(instance);
            life_.reset();
        });
        for (auto &preset : factoryPresets_) CFRelease(preset.presetName);
    }
    // kAudioUnitProperty_FactoryPresets: the product's presets, numbered from
    // 0. The array holds pointers to presets the unit owns (AUBase convention).
    OSStatus GetPresets(CFArrayRef *output) const override {
        if (factoryPresets_.empty()) return kAudioUnitErr_InvalidProperty;
        if (!output) return noErr;
        auto array = CFArrayCreateMutable(nullptr, CFIndex(factoryPresets_.size()), nullptr);
        if (!array) return memFullErr;
        for (const auto &preset : factoryPresets_) CFArrayAppendValue(array, &preset);
        *output = array;
        return noErr;
    }
    // PresentPreset with a factory number: load that preset's envelope.
    OSStatus NewFactoryPresetSet(const AUPreset &preset) override {
        if (preset.presetNumber < 0 || size_t(preset.presetNumber) >= factoryPresets_.size())
            return kAudioUnitErr_InvalidPropertyValue;
        const auto &record = ravet_plugin_presets(&entry_)->presets[preset.presetNumber];
        int32_t result = 1;
        mainCall([&] {
            result = entry_.load_state(life_->instance, record.state, record.state_length);
            if (!result) stateReplaced();
        });
        if (result) return kAudioUnitErr_InvalidPropertyValue;
        Base::SetAFactoryPresetAsCurrent(factoryPresets_[preset.presetNumber]);
        return noErr;
    }
    OSStatus Initialize() override {
        const auto &out = this->Output(0).GetStreamFormat();
        const auto inputs = product_.layouts[0].inputs ? this->Input(0).GetStreamFormat().mChannelsPerFrame : 0;
        bool match = false;
        for (const auto &c : channels_) if (inputs == uint32_t(c.inChannels) && out.mChannelsPerFrame == uint32_t(c.outChannels)) match = true;
        if (!match || !ValidFormat(kAudioUnitScope_Output, 0, out) ||
            (inputs && (!ValidFormat(kAudioUnitScope_Input, 0, this->Input(0).GetStreamFormat()) ||
                this->Input(0).GetStreamFormat().mSampleRate != out.mSampleRate))) return kAudioUnitErr_FormatNotSupported;
        // Auxiliary elements keep their fixed channel counts and share the rate.
        for (const auto scope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) {
            const auto &elements = scope == kAudioUnitScope_Input ? inputElements_ : outputElements_;
            for (UInt32 k = 0; k < elements.size(); ++k) {
                if (!elements[k].bus) continue;
                const auto &format = this->IOElement(scope, k).GetStreamFormat();
                if (!ValidFormat(scope, k, format) || format.mSampleRate != out.mSampleRate) return kAudioUnitErr_FormatNotSupported;
            }
        }
        RavetNativeProcessorConfigV1 config{};
        config.maximum_frames = this->GetMaxFramesPerSlice();
        config.maximum_events = eventCapacity; config.maximum_output_events = product_.note_output ? eventCapacity : 0;
        config.bus_count = 1 + product_.auxiliary_count; config.sample_rate = out.mSampleRate; config.buses[0] = {inputs, out.mChannelsPerFrame};
        for (uint32_t i = 0; i < product_.auxiliary_count; ++i)
            config.buses[1 + i] = {product_.auxiliaries[i].inputs, product_.auxiliaries[i].outputs};
        config.version = RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(config.bus_count);
        if (!map_.configure(config)) return kAudioUnitErr_FormatNotSupported;
        // Render-thread storage, prepared here: shared silence for unconnected
        // auxiliary inputs and, with several output elements, one scratch list per
        // element so a render cycle can serve every element the host pulls.
        silence_.assign(config.maximum_frames, 0.f);
        silentInputs_.assign(inputElements_.size(), {});
        for (size_t k = 0; k < inputElements_.size(); ++k)
            if (inputElements_[k].bus) silentInputs_[k].build(inputElements_[k].channels, config.maximum_frames, silence_.data());
        outputScratch_.assign(outputElements_.size() > 1 ? outputElements_.size() : 0, {});
        outputLists_.assign(outputScratch_.size(), nullptr);
        for (size_t k = 0; k < outputScratch_.size(); ++k) {
            outputScratch_[k].build(outputElements_[k].bus ? outputElements_[k].channels : out.mChannelsPerFrame, config.maximum_frames, nullptr);
            outputLists_[k] = outputScratch_[k].list();
        }
        cycleStatus_ = noErr; cycleFrames_ = 0; cycleSilent_ = false;
        // AUEffectBase::Initialize checks input element 0 against the channel
        // table and keeps it as the main input. A MIDI effect (aumf) with no main
        // input has no such element, or has a sidechain there, so skip it: the
        // checks above cover the formats and RenderBus/Render never use its
        // main-input state.
        OSStatus base = noErr;
        if constexpr (std::is_base_of_v<ausdk::AUEffectBase, Base>)
            base = product_.layouts[0].inputs ? Base::Initialize() : ausdk::AUBase::Initialize();
        else base = Base::Initialize();
        if (base) return base;
        int32_t result = 1;
        // MIDI 2.0 products send UMP through the host's event-list callback
        // when it set one, and MIDI 1 through the MIDI output callback otherwise.
        const bool umpOutput = product_.note_output && noteModel() == RAVET_PLUGIN_NOTE_MODEL_MIDI2 && eventListCallback_;
        const bool selectable = RAVET_PLUGIN_ENTRY_HAS(&entry_, set_note_output) && entry_.set_note_output;
        mainCall([&] {
            result = selectable && noteModel() != RAVET_PLUGIN_NOTE_MODEL_MIDI1 &&
                entry_.set_note_output(life_->instance, umpOutput ? RAVET_PLUGIN_NOTE_OUTPUT_UMP : RAVET_PLUGIN_NOTE_OUTPUT_MIDI1);
            if (!result) result = entry_.prepare(life_->instance, &config);
        });
        if (result) { Base::Cleanup(); return kAudioUnitErr_FailedInitialization; }
        umpOutput_ = umpOutput && selectable;
        prepared_ = true; sampleRate_ = out.mSampleRate;
        mainCall([&] { readTiming(); }); pending_ = 0;
        return noErr;
    }
    void Cleanup() override {
        if (prepared_) mainCall([&] { entry_.deactivate(life_->instance); });
        prepared_ = false; pending_ = 0;
        Base::Cleanup();
    }
    OSStatus Reset(AudioUnitScope scope, AudioUnitElement element) override {
        if (scope != kAudioUnitScope_Global || element) return kAudioUnitErr_InvalidScope;
        pending_ = 0;
        return entry_.reset(life_->instance) ? OSStatus(kAudioUnitErr_CannotDoInCurrentContext) : OSStatus(noErr);
    }
    bool CanScheduleParameters() const noexcept override { return true; }
    bool StreamFormatWritable(AudioUnitScope scope, AudioUnitElement element) override {
        return !this->IsInitialized() && elementInfo(scope, element);
    }
    bool ValidFormat(AudioUnitScope scope, AudioUnitElement element, const AudioStreamBasicDescription &format) override {
        const auto info = elementInfo(scope, element);
        if (!info || !ravet::au::NativeAuAudioFormat::format(format, format.mChannelsPerFrame, format.mSampleRate)) return false;
        // An auxiliary element accepts only its bus's channel count.
        if (info->bus) return format.mChannelsPerFrame == info->channels;
        for (const auto &c : channels_)
            if (format.mChannelsPerFrame == uint32_t(scope == kAudioUnitScope_Input ? c.inChannels : c.outChannels)) return true;
        return false;
    }
    // The main elements lead the unit's sample rate: auxiliary elements follow a
    // main rate change, so a host that configures only element 0 still
    // initializes. A rate set on an auxiliary element must match at Initialize.
    OSStatus ChangeStreamFormat(AudioUnitScope scope, AudioUnitElement element,
                                const AudioStreamBasicDescription &previous, const AudioStreamBasicDescription &next) override {
        const auto status = Base::ChangeStreamFormat(scope, element, previous, next);
        const auto info = scope == kAudioUnitScope_Global ? &outputElements_[0] : elementInfo(scope, element);
        if (status || !info || info->bus || previous.mSampleRate == next.mSampleRate) return status;
        for (const auto auxScope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) {
            const auto &elements = auxScope == kAudioUnitScope_Input ? inputElements_ : outputElements_;
            for (UInt32 k = 0; k < elements.size(); ++k) {
                if (!elements[k].bus) continue;
                const auto current = this->IOElement(auxScope, k).GetStreamFormat();
                auto updated = current; updated.mSampleRate = next.mSampleRate;
                if (current.mSampleRate != next.mSampleRate && ValidFormat(auxScope, k, updated))
                    Base::ChangeStreamFormat(auxScope, k, current, updated);
            }
        }
        return status;
    }
    UInt32 SupportedNumChannels(const AUChannelInfo **info) override {
        if (info) *info = advertised_.data();
        return advertised_.size();
    }
    OSStatus GetParameterList(AudioUnitScope scope, AudioUnitParameterID *ids, UInt32 &count) override {
        if (scope != kAudioUnitScope_Global) return kAudioUnitErr_InvalidScope;
        count = parameters_.size();
        if (ids) for (const auto &p : parameters_) *ids++ = p.id;
        return noErr;
    }
    OSStatus GetParameterInfo(AudioUnitScope scope, AudioUnitParameterID id, AudioUnitParameterInfo &info) override {
        const auto index = entry_.parameter_index(id);
        if (scope != kAudioUnitScope_Global) return kAudioUnitErr_InvalidScope;
        if (index < 0 || uint32_t(index) >= parameters_.size()) return kAudioUnitErr_InvalidParameter;
        const auto &p = parameters_[index];
        info = {};
        info.cfNameString = string(p.name);
        info.flags = kAudioUnitParameterFlag_HasCFNameString | kAudioUnitParameterFlag_CFNameRelease | kAudioUnitParameterFlag_IsReadable;
        info.flags |= kAudioUnitParameterFlag_ValuesHaveStrings;
        if (!(p.flags & RAVET_PLUGIN_PARAMETER_READ_ONLY)) info.flags |= kAudioUnitParameterFlag_IsWritable;
        if (!(p.flags & RAVET_PLUGIN_PARAMETER_AUTOMATABLE)) info.flags |= kAudioUnitParameterFlag_NonRealTime;
        if (p.flags & RAVET_PLUGIN_PARAMETER_HIDDEN) info.flags |= kAudioUnitParameterFlag_ExpertMode;
        if (p.scale == 1) info.flags |= kAudioUnitParameterFlag_DisplayLogarithmic;
        info.minValue = p.minimum; info.maxValue = p.maximum; info.defaultValue = p.default_value;
        info.unit = kAudioUnitParameterUnit_Generic;
        if (p.flags & RAVET_PLUGIN_PARAMETER_BYPASS) info.unit = kAudioUnitParameterUnit_Boolean;
        else if (indexed(p)) info.unit = kAudioUnitParameterUnit_Indexed;
        else if (std::strcmp(p.unit, "dB") == 0) info.unit = kAudioUnitParameterUnit_Decibels;
        else if (std::strcmp(p.unit, "Hz") == 0) info.unit = kAudioUnitParameterUnit_Hertz;
        else if (std::strcmp(p.unit, "%") == 0) info.unit = kAudioUnitParameterUnit_Percent;
        else if (std::strcmp(p.unit, "ms") == 0) info.unit = kAudioUnitParameterUnit_Milliseconds;
        else if (*p.unit) { info.unit = kAudioUnitParameterUnit_CustomUnit; info.unitName = string(p.unit); }
        return noErr;
    }
    OSStatus GetParameterValueStrings(AudioUnitScope scope, AudioUnitParameterID id, CFArrayRef *strings) override {
        const auto index = entry_.parameter_index(id);
        if (scope != kAudioUnitScope_Global) return kAudioUnitErr_InvalidScope;
        if (index < 0 || uint32_t(index) >= parameters_.size() || !indexed(parameters_[index]) || parameters_[index].steps > 65535)
            return kAudioUnitErr_InvalidParameter;
        if (!strings) return noErr;
        const auto &p = parameters_[index];
        auto array = CFArrayCreateMutable(nullptr, p.steps + 1, &kCFTypeArrayCallBacks);
        if (!array) return memFullErr;
        for (uint32_t i = 0; i <= p.steps; ++i) {
            char text[1024]{};
            if (entry_.value_to_text(index, p.minimum + i, text, sizeof(text))) { CFRelease(array); return kAudioUnitErr_InvalidParameterValue; }
            auto value = string(text);
            if (!value) { CFRelease(array); return memFullErr; }
            CFArrayAppendValue(array, value); CFRelease(value);
        }
        *strings = array; return noErr;
    }
    OSStatus GetParameter(AudioUnitParameterID id, AudioUnitScope scope, AudioUnitElement element, AudioUnitParameterValue &value) noexcept override {
        const auto index = entry_.parameter_index(id);
        if (scope != kAudioUnitScope_Global || element) return kAudioUnitErr_InvalidScope;
        if (index < 0 || uint32_t(index) >= parameters_.size()) return kAudioUnitErr_InvalidParameter;
        value = entry_.get_value(life_->instance, index); return noErr;
    }
    OSStatus SetParameter(AudioUnitParameterID id, AudioUnitScope scope, AudioUnitElement element, AudioUnitParameterValue value, UInt32 offset) noexcept override {
        double physical = 0;
        const auto result = parameterValue(id, scope, element, value, physical);
        if (result) return result;
        if (!offset && pthread_main_np())
            return entry_.set_value(life_->instance, entry_.parameter_index(id), physical) ? OSStatus(kAudioUnitErr_InvalidParameterValue) : OSStatus(noErr);
        if (pending_ == eventCapacity || offset >= this->GetMaxFramesPerSlice()) return kAudioUnitErr_InvalidParameterValue;
        events_[pending_++] = parameterEvent(id, offset, physical); return noErr;
    }
    OSStatus ScheduleParameter(const AudioUnitParameterEvent *events, UInt32 count) noexcept override {
        if (count && !events) return kAudio_ParamError;
        // Staged in prepared storage, not a zeroed 56 KiB stack array on the
        // render thread; committed to events_ only when every event is valid.
        auto &candidate = scheduled_;
        uint32_t used = 0;
        for (UInt32 i = 0; i < count; ++i) {
            const auto &e = events[i];
            if (e.eventType == kParameterEvent_Immediate) {
                double physical = 0;
                const auto status = parameterValue(e.parameter, e.scope, e.element, e.eventValues.immediate.value, physical);
                if (status) return status;
                if (used >= eventCapacity - pending_ || e.eventValues.immediate.bufferOffset >= this->GetMaxFramesPerSlice()) return kAudioUnitErr_InvalidParameterValue;
                candidate[used++] = parameterEvent(e.parameter, e.eventValues.immediate.bufferOffset, physical);
            } else if (e.eventType == kParameterEvent_Ramped) {
                const auto &r = e.eventValues.ramp;
                const int64_t start = r.startBufferOffset, end = start + r.durationInFrames;
                if (!r.durationInFrames || end <= 0 || end > this->GetMaxFramesPerSlice() ||
                    !std::isfinite(r.startValue) || !std::isfinite(r.endValue)) return kAudioUnitErr_InvalidParameterValue;
                // Bounded per-sample expansion preserves the product's own
                // automation policy without slicing its DSP/transport calls.
                for (int64_t frame = std::max<int64_t>(0, start); frame < end; ++frame) {
                    double physical = 0;
                    const auto value = r.startValue + (r.endValue - r.startValue) * double(frame - start) / r.durationInFrames;
                    const auto status = parameterValue(e.parameter, e.scope, e.element, value, physical);
                    if (status) return status;
                    if (used >= eventCapacity - pending_) return kAudioUnitErr_InvalidParameterValue;
                    candidate[used++] = parameterEvent(e.parameter, frame, physical);
                }
                double physical = 0;
                const auto status = parameterValue(e.parameter, e.scope, e.element, r.endValue, physical);
                if (status) return status;
                if (used >= eventCapacity - pending_) return kAudioUnitErr_InvalidParameterValue;
                candidate[used++] = parameterEvent(e.parameter, end, physical);
            } else return kAudioUnitErr_InvalidParameterValue;
        }
        std::copy_n(candidate.begin(), used, events_.begin() + pending_); pending_ += used; return noErr;
    }
    OSStatus MIDIEvent(UInt32 status, UInt32 data1, UInt32 data2, UInt32 offset) noexcept override {
        if (!product_.note_input) return kAudioUnitErr_InvalidProperty;
        if (status < 0x80 || status > 0xff || status == 0xf0 || status == 0xf7 || data1 > 127 || data2 > 127 ||
            offset >= this->GetMaxFramesPerSlice() || pending_ == eventCapacity) return kAudioUnitErr_InvalidParameterValue;
        const uint32_t kind = status & 0xf0;
        const uint32_t size = status < 0xf0 ? ((kind == 0xc0 || kind == 0xd0) ? 2 : 3) :
            (status == 0xf1 || status == 0xf3 ? 2 : status == 0xf2 ? 3 :
            (status == 0xf6 || status == 0xf8 || status == 0xfa || status == 0xfb || status == 0xfc || status == 0xfe || status == 0xff ? 1 : 0));
        if (!size) return kAudioUnitErr_InvalidParameterValue;
        RavetNativeEventV1 event{}; event.kind = RAVET_NATIVE_MIDI; event.offset = offset; event.detail = size;
        event.words[0] = status | (size >= 2 ? data1 << 8 : 0) | (size == 3 ? data2 << 16 : 0);
        events_[pending_++] = event; return noErr;
    }
#if AUSDK_HAVE_MIDI2
    // MusicDeviceMIDIEventList: every complete UMP of every packet, at the
    // call's offset (the packets' time stamps are not sample offsets here). The
    // table converts them to the product's note model. All or nothing: a
    // malformed or over-full list adds no events.
    OSStatus MIDIEventList(UInt32 offset, const struct MIDIEventList *list) noexcept override {
        if (!product_.note_input) return kAudioUnitErr_InvalidProperty;
        if (!list || offset >= this->GetMaxFramesPerSlice()) return kAudioUnitErr_InvalidParameterValue;
        static constexpr uint32_t sizes[16] = {1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4};
        for (int pass = 0; pass < 2; ++pass) {
            uint32_t added = 0;
            const MIDIEventPacket *packet = &list->packet[0];
            for (UInt32 i = 0; i < list->numPackets; ++i) {
                if (packet->wordCount > 64) return kAudioUnitErr_InvalidParameterValue;
                for (UInt32 w = 0; w < packet->wordCount;) {
                    const uint32_t size = sizes[packet->words[w] >> 28];
                    if (w + size > packet->wordCount) return kAudioUnitErr_InvalidParameterValue;
                    // SysEx7 reaches only products that declare SysEx.
                    if (packet->words[w] >> 28 == 3 && !sysex()) { w += size; continue; }
                    if (pass == 0) {
                        if (added == eventCapacity - pending_) return kAudioUnitErr_InvalidParameterValue;
                    } else {
                        RavetNativeEventV1 event{}; event.kind = RAVET_NATIVE_UMP; event.offset = offset; event.detail = size;
                        for (uint32_t k = 0; k < size; ++k) event.words[k] = packet->words[w + k];
                        events_[pending_ + added] = event;
                    }
                    ++added; w += size;
                }
                packet = MIDIEventPacketNext(packet);
            }
            if (pass == 1) pending_ += added;
        }
        return noErr;
    }
#endif
    // MusicDeviceSysEx and SysEx in MIDI packet lists (one call per packet, from
    // F0 to the packet's end): SysEx7 records at offset 0 for products that
    // declare SysEx. A message without F7 ends with its call; one that does not
    // fit in the block's events is rejected whole.
    OSStatus SysEx(const UInt8 *data, UInt32 length) noexcept override {
        if (!product_.note_input || !sysex()) return kAudio_UnimplementedError;
        if (!data || !length) return kAudio_ParamError;
        const uint32_t made = sysexIn_.message(data, length, 0, events_.data() + pending_, eventCapacity - pending_);
        if (!made) return kAudioUnitErr_InvalidParameterValue;
        pending_ += made; return noErr;
    }

    OSStatus Render(AudioUnitRenderActionFlags &flags, const AudioTimeStamp &time, UInt32 frames) noexcept override {
        // This override is noexcept, so an exception would terminate the host.
        // With AudioUnitSDK 1.4 the element/buffer accessors below cannot throw
        // here (DoRender prepares the output, PullInput returns its errors and
        // every element the product declares exists), but they are declared to
        // throw; contain any exception and output silence instead.
        try {
            AudioBufferList *output = &this->Output(0).GetBufferList();
            return render(flags, time, frames, &output);
        } catch (...) {
            try {
                if (const auto output = this->Output(0).GetBufferListOrError()) silence(*output, frames);
            } catch (...) {}
            flags |= kAudioUnitRenderAction_OutputIsSilence;
            return kAudioUnitErr_CannotDoInCurrentContext;
        }
    }
    // Hosts pull each output element separately. With auxiliary outputs, the
    // first pull of a render cycle (a new sample time) processes the whole
    // product once into prepared per-element scratch; that pull and later pulls
    // of other elements in the same cycle copy their element's result out.
    OSStatus RenderBus(AudioUnitRenderActionFlags &flags, const AudioTimeStamp &time, UInt32 bus, UInt32 frames) noexcept override {
        if (outputElements_.size() == 1) return Base::RenderBus(flags, time, bus, frames);
        AudioBufferList *target = nullptr;
        try {
            target = &this->Output(bus).GetBufferList();
            if (bus >= outputScratch_.size()) { silence(*target, frames); flags |= kAudioUnitRenderAction_OutputIsSilence; return kAudioUnitErr_InvalidElement; }
            if (this->NeedsToRender(time)) {
                auto cycleFlags = flags;
                cycleFrames_ = frames;
                cycleStatus_ = render(cycleFlags, time, frames, outputLists_.data());
                cycleSilent_ = (cycleFlags & kAudioUnitRenderAction_OutputIsSilence) != 0;
            } else if (frames != cycleFrames_) {
                silence(*target, frames); flags |= kAudioUnitRenderAction_OutputIsSilence;
                return kAudioUnitErr_CannotDoInCurrentContext;
            }
            const auto &source = *outputLists_[bus];
            if (target->mNumberBuffers != source.mNumberBuffers) {
                silence(*target, frames); flags |= kAudioUnitRenderAction_OutputIsSilence; return kAudio_ParamError;
            }
            for (UInt32 c = 0; c < source.mNumberBuffers; ++c) {
                auto &b = target->mBuffers[c];
                if (!b.mData || b.mNumberChannels != 1 || b.mDataByteSize < frames * sizeof(float)) {
                    silence(*target, frames); flags |= kAudioUnitRenderAction_OutputIsSilence; return kAudio_ParamError;
                }
                std::memcpy(b.mData, source.mBuffers[c].mData, frames * sizeof(float));
            }
            if (cycleSilent_) flags |= kAudioUnitRenderAction_OutputIsSilence;
            else flags &= ~kAudioUnitRenderAction_OutputIsSilence;
            return cycleStatus_;
        } catch (...) {
            if (target) silence(*target, frames);
            flags |= kAudioUnitRenderAction_OutputIsSilence;
            return kAudioUnitErr_CannotDoInCurrentContext;
        }
    }
    // outputs: one buffer list per output element, in element order.
    OSStatus render(AudioUnitRenderActionFlags &flags, const AudioTimeStamp &time, UInt32 frames, AudioBufferList *const *outputs) {
        const auto outputCount = uint32_t(outputElements_.size());
        const auto count = pending_; pending_ = 0;
        auto silenceAll = [&] { for (uint32_t k = 0; k < outputCount; ++k) silence(*outputs[k], frames); };
        auto fault = [&](OSStatus error) { silenceAll(); flags |= kAudioUnitRenderAction_OutputIsSilence; return error; };
        if (!prepared_ || frames > map_.maximumFrames()) return fault(kAudioUnitErr_TooManyFramesToProcess);
        std::array<const AudioBufferList *, RAVET_NATIVE_PROCESSOR_MAX_BUSES> inputs{};
        const auto inputCount = uint32_t(inputElements_.size());
        for (uint32_t k = 0; k < inputCount; ++k) {
            const auto &info = inputElements_[k];
            if (!info.bus) {
                const auto status = this->Input(k).PullInput(flags, time, k, frames);
                if (status) return fault(status);
                inputs[k] = &this->Input(k).GetBufferList();
                continue;
            }
            // Unconnected or failing auxiliary inputs (e.g. no sidechain
            // routed) reach the product as prepared silence.
            inputs[k] = silentInputs_[k].list();
            auto &element = this->Input(k);
            AudioUnitRenderActionFlags pullFlags = flags;
            if (!element.IsActive() || element.PullInput(pullFlags, time, k, frames)) continue;
            const auto &pulled = element.GetBufferList();
            if (usable(pulled, info.channels, frames)) inputs[k] = &pulled;
        }
        ravet::au::NativeAuAudioBlock block;
        if (!map_.map(inputCount ? inputs.data() : nullptr, inputCount, outputs, outputCount, frames, block)) return fault(kAudioUnitErr_FormatNotSupported);
        for (uint32_t i = 0; i < count; ++i) {
            if (events_[i].offset > frames) return fault(kAudioUnitErr_InvalidParameterValue);
            // Stable bounded insertion sort: preserves simultaneous host events.
            const auto event = events_[i]; uint32_t j = i;
            while (j && events_[j - 1].offset > event.offset) { events_[j] = events_[j - 1]; --j; }
            events_[j] = event;
        }
        ravet::au::NativeAuTransportSnapshot transport;
        if (!ravet::au::nativeTransport(this->GetHostCallbackInfo(), transport)) return fault(kAudioUnitErr_InvalidPropertyValue);
        uint32_t processCount = count;
        if (frames) while (processCount && events_[processCount - 1].offset == frames) --processCount;
        RavetNativeProcessorResultV1 result{};
        const auto code = entry_.process(life_->instance, block.buses(), map_.busCount(), frames, events_.data(), processCount,
            &transport.transport(), outputEvents_.data(), product_.note_output ? eventCapacity : 0, &result);
        if (code || result.status > 1 || result.event_count > (product_.note_output ? eventCapacity : 0)) return fault(kAudioUnitErr_CannotDoInCurrentContext);
        const bool latencyChanged = entry_.latency_changed(life_->instance) != 0;
        // Tail can change without a latency change. Query between process calls
        // on the same audio owner; property getters only read atomic snapshots.
        if (readTiming() || latencyChanged) timingChanged_.store(true, std::memory_order_release);
        if (product_.note_output && umpOutput_) {
            if (!deliverUmp(time, result.event_count, frames)) return fault(kAudioUnitErr_InvalidParameterValue);
        } else if (product_.note_output) {
            const uint32_t shortCount = takeSysEx(result.event_count);
            if (!midi_.stage(outputEvents_.data(), shortCount, frames)) return fault(kAudioUnitErr_InvalidParameterValue);
            // A missing/rejecting callback cannot undo successful DSP. No replay.
            midi_.deliver(midiCallback_, &time, 0);
            deliverSysEx(time);
        }
        flags &= ~kAudioUnitRenderAction_OutputIsSilence;
        if (result.status == 1) { silenceAll(); flags |= kAudioUnitRenderAction_OutputIsSilence; }
        // A ramp endpoint at the buffer boundary becomes offset zero of the
        // next render, so its final value is held after the ramp completes.
        for (uint32_t i = processCount; i < count; ++i) {
            events_[pending_] = events_[i]; events_[pending_++].offset = 0;
        }
        return noErr;
    }
    Float64 GetLatency() noexcept override { return latency_.load(std::memory_order_relaxed); }
    Float64 GetTailTime() noexcept override { return tail_.load(std::memory_order_relaxed); }
    bool SupportsTail() noexcept override { return true; }

    OSStatus SaveState(CFPropertyListRef *output) override {
        if (!output) return kAudio_ParamError;
        OSStatus status = kAudioUnitErr_InvalidPropertyValue;
        mainCall([&] {
            uint32_t length = 0;
            if (entry_.save_state(life_->instance, nullptr, 0, &length) || length > maximumStateBytes) return;
            std::vector<uint8_t> bytes(length);
            if (entry_.save_state(life_->instance, bytes.data(), bytes.size(), &length) || length > bytes.size()) return;
            auto dictionary = CFDictionaryCreateMutable(nullptr, 0, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks);
            for (const auto &field : {std::pair{CFSTR("version"), uint32_t(0)}, {CFSTR("type"), product_.au_type},
                {CFSTR("subtype"), product_.au_subtype}, {CFSTR("manufacturer"), product_.au_manufacturer}}) {
                const auto value = int32_t(field.second);
                auto number = CFNumberCreate(nullptr, kCFNumberSInt32Type, &value);
                CFDictionarySetValue(dictionary, field.first, number); CFRelease(number);
            }
            auto data = CFDataCreate(nullptr, bytes.data(), length);
            // The present preset (AUBase handles it in DispatchGetProperty, which
            // retains the name), unless it is AUBase's "Untitled" default.
            AUPreset preset{};
            if (this->DispatchGetProperty(kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &preset) != noErr)
                preset.presetName = nullptr;
            if (preset.presetName && preset.presetNumber < 0 && CFEqual(preset.presetName, CFSTR("Untitled"))) {
                CFRelease(preset.presetName); preset.presetName = nullptr;
            }
            auto name = preset.presetName ? preset.presetName : string(product_.name);
            CFDictionarySetValue(dictionary, CFSTR("RAVET"), data); CFRelease(data);
            CFDictionarySetValue(dictionary, CFSTR("name"), name); CFRelease(name);
            *output = dictionary; status = noErr;
        });
        return status;
    }
    OSStatus RestoreState(CFPropertyListRef state) override {
        if (!state || CFGetTypeID(state) != CFDictionaryGetTypeID()) return kAudioUnitErr_InvalidPropertyValue;
        const auto dictionary = static_cast<CFDictionaryRef>(state);
        for (const auto &field : {std::pair{CFSTR("version"), uint32_t(0)}, {CFSTR("type"), product_.au_type},
            {CFSTR("subtype"), product_.au_subtype}, {CFSTR("manufacturer"), product_.au_manufacturer}}) {
            const auto value = CFDictionaryGetValue(dictionary, field.first); int32_t decoded = 0;
            if (!value || CFGetTypeID(value) != CFNumberGetTypeID() ||
                !CFNumberGetValue(static_cast<CFNumberRef>(value), kCFNumberSInt32Type, &decoded) || uint32_t(decoded) != field.second)
                return kAudioUnitErr_InvalidPropertyValue;
        }
        auto value = CFDictionaryGetValue(dictionary, CFSTR("RAVET"));
        // State an earlier version saved under its own key, for the product's import.
        const auto legacy = ravet_plugin_legacy_state(&entry_);
        if (!value && legacy && legacy->au_key && *legacy->au_key) {
            auto key = CFStringCreateWithCString(nullptr, legacy->au_key, kCFStringEncodingUTF8);
            if (key) { value = CFDictionaryGetValue(dictionary, key); CFRelease(key); }
        }
        if (!value || CFGetTypeID(value) != CFDataGetTypeID()) return kAudioUnitErr_InvalidPropertyValue;
        auto data = static_cast<CFDataRef>(value);
        if (CFDataGetLength(data) > maximumStateBytes) return kAudioUnitErr_InvalidPropertyValue;
        int32_t result = 1;
        mainCall([&] {
            result = entry_.load_state(life_->instance, CFDataGetBytePtr(data), CFDataGetLength(data));
            if (!result) {
                auto name = CFDictionaryGetValue(dictionary, CFSTR("name"));
                if (name && CFGetTypeID(name) == CFStringGetTypeID())
                    Base::NewCustomPresetSet({-1, static_cast<CFStringRef>(name)});
                stateReplaced();
            }
        });
        return result ? OSStatus(kAudioUnitErr_InvalidPropertyValue) : OSStatus(noErr);
    }
    OSStatus GetPropertyInfo(AudioUnitPropertyID id, AudioUnitScope scope, AudioUnitElement element, UInt32 &size, bool &writable) override {
        if (customProperty(id)) {
            if (scope != kAudioUnitScope_Global || element) return kAudioUnitErr_InvalidScope;
            if ((id == kAudioUnitProperty_HostMIDIProtocol && !product_.note_input && !product_.note_output) ||
                (id == kAudioUnitProperty_MIDIOutputEventListCallback &&
                    (!product_.note_output || noteModel() != RAVET_PLUGIN_NOTE_MODEL_MIDI2)) ||
                ((id == kAudioUnitProperty_SupportsMPE || id == kAudioUnitProperty_AudioUnitMIDIProtocol) && !product_.note_input) ||
                (id == kAudioUnitProperty_SupportsMPE && noteModel() == RAVET_PLUGIN_NOTE_MODEL_MIDI1) ||
                (id == kAudioUnitProperty_AudioUnitMIDIProtocol && noteModel() != RAVET_PLUGIN_NOTE_MODEL_MIDI2) ||
                (id == kAudioUnitProperty_BypassEffect && product_.bypass_index < 0) ||
                ((id == kAudioUnitProperty_MIDIOutputCallback || id == kAudioUnitProperty_MIDIOutputCallbackInfo) && !product_.note_output) ||
                ((id == kAudioUnitProperty_CocoaUI || id == lifetimeProperty) && !product_.editor_width)) return kAudioUnitErr_InvalidProperty;
            size = id == kAudioUnitProperty_BypassEffect || id == kAudioUnitProperty_SupportsMPE ? sizeof(UInt32) :
                id == kAudioUnitProperty_AudioUnitMIDIProtocol || id == kAudioUnitProperty_HostMIDIProtocol ? sizeof(SInt32) :
                id == kAudioUnitProperty_MIDIOutputEventListCallback ? sizeof(AUMIDIEventListBlock) :
                id == kAudioUnitProperty_CocoaUI ? sizeof(AudioUnitCocoaViewInfo) :
                id == lifetimeProperty ? sizeof(Life *) :
                id == kAudioUnitProperty_ParameterStringFromValue ? sizeof(AudioUnitParameterStringFromValue) :
                id == kAudioUnitProperty_ParameterValueFromString ? sizeof(AudioUnitParameterValueFromString) :
                id == kAudioUnitProperty_MIDIOutputCallback ? sizeof(AUMIDIOutputCallbackStruct) :
                id == kAudioUnitProperty_ClassInfoFromDocument ? sizeof(CFPropertyListRef) : sizeof(CFArrayRef);
            writable = id == kAudioUnitProperty_BypassEffect || id == kAudioUnitProperty_MIDIOutputCallback ||
                id == kAudioUnitProperty_ClassInfoFromDocument || id == kAudioUnitProperty_MIDIOutputEventListCallback ||
                id == kAudioUnitProperty_HostMIDIProtocol;
            return noErr;
        }
        return Base::GetPropertyInfo(id, scope, element, size, writable);
    }
    OSStatus GetProperty(AudioUnitPropertyID id, AudioUnitScope scope, AudioUnitElement element, void *data) override {
        if (!customProperty(id)) return Base::GetProperty(id, scope, element, data);
        UInt32 size; bool writable;
        const auto status = GetPropertyInfo(id, scope, element, size, writable);
        if (status || !data) return status ? status : kAudio_ParamError;
        switch (id) {
        case lifetimeProperty: *static_cast<Life **>(data) = life_.get(); return noErr;
        case kAudioUnitProperty_CocoaUI: {
            auto &info = *static_cast<AudioUnitCocoaViewInfo *>(data);
            NSBundle *bundle = [NSBundle bundleWithIdentifier:@RAVET_AU_BUNDLE_ID];
            if (!bundle) return kAudioUnitErr_InvalidPropertyValue;
            info.mCocoaAUViewBundleLocation = (__bridge_retained CFURLRef)bundle.bundleURL;
            info.mCocoaAUViewClass[0] = (__bridge_retained CFStringRef)NSStringFromClass([RAVET_AU_FACTORY_CLASS class]); return noErr;
        }
        case kAudioUnitProperty_BypassEffect:
            *static_cast<UInt32 *>(data) = entry_.get_value(life_->instance, product_.bypass_index) >= .5; return noErr;
        case kAudioUnitProperty_ParameterStringFromValue: {
            auto &request = *static_cast<AudioUnitParameterStringFromValue *>(data);
            const auto index = entry_.parameter_index(request.inParamID);
            if (index < 0) return kAudioUnitErr_InvalidParameter;
            char text[1024]{};
            if (entry_.value_to_text(index, request.inValue ? *request.inValue : entry_.get_value(life_->instance, index), text, sizeof(text)))
                return kAudioUnitErr_InvalidParameterValue;
            request.outString = string(text); return request.outString ? OSStatus(noErr) : OSStatus(memFullErr);
        }
        case kAudioUnitProperty_ParameterValueFromString: {
            auto &request = *static_cast<AudioUnitParameterValueFromString *>(data);
            const auto index = entry_.parameter_index(request.inParamID);
            if (index < 0 || !request.inString || CFGetTypeID(request.inString) != CFStringGetTypeID()) return kAudioUnitErr_InvalidParameter;
            char text[4096]{}; double value = 0;
            for (CFIndex i = 0; i < CFStringGetLength(request.inString); ++i)
                if (CFStringGetCharacterAtIndex(request.inString, i) == 0) return kAudioUnitErr_InvalidParameterValue;
            if (!CFStringGetCString(request.inString, text, sizeof(text), kCFStringEncodingUTF8) ||
                entry_.text_to_value(index, text, &value) || !std::isfinite(value)) return kAudioUnitErr_InvalidParameterValue;
            request.outValue = value; return noErr;
        }
        case kAudioUnitProperty_MIDIOutputCallback: *static_cast<AUMIDIOutputCallbackStruct *>(data) = midiCallback_; return noErr;
        // Expressive and MIDI 2.0 products decode MPE (MIDI 1) themselves.
        case kAudioUnitProperty_SupportsMPE: *static_cast<UInt32 *>(data) = 1; return noErr;
        case kAudioUnitProperty_MIDIOutputEventListCallback:
            *static_cast<void **>(data) = (__bridge void *)eventListCallback_; return noErr;
        case kAudioUnitProperty_HostMIDIProtocol: *static_cast<SInt32 *>(data) = hostProtocol_; return noErr;
        // MIDI 2.0 products ask for MIDI 2.0 event lists; others keep MIDI 1.
        case kAudioUnitProperty_AudioUnitMIDIProtocol: *static_cast<SInt32 *>(data) = kMIDIProtocol_2_0; return noErr;
        case kAudioUnitProperty_MIDIOutputCallbackInfo: {
            const void *name = CFSTR("RAVET MIDI Output");
            *static_cast<CFArrayRef *>(data) = CFArrayCreate(nullptr, &name, 1, &kCFTypeArrayCallBacks); return noErr;
        }
        case kAudioUnitProperty_ClassInfoFromDocument: return SaveState(static_cast<CFPropertyListRef *>(data));
        default: return kAudioUnitErr_InvalidProperty;
        }
    }
    OSStatus SetProperty(AudioUnitPropertyID id, AudioUnitScope scope, AudioUnitElement element, const void *data, UInt32 size) override {
        if (!customProperty(id)) return Base::SetProperty(id, scope, element, data, size);
        UInt32 expected; bool writable;
        const auto status = GetPropertyInfo(id, scope, element, expected, writable);
        if (status) return status;
        if (!writable) return kAudioUnitErr_PropertyNotWritable;
        if (!data || size != expected) return kAudioUnitErr_InvalidPropertyValue;
        if (id == kAudioUnitProperty_ClassInfoFromDocument) return RestoreState(*static_cast<const CFPropertyListRef *>(data));
        if (id == kAudioUnitProperty_HostMIDIProtocol) {
            // Recorded only: the product's note model, not the host's
            // protocol, decides what the unit asks for (AudioUnitMIDIProtocol).
            if (this->IsInitialized()) return kAudioUnitErr_CannotDoInCurrentContext;
            hostProtocol_ = *static_cast<const SInt32 *>(data); return noErr;
        }
        if (id == kAudioUnitProperty_MIDIOutputEventListCallback) {
            // The output protocol is chosen when the unit initializes.
            if (this->IsInitialized()) return kAudioUnitErr_CannotDoInCurrentContext;
            eventListCallback_ = [*static_cast<const AUMIDIEventListBlock *>(data) copy]; return noErr;
        }
        if (id == kAudioUnitProperty_MIDIOutputCallback) {
            if (this->IsInitialized()) return kAudioUnitErr_CannotDoInCurrentContext;
            midiCallback_ = *static_cast<const AUMIDIOutputCallbackStruct *>(data); return noErr;
        }
        const auto value = *static_cast<const UInt32 *>(data);
        if (value > 1) return kAudioUnitErr_InvalidPropertyValue;
        int32_t result = 1;
        mainCall([&] { result = entry_.set_value(life_->instance, product_.bypass_index, value); });
        if (!result) this->PropertyChanged(id, scope, element);
        return result ? OSStatus(kAudioUnitErr_InvalidPropertyValue) : OSStatus(noErr);
    }
private:
    const RavetPluginEntryV1 &entry_;
    const RavetPluginProductV1 &product_;
    std::vector<AUChannelInfo> channels_, advertised_;
    std::vector<AUPreset> factoryPresets_;
    // bus 0 is the main bus (channels negotiated through channels_); an
    // auxiliary element has bus 1 + auxiliary index and fixed channels.
    struct Element { uint32_t bus, channels; };
    std::vector<Element> inputElements_, outputElements_;
    // A planar float buffer list over owned samples or a shared silent buffer.
    struct Buffers {
        std::vector<float> samples;
        std::vector<uint64_t> words;
        AudioBufferList *list() { return reinterpret_cast<AudioBufferList *>(words.data()); }
        void build(uint32_t channels, uint32_t frames, float *shared) {
            words.assign((offsetof(AudioBufferList, mBuffers) + channels * sizeof(AudioBuffer) + 7) / 8, 0);
            if (!shared) samples.assign(size_t(channels) * frames, 0.f);
            auto *l = list(); l->mNumberBuffers = channels;
            for (uint32_t c = 0; c < channels; ++c)
                l->mBuffers[c] = {1, UInt32(frames * sizeof(float)), shared ? shared : samples.data() + size_t(c) * frames};
        }
    };
    std::vector<float> silence_;
    std::vector<Buffers> silentInputs_, outputScratch_;
    std::vector<AudioBufferList *> outputLists_;
    OSStatus cycleStatus_ = noErr;
    UInt32 cycleFrames_ = 0;
    bool cycleSilent_ = false;
    std::vector<RavetPluginParameterV1> parameters_;
    std::shared_ptr<Life> life_;
    NSTimer *__strong timer_ = nil;
    ravet::au::NativeAuAudioBusMap map_;
    ravet::au::NativeAuMidiOutput<> midi_;
    ravet::native::SysExInput sysexIn_;
    ravet::native::SysExOutput<> sysexOut_;
    std::array<ravet::native::SysExOutput<>::Message, 256> sysexMessages_{};
    uint32_t sysexReady_ = 0;
    alignas(MIDIPacketList) std::array<uint8_t, 65536 + 1024> sysexPackets_{};
    AUMIDIOutputCallbackStruct midiCallback_{};
    AUMIDIEventListBlock eventListCallback_ = nil;
    SInt32 hostProtocol_ = kMIDIProtocol_1_0;
    bool umpOutput_ = false;
    // Staging for one MIDI event list: 1024 four-word UMP with packet headers.
    std::array<uint8_t, 32768> umpBuffer_{};
    std::array<RavetNativeEventV1, eventCapacity> events_{}, outputEvents_{}, scheduled_{};
    uint32_t pending_ = 0;
    bool prepared_ = false;
    double sampleRate_ = 44100;
    std::atomic<double> latency_{0}, tail_{0};
    std::atomic<bool> timingChanged_{false};
    const Element *elementInfo(AudioUnitScope scope, AudioUnitElement element) const {
        const auto &elements = scope == kAudioUnitScope_Input ? inputElements_ : outputElements_;
        if ((scope != kAudioUnitScope_Input && scope != kAudioUnitScope_Output) || element >= elements.size()) return nullptr;
        return &elements[element];
    }
    static bool usable(const AudioBufferList &list, uint32_t channels, uint32_t frames) noexcept {
        if (list.mNumberBuffers != channels) return false;
        for (UInt32 c = 0; c < channels; ++c) {
            const auto &b = list.mBuffers[c];
            if (b.mNumberChannels != 1 || (frames && (!b.mData || b.mDataByteSize < frames * sizeof(float) ||
                uintptr_t(b.mData) % alignof(float)))) return false;
        }
        return true;
    }
    static bool indexed(const RavetPluginParameterV1 &p) {
        return p.steps && p.maximum - p.minimum == p.steps && std::trunc(p.minimum) == p.minimum;
    }
    static AudioStreamBasicDescription defaultFormat(uint32_t channels) {
        AudioStreamBasicDescription format{};
        format.mSampleRate = 44100; format.mFormatID = kAudioFormatLinearPCM;
        format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
        format.mChannelsPerFrame = channels; format.mBytesPerPacket = format.mBytesPerFrame = 4;
        format.mFramesPerPacket = 1; format.mBitsPerChannel = 32; return format;
    }
    OSStatus parameterValue(uint32_t id, uint32_t scope, uint32_t element, double value, double &physical) const noexcept {
        const auto index = entry_.parameter_index(id);
        if (scope != kAudioUnitScope_Global || element) return kAudioUnitErr_InvalidScope;
        if (index < 0 || uint32_t(index) >= parameters_.size()) return kAudioUnitErr_InvalidParameter;
        if ((parameters_[index].flags & RAVET_PLUGIN_PARAMETER_READ_ONLY) || !std::isfinite(value)) return kAudioUnitErr_InvalidParameterValue;
        double normalized = 0;
        if (entry_.normalize(index, value, &normalized) || entry_.denormalize(index, normalized, &physical)) return kAudioUnitErr_InvalidParameterValue;
        return noErr;
    }
    static RavetNativeEventV1 parameterEvent(uint32_t id, uint32_t offset, double value) noexcept {
        RavetNativeEventV1 event{}; event.kind = RAVET_NATIVE_PARAMETER_VALUE;
        event.parameter_id = id; event.offset = offset;
        // RavetPlugin.h accepts physical doubles and canonicalizes them before
        // forwarding the narrower native processor scalar contract.
        event.value = value; return event;
    }
    bool readTiming() noexcept {
        RavetNativeProcessorTimingV1 timing{};
        if (!entry_.timing(life_->instance, &timing)) {
            const double latency = timing.latency_samples / sampleRate_;
            const double tail = timing.tail_kind == 2 ? std::numeric_limits<double>::infinity() :
                timing.tail_kind == 1 ? timing.tail_samples / sampleRate_ : 0;
            const bool changed = latency_.load(std::memory_order_relaxed) != latency || tail_.load(std::memory_order_relaxed) != tail;
            latency_.store(latency, std::memory_order_relaxed);
            tail_.store(tail, std::memory_order_relaxed);
            return changed;
        }
        return false;
    }
    void poll() {
        if (life_->editorOpen) entry_.editor_idle(life_->instance);
        life_->edits();
        life_->processorChanges();
        if (timingChanged_.exchange(false, std::memory_order_acquire)) {
            this->PropertyChanged(kAudioUnitProperty_Latency, kAudioUnitScope_Global, 0);
            this->PropertyChanged(kAudioUnitProperty_TailTime, kAudioUnitScope_Global, 0);
        }
    }
    static void silence(AudioBufferList &buffers, uint32_t frames) noexcept {
        for (UInt32 i = 0; i < buffers.mNumberBuffers; ++i) {
            auto &b = buffers.mBuffers[i];
            if (b.mData && b.mNumberChannels == 1 && uintptr_t(b.mData) % alignof(float) == 0)
                std::fill_n(static_cast<float *>(b.mData), std::min(frames, b.mDataByteSize / UInt32(sizeof(float))), 0.f);
        }
    }
    static bool customProperty(AudioUnitPropertyID id) {
        return id == lifetimeProperty || id == kAudioUnitProperty_CocoaUI || id == kAudioUnitProperty_BypassEffect ||
            id == kAudioUnitProperty_ParameterStringFromValue || id == kAudioUnitProperty_ParameterValueFromString ||
            id == kAudioUnitProperty_MIDIOutputCallback || id == kAudioUnitProperty_MIDIOutputCallbackInfo ||
            id == kAudioUnitProperty_ClassInfoFromDocument || id == kAudioUnitProperty_SupportsMPE ||
            id == kAudioUnitProperty_AudioUnitMIDIProtocol || id == kAudioUnitProperty_MIDIOutputEventListCallback ||
            id == kAudioUnitProperty_HostMIDIProtocol;
    }
    // Generated UMP as MIDI 2.0 event lists, one list per sample offset, at the
    // render's sample time plus the offset. Records must be complete UMP in
    // order; a list that would overflow the staging buffer fails the render.
    // A missing callback drops the output, like a missing MIDI callback.
    bool deliverUmp(const AudioTimeStamp &time, uint32_t count, uint32_t frames) {
        static constexpr uint32_t sizes[16] = {1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4};
        // SysEx7 packets go out as they are, for products that declare SysEx.
        if (!sysex()) count = uint32_t(std::remove_if(outputEvents_.begin(), outputEvents_.begin() + count,
            [](const RavetNativeEventV1 &e) { return ravet::native::SysExOutput<>::isSysEx(e); }) - outputEvents_.begin());
        for (uint32_t i = 0; i < count; ++i) {
            const auto &e = outputEvents_[i];
            if (e.kind != RAVET_NATIVE_UMP || e.detail != sizes[e.words[0] >> 28] || e.offset > frames ||
                (i && e.offset < outputEvents_[i - 1].offset)) return false;
        }
        for (uint32_t first = 0; first < count;) {
            const uint32_t offset = outputEvents_[first].offset;
            auto *list = reinterpret_cast<struct MIDIEventList *>(umpBuffer_.data());
            auto *packet = MIDIEventListInit(list, kMIDIProtocol_2_0);
            uint32_t next = first;
            for (; next < count && outputEvents_[next].offset == offset; ++next) {
                const auto &e = outputEvents_[next];
                packet = MIDIEventListAdd(list, umpBuffer_.size(), packet, offset, e.detail, e.words);
                if (!packet) return false;
            }
            if (eventListCallback_) eventListCallback_(AUEventSampleTime(time.mSampleTime) + offset, 0, list);
            first = next;
        }
        return true;
    }
    // Moves the product's SysEx7 records out of outputEvents_ (keeping the
    // order of the rest) and reassembles them; returns the remaining count.
    uint32_t takeSysEx(uint32_t count) {
        sysexOut_.begin();
        sysexReady_ = 0;
        uint32_t kept = 0;
        for (uint32_t i = 0; i < count; ++i) {
            const auto &e = outputEvents_[i];
            if (!ravet::native::SysExOutput<>::isSysEx(e)) { outputEvents_[kept++] = e; continue; }
            if (sysex() && sysexOut_.push(e) == ravet::native::SysExOutput<>::kReady && sysexReady_ < sysexMessages_.size())
                sysexMessages_[sysexReady_++] = sysexOut_.last();
        }
        return kept;
    }
    // Each reassembled message as its own MIDI packet list, after the block's
    // short messages, time-stamped with its sample offset like them.
    void deliverSysEx(const AudioTimeStamp &time) {
        if (!midiCallback_.midiOutputCallback) return;
        for (uint32_t i = 0; i < sysexReady_; ++i) {
            const auto &message = sysexMessages_[i];
            auto *list = reinterpret_cast<MIDIPacketList *>(sysexPackets_.data());
            auto *packet = MIDIPacketListInit(list);
            packet = MIDIPacketListAdd(list, sysexPackets_.size(), packet, MIDITimeStamp(message.offset), message.size, message.data);
            if (packet) midiCallback_.midiOutputCallback(midiCallback_.userData, &time, 0, list);
        }
    }
    // Tell listeners every parameter (and the bypass property) may have changed.
    void stateReplaced() {
        AudioUnitParameter parameter{this->GetComponentInstance(), kAUParameterListener_AnyParameter, kAudioUnitScope_Global, 0};
        AUParameterListenerNotify(nullptr, nullptr, &parameter);
        this->PropertyChanged(kAudioUnitProperty_BypassEffect, kAudioUnitScope_Global, 0);
    }
    bool sysex() const { return ravet_plugin_sysex(&entry_) != 0; }
    // The note model, from tables that carry it (0.2.0); MIDI 1 otherwise.
    uint32_t noteModel() const {
        return RAVET_PLUGIN_ENTRY_HAS(&entry_, notes) && entry_.notes ? entry_.notes->model : RAVET_PLUGIN_NOTE_MODEL_MIDI1;
    }
};
} // namespace ravet::auv2

extern "C" __attribute__((visibility("default"))) void *RavetAUFactory(const AudioComponentDescription *description) {
    try {
        using namespace ravet::auv2;
        const auto &product = *checked(ravet_plugin_v1()).product;
        if (!description || description->componentType != product.au_type || description->componentSubType != product.au_subtype ||
            description->componentManufacturer != product.au_manufacturer) return nullptr;
        if (product.au_type == kAudioUnitType_MusicDevice)
            return ausdk::AUMusicDeviceFactory<PluginAU<InstrumentBase>>::Factory(description);
        if (product.au_type == kAudioUnitType_MusicEffect || product.note_input)
            return ausdk::AUMIDIEffectFactory<PluginAU<MidiBase>>::Factory(description);
        if (product.au_type == kAudioUnitType_Effect)
            return ausdk::AUBaseFactory<PluginAU<EffectBase>>::Factory(description);
        return nullptr;
    } catch (...) { return nullptr; }
}
