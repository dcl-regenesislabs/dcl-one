//! The strict scene room reads through the mounted gatekeeper router, against a local Twirp
//! fixture answering as LiveKit with psrpc participant reads: anything but a complete LiveKit
//! answer is a 503, never an empty room.

use super::*;
use crate::shared::livekit::test_support::FakeLivekit;
use crate::shared::test_keys::{Shape, signed_at};

const NO_PARTICIPANTS: &str = r#"{"participants":[]}"#;

/// Serves `fixture` as the gatekeeper's LiveKit.
async fn twirp(fixture: Arc<FakeLivekit>) -> (Settings, tokio::task::JoinHandle<()>) {
    let (api_url, task) = fixture.serve().await;
    let mut settings = with_authoritative(AUTHORITATIVE_KEY);
    settings.livekit.api_url = api_url;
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
    let fixture = Arc::new(FakeLivekit::default());
    *fixture.list_reply.lock() = Some((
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
    let (settings, task) = twirp(Arc::new(FakeLivekit::default())).await;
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
        let fixture = Arc::new(FakeLivekit::default());
        *fixture.list_reply.lock() = Some(answer.clone());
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
    let fixture = Arc::new(FakeLivekit::default());
    *fixture.list_reply.lock() = Some((
        200,
        serde_json::json!({ "rooms": [
            { "name": "scene:other:bafkreigenesis", "sid": "RM_1", "num_participants": 2 },
            { "name": "scene:main:bafkreigenesis", "sid": "RM_2", "num_participants": 1 },
            { "name": "scene:OTHER:bafkreigenesis", "sid": "RM_3", "num_participants": 1 },
            { "name": "scene:any-realm-a-player-signs:bafkreigenesis", "sid": "RM_4", "num_participants": 1 },
        ]})
        .to_string(),
    ));
    fixture.host("scene:other:bafkreigenesis", Vec::new());
    *fixture.participants_reply.lock() = Some((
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
        fixture
            .rooms_asked("ListParticipants")
            .last()
            .map(String::as_str),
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
    let fixture = Arc::new(FakeLivekit::default());
    fixture.host("scene:main:bafkreigenesis", Vec::new());
    fixture.host(
        &crate::rooms::worlds_service_scene_room(
            &crate::world_identity::WorldName::parse("boedo.dcl.eth").unwrap(),
            &crate::world_identity::SceneId::parse("bafkreiworld").unwrap(),
        ),
        Vec::new(),
    );
    *fixture.participants_reply.lock() = Some((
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
        fixture
            .rooms_asked("ListParticipants")
            .last()
            .map(String::as_str),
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
        let fixture = Arc::new(FakeLivekit::default());
        fixture.host("scene:main:bafkreigenesis", Vec::new());
        *fixture.participants_reply.lock() = Some(answer.clone());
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

/// LiveKit lists a room while anyone is in it, so an unlisted room is empty without a
/// participant read, which for a room no node hosts would wait for psrpc and answer 503.
#[tokio::test]
async fn an_unlisted_room_is_an_empty_roster_without_a_participant_read() {
    let fixture = Arc::new(FakeLivekit::default());
    fixture.host("scene:main:bafkreiother", Vec::new());
    let (settings, task) = twirp(fixture.clone()).await;
    for local in [ROSTER, "/v1/scene-rooms/boedo.dcl.eth/bafkreiworld"] {
        let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", local).await;
        assert_eq!(status, StatusCode::OK, "{local}: {body}");
        assert_eq!(body["participants"], serde_json::json!([]), "{local}");
    }
    assert!(fixture.rooms_asked("ListParticipants").is_empty());
    task.abort();
}

/// A failed `ListRooms` is an outage, and a listed room no node answers for is a leftover room:
/// neither is an empty roster.
#[tokio::test]
async fn a_failed_room_list_or_a_listed_room_without_a_node_is_a_503() {
    let down = Arc::new(FakeLivekit::default());
    *down.list_reply.lock() = Some((500, r#"{"code":"internal","msg":"boom"}"#.into()));
    let leftover = Arc::new(FakeLivekit::default());
    leftover.list("scene:main:bafkreigenesis", 1);
    for (fixture, asked) in [(down, 0), (leftover, 1)] {
        let (settings, task) = twirp(fixture.clone()).await;
        let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", ROSTER).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["error"], "livekit-unavailable");
        assert_eq!(fixture.rooms_asked("ListParticipants").len(), asked);
        task.abort();
    }
}

/// Real time: a paused clock can fire the deadline before a live fixture answers.
#[tokio::test]
async fn a_livekit_that_never_answers_is_a_503_at_the_deadline() {
    let fixture = Arc::new(FakeLivekit::default());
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
    let (settings, task) = twirp(Arc::new(FakeLivekit::default())).await;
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
    let (settings, task) = twirp(Arc::new(FakeLivekit::default())).await;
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
    let (mut settings, task) = twirp(Arc::new(FakeLivekit::default())).await;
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
    let (settings, task) = twirp(Arc::new(FakeLivekit::default())).await;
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
        "/v1/scene-rooms/main/a%3Fb",
        "/v1/scene-rooms/main/%25",
        "/v1/scene-rooms/main/bafkrei_genesis",
        "/v1/scene-rooms/main/b64-cHJldmlldw",
        "/v1/scene-rooms/boedo.dcl.eth/bafkrei-world",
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
