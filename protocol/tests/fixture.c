/* Deliberately misbehaving provider for host conformance tests only. */
#include "AudioNode.h"
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <stdatomic.h>
#include <unistd.h>

_Static_assert(sizeof(ANApi) == 72 && offsetof(ANApi, acknowledge) == 64, "API");
_Static_assert(sizeof(ANBlock) == 56 && offsetof(ANBlock, samples) == 32, "block");
_Static_assert(sizeof(ANConfig) == 64 && offsetof(ANConfig, revision) == 48, "config");
#ifdef NO_SELECTION
#define SELECTED 0
#else
#define SELECTED (ROLE==AN_SOURCE)
#endif
struct ANContext {
    _Atomic uint64_t token;
    uint64_t index;
    uint32_t max, channels;
    char mode;
};
static ANStatus create(const ANConfig *cfg, ANContext **out, uint32_t *delay) {
    if (cfg->size != sizeof *cfg || cfg->kind != ROLE || cfg->rate != 48000)
        return AN_UNSUPPORTED;
    if (SELECTED && (!cfg->sink_id || cfg->selection_count != 1 ||
        cfg->revision != 7 || cfg->selection_generation != 42 ||
        strcmp(cfg->node_id, "selected"))) return AN_STALE;
    if (ROLE==AN_SOURCE && !SELECTED && (!cfg->sink_id || cfg->selection_count ||
        cfg->selection || cfg->revision || cfg->selection_generation ||
        strcmp(cfg->node_id,"stream"))) return AN_INVALID;
    if (ROLE == AN_EFFECT && (cfg->sink_id || cfg->selection_count || cfg->selection ||
        cfg->revision || cfg->selection_generation)) return AN_INVALID;
    ANContext *ctx = calloc(1,sizeof *ctx);
    if (!ctx) return AN_FAILED;
    ctx->max = cfg->max_frames;
    ctx->channels = cfg->channels;
    ctx->mode = SELECTED ? cfg->selection[0][0] : 0;
    *delay = ctx->mode == 'L' ? 48001 : 37;
    *out = ctx;
    return AN_OK;
}
static void destroy(ANContext *ctx) { free(ctx); }
static ANStatus render(ANContext *ctx, const ANBlock *b, uint32_t *valid) {
    if (b->size != sizeof *b || !b->frames || b->frames > ctx->max ||
        (b->frame_index != ctx->index && !(b->flags & AN_DISCONTINUITY)) ||
        (!ctx->index && !(b->flags & AN_DISCONTINUITY))) return AN_INVALID;
    ctx->index = b->frame_index + b->frames;
    *valid = b->frames;
    if (ROLE == AN_EFFECT) {
        if (!b->parameter_bytes && b->parameters) return AN_INVALID;
        for (uint32_t i=0;i<b->frames*ctx->channels;i++)
            b->samples[i] *= b->parameter_bytes ? b->parameters[0] : 0;
        if (b->parameter_bytes && !b->parameters[0]) --*valid;
        return AN_OK;
    }
    if (!b->epoch || b->parameter_bytes || b->parameters) return AN_INVALID;
    for (uint32_t i=0;i<b->frames*ctx->channels;i++) b->samples[i]=0.25f;
    switch (ctx->mode) {
    case 'S': --*valid; break;
    case 'X': ++*valid; break;
    case 'N': b->samples[0]=NAN; break;
    case 'E': if (b->frame_index) ctx->token=9; break;
    case 'F': return AN_FAILED;
    }
    return AN_OK;
}
static uint64_t epoch(ANContext *ctx) { return ctx->token; }
static ANStatus renew(ANContext *ctx,uint64_t d) {
    if (d && ctx->token && ctx->mode=='D') usleep(30000);
    ctx->token = d ? 5 : 0;
    return AN_OK; /* intentionally accepts stale renewal */
}
static ANStatus catalog(const char *node,const char *sink,uint8_t *dst,uint32_t cap,
                        uint32_t *n,uint64_t *revision) {
    if (strcmp(node,"selected")) return AN_DENIED;
    const char json[]="{\"items\":[{\"id\":\"A\",\"name\":\"player\"}],\"blocked\":[]}";
    if (!sink) {
        const char preview[]="{\"items\":[{\"id\":\"A\",\"name\":\"player\"}],\"blocked\":[],\"status\":\"ready\"}";
        *n=sizeof(preview)-1;
        *revision=9;
        if (dst && cap<*n) return AN_TOO_SMALL;
        if (dst) memcpy(dst,preview,*n);
        return AN_OK;
    }
    *n=sizeof(json)-1;
    *revision=7;
    if (dst && cap<*n) return AN_TOO_SMALL;
    if (dst) memcpy(dst,json,*n);
    return AN_OK;
}
static ANStatus ack(const char *node,const char *sink,uint64_t revision) {
    return node && sink && revision==7 ? AN_OK : AN_STALE;
}
const ANApi *audio_node_get_api(uint32_t version) {
    static const ANApi api = {
        sizeof(ANApi),AN_VERSION_1_0,ROLE,SELECTED ? AN_CAP_SELECTION|AN_CAP_PREVIEW : 0,
        create,destroy,render,
        ROLE==AN_SOURCE ? epoch : NULL, ROLE==AN_SOURCE ? renew : NULL,
        SELECTED ? catalog : NULL, SELECTED ? ack : NULL
    };
    return version == AN_VERSION_1_0 ? &api : NULL;
}
