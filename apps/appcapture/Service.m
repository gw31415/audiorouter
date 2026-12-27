#import "DeviceService.h"
#import "Audio.m"
#import "Loopback.m"

static NSString *message;
static uint64_t checked, lastScan, generation;
static dispatch_source_t hostLifetime, timer;
static dispatch_queue_t controlQueue;
static bool hosted, sleeping, inactive, closing;
static NSSet *routeDemand;
static void reconcileDemand(void);
static void reconsiderPermission(void);
static NSString *ownerEpoch;
static void pauseForReview(void);
#import "Devices.m"
#import "Sessions.m"

// Probe only our own process and only while an input has demand.
#ifndef AC_TEST_PERMISSION
static OSStatus requestPermission(void) {
    pid_t pid = getpid();
    AudioObjectPropertyAddress a = address(kAudioHardwarePropertyTranslatePIDToProcessObject);
    AudioObjectID idNumber = 0;
    UInt32 n = sizeof(idNumber);
    if (AudioObjectGetPropertyData(kAudioObjectSystemObject, &a, sizeof(pid), &pid, &n,
                                   &idNumber) ||
        !idNumber)
        return kAudioHardwareBadObjectError;
    AudioObjectID t = 0, d = 0;
    AudioDeviceIOProcID io = NULL;
    NSString *uid = [@"dev.amas.appcapture.test." stringByAppendingString:NSUUID.UUID.UUIDString];
    OSStatus result = ar_create_input(&idNumber, 1, uid.UTF8String, &t, &d);
    if (!result)
        result = AudioDeviceCreateIOProcIDWithBlock(
            &io, d, NULL,
            ^(const AudioTimeStamp *a, const AudioBufferList *b, const AudioTimeStamp *c,
              AudioBufferList *x, const AudioTimeStamp *y){
            });
    if (!result) {
        result = AudioDeviceStart(d, io);
        if (!result)
            AudioDeviceStop(d, io);
        AudioDeviceDestroyIOProcID(d, io);
    }
    ar_destroy_input(t, d);
    return result;
}
#endif
#import "Management.m"
static NSString *const acHostID = @"dev.amas.audiorouter.menu";
static NSString *const acStandaloneID = @"dev.amas.appcapture";
#import "Demand.m"

// One local owner and at most one authenticated peer of the other role.
// IPC uses a persistent connection. EOF is a release even if the host lives.
static dispatch_queue_t ipcQueue;
static dispatch_source_t listener, peerSource;
static int claimFD = -1;
static NSMutableArray *observers;
static NSMutableSet *requests;
static NSString *peerInstance;

static _Atomic bool opened;
struct ADSHandle {
    uint32_t role;
    uint8_t epoch[16], instance[16];
    int fd;
    bool proxy, ready;
};
static NSString *hexID(const uint8_t bytes[16]) {
    char s[33];
    for (int i = 0; i < 16; i++)
        snprintf(s + 2 * i, 3, "%02x", bytes[i]);
    return @(s);
}
static bool parseID(id value, uint8_t bytes[16]) {
    if (![value isKindOfClass:NSString.class] || [value length] != 32)
        return false;
    for (unsigned i = 0; i < 32; ++i) {
        unichar c = [value characterAtIndex:i];
        int digit = (c >= '0' && c <= '9') ? c - '0' :
                    (c >= 'a' && c <= 'f') ? c - 'a' + 10 : -1;
        if (digit < 0)
            return false;
        bytes[i/2] = (i % 2 ? bytes[i/2] * 16 : 0) + digit;
    }
    return memcmp(bytes, (uint8_t[16]){}, 16) != 0;
}
static bool validCommand(NSDictionary *q) {
    NSString *key = q[@"request_id"];
    return [q[@"op"] isKindOfClass:NSString.class] &&
           [q[@"op"] hasPrefix:@"appcapture."] &&
           [q[@"args"] isKindOfClass:NSDictionary.class] &&
           [key isKindOfClass:NSString.class] && key.length &&
           [key lengthOfBytesUsingEncoding:NSUTF8StringEncoding] <= 128;
}
static NSDictionary *answer(int status, NSDictionary *result) {
    return @{@"status":@(status), @"result":result ?: @{}};
}
// Invoked only on controlQueue. local UI requests use the actual owner, never
// the PID of a transient settings window. Only a host may install protection.
static NSDictionary *execute(NSDictionary *q, NSString *instance, pid_t pid, bool ui) {
    if (closing)
        return answer(ADS_UNAVAILABLE, nil);
    if (!validCommand(q))
        return answer(ADS_INVALID, nil);
    if (![ownerEpoch isEqual:q[@"owner_epoch"]])
        return answer(ADS_CONFLICT, nil);
    NSString *op = q[@"op"];
    if (ui && [op isEqual:@"appcapture.protect"])
        return answer(ADS_DENIED, nil);
    if (ui)
        pid = hosted ? getpid() : 0;
    if ([op isEqual:@"appcapture.window"])
        return ui ? answer(AN_OK, panelData(nil)) : answer(AN_DENIED, nil);
    BOOL readOnly = [op isEqual:@"appcapture.status"] || [op isEqual:@"appcapture.panel"];
    if (!readOnly && ![op isEqual:@"appcapture.protect"]) {
        NSString *key = [instance stringByAppendingString:q[@"request_id"]];
        if ([requests containsObject:key])
            return answer(ADS_CONFLICT, nil);
        if (requests.count >= 65536)
            return answer(ADS_BUSY, nil);
        [requests addObject:key];
    }
    NSMutableDictionary *out = [NSMutableDictionary dictionary];
    NSString *old = message;
    ANStatus status = manage(q, pid, out);
    if (!status && !readOnly)
        reconcileDemand();
    if (status == AN_STALE)
        out[@"message"] = @"設定が変わりました。対象を確認してやり直してください";
    else if (status)
        out[@"message"] = message != old && message.length ? message : @"操作を完了できません";
    return answer(status, out);
}
static void disconnectPeer(void) {
    if (!peerSource)
        return;
    dispatch_source_cancel(peerSource);
    peerSource = nil;
    peerInstance = nil;
    dispatch_sync(controlQueue, ^{
        if (!hosted)
            detachTransfer();
    });
}
static void handleRequest(int fd, pid_t pid, bool ui) {
    NSDictionary *q = receiveJSON(fd);
    if (!q || [q[@"release"] isEqual:@YES]) {
        disconnectPeer();
        if (q)
            sendJSON(fd, @{@"released":@YES});
        return;
    }
    __block NSDictionary *reply;
    dispatch_sync(controlQueue, ^{
        struct pollfd peer = {fd, POLLIN, 0};
        if (poll(&peer, 1, 0) == 0)
            reply = execute(q, peerInstance, pid, ui);
    });
    bool sent = reply && sendJSON(fd, reply);
    if (!sent)
        disconnectPeer();
}
static void attachPeer(int fd) {
    configure(fd);
    pid_t pid = 0;
    socklen_t n = sizeof(pid);
    bool ui = hosted;
    if (!verify(fd, ui ? acStandaloneID : acHostID) ||
        getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &pid, &n) || n != sizeof(pid) || pid <= 0) {
        close(fd);
        return;
    }
    NSDictionary *hello = receiveJSON(fd);
    __block bool ready = false;
    dispatch_sync(controlQueue, ^{
        ready = hosted && !closing && generation && !detachedDemand &&
                nowNS() < protectionDeadline && !malformed && !unverified.count;
    });
    uint8_t bytes[16];
    if (peerSource || !parseID(hello[@"instance"], bytes) ||
        ![hello[@"version"] isEqual:@(ADS_VERSION_1_0)] ||
        !sendJSON(fd, @{@"owner_epoch":ownerEpoch, @"version":@(ADS_VERSION_1_0), @"ready":@(ready)})) {
        close(fd);
        return;
    }
    peerInstance = hello[@"instance"];
    peerSource = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, fd, 0, ipcQueue);
    dispatch_source_set_event_handler(peerSource, ^{
        @autoreleasepool { handleRequest(fd, pid, ui); }
    });
    dispatch_source_set_cancel_handler(peerSource, ^{ close(fd); });
    dispatch_resume(peerSource);
}
static int connectOwner(ADSHandle *h) {
    struct sockaddr_un a = endpoint();
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0)
        return ADS_UNAVAILABLE;
    configure(fd);
    bool ui = h->role == ADS_STANDALONE;
    if (connect(fd, (struct sockaddr *)&a, sizeof a)) {
        int status = errno == ENOENT || errno == ECONNREFUSED ? ADS_UNAVAILABLE : ADS_BUSY;
        close(fd);
        return status;
    }
    if (!verify(fd, ui ? acHostID : acStandaloneID)) {
        close(fd);
        return ADS_DENIED;
    }
    NSDictionary *hello = @{@"version":@(ADS_VERSION_1_0), @"instance":hexID(h->instance)};
    NSDictionary *response = sendJSON(fd, hello) ? receiveJSON(fd) : nil;
    if (![response[@"version"] isEqual:@(ADS_VERSION_1_0)] ||
        !parseID(response[@"owner_epoch"], h->epoch)) {
        close(fd);
        return ADS_BUSY;
    }
    h->fd = fd;
    h->proxy = true;
    h->ready = [response[@"ready"] isEqual:@YES];
    return ADS_OK;
}

// Only the lock holder may initialize or repair the saved input inventory.
static void startOwner(void) {
    groups = [NSMutableDictionary dictionary];
    requests = [NSMutableSet set];
    message = @"";
    do {
        arc4random_buf(&revision, sizeof revision);
        revision &= INT64_MAX;
    } while (!revision);
#ifdef AC_TEST_PERMISSION
    refusals = [[NSUserDefaults alloc] initWithSuiteName:NSUUID.UUID.UUIDString];
#else
    refusals = [[NSUserDefaults alloc] initWithSuiteName:acStandaloneID];
#endif
    loadDevices(refusals);
    openGroups();
    for (Group *g in groups.allValues)
        restoreExclusions(g);
    sleeping = inactive = closing = false;
#ifndef AC_TEST_PERMISSION
    NSDictionary *session = CFBridgingRelease(CGSessionCopyCurrentDictionary());
    inactive = ![session[(__bridge NSString *)kCGSessionOnConsoleKey] boolValue];
#endif
    observers = [NSMutableArray array];
    NSNotificationCenter *center = NSWorkspace.sharedWorkspace.notificationCenter;
    for (NSString *name in @[NSWorkspaceWillSleepNotification, NSWorkspaceDidWakeNotification,
                             NSWorkspaceSessionDidResignActiveNotification,
                             NSWorkspaceSessionDidBecomeActiveNotification,
                             NSWorkspaceDidDeactivateApplicationNotification]) {
        NSString *epoch = ownerEpoch;
        id token = [center addObserverForName:name object:nil queue:nil usingBlock:^(NSNotification *n) {
            bool settings = [name isEqual:NSWorkspaceDidDeactivateApplicationNotification];
            if (settings && ![[n.userInfo[NSWorkspaceApplicationKey] bundleIdentifier]
                             isEqual:@"com.apple.systempreferences"])
                return;
            dispatch_async(controlQueue, ^{
                if (![ownerEpoch isEqual:epoch])
                    return;
                if (settings) {
                    reconsiderPermission();
                    reconcileDemand();
                    return;
                }
                if ([name isEqual:NSWorkspaceWillSleepNotification] ||
                    [name isEqual:NSWorkspaceDidWakeNotification])
                    sleeping = [name isEqual:NSWorkspaceWillSleepNotification];
                else
                    inactive = [name isEqual:NSWorkspaceSessionDidResignActiveNotification];
                stop();
                resetProbeBackoff();
                if (!sleeping && !inactive) reconsiderPermission();
                reconcileDemand();
            });
        }];
        [observers addObject:token];
    }
    timer = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0, controlQueue);
    dispatch_source_set_event_handler(timer, ^{
        @autoreleasepool {
            if (nowNS() >= nextDemandCheck)
                reconcileDemand();
            if (watchTokens().count)
                tick();
            else
                ar_stop_watch();
        }
    });
    dispatch_resume(timer);
    beginDemand();

}
static void stopOwner(void) {
    dispatch_sync(ipcQueue, ^{
        dispatch_source_cancel(listener);
        listener = nil;
        disconnectPeer();
    });
    dispatch_sync(controlQueue, ^{
        closing = true;
        endDemand();
        dispatch_source_cancel(timer);
        timer = nil;
        for (id observer in observers)
            [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:observer];
        observers = nil;
        stop();
        endTransfer();
        ownerEpoch = scanningEpoch = nil;
        panelApps = panelProcesses = nil;
        panelScanTime = 0;
        panelOrigins = nil;
        requests = nil;
        groups = registry = nil;
        inventorySnapshot = nil;
        refusals = nil;
    });
    struct sockaddr_un a = endpoint();
    unlink(a.sun_path);
    close(claimFD);
    claimFD = -1;
}
static int claimOwner(ADSHandle *h) {
    struct sockaddr_un a = endpoint();
    NSString *dir = [@(a.sun_path) stringByDeletingLastPathComponent];
    struct stat st;
    if ((mkdir(dir.fileSystemRepresentation, 0700) && errno != EEXIST) ||
        lstat(dir.fileSystemRepresentation, &st) || !S_ISDIR(st.st_mode) ||
        st.st_uid != getuid() || (st.st_mode & 077))
        return ADS_DENIED;
    NSString *lock = [dir stringByAppendingPathComponent:@"instance.lock"];
    claimFD = open(lock.fileSystemRepresentation,
                   O_RDWR | O_CREAT | O_EXLOCK | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW, 0600);
    if (claimFD < 0) {
        if (errno != EWOULDBLOCK)
            return ADS_DENIED;
        int status = connectOwner(h);
        return status == ADS_UNAVAILABLE ? ADS_BUSY : status;
    }
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    unlink(a.sun_path);
    if (fd < 0 || bind(fd, (struct sockaddr *)&a, sizeof a) || listen(fd, 8)) {
        if (fd >= 0)
            close(fd);
        close(claimFD);
        claimFD = -1;
        return ADS_UNAVAILABLE;
    }
    configure(fd);
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        controlQueue = dispatch_queue_create("dev.amas.appcapture.owner", DISPATCH_QUEUE_SERIAL);
        ipcQueue = dispatch_queue_create("dev.amas.appcapture.ipc", DISPATCH_QUEUE_SERIAL);
    });
    [NSUUID.UUID getUUIDBytes:h->epoch];
    dispatch_sync(controlQueue, ^{
        hosted = h->role == ADS_HOST;
        ownerEpoch = hexID(h->epoch);
        startOwner();
    });
    listener = dispatch_source_create(DISPATCH_SOURCE_TYPE_READ, fd, 0, ipcQueue);
    dispatch_source_set_event_handler(listener, ^{
        @autoreleasepool {
            int client = accept(fd, NULL, NULL);
            if (client >= 0)
                attachPeer(client);
        }
    });
    dispatch_source_set_cancel_handler(listener, ^{ close(fd); });
    dispatch_resume(listener);
    return ADS_OK;
}
static int32_t serviceOpen(const ADSConfig *config, ADSHandle **out, ADSState *state) {
    @autoreleasepool {
        if (!out)
            return ADS_INVALID;
        *out = NULL;
        if (!config || config->size < sizeof *config || !state || state->size < sizeof *state ||
            (config->role != ADS_HOST && config->role != ADS_STANDALONE) ||
            (config->mode != ADS_ATTACH_ONLY && config->mode != ADS_CLAIM_IF_IDLE) ||
            !memcmp(config->host_instance, (uint8_t[16]){}, 16))
            return ADS_INVALID;
        if (atomic_exchange(&opened, true))
            return ADS_BUSY;
        ADSHandle *h = calloc(1, sizeof *h);
        if (!h) {
            atomic_store(&opened, false);
            return ADS_UNAVAILABLE;
        }
        h->role = config->role;
        memcpy(h->instance, config->host_instance, 16);
        int status = config->mode == ADS_ATTACH_ONLY ? connectOwner(h) : claimOwner(h);
        if (status) {
            free(h);
            atomic_store(&opened, false);
            return status;
        }
        state->locality = h->proxy ? ADS_PROXY : ADS_LOCAL;
        memcpy(state->owner_epoch, h->epoch, 16);
        *out = h;
        return ADS_OK;
    }
}
static NSDictionary *exchangeRequest(ADSHandle *h, NSDictionary *q) {
    if (!validCommand(q))
        return answer(ADS_INVALID, nil);
    if (![hexID(h->epoch) isEqual:q[@"owner_epoch"]])
        return answer(ADS_CONFLICT, nil);
    if (!h->proxy) {
        __block NSDictionary *reply;
        dispatch_sync(controlQueue, ^{
            reply = execute(q, hexID(h->instance), getpid(), h->role == ADS_STANDALONE);
        });
        return reply;
    }
    int fd = h->fd;
    if (fd < 0)
        return answer(ADS_UNAVAILABLE, nil);
    NSDictionary *reply = sendJSON(fd, q) ? receiveJSON(fd) : nil;
    if (![reply[@"status"] isKindOfClass:NSNumber.class] ||
        ![reply[@"result"] isKindOfClass:NSDictionary.class]) {
        close(fd);
        h->fd = -1;
        return answer(ADS_OUTCOME_UNKNOWN, nil);
    }
    return reply;
}
static int32_t serviceCall(ADSHandle *h, const uint8_t *req, uint32_t len, uint8_t *out,
                           uint32_t cap, uint32_t *written) {
    @autoreleasepool {
        if (!written)
            return ADS_INVALID;
        *written = 0;
        if (!h || !req || !len || len > ADS_MAX_JSON || !out)
            return ADS_INVALID;
        if (cap < ADS_MAX_JSON)
            return ADS_TOO_SMALL;
        NSData *data = [NSData dataWithBytes:req length:len];
        NSDictionary *q = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
        if (![q isKindOfClass:NSDictionary.class])
            return ADS_INVALID;
        NSDictionary *reply = exchangeRequest(h, q);
        NSData *result = [NSJSONSerialization dataWithJSONObject:reply[@"result"] options:0 error:NULL];
        if (!result.length || result.length > ADS_MAX_JSON)
            return ADS_OUTCOME_UNKNOWN;
        memcpy(out, result.bytes, result.length);
        *written = (uint32_t)result.length;
        return [reply[@"status"] intValue];
    }
}
static void serviceClose(ADSHandle *h) {
    @autoreleasepool {
        if (!h)
            return;
        if (!h->proxy)
            stopOwner();
        else if (h->fd >= 0) {
            if (sendJSON(h->fd, @{@"release":@YES}))
                receiveJSON(h->fd);
            close(h->fd);
        }
        free(h);
        atomic_store(&opened, false);
    }
}
// Pure inventory view: no lock, registration, process scan, credential,
// persistent preference change, reader monitor or connection to the owner.
static int32_t serviceInspect(uint8_t *out, uint32_t cap, uint32_t *written) {
    @autoreleasepool {
        if (!written)
            return ADS_INVALID;
        *written = 0;
        if (!out)
            return ADS_INVALID;
        if (cap < ADS_MAX_JSON)
            return ADS_TOO_SMALL;
#ifdef AC_TEST_PERMISSION
        NSUserDefaults *domain = nil;
#else
        NSUserDefaults *domain = [[NSUserDefaults alloc] initWithSuiteName:acStandaloneID];
#endif
        NSDictionary *entries = inventoryAt(configURL(domain, false), NULL);
        if (!entries)
            return ADS_UNAVAILABLE;
        NSMutableArray *rows = [NSMutableArray array];
        for (NSString *uid in [entries.allKeys sortedArrayUsingSelector:@selector(compare:)])
            [rows addObject:@{@"uid":uid, @"name":entries[uid][@"name"], @"kind":@"input"}];
        NSData *result = [NSJSONSerialization dataWithJSONObject:@{@"groups":rows} options:0 error:NULL];
        if (!result.length || result.length > cap)
            return ADS_UNAVAILABLE;
        memcpy(out, result.bytes, result.length);
        *written = (uint32_t)result.length;
        return ADS_OK;
    }
}
__attribute__((visibility("default")))
const ADSApi *audio_device_service_get_api(uint32_t version) {
    static const ADSApi api = {sizeof(ADSApi), ADS_VERSION_1_0, ADS_CAP_SELECTION | ADS_CAP_INSPECT,
                               serviceOpen, serviceCall, serviceClose, serviceInspect};
    return version == api.version ? &api : NULL;
}
