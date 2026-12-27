#pragma once
#import "Wire.h"

// The app owns selection and authorization. The local, selection-free Source
// reserves one sink and supplies only the audio of that group's private tap.
struct ANContext {
    Ring *ring;
    char *sink;
    uint32_t max;
    Reader reader;
    uint64_t unarmedDeadline;
    ANContext *next;
};
static ANContext *reservations; // serialized control calls only
static ANStatus createSource(const ANConfig *config, ANContext **out, uint32_t *latency) {
    if (out)
        *out = NULL;
    if (latency)
        *latency = 0;
    if (!out || !latency || !config || config->size < sizeof *config ||
        !config->node_id || !config->sink_id || !*config->sink_id ||
        strnlen(config->sink_id, 4097) > 4096 || ![NSString stringWithUTF8String:config->sink_id] ||
        !config->max_frames || !config->rate || config->selection || config->selection_count ||
        config->revision || config->selection_generation)
        return AN_INVALID;
    if (strcmp(config->node_id, "selected") || config->kind != AN_SOURCE ||
        config->channels != 2 || config->rate != 48000 || config->max_frames > 2048)
        return AN_UNSUPPORTED;
    for (ANContext *p = reservations; p; p = p->next)
        if (!strcmp(config->sink_id, p->sink))
            return AN_BUSY;
    ANContext *c = calloc(1, sizeof *c);
    if (!c)
        return AN_FAILED;
    c->ring = calloc(1, sizeof(Ring));
    c->sink = strdup(config->sink_id);
    if (!c->ring || !c->sink) {
        free(c->ring);
        free(c->sink);
        free(c);
        return AN_FAILED;
    }
    for (size_t i = 0; i < sizeof(Ring); i += 4096)
        ((volatile char *)c->ring)[i] = 0;
    c->next = reservations;
    reservations = c;
    c->max = config->max_frames;
    c->unarmedDeadline = nowNS() + SECOND;
    *latency = TARGET;
    *out = c;
    return AN_OK;
}
static ANStatus renewSource(ANContext *c, uint64_t deadline) {
    if (!c)
        return AN_INVALID;
    Ring *r = c->ring;
    if (!deadline) {
        retire(r);
        return AN_OK;
    }
    uint64_t previous = atomic_load(&r->confirmed), now = nowNS();
    uint64_t end = previous ?: c->unarmedDeadline;
    if (previous != CLOSED && now < end && deadline > previous && deadline > now &&
        deadline - now <= SECOND &&
        atomic_compare_exchange_strong(&r->accepted, &previous, deadline) &&
        nowNS() < MIN(end, deadline) &&
        atomic_compare_exchange_strong(&r->confirmed, &previous, deadline) &&
        nowNS() < MIN(end, deadline))
        return AN_OK;
    retire(r);
    return AN_STALE;
}
static void destroySource(ANContext *c) {
    if (!c)
        return;
    ANContext **p = &reservations;
    while (*p && *p != c)
        p = &(*p)->next;
    if (*p)
        *p = c->next;
    retire(c->ring);
    free(c->ring);
    free(c->sink);
    free(c);
}
static uint64_t epoch(ANContext *c) { return c ? active(c->ring) : 0; }
static ANStatus render(ANContext *c, const ANBlock *b, uint32_t *valid) {
    if (!valid)
        return AN_INVALID;
    *valid = 0;
    if (!c || !b || b->size < sizeof(*b) || b->flags & ~(AN_TIME_VALID | AN_DISCONTINUITY) ||
        !b->samples || !b->frames || b->frames > c->max || b->parameters || b->parameter_bytes ||
        !b->epoch || (!(b->flags & AN_TIME_VALID) && b->time_ns))
        return AN_INVALID;
    if (epoch(c) == b->epoch) {
        unsigned n =
            pull(c->ring, &c->reader, b->samples, b->frames, b->epoch, b->flags & AN_DISCONTINUITY);
        if (epoch(c) == b->epoch) {
            delivered(c->ring, b->samples, n, b->epoch);
            *valid = n;
            return AN_OK;
        }
        memset(b->samples, 0, 8 * b->frames);
    }
    return live(atomic_load(&c->ring->confirmed)) ? AN_OK : AN_STALE;
}

const ANApi *audio_node_get_api(uint32_t version) {
    static const ANApi api = {.size = sizeof(ANApi), .version = AN_VERSION_1_0,
        .kind = AN_SOURCE, .create = createSource, .destroy = destroySource, .render = render,
        .epoch = epoch, .renew = renewSource};
    return version >> 16 == 1 ? &api : NULL;
}
