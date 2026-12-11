#pragma once
#include "RavetNativeEvent.h"
#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
namespace ravet::native {
// SDK-independent conversion between MIDI 1 SysEx bytes and the plug-in table's
// SysEx form: RAVET_NATIVE_UMP records holding MIDI 2.0 SysEx7 packets (message
// type 3, group 0, two words, up to six payload bytes, F0/F7 removed). Products
// opt in with RavetPluginNotesV1::sysex. No heap, locks or I/O.

// Packets a payload of `bytes` (without F0/F7) needs; an empty message needs one.
inline uint32_t sysex7Packets(size_t bytes) {
    return bytes == 0 ? 1u : uint32_t((bytes + 5) / 6);
}

// Forms of a SysEx7 packet (M2-104-UM 7.7).
enum SysEx7Form : uint8_t { kSysExComplete = 0, kSysExStart = 1, kSysExContinue = 2, kSysExEnd = 3 };

inline RavetNativeEventV1 sysex7Event(uint32_t offset, uint8_t form, const uint8_t *payload, uint32_t count) {
    uint8_t bytes[8] = {0x30, uint8_t(form << 4 | count)};
    for (uint32_t i = 0; i < count; ++i) bytes[2 + i] = payload[i];
    RavetNativeEventV1 event{};
    event.offset = offset;
    event.kind = RAVET_NATIVE_UMP;
    event.detail = 2;
    event.words[0] = uint32_t(bytes[0]) << 24 | uint32_t(bytes[1]) << 16 | uint32_t(bytes[2]) << 8 | bytes[3];
    event.words[1] = uint32_t(bytes[4]) << 24 | uint32_t(bytes[5]) << 16 | uint32_t(bytes[6]) << 8 | bytes[7];
    return event;
}

// Splits SysEx from a MIDI 1 byte stream into SysEx7 records. Feed whole
// messages (VST3, LV2, AU SysEx calls) or a stream in pieces (AAX packets):
// F0 starts a message, F7 ends it, and any other non-real-time status byte
// ends it early. Bytes outside a message, status bytes and real-time bytes are
// ignored; the caller handles short messages itself. A packet is written when
// the next payload byte or the end arrives, at the offset of the feed call
// that completes it. When `out` fills, the rest of that message is dropped and
// counted. Callers that feed whole messages check sysex7Packets() first so a
// message is delivered whole or not at all.
class SysExInput {
public:
    uint32_t feed(const uint8_t *bytes, size_t size, uint32_t offset, RavetNativeEventV1 *out, uint32_t capacity) {
        uint32_t written = 0;
        for (size_t i = 0; i < size; ++i) {
            const uint8_t byte = bytes[i];
            if (byte >= 0xf8) continue;
            if (byte == 0xf0) {
                if (active_) finish(offset, out, capacity, written);
                active_ = true;
                started_ = skipping_ = false;
                count_ = 0;
            } else if (byte >= 0x80) {
                if (active_) finish(offset, out, capacity, written);
            } else if (active_) {
                if (count_ == 6) {
                    emit(offset, started_ ? kSysExContinue : kSysExStart, out, capacity, written);
                    started_ = true;
                    count_ = 0;
                }
                pending_[count_++] = byte;
            }
        }
        return written;
    }
    // One whole message (F0 optional, F7 optional): all of its packets, or
    // none when they do not fit in `capacity` (counted as dropped).
    uint32_t message(const uint8_t *bytes, size_t size, uint32_t offset, RavetNativeEventV1 *out, uint32_t capacity) {
        size_t first = size && bytes[0] == 0xf0 ? 1 : 0, last = size;
        if (last > first && bytes[last - 1] == 0xf7) --last;
        reset();
        if (sysex7Packets(last - first) > capacity) {
            ++dropped_;
            return 0;
        }
        static const uint8_t start = 0xf0, end = 0xf7;
        uint32_t written = feed(&start, 1, offset, out, capacity);
        written += feed(bytes + first, last - first, offset, out + written, capacity - written);
        if (active_) written += feed(&end, 1, offset, out + written, capacity - written);
        return written;
    }
    bool active() const { return active_; }
    uint64_t dropped() const { return dropped_; }
    void reset() { active_ = started_ = skipping_ = false; count_ = 0; }

private:
    void finish(uint32_t offset, RavetNativeEventV1 *out, uint32_t capacity, uint32_t &written) {
        emit(offset, started_ ? kSysExEnd : kSysExComplete, out, capacity, written);
        active_ = false;
    }
    void emit(uint32_t offset, uint8_t form, RavetNativeEventV1 *out, uint32_t capacity, uint32_t &written) {
        if (skipping_) return;
        if (written == capacity) {
            skipping_ = true;
            ++dropped_;
            return;
        }
        out[written++] = sysex7Event(offset, form, pending_.data(), count_);
    }
    std::array<uint8_t, 6> pending_{};
    uint32_t count_ = 0;
    bool active_ = false, started_ = false, skipping_ = false;
    uint64_t dropped_ = 0;
};

// Reassembles a product's SysEx7 records into F0 ... F7 messages in a fixed
// arena that lives until the next begin(), as VST3 data events and CLAP-style
// pointers require. Call begin() at the start of each block; a message still
// in progress moves to the front of the arena. push() returns kReady with
// last() set to the complete message, kPending while one is in progress,
// kNotSysEx for other records, and kDropped for malformed packets, out-of-order
// forms or a full arena (the message in progress is then abandoned).
template <size_t Capacity = 65536>
class SysExOutput {
public:
    enum Result { kNotSysEx, kPending, kReady, kDropped };
    struct Message {
        const uint8_t *data = nullptr;
        uint32_t size = 0, offset = 0;
    };
    static bool isSysEx(const RavetNativeEventV1 &event) {
        return event.kind == RAVET_NATIVE_UMP && event.detail == 2 && (event.words[0] >> 28) == 3;
    }
    void begin() {
        if (active_ && start_ != 0) {
            std::memmove(arena_.data(), arena_.data() + start_, used_ - start_);
            used_ -= start_;
            start_ = 0;
        } else if (!active_) {
            used_ = start_ = 0;
        }
    }
    Result push(const RavetNativeEventV1 &event) {
        if (!isSysEx(event)) return kNotSysEx;
        const uint8_t form = uint8_t(event.words[0] >> 20 & 15), count = uint8_t(event.words[0] >> 16 & 15);
        uint8_t payload[6] = {uint8_t(event.words[0] >> 8), uint8_t(event.words[0]), uint8_t(event.words[1] >> 24),
                              uint8_t(event.words[1] >> 16), uint8_t(event.words[1] >> 8), uint8_t(event.words[1])};
        bool valid = form <= kSysExEnd && count <= 6 && (event.words[0] >> 24 & 15) == 0;
        for (uint32_t i = 0; valid && i < count; ++i) valid = payload[i] < 0x80;
        if (!valid) return abandon();
        if (form == kSysExComplete || form == kSysExStart) {
            if (active_) abandon();
            start_ = used_;
            active_ = true;
            if (!append(0xf0)) return abandon();
        } else if (!active_) {
            ++dropped_;
            return kDropped;
        }
        for (uint32_t i = 0; i < count; ++i)
            if (!append(payload[i])) return abandon();
        if (form == kSysExStart || form == kSysExContinue) return kPending;
        if (!append(0xf7)) return abandon();
        last_ = {arena_.data() + start_, used_ - start_, event.offset};
        active_ = false;
        start_ = used_;
        return kReady;
    }
    Message last() const { return last_; }
    uint64_t dropped() const { return dropped_; }
    void reset() { used_ = start_ = 0; active_ = false; }

private:
    bool append(uint8_t byte) {
        if (used_ == Capacity) return false;
        arena_[used_++] = byte;
        return true;
    }
    Result abandon() {
        if (active_) used_ = start_;
        active_ = false;
        ++dropped_;
        return kDropped;
    }
    std::array<uint8_t, Capacity> arena_{};
    uint32_t used_ = 0, start_ = 0;
    bool active_ = false;
    Message last_{};
    uint64_t dropped_ = 0;
};
} // namespace ravet::native
