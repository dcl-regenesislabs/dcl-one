//! The node's file namespaces and the explicit directories a [`Storage`](crate::Storage) binds.
//!
//! The registry ([`REGISTRY`]) describes the shared-file volume contract: owner, readers, writers, key format,
//! required filesystem operations, cleanup policy and backing store. `/shared/<name>` holds
//! files several replicas read; `/local/{scratch,cache,state}/<name>` holds files one pod or
//! process owns.
//!
//! A [`StorageLayout`] binds the blob trees and the upload scratch root to directories. The
//! legacy layout derives all three from `STORAGE_ROOT_FOLDER` exactly as before; an explicit
//! layout names each one, so scratch never depends on a blob tree's parent. Nothing here moves
//! files or probes the host for a topology: the caller picks the layout.
//! Content, item files and, when a layout binds it, report evidence are bound to blob handles
//! here; the other declarations do not change their domains' existing file handling.

use std::path::{Path, PathBuf};

/// A named file namespace of the node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Namespace {
    /// Catalyst entities and files, world scene assets, snapshots and content-route media by CID.
    Content,
    /// Private Builder wearable and emote assets, readable only through Builder authorization.
    ItemFiles,
    /// Badge images and models under their catalog path.
    BadgeArt,
    /// Player-report attachments, readable only through their report.
    ReportEvidence,
    /// Asset bundles and their publication manifests under the producer's keys.
    AssetBundles,
    /// Completed imposter archives per realm, level and tile.
    Imposters,
    /// Incomplete entity deployment uploads.
    EntityUploads,
    /// Incomplete world scene uploads.
    WorldSceneUploads,
    /// Incomplete item video uploads.
    ItemVideoUploads,
    /// Peer snapshot downloads in progress.
    PeerSnapshots,
    /// In-flight imposter bakes, their markers and locks.
    ImposterBakes,
    /// Pulse's handshake replay journal, its lock and compaction files.
    PulseReplay,
}

/// The top-level prefix and local lifetime class of a namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// `/shared`: several replicas need the same files.
    Shared,
    /// `/local/scratch`: work in progress, reclaimed after its owner's recovery window.
    LocalScratch,
    /// `/local/cache`: disposable copies each pod may evict. No namespace needs one yet.
    LocalCache,
    /// `/local/state`: survives replacement of its single writer.
    LocalState,
}

impl Placement {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Shared => "/shared",
            Self::LocalScratch => "/local/scratch",
            Self::LocalCache => "/local/cache",
            Self::LocalState => "/local/state",
        }
    }
}

/// How a key names a file below the namespace root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFormat {
    /// `<shard>/<cid>`, the shard being the first four hex digits of the CID string's SHA-1.
    ShardedCid,
    /// A catalog path whose segments the keyed writer validates.
    CatalogPath,
    /// The producer's own versioned keys and manifests.
    ProducerKey,
    /// `realms/<encoded-realm>/<level>/<x>,<y>.<crc>.zip`.
    RealmTile,
    /// One directory per request or job, removed when it ends.
    WorkDir,
    /// Files named by their single owning process.
    OwnerFiles,
}

/// Who may delete files in the namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cleanup {
    /// The blob collector, under the store's advisory lock, against this tree's own references.
    CidCollector,
    /// The publisher retires its keys and manifest dependencies.
    Publisher,
    /// The keyed writer replaces files in place; nothing collects them.
    KeyedWriter,
    /// The local owner sweeps abandoned work while protecting active owners.
    LocalOwner,
    /// The single writer compacts its own files.
    OwnerCompaction,
}

/// What must back the namespace root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackingStore {
    /// A durable mount every replica shares, included in point-in-time recovery.
    SharedDurable,
    /// The pod's own volume; contents may be lost with the pod.
    PodLocal,
    /// A retained volume bound to the logical owner, attached to one writer at a time.
    RetainedSingleWriter,
}

/// A filesystem operation the namespace's contracts depend on.
///
/// Each one states the semantics the namespace's writers require of the filesystem backing it;
/// nothing here probes or proves them on a target mount (a network filesystem in particular). A
/// filesystem that refuses an operation fails the writer that needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsOp {
    /// `O_CREAT | O_EXCL` for unique staging and spool names.
    CreateNew,
    /// `fsync` of files and their directory.
    Fsync,
    /// Atomic `rename` within one directory to publish a complete file.
    RenameWithinDir,
    /// A hard link, with a copy as the fallback across filesystems.
    LinkOrCopy,
    /// Exclusive advisory file locks (`flock`) held by a live owner and released with its process.
    ExclusiveLock,
    /// Appends to an existing file.
    Append,
    /// Directory listing and modification times for sweeps and collection.
    ListAndStat,
}

/// One namespace's declaration.
#[derive(Debug)]
pub struct NamespaceSpec {
    pub namespace: Namespace,
    /// The directory name below the placement prefix.
    pub name: &'static str,
    pub placement: Placement,
    pub owner: &'static str,
    pub readers: &'static [&'static str],
    pub writers: &'static [&'static str],
    pub key: KeyFormat,
    pub cleanup: Cleanup,
    pub backing: BackingStore,
    pub fs_ops: &'static [FsOp],
}

/// Blob trees: staging under a locked `O_EXCL` owner file, written or linked (copied across
/// filesystems), synced and renamed into place; the sweep and the collector list and stat.
const CID_TREE_OPS: &[FsOp] = &[
    FsOp::CreateNew,
    FsOp::Fsync,
    FsOp::RenameWithinDir,
    FsOp::LinkOrCopy,
    FsOp::ExclusiveLock,
    FsOp::ListAndStat,
];
/// Keyed files a single writer replaces whole: a synced `O_EXCL` sibling renamed over the key.
const KEYED_FILE_OPS: &[FsOp] = &[FsOp::CreateNew, FsOp::Fsync, FsOp::RenameWithinDir];
/// Published keys: every body lands by renaming a synced `O_EXCL` sibling over the key. The
/// database ledger (`ops.file_publications`), not the filesystem, decides which bytes an
/// immutable key holds, so no link or lock is needed on the shared mount.
const PUBLISHED_KEY_OPS: &[FsOp] = &[
    FsOp::CreateNew,
    FsOp::Fsync,
    FsOp::RenameWithinDir,
    FsOp::ListAndStat,
];
/// Local work a request or job claims: an `O_EXCL` claim locked by its live owner, which the
/// sweep lists and reclaims only once it takes the lock itself.
const CLAIMED_WORK_OPS: &[FsOp] = &[
    FsOp::CreateNew,
    FsOp::Fsync,
    FsOp::ExclusiveLock,
    FsOp::ListAndStat,
];
/// Every namespace of the node, in [`Namespace`] order.
pub const REGISTRY: &[NamespaceSpec] = &[
    NamespaceSpec {
        namespace: Namespace::Content,
        name: "content",
        placement: Placement::Shared,
        owner: "storage",
        readers: &[
            "content",
            "worlds",
            "explore",
            "social",
            "comms",
            "shop",
            "builder",
            "camera-reel",
            "gateway",
        ],
        writers: &[
            "content",
            "worlds",
            "explore",
            "social",
            "comms",
            "shop",
            "camera-reel",
        ],
        key: KeyFormat::ShardedCid,
        cleanup: Cleanup::CidCollector,
        backing: BackingStore::SharedDurable,
        fs_ops: CID_TREE_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::ItemFiles,
        name: "item-files",
        placement: Placement::Shared,
        owner: "builder",
        readers: &["builder"],
        writers: &["builder"],
        key: KeyFormat::ShardedCid,
        cleanup: Cleanup::CidCollector,
        backing: BackingStore::SharedDurable,
        fs_ops: CID_TREE_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::BadgeArt,
        name: "badge-art",
        placement: Placement::Shared,
        owner: "social",
        readers: &["social"],
        writers: &["social"],
        key: KeyFormat::CatalogPath,
        cleanup: Cleanup::KeyedWriter,
        backing: BackingStore::SharedDurable,
        fs_ops: KEYED_FILE_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::ReportEvidence,
        name: "report-evidence",
        placement: Placement::Shared,
        owner: "comms",
        readers: &["comms"],
        writers: &["comms"],
        key: KeyFormat::ShardedCid,
        cleanup: Cleanup::CidCollector,
        backing: BackingStore::SharedDurable,
        fs_ops: CID_TREE_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::AssetBundles,
        name: "asset-bundles",
        placement: Placement::Shared,
        owner: "explore",
        readers: &["explore"],
        writers: &["explore"],
        key: KeyFormat::ProducerKey,
        cleanup: Cleanup::Publisher,
        backing: BackingStore::SharedDurable,
        fs_ops: PUBLISHED_KEY_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::Imposters,
        name: "imposters",
        placement: Placement::Shared,
        owner: "explore",
        readers: &["explore"],
        writers: &["explore"],
        key: KeyFormat::RealmTile,
        cleanup: Cleanup::Publisher,
        backing: BackingStore::SharedDurable,
        fs_ops: PUBLISHED_KEY_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::EntityUploads,
        name: "entity-uploads",
        placement: Placement::LocalScratch,
        owner: "content",
        readers: &["content"],
        writers: &["content"],
        key: KeyFormat::WorkDir,
        cleanup: Cleanup::LocalOwner,
        backing: BackingStore::PodLocal,
        fs_ops: CLAIMED_WORK_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::WorldSceneUploads,
        name: "world-scene-uploads",
        placement: Placement::LocalScratch,
        owner: "worlds",
        readers: &["worlds"],
        writers: &["worlds"],
        key: KeyFormat::WorkDir,
        cleanup: Cleanup::LocalOwner,
        backing: BackingStore::PodLocal,
        fs_ops: CLAIMED_WORK_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::ItemVideoUploads,
        name: "item-video-uploads",
        placement: Placement::LocalScratch,
        owner: "builder",
        readers: &["builder"],
        writers: &["builder"],
        key: KeyFormat::WorkDir,
        cleanup: Cleanup::LocalOwner,
        backing: BackingStore::PodLocal,
        fs_ops: CLAIMED_WORK_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::PeerSnapshots,
        name: "peer-snapshots",
        placement: Placement::LocalScratch,
        owner: "content",
        readers: &["content"],
        writers: &["content"],
        key: KeyFormat::WorkDir,
        cleanup: Cleanup::LocalOwner,
        backing: BackingStore::PodLocal,
        fs_ops: CLAIMED_WORK_OPS,
    },
    NamespaceSpec {
        namespace: Namespace::ImposterBakes,
        name: "imposter-bakes",
        placement: Placement::LocalScratch,
        owner: "explore",
        readers: &["explore"],
        writers: &["explore"],
        key: KeyFormat::WorkDir,
        cleanup: Cleanup::LocalOwner,
        backing: BackingStore::PodLocal,
        fs_ops: &[
            FsOp::CreateNew,
            FsOp::Fsync,
            FsOp::RenameWithinDir,
            FsOp::ExclusiveLock,
            FsOp::ListAndStat,
        ],
    },
    NamespaceSpec {
        namespace: Namespace::PulseReplay,
        name: "pulse-replay",
        placement: Placement::LocalState,
        owner: "pulse",
        readers: &["pulse"],
        writers: &["pulse"],
        key: KeyFormat::OwnerFiles,
        cleanup: Cleanup::OwnerCompaction,
        backing: BackingStore::RetainedSingleWriter,
        fs_ops: &[
            FsOp::ExclusiveLock,
            FsOp::Append,
            FsOp::Fsync,
            FsOp::RenameWithinDir,
        ],
    },
];

impl Namespace {
    pub const ALL: [Self; 12] = [
        Self::Content,
        Self::ItemFiles,
        Self::BadgeArt,
        Self::ReportEvidence,
        Self::AssetBundles,
        Self::Imposters,
        Self::EntityUploads,
        Self::WorldSceneUploads,
        Self::ItemVideoUploads,
        Self::PeerSnapshots,
        Self::ImposterBakes,
        Self::PulseReplay,
    ];

    pub fn spec(self) -> &'static NamespaceSpec {
        &REGISTRY[self as usize]
    }

    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// The container path the layout decision assigns, such as `/shared/content`.
    pub fn container_path(self) -> PathBuf {
        Path::new(self.spec().placement.prefix()).join(self.name())
    }

    /// Whether the blob collector may unlink from this namespace's tree.
    pub fn collectable(self) -> bool {
        self.spec().cleanup == Cleanup::CidCollector
    }

    /// The namespace a stored [`name`](Self::name) denotes, such as a row's
    /// `storage_namespace`; `None` for any other text.
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|namespace| namespace.name() == name)
    }

    /// The scratch directory name under `<STORAGE_ROOT_FOLDER>/tmp` that the legacy layout uses:
    /// the upload spools keep their current names, and peer snapshot downloads, which had no
    /// scratch directory before, take their namespace's name.
    fn legacy_spool_name(self) -> Option<&'static str> {
        match self {
            Self::EntityUploads => Some("content-uploads"),
            Self::WorldSceneUploads => Some("worlds-uploads"),
            Self::ItemVideoUploads => Some("item-videos"),
            Self::PeerSnapshots => Some("peer-snapshots"),
            _ => None,
        }
    }
}

/// Whether opening a blob tree requires its directory to be a mount point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountRequirement {
    /// Any directory; created when missing. The standalone and legacy behaviour.
    Any,
    /// An existing mount point; opening fails rather than creating a pod-local directory.
    MountPoint,
}

/// One blob tree's directory and what must back it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeBinding {
    pub dir: PathBuf,
    pub mount: MountRequirement,
}

impl TreeBinding {
    pub fn any(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            mount: MountRequirement::Any,
        }
    }

    pub fn mounted(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            mount: MountRequirement::MountPoint,
        }
    }
}

/// Where new player-report evidence goes ([`StorageLayout::report_evidence_placement`]). Each
/// evidence row records the tree that holds its copy, so existing rows keep their reads whatever
/// the placement of new ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidencePlacement {
    /// The restricted report-evidence tree the layout binds: no content route or gateway alias
    /// reaches it.
    Restricted,
    /// The common content tree, as before the restricted tree existed: the legacy layout with its
    /// content tree at `<STORAGE_ROOT_FOLDER>/contents` and no report-evidence tree.
    LegacyContent,
    /// Nowhere: the content tree is on a mount of its own (an override or an explicit layout) and
    /// no report-evidence tree is bound, so evidence writers refuse rather than publish new
    /// attachments into the public tree.
    Unbound,
}

/// The directories a [`Storage`](crate::Storage) binds: the content and item-files trees, the
/// optional restricted report-evidence tree and the scratch root its upload spools live under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageLayout {
    content: TreeBinding,
    item_files: TreeBinding,
    report_evidence: Option<TreeBinding>,
    scratch: PathBuf,
    legacy_spool_names: bool,
    /// The content tree is still the legacy `<root>/contents`.
    legacy_content: bool,
}

impl StorageLayout {
    /// `STORAGE_ROOT_FOLDER` as before: `<root>/contents`, `<root>/item-files` and the scratch
    /// root `<root>/tmp`, whose spools keep their current names.
    pub fn legacy(root: &Path) -> Self {
        Self {
            content: TreeBinding::any(root.join("contents")),
            item_files: TreeBinding::any(root.join("item-files")),
            report_evidence: None,
            scratch: root.join("tmp"),
            legacy_spool_names: true,
            legacy_content: true,
        }
    }

    /// Override individual directories without changing the legacy spool names or other bindings.
    /// The node and its maintenance commands use this for an incremental mount configuration.
    pub fn with_directories(
        mut self,
        content: Option<PathBuf>,
        item_files: Option<PathBuf>,
        scratch: Option<PathBuf>,
    ) -> Self {
        if let Some(dir) = content {
            self.content.dir = dir;
            self.legacy_content = false;
        }
        if let Some(dir) = item_files {
            self.item_files.dir = dir;
        }
        if let Some(dir) = scratch {
            self.scratch = dir;
        }
        self
    }

    /// Binds the restricted report-evidence tree (`STORAGE_REPORT_EVIDENCE_DIR`); `None` leaves
    /// the binding as it is. Nothing is copied: rows naming the content tree keep reading it.
    pub fn with_report_evidence(mut self, binding: Option<TreeBinding>) -> Self {
        if binding.is_some() {
            self.report_evidence = binding;
        }
        self
    }

    /// Each directory named on its own; scratch spools are named after their namespace.
    pub fn explicit(content: TreeBinding, item_files: TreeBinding, scratch: PathBuf) -> Self {
        Self {
            content,
            item_files,
            report_evidence: None,
            scratch,
            legacy_spool_names: false,
            legacy_content: false,
        }
    }

    /// The decision's container paths below `base` (`/` in the container): the content,
    /// item-files and report-evidence trees must be mount points, and scratch is
    /// `<base>/local/scratch`.
    pub fn shared_mounts(base: &Path) -> Self {
        let under = |namespace: Namespace| {
            let path = namespace.container_path();
            base.join(path.strip_prefix("/").unwrap_or(&path))
        };
        Self::explicit(
            TreeBinding::mounted(under(Namespace::Content)),
            TreeBinding::mounted(under(Namespace::ItemFiles)),
            base.join("local/scratch"),
        )
        .with_report_evidence(Some(TreeBinding::mounted(under(Namespace::ReportEvidence))))
    }

    pub fn content(&self) -> &TreeBinding {
        &self.content
    }

    pub fn item_files(&self) -> &TreeBinding {
        &self.item_files
    }

    pub fn scratch(&self) -> &Path {
        &self.scratch
    }

    /// The restricted report-evidence tree, when bound.
    pub fn report_evidence(&self) -> Option<&TreeBinding> {
        self.report_evidence.as_ref()
    }

    /// Where evidence writers put new attachments: the restricted tree when bound, the content
    /// tree only in the legacy layout whose content tree has not moved, and nowhere otherwise.
    pub fn report_evidence_placement(&self) -> EvidencePlacement {
        if self.report_evidence.is_some() {
            EvidencePlacement::Restricted
        } else if self.legacy_content {
            EvidencePlacement::LegacyContent
        } else {
            EvidencePlacement::Unbound
        }
    }

    /// Public content, private items, report evidence and scratch must never share or contain
    /// each other's trees. Resolve existing symlinks as well as `..` before opening anything;
    /// missing suffixes are compared without creating directories in a tree another route might
    /// already serve.
    pub(crate) fn validate(&self) -> std::io::Result<()> {
        let mut paths = vec![
            ("content", resolved_directory(&self.content.dir)?),
            ("item-files", resolved_directory(&self.item_files.dir)?),
            ("scratch", resolved_directory(&self.scratch)?),
        ];
        if let Some(binding) = &self.report_evidence {
            paths.push(("report-evidence", resolved_directory(&binding.dir)?));
        }
        for (index, (name, path)) in paths.iter().enumerate() {
            for (other_name, other) in &paths[index + 1..] {
                if path.starts_with(other) || other.starts_with(path) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("{name} and {other_name} storage directories must not overlap"),
                    ));
                }
            }
        }
        Ok(())
    }

    /// The tree `dir` contains or lies in (content, item files, report evidence or scratch), as
    /// [`Self::validate`] resolves them; `None` when it is apart from all of them.
    pub fn tree_overlapping(&self, dir: &Path) -> std::io::Result<Option<&'static str>> {
        let dir = resolved_directory(dir)?;
        let mut trees = vec![
            ("content", self.content.dir.as_path()),
            ("item-files", self.item_files.dir.as_path()),
            ("scratch", self.scratch.as_path()),
        ];
        if let Some(binding) = &self.report_evidence {
            trees.push(("report-evidence", binding.dir.as_path()));
        }
        for (name, tree) in trees {
            let tree = resolved_directory(tree)?;
            if dir.starts_with(&tree) || tree.starts_with(&dir) {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// The scratch directory of a `/local/scratch` namespace. The legacy layout answers only
    /// for the upload spools it already places under `<root>/tmp` and for peer snapshot
    /// downloads; the others keep their own settings there. `None` for a namespace outside
    /// scratch.
    pub fn scratch_dir_of(&self, namespace: Namespace) -> Option<PathBuf> {
        if namespace.spec().placement != Placement::LocalScratch {
            return None;
        }
        if self.legacy_spool_names {
            return namespace
                .legacy_spool_name()
                .map(|name| self.scratch.join(name));
        }
        Some(self.scratch.join(namespace.name()))
    }
}

fn resolved_directory(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::Component;
    let mut resolved = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Prefix(_) | Component::RootDir => resolved.push(component.as_os_str()),
            Component::Normal(segment) => {
                resolved.push(segment);
                match std::fs::symlink_metadata(&resolved) {
                    Ok(_) => resolved = std::fs::canonicalize(&resolved)?,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(resolved)
}

/// Fails unless `dir` is an existing directory that is a mount point.
///
/// On Linux the answer comes from `/proc/self/mountinfo`, which also sees bind mounts of the
/// parent's filesystem; elsewhere, or when it cannot be read, from a device change between the
/// directory and its parent.
pub(crate) fn require_mount_point(dir: &Path) -> std::io::Result<()> {
    let meta = std::fs::metadata(dir)?;
    if !meta.is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    let canonical = std::fs::canonicalize(dir)?;
    if is_mount_point(&canonical)? {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{} must be a mount point and is not; refusing to write to a pod-local directory",
            dir.display()
        )))
    }
}

/// The uid owning `dir` when it is not `uid`. A store keeps a blob already there by restarting
/// its age (`utimensat`), which a blob of another uid refuses, so a tree whose root another uid
/// owns is opened with a warning: only its blobs of another uid fail a store.
#[cfg(unix)]
pub(crate) fn foreign_owner(dir: &Path, uid: u32) -> std::io::Result<Option<u32>> {
    use std::os::unix::fs::MetadataExt;
    let owner = std::fs::metadata(dir)?.uid();
    Ok((owner != uid).then_some(owner))
}

/// The uid this process runs as.
#[cfg(unix)]
#[allow(unsafe_code, reason = "reads the effective uid through libc")]
pub(crate) fn effective_uid() -> u32 {
    // SAFETY: geteuid(2) takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

fn is_mount_point(canonical: &Path) -> std::io::Result<bool> {
    let Some(parent) = canonical.parent() else {
        return Ok(true);
    };
    #[cfg(target_os = "linux")]
    if let Ok(table) = std::fs::read_to_string("/proc/self/mountinfo") {
        return Ok(mountinfo_lists(&table, canonical));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(std::fs::metadata(canonical)?.dev() != std::fs::metadata(parent)?.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = parent;
        Err(std::io::Error::other(
            "mount points cannot be verified here",
        ))
    }
}

/// Whether a `/proc/self/mountinfo` table has a mount at `path`. The mount point is the fifth
/// field, with space, tab, newline and backslash escaped as octal.
#[cfg(any(target_os = "linux", test))]
fn mountinfo_lists(table: &str, path: &Path) -> bool {
    table
        .lines()
        .filter_map(|line| line.split(' ').nth(4))
        .any(|field| Path::new(&unescape_mountinfo(field)) == path)
}

#[cfg(any(target_os = "linux", test))]
fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && let Some(octal) = field.get(i + 1..i + 4)
            && let Ok(byte) = u8::from_str_radix(octal, 8)
        {
            out.push(byte);
            i += 4;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests;
