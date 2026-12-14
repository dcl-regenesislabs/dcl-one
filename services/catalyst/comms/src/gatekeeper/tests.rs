//! The comms contract tests: the authorization matrix of every credential,
//! the ban gates, the scene identity resolution and the voice presence
//! lifecycle, against the lib's scratch database (`CATALYST_TEST_DATABASE_URL`;
//! skipped without it) with uuid-scoped rows. Most tests use a closed
//! loopback media port; boundary conformance modules serve explicit local
//! Twirp fixtures. Neither establishes a live SFU result.

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::access::LandOperators;
use crate::http::Outbound;
use crate::interfaces::test_support::{StubPolicy, StubScenes};
use crate::{Address, CommunityId, PermissionDecision};

use super::admission::handlers;
use super::admission::scene::{self, PlaceLookup, RoomContext};
use super::auth::test_support::{
    AUTHORITATIVE_KEY, KEY, OUTSIDER_KEY, address_of, random_key, signed,
};
use super::moderation::store::{
    CreateBan, PLATFORM_BANNED_MSG, SCENE_BANNED_MSG, UpsertPlayerConnection,
};
use super::voice::db::PrivateJoin;
use super::voice::{self, CommunityVoiceChatBody};
use super::{CommsState, Settings, SharedState};

#[path = "canonical_rooms_tests.rs"]
mod canonical_rooms;

#[path = "capture_replay_tests.rs"]
mod capture_replay;

#[path = "cast_tests.rs"]
mod cast;

#[path = "scene_rooms_tests.rs"]
mod scene_rooms;

#[path = "toolkit_moderation_tests.rs"]
mod toolkit_moderation;

fn wallet() -> Address {
    Address::parse(&format!("0x00000000{}", Uuid::new_v4().simple())).unwrap()
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()[..8].to_string()
}

async fn scratch() -> Option<PgPool> {
    crate::db::scratch::pool(8).await
}

/// The `OriginalUri` of a handler called in process: the route at the root.
fn at(route: &str) -> axum::extract::OriginalUri {
    axum::extract::OriginalUri(route.parse().unwrap())
}

fn comms_state(pool: PgPool, settings: Settings) -> CommsState {
    CommsState::new(
        pool,
        Outbound::for_tests(),
        settings,
        None,
        None,
        Arc::new(StubPolicy::default()),
        Arc::new(StubScenes::default()),
        Arc::new(crate::presence::Presence::new()),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    )
}

fn state_with(pool: PgPool, settings: Settings) -> SharedState {
    Arc::new(comms_state(pool, settings))
}

/// Every acquire fails; sqlx retries the refused connect until the acquire
/// timeout, so the default 30 s would be spent on each closed-store query.
fn lazy_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(500))
        .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
        .expect("a lazy pool never connects")
}

fn lazy_state(settings: Settings) -> SharedState {
    state_with(lazy_pool(), settings)
}

async fn webhook_voice_settings() -> (Settings, tokio::task::JoinHandle<()>) {
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/DeleteRoom",
        axum::routing::post(|| async { Json(serde_json::json!({})) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    (settings, task)
}

/// The private-messages room as a Twirp fixture: GetParticipant answers
/// `participant` (not found while `None`) or a 500 while `fail` is set, and
/// every UpdateParticipant body is recorded.
#[derive(Default)]
struct PrivateRoomFixture {
    participant: parking_lot::Mutex<Option<serde_json::Value>>,
    fail: std::sync::atomic::AtomicBool,
    updates: parking_lot::Mutex<Vec<serde_json::Value>>,
}

async fn private_room_settings(
    fixture: Arc<PrivateRoomFixture>,
) -> (Settings, tokio::task::JoinHandle<()>) {
    let read = fixture.clone();
    let router = axum::Router::new()
        .route(
            "/twirp/livekit.RoomService/GetParticipant",
            axum::routing::post(move || async move {
                if read.fail.load(std::sync::atomic::Ordering::SeqCst) {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({})),
                    );
                }
                match read.participant.lock().clone() {
                    Some(participant) => (StatusCode::OK, Json(participant)),
                    None => (
                        StatusCode::NOT_FOUND,
                        Json(serde_json::json!({ "code": "not_found" })),
                    ),
                }
            }),
        )
        .route(
            "/twirp/livekit.RoomService/UpdateParticipant",
            axum::routing::post(move |Json(body): Json<serde_json::Value>| async move {
                fixture.updates.lock().push(body);
                Json(serde_json::json!({}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (settings, task)
}

async fn body_json(resp: axum::response::Response) -> (StatusCode, serde_json::Value) {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

async fn seed_community(pool: &PgPool) -> CommunityId {
    let id = CommunityId::new();
    // Private and unlisted, so the rows stay out of every other module's
    // global listings while this process's tests share one scratch database.
    sqlx::query("INSERT INTO social.communities (id, name, owner_address, private, unlisted) VALUES ($1, $2, $3, TRUE, TRUE)")
        .bind(id)
        .bind(format!("community {id}"))
        .bind(wallet())
        .execute(pool)
        .await
        .unwrap();
    id
}

async fn seed_place(pool: &PgPool, id: &str, raw: serde_json::Value, base_position: &str) {
    sqlx::query("INSERT INTO explore.place (id, base_position, raw) VALUES ($1, $2, $3::jsonb)")
        .bind(id)
        .bind(base_position)
        .bind(raw)
        .execute(pool)
        .await
        .unwrap();
}

/// Serves a lease authorizations document granting `holder` the `plot`; returns its URL and the server task.
async fn lease_document(holder: &str, plot: &str) -> (String, tokio::task::JoinHandle<()>) {
    let doc = serde_json::json!([{ "addresses": [holder], "plots": [plot] }]);
    let lease = axum::Router::new().route(
        "/authorizations.json",
        axum::routing::get(move || async move { Json(doc) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/authorizations.json",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, lease).await.unwrap() });
    (url, server)
}

/// The EIP-55 mixed-case form of `address`, so a test pins the lowercasing.
fn checksummed(address: &str) -> String {
    let mixed = Address::parse(address).unwrap().checksummed();
    assert_ne!(mixed, address, "a mixed-case form");
    mixed
}

/// A policy whose LAND document holds `doc`'s roles, owned by an unrelated
/// address unless `doc` names the owner; `is_admin` refuses.
fn land_policy(doc: LandOperators) -> StubPolicy {
    let owner = if doc.owner.is_empty() {
        "0x000000000000000000000000000000000000dead".into()
    } else {
        doc.owner.clone()
    };
    StubPolicy {
        land: Ok(Some(Arc::new(Some(LandOperators { owner, ..doc })))),
        ..StubPolicy::default()
    }
}

/// Every LAND-document role held by `holder`, in checksummed form.
fn extended_land_roles(holder: &str) -> [(&'static str, LandOperators); 5] {
    // A new LAND-document field fails to build here until it gets a role below.
    let LandOperators {
        owner: _,
        operator: _,
        update_operator: _,
        update_managers: _,
        approved_for_all: _,
    } = LandOperators::default();
    [
        // Admitted via the LAND document; `is_admin` refuses.
        (
            "LAND owner",
            LandOperators {
                owner: checksummed(holder),
                ..Default::default()
            },
        ),
        (
            "LAND operator",
            LandOperators {
                operator: Some(checksummed(holder)),
                ..Default::default()
            },
        ),
        (
            "update operator",
            LandOperators {
                update_operator: Some(checksummed(holder)),
                ..Default::default()
            },
        ),
        (
            "update manager",
            LandOperators {
                update_managers: vec![checksummed(holder)],
                ..Default::default()
            },
        ),
        (
            "approved for all",
            LandOperators {
                approved_for_all: vec![checksummed(holder)],
                ..Default::default()
            },
        ),
    ]
}

async fn seed_world_scene(pool: &PgPool, world: &str, entity_id: &str, parcels: &[&str]) {
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(world)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source, created_at) \
         VALUES ($1, $2, '[]'::json, '{}'::jsonb, $3, $4, 1, NULL, timezone('UTC', now()) + ($5 || ' seconds')::interval)",
    )
    .bind(world)
    .bind(entity_id)
    .bind(crate::shared::identity::ZERO_ADDRESS)
    .bind(parcels.iter().map(|p| p.to_string()).collect::<Vec<_>>())
    .bind(entity_id.len().to_string())
    .execute(pool)
    .await
    .unwrap();
}

fn with_authoritative(key: &str) -> Settings {
    Settings {
        authoritative_server_address: Some(Address::parse(&address_of(key)).unwrap()),
        ..Settings::for_tests()
    }
}

#[tokio::test]
async fn body_identity_without_auth_chain_cannot_mint_authoritative_token() {
    let state = lazy_state(with_authoritative(AUTHORITATIVE_KEY));
    let err = handlers::get_server_scene_adapter(State(state), at("/get-server-scene-adapter"), HeaderMap::new())
        .await
        .expect_err("an unauthenticated caller who merely knows the public authoritative address must not receive a token");
    assert_eq!(err.code, 401, "{}", err.message);
}

#[tokio::test]
async fn body_identity_cannot_override_a_non_authoritative_signature() {
    let state = lazy_state(with_authoritative(AUTHORITATIVE_KEY));
    let headers = signed(OUTSIDER_KEY, "post", "/get-server-scene-adapter", "{}").await;
    let err =
        handlers::get_server_scene_adapter(State(state), at("/get-server-scene-adapter"), headers)
            .await
            .expect_err("a signature from a non-authoritative wallet must be rejected");
    assert_eq!(err.code, 401);
}

#[tokio::test]
async fn authoritative_server_signature_still_mints_a_token() {
    let state = lazy_state(with_authoritative(AUTHORITATIVE_KEY));
    let headers = signed(
        AUTHORITATIVE_KEY,
        "post",
        "/get-server-scene-adapter",
        r#"{"realm":{"serverName":"main"},"sceneId":"bafkreiservertoken"}"#,
    )
    .await;
    let Json(value) =
        handlers::get_server_scene_adapter(State(state), at("/get-server-scene-adapter"), headers)
            .await
            .expect("the signed authoritative server gets an adapter");
    assert!(
        value
            .adapter
            .starts_with("livekit:wss://livekit.local?access_token=")
    );
    let jwt = value.adapter.split("access_token=").nth(1).unwrap();
    let claims = super::livekit::decode_jwt_payload(jwt);
    assert_eq!(claims["sub"], "authoritative-server");
    assert_eq!(claims["video"]["room"], "scene:main:bafkreiservertoken");
    assert_eq!(claims["video"]["canPublish"], true);
    assert_eq!(
        claims["metadata"].as_str().unwrap(),
        format!(
            r#"{{"catalyrstAuthoritativeServer":{{"wallet":"{}"}}}}"#,
            address_of(AUTHORITATIVE_KEY)
        )
    );
}

#[tokio::test]
async fn an_unconfigured_authoritative_address_refuses_every_caller() {
    let state = lazy_state(Settings::for_tests());
    let headers = signed(
        AUTHORITATIVE_KEY,
        "post",
        "/get-server-scene-adapter",
        r#"{"realm":{"serverName":"main"},"sceneId":"bafkreiservertoken"}"#,
    )
    .await;
    assert_eq!(
        handlers::get_server_scene_adapter(State(state), at("/get-server-scene-adapter"), headers,)
            .await
            .unwrap_err()
            .code,
        401
    );
}

const WORLD_BAN_STATUS: &str = "/worlds/someworld.dcl.eth/parcels/0,0/users/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/ban-status";

fn router_with(token: Option<&str>) -> axum::Router {
    super::router(lazy_state(Settings {
        gatekeeper_auth_token: token.map(str::to_string),
        ..Settings::for_tests()
    }))
}

/// Retired APIs stay absent even for credentials that previously enabled reports.
/// Exercise the public mount as well as the standalone router, without PostgreSQL.
#[tokio::test]
async fn retired_report_routes_return_not_found() {
    let state = lazy_state(Settings {
        moderator_token: Some("moderator-token".into()),
        gatekeeper_auth_token: Some("service-token".into()),
        moderator_addresses: vec![Address::parse(&address_of(KEY)).unwrap()],
        ..Settings::for_tests()
    });
    let report_id = "6f1b4f8a-6a1e-4c2f-9b3d-0d9a2c7b1e55";
    let evidence_path = format!("/reports/players/{report_id}/evidence/0-shot.png");
    let detail_path = format!("/reports/{report_id}");
    let routes = [
        ("POST", "/reports/players/presign"),
        ("POST", "/reports/players"),
        ("GET", "/reports"),
        ("GET", detail_path.as_str()),
        ("PUT", evidence_path.as_str()),
        ("GET", evidence_path.as_str()),
    ];
    for prefix in ["", "/comms-gatekeeper"] {
        let router = super::router(state.clone());
        let app = if prefix.is_empty() {
            router
        } else {
            axum::Router::new().nest(prefix, router)
        };
        for (method, path) in routes {
            let uri = format!("{prefix}{path}");
            for credential in ["anonymous", "wallet", "moderator", "service"] {
                let mut request = Request::builder()
                    .method(method)
                    .uri(&uri)
                    .header("content-type", "application/json");
                match credential {
                    "wallet" => {
                        let headers = signed(KEY, &method.to_lowercase(), &uri, "{}").await;
                        *request.headers_mut().unwrap() = headers;
                    }
                    "moderator" => {
                        request = request.header("authorization", "Bearer moderator-token");
                    }
                    "service" => {
                        request = request.header("authorization", "Bearer service-token");
                    }
                    _ => {}
                }
                let response = app
                    .clone()
                    .oneshot(request.body(Body::from("{}")).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::NOT_FOUND,
                    "{method} {uri}, credential={credential}"
                );
            }
        }
    }
}

#[tokio::test]
async fn moderation_routes_still_require_wallet_authentication() {
    let app = router_with(Some("service-token"));
    let address = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    for (method, path, expected) in [
        ("GET", "/scene-admin".to_string(), StatusCode::BAD_REQUEST),
        ("GET", "/scene-bans".to_string(), StatusCode::BAD_REQUEST),
        (
            "POST",
            format!("/users/{address}/bans"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "GET",
            format!("/users/{address}/warnings"),
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(&path)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{method} {path}");
    }
}

async fn post_json(
    app: &axum::Router,
    path: &str,
    bearer: Option<&str>,
    body: serde_json::Value,
) -> StatusCode {
    let mut req = Request::post(path).header("content-type", "application/json");
    if let Some(b) = bearer {
        req = req.header("authorization", format!("Bearer {b}"));
    }
    app.clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn unconfigured_service_token_refuses_the_bearer_gated_routes_with_503() {
    let app = router_with(None);
    let body = serde_json::json!({ "community_id": "", "user_address": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" });
    assert_eq!(
        post_json(&app, "/community-voice-chat", None, body).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    let resp = app
        .clone()
        .oneshot(Request::get(WORLD_BAN_STATUS).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let resp = app
        .oneshot(
            Request::patch(
                "/users/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/private-messages-privacy",
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn configured_service_token_still_gates_on_the_bearer() {
    let app = router_with(Some("gatekeeper-service-token"));
    let body = || serde_json::json!({ "community_id": "", "user_address": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" });
    assert_eq!(
        post_json(&app, "/community-voice-chat", None, body()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json(&app, "/community-voice-chat", Some("not-the-token"), body()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json(
            &app,
            "/community-voice-chat",
            Some("gatekeeper-service-token"),
            body()
        )
        .await,
        StatusCode::BAD_REQUEST,
        "the platform service must reach the handler"
    );
}

#[tokio::test]
async fn ungated_routes_are_untouched_by_the_fail_closed_gate() {
    let app = router_with(None);
    assert_eq!(
        post_json(&app, "/get-scene-adapter", None, serde_json::json!({})).await,
        StatusCode::UNAUTHORIZED,
        "an unsigned scene-adapter request is answered by its own auth check (upstream's 401)"
    );
    let resp = app
        .clone()
        .oneshot(Request::get("/status").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, body) = body_json(resp).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["currentTime"].is_number() && body["version"].is_string());
    let resp = app
        .oneshot(Request::get("/ping").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn scene_bans_with_equal_timestamps_page_by_address() {
    let Some(pool) = scratch().await else { return };
    let moderation = super::Moderation::with_social(
        pool.clone(),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    );
    let scene = tag();
    sqlx::query(
        "INSERT INTO social.scene_bans(place_id, banned_address, banned_by, banned_at)
         SELECT $1, '0x' || lpad(to_hex(i), 40, '0'), 'moderator',
                timestamp '2026-01-01' + (i % 3) * interval '1 second'
         FROM generate_series(1, 20) AS i ORDER BY i DESC",
    )
    .bind(&scene)
    .execute(&pool)
    .await
    .unwrap();
    let mut expected: Vec<u32> = (1..=20).collect();
    expected.sort_by_key(|&i| (std::cmp::Reverse(i % 3), i));
    for (page_index, expected_page) in expected.chunks(5).enumerate() {
        let (addresses, total) = moderation
            .list_scene_ban_addresses(&scene, 5, i64::try_from(page_index * 5).unwrap())
            .await
            .unwrap();
        assert_eq!(total, 20);
        assert_eq!(
            addresses,
            expected_page
                .iter()
                .map(|i| format!("0x{i:040x}"))
                .collect::<Vec<_>>()
        );
    }
}

#[tokio::test]
async fn world_ban_keys_on_resolved_scene_id_not_world_name() {
    let Some(pool) = scratch().await else { return };
    let m = super::Moderation::with_social(
        pool.clone(),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    );
    let world_name = format!("{}.eth", tag());
    let resolved_scene_id = format!("bafkrei{}", tag());
    let (user, moderator) = (wallet(), wallet());
    m.scene_ban(&resolved_scene_id, &user, &moderator, &[], "Scene", None)
        .await
        .unwrap();
    assert!(
        m.is_scene_banned(&resolved_scene_id, &user).await.unwrap(),
        "found when keyed on the resolved scene"
    );
    assert!(
        !m.is_scene_banned(&world_name, &user).await.unwrap(),
        "never found under the raw world name"
    );
    assert!(
        m.is_scene_banned(
            &resolved_scene_id,
            &Address::parse(&user.as_str().to_uppercase()).unwrap()
        )
        .await
        .unwrap()
    );
    assert_eq!(m.count_scene_bans(&resolved_scene_id).await.unwrap(), 1);
    let (page, total) = m
        .list_scene_ban_addresses(&resolved_scene_id, 100, 0)
        .await
        .unwrap();
    assert_eq!((page, total), (vec![user.as_str().to_string()], 1));
    assert_eq!(
        m.list_scene_ban_addresses(&world_name, 100, 0)
            .await
            .unwrap(),
        (vec![], 0)
    );
    let (page, total) = m
        .list_scene_ban_addresses(&resolved_scene_id, 100, 50)
        .await
        .unwrap();
    assert_eq!(
        (page.len(), total),
        (0, 1),
        "an empty page past the start keeps the exact total"
    );
    assert_eq!(
        m.scene_unban(&resolved_scene_id, &user, "Scene", None)
            .await
            .unwrap(),
        1
    );
    assert!(!m.is_scene_banned(&resolved_scene_id, &user).await.unwrap());
}

#[tokio::test]
async fn concurrent_create_ban_yields_single_active_ban() {
    let Some(pool) = scratch().await else { return };
    let victim = wallet();
    let moderator = wallet();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let m = super::Moderation::with_social(
            pool.clone(),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        );
        let (victim, moderator) = (victim.clone(), moderator.clone());
        handles.push(tokio::spawn(async move {
            m.create_ban(CreateBan {
                banned_address: victim,
                banned_by: moderator.into_string(),
                reason: "abuse".into(),
                custom_message: None,
                banned_device_id: None,
                duration_ms: None,
            })
            .await
        }));
    }
    let (mut created, mut already) = (0, 0);
    for h in handles {
        match h.await.unwrap() {
            Ok(_) => created += 1,
            Err(super::moderation::store::BanWriteError::AlreadyBanned(addr)) => {
                assert_eq!(addr, victim.as_str());
                already += 1;
            }
            Err(super::moderation::store::BanWriteError::Db(e)) => {
                panic!("unexpected db error: {e}")
            }
        }
    }
    assert_eq!(
        (created, already),
        (1, 7),
        "exactly one concurrent ban must win"
    );
    let m = super::Moderation::with_social(
        pool.clone(),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    );
    let status = m.ban_status(&victim).await.unwrap();
    assert!(status.is_banned);
    let lifted = m.lift_ban(&victim, "0xMOD").await.unwrap();
    assert_eq!(lifted.lifted_by.as_deref(), Some("0xmod"));
    assert!(!m.ban_status(&victim).await.unwrap().is_banned);
    assert!(matches!(
        m.lift_ban(&victim, "0xmod").await,
        Err(super::moderation::store::LiftError::NotFound(_))
    ));
    let expired = m
        .create_ban(CreateBan {
            banned_address: victim.clone(),
            banned_by: "m".into(),
            reason: "r".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: Some(1),
        })
        .await
        .unwrap();
    assert!(expired.expires_at.is_some());
    // Rather than wait out its millisecond, the ban moves an hour into the past.
    sqlx::query(
        "UPDATE social.user_bans SET banned_at = banned_at - interval '1 hour', \
         created_at = created_at - interval '1 hour', expires_at = expires_at - interval '1 hour' \
         WHERE id = $1::uuid",
    )
    .bind(&expired.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        !m.ban_status(&victim).await.unwrap().is_banned,
        "an expired ban is not in force"
    );
    assert!(
        m.create_ban(CreateBan {
            banned_address: victim.clone(),
            banned_by: "m".into(),
            reason: "r".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: None
        })
        .await
        .is_ok(),
        "a new ban may follow an expired one"
    );
    assert!(
        m.active_bans()
            .await
            .unwrap()
            .iter()
            .any(|b| b.banned_address == victim.as_str())
    );
}

struct Seeded {
    banned: Address,
    same_device: Address,
    clean: Address,
    moderator: Address,
}

/// A device ban on `banned`, and `same_device` recorded on that device by an
/// earlier scene-adapter connection.
async fn seed_device_ban(state: &CommsState) -> Seeded {
    let s = Seeded {
        banned: wallet(),
        same_device: wallet(),
        clean: wallet(),
        moderator: wallet(),
    };
    let device = format!("shared-device-{}", tag());
    state
        .moderation
        .create_ban(CreateBan {
            banned_address: s.banned.clone(),
            banned_by: s.moderator.as_str().into(),
            reason: "abuse".into(),
            custom_message: None,
            banned_device_id: Some(device.clone()),
            duration_ms: None,
        })
        .await
        .expect("create_ban");
    state
        .moderation
        .upsert_connection(UpsertPlayerConnection {
            address: s.same_device.clone(),
            ip_address: None,
            device_id: Some(device),
        })
        .await
        .expect("upsert connection");
    s
}

#[tokio::test]
async fn a_ban_duration_past_the_timestamp_range_never_expires() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool, Settings::for_tests());
    let ban = state
        .moderation
        .create_ban(CreateBan {
            banned_address: wallet(),
            banned_by: "m".into(),
            reason: "r".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: Some(i64::MAX),
        })
        .await
        .expect("an overflowing duration is still a ban");
    assert!(ban.expires_at.is_none());
}

#[tokio::test]
async fn a_lookup_without_a_device_id_is_widened_to_the_recorded_device() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool, Settings::for_tests());
    let s = seed_device_ban(&state).await;
    let m = &state.moderation;
    assert!(
        m.is_banned_for_connection(&s.same_device, None)
            .await
            .unwrap(),
        "a route that sends no device id matches the device recorded for the wallet"
    );
    assert!(m.is_banned_for_connection(&s.banned, None).await.unwrap());
    assert!(!m.is_banned_for_connection(&s.clean, None).await.unwrap());
    assert!(
        m.is_banned_for_connection(&s.same_device, Some("some-other-device"))
            .await
            .unwrap(),
        "a fresh device id the caller sends never hides the recorded one"
    );
    assert!(
        !m.is_banned_for_connection(&s.clean, Some("some-other-device"))
            .await
            .unwrap()
    );
    assert!(matches!(
        m.platform_ban_decision(&[s.clean.clone(), s.same_device.clone()])
            .await,
        PermissionDecision::Refused(_)
    ));
    assert!(
        m.platform_ban_decision(&[s.clean.clone(), s.moderator.clone()])
            .await
            .is_allowed()
    );
    assert!(matches!(
        m.connection_gate(&s.same_device, None, "scene-x")
            .await
            .into_result()
            .unwrap_err()
            .http_status(),
        403
    ));
    assert!(
        m.connection_gate(&s.clean, None, "scene-x")
            .await
            .is_allowed()
    );
    let public = m.ban_status(&s.banned).await.unwrap();
    let v = serde_json::to_value(public).unwrap();
    assert!(
        v["ban"].get("bannedDeviceId").is_none(),
        "the public status never carries the device id"
    );
    assert_eq!(v["matchedOn"], "address");
    assert_eq!(
        serde_json::to_value(m.ban_status(&s.same_device).await.unwrap()).unwrap(),
        serde_json::json!({ "isBanned": true, "matchedOn": "device" }),
        "a ban of the recorded device is answered without the other wallet's record"
    );
    assert_eq!(
        serde_json::to_value(m.ban_status(&s.clean).await.unwrap()).unwrap(),
        serde_json::json!({ "isBanned": false })
    );
}

/// GET /users/{address}/bans answers an address ban with its record and a
/// ban of the wallet's recorded device without it, whatever the address casing.
#[tokio::test]
async fn the_ban_status_route_reports_what_the_ban_matched_on() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool, Settings::for_tests());
    let s = seed_device_ban(&state).await;
    let app = super::router(state.clone());
    let status = |address: &str| {
        let request = Request::get(format!("/users/{address}/bans"))
            .body(Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            let (code, body) = body_json(app.oneshot(request).await.unwrap()).await;
            assert_eq!(code, StatusCode::OK, "{body}");
            body["data"].clone()
        }
    };

    let own = status(s.banned.as_str()).await;
    assert_eq!(own["isBanned"], true);
    assert_eq!(own["matchedOn"], "address");
    assert_eq!(own["ban"]["bannedAddress"], s.banned.as_str());
    assert!(own["ban"].get("bannedDeviceId").is_none());
    // The checksummed form, or upper case when the checksum has no letter to raise.
    let mut mixed = s.banned.checksummed();
    if mixed == s.banned.as_str() {
        mixed = format!("0x{}", s.banned.as_str()[2..].to_ascii_uppercase());
    }
    assert_eq!(status(&mixed).await, own, "the path address is lowercased");
    assert_eq!(
        status(s.same_device.as_str()).await,
        serde_json::json!({ "isBanned": true, "matchedOn": "device" })
    );
    assert_eq!(
        status(s.clean.as_str()).await,
        serde_json::json!({ "isBanned": false })
    );
}

#[tokio::test]
async fn private_voice_credentials_are_refused_when_a_participant_is_platform_banned() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool.clone(), Settings::for_tests());
    let s = seed_device_ban(&state).await;
    let err = voice::get_private_voice_chat_room_credentials(
        &state,
        &Uuid::new_v4().to_string(),
        &[s.clean.clone(), s.same_device.clone()],
    )
    .await
    .expect_err("either side banned refuses the call");
    assert_eq!((err.code, err.message.as_str()), (403, PLATFORM_BANNED_MSG));
    let calls: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM social.private_voice_chats WHERE caller_address = $1 OR callee_address = $1")
        .bind(&s.clean)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(calls, 0, "the refused call must not open the room");
    let call_id = Uuid::new_v4();
    let out = voice::get_private_voice_chat_room_credentials(
        &state,
        &call_id.to_string(),
        &[s.clean.clone(), s.moderator.clone()],
    )
    .await
    .expect("two unbanned participants get credentials");
    assert_eq!(out.len(), 2);
    let url = out[s.clean.as_str()]["connection_url"].as_str().unwrap();
    let claims = super::livekit::decode_jwt_payload(url.split("access_token=").nth(1).unwrap());
    assert_eq!(
        claims["video"]["room"],
        format!("voice-chat-private-{call_id}")
    );
    assert_eq!(claims["video"]["canUpdateOwnMetadata"], false);
    assert!(
        state
            .voice_db
            .active_call_of(&s.clean)
            .await
            .unwrap()
            .is_some()
    );
    let same_pair = voice::get_private_voice_chat_room_credentials(
        &state,
        &call_id.to_string(),
        &[s.moderator.clone(), s.clean.clone()],
    )
    .await
    .expect("the room's own pair, in either order, gets credentials again");
    assert_eq!(same_pair.len(), 2);
    let other = Address::parse(&format!("0x{}00000000", Uuid::new_v4().simple())).unwrap();
    let err = voice::get_private_voice_chat_room_credentials(
        &state,
        &call_id.to_string(),
        &[s.clean.clone(), other.clone()],
    )
    .await
    .expect_err("another party pair cannot take the room");
    assert_eq!(err.code, 409);
    let parties: Vec<String> = sqlx::query_scalar(
        "SELECT address FROM social.private_voice_chat_participants WHERE call_id = $1",
    )
    .bind(call_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!parties.contains(&other.as_str().to_string()));
    let err = voice::get_private_voice_chat_room_credentials(
        &state,
        "not-a-uuid",
        &[s.clean.clone(), s.moderator.clone()],
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, 400);
    let err = voice::get_private_voice_chat_room_credentials(
        &state,
        &Uuid::new_v4().to_string(),
        std::slice::from_ref(&s.clean),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, 400);
}

#[tokio::test]
async fn community_voice_join_is_refused_when_the_named_wallet_is_platform_banned() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool.clone(), Settings::for_tests());
    let s = seed_device_ban(&state).await;
    let community = seed_community(&pool).await;
    let body = |address: &Address, role: &str, action: &str| -> CommunityVoiceChatBody {
        serde_json::from_value(serde_json::json!({ "community_id": community.to_string(), "user_address": address.as_str(), "user_role": role, "action": action })).unwrap()
    };
    // A connected moderator keeps the room live: the expiry sweep, which a
    // sibling test runs over this process's database, deletes any room without one.
    let opened = voice::community_voice_chat_create_or_join(
        State(state.clone()),
        Json(body(&s.moderator, "moderator", "create")),
    )
    .await
    .expect("a moderator opens the room");
    assert!(opened.0["connection_url"].is_string());
    voice::handle_community_participant_joined(
        &state,
        s.moderator.as_str(),
        community,
        Some("PA_mod"),
    )
    .await
    .unwrap();
    let err = voice::community_voice_chat_create_or_join(
        State(state.clone()),
        Json(body(&s.same_device, "member", "join")),
    )
    .await
    .expect_err("a community role never outranks a platform ban");
    assert_eq!((err.code, err.message.as_str()), (403, PLATFORM_BANNED_MSG));
    assert!(
        !state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .iter()
            .any(|u| u.address == s.same_device.as_str()),
        "the refused join must not reach the roster"
    );
    let joined = voice::community_voice_chat_create_or_join(
        State(state.clone()),
        Json(body(&s.clean, "member", "join")),
    )
    .await
    .expect("an unbanned wallet joins");
    assert!(joined.0["connection_url"].is_string());
    let roster = state
        .voice_db
        .community_users_in_room(community)
        .await
        .unwrap();
    assert_eq!(roster.len(), 2, "the moderator and the member");
    let member = roster
        .iter()
        .find(|u| u.address == s.clean.as_str())
        .expect("the unbanned wallet is on the roster");
    assert!(!member.is_moderator, "a claimed member is no moderator");
    let unknown: CommunityVoiceChatBody =
        serde_json::from_value(serde_json::json!({ "community_id": Uuid::new_v4().to_string(), "user_address": s.clean.as_str(), "user_role": "owner", "action": "create" })).unwrap();
    assert_eq!(
        voice::community_voice_chat_create_or_join(State(state.clone()), Json(unknown))
            .await
            .unwrap_err()
            .code,
        404,
        "a room only exists for a community this database holds"
    );
    let bad: CommunityVoiceChatBody = serde_json::from_value(
        serde_json::json!({ "community_id": "not-a-uuid", "user_address": s.clean.as_str() }),
    )
    .unwrap();
    assert_eq!(
        voice::community_voice_chat_create_or_join(State(state), Json(bad))
            .await
            .unwrap_err()
            .code,
        400
    );
}

fn meta(realm: &str, scene: &str, device: Option<&str>) -> String {
    let mut m =
        serde_json::json!({ "signer": "dcl:explorer", "realmName": realm, "sceneId": scene });
    if let Some(d) = device {
        m["deviceIdentifier"] = serde_json::json!(d);
    }
    m.to_string()
}

#[tokio::test]
async fn the_scene_adapter_records_the_pinned_client_ip_not_a_client_set_header() {
    let Some(pool) = scratch().await else { return };
    let state = genesis_state(pool.clone());
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let scene_id = format!("bafkrei{}", tag());
    let mut headers = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", &scene_id, Some("dev-1")),
    )
    .await;
    headers.insert("cf-connecting-ip", "203.0.113.9".parse().unwrap());
    headers.insert("x-real-ip", "198.51.100.7".parse().unwrap());
    let _adapter = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        headers,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .expect("a clean wallet gets an adapter");
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT ip_address FROM social.player_connections WHERE address = $1")
            .bind(&me)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded.as_deref(), Some("198.51.100.7"));
}

/// Through the router with the server's header pinning, as `serve` mounts it:
/// an untrusted peer's own `X-Real-IP` and `X-Forwarded-For` are replaced by
/// its socket address before the handler records it.
#[tokio::test]
async fn the_scene_adapter_route_records_an_untrusted_peer_by_its_socket_address() {
    let Some(pool) = scratch().await else { return };
    let state = genesis_state(pool.clone());
    let peer: std::net::SocketAddr = "203.0.113.50:40000".parse().unwrap();
    let router = crate::shared::client_ip::pin_client_headers(super::router(state), Vec::new())
        .layer(axum::Extension(crate::writes::Switch(true)));
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let scene_id = format!("bafkrei{}", tag());
    let mut headers = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", &scene_id, Some("dev-1")),
    )
    .await;
    headers.insert("x-real-ip", "198.51.100.7".parse().unwrap());
    headers.insert("x-forwarded-for", "198.51.100.8".parse().unwrap());
    headers.insert("cf-connecting-ip", "198.51.100.9".parse().unwrap());
    let mut request = Request::builder()
        .method("POST")
        .uri("/get-scene-adapter")
        .body(Body::empty())
        .unwrap();
    *request.headers_mut() = headers;
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    let (status, body) = body_json(router.oneshot(request).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT ip_address FROM social.player_connections WHERE address = $1")
            .bind(&me)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded.as_deref(), Some("203.0.113.50"));
}

/// A shared-realm adapter call to the handler over `scenes`, on a closed store.
async fn genesis_adapter_error(
    scenes: DeployedGenesis,
    settings: Settings,
    denylisted: &[&str],
    realm: &str,
    scene_id: &str,
) -> super::errors::ApiError {
    let mut state = comms_state(lazy_pool(), settings);
    state.scenes = Arc::new(scenes);
    for id in denylisted {
        state.content_denylist.operator_insert(id);
    }
    let key = random_key();
    let path = "/get-scene-adapter";
    handlers::get_scene_adapter(
        State(Arc::new(state)),
        at(path),
        signed(&key, "post", path, &meta(realm, scene_id, None)).await,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err()
}

/// A Genesis scene token names a scene active here: an unknown id is 404, before any ban or
/// connection work.
#[tokio::test]
async fn the_scene_adapter_refuses_a_genesis_scene_that_is_not_deployed() {
    let error = genesis_adapter_error(
        DeployedGenesis::only(&["bafkreideployed"]),
        Settings::for_tests(),
        &[],
        "main",
        "bafkreiinvented",
    )
    .await;
    assert_eq!(error.code, 404);
    assert!(
        error.message.contains("bafkreiinvented"),
        "{}",
        error.message
    );
}

/// A catalogue read that fails answers 503 and mints nothing.
#[tokio::test]
async fn the_scene_adapter_answers_503_when_the_genesis_catalogue_is_unreadable() {
    let error = genesis_adapter_error(
        DeployedGenesis::unreadable(),
        Settings::for_tests(),
        &[],
        "main",
        "bafkreideployed",
    )
    .await;
    assert_eq!(error.code, 503);
    assert_eq!(
        error.message,
        "Scene verification is temporarily unavailable"
    );
}

/// A deployed scene on content's denylist is answered as unknown.
#[tokio::test]
async fn the_scene_adapter_refuses_a_denylisted_genesis_scene() {
    let error = genesis_adapter_error(
        DeployedGenesis::every_scene(),
        Settings::for_tests(),
        &["bafkreidenied"],
        "main",
        "bafkreidenied",
    )
    .await;
    assert_eq!(error.code, 404);
}

/// Without `ALLOW_LOCAL_PREVIEW` a preview scene is checked like any other.
#[tokio::test]
async fn the_scene_adapter_refuses_a_preview_scene_without_allow_local_preview() {
    for (realm, scene_id) in [("main", "b64-cHJldmlldw"), ("LocalPreview", "bafkreilocal")] {
        let error = genesis_adapter_error(
            DeployedGenesis::only(&[]),
            Settings::for_tests(),
            &[],
            realm,
            scene_id,
        )
        .await;
        assert_eq!(error.code, 404, "{realm} {scene_id}");
    }
}

/// With `ALLOW_LOCAL_PREVIEW` a preview scene (a `b64-` id or a preview realm) passes the
/// deployment check; a regular scene in a regular realm is still checked.
#[tokio::test]
async fn allow_local_preview_accepts_a_preview_scene_without_a_deployment() {
    let mut settings = Settings::for_tests();
    settings.allow_local_preview = true;
    let mut state = comms_state(lazy_pool(), settings);
    state.scenes = Arc::new(DeployedGenesis::only(&[]));
    for (realm, scene_id, accepted) in [
        ("main", "b64-cHJldmlldw", true),
        ("LocalPreview", "bafkreilocal", true),
        ("preview", "bafkreilocal", true),
        ("main", "bafkreiinvented", false),
    ] {
        let resolved = scene::resolve_adapter_room(&state, realm, scene_id)
            .await
            .unwrap();
        let checked = scene::require_genesis_deployment(&state, &resolved).await;
        match checked {
            Ok(_) => assert!(accepted, "{realm} {scene_id} was accepted"),
            Err(error) => {
                assert!(!accepted, "{realm} {scene_id}: {}", error.message);
                assert_eq!(error.code, 404);
            }
        }
    }
}

#[tokio::test]
async fn the_scene_adapter_mints_for_a_clean_wallet_and_refuses_platform_and_scene_bans() {
    let Some(pool) = scratch().await else { return };
    let state = genesis_state(pool.clone());
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let scene_id = format!("bafkrei{}", tag());
    let headers = signed(&key, "post", "/get-scene-adapter", &{
        let mut metadata: serde_json::Value =
            serde_json::from_str(&meta("main", &scene_id, Some("dev-1"))).unwrap();
        metadata["displayName"] = serde_json::json!("Signed Explorer");
        metadata.to_string()
    })
    .await;
    let Json(resp) = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        headers.clone(),
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .expect("a clean wallet gets an adapter");
    let claims =
        super::livekit::decode_jwt_payload(resp.adapter.split("access_token=").nth(1).unwrap());
    assert_eq!(claims["name"], "Signed Explorer");
    assert_eq!(claims["video"]["canUpdateOwnMetadata"], true);
    assert_eq!(claims["sub"], me.as_str());
    assert_eq!(claims["video"]["room"], format!("scene:main:{scene_id}"));
    assert_eq!(
        claims["video"]["canPublishSources"],
        serde_json::json!(["microphone"])
    );
    assert_eq!(claims["metadata"], r#"{"isGuest":true}"#);
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT device_id FROM social.player_connections WHERE address = $1")
            .bind(&me)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        recorded.as_deref(),
        Some("dev-1"),
        "the token mint records the connection"
    );

    state
        .moderation
        .scene_ban(&scene_id, &me, &wallet(), &[], "Scene", None)
        .await
        .unwrap();
    let err = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        headers.clone(),
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    assert_eq!((err.code, err.message.as_str()), (403, SCENE_BANNED_MSG));
    let other_scene = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", "bafkreiother", None),
    )
    .await;
    assert!(
        handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            other_scene,
            writes_on(),
            axum::body::Bytes::new()
        )
        .await
        .is_ok(),
        "a scene ban is scoped to its scene"
    );

    state
        .moderation
        .create_ban(CreateBan {
            banned_address: me.clone(),
            banned_by: "m".into(),
            reason: "r".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: None,
        })
        .await
        .unwrap();
    let err = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        headers,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.code, err.message.as_str()),
        (403, PLATFORM_BANNED_MSG),
        "the platform ban wins over the scene ban"
    );

    let other = random_key();
    let no_realm = signed(&other, "post", "/get-scene-adapter", r#"{"sceneId":"x"}"#).await;
    assert_eq!(
        handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            no_realm,
            writes_on(),
            axum::body::Bytes::new()
        )
        .await
        .unwrap_err()
        .code,
        401
    );
    let no_scene = signed(
        &other,
        "post",
        "/get-scene-adapter",
        r#"{"realmName":"main"}"#,
    )
    .await;
    assert_eq!(
        handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            no_scene,
            writes_on(),
            axum::body::Bytes::new()
        )
        .await
        .unwrap_err()
        .code,
        400
    );
    let scene_signed = signed(
        &other,
        "post",
        "/get-scene-adapter",
        r#"{"signer":"decentraland-kernel-scene","realmName":"main","sceneId":"x"}"#,
    )
    .await;
    let err = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        scene_signed,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err.code, err.message.as_str()),
        (401, "Access denied, invalid signed-fetch request"),
        "the scene signer is refused"
    );
    for explorer in [
        r#"{"realmName":"main","sceneId":"bafkreiexplorer"}"#,
        r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake","realmName":"main","sceneId":"bafkreiexplorer"}"#,
    ] {
        let headers = signed(&other, "post", "/get-scene-adapter", explorer).await;
        let Json(resp) = handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers,
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .expect("an explorer-signed request mints");
        let claims =
            super::livekit::decode_jwt_payload(resp.adapter.split("access_token=").nth(1).unwrap());
        assert_eq!(claims["video"]["room"], "scene:main:bafkreiexplorer");
    }
}

/// Refusals answered before any SQL, so these run without a database.
#[tokio::test]
async fn the_scene_adapter_refuses_the_scene_signer() {
    let state = lazy_state(Settings::for_tests());
    let key = random_key();
    let target = serde_json::json!({ "realmName": "main", "sceneId": "bafkreiscene" });
    for (key_name, signer) in [
        ("signer", serde_json::json!("decentraland-kernel-scene")),
        ("Signer", serde_json::json!("decentraland-kernel-scene")),
        ("signer", serde_json::json!(" decentraland-kernel-scene")),
        ("signer", serde_json::json!("Decentraland-Kernel-Scene")),
        ("signer", serde_json::json!(1)),
        ("signer", serde_json::json!(true)),
        ("signer", serde_json::json!({})),
    ] {
        let mut metadata = target.clone();
        metadata[key_name] = signer;
        let headers = signed(&key, "post", "/get-scene-adapter", &metadata.to_string()).await;
        let err = handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers,
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (401, "Access denied, invalid signed-fetch request"),
            "{metadata}"
        );
    }
}

#[tokio::test]
async fn the_scene_adapter_room_comes_from_signed_metadata_not_the_body() {
    let state = lazy_state(Settings::for_tests());
    let key = random_key();
    let body = axum::body::Bytes::from(
        serde_json::json!({ "realmName": "main", "sceneId": "bafkreibody" }).to_string(),
    );
    let cases = [
        ("{}", 401),
        (
            r#"{"realm":{"serverName":"main"},"sceneId":"bafkreisigned"}"#,
            401,
        ),
        (r#"{"realmName":"","sceneId":"bafkreisigned"}"#, 401),
        (r#"{"realmName":"main"}"#, 400),
        (r#"{"realmName":"main","sceneId":""}"#, 400),
    ];
    for (metadata, code) in cases {
        let headers = signed(&key, "post", "/get-scene-adapter", metadata).await;
        let err = handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers,
            writes_on(),
            body.clone(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, code, "{metadata}");
    }
}

/// A catalogue holding Genesis deployments: an adapter request in a shared realm resolves to an
/// active deployment when `only` is `None` or lists the id, and fails as a database error when
/// `unreadable`; every other request goes to `inner`.
struct DeployedGenesis {
    inner: StubScenes,
    only: Option<Vec<String>>,
    unreadable: bool,
}

impl DeployedGenesis {
    fn every_scene() -> Self {
        Self::over(StubScenes::default())
    }

    fn over(inner: StubScenes) -> Self {
        Self {
            inner,
            only: None,
            unreadable: false,
        }
    }

    fn only(ids: &[&str]) -> Self {
        Self {
            only: Some(ids.iter().map(|id| id.to_string()).collect()),
            ..Self::every_scene()
        }
    }

    fn unreadable() -> Self {
        Self {
            unreadable: true,
            ..Self::every_scene()
        }
    }
}

#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for DeployedGenesis {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        self.inner.classify_room(room).await
    }

    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<crate::rooms::ResolvedRoom, crate::rooms::ResolveError> {
        use crate::rooms::{ActiveDeployment, ResolvedRoom, RoomRequest};
        use crate::world_identity::{Parcel, RealmId};
        let RoomRequest::Adapter {
            realm: realm @ RealmId::Shared(name),
            scene,
        } = request
        else {
            return self.inner.resolve(request).await;
        };
        if self.unreadable {
            return Err(sqlx::Error::PoolTimedOut.into());
        }
        let deployed = self
            .only
            .as_ref()
            .is_none_or(|only| only.iter().any(|id| id == scene.as_str()));
        let base = Parcel::parse("0,0").unwrap();
        Ok(ResolvedRoom {
            realm: realm.clone(),
            scene_id: Some(scene.clone()),
            deployment: deployed.then(|| ActiveDeployment {
                scene_id: scene.clone(),
                title: None,
                parcels: [base].into_iter().collect(),
                base,
                namespace: None,
                local: true,
            }),
            room: crate::rooms::gatekeeper_scene_room(name, scene.as_str()),
        })
    }

    async fn world_scene(
        &self,
        world: &crate::world_identity::WorldName,
        scene: &crate::world_identity::SceneId,
    ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
        self.inner.world_scene(world, scene).await
    }

    async fn world_active_scene(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
        self.inner.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        self.inner.world_scene_count(world).await
    }
}

fn genesis_state(pool: PgPool) -> SharedState {
    let mut state = comms_state(pool, Settings::for_tests());
    state.scenes = Arc::new(DeployedGenesis::every_scene());
    Arc::new(state)
}

/// A two-scene resolver that rejects any request other than a parcel of this world.
struct ParcelScenes {
    world: String,
}

#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for ParcelScenes {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<crate::rooms::ResolvedRoom, crate::rooms::ResolveError> {
        use crate::rooms::{ResolvedRoom, RoomRequest};
        use crate::world_identity::{RealmId, SceneId};
        let RoomRequest::Parcel {
            realm: RealmId::World(world),
            parcel,
        } = request
        else {
            panic!("expected a world parcel request")
        };
        assert_eq!(world.display(), self.world);
        let scene = match parcel.to_string().as_str() {
            "0,0" => "bafkreiworldscene",
            "1,1" => "bafkreinewerworldscene",
            _ => {
                return Err(crate::rooms::ResolveError::NoSceneAtParcel {
                    realm: self.world.clone(),
                    parcel: parcel.to_string(),
                });
            }
        };
        Ok(ResolvedRoom {
            realm: RealmId::World(world.clone()),
            scene_id: Some(SceneId::parse(scene).unwrap()),
            deployment: None,
            room: String::new(),
        })
    }
    async fn world_scene(
        &self,
        _: &crate::world_identity::WorldName,
        _: &crate::world_identity::SceneId,
    ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
        panic!("must resolve the requested parcel")
    }
    async fn world_active_scene(
        &self,
        _: &crate::world_identity::WorldName,
    ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
        panic!("must not resolve the newest world scene")
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

#[tokio::test]
async fn undetermined_scene_and_private_message_tokens_request_retry() {
    use axum::response::IntoResponse;
    let pool = lazy_pool();
    pool.close().await;
    let state = state_with(pool, Settings::for_tests());
    let key = random_key();
    let headers = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", "bafkreiscene", None),
    )
    .await;
    let scene_error = handlers::get_scene_adapter(
        State(state.clone()),
        at("/get-scene-adapter"),
        headers,
        None,
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    let headers = signed(
        &key,
        "get",
        "/private-messages/token",
        r#"{"signer":"dcl:explorer"}"#,
    )
    .await;
    let message_error =
        voice::private_messages_token(State(state), at("/private-messages/token"), headers, None)
            .await
            .unwrap_err();
    for error in [scene_error, message_error] {
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "1");
        let (_, body) = body_json(response).await;
        assert!(body["error"].is_string());
        assert!(body.get("isBanned").is_none());
    }
}

#[tokio::test]
async fn undetermined_world_token_routes_request_retry() {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.policy = Arc::new(StubPolicy {
        blocked: Err(crate::AuthorityNotEstablished::store_unavailable(
            "social.bans",
            &sqlx::Error::PoolTimedOut,
        )),
        ..StubPolicy::default()
    });
    let router = super::admission::world_mint::router(Arc::new(state));
    let key = random_key();
    for path in [
        "/worlds/foo.eth/comms",
        "/worlds/foo.eth/scenes/bafkreiscene/comms",
        "/get-comms-adapter/world-foo.eth",
    ] {
        let headers = signed(
            &key,
            "post",
            path,
            r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#,
        )
        .await;
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        *request.headers_mut() = headers;
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "1");
        let (_, body) = body_json(response).await;
        let reason = "World access could not be decided; retry shortly.";
        // WCS's world comms handler puts the reason in `error`; the adapter route keeps the label.
        let error = if path.starts_with("/get-comms-adapter") {
            "Service Unavailable"
        } else {
            reason
        };
        assert_eq!(
            body,
            serde_json::json!({ "error": error, "message": reason })
        );
    }
}

#[tokio::test]
async fn comms_platform_ban_still_denies_world_token_routes_before_resolution() {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.bans = Arc::new(super::moderation::test_support::StubBanStatus(Ok(Some(
        crate::access::Ban::Platform,
    ))));
    let router = super::admission::world_mint::router(Arc::new(state));
    let key = random_key();
    for path in [
        "/worlds/foo.eth/comms",
        "/worlds/foo.eth/scenes/bafkreiscene/comms",
        "/get-comms-adapter/world-foo.eth",
    ] {
        let headers = signed(
            &key,
            "post",
            path,
            r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#,
        )
        .await;
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        *request.headers_mut() = headers;
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn world_ban_status_invalid_or_unresolved_inputs_are_undetermined() {
    let state = lazy_state(Settings {
        gatekeeper_auth_token: Some("svc".into()),
        ..Settings::for_tests()
    });
    let mut headers = HeaderMap::new();
    headers.insert("authorization", HeaderValue::from_static("Bearer svc"));
    for (world, parcel, address) in [
        ("foo.eth", "0,0", "invalid".to_string()),
        ("", "0,0", wallet().to_string()),
        ("foo.eth", "invalid", wallet().to_string()),
        ("foo.eth", "0,0", wallet().to_string()),
    ] {
        let error = super::moderation::handlers::world_ban_check(
            State(state.clone()),
            headers.clone(),
            Path((world.into(), parcel.into(), address)),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, 503);
    }
}

#[tokio::test]
async fn world_ban_status_store_failure_is_undetermined() {
    let pool = lazy_pool();
    pool.close().await;
    let mut state = comms_state(
        pool,
        Settings {
            gatekeeper_auth_token: Some("svc".into()),
            ..Settings::for_tests()
        },
    );
    state.scenes = Arc::new(ParcelScenes {
        world: "foo.eth".into(),
    });
    let mut headers = HeaderMap::new();
    headers.insert("authorization", HeaderValue::from_static("Bearer svc"));
    let error = super::moderation::handlers::world_ban_check(
        State(Arc::new(state)),
        headers,
        Path(("foo.eth".into(), "0,0".into(), wallet().to_string())),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 503);
}

#[tokio::test]
async fn world_ban_status_uses_requested_parcel_and_completed_ban_result() {
    let Some(pool) = scratch().await else { return };
    let mut state = comms_state(
        pool.clone(),
        Settings {
            gatekeeper_auth_token: Some("svc".into()),
            ..Settings::for_tests()
        },
    );
    let world = format!("{}.dcl.eth", tag());
    state.scenes = Arc::new(ParcelScenes {
        world: world.clone(),
    });
    let state = Arc::new(state);
    let user = wallet();
    let mut headers = HeaderMap::new();
    headers.insert("authorization", HeaderValue::from_static("Bearer svc"));
    let probe = |parcel: &str, address: String| {
        let (state, headers) = (state.clone(), headers.clone());
        let (world, parcel) = (world.clone(), parcel.to_string());
        async move {
            super::moderation::handlers::world_ban_check(
                State(state),
                headers,
                Path((world, parcel, address)),
            )
            .await
            .unwrap()
            .0
        }
    };
    seed_world_scene(&pool, &world, "bafkreiworldscene", &["0,0"]).await;
    seed_world_scene(&pool, &world, "bafkreinewerworldscene", &["1,1"]).await;
    assert_eq!(
        probe("0,0", user.as_str().into()).await,
        serde_json::json!({"isBanned": false})
    );
    state
        .moderation
        .scene_ban("bafkreiworldscene", &user, &wallet(), &[], "Scene", None)
        .await
        .unwrap();
    assert_eq!(
        probe("0,0", user.as_str().to_uppercase()).await,
        serde_json::json!({"isBanned": true})
    );
    assert_eq!(
        probe("1,1", user.as_str().into()).await,
        serde_json::json!({"isBanned": false})
    );
    let mut wrong = HeaderMap::new();
    wrong.insert("authorization", HeaderValue::from_static("Bearer nope"));
    assert_eq!(
        super::moderation::handlers::world_ban_check(
            State(state),
            wrong,
            Path((world, "0,0".into(), user.as_str().into()))
        )
        .await
        .unwrap_err()
        .code,
        401
    );
}

fn ctx(place_id: &str, realm: &str, scene_id: &str, parcel: Option<&str>) -> RoomContext {
    let mut metadata = serde_json::json!({ "realmName": realm, "sceneId": scene_id });
    if let Some(parcel) = parcel {
        metadata["parcel"] = serde_json::json!(parcel);
    }
    RoomContext::from_metadata(&metadata, place_id, "main")
}

#[tokio::test]
async fn a_mutation_reaches_only_the_rooms_of_the_place_it_is_authorized_on() {
    let Some(pool) = scratch().await else { return };
    let mut state = state_with(pool.clone(), Settings::for_tests());
    let genesis = format!("place-genesis-{}", tag());
    let world_place = format!("place-world-{}", tag());
    let world = format!("{}.dcl.eth", tag());
    let realm = crate::world_identity::RealmId::parse(&world).unwrap();
    let parcel = crate::world_identity::Parcel { x: 0, y: 0 };
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(StubScenes {
        room: Ok(crate::rooms::ResolvedRoom {
            realm: realm.clone(),
            scene_id: Some(crate::world_identity::SceneId::parse("bafkreiworld").unwrap()),
            deployment: None,
            room: crate::rooms::worlds_service_scene_room(
                &crate::world_identity::WorldName::parse(&world).unwrap(),
                &crate::world_identity::SceneId::parse("bafkreiworld").unwrap(),
            ),
        }),
        scene: Ok(Some(crate::rooms::ActiveDeployment {
            title: None,
            scene_id: crate::world_identity::SceneId::parse("bafkreiworld").unwrap(),
            parcels: [parcel].into_iter().collect(),
            base: parcel,
            namespace: crate::world_identity::SceneNamespace::new(&realm, parcel, None),
            local: true,
        })),
    });
    seed_place(
        &pool,
        &genesis,
        serde_json::json!({ "world": false, "positions": ["10,20", "10,21"] }),
        "10,20",
    )
    .await;
    seed_place(
        &pool,
        &world_place,
        serde_json::json!({ "world": true, "world_name": world, "positions": ["0,0"] }),
        "0,0",
    )
    .await;
    seed_world_scene(&pool, &world, "bafkreiworld", &["0,0"]).await;

    let rooms = scene::resolve_rooms(
        &state,
        &ctx(&genesis, "main", "bafkreiabc", Some("10,21")),
        &PlaceLookup::new(&state, &genesis, &genesis),
    )
    .await
    .unwrap();
    assert_eq!(rooms, vec!["scene:main:bafkreiabc".to_string()]);
    let err = scene::resolve_rooms(
        &state,
        &ctx(&genesis, "main", "bafkreiabc", Some("99,99")),
        &PlaceLookup::new(&state, &genesis, &genesis),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.code, 400,
        "a parcel outside the authorized place is a mismatch"
    );
    let err = scene::resolve_rooms(
        &state,
        &ctx(&genesis, &world, "bafkreiabc", None),
        &PlaceLookup::new(&state, &genesis, &genesis),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.code, 400,
        "a world context cannot aim at a Genesis place"
    );
    let rooms = scene::resolve_rooms(
        &state,
        &ctx(&world_place, &world, &world, None),
        &PlaceLookup::new(&state, &world_place, &world_place),
    )
    .await
    .unwrap();
    assert_eq!(
        rooms,
        vec![
            format!("world-{world}"),
            crate::rooms::worlds_service_scene_room(
                &crate::world_identity::WorldName::parse(&world).unwrap(),
                &crate::world_identity::SceneId::parse("bafkreiworld").unwrap()
            )
        ],
        "a world-shaped scene id resolves to the active scene"
    );
    let rooms = scene::resolve_rooms(
        &state,
        &RoomContext::from_metadata(&serde_json::json!({}), &world_place, "main"),
        &PlaceLookup::new(&state, &world_place, &world_place),
    )
    .await
    .unwrap();
    assert_eq!(
        rooms.len(),
        2,
        "no realm in the metadata falls back to the place record"
    );
    let err = scene::resolve_rooms(
        &state,
        &ctx("no-such-place", "main", "bafkreiabc", Some("10,20")),
        &PlaceLookup::new(&state, "no-such-place", "no-such-place"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, 400, "an unknown place cannot be bound to a room");
    let unconfigured = state_with(
        pool,
        Settings {
            livekit: super::LiveKit {
                configured: false,
                ..Settings::for_tests().livekit
            },
            ..Settings::for_tests()
        },
    );
    assert!(
        scene::resolve_rooms(
            &unconfigured,
            &ctx("no-such-place", "main", "x", None),
            &PlaceLookup::new(&unconfigured, "no-such-place", "no-such-place")
        )
        .await
        .unwrap()
        .is_empty()
    );
}

/// The moderator gate reads the `platform_user_moderators` flag on every
/// check: a wallet dropped from the refreshed document is refused at once,
/// and the env list applies only while no document is held.
#[tokio::test]
async fn a_revoked_platform_moderator_is_refused_without_a_restart() {
    use super::auth::{ModeratorMode, authorize_moderator};
    use super::moderation::handlers::moderator_creds;
    use crate::shared::feature_flags::Snapshot;
    use crate::shared::signed_fetch::SignedPath;

    fn flags(enabled: bool, variant_enabled: bool, wallets: &str) -> serde_json::Value {
        serde_json::json!({
            "flags": { "dapps-platform_user_moderators": enabled },
            "variants": { "dapps-platform_user_moderators": {
                "name": "list",
                "enabled": variant_enabled,
                "payload": { "type": "string", "value": wallets }
            } }
        })
    }
    async fn admitted(state: &CommsState) -> bool {
        let signed_headers = signed(KEY, "get", "/bans", "{}").await;
        authorize_moderator(
            &moderator_creds(state),
            &signed_headers,
            "get",
            &SignedPath::local("/bans"),
            ModeratorMode::Read,
            None,
            None,
        )
        .await
        .is_ok()
    }

    let wallet = address_of(KEY);
    let other = address_of(OUTSIDER_KEY);
    let state = lazy_state(Settings {
        moderator_addresses: vec![Address::parse(&wallet).unwrap()],
        ..Settings::for_tests()
    });
    assert!(admitted(&state).await, "no flags attached: the env list");

    let snapshot = Arc::new(Snapshot::empty());
    state.set_platform_moderator_flags(snapshot.clone());
    assert!(
        admitted(&state).await,
        "no document fetched yet: the env list"
    );

    snapshot.replace_sourced(
        flags(
            true,
            true,
            &format!("{other},\n{}", wallet.to_uppercase().replace("0X", "0x")),
        ),
        true,
    );
    assert!(admitted(&state).await, "listed in the flag");

    snapshot.replace_sourced(flags(true, true, &other), true);
    assert!(
        !admitted(&state).await,
        "revoked in the flag, though still in the env list"
    );

    snapshot.replace_sourced(flags(false, true, &wallet), true);
    assert!(
        !admitted(&state).await,
        "a disabled flag lists no moderator"
    );

    snapshot.replace_sourced(flags(true, false, &wallet), true);
    assert!(
        !admitted(&state).await,
        "a disabled variant lists no moderator"
    );

    let key = "dapps-platform_user_moderators";
    for (variant, case) in [
        (
            serde_json::Value::Null,
            "a missing variant lists no moderator",
        ),
        (
            serde_json::json!({ "enabled": true, "payload": { "value": ["0x"] } }),
            "a non-string payload lists no moderator",
        ),
        (
            serde_json::json!({ "payload": { "value": wallet.clone() } }),
            "a variant without `enabled` lists no moderator",
        ),
    ] {
        let mut doc = flags(true, true, &wallet);
        let variants = doc["variants"].as_object_mut().unwrap();
        if variant.is_null() {
            variants.remove(key);
        } else {
            variants.insert(key.to_string(), variant);
        }
        snapshot.replace_sourced(doc, true);
        assert!(!admitted(&state).await, "{case}");
    }

    snapshot.replace_sourced(flags(true, true, &wallet), true);
    assert!(admitted(&state).await, "granted again without a restart");
}

#[tokio::test]
async fn the_moderator_routes_need_the_token_or_a_listed_wallet() {
    let Some(pool) = scratch().await else { return };
    let listed = Address::parse(&address_of(KEY)).unwrap();
    let state = state_with(
        pool.clone(),
        Settings {
            moderator_token: Some("mod-token".into()),
            moderator_addresses: vec![listed.clone()],
            ..Settings::for_tests()
        },
    );
    let app = super::router(state.clone());
    let victim = wallet();
    let path = format!("/users/{}/bans", victim.as_str());
    let ban_body = serde_json::json!({ "reason": "spam", "customMessage": "bye" });
    assert_eq!(
        post_json(&app, &path, None, ban_body.clone()).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_json(&app, &path, Some("mod-token"), ban_body.clone()).await,
        StatusCode::BAD_REQUEST,
        "a token write must name its moderator"
    );
    let created = app
        .clone()
        .oneshot(
            Request::post(format!("{path}?moderator=alice.dcl"))
                .header("authorization", "Bearer mod-token")
                .header("content-type", "application/json")
                .body(Body::from(ban_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = body_json(created).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["bannedBy"], "alice.dcl");
    assert_eq!(body["data"]["customMessage"], "bye");
    let again = post_json(
        &app,
        &format!("{path}?moderator=alice.dcl"),
        Some("mod-token"),
        ban_body,
    )
    .await;
    assert_eq!(again, StatusCode::CONFLICT);

    let public = app
        .clone()
        .oneshot(Request::get(&path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, body) = body_json(public).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["isBanned"], true);
    assert!(body["data"]["ban"].get("bannedDeviceId").is_none());

    let signed_list = signed(KEY, "get", "/bans", "{}").await;
    let mut req = Request::get("/bans");
    for (k, v) in signed_list.iter() {
        req = req.header(k, v);
    }
    let (status, body) = body_json(
        app.clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["bannedAddress"] == victim.as_str())
    );
    let outsider = signed(OUTSIDER_KEY, "get", "/bans", "{}").await;
    let mut req = Request::get("/bans");
    for (k, v) in outsider.iter() {
        req = req.header(k, v);
    }
    assert_eq!(
        app.clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    let warn = app
        .clone()
        .oneshot(
            Request::post(format!(
                "/users/{}/warnings?moderator=alice.dcl",
                victim.as_str()
            ))
            .header("authorization", "Bearer mod-token")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"reason":"be nice"}"#))
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(warn.status(), StatusCode::CREATED);
    let warnings = app
        .clone()
        .oneshot(
            Request::get(format!("/users/{}/warnings", victim.as_str()))
                .header("authorization", "Bearer mod-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = body_json(warnings).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["reason"], "be nice");

    let lifted = app
        .clone()
        .oneshot(
            Request::delete(format!("{path}?moderator=alice.dcl"))
                .header("authorization", "Bearer mod-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(lifted.status(), StatusCode::NO_CONTENT);
    let lifted_again = app
        .oneshot(
            Request::delete(format!("{path}?moderator=alice.dcl"))
                .header("authorization", "Bearer mod-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (status, body) = body_json(lifted_again).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "Not Found");
}

/// The service route shows a privacy change in the private-messages room:
/// a present participant gets its metadata merged, before and after the
/// write when tightening; a tightening the room refuses stores nothing; a
/// loosening the room refuses is stored. Each room failure is counted.
#[tokio::test(flavor = "current_thread")]
async fn the_private_messages_privacy_patch_reaches_the_room_or_is_refused() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let failures = || {
        series
            .render()
            .lines()
            .filter(|line| !line.starts_with('#'))
            .find_map(|line| {
                line.strip_prefix("comms_private_messages_privacy_room_failures_total ")?
                    .parse::<f64>()
                    .ok()
            })
    };
    let room = Arc::new(PrivateRoomFixture::default());
    let (settings, _room_task) = private_room_settings(room.clone()).await;
    let state = lazy_state(settings);
    let me = wallet();
    let patch = |privacy: &str| {
        voice::patch_private_messages_privacy(
            State(state.clone()),
            Path(me.as_str().into()),
            Json(voice::PrivateMessagesPrivacyBody {
                private_messages_privacy: Some(privacy.into()),
            }),
        )
    };
    let stored = || async { state.social.private_messages_privacy(&me).await.unwrap() };

    *room.participant.lock() = Some(serde_json::json!({
        "identity": me.as_str(),
        "metadata": r#"{"name":"peer","private_messages_privacy":"all"}"#,
    }));
    let Json(tightened) = patch("only_friends").await.unwrap();
    assert_eq!(tightened["private_messages_privacy"], "only_friends");
    assert_eq!(stored().await, "only_friends");
    let updates = std::mem::take(&mut *room.updates.lock());
    assert_eq!(updates.len(), 2, "shown before and after the write");
    for update in &updates {
        assert_eq!(update["room"], "private-messages");
        assert_eq!(update["identity"], me.as_str());
        let metadata: serde_json::Value =
            serde_json::from_str(update["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(
            metadata,
            serde_json::json!({ "name": "peer", "private_messages_privacy": "only_friends" })
        );
    }

    let Json(_) = patch("all").await.unwrap();
    assert_eq!(failures(), None);
    room.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    room.updates.lock().clear();
    let refused = patch("only_friends").await.unwrap_err();
    assert_eq!(refused.code, 500);
    assert_eq!(stored().await, "all", "a refused tightening stores nothing");
    assert_eq!(failures(), Some(1.0));

    state
        .social
        .set_private_messages_privacy(&me, "only_friends")
        .await
        .unwrap();
    let Json(loosened) = patch("all").await.unwrap();
    assert_eq!(loosened["private_messages_privacy"], "all");
    assert_eq!(
        stored().await,
        "all",
        "a loosening the room refuses is stored"
    );
    assert!(room.updates.lock().is_empty());
    assert_eq!(failures(), Some(2.0));
}

#[tokio::test]
async fn the_private_messages_token_carries_the_merged_privacy_default_and_the_patch_moves_it() {
    let Some(pool) = scratch().await else { return };
    let room = Arc::new(PrivateRoomFixture::default());
    let (settings, _room_task) = private_room_settings(room.clone()).await;
    let state = state_with(pool.clone(), settings);
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let headers = signed(
        &key,
        "get",
        "/private-messages/token",
        r#"{"signer":"dcl:explorer"}"#,
    )
    .await;
    let Json(resp) = voice::private_messages_token(
        State(state.clone()),
        at("/private-messages/token"),
        headers.clone(),
        writes_on(),
    )
    .await
    .unwrap();
    let claims = super::livekit::decode_jwt_payload(
        resp["adapter"]
            .as_str()
            .unwrap()
            .split("access_token=")
            .nth(1)
            .unwrap(),
    );
    assert_eq!(claims["video"]["room"], "private-messages");
    assert_eq!(claims["video"]["canPublish"], false);
    assert_eq!(
        claims["metadata"], r#"{"private_messages_privacy":"all"}"#,
        "a wallet without settings reads all (upstream social-service-ea and the old gatekeeper)"
    );
    let Json(patched) = voice::patch_private_messages_privacy(
        State(state.clone()),
        Path(me.as_str().to_uppercase()),
        Json(voice::PrivateMessagesPrivacyBody {
            private_messages_privacy: Some("ONLY_FRIENDS".into()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(patched["private_messages_privacy"], "only_friends");
    assert!(
        room.updates.lock().is_empty(),
        "a wallet outside the room is stored without a room update"
    );
    let Json(resp) = voice::private_messages_token(
        State(state.clone()),
        at("/private-messages/token"),
        headers.clone(),
        writes_on(),
    )
    .await
    .unwrap();
    let claims = super::livekit::decode_jwt_payload(
        resp["adapter"]
            .as_str()
            .unwrap()
            .split("access_token=")
            .nth(1)
            .unwrap(),
    );
    assert_eq!(
        claims["metadata"],
        r#"{"private_messages_privacy":"only_friends"}"#
    );
    let bad = voice::patch_private_messages_privacy(
        State(state.clone()),
        Path(me.as_str().into()),
        Json(voice::PrivateMessagesPrivacyBody {
            private_messages_privacy: Some("friends".into()),
        }),
    )
    .await;
    assert_eq!(bad.unwrap_err().code, 400);
    let unsigned_signer = signed(&key, "get", "/private-messages/token", "{}").await;
    assert_eq!(
        voice::private_messages_token(
            State(state.clone()),
            at("/private-messages/token"),
            unsigned_signer,
            writes_on(),
        )
        .await
        .unwrap_err()
        .code,
        400,
        "the DM token is explorer-signed only"
    );
    state
        .moderation
        .create_ban(CreateBan {
            banned_address: me.clone(),
            banned_by: "m".into(),
            reason: "r".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: None,
        })
        .await
        .unwrap();
    let err = voice::private_messages_token(
        State(state),
        at("/private-messages/token"),
        headers,
        writes_on(),
    )
    .await
    .unwrap_err();
    assert_eq!((err.code, err.message.as_str()), (403, PLATFORM_BANNED_MSG));
}

/// The social switch as its gate hands it to a handler, on.
fn writes_on() -> Option<axum::Extension<crate::writes::Switch>> {
    Some(axum::Extension(crate::writes::Switch(true)))
}

async fn connections_for(pool: &PgPool, address: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM social.player_connections WHERE address = $1")
        .bind(address)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The DM token's connection record is a social write: off, the token
/// still mints and nothing is recorded; on, the connection is stored.
#[tokio::test]
async fn the_private_messages_token_records_the_connection_only_while_social_writes_go_through() {
    let Some(pool) = scratch().await else { return };
    let state = state_with(pool.clone(), Settings::for_tests());
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let headers = signed(
        &key,
        "get",
        "/private-messages/token",
        r#"{"signer":"dcl:explorer"}"#,
    )
    .await;
    let mint = |switch| {
        voice::private_messages_token(
            State(state.clone()),
            at("/private-messages/token"),
            headers.clone(),
            switch,
        )
    };
    for switch in [None, Some(axum::Extension(crate::writes::Switch(false)))] {
        assert!(
            mint(switch).await.is_ok(),
            "the token mints whatever the switch"
        );
    }
    assert_eq!(
        connections_for(&pool, me.as_str()).await,
        0,
        "off: nothing recorded"
    );
    assert!(mint(writes_on()).await.is_ok());
    assert_eq!(connections_for(&pool, me.as_str()).await, 1);
}

/// The scene adapter's connection record is a social write too: off, the
/// adapter still mints and nothing is recorded.
#[tokio::test]
async fn the_scene_adapter_records_the_connection_only_while_social_writes_go_through() {
    let Some(pool) = scratch().await else { return };
    let state = genesis_state(pool.clone());
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let scene_id = format!("bafkrei{}", tag());
    let headers = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", &scene_id, Some("dev-held")),
    )
    .await;
    let mint = |switch| {
        handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers.clone(),
            switch,
            axum::body::Bytes::new(),
        )
    };
    for switch in [None, Some(axum::Extension(crate::writes::Switch(false)))] {
        assert!(
            mint(switch).await.is_ok(),
            "the adapter mints whatever the switch"
        );
    }
    assert_eq!(
        connections_for(&pool, me.as_str()).await,
        0,
        "off: nothing recorded"
    );
    assert!(mint(writes_on()).await.is_ok());
    assert_eq!(connections_for(&pool, me.as_str()).await, 1);
}

#[tokio::test]
async fn private_media_is_retained_until_join_and_follows_the_webhook_lifecycle() {
    let Some(pool) = scratch().await else { return };
    let (settings, media) = webhook_voice_settings().await;
    let state = state_with(pool.clone(), settings);
    let (a, b, c) = (wallet(), wallet(), wallet());
    let call = Uuid::new_v4();
    assert!(
        state
            .voice_db
            .create_private_call(call, &a, &b)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        state.voice_db.is_private_room_active(call).await.unwrap(),
        "two fresh not_connected participants count as present within the initial TTL"
    );
    assert_eq!(
        state
            .voice_db
            .join_user_to_active_call(a.as_str(), call)
            .await
            .unwrap(),
        PrivateJoin::Joined { old_call: call }
    );
    assert_eq!(
        state
            .voice_db
            .join_user_to_active_call(c.as_str(), call)
            .await
            .unwrap(),
        PrivateJoin::NotInRoom
    );
    let second = Uuid::new_v4();
    let displaced = state
        .voice_db
        .create_private_call(second, &a, &c)
        .await
        .unwrap();
    assert_eq!(
        displaced,
        Vec::<Uuid>::new(),
        "issuing a grant preserves existing media until the new room is actually joined"
    );
    assert_eq!(state.voice_db.active_call_of(&a).await.unwrap(), Some(call));
    assert_eq!(state.voice_db.active_call_of(&b).await.unwrap(), Some(call));
    voice::handle_private_participant_joined(&state, a.as_str(), second)
        .await
        .unwrap();
    voice::handle_private_participant_left(
        &state,
        a.as_str(),
        second,
        voice::DisconnectReason::UnknownReason,
    )
    .await
    .unwrap();
    assert_eq!(
        state
            .voice_db
            .participants_in(second)
            .await
            .unwrap()
            .iter()
            .find(|p| p.address == a.as_str())
            .unwrap()
            .status,
        "connection_interrupted"
    );
    voice::handle_private_participant_left(
        &state,
        c.as_str(),
        second,
        voice::DisconnectReason::ClientInitiated,
    )
    .await
    .unwrap();
    assert!(!state.voice_db.is_private_room_active(second).await.unwrap());
    let to_destroy = state.voice_db.delete_expired_private_calls().await.unwrap();
    assert!(
        !to_destroy.contains(&second),
        "a room a participant left voluntarily was already torn down by the leave"
    );
    assert!(
        state
            .voice_db
            .participants_in(second)
            .await
            .unwrap()
            .is_empty(),
        "the left call and its participants are swept"
    );
    assert!(matches!(
        state
            .voice_db
            .delete_private_call_if_member(Some(second), &a)
            .await,
        Err(super::voice::db::DeleteRoomError::RoomDoesNotExist)
    ));
    let third = Uuid::new_v4();
    state
        .voice_db
        .create_private_call(third, &a, &b)
        .await
        .unwrap();
    let mut ended = voice::end_private_voice_chat_by(&state, &third.to_string(), &b)
        .await
        .unwrap()
        .users;
    ended.sort();
    let mut expected = vec![a.as_str().to_string(), b.as_str().to_string()];
    expected.sort();
    assert_eq!(ended, expected);
    assert_eq!(
        voice::end_private_voice_chat_by(&state, &third.to_string(), &b)
            .await
            .unwrap_err()
            .code,
        404
    );
    media.abort();
}

#[tokio::test]
async fn a_community_room_lives_while_a_moderator_is_present_and_sweeps_otherwise() {
    let Some(pool) = scratch().await else { return };
    let directory = Arc::new(crate::interfaces::test_support::StubDirectory::default());
    let (settings, media) = webhook_voice_settings().await;
    let mut state = comms_state(pool.clone(), settings);
    state.social = directory.clone();
    let state = Arc::new(state);
    let community = seed_community(&pool).await;
    let (moderator, member) = (wallet(), wallet());
    sqlx::query("INSERT INTO social.community_members (community_id, member_address, role) VALUES ($1, $2, 'member')")
        .bind(community)
        .bind(&member)
        .execute(&pool)
        .await
        .unwrap();
    state
        .voice_db
        .join_user_to_community_room(community, &moderator, true)
        .await
        .unwrap();
    state
        .voice_db
        .join_user_to_community_room(community, &member, false)
        .await
        .unwrap();
    voice::handle_community_participant_joined(
        &state,
        moderator.as_str(),
        community,
        Some("PA_mod"),
    )
    .await
    .unwrap();
    voice::handle_community_participant_joined(
        &state,
        member.as_str(),
        community,
        Some("PA_member"),
    )
    .await
    .unwrap();
    let Json(status) =
        voice::community_voice_chat_status(State(state.clone()), Path(community.to_string()))
            .await
            .unwrap();
    assert_eq!(
        (
            status.active,
            status.participant_count,
            status.moderator_count
        ),
        (true, 2, 1)
    );
    let bulk = state
        .voice_db
        .bulk_community_status(&[community, CommunityId::new()])
        .await
        .unwrap();
    assert_eq!(bulk.get(&community), Some(&(2, 1)));
    assert!(
        state
            .voice_db
            .is_user_in_any_community_voice_chat(&member)
            .await
            .unwrap()
    );
    assert!(
        state
            .voice_db
            .all_active_community_voice_chats()
            .await
            .unwrap()
            .iter()
            .any(|c| c.community_id == community)
    );

    voice::handle_community_participant_left(
        &state,
        moderator.as_str(),
        community,
        voice::DisconnectReason::ClientInitiated,
        Some("PA_stale"),
        None,
        "stale-leave",
    )
    .await
    .unwrap();
    assert_eq!(
        state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .len(),
        2,
        "a leave from a previous session is ignored"
    );
    voice::handle_community_participant_left(
        &state,
        moderator.as_str(),
        community,
        voice::DisconnectReason::ClientInitiated,
        Some("PA_mod"),
        None,
        "mod-leave",
    )
    .await
    .unwrap();
    assert!(
        state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .is_empty(),
        "the last moderator leaving tears the room down"
    );
    {
        let events = directory.community_events.lock();
        assert_eq!(
            events.len(),
            1,
            "the ended event crosses the social seam once"
        );
        assert_eq!(events[0]["subType"], "community-streaming-ended");
    }

    state
        .voice_db
        .join_user_to_community_room(community, &member, false)
        .await
        .unwrap();
    assert!(
        state
            .voice_db
            .delete_expired_community_voice_chats()
            .await
            .unwrap()
            .contains(&community),
        "a room without a moderator row is swept"
    );
    let Json(status) =
        voice::community_voice_chat_status(State(state.clone()), Path(community.to_string()))
            .await
            .unwrap();
    assert!(!status.active);
    voice::expire_voice_chats(&state).await.unwrap();
    media.abort();
}

/// What the worlds access log is in `serve`: records every event the
/// webhook hands over, so the test sees that only verified ones arrive.
#[derive(Default)]
struct RecordingSink(parking_lot::Mutex<Vec<(String, String, String)>>);

impl super::events::RoomEventSink for RecordingSink {
    fn observe_room_event(&self, event: &crate::protocol::bus::room_events::RoomEvent) {
        use crate::protocol::bus::room_events::RoomEventKind;
        let kind = match event.kind() {
            RoomEventKind::Joined => "participant_joined",
            RoomEventKind::Left => "participant_left",
            _ => return,
        };
        self.0
            .lock()
            .push((kind.to_string(), event.room.clone(), event.identity.clone()));
    }
}

async fn post_webhook(app: &axum::Router, authorization: Option<&str>, body: &[u8]) -> StatusCode {
    let mut req =
        Request::post("/livekit-webhook").header("content-type", "application/webhook+json");
    if let Some(a) = authorization {
        req = req.header("authorization", a);
    }
    app.clone()
        .oneshot(req.body(Body::from(body.to_vec())).unwrap())
        .await
        .unwrap()
        .status()
}

/// Tests with valid lobby events supply explicit authoritative catalogue identity.
fn known_lobby_scenes(name: &str) -> StubScenes {
    let world = crate::world_identity::WorldName::parse(name).unwrap();
    StubScenes {
        room: Ok(crate::rooms::ResolvedRoom {
            room: crate::rooms::worlds_service_world_room(&world),
            realm: crate::world_identity::RealmId::World(world),
            scene_id: None,
            deployment: None,
        }),
        scene: Ok(None),
    }
}

/// One handler serves the SFU (`worlds::core::webhook` had a second, always
/// verifying, while this one skipped verification on the dev credentials and
/// still fed the worlds sink): it verifies always and answers 503 while
/// LiveKit is not configured, so the sink only ever sees a verified event.
#[tokio::test]
async fn the_livekit_webhook_verifies_always_and_feeds_the_worlds_sink_verified_events_only() {
    use super::webhook::test_support::webhook_jwt;
    let body = serde_json::json!({ "id": "verified-join", "createdAt": 1718900000, "event": "participant_joined", "room": { "name": "world-w.dcl.eth" }, "participant": { "identity": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sid": "PA_verified" } });
    let body = serde_json::to_vec(&body).unwrap();
    let sink = Arc::new(RecordingSink::default());
    let settings = Settings::for_tests();
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let state = Arc::new(
        CommsState::new(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(known_lobby_scenes("w.dcl.eth")),
            Arc::new(crate::presence::Presence::new()),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        )
        .with_room_event_sink(sink.clone()),
    );
    let app = super::router(state.clone());
    // The worlds host's copy (`serve` nests it under `/worlds-content-server`).
    let worlds_app =
        axum::Router::new().nest("/worlds-content-server", super::webhook_router(state));
    let worlds_post = |authorization: Option<String>| {
        let mut req = Request::post("/worlds-content-server/livekit-webhook")
            .header("content-type", "application/webhook+json");
        if let Some(a) = authorization {
            req = req.header("authorization", a);
        }
        let req = req.body(Body::from(body.clone())).unwrap();
        let app = worlds_app.clone();
        async move { app.oneshot(req).await.unwrap().status() }
    };
    assert_eq!(worlds_post(None).await, StatusCode::UNAUTHORIZED);

    assert_eq!(
        post_webhook(&app, None, &body).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_webhook(
            &app,
            Some(&webhook_jwt(&body, &key, "not-the-livekit-secret")),
            &body
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    assert!(
        sink.0.lock().is_empty(),
        "an unverified event never reaches the worlds sink"
    );
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&body, &key, &secret)), &body).await,
        StatusCode::OK
    );
    assert_eq!(
        sink.0.lock().as_slice(),
        &[(
            "participant_joined".to_string(),
            "world-w.dcl.eth".to_string(),
            "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()
        )]
    );
    assert_eq!(
        worlds_post(Some(webhook_jwt(&body, &key, &secret))).await,
        StatusCode::OK
    );

    let dev = Settings {
        livekit: super::LiveKit {
            configured: false,
            ..Settings::for_tests().livekit
        },
        ..Settings::for_tests()
    };
    let dev_sink = Arc::new(RecordingSink::default());
    let dev_state = Arc::new(
        CommsState::new(
            pool,
            Outbound::for_tests(),
            dev,
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(known_lobby_scenes("w.dcl.eth")),
            Arc::new(crate::presence::Presence::new()),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        )
        .with_room_event_sink(dev_sink.clone()),
    );
    let dev_app = super::router(dev_state);
    assert_eq!(
        post_webhook(&dev_app, None, &body).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "the dev-credential fallback signs nothing a real SFU sends"
    );
    assert_eq!(
        post_webhook(&dev_app, Some(&webhook_jwt(&body, &key, &secret)), &body).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(dev_sink.0.lock().is_empty());
}

/// What worlds' `CoreState` is in `serve` since the webhook split: the
/// access-log half only, one `(action, world, identity)` row per join or
/// leave on a worlds room.
#[derive(Default)]
struct AccessLogSink(parking_lot::Mutex<Vec<(String, String, String)>>);

impl super::events::RoomEventSink for AccessLogSink {
    fn observe_room_event(&self, event: &crate::protocol::bus::room_events::RoomEvent) {
        use crate::protocol::bus::room_events::{RoomEventKind, RoomType};
        if event.room_type() != RoomType::World {
            return;
        }
        let action = match event.kind() {
            RoomEventKind::Joined => "join",
            RoomEventKind::Left => "leave",
            _ => return,
        };
        self.0.lock().push((
            action.to_string(),
            event.realm_name.clone(),
            event.identity.clone(),
        ));
    }
}

/// What social's presence-badge store is in `serve`: every verified
/// participant event, by `(event id, session)`; `fail` refuses the next one.
#[derive(Default)]
struct RecordingStore {
    events: parking_lot::Mutex<Vec<(String, String)>>,
    fail: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl super::events::RoomEventStore for RecordingStore {
    fn receivers(&self) -> super::events::RoomEventReceivers {
        super::events::RoomEventReceivers::BADGES
    }

    async fn store_room_event(
        &self,
        event: &crate::protocol::bus::room_events::RoomEvent,
        receiver: super::events::RoomEventReceiver,
    ) -> anyhow::Result<()> {
        assert_eq!(receiver, super::events::RoomEventReceiver::Badges);
        if self.fail.swap(false, std::sync::atomic::Ordering::SeqCst) {
            anyhow::bail!("database unavailable");
        }
        self.events
            .lock()
            .push((event.event_id.clone(), event.participant_sid.clone()));
        Ok(())
    }
}

type WebhookPost =
    Box<dyn Fn(&str, &str, &str, i64) -> futures::future::BoxFuture<'static, StatusCode>>;

/// A webhook on a world room with the access-log sink and a recording store;
/// the returned poster signs and sends `(id, kind, sid, createdAt)`.
async fn room_event_store_app()
-> Option<(WebhookPost, Arc<AccessLogSink>, Arc<RecordingStore>, PgPool)> {
    use super::webhook::test_support::webhook_jwt;
    use crate::world_identity::WorldName;
    let room = crate::rooms::worlds_service_world_room(&WorldName::parse("alice.dcl.eth").unwrap());
    let settings = Settings::for_tests();
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let pool = crate::db::scratch::isolated_pool(4).await?;
    let sink = Arc::new(AccessLogSink::default());
    let store = Arc::new(RecordingStore::default());
    let mut state = CommsState::new(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        None,
        None,
        Arc::new(StubPolicy::default()),
        Arc::new(known_lobby_scenes("alice.dcl.eth")),
        Arc::new(crate::presence::Presence::new()),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    )
    .with_room_event_sink(sink.clone())
    .with_room_event_store(store.clone());
    let roster = super::webhook::test_support::live_participants(&mut state).await;
    let state = Arc::new(state);
    let app = super::router(state);
    let post: WebhookPost = Box::new(move |id, kind, sid, at| {
        if kind == "participant_joined" {
            roster.lock().insert(
                room.clone(),
                serde_json::json!({"identity":"0xabc","sid":sid,"state":"ACTIVE"}),
            );
        }
        let body = serde_json::to_vec(&serde_json::json!({ "id": id, "createdAt": at, "event": kind, "room": { "name": room,"sid":"RM_store" }, "participant": { "identity": "0xabc", "sid": sid, "metadata": "{}" } })).unwrap();
        let jwt = webhook_jwt(&body, &key, &secret);
        let app = app.clone();
        Box::pin(async move { post_webhook(&app, Some(&jwt), &body).await })
    });
    Some((post, sink, store, pool))
}

/// A reconnect's old leave arrives after the new join: comms' own session
/// ordering skips it, the store still receives it, and a failed store is a
/// 503 so LiveKit delivers the event again.
#[tokio::test]
async fn the_room_event_store_receives_superseded_session_events_and_fails_the_webhook() {
    let Some((post, sink, store, pool)) = room_event_store_app().await else {
        return;
    };
    for (id, kind, sid, at) in [
        ("old-join", "participant_joined", "PA_old", 1718900000),
        ("new-join", "participant_joined", "PA_new", 1718900001),
        ("old-leave", "participant_left", "PA_old", 1718900002),
    ] {
        assert_eq!(post(id, kind, sid, at).await, StatusCode::OK);
    }
    assert_eq!(
        sink.0.lock().len(),
        2,
        "the access log keeps comms' ordering"
    );
    let stored = |id: &str, sid: &str| (id.to_string(), sid.to_string());
    assert_eq!(
        store.events.lock().as_slice(),
        &[
            stored("old-join", "PA_old"),
            stored("new-join", "PA_new"),
            stored("old-leave", "PA_old")
        ]
    );

    let leave = || post("new-leave", "participant_left", "PA_new", 1718900003);
    store.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(leave().await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(sink.0.lock().len(), 2, "nothing applied yet");
    assert_eq!(leave().await, StatusCode::SERVICE_UNAVAILABLE);
    sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='new-leave'").execute(&pool).await.unwrap();
    assert_eq!(leave().await, StatusCode::OK);
    assert_eq!(sink.0.lock().len(), 3);
    assert_eq!(
        store.events.lock().last(),
        Some(&stored("new-leave", "PA_new"))
    );
}

/// A leave whose store failed is still logged once when its redelivery
/// follows the reconnect's join; a superseded leave's failed store (its
/// tombstone already kept) is retried; an applied event's redelivery is not
/// stored again.
#[tokio::test]
async fn the_room_event_store_retries_failed_leaves_and_skips_duplicates() {
    let Some((post, sink, store, pool)) = room_event_store_app().await else {
        return;
    };
    let fail = || store.fail.store(true, std::sync::atomic::Ordering::SeqCst);
    let stored = || store.events.lock().len();
    let leaves = || {
        sink.0
            .lock()
            .iter()
            .filter(|(action, ..)| action == "leave")
            .count()
    };
    assert_eq!(
        post("a-join", "participant_joined", "PA_a", 1718900000).await,
        StatusCode::OK
    );
    assert_eq!(
        post("a-join", "participant_joined", "PA_a", 1718900000).await,
        StatusCode::OK
    );
    assert_eq!(stored(), 1, "a duplicate is not stored again");

    fail();
    assert_eq!(
        post("a-leave", "participant_left", "PA_a", 1718900001).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        post("b-join", "participant_joined", "PA_b", 1718900002).await,
        StatusCode::OK
    );
    sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='a-leave'").execute(&pool).await.unwrap();
    assert_eq!(
        post("a-leave", "participant_left", "PA_a", 1718900001).await,
        StatusCode::OK
    );
    assert_eq!(leaves(), 1, "the redelivered leave reaches the access log");
    assert_eq!(
        post("a-leave", "participant_left", "PA_a", 1718900001).await,
        StatusCode::OK
    );
    assert_eq!(leaves(), 1, "only once");
    assert_eq!(
        store.events.lock().as_slice(),
        &[
            ("a-join".into(), "PA_a".into()),
            ("b-join".into(), "PA_b".into()),
            ("a-leave".into(), "PA_a".into()),
        ],
        "the failed attempt stores nothing and each accepted event is stored once"
    );

    assert_eq!(
        post("c-join", "participant_joined", "PA_c", 1718900004).await,
        StatusCode::OK
    );
    fail();
    assert_eq!(
        post("b-leave", "participant_left", "PA_b", 1718900005).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "a superseded leave's failed store is retried"
    );
    sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='b-leave'").execute(&pool).await.unwrap();
    assert_eq!(
        post("b-leave", "participant_left", "PA_b", 1718900005).await,
        StatusCode::OK
    );
    assert_eq!(
        store.events.lock().last(),
        Some(&("b-leave".to_string(), "PA_b".to_string()))
    );
    assert_eq!(
        leaves(),
        1,
        "comms' ordering still skips it in the access log"
    );
}

/// The webhook feeds the live presence itself, then hands the event to the
/// access-log sink: a join counts the wallet in the world and logs one
/// `join`, its leave drops it and logs one `leave`.
#[tokio::test]
async fn webhook_invalidates_occupancy_and_preserves_access_log_ordering() {
    use super::webhook::test_support::webhook_jwt;
    use crate::world_identity::WorldName;
    let room = crate::rooms::worlds_service_world_room(&WorldName::parse("alice.dcl.eth").unwrap());
    let event = |kind: &str, identity: &str| {
        serde_json::to_vec(&serde_json::json!({ "id": format!("{kind}:{identity}"), "createdAt": 1718900000, "event": kind, "room": { "name": room,"sid":"RM_occupancy" }, "participant": { "identity": identity, "sid": format!("PA_{identity}"), "metadata": "{}" } })).unwrap()
    };
    let settings = Settings::for_tests();
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let sink = Arc::new(AccessLogSink::default());
    let mut state = CommsState::new(
        pool,
        Outbound::for_tests(),
        settings,
        None,
        None,
        Arc::new(StubPolicy::default()),
        Arc::new(known_lobby_scenes("alice.dcl.eth")),
        Arc::new(crate::presence::Presence::new()),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    )
    .with_room_event_sink(sink.clone());
    let roster = super::webhook::test_support::live_participants(&mut state).await;
    let state = Arc::new(state);
    let app = super::router(state.clone());
    let row = |action: &str, identity: &str| {
        (
            action.to_string(),
            "alice.dcl.eth".to_string(),
            identity.to_string(),
        )
    };

    let joined = event("participant_joined", "0xabc");
    let first_jwt = webhook_jwt(&joined, &key, &secret);
    let (first, duplicate) = tokio::join!(
        post_webhook(&app, Some(&first_jwt), &joined),
        post_webhook(&app, Some(&first_jwt), &joined)
    );
    assert_eq!((first, duplicate), (StatusCode::OK, StatusCode::OK));
    assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
    assert_eq!(sink.0.lock().as_slice(), &[row("join", "0xabc")]);
    // Concurrent redelivery of one verified event applies no second access row.
    let jwt = webhook_jwt(&joined, &key, &secret);
    let (a, b) = tokio::join!(
        post_webhook(&app, Some(&jwt), &joined),
        post_webhook(&app, Some(&jwt), &joined)
    );
    assert_eq!((a, b), (StatusCode::OK, StatusCode::OK));
    assert_eq!(sink.0.lock().as_slice(), &[row("join", "0xabc")]);

    // Server events still reach the access sink without consuming a player's seat.
    for kind in ["participant_joined", "participant_left"] {
        let body = event(kind, "authoritative-server");
        assert_eq!(
            post_webhook(&app, Some(&webhook_jwt(&body, &key, &secret)), &body).await,
            StatusCode::OK
        );
        assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
    }
    assert_eq!(
        sink.0.lock().as_slice(),
        &[
            row("join", "0xabc"),
            row("join", "authoritative-server"),
            row("leave", "authoritative-server")
        ]
    );

    let left = event("participant_left", "0xabc");
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&left, &key, &secret)), &left).await,
        StatusCode::OK
    );
    assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
    assert_eq!(
        sink.0.lock().as_slice(),
        &[
            row("join", "0xabc"),
            row("join", "authoritative-server"),
            row("leave", "authoritative-server"),
            row("leave", "0xabc")
        ]
    );
    // An unseen join from the same second cannot resurrect a SID that left.
    let stale = serde_json::to_vec(&serde_json::json!({"id": "late-join",
        "createdAt": 1718900000, "event": "participant_joined",
        "room": {"name": room,"sid":"RM_occupancy"}, "participant": {"identity": "0xabc", "sid": "PA_0xabc", "metadata": "{}"}}))
    .unwrap();
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&stale, &key, &secret)), &stale).await,
        StatusCode::OK
    );
    assert_eq!(
        sink.0.lock().as_slice(),
        &[
            row("join", "0xabc"),
            row("join", "authoritative-server"),
            row("leave", "authoritative-server"),
            row("leave", "0xabc")
        ]
    );
    assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
    let invalid = br#"{"event":"participant_joined"}"#;
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(invalid, &key, &secret)), invalid).await,
        StatusCode::BAD_REQUEST
    );
    let non_world = serde_json::to_vec(
        &serde_json::json!({"id": "non-world", "createdAt": 1718900001,
        "event": "participant_joined", "room": {"name": "unrelated"},
        "participant": {"identity": "0xabc", "sid": "PA_other"}}),
    )
    .unwrap();
    assert_eq!(
        post_webhook(
            &app,
            Some(&webhook_jwt(&non_world, &key, &secret)),
            &non_world
        )
        .await,
        StatusCode::OK
    );
    assert_eq!(
        sink.0.lock().as_slice(),
        &[
            row("join", "0xabc"),
            row("join", "authoritative-server"),
            row("leave", "authoritative-server"),
            row("leave", "0xabc")
        ]
    );

    // A real dispatch failure (unavailable database) is non-2xx and is not
    // recorded as applied, so a later LiveKit attempt can perform the work.
    let ingress = serde_json::to_vec(
        &serde_json::json!({"id": "retry-ingress", "createdAt": 1718900002,
        "event": "ingress_started", "ingressInfo": {"ingressId": "IN_test"}}),
    )
    .unwrap();
    let unavailable = super::router(Arc::new(comms_state(lazy_pool(), Settings::for_tests())));
    for _ in 0..2 {
        assert_eq!(
            post_webhook(
                &unavailable,
                Some(&webhook_jwt(&ingress, &key, &secret)),
                &ingress
            )
            .await,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    // SID ordering still gates sink delivery. No webhook alone establishes
    // a successful complete membership observation.
    // Positive current-session evidence selects PA_B in either delivery order.
    for (case, deliveries) in [
        vec![
            ("join-a", "participant_joined", "PA_A", 100),
            ("join-b", "participant_joined", "PA_B", 200),
            ("left-a", "participant_left", "PA_A", 150),
        ],
        vec![
            ("join-a", "participant_joined", "PA_A", 300),
            ("join-b", "participant_joined", "PA_B", 300),
            ("left-a", "participant_left", "PA_A", 300),
        ],
        vec![
            ("join-b", "participant_joined", "PA_B", 400),
            ("join-a", "participant_joined", "PA_A", 400),
            ("left-a", "participant_left", "PA_A", 400),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        roster.lock().insert(room.clone(),serde_json::json!({"identity":format!("wallet{case}"),"sid":format!("PA_B-{case}"),"state":"ACTIVE"}));
        for (id, kind, sid, at) in deliveries {
            let body = serde_json::to_vec(&serde_json::json!({"id": format!("case{case}-{id}"), "createdAt": at,
                "event": kind, "room": {"name": room,"sid":"RM_occupancy"}, "participant": {"identity": format!("wallet{case}"), "sid": format!("{sid}-{case}")}})).unwrap();
            assert_eq!(
                post_webhook(&app, Some(&webhook_jwt(&body, &key, &secret)), &body).await,
                StatusCode::OK
            );
            assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
        }
        let end = serde_json::to_vec(&serde_json::json!({"id": format!("end{case}"), "createdAt": 500,
            "event": "participant_left", "room": {"name": room,"sid":"RM_occupancy"}, "participant": {"identity": format!("wallet{case}"), "sid": format!("PA_B-{case}")}})).unwrap();
        assert_eq!(
            post_webhook(&app, Some(&webhook_jwt(&end, &key, &secret)), &end).await,
            StatusCode::OK
        );
        assert_eq!(state.presence.world_participant_count("alice.dcl.eth"), 0);
    }
    // Exact host exclusion also separates coordinator keys from retained case variants.
    let before = sink.0.lock().len();
    for (index, kind, identity, expected) in [
        (0, "participant_joined", "AUTHORITATIVE-SERVER", 0),
        (1, "participant_joined", "authoritative-server", 0),
        (2, "participant_left", "authoritative-server", 0),
        (3, "participant_left", "AUTHORITATIVE-SERVER", 0),
    ] {
        if kind == "participant_joined" {
            roster.lock().insert(room.clone(),serde_json::json!({"identity":identity,"sid":format!("PA_case_{identity}"),"state":"ACTIVE"}));
        }
        let body = serde_json::to_vec(&serde_json::json!({
            "id": format!("case-collision-{index}"), "createdAt": 1718900010 + index,
            "event": kind, "room": {"name": room,"sid":"RM_occupancy"},
            "participant": {"identity": identity, "sid": format!("PA_case_{identity}"), "metadata": "{}"}
        })).unwrap();
        assert_eq!(
            post_webhook(&app, Some(&webhook_jwt(&body, &key, &secret)), &body).await,
            StatusCode::OK
        );
        assert_eq!(
            state.presence.world_participant_count("alice.dcl.eth"),
            expected
        );
    }
    assert_eq!(
        &sink.0.lock()[before..],
        &[
            row("join", "AUTHORITATIVE-SERVER"),
            row("join", "authoritative-server"),
            row("leave", "authoritative-server"),
            row("leave", "AUTHORITATIVE-SERVER")
        ]
    );
}

/// Every world mint uses the same player count: the server takes no slot,
/// while a streamer or Cast participant fills the remaining capacity.
#[tokio::test]
async fn world_mint_refuses_at_capacity() {
    use crate::rooms::ResolvedRoom;
    use crate::world_identity::{RealmId, WorldName};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES('alice.dcl.eth') ON CONFLICT DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let world = WorldName::parse("alice.dcl.eth").unwrap();
    let room = crate::rooms::worlds_service_world_room(&world);
    let scenes = StubScenes {
        room: Ok(ResolvedRoom {
            realm: RealmId::World(world.clone()),
            scene_id: None,
            deployment: None,
            room: room.clone(),
        }),
        ..StubScenes::default()
    };
    let presence = Arc::new(crate::presence::Presence::new());
    let state = Arc::new(
        CommsState::new(
            pool,
            Outbound::for_tests(),
            Settings::for_tests(),
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(scenes),
            presence.clone(),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        )
        .with_ban_status(Arc::new(super::moderation::test_support::StubBanStatus(
            Ok(None),
        )))
        .with_max_users_per_world(2),
    );
    let app = super::admission::world_mint::router(state);
    let scene_room = "w1:d:alice.dcl.ethbafkreiscene";
    let paths = [
        "/worlds/alice.dcl.eth/comms",
        "/worlds/alice.dcl.eth/scenes/bafkreiscene/comms",
        "/get-comms-adapter/world-alice.dcl.eth",
    ];
    let mint = |path: String| {
        let app = app.clone();
        async move {
            let mut req = Request::post(&path).body(Body::empty()).unwrap();
            let metadata = if path.starts_with("/get-comms-adapter/") {
                r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#
            } else {
                "{}"
            };
            req.headers_mut()
                .extend(signed(KEY, "post", &path, metadata).await);
            body_json(app.oneshot(req).await.unwrap()).await
        }
    };

    presence.peer_joined("0x01", "alice.dcl.eth", &room, false);
    presence.peer_joined("0x01", "alice.dcl.eth", scene_room, true);
    presence.peer_joined("authoritative-server", "alice.dcl.eth", &room, false);
    for path in paths {
        let (status, body) = mint(path.to_string()).await;
        assert_eq!(status, StatusCode::OK, "below capacity at {path}: {body}");
    }

    for identity in [
        "0x02",
        "11111111-1111-4111-8111-111111111111-streamer",
        "stream:example",
        "watch:example",
    ] {
        presence.peer_joined(identity, "alice.dcl.eth", &room, false);
        presence.peer_joined(identity, "alice.dcl.eth", scene_room, true);
        for path in paths {
            let (status, body) = mint(path.to_string()).await;
            assert_eq!(
                (status, body["message"].as_str()),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Some("World \"alice.dcl.eth\" has reached its maximum capacity.")
                ),
                "{identity} fills capacity at {path}: {body}"
            );
        }
        presence.peer_left(identity, &room, false);
        presence.peer_left(identity, scene_room, true);
    }
}

/// The one revocation entry point (`CommsState::revoke`, gatekeeper-change-5)
/// with LiveKit not configured: every arm returns at once, before the task
/// that would reach LiveKit is spawned, and logs the debug line worlds' sink
/// logged. The configured arms (`live_world_rooms` + `kick`,
/// `readmit_world_rooms`, `remove_participant_from_all_rooms`) are not
/// exercised: this crate has no LiveKit room-service double.
#[tokio::test(flavor = "current_thread")]
async fn revoke_maps_each_arm_to_its_livekit_call() {
    use super::RoomRevocation;
    use crate::test_logs::LogBuffer;
    use crate::world_identity::WorldName;

    let (buffer, _capture) = LogBuffer::capture(tracing::Level::TRACE);

    let state = lazy_state(Settings {
        livekit: super::LiveKit {
            configured: false,
            ..Settings::for_tests().livekit
        },
        ..Settings::for_tests()
    });
    let world = WorldName::parse("alice.dcl.eth").unwrap();
    let address = wallet();
    let runtime = tokio::runtime::Handle::current();
    for (revocation, variant) in [
        (
            RoomRevocation::WorldAddress {
                world: world.clone(),
                address: address.clone(),
            },
            "WorldAddress",
        ),
        (
            RoomRevocation::WorldAccess {
                world: world.clone(),
            },
            "WorldAccess",
        ),
        (
            RoomRevocation::Everywhere {
                address: address.clone(),
            },
            "Everywhere",
        ),
    ] {
        let tasks = runtime.metrics().num_alive_tasks();
        state.revoke(revocation);
        assert_eq!(
            runtime.metrics().num_alive_tasks(),
            tasks,
            "{variant}: no LiveKit task is spawned while LiveKit is not configured"
        );
        let logs = buffer.text();
        let line = logs.lines().last().unwrap_or_default();
        assert!(
            line.contains("LiveKit not configured; no participant evicted")
                && line.contains(&format!("revocation={variant}")),
            "{variant}: {logs}"
        );
    }
    let logs = buffer.text();
    assert!(!logs.contains("comms-revocation"), "{logs}");
}

/// Configured credentials require an audience; building their shared NATS link does not dial it.
#[tokio::test]
async fn configured_nats_requires_an_audience_and_builds_the_shared_link() {
    use super::admission::cluster::ClusterConfig;
    use super::bus::InProcessBus;

    let cluster = |nats_url: Option<&str>| ClusterConfig {
        nats_url: nats_url.map(str::to_string),
        ..ClusterConfig::default()
    };
    let missing_audience = comms_state(lazy_pool(), Settings::for_tests())
        .with_cluster(cluster(Some("nats://127.0.0.1:4222")))
        .err()
        .expect("the production constructor refuses configured credentials without an audience");
    assert!(missing_audience.to_string().contains("deployment audience"));
    let mut configured = cluster(Some("nats://127.0.0.1:4222"));
    configured.control_v4_audience = Some("nats-link-test".into());
    let linked = comms_state(lazy_pool(), Settings::for_tests())
        .with_cluster(configured)
        .unwrap();
    assert!(linked.bus.is_enabled());
    assert!(
        linked
            .assignments
            .as_ref()
            .is_some_and(|fence| fence.generation_required())
    );
    assert!(!linked.bus.is_connected(), "nothing dials before connect()");

    let unlinked = comms_state(lazy_pool(), Settings::for_tests())
        .with_cluster(cluster(None))
        .unwrap();
    assert!(!unlinked.bus.is_enabled());
    assert!(
        !comms_state(lazy_pool(), Settings::for_tests())
            .bus
            .is_enabled(),
        "a state without a cluster config has no link"
    );

    let faked =
        comms_state(lazy_pool(), Settings::for_tests()).with_bus(Arc::new(InProcessBus::new()));
    assert!(faked.bus.is_enabled() && faked.bus.is_ready());
}

/// `announce_session` reaches the island subscriber `start_island_feed` started and nothing
/// else: before the start and after shutdown a connect is a no-op, as a `peer.*.connect`
/// nobody consumed was. A delivered connect makes the subscriber ask Pulse for the session's
/// cluster.
#[tokio::test]
async fn a_connect_reaches_only_a_running_island_subscriber() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::admission::cluster::sockets::{IslandDelivery, IslandSockets};
    use super::bus::{InProcessBus, RequestError};
    use crate::protocol::archipelago::archipelago::IslandChangedMessage;

    struct NoSockets;

    impl IslandSockets for NoSockets {
        fn deliver_island(
            &self,
            _: &str,
            _: &str,
            _: &IslandChangedMessage,
            _pulse_admission: Option<
                &crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp,
            >,
        ) -> IslandDelivery {
            IslandDelivery::Undelivered
        }
    }

    const WALLET: &str = "0x000000000000000000000000000000000000000a";
    const SESSION: &str = "0x000000000000000000000000000000000000000b";
    let bus = Arc::new(InProcessBus::new());
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    bus.respond_to_requests(Arc::new(move |_, _| {
        counter.fetch_add(1, Ordering::SeqCst);
        Err(RequestError::TimedOut)
    }));
    let state = Arc::new(comms_state(lazy_pool(), Settings::for_tests()).with_bus(bus.clone()));
    state.announce_session(WALLET, SESSION);
    let jobs = crate::jobs::Jobs::new();
    state.start_island_feed(&jobs, Arc::new(NoSockets));
    state.announce_session(WALLET, SESSION);
    tokio::time::timeout(Duration::from_secs(3), async {
        while asked.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the running subscriber asks Pulse");
    tokio::time::timeout(
        crate::shared::test_wait::HANG_GUARD,
        state.island_subscriber().upgrade().unwrap().settle(),
    )
    .await
    .unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    jobs.shutdown(Duration::from_secs(5)).await;
    state.announce_session(WALLET, SESSION);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert!(bus.published().is_empty());
}

/// The island subscriber has no switch of its own: over a link (`NATS_URL`) and the default
/// cluster settings, `start_island_feed` subscribes to Pulse's cluster feed, and a session the
/// connector announces makes it ask Pulse for that session's cluster.
#[tokio::test]
async fn the_island_feed_needs_no_switch() {
    use parking_lot::Mutex;
    use std::time::Duration;

    use super::admission::cluster::ClusterConfig;
    use super::admission::cluster::sockets::{IslandDelivery, IslandSockets};
    use super::bus::{
        InProcessBus, NatsBus, NatsHandler, NatsSubscription, PublishOutcome, RequestError,
    };
    use crate::protocol::archipelago::archipelago::IslandChangedMessage;
    use crate::protocol::bus::cluster::ClusterChange;

    /// The in-process link, recording the subject of every subscription asked of it.
    #[derive(Default)]
    struct Recorded {
        bus: InProcessBus,
        subjects: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl NatsBus for Recorded {
        async fn statistics_control(&self, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
            self.bus.statistics_control(payload).await
        }
        fn is_enabled(&self) -> bool {
            self.bus.is_enabled()
        }

        fn is_connected(&self) -> bool {
            self.bus.is_connected()
        }

        fn is_ready(&self) -> bool {
            self.bus.is_ready()
        }

        fn connect(&self) {}

        fn subscribe(
            &self,
            subject: &str,
            queue: Option<&str>,
            handler: NatsHandler,
        ) -> NatsSubscription {
            self.subjects.lock().push(subject.to_owned());
            self.bus.subscribe(subject, queue, handler)
        }

        async fn publish(&self, subject: &str, payload: Vec<u8>) -> PublishOutcome {
            self.bus.publish(subject, payload).await
        }

        async fn request(&self, subject: &str, payload: Vec<u8>) -> Result<Vec<u8>, RequestError> {
            self.bus.request(subject, payload).await
        }
    }

    struct NoSockets;

    impl IslandSockets for NoSockets {
        fn deliver_island(
            &self,
            _: &str,
            _: &str,
            _: &IslandChangedMessage,
            _pulse_admission: Option<
                &crate::gatekeeper::admission::cluster::fence::PulseAdmissionStamp,
            >,
        ) -> IslandDelivery {
            IslandDelivery::Undelivered
        }
    }

    const WALLET: &str = "0x000000000000000000000000000000000000000a";
    const SESSION: &str = "0x000000000000000000000000000000000000000b";
    let bus = Arc::new(Recorded::default());
    let state = Arc::new(
        comms_state(lazy_pool(), Settings::for_tests())
            .with_cluster(ClusterConfig::default())
            .unwrap()
            .with_bus(bus.clone()),
    );
    let jobs = crate::jobs::Jobs::new();
    state.start_island_feed(&jobs, Arc::new(NoSockets));
    assert!(
        bus.subjects
            .lock()
            .iter()
            .any(|subject| subject == ClusterChange::SUBJECTS),
        "{:?}",
        bus.subjects.lock()
    );

    state.announce_session(WALLET, SESSION);
    let lookup = format!("peer.{WALLET}.cluster_lookup");
    tokio::time::timeout(Duration::from_secs(3), async {
        while !bus
            .bus
            .requested()
            .iter()
            .any(|(subject, _)| *subject == lookup)
        {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the announced session is looked up");
    jobs.shutdown(Duration::from_secs(5)).await;
}

/// WCS `isWorldValid`: an unknown world, or one blocked past its grace, is 404
/// on every mint, not a retryable 503.
#[tokio::test]
async fn world_mints_answer_404_for_an_unknown_or_blocked_world() {
    use crate::access::WorldAdmission;
    use crate::rooms::ResolvedRoom;
    use crate::world_identity::{RealmId, WorldName};
    let Some(pool) = crate::db::scratch::pool(4).await else {
        return;
    };
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES('alice.dcl.eth') ON CONFLICT DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let world = WorldName::parse("alice.dcl.eth").unwrap();
    let handshake = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#;
    for (admission, expected) in [
        (WorldAdmission::Unknown, StatusCode::NOT_FOUND),
        (WorldAdmission::Blocked, StatusCode::NOT_FOUND),
        (
            WorldAdmission::Open(crate::access::AccessType::Unrestricted),
            StatusCode::OK,
        ),
    ] {
        let scenes = StubScenes {
            room: Ok(ResolvedRoom {
                realm: RealmId::World(world.clone()),
                scene_id: None,
                deployment: None,
                room: crate::rooms::worlds_service_world_room(&world),
            }),
            ..Default::default()
        };
        let state = Arc::new(
            CommsState::new(
                pool.clone(),
                Outbound::for_tests(),
                Settings::for_tests(),
                None,
                None,
                Arc::new(StubPolicy {
                    admission: Some(admission),
                    ..Default::default()
                }),
                Arc::new(scenes),
                Arc::new(crate::presence::Presence::new()),
                Arc::new(crate::interfaces::test_support::StubDirectory::default()),
            )
            .with_ban_status(Arc::new(super::moderation::test_support::StubBanStatus(
                Ok(None),
            ))),
        );
        let app = super::admission::world_mint::router(state.clone());
        for (path, metadata) in [
            ("/worlds/alice.dcl.eth/comms", "{}"),
            ("/get-comms-adapter/world-alice.dcl.eth", handshake),
        ] {
            state.presence.complete_empty_fixture();
            let mut request = Request::post(path).body(Body::empty()).unwrap();
            request
                .headers_mut()
                .extend(signed(KEY, "post", path, metadata).await);
            let (status, body) = body_json(app.clone().oneshot(request).await.unwrap()).await;
            assert_eq!(status, expected, "{admission:?} {path}: {body}");
            if expected == StatusCode::NOT_FOUND {
                // `comms-adapter-handler` words its 404 apart from the world mints'.
                let message = if path.starts_with("/get-comms-adapter") {
                    "World \"alice.dcl.eth\" was not found."
                } else {
                    "World \"alice.dcl.eth\" is invalid or blocked."
                };
                assert_eq!(body["message"], message, "{body}");
            }
        }
    }
}

/// Signed metadata is checked after cryptographic verification.
#[tokio::test]
async fn world_adapter_requires_exact_signed_handshake() {
    let app = super::admission::world_mint::router(lazy_state(Settings::for_tests()));
    let path = "/get-comms-adapter/world-alice.dcl.eth";
    for metadata in [
        serde_json::json!({}),
        serde_json::json!({"signer":"dcl:explorer"}),
        serde_json::json!({"intent":"dcl:explorer:comms-handshake"}),
        serde_json::json!({"signer":"other","intent":"dcl:explorer:comms-handshake"}),
        serde_json::json!({"signer":"dcl:explorer","intent":"other"}),
        serde_json::json!({"signer":"DCL:EXPLORER","intent":"dcl:explorer:comms-handshake"}),
        serde_json::json!({"signer":"dcl:explorer","intent":"DCL:EXPLORER:COMMS-HANDSHAKE"}),
    ] {
        let mut request = Request::post(path).body(Body::empty()).unwrap();
        request
            .headers_mut()
            .extend(signed(KEY, "post", path, &metadata.to_string()).await);
        let (status, body) = body_json(app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{metadata}: {body}");
    }
}

#[tokio::test]
async fn deny_listed_wallet_is_refused_by_every_world_mint_and_private_messages() {
    use crate::rooms::ResolvedRoom;
    use crate::world_identity::{RealmId, WorldName};
    use axum::routing::get;
    let denied = address_of(KEY).to_uppercase();
    let fixture = axum::Router::new().route(
        "/list",
        get(move || {
            let denied = denied.clone();
            async move { Json(serde_json::json!({"users":[{"wallet":denied}]})) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/list", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let Some(pool) = crate::db::scratch::pool(4).await else {
        return;
    };
    sqlx::query("INSERT INTO worlds.worlds(name) VALUES('alice.dcl.eth') ON CONFLICT DO NOTHING")
        .execute(&pool)
        .await
        .unwrap();
    let world = WorldName::parse("alice.dcl.eth").unwrap();
    let scenes = StubScenes {
        room: Ok(ResolvedRoom {
            realm: RealmId::World(world.clone()),
            scene_id: None,
            deployment: None,
            room: crate::rooms::worlds_service_world_room(&world),
        }),
        ..Default::default()
    };
    let state = Arc::new(
        CommsState::new(
            pool.clone(),
            Outbound::for_tests().allowing_private_hosts(),
            Settings::for_tests(),
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(DeployedGenesis::over(scenes)),
            Arc::new(crate::presence::Presence::new()),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        )
        .with_ban_status(Arc::new(super::moderation::test_support::StubBanStatus(
            Ok(None),
        )))
        .with_deny_list_url(Some(url)),
    );
    state.presence.complete_empty_fixture();
    let app = super::admission::world_mint::router(state.clone());
    let metadata = r#"{"signer":"dcl:explorer","intent":"dcl:explorer:comms-handshake"}"#;
    for prefix in ["", "/worlds-content-server"] {
        let mounted = if prefix.is_empty() {
            app.clone()
        } else {
            axum::Router::new().nest(prefix, app.clone())
        };
        for route in [
            "/worlds/alice.dcl.eth/comms",
            "/worlds/alice.dcl.eth/scenes/scene-1/comms",
            "/get-comms-adapter/world-alice.dcl.eth",
        ] {
            let path = format!("{prefix}{route}");
            let mut request = Request::post(&path).body(Body::empty()).unwrap();
            request
                .headers_mut()
                .extend(signed(KEY, "post", &path, metadata).await);
            let (status, body) = body_json(mounted.clone().oneshot(request).await.unwrap()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
        }
    }
    // An unlisted wallet still reaches each mint's existing policy and token path.
    for path in [
        "/worlds/alice.dcl.eth/comms",
        "/worlds/alice.dcl.eth/scenes/scene-1/comms",
        "/get-comms-adapter/world-alice.dcl.eth",
    ] {
        let mut request = Request::post(path).body(Body::empty()).unwrap();
        request
            .headers_mut()
            .extend(signed(OUTSIDER_KEY, "post", path, metadata).await);
        let (status, body) = body_json(app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
    }
    let path = "/private-messages/token";
    let error = voice::private_messages_token(
        State(state.clone()),
        at(path),
        signed(KEY, "get", path, metadata).await,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 401);
    let path = "/get-scene-adapter";
    let scene_meta = meta("main", "bafkreidenylisted", None);
    let error = handlers::get_scene_adapter(
        State(state.clone()),
        at(path),
        signed(KEY, "post", path, &scene_meta).await,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 401);
    let Json(_) = handlers::get_scene_adapter(
        State(state.clone()),
        at(path),
        signed(OUTSIDER_KEY, "post", path, &scene_meta).await,
        writes_on(),
        axum::body::Bytes::new(),
    )
    .await
    .expect("an unlisted wallet still gets the scene room");
    let denied = Address::parse(&address_of(KEY)).unwrap();
    let outsider = Address::parse(&address_of(OUTSIDER_KEY)).unwrap();
    let error = voice::get_private_voice_chat_room_credentials(
        &state,
        &Uuid::new_v4().to_string(),
        &[outsider, denied],
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (401, voice::DENY_LISTED_MSG)
    );
    server.abort();
}

/// A refused connection never records its fresh device id, so a retry stays refused.
#[tokio::test]
async fn a_refused_scene_adapter_retry_keeps_the_recorded_banned_device() {
    let Some(pool) = scratch().await else { return };
    let state = genesis_state(pool.clone());
    let key = random_key();
    let me = Address::parse(&address_of(&key)).unwrap();
    let device = format!("banned-device-{}", tag());
    state
        .moderation
        .upsert_connection(UpsertPlayerConnection {
            address: me.clone(),
            ip_address: None,
            device_id: Some(device.clone()),
        })
        .await
        .unwrap();
    state
        .moderation
        .create_ban(CreateBan {
            banned_address: wallet(),
            banned_by: wallet().as_str().into(),
            reason: "abuse".into(),
            custom_message: None,
            banned_device_id: Some(device.clone()),
            duration_ms: None,
        })
        .await
        .unwrap();
    let headers = signed(
        &key,
        "post",
        "/get-scene-adapter",
        &meta("main", &format!("bafkrei{}", tag()), Some("fresh-device")),
    )
    .await;
    for attempt in 0..2 {
        let err = handlers::get_scene_adapter(
            State(state.clone()),
            at("/get-scene-adapter"),
            headers.clone(),
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (403, PLATFORM_BANNED_MSG),
            "attempt {attempt}"
        );
    }
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT device_id FROM social.player_connections WHERE address = $1")
            .bind(&me)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded.as_deref(), Some(device.as_str()));

    // The private-messages token keeps the same rule.
    let other_key = random_key();
    let other = Address::parse(&address_of(&other_key)).unwrap();
    state
        .moderation
        .upsert_connection(UpsertPlayerConnection {
            address: other.clone(),
            ip_address: None,
            device_id: Some(device.clone()),
        })
        .await
        .unwrap();
    let path = "/private-messages/token";
    let headers = signed(
        &other_key,
        "get",
        path,
        &meta("main", "bafkreiunused", Some("fresh-device")),
    )
    .await;
    for attempt in 0..2 {
        let err = voice::private_messages_token(
            State(state.clone()),
            at(path),
            headers.clone(),
            writes_on(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (403, PLATFORM_BANNED_MSG),
            "attempt {attempt}"
        );
    }
    let recorded: Option<String> =
        sqlx::query_scalar("SELECT device_id FROM social.player_connections WHERE address = $1")
            .bind(&other)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(recorded.as_deref(), Some(device.as_str()));
}

#[tokio::test]
async fn bans_route_conditional_request_authenticates_before_snapshot_lookup() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(20))
        .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
        .unwrap();
    let mut settings = Settings::for_tests();
    settings.moderator_token = Some("fixture".into());
    let app = super::router(state_with(pool, settings));
    for (bearer, expected) in [
        (None, StatusCode::UNAUTHORIZED),
        (Some("Bearer fixture"), StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let mut request = Request::builder().uri("/bans").header("if-none-match", "*");
        if let Some(bearer) = bearer {
            request = request.header("authorization", bearer);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert!(!response.headers().contains_key("etag"));
    }
}

#[tokio::test]
async fn server_adapter_uses_signed_context_with_optional_irrelevant_body() {
    for prefix in ["", "/comms-gatekeeper"] {
        for (metadata, expected) in [
            (
                r#"{"realm":{"serverName":"LocalPreview"},"sceneId":"SignedScene"}"#,
                "scene:LocalPreview:SignedScene",
            ),
            (
                r#"{"realmName":"main","sceneId":"SignedScene"}"#,
                "scene:main:SignedScene",
            ),
        ] {
            for (body, content_type) in [
                ("", false),
                ("", true),
                ("{}", true),
                (
                    r#"{"realmName":"attacker.eth","sceneId":"UnsignedScene"}"#,
                    true,
                ),
                ("irrelevant", false),
            ] {
                let path = format!("{prefix}/get-server-scene-adapter");
                let mut headers = signed(AUTHORITATIVE_KEY, "post", &path, metadata).await;
                if content_type {
                    headers.insert("content-type", HeaderValue::from_static("application/json"));
                }
                let app = axum::Router::new()
                    .route(
                        &path,
                        axum::routing::post(handlers::get_server_scene_adapter),
                    )
                    .with_state(lazy_state(with_authoritative(AUTHORITATIVE_KEY)));
                let mut request = Request::builder()
                    .method("POST")
                    .uri(&path)
                    .body(Body::from(body))
                    .unwrap();
                *request.headers_mut() = headers;
                let (status, response) = body_json(app.oneshot(request).await.unwrap()).await;
                assert_eq!(status, StatusCode::OK, "{response}");
                let jwt = response["adapter"]
                    .as_str()
                    .unwrap()
                    .split("access_token=")
                    .nth(1)
                    .unwrap();
                let claims = super::livekit::decode_jwt_payload(jwt);
                assert_eq!(claims["sub"], "authoritative-server");
                assert_eq!(claims["video"]["room"], expected);
            }
        }
    }
}

#[tokio::test]
async fn server_adapter_missing_signed_context_preserves_error_precedence() {
    for (key, metadata, expected) in [
        (AUTHORITATIVE_KEY, "{}", 401),
        (AUTHORITATIVE_KEY, r#"{"sceneId":"s"}"#, 401),
        (AUTHORITATIVE_KEY, r#"{"realmName":"main"}"#, 400),
        (OUTSIDER_KEY, r#"{"realmName":"main","sceneId":"s"}"#, 401),
    ] {
        let path = "/get-server-scene-adapter";
        let headers = signed(key, "post", path, metadata).await;
        let app = axum::Router::new()
            .route(
                path,
                axum::routing::post(handlers::get_server_scene_adapter),
            )
            .with_state(lazy_state(with_authoritative(AUTHORITATIVE_KEY)));
        let mut request = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::from(r#"{"realmName":"main","sceneId":"body-only"}"#))
            .unwrap();
        *request.headers_mut() = headers;
        let (status, _) = body_json(app.oneshot(request).await.unwrap()).await;
        assert_eq!(status.as_u16(), expected);
    }
}

#[tokio::test]
async fn participant_resolution_preserves_raw_lookup_misses_and_route_statuses() {
    use handlers::ParticipantsQuery;
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(StubScenes {
        room: Ok(crate::rooms::ResolvedRoom {
            realm: crate::world_identity::RealmId::Shared("main".to_string()),
            scene_id: Some(crate::world_identity::SceneId::parse("SignedScene").unwrap()),
            deployment: None,
            room: "unused-worlds-contract".to_string(),
        }),
        scene: Ok(None),
    });
    for (realm, pointer) in [
        (None, Some("0,0")),
        (Some("LocalPreview"), Some("0,0")),
        (Some("Foo.dcl.eth"), Some("0,0")),
        (Some("Foo.dcl.eth"), None),
    ] {
        assert!(
            handlers::participants(
                &state,
                ParticipantsQuery {
                    realm_name: realm.map(str::to_string),
                    pointer: pointer.map(str::to_string),
                    room: None,
                }
            )
            .await
            .unwrap()
            .is_empty()
        );
    }
    for (realm, pointer, code) in [
        (None, None, 400),
        (Some("main"), None, 400),
        (None, Some(""), 400),
        (None, Some("bad"), 404),
        (None, Some("00,0"), 404),
        (None, Some(" 0,0"), 404),
        (Some(" foo.eth"), Some("0,0"), 404),
        (Some("foo/bar.eth"), Some("0,0"), 404),
    ] {
        let error = handlers::participants(
            &state,
            ParticipantsQuery {
                realm_name: realm.map(str::to_string),
                pointer: pointer.map(str::to_string),
                room: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, code, "{realm:?} {pointer:?}");
    }
    state.scenes = Arc::new(StubScenes {
        room: Err(crate::rooms::ResolveError::NoSceneAtParcel {
            realm: "main".to_string(),
            parcel: "0,0".to_string(),
        }),
        scene: Ok(None),
    });
    assert_eq!(
        handlers::participants(
            &state,
            ParticipantsQuery {
                realm_name: None,
                pointer: Some("0,0".to_string()),
                room: None
            }
        )
        .await
        .unwrap_err()
        .code,
        404
    );
    // A store validation failure is an unavailable answer, never an empty room.
    state.scenes = Arc::new(StubScenes {
        room: Err(crate::rooms::ResolveError::NoParcels {
            scene: "broken".to_string(),
        }),
        scene: Ok(None),
    });
    assert_eq!(
        handlers::participants(
            &state,
            ParticipantsQuery {
                realm_name: None,
                pointer: Some("0,0".to_string()),
                room: None
            }
        )
        .await
        .unwrap_err()
        .code,
        500
    );
    for world in ["missing.eth", " foo.eth", "foo/bar.eth"] {
        let error = scene::resolve_listing_place_id(
            &state,
            Some(world.to_string()),
            &serde_json::json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, 400);
        assert_eq!(
            error.message,
            format!("Failed to resolve scene ID for world {world}")
        );
    }
    state.scenes = Arc::new(StubScenes {
        room: Err(crate::rooms::ResolveError::SceneNotInWorld {
            world: "missing.eth".into(),
            scene: "explicit".into(),
        }),
        scene: Ok(None),
    });
    assert_eq!(
        scene::resolve_world_scene_id(&state, "missing.eth", "explicit")
            .await
            .unwrap_err()
            .code,
        404
    );
    assert_eq!(
        scene::resolve_world_scene_id(&state, "foo/bar.eth", "explicit")
            .await
            .unwrap_err()
            .code,
        400
    );
}

/// A room no node hosts answers `ListParticipants` 503 only after the psrpc timeout, and LiveKit
/// lists every occupied room: the live rosters share one `ListRooms` and read only listed rooms,
/// whatever count the listing reports. A roster LiveKit cannot give is unknown, never empty.
#[tokio::test(flavor = "current_thread")]
async fn live_rosters_read_only_listed_rooms_and_are_unknown_without_an_answer() {
    use crate::shared::livekit::test_support::FakeLivekit;
    let (logs, _capture) = crate::test_logs::LogBuffer::capture(tracing::Level::WARN);
    let wallet =
        serde_json::json!({"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sid":"PA_1"});
    let livekit = Arc::new(FakeLivekit::default());
    livekit.host("world-busy.eth", vec![wallet.clone()]);
    // Joined before the stored count followed.
    livekit.host("world-joined.eth", vec![wallet]);
    livekit.list("world-joined.eth", 0);
    // Listed, but no node answers for it.
    livekit.list("world-orphaned.eth", 1);
    let (api_url, server) = livekit.serve().await;
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.livekit.configured = true;
    state.livekit.api_url = api_url;
    let state = Arc::new(state);
    let (busy, joined, absent, orphaned) = tokio::join!(
        state.live_participants(true, "busy.eth"),
        state.live_participants(true, "joined.eth"),
        state.live_participants(true, "absent.eth"),
        state.live_participants(true, "orphaned.eth"),
    );
    let expected = Some(vec![
        "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
    ]);
    assert_eq!(busy, expected);
    assert_eq!(joined, expected);
    assert_eq!(absent, Some(Vec::new()));
    assert_eq!(orphaned, None);
    assert_eq!(livekit.rooms_asked("ListRooms").len(), 1);
    let mut read = livekit.rooms_asked("ListParticipants");
    read.sort();
    assert_eq!(
        read,
        vec!["world-busy.eth", "world-joined.eth", "world-orphaned.eth"]
    );
    // A failed listing is unknown, without a participant read, and kept for the TTL.
    *livekit.list_reply.lock() = Some((500, r#"{"code":"internal"}"#.into()));
    state.listed_rooms.clear();
    assert_eq!(state.live_participants(true, "busy.eth").await, None);
    assert_eq!(state.live_participants(true, "joined.eth").await, None);
    assert_eq!(livekit.rooms_asked("ListRooms").len(), 2);
    // A 200 without the `rooms` array is no listing either.
    *livekit.list_reply.lock() = Some((200, "{}".into()));
    state.listed_rooms.clear();
    assert_eq!(state.live_participants(true, "busy.eth").await, None);
    assert_eq!(livekit.rooms_asked("ListRooms").len(), 3);
    assert_eq!(livekit.rooms_asked("ListParticipants").len(), 3);
    *livekit.list_reply.lock() = None;
    state.listed_rooms.clear();
    assert_eq!(state.live_participants(true, "busy.eth").await, expected);
    // A room that closed after it was listed is empty, not unknown.
    *livekit.participants_reply.lock() = Some((
        404,
        r#"{"code":"not_found","msg":"requested room does not exist"}"#.into(),
    ));
    assert_eq!(
        state.live_participants(true, "busy.eth").await,
        Some(Vec::new())
    );
    let logged = logs.text();
    assert_eq!(
        logged.matches("ListRooms failed").count(),
        1,
        "one warning per failure streak: {logged}"
    );
    assert!(
        logged.contains("no node answered its participant read"),
        "{logged}"
    );
    server.abort();
}

#[tokio::test]
async fn participant_consumers_share_room_spelling_addresses_and_livekit_failure() {
    let livekit = Arc::new(crate::shared::livekit::test_support::FakeLivekit::default());
    for room in [
        "w1:7:foo.ethSignedScene",
        "scene:LocalPreview:SignedScene",
        "world-foo.eth",
        "scene:main:SignedScene",
    ] {
        livekit.host(
            room,
            vec![
                serde_json::json!({"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sid":"PA_1"}),
                serde_json::json!({"identity":"authoritative-server","sid":"PA_2"}),
                serde_json::json!({"identity":"not-a-wallet","sid":"PA_3"}),
            ],
        );
    }
    let (api_url, server) = livekit.serve().await;
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.livekit.configured = true;
    state.livekit.api_url = api_url;
    state.scenes = Arc::new(StubScenes {
        room: Ok(crate::rooms::ResolvedRoom {
            realm: crate::world_identity::RealmId::Shared("main".to_string()),
            scene_id: Some(crate::world_identity::SceneId::parse("SignedScene").unwrap()),
            deployment: None,
            room: "unused-worlds-room".to_string(),
        }),
        scene: Ok(None),
    });
    let expected = vec!["0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()];
    for (realm, pointer) in [
        ("Foo.eth", Some("0,0")),
        ("LocalPreview", Some("0,0")),
        ("Foo.eth", None),
    ] {
        let parsed = crate::world_identity::RealmId::parse(realm).unwrap();
        let id = crate::world_identity::SceneId::parse("SignedScene").unwrap();
        let room = match &parsed {
            crate::world_identity::RealmId::World(world) => {
                crate::rooms::worlds_service_scene_room(world, &id)
            }
            crate::world_identity::RealmId::Shared(name) => {
                crate::rooms::gatekeeper_scene_room(name, id.as_str())
            }
        };
        state.scenes = Arc::new(StubScenes {
            room: Ok(crate::rooms::ResolvedRoom {
                realm: parsed,
                scene_id: Some(id),
                deployment: None,
                room,
            }),
            scene: Ok(None),
        });
        let addresses = handlers::participants(
            &state,
            handlers::ParticipantsQuery {
                realm_name: None,
                room: Some(realm.to_string()),
                pointer: pointer.map(str::to_string),
            },
        )
        .await
        .unwrap();
        assert_eq!(addresses, expected);
    }
    state.scenes = Arc::new(StubScenes {
        room: Ok(crate::rooms::ResolvedRoom {
            realm: crate::world_identity::RealmId::Shared("main".into()),
            scene_id: Some(crate::world_identity::SceneId::parse("SignedScene").unwrap()),
            deployment: None,
            room: "scene:main:SignedScene".into(),
        }),
        scene: Ok(None),
    });
    assert_eq!(
        state.live_participants(false, "0,0").await,
        Some(expected.clone())
    );
    assert_eq!(
        state.live_participants(true, "Foo.eth").await,
        Some(expected)
    );
    assert_eq!(
        livekit.rooms_asked("ListParticipants"),
        vec![
            "w1:7:foo.ethSignedScene",
            "scene:LocalPreview:SignedScene",
            "world-foo.eth",
            "scene:main:SignedScene",
            "world-foo.eth"
        ]
    );
    server.abort();
    let state = Arc::new(state);
    let Json(response) = handlers::list_participants(
        State(state),
        axum::extract::Query(handlers::ParticipantsQuery {
            realm_name: Some("Foo.eth".to_string()),
            pointer: None,
            room: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        serde_json::to_value(response).unwrap(),
        serde_json::json!({"ok":true,"data":{"addresses":[]}})
    );
}

#[tokio::test]
async fn webhook_required_room_delete_retries_after_failure() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = attempts.clone();
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/DeleteRoom",
        axum::routing::post(move || {
            let observed = observed.clone();
            async move {
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({"error":"retry"})),
                    )
                } else {
                    (StatusCode::OK, Json(serde_json::json!({})))
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let state = lazy_state(settings);
    let room = crate::rooms::private_voice_chat_room_name(&Uuid::new_v4());
    assert!(voice::delete_webhook_room(&state, &room).await.is_err());
    voice::delete_webhook_room(&state, &room).await.unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn webhook_community_notification_failure_keeps_rows_for_complete_retry() {
    use super::webhook::test_support::webhook_jwt;
    let Some(pool) = scratch().await else { return };
    let directory = Arc::new(crate::interfaces::test_support::StubDirectory::default());
    directory
        .fail_community_notifications
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let settings = Settings::for_tests();
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let mut state = comms_state(pool.clone(), settings);
    state.social = directory.clone();
    let state = Arc::new(state);
    let community = seed_community(&pool).await;
    let moderator = wallet();
    state
        .voice_db
        .join_user_to_community_room(community, &moderator, true)
        .await
        .unwrap();
    let body = serde_json::to_vec(&serde_json::json!({"id": "community-end-retry", "createdAt": 1718900000,
        "event": "participant_left", "room": {"name": crate::rooms::community_voice_chat_room_name(&community)},
        "participant": {"identity": moderator.as_str(), "sid": "PA_end", "disconnectReason": "ROOM_DELETED"}})).unwrap();
    let app = super::router(state.clone());
    let mut joined: serde_json::Value = serde_json::from_slice(&body).unwrap();
    joined["id"] = serde_json::json!("community-end-joined");
    joined["event"] = serde_json::json!("participant_joined");
    let joined = serde_json::to_vec(&joined).unwrap();
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&joined, &key, &secret)), &joined).await,
        StatusCode::OK
    );
    let jwt = webhook_jwt(&body, &key, &secret);
    assert_eq!(
        post_webhook(&app, Some(&jwt), &body).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(directory.community_events.lock().is_empty());
    assert_eq!(
        post_webhook(&app, Some(&jwt), &body).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(directory.community_events.lock().is_empty());
    sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='community-end-retry'").execute(&pool).await.unwrap();
    assert_eq!(post_webhook(&app, Some(&jwt), &body).await, StatusCode::OK);
    assert!(
        state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(directory.community_events.lock().len(), 1);
    assert_eq!(
        directory.community_events.lock()[0]["key"],
        "community-streaming-ended-community-end-retry"
    );
    assert_eq!(post_webhook(&app, Some(&jwt), &body).await, StatusCode::OK);
    assert_eq!(directory.community_events.lock().len(), 1);
}

#[tokio::test]
async fn webhook_private_join_restart_reconstructs_old_room_after_delete_failure() {
    use super::webhook::test_support::webhook_jwt;
    let Some(pool) = scratch().await else { return };
    let (participant, previous_peer, next_peer) = (wallet(), wallet(), wallet());
    let (previous, next) = (Uuid::new_v4(), Uuid::new_v4());
    // Historical overlapping call membership: the wallet was caller in A and
    // is callee in B, so the old connected call wins the current-call query.
    sqlx::query("INSERT INTO social.private_voice_chats (id,caller_address,callee_address) VALUES ($1,$2,$3),($4,$5,$2)")
        .bind(previous).bind(&participant).bind(&previous_peer).bind(next).bind(&next_peer).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO social.private_voice_chat_participants (call_id,address,status,joined_at,status_updated_at) VALUES ($1,$2,'connected',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP),($1,$3,'connected',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP),($4,$2,'not_connected',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP),($4,$5,'not_connected',CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)")
        .bind(previous).bind(&participant).bind(&previous_peer).bind(next).bind(&next_peer).execute(&pool).await.unwrap();
    let rooms = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let observed = rooms.clone();
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/DeleteRoom",
        axum::routing::post(move |Json(body): Json<serde_json::Value>| {
            let observed = observed.clone();
            async move {
                let mut rooms = observed.lock();
                rooms.push(body["room"].as_str().unwrap().to_owned());
                let status = if rooms.len() == 1 {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::OK
                };
                (status, Json(serde_json::json!({})))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let body = serde_json::to_vec(&serde_json::json!({"id": "restart-private-join", "createdAt": 1718900000,
        "event": "participant_joined", "room": {"name": crate::rooms::private_voice_chat_room_name(&next)},
        "participant": {"identity": participant.as_str(), "sid": "PA_restart"}})).unwrap();
    let jwt = webhook_jwt(&body, &key, &secret);
    let first = state_with(pool.clone(), settings.clone());
    assert_eq!(
        post_webhook(&super::router(first.clone()), Some(&jwt), &body).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        first.voice_db.active_call_of(&participant).await.unwrap(),
        Some(previous)
    );
    assert_eq!(
        first
            .voice_db
            .participants_in(next)
            .await
            .unwrap()
            .iter()
            .find(|row| row.address == participant.as_str())
            .unwrap()
            .status,
        "not_connected"
    );
    drop(first);
    // A fresh coordinator has no in-memory checkpoint or deduplication entry.
    let restarted = state_with(pool.clone(), settings);
    let app = super::router(restarted.clone());
    assert_eq!(
        post_webhook(&app, Some(&jwt), &body).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        rooms.lock().len(),
        1,
        "restart does not bypass the saved retry deadline"
    );
    sqlx::query("UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE event_id='restart-private-join'").execute(&pool).await.unwrap();
    assert_eq!(post_webhook(&app, Some(&jwt), &body).await, StatusCode::OK);
    assert_eq!(
        restarted
            .voice_db
            .active_call_of(&participant)
            .await
            .unwrap(),
        Some(next)
    );
    assert_eq!(
        rooms.lock().as_slice(),
        &[
            crate::rooms::private_voice_chat_room_name(&previous),
            crate::rooms::private_voice_chat_room_name(&previous)
        ]
    );
    assert_eq!(post_webhook(&app, Some(&jwt), &body).await, StatusCode::OK);
    assert_eq!(rooms.lock().len(), 2);
    restarted
        .voice_db
        .delete_private_call(previous)
        .await
        .unwrap();
    restarted.voice_db.delete_private_call(next).await.unwrap();
    server.abort();
}

#[tokio::test]
async fn community_voice_join_refuses_a_missing_or_unknown_action_before_any_read() {
    // Every store read fails: a refusal is the body check, not a later 500.
    let state = lazy_state(Settings::for_tests());
    let join = |action: Option<&str>| {
        let mut body = serde_json::json!({
            "community_id": Uuid::new_v4().to_string(),
            "user_address": wallet().as_str(),
            "user_role": "owner",
        });
        if let Some(action) = action {
            body["action"] = serde_json::json!(action);
        }
        voice::community_voice_chat_create_or_join(
            State(state.clone()),
            Json(serde_json::from_value(body).unwrap()),
        )
    };
    let err = join(None).await.unwrap_err();
    assert_eq!(
        (err.code, err.message.as_str()),
        (400, "The property action is required")
    );
    for unknown in ["", "leave", "CREATE", "Join"] {
        let err = join(Some(unknown)).await.unwrap_err();
        assert_eq!(
            (err.code, err.message.as_str()),
            (400, "The property action is invalid"),
            "{unknown:?}"
        );
    }
}

#[test]
fn community_voice_actions_are_upstreams_enum() {
    for action in [
        "create",
        "join",
        "request-to-speak",
        "promote-speaker",
        "demote-speaker",
        "kick-player",
    ] {
        assert_eq!(voice::community_voice_action(Some(action)).unwrap(), action);
    }
}

#[tokio::test]
async fn community_voice_status_routes_answer_inactive_when_the_store_fails() {
    let state = lazy_state(Settings::for_tests());
    let community = CommunityId::new();
    let Json(status) =
        voice::community_voice_chat_status(State(state.clone()), Path(community.to_string()))
            .await
            .expect("a failed read answers inactive");
    assert_eq!(
        (
            status.active,
            status.participant_count,
            status.moderator_count
        ),
        (false, 0, 0)
    );
    let Json(bulk) = voice::community_voice_chat_bulk_status(
        State(state.clone()),
        Json(voice::BulkCommunityStatusBody {
            community_ids: vec![community.to_string(), "not-a-uuid".into()],
        }),
    )
    .await
    .expect("a failed read answers every id inactive");
    assert_eq!(
        bulk,
        serde_json::json!({ "data": [
            { "community_id": community.to_string(), "active": false, "participant_count": 0, "moderator_count": 0 },
            { "community_id": "not-a-uuid", "active": false, "participant_count": 0, "moderator_count": 0 },
        ]})
    );
    let Json(active) = voice::community_voice_chat_active(State(state.clone()))
        .await
        .expect("a failed read lists none");
    assert_eq!(active, serde_json::json!({ "data": [], "total": 0 }));
    let member = wallet();
    let Json(user) =
        voice::check_user_community_status(State(state.clone()), Path(member.to_string()))
            .await
            .expect("a failed read answers not in a chat");
    assert_eq!(
        user,
        serde_json::json!({ "userAddress": member.as_str(), "isInCommunityVoiceChat": false })
    );
}

/// The webhook replica applies the room event and publishes it for every other
/// replica; a refused publish never fails the webhook.
#[tokio::test]
async fn a_verified_room_event_is_applied_and_published_and_a_refused_publish_is_still_acknowledged()
 {
    use super::webhook::test_support::webhook_jwt;
    use crate::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType, SUBJECT};
    let event = |id: &str, kind: &str| {
        serde_json::to_vec(&serde_json::json!({ "id": id, "createdAt": 1718900000, "event": kind, "room": { "name": "world-w.dcl.eth" }, "participant": { "identity": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sid": "PA_published" } })).unwrap()
    };
    let settings = Settings::for_tests();
    let (key, secret) = (
        settings.livekit.api_key.clone(),
        settings.livekit.api_secret.clone(),
    );
    let bus = Arc::new(super::bus::InProcessBus::new());
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let state = Arc::new(
        CommsState::new(
            pool,
            Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(known_lobby_scenes("w.dcl.eth")),
            Arc::new(crate::presence::Presence::new()),
            Arc::new(crate::interfaces::test_support::StubDirectory::default()),
        )
        .with_bus(bus.clone()),
    );
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    let wallet = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let app = super::router(state);
    let joined = event("published-join", "participant_joined");
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&joined, &key, &secret)), &joined).await,
        StatusCode::OK
    );
    let published = bus.published();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].0, SUBJECT);
    let decoded = RoomEvent::decode(&published[0].1).unwrap();
    assert_eq!(decoded.kind, RoomEventKind::Joined as i32);
    assert_eq!(decoded.room_type, RoomType::World as i32);
    assert_eq!(decoded.realm_name, "w.dcl.eth");
    assert_eq!(decoded.event_id, "published-join");
    assert!(
        topology.snapshot().is_online(wallet),
        "applied here at once"
    );

    bus.refuse_publishes(true);
    let left = event("refused-leave", "participant_left");
    assert_eq!(
        post_webhook(&app, Some(&webhook_jwt(&left, &key, &secret)), &left).await,
        StatusCode::OK
    );
    assert!(
        !topology.snapshot().is_online(wallet),
        "applied here even when the publish is refused"
    );
}

/// One replica whose webhook feeds an attached online view over `bus`.
type LiveRoster = Arc<parking_lot::Mutex<std::collections::HashMap<String, serde_json::Value>>>;

async fn presence_webhook_state(
    bus: Arc<super::bus::InProcessBus>,
    scenes: Arc<dyn crate::interfaces::SceneIdentity>,
) -> Option<(
    axum::Router,
    Arc<crate::topology::Topology>,
    Arc<RecordingSink>,
    LiveRoster,
)> {
    let sink = Arc::new(RecordingSink::default());
    let pool = crate::db::scratch::isolated_pool(4).await?;
    let mut state = CommsState::new(
        pool,
        Outbound::for_tests(),
        Settings::for_tests(),
        None,
        None,
        Arc::new(StubPolicy::default()),
        scenes,
        Arc::new(crate::presence::Presence::new()),
        Arc::new(crate::interfaces::test_support::StubDirectory::default()),
    )
    .with_bus(bus)
    .with_room_event_sink(sink.clone());
    let roster = super::webhook::test_support::live_participants(&mut state).await;
    let state = Arc::new(state);
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    Some((super::router(state), topology, sink, roster))
}

async fn signed_participant_event(
    app: &axum::Router,
    roster: &LiveRoster,
    id: &str,
    kind: &str,
    room: &str,
    sid: &str,
    at: i64,
) {
    use super::webhook::test_support::webhook_jwt;
    let settings = Settings::for_tests();
    if kind == "participant_joined" {
        roster.lock().insert(room.into(),serde_json::json!({"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","sid":sid,"state":"ACTIVE"}));
    }
    let body = serde_json::to_vec(&serde_json::json!({ "id": id, "createdAt": at, "event": kind, "room": { "name": room,"sid":"RM_presence" }, "participant": { "identity": "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "sid": sid } })).unwrap();
    let jwt = webhook_jwt(
        &body,
        &settings.livekit.api_key,
        &settings.livekit.api_secret,
    );
    assert_eq!(post_webhook(app, Some(&jwt), &body).await, StatusCode::OK);
}

/// An old session's leave that the webhook's own ordering supersedes (the
/// player reconnected) is still applied and published, and leaves the newer
/// session online.
#[tokio::test]
async fn a_superseded_late_leave_is_published_and_the_reconnected_wallet_stays_online() {
    use crate::protocol::bus::room_events::{RoomEvent, RoomEventKind, SUBJECT};
    let wallet = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let bus = Arc::new(super::bus::InProcessBus::new());
    let Some((app, topology, _, roster)) =
        presence_webhook_state(bus.clone(), Arc::new(known_lobby_scenes("w.dcl.eth"))).await
    else {
        return;
    };
    let room = "world-w.dcl.eth";
    signed_participant_event(
        &app,
        &roster,
        "join-a",
        "participant_joined",
        room,
        "PA_a",
        1718900000,
    )
    .await;
    signed_participant_event(
        &app,
        &roster,
        "join-b",
        "participant_joined",
        room,
        "PA_b",
        1718900001,
    )
    .await;
    signed_participant_event(
        &app,
        &roster,
        "late-leave-a",
        "participant_left",
        room,
        "PA_a",
        1718900002,
    )
    .await;
    let published: Vec<_> = bus
        .published()
        .into_iter()
        .filter(|(subject, _)| subject == SUBJECT)
        .map(|(_, payload)| RoomEvent::decode(&payload).unwrap())
        .collect();
    assert_eq!(published.len(), 3);
    assert_eq!(published[2].event_id, "late-leave-a");
    assert_eq!(published[2].kind, RoomEventKind::Left as i32);
    assert!(topology.snapshot().is_online(wallet), "PA_b is still live");
}

/// A room whose LiveKit name is not its canonical name is one occupancy reads
/// refuse; its events still reach the access log but never online status.
#[tokio::test]
async fn an_event_in_a_room_reads_refuse_is_neither_applied_nor_published() {
    /// Resolves every room to the world's canonical scene room under another name.
    struct Renamed;
    #[async_trait::async_trait]
    impl crate::interfaces::SceneIdentity for Renamed {
        async fn classify_room(
            &self,
            _: &str,
        ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
            let world = crate::world_identity::WorldName::parse("w.dcl.eth").unwrap();
            Ok(crate::rooms::RoomClassification::Canonical(
                crate::rooms::ResolvedRoom {
                    room: "w1:9:w.dcl.ethbafycanonical".into(),
                    realm: crate::world_identity::RealmId::World(world),
                    scene_id: Some(crate::world_identity::SceneId::parse("bafycanonical").unwrap()),
                    deployment: None,
                },
            ))
        }
        async fn resolve(
            &self,
            _: crate::rooms::RoomRequest<'_>,
        ) -> Result<crate::rooms::ResolvedRoom, crate::rooms::ResolveError> {
            Err(crate::rooms::ResolveError::UnresolvedRoom("fixture".into()))
        }
        async fn world_scene(
            &self,
            _: &crate::world_identity::WorldName,
            _: &crate::world_identity::SceneId,
        ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
            Ok(None)
        }
        async fn world_active_scene(
            &self,
            _: &crate::world_identity::WorldName,
        ) -> Result<Option<crate::rooms::ActiveDeployment>, crate::rooms::ResolveError> {
            Ok(None)
        }
        async fn world_scene_count(
            &self,
            world: &crate::world_identity::WorldName,
        ) -> Result<usize, crate::rooms::ResolveError> {
            Ok(usize::from(self.world_active_scene(world).await?.is_some()))
        }
    }
    let bus = Arc::new(super::bus::InProcessBus::new());
    let Some((app, topology, sink, roster)) =
        presence_webhook_state(bus.clone(), Arc::new(Renamed)).await
    else {
        return;
    };
    signed_participant_event(
        &app,
        &roster,
        "legacy-join",
        "participant_joined",
        "scene-w.dcl.eth-bafylegacy",
        "PA_legacy",
        1718900000,
    )
    .await;
    assert_eq!(sink.0.lock().len(), 1, "the access log still gets it");
    assert!(bus.published().is_empty());
    assert!(topology.snapshot().wallets.is_empty());
}

/// Kicks a seated wallet through the moderator route against a
/// RemoveParticipant fixture answering `status`; returns the route's
/// outcome and the presence rows left.
async fn kick_with_removal_status(
    status: StatusCode,
) -> Option<(Result<serde_json::Value, super::errors::ApiError>, usize)> {
    let pool = scratch().await?;
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/RemoveParticipant",
        axum::routing::post(move || async move {
            (status, Json(serde_json::json!({ "code": "unavailable" })))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let state = state_with(pool.clone(), settings);
    let community = seed_community(&pool).await;
    let member = wallet();
    state
        .voice_db
        .join_user_to_community_room(community, &member, false)
        .await
        .unwrap();
    let outcome = voice::community_kick_player(
        State(state.clone()),
        Path((community.to_string(), member.as_str().to_owned())),
    )
    .await
    .map(|Json(body)| body);
    server.abort();
    let rows = state
        .voice_db
        .community_users_in_room(community)
        .await
        .unwrap()
        .len();
    Some((outcome, rows))
}

#[tokio::test]
async fn community_kick_reports_failed_livekit_removal() {
    let Some((outcome, rows)) = kick_with_removal_status(StatusCode::SERVICE_UNAVAILABLE).await
    else {
        return;
    };
    let error = outcome.unwrap_err();
    assert_eq!(error.code, 500);
    assert!(error.message.contains("livekit remove participant"));
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn community_kick_of_absent_participant_succeeds() {
    let Some((outcome, rows)) = kick_with_removal_status(StatusCode::NOT_FOUND).await else {
        return;
    };
    assert_eq!(
        outcome.unwrap()["message"],
        "User kicked from voice chat successfully"
    );
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn community_rpc_kick_reports_failed_livekit_removal() {
    use super::voice::rooms::{VoiceRooms, VoiceUnavailable};
    let Some(pool) = scratch().await else { return };
    let member = wallet();
    let identity = member.as_str().to_owned();
    let fixture = axum::Router::new()
        .route(
            "/twirp/livekit.RoomService/GetParticipant",
            axum::routing::post(move || {
                let identity = identity.clone();
                async move { Json(serde_json::json!({ "identity": identity })) }
            }),
        )
        .route(
            "/twirp/livekit.RoomService/RemoveParticipant",
            axum::routing::post(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({ "code": "unavailable" })),
                )
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let state = comms_state(pool.clone(), settings);
    let community = seed_community(&pool).await;
    state
        .voice_db
        .join_user_to_community_room(community, &member, false)
        .await
        .unwrap();
    let outcome = state
        .kick_player(community.as_uuid(), member.as_str())
        .await;
    server.abort();
    assert!(
        matches!(&outcome, Err(VoiceUnavailable::Failed(m)) if m.contains("livekit remove participant")),
        "{outcome:?}"
    );
    assert!(
        state
            .voice_db
            .community_users_in_room(community)
            .await
            .unwrap()
            .is_empty()
    );
}
