// Out-of-process check of a registered AUv3 extension: instantiate it through
// the system (AUAudioUnit, out of process), render, send MIDI, round-trip
// state into a second instance and request its view controller.
//   ravet_auv3_host_check <type> <subtype> <manufacturer>
//   ravet_auv3_host_check --count <type> <subtype> <manufacturer>
//     prints how many registered components have that identity
#import <AVFoundation/AVFoundation.h>
#import <AudioToolbox/AudioToolbox.h>
#import <Cocoa/Cocoa.h>
#import <CoreAudioKit/CoreAudioKit.h>
#include <cmath>
#include <iostream>
#include <stdexcept>
#include <string>
#include <vector>

static void require(bool condition, const std::string &message) { if (!condition) throw std::runtime_error(message); }
static uint32_t code(const char *s) {
    require(std::strlen(s) == 4, "four-character code");
    return (uint32_t(uint8_t(s[0])) << 24) | (uint32_t(uint8_t(s[1])) << 16) | (uint32_t(uint8_t(s[2])) << 8) | uint8_t(s[3]);
}
static void waitFor(bool (^done)(void), double seconds) {
    NSDate *limit = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (!done() && [limit timeIntervalSinceNow] > 0)
        [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.02]];
}
static AUAudioUnit *instantiate(AudioComponentDescription description) {
    __block AUAudioUnit *unit = nil; __block NSError *failure = nil; __block bool finished = false;
    [AUAudioUnit instantiateWithComponentDescription:description options:kAudioComponentInstantiation_LoadOutOfProcess
                                   completionHandler:^(AUAudioUnit *created, NSError *error) {
        unit = created; failure = error; finished = true;
    }];
    waitFor(^{ return finished; }, 30);
    require(unit != nil, "out-of-process instantiation: " + std::string(failure ? failure.description.UTF8String : "timed out"));
    return unit;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        try {
            if (argc == 5 && std::string(argv[1]) == "--count") {
                const AudioComponentDescription d{code(argv[2]), code(argv[3]), code(argv[4]), 0, 0};
                unsigned count = 0;
                for (AudioComponent c = AudioComponentFindNext(nullptr, &d); c; c = AudioComponentFindNext(c, &d)) ++count;
                std::cout << count << '\n';
                return 0;
            }
            require(argc == 4, "usage: ravet_auv3_host_check [--count] type subtype manufacturer");
            [NSApplication sharedApplication];
            const AudioComponentDescription description{code(argv[1]), code(argv[2]), code(argv[3]), 0, 0};
            AUAudioUnit *unit = instantiate(description);
            std::cout << "instantiated out of process: " << unit.audioUnitName.UTF8String << " (" << unit.componentName.UTF8String
                      << "), " << unit.parameterTree.allParameters.count << " parameters, MPE " << bool(unit.supportsMPE)
                      << ", provides UI " << bool(unit.providesUserInterface) << '\n';
            __block std::vector<std::vector<uint8_t>> midi;
            if (unit.musicDeviceOrEffect)
                unit.MIDIOutputEventBlock = ^OSStatus(AUEventSampleTime, uint8_t, NSInteger length, const uint8_t *bytes) {
                    midi.emplace_back(bytes, bytes + length); return noErr;
                };
            unit.maximumFramesToRender = 512;
            for (AUAudioUnitBus *bus in unit.outputBusses)
                [bus setFormat:[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:bus.format.channelCount] error:nil];
            for (AUAudioUnitBus *bus in unit.inputBusses)
                [bus setFormat:[[AVAudioFormat alloc] initStandardFormatWithSampleRate:48000 channels:bus.format.channelCount] error:nil];
            NSError *error = nil;
            require([unit allocateRenderResourcesAndReturnError:&error], "allocate: " + std::string(error.description.UTF8String ?: ""));
            const uint32_t channels = unit.outputBusses[0].format.channelCount;
            std::vector<std::vector<float>> samples(channels, std::vector<float>(512));
            std::vector<uint64_t> words((sizeof(AudioBufferList) + channels * sizeof(AudioBuffer)) / 8 + 1);
            auto *list = reinterpret_cast<AudioBufferList *>(words.data());
            AURenderPullInputBlock pull = ^AUAudioUnitStatus(AudioUnitRenderActionFlags *, const AudioTimeStamp *, AUAudioFrameCount frames, NSInteger, AudioBufferList *in) {
                for (UInt32 c = 0; c < in->mNumberBuffers; ++c)
                    for (UInt32 i = 0; i < frames; ++i) static_cast<float *>(in->mBuffers[c].mData)[i] = i == 0 ? .5f : 0.f;
                return noErr;
            };
            if (unit.scheduleMIDIEventBlock) {
                const uint8_t on[3] = {0x90, 60, 100};
                unit.scheduleMIDIEventBlock(AUEventSampleTimeImmediate, 0, 3, on);
            }
            float peak = 0; bool finite = true;
            for (int block = 0; block < 40; ++block) {
                list->mNumberBuffers = channels;
                for (uint32_t c = 0; c < channels; ++c) list->mBuffers[c] = {1, 512 * sizeof(float), samples[c].data()};
                AudioTimeStamp stamp{}; stamp.mSampleTime = 512.0 * block; stamp.mFlags = kAudioTimeStampSampleTimeValid;
                AudioUnitRenderActionFlags flags = 0;
                const auto status = unit.renderBlock(&flags, &stamp, 512, 0, list, pull);
                require(status == noErr, "render status " + std::to_string(status));
                for (const auto &c : samples) for (float s : c) { finite &= std::isfinite(s); peak = std::max(peak, std::fabs(s)); }
            }
            waitFor(^{ return false; }, .2);
            std::cout << "rendered 40 blocks: peak " << peak << ", finite " << finite << ", MIDI output messages " << midi.size() << '\n';
            require(finite && peak > 0, "audible, finite output");
            for (AUParameter *p in unit.parameterTree.allParameters)
                if (p.flags & kAudioUnitParameterFlag_IsWritable) p.value = p.minValue + (p.maxValue - p.minValue) * .25f;
            NSDictionary *state = unit.fullState;
            require([state[@"RAVET"] length] > 0, "state envelope across the process boundary");
            AUAudioUnit *second = instantiate(description);
            second.fullState = state;
            for (AUParameter *p in unit.parameterTree.allParameters)
                require(std::fabs([second.parameterTree parameterWithAddress:p.address].value - p.value) < 1e-4f, "state into a second instance");
            std::cout << "state round trip into a second out-of-process instance: " << [state[@"RAVET"] length] << " bytes\n";
            if (unit.providesUserInterface) {
                __block NSViewController *controller = nil; __block bool done = false;
                [unit requestViewControllerWithCompletionHandler:^(AUViewControllerBase *vc) { controller = vc; done = true; }];
                waitFor(^{ return done; }, 15);
                require(controller != nil, "view controller");
                const NSSize size = controller.view.frame.size;
                std::cout << "remote view controller: " << size.width << "x" << size.height << '\n';
            }
            [unit deallocateRenderResources];
            std::cout << "AUv3 out-of-process host check passed\n";
            return 0;
        } catch (const std::exception &e) {
            std::cerr << "FAIL: " << e.what() << '\n';
            return 1;
        }
    }
}
