//! The missing-watch set (`shop.nft_watch_missing`): its triggers keep it equal
//! to the anti-join of collections without an `nft_contract` watch through
//! every write, under concurrent writers at either isolation level, and the
//! object pass seeds it on an upgraded database.
//! The configured DSN is used only to create and destroy this test's database.
#![allow(clippy::unwrap_used, reason = "test support")]
use catalyst_db::{MIGRATIONS_SQL, SCHEMA_SQL, schema_migrate};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::time::Duration;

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
                panic!("nft watch tests require CATALYST_TEST_DATABASE_URL in CI")
            }
            Err(_) => return None,
        };
        let options: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("catalyst_test_nft_watch_{}", uuid::Uuid::new_v4().simple());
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

async fn collection(pool: &PgPool, network: &str, n: u32, created_at: i64) {
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ($1, $2, CASE $1 WHEN 'matic' THEN 137 ELSE 1 END, 'c', $2, $2, 'urn:' || $2, true, true, false, \
             $3, $3, $3, timezone('UTC', now()))",
    )
    .bind(network)
    .bind(address(n))
    .bind(created_at)
    .execute(pool)
    .await
    .unwrap();
}

async fn watch(pool: &PgPool, network: &str, n: u32) {
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ($1, $2, 1)",
    )
    .bind(network)
    .bind(address(n))
    .execute(pool)
    .await
    .unwrap();
}

async fn run(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

type Missing = Vec<(String, String, i64)>;

/// The set, and the anti-join it must equal.
async fn both(pool: &PgPool) -> (Missing, Missing) {
    let set = sqlx::query_as(
        "SELECT network, contract_address::text, created_at FROM shop.nft_watch_missing ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let live = sqlx::query_as(
        "SELECT c.network, c.contract_address::text, c.created_at FROM shop.collections c \
         WHERE NOT EXISTS (SELECT 1 FROM shop.nft_contract k \
                           WHERE k.network = c.network AND k.contract_address = c.contract_address) \
         ORDER BY 1, 2",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (set, live)
}

async fn exact(pool: &PgPool, step: &str) -> Missing {
    let (set, live) = both(pool).await;
    assert_eq!(set, live, "{step}: the set is the anti-join");
    // The coverage check, old and new, at cutoffs around every time.
    for network in ["ethereum", "matic"] {
        for cutoff in [0, 99, 100, 149, 150, 199, 200, 249, 250, 1_000] {
            let (old, new): (bool, bool) = sqlx::query_as(
                "SELECT EXISTS (SELECT FROM shop.collections c WHERE c.network = $1 AND c.created_at <= $2 \
                                AND NOT EXISTS (SELECT FROM shop.nft_contract k \
                                                WHERE k.network = c.network AND k.contract_address = c.contract_address)), \
                        coalesce((SELECT min(m.created_at) FROM shop.nft_watch_missing m WHERE m.network = $1) <= $2, false)",
            )
            .bind(network)
            .bind(cutoff)
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(new, old, "{step}: {network} at {cutoff}");
        }
    }
    set
}

#[tokio::test]
async fn the_set_follows_every_write() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    collection(pool, "matic", 1, 100).await;
    collection(pool, "matic", 2, 200).await;
    collection(pool, "ethereum", 3, 150).await;
    watch(pool, "matic", 2).await;
    assert_eq!(exact(pool, "inserted").await.len(), 2);
    watch(pool, "matic", 1).await;
    exact(pool, "a watch arrives").await;
    run(
        pool,
        &format!(
            "DELETE FROM shop.nft_contract WHERE contract_address = '{}'",
            address(2)
        ),
    )
    .await;
    exact(pool, "a watch goes").await;
    run(
        pool,
        &format!(
            "UPDATE shop.collections SET created_at = 250 WHERE contract_address = '{}'",
            address(2)
        ),
    )
    .await;
    exact(pool, "a creation time moves").await;
    run(
        pool,
        &format!(
            "UPDATE shop.collections SET contract_address = '{}' WHERE contract_address = '{}'",
            address(4),
            address(2)
        ),
    )
    .await;
    exact(pool, "a collection's identity moves").await;
    run(
        pool,
        &format!(
            "UPDATE shop.nft_contract SET contract_address = '{}' WHERE contract_address = '{}'",
            address(5),
            address(1)
        ),
    )
    .await;
    assert_eq!(exact(pool, "a watch's identity moves").await.len(), 3);
    // The projection's upsert: one collection new and one with a new
    // creation time in one statement, which fires both statement triggers.
    run(
        pool,
        &format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', a, 137, 'c', a, a, 'urn:' || a, true, true, false, t, t, t, timezone('UTC', now()) \
             FROM (VALUES ('{}', 130::bigint), ('{}', 240::bigint)) v(a, t) \
             ON CONFLICT (network, contract_address) DO UPDATE SET created_at = EXCLUDED.created_at",
            address(7),
            address(4)
        ),
    )
    .await;
    assert_eq!(exact(pool, "an upsert inserts and moves").await.len(), 4);
    run(
        pool,
        "UPDATE shop.collections SET created_at = created_at + 1",
    )
    .await;
    exact(pool, "one statement over both networks").await;
    // A watch moved onto the other network's collection.
    run(
        pool,
        &format!(
            "UPDATE shop.nft_contract SET network = 'ethereum', contract_address = '{}' WHERE contract_address = '{}'",
            address(3),
            address(5)
        ),
    )
    .await;
    assert_eq!(exact(pool, "a watch moves network").await.len(), 3);
    let before = both(pool).await.0;
    run(
        pool,
        "UPDATE shop.nft_contract SET refold_owed = true, backfill_from_block = NULL",
    )
    .await;
    run(pool, "UPDATE shop.collections SET name = 'renamed'").await;
    assert_eq!(exact(pool, "progress and names").await, before);
    // A projection rebuild: the network's rows replaced in one transaction.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM shop.collections WHERE network = 'matic'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', a, 137, 'c', a, a, 'urn:' || a, true, true, false, t, t, t, timezone('UTC', now()) \
         FROM (VALUES ($1, 120::bigint), ($2, 180::bigint), ($3, 220::bigint)) v(a, t)",
    )
    .bind(address(1))
    .bind(address(5))
    .bind(address(6))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    exact(pool, "a rebuild").await;
    run(
        pool,
        "DELETE FROM shop.collections WHERE network = 'ethereum'",
    )
    .await;
    exact(pool, "a hand-back").await;
    db.close().await;
}

#[tokio::test]
async fn truncation_is_refused_online() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    for table in ["shop.collections", "shop.nft_contract"] {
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

/// A writer whose snapshot cannot see its network's fence row (taken before
/// the objects existed) fails as a serialization failure, so its job retries.
#[tokio::test]
async fn a_fence_row_out_of_the_snapshot_is_a_serialization_failure() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    run(
        &db.pool,
        "DELETE FROM shop.nft_watch_fence WHERE network = 'matic'",
    )
    .await;
    let err = sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', '0x00000000000000000000000000000000000000aa', 1)",
    )
    .execute(&db.pool)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("40001"),
        "{err}"
    );
    db.close().await;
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

/// Whether a session of this database waits on a lock within `within`.
async fn waited(pool: &PgPool, within: Duration) -> bool {
    waited_by(pool, 1, within).await
}

/// Whether `sessions` sessions of this database wait on locks within `within`.
async fn waited_by(pool: &PgPool, sessions: i64, within: Duration) -> bool {
    let wait = async {
        loop {
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if n >= sessions {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(within, wait).await.is_ok()
}

async fn waiting(pool: &PgPool) {
    assert!(
        waited(pool, Duration::from_secs(30)).await,
        "the writer waits on its lock"
    );
}

/// `first` runs and holds its transaction; `second`, on a pool at
/// `isolation`, starts and (with the fence) waits on it; `first` commits. A
/// second writer that fails as a serialization failure retries in a new
/// transaction, as its job would. Whether it waited, and whether it had to
/// retry.
async fn race(db: &OwnedDatabase, first: String, second: String, isolation: &str) -> (bool, bool) {
    let pool = &db.pool;
    let other = at(db, isolation).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(first))
        .execute(&mut *held)
        .await
        .unwrap();
    let task = tokio::spawn({
        let (other, second) = (other.clone(), second.clone());
        async move {
            let mut tx = other.begin().await.unwrap();
            match sqlx::raw_sql(sqlx::AssertSqlSafe(second))
                .execute(&mut *tx)
                .await
            {
                Ok(_) => tx.commit().await.map(|_| ()),
                Err(e) => Err(e),
            }
        }
    });
    let waited = waited(pool, Duration::from_secs(3)).await;
    held.commit().await.unwrap();
    let retried = match task.await.unwrap() {
        Ok(()) => false,
        Err(e) => {
            assert_eq!(
                e.as_database_error().and_then(|d| d.code()).as_deref(),
                Some("40001"),
                "{e}"
            );
            let (set, live) = both(pool).await;
            assert_eq!(set, live, "after the failed writer rolled back");
            let mut tx = other.begin().await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(second))
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            true
        }
    };
    other.close().await;
    (waited, retried)
}

/// The fence orders every pair of writers that decide one collection's
/// place in the set, in both orders, with the second writer at READ
/// COMMITTED (it reads the first's commit) and at REPEATABLE READ (it fails
/// and retries): the set ends equal to the anti-join every time.
#[tokio::test]
async fn concurrent_writers_keep_the_set_exact_at_either_isolation() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    let insert_collection = |n: u32| {
        format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{a}', 137, 'c', '{a}', '{a}', 'urn:{a}', true, true, false, 100, 100, 100, timezone('UTC', now()))",
            a = address(n)
        )
    };
    let insert_watch = |n: u32| {
        format!(
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', '{}', 1)",
            address(n)
        )
    };
    let delete_watch = |n: u32| {
        format!(
            "DELETE FROM shop.nft_contract WHERE network = 'matic' AND contract_address = '{}'",
            address(n)
        )
    };
    let mut n = 100;
    for isolation in ["read committed", "repeatable read"] {
        let schedules: [(&str, bool); 4] = [
            ("collection insert, then watch delete", true),
            ("watch delete, then collection insert", true),
            ("collection insert, then watch insert", false),
            ("watch insert, then collection insert", false),
        ];
        for (i, (name, deletes)) in schedules.iter().enumerate() {
            n += 1;
            if *deletes {
                watch(pool, "matic", n).await;
            }
            let (first, second) = match i {
                0 => (insert_collection(n), delete_watch(n)),
                1 => (delete_watch(n), insert_collection(n)),
                2 => (insert_collection(n), insert_watch(n)),
                _ => (insert_watch(n), insert_collection(n)),
            };
            let (waited, retried) = race(&db, first, second, isolation).await;
            exact(pool, &format!("{isolation}, {name}")).await;
            assert!(
                waited,
                "{isolation}, {name}: the second writer waits on the fence"
            );
            assert_eq!(
                retried,
                isolation == "repeatable read",
                "{isolation}, {name}: a retry exactly when the snapshot predates the first commit"
            );
            let in_set: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM shop.nft_watch_missing WHERE contract_address = $1)",
            )
            .bind(address(n))
            .fetch_one(pool)
            .await
            .unwrap();
            assert_eq!(in_set, *deletes, "{isolation}, {name}");
        }
    }
    db.close().await;
}

/// The database as before the set: none of its objects.
async fn without_the_objects(pool: &PgPool) {
    // The sales admission's backfill objects claim this fence: a database
    // older than the set has neither.
    run(
        pool,
        "DROP TRIGGER nft_contract_sale_backfill_insert ON shop.nft_contract; \
         DROP TRIGGER nft_contract_sale_backfill_update ON shop.nft_contract; \
         DROP TRIGGER nft_contract_sale_backfill_delete ON shop.nft_contract; \
         DROP TRIGGER sale_covered_collection_insert ON shop.sale_covered_collection; \
         DROP TRIGGER sale_covered_collection_update ON shop.sale_covered_collection; \
         DROP TRIGGER sale_covered_collection_delete ON shop.sale_covered_collection; \
         DROP FUNCTION shop.keep_sale_backfill_contracts(); \
         DROP FUNCTION shop.keep_sale_backfill_covered(); \
         DROP FUNCTION shop.refresh_sale_backfill_change(text[], text[]); \
         DROP FUNCTION shop.claim_sale_backfill_state(text[]); \
         DROP FUNCTION shop.claim_nft_watch_fence(text[]); \
         DROP INDEX shop.nft_contract_backfill_owed_idx; \
         DROP TABLE shop.sale_backfill_state; \
         DROP TABLE shop.sale_backfill_change",
    )
    .await;
    run(
        pool,
        "DROP TRIGGER collections_nft_watch_insert ON shop.collections; \
         DROP TRIGGER collections_nft_watch_update ON shop.collections; \
         DROP TRIGGER collections_nft_watch_delete ON shop.collections; \
         DROP TRIGGER collections_refuse_truncate ON shop.collections; \
         DROP TRIGGER nft_contract_nft_watch_insert ON shop.nft_contract; \
         DROP TRIGGER nft_contract_nft_watch_update ON shop.nft_contract; \
         DROP TRIGGER nft_contract_nft_watch_delete ON shop.nft_contract; \
         DROP TRIGGER nft_contract_refuse_truncate ON shop.nft_contract; \
         DROP FUNCTION shop.keep_nft_watch_missing_collections(); \
         DROP FUNCTION shop.keep_nft_watch_missing_contracts(); \
         DROP FUNCTION shop.refuse_nft_watch_truncate(); \
         DROP FUNCTION shop.take_nft_watch_fence(text[]); \
         DROP TABLE shop.nft_watch_missing; \
         DROP TABLE shop.nft_watch_fence",
    )
    .await;
}

/// The serialization failure a writer's job retries on.
fn retryable(e: &sqlx::Error) -> bool {
    e.as_database_error().and_then(|d| d.code()).as_deref() == Some("40001")
}

/// The object pass on a database without the set: it creates the objects
/// and seeds the set and the fence rows exactly, including a source write
/// committed while the migration waited on installing the triggers, at
/// either isolation of that writer; a second run seeds nothing again.
#[tokio::test]
async fn the_object_pass_seeds_the_set_past_a_writer_it_waited_for() {
    for (isolation, held) in [
        ("read committed", "collection"),
        ("repeatable read", "collection"),
        ("read committed", "watch delete"),
        ("repeatable read", "watch delete"),
    ] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        without_the_objects(pool).await;
        collection(pool, "matic", 1, 100).await;
        collection(pool, "matic", 2, 200).await;
        watch(pool, "matic", 2).await;
        watch(pool, "matic", 3).await;
        let writer = at(&db, isolation).await;
        let mut tx = writer.begin().await.unwrap();
        let sql = if held == "collection" {
            format!(
                "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                     is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
                 VALUES ('matic', '{a}', 137, 'c', '{a}', '{a}', 'urn:{a}', true, true, false, 300, 300, 300, timezone('UTC', now()))",
                a = address(9)
            )
        } else {
            format!(
                "DELETE FROM shop.nft_contract WHERE contract_address = '{}'",
                address(2)
            )
        };
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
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
            schema_migrate::Object::Relation("shop.nft_watch_missing".into()),
            schema_migrate::Object::Relation("shop.nft_watch_fence".into()),
            schema_migrate::Object::Trigger {
                name: "collections_nft_watch_insert".into(),
                table: "shop.collections".into(),
            },
            schema_migrate::Object::Trigger {
                name: "nft_contract_nft_watch_delete".into(),
                table: "shop.nft_contract".into(),
            },
        ] {
            assert!(done.created.contains(&created), "{created:?}: {done:?}");
        }
        let set = exact(pool, &format!("{isolation}, {held}: seeded")).await;
        assert_eq!(set.len(), 2, "{isolation}, {held}: {set:?}");
        let fences: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.nft_watch_fence")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(fences, 2);
        assert!(
            schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty(),
            "a second run creates and seeds nothing"
        );
        exact(pool, "after a second run").await;
        db.close().await;
    }
}

/// A REPEATABLE READ writer whose snapshot predates the objects: the object
/// pass runs, a watch is deleted, then the writer inserts that watch's
/// collection. Its snapshot cannot see the network's fence row, so it fails
/// as a serialization failure instead of reading the watch its snapshot
/// still holds; the retry, from a fresh snapshot, writes the collection and
/// the set holds it.
#[tokio::test]
async fn a_writer_older_than_the_objects_retries_into_the_set() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let pool = &db.pool;
    without_the_objects(pool).await;
    watch(pool, "matic", 9).await;
    let writer = at(&db, "repeatable read").await;
    let mut old = writer.begin().await.unwrap();
    // The snapshot, taken without touching either source.
    sqlx::query("SELECT 1").execute(&mut *old).await.unwrap();
    schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    run(
        pool,
        &format!(
            "DELETE FROM shop.nft_contract WHERE contract_address = '{}'",
            address(9)
        ),
    )
    .await;
    let insert = format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', '{a}', 137, 'c', '{a}', '{a}', 'urn:{a}', true, true, false, 100, 100, 100, timezone('UTC', now()))",
        a = address(9)
    );
    let err = sqlx::raw_sql(sqlx::AssertSqlSafe(insert.clone()))
        .execute(&mut *old)
        .await
        .unwrap_err();
    assert!(retryable(&err), "{err}");
    drop(old);
    assert!(exact(pool, "the old writer rolled back").await.is_empty());
    let mut retry = writer.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(insert))
        .execute(&mut *retry)
        .await
        .unwrap();
    retry.commit().await.unwrap();
    assert_eq!(
        exact(pool, "the retry").await,
        vec![("matic".to_string(), address(9), 100)]
    );
    writer.close().await;
    db.close().await;
}

/// Two statements that move watches across networks in opposite directions,
/// on disjoint keys, while a third writer holds Polygon's fence. Each takes
/// both networks' rows in one order (Ethereum, then Polygon), so the second
/// waits behind the first instead of holding Polygon while the first holds
/// Ethereum: neither deadlocks. At REPEATABLE READ both fail on the third
/// writer's commit and retry. The set ends equal to the anti-join.
#[tokio::test]
async fn opposite_cross_network_moves_take_the_fences_in_one_order() {
    for isolation in ["read committed", "repeatable read"] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        let (a, b) = (31, 32);
        for (network, n) in [("matic", a), ("ethereum", a), ("ethereum", b), ("matic", b)] {
            collection(pool, network, n, 100).await;
        }
        watch(pool, "matic", a).await;
        watch(pool, "ethereum", b).await;
        assert_eq!(exact(pool, "before").await.len(), 2);
        let mut third = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', $1, 1)",
        )
        .bind(address(33))
        .execute(&mut *third)
        .await
        .unwrap();
        let mover = |pool: PgPool, from: &'static str, to: &'static str, n: u32| {
            let sql = format!(
                "UPDATE shop.nft_contract SET network = '{to}' WHERE network = '{from}' AND contract_address = '{}'",
                address(n)
            );
            tokio::spawn(async move {
                let mut retried = false;
                loop {
                    let mut tx = pool.begin().await.unwrap();
                    match sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
                        .execute(&mut *tx)
                        .await
                    {
                        Ok(_) => {
                            tx.commit().await.unwrap();
                            pool.close().await;
                            return retried;
                        }
                        // A deadlock (40P01) fails here.
                        Err(e) => {
                            assert!(retryable(&e), "{from} to {to}: {e}");
                            retried = true;
                        }
                    }
                }
            })
        };
        let first = mover(at(&db, isolation).await, "matic", "ethereum", a);
        assert!(
            waited_by(pool, 1, Duration::from_secs(30)).await,
            "{isolation}: the first move waits on Polygon"
        );
        let second = mover(at(&db, isolation).await, "ethereum", "matic", b);
        assert!(
            waited_by(pool, 2, Duration::from_secs(30)).await,
            "{isolation}: the second move waits behind the first"
        );
        third.commit().await.unwrap();
        let retried = (first.await.unwrap(), second.await.unwrap());
        let again = isolation == "repeatable read";
        assert_eq!(retried, (again, again), "{isolation}");
        assert_eq!(
            exact(pool, isolation).await,
            vec![
                ("ethereum".to_string(), address(b), 100),
                ("matic".to_string(), address(a), 100),
            ],
            "{isolation}"
        );
        db.close().await;
    }
}
