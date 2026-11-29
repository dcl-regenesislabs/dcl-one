//! The strict scene room reads through the mounted gatekeeper router, against a local Twirp
//! fixture: a LiveKit failure is a 503, only a Twirp `not_found` room reads as empty.

use super::*;

type Reply = (u16, String);

#[derive(Default)]
struct Twirp {
    rooms: parking_lot::Mutex<Option<Reply>>,
    participants: parking_lot::Mutex<Option<Reply>>,
    asked: parking_lot::Mutex<Vec<String>>,
}

fn reply((status, body): Reply) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}

async fn twirp(fixture: Arc<Twirp>) -> (Settings, tokio::task::JoinHandle<()>) {
    let rooms = fixture.clone();
    let app = axum::Router::new()
        .route(
            "/twirp/livekit.RoomService/ListRooms",
            axum::routing::post(move || {
                let rooms = rooms.clone();
                async move { reply(rooms.rooms.lock().clone().unwrap_or((200, "{}".into()))) }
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
                    reply(
                        fixture
                            .participants
                            .lock()
                            .clone()
                            .unwrap_or((200, "{}".into())),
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

async fn read(
    settings: Settings,
    key: Option<&str>,
    prefix: &str,
    local: &str,
) -> (StatusCode, serde_json::Value) {
    let path = format!("{prefix}{local}");
    let router = crate::gatekeeper::router(lazy_state(settings));
    let app = if prefix.is_empty() {
        router
    } else {
        axum::Router::new().nest(prefix, router)
    };
    let mut request = Request::builder()
        .method("GET")
        .uri(&path)
        .body(Body::empty())
        .unwrap();
    if let Some(key) = key {
        *request.headers_mut() = signed(key, "get", &path, "{}").await;
    }
    body_json(app.oneshot(request).await.unwrap()).await
}

const PREFIXES: [&str; 2] = ["", "/comms-gatekeeper"];

fn participant(identity: &str, sid: &str) -> serde_json::Value {
    serde_json::json!({ "identity": identity, "sid": sid })
}

#[tokio::test]
async fn the_list_names_every_occupied_scene_room_and_nothing_else() {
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
            { "name": "world-boedo.dcl.eth", "sid": "RM_5", "num_participants": 3 },
            { "name": "island-I1", "sid": "RM_6", "num_participants": 4 },
            { "name": "private-messages", "sid": "RM_7", "num_participants": 9 },
        ]})
        .to_string(),
    ));
    let (settings, task) = twirp(fixture).await;
    for prefix in PREFIXES {
        let (status, body) = read(
            settings.clone(),
            Some(AUTHORITATIVE_KEY),
            prefix,
            "/v1/scene-rooms",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut expected = vec![
            serde_json::json!({ "room": "scene:main:bafkreigenesis", "realm": "main", "sceneId": "bafkreigenesis", "numParticipants": 2 }),
            serde_json::json!({ "room": world_room, "realm": "boedo.dcl.eth", "sceneId": "bafkreiworld", "numParticipants": 1 }),
        ];
        expected.sort_by(|a, b| a["room"].as_str().cmp(&b["room"].as_str()));
        assert_eq!(body, serde_json::json!({ "rooms": expected }));
    }
    task.abort();
}

#[tokio::test]
async fn a_failed_or_malformed_room_list_is_a_503() {
    for answer in [
        (500, r#"{"code":"internal","msg":"boom"}"#.to_owned()),
        (
            200,
            r#"{"rooms":[{"name":"scene:main:x","num_participants":-1}]}"#.to_owned(),
        ),
        (200, "not json".to_owned()),
        (
            200,
            r#"{"rooms":[{"name":"scene:main:x","sid":"RM_1"}]}"#.to_owned(),
        ),
    ] {
        let fixture = Arc::new(Twirp::default());
        *fixture.rooms.lock() = Some(answer.clone());
        let (settings, task) = twirp(fixture).await;
        let (status, body) = read(settings, Some(AUTHORITATIVE_KEY), "", "/v1/scene-rooms").await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{answer:?}: {body}"
        );
        assert_eq!(body["error"], "livekit-unavailable");
        task.abort();
    }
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
        let (status, body) = read(
            settings.clone(),
            Some(AUTHORITATIVE_KEY),
            prefix,
            "/v1/scene-rooms/main/bafkreigenesis",
        )
        .await;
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
        "/v1/scene-rooms/Boedo.dcl.eth/bafkreiworld",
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
async fn only_a_twirp_not_found_room_reads_empty() {
    for (answer, expected) in [
        (
            (404, r#"{"code":"not_found","msg":"requested room does not exist"}"#.to_owned()),
            StatusCode::OK,
        ),
        (
            (200, serde_json::json!({ "participants": [participant("authoritative-server", "PA_1")] }).to_string()),
            StatusCode::OK,
        ),
        ((404, "404 page not found".to_owned()), StatusCode::SERVICE_UNAVAILABLE),
        (
            (500, r#"{"code":"internal","msg":"boom"}"#.to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            (200, r#"{"participants":[{"identity":"0xabc"}]}"#.to_owned()),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ] {
        let fixture = Arc::new(Twirp::default());
        *fixture.participants.lock() = Some(answer.clone());
        let (settings, task) = twirp(fixture).await;
        let (status, body) = read(
            settings,
            Some(AUTHORITATIVE_KEY),
            "",
            "/v1/scene-rooms/main/bafkreigenesis",
        )
        .await;
        assert_eq!(status, expected, "{answer:?}: {body}");
        if expected == StatusCode::OK {
            assert_eq!(body["participants"], serde_json::json!([]));
        } else {
            assert_eq!(body["error"], "livekit-unavailable");
        }
        task.abort();
    }
}

#[tokio::test]
async fn an_unreachable_or_unconfigured_livekit_is_a_503() {
    let closed = with_authoritative(AUTHORITATIVE_KEY);
    let mut unconfigured = closed.clone();
    unconfigured.livekit.configured = false;
    for settings in [closed, unconfigured] {
        for local in ["/v1/scene-rooms", "/v1/scene-rooms/main/bafkreigenesis"] {
            let (status, body) = read(settings.clone(), Some(AUTHORITATIVE_KEY), "", local).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{local}: {body}");
            assert_eq!(body["error"], "livekit-unavailable");
        }
    }
}

#[tokio::test]
async fn only_the_authoritative_key_reads_scene_rooms() {
    let unset = Settings::for_tests();
    for local in ["/v1/scene-rooms", "/v1/scene-rooms/main/bafkreigenesis"] {
        for (settings, key) in [
            (with_authoritative(AUTHORITATIVE_KEY), None),
            (with_authoritative(AUTHORITATIVE_KEY), Some(OUTSIDER_KEY)),
            (unset.clone(), Some(AUTHORITATIVE_KEY)),
        ] {
            let (status, body) = read(settings, key, "/comms-gatekeeper", local).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{local} {key:?}: {body}");
        }
    }
}

#[tokio::test]
async fn a_signature_opens_only_the_room_it_names() {
    let app = axum::Router::new().nest(
        "/comms-gatekeeper",
        crate::gatekeeper::router(lazy_state(with_authoritative(AUTHORITATIVE_KEY))),
    );
    let mut request = Request::builder()
        .method("GET")
        .uri("/comms-gatekeeper/v1/scene-rooms/main/bafkreiother")
        .body(Body::empty())
        .unwrap();
    *request.headers_mut() = signed(
        AUTHORITATIVE_KEY,
        "get",
        "/comms-gatekeeper/v1/scene-rooms/main/bafkreigenesis",
        "{}",
    )
    .await;
    let (status, body) = body_json(app.oneshot(request).await.unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
}

#[tokio::test]
async fn a_name_that_is_not_a_scene_room_is_a_400() {
    for local in [
        "/v1/scene-rooms/main/a:b",
        "/v1/scene-rooms/a:b/bafkreigenesis",
        "/v1/scene-rooms/boedo.dcl.eth/a%20b",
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
