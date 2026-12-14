//! Upgrade regression for the trades mirror's status counts: the object pass
//! creates `shop.trades_count_deltas`, its function and its triggers, and
//! seeds the counts once. A trade write the migration waits for is counted
//! by the seed, and a write that queues behind the migration counts itself.
//! The configured DSN is used only to create and destroy this test's database.
#![allow(clippy::unwrap_used, reason = "test support")]
use catalyst_db::{MIGRATIONS_SQL, SCHEMA_SQL, schema_migrate};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};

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
                panic!("trades count upgrade requires CATALYST_TEST_DATABASE_URL in CI")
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
            "catalyst_test_trades_count_{}",
            uuid::Uuid::new_v4().simple()
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(2)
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

/// A pool whose transactions default to `isolation`.
async fn at(pool: &PgPool, isolation: &str, max_connections: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .connect_with(
            (*pool.connect_options())
                .clone()
                .options([("default_transaction_isolation", isolation)]),
        )
        .await
        .unwrap()
}

/// `n` sessions of this database waiting on a lock, within 30 seconds.
async fn waiting(pool: &PgPool, n: i64) {
    let wait = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting >= n {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), wait)
        .await
        .unwrap_or_else(|_| panic!("{n} sessions wait on a lock"));
}

/// One trade signed `signature`, mirrored or local.
fn insert(signature: &str, mirrored: bool) -> String {
    let (from, at) = if mirrored {
        ("'upstream'", "timezone('UTC', now())")
    } else {
        ("NULL", "NULL")
    };
    format!(
        "INSERT INTO shop.trades (network, chain_id, signature, hashed_signature, checks, signer, type, \
             expires_at, effective_since, mirrored_from, mirrored_at) \
         VALUES ('matic', 137, '{signature}', '{signature}', '{{}}', '0x00000000000000000000000000000000000000a1', \
             'public_nft_order', timezone('UTC', now()), timezone('UTC', now()), {from}, {at})"
    )
}

/// The stored counts, the counts of `shop.trades`, and the stored rows.
async fn counts(pool: &PgPool) -> ((i64, i64), (i64, i64), i64) {
    sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
        "SELECT (SELECT coalesce(sum(mirrored), 0)::bigint FROM shop.trades_count_deltas), \
                (SELECT coalesce(sum(local), 0)::bigint FROM shop.trades_count_deltas), \
                count(*) FILTER (WHERE mirrored_from IS NOT NULL), count(*) FILTER (WHERE mirrored_from IS NULL), \
                (SELECT count(*) FROM shop.trades_count_deltas) \
         FROM shop.trades",
    )
    .fetch_one(pool)
    .await
    .map(|(m, l, sm, sl, rows)| ((m, l), (sm, sl), rows))
    .unwrap()
}

/// Under a READ COMMITTED and a REPEATABLE READ default: a trade held
/// uncommitted while the object pass waits for `shop.trades` is counted by
/// the seed, once; a trade written after the migration queued behind it
/// appends its own row; and a second run creates and seeds nothing.
#[tokio::test]
async fn the_object_pass_counts_a_held_writer_once() {
    for isolation in ["read committed", "repeatable read"] {
        let Some(db) = OwnedDatabase::new().await else {
            return;
        };
        let pool = &db.pool;
        // The layout before the counts.
        sqlx::raw_sql(
            "DROP TRIGGER trades_count_insert ON shop.trades; \
             DROP TRIGGER trades_count_delete ON shop.trades; \
             DROP TRIGGER trades_count_update ON shop.trades; \
             DROP TRIGGER trades_count_truncate ON shop.trades; \
             DROP FUNCTION shop.count_trades(); \
             DROP TABLE shop.trades_count_deltas",
        )
        .execute(pool)
        .await
        .unwrap();
        for (signature, mirrored) in [
            ("m1", true),
            ("m2", true),
            ("m3", true),
            ("m4", true),
            ("l1", false),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(insert(signature, mirrored)))
                .execute(pool)
                .await
                .unwrap();
        }

        let writers = at(pool, isolation, 2).await;
        let mut held = writers.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(insert("held", true)))
            .execute(&mut *held)
            .await
            .unwrap();
        let migrator = at(pool, isolation, 1).await;
        let migration = tokio::spawn({
            let migrator = migrator.clone();
            async move { schema_migrate::migrate(&migrator, SCHEMA_SQL, MIGRATIONS_SQL).await }
        });
        waiting(pool, 1).await;
        let late = tokio::spawn({
            let writers = writers.clone();
            async move {
                sqlx::raw_sql(sqlx::AssertSqlSafe(insert("late", false)))
                    .execute(&writers)
                    .await
            }
        });
        waiting(pool, 2).await;
        held.commit().await.unwrap();
        let done = migration.await.unwrap().unwrap();
        late.await.unwrap().unwrap();

        assert!(done.steps.is_empty(), "{isolation}: {done:?}");
        for created in [
            schema_migrate::Object::Relation("shop.trades_count_deltas".into()),
            schema_migrate::Object::Function {
                schema: "shop".into(),
                name: "count_trades".into(),
            },
            schema_migrate::Object::Trigger {
                name: "trades_count_insert".into(),
                table: "shop.trades".into(),
            },
            schema_migrate::Object::Trigger {
                name: "trades_count_delete".into(),
                table: "shop.trades".into(),
            },
            schema_migrate::Object::Trigger {
                name: "trades_count_update".into(),
                table: "shop.trades".into(),
            },
            schema_migrate::Object::Trigger {
                name: "trades_count_truncate".into(),
                table: "shop.trades".into(),
            },
        ] {
            assert!(
                done.created.contains(&created),
                "{isolation}: {created:?}: {done:?}"
            );
        }
        // The seed's row (four mirrored and the held one, one local) and the
        // late writer's.
        assert_eq!(counts(pool).await, ((5, 2), (5, 2), 2), "{isolation}");
        assert!(
            schema_migrate::migrate(&migrator, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty(),
            "{isolation}: a second run creates and seeds nothing"
        );
        assert_eq!(
            counts(pool).await,
            ((5, 2), (5, 2), 2),
            "{isolation}: seeded once"
        );
        writers.close().await;
        migrator.close().await;
        db.close().await;
    }
}
