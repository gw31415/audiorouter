#define main appMain
#import "App.m"
#undef main
#include <CoreAudio/AudioServerPlugIn.h>
#include <assert.h>
#include <dlfcn.h>

static void testClock(double ratio, unsigned chunk) {
    Ring *r = calloc(1, sizeof(*r));
    Reader s = {0};
    r->confirmed = r->accepted = CLOSED - 1;
    r->epoch = 3;
    float in[258], out[256];
    for (int i = 0; i < 258; ++i)
        in[i] = i % 2 ? -0.5f : 0.5f;
    double phase = 0;
    unsigned started = 0;
    for (int i = 0; i < 15360000 / chunk; ++i) {
        phase += chunk * ratio;
        unsigned n = phase;
        phase -= n;
        push(r, in, in + 1, 2, n, 3);
        unsigned valid = pull(r, &s, out, chunk, 3, i == 0);
        if (valid && !started)
            started = i * chunk;
        if (i > 80) {
            assert(valid == chunk && out[0] == 0.5f && out[chunk * 2 - 1] == -0.5f);
            assert(r->write - r->read < 1024);
        }
    }
    printf("drift %.4f, block %u, first output after %u frames, final queue %llu\n", ratio, chunk,
           started, r->write - r->read);
    assert(started >= TARGET && started <= TARGET + 2 * chunk);
    r->epoch = 4;
    uint64_t w = r->write;
    push(r, in, in + 1, 2, 128, 3);
    assert(r->write == w);
    assert(!pull(r, &s, out, 128, 4, false));
    assert(r->read == w);
    free(r);
}
static void testPeriods(void) {
    Ring *r = calloc(1, sizeof(*r));
    float input[16384] = {0}, pcm[256];
    for (unsigned producer = 128; producer <= 16384; producer *= 2)
        for (unsigned n = 15; n <= 128; n += 113) {
            memset(r, 0, sizeof(*r));
            r->confirmed = r->accepted = CLOSED - 1;
            r->epoch = 1;
            Reader s = {0};
            for (unsigned i = 0; i < 480000; i += n) {
                if (i % producer < n)
                    push(r, input, input, 1, producer, 1);
                unsigned k = pull(r, &s, pcm, n, 1, i == 0);
                if (i > 48000)
                    assert(k == n);
            }
        }
    free(r);
}
static void testGap(void) {
    Ring *r = calloc(1, sizeof(*r));
    Reader s = {0};
    r->confirmed = r->accepted = CLOSED - 1;
    r->epoch = 10;
    float x[1024], out[256];
    for (unsigned i = 0; i < 1024; i++)
        x[i] = .75f;
    push(r, x, x, 1, 1024, 10);
    r->epoch = 11;
    push(r, x, x, 1, 512, 11);
    push(r, x, x, 1, 128, 11);
    assert(pull(r, &s, out, 128, 11, true) == 128);
    assert(r->read == 1152 && out[0] == .75f);
    assert(!pull(r, &s, out, 128, 11, true));
    assert(r->read == r->write);
    for (int i = 0; i < 100; i++)
        push(r, x, x, 1, 1024, 11);
    assert(r->write - r->read == CAP);
    assert(!pull(r, &s, out, 128, 11, false));
    push(r, x, x, 1, 512, 11);
    push(r, x, x, 1, 128, 11);
    assert(pull(r, &s, out, 128, 11, false) == 128);
    free(r);
}
static void testCycles(void) {
    for (NSString *uid in @[ @"A", @"B", @"C" ]) {
        Group *g = [Group new];
        g->uid = uid;
        g->selection = @[ uid ];
        groups[uid] = g;
    }
    Group *a = groups[@"A"], *b = groups[@"B"], *c = groups[@"C"];
    downstream = @{
        @"A" : [NSSet setWithObject:@"shared"],
        @"B" : [NSSet setWithArray:@[ @"shared", @"wet" ]]
    };
    NSDictionary *origins = destinations();
    assert([origins[@"shared"] count] == 2 && [origins[@"wet"] count] == 1 &&
           [origins[@"wet"] containsObject:@"B"] && [origins[@"A"] containsObject:@"A"]);
    downstream = nil;
    a->armed = true;
    // A captures player A. Its helper reads B, whose output cannot return to A.
    NSArray *one = @[ @[ @"A", @1, @YES, @[] ], @[ @"A", @2, @NO, origins[@"wet"] ] ];
    assert([activeProcesses(a, one) isEqual:@[ @1 ]]);
    assert(![forbidden(one)[@"A"] containsObject:@"A"]);
    filterReaders(one);
    assert(a->armed && a->selection.count && !a->excluded.count);
    NSArray *two = [one arrayByAddingObject:@[ @"B", @3, @YES, @[ @"A" ] ]];
    assert(![forbidden(two)[@"A"] containsObject:@"A"]);
    assert([forbidden(two)[@"B"] containsObject:@"B"]);
    b->armed = b->pending = true;
    assert([forbidden(two)[@"A"] containsObject:@"A"]);
    assert(![forbidden(one)[@"A"] containsObject:@"A"]);
    NSArray *three = [one arrayByAddingObjectsFromArray:@[
        @[ @"B", @4, @YES, @[ @"C" ] ], @[ @"C", @5, @YES, @[ @"A" ] ]
    ]];
    assert(![forbidden(three)[@"A"] containsObject:@"A"]);
    assert([forbidden(three)[@"C"] containsObject:@"C"]);
    c->armed = true;
    NSDictionary *bad = forbidden(three);
    for (NSString *uid in groups)
        assert([bad[uid] containsObject:uid] && [bad[uid] count] == 3);
    a->selection = @[ @"A", @"other" ];
    filterReaders(three);
    assert([a->selection isEqual:@[ @"other" ]] && !b->selection.count && !c->selection.count);
    [groups removeAllObjects];
    NSMutableArray *ring = [NSMutableArray array];
    for (unsigned i = 0; i < MaxGroups; i++) {
        NSString *key = @(i).stringValue;
        Group *g = [Group new];
        groups[key] = g;
        g->uid = key;
        g->armed = true;
        g->selection = @[ key ];
        [ring addObject:@[ key, @(i), @YES, @[ @((i + 1) % MaxGroups).stringValue ] ]];
    }
    NSDictionary *all = forbidden(ring);
    for (NSString *uid in groups)
        assert([all[uid] containsObject:uid]);
    [groups removeAllObjects];
}
static void testSelection(void) {
    Group *g = [Group new];
    g->uid = @"test";
    g->selection = @[ @"music", @"browser" ];
    NSArray *mixed = @[
        @[ @"music", @201, @YES, @[] ], @[ @"browser", @55, @YES, @[] ],
        @[ @"music", @201, @YES, @[] ]
    ];
    assert(([activeProcesses(g, mixed) isEqual:@[ @55, @201 ]]));
    NSUUID *uuid = NSUUID.UUID;
    g->uid = uidFor(uuid);
    g->name = @"Test";
    registry[g->uid] = @{@"uuid" : uuid.UUIDString, @"name" : g->name, @"apps" : g->selection};
    groups[g->uid] = g;
    g->pending = g->armed = true;
    uint64_t old = g->ticket;
    Group *idle = [Group new];
    idle->selection = g->selection.copy;
    groups[@"idle"] = idle;
    NSArray *withReader = [mixed arrayByAddingObject:@[ @"browser", @56, @NO, @[ g->uid ] ]];
    filterReaders(withReader);
    assert(idle->selection.count == 2 && !idle->excluded.count);
    assert(g->ticket != old && !g->pending && !g->armed);
    assert([g->selection isEqual:@[ @"music" ]] && [g->excluded isEqual:@[ @"browser" ]]);
    assert([registry[g->uid][@"apps"] isEqual:g->selection]);
    Group *reloaded = restore(g->uid);
    reloaded->selection = idle->selection;
    restoreExclusions(reloaded);
    assert([reloaded->selection isEqual:g->selection]);
    g->armed = g->pending = true;
    // Concurrent ledger update: old audio cannot return via a fresh demand,
    // and a replacement that failed to save must not become active either.
    NSData *saved = inventorySnapshot;
    assert([@"conflict" writeToURL:inventoryPath atomically:YES encoding:NSUTF8StringEncoding error:NULL]);
    uint64_t before = revision;
    assert(commitSelection(g, @[@"new-app"]) == AN_FAILED);
    assert(!g->armed && !g->pending && !g->selection.count && g->saveIssue.length);
    assert(before != revision && ![registry[g->uid][@"apps"] count]);
    assert(![g->excluded containsObject:@"music"]);
    assert([saved writeToURL:inventoryPath atomically:YES]);
    assert(readInventory());
    Group *afterConflict = restore(g->uid);
    assert([afterConflict->selection containsObject:@"music"]);
    restoreExclusions(afterConflict);
    assert(!afterConflict->selection.count && ![registry[g->uid][@"apps"] count]);
    assert(saveDevices() && readInventory());
    assert(![registry[g->uid][@"apps"] count]);
    assert(setSelection(g, @[]) == AN_OK && !g->armed && !g->pending && !g->saveIssue);
    // An inaccessible destination must not promote any new selection.
    NSURL *ledger = inventoryPath;
    inventoryPath = nil;
    g->selection = @[@"keep", @"drop"];
    assert((commitSelection(g, @[@"keep", @"uncommitted"]) == AN_FAILED));
    assert([g->selection isEqual:@[@"keep"]]);
    inventoryPath = ledger;
    assert(saveDevices() && readInventory());
    assert([registry[g->uid][@"apps"] isEqual:@[@"keep"]]);
    [groups removeAllObjects];
    [registry removeAllObjects];
}
static NSData *lastPCM;
static OSStatus fixtureWrite(AudioObjectID plugin, NSData *data) {
    lastPCM = data.copy;
    return 0;
}
static void testRenewalCollision(void) {
    Group *g = [Group new];
    g->uid = @"same-clock";
    for (int i = 0; i < 32; ++i) {
        assert(reserveSource(g));
        uint64_t now = nowNS();
        assert(renewOutputAt(g, now));
        assert(renewOutputAt(g, now) && !outputFailed(g));
        assert(g->ring->confirmed == now + 750000000 && g->ring->accepted == g->ring->confirmed);
        assert(renewOutputAt(g, now + 1) && g->ring->confirmed == now + 750000001);
        // Direct Source renewals still require strict forward progress.
        assert(renewSource(g->playback.context, now + 750000001) == AN_STALE);
        assert(!renewOutputAt(g, now + 1) && outputFailed(g));
        assert(g->ring->confirmed == CLOSED && g->ring->accepted == CLOSED);
        stopSession(g);
        assert(!g->ring && !g->playback.context && !reservations);
        assert(!renewOutput(g));
    }
    puts("Same-clock output renewal, retirement and immediate retry passed");
}
static void testSession(void) {
    const ANApi *api = audio_node_get_api(AN_VERSION_1_0);
    assert(api && !api->capabilities && !api->catalog && !api->acknowledge);
    Group *g = [Group new];
    g->uid = @"fixture";
    Group *duplicate = [Group new];
    duplicate->uid = g->uid;
    assert(reserveSource(g) && !reserveSource(duplicate));
    ANContext *ctx = g->playback.context;
    assert(!api->epoch(ctx));
    assert(api->renew(ctx, nowNS() + 150000000) == AN_OK);
    g->ring->epoch = 33;
    assert(api->epoch(ctx) == 33);
    float data[128];
    for (int i = 0; i < 128; i++)
        data[i] = 0.25f;
    for (int i = 0; i < 8; i++)
        push(g->ring, data, data, 1, 128, 33);
    assert(sendPlayback(&g->playback, fixtureWrite));
    assert(lastPCM.length == sizeof(ACInputPacket) + FeedFrames * 8);
    const ACInputPacket *packet = lastPCM.bytes;
    assert(packet->hostTime && packet->samples[0] == 0.25f && packet->samples[511] == 0.25f);
    ar_input_changed(1);
    assert(!api->epoch(ctx));
    assert(sendPlayback(&g->playback, fixtureWrite));
    assert(lastPCM.length == sizeof(ACInputPacket) &&
           !((const ACInputPacket *)lastPCM.bytes)->hostTime);
    g->ring->epoch = 34;
    assert(api->renew(ctx, nowNS() + 180000000) == AN_OK);
    usleep(200000);
    assert(!api->epoch(ctx));
    assert(api->renew(ctx, nowNS() + SECOND) == AN_STALE);
    stopSession(g);
    assert(!reservations && reserveSource(duplicate));
    stopSession(duplicate);
}
static void testDelegation(void) {
    assert(!showIcon(SMAppServiceStatusNotRegistered));
    assert(showIcon(SMAppServiceStatusEnabled));

    NSTask *child = [NSTask new];
    child.executableURL = [NSURL fileURLWithPath:@"/bin/sleep"];
    child.arguments = @[ @"0.35" ];
    assert([child launchAndReturnError:NULL]);
    pid_t pid = child.processIdentifier;
    assert(acceptTransfer(pid) && !acceptTransfer(getpid()));
    generation = 5;
    NSString *origin = uidFor(NSUUID.UUID);
    downstream = @{origin : [NSSet setWithObject:@"old"]};
    assert((protect(@{@"demand": @[], @"generation" : @4, @"downstream" : @{}}, pid) == AN_STALE));
    assert((protect(@{@"demand": @[], @"generation" : @5, @"downstream" : @{}}, pid) == AN_STALE));
    assert((protect(
                @{@"demand": @[], @"generation" : @5,
                  @"downstream" : @{origin : @[ @"old" ]}},
                pid) == AN_OK));
    assert(showIcon(SMAppServiceStatusEnabled));
    Group *g = [Group new], *local = [Group new];
    g->uid = uidFor(NSUUID.UUID);
    local->uid = uidFor(NSUUID.UUID);
    groups[g->uid] = g;
    groups[local->uid] = local;
    local->armed = local->pending = true;
    NSMutableDictionary *out = [NSMutableDictionary dictionary];
    NSDictionary *args =
        @{@"uid" : g->uid,
          @"payload" : @{@"id":groupID(g), @"bundle_ids":@[]},
          @"expected_revision" : @(revision + 1)};
    NSDictionary *q = @{@"op" : @"appcapture.put", @"args" : args};
    assert(manage(q, pid, out) == AN_STALE && !g->armed);
    assert(manage(q, getpid(), out) == AN_DENIED);
    assert(manage(@{@"op" : @"create"}, pid, out) != AN_OK);
    routeDemand = [NSSet setWithObject:g->uid];
    detachTransfer();
    assert(!routeDemand && detachedDemand && !releaseIfIdle() && hostPID == pid);
    assert([downstream[origin] containsObject:@"old"]);
    assert((protect(@{@"demand":@[], @"generation":@4, @"downstream":@{}}, pid) == AN_STALE));
    assert([downstream[origin] containsObject:@"old"]);
    uint64_t limit = nowNS() + 3 * SECOND;
    while (hostPID && nowNS() < limit)
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:.01]];
    assert(!routeDemand && !detachedDemand && !downstream && !hostPID && !hostLifetime && !g->armed && !g->pending && local->armed &&
           groups.count == 2);
    assert(!releaseIfIdle() && !closing);
    pauseForReview();
    local->selection = @[@"music"];
    assert(!releaseIfIdle() && !closing);
    local->selection = @[];
    assert(releaseIfIdle() && closing);
    closing = false;
    assert(!local->armed && !local->pending && groups.count == 2);
}
// Feed real IOProc entry points with synthetic planar and interleaved buffers.
// Exercises isolation and drift buffering without permission prompts or HAL edits.
static Group *fixtureGroup(NSString *key, NSString *app) {
    Group *g = [Group new];
    g->uid = key;
    g->name = key;
    g->selection = @[ app ];
    g->armed = true;
    assert(reserveSource(g) && renewOutput(g));
    g->ring->epoch = ++serial;
    groups[key] = g;
    return g;
}
static void inject(Group *g, float level, bool planar) {
    float data[256];
    for (unsigned i = 0; i < 256; i++)
        data[i] = level;
    struct {
        UInt32 count;
        AudioBuffer b[2];
    } list = {planar ? 2 : 1, {{planar ? 1 : 2, planar ? 512 : 1024, data}, {1, 512, data + 128}}};
    capture(0, NULL, (const AudioBufferList *)&list, NULL, NULL, NULL, g->ring);
}
// Test against a freshly built plug-in in this process. Never install the
// bundle, publish a real device, request capture access or use a real key.
static AudioServerPlugInDriverRef fixtureHAL;
static uint64_t fixtureHostTime;
static OSStatus writeHAL(AudioObjectID plugin, NSData *payload) {
    AudioObjectPropertyAddress prop = address(ACInputPCM);
    fixtureHostTime = ((const ACInputPacket *)payload.bytes)->hostTime;
    return (*fixtureHAL)
        ->SetPropertyData(fixtureHAL, plugin, 0, &prop, 0, NULL, sizeof payload, &payload);
}
static void testHAL(void) {
    void *lib =
        dlopen("driver/build/AppCapture.driver/Contents/MacOS/AppCapture", RTLD_NOW);
    assert(lib);
    void *(*factory)(CFAllocatorRef, CFUUIDRef) = dlsym(lib, "AppCaptureDriverFactory");
    assert(factory);
    fixtureHAL = factory(NULL, kAudioServerPlugInTypeUUID);
    AudioServerPlugInDriverInterface *driver = *fixtureHAL;
    static const AudioServerPlugInHostInterface host = {0};
    assert(!driver->Initialize(fixtureHAL, &host));
    NSUUID *uuid = NSUUID.UUID;
    uint8_t secret[32] = {17};
    NSData *key = [NSData dataWithBytes:secret length:32];
    NSData *update = packet(uuid, @"アプリ音声", key);
    AudioObjectPropertyAddress table = address(ACInputTable);
    AudioObjectID plugin = kAudioObjectPlugInObject;
    assert(
        !driver->SetPropertyData(fixtureHAL, plugin, 0, &table, 0, NULL, sizeof update, &update));
    AudioObjectPropertyAddress list = address(kAudioPlugInPropertyDeviceList);
    AudioObjectID device = 0;
    UInt32 n = 0;
    assert(!driver->GetPropertyData(fixtureHAL, plugin, 0, &list, 0, NULL, sizeof device, &n,
                                    &device));
    assert(n == sizeof device && device);
    assert(!driver->StartIO(fixtureHAL, device, 1));
    UInt64 time, seed;
    Float64 sample;
    assert(!driver->GetZeroTimeStamp(fixtureHAL, device, 1, &sample, &time, &seed));
    Group *g = fixtureGroup(uidFor(uuid), @"fixture");
    Playback *state = &g->playback;
    [uuid getUUIDBytes:state->uuid];
    memcpy(state->secret, secret, sizeof secret);
    state->plugin = plugin;
    mach_timebase_info_data_t tb;
    mach_timebase_info(&tb);
    state->ticksPerFrame = 1e9 * tb.denom / tb.numer / 48000;
    for (int j = 0; j < 8; j++)
        inject(g, 0.375f, j % 2);
    assert(sendPlayback(state, writeHAL));
    AudioServerPlugInIOCycleInfo cycle = {0};
    cycle.mInputTime.mSampleTime =
        sample + llround((fixtureHostTime - time) / state->ticksPerFrame) + 512;
    float out[FeedFrames * 2];
    for (int phase = 0; phase < 2; phase++) {
        assert(!driver->DoIOOperation(fixtureHAL, device, device + 1, 1,
                                      kAudioServerPlugInIOOperationReadInput, FeedFrames, &cycle,
                                      out, NULL));
        for (int j = 0; j < FeedFrames * 2; j++)
            assert(out[j] == (phase ? 0 : 0.375f));
        if (!phase)
            assert(flushPlayback(state, writeHAL));
    }
    disarm(g);
    [groups removeObjectForKey:g->uid];
    assert(!driver->StopIO(fixtureHAL, device, 1));
    update = packet(uuid, nil, key);
    assert(
        !driver->SetPropertyData(fixtureHAL, plugin, 0, &table, 0, NULL, sizeof update, &update));
    puts("AppCapture tap fixture -> AudioNode -> HAL private feed -> stereo input passed");
}
static void testIsolation(void) {
    Group *a = fixtureGroup(@"A", @"game"), *b = fixtureGroup(@"B", @"music");
    assert(tokenFor(a) != tokenFor(b));
    b->selection = @[ @"music", @"game" ];
    assert([watchTokens()[@"game"] unsignedLongLongValue] == (tokenFor(a) | tokenFor(b)));
    b->selection = @[ @"music" ];
    assert([watchTokens()[@"game"] unsignedLongLongValue] == tokenFor(a));
    Reader r1 = {0}, r2 = {0};
    float x[256], y[256];
    uint64_t ea = active(a->ring), eb = active(b->ring);
    for (int k = 0; k < 1000; k++) {
        inject(a, .25f, false);
        inject(b, -.4f, true);
        unsigned m = pull(a->ring, &r1, x, 128, ea, false),
                 n = pull(b->ring, &r2, y, 128, eb, false);
        assert(m == n && m == (k < 4 ? 0 : 128));
        for (unsigned j = 0; j < m * 2; j++)
            assert(x[j] == .25f && y[j] == -.4f);
    }
    ar_input_changed(tokenFor(a));
    assert(!active(a->ring) && active(b->ring) == eb);
    filterReaders(@[ @[ @"game", @22, @NO, @[ @"A" ] ] ]);
    assert(!a->armed && !a->ring && !a->selection.count && b->armed && active(b->ring) == eb);
    inject(b, -.4f, false);
    assert(pull(b->ring, &r2, y, 128, eb, false) == 128 && y[0] == -.4f);
    a = fixtureGroup(@"A", @"game");
    assert(active(a->ring) != ea && !a->ring->write);
    disarm(a);
    assert(active(b->ring) == eb);
    stop();
    [groups removeAllObjects];
}
static void testNames(void) {
    NSUUID *uuid = NSUUID.UUID;
    NSString *uid = uidFor(uuid);
    registry[uid] = @{@"uuid" : uuid.UUIDString, @"apps" : @[ @"music" ], @"name" : @"Mix"};
    assert(nameError(@"mix", @"new"));
    assert(!nameError(@"mix", uid));
    assert(nameError(@"bad\nname", @"new"));
    assert(nameError([@"" stringByPaddingToLength:43 withString:@"あ" startingAtIndex:0], uid));
    NSData *key = [NSMutableData dataWithLength:32];
    NSData *first = packet(uuid, @"Mix", key), *renamed = packet(uuid, @"音楽", key);
    assert(first.length == 200 && renamed.length == 200 && packet(uuid, nil, key).length == 40);
    assert(!memcmp(first.bytes, renamed.bytes, 56) &&
           !memcmp(first.bytes + 184, renamed.bytes + 184, 16));
    assert([inputUUID(uid) isEqual:uuid]);
    assert(![first isEqual:renamed] && ![uidFor(NSUUID.UUID) isEqual:uid]);
    Group *saved = restore(uid);
    assert(!saved->armed && !saved->ring && [saved->selection isEqual:@[ @"music" ]]);
    saved->armed = true;
    saved->name = @"新しい名前";
    assert(persistGroup(saved));
    assert(readInventory());
    NSDictionary *file = [NSJSONSerialization JSONObjectWithData:inventorySnapshot
                                                         options:0
                                                           error:NULL];
    assert([file[@"groups"][0] count] == 3 && [file[@"groups"][0][@"uid"] isEqual:uid]);
    Group *again = restore(uid);
    assert(!again->armed && [again->name isEqual:@"新しい名前"] && [again->uid isEqual:uid]);
    [registry removeAllObjects];
}

int main(void) {
    @autoreleasepool {
        assert(!audio_node_get_api(0x20000));
        assert(audio_node_get_api(0x10000)->kind == AN_SOURCE);
        groups = [NSMutableDictionary dictionary];
        registry = [NSMutableDictionary dictionary];
        testClock(1.0001, 128);
        testClock(1.0001, 15);
        testClock(.9999, 128);
        testClock(.9999, 15);
        testPeriods();
        testGap();
        NSURL *tmp =
            [NSURL fileURLWithPath:[NSTemporaryDirectory()
                                       stringByAppendingPathComponent:NSUUID.UUID.UUIDString]];
        inventoryPath = [tmp URLByAppendingPathComponent:@"groups.json"];
        assert(readInventory() && !registry.count);
        NSString *suite = NSUUID.UUID.UUIDString;
        refusals = [[NSUserDefaults alloc] initWithSuiteName:suite];
        testNames();
        testIsolation();
        testRenewalCollision();
        testSession();
        if (getenv("AC_TEST_HAL"))
            testHAL();
        testCycles();
        testSelection();
        testDelegation();
        [refusals removePersistentDomainForName:suite];
        [NSFileManager.defaultManager removeItemAtURL:tmp error:NULL];
        puts("AppCapture clock, source, private feed and terminal expiry passed");
    }
}
