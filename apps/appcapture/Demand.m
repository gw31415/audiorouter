// A route and an independent Core Audio reader are equally valid consumers.
// The audio callbacks never touch the process list, file system or permissions.
static NSSet<NSNumber *> *readerDevices;
static uint64_t nextDemandCheck, interval;
static bool permissionReady, permissionInFlight;
static NSString *permissionIssue;
static uint64_t probeDeadline, probeSerial, probeRetry;
static unsigned retryStep;
// A denial has no polling deadline. One explicit change of circumstances
// can retry it, coalescing bursts of workspace and selection notifications.
static uint64_t nextReconsideration;
static void reconsiderPermission(void) {
    if (!permissionIssue || probeRetry || permissionInFlight)
        return;
    for (Group *g in groups.allValues)
        if (g->error == permissionIssue)
            g->error = nil;
    if (nextReconsideration > nowNS())
        probeRetry = nextReconsideration;
    else
        permissionIssue = nil;
    nextReconsideration = MAX(nextReconsideration, nowNS()) + 10 * SECOND;
}

static void resetProbeBackoff(void) {
    if (probeRetry)
        permissionIssue = nil;
    probeRetry = retryStep = 0;
}
static void probeResult(OSStatus result, bool expired) {
    if (!result && !expired) {
        resetProbeBackoff();
        permissionReady = true;
        return;
    }
    // Only known device/transient failures and expired probes auto-retry.
    // Unknown errors may represent a privacy denial. Do not prompt in a loop.
    bool transient = expired || result == kAudioHardwareBadObjectError ||
                     result == kAudioHardwareBadDeviceError ||
                     result == kAudioHardwareBadStreamError ||
                     result == kAudioHardwareNotReadyError ||
                     result == kAudioHardwareNotRunningError;
    if (transient && result != kAudioDevicePermissionsError) {
        probeRetry = nowNS() + (SECOND << MIN(retryStep, 4u));
        retryStep++;
        permissionIssue = expired ? @"macOS の応答を待っています" :
                                    @"オーディオ機器を確認しています";
    } else {
        probeRetry = 0;
        permissionIssue = [NSString stringWithFormat:
            @"アプリ音声を取得できません（%d）。macOS のシステムオーディオ録音の許可と入力を確認してください。",
            (int)result];
    }
}

#ifndef AC_TEST_PERMISSION
static AudioObjectPropertyListenerBlock readerListener;
static void watchReaders(NSSet *current) {
    AudioObjectPropertyAddress key = address(kAudioDevicePropertyDeviceIsRunning);
    for (NSNumber *device in readerDevices)
        if (![current containsObject:device])
            AudioObjectRemovePropertyListenerBlock(device.unsignedIntValue, &key, controlQueue,
                                                   readerListener);
    NSMutableSet *installed = current.mutableCopy;
    for (NSNumber *device in current)
        if (![readerDevices containsObject:device] &&
            AudioObjectAddPropertyListenerBlock(device.unsignedIntValue, &key, controlQueue,
                                                readerListener))
            [installed removeObject:device];
    readerDevices = installed;
}
static NSSet *scanReaders(bool requireComplete) {
    NSMutableDictionary *running = [NSMutableDictionary dictionary];
    NSMutableSet *selected = [NSMutableSet set];
    AudioObjectID plugin = 0;
    for (Group *g in groups.allValues) {
        if (!requireComplete && !g->selection.count)
            continue;
        AudioObjectID device = translate(g->uid, kAudioHardwarePropertyTranslateUIDToDevice);
        if (!plugin)
            plugin = capturePlugin();
        if (!device || !ownedInput(plugin, device)) {
            if (requireComplete)
                return nil;
            continue;
        }
        [selected addObject:@(device)];
        UInt32 value = 0;
        if (!readWord(device, kAudioDevicePropertyDeviceIsRunning, &value) && requireComplete)
            return nil;
        if (value)
            running[@(device)] = g->uid;
    }
    if (!requireComplete)
        watchReaders(selected);
    NSMutableSet *result = [NSMutableSet set];
    if (!running.count)
        return result;
    // Do not filter on GUI visibility, activation policy, bundle or executable.
    // DeviceIsRunning alone also counts muted host inputs.
    NSArray *objects = objectList(kAudioObjectSystemObject, address(kAudioHardwarePropertyProcessObjectList));
    if (!objects && requireComplete)
        return nil;
    NSMutableSet *seen = [NSMutableSet set];
    for (NSNumber *object in objects) {
        pid_t pid = 0;
        UInt32 active = 0;
        AudioObjectID process = object.unsignedIntValue;
        if (!readWord(process, kAudioProcessPropertyPID, &pid) || pid <= 0 ||
            !readWord(process, kAudioProcessPropertyIsRunningInput, &active) || !active)
            continue;
        NSArray *inputsRead = objectList(process, inputs());
        if (!inputsRead && requireComplete)
            return nil;
        if (pid == getpid() || pid == hostPID) {
            [seen addObjectsFromArray:inputsRead];
            continue;
        }
        // A muted route can keep an IOProc alive before the host has attached.
        // PID lookup can only exclude a reader here. It never authorizes IPC.
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        if ([app.bundleIdentifier isEqual:acHostID] &&
            signedRole(@{(__bridge NSString *)kSecGuestAttributePid:@(pid)}, acHostID))
            continue;
        for (NSNumber *device in inputsRead)
            if (running[device])
                [result addObject:running[device]];
    }
    if (requireComplete && !result.count &&
        ![[NSSet setWithArray:running.allKeys] isSubsetOfSet:seen])
        return nil;
    return result;
}
static NSSet *externalReaders(void) { return scanReaders(false); }
#endif

static void endDemand(void) {
#ifndef AC_TEST_PERMISSION
    watchReaders([NSSet set]);
    readerListener = nil;
#endif
    readerDevices = nil;
    routeDemand = nil;
    nextReconsideration = 0;
    permissionReady = permissionInFlight = false;
    permissionIssue = nil;
    resetProbeBackoff();
    probeSerial++;
    interval = nextDemandCheck = 0;
}

// One permission check for all simultaneous consumers. A callback may only
// satisfy the exact set of tickets it observed. Re-evaluate fresh demand on
// the owner queue after every asynchronous result, including wake and edits.
static void checkPermission(NSDictionary *tickets) {
    if (permissionInFlight || permissionReady || permissionIssue || !tickets.count)
        return;
    permissionInFlight = true;
    uint64_t serial = ++probeSerial;
    probeDeadline = nowNS() + 60 * SECOND;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        __block bool valid = false;
        dispatch_sync(controlQueue, ^{
            if (serial != probeSerial || closing || sleeping || inactive)
                return;
            for (NSString *uid in tickets) {
                Group *g = groups[uid];
                if (g && g->pending && [tickets[uid] isEqual:@(g->ticket)])
                    valid = true;
            }
        });
        OSStatus result = valid ? requestPermission() : 0;
        dispatch_async(controlQueue, ^{
            if (serial != probeSerial || closing)
                return;
            permissionInFlight = false;
            for (NSString *uid in tickets) {
                Group *g = groups[uid];
                if (!valid || !g || !g->pending || ![tickets[uid] isEqual:@(g->ticket)])
                    continue;
                probeResult(result, nowNS() >= probeDeadline);
                break;
            }
            reconcileDemand();
        });
    });
}
static void reconcileDemand(void) {
    if (!timer || closing)
        return;
    if (hostPID && !detachedDemand && protectionDeadline && nowNS() >= protectionDeadline) {
        detachedDemand = routeDemand ?: [NSSet set];
        routeDemand = nil;
    }
    NSSet *readers = (sleeping || inactive) ? [NSSet set] : externalReaders();
    NSMutableDictionary *pending = [NSMutableDictionary dictionary];
    bool selected = false, busy = false, waiting = false;
    if (probeRetry && nowNS() >= probeRetry) {
        permissionIssue = nil;
        probeRetry = 0;
    }
    // Do not issue a second request while an OS prompt is still pending.
    // Its late completion is discarded and triggers a fresh evaluation.
    bool slow = permissionInFlight && nowNS() >= probeDeadline;
    NSArray *rows = nil;
    for (Group *g in groups.allValues) {
        selected |= g->selection.count != 0;
        bool wanted = !sleeping && !inactive && g->selection.count &&
                      ([readers containsObject:g->uid] || [routeDemand containsObject:g->uid]);
        if (!wanted) {
            if (g->armed)
                disarm(g);
            if (!g->selection.count)
                g->error = nil;
            g->retryAfter = 0;
            continue;
        }
        if (slow && g->pending)
            g->error = @"macOS の応答を待っています";
        if (permissionIssue) {
            if (g->armed)
                disarm(g);
            g->error = permissionIssue;
            continue;
        }
        if (!g->armed) {
            if (nowNS() < g->retryAfter)
                continue;
            g->retryAfter = nowNS() + 2 * SECOND;
            if (!translate(g->uid, kAudioHardwarePropertyTranslateUIDToDevice))
                continue;
            if (!rows)
                rows = processes(nil, destinations());
            NSSet *blocked = rows ? forbidden(rows)[g->uid] : nil;
            if (!blocked || rejectReaders(g, blocked))
                continue;
            if (!activeProcesses(g, rows).count) {
                waiting = true;
                g->retryAfter = 0;
                continue;
            }
            g->armed = g->pending = true;
            g->ticket++;
            g->error = nil;
            lastScan = 0;
        }
        if (g->pending && permissionReady)
            g->pending = false;
        if (g->pending)
            pending[g->uid] = @(g->ticket);
        busy = true;
    }
    checkPermission(pending);
    // Listener notifications are primary. A slow sweep also catches replaced
    // devices and clients joining an already running IO cycle.
    nextDemandCheck = nowNS() + (busy ? SECOND / 4 : waiting ? SECOND / 2 : 2 * SECOND);
    uint64_t period = sleeping || inactive || !selected ? DISPATCH_TIME_FOREVER :
                      busy ? SECOND / 20 : waiting ? SECOND / 2 : 2 * SECOND;
    if (period != interval) {
        interval = period;
        dispatch_source_set_timer(timer, period == DISPATCH_TIME_FOREVER ?
                                  DISPATCH_TIME_FOREVER : DISPATCH_TIME_NOW,
                                  period, busy ? SECOND / 1000 : SECOND / 5);
    }
}
static void beginDemand(void) {
#ifndef AC_TEST_PERMISSION
    readerListener = ^(UInt32 count, const AudioObjectPropertyAddress *addresses) {
        if (timer && !closing)
            reconcileDemand();
    };
#endif
    reconcileDemand();
}
