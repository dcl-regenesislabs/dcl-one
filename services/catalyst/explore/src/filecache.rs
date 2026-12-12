//! A bounded, keyed file cache beside the ONE hash-addressed blob store,
//! for objects addressed by someone else's key rather than by their own
//! hash: the imposter zips (`{level}/{x},{y}.{crc}.zip`, `explore::imposters`)
//! and the asset-bundle CDN objects (`v49/{cid}_mac`, `explore::api::ab_cdn`).
//! Every object is a file under `<root>/store/<rel>`, landed by rename from
//! `<root>/tmp`; a byte budget is kept by evicting the least recently
//! served files (mtime, refreshed on serve) once an eviction pass finds the
//! total over budget, files younger than an hour excepted; the counters
//! behind `usage_snapshot` follow landings and passes without filesystem
//! work. [`Supply`] adds what a read-through needs in front of it: a
//! memory LRU of served bytes, a per-key single flight so a burst of
//! requests for one missing object fetches it once (followers are served the
//! fetched body while it is being kept), and a short negative cache of
//! upstream misses. Keeping a fetched body runs in a task of its own: the
//! request that fetched it is answered at once, and the body enters the
//! memory LRU only once it is kept. A supply keeps at most
//! [`LANDING_MAX_BODIES`] bodies of at most [`LANDING_MAX_BYTES`] in all at
//! once; a body fetched past either bound is served without being kept.
//!
//! A root's counters, eviction passes and sweeps assume no other process
//! lands in or evicts from it, so each process keeps its own root and runs
//! its own maintenance. Sharing a root between processes would need that
//! maintenance run as one leased job.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use bytes::Bytes;
use parking_lot::Mutex;
use tokio::io::AsyncWriteExt;

use crate::publication::Outcome;

const EVICT_MIN_AGE: Duration = Duration::from_secs(3600);
const SWEEP_MAX_AGE: Duration = Duration::from_secs(86400);
const EVICT_MIN_INTERVAL: Duration = Duration::from_secs(60);
const MAX_DEPTH: usize = 8;
/// Failed reads in a row after which an entry is taken for unreadable for good.
const READ_FAILURES_BEFORE_EVICTION: u32 = 3;
const MAX_TRACKED_READ_FAILURES: usize = 1024;

/// Fetched bodies one [`Supply`] keeps at once, each held in memory until its
/// keeping (a publication, a landing) ends: the 16 upstream reads a CDN
/// route runs at once, each kept once.
pub const LANDING_MAX_BODIES: usize = 16;
/// The bytes of the bodies one [`Supply`] keeps at once: two bodies at the
/// CDN's 256 MiB cap, or the 16 bodies at 32 MiB each.
pub const LANDING_MAX_BYTES: usize = 512 << 20;
/// How often a supply past its keeping bounds says so.
const LANDING_SHED_LOG_INTERVAL: Duration = Duration::from_secs(60);

pub struct FileCache {
    root: PathBuf,
    max_bytes: u64,
    bytes: AtomicU64,
    entries: AtomicU64,
    touched: Mutex<HashSet<String>>,
    evicting: AtomicBool,
    last_evict: Mutex<Option<Instant>>,
    /// Consecutive failed reads per entry, bounded by [`MAX_TRACKED_READ_FAILURES`].
    read_failures: Mutex<HashMap<String, u32>>,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct Usage {
    pub bytes: u64,
    pub entries: u64,
}

/// A relative key is a `/`-separated path of plain segments: no empty, `.`
/// or `..` segment, no backslash, no NUL, at most `MAX_DEPTH` deep.
pub fn valid_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\\')
        && !rel.contains('\0')
        && rel.split('/').count() <= MAX_DEPTH
        && rel
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

impl FileCache {
    pub fn new(root: PathBuf, max_bytes: u64) -> Self {
        Self {
            root,
            max_bytes,
            bytes: AtomicU64::new(0),
            entries: AtomicU64::new(0),
            touched: Mutex::new(HashSet::new()),
            evicting: AtomicBool::new(false),
            last_evict: Mutex::new(None),
            read_failures: Mutex::new(HashMap::new()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Counters maintained by eviction passes and landings; no filesystem work.
    pub fn usage_snapshot(&self) -> Usage {
        Usage {
            bytes: self.bytes.load(Ordering::Relaxed),
            entries: self.entries.load(Ordering::Relaxed),
        }
    }

    pub fn store_dir(&self) -> PathBuf {
        self.root.join("store")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn evicted_dir(&self) -> PathBuf {
        self.root.join("evicted")
    }

    pub fn quarantined_dir(&self) -> PathBuf {
        self.root.join("quarantined")
    }

    /// The file of `rel`; `None` for a key that is not a valid relative path.
    pub fn path(&self, rel: &str) -> Option<PathBuf> {
        valid_rel(rel).then(|| self.store_dir().join(rel))
    }

    pub fn init(&self) -> Result<()> {
        for dir in [self.store_dir(), self.tmp_dir(), self.evicted_dir()] {
            std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(())
    }

    pub fn note_access(&self, rel: &str) {
        self.touched.lock().insert(rel.to_string());
    }

    pub fn flush_touches(&self) {
        let keys: Vec<String> = std::mem::take(&mut *self.touched.lock())
            .into_iter()
            .collect();
        for rel in keys {
            if let Some(path) = self.path(&rel) {
                touch(&path);
            }
        }
    }

    /// Moves `store/<rel>` to `quarantined/<rel>`; `Ok(false)` when absent.
    pub fn quarantine_entry(&self, rel: &str) -> std::io::Result<bool> {
        let Some(src) = self.path(rel) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid key",
            ));
        };
        let target = self.quarantined_dir().join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::rename(&src, target) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The entry's bytes; `None` when absent or unreadable. A failed read
    /// (which may be transient) keeps the file: a caller that finds the
    /// bytes bad evicts it ([`Supply::discard`]), and so does the
    /// [`READ_FAILURES_BEFORE_EVICTION`]th failed read in a row, since an
    /// entry that never reads (a directory in its place, lost permissions)
    /// would otherwise fail every request for good.
    pub async fn read_hit(&self, rel: &str) -> Option<Vec<u8>> {
        let path = self.path(rel)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                self.read_failures.lock().remove(rel);
                self.note_access(rel);
                Some(bytes)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.read_failures.lock().remove(rel);
                None
            }
            Err(e) => {
                if self.note_read_failure(rel) {
                    tracing::warn!(path = %path.display(), error = %e, "cache entry unreadable again, evicting");
                    let _ = self.evict_path(&path);
                } else {
                    tracing::warn!(path = %path.display(), error = %e, "cache entry unreadable, answering a miss");
                }
                None
            }
        }
    }

    /// Counts a failed read of `rel`, answering whether it is the one that
    /// evicts the entry. A full table forgets its counts rather than grow.
    fn note_read_failure(&self, rel: &str) -> bool {
        let mut failures = self.read_failures.lock();
        if failures.len() >= MAX_TRACKED_READ_FAILURES && !failures.contains_key(rel) {
            failures.clear();
        }
        let count = failures.entry(rel.to_string()).or_insert(0);
        *count += 1;
        if *count >= READ_FAILURES_BEFORE_EVICTION {
            failures.remove(rel);
            return true;
        }
        false
    }

    /// Moves whatever is at `path`, a file or a directory, out of the store
    /// and removes it.
    fn evict_path(&self, path: &Path) -> std::io::Result<()> {
        let target = self.evicted_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::rename(path, &target)?;
        if target.is_dir() {
            let _ = std::fs::remove_dir_all(&target);
        } else {
            let _ = std::fs::remove_file(&target);
        }
        Ok(())
    }

    /// Writes `bytes` to a temporary file (fsynced) and renames it into place.
    pub async fn land(self: &Arc<Self>, rel: &str, bytes: &[u8]) -> Result<()> {
        let target = self
            .path(rel)
            .with_context(|| format!("invalid cache key {rel:?}"))?;
        let tmp = self.tmp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut f = tokio::fs::File::create(&tmp)
            .await
            .with_context(|| format!("creating {}", tmp.display()))?;
        f.write_all(bytes)
            .await
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.sync_all()
            .await
            .with_context(|| format!("syncing {}", tmp.display()))?;
        drop(f);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        tokio::fs::rename(&tmp, &target)
            .await
            .with_context(|| format!("landing {}", target.display()))?;
        self.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        self.entries.fetch_add(1, Ordering::Relaxed);
        self.spawn_evict_if_over_budget();
        Ok(())
    }

    /// [`Self::land`] for blocking callers (a bake harvest): the bytes are
    /// written to the store's own `tmp/`, so the final rename never crosses
    /// a filesystem whatever the source of the bytes. The caller runs an
    /// eviction pass when it is done.
    pub fn land_blocking(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        use std::io::Write as _;
        let target = self
            .path(rel)
            .with_context(|| format!("invalid cache key {rel:?}"))?;
        let tmp = self.tmp_dir().join(uuid::Uuid::new_v4().to_string());
        let written = (|| -> Result<()> {
            let mut f = std::fs::File::create(&tmp)
                .with_context(|| format!("creating {}", tmp.display()))?;
            f.write_all(bytes)
                .with_context(|| format!("writing {}", tmp.display()))?;
            f.sync_all()
                .with_context(|| format!("syncing {}", tmp.display()))?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            std::fs::rename(&tmp, &target).with_context(|| format!("landing {}", target.display()))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written?;
        self.bytes.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        self.entries.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    pub fn spawn_evict_if_over_budget(self: &Arc<Self>) {
        if self.bytes.load(Ordering::Relaxed) <= self.max_bytes {
            return;
        }
        if self
            .last_evict
            .lock()
            .is_some_and(|at| at.elapsed() < EVICT_MIN_INTERVAL)
        {
            return;
        }
        if self
            .evicting
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            let _ = store.evict_pass();
            store.evicting.store(false, Ordering::Release);
        });
    }

    pub fn evict_file(&self, path: &Path) -> std::io::Result<()> {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let target = self
            .evicted_dir()
            .join(format!("{}-{}", uuid::Uuid::new_v4(), name));
        std::fs::rename(path, &target)?;
        let _ = std::fs::remove_file(&target);
        Ok(())
    }

    /// A full scan of the store (for tests and the status route's cold start).
    pub fn usage(&self) -> Usage {
        let mut usage = Usage::default();
        for (_, _, len) in self.scan() {
            usage.bytes += len;
            usage.entries += 1;
        }
        usage
    }

    pub(crate) fn scan(&self) -> Vec<(PathBuf, SystemTime, u64)> {
        let mut entries = Vec::new();
        let mut stack = vec![(self.store_dir(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                let Ok(md) = entry.metadata() else { continue };
                if md.is_dir() {
                    if depth < MAX_DEPTH {
                        stack.push((entry.path(), depth + 1));
                    }
                } else if md.is_file() {
                    entries.push((entry.path(), md.modified().unwrap_or(UNIX_EPOCH), md.len()));
                }
            }
        }
        entries
    }

    /// Oldest-first eviction down to the budget, entries younger than an
    /// hour protected; answers the total bytes left.
    pub fn evict_pass(&self) -> Result<u64> {
        self.flush_touches();
        Ok(self.evict_scanned(self.scan()))
    }

    /// An entry gone since the scan (removed by a concurrent pass or a
    /// quarantine) counts as freed, so the pass does not evict further
    /// entries for bytes that are already gone.
    fn evict_scanned(&self, mut entries: Vec<(PathBuf, SystemTime, u64)>) -> u64 {
        let mut total: u64 = entries.iter().map(|e| e.2).sum();
        let mut remaining = entries.len() as u64;
        if total > self.max_bytes {
            entries.sort_by_key(|e| e.1);
            let now = SystemTime::now();
            for (path, mtime, len) in entries {
                if total <= self.max_bytes {
                    break;
                }
                if now.duration_since(mtime).unwrap_or_default() < EVICT_MIN_AGE {
                    continue;
                }
                match self.evict_file(&path) {
                    Ok(()) => tracing::info!(path = %path.display(), len, "evicted"),
                    // NotFound also answers a missing `evicted` directory:
                    // only an entry no longer in the store is freed.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.exists() => {}
                    Err(e) => {
                        tracing::warn!(path = %path.display(), error = %e, "eviction failed");
                        continue;
                    }
                }
                total -= len;
                remaining -= 1;
            }
        }
        self.drain_evicted();
        self.bytes.store(total, Ordering::Relaxed);
        self.entries.store(remaining, Ordering::Relaxed);
        *self.last_evict.lock() = Some(Instant::now());
        total
    }

    fn drain_evicted(&self) {
        let Ok(rd) = std::fs::read_dir(self.evicted_dir()) else {
            return;
        };
        for entry in rd.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// Drops leftovers of interrupted landings older than a day.
    pub fn sweep_transient(&self) {
        self.drain_evicted();
        let cutoff = SystemTime::now() - SWEEP_MAX_AGE;
        let Ok(rd) = std::fs::read_dir(self.tmp_dir()) else {
            return;
        };
        for entry in rd.flatten() {
            let Ok(md) = entry.metadata() else { continue };
            if md.modified().map(|m| m > cutoff).unwrap_or(false) {
                continue;
            }
            let path = entry.path();
            if md.is_dir() {
                let _ = std::fs::remove_dir_all(&path);
            } else {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// The periodic pass: sweep, then evict if over budget (blocking work).
    pub fn maintenance_pass(&self) {
        self.sweep_transient();
        let _ = self.evict_pass();
    }
}

fn touch(path: &Path) {
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now()));
    }
}

const MISS_TTL: Duration = Duration::from_secs(60);
const MISS_MAX_ENTRIES: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Store,
    Upstream,
    /// A durable publication (`crate::publication`), outside this cache.
    Published,
}

pub enum Served {
    Hit(Bytes, Source),
    Miss,
}

pub struct ByteLru<K> {
    budget: usize,
    used: usize,
    seq: u64,
    map: HashMap<K, (Bytes, u64)>,
    order: BTreeMap<u64, K>,
}

impl<K: Clone + Hash + Eq> ByteLru<K> {
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            used: 0,
            seq: 0,
            map: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<Bytes> {
        let (bytes, seq) = self.map.get_mut(key)?;
        self.order.remove(seq);
        self.seq += 1;
        *seq = self.seq;
        self.order.insert(self.seq, key.clone());
        Some(bytes.clone())
    }

    pub fn insert(&mut self, key: K, bytes: Bytes) {
        if bytes.len() > self.budget {
            return;
        }
        self.remove(&key);
        self.seq += 1;
        self.used += bytes.len();
        self.map.insert(key.clone(), (bytes, self.seq));
        self.order.insert(self.seq, key);
        while self.used > self.budget {
            let Some((_, victim)) = self.order.pop_first() else {
                break;
            };
            if let Some((old, _)) = self.map.remove(&victim) {
                self.used -= old.len();
            }
        }
    }

    pub fn remove(&mut self, key: &K) {
        if let Some((old, seq)) = self.map.remove(key) {
            self.order.remove(&seq);
            self.used -= old.len();
        }
    }

    pub fn used(&self) -> usize {
        self.used
    }
}

/// Where a [`Supply`] keeps bodies on disk.
#[derive(Clone)]
pub enum Tier {
    /// A pod-local [`FileCache`], with its budget and eviction.
    Local(Arc<FileCache>),
    /// The shared publications (`crate::publication`), never evicted and
    /// never written by the supply itself: its caller's `land` publishes.
    Shared(crate::publication::PublishedStore),
    /// No disk read: the caller reads its own files (checked) before asking,
    /// and its `land` keeps what is fetched.
    Memory,
}

/// Memory LRU + single flight + negative cache over a disk [`Tier`]; `K` is
/// the caller's key, `rel` its file in the tier.
pub struct Supply<K> {
    tier: Tier,
    locks: crate::keyed_locks::KeyedLocks<K>,
    memory: Arc<Memory<K>>,
}

/// What a [`Supply`] keeps in memory, shared with the tasks that keep
/// fetched bodies.
struct Memory<K> {
    bytes: Mutex<ByteLru<K>>,
    misses: Mutex<HashMap<K, Instant>>,
    landing: Mutex<Landing<K>>,
}

/// The bodies a [`Supply`] keeps: each in its slot, served to the requests
/// that follow and remembered in `bytes` only once kept, and counted against
/// the bounds until its keeping ends, even when [`Supply::discard`] emptied
/// its slot.
struct Landing<K> {
    slots: HashMap<K, Slot>,
    next_token: u64,
    in_flight: usize,
    in_flight_bytes: usize,
    max_bodies: usize,
    max_bytes: usize,
    last_shed_log: Option<Instant>,
}

/// One keeping's body, tagged with the token of the keeping that put it there.
struct Slot {
    token: u64,
    bytes: Bytes,
}

impl<K> Landing<K> {
    /// Whether to log a shed body now: at most once per
    /// [`LANDING_SHED_LOG_INTERVAL`].
    fn shed_log_due(&mut self) -> bool {
        let now = Instant::now();
        if self
            .last_shed_log
            .is_some_and(|at| now.duration_since(at) < LANDING_SHED_LOG_INTERVAL)
        {
            return false;
        }
        self.last_shed_log = Some(now);
        true
    }
}

impl<K: Clone + Hash + Eq> Memory<K> {
    fn remember(&self, key: &K, bytes: Bytes) {
        self.misses.lock().remove(key);
        self.bytes.lock().insert(key.clone(), bytes);
    }

    /// A slot for keeping `bytes` under `key`, or `None` past the bounds.
    fn admit(self: &Arc<Self>, key: &K, rel: &str, bytes: &Bytes) -> Option<Keeping<K>> {
        let mut landing = self.landing.lock();
        if landing.in_flight >= landing.max_bodies
            || landing.in_flight_bytes + bytes.len() > landing.max_bytes
        {
            if landing.shed_log_due() {
                tracing::warn!(
                    key = rel,
                    bodies = landing.in_flight,
                    bytes = landing.in_flight_bytes,
                    "too many fetched bodies are being kept; serving fetched bodies without keeping them (logged at most once a minute)"
                );
            }
            return None;
        }
        landing.next_token += 1;
        let token = landing.next_token;
        landing.in_flight += 1;
        landing.in_flight_bytes += bytes.len();
        landing.slots.insert(
            key.clone(),
            Slot {
                token,
                bytes: bytes.clone(),
            },
        );
        Some(Keeping {
            memory: self.clone(),
            key: key.clone(),
            token,
            len: bytes.len(),
            done: false,
        })
    }

    /// Logs, at most once per interval, a body a full publication store
    /// refused to keep.
    fn note_store_full(&self, rel: &str) {
        if self.landing.lock().shed_log_due() {
            tracing::warn!(
                key = rel,
                "the publication store is full; serving fetched bodies without keeping them (logged at most once a minute)"
            );
        }
    }
}

/// One fetched body's keeping: its slot and its share of the bounds, given
/// back by [`Keeping::end`] or, should the keeping panic, when dropped.
struct Keeping<K: Clone + Hash + Eq> {
    memory: Arc<Memory<K>>,
    key: K,
    token: u64,
    len: usize,
    done: bool,
}

impl<K: Clone + Hash + Eq> Keeping<K> {
    /// Ends the keeping: when the slot is still this keeping's (no discard
    /// and no later keeping replaced it), `kept` enters memory and the slot
    /// goes; a slot that is no longer ours is left alone.
    fn end(&mut self, kept: Option<Bytes>) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let mut landing = self.memory.landing.lock();
        if landing
            .slots
            .get(&self.key)
            .is_some_and(|slot| slot.token == self.token)
        {
            if let Some(kept) = kept {
                self.memory.remember(&self.key, kept);
            }
            landing.slots.remove(&self.key);
        }
        landing.in_flight -= 1;
        landing.in_flight_bytes -= self.len;
    }
}

impl<K: Clone + Hash + Eq> Drop for Keeping<K> {
    fn drop(&mut self) {
        self.end(None);
    }
}

impl<K: Clone + Hash + Eq> Supply<K> {
    pub fn new(store: Arc<FileCache>, mem_budget: usize) -> Self {
        Self::over(Tier::Local(store), mem_budget)
    }

    /// Over the shared publications: nothing is written to a pod's disk.
    pub fn shared(published: crate::publication::PublishedStore, mem_budget: usize) -> Self {
        Self::over(Tier::Shared(published), mem_budget)
    }

    /// Memory, single flight and the negative cache alone; see [`Tier::Memory`].
    pub fn memory(mem_budget: usize) -> Self {
        Self::over(Tier::Memory, mem_budget)
    }

    fn over(tier: Tier, mem_budget: usize) -> Self {
        Self {
            tier,
            locks: crate::keyed_locks::KeyedLocks::default(),
            memory: Arc::new(Memory {
                bytes: Mutex::new(ByteLru::new(mem_budget)),
                misses: Mutex::new(HashMap::new()),
                landing: Mutex::new(Landing {
                    slots: HashMap::new(),
                    next_token: 0,
                    in_flight: 0,
                    in_flight_bytes: 0,
                    max_bodies: LANDING_MAX_BODIES,
                    max_bytes: LANDING_MAX_BYTES,
                    last_shed_log: None,
                }),
            }),
        }
    }

    /// This supply with other [`LANDING_MAX_BODIES`] and [`LANDING_MAX_BYTES`].
    #[cfg(test)]
    pub(crate) fn with_landing_limits(self, bodies: usize, bytes: usize) -> Self {
        {
            let mut landing = self.memory.landing.lock();
            landing.max_bodies = bodies;
            landing.max_bytes = bytes;
        }
        self
    }

    /// The pod-local store; `None` over the shared publications.
    pub fn store(&self) -> Option<&Arc<FileCache>> {
        match &self.tier {
            Tier::Local(store) => Some(store),
            Tier::Shared(_) | Tier::Memory => None,
        }
    }

    /// Memory, then the file, then `fetch` once per key at a time; a fetched
    /// body passes `verify` before it lands (in the local file, or published
    /// unchecked over the shared tier), an upstream miss is remembered for a
    /// minute, a failed fetch is not.
    pub async fn get<F, Fut, V>(&self, key: &K, rel: &str, fetch: F, verify: V) -> Result<Served>
    where
        K: Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<Vec<u8>>>>,
        V: FnOnce(&[u8]) -> Result<()>,
    {
        let tier = self.tier.clone();
        let target = rel.to_string();
        self.get_into(key, rel, fetch, verify, move |bytes| async move {
            match tier {
                Tier::Local(store) => store.land(&target, &bytes).await.map(|()| Outcome::Placed),
                Tier::Shared(published) => published.try_publish(&target, bytes).await,
                Tier::Memory => Ok(Outcome::Placed),
            }
        })
        .await
    }

    /// [`Self::get`], with a fetched and verified body kept by `land`. The
    /// body is returned at once and `land` runs in a task of its own; until
    /// it ends, the requests that follow are served the same body. Only a
    /// body `land` reports [`Outcome::Placed`] or [`Outcome::Kept`] enters
    /// the memory LRU: one it could not keep, or that conflicts with what is
    /// kept, was still served, and the next request fetches it again. Past
    /// [`LANDING_MAX_BODIES`] or [`LANDING_MAX_BYTES`] being kept, `land` is
    /// not called: the body is served and not remembered. A shared file that
    /// could not be read ([`crate::publication::Unreadable`]) still asks
    /// `fetch`; when that has no body either, the read's error is the answer,
    /// not a miss, and nothing is remembered.
    pub async fn get_into<F, Fut, V, L, LFut>(
        &self,
        key: &K,
        rel: &str,
        fetch: F,
        verify: V,
        land: L,
    ) -> Result<Served>
    where
        K: Send + Sync + 'static,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<Vec<u8>>>>,
        V: FnOnce(&[u8]) -> Result<()>,
        L: FnOnce(Bytes) -> LFut,
        LFut: Future<Output = Result<Outcome>> + Send + 'static,
    {
        if let Some((bytes, source)) = self.held(key, rel) {
            return Ok(Served::Hit(bytes, source));
        }
        if self.is_known_miss(key) {
            return Ok(Served::Miss);
        }
        let lock = self.locks.claim(key);
        {
            let _guard = lock.lock().await;
            // a get that held the key meanwhile may have landed it or found it missing
            if let Some((bytes, source)) = self.held(key, rel) {
                Ok(Served::Hit(bytes, source))
            } else if self.is_known_miss(key) {
                Ok(Served::Miss)
            } else {
                let unreadable = match self.read_tier(rel).await {
                    Ok(Some((bytes, source))) => {
                        self.remember(key, bytes.clone());
                        return Ok(Served::Hit(bytes, source));
                    }
                    Ok(None) => None,
                    Err(e) => Some(e),
                };
                match fetch().await {
                    Ok(Some(bytes)) => {
                        verify(&bytes)?;
                        let bytes = Bytes::from(bytes);
                        let Some(mut keeping) = self.memory.admit(key, rel, &bytes) else {
                            return Ok(Served::Hit(bytes, Source::Upstream));
                        };
                        let landing = land(bytes.clone());
                        let (memory, rel) = (self.memory.clone(), rel.to_string());
                        let kept = bytes.clone();
                        tokio::spawn(async move {
                            let kept = match landing.await {
                                Ok(Outcome::Placed | Outcome::Kept) => Some(kept),
                                Ok(Outcome::Conflict(_)) => {
                                    tracing::debug!(
                                        key = rel,
                                        "a fetched body conflicts with the kept one; served, not remembered"
                                    );
                                    None
                                }
                                Err(e) if e.is::<crate::publication::Overloaded>() => {
                                    memory.note_store_full(&rel);
                                    None
                                }
                                Err(e) => {
                                    tracing::warn!(
                                        key = rel,
                                        error = %format!("{e:#}"),
                                        "a fetched body could not be kept; served without it"
                                    );
                                    None
                                }
                            };
                            keeping.end(kept);
                        });
                        Ok(Served::Hit(bytes, Source::Upstream))
                    }
                    Ok(None) => match unreadable {
                        Some(e) => Err(e),
                        None => {
                            self.remember_miss(key);
                            Ok(Served::Miss)
                        }
                    },
                    Err(e) => Err(e),
                }
            }
        }
    }

    /// The file alone, bypassing the memory caches; an error when a shared
    /// file could not be read.
    pub async fn get_stored(&self, rel: &str) -> Result<Served> {
        Ok(match self.read_tier(rel).await? {
            Some((bytes, source)) => Served::Hit(bytes, source),
            None => Served::Miss,
        })
    }

    /// The tier's file; an error only when a shared file could not be read
    /// ([`crate::publication::Unreadable`]), which is not an absent one.
    async fn read_tier(&self, rel: &str) -> Result<Option<(Bytes, Source)>> {
        Ok(match &self.tier {
            Tier::Local(store) => store
                .read_hit(rel)
                .await
                .map(|bytes| (Bytes::from(bytes), Source::Store)),
            Tier::Shared(published) => published
                .read(rel)
                .await?
                .map(|bytes| (Bytes::from(bytes), Source::Published)),
            Tier::Memory => None,
        })
    }

    /// Memory (a body being kept included) or file, no fetch; an error when
    /// a shared file could not be read.
    pub async fn get_local(&self, key: &K, rel: &str) -> Result<Option<Bytes>> {
        match self.held(key, rel) {
            Some((b, _)) => Ok(Some(b)),
            None => self.read_store(key, rel).await,
        }
    }

    /// Drops an entry its caller found bad, from memory and from a local
    /// file; a shared publication is never removed here (only a repair
    /// replaces it).
    pub fn discard(&self, key: &K, rel: &str) {
        {
            // both under the landing lock, or a keeping ending between them would remember the body
            let mut landing = self.memory.landing.lock();
            self.memory.bytes.lock().remove(key);
            landing.slots.remove(key);
        }
        if let Tier::Local(store) = &self.tier
            && let Some(path) = store.path(rel)
            && let Err(e) = store.evict_file(&path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), error = %e, "evicting a bad cache entry failed");
        }
    }

    /// A body being kept, else one in memory. In that order: a keeping that
    /// ends between the two reads has remembered its body by the second.
    fn held(&self, key: &K, rel: &str) -> Option<(Bytes, Source)> {
        if let Some(bytes) = self.landing(key) {
            return Some((bytes, Source::Upstream));
        }
        self.cached(key, rel).map(|bytes| (bytes, Source::Store))
    }

    fn cached(&self, key: &K, rel: &str) -> Option<Bytes> {
        let bytes = self.memory.bytes.lock().get(key)?;
        if let Tier::Local(store) = &self.tier {
            store.note_access(rel);
        }
        Some(bytes)
    }

    async fn read_store(&self, key: &K, rel: &str) -> Result<Option<Bytes>> {
        let Some((bytes, _)) = self.read_tier(rel).await? else {
            return Ok(None);
        };
        self.remember(key, bytes.clone());
        Ok(Some(bytes))
    }

    /// A fetched body whose keeping still runs.
    fn landing(&self, key: &K) -> Option<Bytes> {
        self.memory
            .landing
            .lock()
            .slots
            .get(key)
            .map(|slot| slot.bytes.clone())
    }

    fn remember(&self, key: &K, bytes: Bytes) {
        self.memory.remember(key, bytes);
    }

    fn remember_miss(&self, key: &K) {
        let mut misses = self.memory.misses.lock();
        let now = Instant::now();
        if misses.len() >= MISS_MAX_ENTRIES {
            misses.retain(|_, until| *until > now);
            if misses.len() >= MISS_MAX_ENTRIES {
                misses.clear();
            }
        }
        misses.insert(key.clone(), now + MISS_TTL);
    }

    pub fn is_known_miss(&self, key: &K) -> bool {
        let mut misses = self.memory.misses.lock();
        match misses.get(key) {
            Some(until) if *until > Instant::now() => true,
            Some(_) => {
                misses.remove(key);
                false
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub(crate) fn locks_len(&self) -> usize {
        self.locks.len()
    }

    /// Waits until no fetched body is being kept.
    #[cfg(test)]
    pub(crate) async fn landed(&self) {
        while self.memory.landing.lock().in_flight > 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// Whether the memory LRU holds `key`.
    #[cfg(test)]
    pub(crate) fn remembers(&self, key: &K) -> bool {
        self.memory.bytes.lock().get(key).is_some()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    pub(crate) struct TempDir(pub PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn tempdir(label: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!(
            "catalyst-filecache-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    fn set_mtime(path: &Path, ago: Duration) {
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now() - ago))
            .unwrap();
    }

    fn put(store: &FileCache, rel: &str, len: usize, ago: Duration) -> PathBuf {
        let path = store.path(rel).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![0u8; len]).unwrap();
        set_mtime(&path, ago);
        path
    }

    fn cache(dir: &TempDir, budget: u64) -> Arc<FileCache> {
        let c = Arc::new(FileCache::new(dir.0.join("root"), budget));
        c.init().unwrap();
        c
    }

    #[test]
    fn keys_are_plain_relative_paths() {
        for ok in [
            "0/0,0.1.zip",
            "v49/bafy/scene.json",
            "manifest/x_mac.json",
            "LOD/0/x_0_mac",
        ] {
            assert!(valid_rel(ok), "{ok}");
        }
        for bad in [
            "",
            "/abs",
            "a//b",
            "../x",
            "a/../b",
            ".",
            "a/./b",
            "a\\b",
            "a\0b",
            "1/2/3/4/5/6/7/8/9",
        ] {
            assert!(!valid_rel(bad), "{bad:?}");
        }
        let dir = tempdir("keys");
        let c = cache(&dir, u64::MAX);
        assert!(c.path("../etc/passwd").is_none());
        assert_eq!(c.path("a/b").unwrap(), dir.0.join("root/store/a/b"));
    }

    #[test]
    fn evicts_oldest_first_until_under_budget() {
        let dir = tempdir("evict");
        let store = cache(&dir, 250);
        let oldest = put(&store, "0/a", 100, Duration::from_secs(4 * 3600));
        let middle = put(&store, "0/b", 100, Duration::from_secs(3 * 3600));
        let newest = put(&store, "1/c", 100, Duration::from_secs(2 * 3600));
        let total = store.evict_pass().unwrap();
        assert!(total <= 250);
        assert!(!oldest.exists());
        assert!(middle.exists());
        assert!(newest.exists());
        assert_eq!(std::fs::read_dir(store.evicted_dir()).unwrap().count(), 0);
    }

    #[test]
    fn an_entry_gone_since_the_scan_counts_as_freed() {
        let dir = tempdir("evict-gone");
        let store = cache(&dir, 250);
        let gone = put(&store, "0/a", 100, Duration::from_secs(4 * 3600));
        let kept = put(&store, "0/b", 100, Duration::from_secs(3 * 3600));
        put(&store, "1/c", 100, Duration::from_secs(2 * 3600));
        let scanned = store.scan();
        std::fs::remove_file(&gone).unwrap();
        assert_eq!(store.evict_scanned(scanned), 200);
        assert!(kept.exists());
        let usage = store.usage_snapshot();
        assert_eq!((usage.entries, usage.bytes), (2, 200));
    }

    #[test]
    fn young_entries_are_protected() {
        let dir = tempdir("young");
        let store = cache(&dir, 50);
        let young = put(&store, "0/y", 100, Duration::ZERO);
        let old = put(&store, "0/o", 100, Duration::from_secs(2 * 3600));
        store.evict_pass().unwrap();
        assert!(young.exists());
        assert!(!old.exists());
    }

    #[tokio::test]
    async fn touch_on_serve_reorders_eviction() {
        let dir = tempdir("touch");
        let store = cache(&dir, 150);
        let path_a = put(&store, "0/a", 100, Duration::from_secs(4 * 3600));
        let path_b = put(&store, "0/b", 100, Duration::from_secs(2 * 3600));
        assert!(store.read_hit("0/a").await.is_some());
        store.evict_pass().unwrap();
        assert!(path_a.exists());
        assert!(!path_b.exists());
    }

    #[tokio::test]
    async fn usage_snapshot_follows_scans_and_landings() {
        let dir = tempdir("usage");
        let store = cache(&dir, u64::MAX);
        assert_eq!(store.usage_snapshot().entries, 0);
        put(&store, "0/a", 10, Duration::ZERO);
        put(&store, "3/deep/b", 20, Duration::ZERO);
        store.evict_pass().unwrap();
        let usage = store.usage_snapshot();
        assert_eq!((usage.entries, usage.bytes), (2, 30));
        store.land("1/c", &[0u8; 20]).await.unwrap();
        let usage = store.usage_snapshot();
        assert_eq!((usage.entries, usage.bytes), (3, 50));
        assert_eq!(store.usage().bytes, 50);
        assert!(store.land("../x", b"no").await.is_err());
        assert!(store.read_hit("0/missing").await.is_none());
    }

    #[test]
    fn sweep_removes_stale_transients_and_quarantine_moves_entries() {
        let dir = tempdir("sweep");
        let store = cache(&dir, u64::MAX);
        let stale = store.tmp_dir().join("stale");
        std::fs::write(&stale, b"x").unwrap();
        set_mtime(&stale, Duration::from_secs(2 * 86400));
        let fresh = store.tmp_dir().join("fresh");
        std::fs::write(&fresh, b"x").unwrap();
        store.sweep_transient();
        assert!(!stale.exists());
        assert!(fresh.exists());
        let present = put(&store, "0/p", 8, Duration::ZERO);
        assert!(store.quarantine_entry("0/p").unwrap());
        assert!(!present.exists());
        assert!(store.quarantined_dir().join("0/p").exists());
        assert!(!store.quarantine_entry("0/p").unwrap());
        assert!(store.quarantine_entry("../p").is_err());
    }

    #[tokio::test]
    async fn a_failed_read_keeps_the_entry_and_discard_drops_it() {
        let dir = tempdir("read-error");
        let store = cache(&dir, u64::MAX);
        // A directory where the file belongs: the read fails with an error
        // other than NotFound, as a transient I/O error would.
        let unreadable = store.path("0/k").unwrap();
        std::fs::create_dir_all(&unreadable).unwrap();
        assert!(store.read_hit("0/k").await.is_none());
        assert!(unreadable.is_dir());
        // An entry that keeps failing is unreadable for good and goes, so a
        // refetch can land in its place.
        for _ in 1..READ_FAILURES_BEFORE_EVICTION {
            assert!(store.read_hit("0/k").await.is_none());
        }
        assert!(!unreadable.exists());

        put(&store, "0/bad", 4, Duration::ZERO);
        let supply = Supply::<String>::new(store.clone(), MEM);
        let key = "bad".to_string();
        assert!(supply.get_local(&key, "0/bad").await.unwrap().is_some());
        supply.discard(&key, "0/bad");
        assert!(!store.path("0/bad").unwrap().exists());
        assert!(supply.get_local(&key, "0/bad").await.unwrap().is_none());
    }

    const MEM: usize = 64 << 20;

    fn no_verify(_: &[u8]) -> Result<()> {
        Ok(())
    }

    #[tokio::test]
    async fn verification_failure_releases_key() {
        let dir = tempdir("verify-release");
        let supply = Supply::<String>::new(cache(&dir, u64::MAX), MEM);
        let key = "k".to_string();
        let result = supply
            .get(
                &key,
                "0/k",
                || async { Ok(Some(vec![1])) },
                |_| anyhow::bail!("rejected body"),
            )
            .await;
        assert!(result.err().unwrap().to_string().contains("rejected body"));
        assert_eq!(supply.locks_len(), 0);
    }

    /// A body that cannot be landed is still served, releases its key and
    /// is not remembered, so the next request fetches it again.
    #[tokio::test]
    async fn landing_failure_serves_releases_key_and_forgets() {
        let dir = tempdir("land-release");
        let store = cache(&dir, u64::MAX);
        // A file where the target's parent directory belongs makes landing fail.
        std::fs::write(store.path("blocked").unwrap(), b"file").unwrap();
        let supply = Supply::<String>::new(store, MEM);
        let fetches = AtomicUsize::new(0);
        for _ in 0..2 {
            let result = supply
                .get(
                    &"k".to_string(),
                    "blocked/k",
                    || async {
                        fetches.fetch_add(1, Ordering::SeqCst);
                        Ok(Some(vec![1]))
                    },
                    no_verify,
                )
                .await;
            assert!(matches!(result, Ok(Served::Hit(_, Source::Upstream))));
            assert_eq!(supply.locks_len(), 0);
            supply.landed().await;
            assert!(!supply.remembers(&"k".to_string()));
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn cancellation_releases_key() {
        let dir = tempdir("cancel-release");
        let supply = Supply::<String>::new(cache(&dir, u64::MAX), MEM);
        let key = "k".to_string();
        let entered = tokio::sync::Notify::new();
        let mut get = Box::pin(supply.get(
            &key,
            "0/k",
            || async {
                entered.notify_one();
                std::future::pending().await
            },
            no_verify,
        ));
        tokio::select! {
            _ = &mut get => panic!("fetch finished"),
            _ = entered.notified() => {}
        }
        // Keep the same mutex observable across cancellation.
        let lock = supply.locks.claim(&key);
        drop(get);
        // Cancellation releases the mutex even when registry cleanup is broken.
        let mut acquired = Box::pin(lock.lock());
        assert!(futures::poll!(&mut acquired).is_ready());
        drop(acquired);
        drop(lock);
        assert_eq!(supply.locks_len(), 0);
        assert!(matches!(
            supply
                .get(&key, "0/k", || async { Ok(None) }, no_verify)
                .await
                .unwrap(),
            Served::Miss
        ));
    }

    #[tokio::test]
    async fn coalesces_concurrent_fetches_of_a_missing_object() {
        let dir = tempdir("coalesce-miss");
        let store = cache(&dir, u64::MAX);
        let supply = Supply::<String>::new(store.clone(), MEM);
        let count = AtomicUsize::new(0);
        let (entered, release) = (tokio::sync::Notify::new(), tokio::sync::Notify::new());
        let fetch = {
            let (count, entered, release) = (&count, &entered, &release);
            move || async move {
                // only the first fetch is held, so a second one fails the count instead of hanging
                if count.fetch_add(1, Ordering::SeqCst) == 0 {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(None)
            }
        };
        let mut gets = std::pin::pin!(futures::future::join_all((0..2).map(|_| async {
            supply
                .get(&"k".to_string(), "0/k", fetch, no_verify)
                .await
                .unwrap()
        })));
        // One poll queues both gets; the first then fetches until released, the second waits for the key.
        assert!(futures::poll!(&mut gets).is_pending());
        tokio::select! {
            _ = &mut gets => panic!("the gets finished while the fetch was held"),
            _ = entered.notified() => {}
        }
        release.notify_one();
        for served in gets.await {
            assert!(matches!(served, Served::Miss));
        }
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "the waiting get takes the miss"
        );
        assert_eq!(supply.locks_len(), 0);
    }

    #[tokio::test]
    async fn coalesces_concurrent_fetches() {
        let dir = tempdir("coalesce");
        let store = cache(&dir, u64::MAX);
        let supply = Supply::<String>::new(store.clone(), MEM);
        let count = AtomicUsize::new(0);
        let (entered, release) = (tokio::sync::Notify::new(), tokio::sync::Notify::new());
        let fetch = {
            let (count, entered, release) = (&count, &entered, &release);
            move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                Ok(Some(b"payload".to_vec()))
            }
        };
        let mut gets = std::pin::pin!(futures::future::join_all((0..8).map(|_| async {
            match supply
                .get(&"k".to_string(), "0/k", fetch, no_verify)
                .await
                .unwrap()
            {
                Served::Hit(body, _) => body,
                Served::Miss => panic!("miss"),
            }
        })));
        // One poll queues all eight gets; the first then fetches until released.
        assert!(futures::poll!(&mut gets).is_pending());
        tokio::select! {
            _ = &mut gets => panic!("the gets finished while the fetch was held"),
            _ = entered.notified() => {}
        }
        release.notify_one();
        for body in gets.await {
            assert_eq!(body, Bytes::from_static(b"payload"));
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(supply.locks_len(), 0);
        supply.landed().await;
        assert!(store.path("0/k").unwrap().exists());
        assert_eq!(store.usage_snapshot().entries, 1);
    }

    #[tokio::test]
    async fn miss_is_negatively_cached_and_a_bad_body_is_an_error() {
        let dir = tempdir("miss");
        let store = cache(&dir, u64::MAX);
        let supply = Supply::<String>::new(store.clone(), MEM);
        let key = "k".to_string();
        assert!(matches!(
            supply
                .get(&key, "0/k", || async { Ok(None) }, no_verify)
                .await
                .unwrap(),
            Served::Miss
        ));
        assert_eq!(store.usage().entries, 0);
        let fetched = Arc::new(AtomicUsize::new(0));
        let counter = fetched.clone();
        let again = supply
            .get(
                &key,
                "0/k",
                move || async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(Some(b"late".to_vec()))
                },
                no_verify,
            )
            .await
            .unwrap();
        assert!(matches!(again, Served::Miss));
        assert_eq!(fetched.load(Ordering::SeqCst), 0);

        let bad = "bad".to_string();
        let result = supply
            .get(
                &bad,
                "0/bad",
                || async { Ok(Some(b"garbage".to_vec())) },
                |_| anyhow::bail!("not a zip"),
            )
            .await;
        assert!(result.is_err());
        assert_eq!(store.usage().entries, 0);
        assert!(!supply.is_known_miss(&bad));
    }

    #[tokio::test]
    async fn second_get_serves_from_store_and_memory_hit_skips_the_filesystem() {
        let dir = tempdir("second");
        let store = cache(&dir, u64::MAX);
        let supply = Supply::<String>::new(store.clone(), MEM);
        let key = "k".to_string();
        let first = supply
            .get(
                &key,
                "0/k",
                || async { Ok(Some(b"body".to_vec())) },
                no_verify,
            )
            .await
            .unwrap();
        assert!(matches!(first, Served::Hit(_, Source::Upstream)));
        supply.landed().await;
        let fetched = Arc::new(AtomicUsize::new(0));
        let counter = fetched.clone();
        match supply
            .get(
                &key,
                "0/k",
                move || async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    Ok(None)
                },
                no_verify,
            )
            .await
            .unwrap()
        {
            Served::Hit(body, Source::Store) => assert_eq!(body, Bytes::from_static(b"body")),
            _ => panic!("expected store hit"),
        }
        assert_eq!(fetched.load(Ordering::SeqCst), 0);
        std::fs::remove_file(store.path("0/k").unwrap()).unwrap();
        assert!(matches!(
            supply
                .get(&key, "0/k", || async { Ok(None) }, no_verify)
                .await
                .unwrap(),
            Served::Hit(_, Source::Store)
        ));
        assert!(matches!(
            supply.get_stored("0/k").await.unwrap(),
            Served::Miss
        ));
    }

    /// The request that fetched a body is answered before the body is kept;
    /// the requests that follow meanwhile are served it without a fetch, and
    /// it enters memory only once `land` reports it kept.
    #[tokio::test]
    async fn the_client_does_not_wait_for_keeping_and_memory_follows_it() {
        let supply = Supply::<String>::memory(MEM);
        let key = "k".to_string();
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<Outcome>>();
        let fetches = AtomicUsize::new(0);
        let fetch = || async {
            fetches.fetch_add(1, Ordering::SeqCst);
            Ok(Some(b"body".to_vec()))
        };
        let served = supply
            .get_into(&key, "0/k", fetch, no_verify, move |_| async move {
                rx.await.unwrap()
            })
            .await
            .unwrap();
        assert!(matches!(served, Served::Hit(_, Source::Upstream)));
        assert!(!supply.remembers(&key), "not remembered while being kept");
        match supply
            .get_into(&key, "0/k", fetch, no_verify, |_| async {
                panic!("a follower keeps nothing")
            })
            .await
            .unwrap()
        {
            Served::Hit(body, Source::Upstream) => assert_eq!(body, Bytes::from_static(b"body")),
            _ => panic!("expected the body being kept"),
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
        tx.send(Ok(Outcome::Placed)).unwrap();
        supply.landed().await;
        assert!(supply.remembers(&key));
        assert!(matches!(
            supply
                .get_into(&key, "0/k", fetch, no_verify, |_| async {
                    panic!("a memory hit keeps nothing")
                })
                .await
                .unwrap(),
            Served::Hit(_, Source::Store)
        ));
        assert_eq!(fetches.load(Ordering::SeqCst), 1);
    }

    /// A body that conflicts with the kept one, or that `land` fails to
    /// keep, is served and never remembered.
    #[tokio::test]
    async fn a_conflicting_or_unkept_body_is_not_remembered() {
        let supply = Supply::<String>::memory(MEM);
        let fetches = AtomicUsize::new(0);
        let fetch = || async {
            fetches.fetch_add(1, Ordering::SeqCst);
            Ok(Some(b"body".to_vec()))
        };
        let conflict = crate::publication::Record::of(b"other");
        for (key, outcome) in [
            ("conflict", Ok(Outcome::Conflict(conflict))),
            ("failed", Err(anyhow::anyhow!("the ledger is down"))),
        ] {
            let key = key.to_string();
            let served = supply
                .get_into(
                    &key,
                    "0/k",
                    fetch,
                    no_verify,
                    move |_| async move { outcome },
                )
                .await
                .unwrap();
            assert!(matches!(served, Served::Hit(_, Source::Upstream)));
            supply.landed().await;
            assert!(!supply.remembers(&key), "{key}");
        }
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
    }

    /// A keeping whose slot was discarded, and a newer fetch put its own
    /// slot there, neither removes the newer slot nor remembers the
    /// discarded body; the newer keeping is the one remembered.
    #[tokio::test]
    async fn a_discarded_keeping_spares_the_newer_slot_and_is_not_remembered() {
        let supply = Supply::<String>::memory(MEM);
        let key = "k".to_string();
        let fetches = AtomicUsize::new(0);
        let fetch = || async {
            let n = fetches.fetch_add(1, Ordering::SeqCst);
            Ok(Some(if n == 0 {
                b"first".to_vec()
            } else {
                b"second".to_vec()
            }))
        };
        let (tx1, rx1) = tokio::sync::oneshot::channel::<Result<Outcome>>();
        let (tx2, rx2) = tokio::sync::oneshot::channel::<Result<Outcome>>();
        supply
            .get_into(&key, "0/k", fetch, no_verify, move |_| async move {
                rx1.await.unwrap()
            })
            .await
            .unwrap();
        supply.discard(&key, "0/k");
        supply
            .get_into(&key, "0/k", fetch, no_verify, move |_| async move {
                rx2.await.unwrap()
            })
            .await
            .unwrap();
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        tx1.send(Ok(Outcome::Placed)).unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!supply.remembers(&key), "the discarded body stays out");
        assert_eq!(
            supply.get_local(&key, "0/k").await.unwrap(),
            Some(Bytes::from_static(b"second")),
            "the newer slot stays"
        );
        tx2.send(Ok(Outcome::Placed)).unwrap();
        supply.landed().await;
        assert!(supply.remembers(&key));
        assert_eq!(
            supply.get_local(&key, "0/k").await.unwrap(),
            Some(Bytes::from_static(b"second"))
        );
    }

    /// A keeping that panics gives its slot and its share of the bounds
    /// back: the next request fetches again and keeps.
    #[tokio::test]
    async fn a_panicking_keeping_frees_its_slot() {
        let supply = Supply::<String>::memory(MEM).with_landing_limits(1, usize::MAX);
        let key = "k".to_string();
        let fetches = AtomicUsize::new(0);
        let fetch = || async {
            fetches.fetch_add(1, Ordering::SeqCst);
            Ok(Some(b"body".to_vec()))
        };
        supply
            .get_into(&key, "0/k", fetch, no_verify, |_| async {
                panic!("injected: the keeping panicked")
            })
            .await
            .unwrap();
        supply.landed().await;
        assert!(supply.get_local(&key, "0/k").await.unwrap().is_none());
        supply
            .get_into(&key, "0/k", fetch, no_verify, |_| async {
                Ok(Outcome::Placed)
            })
            .await
            .unwrap();
        supply.landed().await;
        assert_eq!(fetches.load(Ordering::SeqCst), 2);
        assert!(supply.remembers(&key));
    }

    /// Past its count or byte bound, a supply serves a fetched body without
    /// calling `land` and without remembering it, so the next request
    /// fetches it again; the bodies within the bounds are kept.
    #[tokio::test]
    async fn past_its_bounds_a_supply_serves_without_keeping() {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let lands = Arc::new(AtomicUsize::new(0));
        let land = |gate: Arc<tokio::sync::Semaphore>, lands: Arc<AtomicUsize>| {
            move |_| {
                lands.fetch_add(1, Ordering::SeqCst);
                async move {
                    let _open = gate.acquire().await;
                    Ok(Outcome::Placed)
                }
            }
        };
        let fetches = AtomicUsize::new(0);
        let fetch = || async {
            fetches.fetch_add(1, Ordering::SeqCst);
            Ok(Some(b"body".to_vec()))
        };

        let supply = Supply::<String>::memory(MEM).with_landing_limits(2, usize::MAX);
        for key in ["a", "b", "c", "c"] {
            let served = supply
                .get_into(
                    &key.to_string(),
                    "0/k",
                    fetch,
                    no_verify,
                    land(gate.clone(), lands.clone()),
                )
                .await
                .unwrap();
            assert!(matches!(served, Served::Hit(_, Source::Upstream)), "{key}");
        }
        assert_eq!(lands.load(Ordering::SeqCst), 2, "c was never kept");
        assert_eq!(fetches.load(Ordering::SeqCst), 4, "c was fetched twice");
        gate.add_permits(usize::MAX >> 4);
        supply.landed().await;
        assert!(supply.remembers(&"a".to_string()));
        assert!(supply.remembers(&"b".to_string()));
        assert!(!supply.remembers(&"c".to_string()));

        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let lands = Arc::new(AtomicUsize::new(0));
        let supply = Supply::<String>::memory(MEM).with_landing_limits(16, 6);
        for key in ["x", "y"] {
            supply
                .get_into(
                    &key.to_string(),
                    "0/k",
                    fetch,
                    no_verify,
                    land(gate.clone(), lands.clone()),
                )
                .await
                .unwrap();
        }
        assert_eq!(
            lands.load(Ordering::SeqCst),
            1,
            "y would pass the byte bound"
        );
        gate.add_permits(usize::MAX >> 4);
        supply.landed().await;
        assert!(!supply.remembers(&"y".to_string()));
    }

    /// Over the shared tier, a publication store that is full refuses the
    /// keeping; the body is still served and not remembered.
    #[tokio::test]
    async fn a_full_publication_store_serves_without_keeping() {
        let dir = tempdir("supply-store-full");
        std::fs::create_dir_all(&dir.0).unwrap();
        let published = crate::publication::PublishedStore::open(
            dir.0.clone(),
            crate::publication::ASSET_BUNDLES,
            crate::publication::MemoryLedger::shared(),
        )
        .unwrap()
        .with_queue_limits(0, u64::MAX);
        let supply = Supply::<String>::shared(published.clone(), MEM);
        let key = "v1/k".to_string();
        let served = supply
            .get(
                &key,
                "v1/k",
                || async { Ok(Some(b"body".to_vec())) },
                no_verify,
            )
            .await
            .unwrap();
        assert!(matches!(served, Served::Hit(_, Source::Upstream)));
        supply.landed().await;
        assert!(!supply.remembers(&key));
        assert!(!published.contains("v1/k"));
    }

    #[test]
    fn byte_lru_evicts_least_recently_used_within_budget() {
        let mut lru = ByteLru::<u8>::new(10);
        lru.insert(1, Bytes::from_static(&[0; 4]));
        lru.insert(2, Bytes::from_static(&[0; 4]));
        assert!(lru.get(&1).is_some());
        lru.insert(3, Bytes::from_static(&[0; 4]));
        assert!(lru.get(&2).is_none());
        assert!(lru.get(&1).is_some());
        assert!(lru.get(&3).is_some());
        assert_eq!(lru.used(), 8);
        lru.insert(1, Bytes::from_static(&[0; 11]));
        assert!(lru.get(&1).is_some());
        assert_eq!(lru.used(), 8);
    }

    /// The negative cache stays bounded: past its most entries, expired ones
    /// go first, and when all are live the map starts over.
    #[test]
    fn the_miss_cache_stays_bounded() {
        let supply = Supply::<String>::memory(MEM);
        for i in 0..MISS_MAX_ENTRIES {
            supply.remember_miss(&format!("k{i}"));
        }
        assert!(supply.is_known_miss(&"k0".to_string()));
        supply.remember_miss(&"last".to_string());
        assert_eq!(supply.memory.misses.lock().len(), 1);
        assert!(supply.is_known_miss(&"last".to_string()));
        assert!(!supply.is_known_miss(&"k0".to_string()));

        let now = Instant::now();
        for until in supply.memory.misses.lock().values_mut() {
            *until = now;
        }
        assert!(!supply.is_known_miss(&"last".to_string()), "expired");
        assert!(supply.memory.misses.lock().is_empty());
    }
}
