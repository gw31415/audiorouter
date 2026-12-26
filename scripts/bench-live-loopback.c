// Duplex hardware callback probe for bench-live-loopback.py. No default devices,
// routes, resampling or signal processing. The control thread owns start/stop.
#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum { Rate = 48000, Tag = 1 << 23, MaxLag = 65536 };
typedef struct {
    AudioDeviceID id;
    AudioDeviceIOProcID proc;
    UInt32 original, frames, tag;
    bool changed, running;
    UInt32 seq, previous, valid, dropped, repeated, silent, corrupt, wrongSize;
    UInt32 lag[MaxLag], overflow;
} Probe;
static Probe probes[2];

#define GLOBAL(s) (AudioObjectPropertyAddress){(s), kAudioObjectPropertyScopeGlobal, 0}
static bool get(AudioDeviceID id, UInt32 selector, void *data, UInt32 size) {
    UInt32 bytes = size;
    return !AudioObjectGetPropertyData(id, &GLOBAL(selector), 0, NULL, &bytes, data) &&
           bytes == size;
}
#define GET(id, s, v) get(id, s, &(v), sizeof(v))

UInt32 find_uid(const char *text) {
    CFStringRef uid = CFStringCreateWithCString(NULL, text, kCFStringEncodingUTF8);
    UInt32 size = sizeof(AudioDeviceID);
    AudioDeviceID id = 0;
    OSStatus status = AudioObjectGetPropertyData(kAudioObjectSystemObject,
        &GLOBAL(kAudioHardwarePropertyTranslateUIDToDevice), sizeof uid, &uid, &size, &id);
    CFRelease(uid);
    return status ? 0 : id;
}

static AudioDeviceID blackhole(void) {
    AudioDeviceID ids[256], found = 0;
    UInt32 size = sizeof ids;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &GLOBAL(kAudioHardwarePropertyDevices),
                                   0, NULL, &size, ids) || size == sizeof ids)
        return 0;
    for (unsigned i = 0; i < size / sizeof(ids[0]); i++) {
        CFStringRef name = NULL;
        if (!GET(ids[i], kAudioObjectPropertyName, name) || !name) continue;
        bool match = CFEqual(name, CFSTR("BlackHole 2ch"));
        CFRelease(name);
        if (match) {
            if (found) return 0;
            found = ids[i];
        }
    }
    return found;
}

static bool idle(AudioDeviceID id) {
    UInt32 transport, busy;
    return GET(id, kAudioDevicePropertyTransportType, transport) &&
           transport == kAudioDeviceTransportTypeVirtual &&
           GET(id, kAudioDevicePropertyDeviceIsRunningSomewhere, busy) && !busy;
}

static bool check(Probe *p) {
    Float64 rate;
    AudioValueRange range;
    if (!p->id || !idle(p->id) ||
        !GET(p->id, kAudioDevicePropertyNominalSampleRate, rate) || rate != Rate ||
        !GET(p->id, kAudioDevicePropertyBufferFrameSize, p->original) ||
        !GET(p->id, kAudioDevicePropertyBufferFrameSizeRange, range) ||
        p->frames < range.mMinimum || p->frames > range.mMaximum)
        return false;
    for (int i = 0; i < 2; ++i) {
        AudioObjectPropertyAddress addr = GLOBAL(kAudioDevicePropertyStreamFormat);
        addr.mScope = i ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput;
        AudioStreamBasicDescription fmt;
        UInt32 size = sizeof fmt;
        if (AudioObjectGetPropertyData(p->id, &addr, 0, NULL, &size, &fmt) ||
            size != sizeof fmt || fmt.mFormatID != kAudioFormatLinearPCM ||
            !(fmt.mFormatFlags & kAudioFormatFlagIsFloat) || fmt.mBitsPerChannel != 32 ||
            fmt.mChannelsPerFrame != 2 || fmt.mBytesPerFrame != 8 || fmt.mSampleRate != Rate)
            return false;
    }
    return true;
}

static bool set_frames(AudioDeviceID id, UInt32 frames) {
    if (!idle(id) || AudioObjectSetPropertyData(id, &GLOBAL(kAudioDevicePropertyBufferFrameSize),
                                               0, NULL, sizeof frames, &frames))
        return false;
    for (int i = 0; i < 100; ++i) {
        UInt32 actual;
        if (GET(id, kAudioDevicePropertyBufferFrameSize, actual) && actual == frames)
            return true;
        usleep(10000);
    }
    return false;
}

static bool stereo(const AudioBufferList *list, UInt32 frames) {
    return list && list->mNumberBuffers == 1 && list->mBuffers[0].mData &&
           list->mBuffers[0].mNumberChannels == 2 && list->mBuffers[0].mDataByteSize == frames * 8;
}

// Non-wrapping stereo frame IDs, disjoint by device and exactly representable
// as Float32 for the entire trial. Compare positions within the same IOProc.
static OSStatus cycle(AudioDeviceID id, const AudioTimeStamp *now, const AudioBufferList *in,
                      const AudioTimeStamp *it, AudioBufferList *out, const AudioTimeStamp *ot,
                      void *context) {
    Probe *p = context;
    if (!stereo(in, p->frames) || !stereo(out, p->frames) || p->seq + p->frames >= Tag) {
        if (out) for (UInt32 i = 0; i < out->mNumberBuffers; i++) {
            AudioBuffer *b = &out->mBuffers[i];
            if (b->mData) memset(b->mData, 0, b->mDataByteSize);
        }
        p->wrongSize++;
        return 0;
    }
    const float *src = in->mBuffers[0].mData;
    float *dst = out->mBuffers[0].mData;
    for (UInt32 j = 0; j < p->frames; ++j) {
        float x = src[2*j], y = src[2*j+1];
        UInt32 seq = ++p->seq;
        dst[2*j] = (p->tag + seq) * 0x1p-30f;
        dst[2*j+1] = -dst[2*j];
        if (seq <= Rate) continue;
        if (!x && !y) {
            p->silent++;
            continue;
        }
        double code = x * 0x1p30 - p->tag;
        if (!(code >= 1 && code <= seq) || code != (UInt32)code || y != -x) {
            p->corrupt++;
            continue;
        }
        UInt32 v = (UInt32)code;
        if (p->previous && v > p->previous + 1) p->dropped += v - p->previous - 1;
        if (v <= p->previous) p->repeated++;
        else p->previous = v;
        UInt32 lag = seq - v;
        if (lag < MaxLag) p->lag[lag]++;
        else p->overflow++;
        p->valid++;
    }
    return 0;
}

int begin(const char *uid, UInt32 frames, int reverse) {
    if (strncmp(uid, "dev.amas.audiorouter.", 21) || !getenv("AR_BENCH_UID") || strcmp(uid, getenv("AR_BENCH_UID")) ||
        !frames || frames > 512) return -1;
    memset(probes, 0, sizeof probes);
    probes[0].id = find_uid(uid);
    probes[1].id = blackhole();
    probes[1].tag = Tag;
    if (probes[0].id == probes[1].id) return -1;
    for (int i = 0; i < 2; i++) {
        Probe *p = &probes[i];
        p->frames = frames;
        if (!check(p)) {
            fprintf(stderr, "%s must be idle virtual 48 kHz stereo Float32 supporting %u frames\n",
                    i ? "BlackHole 2ch" : "AR-Bench", frames);
            return -1;
        }
    }
    for (int i = 0; i < 2; i++) {
        Probe *p = &probes[i];
        if (p->original != frames) {
            printf("device %u temporary buffer %u -> %u\n", p->id, p->original, frames);
            fflush(stdout);
            p->changed = true;
            if (!set_frames(p->id, frames)) return -2;
        }
    }
    for (int i = 0; i < 2; i++) {
        Probe *p = &probes[reverse ? 1-i : i];
        if (!idle(p->id) || AudioDeviceCreateIOProcID(p->id, cycle, p, &p->proc) ||
            AudioDeviceStart(p->id, p->proc)) return -3;
        p->running = true;
    }
    return 0;
}

static UInt32 quantile(Probe *p, UInt32 rank) {
    for (UInt32 i = 0; i < MaxLag; ++i) {
        if (rank < p->lag[i]) return i;
        rank -= p->lag[i];
    }
    return MaxLag;
}

// Always invoked from Python's finally, including partial startup. Stop both
// IOProcs before inspecting counters or restoring HAL's device-wide period.
int finish(int report) {
    int result = 0;
    for (int i = 1; i >= 0; --i) {
        Probe *p = &probes[i];
        if (p->running && AudioDeviceStop(p->id, p->proc)) result = -1;
        if (p->proc && AudioDeviceDestroyIOProcID(p->id, p->proc)) result = -1;
    }
    for (int i = 1; i >= 0; --i) {
        Probe *p = &probes[i];
        if (!p->changed) continue;
        for (int j = 0; j < 100 && !idle(p->id); ++j) usleep(10000);
        UInt32 actual;
        if (!GET(p->id, kAudioDevicePropertyBufferFrameSize, actual) ||
            (actual != p->original && !set_frames(p->id, p->original))) {
            fprintf(stderr, "RESTORE FAILED: device %u requires %u frames\n", p->id, p->original);
            result = -1;
        } else printf("verified device %u restored to %u frames\n", p->id, p->original);
    }
    if (result || !report) return result;
    for (int i = 0; i < 2; ++i) {
        Probe *p = &probes[i];
        printf("%s buffer=%u valid=%u silent=%u corrupt=%u dropped=%u repeated=%u "
               "sizeErrors=%u lagOverflow=%u lagFrames[min/median/max]=%u/%u/%u\n",
               i ? "BlackHole 2ch" : "AR-Bench", p->frames, p->valid, p->silent, p->corrupt,
               p->dropped, p->repeated, p->wrongSize, p->overflow,
               quantile(p, 0), quantile(p, p->valid / 2), quantile(p, p->valid - 1));
        if (!p->valid || p->silent || p->corrupt || p->dropped || p->repeated ||
            p->wrongSize || p->overflow) result = 1;
    }
    fflush(stdout);
    return result;
}
