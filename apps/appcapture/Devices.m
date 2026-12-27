// Public configuration is portable. Device permissions and session state are not.
static NSString *uidFor(NSUUID *uuid) {
    if (!uuid)
        return nil;
    return [@"dev.amas.appcapture." stringByAppendingString:
        [uuid.UUIDString.lowercaseString stringByReplacingOccurrencesOfString:@"-" withString:@""]];
}
// Finder and login items may not inherit the shell environment. Pin the
// first owner's canonical location in the provider's own preference domain.
static NSURL *configURL(NSUserDefaults *domain, bool pin) {
    NSString *base = NSProcessInfo.processInfo.environment[@"XDG_CONFIG_HOME"];
#ifdef AC_TEST_PERMISSION
    return [NSURL fileURLWithPath:[base stringByAppendingPathComponent:@"fixture.json"]];
#endif
    NSString *fallback = [NSHomeDirectory() stringByAppendingPathComponent:@".config"];
    NSString *pinned = [domain stringForKey:@"ACInventoryPath"];
    NSURL *candidate = [NSURL fileURLWithPath:[(base.isAbsolutePath ? base : fallback)
        stringByAppendingPathComponent:@"appcapture/groups.json"]].URLByResolvingSymlinksInPath;
    if (pinned.length) {
        if (!pinned.isAbsolutePath || (![pinned isEqual:candidate.path] &&
            [NSFileManager.defaultManager fileExistsAtPath:candidate.path]))
            return nil;
        return [NSURL fileURLWithPath:pinned];
    }
    NSString *other = [fallback stringByAppendingPathComponent:@"appcapture/groups.json"];
    if (![other.stringByResolvingSymlinksInPath isEqual:candidate.path] &&
        [NSFileManager.defaultManager fileExistsAtPath:other])
        return nil;
    if (pin)
        [domain setObject:candidate.path forKey:@"ACInventoryPath"];
    return candidate;
}
static NSURL *inventoryPath;
static NSData *inventorySnapshot;
static bool malformed;
static NSMutableSet *unverified;
static bool saveDevices(void) {
    if (!inventoryPath || malformed) {
        message = @"groups.json の内容を確認してください";
        return false;
    }
    NSError *error = nil;
    NSData *current = [NSData dataWithContentsOfURL:inventoryPath options:0 error:&error];
    if ((current && ![current isEqual:inventorySnapshot]) ||
        (!current && (inventorySnapshot || error.code != NSFileReadNoSuchFileError))) {
        message = @"groups.json が変更されました。AppCapture を開き直してください";
        return false;
    }
    NSMutableArray *rows = [NSMutableArray array];
    for (NSString *uid in [registry.allKeys sortedArrayUsingSelector:@selector(compare:)]) {
        NSDictionary *item = registry[uid];
        [rows addObject:@{@"uid":uid, @"name":item[@"name"], @"bundle_ids":item[@"apps"] ?: @[]}];
    }
    NSData *data = [NSJSONSerialization dataWithJSONObject:@{@"groups":rows}
        options:NSJSONWritingPrettyPrinted | NSJSONWritingSortedKeys error:NULL];
    if (!data || data.length > 1048576 ||
        ![NSFileManager.defaultManager createDirectoryAtURL:inventoryPath.URLByDeletingLastPathComponent
                               withIntermediateDirectories:YES attributes:nil error:NULL] ||
        ![data writeToURL:inventoryPath options:NSDataWritingAtomic error:NULL]) {
        message = @"groups.json を保存できません";
        return false;
    }
    inventorySnapshot = data;
    return true;
}
static bool persistGroup(Group *g) {
    NSDictionary *old = registry[g->uid];
    if (!old)
        return false;
    registry[g->uid] = @{@"uuid":old[@"uuid"], @"name":g->name, @"apps":g->selection};
    if (saveDevices())
        return true;
    registry[g->uid] = old;
    return false;
}
static Group *restore(NSString *uid) {
    NSDictionary *record = registry[uid];
    Group *g = [Group new];
    g->uid = uid;
    g->name = record[@"name"];
    g->selection = record[@"apps"] ?: @[];
    g->excluded = record[@"excluded"];
    return g;
}
static NSString *nameFormatError(NSString *name) {
    if (!name.length || [name lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 127 ||
        [name rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].location != NSNotFound)
        return @"名前は空白・制御文字を避け、UTF-8 で 127 バイト以内にしてください";
    return nil;
}
static NSString *nameError(NSString *name, NSString *uid) {
    NSString *issue = nameFormatError(name);
    if (issue)
        return issue;
    for (NSString *other in registry)
        if (![other isEqual:uid] &&
            [registry[other][@"name"] caseInsensitiveCompare:name] == NSOrderedSame)
            return @"同じ名前のデバイスがあります";
    return nil;
}
static NSData *packet(NSUUID *uuid, NSString *name, NSData *key) {
    if (key.length != 32 || !uuid)
        return nil;
    NSMutableData *data = [NSMutableData dataWithLength:sizeof(ACInputUpdate) +
                                                        (name ? sizeof(ACInputRecord) : 0)];
    ACInputUpdate *req = data.mutableBytes;
    uuid_t bytes;
    [uuid getUUIDBytes:bytes];
    memcpy(req->owner, bytes, 8);
    memcpy(req->secret, key.bytes, 32);
    if (name) {
        ACInputRecord *record = req->records;
        memcpy(record->uuid, bytes, 16);
        memcpy(record->owner, bytes, 8);
        record->rate = 48000;
        record->channels = 2;
        if (![name getCString:record->name maxLength:128 encoding:NSUTF8StringEncoding])
            return nil;
    }
    return data;
}
static NSString *updateDevice(NSUUID *uuid, NSString *name) {
    NSString *uid = uidFor(uuid);
    if (!uid)
        return @"デバイス識別子を確認できません";
    NSString *issue = name ? nameError(name, uid) : nil;
    if (issue)
        return issue;
    AudioObjectID existing = translate(uid, kAudioHardwarePropertyTranslateUIDToDevice);
    if (existing && !name) {
        UInt32 running = 0, current = 0;
        if (!readWord(existing, kAudioDevicePropertyDeviceIsRunning, &running) || running)
            return @"この入力を使用中のアプリで、別の入力に切り替えてください";
        if (!readWord(kAudioObjectSystemObject, kAudioHardwarePropertyDefaultInputDevice, &current)
            || current == existing)
            return @"Mac の既定の入力を別のデバイスに変更してください";
    }
    if (name) {
        NSArray *all = objectList(kAudioObjectSystemObject, address(kAudioHardwarePropertyDevices));
        for (NSNumber *object in all) {
            if (object.unsignedIntValue == existing)
                continue;
            CFStringRef label = NULL;
            UInt32 n = sizeof(label);
            AudioObjectPropertyAddress prop = address(kAudioObjectPropertyName);
            if (!AudioObjectGetPropertyData(object.unsignedIntValue, &prop, 0, NULL, &n, &label) &&
                label) {
                NSString *other = CFBridgingRelease(label);
                if ([other caseInsensitiveCompare:name] == NSOrderedSame)
                    return @"同じ名前のデバイスがあります";
            }
        }
    }
    AudioObjectID plugin = capturePlugin();
    if (!plugin)
        return @"AppCapture.driver のインストール状況と旧ドライバとの重複を確認してください";
    if (existing && !ownedInput(plugin, existing))
        return @"同じ UID の別の機器があります。入力を登録できません";
    AudioObjectPropertyAddress table = address(ACInputTable);
    NSData *key = inputKey(uid, name && !existing);
    if (!key)
        return @"この入力の管理キーを読み込めません";
    // An authenticated identical update is a no-op, even during playback.
    NSData *payload = packet(uuid, name, key);
    if (!payload || AudioObjectSetPropertyData(plugin, &table, 0, NULL, sizeof(payload), &payload))
        return @"変更できません。管理キー、使用中のデバイス、名前の重複、台数上限を確認してください";
    return nil;
}
static NSString *createDevice(NSString *name) {
    NSUUID *uuid = NSUUID.UUID;
    NSString *uid = uidFor(uuid);
    NSString *err = updateDevice(uuid, name);
    if (err) {
        message = err;
        return nil;
    }
    registry[uid] = @{@"uuid" : uuid.UUIDString, @"name" : name, @"apps" : @[]};
    if (!saveDevices()) {
        [registry removeObjectForKey:uid];
        updateDevice(uuid, nil);
        return nil;
    }
    return uid;
}
static NSArray *orderedIDs(NSDictionary *all) {
    return [all.allKeys sortedArrayUsingComparator:^NSComparisonResult(NSString *a, NSString *b) {
        NSString *first = registry[a][@"name"] ?: a;
        return [first localizedStandardCompare:registry[b][@"name"] ?: b];
    }];
}
// No owner state is read or modified here. Discovery and management validate
// exactly the same bytes, even if inspection runs alongside a live session.
static NSMutableDictionary *inventoryAt(NSURL *url, NSData **snapshot) {
    if (!url)
        return nil;
    int fd = open(url.fileSystemRepresentation, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW);
    if (fd < 0)
        return errno == ENOENT ? [NSMutableDictionary dictionary] : nil;
    struct stat st;
    if (fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size < 1 || st.st_size > ADS_MAX_JSON) {
        close(fd);
        return nil;
    }
    NSMutableData *data = [NSMutableData dataWithLength:st.st_size + 1];
    size_t offset = 0;
    while (offset < data.length) {
        ssize_t n = read(fd, (uint8_t *)data.mutableBytes + offset, data.length - offset);
        if (n < 0 && errno == EINTR)
            continue;
        if (n <= 0)
            break;
        offset += n;
    }
    close(fd);
    if (offset != (size_t)st.st_size)
        return nil;
    data.length = offset;
    if (snapshot)
        *snapshot = data;
    NSDictionary *file = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    if (![file isKindOfClass:NSDictionary.class] || file.count != 1 ||
        ![file[@"groups"] isKindOfClass:NSArray.class] || [file[@"groups"] count] > MaxGroups)
        return nil;
    NSMutableDictionary *entries = [NSMutableDictionary dictionary];
    NSMutableSet *names = [NSMutableSet set], *owners = [NSMutableSet set];
    for (NSDictionary *row in file[@"groups"]) {
        if (![row isKindOfClass:NSDictionary.class] || row.count != 3)
            return nil;
        NSString *uid = row[@"uid"], *name = row[@"name"];
        NSArray *selection = row[@"bundle_ids"];
        NSUUID *uuid = inputUUID(uid);
        if (!uuid || ![uidFor(uuid) isEqual:uid] || entries[uid] ||
            ![name isKindOfClass:NSString.class] || nameFormatError(name) ||
            [names containsObject:name.lowercaseString] ||
            ![selection isKindOfClass:NSArray.class] || selection.count > 1024 ||
            [NSSet setWithArray:selection].count != selection.count)
            return nil;
        for (NSString *app in selection)
            if (![app isKindOfClass:NSString.class] || !app.length ||
                [app lengthOfBytesUsingEncoding:NSUTF8StringEncoding] > 255 ||
                [app rangeOfCharacterFromSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length ||
                [app rangeOfCharacterFromSet:NSCharacterSet.controlCharacterSet].length)
                return nil;
        NSString *owner = [uid substringToIndex:uid.length - 16];
        if ([owners containsObject:owner])
            return nil;
        [owners addObject:owner];
        [names addObject:name.lowercaseString];
        entries[uid] = @{@"uuid":uuid.UUIDString, @"name":name, @"apps":selection};
    }
    return entries;
}
static bool readInventory(void) {
    NSData *bytes = nil;
    NSMutableDictionary *entries = inventoryAt(inventoryPath, &bytes);
    inventorySnapshot = bytes;
    malformed = !entries;
    registry = entries ?: [NSMutableDictionary dictionary];
    return !malformed;
}
static void loadDevices(NSUserDefaults *domain) {
    inventoryPath = configURL(domain, true);
    unverified = [NSMutableSet set];
    if (!inventoryPath) {
        malformed = true;
        registry = [NSMutableDictionary dictionary];
        message = @"groups.json の保存先が競合しています。設定ファイルの場所を確認してください";
        return;
    }
    if (!readInventory()) {
        message = @"groups.json を読み込めません。設定を確認してください";
        return;
    }
    for (NSString *uid in registry) {
        NSString *name = registry[uid][@"name"];
        NSString *issue = updateDevice(inputUUID(uid), name);
        if (issue) {
            if (translate(uid, kAudioHardwarePropertyTranslateUIDToDevice))
                [unverified addObject:uid];
            message = [NSString stringWithFormat:@"%@　%@", name, issue];
        }
    }
}
static NSString *openGroups(void) {
    for (NSString *uid in registry)
        if (!groups[uid] && ![unverified containsObject:uid])
            groups[uid] = restore(uid);
    return orderedIDs(groups).firstObject ?: @"";
}
