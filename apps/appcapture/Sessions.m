// Group ownership applies only to a start, never to the saved device.
static NSDictionary<NSString *, NSSet<NSString *> *> *downstream;
static uint64_t revision;
static void changedGroups(void) {
    if (!++revision)
        ++revision;
}
static void disarm(Group *g) {
    ++g->ticket;
    g->pending = g->armed = false;
    stopSession(g);
    g->destination = 0;
    lastScan = 0;
}
// Keep revocations independent of edits to the portable inventory. Restoring
// an old groups.json cannot grant permission to a previously removed reader.
static NSUserDefaults *refusals;
static void rememberExclusions(Group *g) {
    if (g->excluded.count)
        [refusals setObject:g->excluded forKey:g->uid];
    else
        [refusals removeObjectForKey:g->uid];
}
// Failed user edits and automatic loop exclusions have different meanings.
// A restored or concurrently edited ledger must not undo a user removal.
static NSString *removalKey(Group *g) {
    return [@"RemovedSources." stringByAppendingString:g->uid];
}
static void recordSelection(Group *g) {
    NSDictionary *old = registry[g->uid];
    if (old)
        registry[g->uid] = @{@"uuid":old[@"uuid"], @"name":g->name, @"apps":g->selection};
}
static void restoreExclusions(Group *g) {
    g->excluded = [refusals stringArrayForKey:g->uid];
    NSArray *removed = [refusals stringArrayForKey:removalKey(g)];
    if (!g->excluded.count && !removed.count)
        return;
    NSMutableArray *allowed = g->selection.mutableCopy;
    [allowed removeObjectsInArray:g->excluded ?: @[]];
    [allowed removeObjectsInArray:removed ?: @[]];
    if (allowed.count != g->selection.count) {
        g->selection = allowed;
        if (!persistGroup(g)) {
            recordSelection(g);
            g->saveIssue = message;
        }
    }
}
static void reject(Group *g, NSArray *ids) {
    if (g->ring)
        retire(g->ring);
    stopSession(g);
    NSMutableArray *remaining = g->selection.mutableCopy;
    [remaining removeObjectsInArray:ids];
    g->selection = remaining;
    g->excluded = [(g->excluded ?: @[]) arrayByAddingObjectsFromArray:ids];
    rememberExclusions(g);
    changedGroups();
    lastScan = 0;
    if (!remaining.count || g->pending)
        disarm(g);
    message = @"音声が戻るアプリを除外しました";
    if (!persistGroup(g)) {
        disarm(g);
        g->error = message;
    }
}
static NSArray *activeProcesses(Group *g, NSArray *rows) {
    NSMutableSet *unique = [NSMutableSet set];
    for (NSArray *row in rows)
        if ([g->selection containsObject:row[0]] && [row[2] boolValue])
            [unique addObject:row[1]];
    return [unique.allObjects sortedArrayUsingSelector:@selector(compare:)];
}
// Keep the reverse index in stable UIDs. A stale route may name a device
// that is temporarily absent; Tap resolves actual reads at inspection time.
static NSDictionary *destinations(void) {
    NSMutableDictionary *origins = [NSMutableDictionary dictionary];
    for (NSString *uid in groups) {
        NSSet *targets = [(downstream[uid] ?: [NSSet set]) setByAddingObject:uid];
        for (NSString *target in targets) {
            if (!origins[target])
                origins[target] = [NSMutableSet set];
            [origins[target] addObject:uid];
        }
    }
    return origins;
}
// Row fields: bundle, process object, capturable, groups feeding its inputs.
// For each possible target B compute all groups reachable from B. Only armed
// groups can receive an edge, so stopped groups are never intermediaries.
// A candidate edge A -> B closes a cycle iff A is reachable from B. This
// also covers a stopped B as a start candidate without activating other sinks.
static NSDictionary *forbidden(NSArray *rows) {
    NSArray *uids = groups.allKeys;
    NSUInteger count = uids.count;
    _Static_assert(MaxGroups <= 32, "group adjacency mask");
    if (count > MaxGroups || !rows)
        return nil;
    uint32_t reach[MaxGroups] = {};
    NSMutableDictionary *bits = [NSMutableDictionary dictionary];
    for (NSUInteger i = 0; i < count; i++) {
        reach[i] = UINT32_C(1) << i;
        bits[uids[i]] = @(reach[i]);
    }
    NSMutableDictionary *reads = [NSMutableDictionary dictionary];
    for (NSArray *row in rows) {
        uint32_t mask = [reads[row[0]] unsignedIntValue];
        for (NSString *source in row[3])
            mask |= [bits[source] unsignedIntValue];
        if (mask)
            reads[row[0]] = @(mask);
    }
    for (NSUInteger target = 0; target < count; target++) {
        Group *g = groups[uids[target]];
        if (!g->armed)
            continue;
        uint32_t sources = 0;
        for (NSString *key in g->selection)
            sources |= [reads[key] unsignedIntValue];
        for (NSUInteger i = 0; i < count; i++)
            if (sources & (UINT32_C(1) << i))
                reach[i] |= UINT32_C(1) << target;
    }
    for (NSUInteger k = 0; k < count; k++)
        for (NSUInteger i = 0; i < count; i++)
            if (reach[i] & (UINT32_C(1) << k))
                reach[i] |= reach[k];
    NSMutableDictionary *bad = [NSMutableDictionary dictionary];
    for (NSUInteger i = 0; i < count; i++) {
        NSMutableSet *keys = [NSMutableSet set];
        for (NSString *key in reads)
            if ([reads[key] unsignedIntValue] & reach[i])
                [keys addObject:key];
        bad[uids[i]] = keys;
    }
    return bad;
}
static NSDictionary *watchTokens(void) {
    NSMutableDictionary *tokens = [NSMutableDictionary dictionary];
    for (Group *g in groups.allValues)
        if (g->armed)
            for (NSString *key in g->selection)
                tokens[key] = @([tokens[key] unsignedLongLongValue] | (g->ring ? tokenFor(g) : 1));
    return tokens;
}
static bool rejectReaders(Group *g, NSSet *bad) {
    NSMutableArray *blocked = [NSMutableArray array];
    for (NSString *key in g->selection)
        if ([bad containsObject:key])
            [blocked addObject:key];
    if (!blocked.count)
        return false;
    reject(g, blocked);
    return true;
}
static void filterReaders(NSArray *rows) {
    // Classify every edge before the first revocation mutates the graph.
    NSDictionary *bad = forbidden(rows);
    if (!bad) {
        pauseForReview();
        return;
    }
    for (Group *g in groups.allValues)
        if (g->armed)
            rejectReaders(g, bad[g->uid]);
}
// Observe the union first. A new destination can make an app on another
// stream ineligible. Revocations happen before any new epoch is published.
static bool inspect(bool start) {
    uint64_t stamp = atomic_load(&changes);
    NSDictionary *tokens = watchTokens();
    if (!tokens.count) {
        ar_stop_watch();
        return true;
    }
    NSArray *rows = processes(tokens, destinations());
    if (!rows) {
        pauseForReview();
        return false;
    }
    checked = stamp;
    lastScan = nowNS();
    filterReaders(rows);
    if (!start)
        return true;
    for (Group *g in groups.allValues) {
        Ring *r = g->ring;
        if (!r || !live(atomic_load(&r->confirmed)))
            continue;
        NSArray *activeIDs = activeProcesses(g, rows);
        if (!activeIDs.count) {
            // No source process: tear down the feed timer and private tap.
            // Demand monitoring will detect its return without pushing zeros.
            disarm(g);
            g->retryAfter = 0;
            continue;
        }
        if (!switchInput(g, activeIDs)) {
            g->error = @"アプリの音声を取得できません";
            message = g->error;
            disarm(g);
            continue;
        }
        pthread_mutex_lock(&watchLock);
        if (atomic_load(&changes) == stamp && activeIDs.count && !atomic_load(&r->epoch) &&
            active(r) == 0 && live(atomic_load(&r->confirmed)))
            atomic_store(&r->epoch, ++serial);
        pthread_mutex_unlock(&watchLock);
    }
    return true;
}
static void tick(void) {
    bool refresh = checked != atomic_load(&changes) || nowNS() - lastScan > 500000000;
    for (Group *g in groups.allValues) {
        if (!g->armed || g->pending)
            continue;
        AudioObjectID target = translate(g->uid, kAudioHardwarePropertyTranslateUIDToDevice);
        if (!target || (g->destination && target != g->destination)) {
            g->error = @"送出先が変わりました。選び直してください";
            disarm(g);
            continue;
        }
        g->destination = target;
        if (!g->ring && g->selection.count) {
            if (!openOutput(g)) {
                g->error = @"仮想デバイスを開けません";
                disarm(g);
                continue;
            }
            // openOutput already renewed before enabling the feed timer.
            refresh = true;
        } else if (g->ring) {
            renewOutput(g);
        }
        Ring *r = g->ring;
        if (!r)
            continue;
        if (atomic_load(&r->accepted) == CLOSED || atomic_load(&r->confirmed) == CLOSED) {
            if (checked != atomic_load(&changes) && !inspect(false))
                return;
            if (g->ring) {
                if (outputFailed(g))
                    g->error = @"仮想入力への送出に失敗しました";
                disarm(g);
            }
            continue;
        }
        if (!g->objects && live(atomic_load(&r->confirmed)))
            refresh = true;
    }
    if (!watchTokens().count) {
        ar_stop_watch();
        return;
    }
    if (refresh)
        inspect(true);
}
