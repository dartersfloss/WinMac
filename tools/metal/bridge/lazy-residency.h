// WINMAC_RES_REMOVE_LAZY=1 (off by default): defer residency-set removals into
// a bounded queue so release bursts do not force standalone residency commits.
// Piggybacks up to WINMAC_RES_REMOVE_SLICE (256) removals onto addition
// commits, drains one slice per present faster than WINMAC_RES_REMOVE_LONG_MS
// (50 ms), and flushes all queued removals at WINMAC_HELD_LIMIT_MIB (1024 MiB).
static int res_remove_lazy_on(void)
{
    static int on;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_RES_REMOVE_LAZY");
        on = (e && e[0] && strcmp(e, "0") != 0 && strcmp(e, "off") != 0 && strcmp(e, "false") != 0) ? 1 : 0;
        if (on) fprintf(stderr, "winmac_metal: WINMAC_RES_REMOVE_LAZY=1: lazy residency removal queue active\n");
    });
    return on;
}
static NSUInteger res_remove_slice(void)
{
    static NSUInteger v;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_RES_REMOVE_SLICE");
        unsigned long n = (e && e[0]) ? strtoul(e, NULL, 10) : 256;
        v = (n >= 16 && n <= 16384) ? (NSUInteger)n : 256;
    });
    return v;
}
static u64 res_remove_long_ns(void)
{
    static u64 v;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_RES_REMOVE_LONG_MS");
        unsigned long ms = (e && e[0]) ? strtoul(e, NULL, 10) : 50;
        if (ms < 5) ms = 5;
        if (ms > 5000) ms = 5000;
        v = (u64)ms * 1000000ull;
    });
    return v;
}
static u64 res_held_limit_bytes(void)
{
    static u64 v;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        const char *e = getenv("WINMAC_HELD_LIMIT_MIB");
        unsigned long mib = (e && e[0]) ? strtoul(e, NULL, 10) : 1024;
        if (mib < 64) mib = 64;
        if (mib > 32768) mib = 32768;
        v = (u64)mib << 20;
    });
    return v;
}
static os_unfair_lock lazy_res_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableOrderedSet<id<MTLAllocation>> *lazy_res_removes;
static u64 lazy_res_held_bytes;
static u64 lazy_res_last_present_ns;
static void lazy_res_cancel(id<MTLAllocation> allocation)
{
    if (!allocation || !res_remove_lazy_on()) return;
    os_unfair_lock_lock(&lazy_res_lock);
    if (lazy_res_removes && [lazy_res_removes containsObject:allocation]) {
        [lazy_res_removes removeObject:allocation];
        u64 sz = allocation.allocatedSize;
        lazy_res_held_bytes = (sz >= lazy_res_held_bytes) ? 0 : (lazy_res_held_bytes - sz);
    }
    os_unfair_lock_unlock(&lazy_res_lock);
}
static NSArray<id<MTLAllocation>> *lazy_res_pop(NSUInteger limit)
{
    os_unfair_lock_lock(&lazy_res_lock);
    if (!lazy_res_removes || lazy_res_removes.count == 0) {
        os_unfair_lock_unlock(&lazy_res_lock);
        return nil;
    }
    NSUInteger n = (limit == 0 || limit >= lazy_res_removes.count) ? lazy_res_removes.count : limit;
    NSRange r = NSMakeRange(0, n);
    // Autoreleased so popped allocations stay alive until `@autoreleasepool`
    // drains outside `residency_lock`.
    NSArray<id<MTLAllocation>> *out = [[lazy_res_removes array] subarrayWithRange:r];
    [lazy_res_removes removeObjectsInRange:r];
    u64 freed = 0;
    for (id<MTLAllocation> a in out) freed += a.allocatedSize;
    lazy_res_held_bytes = (freed >= lazy_res_held_bytes) ? 0 : (lazy_res_held_bytes - freed);
    os_unfair_lock_unlock(&lazy_res_lock);
    return out;
}
static void res_note_present(void)
{
    if (!res_remove_lazy_on()) return;
    u64 now = now_ns();
    u64 prev = lazy_res_last_present_ns;
    lazy_res_last_present_ns = now;
    if (prev != 0 && now - prev >= res_remove_long_ns()) return;
    NSArray<id<MTLAllocation>> *slice = lazy_res_pop(res_remove_slice());
    if (!slice || slice.count == 0) return;
    os_unfair_lock_lock(&residency_lock);
    for (id<MTLAllocation> a in slice) [residency removeAllocation:a];
    residency_dirty = 1;
    if (commit_lines_on()) drained_removes += slice.count;
    os_unfair_lock_unlock(&residency_lock);
    // `slice` releases its allocations off-lock here when autoreleased.
}

// Called with residency_lock held: applies the pending changes to the set.
static void drain_pending_residency(void)
{
    NSMutableSet *adds = nil;
    NSMutableArray *removes = nil;
    if (res_queue_on()) {
        os_unfair_lock_lock(&pend_lock);
        adds = pend_add; removes = pend_remove;
        pend_add = nil; pend_remove = nil;
        os_unfair_lock_unlock(&pend_lock);
        residency_batch_remove(residency, removes);
        if (adds.count || removes.count) residency_dirty = 1;
    }
    if (res_remove_lazy_on()) {
        os_unfair_lock_lock(&lazy_res_lock);
        u64 held = lazy_res_held_bytes;
        NSUInteger count = lazy_res_removes ? lazy_res_removes.count : 0;
        os_unfair_lock_unlock(&lazy_res_lock);
        if (count > 0) {
            NSUInteger take = 0;
            if (held >= res_held_limit_bytes()) {
                take = count;
            } else if (residency_dirty) {
                take = res_remove_slice();
            }
            if (take > 0) {
                NSArray<id<MTLAllocation>> *popped = lazy_res_pop(take);
                residency_batch_remove(residency, popped);
                if (popped.count) {
                    residency_dirty = 1;
                    if (commit_lines_on()) drained_removes += popped.count;
                }
            }
        }
    }
    if (adds.count) {
        residency_batch_add(residency, adds);
        if (commit_lines_on()) {
            drained_adds += adds.count;
            for (id<MTLAllocation> a in adds) drained_bytes += a.allocatedSize;
        }
    }
    if (removes.count && commit_lines_on()) drained_removes += removes.count;
}
// Takes `allocation` out of the residency set (or out of the pending adds).
static void unresident(id<MTLAllocation> allocation)
{
    if (res_remove_lazy_on()) {
        if (res_queue_on()) {
            os_unfair_lock_lock(&pend_lock);
            if ([pend_add containsObject:allocation]) {
                [pend_add removeObject:allocation];
                os_unfair_lock_unlock(&pend_lock);
                return;
            }
            os_unfair_lock_unlock(&pend_lock);
        }
        os_unfair_lock_lock(&lazy_res_lock);
        if (!lazy_res_removes) lazy_res_removes = [NSMutableOrderedSet new];
        if (![lazy_res_removes containsObject:allocation]) {
            [lazy_res_removes addObject:allocation];
            lazy_res_held_bytes += allocation.allocatedSize;
        }
        os_unfair_lock_unlock(&lazy_res_lock);
        return;
    }
    if (res_queue_on()) {
        os_unfair_lock_lock(&pend_lock);
        if ([pend_add containsObject:allocation]) {
            [pend_add removeObject:allocation];
        } else {
            if (!pend_remove) pend_remove = [NSMutableArray new];
            [pend_remove addObject:allocation];
        }
        os_unfair_lock_unlock(&pend_lock);
        return;
    }
    os_unfair_lock_lock(&residency_lock);
    [residency removeAllocation:allocation];
    residency_dirty = 1;
    os_unfair_lock_unlock(&residency_lock);
}
