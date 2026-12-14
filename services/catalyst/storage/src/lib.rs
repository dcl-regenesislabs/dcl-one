//! Content-addressed blob store under `STORAGE_ROOT_FOLDER`: `<root>/contents/<shard>/<cid>`, where
//! the shard is the first four hex digits of the id's SHA-1 ([`hex_prefix`]). The same layout the
//! nginx `X-Accel-Redirect` alias serves from, so the on-disk tree is a wire contract.
//!
//! Local filesystem only: that is the only backend production ever ran.
//!
//! The trees and the upload scratch root can also be bound one by one ([`StorageLayout`],
//! [`Storage::from_layout`]); the [`namespace`] registry declares every file namespace of the node.
//!
//! Locally generated snapshots (`content::snapshot_gen`) are content-addressed
//! and stored beside the other blobs. Peer snapshot downloads, like upload spools and Builder item
//! videos, are local work their owner holds a claim on ([`upload_spool::ScratchClaim`]).
//!
//! Several processes may share one root. Staging names carry a random token per [`Storage`]
//! ([`Storage::staging_path`]), each writer locks an owner file beside its staging file before
//! the staging file exists ([`StagingGuard`]), and the staging sweep runs as the leased job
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
    gc::handoff::STREAM_PIN_LAPSES.descriptor,
    gc::handoff::BODY_CUTS.descriptor,
];

mod denylist;
mod file_ids;
pub mod gc;
pub mod namespace;
pub mod upload_spool;

pub use content::{
    CheckedContent, FileInfo, OpenedContent, Restored, SetAside, Storage, store_file_copy_fallbacks,
};
pub use denylist::Denylist;
pub use file_ids::FileIds;
pub use namespace::{Namespace, StorageLayout, TreeBinding};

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

    /// A blob already stored whose modified time could not be set to now: the store neither kept
    /// nor replaced it, and a later try may succeed. Routes answer 503 with
    /// `Retry-After: `[`REFRESH_RETRY_AFTER_SECS`].
    #[error("a stored blob's age was not restarted, so it was not stored again: {0}")]
    NotRefreshed(std::io::Error),

    #[error("path traversal detected: file id {0:?} would escape the storage root")]
    PathTraversal(String),

    #[error("invalid content id {0:?}: must be a canonical CIDv0 or CIDv1")]
    InvalidId(String),
}

/// The `Retry-After` (seconds) of a store refused with [`StorageError::NotRefreshed`].
pub const REFRESH_RETRY_AFTER_SECS: u64 = 5;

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

/// Miss only when the file provably cannot exist; every other error is a fault.
///
/// Opens the file and reads the descriptor's metadata rather than statting the path: on a tree
/// several hosts share over NFS, a client can answer a `stat` from its attribute cache after
/// another host removed the file, while an open revalidates with the server. Every existence or
/// age check that decides a reference or an unlink goes through here or [`open_for_read`].
pub(crate) async fn stat_for_read(
    known: &KnownShards,
    path: &Path,
) -> Result<Option<std::fs::Metadata>, StorageError> {
    Ok(open_for_read(known, path).await?.map(|(_, meta)| meta))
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

/// Opens a file for reading: a miss only when the file provably cannot exist.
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
/// Costs one syscall, and only after an open has already failed -- hits, the hot path, are untouched.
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

/// Suffix of the owner file beside every staging file this version makes: `<stem>.own` owns
/// `<stem>.tmp`. Not a canonical id either, so enumeration and the collector skip it.
pub const STAGING_OWNER_SUFFIX: &str = ".own";

/// How old an owner file must be before the sweep ([`Storage::sweep_stale_staging`]) tries its
/// lock: a second condition that spares young entries a lock attempt, never a substitute for the
/// lock. A live writer keeps its staging file however long it is paused (see [`StagingGuard`]).
pub(crate) const STAGING_ORPHAN_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The leased job that runs [`Storage::sweep_stale_staging`]: one process per store walks it.
pub const STAGING_SWEEP_JOB: &str = "storage-staging-sweep";

/// Pause between two sweeps. Orphans come only from crashed or cancelled writers, and a sweep
/// lists every shard directory, which a network file system bills per metadata operation.
pub const STAGING_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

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

/// The stem `<cid>.<token>.<seq>` of `name` with `suffix` stripped, only when
/// [`StagingNames::next`] makes exactly that name in a shard directory named `shard`: a canonical
/// id that shard holds, a 32-digit lowercase hex token and a decimal sequence without leading
/// zeros. Any other name, a legacy one included, is not this protocol's to claim or sweep.
fn generated_stem<'a>(shard: &str, name: &'a str, suffix: &str) -> Option<&'a str> {
    let stem = name.strip_suffix(suffix)?;
    let mut parts = stem.split('.');
    let (base, token, seq) = (parts.next()?, parts.next()?, parts.next()?);
    let token_ok = token.len() == 32
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let seq_ok = seq.parse::<u64>().is_ok_and(|n| n.to_string() == seq);
    (parts.next().is_none()
        && token_ok
        && seq_ok
        && is_canonical_cid(base)
        && hex_prefix(base) == shard)
        .then_some(stem)
}

/// The name beside `path` that shares its generated stem, `from` swapped for `to`; `None` unless
/// [`generated_stem`] recognizes `path`.
fn staging_pair(path: &Path, from: &str, to: &str) -> Option<PathBuf> {
    let shard = path.parent()?.file_name()?.to_str()?;
    let stem = generated_stem(shard, path.file_name()?.to_str()?, from)?;
    Some(path.with_file_name(format!("{stem}{to}")))
}

/// The owner file of the staging file at `staging`, `None` for a name [`StagingNames`] does not
/// make.
fn staging_owner(staging: &Path) -> Option<PathBuf> {
    staging_pair(staging, STAGING_SUFFIX, STAGING_OWNER_SUFFIX)
}

/// The staging file the owner file at `owner` owns, `None` for a name [`StagingNames`] does not
/// make.
fn owned_staging(owner: &Path) -> Option<PathBuf> {
    staging_pair(owner, STAGING_OWNER_SUFFIX, STAGING_SUFFIX)
}

/// The steps of [`claim_staging`] and of the publications built on it, in order, after which a
/// test may act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StagingStep {
    /// The owner file exists, its lock not yet taken; no staging file.
    OwnerCreated,
    /// The lock is taken and proven on the linked owner file; no staging file yet.
    Locked,
    /// The staging file exists under its name with its bytes, not yet synced.
    Exposed,
    /// The staging file is synced; the link or rename that publishes it comes next.
    Synced,
}

/// What a publication runs at each [`StagingStep`]; nothing outside tests.
pub(crate) type StagingHook = std::sync::Arc<dyn Fn(StagingStep) + Send + Sync>;

pub(crate) fn no_staging_hook() -> StagingHook {
    std::sync::Arc::new(|_| {})
}

/// One writer's staging file and the owner file that claims it.
///
/// # Protocol
///
/// The writer creates `<stem>.own` (`O_CREAT | O_EXCL`, never through a link), takes an
/// exclusive advisory lock on it (`flock`), and proves the locked file is still the one at that
/// name before it creates, links or copies anything to `<stem>.tmp`. It holds the lock through
/// the write, the sync and the rename that publishes the file, then removes the staging name it
/// made, then the owner file, and only then lets the lock go. A writer that dies releases its
/// lock with its process. A claim a sweep took or removed while the writer paused before locking
/// fails before any staging file exists.
///
/// The sweep ([`Storage::sweep_stale_staging`]) acts only on an owner file whose lock it takes
/// itself and finds still linked, and holds that lock through its last unlink: the staging file
/// first, then the owner. A held lock, a staging file without an owner file (a writer from
/// before this protocol, or anything else), an entry of the wrong type and every error keep the
/// entry. Age is only a second condition.
///
/// Both sides act only on the exact names [`StagingNames`] makes in the shard of their id
/// ([`generated_stem`]): a claim of any other name fails before it creates anything, and the
/// sweep keeps every other `.own` or `.tmp` entry, however old and whether or not it is locked.
///
/// The lock lives on the owner file, never on the staged bytes: `store_file` hard-links a source
/// that is often a locked [`upload_spool::ScratchClaim`] file, so the staging name and the claim
/// share one inode, and a second exclusive lock there would contend with the source's owner.
///
/// # Filesystem assumptions
///
/// `O_EXCL` create, `flock` released on process exit, `rename(2)` within a directory and
/// `fstat`/`lstat` inode identity. These hold where every writer and sweeper of a tree share one
/// kernel. On a tree several hosts share over a network filesystem the lock is that
/// filesystem's (an NFS client emulates `flock` with byte-range locks the server may revoke when
/// a client's lease lapses); this crate does not prove those semantics, and a filesystem that
/// refuses the lock fails every store rather than publishing unprotected staging.
pub struct StagingGuard {
    path: PathBuf,
    owner: PathBuf,
    /// The owner file's lock; `None` only once dropped.
    lock: Option<std::fs::File>,
    /// Whether this guard made the staging file and must remove it: a name that was already
    /// taken is not its own.
    staged: bool,
}

impl StagingGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The staging file now exists and is this guard's to remove.
    fn made(&mut self) {
        self.staged = true;
    }

    /// The rename committed the bytes, so there is no staging file left to remove.
    pub fn disarm(&mut self) {
        self.staged = false;
    }

    /// Lets the lock go and leaves both files, as a writer that died would.
    pub(crate) fn abandon(mut self) {
        self.lock.take();
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        let Some(lock) = self.lock.take() else {
            return;
        };
        // The staging file goes first, while the lock is held: an owner file may outlive its
        // staging file, never the reverse, so what this guard made never loses its owner.
        let staging_gone = !self.staged
            || match std::fs::remove_file(&self.path) {
                Ok(()) => true,
                Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            };
        if staging_gone && let Err(e) = std::fs::remove_file(&self.owner) {
            warn!(owner = %self.owner.display(), error = %e, "staging owner stays for the sweep");
        }
        drop(lock);
    }
}

/// Opens the owner file at `path` for reading and writing (an exclusive lock over NFS needs a
/// writable descriptor), never through a link, creating it only when `create`.
fn open_owner(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true);
    if create {
        opts.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

/// Whether `lock` is still the file at `path`: a lock on a file a sweep has since unlinked
/// protects nothing.
fn still_linked(lock: &std::fs::File, path: &Path) -> std::io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (held, named) = (lock.metadata()?, std::fs::symlink_metadata(path)?);
        Ok(held.dev() == named.dev() && held.ino() == named.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = (lock, path);
        Ok(true)
    }
}

/// Claims the staging name `staging` before anything exists under it ([`StagingGuard`]'s
/// protocol), running `after` at [`StagingStep::OwnerCreated`] and [`StagingStep::Locked`].
/// Blocking.
pub(crate) fn claim_staging(
    staging: PathBuf,
    after: &dyn Fn(StagingStep),
) -> std::io::Result<StagingGuard> {
    let Some(owner) = staging_owner(&staging) else {
        return Err(std::io::Error::other(
            "not a staging name this store generates",
        ));
    };
    // A name already taken fails the claim and is left alone: it is another writer's.
    let lock = open_owner(&owner, true)?;
    after(StagingStep::OwnerCreated);
    match lock.try_lock() {
        Ok(()) => {}
        // The sweep that holds it removes it.
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(std::io::Error::other(
                "a sweep holds the staging owner being made",
            ));
        }
        // No lock works here, so no sweep can take it either: the file is still ours to remove.
        Err(std::fs::TryLockError::Error(e)) => {
            drop(lock);
            let _ = std::fs::remove_file(&owner);
            return Err(e);
        }
    }
    // Whatever is at the name now is not ours: a sweep removed what we made.
    if !matches!(still_linked(&lock, &owner), Ok(true)) {
        return Err(std::io::Error::other(
            "a sweep removed the staging owner being made",
        ));
    }
    after(StagingStep::Locked);
    Ok(StagingGuard {
        path: staging,
        owner,
        lock: Some(lock),
        staged: false,
    })
}

/// Creates the staging file, handing back the open file together with the guard that owns it.
///
/// The claim and the create run in a DETACHED task, and the guard travels THROUGH the channel,
/// because a guard held by the caller cannot cover this step: blocking file calls keep running
/// after the awaiting future is dropped, so a store cancelled here went on to create the file
/// milliseconds after the only thing that could remove it was gone (a 1 ms timeout around
/// `store()` leaked its staging file every time). The oneshot either delivers both to a caller
/// that is still there or drops both -- running the guard -- so the file never exists without its
/// guard, and never before its owner file is locked.
pub async fn create_staging_file(
    tmp_path: PathBuf,
) -> Result<(tokio::fs::File, StagingGuard), StorageError> {
    create_staging_file_with(tmp_path, no_staging_hook()).await
}

pub(crate) async fn create_staging_file_with(
    tmp_path: PathBuf,
    after: StagingHook,
) -> Result<(tokio::fs::File, StagingGuard), StorageError> {
    let (tx, rx) = tokio::sync::oneshot::channel();

    tokio::spawn(async move {
        let made = tokio::task::spawn_blocking(move || {
            let mut guard = claim_staging(tmp_path, &*after)?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(libc::O_NOFOLLOW);
            }
            let file = opts.open(guard.path())?;
            guard.made();
            after(StagingStep::Exposed);
            Ok((tokio::fs::File::from_std(file), guard))
        })
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
        let _ = tx.send(made);
    });

    match rx.await {
        Ok(Ok(opened)) => Ok(opened),
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(StorageError::Io(std::io::Error::other(
            "staging file creation did not complete",
        ))),
    }
}

/// Removes the staging files of writers that are gone, with their owner files, and answers how
/// many. See [`StagingGuard`] for what it keeps and [`Storage::sweep_stale_staging`].
///
/// Costs one `readdir` per EXISTING shard -- bounded by 65,536 -- on the blocking pool.
pub(crate) async fn sweep_stale_staging(root: &Path, kind: &str) -> usize {
    let started = std::time::Instant::now();
    let dir = root.to_path_buf();
    let sweep = tokio::task::spawn_blocking(move || sweep_staging(&dir, STAGING_ORPHAN_AGE)).await;
    let Ok(sweep) = sweep else {
        return 0;
    };
    if sweep.swept > 0 || sweep.unowned > 0 || sweep.unknown > 0 {
        warn!(
            kind,
            root = %root.display(),
            swept = sweep.swept,
            unowned = sweep.unowned,
            unknown = sweep.unknown,
            elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "staging sweep: removed abandoned staging files, kept the unowned and unknown ones"
        );
    }
    sweep.swept
}

/// What one [`sweep_staging`] pass did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StagingSweep {
    /// Abandoned owner files removed, with their staging files.
    pub(crate) swept: usize,
    /// Staging files without an owner file, kept: a writer from before the owner protocol, live
    /// or not.
    pub(crate) unowned: usize,
    /// `.own` and `.tmp` entries whose name [`StagingNames`] does not make, kept untouched.
    pub(crate) unknown: usize,
}

/// [`sweep_stale_staging`] on the calling thread, with the owner age it waits for.
pub(crate) fn sweep_staging(root: &Path, min_age: std::time::Duration) -> StagingSweep {
    let mut sweep = StagingSweep::default();
    let Ok(shards) = std::fs::read_dir(root) else {
        return sweep;
    };
    for shard in shards {
        let Ok(shard) = shard else { continue };
        if !matches!(shard.file_type(), Ok(ft) if ft.is_dir()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(shard.path()) else {
            continue;
        };
        for entry in entries {
            let Ok(entry) = entry else { continue };
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let path = entry.path();
            if name.ends_with(STAGING_SUFFIX) {
                match staging_owner(&path) {
                    Some(owner) if is_unowned(&path, &owner) => sweep.unowned += 1,
                    Some(_) => {}
                    None => sweep.unknown += 1,
                }
            } else if name.ends_with(STAGING_OWNER_SUFFIX) {
                match owned_staging(&path) {
                    Some(staging) if reclaim(&path, &staging, min_age) => sweep.swept += 1,
                    Some(_) => {}
                    None => sweep.unknown += 1,
                }
            }
        }
    }
    sweep
}

/// Whether the staging file at `staging` is still there without an owner file: one this pass did
/// not just remove with its owner.
fn is_unowned(staging: &Path, owner: &Path) -> bool {
    matches!(std::fs::symlink_metadata(owner), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        && std::fs::symlink_metadata(staging).is_ok()
}

/// Removes `staging`, the staging file the owner file at `owner` owns, then the owner file, while
/// holding its lock; `true` once both are gone. Anything uncertain keeps both.
fn reclaim(owner: &Path, staging: &Path, min_age: std::time::Duration) -> bool {
    // Not followed: a link under an owner's name is not an owner.
    let Ok(meta) = std::fs::symlink_metadata(owner) else {
        return false;
    };
    let aged = meta
        .modified()
        .ok()
        .and_then(|m| std::time::SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age >= min_age);
    if !meta.is_file() || !aged {
        return false;
    }
    let Ok(lock) = open_owner(owner, false) else {
        return false;
    };
    // Held: its writer lives, however long it has been paused.
    if lock.try_lock().is_err() || !matches!(still_linked(&lock, owner), Ok(true)) {
        return false;
    }
    match std::fs::symlink_metadata(staging) {
        Ok(meta) if meta.is_file() => {
            if let Err(error) = std::fs::remove_file(staging) {
                warn!(staging = %staging.display(), %error, "abandoned staging file stays");
                return false;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        // Not a file this protocol makes, or unreadable: keep it and the owner that names it.
        _ => return false,
    }
    let removed = match std::fs::remove_file(owner) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            warn!(owner = %owner.display(), %error, "abandoned staging owner stays");
            false
        }
    };
    drop(lock);
    removed
}

/// Staging and owner files left in `shard_dir` once every task of this runtime has finished.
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
            if name.ends_with(STAGING_SUFFIX) || name.ends_with(STAGING_OWNER_SUFFIX) {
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

    fn staging_root(tag: &str) -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "catalyst-staging-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let shard = root.join("f049");
        std::fs::create_dir_all(&shard).unwrap();
        (root, shard)
    }

    fn age(path: &Path) {
        let old = std::time::SystemTime::now() - 2 * STAGING_ORPHAN_AGE;
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn staging_in(shard: &Path, stem: &str) -> PathBuf {
        shard.join(format!("{stem}{STAGING_SUFFIX}"))
    }

    fn owner_in(shard: &Path, stem: &str) -> PathBuf {
        shard.join(format!("{stem}{STAGING_OWNER_SUFFIX}"))
    }

    /// An id the `f049` shard of [`staging_root`] holds.
    const CID: &str = "bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa";
    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    /// The stem [`StagingNames`] makes for [`CID`] with [`TOKEN`] at `seq`.
    fn stem(seq: u64) -> String {
        format!("{CID}.{TOKEN}.{seq}")
    }

    /// Stems that look like staging but that [`StagingNames`] never makes in the `f049` shard.
    fn unknown_stems() -> Vec<String> {
        vec![
            "crashed".into(),
            "bafkreiabandoned.0123".into(),
            format!("{CID}.4242.0"),
            format!("{CID}.{TOKEN}"),
            format!("{CID}.{TOKEN}.1.2"),
            format!("{CID}.{TOKEN}.01"),
            format!("{CID}.{TOKEN}.+1"),
            format!("{CID}.{TOKEN}.-1"),
            format!("{CID}.{TOKEN}."),
            format!("{CID}.{TOKEN}.18446744073709551616"),
            // Keep the two uppercase variants distinct from each other and from
            // the sweep's valid sequences 1 through 9 on case-insensitive volumes.
            format!("{CID}.{}.10", TOKEN.to_uppercase()),
            format!("{}.{TOKEN}.11", CID.to_uppercase()),
            format!("{CID}.{}.1", &TOKEN[1..]),
            format!("{CID}.{TOKEN}0.1"),
            format!("{CID}.{}g.1", &TOKEN[1..]),
            format!("content.{TOKEN}.1"),
            format!(".{TOKEN}.1"),
            // A canonical id of another shard.
            format!("QmaozNR7DZHQK1ZcU9p7QdrshMvXqWK6gpu5rmrkPdT3L4.{TOKEN}.1"),
        ]
    }

    /// Only the exact names the generator makes are paired, both ways, and only in the shard of
    /// their id.
    #[test]
    fn only_generated_staging_names_are_recognized() {
        let shard = PathBuf::from("/store/f049");
        assert_eq!(hex_prefix(CID), "f049");
        let names = StagingNames::new();
        for _ in 0..3 {
            let staging = names.next(&shard.join(CID), "content");
            let owner = staging_owner(&staging).expect("a generated name is recognized");
            assert_eq!(owned_staging(&owner).as_deref(), Some(staging.as_path()));
        }
        assert_eq!(
            staging_owner(&staging_in(&shard, &stem(u64::MAX))),
            Some(owner_in(&shard, &stem(u64::MAX)))
        );
        for stem in unknown_stems() {
            assert_eq!(staging_owner(&staging_in(&shard, &stem)), None, "{stem}");
            assert_eq!(owned_staging(&owner_in(&shard, &stem)), None, "{stem}");
        }
        for elsewhere in ["/store/abcd", "/store/F049"] {
            let other = PathBuf::from(elsewhere);
            assert_eq!(
                staging_owner(&staging_in(&other, &stem(0))),
                None,
                "{elsewhere}"
            );
            assert_eq!(
                owned_staging(&owner_in(&other, &stem(0))),
                None,
                "{elsewhere}"
            );
        }
        assert_eq!(staging_owner(Path::new(&format!("{}.tmp", stem(0)))), None);
        assert_eq!(staging_owner(&shard.join(stem(0))), None, "no suffix");
        assert_eq!(staging_owner(&owner_in(&shard, &stem(0))), None);
        assert_eq!(owned_staging(&staging_in(&shard, &stem(0))), None);
    }

    /// A claim of a name the generator does not make fails before it creates anything; so does a
    /// generated name whose owner file another writer already made, which stays as it was.
    #[test]
    fn a_claim_fails_closed_on_names_it_does_not_own() {
        let (root, shard) = staging_root("claim-names");
        for stem in unknown_stems() {
            assert!(
                claim_staging(staging_in(&shard, &stem), &|_| {}).is_err(),
                "{stem}"
            );
        }
        // The fallback stem stands in for a final name that is not UTF-8: not a generated name.
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = shard.join(std::ffi::OsStr::from_bytes(b"\xff"));
            let staging = StagingNames::new().next(&odd, "content");
            assert!(claim_staging(staging, &|_| {}).is_err());
        }
        assert!(entries(&shard).is_empty(), "{:?}", entries(&shard));

        std::fs::write(owner_in(&shard, &stem(1)), b"theirs").unwrap();
        let taken = claim_staging(staging_in(&shard, &stem(1)), &|_| {});
        assert_eq!(
            taken.err().map(|e| e.kind()),
            Some(std::io::ErrorKind::AlreadyExists)
        );
        assert_eq!(
            std::fs::read(owner_in(&shard, &stem(1))).unwrap(),
            b"theirs"
        );
        assert_eq!(entries(&shard), [format!("{}.own", stem(1))]);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A guard removes the staging file it made, then its owner file; one that never made its
    /// staging file leaves whatever holds that name.
    #[test]
    fn a_guard_removes_its_staging_file_before_its_owner() {
        let (root, shard) = staging_root("guard");
        let staged = staging_in(&shard, &stem(1));
        let mut guard = claim_staging(staged.clone(), &|_| {}).unwrap();
        std::fs::write(&staged, b"x").unwrap();
        guard.made();
        drop(guard);
        assert!(entries(&shard).is_empty(), "{:?}", entries(&shard));

        let foreign = staging_in(&shard, &stem(2));
        let guard = claim_staging(foreign.clone(), &|_| {}).unwrap();
        std::fs::write(&foreign, b"someone else's").unwrap();
        drop(guard);
        assert_eq!(
            entries(&shard),
            [format!("{}.tmp", stem(2))],
            "not made, not removed"
        );

        // A staging file the guard cannot remove keeps its owner, for the sweep to retry.
        let stuck = staging_in(&shard, &stem(3));
        let mut guard = claim_staging(stuck.clone(), &|_| {}).unwrap();
        std::fs::create_dir(&stuck).unwrap();
        std::fs::write(stuck.join("inner"), b"x").unwrap();
        guard.made();
        drop(guard);
        assert!(owner_in(&shard, &stem(3)).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A sweep that takes the owner file before the writer locks it fails the claim before any
    /// staging file exists.
    #[test]
    fn a_sweep_before_the_writers_lock_fails_the_claim() {
        let (root, shard) = staging_root("steps");
        let staged = staging_in(&shard, &stem(1));
        let swept_first = claim_staging(staged.clone(), &|step| {
            if step == StagingStep::OwnerCreated {
                assert_eq!(sweep_staging(&root, std::time::Duration::ZERO).swept, 1);
            }
        });
        assert!(swept_first.is_err(), "an unprotected claim was made");
        assert!(entries(&shard).is_empty(), "{:?}", entries(&shard));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// A sweep holding the owner file when the writer tries its lock fails the claim before
    /// anything is staged and keeps it until its own unlinks; once the writer holds it, an aged
    /// live staging file stays.
    #[test]
    fn a_held_owner_fails_the_claim_and_the_sweep_finishes_it() {
        let (root, shard) = staging_root("held");
        let staged = staging_in(&shard, &stem(1));
        let owner = owner_in(&shard, &stem(1));
        let held = std::sync::Mutex::new(None);
        let contested = claim_staging(staged.clone(), &|step| {
            if step == StagingStep::OwnerCreated {
                let lock = open_owner(&owner, false).unwrap();
                lock.try_lock().unwrap();
                *held.lock().unwrap() = Some(lock);
            }
        });
        assert!(contested.is_err(), "a claim a sweep held was made");
        assert!(!staged.exists(), "nothing was staged under it");
        assert!(owner.exists(), "the claim left the owner to its holder");
        drop(held.lock().unwrap().take());
        assert_eq!(sweep_staging(&root, std::time::Duration::ZERO).swept, 1);
        assert!(entries(&shard).is_empty(), "{:?}", entries(&shard));

        let made = claim_staging(staged.clone(), &|step| {
            if step == StagingStep::Locked {
                assert_eq!(sweep_staging(&root, std::time::Duration::ZERO).swept, 0);
            }
        });
        let mut made = made.unwrap();
        std::fs::write(&staged, b"x").unwrap();
        made.made();
        age(&staged);
        age(&owner);
        assert_eq!(
            sweep_staging(&root, std::time::Duration::ZERO),
            StagingSweep::default(),
            "a live writer's aged staging stays"
        );
        assert!(staged.exists() && owner.exists());
        drop(made);
        assert!(entries(&shard).is_empty(), "{:?}", entries(&shard));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What the sweep removes and what it keeps: only generated owner files whose lock it takes,
    /// with their regular staging files; never a staging file without an owner, an entry of the
    /// wrong type, a young owner at the real threshold, or any `.own`/`.tmp` pair, malformed name
    /// or link whose name the generator does not make, however old and unlocked.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_sweep_takes_only_abandoned_owned_staging() {
        let (root, shard) = staging_root("sweep");
        let content = shard.join(CID);
        std::fs::write(&content, b"blob").unwrap();
        age(&content);
        let plant = |dir: &Path, stem: &str, owner: bool, staging: bool| {
            if owner {
                std::fs::write(owner_in(dir, stem), b"").unwrap();
                age(&owner_in(dir, stem));
            }
            if staging {
                std::fs::write(staging_in(dir, stem), b"x").unwrap();
                age(&staging_in(dir, stem));
            }
        };
        let [
            crashed,
            owner_only,
            unowned,
            dir_owner,
            linked_owner,
            dir_staging,
            linked_staging,
        ] = [1, 2, 3, 4, 5, 6, 7].map(stem);
        // A writer that crashed: its process released the lock with it.
        plant(&shard, &crashed, true, true);
        let status = std::process::Command::new("flock")
            .arg("--nonblock")
            .arg(owner_in(&shard, &crashed))
            .arg("true")
            .status();
        if let Ok(status) = status {
            assert!(status.success(), "the dead writer could not take its lock");
        }
        plant(&shard, &owner_only, true, false);
        plant(&shard, &unowned, false, true);
        std::fs::create_dir(owner_in(&shard, &dir_owner)).unwrap();
        plant(&shard, &dir_owner, false, true);
        std::os::unix::fs::symlink(&content, owner_in(&shard, &linked_owner)).unwrap();
        plant(&shard, &linked_owner, false, true);
        plant(&shard, &dir_staging, true, false);
        std::fs::create_dir(staging_in(&shard, &dir_staging)).unwrap();
        plant(&shard, &linked_staging, true, false);
        std::os::unix::fs::symlink(&content, staging_in(&shard, &linked_staging)).unwrap();
        let live = staging_in(&shard, &stem(8));
        let mut guard = claim_staging(live.clone(), &|_| {}).unwrap();
        std::fs::write(&live, b"x").unwrap();
        guard.made();
        age(&live);
        age(&owner_in(&shard, &stem(8)));
        let young = stem(9);
        std::fs::write(owner_in(&shard, &young), b"").unwrap();
        std::fs::write(staging_in(&shard, &young), b"x").unwrap();
        // Abandoned, aged and unlocked, but not names the generator makes here.
        let unknown = unknown_stems();
        for stem in &unknown {
            assert!(!owner_in(&shard, stem).exists(), "owner alias for {stem}");
            assert!(
                !staging_in(&shard, stem).exists(),
                "staging alias for {stem}"
            );
            plant(&shard, stem, true, true);
        }
        let other_shard = root.join("abcd");
        std::fs::create_dir(&other_shard).unwrap();
        plant(&other_shard, &crashed, true, true);
        std::os::unix::fs::symlink(&content, owner_in(&shard, "linked-unknown")).unwrap();
        plant(&shard, "linked-unknown", false, true);
        let mut kept: Vec<String> = [&unowned, &dir_owner, &linked_owner, &young]
            .into_iter()
            .chain(unknown.iter())
            .flat_map(|stem| [format!("{stem}.own"), format!("{stem}.tmp")])
            .filter(|name| *name != format!("{unowned}.own"))
            .chain([
                CID.to_string(),
                format!("{dir_staging}.own"),
                format!("{dir_staging}.tmp"),
                format!("{linked_staging}.own"),
                format!("{linked_staging}.tmp"),
                format!("{}.own", stem(8)),
                format!("{}.tmp", stem(8)),
                "linked-unknown.own".into(),
                "linked-unknown.tmp".into(),
            ])
            .collect();
        kept.sort();

        assert_eq!(sweep_stale_staging(&root, "test").await, 2);
        assert_eq!(entries(&shard), kept);
        assert_eq!(
            entries(&other_shard),
            [format!("{crashed}.own"), format!("{crashed}.tmp")],
            "a generated name in another id's shard is not one"
        );
        assert_eq!(
            std::fs::read(&content).unwrap(),
            b"blob",
            "a link's target is untouched"
        );
        let again = sweep_staging(&root, std::time::Duration::ZERO);
        assert_eq!(
            again.swept, 1,
            "the young orphan, once age no longer spares it"
        );
        assert_eq!(
            again.unowned, 1,
            "only the generated staging file without an owner counts"
        );
        assert_eq!(
            again.unknown,
            2 * unknown.len() + 2 + 2,
            "every unknown name, in either shard, is counted and kept"
        );
        kept.retain(|name| !name.starts_with(&young));
        assert_eq!(entries(&shard), kept);
        drop(guard);
        assert!(!live.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
