//! Each source end to end on a database of its own (the cursors are one row
//! per source and a pass reads the whole table past it): source rows in,
//! a batch, then the progress document, tiers, notifications and cursor.
//! Skipped without `CATALYST_TEST_DATABASE_URL`.

use chrono::{Duration as ChronoDuration, NaiveDateTime};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::recount::{self, Recount};
use super::sales::{self, Log};
use super::{Gap, Pass, ProcessorSettings, client_events, deployments, missing, subtract};
use crate::notifications::store::test_support::{fresh_address, private_pool};

const BASE: &str = "https://cdn.example";

fn pass(pool: &PgPool) -> Pass {
    Pass {
        pool: pool.clone(),
        asset_base: BASE.into(),
        settings: ProcessorSettings {
            enabled: true,
            ..ProcessorSettings::default()
        },
        pinned_xmin: None,
    }
}

fn now() -> NaiveDateTime {
    crate::shared::now_utc()
}

async fn cursor(pool: &PgPool, source: &str) -> Option<(i64, i32)> {
    sqlx::query_as("SELECT position, log_index FROM social.badge_cursors WHERE source = $1")
        .bind(source)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn progress(pool: &PgPool, address: &str, badge: &str) -> Option<(i32, Value, bool)> {
    sqlx::query_as(
        "SELECT steps_done, progress, completed_at IS NOT NULL FROM social.user_badge_progress \
         WHERE address = $1 AND badge_id = $2",
    )
    .bind(address)
    .bind(badge)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn tiers(pool: &PgPool, address: &str, badge: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT t.tier_id FROM social.user_achieved_tiers a \
         JOIN social.badge_tiers t USING (badge_id, tier_id) \
         WHERE a.address = $1 AND a.badge_id = $2 ORDER BY t.ordinal",
    )
    .bind(address)
    .bind(badge)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn granted(pool: &PgPool, address: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT metadata->>'description' FROM social.notifications \
         WHERE address = $1 AND type = 'badge_granted' ORDER BY metadata->>'description'",
    )
    .bind(address)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Batches until one reports nothing more: every committed row is visible to
/// the next batch, whatever else runs on the cluster.
async fn drain_client_events(p: &Pass) -> u64 {
    let mut passed = 0;
    for _ in 0..100 {
        let (n, more) = client_events::batch(p).await.unwrap();
        passed += n;
        if !more {
            return passed;
        }
    }
    panic!("client events never drained");
}

async fn drain_deployments(p: &Pass) -> u64 {
    let mut passed = 0;
    for _ in 0..100 {
        let (n, more) = deployments::batch(p).await.unwrap();
        passed += n;
        if !more {
            return passed;
        }
    }
    panic!("deployments never drained");
}

async fn gaps(pool: &PgPool, source: &str) -> Vec<(i64, i64)> {
    sqlx::query_as("SELECT lo, hi FROM social.badge_cursor_gaps WHERE source = $1 ORDER BY lo")
        .bind(source)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn client_event(
    conn: impl sqlx::PgExecutor<'_>,
    address: &str,
    sub_type: &str,
    session: Option<&str>,
    at: NaiveDateTime,
    metadata: Value,
) {
    sqlx::query(
        "INSERT INTO social.client_events (key, source, sub_type, address, session_id, reported_at, received_at, metadata) \
         VALUES ($1, 'client', $2, $3, $4, $5, $5, $6)",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(sub_type)
    .bind(address)
    .bind(session)
    .bind(at)
    .bind(metadata)
    .execute(conn)
    .await
    .unwrap();
}

#[tokio::test]
async fn client_events_start_at_the_head_then_grant_with_notifications() {
    let Some(pool) = private_pool("badges_client").await else {
        return;
    };
    let p = pass(&pool);
    let a = fresh_address();
    let a = a.as_str();
    client_event(
        &pool,
        a,
        "vertical-height-reached",
        None,
        now(),
        json!({"height": 900}),
    )
    .await;
    assert_eq!(client_events::batch(&p).await.unwrap(), (0, false));
    let head: i64 = sqlx::query_scalar("SELECT max(seq) FROM social.client_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cursor(&pool, client_events::SOURCE).await, Some((head, 0)));
    assert_eq!(
        progress(&pool, a, "vertical_voyager").await,
        None,
        "no history replay"
    );

    let t = now();
    client_event(
        &pool,
        a,
        "move-to-parcel",
        Some("s"),
        t,
        json!({"parcel": {"newParcel": "5,5", "isEmptyParcel": true}}),
    )
    .await;
    client_event(
        &pool,
        a,
        "walked-distance",
        None,
        t,
        json!({"stepCount": 6000}),
    )
    .await;
    client_event(
        &pool,
        a,
        "walked-distance",
        None,
        t,
        json!({"stepCount": "4000"}),
    )
    .await;
    client_event(
        &pool,
        a,
        "walked-distance",
        None,
        t,
        json!({"stepCount": null}),
    )
    .await;
    client_event(
        &pool,
        a,
        "vertical-height-reached",
        None,
        t,
        json!({"height": 499}),
    )
    .await;
    client_event(
        &pool,
        a,
        "vertical-height-reached",
        None,
        t,
        json!({"height": 501}),
    )
    .await;
    client_event(&pool, a, "used-emote", None, t, json!({"emote": {}})).await;
    client_event(
        &pool,
        a,
        "passport-opened",
        None,
        t,
        json!({"passport": {"receiver": "0x00000000000000000000000000000000000000Bb"}}),
    )
    .await;
    client_event(
        &pool,
        a,
        "passport-opened",
        None,
        t,
        json!({"passport": {"receiver": a}}),
    )
    .await;
    assert_eq!(drain_client_events(&p).await, 9);
    let tail: i64 = sqlx::query_scalar("SELECT max(seq) FROM social.client_events")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cursor(&pool, client_events::SOURCE).await, Some((tail, 0)));

    assert_eq!(
        progress(&pool, a, "dclcitizen").await,
        Some((1, json!({"steps": 1, "visited": "5,5"}), true))
    );
    assert_eq!(
        progress(&pool, a, "walkabout_wanderer").await.unwrap().0,
        10_000
    );
    assert_eq!(
        tiers(&pool, a, "walkabout_wanderer").await,
        ["walkabout-wanderer-starter"]
    );
    assert_eq!(
        progress(&pool, a, "vertical_voyager").await,
        Some((1, json!({"steps": 1, "height_reached": 501.0}), true))
    );
    assert_eq!(progress(&pool, a, "moves_master").await.unwrap().0, 1);
    assert_eq!(
        progress(&pool, a, "social_butterfly").await.unwrap().1,
        json!({"steps": 1, "profiles_visited": ["0x00000000000000000000000000000000000000bb"]})
    );
    assert_eq!(
        granted(&pool, a).await,
        [
            "Decentraland Citizen",
            "Social Butterfly Starter",
            "Vertical Voyager",
            "Walkabout Wanderer Starter"
        ],
        "one notification per new tier or completed single badge"
    );
    assert_eq!(
        client_events::batch(&p).await.unwrap(),
        (0, false),
        "nothing past the cursor"
    );
}

async fn scene(pool: &PgPool, parcel: &str, title: &str) {
    let entity = format!("bafyscene{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ('0x0', 'v3', 'scene', $1, $2::json, timezone('UTC', now()), ARRAY[$3], timezone('UTC', now()), '[]'::json)",
    )
    .bind(&entity)
    .bind(json!({"v": {"display": {"title": title}}}))
    .bind(parcel)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'scene')")
        .bind(parcel)
        .bind(&entity)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn traveler_reads_the_session_back_and_resolves_titles_locally() {
    let Some(pool) = private_pool("badges_traveler").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    scene(&pool, "100,100", "Plaza").await;
    scene(&pool, "101,100", "Market").await;
    let a = fresh_address();
    let a = a.as_str();
    let t0 = now() - ChronoDuration::hours(5);
    let mv = |parcel: &str| json!({"parcel": {"newParcel": parcel, "isEmptyParcel": false}});
    // an earlier session, separated by more than two hours, does not count
    client_event(&pool, a, "move-to-parcel", Some("s1"), t0, mv("(100, 100)")).await;
    let t1 = t0 + ChronoDuration::hours(3);
    client_event(&pool, a, "move-to-parcel", Some("s1"), t1, mv("101,100")).await;
    // 90 s in the Market, then an untitled parcel and the Plaza
    client_event(
        &pool,
        a,
        "move-to-parcel",
        Some("s1"),
        t1 + ChronoDuration::seconds(90),
        mv("7,7"),
    )
    .await;
    client_event(
        &pool,
        a,
        "move-to-parcel",
        Some("s1"),
        t1 + ChronoDuration::seconds(91),
        mv("100,100"),
    )
    .await;
    drain_client_events(&p).await;
    assert_eq!(
        progress(&pool, a, "traveler").await,
        Some((
            1,
            json!({"steps": 1, "scenes_titles_visited": ["Market"]}),
            false
        ))
    );
    assert_eq!(tiers(&pool, a, "traveler").await, ["traveler-starter"]);
}

#[tokio::test]
async fn a_database_error_leaves_the_cursor_and_the_batch_retries() {
    let Some(pool) = private_pool("badges_retry").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let before = cursor(&pool, client_events::SOURCE).await;
    let a = fresh_address();
    client_event(
        &pool,
        a.as_str(),
        "vertical-height-reached",
        None,
        now(),
        json!({"height": 600}),
    )
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION social.test_refuse() RETURNS trigger AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER test_refuse BEFORE INSERT ON social.user_badge_progress FOR EACH ROW EXECUTE FUNCTION social.test_refuse();",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(client_events::batch(&p).await.is_err(), "the write fails");
    assert_eq!(
        cursor(&pool, client_events::SOURCE).await,
        before,
        "not advanced"
    );
    assert_eq!(progress(&pool, a.as_str(), "vertical_voyager").await, None);
    sqlx::raw_sql("DROP TRIGGER test_refuse ON social.user_badge_progress")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(drain_client_events(&p).await, 1);
    assert!(
        progress(&pool, a.as_str(), "vertical_voyager")
            .await
            .unwrap()
            .2
    );
}

#[tokio::test]
async fn an_imported_document_resumes() {
    let Some(pool) = private_pool("badges_resume").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let a = a.as_str();
    // what the TS import writes: the document verbatim, its steps, its tiers
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, progress, last_completed_tier_id) \
         VALUES ($1, 'social_butterfly', 1, $2, 'social-butterfly-starter'), \
                ($1, 'moves_master', 3, $3, NULL)",
    )
    .bind(a)
    .bind(json!({"steps": 1, "profiles_visited": ["0x00000000000000000000000000000000000000bb"]}))
    .bind(json!({"steps": 3, "last_used_emote_timestamp": 4_000_000_000_000_i64, "last_day_used_emotes_timestamps": [4_000_000_000_000_i64]}))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO social.user_achieved_tiers (address, badge_id, tier_id) VALUES ($1, 'social_butterfly', 'social-butterfly-starter')")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    let t = now();
    client_event(
        &pool,
        a,
        "passport-opened",
        None,
        t,
        json!({"passport": {"receiver": "0x00000000000000000000000000000000000000BB"}}),
    )
    .await;
    client_event(
        &pool,
        a,
        "passport-opened",
        None,
        t,
        json!({"passport": {"receiver": "0x00000000000000000000000000000000000000cc"}}),
    )
    .await;
    client_event(&pool, a, "used-emote", None, t, json!({})).await;
    drain_client_events(&p).await;
    assert_eq!(
        progress(&pool, a, "social_butterfly").await.unwrap().1,
        json!({"steps": 2, "profiles_visited": [
            "0x00000000000000000000000000000000000000bb",
            "0x00000000000000000000000000000000000000cc"
        ]})
    );
    assert_eq!(
        progress(&pool, a, "moves_master").await.unwrap().0,
        3,
        "an emote before the imported last minute is not counted"
    );
    assert!(granted(&pool, a).await.is_empty(), "no tier newly reached");
}

#[tokio::test]
async fn a_height_reached_without_a_height_completes_vertical_voyager() {
    let Some(pool) = private_pool("badges_client_height_unity").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let a = a.as_str();
    client_event(&pool, a, "vertical-height-reached", None, now(), json!({})).await;
    // an explicit null is not a missing height
    let b = fresh_address();
    client_event(
        &pool,
        b.as_str(),
        "vertical-height-reached",
        None,
        now(),
        json!({"height": null}),
    )
    .await;
    drain_client_events(&p).await;
    assert_eq!(
        progress(&pool, a, "vertical_voyager").await,
        Some((1, json!({"steps": 1}), true))
    );
    assert_eq!(progress(&pool, b.as_str(), "vertical_voyager").await, None);
}

#[tokio::test]
async fn emote_minutes_follow_the_receive_time_not_the_client_clock() {
    let Some(pool) = private_pool("badges_client_received_at").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let a = a.as_str();
    let received = now();
    // one burst a client stamped a minute apart each
    for back in [2, 1, 0] {
        sqlx::query(
            "INSERT INTO social.client_events (key, source, sub_type, address, session_id, reported_at, received_at, metadata) \
             VALUES ($1, 'client', 'used-emote', $2, NULL, $3, $4, '{}'::jsonb)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(a)
        .bind(received - ChronoDuration::minutes(back))
        .bind(received)
        .execute(&pool)
        .await
        .unwrap();
    }
    drain_client_events(&p).await;
    assert_eq!(progress(&pool, a, "moves_master").await.unwrap().0, 1);
}

async fn deploy(
    conn: impl sqlx::PgExecutor<'_>,
    entity_type: &str,
    deployer: &str,
    pointers: &[&str],
    metadata: Value,
) {
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ($1, 'v3', $2, $3, $4::json, timezone('UTC', now()), $5, timezone('UTC', now()), '[]'::json)",
    )
    .bind(deployer)
    .bind(entity_type)
    .bind(format!("bafy{}", Uuid::new_v4().simple()))
    .bind(metadata)
    .bind(pointers.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    .execute(conn)
    .await
    .unwrap();
}

async fn wearable(pool: &PgPool, urn: &str, rarity: &str) {
    let entity = format!("bafyw{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ('0x0', 'v3', 'wearable', $1, $2::json, timezone('UTC', now()), ARRAY[$3], timezone('UTC', now()), '[]'::json)",
    )
    .bind(&entity)
    .bind(json!({"v": {"id": urn, "rarity": rarity}}))
    .bind(urn)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'wearable')")
        .bind(urn)
        .bind(&entity)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn deployments_start_at_the_head_then_grant_by_entity_type() {
    let Some(pool) = private_pool("badges_deploy").await else {
        return;
    };
    assert_eq!(
        ProcessorSettings::default().deployment_max_lag,
        None,
        "upstream had no lag filter"
    );
    let mut p = pass(&pool);
    p.settings.deployment_max_lag = Some(std::time::Duration::from_secs(86_400));
    let a = fresh_address();
    let a = a.as_str();
    deploy(&pool, "scene", a, &["1,1"], json!({})).await;
    assert_eq!(deployments::batch(&p).await.unwrap(), (0, false));
    let head: i64 = sqlx::query_scalar("SELECT max(id)::bigint FROM content.deployments")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cursor(&pool, deployments::SOURCE).await, Some((head, 0)));
    assert_eq!(
        progress(&pool, a, "land_architect").await,
        None,
        "no history replay"
    );

    let urns: Vec<String> = (0..3)
        .map(|i| format!("urn:decentraland:matic:collections-v2:0x{:040x}:{i}", 0xabc))
        .collect();
    for urn in &urns {
        wearable(&pool, urn, "legendary").await;
    }
    let worn: Vec<String> = urns.iter().map(|u| format!("{u}:77")).collect();
    let upper = a.to_uppercase().replace("0X", "0x");
    deploy(
        &pool,
        "profile",
        &upper,
        &[&upper],
        json!({"v": {"avatars": [{"description": "builder", "avatar": {"wearables": worn}}]}}),
    )
    .await;
    deploy(
        &pool,
        "store",
        &upper,
        &[&format!(
            "urn:decentraland:off-chain:marketplace-stores:{a}"
        )],
        json!({}),
    )
    .await;
    deploy(&pool, "scene", a, &["2,2"], json!({})).await;
    // history a syncing node stores now: an old entity timestamp
    let b = fresh_address();
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ($1, 'v3', 'scene', $2, '{}'::json, timezone('UTC', now()) - interval '30 days', ARRAY['3,3'], timezone('UTC', now()), '[]'::json)",
    )
    .bind(b.as_str())
    .bind(format!("bafyold{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await
    .unwrap();
    drain_deployments(&p).await;

    assert!(progress(&pool, a, "land_architect").await.unwrap().2);
    assert_eq!(
        progress(&pool, a, "profile_pro").await,
        Some((1, json!({"steps": 1, "description_added": "builder"}), true))
    );
    let legendary = progress(&pool, a, "legendary_look").await.unwrap();
    assert!(legendary.2);
    assert_eq!(legendary.1["completed_with"], json!(urns));
    assert_eq!(progress(&pool, a, "epic_ensemble").await, None);
    assert_eq!(
        progress(&pool, a, "open_for_business").await,
        Some((1, json!({"steps": 1, "store_completed": true}), false))
    );
    assert_eq!(
        progress(&pool, b.as_str(), "land_architect").await,
        None,
        "history is passed"
    );
    assert_eq!(
        granted(&pool, a).await,
        ["LAND Architect", "Legendary Look", "Profile Pro"]
    );
}

#[tokio::test]
async fn an_archived_badge_is_not_awarded() {
    let Some(pool) = private_pool("badges_archived").await else {
        return;
    };
    let p = pass(&pool);
    deployments::batch(&p).await.unwrap();
    sqlx::query("UPDATE social.badge_definitions SET archived_at = timezone('UTC', now()) WHERE id = 'land_architect'")
        .execute(&pool)
        .await
        .unwrap();
    let a = fresh_address();
    deploy(&pool, "scene", a.as_str(), &["9,9"], json!({})).await;
    assert_eq!(drain_deployments(&p).await, 1, "the row is passed");
    assert_eq!(progress(&pool, a.as_str(), "land_architect").await, None);
    assert!(granted(&pool, a.as_str()).await.is_empty());
}

#[tokio::test]
async fn a_younger_transaction_holding_a_lower_id_is_read_when_it_commits() {
    let Some(pool) = private_pool("badges_gap_commit").await else {
        return;
    };
    let mut p = pass(&pool);
    // No grace: only the horizon keeps the gap while its writer is open.
    p.settings.gap_grace = std::time::Duration::ZERO;
    deployments::batch(&p).await.unwrap();
    let (a, b) = (fresh_address(), fresh_address());
    let mut older = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_current_xact_id()")
        .execute(&mut *older)
        .await
        .unwrap();
    // The younger transaction draws the lower id, the older one commits first.
    let mut younger = pool.begin().await.unwrap();
    deploy(&mut *younger, "scene", b.as_str(), &["4,4"], json!({})).await;
    deploy(&mut *older, "scene", a.as_str(), &["5,5"], json!({})).await;
    older.commit().await.unwrap();

    assert_eq!(deployments::batch(&p).await.unwrap(), (1, false));
    let (at, _) = cursor(&pool, deployments::SOURCE).await.unwrap();
    assert_eq!(gaps(&pool, deployments::SOURCE).await, [(at - 1, at - 1)]);
    let (lag, open, oldest) = super::id_lag(&pool, &deployments::READ)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((lag, open), (0, 1), "the lag metric counts the open gap");
    assert!(oldest.is_some());
    assert!(
        progress(&pool, a.as_str(), "land_architect")
            .await
            .unwrap()
            .2
    );
    assert_eq!(
        deployments::batch(&p).await.unwrap(),
        (0, false),
        "the writer is still open"
    );
    assert_eq!(gaps(&pool, deployments::SOURCE).await, [(at - 1, at - 1)]);

    younger.commit().await.unwrap();
    assert_eq!(deployments::batch(&p).await.unwrap(), (1, false));
    assert!(
        progress(&pool, b.as_str(), "land_architect")
            .await
            .unwrap()
            .2
    );
    assert!(gaps(&pool, deployments::SOURCE).await.is_empty());
    assert_eq!(cursor(&pool, deployments::SOURCE).await, Some((at, 0)));
}

#[tokio::test]
async fn a_rolled_back_id_is_a_gap_until_no_transaction_can_hold_it() {
    let Some(pool) = private_pool("badges_gap_expiry").await else {
        return;
    };
    let mut p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let mut rolled = pool.begin().await.unwrap();
    client_event(
        &mut *rolled,
        a.as_str(),
        "vertical-height-reached",
        None,
        now(),
        json!({"height": 600}),
    )
    .await;
    client_event(&pool, a.as_str(), "used-emote", None, now(), json!({})).await;
    rolled.rollback().await.unwrap();

    assert_eq!(client_events::batch(&p).await.unwrap(), (1, false));
    let (at, _) = cursor(&pool, client_events::SOURCE).await.unwrap();
    let gap = [(at - 1, at - 1)];
    assert_eq!(gaps(&pool, client_events::SOURCE).await, gap);
    // Every transaction has ended, but the gap is younger than the grace.
    p.pinned_xmin = Some(i64::MAX);
    client_events::batch(&p).await.unwrap();
    assert_eq!(gaps(&pool, client_events::SOURCE).await, gap);
    // Past the grace, but a transaction that held it may still run.
    p.settings.gap_grace = std::time::Duration::ZERO;
    p.pinned_xmin = Some(0);
    client_events::batch(&p).await.unwrap();
    assert_eq!(gaps(&pool, client_events::SOURCE).await, gap);
    // Both: re-stamped with this batch's id, for writers still waiting.
    let first: i64 = sqlx::query_scalar("SELECT horizon FROM social.badge_cursor_gaps")
        .fetch_one(&pool)
        .await
        .unwrap();
    p.pinned_xmin = Some(first);
    client_events::batch(&p).await.unwrap();
    assert_eq!(gaps(&pool, client_events::SOURCE).await, gap);
    let (second, restamped): (i64, bool) =
        sqlx::query_as("SELECT horizon, restamped FROM social.badge_cursor_gaps")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(restamped && second > first);
    // Kept until every transaction open at the re-stamp has ended.
    p.pinned_xmin = Some(second - 1);
    client_events::batch(&p).await.unwrap();
    assert_eq!(gaps(&pool, client_events::SOURCE).await, gap);
    // Then dropped, the cursor where it was.
    p.pinned_xmin = Some(second);
    assert_eq!(client_events::batch(&p).await.unwrap(), (0, false));
    assert!(gaps(&pool, client_events::SOURCE).await.is_empty());
    assert_eq!(cursor(&pool, client_events::SOURCE).await, Some((at, 0)));
    assert_eq!(progress(&pool, a.as_str(), "vertical_voyager").await, None);
}

/// Two runners of one source (the second taking the lease while the first
/// still runs its batch): the batch that finds the cursor moved since it read
/// it comes back idle and writes nothing, so no step is counted twice.
#[tokio::test]
async fn a_batch_that_finds_the_cursor_moved_by_another_runner_writes_nothing() {
    let Some(pool) = private_pool("badges_cursor_fence").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let (start, _) = cursor(&pool, client_events::SOURCE).await.unwrap();
    let a = fresh_address();
    client_event(
        &pool,
        a.as_str(),
        "vertical-height-reached",
        None,
        now(),
        json!({"height": 600}),
    )
    .await;
    let head: i64 = sqlx::query_scalar(client_events::READ.head)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(head > start);

    // The other runner holds the cursor while it finishes the same rows.
    let mut other = pool.begin().await.unwrap();
    let other_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *other)
        .await
        .unwrap();
    super::lock_cursor(&mut other, client_events::SOURCE)
        .await
        .unwrap();
    let late = tokio::spawn({
        let p = p.clone();
        async move { client_events::batch(&p).await }
    });
    // The late batch has read the cursor and the rows and waits on the lock.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
        )
        .bind(other_pid)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the batch never waited on the cursor"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    super::advance(&mut other, client_events::SOURCE, head, 0)
        .await
        .unwrap();
    other.commit().await.unwrap();

    assert_eq!(late.await.unwrap().unwrap(), (0, false));
    assert_eq!(progress(&pool, a.as_str(), "vertical_voyager").await, None);
    assert_eq!(cursor(&pool, client_events::SOURCE).await, Some((head, 0)));
    assert!(gaps(&pool, client_events::SOURCE).await.is_empty());
}

fn gap(lo: i64, hi: i64) -> Gap {
    Gap {
        lo,
        hi,
        horizon: 7,
        seen_at: NaiveDateTime::default(),
        restamped: false,
    }
}

#[test]
fn found_ids_split_their_gaps() {
    let gaps = [gap(1, 1), gap(3, 9), gap(20, 22)];
    assert_eq!(
        subtract(&gaps, &[1, 3, 5, 9, 21]),
        [gap(4, 4), gap(6, 8), gap(20, 20), gap(22, 22)]
    );
    assert_eq!(subtract(&gaps, &[]), gaps);
}

#[test]
fn missing_ids_become_ranges_within_the_room() {
    assert_eq!(
        missing(10, &[11, 12, 15, 20], 5),
        (vec![(13, 14), (16, 19)], 4)
    );
    assert_eq!(
        missing(10, &[13, 15, 20], 1),
        (vec![(11, 12)], 1),
        "holds at the cap"
    );
    assert_eq!(missing(10, &[13], 0), (vec![], 0));
    assert_eq!(
        missing(10, &[11], 0),
        (vec![], 1),
        "a contiguous row needs no room"
    );
}

async fn chain_ready(pool: &PgPool, indexer: &str, block: i64) {
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
         VALUES ($1, 'matic', 0, $2, $2, $2, timezone('UTC', now()), true, 137) \
         ON CONFLICT (indexer, network) DO UPDATE SET last_block = $2, fold_through = $2, folded_block = $2, folded_at = timezone('UTC', now())",
    )
    .bind(indexer)
    .bind(block)
    .execute(pool)
    .await
    .unwrap();
}

async fn item(pool: &PgPool, contract: &str, item_id: i64, item_type: &str, creator: &str) {
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, \
            name, category, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, $2, 137, $3, $4, $5, 'common', 0, 10, 10, 0, 'Item', 'hat', true, 1700000000, 1, 1, timezone('UTC', now()))",
    )
    .bind(contract)
    .bind(item_id)
    .bind(item_type)
    .bind(format!("urn:decentraland:matic:collections-v2:{contract}:{item_id}"))
    .bind(creator)
    .execute(pool)
    .await
    .unwrap();
}

fn contract() -> String {
    format!("0x{}", &Uuid::new_v4().simple().to_string()[..32]) + "00000000"
}

#[tokio::test]
async fn sales_count_each_transaction_once_per_category() {
    let Some(pool) = private_pool("badges_sales").await else {
        return;
    };
    let p = pass(&pool);
    for (log, indexer) in [(Log::Sale, "sales"), (Log::Trade, "trade_events")] {
        assert_eq!(
            sales::batch(&p, log).await.unwrap(),
            (0, false),
            "not published"
        );
        chain_ready(&pool, indexer, 100).await;
        sales::batch(&p, log).await.unwrap();
        assert_eq!(cursor(&pool, log.source()).await, Some((100, i32::MAX)));
    }
    let c = contract();
    let creator = fresh_address();
    item(&pool, &c, 1, "emote_v1", creator.as_str()).await;
    item(&pool, &c, 2, "wearable_v2", creator.as_str()).await;
    let buyer = fresh_address();
    let b = buyer.as_str();
    let tx1 = format!("0x{}", "1".repeat(64));
    let tx2 = format!("0x{}", "2".repeat(64));
    for (block, log, item_id, tx) in [
        (101, 0, 1, &tx1),
        (101, 1, 1, &tx1),
        (101, 2, 2, &tx1),
        (102, 0, 1, &tx2),
    ] {
        sqlx::query(
            "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, buyer, tx_hash, price) \
             VALUES ('matic', $1, $2, 1700000000, 'mint', $3, $3, 1, $4, $5, $6, 1)",
        )
        .bind(block)
        .bind(log)
        .bind(&c)
        .bind(item_id)
        .bind(b)
        .bind(tx)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap().0,
        0,
        "past the published block"
    );
    chain_ready(&pool, "sales", 102).await;
    // A cursor not bound to Polygon, or in quarantine, is not published.
    for (sql, why) in [
        (
            "UPDATE shop.chain_cursor SET chain_id = NULL WHERE indexer = 'sales'",
            "an unadopted cursor",
        ),
        (
            "UPDATE shop.chain_cursor SET chain_id = 137, quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' WHERE indexer = 'sales'",
            "a cursor in quarantine",
        ),
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
        assert_eq!(sales::batch(&p, Log::Sale).await.unwrap().0, 0, "{why}");
    }
    sqlx::query("UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL WHERE indexer = 'sales'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap().0, 4);
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((102, 0)));
    let emotes = progress(&pool, b, "emotionista").await.unwrap();
    assert_eq!(emotes.0, 2, "two transactions");
    assert_eq!(
        emotes.1["transactions_emotes_purchase"],
        json!([
            {"transactionHash": tx1, "saleAt": 1_700_000_000_000_i64},
            {"transactionHash": tx2, "saleAt": 1_700_000_000_000_i64}
        ])
    );
    assert_eq!(progress(&pool, b, "fashionista").await.unwrap().0, 1);

    // an off-chain listing: the caller buys a wearable
    let seller = fresh_address();
    let tx3 = format!("0x{}", "3".repeat(64));
    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, hashed_signature, signer, assets, tx_hash) \
         VALUES ('matic', 103, 0, 1700000100, '0xm', 'traded', $1, '0xsig', $2, $3, $4)",
    )
    .bind(b)
    .bind(seller.as_str())
    .bind(json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "2"}],
                 "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "5"}]}))
    .bind(&tx3)
    .execute(&pool)
    .await
    .unwrap();
    chain_ready(&pool, "trade_events", 103).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap().0, 1);
    assert_eq!(progress(&pool, b, "fashionista").await.unwrap().0, 2);
    assert_eq!(progress(&pool, seller.as_str(), "fashionista").await, None);
    assert_eq!(
        granted(&pool, b).await,
        ["Emotionista Starter", "Fashionista Starter"]
    );
}

#[tokio::test]
async fn off_chain_goods_are_credited_to_their_beneficiaries() {
    let Some(pool) = private_pool("badges_sales_beneficiary").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "trade_events", 100).await;
    sales::batch(&p, Log::Trade).await.unwrap();
    let c = contract();
    let creator = fresh_address();
    item(&pool, &c, 1, "emote_v1", creator.as_str()).await;
    item(&pool, &c, 2, "wearable_v2", creator.as_str()).await;
    let (credits, seller, alice, bob) = (
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
    );
    // a credits purchase: the CreditsManager calls, each good names its beneficiary
    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, hashed_signature, signer, assets, tx_hash) \
         VALUES ('matic', 101, 0, 1700000100, '0xm', 'traded', $1, '0xsig', $2, $3, $4)",
    )
    .bind(credits.as_str())
    .bind(seller.as_str())
    .bind(json!({"sent": [
                    {"assetType": "4", "contractAddress": c, "value": "1", "beneficiary": alice.as_str()},
                    {"assetType": "4", "contractAddress": c, "value": "2", "beneficiary": bob.as_str()}],
                 "received": [{"assetType": "1", "contractAddress": "0xmana", "value": "5",
                               "beneficiary": seller.as_str()}]}))
    .bind(format!("0x{}", "4".repeat(64)))
    .execute(&pool)
    .await
    .unwrap();
    chain_ready(&pool, "trade_events", 101).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap().0, 1);
    assert_eq!(
        progress(&pool, alice.as_str(), "emotionista")
            .await
            .unwrap()
            .0,
        1
    );
    assert_eq!(progress(&pool, alice.as_str(), "fashionista").await, None);
    assert_eq!(
        progress(&pool, bob.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
    for other in [&credits, &seller] {
        assert_eq!(progress(&pool, other.as_str(), "emotionista").await, None);
        assert_eq!(progress(&pool, other.as_str(), "fashionista").await, None);
    }
}

/// A `transfer` of the token from `from` to `to`, indexed without its
/// transaction hash.
async fn forward(
    pool: &PgPool,
    block: i64,
    log: i32,
    contract: &str,
    item_id: i64,
    from: &str,
    to: &str,
) {
    forward_issue(pool, (block, log, None), contract, item_id, 1, from, to).await;
}

/// A `transfer` at (block, log index, transaction) of `contract`'s issue
/// `issue` of `item_id` from `from` to `to`.
async fn forward_issue(
    pool: &PgPool,
    (block, log, tx): (i64, i32, Option<char>),
    contract: &str,
    item_id: i64,
    issue: i64,
    from: &str,
    to: &str,
) {
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address, tx_hash) \
         VALUES ('matic', $1, $2, 1700000000, 'transfer', $3, $3, $4::numeric * 105312291668557186697918027683670432318895095400549111254310977536 + $5, $6, $7, $8)",
    )
    .bind(block)
    .bind(log)
    .bind(contract)
    .bind(item_id)
    .bind(issue)
    .bind(from)
    .bind(to)
    .bind(tx.map(|c| format!("0x{}", c.to_string().repeat(64))))
    .execute(pool)
    .await
    .unwrap();
}

#[allow(
    clippy::too_many_arguments,
    reason = "one argument per seeded event column"
)]
async fn nft_event(
    pool: &PgPool,
    block: i64,
    log: i32,
    kind: &str,
    contract: &str,
    item_id: i64,
    to: &str,
    tx_hash: Option<&str>,
    amount: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, to_address, tx_hash, amount) \
         VALUES ('matic', $1, $2, 1700000000, $3, $4, $4, $5::numeric * 105312291668557186697918027683670432318895095400549111254310977536 + 1, $6, $7, $8)",
    )
    .bind(block)
    .bind(log)
    .bind(kind)
    .bind(contract)
    .bind(item_id)
    .bind(to)
    .bind(tx_hash)
    .bind(amount)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn legacy_orders_count_per_transaction_and_resolve_relays() {
    let Some(pool) = private_pool("badges_sales_orders").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "nft", 100).await;
    sales::batch(&p, Log::Order).await.unwrap();
    let (c, other) = (contract(), contract());
    let creator = fresh_address();
    item(&pool, &c, 1, "emote_v1", creator.as_str()).await;
    item(&pool, &other, 1, "emote_v1", creator.as_str()).await;
    let buyer = fresh_address();
    let b = buyer.as_str();
    let tx1 = format!("0x{}", "a".repeat(64));
    // two orders in one transaction, then one indexed without its hash
    nft_event(
        &pool,
        101,
        0,
        "order_successful",
        &c,
        1,
        b,
        Some(&tx1),
        Some(1),
    )
    .await;
    nft_event(
        &pool,
        101,
        1,
        "order_successful",
        &other,
        1,
        b,
        Some(&tx1),
        Some(1),
    )
    .await;
    nft_event(&pool, 102, 3, "order_successful", &c, 1, b, None, Some(1)).await;
    // a relay buys (the seller's transfer to it precedes the order), then
    // hands the token to the user in the same block
    let relay = "0xed038688ecf1193f8d9717eb3930f0bf0d745cb4";
    let user = fresh_address();
    let tx2 = format!("0x{}", "b".repeat(64));
    nft_event(&pool, 103, 0, "transfer", &other, 1, relay, None, None).await;
    nft_event(
        &pool,
        103,
        1,
        "order_successful",
        &other,
        1,
        relay,
        Some(&tx2),
        Some(1),
    )
    .await;
    forward(&pool, 103, 2, &other, 1, relay, user.as_str()).await;
    // a relay buys and forwards the token only in a later block: nobody counts
    let tx3 = format!("0x{}", "c".repeat(64));
    nft_event(&pool, 104, 0, "transfer", &c, 1, relay, None, None).await;
    nft_event(
        &pool,
        104,
        1,
        "order_successful",
        &c,
        1,
        relay,
        Some(&tx3),
        Some(1),
    )
    .await;
    forward(&pool, 105, 0, &c, 1, relay, user.as_str()).await;
    chain_ready(&pool, "nft", 105).await;
    assert_eq!(sales::batch(&p, Log::Order).await.unwrap().0, 5);
    let emotes = progress(&pool, b, "emotionista").await.unwrap();
    assert_eq!(emotes.0, 2, "one transaction and one chain position");
    assert_eq!(
        emotes.1["transactions_emotes_purchase"],
        json!([
            {"transactionHash": tx1, "saleAt": 1_700_000_000_000_i64},
            {"transactionHash": "nft_event:matic:102:3", "saleAt": 1_700_000_000_000_i64}
        ])
    );
    let resolved = progress(&pool, user.as_str(), "emotionista").await.unwrap();
    assert_eq!(
        resolved.1["transactions_emotes_purchase"],
        json!([{"transactionHash": tx2, "saleAt": 1_700_000_000_000_i64}])
    );
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
}

#[tokio::test]
async fn credits_manager_legacy_orders_credit_the_credits_user() {
    let Some(pool) = private_pool("badges_sales_credits_manager").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "nft", 100).await;
    sales::batch(&p, Log::Order).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "wearable_v2", fresh_address().as_str()).await;
    // useCredits: the order pays the seller and hands the token to the
    // CreditsManager, which forwards it to the user later in the transaction
    let credits_manager = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let user = fresh_address();
    let tx = format!("0x{}", "d".repeat(64));
    nft_event(
        &pool,
        101,
        0,
        "transfer",
        &c,
        1,
        credits_manager,
        None,
        None,
    )
    .await;
    nft_event(
        &pool,
        101,
        1,
        "order_successful",
        &c,
        1,
        credits_manager,
        Some(&tx),
        Some(1),
    )
    .await;
    forward(&pool, 101, 2, &c, 1, credits_manager, user.as_str()).await;
    // the user hands it on in the same block: the gift earns nothing
    let friend = fresh_address();
    forward(&pool, 101, 3, &c, 1, user.as_str(), friend.as_str()).await;
    chain_ready(&pool, "nft", 101).await;
    sales::batch(&p, Log::Order).await.unwrap();
    let bought = progress(&pool, user.as_str(), "fashionista").await.unwrap();
    assert_eq!(
        bought.1["transactions_wearable_purchase"],
        json!([{"transactionHash": tx, "saleAt": 1_700_000_000_000_i64}])
    );
    assert_eq!(progress(&pool, credits_manager, "fashionista").await, None);
    assert_eq!(progress(&pool, friend.as_str(), "fashionista").await, None);
}

/// A legacy order of zero or NULL `amount` passes the cursor and credits
/// nobody; a priced one after it counts.
#[tokio::test]
async fn free_legacy_orders_pass_and_credit_nobody() {
    let Some(pool) = private_pool("badges_sales_free_orders").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "nft", 100).await;
    sales::batch(&p, Log::Order).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "wearable_v2", fresh_address().as_str()).await;
    let (zero, unpriced, buyer) = (fresh_address(), fresh_address(), fresh_address());
    let tx = |t: char| format!("0x{}", t.to_string().repeat(64));
    let (tx1, tx2, tx3) = (tx('a'), tx('b'), tx('c'));
    let orders = [
        (101, zero.as_str(), &tx1, Some(0)),
        (102, unpriced.as_str(), &tx2, None),
        (103, buyer.as_str(), &tx3, Some(5)),
    ];
    for (block, to, tx_hash, amount) in orders {
        nft_event(
            &pool,
            block,
            0,
            "order_successful",
            &c,
            1,
            to,
            Some(tx_hash),
            amount,
        )
        .await;
    }
    chain_ready(&pool, "nft", 103).await;
    assert_eq!(sales::batch(&p, Log::Order).await.unwrap(), (3, false));
    assert_eq!(cursor(&pool, Log::Order.source()).await, Some((103, 0)));
    for free in [&zero, &unpriced] {
        assert_eq!(progress(&pool, free.as_str(), "fashionista").await, None);
    }
    assert_eq!(
        progress(&pool, buyer.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
}

/// Under the mirrors, a free sale of an item they lack passes at once and
/// credits nobody, while a paid one of the same item holds the cursor.
#[tokio::test]
async fn a_free_sale_never_waits_for_its_item() {
    let Some(pool) = private_pool("badges_sales_free_no_wait").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    let (free_buyer, paid_buyer) = (fresh_address(), fresh_address());
    let sale_at = now().and_utc().timestamp();
    for (block, buyer, price, tx) in [
        (101, free_buyer.as_str(), 0, 'a'),
        (102, paid_buyer.as_str(), 10, 'b'),
    ] {
        sqlx::query(
            "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, buyer, tx_hash, price) \
             VALUES ('matic', $1, 0, $2, 'mint', $3, $3, 1, 1, $4, $5, $6)",
        )
        .bind(block)
        .bind(sale_at)
        .bind(&c)
        .bind(buyer)
        .bind(format!("0x{}", tx.to_string().repeat(64)))
        .bind(price)
        .execute(&pool)
        .await
        .unwrap();
    }
    chain_ready(&pool, "sales", 102).await;
    mirror_ready(&pool, "items").await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(
        progress(&pool, free_buyer.as_str(), "fashionista").await,
        None
    );
    assert_eq!(
        progress(&pool, free_buyer.as_str(), "emotionista").await,
        None
    );

    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(
        progress(&pool, paid_buyer.as_str(), "emotionista")
            .await
            .unwrap()
            .0,
        1
    );
    assert_eq!(
        progress(&pool, free_buyer.as_str(), "emotionista").await,
        None
    );
}

/// A `sale_event` row of `kind` (`mint` or `bid_accepted`) of `contract`'s
/// item 1 to `buyer`, at `price` (NULL: a mint the index could not price).
async fn priced_sale(
    pool: &PgPool,
    block: i64,
    kind: &str,
    contract: &str,
    buyer: &str,
    price: Option<i64>,
    tx: char,
) {
    sqlx::query(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, bid_id, buyer, seller, price, tx_hash) \
         VALUES ('matic', $1, 0, 1700000000, $2, $3, $3, 105312291668557186697918027683670432318895095400549111254310977536 + 1, \
                 CASE WHEN $2 = 'mint' THEN 1 END, CASE WHEN $2 = 'mint' THEN NULL ELSE '0x' || repeat('b', 64) END, \
                 $4, CASE WHEN $2 = 'mint' THEN NULL ELSE '0x' || repeat('5', 40) END, $5, $6)",
    )
    .bind(block)
    .bind(kind)
    .bind(contract)
    .bind(buyer)
    .bind(price)
    .bind(format!("0x{}", tx.to_string().repeat(64)))
    .execute(pool)
    .await
    .unwrap();
}

/// A Traded at `block` whose signer is `seller`, called by `caller`, moving `assets`.
async fn trade_row(pool: &PgPool, block: i64, caller: &str, seller: &str, assets: Value, tx: char) {
    trade_row_at(pool, (block, 0), caller, seller, assets, tx).await;
}

/// A Traded at (block, log index); see [`trade_row`].
async fn trade_row_at(
    pool: &PgPool,
    (block, log): (i64, i32),
    caller: &str,
    seller: &str,
    assets: Value,
    tx: char,
) {
    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, hashed_signature, signer, assets, tx_hash) \
         VALUES ('matic', $1, $6, 1700000100, '0xm', 'traded', $2, '0xsig', $3, $4, $5)",
    )
    .bind(block)
    .bind(caller)
    .bind(seller)
    .bind(assets)
    .bind(format!("0x{}", tx.to_string().repeat(64)))
    .bind(log)
    .execute(pool)
    .await
    .unwrap();
}

/// Free mints, unpriced mints and free accepted bids pass without a badge;
/// a priced mint and a priced accepted bid count.
#[tokio::test]
async fn only_priced_mints_and_accepted_bids_count() {
    let Some(pool) = private_pool("badges_sales_paid_mints").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    let (free_mint, unpriced, free_bid, minter, bidder) = (
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
    );
    priced_sale(&pool, 101, "mint", &c, free_mint.as_str(), Some(0), 'a').await;
    priced_sale(&pool, 102, "mint", &c, unpriced.as_str(), None, 'b').await;
    priced_sale(
        &pool,
        103,
        "bid_accepted",
        &c,
        free_bid.as_str(),
        Some(0),
        'c',
    )
    .await;
    priced_sale(&pool, 104, "mint", &c, minter.as_str(), Some(10), 'd').await;
    priced_sale(
        &pool,
        105,
        "bid_accepted",
        &c,
        bidder.as_str(),
        Some(7),
        'e',
    )
    .await;
    chain_ready(&pool, "sales", 105).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (5, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((105, 0)));
    for free in [&free_mint, &unpriced, &free_bid] {
        assert_eq!(progress(&pool, free.as_str(), "emotionista").await, None);
    }
    for paid in [&minter, &bidder] {
        assert_eq!(
            progress(&pool, paid.as_str(), "emotionista")
                .await
                .unwrap()
                .0,
            1
        );
    }
    // the free sales stay passed: a later batch reads nothing
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
}

/// A trade with no non-zero payment opposite its goods passes without a
/// badge; a priced one credits each good's beneficiary once per transaction.
#[tokio::test]
async fn only_priced_trades_count_once_per_beneficiary() {
    let Some(pool) = private_pool("badges_sales_paid_trades").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "trade_events", 100).await;
    sales::batch(&p, Log::Trade).await.unwrap();
    let c = contract();
    let creator = fresh_address();
    item(&pool, &c, 1, "emote_v1", creator.as_str()).await;
    item(&pool, &c, 2, "emote_v1", creator.as_str()).await;
    item(&pool, &c, 3, "wearable_v2", creator.as_str()).await;
    let (seller, free_buyer, swapper, buyer, alice, bob) = (
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
    );
    // a zero-price listing
    trade_row(
        &pool,
        101,
        free_buyer.as_str(),
        seller.as_str(),
        json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "1"}],
               "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "0"}]}),
        'a',
    )
    .await;
    // goods for goods: no payment
    trade_row(
        &pool,
        102,
        swapper.as_str(),
        seller.as_str(),
        json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "1"}],
               "received": [{"assetType": 4, "contractAddress": c, "value": "2"}]}),
        'b',
    )
    .await;
    // a priced off-chain listing
    trade_row(
        &pool,
        103,
        buyer.as_str(),
        seller.as_str(),
        json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "3"}],
               "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "5"}]}),
        'c',
    )
    .await;
    // a priced multi-asset listing: alice takes two emotes, bob a wearable
    trade_row(
        &pool,
        104,
        fresh_address().as_str(),
        seller.as_str(),
        json!({"sent": [
                  {"assetType": 4, "contractAddress": c, "value": "1", "beneficiary": alice.as_str()},
                  {"assetType": 4, "contractAddress": c, "value": "2", "beneficiary": alice.as_str()},
                  {"assetType": 4, "contractAddress": c, "value": "3", "beneficiary": bob.as_str()}],
               "received": [{"assetType": "1", "contractAddress": "0xmana", "value": "30"}]}),
        'd',
    )
    .await;
    chain_ready(&pool, "trade_events", 104).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (4, false));
    assert_eq!(cursor(&pool, Log::Trade.source()).await, Some((104, 0)));
    for free in [&free_buyer, &swapper] {
        assert_eq!(progress(&pool, free.as_str(), "emotionista").await, None);
        assert_eq!(progress(&pool, free.as_str(), "fashionista").await, None);
    }
    assert_eq!(
        progress(&pool, buyer.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
    let alice_emotes = progress(&pool, alice.as_str(), "emotionista")
        .await
        .unwrap();
    assert_eq!(alice_emotes.0, 1, "two emotes in one transaction");
    assert_eq!(
        alice_emotes.1["transactions_emotes_purchase"],
        json!([{"transactionHash": format!("0x{}", "d".repeat(64)), "saleAt": 1_700_000_100_000_i64}])
    );
    assert_eq!(progress(&pool, alice.as_str(), "fashionista").await, None);
    assert_eq!(
        progress(&pool, bob.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
    assert_eq!(progress(&pool, bob.as_str(), "emotionista").await, None);
    assert_eq!(progress(&pool, seller.as_str(), "emotionista").await, None);
}

/// A relay's priced purchase credits the wallet it buys for: a CreditsManager
/// trade credits each good's beneficiary, and a store mint the beneficiary it
/// issues to. The relay itself earns nothing; a free relay purchase credits
/// nobody.
#[tokio::test]
async fn a_priced_relay_purchase_credits_the_forwarded_to_wallet() {
    let Some(pool) = private_pool("badges_sales_paid_relay").await else {
        return;
    };
    let p = pass(&pool);
    for (log, indexer) in [(Log::Sale, "sales"), (Log::Trade, "trade_events")] {
        chain_ready(&pool, indexer, 100).await;
        sales::batch(&p, log).await.unwrap();
    }
    let c = contract();
    item(&pool, &c, 1, "wearable_v2", fresh_address().as_str()).await;
    let credits_manager = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let (seller, user, minter, free_user) = (
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
    );
    trade_row(
        &pool,
        101,
        credits_manager,
        seller.as_str(),
        json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "1",
                         "beneficiary": user.as_str()}],
               "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "5",
                             "beneficiary": seller.as_str()}]}),
        'a',
    )
    .await;
    trade_row(
        &pool,
        102,
        credits_manager,
        seller.as_str(),
        json!({"sent": [{"assetType": 4, "contractAddress": c, "value": "1",
                         "beneficiary": free_user.as_str()}],
               "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "0",
                             "beneficiary": seller.as_str()}]}),
        'b',
    )
    .await;
    priced_sale(&pool, 101, "mint", &c, minter.as_str(), Some(10), 'c').await;
    chain_ready(&pool, "trade_events", 102).await;
    chain_ready(&pool, "sales", 101).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (2, false));
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    for bought in [&user, &minter] {
        assert_eq!(
            progress(&pool, bought.as_str(), "fashionista")
                .await
                .unwrap()
                .0,
            1
        );
    }
    assert_eq!(
        progress(&pool, free_user.as_str(), "fashionista").await,
        None
    );
    assert_eq!(progress(&pool, credits_manager, "fashionista").await, None);
}

/// The nft index walks `contract` from block 0.
async fn nft_watch(pool: &PgPool, contract: &str) {
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', $1, 0)",
    )
    .bind(contract)
    .execute(pool)
    .await
    .unwrap();
}

/// The `transactions_emotes_purchase` hashes credited to `address`.
async fn emote_purchases(pool: &PgPool, address: &str) -> Vec<String> {
    progress(pool, address, "emotionista")
        .await
        .map(|p| {
            p.1["transactions_emotes_purchase"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["transactionHash"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn tx(c: char) -> String {
    format!("0x{}", c.to_string().repeat(64))
}

/// A relay named as a mint's beneficiary counts for the wallet it forwards
/// the token to in the purchase's transaction, and for nobody when it keeps
/// it. A relay that is the bidder of an accepted bid credits nobody:
/// ERC721BidV2 hands it the token inside the seller's transaction, so its
/// forward comes in a transaction of its own. A relayed mint holds the
/// cursor until the nft index has published its block over a contract it
/// walks; a purchase by a wallet is credited without waiting for that index.
#[tokio::test]
async fn relayed_mints_and_bids_credit_the_forwarded_to_wallet() {
    let Some(pool) = private_pool("badges_sales_relayed_mints").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    chain_ready(&pool, "nft", 101).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    let relay = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let (wallet, minted_for, bid_for) = (fresh_address(), fresh_address(), fresh_address());
    priced_sale(&pool, 101, "mint", &c, wallet.as_str(), Some(10), '1').await;
    // forwarded in the purchase's transaction
    priced_sale(&pool, 102, "mint", &c, relay, Some(10), '2').await;
    forward_issue(
        &pool,
        (102, 1, Some('2')),
        &c,
        1,
        1,
        relay,
        minted_for.as_str(),
    )
    .await;
    // held: forwarded only in a later block
    priced_sale(&pool, 103, "mint", &c, relay, Some(10), '3').await;
    // a relay's accepted bid: the seller's transaction delivers the token to
    // the relay, which forwards it later in a transaction of its own
    priced_sale(&pool, 104, "bid_accepted", &c, relay, Some(10), '4').await;
    forward_issue(
        &pool,
        (104, 1, Some('f')),
        &c,
        1,
        1,
        relay,
        bid_for.as_str(),
    )
    .await;
    forward(&pool, 105, 0, &c, 1, relay, minted_for.as_str()).await;
    // held: never forwarded
    priced_sale(&pool, 106, "bid_accepted", &c, relay, Some(10), '6').await;
    chain_ready(&pool, "sales", 106).await;

    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap(),
        (1, false),
        "the wallet's mint counts, the relay's waits for the nft index"
    );
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(emote_purchases(&pool, wallet.as_str()).await, [tx('1')]);
    chain_ready(&pool, "nft", 106).await;
    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap().0,
        0,
        "the nft index does not walk the contract yet"
    );
    // the walk took the contract in later and still owes its backfill
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block) \
         VALUES ('matic', $1, 200, 0)",
    )
    .bind(&c)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap().0,
        0,
        "the contract's backfill is owed"
    );
    sqlx::query(
        "UPDATE shop.nft_contract SET backfilled_to_block = 199 WHERE contract_address = $1",
    )
    .bind(&c)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (4, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((106, 0)));
    assert_eq!(emote_purchases(&pool, minted_for.as_str()).await, [tx('2')]);
    assert_eq!(
        progress(&pool, bid_for.as_str(), "emotionista").await,
        None,
        "a forward in another transaction is not the bid's"
    );
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
}

/// A relayed accepted bid credits nobody, even with a forward in its own
/// transaction, and never waits for the nft index: it passes while that
/// index has neither published its block nor walks its contract.
#[tokio::test]
async fn a_relayed_bid_credits_nobody_and_does_not_wait_for_the_nft_index() {
    let Some(pool) = private_pool("badges_sales_relayed_bid").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    chain_ready(&pool, "nft", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    let relay = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let (bid_for, wallet) = (fresh_address(), fresh_address());
    priced_sale(&pool, 101, "bid_accepted", &c, relay, Some(10), '1').await;
    forward_issue(
        &pool,
        (101, 1, Some('1')),
        &c,
        1,
        1,
        relay,
        bid_for.as_str(),
    )
    .await;
    priced_sale(&pool, 102, "mint", &c, wallet.as_str(), Some(10), '2').await;
    chain_ready(&pool, "sales", 102).await;
    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap(),
        (2, false),
        "the relayed bid does not hold the cursor"
    );
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((102, 0)));
    assert_eq!(progress(&pool, bid_for.as_str(), "emotionista").await, None);
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
    assert_eq!(emote_purchases(&pool, wallet.as_str()).await, [tx('2')]);
}

/// A relay purchase whose forward the nft index has not published holds the
/// cursor; once it grows older than `max_event_age` it is passed without a
/// badge (and counted as expired), even though a forward exists.
#[tokio::test]
async fn an_aged_out_relay_purchase_passes_without_a_badge() {
    let Some(pool) = private_pool("badges_sales_relay_aged_out").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    chain_ready(&pool, "nft", 101).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    nft_watch(&pool, &c).await;
    let relay = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let minted_for = fresh_address();
    priced_sale(&pool, 102, "mint", &c, relay, Some(10), '2').await;
    forward_issue(
        &pool,
        (102, 1, Some('2')),
        &c,
        1,
        1,
        relay,
        minted_for.as_str(),
    )
    .await;
    chain_ready(&pool, "sales", 102).await;
    assert_eq!(
        sales::batch(&p, Log::Sale).await.unwrap().0,
        0,
        "the nft index has not published block 102: held"
    );
    let mut aged = pass(&pool);
    aged.settings.max_event_age = Some(std::time::Duration::from_secs(86_400));
    assert_eq!(sales::batch(&aged, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((102, 0)));
    assert_eq!(
        progress(&pool, minted_for.as_str(), "emotionista").await,
        None
    );
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
}

/// With no nft index cursor on Polygon, nothing will ever index a relay's
/// forward: a relay purchase credits nobody and does not hold the cursor,
/// while a wallet's purchase still counts.
#[tokio::test]
async fn without_an_nft_index_relay_purchases_credit_nobody() {
    let Some(pool) = private_pool("badges_relay_no_nft").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    nft_watch(&pool, &c).await;
    let relay = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let (minted_for, wallet) = (fresh_address(), fresh_address());
    priced_sale(&pool, 101, "mint", &c, relay, Some(10), '1').await;
    forward_issue(
        &pool,
        (101, 1, Some('1')),
        &c,
        1,
        1,
        relay,
        minted_for.as_str(),
    )
    .await;
    priced_sale(&pool, 102, "mint", &c, wallet.as_str(), Some(10), '2').await;
    chain_ready(&pool, "sales", 102).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (2, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((102, 0)));
    assert_eq!(
        progress(&pool, minted_for.as_str(), "emotionista").await,
        None
    );
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
    assert_eq!(emote_purchases(&pool, wallet.as_str()).await, [tx('2')]);
}

/// A relay that buys a trade's good, as its beneficiary or as the caller of a
/// listing, counts for the wallet it forwards the token to in the trade's
/// block and transaction (a collection item good: any token of the item), and for nobody
/// when it keeps it.
#[tokio::test]
async fn relayed_trades_credit_the_forwarded_to_wallet() {
    let Some(pool) = private_pool("badges_sales_relayed_trades").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "trade_events", 100).await;
    chain_ready(&pool, "nft", 100).await;
    sales::batch(&p, Log::Trade).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    let relay = "0xed038688ecf1193f8d9717eb3930f0bf0d745cb4";
    let (seller, item_for, token_for, wallet) = (
        fresh_address(),
        fresh_address(),
        fresh_address(),
        fresh_address(),
    );
    let mana = json!([{"assetType": 1, "contractAddress": "0xmana", "value": "5"}]);
    let good =
        |kind: i64, value: &str| json!([{"assetType": kind, "contractAddress": c, "value": value}]);
    let token = "105312291668557186697918027683670432318895095400549111254310977537";
    // a collection item listing the relay calls, forwarded in the block
    trade_row(
        &pool,
        101,
        relay,
        seller.as_str(),
        json!({"sent": good(4, "1"), "received": mana}),
        'a',
    )
    .await;
    forward(&pool, 101, 1, &c, 1, relay, item_for.as_str()).await;
    // held: forwarded only in a later block
    trade_row(
        &pool,
        102,
        relay,
        seller.as_str(),
        json!({"sent": good(4, "1"), "received": mana}),
        'b',
    )
    .await;
    forward(&pool, 103, 0, &c, 1, relay, item_for.as_str()).await;
    // an ERC721 good with the relay as its beneficiary, forwarded in the block
    trade_row(
        &pool,
        104,
        wallet.as_str(),
        seller.as_str(),
        json!({"sent": [{"assetType": 3, "contractAddress": c, "value": token, "beneficiary": relay}],
               "received": mana}),
        'c',
    )
    .await;
    forward(&pool, 104, 1, &c, 1, relay, token_for.as_str()).await;
    // held: an ERC721 good the relay never forwards
    trade_row(
        &pool,
        105,
        relay,
        seller.as_str(),
        json!({"sent": good(3, token), "received": mana}),
        'd',
    )
    .await;
    // a wallet's purchase
    trade_row(
        &pool,
        106,
        wallet.as_str(),
        seller.as_str(),
        json!({"sent": good(4, "1"), "received": mana}),
        'e',
    )
    .await;
    chain_ready(&pool, "trade_events", 106).await;
    assert_eq!(
        sales::batch(&p, Log::Trade).await.unwrap().0,
        0,
        "the nft index has not published the trades' blocks"
    );
    chain_ready(&pool, "nft", 106).await;
    nft_watch(&pool, &c).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (5, false));
    assert_eq!(emote_purchases(&pool, item_for.as_str()).await, [tx('a')]);
    assert_eq!(emote_purchases(&pool, token_for.as_str()).await, [tx('c')]);
    assert_eq!(emote_purchases(&pool, wallet.as_str()).await, [tx('e')]);
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
}

/// Two units of one collection item that a relay buys in one trade resolve
/// to the same first forward of any token of the item in the trade's
/// transaction: that wallet is credited, a second recipient is not. A Traded
/// earlier in the block, in another transaction whose relay kept its token,
/// does not take that forward.
#[tokio::test]
async fn relayed_units_of_one_item_credit_the_first_forward_of_their_transaction() {
    let Some(pool) = private_pool("badges_sales_relayed_units").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "trade_events", 100).await;
    sales::batch(&p, Log::Trade).await.unwrap();
    let c = contract();
    item(&pool, &c, 1, "emote_v1", fresh_address().as_str()).await;
    nft_watch(&pool, &c).await;
    let relay = "0xed038688ecf1193f8d9717eb3930f0bf0d745cb4";
    let (seller, first, second) = (fresh_address(), fresh_address(), fresh_address());
    let mana = json!([{"assetType": 1, "contractAddress": "0xmana", "value": "5"}]);
    let unit = json!({"assetType": 4, "contractAddress": c, "value": "1"});
    // transaction 'k': the relay buys one unit and keeps it
    trade_row_at(
        &pool,
        (101, 0),
        relay,
        seller.as_str(),
        json!({"sent": [unit.clone()], "received": mana.clone()}),
        'k',
    )
    .await;
    // transaction 'u': the relay buys two units and forwards each to a wallet
    trade_row_at(
        &pool,
        (101, 1),
        relay,
        seller.as_str(),
        json!({"sent": [unit.clone(), unit], "received": mana}),
        'u',
    )
    .await;
    forward_issue(&pool, (101, 2, Some('u')), &c, 1, 7, relay, first.as_str()).await;
    forward_issue(&pool, (101, 3, Some('u')), &c, 1, 8, relay, second.as_str()).await;
    chain_ready(&pool, "trade_events", 101).await;
    chain_ready(&pool, "nft", 101).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (2, false));
    assert_eq!(
        emote_purchases(&pool, first.as_str()).await,
        [tx('u')],
        "the first forward of the transaction takes both units, once"
    );
    assert_eq!(progress(&pool, second.as_str(), "emotionista").await, None);
    assert_eq!(progress(&pool, relay, "emotionista").await, None);
}

async fn mirror_ready(pool: &PgPool, mirror: &str) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         VALUES ($1, 'matic', 'https://subgraph.example', timezone('UTC', now()))",
    )
    .bind(mirror)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn recounts_bring_progress_up_silently_first_then_notify() {
    let Some(pool) = private_pool("badges_recount").await else {
        return;
    };
    let p = pass(&pool);
    let creator = fresh_address();
    let cr = creator.as_str();
    let c = contract();
    item(&pool, &c, 0, "wearable_v2", cr).await;
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        0,
        "the mirror is not ready"
    );
    mirror_ready(&pool, "items").await;
    mirror_ready(&pool, "collections").await;
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        progress(&pool, cr, "wearable_designer").await.unwrap().1,
        json!({"steps": 1, "published_wearables": [{"itemId": format!("{c}-0"), "createdAt": 1_700_000_000_000_i64}]})
    );
    assert_eq!(
        tiers(&pool, cr, "wearable_designer").await,
        ["wearable-designer-starter"]
    );
    assert!(
        granted(&pool, cr).await.is_empty(),
        "the first pass notifies nothing"
    );
    assert_eq!(
        cursor(&pool, Recount::WearableDesigner.source()).await,
        Some((1, 0))
    );

    for i in 1..5 {
        item(&pool, &c, i, "smart_wearable_v1", cr).await;
    }
    item(&pool, &c, 9, "emote_v1", cr).await;
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        0,
        "converged"
    );
    assert_eq!(progress(&pool, cr, "wearable_designer").await.unwrap().0, 5);
    assert_eq!(granted(&pool, cr).await, ["Wearable Designer Bronze"]);
    recount::run_one(&p, Recount::EmoteCreator).await.unwrap();
    assert_eq!(progress(&pool, cr, "emote_creator").await.unwrap().0, 1);

    // a collection completes open for business with the store already done
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, progress) \
         VALUES ($1, 'open_for_business', 1, '{\"steps\": 1, \"store_completed\": true}')",
    )
    .bind(cr)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 137, 'C', $2, $2, 'urn:c', true, true, false, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&c)
    .bind(cr)
    .execute(&pool)
    .await
    .unwrap();
    recount::run_one(&p, Recount::Collections).await.unwrap();
    assert_eq!(
        progress(&pool, cr, "open_for_business").await,
        Some((
            2,
            json!({"steps": 2, "store_completed": true, "collection_submitted": true}),
            true
        ))
    );

    // referrals: the accepted count, not one per event
    let referrer = fresh_address();
    for _ in 0..5 {
        sqlx::query("INSERT INTO social.referral_progress (invited_user, referrer, status, tier_granted) VALUES ($1, $2, 'tier_granted', true)")
            .bind(fresh_address().as_str())
            .bind(referrer.as_str())
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO social.referral_progress (invited_user, referrer) VALUES ($1, $2)")
        .bind(fresh_address().as_str())
        .bind(referrer.as_str())
        .execute(&pool)
        .await
        .unwrap();
    recount::run_one(&p, Recount::Referrals).await.unwrap();
    assert_eq!(
        progress(&pool, referrer.as_str(), "referral")
            .await
            .unwrap()
            .0,
        5
    );
    assert_eq!(
        tiers(&pool, referrer.as_str(), "referral").await,
        ["referral-starter"]
    );
}

#[tokio::test]
async fn a_recount_resumes_past_a_wallet_it_cannot_move() {
    let Some(pool) = private_pool("badges_recount_resume").await else {
        return;
    };
    let mut p = pass(&pool);
    p.settings.batch_size = 1;
    mirror_ready(&pool, "collections").await;
    let stuck = format!("0x{}1", "0".repeat(39));
    let next = format!("0x{}2", "0".repeat(39));
    // An imported document whose flag is truthy but not `true`: the
    // evaluator leaves it, so it stays a candidate.
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, progress) \
         VALUES ($1, 'open_for_business', 1, '{\"steps\": 1, \"collection_submitted\": 1}')",
    )
    .bind(&stuck)
    .execute(&pool)
    .await
    .unwrap();
    for creator in [&stuck, &next] {
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 137, 'C', $2, $2, 'urn:c', true, true, false, 1, 1, 1, timezone('UTC', now()))",
        )
        .bind(contract())
        .bind(creator)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(recount::run_one(&p, Recount::Collections).await.unwrap(), 1);
    assert_eq!(
        progress(&pool, &next, "open_for_business").await.unwrap().1,
        json!({"steps": 1, "collection_submitted": true})
    );
    assert_eq!(
        cursor(&pool, Recount::Collections.source()).await,
        Some((1, 0)),
        "the pass completed"
    );
}

#[tokio::test]
async fn a_sale_of_an_unmirrored_item_holds_until_the_item_or_a_later_pass() {
    let Some(pool) = private_pool("badges_sales_hold").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    let creator = fresh_address();
    let buyer = fresh_address();
    let b = buyer.as_str();
    let sale_at = now().and_utc().timestamp();
    let sale = |block: i64, item_id: i64, tx: String| {
        let pool = pool.clone();
        let c = c.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, buyer, tx_hash, price) \
                 VALUES ('matic', $1, 0, $2, 'mint', $3, $3, 1, $4, $5, $6, 1)",
            )
            .bind(block)
            .bind(sale_at)
            .bind(&c)
            .bind(item_id)
            .bind(b)
            .bind(tx)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    // item 1 is not mirrored yet; item 2 is, and sold after it
    item(&pool, &c, 2, "wearable_v2", creator.as_str()).await;
    sale(101, 1, format!("0x{}", "a".repeat(64))).await;
    sale(102, 2, format!("0x{}", "b".repeat(64))).await;
    chain_ready(&pool, "sales", 102).await;
    mirror_ready(&pool, "items").await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
    assert_eq!(
        cursor(&pool, Log::Sale.source()).await,
        Some((100, i32::MAX))
    );
    assert_eq!(progress(&pool, b, "emotionista").await, None);
    assert_eq!(progress(&pool, b, "fashionista").await, None);

    item(&pool, &c, 1, "emote_v1", creator.as_str()).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (2, false));
    assert_eq!(progress(&pool, b, "emotionista").await.unwrap().0, 1);
    assert_eq!(progress(&pool, b, "fashionista").await.unwrap().0, 1);

    // an item the mirror never holds: passed once a pass completes an hour
    // after the sale
    sale(103, 9, format!("0x{}", "c".repeat(64))).await;
    chain_ready(&pool, "sales", 103).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
    sqlx::query(
        "UPDATE shop.mirror_state SET last_complete_pass_at = to_timestamp($1)::timestamp \
         WHERE mirror = 'items'",
    )
    .bind((sale_at + crate::shared::collections::ITEM_WAIT_SECS) as f64)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((103, 0)));
    assert_eq!(progress(&pool, b, "fashionista").await.unwrap().0, 1);
}

#[tokio::test]
async fn client_event_values_are_capped_and_receivers_must_be_wallets() {
    let Some(pool) = private_pool("badges_caps").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let a = a.as_str();
    let t = now();
    for (sub_type, metadata) in [
        ("walked-distance", json!({"stepCount": 10_000_000})),
        ("walked-distance", json!({"stepCount": "2500"})),
        ("vertical-height-reached", json!({"height": 1e9})),
        (
            "passport-opened",
            json!({"passport": {"receiver": "not-a-wallet"}}),
        ),
        (
            "passport-opened",
            json!({"passport": {"receiver": format!("0x{}", "f".repeat(32 * 1024))}}),
        ),
    ] {
        client_event(&pool, a, sub_type, None, t, metadata).await;
    }
    assert_eq!(drain_client_events(&p).await, 5);
    assert_eq!(
        progress(&pool, a, "walkabout_wanderer").await.unwrap().0,
        client_events::MAX_STEPS_PER_EVENT as i32 + 2_500
    );
    assert_eq!(progress(&pool, a, "vertical_voyager").await, None);
    assert_eq!(progress(&pool, a, "social_butterfly").await, None);

    client_event(
        &pool,
        a,
        "vertical-height-reached",
        None,
        t,
        json!({"height": client_events::MAX_HEIGHT}),
    )
    .await;
    drain_client_events(&p).await;
    assert!(progress(&pool, a, "vertical_voyager").await.unwrap().2);
}

#[tokio::test]
async fn a_client_event_achieves_one_tier_as_upstreams_find() {
    let Some(pool) = private_pool("badges_one_tier").await else {
        return;
    };
    let p = pass(&pool);
    client_events::batch(&p).await.unwrap();
    let a = fresh_address();
    let a = a.as_str();
    // imported steps past the starter and bronze targets, no tier held yet
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, progress) \
         VALUES ($1, 'walkabout_wanderer', 39999, '{\"steps\": 39999}')",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    let walk = |n: i64| {
        client_event(
            &pool,
            a,
            "walked-distance",
            None,
            now(),
            json!({"stepCount": n}),
        )
    };
    walk(1).await;
    drain_client_events(&p).await;
    assert_eq!(
        tiers(&pool, a, "walkabout_wanderer").await,
        ["walkabout-wanderer-starter"]
    );
    assert_eq!(granted(&pool, a).await, ["Walkabout Wanderer Starter"]);
    walk(1).await;
    drain_client_events(&p).await;
    assert_eq!(
        tiers(&pool, a, "walkabout_wanderer").await,
        ["walkabout-wanderer-starter", "walkabout-wanderer-bronze"]
    );
    assert_eq!(
        progress(&pool, a, "walkabout_wanderer").await.unwrap().0,
        40001
    );
}

#[tokio::test]
async fn a_referral_recount_never_lowers_imported_steps() {
    let Some(pool) = private_pool("badges_referral_steps").await else {
        return;
    };
    let p = pass(&pool);
    let referrer = fresh_address();
    let r = referrer.as_str();
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, progress) \
         VALUES ($1, 'referral', 9, '{\"steps\": 9}')",
    )
    .bind(r)
    .execute(&pool)
    .await
    .unwrap();
    for _ in 0..5 {
        sqlx::query("INSERT INTO social.referral_progress (invited_user, referrer, status, tier_granted) VALUES ($1, $2, 'tier_granted', true)")
            .bind(fresh_address().as_str())
            .bind(r)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(
        recount::run_one(&p, Recount::Referrals).await.unwrap(),
        0,
        "not behind"
    );
    assert_eq!(progress(&pool, r, "referral").await.unwrap().0, 9);
    assert!(tiers(&pool, r, "referral").await.is_empty());
}

/// Once the collections index owns Polygon, a recount reads the catalogue
/// only while the index's descriptive verdict holds: a rewind stops it,
/// though the mirrors' passes a takeover leaves are recorded.
#[tokio::test]
async fn a_recount_follows_the_index_on_an_owned_polygon() {
    let Some(pool) = private_pool("badges_recount_owned").await else {
        return;
    };
    use crate::chain_index::catalogue::owning;
    let p = pass(&pool);
    let creator = fresh_address();
    let c = contract();
    item(&pool, &c, 0, "wearable_v2", creator.as_str()).await;
    mirror_ready(&pool, "items").await;
    mirror_ready(&pool, "collections").await;
    owning::own(&pool, "matic", 137, 100, 60).await;
    owning::rewind(&pool, "matic").await;
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        0,
        "the index refuses"
    );
    assert_eq!(
        progress(&pool, creator.as_str(), "wearable_designer").await,
        None
    );
    owning::own(&pool, "matic", 137, 100, 2 * 3600).await;
    assert_eq!(
        recount::run_one(&p, Recount::WearableDesigner)
            .await
            .unwrap(),
        1,
        "an old publication still describes"
    );
    assert_eq!(
        progress(&pool, creator.as_str(), "wearable_designer")
            .await
            .unwrap()
            .0,
        1
    );
}

/// Once the collections index owns Polygon, a sale waits until the index's
/// publication covers its block, whether or not its item has a row (a row
/// read before then may be a rewound branch's), and however long the index
/// refuses: a day-old sale is awarded once covered.
#[tokio::test]
async fn on_an_owned_polygon_a_sale_waits_for_the_publication_over_its_block() {
    let Some(pool) = private_pool("badges_sales_owned").await else {
        return;
    };
    use crate::chain_index::catalogue::owning;
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    let creator = fresh_address();
    let (buyer, late) = (fresh_address(), fresh_address());
    let sale = |block: i64, at: i64, by: String, tx: String| {
        let pool = pool.clone();
        let c = c.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, buyer, tx_hash, price) \
                 VALUES ('matic', $1, 0, $2, 'mint', $3, $3, 1, 2, $4, $5, 1)",
            )
            .bind(block)
            .bind(at)
            .bind(&c)
            .bind(by)
            .bind(tx)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    item(&pool, &c, 2, "wearable_v2", creator.as_str()).await;
    mirror_ready(&pool, "items").await;
    let recent = now().and_utc().timestamp() - 60;
    sale(
        101,
        recent,
        buyer.to_string(),
        format!("0x{}", "a".repeat(64)),
    )
    .await;
    chain_ready(&pool, "sales", 101).await;

    owning::own(&pool, "matic", 137, 100, 60).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
    assert_eq!(
        cursor(&pool, Log::Sale.source()).await,
        Some((100, i32::MAX))
    );
    assert_eq!(progress(&pool, buyer.as_str(), "fashionista").await, None);

    owning::own(&pool, "matic", 137, 101, 60).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(
        progress(&pool, buyer.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );

    // A refusal longer than ITEM_HOLD_MAX_SECS gives up nothing: the
    // day-old sale holds until the publication covers it.
    let old = recent - 2 * crate::shared::collections::ITEM_HOLD_MAX_SECS;
    sale(102, old, late.to_string(), format!("0x{}", "b".repeat(64))).await;
    chain_ready(&pool, "sales", 102).await;
    owning::rewind(&pool, "matic").await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(progress(&pool, late.as_str(), "fashionista").await, None);
    owning::own(&pool, "matic", 137, 102, 60).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((102, 0)));
    assert_eq!(
        progress(&pool, late.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
}

/// A CollectionStore mint of `contract`'s item 2 at `block`, `at`, to `buyer`.
async fn mint(pool: &PgPool, contract: &str, block: i64, at: i64, buyer: &str, tx: char) {
    sqlx::query(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, item_id, buyer, tx_hash, price) \
         VALUES ('matic', $1, 0, $2, 'mint', $3, $3, 1, 2, $4, $5, 1)",
    )
    .bind(block)
    .bind(at)
    .bind(contract)
    .bind(buyer)
    .bind(format!("0x{}", tx.to_string().repeat(64)))
    .execute(pool)
    .await
    .unwrap();
}

/// A listing Traded at `block`, `at`: `caller` buys `sent` (the goods) for MANA.
async fn traded(pool: &PgPool, block: i64, at: i64, caller: &str, sent: Value, tx: char) {
    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, hashed_signature, signer, assets, tx_hash) \
         VALUES ('matic', $1, 0, $2, '0xm', 'traded', $3, '0xsig', $4, $5, $6)",
    )
    .bind(block)
    .bind(at)
    .bind(caller)
    .bind(fresh_address().as_str())
    .bind(json!({"sent": sent,
                 "received": [{"assetType": 1, "contractAddress": "0xmana", "value": "5"}]}))
    .bind(format!("0x{}", tx.to_string().repeat(64)))
    .execute(pool)
    .await
    .unwrap();
}

/// A pass walks `indexer`'s Polygon cursor to `block` before it folds and
/// publishes it: the publication stays where it was.
async fn walk_past(pool: &PgPool, indexer: &str, block: i64) {
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = $2, fold_through = $2 \
         WHERE indexer = $1 AND network = 'matic'",
    )
    .bind(indexer)
    .bind(block)
    .execute(pool)
    .await
    .unwrap();
}

/// The sales are read up to the index's publish marker, which a pass walking
/// past it does not withdraw, and no further; a stale publication is not
/// read.
#[tokio::test]
async fn sales_are_read_up_to_the_publication_while_a_pass_walks_past_it() {
    let Some(pool) = private_pool("badges_sales_publish_marker").await else {
        return;
    };
    let p = pass(&pool);
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 2, "wearable_v2", fresh_address().as_str()).await;
    mirror_ready(&pool, "items").await;
    let (first, second, third) = (fresh_address(), fresh_address(), fresh_address());
    let recent = now().and_utc().timestamp() - 60;
    mint(&pool, &c, 101, recent, first.as_str(), 'a').await;
    mint(&pool, &c, 103, recent, second.as_str(), 'b').await;
    chain_ready(&pool, "sales", 101).await;
    walk_past(&pool, "sales", 103).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(
        progress(&pool, first.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );
    assert_eq!(progress(&pool, second.as_str(), "fashionista").await, None);

    chain_ready(&pool, "sales", 103).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(
        progress(&pool, second.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );

    mint(&pool, &c, 104, recent, third.as_str(), 'c').await;
    chain_ready(&pool, "sales", 104).await;
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '31 minutes' \
         WHERE indexer = 'sales' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (0, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((103, 0)));
    assert_eq!(progress(&pool, third.as_str(), "fashionista").await, None);
}

/// On an owned Polygon a sale with a good waits for the publication over its
/// block whether or not its item has a row: a mint of an item without one,
/// and a trade none of whose goods has one (it buys nothing the catalogue
/// describes yet). A trade without goods never waits.
#[tokio::test]
async fn on_an_owned_polygon_a_sale_without_an_item_row_waits_too() {
    let Some(pool) = private_pool("badges_sales_unmirrored").await else {
        return;
    };
    use crate::chain_index::catalogue::owning;
    let p = pass(&pool);
    for (log, indexer) in [(Log::Sale, "sales"), (Log::Trade, "trade_events")] {
        chain_ready(&pool, indexer, 100).await;
        sales::batch(&p, log).await.unwrap();
    }
    let (c, rowless) = (contract(), contract());
    item(&pool, &c, 2, "wearable_v2", fresh_address().as_str()).await;
    let (minter, buyer, other) = (fresh_address(), fresh_address(), fresh_address());
    let recent = now().and_utc().timestamp() - 60;
    mint(&pool, &rowless, 101, recent, minter.as_str(), 'a').await;
    traded(
        &pool,
        101,
        recent,
        buyer.as_str(),
        json!([{"assetType": 4, "contractAddress": rowless, "value": "2"}]),
        'b',
    )
    .await;
    traded(
        &pool,
        102,
        recent,
        other.as_str(),
        json!([{"assetType": 4, "contractAddress": c, "value": "2"}]),
        'c',
    )
    .await;
    chain_ready(&pool, "sales", 101).await;
    chain_ready(&pool, "trade_events", 102).await;

    owning::own(&pool, "matic", 137, 100, 60).await;
    for log in [Log::Sale, Log::Trade] {
        assert_eq!(sales::batch(&p, log).await.unwrap(), (0, false), "{log:?}");
        assert_eq!(cursor(&pool, log.source()).await, Some((100, i32::MAX)));
    }

    owning::own(&pool, "matic", 137, 101, 60).await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(progress(&pool, minter.as_str(), "fashionista").await, None);
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Trade.source()).await, Some((101, 0)));
    assert_eq!(progress(&pool, buyer.as_str(), "fashionista").await, None);

    owning::own(&pool, "matic", 137, 102, 60).await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (1, false));
    assert_eq!(
        progress(&pool, other.as_str(), "fashionista")
            .await
            .unwrap()
            .0,
        1
    );

    traded(
        &pool,
        103,
        recent,
        fresh_address().as_str(),
        json!([{"assetType": 1, "contractAddress": "0xmana", "value": "1"}]),
        'd',
    )
    .await;
    chain_ready(&pool, "trade_events", 103).await;
    owning::rewind(&pool, "matic").await;
    assert_eq!(sales::batch(&p, Log::Trade).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Trade.source()).await, Some((103, 0)));
}

/// With `max_event_age` set, a sale too old for a badge passes at once on an
/// owned Polygon, however the index stands.
#[tokio::test]
async fn on_an_owned_polygon_a_sale_too_old_for_a_badge_never_waits() {
    let Some(pool) = private_pool("badges_sales_owned_too_old").await else {
        return;
    };
    use crate::chain_index::catalogue::owning;
    let mut p = pass(&pool);
    p.settings.max_event_age = Some(std::time::Duration::from_secs(3_600));
    chain_ready(&pool, "sales", 100).await;
    sales::batch(&p, Log::Sale).await.unwrap();
    let c = contract();
    item(&pool, &c, 2, "wearable_v2", fresh_address().as_str()).await;
    let buyer = fresh_address();
    mint(
        &pool,
        &c,
        101,
        now().and_utc().timestamp() - 7_200,
        buyer.as_str(),
        'a',
    )
    .await;
    chain_ready(&pool, "sales", 101).await;
    owning::own(&pool, "matic", 137, 100, 60).await;
    owning::rewind(&pool, "matic").await;
    assert_eq!(sales::batch(&p, Log::Sale).await.unwrap(), (1, false));
    assert_eq!(cursor(&pool, Log::Sale.source()).await, Some((101, 0)));
    assert_eq!(progress(&pool, buyer.as_str(), "fashionista").await, None);
}
