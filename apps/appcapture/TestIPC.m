// Isolated transport exercises the same open, lock, lease, mutation and close
// code. No access to production sockets, inventories, devices or permissions.
#import "Audio.m"
#include <assert.h>
static struct sockaddr_un testAddress;
static struct sockaddr_un testEndpoint(void) { return testAddress; }
static bool verifyFixture(int fd, NSString *expected) {
    assert(!verify(fd, @"dev.amas.appcapture.test.wrong"));
    if ([expected isEqual:@"dev.amas.audiorouter.menu"])
        return verify(fd, @"dev.amas.appcapture.test.host");
    assert([expected isEqual:@"dev.amas.appcapture"]);
    return verify(fd, @"dev.amas.appcapture.test.standalone");
}
static _Atomic unsigned permissionCount;
static _Atomic bool permitNow;
static dispatch_semaphore_t finish;
static NSSet *fixtureReaders;
static NSSet *externalReaders(void) { return fixtureReaders; }
static OSStatus requestPermission(void) {
    atomic_fetch_add(&permissionCount, 1);
    dispatch_semaphore_wait(finish, DISPATCH_TIME_FOREVER);
    return permitNow ? noErr : kAudioDevicePermissionsError;
}
// Even a successful mock probe must never target the real HAL.
#ifndef openOutput
#define openOutput(group) ((void)openOutput, false)
#endif
#define AC_TEST_PERMISSION 1
#define endpoint testEndpoint
#define verify verifyFixture
static NSString *testUID = @"dev.amas.appcapture.00000000000000000000000000000001";
static _Atomic bool noSource;
#define processes(ids, origins) (noSource ? @[] : @[@[@"fixture",@100,@YES,@[]],@[@"other",@101,@YES,@[]],@[@"loop",@102,@YES,@[testUID]]])
static _Atomic unsigned catalogCount;
#define applications() (catalogCount++, (NSArray *)@[@{@"id":@"loop",@"label":@"Loop"},@{@"id":@"candidate",@"label":@"Candidate"}])
#define translate(key, selector) ((AudioObjectID)1)
static NSSet *scanReaders(bool complete) { return fixtureReaders; }
#import "Handoff.m"
#undef verify
#undef endpoint
static ADSHandle *session;
static ADSState state;
static const ADSApi *api;
static NSDictionary *snapshot;
static int call(NSString *op, NSDictionary *args, NSString *key) {
    NSDictionary *q = @{@"op":op, @"args":args, @"owner_epoch":hexID(state.owner_epoch),
                        @"request_id":key ?: NSUUID.UUID.UUIDString};
    NSData *data = [NSJSONSerialization dataWithJSONObject:q options:0 error:NULL];
    NSMutableData *out = [NSMutableData dataWithLength:ADS_MAX_JSON];
    uint32_t written = 10;
    assert(api->call(session, data.bytes, (uint32_t)data.length, out.mutableBytes, 10,
                     &written) == ADS_TOO_SMALL && !written);
    int status = api->call(session, data.bytes, (uint32_t)data.length, out.mutableBytes,
                           (uint32_t)out.length, &written);
    out.length = written;
    if (written) {
        snapshot = [NSJSONSerialization JSONObjectWithData:out options:0 error:NULL];
        assert([snapshot isKindOfClass:NSDictionary.class]);
    }
    return status;
}
static void protectFixture(void) {
    NSDictionary *args = @{@"downstream":@{testUID:@[@"old-output"]}, @"demand":@[testUID], @"generation":@1};
    assert(!call(@"appcapture.protect", args, nil));
    args = @{@"downstream":@{testUID:@[]}, @"demand":@[], @"generation":@1};
    assert(call(@"appcapture.protect", args, nil) == ADS_CONFLICT);
}
static void checkDisplay(NSDictionary *row, BOOL expectedEmpty) {
    NSNumber *empty = row[@"display"][@"empty"];
    assert(empty && CFGetTypeID((__bridge CFTypeRef)empty) == CFBooleanGetTypeID());
    assert(empty.boolValue == expectedEmpty && [row[@"display"][@"summary"] length]);
}
static void client(bool ui, NSString *marker) {
    assert(call(@"create", @{}, nil) == ADS_INVALID);
    state.owner_epoch[0] ^= 1;
    assert(call(@"appcapture.status", @{}, nil) == ADS_CONFLICT);
    state.owner_epoch[0] ^= 1;
    if (ui)
        assert(call(@"appcapture.protect", @{}, nil) == ADS_DENIED);
    else {
        protectFixture();
    }
    assert(!call(@"appcapture.status", @{}, nil));
    assert(call(@"appcapture.window", @{}, nil) == (ui ? ADS_OK : ADS_DENIED));
    if (ui) assert(snapshot[@"groups"] && snapshot[@"items"]);
    assert(!call(@"appcapture.status", @{}, nil));
    NSNumber *rev = snapshot[@"revision"];
    assert(!snapshot[@"items"] && rev);
    for (NSDictionary *row in snapshot[@"groups"]) {
        assert(row.count == 3 && row[@"display"] && !row[@"id"] && !row[@"bundle_ids"]);
        checkDisplay(row, NO);
    }
    NSDictionary *query = @{@"uid":testUID, @"expected_revision":rev};
    assert(!call(@"appcapture.panel", query, nil));
    NSNumber *pending = snapshot[@"panel"][@"candidates_pending"];
    assert(pending && CFGetTypeID((__bridge CFTypeRef)pending) == CFBooleanGetTypeID());
    NSDictionary *device = snapshot[@"panel"][@"device"];
    assert([snapshot[@"uid"] isEqual:testUID] && [device[@"uid"] isEqual:testUID] &&
           !snapshot[@"panel"][@"groups"] && [device[@"bundle_ids"] isEqual:@[@"fixture"]]);
    NSMutableDictionary *args = query.mutableCopy;
    args[@"payload"] = @{@"id":device[@"id"], @"bundle_ids":@[@"loop"]};
    assert(call(@"appcapture.put", args, nil) == ADS_DENIED);
    args[@"payload"] = @{@"id":@"wrong", @"bundle_ids":@[]};
    assert(call(@"appcapture.put", args, nil) == ADS_CONFLICT);
    args[@"payload"] = @{@"id":device[@"id"], @"bundle_ids":@[@"fixture", @"fixture"]};
    assert(call(@"appcapture.put", args, nil) == ADS_INVALID);
    args[@"payload"] = @{@"id":device[@"id"], @"bundle_ids":@[@"unlisted"]};
    assert(call(@"appcapture.put", args, nil) == ADS_DENIED);
    args[@"payload"] = @{@"id":device[@"id"], @"bundle_ids":@[@"fixture"]};
    args[@"expected_revision"] = @([rev unsignedLongLongValue] + 1);
    assert(call(@"appcapture.put", args, nil) == ADS_CONFLICT);
    args[@"expected_revision"] = rev;
    assert(!call(@"appcapture.put", args, @"intent"));
    assert(call(@"appcapture.put", args, @"intent") == ADS_CONFLICT);
    assert(!call(@"appcapture.status", @{}, nil));
    assert([snapshot[@"state"] isEqual:@"ready"]);
    assert(!snapshot[@"groups"][0][@"armed"]);
    api->close(session);
    if (!ui) {
        uint64_t until = nowNS() + 8 * SECOND;
        while (![NSFileManager.defaultManager fileExistsAtPath:marker] && nowNS() < until)
            usleep(5000);
        assert([NSFileManager.defaultManager fileExistsAtPath:marker]);
    }
}
static void server(bool host, NSString *path) {
    assert(!permissionCount);
    __block Group *g = [Group new], *local = [Group new];
    dispatch_sync(controlQueue, ^{
        g->uid = testUID;
        g->name = @"Fixture";
        groups[testUID] = g;
        assert(!catalogCount);
        for (NSArray *selection in @[@[], @[@"fixture"]]) {
            g->selection = selection;
            NSData *wire = [NSJSONSerialization dataWithJSONObject:groupSnapshot() options:0 error:NULL];
            NSDictionary *decoded = [NSJSONSerialization JSONObjectWithData:wire options:0 error:NULL];
            checkDisplay(decoded[@"groups"][0], selection.count == 0);
        }
        NSDictionary *compact = groupSnapshot();
        assert(!catalogCount && !compact[@"items"] && !compact[@"groups"][0][@"bundle_ids"]);
        NSDictionary *initial = panelData(g);
        assert(!catalogCount && [initial[@"candidates_pending"] isEqual:@YES]);
        assert([initial[@"device"][@"bundle_ids"] isEqual:@[@"fixture"]] && ![initial[@"items"] count]);
        assert([panelData(nil)[@"candidates_pending"] isEqual:@YES] && !catalogCount);
        if (!host) {
            local->uid = uidFor(NSUUID.UUID);
            local->name = @"Independent";
            local->selection = @[@"other"];
            groups[local->uid] = local;
        }
        reconcileDemand();
        assert(!g->armed && !local->armed && permissionCount == 0);
        noSource = true;
        fixtureReaders = [NSSet setWithObject:g->uid];
        reconcileDemand();
        assert(!g->armed && !g->consumer && !g->ring && !permissionInFlight);
        noSource = false;
        fixtureReaders = nil;
        probeResult(kAudioHardwareBadDeviceError, false);
        assert(probeRetry && permissionIssue && !permissionReady);
        probeRetry = nowNS() - 1;
        reconcileDemand();
        assert(!permissionIssue && !probeRetry);
        probeResult(0, true);
        assert(probeRetry && !permissionReady);
        resetProbeBackoff();
        assert(!permissionIssue);
        probeResult(0, false);
        assert(permissionReady);
        permissionReady = false;
        if (!host) {
            fixtureReaders = [NSSet setWithObject:local->uid];
            reconcileDemand();
            assert(local->pending && !g->armed);
        }
    });
    if (host)
        protectFixture();
    assert([@"" writeToFile:path atomically:YES encoding:NSUTF8StringEncoding error:NULL]);
    uint64_t limit = nowNS() + 10 * SECOND;
    __block bool released = false;
    while (!released && nowNS() < limit) {
        usleep(10000);
        dispatch_sync(ipcQueue, ^{
            dispatch_sync(controlQueue, ^{ released = !peerSource && permissionCount && requests.count; });
        });
    }
    assert(released && permissionCount == 1);
    dispatch_sync(controlQueue, ^{
        assert(host ? (g->armed && g->pending && [routeDemand containsObject:g->uid]) :
                      (!g->armed && local->armed && hostPID && detachedDemand && !routeDemand));
        if (!host) {
            assert([destinations()[@"old-output"] containsObject:testUID]);
            assert([@"" writeToFile:[path stringByAppendingString:@".released"]
                         atomically:YES encoding:NSUTF8StringEncoding error:NULL]);
        }
        // Same device with a direct reader: muting the route must not
        // invalidate its pending ticket, even if the other group is idle.
        if (host) {
            uint64_t ticket = g->ticket;
            fixtureReaders = [NSSet setWithObject:g->uid];
            NSDictionary *muted = @{@"generation":@2, @"demand":@[], @"downstream":@{testUID:@[]}};
            assert(protect(muted, getpid()) == AN_OK);
            reconcileDemand();
            assert(g->pending && g->ticket == ticket && !routeDemand.count);
            fixtureReaders = nil;
            reconcileDemand();
            assert(!g->armed && g->ticket != ticket);
            fixtureReaders = [NSSet setWithObject:g->uid];
            reconcileDemand();
            assert(g->pending);
        }
        sleeping = true;
        stop();
        reconcileDemand();
        assert(!g->armed && !local->armed);
    });
    dispatch_semaphore_signal(finish);
    __block bool waiting = true;
    while (waiting && nowNS() < limit) {
        usleep(1000);
        dispatch_sync(controlQueue, ^{ waiting = permissionInFlight; });
    }
    assert(!waiting);
    dispatch_sync(controlQueue, ^{ assert(!g->armed && !g->error); });
    dispatch_sync(controlQueue, ^{
        assert(!permissionReady && !permissionIssue);
        sleeping = false;
        routeDemand = nil;
        fixtureReaders = nil;
        reconcileDemand();
        assert(!g->armed && !local->armed);
    });
    // A fresh use after wake may request permission. Denial is not polled.
    dispatch_sync(controlQueue, ^{
        fixtureReaders = [NSSet setWithObject:g->uid];
        reconcileDemand();
        assert(g->pending);
    });
    dispatch_semaphore_signal(finish);
    waiting = true;
    while (waiting && nowNS() < limit) {
        usleep(1000);
        dispatch_sync(controlQueue, ^{ waiting = permissionInFlight; });
    }
    dispatch_sync(controlQueue, ^{
        assert(!waiting && permissionIssue && !g->armed && !permissionReady);
        resetProbeBackoff();
        assert(permissionIssue && !probeRetry);
        for (int i = 0; i < 5; ++i)
            reconcileDemand();
        assert(permissionCount == 2 && !permissionInFlight);
        fixtureReaders = nil;
        reconsiderPermission();
        assert(!permissionIssue && !probeRetry);
        probeResult(-1, false);
        assert(permissionIssue && !probeRetry);
        reconsiderPermission();
        assert(probeRetry && permissionIssue);
        probeRetry = nowNS();
        reconcileDemand();
        assert(!permissionInFlight && !permissionIssue);
        permitNow = true;
        fixtureReaders = [NSSet setWithObject:g->uid];
        reconcileDemand();
        assert(permissionInFlight && g->pending && !local->armed);
    });
    dispatch_semaphore_signal(finish);
    waiting = true;
    while (waiting && nowNS() < limit) {
        usleep(1000);
        dispatch_sync(controlQueue, ^{ waiting = permissionInFlight; });
    }
    dispatch_sync(controlQueue, ^{
        assert(!waiting && permissionReady && !permissionIssue && permissionCount == 3);
        fixtureReaders = nil;
        reconcileDemand();
        assert(!g->armed && !local->armed);
    });
    api->close(session);
    assert(!groups && !ownerEpoch && !timer && !hostLifetime && claimFD == -1);
}
static void mark(NSString *path) {
    assert([@"" writeToFile:path atomically:YES encoding:NSUTF8StringEncoding error:NULL]);
}
static void waitMarker(NSString *path) {
    uint64_t until = nowNS() + 10 * SECOND;
    while (![NSFileManager.defaultManager fileExistsAtPath:path] && nowNS() < until)
        usleep(5000);
    assert([NSFileManager.defaultManager fileExistsAtPath:path]);
}
static void handoff(bool host, bool fail, ADSConfig config, NSString *base) {
    NSString *released = [base stringByAppendingString:@".released"];
    NSString *done = [base stringByAppendingString:@".done"];
    NSString *epoch = hexID(state.owner_epoch);
    if (host) {
        protectFixture();
        mark([base stringByAppendingString:@".protected"]);
        waitMarker(released);
        assert(call(@"appcapture.status", @{}, nil) == ADS_OUTCOME_UNKNOWN);
        api->close(session);
        if (!fail) {
            usleep(2000000);
            assert(!api->open(&config, &session, &state) && state.locality == ADS_LOCAL);
            assert(![epoch isEqual:hexID(state.owner_epoch)]);
            protectFixture();
            waitMarker(done);
            api->close(session);
        }
        return;
    }
    dispatch_sync(controlQueue, ^{
        Group *g = [Group new];
        g->uid = testUID;
        g->name = @"Idle";
        groups[testUID] = g;
    });
    mark(base);
    waitMarker([base stringByAppendingString:@".protected"]);
    dispatch_sync(controlQueue, ^{
        assert([routeDemand containsObject:testUID] && !permissionCount);
        protectionDeadline = nowNS() - 1;
        reconcileDemand();
        assert(!routeDemand && detachedDemand && [downstream[testUID] containsObject:@"old-output"]);
        assert(!sealForHost());
        NSDictionary *renewal = @{@"downstream":@{testUID:@[@"old-output"]},
                                  @"demand":@[testUID], @"generation":@1};
        assert(!protect(renewal, hostPID) && [routeDemand containsObject:testUID]);
        fixtureReaders = nil;
        assert(!sealForHost()); // unknown
        fixtureReaders = [NSSet setWithObject:testUID];
        assert(!sealForHost());
        fixtureReaders = [NSSet set];
        Group *g = groups[testUID];
        g->armed = true;
        assert(!sealForHost());
        g->armed = false;
        assert(sealForHost());
    });
    assert(!pollHandoff(&session, false));
    mark(released);
    uint64_t until = nowNS() + (fail ? SECOND : 6 * SECOND);
    bool ready = false;
    while (!ready && nowNS() < until) {
        usleep(100000);
        ready = pollHandoff(&session, false);
    }
    if (fail) {
        assert(!ready && !pollHandoff(&session, true) && session && !session->proxy);
    } else {
        assert(ready && session->proxy && session->ready);
    }
    assert(![epoch isEqual:hexID(session->epoch)] && !permissionCount);
    api->close(session);
    mark(done);
}
// A caller may inspect before open. No owner lock, socket, mutable owner
// state, process scan, or file should result from these calls.
static void inspectFixture(void) {
    assert(api->inspect && (api->capabilities & ADS_CAP_INSPECT));
    NSString *root = NSProcessInfo.processInfo.environment[@"XDG_CONFIG_HOME"];
    NSURL *file = configURL(nil, false);
    NSFileManager *fm = NSFileManager.defaultManager;
    assert(![fm fileExistsAtPath:root]);
    NSMutableData *buffer = [NSMutableData dataWithLength:ADS_MAX_JSON];
    uint32_t n = 42;
    assert(api->inspect(buffer.mutableBytes, 1, &n) == ADS_TOO_SMALL && !n);
    assert(!api->inspect(buffer.mutableBytes, ADS_MAX_JSON, &n));
    NSDictionary *(^decode)(uint32_t) = ^NSDictionary *(uint32_t length) {
        return [NSJSONSerialization JSONObjectWithData:[buffer subdataWithRange:NSMakeRange(0, length)]
                                               options:0 error:NULL];
    };
    assert([decode(n) isEqual:@{@"groups":@[]}]);
    assert(![fm fileExistsAtPath:root]);
    assert([fm createDirectoryAtPath:root withIntermediateDirectories:YES attributes:nil error:NULL]);
    NSDictionary *sample = @{@"uid":testUID, @"name":@"Music", @"bundle_ids":@[@"private.selection"]};
    NSData *data = [NSJSONSerialization dataWithJSONObject:@{@"groups":@[sample]} options:0 error:NULL];
    assert([data writeToURL:file atomically:YES]);
    assert(!api->inspect(buffer.mutableBytes, ADS_MAX_JSON, &n));
    NSDictionary *expected = @{@"groups":@[@{@"uid":testUID, @"name":@"Music", @"kind":@"input"}]};
    assert([decode(n) isEqual:expected]);
    assert([[NSData dataWithContentsOfURL:file] isEqual:data]);
    assert([@"invalid" writeToURL:file atomically:YES encoding:NSUTF8StringEncoding error:NULL]);
    assert(api->inspect(buffer.mutableBytes, ADS_MAX_JSON, &n) == ADS_UNAVAILABLE && !n);
    assert([fm removeItemAtURL:file error:NULL]);
    assert(!groups && !registry && !ownerEpoch && !inventoryPath && !timer &&
           !refusals && claimFD == -1 && !opened && !permissionCount && !catalogCount);
    assert(![fm fileExistsAtPath:@(testAddress.sun_path)]);
    assert(![fm fileExistsAtPath:[[@(testAddress.sun_path) stringByDeletingLastPathComponent]
                                   stringByAppendingPathComponent:@"instance.lock"]]);
    puts("Read-only inventory returns identity only, without opening an owner");
}
int main(int argc, char **argv) {
    @autoreleasepool {
        assert(argc == 4);
        (void)applications; (void)processes; (void)destinations;
        testAddress = endpoint();
        assert(strlcpy(testAddress.sun_path, argv[2], sizeof(testAddress.sun_path)) <
               sizeof(testAddress.sun_path));
        if (!strcmp(argv[1], "bad")) {
            int fd = socket(AF_UNIX, SOCK_STREAM, 0);
            assert(fd >= 0 && !connect(fd, (struct sockaddr *)&testAddress, sizeof(testAddress)));
            char byte;
            assert(read(fd, &byte, 1) == 0);
            close(fd);
            return 0;
        }
        bool host = strstr(argv[0], "/host") != NULL;
        bool takeover = !strcmp(argv[1], "handoff") || !strcmp(argv[1], "fallback");
        bool owner = takeover ? !host : !strcmp(argv[1], "server");
        finish = dispatch_semaphore_create(0);
        api = audio_device_service_get_api(ADS_VERSION_1_0);
        assert(api && api->size == sizeof *api && !audio_device_service_get_api(2<<16));
        if (!strcmp(argv[1], "inspect")) {
            inspectFixture();
            return 0;
        }
        ADSConfig config = {sizeof config, host ? ADS_HOST : ADS_STANDALONE, ADS_ATTACH_ONLY};
        state.size = sizeof state;
        assert(api->open(&config, &session, &state) == ADS_INVALID);
        [NSUUID.UUID getUUIDBytes:config.host_instance];
        if (owner)
            assert(api->open(&config, &session, &state) == ADS_UNAVAILABLE);
        config.mode = ADS_CLAIM_IF_IDLE;
        assert(api->open(&config, &session, &state) == ADS_OK);
        assert(state.locality == (owner ? ADS_LOCAL : ADS_PROXY));
        ADSHandle *other;
        assert(api->open(&config, &other, &state) == ADS_BUSY);
        if (takeover) {
            handoff(host, !strcmp(argv[1], "fallback"), config, @(argv[3]));
            return 0;
        }
        if (owner) {
            NSString *old = hexID(state.owner_epoch);
            server(host, @(argv[3]));
            assert(!api->open(&config, &session, &state));
            assert(![old isEqual:hexID(state.owner_epoch)] && !groups.count && permissionCount == 3);
            api->close(session);
        } else
            client(!host, @(argv[3]));
    }
    return 0;
}
