use super::*;
use crate::filecache::tests::tempdir;

pub(super) fn store_on(dir: &Path, ledger: &Arc<dyn Ledger>) -> PublishedStore {
    std::fs::create_dir_all(dir).unwrap();
    PublishedStore::open(dir.to_path_buf(), ASSET_BUNDLES, ledger.clone()).unwrap()
}

fn store_at(dir: &Path) -> PublishedStore {
    store_on(dir, &MemoryLedger::shared())
}

fn check_good(b: &[u8]) -> Result<()> {
    anyhow::ensure!(b.starts_with(b"good"), "bad bytes");
    Ok(())
}

pub(super) fn bytes(b: &[u8]) -> bytes::Bytes {
    bytes::Bytes::copy_from_slice(b)
}

/// The names in `dir`, sorted.
pub(super) fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub(super) async fn recorded(ledger: &Arc<dyn Ledger>, key: &str) -> Option<Record> {
    ledger
        .read(ASSET_BUNDLES, key)
        .await
        .unwrap()
        .map(|row| row.record)
}

pub(super) async fn generation(ledger: &Arc<dyn Ledger>, key: &str) -> Option<i64> {
    ledger
        .read(ASSET_BUNDLES, key)
        .await
        .unwrap()
        .map(|row| row.generation)
}

fn is_conflict(outcome: Result<Outcome>) -> bool {
    matches!(outcome, Ok(Outcome::Conflict(_)))
}

#[test]
fn keys_refuse_dot_segments_and_escapes() {
    for good in ["v49/assets/bafk_mac", "realms/a%3Ab/0/1,2.3.zip"] {
        assert!(valid_key(good), "{good}");
    }
    for bad in [
        "",
        "../x",
        "a/../b",
        ".a",
        ".staging/x",
        ".quarantined/v49/bafk_mac",
        "a//b",
        "a\\b",
    ] {
        assert!(!valid_key(bad), "{bad:?}");
    }
}

#[test]
fn a_relative_or_missing_root_is_refused_and_never_created() {
    let dir = tempdir("publication-root");
    let ledger = MemoryLedger::shared();
    let open = |root: PathBuf| PublishedStore::open(root, ASSET_BUNDLES, ledger.clone());
    assert!(open(PathBuf::from("relative/dir")).is_err());
    assert!(open(dir.0.join("missing")).is_err());
    assert!(!dir.0.join("missing").exists());
    std::fs::write(dir.0.join("file"), b"x").unwrap();
    assert!(open(dir.0.join("file")).is_err());
}

/// Lexically disjoint paths that alias through a link or `..` overlap.
#[cfg(unix)]
#[test]
fn overlap_sees_through_links_and_parent_segments() {
    let dir = tempdir("publication-overlap");
    let cache = dir.0.join("cache");
    std::fs::create_dir_all(cache.join("store")).unwrap();
    std::os::unix::fs::symlink(cache.join("store"), dir.0.join("alias")).unwrap();
    assert!(overlapping(&dir.0.join("alias/pub"), &cache));
    assert!(overlapping(&cache, &dir.0.join("alias")));
    assert!(overlapping(&dir.0.join("other/../cache/pub"), &cache));
    assert!(overlapping(&cache.join("store/x/../.."), &cache));
    assert!(!overlapping(&dir.0.join("pub"), &cache));
    assert!(!overlapping(&dir.0.join("cachex"), &cache));
    assert!(overlapping(Path::new("relative"), &cache));
}

#[tokio::test]
async fn identical_bytes_converge_and_other_bytes_are_refused() {
    let dir = tempdir("publication-once");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    assert_eq!(
        store.publish("v1/a/b", bytes(b"first")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(
        recorded(&ledger, "v1/a/b").await,
        Some(Record::of(b"first"))
    );
    assert_eq!(
        store.publish("v1/a/b", bytes(b"first")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(
        store.publish("v1/a/b", bytes(b"second")).await.unwrap(),
        Outcome::Conflict(Record::of(b"first"))
    );
    assert_eq!(store.read("v1/a/b").await.unwrap().unwrap(), b"first");
    assert_eq!(names(&dir.0.join("pub/v1/a")), vec!["b"]);
    assert!(store.retire("v1/a/b").await.unwrap());
    assert_eq!(recorded(&ledger, "v1/a/b").await, None);
    assert!(!store.retire("v1/a/b").await.unwrap());
    assert!(store.read("v1/a/b").await.unwrap().is_none());
    // A retired key takes any new body.
    assert_eq!(
        store.publish("v1/a/b", bytes(b"second")).await.unwrap(),
        Outcome::Placed
    );
}

/// Writers racing on one key with different bodies, through two stores
/// sharing the mount and the ledger as two replicas do: exactly one lands,
/// every other is refused, and no read ever sees a partial or replaced
/// file. Writers with the same body converge on one write.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_conflicting_writers_never_overwrite_the_first() {
    let dir = tempdir("publication-race");
    let ledger = MemoryLedger::shared();
    let a = store_on(&dir.0.join("pub"), &ledger);
    let b = store_on(&dir.0.join("pub"), &ledger);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (path, stop) = (a.path("v1/assets/x_mac").unwrap(), stop.clone());
        std::thread::spawn(move || {
            let mut first: Option<u8> = None;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&path) {
                    assert_eq!(bytes.len(), 1 << 20);
                    assert!(bytes.iter().all(|b| *b == bytes[0]));
                    assert_eq!(*first.get_or_insert(bytes[0]), bytes[0], "overwritten");
                }
            }
        })
    };
    let writers: Vec<_> = (0u8..8)
        .map(|i| {
            let store = if i % 2 == 0 { a.clone() } else { b.clone() };
            tokio::spawn(async move {
                store
                    .publish("v1/assets/x_mac", bytes::Bytes::from(vec![i; 1 << 20]))
                    .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for w in writers {
        results.push(w.await.unwrap());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.join().unwrap();
    let written = results
        .iter()
        .filter(|r| matches!(r, Ok(Outcome::Placed)))
        .count();
    assert_eq!(written, 1, "{results:?}");
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Ok(Outcome::Placed | Outcome::Conflict(_)))),
        "{results:?}"
    );
    assert_eq!(names(&dir.0.join("pub/v1/assets")), vec!["x_mac"]);

    let same = bytes::Bytes::from(vec![9u8; 1 << 16]);
    let writers: Vec<_> = (0..8)
        .map(|i| {
            let store = if i % 2 == 0 { a.clone() } else { b.clone() };
            let same = same.clone();
            tokio::spawn(async move { store.publish("v1/assets/y_mac", same).await.unwrap() })
        })
        .collect();
    let mut results = Vec::new();
    for w in writers {
        results.push(w.await.unwrap());
    }
    assert_eq!(results.iter().filter(|r| **r == Outcome::Placed).count(), 1);
}

/// An interrupted writer's staged file is no key and hides nothing: the key
/// stays unpublished until a whole publication lands, and neither
/// `.staging/` nor `.quarantined/` is ever read.
#[tokio::test]
async fn an_interrupted_publication_exposes_nothing() {
    let dir = tempdir("publication-interrupted");
    let store = store_at(&dir.0.join("pub"));
    for side in [".staging", ".quarantined/v1/assets"] {
        std::fs::create_dir_all(dir.0.join("pub").join(side)).unwrap();
    }
    std::fs::write(dir.0.join("pub/.staging/dead"), b"partial").unwrap();
    std::fs::write(dir.0.join("pub/.quarantined/v1/assets/x_mac"), b"bad").unwrap();
    assert!(!store.contains("v1/assets/x_mac"));
    assert!(store.read("v1/assets/x_mac").await.unwrap().is_none());
    assert!(store.read(".staging/dead").await.unwrap().is_none());
    assert!(
        store
            .read(".quarantined/v1/assets/x_mac")
            .await
            .unwrap()
            .is_none()
    );
    store
        .publish("v1/assets/x_mac", bytes(b"whole"))
        .await
        .unwrap();
    assert_eq!(
        store.read("v1/assets/x_mac").await.unwrap().unwrap(),
        b"whole"
    );
}

/// A link placed inside the root, as a directory segment or as the key
/// itself, is never followed by a read, a write or a retirement.
#[cfg(unix)]
#[tokio::test]
async fn links_inside_the_root_never_lead_outside_it() {
    let dir = tempdir("publication-links");
    let store = store_at(&dir.0.join("pub"));
    let outside = dir.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret"), b"secret").unwrap();
    std::os::unix::fs::symlink(&outside, dir.0.join("pub/v1")).unwrap();
    assert!(
        store
            .read("v1/secret")
            .await
            .unwrap_err()
            .is::<Unreadable>()
    );
    assert!(!store.contains("v1/secret"));
    assert!(store.publish("v1/new", bytes(b"x")).await.is_err());
    assert!(store.retire("v1/secret").await.is_err());
    assert!(!outside.join("new").exists());
    assert!(outside.join("secret").exists());

    std::fs::create_dir_all(dir.0.join("pub/v2")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret"), dir.0.join("pub/v2/key")).unwrap();
    assert!(store.read("v2/key").await.unwrap_err().is::<Unreadable>());
    assert!(store.publish("v2/key", bytes(b"secret")).await.is_err());
    assert!(store.retire("v2/key").await.is_err());
    assert!(outside.join("secret").exists());
    assert_eq!(names(&dir.0.join("pub/v2")), vec!["key"]);
}

/// A read whose check refuses the bytes never changes the store; a plain
/// publication refuses to replace a file that matches its record, and a
/// repair replaces it once the caller's check refuses it.
#[tokio::test]
async fn reads_never_change_the_store_and_a_repair_replaces_corrupt_bytes() {
    let dir = tempdir("publication-corrupt");
    let store = store_at(&dir.0.join("pub"));
    store.publish("v1/k", bytes(b"garbage")).await.unwrap();
    assert!(
        store
            .read_verified("v1/k", check_good)
            .await
            .unwrap()
            .is_none()
    );
    assert!(store.contains("v1/k"));
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"garbage");

    assert!(is_conflict(store.publish("v1/k", bytes(b"good")).await));
    assert_eq!(
        store
            .repair("v1/k", bytes(b"good"), check_good)
            .await
            .unwrap(),
        Outcome::Placed
    );
    assert_eq!(
        store
            .read_verified("v1/k", check_good)
            .await
            .unwrap()
            .unwrap(),
        b"good"
    );
    assert_eq!(names(&dir.0.join("pub/v1")), vec!["k"]);
}

/// Healthy bytes are never replaced by a repair: identical ones are kept,
/// other ones refused; bytes failing their own check touch nothing, not
/// even an absent key.
#[tokio::test]
async fn a_repair_keeps_healthy_bytes_and_refuses_bad_ones() {
    let dir = tempdir("publication-repair-healthy");
    let store = store_at(&dir.0.join("pub"));
    assert!(
        store
            .repair("v1/absent/k", bytes(b"bad"), check_good)
            .await
            .is_err()
    );
    assert!(!store.contains("v1/absent/k"));
    assert!(
        !dir.0.join("pub/v1").exists(),
        "nothing created for refused bytes"
    );

    let repair = |body: &'static [u8]| store.repair("v1/k", bytes(body), check_good);
    assert_eq!(repair(b"good one").await.unwrap(), Outcome::Placed);
    assert_eq!(repair(b"good one").await.unwrap(), Outcome::Kept);
    assert!(is_conflict(repair(b"good two").await));
    assert!(repair(b"bad").await.is_err());
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"good one");
    assert_eq!(names(&dir.0.join("pub/v1")), vec!["k"]);
}

/// Many replicas repair one corrupt key at once with different healthy
/// bodies: exactly one lands, every other is refused, and no reader ever
/// sees a healthy body replaced by another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn racing_independent_repairs_land_exactly_one_body() {
    let dir = tempdir("publication-repair-race");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let first = store_on(&root, &ledger);
    first.publish("v1/k", bytes(b"garbage")).await.unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (path, stop) = (first.path("v1/k").unwrap(), stop.clone());
        std::thread::spawn(move || {
            let mut landed: Option<Vec<u8>> = None;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&path)
                    && bytes != b"garbage"
                {
                    assert_eq!(
                        landed.get_or_insert_with(|| bytes.clone()),
                        &bytes,
                        "replaced"
                    );
                }
            }
        })
    };
    let bodies: Vec<bytes::Bytes> = (0u8..8)
        .map(|i| {
            let mut body = b"good".to_vec();
            body.extend(std::iter::repeat_n(i, 1 << 18));
            body.into()
        })
        .collect();
    let repairs: Vec<_> = bodies
        .iter()
        .map(|body| {
            let store = store_on(&root, &ledger);
            let body = body.clone();
            tokio::spawn(async move { store.repair("v1/k", body, check_good).await })
        })
        .collect();
    let mut results = Vec::new();
    for r in repairs {
        results.push(r.await.unwrap());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.join().unwrap();
    let winners: Vec<usize> = (0..results.len())
        .filter(|i| matches!(results[*i], Ok(Outcome::Placed)))
        .collect();
    assert_eq!(winners.len(), 1, "{results:?}");
    for (i, result) in results.iter().enumerate() {
        if i != winners[0] {
            assert!(matches!(result, Ok(Outcome::Conflict(_))), "{result:?}");
        }
    }
    assert_eq!(
        first.read("v1/k").await.unwrap().unwrap(),
        bodies[winners[0]]
    );
    assert_eq!(names(&root.join("v1")), vec!["k"]);
}

/// A row recorded for a file that never landed or was lost (a crash after
/// the commit, a restore that predates the file) binds nothing: any
/// verified body fills the key and is recorded.
/// A caller dropped while its publication waits for another writer's hold
/// does not end the publication: once the hold is released, its bytes are
/// placed and recorded, and no staged file stays behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_caller_does_not_abandon_its_publication() {
    let dir = tempdir("publication-dropped-caller");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0, &ledger);
    let held = ledger.hold(ASSET_BUNDLES, "v1/k").await.unwrap();
    let caller = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/k", bytes(b"body")).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    held.release().await.unwrap();
    for _ in 0..200 {
        if store.read("v1/k").await.unwrap().as_deref() == Some(b"body".as_slice())
            && recorded(&ledger, "v1/k").await.is_some()
            && names(&dir.0.join(STAGING_DIR)).is_empty()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(
        store.read("v1/k").await.unwrap().as_deref(),
        Some(b"body".as_slice())
    );
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"body")));
    assert_eq!(names(&dir.0.join("v1")), vec!["k".to_string()]);
    assert!(names(&dir.0.join(STAGING_DIR)).is_empty());
}

#[tokio::test]
async fn a_record_without_its_file_is_refilled() {
    let dir = tempdir("publication-refill");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    ledger
        .hold(ASSET_BUNDLES, "v1/k")
        .await
        .unwrap()
        .record(Record::of(b"lost"))
        .await
        .unwrap();
    assert_eq!(
        store.publish("v1/k", bytes(b"other")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"other");
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"other")));
}

/// A file that no longer matches its own record was damaged outside the
/// store: the next publication of the key replaces it.
#[tokio::test]
async fn a_file_that_differs_from_its_record_is_replaced() {
    let dir = tempdir("publication-damaged");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"original")).await.unwrap();
    std::fs::write(store.path("v1/k").unwrap(), b"truncat").unwrap();
    assert_eq!(
        store.publish("v1/k", bytes(b"original")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"original");
}

/// A healthy file the ledger has no row for (published before the ledger,
/// or its row lost) is adopted, not replaced: other bytes are refused and
/// the file's own bytes are kept.
#[tokio::test]
async fn an_unrecorded_healthy_file_is_adopted() {
    let dir = tempdir("publication-adopt");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    std::fs::create_dir_all(dir.0.join("pub/v1")).unwrap();
    std::fs::write(dir.0.join("pub/v1/k"), b"earlier").unwrap();
    assert_eq!(
        store.publish("v1/k", bytes(b"later")).await.unwrap(),
        Outcome::Conflict(Record::of(b"earlier"))
    );
    assert_eq!(
        recorded(&ledger, "v1/k").await,
        Some(Record::of(b"earlier"))
    );
    assert_eq!(
        store.publish("v1/k", bytes(b"earlier")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"earlier");
}

/// A publication that fails before deciding leaves the record and the
/// file as they were and removes its sibling.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_publication_changes_neither_record_nor_file() {
    let dir = tempdir("publication-failed");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"kept")).await.unwrap();
    let path = store.path("v1/k").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("/dev/null", &path).unwrap();
    assert!(store.publish("v1/k", bytes(b"other")).await.is_err());
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"kept")));
    assert_eq!(names(&dir.0.join("pub/v1")), vec!["k"]);
}

/// The production ledger on PostgreSQL: holds exclude each other across
/// stores, records persist, a dropped hold leaves nothing and a retirement
/// removes the row. Skipped without `CATALYST_TEST_DATABASE_URL`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_postgres_ledger_serializes_and_records_publications() {
    let Some(pool) = crate::db::scratch::isolated_pool(12).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
    let a = store_on(&dir.0.join("pub"), &ledger);
    let other: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
    let b = store_on(&dir.0.join("pub"), &other);
    let row = |key: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<Vec<u8>>, Option<i64>)>(
                "SELECT sha256, size FROM ops.file_publications \
                 WHERE namespace = 'asset-bundles' AND key = $1",
            )
            .bind(key)
            .fetch_optional(&pool)
            .await
            .unwrap()
        }
    };

    // Racing writers of different bodies through two replicas: one lands.
    let writers: Vec<_> = (0u8..8)
        .map(|i| {
            let store = if i % 2 == 0 { a.clone() } else { b.clone() };
            tokio::spawn(async move {
                store
                    .publish("v1/race", bytes::Bytes::from(vec![i; 1 << 16]))
                    .await
            })
        })
        .collect();
    let mut results = Vec::new();
    for w in writers {
        results.push(w.await.unwrap());
    }
    let winners: Vec<u8> = (0u8..8)
        .filter(|i| matches!(results[usize::from(*i)], Ok(Outcome::Placed)))
        .collect();
    assert_eq!(winners.len(), 1, "{results:?}");
    assert!(
        results
            .iter()
            .all(|r| matches!(r, Ok(Outcome::Placed | Outcome::Conflict(_)))),
        "{results:?}"
    );
    let landed = vec![winners[0]; 1 << 16];
    assert_eq!(a.read("v1/race").await.unwrap().unwrap(), landed);
    let record = Record::of(&landed);
    assert_eq!(
        row("v1/race").await,
        Some((Some(record.sha256.to_vec()), Some(1 << 16)))
    );

    // A dropped hold commits nothing, not even the reserved row.
    drop(ledger.hold(ASSET_BUNDLES, "v1/never").await.unwrap());
    assert_eq!(row("v1/never").await, None);

    // A hold excludes a second holder until it ends.
    let held = ledger.hold(ASSET_BUNDLES, "v1/race").await.unwrap();
    let waiting = {
        let ledger = ledger.clone();
        tokio::spawn(async move {
            ledger
                .hold(ASSET_BUNDLES, "v1/race")
                .await
                .unwrap()
                .row()
                .map(|row| row.record)
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "a second hold waited for the first");
    held.record(Record::of(b"moved")).await.unwrap();
    assert_eq!(waiting.await.unwrap(), Some(Record::of(b"moved")));

    // The file no longer matches its record, so the record's bytes refill
    // it, and a retirement removes the file and deletes the row.
    assert_eq!(
        a.publish("v1/race", bytes(b"moved")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(a.read("v1/race").await.unwrap().unwrap(), b"moved");
    assert!(b.retire("v1/race").await.unwrap());
    assert_eq!(row("v1/race").await, None);
    assert!(a.read("v1/race").await.unwrap().is_none());
}

/// A ledger standing for another replica: before each of its first `times`
/// holds it acts on the key, either committing a new write of its row
/// through `inner` (a new generation, same record) or, with `touch`,
/// replacing the file at that path with the same bytes (a new inode).
#[derive(Debug)]
pub(super) struct Meddling {
    inner: Arc<dyn Ledger>,
    touch: Option<PathBuf>,
    times: std::sync::atomic::AtomicUsize,
    holds: std::sync::atomic::AtomicUsize,
}

impl Meddling {
    pub(super) fn new(inner: &Arc<dyn Ledger>, times: usize, touch: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            inner: inner.clone(),
            touch,
            times: times.into(),
            holds: 0.into(),
        })
    }

    fn holds(&self) -> usize {
        self.holds.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Ledger for Meddling {
    async fn first_from(&self, namespace: &str, from: &str) -> Result<Option<String>> {
        self.inner.first_from(namespace, from).await
    }

    async fn read(&self, namespace: &str, key: &str) -> Result<Option<Row>> {
        self.inner.read(namespace, key).await
    }

    async fn keys_after(
        &self,
        namespace: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.inner.keys_after(namespace, after, limit).await
    }

    async fn hold(&self, namespace: &str, key: &str) -> Result<Box<dyn Hold>> {
        use std::sync::atomic::Ordering::SeqCst;
        self.holds.fetch_add(1, SeqCst);
        let meddle = self
            .times
            .try_update(SeqCst, SeqCst, |n| n.checked_sub(1))
            .is_ok();
        if meddle {
            match &self.touch {
                Some(path) => {
                    let bytes = std::fs::read(path)?;
                    let beside = path.with_extension("touched");
                    std::fs::write(&beside, bytes)?;
                    std::fs::rename(&beside, path)?;
                }
                None => {
                    let held = self.inner.hold(namespace, key).await?;
                    let record = held
                        .row()
                        .map(|row| row.record)
                        .unwrap_or(Record::of(b"meddler"));
                    held.record(record).await?;
                }
            }
        }
        self.inner.hold(namespace, key).await
    }
}

/// The generation contract any [`Ledger`] keeps, run against the memory
/// ledger and against PostgreSQL: retiring an immutable key deletes its row,
/// and a new publication of it draws a new generation; a generation never
/// returns; a row or a file that changed between
/// the read and the hold restarts the publication; a key that changes under
/// every attempt is [`Busy`] after [`ATTEMPTS`], with nothing placed.
async fn generation_contract(root: &Path, ledger: &Arc<dyn Ledger>) {
    let store = store_on(root, ledger);
    assert_eq!(
        store.publish("v1/gen", bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );
    let first = generation(ledger, "v1/gen").await.unwrap();
    assert!(store.retire("v1/gen").await.unwrap());
    assert_eq!(generation(ledger, "v1/gen").await, None);
    assert_eq!(
        store.publish("v1/gen", bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );
    let second = generation(ledger, "v1/gen").await.unwrap();
    assert!(second > first, "{second} after {first}");
    assert_eq!(
        store.recorded("v1/gen").await.unwrap(),
        Some(Record::of(b"body"))
    );

    // Another replica writes the row between the read and the hold: the
    // publication starts again and then places its bytes.
    let meddling = Meddling::new(ledger, 1, None);
    let meddled = store_on(root, &(meddling.clone() as Arc<dyn Ledger>));
    assert_eq!(
        meddled.publish("v1/restart", bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(meddling.holds(), 2);
    assert_eq!(
        recorded(ledger, "v1/restart").await,
        Some(Record::of(b"body"))
    );

    // Another replica replaces the file between the hash and the hold.
    let meddling = Meddling::new(ledger, 1, store.path("v1/gen"));
    let meddled = store_on(root, &(meddling.clone() as Arc<dyn Ledger>));
    assert_eq!(
        meddled.publish("v1/gen", bytes(b"body")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(meddling.holds(), 2);
    assert_eq!(generation(ledger, "v1/gen").await, Some(second));

    // The row changes before every hold: busy, nothing placed or staged.
    let meddling = Meddling::new(ledger, usize::MAX, None);
    let meddled = store_on(root, &(meddling.clone() as Arc<dyn Ledger>));
    let err = meddled
        .publish("v1/busy", bytes(b"body"))
        .await
        .unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    assert_eq!(meddling.holds(), ATTEMPTS);
    assert!(!store.contains("v1/busy"));
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[tokio::test]
async fn the_memory_ledger_keeps_the_generation_contract() {
    let dir = tempdir("publication-generation-memory");
    generation_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_postgres_ledger_keeps_the_generation_contract() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-generation-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    generation_contract(&dir.0.join("pub"), &ledger).await;
}

/// A pod-local store a shared root replaced counts as left behind only while it
/// holds something.
#[test]
fn a_store_is_left_behind_only_while_it_holds_files() {
    let dir = tempdir("publication-left-behind");
    let store = dir.0.join("store");
    assert!(!crate::publication::left_behind(&store), "absent");
    std::fs::create_dir_all(&store).unwrap();
    assert!(!crate::publication::left_behind(&store), "empty");
    std::fs::write(store.join("bundle"), b"x").unwrap();
    assert!(crate::publication::left_behind(&store));
}

/// The fresh table's digest check refuses a digest without a size and a size
/// without a digest; both or neither pass.
#[tokio::test]
async fn the_ledger_refuses_a_digest_or_a_size_alone() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        crate::publication::no_test_database();
        return;
    };
    for statement in [
        "INSERT INTO ops.file_publications (namespace, key, sha256) \
         VALUES ('asset-bundles', 'v1/mix', decode(repeat('ef', 32), 'hex'))",
        "INSERT INTO ops.file_publications (namespace, key, size) \
         VALUES ('asset-bundles', 'v1/mix', 1)",
    ] {
        let refused = sqlx::query(statement).execute(&pool).await.unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("file_publications_digest_check"),
            "{statement}: {refused}"
        );
    }
    sqlx::raw_sql(
        "INSERT INTO ops.file_publications (namespace, key) VALUES ('asset-bundles', 'v1/none'); \
         INSERT INTO ops.file_publications (namespace, key, sha256, size) \
         VALUES ('asset-bundles', 'v1/both', decode(repeat('ef', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let validated: bool = sqlx::query_scalar(
        "SELECT convalidated FROM pg_constraint WHERE conname = 'file_publications_digest_check'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(validated);
}

/// A rename that reports failure after it took effect leaves the offered
/// bytes at the key: the placement is committed. A rename that failed
/// without effect rolls back and leaves nothing.
#[tokio::test]
async fn a_rename_reported_failed_with_its_bytes_placed_is_committed() {
    let dir = tempdir("publication-rename-reported");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store
        .faults()
        .rename
        .store(RENAME_REPORTS_FAILURE, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"body")));
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"body");

    store
        .faults()
        .rename
        .store(RENAME_FAILS, std::sync::atomic::Ordering::SeqCst);
    assert!(store.publish("v1/other", bytes(b"body")).await.is_err());
    assert_eq!(recorded(&ledger, "v1/other").await, None);
    assert!(!store.contains("v1/other"));
    assert!(names(&dir.0.join("pub").join(STAGING_DIR)).is_empty());
}

/// A directory sync that fails after the rename is an error that rolls the
/// row back; the next publication of the same bytes finds them in place,
/// keeps them and records them.
#[tokio::test]
async fn a_failed_directory_sync_rolls_back_and_the_next_publication_records() {
    let dir = tempdir("publication-dir-sync");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    let faults = store.faults();
    faults
        .dir_sync_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(store.publish("v1/k", bytes(b"body")).await.is_err());
    assert_eq!(recorded(&ledger, "v1/k").await, None);
    faults
        .dir_sync_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"body")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"body")));
}

pub(super) fn age(path: &Path, by: Duration) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - by)
        .unwrap();
}

/// The sweep removes only regular files directly under `.staging/` older
/// than [`STAGING_MAX_AGE`]: a younger staged file, a directory there and
/// everything under `.quarantined/` stay. Opening a store sweeps too.
#[tokio::test]
async fn the_staging_sweep_spares_young_files_and_quarantine() {
    let dir = tempdir("publication-sweep");
    let root = dir.0.join("pub");
    let store = store_at(&root);
    let staging = root.join(STAGING_DIR);
    let quarantined = root.join(".quarantined/v1");
    std::fs::create_dir_all(staging.join("dir")).unwrap();
    std::fs::create_dir_all(&quarantined).unwrap();
    for (path, old) in [
        (staging.join("old"), true),
        (staging.join("young"), false),
        (quarantined.join("k.abc"), true),
    ] {
        std::fs::write(&path, b"x").unwrap();
        if old {
            age(&path, STAGING_MAX_AGE + Duration::from_secs(3600));
        } else {
            age(&path, WRITER_DEADLINE * 2);
        }
    }
    assert_eq!(store.sweep_staging().unwrap(), 1);
    assert_eq!(names(&staging), vec!["dir", "young"]);
    assert_eq!(names(&quarantined), vec!["k.abc"]);

    age(
        &staging.join("young"),
        STAGING_MAX_AGE + Duration::from_secs(60),
    );
    store_at(&root);
    assert_eq!(names(&staging), vec!["dir"]);
    assert_eq!(names(&quarantined), vec!["k.abc"]);
}

/// The store's owner runs the sweep as a periodic job of its own, hourly.
#[tokio::test]
async fn the_staging_sweep_runs_as_a_named_periodic_job() {
    let dir = tempdir("publication-sweep-job");
    let store = store_at(&dir.0.join("pub"));
    let jobs = crate::jobs::Jobs::new();
    store.spawn_staging_sweep(&jobs, "test-staging-sweep");
    let names: Vec<String> = jobs.report().into_iter().map(|r| r.name).collect();
    assert_eq!(names, vec!["test-staging-sweep"]);
    assert_eq!(STAGING_SWEEP_INTERVAL, Duration::from_secs(3600));
    assert!(jobs.shutdown(Duration::from_secs(5)).await.is_empty());
}

/// A retirement runs in a task of its own: a caller dropped while it waits
/// for another holder does not stop it, and it ends with file and row gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_caller_does_not_abandon_its_retirement() {
    let dir = tempdir("publication-dropped-retire");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0, &ledger);
    store.publish("v1/k", bytes(b"body")).await.unwrap();
    let held = ledger.hold(ASSET_BUNDLES, "v1/k").await.unwrap();
    let caller = tokio::spawn({
        let store = store.clone();
        async move { store.retire("v1/k").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    held.release().await.unwrap();
    for _ in 0..200 {
        if !store.contains("v1/k") && recorded(&ledger, "v1/k").await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!store.contains("v1/k"));
    assert_eq!(recorded(&ledger, "v1/k").await, None);
}

/// A pod whose lookup of a key answers from a cached miss (a negative
/// dentry on a network mount) while the row records another pod's committed
/// publication never refills over it: the key's directory is listed, the
/// listed file starts the attempt again, and a fresh view finds the
/// conflict. A view that stays stale ends busy, the file and row untouched.
#[tokio::test]
async fn a_stale_missing_view_never_refills_over_a_committed_publication() {
    let dir = tempdir("publication-stale-miss");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let first = store_on(&root, &ledger);
    assert_eq!(
        first.publish("v1/k", bytes(b"first")).await.unwrap(),
        Outcome::Placed
    );
    let stale = store_on(&root, &ledger);
    stale
        .faults()
        .stale_absent
        .store(1, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        stale.publish("v1/k", bytes(b"second")).await.unwrap(),
        Outcome::Conflict(Record::of(b"first"))
    );
    assert_eq!(first.read("v1/k").await.unwrap().unwrap(), b"first");
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"first")));

    stale
        .faults()
        .stale_absent
        .store(usize::MAX, std::sync::atomic::Ordering::SeqCst);
    let err = stale.publish("v1/k", bytes(b"second")).await.unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    assert_eq!(first.read("v1/k").await.unwrap().unwrap(), b"first");
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"first")));
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// A writer that cannot get a writer permit before its deadline renames
/// nothing, records nothing and removes its staged file; once permits are
/// free the same body lands.
#[tokio::test]
async fn a_writer_past_its_deadline_for_a_permit_removes_its_staged_file() {
    let dir = tempdir("publication-deadline-permit");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger).with_writer_deadline(Duration::from_millis(200));
    let permits = store
        .writers()
        .clone()
        .acquire_many_owned(u32::try_from(WRITERS).unwrap())
        .await
        .unwrap();
    let err = store.publish("v1/k", bytes(b"body")).await.unwrap_err();
    assert!(err.to_string().contains("deadline"), "{err:#}");
    assert!(!store.contains("v1/k"));
    assert_eq!(recorded(&ledger, "v1/k").await, None);
    assert!(names(&root.join(STAGING_DIR)).is_empty());
    drop(permits);
    // Same permits, longer deadline: 200 ms for a whole publication is short on a loaded runner.
    assert_eq!(
        store
            .clone()
            .with_writer_deadline(Duration::from_secs(30))
            .publish("v1/k", bytes(b"body"))
            .await
            .unwrap(),
        Outcome::Placed
    );
}

/// The deadline counts the wait for the key's hold too: a writer held up
/// past it by another holder renames nothing once it gets the hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_writer_past_its_deadline_for_the_hold_places_nothing() {
    let dir = tempdir("publication-deadline-hold");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger).with_writer_deadline(Duration::from_millis(200));
    let held = ledger.hold(ASSET_BUNDLES, "v1/k").await.unwrap();
    let writer = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/k", bytes(b"body")).await }
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    held.release().await.unwrap();
    let err = writer.await.unwrap().unwrap_err();
    assert!(err.to_string().contains("deadline"), "{err:#}");
    assert!(!store.contains("v1/k"));
    assert_eq!(recorded(&ledger, "v1/k").await, None);
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// A full store admits no more: a read-through's `try_publish` past its
/// count or byte bound is refused at once with nothing staged, while an
/// awaited `publish` waits, stages nothing meanwhile, and lands once the
/// queue drains.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_store_refuses_or_queues_publications() {
    let dir = tempdir("publication-overloaded");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger).with_queue_limits(1, u64::MAX);
    let staged = || std::fs::read_dir(root.join(STAGING_DIR)).map_or(0, |d| d.count());
    let held = ledger.hold(ASSET_BUNDLES, "v1/a").await.unwrap();
    let queued = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/a", bytes(b"a")).await }
    });
    for _ in 0..200 {
        if staged() > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let err = store.try_publish("v1/b", bytes(b"b")).await.unwrap_err();
    assert!(err.is::<Overloaded>(), "{err:#}");
    let waiting = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/b", bytes(b"b")).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished(), "an awaited publication waits");
    assert_eq!(staged(), 1, "only the admitted one is staged");
    held.release().await.unwrap();
    assert_eq!(queued.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(waiting.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(store.read("v1/b").await.unwrap().unwrap(), b"b");

    let small = store_on(&root, &ledger).with_queue_limits(16, 4);
    let err = small
        .try_publish("v1/c", bytes(b"12345"))
        .await
        .unwrap_err();
    assert!(err.is::<Overloaded>(), "{err:#}");
    assert!(!small.contains("v1/c"));
    // Larger than the whole bound, an awaited body waits for an empty queue.
    assert_eq!(
        small.publish("v1/c", bytes(b"12345")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(
        small.try_publish("v1/d", bytes(b"1234")).await.unwrap(),
        Outcome::Placed
    );
}

/// A retirement takes a writer permit like a publication: with every permit
/// taken it waits, and runs once one is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retirement_waits_for_a_writer_permit() {
    let dir = tempdir("publication-retire-permit");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0, &ledger);
    store.publish("v1/k", bytes(b"body")).await.unwrap();
    let permits = store
        .writers()
        .clone()
        .acquire_many_owned(u32::try_from(WRITERS).unwrap())
        .await
        .unwrap();
    let retire = tokio::spawn({
        let store = store.clone();
        async move { store.retire("v1/k").await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!retire.is_finished(), "a retirement waited for a permit");
    assert!(store.contains("v1/k"));
    drop(permits);
    assert!(retire.await.unwrap().unwrap());
    assert!(!store.contains("v1/k"));
    assert_eq!(recorded(&ledger, "v1/k").await, None);
}

/// Waits until `sessions` sessions of this database wait on a lock.
pub(super) async fn locks_wait(pool: &sqlx::PgPool, sessions: i64) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= sessions {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("fewer than {sessions} sessions waited on a lock");
}

/// On PostgreSQL, a publication whose hold waits on a retirement's row lock
/// finds the row gone once the retirement commits its delete, reserves it
/// again, sees a changed generation and starts over instead of failing, and
/// so does a second retirement. Publications and retirements racing on one key all succeed
/// or report busy. Skipped without `CATALYST_TEST_DATABASE_URL`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_postgres_ledger_restarts_a_publication_racing_a_retirement() {
    let Some(pool) = crate::db::scratch::isolated_pool(12).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-pg-retire-race");
    let root = dir.0.join("pub");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
    let store = store_on(&root, &ledger);
    assert_eq!(
        store.publish("v1/k", bytes(b"old")).await.unwrap(),
        Outcome::Placed
    );

    // A retirement in progress: it holds the row while it removes the file.
    let retiring = ledger.hold(ASSET_BUNDLES, "v1/k").await.unwrap();
    let publication = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/k", bytes(b"new")).await }
    });
    let retirement = tokio::spawn({
        let store = store.clone();
        async move { store.retire("v1/k").await }
    });
    // Both the publication and the retirement wait at the row lock.
    locks_wait(&pool, 2).await;
    std::fs::remove_file(store.path("v1/k").unwrap()).unwrap();
    retiring.delete().await.unwrap();
    let published = publication.await.unwrap();
    let retired = retirement.await.unwrap();
    assert!(matches!(published, Ok(Outcome::Placed)), "{published:?}");
    assert!(retired.is_ok(), "{retired:?}");
    // Whichever ran last decides what is left, and file and row agree.
    match (
        store.read("v1/k").await.unwrap(),
        recorded(&ledger, "v1/k").await,
    ) {
        (Some(body), Some(record)) => {
            assert_eq!(body, b"new");
            assert_eq!(record, Record::of(b"new"));
        }
        (None, None) => {}
        other => panic!("file and row disagree: {other:?}"),
    }

    // Free racing on one key.
    let mut tasks = Vec::new();
    for i in 0..24u8 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            if i % 3 == 0 {
                store.retire("v1/race").await.map(|_| None)
            } else {
                store.publish("v1/race", bytes(b"body")).await.map(Some)
            }
        }));
    }
    for task in tasks {
        match task.await.unwrap() {
            Ok(_) => {}
            Err(e) if e.is::<Busy>() => {}
            Err(e) => panic!("{e:#}"),
        }
    }
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// Yields `left` bytes of `inner`, then fails every read as a file another
/// host removed does.
struct FailAfter<R> {
    inner: R,
    left: usize,
}

impl<R: std::io::Read> std::io::Read for FailAfter<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Err(std::io::Error::from_raw_os_error(libc::ESTALE));
        }
        let room = self.left.min(buf.len());
        let n = self.inner.read(&mut buf[..room])?;
        self.left -= n;
        Ok(n)
    }
}

/// A read that fails part way is an error: neither the bytes read so far nor
/// their digest are an answer.
#[test]
fn a_read_that_fails_part_way_yields_no_bytes_and_no_digest() {
    let body = vec![7u8; 200 * 1024];
    let failing = || FailAfter {
        inner: &body[..],
        left: 70 * 1024,
    };
    let err = read_all(failing()).unwrap_err();
    assert!(stale(&err) && vanished(&err));
    assert!(hash_reader(&mut failing()).is_err());
    assert_eq!(read_all(&body[..]).unwrap(), body);
}

/// A read that meets `ESTALE` opens the key once more and answers its bytes;
/// one that meets it again is unreadable, never absent. An absent key and an
/// invalid one stay absent.
#[tokio::test]
async fn a_stale_read_is_tried_once_more_and_is_never_a_miss() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = tempdir("pub-stale-read");
    let store = store_at(&dir.0);
    store.publish("v1/k", bytes(b"body")).await.unwrap();

    store.faults().read_fails.store(1, SeqCst);
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"body");
    assert_eq!(store.faults().read_fails.load(SeqCst), 0);

    store.faults().read_fails.store(2, SeqCst);
    let err = store.read("v1/k").await.unwrap_err();
    assert!(err.is::<Unreadable>(), "{err:#}");
    assert_eq!(store.faults().read_fails.load(SeqCst), 0, "one retry");
    store.faults().read_fails.store(2, SeqCst);
    let err = store.read_verified("v1/k", |_| Ok(())).await.unwrap_err();
    assert!(err.is::<Unreadable>(), "{err:#}");

    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"body");
    assert_eq!(store.read("v1/absent").await.unwrap(), None);
    assert_eq!(store.read("../escape").await.unwrap(), None);
}

/// A file that goes stale while a publication hashes or reopens it starts
/// the attempt again; the identical file is then kept and its row unchanged.
#[tokio::test]
async fn a_file_gone_stale_under_a_publication_restarts_the_attempt() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = tempdir("pub-stale-hash");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0, &ledger);
    store.publish("v1/k", bytes(b"body")).await.unwrap();
    let before = generation(&ledger, "v1/k").await;

    store.faults().hash_read_fails.store(1, SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"body")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(store.faults().hash_read_fails.load(SeqCst), 0);
    store.faults().reopen_fails.store(1, SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"body")).await.unwrap(),
        Outcome::Kept
    );
    assert_eq!(store.faults().reopen_fails.load(SeqCst), 0);
    assert_eq!(generation(&ledger, "v1/k").await, before);
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"body")));
}

/// A file stale under every attempt is busy: no digest of it is recorded,
/// nothing is placed and nothing stays staged.
#[tokio::test]
async fn a_file_stale_under_every_attempt_is_busy_and_records_nothing() {
    use std::sync::atomic::Ordering::SeqCst;
    let dir = tempdir("pub-stale-busy");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0, &ledger);
    std::fs::create_dir_all(dir.0.join("v1")).unwrap();
    std::fs::write(dir.0.join("v1/k"), b"unrecorded").unwrap();

    store.faults().hash_read_fails.store(ATTEMPTS, SeqCst);
    let err = store.publish("v1/k", bytes(b"body")).await.unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    assert_eq!(store.faults().hash_read_fails.load(SeqCst), 0);
    assert_eq!(recorded(&ledger, "v1/k").await, None);
    assert_eq!(std::fs::read(dir.0.join("v1/k")).unwrap(), b"unrecorded");
    assert!(names(&dir.0.join(STAGING_DIR)).is_empty());
}

/// A lookup by path can report a file another host removed; an open does not.
#[tokio::test]
async fn an_open_sees_past_a_stale_lookup() {
    let dir = tempdir("pub-stale-present");
    let store = store_at(&dir.0);
    store.publish("v1/k", bytes(b"body")).await.unwrap();
    assert!(store.opens("v1/k").await);
    store
        .faults()
        .stale_present
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(store.contains("v1/gone"));
    assert!(!store.opens("v1/gone").await);
    assert!(store.opens("v1/k").await);
}
