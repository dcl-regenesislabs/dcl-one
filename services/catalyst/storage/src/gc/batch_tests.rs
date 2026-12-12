//! A collection pass over more than [`UNLINK_BATCH`] files, stepped one lock hold at a time: a
//! writer's shared store lock is let go once the pass is trying for the exclusive side, and asked
//! for again once a hold has it, so it is granted when that hold commits. A lock on the pin
//! table, which a hold reads under the store lock, keeps each hold open until that writer has
//! queued. An unlink here takes a millisecond. A hold also ends after [`super::UNLINK_HOLD`], so
//! on a slow disk it unlinks fewer.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::task::JoinHandle;

use super::handoff::{BODY_PIN_WAIT, HandoffPins, PIN_WAIT, Served};
use super::{
    GcOptions, GcReport, STORE_LOCK_KEY, UNLINK_BATCH, collect, exclusive_store_lock_tries,
    lock_store_shared,
};
use crate::Storage;

const COLLECT_NOW: GcOptions = GcOptions {
    dry_run: false,
    min_age: Duration::ZERO,
    allow_empty_reference_set: true,
};

/// How long a gate step may take before the test fails; never a synchronisation.
const STEP: Duration = Duration::from_secs(10);

const ORPHANS: usize = 450;

/// A shared store lock held by its own transaction, granted when the handle resolves.
fn gate(pool: &PgPool) -> JoinHandle<Transaction<'static, Postgres>> {
    let pool = pool.clone();
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await
            .unwrap();
        lock_store_shared(&mut tx).await.unwrap();
        tx
    })
}

/// A lock on the pin table, which every hold reads under the store lock: a hold that takes the
/// store lock meanwhile stays open until this transaction ends.
async fn pause_holds(pool: &PgPool) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("LOCK TABLE ops.blob_handoff_pins IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Requests of `mode` on the store lock in this database, granted or waiting.
async fn on_the_lock(pool: &PgPool, mode: &str, granted: bool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks \
         WHERE locktype = 'advisory' AND granted = $3 AND mode = $1 \
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
           AND classid::bigint = ($2 >> 32) & 4294967295 AND objid::bigint = $2 & 4294967295",
    )
    .bind(mode)
    .bind(STORE_LOCK_KEY)
    .bind(granted)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Polls until `seen` answers true, or `done` finishes (answering false).
async fn until<T, F, Fut>(done: &JoinHandle<T>, what: &str, mut seen: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + STEP;
    loop {
        if seen().await {
            return true;
        }
        if done.is_finished() {
            return false;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Until the pass tries for the exclusive lock (false once it has ended).
async fn until_trying<T>(pool: &PgPool, pass: &JoinHandle<T>) -> bool {
    until(pass, "an exclusive try", || async {
        !exclusive_store_lock_tries(pool).await.is_empty()
    })
    .await
}

/// Until a hold has the exclusive lock.
async fn until_holding<T>(pool: &PgPool, pass: &JoinHandle<T>) -> bool {
    until(pass, "an exclusive hold", || async {
        on_the_lock(pool, "ExclusiveLock", true).await == 1
    })
    .await
}

/// Until `gate` waits on the store lock.
async fn until_queued<T>(pool: &PgPool, gate: &JoinHandle<T>) -> bool {
    until(gate, "a queued writer", || async {
        on_the_lock(pool, "ShareLock", false).await == 1
    })
    .await
}

/// Steps the pass one hold at a time behind `held`, answering the stored count after each hold
/// and the writer's lock when the pass stops trying.
async fn step_holds(
    rig: &Rig,
    pass: &JoinHandle<GcReport>,
    mut held: Transaction<'static, Postgres>,
) -> (Vec<usize>, Transaction<'static, Postgres>) {
    let mut left = Vec::new();
    while until_trying(&rig.pool, pass).await {
        let paused = pause_holds(&rig.pool).await;
        held.commit().await.unwrap();
        assert!(
            until_holding(&rig.pool, pass).await,
            "the pass took no hold"
        );
        let next = gate(&rig.pool);
        // Granted once the hold commits; the pass's next try finds it held.
        assert!(until_queued(&rig.pool, &next).await);
        paused.rollback().await.unwrap();
        held = tokio::time::timeout(STEP, next).await.unwrap().unwrap();
        left.push(stored(&rig.storage, &rig.keys).await);
    }
    (left, held)
}

/// An unlink that takes a millisecond.
fn paced_unlink(path: &std::path::Path) -> std::io::Result<()> {
    std::thread::sleep(Duration::from_millis(1));
    std::fs::remove_file(path)
}

async fn stored(storage: &Storage, keys: &[String]) -> usize {
    let mut n = 0;
    for key in keys {
        n += usize::from(storage.exist(key).await.unwrap());
    }
    n
}

struct Rig {
    pool: PgPool,
    storage: Arc<Storage>,
    dir: std::path::PathBuf,
    /// Every orphan, sorted as the pass batches them.
    keys: Vec<String>,
    bytes: u64,
}

/// `small` unreferenced blobs of a few bytes, plus `large` of 1 MiB.
async fn rig(small: usize, large: &[Bytes]) -> Option<Rig> {
    let pool = crate::db::scratch::isolated_pool(10).await?;
    let dir = std::env::temp_dir().join(format!("gc-batches-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(
        Storage::from_config(&dir)
            .await
            .unwrap()
            .with_unlink(paced_unlink),
    );
    let mut keys = Vec::new();
    let mut bytes = 0;
    let bodies = (0..small)
        .map(|i| Bytes::from(format!("orphan {i} {}", uuid::Uuid::new_v4())))
        .chain(large.iter().cloned());
    for body in bodies {
        let key = dcl_auth::hash_bytes_v1(&body);
        bytes += body.len() as u64;
        storage.store(&key, body).await.unwrap();
        keys.push(key);
    }
    keys.sort();
    Some(Rig {
        pool,
        storage,
        dir,
        keys,
        bytes,
    })
}

fn spawn_collect(rig: &Rig) -> JoinHandle<GcReport> {
    let (pool, storage) = (rig.pool.clone(), rig.storage.clone());
    tokio::spawn(async move { collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap() })
}

/// A pass over 450 orphans unlinks them all in holds of at most [`UNLINK_BATCH`], each one
/// committed before the next is taken, and its report counts every file.
#[tokio::test]
async fn a_pass_over_more_than_one_batch_unlinks_them_all_hold_by_hold() {
    let Some(rig) = rig(ORPHANS, &[]).await else {
        return;
    };
    let held = gate(&rig.pool).await.unwrap();
    let pass = spawn_collect(&rig);
    let (left, held) = step_holds(&rig, &pass, held).await;
    held.commit().await.unwrap();
    let report = tokio::time::timeout(STEP, pass).await.unwrap().unwrap();
    let mut before = ORPHANS;
    for &now in &left {
        assert!(now < before && before - now <= UNLINK_BATCH, "{left:?}");
        before = now;
    }
    assert_eq!(before, 0, "{left:?}");
    assert!(left.len() >= ORPHANS.div_ceil(UNLINK_BATCH));
    assert_eq!(
        (report.scanned, report.candidates, report.removed),
        (ORPHANS, ORPHANS, ORPHANS),
        "{report:?}"
    );
    assert_eq!(report.removed_bytes, rig.bytes);
    assert_eq!(
        (report.failed, report.refreshed, report.references),
        (0, 0, 0)
    );
    let _ = std::fs::remove_dir_all(&rig.dir);
}

/// A stream pin asked for while a writer holds the shared lock and the pass tries for the
/// exclusive one is taken at once, not queued behind the pass; every hold of the pass then
/// re-reads the pins, so the blob the pin names stays although the pass found it an orphan
/// before the pin was taken, and the pass takes every other orphan, hold by hold.
#[tokio::test]
async fn a_stream_pin_is_not_queued_behind_a_pass_and_holds_its_blob_against_it() {
    // A body to stream, whose key the pass reaches after its first batch.
    let small = ORPHANS - 1;
    let Some(rig) = rig(small, &[]).await else {
        return;
    };
    let (large, key) = loop {
        let mut body = uuid::Uuid::new_v4().as_bytes().to_vec();
        body.resize(1024 * 1024, 7);
        let body = Bytes::from(body);
        let key = dcl_auth::hash_bytes_v1(&body);
        if rig.keys.iter().filter(|k| **k < key).count() >= UNLINK_BATCH {
            break (body, key);
        }
    };
    rig.storage.store(&key, large.clone()).await.unwrap();
    let mut keys = rig.keys.clone();
    keys.push(key.clone());
    keys.sort();
    let rank = keys.binary_search(&key).unwrap();

    let held = gate(&rig.pool).await.unwrap();
    let pass = spawn_collect(&rig);
    assert!(until_trying(&rig.pool, &pass).await);
    let pins = HandoffPins::default();
    let opened = rig.storage.open(&key).await.unwrap().unwrap();
    let asked = Instant::now();
    let served = pins
        .body(&rig.pool, &rig.storage, &key, opened, Bytes::new(), None)
        .await;
    let waited = asked.elapsed();
    let Ok(Served::Body(body)) = served else {
        panic!("the pin was not taken");
    };
    // Queued behind the pass it would wait out its budget and fail.
    assert!(waited < BODY_PIN_WAIT, "the pin waited {waited:?}");
    assert_eq!(pins.streaming(), 1);
    assert_eq!(stored(&rig.storage, &keys).await, ORPHANS, "no hold ran");

    let (_, held) = step_holds(&rig, &pass, held).await;
    held.commit().await.unwrap();
    let report = tokio::time::timeout(STEP, pass).await.unwrap().unwrap();
    assert_eq!(
        (report.candidates, report.removed, report.failed),
        (ORPHANS, ORPHANS - 1, 0),
        "{report:?}"
    );
    assert_eq!(report.removed_bytes, rig.bytes);
    assert!(rank >= UNLINK_BATCH);
    assert_eq!(stored(&rig.storage, &keys).await, 1);
    assert!(
        rig.storage.exist(&key).await.unwrap(),
        "the pinned blob stays"
    );

    let mut read = Vec::new();
    let mut chunks = body.into_data_stream();
    while let Some(chunk) = futures::StreamExt::next(&mut chunks).await {
        read.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(read, large, "the whole body");
    assert_eq!(pins.streaming(), 0);
    let _ = std::fs::remove_dir_all(&rig.dir);
}

/// An unlink that takes 20 ms.
fn slow_unlink(path: &std::path::Path) -> std::io::Result<()> {
    std::thread::sleep(Duration::from_millis(20));
    std::fs::remove_file(path)
}

/// On a disk where an unlink takes 20 ms, 100 orphans would hold the lock 2 s in one batch; a
/// hold ends after [`super::UNLINK_HOLD`], so a pin asked for while one is in progress is taken
/// within [`PIN_WAIT`](super::handoff::PIN_WAIT), and the pass still takes every other orphan.
#[tokio::test]
async fn a_pin_asked_for_mid_hold_on_a_slow_disk_waits_one_short_hold() {
    use super::handoff::HANDOFF_WINDOW;
    const SLOW: usize = 100;
    let Some(pool) = crate::db::scratch::isolated_pool(10).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("gc-slow-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(
        Storage::from_config(&dir)
            .await
            .unwrap()
            .with_unlink(slow_unlink),
    );
    let mut keys = Vec::new();
    for i in 0..SLOW {
        let body = Bytes::from(format!("slow {i} {}", uuid::Uuid::new_v4()));
        let key = dcl_auth::hash_bytes_v1(&body);
        storage.store(&key, body).await.unwrap();
        keys.push(key);
    }
    keys.sort();
    let last = keys[SLOW - 1].clone();
    let pass = {
        let (pool, storage) = (pool.clone(), storage.clone());
        tokio::spawn(async move { collect(&pool, &storage, &[], COLLECT_NOW).await.unwrap() })
    };
    // The first hold has the lock.
    let deadline = Instant::now() + STEP;
    loop {
        let holding: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
               AND mode = 'ExclusiveLock' \
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if holding == 1 {
            break;
        }
        assert!(!pass.is_finished() && Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let asked = Instant::now();
    let pinned = HandoffPins::default()
        .pin(&pool, &storage, &last, HANDOFF_WINDOW, false)
        .await;
    let waited = asked.elapsed();
    eprintln!("a pin asked for mid-hold waited {waited:?}");
    assert!(matches!(pinned, Ok(true)), "{pinned:?}");
    assert!(waited < PIN_WAIT, "waited {waited:?}");
    assert!(!pass.is_finished(), "the pass goes on after the pin");

    let report = tokio::time::timeout(STEP, pass).await.unwrap().unwrap();
    assert_eq!(
        (report.candidates, report.removed),
        (SLOW, SLOW - 1),
        "{report:?}"
    );
    assert!(storage.exist(&last).await.unwrap(), "the pinned blob stays");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A writer's reclaim ([`super::unlink_orphans_on`]) on the same slow disk ends its hold as a
/// pass does and answers the rest unsettled: its caller settles them in further holds, and a
/// pin asked for meanwhile is taken within [`PIN_WAIT`].
#[tokio::test]
async fn a_reclaim_on_a_slow_disk_settles_in_short_holds_and_a_pin_gets_in() {
    use super::handoff::HANDOFF_WINDOW;
    use super::{Pins, lock_store_exclusive, scan_scenes, unlink_orphans_on};
    const SLOW: usize = 100;
    let Some(pool) = crate::db::scratch::isolated_pool(10).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("gc-reclaim-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(
        Storage::from_config(&dir)
            .await
            .unwrap()
            .with_unlink(slow_unlink),
    );
    let mut keys = Vec::new();
    for i in 0..SLOW {
        let body = Bytes::from(format!("reclaim {i} {}", uuid::Uuid::new_v4()));
        let key = dcl_auth::hash_bytes_v1(&body);
        storage.store(&key, body).await.unwrap();
        keys.push(key);
    }
    keys.sort();
    let last = keys[SLOW - 1].clone();
    let reclaim = {
        let (pool, storage, keys) = (pool.clone(), storage.clone(), keys.clone());
        tokio::spawn(async move {
            let (mut rest, mut holds) = (keys, 0);
            while !rest.is_empty() {
                let scan = scan_scenes(&pool, &rest).await.unwrap();
                let mut lock = lock_store_exclusive(&pool).await.unwrap();
                let unlinked = unlink_orphans_on(&mut lock, Pins::new(&storage, &[]), &rest, &scan)
                    .await
                    .unwrap();
                lock.commit().await.unwrap();
                assert!(unlinked.failed.is_empty(), "{unlinked:?}");
                assert!(
                    unlinked.unsettled.len() < rest.len(),
                    "every hold settles one"
                );
                rest = unlinked.unsettled;
                holds += 1;
            }
            holds
        })
    };
    // A hold has the lock.
    let deadline = Instant::now() + STEP;
    while on_the_lock(&pool, "ExclusiveLock", true).await != 1 {
        assert!(!reclaim.is_finished() && Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let asked = Instant::now();
    let pinned = HandoffPins::default()
        .pin(&pool, &storage, &last, HANDOFF_WINDOW, false)
        .await;
    let waited = asked.elapsed();
    assert!(matches!(pinned, Ok(true)), "{pinned:?}");
    assert!(waited < PIN_WAIT, "waited {waited:?}");
    assert!(!reclaim.is_finished(), "the reclaim goes on after the pin");

    let holds = tokio::time::timeout(STEP * 3, reclaim)
        .await
        .unwrap()
        .unwrap();
    // 100 unlinks of 20 ms are 2 s; a hold ends after about 250 ms.
    assert!(holds > 2, "{holds} holds");
    assert_eq!(stored(&storage, &keys).await, 1);
    assert!(storage.exist(&last).await.unwrap(), "the pinned blob stays");
    let _ = std::fs::remove_dir_all(&dir);
}
