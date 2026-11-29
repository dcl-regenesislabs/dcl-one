//! The controller and the mint endpoint against a fake Kubernetes API, gatekeeper and content
//! server on loopback: a join creates the scene's pod with the contract's metadata, either
//! replica's create of it succeeds, the mint endpoint mints only for the pod's own scene, and
//! an emptied room's pod is stopped after the grace period.

#![allow(clippy::unwrap_used, reason = "test support")]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use clap::Parser;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tower::ServiceExt;

use catalyst_comms::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType};
use catalyst_multiplayer_hosting::assignment::{self, ANNOTATION_ROOM_EMPTY_SINCE};
use catalyst_multiplayer_hosting::config::Cli;
use catalyst_multiplayer_hosting::content::ContentClient;
use catalyst_multiplayer_hosting::controller::{Controller, Start, Target};
use catalyst_multiplayer_hosting::gatekeeper::Gatekeeper;
use catalyst_multiplayer_hosting::guards::Guards;
use catalyst_multiplayer_hosting::mint::{Minter, PATH};
use catalyst_multiplayer_hosting::pods::{PodTemplate, Pods};

const KEY: &str = "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
const ENGINE: &str = "registry.example.org/engine@sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SUPERVISOR: &str = "registry.example.org/supervisor@sha256:2222222222222222222222222222222222222222222222222222222222222222";
const NS: &str = "scenes";
const SCENE_A: &str = "bafkreiscenea";
const SCENE_B: &str = "bafkreisceneb";
const SESSION: &str = "0x00000000000000000000000000000000000000aa";

#[derive(Default)]
struct World {
    pods: BTreeMap<String, Value>,
    /// token -> (pod name, pod uid)
    tokens: HashMap<String, (String, String)>,
    /// entity id -> (base parcel, multiplayer)
    entities: HashMap<String, (String, bool)>,
    /// pointer -> active entity id
    active: HashMap<String, String>,
    /// pointer -> wallets
    rooms: HashMap<String, Vec<String>>,
    /// world entity id -> (declared world name, base parcel)
    world_entities: HashMap<String, (String, String)>,
    next_uid: u32,
}

type Shared = Arc<Mutex<World>>;

fn status(code: u16, reason: &str) -> Response {
    (
        StatusCode::from_u16(code).unwrap(),
        Json(json!({"kind": "Status", "apiVersion": "v1", "metadata": {}, "status": "Failure", "reason": reason, "code": code, "message": reason})),
    )
        .into_response()
}

async fn list_pods(State(w): State<Shared>) -> Response {
    let items: Vec<Value> = w.lock().pods.values().cloned().collect();
    Json(json!({"apiVersion": "v1", "kind": "PodList", "metadata": {}, "items": items}))
        .into_response()
}

async fn create_pod(State(w): State<Shared>, Json(mut pod): Json<Value>) -> Response {
    let mut w = w.lock();
    let name = pod["metadata"]["name"].as_str().unwrap().to_owned();
    if w.pods.contains_key(&name) {
        return status(409, "AlreadyExists");
    }
    w.next_uid += 1;
    pod["metadata"]["uid"] = json!(format!("uid-{}", w.next_uid));
    let statuses: Vec<Value> = pod["spec"]["containers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({"name": c["name"], "image": c["image"], "imageID": c["image"], "ready": true, "restartCount": 0}))
        .collect();
    let init: Vec<Value> = pod["spec"]["initContainers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({"name": c["name"], "image": c["image"], "imageID": c["image"], "ready": true, "restartCount": 0}))
        .collect();
    pod["status"] =
        json!({"phase": "Running", "containerStatuses": statuses, "initContainerStatuses": init});
    w.pods.insert(name, pod.clone());
    (StatusCode::CREATED, Json(pod)).into_response()
}

async fn get_pod(State(w): State<Shared>, Path((_, name)): Path<(String, String)>) -> Response {
    match w.lock().pods.get(&name) {
        Some(pod) => Json(pod.clone()).into_response(),
        None => status(404, "NotFound"),
    }
}

async fn delete_pod(State(w): State<Shared>, Path((_, name)): Path<(String, String)>) -> Response {
    match w.lock().pods.remove(&name) {
        Some(pod) => Json(pod).into_response(),
        None => status(404, "NotFound"),
    }
}

async fn patch_pod(
    State(w): State<Shared>,
    Path((_, name)): Path<(String, String)>,
    Json(patch): Json<Value>,
) -> Response {
    let mut w = w.lock();
    let Some(pod) = w.pods.get_mut(&name) else {
        return status(404, "NotFound");
    };
    for (k, v) in patch["metadata"]["annotations"].as_object().unwrap() {
        let annotations = pod["metadata"]["annotations"].as_object_mut().unwrap();
        if v.is_null() {
            annotations.remove(k);
        } else {
            annotations.insert(k.clone(), v.clone());
        }
    }
    Json(pod.clone()).into_response()
}

async fn token_review(State(w): State<Shared>, Json(review): Json<Value>) -> Response {
    let token = review["spec"]["token"].as_str().unwrap_or_default();
    let audience_ok = review["spec"]["audiences"] == json!(["multiplayer-hosting-mint"]);
    let status = match w.lock().tokens.get(token) {
        Some((name, uid)) if audience_ok => json!({
            "authenticated": true,
            "audiences": ["multiplayer-hosting-mint"],
            "user": {
                "username": format!("system:serviceaccount:{NS}:scene-pod"),
                "extra": {
                    "authentication.kubernetes.io/pod-name": [name],
                    "authentication.kubernetes.io/pod-uid": [uid],
                }
            }
        }),
        _ => json!({"authenticated": false}),
    };
    Json(json!({"apiVersion": "authentication.k8s.io/v1", "kind": "TokenReview", "metadata": {}, "spec": review["spec"], "status": status})).into_response()
}

async fn active_entities(State(w): State<Shared>, Json(body): Json<Value>) -> Response {
    let w = w.lock();
    let entity = |id: &str| {
        w.entities.get(id).map(|(base, multiplayer)| {
            json!({"id": id, "pointers": [base], "metadata": {"authoritativeMultiplayer": multiplayer, "scene": {"base": base, "parcels": [base, "9,9"]}}})
        })
    };
    let out: Vec<Value> = if let Some(ids) = body["ids"].as_array() {
        ids.iter()
            .filter_map(|id| id.as_str())
            .filter(|id| w.active.values().any(|a| a == id))
            .filter_map(entity)
            .collect()
    } else {
        body["pointers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|p| w.active.get(p.as_str().unwrap()))
            .filter_map(|id| entity(id))
            .collect()
    };
    Json(Value::Array(out)).into_response()
}

async fn world_entity(State(w): State<Shared>, Path(hash): Path<String>) -> Response {
    match w.lock().world_entities.get(&hash) {
        Some((world, base)) => Json(json!({"type": "scene", "pointers": [base], "metadata": {
            "authoritativeMultiplayer": true,
            "worldConfiguration": {"name": world},
            "scene": {"base": base, "parcels": [base]}
        }}))
        .into_response(),
        None => status(404, "NotFound"),
    }
}

async fn world_scenes(
    State(w): State<Shared>,
    Path(world): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let coordinate = body["coordinates"][0].as_str().unwrap().to_owned();
    let scenes: Vec<Value> = w
        .lock()
        .world_entities
        .iter()
        .filter(|(_, (name, base))| name.to_lowercase() == world && *base == coordinate)
        .map(|(id, _)| json!({"entityId": id}))
        .collect();
    Json(json!({"scenes": scenes, "total": scenes.len()})).into_response()
}

async fn participants(
    State(w): State<Shared>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let key = if q["realm_name"] == "main" {
        q["pointer"].clone()
    } else {
        format!("{}:{}", q["realm_name"], q["pointer"])
    };
    match w.lock().rooms.get(&key) {
        Some(wallets) => Json(json!({"ok": true, "data": {"addresses": wallets}})).into_response(),
        None => status(404, "NotFound"),
    }
}

async fn server_adapter(headers: HeaderMap) -> Response {
    let metadata: Value =
        serde_json::from_str(headers["x-identity-metadata"].to_str().unwrap()).unwrap();
    let signer: Value =
        serde_json::from_str(headers["x-identity-auth-chain-0"].to_str().unwrap()).unwrap();
    let expected = dcl_auth::Wallet::from_hex(KEY).unwrap().address();
    if signer["payload"] != json!(expected) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({"adapter": format!(
        "livekit:wss://livekit.example.org?access_token=scene:{}:{}",
        metadata["realmName"].as_str().unwrap(),
        metadata["sceneId"].as_str().unwrap()
    )}))
    .into_response()
}

struct Harness {
    world: Shared,
    controller: Controller,
    minter: Arc<Minter>,
}

async fn harness() -> Harness {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let world: Shared = Arc::default();
    let app = axum::Router::new()
        .route(
            "/api/v1/namespaces/{ns}/pods",
            get(list_pods).post(create_pod),
        )
        .route(
            "/api/v1/namespaces/{ns}/pods/{name}",
            get(get_pod).delete(delete_pod).patch(patch_pod),
        )
        .route(
            "/apis/authentication.k8s.io/v1/tokenreviews",
            post(token_review),
        )
        .route("/content/entities/active", post(active_entities))
        .route("/worlds-content-server/contents/{hash}", get(world_entity))
        .route(
            "/worlds-content-server/world/{name}/scenes",
            post(world_scenes),
        )
        .route("/comms-gatekeeper/scene-participants", get(participants))
        .route(
            "/comms-gatekeeper/get-server-scene-adapter",
            post(server_adapter),
        )
        .with_state(world.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let cli = Cli::try_parse_from([
        "catalyst-multiplayer-hosting",
        "--nats-url",
        "nats://127.0.0.1:4222",
        "--gatekeeper-url",
        &format!("{base}/comms-gatekeeper"),
        "--content-url",
        &format!("{base}/content"),
        "--worlds-content-url",
        &format!("{base}/worlds-content-server"),
        "--namespace",
        NS,
        "--engine-image",
        ENGINE,
        "--supervisor-image",
        SUPERVISOR,
        "--mint-url",
        "http://controller.example/internal/multiplayer-hosting/mint/v1",
        "--allowed-realms",
        "main,boedo.dcl.eth",
    ])
    .unwrap();
    let mut config = kube::Config::new(base.parse().unwrap());
    config.default_namespace = NS.into();
    let client = kube::Client::try_from(config).unwrap();
    let key = Arc::new(dcl_auth::Wallet::from_hex(KEY).unwrap());
    let content = ContentClient::new(&cli.content_url, &cli.worlds_content_url).unwrap();
    let gatekeeper = Gatekeeper::new(&cli.gatekeeper_url, key.clone()).unwrap();
    let controller = Controller::new(
        Pods::new(client.clone(), NS),
        PodTemplate::from_cli(&cli),
        content.clone(),
        gatekeeper.clone(),
        Guards::new(
            &cli.allowed_realms,
            "",
            6,
            Duration::from_secs(60),
            Duration::from_secs(60),
        ),
        cli.empty_grace(),
        6,
    );
    let minter = Arc::new(Minter::new(
        client,
        NS,
        "scene-pod",
        ENGINE,
        SUPERVISOR,
        content,
        gatekeeper,
        key,
        Duration::from_secs(3600),
        Duration::from_secs(900),
    ));
    {
        let mut w = world.lock();
        for (id, base) in [(SCENE_A, "1,2"), (SCENE_B, "5,5")] {
            w.entities.insert(id.into(), (base.into(), true));
            w.active.insert(base.into(), id.into());
            w.rooms
                .insert(base.into(), vec![format!("0x{}", "ab".repeat(20))]);
        }
        w.entities
            .insert("bafkreiplain".into(), ("7,7".into(), false));
        w.active.insert("7,7".into(), "bafkreiplain".into());
    }
    Harness {
        world,
        controller,
        minter,
    }
}

fn join(scene: &str) -> RoomEvent {
    RoomEvent {
        kind: RoomEventKind::Joined as i32,
        room: format!("scene:main:{scene}"),
        room_type: RoomType::Scene as i32,
        realm_name: "main".into(),
        scene_id: scene.into(),
        identity: format!("0x{}", "ab".repeat(20)),
        participant_sid: "PA_1".into(),
        event_time_ms: 1,
        event_id: "EV_1".into(),
    }
}

impl Harness {
    fn pod(&self, scene: &str) -> Option<Value> {
        let name = assignment::pod_name(&format!("scene:main:{scene}"), scene);
        self.world.lock().pods.get(&name).cloned()
    }

    fn token_for(&self, scene: &str) -> String {
        let pod = self.pod(scene).unwrap();
        let token = format!("token-{scene}");
        self.world.lock().tokens.insert(
            token.clone(),
            (
                pod["metadata"]["name"].as_str().unwrap().into(),
                pod["metadata"]["uid"].as_str().unwrap().into(),
            ),
        );
        token
    }

    fn edit_pod(&self, scene: &str, f: impl FnOnce(&mut Value)) {
        let name = assignment::pod_name(&format!("scene:main:{scene}"), scene);
        f(self.world.lock().pods.get_mut(&name).unwrap());
    }

    async fn mint(&self, token: &str, body: Value) -> (StatusCode, Value) {
        let request = axum::http::Request::post(PATH)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let response = self.minter.clone().router().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

fn everything(engine_start: i32) -> Value {
    json!({
        "v": 1,
        "want": ["room-adapter", "storage-delegation", "credits-delegation", "pulse-grant"],
        "engineAddress": SESSION,
        "engineStart": engine_start,
    })
}

#[tokio::test]
async fn a_join_starts_one_pod_with_the_contract_metadata() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let pod = h.pod(SCENE_A).expect("the join created the scene's pod");
    let annotations = &pod["metadata"]["annotations"];
    assert_eq!(
        annotations["hosting.decentraland.org/room"],
        "scene:main:bafkreiscenea"
    );
    assert_eq!(annotations["hosting.decentraland.org/realm"], "main");
    assert_eq!(
        annotations["hosting.decentraland.org/scene-key"],
        "genesis:1,2"
    );
    assert_eq!(annotations["hosting.decentraland.org/base-parcel"], "1,2");
    assert_eq!(annotations["hosting.decentraland.org/parcels"], "1,2;9,9");
    assert!(
        annotations["hosting.decentraland.org/urn"]
            .as_str()
            .unwrap()
            .starts_with("urn:decentraland:entity:bafkreiscenea?=&baseUrl=http://")
    );
    assert_eq!(
        pod["metadata"]["labels"]["hosting.decentraland.org/entity-hash"],
        SCENE_A
    );
    assert_eq!(pod["spec"]["automountServiceAccountToken"], false);

    // The other replica (or a second join) creating it again is success, and makes no second pod.
    let again = Target::of("main", SCENE_A).unwrap();
    assert_eq!(h.controller.ensure(&again, false).await, Start::Exists);
    assert_eq!(h.world.lock().pods.len(), 1);

    // A scene that is not multiplayer gets no pod, and the verdict is cached.
    let plain = Target::of("main", "bafkreiplain").unwrap();
    assert!(matches!(
        h.controller.ensure(&plain, false).await,
        Start::Refused(_)
    ));
    assert_eq!(h.world.lock().pods.len(), 1);
}

#[tokio::test]
async fn a_pod_mints_only_for_its_own_scene() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.controller.handle_event(&join(SCENE_B)).await;
    let token_a = h.token_for(SCENE_A);
    let token_b = h.token_for(SCENE_B);

    let (status, body) = h.mint(&token_a, everything(0)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["sceneId"], SCENE_A);
    assert_eq!(
        body["roomAdapter"],
        "livekit:wss://livekit.example.org?access_token=scene:main:bafkreiscenea"
    );
    let storage = base64::engine::general_purpose::STANDARD
        .decode(body["storageDelegation"].as_str().unwrap())
        .unwrap();
    let storage: Value = serde_json::from_slice(&storage).unwrap();
    let claim = storage["scope"]["payload"].as_str().unwrap();
    assert!(
        claim.contains("\nWorld: main\nSceneId: bafkreiscenea\nParcel: 1,2\n"),
        "{claim}"
    );
    let execution =
        h.pod(SCENE_A).unwrap()["metadata"]["annotations"]["hosting.decentraland.org/execution-id"]
            .clone();
    assert_eq!(
        body["creditsDelegation"]["assignment"],
        format!("{}:0", execution.as_str().unwrap())
    );
    let grant = body["pulseGrant"]["payload"].as_str().unwrap();
    assert!(grant.starts_with(&format!(
        "Decentraland scene listener grant\nVersion: 1\nRealm: main\nSceneId: bafkreiscenea\nSession: {SESSION}\nParcels: 1,2;9,9\nExpiration: "
    )));

    // Pod B's token yields B's scene, never A's: the request names no scene.
    let (status, body) = h
        .mint(
            &token_b,
            json!({"v": 1, "want": ["storage-delegation"], "engineStart": 0}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["sceneId"], SCENE_B);
    assert!(body.get("roomAdapter").is_none());

    // A token whose pod has another UID now (a pod recreated under the same name) is refused.
    let name_a = h.pod(SCENE_A).unwrap()["metadata"]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    h.world
        .lock()
        .tokens
        .insert("stale".into(), (name_a, "uid-old".into()));
    assert_eq!(
        h.mint("stale", everything(0)).await.1["error"],
        "not-assigned"
    );
    assert_eq!(
        h.mint("unknown", everything(0)).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        h.mint(&token_a, everything(3)).await.1["error"],
        "stale-engine"
    );
}

#[tokio::test]
async fn unpinned_terminating_and_superseded_pods_are_refused() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["room-adapter"], "engineStart": 0});

    h.edit_pod(SCENE_A, |pod| {
        pod["spec"]["containers"][0]["image"] = json!("registry.example.org/engine:latest");
    });
    let (status, body) = h.mint(&token, want.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("image-not-pinned"))
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["spec"]["containers"][0]["image"] = json!(ENGINE);
        pod["spec"]["initContainers"][0]["image"] = json!("registry.example.org/supervisor:latest");
    });
    assert_eq!(
        h.mint(&token, want.clone()).await.1["error"],
        "image-not-pinned"
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["spec"]["initContainers"][0]["image"] = json!(SUPERVISOR);
        pod["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("someone-else");
    });
    assert_eq!(
        h.mint(&token, want.clone()).await.1["error"],
        "not-assigned"
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("multiplayer-hosting");
        pod["metadata"]["deletionTimestamp"] = json!("2026-11-28T12:00:00Z");
    });
    assert_eq!(h.mint(&token, want.clone()).await.1["error"], "terminating");
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("deletionTimestamp");
    });
    h.world
        .lock()
        .active
        .insert("1,2".into(), "bafkreinewer".into());
    let (status, body) = h.mint(&token, want).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::CONFLICT, &json!("superseded"))
    );
}

#[tokio::test]
async fn renewals_inside_the_interval_reuse_the_delegation_and_the_bucket_holds() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["storage-delegation"], "engineStart": 0});
    let first = h.mint(&token, want.clone()).await.1;
    let second = h.mint(&token, want.clone()).await.1;
    assert_eq!(first["storageDelegation"], second["storageDelegation"]);
    let mut last = StatusCode::OK;
    for _ in 0..12 {
        last = h.mint(&token, want.clone()).await.0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn an_emptied_room_s_pod_stops_after_the_grace_period() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.controller.reconcile().await.unwrap();
    assert!(
        h.pod(SCENE_A).unwrap()["metadata"]["annotations"]
            .get(ANNOTATION_ROOM_EMPTY_SINCE)
            .is_none()
    );

    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.controller.reconcile().await.unwrap();
    let stamped =
        h.pod(SCENE_A).unwrap()["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE].clone();
    assert!(stamped.is_string(), "the empty room is stamped");

    // A join clears the stamp; the room empties again, and past the grace period the pod goes.
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(
        h.pod(SCENE_A).unwrap()["metadata"]["annotations"]
            .get(ANNOTATION_ROOM_EMPTY_SINCE)
            .is_none()
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "stopped after the grace period");

    // A pod past its restart budget is stopped and its scene cools down.
    h.controller.handle_event(&join(SCENE_B)).await;
    h.edit_pod(SCENE_B, |pod| {
        pod["status"]["containerStatuses"][0]["restartCount"] = json!(7);
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_B).is_none());
    let target = Target::of("main", SCENE_B).unwrap();
    assert!(matches!(
        h.controller.ensure(&target, false).await,
        Start::Refused(_)
    ));
}

#[tokio::test]
async fn a_world_scene_starts_only_for_its_own_world() {
    use catalyst_comms::rooms::worlds_service_scene_room;
    use catalyst_comms::world_identity::{SceneId, WorldName};
    let h = harness().await;
    {
        let mut w = h.world.lock();
        w.world_entities.insert(
            "bafkreiworld".into(),
            ("Boedo.dcl.eth".into(), "0,0".into()),
        );
        // Declares another world than the room's.
        w.world_entities.insert(
            "bafkreiforged".into(),
            ("other.dcl.eth".into(), "0,0".into()),
        );
        w.rooms.insert(
            "boedo.dcl.eth:0,0".into(),
            vec![format!("0x{}", "cd".repeat(20))],
        );
    }
    let world = WorldName::parse("boedo.dcl.eth").unwrap();
    let event = |scene: &str| {
        let room = worlds_service_scene_room(&world, &SceneId::parse(scene).unwrap());
        RoomEvent {
            room,
            room_type: RoomType::World as i32,
            realm_name: "boedo.dcl.eth".into(),
            scene_id: scene.into(),
            ..join(scene)
        }
    };
    h.controller.handle_event(&event("bafkreiworld")).await;
    let pods = h.world.lock().pods.clone();
    assert_eq!(pods.len(), 1);
    let pod = pods.values().next().unwrap();
    let annotations = &pod["metadata"]["annotations"];
    assert_eq!(
        annotations["hosting.decentraland.org/realm"],
        "boedo.dcl.eth"
    );
    assert_eq!(
        annotations["hosting.decentraland.org/scene-key"],
        "world:boedo.dcl.eth:0,0"
    );
    assert!(
        annotations["hosting.decentraland.org/room"]
            .as_str()
            .unwrap()
            .starts_with("w1:")
    );

    // A scene hash paired with a world it does not declare gets no pod.
    h.controller.handle_event(&event("bafkreiforged")).await;
    assert_eq!(h.world.lock().pods.len(), 1);

    // The world pod mints for its world.
    let name = pod["metadata"]["name"].as_str().unwrap().to_owned();
    let uid = pod["metadata"]["uid"].as_str().unwrap().to_owned();
    h.world.lock().tokens.insert("world".into(), (name, uid));
    let (status, body) = h
        .mint(
            "world",
            json!({"v": 1, "want": ["room-adapter", "storage-delegation"], "engineStart": 0}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["roomAdapter"],
        "livekit:wss://livekit.example.org?access_token=scene:boedo.dcl.eth:bafkreiworld"
    );
}

#[tokio::test]
async fn a_scene_over_the_parcel_cap_gets_no_pod() {
    let mut h = harness().await;
    // Each fake Genesis scene has two parcels.
    h.controller.guards = Guards::new(
        "main",
        "",
        6,
        Duration::from_secs(60),
        Duration::from_secs(60),
    )
    .with_max_parcels(1);
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(h.pod(SCENE_A).is_none());
    let target = Target::of("main", SCENE_A).unwrap();
    assert_eq!(
        h.controller.ensure(&target, false).await,
        Start::Refused(catalyst_multiplayer_hosting::guards::Refusal::TooManyParcels)
    );
    assert!(h.controller.guards.known_too_large(SCENE_A));
}
