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
use catalyst_multiplayer::assignment::{self, ANNOTATION_ROOM_EMPTY_SINCE, GenesisRoomRealm};
use catalyst_multiplayer::config::Cli;
use catalyst_multiplayer::content::ContentClient;
use catalyst_multiplayer::controller::{Controller, Start, Target};
use catalyst_multiplayer::gatekeeper::Gatekeeper;
use catalyst_multiplayer::guards::Guards;
use catalyst_multiplayer::mint::{Minter, PATH};
use catalyst_multiplayer::pods::{PodTemplate, Pods};

const KEY: &str = "59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d";
const ENGINE: &str = "registry.example.org/engine@sha256:1111111111111111111111111111111111111111111111111111111111111111";
const SUPERVISOR: &str = "registry.example.org/supervisor@sha256:2222222222222222222222222222222222222222222222222222222222222222";
const OLD_ENGINE: &str = "registry.example.org/engine@sha256:3333333333333333333333333333333333333333333333333333333333333333";
const OLD_SUPERVISOR: &str = "registry.example.org/supervisor@sha256:4444444444444444444444444444444444444444444444444444444444444444";
const ENGINE_3: &str = "registry.example.org/engine@sha256:5555555555555555555555555555555555555555555555555555555555555555";
const SUPERVISOR_3: &str = "registry.example.org/supervisor@sha256:6666666666666666666666666666666666666666666666666666666666666666";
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
    next_rv: u64,
    /// token -> a TokenReview status answered as is
    review_overrides: HashMap<String, Value>,
    /// The roster routes answer 503 (LiveKit unreadable).
    roster_down: bool,
    /// The roster routes answer 404 (a gatekeeper without them).
    roster_missing: bool,
    /// world entity id -> its parcels, when not just the base
    world_parcels: HashMap<String, Vec<String>>,
    /// realm location -> `/about` realmName
    realm_names: HashMap<String, String>,
    /// The node's `REALM_NAME`: its `/about` realmName, which the gatekeeper names Genesis
    /// City's rooms with.
    node_realm: GenesisRoomRealm,
    /// entity id -> the parcels the server holds it at (Genesis `pointers`, a world entry's
    /// `parcels`), when not the default
    footprints: HashMap<String, Vec<String>>,
    /// The strict roster route alone answers with this status.
    roster_status: Option<u16>,
    /// The gatekeeper refuses the room adapter with this status.
    adapter_refusal: Option<u16>,
    /// pointer -> identities in the room that are not wallets (a stream ingress)
    streams: HashMap<String, usize>,
    /// Run once after the next pod read is answered: what another writer does before the
    /// reader's next call.
    after_get: Option<Interleaved>,
    /// Run once as the next pod delete arrives, before its preconditions are checked.
    before_delete: Option<Interleaved>,
}

type Interleaved = Box<dyn FnOnce(&mut World) + Send>;

impl World {
    fn bump(&mut self, name: &str) {
        self.next_rv += 1;
        let rv = self.next_rv.to_string();
        if let Some(pod) = self.pods.get_mut(name) {
            pod["metadata"]["resourceVersion"] = json!(rv);
        }
    }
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
    w.next_rv += 1;
    pod["metadata"]["resourceVersion"] = json!(w.next_rv.to_string());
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
    let mut w = w.lock();
    let pod = w.pods.get(&name).cloned();
    let interleaved = w.after_get.take();
    if let Some(run) = interleaved {
        run(&mut w);
    }
    match pod {
        Some(pod) => Json(pod).into_response(),
        None => status(404, "NotFound"),
    }
}

async fn delete_pod(
    State(w): State<Shared>,
    Path((_, name)): Path<(String, String)>,
    body: axum::body::Bytes,
) -> Response {
    let options: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut w = w.lock();
    let interleaved = w.before_delete.take();
    if let Some(run) = interleaved {
        run(&mut w);
    }
    let Some(pod) = w.pods.get(&name) else {
        return status(404, "NotFound");
    };
    let preconditions = &options["preconditions"];
    for (field, key) in [("uid", "uid"), ("resourceVersion", "resourceVersion")] {
        if let Some(want) = preconditions[field].as_str()
            && pod["metadata"][key].as_str() != Some(want)
        {
            return status(409, "Conflict");
        }
    }
    Json(w.pods.remove(&name).unwrap()).into_response()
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
    if let Some(want) = patch["metadata"]["resourceVersion"].as_str()
        && pod["metadata"]["resourceVersion"].as_str() != Some(want)
    {
        return status(409, "Conflict");
    }
    for (k, v) in patch["metadata"]["annotations"].as_object().unwrap() {
        let annotations = pod["metadata"]["annotations"].as_object_mut().unwrap();
        if v.is_null() {
            annotations.remove(k);
        } else {
            annotations.insert(k.clone(), v.clone());
        }
    }
    let pod = pod.clone();
    let name = pod["metadata"]["name"].as_str().unwrap().to_owned();
    w.bump(&name);
    Json(w.pods[&name].clone()).into_response()
}

async fn token_review(State(w): State<Shared>, Json(review): Json<Value>) -> Response {
    let token = review["spec"]["token"].as_str().unwrap_or_default();
    let audience_ok = review["spec"]["audiences"] == json!(["multiplayer-mint"]);
    if let Some(status) = w.lock().review_overrides.get(token) {
        return Json(json!({"apiVersion": "authentication.k8s.io/v1", "kind": "TokenReview", "metadata": {}, "spec": review["spec"], "status": status})).into_response();
    }
    let status = match w.lock().tokens.get(token) {
        Some((name, uid)) if audience_ok => json!({
            "authenticated": true,
            "audiences": ["multiplayer-mint"],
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
            let pointers = w
                .footprints
                .get(id)
                .cloned()
                .unwrap_or_else(|| vec![base.clone(), "9,9".into()]);
            json!({"id": id, "pointers": pointers, "metadata": {"authoritativeMultiplayer": multiplayer, "scene": {"base": base, "parcels": [base, "9,9"]}}})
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
    let w = w.lock();
    let parcels = w.world_parcels.get(&hash).cloned();
    match w.world_entities.get(&hash) {
        Some((world, base)) => Json(json!({"type": "scene", "pointers": [base], "metadata": {
            "authoritativeMultiplayer": true,
            "worldConfiguration": {"name": world},
            "scene": {"base": base, "parcels": parcels.unwrap_or_else(|| vec![base.clone()])}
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
    let w = w.lock();
    let scenes: Vec<Value> = w
        .world_entities
        .iter()
        .filter_map(|(id, (name, base))| {
            let parcels = w
                .footprints
                .get(id)
                .or_else(|| w.world_parcels.get(id))
                .cloned()
                .unwrap_or_else(|| vec![base.clone()]);
            (name.to_lowercase() == world && parcels.contains(&coordinate))
                .then(|| json!({"entityId": id, "parcels": parcels}))
        })
        .collect();
    Json(json!({"scenes": scenes, "total": scenes.len()})).into_response()
}

/// The roster key of `scene` in `realm`: its pointer, prefixed with the world for a world scene.
fn room_key(w: &World, realm: &str, scene: &str) -> Option<String> {
    if realm == "main" {
        return w.entities.get(scene).map(|(base, _)| base.clone());
    }
    w.world_entities
        .get(scene)
        .map(|(_, base)| format!("{realm}:{base}"))
}

async fn scene_roster(
    State(w): State<Shared>,
    Path((realm, scene)): Path<(String, String)>,
) -> Response {
    let w = w.lock();
    if w.roster_down {
        return status(503, "livekit-unavailable");
    }
    if w.roster_missing {
        return status(404, "NotFound");
    }
    if let Some(code) = w.roster_status {
        return status(code, "roster");
    }
    let Some(target) = Target::of(&realm, &scene, &w.node_realm) else {
        return status(400, "Not a scene room");
    };
    let participants = room_key(&w, &realm, &scene)
        .and_then(|k| w.rooms.get(&k).cloned())
        .unwrap_or_default();
    Json(json!({"room": target.room, "realm": realm, "sceneId": scene, "participants": participants}))
        .into_response()
}

async fn occupied_rooms(
    State(w): State<Shared>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.get("occupied").map(String::as_str) != Some("true") {
        return status(400, "occupied-required");
    }
    let w = w.lock();
    if w.roster_down {
        return status(503, "livekit-unavailable");
    }
    if w.roster_missing {
        return status(404, "NotFound");
    }
    let genesis = w.entities.keys().map(|id| ("main".to_owned(), id.clone()));
    let worlds = w
        .world_entities
        .iter()
        .map(|(id, (world, _))| (world.to_lowercase(), id.clone()));
    let rooms: Vec<Value> = genesis
        .chain(worlds)
        .filter_map(|(realm, id)| {
            let key = room_key(&w, &realm, &id)?;
            let joined = w.rooms.get(&key).map_or(0, Vec::len)
                + w.streams.get(&key).copied().unwrap_or_default();
            if joined == 0 {
                return None;
            }
            let target = Target::of(&realm, &id, &w.node_realm)?;
            // LiveKit counts the hosting pod's server participant too.
            let count = joined + usize::from(w.pods.contains_key(&target.pod_name()));
            Some(json!({"room": target.room, "realm": realm, "sceneId": id, "numParticipants": count}))
        })
        .collect();
    Json(json!({"rooms": rooms})).into_response()
}

async fn genesis_about(State(w): State<Shared>) -> Response {
    Json(json!({"configurations": {"realmName": w.lock().node_realm.as_str()}})).into_response()
}

async fn world_about(State(w): State<Shared>, Path(name): Path<String>) -> Response {
    match w.lock().realm_names.get(&name) {
        Some(realm) => Json(json!({"configurations": {"realmName": realm}})).into_response(),
        None => status(404, "NotFound"),
    }
}

async fn server_adapter(State(w): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(code) = w.lock().adapter_refusal {
        return status(code, "refused");
    }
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
    /// The other replica, on the same cluster.
    second: Controller,
    minter: Arc<Minter>,
    client: kube::Client,
}

async fn harness() -> Harness {
    harness_on("main").await
}

/// A harness on a node whose `REALM_NAME` is `node_realm`, read from its `/about` as at startup.
async fn harness_on(node_realm: &str) -> Harness {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let world: Shared = Arc::default();
    world.lock().node_realm = GenesisRoomRealm::new(node_realm).unwrap();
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
        .route("/about", get(genesis_about))
        .route(
            "/worlds-content-server/world/{name}/about",
            get(world_about),
        )
        .route(
            "/worlds-content-server/world/{name}/scenes",
            post(world_scenes),
        )
        .route(
            "/comms-gatekeeper/v1/scene-rooms/{realm}/{scene}",
            get(scene_roster),
        )
        .route("/comms-gatekeeper/v1/scene-rooms", get(occupied_rooms))
        .route(
            "/comms-gatekeeper/get-server-scene-adapter",
            post(server_adapter),
        )
        .with_state(world.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let cli = Cli::try_parse_from([
        "catalyst-multiplayer",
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
        "http://controller.example/internal/multiplayer/v1/credentials",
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
    let genesis = content.genesis_room_realm(1, Duration::ZERO).await.unwrap();
    assert_eq!(genesis.as_str(), node_realm);
    let replica = || {
        Controller::new(
            Pods::new(client.clone(), NS),
            PodTemplate::from_cli(&cli).unwrap(),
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
        )
        .with_genesis_room_realm(genesis.clone())
    };
    let controller = replica();
    let second = replica();
    let minter = Arc::new(
        Minter::new(
            client.clone(),
            catalyst_multiplayer::guards::Realms::new(&cli.allowed_realms, ""),
            NS,
            "scene-pod",
            content,
            gatekeeper,
            key,
            Duration::from_secs(3600),
            Duration::from_secs(900),
        )
        .with_genesis_room_realm(genesis),
    );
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
        second,
        minter,
        client,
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
        let mut w = self.world.lock();
        f(w.pods.get_mut(&name).unwrap());
        w.bump(&name);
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
        annotations["multiplayer.decentraland.org/room"],
        "scene:main:bafkreiscenea"
    );
    assert_eq!(annotations["multiplayer.decentraland.org/realm"], "main");
    assert_eq!(
        annotations["multiplayer.decentraland.org/scene-key"],
        "genesis:1,2"
    );
    assert_eq!(
        annotations["multiplayer.decentraland.org/base-parcel"],
        "1,2"
    );
    assert_eq!(
        annotations["multiplayer.decentraland.org/parcels"],
        "1,2;9,9"
    );
    assert!(
        annotations["multiplayer.decentraland.org/urn"]
            .as_str()
            .unwrap()
            .starts_with("urn:decentraland:entity:bafkreiscenea?=&baseUrl=http://")
    );
    assert_eq!(
        pod["metadata"]["labels"]["multiplayer.decentraland.org/entity-hash"],
        SCENE_A
    );
    assert_eq!(pod["spec"]["automountServiceAccountToken"], false);
    assert_eq!(
        annotations["multiplayer.decentraland.org/engine-image"],
        ENGINE
    );
    assert_eq!(
        annotations["multiplayer.decentraland.org/supervisor-image"],
        SUPERVISOR
    );

    // The other replica (or a second join) creating it again is success, and makes no second pod.
    let again = Target::of("main", SCENE_A, &GenesisRoomRealm::default()).unwrap();
    assert_eq!(h.controller.ensure(&again, false).await, Start::Exists);
    assert_eq!(h.world.lock().pods.len(), 1);

    // A scene that is not multiplayer gets no pod, and the verdict is cached.
    let plain = Target::of("main", "bafkreiplain", &GenesisRoomRealm::default()).unwrap();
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
        h.pod(SCENE_A).unwrap()["metadata"]["annotations"]["multiplayer.decentraland.org/execution-id"]
            .clone();
    assert_eq!(
        body["creditsDelegation"]["assignment"],
        format!("{}:0", execution.as_str().unwrap())
    );
    let credits = base64::engine::general_purpose::STANDARD
        .decode(body["creditsDelegation"]["delegation"].as_str().unwrap())
        .unwrap();
    let credits: Value = serde_json::from_slice(&credits).unwrap();
    let claim = credits["scope"]["payload"].as_str().unwrap();
    assert!(
        claim.ends_with(&format!("\nAssignment: {}:0", execution.as_str().unwrap())),
        "{claim}"
    );
    let grant = body["pulseGrant"]["payload"].as_str().unwrap();
    assert!(grant.starts_with(&format!(
        "Decentraland scene listener grant\nVersion: 1\nRealm: main\nSceneId: bafkreiscenea\nSession: {SESSION}\nRects: 1,2,1,2;9,9,9,9\nExpiration: "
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
        pod["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("multiplayer");
        pod["metadata"]["deletionTimestamp"] = json!("2026-11-28T12:00:00Z");
    });
    assert_eq!(
        h.mint(&token, want.clone()).await,
        (StatusCode::CONFLICT, json!({"error": "terminating"}))
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("deletionTimestamp");
    });
    // Nothing active at the base is a content fault, never a supersession: the supervisor
    // would end the scene on a 409.
    h.world.lock().active.remove("1,2");
    let (status, body) = h.mint(&token, want.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            &json!("upstream-unavailable")
        )
    );
    {
        let mut w = h.world.lock();
        w.entities
            .insert("bafkreinewer".into(), ("1,2".into(), true));
        w.active.insert("1,2".into(), "bafkreinewer".into());
    }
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

    // Restarts never fail a pod; a failed one is stopped and its scene cools down.
    h.controller.handle_event(&join(SCENE_B)).await;
    h.edit_pod(SCENE_B, |pod| {
        pod["status"]["containerStatuses"][0]["restartCount"] = json!(500);
        pod["status"]["initContainerStatuses"][0]["restartCount"] = json!(300);
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_B).is_some(), "restarts alone keep the pod");
    h.edit_pod(SCENE_B, |pod| {
        pod["status"]["phase"] = json!("Failed");
    });
    h.controller.reconcile().await.unwrap();
    // Kept, stamped, for the cooldown: its name holds any start off.
    assert!(failed_at(&h, SCENE_B).is_string());
    let target = Target::of("main", SCENE_B, &GenesisRoomRealm::default()).unwrap();
    assert_eq!(h.controller.ensure(&target, false).await, Start::Exists);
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
        w.realm_names
            .insert("boedo.dcl.eth".into(), "Boedo.dcl.eth".into());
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
    // The realm exactly as the world's /about names it.
    assert_eq!(
        annotations["multiplayer.decentraland.org/realm"],
        "Boedo.dcl.eth"
    );
    assert_eq!(
        annotations["multiplayer.decentraland.org/scene-key"],
        "world:boedo.dcl.eth:0,0"
    );
    assert!(
        annotations["multiplayer.decentraland.org/room"]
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
    let target = Target::of("main", SCENE_A, &GenesisRoomRealm::default()).unwrap();
    assert_eq!(
        h.controller.ensure(&target, false).await,
        Start::Refused(catalyst_multiplayer::guards::Refusal::TooManyParcels)
    );
    assert!(h.controller.guards.known_too_large(SCENE_A));
}

/// A 100 by 100 square, over Pulse's default parcel budget: refused at the default cap, hosted
/// once `MULTIPLAYER_MAX_SCENE_PARCELS` allows it, with a one-rect grant.
#[tokio::test]
async fn a_scene_over_pulse_s_parcel_budget_is_hosted_when_the_cap_allows_it() {
    let square: Vec<String> = (1..101)
        .flat_map(|x| (2..102).map(move |y| format!("{x},{y}")))
        .collect();
    let guards = |max_parcels| {
        Guards::new(
            "main",
            "",
            6,
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
        .with_max_parcels(max_parcels)
    };

    let mut h = harness().await;
    h.world
        .lock()
        .footprints
        .insert(SCENE_A.into(), square.clone());
    h.controller.guards = guards(catalyst_multiplayer::guards::DEFAULT_MAX_SCENE_PARCELS);
    let target = Target::of("main", SCENE_A, &GenesisRoomRealm::default()).unwrap();
    assert_eq!(
        h.controller.ensure(&target, false).await,
        Start::Refused(catalyst_multiplayer::guards::Refusal::TooManyParcels)
    );
    assert!(h.pod(SCENE_A).is_none());

    let mut h = harness().await;
    h.world.lock().footprints.insert(SCENE_A.into(), square);
    h.controller.guards = guards(10_000);
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(h.pod(SCENE_A).is_some(), "the square is hosted");
    let token = h.token_for(SCENE_A);
    let (status, body) = h.mint(&token, everything(0)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = body["pulseGrant"]["payload"].as_str().unwrap();
    assert!(grant.contains("\nRects: 1,2,100,101\n"), "{grant}");
}

fn name_of(scene: &str) -> String {
    assignment::pod_name(&format!("scene:main:{scene}"), scene)
}

fn empty_since(h: &Harness, scene: &str) -> Value {
    h.pod(scene).unwrap()["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE].clone()
}

fn wallet() -> Vec<String> {
    vec![format!("0x{}", "ab".repeat(20))]
}

#[tokio::test]
async fn a_leave_that_empties_the_room_stamps_it() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    let leave = RoomEvent {
        kind: RoomEventKind::Left as i32,
        ..join(SCENE_A)
    };
    h.controller.handle_event(&leave).await;
    assert!(empty_since(&h, SCENE_A).is_string());
}

#[tokio::test]
async fn a_roster_that_cannot_be_read_never_stops_a_pod() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.world.lock().roster_down = true;
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some());
    // A gatekeeper without the strict routes (404) is an error too, never an empty room.
    {
        let mut w = h.world.lock();
        w.roster_down = false;
        w.roster_missing = true;
    }
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some());
    // Nor is an unstamped pod stamped on a leave it cannot confirm.
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"]
            .as_object_mut()
            .unwrap()
            .remove(ANNOTATION_ROOM_EMPTY_SINCE);
    });
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    let leave = RoomEvent {
        kind: RoomEventKind::Left as i32,
        ..join(SCENE_A)
    };
    h.controller.handle_event(&leave).await;
    assert!(empty_since(&h, SCENE_A).is_null());
}

/// A join and the stop of its stamped pod race. Whichever write lands first, the room keeps a
/// pod: the loser fails on the pod's version.
#[tokio::test]
async fn a_join_racing_the_stop_of_its_pod_never_loses_the_room() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let first = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    // The stop wins: the pod is deleted after the join read it and before the join's clear.
    h.world.lock().after_get = Some(Box::new(|w: &mut World| {
        w.pods.remove(&name_of(SCENE_A));
    }));
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(
        h.pod(SCENE_A).is_none(),
        "the clear failed on the deleted pod"
    );
    h.controller.reconcile().await.unwrap();
    let second =
        h.pod(SCENE_A).expect("the queued room was started again")["metadata"]["uid"].clone();
    assert_ne!(first, second);

    // The clear wins: the join lands after the pass decided to stop and before its delete.
    {
        let mut w = h.world.lock();
        w.rooms.insert("1,2".into(), vec![]);
        w.before_delete = Some(Box::new(|w: &mut World| {
            let name = name_of(SCENE_A);
            w.rooms.insert("1,2".into(), wallet());
            w.pods.get_mut(&name).unwrap()["metadata"]["annotations"]
                .as_object_mut()
                .unwrap()
                .remove(ANNOTATION_ROOM_EMPTY_SINCE);
            w.bump(&name);
        }));
    }
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.second.reconcile().await.unwrap();
    assert!(
        h.world.lock().before_delete.is_none(),
        "the pass tried the delete"
    );
    assert_eq!(
        h.pod(SCENE_A)
            .expect("the delete failed on the changed pod")["metadata"]["uid"],
        second
    );
    assert!(empty_since(&h, SCENE_A).is_null());
    // The next pass reads players and keeps it.
    h.second.reconcile().await.unwrap();
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], second);
}

#[tokio::test]
async fn a_join_while_the_pod_terminates_is_retried_once_it_is_gone() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["deletionTimestamp"] = json!("2026-11-28T12:00:00Z");
    });
    let old_uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    h.controller.handle_event(&join(SCENE_A)).await;
    // A pass while it still terminates keeps the room pending.
    h.controller.reconcile().await.unwrap();
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], old_uid);
    h.world.lock().pods.remove(&name_of(SCENE_A));
    h.controller.reconcile().await.unwrap();
    let pod = h.pod(SCENE_A).expect("the pending join recreated the pod");
    assert_ne!(pod["metadata"]["uid"], old_uid);
}

#[tokio::test]
async fn a_failed_or_vanished_pod_with_players_is_restarted_after_its_cooldown() {
    let mut h = harness().await;
    h.controller.guards = Guards::new(
        "main",
        "",
        6,
        Duration::from_secs(60),
        Duration::from_secs(0),
    );
    // Scene B stays empty, so the starts here are A's alone.
    h.world.lock().rooms.insert("5,5".into(), vec![]);
    h.controller.handle_event(&join(SCENE_A)).await;
    let first = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    h.edit_pod(SCENE_A, |pod| {
        pod["status"]["initContainerStatuses"][0]["lastState"] =
            json!({"terminated": {"exitCode": 78}});
    });
    h.controller.reconcile().await.unwrap();
    let second = h
        .pod(SCENE_A)
        .expect("restarted while the room has players")["metadata"]["uid"]
        .clone();
    assert_ne!(first, second);

    // Evicted: gone between passes without this controller's delete.
    h.world.lock().pods.remove(&name_of(SCENE_A));
    h.controller.reconcile().await.unwrap();
    let third =
        h.pod(SCENE_A).expect("the vanished pod's room is retried")["metadata"]["uid"].clone();
    assert_ne!(second, third);
}

#[tokio::test]
async fn a_failed_pod_waits_out_its_cooldown() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    h.edit_pod(SCENE_A, |pod| {
        pod["status"]["initContainerStatuses"][0]["lastState"] =
            json!({"terminated": {"exitCode": 78}});
    });
    h.controller.reconcile().await.unwrap();
    let stamped = failed_at(&h, SCENE_A);
    assert!(stamped.is_string());
    // The kubelet restarts the supervisor and its last exit changes: the stamp still decides.
    h.edit_pod(SCENE_A, |pod| {
        pod["status"]["initContainerStatuses"][0]["lastState"] =
            json!({"terminated": {"exitCode": 1}});
    });
    h.controller.reconcile().await.unwrap();
    let pod = h.pod(SCENE_A).unwrap();
    assert_eq!(pod["metadata"]["uid"], uid, "kept for the cooldown");
    assert_eq!(failed_at(&h, SCENE_A), stamped, "stamped once");
    // It mints nothing while it cools down.
    let want = json!({"v": 1, "want": ["room-adapter"], "engineStart": 0});
    assert_eq!(h.mint(&token, want).await.1["error"], "terminating");
}

#[tokio::test]
async fn a_crash_looping_pod_with_players_is_left_to_the_kubelet() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    h.edit_pod(SCENE_A, |pod| {
        pod["status"]["containerStatuses"][0]["restartCount"] = json!(40);
        pod["status"]["containerStatuses"][0]["state"] =
            json!({"waiting": {"reason": "CrashLoopBackOff"}});
    });
    for _ in 0..3 {
        h.controller.reconcile().await.unwrap();
    }
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);

    // Emptied, it still stops after the grace period.
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());
}

fn failed_at(h: &Harness, scene: &str) -> Value {
    h.pod(scene).unwrap()["metadata"]["annotations"]["multiplayer.decentraland.org/failed-at"]
        .clone()
}

/// Another controller on the same cluster, as after a restart.
fn harness_controller(h: &Harness) -> Controller {
    Controller::new(
        h.second.pods.clone(),
        h.second.template.clone(),
        h.second.content.clone(),
        h.second.gatekeeper.clone(),
        guards(6, Duration::from_secs(60), Duration::from_secs(60)),
        Duration::from_secs(60),
    )
    .with_genesis_room_realm(h.second.genesis.clone())
}

fn add_scene(h: &Harness, id: &str, base: &str) {
    let mut w = h.world.lock();
    w.entities.insert(id.into(), (base.into(), true));
    w.active.insert(base.into(), id.into());
    w.rooms.insert(base.into(), wallet());
}

fn guards(cap: u32, window: Duration, cooldown: Duration) -> Guards {
    Guards::new("main", "", cap, window, cooldown)
}

/// Fails the scene's pod the way `kind` names.
fn fail(h: &Harness, scene: &str, kind: &str) {
    match kind {
        "deleted" => {
            h.world.lock().pods.remove(&name_of(scene));
        }
        "fatal" => h.edit_pod(scene, |pod| {
            pod["status"]["initContainerStatuses"][0]["lastState"] =
                json!({"terminated": {"exitCode": 78}});
        }),
        // The supervisor exited 78 and the kubelet has not restarted it yet.
        "fatal-now" => h.edit_pod(scene, |pod| {
            pod["status"]["initContainerStatuses"][0]["state"] =
                json!({"terminated": {"exitCode": 78}});
        }),
        "stuck" => h.edit_pod(scene, |pod| {
            pod["metadata"]["creationTimestamp"] = json!("2026-01-01T00:00:00Z");
            pod["status"]["phase"] = json!("Pending");
        }),
        "evicted" => h.edit_pod(scene, |pod| {
            pod["status"]["phase"] = json!("Failed");
            pod["status"]["reason"] = json!("Evicted");
        }),
        _ => h.edit_pod(scene, |pod| {
            pod["status"]["phase"] = json!("Failed");
        }),
    }
}

#[tokio::test]
async fn an_occupied_scene_is_replaced_after_every_cooldown_without_a_join() {
    let cooldown = Duration::from_millis(300);
    let mut h = harness().await;
    h.controller.guards = guards(6, Duration::from_millis(1), cooldown);
    h.controller.handle_event(&join(SCENE_A)).await;
    h.controller.reconcile().await.unwrap();
    let mut uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    // Eight failures of every kind: there is no lifetime count.
    for kind in ["failed", "evicted", "fatal", "fatal-now", "stuck"].repeat(2) {
        fail(&h, SCENE_A, kind);
        h.controller.reconcile().await.unwrap();
        h.controller.reconcile().await.unwrap();
        let cooling = h.pod(SCENE_A).unwrap();
        assert_eq!(
            cooling["metadata"]["uid"], uid,
            "{kind}: kept for the cooldown"
        );
        assert!(failed_at(&h, SCENE_A).is_string(), "{kind}: stamped");
        tokio::time::sleep(cooldown + Duration::from_millis(50)).await;
        h.controller.reconcile().await.unwrap();
        let pod = h.pod(SCENE_A).unwrap_or_else(|| panic!("{kind}: replaced"));
        assert_ne!(pod["metadata"]["uid"], uid, "{kind}");
        assert!(failed_at(&h, SCENE_A).is_null(), "{kind}: a fresh pod");
        uid = pod["metadata"]["uid"].clone();
    }

    // Deleted from outside (drained): no failure, started again at once.
    fail(&h, SCENE_A, "deleted");
    h.controller.reconcile().await.unwrap();
    assert_ne!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);

    // A failed pod whose room emptied is not replaced.
    fail(&h, SCENE_A, "failed");
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.controller.reconcile().await.unwrap();
    tokio::time::sleep(cooldown + Duration::from_millis(50)).await;
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());

    // Nor one that emptied during its cooldown.
    h.world.lock().rooms.insert("1,2".into(), wallet());
    h.controller.handle_event(&join(SCENE_A)).await;
    fail(&h, SCENE_A, "fatal");
    h.controller.reconcile().await.unwrap();
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    tokio::time::sleep(cooldown + Duration::from_millis(50)).await;
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "dropped once read empty");
}

#[tokio::test]
async fn the_other_replica_and_a_restart_wait_out_the_cooldown_too() {
    let cooldown = Duration::from_millis(400);
    let mut h = harness().await;
    h.controller.guards = guards(6, Duration::from_millis(1), cooldown);
    h.second.guards = guards(6, Duration::from_millis(1), cooldown);
    // The second replica only ever saw the join, and got `Exists`.
    h.controller.handle_event(&join(SCENE_A)).await;
    h.second.handle_event(&join(SCENE_A)).await;
    let uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    fail(&h, SCENE_A, "fatal");
    h.controller.reconcile().await.unwrap();
    // A join during the cooldown, the other replica's pass: the stamped pod holds both off.
    let target = Target::of("main", SCENE_A, &GenesisRoomRealm::default()).unwrap();
    assert_eq!(h.second.ensure(&target, false).await, Start::Exists);
    h.second.handle_event(&join(SCENE_A)).await;
    h.second.reconcile().await.unwrap();
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);
    // Both replicas restarted: a fresh controller reads the stamp from the pod.
    let mut restarted = harness_controller(&h);
    restarted.guards = guards(6, Duration::from_millis(1), cooldown);
    restarted.reconcile().await.unwrap();
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);
    assert!(
        restarted.guards.recovering(SCENE_A),
        "a failure stamped before the restart makes the replacement a retry"
    );
    tokio::time::sleep(cooldown + Duration::from_millis(50)).await;
    restarted.reconcile().await.unwrap();
    assert_ne!(
        h.pod(SCENE_A).unwrap()["metadata"]["uid"],
        uid,
        "replaced after it"
    );
    // The replica that did not replace it saw the failure; once it sees the new pod, fresh
    // joins get its whole start cap again.
    assert!(h.second.guards.recovering(SCENE_A));
    h.second.reconcile().await.unwrap();
    let t0 = std::time::Instant::now();
    for i in 0..6 {
        assert!(h.second.guards.take_start(t0, false).is_ok(), "start {i}");
    }
}

#[tokio::test]
async fn a_cooldown_of_zero_replaces_in_the_same_pass() {
    let mut h = harness().await;
    h.controller.guards = guards(6, Duration::from_millis(1), Duration::ZERO);
    h.controller.handle_event(&join(SCENE_A)).await;
    let uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    fail(&h, SCENE_A, "failed");
    h.controller.reconcile().await.unwrap();
    assert_ne!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);
}

#[tokio::test]
async fn after_a_restart_the_occupied_list_starts_rooms_without_a_join() {
    let h = harness().await;
    // No event reached any replica; both rooms have players.
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some() && h.pod(SCENE_B).is_some());
    // While LiveKit cannot be read, nothing is started from the list.
    let h = harness().await;
    h.world.lock().roster_down = true;
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());
}

#[tokio::test]
async fn failing_scenes_never_take_the_starts_fresh_joins_need() {
    let window = Duration::from_secs(2);
    let mut h = harness().await;
    h.controller.guards = guards(6, window, Duration::ZERO);
    let broken = [
        "bafkreibroken1",
        "bafkreibroken2",
        "bafkreibroken3",
        "bafkreibroken4",
    ];
    let fresh = [
        "bafkreifresh1",
        "bafkreifresh2",
        "bafkreifresh3",
        "bafkreifresh4",
    ];
    for (i, id) in broken.iter().chain(&fresh).enumerate() {
        add_scene(&h, id, &format!("{i},20"));
    }
    // The harness's own scenes stay out of the way; fresh rooms fill on their joins.
    for base in ["1,2", "5,5", "4,20", "5,20", "6,20", "7,20"] {
        h.world.lock().rooms.insert(base.into(), vec![]);
    }
    for id in broken {
        h.controller.handle_event(&join(id)).await;
    }
    h.controller.reconcile().await.unwrap();
    tokio::time::sleep(window + Duration::from_millis(100)).await;

    // All four fail with players: retries take half the window and no more.
    for id in broken {
        fail(&h, id, "failed");
    }
    h.controller.reconcile().await.unwrap();
    let replaced = broken.iter().filter(|id| h.pod(id).is_some()).count();
    assert_eq!(replaced, 3);

    // Fresh joins still get the other half.
    for (i, id) in fresh.iter().enumerate() {
        h.world
            .lock()
            .rooms
            .insert(format!("{},20", i + 4), wallet());
        h.controller.handle_event(&join(id)).await;
    }
    let started = fresh.iter().filter(|id| h.pod(id).is_some()).count();
    assert_eq!(started, 3);

    // The refused ones are retried once the window has room.
    tokio::time::sleep(window + Duration::from_millis(100)).await;
    h.controller.reconcile().await.unwrap();
    assert!(broken.iter().chain(&fresh).all(|id| h.pod(id).is_some()));
}

#[tokio::test]
async fn the_scene_pod_cap_defers_a_start_until_a_pod_stops() {
    let mut h = harness().await;
    h.controller.guards = guards(6, Duration::from_secs(60), Duration::ZERO).with_max_pods(1);
    h.controller.handle_event(&join(SCENE_A)).await;
    h.controller.reconcile().await.unwrap();
    h.controller.handle_event(&join(SCENE_B)).await;
    assert!(h.pod(SCENE_B).is_none(), "over the cap");
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_B).is_some(), "started once a pod stopped");
}

#[tokio::test]
async fn a_pod_keeps_minting_on_its_own_images_through_any_rotation() {
    let mut h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["room-adapter"], "engineStart": 0});
    h.world.lock().rooms.insert("5,5".into(), vec![]);

    // Two rotations later the first pod still mints; a new pod gets the current pair.
    for (engine, supervisor) in [(OLD_ENGINE, OLD_SUPERVISOR), (ENGINE_3, SUPERVISOR_3)] {
        h.controller.template.engine_image = engine.into();
        h.controller.template.supervisor_image = supervisor.into();
        h.controller.reconcile().await.unwrap();
        assert_eq!(h.mint(&token, want.clone()).await.0, StatusCode::OK);
    }
    assert_eq!(
        h.pod(SCENE_A).unwrap()["spec"]["containers"][0]["image"],
        ENGINE
    );
    h.world.lock().rooms.insert("5,5".into(), wallet());
    h.controller.handle_event(&join(SCENE_B)).await;
    let b = h.pod(SCENE_B).unwrap();
    assert_eq!(b["spec"]["containers"][0]["image"], ENGINE_3);
    assert_eq!(
        b["metadata"]["annotations"]["multiplayer.decentraland.org/supervisor-image"],
        SUPERVISOR_3
    );

    // An image changed after creation, or a pod without the record, is refused.
    h.edit_pod(SCENE_A, |pod| {
        pod["spec"]["initContainers"][0]["image"] = json!(OLD_SUPERVISOR);
    });
    assert_eq!(
        h.mint(&token, want.clone()).await.1["error"],
        "image-not-pinned"
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["spec"]["initContainers"][0]["image"] = json!(SUPERVISOR);
        pod["metadata"]["annotations"]
            .as_object_mut()
            .unwrap()
            .remove("multiplayer.decentraland.org/engine-image");
    });
    assert_eq!(
        h.mint(&token, want.clone()).await.1["error"],
        "image-not-pinned"
    );
    // A record that is not pinned by digest is refused even when the spec matches it.
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"]["multiplayer.decentraland.org/engine-image"] =
            json!("registry.example.org/engine:latest");
        pod["spec"]["containers"][0]["image"] = json!("registry.example.org/engine:latest");
    });
    assert_eq!(h.mint(&token, want).await.1["error"], "image-not-pinned");
}

#[tokio::test]
async fn a_pod_of_another_shape_is_refused() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["room-adapter"], "engineStart": 0});
    let original = h.pod(SCENE_A).unwrap();
    let reset = |h: &Harness| {
        let original = original.clone();
        h.edit_pod(SCENE_A, move |pod| *pod = original);
    };
    type Edit = (&'static str, fn(&mut Value));
    let edits: [Edit; 4] = [
        ("an extra container", |pod| {
            pod["spec"]["containers"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": "sidecar", "image": ENGINE}));
        }),
        ("an extra init container", |pod| {
            pod["spec"]["initContainers"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": "init", "image": ENGINE}));
        }),
        ("an ephemeral container", |pod| {
            pod["spec"]["ephemeralContainers"] = json!([{"name": "debug", "image": ENGINE}]);
        }),
        ("a supervisor that is not a sidecar", |pod| {
            pod["spec"]["initContainers"][0]
                .as_object_mut()
                .unwrap()
                .remove("restartPolicy");
        }),
    ];
    assert_eq!(h.mint(&token, want.clone()).await.0, StatusCode::OK);
    for (what, edit) in edits {
        h.edit_pod(SCENE_A, edit);
        assert_eq!(
            h.mint(&token, want.clone()).await.1["error"],
            "image-not-pinned",
            "{what}"
        );
        reset(&h);
    }
}

#[tokio::test]
async fn a_stale_snapshot_never_deletes_or_patches_the_pod() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let snapshot = h.pod(SCENE_A).unwrap();
    let uid = snapshot["metadata"]["uid"].as_str().unwrap().to_owned();
    let rv = snapshot["metadata"]["resourceVersion"]
        .as_str()
        .unwrap()
        .to_owned();
    h.edit_pod(SCENE_A, |_| {});
    let pods = &h.controller.pods;
    assert!(
        pods.delete(&name_of(SCENE_A), Some(&uid), Some(&rv))
            .await
            .is_err()
    );
    assert!(
        pods.set_empty_since(&name_of(SCENE_A), Some(&rv), None)
            .await
            .is_err()
    );
    assert!(
        pods.delete(&name_of(SCENE_A), Some("uid-other"), None)
            .await
            .is_err()
    );
    assert!(h.pod(SCENE_A).is_some());
    pods.delete(&name_of(SCENE_A), Some(&uid), None)
        .await
        .unwrap();
    assert!(h.pod(SCENE_A).is_none());
}

#[tokio::test]
async fn stale_engine_names_the_expected_start() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    h.edit_pod(SCENE_A, |pod| {
        pod["status"]["containerStatuses"][0]["restartCount"] = json!(2);
    });
    let (status, body) = h
        .mint(
            &token,
            json!({"v": 1, "want": ["room-adapter"], "engineStart": 1}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": "stale-engine", "expectedEngineStart": 2})
    );
}

#[tokio::test]
async fn tokens_that_do_not_resolve_to_a_scene_pod_are_unauthenticated() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let pod = h.pod(SCENE_A).unwrap();
    let (name, uid) = (
        pod["metadata"]["name"].as_str().unwrap().to_owned(),
        pod["metadata"]["uid"].as_str().unwrap().to_owned(),
    );
    let user = |username: &str, extra: Value| {
        json!({
            "authenticated": true,
            "audiences": ["multiplayer-mint"],
            "user": {"username": username, "extra": extra}
        })
    };
    let ours = format!("system:serviceaccount:{NS}:scene-pod");
    let extra = json!({
        "authentication.kubernetes.io/pod-name": [name],
        "authentication.kubernetes.io/pod-uid": [uid],
    });
    let cases = [
        (
            "wrong-sa",
            user(&format!("system:serviceaccount:{NS}:other"), extra.clone()),
        ),
        (
            "wrong-ns",
            user("system:serviceaccount:default:scene-pod", extra.clone()),
        ),
        ("wrong-audience", {
            let mut s = user(&ours, extra.clone());
            s["audiences"] = json!(["kubernetes"]);
            s
        }),
        ("not-authenticated", json!({"authenticated": false})),
        ("no-extras", user(&ours, json!({}))),
        (
            "missing-uid",
            user(
                &ours,
                json!({"authentication.kubernetes.io/pod-name": [name]}),
            ),
        ),
        (
            "repeated-name",
            user(
                &ours,
                json!({
                    "authentication.kubernetes.io/pod-name": [name, name],
                    "authentication.kubernetes.io/pod-uid": [uid],
                }),
            ),
        ),
    ];
    for (token, status) in cases {
        h.world.lock().review_overrides.insert(token.into(), status);
        let (code, body) = h
            .mint(
                token,
                json!({"v": 1, "want": ["room-adapter"], "engineStart": 0}),
            )
            .await;
        assert_eq!(
            (code, &body["error"]),
            (StatusCode::UNAUTHORIZED, &json!("unauthenticated")),
            "{token}"
        );
    }
    h.world
        .lock()
        .review_overrides
        .insert("good".into(), user(&ours, extra));
    assert_eq!(
        h.mint(
            "good",
            json!({"v": 1, "want": ["room-adapter"], "engineStart": 0})
        )
        .await
        .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_superseded_scene_drains_and_its_replacement_starts() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    {
        let mut w = h.world.lock();
        w.entities
            .insert("bafkreinewer".into(), ("1,2".into(), true));
        w.active.insert("1,2".into(), "bafkreinewer".into());
    }
    h.controller.reconcile().await.unwrap();
    assert!(empty_since(&h, SCENE_A).is_string(), "the old pod drains");
    assert!(
        h.pod("bafkreinewer").is_some(),
        "players are in the new room"
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());
}

#[tokio::test]
async fn a_scene_whose_grant_would_not_fit_gets_no_pod() {
    use catalyst_comms::rooms::worlds_service_scene_room;
    use catalyst_comms::world_identity::{SceneId, WorldName};
    let h = harness().await;
    // A checkerboard merges into no rect: one rect per parcel, past Pulse's 1536 bytes.
    let board: Vec<String> = (0..20)
        .flat_map(|x| {
            (0..20)
                .filter(move |y| (x + y) % 2 == 0)
                .map(move |y| format!("{x},{y}"))
        })
        .collect();
    {
        let mut w = h.world.lock();
        w.world_entities.insert(
            "bafkreiboard".into(),
            ("boedo.dcl.eth".into(), "0,0".into()),
        );
        w.world_parcels.insert("bafkreiboard".into(), board);
        w.realm_names
            .insert("boedo.dcl.eth".into(), "boedo.dcl.eth".into());
        w.rooms.insert("boedo.dcl.eth:0,0".into(), wallet());
    }
    let world = WorldName::parse("boedo.dcl.eth").unwrap();
    let room = worlds_service_scene_room(&world, &SceneId::parse("bafkreiboard").unwrap());
    let event = RoomEvent {
        room,
        room_type: RoomType::World as i32,
        realm_name: "boedo.dcl.eth".into(),
        scene_id: "bafkreiboard".into(),
        ..join("bafkreiboard")
    };
    h.controller.handle_event(&event).await;
    assert!(h.world.lock().pods.is_empty());
    let target = Target::of(
        "boedo.dcl.eth",
        "bafkreiboard",
        &GenesisRoomRealm::default(),
    )
    .unwrap();
    assert_eq!(
        h.controller.ensure(&target, false).await,
        Start::Refused(catalyst_multiplayer::guards::Refusal::GrantTooLarge)
    );
    assert!(h.controller.guards.known_grant_too_large("bafkreiboard"));
}

#[tokio::test]
async fn nothing_active_at_the_base_never_drains_an_occupied_pod() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    // The content server lost its view of the pointer: a 404 or an empty answer.
    h.world.lock().active.remove("1,2");
    h.controller.reconcile().await.unwrap();
    assert!(empty_since(&h, SCENE_A).is_null(), "players keep it");
    // The roster alone decides: once empty, it is stamped and stopped as any empty room.
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.controller.reconcile().await.unwrap();
    assert!(empty_since(&h, SCENE_A).is_string());
}

#[tokio::test]
async fn a_realm_no_longer_allowed_stops_its_pods_and_mints_nothing() {
    let mut h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["storage-delegation"], "engineStart": 0});
    assert_eq!(h.mint(&token, want.clone()).await.0, StatusCode::OK);

    Arc::get_mut(&mut h.minter).unwrap().realms =
        catalyst_multiplayer::guards::Realms::new("boedo.dcl.eth", "");
    let (status, body) = h.mint(&token, want).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("not-assigned"))
    );

    h.controller.guards = Guards::new(
        "boedo.dcl.eth",
        "",
        6,
        Duration::from_secs(60),
        Duration::from_secs(60),
    );
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "stopped with players in the room");
}

#[tokio::test]
async fn one_address_s_junk_tokens_cannot_hold_the_token_reviews() {
    let h = harness().await;
    let call = |token: &'static str, peer: [u8; 4]| {
        let minter = h.minter.clone();
        async move {
            let mut request = axum::http::Request::post(PATH)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    json!({"v": 1, "want": ["room-adapter"], "engineStart": 0}).to_string(),
                ))
                .unwrap();
            request.extensions_mut().insert(axum::extract::ConnectInfo(
                std::net::SocketAddr::from((peer, 40000)),
            ));
            minter.router().oneshot(request).await.unwrap().status()
        }
    };
    for _ in 0..catalyst_multiplayer::mint::PEER_REVIEWS {
        assert_eq!(call("junk", [10, 0, 0, 9]).await, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(
        call("junk", [10, 0, 0, 9]).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        call("junk", [10, 0, 0, 10]).await,
        StatusCode::UNAUTHORIZED,
        "another address is still reviewed"
    );
}

#[tokio::test]
async fn a_scene_lives_on_the_parcels_the_server_holds_it_at() {
    let h = harness().await;
    // The metadata lists 5,5 and 9,9; the server holds the scene at 5,5 and 5,6.
    h.world
        .lock()
        .footprints
        .insert(SCENE_B.into(), vec!["5,5".into(), "5,6".into()]);
    h.controller.handle_event(&join(SCENE_B)).await;
    let pod = h.pod(SCENE_B).unwrap();
    assert_eq!(
        pod["metadata"]["annotations"]["multiplayer.decentraland.org/parcels"],
        "5,5;5,6"
    );

    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["storage-delegation"], "engineStart": 0});
    assert_eq!(h.mint(&token, want.clone()).await.0, StatusCode::OK);
    // The server no longer holds it at the parcels the pod was given: no mint.
    h.world
        .lock()
        .footprints
        .insert(SCENE_A.into(), vec!["1,2".into()]);
    let (status, body) = h.mint(&token, want.clone()).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("not-assigned"))
    );
    // Nor at its base: no mint, the pod stops and no join starts another.
    h.world
        .lock()
        .footprints
        .insert(SCENE_A.into(), vec!["1,3".into(), "9,9".into()]);
    let (status, body) = h.mint(&token, want).await;
    assert_eq!(
        (status, &body["error"]),
        (StatusCode::FORBIDDEN, &json!("not-assigned"))
    );
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "stopped with players in the room");
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(h.pod(SCENE_A).is_none());
}

/// On a node whose `REALM_NAME` is `other`, Genesis City's rooms are `scene:other:<hash>`: those
/// are hosted, and the pod's adapter is for that room, while `main` stays Genesis City's id in
/// storage. A player in `scene:main:<hash>` there named a realm of their own: no pod.
#[tokio::test]
async fn a_node_named_otherwise_hosts_its_own_genesis_rooms_only() {
    let h = harness_on("other").await;
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(h.world.lock().pods.is_empty(), "scene:main is not hosted");

    let mut joined = join(SCENE_A);
    joined.room = format!("scene:other:{SCENE_A}");
    joined.realm_name = "other".into();
    h.controller.handle_event(&joined).await;
    let name = assignment::pod_name(&format!("scene:other:{SCENE_A}"), SCENE_A);
    let pod = h.world.lock().pods.get(&name).cloned().expect("the pod");
    let annotations = &pod["metadata"]["annotations"];
    assert_eq!(
        annotations["multiplayer.decentraland.org/room"],
        "scene:other:bafkreiscenea"
    );
    assert_eq!(annotations["multiplayer.decentraland.org/realm"], "other");
    assert_eq!(
        annotations["multiplayer.decentraland.org/scene-key"],
        "genesis:1,2"
    );

    let token = "token-other".to_owned();
    h.world.lock().tokens.insert(
        token.clone(),
        (
            name.clone(),
            pod["metadata"]["uid"].as_str().unwrap().into(),
        ),
    );
    let (status, body) = h.mint(&token, everything(0)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["roomAdapter"],
        "livekit:wss://livekit.example.org?access_token=scene:other:bafkreiscenea"
    );
    let grant = body["pulseGrant"]["payload"].as_str().unwrap();
    assert!(grant.contains("\nRealm: other\n"), "{grant}");
    let storage = base64::engine::general_purpose::STANDARD
        .decode(body["storageDelegation"].as_str().unwrap())
        .unwrap();
    let storage = String::from_utf8_lossy(&storage);
    assert!(storage.contains("World: main"), "{storage}");

    // The occupied list names B's room as `main`; the pass starts `scene:other:<B>` only.
    h.controller.reconcile().await.unwrap();
    let b = assignment::pod_name(&format!("scene:other:{SCENE_B}"), SCENE_B);
    let main_b = assignment::pod_name(&format!("scene:main:{SCENE_B}"), SCENE_B);
    let w = h.world.lock();
    assert!(w.pods.contains_key(&b));
    assert!(!w.pods.contains_key(&main_b));
    assert_eq!(w.pods.len(), 2);
}

/// A pod whose Genesis room carries a realm name neither the node nor the gatekeeper has any
/// more is stopped, and its token mints nothing.
#[tokio::test]
async fn a_pod_named_for_another_node_realm_is_stopped() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let renamed = GenesisRoomRealm::new("other").unwrap();
    let minter = Minter::new(
        h.client.clone(),
        h.minter.realms.clone(),
        NS,
        "scene-pod",
        h.minter.content.clone(),
        h.minter.gatekeeper.clone(),
        h.minter.key.clone(),
        Duration::from_secs(3600),
        Duration::from_secs(900),
    )
    .with_genesis_room_realm(renamed.clone());
    let request = axum::http::Request::post(PATH)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(everything(0).to_string()))
        .unwrap();
    let response = Arc::new(minter).router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // The gatekeeper names the room as the renamed node does: the pod is stale.
    h.world.lock().node_realm = renamed.clone();
    let controller = harness_controller(&h).with_genesis_room_realm(renamed);
    controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "the stale pod was stopped");
    let w = h.world.lock();
    assert!(
        w.pods.values().all(|pod| {
            pod["metadata"]["annotations"]["multiplayer.decentraland.org/room"]
                .as_str()
                .unwrap()
                .starts_with("scene:other:")
        }),
        "nothing started for scene:main rooms"
    );
}

/// The controller read another realm name than the gatekeeper names Genesis rooms with: a
/// configuration fault, never proof that a room is empty.
#[tokio::test]
async fn a_realm_name_the_gatekeeper_does_not_share_stops_no_occupied_pod() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.controller.handle_event(&join(SCENE_B)).await;
    let uid = h.pod(SCENE_A).unwrap()["metadata"]["uid"].clone();
    let misread =
        harness_controller(&h).with_genesis_room_realm(GenesisRoomRealm::new("other").unwrap());
    misread.reconcile().await.unwrap();
    assert!(
        h.pod(SCENE_A).is_some() && h.pod(SCENE_B).is_some(),
        "players keep their pods"
    );
    assert!(empty_since(&h, SCENE_A).is_null());
    assert_eq!(
        h.world.lock().pods.len(),
        2,
        "nothing started under the misread name"
    );

    // A gatekeeper that cannot answer confirms nothing.
    h.world.lock().roster_down = true;
    misread.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some() && h.pod(SCENE_B).is_some());
    h.world.lock().roster_down = false;

    // An emptied room still goes the usual way: stamped, then stopped after the grace period.
    h.world.lock().rooms.insert("1,2".into(), vec![]);
    misread.reconcile().await.unwrap();
    assert!(empty_since(&h, SCENE_A).is_string());
    assert_eq!(h.pod(SCENE_A).unwrap()["metadata"]["uid"], uid);
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    misread.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());
    assert!(h.pod(SCENE_B).is_some());
}

/// The node's realm name is read from its `/about` at startup; one no Genesis room can carry
/// stops the controller.
#[tokio::test]
async fn a_node_realm_that_cannot_name_a_room_is_refused_at_startup() {
    let h = harness().await;
    let content = h.controller.content.clone();
    for bad in ["boedo.dcl.eth", "a:b", " main"] {
        let raw = Arc::new(Mutex::new(bad.to_owned()));
        let app = axum::Router::new().route(
            "/about",
            get(move || {
                let raw = raw.clone();
                async move { Json(json!({"configurations": {"realmName": *raw.lock()}})) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/about", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let error = content
            .clone()
            .with_genesis_about(&url)
            .genesis_room_realm(1, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot name"), "{bad}: {error}");
    }
    // An about naming no realm is never read as `main`.
    let app = axum::Router::new().route("/about", get(|| async { Json(json!({})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/about", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    assert!(
        content
            .with_genesis_about(&url)
            .genesis_room_realm(2, Duration::ZERO)
            .await
            .is_err()
    );
}

/// The REST shape: the bearer before the body, the media type, the size, no caching.
#[tokio::test]
async fn the_endpoint_checks_the_bearer_first_and_is_never_cached() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let send = |auth: Option<String>, content_type: Option<&'static str>, body: Vec<u8>| {
        let minter = h.minter.clone();
        async move {
            let mut request = axum::http::Request::post(PATH);
            if let Some(auth) = auth {
                request = request.header("authorization", auth);
            }
            if let Some(content_type) = content_type {
                request = request.header("content-type", content_type);
            }
            let response = minter
                .router()
                .oneshot(request.body(axum::body::Body::from(body)).unwrap())
                .await
                .unwrap();
            (response.status(), response.headers().clone())
        }
    };
    let (status, headers) = send(None, Some("application/json"), b"not json".to_vec()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers["www-authenticate"], "Bearer");
    assert_eq!(headers["cache-control"], "no-store");
    let bearer = Some(format!("Bearer {token}"));
    let body = everything(0).to_string().into_bytes();
    let (status, _) = send(bearer.clone(), Some("text/plain"), body.clone()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (status, _) = send(bearer.clone(), Some("application/json"), vec![b' '; 5000]).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, headers) = send(bearer, Some("application/json; charset=utf-8"), body).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-store");
}

/// A gatekeeper that refuses the adapter is configuration, not an outage: fatal for the pod.
#[tokio::test]
async fn a_refused_room_adapter_is_fatal_and_an_outage_is_retried() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    let token = h.token_for(SCENE_A);
    let want = json!({"v": 1, "want": ["room-adapter"], "engineStart": 0});
    h.world.lock().adapter_refusal = Some(401);
    assert_eq!(
        h.mint(&token, want.clone()).await,
        (StatusCode::FORBIDDEN, json!({"error": "adapter-refused"}))
    );
    h.world.lock().adapter_refusal = Some(503);
    assert_eq!(
        h.mint(&token, want).await,
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "upstream-unavailable"})
        )
    );
}

/// The listed count never decides occupancy: an unread roster changes nothing, and a roster the
/// gatekeeper refuses (not a scene room) reads empty.
#[tokio::test]
async fn the_listed_count_never_stands_in_for_the_roster_and_a_refused_roster_reads_empty() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    // The list counts the wallet and the host; the roster alone cannot be read.
    h.world.lock().roster_status = Some(503);
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some());
    assert!(
        empty_since(&h, SCENE_A).is_string(),
        "an unread roster neither clears the stamp nor stops the pod"
    );

    h.world.lock().rooms.insert("1,2".into(), vec![]);
    h.world.lock().roster_status = Some(400);
    h.controller.reconcile().await.unwrap();
    assert!(
        h.pod(SCENE_A).is_none(),
        "a refused roster is an empty room"
    );
}

/// LiveKit counts the host and a stream ingress in a room no wallet is in: that room is empty.
#[tokio::test]
async fn a_stream_without_players_neither_keeps_nor_restarts_a_pod() {
    let mut h = harness().await;
    h.controller.guards = guards(6, Duration::from_secs(60), Duration::ZERO);
    h.controller.handle_event(&join(SCENE_A)).await;
    {
        let mut w = h.world.lock();
        w.rooms.insert("1,2".into(), vec![]);
        w.streams.insert("1,2".into(), 1);
    }
    h.controller.reconcile().await.unwrap();
    assert!(
        empty_since(&h, SCENE_A).is_string(),
        "host and streamer alone: the room is stamped empty"
    );
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["annotations"][ANNOTATION_ROOM_EMPTY_SINCE] = json!("2026-01-01T00:00:00Z");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "stopped after the grace period");
    // The list still names the room, for the ingress alone: nothing starts for it.
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none());

    // A failed pod in that room is deleted after its cooldown and not replaced.
    h.controller.handle_event(&join(SCENE_A)).await;
    assert!(h.pod(SCENE_A).is_some());
    fail(&h, SCENE_A, "failed");
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_none(), "no players: not replaced");
}

/// A pod of another metadata schema is left to its own controller, never deleted as malformed.
#[tokio::test]
async fn a_pod_of_another_schema_is_left_alone() {
    let h = harness().await;
    h.controller.handle_event(&join(SCENE_A)).await;
    h.edit_pod(SCENE_A, |pod| {
        pod["metadata"]["labels"]["multiplayer.decentraland.org/schema"] = json!("2");
        pod["metadata"]["annotations"]
            .as_object_mut()
            .unwrap()
            .remove("multiplayer.decentraland.org/urn");
    });
    h.controller.reconcile().await.unwrap();
    assert!(h.pod(SCENE_A).is_some());
}
