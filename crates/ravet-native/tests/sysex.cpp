// Contracts for RavetNativeSysEx.hpp, built and run by the LV2 adapter's CTest.
#include "RavetNativeSysEx.hpp"
#include <cstdio>
#include <vector>

using namespace ravet::native;

static int failures = 0;
#define CHECK(condition)                                                     \
    do {                                                                     \
        if (!(condition)) {                                                  \
            std::fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #condition); \
            ++failures;                                                      \
        }                                                                    \
    } while (0)

static uint8_t form(const RavetNativeEventV1 &event) { return uint8_t(event.words[0] >> 20 & 15); }
static uint8_t count(const RavetNativeEventV1 &event) { return uint8_t(event.words[0] >> 16 & 15); }

static void whole_messages_split_into_sysex7() {
    // Universal identity request: F0 7E 7F 06 01 F7, a four-byte payload.
    const uint8_t identity[] = {0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7};
    RavetNativeEventV1 out[8]{};
    SysExInput input;
    CHECK(sysex7Packets(4) == 1);
    CHECK(input.feed(identity, sizeof identity, 5, out, 8) == 1);
    CHECK(out[0].kind == RAVET_NATIVE_UMP && out[0].detail == 2 && out[0].offset == 5);
    CHECK(out[0].words[0] == 0x30047e7f && out[0].words[1] == 0x06010000);
    CHECK(out[0].words[2] == 0 && out[0].words[3] == 0 && out[0].value == 0.0);
    // Thirteen payload bytes: Start (6), Continue (6), End (1).
    std::vector<uint8_t> long_message{0xf0};
    for (uint8_t i = 0; i < 13; ++i) long_message.push_back(i);
    long_message.push_back(0xf7);
    CHECK(sysex7Packets(13) == 3);
    CHECK(input.feed(long_message.data(), long_message.size(), 0, out, 8) == 3);
    CHECK(form(out[0]) == kSysExStart && count(out[0]) == 6);
    CHECK(form(out[1]) == kSysExContinue && count(out[1]) == 6);
    CHECK(form(out[2]) == kSysExEnd && count(out[2]) == 1 && (out[2].words[0] >> 8 & 0xff) == 12);
    // Exactly six bytes stays one Complete packet; an empty message is one too.
    const uint8_t six[] = {0xf0, 1, 2, 3, 4, 5, 6, 0xf7}, empty[] = {0xf0, 0xf7};
    CHECK(input.feed(six, sizeof six, 0, out, 8) == 1 && form(out[0]) == kSysExComplete && count(out[0]) == 6);
    CHECK(input.feed(empty, sizeof empty, 0, out, 8) == 1 && count(out[0]) == 0);
    CHECK(input.dropped() == 0 && !input.active());
    // message(): framing is optional; a message that does not fit is dropped whole.
    const uint8_t bare[] = {1, 2, 3, 4, 5, 6, 7};
    CHECK(input.message(bare, sizeof bare, 3, out, 8) == 2 && form(out[1]) == kSysExEnd && out[1].offset == 3);
    CHECK(input.message(long_message.data(), long_message.size(), 0, out, 2) == 0 && input.dropped() == 1);
    CHECK(input.message(long_message.data(), long_message.size(), 0, out, 3) == 3);
}

static void streams_arrive_in_pieces() {
    // AAX-style four-byte packets, with a clock byte in the middle.
    const uint8_t pieces[][4] = {{0xf0, 1, 2, 3}, {4, 0xf8, 5, 6}, {7, 0xf7}};
    const size_t sizes[] = {4, 4, 2};
    RavetNativeEventV1 out[4]{};
    SysExInput input;
    uint32_t written = 0;
    for (int i = 0; i < 3; ++i) written += input.feed(pieces[i], sizes[i], uint32_t(i * 10), out + written, 4 - written);
    CHECK(written == 2);
    CHECK(form(out[0]) == kSysExStart && out[0].offset == 20 && count(out[0]) == 6);
    CHECK(form(out[1]) == kSysExEnd && count(out[1]) == 1);
    // A status byte ends an unterminated message.
    const uint8_t cut[] = {0xf0, 9, 0x90, 60, 100};
    CHECK(input.feed(cut, sizeof cut, 0, out, 4) == 1 && form(out[0]) == kSysExComplete && count(out[0]) == 1);
    // Out of room: the rest of the message is dropped and counted.
    std::vector<uint8_t> big{0xf0};
    big.resize(1 + 30, 1);
    big.push_back(0xf7);
    CHECK(input.feed(big.data(), big.size(), 0, out, 2) == 2 && input.dropped() == 1);
    // The next message is delivered normally.
    const uint8_t empty[] = {0xf0, 0xf7};
    CHECK(input.feed(empty, sizeof empty, 0, out, 4) == 1);
}

static void products_messages_reassemble() {
    SysExOutput<64> output;
    output.begin();
    const uint8_t payload[13] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12};
    const uint8_t mid[] = {0xf0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0xf7};
    RavetNativeEventV1 packets[3] = {sysex7Event(4, kSysExStart, payload, 6),
                                     sysex7Event(4, kSysExContinue, payload + 6, 6),
                                     sysex7Event(4, kSysExEnd, payload + 12, 1)};
    CHECK(output.push(packets[0]) == SysExOutput<64>::kPending);
    CHECK(output.push(packets[1]) == SysExOutput<64>::kPending);
    CHECK(output.push(packets[2]) == SysExOutput<64>::kReady);
    auto first = output.last();
    CHECK(first.size == sizeof mid && std::memcmp(first.data, mid, sizeof mid) == 0 && first.offset == 4);
    // A second message in the same block keeps the first one's bytes intact.
    const uint8_t one = 0x42;
    CHECK(output.push(sysex7Event(9, kSysExComplete, &one, 1)) == SysExOutput<64>::kReady);
    CHECK(std::memcmp(first.data, mid, sizeof mid) == 0);
    CHECK(output.last().size == 3 && output.last().data[1] == 0x42);
    // Other records and out-of-order packets.
    RavetNativeEventV1 midi{};
    midi.kind = RAVET_NATIVE_MIDI;
    CHECK(output.push(midi) == SysExOutput<64>::kNotSysEx);
    CHECK(output.push(packets[1]) == SysExOutput<64>::kDropped && output.dropped() == 1);
    // A message spanning blocks survives begin().
    CHECK(output.push(packets[0]) == SysExOutput<64>::kPending);
    output.begin();
    CHECK(output.push(packets[1]) == SysExOutput<64>::kPending && output.push(packets[2]) == SysExOutput<64>::kReady);
    CHECK(output.last().size == sizeof mid && std::memcmp(output.last().data, mid, sizeof mid) == 0);
    // A message larger than the arena is dropped.
    output.begin();
    CHECK(output.push(packets[0]) == SysExOutput<64>::kPending);
    SysExOutput<64>::Result result = SysExOutput<64>::kPending;
    for (int i = 0; i < 12 && result == SysExOutput<64>::kPending; ++i) result = output.push(packets[1]);
    CHECK(result == SysExOutput<64>::kDropped && output.dropped() == 2);
    // Round trip: split, then reassemble.
    SysExInput input;
    RavetNativeEventV1 split[4]{};
    const uint32_t written = input.feed(mid, sizeof mid, 0, split, 4);
    output.begin();
    for (uint32_t i = 0; i < written; ++i) result = output.push(split[i]);
    CHECK(result == SysExOutput<64>::kReady && std::memcmp(output.last().data, mid, sizeof mid) == 0);
}

int main() {
    whole_messages_split_into_sysex7();
    streams_arrive_in_pieces();
    products_messages_reassemble();
    if (failures) return 1;
    std::puts("native SysEx contracts passed");
    return 0;
}
