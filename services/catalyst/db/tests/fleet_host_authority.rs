//! Upgrade and concurrency contracts for host authority recovery.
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
                panic!("host authority requires CATALYST_TEST_DATABASE_URL in CI")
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
            "catalyst_test_host_authority_{}",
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

#[tokio::test]
async fn host_authority_upgrade_preserves_completed_rechecks_and_worlds() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::raw_sql("INSERT INTO worlds.worlds(name,title) VALUES('kept.dcl.eth','kept');
        INSERT INTO social.world_access_rechecks(world_name,next_attempt_at) VALUES('kept.dcl.eth','infinity');
        DROP TRIGGER worlds_host_access_change ON worlds.worlds;
        DROP FUNCTION worlds.scene_host_access_revision(text);
        DROP FUNCTION worlds.queue_host_access_change();
        DELETE FROM meta.schema_steps WHERE step='0102_fleet_host_authority';")
        .execute(&db.pool).await.unwrap();
    let before: uuid::Uuid = sqlx::query_scalar(
        "SELECT revision FROM social.world_access_rechecks WHERE world_name='kept.dcl.eth'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    let facts:(String,uuid::Uuid,bool)=sqlx::query_as("SELECT w.title,q.revision,q.next_attempt_at='infinity' FROM worlds.worlds w JOIN social.world_access_rechecks q ON q.world_name=w.name WHERE w.name='kept.dcl.eth'").fetch_one(&db.pool).await.unwrap();
    assert_eq!(facts, ("kept".to_owned(), before, true));
    sqlx::query("UPDATE worlds.worlds SET title='new title' WHERE name='kept.dcl.eth'")
        .execute(&db.pool)
        .await
        .unwrap();
    let same: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT worlds.scene_host_access_revision('kept.dcl.eth')")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(same, Some(before));
    sqlx::query("UPDATE worlds.worlds SET access_type='allow-list' WHERE name='kept.dcl.eth'")
        .execute(&db.pool)
        .await
        .unwrap();
    let changed:(uuid::Uuid,bool)=sqlx::query_as("SELECT revision,next_attempt_at<='infinity' AND next_attempt_at<timezone('UTC',now())+interval '1 minute' FROM social.world_access_rechecks WHERE world_name='kept.dcl.eth'").fetch_one(&db.pool).await.unwrap();
    assert_ne!(changed.0, before);
    assert!(changed.1);
    db.close().await;
}

#[tokio::test]
async fn access_revision_is_transactional_and_a_blocked_read_releases_its_pool_slot() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES('changes.dcl.eth')")
        .execute(&db.pool)
        .await
        .unwrap();
    let mut edit = db.pool.begin().await.unwrap();
    sqlx::query("UPDATE worlds.worlds SET access_type='allow-list' WHERE name='changes.dcl.eth'")
        .execute(&mut *edit)
        .await
        .unwrap();
    let outside: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT worlds.scene_host_access_revision('changes.dcl.eth')")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(outside.is_none());
    edit.rollback().await.unwrap();
    let still: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT worlds.scene_host_access_revision('changes.dcl.eth')")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(still.is_none());
    let reader = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*db.pool.connect_options()).clone())
        .await
        .unwrap();
    let mut held = db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE social.world_access_rechecks IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let began = std::time::Instant::now();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        sqlx::query_scalar::<_, Option<uuid::Uuid>>(
            "SELECT worlds.scene_host_access_revision('changes.dcl.eth')",
        )
        .fetch_one(&reader),
    )
    .await
    .unwrap();
    assert_eq!(
        result
            .unwrap_err()
            .as_database_error()
            .unwrap()
            .code()
            .as_deref(),
        Some("55P03")
    );
    assert!(began.elapsed() < std::time::Duration::from_secs(2));
    let setting: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&reader)
        .await
        .unwrap();
    assert_eq!(setting, "0");
    held.rollback().await.unwrap();
    reader.close().await;
    db.close().await;
}

#[test]
fn fleet_authority_steps_are_accepted_by_the_actual_migration_linter() {
    let steps = schema_migrate::parse_steps(MIGRATIONS_SQL);
    schema_migrate::lint_steps(&steps)
        .expect("all embedded steps must be executable before any database change");
    assert!(
        steps
            .iter()
            .any(|step| step.name == "0102_fleet_host_authority")
    );
}

#[tokio::test]
async fn presenter_objects_upgrade_populated_state_and_preserve_authority_on_repeat() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::raw_sql("INSERT INTO worlds.worlds(name,title) VALUES('presenter-upgrade.dcl.eth','kept');
        INSERT INTO social.scene_admins(place_id,admin_address,added_by) VALUES('0,0','0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb');
        DROP TABLE social.room_presenters;
        DROP TABLE social.room_metadata_projection;")
        .execute(&db.pool).await.unwrap();
    schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    let kept: String = sqlx::query_scalar(
        "SELECT title FROM worlds.worlds WHERE name='presenter-upgrade.dcl.eth'",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(kept, "kept");
    let admins: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.scene_admins WHERE place_id='0,0'")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(admins, 1);
    sqlx::raw_sql("INSERT INTO social.room_metadata_projection(room_name,room_sid) VALUES('scene:upgrade:room','RM_kept');
        INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled,manual_revision,suppressed_sid,observed_suppressed_sid)
        VALUES('scene:upgrade:room','RM_kept','presenter',false,3,'PA_admitted','PA_observed');")
        .execute(&db.pool).await.unwrap();
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    let preserved:(bool,i64,String,String)=sqlx::query_as("SELECT enabled,manual_revision,suppressed_sid,observed_suppressed_sid FROM social.room_presenters WHERE room_name='scene:upgrade:room'")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        preserved,
        (false, 3, "PA_admitted".to_owned(), "PA_observed".to_owned())
    );
    db.close().await;
}

#[tokio::test]
async fn lobby_objects_upgrade_populated_state_and_never_reseed_on_repeat() {
    let Some(db) = OwnedDatabase::new().await else {
        return;
    };
    sqlx::raw_sql("INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES('kept','wallet','owner'); DROP TABLE social.world_lobby_members; DROP TABLE social.world_lobby_metadata;")
        .execute(&db.pool).await.unwrap();
    schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO social.world_lobby_metadata(room_name,initialized,revision,removal_cutoff) VALUES('world-kept.dcl.eth',true,7,'2026-12-01'); INSERT INTO social.world_lobby_members(room_name,field,address,enabled,explicit_at) VALUES('world-kept.dcl.eth','sceneAdmins','wallet',true,'2026-12-02');")
        .execute(&db.pool).await.unwrap();
    assert!(
        schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    let kept:(bool,i64,i64,i64)=sqlx::query_as("SELECT initialized,revision,(SELECT count(*) FROM social.world_lobby_members),(SELECT count(*) FROM social.scene_bans WHERE place_id='kept') FROM social.world_lobby_metadata WHERE room_name='world-kept.dcl.eth'")
        .fetch_one(&db.pool).await.unwrap();
    assert_eq!(kept, (true, 7, 1, 1));
    db.close().await;
}
