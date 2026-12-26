// In-process microbenchmark of a matched WriteMix/ReadInput pair. No HAL server,
// clients, device installation, real-time scheduling or persistent storage.
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <dlfcn.h>
#include <err.h>
#include <pthread/qos.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

typedef AudioServerPlugInHostRef Host;
typedef AudioServerPlugInDriverRef Driver;
typedef AudioObjectID ID;
typedef AudioObjectPropertyAddress Address;
enum {
    Plugin = kAudioObjectPlugInObject,
    Global = kAudioObjectPropertyScopeGlobal,
    MaxFrames = 512,
    Warmup = 3,
    Batches = 101,
    Blocks = 2048
};
typedef struct {
    AudioServerPlugInHostInterface host;
    const char *name;
    Driver driver;
    ID device, input, output;
    double times[Batches];
} Target;

static void check(OSStatus status, const char *call) {
    if (status)
        errx(1, "%s failed: %d", call, status);
}
#define CALL(method, ...) check((*driver)->method(driver, __VA_ARGS__), #method)

static OSStatus changed(Host h, ID id, UInt32 count, const Address *a) { return 0; }
static OSStatus load(Host h, CFStringRef key, CFPropertyListRef *data) {
    *data = NULL;
    return 0;
}
static OSStatus save(Host h, CFStringRef key, CFPropertyListRef data) { return 0; }
static OSStatus remove_key(Host h, CFStringRef key) { return 0; }
static OSStatus configure(Host h, ID id, UInt64 action, void *info) {
    Driver driver = ((const Target *)h)->driver;
    return (*driver)->PerformDeviceConfigurationChange(driver, id, action, info);
}
static AudioServerPlugInHostInterface host = {changed, load, save, remove_key, configure};

static void get(Driver driver, ID id, UInt32 selector, UInt32 scope, UInt32 size, void *data) {
    Address addr = {selector, scope, 0};
    UInt32 actual;
    CALL(GetPropertyData, id, getpid(), &addr, 0, NULL, size, &actual, data);
    if (actual != size)
        errx(1, "selector %08x returned %u bytes, expected %u", selector, actual, size);
}

static void publish(Driver driver) {
    // arv2: owner header and a single little-endian record.
    struct {
        char owner[8], record_owner[8];
        UInt32 rate, channels;
        char name[128];
        UInt8 uuid[16];
    } wire = {"bench", "bench", 48000, 2, "Bench", {1}};
    _Static_assert(sizeof wire == 168, "arv2 size");
    CFDataRef data = CFDataCreate(NULL, (const UInt8 *)&wire, sizeof wire);
    Address addr = {'arv2', Global, 0};
    CALL(SetPropertyData, Plugin, getpid(), &addr, 0, NULL, sizeof data, &data);
    CFRelease(data);
}

static void setup(Target *target, const char *path, const char *name) {
    void *bundle = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!bundle)
        errx(1, "%s", dlerror());
    bool router = !strcmp(name, "AudioRouter");
    void *(*factory)(CFAllocatorRef, CFUUIDRef) =
        dlsym(bundle, router ? "AudioRouterDriverFactory" : "BlackHole_Create");
    if (!factory)
        errx(1, "%s", dlerror());
    Driver driver = factory(NULL, kAudioServerPlugInTypeUUID);
    if (!driver)
        errx(1, "factory failed");
    target->driver = driver;
    target->host = host;
    target->name = name;
    CALL(Initialize, &target->host);
    if (router)
        publish(driver);
    ID device, input, output;
    get(driver, Plugin, kAudioPlugInPropertyDeviceList, Global, sizeof device, &device);
    Address rate = {kAudioDevicePropertyNominalSampleRate, Global, 0};
    Float64 hz;
    get(driver, device, rate.mSelector, Global, sizeof hz, &hz);
    if (hz != 48000) {
        hz = 48000;
        CALL(SetPropertyData, device, getpid(), &rate, 0, NULL, sizeof hz, &hz);
        for (int i = 0; i < 100; ++i) {
            usleep(10000);
            get(driver, device, rate.mSelector, Global, sizeof hz, &hz);
            if (hz == 48000)
                break;
        }
    }
    get(driver, device, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput, sizeof input,
        &input);
    get(driver, device, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput, sizeof output,
        &output);
    target->device = device;
    target->input = input;
    target->output = output;
    ID streams[] = {input, output};
    for (int i = 0; i < 2; ++i) {
        AudioStreamBasicDescription fmt;
        get(driver, streams[i], kAudioStreamPropertyVirtualFormat, Global, sizeof fmt, &fmt);
        if (fmt.mSampleRate != 48000 || fmt.mChannelsPerFrame != 2 || fmt.mBytesPerFrame != 8 ||
            !(fmt.mFormatFlags & kAudioFormatFlagIsFloat))
            errx(1, "expected 48 kHz stereo Float32");
    }
}

static int compare(const void *a, const void *b) {
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

static void run_batch(Target *target, UInt32 frames, int batch) {
    Driver driver = target->driver;
    ID device = target->device, input = target->input, output = target->output;
    float src[MaxFrames * 2], dst[MaxFrames * 2];
    AudioServerPlugInIOCycleInfo cycle = {.mNominalIOBufferFrameSize = frames};
    cycle.mInputTime.mFlags = cycle.mOutputTime.mFlags = kAudioTimeStampSampleTimeValid;
    cycle.mCurrentTime.mFlags = kAudioTimeStampSampleTimeValid;
    cycle.mIOCycleCounter = (batch + Warmup) * Blocks;
    // Change the signal every timed batch, and every block during warmup.
    for (UInt32 j = 0; j < frames * 2; ++j)
        src[j] = (float)(((batch + Warmup) * 1024 + j + 1) / 262144.0);
    memset(dst, 0, frames * 8);

    uint64_t start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    for (int i = 0; i < Blocks; ++i) {
        if (batch < 0) {
            for (UInt32 j = 0; j < frames * 2; ++j)
                src[j] = (float)((i * 1024 + j + 1) / 4194304.0);
            memset(dst, 0, frames * 8);
        }
        double sample = cycle.mIOCycleCounter++ * frames;
        cycle.mCurrentTime.mSampleTime = sample;
        cycle.mInputTime.mSampleTime = cycle.mOutputTime.mSampleTime = sample;
        CALL(DoIOOperation, device, output, 1, kAudioServerPlugInIOOperationWriteMix, frames,
             &cycle, src, NULL);
        CALL(DoIOOperation, device, input, 1, kAudioServerPlugInIOOperationReadInput, frames,
             &cycle, dst, NULL);
        if (batch < 0 && memcmp(src, dst, frames * 8))
            errx(1, "%s: sample mismatch at %.0f (%u frames)", target->name, sample, frames);
    }
    uint64_t elapsed = clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start;
    if (memcmp(src, dst, frames * 8))
        errx(1, "%s: sample mismatch in batch %d (%u frames)", target->name, batch, frames);
    if (batch >= 0)
        target->times[batch] = (double)elapsed / Blocks;
}

static void measure(Target *targets, int count, UInt32 frames) {
    for (int i = 0; i < count; ++i) {
        Driver driver = targets[i].driver;
        CALL(StartIO, targets[i].device, 1);
    }
    // Both drivers run on this thread. Alternate AB/BA for adjacent samples.
    for (int batch = -Warmup; batch < Batches; ++batch) {
        for (int i = 0; i < count; ++i) {
            int index = batch % 2 ? count - 1 - i : i;
            run_batch(&targets[index], frames, batch);
        }
    }
    printf("%3u frames  verified\n", frames);
    if (count == 2) {
        double ratio[Batches];
        int faster = 0;
        for (int i = 0; i < Batches; ++i) {
            ratio[i] = targets[1].times[i] / targets[0].times[i];
            faster += ratio[i] < 1.0;
        }
        qsort(ratio, Batches, sizeof *ratio, compare);
        printf("  %s / %s paired median time ratio %.3f (%s faster in %d/%d)\n", targets[1].name,
               targets[0].name, ratio[Batches / 2], targets[1].name, faster, Batches);
    }
    for (int i = 0; i < count; ++i) {
        Driver driver = targets[i].driver;
        CALL(StopIO, targets[i].device, 1);
        double *times = targets[i].times;
        qsort(times, Batches, sizeof *times, compare);
        printf("  %-12s median %8.1f  p95 %8.1f ns/pair\n", targets[i].name, times[Batches / 2],
               times[Batches * 95 / 100]);
    }
}

// Replay identical mixed-period schedules in both installed binaries. This
// measures driver processing cost and continuity, excluding HAL scheduling.
static void mixed_schedule(Target *target, unsigned w, unsigned r) {
    Driver driver = target->driver;
    enum { trials = 51, duration = 65536, step = 7 };
    static float src[2 * (duration + trials * step + 2 * MaxFrames)], dst[2 * duration];
    double time[trials];
    unsigned lo = ~0u, hi = 0;
    for (unsigned k = 0; k < sizeof src / sizeof *src; ++k)
        src[k] = (k + 1) * 0x1p-20f;
    for (int phase = 0; phase < trials; ++phase) {
        CALL(StartIO, target->device, 1);
        unsigned written = 0, off = phase * step, read = off;
        AudioServerPlugInIOCycleInfo cycle = {0};
        memset(dst, 0, sizeof dst);
        uint64_t start = clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        while (read + r <= duration + off) {
            unsigned shorter = w < r ? w : r;
            unsigned required = read + r + shorter;
            // Model a conservative publication boundary shared by both drivers.
            while (written < required) {
                cycle.mNominalIOBufferFrameSize = w;
                cycle.mOutputTime.mSampleTime = written;
                CALL(DoIOOperation, target->device, target->output, 1,
                     kAudioServerPlugInIOOperationWriteMix, w, &cycle, src + 2 * written, NULL);
                written += w;
            }
            cycle.mInputTime.mSampleTime = read;
            cycle.mNominalIOBufferFrameSize = r;
            CALL(DoIOOperation, target->device, target->input, 1,
                 kAudioServerPlugInIOOperationReadInput, r, &cycle, dst + 2 * (read - off), NULL);
            read += r;
        }
        time[phase] = (clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - start) / (double)(read - off);
        unsigned adv = 0;
        while (adv <= 2 * MaxFrames && src[2 * (off + adv)] != dst[0])
            ++adv;
        bool router = !strcmp(target->name, "AudioRouter");
        if ((router && !adv) || adv > 2 * MaxFrames ||
            memcmp(src + 2 * (off + adv), dst, 8 * (read - off)))
            errx(1, "%s error %u:%u phase %u", target->name, w, r, off);
        if (adv < lo)
            lo = adv;
        if (adv > hi)
            hi = adv;
        CALL(StopIO, target->device, 1);
    }
    qsort(time, trials, sizeof *time, compare);
    printf("%s %u:%u verified, %u..%u frames ahead, median %.4f ns per frame\n", target->name, w, r,
           lo, hi, time[trials / 2]);
}

int main(int argc, char **argv) {
    if (argc != 3 && argc != 5)
        errx(1, "use scripts/bench-loopback.sh [bundle [bundle]]");
    int count = (argc - 1) / 2;
    check(pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0), "set thread QoS");
    Target targets[2] = {0};
    for (int i = 0; i < count; ++i)
        setup(&targets[i], argv[1 + i * 2], argv[2 + i * 2]);
    printf("48 kHz stereo, WriteMix + ReadInput, %d warmup + %d timed batches of %d pairs.\n"
           "Median and p95 of batch means. Checked warmup blocks and each batch's last block.\n",
           Warmup, Batches, Blocks);
    const UInt32 sizes[] = {15, 64, 128, 512};
    for (size_t i = 0; i < sizeof sizes / sizeof *sizes; ++i)
        measure(targets, count, sizes[i]);
    puts("Mixed periods, simulated publication schedule, 51 phases, up to 65536 frames each.");
    for (unsigned j = 0; j < 3; ++j) {
        for (int i = 0; i < count; ++i)
            mixed_schedule(&targets[i], sizes[j], 512);
        for (int i = 0; i < count; ++i)
            mixed_schedule(&targets[i], 512, sizes[j]);
    }
}
