// In-process contracts for the generic AUv3 adapter (adapters/auv3). Loads the
// adapter dylib from a built app extension, registers its AUAudioUnit subclass
// inside this process only, and drives it directly (internal render block),
// through the framework's render block and scheduling blocks, and through the
// AUv2 bridge (AudioComponentInstanceNew). Nothing is installed or registered
// with the system.
//
//   ravet_auv3_contracts <path/to/Product.appex>        mock products
//   ravet_auv3_contracts <path/to/Product.appex> real   any product
#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <AudioToolbox/AUAudioUnitImplementation.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudioKit/CoreAudioKit.h>
#import <CoreMIDI/CoreMIDI.h>
#include "RavetPlugin.h"
#include <array>
#include <cmath>
#include <cstring>
#include <dlfcn.h>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>

static void require(bool condition, const std::string &message) {
    if (!condition) throw std::runtime_error(message);
}
static void pump(double seconds) { [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:seconds]]; }
static void stats(uint32_t *out) {
    auto f = reinterpret_cast<void (*)(uint32_t *)>(dlsym(RTLD_DEFAULT, "ravet_au_mock_stats"));
    require(f != nullptr, "mock stats symbol");
    f(out);
}
static uint32_t mockUmps(RavetNativeEventV1 *out) {
    return reinterpret_cast<uint32_t (*)(RavetNativeEventV1 *)>(dlsym(RTLD_DEFAULT, "ravet_au_mock_umps"))(out);
}
static uint32_t mockNoteOutput() {
    return reinterpret_cast<uint32_t (*)()>(dlsym(RTLD_DEFAULT, "ravet_au_mock_note_output"))();
}

// Output buffers for one bus, with a guard region to check untouched tails.
struct Output {
    std::vector<std::vector<float>> channels;
    std::vector<uint64_t> words;
    AudioBufferList *list(uint32_t count, uint32_t frames) {
        channels.assign(count, std::vector<float>(frames + 8, 99.f));
        words.assign((offsetof(AudioBufferList, mBuffers) + count * sizeof(AudioBuffer) + 7) / 8, 0);
        auto *l = reinterpret_cast<AudioBufferList *>(words.data());
        l->mNumberBuffers = count;
        for (uint32_t c = 0; c < count; ++c) l->mBuffers[c] = {1, UInt32(frames * sizeof(float)), channels[c].data()};
        return l;
    }
};
// Input: bus 0 channel 0 = .25, other channels -.5; auxiliary buses .5.
static AURenderPullInputBlock constantInput(bool failAuxiliary = false) {
    return ^AUAudioUnitStatus(AudioUnitRenderActionFlags *, const AudioTimeStamp *, AUAudioFrameCount frames, NSInteger bus, AudioBufferList *list) {
        if (bus && failAuxiliary) return kAudioUnitErr_NoConnection;
        for (UInt32 c = 0; c < list->mNumberBuffers; ++c)
            std::fill_n(static_cast<float *>(list->mBuffers[c].mData), frames, bus ? .5f : (c ? -.5f : .25f));
        return noErr;
    };
}
static AUAudioUnitStatus render(AUInternalRenderBlock block, Output &out, uint32_t channels, uint32_t frames, double time,
                                const AURenderEvent *events = nullptr, NSInteger bus = 0, AURenderPullInputBlock pull = nil) {
    AudioTimeStamp stamp{}; stamp.mSampleTime = time; stamp.mFlags = kAudioTimeStampSampleTimeValid;
    AudioUnitRenderActionFlags flags = 0;
    return block(&flags, &stamp, frames, bus, out.list(channels, frames), events, pull ?: constantInput());
}
static bool near(float a, float b, float tolerance = 1e-6f) { return std::fabs(a - b) <= tolerance; }

@interface Watcher : NSObject
@property NSUInteger latencyChanges;
@end
@implementation Watcher
- (void)observeValueForKeyPath:(NSString *)path ofObject:(id)object change:(NSDictionary *)change context:(void *)context {
    (void)object; (void)change; (void)context;
    if ([path isEqual:@"latency"]) ++self.latencyChanges;
}
@end

struct Context {
    Class unitClass, viewClass;
    AudioComponentDescription description;
    std::string name, subtype;
    bool editor;
};

static AUAudioUnit *create(const Context &context) {
    NSError *error = nil;
    AUAudioUnit *unit = [[context.unitClass alloc] initWithComponentDescription:context.description options:0 error:&error];
    require(unit != nil, "create: " + std::string(error.description.UTF8String ?: ""));
    return unit;
}
static void allocate(AUAudioUnit *unit, uint32_t frames = 512) {
    NSError *error = nil;
    unit.maximumFramesToRender = frames;
    for (AUAudioUnitBus *bus in unit.outputBusses) [bus setFormat:[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:bus.format.channelCount] error:nil];
    for (AUAudioUnitBus *bus in unit.inputBusses)
        if (bus.format.channelCount <= 2) [bus setFormat:[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:bus.format.channelCount] error:nil];
    const bool ok = [unit allocateRenderResourcesAndReturnError:&error];
    require(ok, "allocate: " + std::string(error.description.UTF8String ?: ""));
}

static void effectContracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    // Parameters: the table's IDs, ranges, value strings and text.
    require(unit.parameterTree.allParameters.count == 3, "three parameters");
    AUParameter *gain = [unit.parameterTree parameterWithAddress:101], *bypass = [unit.parameterTree parameterWithAddress:707],
        *choice = [unit.parameterTree parameterWithAddress:999];
    require(gain && bypass && choice, "parameter addresses are host IDs");
    require(gain.maxValue == 2 && gain.value == 1 && [gain.identifier isEqual:@"gain"], "gain metadata");
    require([choice.valueStrings isEqual:(@[@"First", @"Second", @"Third"])], "indexed value strings");
    require([[gain stringFromValue:nullptr] isEqual:@"1.000"], "text from the table");
    require(unit.inputBusses.count == 1 && unit.outputBusses.count == 1, "one bus each way");
    require([unit.channelCapabilities isEqual:(@[@2, @2, @1, @1])], "channel capabilities from layouts");
    NSError *error = nil;
    require(![unit.outputBusses[0] setFormat:[[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:48000
        channels:2 interleaved:YES] error:&error], "interleaved stereo refused");
    AVAudioChannelLayout *three = [[AVAudioChannelLayout alloc] initWithLayoutTag:kAudioChannelLayoutTag_DiscreteInOrder | 3];
    require(![unit.outputBusses[0] setFormat:[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channelLayout:three] error:&error],
            "undeclared channel count refused");
    Watcher *watcher = [Watcher new];
    [unit addObserver:watcher forKeyPath:@"latency" options:0 context:nullptr];
    __block uint32_t transportBefore[8]{}; stats(transportBefore);
    unit.musicalContextBlock = ^BOOL(double *tempo, double *, NSInteger *, double *beat, NSInteger *, double *) {
        if (tempo) *tempo = 123;
        if (beat) *beat = 5;
        return YES;
    };
    unit.transportStateBlock = ^BOOL(AUHostTransportStateFlags *flags, double *samples, double *, double *) {
        if (flags) *flags = AUHostTransportStateMoving;
        if (samples) *samples = std::nextafter(456., 1e300); // REAPER-style residue
        return YES;
    };
    allocate(unit);
    auto block = unit.internalRenderBlock;
    Output out;
    require(render(block, out, 2, 512, 0) == noErr, "render");
    require(near(out.channels[0][0], .25f) && near(out.channels[1][511], -.5f), "unity gain");
    require(out.channels[0][512] == 99 && out.channels[1][512] == 99, "untouched tails");
    uint32_t after[8]{}; stats(after);
    require(after[5] == transportBefore[5] + 1, "transport: tempo, beat and the whole sample 456 reached the product");
    // Host-side change through the tree reaches the next block.
    gain.value = .5;
    require(render(block, out, 2, 512, 512) == noErr && near(out.channels[0][0], .125f), "tree change");
    // Render-block automation at a sample offset.
    AURenderEvent automated{};
    automated.parameter.eventType = AURenderEventParameter;
    automated.parameter.eventSampleTime = 1024 + 16; automated.parameter.parameterAddress = 101; automated.parameter.value = 2;
    require(render(block, out, 2, 512, 1024, &automated) == noErr, "automated render");
    require(near(out.channels[0][15], .125f) && near(out.channels[0][16], .5f), "sample-accurate automation at offset 16");
    pump(.1);
    require(near(gain.value, 2), "automation published to the tree from the cache");
    // A ramp from 2 to 0 over 1024 samples, carried across two blocks.
    AURenderEvent ramp{};
    ramp.parameter.eventType = AURenderEventParameterRamp;
    ramp.parameter.eventSampleTime = 1536; ramp.parameter.parameterAddress = 101; ramp.parameter.value = 0;
    ramp.parameter.rampDurationSampleFrames = 1024;
    require(render(block, out, 2, 512, 1536, &ramp) == noErr, "ramp render 1");
    require(near(out.channels[0][0], .25f * 2 * 1023 / 1024, 1e-5f) && near(out.channels[0][511], .25f, 1e-5f), "ramp first half");
    require(render(block, out, 2, 512, 2048) == noErr, "ramp render 2");
    require(near(out.channels[0][255], .25f * 2 * 256 / 1024, 1e-5f) && out.channels[0][511] == 0, "ramp continues to its target");
    // Framework path: scheduleParameterBlock with the renderBlock.
    AUScheduleParameterBlock schedule = unit.scheduleParameterBlock;
    schedule(AUEventSampleTimeImmediate + 8, 0, 101, 1);
    AudioTimeStamp stamp{}; stamp.mSampleTime = 2560; stamp.mFlags = kAudioTimeStampSampleTimeValid;
    AudioUnitRenderActionFlags flags = 0;
    require(unit.renderBlock(&flags, &stamp, 512, 0, out.list(2, 512), constantInput()) == noErr, "framework render");
    require(out.channels[0][7] == 0 && near(out.channels[0][8], .25f), "scheduled parameter at offset 8");
    // Latency: the choice parameter sets 48 samples per step.
    choice.value = 2;
    require(render(block, out, 2, 512, 3072) == noErr, "render after choice");
    require(near(unit.latency, 96.0 / 48000), "latency from the table");
    pump(.2);
    require(watcher.latencyChanges >= 1, "latency KVO notification");
    require(near(unit.tailTime, 480.0 / 48000), "tail from the table");
    // Bypass maps to the bypass parameter.
    gain.value = .5;
    unit.shouldBypassEffect = YES;
    require(bypass.value == 1, "bypass parameter follows shouldBypassEffect");
    require(render(block, out, 2, 512, 3584) == noErr && near(out.channels[0][0], .25f), "bypass renders dry (mock)");
    unit.shouldBypassEffect = NO;
    require(!unit.shouldBypassEffect && bypass.value == 0, "bypass off");
    // State: the table's envelope, with identity keys.
    gain.value = 1.5;
    NSDictionary *saved = unit.fullState;
    require([saved[@"RAVET"] isKindOfClass:NSData.class] && [saved[@"subtype"] intValue] == int32_t(context.description.componentSubType),
            "state dictionary");
    gain.value = .25; choice.value = 0;
    __block NSUInteger observed = 0;
    AUParameterObserverToken token = [unit.parameterTree tokenByAddingParameterObserver:^(AUParameterAddress address, AUValue) {
        if (address == 101) ++observed;
    }];
    unit.fullState = saved;
    require(near(gain.value, 1.5f) && choice.value == 2, "state restored");
    pump(.1);
    require(observed >= 1, "observers refreshed after recall");
    [unit.parameterTree removeParameterObserver:token];
    NSMutableDictionary *foreign = [saved mutableCopy];
    foreign[@"subtype"] = @(int32_t('XXXX'));
    gain.value = .75;
    unit.fullState = foreign;
    require(near(gain.value, .75f), "state of another identity ignored");
    unit.fullStateForDocument = saved;
    require(near(gain.value, 1.5f), "document state");
    [unit deallocateRenderResources];
    [unit removeObserver:watcher forKeyPath:@"latency"];
}

// Decision 0312: automation of gain to 1.75 makes the mock processor set .5
// itself. The tree reads the value at once; observers get one touch, value
// and release gesture on the next timer tick.
static void processorChangeContracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    allocate(unit);
    __block uint32_t touch = 0, value = 0, release = 0; __block AUValue last = 0;
    AUParameterAutomationObserver observer = ^(NSInteger count, const AUParameterAutomationEvent *events) {
        for (NSInteger i = 0; i < count; ++i) {
            if (events[i].address != 101) continue;
            if (events[i].eventType == AUParameterAutomationEventTypeTouch) ++touch;
            if (events[i].eventType == AUParameterAutomationEventTypeValue) { ++value; last = events[i].value; }
            if (events[i].eventType == AUParameterAutomationEventTypeRelease) ++release;
        }
    };
    AUParameterObserverToken token = [unit.parameterTree tokenByAddingParameterAutomationObserver:observer];
    AURenderEvent automated{};
    automated.parameter.eventType = AURenderEventParameter;
    automated.parameter.eventSampleTime = 4; automated.parameter.parameterAddress = 101; automated.parameter.value = 1.75f;
    Output out;
    require(render(unit.internalRenderBlock, out, 2, 64, 0, &automated) == noErr, "processor change render");
    require(near([unit.parameterTree parameterWithAddress:101].value, .5f), "the tree reads the processor's value");
    pump(.15);
    require(touch == 1 && value >= 1 && release == 1 && near(last, .5f), "one processor gesture: touch, value, release");
    require(render(unit.internalRenderBlock, out, 2, 64, 64) == noErr, "render after the change");
    pump(.1);
    require(touch == 1 && release == 1, "a change is reported once");
    [unit.parameterTree removeParameterObserver:token];
    [unit deallocateRenderResources];
    std::cout << "PASS processor parameter change: cached value, one touch/value/release gesture\n";
}

static void midiContracts(const Context &context, bool instrument) {
    AUAudioUnit *unit = create(context);
    require(unit.musicDeviceOrEffect && unit.virtualMIDICableCount == 1, "MIDI input");
    require([unit.MIDIOutputNames count] == 1, "MIDI output name");
    require(!unit.supportsMPE, "MIDI 1 products do not claim MPE");
    if (instrument) require(unit.inputBusses.count == 0 && [unit.channelCapabilities isEqual:(@[@0, @2, @0, @1])], "instrument buses");
    __block std::vector<std::pair<AUEventSampleTime, std::vector<uint8_t>>> sent;
    unit.MIDIOutputEventBlock = ^OSStatus(AUEventSampleTime time, uint8_t cable, NSInteger length, const uint8_t *bytes) {
        (void)cable; sent.push_back({time, std::vector<uint8_t>(bytes, bytes + length)}); return noErr;
    };
    allocate(unit);
    auto block = unit.internalRenderBlock;
    Output out;
    AURenderEvent note{};
    note.MIDI.eventType = AURenderEventMIDI; note.MIDI.eventSampleTime = 1000 + 7; note.MIDI.length = 3;
    note.MIDI.data[0] = 0x90; note.MIDI.data[1] = 60; note.MIDI.data[2] = 100;
    require(render(block, out, 2, 512, 1000, &note) == noErr, "render with note");
    require(sent.size() == 1 && sent[0].first == 1007 && (sent[0].second == std::vector<uint8_t>{0x90, 60, 100}), "MIDI echo at offset 7");
    if (instrument) require(near(out.channels[0][0], .25f), "instrument audio");
    // SysEx: a ten-byte message in one AURenderEventMIDISysEx event.
    const uint8_t message[10] = {0xf0, 0x7d, 1, 2, 3, 4, 5, 6, 7, 0xf7};
    alignas(AURenderEvent) uint8_t storage[sizeof(AURenderEvent) + 16]{};
    auto *sysex = reinterpret_cast<AURenderEvent *>(storage);
    sysex->MIDI.eventType = AURenderEventMIDISysEx; sysex->MIDI.eventSampleTime = 1512; sysex->MIDI.length = 10;
    std::memcpy(sysex->MIDI.data, message, 10);
    sent.clear();
    require(render(block, out, 2, 512, 1512, sysex) == noErr, "render with SysEx");
    require(sent.size() == 1 && sent[0].second == std::vector<uint8_t>(message, message + 10), "SysEx returned whole");
    // Framework path: scheduleMIDIEventBlock with the renderBlock.
    sent.clear();
    const uint8_t off[3] = {0x80, 60, 0};
    unit.scheduleMIDIEventBlock(AUEventSampleTimeImmediate + 5, 0, 3, off);
    AudioTimeStamp stamp{}; stamp.mSampleTime = 2024; stamp.mFlags = kAudioTimeStampSampleTimeValid;
    AudioUnitRenderActionFlags flags = 0;
    require(unit.renderBlock(&flags, &stamp, 512, 0, out.list(2, 512), constantInput()) == noErr, "framework render");
    require(sent.size() == 1 && sent[0].first == 2029 && sent[0].second[0] == 0x80, "scheduled MIDI at offset 5");
    [unit deallocateRenderResources];

    // A host that sets only an event-list block gets MIDI 1.0 UMP.
    AUAudioUnit *listed = create(context);
    __block std::vector<uint32_t> words;
    __block MIDIProtocolID protocol = kMIDIProtocol_2_0;
    listed.MIDIOutputEventListBlock = ^OSStatus(AUEventSampleTime, uint8_t, const MIDIEventList *list) {
        protocol = list->protocol;
        const MIDIEventPacket *packet = &list->packet[0];
        for (UInt32 i = 0; i < list->numPackets; ++i, packet = MIDIEventPacketNext(packet))
            words.insert(words.end(), packet->words, packet->words + packet->wordCount);
        return noErr;
    };
    allocate(listed);
    require(render(listed.internalRenderBlock, out, 2, 512, 1000, &note) == noErr, "render with note (list only)");
    require(protocol == kMIDIProtocol_1_0 && words == std::vector<uint32_t>{0x20903c64}, "MIDI 1.0 UMP to an event-list-only host");
    [listed deallocateRenderResources];

    // The AUv2 bridge: MusicDeviceMIDIEvent, MusicDeviceSysEx and the MIDI
    // output callback, as auval and AUv2 hosts use them.
    AudioComponent component = AudioComponentFindNext(nullptr, &context.description);
    require(component != nullptr, "registered component");
    AudioUnit au = nullptr;
    require(AudioComponentInstanceNew(component, &au) == noErr, "AUv2 bridge instance");
    struct Received { std::vector<std::vector<uint8_t>> packets; } received;
    AUMIDIOutputCallbackStruct callback{[](void *data, const AudioTimeStamp *, UInt32, const MIDIPacketList *list) -> OSStatus {
        auto &r = *static_cast<Received *>(data);
        const MIDIPacket *packet = &list->packet[0];
        for (UInt32 i = 0; i < list->numPackets; ++i, packet = MIDIPacketNext(packet))
            r.packets.emplace_back(packet->data, packet->data + packet->length);
        return noErr;
    }, &received};
    require(AudioUnitSetProperty(au, kAudioUnitProperty_MIDIOutputCallback, kAudioUnitScope_Global, 0, &callback, sizeof(callback)) == noErr,
            "bridge MIDI output callback");
    if (!instrument) {
        AURenderCallbackStruct input{[](void *, AudioUnitRenderActionFlags *, const AudioTimeStamp *, UInt32, UInt32 frames, AudioBufferList *list) -> OSStatus {
            for (UInt32 c = 0; c < list->mNumberBuffers; ++c) std::fill_n(static_cast<float *>(list->mBuffers[c].mData), frames, .25f);
            return noErr;
        }, nullptr};
        require(AudioUnitSetProperty(au, kAudioUnitProperty_SetRenderCallback, kAudioUnitScope_Input, 0, &input, sizeof(input)) == noErr, "bridge input");
    }
    require(AudioUnitInitialize(au) == noErr, "bridge initialize");
    require(MusicDeviceMIDIEvent(au, 0x90, 64, 90, 0) == noErr, "bridge MIDI event");
    require(MusicDeviceSysEx(au, message, 10) == noErr, "bridge SysEx");
    Output bridged;
    AudioTimeStamp time{}; time.mSampleTime = 0; time.mFlags = kAudioTimeStampSampleTimeValid;
    AudioUnitRenderActionFlags bridgeFlags = 0;
    require(AudioUnitRender(au, &bridgeFlags, &time, 0, 512, bridged.list(2, 512)) == noErr, "bridge render");
    require(near(bridged.channels[0][0], .25f), "bridge audio");
    bool note64 = false, whole = false;
    for (const auto &p : received.packets) {
        note64 |= p.size() >= 3 && p[0] == 0x90 && p[1] == 64 && p[2] == 90;
        whole |= p == std::vector<uint8_t>(message, message + 10);
    }
    require(note64 && whole, "bridge MIDI and SysEx output");
    CFPropertyListRef classInfo = nullptr; UInt32 size = sizeof(classInfo);
    require(AudioUnitGetProperty(au, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &classInfo, &size) == noErr && classInfo, "bridge ClassInfo");
    require(AudioUnitSetProperty(au, kAudioUnitProperty_ClassInfo, kAudioUnitScope_Global, 0, &classInfo, sizeof(classInfo)) == noErr, "bridge ClassInfo restore");
    CFRelease(classInfo);
    AudioUnitUninitialize(au);
    AudioComponentInstanceDispose(au);
}

static void midi2Contracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    require(unit.supportsMPE, "MPE property for a MIDI 2.0 product");
    require(unit.AudioUnitMIDIProtocol == kMIDIProtocol_2_0, "asks for MIDI 2.0");
    __block std::vector<std::pair<AUEventSampleTime, std::vector<uint32_t>>> lists;
    unit.MIDIOutputEventListBlock = ^OSStatus(AUEventSampleTime time, uint8_t, const MIDIEventList *list) {
        const MIDIEventPacket *packet = &list->packet[0];
        for (UInt32 i = 0; i < list->numPackets; ++i, packet = MIDIEventPacketNext(packet))
            lists.push_back({time, std::vector<uint32_t>(packet->words, packet->words + packet->wordCount)});
        return noErr;
    };
    allocate(unit);
    require(mockNoteOutput() == RAVET_PLUGIN_NOTE_OUTPUT_UMP, "UMP output selected with an event-list block");
    RavetNativeEventV1 umps[8]{};
    const uint32_t before = mockUmps(umps);
    alignas(AURenderEvent) uint8_t storage[sizeof(AURenderEvent) + 64]{};
    auto *event = reinterpret_cast<AURenderEvent *>(storage);
    event->MIDIEventsList.eventType = AURenderEventMIDIEventList; event->MIDIEventsList.eventSampleTime = 3;
    MIDIEventPacket *packet = MIDIEventListInit(&event->MIDIEventsList.eventList, kMIDIProtocol_2_0);
    const uint32_t noteOn[2] = {0x40903c00, 0xc9240000};
    packet = MIDIEventListAdd(&event->MIDIEventsList.eventList, 64 + sizeof(MIDIEventList), packet, 0, 2, noteOn);
    require(packet != nullptr, "event list");
    Output out;
    require(render(unit.internalRenderBlock, out, 2, 512, 0, event) == noErr, "render with event list");
    const uint32_t count = mockUmps(umps);
    require(count == before + 1 && umps[before].words[0] == noteOn[0] && umps[before].words[1] == noteOn[1] && umps[before].offset == 3,
            "UMP reached the product at offset 3");
    require(lists.size() == 1 && lists[0].first == 3 && lists[0].second == std::vector<uint32_t>(noteOn, noteOn + 2),
            "UMP returned as a MIDI 2.0 event list at offset 3");
    // Legacy MIDI scheduled by a host arrives translated to MIDI 2.0 UMP.
    const uint8_t on[3] = {0x90, 60, 100};
    unit.scheduleMIDIEventBlock(AUEventSampleTimeImmediate, 0, 3, on);
    AudioTimeStamp stamp{}; stamp.mSampleTime = 512; stamp.mFlags = kAudioTimeStampSampleTimeValid;
    AudioUnitRenderActionFlags flags = 0;
    require(unit.renderBlock(&flags, &stamp, 512, 0, out.list(2, 512), constantInput()) == noErr, "framework render");
    const uint32_t translated = mockUmps(umps);
    require(translated == count + 1 && umps[count].words[0] >> 28 == 4 && (umps[count].words[0] >> 16 & 0xff) == 0x90,
            "legacy note-on delivered as a MIDI 2.0 note-on");
    std::cout << "framework translation of a MIDI 1 note-on (velocity 100): " << std::hex << umps[count].words[0] << ' '
              << umps[count].words[1] << std::dec << '\n';
    [unit deallocateRenderResources];
}

static void stemsContracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    require(unit.outputBusses.count == 65 && [unit.outputBusses[64].name isEqual:@"Out 64"], "65 output buses, named");
    allocate(unit);
    auto block = unit.internalRenderBlock;
    Output main, stem;
    require(render(block, main, 2, 256, 0, nullptr, 0) == noErr && near(main.channels[0][0], .25f), "main bus");
    require(render(block, stem, 2, 256, 0, nullptr, 5) == noErr && near(stem.channels[1][255], 5.f / 32), "stem 5 from the same cycle");
    require(render(block, stem, 2, 256, 0, nullptr, 64) == noErr && near(stem.channels[0][0], 64.f / 32), "stem 64 from the same cycle");
    [unit deallocateRenderResources];
}

static void sidechainContracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    require(unit.inputBusses.count == 3 && unit.outputBusses.count == 3, "auxiliary buses as AU buses");
    require([unit.inputBusses[1].name isEqual:@"Sidechain"] && unit.inputBusses[1].format.channelCount == 1, "sidechain bus");
    allocate(unit);
    auto block = unit.internalRenderBlock;
    Output main, aux, duplex;
    require(render(block, main, 2, 128, 0, nullptr, 0) == noErr, "render main");
    require(render(block, aux, 2, 128, 0, nullptr, 1) == noErr, "render aux");
    require(render(block, duplex, 1, 128, 0, nullptr, 2) == noErr, "render duplex");
    require(near(aux.channels[0][0], .625f) && near(aux.channels[1][0], .75f) && near(duplex.channels[0][0], .9375f), "auxiliary routing");
    require(render(block, main, 2, 128, 128, nullptr, 0, constantInput(true)) == noErr, "render without sidechain");
    require(render(block, aux, 2, 128, 128, nullptr, 1, constantInput(true)) == noErr && near(aux.channels[0][0], .125f),
            "unconnected sidechain is silent");
    [unit deallocateRenderResources];
}

static void editorContracts(const Context &context) {
    uint32_t before[8]{}; stats(before);
    @autoreleasepool {
        AUViewController<AUAudioUnitFactory> *controller = [[context.viewClass alloc] initWithNibName:nil bundle:nil];
        NSError *error = nil;
        AUAudioUnit *unit = [controller createAudioUnitWithComponentDescription:context.description error:&error];
        require(unit != nil, "factory creates the unit");
        __block uint32_t touch = 0, value = 0, release = 0;
        AUParameterAutomationObserver observer = ^(NSInteger count, const AUParameterAutomationEvent *events) {
            for (NSInteger i = 0; i < count; ++i) {
                if (events[i].eventType == AUParameterAutomationEventTypeTouch) ++touch;
                if (events[i].eventType == AUParameterAutomationEventTypeValue) ++value;
                if (events[i].eventType == AUParameterAutomationEventTypeRelease) ++release;
            }
        };
        AUParameterObserverToken token = [unit.parameterTree tokenByAddingParameterAutomationObserver:observer];
        NSView *view = controller.view;
        require(NSEqualSizes(view.frame.size, NSMakeSize(320, 180)), "editor size from the table");
        // A host size off the 320 x 180 aspect ratio, or below the minimum,
        // asks the host for the fitted size (decision 0313).
        [view setFrameSize:NSMakeSize(400, 200)]; [controller viewDidLayout];
        require(NSEqualSizes(controller.preferredContentSize, NSMakeSize(356, 200)), "editor keeps its aspect ratio");
        [view setFrameSize:NSMakeSize(10, 10)]; [controller viewDidLayout];
        require(NSEqualSizes(controller.preferredContentSize, NSMakeSize(160, 90)), "editor minimum size");
        [view setFrameSize:NSMakeSize(320, 180)]; [controller viewDidLayout];
        uint32_t opened[8]{}; stats(opened);
        require(opened[1] == before[1] + 1, "editor opened in the view");
        pump(.3);
        uint32_t idle[8]{}; stats(idle);
        require(idle[3] > before[3], "editor idle on the main run loop");
        require(touch == 1 && value >= 1 && release == 1, "editor edits reported as touch, value and release");
        require(near([unit.parameterTree parameterWithAddress:101].value, 1.25f), "edited value");
        [unit.parameterTree removeParameterObserver:token];
    }
    pump(.1);
    uint32_t after[8]{}; stats(after);
    require(after[2] == before[2] + 1, "editor closed with its controller");
}

static Context load(const std::string &appex) {
    NSString *path = @(appex.c_str());
    NSDictionary *info = [NSDictionary dictionaryWithContentsOfFile:[path stringByAppendingPathComponent:@"Contents/Info.plist"]];
    NSDictionary *component = info[@"NSExtension"][@"NSExtensionAttributes"][@"AudioComponents"][0];
    require(component != nil, "AudioComponents in the extension's Info.plist");
    NSString *frameworks = [path stringByAppendingPathComponent:@"Contents/Frameworks"];
    NSString *adapter = nil;
    for (NSString *file in [NSFileManager.defaultManager contentsOfDirectoryAtPath:frameworks error:nil])
        if ([file hasPrefix:@"libravet_auv3_"]) adapter = [frameworks stringByAppendingPathComponent:file];
    require(adapter != nil, "adapter dylib in the extension");
    void *library = dlopen(adapter.fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL);
    if (!library) throw std::runtime_error(std::string("dlopen: ") + dlerror());
    auto unitClass = reinterpret_cast<Class (*)()>(dlsym(library, "ravet_auv3_unit_class"));
    auto viewClass = reinterpret_cast<Class (*)()>(dlsym(library, "ravet_auv3_view_controller_class"));
    require(unitClass && viewClass, "adapter entry points");
    auto code = [](NSString *s) {
        const char *c = s.UTF8String;
        return (uint32_t(uint8_t(c[0])) << 24) | (uint32_t(uint8_t(c[1])) << 16) | (uint32_t(uint8_t(c[2])) << 8) | uint8_t(c[3]);
    };
    Context context{unitClass(), viewClass(), {code(component[@"type"]), code(component[@"subtype"]), code(component[@"manufacturer"]), 0, 0},
                    [component[@"name"] UTF8String], [component[@"subtype"] UTF8String],
                    [info[@"NSExtension"][@"NSExtensionPointIdentifier"] isEqual:@"com.apple.AudioUnit-UI"]};
    [AUAudioUnit registerSubclass:context.unitClass asComponentDescription:context.description
                             name:component[@"name"] version:[component[@"version"] unsignedIntValue]];
    return context;
}

// Any product: render, state round trip, the editor if declared, MPE flag.
static void realContracts(const Context &context) {
    AUAudioUnit *unit = create(context);
    std::cout << "inputs " << unit.inputBusses.count << ", outputs " << unit.outputBusses.count << ", parameters "
              << unit.parameterTree.allParameters.count << ", MPE " << bool(unit.supportsMPE) << ", MIDI 2.0 "
              << (unit.AudioUnitMIDIProtocol == kMIDIProtocol_2_0) << '\n';
    __block uint32_t midi = 0;
    if (unit.musicDeviceOrEffect)
        unit.MIDIOutputEventBlock = ^OSStatus(AUEventSampleTime, uint8_t, NSInteger, const uint8_t *) { ++midi; return noErr; };
    allocate(unit);
    Output out;
    const uint32_t channels = unit.outputBusses[0].format.channelCount;
    // f64 fixture: an input far below f32 resolution relative to 1 survives
    // (x + 1) - 1 only when the product computes in f64.
    if (unit.inputBusses.count && [unit.parameterTree parameterWithAddress:0x6636] != nil) {
        AURenderPullInputBlock tiny = ^AUAudioUnitStatus(AudioUnitRenderActionFlags *, const AudioTimeStamp *, AUAudioFrameCount frames, NSInteger, AudioBufferList *list) {
            for (UInt32 c = 0; c < list->mNumberBuffers; ++c) std::fill_n(static_cast<float *>(list->mBuffers[c].mData), frames, 1e-9f);
            return noErr;
        };
        require(render(unit.internalRenderBlock, out, channels, 512, 0, nullptr, 0, tiny) == noErr, "f64 render");
        std::cout << "f64 fixture output " << out.channels[0][0] << " for input 1e-9 through (x + 1) - 1\n";
        require(near(out.channels[0][0], 1e-9f, 1e-12f), "product processed in f64 behind f32 buffers");
    }
    AURenderEvent note{};
    note.MIDI.eventType = AURenderEventMIDI; note.MIDI.eventSampleTime = 512; note.MIDI.length = 3;
    note.MIDI.data[0] = 0x90; note.MIDI.data[1] = 60; note.MIDI.data[2] = 100;
    float peak = 0;
    for (int i = 1; i <= 20; ++i) {
        require(render(unit.internalRenderBlock, out, channels, 512, 512.0 * i, i == 1 && unit.musicDeviceOrEffect ? &note : nullptr) == noErr, "render");
        for (const auto &c : out.channels) for (size_t k = 0; k < 512; ++k) peak = std::max(peak, std::fabs(c[k]));
    }
    std::cout << "peak over 20 blocks " << peak << ", MIDI output events " << midi << ", latency " << unit.latency
              << " s, tail " << unit.tailTime << " s\n";
    if (unit.musicDeviceOrEffect && !unit.inputBusses.count) require(peak > 0, "instrument sounds after a note-on");
    NSDictionary *state = unit.fullState;
    require([state[@"RAVET"] length] > 0, "state envelope");
    AUAudioUnit *other = create(context);
    for (AUParameter *p in unit.parameterTree.allParameters)
        if (p.flags & kAudioUnitParameterFlag_IsWritable) p.value = p.minValue + (p.maxValue - p.minValue) * .25f;
    NSDictionary *changed = unit.fullState;
    other.fullState = changed;
    for (AUParameter *p in unit.parameterTree.allParameters)
        require(near([other.parameterTree parameterWithAddress:p.address].value, p.value, 1e-4f), "state round trip into a second instance");
    [unit deallocateRenderResources];
    if (context.editor) {
        @autoreleasepool {
            AUViewController<AUAudioUnitFactory> *controller = [[context.viewClass alloc] initWithNibName:nil bundle:nil];
            NSError *error = nil;
            AUAudioUnit *edited = [controller createAudioUnitWithComponentDescription:context.description error:&error];
            require(edited != nil, "factory unit");
            NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 100, 100) styleMask:NSWindowStyleMaskTitled
                                                             backing:NSBackingStoreBuffered defer:YES];
            window.releasedWhenClosed = NO;
            window.contentViewController = controller;
            pump(.5);
            require(controller.view.subviews.count > 0, "web editor attached to the controller's view");
            std::cout << "editor view " << controller.view.frame.size.width << "x" << controller.view.frame.size.height
                      << " with " << controller.view.subviews.count << " subview(s)\n";
            window.contentViewController = nil;
            [window close];
        }
        pump(.2);
    }
}

int main(int argc, char **argv) {
    @autoreleasepool {
        try {
            require(argc == 2 || (argc == 3 && std::string(argv[2]) == "real"), "usage: ravet_auv3_contracts Product.appex [real]");
            [NSApplication sharedApplication];
            const Context context = load(argv[1]);
            if (argc == 3) {
                @autoreleasepool { realContracts(context); }
            } else {
                const auto &s = context.subtype;
                @autoreleasepool {
                    if (s == "RvT1") { effectContracts(context); processorChangeContracts(context); }
                    else if (s == "RvI1") midiContracts(context, true);
                    else if (s == "RvM1") midiContracts(context, false);
                    else if (s == "Rv21") midi2Contracts(context);
                    else if (s == "RvO1") stemsContracts(context);
                    else if (s == "RvS1") sidechainContracts(context);
                    else throw std::runtime_error("unknown mock " + s);
                }
                if (context.editor) editorContracts(context);
                pump(.1);
                uint32_t final[8]{}; stats(final);
                require(final[0] == 0, "every instance destroyed");
                require(final[4] == 0, "MAIN table calls on the main thread");
            }
            std::cout << "AUv3 contracts passed: " << context.name << '\n';
            return 0;
        } catch (const std::exception &error) {
            std::cerr << "FAIL: " << error.what() << '\n';
            return 1;
        }
    }
}
