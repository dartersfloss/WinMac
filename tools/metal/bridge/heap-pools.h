#pragma once
// Private texture heap pools: separate long-lived render/depth targets (64 MiB
// heaps) from streamed CPU-fed textures (32 MiB heaps) so transient loading
// textures never pin render-target heaps and empty heaps reclaim cleanly.
// `tex_heap_lock` and `buf_heap_lock` are declared earlier in metal-bridge.sh (for say_memory).
static os_unfair_lock as_heap_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableArray<id<MTLHeap>> *as_heaps;
// Smaller texture heaps fragment less on <=32 GB Macs (16 MiB default), while
// high-RAM Macs (>= 36 GiB working set) default to 64 MiB heaps to cut heap
// creation and residency-set entries during streaming bursts.
// WINMAC_METAL_TEX_HEAP_MB overrides explicitly (4..64).
static NSUInteger tex_heap_bytes(void)
{
    static NSUInteger v;
    if (!v) {
        const char *e = getenv("WINMAC_METAL_TEX_HEAP_MB");
        u64 ws = device ? (u64)device.recommendedMaxWorkingSetSize : 0;
        int def_mb = ws >= (36ull << 30) ? 64 : 16;
        int mb = (e && e[0]) ? atoi(e) : def_mb;
        v = (NSUInteger)(mb < 4 ? 4 : mb > 64 ? 64 : mb) << 20;
    }
    return v;
}
static const NSUInteger RT_HEAP_BYTES = 64ull << 20;
static const NSUInteger TEX_HEAP_MAX_ALLOC = 64ull << 20;

#include "heap-prune.h"

// WINMAC_METAL_TEX_HEAP_CACHE (default off; "1" enables): 512-slot 2-way cache
// of per-heap `maxAvailableSizeWithAlignment:` upper bounds, invalidated by
// `tex_heap_free_gen` when any heap-backed texture is released or pruned, plus
// unlocked new-heap creation.
static int tex_heap_cache_on(void)
{
    static int v = -1;
    if (v < 0) {
        const char *e = getenv("WINMAC_METAL_TEX_HEAP_CACHE");
        v = (e && strcmp(e, "1") == 0) ? 1 : 0;
    }
    return v;
}

#define TEX_HINT_SLOTS 512u
struct tex_heap_hint {
    uintptr_t heap_ptr;
    NSUInteger align;
    u64 free_gen;
    NSUInteger max_avail;
};
static struct tex_heap_hint tex_hints[TEX_HINT_SLOTS];

static inline NSUInteger tex_hint_idx(uintptr_t heap_ptr, NSUInteger align)
{
    return ((NSUInteger)(heap_ptr >> 6) ^ (NSUInteger)(heap_ptr >> 15) ^ (align * 2654435761u)) & (TEX_HINT_SLOTS - 1u);
}

static inline int tex_hint_skip_locked(uintptr_t heap_ptr, NSUInteger align, u64 cur_gen, NSUInteger need_size)
{
    NSUInteger idx = tex_hint_idx(heap_ptr, align);
    for (NSUInteger w = 0; w < 2; w++) {
        struct tex_heap_hint *e = &tex_hints[idx ^ w];
        if (e->heap_ptr == heap_ptr && e->align == align && e->free_gen == cur_gen) {
            return e->max_avail < need_size;
        }
    }
    return 0;
}

static inline void tex_hint_record_locked(uintptr_t heap_ptr, NSUInteger align, u64 cur_gen, NSUInteger avail)
{
    NSUInteger idx = tex_hint_idx(heap_ptr, align);
    struct tex_heap_hint *a = &tex_hints[idx];
    struct tex_heap_hint *b = &tex_hints[idx ^ 1u];
    struct tex_heap_hint *dst;
    if (a->heap_ptr == heap_ptr && a->align == align) {
        dst = a;
    } else if (b->heap_ptr == heap_ptr && b->align == align) {
        dst = b;
    } else if (a->free_gen != cur_gen) {
        dst = a;
    } else if (b->free_gen != cur_gen) {
        dst = b;
    } else {
        dst = a;
    }
    dst->heap_ptr = heap_ptr;
    dst->align = align;
    dst->free_gen = cur_gen;
    dst->max_avail = avail;
}

static inline void tex_hint_invalidate_locked(uintptr_t heap_ptr, NSUInteger align)
{
    NSUInteger idx = tex_hint_idx(heap_ptr, align);
    for (NSUInteger w = 0; w < 2; w++) {
        struct tex_heap_hint *e = &tex_hints[idx ^ w];
        if (e->heap_ptr == heap_ptr && e->align == align) {
            e->free_gen = 0;
        }
    }
}

static id<MTLTexture> alloc_private_texture(MTLTextureDescriptor *d)
{
    MTLSizeAndAlign sa = [device heapTextureSizeAndAlignWithDescriptor:d];
    if (sa.size == 0 || sa.size > TEX_HEAP_MAX_ALLOC) return nil;
    int is_rt = (d.usage & MTLTextureUsageRenderTarget) != 0;
    int use_cache = tex_heap_cache_on();
    os_unfair_lock_lock(&tex_heap_lock);
    if (!tex_heaps) tex_heaps = [NSMutableArray new];
    if (!rt_heaps) rt_heaps = [NSMutableArray new];
    NSMutableArray<id<MTLHeap>> *pool = is_rt ? rt_heaps : tex_heaps;
    NSUInteger heap_bytes = is_rt ? RT_HEAP_BYTES : tex_heap_bytes();
    id<MTLTexture> t = nil;
    NSUInteger count = pool.count;
    u64 cur_gen = use_cache ? atomic_load_explicit(&tex_heap_free_gen, memory_order_acquire) : 0;
    // First-fit from oldest heap so long-lived textures pack into early heaps
    // and newer heaps empty out cleanly after loading bursts.
    for (NSUInteger k = 0; k < count; k++) {
        id<MTLHeap> h = pool[k];
        uintptr_t hp = (uintptr_t)(__bridge void *)h;
        if (use_cache && tex_hint_skip_locked(hp, sa.align, cur_gen, sa.size)) {
            continue;
        }
        NSUInteger avail = [h maxAvailableSizeWithAlignment:sa.align];
        if (avail >= sa.size) {
            t = [h newTextureWithDescriptor:d];
            if (t) {
                if (use_cache) tex_hint_invalidate_locked(hp, sa.align);
                break;
            }
            if (use_cache) tex_hint_record_locked(hp, sa.align, cur_gen, sa.size - 1);
        } else if (use_cache) {
            tex_hint_record_locked(hp, sa.align, cur_gen, avail);
        }
    }
    if (t) {
        os_unfair_lock_unlock(&tex_heap_lock);
        return t;
    }
    { NSUInteger kp[3]; keep_heaps(kp); prune_heap_pool_locked(pool, is_rt ? kp[1] : kp[0]); }
    NSUInteger new_size = sa.size > heap_bytes ? sa.size : heap_bytes;
    if (!use_cache) {
        MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
        hd.type = MTLHeapTypeAutomatic;
        hd.storageMode = MTLStorageModePrivate;
        hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
        hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
        hd.size = new_size;
        id<MTLHeap> h = [device newHeapWithDescriptor:hd];
        if (h) {
            make_resident(h);
            [pool addObject:h];
            t = [h newTextureWithDescriptor:d];
        }
        os_unfair_lock_unlock(&tex_heap_lock);
        return t;
    }
    os_unfair_lock_unlock(&tex_heap_lock);

    // Allocate the new Metal heap and make it resident outside `tex_heap_lock`
    // so concurrent texture allocations on other threads do not stall.
    MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
    hd.type = MTLHeapTypeAutomatic;
    hd.storageMode = MTLStorageModePrivate;
    hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
    hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    hd.size = new_size;
    id<MTLHeap> h = [device newHeapWithDescriptor:hd];
    if (h) {
        make_resident(h);
        t = [h newTextureWithDescriptor:d];
        os_unfair_lock_lock(&tex_heap_lock);
        [pool addObject:h];
        os_unfair_lock_unlock(&tex_heap_lock);
    }
    return t;
}

// Opt-in private MTLHeap pool for raytracing acceleration structures (WINMAC_METAL_AS_HEAP=1).
// Eliminates thousands of standalone BLAS/TLAS entries from the residency set and avoids
// residency commits on every streamed BLAS build, compaction, and eviction.
static int as_heap_on(void)
{
    static int v = -1;
    if (v < 0) {
        const char *e = getenv("WINMAC_METAL_AS_HEAP");
        v = (e && strcmp(e, "1") == 0) ? 1 : 0;
    }
    return v;
}

static NSUInteger as_heap_bytes(void)
{
    static NSUInteger v;
    if (!v) {
        const char *e = getenv("WINMAC_METAL_AS_HEAP_MB");
        int mb = e ? atoi(e) : 64;
        v = (NSUInteger)(mb < 16 ? 16 : mb > 256 ? 256 : mb) << 20;
    }
    return v;
}

static const NSUInteger AS_HEAP_MAX_ALLOC = 32ull << 20;

static id<MTLAccelerationStructure> alloc_private_as(u64 size)
{
    if (!as_heap_on() || size == 0 || size > AS_HEAP_MAX_ALLOC) return nil;
    MTLSizeAndAlign sa = [device heapAccelerationStructureSizeAndAlignWithSize:(NSUInteger)size];
    if (sa.size == 0 || sa.size > AS_HEAP_MAX_ALLOC) return nil;
    os_unfair_lock_lock(&as_heap_lock);
    if (!as_heaps) as_heaps = [NSMutableArray new];
    id<MTLAccelerationStructure> made = nil;
    for (NSUInteger k = 0; k < as_heaps.count; k++) {
        id<MTLHeap> h = as_heaps[k];
        if ([h maxAvailableSizeWithAlignment:sa.align] >= sa.size) {
            made = [h newAccelerationStructureWithSize:(NSUInteger)size];
            if (made) break;
        }
    }
    if (made) {
        os_unfair_lock_unlock(&as_heap_lock);
        return made;
    }
    prune_heap_pool_locked(as_heaps, over_budget() ? 0 : 1);
    os_unfair_lock_unlock(&as_heap_lock);

    NSUInteger heap_bytes = as_heap_bytes();
    NSUInteger new_size = sa.size > heap_bytes ? sa.size : heap_bytes;
    MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
    hd.type = MTLHeapTypeAutomatic;
    hd.storageMode = MTLStorageModePrivate;
    hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
    hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    hd.size = new_size;
    id<MTLHeap> h = [device newHeapWithDescriptor:hd];
    if (h) {
        make_resident(h);
        made = [h newAccelerationStructureWithSize:(NSUInteger)size];
        os_unfair_lock_lock(&as_heap_lock);
        [as_heaps addObject:h];
        os_unfair_lock_unlock(&as_heap_lock);
    }
    return made;
}

// 20: the device's memory, asked once a frame by the governor (WINMAC_METAL_GOVERNOR=1, winmac-gpu
// metal/governor.rs): what is allocated now and the working set macOS recommends. `target` (in) is what the caller
// aims to stay under, 0 for none: above it the empty heaps of every pool are given back here and at every release.
// With `detail` set the pools' sizes and what is used of them are counted too (a walk of every heap: the caller
// asks for it once a minute), and `resident` is the residency set's allocated size: what of `allocated` is outside it
// (wrapped title memory nothing has used yet, and what the set leaves out) is said in the governor's line and still
// counted as use. `pruned` is the bytes of empty heaps given back since the start.
struct memory_args { u64 target, detail, allocated, working_set, pruned, tex, tex_used, rt, rt_used, buf, buf_used, resident; };
static void pool_bytes_locked(NSMutableArray<id<MTLHeap>> *pool, u64 *size, u64 *used)
{
    u64 t = 0, u = 0;
    for (id<MTLHeap> h in pool) { t += h.size; u += h.usedSize; }
    *size = t;
    *used = u;
}
static NTSTATUS memory(void *p)
{
    struct memory_args *a = p;
    @autoreleasepool {
        if (!device) return 0;
        atomic_store(&governor_target, a->target);
        a->allocated = device.currentAllocatedSize;
        a->working_set = device.recommendedMaxWorkingSetSize;
        if (a->target && a->allocated > a->target) prune_empty_tex_heaps();
        a->pruned = atomic_load(&pruned_bytes);
        if (a->detail) {
            os_unfair_lock_lock(&tex_heap_lock);
            pool_bytes_locked(tex_heaps, &a->tex, &a->tex_used);
            pool_bytes_locked(rt_heaps, &a->rt, &a->rt_used);
            os_unfair_lock_unlock(&tex_heap_lock);
            os_unfair_lock_lock(&buf_heap_lock);
            pool_bytes_locked(buf_heaps, &a->buf, &a->buf_used);
            os_unfair_lock_unlock(&buf_heap_lock);
            residency_totals(&a->resident, NULL);
        }
    }
    return 0;
}
