//! `ops.blob_handoff_pins` has fillfactor 70 on a fresh database. A database
//! that holds the table without it migrates, passes the schema status and
//! starts with its storage parameters untouched: no step sets a fillfactor,
//! and the operator's `ALTER TABLE` does.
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
                panic!("the handoff pins fillfactor test requires CATALYST_TEST_DATABASE_URL in CI")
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
            "catalyst_test_handoff_pins_{}",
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

const EXPIRY_INDEX: &str = "0133_blob_handoff_pins_expiry_index";

/// The table as first created: no storage parameter, an index on
/// `expires_at`, one pin.
const FIRST_SHAPE: &str = "DROP TABLE ops.blob_handoff_pins; \
     CREATE TABLE ops.blob_handoff_pins ( \
         namespace text NOT NULL, \
         cid text NOT NULL, \
         expires_at timestamp without time zone NOT NULL, \
         CONSTRAINT blob_handoff_pins_pkey PRIMARY KEY (namespace, cid), \
         CONSTRAINT blob_handoff_pins_namespace_check CHECK (length(namespace) BETWEEN 1 AND 64), \
         CONSTRAINT blob_handoff_pins_cid_check CHECK (length(cid) BETWEEN 1 AND 128)); \
     CREATE INDEX blob_handoff_pins_expires_at_idx ON ops.blob_handoff_pins (expires_at); \
     INSERT INTO ops.blob_handoff_pins (namespace, cid, expires_at) \
         VALUES ('content', 'bafkpinned', timezone('UTC', now()) + interval '1 hour');";

async fn storage_parameters(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT coalesce(reloptions, '{}') FROM pg_class \
         WHERE oid = 'ops.blob_handoff_pins'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_fresh_database_has_the_fillfactor_and_one_without_it_upgrades() {
    let Some(db) = OwnedDatabase::new().await else {
        eprintln!("SKIP: the handoff pins fillfactor test needs CATALYST_TEST_DATABASE_URL");
        return;
    };
    let pool = &db.pool;
    assert_eq!(storage_parameters(pool).await, ["fillfactor=70"]);

    sqlx::raw_sql(FIRST_SHAPE).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(EXPIRY_INDEX)
        .execute(pool)
        .await
        .unwrap();
    let before = schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(before.pending_steps, [EXPIRY_INDEX]);
    assert!(before.gaps.fatal().is_empty(), "{:?}", before.gaps.fatal());

    let done = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(done.steps, [EXPIRY_INDEX]);
    let after = schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(after.exit_code(), 0, "{:?}", after.lines());
    catalyst_db::bootstrap(pool)
        .await
        .expect("serve accepts the table at the default fillfactor");
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty(),
        "a second run applies nothing"
    );
    assert!(
        storage_parameters(pool).await.is_empty(),
        "migrate sets no fillfactor on an existing table"
    );
    let pins: i64 = sqlx::query_scalar("SELECT count(*) FROM ops.blob_handoff_pins")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(pins, 1, "the pin survives the upgrade");

    // The operator's statement, as DATABASE.md gives it.
    sqlx::raw_sql("ALTER TABLE ops.blob_handoff_pins SET (fillfactor = 70);")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(storage_parameters(pool).await, ["fillfactor=70"]);
    assert_eq!(
        schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .exit_code(),
        0
    );
    db.close().await;
}
