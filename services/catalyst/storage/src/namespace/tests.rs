use super::*;
use crate::Storage;
use crate::upload_spool::UploadSpool;

fn temp(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "catalyst-layout-{tag}-{}",
        uuid::Uuid::new_v4().simple()
    ))
}

/// The container paths of the layout decision's "Where the bytes go" table.
#[test]
fn every_decided_path_is_registered_once() {
    let paths: Vec<PathBuf> = Namespace::ALL
        .iter()
        .map(|ns| ns.container_path())
        .collect();
    let expected = [
        "/shared/content",
        "/shared/item-files",
        "/shared/badge-art",
        "/shared/report-evidence",
        "/shared/asset-bundles",
        "/shared/imposters",
        "/local/scratch/entity-uploads",
        "/local/scratch/world-scene-uploads",
        "/local/scratch/item-video-uploads",
        "/local/scratch/peer-snapshots",
        "/local/scratch/imposter-bakes",
        "/local/state/pulse-replay",
    ];
    assert_eq!(paths, expected.map(PathBuf::from));
    assert_eq!(REGISTRY.len(), Namespace::ALL.len());
    for (index, spec) in REGISTRY.iter().enumerate() {
        assert_eq!(
            spec.namespace as usize, index,
            "{} is out of order",
            spec.name
        );
        assert!(!spec.owner.is_empty() && !spec.readers.is_empty() && !spec.writers.is_empty());
        assert!(!spec.fs_ops.is_empty());
    }
}

#[test]
fn placement_decides_backing_and_cleanup() {
    for spec in REGISTRY {
        match spec.placement {
            Placement::Shared => {
                assert_eq!(spec.backing, BackingStore::SharedDurable, "{}", spec.name);
                assert_ne!(spec.cleanup, Cleanup::LocalOwner, "{}", spec.name);
            }
            Placement::LocalScratch | Placement::LocalCache => {
                assert_eq!(spec.backing, BackingStore::PodLocal, "{}", spec.name);
                assert_eq!(spec.cleanup, Cleanup::LocalOwner, "{}", spec.name);
                assert_eq!(spec.key, KeyFormat::WorkDir, "{}", spec.name);
            }
            Placement::LocalState => {
                assert_eq!(
                    spec.backing,
                    BackingStore::RetainedSingleWriter,
                    "{}",
                    spec.name
                );
                assert!(spec.fs_ops.contains(&FsOp::ExclusiveLock));
                assert!(spec.fs_ops.contains(&FsOp::Append));
            }
        }
    }
}

/// Blob collection may unlink only from CID trees; producer keys, badge art, local work and the
/// replay journal belong to their owners.
#[test]
fn only_sharded_cid_trees_are_collectable() {
    let collectable: Vec<Namespace> = Namespace::ALL
        .into_iter()
        .filter(|ns| ns.collectable())
        .collect();
    assert_eq!(
        collectable,
        [
            Namespace::Content,
            Namespace::ItemFiles,
            Namespace::ReportEvidence
        ]
    );
    for ns in collectable {
        assert_eq!(ns.spec().key, KeyFormat::ShardedCid);
        assert!(ns.spec().fs_ops.contains(&FsOp::RenameWithinDir));
    }
}

/// The declared operations follow the writers: blob trees and claimed local work lock their
/// owners; published keys need a link that never replaces a name and never fall back to a copy.
#[test]
fn filesystem_contracts_name_what_their_writers_need() {
    let ops = |ns: Namespace| ns.spec().fs_ops;
    for ns in [
        Namespace::Content,
        Namespace::ItemFiles,
        Namespace::ReportEvidence,
        Namespace::EntityUploads,
        Namespace::WorldSceneUploads,
        Namespace::ItemVideoUploads,
        Namespace::PeerSnapshots,
        Namespace::ImposterBakes,
        Namespace::PulseReplay,
    ] {
        assert!(ops(ns).contains(&FsOp::ExclusiveLock), "{}", ns.name());
    }
    for ns in [
        Namespace::Content,
        Namespace::ItemFiles,
        Namespace::ReportEvidence,
    ] {
        assert!(ops(ns).contains(&FsOp::LinkOrCopy), "{}", ns.name());
    }
    for ns in [Namespace::AssetBundles, Namespace::Imposters] {
        assert!(!ops(ns).contains(&FsOp::LinkOrCopy), "{}", ns.name());
        assert!(!ops(ns).contains(&FsOp::ExclusiveLock), "{}", ns.name());
        assert!(ops(ns).contains(&FsOp::CreateNew), "{}", ns.name());
        assert!(ops(ns).contains(&FsOp::Fsync), "{}", ns.name());
        assert!(ops(ns).contains(&FsOp::RenameWithinDir), "{}", ns.name());
    }
}

#[test]
fn the_legacy_layout_keeps_storage_root_folder_paths() {
    let root = Path::new("/data/content");
    let layout = StorageLayout::legacy(root);
    assert_eq!(layout.content(), &TreeBinding::any(root.join("contents")));
    assert_eq!(
        layout.item_files(),
        &TreeBinding::any(root.join("item-files"))
    );
    assert_eq!(layout.scratch(), root.join("tmp"));
    assert_eq!(
        layout.scratch_dir_of(Namespace::EntityUploads),
        Some(root.join("tmp/content-uploads"))
    );
    assert_eq!(
        layout.scratch_dir_of(Namespace::WorldSceneUploads),
        Some(root.join("tmp/worlds-uploads"))
    );
    assert_eq!(
        layout.scratch_dir_of(Namespace::ItemVideoUploads),
        Some(root.join("tmp/item-videos"))
    );
    assert_eq!(
        layout.scratch_dir_of(Namespace::PeerSnapshots),
        Some(root.join("tmp/peer-snapshots")),
        "peer snapshot downloads stay out of the content tree"
    );
    assert_eq!(layout.scratch_dir_of(Namespace::Content), None);
}

#[tokio::test]
async fn directory_overrides_keep_legacy_spool_names() {
    let base = temp("overrides");
    let layout = StorageLayout::legacy(&base.join("legacy")).with_directories(
        Some(base.join("shared/content")),
        Some(base.join("shared/item-files")),
        Some(base.join("local/scratch")),
    );
    let storage = Storage::from_layout(layout).await.unwrap();
    assert_eq!(storage.root(), base.join("shared/content"));
    assert_eq!(
        storage.item_files().unwrap().root(),
        base.join("shared/item-files")
    );
    assert_eq!(
        storage.scratch_dir_of(Namespace::EntityUploads),
        Some(base.join("local/scratch/content-uploads"))
    );
    assert_eq!(
        storage.scratch_dir_of(Namespace::WorldSceneUploads),
        Some(base.join("local/scratch/worlds-uploads"))
    );
    assert_eq!(
        storage.scratch_dir_of(Namespace::PeerSnapshots),
        Some(base.join("local/scratch/peer-snapshots"))
    );
    assert!(!base.join("legacy").exists());
    let _ = tokio::fs::remove_dir_all(base).await;
}

#[tokio::test]
async fn overlapping_public_private_and_scratch_roots_are_rejected_before_creation() {
    let base = temp("overlap");
    for (content, items, scratch) in [
        (
            base.join("content"),
            base.join("content"),
            base.join("scratch"),
        ),
        (
            base.join("content"),
            base.join("content/private"),
            base.join("scratch"),
        ),
        (
            base.join("content"),
            base.join("items"),
            base.join("content/tmp"),
        ),
        (
            base.join("content"),
            base.join("other/../content"),
            base.join("scratch"),
        ),
    ] {
        let result = Storage::from_layout(StorageLayout::explicit(
            TreeBinding::any(content),
            TreeBinding::any(items),
            scratch,
        ))
        .await;
        assert!(result.is_err(), "overlapping namespaces must not open");
        assert!(!base.exists(), "validation must not create any directories");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_cannot_put_private_items_beneath_public_content() {
    let base = temp("symlink-overlap");
    let content = base.join("content");
    std::fs::create_dir_all(&content).unwrap();
    std::os::unix::fs::symlink(&content, base.join("alias")).unwrap();
    let result = Storage::from_layout(StorageLayout::explicit(
        TreeBinding::any(&content),
        TreeBinding::any(base.join("alias/items")),
        base.join("scratch"),
    ))
    .await;
    assert!(result.is_err());
    assert!(!content.join("items").exists());
    let _ = tokio::fs::remove_dir_all(base).await;
}

#[test]
fn the_shared_layout_requires_both_trees_mounted() {
    let layout = StorageLayout::shared_mounts(Path::new("/"));
    assert_eq!(layout.content(), &TreeBinding::mounted("/shared/content"));
    assert_eq!(
        layout.item_files(),
        &TreeBinding::mounted("/shared/item-files")
    );
    assert_eq!(layout.scratch(), Path::new("/local/scratch"));
    for ns in Namespace::ALL {
        let expected =
            (ns.spec().placement == Placement::LocalScratch).then(|| ns.container_path());
        assert_eq!(layout.scratch_dir_of(ns), expected, "{}", ns.name());
    }
}

#[test]
fn mountinfo_mount_points_are_unescaped() {
    let table = "\
22 1 259:1 / / rw,relatime - ext4 /dev/root rw
95 22 0:52 / /shared/content rw,relatime - nfs4 127.0.0.1:/ rw
96 22 0:53 /tree /shared/item\\040files rw,relatime - nfs4 127.0.0.1:/ rw
";
    assert!(mountinfo_lists(table, Path::new("/shared/content")));
    assert!(mountinfo_lists(table, Path::new("/shared/item files")));
    assert!(!mountinfo_lists(table, Path::new("/shared")));
    assert!(!mountinfo_lists(table, Path::new("/shared/content/f049")));
}

#[test]
fn a_plain_directory_is_not_a_mount_point() {
    let dir = temp("plain");
    std::fs::create_dir_all(&dir).unwrap();
    assert!(require_mount_point(&dir).is_err());
    assert!(require_mount_point(&dir.join("missing")).is_err());
    assert!(require_mount_point(Path::new("/")).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A required mount that is not there refuses the store and creates nothing in its place.
#[tokio::test]
async fn a_missing_mount_fails_closed() {
    let base = temp("mounted");
    std::fs::create_dir_all(base.join("shared/content")).unwrap();
    let opened = Storage::from_layout(StorageLayout::shared_mounts(&base)).await;
    assert!(opened.is_err(), "neither tree is a mount point");
    assert!(
        !base.join("shared/item-files").exists(),
        "no pod-local directory stands in for the mount"
    );
    assert!(!base.join("local").exists());
    let _ = std::fs::remove_dir_all(&base);
}

/// Content, item files and scratch in unrelated directories: spools go under the bound scratch,
/// a spooled part publishes into the content tree by the CID its bytes hash to, and nothing is
/// created beside either tree.
#[tokio::test]
async fn explicit_roots_are_independent_of_each_others_parents() {
    let base = temp("explicit");
    let content = base.join("volume-a/content");
    let item_files = base.join("volume-b/item-files");
    let scratch = base.join("pod/scratch");
    let storage = Storage::from_layout(StorageLayout::explicit(
        TreeBinding::any(&content),
        TreeBinding::any(&item_files),
        scratch.clone(),
    ))
    .await
    .unwrap();

    assert_eq!(storage.root(), content);
    assert_eq!(storage.namespace(), Namespace::Content);
    let items = storage.item_files().unwrap();
    assert_eq!(items.root(), item_files);
    assert_eq!(items.namespace(), Namespace::ItemFiles);
    assert_eq!(storage.scratch_dir(), scratch);
    assert_eq!(items.scratch_dir(), scratch, "both trees share one scratch");
    assert_eq!(
        storage
            .cid_trees()
            .map(|tree| tree.namespace())
            .collect::<Vec<_>>(),
        [Namespace::Content, Namespace::ItemFiles],
        "the collector walks only the bound CID trees"
    );

    let uploads = storage.scratch_dir_of(Namespace::EntityUploads).unwrap();
    assert_eq!(uploads, scratch.join("entity-uploads"));
    let mut spool = UploadSpool::create(&uploads, "test", false).await.unwrap();
    assert!(spool.dir().starts_with(&uploads));
    let mut part = spool.part().await.unwrap();
    part.write(b"explicit bytes").await.unwrap();
    let file = part.finish("file".into()).await.unwrap();

    storage.store_file(&file.hash, &file.path).await.unwrap();
    assert_eq!(
        storage.retrieve(&file.hash).await.unwrap().unwrap(),
        "explicit bytes"
    );
    let stored = storage.file_path(&file.hash).await.unwrap().unwrap();
    assert!(stored.starts_with(&content));
    let info = storage.file_info(&file.hash).await.unwrap().unwrap();
    assert_eq!(info.size, 14);
    assert_eq!(
        info.modified,
        Some(std::fs::metadata(&stored).unwrap().modified().unwrap()),
        "the handle reports the stored file's time"
    );
    assert!(!items.exist(&file.hash).await.unwrap());

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let inode = std::fs::metadata(&stored).unwrap().ino();
        storage.store_file(&file.hash, &file.path).await.unwrap();
        assert_eq!(
            std::fs::metadata(&stored).unwrap().ino(),
            inode,
            "an existing valid blob is kept"
        );
    }

    items
        .store(&file.hash, "explicit bytes".into())
        .await
        .unwrap();
    assert!(
        items
            .file_path(&file.hash)
            .await
            .unwrap()
            .unwrap()
            .starts_with(&item_files)
    );

    assert!(!base.join("volume-a/tmp").exists());
    assert!(!base.join("volume-b/tmp").exists());
    drop(spool);
    let _ = tokio::fs::remove_dir_all(&base).await;
}

/// `from_config` is the legacy layout: the same trees and scratch root as before.
#[tokio::test]
async fn from_config_opens_the_legacy_layout() {
    let root = temp("legacy");
    let storage = Storage::from_config(&root).await.unwrap();
    assert_eq!(storage.layout(), &StorageLayout::legacy(&root));
    assert_eq!(storage.root(), root.join("contents"));
    assert_eq!(
        storage.item_files().unwrap().root(),
        root.join("item-files")
    );
    assert_eq!(storage.scratch_dir(), root.join("tmp"));
    assert_eq!(
        storage.item_files().unwrap().scratch_dir(),
        root.join("tmp")
    );
    assert_eq!(
        storage.scratch_dir_of(Namespace::EntityUploads),
        Some(root.join("tmp/content-uploads"))
    );
    let _ = tokio::fs::remove_dir_all(&root).await;
}

/// A tree another uid owns is reported for the open's warning; one this process owns is not.
#[cfg(unix)]
#[test]
fn a_tree_of_another_uid_is_reported() {
    let root = temp("owner");
    std::fs::create_dir_all(&root).unwrap();
    let uid = effective_uid();
    assert_eq!(foreign_owner(&root, uid).unwrap(), None);
    assert_eq!(
        foreign_owner(&root, uid.wrapping_add(1)).unwrap(),
        Some(uid)
    );
    let _ = std::fs::remove_dir_all(&root);
}
