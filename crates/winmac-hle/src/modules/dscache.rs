//! Opt-in sharded in-memory LRU cache for DirectStorage file decompression
//! (`WINMAC_DSTORAGE_MEMCACHE=1` for BCPack / zlib+BCPack requests,
//! `WINMAC_DSTORAGE_MEMCACHE_ZLIB=1` for an isolated zlib-only pool).
//!
//! Both switches default to off so low-RAM Macs incur zero extra memory or
//! metadata overhead unless opted in. Budgets default to 256 MiB per enabled
//! pool (`WINMAC_DSTORAGE_MEMCACHE_MB`, `WINMAC_DSTORAGE_MEMCACHE_ZLIB_MB`,
//! clamped to 32..=4096 MiB) and are split evenly across 16 independent shards.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

/// Independent LRU shards per cache pool.
pub(crate) const SHARDS: usize = 16;
const DEFAULT_MB: u64 = 256;
const MIN_MB: u64 = 32;
const MAX_MB: u64 = 4096;

#[cfg(windows)]
const CACHE_HEAP_INIT_BYTES: usize = 64 * 1024;
#[cfg(windows)]
const CACHE_HEAP_MAX_BYTES: usize = 256 * 1024 * 1024;
#[cfg(windows)]
const CACHE_HEAP_LARGE_THRESHOLD: usize = 480 * 1024;

/// Private non-LFH Win32 heap segment (`dwMaximumSize = 256 MiB`, committed
/// lazily from 64 KiB) owned exclusively by `dscache`. Keeping cached
/// decompression payloads out of the general-purpose allocator prevents
/// fragmenting process heaps and avoids tens of thousands of per-entry
/// `VirtualAlloc` VM regions that contend on Wine's `virtual_mutex`.
#[cfg(windows)]
struct HeapSegment {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
// SAFETY: Win32 serialized heap handles (`HeapCreate(0, ...)`) are thread-safe.
unsafe impl Send for HeapSegment {}
#[cfg(windows)]
// SAFETY: Win32 serialized heap handles (`HeapCreate(0, ...)`) are thread-safe.
unsafe impl Sync for HeapSegment {}

#[cfg(windows)]
impl Drop for HeapSegment {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: owned exclusively by this `HeapSegment`; every
            // `CachedBlock` allocated from it holds an `Arc<HeapSegment>`, so
            // all `HeapFree` calls complete before `HeapDestroy` runs.
            unsafe { windows_sys::Win32::System::Memory::HeapDestroy(self.handle) };
        }
    }
}

#[cfg(windows)]
struct CachedBlock {
    ptr: *mut u8,
    len: usize,
    /// `Some(seg)` when allocated via `HeapAlloc(seg.handle, 0, len)`,
    /// `None` when allocated directly via `VirtualAlloc` (`len > 480 KiB`
    /// or segment cap fallback).
    seg: Option<Arc<HeapSegment>>,
}

#[cfg(windows)]
// SAFETY: `ptr..ptr+len` is immutable after initialization and owned
// exclusively by `CachedBlock` until `Drop`.
unsafe impl Send for CachedBlock {}
#[cfg(windows)]
// SAFETY: `ptr..ptr+len` is immutable after initialization and owned
// exclusively by `CachedBlock` until `Drop`.
unsafe impl Sync for CachedBlock {}

#[cfg(windows)]
impl Drop for CachedBlock {
    fn drop(&mut self) {
        if self.ptr.is_null() {
            return;
        }
        match &self.seg {
            Some(seg) => {
                // SAFETY: `self.ptr` was allocated from `seg.handle` via `HeapAlloc`.
                unsafe { windows_sys::Win32::System::Memory::HeapFree(seg.handle, 0, self.ptr.cast()) };
            }
            None => {
                // SAFETY: `self.ptr` was allocated via `VirtualAlloc(..., MEM_COMMIT | MEM_RESERVE)`.
                unsafe {
                    windows_sys::Win32::System::Memory::VirtualFree(
                        self.ptr.cast(),
                        0,
                        windows_sys::Win32::System::Memory::MEM_RELEASE,
                    );
                }
            }
        }
    }
}

/// Immutable, reference-counted cached byte buffer backed by a per-shard
/// private non-LFH Win32 heap segment on Windows (or `Arc<[u8]>` elsewhere).
#[derive(Clone)]
pub(crate) struct CachedBytes(
    #[cfg(windows)] Arc<CachedBlock>,
    #[cfg(not(windows))] Arc<[u8]>,
);

impl std::ops::Deref for CachedBytes {
    type Target = [u8];

    #[inline]
    fn deref(&self) -> &[u8] {
        #[cfg(windows)]
        {
            // SAFETY: `ptr..ptr+len` was initialized before `CachedBytes` was
            // constructed and remains immutable while `self.0` is alive.
            unsafe { std::slice::from_raw_parts(self.0.ptr, self.0.len) }
        }
        #[cfg(not(windows))]
        {
            &self.0
        }
    }
}

impl AsRef<[u8]> for CachedBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl std::fmt::Debug for CachedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s: &[u8] = self;
        s.fmt(f)
    }
}

impl PartialEq<[u8]> for CachedBytes {
    fn eq(&self, other: &[u8]) -> bool {
        let s: &[u8] = self;
        s == other
    }
}

/// `WINMAC_DSTORAGE_MEMCACHE=1` (off by default): cache decoded file-backed
/// BCPack (and zlib+BCPack) DirectStorage results.
pub(crate) fn bcpack_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("WINMAC_DSTORAGE_MEMCACHE").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                mb = bcpack_budget_bytes() >> 20,
                "WINMAC_DSTORAGE_MEMCACHE=1: DirectStorage BCPack decompression cache enabled"
            );
        }
        on
    })
}

/// `WINMAC_DSTORAGE_MEMCACHE_ZLIB=1` (off by default): cache decoded
/// file-backed zlib-only DirectStorage results in an isolated pool so
/// high-volume zlib reads do not evict BCPack entries.
pub(crate) fn zlib_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("WINMAC_DSTORAGE_MEMCACHE_ZLIB").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                mb = zlib_budget_bytes() >> 20,
                "WINMAC_DSTORAGE_MEMCACHE_ZLIB=1: DirectStorage zlib decompression cache enabled"
            );
        }
        on
    })
}

pub(crate) fn any_on() -> bool {
    bcpack_on() || zlib_on()
}

/// `WINMAC_DSTORAGE_MEMCACHE_CHECK=1` (off by default): decode cache hits
/// anyway, verify the cached bytes match, and drop mismatches.
pub(crate) fn check_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WINMAC_DSTORAGE_MEMCACHE_CHECK").is_some_and(|v| v == "1"))
}

fn parse_budget_bytes(var: &str) -> u64 {
    let mb = std::env::var(var)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_MB)
        .clamp(MIN_MB, MAX_MB);
    mb << 20
}

fn bcpack_budget_bytes() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| parse_budget_bytes("WINMAC_DSTORAGE_MEMCACHE_MB"))
}

fn zlib_budget_bytes() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| parse_budget_bytes("WINMAC_DSTORAGE_MEMCACHE_ZLIB_MB"))
}

/// Identity of an opened file for cache keying: normalized path, byte size,
/// and modification timestamp in nanoseconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FileId {
    name: Arc<str>,
    size: u64,
    modified: u64,
}

impl FileId {
    pub(crate) fn new(name: &str, size: u64, modified: u64) -> Self {
        Self {
            name: name.replace('/', "\\").to_ascii_lowercase().into(),
            size,
            modified,
        }
    }

    pub(crate) fn from_file(name: &str, file: &std::fs::File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos() as u64);
        Some(Self::new(name, meta.len(), modified))
    }

    pub(crate) fn hash_into(&self, hasher: &mut blake3::Hasher) {
        hasher.update(&(self.name.len() as u64).to_le_bytes());
        hasher.update(self.name.as_bytes());
        hasher.update(&self.size.to_le_bytes());
        hasher.update(&self.modified.to_le_bytes());
    }
}

/// Everything that determines a cached DirectStorage decode output.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Key {
    file: FileId,
    offset: u64,
    /// `[source_size, intermediate_size, destination_size]`.
    sizes: [u32; 3],
    options: u64,
}

impl Key {
    pub(crate) fn new(file: &FileId, offset: u64, sizes: [u32; 3], options: u64) -> Self {
        Self {
            file: file.clone(),
            offset,
            sizes,
            options,
        }
    }

    #[inline]
    fn shard(&self) -> usize {
        let mix = self.offset ^ self.file.size.rotate_left(17) ^ self.file.modified.rotate_left(31);
        ((mix.wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 60) as usize % SHARDS
    }
}

#[derive(Default)]
struct Shard {
    map: HashMap<Key, (CachedBytes, u64)>,
    order: BTreeMap<u64, Key>,
    tick: u64,
    bytes: u64,
    #[cfg(windows)]
    heaps: Vec<Arc<HeapSegment>>,
    #[cfg(windows)]
    active_heap: usize,
}

impl Shard {
    #[cfg(windows)]
    fn try_alloc_in_heaps(&mut self, len: usize) -> Option<(*mut u8, Arc<HeapSegment>)> {
        let n = self.heaps.len();
        if n == 0 {
            return None;
        }
        let start = self.active_heap % n;
        for step in 0..n {
            let idx = (start + step) % n;
            let seg = &self.heaps[idx];
            // SAFETY: `seg.handle` is a valid serialized private Win32 heap.
            let p = unsafe { windows_sys::Win32::System::Memory::HeapAlloc(seg.handle, 0, len) }.cast::<u8>();
            if !p.is_null() {
                self.active_heap = idx;
                return Some((p, seg.clone()));
            }
        }
        None
    }

    fn alloc_bytes(
        &mut self,
        bytes: &[u8],
        #[allow(unused_variables)] share: u64,
        #[allow(unused_variables)] gone: &mut Vec<CachedBytes>,
    ) -> Option<CachedBytes> {
        #[cfg(not(windows))]
        {
            Some(CachedBytes(bytes.into()))
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Memory::{
                HeapAlloc, HeapCreate, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
            };
            let len = bytes.len();
            if len == 0 {
                return None;
            }
            let mut allocated: Option<(*mut u8, Option<Arc<HeapSegment>>)> = None;
            if len <= CACHE_HEAP_LARGE_THRESHOLD {
                if let Some((p, seg)) = self.try_alloc_in_heaps(len) {
                    allocated = Some((p, Some(seg)));
                } else {
                    if !gone.is_empty() {
                        gone.clear();
                        if let Some((p, seg)) = self.try_alloc_in_heaps(len) {
                            allocated = Some((p, Some(seg)));
                        }
                    }
                    if allocated.is_none() {
                        let max_segs = ((share as usize).div_ceil(CACHE_HEAP_MAX_BYTES) + 1).max(2);
                        if self.heaps.len() < max_segs {
                            // SAFETY: `HeapCreate(0, init, max)` with `max > 0`
                            // creates a private serialized non-LFH Win32 heap.
                            let handle = unsafe {
                                HeapCreate(0, CACHE_HEAP_INIT_BYTES, CACHE_HEAP_MAX_BYTES)
                            };
                            if !handle.is_null() {
                                let seg = Arc::new(HeapSegment { handle });
                                // SAFETY: `seg.handle` is a fresh private heap.
                                let p = unsafe { HeapAlloc(seg.handle, 0, len) }.cast::<u8>();
                                let idx = self.heaps.len();
                                self.heaps.push(seg.clone());
                                self.active_heap = idx;
                                if !p.is_null() {
                                    allocated = Some((p, Some(seg)));
                                }
                            }
                        }
                    }
                }
            }
            let (ptr, seg) = match allocated {
                Some(pair) => pair,
                None => {
                    // SAFETY: fresh committed `VirtualAlloc` block for >480 KiB
                    // entries or segment-cap fallback.
                    let p = unsafe {
                        VirtualAlloc(std::ptr::null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)
                    }
                    .cast::<u8>();
                    if p.is_null() {
                        return None;
                    }
                    (p, None)
                }
            };
            // SAFETY: `ptr` is valid for `len` writable bytes and non-overlapping
            // with `bytes`.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, len);
            }
            Some(CachedBytes(Arc::new(CachedBlock { ptr, len, seg })))
        }
    }
}

#[derive(Default)]
struct Counters {
    hits: AtomicU64,
    misses: AtomicU64,
    hit_bytes: AtomicU64,
    kept: AtomicU64,
    evicted: AtomicU64,
    mismatches: AtomicU64,
}

/// Sharded LRU byte cache pool.
pub(crate) struct Pool {
    shards: Box<[Mutex<Shard>]>,
    share: u64,
    counters: Counters,
    last_log: Mutex<Instant>,
}

impl Pool {
    pub(crate) fn new(budget_bytes: u64) -> Self {
        let shards = (0..SHARDS)
            .map(|_| Mutex::new(Shard::default()))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            shards,
            share: (budget_bytes / SHARDS as u64).max(1),
            counters: Counters::default(),
            last_log: Mutex::new(Instant::now()),
        }
    }

    pub(crate) fn get(&self, key: &Key) -> Option<CachedBytes> {
        let mut shard = self.shards[key.shard()]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (bytes, old_tick) = match shard.map.get(key) {
            Some((b, t)) => (b.clone(), *t),
            None => {
                self.counters.misses.fetch_add(1, Relaxed);
                return None;
            }
        };
        shard.tick = shard.tick.wrapping_add(1);
        let new_tick = shard.tick;
        shard.order.remove(&old_tick);
        shard.order.insert(new_tick, key.clone());
        if let Some(entry) = shard.map.get_mut(key) {
            entry.1 = new_tick;
        }
        self.counters.hits.fetch_add(1, Relaxed);
        self.counters
            .hit_bytes
            .fetch_add(bytes.len() as u64, Relaxed);
        Some(bytes)
    }

    pub(crate) fn insert(&self, key: Key, bytes: &[u8]) {
        let len = bytes.len() as u64;
        if len == 0 || len > self.share {
            return;
        }
        let mut evicted_payloads: Vec<CachedBytes> = Vec::new();
        let mut delta_kept: i64 = 0;
        let mut evicted_count: u64 = 0;

        {
            let mut shard = self.shards[key.shard()]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((old, old_tick)) = shard.map.remove(&key) {
                shard.order.remove(&old_tick);
                let old_len = old.len() as u64;
                shard.bytes = shard.bytes.saturating_sub(old_len);
                delta_kept -= old_len as i64;
                evicted_payloads.push(old);
            }
            while shard.bytes + len > self.share {
                let Some((&oldest_tick, oldest_key)) = shard.order.iter().next() else {
                    break;
                };
                let oldest_key = oldest_key.clone();
                shard.order.remove(&oldest_tick);
                if let Some((old, _)) = shard.map.remove(&oldest_key) {
                    let old_len = old.len() as u64;
                    shard.bytes = shard.bytes.saturating_sub(old_len);
                    delta_kept -= old_len as i64;
                    evicted_count += 1;
                    evicted_payloads.push(old);
                }
            }
            if let Some(payload) = shard.alloc_bytes(bytes, self.share, &mut evicted_payloads) {
                shard.tick = shard.tick.wrapping_add(1);
                let tick = shard.tick;
                shard.order.insert(tick, key.clone());
                shard.map.insert(key, (payload, tick));
                shard.bytes += len;
                delta_kept += len as i64;
            }
        }

        drop(evicted_payloads);
        if delta_kept >= 0 {
            self.counters.kept.fetch_add(delta_kept as u64, Relaxed);
        } else {
            self.counters.kept.fetch_sub((-delta_kept) as u64, Relaxed);
        }
        if evicted_count > 0 {
            self.counters.evicted.fetch_add(evicted_count, Relaxed);
        }
    }

    pub(crate) fn remove(&self, key: &Key) {
        let removed = {
            let mut shard = self.shards[key.shard()]
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            shard.map.remove(key).map(|(old, old_tick)| {
                shard.order.remove(&old_tick);
                let old_len = old.len() as u64;
                shard.bytes = shard.bytes.saturating_sub(old_len);
                (old, old_len)
            })
        };
        if let Some((old, old_len)) = removed {
            drop(old);
            self.counters.kept.fetch_sub(old_len, Relaxed);
        }
    }

    pub(crate) fn note_mismatch(&self) {
        self.counters.mismatches.fetch_add(1, Relaxed);
    }

    pub(crate) fn maybe_log(&self, label: &str) {
        let Ok(mut last) = self.last_log.try_lock() else {
            return;
        };
        if last.elapsed().as_secs() < 60 {
            return;
        }
        *last = Instant::now();
        drop(last);
        let hits = self.counters.hits.load(Relaxed);
        let misses = self.counters.misses.load(Relaxed);
        if hits == 0 && misses == 0 {
            return;
        }
        let hit_mb = self.counters.hit_bytes.load(Relaxed) as f64 / (1024.0 * 1024.0);
        let kept_mb = self.counters.kept.load(Relaxed) as f64 / (1024.0 * 1024.0);
        let evicted = self.counters.evicted.load(Relaxed);
        let mismatches = self.counters.mismatches.load(Relaxed);
        tracing::info!(
            pool = label,
            hits,
            misses,
            hit_mb = format_args!("{hit_mb:.1}"),
            kept_mb = format_args!("{kept_mb:.1}"),
            evicted,
            mismatches,
            "dstorage memcache"
        );
    }
}

pub(crate) fn bcpack_pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(bcpack_budget_bytes()))
}

pub(crate) fn zlib_pool() -> &'static Pool {
    static POOL: OnceLock<Pool> = OnceLock::new();
    POOL.get_or_init(|| Pool::new(zlib_budget_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_miss_and_file_metadata_invalidation() {
        let pool = Pool::new(64 * 1024);
        let f1 = FileId::new("C:/Data/Pack.rpf", 1000, 42);
        let f1_norm = FileId::new("c:\\data\\pack.rpf", 1000, 42);
        let f1_changed = FileId::new("C:/Data/Pack.rpf", 1000, 43);

        let k1 = Key::new(&f1, 0x1000, [64, 0, 128], 0x2);
        let k1_norm = Key::new(&f1_norm, 0x1000, [64, 0, 128], 0x2);
        let k1_changed = Key::new(&f1_changed, 0x1000, [64, 0, 128], 0x2);

        assert!(pool.get(&k1).is_none());
        pool.insert(k1.clone(), &[0x5a; 128]);
        assert_eq!(pool.get(&k1_norm).as_deref(), Some(&[0x5a; 128][..]));
        assert!(pool.get(&k1_changed).is_none());
        assert_eq!(pool.counters.hits.load(Relaxed), 1);
        assert_eq!(pool.counters.misses.load(Relaxed), 2);
        assert_eq!(pool.counters.hit_bytes.load(Relaxed), 128);

        pool.remove(&k1);
        assert!(pool.get(&k1).is_none());
        assert_eq!(pool.counters.kept.load(Relaxed), 0);
    }

    #[test]
    fn lru_eviction_and_oversized_skip() {
        // 16 shards * 64 bytes/shard = 1024 bytes total.
        let pool = Pool::new(1024);
        let file = FileId::new("pack.bin", 2048, 1);

        // Oversized entry (> 64 B share) is skipped without evicting.
        let big = Key::new(&file, 0, [10, 0, 100], 1);
        pool.insert(big.clone(), &[7u8; 100]);
        assert!(pool.get(&big).is_none());

        // Find three keys that hash to the same shard.
        let mut same_shard = Vec::new();
        for n in 0..1024u64 {
            let k = Key::new(&file, n * 64, [16, 0, 32], 2);
            if k.shard() == 0 {
                same_shard.push(k);
                if same_shard.len() == 3 {
                    break;
                }
            }
        }
        assert_eq!(same_shard.len(), 3);

        pool.insert(same_shard[0].clone(), &[1u8; 32]);
        pool.insert(same_shard[1].clone(), &[2u8; 32]);
        // Touch key 0 so key 1 becomes least recently used.
        assert_eq!(pool.get(&same_shard[0]).as_deref(), Some(&[1u8; 32][..]));
        // Inserting key 2 (32 B) must evict key 1 and keep keys 0 and 2.
        pool.insert(same_shard[2].clone(), &[3u8; 32]);
        assert_eq!(pool.get(&same_shard[0]).as_deref(), Some(&[1u8; 32][..]));
        assert!(pool.get(&same_shard[1]).is_none());
        assert_eq!(pool.get(&same_shard[2]).as_deref(), Some(&[3u8; 32][..]));
        assert_eq!(pool.counters.evicted.load(Relaxed), 1);
        assert_eq!(pool.counters.kept.load(Relaxed), 64);
    }

    #[test]
    fn cached_bytes_survives_eviction_pool_drop_and_large_blocks() {
        // 2 MiB per shard so both small (64 KiB) and large (600 KiB > 480 KiB)
        // entries fit and trigger eviction cleanly.
        let pool = Pool::new(SHARDS as u64 * (2 << 20));
        let file = FileId::new("pack_large.bin", 8 << 20, 99);
        let keys: Vec<Key> = (0..10_000u64)
            .map(|i| Key::new(&file, i * 4096, [64, 0, 64], 1))
            .filter(|k| k.shard() == 0)
            .take(5)
            .collect();
        let small: Vec<u8> = (0..(64 << 10)).map(|i| (i * 7 + 3) as u8).collect();
        let large: Vec<u8> = (0..(600 << 10)).map(|i| (i * 13 + 5) as u8).collect();
        pool.insert(keys[0].clone(), &small);
        pool.insert(keys[1].clone(), &large);
        let held_small = pool.get(&keys[0]).expect("small entry present");
        let held_large = pool.get(&keys[1]).expect("large entry present");
        pool.insert(keys[2].clone(), &large);
        pool.insert(keys[3].clone(), &large);
        pool.insert(keys[4].clone(), &large);
        assert!(pool.get(&keys[0]).is_none());
        drop(pool);
        assert_eq!(&*held_small, small.as_slice());
        assert_eq!(&*held_large, large.as_slice());
    }
}
