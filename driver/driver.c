#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>

typedef AudioServerPlugInDriverRef Driver;
typedef AudioObjectID ID;
typedef AudioObjectPropertyAddress Address;
enum {
    Plugin = kAudioObjectPlugInObject,
    Table = 'arv2',
    MaxDevices = 32,
    Slots = 64,
    Frames = 16384,
    Channels = 16,
    // HAL derives the supported I/O buffer range from this clock period.
    // AudioServerPlugIn.h requires at least 10923 frames.
    Period = 16384
};
enum {
    // The existing arv2 records (no flag) get automatic timing.
    InputOnly = 0x40000000u,
    SyncToTimestamp = 0x80000000u,
    Undecided = UINT32_MAX
};
#define Invalid kAudioHardwareIllegalOperationError
#define BadID kAudioHardwareBadObjectError
#define BadSize kAudioHardwareBadPropertySizeError
#define Unknown kAudioHardwareUnknownPropertyError

// One atomic word holds four Float32 samples on Apple silicon. On Intel
// use 64-bit words to avoid a compare-and-swap loop on the audio thread.
#if defined(__arm64__)
typedef unsigned __int128 PCMWord;
#else
typedef UInt64 PCMWord;
#endif
_Static_assert(__atomic_always_lock_free(sizeof(PCMWord), 0), "lock-free PCM transfers");
enum { PairsPerWord = sizeof(PCMWord) / 8 };

// Both supported architectures are little endian.
typedef struct {
    UInt8 owner[8];
    UInt32 rate, channels;
    char name[128];
    UInt8 uuid[16];
} Record;
_Static_assert(sizeof(Record) == 160, "wire size");
_Static_assert(ATOMIC_LLONG_LOCK_FREE == 2 && ATOMIC_INT_LOCK_FREE == 2, "real-time atomics");

typedef struct {
    ID id;
    Record config;
    // Four IDs per slot: public device, input stream, output stream,
    // optional hidden writer. Both devices share the same clock and ring.
    CFStringRef name, uid, writerUID;
    UInt32 writers;
    UInt32 running;
    bool pending, syncNextStart;
    atomic_uint advance, writeFrames;
    atomic_bool active[2];
    UInt64 anchor, seed;
    double ticks;
    atomic_llong first, end;
    atomic_ullong epoch;
    // Keep streaming PCM traffic off the cache line containing the cursors.
    _Alignas(128) union {
        _Atomic(PCMWord) words[Frames * Channels / (2 * PairsPerWord)];
        atomic_uint single[Frames * Channels];
    } samples;
} Device;

static Device devices[Slots];
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static dispatch_queue_t storage;
static AudioServerPlugInHostRef host;
static CFDataRef desired;
static double ticksPerSecond;
static ID generation;
static const Address changed[] = {
    {kAudioPlugInPropertyDeviceList, kAudioObjectPropertyScopeGlobal, 0},
    {kAudioObjectPropertyOwnedObjects, kAudioObjectPropertyScopeGlobal, 0},
    {Table, kAudioObjectPropertyScopeGlobal, 0}};
static void notify(UInt32 count) {
    // HAL can hold its device registry lock during SetPropertyData and StopIO.
    // Let the originating call return independently of host-side re-enumeration.
    if (host && host->PropertiesChanged)
        dispatch_async(storage, ^{
          host->PropertiesChanged(host, Plugin, count, changed);
        });
}
static Device *lookup(ID id) {
    if (id < 2)
        return NULL;
    Device *d = &devices[((id - 2) / 4) % Slots];
    return d->id && id - d->id < (d->writerUID ? 4u : 3u) ? d : NULL;
}
static bool deviceID(Device *d, ID id) {
    return d && (id == d->id || (d->writerUID && id == d->id + 3));
}
static void retire(Device *d) {
    CFRelease(d->name);
    CFRelease(d->uid);
    if (d->writerUID) CFRelease(d->writerUID);
    d->writerUID = NULL;
    d->id = 0;
}
static CFStringRef makeUID(const Record *r) {
    const char hex[] = "0123456789abcdef";
    char token[33] = {0};
    for (int i = 0; i < 16; i++) {
        token[i * 2] = hex[r->uuid[i] >> 4];
        token[i * 2 + 1] = hex[r->uuid[i] & 15];
    }
    return CFStringCreateWithFormat(NULL, NULL, CFSTR("dev.amas.audiorouter.%s"), token);
}

// Validate and reserve the complete replacement before changing published IDs.
// Extra slots allow running devices to drain while their replacements are live.
static OSStatus replace(CFDataRef data, const UInt8 *owner) {
    CFIndex length = CFDataGetLength(data);
    if (length > MaxDevices * (CFIndex)sizeof(Record) || length % sizeof(Record))
        return BadSize;
    int count = length / sizeof(Record);
    Record records[MaxDevices];
    if (length)
        memcpy(records, CFDataGetBytePtr(data), length);
    CFStringRef names[MaxDevices] = {0}, uids[MaxDevices] = {0}, writers[MaxDevices] = {0};
    bool keep[Slots] = {0}, matched[MaxDevices] = {0}, sync[Slots] = {0};
    int needed = count;
    OSStatus result = Invalid;
    pthread_mutex_lock(&lock);
    if (owner) {
        for (int i = 0; i < count; i++)
            if (memcmp(owner, records[i].owner, 8))
                goto done;
        const UInt8 *old = CFDataGetBytePtr(desired);
        for (CFIndex i = 0; i < CFDataGetLength(desired); i += sizeof(Record)) {
            if (!memcmp(owner, old + i, 8))
                continue;
            if (count == MaxDevices)
                goto done;
            memcpy(&records[count++], old + i, sizeof(Record));
        }
        needed = count;
    }
    for (int i = 0; i < count; i++) {
        Record *r = &records[i];
        // Timing is a per-session preference, not part of the stream format.
        Record format = *r;
        format.channels &= ~(SyncToTimestamp | InputOnly);
        size_t n = strnlen(r->name, sizeof r->name);
        if (!n || n == 128 || (r->rate != 44100 && r->rate != 48000) ||
            !format.channels || format.channels > Channels)
            goto done;
        for (size_t j = n + 1; j < 128; j++)
            if (r->name[j])
                goto done;
        names[i] = CFStringCreateWithBytes(NULL, (UInt8 *)r->name, n, kCFStringEncodingUTF8, false);
        if (!names[i] || !memcmp(r->uuid, (UInt8[16]){0}, 16))
            goto done;
        for (int j = 0; j < i; j++)
            if (CFEqual(names[j], names[i]) || !memcmp(r->uuid, records[j].uuid, 16))
                goto done;
        for (int j = 0; j < Slots; j++) {
            Device *d = &devices[j];
            if (!d->id || (memcmp(r->uuid, d->config.uuid, 16) && !CFEqual(d->name, names[i])))
                continue;
            if (!!d->writerUID == !!(r->channels & InputOnly) && !memcmp(&format, &d->config, sizeof format)) {
                sync[j] = (r->channels & SyncToTimestamp) != 0;
                keep[j] = matched[i] = true;
                needed--;
            } else if (d->running)
                goto done;
        }
        if (!matched[i] && !(uids[i] = makeUID(r)))
            goto done;
        if (!matched[i] && (r->channels & InputOnly)) {
            writers[i] = CFStringCreateWithFormat(NULL, NULL, CFSTR("%@.writer"), uids[i]);
            if (!writers[i]) goto done;
        }
    }
    for (int j = 0; j < Slots; j++)
        if (!keep[j] && !devices[j].running)
            needed--;
    if (needed > 0)
        goto done;
    CFDataRef snapshot = CFDataCreate(NULL, (UInt8 *)records, count * sizeof(Record));
    if (!snapshot)
        goto done;
    for (int j = 0; j < Slots; j++) {
        Device *d = &devices[j];
        if (!d->id)
            continue;
        if (keep[j]) {
            d->syncNextStart = sync[j];
            d->pending = false;
        } else if (d->running)
            d->pending = true;
        else
            retire(d);
    }
    for (int i = 0; i < count; i++)
        if (!matched[i]) {
            int j = 0;
            while (devices[j].id)
                j++;
            Device *d = &devices[j];
            generation = (generation + 1) % (UINT32_MAX / (Slots * 4) - 1);
            d->id = 2 + 4 * (generation * Slots + j);
            d->pending = false;
            d->config = records[i];
            d->syncNextStart = (d->config.channels & SyncToTimestamp) != 0;
            d->config.channels &= ~(SyncToTimestamp | InputOnly);
            d->writerUID = writers[i];
            writers[i] = NULL;
            d->name = names[i];
            names[i] = NULL;
            d->uid = uids[i];
            uids[i] = NULL;
            d->active[0] = d->active[1] = true;
            d->ticks = ticksPerSecond / d->config.rate;
        }
    if (desired)
        CFRelease(desired);
    desired = snapshot;
    if (owner && host && host->WriteToStorage) {
        CFRetain(snapshot);
        dispatch_async(storage, ^{
          host->WriteToStorage(host, CFSTR("arv2"), snapshot);
          CFRelease(snapshot);
        });
    }
    result = 0;
done:
    pthread_mutex_unlock(&lock);
    for (int i = 0; i < count; i++) {
        if (names[i])
            CFRelease(names[i]);
        if (writers[i]) CFRelease(writers[i]);
        if (uids[i])
            CFRelease(uids[i]);
    }
    return result;
}
static OSStatus initialize(Driver driver, AudioServerPlugInHostRef h) {
    host = h;
    storage = dispatch_queue_create("dev.amas.audiorouter.storage", DISPATCH_QUEUE_SERIAL);
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    ticksPerSecond = 1e9 * tb.denom / tb.numer;
    desired = CFDataCreate(NULL, NULL, 0);
    CFPropertyListRef saved = NULL;
    if (h && h->CopyFromStorage && !h->CopyFromStorage(h, CFSTR("arv2"), &saved) && saved) {
        if (CFGetTypeID(saved) == CFDataGetTypeID())
            replace(saved, NULL);
        CFRelease(saved);
    }
    return 0;
}

// One property implementation for discovery, size and value queries. Caller holds lock.
static OSStatus property(ID id, const Address *a, UInt32 qs, const void *q, UInt32 cap,
                         UInt32 *size, void *out, Boolean *writable) {
    Device *d = lookup(id);
    if (!d && id != Plugin)
        return BadID;
    if (!a || !size)
        return Invalid;
    bool writer = d && id == d->id + 3;
    bool stream = d && !deviceID(d, id);
    bool input = stream && id == d->id + 1;
    UInt32 ch = d ? d->config.channels : 0;
    AudioObjectPropertySelector s = a->mSelector;
    if (writable)
        *writable = (id == Plugin && s == Table) ||
                    (stream && (s == kAudioStreamPropertyIsActive ||
                                s == kAudioStreamPropertyPhysicalFormat ||
                                s == kAudioStreamPropertyVirtualFormat)) ||
                    (d && !stream && s == kAudioDevicePropertyNominalSampleRate);
#define VALUE(type, ...)                                                                           \
    do {                                                                                           \
        type v = (__VA_ARGS__);                                                                    \
        *size = sizeof v;                                                                          \
        if (out) {                                                                                 \
            if (cap < sizeof v)                                                                    \
                return BadSize;                                                                    \
            memcpy(out, &v, sizeof v);                                                             \
        }                                                                                          \
        return 0;                                                                                  \
    } while (0)
#define U(...) VALUE(UInt32, __VA_ARGS__)
#define REF(x)                                                                                     \
    do {                                                                                           \
        if (out && cap >= sizeof(CFTypeRef))                                                       \
            CFRetain(x);                                                                           \
        VALUE(CFTypeRef, x);                                                                       \
    } while (0)
    ID list[Slots * 2];
    UInt32 n = 0;
    switch (s) {
    case kAudioObjectPropertyBaseClass:
        U(kAudioObjectClassID);
    case kAudioObjectPropertyClass:
        U(!d ? kAudioPlugInClassID : stream ? kAudioStreamClassID : kAudioDeviceClassID);
    case kAudioObjectPropertyOwner:
        U(!d ? 0 : stream ? d->id + (d->writerUID && !input ? 3 : 0) : Plugin);
    case kAudioObjectPropertyManufacturer:
        REF(CFSTR("AudioRouter"));
    case kAudioObjectPropertyName:
        REF(d ? d->name : CFSTR("AudioRouter"));
    case kAudioObjectPropertyOwnedObjects:
        if (stream)
            goto ids;
        break;
    }
    if (!d) {
        switch (s) {
        case Table:
            REF(desired);
        case kAudioObjectPropertyCustomPropertyInfoList:
            VALUE(AudioServerPlugInCustomPropertyInfo,
                  (AudioServerPlugInCustomPropertyInfo){
                      Table, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList, 0});
        case kAudioPlugInPropertyBundleID:
            REF(CFSTR("dev.amas.audiorouter.driver"));
        case kAudioPlugInPropertyResourceBundle:
            REF(CFSTR(""));
        case kAudioPlugInPropertyBoxList:
            goto ids;
        case kAudioPlugInPropertyTranslateUIDToBox:
            U(0);
        case kAudioPlugInPropertyTranslateUIDToDevice: {
            CFStringRef uid = NULL;
            if (out) {
                if (!q || qs != sizeof uid)
                    return BadSize;
                memcpy(&uid, q, sizeof uid);
                if (uid)
                    for (int j = 0; j < Slots; j++) {
                        Device *entry = &devices[j];
                        if (!entry->id) continue;
                        if (CFEqual(uid, entry->uid)) U(entry->id);
                        if (entry->writerUID && CFEqual(uid, entry->writerUID)) U(entry->id + 3);
                    }
            }
            U(0);
        }
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList:
            for (int j = 0; j < Slots; j++)
                if (devices[j].id) {
                    list[n++] = devices[j].id;
                    if (devices[j].writerUID) list[n++] = devices[j].id + 3;
                }
            goto ids;
        default:
            return Unknown;
        }
    }
    AudioValueRange rates = {d->config.rate, d->config.rate};
    if (stream) {
        AudioStreamBasicDescription format = {d->config.rate,
                                              kAudioFormatLinearPCM,
                                              kAudioFormatFlagsNativeFloatPacked,
                                              4 * ch,
                                              1,
                                              4 * ch,
                                              ch,
                                              32,
                                              0};
        switch (s) {
        case kAudioStreamPropertyIsActive:
            U(d->active[!input]);
        case kAudioStreamPropertyDirection:
            U(input);
        case kAudioStreamPropertyTerminalType:
            U(input ? kAudioStreamTerminalTypeMicrophone : kAudioStreamTerminalTypeSpeaker);
        case kAudioStreamPropertyStartingChannel:
            U(1);
        case kAudioStreamPropertyLatency:
            U(0);
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat:
            VALUE(AudioStreamBasicDescription, format);
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats:
            VALUE(AudioStreamRangedDescription, (AudioStreamRangedDescription){format, rates});
        default:
            return Unknown;
        }
    }
    switch (s) {
    case kAudioDevicePropertyDeviceUID:
        REF(writer ? d->writerUID : d->uid);
    case kAudioDevicePropertyModelUID:
        REF(CFSTR("dev.amas.audiorouter.virtual"));
    case kAudioDevicePropertyTransportType:
        U(kAudioDeviceTransportTypeVirtual);
    case kAudioDevicePropertyRelatedDevices:
        list[n++] = id;
        goto ids;
    case kAudioObjectPropertyOwnedObjects:
    case kAudioDevicePropertyStreams:
        if (!writer && a->mScope != kAudioObjectPropertyScopeOutput)
            list[n++] = d->id + 1;
        if ((!d->writerUID || writer) && a->mScope != kAudioObjectPropertyScopeInput)
            list[n++] = d->id + 2;
        goto ids;
    case kAudioDevicePropertyDeviceIsRunning:
        U(writer ? d->writers != 0 : d->running != d->writers);
    case kAudioDevicePropertyDeviceIsAlive:
    case kAudioDevicePropertyClockIsStable:
        U(1);
    case kAudioDevicePropertyDeviceCanBeDefaultDevice:
    case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
        U(!writer && (!d->writerUID || a->mScope != kAudioObjectPropertyScopeOutput));
    case kAudioDevicePropertyClockDomain:
    case kAudioDevicePropertyLatency:
    case kAudioDevicePropertySafetyOffset:
        U(0);
    case kAudioDevicePropertyIsHidden:
        U(writer);
    case kAudioObjectPropertyControlList:
        goto ids;
    case kAudioDevicePropertyNominalSampleRate:
        VALUE(Float64, rates.mMinimum);
    case kAudioDevicePropertyAvailableNominalSampleRates:
        VALUE(AudioValueRange, rates);
    case kAudioDevicePropertyPreferredChannelsForStereo:
        if (ch < 2)
            return Unknown;
        list[n++] = 1;
        list[n++] = 2;
        goto ids;
    case kAudioDevicePropertyPreferredChannelLayout: {
        *size = offsetof(AudioChannelLayout, mChannelDescriptions) +
                ch * sizeof(AudioChannelDescription);
        if (out) {
            if (cap < *size)
                return BadSize;
            memset(out, 0, *size);
            AudioChannelLayout *layout = out;
            layout->mNumberChannelDescriptions = ch;
            AudioChannelDescription *desc =
                (void *)((char *)out + offsetof(AudioChannelLayout, mChannelDescriptions));
            for (UInt32 i = 0; i < ch; i++)
                desc[i].mChannelLabel = ch == 1   ? kAudioChannelLabel_Mono
                                        : ch == 2 ? kAudioChannelLabel_Left + i
                                                  : kAudioChannelLabel_Discrete_0 + i;
        }
        return 0;
    }
    case kAudioDevicePropertyZeroTimeStampPeriod:
        U(Period);
    case kAudioDevicePropertyClockAlgorithm:
        U(kAudioDeviceClockAlgorithmRaw);
    default:
        return Unknown;
    }
ids:
    if (out) {
        if (n > cap / sizeof(ID))
            n = cap / sizeof(ID);
        memcpy(out, list, n * sizeof(ID));
    }
    *size = n * sizeof(ID);
    return 0;
}
static OSStatus get(Driver driver, ID id, pid_t pid, const Address *a, UInt32 qs, const void *q,
                    UInt32 cap, UInt32 *size, void *out) {
    pthread_mutex_lock(&lock);
    OSStatus err = property(id, a, qs, q, cap, size, out, NULL);
    pthread_mutex_unlock(&lock);
    return err;
}
static OSStatus sizeOf(Driver driver, ID id, pid_t pid, const Address *a, UInt32 qs, const void *q,
                       UInt32 *size) {
    return get(driver, id, pid, a, qs, q, 0, size, NULL);
}
static Boolean has(Driver driver, ID id, pid_t pid, const Address *a) {
    UInt32 size;
    return !sizeOf(driver, id, pid, a, 0, NULL, &size);
}
static OSStatus settable(Driver driver, ID id, pid_t pid, const Address *a, Boolean *value) {
    UInt32 size;
    pthread_mutex_lock(&lock);
    OSStatus err = property(id, a, 0, NULL, 0, &size, NULL, value);
    pthread_mutex_unlock(&lock);
    return err;
}
static OSStatus set(Driver driver, ID id, pid_t pid, const Address *a, UInt32 qs, const void *q,
                    UInt32 size, const void *data) {
    if (!a || !data)
        return Invalid;
    if (id == Plugin && a->mSelector == Table) {
        CFDataRef request;
        if (size != sizeof request)
            return BadSize;
        memcpy(&request, data, sizeof request);
        if (!request || CFGetTypeID(request) != CFDataGetTypeID())
            return Invalid;
        CFIndex len = CFDataGetLength(request);
        if (len < 8 || len > 8 + MaxDevices * (CFIndex)sizeof(Record))
            return BadSize;
        const UInt8 *bytes = CFDataGetBytePtr(request);
        CFDataRef payload = CFDataCreate(NULL, bytes + 8, len - 8);
        if (!payload)
            return Invalid;
        OSStatus err = replace(payload, bytes);
        CFRelease(payload);
        if (!err)
            notify(3);
        return err;
    }
    pthread_mutex_lock(&lock);
    UInt32 expected;
    Boolean allow;
    OSStatus err = property(id, a, qs, q, 0, &expected, NULL, &allow);
    bool changedActive = false;
    if (!err) {
        if (!allow)
            err = Invalid;
        else if (size != expected)
            err = BadSize;
        else if (a->mSelector == kAudioStreamPropertyIsActive) {
            Device *d = lookup(id);
            UInt32 active;
            memcpy(&active, data, sizeof active);
            changedActive = atomic_exchange(&d->active[id - d->id - 1], !!active) != !!active;
        } else {
            AudioStreamBasicDescription format;
            err = property(id, a, qs, q, sizeof format, &expected, &format, NULL);
            if (!err && memcmp(data, &format, expected))
                err = kAudioDeviceUnsupportedFormatError;
        }
    }
    pthread_mutex_unlock(&lock);
    if (changedActive && host && host->PropertiesChanged) {
        const Address address = *a;
        dispatch_async(storage, ^{
          host->PropertiesChanged(host, id, 1, &address);
        });
    }
    return err;
}

static OSStatus start(Driver driver, ID id, UInt32 client) {
    pthread_mutex_lock(&lock);
    Device *d = lookup(id);
    OSStatus err = BadID;
    if (deviceID(d, id)) {
        if (id != d->id) d->writers++;
        if (!d->running++) {
            d->first = d->end = 0;
            d->advance = d->syncNextStart ? 0 : Undecided;
            d->writeFrames = 0;
            memset(&d->samples, 0, Frames * d->config.channels * sizeof(Float32));
            d->anchor = mach_absolute_time();
            d->seed++;
        }
        err = 0;
    }
    pthread_mutex_unlock(&lock);
    return err;
}
static OSStatus stop(Driver driver, ID id, UInt32 client) {
    pthread_mutex_lock(&lock);
    Device *d = lookup(id);
    OSStatus err = BadID;
    bool removed = false;
    if (deviceID(d, id) && (id == d->id ? d->running > d->writers : d->writers > 0)) {
        if (id != d->id) d->writers--;
        if (!--d->running && d->pending) {
            retire(d);
            removed = true;
        }
        err = 0;
    }
    pthread_mutex_unlock(&lock);
    if (removed)
        notify(2);
    return err;
}

// HAL brackets real-time callbacks with StartIO and StopIO. During that interval
// slot identity, format and clock anchor are immutable even across table updates.
static OSStatus stamp(Driver driver, ID id, UInt32 client, Float64 *sample, UInt64 *time,
                      UInt64 *seed) {
    Device *d = lookup(id);
    if (!deviceID(d, id))
        return BadID;
    *sample = floor((mach_absolute_time() - d->anchor) / (Period * d->ticks)) * Period;
    *time = d->anchor + (UInt64)(*sample * d->ticks);
    *seed = d->seed;
    return 0;
}
static OSStatus will(Driver driver, ID id, UInt32 client, UInt32 op, Boolean *yes,
                     Boolean *inPlace) {
    Device *d = lookup(id);
    if (!deviceID(d, id)) return BadID;
    *yes = (op == kAudioServerPlugInIOOperationReadInput && id == d->id) ||
           (op == kAudioServerPlugInIOOperationWriteMix && (!d->writerUID || id != d->id));
    *inPlace = true;
    return 0;
}
static OSStatus boundary(Driver driver, ID id, UInt32 client, UInt32 op, UInt32 frames,
                         const AudioServerPlugInIOCycleInfo *cycle) {
    return 0;
}
// Only the HAL WriteMix producer modifies samples. Readers can overlap a
// wrap. Even a partial word must use the same atomic width as a full word,
// preserving the adjacent stereo pair at odd callback boundaries.
static inline void copyHalf(_Atomic(PCMWord) *p, bool read, char *buf, unsigned offset) {
    PCMWord bits = atomic_load_explicit(p, memory_order_relaxed);
    char *half = (char *)&bits + offset;
    if (read) {
        memcpy(buf, half, 8);
    } else {
        memcpy(half, buf, 8);
        atomic_store_explicit(p, bits, memory_order_relaxed);
    }
}

static inline void copyPairs(_Atomic(PCMWord) *ring, bool read, UInt32 offset, UInt32 pairs,
                             char *buf) {
    _Atomic(PCMWord) *p = ring + offset / PairsPerWord;
    if (offset % PairsPerWord) {
        copyHalf(p++, read, buf, 8);
        buf += 8;
        pairs--;
    }
    UInt32 count = pairs / PairsPerWord;
    if (read) {
#pragma clang loop unroll_count(8)
        for (UInt32 i = 0; i < count; ++i) {
            PCMWord bits = atomic_load_explicit(p + i, memory_order_relaxed);
            memcpy(buf + i * sizeof(bits), &bits, sizeof(bits));
        }
    } else {
#pragma clang loop unroll_count(8)
        for (UInt32 i = 0; i < count; ++i) {
            PCMWord bits;
            memcpy(&bits, buf + i * sizeof(bits), sizeof(bits));
            atomic_store_explicit(p + i, bits, memory_order_relaxed);
        }
    }
    if (pairs % PairsPerWord)
        copyHalf(p + count, read, buf + count * sizeof(PCMWord), 0);
}

// Publication of [first, end) and the epoch check in process() protect the
// entire block. The individual words only require relaxed atomic accesses.
// Inline the direction at the two call sites so the inner loops only load
// or only store atomic words. Buffer alignment is independent of ring alignment.
static inline __attribute__((always_inline)) void copyFrames(Device *d, bool read, UInt64 start,
                                                             UInt32 count, char *buf) {
    UInt32 ch = d->config.channels;
    while (count) {
        UInt32 pos = start & (Frames - 1);
        UInt32 n = count < Frames - pos ? count : Frames - pos;
        if (!(ch & 1)) {
            copyPairs(d->samples.words, read, pos * (ch / 2), n * (ch / 2), buf);
        } else {
            atomic_uint *p = d->samples.single + pos * ch;
            if (read) {
                for (UInt32 i = 0; i < n * ch; i++) {
                    UInt32 bits = atomic_load_explicit(p + i, memory_order_relaxed);
                    memcpy(buf + i * 4, &bits, 4);
                }
            } else {
                for (UInt32 i = 0; i < n * ch; i++) {
                    UInt32 bits;
                    memcpy(&bits, buf + i * 4, 4);
                    atomic_store_explicit(p + i, bits, memory_order_relaxed);
                }
            }
        }
        buf += n * ch * 4;
        start += n;
        count -= n;
    }
}

// WriteMix publishes W frames at a time. At consecutive reads the number
// of published frames beyond the requested end changes by k*W - R. All
// future margins thus have the same residue modulo gcd(W, R) while the
// two clocks and periods stay aligned. Compute it only at session startup.
static unsigned mixedAdvance(unsigned writer, unsigned reader, int64_t available) {
    if (!writer || available <= 0 || writer > Frames / 2 || reader > Frames / 2)
        return 0;
    // The first read may see almost a whole large write ahead, even
    // though later reads have only the shorter period to spare. Reserve
    // up to 12 frames for scheduling jitter, then use the phase residue
    // to find the smallest possible margin above that lower bound.
    unsigned shorter = writer < reader ? writer : reader;
    unsigned guard = (shorter + 2) / 3;
    if (guard > 12)
        guard = 12;
    unsigned floor = shorter - guard;
    if (available < floor)
        return (unsigned)available;
    // When a faster reader joins, the initial large writes can be
    // subdivided on the new period. Their old phase is no longer safe.
    if (writer > reader)
        return floor;
    unsigned a = writer, b = reader;
    while (b) {
        unsigned rem = a % b;
        a = b;
        b = rem;
    }
    return floor + (unsigned)((available - floor) % a);
}

static OSStatus process(Driver driver, ID id, ID stream, UInt32 client, UInt32 op, UInt32 frames,
                        const AudioServerPlugInIOCycleInfo *cycle, void *main, void *secondary) {
    Device *d = lookup(id);
    if (!deviceID(d, id))
        return BadID;
    bool read = op == kAudioServerPlugInIOOperationReadInput;
    if (!read && op != kAudioServerPlugInIOOperationWriteMix)
        return kAudioHardwareUnsupportedOperationError;
    if (!cycle || !main || (d->writerUID && read != (id == d->id)) ||
        stream != d->id + (read ? 1 : 2) || frames > Frames)
        return Invalid;
    UInt32 stride = d->config.channels * 4;
    double t = read ? cycle->mInputTime.mSampleTime : cycle->mOutputTime.mSampleTime;
    if (!isfinite(t) || fabs(t) >= 0x1p53 ||
        !atomic_load_explicit(&d->active[!read], memory_order_relaxed)) {
        if (read)
            memset(main, 0, frames * stride);
        return 0;
    }
    int64_t start = (int64_t)t, end = start + frames;
    if (!read) {
        int64_t previous = atomic_load_explicit(&d->end, memory_order_relaxed);
        if (start != previous) {
            // A discontinuity starts a new interval. Never join it to stale data.
            atomic_fetch_add_explicit(&d->epoch, 1, memory_order_relaxed);
            atomic_thread_fence(memory_order_release);
            atomic_store_explicit(&d->end, start, memory_order_relaxed);
            atomic_store_explicit(&d->first, start, memory_order_relaxed);
            atomic_fetch_add_explicit(&d->epoch, 1, memory_order_release);
        } else if (end - Frames > atomic_load_explicit(&d->first, memory_order_relaxed)) {
            atomic_store_explicit(&d->first, end - Frames, memory_order_relaxed);
        }
        atomic_thread_fence(memory_order_release);
        copyFrames(d, false, start, frames, main);
        atomic_store_explicit(&d->writeFrames, frames, memory_order_relaxed);
        atomic_store_explicit(&d->end, end, memory_order_release);
        return 0;
    }
    UInt64 epoch = atomic_load_explicit(&d->epoch, memory_order_acquire);
    if (epoch & 1) {
        memset(main, 0, frames * stride);
        return 0;
    }
    int64_t upper = atomic_load_explicit(&d->end, memory_order_acquire);
    int64_t lower = atomic_load_explicit(&d->first, memory_order_relaxed);
    // Choose a shared, fixed sample offset. Do not chase the write cursor
    // on every read: it moves in bursts and would skip or repeat frames.
    unsigned lead = atomic_load_explicit(&d->advance, memory_order_relaxed);
    if (lead == Undecided && frames && upper > lower) {
        unsigned written = atomic_load_explicit(&d->writeFrames, memory_order_relaxed);
        bool regular = cycle->mNominalIOBufferFrameSize == frames ||
                       cycle->mOutputTime.mSampleTime - t == 2.0 * frames;
        unsigned choice = 0;
        if (regular && written) {
            if (written == frames)
                choice = frames;
            else
                choice = mixedAdvance(written, frames, upper - end);
        }
        if (end + choice > upper && start >= lower)
            choice = 0;
        if (end + choice <= upper && end + choice > lower &&
            atomic_compare_exchange_strong_explicit(&d->advance, &lead, choice,
                                                    memory_order_relaxed, memory_order_relaxed))
            lead = choice;
    }
    if (lead && lead != Undecided) {
        if (end + lead <= upper) {
            start += lead;
            end += lead;
        } else {
            // Recede only on a missed deadline. Never track the producer
            // forward again within a session, even if the queue refills.
            unsigned written = atomic_load_explicit(&d->writeFrames, memory_order_relaxed);
            unsigned reduced = 0;
            if (written && written != frames && lead < written * 2 && upper > end)
                reduced = (unsigned)(upper - end) / 2;
            if (!atomic_compare_exchange_strong_explicit(&d->advance, &lead, reduced,
                                                         memory_order_relaxed, memory_order_relaxed))
                reduced = end + lead <= upper ? lead : 0;
            start += reduced;
            end += reduced;
        }
    }
    int64_t from = start > lower ? start : lower;
    int64_t to = end < upper ? end : upper;
    if (start < from || end > to)
        memset(main, 0, frames * stride);
    if (from < to) {
        copyFrames(d, true, from, (UInt32)(to - from), (char *)main + (from - start) * stride);
        atomic_thread_fence(memory_order_acquire);
        if (atomic_load_explicit(&d->first, memory_order_relaxed) > from ||
            atomic_load_explicit(&d->epoch, memory_order_relaxed) != epoch)
            memset(main, 0, frames * stride);
    }
    return 0;
}

static AudioServerPlugInDriverInterface iface;
static AudioServerPlugInDriverInterface *instance = &iface;
static atomic_uint refs = 1;
static ULONG retain(void *driver) { return ++refs; }
static ULONG release(void *driver) { return --refs; }
static HRESULT query(void *driver, REFIID iid, LPVOID *out) {
    if (!out)
        return E_POINTER;
    CFUUIDRef uuid = CFUUIDCreateFromUUIDBytes(NULL, iid);
    bool match =
        CFEqual(uuid, IUnknownUUID) || CFEqual(uuid, kAudioServerPlugInDriverInterfaceUUID);
    CFRelease(uuid);
    *out = match ? &instance : NULL;
    if (match)
        retain(driver);
    return match ? S_OK : E_NOINTERFACE;
}
static OSStatus create(Driver driver, CFDictionaryRef desc, const AudioServerPlugInClientInfo *info,
                       ID *id) {
    return kAudioHardwareUnsupportedOperationError;
}
static OSStatus destroy(Driver driver, ID id) { return kAudioHardwareUnsupportedOperationError; }
static OSStatus client(Driver driver, ID id, const AudioServerPlugInClientInfo *info) { return 0; }
static OSStatus config(Driver driver, ID id, UInt64 action, void *info) { return 0; }
static AudioServerPlugInDriverInterface iface = {
    NULL,   query,  retain, release, initialize, create,  destroy, client,
    client, config, config, has,     settable,   sizeOf,  get,     set,
    start,  stop,   stamp,  will,    boundary,   process, boundary};
void *AudioRouterDriverFactory(CFAllocatorRef allocator, CFUUIDRef type) {
    return type && CFEqual(type, kAudioServerPlugInTypeUUID) ? &instance : NULL;
}
