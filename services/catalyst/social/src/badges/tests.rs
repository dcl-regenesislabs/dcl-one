//! The upstream-parity bodies, the progress write path and the admin
//! contracts over the router as `serve` mounts it (nested under `/badges`),
//! on the process's scratch database (`CATALYST_TEST_DATABASE_URL`; skipped
//! without it). The catalog rows come from the schema; every per-user row is
//! scoped by a fresh address (or a captured one only one test uses), and a
//! test that needs to archive or unpublish a badge makes its own, because
//! sibling tests share the catalog.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use chrono::{DateTime, NaiveDateTime};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use super::progress::{Applied, ApplyOptions, TierGrant, apply_progress, apply_progress_granting};
use super::{DEFAULT_ASSET_BASE_URL, Settings, SharedState, State, router};
use crate::identity::Address;
use crate::notifications::errors::ApiError;
use crate::notifications::store::test_support::fresh_address;

const CDN: &str = DEFAULT_ASSET_BASE_URL;

fn naive_ms(ms: i64) -> NaiveDateTime {
    DateTime::from_timestamp_millis(ms).unwrap().naive_utc()
}

async fn state(settings: Settings) -> Option<SharedState> {
    let pool = crate::db::scratch::pool(4).await?;
    Some(Arc::new(State::new(pool, settings)))
}

fn app(state: SharedState) -> Router {
    Router::new().nest("/badges", router(state))
}

async fn send(app: Router, req: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
        .await
        .unwrap();
    let value = if bytes.is_empty()
        || headers
            .get(header::CONTENT_TYPE)
            .is_some_and(|c| c == "image/png")
    {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, headers, value)
}

async fn get(app: Router, uri: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let (status, _, value) = send(app, req).await;
    (status, value)
}

fn assets(dir: &str) -> Value {
    json!({
        "2d": { "normal": format!("{CDN}/{dir}/2d/normal.png") },
        "3d": {
            "normal": format!("{CDN}/{dir}/3d/normal.png"),
            "hrm": format!("{CDN}/{dir}/3d/hrm.png"),
            "basecolor": format!("{CDN}/{dir}/3d/basecolor.png")
        }
    })
}

fn find<'a>(list: &'a Value, id: &str) -> Option<&'a Value> {
    list.as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == json!(id))
}

/// A published single badge of this test's own, so archiving it touches no
/// sibling test; `steps` is its target.
async fn own_badge(pool: &PgPool, steps: i32) -> String {
    let id = format!("own_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO social.badge_definitions \
           (id, name, description, category, is_tier, criteria_steps, assets, published_at) \
         VALUES ($1, 'Own', 'Own badge', 'Socializer', false, $2, \
                 jsonb_build_object('2d', jsonb_build_object('normal', $1 || '/2d/normal.png')), \
                 timezone('UTC', now()))",
    )
    .bind(&id)
    .bind(steps)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// A presence configuration outside any window: the badge is servable and
/// nothing counts toward it.
async fn configure_presence(pool: &PgPool, id: &str) {
    sqlx::query(
        "INSERT INTO social.presence_badges (badge_id, location_kind, world_name, \
           window_start, window_end, mode, required_seconds) \
         VALUES ($1, 'world', 'nowhere.dcl.eth', '2000-01-01', '2000-01-02', 'visit', 0)",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

async fn drop_badge(pool: &PgPool, id: &str) {
    sqlx::query("DELETE FROM social.presence_badges WHERE badge_id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM social.badge_definitions WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn cors_headers_on_get_and_preflight() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let req = Request::builder()
        .method("GET")
        .uri("/badges/categories")
        .header("origin", "https://example.com")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = send(app(state.clone()), req).await;
    assert!(status.is_success());
    assert_eq!(headers.get("access-control-allow-origin").unwrap(), "*");

    let req = Request::builder()
        .method("OPTIONS")
        .uri("/badges/categories")
        .header("origin", "https://example.com")
        .header("access-control-request-method", "GET")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = send(app(state), req).await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "upstream's preflight status"
    );
    assert_eq!(headers.get("access-control-allow-origin").unwrap(), "*");
    assert!(headers.get("access-control-allow-methods").is_some());
    assert_eq!(
        headers.get("access-control-max-age").unwrap(),
        "86400",
        "upstream's maxAge"
    );
}

#[tokio::test]
async fn the_schema_seeds_upstreams_catalog() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool();
    let (badges, tiered, single_with_target, published): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE is_tier), \
                count(*) FILTER (WHERE NOT is_tier AND criteria_steps > 0), \
                count(*) FILTER (WHERE published_at = '2026-10-07 00:00:00' AND archived_at IS NULL) \
         FROM social.badge_definitions WHERE created_at < '2026-10-08'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let tiers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.badge_tiers t JOIN social.badge_definitions d ON d.id = t.badge_id \
         WHERE d.created_at < '2026-10-08'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        (badges, tiered, single_with_target, published),
        (34, 10, 24, 34)
    );
    assert_eq!(tiers + single_with_target, 84, "upstream's 84 tiers");
    let order: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM social.badge_definitions WHERE created_at < '2026-10-08' ORDER BY created_at, id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(order.first().map(String::as_str), Some("dclcitizen"));
    assert_eq!(order[7], "open_for_business");
    assert_eq!(order.last().map(String::as_str), Some("halloweeks_2026"));
    for gone in ["decentraland_citizen", "walkabout"] {
        assert!(!order.iter().any(|id| id == gone), "{gone}");
    }
}

#[tokio::test]
async fn categories_status_and_catalog_routes() {
    let Some(state) = state(Settings {
        commit_hash: Some("abc123".into()),
        ..Settings::default()
    })
    .await
    else {
        return;
    };
    let (status, body) = get(app(state.clone()), "/badges/categories").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "data": { "categories": ["Explorer", "Collector", "Creator", "Socializer", "Builder"] } })
    );

    let (status, body) = get(app(state.clone()), "/badges/status").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["commitHash"], "abc123");
    assert!(body["data"]["currentTime"].is_i64());
    assert!(body["data"]["version"].is_string());

    let (status, body) = get(app(state.clone()), "/badges/badges").await;
    assert_eq!(status, StatusCode::OK);
    let list = &body["data"];
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(&ids[..3], ["dclcitizen", "epic_ensemble", "regally_rare"]);
    assert_eq!(
        find(list, "open_for_business").unwrap(),
        &json!({
            "id": "open_for_business",
            "name": "Open for Business",
            "category": "Creator",
            "description": "Complete Store Information and submit at least 1 collection",
            "criteria": { "steps": 2 },
            "assets": assets("open_for_business"),
            "archived": false
        })
    );
    let traveler = find(list, "traveler").unwrap();
    assert!(traveler.get("criteria").is_none() && traveler.get("assets").is_none());
    assert_eq!(traveler["tiers"].as_array().unwrap().len(), 6);
    assert_eq!(
        traveler["tiers"][1],
        json!({
            "tierId": "traveler-bronze",
            "tierName": "Bronze",
            "description": "50 Genesis City scenes explored (for at least 1 min)",
            "criteria": { "steps": 50 },
            "assets": assets("traveler/bronze")
        })
    );

    let (status, body) = get(app(state.clone()), "/badges/badges/traveler").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&body["data"]["badge"], traveler);
    let (status, body) = get(app(state.clone()), "/badges/badges/traveler/tiers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["tiers"], traveler["tiers"]);
    for missing in [
        "/badges/badges/doesnotexist",
        "/badges/badges/doesnotexist/tiers",
        "/badges/badges/walkabout",
    ] {
        let (status, body) = get(app(state.clone()), missing).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        assert_eq!(body, json!({ "error": "Badge not found" }), "{missing}");
    }
}

fn capture(name: &str) -> Value {
    let path = format!(
        "{}/services/catalyst/tests/fixtures/conformance/social/badges/{name}.json",
        env!("DCL_ONE_ROOT")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Writes the rows a captured `/users/{a}/badges` answer implies, so the
/// replay compares the whole body.
async fn seed_capture(pool: &PgPool, address: &str, achieved: &Value) {
    for table in ["user_achieved_tiers", "user_badge_progress"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM social.{table} WHERE address = $1"
        )))
        .bind(address)
        .execute(pool)
        .await
        .unwrap();
    }
    for badge in achieved.as_array().unwrap() {
        let completed = badge["completedAt"]
            .as_str()
            .map(|ms| naive_ms(ms.parse().unwrap()));
        sqlx::query(
            "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, completed_at) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(address)
        .bind(badge["id"].as_str().unwrap())
        .bind(badge["progress"]["stepsDone"].as_i64().unwrap() as i32)
        .bind(completed)
        .execute(pool)
        .await
        .unwrap();
        for tier in badge["progress"]["achievedTiers"]
            .as_array()
            .into_iter()
            .flatten()
        {
            sqlx::query(
                "INSERT INTO social.user_achieved_tiers (address, badge_id, tier_id, completed_at) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(address)
            .bind(badge["id"].as_str().unwrap())
            .bind(tier["tierId"].as_str().unwrap())
            .bind(naive_ms(tier["completedAt"].as_i64().unwrap()))
            .execute(pool)
            .await
            .unwrap();
        }
    }
}

#[tokio::test]
async fn the_production_captures_replay_exactly() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    for name in ["user-badges", "user-badges-second-address"] {
        let fixture = capture(name);
        let path = fixture["request"]["path"].as_str().unwrap();
        let address = path.split('/').nth(2).unwrap();
        let expected = &fixture["response"]["body_json"];
        seed_capture(state.badges.pool(), address, &expected["data"]["achieved"]).await;
        let (status, body) = get(app(state.clone()), &format!("/badges{path}")).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_eq!(&body, expected, "{name}");
    }
    for name in [
        "user-preview",
        "user-badges-unknown-address",
        "user-badges-bad-address",
        "user-preview-unknown-address",
        "categories",
        "badge-tiers",
    ] {
        let fixture = capture(name);
        let path = fixture["request"]["path"].as_str().unwrap();
        let (status, body) = get(app(state.clone()), &format!("/badges{path}")).await;
        assert_eq!(
            status.as_u16() as u64,
            fixture["response"]["status"].as_u64().unwrap(),
            "{name}"
        );
        assert_eq!(&body, &fixture["response"]["body_json"], "{name}");
    }
}

#[tokio::test]
async fn user_badges_shapes_and_include_not_achieved_is_exact() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool();
    let addr = fresh_address();
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done) VALUES ($1, 'open_for_business', 1)",
    )
    .bind(&addr)
    .execute(pool)
    .await
    .unwrap();
    for flag in ["TRUE", "1", "yes"] {
        let (_, body) = get(
            app(state.clone()),
            &format!("/badges/users/{addr}/badges?includeNotAchieved={flag}"),
        )
        .await;
        assert_eq!(body["data"]["notAchieved"], json!([]), "{flag}");
    }
    let (_, body) = get(
        app(state.clone()),
        &format!(
            "/badges/users/{}/badges?includeNotAchieved=true",
            addr.checksummed()
        ),
    )
    .await;
    let not_achieved = &body["data"]["notAchieved"];
    assert_eq!(body["data"]["achieved"], json!([]));
    assert_eq!(
        find(not_achieved, "open_for_business").unwrap(),
        &json!({
            "id": "open_for_business",
            "name": "Open for Business",
            "description": "Complete Store Information and submit at least 1 collection",
            "category": "Creator",
            "isTier": false,
            "completedAt": null,
            "assets": assets("open_for_business"),
            "progress": { "stepsDone": 1, "nextStepsTarget": 2, "totalStepsTarget": 2 }
        }),
        "a single badge's partial progress and real target"
    );
    let emotionista = find(not_achieved, "emotionista").unwrap();
    assert_eq!(emotionista["assets"], assets("emotionista/starter"));
    assert_eq!(
        emotionista["progress"],
        json!({ "stepsDone": 0, "nextStepsTarget": 1, "totalStepsTarget": 300 })
    );
    let ids: Vec<&str> = not_achieved
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["id"].as_str().unwrap())
        .collect();
    assert_eq!(&ids[..2], ["dclcitizen", "epic_ensemble"], "catalog order");
}

async fn audit(pool: &PgPool, addr: &Address) -> Vec<(String, String, Option<String>, String)> {
    sqlx::query_as("SELECT action, badge_id, tier_id, actor FROM social.badge_admin_audit WHERE address = $1 ORDER BY id")
        .bind(addr)
        .fetch_all(pool)
        .await
        .unwrap()
}

type ProgressTuple = (
    i32,
    Option<NaiveDateTime>,
    Option<String>,
    Option<String>,
    Value,
);

async fn progress(pool: &PgPool, addr: &Address, badge_id: &str) -> Option<ProgressTuple> {
    sqlx::query_as(
        "SELECT steps_done, completed_at, last_completed_tier_id, granted_by, progress \
         FROM social.user_badge_progress WHERE address = $1 AND badge_id = $2",
    )
    .bind(addr)
    .bind(badge_id)
    .fetch_optional(pool)
    .await
    .unwrap()
}

async fn achieved(pool: &PgPool, addr: &Address, badge_id: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT a.tier_id FROM social.user_achieved_tiers a \
         JOIN social.badge_tiers t ON t.badge_id = a.badge_id AND t.tier_id = a.tier_id \
         WHERE a.address = $1 AND a.badge_id = $2 ORDER BY t.ordinal",
    )
    .bind(addr)
    .bind(badge_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn badge_notifications(pool: &PgPool, addr: &Address) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT metadata FROM social.notifications WHERE address = $1 AND type = 'badge_granted' \
         ORDER BY metadata->>'id', metadata->>'description'",
    )
    .bind(addr)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn status_of(err: &ApiError) -> u16 {
    match err {
        ApiError::Http { status, .. } => *status,
        other => panic!("unexpected error variant: {other:?}"),
    }
}

#[tokio::test]
async fn unknown_or_unpublished_badge_is_false_and_writes_nothing() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let addr = fresh_address();
    for id in ["doesnotexist", "walkabout"] {
        assert!(
            !state
                .badges
                .grant_badge(&addr, id, None, "t")
                .await
                .unwrap(),
            "{id}"
        );
    }
    assert!(
        !state
            .badges
            .revoke_badge(&addr, "doesnotexist", "t")
            .await
            .unwrap()
    );
    assert!(audit(state.badges.pool(), &addr).await.is_empty());
}

#[tokio::test]
async fn a_tiered_grant_earns_every_tier_up_to_the_requested_one() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let (pool, addr) = (state.badges.pool().clone(), fresh_address());

    let err = state
        .badges
        .grant_badge(&addr, "emotionista", None, "t")
        .await
        .unwrap_err();
    assert_eq!(status_of(&err), 400, "a tiered grant names its tier");
    let err = state
        .badges
        .grant_badge(&addr, "emotionista", Some("emotionista-mythic"), "t")
        .await
        .unwrap_err();
    assert_eq!(status_of(&err), 404);
    assert!(progress(&pool, &addr, "emotionista").await.is_none());

    assert!(
        state
            .badges
            .grant_badge(&addr, "emotionista", Some("emotionista-silver"), "t")
            .await
            .unwrap()
    );
    let p = progress(&pool, &addr, "emotionista").await.unwrap();
    assert_eq!(
        (p.0, p.1, p.2.as_deref(), p.3.as_deref()),
        (25, None, Some("emotionista-silver"), Some("t"))
    );
    assert_eq!(p.4, json!({ "steps": 25 }));
    assert_eq!(
        achieved(&pool, &addr, "emotionista").await,
        [
            "emotionista-starter",
            "emotionista-bronze",
            "emotionista-silver"
        ]
    );
    let (ach, _) = state
        .badges
        .user_badges(addr.as_str(), false)
        .await
        .unwrap();
    let emotionista = ach.iter().find(|b| b.id == "emotionista").unwrap();
    assert_eq!(
        emotionista.completed_at, None,
        "silver is not the last tier"
    );
    assert_eq!(emotionista.progress.next_steps_target, Some(50));
    assert_eq!(emotionista.assets, Some(assets("emotionista/silver")));

    state
        .badges
        .grant_badge(&addr, "emotionista", Some("emotionista-diamond"), "t2")
        .await
        .unwrap();
    let p = progress(&pool, &addr, "emotionista").await.unwrap();
    assert_eq!((p.0, p.2.as_deref()), (300, Some("emotionista-diamond")));
    assert!(p.1.is_some(), "the last tier completes the badge");
    assert_eq!(achieved(&pool, &addr, "emotionista").await.len(), 6);

    let notes = badge_notifications(&pool, &addr).await;
    assert_eq!(notes.len(), 6, "one per tier, never twice");
    assert!(notes.contains(&json!({
        "id": "emotionista",
        "title": "New Badge Unlocked!",
        "description": "Emotionista Silver",
        "image": format!("{CDN}/emotionista/silver/2d/normal.png"),
    })));
    assert_eq!(
        audit(&pool, &addr)
            .await
            .iter()
            .map(|r| r.2.clone())
            .collect::<Vec<_>>(),
        [
            Some("emotionista-silver".into()),
            Some("emotionista-diamond".into())
        ],
        "refused grants leave no audit row"
    );
}

#[tokio::test]
async fn a_single_grant_reaches_the_target_and_is_idempotent() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let (pool, addr) = (state.badges.pool().clone(), fresh_address());
    let err = state
        .badges
        .grant_badge(&addr, "open_for_business", Some("bogus"), "t")
        .await
        .unwrap_err();
    assert_eq!(status_of(&err), 400, "a single badge takes no tierId");
    assert!(progress(&pool, &addr, "open_for_business").await.is_none());
    for actor in ["first", "again"] {
        assert!(
            state
                .badges
                .grant_badge(&addr, "open_for_business", None, actor)
                .await
                .unwrap()
        );
    }
    let p = progress(&pool, &addr, "open_for_business").await.unwrap();
    assert_eq!((p.0, p.2, p.3.as_deref()), (2, None, Some("again")));
    assert!(p.1.is_some());
    assert!(achieved(&pool, &addr, "open_for_business").await.is_empty());
    assert_eq!(
        badge_notifications(&pool, &addr).await,
        vec![json!({
            "id": "open_for_business",
            "title": "New Badge Unlocked!",
            "description": "Open for Business",
            "image": format!("{CDN}/open_for_business/2d/normal.png"),
        })]
    );
    assert_eq!(audit(&pool, &addr).await.len(), 2);
}

#[tokio::test]
async fn apply_progress_keeps_the_document_and_only_awards_awardable_badges() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let addr = fresh_address();
    let badge = own_badge(&pool, 2).await;
    let at = naive_ms(1_790_000_000_000);
    let quiet = ApplyOptions {
        at,
        notify: None,
        granted_by: None,
    };
    let visit = |profile: &'static str| {
        move |p: &mut super::Progress| {
            let seen = p.state.entry("profiles_visited").or_insert(json!([]));
            let list = seen.as_array_mut().unwrap();
            if !list.contains(&json!(profile)) {
                list.push(json!(profile));
            }
            p.steps = list.len() as i32;
        }
    };

    let mut tx = pool.begin().await.unwrap();
    let first = apply_progress(&mut tx, &addr, &badge, &quiet, visit("a"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let Applied::Written(change) = first else {
        panic!("{first:?}")
    };
    assert_eq!(
        (change.steps_before, change.steps, change.completed),
        (0, 1, false)
    );

    let mut tx = pool.begin().await.unwrap();
    let again = apply_progress(&mut tx, &addr, &badge, &quiet, visit("a"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        again,
        Applied::Unchanged,
        "a repeated event is deduplicated"
    );

    let mut tx = pool.begin().await.unwrap();
    let done = apply_progress(&mut tx, &addr, &badge, &quiet, visit("b"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(done, Applied::Written(ref c) if c.completed && c.notified == 0));
    let p = progress(&pool, &addr, &badge).await.unwrap();
    assert_eq!((p.0, p.1), (2, Some(at)));
    assert_eq!(p.4, json!({ "steps": 2, "profiles_visited": ["a", "b"] }));
    assert!(
        badge_notifications(&pool, &addr).await.is_empty(),
        "suppressed"
    );

    // archived: no award, still listed for its earner with nothing left to reach
    sqlx::query(
        "UPDATE social.badge_definitions SET archived_at = timezone('UTC', now()) WHERE id = $1",
    )
    .bind(&badge)
    .execute(&pool)
    .await
    .unwrap();
    let other = fresh_address();
    let mut tx = pool.begin().await.unwrap();
    let refused = apply_progress(&mut tx, &other, &badge, &quiet, visit("a"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(refused, Applied::NotAwardable);
    assert!(progress(&pool, &other, &badge).await.is_none());
    let err = state
        .badges
        .grant_badge(&other, &badge, None, "t")
        .await
        .unwrap_err();
    assert_eq!(status_of(&err), 400, "an archived badge is not granted");

    let (_, body) = get(app(state.clone()), "/badges/badges").await;
    assert_eq!(
        find(&body["data"], &badge).unwrap()["archived"],
        json!(true)
    );
    let (_, body) = get(
        app(state.clone()),
        &format!("/badges/users/{addr}/badges?includeNotAchieved=true"),
    )
    .await;
    let earned = find(&body["data"]["achieved"], &badge).unwrap();
    assert_eq!(earned["progress"]["nextStepsTarget"], Value::Null);
    let (_, body) = get(
        app(state.clone()),
        &format!("/badges/users/{other}/badges?includeNotAchieved=true"),
    )
    .await;
    assert!(find(&body["data"]["notAchieved"], &badge).is_none());

    // unpublished: invisible and not awardable
    sqlx::query(
        "UPDATE social.badge_definitions SET archived_at = NULL, published_at = NULL WHERE id = $1",
    )
    .bind(&badge)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let refused = apply_progress(&mut tx, &other, &badge, &quiet, visit("a"))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(refused, Applied::NotAwardable);
    state.badges.invalidate_catalog();
    let (status, _) = get(app(state.clone()), &format!("/badges/badges/{badge}")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    drop_badge(&pool, &badge).await;
}

#[tokio::test]
async fn a_grant_waiting_on_an_archive_sees_it_archived() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let (badge, addr) = (own_badge(&pool, 1).await, fresh_address());
    let mut archive = pool.begin().await.unwrap();
    let archiver: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *archive)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE social.badge_definitions SET archived_at = timezone('UTC', now()) WHERE id = $1",
    )
    .bind(&badge)
    .execute(&mut *archive)
    .await
    .unwrap();
    let grant = tokio::spawn({
        let (state, badge, addr) = (state.clone(), badge.clone(), addr.clone());
        async move { state.badges.grant_badge(&addr, &badge, None, "t").await }
    });
    // the grant blocks on the uncommitted archive before it reads the definition
    while !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))",
    )
    .bind(archiver)
    .fetch_one(&pool)
    .await
    .unwrap()
    {
        tokio::task::yield_now().await;
    }
    archive.commit().await.unwrap();
    let err = grant.await.unwrap().unwrap_err();
    assert_eq!(status_of(&err), 400, "archived, not \"no badge found\"");
    assert!(progress(&pool, &addr, &badge).await.is_none());
    assert!(audit(&pool, &addr).await.is_empty());
    drop_badge(&pool, &badge).await;
}

#[tokio::test]
async fn the_preview_has_a_row_per_tier_and_pages() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let (pool, addr) = (state.badges.pool().clone(), fresh_address());
    let rows = [
        ("traveler", "traveler-starter", 1_000),
        ("traveler", "traveler-bronze", 2_000),
        ("emotionista", "emotionista-starter", 3_000),
    ];
    for (badge, tier, ms) in rows {
        sqlx::query(
            "INSERT INTO social.user_achieved_tiers (address, badge_id, tier_id, completed_at) VALUES ($1, $2, $3, $4)",
        )
        .bind(&addr)
        .bind(badge)
        .bind(tier)
        .bind(naive_ms(1_780_000_000_000 + ms))
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO social.user_badge_progress (address, badge_id, steps_done, completed_at) VALUES \
         ($1, 'traveler', 50, NULL), ($1, 'emotionista', 1, NULL), ($1, 'dclcitizen', 1, $2)",
    )
    .bind(&addr)
    .bind(naive_ms(1_780_000_004_000))
    .execute(&pool)
    .await
    .unwrap();
    let (_, body) = get(app(state.clone()), &format!("/badges/users/{addr}/preview")).await;
    assert_eq!(
        body,
        json!({ "data": { "latestAchievedBadges": [
            { "id": "dclcitizen", "name": "Decentraland Citizen", "image": format!("{CDN}/dclcitizen/2d/normal.png") },
            { "id": "emotionista", "name": "Emotionista", "tierName": "Starter", "image": format!("{CDN}/emotionista/starter/2d/normal.png") },
            { "id": "traveler", "name": "Traveler", "tierName": "Bronze", "image": format!("{CDN}/traveler/bronze/2d/normal.png") },
            { "id": "traveler", "name": "Traveler", "tierName": "Starter", "image": format!("{CDN}/traveler/starter/2d/normal.png") },
        ] } })
    );
    let (_, body) = get(
        app(state.clone()),
        &format!("/badges/users/{addr}/preview?limit=2&offset=1"),
    )
    .await;
    let names: Vec<_> = body["data"]["latestAchievedBadges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["id"].as_str().unwrap(), b["tierName"].as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("emotionista", Some("Starter")),
            ("traveler", Some("Bronze"))
        ]
    );
}

#[tokio::test]
async fn the_asset_base_resolves_relative_and_legacy_paths() {
    let base = "https://node.example/badges/assets";
    let Some(state) = state(Settings {
        public_asset_base_url: format!("{base}/"),
        ..Settings::default()
    })
    .await
    else {
        return;
    };
    let pool = state.badges.pool().clone();
    let badge = own_badge(&pool, 1).await;
    sqlx::query(
        "UPDATE social.badge_definitions SET assets = jsonb_build_object('2d', jsonb_build_object('normal', \
         'https://badges.decentraland.org/assets/' || id || '/2d/normal.png')) WHERE id = $1",
    )
    .bind(&badge)
    .execute(&pool)
    .await
    .unwrap();
    let (_, body) = get(app(state.clone()), "/badges/badges").await;
    assert_eq!(
        find(&body["data"], "dclcitizen").unwrap()["assets"]["3d"]["basecolor"],
        json!(format!("{base}/dclcitizen/3d/basecolor.png"))
    );
    assert_eq!(
        find(&body["data"], &badge).unwrap()["assets"],
        json!({ "2d": { "normal": format!("{base}/{badge}/2d/normal.png") } })
    );
    drop_badge(&pool, &badge).await;
}

#[tokio::test]
async fn revoke_clears_both_tables_and_audits_once() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let (pool, addr) = (state.badges.pool().clone(), fresh_address());
    state
        .badges
        .grant_badge(&addr, "traveler", Some("traveler-bronze"), "t")
        .await
        .unwrap();
    state
        .badges
        .grant_badge(&addr, "open_for_business", None, "t")
        .await
        .unwrap();
    assert!(
        state
            .badges
            .revoke_badge(&addr, "traveler", "mod")
            .await
            .unwrap()
    );
    assert!(achieved(&pool, &addr, "traveler").await.is_empty());
    assert!(progress(&pool, &addr, "traveler").await.is_none());
    assert!(progress(&pool, &addr, "open_for_business").await.is_some());
    assert!(
        state
            .badges
            .revoke_badge(&addr, "traveler", "mod")
            .await
            .unwrap(),
        "known badge with nothing to delete still reports true"
    );
    let rows = audit(&pool, &addr).await;
    assert_eq!(rows.len(), 4);
    assert_eq!(
        (
            rows[2].0.as_str(),
            rows[2].1.as_str(),
            rows[2].2.as_deref(),
            rows[2].3.as_str()
        ),
        ("revoke", "traveler", None, "mod")
    );
}

#[tokio::test]
async fn the_admin_routes_are_bearer_gated() {
    let Some(unset) = state(Settings::default()).await else {
        return;
    };
    let addr = fresh_address();
    let path = |badge: &str| format!("/badges/users/{}/badges/{badge}", addr.checksummed());
    let request = |method: &str, uri: &str, authorization: Option<&str>, body: Option<Value>| {
        let mut req = Request::builder().method(method).uri(uri);
        if let Some(a) = authorization {
            req = req.header(header::AUTHORIZATION, a);
        }
        match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string()))
                .unwrap(),
            None => req.body(Body::empty()).unwrap(),
        }
    };
    for method in ["POST", "GET"] {
        let (status, _, body) = send(
            app(unset.clone()),
            request(
                method,
                &path("open_for_business"),
                Some("Bearer anything"),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}");
        assert_eq!(
            body,
            json!({"error": "Not Authorized", "message": "Invalid authorization header"})
        );
    }

    let state = state(Settings {
        admin_token: Some("s3cret".into()),
        ..Settings::default()
    })
    .await
    .unwrap();
    for (presented, message) in [
        (None, "Authorization header is missing"),
        (Some("Basic s3cret"), "Authorization header is missing"),
        (Some("Bearer wrong"), "Invalid authorization header"),
    ] {
        let (status, _, body) = send(
            app(state.clone()),
            request("DELETE", &path("open_for_business"), presented, None),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body, json!({"error": "Not Authorized", "message": message}));
    }
    let bearer = Some("Bearer s3cret");
    let (status, _, body) = send(
        app(state.clone()),
        request("GET", &path("open_for_business"), bearer, None),
    )
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::NOT_FOUND,
            json!({ "error": "Not Found", "message": "User progress not found for this badge" })
        )
    );
    let (status, _, body) = send(
        app(state.clone()),
        request("GET", &path("nope"), bearer, None),
    )
    .await;
    assert_eq!(
        (status, body),
        (
            StatusCode::NOT_FOUND,
            json!({ "error": "Not Found", "message": "Badge does not exists" })
        )
    );

    let (status, _, body) = send(
        app(state.clone()),
        request(
            "POST",
            &path("open_for_business"),
            bearer,
            Some(json!({ "tierId": " " })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "data": { "granted": true, "address": addr.as_str(), "badgeId": "open_for_business", "tierId": null } })
    );
    assert_eq!(
        audit(state.badges.pool(), &addr).await[0].3,
        "service-token:CATALYRST_BADGES_ADMIN_TOKEN"
    );
    state
        .badges
        .grant_badge(&addr, "traveler", Some("traveler-starter"), "t")
        .await
        .unwrap();
    for (badge, achieved_tiers) in [
        ("open_for_business", Value::Null),
        ("traveler", json!(["traveler-starter"])),
    ] {
        let (status, _, body) = send(
            app(state.clone()),
            request("GET", &path(badge), bearer, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let row = &body["data"];
        assert_eq!(row["badge_id"], json!(badge));
        assert_eq!(row["user_address"], json!(addr.as_str()));
        assert!(row["completed_at"].is_string() || badge == "traveler");
        assert!(row["updated_at"].is_string());
        assert_eq!(
            row["achieved_tiers"]
                .as_array()
                .map(|a| a.iter().map(|t| t["tier_id"].clone()).collect::<Vec<_>>()),
            achieved_tiers.as_array().cloned()
        );
    }
    let (_, _, body) = send(
        app(state.clone()),
        request("GET", &path("open_for_business"), bearer, None),
    )
    .await;
    assert_eq!(body["data"]["progress"], json!({ "steps": 2 }));

    let (status, _, body) = send(
        app(state.clone()),
        request("DELETE", &path("open_for_business"), bearer, None),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({ "data": { "revoked": true, "address": addr.as_str(), "badgeId": "open_for_business" } })
    );
    let (status, _, body) = send(
        app(state.clone()),
        request(
            "POST",
            "/badges/users/not-an-address/badges/open_for_business",
            bearer,
            None,
        ),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid address"))
    );
    let (status, _, body) = send(
        app(state),
        request("POST", &path("doesnotexist"), bearer, None),
    )
    .await;
    assert_eq!(
        (status, body["error"].as_str()),
        (
            StatusCode::NOT_FOUND,
            Some("no badge found with id: doesnotexist")
        )
    );
}

#[tokio::test]
async fn the_assets_route_serves_the_mirror_directory() {
    let dir =
        std::env::temp_dir().join(format!("catalyst-badges-route-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(dir.join("dclcitizen/2d")).unwrap();
    std::fs::write(dir.join("dclcitizen/2d/normal.png"), b"png").unwrap();
    let Some(state) = state(Settings {
        assets_dir: Some(dir.clone()),
        ..Settings::default()
    })
    .await
    else {
        return;
    };
    let req = |uri: &str| Request::builder().uri(uri).body(Body::empty()).unwrap();
    let (status, headers, _) = send(
        app(state.clone()),
        req("/badges/assets/dclcitizen/2d/normal.png"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    let (status, _, _) = send(app(state), req("/badges/assets/dclcitizen/3d/normal.png")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let _ = std::fs::remove_dir_all(&dir);
}

fn admin_request(
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> Request<Body> {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    }
}

async fn admin_state() -> Option<SharedState> {
    state(Settings {
        admin_token: Some("s3cret".into()),
        ..Settings::default()
    })
    .await
}

async fn catalog_audit(pool: &PgPool, badge_id: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT action FROM social.badge_catalog_audit WHERE badge_id = $1 ORDER BY id",
    )
    .bind(badge_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn tier(id: &str, slot: &str, name: &str, steps: i32) -> Value {
    json!({
        "tierId": format!("{}-{slot}", id.replace('_', "-")),
        "tierName": name,
        "description": format!("{steps} done"),
        "criteria": { "steps": steps }
    })
}

#[tokio::test]
async fn the_catalog_routes_are_bearer_gated_and_validate() {
    let Some(unset) = state(Settings::default()).await else {
        return;
    };
    let id = format!("adm_{}", Uuid::new_v4().simple());
    let uri = format!("/badges/badges/{id}");
    let body =
        json!({"name": "N", "description": "D", "category": "Builder", "criteria": {"steps": 1}});
    for method in ["PUT", "PATCH"] {
        let (status, _, _) = send(
            app(unset.clone()),
            admin_request(method, &uri, Some("anything"), Some(body.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method}");
    }
    let state = admin_state().await.unwrap();
    for bearer in [None, Some("wrong")] {
        let (status, _, _) = send(
            app(state.clone()),
            admin_request("PUT", &uri, bearer, Some(body.clone())),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let pool = state.badges.pool();
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM social.badge_definitions WHERE id = $1)")
            .bind(&id)
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!exists, "a refused bearer writes nothing");

    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PUT",
            &uri,
            Some("s3cret"),
            Some(json!({"name": "N", "description": "D", "category": "Gamer", "criteria": {"steps": 0}})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let message = resp["error"].as_str().unwrap();
    assert!(message.contains("category must be one of"), "{message}");
    assert!(
        message.contains("criteria.steps must be a positive integer"),
        "{message}"
    );
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request("PUT", &uri, Some("s3cret"), Some(json!({"name": "N"}))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(resp["error"].as_str().unwrap().starts_with("invalid body:"));
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request("PATCH", &uri, Some("s3cret"), Some(json!({}))),
    )
    .await;
    assert_eq!(
        (status, resp["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("the body sets published, archived or both")
        )
    );
    let (status, _, _) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"published": true})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(catalog_audit(pool, &id).await.is_empty());
}

#[tokio::test]
async fn a_single_badge_is_created_unpublished_then_published_and_awarded() {
    let Some(state) = admin_state().await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = format!("adm_{}", Uuid::new_v4().simple());
    let uri = format!("/badges/badges/{id}");
    let body = json!({
        "id": id, "name": "Fright Night 2026", "description": "Jumped in",
        "category": "Socializer", "criteria": { "steps": 1 }
    });
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request("PUT", &uri, Some("s3cret"), Some(body.clone())),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{resp}");
    let badge = &resp["data"]["badge"];
    assert_eq!(badge["criteria"], json!({"steps": 1}));
    assert_eq!(
        badge["assets"]["2d"]["normal"],
        json!(format!("{id}/2d/normal.png"))
    );
    assert_eq!(badge["publishedAt"], Value::Null);
    assert!(badge.get("tiers").is_none());
    let (status, _) = get(app(state.clone()), &uri).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an unpublished badge is invisible"
    );
    let addr = fresh_address();
    let opts = ApplyOptions {
        at: chrono::Utc::now().naive_utc(),
        notify: None,
        granted_by: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        apply_progress(&mut conn, &addr, &id, &opts, |p| p.steps = 1)
            .await
            .unwrap(),
        Applied::NotAwardable
    );

    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"published": true})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["data"]["badge"]["publishedAt"].is_i64());
    let (status, resp) = get(app(state.clone()), &uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        resp["data"]["badge"]["assets"]["2d"]["normal"],
        json!(format!("{CDN}/{id}/2d/normal.png"))
    );
    assert!(matches!(
        apply_progress(&mut conn, &addr, &id, &opts, |p| p.steps = 1)
            .await
            .unwrap(),
        Applied::Written(_)
    ));

    // a replace keeps publication and creation order
    let mut renamed = body.clone();
    renamed["name"] = json!("Fright Night");
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request("PUT", &uri, Some("s3cret"), Some(renamed)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["data"]["badge"]["name"], json!("Fright Night"));
    assert!(resp["data"]["badge"]["publishedAt"].is_i64());

    // earners keep it: unpublishing is refused, archiving is the retirement
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"published": false})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{resp}");
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"archived": true})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert!(resp["data"]["badge"]["archivedAt"].is_i64());
    let other = fresh_address();
    assert_eq!(
        apply_progress(&mut conn, &other, &id, &opts, |p| p.steps = 1)
            .await
            .unwrap(),
        Applied::NotAwardable,
        "an archived badge is never awarded"
    );
    let (_, resp) = get(app(state.clone()), &uri).await;
    assert_eq!(resp["data"]["badge"]["archived"], json!(true));
    // a repeated state is no transition
    let (status, _, _) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"archived": true, "published": true})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"archived": false})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(matches!(
        apply_progress(&mut conn, &other, &id, &opts, |p| p.steps = 1)
            .await
            .unwrap(),
        Applied::Written(_)
    ));
    assert_eq!(
        catalog_audit(&pool, &id).await,
        ["upsert", "publish", "upsert", "archive", "unarchive"]
    );
    let actor: String = sqlx::query_scalar(
        "SELECT actor FROM social.badge_catalog_audit WHERE badge_id = $1 LIMIT 1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(actor, "service-token:CATALYRST_BADGES_ADMIN_TOKEN");
    drop(conn);
    drop_badge(&pool, &id).await;
}

#[tokio::test]
async fn tiered_updates_keep_held_tiers_and_refuse_removing_them() {
    let Some(state) = admin_state().await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = format!("adm_{}", Uuid::new_v4().simple());
    let uri = format!("/badges/badges/{id}");
    let tiered = |tiers: Vec<Value>| json!({"name": "Steps", "description": "Walk", "category": "Explorer", "tiers": tiers});
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PUT",
            &uri,
            Some("s3cret"),
            Some(tiered(vec![
                tier(&id, "starter", "Starter", 1),
                tier(&id, "bronze", "Bronze", 5),
                tier(&id, "silver", "Silver", 10),
            ])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{resp}");
    let tiers = resp["data"]["badge"]["tiers"].as_array().unwrap();
    assert_eq!(tiers.len(), 3);
    let starter = format!("{}-starter", id.replace('_', "-"));
    let bronze = format!("{}-bronze", id.replace('_', "-"));
    assert_eq!(tiers[0]["tierId"], json!(starter));
    assert_eq!(
        tiers[1]["assets"]["3d"]["hrm"],
        json!(format!("{id}/bronze/3d/hrm.png"))
    );
    assert!(resp["data"]["badge"].get("criteria").is_none());
    send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &uri,
            Some("s3cret"),
            Some(json!({"published": true})),
        ),
    )
    .await;

    let addr = fresh_address();
    let mut tx = pool.begin().await.unwrap();
    let opts = ApplyOptions {
        at: chrono::Utc::now().naive_utc(),
        notify: None,
        granted_by: None,
    };
    apply_progress(&mut tx, &addr, &id, &opts, |p| p.steps = 5)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        achieved(&pool, &addr, &id).await,
        [starter.clone(), bronze.clone()]
    );

    // drop the unheld silver, add gold, retarget bronze: held tiers stay
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PUT",
            &uri,
            Some("s3cret"),
            Some(tiered(vec![
                tier(&id, "starter", "Starter", 1),
                tier(&id, "bronze", "Bronze", 6),
                tier(&id, "gold", "Gold", 50),
            ])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let names: Vec<_> = resp["data"]["badge"]["tiers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["tierName"].clone())
        .collect();
    assert_eq!(names, [json!("Starter"), json!("Bronze"), json!("Gold")]);
    assert_eq!(
        achieved(&pool, &addr, &id).await,
        [starter.clone(), bronze.clone()]
    );
    assert_eq!(progress(&pool, &addr, &id).await.unwrap().0, 5);

    // reordering swaps ordinals within the transaction
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PUT",
            &uri,
            Some("s3cret"),
            Some(tiered(vec![
                tier(&id, "bronze", "Bronze", 2),
                tier(&id, "starter", "Starter", 3),
                tier(&id, "gold", "Gold", 50),
            ])),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{resp}");

    for (body, held) in [
        (
            tiered(vec![tier(&id, "starter", "Starter", 1)]),
            "held by players cannot be removed",
        ),
        (
            json!({"name": "Steps", "description": "Walk", "category": "Explorer", "criteria": {"steps": 1}}),
            "cannot change between single and tiered",
        ),
    ] {
        let (status, _, resp) = send(
            app(state.clone()),
            admin_request("PUT", &uri, Some("s3cret"), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{resp}");
        assert!(resp["error"].as_str().unwrap().contains(held), "{resp}");
    }
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.badge_tiers WHERE badge_id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, 3, "a refused upsert changes nothing");
    // listed in the reordered tier order
    assert_eq!(achieved(&pool, &addr, &id).await, [bronze, starter]);
    assert_eq!(
        catalog_audit(&pool, &id).await,
        ["upsert", "publish", "upsert", "upsert"]
    );
    drop_badge(&pool, &id).await;
}

#[tokio::test]
async fn catalog_writes_cap_tiers_asset_files_and_body_size() {
    let Some(state) = admin_state().await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = format!("adm_{}", Uuid::new_v4().simple());
    let uri = format!("/badges/badges/{id}");
    let too_many_tiers: Vec<Value> = (1..=super::catalog::MAX_TIERS as i32 + 1)
        .map(|i| tier(&id, &format!("t{i}"), "T", i))
        .collect();
    let mut files = serde_json::Map::new();
    for i in 0..=super::catalog::MAX_ASSET_FILES {
        files.insert(format!("f{i}"), json!(format!("{id}/2d/f{i}.png")));
    }
    files.insert("normal".into(), json!(format!("{id}/2d/normal.png")));
    let cases = [
        (
            json!({"name": "N", "description": "D", "category": "Explorer", "tiers": too_many_tiers}),
            format!(
                "a badge has at most {} tiers, not {}",
                super::catalog::MAX_TIERS,
                super::catalog::MAX_TIERS + 1
            ),
        ),
        (
            json!({"name": "N", "description": "D", "category": "Explorer",
                   "criteria": {"steps": 1}, "assets": {"2d": files}}),
            format!(
                "assets.2d has {} files, at most {}",
                super::catalog::MAX_ASSET_FILES + 2,
                super::catalog::MAX_ASSET_FILES
            ),
        ),
    ];
    for (body, expected) in cases {
        let (status, _, resp) = send(
            app(state.clone()),
            admin_request("PUT", &uri, Some("s3cret"), Some(body)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
        let message = resp["error"].as_str().unwrap();
        assert!(message.contains(&expected), "{message}");
    }
    let oversized = json!({
        "name": "N", "description": "x".repeat(super::MAX_BODY_BYTES),
        "category": "Explorer", "criteria": {"steps": 1}
    });
    let resp = app(state.clone())
        .oneshot(admin_request("PUT", &uri, Some("s3cret"), Some(oversized)))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(catalog_audit(&pool, &id).await.is_empty());
}

#[tokio::test]
async fn unpublishing_is_refused_with_only_a_progress_row() {
    let Some(state) = admin_state().await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = own_badge(&pool, 3).await;
    let addr = fresh_address();
    let opts = ApplyOptions {
        at: chrono::Utc::now().naive_utc(),
        notify: None,
        granted_by: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    apply_progress(&mut conn, &addr, &id, &opts, |p| p.steps = 1)
        .await
        .unwrap();
    drop(conn);
    let tier_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.user_achieved_tiers WHERE badge_id = $1")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        tier_rows, 0,
        "below the target: a progress row, no tier row"
    );
    assert_eq!(progress(&pool, &addr, &id).await.unwrap().0, 1);
    let (status, _, resp) = send(
        app(state.clone()),
        admin_request(
            "PATCH",
            &format!("/badges/badges/{id}"),
            Some("s3cret"),
            Some(json!({"published": false})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{resp}");
    let published: bool = sqlx::query_scalar(
        "SELECT published_at IS NOT NULL FROM social.badge_definitions WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(published, "a refused unpublish changes nothing");
    assert!(catalog_audit(&pool, &id).await.is_empty());
    drop_badge(&pool, &id).await;
}

/// A published tiered badge of this test's own, tiers at 1, 2 and 3 steps.
async fn own_tiered_badge(pool: &PgPool) -> String {
    let id = format!("own_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO social.badge_definitions (id, name, description, category, is_tier, published_at) \
         VALUES ($1, 'Own', 'Own badge', 'Socializer', true, timezone('UTC', now()))",
    )
    .bind(&id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO social.badge_tiers (badge_id, tier_id, tier_name, criteria_steps, ordinal) \
         VALUES ($1, 't1', 'One', 1, 0), ($1, 't2', 'Two', 2, 1), ($1, 't3', 'Three', 3, 2)",
    )
    .bind(&id)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[tokio::test]
async fn a_write_achieves_the_tiers_its_grant_allows() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = own_tiered_badge(&pool).await;
    let opts = ApplyOptions {
        at: chrono::Utc::now().naive_utc(),
        notify: Some(CDN),
        granted_by: None,
    };
    let write = |addr: Address, grant: TierGrant, steps: i32| {
        let (pool, id) = (pool.clone(), id.clone());
        async move {
            let mut tx = pool.begin().await.unwrap();
            let applied = apply_progress_granting(&mut tx, &addr, &id, &opts, grant, |p| {
                p.steps = p.steps.max(steps)
            })
            .await
            .unwrap();
            tx.commit().await.unwrap();
            applied
        }
    };

    // upstream's `find`: one tier per event, the lowest one reached
    let addr = fresh_address();
    let Applied::Written(c) = write(addr.clone(), TierGrant::OnePerWrite, 3).await else {
        panic!()
    };
    assert_eq!(
        (c.new_tiers, c.completed, c.notified),
        (vec!["t1".into()], false, 1)
    );
    let p = progress(&pool, &addr, &id).await.unwrap();
    assert_eq!((p.0, p.1, p.2.as_deref()), (3, None, Some("t1")));
    let Applied::Written(c) = write(addr.clone(), TierGrant::OnePerWrite, 3).await else {
        panic!()
    };
    assert_eq!((c.new_tiers, c.completed), (vec!["t2".into()], false));
    let Applied::Written(c) = write(addr.clone(), TierGrant::OnePerWrite, 3).await else {
        panic!()
    };
    assert_eq!((c.new_tiers, c.completed), (vec!["t3".into()], true));
    assert_eq!(badge_notifications(&pool, &addr).await.len(), 3);

    // a recount: one tier per step gained
    let addr = fresh_address();
    let Applied::Written(c) = write(addr.clone(), TierGrant::OnePerStep, 2).await else {
        panic!()
    };
    assert_eq!(c.new_tiers, ["t1", "t2"]);
    assert_eq!(
        write(addr.clone(), TierGrant::OnePerStep, 2).await,
        Applied::Unchanged
    );

    // traveler, backfills and grants: every reached tier
    let addr = fresh_address();
    let Applied::Written(c) = write(addr.clone(), TierGrant::Reached, 3).await else {
        panic!()
    };
    assert_eq!((c.new_tiers.len(), c.completed), (3, true));
    assert_eq!(
        progress(&pool, &addr, &id).await.unwrap().2.as_deref(),
        Some("t3")
    );
    drop_badge(&pool, &id).await;
}

#[tokio::test]
async fn a_badge_published_ahead_of_its_code_is_served_and_warned() {
    let Some(state) = state(Settings::default()).await else {
        return;
    };
    let pool = state.badges.pool().clone();
    let id = own_badge(&pool, 1).await;
    let addr = fresh_address();
    let mut tx = pool.begin().await.unwrap();
    let opts = ApplyOptions {
        at: chrono::Utc::now().naive_utc(),
        notify: None,
        granted_by: None,
    };
    apply_progress(&mut tx, &addr, &id, &opts, |p| p.steps = 1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let served = |state: SharedState| {
        let (id, addr) = (id.clone(), addr.clone());
        async move {
            let (_, list) = get(app(state.clone()), "/badges/badges").await;
            let (one, _) = get(app(state.clone()), &format!("/badges/badges/{id}")).await;
            let (_, mine) = get(
                app(state),
                &format!("/badges/users/{}/badges", addr.as_str()),
            )
            .await;
            let listed = find(&list["data"], &id).is_some();
            let earned = mine.to_string().contains(&id);
            (listed, one, earned)
        }
    };

    // served so admin grants stay visible; only the startup check names it
    assert_eq!(served(state.clone()).await, (true, StatusCode::OK, true));
    assert!(
        state
            .badges
            .warn_ahead_of_code()
            .await
            .unwrap()
            .contains(&id)
    );
    assert!(
        !state
            .badges
            .warn_ahead_of_code()
            .await
            .unwrap()
            .contains(&"traveler".to_string()),
        "an evaluated badge is servable"
    );

    // a presence configuration evaluates it
    configure_presence(&pool, &id).await;
    assert!(
        !state
            .badges
            .warn_ahead_of_code()
            .await
            .unwrap()
            .contains(&id)
    );
    sqlx::query("DELETE FROM social.presence_badges WHERE badge_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();

    // an archived badge needs no evaluator
    sqlx::query(
        "UPDATE social.badge_definitions SET archived_at = timezone('UTC', now()) WHERE id = $1",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(served(state.clone()).await, (true, StatusCode::OK, true));
    assert!(
        !state
            .badges
            .warn_ahead_of_code()
            .await
            .unwrap()
            .contains(&id)
    );
    drop_badge(&pool, &id).await;
}

#[tokio::test]
async fn admins_upload_catalog_art_to_the_assets_directory() {
    let dir = std::env::temp_dir().join(format!(
        "catalyst-badges-upload-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let Some(state) = state(Settings {
        admin_token: Some("s3cret".into()),
        assets_dir: Some(dir.clone()),
        ..Settings::default()
    })
    .await
    else {
        return;
    };
    let png = b"\x89PNG\r\n\x1a\nart".to_vec();
    let put = |path: &str, bearer: Option<&str>, body: &[u8]| {
        let mut req = Request::builder()
            .method("PUT")
            .uri(format!("/badges/assets/{path}"));
        if let Some(token) = bearer {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        req.header(header::CONTENT_TYPE, "image/png")
            .body(Body::from(body.to_vec()))
            .unwrap()
    };
    let path = "traveler/starter/2d/normal.png";
    let (status, _, _) = send(app(state.clone()), put(path, None, &png)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for (bad, body, expected) in [
        (
            "traveler/starter/2d/normal.png",
            &b"GIF89a"[..],
            StatusCode::BAD_REQUEST,
        ),
        (
            "traveler/starter/2d/normal.jpg",
            &png[..],
            StatusCode::BAD_REQUEST,
        ),
        (
            "traveler/nope/2d/normal.png",
            &png[..],
            StatusCode::NOT_FOUND,
        ),
        (
            "unknown_badge/2d/normal.png",
            &png[..],
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, _, _) = send(app(state.clone()), put(bad, Some("s3cret"), body)).await;
        assert_eq!(status, expected, "{bad}");
    }
    // past the router's 1 MiB limit: the route's own limit applies
    let large = [&png[..], &vec![0u8; 2 * super::MAX_BODY_BYTES]].concat();
    let (status, _, _) = send(app(state.clone()), put(path, Some("s3cret"), &large)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _, _) = send(app(state.clone()), put(path, Some("s3cret"), &png)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let get = Request::builder()
        .uri(format!("/badges/assets/{path}"))
        .body(Body::empty())
        .unwrap();
    let resp = app(state.clone()).oneshot(get).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(&bytes[..], &png[..]);

    let no_dir = admin_state().await.unwrap();
    let (status, _, _) = send(app(no_dir), put(path, Some("s3cret"), &png)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    // a configured directory that is missing (an unmounted volume) is not created
    let absent = dir.join("absent");
    let unmounted = Arc::new(State::new(
        crate::db::scratch::pool(4).await.unwrap(),
        Settings {
            admin_token: Some("s3cret".into()),
            assets_dir: Some(absent.clone()),
            ..Settings::default()
        },
    ));
    let (status, _, _) = send(app(unmounted), put(path, Some("s3cret"), &png)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!absent.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
