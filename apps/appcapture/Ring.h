#pragma once
#include <stdbool.h>
#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <string.h>
#include <time.h>

#define CAP 65536u
#define TARGET 512u
#define SECOND UINT64_C(1000000000)
#define CLOSED UINT64_MAX
_Static_assert(ATOMIC_LLONG_LOCK_FREE == 2, "RT atomics required");

static inline uint64_t nowNS(void) { return clock_gettime_nsec_np(CLOCK_MONOTONIC); }

typedef struct {
    // Separate lease clocks. Only the consumer can confirm a proposal.
    _Atomic uint64_t proposed, accepted, confirmed, epoch;
    _Atomic uint64_t write, read, overrun, signalTime, signalEpoch;
    _Atomic unsigned quantum;
    struct {
        uint64_t generation;
        float l, r;
    } data[CAP];
} Ring;

static inline bool live(uint64_t deadline) { return deadline != CLOSED && deadline > nowNS(); }
static inline uint64_t active(Ring *r) {
    uint64_t e = atomic_load(&r->epoch);
    return live(atomic_load(&r->confirmed)) && live(atomic_load(&r->accepted)) ? e : 0;
}
static inline void retire(Ring *r) {
    atomic_store(&r->confirmed, CLOSED);
    atomic_store(&r->accepted, CLOSED);
    atomic_store(&r->epoch, 0);
}

// One producer. Drop on full. Readers own all published slots until release.
static inline void push(Ring *r, const float *left, const float *right, unsigned stride,
                        unsigned frames, uint64_t e) {
    uint64_t w = atomic_load(&r->write);
    if (!e || frames > CAP)
        return;
    if (w - atomic_load(&r->read) > CAP - frames) {
        atomic_store(&r->overrun, e);
        return;
    }
    for (unsigned i = 0; i < frames; ++i) {
        float l = left[i * stride], b = right[i * stride];
        r->data[(w + i) % CAP] = (typeof(r->data[0])){e, isfinite(l) ? l : 0, isfinite(b) ? b : 0};
    }
    if (active(r) == e) {
        atomic_store(&r->quantum, frames);
        atomic_store(&r->write, w + frames);
    }
}

typedef struct {
    double phase, correction;
    bool primed;
    uint64_t generation;
} Reader;

// Smooth FIFO error into a bounded fractional rate correction. A gap restarts
// priming at the live edge. Never drain a previous generation into a new one.
static inline unsigned pull(Ring *r, Reader *s, float *dst, unsigned n, uint64_t e, bool gap) {
    uint64_t a = atomic_load(&r->read), w = atomic_load(&r->write);
    // Epoch serials are strictly increasing and only the sole producer
    // publishes. Locate the current suffix in at most log2(CAP)+1 probes.
    bool first = e != s->generation;
    if (first) {
        *s = (Reader){.generation = e};
        uint64_t hi = w;
        while (a < hi) {
            uint64_t mid = a + (hi - a) / 2;
            if (r->data[mid % CAP].generation < e)
                a = mid + 1;
            else
                hi = mid;
        }
        atomic_store(&r->read, a);
    }
    // A producer burst can span hundreds of smaller sink callbacks.
    // Allow a complete period plus headroom. Center the feedback on the
    // average FIFO depth through the burst, rather than its high-water mark.
    unsigned period = atomic_load(&r->quantum);
    unsigned burst = period > n && period > TARGET ? period : 0;
    if (atomic_exchange(&r->overrun, 0) == e || (gap && !first) ||
        w - a > 2 * n + 4 * TARGET + 2 * burst) {
        *s = (Reader){.generation = e};
        atomic_store(&r->read, w);
        return 0;
    }
    if (!s->primed && w - a < n + TARGET + burst)
        return 0;
    s->primed = true;
    double error = ((double)(w - a) - n - TARGET - burst / 2) / TARGET;
    s->correction += .02 * (fmax(-.003, fmin(.003, .002 * error)) - s->correction);
    unsigned i = 0;
    for (; i < n && a + 1 < w; ++i) {
        typeof(r->data[0]) x = r->data[a % CAP], y = r->data[(a + 1) % CAP];
        if (x.generation != e || y.generation != e)
            break;
        dst[2 * i] = x.l + (y.l - x.l) * s->phase;
        dst[2 * i + 1] = x.r + (y.r - x.r) * s->phase;
        s->phase += 1 + s->correction;
        unsigned step = (unsigned)s->phase;
        a += step;
        s->phase -= step;
    }
    if (i < n) {
        *s = (Reader){.generation = e};
        a = w;
    }
    atomic_store(&r->read, a);
    return i;
}

// Report a signal only after the consumer has rendered a non-silent block.
static inline void delivered(Ring *r, const float *samples, unsigned n, uint64_t e) {
    for (unsigned i = 0; i < 2 * n; i++) {
        if (isfinite(samples[i]) && fabsf(samples[i]) > 1e-7f) {
            atomic_store(&r->signalEpoch, e);
            atomic_store(&r->signalTime, nowNS());
            return;
        }
    }
}
static inline bool sending(Ring *r) {
    uint64_t e = r ? active(r) : 0;
    return e && atomic_load(&r->signalEpoch) == e && nowNS() - atomic_load(&r->signalTime) < SECOND;
}
