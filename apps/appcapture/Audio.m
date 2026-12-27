#import "Wire.h"
#import "Tap.m"
#include <pthread.h>

// A group owns every resource on its path, including its clock and lease.
// Only the control thread touches this object. IO callbacks borrow C storage.
enum { MaxGroups = 32 };
#import "Feed.h"
// Objective-C runtime names are process-global even with hidden symbols.
__attribute__((objc_runtime_name("ACServiceInputGroup")))
@interface Group : NSObject {
  @public
    NSString *uid, *generation, *name, *error, *saveIssue;
    NSArray *selection, *excluded, *objects;
    NSSet *unresolved;
    bool armed, pending;
    uint64_t retryAfter;
    uint64_t ticket;
    unsigned slot;
    Ring *ring;
    Playback playback;
    AudioObjectID tap, input, destination;
    AudioDeviceIOProcID producer;
    dispatch_source_t consumer;
    dispatch_queue_t feedQueue;
}
@end
@implementation Group
- (instancetype)init {
    if ((self = [super init])) {
        selection = @[];
        slot = MaxGroups;
    }
    return self;
}
@end
static NSMutableDictionary<NSString *, Group *> *groups;
static uint64_t serial;
static _Atomic uint64_t changes;
static pthread_mutex_t watchLock = PTHREAD_MUTEX_INITIALIZER;
static Ring *gates[MaxGroups];

static uintptr_t tokenFor(Group *g) { return (uintptr_t)2 << g->slot; }
void ar_input_changed(uintptr_t token) {
    pthread_mutex_lock(&watchLock);
    for (unsigned i = 0; i < MaxGroups; i++)
        if (gates[i] && ((token & 1) || (token & ((uintptr_t)2 << i))))
            atomic_store(&gates[i]->epoch, 0);
    atomic_fetch_add(&changes, 1);
    pthread_mutex_unlock(&watchLock);
}
#define IO_ARGS                                                                                    \
    AudioObjectID dev, const AudioTimeStamp *now, const AudioBufferList *inData,                   \
        const AudioTimeStamp *it, AudioBufferList *outData, const AudioTimeStamp *ot, void *ctx
static OSStatus capture(IO_ARGS) {
    Ring *r = ctx;
    uint64_t e = active(r);
    if (!e || !inData || !inData->mNumberBuffers)
        return 0;
    const AudioBuffer *b = inData->mBuffers;
    if (!b->mData)
        return 0;
    float *x = b->mData;
    if (b->mNumberChannels == 2)
        push(r, x, x + 1, 2, b->mDataByteSize / 8, e);
    else if (inData->mNumberBuffers == 2 && b->mNumberChannels == 1 && b[1].mNumberChannels == 1 &&
             b[1].mData && b[1].mDataByteSize == b->mDataByteSize)
        push(r, x, b[1].mData, 1, b->mDataByteSize / 4, e);
    return 0;
}
static void stopInput(Group *g) {
    if (g->ring)
        atomic_store(&g->ring->epoch, 0);
    if (g->producer) {
        AudioDeviceStop(g->input, g->producer);
        AudioDeviceDestroyIOProcID(g->input, g->producer);
    }
    ar_destroy_input(g->tap, g->input);
    g->tap = g->input = 0;
    g->producer = NULL;
    g->objects = nil;
}
static bool switchInput(Group *g, NSArray *next) {
    if ([g->objects isEqual:next])
        return true;
    stopInput(g);
    if (!next.count) {
        g->objects = @[];
        return true;
    }
    NSMutableData *ids = [NSMutableData dataWithLength:next.count * sizeof(AudioObjectID)];
    for (unsigned i = 0; i < next.count; i++)
        ((AudioObjectID *)ids.mutableBytes)[i] = [next[i] unsignedIntValue];
    NSString *uid = [@"dev.amas.appcapture.tap." stringByAppendingString:NSUUID.UUID.UUIDString];
    AudioStreamBasicDescription asbd = {0};
    UInt32 n = sizeof(asbd);
    AudioObjectPropertyAddress fmt = address(kAudioDevicePropertyStreamFormat);
    fmt.mScope = kAudioDevicePropertyScopeInput;
    if (ar_create_input(ids.bytes, next.count, uid.UTF8String, &g->tap, &g->input) ||
        AudioObjectGetPropertyData(g->input, &fmt, 0, NULL, &n, &asbd) ||
        asbd.mSampleRate != 48000 || asbd.mFormatID != kAudioFormatLinearPCM ||
        !(asbd.mFormatFlags & kAudioFormatFlagIsFloat) || asbd.mBitsPerChannel != 32 ||
        asbd.mChannelsPerFrame != 2 ||
        AudioDeviceCreateIOProcID(g->input, capture, g->ring, &g->producer) ||
        AudioDeviceStart(g->input, g->producer)) {
        stopInput(g);
        return false;
    }
    g->objects = next.copy;
    return true;
}
static AudioObjectID translate(NSString *key, AudioObjectPropertySelector selector) {
    AudioObjectPropertyAddress a = address(selector);
    AudioObjectID device = 0;
    UInt32 size = sizeof(device);
    return AudioObjectGetPropertyData(kAudioObjectSystemObject, &a, sizeof(key), &key, &size,
                                      &device)
               ? 0
               : device;
}
// Never send a key to an older combined plug-in. If two drivers claim
// this protocol, UID translation alone cannot prove who owns a device.
static AudioObjectID capturePlugin(void) {
    AudioObjectID plugin =
        translate(@"dev.amas.appcapture.driver", kAudioHardwarePropertyTranslateBundleIDToPlugIn);
    if (!plugin)
        return 0;
    AudioObjectPropertyAddress table = address(ACInputTable);
    AudioObjectPropertyAddress pcm = address(ACInputPCM);
    NSArray *plugins = objectList(kAudioObjectSystemObject, address(kAudioHardwarePropertyPlugInList));
    if (![plugins containsObject:@(plugin)] || !AudioObjectHasProperty(plugin, &table) ||
        !AudioObjectHasProperty(plugin, &pcm))
        return 0;
    for (NSNumber *other in plugins)
        if (other.unsignedIntValue != plugin && AudioObjectHasProperty(other.unsignedIntValue, &table))
            return 0;
    return plugin;
}
static bool ownedInput(AudioObjectID plugin, AudioObjectID device) {
    return plugin && device &&
        [objectList(plugin, address(kAudioPlugInPropertyDeviceList)) containsObject:@(device)];
}
static bool reserveSource(Group *g) {
    unsigned slot = 0;
    while (slot < MaxGroups && gates[slot])
        slot++;
    if (g->ring || slot == MaxGroups)
        return false;
    const ANApi *api = audio_node_get_api(AN_VERSION_1_0);
    if (!api || api->size < sizeof *api || api->version != AN_VERSION_1_0 ||
        api->kind != AN_SOURCE || api->capabilities || !api->create || !api->renew ||
        !api->epoch || !api->render || !api->destroy)
        return false;
    ANConfig config = {.size = sizeof config, .kind = AN_SOURCE, .rate = 48000,
        .channels = 2, .max_frames = FeedFrames, .node_id = "selected", .sink_id = g->uid.UTF8String};
    uint32_t latency = 0;
    ANContext *ctx = NULL;
    if (api->create(&config, &ctx, &latency) || !ctx)
        return false;
    if (latency > config.rate) {
        api->destroy(ctx);
        return false;
    }
    g->playback.api = api;
    g->playback.context = ctx;
    pthread_mutex_lock(&watchLock);
    g->slot = slot;
    gates[slot] = g->ring = ctx->ring;
    pthread_mutex_unlock(&watchLock);
    return true;
}
static bool renewOutputAt(Group *g, uint64_t now) {
    Playback *state = &g->playback;
    if (!state->context)
        return false;
    // Repeated control ticks may share a clock sample. A live deadline
    // already committed on both sides needs no further renewal. Never mask
    // a retired or partially retired lease, or relax the Source ABI.
    uint64_t deadline = now + 750000000;
    Ring *r = state->context->ring;
    if (atomic_load(&r->confirmed) == deadline && atomic_load(&r->accepted) == deadline &&
        live(deadline))
        return true;
    if (state->api->renew(state->context, deadline)) {
        atomic_store(&state->failed, true);
        return false;
    }
    return true;
}
static bool renewOutput(Group *g) { return renewOutputAt(g, nowNS()); }
static bool outputFailed(Group *g) { return atomic_load(&g->playback.failed); }
static bool openOutput(Group *g) {
    if (g->consumer)
        return true;
    AudioObjectID plugin = capturePlugin();
    AudioObjectPropertyAddress prop = address(ACInputPCM);
    NSUUID *uuid = inputUUID(g->uid);
    NSData *key = inputKey(g->uid, false);
    if (!uuid || !key || !ownedInput(plugin, g->destination) ||
        !AudioObjectHasProperty(plugin, &prop) || !reserveSource(g))
        return false;
    Playback *state = &g->playback;
    state->plugin = plugin;
    [uuid getUUIDBytes:state->uuid];
    memcpy(state->secret, key.bytes, 32);
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    state->ticksPerFrame = 1e9 * tb.denom / tb.numer / 48000;
    if (!flushPlayback(state, setPCM) || !renewOutput(g))
        return false;
    g->feedQueue = dispatch_queue_create("dev.amas.appcapture.feed",
        dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0));
    g->consumer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, DISPATCH_TIMER_STRICT, g->feedQueue);
    dispatch_source_set_timer(g->consumer, DISPATCH_TIME_NOW, SECOND * FeedFrames / 48000, 200000);
    dispatch_source_set_event_handler(g->consumer, ^{
        @autoreleasepool {
            if (!sendPlayback(state, setPCM)) {
                atomic_store(&state->failed, true);
                retire(state->context->ring);
                flushPlayback(state, setPCM);
            }
        }
    });
    dispatch_resume(g->consumer);
    return true;
}

static void stopSession(Group *g) {
    if (g->playback.context)
        g->playback.api->renew(g->playback.context, 0);
    stopInput(g);
    if (g->consumer) {
        dispatch_source_cancel(g->consumer);
        dispatch_sync(g->feedQueue, ^{
            flushPlayback(&g->playback, setPCM);
        });
        g->consumer = nil;
        g->feedQueue = nil;
    }
    pthread_mutex_lock(&watchLock);
    if (g->slot < MaxGroups)
        gates[g->slot] = NULL;
    g->slot = MaxGroups;
    g->ring = NULL;
    pthread_mutex_unlock(&watchLock);
    if (g->playback.context)
        g->playback.api->destroy(g->playback.context);
    g->playback = (Playback){0};
}
