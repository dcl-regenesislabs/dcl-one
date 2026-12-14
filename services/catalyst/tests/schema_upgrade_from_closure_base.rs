//! The reviewed upgrade from closure version1 through genuinely prepared
//! version2 to version3. The pinned v2 binary's real release/migrator produced
//! the captured populated layouts and ledger; current tests never fake that
//! preparation or change a stamp to run another version's migrator. They exercise
//! the exact composed v3 release and current real executor, data preservation,
//! refusal without changes, connection-loss rollback, retry and no-op replay.
//! Needs CATALYST_TEST_DATABASE_URL; every database here is owned and dropped.

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

use catalyst::schema_migrate::{self, MigrateError};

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
type LedgerRow = (String, String, bool, chrono::NaiveDateTime);
/// id, category, is_tier, criteria_steps, published, created_at
type BadgeDefinitionRow = (
    String,
    Option<String>,
    bool,
    Option<i32>,
    bool,
    chrono::NaiveDateTime,
);

async fn step_ledger(pool: &PgPool) -> Vec<LedgerRow> {
    sqlx::query_as(
        "SELECT step,sha256,created_fresh,applied_at FROM meta.schema_steps ORDER BY step",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

fn expected_pending_steps() -> Vec<&'static str> {
    PREPARED_PENDING_STEPS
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
        .collect()
}

fn assert_only_pending_steps_added(before: &[LedgerRow], after: &[LedgerRow]) {
    assert_eq!(after.len(), before.len() + expected_pending_steps().len());
    for row in before {
        assert!(
            after.contains(row),
            "every historical hash, origin and timestamp survives: {row:?}"
        );
    }
    let added: Vec<_> = after.iter().filter(|row| !before.contains(row)).collect();
    assert_eq!(
        added.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
        expected_pending_steps()
    );
    let steps = schema_migrate::parse_steps(catalyst::db::MIGRATIONS_SQL);
    for row in added {
        let embedded = steps.iter().find(|step| step.name == row.0).unwrap();
        assert_eq!(row.1, embedded.sha256);
        assert!(
            !row.2,
            "the actual executor records each new step as migrated"
        );
    }
}

const CLOSURE_BASE: &str = include_str!("fixtures/schema/closure-base-c96370f21.sql");
const RELEASE_V3: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v3-private-voice-pending.sql"
));
const VOICE_FACTS: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v3/41_social_voice_notifications.sql"
));
const MAIN_V2: &str = include_str!("fixtures/schema/v2-main-0fb63aa3f.sql");
const PREPARED_V2: &str = include_str!("fixtures/schema/v2-prepared-c1fab3991.sql");
const UPGRADE_ROWS: &str = include_str!("fixtures/schema/v2-upgrade-rows-c1fab3991.sql");
const ORIGIN_ROWS: &str = include_str!("fixtures/schema/v2-origin-rows-c1fab3991.sql");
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
const RELEASE_V2: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/v2-shop-schema.sql"
));

struct Old {
    pool: PgPool,
    admin: PgPool,
    name: String,
}

async fn stamped_with_the_closure_base() -> Option<Old> {
    with_schema(CLOSURE_BASE).await
}
/// One capture import at a time per process, like `apply_schema`: each runs
/// as one implicit transaction holding up to about 3,000 object locks until
/// commit, so overlapping imports exhaust a default cluster's shared lock
/// table ("out of shared memory").
static IMPORTING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn prepared_v2(rows: Option<&str>) -> Option<Old> {
    let old = with_schema(PREPARED_V2).await?;
    if let Some(rows) = rows {
        let _one_at_a_time = IMPORTING.lock().await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(rows.to_owned()))
            .execute(&old.pool)
            .await
            .unwrap();
    }
    Some(old)
}
async fn with_schema(schema: &str) -> Option<Old> {
    let url = std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
    let base: PgConnectOptions = url
        .parse()
        .expect("CATALYST_TEST_DATABASE_URL must be a postgres DSN");
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(base.clone().database("postgres"))
        .await
        .unwrap();
    let name = format!(
        "catalyst_test_lib_{}_closure_{}",
        std::process::id(),
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(
            base.database(&name)
                .options([("TimeZone", "UTC"), ("search_path", "content,meta")]),
        )
        .await
        .unwrap();
    {
        let _one_at_a_time = IMPORTING.lock().await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(schema.to_owned()))
            .execute(&pool)
            .await
            .expect("the closure base's schema.sql applies");
    }
    Some(Old { pool, admin, name })
}

impl Old {
    async fn drop(self) {
        self.pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{}\" WITH (FORCE)",
            self.name
        )))
        .execute(&self.admin)
        .await;
    }
}

async fn has_column(pool: &PgPool, table: &str, column: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = $2 AND NOT attisdropped)")
        .bind(table)
        .bind(column)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The placeholder catalog a stamped database carries from the earlier seed,
/// with a wallet holding two of its badges and emotionista holders the old
/// console grant completed (one tier row each, old targets as steps).
const PLACEHOLDER_BADGES: &str = "
INSERT INTO social.badge_definitions (id, name, description, category, is_tier) VALUES
  ('open_for_business', 'Open for Business', 'Set up a store and publish a collection.', 'Builder', false),
  ('decentraland_citizen', 'Decentraland Citizen', 'Log in to Decentraland for the first time.', 'Explorer', false),
  ('walkabout', 'Walkabout', 'Walk a cumulative distance across Decentraland.', 'Explorer', true),
  ('emotionista', 'Emotionista', 'Play emotes in-world.', 'Socializer', true);
INSERT INTO social.badge_tiers (badge_id, tier_id, tier_name, description, criteria_steps, ordinal) VALUES
  ('walkabout', 'walkabout-starter', 'Starter', 'Walk 1,000 meters.', 1000, 0),
  ('emotionista', 'emotionista-bronze', 'Bronze', 'Play 10 emotes.', 10, 0),
  ('emotionista', 'emotionista-silver', 'Silver', 'Play 100 emotes.', 100, 1),
  ('emotionista', 'emotionista-gold', 'Gold', 'Play 1000 emotes.', 1000, 2);
INSERT INTO social.user_badge_progress (address, badge_id, steps_done, completed_at, last_completed_tier_id) VALUES
  ('0x' || repeat('c', 40), 'walkabout', 1000, NULL, 'walkabout-starter'),
  ('0x' || repeat('c', 40), 'open_for_business', 1, '2026-01-01', NULL),
  ('0x' || repeat('d', 40), 'emotionista', 10, '2026-01-01', 'emotionista-bronze'),
  ('0x' || repeat('e', 40), 'emotionista', 100, '2026-01-01', 'emotionista-silver'),
  ('0x' || repeat('f', 40), 'emotionista', 1000, '2026-01-01', 'emotionista-gold');
INSERT INTO social.user_achieved_tiers (address, badge_id, tier_id) VALUES
  ('0x' || repeat('c', 40), 'walkabout', 'walkabout-starter'),
  ('0x' || repeat('d', 40), 'emotionista', 'emotionista-bronze'),
  ('0x' || repeat('e', 40), 'emotionista', 'emotionista-silver'),
  ('0x' || repeat('f', 40), 'emotionista', 'emotionista-gold');
";

/// `0037_social_badges_catalog_parity`: no row is inserted or deleted; the
/// ids upstream shares take its content, the two it names differently stay
/// unpublished, and the wallets keep every row: a completed single badge
/// reads its new target, a tiered one stops at its held tier's new target
/// and stays completed only at its last tier.
async fn assert_placeholder_badges_upgraded(pool: &PgPool) {
    let defs: Vec<BadgeDefinitionRow> = sqlx::query_as(
        "SELECT id, category, is_tier, criteria_steps, published_at IS NOT NULL, created_at \
             FROM social.badge_definitions ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let published: Vec<_> = defs
        .iter()
        .map(|d| (d.0.as_str(), d.1.as_deref(), d.2, d.3, d.4))
        .collect();
    assert_eq!(
        published,
        [
            ("open_for_business", Some("Creator"), false, Some(2), true),
            ("emotionista", Some("Collector"), true, None, true),
            (
                "decentraland_citizen",
                Some("Explorer"),
                false,
                Some(1),
                false
            ),
            ("walkabout", Some("Explorer"), true, None, false),
        ],
        "upstream's creation order first, then the unpublished placeholders"
    );
    let tiers: Vec<(String, i32, i32)> = sqlx::query_as(
        "SELECT tier_id, criteria_steps, ordinal FROM social.badge_tiers \
         WHERE badge_id = 'emotionista' ORDER BY ordinal",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        tiers,
        [
            ("emotionista-bronze".into(), 10, 1),
            ("emotionista-silver".into(), 25, 2),
            ("emotionista-gold".into(), 50, 3)
        ]
    );
    let held: Vec<(String, String, i32, bool, serde_json::Value)> = sqlx::query_as(
        "SELECT substr(address, 3, 1), badge_id, steps_done, completed_at IS NOT NULL, progress \
         FROM social.user_badge_progress ORDER BY address, badge_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let empty = serde_json::json!({});
    assert_eq!(
        held,
        [
            (
                "c".into(),
                "open_for_business".into(),
                2,
                true,
                empty.clone()
            ),
            ("c".into(), "walkabout".into(), 1000, false, empty.clone()),
            ("d".into(), "emotionista".into(), 10, false, empty.clone()),
            ("e".into(), "emotionista".into(), 25, false, empty.clone()),
            ("f".into(), "emotionista".into(), 50, true, empty)
        ]
    );
    let presence: bool =
        sqlx::query_scalar("SELECT to_regclass('social.presence_badges') IS NOT NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        presence,
        "the object pass creates the presence configuration"
    );
    // The presence flow's runtime tables are new, so they need no step either.
    for relation in [
        "social.presence_events",
        "social.presence_events_seq_idx",
        "social.presence_visits",
        "social.presence_visits_wallet_realm_idx",
        "social.presence_visits_opened_at_idx",
        "social.presence_visits_last_checked_at_opened_at_idx",
        "social.presence_applied_events",
        "social.presence_applied_events_applied_at_idx",
        "social.presence_pending_leaves",
        "social.presence_pending_leaves_recorded_at_idx",
        "social.presence_absence_facts",
        "social.presence_absence_facts_recorded_at_idx",
    ] {
        assert!(has_relation(pool, relation).await, "{relation}");
    }
    let open_visit = sqlx::query(
        "INSERT INTO social.presence_visits (badge_id, wallet, room, opened_at, joins, sessions, \
           realm_name, is_world) VALUES ('no_such_badge', '0x', 'r', 1, '{1}', '{s}', 'main', false)",
    )
    .execute(pool)
    .await;
    assert!(open_visit.is_err(), "a visit counts for a configured badge");
    let refused = sqlx::query(
        "INSERT INTO social.badge_tiers (badge_id, tier_id, tier_name, criteria_steps, ordinal) \
         VALUES ('emotionista', 'emotionista-zero', 'Zero', 0, 9)",
    )
    .execute(pool)
    .await;
    assert!(refused.is_err(), "a tier target is positive");
}

/// `social.client_events` as a database that kept explorer events before
/// `0038_social_badge_processor` holds it: no `seq`, two rows.
const CLIENT_EVENTS_BEFORE_SEQ: &str = "
CREATE TABLE social.client_events (
    key text NOT NULL,
    source text NOT NULL,
    sub_type text NOT NULL,
    address text NOT NULL,
    session_id text,
    anonymous_id text,
    realm text,
    ip text,
    reported_at timestamp(3) without time zone NOT NULL,
    received_at timestamp(3) without time zone NOT NULL,
    created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb,
    CONSTRAINT client_events_pkey PRIMARY KEY (key)
);
INSERT INTO social.client_events (key, source, sub_type, address, reported_at, received_at) VALUES
  ('m1', 'client', 'used-emote', '0x' || repeat('c', 40), '2026-11-01', '2026-11-01'),
  ('m2', 'client', 'used-emote', '0x' || repeat('c', 40), '2026-11-02', '2026-11-02');
";

/// `social.client_events`' storage file: a table rewrite gives it a new one.
async fn client_events_filenode(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT pg_relation_filenode('social.client_events')::bigint")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `0038_social_badge_processor`: the table is not rewritten, the kept events
/// keep a NULL `seq` (they precede every cursor), a new one takes the
/// sequence's first number, and the object pass adds the sequence, the
/// cursor tables and both partial indexes.
async fn assert_client_events_sequenced(pool: &PgPool, filenode_before: i64) {
    assert_eq!(
        client_events_filenode(pool).await,
        filenode_before,
        "adding seq rewrites no row"
    );
    let seqs: Vec<(String, Option<i64>)> =
        sqlx::query_as("SELECT key, seq FROM social.client_events ORDER BY key")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(seqs, [("m1".to_string(), None), ("m2".to_string(), None)]);
    let next: i64 = sqlx::query_scalar(
        "INSERT INTO social.client_events (key, source, sub_type, address, reported_at, received_at) \
         VALUES ('m3', 'client', 'used-emote', '0x' || repeat('c', 40), now(), now()) RETURNING seq",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(next, 1);
    let (cursors, gaps, seq_idx, moves_idx, owned): (bool, bool, bool, bool, bool) =
        sqlx::query_as(
            "SELECT to_regclass('social.badge_cursors') IS NOT NULL, \
                to_regclass('social.badge_cursor_gaps') IS NOT NULL, \
                to_regclass('social.client_events_seq_idx') IS NOT NULL, \
                to_regclass('social.client_events_session_moves_idx') IS NOT NULL, \
                pg_get_serial_sequence('social.client_events', 'seq') = 'social.client_events_seq'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(cursors && gaps && seq_idx && moves_idx && owned);
}

#[tokio::test]
async fn sale_accounting_upgrade_preserves_unverified_historical_rows() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    // This captured schema predates the sale event table. Install its legacy
    // accounting inputs before applying the real incremental step.
    sqlx::raw_sql("CREATE TABLE shop.sale_event(kind text NOT NULL, price numeric);
        INSERT INTO shop.sale_event VALUES ('bid_accepted', 150), ('mint', 250);
        INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,folded_block,full_history)
        VALUES('nft','matic',1,99,99,true)")
        .execute(&old.pool).await.unwrap();
    let migration = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0064_shop_sale_accounting.sql"
    ));
    sqlx::raw_sql(migration).execute(&old.pool).await.unwrap();
    let values: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT price::text, bid_fee::text FROM shop.sale_event ORDER BY price")
            .fetch_all(&old.pool)
            .await
            .unwrap();
    assert_eq!(values, [("150".into(), None), ("250".into(), None)]);
    let cursor: (i64, Option<i32>, Option<i64>) = sqlx::query_as(
        "SELECT folded_block,sale_input_version,sale_verified_through FROM shop.chain_cursor WHERE network='matic' AND indexer='nft'")
        .fetch_one(&old.pool).await.unwrap();
    assert_eq!(cursor, (99, None, None));
    assert!(
        sqlx::query("UPDATE shop.sale_event SET bid_fee=1 WHERE kind='mint'")
            .execute(&old.pool)
            .await
            .is_err()
    );
    let validated = || {
        sqlx::query_scalar::<_, bool>(
        "SELECT convalidated FROM pg_constraint WHERE conrelid='shop.sale_event'::regclass AND conname='sale_event_bid_fee_check'")
        .fetch_one(&old.pool)
    };
    assert!(!validated().await.unwrap());
    sqlx::query("ALTER TABLE shop.sale_event VALIDATE CONSTRAINT sale_event_bid_fee_check")
        .execute(&old.pool)
        .await
        .unwrap();
    assert!(validated().await.unwrap());
    old.drop().await;
}

#[tokio::test]
async fn a_database_stamped_with_the_closure_base_upgrades_to_head_with_its_rows() {
    let Some(old) = stamped_with_the_closure_base().await else {
        return;
    };
    let pool = &old.pool;
    let (identity, version): (String, i32) =
        sqlx::query_as("SELECT identity, version FROM meta.schema WHERE id = 1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        (identity.as_str(), version),
        (catalyst::db::SCHEMA_IDENTITY, 1),
        "the closure base is stamped version 1"
    );
    assert!(!has_column(pool, "explore.place_reports", "upload_token_hash").await);
    assert!(!has_column(pool, "social.notifications", "in_app").await);
    assert!(!has_column(pool, "social.event_notification_intents", "id").await);
    assert!(
        !has_column(pool, "credits.purchases", "quantity").await,
        "the fixture predates the column"
    );
    let ledger: bool = sqlx::query_scalar("SELECT to_regclass('meta.schema_steps') IS NOT NULL")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!ledger, "the fixture predates the steps ledger");

    // rows the upgrade must carry: a purchase (the table a step alters) and a world
    sqlx::query("INSERT INTO credits.purchases (address, sku, credits, amount_cents, currency, status) VALUES ('0x' || repeat('a', 40), 'credits_usd_5', 50, 500, 'usd', 'paid')")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO worlds.worlds (name, owner) VALUES ('upgrade.dcl.eth', '0x' || repeat('b', 40))").execute(pool).await.unwrap();

    // A settings table from the later self-writable era, before permission provenance.
    sqlx::raw_sql(
        r#"CREATE TABLE explore.event_profile_settings (
        "user" text PRIMARY KEY, email text,
        email_verified boolean NOT NULL DEFAULT false,
        use_local_time boolean NOT NULL DEFAULT true,
        notify_by_email boolean NOT NULL DEFAULT false,
        notify_by_browser boolean NOT NULL DEFAULT false,
        permissions jsonb NOT NULL DEFAULT '[]'::jsonb,
        created_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
        updated_at timestamp without time zone NOT NULL DEFAULT timezone('UTC', now()),
        CONSTRAINT event_profile_settings_user_lowercase CHECK ("user" = lower("user"))
    )"#,
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO explore.event_profile_settings (\"user\",permissions) VALUES ('0xlegacy','[\"edit_any_event\"]')")
        .execute(pool).await.unwrap();

    // version 1 is another version: migrate refuses it, and the reviewed
    // release script (schemas/releases/v2-shop-schema.sql: the Shop schema
    // rename, the four ledgers, the stamp) is the hand-run step that makes
    // this migrate's case; it refuses to run twice
    match schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
    {
        Err(MigrateError::Incompatible { version, .. }) => assert_eq!(version, 1),
        other => panic!("{other:?}"),
    }
    sqlx::raw_sql(RELEASE_V2)
        .execute(pool)
        .await
        .expect("the v2 release script applies to a version-1 database");
    let mut again = pool.acquire().await.unwrap();
    assert!(
        sqlx::raw_sql(RELEASE_V2)
            .execute(&mut *again)
            .await
            .is_err(),
        "the version guard refuses a second run"
    );
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut *again)
        .await
        .unwrap();
    drop(again);
    let before = schema_migrate::gaps(pool, catalyst::db::SCHEMA_SQL)
        .await
        .unwrap();
    assert!(
        before
            .columns
            .contains(&"credits.purchases.quantity".to_string())
            && before
                .columns
                .contains(&"credits.purchases.source".to_string()),
        "{:?}",
        before.columns
    );
    assert!(
        before.fatal().len() > 20,
        "the base lacks the tables and functions added since: {}",
        before.fatal().len()
    );
    let every_step: Vec<String> = schema_migrate::parse_steps(catalyst::db::MIGRATIONS_SQL)
        .into_iter()
        .map(|step| step.name)
        .collect();
    assert!(every_step.len() >= 4);
    let status =
        schema_migrate::status(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(status.pending_steps, every_step);
    assert!(matches!(
        catalyst::db::bootstrap(pool).await,
        Err(catalyst::db::BootstrapError::Mismatch { version: 2, .. })
    ));
    let refused = release_result(pool, &release_v3()).await.unwrap_err();
    assert!(refused.to_string().contains("prepared v2"), "{refused}");
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT version FROM meta.schema WHERE id=1")
            .fetch_one(pool)
            .await
            .unwrap(),
        2
    );
    assert!(
        !has_column(pool, "credits.purchases", "quantity").await,
        "refused release leaves unprepared data/layout intact"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT credits::text FROM credits.purchases")
            .fetch_one(pool)
            .await
            .unwrap(),
        "50"
    );
    old.drop().await;

    // The real pinned v2 executor prepared these captured rows and ledger.
    // A current v3 binary cannot execute that v2 preparation under a false stamp.
    let Some(old) = prepared_v2(Some(UPGRADE_ROWS)).await else {
        return;
    };
    let pool = &old.pool;
    let historical_ledger = step_ledger(pool).await;
    release_result(pool, &release_v3()).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT version FROM meta.schema WHERE id=1")
            .fetch_one(pool)
            .await
            .unwrap(),
        catalyst::db::SCHEMA_VERSION
    );
    let (shop, marketplace, ledgers): (bool,bool,i64)=sqlx::query_as("SELECT to_regclass('shop.trades') IS NOT NULL,to_regnamespace('marketplace') IS NOT NULL,(SELECT count(*) FROM pg_tables WHERE schemaname='shop' AND tablename IN ('broker_purchases','escrow_actions','name_transfers','usage_grants'))").fetch_one(pool).await.unwrap();
    assert_eq!((shop, marketplace, ledgers), (true, false, 4));
    let private_indexes: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid WHERE i.indrelid='social.private_voice_chats'::regclass AND c.relname IN ('private_voice_chats_caller_idx','private_voice_chats_callee_idx') AND NOT i.indisunique AND i.indisvalid").fetch_one(pool).await.unwrap();
    assert_eq!(
        private_indexes, 2,
        "both address access paths exist before migrate"
    );
    sqlx::raw_sql(PLACEHOLDER_BADGES)
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql(CLIENT_EVENTS_BEFORE_SEQ)
        .execute(pool)
        .await
        .unwrap();
    let client_events_before = client_events_filenode(pool).await;
    // Mirrored worlds before 0039_worlds_set_here: one whose owner restricted it and titled it
    // here, one left as the mirror wrote it.
    sqlx::raw_sql(
        "INSERT INTO worlds.worlds (name, access_type, title, mirror_source) \
           VALUES ('owner-set.dcl.eth', 'allow-list', 'Mine', 'https://up.example'); \
         INSERT INTO worlds.worlds (name, mirror_source) \
           VALUES ('as-mirrored.dcl.eth', 'https://up.example')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(!has_column(pool, "credits.captcha_challenges", "generated_at").await);
    let captcha_id:i64=sqlx::query_scalar("INSERT INTO credits.captcha_challenges(address,answer_x,expires_at) VALUES('0x2222222222222222222222222222222222222222',52.25,timezone('UTC',now())+interval '1 hour') RETURNING id").fetch_one(pool).await.unwrap();
    let captcha_before: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(c) FROM credits.captcha_challenges c WHERE id=$1")
            .bind(captcha_id)
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query("INSERT INTO credits.wallets(address,available,earned_available) VALUES('0x2222222222222222222222222222222222222222',12.5,0)").execute(pool).await.unwrap();
    let wallet_before:serde_json::Value=sqlx::query_scalar("SELECT to_jsonb(w) FROM credits.wallets w WHERE address='0x2222222222222222222222222222222222222222'").fetch_one(pool).await.unwrap();
    assert!(!has_column(pool, "camera_reel.images", "original_filename").await);
    assert!(!has_column(pool, "camera_reel.images", "image_content_type").await);
    let photo_id = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO camera_reel.images (id, user_address, image_hash, thumbnail_hash, metadata) \
         VALUES ($1, '0x1111111111111111111111111111111111111111', \
                 'legacy-photo', 'legacy-thumbnail', \
                 '{\"userAddress\":\"0x1111111111111111111111111111111111111111\",\"placeId\":\"legacy-place\"}')",
    )
    .bind(photo_id)
    .execute(pool)
    .await
    .unwrap();
    let photo_before: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(image) FROM camera_reel.images image WHERE id=$1")
            .bind(photo_id)
            .fetch_one(pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO explore.poster (kind,file,blob_cid,content_type,byte_size,origin,fetched_at)
         VALUES ('poster','legacy.bin','fixture','application/octet-stream',12,'upstream',now())",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(!has_column(pool, "content.processed_snapshots", "entity_types").await);
    let legacy_snapshot = catalyst::auth::hash_bytes_v1(b"legacy processed snapshot");
    sqlx::query("INSERT INTO content.processed_snapshots (hash, process_time) VALUES ($1, now())")
        .bind(&legacy_snapshot)
        .execute(pool)
        .await
        .unwrap();

    let done =
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(
        done.steps,
        expected_pending_steps(),
        "only steps the prepared capture lacks run; historical steps never replay"
    );
    assert_only_pending_steps_added(&historical_ledger, &step_ledger(pool).await);
    let estate_trigger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM pg_trigger WHERE tgrelid='shop.chain_cursor'::regclass
         AND tgname='reset_estate_creation_repair' AND tgenabled='O')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        estate_trigger,
        "upgrading installs the estate rebuild trigger"
    );
    let snapshots = catalyst::content::sync::LiveProcessedSnapshotStore::new(pool.clone());
    let hashes = [legacy_snapshot];
    let recorded_coverage: Vec<String> =
        sqlx::query_scalar("SELECT entity_types FROM content.processed_snapshots WHERE hash = $1")
            .bind(&hashes[0])
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(recorded_coverage.is_empty());
    let scenes = std::collections::HashSet::from(["scene".to_string()]);
    for filter in [None, Some(&scenes)] {
        assert!(
            snapshots
                .filter_processed_in_chunks(hashes.clone(), filter)
                .await
                .unwrap()
                .is_empty(),
            "a migrated receipt must leave the snapshot eligible for replay"
        );
    }
    snapshots
        .mark_processed_many(&hashes, Some(&scenes))
        .await
        .unwrap();
    assert!(
        snapshots
            .filter_processed_in_chunks(hashes.clone(), Some(&scenes))
            .await
            .unwrap()
            .contains(&hashes[0]),
        "a replay proves coverage for the current filter"
    );
    let captcha_after:(serde_json::Value,chrono::NaiveDateTime)=sqlx::query_as("SELECT to_jsonb(c)-'generated_at',generated_at FROM credits.captcha_challenges c WHERE id=$1").bind(captcha_id).fetch_one(pool).await.unwrap();
    assert_eq!(
        captcha_after.0, captcha_before,
        "migration keeps the live answer, expiry and consumption state"
    );
    let mut wallet_after:serde_json::Value=sqlx::query_scalar("SELECT to_jsonb(w) FROM credits.wallets w WHERE address='0x2222222222222222222222222222222222222222'").fetch_one(pool).await.unwrap();
    assert_eq!(
        wallet_after.as_object_mut().unwrap().remove("enrolled_at"),
        Some(serde_json::Value::Null),
        "an existing wallet supplies no historical enrollment date"
    );
    assert_eq!(
        wallet_before, wallet_after,
        "new goal relations never alter paid balances"
    );
    let goal_relations:i64=sqlx::query_scalar("SELECT count(*) FROM information_schema.tables WHERE table_schema='credits' AND table_name IN ('seasons','season_goals','program_opt_outs','goal_progress','photo_goal_receipts','goal_grants','captcha_attempts')").fetch_one(pool).await.unwrap();
    assert_eq!(goal_relations, 7);
    let seeded_seasons: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.seasons")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        seeded_seasons, 0,
        "upgrade never activates monetary programs"
    );

    let photo_after: (serde_json::Value, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT to_jsonb(image)-'original_filename'-'image_content_type', original_filename, image_content_type \
         FROM camera_reel.images image WHERE id=$1",
    )
    .bind(photo_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        photo_after,
        (photo_before.clone(), None, None),
        "the additive photo migrations preserve every existing value without inventing a filename or MIME"
    );
    assert!(
        !done.created.iter().any(|object| matches!(object,
        schema_migrate::Object::Index(name) if name == "social.private_voice_chats_caller_idx"
            || name == "social.private_voice_chats_callee_idx")),
        "migrate preserves the address access paths already created by the release"
    );
    // An index added to an existing table is created by the object pass (a step may not CREATE).
    assert!(done.created.iter().any(|object| matches!(object,
        schema_migrate::Object::Index(name) if name == "social.notification_deliveries_terminal_idx")));
    let terminal_idx: String = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE schemaname = 'social' AND indexname = 'notification_deliveries_terminal_idx'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        terminal_idx.contains("(updated_at) WHERE (state <> 'pending'::text)"),
        "{terminal_idx}"
    );
    assert!(has_column(pool, "explore.place_reports", "upload_token_hash").await);
    assert!(has_column(pool, "social.notifications", "in_app").await);
    assert!(has_column(pool, "social.event_notification_intents", "id").await);
    let owner_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT indexname FROM pg_indexes WHERE schemaname = 'explore' AND indexname IN ('place_world_owner_idx', 'place_world_local_owner_idx') ORDER BY indexname",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        owner_indexes,
        vec!["place_world_local_owner_idx", "place_world_owner_idx"],
        "the prepared owner access paths survive the v3 release"
    );

    assert_placeholder_badges_upgraded(pool).await;
    assert_client_events_sequenced(pool, client_events_before).await;

    let (permissions, granted): (serde_json::Value, bool) = sqlx::query_as(
        "SELECT permissions, permissions_granted FROM explore.event_profile_settings WHERE \"user\"='0xlegacy'"
    ).fetch_one(pool).await.unwrap();
    assert_eq!(
        permissions,
        serde_json::json!(["edit_any_event"]),
        "upgrade preserves settings data"
    );
    assert!(
        !granted,
        "self-writable legacy permissions cannot become authority"
    );

    let (quantity, source, credits): (i32, Option<String>, String) =
        sqlx::query_as("SELECT quantity, source, credits::text FROM credits.purchases")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        (quantity, source, credits.as_str()),
        (1, None, "50"),
        "the row survived and took the backfilled default"
    );
    let worlds: i64 =
        sqlx::query_scalar("SELECT count(*) FROM worlds.worlds WHERE name = 'upgrade.dcl.eth'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(worlds, 1);
    type Marked = (String, bool, Option<String>, bool, Option<String>);
    let marked: Vec<Marked> = sqlx::query_as(
        "SELECT name, access_set_here, access_set_by, settings_set_here, settings_set_by \
         FROM worlds.worlds WHERE name IN ('owner-set.dcl.eth', 'as-mirrored.dcl.eth') ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        marked,
        vec![
            ("as-mirrored.dcl.eth".into(), false, None, false, None),
            ("owner-set.dcl.eth".into(), true, None, true, None),
        ],
        "0039 marks what the owner set here, with no known setter"
    );
    let constraints: Vec<String> =
        sqlx::query_scalar("SELECT conname FROM pg_constraint WHERE conrelid = to_regclass('credits.purchases') AND conname IN ('purchases_quantity_check', 'purchases_source_check') ORDER BY 1")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        constraints,
        vec!["purchases_quantity_check", "purchases_source_check"]
    );
    let recorded: Vec<(String, bool)> =
        sqlx::query_as("SELECT step, created_fresh FROM meta.schema_steps ORDER BY step")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        recorded,
        every_step
            .iter()
            .map(|step| (step.clone(), false))
            .collect::<Vec<_>>()
    );

    assert!(
        schema_migrate::gaps(pool, catalyst::db::SCHEMA_SQL)
            .await
            .unwrap()
            .fatal()
            .is_empty()
    );
    catalyst::db::bootstrap(pool)
        .await
        .expect("serve accepts the upgraded database");
    assert!(
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty(),
        "a second run applies nothing"
    );
    // Storage parameters are tuning, never a gap serve refuses over; a step
    // that sets them must still leave what the bootstrap's `WITH (...)` says.
    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    assert_eq!(
        storage_parameters(pool).await,
        storage_parameters(&fresh.pool).await,
        "an upgraded database's storage parameters match a fresh one's"
    );
    fresh.drop().await;
    let photo_after_replay: (serde_json::Value, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT to_jsonb(image)-'original_filename'-'image_content_type', original_filename, image_content_type \
         FROM camera_reel.images image WHERE id=$1",
    )
    .bind(photo_id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(photo_after_replay, (photo_before, None, None));
    let captcha_replayed:(serde_json::Value,chrono::NaiveDateTime)=sqlx::query_as("SELECT to_jsonb(c)-'generated_at',generated_at FROM credits.captcha_challenges c WHERE id=$1").bind(captcha_id).fetch_one(pool).await.unwrap();
    assert_eq!(
        captcha_replayed, captcha_after,
        "replaying migrate never refreshes the challenge solve clock"
    );

    let status =
        schema_migrate::status(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(status.exit_code(), 0, "{:?}", status.lines());

    sqlx::query(
        "INSERT INTO explore.poster (kind,file,blob_cid,content_type,byte_size,origin,fetched_at)
         VALUES ('poster','new.avif','fixture','image/avif',16,'upstream',now())",
    )
    .execute(pool)
    .await
    .unwrap();
    let posters: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT file,content_type,byte_size FROM explore.poster ORDER BY file")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        posters,
        [
            ("legacy.bin".into(), "application/octet-stream".into(), 12),
            ("new.avif".into(), "image/avif".into(), 16),
        ]
    );

    // a change no step covers (a column dropped by hand) is refused, with nothing applied
    sqlx::query("ALTER TABLE worlds.worlds DROP COLUMN title")
        .execute(pool)
        .await
        .unwrap();
    match schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
    {
        Err(MigrateError::Drift(cols)) => assert_eq!(cols, "worlds.worlds.title"),
        other => panic!("{other:?}"),
    }
    let status =
        schema_migrate::status(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert_eq!(status.exit_code(), 4, "{:?}", status.lines());

    // another version is never migrate's to handle
    sqlx::query("UPDATE meta.schema SET version = version + 1 WHERE id = 1")
        .execute(pool)
        .await
        .unwrap();
    match schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
    {
        Err(MigrateError::Incompatible { version, .. }) => {
            assert_eq!(version, catalyst::db::SCHEMA_VERSION + 1)
        }
        other => panic!("{other:?}"),
    }
    old.drop().await;
}

/// `0007_mirror_origin`: the one origin column, backfilled from the markers
/// it replaces. A place derived from this node's scenes (raw.local) and an
/// event created here (its overlay written in the creating transaction,
/// whether the payload still says so or a moderation replaced it) become
/// 'local'; an overlay that edited a mirrored event leaves it 'upstream', so
/// the next pass writes the upstream's fields back (released, not frozen),
/// while a local event keeps its own. An operator's moderation or delete of a
/// mirrored event is carried into `event_moderation` before that pass, so it
/// survives the release. A community with no member row is a mirrored one.
#[tokio::test]
async fn the_origin_backfill_keeps_local_rows_and_releases_edited_mirrored_events() {
    let Some(old) = prepared_v2(Some(ORIGIN_ROWS)).await else {
        return;
    };
    let pool = &old.pool;
    let local_community: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM social.communities WHERE name='here'")
            .fetch_one(pool)
            .await
            .unwrap();
    let mirrored_community: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM social.communities WHERE name='there'")
            .fetch_one(pool)
            .await
            .unwrap();
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let places: Vec<(String, String)> =
        sqlx::query_as("SELECT id, origin FROM explore.place ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        places,
        [
            ("derived".into(), "local".into()),
            ("mirrored".into(), "upstream".into())
        ]
    );
    let events: Vec<(String, String)> =
        sqlx::query_as("SELECT id, origin FROM explore.event ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(
        events,
        [
            ("created".into(), "local".into()),
            ("deleted-here".into(), "upstream".into()),
            ("edited".into(), "upstream".into()),
            ("featured-here".into(), "upstream".into()),
            ("moderated".into(), "local".into()),
            ("plain".into(), "upstream".into()),
            ("rejected-here".into(), "upstream".into()),
        ]
    );
    let communities: Vec<(uuid::Uuid, String)> =
        sqlx::query_as("SELECT id, origin FROM social.communities WHERE id = ANY($1)")
            .bind(vec![local_community, mirrored_community])
            .fetch_all(pool)
            .await
            .unwrap();
    let origin_of = |id| {
        communities
            .iter()
            .find(|(c, _)| *c == id)
            .map(|(_, o)| o.as_str())
    };
    assert_eq!(
        (origin_of(local_community), origin_of(mirrored_community)),
        (Some("local"), Some("upstream"))
    );

    use catalyst::explore::events::mirror::upsert_event;
    for id in ["edited", "created"] {
        let upstream = serde_json::json!({ "id": id, "name": "from upstream" });
        assert!(upsert_event(pool, &upstream).await.unwrap());
    }
    let names: Vec<(String, String)> = sqlx::query_as(
        "SELECT id, name FROM explore.event WHERE id IN ('edited', 'created') ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        names,
        [
            ("created".into(), "created".into()),
            ("edited".into(), "from upstream".into()),
        ],
        "the released event takes the upstream's fields, the local one keeps its own"
    );
    for id in ["rejected-here", "deleted-here"] {
        let upstream = serde_json::json!({ "id": id, "name": "from upstream", "approved": true });
        assert!(upsert_event(pool, &upstream).await.unwrap());
    }
    let upstream = serde_json::json!({ "id": "featured-here", "name": "from upstream",
                                       "approved": false, "rejected": true, "highlighted": false });
    assert!(upsert_event(pool, &upstream).await.unwrap());
    type Moderated = (String, String, bool, bool, Option<bool>, Option<bool>);
    let moderated: Vec<Moderated> = sqlx::query_as(
        "SELECT id, name, approved, highlighted, (raw->>'rejected')::boolean, \
                (raw->>'deleted_by_admin')::boolean \
         FROM explore.event WHERE id IN ('rejected-here', 'deleted-here', 'featured-here') ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        moderated,
        [
            (
                "deleted-here".into(),
                "from upstream".into(),
                true,
                false,
                None,
                Some(true)
            ),
            (
                "featured-here".into(),
                "from upstream".into(),
                false,
                true,
                Some(true),
                None
            ),
            (
                "rejected-here".into(),
                "from upstream".into(),
                false,
                true,
                Some(true),
                None
            ),
        ],
        "the upstream's fields land and the operator's decisions stay; a flag the \
         operator never touched (featured-here's approval) is the upstream's"
    );
    let reasons: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT id, raw->>'rejection_reason', raw->>'deleted_reason' FROM explore.event \
         WHERE id IN ('rejected-here', 'deleted-here') ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        reasons,
        [
            ("deleted-here".into(), None, Some("duplicate".into())),
            ("rejected-here".into(), Some("spam".into()), None),
        ],
        "the operator's reasons survive the pass"
    );
    type Overlay = (
        String,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        String,
    );
    let overlays: Vec<Overlay> =
        sqlx::query_as(
            "SELECT event_id, approved, rejected, highlighted, hidden, set_by FROM explore.event_moderation ORDER BY event_id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
    assert_eq!(
        overlays,
        [
            (
                "deleted-here".into(),
                None,
                None,
                None,
                Some(true),
                "0xd".into()
            ),
            (
                "featured-here".into(),
                None,
                None,
                Some(true),
                None,
                "0xd".into()
            ),
            (
                "rejected-here".into(),
                Some(false),
                Some(true),
                Some(true),
                None,
                "0xd".into()
            ),
        ]
    );
    old.drop().await;
}

#[tokio::test]
async fn stamped_database_additive_pass_installs_livekit_intents_and_preserves_bans() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    sqlx::raw_sql(sqlx::AssertSqlSafe(release_v3()))
        .execute(pool)
        .await
        .unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    // Model the exact preceding deployed layout: current stamp/step ledger and
    // moderation rows exist, but the newly added relation and its indexes do not.
    sqlx::query("DROP TABLE social.livekit_removal_intents")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES ('upgrade-room','upgrade-wallet','upgrade-owner')").execute(pool).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM social.scene_bans WHERE place_id='upgrade-room'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    let indexes:i64=sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE schemaname='social' AND tablename='livekit_removal_intents'").fetch_one(pool).await.unwrap();
    assert_eq!(
        indexes, 3,
        "primary, due, and captured-room indexes survive idempotent additive migration"
    );
    sqlx::query("INSERT INTO social.livekit_removal_intents(root_key,generation,cause_kind,wallet,actor) VALUES ('upgrade-root',gen_random_uuid(),'block','upgrade-wallet','upgrade-wallet')").execute(pool).await.unwrap();
    let claimed:i64=sqlx::query_scalar("WITH due AS (SELECT root_key,target_key FROM social.livekit_removal_intents WHERE next_attempt_at<=timezone('UTC',now()) AND claim_until IS NULL ORDER BY next_attempt_at,created_at,root_key,target_key FOR UPDATE SKIP LOCKED LIMIT 16), claimed AS (UPDATE social.livekit_removal_intents t SET claim_id=gen_random_uuid(),claim_until=timezone('UTC',now())+interval '60 seconds' FROM due WHERE t.root_key=due.root_key AND t.target_key=due.target_key RETURNING t.root_key) SELECT count(*) FROM claimed").fetch_one(pool).await.unwrap();
    assert_eq!(claimed, 1);
    old.drop().await;
}

async fn release_result(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let result = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *connection)
        .await
        .map(|_| ());
    if result.is_err() {
        sqlx::query("ROLLBACK").execute(&mut *connection).await?;
    }
    result
}

const TELEMETRY_RETIRED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/telemetry-retired.sql"
));

#[tokio::test]
async fn the_telemetry_release_waits_for_the_migrated_layout_and_a_quiet_sink_then_drops_the_schema()
 {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(TELEMETRY_RETIRED.matches(stop_on_error).count(), 1);
    let release = TELEMETRY_RETIRED.replace(stop_on_error, "");
    let sink_schema = |pool: PgPool| async move {
        sqlx::query_scalar::<_, bool>("SELECT to_regnamespace('telemetry') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert!(
        has_relation(pool, "telemetry.events").await,
        "the fixture carries the sink's schema"
    );
    // Before the steps the release refuses and changes nothing.
    assert!(release_result(pool, &release).await.is_err());
    assert!(has_relation(pool, "telemetry.events").await);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    // A row the sink took minutes ago means an old serve still writes.
    sqlx::query("INSERT INTO telemetry.events (source, body) VALUES ('segment', '{}')")
        .execute(pool)
        .await
        .unwrap();
    assert!(release_result(pool, &release).await.is_err());
    assert!(has_relation(pool, "telemetry.events").await);
    sqlx::query("UPDATE telemetry.events SET received_at = received_at - interval '1 hour'")
        .execute(pool)
        .await
        .unwrap();
    release_result(pool, &release).await.unwrap();
    assert!(!sink_schema(pool.clone()).await);
    assert!(has_relation(pool, "ops.admin_audit").await);
    release_result(pool, &release)
        .await
        .expect("a second run notes the schema is gone");
    old.drop().await;
}

#[tokio::test]
async fn private_voice_release_retains_rows_and_indexes_before_stamp_then_migrate_replays_nothing()
{
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    let pending = uuid::Uuid::new_v4();
    let media = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,'pending-caller','pending-callee'),($2,'media-caller','media-callee')").bind(pending).bind(media).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.private_voice_chat_participants(call_id,address,status) VALUES($1,'media-caller','connection_interrupted'),($1,'media-callee','not_connected')").bind(media).execute(pool).await.unwrap();
    let snapshot = "SELECT jsonb_build_object('calls',(SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM social.private_voice_chats c),'participants',(SELECT jsonb_agg(to_jsonb(p)-'webhook_version' ORDER BY call_id,address) FROM social.private_voice_chat_participants p))";
    let before: serde_json::Value = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
    assert!(matches!(
        catalyst::db::bootstrap(pool).await,
        Err(catalyst::db::BootstrapError::Mismatch { version: 2, .. })
    ));
    assert!(matches!(
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL).await,
        Err(MigrateError::Incompatible { version: 2, .. })
    ));
    release_result(pool, &release_v3()).await.unwrap();
    let after: serde_json::Value = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
    assert_eq!(
        before, after,
        "the release changes no call or participant value"
    );
    assert!(
        release_result(pool, &release_v3()).await.is_err(),
        "version guard refuses replay"
    );
    let constraints: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_constraint WHERE conrelid='social.private_voice_chats'::regclass AND conname IN ('private_voice_chats_caller_key','private_voice_chats_callee_key')").fetch_one(pool).await.unwrap();
    assert_eq!(constraints, 0);
    let indexes: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid WHERE i.indrelid='social.private_voice_chats'::regclass AND c.relname IN ('private_voice_chats_caller_idx','private_voice_chats_callee_idx') AND NOT i.indisunique AND i.indisvalid").fetch_one(pool).await.unwrap();
    assert_eq!(
        indexes, 2,
        "atomic release already created both address access paths"
    );
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let stamps_sql = "SELECT call_id,address,webhook_version FROM social.private_voice_chat_participants ORDER BY call_id,address";
    let stamps: Vec<(uuid::Uuid, String, uuid::Uuid)> =
        sqlx::query_as(stamps_sql).fetch_all(pool).await.unwrap();
    assert_eq!(
        stamps.len(),
        2,
        "both preserved participants receive an initial stamp"
    );
    assert_ne!(
        stamps[0].2, stamps[1].2,
        "initial webhook stamps are distinct"
    );
    catalyst::db::bootstrap(pool).await.unwrap();
    assert!(
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    let replayed_stamps: Vec<(uuid::Uuid, String, uuid::Uuid)> =
        sqlx::query_as(stamps_sql).fetch_all(pool).await.unwrap();
    assert_eq!(
        stamps, replayed_stamps,
        "bootstrap and migration replay preserve the exact session stamps"
    );
    let after: serde_json::Value = sqlx::query_scalar(snapshot).fetch_one(pool).await.unwrap();
    assert_eq!(
        before, after,
        "migrate and replay retain every historical stored value"
    );
    let ledger: i64 = sqlx::query_scalar("SELECT count(*) FROM meta.schema_steps")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        usize::try_from(ledger).unwrap(),
        schema_migrate::parse_steps(catalyst::db::MIGRATIONS_SQL).len()
    );
    old.drop().await;
}

#[tokio::test]
async fn private_voice_release_refuses_overlapping_or_non_normalized_pending_without_changes() {
    for unnormalized in [false, true] {
        let Some(old) = prepared_v2(None).await else {
            return;
        };
        let pool = &old.pool;
        sqlx::query("INSERT INTO social.private_voice_chats(id,caller_address,callee_address) VALUES($1,$2,'callee'),($3,'other-caller',$4)").bind(uuid::Uuid::new_v4()).bind(if unnormalized {"MixedCaller"} else {"caller"}).bind(uuid::Uuid::new_v4()).bind(if unnormalized {"other-callee"} else {"caller"}).execute(pool).await.unwrap();
        let result = release_result(pool, &release_v3()).await.unwrap_err();
        assert!(
            result.to_string().contains(if unnormalized {
                "non-normalized pending"
            } else {
                "overlapping pending"
            }),
            "{result}"
        );
        let (version,rows,constraints):(i32,i64,i64)=sqlx::query_as("SELECT (SELECT version FROM meta.schema WHERE id=1),(SELECT count(*) FROM social.private_voice_chats),(SELECT count(*) FROM pg_constraint WHERE conrelid='social.private_voice_chats'::regclass AND conname IN ('private_voice_chats_caller_key','private_voice_chats_callee_key'))").fetch_one(pool).await.unwrap();
        assert_eq!(
            (version, rows, constraints),
            (2, 2, 2),
            "a refused release leaves the stamp, rows and constraints intact"
        );
        old.drop().await;
    }
}

async fn seed_notification_facts(pool: &PgPool) -> serde_json::Value {
    sqlx::raw_sql("INSERT INTO social.communities(id,name,owner_address,voice_notification_scope,voice_notification_generation,voice_notification_expires_at) VALUES ('a1111111-b111-4111-8111-e11111111111','fresh','owner','all','11111111-1111-4111-8111-111111111111','2100-01-02 03:04:05.123456'),('a2222222-b222-4222-8222-e22222222222','expired','owner','members','22222222-2222-4222-8222-222222222222','2000-01-02 03:04:05.654321'),('a3333333-b333-4333-8333-e33333333333','no facts','owner',NULL,NULL,NULL)")
        .execute(pool).await.unwrap();
    sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(id::text,id,voice_notification_scope,voice_notification_generation,voice_notification_expires_at) ORDER BY id) FROM social.communities WHERE voice_notification_generation IS NOT NULL").fetch_one(pool).await.unwrap()
}
async fn assert_v2_facts(pool: &PgPool, original: &serde_json::Value) {
    let actual:serde_json::Value=sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(id::text,id,voice_notification_scope,voice_notification_generation,voice_notification_expires_at) ORDER BY id) FROM social.communities WHERE voice_notification_generation IS NOT NULL").fetch_one(pool).await.unwrap();
    assert_eq!(&actual, original);
    let (version, target, constraints):(i32,bool,i64)=sqlx::query_as("SELECT (SELECT version FROM meta.schema WHERE id=1),to_regclass('social.community_voice_notifications') IS NOT NULL,(SELECT count(*) FROM pg_constraint WHERE conrelid='social.private_voice_chats'::regclass AND conname IN ('private_voice_chats_caller_key','private_voice_chats_callee_key'))").fetch_one(pool).await.unwrap();
    assert_eq!((version, target, constraints), (2, false, 2));
}

#[tokio::test]
async fn composed_voice_release_rolls_back_connection_loss_at_each_boundary_then_retries_exactly() {
    // The fixture is the actual v2 executor's output. These are prefixes of
    // the production release, with its include expanded from the same bytes.
    let release = release_v3();
    for boundary in [
        "-- Cutover boundary: destination created.",
        "-- Cutover boundary: legacy facts verified.",
        "-- Cutover boundary: replacement indexes created.",
        "UPDATE meta.schema SET version = 3",
    ] {
        let Some(old) = prepared_v2(None).await else {
            return;
        };
        let pool = &old.pool;
        let original = seed_notification_facts(pool).await;
        let ledger_before = step_ledger(pool).await;
        let end = release.find(boundary).unwrap();
        let mut interrupted = pool.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(release[..end].to_owned()))
            .execute(&mut *interrupted)
            .await
            .unwrap();
        interrupted.close().await.unwrap();
        assert_v2_facts(pool, &original).await;
        release_result(pool, &release).await.unwrap();
        let copied:serde_json::Value=sqlx::query_scalar("SELECT jsonb_agg(jsonb_build_array(raw_community_id,community_id,notification_scope,generation,expires_at) ORDER BY community_id) FROM social.community_voice_notifications").fetch_one(pool).await.unwrap();
        assert_eq!(
            copied, original,
            "{boundary}: exact legacy canonical key, scope, generation and TTL including expired"
        );
        for column in [
            "voice_notification_scope",
            "voice_notification_generation",
            "voice_notification_expires_at",
        ] {
            assert!(!has_column(pool, "social.communities", column).await);
        }
        let retired: bool = sqlx::query_scalar(
            "SELECT to_regclass('social.communities_voice_notifications_idx') IS NULL",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(retired);
        assert!(
            release_result(pool, &release).await.is_err(),
            "committed stamp prevents replay/mixed-version use"
        );
        let applied =
            schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
                .await
                .unwrap();
        assert_eq!(
            applied.steps,
            expected_pending_steps(),
            "only new main event-hook steps apply; historical 0020 never re-adds retired columns"
        );
        catalyst::db::bootstrap(pool).await.unwrap();
        assert!(
            schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty()
        );
        assert_only_pending_steps_added(&ledger_before, &step_ledger(pool).await);
        // New aliases are additional facts, never an overwrite of the canonical backfill.
        sqlx::query("INSERT INTO social.community_voice_notifications(raw_community_id,community_id,notification_scope,generation,expires_at) SELECT upper(raw_community_id),community_id,'members',gen_random_uuid(),expires_at+interval '1 hour' FROM social.community_voice_notifications").execute(pool).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM social.community_voice_notifications"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            4
        );
        old.drop().await;
    }
}

#[tokio::test]
async fn voice_release_refuses_existing_destination_without_overwriting_or_retiring_legacy_facts() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    let original = seed_notification_facts(pool).await;
    sqlx::raw_sql(VOICE_FACTS).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO social.community_voice_notifications(raw_community_id,community_id,notification_scope,generation,expires_at) VALUES('A1111111-B111-4111-8111-E11111111111','a1111111-b111-4111-8111-e11111111111','members',gen_random_uuid(),'2200-01-01')").execute(pool).await.unwrap();
    let prior: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(t) FROM social.community_voice_notifications t")
            .fetch_one(pool)
            .await
            .unwrap();
    let refused = release_result(pool, &release_v3()).await.unwrap_err();
    assert!(
        refused.to_string().contains("destination already exists"),
        "{refused}"
    );
    let after: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(t) FROM social.community_voice_notifications t")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(prior, after);
    sqlx::query("DROP TABLE social.community_voice_notifications")
        .execute(pool)
        .await
        .unwrap();
    assert_v2_facts(pool, &original).await;
    old.drop().await;
}

#[test]
fn prepared_v2_capture_bytes_match_the_pinned_provenance_manifest() {
    use sha2::{Digest, Sha256};
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/schema/v2-prepared-c1fab3991.json")).unwrap();
    assert_eq!(
        manifest["revision"],
        "c1fab3991444f7f95522683b488ae35371c7277b"
    );
    for (file, bytes) in [
        ("v2-prepared-c1fab3991.sql", PREPARED_V2),
        ("v2-upgrade-rows-c1fab3991.sql", UPGRADE_ROWS),
        ("v2-origin-rows-c1fab3991.sql", ORIGIN_ROWS),
    ] {
        let entry = manifest["outputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["file"] == file)
            .unwrap();
        assert_eq!(
            entry["sha256"],
            hex::encode(Sha256::digest(bytes.as_bytes())),
            "{file}: capture drift"
        );
    }
}

#[test]
fn shipped_main_v2_capture_matches_its_pinned_executor_provenance() {
    use sha2::{Digest, Sha256};
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/schema/v2-main-0fb63aa3f.json")).unwrap();
    assert_eq!(
        manifest["revision"],
        "0fb63aa3ff0bf7e7cf515dab06e00263807a7fd6"
    );
    assert_eq!(
        manifest["outputs"][0]["sha256"],
        hex::encode(Sha256::digest(MAIN_V2.as_bytes()))
    );
    assert!(!MAIN_V2.contains("0020_social_voice_notifications"));
}

/// The object pass leaves an installed function alone, so step
/// `0114_explore_place_removal_deployer` is what gives a stamped database the
/// removal trigger body a fresh one has.
#[tokio::test]
async fn an_upgraded_removal_trigger_records_the_signed_deployer_as_a_fresh_database_does() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    async fn body(pool: &PgPool) -> String {
        sqlx::query_scalar(
            "SELECT p.prosrc FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = 'explore' AND p.proname = 'capture_place_removal'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }
    assert!(!body(pool).await.contains("deployer"));
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    assert_eq!(body(pool).await, body(&fresh.pool).await);
    fresh.drop().await;
    // A derived place records its deployer, not the owner its scene names;
    // a row without the key records its owner.
    sqlx::raw_sql(
        "INSERT INTO explore.place (id, base_position, raw) VALUES \
           ('derived', '7,7', '{\"source\":\"content\",\"positions\":[\"7,7\"],\"owner\":\"0xscene\",\"deployer\":\"0xsigned\"}'), \
           ('mirrored', '7,8', '{\"positions\":[\"7,8\"],\"owner\":\"0xowner\"}'); \
         UPDATE explore.place SET disabled = true WHERE id IN ('derived', 'mirrored')",
    )
    .execute(pool)
    .await
    .unwrap();
    let recorded: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT place_id, owner_address FROM explore.place_removal_pending \
         WHERE place_id IN ('derived', 'mirrored') ORDER BY place_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        recorded,
        vec![
            ("derived".to_string(), Some("0xsigned".to_string())),
            ("mirrored".to_string(), Some("0xowner".to_string())),
        ]
    );
    old.drop().await;
}

#[tokio::test]
async fn earlier_event_hook_layouts_upgrade_without_losing_intents() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    // Model the actual earlier development layout: the events-only outbox
    // (no longer declared, so the object pass never creates it) as its first
    // version laid it out, with a submission still queued in it, and the
    // event-hook steps still to run.
    sqlx::raw_sql("CREATE TABLE explore.event_moderation_hooks (id uuid PRIMARY KEY, event_id text NOT NULL, kind text NOT NULL, event jsonb NOT NULL, \
            created_at timestamp without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'), next_attempt_at timestamp without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'), \
            attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 6), claim uuid, completed_at timestamp without time zone);
        CREATE INDEX event_moderation_hooks_due_idx ON explore.event_moderation_hooks(next_attempt_at,id) WHERE completed_at IS NULL AND attempts<6;
        CREATE TABLE explore.event_moderation_hook_activation (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), activated_at timestamp without time zone NOT NULL);
        DELETE FROM meta.schema_steps WHERE step IN ('0018_event_hook_compatibility','0019_event_hook_admin_priority','0029_explore_parity');
        INSERT INTO explore.event_moderation_hooks(id,event_id,kind,event) VALUES(gen_random_uuid(),'retained-submission','submitted','{\"name\":\"Retained intent\"}'); \
        INSERT INTO explore.event_moderation_hooks(id,event_id,kind,event,claim,attempts,next_attempt_at) VALUES(gen_random_uuid(),'claimed-submission','submitted','{}',gen_random_uuid(),1,(now() AT TIME ZONE 'UTC') + interval '1 minute')")
        .execute(pool).await.unwrap();
    let result =
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap();
    assert!(
        result
            .steps
            .iter()
            .any(|step| step == "0018_event_hook_compatibility")
    );
    assert!(has_column(pool, "explore.event_moderation_hooks", "creator_address").await);
    assert!(has_column(pool, "explore.event_moderation_hooks", "subject").await);
    assert!(
        has_column(pool, "explore.moderation_hooks", "channel").await,
        "the object pass creates the outbox that replaced the events table"
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM explore.event_moderation_hooks WHERE event_id='retained-submission' AND event->>'name'='Retained intent'")
        .fetch_one(pool).await.unwrap(),1, "the steps never touch the queued intent");
    // The worker's first pass moves it where the new binary reads.
    assert_eq!(
        catalyst::explore::moderation_hooks::adopt_legacy_rows(pool)
            .await
            .unwrap(),
        1
    );
    let adopted: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT channel, kind, payload FROM explore.moderation_hooks WHERE subject='retained-submission'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        adopted,
        (
            "events".into(),
            "submitted".into(),
            serde_json::json!({"name":"Retained intent"})
        )
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM explore.event_moderation_hooks")
            .fetch_one(pool)
            .await
            .unwrap(),
        1,
        "the row an older worker claimed waits for its retry minute"
    );
    sqlx::query("UPDATE explore.event_moderation_hooks SET next_attempt_at = (now() AT TIME ZONE 'UTC') - interval '1 second'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        catalyst::explore::moderation_hooks::adopt_legacy_rows(pool)
            .await
            .unwrap(),
        1,
        "due, it moves"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM explore.event_moderation_hooks")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
    sqlx::query("INSERT INTO explore.moderation_hooks(id,channel,subject,kind,payload,creator_address,edit_bucket) VALUES(gen_random_uuid(),'events','new-edit','edited','{}','creator',timezone('UTC',now()))")
        .execute(pool).await.unwrap();
    assert!(
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    old.drop().await;
}

#[tokio::test]
async fn world_admission_object_upgrade_and_explicit_ban_release_preserve_existing_state() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    sqlx::raw_sql(sqlx::AssertSqlSafe(release_v3()))
        .execute(pool)
        .await
        .unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    catalyst::worlds::rooms::ensure_world_scene_ban_release(pool)
        .await
        .expect("a fresh upgraded catalogue does not need a release conversion");
    let notifications: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger t JOIN pg_proc f ON f.oid = t.tgfoid \
         WHERE f.oid = 'worlds.notify_world_authority'::regproc AND NOT t.tgisinternal",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        notifications, 5,
        "the object pass adds the stream key triggers"
    );
    // The scene admin release runs after the migrate, which creates what it reads.
    sqlx::raw_sql(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/releases/scene-admin-place-keys.sql"
    )))
    .execute(pool)
    .await
    .unwrap();
    catalyst::worlds::rooms::ensure_scene_admin_place_release(pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/releases/genesis-scene-ban-keys.sql"
    )))
    .execute(pool)
    .await
    .unwrap();
    catalyst::worlds::rooms::ensure_genesis_scene_ban_release(pool)
        .await
        .unwrap();
    // The previous main has the same schema version and throttle relation,
    // but not this additive queue. Only this test-owned database is changed.
    sqlx::query("DROP TABLE social.world_access_rechecks")
        .execute(pool)
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO worlds.worlds(name) VALUES('release.dcl.eth'); INSERT INTO worlds.world_scenes(world_name,entity_id,deployment_auth_chain,entity,deployer,parcels,size) VALUES('release.dcl.eth','scene-old','[]','{}','owner',ARRAY['2,3'],1); INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES('scene-old','wallet','owner'); INSERT INTO social.world_secret_attempts(world_name,subject,attempts,window_start) VALUES('release.dcl.eth','caller',2,'2026-01-01');").execute(pool).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let installed: bool =
        sqlx::query_scalar("SELECT to_regclass('social.world_access_rechecks') IS NOT NULL")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(installed);
    let error = catalyst::worlds::rooms::ensure_world_scene_ban_release(pool)
        .await
        .expect_err("object migrations cannot certify the explicit row conversion");
    assert!(
        error
            .to_string()
            .contains("schemas/releases/world-scene-ban-keys.sql")
    );
    // Every Rust trim whitespace must preserve a declared base rather than
    // choosing the lower fallback parcel. Include active and retained aliases.
    let whitespace = [
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{85}', '\u{a0}', '\u{1680}', '\u{2000}',
        '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}',
        '\u{2008}', '\u{2009}', '\u{200a}', '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}',
        '\u{3000}',
    ];
    for (i, space) in whitespace.into_iter().enumerate() {
        let entity = format!("unicode-{i}");
        let parcel = format!("{space}02{space},{space}003{space}");
        assert_eq!(
            catalyst::comms::world_identity::Parcel::parse(&parcel)
                .unwrap()
                .canonical(),
            "2,3"
        );
        let document = serde_json::json!({"metadata":{"scene":{"base":parcel}}});
        sqlx::query("INSERT INTO worlds.retired_world_scenes(world_name,entity_id,entity,parcels) VALUES('release.dcl.eth',$1,$2,$3)")
            .bind(&entity).bind(document).bind(vec!["0,0".to_owned(), parcel])
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES($1,$2,'owner')")
            .bind(&entity).bind(format!("unicode-wallet-{i}")).execute(pool).await.unwrap();
    }
    sqlx::raw_sql("INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES('genesis-unmapped','genesis-wallet','owner'); INSERT INTO worlds.retired_world_scenes(world_name,entity_id,entity,parcels) VALUES('release.dcl.eth','invalid-parcels','{}',ARRAY['invalid']); INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES('invalid-parcels','invalid-wallet','owner')")
        .execute(pool).await.unwrap();
    let release = include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/releases/world-scene-ban-keys.sql"
    ));
    for _ in 0..2 {
        sqlx::raw_sql(release).execute(pool).await.unwrap();
    }
    let bans: Vec<String> =
        sqlx::query_scalar("SELECT place_id FROM social.scene_bans WHERE banned_address='wallet'")
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(bans, vec!["release.dcl.eth:2,3"]);
    catalyst::worlds::rooms::ensure_world_scene_ban_release(pool)
        .await
        .expect("converted catalogue passes while Genesis/unmapped/malformed rows remain");
    let unicode_keys: Vec<String> = sqlx::query_scalar(
        "SELECT place_id FROM social.scene_bans WHERE banned_address LIKE 'unicode-wallet-%'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(unicode_keys.len(), whitespace.len());
    assert!(unicode_keys.iter().all(|key| key == "release.dcl.eth:2,3"));
    let untouched: i64 = sqlx::query_scalar("SELECT count(*) FROM social.scene_bans WHERE place_id IN ('genesis-unmapped','invalid-parcels')")
        .fetch_one(pool).await.unwrap();
    assert_eq!(untouched, 2);
    // A retained-only mapping must also prevent serving until converted.
    sqlx::query("INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES('unicode-0','retained-wallet','owner')")
        .execute(pool).await.unwrap();
    assert!(
        catalyst::worlds::rooms::ensure_world_scene_ban_release(pool)
            .await
            .is_err()
    );
    sqlx::raw_sql(release).execute(pool).await.unwrap();
    catalyst::worlds::rooms::ensure_world_scene_ban_release(pool)
        .await
        .unwrap();
    let attempts: i32 = sqlx::query_scalar(
        "SELECT attempts FROM social.world_secret_attempts WHERE world_name='release.dcl.eth'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(attempts, 2);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    old.drop().await;
}

const RETIRED_HOOK_TABLES_RELEASE: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/explore-retired-hook-tables.sql"
));

/// The release as SQLx runs it: psql owns the `\set` line.
fn retired_hook_tables_release() -> String {
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(
        RETIRED_HOOK_TABLES_RELEASE.matches(stop_on_error).count(),
        1
    );
    RETIRED_HOOK_TABLES_RELEASE.replace(stop_on_error, "")
}

async fn has_relation(pool: &PgPool, name: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_retired_hook_tables_release_adopts_the_pending_rows_then_drops_the_tables() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    // The earlier layouts: the events-only outbox with its activation row and
    // the upcoming-notice queue, none of which the bootstrap declares now.
    sqlx::raw_sql("CREATE TABLE explore.event_moderation_hooks (id uuid PRIMARY KEY, event_id text NOT NULL, kind text NOT NULL, event jsonb NOT NULL, \
            created_at timestamp without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'), next_attempt_at timestamp without time zone NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'), \
            attempts integer NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 6), claim uuid, completed_at timestamp without time zone); \
        CREATE TABLE explore.event_moderation_hook_activation (singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton), activated_at timestamp without time zone NOT NULL); \
        CREATE TABLE explore.event_upcoming_hooks (event_id text NOT NULL, occurrence_start timestamp without time zone NOT NULL, name text NOT NULL, PRIMARY KEY (event_id, occurrence_start)); \
        DELETE FROM meta.schema_steps WHERE step IN ('0018_event_hook_compatibility','0019_event_hook_admin_priority','0029_explore_parity'); \
        INSERT INTO explore.event_moderation_hook_activation (activated_at) VALUES ('2026-01-01 00:00:00'); \
        INSERT INTO explore.event_moderation_hooks (id,event_id,kind,event) VALUES (gen_random_uuid(),'pending-submission','submitted','{\"name\":\"Pending\"}'); \
        INSERT INTO explore.event_moderation_hooks (id,event_id,kind,event,completed_at) VALUES (gen_random_uuid(),'delivered-submission','submitted','{}',now() AT TIME ZONE 'UTC'); \
        INSERT INTO explore.event_upcoming_hooks (event_id,occurrence_start,name) VALUES ('e','2026-01-01 00:00:00','')")
        .execute(pool).await.unwrap();
    // Before the steps the release refuses and changes nothing.
    assert!(
        release_result(pool, &retired_hook_tables_release())
            .await
            .is_err()
    );
    assert!(has_relation(pool, "explore.event_moderation_hooks").await);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    release_result(pool, &retired_hook_tables_release())
        .await
        .unwrap();
    for name in [
        "explore.event_moderation_hooks",
        "explore.event_moderation_hook_activation",
        "explore.event_upcoming_hooks",
    ] {
        assert!(!has_relation(pool, name).await, "{name} is dropped");
    }
    let adopted: (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT channel, kind, payload FROM explore.moderation_hooks WHERE subject='pending-submission'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        adopted,
        (
            "events".into(),
            "submitted".into(),
            serde_json::json!({"name":"Pending"})
        )
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM explore.moderation_hooks WHERE subject='delivered-submission'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0,
        "a delivered row is not kept"
    );
    let activated: chrono::NaiveDateTime =
        sqlx::query_scalar("SELECT activated_at FROM explore.moderation_hook_activation")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(
        activated,
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap(),
        "the outbox keeps the earlier activation"
    );
    // The job finds nothing to adopt and the object pass creates nothing back.
    assert_eq!(
        catalyst::explore::moderation_hooks::adopt_legacy_rows(pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
            .await
            .unwrap()
            .is_empty()
    );
    old.drop().await;
}

const LOGS_PERMISSIONS_RETIRED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/worlds-logs-permissions-retired.sql"
));

/// Runs a release that drops indexes concurrently as psql does: each
/// blank-line-separated statement on its own, outside a transaction,
/// stopping at the first error.
async fn release_statements(pool: &PgPool, sql: &str) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    for statement in sql.split("\n\n").filter(|s| !s.trim().is_empty()) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&mut *connection)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_logs_permissions_release_waits_for_the_decoded_function_then_drops_the_old_one() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(LOGS_PERMISSIONS_RETIRED.matches(stop_on_error).count(), 1);
    let release = LOGS_PERMISSIONS_RETIRED.replace(stop_on_error, "");
    let has_function = |signature: &'static str| async move {
        sqlx::query_scalar::<_, bool>("SELECT to_regprocedure($1) IS NOT NULL")
            .bind(signature)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let old_objects = [
        "worlds.world_scenes_logs_permissions_idx",
        "content.deployments_scene_logs_permissions_idx",
    ];
    for index in old_objects {
        assert!(
            has_relation(pool, index).await,
            "the fixture carries {index}"
        );
    }
    // Before the object pass creates the decoded function it refuses and changes nothing.
    assert!(release_statements(pool, &release).await.is_err());
    assert!(has_function("worlds.logs_permissions(text)").await);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    for index in old_objects {
        assert!(
            has_relation(pool, index).await,
            "the object pass keeps {index}"
        );
    }
    // A database the previous binary migrated also holds the decoded index
    // on the unwrapped metadata path, which no query reads.
    let unwrapped = "content.deployments_scene_logs_permissions_decoded_idx";
    sqlx::query(
        "CREATE INDEX deployments_scene_logs_permissions_decoded_idx ON content.deployments
             USING gin (worlds.logs_permissions_decoded((entity_metadata -> 'logsPermissions')::text))
             WHERE entity_type = 'scene' AND deleter_deployment IS NULL",
    )
    .execute(pool)
    .await
    .unwrap();
    // An invalid decoded index, as a failed concurrent build leaves, is refused.
    let set_valid = |valid: bool| async move {
        sqlx::query(
            "UPDATE pg_index SET indisvalid = $1
             WHERE indexrelid = 'content.deployments_scene_v_logs_permissions_decoded_idx'::regclass",
        )
        .bind(valid)
        .execute(pool)
        .await
        .unwrap();
    };
    set_valid(false).await;
    assert!(release_statements(pool, &release).await.is_err());
    assert!(has_function("worlds.logs_permissions(text)").await);
    set_valid(true).await;
    release_statements(pool, &release).await.unwrap();
    assert!(!has_function("worlds.logs_permissions(text)").await);
    for index in old_objects.into_iter().chain([unwrapped]) {
        assert!(!has_relation(pool, index).await, "{index} is dropped");
    }
    assert!(has_function("worlds.logs_permissions_decoded(text)").await);
    assert!(has_relation(pool, "worlds.world_scenes_logs_permissions_decoded_idx").await);
    assert!(
        has_relation(
            pool,
            "content.deployments_scene_v_logs_permissions_decoded_idx"
        )
        .await
    );
    release_statements(pool, &release)
        .await
        .expect("a second run notes the function is gone");
    old.drop().await;
}

const BUILDER_SCENES_RETIRED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/builder-scenes-retired.sql"
));

const BUILDER_SCENE_TABLES: [&str; 7] = [
    "builder.projects",
    "builder.project_manifests",
    "builder.project_files",
    "builder.asset_packs",
    "builder.assets",
    "builder.asset_contents",
    "builder.asset_catalog",
];

#[tokio::test]
async fn a_fresh_database_has_no_builder_scene_tables() {
    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    for table in BUILDER_SCENE_TABLES {
        assert!(!has_relation(&fresh.pool, table).await, "{table}");
    }
    assert!(has_relation(&fresh.pool, "builder.uploaded_contents").await);
    fresh.drop().await;
}

async fn uploads(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT hash FROM builder.uploaded_contents ORDER BY hash")
        .fetch_all(pool)
        .await
        .unwrap()
}

const BUILDER_SCENES_STEP: &str = "0080_builder_scenes_retired";

async fn assert_release_refused(pool: &PgPool, release: &str, why: &str) {
    assert!(release_result(pool, release).await.is_err(), "{why}");
    for table in BUILDER_SCENE_TABLES {
        assert!(has_relation(pool, table).await, "{why}: {table} is kept");
    }
    assert_eq!(
        uploads(pool).await.len(),
        12,
        "{why}: no upload is forgotten"
    );
}

async fn age_scene_writes(pool: &PgPool) {
    sqlx::raw_sql(
        "UPDATE builder.projects SET updated_at = timezone('UTC', now()) - interval '1 hour'; \
         UPDATE builder.asset_packs SET updated_at = timezone('UTC', now()) - interval '1 hour';",
    )
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn the_builder_scenes_release_waits_for_the_new_binary_and_a_quiet_editor_then_drops_the_scene_tables_and_their_uploads()
 {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    catalyst::db::bootstrap(pool)
        .await
        .expect("the binary without scenes serves beside the old tables");
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(BUILDER_SCENES_RETIRED.matches(stop_on_error).count(), 1);
    let release = BUILDER_SCENES_RETIRED.replace(stop_on_error, "");
    sqlx::raw_sql(
        "INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) \
           SELECT h, 1, '0x' || repeat('a', 40) FROM unnest(ARRAY['bafkreiitemfile', 'bafkreiitemthumbnail', \
             'bafkreiitemvideo', 'bafkreiitemlocal', 'bafkreiitemcontent', 'bafkreiitemcatalyst', \
             'bafkreiunnamed', 'bafkreiprojectfile', 'bafkreiprojectthumbnail', 'bafkreipackthumbnail', \
             'bafkreiassetthumbnail', 'bafkreiassetfile']) h; \
         INSERT INTO builder.items (id, eth_address, name, type, thumbnail, video, local_content_hash, \
                                    content_hash, catalyst_content_hash) \
           VALUES ('22222222-2222-4222-8222-222222222222', '0x' || repeat('a', 40), 'Hat', 'wearable', \
                   'bafkreiitemthumbnail', 'bafkreiitemvideo', 'bafkreiitemlocal', 'bafkreiitemcontent', \
                   'bafkreiitemcatalyst'); \
         INSERT INTO builder.item_contents (item_id, file, hash, named_by) \
           VALUES ('22222222-2222-4222-8222-222222222222', 'model.glb', 'bafkreiitemfile', '0x' || repeat('a', 40)); \
         INSERT INTO builder.projects (id, eth_address, title, scene_id, cols, rows, thumbnail) \
           VALUES ('33333333-3333-4333-8333-333333333333', '0x' || repeat('a', 40), 'Scene', \
                   '44444444-4444-4444-8444-444444444444', 1, 1, 'bafkreiprojectthumbnail'); \
         INSERT INTO builder.project_manifests (project_id, manifest) \
           VALUES ('33333333-3333-4333-8333-333333333333', '{}'); \
         INSERT INTO builder.project_files (project_id, path, hash, size) \
           SELECT '33333333-3333-4333-8333-333333333333', 'files/' || h, h, 1 \
           FROM unnest(ARRAY['bafkreiprojectfile', 'bafkreiitemfile', 'bafkreiitemthumbnail', \
             'bafkreiitemvideo', 'bafkreiitemlocal', 'bafkreiitemcontent', 'bafkreiitemcatalyst']) h; \
         INSERT INTO builder.asset_packs (id, project_id, title, thumbnail) \
           VALUES ('55555555-5555-4555-8555-555555555555', '33333333-3333-4333-8333-333333333333', 'Pack', \
                   'bafkreipackthumbnail'); \
         INSERT INTO builder.assets (id, asset_pack_id, ordinal, name, model, category, thumbnail) \
           VALUES ('66666666-6666-4666-8666-666666666666', '55555555-5555-4555-8555-555555555555', 0, 'Asset', \
                   'a.glb', 'decorations', 'bafkreiassetthumbnail'); \
         INSERT INTO builder.asset_contents (asset_id, file, hash) \
           VALUES ('66666666-6666-4666-8666-666666666666', 'a.glb', 'bafkreiassetfile'); \
         INSERT INTO builder.asset_catalog (id, packs, source, built_at) \
           VALUES (1, '[]', 'test', timezone('UTC', now()));",
    )
    .execute(pool)
    .await
    .unwrap();
    age_scene_writes(pool).await;
    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(BUILDER_SCENES_STEP)
        .execute(pool)
        .await
        .unwrap();
    assert_release_refused(
        pool,
        &release,
        "the new binary's schema migrate has not recorded its step",
    )
    .await;
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    sqlx::query("UPDATE builder.projects SET updated_at = timezone('UTC', now())")
        .execute(pool)
        .await
        .unwrap();
    assert_release_refused(
        pool,
        &release,
        "a project written minutes ago means an old serve still edits scenes",
    )
    .await;
    age_scene_writes(pool).await;
    sqlx::query("UPDATE builder.asset_packs SET updated_at = timezone('UTC', now())")
        .execute(pool)
        .await
        .unwrap();
    assert_release_refused(
        pool,
        &release,
        "an asset pack written minutes ago means an old serve still edits scenes",
    )
    .await;
    age_scene_writes(pool).await;
    release_result(pool, &release).await.unwrap();
    for table in BUILDER_SCENE_TABLES {
        assert!(!has_relation(pool, table).await, "{table} is dropped");
    }
    assert_eq!(
        uploads(pool).await,
        [
            "bafkreiitemcatalyst",
            "bafkreiitemcontent",
            "bafkreiitemfile",
            "bafkreiitemlocal",
            "bafkreiitemthumbnail",
            "bafkreiitemvideo",
            "bafkreiunnamed",
        ],
        "an upload only a scene named is forgotten; one an item names or none names is kept"
    );
    let item_files: i64 = sqlx::query_scalar("SELECT count(*) FROM builder.item_contents")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(item_files, 1);
    catalyst::db::bootstrap(pool).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    for table in BUILDER_SCENE_TABLES {
        assert!(!has_relation(pool, table).await, "{table} stays dropped");
    }
    release_result(pool, &release)
        .await
        .expect("a second run notes the tables are gone");
    old.drop().await;
}

const BUILDER_COLLECTION_FLAGS_RETIRED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/builder-collection-flags-retired.sql"
));

const BUILDER_COLLECTION_FLAGS_STEP: &str = "0082_builder_collection_flags_retired";

fn linked_forum_release() -> String {
    include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/releases/builder-linked-forum-retired.sql"
    ))
    .replace("\\set ON_ERROR_STOP on\n", "")
}

fn linked_publications_release() -> String {
    include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/releases/builder-linked-publications-retired.sql"
    ))
    .replace("\\set ON_ERROR_STOP on\n", "")
}

/// Every relation's storage parameters (`reloptions`), by name.
async fn storage_parameters(pool: &PgPool) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT c.oid::regclass::text, c.reloptions::text FROM pg_class c \
         JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE c.reloptions IS NOT NULL AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' \
         ORDER BY 1",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The columns, constraints and indexes of `tables`, as the catalog shows
/// them, in column order.
async fn layout(pool: &PgPool, tables: &[&str]) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object( \
           'columns', (SELECT jsonb_agg(jsonb_build_array(a.attrelid::regclass::text, a.attname, \
                         format_type(a.atttypid, a.atttypmod), a.attnotnull, pg_get_expr(d.adbin, d.adrelid)) \
                         ORDER BY a.attrelid::regclass::text, a.attnum) \
                       FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                       WHERE a.attrelid = ANY($1::regclass[]) AND a.attnum > 0 AND NOT a.attisdropped), \
           'constraints', (SELECT jsonb_agg(jsonb_build_array(conrelid::regclass::text, conname, pg_get_constraintdef(oid)) \
                             ORDER BY conrelid::regclass::text, conname) \
                           FROM pg_constraint WHERE conrelid = ANY($1::regclass[])), \
           'indexes', (SELECT jsonb_agg(indexdef ORDER BY indexdef) FROM pg_indexes \
                       WHERE (schemaname || '.' || tablename) = ANY($2)))",
    )
    .bind(tables)
    .bind(tables)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn collection_rows(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object( \
           'collections', (SELECT jsonb_agg(to_jsonb(c) - 'is_published' - 'is_approved' ORDER BY id) FROM builder.collections c), \
           'items', (SELECT jsonb_agg(to_jsonb(i) ORDER BY id) FROM builder.items i))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_builder_collection_flags_release_waits_for_its_step_then_drops_the_flags_and_keeps_every_other_value()
 {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    catalyst::db::bootstrap(pool)
        .await
        .expect("the binary that derives collection state serves beside the old flags");
    sqlx::raw_sql(
        "INSERT INTO builder.collections (id, name, eth_address, salt, contract_address, urn_suffix, is_published, is_approved, created_at, updated_at) VALUES \
           ('11111111-1111-4111-8111-000000000001', 'Published', '0x' || repeat('a', 40), '0x01', '0x' || repeat('c', 40), \
            'urn:decentraland:matic:collections-v2:0x' || repeat('c', 40), true, true, '2025-01-01', '2025-01-02'), \
           ('11111111-1111-4111-8111-000000000002', 'Draft', '0x' || repeat('a', 40), '0x02', '0x' || repeat('d', 40), \
            NULL, false, false, '2025-02-01', '2025-02-02'); \
         INSERT INTO builder.collections (id, name, eth_address, urn_suffix, third_party_id, is_published, is_approved) VALUES \
           ('11111111-1111-4111-8111-000000000003', 'Linked', '0x' || repeat('a', 40), \
            'urn:decentraland:matic:collections-thirdparty:p:c', 'urn:decentraland:matic:collections-thirdparty:p', true, false); \
         INSERT INTO builder.items (id, collection_id, eth_address, name, type, urn_suffix, blockchain_item_id, is_published, curation_status, is_approved, local_content_hash) VALUES \
           ('22222222-2222-4222-8222-000000000001', '11111111-1111-4111-8111-000000000001', '0x' || repeat('a', 40), 'Hat', 'wearable', \
            'urn:decentraland:matic:collections-v2:0x' || repeat('c', 40) || ':0', '0', true, 'approved', true, NULL), \
           ('22222222-2222-4222-8222-000000000002', '11111111-1111-4111-8111-000000000003', '0x' || repeat('a', 40), 'Cap', 'wearable', \
            'urn:decentraland:matic:collections-thirdparty:p:c:cap', 'cap', true, 'pending', false, repeat('ab', 32));",
    )
    .execute(pool)
    .await
    .expect("a draft holds its computed contract once the step dropped the check");
    sqlx::raw_sql(
        "INSERT INTO builder.linked_collection_publications (collection_id, preparation, snapshot, salt, status, cheque) \
         VALUES ('11111111-1111-4111-8111-000000000003', '{\"revision\":\"r\"}', '{}', '0x' || repeat('01', 32), 'submitted', \
           jsonb_build_object('qty', 1, 'salt', '0x' || repeat('01', 32), 'signature', '0x' || repeat('ab', 64) || '1b'))",
    )
    .execute(pool)
    .await
    .unwrap();
    let before = collection_rows(pool).await;
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(
        BUILDER_COLLECTION_FLAGS_RETIRED
            .matches(stop_on_error)
            .count(),
        1
    );
    let release = BUILDER_COLLECTION_FLAGS_RETIRED.replace(stop_on_error, "");
    let flags = async || -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM information_schema.columns WHERE table_schema = 'builder' \
             AND table_name = 'collections' AND column_name IN ('is_published', 'is_approved')",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };

    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(BUILDER_COLLECTION_FLAGS_STEP)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "the new binary's schema migrate has not recorded its step"
    );
    assert_eq!(flags().await, 2);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();

    release_result(pool, &linked_forum_release()).await.unwrap();
    let linked = async || -> (bool, i64) {
        sqlx::query_as(
            "SELECT to_regclass('builder.linked_collection_publications') IS NOT NULL, \
                    (SELECT count(*) FROM builder.slot_usage_cheques)",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let refused = release_result(pool, &linked_publications_release())
        .await
        .unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("run builder-collection-flags-retired.sql first"),
        "{refused}"
    );
    assert_eq!(
        (linked().await, flags().await),
        ((true, 0), 2),
        "the publications release waits for the flags release, which reads its table"
    );

    sqlx::query(
        "INSERT INTO builder.collections (id, name, eth_address, is_published) \
         VALUES ('11111111-1111-4111-8111-000000000004', 'Unbacked', '0x' || repeat('a', 40), true)",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "a collection flagged published with nothing the node derives publication from"
    );
    assert_eq!(flags().await, 2);
    sqlx::query(
        "DELETE FROM builder.collections WHERE id = '11111111-1111-4111-8111-000000000004'",
    )
    .execute(pool)
    .await
    .unwrap();

    release_result(pool, &release).await.unwrap();
    assert_eq!(flags().await, 0);
    assert_eq!(
        collection_rows(pool).await,
        before,
        "every other column of every row is kept"
    );
    catalyst::db::bootstrap(pool).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(flags().await, 0, "a later migrate does not bring them back");
    release_result(pool, &release)
        .await
        .expect("a second run notes the flags are gone");
    release_result(pool, &scenes_release()).await.unwrap();
    release_result(pool, &item_documents_release())
        .await
        .unwrap();
    release_result(pool, &item_curation_release())
        .await
        .unwrap();
    release_result(pool, &linked_publications_release())
        .await
        .unwrap();
    assert_eq!(linked().await, (false, 1), "its submitted cheque is kept");

    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    let tables = ["builder.collections", "builder.items", "shop.items"];
    assert_eq!(
        layout(pool, &tables).await,
        layout(&fresh.pool, &tables).await,
        "an upgraded database matches a fresh one"
    );
    fresh.drop().await;
    old.drop().await;
}

const BUILDER_ITEM_DOCUMENTS_AND_UPLOADERS: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/builder-item-documents-and-uploaders.sql"
));

const BUILDER_ITEM_CONTENTS_STEP: &str = "0084_builder_item_contents_order";

fn scenes_release() -> String {
    BUILDER_SCENES_RETIRED.replace("\\set ON_ERROR_STOP on\n", "")
}

fn item_documents_release() -> String {
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(
        BUILDER_ITEM_DOCUMENTS_AND_UPLOADERS
            .matches(stop_on_error)
            .count(),
        1
    );
    BUILDER_ITEM_DOCUMENTS_AND_UPLOADERS.replace(stop_on_error, "")
}

async fn document_types(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns WHERE table_schema = 'builder' \
         AND table_name = 'items' AND column_name IN ('data', 'metrics') ORDER BY column_name",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn item_documents(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT jsonb_agg(jsonb_build_array(id, data::jsonb, metrics::jsonb, name, contents) ORDER BY id) \
         FROM (SELECT i.*, (SELECT jsonb_agg(jsonb_build_array(file, hash, position) ORDER BY file) \
               FROM builder.item_contents f WHERE f.item_id = i.id) AS contents FROM builder.items i) i",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_builder_item_documents_release_waits_for_its_step_then_retypes_them_keeping_every_value()
 {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    catalyst::db::bootstrap(pool)
        .await
        .expect("the binary that keeps documents in order serves before the release");
    assert_eq!(document_types(pool).await, ["jsonb", "jsonb"]);
    sqlx::raw_sql(
        "INSERT INTO builder.collections (id, name, eth_address) VALUES \
           ('11111111-1111-4111-8111-000000000001', 'Kept', '0x' || repeat('a', 40)); \
         INSERT INTO builder.items (id, collection_id, eth_address, name, type, data, metrics) VALUES \
           ('22222222-2222-4222-8222-000000000001', '11111111-1111-4111-8111-000000000001', '0x' || repeat('a', 40), \
            'Hat', 'wearable', '{\"tags\": [\"a\"], \"category\": \"hat\"}', '{\"triangles\": 1}'), \
           ('22222222-2222-4222-8222-000000000002', NULL, '0x' || repeat('a', 40), 'Cap', 'wearable', '{}', NULL); \
         INSERT INTO builder.item_contents (item_id, file, hash, position, named_by) VALUES \
           ('22222222-2222-4222-8222-000000000001', 'b.png', 'bafkb', 0, '0x' || repeat('a', 40)), \
           ('22222222-2222-4222-8222-000000000001', 'a.glb', 'bafka', 1, '0x' || repeat('a', 40)); \
         INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES \
           ('bafka', 1, '0x' || repeat('a', 40));",
    )
    .execute(pool)
    .await
    .expect("an item names a hash no upload records once the step ran");
    let before = item_documents(pool).await;
    let release = item_documents_release();

    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(BUILDER_ITEM_CONTENTS_STEP)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "the new binary's schema migrate has not recorded its step"
    );
    assert_eq!(document_types(pool).await, ["jsonb", "jsonb"]);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();

    sqlx::raw_sql(
        "ALTER TABLE builder.items DROP CONSTRAINT items_metrics_object_check; \
         ALTER TABLE builder.items ALTER COLUMN metrics TYPE json USING metrics::json;",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "one document retyped by hand"
    );
    sqlx::raw_sql(
        "ALTER TABLE builder.items ALTER COLUMN metrics TYPE jsonb USING metrics::jsonb; \
         ALTER TABLE builder.items ADD CONSTRAINT items_metrics_object_check \
           CHECK (metrics IS NULL OR jsonb_typeof(metrics) = 'object');",
    )
    .execute(pool)
    .await
    .unwrap();

    assert!(
        release_result(pool, &release).await.is_err(),
        "the scene tables still name an upload by key"
    );
    assert_eq!(document_types(pool).await, ["jsonb", "jsonb"]);
    release_result(pool, &scenes_release()).await.unwrap();

    release_result(pool, &release).await.unwrap();
    assert_eq!(document_types(pool).await, ["json", "json"]);
    assert_eq!(item_documents(pool).await, before, "every value is kept");
    sqlx::query("INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES ('bafka', 1, '0x' || repeat('b', 40))")
        .execute(pool)
        .await
        .expect("a second wallet's upload of the same bytes is recorded");
    assert!(
        sqlx::query("UPDATE builder.items SET data = '[]' WHERE name = 'Cap'")
            .execute(pool)
            .await
            .is_err(),
        "a document is still an object"
    );
    catalyst::db::bootstrap(pool).await.unwrap();
    release_result(pool, &release)
        .await
        .expect("a second run notes the documents are json");
    release_result(pool, &item_curation_release())
        .await
        .unwrap();

    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    let tables = [
        "builder.items",
        "builder.item_contents",
        "builder.uploaded_contents",
    ];
    assert_eq!(
        layout(pool, &tables).await,
        layout(&fresh.pool, &tables).await,
        "an upgraded database matches a fresh one"
    );
    fresh.drop().await;
    old.drop().await;
}

const BUILDER_NAMED_BY_STEP: &str = "0085_builder_item_contents_named_by";

#[tokio::test]
async fn the_builder_named_by_step_attributes_each_name_to_the_writer_the_file_routes_counted() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    release_result(pool, &scenes_release()).await.unwrap();
    release_result(pool, &item_documents_release())
        .await
        .unwrap();
    sqlx::raw_sql(
        "ALTER TABLE builder.item_contents DROP CONSTRAINT item_contents_named_by_check; \
         ALTER TABLE builder.item_contents DROP COLUMN named_by; \
         DELETE FROM meta.schema_steps WHERE step = '0085_builder_item_contents_named_by'; \
         INSERT INTO builder.collections (id, name, eth_address, contract_address) VALUES \
           ('11111111-1111-4111-8111-000000000101', 'On chain', '0x' || repeat('0', 39) || '1', '0x' || repeat('c', 40)); \
         INSERT INTO builder.collections (id, name, eth_address, third_party_id, urn_suffix) VALUES \
           ('11111111-1111-4111-8111-000000000102', 'Linked', '0x' || repeat('0', 39) || '5', \
            'urn:decentraland:matic:collections-thirdparty:tp', 'urn:decentraland:matic:collections-thirdparty:tp:hats'); \
         INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
           is_approved, is_editable, managers, minters, created_at, updated_at, reviewed_at, mirrored_at) VALUES \
           ('matic', '0x' || repeat('c', 40), 137, 'On chain', '0x' || repeat('0', 39) || '3', '0x' || repeat('0', 39) || '3', \
            'urn:c', true, false, true, ARRAY['0x' || repeat('0', 39) || '4'], '{}', 1, 1, 1, timezone('UTC', now())); \
         INSERT INTO builder.items (id, collection_id, eth_address, name, type) VALUES \
           ('22222222-2222-4222-8222-000000000101', '11111111-1111-4111-8111-000000000101', '0x' || repeat('0', 39) || '2', 'Hat', 'wearable'), \
           ('22222222-2222-4222-8222-000000000102', '11111111-1111-4111-8111-000000000102', '0x' || repeat('0', 39) || '6', 'Cap', 'wearable'); \
         INSERT INTO builder.item_contents (item_id, file, hash) VALUES \
           ('22222222-2222-4222-8222-000000000101', 'owner.glb', 'bafkowner'), \
           ('22222222-2222-4222-8222-000000000101', 'creator.glb', 'bafkcreator'), \
           ('22222222-2222-4222-8222-000000000101', 'manager.glb', 'bafkmanager'), \
           ('22222222-2222-4222-8222-000000000101', 'nobody.glb', 'bafknobody'), \
           ('22222222-2222-4222-8222-000000000102', 'provider.glb', 'bafkprovider'); \
         INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES \
           ('bafkowner', 1, '0x' || repeat('0', 39) || '2'), ('bafkowner', 1, '0x' || repeat('0', 39) || '4'), \
           ('bafkcreator', 1, '0x' || repeat('0', 39) || '3'), ('bafkmanager', 1, '0x' || repeat('0', 39) || '4'), \
           ('bafkprovider', 1, '0x' || repeat('0', 39) || '5');",
    )
    .execute(pool)
    .await
    .expect("item contents without a writer, as the earlier steps left them");
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let writers: Vec<(String, String)> = sqlx::query_as(
        "SELECT file, right(named_by, 1) FROM builder.item_contents \
         WHERE item_id::text LIKE '22222222-2222-4222-8222-0000000001%' ORDER BY file",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        writers,
        [
            ("creator.glb", "3"),
            ("manager.glb", "4"),
            ("nobody.glb", "2"),
            ("owner.glb", "2"),
            ("provider.glb", "5")
        ]
        .map(|(f, w)| (f.to_string(), w.to_string())),
        "the item's owner when it holds the bytes, else the first writer the file routes counted that does, else the owner"
    );
    let steps: Vec<String> =
        sqlx::query_scalar("SELECT step FROM meta.schema_steps WHERE step = $1")
            .bind(BUILDER_NAMED_BY_STEP)
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(steps, [BUILDER_NAMED_BY_STEP]);
}

/// The rollout order: `schema migrate` records step 0085 while
/// `builder.uploaded_contents` still keeps one uploader per hash, and the
/// uploaders release runs after it. A name whose bytes only a wallet outside
/// the item's roles uploaded, which the earlier node published from that
/// record, keeps a writer that holds one.
#[tokio::test]
async fn the_builder_named_by_step_before_the_uploaders_release_leaves_no_name_without_its_upload()
{
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    release_result(pool, &scenes_release()).await.unwrap();
    sqlx::raw_sql(
        "ALTER TABLE builder.item_contents DROP CONSTRAINT item_contents_named_by_check; \
         ALTER TABLE builder.item_contents DROP COLUMN named_by; \
         DELETE FROM meta.schema_steps WHERE step = '0085_builder_item_contents_named_by'; \
         INSERT INTO builder.items (id, eth_address, name, type) VALUES \
           ('22222222-2222-4222-8222-000000000201', '0x' || repeat('0', 39) || '2', 'Hat', 'wearable'); \
         INSERT INTO builder.item_contents (item_id, file, hash) VALUES \
           ('22222222-2222-4222-8222-000000000201', 'own.glb', 'bafkown'), \
           ('22222222-2222-4222-8222-000000000201', 'shared.glb', 'bafkshared'); \
         INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES \
           ('bafkown', 1, '0x' || repeat('0', 39) || '2'), ('bafkshared', 1, '0x' || repeat('0', 39) || '9');",
    )
    .execute(pool)
    .await
    .expect("item contents without a writer, uploads kept one per hash");
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    release_result(pool, &item_documents_release())
        .await
        .unwrap();
    let writers: Vec<(String, String)> = sqlx::query_as(
        "SELECT file, right(named_by, 1) FROM builder.item_contents \
         WHERE item_id = '22222222-2222-4222-8222-000000000201' ORDER BY file",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        writers,
        [("own.glb", "2"), ("shared.glb", "9")].map(|(f, w)| (f.to_string(), w.to_string())),
        "the owner when it uploaded the bytes, else the wallet whose upload the earlier node published from"
    );
    let unbacked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM builder.item_contents f WHERE NOT EXISTS \
           (SELECT 1 FROM builder.uploaded_contents u WHERE u.hash = f.hash AND u.uploaded_by = f.named_by)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(unbacked, 0);
}

const BUILDER_VIDEO_NAMED_BY_STEP: &str = "0086_builder_item_video_named_by";

#[tokio::test]
async fn the_builder_video_named_by_step_attributes_each_kept_video_to_its_entrys_writer() {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    release_result(pool, &scenes_release()).await.unwrap();
    release_result(pool, &item_documents_release())
        .await
        .unwrap();
    sqlx::raw_sql(
        "ALTER TABLE builder.items DROP CONSTRAINT items_video_named_by_check; \
         DROP INDEX builder.items_video_idx; \
         ALTER TABLE builder.items DROP COLUMN video_named_by; \
         DELETE FROM meta.schema_steps WHERE step = '0086_builder_item_video_named_by'; \
         INSERT INTO builder.items (id, eth_address, name, type, video) VALUES \
           ('33333333-3333-4333-8333-000000000101', '0x' || repeat('0', 39) || '1', 'Named', 'wearable', 'bafkvideo'), \
           ('33333333-3333-4333-8333-000000000102', '0x' || repeat('0', 39) || '1', 'Unnamed', 'wearable', 'bafkkept'), \
           ('33333333-3333-4333-8333-000000000103', '0x' || repeat('0', 39) || '1', 'None', 'wearable', NULL); \
         INSERT INTO builder.item_contents (item_id, file, hash, position, named_by) VALUES \
           ('33333333-3333-4333-8333-000000000101', 'a.mp4', 'bafkvideo', 0, '0x' || repeat('0', 39) || '2'), \
           ('33333333-3333-4333-8333-000000000101', 'video.mp4', 'bafkvideo', 1, '0x' || repeat('0', 39) || '3'); \
         INSERT INTO builder.uploaded_contents (hash, size, uploaded_by) VALUES \
           ('bafkvideo', 1, '0x' || repeat('0', 39) || '3'), ('bafkkept', 1, '0x' || repeat('0', 39) || '1');",
    )
    .execute(pool)
    .await
    .expect("items whose video has no writer, as the earlier steps left them");
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    let writers: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, right(video_named_by, 1) FROM builder.items \
         WHERE id::text LIKE '33333333-3333-4333-8333-0000000001%' ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        writers,
        [("Named", Some("3")), ("None", None), ("Unnamed", None)]
            .map(|(n, w)| (n.to_string(), w.map(str::to_string))),
        "the writer of the item's own entry for the video, one holding the bytes first; no writer otherwise"
    );
    let index: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE schemaname = 'builder' AND indexname = 'items_video_idx')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(index, "the object pass builds the video index");
    let steps: Vec<String> =
        sqlx::query_scalar("SELECT step FROM meta.schema_steps WHERE step = $1")
            .bind(BUILDER_VIDEO_NAMED_BY_STEP)
            .fetch_all(pool)
            .await
            .unwrap();
    assert_eq!(steps, [BUILDER_VIDEO_NAMED_BY_STEP]);
}

const BUILDER_ITEM_CURATION_RETIRED: &str = include_str!(concat!(
    env!("DCL_ONE_ROOT"),
    "/schemas/releases/builder-item-curation-retired.sql"
));

const BUILDER_COLLECTION_FORUM_STEP: &str = "0088_builder_collection_forum";

fn item_curation_release() -> String {
    let stop_on_error = "\\set ON_ERROR_STOP on\n";
    assert_eq!(
        BUILDER_ITEM_CURATION_RETIRED.matches(stop_on_error).count(),
        1
    );
    BUILDER_ITEM_CURATION_RETIRED.replace(stop_on_error, "")
}

async fn item_curation_columns(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM information_schema.columns WHERE table_schema = 'builder' \
         AND table_name = 'items' AND column_name IN ('curation_status', 'is_approved')",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn item_curation_rows(pool: &PgPool) -> serde_json::Value {
    sqlx::query_scalar(
        "SELECT jsonb_build_object( \
           'items', (SELECT jsonb_agg(to_jsonb(i) - 'curation_status' - 'is_approved' ORDER BY id) FROM builder.items i), \
           'curations', (SELECT COALESCE(jsonb_agg(jsonb_build_array(item_id, status, content_hash, created_at) \
                          ORDER BY item_id, created_at), '[]') FROM builder.item_curations))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_builder_item_curation_release_records_the_items_submitted_here_then_drops_the_stored_status()
 {
    let Some(old) = prepared_v2(None).await else {
        return;
    };
    let pool = &old.pool;
    release_result(pool, &release_v3()).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    catalyst::db::bootstrap(pool)
        .await
        .expect("the binary that keeps item curations serves beside the stored status");
    let hash = "ab".repeat(32);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO builder.collections (id, name, eth_address, urn_suffix, third_party_id) VALUES \
           ('11111111-1111-4111-8111-000000000011', 'Linked', '0x' || repeat('a', 40), \
            'urn:decentraland:matic:collections-thirdparty:p:c', 'urn:decentraland:matic:collections-thirdparty:p'); \
         INSERT INTO builder.collections (id, name, eth_address) VALUES \
           ('11111111-1111-4111-8111-000000000012', 'Standard', '0x' || repeat('a', 40)); \
         INSERT INTO builder.items (id, collection_id, eth_address, name, type, urn_suffix, blockchain_item_id, \
             is_published, curation_status, is_approved, local_content_hash, updated_at) VALUES \
           ('22222222-2222-4222-8222-000000000011', '11111111-1111-4111-8111-000000000011', '0x' || repeat('a', 40), \
            'Submitted here', 'wearable', 'urn:decentraland:matic:collections-thirdparty:p:c:one', 'one', true, 'approved', true, \
            '{hash}', '2025-03-01 10:00:00'), \
           ('22222222-2222-4222-8222-000000000012', '11111111-1111-4111-8111-000000000011', '0x' || repeat('a', 40), \
            'Imported', 'wearable', 'urn:decentraland:matic:collections-thirdparty:p:c:two', NULL, false, 'approved', true, \
            '{hash}', '2025-03-02 10:00:00'), \
           ('22222222-2222-4222-8222-000000000013', '11111111-1111-4111-8111-000000000012', '0x' || repeat('a', 40), \
            'Standard draft', 'wearable', NULL, NULL, false, 'rejected', false, NULL, '2025-03-03 10:00:00'); \
         INSERT INTO builder.item_curations (id, item_id, status, content_hash, created_at, updated_at) VALUES \
           (gen_random_uuid(), '22222222-2222-4222-8222-000000000012', 'approved', '{hash}', '2025-01-01', '2025-01-01');"
    )))
    .execute(pool)
    .await
    .unwrap();
    let release = item_curation_release();

    sqlx::query("DELETE FROM meta.schema_steps WHERE step = $1")
        .bind(BUILDER_COLLECTION_FORUM_STEP)
        .execute(pool)
        .await
        .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "the new binary's schema migrate has not recorded its step"
    );
    assert_eq!(item_curation_columns(pool).await, 2);
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE builder.items SET local_content_hash = 'bafkreinotakeccakdigest' \
         WHERE id = '22222222-2222-4222-8222-000000000011'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert!(
        release_result(pool, &release).await.is_err(),
        "an item submitted here whose hash is no curation content hash"
    );
    assert_eq!(item_curation_columns(pool).await, 2);
    sqlx::query("UPDATE builder.items SET local_content_hash = $1 WHERE id = '22222222-2222-4222-8222-000000000011'")
        .bind(&hash)
        .execute(pool)
        .await
        .unwrap();

    let before = item_curation_rows(pool).await;
    release_result(pool, &release).await.unwrap();
    assert_eq!(item_curation_columns(pool).await, 0);
    let after = item_curation_rows(pool).await;
    assert_eq!(
        after["items"], before["items"],
        "every other column of every item is kept"
    );
    assert_eq!(
        after["curations"],
        serde_json::json!([
            [
                "22222222-2222-4222-8222-000000000011",
                "approved",
                hash,
                "2025-03-01T10:00:00"
            ],
            [
                "22222222-2222-4222-8222-000000000012",
                "approved",
                hash,
                "2025-01-01T00:00:00"
            ]
        ]),
        "an item submitted here gets the curation it recorded; an item with a curation and a draft keep what they have"
    );
    catalyst::db::bootstrap(pool).await.unwrap();
    schema_migrate::migrate(pool, catalyst::db::SCHEMA_SQL, catalyst::db::MIGRATIONS_SQL)
        .await
        .unwrap();
    assert_eq!(
        item_curation_columns(pool).await,
        0,
        "a later migrate does not bring them back"
    );
    release_result(pool, &release)
        .await
        .expect("a second run notes the columns are gone");
    release_result(
        pool,
        &BUILDER_COLLECTION_FLAGS_RETIRED.replace("\\set ON_ERROR_STOP on\n", ""),
    )
    .await
    .unwrap();
    release_result(pool, &scenes_release()).await.unwrap();
    release_result(pool, &item_documents_release())
        .await
        .unwrap();

    let Some(fresh) = with_schema(catalyst::db::SCHEMA_SQL).await else {
        return;
    };
    let tables = [
        "builder.collections",
        "builder.items",
        "builder.collection_curations",
        "builder.item_curations",
        "builder.collection_events",
        "builder.slot_usage_cheques",
    ];
    assert_eq!(
        layout(pool, &tables).await,
        layout(&fresh.pool, &tables).await,
        "an upgraded database matches a fresh one"
    );
    fresh.drop().await;
    old.drop().await;
}
