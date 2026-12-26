// Run a single direction per process. The caller preflights both devices
// for other clients, starts the writer first and owns the private clock file.
#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <fcntl.h>
#include <mach/mach_time.h>
#include <math.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

enum { Rate = 48000, Mod = 1 << 20, Mask = Mod - 1, Capacity = 1 << 20 };
typedef _Atomic(uint64_t) Tick;
_Static_assert(ATOMIC_LLONG_LOCK_FREE == 2, "lock-free clock");
typedef struct {
    AudioDeviceID id;
    AudioDeviceIOProcID proc;
    UInt32 frames, original, tag, min, max, blocks, invalid, silent, corrupt, missing, valid;
    int64_t high;
    uint64_t dropped, repeated;
    bool writer;
    Tick *ticks;
    double us;
    unsigned na, nt, nb;
    double advance[Capacity], available[Capacity], latency[Rate * 122];
} Probe;
static Probe probe;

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
    OSStatus status = AudioObjectGetPropertyData(
        kAudioObjectSystemObject, &GLOBAL(kAudioHardwarePropertyTranslateUIDToDevice), sizeof uid,
        &uid, &size, &id);
    CFRelease(uid);
    return status ? 0 : id;
}

static AudioDeviceID blackhole(void) {
    AudioDeviceID ids[256], found = 0;
    UInt32 size = sizeof ids;
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &GLOBAL(kAudioHardwarePropertyDevices),
                                   0, NULL, &size, ids) ||
        size == sizeof ids)
        return 0;
    for (unsigned i = 0; i < size / sizeof(ids[0]); i++) {
        CFStringRef name = NULL;
        if (!GET(ids[i], kAudioObjectPropertyName, name) || !name)
            continue;
        bool match = CFEqual(name, CFSTR("BlackHole 2ch"));
        CFRelease(name);
        if (match) {
            if (found)
                return 0;
            found = ids[i];
        }
    }
    return found;
}

static bool is_virtual(AudioDeviceID id) {
    UInt32 transport;
    return GET(id, kAudioDevicePropertyTransportType, transport) &&
           transport == kAudioDeviceTransportTypeVirtual;
}

static bool check(Probe *p) {
    Float64 rate;
    AudioValueRange range;
    if (!p->id || !is_virtual(p->id) || !GET(p->id, kAudioDevicePropertyNominalSampleRate, rate) ||
        rate != Rate || !GET(p->id, kAudioDevicePropertyBufferFrameSize, p->original) ||
        !GET(p->id, kAudioDevicePropertyBufferFrameSizeRange, range) ||
        p->frames < range.mMinimum || p->frames > range.mMaximum)
        return false;
    for (int i = 0; i < 2; ++i) {
        AudioObjectPropertyAddress addr = GLOBAL(kAudioDevicePropertyStreamFormat);
        addr.mScope = i ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput;
        AudioStreamBasicDescription fmt;
        UInt32 size = sizeof fmt;
        if (AudioObjectGetPropertyData(p->id, &addr, 0, NULL, &size, &fmt) || size != sizeof fmt ||
            fmt.mFormatID != kAudioFormatLinearPCM ||
            !(fmt.mFormatFlags & kAudioFormatFlagIsFloat) || fmt.mBitsPerChannel != 32 ||
            fmt.mChannelsPerFrame != 2 || fmt.mBytesPerFrame != 8 || fmt.mSampleRate != Rate)
            return false;
    }
    return true;
}

static bool set_frames(AudioDeviceID id, UInt32 frames) {
    if (!is_virtual(id) ||
        AudioObjectSetPropertyData(id, &GLOBAL(kAudioDevicePropertyBufferFrameSize), 0, NULL,
                                   sizeof frames, &frames))
        return false;
    for (int i = 0; i < 100; ++i) {
        UInt32 actual;
        if (GET(id, kAudioDevicePropertyBufferFrameSize, actual) && actual == frames)
            return true;
        usleep(10000);
    }
    return false;
}

static OSStatus cycle(AudioDeviceID id, const AudioTimeStamp *now, const AudioBufferList *in,
                      const AudioTimeStamp *it, AudioBufferList *out, const AudioTimeStamp *ot,
                      void *context) {
    uint64_t tick = mach_absolute_time();
    Probe *p = context;
    int64_t latest = (int64_t)atomic_load_explicit(&p->ticks[Mod], memory_order_acquire);
    const AudioBufferList *list = p->writer ? out : in;
    const AudioTimeStamp *ts = p->writer ? ot : it;
    if (!list || list->mNumberBuffers != 1 || list->mBuffers[0].mNumberChannels != 2 ||
        !list->mBuffers[0].mData || list->mBuffers[0].mDataByteSize % 8 || !ts ||
        !(ts->mFlags & kAudioTimeStampSampleTimeValid) || !(fabs(ts->mSampleTime) < 0x1p53) ||
        ts->mSampleTime != (int64_t)ts->mSampleTime) {
        p->invalid++;
        if (p->writer && out)
            for (UInt32 j = 0; j < out->mNumberBuffers; ++j) {
                AudioBuffer *b = &out->mBuffers[j];
                if (b->mData)
                    memset(b->mData, 0, b->mDataByteSize);
            }
        return 0;
    }
    unsigned n = list->mBuffers[0].mDataByteSize / 8;
    int64_t start = (int64_t)ts->mSampleTime;
    float *data = list->mBuffers[0].mData;
    if (n < p->min)
        p->min = n;
    if (n > p->max)
        p->max = n;
    p->blocks++;
    if (p->writer) {
        for (unsigned j = 0; j < n; ++j) {
            unsigned slot = (start + j) & Mask;
            data[2 * j] = (slot + p->tag + 1) * 0x1p-30f;
            data[2 * j + 1] = -data[2 * j];
            atomic_store_explicit(&p->ticks[slot], tick, memory_order_release);
        }
        atomic_store_explicit(&p->ticks[Mod], (uint64_t)(start + n), memory_order_release);
        return 0;
    }
    unsigned block = ++p->nb;
    if (block <= Capacity)
        p->available[block - 1] = latest - (start + n);
    bool measured = false;
    for (unsigned j = 0; j < n; ++j) {
        float x = data[2 * j], y = data[2 * j + 1];
        if (!x && !y) {
            p->silent++;
            continue;
        }
        double value = x * 0x1p30 - p->tag - 1;
        if (!(value >= 0 && value <= Mask) || value != (unsigned)value || y != -x) {
            p->corrupt++;
            continue;
        }
        unsigned slot = (unsigned)value;
        int64_t pos = start + j;
        int advance = (int)((slot - pos + Mod / 2) & Mask) - Mod / 2;
        int64_t source = pos + advance;
        if (p->valid && source > p->high + 1)
            p->dropped += source - p->high - 1;
        if (p->valid && source <= p->high)
            p->repeated++;
        else
            p->high = source;
        p->valid++;
        if (!measured && p->na < Capacity) {
            measured = true;
            p->advance[p->na++] = advance;
        }
        if (p->nt >= Rate * 122) {
            p->invalid++;
            continue;
        }
        uint64_t sent = atomic_load_explicit(&p->ticks[slot], memory_order_acquire);
        if (!sent || sent > tick || (tick - sent) * p->us >= 1e6 * (Mod / 2) / Rate)
            p->missing++;
        else
            p->latency[p->nt++] = (tick - sent) * p->us;
    }
    return 0;
}

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}
static void stats(double *a, unsigned n) {
    if (!n) {
        printf("null");
        return;
    }
    qsort(a, n, sizeof *a, compare);
    printf("{\"min\":%.3f,\"p50\":%.3f,\"p95\":%.3f,\"p99\":%.3f,\"max\":%.3f}", a[0], a[n / 2],
           a[n * 95 / 100], a[n * 99 / 100], a[n - 1]);
}

static volatile sig_atomic_t quit;
static void interrupt(int sig) { quit = 1; }

static bool clock_file(Probe *p) {
    const char *path = getenv("MIXED_CLOCK");
    if (!path || !*path)
        return false;
    int fd = open(path, O_NOFOLLOW | (p->writer ? O_RDWR | O_CREAT : O_RDONLY), 0600);
    if (fd < 0)
        return false;
    struct stat st;
    size_t bytes = (Mod + 1) * sizeof(Tick);
    bool ok = !fstat(fd, &st) && S_ISREG(st.st_mode) && st.st_uid == geteuid() && st.st_nlink == 1;
    if (ok)
        ok = p->writer ? !ftruncate(fd, bytes) : st.st_size == (off_t)bytes;
    if (ok) {
        p->ticks = mmap(NULL, bytes, PROT_READ | (p->writer ? PROT_WRITE : 0), MAP_SHARED, fd, 0);
        ok = p->ticks != MAP_FAILED;
    }
    close(fd);
    if (!ok)
        return false;
    // Pre-touch pages before starting I/O. No system calls in the data path.
    for (unsigned j = 0; j <= Mod; ++j) {
        if (p->writer)
            atomic_init(&p->ticks[j], 0);
        else
            (void)atomic_load_explicit(&p->ticks[j], memory_order_relaxed);
    }
    return true;
}

int main(int argc, char **argv) {
    if ((argc == 3 && !strcmp(argv[1], "idle")) || (argc == 4 && !strcmp(argv[1], "restore"))) {
        Probe *p = &probe;
        if (strcmp(argv[2], "blackhole") &&
            (strncmp(argv[2], "dev.amas.audiorouter.", 21) || !getenv("AR_BENCH_UID") || strcmp(argv[2], getenv("AR_BENCH_UID"))))
            return 2;
        p->id = !strcmp(argv[2], "blackhole") ? blackhole() : find_uid(argv[2]);
        UInt32 busy;
        if (!p->id || !GET(p->id, kAudioDevicePropertyBufferFrameSize, p->frames))
            return 2;
        if (argc == 4)
            p->frames = atoi(argv[3]);
        if (!check(p) || !GET(p->id, kAudioDevicePropertyDeviceIsRunningSomewhere, busy) || busy)
            return 2;
        if (p->original != p->frames && !set_frames(p->id, p->frames))
            return 2;
        printf("%u\n", p->frames);
        return 0;
    }
    if (argc != 6 || (strcmp(argv[1], "writer") && strcmp(argv[1], "reader")) ||
        (strcmp(argv[2], "blackhole") &&
         (strncmp(argv[2], "dev.amas.audiorouter.", 21) || !getenv("AR_BENCH_UID") || strcmp(argv[2], getenv("AR_BENCH_UID")))) ||
        (strcmp(argv[5], "0") && strcmp(argv[5], "1")))
        return 2;
    Probe *p = &probe;
    p->writer = !strcmp(argv[1], "writer");
    // Prefault the reader's sample history before entering the IOProc.
    if (!p->writer)
        memset(p, 0, sizeof *p);
    p->tag = atoi(argv[5]) * Mod;
    p->frames = atoi(argv[3]);
    p->min = UINT32_MAX;
    double seconds = atof(argv[4]);
    if (!(seconds >= 1 && seconds <= (p->writer ? 122 : 120)) || p->frames < 8 || p->frames > 4096)
        return 2;
    p->id = !strcmp(argv[2], "blackhole") ? blackhole() : find_uid(argv[2]);
    if (!check(p) || !clock_file(p)) {
        fprintf(stderr, "check virtual device, 48 kHz stereo, buffer range and MIXED_CLOCK\n");
        return 2;
    }
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    p->us = (double)tb.numer / tb.denom / 1000;
    signal(SIGINT, interrupt);
    signal(SIGTERM, interrupt);
    signal(SIGHUP, interrupt);
    int result = 2;
    double duration = 0;
    bool changed = p->original != p->frames;
    if (changed && !set_frames(p->id, p->frames))
        goto cleanup;
    if (AudioDeviceCreateIOProcID(p->id, cycle, p, &p->proc))
        goto cleanup;
    AudioObjectPropertyAddress a = GLOBAL(kAudioDevicePropertyIOProcStreamUsage);
    a.mScope = p->writer ? kAudioObjectPropertyScopeInput : kAudioObjectPropertyScopeOutput;
    AudioHardwareIOProcStreamUsage usage = {(void *)p->proc, 1, {0}};
    OSStatus status = AudioObjectSetPropertyData(p->id, &a, 0, NULL, sizeof usage, &usage);
    if (status) {
        fprintf(stderr, "IOProcStreamUsage failed %d\n", status);
        goto cleanup;
    }
    if (quit || AudioDeviceStart(p->id, p->proc))
        goto cleanup;
    uint64_t start = mach_absolute_time();
    do {
        usleep(10000);
        duration = (mach_absolute_time() - start) * p->us / 1e6;
    } while (!quit && duration < seconds);
    if (!AudioDeviceStop(p->id, p->proc) && !quit)
        result = 0;
cleanup:
    if (p->proc && AudioDeviceDestroyIOProcID(p->id, p->proc))
        result = 2;
    UInt32 actual;
    if (changed &&
        (!set_frames(p->id, p->original) ||
         !GET(p->id, kAudioDevicePropertyBufferFrameSize, actual) || actual != p->original)) {
        fprintf(stderr, "RESTORE FAILED device=%u original=%u\n", p->id, p->original);
        return 2;
    }
    if (result) {
        fprintf(stderr, "mixed HAL setup/stop failed\n");
        return result;
    }
    printf("{\"role\":\"%s\",\"frames\":%u,\"min_frames\":%u,\"max_frames\":%u,"
           "\"duration\":%.6f,\"blocks\":%u,\"invalid\":%u,\"valid\":%u,\"silent\":%u,"
           "\"corrupt\":%u,\"dropped\":%llu,\"repeated\":%llu,\"missing_clock\":%u,"
           "\"timed_frames\":%u,\"advance_frames\":",
           argv[1], p->frames, p->min, p->max, duration, p->blocks, p->invalid, p->valid, p->silent,
           p->corrupt, p->dropped, p->repeated, p->missing, p->nt);
    stats(p->advance, p->na);
    printf(",\"available_frames\":");
    stats(p->available, p->nb > Capacity ? Capacity : p->nb);
    printf(",\"latency_us\":");
    stats(p->latency, p->nt);
    puts("}");
    return !p->blocks || p->invalid || p->min != p->frames || p->max != p->frames;
}
