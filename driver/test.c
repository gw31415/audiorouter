// Load the signed bundle without installing it or touching system audio.
#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <assert.h>
#include <dispatch/dispatch.h>
#include <dlfcn.h>
#include <mach/mach_time.h>
#include <math.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

static AudioServerPlugInDriverRef driver;
#define D (*driver)
static const AudioObjectPropertyAddress table = {'arv2', kAudioObjectPropertyScopeGlobal, 0};
static const AudioObjectPropertyAddress list = {kAudioPlugInPropertyDeviceList,
                                                kAudioObjectPropertyScopeGlobal, 0};
// Simulate a HAL caller that cannot service a notification until the
// originating SetPropertyData call returns. Bound both sides of the wait.
static dispatch_semaphore_t delivered, callerReturned;
static atomic_uint notifications, retirements, streamChanges;
static void awaitSignals(dispatch_semaphore_t sem, unsigned count) {
    dispatch_time_t deadline = dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC);
    for (unsigned i = 0; i < count; i++)
        assert(!dispatch_semaphore_wait(sem, deadline));
}

static OSStatus changed(AudioServerPlugInHostRef host, AudioObjectID id, UInt32 n,
                        const AudioObjectPropertyAddress *a) {
    assert(!pthread_main_np());
    UInt32 size;
    if (id == 1) {
        assert((n == 2 || n == 3) && a[0].mSelector == list.mSelector);
        assert(a[1].mSelector == kAudioObjectPropertyOwnedObjects);
        if (n == 3)
            assert(a[2].mSelector == table.mSelector);
        else
            retirements++;
        assert(!D->GetPropertyDataSize(driver, id, 0, &list, 0, NULL, &size));
        notifications++;
    } else {
        awaitSignals(callerReturned, 1);
        assert(n == 1 && a[0].mSelector == kAudioStreamPropertyIsActive);
        assert(!D->GetPropertyDataSize(driver, id, 0, a, 0, NULL, &size));
        assert(size == sizeof(UInt32));
        streamChanges++;
    }
    dispatch_semaphore_signal(delivered);
    return 0;
}

static void toggleStream(AudioObjectID stream, UInt32 active) {
    AudioObjectPropertyAddress addr = {kAudioStreamPropertyIsActive,
                                       kAudioObjectPropertyScopeGlobal, 0};
    assert(!D->SetPropertyData(driver, stream, 0, &addr, 0, NULL, sizeof active, &active));
    // HAL owns the address. The asynchronous notification must carry a copy.
    addr.mSelector = 0;
    dispatch_semaphore_signal(callerReturned);
    awaitSignals(delivered, 1);
}

static const AudioServerPlugInHostInterface host = {.PropertiesChanged = changed};
typedef struct {
    UInt8 owner[8];
    UInt32 rate, channels;
    char name[128];
    UInt8 uuid[16];
} Record;

static OSStatus update(UInt8 owner, const Record *records, int count) {
    UInt8 token[8] = {owner};
    CFMutableDataRef request = CFDataCreateMutable(NULL, 0);
    CFDataAppendBytes(request, token, 8);
    if (count)
        CFDataAppendBytes(request, (const UInt8 *)records, count * sizeof(Record));
    OSStatus result = D->SetPropertyData(driver, 1, 0, &table, 0, NULL, sizeof request, &request);
    CFRelease(request);
    return result;
}
static UInt32 devices(AudioObjectID *ids, int desired) {
    UInt32 size;
    CFDataRef snapshot;
    assert(!D->GetPropertyData(driver, 1, 0, &table, 0, NULL, sizeof snapshot, &size, &snapshot));
    assert(size == sizeof snapshot && CFDataGetLength(snapshot) == (CFIndex)sizeof(Record) * desired);
    CFRelease(snapshot);
    assert(!D->GetPropertyData(driver, 1, 0, &list, 0, NULL, 64 * 4, &size, ids));
    return size / 4;
}
static void block(AudioObjectID id, bool read, double time, float *data, UInt32 frames) {
    AudioServerPlugInIOCycleInfo cycle = {0};
    cycle.mInputTime.mSampleTime = cycle.mOutputTime.mSampleTime = time;
    assert(!D->DoIOOperation(driver, id, id + (read ? 1 : 2), 1,
                             read ? kAudioServerPlugInIOOperationReadInput
                                  : kAudioServerPlugInIOOperationWriteMix,
                             frames, &cycle, data, NULL));
}
static void transfer(AudioObjectID id, bool read, double time, float *data) {
    block(id, read, time, data, 4);
}

enum { Ring = 16384, Offset = Ring - 37, Iterations = 2048, MaxSamples = 512 * 16 };
typedef struct {
    AudioObjectID id;
    unsigned frames, channels, step;
    atomic_uint published, ready;
} Race;
typedef struct {
    Race *race;
    bool oldest;
    unsigned hits, misses;
} Reader;

// Each lap, frame and channel has a distinct nonzero, exactly representable value.
static void pattern(float *buf, unsigned index, unsigned count) {
    for (unsigned i = 0; i < count; i++)
        buf[i] = (index * count + i + 1) / 16777216.f;
}

static void *listen(void *arg) {
    Reader *reader = arg;
    Race *r = reader->race;
    unsigned count = r->frames * r->channels;
    unsigned bytes = count * sizeof(float);
    float result[MaxSamples], expected[MaxSamples];
    static const float silence[MaxSamples];
    bool ready = false;
    for (;;) {
        unsigned index = atomic_load(&r->published);
        if (index == Iterations)
            break;
        // Target the block about to be overwritten, or the latest publication.
        unsigned depth = Ring / r->step;
        if (reader->oldest && index >= depth)
            index -= depth - 1;
        memset(result, 0xff, bytes);
        block(r->id, true, Offset + index * r->step, result, r->frames);
        if (!memcmp(result, silence, bytes)) {
            reader->misses++;
        } else {
            pattern(expected, index, count);
            assert(!memcmp(result, expected, bytes));
            reader->hits++;
        }
        if (!ready) {
            ready = true;
            r->ready++;
        }
    }
    return NULL;
}

static void stress(AudioObjectID id, unsigned channels, unsigned frames, unsigned step) {
    // With step == Ring, every block is a timestamp discontinuity that
    // reuses exactly the same memory. Otherwise the writer laps continuously.
    Race r = {.id = id, .frames = frames, .channels = channels, .step = step};
    Reader readers[2] = {{.race = &r}, {.race = &r, .oldest = true}};
    pthread_t threads[2];
    float signal[MaxSamples], result[MaxSamples];
    unsigned count = frames * channels, bytes = count * sizeof(float);
    pattern(signal, 0, count);
    block(id, false, Offset, signal, frames);
    block(id, true, Offset, result, frames);
    assert(!memcmp(signal, result, bytes));
    for (int i = 0; i < 2; i++)
        assert(!pthread_create(&threads[i], NULL, listen, &readers[i]));
    while (atomic_load(&r.ready) != 2)
        sched_yield();
    for (unsigned index = 1; index < Iterations; index++) {
        pattern(signal, index, count);
        block(id, false, Offset + index * step, signal, frames);
        atomic_store(&r.published, index);
    }
    atomic_store(&r.published, Iterations);
    for (int i = 0; i < 2; i++) {
        assert(!pthread_join(threads[i], NULL));
        assert(readers[i].hits);
    }
    block(id, true, Offset + (Iterations - 1) * step, result, frames);
    assert(!memcmp(signal, result, bytes));
    block(id, true, Offset + (Iterations - 1) * step - Ring, result, frames);
    memset(signal, 0, bytes);
    assert(!memcmp(signal, result, bytes));
    printf("%u channels, %u frames, step %u: %u intact, %u silent\n", channels, frames, step,
           readers[0].hits + readers[1].hits, readers[0].misses + readers[1].misses);
}

// Consecutive callbacks can split an atomic word and wrap the ring. Write
// partitions of one ramp, then read it back with unrelated block sizes.
static void splitWords(AudioObjectID id, unsigned channels) {
    enum { Count = 2 * 512 + 2 * 128 + 15 + 1 };
    const unsigned sizes[] = {1, 15, 128, 512, 127, 2, 511};
    float signal[Count * 16], result[Count * 16];
    pattern(signal, 0, Count * channels);
    for (unsigned start = Ring - 3; start <= Ring + 1; ++start) {
        unsigned at = 0;
        for (unsigned i = 0; i < sizeof sizes / sizeof *sizes; ++i) {
            block(id, false, start + at, signal + at * channels, sizes[i]);
            at += sizes[i];
        }
        assert(at == Count);
        memset(result, 0, sizeof result);
        block(id, true, start, result, 511);
        block(id, true, start + 511, result + 511 * channels, Count - 511);
        assert(!memcmp(signal, result, Count * channels * sizeof(float)));
    }
}

// Force a full table edit between writing and reading each block, even for
// periods outside the HAL client's negotiated range on this machine.
static void liveEdits(UInt32 frames) {
    Record pair[] = {{{3}, 48000, 2, "Keep", {1}}, {{3}, 48000, 2, "Toggle", {2}}};
    AudioObjectID ids[64];
    assert(!update(3, pair, 1));
    assert(devices(ids, 1) == 1);
    AudioObjectID keep = ids[0];
    assert(!D->StartIO(driver, keep, 1));
    float sent[1024], received[1024];
    for (UInt32 n = 0; n < 128; n++) {
        for (UInt32 i = 0; i < frames * 2; ++i)
            sent[i] = (n * 1024 + i + 1) / 262144.f;
        double time = Ring - 1 + n * frames;
        block(keep, false, time, sent, frames);
        UInt32 count = (n & 1) ? 1 : 2;
        assert(!update(3, pair, count));
        assert(devices(ids, count) == count && ids[0] == keep);
        block(keep, true, time, received, frames);
        assert(!memcmp(sent, received, frames * 2 * sizeof(float)));
    }
    assert(!D->StopIO(driver, keep, 1));
    assert(!update(3, NULL, 0));
    awaitSignals(delivered, 130);
}

// ReadInput precedes WriteMix in each 512-frame cycle. The newest complete
// output is one block ahead of input, never the as-yet unwritten current mix.
static void lowLatency(void) {
    enum { Frames = 512, Samples = Frames * 2 };
    Record pair[] = {{{4}, 48000, 2, "Latency", {3}}, {{4}, 48000, 2, "Unrelated", {4}}};
    AudioObjectID ids[64];
    assert(!update(4, pair, 1));
    assert(devices(ids, 1) == 1);
    AudioObjectID id = ids[0];
    for (unsigned session = 0; session < 3; session++) {
        // Automatic, then opted out, then automatic again. A flag change
        // takes effect only when the last client stops and I/O starts again.
        unsigned ahead = session == 1 ? 0 : 1;
        assert(!D->StartIO(driver, id, 1));
        assert(!D->StartIO(driver, id, 2));
        for (unsigned n = 0; n < 48; n++) {
            if (n == 12 && session < 2) {
                pair[0].channels ^= 0x80000000u;
                assert(!update(4, pair, 1));
                assert(devices(ids, 1) == 1 && ids[0] == id);
                assert(!D->StopIO(driver, id, 2));
                assert(!D->StartIO(driver, id, 2));
            }
            if (n == 20 || n == 28) {
                unsigned count = n == 20 ? 2 : 1;
                assert(!update(4, pair, count));
                assert(devices(ids, count) == count && ids[0] == id);
            }
            // Restart within the prior session's written interval to expose
            // stale samples. Each session also crosses a full ring boundary.
            double t = (session * 32 + n) * Frames;
            AudioServerPlugInIOCycleInfo cycle = {
                .mIOCycleCounter = n + 1,
                .mNominalIOBufferFrameSize = Frames,
                .mInputTime = {.mSampleTime = t, .mFlags = kAudioTimeStampSampleTimeValid},
                .mCurrentTime = {.mSampleTime = t + Frames, .mFlags = kAudioTimeStampSampleTimeValid},
                .mOutputTime = {.mSampleTime = t + 2 * Frames,
                                .mFlags = kAudioTimeStampSampleTimeValid}};
            float input[2][Samples], expected[Samples] = {0}, sent[Samples];
            memset(input, 0xff, sizeof input);
            for (unsigned i = 0; i < 2; i++)
                assert(!D->DoIOOperation(driver, id, id + 1, i + 1,
                                         kAudioServerPlugInIOOperationReadInput, Frames, &cycle,
                                         input[i], NULL));
            assert(!memcmp(input[0], input[1], sizeof expected));
            if (n >= 4)
                pattern(expected, session * 64 + n + ahead, Samples);
            if (n == 0 || n >= 4)
                assert(!memcmp(input[0], expected, sizeof expected));
            pattern(sent, session * 64 + n + 2, Samples);
            assert(!D->DoIOOperation(driver, id, id + 2, 1, kAudioServerPlugInIOOperationWriteMix,
                                     Frames, &cycle, sent, NULL));
        }
        assert(!D->StopIO(driver, id, 2));
        assert(!D->StopIO(driver, id, 1));
    }
    assert(!update(4, NULL, 0));
    awaitSignals(delivered, 10);
}

// An input client may start at 512 frames before the real writer joins
// with much smaller blocks. Never copy the unwritten part of a future block.
static void mixedPeriods(void) {
    Record d = {{5}, 48000, 2, "Mixed", {5}};
    AudioObjectID ids[64];
    assert(!update(5, &d, 1) && devices(ids, 1) == 1);
    AudioObjectID id = ids[0];
    assert(!D->StartIO(driver, id, 1));
    float pcm[4096], out[1024];
    for (unsigned i = 0; i < 4096; i++)
        pcm[i] = (i + 1) / 4096.f;
    AudioServerPlugInIOCycleInfo cycle = {.mNominalIOBufferFrameSize = 512};
    block(id, false, 0, pcm, 512);
    block(id, false, 512, pcm + 1024, 512);
    assert(!D->DoIOOperation(driver, id, id + 1, 1, kAudioServerPlugInIOOperationReadInput,
                             512, &cycle, out, NULL));
    assert(!memcmp(out, pcm + 1024, sizeof out));
    for (unsigned offset = 1024; offset < 1536; offset += 15)
        block(id, false, offset, pcm + offset * 2, 15);
    cycle.mInputTime.mSampleTime = 1024;
    assert(!D->DoIOOperation(driver, id, id + 1, 1, kAudioServerPlugInIOOperationReadInput,
                             512, &cycle, out, NULL));
    assert(!memcmp(out, pcm + 2048, sizeof out));
    assert(!D->StopIO(driver, id, 1));
    assert(!update(5, NULL, 0));
    awaitSignals(delivered, 2);
}

// Independent stable periods. At every read the writer has published at
// least one extra period of the faster side. The surplus varies with the relative phase.
// Compare both stereo channels against one continuous ramp across two wraps.
static void stableMixedPeriods(unsigned writer, unsigned reader, unsigned phase, bool sync) {
    Record d = {{6}, 48000, 2 | (sync ? 0x80000000u : 0), "Stable mixed", {6}};
    AudioObjectID ids[64];
    assert(!update(6, &d, 1) && devices(ids, 1) == 1);
    AudioObjectID id = ids[0];
    assert(!D->StartIO(driver, id, 1));

    enum { MaxPeriod = 4096, Duration = 2 * Ring + MaxPeriod };
    assert(writer <= MaxPeriod && reader <= MaxPeriod);
    static float ramp[2 * (Duration + 2 * MaxPeriod)];
    pattern(ramp, 0, sizeof ramp / sizeof *ramp);
    unsigned written = 0, lead = 0;
    for (unsigned t = phase; t + reader <= Duration; t += reader) {
        unsigned end = t + reader;
        unsigned shorter = writer < reader ? writer : reader;
        unsigned upper = writer * ((end + shorter + writer - 1) / writer);
        // When a faster reader joins, HAL can split subsequent writes
        // on the reader's boundaries. The initial phase then disappears.
        unsigned step = writer;
        if (writer > reader && t > phase && phase) {
            step = reader;
            upper = end + reader;
        }
        while (written < upper) {
            unsigned count = upper - written < step ? upper - written : step;
            block(id, false, written, ramp + 2 * written, count);
            written += count;
        }
        AudioServerPlugInIOCycleInfo cycle = {
            .mIOCycleCounter = t / reader + 1,
            .mNominalIOBufferFrameSize = reader,
            .mInputTime = {.mSampleTime = t, .mFlags = kAudioTimeStampSampleTimeValid},
            .mCurrentTime = {.mSampleTime = end, .mFlags = kAudioTimeStampSampleTimeValid},
            .mOutputTime = {.mSampleTime = end + reader, .mFlags = kAudioTimeStampSampleTimeValid}};
        float out[2 * MaxPeriod];
        memset(out, 0xff, 2 * reader * sizeof *out);
        assert(!D->DoIOOperation(driver, id, id + 1, 1, kAudioServerPlugInIOOperationReadInput,
                                 reader, &cycle, out, NULL));
        // The first callback already has a full, aligned write history.
        // Infer the chosen advance once, then require that exact mapping.
        if (t == phase && !sync) {
            lead = 1;
            while (lead < 2 * shorter && out[0] != ramp[2 * (t + lead)])
                ++lead;
            assert(lead < 2 * shorter);
        }
        assert(!memcmp(out, ramp + 2 * (t + lead), 2 * reader * sizeof(float)));
    }
    assert(!D->StopIO(driver, id, 1));
    assert(!update(6, NULL, 0));
    awaitSignals(delivered, 2);
    printf("mixed writer %u reader %u phase %u: %u frames ahead\n", writer, reader, phase, lead);
}

static void checkClock(AudioObjectID id, UInt32 rate) {
    const AudioObjectPropertyAddress addr = {kAudioDevicePropertyZeroTimeStampPeriod,
                                             kAudioObjectPropertyScopeGlobal, 0};
    UInt32 period, size;
    assert(D->HasProperty(driver, id, 0, &addr));
    assert(!D->GetPropertyDataSize(driver, id, 0, &addr, 0, NULL, &size));
    assert(size == sizeof period);
    assert(!D->GetPropertyData(driver, id, 0, &addr, 0, NULL, sizeof period, &size, &period));
    assert(size == sizeof period && period >= 10923 && period == 16384);

    mach_timebase_info_data_t tb;
    assert(mach_timebase_info(&tb) == KERN_SUCCESS);
    double hz = 1e9 * tb.denom / tb.numer;
    double periodTicks = period * hz / rate;
    Float64 sample[2];
    UInt64 time[2], seed[2];
    for (int i = 0; i < 2; i++) {
        UInt64 before = mach_absolute_time();
        assert(!D->GetZeroTimeStamp(driver, id, 1, &sample[i], &time[i], &seed[i]));
        UInt64 after = mach_absolute_time();
        assert(sample[i] >= 0 && fmod(sample[i], period) == 0);
        assert(time[i] <= after && time[i] + periodTicks + 2 >= before);
        if (i == 0) {
            // One bounded sleep past the next boundary. Never poll a stalled clock.
            UInt64 target = time[0] + (UInt64)(periodTicks + hz * 0.002);
            assert(target < after + hz);
            assert(mach_wait_until(target) == KERN_SUCCESS);
        }
    }
    assert(seed[0] == seed[1]);
    assert(sample[1] > sample[0] && time[1] > time[0]);
    // A delayed wake may span multiple periods. Allow rounding to host ticks.
    double expected = (sample[1] - sample[0]) * hz / rate;
    assert(fabs((double)(time[1] - time[0]) - expected) <= 2);
}

int main(void) {
    void *bundle = dlopen("build/AudioRouter.driver/Contents/MacOS/AudioRouter", RTLD_NOW);
    if (!bundle) {
        puts(dlerror());
        return 1;
    }
    void *(*factory)(CFAllocatorRef, CFUUIDRef) = dlsym(bundle, "AudioRouterDriverFactory");
    assert(factory);
    delivered = dispatch_semaphore_create(0);
    callerReturned = dispatch_semaphore_create(0);
    driver = factory(NULL, kAudioServerPlugInTypeUUID);
    assert(driver && !D->Initialize(driver, &host));
    AudioObjectID ids[64];
    assert(!devices(ids, 0));
    Record a = {{0xab}, 44100, 2, "音声", {7}}, b = {{2}, 48000, 2, "Second", {8}};
    assert(!update(0xab, &a, 1));
    assert(!update(2, &b, 1));
    assert(update(2, &a, 1));
    assert(devices(ids, 2) == 2);
    AudioObjectID first = ids[0], second = ids[1];
    awaitSignals(delivered, 2);
    assert(notifications == 2);
    toggleStream(first + 1, 0);
    toggleStream(first + 1, 1);
    assert(streamChanges == 2);
    AudioObjectPropertyAddress uidAddr = {kAudioDevicePropertyDeviceUID,
                                          kAudioObjectPropertyScopeGlobal, 0};
    CFStringRef uid;
    UInt32 size;
    assert(!D->GetPropertyData(driver, first, 0, &uidAddr, 0, NULL, sizeof uid, &size, &uid));
    assert(CFEqual(uid, CFSTR("dev.amas.audiorouter.07000000000000000000000000000000")));
    CFRelease(uid);
    assert(!D->StartIO(driver, first, 1));
    assert(!D->StartIO(driver, second, 1));
    checkClock(first, a.rate);
    checkClock(second, b.rate);
    a.channels = 1;
    assert(update(0xab, &a, 1));
    a.channels = 2;
    float audio[] = {1, 2, 3, 4, 5, 6, 7, 8}, out[8], zero[8] = {0};
    transfer(first, false, 16382, audio);
    transfer(first, true, 16382, out);
    assert(!memcmp(out, audio, sizeof out));
    // A reader can ask for a different period or straddle either edge.
    transfer(first, true, 16380, out);
    assert(!memcmp(out, zero, 16) && !memcmp(out + 4, audio, 16));
    transfer(first, true, 16384, out);
    assert(!memcmp(out, audio + 4, 16) && !memcmp(out + 4, zero, 16));
    transfer(first, false, 16386, audio);
    transfer(first, true, 16384, out);
    assert(!memcmp(out, audio + 4, 16) && !memcmp(out + 4, audio, 16));
    // After a timestamp jump the old range must no longer be readable.
    transfer(first, false, 20000, audio);
    transfer(first, true, 16382, out);
    assert(!memcmp(out, zero, sizeof out));
    transfer(first, false, 16382, audio);
    transfer(first, true, 16382 + 16384, out);
    assert(!memcmp(out, zero, sizeof out));
    transfer(second, true, 16382, out);
    assert(!memcmp(out, zero, sizeof out));
    assert(!update(0xab, NULL, 0) && devices(ids, 1) == 2);
    assert(!update(0xab, &a, 1));
    assert(!D->StopIO(driver, first, 1));
    assert(devices(ids, 2) == 2 && ids[0] == first);
    assert(!D->StartIO(driver, first, 1));
    transfer(first, true, 16382, out);
    assert(!memcmp(out, zero, sizeof out));
    assert(!update(0xab, NULL, 0));
    assert(!D->StopIO(driver, first, 1));
    assert(devices(ids, 1) == 1 && ids[0] == second);
    assert(!D->StopIO(driver, second, 1));
    assert(!update(2, NULL, 0) && !devices(ids, 0));
    awaitSignals(delivered, 5);
    assert(notifications == 7 && retirements == 1);
    // Exercise odd channel counts as well as the packed stereo fast path.
    for (UInt32 channels = 1; channels <= 16; ++channels) {
        a.channels = channels;
        assert(!update(0xab, &a, 1));
        assert(devices(ids, 1) == 1);
        assert(!D->StartIO(driver, ids[0], 1));
        float signal[64], result[64];
        for (UInt32 i = 0; i < 4 * channels; i++)
            signal[i] = i / 64.f;
        transfer(ids[0], false, 16383, signal);
        transfer(ids[0], true, 16383, result);
        assert(!memcmp(signal, result, 4 * channels * sizeof(float)));
        splitWords(ids[0], channels);
        if (channels == 2 || channels == 3 || channels == 15 || channels == 16) {
            stress(ids[0], channels, 128, 128);
            stress(ids[0], channels, 512, 512);
            stress(ids[0], channels, 512, Ring);
        }
        assert(!D->StopIO(driver, ids[0], 1));
    }
    assert(!update(0xab, NULL, 0));
    awaitSignals(delivered, 17);
    assert(notifications == 24 && retirements == 1);
    liveEdits(128);
    liveEdits(512);
    lowLatency();
    mixedPeriods();
    const unsigned periods[][2] = {
        {15, 512}, {64, 512}, {128, 512}, {15, 16}, {63, 128}, {128, 192}, {15, 4096}, {2048, 4096}
    };
    for (int sync = 1; sync >= 0; --sync) {
        for (unsigned i = 0; i < sizeof periods / sizeof *periods; ++i) {
            for (unsigned phase = 0; phase < 64; phase += 21) {
                stableMixedPeriods(periods[i][0], periods[i][1], phase, sync);
                stableMixedPeriods(periods[i][1], periods[i][0], phase, sync);
            }
        }
    }
    strcpy(a.name, "Renamed");
    assert(!update(0xab, &a, 1));
    assert(devices(ids, 1) == 1);
    assert(!D->GetPropertyData(driver, ids[0], 0, &uidAddr, 0, NULL, sizeof uid, &size, &uid));
    assert(CFEqual(uid, CFSTR("dev.amas.audiorouter.07000000000000000000000000000000")));
    CFRelease(uid);
    memcpy(b.uuid, a.uuid, 16);
    assert(update(2, &b, 1)); // UUID collision under a distinct name and owner.
    assert(!update(0xab, NULL, 0));
    // Microphone mode keeps its public UID, with a separate hidden sink.
    a.channels = 0x40000002u;
    assert(!update(0xab, &a, 1));
    assert(devices(ids, 1) == 2);
    AudioObjectID mic = ids[0], sink = ids[1];
    AudioObjectPropertyAddress hidden = {kAudioDevicePropertyIsHidden, kAudioObjectPropertyScopeGlobal, 0};
    AudioObjectPropertyAddress streams = {kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput, 0};
    UInt32 value;
    assert(!D->GetPropertyData(driver, mic, 0, &hidden, 0, NULL, 4, &size, &value) && !value);
    assert(!D->GetPropertyData(driver, sink, 0, &hidden, 0, NULL, 4, &size, &value) && value);
    assert(!D->GetPropertyDataSize(driver, mic, 0, &streams, 0, NULL, &size) && !size);
    assert(!D->GetPropertyData(driver, sink, 0, &streams, 0, NULL, 4, &size, &value) && value == mic + 2);
    streams.mScope = kAudioObjectPropertyScopeInput;
    assert(!D->GetPropertyDataSize(driver, sink, 0, &streams, 0, NULL, &size) && !size);
    assert(!D->GetPropertyData(driver, mic, 0, &uidAddr, 0, NULL, sizeof uid, &size, &uid));
    assert(CFEqual(uid, CFSTR("dev.amas.audiorouter.07000000000000000000000000000000")));
    CFRelease(uid);
    assert(!D->StartIO(driver, sink, 1));
    assert(!D->StartIO(driver, mic, 2));
    AudioServerPlugInIOCycleInfo stamp = {0};
    float send[8] = {1, 2, 3, 4}, receive[8] = {0};
    assert(!D->DoIOOperation(driver, sink, mic + 2, 1, kAudioServerPlugInIOOperationWriteMix,
                             4, &stamp, send, NULL));
    transfer(mic, true, 0, receive);
    assert(!memcmp(send, receive, sizeof send));
    a.channels = 2;
    assert(update(0xab, &a, 1));
    assert(!D->StopIO(driver, sink, 1));
    assert(!D->StopIO(driver, mic, 2));
    assert(!update(0xab, &a, 1));
    assert(devices(ids, 1) == 1);
    assert(!update(0xab, NULL, 0));
    puts("AudioRouter driver tests passed");
}
