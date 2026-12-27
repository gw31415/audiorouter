#include <CoreAudio/AudioServerPlugIn.h>
#include <CoreFoundation/CoreFoundation.h>
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>
#include <AppCapture.h>
#include <CommonCrypto/CommonDigest.h>

typedef AudioServerPlugInDriverRef Driver;
typedef AudioObjectID ID;
typedef AudioObjectPropertyAddress Address;
enum {
    Plugin = kAudioObjectPlugInObject,
    MaxDevices = ACMaxDevices,
    Slots = 2 * MaxDevices,
    Frames = 16384,
    // HAL derives the supported I/O buffer range from this clock period.
    // AudioServerPlugIn.h requires at least 10923 frames.
    Period = 16384
};
#define Invalid kAudioHardwareIllegalOperationError
#define BadID kAudioHardwareBadObjectError
#define BadSize kAudioHardwareBadPropertySizeError
#define Unknown kAudioHardwareUnknownPropertyError

typedef ACInputRecord Record;
_Static_assert(ATOMIC_LLONG_LOCK_FREE == 2 && ATOMIC_BOOL_LOCK_FREE == 2, "real-time atomics");

typedef struct {
    ID id;
    Record config;
    CFStringRef name, uid;
    UInt32 running;
    bool pending;
    UInt8 verifier[32];
    UInt64 lastPacket;
    atomic_ullong deadline;
    atomic_bool active;
    UInt64 anchor, seed;
    double ticks;
    atomic_llong first, end;
    atomic_ullong epoch;
    // Keep streaming PCM traffic off the cache line containing the cursors.
    _Alignas(128) atomic_ullong samples[Frames];
} Device;

static Device devices[Slots];
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static dispatch_queue_t storage;
static AudioServerPlugInHostRef host;
#define StorageKey CFSTR("dev.amas.appcapture.inputs.v1")
static CFDataRef inputTable;
typedef struct { Record record; UInt8 verifier[32]; } SavedInput;
static SavedInput savedInputs[MaxDevices];
static double ticksPerSecond;
static ID generation;
static const Address changed[] = {
    {kAudioPlugInPropertyDeviceList, kAudioObjectPropertyScopeGlobal, 0},
    {kAudioObjectPropertyOwnedObjects, kAudioObjectPropertyScopeGlobal, 0},
    {ACInputTable, kAudioObjectPropertyScopeGlobal, 0}};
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
    Device *d = &devices[((id - 2) / 2) % Slots];
    return d->id && id - d->id < 2u ? d : NULL;
}
static void retire(Device *d) {
    CFRelease(d->name);
    CFRelease(d->uid);
    d->id = 0;
}
static CFStringRef makeUID(const Record *r) {
    const char hex[] = "0123456789abcdef";
    char token[33] = {0};
    for (int i = 0; i < 16; i++) {
        token[i * 2] = hex[r->uuid[i] >> 4];
        token[i * 2 + 1] = hex[r->uuid[i] & 15];
    }
    return CFStringCreateWithFormat(NULL, NULL, CFSTR("dev.amas.appcapture.%s"), token);
}

// Validate and reserve the complete replacement before changing published IDs.
// Extra slots allow running devices to drain while their replacements are live.
static OSStatus replace(CFDataRef data, const UInt8 *owner, const UInt8 *secret) {
    SavedInput next[MaxDevices] = {0};
    CFIndex length = CFDataGetLength(data);
    if (length > MaxDevices * (CFIndex)sizeof(Record) || length % sizeof(Record))
        return BadSize;
    int count = length / sizeof(Record);
    Record records[MaxDevices];
    if (length)
        memcpy(records, CFDataGetBytePtr(data), length);
    CFStringRef names[MaxDevices] = {0}, uids[MaxDevices] = {0};
    bool keep[Slots] = {0}, matched[MaxDevices] = {0};
    int renameIndex[Slots] = {0};
    int needed = count;
    OSStatus result = Invalid;
    pthread_mutex_lock(&lock);
    if (owner) {
        if (!secret || !memcmp(secret, (UInt8[32]){0}, 32))
            goto done;
        // Persist only a verifier, even if the host storage is readable.
        UInt8 digest[32];
        CC_SHA256(secret, 32, digest);
        for (int i = 0; i < count; i++)
            memcpy(next[i].verifier, digest, 32);
        for (int j = 0; j < Slots; j++)
            if (devices[j].id && !memcmp(owner, devices[j].config.owner, 8) &&
                timingsafe_bcmp(digest, devices[j].verifier, 32))
                goto done;
        for (int i = 0; i < count; i++)
            if (memcmp(owner, records[i].owner, 8))
                goto done;
        // Authenticate before treating an unchanged owner's list as a no-op.
        // A different owner may have been updated since the last submission.
        int seen = 0;
        bool identical = true;
        int oldCount = CFDataGetLength(inputTable) / sizeof(Record);
        for (int i = 0; i < oldCount; i++) {
            Record *previous = &savedInputs[i].record;
            if (!memcmp(owner, previous->owner, 8)) {
                if (seen >= needed || memcmp(previous, &records[seen], sizeof(Record)))
                    identical = false;
                seen++;
                continue;
            }
            if (count == MaxDevices)
                goto done;
            next[count] = savedInputs[i];
            records[count++] = *previous;
        }
        if (identical && seen == needed) {
            result = 0;
            goto done;
        }
        needed = count;
    }
    for (int i = 0; i < count; i++) {
        Record *r = &records[i];
        if (r->rate != 48000 || r->channels != 2)
            goto done;
        if (!owner)
            next[i] = savedInputs[i];
        if (!memcmp(next[i].verifier, (UInt8[32]){0}, 32))
            goto done;
        next[i].record = *r;
        size_t n = strnlen(r->name, sizeof r->name);
        if (!n || n == sizeof r->name)
            goto done;
        for (size_t j = n + 1; j < 128; j++)
            if (r->name[j])
                goto done;
        names[i] = CFStringCreateWithBytes(NULL, (UInt8 *)r->name, n, kCFStringEncodingUTF8, false);
        if (!names[i] || !memcmp(r->uuid, (UInt8[16]){0}, 16))
            goto done;
        for (int j = 0; j < i; j++)
            if (CFStringCompare(names[j], names[i], kCFCompareCaseInsensitive) == kCFCompareEqualTo ||
                !memcmp(r->uuid, records[j].uuid, 16) ||
                (!memcmp(r->owner, records[j].owner, 8) && memcmp(next[i].verifier, next[j].verifier, 32)))
                goto done;
        for (int j = 0; j < Slots; j++) {
            Device *d = &devices[j];
            if (!d->id)
                continue;
            if (memcmp(r->uuid, d->config.uuid, 16)) {
                if (d->running && CFEqual(d->name, names[i]))
                    goto done;
                continue;
            }
            if (memcmp(r->owner, d->config.owner, 8) || timingsafe_bcmp(next[i].verifier, d->verifier, 32))
                goto done;
            if (!CFEqual(names[i], d->name))
                renameIndex[j] = i + 1;
            keep[j] = matched[i] = true;
            needed--;
        }
        if (!matched[i] && !(uids[i] = makeUID(r)))
            goto done;
    }
    for (int j = 0; j < Slots; j++)
        if (!keep[j] && !devices[j].running)
            needed--;
    if (needed > 0)
        goto done;
    CFDataRef snapshot = CFDataCreate(NULL, (UInt8 *)records, count * sizeof(Record));
    if (!snapshot)
        goto done;
    CFDataRef stored = CFDataCreate(NULL, (UInt8 *)next, count * sizeof(SavedInput));
    if (!stored) {
        CFRelease(snapshot);
        goto done;
    }
    memcpy(savedInputs, next, sizeof next);
    for (int j = 0; j < Slots; j++) {
        Device *d = &devices[j];
        if (!d->id)
            continue;
        if (keep[j]) {
            if (renameIndex[j]) {
                int i = renameIndex[j] - 1;
                memcpy(d->config.name, records[i].name, sizeof d->config.name);
                CFRelease(d->name);
                d->name = names[i];
                names[i] = NULL;
                ID id = d->id;
                if (host && host->PropertiesChanged)
                    dispatch_async(storage, ^{
                        Address address = {kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal, 0};
                        host->PropertiesChanged(host, id, 1, &address);
                    });
            }
            d->pending = false;
        } else if (d->running) {
            d->pending = true;
            d->deadline = 0;
        } else
            retire(d);
    }
    for (int i = 0; i < count; i++)
        if (!matched[i]) {
            int j = 0;
            while (devices[j].id)
                j++;
            Device *d = &devices[j];
            generation = (generation + 1) % (UINT32_MAX / (Slots * 2) - 1);
            d->id = 2 + 2 * (generation * Slots + j);
            d->pending = false;
            d->config = records[i];
            d->lastPacket = d->deadline = 0;
            memcpy(d->verifier, next[i].verifier, 32);
            d->name = names[i];
            names[i] = NULL;
            d->uid = uids[i];
            uids[i] = NULL;
            d->active = true;
            d->ticks = ticksPerSecond / d->config.rate;
        }
    if (inputTable)
        CFRelease(inputTable);
    inputTable = snapshot;
    if (owner && host && host->WriteToStorage) {
        CFRetain(stored);
        dispatch_async(storage, ^{
          host->WriteToStorage(host, StorageKey, stored);
          CFRelease(stored);
        });
    }
    CFRelease(stored);
    if (owner)
        notify(3);
    result = 0;
done:
    pthread_mutex_unlock(&lock);
    for (int i = 0; i < count; i++) {
        if (names[i])
            CFRelease(names[i]);
        if (uids[i])
            CFRelease(uids[i]);
    }
    return result;
}
static OSStatus initialize(Driver driver, AudioServerPlugInHostRef h) {
    host = h;
    storage = dispatch_queue_create("dev.amas.appcapture.storage", DISPATCH_QUEUE_SERIAL);
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    ticksPerSecond = 1e9 * tb.denom / tb.numer;
    CFPropertyListRef saved = NULL;
    inputTable = CFDataCreate(NULL, NULL, 0);
    if (h && h->CopyFromStorage && !h->CopyFromStorage(h, StorageKey, &saved) && saved) {
        if (CFGetTypeID(saved) == CFDataGetTypeID() &&
            (size_t)CFDataGetLength(saved) <= sizeof savedInputs &&
            CFDataGetLength(saved) % sizeof(SavedInput) == 0) {
            CFIndex n = CFDataGetLength(saved) / sizeof(SavedInput);
            Record records[MaxDevices];
            CFDataGetBytes(saved, CFRangeMake(0, CFDataGetLength(saved)), (UInt8 *)savedInputs);
            for (int i = 0; i < n; i++)
                records[i] = savedInputs[i].record;
            CFDataRef data = CFDataCreate(NULL, (UInt8 *)records, n * sizeof(Record));
            if (data) {
                replace(data, NULL, NULL);
                CFRelease(data);
            }
        }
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
    if ((a->mSelector == ACInputTable || a->mSelector == ACInputPCM) &&
        (a->mScope != kAudioObjectPropertyScopeGlobal || a->mElement || qs))
        return Unknown;
    bool stream = d && d->id != id;
    UInt32 ch = d ? d->config.channels : 0;
    AudioObjectPropertySelector s = a->mSelector;
    if (writable)
        *writable = (id == Plugin && (s == ACInputTable || s == ACInputPCM)) ||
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
    ID list[Slots];
    UInt32 n = 0;
    switch (s) {
    case kAudioObjectPropertyBaseClass:
        U(kAudioObjectClassID);
    case kAudioObjectPropertyClass:
        U(!d ? kAudioPlugInClassID : stream ? kAudioStreamClassID : kAudioDeviceClassID);
    case kAudioObjectPropertyOwner:
        U(!d ? 0 : stream ? d->id : Plugin);
    case kAudioObjectPropertyManufacturer:
        REF(CFSTR("AppCapture"));
    case kAudioObjectPropertyName:
        REF(d ? d->name : CFSTR("AppCapture"));
    case kAudioObjectPropertyOwnedObjects:
        if (stream)
            goto ids;
        break;
    }
    if (!d) {
        switch (s) {
        case ACInputTable:
            REF(inputTable);
        case ACInputPCM:
            REF(kCFNull);
        case kAudioObjectPropertyCustomPropertyInfoList: {
            static const AudioServerPlugInCustomPropertyInfo info[] = {
                {ACInputTable, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList, 0},
                {ACInputPCM, kAudioServerPlugInCustomPropertyDataTypeCFPropertyList, 0}};
            *size = sizeof info;
            if (out) {
                if (cap < sizeof info)
                    return BadSize;
                memcpy(out, info, sizeof info);
            }
            return 0;
        }
        case kAudioPlugInPropertyBundleID:
            REF(CFSTR("dev.amas.appcapture.driver"));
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
                    for (int j = 0; j < Slots; j++)
                        if (devices[j].id && CFEqual(uid, devices[j].uid))
                            U(devices[j].id);
            }
            U(0);
        }
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList:
            for (int j = 0; j < Slots; j++)
                if (devices[j].id)
                    list[n++] = devices[j].id;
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
            U(d->active);
        case kAudioStreamPropertyDirection:
            U(1);
        case kAudioStreamPropertyTerminalType:
            U(kAudioStreamTerminalTypeMicrophone);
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
        REF(d->uid);
    case kAudioDevicePropertyModelUID:
        REF(CFSTR("dev.amas.appcapture.virtual"));
    case kAudioDevicePropertyTransportType:
        U(kAudioDeviceTransportTypeVirtual);
    case kAudioDevicePropertyRelatedDevices:
        list[n++] = id;
        goto ids;
    case kAudioObjectPropertyOwnedObjects:
    case kAudioDevicePropertyStreams:
        if (a->mScope != kAudioObjectPropertyScopeOutput)
            list[n++] = id + 1;
        goto ids;
    case kAudioDevicePropertyDeviceIsRunning:
        U(d->running != 0);
    case kAudioDevicePropertyDeviceIsAlive:
    case kAudioDevicePropertyClockIsStable:
        U(1);
    case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        U(a->mScope != kAudioObjectPropertyScopeOutput);
    case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
        U(0);
    case kAudioDevicePropertyClockDomain:
        U(0);
    case kAudioDevicePropertyLatency:
        U(512);
    case kAudioDevicePropertySafetyOffset:
    case kAudioDevicePropertyIsHidden:
        U(0);
    case kAudioObjectPropertyControlList:
        goto ids;
    case kAudioDevicePropertyNominalSampleRate:
        VALUE(Float64, rates.mMinimum);
    case kAudioDevicePropertyAvailableNominalSampleRates:
        VALUE(AudioValueRange, rates);
    case kAudioDevicePropertyPreferredChannelsForStereo:
        if (a->mScope == kAudioObjectPropertyScopeOutput)
            return Unknown;
        list[n++] = 1;
        list[n++] = 2;
        goto ids;
    case kAudioDevicePropertyPreferredChannelLayout: {
        if (a->mScope == kAudioObjectPropertyScopeOutput)
            return Unknown;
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
            desc[0].mChannelLabel = kAudioChannelLabel_Left;
            desc[1].mChannelLabel = kAudioChannelLabel_Right;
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
static OSStatus feed(CFDataRef data);
static OSStatus set(Driver driver, ID id, pid_t pid, const Address *a, UInt32 qs, const void *q,
                    UInt32 size, const void *data) {
    if (!a || !data)
        return Invalid;
    if (id == Plugin && (a->mSelector == ACInputTable || a->mSelector == ACInputPCM)) {
        if (a->mScope != kAudioObjectPropertyScopeGlobal || a->mElement || qs)
            return Invalid;
        CFDataRef request;
        if (size != sizeof request)
            return BadSize;
        memcpy(&request, data, sizeof request);
        if (!request || CFGetTypeID(request) != CFDataGetTypeID())
            return Invalid;
        CFIndex len = CFDataGetLength(request);
        if (a->mSelector == ACInputPCM)
            return feed(request);
        CFIndex header = sizeof(ACInputUpdate);
        if (len < header || len > header + MaxDevices * (CFIndex)sizeof(Record))
            return BadSize;
        const UInt8 *bytes = CFDataGetBytePtr(request);
        CFDataRef payload = CFDataCreate(NULL, bytes + header, len - header);
        if (!payload)
            return Invalid;
        OSStatus err = replace(payload, bytes, bytes + 8);
        CFRelease(payload);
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
            changedActive = atomic_exchange(&d->active, !!active) != !!active;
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

// Readers may change while another client keeps the device running.
static void notifyReaders(ID id) {
    if (host && host->PropertiesChanged)
        dispatch_async(storage, ^{
            const Address running = {kAudioDevicePropertyDeviceIsRunning, kAudioObjectPropertyScopeGlobal, 0};
            host->PropertiesChanged(host, id, 1, &running);
        });
}

static OSStatus start(Driver driver, ID id, UInt32 client) {
    pthread_mutex_lock(&lock);
    Device *d = lookup(id);
    OSStatus err = BadID;
    if (d && d->id == id) {
        if (!d->running++) {
            d->first = d->end = 0;
            d->deadline = 0;
            d->anchor = mach_absolute_time();
            d->seed++;
        }
        err = 0;
    }
    pthread_mutex_unlock(&lock);
    if (!err)
        notifyReaders(id);
    return err;
}
static OSStatus stop(Driver driver, ID id, UInt32 client) {
    pthread_mutex_lock(&lock);
    Device *d = lookup(id);
    OSStatus err = BadID;
    bool removed = false;
    if (d && d->id == id && d->running) {
        if (!--d->running && d->pending) {
            retire(d);
            removed = true;
        }
        err = 0;
    }
    pthread_mutex_unlock(&lock);
    if (removed)
        notify(2);
    else if (!err)
        notifyReaders(id);
    return err;
}

// HAL brackets real-time callbacks with StartIO and StopIO. During that interval
// slot identity, format and clock anchor are immutable even across table updates.
static OSStatus stamp(Driver driver, ID id, UInt32 client, Float64 *sample, UInt64 *time,
                      UInt64 *seed) {
    Device *d = lookup(id);
    if (!d || d->id != id)
        return BadID;
    *sample = floor((mach_absolute_time() - d->anchor) / (Period * d->ticks)) * Period;
    *time = d->anchor + (UInt64)(*sample * d->ticks);
    *seed = d->seed;
    return 0;
}
static OSStatus will(Driver driver, ID id, UInt32 client, UInt32 op, Boolean *yes,
                     Boolean *inPlace) {
    Device *d = lookup(id);
    if (!d || d->id != id)
        return BadID;
    *yes = op == kAudioServerPlugInIOOperationReadInput;
    *inPlace = true;
    return 0;
}
static OSStatus boundary(Driver driver, ID id, UInt32 client, UInt32 op, UInt32 frames,
                         const AudioServerPlugInIOCycleInfo *cycle) {
    return 0;
}

static void publish(Device *d, int64_t start, UInt32 frames, const UInt8 *pcm) {
    int64_t end = start + frames;
    int64_t previous = atomic_load_explicit(&d->end, memory_order_relaxed);
    if (start != previous || mach_absolute_time() >= d->deadline) {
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
    // Each atomic word carries exactly one interleaved stereo frame.
    for (UInt32 i = 0; i < frames; i++) {
        UInt64 bits;
        memcpy(&bits, pcm + 8 * i, sizeof bits);
        atomic_store_explicit(&d->samples[(start + i) & (Frames - 1)], bits, memory_order_relaxed);
    }
    atomic_store_explicit(&d->end, end, memory_order_release);
}

// Serialized control-plane producer. The RT input path never waits for it.
// HAL may read the same time range more than once, so publish by sample time.
static OSStatus feed(CFDataRef data) {
    CFIndex len = CFDataGetLength(data) - (CFIndex)sizeof(ACInputPacket);
    if (len < 0 || len > ACMaxFrames * 8 || len % 8)
        return BadSize;
    ACInputPacket header;
    memcpy(&header, CFDataGetBytePtr(data), sizeof header);
    if ((!len) != (!header.hostTime))
        return Invalid;
    const UInt8 *pcm = CFDataGetBytePtr(data) + sizeof header;
    for (CFIndex i = 0; i < len; i += 4) {
        float sample;
        memcpy(&sample, pcm + i, 4);
        if (!isfinite(sample))
            return Invalid;
    }
    OSStatus result = BadID;
    pthread_mutex_lock(&lock);
    for (int i = 0; i < Slots; i++) {
        Device *d = &devices[i];
        if (!d->id || d->pending || memcmp(d->config.uuid, header.uuid, 16))
            continue;
        result = Invalid;
        UInt8 digest[32];
        CC_SHA256(header.secret, 32, digest);
        if (timingsafe_bcmp(d->verifier, digest, 32))
            break;
        UInt64 now = mach_absolute_time();
        if (!len) {
            d->deadline = 0;
            if (now > d->lastPacket)
                d->lastPacket = now;
            d->epoch++;
            d->first = d->end = 0;
            d->epoch++;
            result = 0;
            break;
        }
        if (header.hostTime <= d->lastPacket ||
            fabs((double)header.hostTime - now) > ticksPerSecond * 0.100)
            break;
        d->lastPacket = header.hostTime;
        if (d->running) {
            int64_t start = llround(((double)header.hostTime - d->anchor) / d->ticks) + 512;
            int64_t previous = d->end;
            if (d->deadline && start >= previous - 1 && start <= previous + 1)
                start = previous;
            publish(d, start, (UInt32)len / 8, pcm);
            d->deadline = now + (UInt64)(ticksPerSecond * 0.150);
        }
        result = 0;
        break;
    }
    pthread_mutex_unlock(&lock);
    return result;
}

static OSStatus process(Driver driver, ID id, ID stream, UInt32 client, UInt32 op, UInt32 frames,
                        const AudioServerPlugInIOCycleInfo *cycle, void *main, void *secondary) {
    Device *d = lookup(id);
    if (!d || d->id != id)
        return BadID;
    if (op != kAudioServerPlugInIOOperationReadInput)
        return kAudioHardwareUnsupportedOperationError;
    if (!cycle || !main || stream != id + 1 || frames > Frames)
        return Invalid;
    UInt32 stride = d->config.channels * 4;
    double t = cycle->mInputTime.mSampleTime;
    if (!isfinite(t) || fabs(t) >= 0x1p53 || mach_absolute_time() >= d->deadline ||
        !atomic_load_explicit(&d->active, memory_order_relaxed)) {
        memset(main, 0, frames * stride);
        return 0;
    }
    int64_t start = (int64_t)t, end = start + frames;
    UInt64 epoch = atomic_load_explicit(&d->epoch, memory_order_acquire);
    if (epoch & 1) {
        memset(main, 0, frames * stride);
        return 0;
    }
    int64_t upper = atomic_load_explicit(&d->end, memory_order_acquire);
    int64_t lower = atomic_load_explicit(&d->first, memory_order_relaxed);
    int64_t from = start > lower ? start : lower;
    int64_t to = end < upper ? end : upper;
    if (start < from || end > to)
        memset(main, 0, frames * stride);
    if (from < to) {
        for (int64_t i = from; i < to; i++) {
            UInt64 bits = atomic_load_explicit(&d->samples[i & (Frames - 1)], memory_order_relaxed);
            memcpy((char *)main + (i - start) * stride, &bits, sizeof bits);
        }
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
void *AppCaptureDriverFactory(CFAllocatorRef allocator, CFUUIDRef type) {
    return type && CFEqual(type, kAudioServerPlugInTypeUUID) ? &instance : NULL;
}
