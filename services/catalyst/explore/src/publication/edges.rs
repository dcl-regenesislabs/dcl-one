//! Failed retirements, lost holds, ledger step failures, key limits and load.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use super::tests::{Meddling, age, bytes, generation, locks_wait, names, recorded, store_on};
use super::*;
use crate::filecache::tests::tempdir;

/// Ledger steps a [`Faulty`] fails. One-shot, except `release`, which fails
/// every time while set.
#[derive(Debug, Default)]
struct Steps {
    /// The commit rolls back and reports failure: nothing recorded.
    commit_fails: AtomicBool,
    /// The commit lands and reports failure: the outcome looks unknown.
    commit_lost: AtomicBool,
    release: AtomicBool,
    hold: AtomicBool,
    set: AtomicBool,
    delete: AtomicBool,
}

/// Any ledger with [`Steps`] failing on demand.
#[derive(Debug)]
struct Faulty {
    inner: Arc<dyn Ledger>,
    steps: Arc<Steps>,
}

impl Faulty {
    fn over(inner: &Arc<dyn Ledger>) -> (Arc<dyn Ledger>, Arc<Steps>) {
        let steps = Arc::new(Steps::default());
        let ledger = Arc::new(Self {
            inner: inner.clone(),
            steps: steps.clone(),
        });
        (ledger, steps)
    }
}

#[async_trait::async_trait]
impl Ledger for Faulty {
    async fn first_from(&self, namespace: &str, from: &str) -> Result<Option<String>> {
        self.inner.first_from(namespace, from).await
    }

    async fn read(&self, namespace: &str, key: &str) -> Result<Option<Row>> {
        self.inner.read(namespace, key).await
    }

    async fn hold(&self, namespace: &str, key: &str) -> Result<Box<dyn Hold>> {
        anyhow::ensure!(
            !self.steps.hold.swap(false, SeqCst),
            "injected: the hold failed"
        );
        Ok(Box::new(FaultyHold {
            inner: self.inner.hold(namespace, key).await?,
            steps: self.steps.clone(),
        }))
    }

    async fn keys_after(
        &self,
        namespace: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        self.inner.keys_after(namespace, after, limit).await
    }
}

struct FaultyHold {
    inner: Box<dyn Hold>,
    steps: Arc<Steps>,
}

#[async_trait::async_trait]
impl Hold for FaultyHold {
    fn row(&self) -> Option<Row> {
        self.inner.row()
    }

    async fn set(&mut self, record: Record) -> Result<()> {
        anyhow::ensure!(
            !self.steps.set.swap(false, SeqCst),
            "injected: the write failed"
        );
        self.inner.set(record).await
    }

    async fn commit(self: Box<Self>) -> Result<()> {
        if self.steps.commit_fails.swap(false, SeqCst) {
            let _ = self.inner.release().await;
            anyhow::bail!("injected: the commit failed");
        }
        if self.steps.commit_lost.swap(false, SeqCst) {
            self.inner.commit().await?;
            anyhow::bail!("injected: the commit's answer was lost");
        }
        self.inner.commit().await
    }

    async fn release(self: Box<Self>) -> Result<()> {
        self.inner.release().await?;
        anyhow::ensure!(
            !self.steps.release.load(SeqCst),
            "injected: the release failed"
        );
        Ok(())
    }

    async fn delete(self: Box<Self>) -> Result<()> {
        if self.steps.delete.swap(false, SeqCst) {
            let _ = self.inner.release().await;
            anyhow::bail!("injected: the delete failed");
        }
        self.inner.delete().await
    }

    async fn alive(&mut self) -> Result<()> {
        self.inner.alive().await
    }
}

/// The key's committed row.
async fn row(ledger: &Arc<dyn Ledger>, key: &str) -> Option<Row> {
    ledger.read(ASSET_BUNDLES, key).await.unwrap()
}

/// The key's file and row agree: both absent, or the row records the file's
/// bytes.
async fn agree(store: &PublishedStore, ledger: &Arc<dyn Ledger>, key: &str) {
    match (store.read(key).await.unwrap(), recorded(ledger, key).await) {
        (Some(body), Some(record)) => assert_eq!(Record::of(&body), record, "{key}"),
        (None, None) => {}
        other => panic!("{key}: file and row disagree: {other:?}"),
    }
}

/// The isolated database's sessions holding an open transaction.
async fn holders(pool: &sqlx::PgPool) -> Vec<i32> {
    sqlx::query_scalar(
        "SELECT pid FROM pg_stat_activity \
         WHERE datname = current_database() AND pid <> pg_backend_pid() \
           AND state LIKE 'idle in transaction%'",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn terminate(pool: &sqlx::PgPool, pid: i32) {
    let ended: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(ended);
}

/// A retirement holds the row, removes the file and deletes the row. Whatever
/// fails after the unlink leaves the row recording a file that is gone: the
/// next publication refills it, the next retirement deletes the row, and
/// file and row agree again.
async fn retirement_contract(root: &Path, base: &Arc<dyn Ledger>) {
    let (ledger, steps) = Faulty::over(base);
    let store = store_on(root, &ledger);

    // A crash right after the unlink: the row stays, and a retry deletes it.
    let key = "v1/crash";
    store.publish(key, bytes(b"body")).await.unwrap();
    let before = row(&ledger, key).await;
    store.faults().fail_after_unlink.store(true, SeqCst);
    store.retire(key).await.unwrap_err();
    assert!(!store.contains(key));
    assert_eq!(row(&ledger, key).await, before, "the row still records it");
    assert!(
        !store.retire(key).await.unwrap(),
        "the file was already gone"
    );
    assert_eq!(row(&ledger, key).await, None);

    // The same crash, then a publication: the lost file is refilled.
    let key = "v1/refill";
    store.publish(key, bytes(b"body")).await.unwrap();
    store.faults().fail_after_unlink.store(true, SeqCst);
    store.retire(key).await.unwrap_err();
    assert_eq!(
        store.publish(key, bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );
    agree(&store, &ledger, key).await;

    // The directory sync after the unlink fails: the row stays too.
    let key = "v1/sync";
    store.publish(key, bytes(b"body")).await.unwrap();
    store.faults().dir_sync_fails.store(true, SeqCst);
    let failed = store.retire(key).await;
    store.faults().dir_sync_fails.store(false, SeqCst);
    failed.unwrap_err();
    assert_eq!(recorded(&ledger, key).await, Some(Record::of(b"body")));
    assert!(!store.retire(key).await.unwrap());
    agree(&store, &ledger, key).await;

    // The final delete fails after the file is gone: an error, the row
    // stays, and other bytes then refill the key.
    let key = "v1/undeleted";
    store.publish(key, bytes(b"body")).await.unwrap();
    steps.delete.store(true, SeqCst);
    store.retire(key).await.unwrap_err();
    assert!(!store.contains(key));
    assert_eq!(recorded(&ledger, key).await, Some(Record::of(b"body")));
    assert_eq!(
        store.publish(key, bytes(b"other")).await.unwrap(),
        Outcome::Placed
    );
    agree(&store, &ledger, key).await;

    // The hold itself fails: nothing is removed, and a retry completes it.
    let key = "v1/unheld";
    store.publish(key, bytes(b"body")).await.unwrap();
    steps.hold.store(true, SeqCst);
    store.retire(key).await.unwrap_err();
    assert_eq!(store.read(key).await.unwrap().unwrap(), b"body");
    assert!(store.retire(key).await.unwrap());
    agree(&store, &ledger, key).await;
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[tokio::test]
async fn the_memory_ledger_recovers_a_retirement_that_failed_after_its_unlink() {
    let dir = tempdir("publication-retire-order-memory");
    retirement_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_ledger_recovers_a_retirement_that_failed_after_its_unlink() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-retire-order-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    retirement_contract(&dir.0.join("pub"), &ledger).await;
}

/// A row with no file under it, as a failed retirement or a lost mount
/// leaves: a publication of other bytes places them, never a conflict.
#[tokio::test]
async fn a_row_left_with_no_file_is_refilled_not_a_conflict() {
    let dir = tempdir("publication-row-no-file");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger);
    store.publish("v1/k", bytes(b"retired")).await.unwrap();
    std::fs::remove_file(root.join("v1/k")).unwrap();
    assert_eq!(
        store.publish("v1/k", bytes(b"new")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"new");
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"new")));
}

/// A writer whose session ended while it held the key (an operator's
/// termination, a failover, the idle limit) renames and removes nothing and
/// is [`Busy`]; the next writer goes ahead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_whose_hold_was_lost_renames_and_removes_nothing() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-lost-hold");
    let root = dir.0.join("pub");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
    let store = store_on(&root, &ledger);

    // A publication.
    store.faults().before_file_work.arm();
    let publication = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/k", bytes(b"body")).await }
    });
    store.faults().before_file_work.reached().await;
    let pids = holders(&pool).await;
    assert_eq!(pids.len(), 1, "{pids:?}");
    terminate(&pool, pids[0]).await;
    store.faults().before_file_work.resume();
    let err = publication.await.unwrap().unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    assert!(!store.contains("v1/k"));
    assert_eq!(row(&ledger, "v1/k").await, None);
    assert!(names(&root.join(STAGING_DIR)).is_empty());
    assert_eq!(
        store.publish("v1/k", bytes(b"body")).await.unwrap(),
        Outcome::Placed
    );

    // A retirement: nothing is removed, the row stays, and a retry retires.
    let key = "v1/k";
    let before = row(&ledger, key).await;
    store.faults().before_file_work.arm();
    let retirement = tokio::spawn({
        let store = store.clone();
        async move { store.retire(key).await }
    });
    store.faults().before_file_work.reached().await;
    terminate(&pool, holders(&pool).await[0]).await;
    store.faults().before_file_work.resume();
    let err = retirement.await.unwrap().unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    assert!(store.contains(key));
    assert_eq!(row(&ledger, key).await, before);
    assert!(store.retire(key).await.unwrap());
    assert!(!store.contains(key));
    assert_eq!(row(&ledger, key).await, None);
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[test]
fn keys_past_the_length_limits_or_malformed_are_refused() {
    let seg = |n: usize| "a".repeat(n);
    let longest = format!("{}/{}/{}/{}/b", seg(255), seg(255), seg(255), seg(254));
    assert_eq!(longest.len(), MAX_KEY_BYTES);
    assert!(valid_key(&longest));
    assert!(!valid_key(&format!("{longest}a")));
    assert!(valid_key(&seg(MAX_SEGMENT_BYTES)));
    assert!(!valid_key(&seg(MAX_SEGMENT_BYTES + 1)));
    assert!(!valid_key(&format!("v1/{}/x", seg(MAX_SEGMENT_BYTES + 1))));
    for bad in ["/abs", "a/../b", "..", "a//b", "a/", "a\0b", "", "a/./b"] {
        assert!(!valid_key(bad), "{bad:?}");
    }
}

/// A key past a limit is refused before anything is staged, created or
/// held.
#[tokio::test]
async fn a_key_past_the_limits_is_refused_before_staging() {
    let dir = tempdir("publication-long-key");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger);
    let long_segment = format!("v1/{}/x", "a".repeat(MAX_SEGMENT_BYTES + 1));
    let long_key = format!("v1/{}", vec!["b".repeat(200); 6].join("/"));
    for key in [long_segment.as_str(), long_key.as_str()] {
        store.publish(key, bytes(b"body")).await.unwrap_err();
        store.retire(key).await.unwrap_err();
        assert!(store.read(key).await.unwrap().is_none());
        assert_eq!(row(&ledger, key).await, None);
    }
    assert!(names(&root).is_empty(), "{:?}", names(&root));
}

/// One key's file where another key needs a directory, or a directory where
/// a key's file belongs: each write is an error, never a panic, and the
/// other key keeps its file and row.
#[tokio::test]
async fn a_file_and_a_directory_never_share_a_path() {
    let dir = tempdir("publication-prefix-collision");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger);

    store.publish("a", bytes(b"file")).await.unwrap();
    store.publish("a/b", bytes(b"under")).await.unwrap_err();
    store.retire("a/b").await.unwrap_err();
    assert!(store.read("a/b").await.unwrap().is_none());
    assert!(!store.contains("a/b"));
    assert_eq!(store.read("a").await.unwrap().unwrap(), b"file");
    assert_eq!(row(&ledger, "a/b").await, None);

    store.publish("c/d", bytes(b"deep")).await.unwrap();
    store.publish("c", bytes(b"over")).await.unwrap_err();
    store.retire("c").await.unwrap_err();
    assert!(store.read("c").await.unwrap().is_none());
    assert_eq!(store.read("c/d").await.unwrap().unwrap(), b"deep");
    assert_eq!(row(&ledger, "c").await, None);
    agree(&store, &ledger, "a").await;
    agree(&store, &ledger, "c/d").await;
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// A release that fails after the work is done (kept bytes, a conflict, a
/// restart) is logged, never the caller's error.
#[tokio::test]
async fn a_failed_release_never_fails_settled_work() {
    let dir = tempdir("publication-release-fails");
    let base = MemoryLedger::shared();
    let (ledger, steps) = Faulty::over(&base);
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"one")).await.unwrap();

    steps.release.store(true, SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"one")).await.unwrap(),
        Outcome::Kept
    );
    assert!(matches!(
        store.publish("v1/k", bytes(b"two")).await.unwrap(),
        Outcome::Conflict(_)
    ));
    // A row that changed between the read and the hold: the restart's
    // release fails too.
    let meddling: Arc<dyn Ledger> = Meddling::new(&ledger, 1, None);
    let restarting = store_on(&dir.0.join("pub"), &meddling);
    assert_eq!(
        restarting.publish("v1/k", bytes(b"one")).await.unwrap(),
        Outcome::Kept
    );
    // A retirement of a key with no row ends by releasing.
    restarting.place_unrecorded("v1/stray", b"stray").unwrap();
    assert!(restarting.retire("v1/stray").await.unwrap());
    steps.release.store(false, SeqCst);
    agree(&store, &ledger, "v1/k").await;
}

/// A commit that fails after the rename leaves the file placed and the row
/// absent or old; the next publication adopts or repairs it, and file and
/// row agree again.
async fn commit_failure_contract(root: &Path, base: &Arc<dyn Ledger>) {
    let (ledger, steps) = Faulty::over(base);
    let store = store_on(root, &ledger);
    let reader = store_on(root, base);

    // No row before: the same bytes are kept and recorded.
    steps.commit_fails.store(true, SeqCst);
    store.publish("v1/same", bytes(b"one")).await.unwrap_err();
    assert_eq!(reader.read("v1/same").await.unwrap().unwrap(), b"one");
    assert_eq!(recorded(&ledger, "v1/same").await, None);
    assert_eq!(
        reader.publish("v1/same", bytes(b"one")).await.unwrap(),
        Outcome::Kept
    );
    agree(&store, &ledger, "v1/same").await;

    // No row before: other bytes find the placed file and adopt it.
    steps.commit_fails.store(true, SeqCst);
    store.publish("v1/other", bytes(b"one")).await.unwrap_err();
    assert_eq!(
        reader.publish("v1/other", bytes(b"two")).await.unwrap(),
        Outcome::Conflict(Record::of(b"one"))
    );
    assert_eq!(reader.read("v1/other").await.unwrap().unwrap(), b"one");
    agree(&store, &ledger, "v1/other").await;

    // An old row: a repair over a corrupt file commits nothing, so the row
    // keeps its record; its own bytes then replace the unrecorded file.
    store.publish("v1/old", bytes(b"one")).await.unwrap();
    store.place_unrecorded("v1/old", b"corrupt").unwrap();
    steps.commit_fails.store(true, SeqCst);
    store.publish("v1/old", bytes(b"two")).await.unwrap_err();
    assert_eq!(reader.read("v1/old").await.unwrap().unwrap(), b"two");
    assert_eq!(recorded(&ledger, "v1/old").await, Some(Record::of(b"one")));
    assert_eq!(
        reader.publish("v1/old", bytes(b"one")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(
        reader.publish("v1/old", bytes(b"two")).await.unwrap(),
        Outcome::Conflict(Record::of(b"one"))
    );
    agree(&store, &ledger, "v1/old").await;

    // The commit lands but its answer is lost: an error, and the next
    // publication keeps what is there.
    steps.commit_lost.store(true, SeqCst);
    store.publish("v1/lost", bytes(b"one")).await.unwrap_err();
    assert_eq!(recorded(&ledger, "v1/lost").await, Some(Record::of(b"one")));
    assert_eq!(
        reader.publish("v1/lost", bytes(b"one")).await.unwrap(),
        Outcome::Kept
    );
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[tokio::test]
async fn the_memory_ledger_recovers_a_commit_lost_after_its_rename() {
    let dir = tempdir("publication-commit-memory");
    commit_failure_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_ledger_recovers_a_commit_lost_after_its_rename() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-commit-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    commit_failure_contract(&dir.0.join("pub"), &ledger).await;
}

/// On PostgreSQL, a hold that waits past its lock wait for another session
/// holding the key (an existing row locked, or a new key reserved and not
/// committed) is [`Busy`], with nothing staged left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_postgres_ledger_answers_busy_past_its_lock_wait() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-lock-wait");
    let root = dir.0.join("pub");
    let ledger: Arc<dyn Ledger> =
        Arc::new(PgLedger::new(pool.clone()).with_lock_wait(Duration::from_millis(300)));
    let store = store_on(&root, &ledger);
    store.publish("v1/k", bytes(b"one")).await.unwrap();

    let mut other = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM ops.file_publications WHERE namespace = $1 AND key = 'v1/k' FOR UPDATE",
    )
    .bind(ASSET_BUNDLES)
    .execute(&mut *other)
    .await
    .unwrap();
    let err = store.publish("v1/k", bytes(b"two")).await.unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    let err = store.retire("v1/k").await.unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    other.rollback().await.unwrap();

    let mut other = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO ops.file_publications (namespace, key) VALUES ($1, 'v1/new')")
        .bind(ASSET_BUNDLES)
        .execute(&mut *other)
        .await
        .unwrap();
    let err = store.publish("v1/new", bytes(b"one")).await.unwrap_err();
    assert!(err.is::<Busy>(), "{err:#}");
    other.rollback().await.unwrap();

    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"one");
    assert!(!store.contains("v1/new"));
    assert!(names(&root.join(STAGING_DIR)).is_empty());
    assert_eq!(
        store.publish("v1/new", bytes(b"one")).await.unwrap(),
        Outcome::Placed
    );
}

/// On PostgreSQL, a writer whose hold waits on a session that then deletes
/// the row (a retirement) reserves it again, sees the changed generation and
/// starts over, placing its bytes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hold_that_waited_on_a_deleted_row_reserves_it_again() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-delete-race");
    let root = dir.0.join("pub");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool.clone()));
    let store = store_on(&root, &ledger);
    let key = "v1/raced";
    store.publish(key, bytes(b"one")).await.unwrap();
    assert!(generation(&ledger, key).await.is_some());

    // A retirement's statements in a transaction of their own, so it holds
    // the row while a publication of the key waits on it.
    let mut retiring = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM ops.file_publications WHERE namespace = $1 AND key = $2 FOR UPDATE")
        .bind(ASSET_BUNDLES)
        .bind(key)
        .execute(&mut *retiring)
        .await
        .unwrap();
    let publication = tokio::spawn({
        let store = store.clone();
        async move { store.publish(key, bytes(b"two")).await }
    });
    locks_wait(&pool, 1).await;
    std::fs::remove_file(root.join(key)).unwrap();
    let deleted =
        sqlx::query("DELETE FROM ops.file_publications WHERE namespace = $1 AND key = $2")
            .bind(ASSET_BUNDLES)
            .bind(key)
            .execute(&mut *retiring)
            .await
            .unwrap()
            .rows_affected();
    assert_eq!(deleted, 1);
    retiring.commit().await.unwrap();
    assert_eq!(publication.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(store.read(key).await.unwrap().unwrap(), b"two");
    agree(&store, &ledger, key).await;
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// The ledger's rows are listed in key order, a batch after a key at a time,
/// one namespace only.
async fn listing_contract(root: &Path, ledger: &Arc<dyn Ledger>) {
    let store = store_on(root, ledger);
    for key in ["v1/b", "v1/a", "LOD/1/x", "v1/c"] {
        store.publish(key, bytes(key.as_bytes())).await.unwrap();
    }
    ledger
        .hold(IMPOSTERS, "realms/x")
        .await
        .unwrap()
        .record(Record::of(b"tile"))
        .await
        .unwrap();
    assert_eq!(
        store.recorded_keys(None, 3).await.unwrap(),
        ["LOD/1/x", "v1/a", "v1/b"]
    );
    assert_eq!(
        store.recorded_keys(Some("v1/b"), 3).await.unwrap(),
        ["v1/c"]
    );
    assert!(
        store
            .recorded_keys(Some("v1/c"), 3)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.retire("v1/a").await.unwrap());
    assert_eq!(
        store.recorded_keys(None, 10).await.unwrap(),
        ["LOD/1/x", "v1/b", "v1/c"]
    );
}

#[tokio::test]
async fn the_memory_ledger_lists_its_rows_in_key_order() {
    let dir = tempdir("publication-listing-memory");
    listing_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_ledger_lists_its_rows_in_key_order() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-listing-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    listing_contract(&dir.0.join("pub"), &ledger).await;
}

/// A zero-length body takes no byte permit: it is admitted while the byte
/// bound is spent, and published as an empty file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_length_body_needs_no_byte_permit_and_is_published() {
    let dir = tempdir("publication-empty-body");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger).with_queue_limits(4, 8);
    let permits = store.writers().clone().acquire_many_owned(4).await.unwrap();
    let full = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/full", bytes(b"12345678")).await }
    });
    for _ in 0..500 {
        if store.queue.bytes.available_permits() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(store.queue.bytes.available_permits(), 0);
    let err = store.try_publish("v1/one", bytes(b"1")).await.unwrap_err();
    assert!(err.is::<Overloaded>(), "{err:#}");
    let empty = tokio::spawn({
        let store = store.clone();
        async move { store.try_publish("v1/empty", bytes(b"")).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !empty.is_finished(),
        "admitted, waiting for a writer permit"
    );
    drop(permits);
    assert_eq!(full.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(empty.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(store.read("v1/empty").await.unwrap().unwrap(), b"");
    assert_eq!(recorded(&ledger, "v1/empty").await, Some(Record::of(b"")));
    assert_eq!(
        store.publish("v1/empty", bytes(b"")).await.unwrap(),
        Outcome::Kept
    );
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// A body exactly at the byte bound is admitted at once; one byte past it
/// is refused by a read-through and waits for an empty queue otherwise.
#[tokio::test]
async fn a_body_at_the_byte_bound_is_admitted_and_one_past_it_waits() {
    let dir = tempdir("publication-byte-bound");
    let store = store_at_limits(&dir.0.join("pub"), 4, 8);
    assert_eq!(
        store
            .try_publish("v1/at", bytes(b"12345678"))
            .await
            .unwrap(),
        Outcome::Placed
    );
    let err = store
        .try_publish("v1/past", bytes(b"123456789"))
        .await
        .unwrap_err();
    assert!(err.is::<Overloaded>(), "{err:#}");
    assert_eq!(
        store.publish("v1/past", bytes(b"123456789")).await.unwrap(),
        Outcome::Placed
    );
    assert_eq!(store.queue.bytes.available_permits(), 8);
    assert_eq!(store.queue.count.available_permits(), 4);
}

fn store_at_limits(root: &Path, count: usize, max_bytes: u64) -> PublishedStore {
    store_on(root, &MemoryLedger::shared()).with_queue_limits(count, max_bytes)
}

/// 64 publishers at once, on distinct keys, on one key with two bodies, and
/// on one key with one body: each distinct key is placed, one body wins a
/// shared key and the rest are kept or conflicts, the queue bounds hold, and
/// every file agrees with its row with nothing left staged.
async fn load_contract(root: &Path, ledger: &Arc<dyn Ledger>) {
    const PUBLISHERS: usize = 64;
    let stores: Vec<PublishedStore> = (0..2).map(|_| store_on(root, ledger)).collect();
    let run = |key: fn(usize) -> String, body: fn(usize) -> Vec<u8>| {
        let stores = stores.clone();
        async move {
            let tasks: Vec<_> = (0..PUBLISHERS)
                .map(|i| {
                    let store = stores[i % 2].clone();
                    tokio::spawn(async move { store.publish(&key(i), body(i).into()).await })
                })
                .collect();
            let mut outcomes = Vec::new();
            for task in tasks {
                outcomes.push(task.await.unwrap().unwrap());
            }
            outcomes
        }
    };

    let distinct = run(
        |i| format!("load/k{i}"),
        |i| format!("body-{i}").into_bytes(),
    )
    .await;
    assert!(
        distinct.iter().all(|o| *o == Outcome::Placed),
        "{distinct:?}"
    );

    let shared = run(
        |_| "load/shared".to_string(),
        |i| {
            if i % 2 == 0 {
                b"even".to_vec()
            } else {
                b"odd".to_vec()
            }
        },
    )
    .await;
    assert_eq!(shared.iter().filter(|o| **o == Outcome::Placed).count(), 1);
    let winner = stores[0].read("load/shared").await.unwrap().unwrap();
    for (i, outcome) in shared.iter().enumerate() {
        let mine: &[u8] = if i % 2 == 0 { b"even" } else { b"odd" };
        match outcome {
            Outcome::Placed => assert_eq!(winner, mine),
            Outcome::Kept => assert_eq!(winner, mine),
            Outcome::Conflict(found) => {
                assert_ne!(winner, mine);
                assert_eq!(*found, Record::of(&winner));
            }
        }
    }

    let twins = run(|_| "load/twin".to_string(), |_| b"twin".to_vec()).await;
    assert_eq!(twins.iter().filter(|o| **o == Outcome::Placed).count(), 1);
    assert_eq!(
        twins.iter().filter(|o| **o == Outcome::Kept).count(),
        PUBLISHERS - 1
    );

    for i in 0..PUBLISHERS {
        agree(&stores[0], ledger, &format!("load/k{i}")).await;
    }
    agree(&stores[0], ledger, "load/shared").await;
    agree(&stores[0], ledger, "load/twin").await;
    for store in &stores {
        assert_eq!(store.queue.count.available_permits(), QUEUED_MAX);
        assert_eq!(store.writers().available_permits(), WRITERS);
    }
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_memory_ledger_keeps_file_and_row_in_step_under_load() {
    let dir = tempdir("publication-load-memory");
    load_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_postgres_ledger_keeps_file_and_row_in_step_under_load() {
    let Some(pool) = crate::db::scratch::isolated_pool(12).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-load-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    load_contract(&dir.0.join("pub"), &ledger).await;
}

/// A `.staging` that is a link: the store still opens (its sweep fails and
/// is logged), every publication fails, and nothing lands beyond the link.
#[tokio::test]
async fn a_staging_link_refuses_publications_and_the_store_still_opens() {
    let dir = tempdir("publication-staging-link");
    let root = dir.0.join("pub");
    let elsewhere = dir.0.join("elsewhere");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join(STAGING_DIR)).unwrap();
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger);
    store.sweep_staging().unwrap_err();
    store.publish("v1/k", bytes(b"body")).await.unwrap_err();
    assert!(!store.contains("v1/k"));
    assert_eq!(row(&ledger, "v1/k").await, None);
    assert!(names(&elsewhere).is_empty());
}

/// A published file the process cannot read is unreadable to readers, never
/// a miss, and an error to a publication, which places nothing over it.
#[tokio::test]
async fn an_unreadable_published_file_is_no_miss_and_fails_its_publication() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempdir("publication-unreadable");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"body")).await.unwrap();
    let path = store.path("v1/k").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        eprintln!("skipping: this user reads any file");
        return;
    }
    assert!(store.read("v1/k").await.unwrap_err().is::<Unreadable>());
    assert!(store.contains("v1/k"));
    store.publish("v1/k", bytes(b"other")).await.unwrap_err();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"body");
    agree(&store, &ledger, "v1/k").await;
}

/// A rename that fails with no effect over a file holding other bytes (a
/// repair of a corrupt file) rolls back: that file and its row stay.
#[tokio::test]
async fn a_rename_failing_over_other_bytes_leaves_them_and_their_row() {
    let dir = tempdir("publication-rename-over");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"one")).await.unwrap();
    store.place_unrecorded("v1/k", b"corrupted").unwrap();
    store.faults().rename.store(RENAME_FAILS, SeqCst);
    store.publish("v1/k", bytes(b"one")).await.unwrap_err();
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"corrupted");
    assert_eq!(recorded(&ledger, "v1/k").await, Some(Record::of(b"one")));
    store.faults().rename.store(0, SeqCst);
    assert_eq!(
        store.publish("v1/k", bytes(b"one")).await.unwrap(),
        Outcome::Placed
    );
    assert!(names(&dir.0.join("pub").join(STAGING_DIR)).is_empty());
}

/// A publication past its deadline places nothing, records nothing and
/// leaves nothing staged.
#[tokio::test]
async fn a_publication_past_its_deadline_changes_nothing() {
    let dir = tempdir("publication-late");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let store = store_on(&root, &ledger);
    let late = store.clone().with_writer_deadline(Duration::ZERO);
    late.publish("v1/k", bytes(b"one")).await.unwrap_err();
    assert!(!store.contains("v1/k"));
    assert_eq!(row(&ledger, "v1/k").await, None);
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// The periodic job removes stale staged files and needs no ledger: with its
/// database down the sweep still runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_periodic_sweep_removes_stale_files_whatever_the_ledger() {
    async fn run(ledger: Arc<dyn Ledger>, label: &str) -> (crate::jobs::JobReport, bool) {
        let dir = tempdir(label);
        let root = dir.0.join("pub");
        let store = store_on(&root, &ledger);
        std::fs::create_dir_all(root.join(STAGING_DIR)).unwrap();
        let stale = root.join(STAGING_DIR).join("dead-writer");
        std::fs::write(&stale, b"left").unwrap();
        age(&stale, STAGING_MAX_AGE + Duration::from_secs(60));
        let jobs = crate::jobs::Jobs::new().with_first_pass_now(true);
        store.spawn_staging_sweep(&jobs, "test-staging-sweep");
        let mut report = None;
        for _ in 0..500 {
            let r = jobs.report().into_iter().next().unwrap();
            if r.progress.is_some() || r.last_error.is_some() {
                report = Some(r);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(jobs.shutdown(Duration::from_secs(5)).await.is_empty());
        (report.expect("the job ran one pass"), stale.exists())
    }

    for (ledger, label) in [
        (MemoryLedger::shared(), "publication-job-memory"),
        (
            Arc::new(DownLedger) as Arc<dyn Ledger>,
            "publication-job-down",
        ),
    ] {
        let (report, left) = run(ledger, label).await;
        let progress = report.progress.unwrap_or_default();
        assert!(
            progress.ends_with("removed 1 stale staged files"),
            "{progress}"
        );
        assert!(!left);
    }
}

/// A ledger that fails after a good read, at the hold or at the write
/// inside it: nothing is renamed, nothing staged is left, and the next
/// publication goes ahead.
async fn step_failure_contract(root: &Path, base: &Arc<dyn Ledger>) {
    let (ledger, steps) = Faulty::over(base);
    let store = store_on(root, &ledger);
    for step in [&steps.hold, &steps.set] {
        step.store(true, SeqCst);
        store.publish("v1/k", bytes(b"one")).await.unwrap_err();
        assert!(!store.contains("v1/k"));
        assert_eq!(row(&ledger, "v1/k").await, None);
    }
    steps.hold.store(true, SeqCst);
    store.retire("v1/k").await.unwrap_err();
    assert_eq!(
        store.publish("v1/k", bytes(b"one")).await.unwrap(),
        Outcome::Placed
    );
    agree(&store, &ledger, "v1/k").await;
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

#[tokio::test]
async fn the_memory_ledger_survives_a_failed_hold_or_write() {
    let dir = tempdir("publication-step-memory");
    step_failure_contract(&dir.0.join("pub"), &MemoryLedger::shared()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_postgres_ledger_survives_a_failed_hold_or_write() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        crate::publication::no_test_database();
        return;
    };
    let dir = tempdir("publication-step-pg");
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    step_failure_contract(&dir.0.join("pub"), &ledger).await;
}

/// A retirement whose lookup answers a stale cached miss still removes a
/// file the key's directory lists: another pod's bytes do not outlive it.
#[tokio::test]
async fn a_retirement_under_a_stale_miss_removes_the_listed_file() {
    let dir = tempdir("publication-retire-stale");
    let root = dir.0.join("pub");
    let ledger = MemoryLedger::shared();
    let (writer, retirer) = (store_on(&root, &ledger), store_on(&root, &ledger));
    writer.publish("v1/k", bytes(b"body")).await.unwrap();
    retirer.faults().stale_absent.store(1, SeqCst);
    assert!(retirer.retire("v1/k").await.unwrap());
    assert!(!writer.contains("v1/k"));
    assert_eq!(row(&ledger, "v1/k").await, None);

    // No listed file either: nothing to remove.
    retirer.faults().stale_absent.store(1, SeqCst);
    assert!(!retirer.retire("v1/absent").await.unwrap());
}

/// A publication that read the row before a retirement took it finds the row
/// gone under its own hold and starts again: it places its bytes, and file
/// and row agree.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publication_that_read_the_row_before_a_retirement_starts_again() {
    let dir = tempdir("publication-retire-between");
    let ledger = MemoryLedger::shared();
    let store = store_on(&dir.0.join("pub"), &ledger);
    store.publish("v1/k", bytes(b"old")).await.unwrap();
    store.faults().before_file_work.arm();
    let retirement = tokio::spawn({
        let store = store.clone();
        async move { store.retire("v1/k").await }
    });
    store.faults().before_file_work.reached().await;
    // Reads the row and hashes the file, then waits for the retirement's hold.
    let publication = tokio::spawn({
        let store = store.clone();
        async move { store.publish("v1/k", bytes(b"old")).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    store.faults().before_file_work.resume();
    assert!(retirement.await.unwrap().unwrap());
    assert_eq!(publication.await.unwrap().unwrap(), Outcome::Placed);
    assert_eq!(store.read("v1/k").await.unwrap().unwrap(), b"old");
    agree(&store, &ledger, "v1/k").await;
}
