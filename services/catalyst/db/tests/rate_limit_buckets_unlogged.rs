//! The shared rate limit buckets are unlogged on a new database and on one
//! stamped before the step that makes them so.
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
                panic!("the unlogged buckets upgrade requires CATALYST_TEST_DATABASE_URL in CI")
            }
            Err(_) => return None,
        };
        let options: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("catalyst_test_buckets_{}", uuid::Uuid::new_v4().simple());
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

const STEP: &str = "0116_rate_limit_buckets_unlogged";

/// `u` for an unlogged table, `p` for a logged one.
async fn persistence(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT relpersistence::text FROM pg_class \
         WHERE oid = 'ops.rate_limit_buckets'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_step_makes_existing_buckets_unlogged_and_keeps_their_rows() {
    let Some(db) = OwnedDatabase::new().await else {
        eprintln!("SKIP: the unlogged buckets upgrade needs CATALYST_TEST_DATABASE_URL");
        return;
    };
    let pool = &db.pool;
    assert_eq!(persistence(pool).await, "u", "a new database");

    // A database stamped before the step: a logged table with a bucket in it.
    sqlx::query("ALTER TABLE ops.rate_limit_buckets SET LOGGED")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(STEP)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ops.rate_limit_buckets (scope, key, full_at) \
         VALUES ('upgrade-test', '0xabc', timestamp '2030-01-01 00:00:00')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(persistence(pool).await, "p");

    let done = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(done.steps, [STEP]);
    assert_eq!(persistence(pool).await, "u");
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ops.rate_limit_buckets \
         WHERE scope = 'upgrade-test' AND key = '0xabc' \
           AND full_at = timestamp '2030-01-01 00:00:00'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(kept, 1, "the step keeps the rows");
    let indexes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_indexes \
         WHERE schemaname = 'ops' AND tablename = 'rate_limit_buckets'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(indexes, 2, "the primary key and the sweep's index");

    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}
