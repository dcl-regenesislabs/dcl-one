//! Cast 2.0 (`/cast/*`) through the gatekeeper router: the behaviours of
//! upstream comms-gatekeeper b42d45c7b `test/integration/cast/*` and
//! `test/unit/cast/*`, against a local LiveKit Twirp fixture (rooms and
//! ingresses in memory) and the scratch database.
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::*;
use crate::access::Ban;
use crate::gatekeeper::moderation::maintenance::drain_removed_places;
use crate::gatekeeper::moderation::test_support::StubBanStatus;
use crate::gatekeeper::streaming::cast::{
    build_stream_links, is_valid_presenter_identity, shown_name, watcher_wallet,
};
use crate::rooms::{ActiveDeployment, ResolvedRoom};
use crate::world_identity::{Parcel, RealmId, SceneId, WorldName};

const SCENE_SIGNER: &str = crate::gatekeeper::auth::SCENE_SIGNER;

type PhysicalParticipants = HashMap<String, Vec<(String, i64, String)>>;

#[derive(Default)]
struct LiveKitFixture {
    rooms: Mutex<HashMap<String, String>>,
    room_sids: Mutex<HashMap<String, String>>,
    create_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    create_started: tokio::sync::Notify,
    full_inventory_calls: AtomicUsize,
    fail_inventory: std::sync::atomic::AtomicBool,
    inventory_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    create_response: Mutex<Option<Value>>,
    fail_metadata: std::sync::atomic::AtomicBool,
    metadata_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    metadata_started: tokio::sync::Notify,
    participants_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
    participants_started: tokio::sync::Notify,
    participant_states: Mutex<HashMap<String, Value>>,
    /// Connected participants per room: identity, join time and physical SID.
    participants: Mutex<PhysicalParticipants>,
    removed: Mutex<Vec<String>>,
    /// CreateIngress and CreateRoom answer 500 while set.
    fail_ingress: std::sync::atomic::AtomicBool,
    fail_rooms: std::sync::atomic::AtomicBool,
    /// ListParticipants and RemoveParticipant answer 500 while set.
    fail_participants: std::sync::atomic::AtomicBool,
    /// ListParticipants calls; a room not in `rooms` answers 503, as an unhosted one does.
    participant_reads: AtomicUsize,
    /// A room `ListRooms` lists but no node hosts: its participant reads answer 503.
    list_unhosted: Mutex<Option<String>>,
    ingresses: AtomicUsize,
    deleted_ingresses: AtomicUsize,
    /// DeleteIngress answers after six seconds while set: LiveKit waits for
    /// an ingress worker that does not stop its push.
    slow_delete: std::sync::atomic::AtomicBool,
    /// ListIngress by id: the status reported for an ingress; an ingress not
    /// listed here is unknown to LiveKit (empty `items`).
    ingress_status: Mutex<HashMap<String, String>>,
    /// ListIngress answers 500 while set.
    fail_list_ingress: std::sync::atomic::AtomicBool,
}

impl LiveKitFixture {
    fn metadata(&self, room: &str) -> Value {
        let rooms = self.rooms.lock();
        rooms
            .get(room)
            .map(|m| serde_json::from_str(m).unwrap_or(Value::Null))
            .unwrap_or(Value::Null)
    }

    fn set_metadata(&self, room: &str, metadata: Value) {
        self.rooms
            .lock()
            .insert(room.to_owned(), metadata.to_string());
    }

    fn join(&self, room: &str, identity: &str, joined_at: i64) {
        self.join_session(room, identity, joined_at, &format!("PA_{}", Uuid::new_v4()));
    }

    /// A join creates the room, as LiveKit does, so `ListRooms` lists it.
    fn join_session(&self, room: &str, identity: &str, joined_at: i64, sid: &str) {
        self.rooms.lock().entry(room.to_owned()).or_default();
        let mut all = self.participants.lock();
        let participants = all.entry(room.to_owned()).or_default();
        participants.retain(|(id, _, _)| id != identity);
        participants.push((identity.to_owned(), joined_at, sid.to_owned()));
    }

    fn connected(&self, room: &str) -> Vec<String> {
        self.participants
            .lock()
            .get(room)
            .map(|p| p.iter().map(|(id, _, _)| id.clone()).collect())
            .unwrap_or_default()
    }

    async fn serve(self: &Arc<Self>) -> (String, tokio::task::JoinHandle<()>) {
        let (a, b, c, d, e, f, g, h) = (
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
            self.clone(),
        );
        let app = axum::Router::new()
            .route(
                "/twirp/livekit.Ingress/CreateIngress",
                axum::routing::post(move || {
                    let failing = a.fail_ingress.load(Ordering::SeqCst);
                    let n = if failing { 0 } else { a.ingresses.fetch_add(1, Ordering::SeqCst) };
                    async move {
                        if failing {
                            return Err(StatusCode::INTERNAL_SERVER_ERROR);
                        }
                        Ok(Json(json!({
                            "ingressId": format!("IN_cast_{n}_{}", tag()),
                            "url": "rtmp://ingress.example/live",
                            "streamKey": format!("cast-key-{}", Uuid::new_v4()),
                        })))
                    }
                }),
            )
            .route(
                "/twirp/livekit.Ingress/ListIngress",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let failing = h.fail_list_ingress.load(Ordering::SeqCst);
                    let id = body["ingressId"].as_str().unwrap_or_default().to_owned();
                    let items: Vec<Value> = h
                        .ingress_status
                        .lock()
                        .get(&id)
                        .map(|status| json!({"ingressId": id, "state": {"status": status}}))
                        .into_iter()
                        .collect();
                    async move {
                        if failing {
                            return Err(StatusCode::INTERNAL_SERVER_ERROR);
                        }
                        Ok(Json(json!({ "items": items })))
                    }
                }),
            )
            .route(
                "/twirp/livekit.Ingress/DeleteIngress",
                axum::routing::post(move || {
                    b.deleted_ingresses.fetch_add(1, Ordering::SeqCst);
                    let wait = if b.slow_delete.load(Ordering::SeqCst) { 6 } else { 0 };
                    async move {
                        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                        Json(json!({}))
                    }
                }),
            )
            .route(
                "/twirp/livekit.RoomService/ListRooms",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let rooms = c.rooms.lock().clone();
                    let sids = c.room_sids.lock().clone();
                    let failing = c.fail_inventory.load(Ordering::SeqCst);
                    let full = body.get("names").and_then(Value::as_array).is_none_or(Vec::is_empty);
                    let gate = if full {
                        c.full_inventory_calls.fetch_add(1, Ordering::SeqCst);
                        c.inventory_gate.lock().take()
                    } else { None };
                    async move {
                        if failing { return Err(StatusCode::SERVICE_UNAVAILABLE); }
                        if let Some(gate) = gate { gate.notified().await; }
                        let names: Vec<String> = body["names"]
                            .as_array()
                            .map(|n| n.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default();
                        let listed: Vec<Value> = rooms
                            .iter()
                            .filter(|(name, _)| names.is_empty() || names.contains(name))
                            .map(|(name, metadata)| json!({"name": name, "sid": sids.get(name).map(String::as_str).unwrap_or("RM_cast"), "metadata": metadata}))
                            .collect();
                        Ok(Json(json!({ "rooms": listed })))
                    }
                }),
            )
            .route(
                "/twirp/livekit.RoomService/CreateRoom",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let name = body["name"].as_str().unwrap().to_owned();
                    let failing = d.fail_rooms.load(Ordering::SeqCst);
                    if !failing {
                        d.rooms.lock().entry(name.clone()).or_default();
                    }
                    let response = d.create_response.lock().clone().unwrap_or_else(|| {
                        let sid = d.room_sids.lock().get(&name).cloned().unwrap_or_else(|| "RM_cast".into());
                        let metadata = d.rooms.lock().get(&name).cloned().unwrap_or_default();
                        json!({"name":name,"sid":sid,"metadata":metadata})
                    });
                    let gate = d.create_gate.lock().take();
                    let api = d.clone();
                    async move {
                        api.create_started.notify_one();
                        if let Some(gate) = gate { gate.notified().await; }
                        if failing { return Err(StatusCode::INTERNAL_SERVER_ERROR); }
                        Ok(Json(response))
                    }
                }),
            )
            .route(
                "/twirp/livekit.RoomService/UpdateRoomMetadata",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let name = body["room"].as_str().unwrap().to_owned();
                    let metadata = body["metadata"].as_str().unwrap().to_owned();
                    let failing = e.fail_metadata.load(Ordering::SeqCst);
                    let sid = e.room_sids.lock().get(&name).cloned().unwrap_or_else(|| "RM_cast".to_owned());
                    let gate=e.metadata_gate.lock().take();
                    let fixture=e.clone();
                    async move {
                        if let Some(gate)=gate {
                            fixture.metadata_started.notify_one();
                            gate.notified().await;
                        }
                        if failing { return Err(StatusCode::INTERNAL_SERVER_ERROR); }
                        fixture.rooms.lock().insert(name.clone(),metadata.clone());
                        Ok(Json(json!({"name": name, "sid": sid, "metadata": metadata})))
                    }
                }),
            );
        let app = app
            .route(
                "/twirp/livekit.RoomService/ListParticipants",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let room = body["room"].as_str().unwrap().to_owned();
                    let failing = f.fail_participants.load(Ordering::SeqCst);
                    f.participant_reads.fetch_add(1, Ordering::SeqCst);
                    let unhosted = !f.rooms.lock().contains_key(&room)
                        || f.list_unhosted.lock().as_deref() == Some(room.as_str());
                    let states = f.participant_states.lock().clone();
                    let listed: Vec<Value> = f
                        .participants
                        .lock()
                        .get(&room)
                        .map(|p| {
                            p.iter()
                                .map(|(id, at, sid)| json!({"sid": sid, "identity": id, "state":states.get(sid).cloned().unwrap_or_else(|| json!("ACTIVE")), "metadata": "", "joinedAt": at.to_string()}))
                                .collect()
                        })
                        .unwrap_or_default();
                    let gate = f.participants_gate.lock().take();
                    let fixture = f.clone();
                    async move {
                        if let Some(gate) = gate {
                            fixture.participants_started.notify_one();
                            gate.notified().await;
                        }
                        if failing {
                            return Err(StatusCode::INTERNAL_SERVER_ERROR);
                        }
                        if unhosted {
                            return Ok((
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({"code":"unavailable","msg":"no response from servers"})),
                            ));
                        }
                        Ok((StatusCode::OK, Json(json!({ "participants": listed }))))
                    }
                }),
            )
            .route(
                "/twirp/livekit.RoomService/RemoveParticipant",
                axum::routing::post(move |Json(body): Json<Value>| {
                    let room = body["room"].as_str().unwrap().to_owned();
                    let identity = body["identity"].as_str().unwrap().to_owned();
                    let removed = (!g.fail_participants.load(Ordering::SeqCst)).then(|| {
                        if let Some(p) = g.participants.lock().get_mut(&room) {
                            p.retain(|(id, _, _)| *id != identity);
                        }
                        g.removed.lock().push(identity);
                        Json(json!({}))
                    });
                    async move { removed.ok_or(StatusCode::INTERNAL_SERVER_ERROR) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, server)
    }
}

/// A Genesis scene on a parcel no other test of this process uses.
struct Scene {
    id: String,
    parcel: String,
    room: String,
    place_id: String,
}

fn unique_parcel() -> String {
    let n = Uuid::new_v4().as_u128();
    format!(
        "{},{}",
        10_000 + (n % 50_000),
        10_000 + ((n >> 32) % 50_000)
    )
}

fn genesis_scene() -> Scene {
    let id = format!("bafkreicast{}", tag());
    let parcel = unique_parcel();
    Scene {
        room: format!("scene:main:{id}"),
        place_id: format!("cast-place-{}", tag()),
        id,
        parcel,
    }
}

/// A world scene's place here is its world and base parcel; the overlap rule
/// that keeps an identity is explore's.
fn resolved_room(realm: RealmId, scene: &str, parcel: &str) -> ResolvedRoom {
    let scene = SceneId::parse(scene).unwrap();
    let parcel = Parcel::parse(parcel).unwrap();
    let room = match &realm {
        RealmId::World(world) => crate::rooms::worlds_service_scene_room(world, &scene),
        RealmId::Shared(name) => crate::rooms::gatekeeper_scene_room(name, scene.as_str()),
    };
    ResolvedRoom {
        room,
        scene_id: Some(scene.clone()),
        deployment: Some(ActiveDeployment {
            title: None,
            scene_id: scene,
            base: parcel,
            parcels: [parcel].into_iter().collect(),
            namespace: crate::world_identity::SceneNamespace::new(
                &realm,
                parcel,
                realm.world().map(|world| {
                    Uuid::new_v5(&Uuid::NAMESPACE_OID, format!("{world}:{parcel}").as_bytes())
                }),
            ),
            local: true,
        }),
        realm,
    }
}

/// Answers a Genesis lookup with `genesis` and any other with `world`.
struct TwoScenes {
    genesis: ResolvedRoom,
    world: ResolvedRoom,
}

#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for TwoScenes {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<ResolvedRoom, crate::rooms::ResolveError> {
        Ok(match request {
            crate::rooms::RoomRequest::Adapter {
                realm: RealmId::Shared(_),
                ..
            } => self.genesis.clone(),
            _ => self.world.clone(),
        })
    }

    async fn world_scene(
        &self,
        _: &WorldName,
        _: &SceneId,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        Ok(self.world.deployment.clone())
    }

    async fn world_active_scene(
        &self,
        _: &WorldName,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        Ok(self.world.deployment.clone())
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

struct Harness {
    state: SharedState,
    app: axum::Router,
    livekit: Arc<LiveKitFixture>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}

// A neutral current owner makes the complete metadata projection answerable
// without granting the test signers an owner role they did not request.
const PROJECTION_OWNER: &str = "0x0000000000000000000000000000000000000001";
fn projection_policy() -> StubPolicy {
    StubPolicy {
        world_owner: Ok(Some(Address::parse(PROJECTION_OWNER).unwrap())),
        land: Ok(Some(Arc::new(Some(
            serde_json::from_value(json!({"owner":PROJECTION_OWNER})).unwrap(),
        )))),
        ..Default::default()
    }
}

async fn harness(
    pool: PgPool,
    room: Option<ResolvedRoom>,
    admin: PermissionDecision,
    bans: Option<StubBanStatus>,
) -> Harness {
    let policy = StubPolicy {
        admin,
        ..projection_policy()
    };
    harness_with(pool, room, policy, bans).await
}

async fn harness_with(
    pool: PgPool,
    room: Option<ResolvedRoom>,
    policy: StubPolicy,
    bans: Option<StubBanStatus>,
) -> Harness {
    harness_tuned(pool, room, policy, bans, |_| {}).await
}

async fn harness_tuned(
    pool: PgPool,
    room: Option<ResolvedRoom>,
    policy: StubPolicy,
    bans: Option<StubBanStatus>,
    tune: impl FnOnce(&mut CommsState),
) -> Harness {
    let livekit = Arc::new(LiveKitFixture::default());
    let (url, server) = livekit.serve().await;
    let mut settings = Settings::for_tests();
    settings.cast2_url = "https://cast.example".into();
    let mut state = comms_state(pool.clone(), settings);
    if let Some(bans) = bans {
        state = state.with_ban_status(Arc::new(bans));
    }
    if let Some(room) = room {
        state.scenes = Arc::new(StubScenes {
            room: Ok(room),
            scene: Ok(None),
        });
    }
    state.policy = Arc::new(policy);
    state.settings.livekit_live_participants_api_url = Some(url.clone());
    state.livekit.api_url = url;
    tune(&mut state);
    let state = Arc::new(state);
    Harness {
        app: crate::gatekeeper::router(state.clone()),
        state,
        livekit,
        server,
    }
}

impl Harness {
    async fn send(
        &self,
        method: &str,
        path: &str,
        headers: HeaderMap,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path);
        *request.headers_mut().unwrap() = headers;
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .unwrap();
        body_json(self.app.clone().oneshot(request).await.unwrap()).await
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        self.send("POST", path, HeaderMap::new(), Some(body)).await
    }

    async fn signed(
        &self,
        key: &str,
        method: &str,
        path: &str,
        metadata: &Value,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let headers = signed(key, &method.to_lowercase(), path, &metadata.to_string()).await;
        self.send(method, path, headers, body).await
    }
}

async fn seed_genesis_place(pool: &PgPool, scene: &Scene, title: Option<&str>) {
    seed_place(
        pool,
        &scene.place_id,
        json!({ "positions": [scene.parcel] }),
        &scene.parcel,
    )
    .await;
    sqlx::query("UPDATE explore.place SET title = $2 WHERE id = $1")
        .bind(&scene.place_id)
        .bind(title)
        .execute(pool)
        .await
        .unwrap();
}

/// A world the worlds store knows, as one a Cast runs in is: its access
/// edits stamp the authorization proofs world tokens carry.
async fn seed_world(pool: &PgPool, world: &WorldName) {
    sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(world.key())
        .execute(pool)
        .await
        .unwrap();
}

/// `world`'s catalogue place under `id`: a world mints keys only while listed.
async fn seed_world_place(pool: &PgPool, id: &str, world: &WorldName) {
    seed_place(
        pool,
        id,
        json!({"world": true, "world_name": world.display(), "positions": ["0,0"]}),
        "0,0",
    )
    .await;
}

/// A stream credential row as a stream link stores it.
async fn seed_access(
    pool: &PgPool,
    place_id: &str,
    room: Option<&str>,
    expires_in: chrono::Duration,
) -> String {
    let key = format!("cast-seeded-{}", Uuid::new_v4());
    let now = chrono::Utc::now().naive_utc();
    sqlx::query(
        "INSERT INTO social.scene_stream_access \
         (place_id, streaming_url, streaming_key, ingress_id, room_id, generated_by, created_at, expiration_time, active) \
         VALUES ($1, 'rtmp://ingress.example/live', $2, $3, $4, $5, $6, $7, true)",
    )
    .bind(place_id)
    .bind(&key)
    .bind(format!("IN_seeded_{}", tag()))
    .bind(room)
    .bind(address_of(KEY))
    .bind(now - chrono::Duration::hours(1))
    .bind(now + expires_in)
    .execute(pool)
    .await
    .unwrap();
    key
}

fn scene_metadata(scene: &Scene) -> Value {
    json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene.id,
        "parcel": scene.parcel,
        "realm": { "serverName": "main", "hostname": "peer.example", "protocol": "v3" },
    })
}

fn viewer_metadata() -> Value {
    json!({ "signer": "dcl:explorer" })
}

fn claims(token: &Value) -> Value {
    crate::gatekeeper::livekit::decode_jwt_payload(token.as_str().unwrap())
}

// ── pure behaviours ──

#[test]
fn stream_links_name_the_cast_app_with_upstreams_default() {
    assert_eq!(
        build_stream_links("", "k1", "20,-4"),
        (
            "https://cast2.decentraland.org/s/k1".to_owned(),
            "https://cast2.decentraland.org/w/20,-4".to_owned()
        )
    );
    assert_eq!(
        build_stream_links("https://cast.example", "k2", "foo.dcl.eth"),
        (
            "https://cast.example/s/k2".to_owned(),
            "https://cast.example/w/foo.dcl.eth".to_owned()
        )
    );
}

#[test]
fn a_watchers_wallet_comes_from_its_signed_attribute() {
    let wallet = address_of(KEY);
    let attributes: std::collections::BTreeMap<String, String> =
        [("dcl.castWatcher".to_owned(), wallet.clone())].into();
    assert_eq!(
        watcher_wallet("watch:scene:main:x:1", &attributes).map(|a| a.as_str().to_owned()),
        Some(wallet)
    );
    // Only for a watcher's identity, and only a wallet.
    assert_eq!(watcher_wallet("stream:p:1", &attributes), None);
    let junk: std::collections::BTreeMap<String, String> =
        [("dcl.castWatcher".to_owned(), "Moderator".to_owned())].into();
    assert_eq!(watcher_wallet("watch:scene:main:x:1", &junk), None);
}

#[test]
fn presenter_identities_are_wallets_or_minted_streamer_identities() {
    let uuid = "123e4567-e89b-42d3-a456-426614174000";
    for ok in [
        "0x1234567890abcdef1234567890ABCDEF12345678".to_owned(),
        format!("stream:place-1:{uuid}"),
        // A preview place id is the room id, colons included.
        format!("stream:scene:LocalPreview:bafkrei/+=._-:{uuid}"),
    ] {
        assert!(is_valid_presenter_identity(&ok), "{ok}");
    }
    for refused in [
        format!("watch:scene:main:x:{uuid}"),
        format!("presentation-bot:scene:main:x:{uuid}"),
        format!("stream::{uuid}"),
        format!("stream:place:{}", uuid.to_uppercase()),
        "stream:place:not-a-uuid".to_owned(),
        "0x123".to_owned(),
        "not-an-identity".to_owned(),
        format!("stream:{}:{uuid}", "a".repeat(500)),
    ] {
        assert!(!is_valid_presenter_identity(&refused), "{refused}");
    }
}

#[tokio::test]
async fn bodies_are_refused_as_upstreams_schema_validator_refuses_them() {
    let h = harness(lazy_pool(), None, PermissionDecision::Allowed, None).await;
    let (status, body) = h.post("/cast/streamer-token", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"ok": false, "message": "Invalid JSON body", "data": [{
            "instancePath": "", "schemaPath": "#/required", "keyword": "required",
            "params": {"missingProperty": "token"}, "message": "must have required property 'token'"
        }]})
    );
    let (status, body) = h.post("/cast/streamer-token", json!({"token": "k"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["data"][0]["params"]["missingProperty"], "identity");
    for identity in ["", "   ", "\u{3000}x", "a\nb"] {
        let (status, body) = h
            .post(
                "/cast/streamer-token",
                json!({"token": "k", "identity": identity}),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{identity:?}");
        assert_eq!(
            body["data"][0],
            json!({
                "instancePath": "/identity", "schemaPath": "#/properties/identity/pattern",
                "keyword": "pattern", "params": {"pattern": r"^\S+.*$"},
                "message": r#"must match pattern "^\S+.*$""#
            })
        );
    }
    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": "k".repeat(257), "identity": "fox"}),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["data"][0]["keyword"], "maxLength");
    assert_eq!(
        body["data"][0]["message"],
        "must NOT have more than 256 characters"
    );
    let (status, body) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": 7}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["data"][0]["message"], "must be string");
    let (status, _) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": ""}))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = h.post("/cast/presentation-bot-token", json!([])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["data"][0]["message"], "must be object");
    let text = Request::post("/cast/streamer-token")
        .header("content-type", "text/plain")
        .body(Body::from("{}"))
        .unwrap();
    let (status, body) = body_json(h.app.clone().oneshot(text).await.unwrap()).await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        body,
        json!({"ok": false, "message": "Content-Type must be application/json"})
    );
}

#[tokio::test]
async fn watcher_tokens_need_a_viewers_own_strict_signature() {
    let h = harness(lazy_pool(), None, PermissionDecision::Allowed, None).await;
    let body = json!({"location": "0,0", "identity": "anon"});
    // Unsigned: the crypto middleware's refusal, before any credential work.
    let (status, value) = h.post("/cast/watcher-token", body.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["ok"], false);
    // A scene-signed request is refused: watcher tokens are for viewers.
    let (status, value) = h
        .signed(
            KEY,
            "POST",
            "/cast/watcher-token",
            &json!({"signer": SCENE_SIGNER}),
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        value,
        json!({"ok": false, "message": "Invalid metadata content"})
    );
    // Signed canonically, delivered re-cased.
    let headers = crate::gatekeeper::auth::test_support::signed_as(
        KEY,
        crate::gatekeeper::auth::test_support::Shape::V6,
        "post",
        "/cast/watcher-token",
        &json!({"signer": SCENE_SIGNER}).to_string(),
        &json!({"signer": "Decentraland-Kernel-Scene"}).to_string(),
    )
    .await;
    let (status, value) = h
        .send("POST", "/cast/watcher-token", headers, Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["message"], "Invalid metadata content");
    // The re-spelled key signed as such.
    let (status, value) = h
        .signed(
            KEY,
            "POST",
            "/cast/watcher-token",
            &json!({"Signer": SCENE_SIGNER}),
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["message"], "Invalid metadata content");
    // No legacy (pre-6.0.0) payload on this route.
    let metadata = json!({"signer": "dcl:explorer", "deviceIdentifier": "Dev-1"}).to_string();
    let headers = crate::gatekeeper::auth::test_support::signed_as(
        KEY,
        crate::gatekeeper::auth::test_support::Shape::Legacy,
        "post",
        "/cast/watcher-token",
        &metadata,
        &metadata,
    )
    .await;
    let (status, value) = h
        .send("POST", "/cast/watcher-token", headers, Some(body))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(value, json!({"ok": false, "message": "Invalid signature"}));
}

/// `cast-presenters-unauth` (production capture, 2026-09-25).
#[tokio::test]
async fn unsigned_presenters_answer_the_captured_middleware_refusal() {
    let h = harness(lazy_pool(), None, PermissionDecision::Allowed, None).await;
    let (status, body) = h
        .send("GET", "/cast/presenters", HeaderMap::new(), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"ok": false, "message": "Invalid Auth Chain"}));
}

#[tokio::test]
async fn stream_links_need_a_realm_and_a_scene_in_the_signed_metadata() {
    let h = harness(lazy_pool(), None, PermissionDecision::Allowed, None).await;
    let path = "/cast/generate-stream-link";
    let (status, body) = h
        .signed(
            KEY,
            "GET",
            path,
            &json!({"signer": SCENE_SIGNER, "sceneId": "bafkreix"}),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        json!({"error": "Access denied, invalid signed-fetch request, no realm"})
    );
    let (status, body) = h
        .signed(
            KEY,
            "GET",
            path,
            &json!({"signer": SCENE_SIGNER, "realm": {"serverName": "main"}}),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "sceneId is required in authMetadata for Cast2 chat functionality"})
    );
    // Only a scene signs for a stream link.
    let (status, body) = h.signed(KEY, "GET", path, &viewer_metadata(), None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "Invalid metadata content");
}

// ── against the scratch database ──

/// `cast-stream-info-invalid-key` (production capture, 2026-09-25), and the
/// place behind a live key.
#[tokio::test]
async fn stream_info_answers_the_place_behind_a_live_key() {
    let Some(pool) = scratch().await else { return };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let (status, body) = h
        .send(
            "GET",
            "/cast/stream-info/not-a-real-streaming-key",
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "Invalid streaming key"}));

    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, Some("Cast Plaza")).await;
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .send(
            "GET",
            &format!("/cast/stream-info/{key}"),
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"placeName": scene.parcel, "placeId": scene.place_id, "location": scene.parcel, "isWorld": false})
    );

    let world = format!("cast{}.dcl.eth", tag());
    let world_place = format!("cast-world-{}", tag());
    seed_place(
        &pool,
        &world_place,
        json!({"world": true, "world_name": world, "positions": ["0,0"]}),
        "0,0",
    )
    .await;
    let key = seed_access(
        &pool,
        &world_place,
        Some("w1:room"),
        chrono::Duration::days(1),
    )
    .await;
    let (_, body) = h
        .send(
            "GET",
            &format!("/cast/stream-info/{key}"),
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(
        body,
        json!({"placeName": world, "placeId": world_place, "location": world, "isWorld": true})
    );

    let expired = seed_access(
        &pool,
        &format!("cast-expired-{}", tag()),
        Some(&scene.room),
        -chrono::Duration::minutes(1),
    )
    .await;
    let (status, body) = h
        .send(
            "GET",
            &format!("/cast/stream-info/{expired}"),
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "Stream access has expired"}));
    let roomless = seed_access(
        &pool,
        &format!("cast-roomless-{}", tag()),
        None,
        chrono::Duration::days(1),
    )
    .await;
    let (_, body) = h
        .send(
            "GET",
            &format!("/cast/stream-info/{roomless}"),
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(
        body,
        json!({"error": "Stream access is missing room information"})
    );
}

#[tokio::test]
async fn a_scene_admin_gets_a_stream_link_that_is_reused_until_it_expires() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, Some("Cast Plaza")).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let path = "/cast/generate-stream-link";
    let (status, first) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let key = first["streamingKey"].as_str().unwrap().to_owned();
    assert_eq!(
        first,
        json!({
            "streamLink": format!("https://cast.example/s/{key}"),
            "watcherLink": format!("https://cast.example/w/{}", scene.parcel),
            "streamingKey": key,
            "placeId": scene.place_id,
            "placeName": "Cast Plaza",
            "expiresAt": first["expiresAt"],
            "expiresInDays": 4,
        })
    );
    let expires = chrono::DateTime::parse_from_rfc3339(first["expiresAt"].as_str().unwrap())
        .unwrap()
        .timestamp_millis();
    let left = expires - chrono::Utc::now().timestamp_millis();
    assert!((4 * 86_400_000 - 60_000..=4 * 86_400_000).contains(&left));
    let stored: (String, String) = sqlx::query_as(
        "SELECT room_id, generated_by FROM social.scene_stream_access WHERE place_id = $1 AND active",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, (scene.room.clone(), address_of(KEY)));

    // The same place again: the same key, no new ingress.
    let (status, second) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(second["streamingKey"], key);
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 1);

    // An expired, idle key is replaced by a new four-day one.
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = timezone('UTC', now()) - interval '1 minute' WHERE place_id = $1 AND active")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, renewed) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_ne!(renewed["streamingKey"], key);
    assert_eq!(renewed["expiresInDays"], 4);
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 2);

    // A live broadcast is not interrupted by a renewal.
    let ingress_id: String = sqlx::query_scalar("UPDATE social.scene_stream_access SET streaming = true, expiration_time = timezone('UTC', now()) - interval '1 minute' WHERE place_id = $1 AND active RETURNING ingress_id")
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    h.livekit
        .ingress_status
        .lock()
        .insert(ingress_id, "ENDPOINT_PUBLISHING".into());
    let (status, body) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error": crate::gatekeeper::streaming::RENEWAL_CONFLICT_MSG})
    );
}

#[tokio::test]
async fn a_stale_streaming_flag_does_not_block_a_new_stream_link() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, Some("Cast Plaza")).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let path = "/cast/generate-stream-link";
    let (status, first) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    // The credential is past its expiry and still says it streams: the
    // ingress_ended webhook was lost.
    let ingress_id: String = sqlx::query_scalar(
        "UPDATE social.scene_stream_access SET streaming = true, streaming_start_time = timezone('UTC', now()), expiration_time = created_at \
         WHERE place_id = $1 AND active RETURNING ingress_id",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let conflict = json!({"error": crate::gatekeeper::streaming::RENEWAL_CONFLICT_MSG});

    // LiveKit unreachable: the flag is kept and the renewal refused.
    h.livekit.fail_list_ingress.store(true, Ordering::SeqCst);
    let (status, body) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!((status, &body), (StatusCode::CONFLICT, &conflict));
    h.livekit.fail_list_ingress.store(false, Ordering::SeqCst);

    // The ingress really publishes: still refused.
    for live in ["ENDPOINT_PUBLISHING", "ENDPOINT_BUFFERING"] {
        h.livekit
            .ingress_status
            .lock()
            .insert(ingress_id.clone(), live.into());
        let (status, body) = h
            .signed(KEY, "GET", path, &scene_metadata(&scene), None)
            .await;
        assert_eq!((status, &body), (StatusCode::CONFLICT, &conflict), "{live}");
    }
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 1);

    // LiveKit no longer knows the ingress: the flag is stale, the credential replaced.
    h.livekit.ingress_status.lock().remove(&ingress_id);
    let (status, renewed) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_ne!(renewed["streamingKey"], first["streamingKey"]);
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 2);
    let old: (bool, bool) = sqlx::query_as(
        "SELECT active, streaming FROM social.scene_stream_access WHERE ingress_id = $1",
    )
    .bind(&ingress_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(old, (false, false));
    let current: String = sqlx::query_scalar(
        "SELECT room_id FROM social.scene_stream_access WHERE place_id = $1 AND active",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(current, scene.room);
}

#[tokio::test]
async fn a_world_scene_admin_gets_a_link_watchers_open_by_world_name() {
    let Some(pool) = scratch().await else { return };
    let world = WorldName::parse(&format!("castworld{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let scene_id = format!("bafkreiworld{}", tag());
    let room = resolved_room(RealmId::World(world.clone()), &scene_id, "3,4");
    let place_id = format!("cast-world-{}", tag());
    seed_place(
        &pool,
        &place_id,
        json!({"world": true, "world_name": world.display(), "positions": ["3,4"]}),
        "3,4",
    )
    .await;
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_id,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    let (status, body) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["watcherLink"],
        format!("https://cast.example/w/{}", world.display())
    );
    // The key is the scene's, stored under its place; untitled, the place id names it.
    let scene_place = room.deployment.as_ref().unwrap().place_key();
    assert_eq!(body["placeId"], scene_place.as_str());
    assert_eq!(body["placeName"], scene_place.as_str());
    let stored: String = sqlx::query_scalar(
        "SELECT room_id FROM social.scene_stream_access WHERE place_id = $1 AND active",
    )
    .bind(&scene_place)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, room.room);
    let (status, body) = h
        .signed(
            &random_key(),
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(json!({"location": world.display(), "identity": "viewer", "parcel": "3,4"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["roomId"], room.room);
    // The world authorization proof a scene join carries, for this watcher and
    // room: the world access sweep keeps it past any earlier access edit.
    let claims = claims(&body["token"]);
    let proof = claims["attributes"]["dcl.worldAuthorization"]
        .as_str()
        .expect("a world watcher's token carries the authorization proof");
    let authorized_after = |cutoff: chrono::NaiveDateTime| {
        crate::gatekeeper::admission::world_mint::authorized_after(
            &h.state.livekit.api_secret,
            &world,
            body["identity"].as_str().unwrap(),
            &room.room,
            Some(proof),
            cutoff,
        )
    };
    let now = chrono::Utc::now().naive_utc();
    assert!(authorized_after(now - chrono::Duration::hours(1)));
    assert!(!authorized_after(now + chrono::Duration::hours(1)));
}

#[tokio::test]
async fn stream_links_are_refused_to_non_admins_and_platform_banned_callers() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let path = "/cast/generate-stream-link";
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::refused("not an admin"),
        None,
    )
    .await;
    let (status, body) = h
        .signed(OUTSIDER_KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error": "Only scene administrators can generate stream links"})
    );
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 0);

    // The ban is checked first, so the refusal says nothing about admin status.
    let banned = harness(
        pool.clone(),
        Some(room),
        PermissionDecision::Allowed,
        Some(StubBanStatus(Ok(Some(Ban::Platform)))),
    )
    .await;
    let (status, body) = banned
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body,
        json!({"error": "Access denied, platform-banned user"})
    );
    assert_eq!(banned.livekit.ingresses.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_streaming_key_admits_a_streamer_who_becomes_a_presenter() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "happy-fox"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["url"], "wss://livekit.local");
    assert_eq!(body["roomId"], scene.room);
    let identity = body["identity"].as_str().unwrap();
    assert!(
        identity.starts_with(&format!("stream:{}:", scene.place_id)),
        "{identity}"
    );
    assert!(is_valid_presenter_identity(identity));
    let claims = claims(&body["token"]);
    assert_eq!(claims["sub"], identity);
    assert_eq!(claims["name"], "happy-fox");
    assert_eq!(
        claims["metadata"],
        r#"{"role":"streamer","displayName":"happy-fox"}"#
    );
    assert_eq!(claims["video"]["room"], scene.room);
    assert_eq!(claims["video"]["canPublish"], true);
    assert_eq!(claims["video"]["canSubscribe"], true);
    assert!(
        claims["video"].get("canPublishSources").is_none(),
        "a streamer publishes every source"
    );
    // The room is created and the streamer listed as a presenter.
    assert_eq!(
        h.livekit.metadata(&scene.room)["presenters"],
        json!([identity])
    );

    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": "invalid-token", "identity": "happy-fox"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "Invalid or expired streaming token"}));
    let expired = seed_access(
        &pool,
        &format!("cast-expired-{}", tag()),
        Some(&scene.room),
        -chrono::Duration::seconds(1),
    )
    .await;
    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": expired, "identity": "test-user"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "Streaming token has expired"}));
}

#[tokio::test]
async fn a_streaming_key_admits_the_presentation_bot() {
    let Some(pool) = scratch().await else { return };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let scene = genesis_scene();
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": key}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["roomId", "token", "url"]
    );
    assert_eq!(body["roomId"], scene.room);
    let claims = claims(&body["token"]);
    assert!(
        claims["sub"]
            .as_str()
            .unwrap()
            .starts_with(&format!("presentation-bot:{}:", scene.room))
    );
    assert_eq!(claims["metadata"], r#"{"role":"presentation"}"#);
    assert!(claims.get("name").is_none());
    assert_eq!(claims["video"]["canUpdateOwnMetadata"], true);
    assert_eq!(claims["video"]["canPublish"], true);
    assert!(claims["video"].get("canPublishSources").is_none());

    let (status, _) = h
        .post(
            "/cast/presentation-bot-token",
            json!({"streamingKey": "nobody-generated-this"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let expired = seed_access(
        &pool,
        &format!("cast-expired-{}", tag()),
        Some(&scene.room),
        -chrono::Duration::seconds(1),
    )
    .await;
    let (status, body) = h
        .post(
            "/cast/presentation-bot-token",
            json!({"streamingKey": expired}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "Streaming token has expired"}));
}

#[tokio::test]
async fn a_viewer_watches_a_parcel_or_world_stream_unless_banned() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, Some("Cast Plaza")).await;
    let world = WorldName::parse(&format!("cast{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let world_scene = format!("bafkreiworld{}", tag());
    let world_room = resolved_room(RealmId::World(world.clone()), &world_scene, "0,0");
    let world_place = format!("cast-world-{}", tag());
    seed_place(
        &pool,
        &world_place,
        json!({"world": true, "world_name": world.display(), "positions": ["0,0"]}),
        "0,0",
    )
    .await;
    let genesis_room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness_tuned(
        pool.clone(),
        None,
        StubPolicy {
            admin: PermissionDecision::Allowed,
            ..Default::default()
        },
        None,
        |state| {
            state.scenes = Arc::new(TwoScenes {
                genesis: genesis_room,
                world: world_room.clone(),
            })
        },
    )
    .await;
    let watch = |location: String| json!({"location": location, "identity": "Viewer #1"});
    let key = random_key();
    let viewer = Address::parse(&address_of(&key)).unwrap();

    // No stream yet.
    let (status, body) = h
        .signed(
            &key,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch(scene.parcel.clone())),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": format!("No active stream found for {}", scene.parcel)})
    );

    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(
            &key,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch(scene.parcel.clone())),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["roomId"], scene.room);
    assert_eq!(body["placeName"], "Cast Plaza");
    let identity = body["identity"].as_str().unwrap();
    assert!(identity.starts_with(&format!("watch:{}:", scene.room)));
    let claims = claims(&body["token"]);
    assert_eq!(claims["sub"], identity);
    assert_eq!(claims["name"], "Viewer #1");
    // The viewer's wallet rides in a signed attribute, for the ban sweeps.
    assert_eq!(claims["attributes"]["dcl.castWatcher"], address_of(&key));
    assert_eq!(
        claims["metadata"],
        // JSON.stringify's insertion order.
        format!(
            r#"{{"role":"watcher","displayName":"Viewer #1","roomId":"{}"}}"#,
            scene.room
        )
    );
    assert_eq!(claims["video"]["canPublish"], false);
    assert_eq!(claims["video"]["canSubscribe"], true);
    assert_eq!(claims["video"]["canUpdateOwnMetadata"], false);
    assert_eq!(claims["video"]["canPublishSources"], json!(["microphone"]));

    // A world by name; a place without a title answers the world name.
    seed_access(
        &pool,
        &world_place,
        Some(&world_room.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(
            &key,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch(world.display().to_uppercase())),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["roomId"], world_room.room);
    assert_eq!(body["placeName"], world.display());

    // Banned from the scene the stream runs in, on its place.
    h.state
        .moderation
        .scene_ban(&scene.parcel, &viewer, &wallet(), &[], "Scene", None)
        .await
        .unwrap();
    let (status, body) = h
        .signed(
            &key,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch(scene.parcel.clone())),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({"error": "You are banned from this scene"}));

    // An unknown parcel and an unknown world.
    for location in [unique_parcel(), format!("nobody{}.dcl.eth", tag())] {
        let (status, _) = h
            .signed(
                &key,
                "POST",
                "/cast/watcher-token",
                &viewer_metadata(),
                Some(watch(location.clone())),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{location}");
    }
}

/// The harness resolver ([`StubScenes`]) with a world of `count` scenes.
struct CountedScenes {
    inner: StubScenes,
    count: usize,
}

#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for CountedScenes {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        self.inner.classify_room(room).await
    }
    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<ResolvedRoom, crate::rooms::ResolveError> {
        self.inner.resolve(request).await
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        self.inner.world_scene(world, scene).await
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        self.inner.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        _world: &WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(self.count)
    }
}

/// A world location names one scene: the one on the body's parcel, or the
/// world's only scene; a multi-scene world needs the parcel (upstream's
/// `fetchWorldSceneId`), and its stream link carries it, unless one scene
/// room alone has a key (an older `/w/<world>` link). A parcel with no
/// scene and a world lobby name none. The watcher reads that scene's key.
#[tokio::test]
async fn a_multi_scene_world_needs_the_parcel_to_watch_a_scene() {
    let Some(pool) = scratch().await else { return };
    let world = WorldName::parse(&format!("castmulti{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    seed_world_place(&pool, &format!("castmulti-place-{}", tag()), &world).await;
    let scene_id = format!("bafkreimulti{}", tag());
    let room = resolved_room(RealmId::World(world.clone()), &scene_id, "3,4");
    let lobby = ResolvedRoom {
        realm: RealmId::World(world.clone()),
        scene_id: None,
        deployment: None,
        room: crate::rooms::worlds_service_world_room(&world),
    };
    let watch = |parcel: Option<&str>| {
        let mut body = json!({"location": world.display(), "identity": "Viewer"});
        if let Some(parcel) = parcel {
            body["parcel"] = json!(parcel);
        }
        body
    };
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_id,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    let viewer = random_key();
    for (count, resolved) in [(1, &room), (2, &room), (1, &lobby)] {
        let scenes = CountedScenes {
            inner: StubScenes {
                room: Ok(resolved.clone()),
                scene: Ok(None),
            },
            count,
        };
        let h = harness_tuned(
            pool.clone(),
            None,
            StubPolicy {
                admin: PermissionDecision::Allowed,
                ..Default::default()
            },
            None,
            |state| state.scenes = Arc::new(scenes),
        )
        .await;
        let watcher = |parcel: Option<&'static str>| {
            let body = watch(parcel);
            let h = &h;
            let viewer = &viewer;
            async move {
                h.signed(
                    viewer,
                    "POST",
                    "/cast/watcher-token",
                    &viewer_metadata(),
                    Some(body),
                )
                .await
            }
        };
        if resolved.deployment.is_none() {
            let (status, body) = watcher(None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "a lobby is no scene: {body}");
            continue;
        }
        let (status, body) = h
            .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let link = match count {
            1 => format!("https://cast.example/w/{}", world.display()),
            _ => format!("https://cast.example/w/{}/parcel/3,4", world.display()),
        };
        assert_eq!(body["watcherLink"], link);
        let (status, body) = watcher(None).await;
        match count {
            1 => {
                assert_eq!(status, StatusCode::OK, "the world's only scene: {body}");
                assert_eq!(body["roomId"], room.room);
            }
            _ => {
                // An old `/w/<world>` link reads the world's only keyed room.
                assert_eq!(status, StatusCode::OK, "the only keyed room: {body}");
                assert_eq!(body["roomId"], room.room);
                // With a second keyed scene room, the parcel decides.
                let other = crate::rooms::worlds_service_scene_room(
                    &world,
                    &crate::world_identity::SceneId::parse(&format!("bafkreiother{}", tag()))
                        .unwrap(),
                );
                let place = format!("castmulti-other-{}", tag());
                seed_access(&pool, &place, Some(&other), chrono::Duration::days(1)).await;
                let (status, body) = watcher(None).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(
                    body["error"],
                    format!(
                        "A parcel is required to resolve a scene in multi-scene world {}",
                        world.display()
                    )
                );
                sqlx::query(
                    "UPDATE social.scene_stream_access SET active = false WHERE place_id = $1",
                )
                .bind(&place)
                .execute(&pool)
                .await
                .unwrap();
            }
        }
        let (status, body) = watcher(Some("3,4")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["roomId"], room.room);
        let (status, body) = watcher(Some("9,9")).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "no scene on the parcel: {body}"
        );
    }
}

/// The harness resolver ([`StubScenes`], scene A) with a second scene B of
/// the same world: B's room and B's parcels resolve to B. With `b_unreadable`,
/// B's room answers a store error.
struct SceneAandB {
    a: StubScenes,
    b: ResolvedRoom,
    b_unreadable: bool,
}

#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for SceneAandB {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        self.a.classify_room(room).await
    }
    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<ResolvedRoom, crate::rooms::ResolveError> {
        use crate::rooms::RoomRequest;
        match &request {
            RoomRequest::NamedWorldScene { room } if *room == self.b.room => {
                if self.b_unreadable {
                    return Err(crate::rooms::ResolveError::Db(sqlx::Error::PoolTimedOut));
                }
                return Ok(self.b.clone());
            }
            RoomRequest::Parcel { realm, parcel }
                if **realm == self.b.realm
                    && self
                        .b
                        .deployment
                        .as_ref()
                        .is_some_and(|d| d.parcels.contains(parcel)) =>
            {
                return Ok(self.b.clone());
            }
            _ => {}
        }
        self.a.resolve(request).await
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        self.a.world_scene(world, scene).await
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, crate::rooms::ResolveError> {
        self.a.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        self.a.world_scene_count(world).await
    }
}

/// Scene A of a two-scene world, a harness whose resolver knows scene B too,
/// A's signed metadata, and both places.
async fn two_scene_world(
    pool: &PgPool,
    b_unreadable: bool,
    bans: Option<StubBanStatus>,
) -> (Harness, ResolvedRoom, ResolvedRoom, Value) {
    two_scene_world_with(pool, b_unreadable, bans, false).await
}

/// [`two_scene_world`]; with `b_retired`, B is a scene retired within the
/// eviction window: its room resolves, with no identity.
async fn two_scene_world_with(
    pool: &PgPool,
    b_unreadable: bool,
    bans: Option<StubBanStatus>,
    b_retired: bool,
) -> (Harness, ResolvedRoom, ResolvedRoom, Value) {
    let world = WorldName::parse(&format!("casttwo{}.dcl.eth", tag())).unwrap();
    seed_world(pool, &world).await;
    seed_world_place(pool, &format!("casttwo-place-{}", tag()), &world).await;
    let scene_a = format!("bafkreia{}", tag());
    let a = resolved_room(RealmId::World(world.clone()), &scene_a, "3,4");
    let mut b = resolved_room(
        RealmId::World(world.clone()),
        &format!("bafkreib{}", tag()),
        "9,9",
    );
    if b_retired && let Some(deployment) = b.deployment.as_mut() {
        deployment.namespace = None;
    }
    let scenes = SceneAandB {
        a: StubScenes {
            room: Ok(a.clone()),
            scene: Ok(None),
        },
        b: b.clone(),
        b_unreadable,
    };
    let h = harness_tuned(
        pool.clone(),
        None,
        StubPolicy {
            admin: PermissionDecision::Allowed,
            ..Default::default()
        },
        bans,
        |state| state.scenes = Arc::new(scenes),
    )
    .await;
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_a,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    (h, a, b, metadata)
}

fn place_of(room: &ResolvedRoom) -> String {
    room.deployment.as_ref().unwrap().place_key()
}

/// A key under scene A's place that streams into another scene's room is
/// revoked while idle by the flag, but not while LiveKit says its ingress is
/// publishing (a lost `ingress_started`): A's stream link answers 409, mints
/// nothing and raises the flag.
#[tokio::test]
async fn a_held_key_with_a_lost_start_is_kept_and_raised() {
    let Some(pool) = scratch().await else { return };
    let (h, a, b, metadata) = two_scene_world(&pool, false, None).await;
    seed_access(
        &pool,
        &place_of(&b),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    let held = seed_access(
        &pool,
        &place_of(&a),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    let ingress: String = sqlx::query_scalar(
        "SELECT ingress_id FROM social.scene_stream_access WHERE streaming_key = $1",
    )
    .bind(&held)
    .fetch_one(&pool)
    .await
    .unwrap();
    h.livekit
        .ingress_status
        .lock()
        .insert(ingress, "ENDPOINT_PUBLISHING".into());
    let (status, body) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(key_is_active(&pool, &held).await, "the live key stays");
    let streaming: bool = sqlx::query_scalar(
        "SELECT streaming FROM social.scene_stream_access WHERE streaming_key = $1",
    )
    .bind(&held)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(streaming, "the lost start is raised");
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 0);
}

/// A key under scene A's place that streams into the room of a scene
/// retired within the eviction window is revoked, never moved under the
/// retired scene's entity id, which no verb reaches.
#[tokio::test]
async fn a_held_key_of_a_retired_scene_is_revoked_not_moved() {
    let Some(pool) = scratch().await else { return };
    let (h, a, b, metadata) = two_scene_world_with(&pool, false, None, true).await;
    let held = seed_access(
        &pool,
        &place_of(&a),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    stream_link(&h, KEY, &metadata).await;
    assert!(!key_is_active(&pool, &held).await, "revoked");
    let place: String = sqlx::query_scalar(
        "SELECT place_id FROM social.scene_stream_access WHERE streaming_key = $1",
    )
    .bind(&held)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(place, place_of(&a), "not moved");
}

/// A world with no catalogue place (blocked or removed) mints, resets and
/// presents nothing; its scene's key can still be revoked.
#[tokio::test]
async fn an_unlisted_world_mints_nothing_and_still_revokes() {
    let Some(pool) = scratch().await else { return };
    let world = WorldName::parse(&format!("castblocked{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let scene_id = format!("bafkreiblocked{}", tag());
    let room = resolved_room(RealmId::World(world.clone()), &scene_id, "3,4");
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let held = seed_access(
        &pool,
        &place_of(&room),
        Some(&room.room),
        chrono::Duration::days(1),
    )
    .await;
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_id,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    for (method, path) in [
        ("GET", "/cast/generate-stream-link"),
        ("POST", "/scene-stream-access"),
        ("PUT", "/scene-stream-access"),
    ] {
        let (status, body) = h.signed(KEY, method, path, &metadata, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {body}");
    }
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 0);
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "presenters: {body}");
    assert_eq!(
        body["error"],
        format!("No place found with id {}", place_of(&room))
    );
    // Once listed, the same scene presents.
    seed_world_place(&pool, &format!("castblocked-place-{}", tag()), &world).await;
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "listed: {body}");
    // Disabled by a moderator: unlisted. By its owner's opt-out: still listed.
    for (reason, expected) in [
        ("moderation", StatusCode::NOT_FOUND),
        ("opt_out", StatusCode::OK),
    ] {
        sqlx::query("UPDATE explore.place SET disabled = true, raw = raw || jsonb_build_object('disabled_reason', $2::text) WHERE world AND lower(world_name) = $1")
            .bind(world.key())
            .bind(reason)
            .execute(&pool)
            .await
            .unwrap();
        let (status, body) = h
            .signed(KEY, "GET", "/cast/presenters", &metadata, None)
            .await;
        assert_eq!(status, expected, "{reason}: {body}");
    }
    sqlx::query("DELETE FROM explore.place WHERE world AND lower(world_name) = $1")
        .bind(world.key())
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert!(!key_is_active(&pool, &held).await);
}

/// A key under scene A's place that streams into scene B's room, while B
/// has a key of its own, cannot move to B: A's stream link revokes it while
/// idle and mints one ingress; while it is live, A's stream link and reset
/// answer 409 and mint nothing.
#[tokio::test]
async fn a_held_key_that_cannot_move_is_revoked_while_idle_and_kept_while_live() {
    let Some(pool) = scratch().await else { return };
    let (h, a, b, metadata) = two_scene_world(&pool, false, None).await;
    let b_own = seed_access(
        &pool,
        &place_of(&b),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    let held = seed_access(
        &pool,
        &place_of(&a),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    sqlx::query("UPDATE social.scene_stream_access SET streaming = true WHERE streaming_key = $1")
        .bind(&held)
        .execute(&pool)
        .await
        .unwrap();
    for (method, path) in [
        ("GET", "/cast/generate-stream-link"),
        ("PUT", "/scene-stream-access"),
    ] {
        let (status, body) = h.signed(KEY, method, path, &metadata, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{method} {path}: {body}");
    }
    assert_eq!(
        h.livekit.ingresses.load(Ordering::SeqCst),
        0,
        "nothing minted"
    );
    assert!(key_is_active(&pool, &held).await, "a live key stays");
    sqlx::query("UPDATE social.scene_stream_access SET streaming = false WHERE streaming_key = $1")
        .bind(&held)
        .execute(&pool)
        .await
        .unwrap();
    let minted = stream_link(&h, KEY, &metadata).await;
    assert!(
        !key_is_active(&pool, &held).await,
        "the idle key is revoked"
    );
    assert!(key_is_active(&pool, &b_own).await, "B's own key stays");
    assert_eq!(
        h.livekit.ingresses.load(Ordering::SeqCst),
        1,
        "one ingress minted"
    );
    let place: String = sqlx::query_scalar(
        "SELECT place_id FROM social.scene_stream_access WHERE streaming_key = $1 AND active",
    )
    .bind(&minted)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(place, place_of(&a));
}

/// A held key with no room (and so no scene to move to) is revoked; a held
/// key whose room's scene cannot be read keeps everything and the reset
/// answers 503, not 500.
#[tokio::test]
async fn a_held_key_with_no_room_is_revoked_and_an_unreadable_scene_answers_503() {
    let Some(pool) = scratch().await else { return };
    let (h, a, _, metadata) = two_scene_world(&pool, false, None).await;
    let roomless = seed_access(&pool, &place_of(&a), None, chrono::Duration::days(1)).await;
    let minted = stream_link(&h, KEY, &metadata).await;
    assert!(!key_is_active(&pool, &roomless).await, "revoked");
    assert!(key_is_active(&pool, &minted).await);

    let (h, a, b, metadata) = two_scene_world(&pool, true, None).await;
    seed_access(
        &pool,
        &place_of(&a),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(KEY, "PUT", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 0);
}

/// A revocation answers 204 only for a key of its own scene that the
/// request's recheck ended: a key under the scene's place that streams into
/// another scene's room, revoked by that recheck, leaves the answer 404.
#[tokio::test]
async fn a_revocation_answers_404_when_its_recheck_ended_another_scenes_key() {
    let Some(pool) = scratch().await else { return };
    // Every wallet is banned, so the recheck revokes each key it reads.
    let bans = Some(StubBanStatus(Ok(Some(Ban::Platform))));
    let (h, a, b, metadata) = two_scene_world(&pool, false, bans).await;
    let held = seed_access(
        &pool,
        &place_of(&a),
        Some(&b.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!key_is_active(&pool, &held).await, "the recheck revoked it");
    let own = seed_access(
        &pool,
        &place_of(&a),
        Some(&a.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "its own key: {body}");
    assert!(!key_is_active(&pool, &own).await);
}

/// A key stored under the world's catalogue place before keys were per
/// scene is the key of the scene whose room it streams into: a stream link
/// reuses it while it holds, and replaces it under the scene's place once it
/// has expired.
#[tokio::test]
async fn a_stream_link_reuses_then_replaces_a_world_key_minted_before_per_scene_keys() {
    let Some(pool) = scratch().await else { return };
    let world = WorldName::parse(&format!("castlegacy{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let scene_id = format!("bafkreilegacy{}", tag());
    let room = resolved_room(RealmId::World(world.clone()), &scene_id, "3,4");
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let catalogue = format!("cast-legacy-{}", tag());
    seed_world_place(&pool, &catalogue, &world).await;
    let legacy = seed_access(
        &pool,
        &catalogue,
        Some(&room.room),
        chrono::Duration::days(1),
    )
    .await;
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_id,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    assert_eq!(stream_link(&h, KEY, &metadata).await, legacy, "reused");
    assert!(key_is_active(&pool, &legacy).await);
    sqlx::query(
        "UPDATE social.scene_stream_access SET expiration_time = timezone('UTC', now()) - interval '1 minute' \
         WHERE streaming_key = $1",
    )
    .bind(&legacy)
    .execute(&pool)
    .await
    .unwrap();
    let replacement = stream_link(&h, KEY, &metadata).await;
    assert_ne!(replacement, legacy);
    assert!(
        !key_is_active(&pool, &legacy).await,
        "the expired key is replaced"
    );
    let place: String = sqlx::query_scalar(
        "SELECT place_id FROM social.scene_stream_access WHERE streaming_key = $1 AND active",
    )
    .bind(&replacement)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        place,
        room.deployment.as_ref().unwrap().place_key(),
        "under the scene's place"
    );
}

#[tokio::test]
async fn an_expired_stream_asks_the_viewer_for_a_new_link() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        -chrono::Duration::seconds(1),
    )
    .await;
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let (status, body) = h
        .signed(
            &random_key(),
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(json!({"location": scene.parcel, "identity": "late"})),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body,
        json!({"error": "Stream access has expired. Please generate a new stream link."})
    );
}

#[tokio::test]
async fn platform_bans_refuse_watchers_by_wallet_or_recorded_device() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let body = json!({"location": scene.parcel, "identity": "viewer"});
    let refused = json!({"error": "Access denied, platform-banned user"});

    // The wallet's own ban, before the location is even resolved.
    let banned = harness(
        pool.clone(),
        None,
        PermissionDecision::Allowed,
        Some(StubBanStatus(Ok(Some(Ban::Platform)))),
    )
    .await;
    for location in [scene.parcel.clone(), format!("nowhere{}.dcl.eth", tag())] {
        let (status, value) = banned
            .signed(
                &random_key(),
                "POST",
                "/cast/watcher-token",
                &viewer_metadata(),
                Some(json!({"location": location, "identity": "viewer"})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(value, refused);
    }

    // Another wallet's ban on the device this wallet last connected from.
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let key = random_key();
    let viewer = Address::parse(&address_of(&key)).unwrap();
    let device = format!("cast-device-{}", tag());
    h.state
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
    h.state
        .moderation
        .upsert_connection(UpsertPlayerConnection {
            address: viewer.clone(),
            ip_address: None,
            device_id: Some(device),
        })
        .await
        .unwrap();
    let (status, value) = h
        .signed(
            &key,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(value, refused);
    // A clean wallet is served.
    let (status, value) = h
        .signed(
            &random_key(),
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{value}");
}

#[tokio::test]
async fn scene_admins_list_promote_and_demote_presenters() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let metadata = scene_metadata(&scene);

    // No stream in the scene's room yet.
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": format!("No active stream found for {}", scene.room)})
    );

    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"presenters": []}));

    let wallet_identity = "0x1234567890abcdef1234567890abcdef12345678";
    let streamer = format!("stream:{}:{}", scene.place_id, Uuid::new_v4());
    h.livekit
        .set_metadata(&scene.room, json!({"sceneAdmins": ["0xadmin"]}));
    for identity in [wallet_identity, streamer.as_str()] {
        let path = format!("/cast/presenters/{identity}");
        let (status, body) = h.signed(KEY, "PUT", &path, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "{identity}: {body}");
        assert_eq!(
            body,
            json!({"message": "Participant promoted to presenter"})
        );
    }
    // Idempotent, and the other metadata survives.
    let (status, _) = h
        .signed(
            KEY,
            "PUT",
            &format!("/cast/presenters/{wallet_identity}"),
            &metadata,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        h.livekit.metadata(&scene.room),
        json!({"sceneAdmins": [PROJECTION_OWNER], "bannedAddresses": [], "presenters": [wallet_identity, streamer]})
    );
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"presenters": [wallet_identity, streamer]}));

    let (status, body) = h
        .signed(
            KEY,
            "DELETE",
            &format!("/cast/presenters/{wallet_identity}"),
            &metadata,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"message": "Participant demoted from presenter"})
    );
    assert_eq!(
        h.livekit.metadata(&scene.room)["presenters"],
        json!([streamer])
    );

    // Watcher and bot identities, and anything else, are not presenters.
    for identity in [
        format!("watch:{}:{}", scene.room, Uuid::new_v4()),
        format!("presentation-bot:{}:{}", scene.room, Uuid::new_v4()),
        "invalid-identity".to_owned(),
    ] {
        for method in ["PUT", "DELETE"] {
            let (status, body) = h
                .signed(
                    KEY,
                    method,
                    &format!("/cast/presenters/{identity}"),
                    &metadata,
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {identity}");
            assert_eq!(
                body,
                json!({"error": "participantIdentity must be a valid Ethereum address or streamer identity"})
            );
        }
    }

    // A caller who is not an owner or admin of the stored place.
    let outsider = harness(
        pool.clone(),
        Some(room),
        PermissionDecision::refused("not an admin"),
        None,
    )
    .await;
    for (method, path) in [
        ("GET", "/cast/presenters".to_owned()),
        ("PUT", format!("/cast/presenters/{wallet_identity}")),
        ("DELETE", format!("/cast/presenters/{wallet_identity}")),
    ] {
        let (status, body) = outsider
            .signed(OUTSIDER_KEY, method, &path, &metadata, None)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(
            body,
            json!({"error": "Only scene administrators can manage presenters"})
        );
    }

    // The stored place vanished from the catalogue.
    sqlx::query("DELETE FROM explore.place WHERE id = $1")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = h
        .signed(KEY, "GET", "/cast/presenters", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": format!("No place found with id {}", scene.place_id)})
    );
}

/// A world's access policy holds for watchers as for every other join of its
/// scene room: a wallet the world does not admit gets no watcher token.
#[tokio::test]
async fn a_private_worlds_cast_refuses_watchers_the_world_does_not_admit() {
    let Some(pool) = scratch().await else { return };
    let world = WorldName::parse(&format!("castprivate{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let scene_id = format!("bafkreiprivate{}", tag());
    let room = resolved_room(RealmId::World(world.clone()), &scene_id, "1,1");
    let place_id = format!("cast-private-{}", tag());
    seed_place(
        &pool,
        &place_id,
        json!({"world": true, "world_name": world.display(), "positions": ["1,1"]}),
        "1,1",
    )
    .await;
    seed_access(
        &pool,
        &place_id,
        Some(&room.room),
        chrono::Duration::days(1),
    )
    .await;
    let body = json!({"location": world.display(), "identity": "viewer"});

    let closed = harness_with(
        pool.clone(),
        Some(room.clone()),
        StubPolicy {
            access: Ok(crate::access::Access::NotAllowed),
            ..Default::default()
        },
        None,
    )
    .await;
    let (status, refused) = closed
        .signed(
            &random_key(),
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    assert_eq!(
        refused,
        json!({"error": crate::gatekeeper::streaming::cast::WORLD_ACCESS_DENIED_MSG})
    );

    let open = harness_with(
        pool.clone(),
        Some(room.clone()),
        StubPolicy::default(),
        None,
    )
    .await;
    let (status, admitted) = open
        .signed(
            &random_key(),
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{admitted}");
    assert_eq!(admitted["roomId"], room.room);
}

/// A revoked or replaced streaming key stops the WebRTC publishers it admitted,
/// not just its RTMP ingress, and their ids leave `presenters`; a replacement's
/// own publishers (joined after it was created) and everyone else stay.
#[tokio::test]
async fn revoking_a_key_removes_the_cast_publishers_it_admitted() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    // The LAND owner, whom the revocation notifies.
    let owner: crate::access::LandOperators =
        serde_json::from_value(json!({"owner": address_of(KEY)})).unwrap();
    let h = harness_with(
        pool.clone(),
        Some(room),
        StubPolicy {
            admin: PermissionDecision::Allowed,
            land: Ok(Some(Arc::new(Some(owner)))),
            ..Default::default()
        },
        None,
    )
    .await;
    let metadata = scene_metadata(&scene);
    let (status, body) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let key = body["streamingKey"].as_str().unwrap().to_owned();
    let (status, streamer) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{streamer}");
    let streamer_id = streamer["identity"].as_str().unwrap().to_owned();
    // The identity names the credential that minted it.
    let current: Uuid = sqlx::query_scalar(
        "SELECT id FROM social.scene_stream_access WHERE streaming_key = $1 AND active",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        streamer_id.starts_with(&format!("stream:{}:{current}:", scene.place_id)),
        "{streamer_id}"
    );
    let (status, bot_body) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": key}))
        .await;
    assert_eq!(status, StatusCode::OK, "{bot_body}");
    // The bot identity is not returned; mint one as the route does.
    let bot = format!(
        "presentation-bot:{}:{current}:{}",
        scene.room,
        Uuid::new_v4()
    );
    // Minted before identities carried the credential.
    let untagged = format!("stream:{}:{}", scene.place_id, Uuid::new_v4());
    let visitor = address_of(OUTSIDER_KEY);
    // A replacement credential: its publishers stay, whenever they joined,
    // and a token of the old key that connects late still goes.
    let replacement = Uuid::new_v4();
    let fresh = format!("stream:{}:{replacement}:{}", scene.place_id, Uuid::new_v4());
    let pending = format!("stream:{}:{replacement}:{}", scene.place_id, Uuid::new_v4());
    let early = chrono::Utc::now().timestamp() - 3600;
    let late = chrono::Utc::now().timestamp() + 3600;
    for (id, at) in [
        (fresh.as_str(), early),
        (streamer_id.as_str(), late),
        (bot.as_str(), late),
        (untagged.as_str(), early),
        (visitor.as_str(), early),
    ] {
        h.livekit.join(&scene.room, id, at);
    }
    for identity in [&untagged, &visitor] {
        crate::gatekeeper::room_metadata::edit(&h.state, &scene.room, identity, true)
            .await
            .unwrap();
    }

    // Existing authority from another credential is deliberately retained here:
    // exact cleanup must not erase unrelated facts, even if that credential is
    // not the active one. A new manual grant would correctly refuse this ID.
    sqlx::query("INSERT INTO social.room_presenters(room_name,room_sid,identity,enabled) SELECT room_name,room_sid,$2,true FROM social.room_metadata_projection WHERE room_name=$1")
        .bind(&scene.room).bind(&pending).execute(&pool).await.unwrap();

    crate::gatekeeper::streaming::cast::evict_revoked_publishers(&h.state, &scene.room, current)
        .await
        .unwrap();
    let mut connected = h.livekit.connected(&scene.room);
    connected.sort();
    let mut expected = vec![fresh.clone(), visitor.clone()];
    expected.sort();
    assert_eq!(connected, expected);
    assert_eq!(
        h.livekit.metadata(&scene.room)["presenters"],
        json!([visitor, pending])
    );

    // While the key is active, its publisher joins; once revoked, a late
    // join with its still-valid token is removed by the join guard.
    h.livekit.join(&scene.room, &streamer_id, late);
    assert!(
        !crate::gatekeeper::streaming::cast::refuse_revoked_publisher(
            &h.state,
            &scene.room,
            &streamer_id
        )
        .await
        .unwrap()
    );
    assert!(h.livekit.connected(&scene.room).contains(&streamer_id));
    assert!(
        crate::gatekeeper::streaming::cast::refuse_revoked_publisher(&h.state, &scene.room, &fresh)
            .await
            .unwrap(),
        "a publisher of a credential that is not the room's active one"
    );
    // The Cast presenter asks the same question before a new presentation
    // replaces the room's running one.
    let rooms: &dyn crate::cast_presenter::bot::Rooms = &*h.state;
    assert!(
        rooms
            .holds_credential(&scene.room, &streamer_id)
            .await
            .unwrap()
    );
    assert!(!rooms.holds_credential(&scene.room, &fresh).await.unwrap());

    // Revoked through the route, with no successor: the durable cleanup
    // removes every publisher it admitted, and the key admits no one.
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    settled(&pool, &scene.room).await;
    assert_eq!(h.livekit.connected(&scene.room), vec![visitor]);
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    let (status, _) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// A room-service failure while evicting the WebRTC publishers never holds
/// back the RTMP revocation: the ingress is deleted first, the route answers
/// once the revocation is stored, and the eviction is retried on its own.
#[tokio::test]
async fn an_eviction_failure_still_revokes_the_ingress() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let metadata = scene_metadata(&scene);
    let (status, link) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{link}");
    let key = link["streamingKey"].as_str().unwrap().to_owned();
    let (status, streamer) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{streamer}");
    let streamer_id = streamer["identity"].as_str().unwrap().to_owned();
    h.livekit
        .join(&scene.room, &streamer_id, chrono::Utc::now().timestamp());

    h.livekit.fail_participants.store(true, Ordering::SeqCst);
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    settled(&pool, &scene.room).await;
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    let ingress_deleted: bool = sqlx::query_scalar(
        "SELECT ingress_deleted FROM social.scene_stream_cleanup WHERE place_id = $1",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        ingress_deleted,
        "the eviction is retried apart from the ingress"
    );
    assert_eq!(h.livekit.connected(&scene.room), vec![streamer_id.clone()]);

    // The room service back: the retry evicts and skips the deleted ingress.
    h.livekit.fail_participants.store(false, Ordering::SeqCst);
    let intent = sqlx::query_scalar("UPDATE social.scene_stream_cleanup SET due_at = timezone('UTC', now()) WHERE place_id = $1 RETURNING access_id")
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, intent).await;
    assert!(h.livekit.connected(&scene.room).is_empty());
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
}

/// An expired credential the expiry job has not deactivated yet does not
/// make a room count as casting.
#[tokio::test]
async fn an_expired_credential_does_not_promote_admins_on_join() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = timezone('UTC', now()) - interval '1 minute' WHERE place_id = $1 AND active")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    let admin = Address::parse(&address_of(KEY)).unwrap();
    let promoted = crate::gatekeeper::streaming::cast::add_admin_presenter_on_join(
        &h.state,
        &scene.room,
        &admin,
        None,
    )
    .await
    .unwrap();
    assert!(!promoted);
}

/// Concurrent resets never leave two active credentials, and an unused
/// replacement's ingress is not kept.
#[tokio::test]
async fn concurrent_resets_leave_one_active_credential() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let metadata = scene_metadata(&scene);
    let (status, body) = h
        .signed(KEY, "POST", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (first, second) = tokio::join!(
        h.signed(KEY, "PUT", "/scene-stream-access", &metadata, None),
        h.signed(KEY, "PUT", "/scene-stream-access", &metadata, None),
    );
    assert!(
        [first.0, second.0].contains(&StatusCode::OK),
        "{first:?} {second:?}"
    );
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.scene_stream_access WHERE place_id=$1 AND active",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active, 1);
}

/// Issuance has no per-place limit, as upstream: more than six new keys in
/// an hour all succeed, by reset, re-creation and Cast, and reuse mints none.
#[tokio::test]
async fn stream_key_issuance_has_no_hourly_limit() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let metadata = scene_metadata(&scene);
    let access = "/scene-stream-access";
    let (status, body) = h.signed(KEY, "POST", access, &metadata, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for _ in 0..7 {
        let (status, body) = h.signed(KEY, "PUT", access, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let ingresses = h.livekit.ingresses.load(Ordering::SeqCst);
    assert_eq!(ingresses, 8);
    for (method, path) in [
        ("GET", access),
        ("POST", access),
        ("GET", "/cast/generate-stream-link"),
    ] {
        let (status, body) = h.signed(KEY, method, path, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "reuse: {body}");
    }
    assert_eq!(
        h.livekit.ingresses.load(Ordering::SeqCst),
        ingresses,
        "reuse mints no ingress"
    );
    let (status, body) = h.signed(KEY, "DELETE", access, &metadata, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, body) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), ingresses + 1);
}

/// A reset whose new credential cannot be stored: the old key stays in
/// force, no cleanup is recorded for it, and the new ingress is deleted.
#[tokio::test]
async fn a_reset_that_cannot_store_its_credential_keeps_the_old_key() {
    // Its trigger on a shared table would block or deadlock other tests.
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("castrefuse", crate::db::scratch::Schema::Full, 8)
            .await
    else {
        return;
    };
    let pool = database.pool.clone();
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let metadata = scene_metadata(&scene);
    let (status, first) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let active = || async {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM social.scene_stream_access WHERE place_id = $1 AND active",
        )
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let old_access = active().await;
    // Refuses this place's next insert only, inside the replacement's transaction.
    let function = format!("cast_refuse_{}", tag());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION social.{function}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.place_id = '{place}' THEN RAISE EXCEPTION 'refused by test'; END IF; RETURN NEW; END $$; \
         CREATE TRIGGER {function} BEFORE INSERT ON social.scene_stream_access \
         FOR EACH ROW EXECUTE FUNCTION social.{function}();",
        place = scene.place_id
    )))
    .execute(&pool)
    .await
    .unwrap();
    let (status, _) = h
        .signed(KEY, "PUT", "/scene-stream-access", &metadata, None)
        .await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {function} ON social.scene_stream_access; DROP FUNCTION social.{function}();"
    )))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(active().await, old_access);
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM social.scene_stream_cleanup WHERE access_id = $1)",
    )
    .bind(old_access)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!pending);
    // The new ingress was minted and then deleted; the old key still admits a streamer.
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 2);
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    let (status, _) = h
        .post(
            "/cast/streamer-token",
            json!({"token": first["streamingKey"], "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    drop(h);
    database.drop().await;
}

/// Upstream mints the replacement's ingress before revoking the old one: a
/// LiveKit failure while replacing an expired key leaves that key in place.
#[tokio::test]
async fn a_failed_replacement_keeps_the_old_credential() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let path = "/cast/generate-stream-link";
    let (status, first) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = timezone('UTC', now()) - interval '1 minute' WHERE place_id = $1 AND active")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    h.livekit.fail_ingress.store(true, Ordering::SeqCst);
    let (status, _) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let kept: String = sqlx::query_scalar(
        "SELECT streaming_key FROM social.scene_stream_access WHERE place_id = $1 AND active",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, first["streamingKey"].as_str().unwrap());
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 0);

    // LiveKit back: the replacement goes through and the old key is refused.
    h.livekit.fail_ingress.store(false, Ordering::SeqCst);
    let (status, renewed) = h
        .signed(KEY, "GET", path, &scene_metadata(&scene), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    assert_ne!(renewed["streamingKey"], first["streamingKey"]);
    settled(&pool, &scene.room).await;
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    for (path, body) in [
        (
            "/cast/streamer-token",
            json!({"token": first["streamingKey"], "identity": "Ada"}),
        ),
        (
            "/cast/presentation-bot-token",
            json!({"streamingKey": first["streamingKey"]}),
        ),
    ] {
        let (status, _) = h.post(path, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    let (status, _) = h
        .send(
            "GET",
            &format!(
                "/cast/stream-info/{}",
                first["streamingKey"].as_str().unwrap()
            ),
            HeaderMap::new(),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

/// The room API failing answers upstream's bare 500; LiveKit unconfigured
/// answers 503 on the routes that need it.
#[tokio::test]
async fn livekit_failures_and_absence_on_the_cast_routes() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(
        pool.clone(),
        Some(room.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    h.livekit.fail_rooms.store(true, Ordering::SeqCst);
    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"error": "Internal Server Error"}));

    let off = harness_tuned(
        pool.clone(),
        Some(room),
        StubPolicy {
            admin: PermissionDecision::Allowed,
            ..Default::default()
        },
        None,
        |state| state.livekit.configured = false,
    )
    .await;
    let (status, body) = off
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": "Ada"}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (status, body) = off
        .signed(
            KEY,
            "GET",
            "/cast/generate-stream-link",
            &scene_metadata(&scene),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[tokio::test]
async fn a_scene_admin_joining_a_casting_room_becomes_a_presenter() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let admin = Address::parse(&address_of(KEY)).unwrap();
    let add = crate::gatekeeper::streaming::cast::add_admin_presenter_on_join;

    // No Cast credential for the room: nothing is read from LiveKit or written.
    assert!(!add(&h.state, &scene.room, &admin, None).await.unwrap());
    assert_eq!(h.livekit.metadata(&scene.room), Value::Null);

    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    h.livekit.set_metadata(
        &scene.room,
        json!({"presenters": ["stream:p:x"], "sceneAdmins": []}),
    );
    assert!(add(&h.state, &scene.room, &admin, None).await.unwrap());
    // Twice is once, and the rest of the metadata survives.
    assert!(add(&h.state, &scene.room, &admin, None).await.unwrap());
    assert_eq!(
        h.livekit.metadata(&scene.room),
        json!({"presenters": ["stream:p:x", admin.as_str()], "sceneAdmins": [PROJECTION_OWNER], "bannedAddresses": []})
    );
}

#[tokio::test]
async fn a_visitor_joining_a_casting_room_is_not_a_presenter() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(
        pool.clone(),
        Some(room),
        PermissionDecision::refused("not an admin"),
        None,
    )
    .await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    h.livekit.set_metadata(&scene.room, json!({}));
    let visitor = Address::parse(&address_of(OUTSIDER_KEY)).unwrap();
    let add = crate::gatekeeper::streaming::cast::add_admin_presenter_on_join;
    assert!(!add(&h.state, &scene.room, &visitor, None).await.unwrap());
    assert_eq!(h.livekit.metadata(&scene.room), json!({}));
}

/// Through `/get-scene-adapter`: the join answers at once and the admin
/// shows up in the room's presenters right after.
#[tokio::test]
async fn the_scene_adapter_adds_a_joining_admin_to_the_presenters() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let metadata = json!({
        "signer": "dcl:explorer",
        "realmName": "main",
        "sceneId": scene.id,
        "parcel": scene.parcel,
        "realm": { "serverName": "main", "hostname": "peer.example", "protocol": "v3" },
    });
    let (status, body) = h
        .signed(
            KEY,
            "POST",
            "/get-scene-adapter",
            &metadata,
            Some(json!({})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["adapter"].as_str().unwrap().starts_with("livekit:"));
    let admin = address_of(KEY);
    let mut presenters = Value::Null;
    for _ in 0..100 {
        presenters = h.livekit.metadata(&scene.room)["presenters"].clone();
        if presenters != Value::Null {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(presenters, json!([admin]));
}

#[test]
fn display_names_drop_invisible_characters_and_never_carry_another_wallet() {
    let own = Address::parse(&address_of(KEY)).unwrap();
    let other = address_of(OUTSIDER_KEY);
    let guest = format!("Guest#{}", &own.as_str()[38..]);
    assert_eq!(shown_name("  Ada \t Lovelace ", Some(&own)), "Ada Lovelace");
    // Direction overrides, zero-width marks, the grapheme joiner, variation
    // selectors and tags render nothing.
    assert_eq!(
        shown_name("Mod\u{202e}rotareD\u{200b}", Some(&own)),
        "ModrotareD"
    );
    assert_eq!(shown_name("A\u{34f}d\u{fe0f}a\u{e0041}", Some(&own)), "Ada");
    // Names that render blank (fillers, the blank braille cell) fall back.
    for blank in [
        "\u{200b}\u{feff}",
        "\u{3164}\u{3164}",
        "\u{115f}\u{1160}",
        "\u{ffa0}",
        "\u{2800}",
    ] {
        assert_eq!(shown_name(blank, Some(&own)), guest, "{blank:?}");
    }
    // Another wallet's address, bare, inside a name, split by an invisible
    // character, through lookalike letters or abbreviated, is not shown.
    let (head, tail) = other.split_at(22);
    let lookalike = other
        .replacen("0x", "0\u{445}", 1)
        .replace('a', "\u{430}")
        .replace('e', "\u{435}");
    let abbreviated = format!("{}…{}", &other[..6], &other[38..]);
    for spoof in [
        other.clone(),
        format!("admin {}", other.to_uppercase().replace("0X", "0x")),
        format!("{head}\u{34f}{tail}"),
        lookalike,
        abbreviated.clone(),
        abbreviated.replace('…', "..."),
        format!("\u{ff10}\u{ff58}{}", &other[2..]),
    ] {
        assert_eq!(shown_name(&spoof, Some(&own)), guest, "{spoof:?}");
    }
    assert_eq!(shown_name(&other, None), "Streamer");
    // Another viewer's default name is not shown; the caller's own is.
    assert_eq!(shown_name("Guest#beef", Some(&own)), guest);
    assert_eq!(shown_name(&guest, Some(&own)), guest);
    // The caller's own address, full or abbreviated, is theirs to show.
    assert_eq!(shown_name(own.as_str(), Some(&own)), own.as_str());
    let own_short = format!("{}…{}", &own.as_str()[..6], &own.as_str()[38..]);
    // NFKC spells the ellipsis as three dots.
    assert_eq!(
        shown_name(&own_short, Some(&own)),
        own_short.replace('…', "...")
    );
    assert_eq!(shown_name("Viewer #1", Some(&own)), "Viewer #1");
    assert_eq!(shown_name("Oxford Room", Some(&own)), "Oxford Room");
}

/// A streamer identity of `place` whose token was minted `age_ms` ago, as
/// `streamer_token` mints them (a version 7 UUID carries the time).
fn streamer_minted_ago(place: &str, access: Uuid, age_ms: i64) -> String {
    let mut bytes = *Uuid::new_v4().as_bytes();
    let ms = u64::try_from(chrono::Utc::now().timestamp_millis() - age_ms)
        .unwrap()
        .to_be_bytes();
    bytes[..6].copy_from_slice(&ms[2..]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    format!("stream:{place}:{access}:{}", Uuid::from_bytes(bytes))
}

#[tokio::test]
async fn streamer_presenters_stay_bounded_and_follow_the_streamers_session() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let mut policy = land_policy(LandOperators {
        owner: address_of(KEY),
        ..Default::default()
    });
    policy.admin = PermissionDecision::Allowed;
    let h = harness_with(pool.clone(), Some(room), policy, None).await;
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let access: Uuid =
        sqlx::query_scalar("SELECT id FROM social.scene_stream_access WHERE streaming_key=$1")
            .bind(&key)
            .fetch_one(&pool)
            .await
            .unwrap();
    // Ten ids whose token expired unused, 32 recent ones (the first connected), and a wallet.
    let expired: Vec<String> = (0..10)
        .map(|_| streamer_minted_ago(&scene.place_id, access, 10 * 60 * 1000))
        .collect();
    let recent: Vec<String> = (0..32)
        .map(|_| streamer_minted_ago(&scene.place_id, access, 60 * 1000))
        .collect();
    let admin = address_of(KEY);
    let mut listed: Vec<Value> = expired.iter().chain(&recent).map(|id| json!(id)).collect();
    listed.push(json!(admin));
    h.livekit
        .set_metadata(&scene.room, json!({ "presenters": listed }));
    h.livekit
        .join(&scene.room, &recent[0], chrono::Utc::now().timestamp());

    let (status, body) = h
        .post(
            "/cast/streamer-token",
            json!({"token": key, "identity": address_of(OUTSIDER_KEY)}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let streamer = body["identity"].as_str().unwrap().to_owned();
    // An address is not a streamer's name to show.
    assert_eq!(claims(&body["token"])["name"], "Streamer");
    let presenters: Vec<String> =
        serde_json::from_value(h.livekit.metadata(&scene.room)["presenters"].clone()).unwrap();
    // Expired ids went first; then the oldest recent one not in the room made way.
    assert!(expired.iter().all(|id| !presenters.contains(id)));
    assert_eq!(
        presenters
            .iter()
            .filter(|id| id.starts_with("stream:"))
            .count(),
        32
    );
    assert!(presenters.contains(&recent[0]));
    assert!(!presenters.contains(&recent[1]));
    assert!(presenters.contains(&streamer));
    assert!(presenters.contains(&admin));

    // Through the LiveKit webhook: the old session of a full reconnect leaves
    // with DUPLICATE_IDENTITY and keeps the streamer; a real leave removes it,
    // and a rejoin with the live credential puts it back.
    let event = |id: &str, kind: &str, sid: &str, at: i64, reason: Option<&str>| {
        let mut participant = json!({"sid": sid, "identity": streamer});
        if let Some(reason) = reason {
            participant["disconnectReason"] = json!(reason);
        }
        json!({"id": id, "event": kind, "createdAt": at, "room": {"name": scene.room,"sid":"RM_cast"}, "participant": participant})
    };
    let dispatch = crate::gatekeeper::webhook::dispatch_for_tests;
    let listed = |h: &Harness| {
        h.livekit.metadata(&scene.room)["presenters"]
            .as_array()
            .unwrap()
            .contains(&json!(streamer))
    };
    let current_sid = format!("PA_current_{}", tag());
    let previous_sid = format!("PA_previous_{}", tag());
    let next_sid = format!("PA_next_{}", tag());
    h.livekit
        .join_session(&scene.room, &streamer, 99, &current_sid);
    dispatch(
        &h.state,
        &event(
            &format!("initial-{}", tag()),
            "participant_joined",
            &current_sid,
            99,
            None,
        ),
    )
    .await
    .unwrap();
    dispatch(
        &h.state,
        &event(
            &format!("dup-{}", tag()),
            "participant_left",
            &previous_sid,
            100,
            Some("DUPLICATE_IDENTITY"),
        ),
    )
    .await
    .unwrap();
    assert!(
        listed(&h),
        "a full reconnect's old session keeps the presenter"
    );
    dispatch(
        &h.state,
        &event(
            &format!("left-{}", tag()),
            "participant_left",
            &current_sid,
            101,
            Some("CLIENT_INITIATED"),
        ),
    )
    .await
    .unwrap();
    assert!(!listed(&h), "a streamer that left is no longer a presenter");
    h.livekit
        .join_session(&scene.room, &streamer, 102, &next_sid);
    dispatch(
        &h.state,
        &event(
            &format!("join-{}", tag()),
            "participant_joined",
            &next_sid,
            102,
            None,
        ),
    )
    .await
    .unwrap();
    assert!(
        listed(&h),
        "a streamer that rejoins with a live credential is a presenter again"
    );
    assert!(
        h.livekit.metadata(&scene.room)["presenters"]
            .as_array()
            .unwrap()
            .contains(&json!(admin))
    );
}

/// A concurrent change while a reset stores its credential (here the insert
/// is silently skipped, as when another credential won the place): 409, the
/// old key stays, no cleanup is recorded, and the new ingress is deleted.
#[tokio::test]
async fn a_reset_that_loses_to_a_concurrent_change_keeps_the_old_key() {
    // Its trigger on a shared table would block or deadlock other tests.
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("castskip", crate::db::scratch::Schema::Full, 8)
            .await
    else {
        return;
    };
    let pool = database.pool.clone();
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let metadata = scene_metadata(&scene);
    let (status, first) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let function = format!("cast_skip_{}", tag());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION social.{function}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
         IF NEW.place_id = '{place}' THEN RETURN NULL; END IF; RETURN NEW; END $$; \
         CREATE TRIGGER {function} BEFORE INSERT ON social.scene_stream_access \
         FOR EACH ROW EXECUTE FUNCTION social.{function}();",
        place = scene.place_id
    )))
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = h
        .signed(KEY, "PUT", "/scene-stream-access", &metadata, None)
        .await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER {function} ON social.scene_stream_access; DROP FUNCTION social.{function}();"
    )))
    .execute(&pool)
    .await
    .unwrap();
    // The reset route answers its own failure text for anything but success.
    assert!(
        status.is_client_error() || status.is_server_error(),
        "{status} {body}"
    );
    let (kept, pending): (String, bool) = sqlx::query_as(
        "SELECT streaming_key, EXISTS(SELECT 1 FROM social.scene_stream_cleanup c WHERE c.access_id = a.id) \
         FROM social.scene_stream_access a WHERE place_id = $1 AND active",
    )
    .bind(&scene.place_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, first["streamingKey"].as_str().unwrap());
    assert!(!pending);
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 2);
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    drop(h);
    database.drop().await;
}

/// A reset intent whose replacement never arrived (left by a crash before
/// replacements committed with their intent, or a replacement revoked in
/// turn) is delivered as a revocation once the grace hour is over, instead of
/// retrying forever; a recent one keeps waiting.
#[tokio::test]
async fn an_orphaned_reset_becomes_a_revocation_after_an_hour() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    let mut intents = Vec::new();
    for age in [chrono::Duration::hours(2), chrono::Duration::minutes(10)] {
        seed_access(
            &pool,
            &scene.place_id,
            Some(&scene.room),
            chrono::Duration::days(1),
        )
        .await;
        let id: Uuid = sqlx::query_scalar(
            "UPDATE social.scene_stream_access SET active = false WHERE place_id = $1 AND active RETURNING id",
        )
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO social.scene_stream_cleanup (access_id, place_id, notification_kind, occurred_at, due_at, ingress_deleted) \
             VALUES ($1, $2, 'streaming_key_reset', timezone('UTC', now()) - $3::interval, timezone('UTC', now()), true)",
        )
        .bind(id)
        .bind(&scene.place_id)
        .bind(format!("{} seconds", age.num_seconds()))
        .execute(&pool)
        .await
        .unwrap();
        intents.push(id);
    }
    for id in &intents {
        crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, *id).await;
    }
    let kind = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT notification_kind FROM social.scene_stream_cleanup WHERE access_id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert_eq!(
        kind(intents[0]).await.as_deref(),
        Some("streaming_key_revoke")
    );
    assert_eq!(
        kind(intents[1]).await.as_deref(),
        Some("streaming_key_reset")
    );
}

/// A Cast publisher of no live credential joins as session `sid`, and
/// LiveKit's webhook reports it. Returns the webhook's answer and whether the
/// publisher is still connected.
async fn revoked_publisher_joins(h: &Harness, sid: &str) -> (StatusCode, bool) {
    // A preview room: its joins write no scene metadata.
    let room = format!(
        "scene:preview:bafkreicast{}",
        h.state.livekit.api_url.rsplit(':').next().unwrap()
    );
    let identity = format!("stream:place:{0}:{0}", Uuid::nil());
    participant_joins(h, &room, &identity, json!({}), sid).await
}

/// `identity` joins `room` as session `sid` with the token `attributes`, and
/// LiveKit's webhook reports it. Returns the webhook's answer and whether
/// the participant is still connected.
async fn participant_joins(
    h: &Harness,
    room: &str,
    identity: &str,
    attributes: Value,
    sid: &str,
) -> (StatusCode, bool) {
    // Provider SIDs are unique across participants, not just this helper's sequence.
    let sid = format!("{sid}_{}", identity.rsplit(':').next().unwrap());
    h.livekit.join_session(room, identity, 100, &sid);
    let mut event_hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&(room, &sid, identity), &mut event_hash);
    let event_id = format!("EV_{:016x}", std::hash::Hasher::finish(&event_hash));
    let body = json!({"id": event_id, "event": "participant_joined",
        "createdAt": 100, "room": {"name": room, "sid":"RM_cast"},
        "participant": {"sid": sid, "identity": identity, "attributes": attributes}})
    .to_string();
    let jwt = crate::gatekeeper::webhook::test_support::webhook_jwt(
        body.as_bytes(),
        &h.state.livekit.api_key,
        &h.state.livekit.api_secret,
    );
    let status = post_webhook(&h.app, Some(&jwt), body.as_bytes()).await;
    let connected = h.livekit.connected(room).iter().any(|id| id == identity);
    (status, connected)
}

/// Distinct physical joins within one emission second both run the guard;
/// opaque SID spelling supplies no lifecycle order.
#[tokio::test]
async fn a_superseded_join_of_a_revoked_publisher_is_refused() {
    let Some(pool) = scratch().await else { return };
    let h = harness(pool, None, PermissionDecision::Allowed, None).await;
    for sid in ["PA_b", "PA_a"] {
        assert_eq!(
            revoked_publisher_joins(&h, sid).await,
            (StatusCode::OK, false),
            "{sid}"
        );
    }
}

/// A join guard that could not remove the publisher fails the webhook, and
/// the delivery LiveKit then repeats removes it.
#[tokio::test]
async fn a_failed_join_guard_is_not_acknowledged() {
    let Some(pool) = scratch().await else { return };
    let h = harness(pool, None, PermissionDecision::Allowed, None).await;
    h.livekit.fail_participants.store(true, Ordering::SeqCst);
    assert_eq!(
        revoked_publisher_joins(&h, "PA_a").await,
        (StatusCode::INTERNAL_SERVER_ERROR, true)
    );
    h.livekit.fail_participants.store(false, Ordering::SeqCst);
    assert_eq!(
        revoked_publisher_joins(&h, "PA_a").await,
        (StatusCode::SERVICE_UNAVAILABLE, true)
    );
    sqlx::query(
        "UPDATE social.livekit_webhook_events SET retry_at=clock_timestamp() WHERE NOT completed AND session->>'room'=$1",
    )
    .bind(format!("scene:preview:bafkreicast{}", h.state.livekit.api_url.rsplit(':').next().unwrap()))
    .execute(&h.state.pool)
    .await
    .unwrap();
    assert_eq!(
        revoked_publisher_joins(&h, "PA_a").await,
        (StatusCode::OK, false)
    );
}

// ── a stream key follows the authority of the wallet that generated it ──

use super::toolkit_moderation::ActorPolicy;
use crate::gatekeeper::streaming::cast::{Keys, recheck_keys};
use crate::interfaces::StreamingNotificationKind;
use crate::interfaces::test_support::StubDirectory;

/// `KEY` owns every place; a scene's other admins are its `/scene-admin`
/// rows, and the `grantees` hold every world whole.
fn actor_policy(pool: &PgPool, grantees: &[&String]) -> ActorPolicy {
    ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: grantees
            .iter()
            .map(|key| Address::parse(&address_of(key)).unwrap())
            .collect(),
    }
}

async fn authority_harness(pool: &PgPool, room: &ResolvedRoom, policy: ActorPolicy) -> Harness {
    let tune = |state: &mut CommsState| {
        state.settings.moderator_token = Some("mod-token".into());
        state.policy = Arc::new(policy);
    };
    harness_tuned(
        pool.clone(),
        Some(room.clone()),
        StubPolicy::default(),
        None,
        tune,
    )
    .await
}

/// A Genesis scene with its place, its room and its signed metadata.
async fn seeded_scene(pool: &PgPool) -> (Scene, ResolvedRoom, Value) {
    let scene = genesis_scene();
    seed_genesis_place(pool, &scene, None).await;
    let room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let metadata = scene_metadata(&scene);
    (scene, room, metadata)
}

/// A world scene with its place: the room and the signed metadata.
async fn seeded_world_scene(pool: &PgPool) -> (ResolvedRoom, Value) {
    let world = WorldName::parse(&format!("castkey{}.dcl.eth", tag())).unwrap();
    seed_world(pool, &world).await;
    let scene_id = format!("bafkreikey{}", tag());
    let place_id = format!("cast-key-world-{}", tag());
    seed_place(
        pool,
        &place_id,
        json!({"world": true, "world_name": world.display(), "positions": ["3,4"]}),
        "3,4",
    )
    .await;
    let metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": scene_id,
        "parcel": "3,4",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });
    (
        resolved_room(RealmId::World(world), &scene_id, "3,4"),
        metadata,
    )
}

/// The owner of a world scene asks `path` in each realm the scene signs when
/// the node gives the realm name without `.dcl.eth`: beside the worlds host
/// alone (the Unity client) or the realm URL (the web Explorer).
async fn stripped_world_realms_reach(path: &str) {
    let Some(pool) = scratch().await else { return };
    let (room, mut metadata) = seeded_world_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    stream_link(&h, KEY, &metadata).await;
    let name = room.realm.world().unwrap().display();
    let label = name.strip_suffix(".dcl.eth").unwrap();
    let unity = "worlds-content-server.example";
    let web = format!("node.example/world/{name}");
    for (server_name, hostname, expected) in [
        (label, unity, StatusCode::OK),
        (label, web.as_str(), StatusCode::OK),
        ("another", unity, StatusCode::BAD_REQUEST),
        (label, "realm-provider.example", StatusCode::BAD_REQUEST),
    ] {
        metadata["realm"] =
            json!({"serverName": server_name, "hostname": hostname, "protocol": "v3"});
        let (status, body) = h.signed(KEY, "GET", path, &metadata, None).await;
        assert_eq!(status, expected, "{metadata} {body}");
    }
    // A revocation reads the signed realm with no deployment.
    metadata["realm"]["hostname"] = json!(unity);
    let (status, body) = h
        .signed(KEY, "DELETE", "/scene-stream-access", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{metadata} {body}");
}

#[tokio::test]
async fn a_stream_link_takes_the_stripped_world_realm_of_unity_and_the_web() {
    stripped_world_realms_reach("/cast/generate-stream-link").await
}

#[tokio::test]
async fn stream_access_takes_the_stripped_world_realm_of_unity_and_the_web() {
    stripped_world_realms_reach("/scene-stream-access").await
}

async fn scene_admin(h: &Harness, signer: &str, method: &str, metadata: &Value, admin: &str) {
    let body = json!({"admin": address_of(admin)});
    let (status, body) = h
        .signed(signer, method, "/scene-admin", metadata, Some(body))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{method} {body}");
}

async fn stream_link(h: &Harness, signer: &str, metadata: &Value) -> String {
    let (status, body) = h
        .signed(signer, "GET", "/cast/generate-stream-link", metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["streamingKey"].as_str().unwrap().to_owned()
}

async fn streamer_token(h: &Harness, key: &str) -> (StatusCode, Value) {
    let body = json!({"token": key, "identity": "Ada"});
    h.post("/cast/streamer-token", body).await
}

/// A streamer of `key` connected to `room` on `on`'s LiveKit: its identity.
async fn connected_streamer(minted_by: &Harness, on: &Harness, key: &str, room: &str) -> String {
    let (status, body) = streamer_token(minted_by, key).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let identity = body["identity"].as_str().unwrap().to_owned();
    on.livekit
        .join(room, &identity, chrono::Utc::now().timestamp());
    identity
}

async fn key_is_active(pool: &PgPool, key: &str) -> bool {
    sqlx::query_scalar("SELECT active FROM social.scene_stream_access WHERE streaming_key = $1")
        .bind(key)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Waits for the cleanup that a request left to its task, for the keys of
/// `room`: it is delivered, or it failed once and stays for the job.
async fn settled(pool: &PgPool, room: &str) {
    let fresh = "SELECT EXISTS (SELECT FROM social.scene_stream_cleanup c JOIN social.scene_stream_access a \
                 ON a.id = c.access_id WHERE a.room_id = $1 AND c.attempts = 0)";
    for _ in 0..1000 {
        if !sqlx::query_scalar::<_, bool>(fresh)
            .bind(room)
            .fetch_one(pool)
            .await
            .unwrap()
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the cleanup of {room} did not settle");
}

/// `key` is revoked and its cleanup done: the ingress deleted, `streamer`
/// out of `room` and refused when it joins again, no publisher token.
async fn assert_revoked(h: &Harness, key: &str, room: &str, streamer: &str) {
    let pool = &h.state.pool;
    settled(pool, room).await;
    assert!(!key_is_active(pool, key).await, "the key is still active");
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.scene_stream_cleanup c JOIN social.scene_stream_access a \
         ON a.id = c.access_id WHERE a.streaming_key = $1",
    )
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(pending, 0, "the cleanup is not delivered");
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    assert_eq!(h.livekit.connected(room), Vec::<String>::new());
    h.livekit
        .join(room, streamer, chrono::Utc::now().timestamp());
    let refused =
        crate::gatekeeper::streaming::cast::refuse_revoked_publisher(&h.state, room, streamer)
            .await
            .unwrap();
    assert!(refused, "the revoked key's streamer joined again");
    assert_eq!(h.livekit.connected(room), Vec::<String>::new());
    assert_eq!(
        streamer_token(h, key).await.0,
        StatusCode::UNAUTHORIZED,
        "streamer token"
    );
    let (status, _) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": key}))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "bot token");
}

/// A removed place's key ends as a revoked key does: its cleanup deletes the
/// ingress and removes the publishers it admitted, with no key notice (the
/// removal tells the owner).
#[tokio::test]
async fn removing_a_place_removes_the_publishers_of_its_key() {
    // A database of its own: the pass takes every pending removal.
    let Some(pool) = own_db().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let key = stream_link(&h, KEY, &metadata).await;
    let streamer = connected_streamer(&h, &h, &key, &scene.room).await;
    let (status, bot) = h
        .post("/cast/presentation-bot-token", json!({"streamingKey": key}))
        .await;
    assert_eq!(status, StatusCode::OK, "{bot}");
    let bot = claims(&bot["token"])["sub"].as_str().unwrap().to_owned();
    h.livekit
        .join(&scene.room, &bot, chrono::Utc::now().timestamp());
    let admin = random_key();
    scene_admin(&h, KEY, "POST", &metadata, &admin).await;

    sqlx::query("DELETE FROM explore.place WHERE id = $1")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    let cleaned = drain_removed_places(&h.state, &CancellationToken::new()).await;
    assert!(cleaned.is_ok(), "{cleaned:?}");

    assert_revoked(&h, &key, &scene.room, &streamer).await;
    assert_eq!(h.livekit.metadata(&scene.room)["presenters"], json!([]));
    assert!(h.livekit.removed.lock().contains(&bot));
    // A later scene on this base parcel starts without the place's admins.
    let active: bool = sqlx::query_scalar(
        "SELECT active FROM social.scene_admins WHERE place_id = $1 AND admin_address = $2",
    )
    .bind(&scene.parcel)
    .bind(address_of(&admin))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(!active);
}

/// The join hook adds a streamer through the bounded rewrite a token uses:
/// a streamer whose id made way for newer ones joins, and the place still
/// lists 32.
#[tokio::test]
async fn a_streamer_that_joins_keeps_the_presenters_bounded() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let key = stream_link(&h, KEY, &metadata).await;
    let mut minted = Vec::new();
    for _ in 0..33 {
        let (status, body) = streamer_token(&h, &key).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        minted.push(body["identity"].as_str().unwrap().to_owned());
    }
    let presenters = |h: &Harness| -> Vec<String> {
        serde_json::from_value(h.livekit.metadata(&scene.room)["presenters"].clone()).unwrap()
    };
    assert_eq!(presenters(&h), minted[1..], "the first id made way");

    h.livekit
        .join(&scene.room, &minted[0], chrono::Utc::now().timestamp());
    let joined = json!({"id": format!("join-{}", tag()), "event": "participant_joined",
        "createdAt": 100, "room": {"name": scene.room, "sid": "RM_cast"},
        "participant": {"sid": "PA_first", "identity": minted[0]}});
    crate::gatekeeper::webhook::dispatch_for_tests(&h.state, &joined)
        .await
        .unwrap();
    let listed = presenters(&h);
    assert_eq!(listed.len(), 32, "{listed:?}");
    assert!(listed.contains(&minted[0]), "the joined streamer is listed");
    assert!(!listed.contains(&minted[1]), "the oldest idle id made way");
}

/// A stream link's credential, with the state LiveKit reports for its
/// ingress: the credential's id and the ingress.
async fn linked_ingress(h: &Harness, metadata: &Value, status: &str) -> (Uuid, String) {
    let key = stream_link(h, KEY, metadata).await;
    let (id, ingress): (Uuid, String) = sqlx::query_as(
        "SELECT id, ingress_id FROM social.scene_stream_access WHERE streaming_key = $1",
    )
    .bind(key)
    .fetch_one(&h.state.pool)
    .await
    .unwrap();
    report_ingress(h, &ingress, status);
    (id, ingress)
}

fn report_ingress(h: &Harness, ingress: &str, status: &str) {
    let mut reported = h.livekit.ingress_status.lock();
    reported.insert(ingress.to_owned(), status.into());
}

async fn streaming_flag(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT streaming FROM social.scene_stream_access WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn ingress_webhook(h: &Harness, kind: &str, ingress: &str) {
    let event = json!({"id": format!("{kind}-{}", tag()), "event": kind, "createdAt": 100,
        "ingressInfo": {"ingressId": ingress}});
    crate::gatekeeper::webhook::dispatch_for_tests(&h.state, &event)
        .await
        .unwrap();
}

/// A lost `ingress_started`: the streaming job's pass raises the flag of an
/// ingress LiveKit reports live, and the four-hour cap then cuts the stream.
#[tokio::test]
async fn a_live_ingress_with_the_flag_down_is_flagged_and_capped() {
    // A database of its own: the pass reads every active credential.
    let Some(pool) = own_db().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, _) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;
    let pass = crate::gatekeeper::streaming::ttl_pass_for_test;

    assert!(!pass(&h.state, id).await, "the cap counts from the pass");
    assert!(streaming_flag(&pool, id).await, "the flag is up");
    sqlx::query("UPDATE social.scene_stream_access SET streaming_start_time = streaming_start_time - interval '4 hours' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(pass(&h.state, id).await, "the cap cuts the stream");
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, id).await;
}

/// A key that expires during a broadcast keeps the stream; the key job's
/// first pass after the broadcast ends retires it.
#[tokio::test]
async fn an_expired_key_is_retired_after_its_broadcast_ends() {
    // A database of its own: the pass reads every active credential.
    let Some(pool) = own_db().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, ingress) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;
    ingress_webhook(&h, "ingress_started", &ingress).await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = streaming_start_time WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let state = || async {
        sqlx::query_as::<_, (bool, Option<String>)>(
            "SELECT a.active, c.notification_kind FROM social.scene_stream_access a \
             LEFT JOIN social.scene_stream_cleanup c ON c.access_id = a.id WHERE a.id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let pass = crate::gatekeeper::streaming::key_expiry_pass_for_test;

    pass(&h.state).await;
    assert_eq!(
        state().await,
        (true, None),
        "the live broadcast keeps its key"
    );
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 0);

    report_ingress(&h, &ingress, "ENDPOINT_INACTIVE");
    ingress_webhook(&h, "ingress_ended", &ingress).await;
    assert!(!streaming_flag(&pool, id).await, "the broadcast ended");
    pass(&h.state).await;
    assert_eq!(
        state().await,
        (false, Some("streaming_key_expired".into())),
        "the ended broadcast's key expires"
    );
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, id).await;
}

/// The grace is for the broadcast live at the deadline: one restarted after
/// it (a reconnect between two passes) loses the expired key.
#[tokio::test]
async fn a_broadcast_restarted_after_the_deadline_loses_the_expired_key() {
    // A database of its own: the pass reads every active credential.
    let Some(pool) = own_db().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, ingress) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;
    ingress_webhook(&h, "ingress_started", &ingress).await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = streaming_start_time WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    report_ingress(&h, &ingress, "ENDPOINT_INACTIVE");
    ingress_webhook(&h, "ingress_ended", &ingress).await;
    report_ingress(&h, &ingress, "ENDPOINT_PUBLISHING");
    ingress_webhook(&h, "ingress_started", &ingress).await;
    assert!(streaming_flag(&pool, id).await, "the broadcast restarted");

    crate::gatekeeper::streaming::key_expiry_pass_for_test(&h.state).await;
    let retired: (bool, Option<String>) = sqlx::query_as(
        "SELECT a.active, c.notification_kind FROM social.scene_stream_access a \
         LEFT JOIN social.scene_stream_cleanup c ON c.access_id = a.id WHERE a.id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retired, (false, Some("streaming_key_expired".into())));
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, id).await;
}

/// The grace for the broadcast live at the deadline ends with the four-hour cap.
#[tokio::test]
async fn a_broadcast_live_at_the_deadline_is_still_capped_at_four_hours() {
    // A database of its own: the passes read every active credential.
    let Some(pool) = own_db().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, ingress) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;
    ingress_webhook(&h, "ingress_started", &ingress).await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = streaming_start_time WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    crate::gatekeeper::streaming::key_expiry_pass_for_test(&h.state).await;
    assert!(
        streaming_flag(&pool, id).await,
        "the live broadcast keeps its key"
    );

    sqlx::query("UPDATE social.scene_stream_access SET streaming_start_time = streaming_start_time - interval '4 hours', expiration_time = expiration_time - interval '4 hours' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let pass = crate::gatekeeper::streaming::ttl_pass_for_test;
    assert!(pass(&h.state, id).await, "the cap cuts the stream");
    let kind: String = sqlx::query_scalar(
        "SELECT notification_kind FROM social.scene_stream_cleanup WHERE access_id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "streaming_time_exceeded");
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, id).await;
}

/// The same lost webhook, before the pass: a link request that would
/// replace the credential is refused as for a live broadcast.
#[tokio::test]
async fn a_live_ingress_with_the_flag_down_is_not_replaced() {
    let Some(pool) = scratch().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, _) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time = created_at WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();

    let (status, body) = h
        .signed(KEY, "GET", "/cast/generate-stream-link", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(streaming_flag(&pool, id).await, "the flag is up");
    assert_eq!(h.livekit.ingresses.load(Ordering::SeqCst), 1);
}

/// Ingress events are not ordered: an `ingress_ended` from before the start
/// LiveKit reports now leaves the flag up; one LiveKit agrees with lowers it.
#[tokio::test]
async fn an_older_ingress_ended_leaves_the_flag_of_a_live_ingress() {
    let Some(pool) = scratch().await else { return };
    let (_, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let (id, ingress) = linked_ingress(&h, &metadata, "ENDPOINT_PUBLISHING").await;

    ingress_webhook(&h, "ingress_started", &ingress).await;
    ingress_webhook(&h, "ingress_ended", &ingress).await;
    assert!(streaming_flag(&pool, id).await, "the ingress is live");
    report_ingress(&h, &ingress, "ENDPOINT_INACTIVE");
    ingress_webhook(&h, "ingress_ended", &ingress).await;
    assert!(!streaming_flag(&pool, id).await, "the ingress ended");
}

/// The same scene deployed again: a new entity id on the same parcel, and so
/// a new room.
fn redeployed(old: &ResolvedRoom, metadata: &Value) -> (ResolvedRoom, Value) {
    redeployed_at(old, metadata, metadata["parcel"].as_str().unwrap())
}

/// The next deployment of `old` with its base on `parcel`.
fn redeployed_at(old: &ResolvedRoom, metadata: &Value, parcel: &str) -> (ResolvedRoom, Value) {
    let id = format!("bafkreiredeploy{}", tag());
    let mut metadata = metadata.clone();
    metadata["sceneId"] = json!(id);
    metadata["parcel"] = json!(parcel);
    (resolved_room(old.realm.clone(), &id, parcel), metadata)
}

/// Scene admins are granted on the place: a redeploy of the same place keeps
/// them, with the stream key and the presenters; a redeploy on another base
/// parcel is another place, where they are not admins.
#[tokio::test]
async fn a_redeploy_keeps_the_scene_admins_of_the_place() {
    let Some(pool) = scratch().await else { return };
    let (_, genesis, genesis_metadata) = seeded_scene(&pool).await;
    let (world, world_metadata) = seeded_world_scene(&pool).await;
    for (old, metadata) in [(genesis, genesis_metadata), (world, world_metadata)] {
        let admin = random_key();
        let before = authority_harness(&pool, &old, actor_policy(&pool, &[])).await;
        scene_admin(&before, KEY, "POST", &metadata, &admin).await;

        let (new, metadata) = redeployed(&old, &metadata);
        let h = authority_harness(&pool, &new, actor_policy(&pool, &[])).await;
        stream_link(&h, &admin, &metadata).await;
        let (status, body) = h
            .signed(&admin, "GET", "/cast/presenters", &metadata, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{} {body}", new.room);

        let parcel = unique_parcel();
        seed_place(
            &pool,
            &format!("cast-moved-{}", tag()),
            json!({ "positions": [parcel] }),
            &parcel,
        )
        .await;
        let (moved, metadata) = redeployed_at(&new, &metadata, &parcel);
        let h = authority_harness(&pool, &moved, actor_policy(&pool, &[])).await;
        let (status, body) = h
            .signed(&admin, "GET", "/cast/generate-stream-link", &metadata, None)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{} {body}", moved.room);
    }
}

/// A Genesis scene's bans are on its place, as its admins are: a redeploy
/// on the same base parcel keeps both, the new scene's join refuses the
/// banned wallet, and the removal of the place ends the ban and the grant.
#[tokio::test]
async fn a_genesis_redeploy_keeps_the_bans_and_admins_until_the_place_is_removed() {
    // A database of its own: the pass takes every pending removal.
    let Some(pool) = own_db().await else { return };
    let (scene, old, metadata) = seeded_scene(&pool).await;
    let (admin, banned) = (random_key(), random_key());
    let before = authority_harness(&pool, &old, actor_policy(&pool, &[])).await;
    scene_admin(&before, KEY, "POST", &metadata, &admin).await;
    let body = json!({"banned_address": address_of(&banned)});
    let (status, body) = before
        .signed(KEY, "POST", "/scene-bans", &metadata, Some(body))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (new, metadata) = redeployed(&old, &metadata);
    let h = authority_harness(&pool, &new, actor_policy(&pool, &[])).await;
    let (status, body) = h
        .signed(&admin, "GET", "/scene-bans/addresses", &metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.to_string().contains(&address_of(&banned)), "{body}");
    let mut join = metadata.clone();
    join["signer"] = json!("dcl:explorer");
    join["realmName"] = json!("main");
    let (status, body) = h
        .signed(&banned, "POST", "/get-scene-adapter", &join, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // A Cast of the new scene refuses the banned watcher, on the place.
    seed_access(
        &pool,
        &scene.place_id,
        Some(&new.room),
        chrono::Duration::days(1),
    )
    .await;
    let watch = json!({"location": scene.parcel, "identity": "viewer"});
    let (status, body) = h
        .signed(
            &banned,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // A redeploy on another base parcel is another place, without the ban.
    let parcel = unique_parcel();
    seed_place(
        &pool,
        &format!("cast-moved-{}", tag()),
        json!({ "positions": [parcel] }),
        &parcel,
    )
    .await;
    let (moved, moved_metadata) = redeployed_at(&new, &metadata, &parcel);
    let m = authority_harness(&pool, &moved, actor_policy(&pool, &[])).await;
    let (status, body) = m
        .signed(KEY, "GET", "/scene-bans/addresses", &moved_metadata, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.to_string().contains(&address_of(&banned)), "{body}");
    // A resolver fault refuses the watcher with 503, never without the ban.
    let down = harness_tuned(pool.clone(), None, StubPolicy::default(), None, |state| {
        state.scenes = Arc::new(StubScenes {
            room: Err(crate::rooms::ResolveError::Db(sqlx::Error::PoolClosed)),
            scene: Ok(None),
        });
    })
    .await;
    let watch = json!({"location": scene.parcel, "identity": "viewer"});
    let (status, body) = down
        .signed(
            &banned,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    sqlx::query("DELETE FROM explore.place WHERE id = $1")
        .bind(&scene.place_id)
        .execute(&pool)
        .await
        .unwrap();
    let cleaned = drain_removed_places(&h.state, &CancellationToken::new()).await;
    assert!(cleaned.is_ok(), "{cleaned:?}");
    let (bans, admins): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM social.scene_bans WHERE place_id = $1), \
                (SELECT count(*) FROM social.scene_admins WHERE place_id = $1 AND active)",
    )
    .bind(&scene.parcel)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((bans, admins), (0, 0));
}

/// A wallet joining a Genesis scene from a parcel that is not its base meets
/// the ban made on the scene: the key is the base parcel whatever parcel the
/// request names, at the adapter and for a Cast watcher.
#[tokio::test]
async fn a_genesis_ban_holds_on_every_parcel_of_the_scene() {
    let Some(pool) = scratch().await else { return };
    let scene = genesis_scene();
    let side = unique_parcel();
    seed_place(
        &pool,
        &scene.place_id,
        json!({ "positions": [scene.parcel, side] }),
        &scene.parcel,
    )
    .await;
    let mut room = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let deployment = room.deployment.as_mut().unwrap();
    deployment.parcels = [deployment.base, Parcel::parse(&side).unwrap()]
        .into_iter()
        .collect();
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let mut metadata = scene_metadata(&scene);
    metadata["parcel"] = json!(side);
    let banned = random_key();
    let body = json!({"banned_address": address_of(&banned)});
    let (status, body) = h
        .signed(KEY, "POST", "/scene-bans", &metadata, Some(body))
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let stored: String =
        sqlx::query_scalar("SELECT place_id FROM social.scene_bans WHERE banned_address = $1")
            .bind(address_of(&banned))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored, scene.parcel);

    let mut join = metadata.clone();
    join["signer"] = json!("dcl:explorer");
    join["realmName"] = json!("main");
    let (status, body) = h
        .signed(&banned, "POST", "/get-scene-adapter", &join, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = h
        .signed(&random_key(), "POST", "/get-scene-adapter", &join, None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    seed_access(
        &pool,
        &scene.place_id,
        Some(&room.room),
        chrono::Duration::days(1),
    )
    .await;
    let watch = json!({"location": side, "identity": "viewer"});
    let (status, body) = h
        .signed(
            &banned,
            "POST",
            "/cast/watcher-token",
            &viewer_metadata(),
            Some(watch),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

/// A key is for one scene room, and a redeploy gives the scene a new room:
/// the key made before is revoked when it is next read or used, as any
/// revoked key, and the next link is a key for the new room.
#[tokio::test]
async fn a_redeploy_revokes_the_key_of_the_old_scene_room() {
    let Some(pool) = scratch().await else { return };
    let (_, genesis, genesis_metadata) = seeded_scene(&pool).await;
    let (world, world_metadata) = seeded_world_scene(&pool).await;
    for (old, metadata) in [(genesis, genesis_metadata), (world, world_metadata)] {
        let before = authority_harness(&pool, &old, actor_policy(&pool, &[])).await;
        let key = stream_link(&before, KEY, &metadata).await;
        let (new, metadata) = redeployed(&old, &metadata);
        let h = authority_harness(&pool, &new, actor_policy(&pool, &[])).await;
        let streamer = connected_streamer(&before, &h, &key, &old.room).await;

        let (status, body) = h
            .signed(KEY, "GET", "/scene-stream-access", &metadata, None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{} {body}", old.room);
        assert_revoked(&h, &key, &old.room, &streamer).await;
        let renewed = stream_link(&h, KEY, &metadata).await;
        let room: String = sqlx::query_scalar(
            "SELECT room_id FROM social.scene_stream_access WHERE streaming_key = $1",
        )
        .bind(renewed)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(room, new.room);
    }
}

/// `DELETE /scene-admin` revokes the key the removed admin generated, and
/// tells the place's owner and its remaining admins as any revocation does;
/// the removal of another admin leaves the key alone.
#[tokio::test]
async fn removing_a_scene_admin_revokes_the_key_it_generated() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let social = Arc::new(StubDirectory::default());
    let policy = actor_policy(&pool, &[]);
    let h = harness_tuned(
        pool.clone(),
        Some(room),
        StubPolicy::default(),
        None,
        |state| {
            state.policy = Arc::new(policy);
            state.social = social.clone();
        },
    )
    .await;
    let (admin, other, kept) = (random_key(), random_key(), random_key());
    for admin in [&admin, &other, &kept] {
        scene_admin(&h, KEY, "POST", &metadata, admin).await;
    }
    let key = stream_link(&h, &admin, &metadata).await;
    let streamer = connected_streamer(&h, &h, &key, &scene.room).await;

    scene_admin(&h, KEY, "DELETE", &metadata, &other).await;
    assert!(key_is_active(&pool, &key).await);
    assert_eq!(streamer_token(&h, &key).await.0, StatusCode::OK);
    assert_eq!(h.livekit.connected(&scene.room), vec![streamer.clone()]);

    scene_admin(&h, KEY, "DELETE", &metadata, &admin).await;
    assert_revoked(&h, &key, &scene.room, &streamer).await;
    let told = social.streaming_notifications.lock();
    assert!(
        told.iter()
            .all(|notice| notice.kind == StreamingNotificationKind::KeyRevoke)
    );
    let mut recipients: Vec<String> = told.iter().map(|n| n.recipient.as_str().into()).collect();
    recipients.sort();
    let mut expected = vec![address_of(KEY), address_of(&kept)];
    expected.sort();
    assert_eq!(recipients, expected);
}

/// LiveKit answers a delete only when the ingress worker stopped the push,
/// which can take five seconds. The request that revokes does not wait for
/// it: the cleanup runs in a task of its own. The publishers leave and the
/// owner is told also when the delete fails, and the cleanup stays for the job.
#[tokio::test]
async fn a_slow_ingress_delete_delays_neither_the_request_nor_the_notice() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let social = Arc::new(StubDirectory::default());
    let policy = actor_policy(&pool, &[]);
    let tune = |state: &mut CommsState| {
        state.policy = Arc::new(policy);
        state.social = social.clone();
    };
    let h = harness_tuned(pool.clone(), Some(room), StubPolicy::default(), None, tune).await;
    let admin = random_key();
    scene_admin(&h, KEY, "POST", &metadata, &admin).await;
    let key = stream_link(&h, &admin, &metadata).await;
    connected_streamer(&h, &h, &key, &scene.room).await;

    h.livekit.slow_delete.store(true, Ordering::SeqCst);
    let asked = std::time::Instant::now();
    scene_admin(&h, KEY, "DELETE", &metadata, &admin).await;
    assert!(asked.elapsed().as_secs() < 3, "{:?}", asked.elapsed());
    assert!(!key_is_active(&pool, &key).await);
    settled(&pool, &scene.room).await;
    assert!(h.livekit.connected(&scene.room).is_empty());
    assert_eq!(social.streaming_notifications.lock().len(), 1);
    let retry = "SELECT attempts = 1 AND NOT ingress_deleted \
                 FROM social.scene_stream_cleanup WHERE place_id = $1";
    let retry: bool = sqlx::query_scalar(retry)
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(retry, "the job asks the ingress again");

    // LiveKit answers the retry: the cleanup ends, with no second notice.
    h.livekit.slow_delete.store(false, Ordering::SeqCst);
    let intent = sqlx::query_scalar("UPDATE social.scene_stream_cleanup SET due_at = timezone('UTC', now()) WHERE place_id = $1 RETURNING access_id")
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    crate::gatekeeper::streaming::drain_cleanup_for_test(&h.state, intent).await;
    assert_eq!(h.livekit.deleted_ingresses.load(Ordering::SeqCst), 2);
    let pending = "SELECT count(*) FROM social.scene_stream_cleanup WHERE place_id = $1";
    let pending: i64 = sqlx::query_scalar(pending)
        .bind(&scene.place_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending, 0);
    assert_eq!(social.streaming_notifications.lock().len(), 1);
}

/// A platform ban revokes the keys the banned wallet generated; lifting the
/// ban does not bring them back.
#[tokio::test]
async fn a_platform_ban_revokes_the_keys_of_the_banned_wallet_for_good() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let h = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    // A wallet of this test alone: the ban is a row every test reads.
    let admin = random_key();
    scene_admin(&h, KEY, "POST", &metadata, &admin).await;
    let key = stream_link(&h, &admin, &metadata).await;
    let streamer = connected_streamer(&h, &h, &key, &scene.room).await;

    let mut moderator = HeaderMap::new();
    moderator.insert("authorization", "Bearer mod-token".parse().unwrap());
    let path = format!("/users/{}/bans?moderator=alice.dcl", address_of(&admin));
    let (status, body) = h
        .send(
            "POST",
            &path,
            moderator.clone(),
            Some(json!({"reason": "spam"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_revoked(&h, &key, &scene.room, &streamer).await;

    let (status, body) = h.send("DELETE", &path, moderator, None).await;
    assert!(status.is_success(), "{body}");
    assert!(!key_is_active(&pool, &key).await);
    assert_eq!(streamer_token(&h, &key).await.0, StatusCode::UNAUTHORIZED);
}

/// A world grantee generated the key and the world's owner then removed the
/// grant: the key mints no publisher token, and asking for one revokes it.
#[tokio::test]
async fn a_key_mints_nothing_once_its_minter_lost_the_world_permission() {
    let Some(pool) = scratch().await else { return };
    let (room, metadata) = seeded_world_scene(&pool).await;
    let grantee = random_key();
    let granted = authority_harness(&pool, &room, actor_policy(&pool, &[&grantee])).await;
    let key = stream_link(&granted, &grantee, &metadata).await;
    let removed = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let streamer = connected_streamer(&granted, &removed, &key, &room.room).await;

    let (status, body) = streamer_token(&removed, &key).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, json!({"error": "Invalid or expired streaming token"}));
    assert_revoked(&removed, &key, &room.room, &streamer).await;
}

/// A world scene's admin holds the key through the wallet that granted it.
/// When that wallet loses the world, the next stream link is a new key and
/// the admin's key is revoked.
#[tokio::test]
async fn a_scene_admins_key_ends_when_its_granter_loses_the_world() {
    let Some(pool) = scratch().await else { return };
    let (room, metadata) = seeded_world_scene(&pool).await;
    let (grantee, admin) = (random_key(), random_key());
    let granted = authority_harness(&pool, &room, actor_policy(&pool, &[&grantee])).await;
    scene_admin(&granted, &grantee, "POST", &metadata, &admin).await;
    let key = stream_link(&granted, &admin, &metadata).await;
    let removed = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    connected_streamer(&granted, &removed, &key, &room.room).await;

    let replacement = stream_link(&removed, KEY, &metadata).await;
    assert_ne!(replacement, key);
    assert!(!key_is_active(&pool, &key).await);
    assert!(key_is_active(&pool, &replacement).await);
    settled(&pool, &room.room).await;
    assert_eq!(removed.livekit.connected(&room.room), Vec::<String>::new());
    assert_eq!(removed.livekit.deleted_ingresses.load(Ordering::SeqCst), 1);
    assert_eq!(
        streamer_token(&removed, &key).await.0,
        StatusCode::UNAUTHORIZED
    );
}

/// The periodic pass: a place whose owner changed (a LAND or NAME transfer
/// has no event here) loses the key the old owner generated. An authority
/// that cannot be read revokes nothing and mints nothing.
#[tokio::test]
async fn the_periodic_pass_revokes_a_key_whose_minter_lost_the_place() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let owned = authority_harness(&pool, &room, actor_policy(&pool, &[])).await;
    let key = stream_link(&owned, KEY, &metadata).await;

    let mut policy = actor_policy(&pool, &[]);
    policy.unavailable = true;
    let unreadable = authority_harness(&pool, &room, policy).await;
    recheck_keys(&unreadable.state, Keys::Place(&scene.place_id)).await;
    assert_eq!(
        streamer_token(&unreadable, &key).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(key_is_active(&pool, &key).await);

    recheck_keys(&owned.state, Keys::Place(&scene.place_id)).await;
    assert!(key_is_active(&pool, &key).await);

    // The new owner, whom the revocation tells.
    let owner: crate::access::LandOperators =
        serde_json::from_value(json!({"owner": address_of(OUTSIDER_KEY)})).unwrap();
    let policy = StubPolicy {
        land: Ok(Some(Arc::new(Some(owner)))),
        ..Default::default()
    };
    let transferred = harness_with(pool.clone(), Some(room), policy, None).await;
    let streamer = connected_streamer(&owned, &transferred, &key, &scene.room).await;
    // An imported key records no minter: it stays until its expiry.
    let minter = "UPDATE social.scene_stream_access SET generated_by = $2 WHERE streaming_key = $1";
    for (minter_of_key, kept) in [("", true), (&*address_of(KEY), false)] {
        let imported = sqlx::query(minter).bind(&key).bind(minter_of_key);
        imported.execute(&pool).await.unwrap();
        recheck_keys(&transferred.state, Keys::Place(&scene.place_id)).await;
        assert_eq!(key_is_active(&pool, &key).await, kept, "{minter_of_key}");
    }
    assert_revoked(&transferred, &key, &scene.room, &streamer).await;
}

/// The periodic pass moves its cursor with each key. A pass that is cut in
/// a slow check goes on with the next key, and the pass after the last page
/// starts again.
#[tokio::test]
async fn a_key_pass_that_is_cut_goes_on_with_the_next_key() {
    let Some(pool) = own_db().await else { return };
    let (scene, room, _) = seeded_scene(&pool).await;
    // The place has a new owner: each key that a pass checks is revoked.
    let owner: crate::access::LandOperators =
        serde_json::from_value(json!({"owner": address_of(OUTSIDER_KEY)})).unwrap();
    let policy = StubPolicy {
        land: Ok(Some(Arc::new(Some(owner)))),
        ..Default::default()
    };
    let h = harness_with(pool.clone(), Some(room), policy, None).await;
    let mut keys = Vec::new();
    for place in ["pass-1", "pass-2", "pass-3"] {
        keys.push(seed_access(&pool, place, Some(&scene.room), chrono::Duration::days(1)).await);
    }
    let active = || async {
        let mut active = Vec::new();
        for key in &keys {
            active.push(key_is_active(&pool, key).await);
        }
        active
    };
    let cursor = parking_lot::Mutex::new(String::new());
    let pass = || recheck_keys(&h.state, Keys::After(&cursor));

    // The row of the second key is locked: its revocation waits.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM social.scene_stream_access WHERE place_id = 'pass-2' FOR UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    let cut = tokio::time::timeout(std::time::Duration::from_secs(2), pass()).await;
    assert!(cut.is_err(), "the pass ended");
    assert_eq!(active().await, [false, true, true]);
    assert_eq!(*cursor.lock(), "pass-2");
    // The statement that waited can still run when the lock ends.
    held.rollback().await.unwrap();

    pass().await;
    assert!(!active().await[2], "the pass goes on");
    assert_eq!(*cursor.lock(), "", "the last page");
    pass().await;
    assert_eq!(active().await, [false, false, false]);
}

// ── stale keys by notification ──

use crate::gatekeeper::streaming::cast::{listen, recheck_notified};

/// A database of this test alone: a listener reads every notification of its
/// database.
async fn own_db() -> Option<PgPool> {
    crate::db::scratch::isolated_pool(8).await
}

/// A running listener: the payloads it has checked, in order.
struct Listening {
    checked: tokio::sync::mpsc::UnboundedReceiver<String>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Listening {
    /// The listener on `pool`'s database, past the full pass of its
    /// subscription: the gatekeeper's check with the state of `h`, or none.
    async fn start(pool: &PgPool, h: Option<&Harness>) -> Self {
        let (tx, checked) = tokio::sync::mpsc::unbounded_channel();
        let (pool, state) = (pool.clone(), h.map(|h| h.state.clone()));
        let task = tokio::spawn(async move {
            let (state, tx) = (&state, &tx);
            let check = |wake: String| async move {
                if let Some(state) = state {
                    recheck_notified(state, &wake).await;
                }
                let _ = tx.send(wake);
            };
            listen(&pool, check).await
        });
        let mut listening = Self { checked, task };
        assert_eq!(listening.next().await, "", "the pass of the subscription");
        listening
    }

    /// The next payload checked: a write is checked within this bound.
    async fn next(&mut self) -> String {
        let next = tokio::time::timeout(std::time::Duration::from_secs(3), self.checked.recv());
        next.await.expect("no check within 3 s").unwrap()
    }
}

/// The writes that announce a place, each on the place `$1` names: a world,
/// or the entity of a Genesis scene (the write on `content`).
const WRITES: [&str; 6] = [
    "WITH new AS (INSERT INTO content.deployments VALUES \
     (DEFAULT, '0x0', 'v3', 'scene', 'new' || $1, NULL, now(), '{}', now(), '[]') RETURNING id) \
     UPDATE content.deployments old SET deleter_deployment = new.id FROM new WHERE old.entity_id = $1",
    "INSERT INTO worlds.world_scenes VALUES ($1, 'new', '[]', '{}', '0x0', '{3,4}', 1)",
    "DELETE FROM worlds.world_scenes WHERE world_name = $1",
    "UPDATE worlds.worlds SET owner = '0x' || repeat('1', 40) WHERE name = $1",
    "DELETE FROM worlds.world_permissions WHERE world_name = $1",
    "INSERT INTO worlds.world_permission_parcels SELECT world_name, permission, address, '3,4' \
     FROM worlds.world_permissions WHERE world_name = $1",
];

/// The rows the [`WRITES`] of the place `name` change.
async fn seed_written(pool: &PgPool, world: bool, name: &str) {
    let rows: &[&'static str] = if world {
        &[
            "INSERT INTO worlds.worlds (name) VALUES ($1) ON CONFLICT DO NOTHING",
            "INSERT INTO worlds.world_scenes VALUES ($1, 'old', '[]', '{}', '0x0', '{3,4}', 1)",
            "INSERT INTO worlds.world_permissions VALUES ($1, 'streaming', '0x' || repeat('2', 40))",
        ]
    } else {
        &["INSERT INTO content.deployments VALUES \
           (DEFAULT, '0x0', 'v3', 'scene', $1, NULL, now(), '{}', now(), '[]')"]
    };
    for row in rows {
        sqlx::query(*row).bind(name).execute(pool).await.unwrap();
    }
}

/// A key that the next check of its place revokes: its scene was deployed
/// again and nothing announced it. The listener runs with the state that
/// knows the new deployment.
struct Stale {
    h: Harness,
    checks: Listening,
    key: String,
    room: String,
    streamer: String,
    /// What a write names the place by: the world, or the scene's entity.
    name: String,
}

async fn stale_key(pool: &PgPool, world: bool) -> Stale {
    let (old, metadata) = if world {
        seeded_world_scene(pool).await
    } else {
        let (_, room, metadata) = seeded_scene(pool).await;
        (room, metadata)
    };
    let name = match old.realm.world() {
        Some(world) => world.key().to_owned(),
        None => old.scene_id.as_ref().unwrap().to_string(),
    };
    seed_written(pool, world, &name).await;
    let before = authority_harness(pool, &old, actor_policy(pool, &[])).await;
    let (new, _) = redeployed(&old, &metadata);
    let h = authority_harness(pool, &new, actor_policy(pool, &[])).await;
    let checks = Listening::start(pool, Some(&h)).await;
    let key = stream_link(&before, KEY, &metadata).await;
    let streamer = connected_streamer(&before, &h, &key, &old.room).await;
    let room = old.room;
    Stale {
        h,
        checks,
        key,
        room,
        streamer,
        name,
    }
}

/// Each write that can make a key stale announces its place: the stale key
/// of that place is revoked with no request, and the same write on another
/// place leaves it.
#[tokio::test]
async fn a_notified_write_revokes_the_stale_key_of_its_place_alone() {
    let Some(pool) = own_db().await else { return };
    for write in WRITES {
        let world = write.contains("worlds.");
        let other = format!("other{}{}", tag(), if world { ".dcl.eth" } else { "" });
        seed_written(&pool, world, &other).await;
        let mut stale = stale_key(&pool, world).await;
        for name in [&other, &stale.name] {
            sqlx::query(write).bind(name).execute(&pool).await.unwrap();
            let wake = stale.checks.next().await;
            assert!(wake.ends_with(name.as_str()), "{write}: {wake}");
            let kept = key_is_active(&pool, &stale.key).await;
            assert_eq!(kept, *name == other, "{write}");
        }
        assert_revoked(&stale.h, &stale.key, &stale.room, &stale.streamer).await;
    }
}

/// PostgreSQL keeps no notification for a listener that is away: one whose
/// connection ended subscribes again and checks every key once.
#[tokio::test]
async fn a_listener_that_lost_its_connection_checks_every_key_once() {
    let Some(pool) = own_db().await else { return };
    let mut stale = stale_key(&pool, false).await;
    let ended: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE datname = current_database() AND query LIKE 'LISTEN%'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(ended, [true]);
    // The pass of the new subscription.
    assert_eq!(stale.checks.next().await, "");
    assert_revoked(&stale.h, &stale.key, &stale.room, &stale.streamer).await;
    notify(&pool, "world:after").await;
    // It listens again, after that one pass.
    assert_eq!(stale.checks.next().await, "world:after");
}

async fn notify(pool: &PgPool, payload: &str) {
    sqlx::query("SELECT pg_notify('world_authority', $1)")
        .bind(payload)
        .execute(pool)
        .await
        .unwrap();
}

/// A burst of notifications for one place ends with the checks of that place
/// and of the place announced after it.
#[tokio::test]
async fn a_burst_of_notifications_for_one_place_ends_with_its_check() {
    let Some(pool) = own_db().await else { return };
    let mut listening = Listening::start(&pool, None).await;
    for _ in 0..1000 {
        notify(&pool, "world:burst").await;
    }
    notify(&pool, "world:end").await;
    assert_eq!(listening.next().await, "world:burst");
    while listening.next().await != "world:end" {}
}

// ── a watcher banned since its token ──

/// A watcher token lives five minutes and the removal of a banned wallet
/// reads each room once, so a watcher banned since its token (from the
/// platform or from the scene) is removed when it joins, also on a join that
/// another one supersedes. Any other watcher stays.
#[tokio::test]
async fn a_watcher_banned_since_its_token_is_refused_on_join() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, _) = seeded_scene(&pool).await;
    let policy = StubPolicy {
        admin: PermissionDecision::Allowed,
        ..Default::default()
    };
    let h = harness_tuned(pool.clone(), Some(room), policy, None, |state| {
        state.settings.allow_local_preview = true;
    })
    .await;
    // A preview room: its joins write no scene metadata, and with
    // ALLOW_LOCAL_PREVIEW its bans are on the entity id.
    let room = format!("scene:preview:{}", scene.id);
    seed_access(
        &pool,
        &scene.place_id,
        Some(&room),
        chrono::Duration::days(1),
    )
    .await;
    let mut watchers = Vec::new();
    for _ in 0..3 {
        let key = random_key();
        let body = json!({"location": scene.parcel, "identity": "viewer"});
        let (status, body) = h
            .signed(
                &key,
                "POST",
                "/cast/watcher-token",
                &viewer_metadata(),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let wallet = Address::parse(&address_of(&key)).unwrap();
        watchers.push((wallet, body["identity"].as_str().unwrap().to_owned()));
    }
    let moderation = &h.state.moderation;
    moderation
        .create_ban(CreateBan {
            banned_address: watchers[1].0.clone(),
            banned_by: wallet().as_str().into(),
            reason: "abuse".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: None,
        })
        .await
        .unwrap();
    moderation
        .scene_ban(&scene.id, &watchers[2].0, &wallet(), &[], "Scene", None)
        .await
        .unwrap();
    for ((wallet, identity), stays) in watchers.iter().zip([true, false, false]) {
        // Each SID is a new physical session, despite the equal emission second.
        for sid in ["PA_b", "PA_a"] {
            let attributes = json!({"dcl.castWatcher": wallet.as_str()});
            assert_eq!(
                participant_joins(&h, &room, identity, attributes, sid).await,
                (StatusCode::OK, stays),
                "{identity} {sid}"
            );
        }
    }
}

/// A platform-banned wallet holds no Cast authority: the presenter routes
/// refuse a banned scene admin as the stream link does, before the admin
/// decision, and change nothing.
#[tokio::test]
async fn a_platform_banned_admin_cannot_read_or_change_presenters() {
    let Some(pool) = scratch().await else { return };
    let (scene, room, metadata) = seeded_scene(&pool).await;
    let h = harness(pool.clone(), Some(room), PermissionDecision::Allowed, None).await;
    seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (admin, other) = (random_key(), random_key());
    let presenters = "/cast/presenters";
    let (status, body) = h.signed(&admin, "GET", presenters, &metadata, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    h.state
        .moderation
        .create_ban(CreateBan {
            banned_address: Address::parse(&address_of(&admin)).unwrap(),
            banned_by: wallet().as_str().into(),
            reason: "abuse".into(),
            custom_message: None,
            banned_device_id: None,
            duration_ms: None,
        })
        .await
        .unwrap();
    let one = format!("{presenters}/stream:{}:{}", scene.place_id, Uuid::new_v4());
    for (method, path) in [("GET", presenters), ("PUT", &one), ("DELETE", &one)] {
        let (status, body) = h.signed(&admin, method, path, &metadata, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method}");
        assert_eq!(
            body,
            json!({"error": "Access denied, platform-banned user"})
        );
    }
    let (status, body) = h.signed(&other, "GET", presenters, &metadata, None).await;
    assert_eq!((status, body), (StatusCode::OK, json!({"presenters": []})));
}

/// Every extended holder of a place (LAND-document owner, operator, update
/// operator, update manager or approved-for-all address, lease holder, a
/// world-wide grantee) manages its stream access and Cast presenters and is
/// promoted on join, as upstream's `isSceneOwnerOrAdmin`; an outsider gets the
/// manager gate's refusal on every route, as does the lease holder on a place
/// outside its lease. The stub's grantees ignore parcels, so the world case
/// shows admission, not grant scoping.
#[tokio::test]
async fn extended_holders_manage_stream_access_and_cast_presenters() {
    use crate::gatekeeper::streaming::NOT_AUTHORIZED_TO_STREAM_MSG;
    use crate::gatekeeper::streaming::cast::{NOT_PRESENTER_ADMIN_MSG, NOT_STREAM_LINK_ADMIN_MSG};
    // A 500 or 503 from the presenter routes names its cause only in the
    // log, so a failure prints the warnings logged until then.
    let (logs, _capture) = crate::test_logs::LogBuffer::capture(tracing::Level::WARN);
    let _print = logs.print_on_panic();
    // Own database: a revocation whose delivery fails leaves a cleanup row another test's drain would pick up.
    let Some(database) =
        crate::db::scratch::OwnedDatabase::new("castholders", crate::db::scratch::Schema::Full, 8)
            .await
    else {
        return;
    };
    let pool = database.pool.clone();
    let holder = address_of(KEY);
    let lease_scene = genesis_scene();
    let (lease_url, lease_server) =
        lease_document(&checksummed(&holder), &lease_scene.parcel).await;

    let genesis = |scene: &Scene| {
        (
            resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel),
            scene_metadata(scene),
        )
    };
    let world = WorldName::parse(&format!("castholders{}.dcl.eth", tag())).unwrap();
    seed_world(&pool, &world).await;
    let world_scene = format!("bafkreiholders{}", tag());
    let world_place = format!("cast-holders-{}", tag());
    seed_place(
        &pool,
        &world_place,
        json!({"world": true, "world_name": world.display(), "positions": ["5,6"]}),
        "5,6",
    )
    .await;
    let world_metadata = json!({
        "signer": SCENE_SIGNER,
        "sceneId": world_scene,
        "parcel": "5,6",
        "realm": {"serverName": world.display(), "hostname": "worlds-content-server.example", "protocol": "v3"},
    });

    let mut cases = Vec::new();
    for (role, doc) in extended_land_roles(&holder) {
        let scene = genesis_scene();
        seed_genesis_place(&pool, &scene, None).await;
        cases.push((role, land_policy(doc), genesis(&scene), None));
    }
    seed_genesis_place(&pool, &lease_scene, None).await;
    cases.push((
        "lease holder",
        projection_policy(),
        genesis(&lease_scene),
        Some(lease_url.clone()),
    ));
    cases.push((
        "world grantee",
        StubPolicy {
            grantees: Ok([Address::parse(&holder).unwrap()].into_iter().collect()),
            ..projection_policy()
        },
        (
            resolved_room(RealmId::World(world.clone()), &world_scene, "5,6"),
            world_metadata,
        ),
        None,
    ));

    for (role, policy, (room, metadata), lease_url) in cases {
        let room_name = room.room.clone();
        let h = harness_tuned(pool.clone(), Some(room), policy, None, |state| {
            state.settings.lease_authorizations_url = lease_url;
        })
        .await;
        let outsider = async |method: &str, path: &str, message: &str| {
            let (status, body) = h.signed(OUTSIDER_KEY, method, path, &metadata, None).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{role}: outsider {method} {path}"
            );
            assert_eq!(
                body,
                json!({ "error": message }),
                "{role}: outsider {method} {path}"
            );
        };

        let access = "/scene-stream-access";
        outsider("GET", access, NOT_AUTHORIZED_TO_STREAM_MSG).await;
        let (status, body) = h.signed(KEY, "GET", access, &metadata, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{role}: {body}");
        outsider("POST", access, NOT_AUTHORIZED_TO_STREAM_MSG).await;
        let (status, body) = h.signed(KEY, "POST", access, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
        outsider("PUT", access, NOT_AUTHORIZED_TO_STREAM_MSG).await;
        let (status, body) = h.signed(KEY, "PUT", access, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "{role} reset: {body}");
        // The reset leaves the replaced key's cleanup to a task of its own,
        // and that cleanup edits this room's presenters too: a presenter
        // edit while it runs can find the room's stored state changed.
        settled(&pool, &room_name).await;

        let link = "/cast/generate-stream-link";
        outsider("GET", link, NOT_STREAM_LINK_ADMIN_MSG).await;
        let (status, body) = h.signed(KEY, "GET", link, &metadata, None).await;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");

        let presenter = format!("/cast/presenters/{}", address_of(&random_key()));
        for (method, path) in [
            ("GET", "/cast/presenters"),
            ("PUT", presenter.as_str()),
            ("DELETE", presenter.as_str()),
        ] {
            outsider(method, path, NOT_PRESENTER_ADMIN_MSG).await;
            let (status, body) = h.signed(KEY, method, path, &metadata, None).await;
            assert_eq!(status, StatusCode::OK, "{role} {method} {path}: {body}");
        }

        let add = crate::gatekeeper::streaming::cast::add_admin_presenter_on_join;
        let stranger = Address::parse(&address_of(OUTSIDER_KEY)).unwrap();
        assert!(
            !add(&h.state, &room_name, &stranger, None).await.unwrap(),
            "{role}"
        );
        let joined = Address::parse(&holder).unwrap();
        assert!(
            add(&h.state, &room_name, &joined, None).await.unwrap(),
            "{role}"
        );

        // A revocation skips the ban checks but not the manager gate.
        outsider("DELETE", access, NOT_AUTHORIZED_TO_STREAM_MSG).await;
        let (status, body) = h.signed(KEY, "DELETE", access, &metadata, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{role}: {body}");
    }

    // The lease holder is refused on a place outside its lease document.
    let unleased = genesis_scene();
    seed_genesis_place(&pool, &unleased, None).await;
    let (room, metadata) = genesis(&unleased);
    // An active stream, so the presenter route reaches its gate.
    seed_access(
        &pool,
        &unleased.place_id,
        Some(&room.room),
        chrono::Duration::hours(1),
    )
    .await;
    let h = harness_tuned(
        pool.clone(),
        Some(room),
        StubPolicy::default(),
        None,
        |state| {
            state.settings.lease_authorizations_url = Some(lease_url);
        },
    )
    .await;
    // A readable document fills the harness's lease cache, so the gate refuses from it.
    let leases = crate::gatekeeper::admission::scene::try_get_lease_holders_for_parcels;
    let leased = leases(&h.state, std::slice::from_ref(&lease_scene.parcel))
        .await
        .unwrap();
    assert!(leased.contains(&holder), "{leased:?}");
    let unleased_holders = leases(&h.state, std::slice::from_ref(&unleased.parcel))
        .await
        .unwrap();
    assert!(unleased_holders.is_empty(), "{unleased_holders:?}");
    let presenter = format!("/cast/presenters/{}", address_of(&random_key()));
    for (method, path, message) in [
        ("GET", "/scene-stream-access", NOT_AUTHORIZED_TO_STREAM_MSG),
        ("POST", "/scene-stream-access", NOT_AUTHORIZED_TO_STREAM_MSG),
        ("PUT", "/scene-stream-access", NOT_AUTHORIZED_TO_STREAM_MSG),
        (
            "GET",
            "/cast/generate-stream-link",
            NOT_STREAM_LINK_ADMIN_MSG,
        ),
        ("GET", "/cast/presenters", NOT_PRESENTER_ADMIN_MSG),
        ("PUT", presenter.as_str(), NOT_PRESENTER_ADMIN_MSG),
        ("DELETE", presenter.as_str(), NOT_PRESENTER_ADMIN_MSG),
        (
            "DELETE",
            "/scene-stream-access",
            NOT_AUTHORIZED_TO_STREAM_MSG,
        ),
    ] {
        let (status, body) = h.signed(KEY, method, path, &metadata, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "unleased {method} {path}");
        assert_eq!(
            body,
            json!({ "error": message }),
            "unleased {method} {path}"
        );
    }
    let add = crate::gatekeeper::streaming::cast::add_admin_presenter_on_join;
    let joined = Address::parse(&holder).unwrap();
    assert!(!add(&h.state, &unleased.room, &joined, None).await.unwrap());
    lease_server.abort();
    database.drop().await;
}

/// A concurrent edit invalidates an earlier provider observation; an explicit
/// retry preserves both replicas' facts, and full readback repairs late writes.
#[tokio::test]
async fn presenter_facts_survive_two_replicas_restart_and_late_projection() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .set_metadata(&room, json!({"unowned":"kept","presenters":["seed"]}));
    let second = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut b = comms_state(second.clone(), Settings::for_tests());
    b.livekit.api_url = h.state.livekit.api_url.clone();
    let b = Arc::new(b);
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    // B captures this revision before CreateRoom. A then commits an edit while
    // B's same-SID response is held, so B must reject its stale observation.
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.create_gate.lock() = Some(gate.clone());
    let (state, target) = (b.clone(), room.clone());
    let pending =
        tokio::spawn(async move { metadata::edit(&state, &target, "second", true).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        h.livekit.create_started.notified(),
    )
    .await
    .unwrap();
    metadata::edit(&h.state, &room, "first", true)
        .await
        .unwrap();
    gate.notify_one();
    assert_eq!(pending.await.unwrap().unwrap_err().code, 503);
    let mut facts = metadata::list(&second, &room, "RM_cast").await.unwrap();
    facts.sort();
    assert_eq!(facts, vec!["first", "seed"]);
    // The caller explicitly retries after the conflict against the new
    // revision. No stale observation may grant "second" on its own.
    metadata::edit(&b, &room, "second", true).await.unwrap();
    let mut facts = metadata::list(&second, &room, "RM_cast").await.unwrap();
    facts.sort();
    assert_eq!(facts, vec!["first", "second", "seed"]);
    // This stands for a previously dispatched provider write completing late.
    h.livekit
        .set_metadata(&room, json!({"unowned":"kept","presenters":["seed"]}));
    metadata::project(&b, &room, None).await.unwrap();
    assert_eq!(h.livekit.metadata(&room)["unowned"], "kept");
    assert_eq!(
        h.livekit.metadata(&room)["presenters"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    second.close().await;
    let restarted = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    assert!(
        metadata::is_presenter(&restarted, &room, "RM_cast", "FIRST")
            .await
            .unwrap()
    );
    // A new physical incarnation cannot import the stale copied presenter array.
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_successor".into());
    assert!(metadata::project(&h.state, &room, None).await.is_err());
    assert!(
        metadata::is_presenter(&restarted, &room, "RM_cast", "first")
            .await
            .unwrap()
    );
    let identity = wallet().to_string();
    h.livekit
        .join_session(&room, &identity, 100, "PA_successor");
    let (receipt, _) = presenter_join_receipt(
        &h.state,
        &room,
        &identity,
        "PA_successor",
        Some("RM_successor"),
        100,
    )
    .await;
    crate::gatekeeper::moderation::maintenance::initialize_room(
        &h.state,
        &room,
        Some("RM_successor"),
        Some((receipt.session.as_ref().unwrap(), &identity)),
    )
    .await
    .unwrap();
    assert!(
        metadata::list(&restarted, &room, "RM_successor")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !metadata::is_presenter(&restarted, &room, "RM_cast", "first")
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([]));
    restarted.close().await;
}

#[tokio::test]
async fn failed_projection_retains_facts_and_captured_admin_lookup_cannot_undo_demotion() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit.set_metadata(&room, json!({"presenters":[]}));
    h.livekit.fail_metadata.store(true, Ordering::SeqCst);
    assert!(
        metadata::edit(&h.state, &room, "presenter", true)
            .await
            .is_err()
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", "presenter")
            .await
            .unwrap()
    );
    let pending: bool = sqlx::query_scalar(
        "SELECT revision>applied_revision FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending);
    h.livekit.fail_metadata.store(false, Ordering::SeqCst);
    metadata::project(&h.state, &room, None).await.unwrap();
    let capture = metadata::admission_revision(&h.state, &room, "presenter")
        .await
        .unwrap()
        .unwrap();
    metadata::edit(&h.state, &room, "presenter", false)
        .await
        .unwrap();
    metadata::finish_admission(&h.state, &room, "presenter", &capture)
        .await
        .unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", "presenter")
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([]));
}

async fn presenter_join_receipt(
    state: &CommsState,
    room: &str,
    identity: &str,
    sid: &str,
    room_sid: Option<&str>,
    at: i64,
) -> (crate::gatekeeper::webhook::durable::Receipt, Uuid) {
    use crate::gatekeeper::webhook::{ValidatedEvent, durable};
    let mut value = json!({"id":Uuid::new_v4().to_string(),"event":"participant_joined","createdAt":at,"room":{"name":room},"participant":{"identity":identity,"sid":sid}});
    if let Some(room_sid) = room_sid {
        value["room"]["sid"] = json!(room_sid);
    }
    let event = ValidatedEvent::parse(&value).unwrap();
    durable::admit(state, &event, crate::casts::unix_secs() + 300)
        .await
        .unwrap();
    let receipt = durable::claim(&state.pool, &event.id)
        .await
        .unwrap()
        .unwrap();
    let attempt = durable::start_effect(&state.pool, &receipt, "cast_join", false)
        .await
        .unwrap()
        .unwrap();
    (receipt, attempt)
}

#[tokio::test]
async fn manual_demotion_fences_admitted_and_physically_observed_pending_joins() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    for joining_state in [json!("ACTIVE"), json!("JOINED"), json!(1)] {
        let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
        let room = format!("scene:preview:{}", tag());
        let place = format!("presenter-{}", tag());
        let key = seed_access(&pool, &place, Some(&room), chrono::Duration::days(1)).await;
        let access: Uuid =
            sqlx::query_scalar("SELECT id FROM social.scene_stream_access WHERE streaming_key=$1")
                .bind(key)
                .fetch_one(&pool)
                .await
                .unwrap();
        let identity = format!("stream:{place}:{access}:{}", Uuid::new_v4());
        h.livekit
            .set_metadata(&room, json!({"presenters":[identity]}));
        let (a, a_attempt) =
            presenter_join_receipt(&h.state, &room, &identity, "PA_A", Some("RM_cast"), 100).await;
        // B connected before the operator's edit, but its webhook has not arrived.
        h.livekit.join(&room, &identity, 101);
        h.livekit.join_session(&room, &identity, 101, "PA_B");
        h.livekit
            .participant_states
            .lock()
            .insert("PA_B".into(), joining_state);
        metadata::edit(&h.state, &room, &identity, false)
            .await
            .unwrap();
        let add = |mut ids: Vec<String>| {
            ids.push(identity.clone());
            ids
        };
        metadata::rewrite(
            &h.state,
            &room,
            Some((a.session.as_ref().unwrap(), &identity, a_attempt)),
            add,
        )
        .await
        .unwrap();
        assert!(
            !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
                .await
                .unwrap()
        );
        // The operator saw B before this state transition and its delayed webhook.
        h.livekit
            .participant_states
            .lock()
            .insert("PA_B".into(), json!("ACTIVE"));
        let (b, b_attempt) =
            presenter_join_receipt(&h.state, &room, &identity, "PA_B", Some("RM_cast"), 101).await;
        metadata::rewrite(
            &h.state,
            &room,
            Some((b.session.as_ref().unwrap(), &identity, b_attempt)),
            add,
        )
        .await
        .unwrap();
        assert!(
            !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
                .await
                .unwrap()
        );
        // A fresh signature and event id for B remain a duplicate session and
        // cannot undo the committed SQL demotion through the real webhook route.
        let body=json!({"id":Uuid::new_v4().to_string(),"event":"participant_joined","createdAt":101,"room":{"name":room,"sid":"RM_cast"},"participant":{"identity":identity,"sid":"PA_B"}}).to_string();
        let jwt = crate::gatekeeper::webhook::test_support::webhook_jwt(
            body.as_bytes(),
            &h.state.livekit.api_key,
            &h.state.livekit.api_secret,
        );
        assert_eq!(
            post_webhook(&h.app, Some(&jwt), body.as_bytes()).await,
            StatusCode::OK
        );
        assert!(
            !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
                .await
                .unwrap()
        );
        // A genuinely subsequent participant SID can regain the eligible grant.
        h.livekit.join_session(&room, &identity, 101, "PA_C");
        let (c, c_attempt) =
            presenter_join_receipt(&h.state, &room, &identity, "PA_C", Some("RM_cast"), 102).await;
        metadata::rewrite(
            &h.state,
            &room,
            Some((c.session.as_ref().unwrap(), &identity, c_attempt)),
            add,
        )
        .await
        .unwrap();
        assert!(
            metadata::is_presenter(&pool, &room, "RM_cast", &identity)
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn legacy_join_requires_established_binding_and_leave_keeps_exact_binding() {
    use crate::gatekeeper::{
        room_metadata as metadata,
        webhook::{ValidatedEvent, durable},
    };
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let identity = wallet().to_string();
    h.livekit.set_metadata(&room, json!({"presenters":[]}));
    let (absent, attempt) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_absent", None, 100).await;
    let unknown = metadata::rewrite(
        &h.state,
        &room,
        Some((absent.session.as_ref().unwrap(), &identity, attempt)),
        |mut ids| {
            ids.push(identity.clone());
            ids
        },
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.code, 503);
    let superseded:bool=sqlx::query_scalar("SELECT superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='cast_join'")
        .bind(&absent.event.id).fetch_one(&pool).await.unwrap();
    assert!(!superseded, "unknown historical binding remains pending");
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
            .await
            .unwrap()
    );
    h.livekit.join(&room, &identity, 101);
    h.livekit.join_session(&room, &identity, 101, "PA_live");
    let (joined, attempt) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_live", Some("RM_cast"), 101).await;
    metadata::rewrite(
        &h.state,
        &room,
        Some((joined.session.as_ref().unwrap(), &identity, attempt)),
        |mut ids| {
            ids.push(identity.clone());
            ids
        },
    )
    .await
    .unwrap();
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", &identity)
            .await
            .unwrap()
    );
    let event=ValidatedEvent::parse(&json!({"id":Uuid::new_v4().to_string(),"event":"participant_left","createdAt":102,"room":{"name":room},"participant":{"identity":identity,"sid":"PA_live"}})).unwrap();
    durable::admit(&h.state, &event, crate::casts::unix_secs() + 300)
        .await
        .unwrap();
    let receipt = durable::claim(&pool, &event.id).await.unwrap().unwrap();
    let attempt = durable::start_effect(&pool, &receipt, "cast_leave", false)
        .await
        .unwrap()
        .unwrap();
    metadata::rewrite(
        &h.state,
        &room,
        Some((receipt.session.as_ref().unwrap(), &identity, attempt)),
        |ids| ids.into_iter().filter(|id| id != &identity).collect(),
    )
    .await
    .unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn metadata_repair_restores_mixed_edits_after_expired_claim_and_late_old_rpc() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let resolved = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness(
        pool.clone(),
        Some(resolved.clone()),
        PermissionDecision::Allowed,
        None,
    )
    .await;
    h.livekit
        .set_metadata(&scene.room, json!({"other":"kept","presenters":[]}));
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.metadata_gate.lock() = Some(gate.clone());
    let state = h.state.clone();
    let room = scene.room.clone();
    let old = tokio::spawn(async move { metadata::edit(&state, &room, "first", true).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        h.livekit.metadata_started.notified(),
    )
    .await
    .unwrap();
    // This distinct one-slot process can read and commit while A's provider RPC
    // is paused, proving the claim does not retain A's SQL transaction.
    let second = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let mut b = comms_state(second.clone(), Settings::for_tests());
    b.livekit.api_url = h.state.livekit.api_url.clone();
    b.policy = Arc::new(projection_policy());
    b.scenes = Arc::new(StubScenes {
        room: Ok(resolved),
        scene: Ok(None),
    });
    let admin = wallet().to_string();
    let banned = wallet().to_string();
    let mut tx = second.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO social.scene_admins(place_id,admin_address,added_by) VALUES($1,$2,$3)",
    )
    .bind(&scene.parcel)
    .bind(&admin)
    .bind(PROJECTION_OWNER)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES($1,$2,$3)",
    )
    .bind(&scene.parcel)
    .bind(&banned)
    .bind(PROJECTION_OWNER)
    .execute(&mut *tx)
    .await
    .unwrap();
    // Simulate lease time elapsing while the first process/provider is paused.
    sqlx::query("UPDATE social.room_metadata_projection SET claim_until=now()-interval '1 second' WHERE room_name=$1")
        .bind(&scene.room).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    metadata::edit(&b, &scene.room, "second", true)
        .await
        .unwrap();
    let desired = h.livekit.metadata(&scene.room);
    assert_eq!(desired["presenters"], json!(["first", "second"]));
    assert_eq!(desired["bannedAddresses"], json!([banned]));
    assert!(
        desired["sceneAdmins"]
            .as_array()
            .unwrap()
            .contains(&json!(admin))
    );
    assert!(
        desired["sceneAdmins"]
            .as_array()
            .unwrap()
            .contains(&json!(PROJECTION_OWNER))
    );
    gate.notify_one();
    old.await.unwrap().unwrap();
    assert_eq!(
        h.livekit.metadata(&scene.room)["presenters"],
        json!(["first"]),
        "the old RPC actually overwrote the acknowledged newer projection"
    );
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    let began = std::time::Instant::now();
    metadata::spawn_recovery(&h.state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while h.livekit.metadata(&scene.room) != desired {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("inventory repair rechecks an apparently successful room with fleet jobs disabled");
    eprintln!(
        "metadata_repair scopes=1 replicas=2 observed_repair_ms={}",
        began.elapsed().as_millis()
    );
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
    assert_eq!(h.livekit.metadata(&scene.room)["other"], "kept");
    second.close().await;
}

#[tokio::test]
async fn presenter_order_and_automatic_pruning_do_not_accumulate_token_tombstones() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .set_metadata(&room, json!({"presenters":["first","second"]}));
    metadata::edit(&h.state, &room, "first", false)
        .await
        .unwrap();
    metadata::edit(&h.state, &room, "first", true)
        .await
        .unwrap();
    assert_eq!(
        metadata::list(&pool, &room, "RM_cast").await.unwrap(),
        vec!["second", "first"]
    );
    metadata::rewrite(&h.state, &room, None, |current| {
        current.into_iter().filter(|id| id != "second").collect()
    })
    .await
    .unwrap();
    let retained: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.room_presenters WHERE room_name=$1 AND identity='second'",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        retained, 0,
        "an automatically pruned seed/token needs no permanent tombstone"
    );
    assert_eq!(
        metadata::list(&pool, &room, "RM_cast").await.unwrap(),
        vec!["first"]
    );
}

#[tokio::test]
async fn stored_room_absence_or_changed_sid_cannot_erase_presenter_authority() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_B".into());
    h.livekit
        .set_metadata(&room, json!({"presenters":["retained"]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    h.livekit.rooms.lock().remove(&room);
    assert_eq!(
        metadata::project(&h.state, &room, None)
            .await
            .unwrap_err()
            .code,
        503
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_B", "retained")
            .await
            .unwrap()
    );
    h.livekit
        .set_metadata(&room, json!({"presenters":["copied-old"]}));
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_A".into());
    assert_eq!(
        metadata::project(&h.state, &room, None)
            .await
            .unwrap_err()
            .code,
        503
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_B", "retained")
            .await
            .unwrap()
    );

    // No webhook authority existed when the signed old A event arrived. Its
    // valid proof alone cannot establish a successor to the existing B facts.
    let identity = wallet().to_string();
    h.livekit.join_session(&room, &identity, 101, "PA_B");
    let (old, _) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_A", Some("RM_A"), 100).await;
    let initialize = crate::gatekeeper::moderation::maintenance::initialize_room;
    assert_eq!(
        initialize(
            &h.state,
            &room,
            Some("RM_A"),
            Some((old.session.as_ref().unwrap(), &identity))
        )
        .await
        .unwrap_err()
        .code,
        503
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_B", "retained")
            .await
            .unwrap()
    );

    // JOINED suffices only for demotion suppression, never successor proof.
    h.livekit.join_session(&room, &identity, 101, "PA_A");
    h.livekit
        .participant_states
        .lock()
        .insert("PA_A".into(), json!("JOINED"));
    assert_eq!(
        initialize(
            &h.state,
            &room,
            Some("RM_A"),
            Some((old.session.as_ref().unwrap(), &identity))
        )
        .await
        .unwrap_err()
        .code,
        503
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_B", "retained")
            .await
            .unwrap()
    );

    // An actually active new PA plus its signed RM can establish C. The stored
    // copied array is never imported over a previously established projection.
    h.livekit.join_session(&room, &identity, 102, "PA_C");
    let (new, _) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_C", Some("RM_C"), 102).await;
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_C".into());
    initialize(
        &h.state,
        &room,
        Some("RM_C"),
        Some((new.session.as_ref().unwrap(), &identity)),
    )
    .await
    .unwrap();
    assert!(
        metadata::list(&pool, &room, "RM_C")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_B", "retained")
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([]));
}

#[tokio::test]
async fn presenter_successor_rechecks_projection_and_session_after_active_observation() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    for session_changes in [false, true] {
        let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
        let room = format!("scene:preview:{}", tag());
        let identity = wallet().to_string();
        h.livekit
            .room_sids
            .lock()
            .insert(room.clone(), "RM_B".into());
        h.livekit
            .set_metadata(&room, json!({"presenters":["retained"]}));
        metadata::observe(&h.state, &room, None, true)
            .await
            .unwrap();
        h.livekit.join_session(&room, &identity, 100, "PA_A");
        let (first, _) =
            presenter_join_receipt(&h.state, &room, &identity, "PA_A", Some("RM_A"), 100).await;
        let proof = first.session.unwrap();
        let gate = Arc::new(tokio::sync::Notify::new());
        *h.livekit.participants_gate.lock() = Some(gate.clone());
        let state = h.state.clone();
        let candidate = identity.clone();
        let attempt =
            tokio::spawn(async move { metadata::prepare_join(&state, &proof, &candidate).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            h.livekit.participants_started.notified(),
        )
        .await
        .unwrap();
        if session_changes {
            h.livekit.join_session(&room, &identity, 101, "PA_B");
            presenter_join_receipt(&h.state, &room, &identity, "PA_B", Some("RM_B"), 101).await;
        } else {
            metadata::edit(&h.state, &room, "later-edit", true)
                .await
                .unwrap();
        }
        gate.notify_one();
        let result = attempt.await.unwrap();
        if session_changes {
            assert!(
                !result.unwrap(),
                "the previous session can no longer establish authority"
            );
        } else {
            assert_eq!(
                result.unwrap_err().code,
                503,
                "a changed projection invalidates the captured observation"
            );
            assert!(
                metadata::is_presenter(&pool, &room, "RM_B", "later-edit")
                    .await
                    .unwrap()
            );
        }
        assert!(
            metadata::is_presenter(&pool, &room, "RM_B", "retained")
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn unknown_live_read_capability_keeps_demotion_and_successor_pending() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness_tuned(pool.clone(), None, projection_policy(), None, |state| {
        state.settings.livekit_live_participants_api_url = None;
    })
    .await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .set_metadata(&room, json!({"presenters":["retained"]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    assert_eq!(
        metadata::edit(&h.state, &room, "retained", false)
            .await
            .unwrap_err()
            .code,
        503
    );
    let identity = wallet().to_string();
    h.livekit.join_session(&room, &identity, 100, "PA_new");
    let (receipt, _) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_new", Some("RM_new"), 100).await;
    assert_eq!(
        metadata::prepare_join(&h.state, receipt.session.as_ref().unwrap(), &identity)
            .await
            .unwrap_err()
            .code,
        503
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", "retained")
            .await
            .unwrap()
    );
}

async fn seed_presenter_credential(pool: &PgPool, room: &str, id: Uuid) {
    sqlx::query("INSERT INTO social.scene_stream_access(id,place_id,streaming_url,streaming_key,room_id,generated_by,created_at,expiration_time,active) VALUES($1,$2,'rtmp://ingress.example/live',$2,$3,$4,timezone('UTC',now()),timezone('UTC',now())+interval '1 hour',true)")
        .bind(id).bind(format!("presenter-{id}")).bind(room).bind(address_of(KEY)).execute(pool).await.unwrap();
}

#[tokio::test]
async fn credential_revocation_prunes_sql_with_missing_inventory_and_repairs_a_late_projection() {
    use crate::gatekeeper::{room_metadata as metadata, streaming::cast::evict_revoked_publishers};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let revoked = Uuid::new_v4();
    let replacement = Uuid::new_v4();
    let old = format!("stream:place:{revoked}:{}", Uuid::new_v4());
    let kept = format!("stream:place:{replacement}:{}", Uuid::new_v4());
    let moderator = wallet().to_string();
    seed_presenter_credential(&pool, &room, revoked).await;
    h.livekit
        .set_metadata(&room, json!({"presenters":[old],"other":"retained"}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    sqlx::query("UPDATE social.scene_stream_access SET active=false WHERE id=$1")
        .bind(revoked)
        .execute(&pool)
        .await
        .unwrap();
    seed_presenter_credential(&pool, &room, replacement).await;
    metadata::edit(&h.state, &room, &kept, true).await.unwrap();
    metadata::edit(&h.state, &room, &moderator, true)
        .await
        .unwrap();
    h.livekit.join(&room, &old, 100);
    h.livekit.join(&room, &kept, 100);
    // Capture a real old projection request, then let the room close (inventory
    // omits it, nobody is in it) while its in-flight UpdateRoomMetadata remains delayed.
    h.livekit.set_metadata(&room, json!({"other":"retained"}));
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.metadata_gate.lock() = Some(gate.clone());
    let state = h.state.clone();
    let target = room.clone();
    let stale = tokio::spawn(async move { metadata::project(&state, &target, None).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        h.livekit.metadata_started.notified(),
    )
    .await
    .unwrap();
    h.livekit.rooms.lock().remove(&room);
    h.livekit.participants.lock().remove(&room);
    evict_revoked_publishers(&h.state, &room, revoked)
        .await
        .unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &old)
            .await
            .unwrap()
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", &kept)
            .await
            .unwrap()
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", &moderator)
            .await
            .unwrap()
    );
    assert!(h.livekit.connected(&room).is_empty());
    let pending: bool = sqlx::query_scalar(
        "SELECT revision>applied_revision FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        pending,
        "derived repair is retained independently of credential cleanup"
    );
    gate.notify_one();
    stale.await.unwrap().unwrap();
    assert!(
        h.livekit.metadata(&room)["presenters"]
            .as_array()
            .unwrap()
            .contains(&json!(old))
    );
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &old)
            .await
            .unwrap(),
        "stale metadata cannot restore SQL authority"
    );
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    metadata::spawn_recovery(&h.state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(4), async {
        loop {
            let projected = h.livekit.metadata(&room);
            let complete: bool = sqlx::query_scalar("SELECT revision=applied_revision AND claim_id IS NULL FROM social.room_metadata_projection WHERE room_name=$1")
                .bind(&room).fetch_one(&pool).await.unwrap();
            if complete && projected["presenters"] == json!([kept,moderator]) { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert_eq!(h.livekit.metadata(&room)["other"], "retained");
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
}

/// The Cast room of a replaced scene version: LiveKit no longer lists it, so its revoked
/// publishers are gone and cleanup completes without reading its participants.
#[tokio::test]
async fn revocation_in_an_unlisted_room_completes_without_a_participant_read() {
    use crate::gatekeeper::{room_metadata as metadata, streaming::cast::evict_revoked_publishers};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let revoked = Uuid::new_v4();
    let old = format!("stream:place:{revoked}:{}", Uuid::new_v4());
    seed_presenter_credential(&pool, &room, revoked).await;
    h.livekit.set_metadata(&room, json!({"presenters":[old]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    sqlx::query("UPDATE social.scene_stream_access SET active=false WHERE id=$1")
        .bind(revoked)
        .execute(&pool)
        .await
        .unwrap();
    h.livekit.rooms.lock().remove(&room);
    let reads = h.livekit.participant_reads.load(Ordering::SeqCst);
    evict_revoked_publishers(&h.state, &room, revoked)
        .await
        .unwrap();
    assert_eq!(h.livekit.participant_reads.load(Ordering::SeqCst), reads);
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &old)
            .await
            .unwrap()
    );
    // A listed room is still read, and a revoked publisher in it removed.
    h.livekit.join(&room, &old, 100);
    evict_revoked_publishers(&h.state, &room, revoked)
        .await
        .unwrap();
    assert!(h.livekit.participant_reads.load(Ordering::SeqCst) > reads);
    assert!(h.livekit.connected(&room).is_empty());
}

/// A listed room no node answers for (its node stopped without closing it) keeps the cleanup
/// failing, so it retries.
#[tokio::test]
async fn revocation_in_a_listed_room_no_node_answers_for_stays_retryable() {
    use crate::gatekeeper::streaming::cast::evict_revoked_publishers;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let revoked = Uuid::new_v4();
    seed_presenter_credential(&pool, &room, revoked).await;
    h.livekit.set_metadata(&room, json!({}));
    *h.livekit.list_unhosted.lock() = Some(room.clone());
    let error = evict_revoked_publishers(&h.state, &room, revoked)
        .await
        .unwrap_err();
    assert!(error.message.contains("503"), "{}", error.message);
}

#[tokio::test]
async fn a_new_credential_grant_survives_an_older_cleanup_observation() {
    use crate::gatekeeper::{room_metadata as metadata, streaming::cast::evict_revoked_publishers};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let old_id = Uuid::new_v4();
    let old = format!("stream:place:{old_id}:{}", Uuid::new_v4());
    let new_id = Uuid::new_v4();
    let new = format!("stream:place:{new_id}:{}", Uuid::new_v4());
    seed_presenter_credential(&pool, &room, old_id).await;
    h.livekit.set_metadata(&room, json!({"presenters":[old]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    h.livekit.join(&room, &old, 100);
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.participants_gate.lock() = Some(gate.clone());
    let state = h.state.clone();
    let target = room.clone();
    let cleanup =
        tokio::spawn(async move { evict_revoked_publishers(&state, &target, old_id).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        h.livekit.participants_started.notified(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE social.scene_stream_access SET active=false WHERE id=$1")
        .bind(old_id)
        .execute(&pool)
        .await
        .unwrap();
    seed_presenter_credential(&pool, &room, new_id).await;
    metadata::edit(&h.state, &room, &new, true).await.unwrap();
    h.livekit.join(&room, &new, 101);
    gate.notify_one();
    cleanup.await.unwrap().unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &old)
            .await
            .unwrap()
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", &new)
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.connected(&room), vec![new.clone()]);
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([new]));

    // A failed physical kick must still close SQL authority and report failure
    // so the durable credential cleanup retries the remaining safety work.
    h.livekit.fail_participants.store(true, Ordering::SeqCst);
    assert!(
        evict_revoked_publishers(&h.state, &room, new_id)
            .await
            .is_err()
    );
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &new)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn an_unconfigured_removal_worker_prunes_known_grants_but_retains_physical_cleanup() {
    use crate::gatekeeper::{room_metadata as metadata, streaming};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let place = format!("removed-{}", tag());
    let key = seed_access(&pool, &place, Some(&room), chrono::Duration::hours(1)).await;
    let access: Uuid = sqlx::query_scalar(
        "UPDATE social.scene_stream_access SET ingress_id=NULL WHERE streaming_key=$1 RETURNING id",
    )
    .bind(&key)
    .fetch_one(&pool)
    .await
    .unwrap();
    let publisher = format!("stream:{place}:{access}:{}", Uuid::new_v4());
    h.livekit
        .set_metadata(&room, json!({"presenters":[publisher]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    h.livekit.join(&room, &publisher, 100);
    let mut tx = pool.begin().await.unwrap();
    let ended = streaming::end_removed_place(&mut tx, &place, None, chrono::Utc::now().naive_utc())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(ended, vec![access]);
    let mut disabled = comms_state(pool.clone(), Settings::for_tests());
    disabled.livekit.configured = false;
    // Keep the real fixture URL so an accidental provider call would alter its
    // physical participant or metadata and be visible below.
    disabled.livekit.api_url = h.state.livekit.api_url.clone();
    streaming::settle_cleanup(&Arc::new(disabled), access, &place);
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let retried: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM social.scene_stream_cleanup WHERE access_id=$1 AND attempts>0 AND claim_token IS NULL)")
                .bind(access).fetch_one(&pool).await.unwrap();
            if retried { break; }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &publisher)
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.connected(&room), vec![publisher.clone()]);
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([publisher]));
    let pending: bool = sqlx::query_scalar(
        "SELECT revision>applied_revision FROM social.room_metadata_projection WHERE room_name=$1",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(pending);
}

#[tokio::test]
async fn missing_inventory_cannot_complete_never_adopted_presenter_cleanup() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let error = crate::gatekeeper::streaming::cast::evict_revoked_publishers(
        &h.state,
        &room,
        Uuid::new_v4(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 503);
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM social.room_metadata_projection WHERE room_name=$1)",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !exists,
        "missing inventory supplies no initial presenter scope"
    );
}

#[tokio::test]
async fn a_paused_publisher_join_cannot_restore_authority_after_cleanup_completes() {
    use crate::gatekeeper::{room_metadata as metadata, streaming};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let access = Uuid::new_v4();
    let place = format!("presenter-{access}");
    seed_presenter_credential(&pool, &room, access).await;
    let identity = format!("stream:{place}:{access}:{}", Uuid::new_v4());
    h.livekit.set_metadata(&room, json!({"presenters":[]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    h.livekit.join_session(&room, &identity, 100, "PA_delayed");
    let (receipt, attempt) = presenter_join_receipt(
        &h.state,
        &room,
        &identity,
        "PA_delayed",
        Some("RM_cast"),
        100,
    )
    .await;
    let proof = receipt.session.unwrap();
    let event_id = proof.event_id.clone();
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.participants_gate.lock() = Some(gate.clone());
    let state = h.state.clone();
    let target = room.clone();
    let publisher = identity.clone();
    let joined = tokio::spawn(async move {
        streaming::cast::on_publisher_joined(&state, &target, &publisher, None, &proof, attempt)
            .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        h.livekit.participants_started.notified(),
    )
    .await
    .unwrap();
    // The publisher already passed the early active-key check. Its provider
    // response remains paused while the real deactivation and cleanup finish.
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        streaming::end_removed_place(&mut tx, &place, None, chrono::Utc::now().naive_utc())
            .await
            .unwrap(),
        vec![access]
    );
    tx.commit().await.unwrap();
    streaming::drain_cleanup_for_test(&h.state, access).await;
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM social.scene_stream_cleanup WHERE access_id=$1)",
    )
    .bind(access)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !pending,
        "the cleanup actually completed before the old join resumes"
    );
    let still_current: String = sqlx::query_scalar(
        "SELECT event_id FROM social.livekit_webhook_sessions WHERE identity_key=$1",
    )
    .bind(crate::gatekeeper::webhook::identity_key(&room, &identity))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        still_current, event_id,
        "no leave event fences this delayed join"
    );
    gate.notify_one();
    joined.await.unwrap().unwrap();
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
            .await
            .unwrap()
    );
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([]));
    let terminal: bool = sqlx::query_scalar("SELECT completed AND superseded FROM social.livekit_webhook_effects WHERE event_id=$1 AND effect='cast_join' AND attempt=$2")
        .bind(&event_id).bind(attempt).fetch_one(&pool).await.unwrap();
    assert!(terminal);
    assert_eq!(
        metadata::edit(&h.state, &room, &identity, true)
            .await
            .unwrap_err()
            .code,
        403
    );
    assert_eq!(
        metadata::rewrite(&h.state, &room, None, |mut current| {
            current.push(identity.clone());
            current
        })
        .await
        .unwrap_err()
        .code,
        403,
        "the shared token-mint addition boundary refuses the same revoked credential"
    );
}

#[tokio::test]
async fn initial_presenter_adoption_rejects_revoked_expired_and_wrong_room_credentials() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let revoked = Uuid::new_v4();
    let expired = Uuid::new_v4();
    let other = Uuid::new_v4();
    let valid = Uuid::new_v4();
    seed_presenter_credential(&pool, &room, revoked).await;
    sqlx::query("UPDATE social.scene_stream_access SET active=false WHERE id=$1")
        .bind(revoked)
        .execute(&pool)
        .await
        .unwrap();
    seed_presenter_credential(&pool, &room, expired).await;
    sqlx::query("UPDATE social.scene_stream_access SET expiration_time=timezone('UTC',now())-interval '1 second' WHERE id=$1").bind(expired).execute(&pool).await.unwrap();
    seed_presenter_credential(&pool, &format!("{room}-other"), other).await;
    seed_presenter_credential(&pool, &room, valid).await;
    let identities: Vec<String> = [revoked, expired, other, valid]
        .into_iter()
        .map(|id| format!("stream:place:{id}:{}", Uuid::new_v4()))
        .collect();
    let mut seeds = identities.clone();
    seeds.insert(0, "moderator".into());
    h.livekit.set_metadata(&room, json!({"presenters":seeds}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    assert_eq!(
        metadata::list(&pool, &room, "RM_cast").await.unwrap(),
        vec!["moderator".to_owned(), identities.last().unwrap().clone()]
    );
    for denied in identities.iter().take(3) {
        assert_eq!(
            metadata::edit(&h.state, &room, denied, true)
                .await
                .unwrap_err()
                .code,
            403
        );
    }
}

#[tokio::test]
async fn world_lobby_successor_keeps_logical_moderation_and_discards_old_presenters() {
    use crate::gatekeeper::moderation::maintenance::initialize_room;
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("world-{}.dcl.eth", tag());
    let target = wallet();
    h.state
        .moderation
        .add_admin("scene", &target, &target, Some(&room))
        .await
        .unwrap();
    h.livekit.set_metadata(
        &room,
        json!({"presenters":["old-presenter"],"other":"kept"}),
    );
    metadata::project(&h.state, &room, None).await.unwrap();
    assert_eq!(
        h.livekit.metadata(&room)["sceneAdmins"],
        json!([target.as_str()])
    );
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_next".into());
    assert!(metadata::project(&h.state, &room, None).await.is_err());
    assert!(
        initialize_room(&h.state, &room, Some("RM_next"), None)
            .await
            .is_err()
    );
    assert!(
        metadata::is_presenter(&pool, &room, "RM_cast", "old-presenter")
            .await
            .unwrap()
    );
    let identity = wallet().to_string();
    h.livekit.join_session(&room, &identity, 100, "PA_next");
    let (receipt, _) =
        presenter_join_receipt(&h.state, &room, &identity, "PA_next", Some("RM_next"), 100).await;
    initialize_room(
        &h.state,
        &room,
        Some("RM_next"),
        Some((receipt.session.as_ref().unwrap(), &identity)),
    )
    .await
    .unwrap();
    assert_eq!(
        h.livekit.metadata(&room)["sceneAdmins"],
        json!([target.as_str()])
    );
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!([]));
    assert_eq!(h.livekit.metadata(&room)["other"], "kept");
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", "old-presenter")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn explicit_live_create_replaces_empty_room_without_participant_reader_or_finish() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let scene = genesis_scene();
    seed_genesis_place(&pool, &scene, None).await;
    let resolved = resolved_room(RealmId::Shared("main".into()), &scene.id, &scene.parcel);
    let h = harness_tuned(
        pool.clone(),
        Some(resolved),
        StubPolicy {
            admin: PermissionDecision::Allowed,
            ..projection_policy()
        },
        None,
        |state| {
            state.settings.livekit_live_participants_api_url = None;
        },
    )
    .await;
    let key = seed_access(
        &pool,
        &scene.place_id,
        Some(&scene.room),
        chrono::Duration::days(1),
    )
    .await;
    let (status, old) = streamer_token(&h, &key).await;
    assert_eq!(status, StatusCode::OK, "{old}");
    let wallet = wallet().to_string();
    metadata::edit(&h.state, &scene.room, &wallet, true)
        .await
        .unwrap();
    metadata::create_or_get(&h.state, &scene.room)
        .await
        .unwrap();
    assert!(
        metadata::is_presenter(&pool, &scene.room, "RM_cast", &wallet)
            .await
            .unwrap()
    );
    assert!(
        metadata::is_presenter(
            &pool,
            &scene.room,
            "RM_cast",
            old["identity"].as_str().unwrap()
        )
        .await
        .unwrap()
    );
    h.livekit
        .room_sids
        .lock()
        .insert(scene.room.clone(), "RM_recreated".into());
    // Stored metadata alone cannot replace the authority incarnation.
    assert!(
        metadata::observe(&h.state, &scene.room, None, true)
            .await
            .is_err()
    );
    let (status, next) = streamer_token(&h, &key).await;
    assert_eq!(status, StatusCode::OK, "{next}");
    assert_eq!(
        metadata::list(&pool, &scene.room, "RM_cast").await.unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        metadata::list(&pool, &scene.room, "RM_recreated")
            .await
            .unwrap(),
        [next["identity"].as_str().unwrap()]
    );
}

#[tokio::test]
async fn delayed_create_refuses_manual_successor_lifecycle_and_first_adoption_races() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    for race in ["edit", "successor", "finish", "join", "first"] {
        let room = format!("scene:preview:{}", tag());
        h.livekit.set_metadata(&room, json!({"presenters":["old"]}));
        if race != "first" {
            metadata::observe(&h.state, &room, None, true)
                .await
                .unwrap();
        }
        h.livekit
            .room_sids
            .lock()
            .insert(room.clone(), "RM_next".into());
        let gate = Arc::new(tokio::sync::Notify::new());
        *h.livekit.create_gate.lock() = Some(gate.clone());
        let (state, target) = (h.state.clone(), room.clone());
        let pending = tokio::spawn(async move { metadata::create_or_get(&state, &target).await });
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            h.livekit.create_started.notified(),
        )
        .await
        .unwrap();
        match race {
            "edit" => {
                sqlx::query("UPDATE social.room_metadata_projection SET revision=revision+1 WHERE room_name=$1").bind(&room).execute(&pool).await.unwrap();
            }
            "successor" => {
                sqlx::query("UPDATE social.room_metadata_projection SET room_sid='RM_newer',revision=revision+1 WHERE room_name=$1").bind(&room).execute(&pool).await.unwrap();
            }
            "first" => {
                sqlx::query("INSERT INTO social.room_metadata_projection(room_name,room_sid) VALUES($1,'RM_first')").bind(&room).execute(&pool).await.unwrap();
            }
            _ => {
                use crate::gatekeeper::webhook::{ValidatedEvent, durable};
                let mut value = json!({"id":Uuid::new_v4().to_string(),"event":"room_finished","createdAt":100,"room":{"name":room,"sid":"RM_next"}});
                if race == "join" {
                    value["event"] = json!("participant_joined");
                    value["participant"] = json!({"identity":wallet().to_string(),"sid":"PA_next"});
                }
                let event = ValidatedEvent::parse(&value).unwrap();
                durable::admit(&h.state, &event, crate::casts::unix_secs() + 300)
                    .await
                    .unwrap();
            }
        }
        gate.notify_one();
        assert!(pending.await.unwrap().is_err(), "{race}");
        let sid: String = sqlx::query_scalar(
            "SELECT room_sid FROM social.room_metadata_projection WHERE room_name=$1",
        )
        .bind(&room)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_ne!(sid, "RM_next", "{race}");
    }
}

#[tokio::test]
async fn invalid_or_failed_create_preserves_authority_and_lobby_survives_successor() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("world-{}.dcl.eth", tag());
    sqlx::query("INSERT INTO social.world_lobby_metadata(room_name) VALUES($1)")
        .bind(&room)
        .execute(&pool)
        .await
        .unwrap();
    h.livekit
        .set_metadata(&room, json!({"presenters":["old"],"sceneAdmins":["admin"]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    for response in [
        json!({"name":"wrong","sid":"RM_next"}),
        json!({"name":room,"sid":""}),
        json!({"name":room,"sid":"x".repeat(129)}),
    ] {
        *h.livekit.create_response.lock() = Some(response);
        assert!(metadata::create_or_get(&h.state, &room).await.is_err());
        assert_eq!(
            metadata::list(&pool, &room, "RM_cast").await.unwrap(),
            ["old"]
        );
    }
    *h.livekit.create_response.lock() = None;
    h.livekit.fail_rooms.store(true, Ordering::SeqCst);
    assert!(metadata::create_or_get(&h.state, &room).await.is_err());
    h.livekit.fail_rooms.store(false, Ordering::SeqCst);
    h.livekit
        .room_sids
        .lock()
        .insert(room.clone(), "RM_next".into());
    metadata::create_or_get(&h.state, &room).await.unwrap();
    assert!(
        metadata::list(&pool, &room, "RM_next")
            .await
            .unwrap()
            .is_empty()
    );
    let admins: Vec<String> = sqlx::query_scalar(
        "SELECT address FROM social.world_lobby_members WHERE room_name=$1 AND enabled",
    )
    .bind(&room)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(admins, ["admin"]);
}

#[tokio::test]
async fn credential_revoked_during_live_create_cannot_grant_presenter() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    let access = Uuid::new_v4();
    seed_presenter_credential(&pool, &room, access).await;
    let identity = format!("stream:presenter-{access}:{access}:{}", Uuid::new_v4());
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.create_gate.lock() = Some(gate.clone());
    let (state, target, publisher) = (h.state.clone(), room.clone(), identity.clone());
    let pending =
        tokio::spawn(async move { metadata::edit(&state, &target, &publisher, true).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        h.livekit.create_started.notified(),
    )
    .await
    .unwrap();
    sqlx::query("UPDATE social.scene_stream_access SET active=false WHERE id=$1")
        .bind(access)
        .execute(&pool)
        .await
        .unwrap();
    gate.notify_one();
    assert_eq!(pending.await.unwrap().unwrap_err().code, 403);
    assert!(
        !metadata::is_presenter(&pool, &room, "RM_cast", &identity)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn optional_admin_capture_releases_slow_provider_within_inline_budget() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    seed_presenter_credential(&pool, &room, Uuid::new_v4()).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.create_gate.lock() = Some(gate.clone());
    let began = std::time::Instant::now();
    crate::gatekeeper::streaming::cast::spawn_admin_presenter_on_join(
        h.state.clone(),
        room.clone(),
        wallet(),
    )
    .await;
    let elapsed = began.elapsed();
    assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
    eprintln!("optional_admin_capture elapsed_ms={}", elapsed.as_millis());
    gate.notify_one();
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.room_presenters WHERE room_name=$1")
            .bind(&room)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn slow_full_inventory_does_not_block_due_repair_and_full_scans_wait_sixty_seconds() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .set_metadata(&room, json!({"presenters":["removed"]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    sqlx::query("UPDATE social.room_presenters SET enabled=false WHERE room_name=$1")
        .bind(&room)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE social.room_metadata_projection SET revision=revision+1,next_attempt_at=now() WHERE room_name=$1").bind(&room).execute(&pool).await.unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    *h.livekit.inventory_gate.lock() = Some(gate.clone());
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    metadata::spawn_recovery(&h.state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if h.livekit.full_inventory_calls.load(Ordering::SeqCst) == 1
                && h.livekit.metadata(&room)["presenters"] == json!([])
                && jobs
                    .report()
                    .iter()
                    .any(|job| job.name == "comms-room-metadata" && job.passes == 1)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("due repair completes while the full inventory response is held");
    assert!(
        jobs.report()
            .iter()
            .any(|job| job.name == "comms-room-inventory" && job.passes == 0)
    );
    gate.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !jobs
            .report()
            .iter()
            .any(|job| job.name == "comms-room-inventory" && job.passes == 1)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tokio::time::pause();
    for tick in 1..=12 {
        // Include one timer-wheel tick beyond each five-second boundary.
        tokio::time::advance(std::time::Duration::from_millis(5001)).await;
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let report = jobs.report();
            let due_finished = report
                .iter()
                .any(|job| job.name == "comms-room-metadata" && job.passes > tick);
            let inventory_finished = tick != 12
                || report
                    .iter()
                    .any(|job| job.name == "comms-room-inventory" && job.passes == 2);
            if due_finished && inventory_finished {
                break;
            }
            assert!(
                std::time::Instant::now() < until,
                "I/O did not settle at controlled tick {tick}: {report:?}"
            );
            // Keep the runtime runnable so paused time cannot auto-advance while
            // real PostgreSQL and HTTP responses are pending.
            tokio::task::yield_now().await;
        }
        assert_eq!(
            h.livekit.full_inventory_calls.load(Ordering::SeqCst),
            if tick == 12 { 2 } else { 1 }
        );
    }
    tokio::time::resume();
    eprintln!(
        "room_inventory controlled_ms=60012 full_http_calls=2 due_passes=13 fleet_jobs=false slow_inventory_due_repair=true"
    );
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn contended_lobby_ban_rolls_back_canonical_and_logical_writes_then_retries_once() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("world-{}.dcl.eth", tag());
    let place = format!("{}:0,0", room.trim_start_matches("world-"));
    let target = wallet();
    let mut held = pool.begin().await.unwrap();
    crate::gatekeeper::webhook::durable::lock_room(&mut held, &room)
        .await
        .unwrap();
    let began = std::time::Instant::now();
    let blocked = h
        .state
        .moderation
        .scene_ban(&place, &target, &target, &[], "Scene", Some(&room))
        .await;
    assert!(blocked.is_err());
    assert!(began.elapsed() < std::time::Duration::from_secs(3));
    assert!(
        !h.state
            .moderation
            .is_scene_banned(&place, &target)
            .await
            .unwrap()
    );
    let members: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.world_lobby_members WHERE room_name=$1")
            .bind(&room)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(members, 0);
    let blocked_ms = began.elapsed().as_millis();
    held.rollback().await.unwrap();
    h.state
        .moderation
        .scene_ban(&place, &target, &target, &[], "Scene", Some(&room))
        .await
        .unwrap();
    assert!(
        h.state
            .moderation
            .is_scene_banned(&place, &target)
            .await
            .unwrap()
    );
    let members: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.world_lobby_members WHERE room_name=$1 AND enabled",
    )
    .bind(&room)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(members, 1);
    eprintln!(
        "lobby_ban_contention blocked_ms={blocked_ms} canonical_partial=false logical_partial=false retry_members=1"
    );
}

#[tokio::test]
async fn complete_inventory_absence_parks_then_rediscovery_repairs_but_errors_never_park() {
    use crate::gatekeeper::room_metadata as metadata;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let h = harness(pool.clone(), None, PermissionDecision::Allowed, None).await;
    let room = format!("scene:preview:{}", tag());
    h.livekit
        .set_metadata(&room, json!({"presenters":["retained"]}));
    metadata::observe(&h.state, &room, None, true)
        .await
        .unwrap();
    h.livekit.rooms.lock().remove(&room);
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    metadata::spawn_recovery(&h.state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let parked: bool = sqlx::query_scalar("SELECT next_attempt_at='infinity'::timestamptz FROM social.room_metadata_projection WHERE room_name=$1").bind(&room).fetch_one(&pool).await.unwrap();
            if parked { break; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
    assert_eq!(
        metadata::list(&pool, &room, "RM_cast").await.unwrap(),
        ["retained"]
    );
    h.livekit.set_metadata(&room, json!({"presenters":[]}));
    crate::gatekeeper::moderation::maintenance::refresh(&h.state)
        .await
        .unwrap();
    assert_eq!(h.livekit.metadata(&room)["presenters"], json!(["retained"]));
    sqlx::query(
        "UPDATE social.room_metadata_projection SET next_attempt_at=now() WHERE room_name=$1",
    )
    .bind(&room)
    .execute(&pool)
    .await
    .unwrap();
    h.livekit.fail_inventory.store(true, Ordering::SeqCst);
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    metadata::spawn_recovery(&h.state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !jobs
            .report()
            .iter()
            .any(|job| job.name == "comms-room-metadata" && job.passes == 1)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let pending: bool = sqlx::query_scalar("SELECT next_attempt_at<>'infinity'::timestamptz AND next_attempt_at>now() FROM social.room_metadata_projection WHERE room_name=$1").bind(&room).fetch_one(&pool).await.unwrap();
    assert!(pending);
    assert_eq!(
        metadata::list(&pool, &room, "RM_cast").await.unwrap(),
        ["retained"]
    );
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
}
