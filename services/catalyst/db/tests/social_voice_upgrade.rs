//! Upgrade genuinely prepared v2 facts through the composed v3 release and
//! production additive executor, retaining the historical migration ledger.
#![allow(clippy::unwrap_used, reason = "test support")]
use catalyst_db::{MIGRATIONS_SQL, SCHEMA_SQL, schema_migrate};
use sha2::{Digest, Sha256};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
const STEP: &str = "0020_social_voice_notifications";
/// The steps a prepared version-2 database has not recorded.
const PREPARED_PENDING_STEPS: [&str; 38] = [
    "0018_event_hook_compatibility",
    "0019_event_hook_admin_priority",
    "0023_social_referral_pending_reward",
    "0024_social_referral_reward_receipt",
    "0025_social_referral_login_received_at",
    "0026_content_snapshots_outdated",
    "0027_land_authz_cleared_legs",
    "0028_shop_items_search_text",
    "0029_explore_parity",
    "0030_explore_read_columns",
    "0032_shop_sales_index",
    "0033_explore_recurrence_one_pass",
    "0034_shop_bid_invalidated",
    "0035_explore_mirror_adopted_at",
    "0036_credits_authorization_request_digest",
    "0037_social_badges_catalog_parity",
    "0038_social_badge_processor",
    "0039_worlds_set_here",
    "0040_shop_nft_event_tx_hash",
    "0041_social_federation_entry_privacy",
    "0042_economy_relay_free_calls",
    "0043_credits_captcha_generated_at",
    "0044_camera_reel_image_content_type",
    "0045_camera_reel_original_filename",
    "0046_player_report_evidence_source_key",
    "0047_shop_sale_notification_producers",
    "0048_broker_purchases_write_ahead",
    "0049_land_authz_cursor_block_hash",
    "0050_explore_poster_avif",
    "0051_explore_auth_identity_request_id",
    "0052_shop_committee_index",
    "0053_shop_bid_received_producer",
    "0054_shop_chain_cursor_ownership",
    "0055_shop_chain_cursor_divergence",
    "0056_signatures_rental_cancel_reason",
    "0057_worlds_thumbnail_alias_expiry",
    "0058_streaming_notification_recipients",
    "0059_shop_sepolia_rentals_index",
];
const PREPARED_V2: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/services/catalyst/tests/fixtures/schema/v2-prepared-c1fab3991.sql"
));
const RELEASE_V3: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v3-private-voice-pending.sql"
));
const VOICE_FACTS: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v3/41_social_voice_notifications.sql"
));

const PRIVATE_INDEXES: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v3/42_social_private_voice_indexes.sql"
));
fn release_v3() -> String {
    // SQLx executes the SQL transaction; psql owns this client-side setting.
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(RELEASE_V3.matches(stop_on_error).count(), 1);
    let mut release = RELEASE_V3.replace(stop_on_error, "");
    for (directive, canonical) in [
        ("\\ir v3/41_social_voice_notifications.sql", VOICE_FACTS),
        (
            "\\ir v3/42_social_private_voice_indexes.sql",
            PRIVATE_INDEXES,
        ),
    ] {
        assert_eq!(release.matches(directive).count(), 1);
        release = release.replace(directive, canonical);
    }
    release
}

struct Database {
    pool: PgPool,
    admin: PgPool,
    name: String,
    options: PgConnectOptions,
}
impl Database {
    async fn new() -> Option<Self> {
        Self::with_schema(PREPARED_V2).await
    }
    async fn with_schema(schema: &str) -> Option<Self> {
        let url = std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
        let options: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!(
            "catalyst_test_lib_{}_social_voice_{}",
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let options = options
            .database(&name)
            .options([("TimeZone", "UTC"), ("search_path", "content,meta")]);
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.clone())
            .await
            .unwrap();
        // Captured from c1fab3991's real v2 release and additive executor; the
        // provenance manifest beside the fixture pins these bytes and ledger.
        assert_eq!(
            hex::encode(Sha256::digest(PREPARED_V2.as_bytes())),
            "3242308447fdc6294c7c100d1265eaba911f56dfaf1c03a463dcfc542c6328c6"
        );
        // One capture import at a time per process, like `apply_schema`: each
        // runs as one implicit transaction holding about 3,000 object locks
        // until commit, so overlapping imports exhaust a default cluster's
        // shared lock table ("out of shared memory").
        {
            static IMPORTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
            let _one_at_a_time = IMPORTING.lock().await;
            sqlx::raw_sql(sqlx::AssertSqlSafe(schema.to_owned()))
                .execute(&pool)
                .await
                .unwrap();
        }
        Some(Self {
            pool,
            admin,
            name,
            options,
        })
    }
    /// Waits until this database has exactly `expected` client sessions.
    /// `PgPool::close` returns once it has sent each connection's Terminate;
    /// the server process leaves `pg_stat_activity` when it exits, after that.
    async fn await_client_sessions(&self, expected: i64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let sessions: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = $1 AND {}",
                schema_migrate::CLIENT_SESSION
            )))
            .bind(&self.name)
            .fetch_one(&self.admin)
            .await
            .unwrap();
            if sessions == expected {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{sessions} client sessions remain, expected {expected}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    async fn close(self) {
        self.pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH(FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await
        .unwrap();
        self.admin.close().await;
    }
}
#[tokio::test]
async fn existing_trade_item_keys_follow_their_assets_after_upgrade() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    catalyst_db::apply_schema(pool).await.unwrap();
    sqlx::raw_sql(
        "DROP TRIGGER trade_item_parent_contract ON shop.trade_assets_item;
        DROP FUNCTION shop.trade_item_parent_contract();
        ALTER TABLE shop.trade_assets_item DROP COLUMN contract_address;
        ALTER TABLE shop.trade_assets DROP CONSTRAINT trade_assets_id_contract_key;
        DELETE FROM meta.schema_steps WHERE step='0119_shop_trade_item_contract';",
    )
    .execute(pool)
    .await
    .unwrap();
    // Before 0119 every item-detail update journals its old and new assets.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION shop.note_trade_listing_asset_details_moved() RETURNS trigger
        LANGUAGE plpgsql AS $$
        BEGIN
            IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
                INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
            ELSE
                INSERT INTO shop.trade_listing_dirty (network, kind, asset_id)
                SELECT n.network, 'asset', w.asset_id
                FROM (SELECT o.asset_id FROM old_rows o UNION SELECT n.asset_id FROM new_rows n) w
                CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
            END IF;
            RETURN NULL;
        END;
        $$;",
    )
    .execute(pool)
    .await
    .unwrap();
    let asset: uuid::Uuid = sqlx::query_scalar("WITH t AS (
        INSERT INTO shop.trades(network,chain_id,signature,hashed_signature,checks,signer,type,expires_at,effective_since)
        VALUES ('MATIC',137,'signature','hash','{}','seller','public_item_order',now(),now()) RETURNING id),
        a AS (INSERT INTO shop.trade_assets(trade_id,direction,asset_type,contract_address)
        SELECT id,'sent',4,'first' FROM t RETURNING id)
        INSERT INTO shop.trade_assets_item(asset_id,item_id) SELECT id,'7' FROM a RETURNING asset_id")
        .fetch_one(pool).await.unwrap();
    let journal = "SELECT id, network, kind FROM shop.trade_listing_dirty ORDER BY id";
    let before: Vec<(i64, String, String)> = sqlx::query_as(journal).fetch_all(pool).await.unwrap();
    assert!(!before.is_empty());
    let changes = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(changes.steps, ["0119_shop_trade_item_contract"]);
    let after: Vec<(i64, String, String)> = sqlx::query_as(journal).fetch_all(pool).await.unwrap();
    assert_eq!(after, before);
    sqlx::query("UPDATE shop.trade_assets_item SET item_id='8' WHERE asset_id=$1")
        .bind(asset)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM shop.trade_listing_dirty WHERE id>$1 AND kind='asset' AND asset_id=$2",
        )
        .bind(before.last().unwrap().0)
        .bind(asset)
        .fetch_one(pool)
        .await
        .unwrap(),
        2
    );
    let key =
        "SELECT contract_address FROM shop.trade_assets_item WHERE asset_id=$1 AND item_id='8'";
    assert_eq!(
        sqlx::query_scalar::<_, String>(key)
            .bind(asset)
            .fetch_one(pool)
            .await
            .unwrap(),
        "first"
    );
    sqlx::query("UPDATE shop.trade_assets SET contract_address='second' WHERE id=$1")
        .bind(asset)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>(key)
            .bind(asset)
            .fetch_one(pool)
            .await
            .unwrap(),
        "second"
    );
    sqlx::query("DELETE FROM shop.trade_assets WHERE id=$1")
        .bind(asset)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, String>(key)
            .bind(asset)
            .fetch_optional(pool)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

/// `shop.nft` from before its autovacuum settings: the step sets on an
/// existing database what the bootstrap's `WITH (...)` declares, and a second
/// migration applies nothing.
#[tokio::test]
async fn the_nft_autovacuum_settings_reach_an_existing_database() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    catalyst_db::apply_schema(pool).await.unwrap();
    let options = || async move {
        let mut options: Vec<String> = sqlx::query_scalar(
            "SELECT coalesce(reloptions, '{}') FROM pg_class WHERE oid = 'shop.nft'::regclass",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        options.sort();
        options
    };
    let fresh = options().await;
    assert_eq!(
        fresh,
        [
            "autovacuum_analyze_scale_factor=0",
            "autovacuum_analyze_threshold=10000",
            "autovacuum_vacuum_insert_scale_factor=0",
            "autovacuum_vacuum_insert_threshold=10000",
            "autovacuum_vacuum_scale_factor=0",
            "autovacuum_vacuum_threshold=10000",
        ]
    );
    sqlx::raw_sql(
        "ALTER TABLE shop.nft RESET (autovacuum_vacuum_scale_factor, autovacuum_vacuum_threshold,
             autovacuum_vacuum_insert_scale_factor, autovacuum_vacuum_insert_threshold,
             autovacuum_analyze_scale_factor, autovacuum_analyze_threshold);
        DELETE FROM meta.schema_steps WHERE step='0122_shop_nft_autovacuum';",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(options().await.is_empty());
    let changes = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(changes.steps, ["0122_shop_nft_autovacuum"]);
    assert_eq!(options().await, fresh);
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

/// LAND offers that predate `map_mana`: the step adds the column and keeps
/// the rows, and the object pass then adds the map's indexes over it.
#[tokio::test]
async fn the_land_offers_gain_their_map_column_on_upgrade() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    catalyst_db::apply_schema(pool).await.unwrap();
    sqlx::raw_sql(
        "DROP INDEX shop.land_listing_map_expires_idx, shop.land_listing_map_effective_idx,
             shop.land_listing_map_mirrored_idx, shop.land_listing_map_verdict_idx;
        ALTER TABLE shop.land_listing DROP COLUMN map_mana;
        DELETE FROM meta.schema_steps WHERE step='0121_shop_land_listing_map_mana';
        INSERT INTO shop.land_listing (kind, token_address, token_id, category, owner, order_id, legacy_expires_at, generation)
        VALUES ('legacy', '0x01', 1, 'parcel', '0x02', 'o1', 1, 1);",
    )
    .execute(pool)
    .await
    .unwrap();
    let changes = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(changes.steps, ["0121_shop_land_listing_map_mana"]);
    let (rows, column, indexes): (i64, bool, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM shop.land_listing),
                EXISTS (SELECT 1 FROM information_schema.columns
                        WHERE table_schema = 'shop' AND table_name = 'land_listing' AND column_name = 'map_mana'),
                (SELECT count(*) FROM pg_indexes WHERE schemaname = 'shop' AND indexname LIKE 'land_listing_map_%')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((rows, column, indexes), (1, true, 4));
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

/// A database from before the profile ownership index, already holding a
/// 4,096-byte `wearable_id`: the migration builds the index concurrently
/// over it (it holds bounded columns only); a second long row still writes;
/// an index prebuilt concurrently with the layout's definition is kept, and
/// one prebuilt without `transferred_block >= 0` is built again.
#[tokio::test]
async fn the_nft_owner_items_index_reaches_an_existing_database_with_long_wearable_ids() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    catalyst_db::apply_schema(pool).await.unwrap();
    let long_row = |token: i64| {
        format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '0x00000000000000000000000000000000000000e1', {token}, '0x00000000000000000000000000000000000000aa', \
                 string_agg(md5((k * {token})::text), '' ORDER BY k), 1, 0, 1, 0, 0 FROM generate_series(1, 128) k"
        )
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP INDEX shop.nft_owner_items_idx; {};",
        long_row(1)
    )))
    .execute(pool)
    .await
    .unwrap();
    let valid = "SELECT coalesce((SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass('shop.nft_owner_items_idx')), false)";
    assert!(
        !sqlx::query_scalar::<_, bool>(valid)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let changes = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(changes.steps.is_empty(), "{:?}", changes.steps);
    assert_eq!(
        changes.built_concurrently,
        [schema_migrate::Object::Index(
            "shop.nft_owner_items_idx".into()
        )]
    );
    assert!(
        sqlx::query_scalar::<_, bool>(valid)
            .fetch_one(pool)
            .await
            .unwrap(),
        "the migration built the index over the long row"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(long_row(2)))
        .execute(pool)
        .await
        .unwrap();
    // An operator's concurrent prebuild of the layout's definition: kept.
    sqlx::query("DROP INDEX shop.nft_owner_items_idx")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE INDEX CONCURRENTLY nft_owner_items_idx ON shop.nft (owner, network, contract_address, item_id) \
         INCLUDE (transferred_block, transferred_log, token_id) WHERE owner IS NOT NULL AND transferred_block >= 0",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        sqlx::query_scalar::<_, bool>(valid)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    // A prebuild without `transferred_block >= 0`: built again to the layout's.
    sqlx::raw_sql(
        "DROP INDEX shop.nft_owner_items_idx; \
         CREATE INDEX nft_owner_items_idx ON shop.nft (owner, network, contract_address, item_id) \
         INCLUDE (transferred_block, transferred_log, token_id) WHERE owner IS NOT NULL",
    )
    .execute(pool)
    .await
    .unwrap();
    let rebuilt = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(
        rebuilt.built_concurrently,
        [schema_migrate::Object::Index(
            "shop.nft_owner_items_idx".into()
        )]
    );
    let def: String =
        sqlx::query_scalar("SELECT pg_get_indexdef('shop.nft_owner_items_idx'::regclass)")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(def.contains("transferred_block >= 0"), "{def}");
    db.close().await;
}

/// A database from before the place catalogue's source and local-upstream
/// indexes: the migration builds both concurrently, with no step, and a
/// second migration finds nothing to do.
#[tokio::test]
async fn the_place_source_indexes_reach_an_existing_database_concurrently() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    catalyst_db::apply_schema(pool).await.unwrap();
    sqlx::raw_sql(
        "DROP INDEX explore.place_source_fetched_idx; DROP INDEX explore.place_local_upstream_idx; \
         INSERT INTO explore.place (id, base_position, raw, origin) VALUES \
           ('derived-0-0', '0,0', '{\"source\": \"content\"}', 'local'), \
           ('left-upstream', '1,1', '{\"local\": true}', 'upstream');",
    )
    .execute(pool)
    .await
    .unwrap();
    let changes = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(changes.steps.is_empty(), "{:?}", changes.steps);
    let mut built = changes.built_concurrently.clone();
    built.sort_by_key(|o| format!("{o:?}"));
    assert_eq!(
        built,
        [
            schema_migrate::Object::Index("explore.place_local_upstream_idx".into()),
            schema_migrate::Object::Index("explore.place_source_fetched_idx".into()),
        ]
    );
    let valid: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_index WHERE indisvalid AND indexrelid IN \
           (to_regclass('explore.place_source_fetched_idx'), to_regclass('explore.place_local_upstream_idx'))",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(valid, 2);
    let partial: bool = sqlx::query_scalar(
        "SELECT indpred IS NOT NULL FROM pg_index \
         WHERE indexrelid = 'explore.place_source_fetched_idx'::regclass",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        !partial,
        "place_source_fetched_idx must not be partial: the planner uses an expression's \
         statistics only from a non-partial index, and without them a node that derives \
         most scenes reads the derive's primary-key lookups through a partial one"
    );
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    db.close().await;
}

#[tokio::test]
async fn pending_builder_terms_acceptance_survives_claim_upgrade_and_replay() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    let pool = &db.pool;
    let step = "0118_builder_terms_forward_claim";
    catalyst_db::apply_schema(pool).await.unwrap();
    sqlx::query("ALTER TABLE builder.terms_acceptances DROP COLUMN forward_claim")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(step)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO builder.terms_acceptances (id, collection_id, signer, event, body, attempts, next_attempt_at)
         VALUES (gen_random_uuid(), gen_random_uuid(), 'creator', 'publish_collection_tos',
                 '{\"email\":\"creator@example.org\"}', 5, '2026-12-01 03:04:05')",
    )
    .execute(pool)
    .await
    .unwrap();
    let before: String =
        sqlx::query_scalar("SELECT to_jsonb(t)::text FROM builder.terms_acceptances t")
            .fetch_one(pool)
            .await
            .unwrap();
    let applied = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(applied.steps, [step]);
    let replay = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(replay.is_empty());
    let after: (String, Option<uuid::Uuid>) = sqlx::query_as(
        "SELECT (to_jsonb(t) - 'forward_claim')::text, forward_claim FROM builder.terms_acceptances t",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(after, (before, None));
    db.close().await;
}

#[tokio::test]
async fn earlier_webhook_retry_receipt_survives_the_renumbered_noop() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    catalyst_db::apply_schema(&db.pool).await.unwrap();
    let pool = &db.pool;
    // Model an installation that applied the identical retry SQL under both
    // earlier names, retaining each hash, origin and application time.
    sqlx::query("UPDATE meta.schema_steps SET step='0106_livekit_webhook_retry',created_fresh=false,applied_at='2026-12-01 01:02:03' WHERE step='0108_livekit_webhook_retry'")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO meta.schema_steps(step,sha256,created_fresh,applied_at) SELECT '0107_livekit_webhook_retry',sha256,false,'2026-12-02 01:02:03' FROM meta.schema_steps WHERE step='0106_livekit_webhook_retry'")
        .execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,session,superseded,required_receivers,accepted_receivers,retain_until,storage_bytes,attempts) VALUES('preserved','{\"event\":\"participant_joined\"}','{\"participant_sid\":\"PA_preserved\"}',false,3,1,123456789,345,17)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_effects(event_id,effect,payload,attempts) VALUES('preserved','room_event','[[1,2,3],true]',7)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_budget(singleton,events,payload_bytes) VALUES(true,1,345)").execute(pool).await.unwrap();
    let facts = "SELECT jsonb_build_array(to_jsonb(e),(SELECT jsonb_agg(to_jsonb(f)) FROM social.livekit_webhook_effects f WHERE f.event_id=e.event_id),(SELECT to_jsonb(b) FROM social.livekit_webhook_budget b WHERE singleton))::text FROM social.livekit_webhook_events e WHERE e.event_id='preserved'";
    let before: String = sqlx::query_scalar(facts).fetch_one(pool).await.unwrap();
    let ledger = "SELECT step,sha256,created_fresh,applied_at FROM meta.schema_steps ORDER BY step";
    let before_ledger: Vec<(String, String, bool, chrono::NaiveDateTime)> =
        sqlx::query_as(ledger).fetch_all(pool).await.unwrap();
    for name in ["0106_livekit_webhook_retry", "0107_livekit_webhook_retry"] {
        assert!(before_ledger.iter().any(|row| row.0 == name));
    }
    let migrated = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(migrated.steps, ["0108_livekit_webhook_retry"]);
    assert_eq!(
        sqlx::query_scalar::<_, String>(facts)
            .fetch_one(pool)
            .await
            .unwrap(),
        before
    );
    let after_ledger: Vec<(String, String, bool, chrono::NaiveDateTime)> =
        sqlx::query_as(ledger).fetch_all(pool).await.unwrap();
    assert_eq!(after_ledger.len(), before_ledger.len() + 1);
    for row in &before_ledger {
        assert!(
            after_ledger.contains(row),
            "historical receipt changed: {row:?}"
        );
    }
    let recorded = after_ledger
        .iter()
        .find(|row| row.0 == "0108_livekit_webhook_retry")
        .unwrap();
    let earlier = before_ledger
        .iter()
        .find(|row| row.0 == "0106_livekit_webhook_retry")
        .unwrap();
    assert_eq!(recorded.1, earlier.1, "the SQL bytes are identical");
    assert!(!recorded.2);
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sqlx::query_as::<_, (String, String, bool, chrono::NaiveDateTime)>(ledger)
            .fetch_all(pool)
            .await
            .unwrap(),
        after_ledger
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(facts)
            .fetch_one(pool)
            .await
            .unwrap(),
        before
    );
    db.close().await;
}

#[tokio::test]
async fn populated_webhook_retry_upgrade_preserves_receipts_and_replays_once() {
    let Some(db) = Database::with_schema("").await else {
        return;
    };
    catalyst_db::apply_schema(&db.pool).await.unwrap();
    let pool = &db.pool;
    // This disposable fixture models the schema stamped before the retry column.
    sqlx::raw_sql("ALTER TABLE social.livekit_webhook_events DROP COLUMN attempts; DELETE FROM meta.schema_steps WHERE step='0108_livekit_webhook_retry';").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_events(event_id,payload,session,superseded,required_receivers,accepted_receivers,retain_until,storage_bytes) VALUES('preserved','{\"event\":\"participant_joined\"}','{\"participant_sid\":\"PA_preserved\"}',false,3,1,123456789,345)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_effects(event_id,effect,payload,attempts) VALUES('preserved','room_event','[[1,2,3],true]',7)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.livekit_webhook_budget(singleton,events,payload_bytes) VALUES(true,1,345)").execute(pool).await.unwrap();
    let facts = "SELECT jsonb_build_array(e.event_id,e.payload,e.session,e.superseded,e.required_receivers,e.accepted_receivers,e.completed,e.claim,e.claimed_until,e.retry_at,e.created_at,e.retain_until,e.storage_bytes,(SELECT jsonb_agg(to_jsonb(f)) FROM social.livekit_webhook_effects f WHERE f.event_id=e.event_id),(SELECT to_jsonb(b) FROM social.livekit_webhook_budget b WHERE singleton))::text FROM social.livekit_webhook_events e WHERE e.event_id='preserved'";
    let before: String = sqlx::query_scalar(facts).fetch_one(pool).await.unwrap();
    let started = std::time::Instant::now();
    let migrated = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    eprintln!(
        "populated webhook retry migration: one receipt, one effect, {:?}",
        started.elapsed()
    );
    assert_eq!(migrated.steps, ["0108_livekit_webhook_retry"]);
    assert_eq!(
        sqlx::query_scalar::<_, String>(facts)
            .fetch_one(pool)
            .await
            .unwrap(),
        before
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT attempts FROM social.livekit_webhook_events WHERE event_id='preserved'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    sqlx::query("UPDATE social.livekit_webhook_events SET attempts=17 WHERE event_id='preserved'")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i32>(
            "SELECT attempts FROM social.livekit_webhook_events WHERE event_id='preserved'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        17
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(facts)
            .fetch_one(pool)
            .await
            .unwrap(),
        before
    );
    db.close().await;
}

#[tokio::test]
async fn populated_voice_notification_upgrade_preserves_facts_and_replays_its_ledger() {
    let Some(db) = Database::new().await else {
        return;
    };
    let pool = &db.pool;
    let id = uuid::Uuid::new_v4();
    let owner = "0x1111111111111111111111111111111111111111";
    sqlx::query(
        "INSERT INTO social.communities(id,name,owner_address) VALUES($1,'Existing community',$2)",
    )
    .bind(id)
    .bind(owner)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO social.community_members(community_id,member_address,role) VALUES($1,$2,'owner')").bind(id).bind(owner).execute(pool).await.unwrap();
    let call = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,'0x2222222222222222222222222222222222222222')")
        .bind(call).bind(owner).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.private_voice_chat_participants(call_id,address,status) VALUES($1,$2,'connected')")
        .bind(call).bind(owner).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.community_voice_chat_users(community_id,address,is_moderator,status,sid) VALUES($1,$2,true,'connected','PA_existing')")
        .bind(id).bind(owner).execute(pool).await.unwrap();
    let voice_facts_sql = "SELECT jsonb_agg(fact ORDER BY fact::text)::text FROM (SELECT to_jsonb(p)-'webhook_version' AS fact FROM social.private_voice_chat_participants p UNION ALL SELECT to_jsonb(c)-'webhook_version' FROM social.community_voice_chat_users c) facts";
    let voice_facts: String = sqlx::query_scalar(voice_facts_sql)
        .fetch_one(pool)
        .await
        .unwrap();
    // Null facts remain absent; live and expired generations retain their exact
    // scope, UUID and TTL without refreshing either during the release.
    sqlx::raw_sql("INSERT INTO social.communities(id,name,owner_address,voice_notification_scope,voice_notification_generation,voice_notification_expires_at) VALUES ('a1111111-b111-4111-8111-e11111111111','Live generation','owner','all','11111111-1111-4111-8111-111111111111','2100-01-02 03:04:05.123456'),('a2222222-b222-4222-8222-e22222222222','Expired generation','owner','members','22222222-2222-4222-8222-222222222222','2000-01-02 03:04:05.654321')")
        .execute(pool)
        .await
        .unwrap();
    let facts_sql = "SELECT jsonb_agg(to_jsonb(c)-'voice_notification_scope'-'voice_notification_generation'-'voice_notification_expires_at' ORDER BY id)::text FROM social.communities c";
    let facts: String = sqlx::query_scalar(facts_sql).fetch_one(pool).await.unwrap();
    let notifications: String = sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(id::text,id,voice_notification_scope,voice_notification_generation,voice_notification_expires_at) ORDER BY id)::text FROM social.communities WHERE voice_notification_generation IS NOT NULL").fetch_one(pool).await.unwrap();
    let ledger_sql =
        "SELECT step,sha256,created_fresh,applied_at FROM meta.schema_steps ORDER BY step";
    let before: Vec<(String, String, bool, chrono::NaiveDateTime)> =
        sqlx::query_as(ledger_sql).fetch_all(pool).await.unwrap();
    let source = schema_migrate::parse_steps(MIGRATIONS_SQL)
        .into_iter()
        .find(|step| step.name == STEP)
        .unwrap();
    assert!(
        before
            .iter()
            .any(|(step, sha256, fresh, _)| { step == STEP && sha256 == &source.sha256 && !fresh })
    );
    let invalid =
        sqlx::query("UPDATE social.communities SET voice_notification_scope='all' WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap_err();
    assert_eq!(
        invalid.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    assert!(matches!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL).await,
        Err(schema_migrate::MigrateError::Incompatible { version: 2, .. })
    ));
    // Expand psql's include from the same canonical bytes as fresh bootstrap.
    sqlx::raw_sql(sqlx::AssertSqlSafe(release_v3()))
        .execute(pool)
        .await
        .unwrap();
    let expected_steps: Vec<_> = PREPARED_PENDING_STEPS
        .into_iter()
        .chain([
            "0060_shop_third_party_registry_index",
            "0061_content_processed_snapshot_types",
            "0062_shop_estate_repair_reset",
            "0063_shop_collections_index",
            "0064_shop_sale_accounting",
            "0065_shop_collections_projection",
            "0066_map_grid_change_marks",
            "0067_rental_asset_membership_block",
            "0068_shop_bid_fingerprint",
            "0069_shop_trade_digest",
            "0070_shop_mirror_chain",
            "0071_shop_testnet_sale_and_trade_venues",
            "0072_shop_verified_item_rows",
            "0073_land_authz_transfer_parties",
            "0078_shop_nft_last_sale",
            "0079_credits_seasonal_visit_goals",
            "0080_builder_scenes_retired",
            "0081_shop_items_content_hash",
            "0082_builder_collection_flags_retired",
            "0083_builder_collection_listings",
            "0084_builder_item_contents_order",
            "0085_builder_item_contents_named_by",
            "0086_builder_item_video_named_by",
            "0087_builder_collection_lock",
            "0088_builder_collection_forum",
            "0089_builder_collection_forum_claim",
            "0090_builder_linked_publications_retired",
            "0091_builder_uploaded_video_size",
            "0092_builder_validation_retry",
            "0093_builder_slot_cheques_outlive_collections",
            "0094_shop_historical_holdings",
            "0095_builder_collection_contract_lowercase",
            "0096_credits_revocation_recorded_sends",
            "0097_builder_uploaded_video_checked",
            "0098_shop_curation_strict",
            "0099_credits_publication_fee_line",
            "0101_shop_escrow_name_recorded_sends",
            "0102_fleet_host_authority",
            "0103_livekit_webhook_sessions",
            "0104_display_cache_revisions",
            "0105_display_revision_changes",
            "0106_explore_place_ranking_highlighted_image",
            "0107_explore_place_ingestion_notices",
            "0108_livekit_webhook_retry",
            "0109_content_item_history_replay_retired",
            "0110_shop_broker_recorded_at",
            "0111_shop_escrow_name_write_ahead",
            "0112_shop_escrow_reclaim_retry",
            "0113_world_admission_redemption",
            "0114_explore_place_removal_deployer",
            "0115_job_projection_revisions",
            "0116_rate_limit_buckets_unlogged",
            "0117_land_authz_token_rank",
            "0118_builder_terms_forward_claim",
            "0119_shop_trade_item_contract",
            "0120_stripe_dispute_identity",
            "0121_shop_land_listing_map_mana",
            "0122_shop_nft_autovacuum",
            "0123_shop_land_listing_geography",
            "0124_player_report_evidence_namespace",
            "0125_shop_land_listing_minted_at",
            "0126_credits_card_admission",
            "0127_credits_card_evidence",
            "0128_shop_account_listing_legacy_price",
            "0129_content_deleter_queue_any_status",
            "0130_shop_campaign_content",
            "0131_onboarding_checkpoints_retired",
            "0132_land_authz_token_right_time",
            "0133_blob_handoff_pins_expiry_index",
            "0134_shop_account_listing_token_right_guard",
            "0135_shop_land_data_time",
            "0136_shop_account_listing_authz_event_guard",
        ])
        .collect();
    let done = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(
        done.steps, expected_steps,
        "only steps the prepared capture lacks run; recorded historical steps never replay"
    );
    let after: String = sqlx::query_scalar(facts_sql).fetch_one(pool).await.unwrap();
    assert_eq!(after, facts);
    assert_eq!(
        sqlx::query_scalar::<_, String>(voice_facts_sql)
            .fetch_one(pool)
            .await
            .unwrap(),
        voice_facts,
        "membership values survive the additive stamp migration"
    );
    let old_private:uuid::Uuid=sqlx::query_scalar("SELECT webhook_version FROM social.private_voice_chat_participants WHERE call_id=$1 AND address=$2")
        .bind(call).bind(owner).fetch_one(pool).await.unwrap();
    let old_community:uuid::Uuid=sqlx::query_scalar("SELECT webhook_version FROM social.community_voice_chat_users WHERE community_id=$1 AND address=$2")
        .bind(id).bind(owner).fetch_one(pool).await.unwrap();
    assert_ne!(
        old_private, old_community,
        "each old membership receives its own stamp"
    );
    let new_private:uuid::Uuid=sqlx::query_scalar("UPDATE social.private_voice_chat_participants SET status=status WHERE call_id=$1 AND address=$2 RETURNING webhook_version")
        .bind(call).bind(owner).fetch_one(pool).await.unwrap();
    let new_community:uuid::Uuid=sqlx::query_scalar("UPDATE social.community_voice_chat_users SET status=status WHERE community_id=$1 AND address=$2 RETURNING webhook_version")
        .bind(id).bind(owner).fetch_one(pool).await.unwrap();
    assert_ne!(old_private, new_private);
    assert_ne!(old_community, new_community);
    let member: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.community_members WHERE community_id=$1 AND member_address=$2",
    )
    .bind(id)
    .bind(owner)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(member, 1);
    let empty:bool=sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM social.community_voice_notifications WHERE community_id=$1)").bind(id).fetch_one(pool).await.unwrap();
    assert!(empty);
    let copied: String = sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(raw_community_id,community_id,notification_scope,generation,expires_at) ORDER BY community_id)::text FROM social.community_voice_notifications").fetch_one(pool).await.unwrap();
    assert_eq!(copied, notifications);
    let retired: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_attribute WHERE attrelid='social.communities'::regclass AND NOT attisdropped AND attname IN ('voice_notification_scope','voice_notification_generation','voice_notification_expires_at')").fetch_one(pool).await.unwrap();
    assert_eq!(
        retired, 0,
        "historical 0020 must not re-add retired columns"
    );
    let ledger: Vec<(String, String, bool, chrono::NaiveDateTime)> =
        sqlx::query_as(ledger_sql).fetch_all(pool).await.unwrap();
    assert_eq!(ledger.len(), before.len() + expected_steps.len());
    for row in &before {
        assert!(
            ledger.contains(row),
            "every historical hash, origin and timestamp survives: {row:?}"
        );
    }
    let added: Vec<_> = ledger.iter().filter(|row| !before.contains(row)).collect();
    assert_eq!(
        added.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
        expected_steps
    );
    let embedded = schema_migrate::parse_steps(MIGRATIONS_SQL);
    for row in added {
        assert_eq!(
            row.1,
            embedded
                .iter()
                .find(|step| step.name == row.0)
                .unwrap()
                .sha256
        );
        assert!(
            !row.2,
            "the actual executor records each new step as migrated"
        );
    }
    let replay = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(replay.steps.is_empty());
    assert!(replay.created.is_empty());
    assert_eq!(sqlx::query_scalar::<_,uuid::Uuid>("SELECT webhook_version FROM social.private_voice_chat_participants WHERE call_id=$1 AND address=$2")
        .bind(call).bind(owner).fetch_one(pool).await.unwrap(),new_private,"migration replay does not mint another stamp");
    assert_eq!(sqlx::query_scalar::<_,uuid::Uuid>("SELECT webhook_version FROM social.community_voice_chat_users WHERE community_id=$1 AND address=$2")
        .bind(id).bind(owner).fetch_one(pool).await.unwrap(),new_community);
    catalyst_db::bootstrap(pool).await.unwrap();
    let event = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO social.event_payloads(id,payload,expires_at) VALUES($1,decode('01','hex'),now()+interval '24 hours')").bind(event).execute(pool).await.unwrap();
    let invalid = sqlx::query("INSERT INTO social.community_voice_notifications(raw_community_id,community_id,notification_scope,generation,expires_at) VALUES($1,$2,'invalid',gen_random_uuid(),now()+interval '24 hours')")
        .bind(id.to_string()).bind(id).execute(pool).await.unwrap_err();
    assert_eq!(
        invalid.as_database_error().unwrap().code().as_deref(),
        Some("23514")
    );
    db.close().await;
}

const MAIN_V2: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/services/catalyst/tests/fixtures/schema/v2-main-0fb63aa3f.sql"
));

async fn release_result(pool: &PgPool, release: &str) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let result = sqlx::raw_sql(sqlx::AssertSqlSafe(release.to_owned()))
        .execute(&mut *connection)
        .await
        .map(|_| ());
    if result.is_err() {
        sqlx::query("ROLLBACK").execute(&mut *connection).await?;
    }
    result
}

async fn assert_release_indexes(pool: &PgPool) {
    let indexes: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid WHERE i.indrelid='social.private_voice_chats'::regclass AND c.relname IN ('private_voice_chats_caller_idx','private_voice_chats_callee_idx') AND NOT i.indisunique AND i.indisvalid")
        .fetch_one(pool).await.unwrap();
    assert_eq!(
        indexes, 2,
        "both replacement indexes exist at the release commit, before migrate"
    );
}

#[tokio::test]
async fn real_main_v2_release_rolls_back_at_each_boundary_then_migrates_without_fake_receipts() {
    let release = release_v3();
    for boundary in [
        "-- Cutover boundary: destination created.",
        "-- Cutover boundary: legacy facts verified.",
        "-- Cutover boundary: replacement indexes created.",
        "UPDATE meta.schema SET version = 3",
    ] {
        let Some(db) = Database::with_schema(MAIN_V2).await else {
            return;
        };
        let pool = &db.pool;
        sqlx::raw_sql("INSERT INTO social.communities(id,name,owner_address) VALUES ('a1111111-b111-4111-8111-e11111111111','main community','owner'); INSERT INTO social.community_members(community_id,member_address,role) VALUES ('a1111111-b111-4111-8111-e11111111111','owner','owner'); INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES ('11111111-1111-4111-8111-111111111111','pending-caller','pending-callee'),('22222222-2222-4222-8222-222222222222','media-caller','media-callee'); INSERT INTO social.private_voice_chat_participants(call_id,address,status) VALUES ('22222222-2222-4222-8222-222222222222','media-caller','connection_interrupted'),('22222222-2222-4222-8222-222222222222','media-callee','not_connected')")
            .execute(pool).await.unwrap();
        let snapshot = "SELECT jsonb_build_object('calls',(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM social.private_voice_chats c),'participants',(SELECT jsonb_agg(to_jsonb(p)-'webhook_version' ORDER BY call_id,address) FROM social.private_voice_chat_participants p),'members',(SELECT jsonb_agg(to_jsonb(m) ORDER BY community_id,member_address) FROM social.community_members m))::text";
        let before: String = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
        let ledger_sql =
            "SELECT step,sha256,created_fresh,applied_at FROM meta.schema_steps ORDER BY step";
        let ledger: Vec<(String, String, bool, chrono::NaiveDateTime)> =
            sqlx::query_as(ledger_sql).fetch_all(pool).await.unwrap();
        assert!(!ledger.iter().any(|row| row.0 == STEP));
        let mut interrupted = pool.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(
            release[..release.find(boundary).unwrap()].to_owned(),
        ))
        .execute(&mut *interrupted)
        .await
        .unwrap();
        interrupted.close().await.unwrap();
        let (version,target,legacy,uniques): (i32,bool,i64,i64) = sqlx::query_as("SELECT (SELECT version FROM meta.schema WHERE id=1),to_regclass('social.community_voice_notifications') IS NOT NULL,(SELECT count(*) FROM pg_attribute WHERE attrelid='social.communities'::regclass AND NOT attisdropped AND attname LIKE 'voice_notification_%'),(SELECT count(*) FROM pg_constraint WHERE conrelid='social.private_voice_chats'::regclass AND conname IN ('private_voice_chats_caller_key','private_voice_chats_callee_key'))").fetch_one(pool).await.unwrap();
        assert_eq!(
            (version, target, legacy, uniques),
            (2, false, 0, 2),
            "{boundary}: interrupted cutover rolls back"
        );
        let after: Vec<(String, String, bool, chrono::NaiveDateTime)> =
            sqlx::query_as(ledger_sql).fetch_all(pool).await.unwrap();
        assert_eq!(ledger, after);
        release_result(pool, &release).await.unwrap();
        assert_release_indexes(pool).await;
        assert!(release_result(pool, &release).await.is_err());
        let initial = schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        assert!(!initial.pending_steps.iter().any(|step| step == STEP));
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        catalyst_db::bootstrap(pool).await.unwrap();
        assert_eq!(
            schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .exit_code(),
            0
        );
        assert!(
            schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty()
        );
        let after: String = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
        assert_eq!(
            before, after,
            "every call, participant and membership value survives"
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(DISTINCT webhook_version) FROM social.private_voice_chat_participants"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            2,
            "each preserved participant receives its own initial webhook stamp"
        );
        let after: Vec<(String, String, bool, chrono::NaiveDateTime)> =
            sqlx::query_as(ledger_sql).fetch_all(pool).await.unwrap();
        assert!(
            !after.iter().any(|row| row.0 == STEP),
            "no invented historical 0020 receipt"
        );
        for row in &ledger {
            assert!(
                after.contains(row),
                "original ledger row survives unchanged"
            );
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM social.community_voice_notifications"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            0
        );
        db.close().await;
    }
}

/// Shipped main v2 has `social.referral_progress` without the referral
/// lifecycle columns. Step 0021 adds them: its volatile `id` default rewrites
/// the table under ACCESS EXCLUSIVE (inside the writer-stopped cutover) and
/// mints an id per existing row. Every stored value survives; granted rows are
/// marked, and no reward is left pending.
#[tokio::test]
async fn populated_main_v2_referrals_survive_the_upgrade_with_minted_ids() {
    let Some(db) = Database::with_schema(MAIN_V2).await else {
        return;
    };
    let pool = &db.pool;
    sqlx::raw_sql("INSERT INTO social.referral_progress(invited_user,referrer,status,created_at,updated_at) SELECT 'invited-'||n,'referrer-'||(n%3),(ARRAY['pending','signed_up','tier_granted','rejected_ip_match'])[1+n%4],timestamp '2026-01-01'+n*interval '1 minute',timestamp '2026-02-01'+n*interval '1 minute' FROM generate_series(1,200) AS n")
        .execute(pool).await.unwrap();
    let snapshot = "SELECT jsonb_agg(jsonb_build_object('invited_user',invited_user,'referrer',referrer,'status',status,'created_at',created_at,'updated_at',updated_at) ORDER BY invited_user)::text FROM social.referral_progress";
    let before: String = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
    let file = "SELECT pg_relation_filenode('social.referral_progress')::bigint";
    let file_before: i64 = sqlx::query_scalar(file).fetch_one(pool).await.unwrap();
    release_result(pool, &release_v3()).await.unwrap();
    let done = schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert!(
        done.steps
            .iter()
            .any(|step| step == "0021_social_referral_lifecycle")
    );
    catalyst_db::bootstrap(pool).await.unwrap();
    assert_eq!(
        schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .exit_code(),
        0
    );
    let after: String = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
    assert_eq!(before, after, "every stored referral value survives");
    let (rows, ids, granted, tier_rows, pending): (i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(DISTINCT id),count(*) FILTER (WHERE tier_granted),count(*) FILTER (WHERE status='tier_granted'),count(reward_tier) FROM social.referral_progress",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((rows, ids, pending), (200, 200, 0), "one minted id per row");
    assert_eq!(granted, tier_rows, "granted rows are marked");
    let file_after: i64 = sqlx::query_scalar(file).fetch_one(pool).await.unwrap();
    assert_ne!(
        file_before, file_after,
        "the volatile id default rewrites the table"
    );
    db.close().await;
}

#[tokio::test]
async fn v3_rejects_retired_column_constraint_and_index_drift_without_mutation() {
    let Some(db) = Database::with_schema(MAIN_V2).await else {
        return;
    };
    let pool = &db.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    sqlx::raw_sql("ALTER TABLE social.communities ADD COLUMN voice_notification_scope text, ADD COLUMN voice_notification_generation uuid, ADD COLUMN voice_notification_expires_at timestamp without time zone, ADD CONSTRAINT communities_voice_notification_scope_check CHECK (voice_notification_scope IS NULL); CREATE INDEX communities_voice_notifications_idx ON social.communities (voice_notification_expires_at)").execute(pool).await.unwrap();
    let gaps = schema_migrate::gaps(pool, SCHEMA_SQL).await.unwrap();
    assert_eq!(gaps.retired.len(), 5);
    for column in [
        "voice_notification_scope",
        "voice_notification_generation",
        "voice_notification_expires_at",
    ] {
        assert!(gaps.fatal().iter().any(|gap| gap.ends_with(column)));
    }
    assert_eq!(
        schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap()
            .exit_code(),
        4
    );
    assert!(matches!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL).await,
        Err(schema_migrate::MigrateError::RetiredDrift(_))
    ));
    assert!(catalyst_db::bootstrap(pool).await.is_err());
    assert_eq!(
        schema_migrate::gaps(pool, SCHEMA_SQL)
            .await
            .unwrap()
            .retired
            .len(),
        5
    );
    db.close().await;
}

#[tokio::test]
async fn release_refuses_partial_or_unreceipted_legacy_layout_and_changed_hash() {
    for corruption in [
        "ALTER TABLE social.communities DROP COLUMN voice_notification_scope CASCADE",
        "DELETE FROM meta.schema_steps WHERE step='0020_social_voice_notifications'",
        "ALTER TABLE social.communities DROP CONSTRAINT communities_voice_notification_scope_check; ALTER TABLE social.communities ADD CONSTRAINT communities_voice_notification_scope_check CHECK (true); INSERT INTO social.communities(id,name,owner_address,voice_notification_scope) VALUES ('a1111111-b111-4111-8111-e11111111111','incomplete fact','owner','all')",
        "UPDATE meta.schema_steps SET sha256=repeat('0',64) WHERE step='0020_social_voice_notifications'",
    ] {
        let Some(db) = Database::new().await else {
            return;
        };
        let pool = &db.pool;
        sqlx::raw_sql(sqlx::AssertSqlSafe(corruption.to_owned()))
            .execute(pool)
            .await
            .unwrap();
        assert!(release_result(pool, &release_v3()).await.is_err());
        let (version,target,uniques): (i32,bool,i64) = sqlx::query_as("SELECT (SELECT version FROM meta.schema WHERE id=1),to_regclass('social.community_voice_notifications') IS NOT NULL,(SELECT count(*) FROM pg_constraint WHERE conrelid='social.private_voice_chats'::regclass AND conname IN ('private_voice_chats_caller_key','private_voice_chats_callee_key'))").fetch_one(pool).await.unwrap();
        assert_eq!((version, target, uniques), (2, false, 2));
        db.close().await;
    }
}

#[tokio::test]
async fn v3_retired_step_still_verifies_genuine_receipt_hash_in_all_entry_points() {
    let Some(db) = Database::new().await else {
        return;
    };
    let pool = &db.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    sqlx::query("UPDATE meta.schema_steps SET sha256=repeat('0',64) WHERE step=$1")
        .bind(STEP)
        .execute(pool)
        .await
        .unwrap();
    let status = schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(status.exit_code(), 4);
    assert_eq!(status.drifted_steps, [STEP]);
    assert!(matches!(
        schema_migrate::migrate(pool, SCHEMA_SQL, MIGRATIONS_SQL).await,
        Err(schema_migrate::MigrateError::StepDrift { .. })
    ));
    assert!(catalyst_db::bootstrap(pool).await.is_err());
    db.close().await;
}

/// `schema migrate --release` takes both genuine version-2 origins to the
/// version-3 layout in one transaction. It refuses while another session is
/// connected, and a release that fails leaves version 2 as it was.
#[tokio::test]
async fn migrate_with_release_takes_both_v2_origins_to_v3_once_every_other_session_is_gone() {
    for schema in [MAIN_V2, PREPARED_V2] {
        let Some(db) = Database::with_schema(schema).await else {
            return;
        };
        let version = "SELECT version FROM meta.schema WHERE id = 1";
        let status = schema_migrate::status(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(status.exit_code(), 5, "{:?}", status.lines());
        assert!(matches!(
            schema_migrate::migrate(&db.pool, SCHEMA_SQL, MIGRATIONS_SQL).await,
            Err(schema_migrate::MigrateError::Incompatible { version: 2, .. })
        ));

        let solo = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(db.options.clone())
            .await
            .unwrap();
        let writer = db.pool.acquire().await.unwrap();
        match schema_migrate::migrate_with_release(
            &solo,
            SCHEMA_SQL,
            MIGRATIONS_SQL,
            catalyst_db::RELEASE_SQL,
        )
        .await
        {
            Err(schema_migrate::MigrateError::SessionsConnected { count, .. }) => {
                // Every connection the harness pool holds is a session.
                assert_eq!(count, db.pool.size() as usize)
            }
            other => panic!("{other:?}"),
        }
        drop(writer);
        db.pool.close().await;
        db.await_client_sessions(1).await;

        // A failure after every statement of the release, stamp included,
        // rolls the whole run back.
        let layout = "SELECT (SELECT version FROM meta.schema WHERE id = 1), \
            to_regclass('social.community_voice_notifications') IS NOT NULL, \
            (SELECT count(*) FROM pg_constraint WHERE conrelid = 'social.private_voice_chats'::regclass \
                AND conname IN ('private_voice_chats_caller_key', 'private_voice_chats_callee_key')), \
            (SELECT count(*) FROM meta.schema_steps)";
        let before: (i32, bool, i64, i64) = sqlx::query_as(layout).fetch_one(&solo).await.unwrap();
        assert_eq!((before.0, before.1, before.2), (2, false, 2));
        let failing = format!("{}\nSELECT 1 / 0;\n", catalyst_db::RELEASE_SQL);
        match schema_migrate::migrate_with_release(&solo, SCHEMA_SQL, MIGRATIONS_SQL, &failing)
            .await
        {
            Err(schema_migrate::MigrateError::Sqlx(error)) => {
                assert!(error.to_string().contains("division by zero"), "{error}")
            }
            other => panic!("{other:?}"),
        }
        let after: (i32, bool, i64, i64) = sqlx::query_as(layout).fetch_one(&solo).await.unwrap();
        assert_eq!(after, before);

        let done = schema_migrate::migrate_with_release(
            &solo,
            SCHEMA_SQL,
            MIGRATIONS_SQL,
            catalyst_db::RELEASE_SQL,
        )
        .await
        .unwrap();
        assert_eq!(done.released, Some(3));
        assert!(!done.steps.is_empty());
        let after: i32 = sqlx::query_scalar(version).fetch_one(&solo).await.unwrap();
        assert_eq!(after, 3);
        assert_release_indexes(&solo).await;
        let status = schema_migrate::status(&solo, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(status.exit_code(), 0, "{:?}", status.lines());
        catalyst_db::bootstrap(&solo).await.unwrap();
        // At this version `--release` is the plain migrate: serving
        // sessions do not stop it.
        let serving = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(db.options.clone())
            .await
            .unwrap();
        let session = serving.acquire().await.unwrap();
        assert!(
            schema_migrate::migrate_with_release(
                &solo,
                SCHEMA_SQL,
                MIGRATIONS_SQL,
                catalyst_db::RELEASE_SQL,
            )
            .await
            .unwrap()
            .is_empty()
        );
        drop(session);
        serving.close().await;
        solo.close().await;
        db.close().await;
    }
}

/// Without `pg_read_all_stats`, `pg_stat_activity` hides the session type of
/// another role's session; the guard still counts it.
#[tokio::test]
async fn the_release_guard_counts_sessions_of_roles_it_cannot_inspect() {
    let Some(db) = Database::with_schema(MAIN_V2).await else {
        return;
    };
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let migrator = format!("release_migrator_{suffix}");
    let writer = format!("release_writer_{suffix}");
    // The CI database uses SCRAM authentication; generated for this test only.
    let password = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    for statement in [
        format!("CREATE ROLE {migrator} LOGIN PASSWORD '{password}'"),
        format!("CREATE ROLE {writer} LOGIN PASSWORD '{password}'"),
        format!("GRANT USAGE ON SCHEMA meta TO {migrator}"),
        format!("GRANT SELECT ON meta.schema TO {migrator}"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(&db.pool)
            .await
            .unwrap();
    }
    let connect = |role: &str| {
        PgPoolOptions::new()
            .max_connections(1)
            .connect_with(db.options.clone().username(role).password(&password))
    };
    let writing = connect(&writer).await.unwrap();
    let session = writing.acquire().await.unwrap();
    let migrating = connect(&migrator).await.unwrap();
    let hidden: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
         AND pid <> pg_backend_pid() AND usename = $1 AND backend_type IS NULL",
    )
    .bind(&writer)
    .fetch_one(&migrating)
    .await
    .unwrap();
    assert_eq!(
        hidden, 1,
        "the writer's session type is hidden from the migrator"
    );
    db.pool.close().await;
    // Only the writer's and the migrator's sessions remain.
    db.await_client_sessions(2).await;
    match schema_migrate::migrate_with_release(
        &migrating,
        SCHEMA_SQL,
        MIGRATIONS_SQL,
        catalyst_db::RELEASE_SQL,
    )
    .await
    {
        Err(schema_migrate::MigrateError::SessionsConnected { count, .. }) => assert_eq!(count, 1),
        other => panic!("{other:?}"),
    }
    drop(session);
    writing.close().await;
    migrating.close().await;
    // Roles are cluster-wide: drop their grants here, then the roles.
    let owner = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(db.options.clone())
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP OWNED BY {migrator}, {writer}"
    )))
    .execute(&owner)
    .await
    .unwrap();
    owner.close().await;
    for role in [&migrator, &writer] {
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP ROLE {role}")))
            .execute(&db.admin)
            .await
            .unwrap();
    }
    db.close().await;
}
