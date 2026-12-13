// Generic AUv3 adapter (decision 0308): an AUAudioUnit subclass over the
// ravet_plugin_v1 table, plus the extension's principal class. Built as a
// dylib inside the app extension, next to the product dylib, so the same
// binary can also be loaded by in-process contracts. No Apple SDK sources.
#include "../auv2/Table.hpp"
#include "RavetAuAudio.hpp"
#include "RavetAuTransport.hpp"
#include "RavetNativeMidiOutput.hpp"
#include "RavetNativeSysEx.hpp"
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AUAudioUnitImplementation.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreAudioKit/CoreAudioKit.h>
#import <CoreMIDI/CoreMIDI.h>
#import <Cocoa/Cocoa.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <exception>
#include <limits>
#include <memory>
#include <stdexcept>
#include <vector>

#ifndef RAVET_AUV3_UNIT_CLASS
#define RAVET_AUV3_UNIT_CLASS RavetAUv3Unit
#define RAVET_AUV3_VIEW_CLASS RavetAUv3ViewController
#define RAVET_AUV3_FACTORY_CLASS RavetAUv3Factory
#endif

namespace ravet::auv3 {
// Set while the adapter itself publishes cache values to the tree, so the
// observer does not send them back to the cache as host changes.
thread_local const void *publishing = nullptr;
constexpr uint32_t eventCapacity = 1024;
constexpr uint32_t maximumStateBytes = 257 * 1024 * 1024; // as AUv2: the largest envelope fits
constexpr uint32_t umpSizes[16] = {1, 1, 1, 2, 2, 4, 1, 1, 2, 2, 2, 3, 3, 4, 4, 4};

// Table calls marked MAIN go to the AppKit thread. AUAudioUnit control calls
// arrive on the extension's XPC queues; the extension's main run loop serves them.
template <class F> void mainCall(F function) {
    if (pthread_main_np()) { function(); return; }
    __block std::exception_ptr failure;
    dispatch_sync(dispatch_get_main_queue(), ^{
        try { function(); } catch (...) { failure = std::current_exception(); }
    });
    if (failure) std::rethrow_exception(failure);
}
inline NSError *error(OSStatus code, NSString *message) {
    return [NSError errorWithDomain:NSOSStatusErrorDomain code:code userInfo:@{NSLocalizedDescriptionKey: message}];
}
inline NSString *text(const char *s) { return s ? [NSString stringWithUTF8String:s] ?: @"" : @""; }
inline AVAudioFormat *busFormat(double rate, uint32_t channels) {
    if (channels <= 2) return [[AVAudioFormat alloc] initStandardFormatWithSampleRate:rate channels:channels];
    AVAudioChannelLayout *layout = [[AVAudioChannelLayout alloc] initWithLayoutTag:kAudioChannelLayoutTag_DiscreteInOrder | channels];
    return [[AVAudioFormat alloc] initStandardFormatWithSampleRate:rate channelLayout:layout];
}

// A planar float buffer list over owned samples or a shared silent buffer.
struct Buffers {
    std::vector<float> samples;
    std::vector<uint64_t> words;
    uint32_t channels = 0, frames = 0;
    float *shared = nullptr;
    AudioBufferList *list() { return reinterpret_cast<AudioBufferList *>(words.data()); }
    void build(uint32_t c, uint32_t f, float *s) {
        channels = c; frames = f; shared = s;
        words.assign((offsetof(AudioBufferList, mBuffers) + c * sizeof(AudioBuffer) + 7) / 8, 0);
        if (!s) samples.assign(size_t(c) * f, 0.f);
        restore();
    }
    // Hosts' pull blocks may redirect mData; point the list back at our storage.
    void restore(uint32_t used = 0) {
        auto *l = list(); l->mNumberBuffers = channels;
        for (uint32_t c = 0; c < channels; ++c)
            l->mBuffers[c] = {1, UInt32((used ? used : frames) * sizeof(float)), shared ? shared : samples.data() + size_t(c) * frames};
    }
};
struct Element { uint32_t bus, channels; }; // bus 0: main; 1 + i: auxiliary i
struct Ramp { uint32_t remaining = 0, done = 0, start = 0; double from = 0, to = 0; };

// Everything the render block touches, prepared in allocateRenderResources.
struct Render {
    const RavetPluginEntryV1 *entry = nullptr;
    const RavetPluginProductV1 *product = nullptr;
    void *instance = nullptr;
    std::vector<RavetPluginParameterV1> parameters;
    std::vector<Element> inputs, outputs;
    ravet::au::NativeAuAudioBusMap map;
    uint32_t maximumFrames = 0;
    double sampleRate = 44100;
    std::vector<float> silence;
    std::vector<Buffers> pulled, silent, outputScratch, ownOutputs;
    std::vector<AudioBufferList *> outputLists;
    std::array<RavetNativeEventV1, eventCapacity> events{}, sorted{}, generated{};
    std::vector<Ramp> ramps;
    std::vector<double> latest; // value per parameter as of the current event
    std::vector<uint64_t> touched; // block in which latest was last set by an event
    uint64_t block = 0;
    ravet::native::SysExInput sysexIn;
    ravet::native::SysExOutput<> sysexOut;
    std::array<ravet::native::SysExOutput<>::Message, 256> sysexMessages{};
    alignas(MIDIEventList) std::array<uint8_t, 32768> umpBuffer{};
    AUMIDIOutputEventBlock midiOut = nil;
    AUMIDIEventListBlock listOut = nil;
    AUHostMusicalContextBlock musical = nil;
    AUHostTransportStateBlock transport = nil;
    bool umpOutput = false, sysex = false, prepared = false;
    std::atomic<bool> bypass{false}, timingChanged{false};
    std::atomic<double> latency{0}, tail{0};
    // Multiple output buses are pulled separately: the first pull of a cycle
    // renders every bus into scratch; later pulls with the same time copy.
    double cycleTime = -1; uint32_t cycleFrames = 0; OSStatus cycleStatus = noErr; bool cycleSilent = false;

    bool readTiming() noexcept {
        RavetNativeProcessorTimingV1 timing{};
        if (entry->timing(instance, &timing)) return false;
        const double l = timing.latency_samples / sampleRate;
        const double t = timing.tail_kind == 2 ? std::numeric_limits<double>::infinity() :
            timing.tail_kind == 1 ? timing.tail_samples / sampleRate : 0;
        const bool changed = latency.load(std::memory_order_relaxed) != l || tail.load(std::memory_order_relaxed) != t;
        latency.store(l, std::memory_order_relaxed); tail.store(t, std::memory_order_relaxed);
        return changed;
    }
    static void silenceList(AudioBufferList *list, uint32_t frames) noexcept {
        if (!list) return;
        for (UInt32 i = 0; i < list->mNumberBuffers; ++i) {
            auto &b = list->mBuffers[i];
            if (b.mData && uintptr_t(b.mData) % alignof(float) == 0)
                std::fill_n(static_cast<float *>(b.mData), std::min<size_t>(frames, b.mDataByteSize / sizeof(float)), 0.f);
        }
    }
    static bool usable(const AudioBufferList *list, uint32_t channels, uint32_t frames) noexcept {
        if (!list || list->mNumberBuffers != channels) return false;
        for (UInt32 c = 0; c < channels; ++c) {
            const auto &b = list->mBuffers[c];
            if (b.mNumberChannels != 1 || (frames && (!b.mData || b.mDataByteSize < frames * sizeof(float) ||
                uintptr_t(b.mData) % alignof(float)))) return false;
        }
        return true;
    }
    // Stable bottom-up merge sort of events[0, n) by offset, without allocation.
    RavetNativeEventV1 *sortEvents(uint32_t n) noexcept {
        RavetNativeEventV1 *a = events.data(), *b = sorted.data();
        for (uint32_t width = 1; width < n; width *= 2) {
            for (uint32_t lo = 0; lo < n; lo += 2 * width) {
                const uint32_t mid = std::min(lo + width, n), hi = std::min(lo + 2 * width, n);
                uint32_t i = lo, j = mid, k = lo;
                while (i < mid && j < hi) b[k++] = a[j].offset < a[i].offset ? a[j++] : a[i++];
                while (i < mid) b[k++] = a[i++];
                while (j < hi) b[k++] = a[j++];
            }
            std::swap(a, b);
        }
        return a;
    }
    // Host transport through the musical-context and transport-state blocks,
    // validated like the AUv2 adapter (including decision 0294's residue rule).
    bool hostTransport(RavetNativeTransportV1 &t) const noexcept {
        using ravet::native::scalar::finite;
        t = {};
        if (musical) {
            double tempo, numerator, beat, bar;
            ravet::au::transport_detail::invalidate(tempo); ravet::au::transport_detail::invalidate(numerator);
            ravet::au::transport_detail::invalidate(beat); ravet::au::transport_detail::invalidate(bar);
            NSInteger denominator = 0;
            if (musical(&tempo, &numerator, &denominator, &beat, nullptr, &bar)) {
                if (!finite(tempo) || tempo <= 0 || !finite(beat)) return false;
                t.present |= RAVET_TRANSPORT_TEMPO | RAVET_TRANSPORT_BEATS;
                t.tempo = tempo; t.beat_position = beat;
                // A host that leaves the signature unset supplies none.
                if (!std::isnan(numerator) || denominator) {
                    if (!finite(numerator) || numerator < 1 || numerator > 65535 || std::trunc(numerator) != numerator ||
                        denominator < 1 || denominator > 65535) return false;
                    t.present |= RAVET_TRANSPORT_DETAILS | RAVET_TRANSPORT_SIGNATURE;
                    t.signature_numerator = uint32_t(numerator); t.signature_denominator = uint32_t(denominator);
                }
                if (!std::isnan(bar)) {
                    if (!finite(bar)) return false;
                    t.present |= RAVET_TRANSPORT_BAR; t.bar_start = bar;
                }
            }
        }
        if (transport) {
            AUHostTransportStateFlags flags = 0;
            double samples, start, end;
            ravet::au::transport_detail::invalidate(samples);
            ravet::au::transport_detail::invalidate(start); ravet::au::transport_detail::invalidate(end);
            if (transport(&flags, &samples, &start, &end)) {
                if (!finite(samples) || !ravet::au::transport_detail::wholeSample(samples) ||
                    samples < -0x1p63 || samples >= 0x1p63) return false;
                t.present |= RAVET_TRANSPORT_PLAYING | RAVET_TRANSPORT_SAMPLES | RAVET_TRANSPORT_DETAILS;
                t.sample_position = int64_t(samples);
                if (flags & AUHostTransportStateMoving) t.flags |= RAVET_TRANSPORT_FLAG_PLAYING;
                if (flags & AUHostTransportStateChanged) t.flags |= RAVET_TRANSPORT_FLAG_DISCONTINUITY;
                if (flags & AUHostTransportStateRecording) t.flags |= RAVET_TRANSPORT_FLAG_RECORDING;
                if (flags & AUHostTransportStateCycling) {
                    t.flags |= RAVET_TRANSPORT_FLAG_LOOP_ACTIVE;
                    if (t.present & RAVET_TRANSPORT_BEATS) {
                        if (!finite(start) || !finite(end) || start >= end) return false;
                        t.present |= RAVET_TRANSPORT_BEAT_LOOP; t.beat_loop_start = start; t.beat_loop_end = end;
                    }
                }
            }
        }
        return true;
    }
    int32_t parameterIndex(AUParameterAddress address) const noexcept {
        if (address > UINT32_MAX) return -1;
        const auto index = entry->parameter_index(uint32_t(address));
        return index >= 0 && uint32_t(index) < parameters.size() ? index : -1;
    }
    // Host render events, flattened into events[] in arrival order. Returns the
    // count, or -1 when the list cannot be carried whole.
    int32_t collect(const AudioTimeStamp *time, uint32_t frames, const AURenderEvent *list) noexcept {
        uint32_t n = 0;
        ++block;
        auto offsetOf = [&](AUEventSampleTime when) -> uint32_t {
            // AUEventSampleTimeImmediate (+ offset) schedules within this cycle.
            double relative = when >= AUEventSampleTimeImmediate && when < AUEventSampleTimeImmediate + 0x10000 ?
                double(when - AUEventSampleTimeImmediate) : double(when) - time->mSampleTime;
            if (!(relative > 0)) return 0;
            const double last = frames ? frames - 1 : 0;
            return uint32_t(std::min(std::floor(relative), last));
        };
        for (auto *e = list; e; e = e->head.next) {
            const uint32_t offset = offsetOf(e->head.eventSampleTime);
            switch (e->head.eventType) {
            case AURenderEventParameter:
            case AURenderEventParameterRamp: {
                const auto index = parameterIndex(e->parameter.parameterAddress);
                if (index < 0 || (parameters[index].flags & RAVET_PLUGIN_PARAMETER_READ_ONLY) || !std::isfinite(e->parameter.value)) break;
                auto &ramp = ramps[index];
                const double target = std::clamp(double(e->parameter.value), parameters[index].minimum, parameters[index].maximum);
                const uint32_t duration = e->head.eventType == AURenderEventParameterRamp ? e->parameter.rampDurationSampleFrames : 0;
                if (duration > 1) {
                    // Persistent ramp from the value current at this point: an
                    // active ramp's, this block's last event's, or the cache's.
                    const double from = ramp.remaining || touched[index] == block ? latest[index] :
                        entry->get_value(instance, uint32_t(index));
                    ramp = {duration, 0, offset, from, target};
                    break;
                }
                ramp = {};
                if (n == eventCapacity) return -1;
                RavetNativeEventV1 &event = events[n++] = {};
                event.kind = RAVET_NATIVE_PARAMETER_VALUE; event.offset = offset;
                event.parameter_id = parameters[index].id; event.value = target;
                latest[index] = target; touched[index] = block;
                break;
            }
            case AURenderEventMIDI:
            case AURenderEventMIDISysEx: {
                if (!product->note_input || e->MIDI.cable) break;
                const uint8_t *bytes = e->MIDI.data;
                const uint32_t length = e->MIDI.length;
                if (!length) break;
                if (bytes[0] == 0xf0 || e->head.eventType == AURenderEventMIDISysEx) {
                    if (!sysex) break;
                    const uint32_t made = sysexIn.message(bytes, length, offset, events.data() + n, eventCapacity - n);
                    if (!made) return -1;
                    n += made; break;
                }
                const uint8_t status = bytes[0];
                const uint32_t size = status < 0x80 ? 0 : status < 0xf0 ? ((status & 0xe0) == 0xc0 ? 2 : 3) :
                    (status == 0xf1 || status == 0xf3 ? 2 : status == 0xf2 ? 3 :
                     status == 0xf6 || status >= 0xf8 ? (status == 0xf9 || status == 0xfd ? 0 : 1) : 0);
                if (!size || length < size) break;
                bool valid = true;
                for (uint32_t i = 1; i < size; ++i) valid &= bytes[i] < 0x80;
                if (!valid) break;
                if (n == eventCapacity) return -1;
                RavetNativeEventV1 &event = events[n++] = {};
                event.kind = RAVET_NATIVE_MIDI; event.offset = offset; event.detail = size;
                for (uint32_t i = 0; i < size; ++i) event.words[0] |= uint32_t(bytes[i]) << (8 * i);
                break;
            }
            case AURenderEventMIDIEventList: {
                const auto &m = e->MIDIEventsList;
                if (!product->note_input || m.cable) break;
                const MIDIEventPacket *packet = &m.eventList.packet[0];
                for (UInt32 p = 0; p < m.eventList.numPackets && p < 4096; ++p) {
                    if (packet->wordCount > 64) return -1;
                    for (UInt32 w = 0; w < packet->wordCount;) {
                        const uint32_t type = packet->words[w] >> 28, size = umpSizes[type];
                        if (w + size > packet->wordCount) return -1;
                        if (type != 3 || sysex) {
                            if (n == eventCapacity) return -1;
                            RavetNativeEventV1 &event = events[n++] = {};
                            event.kind = RAVET_NATIVE_UMP; event.offset = offset; event.detail = size;
                            for (uint32_t k = 0; k < size; ++k) event.words[k] = packet->words[w + k];
                        }
                        w += size;
                    }
                    packet = MIDIEventPacketNext(packet);
                }
                break;
            }
            default: break;
            }
        }
        return int32_t(n);
    }
    // Active ramps as parameter events. Every sample while the block has room;
    // otherwise at a stride that fits, always including each ramp's last sample
    // in this block, so the value at block end is exact.
    int32_t expandRamps(uint32_t n, uint32_t frames) noexcept {
        if (!frames) return int32_t(n);
        uint64_t needed = 0; uint32_t active = 0;
        for (const auto &r : ramps) if (r.remaining) {
            ++active; needed += std::min<uint64_t>(r.remaining - r.done, frames - std::min(r.start, frames));
        }
        if (!active) return int32_t(n);
        if (n + 2 * uint64_t(active) > eventCapacity) return -1;
        const uint64_t room = eventCapacity - n - active;
        const uint64_t stride = needed <= room ? 1 : (needed + room - 1) / room;
        for (size_t i = 0; i < ramps.size(); ++i) {
            auto &r = ramps[i];
            if (!r.remaining) continue;
            const uint32_t first = std::min(r.start, frames);
            const uint32_t count = uint32_t(std::min<uint64_t>(r.remaining - r.done, frames - first));
            for (uint32_t k = 0; k < count; ++k) {
                const uint32_t step = r.done + k + 1;
                if (k + 1 != count && step % stride) continue;
                if (n == eventCapacity) return -1;
                RavetNativeEventV1 &event = events[n++] = {};
                event.kind = RAVET_NATIVE_PARAMETER_VALUE; event.offset = first + k;
                event.parameter_id = parameters[i].id;
                event.value = step == r.remaining ? r.to : r.from + (r.to - r.from) * double(step) / r.remaining;
            }
            r.done += count; r.start = 0;
            latest[i] = r.done >= r.remaining ? r.to : r.from + (r.to - r.from) * double(r.done) / r.remaining;
            if (r.done >= r.remaining) r = {};
        }
        return int32_t(n);
    }
    // Generated events to the host. MIDI 2.0 UMP as one event list per sample
    // offset; otherwise MIDI 1 bytes, then reassembled SysEx, per offset. A
    // host that set only an event-list block gets MIDI 1.0 UMP instead.
    void deliver(const AudioTimeStamp *time, uint32_t count, uint32_t frames) noexcept {
        const auto base = AUEventSampleTime(time->mSampleTime);
        if (umpOutput || (!midiOut && listOut)) {
            for (uint32_t i = 0; !umpOutput && i < count; ++i) {
                // MIDI 1 short messages as MIDI 1.0 channel voice / system UMP.
                auto &e = generated[i];
                ravet::native::NativeMidiMessage m;
                if (e.kind != RAVET_NATIVE_MIDI || !ravet::native::nativeMidiOutput(e, frames ? frames : 1, m)) continue;
                const uint32_t type = m.bytes[0] >= 0xf0 ? 1u : 2u;
                e.kind = RAVET_NATIVE_UMP; e.detail = 1;
                e.words[0] = type << 28 | uint32_t(m.bytes[0]) << 16 | (m.size > 1 ? uint32_t(m.bytes[1]) << 8 : 0) |
                             (m.size > 2 ? m.bytes[2] : 0);
            }
            if (!sysex) count = uint32_t(std::remove_if(generated.begin(), generated.begin() + count,
                [](const RavetNativeEventV1 &e) { return ravet::native::SysExOutput<>::isSysEx(e); }) - generated.begin());
            for (uint32_t first = 0; first < count;) {
                const uint32_t offset = generated[first].offset;
                auto *list = reinterpret_cast<MIDIEventList *>(umpBuffer.data());
                auto *packet = MIDIEventListInit(list, umpOutput ? kMIDIProtocol_2_0 : kMIDIProtocol_1_0);
                uint32_t next = first;
                for (; next < count && generated[next].offset == offset; ++next) {
                    const auto &e = generated[next];
                    if (e.kind != RAVET_NATIVE_UMP || !e.detail || e.detail != umpSizes[e.words[0] >> 28]) continue;
                    if (packet) packet = MIDIEventListAdd(list, umpBuffer.size(), packet, offset, e.detail, e.words);
                }
                if (listOut && packet && list->numPackets) listOut(base + offset, 0, list);
                first = next;
            }
            return;
        }
        sysexOut.begin();
        uint32_t ready = 0;
        for (uint32_t i = 0; i < count; ++i) {
            const auto &e = generated[i];
            if (ravet::native::SysExOutput<>::isSysEx(e)) {
                if (sysex && sysexOut.push(e) == ravet::native::SysExOutput<>::kReady && ready < sysexMessages.size())
                    sysexMessages[ready++] = sysexOut.last();
                continue;
            }
            ravet::native::NativeMidiMessage message;
            if (midiOut && ravet::native::nativeMidiOutput(e, frames ? frames : 1, message))
                midiOut(base + message.offset, 0, message.size, message.bytes.data());
        }
        for (uint32_t i = 0; midiOut && i < ready; ++i)
            midiOut(base + sysexMessages[i].offset, 0, sysexMessages[i].size, sysexMessages[i].data);
    }
    // Dry signal for host bypass of products without a bypass parameter.
    void bypassCopy(const RavetNativeProcessorBusV1 &main, uint32_t frames) noexcept {
        auto outs = static_cast<float *const *>(main.outputs);
        auto ins = static_cast<const float *const *>(main.inputs);
        for (uint32_t c = 0; c < main.output_channels; ++c) {
            if (main.input_channels) std::copy_n(ins[std::min(c, main.input_channels - 1)], frames, outs[c]);
            else std::fill_n(outs[c], frames, 0.f);
        }
    }
    // One render of every bus. outputs: one list per output bus.
    OSStatus render(AudioUnitRenderActionFlags *flags, const AudioTimeStamp *time, uint32_t frames,
                    AudioBufferList *const *outputs, const AURenderEvent *list, AURenderPullInputBlock pull) noexcept {
        const auto outputCount = uint32_t(this->outputs.size());
        auto fault = [&](OSStatus code) {
            for (uint32_t k = 0; k < outputCount; ++k) silenceList(outputs[k], frames);
            if (flags) *flags |= kAudioUnitRenderAction_OutputIsSilence;
            return code;
        };
        if (!prepared || !time || frames > maximumFrames) return fault(kAudioUnitErr_TooManyFramesToProcess);
        std::array<const AudioBufferList *, RAVET_NATIVE_PROCESSOR_MAX_BUSES> ins{};
        const auto inputCount = uint32_t(inputs.size());
        for (uint32_t k = 0; k < inputCount; ++k) {
            auto &buffers = pulled[k];
            buffers.restore(frames);
            AudioUnitRenderActionFlags pullFlags = 0;
            const OSStatus status = pull ? pull(&pullFlags, time, frames, NSInteger(k), buffers.list()) : kAudioUnitErr_NoConnection;
            const bool ok = !status && usable(buffers.list(), inputs[k].channels, frames);
            if (!inputs[k].bus && !ok) return fault(status ? status : kAudioUnitErr_FormatNotSupported);
            // An unconnected or failing auxiliary input is silent.
            ins[k] = ok ? buffers.list() : silent[k].list();
        }
        ravet::au::NativeAuAudioBlock block;
        if (!map.map(inputCount ? ins.data() : nullptr, inputCount, outputs, outputCount, frames, block))
            return fault(kAudioUnitErr_FormatNotSupported);
        int32_t n = collect(time, frames, list);
        if (n >= 0) n = expandRamps(uint32_t(n), frames);
        if (n < 0) return fault(kAudioUnitErr_TooManyFramesToProcess);
        const RavetNativeEventV1 *ordered = sortEvents(uint32_t(n));
        RavetNativeTransportV1 transportState{};
        if (!hostTransport(transportState)) return fault(kAudioUnitErr_InvalidPropertyValue);
        RavetNativeProcessorResultV1 result{};
        const uint32_t capacity = product->note_output ? eventCapacity : 0;
        const auto code = entry->process(instance, block.buses(), map.busCount(), frames, ordered, uint32_t(n),
                                         &transportState, generated.data(), capacity, &result);
        if (code || result.status > 1 || result.event_count > capacity) return fault(kAudioUnitErr_CannotDoInCurrentContext);
        const bool latencyChanged = entry->latency_changed(instance) != 0;
        if (readTiming() || latencyChanged) timingChanged.store(true, std::memory_order_release);
        if (capacity) deliver(time, result.event_count, frames);
        if (bypass.load(std::memory_order_relaxed) && product->bypass_index < 0) bypassCopy(block.buses()[0], frames);
        if (flags) *flags &= ~kAudioUnitRenderAction_OutputIsSilence;
        if (result.status == 1) return fault(noErr);
        return noErr;
    }
};
} // namespace ravet::auv3

using namespace ravet::auv3;

@interface RAVET_AUV3_UNIT_CLASS : AUAudioUnit
- (BOOL)ravetOpenEditorInView:(NSView *)view;
- (NSSize)ravetResizeEditor:(NSSize)size;
- (void)ravetCloseEditor;
@end

@implementation RAVET_AUV3_UNIT_CLASS {
    const RavetPluginEntryV1 *_entry;
    const RavetPluginProductV1 *_product;
    void *_instance;
    std::unique_ptr<Render> _render;
    AUAudioUnitBusArray *_inputBusArray, *_outputBusArray;
    AUParameterTree *_tree;
    NSTimer *_timer;
    BOOL _editorOpen;
    BOOL _hostBypass;
    AUMIDIEventListBlock _listOutput;
}

- (instancetype)initWithComponentDescription:(AudioComponentDescription)description
                                     options:(AudioComponentInstantiationOptions)options error:(NSError **)outError {
    self = [super initWithComponentDescription:description options:options error:outError];
    if (!self) return nil;
    try {
        _entry = &ravet::auv2::checked(ravet_plugin_v1());
        _product = _entry->product;
        _render = std::make_unique<Render>();
        auto &r = *_render;
        r.entry = _entry; r.product = _product;
        r.sysex = ravet_plugin_sysex(_entry) != 0;
        r.parameters.resize(_product->parameter_count);
        for (uint32_t i = 0; i < _product->parameter_count; ++i) {
            auto &p = r.parameters[i];
            if (_entry->parameter(i, &p) || _entry->parameter_index(p.id) != int32_t(i) || !p.name || !p.unit || !p.key ||
                !std::isfinite(p.minimum) || !std::isfinite(p.maximum) || p.minimum >= p.maximum || !std::isfinite(p.default_value))
                throw std::runtime_error("invalid parameter metadata");
        }
        r.ramps.assign(_product->parameter_count, {});
        r.latest.assign(_product->parameter_count, 0);
        r.touched.assign(_product->parameter_count, 0);
        // Element order as in AUv2: the main bus (when it has that direction),
        // then each auxiliary bus with channels in that direction.
        if (_product->layouts[0].inputs) r.inputs.push_back({0, _product->layouts[0].inputs});
        r.outputs.push_back({0, _product->layouts[0].outputs});
        for (uint32_t i = 0; i < _product->auxiliary_count; ++i) {
            const auto &bus = _product->auxiliaries[i];
            if (bus.inputs) r.inputs.push_back({1 + i, bus.inputs});
            if (bus.outputs) r.outputs.push_back({1 + i, bus.outputs});
        }
        mainCall([&] {
            _instance = _entry->create();
            if (!_instance) throw std::runtime_error("RAVET instance creation failed");
        });
        r.instance = _instance;
    } catch (const std::exception &e) {
        if (outError) *outError = error(kAudioUnitErr_FailedInitialization, @(e.what()));
        return nil;
    }
    NSMutableArray *inputs = [NSMutableArray array], *outputs = [NSMutableArray array];
    for (int direction = 0; direction < 2; ++direction) {
        const auto &elements = direction ? _render->outputs : _render->inputs;
        for (const auto &element : elements) {
            AUAudioUnitBus *bus = [[AUAudioUnitBus alloc] initWithFormat:busFormat(44100, element.channels) error:outError];
            if (!bus) return nil;
            bus.maximumChannelCount = element.bus ? element.channels : 64;
            if (element.bus) bus.name = text(_product->auxiliaries[element.bus - 1].name);
            [direction ? outputs : inputs addObject:bus];
        }
    }
    _inputBusArray = [[AUAudioUnitBusArray alloc] initWithAudioUnit:self busType:AUAudioUnitBusTypeInput busses:inputs];
    _outputBusArray = [[AUAudioUnitBusArray alloc] initWithAudioUnit:self busType:AUAudioUnitBusTypeOutput busses:outputs];
    [self buildParameterTree];
    self.maximumFramesToRender = 1024;
    // The timer holds the unit weakly; dealloc invalidates it on MAIN.
    __weak RAVET_AUV3_UNIT_CLASS *weakSelf = self;
    NSTimer *timer = [NSTimer timerWithTimeInterval:1.0 / 30 repeats:YES block:^(NSTimer *) { [weakSelf poll]; }];
    _timer = timer;
    dispatch_block_t schedule = ^{ [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes]; };
    if (pthread_main_np()) schedule(); else dispatch_sync(dispatch_get_main_queue(), schedule);
    return self;
}

- (void)dealloc {
    NSTimer *timer = _timer;
    void *instance = _instance;
    const RavetPluginEntryV1 *entry = _entry;
    const bool prepared = _render && _render->prepared;
    const bool editor = _editorOpen;
    if (!instance) return;
    mainCall([&] {
        [timer invalidate];
        if (editor) entry->editor_close(instance);
        if (prepared) entry->deactivate(instance);
        entry->destroy(instance);
    });
}

- (void)buildParameterTree {
    NSMutableArray<AUParameter *> *nodes = [NSMutableArray array];
    const auto &r = *_render;
    for (uint32_t i = 0; i < r.parameters.size(); ++i) {
        const auto &p = r.parameters[i];
        AudioUnitParameterOptions flags = kAudioUnitParameterFlag_IsReadable | kAudioUnitParameterFlag_ValuesHaveStrings;
        if (!(p.flags & RAVET_PLUGIN_PARAMETER_READ_ONLY)) flags |= kAudioUnitParameterFlag_IsWritable;
        if (!(p.flags & RAVET_PLUGIN_PARAMETER_AUTOMATABLE)) flags |= kAudioUnitParameterFlag_NonRealTime;
        if (p.flags & RAVET_PLUGIN_PARAMETER_HIDDEN) flags |= kAudioUnitParameterFlag_ExpertMode;
        if (p.scale == 1) flags |= kAudioUnitParameterFlag_DisplayLogarithmic;
        const bool indexed = p.steps && p.maximum - p.minimum == p.steps && std::trunc(p.minimum) == p.minimum && p.steps <= 65535;
        AudioUnitParameterUnit unit = kAudioUnitParameterUnit_Generic;
        NSString *unitName = nil;
        NSMutableArray<NSString *> *strings = nil;
        if (p.flags & RAVET_PLUGIN_PARAMETER_BYPASS) unit = kAudioUnitParameterUnit_Boolean;
        else if (indexed) {
            unit = kAudioUnitParameterUnit_Indexed;
            strings = [NSMutableArray array];
            for (uint32_t s = 0; s <= p.steps; ++s) {
                char buffer[1024]{};
                _entry->value_to_text(i, p.minimum + s, buffer, sizeof(buffer));
                [strings addObject:text(buffer)];
            }
        } else if (!std::strcmp(p.unit, "dB")) unit = kAudioUnitParameterUnit_Decibels;
        else if (!std::strcmp(p.unit, "Hz")) unit = kAudioUnitParameterUnit_Hertz;
        else if (!std::strcmp(p.unit, "%")) unit = kAudioUnitParameterUnit_Percent;
        else if (!std::strcmp(p.unit, "ms")) unit = kAudioUnitParameterUnit_Milliseconds;
        else if (*p.unit) { unit = kAudioUnitParameterUnit_CustomUnit; unitName = text(p.unit); }
        AUParameter *parameter = [AUParameterTree createParameterWithIdentifier:text(p.key) name:text(p.name)
            address:p.id min:AUValue(p.minimum) max:AUValue(p.maximum) unit:unit unitName:unitName
            flags:flags valueStrings:strings dependentParameters:nil];
        parameter.value = AUValue(_entry->get_value(_instance, i));
        [nodes addObject:parameter];
    }
    _tree = [AUParameterTree createTreeWithChildren:nodes];
    // The table's cache is the parameter storage: observers and providers
    // reach it directly (set_value and get_value are any-thread).
    const RavetPluginEntryV1 *entry = _entry;
    void *instance = _instance;
    _tree.implementorValueObserver = ^(AUParameter *param, AUValue value) {
        if (publishing == instance) return;
        const auto index = entry->parameter_index(uint32_t(param.address));
        if (index >= 0) entry->set_value(instance, uint32_t(index), double(value));
    };
    _tree.implementorValueProvider = ^AUValue(AUParameter *param) {
        const auto index = entry->parameter_index(uint32_t(param.address));
        return index >= 0 ? AUValue(entry->get_value(instance, uint32_t(index))) : 0;
    };
    _tree.implementorStringFromValueCallback = ^NSString *(AUParameter *param, const AUValue *value) {
        const auto index = entry->parameter_index(uint32_t(param.address));
        if (index < 0) return @"";
        char buffer[1024]{};
        entry->value_to_text(uint32_t(index), value ? double(*value) : entry->get_value(instance, uint32_t(index)), buffer, sizeof(buffer));
        return text(buffer);
    };
    _tree.implementorValueFromStringCallback = ^AUValue(AUParameter *param, NSString *string) {
        const auto index = entry->parameter_index(uint32_t(param.address));
        double value = 0;
        if (index < 0 || !string.UTF8String || entry->text_to_value(uint32_t(index), string.UTF8String, &value) || !std::isfinite(value))
            return param.value;
        return AUValue(value);
    };
}

// Publish cache values that differ from the tree's (render automation, state
// recall, editor or processor changes) to host observers. With `all`, every value.
- (void)publishParameterValues:(BOOL)all {
    const void *previous = publishing; publishing = _instance;
    for (AUParameter *parameter in _tree.allParameters) {
        const auto index = _entry->parameter_index(uint32_t(parameter.address));
        if (index < 0) continue;
        const AUValue value = AUValue(_entry->get_value(_instance, uint32_t(index)));
        if (all || parameter.value != value) [parameter setValue:value originator:nil];
    }
    publishing = previous;
}

// Parameters the processor changed (decision 0312), already in the cache:
// editable ones reach host observers as one touch, value and release
// gesture; read-only ones as a value (publishParameterValues would also
// find them, but taking them here keeps the table's marks clear).
- (void)reportProcessorChanges {
    std::array<RavetPluginEditV1, 64> changes{};
    for (;;) {
        const auto count = std::min(ravet_plugin_take_parameter_changes(_entry, _instance, changes.data(), uint32_t(changes.size())),
                                    uint32_t(changes.size()));
        for (uint32_t i = 0; i < count; ++i) {
            const auto &change = changes[i];
            if (change.index >= _render->parameters.size()) continue;
            const auto &info = _render->parameters[change.index];
            AUParameter *parameter = [_tree parameterWithAddress:info.id];
            if (!parameter) continue;
            const AUValue value = AUValue(_entry->get_value(_instance, change.index));
            const void *previous = publishing; publishing = _instance;
            if (info.flags & RAVET_PLUGIN_PARAMETER_READ_ONLY) {
                [parameter setValue:value originator:nil];
            } else {
                for (const auto type : {AUParameterAutomationEventTypeTouch, AUParameterAutomationEventTypeValue,
                                        AUParameterAutomationEventTypeRelease})
                    [parameter setValue:value originator:nil atHostTime:0 eventType:type];
            }
            publishing = previous;
        }
        if (count < changes.size()) break;
    }
}

// 30 Hz on the main run loop: editor idle, editor edits as host gestures and
// automation, processor changes, and latency/tail changes as KVO notifications.
- (void)poll {
    if (!_instance) return;
    if (_editorOpen) _entry->editor_idle(_instance);
    std::array<RavetPluginEditV1, 256> edits{};
    const auto count = std::min(_entry->take_edits(_instance, edits.data(), uint32_t(edits.size())), uint32_t(edits.size()));
    for (uint32_t i = 0; i < count; ++i) {
        const auto &edit = edits[i];
        if (edit.index >= _render->parameters.size()) continue;
        AUParameter *parameter = [_tree parameterWithAddress:_render->parameters[edit.index].id];
        const AUValue value = edit.kind == RAVET_PLUGIN_EDIT_VALUE ? AUValue(edit.value) :
            AUValue(_entry->get_value(_instance, edit.index));
        const AUParameterAutomationEventType type = edit.kind == RAVET_PLUGIN_EDIT_BEGIN ? AUParameterAutomationEventTypeTouch :
            edit.kind == RAVET_PLUGIN_EDIT_END ? AUParameterAutomationEventTypeRelease : AUParameterAutomationEventTypeValue;
        // The editor already wrote the cache; report the gesture only.
        const void *previous = publishing; publishing = _instance;
        [parameter setValue:value originator:nil atHostTime:0 eventType:type];
        publishing = previous;
    }
    [self reportProcessorChanges];
    [self publishParameterValues:NO];
    if (_render->timingChanged.exchange(false, std::memory_order_acquire)) {
        [self willChangeValueForKey:@"latency"]; [self didChangeValueForKey:@"latency"];
        [self willChangeValueForKey:@"tailTime"]; [self didChangeValueForKey:@"tailTime"];
    }
}

- (AUAudioUnitBusArray *)inputBusses { return _inputBusArray; }
- (AUAudioUnitBusArray *)outputBusses { return _outputBusArray; }
- (AUParameterTree *)parameterTree { return _tree; }
- (BOOL)canProcessInPlace { return NO; }
- (NSArray<NSNumber *> *)channelCapabilities {
    // As in AUv2: without a main input, the first auxiliary input is input
    // bus 0, so its channel count is advertised as the input count.
    NSMutableArray *pairs = [NSMutableArray array];
    for (uint32_t i = 0; i < _product->layout_count; ++i) {
        const auto inputs = _product->layouts[i].inputs ? _product->layouts[i].inputs :
            (_render->inputs.empty() ? 0 : _render->inputs[0].channels);
        [pairs addObject:@(inputs)]; [pairs addObject:@(_product->layouts[i].outputs)];
    }
    return pairs;
}
- (BOOL)shouldChangeToFormat:(AVAudioFormat *)format forBus:(AUAudioUnitBus *)bus {
    if (format.commonFormat != AVAudioPCMFormatFloat32 || (format.interleaved && format.channelCount > 1) ||
        !std::isfinite(format.sampleRate) || format.sampleRate <= 0) return NO;
    const bool input = bus.busType == AUAudioUnitBusTypeInput;
    const auto &elements = input ? _render->inputs : _render->outputs;
    if (bus.index >= elements.size()) return NO;
    const auto &element = elements[bus.index];
    if (element.bus) return format.channelCount == element.channels && [super shouldChangeToFormat:format forBus:bus];
    bool known = false;
    for (uint32_t i = 0; i < _product->layout_count; ++i)
        known |= format.channelCount == (input ? _product->layouts[i].inputs : _product->layouts[i].outputs);
    return known && [super shouldChangeToFormat:format forBus:bus];
}

- (BOOL)musicDeviceOrEffect { return _product->note_input || _product->note_output; }
- (NSInteger)virtualMIDICableCount { return _product->note_input ? 1 : 0; }
// Stored here: the base class keeps no event-list block for subclasses.
- (AUMIDIEventListBlock)MIDIOutputEventListBlock { return _listOutput; }
- (void)setMIDIOutputEventListBlock:(AUMIDIEventListBlock)block { _listOutput = [block copy]; }
- (NSArray<NSString *> *)MIDIOutputNames { return _product->note_output ? @[@"RAVET MIDI Output"] : @[]; }
- (uint32_t)noteModel {
    return RAVET_PLUGIN_ENTRY_HAS(_entry, notes) && _entry->notes ? _entry->notes->model : RAVET_PLUGIN_NOTE_MODEL_MIDI1;
}
// Expressive and MIDI 2.0 products decode MPE (MIDI 1) themselves.
- (BOOL)supportsMPE { return _product->note_input && [self noteModel] != RAVET_PLUGIN_NOTE_MODEL_MIDI1; }
// MIDI 2.0 products ask for MIDI 2.0 events; the others keep legacy MIDI.
- (MIDIProtocolID)AudioUnitMIDIProtocol {
    return _product->note_input && [self noteModel] == RAVET_PLUGIN_NOTE_MODEL_MIDI2 ? kMIDIProtocol_2_0 : [super AudioUnitMIDIProtocol];
}

- (BOOL)shouldBypassEffect {
    if (_product->bypass_index < 0) return _hostBypass;
    return _entry->get_value(_instance, uint32_t(_product->bypass_index)) >= .5;
}
- (void)setShouldBypassEffect:(BOOL)bypass {
    [self willChangeValueForKey:@"shouldBypassEffect"];
    if (_product->bypass_index >= 0) {
        _entry->set_value(_instance, uint32_t(_product->bypass_index), bypass ? 1 : 0);
        AUParameter *parameter = [_tree parameterWithAddress:_render->parameters[_product->bypass_index].id];
        [parameter setValue:bypass ? 1 : 0 originator:nil];
    } else {
        _hostBypass = bypass;
        _render->bypass.store(bypass, std::memory_order_relaxed);
    }
    [self didChangeValueForKey:@"shouldBypassEffect"];
}

- (NSTimeInterval)latency { return _render->latency.load(std::memory_order_relaxed); }
- (NSTimeInterval)tailTime { return _render->tail.load(std::memory_order_relaxed); }

- (BOOL)allocateRenderResourcesAndReturnError:(NSError **)outError {
    auto &r = *_render;
    AVAudioFormat *main = _outputBusArray[0].format;
    const double rate = main.sampleRate;
    // Auxiliary buses follow the main rate; a host may configure only bus 0.
    for (AUAudioUnitBusArray *array in @[_inputBusArray, _outputBusArray]) {
        const bool input = array == _inputBusArray;
        for (NSUInteger k = 0; k < array.count; ++k) {
            const auto &element = (input ? r.inputs : r.outputs)[k];
            if (element.bus && array[k].format.sampleRate != rate &&
                ![array[k] setFormat:busFormat(rate, element.channels) error:outError]) return NO;
        }
    }
    const uint32_t inputs = r.inputs.empty() || r.inputs[0].bus ? 0 : _inputBusArray[0].format.channelCount;
    bool layout = false;
    for (uint32_t i = 0; i < _product->layout_count; ++i)
        layout |= _product->layouts[i].inputs == inputs && _product->layouts[i].outputs == main.channelCount;
    for (AUAudioUnitBusArray *array in @[_inputBusArray, _outputBusArray])
        for (AUAudioUnitBus *bus in array)
            layout &= bus.format.sampleRate == rate && bus.format.commonFormat == AVAudioPCMFormatFloat32 &&
                (!bus.format.interleaved || bus.format.channelCount == 1);
    if (!layout || self.maximumFramesToRender < 1 || self.maximumFramesToRender > 65536) {
        if (outError) *outError = error(kAudioUnitErr_FormatNotSupported, @"Unsupported bus layout, format or frame count");
        return NO;
    }
    if (![super allocateRenderResourcesAndReturnError:outError]) return NO;
    RavetNativeProcessorConfigV1 config{};
    config.maximum_frames = self.maximumFramesToRender;
    config.maximum_events = eventCapacity;
    config.maximum_output_events = _product->note_output ? eventCapacity : 0;
    config.bus_count = 1 + _product->auxiliary_count; config.sample_rate = rate;
    config.buses[0] = {inputs, main.channelCount};
    for (uint32_t i = 0; i < _product->auxiliary_count; ++i)
        config.buses[1 + i] = {_product->auxiliaries[i].inputs, _product->auxiliaries[i].outputs};
    config.version = RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(config.bus_count);
    if (!r.map.configure(config)) {
        [super deallocateRenderResources];
        if (outError) *outError = error(kAudioUnitErr_FormatNotSupported, @"Unsupported bus configuration");
        return NO;
    }
    r.maximumFrames = config.maximum_frames; r.sampleRate = rate;
    r.silence.assign(r.maximumFrames, 0.f);
    r.pulled.assign(r.inputs.size(), {}); r.silent.assign(r.inputs.size(), {});
    for (size_t k = 0; k < r.inputs.size(); ++k) {
        const auto channels = k == 0 && !r.inputs[0].bus ? inputs : r.inputs[k].channels;
        r.inputs[k].channels = channels;
        r.pulled[k].build(channels, r.maximumFrames, nullptr);
        r.silent[k].build(channels, r.maximumFrames, r.silence.data());
    }
    r.outputs[0].channels = main.channelCount;
    r.outputScratch.assign(r.outputs.size() > 1 ? r.outputs.size() : 0, {});
    r.outputLists.assign(r.outputs.size(), nullptr);
    for (size_t k = 0; k < r.outputScratch.size(); ++k) {
        r.outputScratch[k].build(r.outputs[k].channels, r.maximumFrames, nullptr);
        r.outputLists[k] = r.outputScratch[k].list();
    }
    r.ownOutputs.assign(1, {});
    r.ownOutputs[0].build(main.channelCount, r.maximumFrames, nullptr);
    r.cycleTime = -1;
    for (auto &ramp : r.ramps) ramp = {};
    for (uint32_t i = 0; i < r.parameters.size(); ++i) r.latest[i] = _entry->get_value(_instance, i);
    r.midiOut = self.MIDIOutputEventBlock;
    r.listOut = self.MIDIOutputEventListBlock;
    r.musical = self.musicalContextBlock;
    r.transport = self.transportStateBlock;
    // MIDI 2.0 products send UMP when the host set an event-list block before
    // allocation, and MIDI 1 bytes otherwise (as the AUv2 adapter does).
    const uint32_t model = [self noteModel];
    const bool ump = _product->note_output && model == RAVET_PLUGIN_NOTE_MODEL_MIDI2 && r.listOut;
    const bool selectable = RAVET_PLUGIN_ENTRY_HAS(_entry, set_note_output) && _entry->set_note_output;
    int32_t result = 1;
    mainCall([&] {
        result = selectable && model != RAVET_PLUGIN_NOTE_MODEL_MIDI1 &&
            _entry->set_note_output(_instance, ump ? RAVET_PLUGIN_NOTE_OUTPUT_UMP : RAVET_PLUGIN_NOTE_OUTPUT_MIDI1);
        if (!result) result = _entry->prepare(_instance, &config);
    });
    if (result) {
        [super deallocateRenderResources];
        if (outError) *outError = error(kAudioUnitErr_FailedInitialization, @"The product rejected the configuration");
        return NO;
    }
    r.umpOutput = ump && selectable;
    r.sysexIn.reset(); r.sysexOut.reset();
    r.prepared = true;
    mainCall([&] { r.readTiming(); });
    r.timingChanged.store(true, std::memory_order_release);
    return YES;
}

- (void)deallocateRenderResources {
    auto &r = *_render;
    if (r.prepared) mainCall([&] { _entry->deactivate(_instance); });
    r.prepared = false;
    [super deallocateRenderResources];
}

- (void)reset {
    if (_render->prepared) _entry->reset(_instance);
    for (auto &ramp : _render->ramps) ramp = {};
    _render->cycleTime = -1;
}

- (AUInternalRenderBlock)internalRenderBlock {
    // The host keeps the unit alive while it uses the block (AUAudioUnit rule).
    Render *r = _render.get();
    return ^AUAudioUnitStatus(AudioUnitRenderActionFlags *flags, const AudioTimeStamp *time, AUAudioFrameCount frames,
                              NSInteger bus, AudioBufferList *output, const AURenderEvent *events, AURenderPullInputBlock pull) {
        if (!output || bus < 0 || size_t(bus) >= r->outputs.size()) return kAudioUnitErr_InvalidElement;
        // Hosts may pass null sample pointers: render into prepared storage.
        auto fill = [&](AudioBufferList *list, Buffers &own) {
            for (UInt32 c = 0; c < list->mNumberBuffers && c < own.channels; ++c)
                if (!list->mBuffers[c].mData) {
                    list->mBuffers[c].mData = own.samples.data() + size_t(c) * own.frames;
                    list->mBuffers[c].mDataByteSize = frames * sizeof(float);
                }
        };
        if (r->outputs.size() == 1) {
            if (r->prepared) fill(output, r->ownOutputs[0]);
            AudioBufferList *lists[1] = {output};
            return r->render(flags, time, frames, lists, events, pull);
        }
        // Several output buses: one render per cycle (a new sample time).
        if (!time) return kAudioUnitErr_InvalidParameter;
        if (time->mSampleTime != r->cycleTime || frames != r->cycleFrames) {
            AudioUnitRenderActionFlags cycleFlags = flags ? *flags : 0;
            r->cycleStatus = r->render(&cycleFlags, time, frames, r->outputLists.data(), events, pull);
            r->cycleSilent = (cycleFlags & kAudioUnitRenderAction_OutputIsSilence) != 0;
            r->cycleTime = time->mSampleTime; r->cycleFrames = frames;
        }
        auto &source = r->outputScratch[size_t(bus)];
        if (output->mNumberBuffers != source.channels) {
            Render::silenceList(output, frames);
            return kAudioUnitErr_FormatNotSupported;
        }
        for (UInt32 c = 0; c < source.channels; ++c) {
            auto &b = output->mBuffers[c];
            const float *from = source.samples.data() + size_t(c) * source.frames;
            if (!b.mData) { b.mData = const_cast<float *>(from); b.mDataByteSize = frames * sizeof(float); continue; }
            if (b.mDataByteSize < frames * sizeof(float)) { Render::silenceList(output, frames); return kAudioUnitErr_FormatNotSupported; }
            std::copy_n(from, frames, static_cast<float *>(b.mData));
        }
        if (flags) {
            if (r->cycleSilent) *flags |= kAudioUnitRenderAction_OutputIsSilence;
            else *flags &= ~kAudioUnitRenderAction_OutputIsSilence;
        }
        return r->cycleStatus;
    };
}

// State: the table's versioned envelope under "RAVET", with the AUv2 ClassInfo
// identity keys, so a preset dictionary has the same shape in both formats.
- (NSDictionary<NSString *, id> *)fullState {
    NSData *data = nil;
    mainCall([&] {
        uint32_t length = 0;
        if (_entry->save_state(_instance, nullptr, 0, &length) || length > maximumStateBytes) return;
        NSMutableData *bytes = [NSMutableData dataWithLength:length];
        if (_entry->save_state(_instance, static_cast<uint8_t *>(bytes.mutableBytes), length, &length) || length > bytes.length) return;
        bytes.length = length; data = bytes;
    });
    if (!data) return @{};
    const AudioComponentDescription d = self.componentDescription;
    NSString *name = self.currentPreset.name ?: text(_product->name);
    return @{@"version": @0, @"type": @(int32_t(d.componentType)), @"subtype": @(int32_t(d.componentSubType)),
             @"manufacturer": @(int32_t(d.componentManufacturer)), @"name": name, @"RAVET": data};
}
- (void)setFullState:(NSDictionary<NSString *, id> *)state {
    const AudioComponentDescription d = self.componentDescription;
    NSData *data = state[@"RAVET"];
    if (![data isKindOfClass:NSData.class] || data.length > maximumStateBytes) return;
    for (NSString *key in @[@"type", @"subtype", @"manufacturer"]) {
        const uint32_t expected = [key isEqual:@"type"] ? d.componentType : [key isEqual:@"subtype"] ? d.componentSubType : d.componentManufacturer;
        NSNumber *value = state[key];
        if (![value isKindOfClass:NSNumber.class] || uint32_t(value.intValue) != expected) return;
    }
    int32_t result = 1;
    mainCall([&] { result = _entry->load_state(_instance, static_cast<const uint8_t *>(data.bytes), uint32_t(data.length)); });
    if (result) return;
    mainCall([&] {
        [self publishParameterValues:YES];
        [self willChangeValueForKey:@"shouldBypassEffect"]; [self didChangeValueForKey:@"shouldBypassEffect"];
    });
}
- (NSDictionary<NSString *, id> *)fullStateForDocument { return self.fullState; }
- (void)setFullStateForDocument:(NSDictionary<NSString *, id> *)state { self.fullState = state; }

// Editor: the product's web editor inside a host-provided view (MAIN).
- (BOOL)ravetOpenEditorInView:(NSView *)view {
    if (_editorOpen || !_product->editor_width || !view) return NO;
    const NSSize size = view.bounds.size;
    uint32_t width = size.width > 0 ? uint32_t(std::min<CGFloat>(size.width, 16384)) : _product->editor_width;
    uint32_t height = size.height > 0 ? uint32_t(std::min<CGFloat>(size.height, 16384)) : _product->editor_height;
    ravet_plugin_editor_constrain(_entry, &width, &height);
    if (_entry->editor_open(_instance, RAVET_PLUGIN_VIEW_COCOA, (__bridge void *)view, width, height)) return NO;
    _editorOpen = YES;
    return YES;
}
// Fit the host's view size to the product's size rule (minimum, maximum,
// aspect ratio; RavetPlugin.h) and resize the editor; returns the fitted size.
- (NSSize)ravetResizeEditor:(NSSize)size {
    if (!_editorOpen || !std::isfinite(size.width) || !std::isfinite(size.height)) return size;
    uint32_t width = uint32_t(std::clamp<CGFloat>(size.width, 0, 16384));
    uint32_t height = uint32_t(std::clamp<CGFloat>(size.height, 0, 16384));
    ravet_plugin_editor_constrain(_entry, &width, &height);
    _entry->editor_resize(_instance, width, height);
    return NSMakeSize(width, height);
}
- (void)ravetCloseEditor {
    if (!_editorOpen) return;
    _editorOpen = NO;
    _entry->editor_close(_instance);
    [self poll];
}
@end

// Principal class of an extension whose product has an editor.
@interface RAVET_AUV3_VIEW_CLASS : AUViewController <AUAudioUnitFactory>
@end
@implementation RAVET_AUV3_VIEW_CLASS {
    RAVET_AUV3_UNIT_CLASS *_unit;
}
- (AUAudioUnit *)createAudioUnitWithComponentDescription:(AudioComponentDescription)description error:(NSError **)outError {
    RAVET_AUV3_UNIT_CLASS *unit = [[RAVET_AUV3_UNIT_CLASS alloc] initWithComponentDescription:description error:outError];
    if (!unit) return nil;
    dispatch_block_t attach = ^{ self->_unit = unit; if (self.viewLoaded) [unit ravetOpenEditorInView:self.view]; };
    if (pthread_main_np()) attach(); else dispatch_sync(dispatch_get_main_queue(), attach);
    return unit;
}
- (void)loadView {
    const auto &p = *ravet::auv2::checked(ravet_plugin_v1()).product;
    NSView *view = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, p.editor_width, p.editor_height)];
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    self.view = view;
    self.preferredContentSize = NSMakeSize(p.editor_width, p.editor_height);
    [_unit ravetOpenEditorInView:view];
}
- (void)viewDidLayout {
    [super viewDidLayout];
    // AUv3 hosts size the view; ask for the fitted size when theirs does not fit.
    const NSSize fitted = [_unit ravetResizeEditor:self.view.bounds.size];
    if (!NSEqualSizes(fitted, self.view.bounds.size) && !NSEqualSizes(fitted, self.preferredContentSize))
        self.preferredContentSize = fitted;
}
- (void)dealloc { [_unit ravetCloseEditor]; }
@end

// Principal class of an extension whose product has no editor.
@interface RAVET_AUV3_FACTORY_CLASS : NSObject <AUAudioUnitFactory>
@end
@implementation RAVET_AUV3_FACTORY_CLASS
- (void)beginRequestWithExtensionContext:(NSExtensionContext *)context { (void)context; }
- (AUAudioUnit *)createAudioUnitWithComponentDescription:(AudioComponentDescription)description error:(NSError **)outError {
    return [[RAVET_AUV3_UNIT_CLASS alloc] initWithComponentDescription:description error:outError];
}
@end

// For in-process contracts that load this library directly.
extern "C" __attribute__((visibility("default"))) Class ravet_auv3_unit_class() { return RAVET_AUV3_UNIT_CLASS.class; }
extern "C" __attribute__((visibility("default"))) Class ravet_auv3_view_controller_class() { return RAVET_AUV3_VIEW_CLASS.class; }
