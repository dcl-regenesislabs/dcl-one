//! The strict scene room reads through the mounted gatekeeper router, against a local Twirp
//! fixture: anything but a complete LiveKit answer is a 503, never an empty room.

use super::*;
use crate::shared::test_keys::{Shape, signed_at};

type Reply = (u16, String);

const NO_ROOMS: &str = r#"{"rooms":[]}"#;
const NO_PARTICIPANTS: &str = r#"{"participants":[]}"#;

#[derive(Default)]
struct Twirp {
    rooms: parking_lot::Mutex<Option<Reply>>,
    participants: parking_lot::Mutex<Option<Reply>>,
    asked: parking_lot::Mutex<Vec<String>>,
    /// Never answer, as a LiveKit that accepted the call and stalled.
    hang: std::sync::atomic::AtomicBool,
}

fn reply((status, body): Reply) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

/// A Twirp RoomService answering as LiveKit does when nothing is set: empty lists.
async fn twirp(fixture: Arc<Twirp>) -> (Settings, tokio::task::JoinHandle<()>) {
    let rooms = fixture.clone();
    let app = axum::Router::new()
        .route(
            "/twirp/livekit.RoomService/ListRooms",
            axum::routing::post(move || {
                let rooms = rooms.clone();
                async move {
                    if rooms.hang.load(std::sync::atomic::Ordering::Relaxed) {
                        std::future::pending::<()>().await;
                    }
                    reply(rooms.rooms.lock().clone().unwrap_or((200, NO_ROOMS.into())))
                }
            }),
        )
        .route(
            "/twirp/livekit.RoomService/ListParticipants",
            axum::routing::post(move |Json(body): Json<serde_json::Value>| {
                let fixture = fixture.clone();
                async move {
                    fixture
                        .asked
                        .lock()
                        .push(body["room"].as_str().unwrap_or_default().to_owned());
                    if fixture.hang.load(std::sync::atomic::Ordering::Relaxed) {
                        std::future::pending::<()>().await;
                    }
                    reply(
                        fixture
                            .participants
                            .lock()
                            .clone()
                            .unwrap_or((200, NO_PARTICIPANTS.into())),
                    )
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut settings = with_authoritative(AUTHORITATIVE_KEY);
    settings.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (settings, task)
}

async fn send(
    settings: Settings,
    prefix: &str,
    path: &str,
    headers: HeaderMap,
) -> (StatusCode, serde_json::Value) {
    let router = crate::gatekeeper::router(lazy_state(settings));
    let app = if prefix.is_empty() {
        router
    } else {
        axum::Router::new().nest(prefix, router)
    };
    let mut request = Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .unwrap();
    *request.headers_mut() = headers;
    body_json(app.oneshot(request).await.unwrap()).await
}

async fn read(
    settings: Settings,
    key: Option<&str>,
    prefix: &str,
    local: &str,
) -> (StatusCode, serde_json::Value) {
    let path = format!("{prefix}{local}");
    // The signature covers the path, not the query.
    let signed_path = path.split('?').next().unwrap_or(&path);
    let headers = match key {
        Some(key) => signed(key, "get", signed_path, "{}").await,
        None => HeaderMap::new(),
    };
    send(settings, prefix, &path, headers).await
}

const PREFIXES: [&str; 2] = ["", "/comms-gatekeeper"];
const ROSTER: &str = "/v1/scene-rooms/main/bafkreigenesis";
const LIST: &str = "/v1/scene-rooms?occupied=true";

fn participant(identity: &str, sid: &str) -> serde_json::Value {
    serde_json::json!({ "identity": identity, "sid": sid })
}

#[tokio::test]
async fn the_list_names_every_occupied_genesis_and_world_scene_room_and_nothing_else() {
    let world_room = crate::rooms::worlds_service_scene_room(
        &crate::world_identity::WorldName::parse("Boedo.dcl.eth").unwrap(),
        &crate::world_identity::SceneId::parse("bafkreiworld").unwrap(),
    );
    let fixture = Arc::new(Twirp::default());
    *fixture.rooms.lock() = Some((
        200,
        serde_json::json!({ "rooms": [
            { "name": "scene:main:bafkreigenesis", "sid": "RM_1", "num_participants": 2 },
            { "name": world_room, "sid": "RM_2", "numParticipants": "1" },
            { "name": "scene:main:bafkreiempty", "sid": "RM_3", "num_participants": 0 },
            { "name": "scene:any-realm-a-player-signs:bafkreigenesis", "sid": "RM_4", "num_participants": 1 },
            { "name": "scene:MAIN:bafkreigenesis", "sid": "RM_5", "num_participants": 1 },
            { "name": "scene:main:boedo.dcl.eth", "sid": "RM_6", "num_participants": 1 },
            { "name": "world-boedo.dcl.eth", "sid": "RM_7", "num_participants": 3 },
            { "name": "island-I1", "sid": "RM_8", "num_participants": 4 },
            { "name": "private-messages", "sid": "RM_9", "num_participants": 9 },
            { "name": "scene:main:bafkreinocount", "sid": "RM_10" },
        ]})
        .to_string(),
    ));
    let (settings, task) = twirp(fixture).await;
    for prefix in PREFIXES {
        let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), prefix, LIST).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut expected = vec![
            serde_json::json!({ "room": "scene:main:bafkreigenesis", "realm": "main", "sceneId": "bafkreigenesis", "numParticipants": 2 }),
            serde_json::json!({ "room": world_room, "realm": "boedo.dcl.eth", "sceneId": "bafkreiworld", "numParticipants": 1 }),
        ];
        expected.sort_by(|a, b| a["room"].as_str().cmp(&b["room"].as_str()));
        assert_eq!(body, serde_json::json!({ "rooms": expected }));
    }
    let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    task.abort();
}

#[tokio::test]
async fn an_empty_room_list_is_an_empty_answer() {
    let (settings, task) = twirp(Arc::new(Twirp::default())).await;
    let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::json!({ "rooms": [] }));
    task.abort();
}

#[tokio::test]
async fn a_failed_incomplete_or_malformed_room_list_is_a_503() {
    for answer in [
        (200, "{}".to_owned()),
        (200, r#"{"rooms":null}"#.to_owned()),
        (500, r#"{"code":"internal","msg":"boom"}"#.to_owned()),
        (404, r#"{"code":"not_found","msg":"not found"}"#.to_owned()),
        (
            200,
            r#"{"rooms":[{"name":"scene:main:x","sid":"RM_1","num_participants":-1}]}"#.to_owned(),
        ),
        (200, "not json".to_owned()),
        (
            200,
            format!(r#"{{"rooms":[],"pad":"{}"}}"#, "x".repeat(8 << 20)),
        ),
    ] {
        let fixture = Arc::new(Twirp::default());
        *fixture.rooms.lock() = Some(answer.clone());
        let (settings, task) = twirp(fixture).await;
        let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", LIST).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{answer:?}: {body}"
        );
        assert_eq!(body["error"], "livekit-unavailable");
        task.abort();
    }
}

/// On a node whose `REALM_NAME` is `other`, Genesis City's rooms are `scene:other:<sceneId>`,
/// read and listed as `main`; `scene:main:<sceneId>` is any other shared realm's room there.
#[tokio::test]
async fn genesis_rooms_are_named_with_the_node_realm() {
    let wallet = address_of(KEY);
    let fixture = Arc::new(Twirp::default());
    *fixture.rooms.lock() = Some((
        200,
        serde_json::json!({ "rooms": [
            { "name": "scene:other:bafkreigenesis", "sid": "RM_1", "num_participants": 2 },
            { "name": "scene:main:bafkreigenesis", "sid": "RM_2", "num_participants": 1 },
            { "name": "scene:OTHER:bafkreigenesis", "sid": "RM_3", "num_participants": 1 },
            { "name": "scene:any-realm-a-player-signs:bafkreigenesis", "sid": "RM_4", "num_participants": 1 },
        ]})
        .to_string(),
    ));
    *fixture.participants.lock() = Some((
        200,
        serde_json::json!({ "participants": [participant(&wallet, "PA_1")] }).to_string(),
    ));
    let (mut settings, task) = twirp(fixture.clone()).await;
    settings.realm_name = "other".into();
    let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        serde_json::json!({ "rooms": [
            { "room": "scene:other:bafkreigenesis", "realm": "main", "sceneId": "bafkreigenesis", "numParticipants": 2 },
        ]})
    );
    let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", ROSTER).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["room"], "scene:other:bafkreigenesis");
    assert_eq!(body["realm"], "main");
    assert_eq!(
        fixture.asked.lock().last().map(String::as_str),
        Some("scene:other:bafkreigenesis")
    );
    let (status, body) = read(
        settings,
        Some(AUTHORITATIVE_KEY),
        "",
        "/v1/scene-rooms/other/bafkreigenesis",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    task.abort();
}

#[tokio::test]
async fn the_roster_lists_each_wallet_once_and_never_the_server() {
    let wallet = address_of(KEY);
    let fixture = Arc::new(Twirp::default());
    *fixture.participants.lock() = Some((
        200,
        serde_json::json!({ "participants": [
            participant(&wallet.to_uppercase().replacen("0X", "0x", 1), "PA_1"),
            participant(&format!("{wallet}:second-tab"), "PA_2"),
            participant("authoritative-server", "PA_3"),
            participant("streamer-bot", "PA_4"),
        ]})
        .to_string(),
    ));
    let (settings, task) = twirp(fixture.clone()).await;
    for prefix in PREFIXES {
        let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), prefix, ROSTER).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body,
            serde_json::json!({
                "room": "scene:main:bafkreigenesis",
                "realm": "main",
                "sceneId": "bafkreigenesis",
                "participants": [wallet.to_lowercase()],
            })
        );
    }
    let (status, body) = read(
        settings,
        Some(AUTHORITATIVE_KEY),
        "",
        "/v1/scene-rooms/boedo.dcl.eth/bafkreiworld",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["realm"], "boedo.dcl.eth");
    assert!(body["room"].as_str().unwrap().starts_with("w1:"), "{body}");
    assert_eq!(
        fixture.asked.lock().last().map(String::as_str),
        body["room"].as_str()
    );
    task.abort();
}

#[tokio::test]
async fn only_a_complete_roster_reads_empty() {
    for (answer, expected) in [
        ((200, NO_PARTICIPANTS.to_owned()), StatusCode::OK),
        (
            (
                200,
                serde_json::json!({ "participants": [participant("authoritative-server", "PA_1")] })
                    .to_string(),
            ),
            StatusCode::OK,
        ),
        ((200, "{}".to_owned()), StatusCode::SERVICE_UNAVAILABLE),
        (
            (200, r#"{"participants":null}"#.to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (
                404,
                r#"{"code":"not_found","msg":"requested room does not exist"}"#.to_owned(),
            ),
            StatusCode::OK,
        ),
        (
            (
                404,
                r#"{"code":"not_found","msg":"participant does not exist"}"#.to_owned(),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (
                200,
                format!(r#"{{"participants":[],"pad":"{}"}}"#, "x".repeat(8 << 20)),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (404, "404 page not found".to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (500, r#"{"code":"internal","msg":"boom"}"#.to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (200, r#"{"participants":[{"identity":"0xabc"}]}"#.to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (
                200,
                serde_json::json!({ "participants": [
                    participant("0x00000000000000000000000000000000000000aa", "PA_1"),
                    participant("0x00000000000000000000000000000000000000aa", "PA_2"),
                ]})
                .to_string(),
            ),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let fixture = Arc::new(Twirp::default());
        *fixture.participants.lock() = Some(answer.clone());
        let (settings, task) = twirp(fixture).await;
        let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", ROSTER).await;
        assert_eq!(status, expected, "{answer:?}: {body}");
        if expected == StatusCode::OK {
            assert_eq!(body["participants"], serde_json::json!([]));
        } else {
            assert_eq!(body["error"], "livekit-unavailable");
        }
        task.abort();
    }
}

/// Real time: a paused clock can fire the deadline before a live fixture answers.
#[tokio::test]
async fn a_livekit_that_never_answers_is_a_503_at_the_deadline() {
    let fixture = Arc::new(Twirp::default());
    fixture
        .hang
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let (settings, task) = twirp(fixture).await;
    let started = std::time::Instant::now();
    let (list, roster) = tokio::join!(
        read(settings.clone(), Some(AUTHORITATIVE_KEY), "", LIST),
        read(settings, Some(AUTHORITATIVE_KEY), "", ROSTER),
    );
    assert!(started.elapsed() >= std::time::Duration::from_secs(4));
    for (status, body) in [list, roster] {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["error"], "livekit-unavailable");
    }
    task.abort();
}

#[tokio::test]
async fn answers_are_never_stored() {
    let (settings, task) = twirp(Arc::new(Twirp::default())).await;
    for local in [LIST, ROSTER] {
        let mut request = Request::builder()
            .method("GET")
            .uri(local)
            .body(Body::empty())
            .unwrap();
        let path = local.split('?').next().unwrap_or(local);
        *request.headers_mut() = signed(AUTHORITATIVE_KEY, "get", path, "{}").await;
        let response = crate::gatekeeper::router(lazy_state(settings.clone()))
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{local}");
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .unwrap(),
            "no-store",
            "{local}"
        );
    }
    task.abort();
}

#[tokio::test]
async fn an_unreachable_or_unconfigured_livekit_is_a_503() {
    let closed = with_authoritative(AUTHORITATIVE_KEY);
    let mut unconfigured = closed.clone();
    unconfigured.livekit.configured = false;
    for settings in [closed, unconfigured] {
        for local in [LIST, ROSTER] {
            let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", local).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{local}: {body}");
            assert_eq!(body["error"], "livekit-unavailable");
        }
    }
}

/// Unsigned is 401, another wallet 403, no authoritative address configured 503.
#[tokio::test]
async fn only_the_authoritative_key_reads_scene_rooms() {
    let unset = Settings::for_tests();
    for local in [LIST, ROSTER] {
        for (settings, key, expected) in [
            (
                with_authoritative(AUTHORITATIVE_KEY),
                None,
                StatusCode::UNAUTHORIZED,
            ),
            (
                with_authoritative(AUTHORITATIVE_KEY),
                Some(OUTSIDER_KEY),
                StatusCode::FORBIDDEN,
            ),
            (
                unset.clone(),
                Some(AUTHORITATIVE_KEY),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (unset.clone(), None, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let (status, body) = read(settings, key, "/comms-gatekeeper", local).await;
            assert_eq!(status, expected, "{local} {key:?}: {body}");
            if expected == StatusCode::SERVICE_UNAVAILABLE {
                assert_eq!(body["error"], "authority-not-configured");
            }
        }
    }
}

#[tokio::test]
async fn the_list_requires_the_explicit_occupied_filter() {
    let (settings, task) = twirp(Arc::new(Twirp::default())).await;
    for local in [
        "/v1/scene-rooms",
        "/v1/scene-rooms?occupied=false",
        "/v1/scene-rooms?occupied=TRUE",
        "/v1/scene-rooms?occupied=true&realm=main",
        "/v1/scene-rooms?occupied",
    ] {
        let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", local).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{local}: {body}");
        assert_eq!(body["error"], "occupied-required", "{local}");
    }
    let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    task.abort();
}

/// A REALM_NAME that cannot name a Genesis room is the node's fault, never an empty room.
#[tokio::test]
async fn a_node_that_hosts_no_genesis_room_answers_503_for_genesis_only() {
    let (mut settings, task) = twirp(Arc::new(Twirp::default())).await;
    settings.realm_name = " main".into();
    let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", ROSTER).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "genesis-not-hosted");
    let (status, body) = read(
        settings.clone(),
        Some(AUTHORITATIVE_KEY),
        "",
        "/v1/scene-rooms/boedo.dcl.eth/bafkreiworld",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = read(
        settings.clone(),
        Some(AUTHORITATIVE_KEY),
        "",
        "/v1/scene-rooms/main/a:b",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", LIST).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    task.abort();
}

#[tokio::test]
async fn an_expired_signature_is_refused() {
    let stale = (chrono::Utc::now().timestamp_millis() - 10 * 60 * 1000).to_string();
    for local in ["/v1/scene-rooms", ROSTER] {
        let path = format!("/comms-gatekeeper{local}");
        let headers = signed_at(
            AUTHORITATIVE_KEY,
            Shape::V6,
            "get",
            &path,
            "{}",
            "{}",
            &stale,
        )
        .await;
        let (status, body) = send(
            with_authoritative(AUTHORITATIVE_KEY),
            "/comms-gatekeeper",
            &path,
            headers,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{local}: {body}");
    }
}

#[tokio::test]
async fn a_signature_opens_only_the_path_it_names() {
    for (signed_local, sent_local) in [
        (ROSTER, "/v1/scene-rooms/main/bafkreiother"),
        (ROSTER, "/v1/scene-rooms"),
        ("/v1/scene-rooms", ROSTER),
    ] {
        let headers = signed(
            AUTHORITATIVE_KEY,
            "get",
            &format!("/comms-gatekeeper{signed_local}"),
            "{}",
        )
        .await;
        let (status, body) = send(
            with_authoritative(AUTHORITATIVE_KEY),
            "/comms-gatekeeper",
            &format!("/comms-gatekeeper{sent_local}"),
            headers,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{signed_local} -> {sent_local}: {body}"
        );
    }
}

/// A signature over the path the proxy says the client asked for (`x-original-path`) opens the
/// route only when that path ends with the route's own.
#[tokio::test]
async fn the_proxy_original_path_is_a_candidate_only_for_the_same_route() {
    let (settings, task) = twirp(Arc::new(Twirp::default())).await;
    for (original, expected) in [
        (format!("/comms-gatekeeper{ROSTER}"), StatusCode::OK),
        (
            "/comms-gatekeeper/v1/scene-rooms/main/bafkreiother".to_owned(),
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let mut headers = signed(AUTHORITATIVE_KEY, "get", &original, "{}").await;
        headers.insert("x-original-path", HeaderValue::from_str(&original).unwrap());
        let (status, body) = send(settings.clone(), "", ROSTER, headers).await;
        assert_eq!(status, expected, "{original}: {body}");
    }
    task.abort();
}

#[tokio::test]
async fn non_canonical_input_is_a_400() {
    for local in [
        "/v1/scene-rooms/main/a:b",
        "/v1/scene-rooms/a:b/bafkreigenesis",
        "/v1/scene-rooms/boedo.dcl.eth/a%20b",
        "/v1/scene-rooms/MAIN/bafkreigenesis",
        "/v1/scene-rooms/Boedo.dcl.eth/bafkreiworld",
        "/v1/scene-rooms/main/%20bafkreigenesis",
        "/v1/scene-rooms/main/boedo.dcl.eth",
        "/v1/scene-rooms/hela/bafkreigenesis",
    ] {
        let (status, body) = read(
            with_authoritative(AUTHORITATIVE_KEY),
            Some(AUTHORITATIVE_KEY),
            "",
            local,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{local}: {body}");
    }
}
