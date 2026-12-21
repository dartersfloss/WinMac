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
static os_unfair_lock lazy_res_lock[RES_BUCKET_MAX] = { OS_UNFAIR_LOCK_INIT, OS_UNFAIR_LOCK_INIT, OS_UNFAIR_LOCK_INIT };
static NSMutableOrderedSet<id<MTLAllocation>> *lazy_res_removes[RES_BUCKET_MAX];
static u64 lazy_res_held_bytes[RES_BUCKET_MAX];
static _Atomic u64 lazy_res_held_pub[RES_BUCKET_MAX];
static u64 lazy_res_last_present_ns;
static void lazy_res_cancel(id<MTLAllocation> allocation, int bucket)
{
    if (!allocation || !res_remove_lazy_on() || (res_partition_on() && bucket == RES_BUCKET_TRANSIENT)) return;
    os_unfair_lock_lock(&lazy_res_lock[bucket]);
    if (lazy_res_removes[bucket] && [lazy_res_removes[bucket] containsObject:allocation]) {
        [lazy_res_removes[bucket] removeObject:allocation];
        u64 sz = allocation.allocatedSize;
        lazy_res_held_bytes[bucket] = (sz >= lazy_res_held_bytes[bucket]) ? 0 : (lazy_res_held_bytes[bucket] - sz);
        atomic_store_explicit(&lazy_res_held_pub[bucket], lazy_res_held_bytes[bucket], memory_order_release);
    }
    os_unfair_lock_unlock(&lazy_res_lock[bucket]);
}
static NSArray<id<MTLAllocation>> *lazy_res_pop(int bucket, NSUInteger limit)
{
    os_unfair_lock_lock(&lazy_res_lock[bucket]);
    NSMutableOrderedSet<id<MTLAllocation>> *q = lazy_res_removes[bucket];
    if (!q || q.count == 0) {
        os_unfair_lock_unlock(&lazy_res_lock[bucket]);
        return nil;
    }
    NSUInteger n = (limit == 0 || limit >= q.count) ? q.count : limit;
    NSRange r = NSMakeRange(0, n);
    // Autoreleased so popped allocations stay alive until `@autoreleasepool`
    // drains outside the bucket residency lock.
    NSArray<id<MTLAllocation>> *out = [[q array] subarrayWithRange:r];
    [q removeObjectsInRange:r];
    u64 freed = 0;
    for (id<MTLAllocation> a in out) freed += a.allocatedSize;
    lazy_res_held_bytes[bucket] = (freed >= lazy_res_held_bytes[bucket]) ? 0 : (lazy_res_held_bytes[bucket] - freed);
    atomic_store_explicit(&lazy_res_held_pub[bucket], lazy_res_held_bytes[bucket], memory_order_release);
    os_unfair_lock_unlock(&lazy_res_lock[bucket]);
    return out;
}
static void res_note_present(void)
{
    if (!res_remove_lazy_on()) return;
    u64 now = now_ns();
    u64 prev = lazy_res_last_present_ns;
    lazy_res_last_present_ns = now;
    if (prev != 0 && now - prev >= res_remove_long_ns()) return;
    int part = res_partition_on();
    int n = res_bucket_count();
    NSUInteger slice_cap = res_remove_slice();
    for (int i = 0; i < n; i++) {
        if (part && i == RES_BUCKET_TRANSIENT) continue;
        struct res_bucket *b = &res_buckets[i];
        if (!b->set) continue;
        NSArray<id<MTLAllocation>> *slice = lazy_res_pop(i, slice_cap);
        if (!slice || slice.count == 0) continue;
        os_unfair_lock_lock(&b->lock);
        residency_batch_remove(b->set, slice);
        atomic_store_explicit(&b->dirty, 1, memory_order_release);
        if (commit_lines_on()) drained_removes += slice.count;
        os_unfair_lock_unlock(&b->lock);
        // `slice` releases its allocations off-lock here when autoreleased.
    }
}
// Called with `b->lock` held before re-adding pending additions.
static void lazy_res_drain_locked(struct res_bucket *b, int bucket)
{
    if (!res_remove_lazy_on() || (res_partition_on() && bucket == RES_BUCKET_TRANSIENT)) return;
    os_unfair_lock_lock(&lazy_res_lock[bucket]);
    u64 held = lazy_res_held_bytes[bucket];
    NSUInteger count = lazy_res_removes[bucket] ? lazy_res_removes[bucket].count : 0;
    os_unfair_lock_unlock(&lazy_res_lock[bucket]);
    if (count == 0) return;
    NSUInteger take = 0;
    if (held >= res_held_limit_bytes()) {
        take = count;
    } else if (atomic_load_explicit(&b->dirty, memory_order_relaxed)) {
        take = res_remove_slice();
    }
    if (take == 0) return;
    NSArray<id<MTLAllocation>> *popped = lazy_res_pop(bucket, take);
    residency_batch_remove(b->set, popped);
    if (popped.count) {
        atomic_store_explicit(&b->dirty, 1, memory_order_release);
        if (commit_lines_on()) drained_removes += popped.count;
    }
}
static int lazy_res_unresident(id<MTLAllocation> allocation, int bucket)
{
    if (!res_remove_lazy_on() || (res_partition_on() && bucket == RES_BUCKET_TRANSIENT)) return 0;
    struct res_bucket *b = &res_buckets[bucket];
    if (res_queue_on()) {
        os_unfair_lock_lock(&b->pend_lock);
        if ([b->pend_add containsObject:allocation]) {
            [b->pend_add removeObject:allocation];
            os_unfair_lock_unlock(&b->pend_lock);
            return 1;
        }
        os_unfair_lock_unlock(&b->pend_lock);
    }
    os_unfair_lock_lock(&lazy_res_lock[bucket]);
    if (!lazy_res_removes[bucket]) lazy_res_removes[bucket] = [NSMutableOrderedSet new];
    if (![lazy_res_removes[bucket] containsObject:allocation]) {
        [lazy_res_removes[bucket] addObject:allocation];
        lazy_res_held_bytes[bucket] += allocation.allocatedSize;
        atomic_store_explicit(&lazy_res_held_pub[bucket], lazy_res_held_bytes[bucket], memory_order_release);
    }
    os_unfair_lock_unlock(&lazy_res_lock[bucket]);
    return 1;
}
