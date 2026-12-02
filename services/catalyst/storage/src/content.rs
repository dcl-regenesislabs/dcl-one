use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use tracing::{debug, warn};

use super::Denylist;

use super::{
    FileIds, KnownShards, StagingNames, StorageError, create_staging_file, ensure_file_path,
    open_for_read, resolve_file_path, stat_for_read,
};

/// `store_file` calls that copied because the hard link failed.
static COPY_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// How many `store_file` calls copied instead of linking since the process started.
pub fn store_file_copy_fallbacks() -> u64 {
    COPY_FALLBACKS.load(Ordering::Relaxed)
}

/// Read surface contract: `Ok(None)` means provably absent, `Err` a storage fault -- a fault reported
/// as absence makes a broken node advertise itself as empty to peers.
///
/// One instance per root, shared behind an `Arc`, never one per consumer: the instance carries the
/// record of which shard directories it has created or observed ([`KnownShards`]), and that is what
/// tells a destroyed shard from one that never existed. Two instances over the same root disagree
/// about the same damage -- the writer faults, a read-only instance that created nothing reports 404.
///
/// Moderation is the store's, not each route's: every read that hands out bytes or their metadata
/// ([`retrieve`](Self::retrieve), [`retrieve_of`](Self::retrieve_of), [`open`](Self::open),
/// [`read_range`](Self::read_range), [`file_info`](Self::file_info), [`file_path`](Self::file_path))
/// consults the store's [`Denylist`] first and answers a listed hash as a miss, so a route that
/// learns a hash from any table (a camera-reel row, a community thumbnail, a builder upload, a
/// profile's content files) cannot serve it by forgetting the check. The presence probes
/// ([`exist`](Self::exist), [`exist_multiple`](Self::exist_multiple)), the enumeration and the
/// write side see the file: sync and the collector keep their bookkeeping, and that a blob is held
/// is not what the operator withholds. The projection is one per store ([`denylist`](Self::denylist)),
/// which the content state, the builder and the camera reel share.
pub struct Storage {
    root: PathBuf,
    known_shards: KnownShards,
    kind: &'static str,
    denylist: Arc<Denylist>,
    staging: StagingNames,
    /// `std::fs::hard_link`; a test swaps it to reach the copy fallback on a filesystem that
    /// has hard links.
    hard_link: fn(&Path, &Path) -> std::io::Result<()>,
    item_files: Option<Arc<Storage>>,
}

/// A successful moderation read for one response's blob and owning entity.
/// Fields are private: only Storage can grant this read, bound to its own hash.
pub struct CheckedContent<'a> {
    storage: &'a Storage,
    hash: &'a str,
}

impl CheckedContent<'_> {
    pub fn hash(&self) -> &str {
        self.hash
    }

    /// A read-through must use the same store that granted the read.
    pub fn belongs_to(&self, storage: &Storage) -> bool {
        std::ptr::eq(self.storage, storage)
    }

    pub async fn open(&self) -> Result<Option<OpenedContent>, StorageError> {
        self.storage.open_checked(self.hash).await
    }

    pub async fn retrieve(&self) -> Result<Option<Bytes>, StorageError> {
        self.storage.retrieve_checked(self.hash).await
    }
}

impl Storage {
    /// `root` is `STORAGE_ROOT_FOLDER`; blobs live under `<root>/contents/<shard>/<cid>`, the tree
    /// the nginx `X-Accel-Redirect` alias serves from. Also opens the item-files tree beside it
    /// ([`item_files`](Self::item_files)). Creates the trees; opening them sweeps nothing
    /// (see [`sweep_stale_staging`](Self::sweep_stale_staging)).
    pub async fn from_config(root: &Path) -> Result<Self, StorageError> {
        let denylist = Arc::new(Denylist::default());
        let item_files = Self::open_tree(
            root.join("item-files"),
            "item-files",
            denylist.clone(),
            None,
        )
        .await?;
        Self::open_tree(
            root.join("contents"),
            "content",
            denylist,
            Some(Arc::new(item_files)),
        )
        .await
    }

    async fn open_tree(
        root: PathBuf,
        kind: &'static str,
        denylist: Arc<Denylist>,
        item_files: Option<Arc<Storage>>,
    ) -> Result<Self, StorageError> {
        tokio::fs::create_dir_all(&root).await?;
        debug!(kind, root = %root.display(), "storage initialized");
        Ok(Self {
            known_shards: KnownShards::new(root.clone()),
            root,
            kind,
            denylist,
            staging: StagingNames::new(),
            hard_link: |src, dst| std::fs::hard_link(src, dst),
            item_files,
        })
    }

    /// The builder's item files, `<STORAGE_ROOT_FOLDER>/item-files/<shard>/<cid>`: a tree of its own
    /// with this store's denylist, so no route or deploy check of the content tree reads, finds or
    /// reuses a draft file. `None` on the item-files tree itself. The collector walks both trees.
    pub fn item_files(&self) -> Option<&Arc<Storage>> {
        self.item_files.as_ref()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Removes the staging files of writers that died before their rename, answering how many.
    /// Only files older than an hour go, and a process holding one open longer keeps it younger
    /// ([`StagingGuard::keep_fresh`](crate::StagingGuard::keep_fresh)). `serve` runs it as the
    /// leased job [`STAGING_SWEEP_JOB`](crate::STAGING_SWEEP_JOB), so one process per store
    /// walks the shards.
    pub async fn sweep_stale_staging(&self) -> usize {
        super::sweep_stale_staging(&self.root, self.kind).await
    }

    /// A staging path beside `final_path` that no other writer of this store uses, including
    /// other processes sharing the root.
    pub fn staging_path(&self, final_path: &Path, fallback_stem: &str) -> PathBuf {
        self.staging.next(final_path, fallback_stem)
    }

    /// Whether `path` already holds a readable regular file of `len` bytes, which a store keeps
    /// rather than replaces: on a store several processes share, a replacement is a new inode under
    /// readers that hold the old one open, and one more write to the backing store. A file of any
    /// other length (a truncated copy) is replaced as before.
    async fn holds(&self, path: &Path, len: u64) -> bool {
        matches!(
            open_for_read(&self.known_shards, path).await,
            Ok(Some((_, meta))) if meta.len() == len
        )
    }

    /// The moderation projection every byte read consults: the operator's `content.denylist` and
    /// the camera reel's withheld blobs (`content::Denylist`). The content state loads and reloads
    /// it, the reel adds its verdicts; hand this `Arc` on rather than a second projection.
    pub fn denylist(&self) -> &Arc<Denylist> {
        &self.denylist
    }

    /// Whether the store withholds `id` (a hash or an entity id): the byte reads below answer a
    /// listed hash as absent, and a route that also knows the entity refuses on it too.
    pub fn withholds(&self, id: &str) -> bool {
        self.denylist.contains(id)
    }

    /// Stores `data` under `hash`. A blob already stored with the same length is kept in place and
    /// only its modified time is set to now ([`holds`](Self::holds)).
    pub async fn store(&self, hash: &str, data: Bytes) -> Result<(), StorageError> {
        use tokio::io::AsyncWriteExt;

        let path = ensure_file_path(&self.root, hash, &self.known_shards).await?;
        if self.holds(&path, data.len() as u64).await && refresh_stored(&path).await {
            debug!(kind = self.kind, hash, "already stored");
            return Ok(());
        }

        let (mut file, mut staging) =
            create_staging_file(self.staging_path(&path, self.kind)).await?;
        file.write_all(&data).await?;
        file.sync_all().await?;
        drop(file);

        tokio::fs::rename(staging.path(), &path).await?;
        staging.disarm();

        if let Some(parent) = path.parent()
            && let Ok(dir) = tokio::fs::File::open(parent).await
        {
            let _ = dir.sync_all().await;
        }

        debug!(kind = self.kind, hash, bytes = data.len(), "stored");
        Ok(())
    }

    /// A directory beside the blob tree (`<STORAGE_ROOT_FOLDER>/tmp`): same filesystem, never walked as content.
    pub fn scratch_dir(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join("tmp")
    }

    /// Stores the bytes of `src` under `hash` without reading them into memory; `src` is left in place.
    /// A hard link when `src` shares the filesystem (see [`scratch_dir`](Self::scratch_dir)), else a copy.
    /// A blob already stored with `src`'s length is kept, as in [`store`](Self::store).
    /// Runs detached on the blocking pool, so a dropped caller never leaks a staging file.
    pub async fn store_file(&self, hash: &str, src: &Path) -> Result<(), StorageError> {
        let path = ensure_file_path(&self.root, hash, &self.known_shards).await?;
        if let Ok(meta) = tokio::fs::metadata(src).await
            && self.holds(&path, meta.len()).await
            && refresh_stored(&path).await
        {
            debug!(kind = self.kind, hash, "already stored");
            return Ok(());
        }
        let staging_target = self.staging_path(&path, self.kind);
        let src = src.to_path_buf();
        let hard_link = self.hard_link;
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // Armed only once this call made the file: a name already taken is another writer's.
            link_or_copy(hard_link, &src, &staging_target)?;
            // Never disarmed: when the final path is already a link to `src`, `rename(2)` succeeds
            // without moving anything, and the guard then unlinks the staging name it left.
            let _staging = super::StagingGuard::new(staging_target.clone());
            // Windows requires a writable handle to flush the staged bytes.
            std::fs::OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(&staging_target)?
                .sync_all()?;
            std::fs::rename(&staging_target, &path)?;
            if let Some(parent) = path.parent()
                && let Ok(dir) = std::fs::File::open(parent)
            {
                let _ = dir.sync_all();
            }
            Ok(())
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
        debug!(kind = self.kind, hash, "stored from file");
        Ok(())
    }

    /// Validate before SQL, then establish one authority boundary for this response.
    pub async fn check<'a>(
        &'a self,
        hash: &'a str,
    ) -> Result<Option<CheckedContent<'a>>, StorageError> {
        self.check_of(hash, &[], &[]).await
    }

    /// Check the blob, its owning entity ids and pointers in one authority statement.
    pub async fn check_of<'a>(
        &'a self,
        hash: &'a str,
        entities: &[&str],
        pointers: &[&str],
    ) -> Result<Option<CheckedContent<'a>>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        let mut ids = Vec::with_capacity(entities.len() + 1);
        ids.push(hash);
        for entity in entities {
            if !ids.contains(entity) {
                ids.push(entity);
            }
        }
        if self
            .denylist
            .contains_any_authoritative(&ids, pointers)
            .await?
        {
            return Ok(None);
        }
        Ok(Some(CheckedContent {
            storage: self,
            hash,
        }))
    }

    pub async fn retrieve(&self, hash: &str) -> Result<Option<Bytes>, StorageError> {
        match self.check(hash).await? {
            Some(checked) => checked.retrieve().await,
            None => Ok(None),
        }
    }

    /// Read with the caller's held database session, without another pool checkout.
    pub async fn retrieve_on(
        &self,
        conn: &mut sqlx::PgConnection,
        hash: &str,
    ) -> Result<Option<Bytes>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative_on(conn, hash).await? {
            return Ok(None);
        }
        self.retrieve_checked(hash).await
    }

    async fn retrieve_checked(&self, hash: &str) -> Result<Option<Bytes>, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;

        if stat_for_read(&self.known_shards, &path).await?.is_some() {
            let data = tokio::fs::read(&path).await?;
            return Ok(Some(Bytes::from(data)));
        }

        Ok(None)
    }

    /// [`retrieve`](Self::retrieve) for a blob read on behalf of the entity that names it (a
    /// profile's snapshot file): a listed entity id withholds its files as a listed hash does.
    pub async fn retrieve_of(
        &self,
        entity_id: &str,
        hash: &str,
    ) -> Result<Option<Bytes>, StorageError> {
        match self.check_of(hash, &[entity_id], &[]).await? {
            Some(checked) => checked.retrieve().await,
            None => Ok(None),
        }
    }

    pub async fn exist(&self, hash: &str) -> Result<bool, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;
        Ok(stat_for_read(&self.known_shards, &path).await?.is_some())
    }

    /// Sets a present blob's modified time to now, so the collector's age floor counts from this
    /// call: a writer that names a blob it did not store in a row it commits later touches it
    /// first. `Ok(false)` when the blob is absent, under the same miss-vs-fault rules as
    /// [`exist`](Self::exist). On unix both timestamps are set to now (`utimensat` with no
    /// times), which needs write permission on the blob or its ownership; a blob that grants
    /// neither (another uid's `0644` file) answers [`std::io::ErrorKind::PermissionDenied`].
    pub async fn touch(&self, hash: &str) -> Result<bool, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;
        if stat_for_read(&self.known_shards, &path).await?.is_none() {
            return Ok(false);
        }
        let touched = tokio::task::spawn_blocking(move || set_times_to_now(&path))
            .await
            .map_err(std::io::Error::other)?;
        match touched {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Batch existence probe for `/available-content`: a provably-invalid id is a per-id miss that
    /// never poisons the batch; only real storage faults abort it.
    pub async fn exist_multiple<S: AsRef<str>>(
        &self,
        hashes: &[S],
    ) -> Result<HashMap<String, bool>, StorageError> {
        use futures::future::BoxFuture;
        use futures::stream::{self, StreamExt};

        let futs: Vec<BoxFuture<'_, (&str, Result<bool, StorageError>)>> = hashes
            .iter()
            .map(|hash| {
                let hash = hash.as_ref();
                Box::pin(async move { (hash, self.exist(hash).await) }) as _
            })
            .collect();
        let mut st = stream::iter(futs).buffered(32);

        let mut results = HashMap::with_capacity(hashes.len());
        while let Some((hash, res)) = st.next().await {
            let exists = match res {
                Ok(exists) => exists,
                Err(StorageError::InvalidId(_)) | Err(StorageError::PathTraversal(_)) => false,
                Err(e) => return Err(e),
            };
            results.insert(hash.to_owned(), exists);
        }
        Ok(results)
    }

    /// Best-effort delete: unlink failures other than already-gone are only logged; use
    /// [`delete_strict`](Self::delete_strict) to observe the outcome.
    pub async fn delete(&self, hash: &str) -> Result<(), StorageError> {
        let path = resolve_file_path(&self.root, hash)?;

        if let Err(e) = tokio::fs::remove_file(&path).await
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!(kind = self.kind, hash, error = %e, "failed to delete file");
        }

        debug!(kind = self.kind, hash, "deleted");
        Ok(())
    }

    /// `Ok(())` proves the path no longer holds the content; already-gone counts as success.
    pub async fn delete_strict(&self, hash: &str) -> Result<(), StorageError> {
        let path = resolve_file_path(&self.root, hash)?;

        match tokio::fs::remove_file(&path).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }

        debug!(kind = self.kind, hash, "deleted");
        Ok(())
    }

    /// One open answers the whole `GET /contents/{hash}` request: size, sniff window, range and body
    /// all come off the same descriptor, so there is no window between the check and the read in
    /// which a destroyed shard could be reported as a legitimate 404.
    ///
    /// A non-canonical id is a miss here (the HTTP layer answers 404 for it), where the point
    /// methods above reject it as [`StorageError::InvalidId`].
    pub async fn open(&self, hash: &str) -> Result<Option<OpenedContent>, StorageError> {
        match self.check(hash).await {
            Ok(Some(checked)) => checked.open().await,
            Ok(None) | Err(StorageError::InvalidId(_) | StorageError::PathTraversal(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn open_checked(&self, hash: &str) -> Result<Option<OpenedContent>, StorageError> {
        let path = match resolve_file_path(&self.root, hash) {
            Ok(path) => path,
            Err(StorageError::InvalidId(_)) | Err(StorageError::PathTraversal(_)) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };

        Ok(open_for_read(&self.known_shards, &path)
            .await?
            .map(|(file, meta)| OpenedContent {
                size: meta.len(),
                file,
            }))
    }

    /// The bytes in `start..=end`, or `None` when the id is absent or the window starts past its end.
    ///
    /// Reads the WINDOW, not the file: slicing a range out of a whole-file read means a 30 MB model
    /// resident to answer a 32-byte sniff, once per concurrent request.
    pub async fn read_range(
        &self,
        hash: &str,
        start: u64,
        end: u64,
    ) -> Result<Option<Bytes>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative(hash).await? {
            return Ok(None);
        }
        self.read_range_checked(hash, start, end).await
    }

    /// Read a signature or range with the caller's held session, without another checkout.
    pub async fn read_range_on(
        &self,
        conn: &mut sqlx::PgConnection,
        hash: &str,
        start: u64,
        end: u64,
    ) -> Result<Option<Bytes>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative_on(conn, hash).await? {
            return Ok(None);
        }
        self.read_range_checked(hash, start, end).await
    }

    async fn read_range_checked(
        &self,
        hash: &str,
        start: u64,
        end: u64,
    ) -> Result<Option<Bytes>, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;
        let Some((file, meta)) = open_for_read(&self.known_shards, &path).await? else {
            return Ok(None);
        };
        let mut opened = OpenedContent {
            size: meta.len(),
            file,
        };
        if start >= opened.size {
            return Ok(None);
        }
        opened.read_range(start, end).await.map(Some)
    }

    pub async fn file_info(&self, hash: &str) -> Result<Option<FileInfo>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative(hash).await? {
            return Ok(None);
        }
        self.file_info_checked(hash).await
    }

    /// Read with the caller's held database session, without another pool checkout.
    pub async fn file_info_on(
        &self,
        conn: &mut sqlx::PgConnection,
        hash: &str,
    ) -> Result<Option<FileInfo>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative_on(conn, hash).await? {
            return Ok(None);
        }
        self.file_info_checked(hash).await
    }

    async fn file_info_checked(&self, hash: &str) -> Result<Option<FileInfo>, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;

        Ok(stat_for_read(&self.known_shards, &path)
            .await?
            .map(|meta| FileInfo { size: meta.len() }))
    }

    /// The on-disk path of a present id, under the same miss-vs-fault rules as [`exist`](Self::exist).
    pub async fn file_path(&self, hash: &str) -> Result<Option<PathBuf>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative(hash).await? {
            return Ok(None);
        }
        self.file_path_checked(hash).await
    }

    /// Read with the caller's held database session, without another pool checkout.
    pub async fn file_path_on(
        &self,
        conn: &mut sqlx::PgConnection,
        hash: &str,
    ) -> Result<Option<PathBuf>, StorageError> {
        resolve_file_path(&self.root, hash)?;
        if self.denylist.contains_authoritative_on(conn, hash).await? {
            return Ok(None);
        }
        self.file_path_checked(hash).await
    }

    async fn file_path_checked(&self, hash: &str) -> Result<Option<PathBuf>, StorageError> {
        let path = resolve_file_path(&self.root, hash)?;

        Ok(stat_for_read(&self.known_shards, &path)
            .await?
            .map(|_| path))
    }

    /// The CIDv1 the stored bytes actually hash to, or `None` when the id is absent.
    ///
    /// A key in this store is a claim about its own content, and nothing enforces the claim at write
    /// time for content that arrived from anywhere but [`store`](Self::store); `exist()` answers the
    /// much weaker "is there a file here". Streams the file, so a snapshot of hundreds of megabytes
    /// costs a buffer, not its length.
    pub async fn stored_content_hash(&self, hash: &str) -> Result<Option<String>, StorageError> {
        use tokio::io::AsyncReadExt;

        let path = resolve_file_path(&self.root, hash)?;
        let Some((mut file, _)) = open_for_read(&self.known_shards, &path).await? else {
            return Ok(None);
        };

        let mut writer = crate::auth::hash::HashV1Writer::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            writer.update(&buf[..n]);
        }

        Ok(Some(writer.finish()))
    }

    /// Moves stored content from one id to another, reporting whether there was anything to move.
    ///
    /// For content whose key turned out to misdescribe it: the bytes are worth keeping and the key is
    /// not. A rename settles that without re-reading a file that can run to hundreds of megabytes, and
    /// it retires the wrong key in the same step -- leaving it in place would keep serving bytes under
    /// a CID they do not hash to.
    pub async fn rekey(&self, from: &str, to: &str) -> Result<bool, StorageError> {
        let src = resolve_file_path(&self.root, from)?;
        let dst = ensure_file_path(&self.root, to, &self.known_shards).await?;

        match tokio::fs::rename(&src, &dst).await {
            Ok(()) => {
                if let Some(parent) = dst.parent()
                    && let Ok(dir) = tokio::fs::File::open(parent).await
                {
                    let _ = dir.sync_all().await;
                }
                debug!(kind = self.kind, from, to, "re-keyed");
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// See [`FileIds`] for the contract. The round-trip filter matters for both trees: a staging
    /// file left by a cancelled store is named `<id>.<token>.<seq>.tmp`, which no read can resolve,
    /// and offering it as an id makes a consumer that syncs from this list act on content that does
    /// not exist.
    pub fn all_file_ids<'a>(&'a self, prefix: Option<&'a str>) -> FileIds<'a> {
        FileIds::new(&self.root, &self.known_shards, self.kind, prefix)
    }
}

/// The local backend stores raw bytes only, so there is no `encoding`: a `.gzip` companion next to
/// a blob is never consulted (an unverified sibling would let anyone plant bytes under a CID).
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub size: u64,
}

pub struct OpenedContent {
    pub size: u64,
    file: tokio::fs::File,
}

impl OpenedContent {
    /// The bytes in `start..=end` clamped to the file; the reader is left positioned after them.
    pub async fn read_range(&mut self, start: u64, end: u64) -> Result<Bytes, StorageError> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        if start >= self.size {
            return Ok(Bytes::new());
        }
        // Lossless where usize is 64 bits.
        let len = usize::try_from(end.min(self.size - 1) - start + 1).unwrap_or(usize::MAX);
        self.file.seek(std::io::SeekFrom::Start(start)).await?;
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            let n = self.file.read(&mut buf[filled..]).await?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buf.truncate(filled);
        Ok(Bytes::from(buf))
    }

    /// Streams the bytes in `start..=end` clamped to the file, without buffering the window.
    pub async fn into_range_body(
        mut self,
        start: u64,
        end: u64,
    ) -> Result<axum::body::Body, StorageError> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        if start >= self.size {
            return Ok(axum::body::Body::empty());
        }
        let len = end.min(self.size - 1) - start + 1;
        self.file.seek(std::io::SeekFrom::Start(start)).await?;
        let stream = tokio_util::io::ReaderStream::with_capacity(
            self.file.take(len),
            len.min(64 * 1024) as usize,
        );
        Ok(axum::body::Body::from_stream(stream))
    }

    /// Streams the file from the start; `consumed` is whatever a preceding `read_range(0, ..)`
    /// took off the front, replayed instead of re-read.
    pub fn into_body(self, consumed: Bytes) -> axum::body::Body {
        use futures::StreamExt;

        let rest = tokio_util::io::ReaderStream::with_capacity(self.file, 64 * 1024);
        axum::body::Body::from_stream(
            futures::stream::iter([Ok::<_, std::io::Error>(consumed)]).chain(rest),
        )
    }
}

/// Sets the modified time of a blob a store keeps ([`Storage::holds`]) to now, as the write it
/// skips would have: the collector keeps a blob stored again since its walk (`gc.rs`,
/// `unlink_collected`). By path, not through the probe's descriptor, so a blob removed since the
/// probe answers `false`; so does any other failure, and the store then writes the file, so a
/// skipped store never answers `Ok` without a file in place.
async fn refresh_stored(path: &Path) -> bool {
    let path = path.to_path_buf();
    matches!(
        tokio::task::spawn_blocking(move || set_times_to_now(&path)).await,
        Ok(Ok(()))
    )
}

/// Creates `dst` holding the bytes of `src`: a hard link, or a copy where a link cannot work
/// ([`link_unsupported`]). Either way `dst` must not exist yet, so a name another writer holds
/// fails with `AlreadyExists` and its file is left untouched.
fn link_or_copy(
    hard_link: fn(&Path, &Path) -> std::io::Result<()>,
    src: &Path,
    dst: &Path,
) -> std::io::Result<()> {
    let Err(error) = hard_link(src, dst) else {
        return Ok(());
    };
    if !link_unsupported(&error) {
        return Err(std::io::Error::new(
            error.kind(),
            format!("hard link into the store failed: {error}"),
        ));
    }
    if COPY_FALLBACKS.fetch_add(1, Ordering::Relaxed) == 0 {
        warn!(%error, src = %src.display(), "store_file: hard link unsupported, copying instead (is the upload spool on another filesystem, or does the store's filesystem lack hard links?)");
    }
    crate::COPY_FALLBACKS.handle([]).increment(1);
    copy_new(src, dst)
}

/// Copies `src` into a new file `dst`: `AlreadyExists`, with that file untouched, when `dst` is
/// taken. A copy that fails part-way is removed.
fn copy_new(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut from = std::fs::File::open(src)?;
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    if let Err(error) = std::io::copy(&mut from, &mut to) {
        drop(to);
        let _ = std::fs::remove_file(dst);
        return Err(error);
    }
    Ok(())
}

/// Whether a failed `link(2)` means links cannot work here, so a copy is the way to store: another
/// filesystem (`EXDEV`), a filesystem without hard links (`EPERM`, `ENOTSUP`/`EOPNOTSUPP`,
/// `ENOSYS`, the Linux NFS client's internal `ENOTSUPP`), or a source at its link limit (`EMLINK`).
/// Anything else, `EEXIST` above all, is a real failure: a copy would not fix it.
fn link_unsupported(error: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        // The Linux kernel's `ENOTSUPP`, which an NFS client can leak to user space.
        const KERNEL_ENOTSUPP: i32 = 524;
        error.raw_os_error().is_some_and(|code| {
            [
                libc::EXDEV,
                libc::EPERM,
                libc::ENOTSUP,
                libc::EOPNOTSUPP,
                libc::ENOSYS,
                libc::EMLINK,
                KERNEL_ENOTSUPP,
            ]
            .contains(&code)
        })
    }
    #[cfg(not(unix))]
    {
        matches!(
            error.kind(),
            std::io::ErrorKind::CrossesDevices
                | std::io::ErrorKind::Unsupported
                | std::io::ErrorKind::PermissionDenied
        )
    }
}

#[cfg(unix)]
#[allow(unsafe_code, reason = "sets file times by path through libc")]
pub(crate) fn set_times_to_now(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let path =
        std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    // SAFETY: `path` is a valid NUL-terminated string; a null `times` means "now".
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), std::ptr::null(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
pub(crate) fn set_times_to_now(path: &Path) -> std::io::Result<()> {
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_modified(std::time::SystemTime::now())
}

#[cfg(test)]
mod tests;
