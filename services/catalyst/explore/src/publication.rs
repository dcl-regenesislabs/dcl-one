//! A durable, keyed directory of published files: the asset-bundle
//! publications (`ASSET_BUNDLES_DIR`, `explore::api::ab_cdn`) and the
//! completed imposter archives (`IMPOSTERS_DIR`, `explore::imposters`).
//! Unlike [`crate::filecache`] it keeps no byte budget and evicts nothing:
//! a published key stays until its publisher retires it explicitly, so
//! several replicas can share one mount and a replacement pod serves what
//! an earlier one published.
//!
//! The root is an operator's durable mount: it must already exist as an
//! absolute directory, and is never created here. Every key is resolved
//! beneath it segment by segment: a segment that is a symbolic link, or a
//! file where a directory belongs, refuses the key, so no read, write or
//! retirement reaches outside the root through a link already placed there.
//!
//! Every body lands the same way: the bytes are written to a unique file
//! under the root's `.staging/` directory (same filesystem, so the rename
//! crosses none), synced, renamed over the key and the key's directory
//! synced. A reader sees the previous file or the whole new one, never a
//! partial one. The store needs no hard link and no file lock from the
//! filesystem, so it runs on a network mount such as S3 Files, which refuses
//! `link(2)`. [`PublishedStore::sweep_staging`] removes staged files older
//! than [`STAGING_MAX_AGE`] (a writer that died before its rename); the store
//! runs it when it opens and its owner's hourly job
//! ([`PublishedStore::spawn_staging_sweep`]) after that, and it never touches
//! `.quarantined/`. A live writer
//! never loses its staged file to a sweep: it renames within
//! [`WRITER_DEADLINE`] of staging, far below that age, or gives up and
//! removes the file itself. Keys never name a dot-prefixed segment, so
//! neither directory is ever read or served.
//!
//! A store admits at most [`QUEUED_MAX`] publications holding at most
//! [`QUEUED_MAX_BYTES`] at once, from their admission until their staged file
//! is gone. [`PublishedStore::publish`] and [`PublishedStore::repair`] wait
//! for admission before staging anything; [`PublishedStore::try_publish`],
//! for a read-through that can serve without keeping, refuses at once with
//! [`Overloaded`].
//!
//! Which bytes a key holds is decided by a [`Ledger`], in production
//! `ops.file_publications` ([`PgLedger`]): one row per `(namespace, key)`
//! with the SHA-256 and size of the body published there and a generation
//! that every write of a digest draws anew from a sequence, so a value never
//! returns. Every key is immutable: the asset-bundle manifests, which their
//! producer rewrites in place, are rows of their own ([`manifests`]) and
//! never files here. Retiring a key holds its row, removes the file, syncs
//! the directory and deletes the row in one transaction; a retirement that
//! fails after its removal leaves a row with no file, which the next
//! publication refills and the next retirement deletes. A publication of
//! bytes B:
//!
//! 1. stages and syncs B;
//! 2. outside any transaction, reads the key's row and hashes the file at
//!    the key (with the caller's check, when there is one), noting its inode,
//!    size and modification time from the same open file; a missing file is a
//!    value of its own. When the row records bytes and the file looks
//!    missing, the key's directory is listed (a listing asks the server,
//!    where a lookup may answer from a stale cached miss), and a listed name
//!    starts the attempt again instead of refilling over another writer's
//!    file;
//! 3. in one transaction, reserves the row, locks it `FOR UPDATE` and goes on
//!    only while its generation is the one read and a reopened file shows the
//!    noted inode, size and modification time; otherwise it releases the row
//!    and starts again from 2, at most [`ATTEMPTS`] times before refusing with
//!    [`Busy`]. No file is read while the row is held, apart from that
//!    reopen and the check of a rename that reported failure.
//!
//! It then decides on what it hashed:
//!
//! - no file: B is placed and recorded (a first publication, or the refill
//!   of a key whose file was lost after its row committed, logged as an
//!   error when B differs from the lost bytes);
//! - the file holds B: [`Outcome::Kept`], and the row written if it said
//!   otherwise (an unrecorded file is adopted);
//! - a healthy file with other bytes that matches its row, or has no row:
//!   [`Outcome::Conflict`], the file untouched, and a missing row adopts the
//!   file (a key without a check adopts any file);
//! - a file that differs from its row or fails the caller's check: B (which
//!   passed the caller's check) replaces it.
//!
//! A placement writes the new digest and generation into the row, renames
//! the staged file over the key, syncs the directory and commits. A rename
//! that reports failure is checked: a target holding exactly B (its size and
//! SHA-256) took the rename, and the placement commits; anything else rolls
//! back. A failed directory sync rolls back too: the rename may not survive
//! a crash, so the row keeps what it said, and the next publication of the
//! key finds a file that differs from it and repairs one or the other.
//!
//! The session keeps an open hold for [`HOLD_IDLE_LIMIT`]; a writer whose hold
//! is older than [`HOLD_BUDGET`] renames or removes nothing, and right before
//! a rename or removal it asks its session whether the hold is still kept
//! ([`Hold::alive`]), answering [`Busy`] when it is not, so a holder that
//! stalled until its session was ended never acts on a decision another
//! writer may have overtaken. A hold that waits past [`HOLD_LOCK_WAIT`] for
//! another holder is [`Busy`] too. A failed release is logged, never the
//! caller's error. Each publication and retirement runs in a task
//! of its own: a caller that goes away does not end it half way.
//!
//! The row is authoritative; readers serve the file on the mount.
//! Reading never changes the store: [`PublishedStore::read_verified`] reports
//! a file that fails its check absent and leaves it where it is. A read
//! tells a file that is not there from one it could not read
//! ([`Unreadable`]): on a mount shared over NFS, a descriptor of a file
//! another host removed fails its next read (`ESTALE`), so a
//! read that meets it opens the key once more, and a publication that meets
//! it while hashing or reopening the key's file starts its attempt again.

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use sha2::{Digest as _, Sha256};

use crate::filecache::valid_rel;

/// The ledger namespace of the asset-bundle publications.
pub const ASSET_BUNDLES: &str = "asset-bundles";
/// The ledger namespace of the imposter archive publications.
pub const IMPOSTERS: &str = "imposters";

/// Publications and retirements one store runs at once: each holds a
/// database connection while it decides, renames or removes, and syncs.
const WRITERS: usize = 4;

/// How long the database keeps a hold's idle transaction (its row lock)
/// before ending the session; far past [`HOLD_BUDGET`].
pub const HOLD_IDLE_LIMIT: Duration = Duration::from_secs(300);

/// The age past which a hold renames or removes nothing: a writer stalled
/// this long may be close to losing its lock to [`HOLD_IDLE_LIMIT`].
pub const HOLD_BUDGET: Duration = Duration::from_secs(120);

/// How many times a publication reads, hashes and holds its key before it
/// refuses with [`Busy`] because the key kept changing under it.
pub const ATTEMPTS: usize = 3;

/// The directory under a root where bodies are staged before their rename.
pub const STAGING_DIR: &str = ".staging";

/// The age past which a staged file is a dead writer's leftover.
pub const STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
/// How often a pod's periodic job runs [`PublishedStore::sweep_staging`].
pub const STAGING_SWEEP_INTERVAL: Duration = Duration::from_secs(3600);

/// How long a writer may take from staging its bytes to renaming them,
/// waiting for a writer permit and for the key's hold included; past it the
/// writer renames nothing and removes its staged file. Far below
/// [`STAGING_MAX_AGE`], so a sweep, even on a pod whose clock runs hours
/// ahead of the mount's, never removes a live writer's file.
pub const WRITER_DEADLINE: Duration = Duration::from_secs(15 * 60);

const _: () = assert!(WRITER_DEADLINE.as_secs() * 16 <= STAGING_MAX_AGE.as_secs());

/// Publications one store admits at once, running or queued behind its
/// [`WRITERS`] permits, each holding its body in memory and a staged file.
pub const QUEUED_MAX: usize = 16;

/// The bytes of the publications one store admits at once.
pub const QUEUED_MAX_BYTES: u64 = 512 << 20;

/// How many times a hold reserves and locks a row that a committing
/// retirement deleted under it before it gives up.
const RESERVE_ATTEMPTS: usize = 3;

/// How long a hold waits for another holder of its key before [`Busy`].
pub const HOLD_LOCK_WAIT: Duration = Duration::from_secs(30);

/// The longest key, in bytes: S3's object key limit, below the row's 2048.
pub const MAX_KEY_BYTES: usize = 1024;

/// The longest key segment, in bytes: a file name's limit (`NAME_MAX`).
pub const MAX_SEGMENT_BYTES: usize = 255;

/// What a publication of an immutable key ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// This call placed its bytes under the key.
    Placed,
    /// The key already held these very bytes; its file is kept.
    Kept,
    /// The key holds these other, healthy bytes; nothing was changed but a
    /// missing row, which now records them.
    Conflict(Record),
}

/// The key stayed busy: it changed under every one of a writer's
/// [`ATTEMPTS`], another hold kept it past the lock wait, or the writer lost
/// its hold before acting. Nothing was placed or removed, and a later writer
/// may try again.
#[derive(Debug)]
pub struct Busy(pub String);

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is busy; nothing was placed or removed", self.0)
    }
}

impl std::error::Error for Busy {}

/// A key's file could not be read: an I/O fault on it or on its path, or a
/// link where a directory or the file belongs. The key may be published, so
/// a reader answers an error, never a miss.
#[derive(Debug)]
pub struct Unreadable(pub String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the published file of {} could not be read", self.0)
    }
}

impl std::error::Error for Unreadable {}

/// [`PublishedStore::try_publish`] found the store already holding
/// [`QUEUED_MAX`] publications or [`QUEUED_MAX_BYTES`]; nothing was staged,
/// and a later publication may try again.
#[derive(Debug)]
pub struct Overloaded(pub String);

impl std::fmt::Display for Overloaded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: the store already holds its most publications at once; nothing was placed",
            self.0
        )
    }
}

impl std::error::Error for Overloaded {}

/// What the ledger records for a key: the digest and size of its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub sha256: [u8; 32],
    pub size: u64,
}

impl Record {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            sha256: Sha256::digest(bytes).into(),
            size: bytes.len() as u64,
        }
    }
}

/// A key's committed row: its record and the generation that wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub record: Record,
    pub generation: i64,
}

/// A fact [`PublishedStore::retire_unless`] reads under a key's hold.
pub type KeptCheck = std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool>> + Send>>;

/// The authority over which bytes each immutable key holds.
#[async_trait::async_trait]
pub trait Ledger: Send + Sync + std::fmt::Debug {
    /// The key's committed row, read without a lock: a holder's uncommitted
    /// writes are not seen and do not delay the read.
    async fn read(&self, namespace: &str, key: &str) -> Result<Option<Row>>;
    /// Holds `(namespace, key)` against every other holder of it, on any
    /// replica, until the hold is settled or dropped (dropping it changes
    /// nothing), and reports what was recorded before.
    async fn hold(&self, namespace: &str, key: &str) -> Result<Box<dyn Hold>>;
    /// At most `limit` keys of the namespace's committed rows after `after`
    /// in key order (`None`: from the first), read without a lock.
    async fn keys_after(
        &self,
        namespace: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>>;
    /// The first key of the namespace's committed rows at or after `from`
    /// in byte order, read without a lock: it starts with `from` exactly
    /// when some key does.
    async fn first_from(&self, namespace: &str, from: &str) -> Result<Option<String>>;
    /// This ledger as the in-process one, for the fakes that hold its keys.
    #[cfg(test)]
    fn memory(&self) -> Option<&MemoryLedger> {
        None
    }
}

/// A held key of a [`Ledger`].
#[async_trait::async_trait]
pub trait Hold: Send {
    /// The key's committed row when the hold was taken.
    fn row(&self) -> Option<Row>;
    /// Writes `record` for the key under a new generation, effective only
    /// once committed.
    async fn set(&mut self, record: Record) -> Result<()>;
    /// Makes what [`Hold::set`] wrote effective and releases the key.
    async fn commit(self: Box<Self>) -> Result<()>;
    /// Releases the key, discarding anything set.
    async fn release(self: Box<Self>) -> Result<()>;
    /// Deletes the key's committed row and releases it.
    async fn delete(self: Box<Self>) -> Result<()>;
    /// Fails when the hold is no longer kept (its session ended): asked
    /// right before a rename or removal.
    async fn alive(&mut self) -> Result<()> {
        Ok(())
    }
    /// Records `record` for the key and releases it.
    async fn record(mut self: Box<Self>, record: Record) -> Result<()> {
        self.set(record).await?;
        self.commit().await
    }
}

/// The production ledger: `ops.file_publications`, one row per key, locked
/// `FOR UPDATE` for the length of a hold, its generations drawn from
/// `ops.file_publication_generation`.
#[derive(Clone, Debug)]
pub struct PgLedger {
    pool: sqlx::PgPool,
    lock_wait: Duration,
}

impl PgLedger {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self {
            pool,
            lock_wait: HOLD_LOCK_WAIT,
        }
    }

    /// This ledger with another [`HOLD_LOCK_WAIT`].
    #[cfg(test)]
    pub(crate) fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }
}

/// A hold's statement error: [`Busy`] when it waited past its lock wait
/// (`lock_not_available`), otherwise the error with `what` as context.
fn hold_error(e: sqlx::Error, namespace: &str, key: &str, what: &str) -> anyhow::Error {
    match &e {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03") => {
            anyhow::Error::from(Busy(format!("{namespace}/{key}"))).context(format!("{what}: {e}"))
        }
        _ => anyhow::Error::from(e).context(format!("{what} of {namespace}/{key}")),
    }
}

/// A row's columns: digest, size and generation.
type Columns = (Option<Vec<u8>>, Option<i64>, i64);

/// A row's columns as a [`Row`]; `None` for a reserved row with no digest.
fn row_of(namespace: &str, key: &str, (sha256, size, generation): Columns) -> Result<Option<Row>> {
    let (Some(sha256), Some(size)) = (sha256, size) else {
        return Ok(None);
    };
    Ok(Some(Row {
        record: Record {
            sha256: sha256
                .try_into()
                .map_err(|_| anyhow::anyhow!("{namespace}/{key}: a digest of another length"))?,
            size: u64::try_from(size).context("a negative recorded size")?,
        },
        generation,
    }))
}

#[async_trait::async_trait]
impl Ledger for PgLedger {
    async fn read(&self, namespace: &str, key: &str) -> Result<Option<Row>> {
        let row: Option<Columns> = sqlx::query_as(
            "SELECT sha256, size, generation \
             FROM ops.file_publications WHERE namespace = $1 AND key = $2",
        )
        .bind(namespace)
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .with_context(|| format!("reading the publication row of {namespace}/{key}"))?;
        match row {
            Some(columns) => row_of(namespace, key, columns),
            None => Ok(None),
        }
    }

    async fn keys_after(
        &self,
        namespace: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        sqlx::query_scalar(
            "SELECT key FROM ops.file_publications \
             WHERE namespace = $1 AND ($2::text IS NULL OR key > $2) AND sha256 IS NOT NULL \
             ORDER BY key LIMIT $3",
        )
        .bind(namespace)
        .bind(after)
        .bind(i64::try_from(limit).context("a batch too large")?)
        .fetch_all(&self.pool)
        .await
        .with_context(|| format!("listing the publication rows of {namespace}"))
    }

    async fn first_from(&self, namespace: &str, from: &str) -> Result<Option<String>> {
        // Byte order, whatever the database's collation: one probe of
        // `file_publications_key_bytes_idx`.
        sqlx::query_scalar(
            "SELECT key FROM ops.file_publications \
             WHERE namespace = $1 AND key COLLATE \"C\" >= $2 AND sha256 IS NOT NULL \
             ORDER BY key COLLATE \"C\" LIMIT 1",
        )
        .bind(namespace)
        .bind(from)
        .fetch_optional(&self.pool)
        .await
        .with_context(|| format!("reading the publication rows of {namespace} from {from}"))
    }

    async fn hold(&self, namespace: &str, key: &str) -> Result<Box<dyn Hold>> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("opening a publication hold")?;
        // How long a publication waits for another writer's hold on its key,
        // and how long the session keeps this hold while its file work runs
        // (the pool's own idle limit is 30 s).
        sqlx::query(
            "SELECT set_config('lock_timeout', $1, true), \
                    set_config('idle_in_transaction_session_timeout', $2, true)",
        )
        .bind(format!("{}ms", self.lock_wait.as_millis()))
        .bind(format!("{}s", HOLD_IDLE_LIMIT.as_secs()))
        .execute(&mut *tx)
        .await?;
        // A row to lock even for a key never published; uncommitted, it
        // disappears again with a hold dropped unsettled. A retirement that
        // commits while the SELECT waits leaves no row: reserve again.
        let mut held = None;
        for _ in 0..RESERVE_ATTEMPTS {
            sqlx::query(
                "INSERT INTO ops.file_publications (namespace, key) VALUES ($1, $2) \
                 ON CONFLICT (namespace, key) DO NOTHING",
            )
            .bind(namespace)
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(|e| hold_error(e, namespace, key, "reserving the publication row"))?;
            held = sqlx::query_as::<_, Columns>(
                "SELECT sha256, size, generation \
                 FROM ops.file_publications WHERE namespace = $1 AND key = $2 FOR UPDATE",
            )
            .bind(namespace)
            .bind(key)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| hold_error(e, namespace, key, "holding the publication row"))?;
            if held.is_some() {
                break;
            }
        }
        let Some(columns) = held else {
            return Err(
                anyhow::Error::from(Busy(format!("{namespace}/{key}"))).context(format!(
                    "the publication row was deleted under {RESERVE_ATTEMPTS} holds"
                )),
            );
        };
        let row = row_of(namespace, key, columns)?;
        Ok(Box::new(PgHold {
            tx,
            namespace: namespace.to_string(),
            key: key.to_string(),
            row,
        }))
    }
}

struct PgHold {
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    namespace: String,
    key: String,
    row: Option<Row>,
}

#[async_trait::async_trait]
impl Hold for PgHold {
    fn row(&self) -> Option<Row> {
        self.row
    }

    async fn set(&mut self, record: Record) -> Result<()> {
        sqlx::query(
            "UPDATE ops.file_publications SET sha256 = $3, size = $4, \
                    generation = nextval('ops.file_publication_generation'), published_at = now() \
             WHERE namespace = $1 AND key = $2",
        )
        .bind(&self.namespace)
        .bind(&self.key)
        .bind(record.sha256.as_slice())
        .bind(i64::try_from(record.size).context("a body too large to record")?)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        self.tx.commit().await.context("committing a publication")
    }

    async fn alive(&mut self) -> Result<()> {
        sqlx::query("SELECT 1")
            .execute(&mut *self.tx)
            .await
            .with_context(|| {
                format!(
                    "the publication hold of {}/{} was lost",
                    self.namespace, self.key
                )
            })?;
        Ok(())
    }

    async fn release(self: Box<Self>) -> Result<()> {
        self.tx
            .rollback()
            .await
            .context("releasing a publication hold")
    }

    async fn delete(mut self: Box<Self>) -> Result<()> {
        sqlx::query("DELETE FROM ops.file_publications WHERE namespace = $1 AND key = $2")
            .bind(&self.namespace)
            .bind(&self.key)
            .execute(&mut *self.tx)
            .await?;
        self.tx.commit().await.context("committing a retirement")
    }
}

/// A check the caller's bytes and a found file must pass.
pub type Verify = Arc<VerifyFn>;

/// A check of a published file's bytes.
pub type VerifyFn = dyn Fn(&[u8]) -> Result<()> + Send + Sync;

#[derive(Clone, Debug)]
pub struct PublishedStore {
    root: PathBuf,
    namespace: &'static str,
    ledger: Arc<dyn Ledger>,
    writers: Arc<tokio::sync::Semaphore>,
    queue: Arc<Queue>,
    writer_deadline: Duration,
    #[cfg(test)]
    faults: Arc<Faults>,
}

/// The publications a store admits: one permit of `count` each, and one
/// permit of `bytes` per body byte (a body larger than the whole bound
/// takes all of them, so it waits for an empty queue rather than forever).
#[derive(Debug)]
struct Queue {
    count: Arc<tokio::sync::Semaphore>,
    bytes: Arc<tokio::sync::Semaphore>,
    max_bytes: u32,
}

impl Queue {
    fn new(count: usize, max_bytes: u64) -> Self {
        let max_bytes = u32::try_from(max_bytes).unwrap_or(u32::MAX);
        Self {
            count: Arc::new(tokio::sync::Semaphore::new(count)),
            bytes: Arc::new(tokio::sync::Semaphore::new(max_bytes as usize)),
            max_bytes,
        }
    }
}

/// One admitted publication's share of its store's [`Queue`], given back
/// when dropped.
struct Admitted {
    _count: tokio::sync::OwnedSemaphorePermit,
    _bytes: Option<tokio::sync::OwnedSemaphorePermit>,
}

/// File faults a test injects into a store's placement.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Faults {
    /// One of the `RENAME_*` values.
    pub(crate) rename: std::sync::atomic::AtomicU8,
    pub(crate) dir_sync_fails: std::sync::atomic::AtomicBool,
    /// Attempts whose lookups of the key (the hash and the reopen) report it
    /// missing whatever is there, as a stale cached miss on a network mount
    /// does; the directory listing still sees the truth.
    pub(crate) stale_absent: std::sync::atomic::AtomicUsize,
    /// Parks a writer holding its key right before its rename or removal.
    pub(crate) before_file_work: Pause,
    /// A retirement fails right after it removes the file, as a crash there.
    pub(crate) fail_after_unlink: std::sync::atomic::AtomicBool,
    /// Opens of a present key by [`PublishedStore::read_blocking`] that fail
    /// with `ESTALE`.
    pub(crate) read_fails: std::sync::atomic::AtomicUsize,
    /// Hashes of a present key by a publication that fail with `ESTALE`
    /// after their open.
    pub(crate) hash_read_fails: std::sync::atomic::AtomicUsize,
    /// Reopens of a present key under a hold that fail with `ESTALE`.
    pub(crate) reopen_fails: std::sync::atomic::AtomicUsize,
    /// A lookup of a missing key by path reports a file, as a stale cached
    /// attribute does after another host removed it; an open sees the truth.
    pub(crate) stale_present: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl Faults {
    /// Spends one of `count`'s faults, if any is left.
    fn spend(count: &std::sync::atomic::AtomicUsize) -> std::io::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        match count.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)) {
            Ok(_) => Err(std::io::Error::from_raw_os_error(libc::ESTALE)),
            Err(_) => Ok(()),
        }
    }
}

/// A one-shot point where a test parks a task and resumes it.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct Pause {
    armed: std::sync::atomic::AtomicBool,
    reached: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[cfg(test)]
impl Pause {
    pub(crate) fn arm(&self) {
        self.armed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Waits until a task parks here.
    pub(crate) async fn reached(&self) {
        self.reached.notified().await;
    }

    pub(crate) fn resume(&self) {
        self.resume.notify_one();
    }

    async fn hit(&self) {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.reached.notify_one();
            self.resume.notified().await;
        }
    }
}

/// The rename takes effect, then reports failure (a retried NFS rename).
#[cfg(test)]
pub(crate) const RENAME_REPORTS_FAILURE: u8 = 1;
/// The rename fails and takes no effect.
#[cfg(test)]
pub(crate) const RENAME_FAILS: u8 = 2;

/// A published key: a valid relative path ([`valid_rel`]) of at most
/// [`MAX_KEY_BYTES`], none of whose segments starts with a dot (so no key
/// names `.staging/` or `.quarantined/`) or is longer than
/// [`MAX_SEGMENT_BYTES`].
pub fn valid_key(rel: &str) -> bool {
    valid_rel(rel)
        && rel.len() <= MAX_KEY_BYTES
        && rel
            .split('/')
            .all(|seg| !seg.starts_with('.') && seg.len() <= MAX_SEGMENT_BYTES)
}

/// `path` as the filesystem resolves it: its deepest existing ancestor
/// canonicalized (links and `..` followed), the rest appended after `.` and
/// `..` are applied lexically. `None` for a relative path.
pub fn resolved(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut rest = Vec::new();
    let mut existing = path;
    let base = loop {
        if let Ok(real) = existing.canonicalize() {
            break real;
        }
        rest.push(existing.file_name()?.to_os_string());
        existing = existing.parent()?;
    };
    let mut out = base;
    for name in rest.into_iter().rev() {
        match Path::new(&name).components().next() {
            Some(Component::ParentDir) => {
                out.pop();
            }
            Some(Component::CurDir) | None => {}
            _ => out.push(name),
        }
    }
    // A missing segment named `..` was kept above as a file name; normalize.
    let mut normal = PathBuf::new();
    for c in out.components() {
        match c {
            Component::ParentDir => {
                normal.pop();
            }
            Component::CurDir => {}
            other => normal.push(other),
        }
    }
    Some(normal)
}

/// Whether `a` and `b` are one directory or one contains the other, as the
/// filesystem resolves them ([`resolved`]): a symbolic link or a `..`
/// cannot hide an overlap. A path that cannot be resolved counts as
/// overlapping, so the caller refuses it.
pub fn overlapping(a: &Path, b: &Path) -> bool {
    match (resolved(a), resolved(b)) {
        (Some(a), Some(b)) => a.starts_with(&b) || b.starts_with(&a),
        _ => true,
    }
}

/// Whether `dir` holds anything: a pod-local store a shared root replaced
/// and left behind.
pub fn left_behind(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
}

/// Logs a pod-local store (`setting`, at `dir`) that the shared root
/// `shared` replaced and that still holds files: the node no longer reads,
/// sweeps or evicts it, and removing it is the operator's.
pub fn warn_left_behind(setting: &str, dir: &Path, shared: &str) {
    if left_behind(dir) {
        tracing::warn!(
            dir = %dir.display(),
            "{setting} is no longer used since {shared} is set, and still holds files; \
             nothing reads or removes them: delete the directory once the shared root serves"
        );
    }
}

/// A key's path is taken by something no key's file can lie under or at: a
/// file where a directory belongs, or a directory where the file belongs.
/// The key provably has no file; a link there proves nothing.
#[derive(Debug)]
struct Occupied;

impl std::fmt::Display for Occupied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the key's path is occupied")
    }
}

impl std::error::Error for Occupied {}

/// What lies at a key's path.
enum Entry {
    Absent,
    File(PathBuf),
}

/// A file at a key as one open of it saw it: what a later reopen compares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    Absent,
    File {
        dev: u64,
        ino: u64,
        size: u64,
        mtime: (i64, i64),
    },
}

impl Seen {
    fn of(md: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt as _;
            Self::File {
                dev: md.dev(),
                ino: md.ino(),
                size: md.size(),
                mtime: (md.mtime(), md.mtime_nsec()),
            }
        }
        #[cfg(not(unix))]
        {
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs() as i64, i64::from(d.subsec_nanos())))
                .unwrap_or_default();
            Self::File {
                dev: 0,
                ino: 0,
                size: md.len(),
                mtime,
            }
        }
    }
}

/// A file found at a key, hashed outside the hold.
#[derive(Clone, Copy, Debug)]
struct Found {
    record: Record,
    /// Whether it passes the caller's check (always, without one).
    passes: bool,
}

/// What a writer holding a key decided.
enum Decision {
    /// Its bytes go over the key.
    Place,
    /// The key already held its bytes.
    Kept,
    /// The key holds these other, healthy bytes.
    Conflict(Record),
}

/// Releases `hold`; a failed release is logged, never the caller's error:
/// the dropped transaction rolls back and its session ends.
async fn let_go(hold: Box<dyn Hold>, rel: &str) {
    if let Err(e) = hold.release().await {
        tracing::warn!(key = rel, error = %format!("{e:#}"), "releasing a publication hold failed");
    }
}

/// Runs blocking filesystem work off the async workers.
async fn blocking<T, F>(work: F) -> Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .context("publication task")?
}

impl PublishedStore {
    /// Opens the existing directory at the absolute `root` as the ledger
    /// namespace `namespace`; a missing, relative or non-directory root is an
    /// error (the operator provisions the durable mount, the node never
    /// invents one). Sweeps old staged files, best effort: a read-only
    /// mount still opens.
    pub fn open(root: PathBuf, namespace: &'static str, ledger: Arc<dyn Ledger>) -> Result<Self> {
        anyhow::ensure!(
            root.is_absolute(),
            "a publication directory must be absolute: {}",
            root.display()
        );
        let real = root.canonicalize().with_context(|| {
            format!(
                "the publication directory {} must already exist",
                root.display()
            )
        })?;
        anyhow::ensure!(
            real.is_dir(),
            "the publication directory {} is no directory",
            root.display()
        );
        let store = Self {
            root: real,
            namespace,
            ledger,
            writers: Arc::new(tokio::sync::Semaphore::new(WRITERS)),
            queue: Arc::new(Queue::new(QUEUED_MAX, QUEUED_MAX_BYTES)),
            writer_deadline: WRITER_DEADLINE,
            #[cfg(test)]
            faults: Arc::default(),
        };
        if let Err(e) = store.sweep_staging() {
            tracing::warn!(root = %store.root.display(), error = %format!("{e:#}"), "sweeping the publication staging directory failed");
        }
        Ok(store)
    }

    /// The canonical root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file of `rel`; `None` for a key that is no valid published key.
    /// Lexical only: reads, publications and retirements check the segments
    /// on the filesystem.
    pub fn path(&self, rel: &str) -> Option<PathBuf> {
        valid_key(rel).then(|| self.root.join(rel))
    }

    #[cfg(test)]
    pub(crate) fn faults(&self) -> &Faults {
        &self.faults
    }

    /// This store with another [`WRITER_DEADLINE`].
    #[cfg(test)]
    pub(crate) fn with_writer_deadline(mut self, deadline: Duration) -> Self {
        self.writer_deadline = deadline;
        self
    }

    /// This store with other [`QUEUED_MAX`] and [`QUEUED_MAX_BYTES`].
    #[cfg(test)]
    pub(crate) fn with_queue_limits(mut self, count: usize, bytes: u64) -> Self {
        self.queue = Arc::new(Queue::new(count, bytes));
        self
    }

    /// The writer permits, for a test to take them all.
    #[cfg(test)]
    pub(crate) fn writers(&self) -> &Arc<tokio::sync::Semaphore> {
        &self.writers
    }

    /// Admits a publication of `len` bytes: waits for room, or with
    /// `refuse` answers [`Overloaded`] at once when there is none (and for a
    /// body larger than the whole bound).
    async fn admit(&self, rel: &str, len: usize, refuse: bool) -> Result<Admitted> {
        let queue = &self.queue;
        let overloaded = || anyhow::Error::from(Overloaded(rel.to_string()));
        let want = u32::try_from(len).unwrap_or(u32::MAX);
        if refuse {
            if want > queue.max_bytes {
                return Err(overloaded());
            }
            let count = queue
                .count
                .clone()
                .try_acquire_owned()
                .map_err(|_| overloaded())?;
            let bytes = match want {
                0 => None,
                want => Some(
                    queue
                        .bytes
                        .clone()
                        .try_acquire_many_owned(want)
                        .map_err(|_| overloaded())?,
                ),
            };
            return Ok(Admitted {
                _count: count,
                _bytes: bytes,
            });
        }
        let closed = "publication admissions closed";
        let count = queue.count.clone().acquire_owned().await.context(closed)?;
        let bytes = match want.min(queue.max_bytes) {
            0 => None,
            want => Some(
                queue
                    .bytes
                    .clone()
                    .acquire_many_owned(want)
                    .await
                    .context(closed)?,
            ),
        };
        Ok(Admitted {
            _count: count,
            _bytes: bytes,
        })
    }

    /// Resolves `rel` beneath the root without following any link: every
    /// directory segment must be a real directory (created when `create`),
    /// and the key itself a regular file or absent.
    fn entry(&self, rel: &str, create: bool) -> Result<Entry> {
        let target = self
            .path(rel)
            .with_context(|| format!("invalid published key {rel:?}"))?;
        let mut dir = self.root.clone();
        let segments: Vec<&str> = rel.split('/').collect();
        for seg in &segments[..segments.len() - 1] {
            dir.push(seg);
            match std::fs::symlink_metadata(&dir) {
                Ok(md) if md.file_type().is_dir() => {}
                Ok(md) => {
                    let refused = format!(
                        "{} is a link or a file, not a directory of {}",
                        dir.display(),
                        self.root.display()
                    );
                    return Err(match md.file_type().is_symlink() {
                        true => anyhow::anyhow!(refused),
                        false => anyhow::Error::new(Occupied).context(refused),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(Entry::Absent);
                    }
                    match std::fs::create_dir(&dir) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                            anyhow::ensure!(
                                std::fs::symlink_metadata(&dir)?.file_type().is_dir(),
                                "{} is a link or a file, not a directory",
                                dir.display()
                            );
                        }
                        Err(e) => {
                            return Err(e).with_context(|| format!("creating {}", dir.display()));
                        }
                    }
                }
                Err(e) => return Err(e).with_context(|| format!("inspecting {}", dir.display())),
            }
        }
        match std::fs::symlink_metadata(&target) {
            Ok(md) if md.file_type().is_file() => Ok(Entry::File(target)),
            Ok(md) => {
                let refused = format!("{} is a link or a directory, not a file", target.display());
                Err(match md.file_type().is_symlink() {
                    true => anyhow::anyhow!(refused),
                    false => anyhow::Error::new(Occupied).context(refused),
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(test)]
                if self
                    .faults
                    .stale_present
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    return Ok(Entry::File(target));
                }
                Ok(Entry::Absent)
            }
            Err(e) => Err(e).with_context(|| format!("inspecting {}", target.display())),
        }
    }

    /// Whether a lookup by path finds the key's file. On a shared mount it
    /// may answer from a cached attribute; [`Self::opens`] asks the server.
    pub fn contains(&self, rel: &str) -> bool {
        matches!(self.entry(rel, false), Ok(Entry::File(_)))
    }

    /// Whether an open of the key's file finds a regular file: an open
    /// revalidates with the server where a lookup by path may answer from a
    /// cache after another host removed the file. An open that fails is no.
    pub fn opens_blocking(&self, rel: &str) -> bool {
        let Ok(Entry::File(path)) = self.entry(rel, false) else {
            return false;
        };
        open_no_follow(&path)
            .and_then(|file| file.metadata())
            .is_ok_and(|md| md.is_file())
    }

    /// [`Self::opens_blocking`] off the async runtime; an open that cannot
    /// run is no.
    pub async fn opens(&self, rel: &str) -> bool {
        let store = self.clone();
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || store.opens_blocking(&rel))
            .await
            .unwrap_or(false)
    }

    /// [`Self::contains`] off the async runtime; a lookup that cannot run is no.
    pub async fn present(&self, rel: &str) -> bool {
        let store = self.clone();
        let rel = rel.to_string();
        tokio::task::spawn_blocking(move || store.contains(&rel))
            .await
            .unwrap_or(false)
    }

    /// The published bytes; `None` when the key has no file, can have none
    /// (a file where one of its directories belongs, a directory in its
    /// place) or is no valid key. A file that could not be read, or a link
    /// in its place or path,
    /// is [`Unreadable`]. A read that fails with `ESTALE` (the file was
    /// removed or replaced by another host) resolves and opens the key once
    /// more: a retired key then reads absent, a replaced one its new file.
    pub fn read_blocking(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        if self.path(rel).is_none() {
            return Ok(None);
        }
        let read = match self.read_once(rel) {
            Err(e)
                if e.chain()
                    .any(|cause| cause.downcast_ref().is_some_and(stale)) =>
            {
                tracing::debug!(key = rel, "published file went stale; reading it again");
                self.read_once(rel)
            }
            read => read,
        };
        read.map_err(|e| {
            tracing::warn!(key = rel, error = %format!("{e:#}"), "published file unreadable");
            e.context(Unreadable(rel.to_string()))
        })
    }

    /// One resolve, open and whole read of `rel`.
    fn read_once(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        let path = match self.entry(rel, false) {
            Ok(Entry::File(path)) => path,
            Ok(Entry::Absent) => return Ok(None),
            Err(e) if e.is::<Occupied>() => return Ok(None),
            Err(e) => return Err(e),
        };
        let read = || -> std::io::Result<Vec<u8>> {
            #[cfg(test)]
            Faults::spend(&self.faults.read_fails)?;
            read_all(open_no_follow(&path)?)
        };
        match read() {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// [`Self::read_blocking`] off the async runtime.
    pub async fn read(&self, rel: &str) -> Result<Option<Vec<u8>>> {
        let store = self.clone();
        let key = rel.to_string();
        tokio::task::spawn_blocking(move || store.read_blocking(&key))
            .await
            .map_err(|e| anyhow::Error::from(e).context(Unreadable(rel.to_string())))?
    }

    /// The published bytes when `verify` accepts them. A file it refuses is
    /// reported absent and left in place: a read never changes the store,
    /// and only a [`Self::repair`] replaces a corrupt file. A file that
    /// could not be read is [`Unreadable`], as in [`Self::read_blocking`].
    pub async fn read_verified<V>(&self, rel: &str, verify: V) -> Result<Option<Vec<u8>>>
    where
        V: FnOnce(&[u8]) -> Result<()> + Send + 'static,
    {
        let store = self.clone();
        let key = rel.to_string();
        tokio::task::spawn_blocking(move || {
            let Some(bytes) = store.read_blocking(&key)? else {
                return Ok(None);
            };
            match verify(&bytes) {
                Ok(()) => Ok(Some(bytes)),
                Err(e) => {
                    tracing::error!(key = %key, error = %format!("{e:#}"), "published file failed verification, not served");
                    Ok(None)
                }
            }
        })
        .await
        .map_err(|e| anyhow::Error::from(e).context(Unreadable(rel.to_string())))?
    }

    /// What the ledger records for `rel`: a plain read of its row, no lock.
    pub async fn recorded(&self, rel: &str) -> Result<Option<Record>> {
        Ok(self
            .ledger
            .read(self.namespace, rel)
            .await?
            .map(|row| row.record))
    }

    /// At most `limit` recorded keys after `after` in key order (`None`:
    /// from the first): a plain read, no lock.
    pub async fn recorded_keys(&self, after: Option<&str>, limit: usize) -> Result<Vec<String>> {
        self.ledger.keys_after(self.namespace, after, limit).await
    }

    /// Whether the ledger records a key that starts with `prefix`: a plain
    /// read, no lock.
    pub async fn records_under(&self, prefix: &str) -> Result<bool> {
        let first = self.ledger.first_from(self.namespace, prefix).await?;
        Ok(first.is_some_and(|key| key.starts_with(prefix)))
    }

    /// Publishes `bytes`, already verified by the caller, under the
    /// immutable key `rel` (see the module docs), in a task of its own:
    /// identical bytes already there are kept, other healthy bytes are a
    /// [`Outcome::Conflict`], and a file that no longer matches its own
    /// record is replaced. A key that changed under every attempt is
    /// [`Busy`]. Waits, before staging anything, while the store already
    /// holds its most publications.
    pub async fn publish(&self, rel: &str, bytes: bytes::Bytes) -> Result<Outcome> {
        self.settle_detached(rel, bytes, None, false).await
    }

    /// [`Self::publish`] for a read-through that serves its body either way:
    /// a store that already holds its most publications refuses at once with
    /// [`Overloaded`], nothing staged.
    pub async fn try_publish(&self, rel: &str, bytes: bytes::Bytes) -> Result<Outcome> {
        self.settle_detached(rel, bytes, None, true).await
    }

    /// [`Self::publish`] from a blocking thread of the runtime (a bake
    /// harvest, an import), never from an async task.
    pub fn publish_blocking(&self, rel: &str, bytes: &[u8]) -> Result<Outcome> {
        tokio::runtime::Handle::current()
            .block_on(self.publish(rel, bytes::Bytes::copy_from_slice(bytes)))
    }

    /// Publishes `bytes` under the immutable key `rel` like [`Self::publish`],
    /// with `verify` as the key's check: a file there that `verify` refuses
    /// is replaced, and an unrecorded one it accepts is adopted. `bytes` must
    /// pass `verify` themselves, or nothing is touched.
    pub async fn repair<V>(&self, rel: &str, bytes: bytes::Bytes, verify: V) -> Result<Outcome>
    where
        V: Fn(&[u8]) -> Result<()> + Send + Sync + 'static,
    {
        self.settle_detached(rel, bytes, Some(Arc::new(verify)), false)
            .await
    }

    /// [`Self::settle`] in a task of its own, run to its end even when the
    /// caller is dropped, so a hold is never released while its rename runs
    /// and a staged file is always removed. Admitted first ([`Self::admit`]),
    /// before anything is staged; the admission ends once the staged file is
    /// gone.
    async fn settle_detached(
        &self,
        rel: &str,
        bytes: bytes::Bytes,
        verify: Option<Verify>,
        refuse: bool,
    ) -> Result<Outcome> {
        let admitted = self.admit(rel, bytes.len(), refuse).await?;
        let store = self.clone();
        let rel = rel.to_string();
        tokio::spawn(async move {
            let _admitted = admitted;
            store.settle(&rel, bytes, verify).await
        })
        .await
        .context("publication task")?
    }

    async fn settle(
        &self,
        rel: &str,
        bytes: bytes::Bytes,
        verify: Option<Verify>,
    ) -> Result<Outcome> {
        if let Some(verify) = &verify {
            verify(&bytes).with_context(|| {
                format!("refusing to publish {rel} with bytes that fail their check")
            })?;
        }
        anyhow::ensure!(valid_key(rel), "invalid published key {rel:?}");
        let offered = Record::of(&bytes);
        // Started before staging: the staged file is never older than this.
        let deadline = std::time::Instant::now() + self.writer_deadline;
        // The bytes are on the mount before the key is read or held.
        let staged = {
            let store = self.clone();
            let rel = rel.to_string();
            blocking(move || {
                store.entry(&rel, true)?;
                store.stage(&bytes)
            })
            .await?
        };
        let settled = self
            .settle_staged(rel, &staged, offered, verify, deadline)
            .await;
        // Renamed into place, the staged file is gone; otherwise it goes now.
        let _ = blocking(move || {
            match std::fs::remove_file(&staged) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    tracing::warn!(path = %staged.display(), error = %e, "staged publication left behind");
                }
                _ => {}
            }
            Ok(())
        })
        .await;
        settled
    }

    async fn settle_staged(
        &self,
        rel: &str,
        staged: &Path,
        offered: Record,
        verify: Option<Verify>,
        deadline: std::time::Instant,
    ) -> Result<Outcome> {
        let late = || {
            anyhow::anyhow!(
                "the publication of {rel} passed its {:?} deadline; nothing was placed",
                self.writer_deadline
            )
        };
        for attempt in 1..=ATTEMPTS {
            let stale = self.stale_lookup();
            // Outside any transaction: the row, then the file.
            let read = self.ledger.read(self.namespace, rel).await?;
            let hashed = {
                let store = self.clone();
                let (rel, verify) = (rel.to_string(), verify.clone());
                blocking(move || store.hash_found(&rel, verify.as_deref(), stale)).await?
            };
            let Some((seen, found)) = hashed else {
                tracing::debug!(
                    key = rel,
                    attempt,
                    "published file removed or replaced while it was hashed; starting again"
                );
                continue;
            };
            // A recorded file that looks missing may be a stale cached miss;
            // the listing comes after the row read, so a later placement
            // still shows as a changed generation.
            if read.is_some() && seen == Seen::Absent && {
                let store = self.clone();
                let rel = rel.to_string();
                blocking(move || store.listed(&rel)).await?
            } {
                tracing::debug!(
                    key = rel,
                    attempt,
                    "a recorded file looked missing but is listed; starting again"
                );
                continue;
            }
            let _permit = match tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.writers.acquire(),
            )
            .await
            {
                Ok(permit) => permit.context("publication writers closed")?,
                Err(_) => return Err(late()),
            };
            let mut hold = self.ledger.hold(self.namespace, rel).await?;
            let held_at = std::time::Instant::now();
            if hold.row().map(|row| row.generation) != read.map(|row| row.generation) {
                tracing::debug!(
                    key = rel,
                    attempt,
                    "publication row changed since it was read"
                );
                let_go(hold, rel).await;
                continue;
            }
            let reopened = {
                let store = self.clone();
                let rel = rel.to_string();
                blocking(move || store.reopen(&rel, stale)).await
            };
            match reopened {
                Ok(Some(now)) if now == seen => {}
                Ok(_) => {
                    tracing::debug!(
                        key = rel,
                        attempt,
                        "published file changed since it was hashed"
                    );
                    let_go(hold, rel).await;
                    continue;
                }
                Err(e) => {
                    let_go(hold, rel).await;
                    return Err(e);
                }
            }
            let recorded = hold.row().map(|row| row.record);
            return match decide(rel, offered, recorded, found) {
                Decision::Place => {
                    // In the row before the file moves: a failed rename rolls
                    // it back, and a placed file never stays behind an older
                    // record.
                    if let Err(e) = hold.set(offered).await {
                        let_go(hold, rel).await;
                        return Err(e);
                    }
                    if let Err(e) = self.still_held(&mut hold, rel).await {
                        let_go(hold, rel).await;
                        return Err(e);
                    }
                    let store = self.clone();
                    let (key, staged) = (rel.to_string(), staged.to_path_buf());
                    let late = late();
                    let placed = blocking(move || {
                        anyhow::ensure!(
                            held_at.elapsed() < HOLD_BUDGET,
                            "the publication hold of {key} is too old to place its bytes"
                        );
                        if std::time::Instant::now() >= deadline {
                            return Err(late);
                        }
                        store.place(&key, &staged, offered)
                    })
                    .await;
                    if let Err(e) = placed {
                        let_go(hold, rel).await;
                        return Err(e);
                    }
                    if let Err(e) = hold.commit().await {
                        tracing::error!(
                            key = rel,
                            error = %format!("{e:#}"),
                            "a placed publication was not recorded; the next publication of the key repairs it"
                        );
                        return Err(e.context(format!("recording the publication of {rel}")));
                    }
                    Ok(Outcome::Placed)
                }
                Decision::Kept => {
                    if recorded == Some(offered) {
                        let_go(hold, rel).await;
                    } else {
                        hold.record(offered).await?;
                    }
                    Ok(Outcome::Kept)
                }
                Decision::Conflict(found) => {
                    if recorded.is_none() {
                        hold.record(found).await?;
                    } else {
                        let_go(hold, rel).await;
                    }
                    Ok(Outcome::Conflict(found))
                }
            };
        }
        Err(Busy(rel.to_string()).into())
    }

    /// Whether this attempt's lookups stand for a stale cached miss (tests
    /// only, [`Faults::stale_absent`]).
    fn stale_lookup(&self) -> bool {
        #[cfg(test)]
        return self
            .faults
            .stale_absent
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |n| n.checked_sub(1),
            )
            .is_ok();
        #[cfg(not(test))]
        false
    }

    /// The last step before a writer renames or removes under `hold`: the
    /// hold must still be kept (its session not ended by a failover, an
    /// idle limit or an operator), or the writer acts on nothing.
    async fn still_held(&self, hold: &mut Box<dyn Hold>, rel: &str) -> Result<()> {
        #[cfg(test)]
        self.faults.before_file_work.hit().await;
        hold.alive()
            .await
            .map_err(|e| anyhow::Error::from(Busy(rel.to_string())).context(format!("{e:#}")))
    }

    /// The file at `rel` as one open of it sees it, hashed (and checked by
    /// `verify`) from that open; no file is [`Seen::Absent`]. `None` when the
    /// file was removed or replaced under that open ([`vanished`]): it
    /// changed since it was read. `stale` stands for a lookup answered from
    /// a cached miss (tests only).
    fn hash_found(
        &self,
        rel: &str,
        verify: Option<&VerifyFn>,
        stale: bool,
    ) -> Result<Option<(Seen, Option<Found>)>> {
        let Entry::File(target) = self.entry(rel, true)? else {
            return Ok(Some((Seen::Absent, None)));
        };
        if stale {
            return Ok(Some((Seen::Absent, None)));
        }
        let mut file = match open_no_follow(&target) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Some((Seen::Absent, None)));
            }
            Err(e) if vanished(&e) => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("opening {}", target.display())),
        };
        let mut hashed = || -> std::io::Result<(Seen, Found)> {
            #[cfg(test)]
            Faults::spend(&self.faults.hash_read_fails)?;
            let seen = Seen::of(&file.metadata()?);
            let found = match verify {
                Some(verify) => {
                    let bytes = read_all(&mut file)?;
                    Found {
                        record: Record::of(&bytes),
                        passes: verify(&bytes).is_ok(),
                    }
                }
                None => Found {
                    record: hash_reader(&mut file)?,
                    passes: true,
                },
            };
            Ok((seen, found))
        };
        match hashed() {
            Ok((seen, found)) => Ok(Some((seen, Some(found)))),
            Err(e) if vanished(&e) => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {} to compare it", target.display())),
        }
    }

    /// The file at `rel` reopened, without reading it; `None` when it was
    /// removed or replaced under the reopen ([`vanished`]). `stale` as in
    /// [`Self::hash_found`].
    fn reopen(&self, rel: &str, stale: bool) -> Result<Option<Seen>> {
        let Entry::File(target) = self.entry(rel, false)? else {
            return Ok(Some(Seen::Absent));
        };
        if stale {
            return Ok(Some(Seen::Absent));
        }
        let reopened = || -> std::io::Result<Seen> {
            #[cfg(test)]
            Faults::spend(&self.faults.reopen_fails)?;
            Ok(Seen::of(&open_no_follow(&target)?.metadata()?))
        };
        match reopened() {
            Ok(seen) => Ok(Some(seen)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(Seen::Absent)),
            Err(e) if vanished(&e) => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reopening {}", target.display())),
        }
    }

    /// Whether a listing of the key's directory names the key: a READDIR
    /// goes to the server, where a lookup by path may be answered from a
    /// cached miss. Stops at the first match.
    fn listed(&self, rel: &str) -> Result<bool> {
        let target = self.root.join(rel);
        let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
            return Ok(false);
        };
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e).with_context(|| format!("listing {}", dir.display())),
        };
        for entry in entries {
            if entry
                .with_context(|| format!("listing {}", dir.display()))?
                .file_name()
                == name
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Renames the synced `staged` file over `rel` and syncs its directory.
    /// A rename that reports failure counts as done when the target holds
    /// exactly `offered`; a failed directory sync is an error.
    fn place(&self, rel: &str, staged: &Path, offered: Record) -> Result<()> {
        let target = self.root.join(rel);
        let parent = target.parent().context("a published key has a parent")?;
        if let Err(e) = self.rename_staged(staged, &target) {
            if !holds(&target, offered) {
                return Err(e).with_context(|| format!("publishing {}", target.display()));
            }
            tracing::warn!(
                path = %target.display(),
                error = %e,
                "a rename reported failure after it took effect; its target holds the offered bytes"
            );
        }
        self.sync_parent(parent)
            .with_context(|| format!("syncing {} after a publication", parent.display()))
    }

    fn rename_staged(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        #[cfg(test)]
        match self.faults.rename.load(std::sync::atomic::Ordering::SeqCst) {
            RENAME_REPORTS_FAILURE => {
                std::fs::rename(from, to)?;
                return Err(std::io::Error::other(
                    "injected: the rename reported failure",
                ));
            }
            RENAME_FAILS => return Err(std::io::Error::other("injected: the rename failed")),
            _ => {}
        }
        std::fs::rename(from, to)
    }

    fn sync_parent(&self, dir: &Path) -> std::io::Result<()> {
        #[cfg(test)]
        if self
            .faults
            .dir_sync_fails
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(std::io::Error::other("injected: the directory sync failed"));
        }
        sync_dir(dir)
    }

    /// Renames `bytes` over `rel` with no hold and no record: a test's
    /// stand-in for a file another writer left.
    #[cfg(test)]
    pub(crate) fn place_unrecorded(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        self.entry(rel, true)?;
        let target = self.root.join(rel);
        let staged = self.stage(bytes)?;
        std::fs::rename(&staged, &target)?;
        Ok(())
    }

    fn staging_dir(&self) -> PathBuf {
        self.root.join(STAGING_DIR)
    }

    /// Writes and syncs `bytes` to a new file under [`STAGING_DIR`].
    fn stage(&self, bytes: &[u8]) -> Result<PathBuf> {
        let dir = self.staging_dir();
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
        }
        anyhow::ensure!(
            std::fs::symlink_metadata(&dir)?.file_type().is_dir(),
            "{} is a link or a file, not a directory",
            dir.display()
        );
        let staged = dir.join(uuid::Uuid::new_v4().simple().to_string());
        if let Err(e) = write_synced(&staged, bytes) {
            let _ = std::fs::remove_file(&staged);
            return Err(e);
        }
        Ok(staged)
    }

    /// Removes the regular files directly under [`STAGING_DIR`] older than
    /// [`STAGING_MAX_AGE`], and nothing else (no link, no directory, nothing
    /// under `.quarantined/`); returns how many it removed. A file that
    /// cannot be removed is logged and skipped. [`Self::open`] and
    /// [`Self::spawn_staging_sweep`] run it; no live writer's file is that old
    /// ([`WRITER_DEADLINE`]).
    pub fn sweep_staging(&self) -> Result<usize> {
        self.sweep_staging_older_than(STAGING_MAX_AGE)
    }

    /// Runs [`Self::sweep_staging`] every [`STAGING_SWEEP_INTERVAL`] as the
    /// periodic job `name`, on each pod.
    pub fn spawn_staging_sweep(&self, jobs: &crate::jobs::Jobs, name: &'static str) {
        let store = self.clone();
        jobs.spawn_periodic(
            name,
            crate::jobs::PeriodicCfg::every(STAGING_SWEEP_INTERVAL).after_first_interval(),
            move |ctx| {
                let store = store.clone();
                async move {
                    let removed = tokio::task::spawn_blocking(move || store.sweep_staging())
                        .await
                        .context("publication staging sweep")??;
                    ctx.progress(format!("removed {removed} stale staged files"));
                    Ok(())
                }
            },
        );
    }

    fn sweep_staging_older_than(&self, max_age: Duration) -> Result<usize> {
        let dir = self.staging_dir();
        match std::fs::symlink_metadata(&dir) {
            Ok(md) if md.file_type().is_dir() => {}
            Ok(_) => anyhow::bail!("{} is a link or a file, not a directory", dir.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e).with_context(|| format!("inspecting {}", dir.display())),
        }
        let now = std::time::SystemTime::now();
        let mut removed = 0;
        for entry in
            std::fs::read_dir(&dir).with_context(|| format!("listing {}", dir.display()))?
        {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            let Ok(md) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !md.file_type().is_file() {
                continue;
            }
            let old = md
                .modified()
                .ok()
                .and_then(|at| now.duration_since(at).ok())
                .is_some_and(|age| age >= max_age);
            if !old {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "removing a stale staged publication failed");
                }
            }
        }
        Ok(removed)
    }

    /// Explicit retirement of the key `rel` by its publisher, in a task of
    /// its own: under the key's hold the file is removed, the directory
    /// synced and the row deleted, so no publication interleaves (one that
    /// read the row before finds it gone and starts again). `Ok(false)` when
    /// no file was there; its row, if any, is deleted all the same. A failure
    /// after the removal keeps the row, which then records a missing file:
    /// the next publication refills it and the next retirement deletes it. A
    /// hold older than [`HOLD_BUDGET`], or one whose session ended, removes
    /// nothing. Nothing calls this on a byte budget or pod eviction.
    pub async fn retire(&self, rel: &str) -> Result<bool> {
        self.retire_with(rel, None).await
    }

    /// [`Self::retire`] unless `kept`, asked under the key's hold, answers
    /// true: then nothing is removed and the answer is `Ok(false)`. A writer
    /// that holds the key's row `FOR SHARE` in the transaction of the fact
    /// `kept` reads is waited for, so `kept` sees that fact committed.
    pub async fn retire_unless(&self, rel: &str, kept: KeptCheck) -> Result<bool> {
        self.retire_with(rel, Some(kept)).await
    }

    async fn retire_with(&self, rel: &str, kept: Option<KeptCheck>) -> Result<bool> {
        anyhow::ensure!(valid_key(rel), "invalid published key {rel:?}");
        let store = self.clone();
        let rel = rel.to_string();
        tokio::spawn(async move { store.retire_held(&rel, kept).await })
            .await
            .context("retirement task")?
    }

    async fn retire_held(&self, rel: &str, kept: Option<KeptCheck>) -> Result<bool> {
        // A writer like a publication, permit before hold.
        let _permit = self
            .writers
            .acquire()
            .await
            .context("publication writers closed")?;
        let mut hold = self.ledger.hold(self.namespace, rel).await?;
        if let Some(kept) = kept {
            match kept.await {
                Ok(false) => {}
                Ok(true) => {
                    let_go(hold, rel).await;
                    return Ok(false);
                }
                Err(e) => {
                    let_go(hold, rel).await;
                    return Err(e);
                }
            }
        }
        let held_at = std::time::Instant::now();
        let stale = self.stale_lookup();
        // A lookup may answer from a stale cached miss; a listing asks the
        // server, and a listed file is removed all the same.
        let found = {
            let store = self.clone();
            let rel = rel.to_string();
            blocking(move || {
                Ok(match store.entry(&rel, false)? {
                    Entry::File(target) if !stale => Some((target, false)),
                    _ if store.listed(&rel)? => Some((store.root.join(&rel), true)),
                    _ => None,
                })
            })
            .await
        };
        let removed = match found {
            Ok(None) => Ok(false),
            Err(e) => Err(e),
            // The session is asked after the lookup, right before the removal.
            Ok(Some((target, listed))) => match self.still_held(&mut hold, rel).await {
                Err(e) => Err(e),
                Ok(()) => {
                    let store = self.clone();
                    let rel = rel.to_string();
                    blocking(move || store.remove_held(&rel, &target, listed, held_at)).await
                }
            },
        };
        match removed {
            Ok(removed) => {
                if hold.row().is_some() {
                    // Removed or not, a failed delete is the caller's error:
                    // the row still records a file that is gone.
                    hold.delete()
                        .await
                        .with_context(|| format!("deleting the row of the retired {rel}"))?;
                } else {
                    let_go(hold, rel).await;
                }
                Ok(removed)
            }
            Err(e) => {
                let_go(hold, rel).await;
                Err(e)
            }
        }
    }

    /// Removes the retired key's file under its hold and syncs the
    /// directory; `Ok(false)` when it was already gone.
    fn remove_held(
        &self,
        rel: &str,
        target: &Path,
        listed: bool,
        held_at: std::time::Instant,
    ) -> Result<bool> {
        anyhow::ensure!(
            held_at.elapsed() < HOLD_BUDGET,
            "the retirement hold of {rel} is too old to remove its file"
        );
        match std::fs::remove_file(target) {
            Ok(()) => {
                #[cfg(test)]
                anyhow::ensure!(
                    !self
                        .faults
                        .fail_after_unlink
                        .swap(false, std::sync::atomic::Ordering::SeqCst),
                    "injected: the retirement failed after its unlink"
                );
                if let Some(parent) = target.parent() {
                    self.sync_parent(parent)
                        .with_context(|| format!("syncing after retiring {}", target.display()))?;
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && listed => {
                Err(anyhow::Error::from(Busy(rel.to_string())).context(format!(
                    "{} is listed but could not be removed",
                    target.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("retiring {}", target.display())),
        }
    }
}

/// The decision of a writer holding `rel` on what it hashed (see the module
/// docs).
fn decide(rel: &str, offered: Record, recorded: Option<Record>, found: Option<Found>) -> Decision {
    let Some(found) = found else {
        if let Some(lost) = recorded.filter(|lost| *lost != offered) {
            tracing::error!(
                key = rel,
                lost_size = lost.size,
                offered_size = offered.size,
                "refilling a lost published file with other bytes than it recorded"
            );
        }
        return Decision::Place;
    };
    if found.record == offered {
        return Decision::Kept;
    }
    let matches_record = recorded.is_none_or(|recorded| recorded == found.record);
    if found.passes && matches_record {
        return Decision::Conflict(found.record);
    }
    tracing::warn!(
        key = rel,
        fails_check = !found.passes,
        differs_from_record = !matches_record,
        "replacing a corrupt published file"
    );
    Decision::Place
}

/// Whether `e` is NFS's `ESTALE`: the file behind a descriptor or a cached
/// handle was removed or replaced by another host.
fn stale(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(libc::ESTALE)
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

/// Whether `e` says the file a writer was reading is no longer the key's.
fn vanished(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound || stale(e)
}

/// Everything `reader` yields; an error drops what was read.
fn read_all(mut reader: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The digest and size of everything `reader` yields.
fn hash_reader(reader: &mut impl std::io::Read) -> std::io::Result<Record> {
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok(Record {
        sha256: hasher.finalize().into(),
        size,
    })
}

/// Whether the file at `target` holds exactly `expected`: its size, then its
/// SHA-256.
fn holds(target: &Path, expected: Record) -> bool {
    let Ok(mut file) = open_no_follow(target) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|md| md.is_file() && md.len() == expected.size)
    {
        return false;
    }
    hash_reader(&mut file).is_ok_and(|found| found == expected)
}

fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    options.open(path)
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("creating {}", path.display()))?;
    f.write_all(bytes)
        .with_context(|| format!("writing {}", path.display()))?;
    f.sync_all()
        .with_context(|| format!("syncing {}", path.display()))
}

/// Makes a rename in `dir` durable. Only Unix can open a directory to sync it.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// A process-local [`Ledger`] for tests, with [`PgLedger`]'s semantics: one
/// async mutex per key for holds, committed rows read without it, and one
/// generation counter for the whole ledger, drawn by every [`Hold::set`];
/// [`Hold::delete`] removes the row.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct MemoryLedger {
    locks: parking_lot::Mutex<std::collections::HashMap<MemoryKey, Arc<tokio::sync::Mutex<()>>>>,
    rows: MemoryRows,
    generation: Arc<std::sync::atomic::AtomicI64>,
}

#[cfg(test)]
type MemoryKey = (String, String);

/// Each key's committed row.
#[cfg(test)]
type MemoryRows = Arc<parking_lot::Mutex<std::collections::BTreeMap<MemoryKey, Row>>>;

#[cfg(test)]
impl MemoryLedger {
    pub(crate) fn shared() -> Arc<dyn Ledger> {
        Arc::new(Self::default())
    }

    /// Holds `keys` of `namespace`, in key order, until the guards drop,
    /// and answers whether each has a row: a reader's `FOR SHARE`.
    pub(crate) async fn hold_present(
        &self,
        namespace: &str,
        keys: &[String],
    ) -> (Vec<tokio::sync::OwnedMutexGuard<()>>, bool) {
        let mut keys = keys.to_vec();
        keys.sort_unstable();
        keys.dedup();
        let mut held = Vec::new();
        let mut present = true;
        for key in keys {
            let id = (namespace.to_string(), key);
            let lock = self.locks.lock().entry(id.clone()).or_default().clone();
            held.push(lock.lock_owned().await);
            present &= self.rows.lock().contains_key(&id);
        }
        (held, present)
    }
}

/// A ledger whose database is unreachable: every read and hold fails.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct DownLedger;

#[cfg(test)]
#[async_trait::async_trait]
impl Ledger for DownLedger {
    async fn read(&self, _namespace: &str, _key: &str) -> Result<Option<Row>> {
        anyhow::bail!("the publication ledger is unreachable")
    }

    async fn hold(&self, _namespace: &str, _key: &str) -> Result<Box<dyn Hold>> {
        anyhow::bail!("the publication ledger is unreachable")
    }

    async fn keys_after(&self, _: &str, _: Option<&str>, _: usize) -> Result<Vec<String>> {
        anyhow::bail!("the publication ledger is unreachable")
    }

    async fn first_from(&self, _: &str, _: &str) -> Result<Option<String>> {
        anyhow::bail!("the publication ledger is unreachable")
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl Ledger for MemoryLedger {
    async fn read(&self, namespace: &str, key: &str) -> Result<Option<Row>> {
        Ok(self
            .rows
            .lock()
            .get(&(namespace.to_string(), key.to_string()))
            .copied())
    }

    async fn hold(&self, namespace: &str, key: &str) -> Result<Box<dyn Hold>> {
        let key = (namespace.to_string(), key.to_string());
        let lock = self.locks.lock().entry(key.clone()).or_default().clone();
        let guard = lock.lock_owned().await;
        let row = self.rows.lock().get(&key).copied();
        Ok(Box::new(MemoryHold {
            key,
            row,
            pending: None,
            rows: self.rows.clone(),
            generation: self.generation.clone(),
            _guard: guard,
        }))
    }

    async fn keys_after(
        &self,
        namespace: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        Ok(self
            .rows
            .lock()
            .keys()
            .filter(|(ns, key)| ns == namespace && after.is_none_or(|after| key.as_str() > after))
            .map(|(_, key)| key.clone())
            .take(limit)
            .collect())
    }

    async fn first_from(&self, namespace: &str, from: &str) -> Result<Option<String>> {
        Ok(self
            .rows
            .lock()
            .keys()
            .find(|(ns, key)| ns == namespace && key.as_str() >= from)
            .map(|(_, key)| key.clone()))
    }

    fn memory(&self) -> Option<&MemoryLedger> {
        Some(self)
    }
}

#[cfg(test)]
struct MemoryHold {
    key: MemoryKey,
    row: Option<Row>,
    pending: Option<Row>,
    rows: MemoryRows,
    generation: Arc<std::sync::atomic::AtomicI64>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

#[cfg(test)]
impl MemoryHold {
    fn next_generation(&self) -> i64 {
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl Hold for MemoryHold {
    fn row(&self) -> Option<Row> {
        self.row
    }

    async fn set(&mut self, record: Record) -> Result<()> {
        self.pending = Some(Row {
            record,
            generation: self.next_generation(),
        });
        Ok(())
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        if let Some(row) = self.pending {
            self.rows.lock().insert(self.key.clone(), row);
        }
        Ok(())
    }

    async fn release(self: Box<Self>) -> Result<()> {
        Ok(())
    }

    async fn delete(self: Box<Self>) -> Result<()> {
        self.rows.lock().remove(&self.key);
        Ok(())
    }
}

pub mod manifests;

/// A Postgres-only test found no `CATALYST_TEST_DATABASE_URL`: skipped
/// locally, a failure in CI, where a skipped test would pass unseen.
#[cfg(test)]
pub(crate) fn no_test_database() {
    assert!(
        std::env::var_os("GITHUB_ACTIONS").is_none(),
        "this test requires CATALYST_TEST_DATABASE_URL in CI"
    );
    eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod edges;

#[cfg(test)]
mod two_process;
