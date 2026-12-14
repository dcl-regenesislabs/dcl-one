//! Multipart file parts spooled to disk instead of memory: one directory per
//! request under a route's spool root (by default beside the blob store, in
//! [`Storage::scratch_dir`](crate::Storage::scratch_dir), so storing a part
//! is a hard link), removed when the request ends however it ends.
//!
//! Every piece of local upload work is a [`ScratchClaim`]: a directory of parts
//! ([`UploadSpool`]) or one file (a Builder item video, a peer snapshot). Its
//! owner holds an exclusive advisory lock on it for as long as the work lives,
//! through the body, the parser, the publication and the deploy, and the
//! claim takes the lock before its name becomes one a sweep acts on: it is
//! built under a hidden name, locked, then renamed. A sweep
//! ([`sweep_unclaimed`]) removes only a claim whose lock it takes itself, so a
//! paused or slow owner keeps its work however long it holds it, and a process
//! that dies releases its locks with it. A name the claim protocol did not
//! make, an entry of the wrong kind, a lock that cannot be opened or taken and
//! any other error keep the entry. The age a sweep also waits for is a
//! second condition, never a substitute for the lock.
//!
//! The lock is the operating system's, so the protocol holds where every
//! owner and sweeper of a root share one kernel: pod-local scratch, which the
//! [volume layout](../../../../docs/adr/2026-11-24-node-volume-layout.md) gives
//! to one pod at a time.

use std::fs::TryLockError;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tokio::io::AsyncWriteExt;

use dcl_auth::{HashV0Writer, HashV1Writer};

const WRITE_BUFFER_BYTES: usize = 256 * 1024;

/// The lock file inside a directory claim: a regular file, so the lock also
/// works where a directory cannot be opened for writing.
const OWNER_FILE: &str = ".owner";

/// Suffix of a claim's hidden name while it is built and locked.
const CLAIM_SUFFIX: &str = ".claim";

/// What a [`ScratchClaim`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimKind {
    /// A directory of parts, locked through its [`OWNER_FILE`].
    Dir,
    /// One file, locked itself.
    File,
}

/// The steps of [`ScratchClaim::create`], in order, after which a test may act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimStep {
    /// The entry exists under its hidden name, its lock not yet taken.
    Staged,
    /// The lock is taken, the entry still hidden.
    Locked,
}

/// One owner's local work: a directory or file under a scratch root, named
/// `<prefix><pid>-<uuid>`, removed when dropped, and locked for as long as it
/// lives, so a sweep leaves it however old it grows (see the module).
pub struct ScratchClaim {
    path: PathBuf,
    kind: ClaimKind,
    /// The lock; `None` only once dropped.
    lock: Option<std::fs::File>,
    /// The route label of the cleanup-failure counter.
    route: &'static str,
}

impl ScratchClaim {
    /// A new claim of `kind` under `root`, named after `prefix`. The work runs
    /// on the blocking pool; a caller that goes away before it ends leaves
    /// the claim to be dropped there, which removes it.
    pub async fn create(
        root: &Path,
        prefix: &'static str,
        kind: ClaimKind,
        route: &'static str,
    ) -> std::io::Result<Self> {
        let root = root.to_path_buf();
        tokio::task::spawn_blocking(move || claim(&root, prefix, kind, route, &mut |_| {}))
            .await
            .map_err(std::io::Error::other)?
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A second handle on a [`ClaimKind::File`] claim, to write it through:
    /// dropping it keeps the lock, which the claim holds.
    pub fn file(&self) -> std::io::Result<tokio::fs::File> {
        let Some(lock) = &self.lock else {
            return Err(std::io::Error::other("the claim was released"));
        };
        if self.kind != ClaimKind::File {
            return Err(std::io::Error::other("a directory claim has no file"));
        }
        Ok(tokio::fs::File::from_std(lock.try_clone()?))
    }
}

impl Drop for ScratchClaim {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.path);
        let (kind, route, lock) = (self.kind, self.route, self.lock.take());
        let remove = move || {
            let removed = match kind {
                ClaimKind::Dir => std::fs::remove_dir_all(&path),
                ClaimKind::File => std::fs::remove_file(&path),
            };
            // Released only once the work is gone: a sweep that takes it finds nothing left.
            drop(lock);
            if let Err(e) = removed
                && e.kind() != std::io::ErrorKind::NotFound
            {
                crate::SPOOL_CLEANUP_FAILURES.handle([route]).increment(1);
                tracing::warn!(path = %path.display(), error = %e, "could not remove local upload work");
            }
        };
        // One unlink runs in place, as a dropped staging file's does; a directory's walk does not.
        match (kind, tokio::runtime::Handle::try_current()) {
            (ClaimKind::Dir, Ok(handle)) => {
                handle.spawn_blocking(remove);
            }
            _ => remove(),
        }
    }
}

/// Opens the lock file at `path` for reading and writing, never through a
/// link, creating it only when `create`.
fn open_lock(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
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

/// Whether `lock` is still the file at `path`: a lock taken on a file a
/// sweep has since unlinked protects nothing.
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

/// [`ScratchClaim::create`] on the calling thread, running `after` at each
/// [`ClaimStep`]. The entry is locked before it is renamed to the name a
/// sweep acts on; a lock that cannot be taken, or that a sweep took first,
/// fails the claim, and its hidden entry goes.
fn claim(
    root: &Path,
    prefix: &'static str,
    kind: ClaimKind,
    route: &'static str,
    after: &mut dyn FnMut(ClaimStep),
) -> std::io::Result<ScratchClaim> {
    let name = format!(
        "{prefix}{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let hidden = root.join(format!(".{name}{CLAIM_SUFFIX}"));
    std::fs::create_dir_all(root)?;
    // A name already taken fails the claim and is left alone: that entry is not ours.
    let (lock_path, lock) = match kind {
        ClaimKind::Dir => {
            std::fs::create_dir(&hidden)?;
            let lock_path = hidden.join(OWNER_FILE);
            match open_lock(&lock_path, true) {
                Ok(lock) => (lock_path, lock),
                Err(e) => {
                    let _ = std::fs::remove_dir(&hidden);
                    return Err(e);
                }
            }
        }
        ClaimKind::File => (hidden.clone(), open_lock(&hidden, true)?),
    };
    let staged = (|| {
        after(ClaimStep::Staged);
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(std::io::Error::other("a sweep holds the claim being made"));
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
        if !still_linked(&lock, &lock_path)? {
            return Err(std::io::Error::other(
                "a sweep removed the claim being made",
            ));
        }
        after(ClaimStep::Locked);
        let path = root.join(&name);
        std::fs::rename(&hidden, &path)?;
        Ok(ScratchClaim {
            path,
            kind,
            lock: Some(lock),
            route,
        })
    })();
    if staged.is_err() {
        let _ = match kind {
            ClaimKind::Dir => std::fs::remove_dir_all(&hidden),
            ClaimKind::File => std::fs::remove_file(&hidden),
        };
    }
    staged
}

/// One request's spool directory, a [`ClaimKind::Dir`] claim; dropping it
/// removes the directory and every part in it.
pub struct UploadSpool {
    claim: ScratchClaim,
    next: usize,
    /// Whether parts also compute their CIDv0 ([`SpooledFile::hash_v0`]).
    cid_v0: bool,
}

/// A spooled file part: its form name, the CIDv1 of its bytes and, when its
/// spool computes it, their CIDv0, size and path inside the spool.
#[derive(Debug, Clone)]
pub struct SpooledFile {
    pub name: String,
    pub hash: String,
    pub hash_v0: Option<String>,
    pub len: usize,
    pub path: PathBuf,
}

impl SpooledFile {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether `hash` names this part's bytes, as a CIDv1 or a CIDv0.
    pub fn names(&self, hash: &str) -> bool {
        names_bytes(&self.hash, self.hash_v0.as_deref(), hash)
    }

    pub async fn read(&self) -> std::io::Result<Vec<u8>> {
        tokio::fs::read(&self.path).await
    }
}

/// Whether `hash` names bytes whose CIDv1 is `v1` and CIDv0 `v0`: a deploy
/// may name a file by either.
pub fn names_bytes(v1: &str, v0: Option<&str>, hash: &str) -> bool {
    v1 == hash || v0 == Some(hash)
}

impl UploadSpool {
    /// A new spool directory under `root`. `cid_v0` makes every part also
    /// compute its CIDv0, for a route that accepts files named by one.
    pub async fn create(root: &Path, route: &'static str, cid_v0: bool) -> std::io::Result<Self> {
        Ok(Self {
            claim: ScratchClaim::create(root, "", ClaimKind::Dir, route).await?,
            next: 0,
            cid_v0,
        })
    }

    pub fn dir(&self) -> &Path {
        self.claim.path()
    }

    /// A new part file, written and hashed chunk by chunk through [`SpoolWriter`].
    pub async fn part(&mut self) -> std::io::Result<SpoolWriter> {
        let path = self.dir().join(self.next.to_string());
        self.next += 1;
        let file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await?;
        Ok(SpoolWriter {
            file: tokio::io::BufWriter::with_capacity(WRITE_BUFFER_BYTES, file),
            hasher: HashV1Writer::new(),
            hasher_v0: self.cid_v0.then(HashV0Writer::new),
            len: 0,
            path,
        })
    }
}

pub struct SpoolWriter {
    file: tokio::io::BufWriter<tokio::fs::File>,
    hasher: HashV1Writer,
    hasher_v0: Option<HashV0Writer>,
    len: usize,
    path: PathBuf,
}

impl SpoolWriter {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub async fn write(&mut self, chunk: &[u8]) -> std::io::Result<()> {
        self.hasher.update(chunk);
        if let Some(hasher_v0) = &mut self.hasher_v0 {
            hasher_v0.update(chunk);
        }
        self.len += chunk.len();
        self.file.write_all(chunk).await
    }

    /// The written part, filed under its form `name`.
    pub async fn finish(mut self, name: String) -> std::io::Result<SpooledFile> {
        self.file.flush().await?;
        Ok(SpooledFile {
            name,
            hash: self.hasher.finish(),
            hash_v0: self.hasher_v0.map(HashV0Writer::finish),
            len: self.len,
            path: self.path,
        })
    }
}

/// Whether `name` is one [`ScratchClaim::create`] makes with `prefix`
/// (`<prefix><pid>-<uuid>`), or its hidden name while it is made: a sweep
/// looks only at those, so a root shared with anything else (an operator's
/// `UPLOAD_SPOOL_FOLDER`) keeps the rest.
fn is_claim_name(name: &str, prefix: &str) -> bool {
    let visible = name
        .strip_prefix('.')
        .and_then(|n| n.strip_suffix(CLAIM_SUFFIX))
        .unwrap_or(name);
    visible.strip_prefix(prefix).is_some_and(|rest| {
        rest.split_once('-').is_some_and(|(pid, id)| {
            !pid.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
                && id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    })
}

/// Removes the spool directories under `root` whose owner is gone, once older
/// than `min_age` ([`sweep_unclaimed`] of [`UploadSpool`]'s claims).
pub async fn sweep_stale(root: &Path, min_age: Duration) -> usize {
    sweep_unclaimed(root, "", ClaimKind::Dir, min_age).await
}

/// Removes the claims of `kind` named after `prefix` under `root` that no
/// owner holds, once older than `min_age`, and answers how many. A claim goes
/// only while this sweep holds its lock; everything else stays (see the module).
pub async fn sweep_unclaimed(
    root: &Path,
    prefix: &'static str,
    kind: ClaimKind,
    min_age: Duration,
) -> usize {
    let dir = root.to_path_buf();
    let swept = tokio::task::spawn_blocking(move || sweep(&dir, prefix, kind, min_age))
        .await
        .unwrap_or(0);
    if swept > 0 {
        tracing::info!(swept, root = %root.display(), "removed abandoned local upload work");
    }
    swept
}

/// [`sweep_unclaimed`] on the calling thread.
fn sweep(root: &Path, prefix: &str, kind: ClaimKind, min_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut swept = 0;
    for entry in entries {
        let Ok(entry) = entry else { continue };
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| is_claim_name(name, prefix))
        {
            continue;
        }
        let path = entry.path();
        // Not followed: a link under a claim's name is not a claim.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let lock_path = match kind {
            ClaimKind::Dir if meta.is_dir() => path.join(OWNER_FILE),
            ClaimKind::File if meta.is_file() => path.clone(),
            _ => continue,
        };
        let aged = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= min_age);
        if !aged {
            continue;
        }
        // No lock file: an entry this protocol never finished making, or not its own.
        let Ok(lock) = open_lock(&lock_path, false) else {
            continue;
        };
        // Held: its owner lives, however long it has been paused.
        if lock.try_lock().is_err() || !still_linked(&lock, &lock_path).unwrap_or(false) {
            continue;
        }
        let removed = match kind {
            ClaimKind::Dir => std::fs::remove_dir_all(&path),
            ClaimKind::File => std::fs::remove_file(&path),
        };
        drop(lock);
        match removed {
            Ok(()) => swept += 1,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "abandoned local upload work stays");
            }
        }
    }
    swept
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn wait_gone(dir: &Path) {
        for _ in 0..200 {
            if !dir.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} was not removed", dir.display());
    }

    #[tokio::test]
    async fn parts_hash_like_the_buffered_path_and_the_directory_goes_on_drop() {
        let root = std::env::temp_dir().join(format!("catalyst-spool-{}", uuid::Uuid::new_v4()));
        let mut spool = UploadSpool::create(&root, "test", true).await.unwrap();
        let dir = spool.dir().to_path_buf();
        let mut part = spool.part().await.unwrap();
        let bytes: Vec<u8> = (0..600_000u32).map(|i| (i % 251) as u8).collect();
        for chunk in bytes.chunks(65_536) {
            part.write(chunk).await.unwrap();
        }
        let file = part.finish("f".to_string()).await.unwrap();
        assert_eq!(file.hash, dcl_auth::hash_bytes_v1(&bytes));
        assert_eq!(file.len(), bytes.len());
        assert_eq!(file.hash_v0, Some(dcl_auth::hash_bytes(&bytes)));
        assert!(file.names(&dcl_auth::hash_bytes(&bytes)) && file.names(&file.hash));
        assert_eq!(file.read().await.unwrap(), bytes);
        drop(spool);
        wait_gone(&dir).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A spool created without `cid_v0` computes only the CIDv1, so a part
    /// is named by that alone, never by its CIDv0 nor by an empty hash.
    #[tokio::test]
    async fn a_spool_without_cid_v0_names_parts_by_their_cid_v1_only() {
        let root = std::env::temp_dir().join(format!("catalyst-spool-{}", uuid::Uuid::new_v4()));
        let mut spool = UploadSpool::create(&root, "test", false).await.unwrap();
        let mut part = spool.part().await.unwrap();
        part.write(b"bytes").await.unwrap();
        let file = part.finish("f".to_string()).await.unwrap();
        assert_eq!(file.hash, dcl_auth::hash_bytes_v1(b"bytes"));
        assert_eq!(file.hash_v0, None);
        assert!(file.names(&file.hash));
        assert!(!file.names(&dcl_auth::hash_bytes(b"bytes")));
        assert!(!file.names(""));
        drop(spool);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn scratch_root() -> PathBuf {
        std::env::temp_dir().join(format!("catalyst-spool-{}", uuid::Uuid::new_v4()))
    }

    fn claim_name(pid: u32) -> String {
        format!("{pid}-{}", uuid::Uuid::new_v4().simple())
    }

    fn age(path: &Path) {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(7200))
            .unwrap();
    }

    /// The claims a dead owner left, under either name, go once aged; a live
    /// owner's aged claim, a young one, an unfinished or foreign directory, an
    /// entry of the wrong kind and a link under a claim's name stay.
    #[tokio::test]
    async fn the_sweep_removes_only_abandoned_aged_claims() {
        let root = scratch_root();
        let abandoned = root.join(claim_name(1));
        let abandoned_hidden = root.join(format!(".{}{CLAIM_SUFFIX}", claim_name(2)));
        let young = root.join(claim_name(3));
        for dir in [&abandoned, &abandoned_hidden, &young] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(OWNER_FILE), b"").unwrap();
        }
        let unfinished = root.join(claim_name(4));
        let foreign = root.join("operator-data");
        std::fs::create_dir_all(&unfinished).unwrap();
        std::fs::create_dir_all(&foreign).unwrap();
        let wrong_kind = root.join(claim_name(5));
        std::fs::write(&wrong_kind, b"a file").unwrap();
        let link = root.join(claim_name(6));
        std::os::unix::fs::symlink(&abandoned, &link).unwrap();
        let live = UploadSpool::create(&root, "test", false).await.unwrap();
        for path in [
            &abandoned,
            &abandoned_hidden,
            &unfinished,
            &foreign,
            &wrong_kind,
            &live.dir().to_path_buf(),
        ] {
            age(path);
        }

        assert_eq!(sweep_stale(&root, Duration::from_secs(3600)).await, 2);
        assert!(!abandoned.exists() && !abandoned_hidden.exists());
        for kept in [&young, &unfinished, &foreign, &wrong_kind] {
            assert!(kept.exists(), "{} is kept", kept.display());
        }
        assert!(link.symlink_metadata().is_ok(), "a link is not a claim");
        assert!(live.dir().exists(), "a live owner keeps its aged spool");
        let dir = live.dir().to_path_buf();
        drop(live);
        wait_gone(&dir).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file claim stays while its owner holds it, written or not, and goes
    /// with its owner; a sweep for another prefix never looks at it.
    #[tokio::test]
    async fn a_paused_owner_keeps_its_file_claim() {
        let root = scratch_root();
        let held = ScratchClaim::create(&root, "video-", ClaimKind::File, "test")
            .await
            .unwrap();
        let mut file = held.file().unwrap();
        file.write_all(b"bytes").await.unwrap();
        file.sync_all().await.unwrap();
        drop(file);
        let abandoned = root.join(format!("video-{}", claim_name(7)));
        std::fs::write(&abandoned, b"left").unwrap();
        age(held.path());
        age(&abandoned);

        let swept =
            |prefix| sweep_unclaimed(&root, prefix, ClaimKind::File, Duration::from_secs(60));
        assert_eq!(swept("other-").await, 0);
        assert_eq!(swept("video-").await, 1);
        assert!(!abandoned.exists());
        assert_eq!(std::fs::read(held.path()).unwrap(), b"bytes");
        assert_eq!(
            swept("video-").await,
            0,
            "dropping the handle keeps the lock"
        );
        let path = held.path().to_path_buf();
        drop(held);
        wait_gone(&path).await;
        let _ = std::fs::remove_dir_all(&root);
    }

    fn entries(root: &Path) -> Vec<String> {
        std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    /// The claim and a sweep interleaved at every step, with no age to wait
    /// for: before the lock is taken a sweep may remove the hidden entry, and
    /// the claim then fails rather than expose an unprotected one; a sweep
    /// that holds the lock fails it too; once locked, no sweep takes it.
    #[test]
    fn a_sweep_between_any_two_steps_of_a_claim_never_takes_a_live_one() {
        for kind in [ClaimKind::Dir, ClaimKind::File] {
            let root = scratch_root();
            let swept_at_staging = claim(&root, "", kind, "test", &mut |step| {
                if step == ClaimStep::Staged {
                    assert_eq!(sweep(&root, "", kind, Duration::ZERO), 1);
                }
            });
            assert!(
                swept_at_staging.is_err(),
                "{kind:?}: an unprotected claim was made"
            );
            assert!(entries(&root).is_empty(), "{kind:?}: {:?}", entries(&root));

            let mut sweeper = None;
            let contested = claim(&root, "", kind, "test", &mut |step| {
                if step == ClaimStep::Staged {
                    let hidden = std::fs::read_dir(&root)
                        .unwrap()
                        .next()
                        .unwrap()
                        .unwrap()
                        .path();
                    let lock_path = match kind {
                        ClaimKind::Dir => hidden.join(OWNER_FILE),
                        ClaimKind::File => hidden,
                    };
                    let lock = open_lock(&lock_path, false).unwrap();
                    lock.try_lock().unwrap();
                    sweeper = Some(lock);
                }
            });
            assert!(
                contested.is_err(),
                "{kind:?}: a claim a sweep held was made"
            );
            drop(sweeper);
            assert!(entries(&root).is_empty(), "{kind:?}: {:?}", entries(&root));

            let made = claim(&root, "", kind, "test", &mut |step| {
                if step == ClaimStep::Locked {
                    assert_eq!(sweep(&root, "", kind, Duration::ZERO), 0, "{kind:?}");
                }
            })
            .unwrap();
            assert_eq!(sweep(&root, "", kind, Duration::ZERO), 0);
            assert!(made.path().exists());
            let path = made.path().to_path_buf();
            drop(made);
            assert!(!path.exists());
            assert!(entries(&root).is_empty(), "{kind:?}: {:?}", entries(&root));
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    /// A process that dies releases its locks: its claims, under either name,
    /// are then the next sweep's, while the live process's stay.
    #[test]
    fn a_dead_owners_claims_are_swept_and_a_live_ones_kept() {
        let root = scratch_root();
        let live = claim(&root, "", ClaimKind::Dir, "test", &mut |_| {}).unwrap();
        // The child takes and keeps the lock of a claim, then exits.
        let dead = root.join(claim_name(8));
        let dead_hidden = root.join(format!(".{}{CLAIM_SUFFIX}", claim_name(9)));
        for dir in [&dead, &dead_hidden] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(OWNER_FILE), b"").unwrap();
            let status = std::process::Command::new("flock")
                .arg("--nonblock")
                .arg(dir.join(OWNER_FILE))
                .arg("true")
                .status();
            if let Ok(status) = status {
                assert!(status.success(), "the owner could not take its lock");
            }
        }
        assert_eq!(sweep(&root, "", ClaimKind::Dir, Duration::ZERO), 2);
        assert!(!dead.exists() && !dead_hidden.exists());
        assert!(live.path().exists());
        drop(live);
        assert!(entries(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn claim_names_are_recognised_only_with_their_prefix() {
        let name = claim_name(42);
        assert!(is_claim_name(&name, ""));
        assert!(is_claim_name(&format!(".{name}{CLAIM_SUFFIX}"), ""));
        assert!(is_claim_name(&format!("v-{name}"), "v-"));
        assert!(!is_claim_name(&name, "v-"));
        assert!(!is_claim_name(&format!(".{name}"), ""));
        assert!(!is_claim_name(&format!("{name}.tmp"), ""));
        assert!(!is_claim_name("operator-data", ""));
        assert!(!is_claim_name("1-ABCDEF0123456789abcdef0123456789", ""));
    }
}
