#import <Cocoa/Cocoa.h>
#import <AudioUnit/AUCocoaUIView.h>
#include <AudioToolbox/AudioToolbox.h>
#include <CoreMIDI/CoreMIDI.h>
#include "RavetPlugin.h"
#include <array>
#include <cmath>
#include <cstring>
#include <iostream>
#include <stdexcept>
#include <thread>
#include <vector>
#include <atomic>
#include <dlfcn.h>
#include <exception>
#include <memory>

static void require(bool condition, const char *message) { if (!condition) throw std::runtime_error(message); }
static void okay(OSStatus status, const char *message) {
    if (status) { std::cerr << message << ": " << status << '\n'; throw std::runtime_error(message); }
}
static OSStatus input(void *, AudioUnitRenderActionFlags *, const AudioTimeStamp *, UInt32, UInt32 frames, AudioBufferList *buffers) {
    for (UInt32 c = 0; c < buffers->mNumberBuffers; ++c) std::fill_n(static_cast<float *>(buffers->mBuffers[c].mData), frames, c ? -.5f : .25f);
    return noErr;
}
static void pump(double seconds) { [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]]; }
static OSStatus beat(void *, Float64 *position, Float64 *tempo) { *position = 5; *tempo = 123; return noErr; }
// Like REAPER 7, report the whole sample 456 with one ulp of Float64 residue;
// products (and the mock's transport check) must receive exactly 456.
static OSStatus transport(void *, Boolean *playing, Boolean *changed, Float64 *samples, Boolean *cycling, Float64 *start, Float64 *end) {
    *playing = true; *changed = false; *samples = std::nextafter(456., 1e300); *cycling = false; *start = 0; *end = 0; return noErr;
}
struct Events { uint32_t begin = 0, value = 0, end = 0, latency = 0, midi = 0, sysex = 0; std::vector<uint8_t> sysexBytes; };
static void event(void *data, void *, const AudioUnitEvent *e, UInt64, AudioUnitParameterValue) {
    auto &events = *static_cast<Events *>(data);
    if (e->mEventType == kAudioUnitEvent_BeginParameterChangeGesture) ++events.begin;
    if (e->mEventType == kAudioUnitEvent_ParameterValueChange) ++events.value;
    if (e->mEventType == kAudioUnitEvent_EndParameterChangeGesture) ++events.end;
}
static void property(void *data, AudioUnit, AudioUnitPropertyID, AudioUnitScope, AudioUnitElement) { ++static_cast<Events *>(data)->latency; }
static OSStatus midi(void *data, const AudioTimeStamp *, UInt32, const MIDIPacketList *list) {
    auto &events = *static_cast<Events *>(data);
    if (list->numPackets == 1 && list->packet[0].length && list->packet[0].data[0] == 0xf0) {
        events.sysexBytes.assign(list->packet[0].data, list->packet[0].data + list->packet[0].length);
        ++events.sysex; return noErr;
    }
    require(list->numPackets == 1 && list->packet[0].timeStamp == 7 && list->packet[0].length == 3 &&
        list->packet[0].data[0] == 0x90 && list->packet[0].data[1] == 60 && list->packet[0].data[2] == 100, "MIDI output bytes/offset");
    ++events.midi; return noErr;
}
struct MidiRecord { uint64_t offset; std::vector<uint8_t> bytes; };
static OSStatus synthMidi(void *data, const AudioTimeStamp *, UInt32, const MIDIPacketList *list) {
    auto &records = *static_cast<std::vector<MidiRecord> *>(data);
    const auto *packet = &list->packet[0];
    for (UInt32 i = 0; i < list->numPackets; ++i) {
        records.push_back({packet->timeStamp, {packet->data, packet->data + packet->length}});
        packet = MIDIPacketNext(packet);
    }
    return noErr;
}
static OSStatus sidechainInput(void *, AudioUnitRenderActionFlags *, const AudioTimeStamp *, UInt32, UInt32 frames, AudioBufferList *buffers) {
    for (UInt32 c = 0; c < buffers->mNumberBuffers; ++c) std::fill_n(static_cast<float *>(buffers->mBuffers[c].mData), frames, .5f);
    return noErr;
}
static OSStatus failingInput(void *, AudioUnitRenderActionFlags *, const AudioTimeStamp *, UInt32, UInt32, AudioBufferList *) { return -1; }
static UInt32 elementCount(AudioUnit unit, AudioUnitScope scope) {
    UInt32 count = 0, size = sizeof(count);
    okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ElementCount, scope, 0, &count, &size), "element count");
    return count;
}
// Input element 0 is the main input only when the product has one; otherwise
// it is absent or the first auxiliary input. The adapter leaves main elements
// unnamed and names auxiliary elements after their buses.
static bool mainInput(AudioUnit unit) {
    if (!elementCount(unit, kAudioUnitScope_Input)) return false;
    CFStringRef name = nullptr; UInt32 size = sizeof(name);
    if (AudioUnitGetProperty(unit, kAudioUnitProperty_ElementName, kAudioUnitScope_Input, 0, &name, &size) || !name) return true;
    CFRelease(name); return false;
}
static std::vector<AUChannelInfo> channelInfo(AudioUnit unit) {
    UInt32 size = 0; Boolean writable = false;
    okay(AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_SupportedNumChannels, kAudioUnitScope_Global, 0, &size, &writable), "channel info size");
    std::vector<AUChannelInfo> info(size / sizeof(AUChannelInfo));
    okay(AudioUnitGetProperty(unit, kAudioUnitProperty_SupportedNumChannels, kAudioUnitScope_Global, 0, info.data(), &size), "channel info");
    return info;
}
// Products without a main input (aumu instrument, aumf MIDI effect) whose one
// stereo "Sidechain" bus is therefore input element 0. Main output is
// (.25 + sidechain) * gain; see mock.cpp. withSidechain false: the aumf
// generator mock, which has no input element at all.
static void inputlessContracts(AudioComponent component, void (*stats)(uint32_t *), bool withSidechain) {
    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "inputless create");
    require(!mainInput(unit), "no main input element");
    // AUChannelInfo describes input element 0, here the stereo sidechain.
    const auto info = channelInfo(unit);
    const SInt16 in = withSidechain ? 2 : 0;
    require(info.size() == 2 && info[0].inChannels == in && info[0].outChannels == 2 && info[1].inChannels == in && info[1].outChannels == 1,
        "channel info reports input element 0 and the main outputs");
    require(elementCount(unit, kAudioUnitScope_Input) == (withSidechain ? 1u : 0u) && elementCount(unit, kAudioUnitScope_Output) == 1,
        "sidechain is the only input element");
    AudioStreamBasicDescription format{}; format.mSampleRate = 48000.; format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
    format.mBytesPerPacket = format.mBytesPerFrame = 4; format.mFramesPerPacket = 1; format.mChannelsPerFrame = 2; format.mBitsPerChannel = 32;
    auto mono = format; mono.mChannelsPerFrame = 1;
    if (withSidechain) {
        CFStringRef name = nullptr; UInt32 size = sizeof(name);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ElementName, kAudioUnitScope_Input, 0, &name, &size), "sidechain name");
        require(name && CFEqual(name, CFSTR("Sidechain")), "input element 0 named from the sidechain bus"); CFRelease(name);
        require(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &mono, sizeof(mono)) != noErr,
            "mono rejected on a stereo sidechain");
    }
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &format, sizeof(format)), "inputless output format");
    if (withSidechain) {
        AudioStreamBasicDescription value{}; UInt32 size = sizeof(value);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &value, &size), "sidechain format");
        require(value.mSampleRate == 48000 && value.mChannelsPerFrame == 2, "sidechain follows the main sample rate");
    }
    UInt32 maximum = 64;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "inputless maximum frames");
    okay(AudioUnitInitialize(unit), "inputless prepare");
    std::array<float, 65> left{}, right{};
    struct Stereo { UInt32 count; AudioBuffer buffers[2]; } buffers{2, {{1, 256, left.data()}, {1, 256, right.data()}}};
    AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
    uint32_t counts[8]{}; stats(counts); auto calls = counts[6];
    auto render = [&](float expected, const char *message) {
        left.fill(99); right.fill(99); AudioUnitRenderActionFlags flags = 0;
        okay(AudioUnitRender(unit, &flags, &time, 0, 64, reinterpret_cast<AudioBufferList *>(&buffers)), "inputless render");
        time.mSampleTime += 64;
        require(left[64] == 99 && right[64] == 99, "inputless tails untouched");
        for (int i = 0; i < 64; ++i) require(left[i] == expected && right[i] == expected, message);
        stats(counts); require(counts[6] == ++calls, "one process call per render");
    };
    render(.25f, withSidechain ? "unconnected sidechain is silence" : "inputless render");
    if (withSidechain) {
        AURenderCallbackStruct callback{sidechainInput, nullptr};
        okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "sidechain callback");
        render(.75f, "connected sidechain reaches the product");
        callback = {failingInput, nullptr};
        okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "failing sidechain");
        render(.25f, "a failing sidechain pull becomes silence");
    }
    okay(AudioUnitUninitialize(unit), "inputless uninitialize");
    okay(AudioComponentInstanceDispose(unit), "inputless dispose");
    std::cout << "PASS AUv2 without a main input" << (withSidechain ? " (sidechain = input element 0: name, fixed format, shared rate, silent/connected/failing)" : " (no input elements)") << '\n';
}
// Auxiliary-bus mock: input elements main/"Sidechain" (1 ch)/"Duplex" (1 ch),
// output elements main/"Aux Out" (2 ch)/"Duplex" (1 ch). See mock.cpp.
static void sidechainContracts(AudioComponent component, void (*stats)(uint32_t *)) {
    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "aux create");
    for (const auto scope : {kAudioUnitScope_Input, kAudioUnitScope_Output}) {
        UInt32 count = 0, size = sizeof(count);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ElementCount, scope, 0, &count, &size), "aux element count");
        require(count == 3, "main plus one element per auxiliary bus direction");
        const CFStringRef expected[]{nullptr, scope == kAudioUnitScope_Input ? CFSTR("Sidechain") : CFSTR("Aux Out"), CFSTR("Duplex")};
        for (UInt32 k = 1; k < 3; ++k) {
            CFStringRef name = nullptr; size = sizeof(name);
            okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ElementName, scope, k, &name, &size), "aux element name");
            require(name && CFEqual(name, expected[k]), "element names from bus names"); CFRelease(name);
        }
    }
    AudioStreamBasicDescription format{}; format.mSampleRate = 48000.; format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
    format.mBytesPerPacket = format.mBytesPerFrame = 4; format.mFramesPerPacket = 1; format.mChannelsPerFrame = 2; format.mBitsPerChannel = 32;
    auto get = [&](AudioUnitScope scope, UInt32 element) {
        AudioStreamBasicDescription value{}; UInt32 size = sizeof(value);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, scope, element, &value, &size), "aux format"); return value;
    };
    require(get(kAudioUnitScope_Input, 1).mChannelsPerFrame == 1 && get(kAudioUnitScope_Output, 1).mChannelsPerFrame == 2 &&
        get(kAudioUnitScope_Output, 2).mChannelsPerFrame == 1, "fixed auxiliary channel counts");
    require(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 1, &format, sizeof(format)) != noErr,
        "stereo rejected on a mono sidechain");
    auto mono = format; mono.mChannelsPerFrame = 1;
    require(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 1, &mono, sizeof(mono)) != noErr,
        "mono rejected on a stereo auxiliary output");
    require(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 3, &mono, sizeof(mono)) != noErr,
        "no element past the declared buses");
    UInt32 channelInfoSize = 0; Boolean writable = false;
    okay(AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_SupportedNumChannels, kAudioUnitScope_Global, 0, &channelInfoSize, &writable), "channel info");
    require(channelInfoSize == 2 * sizeof(AUChannelInfo), "channel info describes the main bus");
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &format, sizeof(format)), "aux main input format");
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &format, sizeof(format)), "aux main output format");
    require(get(kAudioUnitScope_Input, 1).mSampleRate == 48000 && get(kAudioUnitScope_Output, 2).mSampleRate == 48000,
        "auxiliary elements follow the main sample rate");
    AURenderCallbackStruct callback{input, nullptr};
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "aux main callback");
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 2, &callback, sizeof(callback)), "duplex callback");
    UInt32 maximum = 64;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "aux maximum frames");
    // A mismatched auxiliary rate is rejected, then restored.
    Float64 rate = 44100;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SampleRate, kAudioUnitScope_Input, 1, &rate, sizeof(rate)), "aux rate");
    require(AudioUnitInitialize(unit) != noErr, "mismatched auxiliary sample rate rejects");
    rate = 48000;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SampleRate, kAudioUnitScope_Input, 1, &rate, sizeof(rate)), "aux rate restore");
    okay(AudioUnitInitialize(unit), "aux prepare");
    std::array<float, 65> l0{}, r0{}, l1{}, r1{}, d{};
    struct Stereo { UInt32 count; AudioBuffer buffers[2]; };
    Stereo main{2, {{1, 256, l0.data()}, {1, 256, r0.data()}}}, aux{2, {{1, 256, l1.data()}, {1, 256, r1.data()}}};
    AudioBufferList duplex{1, {{1, 256, d.data()}}};
    AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
    auto pull = [&](UInt32 bus) {
        AudioUnitRenderActionFlags flags = 0;
        auto *list = bus == 0 ? reinterpret_cast<AudioBufferList *>(&main) : bus == 1 ? reinterpret_cast<AudioBufferList *>(&aux) : &duplex;
        for (UInt32 c = 0; c < list->mNumberBuffers; ++c) std::fill_n(static_cast<float *>(list->mBuffers[c].mData), 65, 99.f);
        okay(AudioUnitRender(unit, &flags, &time, bus, 64, list), "aux render");
        for (UInt32 c = 0; c < list->mNumberBuffers; ++c) require(static_cast<float *>(list->mBuffers[c].mData)[64] == 99, "aux tails untouched");
    };
    uint32_t counts[8]{}; stats(counts); const auto before = counts[6];
    pull(0); pull(1); pull(2);
    stats(counts); require(counts[6] == before + 1, "one process call serves every output element of a cycle");
    require(l0[0] == .25f && r0[63] == -.5f, "main bus audio with auxiliary buses");
    require(l1[0] == .125f && l1[63] == .125f, "unconnected sidechain reaches the product as silence");
    require(r1[0] == .75f, "auxiliary output rendered from the same cycle");
    require(d[0] == .4375f, "duplex auxiliary input and output");
    time.mSampleTime += 64;
    callback = {sidechainInput, nullptr};
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 1, &callback, sizeof(callback)), "sidechain callback");
    pull(1); pull(0);  // a host may pull an auxiliary element first
    stats(counts); require(counts[6] == before + 2, "auxiliary-first pull still processes once");
    require(l1[0] == .625f && l1[63] == .625f && l0[0] == .25f, "connected sidechain input reaches the product");
    time.mSampleTime += 64;
    callback = {failingInput, nullptr};
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 1, &callback, sizeof(callback)), "failing sidechain");
    pull(0); pull(1);
    require(l1[0] == .125f && l0[0] == .25f, "a failing sidechain pull becomes silence");
    okay(AudioUnitUninitialize(unit), "aux uninitialize");
    okay(AudioComponentInstanceDispose(unit), "aux dispose");
    std::cout << "PASS AUv2 auxiliary buses: element map/names, fixed formats, shared rate, silent/connected/failing sidechain, one process per cycle\n";
}
// `count` stereo output-only buses (mocks "stems" with 64 and "stems44", see
// mock.cpp): output elements 1..count named after the buses with fixed stereo
// formats, and one process per cycle serving every element, whatever order the
// host pulls.
static void stemsContracts(AudioComponent component, void (*stats)(uint32_t *), UInt32 count) {
    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "stems create");
    const UInt32 elements = count + 1;
    require(elementCount(unit, kAudioUnitScope_Input) == 0 && elementCount(unit, kAudioUnitScope_Output) == elements,
        "main output plus one element per stem");
    for (UInt32 k = 1; k <= count; ++k) {
        CFStringRef name = nullptr; UInt32 size = sizeof(name);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ElementName, kAudioUnitScope_Output, k, &name, &size), "stem name");
        const auto expected = CFStringCreateWithFormat(nullptr, nullptr, CFSTR("Out %u"), unsigned(k));
        require(name && CFEqual(name, expected), "stem names from bus names"); CFRelease(name); CFRelease(expected);
        AudioStreamBasicDescription value{}; size = sizeof(value);
        okay(AudioUnitGetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, k, &value, &size), "stem format");
        require(value.mChannelsPerFrame == 2, "stereo stems");
    }
    AudioStreamBasicDescription format{}; format.mSampleRate = 48000.; format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
    format.mBytesPerPacket = format.mBytesPerFrame = 4; format.mFramesPerPacket = 1; format.mChannelsPerFrame = 2; format.mBitsPerChannel = 32;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &format, sizeof(format)), "stems main format");
    UInt32 maximum = 64;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "stems maximum frames");
    okay(AudioUnitInitialize(unit), "stems prepare (every bus)");
    std::vector<std::array<float, 65>> samples(2 * elements);
    struct Stereo { UInt32 count; AudioBuffer buffers[2]; };
    std::vector<Stereo> lists(elements);
    for (UInt32 k = 0; k < elements; ++k) lists[k] = {2, {{1, 256, samples[2 * k].data()}, {1, 256, samples[2 * k + 1].data()}}};
    AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
    uint32_t counts[8]{}; stats(counts); const auto before = counts[6];
    for (int cycle = 0; cycle < 2; ++cycle) {
        for (auto &channel : samples) channel.fill(99.f);
        for (UInt32 i = 0; i < elements; ++i) {
            const UInt32 k = cycle ? count - i : i;  // forward, then stems first
            AudioUnitRenderActionFlags flags = 0;
            okay(AudioUnitRender(unit, &flags, &time, k, 64, reinterpret_cast<AudioBufferList *>(&lists[k])), "stems render");
        }
        stats(counts); require(counts[6] == before + uint32_t(cycle) + 1, "one process call serves every element");
        require(samples[0][0] == .25f && samples[1][63] == .25f && samples[0][64] == 99.f, "main output");
        for (UInt32 k = 1; k <= count; ++k)
            require(samples[2 * k][0] == float(k) / 32.f && samples[2 * k + 1][63] == float(k) / 32.f && samples[2 * k][64] == 99.f,
                "each stem element renders its bus");
        time.mSampleTime += 64;
    }
    okay(AudioUnitUninitialize(unit), "stems uninitialize");
    okay(AudioComponentInstanceDispose(unit), "stems dispose");
    std::cout << "PASS AUv2 " << count << " stereo output buses: element names/formats, one process per cycle in any pull order\n";
}
// MIDI 2.0 mock (see mock.cpp): MPE and the MIDI 2.0 protocol are announced,
// and event lists reach the table as UMP at the call's offset.
static void midi2Contracts(AudioComponent component, uint32_t (*umps)(RavetNativeEventV1 *), uint32_t (*noteOutput)()) {
    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "midi2 create");
    UInt32 mpe = 0, size = sizeof(mpe);
    okay(AudioUnitGetProperty(unit, kAudioUnitProperty_SupportsMPE, kAudioUnitScope_Global, 0, &mpe, &size), "supports MPE");
    SInt32 protocol = 0; size = sizeof(protocol);
    okay(AudioUnitGetProperty(unit, kAudioUnitProperty_AudioUnitMIDIProtocol, kAudioUnitScope_Global, 0, &protocol, &size), "MIDI protocol");
    require(mpe == 1 && protocol == kMIDIProtocol_2_0, "MPE and MIDI 2.0 announced");
    UInt32 maximum = 64;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "midi2 maximum frames");
    okay(AudioUnitInitialize(unit), "midi2 prepare");
    // A MIDI 2.0 note-on (two words) and a MIDI 1 control change in UMP (one word).
    MIDIEventList list{}; auto packet = MIDIEventListInit(&list, kMIDIProtocol_2_0);
    const UInt32 noteOn[] = {0x40913c00, 0xffff0000}, control[] = {0x20b10740};
    packet = MIDIEventListAdd(&list, sizeof(list), packet, 0, 2, noteOn);
    packet = MIDIEventListAdd(&list, sizeof(list), packet, 0, 1, control);
    require(packet, "event list");
    // The lifecycle cycles sent MusicDeviceMIDIEvent(0x90, 60, 100) three times.
    // AudioToolbox delivered each as a MIDI 2.0 note-on in an event list, with
    // velocity 100 upscaled by Min-Center-Max to 0xc924.
    std::array<RavetNativeEventV1, 8> earlier{}; const auto before = umps(earlier.data());
    require(before == 3 && earlier[0].kind == RAVET_NATIVE_UMP && earlier[0].offset == 7 &&
        earlier[0].words[0] == 0x40903c00 && earlier[0].words[1] == 0xc9240000, "MIDI 1 input translated to MIDI 2.0");
    okay(MusicDeviceMIDIEventList(unit, 5, &list), "event list delivery");
    require(MusicDeviceMIDIEventList(unit, 64, &list) != noErr, "offset beyond the slice refused");
    std::array<float, 64> left{}, right{}; AudioBufferList *buffers = reinterpret_cast<AudioBufferList *>(new char[sizeof(AudioBufferList) + sizeof(AudioBuffer)]);
    buffers->mNumberBuffers = 2; buffers->mBuffers[0] = {1, 256, left.data()}; buffers->mBuffers[1] = {1, 256, right.data()};
    AudioUnitRenderActionFlags flags = 0; AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
    okay(AudioUnitRender(unit, &flags, &time, 0, 64, buffers), "midi2 render"); delete[] reinterpret_cast<char *>(buffers);
    std::array<RavetNativeEventV1, 8> received{};
    const auto count = umps(received.data());
    require(count == before + 2, "two UMP events");
    const auto &note = received[before], &cc = received[before + 1];
    require(note.offset == 5 && note.detail == 2 && note.words[0] == 0x40913c00 && note.words[1] == 0xffff0000, "MIDI 2.0 note-on");
    require(cc.offset == 5 && cc.detail == 1 && cc.words[0] == 0x20b10740, "MIDI 1 UMP");
    okay(AudioUnitUninitialize(unit), "midi2 uninitialize");
    require(noteOutput() == RAVET_PLUGIN_NOTE_OUTPUT_MIDI1, "MIDI 1 output without an event-list callback");
    // With the host's event-list callback, generated UMP arrives as MIDI 2.0
    // event lists at the render's sample time plus the event offset.
    struct Received { std::vector<AUEventSampleTime> times; std::vector<std::vector<UInt32>> words; };
    auto echoed = std::make_shared<Received>();
    AUMIDIEventListBlock block = ^OSStatus(AUEventSampleTime when, uint8_t, const MIDIEventList *list) {
        const MIDIEventPacket *packet = &list->packet[0];
        for (UInt32 i = 0; i < list->numPackets; ++i, packet = MIDIEventPacketNext(packet)) {
            echoed->times.push_back(when);
            echoed->words.emplace_back(packet->words, packet->words + packet->wordCount);
        }
        return noErr;
    };
    const SInt32 hostProtocol = kMIDIProtocol_2_0;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_HostMIDIProtocol, kAudioUnitScope_Global, 0, &hostProtocol, sizeof(hostProtocol)), "host MIDI protocol");
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MIDIOutputEventListCallback, kAudioUnitScope_Global, 0, &block, sizeof(block)), "event-list callback");
    okay(AudioUnitInitialize(unit), "midi2 prepare with event lists");
    require(noteOutput() == RAVET_PLUGIN_NOTE_OUTPUT_UMP, "UMP output requested");
    okay(MusicDeviceMIDIEventList(unit, 9, &list), "event list for echo");
    buffers = reinterpret_cast<AudioBufferList *>(new char[sizeof(AudioBufferList) + sizeof(AudioBuffer)]);
    buffers->mNumberBuffers = 2; buffers->mBuffers[0] = {1, 256, left.data()}; buffers->mBuffers[1] = {1, 256, right.data()};
    AudioTimeStamp later{}; later.mFlags = kAudioTimeStampSampleTimeValid; later.mSampleTime = 1000;
    flags = 0; okay(AudioUnitRender(unit, &flags, &later, 0, 64, buffers), "midi2 echo render"); delete[] reinterpret_cast<char *>(buffers);
    // Same-time messages share one packet (MIDIEventListAdd appends to it).
    require(echoed->words.size() == 1 && echoed->times[0] == 1009 &&
        echoed->words[0] == std::vector<UInt32>({0x40913c00, 0xffff0000, 0x20b10740}), "echoed UMP in an event list");
    okay(AudioUnitUninitialize(unit), "midi2 uninitialize after event lists");
    okay(AudioComponentInstanceDispose(unit), "midi2 dispose");
}
// Decision 0312: a gain of 1.75 makes the mock processor set .5 itself. The
// host reads the new value at once, and listeners hear one complete gesture
// on the next editor timer tick.
struct Recorded { std::vector<std::pair<AudioUnitEventType, AudioUnitParameterValue>> events; };
static void recordEvent(void *data, void *, const AudioUnitEvent *e, UInt64, AudioUnitParameterValue value) {
    static_cast<Recorded *>(data)->events.push_back({e->mEventType, value});
}
static void processorChangeContracts(AudioComponent component) {
    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "processor change create");
    AudioStreamBasicDescription format{}; format.mSampleRate = 48000.; format.mFormatID = kAudioFormatLinearPCM;
    format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
    format.mBytesPerPacket = format.mBytesPerFrame = 4; format.mFramesPerPacket = 1; format.mChannelsPerFrame = 2; format.mBitsPerChannel = 32;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &format, sizeof(format)), "processor change input");
    AURenderCallbackStruct callback{input, nullptr};
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "processor change callback");
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &format, sizeof(format)), "processor change output");
    UInt32 maximum = 64;
    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "processor change frames");
    okay(AudioUnitInitialize(unit), "processor change prepare");
    Recorded recorded; AUEventListenerRef listener = nullptr;
    okay(AUEventListenerCreate(recordEvent, &recorded, CFRunLoopGetMain(), kCFRunLoopDefaultMode, 0, 0, &listener), "processor change listener");
    for (const auto kind : {kAudioUnitEvent_BeginParameterChangeGesture, kAudioUnitEvent_ParameterValueChange, kAudioUnitEvent_EndParameterChangeGesture}) {
        AudioUnitEvent e{}; e.mEventType = kind; e.mArgument.mParameter = {unit, 101, kAudioUnitScope_Global, 0};
        okay(AUEventListenerAddEventType(listener, &recorded, &e), "processor change subscription");
    }
    std::array<float, 64> left{}, right{};
    struct Buffers { UInt32 count; AudioBuffer buffers[2]; } buffers{2, {{1, 256, left.data()}, {1, 256, right.data()}}};
    AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
    auto render = [&] {
        AudioUnitRenderActionFlags flags = 0;
        okay(AudioUnitRender(unit, &flags, &time, 0, 64, reinterpret_cast<AudioBufferList *>(&buffers)), "processor change render");
        time.mSampleTime += 64;
    };
    // Automation at frame 1 of the next render reaches the processor as an event.
    okay(AudioUnitSetParameter(unit, 101, kAudioUnitScope_Global, 0, 1.75f, 1), "one-shot gain");
    render();
    AudioUnitParameterValue value = 0;
    okay(AudioUnitGetParameter(unit, 101, kAudioUnitScope_Global, 0, &value), "processor value");
    require(value == .5f, "the host reads the processor's value at once");
    pump(.15);
    require(recorded.events.size() == 3 && recorded.events[0].first == kAudioUnitEvent_BeginParameterChangeGesture &&
        recorded.events[1].first == kAudioUnitEvent_ParameterValueChange && recorded.events[1].second == .5f &&
        recorded.events[2].first == kAudioUnitEvent_EndParameterChangeGesture, "one complete processor gesture reaches listeners");
    render(); pump(.1);
    require(recorded.events.size() == 3, "a change is reported once");
    okay(AUListenerDispose(listener), "processor change listener teardown");
    okay(AudioUnitUninitialize(unit), "processor change stop"); okay(AudioComponentInstanceDispose(unit), "processor change dispose");
    std::cout << "PASS processor parameter change: cached value, one complete listener gesture\n";
}
int main(int argc, char **argv) {
    @autoreleasepool { try {
        require(argc == 2 || argc == 3, "usage: contracts component-path [real]");
        const bool real = argc == 3;
        auto url = CFURLCreateFromFileSystemRepresentation(nullptr, reinterpret_cast<const UInt8 *>(argv[1]), std::strlen(argv[1]), true);
        auto bundle = CFBundleCreate(nullptr, url); CFRelease(url);
        require(bundle && CFBundleLoadExecutable(bundle), "load component");
        const auto factory = reinterpret_cast<AudioComponentFactoryFunction>(CFBundleGetFunctionPointerForName(bundle, CFSTR("RavetAUFactory")));
        require(factory, "native factory");
        const auto info = CFBundleGetInfoDictionary(bundle);
        const auto components = static_cast<CFArrayRef>(CFDictionaryGetValue(info, CFSTR("AudioComponents")));
        const auto componentInfo = static_cast<CFDictionaryRef>(CFArrayGetValueAtIndex(components, 0));
        auto code = [&](CFStringRef key) {
            char text[8]{}; require(CFStringGetCString(static_cast<CFStringRef>(CFDictionaryGetValue(componentInfo, key)), text, sizeof(text), kCFStringEncodingASCII), "fourcc");
            return (uint32_t(text[0]) << 24) | (uint32_t(text[1]) << 16) | (uint32_t(text[2]) << 8) | uint32_t(text[3]);
        };
        AudioComponentDescription description{code(CFSTR("type")), code(CFSTR("subtype")), code(CFSTR("manufacturer")), 0, 0};
        auto component = AudioComponentRegister(&description, CFSTR("RAVET AU TEST in-process"), 256, factory);
        require(component, "register native factory");
        const bool evidenceSynth = real && CFEqual(CFDictionaryGetValue(componentInfo,CFSTR("name")),CFSTR("RAVET: RAVET Evidence Synth"));
        const bool mpeSynth = real && CFEqual(CFDictionaryGetValue(componentInfo,CFSTR("name")),CFSTR("RAVET: RAVET MPE Synth"));
        Events events;
        // Retain a Cocoa view across each actual AU disposal; its callbacks and
        // timer run again afterwards. This is the release-plan lifetime case.
        for (int cycle = 0; cycle < 3; ++cycle) {
            AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "create");
            UInt32 size = 0; Boolean writable = false;
            okay(AudioUnitGetPropertyInfo(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, &size, &writable), "parameter list info");
            std::vector<AudioUnitParameterID> ids(size / sizeof(AudioUnitParameterID));
            okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterList, kAudioUnitScope_Global, 0, ids.data(), &size), "parameter list");
            require(!ids.empty(), "product IDs");
            if (!real) require(ids == std::vector<AudioUnitParameterID>({101, 707, 999}), "permanent host IDs");
            const uint32_t gain = real ? ids[0] : 101;
            AudioUnitParameterInfo parameterInfo{}; size = sizeof(parameterInfo);
            okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterInfo, kAudioUnitScope_Global, gain, &parameterInfo, &size), "parameter metadata");
            if (!real) require(parameterInfo.minValue == 0 && parameterInfo.maxValue == 2 && parameterInfo.defaultValue == 1, "physical parameter range");
            if (parameterInfo.cfNameString) CFRelease(parameterInfo.cfNameString);
            if (parameterInfo.unitName) CFRelease(parameterInfo.unitName);
            if (!real) {
                CFArrayRef strings = nullptr; size = sizeof(strings);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterValueStrings, kAudioUnitScope_Global, 999, &strings, &size), "indexed strings");
                require(CFArrayGetCount(strings) == 3 && CFEqual(CFArrayGetValueAtIndex(strings, 1), CFSTR("Second")), "product value strings"); CFRelease(strings);
                AudioUnitParameterValue value = 2;
                AudioUnitParameterStringFromValue request{999, &value, nullptr}; size = sizeof(request);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterStringFromValue, kAudioUnitScope_Global, 0, &request, &size), "value to string");
                require(CFEqual(request.outString, CFSTR("Third")), "product text"); CFRelease(request.outString);
                AudioUnitParameterValueFromString parse{999, CFSTR("Second"), 0}; size = sizeof(parse);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ParameterValueFromString, kAudioUnitScope_Global, 0, &parse, &size), "string to value");
                require(parse.outValue == 1, "product text parsing");
                require(AudioUnitSetParameter(unit, 123456, kAudioUnitScope_Global, 0, 1, 0) != noErr, "unknown parameter rejects");
                require(AudioUnitSetParameter(unit, 101, kAudioUnitScope_Global, 0, NAN, 0) != noErr, "nonfinite rejects");
            }
            AudioStreamBasicDescription format{}; format.mSampleRate = 48000.; format.mFormatID = kAudioFormatLinearPCM;
            format.mFormatFlags = UInt32(kAudioFormatFlagsNativeFloatPacked) | UInt32(kAudioFormatFlagIsNonInterleaved);
            format.mBytesPerPacket = format.mBytesPerFrame = 4; format.mFramesPerPacket = 1; format.mChannelsPerFrame = 2; format.mBitsPerChannel = 32;
            const bool instrument = description.componentType == kAudioUnitType_MusicDevice;
            if (mainInput(unit)) {
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &format, sizeof(format)), "input format");
                AURenderCallbackStruct callback{input, nullptr};
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "input callback");
            }
            okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &format, sizeof(format)), "output format");
            UInt32 maximum = 64;
            okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MaximumFramesPerSlice, kAudioUnitScope_Global, 0, &maximum, sizeof(maximum)), "maximum frames");
            std::vector<MidiRecord> synthOutput;
            if (evidenceSynth && instrument) {
                AUMIDIOutputCallbackStruct callback{synthMidi, &synthOutput};
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MIDIOutputCallback, kAudioUnitScope_Global, 0, &callback, sizeof(callback)), "synth output callback");
            }
            if (!real && description.componentType != kAudioUnitType_Effect) {
                AUMIDIOutputCallbackStruct callback{midi, &events};
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_MIDIOutputCallback, kAudioUnitScope_Global, 0, &callback, sizeof(callback)), "MIDI output callback");
            }
            okay(AudioUnitInitialize(unit), "prepare native product");
            HostCallbackInfo host{}; host.beatAndTempoProc = beat; host.transportStateProc = transport;
            okay(AudioUnitSetProperty(unit, kAudioUnitProperty_HostCallbacks, kAudioUnitScope_Global, 0, &host, sizeof(host)), "host transport callbacks");
            std::array<float, 65> left{}, right{};
            struct Buffers { UInt32 count; AudioBuffer buffers[2]; } buffers{2, {{1, 256, left.data()}, {1, 256, right.data()}}};
            AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
            auto render = [&] {
                left.fill(99); right.fill(99); AudioUnitRenderActionFlags flags = 0;
                okay(AudioUnitRender(unit, &flags, &time, 0, 64, reinterpret_cast<AudioBufferList *>(&buffers)), "native render");
                time.mSampleTime += 64;
                require(left[64] == 99 && right[64] == 99, "buffer tails untouched");
                for (int i = 0; i < 64; ++i) require(std::isfinite(left[i]) && std::isfinite(right[i]), "finite audio");
            };
            render();
            if (!real) {
                okay(AudioUnitSetParameter(unit, 101, kAudioUnitScope_Global, 0, .5, 0), "main cache set");
                CFPropertyListRef saved = nullptr; size = sizeof(saved);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, &size), "save before render");
                okay(AudioUnitSetParameter(unit, 101, kAudioUnitScope_Global, 0, 1, 0), "alternate value");
                const auto malformed = CFDictionaryCreateMutableCopy(nullptr, 0, static_cast<CFDictionaryRef>(saved));
                const UInt8 bad = 0; const auto badData = CFDataCreate(nullptr, &bad, 1);
                CFDictionarySetValue(malformed, CFSTR("RAVET"), badData); CFRelease(badData);
                CFPropertyListRef badState = malformed;
                require(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &badState, sizeof(badState)) != noErr, "malformed envelope rejects");
                CFRelease(malformed);
                AudioUnitParameterValue retainedValue = 0;
                okay(AudioUnitGetParameter(unit, 101, kAudioUnitScope_Global, 0, &retainedValue), "value after malformed state");
                require(retainedValue == 1, "malformed state preserves cache");
                UInt32 bypass = 1;
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_BypassEffect, kAudioUnitScope_Global, 0, &bypass, sizeof(bypass)), "bypass");
                render(); require(left[0] == .25, "bypass dry");
                // Factory presets: listed in product order, loaded by number,
                // reported as the present preset and named in saved state.
                CFArrayRef factory = nullptr; size = sizeof(factory);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_FactoryPresets, kAudioUnitScope_Global, 0, &factory, &size), "factory presets");
                require(CFArrayGetCount(factory) == 2, "two factory presets");
                const auto *half = static_cast<const AUPreset *>(CFArrayGetValueAtIndex(factory, 0));
                const auto *loud = static_cast<const AUPreset *>(CFArrayGetValueAtIndex(factory, 1));
                require(half->presetNumber == 0 && CFEqual(half->presetName, CFSTR("Half")) &&
                    loud->presetNumber == 1 && CFEqual(loud->presetName, CFSTR("Loud")), "factory preset names and numbers");
                AUPreset choose = *loud;
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &choose, sizeof(choose)), "load factory preset 1");
                AudioUnitParameterValue presetValue = 0;
                okay(AudioUnitGetParameter(unit, 101, kAudioUnitScope_Global, 0, &presetValue), "preset gain");
                require(presetValue == 2, "factory preset 1 values");
                size = sizeof(bypass); okay(AudioUnitGetProperty(unit, kAudioUnitProperty_BypassEffect, kAudioUnitScope_Global, 0, &bypass, &size), "preset bypass");
                require(!bypass, "factory preset replaces bypass");
                choose = *half;
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &choose, sizeof(choose)), "load factory preset 0");
                okay(AudioUnitGetParameter(unit, 999, kAudioUnitScope_Global, 0, &presetValue), "preset choice");
                require(presetValue == 2, "factory preset 0 values");
                AUPreset present{}; size = sizeof(present);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &present, &size), "present preset");
                require(present.presetNumber == 0 && CFEqual(present.presetName, CFSTR("Half")), "present preset is the factory preset");
                CFRelease(present.presetName);
                choose.presetNumber = 2;
                require(AudioUnitSetProperty(unit, kAudioUnitProperty_PresentPreset, kAudioUnitScope_Global, 0, &choose, sizeof(choose)) != noErr, "unknown factory preset rejects");
                CFPropertyListRef presetState = nullptr; size = sizeof(presetState);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &presetState, &size), "save after preset");
                require(CFEqual(CFDictionaryGetValue(static_cast<CFDictionaryRef>(presetState), CFSTR("name")), CFSTR("Half")), "saved state names the preset");
                CFRelease(presetState);
                CFRelease(factory);
                render(); require(left[0] == .125, "factory preset reaches the processor");
                // State an earlier version saved under the product's legacy key
                // loads when the RAVET key is absent, and never overrides it.
                {
                    struct { char magic[8]; double values[3]; } old{{'L','E','G','A','C','Y','S','T'}, {.75, 0, 1}};
                    const auto legacyData = CFDataCreate(nullptr, reinterpret_cast<const UInt8 *>(&old), sizeof(old));
                    const auto legacy = CFDictionaryCreateMutableCopy(nullptr, 0, static_cast<CFDictionaryRef>(saved));
                    CFDictionaryRemoveValue(legacy, CFSTR("RAVET"));
                    CFDictionarySetValue(legacy, CFSTR("mockState"), legacyData);
                    CFPropertyListRef legacyState = legacy;
                    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &legacyState, sizeof(legacyState)), "load legacy state");
                    AudioUnitParameterValue legacyValue = 0;
                    okay(AudioUnitGetParameter(unit, 101, kAudioUnitScope_Global, 0, &legacyValue), "legacy gain");
                    require(legacyValue == .75f, "legacy state reaches the product");
                    const auto both = CFDictionaryCreateMutableCopy(nullptr, 0, static_cast<CFDictionaryRef>(saved));
                    CFDictionarySetValue(both, CFSTR("mockState"), legacyData);
                    CFPropertyListRef bothState = both;
                    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &bothState, sizeof(bothState)), "load state with both keys");
                    okay(AudioUnitGetParameter(unit, 101, kAudioUnitScope_Global, 0, &legacyValue), "gain with both keys");
                    require(legacyValue == .5f, "RAVET key wins over the legacy key");
                    CFDictionaryRemoveValue(legacy, CFSTR("mockState"));
                    CFDictionarySetValue(legacy, CFSTR("otherState"), legacyData);
                    require(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &legacyState, sizeof(legacyState)) != noErr, "unknown key rejects");
                    CFRelease(both); CFRelease(legacy); CFRelease(legacyData);
                }
                okay(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &saved, sizeof(saved)), "load envelope"); CFRelease(saved);
                size = sizeof(bypass); okay(AudioUnitGetProperty(unit, kAudioUnitProperty_BypassEffect, kAudioUnitScope_Global, 0, &bypass, &size), "bypass restored");
                require(!bypass, "complete state restores bypass");
                render(); require(left[0] == .125, "state included cached host set before audio");
                AudioUnitParameterEvent scheduled{}; scheduled.scope = kAudioUnitScope_Global; scheduled.parameter = 101;
                scheduled.eventType = kParameterEvent_Immediate; scheduled.eventValues.immediate = {16, 2};
                okay(AudioUnitScheduleParameters(unit, &scheduled, 1), "timed parameter");
                render(); require(left[15] == .125 && left[16] == .5, "sample offset preserved");
                std::array<AudioUnitParameterEvent, 2> invalid{scheduled, scheduled};
                invalid[0].eventValues.immediate = {0, .25}; invalid[1].parameter = 123456;
                require(AudioUnitScheduleParameters(unit, invalid.data(), invalid.size()) != noErr, "late invalid schedule rejects entire list");
                render(); require(left[0] == .5, "failed schedule commits no prefix");
                scheduled.eventType = kParameterEvent_Ramped;
                scheduled.eventValues.ramp = {32, 32, 2, 0};
                okay(AudioUnitScheduleParameters(unit, &scheduled, 1), "ramped parameter");
                render(); require(left[31] == .5 && left[32] == .5 && left[63] == .015625, "ramp samples and offset");
                render(); require(left[0] == 0 && left[63] == 0, "ramp endpoint held in next block");
                scheduled.eventType = kParameterEvent_Immediate;
                okay(AudioUnitAddPropertyListener(unit, kAudioUnitProperty_Latency, property, &events), "latency listener");
                scheduled.parameter = 999; scheduled.eventValues.immediate = {0, 2};
                okay(AudioUnitScheduleParameters(unit, &scheduled, 1), "timing change"); render(); pump(.08);
                Float64 latency = 0, tail = 0; size = sizeof(latency);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_Latency, kAudioUnitScope_Global, 0, &latency, &size), "latency"); size = sizeof(tail);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_TailTime, kAudioUnitScope_Global, 0, &tail, &size), "tail");
                require(latency == .002 && tail == .01 && events.latency > 0, "timing and notification");
                if (description.componentType != kAudioUnitType_Effect) {
                    const auto before = events.midi;
                    okay(MusicDeviceMIDIEvent(unit, 0x90, 60, 100, 7), "MIDI input"); render();
                    // The MIDI 2.0 mock receives this as a MIDI 2.0 event list and echoes
                    // UMP through the event-list callback AudioToolbox installs for a
                    // legacy MIDI output callback; the host still gets 90 3c 64 at 7.
                    require(events.midi == before + 1, "MIDI loopback");
                    // SysEx (every mock declares it) reaches the table as SysEx7
                    // records and comes back as one whole message.
                    const std::vector<uint8_t> identity{0xf0, 0x7e, 0x7f, 0x06, 0x01, 0x02, 0x03, 0x04, 0x05, 0xf7};
                    const auto sysexBefore = events.sysex;
                    okay(MusicDeviceSysEx(unit, identity.data(), UInt32(identity.size())), "SysEx input"); render();
                    require(events.sysex == sysexBefore + 1 && events.sysexBytes == identity, "SysEx loopback");
                }
            }
            if (mpeSynth && instrument) {
                // The expressive note model announces MPE and keeps MIDI 1.
                UInt32 mpe = 0; size = sizeof(mpe);
                okay(AudioUnitGetProperty(unit, kAudioUnitProperty_SupportsMPE, kAudioUnitScope_Global, 0, &mpe, &size), "MPE synth supports MPE");
                SInt32 protocol = 0; size = sizeof(protocol);
                require(mpe == 1 && AudioUnitGetProperty(unit, kAudioUnitProperty_AudioUnitMIDIProtocol, kAudioUnitScope_Global, 0, &protocol, &size) != noErr,
                    "MPE announced, MIDI 1 protocol kept");
                // A note on member channel 2 sounds; member pressure 0 fades it out.
                okay(MusicDeviceMIDIEvent(unit, 0x91, 69, 100, 0), "MPE note"); render();
                float peak = 0; for (int i = 0; i < 64; ++i) peak = std::max(peak, std::fabs(left[i]));
                require(peak > 0, "MPE note audible");
                okay(MusicDeviceMIDIEvent(unit, 0xd1, 0, 0, 0), "MPE member pressure");
                for (int block = 0; block < 4; ++block) render();
                for (int i = 0; i < 64; ++i) require(left[i] == 0 && right[i] == 0, "member pressure 0 silences the voice");
                okay(AudioUnitUninitialize(unit), "MPE synth uninitialize"); okay(AudioComponentInstanceDispose(unit), "MPE synth dispose");
                std::cout << "PASS MPE synth AU: MPE property, member-channel note and pressure, cycle " << cycle << "\n";
                continue;
            }
            if (evidenceSynth && instrument) {
                require(ids == std::vector<AudioUnitParameterID>({1, 2}), "evidence synth controls");
                okay(MusicDeviceMIDIEvent(unit, 0xb0, 1, 64, 0), "synth CC input");
                okay(MusicDeviceMIDIEvent(unit, 0x90, 60, 100, 7), "synth note input");
                okay(MusicDeviceMIDIEvent(unit, 0x80, 60, 0, 15), "synth note off input");
                render();
                const float amplitude = (100.f/127.f)*.25f*(64.f/127.f);
                for (int i=0; i<64; ++i) require(std::fabs(left[i] - (i < 39 ? 0.f : (i%2 ? amplitude : -amplitude))) < 1e-7, "synth exact onset/CC");
                render();
                for (int i=0; i<64; ++i) require(std::fabs(left[i] - (i < 39 ? (i%2 ? amplitude : -amplitude) : 0.f)) < 1e-7, "synth finite tail");
                require(synthOutput.size()==3 && synthOutput[0].offset==0 && synthOutput[0].bytes==std::vector<uint8_t>({0xb0,1,64}) &&
                    synthOutput[1].offset==7 && synthOutput[1].bytes==std::vector<uint8_t>({0x90,60,100}) &&
                    synthOutput[2].offset==15 && synthOutput[2].bytes==std::vector<uint8_t>({0x80,60,0}), "synth MIDI output bytes/offsets");
                Float64 latency=0,tail=0; size=sizeof(latency);
                okay(AudioUnitGetProperty(unit,kAudioUnitProperty_Latency,kAudioUnitScope_Global,0,&latency,&size),"synth latency"); size=sizeof(tail);
                okay(AudioUnitGetProperty(unit,kAudioUnitProperty_TailTime,kAudioUnitScope_Global,0,&tail,&size),"synth tail");
                require(latency==32./48000. && tail==96./48000.,"synth timing");
                const auto notifications=events.latency;
                okay(AudioUnitAddPropertyListener(unit,kAudioUnitProperty_Latency,property,&events),"synth latency listener");
                okay(AudioUnitSetParameter(unit,2,kAudioUnitScope_Global,0,0,0),"synth latency change"); render(); pump(.08);
                size=sizeof(latency); okay(AudioUnitGetProperty(unit,kAudioUnitProperty_Latency,kAudioUnitScope_Global,0,&latency,&size),"new synth latency");
                require(latency==0 && events.latency>notifications,"synth latency notification");
                okay(AudioUnitUninitialize(unit),"synth uninitialize"); okay(AudioComponentInstanceDispose(unit),"synth dispose");
                std::cout << "PASS evidence synth AU: notes/CC, exact delayed audio/tail, MIDI bytes/offsets, latency notification cycle " << cycle << "\n";
                continue;
            }
            AUEventListenerRef listener = nullptr;
            okay(AUEventListenerCreate(event, &events, CFRunLoopGetMain(), kCFRunLoopDefaultMode, 0, 0, &listener), "automation listener");
            for (const auto kind : {kAudioUnitEvent_BeginParameterChangeGesture, kAudioUnitEvent_ParameterValueChange, kAudioUnitEvent_EndParameterChangeGesture}) {
                AudioUnitEvent e{}; e.mEventType = kind; e.mArgument.mParameter = {unit, gain, kAudioUnitScope_Global, 0};
                okay(AUEventListenerAddEventType(listener, &events, &e), "automation event subscription");
            }
            AudioUnitCocoaViewInfo viewInfo{}; size = sizeof(viewInfo);
            okay(AudioUnitGetProperty(unit, kAudioUnitProperty_CocoaUI, kAudioUnitScope_Global, 0, &viewInfo, &size), "Cocoa factory property");
            NSBundle *viewBundle = [NSBundle bundleWithURL:(__bridge NSURL *)viewInfo.mCocoaAUViewBundleLocation];
            require([viewBundle load], "load Cocoa bundle");
            Class cls = NSClassFromString((__bridge NSString *)viewInfo.mCocoaAUViewClass[0]);
            id<AUCocoaUIBase> cocoa = [[cls alloc] init];
            NSView *retained = [cocoa uiViewForAudioUnit:unit withSize:NSMakeSize(320, 180)];
            CFRelease(viewInfo.mCocoaAUViewBundleLocation); CFRelease(viewInfo.mCocoaAUViewClass[0]);
            require(retained, "open native editor"); pump(.15);
            if (!real) require(events.begin >= uint32_t(cycle + 1) && events.value >= uint32_t(cycle + 1) && events.end >= uint32_t(cycle + 1), "ordered editor gestures reach host");
            [retained setFrameSize:NSMakeSize(400, 200)];
            // The mock keeps its 320 x 180 aspect ratio from 160 x 90 up.
            if (!real) require(NSEqualSizes(retained.frame.size, NSMakeSize(356, 200)), "editor keeps its aspect ratio");
            [retained setFrameSize:NSMakeSize(10, 10)];
            if (!real) require(NSEqualSizes(retained.frame.size, NSMakeSize(160, 90)), "editor minimum size");
            [retained setFrameSize:NSMakeSize(400, 200)];
            okay(AUListenerDispose(listener), "listener teardown");
            okay(AudioUnitUninitialize(unit), "deactivate");
            okay(AudioComponentInstanceDispose(unit), "dispose AU with retained view");
            [retained setFrameSize:NSMakeSize(420, 220)]; pump(.1); retained = nil; pump(.05);
        }
        if (!real) {
            // Mono negotiation and worker-thread control calls exercise separate
            // SDK lifecycles. MAIN table calls must still run on AppKit's thread.
            std::atomic<bool> done{false}; std::exception_ptr failure;
            std::thread worker([&] {
                try {
                    AudioUnit unit = nullptr; okay(AudioComponentInstanceNew(component, &unit), "worker create");
                    AudioStreamBasicDescription mono{}; mono.mSampleRate = 48000; mono.mFormatID = kAudioFormatLinearPCM;
                    mono.mFormatFlags = kAudioFormatFlagsNativeFloatPacked; mono.mBytesPerFrame = mono.mBytesPerPacket = 4;
                    mono.mFramesPerPacket = 1; mono.mBitsPerChannel = 32; mono.mChannelsPerFrame = 1;
                    if (mainInput(unit)) {
                        okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Input, 0, &mono, sizeof(mono)), "mono input");
                        AURenderCallbackStruct callback{input, nullptr};
                        okay(AudioUnitSetProperty(unit, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &callback, sizeof(callback)), "mono input callback");
                    }
                    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_StreamFormat, kAudioUnitScope_Output, 0, &mono, sizeof(mono)), "mono output");
                    okay(AudioUnitInitialize(unit), "worker prepare");
                    std::array<float, 64> samples{}; AudioBufferList buffers{1, {{1, 256, samples.data()}}};
                    AudioUnitRenderActionFlags flags = 0; AudioTimeStamp time{}; time.mFlags = kAudioTimeStampSampleTimeValid;
                    okay(AudioUnitRender(unit, &flags, &time, 0, 64, &buffers), "mono render");
                    require(samples[0] == .25f, "mono product audio");
                    CFPropertyListRef state = nullptr; UInt32 size = sizeof(state);
                    okay(AudioUnitGetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &state, &size), "worker save");
                    okay(AudioUnitSetProperty(unit, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &state, sizeof(state)), "worker load"); CFRelease(state);
                    okay(AudioUnitUninitialize(unit), "worker stop"); okay(AudioComponentInstanceDispose(unit), "worker dispose");
                } catch (...) { failure = std::current_exception(); }
                done.store(true, std::memory_order_release);
            });
            while (!done.load(std::memory_order_acquire)) pump(.01);
            worker.join(); if (failure) std::rethrow_exception(failure);
            NSBundle *nativeBundle = [NSBundle bundleWithPath:[NSString stringWithUTF8String:argv[1]]];
            const auto libraries = [[NSFileManager defaultManager] contentsOfDirectoryAtPath:nativeBundle.privateFrameworksPath error:nil];
            require(libraries.count == 1, "one embedded product library");
            void *library = dlopen([[nativeBundle.privateFrameworksPath stringByAppendingPathComponent:libraries[0]] fileSystemRepresentation], RTLD_NOW | RTLD_LOCAL);
            const auto stats = reinterpret_cast<void (*)(uint32_t *)>(dlsym(library, "ravet_au_mock_stats"));
            require(stats, "mock lifecycle evidence");
            uint32_t counts[8]{}; stats(counts);
            require(counts[0] == 0 && counts[1] == 3 && counts[2] == 3 && counts[4] == 0 && counts[5] > 0,
                "balanced view/instance lifetime, main-thread table calls and transported host context");
            const auto idles = counts[3]; pump(.1); stats(counts); require(counts[3] == idles, "no retired editor timer calls");
            if (description.componentSubType == 0x52765431) processorChangeContracts(component);
            if (description.componentSubType == 0x52765331) sidechainContracts(component, stats);
            if (description.componentSubType == 0x52764331 || description.componentSubType == 0x52764e31)
                inputlessContracts(component, stats, true);
            if (description.componentSubType == 0x52764731) inputlessContracts(component, stats, false);
            if (description.componentSubType == 0x52764f31) stemsContracts(component, stats, 64);
            if (description.componentSubType == 0x52764f34) stemsContracts(component, stats, 44);
            if (description.componentSubType == 0x52763231) {
                const auto umps = reinterpret_cast<uint32_t (*)(RavetNativeEventV1 *)>(dlsym(library, "ravet_au_mock_umps"));
                require(umps, "mock UMP evidence");
                const auto noteOutput = reinterpret_cast<uint32_t (*)()>(dlsym(library, "ravet_au_mock_note_output"));
                require(noteOutput, "mock note output evidence");
                midi2Contracts(component, umps, noteOutput);
            }
        }
        std::cout << "PASS generic AUv2 " << (real ? "product metadata/render (instrument MIDI/timing or effect editor lifetime)" :
            "mock metadata/stereo+mono/state/schedules/timing/transport/MIDI/editor lifetime/MAIN dispatch") << " (3 lifecycle cycles)\n";
        CFRelease(bundle); return 0;
    } catch (const std::exception &error) { std::cerr << "FAIL " << error.what() << '\n'; return 1; } }
}
