//! The sales admission's kept state (`shop.sale_backfill_state`,
//! `shop.sale_backfill_change`, `shop.store_sale_issue_owed`): it equals its
//! definition over the source tables in every snapshot, its claims never wait
//! on a fence another writer holds, its sources refuse an online TRUNCATE,
//! and the object pass seeds it on an upgraded database.
//! The configured DSN is used only to create and destroy this test's database.
#![allow(clippy::unwrap_used, reason = "test support")]
use catalyst_db::{MIGRATIONS_SQL, SCHEMA_SQL, schema_migrate};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::time::{Duration, Instant};

struct OwnedDatabase {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

impl OwnedDatabase {
    async fn new() -> Option<Self> {
        let url = match std::env::var("CATALYST_TEST_DATABASE_URL") {
            Ok(url) => url,
            Err(_) if std::env::var_os("GITHUB_ACTIONS").is_some() => {
                panic!("sales admission tests require CATALYST_TEST_DATABASE_URL in CI")
            }
            Err(_) => return None,
        };
        let options: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!(
            "catalyst_test_sales_admission_{}",
            uuid::Uuid::new_v4().simple()
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(
                options
                    .database(&name)
                    .options([("TimeZone", "UTC"), ("search_path", "content,meta")]),
            )
            .await
            .unwrap();
        catalyst_db::apply_schema(&pool).await.unwrap();
        Some(Self { pool, admin, name })
    }

    async fn close(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await
        .unwrap();
        self.admin.close().await;
    }
}

fn address(n: u32) -> String {
    format!("0x{n:040x}")
}

async fn run(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

fn watch(network: &str, n: u32, from: i64) -> String {
    format!(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block) \
         VALUES ('{network}', '{}', 100, {from})",
        address(n)
    )
}

fn covered(network: &str, n: u32, from: i64) -> String {
    format!(
        "INSERT INTO shop.sale_covered_collection VALUES ('{network}', '{}', {from})",
        address(n)
    )
}

fn creation(n: u32, block: i64) -> String {
    format!(
        "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, contract_address) \
         VALUES ('matic', {block}, 0, {}, 'proxy_created', '{}')",
        block * 10,
        address(n)
    )
}

fn unchecked(n: u32, block: i64) -> String {
    format!(
        "INSERT INTO shop.store_sale_line (block_number, bought_log, block_time, ordinal, tx_hash, contract_address, \
             item_id, beneficiary, price) \
         VALUES ({block}, 5, {}, 0, '0x' || lpad(to_hex({block}), 64, '0'), '{}', 1, \
             '0x00000000000000000000000000000000000000b0', 5)",
        block * 10,
        address(n)
    )
}

/// The kept state and its definition over the sources, read on `c`.
const STATE: &str = "SELECT \
    (SELECT coalesce(json_agg(json_build_array(network, late_collections) ORDER BY network), '[]') FROM shop.sale_backfill_state)::text, \
    (SELECT coalesce(json_agg(json_build_array(n, \
         (SELECT count(*) FROM shop.nft_contract k WHERE k.network = n AND k.backfill_from_block IS NOT NULL)) ORDER BY n), '[]') \
     FROM unnest(ARRAY['ethereum', 'matic']) AS n)::text, \
    (SELECT coalesce(json_agg(json_build_array(network, contract_address) ORDER BY network, contract_address), '[]') \
     FROM shop.sale_backfill_change)::text, \
    (SELECT coalesce(json_agg(json_build_array(network, contract_address) ORDER BY network, contract_address), '[]') FROM ( \
         SELECT coalesce(k.network, s.network) AS network, coalesce(k.contract_address, s.contract_address) AS contract_address \
         FROM (SELECT * FROM shop.nft_contract WHERE backfill_from_block IS NOT NULL) k \
         FULL JOIN shop.sale_covered_collection s ON s.network = k.network AND s.contract_address = k.contract_address \
         WHERE k.backfill_from_block IS DISTINCT FROM s.backfill_from_block) d)::text, \
    (SELECT coalesce(json_agg(json_build_array(contract_address, first_block) ORDER BY contract_address), '[]') \
     FROM shop.store_sale_issue_owed)::text, \
    (SELECT coalesce(json_agg(json_build_array(contract_address, first_block) ORDER BY contract_address), '[]') FROM ( \
         SELECT l.contract_address, min(l.block_number) AS first_block FROM shop.store_sale_line l \
         WHERE l.issue_log IS NULL AND NOT l.issue_checked \
           AND (EXISTS (SELECT FROM shop.collections c WHERE c.network = 'matic' AND c.chain_id = 137 \
                        AND c.contract_address = l.contract_address AND c.created_at <= l.block_time) \
                OR EXISTS (SELECT FROM shop.collection_event e WHERE e.network = 'matic' AND e.kind = 'proxy_created' \
                           AND e.contract_address = l.contract_address AND e.block_number <= l.block_number)) \
         GROUP BY l.contract_address) d)::text";

/// The kept state, asserted equal to its definition on `c`: the late counts,
/// the changed keys, and each issuer's lowest owed block.
async fn exact(c: &mut sqlx::PgConnection, step: &str) -> (String, String, String) {
    let (counts, counted, changes, changed, owed, listed): (
        String,
        String,
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(STATE).fetch_one(c).await.unwrap();
    assert_eq!(counts, counted, "{step}: the late counts");
    assert_eq!(changes, changed, "{step}: the changed keys");
    assert_eq!(owed, listed, "{step}: the owed issuers");
    (counts, changes, owed)
}

async fn exact_on(pool: &PgPool, step: &str) -> (String, String, String) {
    let mut c = pool.acquire().await.unwrap();
    exact(&mut c, step).await
}

/// Watch 1 with its backfill covered, issuer 2 listed only by a factory
/// creation, and one unchecked line of issuer 2 after the creation.
async fn seed(pool: &PgPool) {
    run(
        pool,
        &[
            watch("matic", 1, 5),
            covered("matic", 1, 5),
            creation(2, 10),
            unchecked(2, 20),
        ]
        .join("; "),
    )
    .await;
}

fn code(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.to_string())
}

#[tokio::test]
async fn truncation_is_refused_online() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    for table in [
        "shop.sale_covered_collection",
        "shop.store_sale_line",
        "shop.collection_event",
    ] {
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
            .execute(&db.pool)
            .await
            .unwrap_err();
        assert!(
            format!("{err}").contains("not truncated online"),
            "{table}: {err}"
        );
    }
    db.close().await;
}

/// A REPEATABLE READ reader holds its snapshot while another session deletes
/// every row of one source and commits: in the held snapshot the kept state
/// is still its definition (both as before), and in a fresh one too (both as
/// after). TRUNCATE would break the first, which is why it is refused.
#[tokio::test]
async fn the_state_is_its_definition_in_held_and_fresh_snapshots() {
    for source in [
        "shop.sale_covered_collection",
        "shop.collection_event",
        "shop.store_sale_line",
    ] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        seed(pool).await;
        let before = exact_on(pool, "seeded").await;
        assert_eq!(before.1, "[]");
        assert_eq!(before.2, format!("[[\"{}\", 20]]", address(2)));
        let mut reader = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *reader)
            .await
            .unwrap();
        sqlx::query("SELECT 1 FROM shop.chain_cursor LIMIT 1")
            .execute(&mut *reader)
            .await
            .unwrap();
        run(pool, &format!("DELETE FROM {source}")).await;
        let held = exact(&mut reader, &format!("{source}: held")).await;
        assert_eq!(held, before, "{source}: the held snapshot");
        reader.commit().await.unwrap();
        let fresh = exact_on(pool, &format!("{source}: fresh")).await;
        assert_ne!(fresh, before, "{source}: the delete shows");
        db.close().await;
    }
}

/// A pool whose transactions default to `isolation`.
async fn at(db: &OwnedDatabase, isolation: &str) -> PgPool {
    PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            (*db.pool.connect_options())
                .clone()
                .options([("default_transaction_isolation", isolation)]),
        )
        .await
        .unwrap()
}

/// Each claim fails at once while another writer holds its fence, and a
/// store-set writer does not meet #3618's fence: `held` runs in an open
/// transaction, `write` on another connection. The failure is
/// lock_not_available, without waiting; after `held` commits the same write
/// succeeds and the state is its definition.
#[tokio::test]
async fn a_claim_never_waits() {
    let cases: [(&str, String, String, Option<&str>); 6] = [
        (
            "an unchecked line while the store fence is held",
            "SELECT shop.claim_store_sale_issue_fence()".into(),
            unchecked(2, 30),
            Some("55P03"),
        ),
        (
            "a factory creation while an unchecked line is held",
            unchecked(3, 30),
            creation(3, 5),
            Some("55P03"),
        ),
        (
            "a catalogue listing while a factory creation is held",
            creation(4, 5),
            format!(
                "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                     is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
                 VALUES ('matic', '{a}', 137, 'c', '{a}', '{a}', 'urn:{a}', true, true, false, 0, 0, 0, timezone('UTC', now()))",
                a = address(2)
            ),
            Some("55P03"),
        ),
        (
            "the pass's covered row while a watch insert holds the fence",
            watch("matic", 5, 7),
            covered("matic", 6, 7),
            Some("55P03"),
        ),
        (
            "a watch with a backfill while a covered row is held",
            covered("matic", 7, 7),
            watch("matic", 8, 7),
            // The watch insert takes the fence first through #3618's
            // waiting trigger: it waits, never fails, and runs after.
            None,
        ),
        (
            "an unchecked line while #3618's fence is held",
            "SELECT shop.take_nft_watch_fence('{matic}')".into(),
            unchecked(9, 30),
            None,
        ),
    ];
    for (case, held, write, failure) in cases {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        seed(pool).await;
        let mut holder = pool.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(held))
            .execute(&mut *holder)
            .await
            .unwrap();
        let started = Instant::now();
        let other = pool.clone();
        let w = write.clone();
        let task =
            tokio::spawn(
                async move { sqlx::raw_sql(sqlx::AssertSqlSafe(w)).execute(&other).await },
            );
        match failure {
            Some(expected) => {
                let err = task.await.unwrap().unwrap_err();
                assert_eq!(code(&err).as_deref(), Some(expected), "{case}: {err}");
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "{case}: it failed without waiting"
                );
                holder.commit().await.unwrap();
                run(pool, &write).await;
            }
            None if case.contains("#3618") => {
                task.await.unwrap().unwrap();
                holder.commit().await.unwrap();
            }
            None => {
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert!(!task.is_finished(), "{case}: it waits on #3618's take");
                holder.commit().await.unwrap();
                task.await.unwrap().unwrap();
            }
        }
        exact_on(pool, case).await;
        db.close().await;
    }
}

/// A claimer at REPEATABLE READ whose snapshot predates another claim's
/// commit fails as a serialization failure; its retry, a new snapshot,
/// succeeds. A fence row its snapshot cannot see is the same failure.
#[tokio::test]
async fn an_older_snapshot_or_a_missing_row_is_a_serialization_failure() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    let writer = at(&db, "repeatable read").await;
    for (claim, write) in [
        (
            "SELECT shop.claim_store_sale_issue_fence()",
            unchecked(2, 40),
        ),
        (
            "SELECT shop.claim_nft_watch_fence('{matic}')",
            covered("matic", 3, 9),
        ),
    ] {
        let mut old = writer.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM shop.chain_cursor LIMIT 1")
            .execute(&mut *old)
            .await
            .unwrap();
        run(pool, claim).await;
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(write.clone()))
            .execute(&mut *old)
            .await
            .unwrap_err();
        assert_eq!(code(&err).as_deref(), Some("40001"), "{write}: {err}");
        drop(old);
        let mut retry = writer.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(write))
            .execute(&mut *retry)
            .await
            .unwrap();
        retry.commit().await.unwrap();
    }
    exact_on(pool, "after the retries").await;
    run(pool, "DELETE FROM shop.store_sale_issue_fence").await;
    let err = sqlx::raw_sql(sqlx::AssertSqlSafe(unchecked(2, 50)))
        .execute(pool)
        .await
        .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("40001"), "{err}");
    writer.close().await;
    db.close().await;
}

/// The schema without this change's objects: what an upgraded database had.
async fn without_the_objects(pool: &PgPool) {
    run(
        pool,
        "DROP TRIGGER nft_contract_sale_backfill_insert ON shop.nft_contract; \
         DROP TRIGGER nft_contract_sale_backfill_update ON shop.nft_contract; \
         DROP TRIGGER nft_contract_sale_backfill_delete ON shop.nft_contract; \
         DROP TRIGGER sale_covered_collection_insert ON shop.sale_covered_collection; \
         DROP TRIGGER sale_covered_collection_update ON shop.sale_covered_collection; \
         DROP TRIGGER sale_covered_collection_delete ON shop.sale_covered_collection; \
         DROP TRIGGER sale_covered_collection_refuse_truncate ON shop.sale_covered_collection; \
         DROP TRIGGER store_sale_line_issue_owed_insert ON shop.store_sale_line; \
         DROP TRIGGER store_sale_line_issue_owed_update ON shop.store_sale_line; \
         DROP TRIGGER store_sale_line_issue_owed_delete ON shop.store_sale_line; \
         DROP TRIGGER store_sale_line_refuse_truncate ON shop.store_sale_line; \
         DROP TRIGGER collections_store_issue_insert ON shop.collections; \
         DROP TRIGGER collections_store_issue_update ON shop.collections; \
         DROP TRIGGER collections_store_issue_delete ON shop.collections; \
         DROP TRIGGER collection_event_store_issue_insert ON shop.collection_event; \
         DROP TRIGGER collection_event_store_issue_update ON shop.collection_event; \
         DROP TRIGGER collection_event_store_issue_delete ON shop.collection_event; \
         DROP TRIGGER collection_event_refuse_truncate ON shop.collection_event; \
         DROP FUNCTION shop.keep_sale_backfill_contracts(); \
         DROP FUNCTION shop.keep_sale_backfill_covered(); \
         DROP FUNCTION shop.refresh_sale_backfill_change(text[], text[]); \
         DROP FUNCTION shop.claim_sale_backfill_state(text[]); \
         DROP FUNCTION shop.claim_nft_watch_fence(text[]); \
         DROP FUNCTION shop.refuse_sale_admission_truncate(); \
         DROP FUNCTION shop.keep_store_sale_issue_owed_lines(); \
         DROP FUNCTION shop.keep_store_sale_issue_owed_collections(); \
         DROP FUNCTION shop.keep_store_sale_issue_owed_events(); \
         DROP FUNCTION shop.refresh_store_sale_issue_owed(text[]); \
         DROP FUNCTION shop.claim_store_sale_issue_fence(); \
         DROP INDEX shop.nft_contract_backfill_owed_idx; \
         DROP INDEX shop.store_sale_unmatched_contract; \
         DROP TABLE shop.sale_backfill_state; \
         DROP TABLE shop.sale_backfill_change; \
         DROP TABLE shop.store_sale_issue_owed; \
         DROP TABLE shop.store_sale_issue_fence",
    )
    .await;
}

/// Whether a session of this database waits on a lock within 30 seconds.
async fn waiting(pool: &PgPool) {
    let wait = async {
        loop {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if n > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the migration waits on the writer");
}

/// The object pass on a database without the state: it creates the objects
/// and seeds them exactly, including a write committed while the migration
/// waited to install the triggers, at either isolation of that writer; a
/// second run creates and seeds nothing.
#[tokio::test]
async fn the_object_pass_seeds_the_state_past_a_writer_it_waited_for() {
    for (isolation, held) in [
        // An owed line below issuer 2's lowest: the seed must hold it.
        ("read committed", unchecked(2, 15)),
        ("repeatable read", unchecked(2, 15)),
        ("read committed", watch("matic", 3, 8)),
        ("repeatable read", covered("matic", 4, 9)),
    ] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        without_the_objects(pool).await;
        seed(pool).await;
        run(pool, &watch("ethereum", 5, 6)).await;
        let writer = at(&db, isolation).await;
        let mut tx = writer.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(held.clone()))
            .execute(&mut *tx)
            .await
            .unwrap();
        let migration = tokio::spawn({
            let pool = pool.clone();
            async move { schema_migrate::migrate(&pool, SCHEMA_SQL, MIGRATIONS_SQL).await }
        });
        waiting(pool).await;
        tx.commit().await.unwrap();
        writer.close().await;
        let done = migration.await.unwrap().unwrap();
        assert!(done.steps.is_empty(), "{isolation}, {held}: {done:?}");
        for created in [
            schema_migrate::Object::Relation("shop.sale_backfill_state".into()),
            schema_migrate::Object::Relation("shop.store_sale_issue_owed".into()),
            schema_migrate::Object::Trigger {
                name: "store_sale_line_issue_owed_insert".into(),
                table: "shop.store_sale_line".into(),
            },
            schema_migrate::Object::Trigger {
                name: "nft_contract_sale_backfill_insert".into(),
                table: "shop.nft_contract".into(),
            },
        ] {
            assert!(done.created.contains(&created), "{created:?}: {done:?}");
        }
        let (counts, changes, owed) = exact_on(pool, &format!("{isolation}, {held}: seeded")).await;
        assert!(counts.contains("\"ethereum\", 1"), "{counts}");
        let lowest = if held.contains("store_sale_line") {
            15
        } else {
            20
        };
        assert_eq!(owed, format!("[[\"{}\", {lowest}]]", address(2)), "{held}");
        if held.contains("nft_contract") || held.contains("covered") {
            assert_ne!(changes, "[]", "{held}: the held write is a change");
        }
        let fences: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.store_sale_issue_fence")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(fences, 1);
        assert!(
            schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty(),
            "a second run creates and seeds nothing"
        );
        exact_on(pool, "after a second run").await;
        db.close().await;
    }
}

/// The cycle a waiting claim would close, played with the tree's lock
/// orders: a sales window holds the sales cursor (cursor first); a
/// collections window writes a factory creation, so it holds the store
/// fence, and locks its cursor last; the sale pass locks the collections
/// cursor, then the sales one. When the sales window writes an unchecked
/// line its claim fails at once instead of waiting on the collections
/// window, so it rolls back, the pass and the collections window go through
/// in turn, and the sales window's retry succeeds. No deadlock is detected.
#[tokio::test]
async fn the_sales_pass_and_two_windows_never_deadlock() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    run(
        pool,
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, full_history) \
         VALUES ('collections', 'matic', 1, 1, true), ('sales', 'matic', 1, 1, true)",
    )
    .await;
    let cursor = |indexer: &str| {
        format!(
            "SELECT 1 FROM shop.chain_cursor WHERE indexer = '{indexer}' AND network = 'matic' FOR UPDATE"
        )
    };
    let mut sales = pool.begin().await.unwrap();
    run_in(&mut sales, &cursor("sales")).await;
    let mut collections = pool.begin().await.unwrap();
    run_in(&mut collections, &creation(6, 7)).await;
    let mut pass = pool.begin().await.unwrap();
    run_in(&mut pass, &cursor("collections")).await;
    let pass = tokio::spawn({
        let lock = cursor("sales");
        async move {
            run_in(&mut pass, &lock).await;
            pass.commit().await
        }
    });
    let collections = tokio::spawn({
        let lock = format!(
            "UPDATE shop.chain_cursor SET last_block = 2 WHERE indexer = 'collections' AND network = 'matic'; {}",
            cursor("collections")
        );
        async move {
            run_in(&mut collections, &lock).await;
            collections.commit().await
        }
    });
    // Both wait: the pass on the sales cursor, the collections window on its
    // own cursor, which the pass holds.
    let waits = async {
        loop {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if n >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), waits)
        .await
        .unwrap();
    let err = sqlx::raw_sql(sqlx::AssertSqlSafe(unchecked(2, 30)))
        .execute(&mut *sales)
        .await
        .unwrap_err();
    assert_eq!(code(&err).as_deref(), Some("55P03"), "{err}");
    drop(sales);
    pass.await.unwrap().unwrap();
    collections.await.unwrap().unwrap();
    run(pool, &unchecked(2, 30)).await;
    let deadlocks: i64 = sqlx::query_scalar(
        "SELECT deadlocks FROM pg_stat_database WHERE datname = current_database()",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(deadlocks, 0);
    exact_on(pool, "after the three").await;
    db.close().await;
}

async fn run_in(c: &mut sqlx::PgConnection, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(c)
        .await
        .unwrap();
}

/// A REPEATABLE READ writer whose snapshot predates the objects sees #3618's
/// fence (it existed before) but not the state the object pass seeded. Its
/// claim fails as a serialization failure instead of maintaining the change
/// set without the seeded rows: a covered height brought equal to the
/// current one, a change of zero count; and an unchecked line, whose fence
/// row its snapshot cannot see at all. The retries, in new snapshots, leave
/// the state its definition.
#[tokio::test]
async fn a_writer_older_than_the_state_retries_into_it() {
    let line = unchecked(2, 30);
    for write in [
        "UPDATE shop.sale_covered_collection SET backfill_from_block = 5",
        line.as_str(),
    ] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        without_the_objects(pool).await;
        // A completed backfill at 5, covered at 7: one change, seeded.
        run(
            pool,
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block, backfilled_to_block) \
             VALUES ('matic', '0x0000000000000000000000000000000000000001', 100, 5, 99)",
        )
        .await;
        run(pool, &[covered("matic", 1, 7), creation(2, 10)].join("; ")).await;
        let writer = at(&db, "repeatable read").await;
        let mut old = writer.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM shop.chain_cursor LIMIT 1")
            .execute(&mut *old)
            .await
            .unwrap();
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        let seeded = exact_on(pool, "seeded").await;
        assert_eq!(seeded.1, format!("[[\"matic\", \"{}\"]]", address(1)));
        let err = sqlx::raw_sql(sqlx::AssertSqlSafe(write.to_string()))
            .execute(&mut *old)
            .await
            .unwrap_err();
        assert_eq!(code(&err).as_deref(), Some("40001"), "{write}: {err}");
        drop(old);
        let mut retry = writer.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(write.to_string()))
            .execute(&mut *retry)
            .await
            .unwrap();
        retry.commit().await.unwrap();
        let after = exact_on(pool, &format!("{write}: retried")).await;
        if write.starts_with("UPDATE") {
            assert_eq!(after.1, "[]", "the covered height equals the current one");
        } else {
            assert_eq!(after.2, format!("[[\"{}\", 30]]", address(2)));
        }
        writer.close().await;
        db.close().await;
    }
}

/// The reseed DATABASE.md gives for a drained-maintenance truncation, run as
/// written over a state that no longer matches its sources (the fence row
/// kept): the state is its definition again.
#[tokio::test]
async fn the_documented_reseed_rebuilds_the_state() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    seed(pool).await;
    run(pool, &unchecked(2, 15)).await;
    let before = exact_on(pool, "seeded").await;
    run(
        pool,
        "ALTER TABLE shop.store_sale_line DISABLE TRIGGER USER; \
         ALTER TABLE shop.sale_covered_collection DISABLE TRIGGER USER; \
         DELETE FROM shop.store_sale_line WHERE block_number = 15; \
         DELETE FROM shop.sale_covered_collection; \
         ALTER TABLE shop.store_sale_line ENABLE TRIGGER USER; \
         ALTER TABLE shop.sale_covered_collection ENABLE TRIGGER USER",
    )
    .await;
    let docs = include_str!(concat!(env!("DCL_ONE_ROOT"), "/DATABASE.md"));
    let marker = "-- Rebuilds the sales admission state from its sources, keeping the fences.";
    let at = docs.find(marker).expect("DATABASE.md gives the reseed");
    let from = docs[..at].rfind("BEGIN;").unwrap();
    let to = at + docs[at..].find("COMMIT;").unwrap() + "COMMIT;".len();
    run(pool, &docs[from..to]).await;
    let after = exact_on(pool, "reseeded").await;
    assert_ne!(
        after, before,
        "the sources changed under the disabled triggers"
    );
    assert_eq!(after.1, format!("[[\"matic\", \"{}\"]]", address(1)));
    assert_eq!(after.2, format!("[[\"{}\", 20]]", address(2)));
    let fences: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.store_sale_issue_fence")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(fences, 1);
    db.close().await;
}
