#![allow(
    clippy::cast_possible_truncation,
    reason = "test fixtures use small literal values"
)]

use super::*;
use crate::wait_for_staging_cleanup;

const HASH: &str = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenosa7776";
const OTHER: &str = "bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa";

async fn fresh(tag: &str) -> (PathBuf, Storage) {
    let tmp = std::env::temp_dir().join(format!("catalyst-storage-{tag}-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&tmp).await;
    let storage = Storage::from_config(&tmp).await.unwrap();
    (tmp, storage)
}

fn shard_dir_of(storage: &Storage, hash: &str) -> PathBuf {
    resolve_file_path(storage.root(), hash)
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn strings(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}

#[cfg(unix)]
#[allow(unsafe_code, reason = "reads the effective uid through libc")]
fn running_as_root() -> bool {
    // SAFETY: geteuid(2) takes no arguments and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[tokio::test]
async fn store_retrieve_delete_roundtrip() {
    let (tmp, storage) = fresh("rt").await;
    let data = Bytes::from_static(b"hello decentraland");

    storage.store(HASH, data.clone()).await.unwrap();
    assert!(storage.exist(HASH).await.unwrap());
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), data);
    assert_eq!(
        storage.file_info(HASH).await.unwrap().unwrap().size,
        data.len() as u64
    );

    storage.delete(HASH).await.unwrap();
    assert!(!storage.exist(HASH).await.unwrap());
    assert!(storage.retrieve(HASH).await.unwrap().is_none());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn root_layout_matches_the_nginx_alias() {
    let (tmp, storage) = fresh("layout").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    assert!(
        tmp.join("contents")
            .join(crate::hex_prefix(HASH))
            .join(HASH)
            .is_file()
    );
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn delete_missing_is_silent_and_delete_strict_on_missing_is_ok() {
    let (tmp, storage) = fresh("delmiss").await;
    storage.delete(HASH).await.unwrap();
    storage.delete_strict(HASH).await.unwrap();
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn invalid_id_is_rejected_by_point_lookups_and_a_miss_for_open() {
    let (tmp, storage) = fresh("bad").await;

    match storage.exist("../etc/passwd").await {
        Err(StorageError::InvalidId(_)) => {}
        other => panic!("expected InvalidId, got {:?}", other),
    }
    match storage.store("Qm\0evil", Bytes::from_static(b"")).await {
        Err(StorageError::InvalidId(_)) => {}
        other => panic!("expected InvalidId, got {:?}", other),
    }
    assert!(storage.open("../etc/passwd").await.unwrap().is_none());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn exist_multiple_invalid_id_is_a_per_id_miss() {
    let (tmp, storage) = fresh("batch").await;
    let over_long = format!("ba{}", "a".repeat(200));
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();

    let results = storage
        .exist_multiple(&strings(&[&over_long, HASH, "../etc/passwd", OTHER]))
        .await
        .unwrap();
    assert_eq!(results.len(), 4);
    assert!(!results[&over_long]);
    assert!(results[HASH]);
    assert!(!results["../etc/passwd"]);
    assert!(!results[OTHER]);

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn retrieve_ignores_gzip_companion() {
    let (tmp, storage) = fresh("gzip").await;
    let raw_data = Bytes::from_static(b"raw content");
    storage.store(HASH, raw_data.clone()).await.unwrap();

    let raw_path = resolve_file_path(storage.root(), HASH).unwrap();
    let gzip_path = PathBuf::from(format!("{}.gzip", raw_path.display()));
    tokio::fs::write(&gzip_path, b"attacker-planted gzip content")
        .await
        .unwrap();

    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        raw_data,
        "retrieve() must NOT prefer a `.gzip` sibling (unverified)"
    );
    assert_eq!(
        storage.file_info(HASH).await.unwrap().unwrap().size,
        raw_data.len() as u64
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[cfg(unix)]
#[tokio::test]
async fn read_probes_report_faults_not_misses() {
    if running_as_root() {
        eprintln!("skipping: permissions do not bind when running as root");
        return;
    }
    let (tmp, storage) = fresh("fault").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();

    let shard_dir = shard_dir_of(&storage, HASH);
    set_mode(&shard_dir, 0o000);

    assert!(matches!(
        storage.exist(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.retrieve(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.file_info(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.read_range(HASH, 0, 0).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(storage.open(HASH).await, Err(StorageError::Io(_))));

    set_mode(&shard_dir, 0o755);
    assert!(storage.exist(HASH).await.unwrap());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn non_regular_file_at_content_path_is_a_fault() {
    let (tmp, storage) = fresh("squat").await;
    let path = resolve_file_path(storage.root(), HASH).unwrap();
    tokio::fs::create_dir_all(&path).await.unwrap();

    assert!(matches!(
        storage.exist(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.retrieve(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.file_info(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(storage.open(HASH).await, Err(StorageError::Io(_))));

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[cfg(unix)]
#[tokio::test]
async fn delete_strict_propagates_unlink_faults() {
    if running_as_root() {
        eprintln!("skipping: permissions do not bind when running as root");
        return;
    }
    let (tmp, storage) = fresh("delstrict").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();

    let shard_dir = shard_dir_of(&storage, HASH);
    set_mode(&shard_dir, 0o555);

    assert!(matches!(
        storage.delete_strict(HASH).await,
        Err(StorageError::Io(_))
    ));
    storage.delete(HASH).await.unwrap();
    assert!(
        storage.exist(HASH).await.unwrap(),
        "file must still be there"
    );

    set_mode(&shard_dir, 0o755);
    storage.delete_strict(HASH).await.unwrap();
    assert!(!storage.exist(HASH).await.unwrap());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn reads_of_a_never_created_shard_are_a_plain_miss_and_create_nothing() {
    let (tmp, storage) = fresh("virgin").await;
    let shard_dir = shard_dir_of(&storage, HASH);

    assert!(!storage.exist(HASH).await.unwrap());
    assert!(storage.retrieve(HASH).await.unwrap().is_none());
    assert!(storage.file_info(HASH).await.unwrap().is_none());
    assert!(storage.read_range(HASH, 0, 31).await.unwrap().is_none());
    assert!(storage.open(HASH).await.unwrap().is_none());
    storage.delete(HASH).await.unwrap();
    storage.delete_strict(HASH).await.unwrap();

    assert!(
        !shard_dir.exists(),
        "a read must not create {}",
        shard_dir.display()
    );
    let mut entries = tokio::fs::read_dir(storage.root()).await.unwrap();
    assert!(
        entries.next_entry().await.unwrap().is_none(),
        "reads must leave the storage root empty"
    );

    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    assert!(shard_dir.is_dir());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn read_range_serves_only_the_window() {
    let (tmp, storage) = fresh("range").await;
    storage
        .store(HASH, Bytes::from_static(b"0123456789"))
        .await
        .unwrap();

    assert_eq!(
        storage.read_range(HASH, 0, 3).await.unwrap().unwrap(),
        Bytes::from_static(b"0123")
    );
    assert_eq!(
        storage.read_range(HASH, 4, 6).await.unwrap().unwrap(),
        Bytes::from_static(b"456"),
        "the window starts where it was asked to, not at the beginning of the file"
    );
    assert_eq!(
        storage.read_range(HASH, 8, 4096).await.unwrap().unwrap(),
        Bytes::from_static(b"89"),
        "an end past the last byte is clamped to it"
    );
    assert_eq!(
        storage.read_range(HASH, 9, 9).await.unwrap().unwrap(),
        Bytes::from_static(b"9")
    );
    assert!(
        storage.read_range(HASH, 10, 20).await.unwrap().is_none(),
        "a window that starts past the end holds no bytes"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn into_range_body_streams_only_the_window() {
    let (tmp, storage) = fresh("range-body").await;
    storage
        .store(HASH, Bytes::from_static(b"0123456789"))
        .await
        .unwrap();

    for (start, end, expected) in [
        (0, 3, &b"0123"[..]),
        (4, 6, b"456"),
        (8, 4096, b"89"),
        (10, 20, b""),
    ] {
        let opened = storage.open(HASH).await.unwrap().unwrap();
        let body = opened.into_range_body(start, end).await.unwrap();
        assert_eq!(
            axum::body::to_bytes(body, usize::MAX).await.unwrap(),
            Bytes::from_static(expected),
            "window {start}-{end}"
        );
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn open_replays_the_sniffed_head_and_streams_the_rest() {
    let (tmp, storage) = fresh("open").await;
    let mut blob = vec![0u8; 200 * 1024];
    for (i, b) in blob.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let blob = Bytes::from(blob);
    storage.store(HASH, blob.clone()).await.unwrap();

    let mut opened = storage.open(HASH).await.unwrap().unwrap();
    assert_eq!(
        opened.size,
        blob.len() as u64,
        "the size comes from the descriptor being returned"
    );
    let head = opened.read_range(0, 31).await.unwrap();
    assert_eq!(&head[..], &blob[..32]);
    let body = axum::body::to_bytes(opened.into_body(head), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        body, blob,
        "the head is replayed once and the rest follows it"
    );

    let mut opened = storage.open(HASH).await.unwrap().unwrap();
    assert_eq!(&opened.read_range(10, 19).await.unwrap()[..], &blob[10..20]);
    assert!(
        opened
            .read_range(blob.len() as u64, u64::MAX)
            .await
            .unwrap()
            .is_empty()
    );

    let body = axum::body::to_bytes(
        storage
            .open(HASH)
            .await
            .unwrap()
            .unwrap()
            .into_body(Bytes::new()),
        usize::MAX,
    )
    .await
    .unwrap();
    assert_eq!(body, blob, "with nothing consumed the whole file streams");

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn destroyed_shard_is_a_fault_not_a_miss_and_the_report_is_stable() {
    let (tmp, storage) = fresh("destroyed").await;
    let shard_dir = shard_dir_of(&storage, HASH);

    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    tokio::fs::remove_dir_all(&shard_dir).await.unwrap();

    for attempt in 1..=3 {
        assert!(
            matches!(storage.exist(HASH).await, Err(StorageError::Io(_))),
            "read {attempt} of a destroyed shard must still report the damage"
        );
    }
    assert!(matches!(
        storage.retrieve(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.file_info(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.read_range(HASH, 0, 3).await,
        Err(StorageError::Io(_))
    ));
    assert!(
        matches!(storage.open(HASH).await, Err(StorageError::Io(_))),
        "a destroyed shard is a fault, not a 404"
    );
    assert!(
        !shard_dir.exists(),
        "the faulting read must not have healed the shard"
    );

    storage.store(HASH, Bytes::from_static(b"y")).await.unwrap();
    assert!(storage.exist(HASH).await.unwrap());
    assert!(storage.exist(HASH).await.unwrap());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// `from_config()` created the root, so nothing else has to prove it existed. Without the rule a
/// wiped volume answers "absent" for the entire key space -- one `rm -rf` read back as an empty node
/// by every consumer that syncs from it.
#[tokio::test]
async fn a_destroyed_root_is_a_fault_not_an_empty_node() {
    let (tmp, storage) = fresh("noroot").await;

    assert!(
        !storage.exist(OTHER).await.unwrap(),
        "with the root intact it is an ordinary miss"
    );

    tokio::fs::remove_dir_all(storage.root()).await.unwrap();
    assert!(
        matches!(storage.exist(OTHER).await, Err(StorageError::Io(_))),
        "a read must not report absence out of a root that is not there"
    );
    assert!(matches!(
        storage.retrieve(OTHER).await,
        Err(StorageError::Io(_))
    ));
    assert!(
        matches!(storage.open(OTHER).await, Err(StorageError::Io(_))),
        "including the streaming one"
    );
    assert!(
        !storage.root().exists(),
        "the faulting read must not have healed the root"
    );

    storage
        .store(OTHER, Bytes::from_static(b"x"))
        .await
        .unwrap();
    assert!(storage.exist(OTHER).await.unwrap());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// Why a root gets exactly ONE instance: the record of observed shards is per-instance, so two
/// instances over one root answer the same damage differently until each has reported it.
#[tokio::test]
async fn instances_over_one_root_agree_only_when_shared() {
    let (tmp, shared) = fresh("twoinst").await;
    let shared = std::sync::Arc::new(shared);
    let reader = shared.clone();
    shared.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    tokio::fs::remove_dir_all(shard_dir_of(&shared, HASH))
        .await
        .unwrap();
    assert!(
        matches!(reader.exist(HASH).await, Err(StorageError::Io(_))),
        "a clone of the shared instance reports the same damage the writer would"
    );

    let writer = Storage::from_config(&tmp).await.unwrap();
    let stranger = Storage::from_config(&tmp).await.unwrap();
    writer.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    tokio::fs::remove_dir_all(shard_dir_of(&writer, HASH))
        .await
        .unwrap();
    assert!(matches!(writer.exist(HASH).await, Err(StorageError::Io(_))));
    assert!(
        !stranger.exist(HASH).await.unwrap(),
        "documents the divergence: an instance that observed nothing reports a plain miss"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[cfg(unix)]
#[tokio::test]
#[allow(unsafe_code, reason = "makes a FIFO through libc")]
async fn a_fifo_at_a_content_path_is_rejected_not_awaited() {
    let (tmp, storage) = fresh("fifo").await;
    let path = resolve_file_path(storage.root(), HASH).unwrap();
    tokio::fs::create_dir_all(path.parent().unwrap())
        .await
        .unwrap();

    let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(
        // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call.
        unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) },
        0,
        "failed to create the test FIFO"
    );

    let verdict = tokio::time::timeout(std::time::Duration::from_secs(5), storage.open(HASH))
        .await
        .expect("open blocked on a writer-less FIFO");
    assert!(
        matches!(verdict, Err(StorageError::Io(_))),
        "a FIFO is not content: it must be a fault"
    );
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), storage.exist(HASH))
            .await
            .expect("exist blocked on a writer-less FIFO"),
        Err(StorageError::Io(_))
    ));

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// The answer comes from the tree, so which reader asks first cannot decide what the others are told
/// -- the alternative hands the fault to one of them and a silent 404 to the other fifteen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_destroyed_shard_is_reported_to_every_concurrent_reader() {
    let (tmp, storage) = fresh("race").await;
    let storage = std::sync::Arc::new(storage);
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    tokio::fs::remove_dir_all(shard_dir_of(&storage, HASH))
        .await
        .unwrap();

    let readers: Vec<_> = (0..16)
        .map(|_| {
            let storage = storage.clone();
            tokio::spawn(async move { storage.exist(HASH).await })
        })
        .collect();
    for reader in readers {
        assert!(matches!(reader.await.unwrap(), Err(StorageError::Io(_))));
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// The store is dropped right after it hands the staging create to its detached task: the step
/// where a guard held by the caller leaked the file the task went on to create.
#[tokio::test]
async fn cancelled_store_leaves_no_staging_file() {
    let (tmp, storage) = fresh("cancel").await;
    let tasks = tokio::runtime::Handle::current().metrics();
    assert_eq!(
        tasks.num_alive_tasks(),
        0,
        "opening the store spawns nothing"
    );
    let payload = Bytes::from(vec![3u8; 64 * 1024 * 1024]);
    let mut store = Box::pin(storage.store(HASH, payload));
    assert!(
        catalyst_shared::test_wait::until(async || {
            assert!(
                futures::poll!(&mut store).is_pending(),
                "the store finished before its staging create ran"
            );
            tasks.num_alive_tasks() > 0
        })
        .await,
        "the store never spawned its staging create"
    );
    drop(store);

    let leaked = wait_for_staging_cleanup(&shard_dir_of(&storage, HASH)).await;
    assert!(
        leaked.is_empty(),
        "cancellation must not leak staging files, found {leaked:?}"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

async fn collect_ids(storage: &Storage, prefix: Option<&str>) -> Vec<String> {
    let mut walk = storage.all_file_ids(prefix);
    let mut ids = Vec::new();
    while let Some(id) = walk.next().await.unwrap() {
        ids.push(id);
    }
    ids
}

#[tokio::test]
async fn all_file_ids_lists_stored_files() {
    let (tmp, storage) = fresh("list").await;
    let b = "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e";
    storage.store(HASH, Bytes::from_static(b"a")).await.unwrap();
    storage.store(b, Bytes::from_static(b"b")).await.unwrap();

    let ids = collect_ids(&storage, None).await;
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&HASH.to_string()));
    assert!(ids.contains(&b.to_string()));
    assert_eq!(
        collect_ids(&storage, Some("bafkreihdw")).await,
        vec![HASH.to_string()],
        "the prefix filter applies to ids"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// Deleting the second id after the first has been pulled is the only way a test can tell the two
/// shapes apart: a walk that materialized the corpus before returning would have captured the id
/// while it existed and would still offer it.
#[tokio::test]
async fn all_file_ids_streams_rather_than_buffering() {
    let (tmp, storage) = fresh("stream").await;
    let b = "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e";
    assert_ne!(
        crate::hex_prefix(HASH),
        crate::hex_prefix(b),
        "the two ids must live in different shards for the walk to reach them separately"
    );
    storage.store(HASH, Bytes::from_static(b"a")).await.unwrap();
    storage.store(b, Bytes::from_static(b"b")).await.unwrap();

    let mut walk = storage.all_file_ids(None);
    let first = walk.next().await.unwrap().expect("one id is on disk");
    let second = if first == HASH { b } else { HASH };

    storage.delete_strict(second).await.unwrap();
    assert_eq!(
        walk.next().await.unwrap(),
        None,
        "an id deleted before the walk reached it is not yielded from a buffer"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn enumeration_observes_the_shards_it_lists() {
    let (tmp, writer) = fresh("enumobs").await;
    writer.store(HASH, Bytes::from_static(b"x")).await.unwrap();

    let reader = Storage::from_config(&tmp).await.unwrap();
    assert_eq!(collect_ids(&reader, None).await, vec![HASH.to_string()]);

    tokio::fs::remove_dir_all(shard_dir_of(&reader, HASH))
        .await
        .unwrap();
    assert!(
        matches!(reader.exist(HASH).await, Err(StorageError::Io(_))),
        "a shard the walk listed and then lost is damage, not an ordinary miss"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn all_file_ids_skips_misplaced_and_non_content_entries() {
    let (tmp, storage) = fresh("misplaced").await;
    storage.store(HASH, Bytes::from_static(b"a")).await.unwrap();

    let shard = shard_dir_of(&storage, HASH);
    tokio::fs::write(shard.join(OTHER), b"b").await.unwrap();
    tokio::fs::write(shard.join(format!("{HASH}.4242.0.tmp")), b"c")
        .await
        .unwrap();
    tokio::fs::create_dir(shard.join("junkdir")).await.unwrap();

    assert_eq!(
        collect_ids(&storage, None).await,
        vec![HASH.to_string()],
        "only the id that round-trips is yielded"
    );
    assert!(
        !storage.exist(OTHER).await.unwrap(),
        "the misplaced file is indeed unreachable by id"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn file_path_follows_the_read_rules() {
    let (tmp, storage) = fresh("fpath").await;
    assert!(storage.file_path(HASH).await.unwrap().is_none());
    assert!(
        !shard_dir_of(&storage, HASH).exists(),
        "a miss creates nothing"
    );

    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    assert_eq!(
        storage.file_path(HASH).await.unwrap().unwrap(),
        resolve_file_path(storage.root(), HASH).unwrap()
    );

    tokio::fs::remove_dir_all(shard_dir_of(&storage, HASH))
        .await
        .unwrap();
    assert!(matches!(
        storage.file_path(HASH).await,
        Err(StorageError::Io(_))
    ));

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// The exact shape of the 2026-05 snapshot incident: content sitting under a key it does not hash
/// to. `exist` is happy -- there is a file there -- and only re-reading the bytes tells them apart.
#[tokio::test]
async fn stored_content_hash_reports_the_bytes_not_the_key() {
    let (tmp, storage) = fresh("verify").await;

    let data = Bytes::from(
        (0..200u32 * 262_144)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<u8>>(),
    );
    let truth = crate::auth::hash::hash_bytes_v1(&data);
    let wrong = HASH;

    storage.store(wrong, data.clone()).await.unwrap();

    assert!(storage.exist(wrong).await.unwrap(), "the file is present");
    assert_eq!(
        storage.stored_content_hash(wrong).await.unwrap().unwrap(),
        truth,
        "verification must report what the bytes hash to, not the key they were filed under"
    );

    assert!(storage.rekey(wrong, &truth).await.unwrap());
    assert!(
        !storage.exist(wrong).await.unwrap(),
        "the wrong key must stop serving; a 404 beats bytes under a CID they contradict"
    );
    assert_eq!(storage.retrieve(&truth).await.unwrap().unwrap(), data);
    assert_eq!(
        storage.stored_content_hash(&truth).await.unwrap().unwrap(),
        truth
    );

    assert!(
        !storage.rekey(wrong, &truth).await.unwrap(),
        "re-keying what is no longer there reports false rather than inventing a move"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn stored_content_hash_of_absent_id_is_none() {
    let (tmp, storage) = fresh("verify-abs").await;
    assert!(storage.stored_content_hash(OTHER).await.unwrap().is_none());
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// The moderation guard: a listed hash is a miss on every read that hands
/// out bytes or their metadata, on both halves of the projection, while the
/// presence probes keep seeing the file; the entity-aware read refuses on
/// the entity too. Point reads reject malformed CIDs before moderation, even
/// when the malformed string appears in a denylist.
#[tokio::test]
async fn a_withheld_hash_is_absent_to_every_byte_read_and_present_to_the_probes() {
    let (tmp, storage) = fresh("withheld").await;
    let data = Bytes::from_static(b"withheld bytes");
    storage.store(HASH, data.clone()).await.unwrap();
    storage.store(OTHER, data.clone()).await.unwrap();

    storage.denylist().operator_insert(HASH);
    assert!(storage.withholds(HASH) && !storage.withholds(OTHER));
    assert!(storage.retrieve(HASH).await.unwrap().is_none());
    assert!(
        storage
            .retrieve_of("bafyentity", HASH)
            .await
            .unwrap()
            .is_none()
    );
    assert!(storage.open(HASH).await.unwrap().is_none());
    assert!(storage.read_range(HASH, 0, 3).await.unwrap().is_none());
    assert!(storage.file_info(HASH).await.unwrap().is_none());
    assert!(storage.file_path(HASH).await.unwrap().is_none());
    assert!(
        storage.exist(HASH).await.unwrap(),
        "presence is bookkeeping, not bytes"
    );
    assert!(storage.exist_multiple(&[HASH, OTHER]).await.unwrap()[HASH]);
    assert!(
        storage.stored_content_hash(HASH).await.unwrap().is_some(),
        "verification reads the file"
    );
    assert_eq!(storage.retrieve(OTHER).await.unwrap().unwrap(), data);

    assert!(storage.denylist().operator_remove(HASH));
    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        data,
        "lifted: served again"
    );

    storage.denylist().add(OTHER);
    assert!(
        storage.retrieve(OTHER).await.unwrap().is_none(),
        "the camera reel's half withholds too"
    );
    assert!(storage.open(OTHER).await.unwrap().is_none());
    storage.denylist().remove(OTHER);
    assert_eq!(storage.retrieve(OTHER).await.unwrap().unwrap(), data);

    storage.denylist().operator_insert("bafyentity");
    assert!(
        storage
            .retrieve_of("bafyentity", HASH)
            .await
            .unwrap()
            .is_none(),
        "the entity withholds its files"
    );
    assert_eq!(
        storage
            .retrieve_of("bafyother", HASH)
            .await
            .unwrap()
            .unwrap(),
        data
    );

    storage.denylist().operator_insert("not a cid");
    assert!(matches!(
        storage.retrieve("not a cid").await,
        Err(StorageError::InvalidId(_))
    ));
    assert!(storage.open("not a cid").await.unwrap().is_none());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn store_file_links_a_spooled_file_and_leaves_the_source() {
    let (tmp, storage) = fresh("storefile").await;
    let scratch = storage.scratch_dir();
    assert_eq!(scratch, tmp.join("tmp"));
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part-0");
    tokio::fs::write(&src, b"spooled bytes").await.unwrap();

    storage.store_file(HASH, &src).await.unwrap();
    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        Bytes::from_static(b"spooled bytes")
    );
    assert!(src.is_file(), "the caller owns the spooled source");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let stored = storage.file_path(HASH).await.unwrap().unwrap();
        assert_eq!(
            std::fs::metadata(&stored).unwrap().ino(),
            std::fs::metadata(&src).unwrap().ino(),
            "same filesystem: linked, not copied"
        );
    }
    let mut ids = storage.all_file_ids(None);
    let mut listed = Vec::new();
    while let Some(id) = ids.next().await.unwrap() {
        listed.push(id);
    }
    assert_eq!(
        listed,
        strings(&[HASH]),
        "no staging file, nothing from tmp"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn touch_restarts_a_present_blobs_age_and_reports_an_absent_one() {
    let (tmp, storage) = fresh("touch").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let path = storage.file_path(HASH).await.unwrap().unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(7200);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();

    assert!(storage.touch(HASH).await.unwrap());
    let age = std::fs::metadata(&path)
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap_or_default();
    assert!(age < std::time::Duration::from_secs(60), "{age:?}");
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), "x");
    assert!(!storage.touch(OTHER).await.unwrap());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A blob the process may not write (blobs are stored `0644`, and a copy may be read-only) is
/// still touched by its owner: setting the times to now needs write permission or ownership.
#[cfg(unix)]
#[tokio::test]
async fn touch_needs_no_write_permission_on_an_owned_blob() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, storage) = fresh("touch-read-only").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let path = storage.file_path(HASH).await.unwrap().unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();

    assert!(storage.touch(HASH).await.unwrap());
    let age = std::fs::metadata(&path)
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap_or_default();
    assert!(age < std::time::Duration::from_secs(60), "{age:?}");

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn committed_moderation_controls_independent_replica_byte_reads() {
    let Some(writer) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*writer.connect_options()).clone())
        .await
        .unwrap();
    let (tmp, storage) = fresh("fleet-moderation").await;
    storage.denylist().bind_authority(reader.clone());
    storage
        .store(HASH, Bytes::from_static(b"photo"))
        .await
        .unwrap();
    assert!(storage.retrieve(HASH).await.unwrap().is_some());
    let image = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO camera_reel.withheld_blobs(hash, image_id, reason, withheld_at) VALUES ($1, $2, 'rejected', timezone('UTC', now()))")
        .bind(HASH).bind(image).execute(&writer).await.unwrap();
    assert!(storage.retrieve(HASH).await.unwrap().is_none());
    assert!(storage.open(HASH).await.unwrap().is_none());
    assert!(storage.read_range(HASH, 0, 1).await.unwrap().is_none());
    assert!(storage.file_info(HASH).await.unwrap().is_none());
    assert!(storage.file_path(HASH).await.unwrap().is_none());
    assert!(
        storage.exist(HASH).await.unwrap(),
        "moderation retains the stored bytes"
    );

    sqlx::query("INSERT INTO content.denylist(id, added_by) VALUES ($1, 'test')")
        .bind(HASH)
        .execute(&writer)
        .await
        .unwrap();
    sqlx::query("DELETE FROM camera_reel.withheld_blobs WHERE hash = $1")
        .bind(HASH)
        .execute(&writer)
        .await
        .unwrap();
    assert!(
        storage.retrieve(HASH).await.unwrap().is_none(),
        "release preserves operator denial"
    );
    storage
        .denylist()
        .set_remote("test-source", [HASH.to_owned()]);
    sqlx::query("DELETE FROM content.denylist WHERE id = $1")
        .bind(HASH)
        .execute(&writer)
        .await
        .unwrap();
    assert!(
        storage.retrieve(HASH).await.unwrap().is_none(),
        "operator release preserves remote denial"
    );
    storage.denylist().set_remote("test-source", []);
    assert!(storage.retrieve(HASH).await.unwrap().is_some());

    let mut rolled_back = writer.begin().await.unwrap();
    sqlx::query("INSERT INTO content.denylist(id, added_by) VALUES ($1, 'test')")
        .bind(HASH)
        .execute(&mut *rolled_back)
        .await
        .unwrap();
    assert!(
        storage.retrieve(HASH).await.unwrap().is_some(),
        "uncommitted moderation is invisible"
    );
    rolled_back.rollback().await.unwrap();
    sqlx::query("INSERT INTO camera_reel.withheld_blobs(hash, image_id, reason, withheld_at) VALUES ($1, $2, 'deleted', timezone('UTC', now()))")
        .bind(HASH).bind(image).execute(&writer).await.unwrap();
    let restarted = Storage::from_config(&tmp).await.unwrap();
    restarted.denylist().bind_authority(reader.clone());
    assert!(
        restarted.retrieve(HASH).await.unwrap().is_none(),
        "restart needs no notification replay"
    );
    reader.close().await;
    assert!(
        storage.retrieve(HASH).await.is_err(),
        "SQL failure is never permission to read bytes"
    );
    let _ = tokio::fs::remove_dir_all(tmp).await;
}

#[tokio::test]
async fn moderation_reuses_the_only_checked_out_database_connection() {
    let Some(pool) = crate::db::scratch::pool(1).await else {
        return;
    };
    let (tmp, storage) = fresh("held-connection").await;
    storage.denylist().bind_authority(pool.clone());
    storage
        .store(OTHER, Bytes::from_static(b"held"))
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        assert!(
            storage
                .retrieve_on(&mut conn, OTHER)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            storage
                .file_info_on(&mut conn, OTHER)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            storage
                .file_path_on(&mut conn, OTHER)
                .await
                .unwrap()
                .is_some()
        );
    })
    .await
    .expect("internal readers must not wait for a second pool connection");
    drop(conn);
    let _ = tokio::fs::remove_dir_all(tmp).await;
}

#[tokio::test]
async fn moderation_budget_recovers_a_saturated_pool_and_a_dropped_locked_query() {
    let Some(writer) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*writer.connect_options()).clone())
        .await
        .unwrap();
    let denylist = std::sync::Arc::new(crate::Denylist::default());
    denylist.bind_authority(reader.clone());
    let held = reader.acquire().await.unwrap();
    let started = std::time::Instant::now();
    assert!(matches!(
        denylist.contains_authoritative("missing").await,
        Err(sqlx::Error::PoolTimedOut)
    ));
    assert!(started.elapsed() < std::time::Duration::from_secs(7));
    drop(held);
    let mut lock = writer.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.denylist IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let reading = {
        let denylist = denylist.clone();
        tokio::spawn(async move { denylist.contains_authoritative("missing").await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_locks WHERE relation='content.denylist'::regclass AND NOT granted)")
                .fetch_one(&writer).await.unwrap();
            if waiting { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    reading.abort();
    let _ = reading.await;
    // The lock is still held. PostgreSQL's statement budget must finish the
    // dropped read and queued rollback, allowing this same one-slot pool back.
    tokio::time::timeout(
        std::time::Duration::from_secs(4),
        sqlx::query("SELECT 1").execute(&reader),
    )
    .await
    .expect("dropped moderation must not pin the pool for its default timeout")
    .unwrap();
    lock.rollback().await.unwrap();
    assert!(!denylist.contains_authoritative("missing").await.unwrap());
    let direct_started = std::time::Instant::now();
    for _ in 0..100 {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM content.denylist WHERE id='missing') OR EXISTS(SELECT 1 FROM camera_reel.withheld_blobs WHERE hash='missing')")
            .fetch_one(&reader).await.unwrap();
    }
    let direct = direct_started.elapsed();
    let bounded_started = std::time::Instant::now();
    for _ in 0..100 {
        assert!(!denylist.contains_authoritative("missing").await.unwrap());
    }
    eprintln!(
        "local sequential authority sample: 100 direct={direct:?}; 100 transaction-bounded={:?}; existing connection pool, empty moderation tables",
        bounded_started.elapsed()
    );
    reader.close().await;
    writer.close().await;
}

#[tokio::test]
async fn moderation_preserves_a_borrowed_transactions_shorter_statement_budget() {
    let Some(writer) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*writer.connect_options()).clone())
        .await
        .unwrap();
    let denylist = crate::Denylist::default();
    denylist.bind_authority(reader.clone());
    let mut tx = reader.begin().await.unwrap();
    // Shorter than moderation's own 2 s, and long enough for a loaded runner's empty read.
    sqlx::query("SET LOCAL statement_timeout='1500ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        !denylist
            .contains_authoritative_on(&mut tx, "missing")
            .await
            .unwrap()
    );
    let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(timeout, "1500ms");
    tx.rollback().await.unwrap();
    let mut lock = writer.begin().await.unwrap();
    sqlx::query("LOCK TABLE camera_reel.withheld_blobs IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let mut tx = reader.begin().await.unwrap();
    sqlx::query("SET LOCAL statement_timeout='100ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let error = denylist
        .contains_authoritative_on(&mut tx, "missing")
        .await
        .unwrap_err();
    assert_eq!(
        error.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("57014")
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    assert!(
        sqlx::query("SELECT 1").execute(&mut *tx).await.is_err(),
        "caller must roll back the aborted transaction"
    );
    tx.rollback().await.unwrap();
    lock.rollback().await.unwrap();
    assert!(!denylist.contains_authoritative("missing").await.unwrap());
    reader.close().await;
    writer.close().await;
}

/// Two stores over one root stand for two processes sharing it: both counters start at the same
/// sequence, and only the per-instance token keeps their staging names apart.
#[tokio::test]
async fn stores_sharing_a_root_never_share_a_staging_path() {
    let (tmp, a) = fresh("shared-root").await;
    let b = Storage::from_config(&tmp).await.unwrap();
    let path = resolve_file_path(a.root(), HASH).unwrap();
    assert_ne!(
        a.staging_path(&path, "content"),
        b.staging_path(&path, "content"),
        "the same hash at the same sequence"
    );

    let scratch = a.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part-0");
    let bytes = vec![7u8; 256 * 1024];
    tokio::fs::write(&src, &bytes).await.unwrap();
    let mut writes: Vec<futures::future::BoxFuture<'_, Result<(), StorageError>>> = Vec::new();
    for _ in 0..16 {
        for store in [&a, &b] {
            writes.push(Box::pin(store.store(HASH, Bytes::from(bytes.clone()))));
            writes.push(Box::pin(store.store_file(HASH, &src)));
        }
    }
    for result in futures::future::join_all(writes).await {
        result.unwrap();
    }
    assert_eq!(a.retrieve(HASH).await.unwrap().unwrap(), bytes);
    let leaked = wait_for_staging_cleanup(&shard_dir_of(&a, HASH)).await;
    assert!(leaked.is_empty(), "{leaked:?}");

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A staging name that is already taken belongs to another writer: neither the link nor the
/// copy may replace it.
#[test]
fn link_or_copy_never_replaces_an_existing_file() {
    let dir = std::env::temp_dir().join(format!("catalyst-link-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let (src, dst) = (dir.join("src"), dir.join("dst"));
    std::fs::write(&src, b"mine").unwrap();
    std::fs::write(&dst, b"theirs").unwrap();
    let copies = store_file_copy_fallbacks();

    let error = link_or_copy(|a, b| std::fs::hard_link(a, b), &src, &dst).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&dst).unwrap(), b"theirs");
    assert_eq!(
        store_file_copy_fallbacks(),
        copies,
        "no copy over an existing file"
    );

    // The copy a store without hard links takes: a fresh name gets the bytes, a taken one is
    // refused and keeps its own.
    let fresh = dir.join("fresh");
    copy_new(&src, &fresh).unwrap();
    assert_eq!(std::fs::read(&fresh).unwrap(), b"mine");
    let error = copy_new(&src, &dst).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&dst).unwrap(), b"theirs");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn only_errors_a_link_cannot_overcome_fall_back_to_a_copy() {
    let os = std::io::Error::from_raw_os_error;
    for code in [
        libc::EXDEV,
        libc::EPERM,
        libc::ENOTSUP,
        libc::EOPNOTSUPP,
        libc::ENOSYS,
        libc::EMLINK,
        // The Linux kernel's internal ENOTSUPP, which an NFS client can leak.
        524,
    ] {
        assert!(link_unsupported(&os(code)), "{code}");
    }
    for code in [
        libc::EEXIST,
        libc::ENOENT,
        libc::EACCES,
        libc::EIO,
        libc::ENOSPC,
    ] {
        assert!(!link_unsupported(&os(code)), "{code}");
    }
}

/// On a store without hard links (`link(2)` answers `EPERM`), `store_file` copies: the blob holds
/// the bytes in an inode of its own, the source stays, and no staging file is left.
#[cfg(unix)]
#[tokio::test]
async fn store_file_copies_where_a_hard_link_cannot_work() {
    use std::os::unix::fs::MetadataExt;

    let (tmp, mut storage) = fresh("copy-fallback").await;
    storage.hard_link = |_, _| Err(std::io::Error::from_raw_os_error(libc::EPERM));
    let scratch = storage.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part-0");
    tokio::fs::write(&src, b"copied bytes").await.unwrap();
    let copies = store_file_copy_fallbacks();

    storage.store_file(HASH, &src).await.unwrap();
    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        "copied bytes"
    );
    let stored = storage.file_path(HASH).await.unwrap().unwrap();
    assert_ne!(
        std::fs::metadata(&stored).unwrap().ino(),
        std::fs::metadata(&src).unwrap().ino(),
        "copied, not linked"
    );
    assert!(store_file_copy_fallbacks() > copies);
    assert!(src.is_file());
    let leaked = wait_for_staging_cleanup(&shard_dir_of(&storage, HASH)).await;
    assert!(leaked.is_empty(), "{leaked:?}");

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

fn age_to_two_hours(path: &Path) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))
        .unwrap();
}

fn age_of(path: &Path) -> std::time::Duration {
    std::fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap_or_default()
}

/// Storing a hash that is already present keeps the live file (same inode, so a reader holding it
/// open is undisturbed) and makes it young again for the collector, through both writers.
#[cfg(unix)]
#[tokio::test]
async fn storing_a_present_hash_keeps_the_file_and_refreshes_its_age() {
    use std::os::unix::fs::MetadataExt;

    let (tmp, storage) = fresh("keep").await;
    let data = Bytes::from_static(b"stored once");
    storage.store(HASH, data.clone()).await.unwrap();
    let path = storage.file_path(HASH).await.unwrap().unwrap();
    let inode = std::fs::metadata(&path).unwrap().ino();

    age_to_two_hours(&path);
    storage.store(HASH, data.clone()).await.unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode, "kept");
    assert!(age_of(&path) < std::time::Duration::from_secs(60));

    let scratch = storage.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part-0");
    tokio::fs::write(&src, &data).await.unwrap();
    age_to_two_hours(&path);
    storage.store_file(HASH, &src).await.unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode, "kept");
    assert!(age_of(&path) < std::time::Duration::from_secs(60));
    assert!(
        wait_for_staging_cleanup(&shard_dir_of(&storage, HASH))
            .await
            .is_empty()
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A stored file of another length (a truncated copy) is replaced, not kept.
#[tokio::test]
async fn storing_over_a_short_file_replaces_it() {
    let (tmp, storage) = fresh("short").await;
    storage
        .store(HASH, Bytes::from_static(b"trunc"))
        .await
        .unwrap();
    storage
        .store(HASH, Bytes::from_static(b"truncated no more"))
        .await
        .unwrap();
    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        "truncated no more"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A blob removed between the probe and the refresh is not kept: the refresh fails by path and
/// the store writes the file again.
#[tokio::test]
async fn a_blob_removed_after_the_probe_is_written_again() {
    let (tmp, storage) = fresh("vanish").await;
    let data = Bytes::from_static(b"here, then gone");
    storage.store(HASH, data.clone()).await.unwrap();
    let path = storage.file_path(HASH).await.unwrap().unwrap();

    assert!(matches!(
        storage.found(&path, data.len() as u64).await.unwrap(),
        Found::Intact
    ));
    tokio::fs::remove_file(&path).await.unwrap();
    let gone = refresh_stored(set_times_to_now, &path).await.unwrap_err();
    assert_eq!(
        gone.kind(),
        std::io::ErrorKind::NotFound,
        "nothing left to keep"
    );

    storage.store(HASH, data.clone()).await.unwrap();
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), data);

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn checked_reads_do_not_repeat_authority_and_invalid_ids_do_not_query() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let (tmp, storage) = fresh("checked-read").await;
    storage.denylist().bind_authority(pool.clone());
    storage
        .store(HASH, Bytes::from_static(b"checked"))
        .await
        .unwrap();
    let checked = storage.check(HASH).await.unwrap().unwrap();
    assert_eq!(storage.denylist().authority_statement_count(), 1);
    assert!(
        !checked.belongs_to(storage.item_files().unwrap()),
        "a check cannot authorize the other tree"
    );
    assert!(std::sync::Arc::ptr_eq(
        storage.denylist(),
        storage.item_files().unwrap().denylist()
    ));
    assert_eq!(checked.hash(), HASH);
    assert!(checked.open().await.unwrap().is_some());
    assert_eq!(
        checked.retrieve().await.unwrap().unwrap(),
        Bytes::from_static(b"checked")
    );
    assert_eq!(storage.denylist().authority_statement_count(), 1);
    for invalid in ["invalid", "../secret", ""] {
        storage.denylist().operator_insert(invalid);
        assert!(matches!(
            storage.retrieve(invalid).await,
            Err(StorageError::InvalidId(_) | StorageError::PathTraversal(_))
        ));
        assert!(storage.check(invalid).await.is_err());
        assert!(storage.open(invalid).await.unwrap().is_none());
    }
    assert_eq!(storage.denylist().authority_statement_count(), 1);
    pool.close().await;
    assert!(matches!(
        storage.check(HASH).await,
        Err(StorageError::Authority(_))
    ));
    tokio::fs::remove_dir_all(tmp).await.unwrap();
}

/// The staging and owner files under `shard`, sorted.
fn staging_entries(shard: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(shard)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.to_str().is_some_and(|p| {
                        p.ends_with(crate::STAGING_SUFFIX)
                            || p.ends_with(crate::STAGING_OWNER_SUFFIX)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// What a [`sweeping_hook`] saw at each step: the step, what its sweep took, what stayed.
type Sightings = Arc<parking_lot::Mutex<Vec<(crate::StagingStep, usize, usize)>>>;

/// A hook that, at each step once the owner's lock is held, ages every staging and owner file in
/// `shard` past the orphan age and runs a sweep with no age to wait for, recording the step, what
/// it swept and what stayed. Before the lock a sweep may take the owner file, which the claim
/// then fails on ([`a_sweep_before_the_lock_fails_every_publication_before_it_stages`]).
fn sweeping_hook(root: PathBuf, shard: PathBuf) -> (crate::StagingHook, Sightings) {
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let record = seen.clone();
    let hook: crate::StagingHook = Arc::new(move |step| {
        let before = staging_entries(&shard);
        let swept = if step == crate::StagingStep::OwnerCreated {
            0
        } else {
            for path in &before {
                age_to_two_hours(path);
            }
            crate::sweep_staging(&root, std::time::Duration::ZERO).swept
        };
        let after = staging_entries(&shard);
        assert_eq!(
            before, after,
            "{step:?}: a sweep removed a live writer's files"
        );
        record.lock().push((step, swept, after.len()));
    });
    (hook, seen)
}

/// Every writer of every CID tree, linking and copying, paused after the owner's lock, once the
/// staging file is exposed and right before the publishing rename, with a sweep running there over
/// files aged past the orphan age: the sweep takes nothing, the owner file exists before the
/// staging file, the bytes are published, and nothing of the staging is left.
#[tokio::test(flavor = "multi_thread")]
async fn paused_publications_keep_their_staging_on_every_tree() {
    use crate::StagingStep::{Exposed, Locked, OwnerCreated, Synced};

    let tmp = std::env::temp_dir().join(format!(
        "catalyst-storage-paused-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let layout = StorageLayout::legacy(&tmp)
        .with_report_evidence(Some(TreeBinding::any(tmp.join("report-evidence"))));
    let mut storage = Storage::from_layout(layout).await.unwrap();
    for copy in [false, true] {
        if copy {
            let no_link: fn(&Path, &Path) -> std::io::Result<()> =
                |_, _| Err(std::io::Error::from_raw_os_error(libc::EXDEV));
            storage.hard_link = no_link;
            for tree in [&mut storage.item_files, &mut storage.report_evidence] {
                Arc::get_mut(tree.as_mut().unwrap()).unwrap().hard_link = no_link;
            }
        }
        let scratch = storage.scratch_dir();
        tokio::fs::create_dir_all(&scratch).await.unwrap();
        let namespaces: Vec<Namespace> = storage.cid_trees().map(|t| t.namespace()).collect();
        assert_eq!(
            namespaces,
            [
                Namespace::Content,
                Namespace::ItemFiles,
                Namespace::ReportEvidence
            ]
        );
        for namespace in namespaces {
            let tree = storage.tree(namespace).unwrap();
            for (hash, by_file) in [(HASH, false), (OTHER, true)] {
                let _ = tree.delete(hash).await;
                let shard = shard_dir_of(tree, hash);
                let (hook, seen) = sweeping_hook(tree.root().to_path_buf(), shard.clone());
                let bytes = format!("{namespace:?} {by_file} {copy}").into_bytes();
                if by_file {
                    let src = scratch.join("part");
                    std::fs::write(&src, &bytes).unwrap();
                    tree.store_file_with(hash, &src, hook).await.unwrap();
                } else {
                    tree.store_with(hash, Bytes::from(bytes.clone()), hook)
                        .await
                        .unwrap();
                }
                let what = format!("{namespace:?} by_file={by_file} copy={copy}");
                let stored = resolve_file_path(tree.root(), hash).unwrap();
                assert_eq!(std::fs::read(&stored).unwrap(), bytes, "{what}");
                let steps: Vec<_> = seen.lock().iter().map(|(s, _, _)| *s).collect();
                assert_eq!(steps, [OwnerCreated, Locked, Exposed, Synced], "{what}");
                assert!(
                    seen.lock().iter().all(|(_, swept, _)| *swept == 0),
                    "{what}: {:?}",
                    seen.lock()
                );
                let held: Vec<_> = seen.lock().iter().map(|(_, _, n)| *n).collect();
                assert_eq!(
                    held,
                    [1, 1, 2, 2],
                    "{what}: the owner exists before the staging"
                );
                let leaked = wait_for_staging_cleanup(&shard).await;
                assert!(leaked.is_empty(), "{what}: {leaked:?}");
            }
        }
    }
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// `store_file` from a locked source -- a Builder item video or a peer snapshot is a file
/// [`ScratchClaim`](crate::upload_spool::ScratchClaim) whose lock is on the very inode the
/// staging name links -- neither blocks on that lock nor takes it from its owner, and a sweep of
/// either root at the exposed step leaves both.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn store_file_from_a_locked_scratch_claim_keeps_the_claim() {
    use crate::upload_spool::{ClaimKind, ScratchClaim, sweep_unclaimed};
    use std::os::unix::fs::MetadataExt;

    let (tmp, storage) = fresh(&format!("claimed-src-{}", uuid::Uuid::new_v4().simple())).await;
    let scratch = storage.scratch_dir();
    let claim = ScratchClaim::create(&scratch, "video-", ClaimKind::File, "test")
        .await
        .unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut file = claim.file().unwrap();
        file.write_all(b"claimed bytes").await.unwrap();
        file.sync_all().await.unwrap();
    }
    let src = claim.path().to_path_buf();
    let shard = shard_dir_of(&storage, HASH);
    let (sweep, seen) = sweeping_hook(storage.root().to_path_buf(), shard.clone());
    let probe_src = src.clone();
    let hook: crate::StagingHook = Arc::new(move |step| {
        sweep(step);
        if step == crate::StagingStep::Exposed {
            let staged = staging_entries(&shard)
                .into_iter()
                .find(|p| p.to_str().unwrap().ends_with(crate::STAGING_SUFFIX))
                .unwrap();
            assert_eq!(
                std::fs::metadata(&staged).unwrap().ino(),
                std::fs::metadata(&probe_src).unwrap().ino(),
                "the staging name links the claimed inode"
            );
            let probe = std::fs::File::open(&probe_src).unwrap();
            assert!(
                probe.try_lock().is_err(),
                "the claim's owner still holds its lock"
            );
        }
    });

    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        storage.store_file_with(HASH, &src, hook),
    )
    .await
    .expect("publishing a locked source never waits on its lock")
    .unwrap();
    assert_eq!(seen.lock().len(), 4);
    let stored = resolve_file_path(storage.root(), HASH).unwrap();
    assert_eq!(std::fs::read(&stored).unwrap(), b"claimed bytes");
    assert_eq!(
        std::fs::metadata(&stored).unwrap().ino(),
        std::fs::metadata(&src).unwrap().ino()
    );
    assert_eq!(
        sweep_unclaimed(
            &scratch,
            "video-",
            ClaimKind::File,
            std::time::Duration::ZERO
        )
        .await,
        0,
        "the source's claim is still held"
    );
    assert!(src.exists());
    drop(claim);
    assert!(!src.exists());
    assert!(stored.exists(), "the published link outlives the claim");
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A sweep that takes the owner file while its writer is paused before locking it fails that
/// publication, on every tree and for both writers, before any staging file exists: no bytes are
/// published and nothing is left.
#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_before_the_lock_fails_every_publication_before_it_stages() {
    let tmp = std::env::temp_dir().join(format!(
        "catalyst-storage-lost-claim-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let layout = StorageLayout::legacy(&tmp)
        .with_report_evidence(Some(TreeBinding::any(tmp.join("report-evidence"))));
    let storage = Storage::from_layout(layout).await.unwrap();
    let scratch = storage.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part");
    std::fs::write(&src, b"never published").unwrap();
    for tree in storage.cid_trees() {
        for by_file in [false, true] {
            let what = format!("{:?} by_file={by_file}", tree.namespace());
            let shard = shard_dir_of(tree, HASH);
            let root = tree.root().to_path_buf();
            let swept = Arc::new(AtomicU64::new(0));
            let counted = swept.clone();
            let hook: crate::StagingHook = Arc::new(move |step| {
                if step == crate::StagingStep::OwnerCreated {
                    let n = crate::sweep_staging(&root, std::time::Duration::ZERO).swept;
                    counted.fetch_add(n as u64, Ordering::Relaxed);
                }
                assert!(
                    matches!(step, crate::StagingStep::OwnerCreated),
                    "{step:?}: a lost claim went on"
                );
            });
            let stored = if by_file {
                tree.store_file_with(HASH, &src, hook).await
            } else {
                tree.store_with(HASH, Bytes::from_static(b"never published"), hook)
                    .await
            };
            assert!(stored.is_err(), "{what}");
            assert_eq!(swept.load(Ordering::Relaxed), 1, "{what}");
            assert!(
                !resolve_file_path(tree.root(), HASH).unwrap().exists(),
                "{what}"
            );
            let leaked = wait_for_staging_cleanup(&shard).await;
            assert!(leaked.is_empty(), "{what}: {leaked:?}");
        }
    }
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A writer that died with its staging exposed, on every CID tree and for both writers, leaves
/// names the sweep recognizes and reclaims; `.own`/`.tmp` pairs, malformed names and links beside
/// them that the generator does not make stay, however old and unlocked.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_reclaims_only_generated_names_on_every_tree() {
    let tmp = std::env::temp_dir().join(format!(
        "catalyst-storage-generated-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let layout = StorageLayout::legacy(&tmp)
        .with_report_evidence(Some(TreeBinding::any(tmp.join("report-evidence"))));
    let storage = Storage::from_layout(layout).await.unwrap();
    let scratch = storage.scratch_dir();
    tokio::fs::create_dir_all(&scratch).await.unwrap();
    let src = scratch.join("part");
    std::fs::write(&src, b"published").unwrap();
    for tree in storage.cid_trees() {
        for by_file in [false, true] {
            let what = format!("{:?} by_file={by_file}", tree.namespace());
            let _ = tree.delete(HASH).await;
            let shard = shard_dir_of(tree, HASH);
            // The names this writer exposed, recreated below as a crashed writer leaves them.
            let exposed = Arc::new(parking_lot::Mutex::new(Vec::new()));
            let seen = exposed.clone();
            let probe = shard.clone();
            let hook: crate::StagingHook = Arc::new(move |step| {
                if step == crate::StagingStep::Exposed {
                    *seen.lock() = staging_entries(&probe);
                }
            });
            if by_file {
                tree.store_file_with(HASH, &src, hook).await.unwrap();
            } else {
                tree.store_with(HASH, Bytes::from_static(b"published"), hook)
                    .await
                    .unwrap();
            }
            assert!(wait_for_staging_cleanup(&shard).await.is_empty(), "{what}");
            let crashed = exposed.lock().clone();
            assert_eq!(crashed.len(), 2, "{what}: {crashed:?}");
            let mut unknown: Vec<PathBuf> = [
                format!("{HASH}.4242.0"),
                "crashed".to_string(),
                format!("{HASH}.{}.0", "A".repeat(32)),
                format!("{OTHER}.{}.0", "a".repeat(32)),
            ]
            .iter()
            .flat_map(|stem| {
                [crate::STAGING_OWNER_SUFFIX, crate::STAGING_SUFFIX]
                    .map(|suffix| shard.join(format!("{stem}{suffix}")))
            })
            .collect();
            let linked = shard.join(format!("linked{}", crate::STAGING_OWNER_SUFFIX));
            std::os::unix::fs::symlink(&src, &linked).unwrap();
            for path in crashed.iter().chain(&unknown) {
                std::fs::write(path, b"x").unwrap();
                age_to_two_hours(path);
            }
            unknown.push(linked);
            unknown.sort();

            let sweep = crate::sweep_staging(tree.root(), std::time::Duration::ZERO);
            assert_eq!(sweep.swept, 1, "{what}");
            assert_eq!(sweep.unowned, 0, "{what}");
            assert_eq!(sweep.unknown, unknown.len(), "{what}");
            assert_eq!(staging_entries(&shard), unknown, "{what}");
            assert_eq!(
                std::fs::read(resolve_file_path(tree.root(), HASH).unwrap()).unwrap(),
                b"published",
                "{what}"
            );
            for path in &unknown {
                std::fs::remove_file(path).unwrap();
            }
        }
    }
    assert_eq!(std::fs::read(&src).unwrap(), b"published");
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// Every existence probe opens the file: a removed file is a miss through each of them.
#[tokio::test]
async fn a_removed_file_is_a_miss_through_every_existence_probe() {
    let (tmp, storage) = fresh("probe-removed").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    assert!(storage.exist(HASH).await.unwrap());

    std::fs::remove_file(resolve_file_path(storage.root(), HASH).unwrap()).unwrap();
    assert!(!storage.exist(HASH).await.unwrap());
    assert_eq!(
        storage.exist_multiple(&[HASH]).await.unwrap().get(HASH),
        Some(&false)
    );
    assert!(!storage.touch(HASH).await.unwrap());
    assert!(storage.file_info(HASH).await.unwrap().is_none());
    assert!(storage.file_path(HASH).await.unwrap().is_none());
    assert!(storage.stored_metadata(HASH).await.unwrap().is_none());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A file the process cannot open is a fault, not a hit: the probe opens it rather than stat it,
/// which would succeed.
#[cfg(unix)]
#[tokio::test]
async fn an_existence_probe_opens_the_file() {
    if running_as_root() {
        eprintln!("skipping: permissions do not bind when running as root");
        return;
    }
    let (tmp, storage) = fresh("probe-opens").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let path = resolve_file_path(storage.root(), HASH).unwrap();
    set_mode(&path, 0o000);

    assert!(std::fs::metadata(&path).is_ok(), "a stat still answers");
    assert!(matches!(
        storage.exist(HASH).await,
        Err(StorageError::Io(_))
    ));
    assert!(storage.stored_metadata(HASH).await.is_err());

    set_mode(&path, 0o644);
    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn rekey_restarts_the_moved_files_age() {
    let (tmp, storage) = fresh("rekey-age").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    age_to_two_hours(&resolve_file_path(storage.root(), HASH).unwrap());

    assert!(storage.rekey(HASH, OTHER).await.unwrap());
    let moved = resolve_file_path(storage.root(), OTHER).unwrap();
    assert!(age_of(&moved) < std::time::Duration::from_secs(60));

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn a_file_set_aside_is_discarded_without_leftovers() {
    let (tmp, storage) = fresh("aside-discard").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let shard = shard_dir_of(&storage, HASH);

    let aside = storage.set_aside(HASH).await.unwrap().unwrap();
    assert!(
        !storage.exist(HASH).await.unwrap(),
        "moved away from the id"
    );
    assert_eq!(std::fs::read(aside.path()).unwrap(), b"x");
    assert_eq!(
        staging_entries(&shard).len(),
        2,
        "the moved file and its owner"
    );
    aside.discard().await.unwrap();

    assert!(!storage.exist(HASH).await.unwrap());
    assert!(staging_entries(&shard).is_empty());
    assert!(storage.set_aside(HASH).await.unwrap().is_none());
    assert!(staging_entries(&shard).is_empty(), "a miss leaves no claim");

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

#[tokio::test]
async fn a_file_set_aside_is_restored_unless_the_id_was_stored_again() {
    let (tmp, storage) = fresh("aside-restore").await;
    storage
        .store(HASH, Bytes::from_static(b"old"))
        .await
        .unwrap();
    let shard = shard_dir_of(&storage, HASH);

    let aside = storage.set_aside(HASH).await.unwrap().unwrap();
    assert_eq!(aside.restore().await.unwrap(), Restored::PutBack);
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), "old");
    assert!(staging_entries(&shard).is_empty());

    let aside = storage.set_aside(HASH).await.unwrap().unwrap();
    storage
        .store(HASH, Bytes::from_static(b"new"))
        .await
        .unwrap();
    assert_eq!(aside.restore().await.unwrap(), Restored::NewerKept);
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), "new");
    assert!(staging_entries(&shard).is_empty());

    let aside = storage.set_aside(HASH).await.unwrap().unwrap();
    drop(aside);
    assert_eq!(
        storage.retrieve(HASH).await.unwrap().unwrap(),
        "new",
        "dropped unsettled, it goes back"
    );
    assert!(staging_entries(&shard).is_empty());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A put-back the shard refuses leaves the moved file for the sweep, whether restored or dropped.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_put_back_leaves_the_moved_file_for_the_sweep() {
    if running_as_root() {
        return;
    }
    let (tmp, storage) = fresh("aside-put-back-fails").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let shard = shard_dir_of(&storage, HASH);

    for drop_it in [false, true] {
        let aside = storage.set_aside(HASH).await.unwrap().unwrap();
        let moved = aside.path().to_path_buf();
        set_mode(&shard, 0o555);
        if drop_it {
            drop(aside);
        } else {
            assert!(aside.restore().await.is_err());
        }
        set_mode(&shard, 0o755);

        assert_eq!(std::fs::read(&moved).unwrap(), b"x", "the moved file stays");
        assert_eq!(staging_entries(&shard).len(), 2, "with its owner");
        assert!(!storage.exist(HASH).await.unwrap());
        let sweep = crate::sweep_staging(storage.root(), std::time::Duration::ZERO);
        assert_eq!(sweep.swept, 1, "the sweep recognizes it");
        assert!(staging_entries(&shard).is_empty());
        storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// Only a provably absent path is replaced: a copy that cannot be opened stays.
#[cfg(unix)]
#[tokio::test]
async fn a_put_back_never_replaces_a_path_it_cannot_open() {
    if running_as_root() {
        return;
    }
    let (tmp, storage) = fresh("aside-put-back-unopenable").await;
    storage
        .store(HASH, Bytes::from_static(b"old"))
        .await
        .unwrap();
    let shard = shard_dir_of(&storage, HASH);
    let path = resolve_file_path(storage.root(), HASH).unwrap();

    for drop_it in [false, true] {
        let aside = storage.set_aside(HASH).await.unwrap().unwrap();
        let moved = aside.path().to_path_buf();
        std::fs::write(&path, b"new").unwrap();
        set_mode(&path, 0o000);
        if drop_it {
            drop(aside);
        } else {
            let error = aside.restore().await.unwrap_err();
            assert!(
                matches!(&error, StorageError::Io(e) if e.kind() == std::io::ErrorKind::PermissionDenied),
                "{error:?}"
            );
        }
        set_mode(&path, 0o644);

        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"new",
            "the newer copy stays"
        );
        assert_eq!(
            std::fs::read(&moved).unwrap(),
            b"old",
            "and so does the moved one"
        );
        assert_eq!(staging_entries(&shard).len(), 2);
        crate::sweep_staging(storage.root(), std::time::Duration::ZERO);
        assert!(staging_entries(&shard).is_empty());
        std::fs::write(&path, b"old").unwrap();
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A directory where the file was stored is no newer copy: the moved file stays for the sweep.
#[tokio::test]
async fn a_put_back_keeps_the_moved_file_when_a_directory_took_its_path() {
    let (tmp, storage) = fresh("aside-put-back-directory").await;
    storage
        .store(HASH, Bytes::from_static(b"old"))
        .await
        .unwrap();
    let shard = shard_dir_of(&storage, HASH);
    let path = resolve_file_path(storage.root(), HASH).unwrap();

    for drop_it in [false, true] {
        let aside = storage.set_aside(HASH).await.unwrap().unwrap();
        let moved = aside.path().to_path_buf();
        std::fs::create_dir(&path).unwrap();
        if drop_it {
            drop(aside);
        } else {
            assert!(aside.restore().await.is_err());
        }
        assert!(path.is_dir(), "the directory is left alone");
        assert_eq!(
            std::fs::read(&moved).unwrap(),
            b"old",
            "the moved file stays"
        );
        assert_eq!(staging_entries(&shard).len(), 2, "with its owner");
        std::fs::remove_dir(&path).unwrap();
        std::fs::rename(&moved, &path).unwrap();
        crate::sweep_staging(storage.root(), std::time::Duration::ZERO);
        assert!(staging_entries(&shard).is_empty());
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A process that dies holding a file aside leaves names the staging sweep recognizes.
#[tokio::test]
async fn an_abandoned_file_set_aside_is_swept() {
    let (tmp, storage) = fresh("aside-swept").await;
    storage.store(HASH, Bytes::from_static(b"x")).await.unwrap();
    let shard = shard_dir_of(&storage, HASH);

    let mut aside = storage.set_aside(HASH).await.unwrap().unwrap();
    aside.guard.take().unwrap().abandon();
    drop(aside);
    assert_eq!(staging_entries(&shard).len(), 2);

    let sweep = crate::sweep_staging(storage.root(), std::time::Duration::ZERO);
    assert_eq!(
        sweep,
        crate::StagingSweep {
            swept: 1,
            unowned: 0,
            unknown: 0
        }
    );
    assert!(staging_entries(&shard).is_empty());

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A stored blob that cannot be opened fails the store: nothing is renamed over it.
#[cfg(unix)]
#[tokio::test]
async fn an_unreadable_stored_blob_fails_the_store_and_is_not_replaced() {
    use std::os::unix::fs::MetadataExt as _;
    if running_as_root() {
        return;
    }
    let (tmp, storage) = fresh("holds-unreadable").await;
    let data = Bytes::from_static(b"held by readers");
    storage.store(HASH, data.clone()).await.unwrap();
    let path = storage.file_path(HASH).await.unwrap().unwrap();
    let inode = std::fs::metadata(&path).unwrap().ino();
    let spooled = tmp.join("spooled");
    std::fs::write(&spooled, &data).unwrap();

    set_mode(&path, 0o000);
    assert!(matches!(
        storage.store(HASH, data.clone()).await,
        Err(StorageError::Io(_))
    ));
    assert!(matches!(
        storage.store_file(HASH, &spooled).await,
        Err(StorageError::Io(_))
    ));
    assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    set_mode(&path, 0o644);
    assert_eq!(storage.retrieve(HASH).await.unwrap().unwrap(), data);

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// Yields `left` bytes of `inner`, then fails every read as a file another host removed does.
struct FailAfter<R> {
    inner: R,
    left: usize,
}

impl<R: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for FailAfter<R> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.left == 0 {
            return std::task::Poll::Ready(Err(std::io::Error::from_raw_os_error(libc::ESTALE)));
        }
        let mut room = vec![0u8; self.left.min(buf.remaining())];
        let mut part = tokio::io::ReadBuf::new(&mut room);
        let polled = std::pin::Pin::new(&mut self.inner).poll_read(cx, &mut part);
        if polled.is_ready() {
            self.left -= part.filled().len();
            buf.put_slice(part.filled());
        }
        polled
    }
}

impl<R: tokio::io::AsyncSeek + Unpin> tokio::io::AsyncSeek for FailAfter<R> {
    fn start_seek(
        mut self: std::pin::Pin<&mut Self>,
        position: std::io::SeekFrom,
    ) -> std::io::Result<()> {
        std::pin::Pin::new(&mut self.inner).start_seek(position)
    }

    fn poll_complete(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<u64>> {
        std::pin::Pin::new(&mut self.inner).poll_complete(cx)
    }
}

pub(crate) fn failing(blob: &[u8], left: usize) -> OpenedContent {
    OpenedContent::from_reader(
        FailAfter {
            inner: std::io::Cursor::new(blob.to_vec()),
            left,
        },
        blob.len() as u64,
    )
}

/// A read that fails mid-file fails the body: the size a route announces stays the whole file,
/// so the transfer breaks instead of ending short and complete.
#[cfg(unix)]
#[tokio::test]
async fn a_read_fault_mid_file_fails_the_body_never_a_short_one() {
    let blob = vec![7u8; 200 * 1024];

    let opened = failing(&blob, 70 * 1024);
    assert_eq!(opened.size, blob.len() as u64);
    assert!(
        axum::body::to_bytes(opened.into_body(Bytes::new()), usize::MAX)
            .await
            .is_err()
    );

    let opened = failing(&blob, 70 * 1024);
    assert_eq!(opened.size, blob.len() as u64);
    let body = opened
        .into_range_body(1024, blob.len() as u64 - 1)
        .await
        .unwrap();
    assert!(axum::body::to_bytes(body, usize::MAX).await.is_err());

    assert!(matches!(
        failing(&blob, 16).read_range(0, 63).await,
        Err(StorageError::Io(e)) if e.raw_os_error() == Some(libc::ESTALE)
    ));
}

/// A file shorter than the size its open reported is an error, not a short window.
#[tokio::test]
async fn a_window_past_an_early_end_of_file_is_an_error() {
    let mut opened = OpenedContent::from_reader(std::io::Cursor::new(b"0123".to_vec()), 10);
    assert!(matches!(
        opened.read_range(0, 9).await,
        Err(StorageError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof
    ));
    assert_eq!(&opened.read_range(0, 3).await.unwrap()[..], b"0123");
}

/// The inode at `hash`'s path.
#[cfg(unix)]
fn inode_of(storage: &Storage, hash: &str) -> u64 {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(resolve_file_path(storage.root(), hash).unwrap())
        .unwrap()
        .ino()
}

fn refused(_: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from_raw_os_error(libc::EACCES))
}

/// A blob already stored whose age cannot be restarted fails both stores, which may be retried,
/// and stays the same file: a replacement would cut its readers on other hosts.
#[cfg(unix)]
#[tokio::test]
async fn a_kept_blob_whose_age_cannot_be_restarted_fails_the_store_and_stays() {
    let (tmp, mut storage) = fresh("refresh-refused").await;
    let data = Bytes::from_static(b"read on another host");
    storage.store(HASH, data.clone()).await.unwrap();
    let inode = inode_of(&storage, HASH);
    let spooled = tmp.join("spooled");
    std::fs::write(&spooled, &data).unwrap();

    storage.set_times = refused;
    for stored in [
        storage.store(HASH, data.clone()).await,
        storage.store_file(HASH, &spooled).await,
    ] {
        let Err(StorageError::NotRefreshed(error)) = stored else {
            panic!("{stored:?}");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }
    assert_eq!(inode_of(&storage, HASH), inode, "never renamed over");
    storage.set_times = set_times_to_now;
    storage.refuse_refresh(true);
    let refused = storage.store(HASH, data.clone()).await;
    assert!(
        matches!(refused, Err(StorageError::NotRefreshed(_))),
        "{refused:?}"
    );
    storage.refuse_refresh(false);
    assert!(
        wait_for_staging_cleanup(&shard_dir_of(&storage, HASH))
            .await
            .is_empty()
    );
    storage.set_times = set_times_to_now;
    storage.store(HASH, data.clone()).await.unwrap();
    assert_eq!(inode_of(&storage, HASH), inode);

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A copy another writer publishes while a store stages its own is kept when intact, through
/// both stores, with links and without (`EMLINK`, as the shared mount answers); a corrupt one
/// (another length) is replaced, and its readers are cut.
#[cfg(unix)]
#[tokio::test]
async fn a_copy_published_meanwhile_is_kept_unless_corrupt() {
    use std::os::unix::fs::MetadataExt as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    let (tmp, mut storage) = fresh("publish-race").await;
    let data = Bytes::from_static(b"the same bytes");
    let path = resolve_file_path(storage.root(), HASH).unwrap();
    let spooled = tmp.join("spooled");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(&spooled, &data).unwrap();
    for links in [true, false] {
        if !links {
            storage.hard_link = |_, _| Err(std::io::Error::from_raw_os_error(libc::EMLINK));
        }
        for (other, kept) in [(&b"the same bytes"[..], true), (&b"short"[..], false)] {
            for from_file in [false, true] {
                let _ = std::fs::remove_file(&path);
                let theirs = std::sync::Arc::new(AtomicU64::new(0));
                let (target, body, seen) = (path.clone(), other.to_vec(), theirs.clone());
                let hook: crate::StagingHook = std::sync::Arc::new(move |step| {
                    if step == StagingStep::Synced {
                        std::fs::write(&target, &body).unwrap();
                        let inode = std::fs::metadata(&target).unwrap().ino();
                        seen.store(inode, Ordering::SeqCst);
                    }
                });
                if from_file {
                    storage.store_file_with(HASH, &spooled, hook).await.unwrap();
                } else {
                    storage.store_with(HASH, data.clone(), hook).await.unwrap();
                }
                let case = format!("links {links}, kept {kept}, from a file {from_file}");
                let theirs = theirs.load(Ordering::SeqCst);
                if kept {
                    assert_eq!(inode_of(&storage, HASH), theirs, "{case}");
                } else {
                    assert_ne!(inode_of(&storage, HASH), theirs, "{case}");
                    assert_eq!(std::fs::read(&path).unwrap(), data, "{case}");
                }
                assert!(
                    wait_for_staging_cleanup(&shard_dir_of(&storage, HASH))
                        .await
                        .is_empty(),
                    "{case}"
                );
            }
        }
    }

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}

/// A publication links its staging file and never replaces what took the path first; it
/// renames only over a corrupt file, and leaves the rename to its caller where links do not work.
#[test]
fn a_publication_replaces_only_when_told_or_without_links() {
    let tmp = std::env::temp_dir().join(format!("publish-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp).unwrap();
    let (staging, path) = (tmp.join("staging"), tmp.join("blob"));
    let link: fn(&Path, &Path) -> std::io::Result<()> = |a, b| std::fs::hard_link(a, b);
    let no_link: fn(&Path, &Path) -> std::io::Result<()> =
        |_, _| Err(std::io::Error::from_raw_os_error(libc::EPERM));

    std::fs::write(&staging, b"new").unwrap();
    assert!(matches!(
        publish(link, &staging, &path, false),
        Ok(Published::Linked)
    ));
    assert!(staging.exists(), "left for the guard");
    std::fs::remove_file(&staging).unwrap();

    std::fs::write(&staging, b"other").unwrap();
    assert!(matches!(
        publish(link, &staging, &path, false),
        Ok(Published::Taken)
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert!(matches!(
        publish(link, &staging, &path, true),
        Ok(Published::Renamed)
    ));
    assert_eq!(std::fs::read(&path).unwrap(), b"other");

    std::fs::write(&staging, b"no links").unwrap();
    assert!(matches!(
        publish(no_link, &staging, &path, false),
        Ok(Published::Unlinkable)
    ));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"other",
        "left to the caller"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A re-key onto a key already stored with the same length keeps that file and removes the old
/// key; one of another length is replaced; and a kept file whose age cannot be restarted fails
/// the re-key with both files in place.
#[cfg(unix)]
#[tokio::test]
async fn a_rekey_keeps_an_intact_file_under_the_new_key() {
    let (tmp, mut storage) = fresh("rekey-keep").await;
    storage
        .store(HASH, Bytes::from_static(b"moved"))
        .await
        .unwrap();
    storage
        .store(OTHER, Bytes::from_static(b"there"))
        .await
        .unwrap();
    let there = inode_of(&storage, OTHER);
    let dst = resolve_file_path(storage.root(), OTHER).unwrap();
    age_to_two_hours(&dst);

    storage.set_times = refused;
    assert!(storage.rekey(HASH, OTHER).await.is_err());
    assert!(storage.exist(HASH).await.unwrap());
    assert_eq!(inode_of(&storage, OTHER), there);
    storage.set_times = set_times_to_now;

    assert!(storage.rekey(HASH, OTHER).await.unwrap());
    assert!(!storage.exist(HASH).await.unwrap());
    assert_eq!(inode_of(&storage, OTHER), there, "kept");
    assert!(age_of(&dst) < std::time::Duration::from_secs(60));

    storage
        .store(HASH, Bytes::from_static(b"longer bytes"))
        .await
        .unwrap();
    let moved = inode_of(&storage, HASH);
    assert!(storage.rekey(HASH, OTHER).await.unwrap());
    assert_eq!(
        inode_of(&storage, OTHER),
        moved,
        "a corrupt file is replaced"
    );
    assert_eq!(
        storage.retrieve(OTHER).await.unwrap().unwrap(),
        "longer bytes"
    );
    assert!(!storage.exist(HASH).await.unwrap());
    assert!(
        !storage.rekey(HASH, OTHER).await.unwrap(),
        "nothing to move"
    );

    let _ = tokio::fs::remove_dir_all(&tmp).await;
}
