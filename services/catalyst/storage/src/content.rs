use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use tracing::{debug, warn};

use super::Denylist;
use crate::namespace::{
    MountRequirement, Namespace, StorageLayout, TreeBinding, require_mount_point,
};

use super::{
    FileIds, KnownShards, StagingGuard, StagingHook, StagingNames, StagingStep, StorageError,
    claim_staging, create_staging_file_with, ensure_file_path, no_staging_hook, open_for_read,
    resolve_file_path, stat_for_read,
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
    namespace: Namespace,
    layout: Arc<StorageLayout>,
    denylist: Arc<Denylist>,
    staging: StagingNames,
    /// `std::fs::hard_link`; a test swaps it to reach the copy fallback on a filesystem that
    /// has hard links.
    hard_link: fn(&Path, &Path) -> std::io::Result<()>,
    /// [`set_times_to_now`]; a test swaps it for one that fails.
    set_times: fn(&Path) -> std::io::Result<()>,
    /// Fails every refresh of a kept blob ([`Storage::refuse_refresh`]).
    #[cfg(any(test, feature = "test-support"))]
    refresh_refused: std::sync::atomic::AtomicBool,
    /// `std::fs::remove_file`; a test swaps it for a slow one.
    unlink: fn(&Path) -> std::io::Result<()>,
    item_files: Option<Arc<Storage>>,
    report_evidence: Option<Arc<Storage>>,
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
        Self::from_layout(StorageLayout::legacy(root)).await
    }

    /// Opens the trees and scratch root `layout` binds ([`StorageLayout`]), including the
    /// restricted report-evidence tree when bound. A tree bound to a mount point must already be
    /// one: opening fails rather than writing to a directory the pod would lose. Any other tree is
    /// created when missing. Nothing is moved or swept.
    pub async fn from_layout(layout: StorageLayout) -> Result<Self, StorageError> {
        let layout = tokio::task::spawn_blocking(move || {
            layout.validate()?;
            Ok::<_, std::io::Error>(layout)
        })
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))??;
        let layout = Arc::new(layout);
        let denylist = Arc::new(Denylist::default());
        let item_files = Self::open_tree(
            layout.item_files(),
            Namespace::ItemFiles,
            layout.clone(),
            denylist.clone(),
        )
        .await?;
        let report_evidence = match layout.report_evidence() {
            Some(binding) => Some(Arc::new(
                Self::open_tree(
                    binding,
                    Namespace::ReportEvidence,
                    layout.clone(),
                    denylist.clone(),
                )
                .await?,
            )),
            None => None,
        };
        let mut content = Self::open_tree(
            layout.content(),
            Namespace::Content,
            layout.clone(),
            denylist,
        )
        .await?;
        content.item_files = Some(Arc::new(item_files));
        content.report_evidence = report_evidence;
        Ok(content)
    }

    async fn open_tree(
        binding: &TreeBinding,
        namespace: Namespace,
        layout: Arc<StorageLayout>,
        denylist: Arc<Denylist>,
    ) -> Result<Self, StorageError> {
        let root = binding.dir.clone();
        match binding.mount {
            MountRequirement::Any => tokio::fs::create_dir_all(&root).await?,
            MountRequirement::MountPoint => {
                let dir = root.clone();
                tokio::task::spawn_blocking(move || require_mount_point(&dir))
                    .await
                    .map_err(|e| std::io::Error::other(e.to_string()))??;
            }
        }
        #[cfg(unix)]
        {
            let uid = crate::namespace::effective_uid();
            if let Some(owner) = crate::namespace::foreign_owner(&root, uid)? {
                warn!(
                    root = %root.display(),
                    owner,
                    uid,
                    "store tree root is owned by another uid; a store of a blob owned by another \
                     uid fails, as its time cannot be set"
                );
            }
        }
        let kind = namespace.name();
        debug!(kind, root = %root.display(), "storage initialized");
        Ok(Self {
            known_shards: KnownShards::new(root.clone()),
            root,
            kind,
            namespace,
            layout,
            denylist,
            staging: StagingNames::new(),
            hard_link: |src, dst| std::fs::hard_link(src, dst),
            set_times: set_times_to_now,
            #[cfg(any(test, feature = "test-support"))]
            refresh_refused: std::sync::atomic::AtomicBool::new(false),
            unlink: |path| std::fs::remove_file(path),
            item_files: None,
            report_evidence: None,
        })
    }

    /// This tree with `unlink` in place of `std::fs::remove_file`.
    #[cfg(test)]
    pub(crate) fn with_unlink(mut self, unlink: fn(&Path) -> std::io::Result<()>) -> Self {
        self.unlink = unlink;
        self
    }

    /// The builder's item files, `<STORAGE_ROOT_FOLDER>/item-files/<shard>/<cid>`: a tree of its own
    /// with this store's denylist, so no route or deploy check of the content tree reads, finds or
    /// reuses a draft file. `None` on the item-files tree itself. The collector walks both trees.
    pub fn item_files(&self) -> Option<&Arc<Storage>> {
        self.item_files.as_ref()
    }

    /// The restricted player-report evidence tree (`STORAGE_REPORT_EVIDENCE_DIR`), when the
    /// layout binds one: a tree of its own with this store's denylist, which no content route,
    /// deploy check or gateway alias reads, so knowing a CID reveals nothing there. Only the
    /// moderator-authorized evidence route and its writers resolve it, through the tree each
    /// evidence row names ([`tree`](Self::tree)). `None` when unbound and on the other trees.
    pub fn report_evidence(&self) -> Option<&Arc<Storage>> {
        self.report_evidence.as_ref()
    }

    /// The tree of `namespace` this store binds: itself for its own namespace, or its item-files
    /// or report-evidence tree. `None` for a tree it does not bind; a caller resolving a row's
    /// recorded tree must refuse then, never fall back to another tree.
    pub fn tree(&self, namespace: Namespace) -> Option<&Storage> {
        if namespace == self.namespace {
            return Some(self);
        }
        match namespace {
            Namespace::ItemFiles => self.item_files.as_deref(),
            Namespace::ReportEvidence => self.report_evidence.as_deref(),
            _ => None,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The namespace this tree holds: [`Namespace::Content`], [`Namespace::ItemFiles`] or
    /// [`Namespace::ReportEvidence`].
    pub fn namespace(&self) -> Namespace {
        self.namespace
    }

    /// The directories this store was opened with, shared by its other trees.
    pub fn layout(&self) -> &StorageLayout {
        &self.layout
    }

    /// The registered CID trees the blob collector and the staging sweep visit: this store, its
    /// item-files tree and its report-evidence tree when bound, each checked against
    /// [`Namespace::collectable`].
    pub fn cid_trees(&self) -> impl Iterator<Item = &Storage> {
        std::iter::once(self)
            .chain(self.item_files.as_deref())
            .chain(self.report_evidence.as_deref())
            .filter(|tree| tree.namespace.collectable())
    }

    /// Removes the staging files of writers that are gone, answering how many: only those whose
    /// owner file's lock the sweep takes itself, holding it through the last unlink, and whose
    /// owner file is older than an hour. A paused live writer keeps its file however old it is;
    /// a staging file without an owner file is kept ([`StagingGuard`](crate::StagingGuard)).
    /// `serve` runs it as the leased job [`STAGING_SWEEP_JOB`](crate::STAGING_SWEEP_JOB), so one
    /// process per store walks the shards.
    pub async fn sweep_stale_staging(&self) -> usize {
        super::sweep_stale_staging(&self.root, self.kind).await
    }

    /// A staging path beside `final_path` that no other writer of this store uses, including
    /// other processes sharing the root.
    pub fn staging_path(&self, final_path: &Path, fallback_stem: &str) -> PathBuf {
        self.staging.next(final_path, fallback_stem)
    }

    /// What `path` holds for a blob of `len` bytes. A readable regular file of that length is
    /// intact, and a store keeps it rather than replaces it: on a store several processes share, a replacement is a new inode under
    /// readers that hold the old one open (over NFS their next read fails, `ESTALE`), and one more
    /// write to the backing store. A file of any other length is corrupt (a truncated copy) and is
    /// replaced, cutting its readers. A file that cannot be opened is an error, never "not held":
    /// the store fails rather than rename over a blob it could not read.
    async fn found(&self, path: &Path, len: u64) -> Result<Found, StorageError> {
        Ok(match open_for_read(&self.known_shards, path).await? {
            None => Found::Absent,
            Some((_, meta)) if meta.len() == len => Found::Intact,
            Some(_) => Found::Corrupt,
        })
    }

    /// Keeps the blob of `len` bytes stored at `path`, restarting its age, when there is one:
    /// `Ok(None)` then. Otherwise answers whether a publication may replace what is there (a
    /// corrupt file) or must not (nothing stored). A kept blob whose age cannot be restarted fails
    /// the store, which the caller may retry: it is never renamed over. Restarting it needs the
    /// blob's ownership, so a tree is opened only by the uid that owns it.
    async fn keep_stored(&self, path: &Path, len: u64) -> Result<Option<bool>, StorageError> {
        match self.found(path, len).await? {
            Found::Absent => Ok(Some(false)),
            Found::Corrupt => Ok(Some(true)),
            Found::Intact => match self.refresh(path).await {
                Ok(()) => Ok(None),
                // Removed since the probe: nothing to keep or replace.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Some(false)),
                Err(e) => Err(StorageError::NotRefreshed(e)),
            },
        }
    }

    /// [`refresh_stored`] with this tree's `set_times`.
    async fn refresh(&self, path: &Path) -> std::io::Result<()> {
        #[cfg(any(test, feature = "test-support"))]
        if self
            .refresh_refused
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        refresh_stored(self.set_times, path).await
    }

    /// Makes every store of a blob this tree already holds fail as a refused refresh
    /// ([`StorageError::NotRefreshed`]) while `refused`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refuse_refresh(&self, refused: bool) {
        self.refresh_refused
            .store(refused, std::sync::atomic::Ordering::Relaxed);
    }

    /// [`publish`] of the synced staging file `staging` at `path`, then, when another writer stored
    /// the blob meanwhile, [`keep_stored`](Self::keep_stored) on its copy: an intact one is kept and
    /// only a corrupt one is replaced. Answers whether `staging` is still to be removed.
    async fn publish_at(
        &self,
        staging: &Path,
        path: &Path,
        len: u64,
        replace: bool,
    ) -> Result<bool, StorageError> {
        let (hard_link, from, to) = (self.hard_link, staging.to_path_buf(), path.to_path_buf());
        let published =
            tokio::task::spawn_blocking(move || publish(hard_link, &from, &to, replace))
                .await
                .map_err(std::io::Error::other)??;
        match published {
            Published::Renamed => Ok(false),
            Published::Linked => Ok(true),
            // Probed again right before the rename, where links do not work.
            Published::Taken | Published::Unlinkable => match self.keep_stored(path, len).await? {
                None => Ok(true),
                Some(_) => {
                    let (from, to) = (staging.to_path_buf(), path.to_path_buf());
                    tokio::task::spawn_blocking(move || std::fs::rename(from, to))
                        .await
                        .map_err(std::io::Error::other)??;
                    Ok(false)
                }
            },
        }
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
    /// only its modified time is set to now ([`keep_stored`](Self::keep_stored)).
    /// The staging file is claimed before it exists and held through the rename that publishes
    /// it ([`StagingGuard`](crate::StagingGuard)).
    pub async fn store(&self, hash: &str, data: Bytes) -> Result<(), StorageError> {
        self.store_with(hash, data, no_staging_hook()).await
    }

    /// [`store`](Self::store), running `after` at each [`StagingStep`].
    pub(crate) async fn store_with(
        &self,
        hash: &str,
        data: Bytes,
        after: StagingHook,
    ) -> Result<(), StorageError> {
        use tokio::io::AsyncWriteExt;

        let path = ensure_file_path(&self.root, hash, &self.known_shards).await?;
        let len = data.len() as u64;
        let Some(replace) = self.keep_stored(&path, len).await? else {
            debug!(kind = self.kind, hash, "already stored");
            return Ok(());
        };

        let (mut file, mut staging) =
            create_staging_file_with(self.staging_path(&path, self.kind), after.clone()).await?;
        file.write_all(&data).await?;
        file.sync_all().await?;
        drop(file);
        after(StagingStep::Synced);

        if !self.publish_at(staging.path(), &path, len, replace).await? {
            staging.disarm();
        }
        // The owner file goes, and its lock with it, only once the bytes are published.
        drop(staging);

        if let Some(parent) = path.parent()
            && let Ok(dir) = tokio::fs::File::open(parent).await
        {
            let _ = dir.sync_all().await;
        }

        debug!(kind = self.kind, hash, bytes = data.len(), "stored");
        Ok(())
    }

    /// The scratch root the layout binds, never walked as content: `<STORAGE_ROOT_FOLDER>/tmp`
    /// beside the blob tree in the legacy layout, where storing a spooled part is a hard link;
    /// any directory in an explicit one, where it may be a copy.
    pub fn scratch_dir(&self) -> PathBuf {
        self.layout.scratch().to_path_buf()
    }

    /// The directory of a `/local/scratch` namespace ([`StorageLayout::scratch_dir_of`]).
    pub fn scratch_dir_of(&self, namespace: Namespace) -> Option<PathBuf> {
        self.layout.scratch_dir_of(namespace)
    }

    /// Stores the bytes of `src` under `hash` without reading them into memory; `src` is left in place.
    /// A hard link when `src` shares the filesystem (see [`scratch_dir`](Self::scratch_dir)), else a copy.
    /// A blob already stored with `src`'s length is kept, as in [`store`](Self::store).
    /// A dropped caller leaks no staging file: its guard removes it. The staging name is claimed
    /// before the link or copy makes it and held through the publication; the claim never locks
    /// `src`'s inode, which its own owner may hold locked.
    pub async fn store_file(&self, hash: &str, src: &Path) -> Result<(), StorageError> {
        self.store_file_with(hash, src, no_staging_hook()).await
    }

    /// [`store_file`](Self::store_file), running `after` at each [`StagingStep`].
    pub(crate) async fn store_file_with(
        &self,
        hash: &str,
        src: &Path,
        after: StagingHook,
    ) -> Result<(), StorageError> {
        let path = ensure_file_path(&self.root, hash, &self.known_shards).await?;
        let len = tokio::fs::metadata(src).await?.len();
        let Some(replace) = self.keep_stored(&path, len).await? else {
            debug!(kind = self.kind, hash, "already stored");
            return Ok(());
        };
        let staging_target = self.staging_path(&path, self.kind);
        let src = src.to_path_buf();
        let hard_link = self.hard_link;
        let staging = tokio::task::spawn_blocking(move || -> std::io::Result<StagingGuard> {
            let mut staging = claim_staging(staging_target, &*after)?;
            // Made only once this call made the file: a name already taken is another writer's.
            link_or_copy(hard_link, &src, staging.path())?;
            // Never disarmed: when the final path is already a link to `src`, publishing leaves
            // the staging name, which the guard then unlinks.
            staging.made();
            after(StagingStep::Exposed);
            // Windows requires a writable handle to flush the staged bytes.
            std::fs::OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(staging.path())?
                .sync_all()?;
            after(StagingStep::Synced);
            Ok(staging)
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))??;
        // Dropped on the blocking pool whatever happens, so a dropped caller leaks no staging file.
        let published = self.publish_at(staging.path(), &path, len, replace).await;
        let sync_dir = path.parent().map(Path::to_path_buf);
        tokio::task::spawn_blocking(move || {
            drop(staging);
            if let Some(parent) = sync_dir
                && let Ok(dir) = std::fs::File::open(parent)
            {
                let _ = dir.sync_all();
            }
        })
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        published?;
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

        // Read from the descriptor the probe opened: a second open by path could miss.
        let Some((mut file, meta)) = open_for_read(&self.known_shards, &path).await? else {
            return Ok(None);
        };
        let mut data = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
        tokio::io::AsyncReadExt::read_to_end(&mut file, &mut data).await?;
        Ok(Some(Bytes::from(data)))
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
        let unlink = self.unlink;

        match tokio::task::spawn_blocking(move || unlink(&path))
            .await
            .map_err(std::io::Error::other)?
        {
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

    pub(crate) async fn open_checked(
        &self,
        hash: &str,
    ) -> Result<Option<OpenedContent>, StorageError> {
        let path = match resolve_file_path(&self.root, hash) {
            Ok(path) => path,
            Err(StorageError::InvalidId(_)) | Err(StorageError::PathTraversal(_)) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };

        Ok(open_for_read(&self.known_shards, &path)
            .await?
            .map(|(file, meta)| OpenedContent::of(file, meta.len())))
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
        let mut opened = OpenedContent::of(file, meta.len());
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
            .map(|meta| FileInfo {
                size: meta.len(),
                modified: meta.modified().ok(),
            }))
    }

    /// The metadata of a stored id from an opened descriptor, without the denylist: for the
    /// collector's age recheck, which must see a withheld blob's own age and reads no database.
    pub(crate) async fn stored_metadata(
        &self,
        id: &str,
    ) -> Result<Option<std::fs::Metadata>, StorageError> {
        let path = resolve_file_path(&self.root, id)?;
        stat_for_read(&self.known_shards, &path).await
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
    ///
    /// A move keeps the file's old modified time, so the moved file's is set to now: the
    /// collector's age floor counts from the re-key, not from the original write. A file already
    /// stored under `to` with the same length is kept as a store keeps it, and `from` is removed;
    /// only one of another length is replaced. The caller holds the shared store lock
    /// (`gc::lock_store_shared`) until the row naming `to` commits.
    pub async fn rekey(&self, from: &str, to: &str) -> Result<bool, StorageError> {
        let src = resolve_file_path(&self.root, from)?;
        let dst = ensure_file_path(&self.root, to, &self.known_shards).await?;
        let Some((_, meta)) = open_for_read(&self.known_shards, &src).await? else {
            return Ok(false);
        };
        let replace = self.keep_stored(&dst, meta.len()).await?;
        let moved = match replace {
            None => false,
            Some(replace) => self.publish_at(&src, &dst, meta.len(), replace).await?,
        };
        if moved || replace.is_none() {
            // Linked, or kept: `from` still names the file.
            let (unlink, src) = (self.unlink, src.clone());
            match tokio::task::spawn_blocking(move || unlink(&src))
                .await
                .map_err(std::io::Error::other)?
            {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if replace.is_some()
            && let Err(error) = self.refresh(&dst).await
        {
            warn!(kind = self.kind, to, %error, "re-keyed file's modified time was not refreshed");
        }
        if let Some(parent) = dst.parent()
            && let Ok(dir) = tokio::fs::File::open(parent).await
        {
            let _ = dir.sync_all().await;
        }
        debug!(kind = self.kind, from, to, "re-keyed");
        Ok(true)
    }

    /// Moves the stored file of `id` aside, to a staging name claimed as a store's own
    /// ([`StagingGuard`]), so the caller can judge the bytes it held while another writer may
    /// store `id` again. `Ok(None)` when nothing is stored. The caller settles it with
    /// [`SetAside::discard`] or [`SetAside::restore`]; dropped unsettled, it is restored. A
    /// restore that fails, or a process that dies first, leaves it to the staging sweep as an
    /// abandoned staging file. Setting aside is a rename, since S3 Files refuses hard links;
    /// putting back links where it can. Hold the exclusive store lock
    /// (`gc::lock_store_exclusive`) around a discard.
    pub async fn set_aside(&self, id: &str) -> Result<Option<SetAside>, StorageError> {
        let path = resolve_file_path(&self.root, id)?;
        let staging = self.staging_path(&path, self.kind);
        // Claimed and moved in one blocking task that owns the result: a caller cancelled here
        // drops a `SetAside`, which puts the file back.
        let moved = tokio::task::spawn_blocking(move || {
            let mut guard = claim_staging(staging, &|_: StagingStep| {})?;
            match std::fs::rename(&path, guard.path()) {
                Ok(()) => {
                    guard.made();
                    Ok(Some(SetAside {
                        guard: Some(guard),
                        path,
                    }))
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        })
        .await
        .map_err(std::io::Error::other)??;
        Ok(moved)
    }

    /// See [`FileIds`] for the contract. The round-trip filter matters for both trees: a staging
    /// file left by a cancelled store is named `<id>.<token>.<seq>.tmp`, which no read can resolve,
    /// and offering it as an id makes a consumer that syncs from this list act on content that does
    /// not exist.
    pub fn all_file_ids<'a>(&'a self, prefix: Option<&'a str>) -> FileIds<'a> {
        FileIds::new(&self.root, &self.known_shards, self.kind, prefix)
    }
}

/// A stored file moved aside by [`Storage::set_aside`], held under its claimed staging name.
pub struct SetAside {
    /// `None` once settled.
    guard: Option<StagingGuard>,
    /// Where the file was stored.
    path: PathBuf,
}

/// How [`SetAside::restore`] settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// The file is back where it was stored.
    PutBack,
    /// Another writer stored the id meanwhile; its copy stays and the moved one is removed.
    NewerKept,
}

impl SetAside {
    /// The moved file, to read before settling.
    pub fn path(&self) -> &Path {
        self.guard.as_ref().map_or(&self.path, StagingGuard::path)
    }

    /// Unlinks the moved file. On an error the staging owner stays, so the staging sweep removes
    /// the file later.
    pub async fn discard(mut self) -> Result<(), StorageError> {
        tokio::task::spawn_blocking(move || {
            let Some(mut guard) = self.guard.take() else {
                return Ok(());
            };
            match std::fs::remove_file(guard.path()) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            guard.disarm();
            Ok(())
        })
        .await
        .map_err(std::io::Error::other)?
        .map_err(Into::into)
    }

    /// Puts the moved file back, unless another writer stored the id meanwhile. The check opens
    /// the path and a link follows it, which fails over a copy a writer stored between the two;
    /// that copy is kept. Where links do not work it is a rename, which replaces such a copy with
    /// the same CID's bytes. Only a path that opens as `NotFound` is written, and only a regular
    /// file there counts as a newer copy. On an error the moved file stays under its staging name
    /// for the staging sweep.
    pub async fn restore(mut self) -> Result<Restored, StorageError> {
        tokio::task::spawn_blocking(move || self.put_back())
            .await
            .map_err(std::io::Error::other)?
            .map_err(Into::into)
    }

    fn put_back(&mut self) -> std::io::Result<Restored> {
        let Some(mut guard) = self.guard.take() else {
            return Ok(Restored::PutBack);
        };
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NONBLOCK);
        }
        // An open, not a stat: an attribute cache may still list a file another host removed.
        let renamed = match opts.open(&self.path).and_then(|f| f.metadata()) {
            Ok(meta) if meta.is_file() => return Ok(Restored::NewerKept),
            // A directory or other entry is no newer copy: never unlink the moved file for it.
            Ok(_) => Err(std::io::Error::other(
                "a non-regular file stands where the file was stored",
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match publish(
                    |from, to| std::fs::hard_link(from, to),
                    guard.path(),
                    &self.path,
                    false,
                ) {
                    // The guard removes the moved file's staging name.
                    Ok(Published::Linked) => return Ok(Restored::PutBack),
                    Ok(Published::Taken) => return Ok(Restored::NewerKept),
                    // Probed just above.
                    Ok(Published::Unlinkable) => std::fs::rename(guard.path(), &self.path),
                    Ok(Published::Renamed) => Ok(()),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        match renamed {
            Ok(()) => {
                guard.disarm();
                Ok(Restored::PutBack)
            }
            Err(e) => {
                warn!(
                    path = %self.path.display(),
                    moved = %guard.path().display(),
                    error = %e,
                    "a file moved aside stays for the staging sweep"
                );
                guard.abandon();
                Err(e)
            }
        }
    }
}

impl Drop for SetAside {
    fn drop(&mut self) {
        // `put_back` logs a failure.
        let _ = self.put_back();
    }
}

/// The local backend stores raw bytes only, so there is no `encoding`: a `.gzip` companion next to
/// a blob is never consulted (an unverified sibling would let anyone plant bytes under a CID).
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub size: u64,
    /// The file's modification time from the same stat, `None` where the platform has none.
    /// A caller deciding whether a blob is old enough to unlink reads it here, never by path.
    pub modified: Option<std::time::SystemTime>,
}

pub struct OpenedContent {
    pub size: u64,
    file: Reader,
}

#[cfg(not(any(test, feature = "test-support")))]
type Reader = tokio::fs::File;

/// Any seekable reader, so a test can stand a failing one in for the file.
#[cfg(any(test, feature = "test-support"))]
type Reader = Box<dyn ReadSeek>;

#[cfg(any(test, feature = "test-support"))]
pub trait ReadSeek: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send + Sync + Unpin {}

#[cfg(any(test, feature = "test-support"))]
impl<T: tokio::io::AsyncRead + tokio::io::AsyncSeek + Send + Sync + Unpin> ReadSeek for T {}

impl OpenedContent {
    fn of(file: tokio::fs::File, size: u64) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        let file: Reader = Box::new(file);
        Self { size, file }
    }

    /// A reader standing for an opened file of `size` bytes.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_reader(reader: impl ReadSeek + 'static, size: u64) -> Self {
        Self {
            size,
            file: Box::new(reader),
        }
    }

    /// The bytes in `start..=end` clamped to the file; the reader is left positioned after them.
    /// A file that ends before the window does is an error, never a short answer.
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
                return Err(StorageError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "stored file ended before its size",
                )));
            }
            filled += n;
        }
        Ok(Bytes::from(buf))
    }

    /// Streams the bytes in `start..=end` clamped to the file, without buffering the window.
    /// Takes no pin: a route serves its bodies through
    /// [`HandoffPins::body`](crate::gc::handoff::HandoffPins::body).
    pub async fn into_range_body(
        self,
        start: u64,
        end: u64,
    ) -> Result<axum::body::Body, StorageError> {
        if start >= self.size {
            return Ok(axum::body::Body::empty());
        }
        Ok(axum::body::Body::from_stream(
            self.into_range_stream(start, end).await?,
        ))
    }

    /// The chunks of `start..=end`, which must start within the file.
    pub(crate) async fn into_range_stream(
        mut self,
        start: u64,
        end: u64,
    ) -> Result<tokio_util::io::ReaderStream<tokio::io::Take<Reader>>, StorageError> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};

        let len = end.min(self.size - 1) - start + 1;
        self.file.seek(std::io::SeekFrom::Start(start)).await?;
        Ok(tokio_util::io::ReaderStream::with_capacity(
            self.file.take(len),
            len.min(64 * 1024) as usize,
        ))
    }

    /// Streams the file from the start; `consumed` is whatever a preceding `read_range(0, ..)`
    /// took off the front, replayed instead of re-read. Takes no pin, as
    /// [`into_range_body`](Self::into_range_body).
    pub fn into_body(self, consumed: Bytes) -> axum::body::Body {
        use futures::StreamExt;

        let rest = tokio_util::io::ReaderStream::with_capacity(self.file, 64 * 1024);
        axum::body::Body::from_stream(
            futures::stream::iter([Ok::<_, std::io::Error>(consumed)]).chain(rest),
        )
    }
}

/// Sets the modified time of a blob a store keeps ([`Storage::keep_stored`]) to now with `set_times`,
/// as the write it skips would have: the collector keeps a blob stored again since its walk
/// (`gc.rs`, `unlink_collected`). By path, not through the probe's descriptor, so a blob removed
/// since the probe answers `NotFound`, and the store writes the file. Setting the times does not
/// disturb a reader on another host; renaming a new file over the blob would (`ESTALE` on its
/// next read over NFS), so no other failure lets a store replace it.
async fn refresh_stored(
    set_times: fn(&Path) -> std::io::Result<()>,
    path: &Path,
) -> std::io::Result<()> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || set_times(&path))
        .await
        .map_err(std::io::Error::other)?
}

/// What a store finds at a blob's path.
enum Found {
    Absent,
    Intact,
    /// A file of another length than the blob's.
    Corrupt,
}

/// How [`publish`] put a staging file in place.
enum Published {
    /// Moved: the staging name is gone.
    Renamed,
    /// Linked: the staging name is left to remove.
    Linked,
    /// Another writer's file took the path first; the staging file is untouched.
    Taken,
    /// Links do not work here ([`link_unsupported`]); nothing was done.
    Unlinkable,
}

/// Puts the synced staging file `staging` at `path`: over a file found corrupt (`replace`) by a
/// rename, otherwise by a link, which never replaces a file another writer stored meanwhile
/// ([`Published::Taken`]). Where links do not work the caller probes the path again and renames
/// (S3 Files and the measured EFS claims refuse links): a copy another writer publishes between
/// that probe and the rename is replaced by the same bytes, cutting its readers.
fn publish(
    hard_link: fn(&Path, &Path) -> std::io::Result<()>,
    staging: &Path,
    path: &Path,
    replace: bool,
) -> std::io::Result<Published> {
    if !replace {
        match hard_link(staging, path) {
            Ok(()) => return Ok(Published::Linked),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Ok(Published::Taken);
            }
            Err(e) if link_unsupported(&e) => return Ok(Published::Unlinkable),
            Err(e) => return Err(e),
        }
    }
    std::fs::rename(staging, path)?;
    Ok(Published::Renamed)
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
pub(crate) mod tests;
