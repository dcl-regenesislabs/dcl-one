//! Measurements of the pin statements and of one unlink hold, ignored by default:
//! `cargo test -p catalyst-storage --lib gc::handoff::bench -- --ignored --nocapture --test-threads=1`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use bytes::Bytes;
use sqlx::PgPool;

use super::super::{
    GcReport, Pins, lock_store_exclusive, referenced_since, scene_fence, unlink_held,
};
use super::{Entry, SWEEP_BATCH, SWEEP_SQL, StreamTiming, pinned_among, renew, take};
use crate::{Namespace, Storage};

const SIZES: [usize; 5] = [1, 100, 1_000, 10_000, 50_000];
const PASSES: usize = 7;

fn cid(i: usize) -> String {
    format!("bafkreibench{i:048}")
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// p50, p99 and max of `samples`, in ms.
fn spread(samples: &mut [Duration]) -> (f64, f64, f64) {
    samples.sort();
    let at = |percent: usize| samples[(samples.len() - 1) * percent / 100];
    (ms(at(50)), ms(at(99)), ms(samples[samples.len() - 1]))
}

/// `n` live stream-pin rows, analyzed.
async fn load(pool: &PgPool, n: usize) -> Vec<Entry> {
    sqlx::query("TRUNCATE ops.blob_handoff_pins")
        .execute(pool)
        .await
        .unwrap();
    let keys: Vec<String> = (0..n).map(cid).collect();
    sqlx::query(
        "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
         SELECT 'content', k, timezone('UTC', clock_timestamp()) + interval '300 seconds' \
         FROM unnest($1::text[]) k",
    )
    .bind(&keys)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE ops.blob_handoff_pins")
        .execute(pool)
        .await
        .unwrap();
    // Sorted, as the renewal task sends them.
    keys.into_iter().map(|k| (Namespace::Content, k)).collect()
}

/// The collector's two pin reads in a loop: 2,000 keys unlocked, 200 under the exclusive lock.
fn collector(
    pool: &PgPool,
    n: usize,
    stop: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<Vec<Duration>> {
    let pool = pool.clone();
    tokio::spawn(async move {
        let wide: Vec<String> = (0..2_000)
            .map(|i| cid(i * 7 % n.max(1) + i % 2 * n))
            .collect();
        let held: Vec<String> = wide[..200].to_vec();
        let mut holds = Vec::new();
        while !stop.load(Ordering::Relaxed) {
            let mut conn = pool.acquire().await.unwrap();
            pinned_among(&mut conn, &[Namespace::Content], &wide)
                .await
                .unwrap();
            drop(conn);
            let started = Instant::now();
            let mut lock = lock_store_exclusive(&pool).await.unwrap();
            pinned_among(&mut lock, &[Namespace::Content], &held)
                .await
                .unwrap();
            lock.commit().await.unwrap();
            holds.push(started.elapsed());
        }
        holds
    })
}

async fn renewals(pool: &PgPool, keys: &[Entry]) -> Vec<Duration> {
    let timing = StreamTiming::default();
    renew(pool, keys, timing).await.unwrap();
    let mut passes = Vec::new();
    for _ in 0..PASSES {
        let started = Instant::now();
        let renewed = renew(pool, keys, timing).await.unwrap();
        passes.push(started.elapsed());
        assert_eq!(renewed.len(), keys.len());
    }
    passes
}

async fn explain(
    pool: &PgPool,
    sql: &str,
    binds: impl FnOnce(
        sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
    ) -> sqlx::query::Query<'_, sqlx::Postgres, sqlx::postgres::PgArguments>,
) {
    let mut tx = pool.begin().await.unwrap();
    let text = format!("EXPLAIN (ANALYZE, BUFFERS) {sql}");
    let rows = binds(sqlx::query(sqlx::AssertSqlSafe(text)))
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    for row in rows {
        eprintln!("    {}", sqlx::Row::get::<String, _>(&row, 0));
    }
    tx.rollback().await.unwrap();
}

const RENEW_SQL: &str = "UPDATE ops.blob_handoff_pins p \
     SET expires_at = GREATEST(p.expires_at, \
         timezone('UTC', clock_timestamp()) + make_interval(secs => $3)) \
     FROM unnest($1::text[], $2::text[]) AS k (namespace, cid) \
     WHERE p.namespace = k.namespace AND p.cid = k.cid \
       AND p.expires_at > timezone('UTC', clock_timestamp()) + make_interval(secs => $4) \
     RETURNING p.namespace, p.cid";

const PINNED_SQL: &str = "SELECT DISTINCT cid FROM ops.blob_handoff_pins \
     WHERE namespace = ANY($1) AND cid = ANY($2) AND expires_at > timezone('UTC', now())";

async fn table_stats(pool: &PgPool) -> String {
    let (upd, hot, dead, heap, index): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT n_tup_upd, n_tup_hot_upd, n_dead_tup, \
                pg_relation_size('ops.blob_handoff_pins'), \
                pg_indexes_size('ops.blob_handoff_pins') \
         FROM pg_stat_user_tables WHERE relid = 'ops.blob_handoff_pins'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    format!(
        "updates {upd}, hot {hot}, dead {dead}, heap {} KiB, indexes {} KiB",
        heap / 1024,
        index / 1024
    )
}

/// One renewal pass for 1 to 50,000 active keys, alone and beside the collector's pin reads,
/// and the plans of the renewal and of the collector's reads at 10,000 and 50,000 rows.
#[tokio::test]
#[ignore = "measurement"]
async fn renewal_pass_cost() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    eprintln!(
        "| active keys | alone p50 | alone max | with collector p50 | with collector max | alone again p50 | alone again max | collector hold p50 | collector hold max |"
    );
    for n in SIZES {
        let keys = load(&pool, n).await;
        let mut alone = renewals(&pool, &keys).await;
        let stop = Arc::new(AtomicBool::new(false));
        let reads = collector(&pool, n, stop.clone());
        let mut beside = renewals(&pool, &keys).await;
        stop.store(true, Ordering::Relaxed);
        let mut holds = reads.await.unwrap();
        let mut after = renewals(&pool, &keys).await;
        let (a50, _, amax) = spread(&mut alone);
        let (b50, _, bmax) = spread(&mut beside);
        let (c50, _, cmax) = spread(&mut after);
        let (h50, _, hmax) = spread(&mut holds);
        eprintln!(
            "| {n} | {a50:.2} | {amax:.2} | {b50:.2} | {bmax:.2} | {c50:.2} | {cmax:.2} | {h50:.2} ({} holds) | {hmax:.2} |",
            holds.len()
        );
        eprintln!("    after: {}", table_stats(&pool).await);
        if n >= 10_000 {
            let (namespaces, cids): (Vec<&str>, Vec<&str>) =
                keys.iter().map(|(ns, k)| (ns.name(), k.as_str())).unzip();
            eprintln!("  renewal UPDATE, {n} rows, {n} keys:");
            explain(&pool, RENEW_SQL, |q| {
                q.bind(namespaces.clone())
                    .bind(cids.clone())
                    .bind(300.0_f64)
                    .bind(30.0_f64)
            })
            .await;
            let mut few = renewals(&pool, &keys[..100]).await;
            let (f50, _, fmax) = spread(&mut few);
            eprintln!(
                "  renewal of one process's 100 keys among {n} rows: p50 {f50:.2} ms, max {fmax:.2} ms"
            );
            let (namespaces, cids) = (&namespaces[..100], &cids[..100]);
            explain(&pool, RENEW_SQL, |q| {
                q.bind(namespaces.to_vec())
                    .bind(cids.to_vec())
                    .bind(300.0_f64)
                    .bind(30.0_f64)
            })
            .await;
            for width in [200, 2_000] {
                let wanted: Vec<String> = (0..width).map(|i| cid(i * 7 % n + i % 2 * n)).collect();
                eprintln!("  collector pin read, {n} rows, {width} keys:");
                explain(&pool, PINNED_SQL, |q| q.bind(vec!["content"]).bind(wanted)).await;
            }
        }
    }
}

/// `n` rows, `expired_percent` of them expired (spread over the heap), with the expiry index or
/// without; answers the live keys, sorted.
async fn load_mix(
    pool: &PgPool,
    n: usize,
    expired_percent: usize,
    indexed: bool,
    fillfactor: u8,
) -> Vec<Entry> {
    sqlx::query("TRUNCATE ops.blob_handoff_pins")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE ops.blob_handoff_pins SET (fillfactor = {fillfactor})"
    )))
    .execute(pool)
    .await
    .unwrap();
    let index = if indexed {
        "CREATE INDEX IF NOT EXISTS blob_handoff_pins_expires_at_idx ON ops.blob_handoff_pins (expires_at)"
    } else {
        "DROP INDEX IF EXISTS ops.blob_handoff_pins_expires_at_idx"
    };
    sqlx::query(index).execute(pool).await.unwrap();
    let (mut live, mut expired) = (Vec::new(), Vec::new());
    for i in 0..n {
        if i * expired_percent / 100 != (i + 1) * expired_percent / 100 {
            expired.push(cid(i));
        } else {
            live.push(cid(i));
        }
    }
    sqlx::query(
        "INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
         SELECT 'content', k, timezone('UTC', clock_timestamp()) + \
             CASE WHEN e THEN -make_interval(secs => 60 + random() * 3600) \
                  ELSE make_interval(secs => 300) END \
         FROM unnest($1::text[], $2::bool[]) AS u (k, e) ORDER BY k",
    )
    .bind(live.iter().chain(&expired).cloned().collect::<Vec<_>>())
    .bind(
        std::iter::repeat_n(false, live.len())
            .chain(std::iter::repeat_n(true, expired.len()))
            .collect::<Vec<_>>(),
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("ANALYZE ops.blob_handoff_pins")
        .execute(pool)
        .await
        .unwrap();
    live.sort();
    live.into_iter().map(|k| (Namespace::Content, k)).collect()
}

/// Cumulative counters of the table, flushed by the one connection of `solo` first.
async fn counters(solo: &PgPool) -> [i64; 6] {
    sqlx::query("SELECT pg_stat_force_next_flush()")
        .execute(solo)
        .await
        .unwrap();
    let (upd, hot, dead, autovacuums, heap, index): (i64, i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT n_tup_upd, n_tup_hot_upd, n_dead_tup, autovacuum_count, \
                    pg_relation_size('ops.blob_handoff_pins'), \
                    pg_indexes_size('ops.blob_handoff_pins') \
             FROM pg_stat_user_tables WHERE relid = 'ops.blob_handoff_pins'::regclass",
        )
        .fetch_one(solo)
        .await
        .unwrap();
    [upd, hot, dead, autovacuums, heap, index]
}

/// One sweep pass as the job runs it: batches until one comes back short. Answers each batch.
async fn sweep_pass(pool: &PgPool) -> Vec<(u64, Duration)> {
    let mut batches = Vec::new();
    loop {
        let started = Instant::now();
        let deleted = super::sweep(pool).await.unwrap();
        batches.push((deleted, started.elapsed()));
        if deleted < SWEEP_BATCH.unsigned_abs() {
            return batches;
        }
    }
}

/// The expired-pin sweep with and without `blob_handoff_pins_expires_at_idx`, at 10,000 and
/// 50,000 rows and three expired shares: the renewal passes' HOT share and table growth first,
/// then the sweep's plan, one pass alone, and one pass beside renewals and the collector's reads.
#[tokio::test]
#[ignore = "measurement"]
async fn sweep_without_expiry_index() {
    const RENEWALS: usize = 10;
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let solo = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let timing = StreamTiming::default();
    for n in [10_000, 50_000] {
        for expired_percent in [10, 50, 100] {
            for (indexed, fillfactor) in [(true, 100), (false, 100), (false, 70), (false, 50)] {
                let live = load_mix(&pool, n, expired_percent, indexed, fillfactor).await;
                let label = format!(
                    "{n} rows, {expired_percent}% expired, {}, fillfactor {fillfactor}",
                    if indexed { "indexed" } else { "no index" }
                );
                let before = counters(&solo).await;
                let mut passes = Vec::new();
                if !live.is_empty() {
                    for _ in 0..RENEWALS {
                        let started = Instant::now();
                        renew(&solo, &live, timing).await.unwrap();
                        passes.push(started.elapsed());
                    }
                }
                let after = counters(&solo).await;
                let (upd, hot) = (after[0] - before[0], after[1] - before[1]);
                let renewal_p50 = if passes.is_empty() {
                    0.0
                } else {
                    spread(&mut passes).0
                };
                eprintln!(
                    "{label}: {RENEWALS} renewals of {} keys p50 {renewal_p50:.1} ms; updates {upd}, hot {hot} ({}%), dead {}, autovacuums {}, heap {} KiB, indexes {} KiB",
                    live.len(),
                    if upd > 0 { hot * 100 / upd } else { 0 },
                    after[2],
                    after[3] - before[3],
                    after[4] / 1024,
                    after[5] / 1024,
                );
                eprintln!("  sweep batch plan:");
                explain(&pool, SWEEP_SQL, |q| q.bind(SWEEP_BATCH)).await;

                let alone = sweep_pass(&pool).await;
                let deleted: u64 = alone.iter().map(|(d, _)| d).sum();
                let total: Duration = alone.iter().map(|(_, t)| *t).sum();
                let worst = alone.iter().map(|(_, t)| *t).max().unwrap_or_default();
                eprintln!(
                    "  sweep pass alone: {deleted} deleted in {} batches, {:.1} ms (worst batch {:.1} ms)",
                    alone.len(),
                    ms(total),
                    ms(worst)
                );

                // The same expired rows again, then a pass beside renewals and collector reads.
                let _ = load_mix(&pool, n, expired_percent, indexed, fillfactor).await;
                let stop = Arc::new(AtomicBool::new(false));
                let reads = collector(&pool, n, stop.clone());
                let renewing = {
                    let (pool, live, stop) = (pool.clone(), live.clone(), stop.clone());
                    tokio::spawn(async move {
                        let mut passes = Vec::new();
                        while !stop.load(Ordering::Relaxed) && !live.is_empty() {
                            let started = Instant::now();
                            renew(&pool, &live, timing).await.unwrap();
                            passes.push(started.elapsed());
                        }
                        passes
                    })
                };
                tokio::time::sleep(Duration::from_millis(200)).await;
                let beside = sweep_pass(&pool).await;
                stop.store(true, Ordering::Relaxed);
                let mut holds = reads.await.unwrap();
                let mut renewed = renewing.await.unwrap();
                let total: Duration = beside.iter().map(|(_, t)| *t).sum();
                let worst = beside.iter().map(|(_, t)| *t).max().unwrap_or_default();
                let (h50, _, hmax) = spread(&mut holds);
                let (r50, rmax) = if renewed.is_empty() {
                    (0.0, 0.0)
                } else {
                    let (p50, _, max) = spread(&mut renewed);
                    (p50, max)
                };
                eprintln!(
                    "  sweep pass beside renewals and collector: {} batches, {:.1} ms (worst batch {:.1} ms); renewal p50 {r50:.1} max {rmax:.1} ms ({} passes); collector hold p50 {h50:.2} max {hmax:.2} ms",
                    beside.len(),
                    ms(total),
                    ms(worst),
                    renewed.len()
                );
            }
        }
    }
}

/// The pin transaction (shared lock, existence check, upsert, commit) over distinct stored keys,
/// alone and with 8 takers at once.
#[tokio::test]
#[ignore = "measurement"]
async fn pin_take_latency() {
    const TAKES: usize = 4_000;
    let Some(pool) = crate::db::scratch::isolated_pool(12).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("pin-bench-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    let mut keys = Vec::new();
    for i in 0..TAKES * 2 {
        let body = Bytes::from(format!("pin bench {i} {}", uuid::Uuid::new_v4()));
        let key = dcl_auth::hash_bytes_v1(&body);
        storage.store(&key, body).await.unwrap();
        keys.push(key);
    }
    let lifetime = Duration::from_secs(300);
    let wait = Some(Duration::from_secs(5));
    let mut alone = Vec::new();
    for key in &keys[..TAKES] {
        let started = Instant::now();
        assert!(take(&pool, &storage, key, lifetime, wait).await.unwrap());
        alone.push(started.elapsed());
    }
    let started = Instant::now();
    let tasks: Vec<_> = keys[TAKES..]
        .chunks(TAKES / 8)
        .map(|chunk| {
            let (pool, storage, chunk) = (pool.clone(), storage.clone(), chunk.to_vec());
            tokio::spawn(async move {
                let mut taken = Vec::new();
                for key in &chunk {
                    let started = Instant::now();
                    assert!(take(&pool, &storage, key, lifetime, wait).await.unwrap());
                    taken.push(started.elapsed());
                }
                taken
            })
        })
        .collect();
    let mut concurrent = Vec::new();
    for task in tasks {
        concurrent.extend(task.await.unwrap());
    }
    let wall = started.elapsed();
    let mut again = Vec::new();
    for key in &keys[..TAKES] {
        let started = Instant::now();
        assert!(take(&pool, &storage, key, lifetime, wait).await.unwrap());
        again.push(started.elapsed());
    }
    eprintln!("| takes | takers | p50 ms | p99 ms | max ms |");
    for (label, samples) in [
        ("new rows", &mut alone),
        ("existing rows", &mut again),
        ("new rows, 8 at once", &mut concurrent),
    ] {
        let (p50, p99, max) = spread(samples);
        eprintln!(
            "| {} {label} | | {p50:.3} | {p99:.3} | {max:.3} |",
            samples.len()
        );
    }
    eprintln!(
        "8 takers: {:.0} takes/s over {:.2} s",
        f64::from(u32::try_from(TAKES).unwrap()) / wall.as_secs_f64(),
        wall.as_secs_f64()
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// How long one hold of [`super::super::UNLINK_BATCH`] unlinks keeps the exclusive lock on local
/// disk: the whole of `unlink_held`, and its parts (lock, re-check, per-file metadata and unlink,
/// commit) measured the same way on other files.
#[tokio::test]
#[ignore = "measurement"]
async fn unlink_hold_on_local_disk() {
    const HOLDS: usize = 60;
    let batch = super::super::UNLINK_BATCH;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!("hold-bench-{}", uuid::Uuid::new_v4().simple()));
    let storage = Storage::from_config(&dir).await.unwrap();
    let pins = Pins::new(&storage, &[]);
    let store = async |n: usize, size: usize| {
        let mut keys = Vec::new();
        for _ in 0..n {
            let mut body = uuid::Uuid::new_v4().as_bytes().to_vec();
            body.resize(size, 7);
            let body = Bytes::from(body);
            let key = dcl_auth::hash_bytes_v1(&body);
            storage.store(&key, body).await.unwrap();
            keys.push(key);
        }
        keys.sort();
        keys
    };
    eprintln!("| file size | whole hold p50 ms | p99 | max | per file ms |");
    for size in [1024, 1024 * 1024] {
        let keys = store(batch * HOLDS, size).await;
        let mut holds = Vec::new();
        for held in keys.chunks(batch) {
            let fence = scene_fence(&pool).await.unwrap();
            let mut report = GcReport::default();
            let started = Instant::now();
            let settled = unlink_held(
                &pool,
                pins,
                held,
                fence,
                Duration::ZERO,
                Duration::MAX,
                &mut report,
            )
            .await
            .unwrap();
            assert_eq!(settled, batch);
            holds.push(started.elapsed());
            assert_eq!(report.removed, batch);
        }
        let (p50, p99, max) = spread(&mut holds);
        eprintln!(
            "| {} KiB | {p50:.2} | {p99:.2} | {max:.2} | {:.4} |",
            size / 1024,
            p50 / f64::from(u32::try_from(batch).unwrap())
        );
    }

    let keys = store(batch * HOLDS, 1024).await;
    let (mut lock_t, mut check_t, mut meta_t, mut unlink_t, mut commit_t) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for held in keys.chunks(batch) {
        let fence = scene_fence(&pool).await.unwrap();
        let t = Instant::now();
        let mut lock = lock_store_exclusive(&pool).await.unwrap();
        lock_t.push(t.elapsed());
        let t = Instant::now();
        let referenced = referenced_since(&mut lock, pins, held, fence)
            .await
            .unwrap();
        check_t.push(t.elapsed());
        assert!(referenced.is_empty());
        let (mut meta, mut unlink) = (Duration::ZERO, Duration::ZERO);
        for id in held {
            let t = Instant::now();
            let found = storage.stored_metadata(id).await.unwrap().unwrap();
            assert!(found.modified().unwrap() <= SystemTime::now());
            meta += t.elapsed();
            let t = Instant::now();
            storage.delete_strict(id).await.unwrap();
            unlink += t.elapsed();
        }
        meta_t.push(meta);
        unlink_t.push(unlink);
        let t = Instant::now();
        lock.commit().await.unwrap();
        commit_t.push(t.elapsed());
    }
    eprintln!("| part of a 200-file hold | p50 ms | p99 | max |");
    for (label, samples) in [
        ("exclusive lock", &mut lock_t),
        ("reference and pin re-check", &mut check_t),
        ("200 x open + fstat", &mut meta_t),
        ("200 x unlink", &mut unlink_t),
        ("commit", &mut commit_t),
    ] {
        let (p50, p99, max) = spread(samples);
        eprintln!("| {label} | {p50:.3} | {p99:.3} | {max:.3} |");
    }
    let _ = std::fs::remove_dir_all(dir);
}
