#import <AppKit/AppKit.h>
#import <CoreAudio/AudioHardwareTapping.h>
#import <CoreAudio/CATapDescription.h>
#import <libproc.h>
#import <unistd.h>

// Verified by the control transport. Never exempt arbitrary readers by name.
static _Atomic pid_t hostPID;
static NSArray<NSRunningApplication *> *runningApps(void) {
    return NSWorkspace.sharedWorkspace.runningApplications;
}

static BOOL selectable(NSRunningApplication *app) {
    return !app.terminated && app.activationPolicy == NSApplicationActivationPolicyRegular &&
           app.processIdentifier > 0 && app.processIdentifier != getpid() &&
           app.bundleIdentifier.length && [app.bundleURL.pathExtension isEqual:@"app"] &&
           app.processIdentifier != atomic_load(&hostPID) &&
           ![app.bundleIdentifier isEqual:@"dev.amas.appcapture"] &&
           ![app.bundleIdentifier isEqual:NSBundle.mainBundle.bundleIdentifier];
}

static NSArray *applications(void) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            NSMutableDictionary *rows = [NSMutableDictionary dictionary];
            for (NSRunningApplication *app in runningApps()) {
                if (!selectable(app))
                    continue;
                NSString *key = app.bundleIdentifier;
                rows[key] = @{@"id" : key, @"label" : app.localizedName ?: key};
            }
            return [rows.allValues sortedArrayUsingDescriptors:@[
                [NSSortDescriptor
                    sortDescriptorWithKey:@"label"
                                ascending:YES
                                 selector:@selector(localizedCaseInsensitiveCompare:)],
                [NSSortDescriptor sortDescriptorWithKey:@"id" ascending:YES]
            ]];
        }
        return NULL;
    }
}

// Match the main executable or a helper inside the selected app's actual
// bundle. Never infer ownership from a shared name or bundle ID prefix.
static NSString *processPath(pid_t pid) {
    char path[PROC_PIDPATHINFO_MAXSIZE];
    if (proc_pidpath(pid, path, sizeof(path)) <= 0)
        return nil;
    return [NSString stringWithUTF8String:path].stringByResolvingSymlinksInPath;
}

static BOOL ownsProcess(NSRunningApplication *app, pid_t pid, NSString *exe, BOOL *capturable) {
    if (app.terminated)
        return NO;
    NSString *root = app.bundleURL.URLByResolvingSymlinksInPath.path;
    if (!root.length || ![exe hasPrefix:[root stringByAppendingString:@"/Contents/"]])
        return NO;
    if (pid == app.processIdentifier) {
        *capturable = [exe isEqual:app.executableURL.URLByResolvingSymlinksInPath.path];
        return *capturable;
    }
    // XPC services and bare helper binaries can also read the mix. Watch
    // them without expanding capture beyond the existing nested app rule.
    *capturable = [[exe substringFromIndex:root.length] containsString:@".app/Contents/MacOS/"];
    return YES;
}

static AudioObjectPropertyAddress address(AudioObjectPropertySelector selector) {
    return (AudioObjectPropertyAddress){selector, kAudioObjectPropertyScopeGlobal,
                                        kAudioObjectPropertyElementMain};
}

// Listener context is an integer, never a pointer into a tap. A delayed
// notification after removal cannot dereference freed memory.
extern void ar_input_changed(uintptr_t token);
static NSMutableSet<NSArray<NSNumber *> *> *watched;

// On a process-list change HAL does not identify the new process. Resolve
// it off the notification thread against the last verified bundle roots.
// The serial queue owns immutable snapshots, never the writer's listener set.
static NSSet<NSNumber *> *knownObjects;
static NSDictionary<NSString *, NSNumber *> *ownerRoots;
static dispatch_queue_t discoveryQueue(void) {
    static dispatch_queue_t queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
      queue = dispatch_queue_create("dev.amas.appcapture.discovery",
                                    dispatch_queue_attr_make_with_qos_class(
                                        DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INITIATED, 0));
    });
    return queue;
}
static void checkNewProcesses(void);

static OSStatus changed(AudioObjectID object, UInt32 count,
                        const AudioObjectPropertyAddress addresses[], void *context) {
    (void)object;
    (void)count;
    (void)addresses;
    ar_input_changed((uintptr_t)context);
    if (!context)
        dispatch_async(discoveryQueue(), ^{
          @autoreleasepool {
              checkNewProcesses();
          }
        });
    return noErr;
}

static AudioObjectPropertyAddress inputs(void) {
    AudioObjectPropertyAddress key = address(kAudioProcessPropertyDevices);
    key.mScope = kAudioObjectPropertyScopeInput;
    return key;
}

static void unwatch(NSArray<NSNumber *> *pair) {
    AudioObjectID object = pair[0].unsignedIntValue;
    void *token = (void *)pair[1].unsignedIntegerValue;
    AudioObjectPropertyAddress running = address(kAudioProcessPropertyIsRunningInput);
    AudioObjectPropertyAddress devices = inputs();
    AudioObjectRemovePropertyListener(object, &running, changed, token);
    AudioObjectRemovePropertyListener(object, &devices, changed, token);
}

void ar_stop_watch(void) {
    @autoreleasepool {
        if (watched) {
            AudioObjectPropertyAddress list = address(kAudioHardwarePropertyProcessObjectList);
            AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &list, changed, NULL);
            AudioObjectPropertyAddress devices = address(kAudioHardwarePropertyDevices);
            AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &devices, changed,
                                              (void *)1);
            for (NSArray *pair in watched)
                unwatch(pair);
            watched = nil;
            dispatch_async(discoveryQueue(), ^{
              knownObjects = nil;
              ownerRoots = nil;
            });
        }
    }
}

static BOOL watch(AudioObjectID object, NSNumber *owner, NSMutableSet *current) {
    if (!owner.unsignedIntegerValue)
        return NO;
    NSArray *pair = @[ @(object), owner ];
    [current addObject:pair];
    if ([watched containsObject:pair])
        return YES;
    void *token = (void *)owner.unsignedIntegerValue;
    AudioObjectPropertyAddress running = address(kAudioProcessPropertyIsRunningInput);
    AudioObjectPropertyAddress devices = inputs();
    if (AudioObjectAddPropertyListener(object, &running, changed, token))
        return NO;
    if (AudioObjectAddPropertyListener(object, &devices, changed, token)) {
        AudioObjectRemovePropertyListener(object, &running, changed, token);
        return NO;
    }
    [watched addObject:pair];
    return YES;
}

static NSArray<NSNumber *> *objectList(AudioObjectID object, AudioObjectPropertyAddress key) {
    UInt32 size = 0;
    if (AudioObjectGetPropertyDataSize(object, &key, 0, NULL, &size))
        return nil;
    if (!size)
        return @[];
    NSMutableData *storage = [NSMutableData dataWithLength:size];
    AudioObjectID *objects = storage.mutableBytes;
    if (AudioObjectGetPropertyData(object, &key, 0, NULL, &size, objects) ||
        size > storage.length || size % sizeof(AudioObjectID))
        return nil;
    NSMutableArray *result = [NSMutableArray array];
    for (NSUInteger i = 0; i < size / sizeof(AudioObjectID); i++)
        [result addObject:@(objects[i])];
    return result;
}

static BOOL readWord(AudioObjectID object, AudioObjectPropertySelector selector, void *word) {
    UInt32 size = sizeof(UInt32);
    AudioObjectPropertyAddress key = address(selector);
    return !AudioObjectGetPropertyData(object, &key, 0, NULL, &size, word) &&
           size == sizeof(UInt32);
}

static void checkNewProcesses(void) {
    if (!ownerRoots.count)
        return;
    NSArray *objects =
        objectList(kAudioObjectSystemObject, address(kAudioHardwarePropertyProcessObjectList));
    if (!objects) {
        ar_input_changed(1);
        return;
    }
    for (NSNumber *number in objects) {
        if ([knownObjects containsObject:number])
            continue;
        pid_t pid = 0;
        if (!readWord(number.unsignedIntValue, kAudioProcessPropertyPID, &pid)) {
            ar_input_changed(1);
            return;
        }
        if (pid <= 0 || pid == getpid() || pid == atomic_load(&hostPID))
            continue;
        NSString *exe = processPath(pid);
        if (!exe.length) {
            ar_input_changed(1);
            return;
        }
        // A new helper might start reading between now and registration.
        // Close only sibling outputs until the writer verifies input scope.
        for (NSString *root in ownerRoots) {
            if ([exe hasPrefix:root])
                ar_input_changed(ownerRoots[root].unsignedIntegerValue);
        }
    }
}

// An unresolved *actual* input is unsafe even if the routing inventory
// lists no corresponding device (HAL may just have reassigned its ID).
static NSSet *readingOrigins(AudioObjectID process, NSDictionary *origins,
                             NSMutableDictionary *cache) {
    NSArray *devices = objectList(process, inputs());
    if (!devices)
        return nil;
    NSMutableSet *sources = [NSMutableSet set];
    for (NSNumber *device in devices) {
        NSString *uid = cache[device];
        if (!uid) {
            AudioObjectPropertyAddress prop = address(kAudioDevicePropertyDeviceUID);
            CFStringRef value = NULL;
            UInt32 size = sizeof(value);
            if (AudioObjectGetPropertyData(device.unsignedIntValue, &prop, 0, NULL, &size,
                                           &value) ||
                !value)
                return nil;
            uid = CFBridgingRelease(value);
            if (!uid.length)
                return nil;
            cache[device] = uid;
        }
        if (origins[uid])
            [sources unionSet:origins[uid]];
    }
    return sources;
}
// NULL selection requests an independent, read-only inventory snapshot.
static NSArray *processes(NSDictionary *ids, NSDictionary *origins) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            AudioObjectPropertyAddress list = address(kAudioHardwarePropertyProcessObjectList);
            if (ids) {
                if (!ids.count)
                    return nil;
                if (!watched) {
                    if (AudioObjectAddPropertyListener(kAudioObjectSystemObject, &list, changed,
                                                       NULL))
                        return NULL;
                    // Public device IDs can change independently of process membership.
                    AudioObjectPropertyAddress devices = address(kAudioHardwarePropertyDevices);
                    if (AudioObjectAddPropertyListener(kAudioObjectSystemObject, &devices, changed,
                                                       (void *)1)) {
                        AudioObjectRemovePropertyListener(kAudioObjectSystemObject, &list, changed,
                                                          NULL);
                        return nil;
                    }
                    watched = [NSMutableSet set];
                }
            }
            NSMutableArray *apps = [NSMutableArray array];
            for (NSRunningApplication *app in runningApps()) {
                if (selectable(app) && (!ids || ids[app.bundleIdentifier]))
                    [apps addObject:app];
            }
            NSArray *objects = objectList(kAudioObjectSystemObject, list);
            if (!objects)
                return NULL;
            NSMutableArray *rows = [NSMutableArray array];
            NSMutableSet *current = [NSMutableSet set];
            NSMutableDictionary *cache = [NSMutableDictionary dictionary];
            for (NSNumber *number in objects) {
                AudioObjectID object = number.unsignedIntValue;
                pid_t pid = 0;
                if (!readWord(object, kAudioProcessPropertyPID, &pid))
                    return NULL;
                if (pid <= 0 || pid == getpid() || pid == atomic_load(&hostPID))
                    continue;
                NSString *exe = processPath(pid);
                if (!exe.length) {
                    if (ids && !watch(object, @1, current))
                        return NULL;
                    // An unidentified reader could be a sibling of a selected output.
                    UInt32 running = 0;
                    if (!readWord(object, kAudioProcessPropertyIsRunningInput, &running))
                        return NULL;
                    if (running) {
                        NSSet *sources = readingOrigins(object, origins, cache);
                        if (!sources || sources.count)
                            return NULL;
                    }
                    continue;
                }
                for (NSRunningApplication *app in apps) {
                    BOOL capturable = NO;
                    if (!ownsProcess(app, pid, exe, &capturable))
                        continue;
                    if (ids && !watch(object, ids[app.bundleIdentifier], current))
                        return NULL;
                    UInt32 running = 0;
                    if (!readWord(object, kAudioProcessPropertyIsRunningInput, &running))
                        return NULL;
                    NSSet *sources = running ? readingOrigins(object, origins, cache) : [NSSet set];
                    if (!sources)
                        return NULL;
                    if (sources.count || capturable)
                        [rows addObject:@[ app.bundleIdentifier, number, @(capturable), sources ]];
                }
            }
            if (ids) {
                NSMutableDictionary *roots = [NSMutableDictionary dictionary];
                for (NSRunningApplication *app in apps) {
                    NSString *root = app.bundleURL.URLByResolvingSymlinksInPath.path;
                    if (root.length)
                        roots[[root stringByAppendingString:@"/Contents/"]] =
                            ids[app.bundleIdentifier];
                }
                NSSet *snapshot = [NSSet setWithArray:objects];
                dispatch_async(discoveryQueue(), ^{
                  ownerRoots = roots;
                  knownObjects = snapshot;
                });
                for (NSArray *old in watched.copy) {
                    if (![current containsObject:old]) {
                        unwatch(old);
                        [watched removeObject:old];
                    }
                }
            }
            return rows;
        }
        return NULL;
    }
}

OSStatus ar_create_input(const AudioObjectID *objects, size_t count, const char *uid,
                         AudioObjectID *tap, AudioObjectID *device) {
    @autoreleasepool {
        if (@available(macOS 14.2, *)) {
            if (!count)
                return paramErr;
            NSMutableArray *ids = [NSMutableArray arrayWithCapacity:count];
            for (size_t i = 0; i < count; i++) {
                if (!objects[i])
                    return paramErr;
                [ids addObject:@(objects[i])];
            }
            CATapDescription *desc = [[CATapDescription alloc] initStereoMixdownOfProcesses:ids];
            desc.name = @"AppCapture";
            desc.privateTap = YES;
            desc.exclusive = NO;
            desc.muteBehavior = CATapUnmuted;
            if (@available(macOS 26.0, *))
                desc.processRestoreEnabled = NO;
            if (!desc.UUID || desc.exclusive ||
                ![[NSSet setWithArray:desc.processes] isEqualToSet:[NSSet setWithArray:ids]])
                return paramErr;
            OSStatus status = AudioHardwareCreateProcessTap(desc, tap);
            if (status)
                return status;
            NSDictionary *config = @{
                @kAudioAggregateDeviceNameKey : @"AppCapture",
                @kAudioAggregateDeviceUIDKey : [NSString stringWithUTF8String:uid],
                @kAudioAggregateDeviceIsPrivateKey : @YES,
                @kAudioAggregateDeviceTapListKey : @[ @{
                    @kAudioSubTapUIDKey : desc.UUID.UUIDString,
                    @kAudioSubTapDriftCompensationKey : @YES
                } ]
            };
            status = AudioHardwareCreateAggregateDevice((__bridge CFDictionaryRef)config, device);
            if (status)
                return status;
            AudioObjectPropertyAddress rateKey = address(kAudioDevicePropertyNominalSampleRate);
            Float64 rate = 48000;
            return AudioObjectSetPropertyData(*device, &rateKey, 0, NULL, sizeof(rate), &rate);
        }
        return kAudioHardwareUnsupportedOperationError;
    }
}

void ar_destroy_input(AudioObjectID tap, AudioObjectID device) {
    @autoreleasepool {
        if (device)
            AudioHardwareDestroyAggregateDevice(device);
        if (@available(macOS 14.2, *)) {
            if (tap)
                AudioHardwareDestroyProcessTap(tap);
        }
    }
}
