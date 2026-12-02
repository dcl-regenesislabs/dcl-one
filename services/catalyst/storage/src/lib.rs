//! Content-addressed blob store under `STORAGE_ROOT_FOLDER`: `<root>/contents/<shard>/<cid>`, where
//! the shard is the first four hex digits of the id's SHA-1 ([`hex_prefix`]). The same layout the
//! nginx `X-Accel-Redirect` alias serves from, so the on-disk tree is a wire contract.
//!
//! Local filesystem only: that is the only backend production ever ran.
//!
//! Locally generated snapshots (`content::snapshot_gen`) are content-addressed
//! and stored beside the other blobs. Peer snapshots use temporary staging files.
//!
//! Several processes may share one root. Staging names carry a random token per [`Storage`]
//! ([`Storage::staging_path`]), and the staging sweep runs as the leased job
//! [`STAGING_SWEEP_JOB`], never when a store opens.
//!
//! One guard: the store owns the moderation projection ([`Denylist`]) and every read that
//! hands out bytes answers a listed hash as a miss ([`Storage`]), so the routes that serve the ONE
//! store by hash (the content server, the worlds nest, the builder, the camera reel, the community
//! thumbnails, the profile images) cannot forget it; `cross_tests::served_routes_tests` walks their router
//! tables and proves it.

// The crates this one builds on, under their module names (AGENTS.md).
#[cfg(test)]
pub(crate) use catalyst_db as db;
#[cfg(test)]
pub(crate) use catalyst_shared as shared;
pub(crate) use dcl_auth as auth;

mod content;
const COPY_FALLBACKS: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "storage_store_file_copy_fallbacks",
    "Files copied when the storage hard link could not be used.",
    Some(dcl_metrics::Unit::Count),
    &[],
);
const SPOOL_CLEANUP_FAILURES: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "multipart_upload_cleanup_failures",
    "Upload spool directories that could not be removed.",
    Some(dcl_metrics::Unit::Count),
    &["route"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    COPY_FALLBACKS.descriptor,
    SPOOL_CLEANUP_FAILURES.descriptor,
    gc::LOCK_WRITER_TIMEOUTS.descriptor,
];

mod denylist;
mod file_ids;
pub mod gc;
pub mod upload_spool;

use content::set_times_to_now;
pub use content::{CheckedContent, FileInfo, OpenedContent, Storage, store_file_copy_fallbacks};
pub use denylist::Denylist;
pub use file_ids::FileIds;

use crate::auth::is_canonical_cid;
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tracing::warn;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("blob authority read failed: {0}")]
    Authority(#[from] sqlx::Error),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("path traversal detected: file id {0:?} would escape the storage root")]
    PathTraversal(String),

    #[error("invalid content id {0:?}: must be a canonical CIDv0 or CIDv1")]
    InvalidId(String),
}

pub fn hex_prefix(id: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(id.as_bytes());
    let digest = hasher.finalize();
    format!("{:02x}{:02x}", digest[0], digest[1])
}

/// Resolves an id to its canonical path WITHOUT touching the filesystem: a resolve that created the
/// shard would HEAL a destroyed one before every probe, so the damage would answer as an ordinary
/// miss for every id in that shard. [`ensure_file_path`] is the write-only variant that also creates
/// the parent.
pub fn resolve_file_path(root: &Path, id: &str) -> Result<PathBuf, StorageError> {
    if !is_canonical_cid(id) {
        return Err(StorageError::InvalidId(id.to_string()));
    }

    let prefix = hex_prefix(id);
    let dir = root.join(&prefix);
    let file_path = dir.join(id);

    let normalized = file_path.components().fold(PathBuf::new(), |mut acc, c| {
        match c {
            std::path::Component::ParentDir => {
                acc.pop();
            }
            other => acc.push(other),
        }
        acc
    });

    if !normalized.starts_with(root) {
        return Err(StorageError::PathTraversal(id.to_owned()));
    }

    Ok(file_path)
}

/// WRITE paths only -- see [`resolve_file_path`] for why reads must not create anything.
///
/// The shard is recorded in `known` the moment its existence is proven, which is what lets a later
/// disappearance be classified as damage rather than as "nothing was ever stored here".
pub(crate) async fn ensure_file_path(
    root: &Path,
    id: &str,
    known: &KnownShards,
) -> Result<PathBuf, StorageError> {
    let file_path = resolve_file_path(root, id)?;

    if let Some(dir) = file_path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    known.remember_parent(&file_path);

    Ok(file_path)
}

/// The shard directories this instance has created or observed intact.
///
/// Shard names are the first four hex digits of the id's SHA-1 ([`hex_prefix`]), so the key space is
/// the 65,536 values of a `u16` and the set is a fixed 8 KiB bitmap: no allocation, no cap, and none
/// of upstream's `MAX_TRACKED_DIRECTORIES` + FIFO eviction, which it needs only because its flat mode
/// lets ids nest arbitrarily.
///
/// APPEND-ONLY. An observation is evidence about the past and nothing later makes it untrue.
/// Consuming that evidence to report the damage derived from it would make the FIRST read of a
/// destroyed shard fault and every read after it answer "absent" over an unchanged disk -- the silent
/// data-loss report this unit exists to refuse. The report instead lasts exactly as long as the
/// damage, and the store that recreates the shard ends it. Nothing here is a mkdir-skip cache
/// ([`ensure_file_path`] creates the tree unconditionally), so no write path depends on an entry
/// being droppable.
///
/// Concurrency: a plain array of `AtomicU64`, deliberately not a `Mutex<HashSet<_>>`. The storage
/// struct is shared across tasks behind an `Arc` and every read consults this set, so a lock would
/// put a contended critical section on the hot path and would be one more thing that must never be
/// held across an `.await`. `Relaxed` is sufficient because the bits are independent and publish no
/// other memory: a stale load can only produce a MISS where a fault was possible, never a fault where
/// the truth is a miss.
#[derive(Debug)]
pub(crate) struct KnownShards {
    /// Observed BY CONSTRUCTION: `new()` is called on a root this process has just created, so a read
    /// that finds it gone is looking at a destroyed tree rather than at a node that never held
    /// anything. Kept out of the bitmap, which only has room for 4-hex slots.
    root: PathBuf,
    words: [AtomicU64; 1024],
}

impl KnownShards {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            words: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// `None` if the final component is not a name [`hex_prefix`] can produce -- an unshardable path
    /// is never remembered, so it degrades to the conservative answer (a miss) rather than to a bogus
    /// fault.
    ///
    /// LOWERCASE ONLY, because that is the whole alphabet `hex_prefix` emits: a foreign `F049`
    /// restored from a case-preserving volume is a directory no id resolves into, and folding it onto
    /// `f049`'s slot would have it vouch for a shard nothing was ever stored in -- manufacturing
    /// damage for a read of an id that is merely absent.
    fn slot(dir: &Path) -> Option<(usize, u64)> {
        let name = dir.file_name()?.to_str()?;
        let canonical_hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        if name.len() != 4 || !name.bytes().all(canonical_hex) {
            return None;
        }
        let index = usize::from_str_radix(name, 16).ok()?;
        Some((index / 64, 1u64 << (index % 64)))
    }

    /// Shard names are the only ones an id can resolve into, and so the only ones whose damage costs
    /// the store a reachable id.
    pub(crate) fn names_a_shard(dir: &Path) -> bool {
        Self::slot(dir).is_some()
    }

    /// Opening a shard, statting through one or listing one all prove the same thing, so every path
    /// that learns it goes through here.
    pub(crate) fn remember(&self, dir: &Path) {
        if let Some((word, bit)) = Self::slot(dir) {
            self.words[word].fetch_or(bit, Ordering::Relaxed);
        }
    }

    pub(crate) fn remember_parent(&self, file_path: &Path) {
        if let Some(dir) = file_path.parent() {
            self.remember(dir);
        }
    }

    pub(crate) fn contains(&self, dir: &Path) -> bool {
        Self::slot(dir)
            .is_some_and(|(word, bit)| self.words[word].load(Ordering::Relaxed) & bit != 0)
    }

    pub(crate) fn parent_known(&self, file_path: &Path) -> bool {
        file_path.parent().is_some_and(|dir| self.contains(dir))
    }
}

/// Miss only when the file provably cannot exist; every other stat error is a fault.
pub(crate) async fn stat_for_read(
    known: &KnownShards,
    path: &Path,
) -> Result<Option<std::fs::Metadata>, StorageError> {
    match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => {
            known.remember_parent(path);
            Ok(Some(meta))
        }
        Ok(_) => {
            known.remember_parent(path);
            warn!(path = %path.display(), "storage path is not a regular file");
            Err(StorageError::Io(std::io::Error::other(
                "storage path is not a regular file",
            )))
        }
        Err(e) if is_provably_absent(&e) => classify_absence(known, path, e).await,
        Err(e) => Err(e.into()),
    }
}

fn is_provably_absent(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::NotFound {
        return true;
    }
    #[cfg(unix)]
    {
        matches!(
            e.raw_os_error(),
            Some(libc::ENOTDIR) | Some(libc::ENAMETOOLONG)
        )
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Opens a file for reading under the SAME miss-vs-fault decision as [`stat_for_read`].
///
/// One decision, not two: a caller that stats and then opens has to invent an answer for an `ENOENT`
/// the stat said could not happen, and the available answer is `Ok(None)` -- reporting a file that
/// vanished between the two syscalls as provable absence. Opening first and `fstat`-ing the
/// descriptor also removes the TOCTOU window: the metadata describes the file the caller will read.
///
/// `O_NONBLOCK` because `open(2)` O_RDONLY on a FIFO with no writer blocks until one shows up, and
/// tokio runs it on the blocking pool: without the flag every request for such an id burned a pool
/// thread and the runtime could not shut down.
pub(crate) async fn open_for_read(
    known: &KnownShards,
    path: &Path,
) -> Result<Option<(tokio::fs::File, std::fs::Metadata)>, StorageError> {
    let mut opts = tokio::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NONBLOCK);

    match opts.open(path).await {
        Ok(file) => {
            let meta = file.metadata().await?;
            known.remember_parent(path);
            if !meta.is_file() {
                warn!(path = %path.display(), "storage path is not a regular file");
                return Err(StorageError::Io(std::io::Error::other(
                    "storage path is not a regular file",
                )));
            }
            Ok(Some((file, meta)))
        }
        Err(e) if is_provably_absent(&e) => classify_absence(known, path, e).await.map(|_| None),
        Err(e) => Err(e.into()),
    }
}

/// Decides whether a file that is not there is an ordinary miss or a damaged store.
///
/// Costs one syscall, and only after a stat has already failed -- hits, the hot path, are untouched.
/// A second is spent only when the shard itself is missing, the branch that has to tell "nothing was
/// ever stored here" from "the tree was destroyed".
///
/// The answer is DERIVED from the tree on every call, never from a report already made, so the same
/// damaged id answers the same way on the first read, the tenth, and to sixteen readers at once.
async fn classify_absence(
    known: &KnownShards,
    path: &Path,
    err: std::io::Error,
) -> Result<Option<std::fs::Metadata>, StorageError> {
    let Some(dir) = path.parent() else {
        return Ok(None);
    };

    match tokio::fs::metadata(dir).await {
        Ok(meta) if meta.is_dir() => {
            known.remember(dir);
            Ok(None)
        }
        Ok(_) => {
            warn!(path = %path.display(), "refusing to report absence: the shard path is not a directory");
            Err(err.into())
        }
        Err(probe) if probe.kind() == std::io::ErrorKind::NotFound => {
            if known.parent_known(path) {
                warn!(path = %path.display(), "refusing to report absence: the shard directory was removed underneath us");
                return Err(err.into());
            }
            match tokio::fs::metadata(known.root()).await {
                Ok(meta) if meta.is_dir() => Ok(None),
                _ => {
                    warn!(root = %known.root().display(), "refusing to report absence: the storage root is gone");
                    Err(err.into())
                }
            }
        }
        Err(_) => {
            warn!(path = %path.display(), "refusing to report absence: the shard directory could not be read");
            Err(err.into())
        }
    }
}

/// Suffix of a staging file: a write in progress, never addressable content (no canonical id
/// contains a `.`, so enumeration filters these out by the same rule that rejects any other junk).
pub(crate) const STAGING_SUFFIX: &str = ".tmp";

/// How old a staging file must be before the sweep ([`Storage::sweep_stale_staging`]) treats it
/// as an orphan.
///
/// A staging name says nothing about whether its writer is alive (its token is random and the
/// writer may run on another host sharing the store), so age is the discriminator. Unlinking a
/// live writer's staging file fails its store at the rename with `ENOENT`, and on a network file
/// system it can also fail a reader holding the file open. The threshold clears any plausible
/// single-file write (a multi-GB asset onto a slow disk) and matches upstream's `ONE_HOUR_IN_MS`;
/// a file kept open longer than that is kept young by its holder ([`StagingGuard::keep_fresh`]).
///
/// The sweep also backstops what [`create_staging_file`]'s hand-off cannot cover: a cancellation
/// during runtime shutdown, where the task owning the guard may never be polled again, leaves
/// residue that only a later sweep reclaims.
pub(crate) const STAGING_ORPHAN_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The leased job that runs [`Storage::sweep_stale_staging`]: one process per store walks it.
pub const STAGING_SWEEP_JOB: &str = "storage-staging-sweep";

/// Pause between two sweeps. Orphans come only from crashed or cancelled writers, and a sweep
/// lists every shard directory, which a network file system bills per metadata operation.
pub const STAGING_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// How often [`StagingGuard::keep_fresh`] sets its file's modified time to now: well inside
/// [`STAGING_ORPHAN_AGE`], so a late or slow refresh still lands before the sweep would act.
const STAGING_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Names one [`Storage`]'s staging files `<base>.<token>.<seq>.tmp`. The token is random per
/// instance, so processes sharing a store never pick the same name, even when every one of them
/// runs as PID 1 and their counters agree.
#[derive(Debug)]
pub(crate) struct StagingNames {
    token: String,
    seq: AtomicU64,
}

impl StagingNames {
    pub(crate) fn new() -> Self {
        Self {
            token: uuid::Uuid::new_v4().simple().to_string(),
            seq: AtomicU64::new(0),
        }
    }

    /// A fresh staging path beside `final_path`; `fallback_stem` stands in for a final path
    /// without a UTF-8 file name.
    pub(crate) fn next(&self, final_path: &Path, fallback_stem: &str) -> PathBuf {
        let base = final_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(fallback_stem);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        final_path.with_file_name(format!("{base}.{}.{seq}{STAGING_SUFFIX}", self.token))
    }
}

/// Unlinks a staging file unless the write committed.
///
/// Every escape from `store()` has to remove it, and only the `write_all` error path used to: a
/// `sync_all` or `rename` failure leaked it, and so did the whole future being DROPPED -- axum drops
/// a handler's future the moment the client disconnects. Nothing else reaps them, so a leaked
/// staging file lived forever and enumeration then offered it as an id.
pub struct StagingGuard {
    path: PathBuf,
    armed: bool,
    refresh: Option<tokio::task::AbortHandle>,
}

impl StagingGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            armed: true,
            refresh: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The rename committed the bytes, so there is no staging file left to remove.
    pub fn disarm(&mut self) {
        self.armed = false;
    }

    /// Keeps the staging file younger than [`STAGING_ORPHAN_AGE`] for as long as this guard lives,
    /// so the sweep leaves it: for a file held open after its write, which no longer updates its
    /// modified time (the peer-snapshot spool, read for as long as its pass runs). Calling it again
    /// replaces the refresher rather than adding one.
    pub fn keep_fresh(&mut self) {
        if let Some(previous) = self.refresh.take() {
            previous.abort();
        }
        let path = self.path.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::time::sleep(STAGING_REFRESH_INTERVAL).await;
                let path = path.clone();
                let refreshed = tokio::task::spawn_blocking(move || set_times_to_now(&path)).await;
                if let Ok(Err(error)) = refreshed {
                    warn!(%error, "could not refresh a held staging file");
                }
            }
        });
        self.refresh = Some(task.abort_handle());
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if let Some(refresh) = &self.refresh {
            refresh.abort();
        }
        if !self.armed {
            return;
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Creates the staging file, handing back the open file together with the guard that owns it.
///
/// The create runs in a DETACHED task, and the guard travels THROUGH the channel, because a guard
/// held by the caller cannot cover this step: tokio's fs calls run on the blocking pool and keep
/// running after the awaiting future is dropped, so a store cancelled here went on to create the file
/// milliseconds after the only thing that could remove it was gone (a 1 ms timeout around `store()`
/// leaked its staging file every time). The oneshot either delivers both to a caller that is
/// still there or drops both -- running the guard -- so the file never exists without its guard.
pub async fn create_staging_file(
    tmp_path: PathBuf,
) -> Result<(tokio::fs::File, StagingGuard), StorageError> {
    let (tx, rx) = tokio::sync::oneshot::channel();

    tokio::spawn(async move {
        let mut opts = tokio::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.custom_flags(libc::O_NOFOLLOW);

        match opts.open(&tmp_path).await {
            Ok(file) => {
                let _ = tx.send(Ok((file, StagingGuard::new(tmp_path))));
            }
            Err(e) => {
                let _ = tx.send(Err(e));
            }
        }
    });

    match rx.await {
        Ok(Ok(opened)) => Ok(opened),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(StorageError::Io(std::io::Error::other(
            "staging file creation did not complete",
        ))),
    }
}

/// Removes staging files older than [`STAGING_ORPHAN_AGE`], left behind by writers that died
/// before their rename. See [`Storage::sweep_stale_staging`].
///
/// Best effort: every error is skipped. Costs one `readdir` per EXISTING shard -- bounded by
/// 65,536.
pub(crate) async fn sweep_stale_staging(root: &Path, kind: &str) -> usize {
    let started = std::time::Instant::now();
    let mut swept = 0usize;

    let Ok(mut shards) = tokio::fs::read_dir(root).await else {
        return 0;
    };

    while let Ok(Some(shard)) = shards.next_entry().await {
        if !matches!(shard.file_type().await, Ok(ft) if ft.is_dir()) {
            continue;
        }
        let Ok(mut entries) = tokio::fs::read_dir(shard.path()).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            if !entry
                .file_name()
                .to_string_lossy()
                .ends_with(STAGING_SUFFIX)
            {
                continue;
            }
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let old_enough = meta
                .modified()
                .ok()
                .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
                .is_some_and(|age| age >= STAGING_ORPHAN_AGE);
            if !old_enough {
                continue;
            }
            if tokio::fs::remove_file(entry.path()).await.is_ok() {
                swept += 1;
            }
        }
    }

    if swept > 0 {
        warn!(
            kind,
            root = %root.display(),
            swept,
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "removed orphaned staging files"
        );
    }
    swept
}

/// Staging files left in `shard_dir` once every task of this runtime has finished.
///
/// Cleanup is eventually-consistent: the guard rides back through a oneshot owned by a detached task,
/// so the unlink lands when that task completes, not when the caller is cancelled. Sampling before
/// then reads a race and would be flaky in both directions.
#[cfg(test)]
pub(crate) async fn wait_for_staging_cleanup(shard_dir: &Path) -> Vec<String> {
    let tasks = tokio::runtime::Handle::current().metrics();
    assert!(
        catalyst_shared::test_wait::until(async || tasks.num_alive_tasks() == 0).await,
        "the detached staging tasks never finished"
    );
    let mut leaked = Vec::new();
    if let Ok(mut entries) = tokio::fs::read_dir(shard_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(STAGING_SUFFIX) {
                leaked.push(name);
            }
        }
    }
    leaked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_prefix_matches_typescript() {
        assert_eq!(
            hex_prefix("QmcoQSrVoi8CKSwiRyJ3MPYyN1AUiLjHiAtYCUGoBr8JM4"),
            "f049"
        );
        assert_eq!(
            hex_prefix("bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa"),
            "f049"
        );
    }

    #[test]
    fn path_traversal_is_blocked() {
        let root = PathBuf::from("/tmp/storage");
        assert!(matches!(
            resolve_file_path(&root, "../../../etc/passwd"),
            Err(StorageError::InvalidId(_))
        ));
    }

    #[test]
    fn canonical_id_accepts_valid_cidv0_and_cidv1() {
        assert!(is_canonical_cid(
            "QmcoQSrVoi8CKSwiRyJ3MPYyN1AUiLjHiAtYCUGoBr8JM4"
        ));
        assert!(is_canonical_cid(
            "QmaozNR7DZHQK1ZcU9p7QdrshMvXqWK6gpu5rmrkPdT3L4"
        ));
        assert!(is_canonical_cid(
            "bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa"
        ));
        assert!(is_canonical_cid(
            "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e"
        ));
    }

    #[test]
    fn canonical_id_rejects_junk() {
        assert!(!is_canonical_cid("foo/bar"));
        assert!(!is_canonical_cid("../etc/passwd"));
        assert!(!is_canonical_cid("Qm\0evil"));
        assert!(!is_canonical_cid(&format!("Qm{}", "0".repeat(44))));
        assert!(!is_canonical_cid(""));
        assert!(!is_canonical_cid(&format!("ba{}", "a".repeat(200))));
        assert!(!is_canonical_cid("foo\\bar"));
        assert!(!is_canonical_cid("QmcoQSrVoi8C"));
        assert!(!is_canonical_cid(
            "BAFKREIE4EISVKZYJUQRCENDYDK6VIKQS2VCO5LMIB4NLZSXTJZOFIQY2PA"
        ));
    }

    #[test]
    fn known_shards_record_one_shard_and_keep_it() {
        let known = KnownShards::new(PathBuf::from("/root"));
        let a = PathBuf::from("/root/f049/id-a");
        let b = PathBuf::from("/root/0ac7/id-b");

        known.remember_parent(&a);
        assert!(known.parent_known(&a));
        assert!(
            !known.parent_known(&b),
            "a neighbouring shard is not implied by this one"
        );

        known.remember_parent(&b);
        assert!(
            known.parent_known(&a) && known.parent_known(&b),
            "nothing an observation records is ever taken back"
        );
    }

    #[test]
    fn known_shards_ignores_unshardable_paths() {
        let known = KnownShards::new(PathBuf::from("/root"));
        let odd = PathBuf::from("/root/not-a-shard/id");
        known.remember_parent(&odd);
        assert!(
            !known.parent_known(&odd),
            "a non-4-hex parent is never remembered, so it can never manufacture a fault"
        );

        let shouted = PathBuf::from("/root/F049/id");
        known.remember_parent(&shouted);
        assert!(!known.parent_known(&shouted));
        assert!(
            !known.parent_known(&PathBuf::from("/root/f049/id")),
            "and it must not vouch for the shard whose name it folds onto"
        );
        assert!(!KnownShards::names_a_shard(Path::new("/root/F049")));
        assert!(KnownShards::names_a_shard(Path::new("/root/f049")));
    }

    #[tokio::test]
    async fn staging_guard_removes_the_file_unless_disarmed() {
        let dir = std::env::temp_dir().join(format!("catalyst-guard-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();

        let dropped = dir.join("dropped.tmp");
        tokio::fs::write(&dropped, b"x").await.unwrap();
        drop(StagingGuard::new(dropped.clone()));
        assert!(!dropped.exists(), "an armed guard unlinks on drop");

        let committed = dir.join("committed.tmp");
        tokio::fs::write(&committed, b"x").await.unwrap();
        let mut guard = StagingGuard::new(committed.clone());
        guard.disarm();
        drop(guard);
        assert!(
            committed.exists(),
            "a disarmed guard leaves the committed file alone"
        );

        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn sweep_removes_old_staging_files_but_not_fresh_ones() {
        let root = std::env::temp_dir().join(format!("catalyst-sweep-{}", std::process::id()));
        let shard = root.join("f049");
        tokio::fs::create_dir_all(&shard).await.unwrap();

        let stale = shard.join("some-id.999.0.tmp");
        let fresh = shard.join("some-id.999.1.tmp");
        let content = shard.join("bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa");
        for p in [&stale, &fresh, &content] {
            tokio::fs::write(p, b"x").await.unwrap();
        }

        let old =
            std::time::SystemTime::now() - STAGING_ORPHAN_AGE - std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();

        assert_eq!(sweep_stale_staging(&root, "test").await, 1);
        assert!(!stale.exists(), "an orphan past the threshold is removed");
        assert!(
            fresh.exists(),
            "a staging file young enough to be a live write from another process is kept"
        );
        assert!(content.exists(), "real content is never touched");

        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    /// A staging file held open past its write (the peer-snapshot spool) outlives the orphan age
    /// while its guard lives, so another process's sweep leaves it; once dropped, it is removed.
    #[tokio::test(start_paused = true)]
    async fn a_held_staging_file_stays_young_until_its_guard_drops() {
        let root =
            std::env::temp_dir().join(format!("catalyst-held-{}", uuid::Uuid::new_v4().simple()));
        let storage = Storage::from_config(&root).await.unwrap();
        let blob = resolve_file_path(
            storage.root(),
            "QmcoQSrVoi8CKSwiRyJ3MPYyN1AUiLjHiAtYCUGoBr8JM4",
        )
        .unwrap();
        tokio::fs::create_dir_all(blob.parent().unwrap())
            .await
            .unwrap();
        let (file, mut guard) = create_staging_file(storage.staging_path(&blob, "held"))
            .await
            .unwrap();
        drop(file);
        let tasks = tokio::runtime::Handle::current().metrics();
        let alive_after_yields = async || {
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            tasks.num_alive_tasks()
        };
        assert_eq!(alive_after_yields().await, 0);
        guard.keep_fresh();
        guard.keep_fresh();
        assert_eq!(
            alive_after_yields().await,
            1,
            "a second call replaces the refresher"
        );
        let path = guard.path().to_path_buf();
        let aged = || {
            std::fs::metadata(&path)
                .unwrap()
                .modified()
                .unwrap()
                .elapsed()
                .unwrap_or_default()
                >= STAGING_ORPHAN_AGE
        };
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - 2 * STAGING_ORPHAN_AGE)
            .unwrap();
        assert!(aged());

        // Let the refresher start its wait before the clock moves past it.
        tokio::task::yield_now().await;
        tokio::time::advance(STAGING_REFRESH_INTERVAL).await;
        for _ in 0..500 {
            tokio::task::yield_now().await;
            if !aged() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!aged(), "the holder refreshed it");
        assert_eq!(storage.sweep_stale_staging().await, 0);
        assert!(path.exists());

        drop(guard);
        assert!(!path.exists(), "the guard still removes it");
        assert_eq!(alive_after_yields().await, 0, "and stops its refresher");

        let _ = tokio::fs::remove_dir_all(&root).await;
    }
}
