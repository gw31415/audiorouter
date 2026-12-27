/* AudioNode 1.0. See ../SPEC.md for the normative contract. */
#ifndef AUDIO_NODE_H_INCLUDED
#define AUDIO_NODE_H_INCLUDED
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif

#define AN_VERSION_1_0 UINT32_C(0x00010000)
#define AN_EFFECT 1u
#define AN_SOURCE 2u
#define AN_CAP_SELECTION 1u
#define AN_CAP_PREVIEW 2u /* requires selection, permits NULL sink_id for catalog only */
#define AN_TIME_VALID 1u
#define AN_DISCONTINUITY 2u

typedef int32_t ANStatus;
#define AN_OK 0
#define AN_INVALID (-1)
#define AN_UNSUPPORTED (-2)
#define AN_STALE (-3)
#define AN_DENIED (-4)
#define AN_BUSY (-5)
#define AN_OFFLINE (-6)
#define AN_TOO_SMALL (-7)
#define AN_FAILED (-8)

typedef struct ANContext ANContext;

typedef struct ANConfig {
    uint32_t size;
    uint32_t kind;
    uint32_t rate;
    uint32_t channels;
    uint32_t max_frames;
    uint32_t selection_count;
    const char *node_id;
    const char *sink_id;
    const char *const *selection;
    uint64_t revision;
    uint64_t selection_generation;
} ANConfig;

typedef struct ANBlock {
    uint32_t size;
    uint32_t flags;
    uint64_t frame_index;
    uint64_t time_ns;
    uint64_t epoch;
    float *samples;
    const uint8_t *parameters;
    uint32_t frames;
    uint32_t parameter_bytes;
} ANBlock;

typedef struct ANApi {
    uint32_t size;
    uint32_t version;
    uint32_t kind;
    uint32_t capabilities;
    ANStatus (*create)(const ANConfig *config, ANContext **out,
                       uint32_t *latency_frames);
    void (*destroy)(ANContext *ctx);
    /* Only these two calls are real-time safe. */
    ANStatus (*render)(ANContext *ctx, const ANBlock *block,
                       uint32_t *valid_frames);
    uint64_t (*epoch)(ANContext *ctx); /* Source only */
    /* Source only. Deadline in the shared monotonic time domain. */
    ANStatus (*renew)(ANContext *ctx, uint64_t deadline_ns);
    /* AN_CAP_SELECTION only. UTF-8 JSON bytes, no trailing NUL. */
    ANStatus (*catalog)(const char *node_id, const char *sink_id,
                        uint8_t *bytes, uint32_t capacity,
                        uint32_t *length, uint64_t *revision);
    ANStatus (*acknowledge)(const char *node_id, const char *sink_id,
                            uint64_t revision);
} ANApi;

/* Sole exported entry point. Returns NULL if negotiation fails. */
const ANApi *audio_node_get_api(uint32_t max_version);
#ifdef __cplusplus
}
#endif
#endif
