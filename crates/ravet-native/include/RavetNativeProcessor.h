#pragma once
#include <stddef.h>
#include <stdint.h>
#include "RavetNativeEvent.h"
#include "RavetNativeTransport.h"
#ifdef __cplusplus
extern "C" {
#endif
/* Optional SDK-independent processor entry, not a plug-in format factory.
   Exact origin table/handle/sample precision and loaded-library lifetime required.
   Exclusive serialized DSP ownership; stop callbacks for prepare/deactivate/destroy
   and control timing queries. Create/prepare/drop may allocate; normal processing
   and reset use prepared storage. Foreign live/aligned pointer/range validity
   remains caller responsibility even on rejection. Unwinding panics return code 2;
   exception handlers and consumer code have no callback deadline guarantee. */
typedef struct RavetNativeBusLayoutV1 { uint32_t inputs, outputs; } RavetNativeBusLayoutV1;
/* The config's version states how many buses[] entries the record holds:
   version 1 the first 9 (the original 104-byte record, bus_count 1..9),
   version 2 the first 17 (the 168-byte record, bus_count 1..17), version 3
   all 65 (the 552-byte record, bus_count 1..65). Entries past that are never
   read, so a record built against the 9- or 17-entry header stays valid as
   version 1 or 2.
   Write RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count): tables built before
   version 2 or 3 then still accept up to nine or seventeen buses and reject
   more. */
#define RAVET_NATIVE_PROCESSOR_CONFIG_V1_BUSES 9u
#define RAVET_NATIVE_PROCESSOR_CONFIG_V2_BUSES 17u
#define RAVET_NATIVE_PROCESSOR_MAX_BUSES 65u
#define RAVET_NATIVE_PROCESSOR_CONFIG_VERSION(bus_count) \
    ((uint32_t)(bus_count) > RAVET_NATIVE_PROCESSOR_CONFIG_V2_BUSES ? 3u \
     : (uint32_t)(bus_count) > RAVET_NATIVE_PROCESSOR_CONFIG_V1_BUSES ? 2u : 1u)
/* Channels per direction over all buses together (nine full 64-channel buses). */
#define RAVET_NATIVE_PROCESSOR_MAX_TOTAL_CHANNELS 576u
/* buses[] entries a record of this version holds: 9, 17, 65, or 0 when unknown. */
static inline uint32_t ravet_native_processor_config_buses(uint32_t version) {
    return version == 1u ? RAVET_NATIVE_PROCESSOR_CONFIG_V1_BUSES
         : version == 2u ? RAVET_NATIVE_PROCESSOR_CONFIG_V2_BUSES
         : version == 3u ? RAVET_NATIVE_PROCESSOR_MAX_BUSES : 0u;
}
typedef struct RavetNativeProcessorConfigV1 {
    uint32_t version, maximum_frames, maximum_events, maximum_output_events, bus_count, reserved;
    double sample_rate;
    RavetNativeBusLayoutV1 buses[65];
} RavetNativeProcessorConfigV1;
/* bus inputs/outputs are ADDRESSES OF native float or double pointer ARRAYS, in the originating table's precision. Main bus first,
   followed by prepared auxiliaries. Samples may alias inputs across all buses;
   output ranges must be disjoint. Metadata/results/event records never overlap
   writable samples or the opaque handle. Zero frames permit null sample arrays. */
typedef struct RavetNativeProcessorBusV1 {
    uint32_t input_channels, output_channels;
    const void *inputs, *outputs;
} RavetNativeProcessorBusV1;
typedef struct RavetNativeProcessorResultV1 { uint32_t status, event_count; } RavetNativeProcessorResultV1;
typedef struct RavetNativeProcessorTimingV1 { uint32_t latency_samples, tail_kind; uint64_t tail_samples; } RavetNativeProcessorTimingV1;
/* All call codes: 0 success, 1 rejection/backend fault, 2 panic/poison. Fresh
   stopped preparation recovers poison; reset/deactivate do not conceal it.
   Prepare config version=1 (bus_count=1..9), 2 (1..17) or 3 (1..65), reserved=0,
   unused bus layouts zero; process bus_count is the prepared count (at most 65), and
   all buses together carry at most 576 channels per direction.
   Process result status=0 continue/1 silence/2 fault, zero events on fault.
   Input/output events <=1024; native output capacity covers the entire prepared
   generated capacity even if this block generates fewer events. Null event arrays
   only for zero count/capacity. Null transport means all context unknown.
   Supported raw output prefixes silence on faults; backing tails survive.
   Decoder failures precede DSP; backend/output failures cannot roll back history.
   Timing requires prepared stopped ownership; tail_kind=0 none/1 samples/2 infinite.
   No schema/state/editor/host-notification or format registration API is implied. */
typedef struct RavetNativeProcessorEntryV1 {
    uint32_t version, byte_size, sample_bits, reserved;
    void *(*create)(void);
    void (*destroy)(void *);
    int32_t (*prepare)(void *, const RavetNativeProcessorConfigV1 *);
    int32_t (*reset)(void *);
    int32_t (*deactivate)(void *);
    int32_t (*process)(void *, const RavetNativeProcessorBusV1 *, uint32_t bus_count, uint32_t frames,
                       const RavetNativeEventV1 *, uint32_t input_count, const RavetNativeTransportV1 *,
                       RavetNativeEventV1 *, uint32_t output_capacity, RavetNativeProcessorResultV1 *);
    int32_t (*timing)(void *, RavetNativeProcessorTimingV1 *);
} RavetNativeProcessorEntryV1;
/* Public Gain exports this symbol; consumers choose their own symbol with the
   Rust macro. 32/64 select the corresponding table; other values return NULL. */
const RavetNativeProcessorEntryV1 *ravet_native_processor_v1(uint32_t sample_bits);
#ifdef __cplusplus
}
#endif
