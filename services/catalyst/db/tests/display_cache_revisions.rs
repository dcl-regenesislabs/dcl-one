//! Commit and upgrade contracts for owner display revisions.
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
                panic!("display revision tests require CATALYST_TEST_DATABASE_URL in CI")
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
            "catalyst_test_lib_{}_display_{}",
            std::process::id(),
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

async fn revision(pool: &PgPool, owner: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT COALESCE((SELECT revision FROM {owner} WHERE singleton), 0)"
    )))
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn display_revisions_upgrade_preserves_rows_and_covers_every_statement_writer() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::raw_sql(
        "INSERT INTO worlds.worlds(name) VALUES ('revision.dcl.eth');
        DROP INDEX content.content_denylist_lower_id_idx;
        DROP TABLE worlds.index_revision CASCADE;
        DROP TABLE credits.packs_revision CASCADE;
        DROP TABLE shop.picks_revision CASCADE;
        DROP TABLE camera_reel.withheld_revision CASCADE;
        DROP FUNCTION worlds.advance_index_revision() CASCADE;
        DROP FUNCTION credits.advance_packs_revision() CASCADE;
        DROP FUNCTION shop.advance_picks_revision() CASCADE;
        DROP FUNCTION camera_reel.advance_withheld_revision() CASCADE;
        DELETE FROM meta.schema_steps WHERE step LIKE '0104%' OR step LIKE '0105%';",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let done = schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(!done.is_empty());
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM worlds.worlds WHERE name='revision.dcl.eth')",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(exists);
    let pointer_index: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pg_index WHERE indexrelid = 'content.content_denylist_lower_id_idx'::regclass AND indisvalid)"
    ).fetch_one(&db.pool).await.unwrap();
    assert!(pointer_index);
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    // Empty DML does not invalidate; TRUNCATE remains a conservative invalidation.
    for (table, owner, key) in [
        ("worlds.worlds", "worlds.index_revision", "name"),
        ("worlds.world_scenes", "worlds.index_revision", "world_name"),
        ("credits.packs", "credits.packs_revision", "sku"),
        ("shop.picks", "shop.picks_revision", "item_id"),
        (
            "camera_reel.withheld_blobs",
            "camera_reel.withheld_revision",
            "hash",
        ),
    ] {
        for statement in [
            format!("INSERT INTO {table} SELECT * FROM {table} WHERE false"),
            format!("UPDATE {table} SET {key}={key} WHERE false"),
            format!("DELETE FROM {table} WHERE false"),
            format!("TRUNCATE {table} CASCADE"),
        ] {
            let before = revision(&db.pool, owner).await;
            let truncates = statement.starts_with("TRUNCATE");
            sqlx::raw_sql(sqlx::AssertSqlSafe(statement))
                .execute(&db.pool)
                .await
                .unwrap();
            let after = revision(&db.pool, owner).await;
            assert_eq!(after > before, truncates, "{table}");
        }
    }
    db.close().await;
}

#[tokio::test]
async fn display_revision_changes_follow_commit_order_and_rollback() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let reader = PgPoolOptions::new()
        .max_connections(2)
        .connect_with((*db.pool.connect_options()).clone())
        .await
        .unwrap();
    let initial = revision(&reader, "worlds.index_revision").await;
    let mut first = db.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES ('first.dcl.eth')")
        .execute(&mut *first)
        .await
        .unwrap();
    assert_eq!(revision(&reader, "worlds.index_revision").await, initial);
    let second_pool = reader.clone();
    let second = tokio::spawn(async move {
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES ('second.dcl.eth')")
            .execute(&second_pool)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        !second.is_finished(),
        "the shared revision serializes writer commits"
    );
    first.commit().await.unwrap();
    second.await.unwrap();
    assert_eq!(
        revision(&reader, "worlds.index_revision").await,
        initial + 2
    );
    let mut rolled_back = db.pool.begin().await.unwrap();
    sqlx::query("DELETE FROM worlds.worlds WHERE name='first.dcl.eth'")
        .execute(&mut *rolled_back)
        .await
        .unwrap();
    rolled_back.rollback().await.unwrap();
    assert_eq!(
        revision(&reader, "worlds.index_revision").await,
        initial + 2
    );
    reader.close().await;
    db.close().await;
}

#[tokio::test]
async fn unchanged_world_writes_do_not_lock_or_advance_the_revision() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES ('unchanged.dcl.eth')")
        .execute(&db.pool)
        .await
        .unwrap();
    let before = revision(&db.pool, "worlds.index_revision").await;
    let mut lock = db.pool.begin().await.unwrap();
    sqlx::query("SELECT revision FROM worlds.index_revision FOR UPDATE")
        .execute(&mut *lock)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(1),
        sqlx::raw_sql(
            "UPDATE worlds.worlds SET name=name;
         UPDATE worlds.worlds SET updated_at=now(), title='settings-only';
         INSERT INTO worlds.worlds(name) VALUES ('unchanged.dcl.eth') ON CONFLICT DO NOTHING;
         DELETE FROM worlds.world_scenes WHERE false;",
        )
        .execute(&db.pool),
    )
    .await
    .expect("no-op statements must not lock the revision")
    .unwrap();
    lock.rollback().await.unwrap();
    assert_eq!(revision(&db.pool, "worlds.index_revision").await, before);
    sqlx::query("UPDATE worlds.worlds SET blocked_since=now()")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        revision(&db.pool, "worlds.index_revision").await,
        before + 1
    );
    db.close().await;
}

#[tokio::test]
async fn stamped_0104_upgrades_trigger_bodies_without_rewriting_its_receipt() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    let old = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0104_display_cache_revisions.sql"
    ));
    sqlx::raw_sql(old).execute(&db.pool).await.unwrap();
    for (table, trigger, function) in [
        (
            "worlds.worlds",
            "worlds_index_revision_changed",
            "worlds.advance_index_revision",
        ),
        (
            "worlds.world_scenes",
            "world_scenes_index_revision_changed",
            "worlds.advance_index_revision",
        ),
        (
            "shop.picks",
            "picks_picks_revision_changed",
            "shop.advance_picks_revision",
        ),
        (
            "credits.packs",
            "packs_packs_revision_changed",
            "credits.advance_packs_revision",
        ),
        (
            "camera_reel.withheld_blobs",
            "camera_withheld_revision",
            "camera_reel.advance_withheld_revision",
        ),
    ] {
        for suffix in ["insert", "update", "delete", "truncate"] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "DROP TRIGGER {trigger}_{suffix} ON {table}"
            )))
            .execute(&db.pool)
            .await
            .unwrap();
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE OR REPLACE TRIGGER {trigger} AFTER INSERT OR UPDATE OR DELETE OR TRUNCATE ON {table}
             FOR EACH STATEMENT EXECUTE FUNCTION {function}()"
        ))).execute(&db.pool).await.unwrap();
    }
    sqlx::raw_sql(
        "DELETE FROM meta.schema_steps WHERE step LIKE '0105%';
        INSERT INTO worlds.worlds(name) VALUES ('preserved.dcl.eth');",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let before = revision(&db.pool, "worlds.index_revision").await;
    schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    sqlx::query("UPDATE worlds.worlds SET name=name")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(revision(&db.pool, "worlds.index_revision").await, before);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM worlds.worlds WHERE name='preserved.dcl.eth'"
        )
        .fetch_one(&db.pool)
        .await
        .unwrap(),
        1
    );
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

#[test]
fn revision_replacement_bodies_match_the_fresh_schema() {
    let correction = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0105_display_revision_changes.sql"
    ));
    for function in [
        "worlds.advance_index_revision",
        "shop.advance_picks_revision",
        "credits.advance_packs_revision",
        "camera_reel.advance_withheld_revision",
    ] {
        let start = SCHEMA_SQL
            .find(&format!("CREATE FUNCTION {function}()"))
            .unwrap();
        let body = &SCHEMA_SQL[start..];
        let end = body.find("$$ LANGUAGE plpgsql;").unwrap() + "$$ LANGUAGE plpgsql;".len();
        let replacement = body[..end].replacen("CREATE FUNCTION", "CREATE OR REPLACE FUNCTION", 1);
        assert!(correction.contains(&replacement), "{function}");
    }
}
