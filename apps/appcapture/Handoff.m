#import "Service.m"

// Only the standalone app hands off. A retained selection is configuration,
// while a real consumer, probe, active route or uncertain reader prevents it.
static bool sealForHost(void) {
    if (hosted || closing || inactive || sleeping || malformed || unverified.count ||
        !hostPID || !generation || detachedDemand || nowNS() >= protectionDeadline ||
        permissionInFlight || permissionIssue)
        return false;
    for (Group *g in groups.allValues)
        if (g->armed || g->pending || g->ring || g->consumer || g->saveIssue ||
            (g->selection.count && [routeDemand containsObject:g->uid]))
            return false;
    NSSet *readers = scanReaders(true);
    if (!readers || readers.count)
        return false;
    closing = true;
    return true;
}

// Serialized on the standalone actions queue. Releasing the listener forces
// the signed host worker to claim a fresh owner epoch and publish protection.
// The host has acknowledged readiness only after its first successful protect.
static bool pollHandoff(ADSHandle **handle, bool fallback) {
    serviceClose(*handle);
    *handle = NULL;
    ADSConfig config = {sizeof config, ADS_STANDALONE,
                        fallback ? ADS_CLAIM_IF_IDLE : ADS_ATTACH_ONLY};
    ADSState state = {sizeof state};
    [NSUUID.UUID getUUIDBytes:config.host_instance];
    return !serviceOpen(&config, handle, &state) && (*handle)->proxy && (*handle)->ready;
}
