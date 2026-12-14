//! The deleter drain against the whole-table repair (T1), rows written
//! around a drain (T2), the queue's triggers (T3), the chain read's plan (T4)
//! and the jobs that run it (T5). Each test owns a database: the queue is the
//! whole table's. The tests insert rows directly, without the pointer locks
//! every writer takes: they stand in for a writer that skips them.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;

use super::*;
use crate::shared::casts::{ApproxF64, f64_to_i64, to_usize};
use crate::sync::{LiveDeploymentRepository, SyncStatus};
use crate::sync_test_support::unique;

/// A database of its own holding the schema, with the admin pool that drops it.
struct Db {
    admin: PgPool,
    pool: PgPool,
    name: String,
}

impl Db {
    async fn new() -> Option<Self> {
        let base_url = std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
        let opts: sqlx::postgres::PgConnectOptions = base_url.parse().unwrap();
        let admin = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("catalyst_test_drain_{}", &unique()[..12]);
        crate::db::scratch::create_database_with_schema(&admin, &name).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .connect_with(opts.database(&name))
            .await
            .unwrap();
        Some(Self { admin, pool, name })
    }

    async fn drop(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await
        .unwrap();
    }
}

/// One deployment row of a fixture; `deleter` names an earlier row of the
/// fixture (by index) that supersedes it once loaded.
#[derive(Clone, Debug)]
struct Row {
    entity_type: &'static str,
    entity_id: String,
    ts: f64,
    pointers: Vec<String>,
    deleter: Option<usize>,
    local_tombstone: bool,
}

fn row(entity_type: &'static str, entity_id: &str, ts: f64, pointers: &[&str]) -> Row {
    Row {
        entity_type,
        entity_id: entity_id.to_owned(),
        ts,
        pointers: pointers.iter().map(|p| (*p).to_owned()).collect(),
        deleter: None,
        local_tombstone: false,
    }
}

/// Inserts `rows` active in ONE statement (as a flush does, so each is
/// queued), then sets the deleters the fixture names, the local tombstones,
/// and `owners`: which row each pointer's `active_pointers` entry names (a
/// writer that skipped the pointer locks could leave either).
async fn load(pool: &PgPool, rows: &[Row], owners: &[(String, usize)]) {
    let types: Vec<&str> = rows.iter().map(|r| r.entity_type).collect();
    let ids: Vec<&str> = rows.iter().map(|r| r.entity_id.as_str()).collect();
    let ts: Vec<f64> = rows.iter().map(|r| r.ts).collect();
    let pointers: Vec<String> = rows.iter().map(|r| r.pointers.join("|")).collect();
    let deleters: Vec<Option<&str>> = rows
        .iter()
        .map(|r| r.deleter.map(|i| rows[i].entity_id.as_str()))
        .collect();
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
             entity_timestamp, entity_pointers, local_timestamp, auth_chain)
         SELECT '0xabc', 'v3', t.ty, t.id, to_timestamp(t.ts / 1000.0),
                string_to_array(t.p, '|'), timezone('UTC', now()), '[]'
         FROM unnest($1::text[], $2::text[], $3::float8[], $4::text[]) AS t(ty, id, ts, p)",
    )
    .bind(&types)
    .bind(&ids)
    .bind(&ts)
    .bind(&pointers)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE content.deployments o SET deleter_deployment = d.id
         FROM unnest($1::text[], $2::text[]) AS t(older, newer)
         JOIN content.deployments d ON d.entity_id = t.newer
         WHERE o.entity_id = t.older",
    )
    .bind(&ids)
    .bind(&deleters)
    .execute(pool)
    .await
    .unwrap();
    let tombstones: Vec<&str> = rows
        .iter()
        .filter(|r| r.local_tombstone)
        .map(|r| r.entity_id.as_str())
        .collect();
    sqlx::query(
        "INSERT INTO content.local_entities (entity_id, signer, tombstoned_at)
         SELECT e, '0xabc', timezone('UTC', now()) FROM unnest($1::text[]) AS e",
    )
    .bind(&tombstones)
    .execute(pool)
    .await
    .unwrap();
    let pointer: Vec<&str> = owners.iter().map(|(p, _)| p.as_str()).collect();
    let owner: Vec<&str> = owners
        .iter()
        .map(|(_, i)| rows[*i].entity_id.as_str())
        .collect();
    let owner_type: Vec<&str> = owners.iter().map(|(_, i)| rows[*i].entity_type).collect();
    sqlx::query(
        "INSERT INTO content.active_pointers (pointer, entity_id, entity_type)
         SELECT * FROM unnest($1::text[], $2::text[], $3::text[])",
    )
    .bind(&pointer)
    .bind(&owner)
    .bind(&owner_type)
    .execute(pool)
    .await
    .unwrap();
}

type Outcome = (Vec<(String, Option<String>)>, Vec<(String, String)>);

/// Every row's deleter, by entity id, and every pointer's owner.
async fn outcome(pool: &PgPool) -> Outcome {
    let deleters = sqlx::query_as(
        "SELECT o.entity_id, d.entity_id FROM content.deployments o
         LEFT JOIN content.deployments d ON d.id = o.deleter_deployment ORDER BY o.entity_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let owners = sqlx::query_as(
        "SELECT pointer::text, entity_id FROM content.active_pointers ORDER BY pointer",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (deleters, owners)
}

async fn queued(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM content.deleter_pending")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn id_of(pool: &PgPool, entity_id: &str) -> i32 {
    sqlx::query_scalar("SELECT id FROM content.deployments WHERE entity_id = $1")
        .bind(entity_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The queue entries of `ids` as they stand now (row id, entry version), in
/// the order given: what a chunk reading them now would hold.
async fn entries(pool: &PgPool, ids: &[i32]) -> Vec<(i32, String)> {
    sqlx::query_as(
        "SELECT q.deployment, q.xmin::text
         FROM unnest($1::int4[]) WITH ORDINALITY AS r(id, n)
         JOIN content.deleter_pending q ON q.deployment = r.id
         ORDER BY r.n",
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// When the queue entry of `id` was queued, as text (`None` once it is gone).
async fn queued_at(pool: &PgPool, id: i32) -> Option<String> {
    sqlx::query_scalar("SELECT queued_at::text FROM content.deleter_pending WHERE deployment = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

fn ids_of(entries: &[(i32, String)]) -> Vec<i32> {
    entries.iter().map(|(id, _)| *id).collect()
}

async fn deleter_of(pool: &PgPool, entity_id: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT d.entity_id FROM content.deployments o
         LEFT JOIN content.deployments d ON d.id = o.deleter_deployment
         WHERE o.entity_id = $1",
    )
    .bind(entity_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn property(pool: &PgPool, key: &str) -> Option<i32> {
    sqlx::query_scalar::<_, String>("SELECT value FROM content.system_properties WHERE key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
        .and_then(|v| v.parse().ok())
}

/// Steps until the drain has nothing left to do.
async fn drain_all(drain: &DeleterDrain, older_rows: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    for _ in 0..100_000 {
        let step = drain.step(older_rows).await.unwrap();
        steps.push(step);
        if matches!(step, Step::Idle | Step::OlderDone { .. }) {
            return steps;
        }
    }
    panic!("the drain never ran out of work");
}

/// A small deterministic generator (xorshift64*), so a failing fixture can
/// be rebuilt from its seed.
struct Gen(u64);

impl Gen {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let x = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32;
        u32::try_from(x % u64::from(n)).unwrap()
    }

    /// A timestamp from `n` whole seconds: few values, so ties are common.
    fn ts(&mut self, n: u32) -> f64 {
        1_000.0 * f64::from(self.below(n))
    }

    fn index(&mut self, n: usize) -> usize {
        to_usize(u64::from(self.below(u32::try_from(n).unwrap())))
    }
}

fn rectangle(x: u32, y: u32, w: u32, h: u32) -> Vec<String> {
    (0..w)
        .flat_map(|dx| (0..h).map(move |dy| format!("{},{}", x + dx, y + dy)))
        .collect()
}

/// A fixture with many chains left active at once: multi-parcel scenes on a
/// 10x10 grid (some repeating a pointer in their own array), timestamps from
/// a small set so ties are broken by lower(entity_id) (mixed-case ids),
/// unpublished local scenes as chain links, profiles on a few addresses, two
/// wearables on a scene's pointer string, some rows superseded after their
/// insert (still queued), and a random owner per pointer. Plus the case a
/// drain must not filter by `deleter_deployment IS NULL` (C5): a queued row
/// already superseded whose pointer holds two active rows never queued.
/// Returns the rows, the owners, and the rows whose entries are removed.
fn fixture(seed: u64) -> (Vec<Row>, Vec<(String, usize)>, Vec<String>) {
    let mut g = Gen(seed | 1);
    let mut rows = Vec::new();
    for i in 0..240 {
        let mut pointers = rectangle(g.below(10), g.below(10), 1 + g.below(3), 1 + g.below(2));
        if g.below(10) == 0 {
            pointers.push(pointers[0].clone());
        }
        let entity_id = if g.below(2) == 0 {
            format!("bafyScene{i:03}")
        } else {
            format!("bafyscene{i:03}")
        };
        let mut r = Row {
            entity_type: "scene",
            entity_id,
            ts: g.ts(40),
            pointers,
            deleter: None,
            local_tombstone: g.below(12) == 0,
        };
        if i > 0 && g.below(6) == 0 {
            r.deleter = Some(g.index(i));
        }
        rows.push(r);
    }
    for i in 0..120 {
        let address = format!("0xaddr{:02}", g.below(25));
        let mut r = row(
            "profile",
            &format!("bafyprofile{i:03}"),
            g.ts(30),
            &[&address],
        );
        if i > 0 && g.below(8) == 0 {
            r.deleter = Some(240 + g.index(i));
        }
        rows.push(r);
    }
    rows.push(row("wearable", "bafywearable", 5_000.0, &["3,3"]));
    rows.push(row("wearable", "bafywearable2", 6_000.0, &["3,3"]));
    let c5 = rows.len();
    rows.push(row("scene", "bafyc5y", 1_000.0, &["50,50"]));
    rows.push(row("scene", "bafyc5z", 2_000.0, &["50,50"]));
    let mut x = row("scene", "bafyc5x", 1_500.0, &["50,50"]);
    x.deleter = Some(c5 + 1);
    rows.push(x);
    let never_queued = vec!["bafyc5y".to_owned(), "bafyc5z".to_owned()];

    let mut owners: std::collections::BTreeMap<String, usize> = Default::default();
    for (i, r) in rows.iter().enumerate() {
        if r.deleter.is_none() {
            for p in &r.pointers {
                if !owners.contains_key(p) || g.below(2) == 0 {
                    owners.insert(p.clone(), i);
                }
            }
        }
    }
    (rows, owners.into_iter().collect(), never_queued)
}

/// The fixture on a new database, as the queue leaves it: every row queued
/// but the C5 partners.
async fn fixture_db(seed: u64) -> Option<Db> {
    let db = Db::new().await?;
    let (rows, owners, never_queued) = fixture(seed);
    load(&db.pool, &rows, &owners).await;
    sqlx::query(
        "DELETE FROM content.deleter_pending q USING content.deployments d
         WHERE d.id = q.deployment AND d.entity_id = ANY($1)",
    )
    .bind(&never_queued)
    .execute(&db.pool)
    .await
    .unwrap();
    Some(db)
}

/// T1. The drain leaves every deleter and every pointer owner exactly as the
/// whole-table repair does: in one chunk, in chunks of one, one row at a
/// time in reverse order, at the production caps, and through the repair of
/// older rows instead of the queue.
#[tokio::test]
async fn the_drain_agrees_with_the_whole_table_repair() {
    for seed in [7, 1_234_567] {
        let Some(oracle) = fixture_db(seed).await else {
            return;
        };
        LiveDeploymentRepository::new(oracle.pool.clone(), Arc::new(SyncStatus::default()))
            .resolve_deleter_deployments()
            .await
            .unwrap();
        let expected = outcome(&oracle.pool).await;
        oracle.drop().await;
        let superseded = expected.0.iter().filter(|(_, d)| d.is_some()).count();
        assert!(
            superseded > 150,
            "the fixture leaves few chains to resolve: {superseded}"
        );
        assert_eq!(
            expected.0.iter().find(|(e, _)| e == "bafyc5y"),
            Some(&("bafyc5y".to_owned(), Some("bafyc5x".to_owned())))
        );

        for variant in [
            "one chunk",
            "chunks of one",
            "reverse",
            "production caps",
            "older rows",
        ] {
            let db = fixture_db(seed).await.unwrap();
            let drain = DeleterDrain::new(db.pool.clone());
            match variant {
                "one chunk" => {
                    drain_all(&drain.with_caps(100_000, 1_000_000), false).await;
                }
                "chunks of one" => {
                    drain_all(&drain.with_caps(1, 1_000_000), false).await;
                }
                "reverse" => {
                    let entries: Vec<(i32, String)> = sqlx::query_as(
                        "SELECT deployment, xmin::text FROM content.deleter_pending
                         ORDER BY deployment DESC",
                    )
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
                    for entry in entries {
                        drain.resolve_queued(&[entry]).await.unwrap();
                    }
                }
                "production caps" => {
                    drain_all(&drain, false).await;
                }
                _ => {
                    // A database that held these rows before the queue existed.
                    sqlx::query("DELETE FROM content.deleter_pending")
                        .execute(&db.pool)
                        .await
                        .unwrap();
                    sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
                        .bind(DELETER_REPAIR_KEY)
                        .execute(&db.pool)
                        .await
                        .unwrap();
                    let steps = drain_all(&drain.with_caps(7, 1_000_000), true).await;
                    assert_eq!(steps.last(), Some(&Step::OlderDone { recorded: true }));
                    assert!(repair_done(&db.pool).await.unwrap());
                }
            }
            assert_eq!(outcome(&db.pool).await, expected, "seed {seed}, {variant}");
            assert_eq!(queued(&db.pool).await, 0, "seed {seed}, {variant}");
            db.drop().await;
        }
    }
}

async fn insert_uncommitted(
    pool: &PgPool,
    entity_id: &str,
    ts: f64,
    pointer: &str,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
             entity_timestamp, entity_pointers, local_timestamp, auth_chain)
         VALUES ('0xabc', 'v3', 'scene', $1, to_timestamp($2 / 1000.0), ARRAY[$3],
                 timezone('UTC', now()), '[]')",
    )
    .bind(entity_id)
    .bind(ts)
    .bind(pointer)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx
}

/// T2. Two transactions commit rows on one pointer without the pointer
/// locks, in both orders, with a drain between the commits: the entry not yet
/// visible stays queued, and the next drain resolves the pair.
#[tokio::test]
async fn a_pair_committed_around_a_drain_is_resolved_by_the_next_one() {
    for first_is_newer in [false, true] {
        let Some(db) = Db::new().await else {
            return;
        };
        let (first_ts, second_ts) = if first_is_newer {
            (2_000.0, 1_000.0)
        } else {
            (1_000.0, 2_000.0)
        };
        let drain = DeleterDrain::new(db.pool.clone());
        let slow = insert_uncommitted(&db.pool, "bafyfirst", first_ts, "0,0").await;
        load(
            &db.pool,
            &[row("scene", "bafysecond", second_ts, &["0,0"])],
            &[],
        )
        .await;

        assert!(matches!(drain.step(false).await.unwrap(), Step::Queued(c) if c.superseded == 0));
        assert_eq!(drain.step(false).await.unwrap(), Step::Idle);
        slow.commit().await.unwrap();
        assert_eq!(
            queued(&db.pool).await,
            1,
            "the slow writer's entry is still queued"
        );

        let Step::Queued(chunk) = drain.step(false).await.unwrap() else {
            panic!("the slow writer's entry was not drained");
        };
        assert_eq!(chunk.superseded, 1);
        let (older, newer) = if first_is_newer {
            ("bafysecond", "bafyfirst")
        } else {
            ("bafyfirst", "bafysecond")
        };
        assert_eq!(deleter_of(&db.pool, older).await.as_deref(), Some(newer));
        assert_eq!(deleter_of(&db.pool, newer).await, None);
        db.drop().await;
    }
}

/// T2. Entries a chunk reads before a commit are resolved after it from a
/// newer snapshot, which sees the committed row too; and a chunk deletes
/// only the entries it read, so an entry committed after its chain read is
/// left for the next chunk.
#[tokio::test]
async fn a_chunk_deletes_only_the_entries_it_read() {
    let Some(db) = Db::new().await else {
        return;
    };
    let drain = DeleterDrain::new(db.pool.clone());

    // Read before the commit, resolved after it.
    let slow = insert_uncommitted(&db.pool, "bafya", 1_000.0, "0,0").await;
    load(&db.pool, &[row("scene", "bafyb", 2_000.0, &["0,0"])], &[]).await;
    let read = drain.pick_queued().await.unwrap();
    assert_eq!(ids_of(&read), vec![id_of(&db.pool, "bafyb").await]);
    slow.commit().await.unwrap();
    let chunk = drain.resolve_queued(&read).await.unwrap();
    assert_eq!(chunk.superseded, 1);
    assert_eq!(
        deleter_of(&db.pool, "bafya").await.as_deref(),
        Some("bafyb")
    );
    assert_eq!(queued(&db.pool).await, 1, "bafya's own entry is left");
    drain_all(&drain, false).await;

    // Committed after the chain read, before the delete.
    let slow = insert_uncommitted(&db.pool, "bafyc", 3_000.0, "0,0").await;
    load(&db.pool, &[row("scene", "bafyd", 4_000.0, &["1,1"])], &[]).await;
    let read = drain.pick_queued().await.unwrap();
    assert_eq!(ids_of(&read), vec![id_of(&db.pool, "bafyd").await]);
    assert_eq!(drain.chain_read(&ids_of(&read)).await.unwrap(), (0, 1, 0));
    slow.commit().await.unwrap();
    drain.dequeue(&read).await.unwrap();
    assert_eq!(queued(&db.pool).await, 1, "bafyc's entry is left");
    drain_all(&drain, false).await;
    assert_eq!(
        deleter_of(&db.pool, "bafyb").await.as_deref(),
        Some("bafyc")
    );
    assert_eq!(deleter_of(&db.pool, "bafyc").await, None);
    assert_eq!(queued(&db.pool).await, 0);
    db.drop().await;
}

/// T2. A superseded row still succeeds the rows older than it: two scenes
/// left active on 0,0 (inserted directly, as a writer skipping the pointer
/// locks would), the newer one superseded on 0,1 (by
/// a later flush, or by an earlier chunk) before the older one's entry is
/// drained. A chain of active rows alone finds no successor on 0,0 and
/// leaves the older scene active, holding a parcel a newer scene took.
#[tokio::test]
async fn a_row_superseded_first_still_supersedes_the_older_row() {
    for superseded_by in ["a flush", "an earlier chunk"] {
        let Some(db) = Db::new().await else {
            return;
        };
        load(
            &db.pool,
            &[
                row("scene", "bafyolder", 1_000.0, &["0,0"]),
                row("scene", "bafynewer", 2_000.0, &["0,0", "0,1"]),
                row("scene", "bafylater", 3_000.0, &["0,1"]),
            ],
            &[],
        )
        .await;
        let drain = DeleterDrain::new(db.pool.clone());
        if superseded_by == "a flush" {
            sqlx::query(
                "UPDATE content.deployments SET deleter_deployment =
                     (SELECT id FROM content.deployments WHERE entity_id = 'bafylater')
                 WHERE entity_id = 'bafynewer'",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            sqlx::query("DELETE FROM content.deleter_pending WHERE deployment <> $1")
                .bind(id_of(&db.pool, "bafyolder").await)
                .execute(&db.pool)
                .await
                .unwrap();
        } else {
            let later = id_of(&db.pool, "bafylater").await;
            let chunk = drain
                .resolve_queued(&entries(&db.pool, &[later]).await)
                .await
                .unwrap();
            assert_eq!(chunk.superseded, 1);
            // 0,1, then the other pointer of the row active beside it there.
            assert_eq!((chunk.dirty_keys, chunk.extra_keys), (1, 1));
            assert_eq!(deleter_of(&db.pool, "bafyolder").await, None);
        }
        assert_eq!(
            deleter_of(&db.pool, "bafynewer").await.as_deref(),
            Some("bafylater")
        );
        drain_all(&drain, false).await;
        assert_eq!(
            deleter_of(&db.pool, "bafyolder").await.as_deref(),
            Some("bafynewer"),
            "superseded by {superseded_by}"
        );
        assert_eq!(queued(&db.pool).await, 0);
        db.drop().await;
    }
}

/// T2. Two rows on one pointer with one timestamp, the oldest the
/// chunk holds: the tie is ordered by lower(entity_id), and both rows stay in
/// the chain read's window (it keeps the rows at the oldest active row's
/// timestamp, not only those after it).
#[tokio::test]
async fn a_tie_at_the_oldest_timestamp_is_ordered_by_entity_id() {
    let Some(db) = Db::new().await else {
        return;
    };
    load(
        &db.pool,
        &[
            row("scene", "bafyB", 1_000.0, &["0,0"]),
            row("scene", "bafya", 1_000.0, &["0,0"]),
            row("scene", "bafyz", 2_000.0, &["5,5"]),
        ],
        &[],
    )
    .await;
    let drain = DeleterDrain::new(db.pool.clone());
    let Step::Queued(chunk) = drain.step(false).await.unwrap() else {
        panic!("the queue was not drained");
    };
    assert_eq!(chunk.superseded, 1);
    assert_eq!(
        deleter_of(&db.pool, "bafya").await.as_deref(),
        Some("bafyB")
    );
    assert_eq!(deleter_of(&db.pool, "bafyB").await, None);
    assert_eq!(deleter_of(&db.pool, "bafyz").await, None);
    db.drop().await;
}

/// T2. A deleter set while the drain's apply waits for the row (a flush's
/// own) is kept: the drain sets one only on a row still active.
#[tokio::test]
async fn the_drain_keeps_a_deleter_set_while_it_waited() {
    let Some(db) = Db::new().await else {
        return;
    };
    load(
        &db.pool,
        &[
            row("scene", "bafyold", 1_000.0, &["0,0"]),
            row("scene", "bafynew", 3_000.0, &["0,0"]),
            row("scene", "bafyelsewhere", 2_000.0, &["9,9"]),
        ],
        &[],
    )
    .await;
    let mut flush = db.pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE content.deployments SET deleter_deployment =
             (SELECT id FROM content.deployments WHERE entity_id = 'bafyelsewhere')
         WHERE entity_id = 'bafyold'",
    )
    .execute(&mut *flush)
    .await
    .unwrap();
    let drain = DeleterDrain::new(db.pool.clone());
    let step = tokio::spawn(async move { drain.step(false).await });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the drain never waited for the row"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    flush.commit().await.unwrap();
    step.await.unwrap().unwrap();
    assert_eq!(
        deleter_of(&db.pool, "bafyold").await.as_deref(),
        Some("bafyelsewhere")
    );
    db.drop().await;
}

/// T3. A multi-row insert queues every active row it inserts, through one
/// statement-level trigger call over its transition table, and no row it
/// inserts superseded; the local deploy function queues its row.
#[tokio::test]
async fn every_inserted_row_is_queued() {
    let Some(db) = Db::new().await else {
        return;
    };
    let (statement_level, transition): (bool, Option<String>) = sqlx::query_as(
        "SELECT (tgtype & 1) = 0, tgnewtable::text FROM pg_trigger
         WHERE tgname = 'deployments_deleter_pending_insert'
           AND tgrelid = 'content.deployments'::regclass",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        statement_level,
        "one trigger call per statement, not per row"
    );
    assert_eq!(transition.as_deref(), Some("new_rows"));

    let rows: Vec<Row> = (0..500)
        .map(|i| {
            row(
                "profile",
                &format!("bafyp{i}"),
                1_000.0,
                &[&format!("0x{i:040x}")],
            )
        })
        .collect();
    load(&db.pool, &rows, &[]).await;
    assert_eq!(queued(&db.pool).await, 500);

    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
             entity_timestamp, entity_pointers, local_timestamp, auth_chain, deleter_deployment)
         VALUES ('0xabc', 'v3', 'profile', 'bafysuperseded', to_timestamp(1), ARRAY['0xp'],
                 timezone('UTC', now()), '[]', (SELECT min(id) FROM content.deployments))",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        queued(&db.pool).await,
        501,
        "a row inserted superseded is queued too: it may supersede an older row"
    );

    let call = crate::write_deployer::deploy_function_call(
        &crate::write_deployer::deploy_function_name(false),
    );
    let deployed: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT dep_id FROM ({call}) d"
    )))
    .bind("0xabc")
    .bind("v3")
    .bind("scene")
    .bind("bafylocal")
    .bind(None::<String>)
    .bind(2_000.0_f64)
    .bind(vec!["7,7".to_owned()])
    .bind("[]")
    .bind(Vec::<String>::new())
    .bind(Vec::<String>::new())
    .bind("0xabc")
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let deployed = deployed.expect("the local deploy inserted its row");
    let entry: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM content.deleter_pending WHERE deployment = $1)",
    )
    .bind(deployed)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(entry, "the local deploy's row is queued");
    assert_eq!(queued(&db.pool).await, 502);
    db.drop().await;
}

/// T3. The update trigger queues a row made active again, or moved to other
/// pointers or another type, and never a row given a deleter (a flush's
/// overwrite, a drain), a superseded row, nor a row whose other columns
/// change.
#[tokio::test]
async fn the_update_trigger_fires_only_on_its_condition() {
    let Some(db) = Db::new().await else {
        return;
    };
    load(
        &db.pool,
        &[
            row("scene", "bafya", 1_000.0, &["0,0"]),
            row("scene", "bafyb", 2_000.0, &["0,0"]),
            row("scene", "bafyc", 3_000.0, &["5,5"]),
        ],
        &[],
    )
    .await;
    sqlx::query("DELETE FROM content.deleter_pending")
        .execute(&db.pool)
        .await
        .unwrap();
    let entries = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT d.entity_id FROM content.deleter_pending q
             JOIN content.deployments d ON d.id = q.deployment ORDER BY 1",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    for sql in [
        "UPDATE content.deployments SET deleter_deployment =
             (SELECT id FROM content.deployments WHERE entity_id = 'bafyb')
         WHERE entity_id = 'bafya'",
        "UPDATE content.deployments SET local_timestamp = timezone('UTC', now())",
        "UPDATE content.deployments SET entity_pointers = entity_pointers WHERE entity_id = 'bafyc'",
        "UPDATE content.deployments SET entity_pointers = ARRAY['8,8'] WHERE entity_id = 'bafya'",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(entries().await, Vec::<String>::new(), "{sql}");
    }
    for (sql, expected) in [
        (
            "UPDATE content.deployments SET deleter_deployment = NULL WHERE entity_id = 'bafya'",
            vec!["bafya"],
        ),
        (
            "UPDATE content.deployments SET entity_pointers = ARRAY['6,6'] WHERE entity_id = 'bafyc'",
            vec!["bafya", "bafyc"],
        ),
        (
            "UPDATE content.deployments SET entity_type = 'wearable' WHERE entity_id = 'bafyb'",
            vec!["bafya", "bafyb", "bafyc"],
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(entries().await, expected, "{sql}");
    }
    db.drop().await;
}

/// Step 0129 replaces the queue's two functions with exactly the bodies a
/// fresh database is bootstrapped with, so a migrated database and a fresh one
/// queue the same rows.
#[test]
fn the_queue_step_carries_the_bootstrap_bodies() {
    const SCHEMA: &str = include_str!(concat!(env!("DCL_ONE_ROOT"), "/schemas/00_content.sql"));
    const FILE: &str = "schemas/migrations/0129_content_deleter_queue_any_status.sql";
    const STEP: &str = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0129_content_deleter_queue_any_status.sql"
    ));
    const END: &str = "$$ LANGUAGE plpgsql;";
    for name in [
        "content.queue_deleter_pending()",
        "content.queue_deleter_pending_row()",
    ] {
        let head = format!("CREATE FUNCTION {name}");
        let start = SCHEMA
            .find(&head)
            .unwrap_or_else(|| panic!("the bootstrap creates {name}"));
        let len = SCHEMA[start..]
            .find(END)
            .unwrap_or_else(|| panic!("{name} ends with {END}"));
        let definition = &SCHEMA[start + "CREATE FUNCTION ".len()..start + len + END.len()];
        let expected = format!("CREATE OR REPLACE FUNCTION {definition}");
        assert!(
            STEP.contains(&expected),
            "{FILE} must replace {name} with the bootstrap's body exactly:\n\n{expected}\n"
        );
    }
    assert_eq!(STEP.matches("CREATE OR REPLACE FUNCTION").count(), 2);
    assert!(!STEP.contains("CREATE FUNCTION "), "{FILE} creates nothing");
}

/// #1. A row inserted with its deleter already set is queued, and the drain
/// takes it as the older active row's successor: the rule is the nearest
/// newer row of any status.
#[tokio::test]
async fn a_row_inserted_superseded_still_supersedes_the_older_row() {
    let Some(db) = Db::new().await else {
        return;
    };
    let drain = DeleterDrain::new(db.pool.clone());
    load(
        &db.pool,
        &[
            row("scene", "bafyolder", 1_000.0, &["0,0"]),
            row("scene", "bafylater", 3_000.0, &["0,1"]),
        ],
        &[],
    )
    .await;
    drain_all(&drain, false).await;
    assert_eq!(deleter_of(&db.pool, "bafyolder").await, None);

    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
             entity_timestamp, entity_pointers, local_timestamp, auth_chain, deleter_deployment)
         VALUES ('0xabc', 'v3', 'scene', 'bafynewer', to_timestamp(2), ARRAY['0,0'],
                 timezone('UTC', now()), '[]',
                 (SELECT id FROM content.deployments WHERE entity_id = 'bafylater'))",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        entries(&db.pool, &[id_of(&db.pool, "bafynewer").await])
            .await
            .len(),
        1,
        "the row inserted superseded is queued"
    );
    let steps = drain_all(&drain, false).await;
    let superseded: i64 = steps
        .iter()
        .map(|step| match step {
            Step::Queued(chunk) => chunk.superseded,
            _ => 0,
        })
        .sum();
    assert_eq!(superseded, 1);
    assert_eq!(
        deleter_of(&db.pool, "bafyolder").await.as_deref(),
        Some("bafynewer")
    );
    assert_eq!(queued(&db.pool).await, 0);
    db.drop().await;
}

/// #2. An entry queued again after a chunk read it is a new version of the
/// entry, and the chunk's delete leaves it: when the re-queue committed before
/// the delete, and when it commits while the delete waits on it.
#[tokio::test]
async fn an_entry_queued_again_after_a_chunk_read_it_stays() {
    let Some(db) = Db::new().await else {
        return;
    };
    let drain = DeleterDrain::new(db.pool.clone());
    load(&db.pool, &[row("scene", "bafya", 1_000.0, &["0,0"])], &[]).await;
    let id = id_of(&db.pool, "bafya").await;
    // The update trigger queues a row moved to other pointers.
    let requeue = |pointer: &'static str| {
        sqlx::query("UPDATE content.deployments SET entity_pointers = ARRAY[$1] WHERE id = $2")
            .bind(pointer)
            .bind(id)
    };

    // Queued again, and committed, between the chunk's read and its delete.
    let read = drain.pick_queued().await.unwrap();
    assert_eq!(ids_of(&read), vec![id]);
    let first_queued = queued_at(&db.pool, id).await;
    assert!(first_queued.is_some());
    requeue("0,1").execute(&db.pool).await.unwrap();
    assert_ne!(entries(&db.pool, &[id]).await, read, "a new version");
    assert_eq!(
        queued_at(&db.pool, id).await,
        first_queued,
        "a re-queue keeps the entry's first queued_at"
    );
    drain.dequeue(&read).await.unwrap();
    assert_eq!(queued(&db.pool).await, 1, "the entry queued again stays");
    drain_all(&drain, false).await;
    assert_eq!(queued(&db.pool).await, 0);

    // Queued again in a transaction that commits while the delete waits on it.
    requeue("0,2").execute(&db.pool).await.unwrap();
    let read = drain.pick_queued().await.unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    requeue("0,3").execute(&mut *tx).await.unwrap();
    let delete = tokio::spawn({
        let drain = drain.clone();
        async move { drain.dequeue(&read).await }
    });
    let waiting = async {
        loop {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'
                   AND query LIKE 'DELETE FROM content.deleter_pending%')",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            if waits {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waiting)
        .await
        .expect("the delete waits on the entry's re-queue");
    tx.commit().await.unwrap();
    delete.await.unwrap().unwrap();
    assert_eq!(queued(&db.pool).await, 1, "the entry queued again stays");
    db.drop().await;
}

/// #6. A queue chunk that supersedes, on the production path, marks every
/// snapshot window holding a superseded row as outdated and counts a repair
/// run (`DELETER_REPAIR_RUNS_KEY`), so a window pass that read before the
/// chunk committed marks the window it writes; a chunk that supersedes
/// nothing does neither.
#[tokio::test]
async fn a_superseding_chunk_marks_its_windows_and_counts_a_repair_run() {
    let Some(db) = Db::new().await else {
        return;
    };
    let drain = DeleterDrain::new(db.pool.clone());
    load(
        &db.pool,
        &[
            row("scene", "bafyolder", 1_000.0, &["0,0"]),
            row("scene", "bafynewer", 2_000.0, &["0,0"]),
        ],
        &[],
    )
    .await;
    // One window holding the older row, one a day later.
    sqlx::query(
        "INSERT INTO content.snapshots (hash, init_timestamp, end_timestamp, replaced_hashes,
             number_of_entities, generation_time)
         SELECT 'bafyw' || n, d.entity_timestamp + make_interval(days => n) - interval '1 minute',
                d.entity_timestamp + make_interval(days => n) + interval '1 minute', '{}', 1,
                timezone('UTC', now())
         FROM content.deployments d, generate_series(0, 1) AS n
         WHERE d.entity_id = 'bafyolder'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let windows = || async {
        sqlx::query_as::<_, (String, bool)>(
            "SELECT hash, outdated FROM content.snapshots ORDER BY hash",
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    let runs_before = property(&db.pool, DELETER_REPAIR_RUNS_KEY).await;

    let Step::Queued(chunk) = drain.step(false).await.unwrap() else {
        panic!("a queue chunk");
    };
    assert_eq!((chunk.superseded, chunk.outdated), (1, 1));
    assert_eq!(
        deleter_of(&db.pool, "bafyolder").await.as_deref(),
        Some("bafynewer")
    );
    assert_eq!(
        windows().await,
        vec![("bafyw0".to_owned(), true), ("bafyw1".to_owned(), false)]
    );
    let runs = property(&db.pool, DELETER_REPAIR_RUNS_KEY).await;
    assert_eq!(runs, Some(runs_before.unwrap_or(0) + 1));

    sqlx::query("UPDATE content.snapshots SET outdated = false")
        .execute(&db.pool)
        .await
        .unwrap();
    load(
        &db.pool,
        &[row("scene", "bafyalone", 3_000.0, &["5,5"])],
        &[],
    )
    .await;
    let Step::Queued(chunk) = drain.step(false).await.unwrap() else {
        panic!("a queue chunk");
    };
    assert_eq!((chunk.superseded, chunk.outdated), (0, 0));
    assert_eq!(
        windows().await,
        vec![("bafyw0".to_owned(), false), ("bafyw1".to_owned(), false)]
    );
    assert_eq!(property(&db.pool, DELETER_REPAIR_RUNS_KEY).await, runs);
    db.drop().await;
}

/// Every plan node of an `EXPLAIN (FORMAT JSON)` plan.
fn nodes(plan: &serde_json::Value) -> Vec<&serde_json::Value> {
    let mut out = vec![plan];
    if let Some(children) = plan.get("Plans").and_then(|p| p.as_array()) {
        for child in children {
            out.extend(nodes(child));
        }
    }
    out
}

/// T4. On a 21k-row table holding the superseded versions of its pointers,
/// as a node does, under custom and generic plans, for a chunk of 500
/// profiles and one of scenes up to 1,000 pointers: deployments is read
/// only through its primary key and its GIN index (no Seq Scan, no hash over
/// it), no node produces more than a few rows per pointer (a join of the
/// links with the chains on the type alone is a cross product), and the
/// buffers stay within a bound per pointer.
#[tokio::test]
async fn the_chain_read_uses_the_indexes_and_stays_bounded() {
    let Some(db) = Db::new().await else {
        return;
    };
    let mut g = Gen(99);
    let mut rows = Vec::new();
    for i in 0..15_000 {
        let address = format!("0xaddr{:05}", g.below(5_000));
        rows.push(row(
            "profile",
            &format!("bafyp{i}"),
            g.ts(10_000),
            &[&address],
        ));
    }
    for i in 0..6_000 {
        let pointers = rectangle(g.below(80), g.below(80), 1 + g.below(3), 1 + g.below(3));
        rows.push(Row {
            entity_type: "scene",
            entity_id: format!("bafys{i}"),
            ts: g.ts(10_000),
            pointers,
            deleter: None,
            local_tombstone: false,
        });
    }
    for chunk in rows.chunks(3_000) {
        load(&db.pool, chunk, &[]).await;
    }
    LiveDeploymentRepository::new(db.pool.clone(), Arc::new(SyncStatus::default()))
        .resolve_deleter_deployments()
        .await
        .unwrap();
    let superseded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM content.deployments WHERE deleter_deployment IS NOT NULL",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(superseded > 10_000, "{superseded}");
    sqlx::raw_sql(
        "ANALYZE content.deployments;
         SELECT gin_clean_pending_list('content.deployments_entity_pointers_index'::regclass)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let profiles: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM content.deployments WHERE entity_type = 'profile' ORDER BY id DESC LIMIT 500",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let scene_rows: Vec<(i32, i64)> = sqlx::query_as(
        "SELECT id, cardinality(entity_pointers)::int8 FROM content.deployments
         WHERE entity_type = 'scene' ORDER BY id DESC LIMIT 500",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let (scenes, scene_keys) = take_chunk(&scene_rows, CHUNK_KEYS);
    assert!(scene_keys > 900, "{scene_keys}");

    let mut conn = db.pool.acquire().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "PREPARE chain_read(int[]) AS {CHAIN_READ_SQL}"
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    for (what, ids, keys) in [
        ("profiles", &profiles, 500),
        ("scenes", &scenes, scene_keys),
    ] {
        let literal = format!(
            "'{{{}}}'",
            ids.iter().map(i32::to_string).collect::<Vec<_>>().join(",")
        );
        for mode in ["force_custom_plan", "force_generic_plan"] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("SET plan_cache_mode = {mode}")))
                .execute(&mut *conn)
                .await
                .unwrap();
            let doc: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE chain_read({literal})"
            )))
            .fetch_one(&mut *conn)
            .await
            .unwrap_or_else(|e| panic!("{what}, {mode}: {e}"));
            let root = &doc[0]["Plan"];
            let all = nodes(root);
            let on_deployments = |n: &serde_json::Value| {
                n.get("Relation Name").and_then(|r| r.as_str()) == Some("deployments")
            };
            for n in all.iter().filter(|n| on_deployments(n)) {
                let kind = n["Node Type"].as_str().unwrap();
                let index = n.get("Index Name").and_then(|i| i.as_str());
                assert!(
                    kind == "Bitmap Heap Scan"
                        || (kind == "Index Scan" && index == Some("deployments_pkey")),
                    "{what}, {mode}: deployments read by {kind} {index:?}"
                );
            }
            // The chunk's own rows by primary key (an index scan, or a
            // bitmap of it), every pointer read through the GIN index: near
            // and the extra pointers, one scan each.
            let bitmap_on = |index: &str| {
                all.iter()
                    .filter(|n| {
                        n["Node Type"].as_str() == Some("Bitmap Index Scan")
                            && n["Index Name"].as_str() == Some(index)
                    })
                    .count()
            };
            let bitmaps = all
                .iter()
                .filter(|n| n["Node Type"].as_str() == Some("Bitmap Index Scan"))
                .count();
            assert_eq!(
                bitmaps,
                bitmap_on("deployments_entity_pointers_index") + bitmap_on("deployments_pkey"),
                "{what}, {mode}: a bitmap over another index"
            );
            assert!(
                bitmap_on("deployments_entity_pointers_index") >= 2,
                "{what}, {mode}: the pointer scans are not both GIN scans"
            );
            for n in &all {
                let kind = n["Node Type"].as_str().unwrap();
                assert_ne!(kind, "Seq Scan", "{what}, {mode}: {n}");
                if kind == "Hash" {
                    assert!(
                        !nodes(n).iter().any(|n| on_deployments(n)),
                        "{what}, {mode}: a hash over deployments"
                    );
                }
                let produced = f64_to_i64(
                    n["Actual Rows"].as_f64().unwrap_or(0.0)
                        * n["Actual Loops"].as_f64().unwrap_or(1.0),
                );
                assert!(
                    produced <= 40 * keys + 1_000,
                    "{what}, {mode}: {kind} produced {produced} rows for {keys} pointers"
                );
            }
            let buffers = root["Shared Hit Blocks"].as_i64().unwrap()
                + root["Shared Read Blocks"].as_i64().unwrap();
            assert!(
                buffers <= 30 * keys + 2_000,
                "{what}, {mode}: {buffers} buffers for {keys} pointers ({})",
                keys.approx_f64()
            );
        }
    }
    drop(conn);
    db.drop().await;
}

/// The schema's seed records a new database's repair at this binary's
/// version: a new database queues every row it ever holds.
#[tokio::test]
async fn a_new_database_is_seeded_as_repaired() {
    let Some(db) = Db::new().await else {
        return;
    };
    assert_eq!(
        property(&db.pool, DELETER_REPAIR_KEY).await.map(i64::from),
        Some(DELETER_REPAIR_VERSION)
    );
    assert!(repair_done(&db.pool).await.unwrap());
    assert!(OLDER_ROWS_W0_KEY.contains(&format!("_v{DELETER_REPAIR_VERSION}_")));
    assert!(OLDER_ROWS_CURSOR_KEY.contains(&format!("_v{DELETER_REPAIR_VERSION}_")));
    db.drop().await;
}

#[test]
fn a_chunk_stops_before_the_row_past_the_key_cap() {
    assert_eq!(take_chunk(&[], 1_000), (vec![], 0));
    assert_eq!(take_chunk(&[(1, 1_500), (2, 1)], 1_000), (vec![1], 1_500));
    assert_eq!(
        take_chunk(&[(1, 600), (2, 400), (3, 1)], 1_000),
        (vec![1, 2], 1_000)
    );
    assert_eq!(
        take_chunk(&[(1, 600), (2, 401), (3, 1)], 1_000),
        (vec![1], 600)
    );
    assert_eq!(take_chunk(&[(1, 0), (2, 0)], 1_000), (vec![1, 2], 0));
}

/// T5. The repair of older rows stores `W0` and its cursor and records its
/// version at the end; a new process resumes it from the cursor; the queue
/// goes first, and rows above `W0` are the queue's.
#[tokio::test]
async fn the_repair_of_older_rows_resumes_from_its_cursor() {
    let Some(db) = Db::new().await else {
        return;
    };
    let rows: Vec<Row> = (0..10)
        .flat_map(|i| {
            let p = format!("{i},0");
            [
                row("scene", &format!("bafyold{i}"), 1_000.0, &[&p]),
                row("scene", &format!("bafynew{i}"), 2_000.0, &[&p]),
            ]
        })
        .collect();
    load(&db.pool, &rows, &[]).await;
    sqlx::query("DELETE FROM content.deleter_pending")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
        .bind(DELETER_REPAIR_KEY)
        .execute(&db.pool)
        .await
        .unwrap();

    let first = DeleterDrain::new(db.pool.clone()).with_caps(4, 1_000);
    assert_eq!(
        first.step(false).await.unwrap(),
        Step::Idle,
        "not before it is allowed"
    );
    let Step::Older { chunk, through } = first.step(true).await.unwrap() else {
        panic!("the repair did not start");
    };
    assert_eq!(chunk.rows, 4);
    assert_eq!(chunk.superseded, 2);
    let w0 = property(&db.pool, OLDER_ROWS_W0_KEY).await.unwrap();
    assert_eq!(w0, id_of(&db.pool, "bafynew9").await);
    assert_eq!(
        property(&db.pool, OLDER_ROWS_CURSOR_KEY).await,
        Some(through)
    );

    load(
        &db.pool,
        &[
            row("scene", "bafylateold", 1_000.0, &["20,0"]),
            row("scene", "bafylatenew", 2_000.0, &["20,0"]),
        ],
        &[],
    )
    .await;
    // A new process: the queue first, then the repair after its cursor.
    let second = DeleterDrain::new(db.pool.clone()).with_caps(4, 1_000);
    assert!(matches!(second.step(true).await.unwrap(), Step::Queued(c) if c.superseded == 1));
    let Step::Older {
        through: resumed, ..
    } = second.step(true).await.unwrap()
    else {
        panic!("the repair did not resume");
    };
    assert!(
        resumed > through,
        "resumed at {resumed}, the cursor was {through}"
    );
    let steps = drain_all(&second, true).await;
    assert_eq!(steps.last(), Some(&Step::OlderDone { recorded: true }));
    assert!(property(&db.pool, OLDER_ROWS_CURSOR_KEY).await.unwrap() <= w0);
    assert!(repair_done(&db.pool).await.unwrap());
    for i in 0..10 {
        assert_eq!(
            deleter_of(&db.pool, &format!("bafyold{i}")).await,
            Some(format!("bafynew{i}"))
        );
    }
    assert_eq!(
        second.step(true).await.unwrap(),
        Step::OlderDone { recorded: false }
    );
    db.drop().await;
}

/// Waits until `older` has `newer` as its deleter and the queue is empty.
async fn wait_resolved(pool: &PgPool, what: &str, older: &str, newer: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while deleter_of(pool, older).await.as_deref() != Some(newer) || queued(pool).await > 0 {
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// T5. The leader's drain waits for its bootstrap, then drains what the
/// bootstrap left queued, then every tick; on a database stamped before the
/// queue, the repair of older rows starts no earlier than its delay after the
/// drain starts, and records the repair's version.
#[tokio::test]
async fn the_leader_drains_from_the_end_of_its_bootstrap_then_every_tick() {
    use crate::jobs::Jobs;
    let Some(db) = Db::new().await else {
        return;
    };
    load(
        &db.pool,
        &[
            row("scene", "bafya", 1_000.0, &["0,0"]),
            row("scene", "bafyb", 2_000.0, &["0,0"]),
        ],
        &[],
    )
    .await;
    sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
        .bind(DELETER_REPAIR_KEY)
        .execute(&db.pool)
        .await
        .unwrap();
    let older_rows_after = Duration::from_secs(3);
    let jobs = Arc::new(Jobs::new());
    let (bootstrapped_tx, bootstrapped) = tokio::sync::watch::channel(false);
    let (inner, pool) = (jobs.clone(), db.pool.clone());
    jobs.spawn("sync", move |ctx| async move {
        crate::sync::worker::spawn_leader_deleter_drain(
            &inner,
            &ctx,
            pool,
            bootstrapped,
            LoopSettings {
                tick: Duration::from_millis(100),
                older_rows_after,
            },
        );
        ctx.cancel.cancelled().await;
        Ok(())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        queued(&db.pool).await,
        2,
        "nothing drains during the bootstrap"
    );
    assert_eq!(deleter_of(&db.pool, "bafya").await, None);
    assert_eq!(property(&db.pool, OLDER_ROWS_W0_KEY).await, None);

    let bootstrap_done = std::time::Instant::now();
    bootstrapped_tx.send(true).unwrap();
    wait_resolved(
        &db.pool,
        "the bootstrap's rows were never drained",
        "bafya",
        "bafyb",
    )
    .await;
    load(
        &db.pool,
        &[
            row("scene", "bafyc", 1_000.0, &["1,1"]),
            row("scene", "bafyd", 2_000.0, &["1,1"]),
        ],
        &[],
    )
    .await;
    wait_resolved(&db.pool, "a later pair was never drained", "bafyc", "bafyd").await;
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while property(&db.pool, OLDER_ROWS_W0_KEY).await.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the repair of older rows never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        bootstrap_done.elapsed() >= older_rows_after,
        "the repair of older rows started {:?} after the bootstrap",
        bootstrap_done.elapsed()
    );
    while !repair_done(&db.pool).await.unwrap() {
        assert!(
            std::time::Instant::now() < deadline,
            "the repair of older rows never ended"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    jobs.shutdown(Duration::from_secs(5)).await;
    db.drop().await;
}

/// T5. A process without a sync worker drains only while no sync leader
/// holds the `sync` lease, and lets the lease go after each pass.
#[tokio::test]
async fn a_process_without_sync_drains_only_without_a_sync_leader() {
    use crate::jobs::{Jobs, LeaseSettings, Leases};
    let Some(db) = Db::new().await else {
        return;
    };
    load(
        &db.pool,
        &[
            row("scene", "bafya", 1_000.0, &["0,0"]),
            row("scene", "bafyb", 2_000.0, &["0,0"]),
        ],
        &[],
    )
    .await;
    let lease_settings = LeaseSettings {
        namespace: format!("drain-{}", &unique()[..12]),
        ..LeaseSettings::default()
    };
    let leader = Arc::new(Leases::new(db.pool.clone(), lease_settings.clone()));
    let held = leader
        .try_acquire("sync")
        .await
        .unwrap()
        .expect("sync lease");
    let jobs = Arc::new(Jobs::with_leases(db.pool.clone(), lease_settings.clone()));
    crate::sync::worker::spawn_deleter_drain_with(
        &jobs,
        db.pool.clone(),
        LoopSettings {
            tick: Duration::from_millis(100),
            older_rows_after: Duration::from_secs(3_600),
        },
    );
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(queued(&db.pool).await, 2, "a sync leader holds the lease");
    let progress = jobs
        .report()
        .into_iter()
        .find(|j| j.name == "deleter-drain")
        .and_then(|j| j.progress);
    assert_eq!(
        progress.as_deref(),
        Some("skipped: a sync leader holds the sync lease")
    );

    held.release().await;
    wait_resolved(
        &db.pool,
        "never drained once the lease was free",
        "bafya",
        "bafyb",
    )
    .await;
    // Between its passes the lease is free for a syncing process to take.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let taken = loop {
        if let Some(guard) = leader.try_acquire("sync").await.unwrap() {
            break guard;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the drain kept the sync lease"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    taken.release().await;
    jobs.shutdown(Duration::from_secs(5)).await;
    drop(leader);
    db.drop().await;
}

/// One pass of the repair of older rows, walked two rows a chunk, run as a job
/// with `tick` as the refresh interval; the pending gauge set to 7 before it.
/// Returns the gauge once the pass is over, and the older rows it checked.
async fn pending_gauge_after_a_repair_pass(db: &Db, tick: Duration) -> (Option<f64>, f64) {
    use crate::jobs::Jobs;
    for key in [DELETER_REPAIR_KEY, OLDER_ROWS_W0_KEY, OLDER_ROWS_CURSOR_KEY] {
        sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
            .bind(key)
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let (_metrics, handle) = crate::sync::metrics::local_recorder();
    crate::metrics::DELETER_PENDING.handle([]).set(7.0);
    let drain = DeleterDrain::new(db.pool.clone()).with_caps(2, 1_000);
    let mut schedule = Schedule::new(&LoopSettings {
        tick,
        older_rows_after: Duration::ZERO,
    });
    let (done_tx, done) = tokio::sync::oneshot::channel();
    let jobs = Jobs::new();
    jobs.spawn("deleter-drain", move |ctx| async move {
        let pass = drain_pass(&ctx, &drain, &mut schedule, None).await;
        done_tx.send(pass.map_err(|e| e.to_string())).unwrap();
        Ok(())
    });
    assert_eq!(done.await.unwrap(), Ok(true));
    assert!(
        repair_done(&db.pool).await.unwrap(),
        "the pass ran the repair"
    );
    jobs.shutdown(Duration::from_secs(5)).await;
    let rendered = handle.render();
    (
        crate::sync::metrics::sample(&rendered, "content_deleter_pending_rows"),
        crate::sync::metrics::sample(
            &rendered,
            "content_deleter_checked_total{source=\"older_rows\"}",
        )
        .unwrap_or(0.0),
    )
}

#[tokio::test]
async fn a_long_pass_exports_the_queue_gauges_once_per_tick() {
    let Some(db) = Db::new().await else {
        return;
    };
    let rows: Vec<Row> = (0..10)
        .flat_map(|i| {
            let p = format!("{i},0");
            [
                row("scene", &format!("bafyold{i}"), 1_000.0, &[&p]),
                row("scene", &format!("bafynew{i}"), 2_000.0, &[&p]),
            ]
        })
        .collect();
    load(&db.pool, &rows, &[]).await;
    sqlx::query("DELETE FROM content.deleter_pending")
        .execute(&db.pool)
        .await
        .unwrap();

    // Chunks of at most two rows, none as long as the tick: the pass leaves
    // the gauge to its caller.
    let (gauge, checked) = pending_gauge_after_a_repair_pass(&db, Duration::from_secs(3_600)).await;
    assert!(
        checked >= 4.0,
        "the repair walked {checked} rows: one chunk"
    );
    assert_eq!(
        gauge,
        Some(7.0),
        "a pass shorter than a tick exported the gauge"
    );
    // A tick shorter than a chunk: the pass exports the queue's depth (0)
    // while it runs, though no caller reported it.
    let (gauge, checked) = pending_gauge_after_a_repair_pass(&db, Duration::from_millis(1)).await;
    assert!(
        checked >= 4.0,
        "the repair walked {checked} rows: one chunk"
    );
    assert_eq!(
        gauge,
        Some(0.0),
        "a pass longer than a tick left the gauge as it found it"
    );
    db.drop().await;
}

/// The repair's cursor and its version mark are only ever raised. In a rolling
/// deploy two processes can each finish a step of the repair: a chunk that ends
/// below the cursor another process already stored leaves that cursor, and the
/// version this binary records at the end never lowers one a newer binary
/// recorded meanwhile.
#[tokio::test]
async fn the_repair_never_moves_its_cursor_or_version_back() {
    let Some(db) = Db::new().await else {
        return;
    };
    let rows: Vec<Row> = (0..4)
        .map(|i| {
            row(
                "scene",
                &format!("bafyraise{i}"),
                1_000.0,
                &[&format!("{i},0")],
            )
        })
        .collect();
    load(&db.pool, &rows, &[]).await;
    let first = id_of(&db.pool, "bafyraise0").await;
    let last = id_of(&db.pool, "bafyraise3").await;
    let set = |key: &'static str, value: i64| {
        let pool = db.pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO content.system_properties (key, value) VALUES ($1, $2)
                 ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
            )
            .bind(key)
            .bind(value.to_string())
            .execute(&pool)
            .await
            .unwrap();
        }
    };

    // The cursor: another process already stored one past this chunk's last row.
    set(OLDER_ROWS_CURSOR_KEY, i64::from(last)).await;
    let drain = DeleterDrain::new(db.pool.clone());
    drain
        .resolve(&[first], 1, Finish::Cursor(first))
        .await
        .unwrap();
    assert_eq!(
        property(&db.pool, OLDER_ROWS_CURSOR_KEY).await,
        Some(last),
        "a chunk that ended below the stored cursor moved it back"
    );

    // The version: this binary reads an older one, so its repair runs; a newer
    // binary records its own while this one reads (here, as `W0` is stored),
    // and this one's walk then finds nothing left and records its version.
    sqlx::query("DELETE FROM content.deleter_pending")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
        .bind(OLDER_ROWS_W0_KEY)
        .execute(&db.pool)
        .await
        .unwrap();
    set(DELETER_REPAIR_KEY, DELETER_REPAIR_VERSION - 1).await;
    let newer = DELETER_REPAIR_VERSION + 1;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION content.test_newer_repair() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           UPDATE content.system_properties SET value = '{newer}' WHERE key = '{DELETER_REPAIR_KEY}';
           RETURN NULL;
         END $$;
         CREATE TRIGGER test_newer_repair AFTER INSERT ON content.system_properties
           FOR EACH ROW WHEN (NEW.key = '{OLDER_ROWS_W0_KEY}')
           EXECUTE FUNCTION content.test_newer_repair();"
    )))
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        drain.step(true).await.unwrap(),
        Step::OlderDone { recorded: true },
        "the walk past the stored cursor found nothing and recorded its version"
    );
    assert_eq!(
        property(&db.pool, DELETER_REPAIR_KEY).await.map(i64::from),
        Some(newer),
        "the version this binary recorded lowered a newer binary's"
    );
    db.drop().await;
}
