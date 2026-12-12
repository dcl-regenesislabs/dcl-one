//! Pinned Admin Toolkit JSON writes exercised through the actual HTTP router.
use super::*;
use crate::AuthorityNotEstablished;
use crate::access::{Access, AccessType, LandOperators, SceneRef};
use crate::interfaces::SceneIdentity;
use crate::interfaces::{AccessPolicy, NameOwnerReader};
use crate::rooms::{ActiveDeployment, ResolveError, ResolvedRoom, RoomRequest};
use crate::world_identity::ParcelSet;
use crate::world_identity::{Parcel, RealmId, SceneId, WorldName};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

struct ToolkitScenes;

fn resolved(realm: RealmId, id: &str, parcel: Parcel) -> ResolvedRoom {
    let scene = SceneId::parse(id).unwrap();
    let room = match &realm {
        RealmId::World(world) => crate::rooms::worlds_service_scene_room(world, &scene),
        RealmId::Shared(name) => crate::rooms::gatekeeper_scene_room(name, id),
    };
    ResolvedRoom {
        room,
        scene_id: Some(scene.clone()),
        deployment: Some(ActiveDeployment {
            title: None,
            scene_id: scene,
            base: parcel,
            parcels: [parcel].into_iter().collect(),
            namespace: crate::world_identity::SceneNamespace::new(&realm, parcel, None),
            local: true,
        }),
        realm,
    }
}

#[async_trait::async_trait]
impl SceneIdentity for ToolkitScenes {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }
    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        match request {
            RoomRequest::NamedWorldScene { room } => {
                let (world, scene) = crate::rooms::decode_world_scene_room(room)
                    .ok_or_else(|| ResolveError::UnresolvedRoom(room.into()))?;
                let dep = self
                    .world_scene(&world, &scene)
                    .await?
                    .ok_or_else(|| ResolveError::UnresolvedRoom(room.into()))?;
                Ok(resolved(RealmId::World(world), scene.as_str(), dep.base))
            }
            RoomRequest::Parcel { realm, parcel } => {
                let id = match (
                    realm.as_str().to_lowercase().as_str(),
                    parcel.canonical().as_str(),
                ) {
                    ("main", "42,42") => "GenesisA",
                    ("single.eth", "0,0") => "SingleHash",
                    ("mixed.dcl.eth", "0,0") => "SceneA",
                    ("mixed.dcl.eth", "1,1") => "SceneB",
                    ("colon.dcl.eth", "2,2") => "Cid:Case",
                    _ => {
                        return Err(ResolveError::NoSceneAtParcel {
                            realm: realm.as_str().to_string(),
                            parcel: parcel.to_string(),
                        });
                    }
                };
                Ok(resolved(realm.clone(), id, parcel))
            }
            RoomRequest::WorldScene { world, scene } => {
                let dep = self.world_scene(world, scene).await?.ok_or_else(|| {
                    ResolveError::SceneNotInWorld {
                        world: world.to_string(),
                        scene: scene.to_string(),
                    }
                })?;
                Ok(resolved(
                    RealmId::World(world.clone()),
                    scene.as_str(),
                    dep.base,
                ))
            }
            RoomRequest::Adapter {
                realm: RealmId::Shared(name),
                scene,
            } if name == "main" && scene.as_str() == "GenesisA" => Ok(resolved(
                RealmId::Shared(name.clone()),
                "GenesisA",
                Parcel::parse("42,42").unwrap(),
            )),
            RoomRequest::Adapter {
                realm: RealmId::Shared(name),
                scene,
            } if name == "main" && scene.as_str() == "HistoricalGenesis" => Ok(resolved(
                RealmId::Shared(name.clone()),
                "HistoricalGenesis",
                Parcel::parse("42,42").unwrap(),
            )),
            RoomRequest::Adapter {
                realm: RealmId::World(world),
                scene,
            } => {
                let deployment = if scene.is_world_shaped() {
                    self.world_active_scene(world).await?
                } else {
                    self.world_scene(world, scene).await?
                }
                .ok_or_else(|| ResolveError::WorldHasNoScene(world.to_string()))?;
                Ok(resolved(
                    RealmId::World(world.clone()),
                    deployment.scene_id.as_str(),
                    deployment.base,
                ))
            }
            _ => Err(ResolveError::UnresolvedRoom(
                "unsupported fixture request".into(),
            )),
        }
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        let parcel = match (world.key(), scene.as_str()) {
            ("single.eth", "SingleHash") | ("mixed.dcl.eth", "SceneA") => "0,0",
            ("mixed.dcl.eth", "SceneB") => "1,1",
            ("colon.dcl.eth", "Cid:Case") => "2,2",
            _ => return Ok(None),
        };
        Ok(resolved(
            RealmId::World(world.clone()),
            scene.as_str(),
            Parcel::parse(parcel).unwrap(),
        )
        .deployment)
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        self.world_scene(
            world,
            &SceneId::parse(if world.key() == "single.eth" {
                "SingleHash"
            } else {
                "SceneA"
            })
            .unwrap(),
        )
        .await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

fn metadata(realm: &str, scene: &str, parcel: &str) -> Value {
    json!({"signer":"decentraland-kernel-scene", "sceneId":scene, "parcel":parcel,
        "realm":{"serverName":realm,"hostname":if realm == "main" {"https://realm.example"} else {"https://worlds-content-server.example"}}})
}

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    meta: &Value,
    body: Value,
    key: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::from(body.to_string()))
        .unwrap();
    request.headers_mut().extend(
        signed(
            key,
            method,
            path.split('?').next().unwrap(),
            &meta.to_string(),
        )
        .await,
    );
    body_json(app.clone().oneshot(request).await.unwrap()).await
}

#[tokio::test]
async fn toolkit_body_only_writes_reach_authorization_without_content_type_or_place_id() {
    // Regression: required place_id and Json extraction used to reject all
    // four real caller requests before evaluating their signed scene authority.
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    let mut results = Vec::new();
    for (method, path, body) in [
        (
            "POST",
            "/scene-admin",
            json!({"admin":address_of(OUTSIDER_KEY)}),
        ),
        (
            "DELETE",
            "/scene-admin",
            json!({"admin":address_of(OUTSIDER_KEY)}),
        ),
        (
            "POST",
            "/scene-bans",
            json!({"banned_address":address_of(OUTSIDER_KEY)}),
        ),
        (
            "DELETE",
            "/scene-bans",
            json!({"banned_address":address_of(OUTSIDER_KEY)}),
        ),
    ] {
        let (status, value) = call(&app, method, path, &meta, body, KEY).await;
        results.push((method, path, status, value));
    }
    assert!(
        results.iter().all(|r| r.2 == StatusCode::FORBIDDEN),
        "{results:?}"
    );
}

#[tokio::test]
async fn toolkit_signed_scope_rejects_malformed_cross_scene_and_unsigned_redirects_before_authority()
 {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let valid = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    let mut bad_metadata = Vec::new();
    for field in ["realm", "sceneId"] {
        let mut bad = valid.clone();
        bad.as_object_mut().unwrap().remove(field);
        bad_metadata.push(bad);
    }
    for (pointer, value) in [
        ("/realm", json!(false)),
        ("/realm/serverName", json!(" mixed.dcl.eth")),
        ("/realm/hostname", json!("%%%")),
        ("/sceneId", json!(" SceneB")),
        ("/sceneId", json!("SceneA")),
        ("/sceneId", json!("NoSuchScene")),
        ("/parcel", json!("0,0")),
        ("/parcel", json!("garbage")),
        ("/realm/serverName", json!("other.dcl.eth")),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        bad_metadata.push(bad);
    }
    let mut conflict = valid.clone();
    conflict["realmName"] = json!("other.eth");
    bad_metadata.push(conflict);
    for (method, path, target) in [
        ("POST", "/scene-admin", "admin"),
        ("DELETE", "/scene-admin", "admin"),
        ("POST", "/scene-bans", "banned_address"),
        ("DELETE", "/scene-bans", "banned_address"),
    ] {
        for meta in &bad_metadata {
            let (status, value) = call(
                &app,
                method,
                path,
                meta,
                json!({target:address_of(OUTSIDER_KEY)}),
                KEY,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{method} {path} {meta}: {value}"
            );
        }
        for selector in ["place_id", "realmName", "sceneId", "parcel"] {
            let body = json!({target:address_of(OUTSIDER_KEY),selector:"another-scene"});
            let (status, value) = call(&app, method, path, &valid, body, KEY).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "body {selector}: {value}");
            let (status, value) = call(
                &app,
                method,
                &format!("{path}?{selector}=another-scene"),
                &valid,
                json!({target:address_of(OUTSIDER_KEY)}),
                KEY,
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "query {selector}: {value}");
        }
    }
}

#[tokio::test]
async fn toolkit_baseline_optional_parcel_hostname_and_flat_realm_reach_authorization() {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    for (realm, scene, parcel) in [
        ("main", "GenesisA", "42,42"),
        ("Single.eth", "SingleHash", "0,0"),
        ("MiXeD.dcl.eth", "SceneB", "1,1"),
    ] {
        let nested = metadata(realm, scene, parcel);
        let mut no_parcel = nested.clone();
        no_parcel.as_object_mut().unwrap().remove("parcel");
        let mut no_hostname = no_parcel.clone();
        no_hostname["realm"]
            .as_object_mut()
            .unwrap()
            .remove("hostname");
        // Dated baseline capture uses a bare hostname, not an absolute URL.
        let mut bare_hostname = nested.clone();
        bare_hostname["realm"]["hostname"] = json!(if realm == "main" {
            "realm-provider.example"
        } else {
            "worlds-content-server.example"
        });
        let flat = json!({"signer":"decentraland-kernel-scene","sceneId":scene,"realmName":realm});
        let mut variants = vec![nested, no_parcel, no_hostname, bare_hostname, flat];
        if realm != "main" {
            let mut legacy = metadata(realm, scene, parcel);
            legacy["sceneId"] = json!(realm);
            variants.push(legacy);
        }
        for meta in variants {
            let (status, value) = call(
                &app,
                "DELETE",
                "/scene-bans",
                &meta,
                json!({"banned_address":address_of(OUTSIDER_KEY)}),
                KEY,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{meta}: {value}");
        }
    }
}

/// A world of this node gives its realm name without `.dcl.eth`. The Unity
/// client signs it beside the worlds host alone, the web Explorer beside the
/// realm URL.
#[tokio::test]
async fn toolkit_stripped_world_realm_from_unity_and_the_web_reaches_authorization() {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let unity = "worlds-content-server.example";
    let web = "node.example/world/mixed.dcl.eth";
    for (realm, hostname, expected) in [
        ("mixed", unity, StatusCode::FORBIDDEN),
        ("mixed", web, StatusCode::FORBIDDEN),
        // Another world, an owner's realm name and another host stay refused.
        ("colon", unity, StatusCode::BAD_REQUEST),
        ("Custom-Realm", unity, StatusCode::BAD_REQUEST),
        ("mixed", "realm-provider.example", StatusCode::BAD_REQUEST),
    ] {
        let mut meta = metadata(realm, "SceneB", "1,1");
        meta["realm"]["hostname"] = json!(hostname);
        let body = json!({"banned_address":address_of(OUTSIDER_KEY)});
        let (status, value) = call(&app, "DELETE", "/scene-bans", &meta, body, KEY).await;
        assert_eq!(status, expected, "{meta}: {value}");
    }
}

#[tokio::test]
async fn toolkit_world_scene_colons_reach_write_authorization_and_matching_get_storage() {
    let pool = lazy_pool();
    pool.close().await;
    let mut state = comms_state(pool, Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let mut authorized = comms_state(lazy_pool(), Settings::for_tests());
    authorized.scenes = Arc::new(ToolkitScenes);
    authorized.policy = Arc::new(ActorPolicy {
        pool: None,
        unavailable: false,
        protected: BTreeSet::new(),
    });
    let authorized = super::super::router(Arc::new(authorized));
    let exact = metadata("CoLoN.dcl.eth", "Cid:Case", "2,2");
    let mut no_parcel = exact.clone();
    no_parcel.as_object_mut().unwrap().remove("parcel");
    let flat = json!({"signer":"decentraland-kernel-scene","realmName":"CoLoN.dcl.eth","sceneId":"Cid:Case"});
    for meta in [exact, no_parcel, flat] {
        for (method, path, key) in [
            ("POST", "/scene-admin", "admin"),
            ("DELETE", "/scene-admin", "admin"),
            ("POST", "/scene-bans", "banned_address"),
            ("DELETE", "/scene-bans", "banned_address"),
        ] {
            let (status, value) = call(
                &app,
                method,
                path,
                &meta,
                json!({key:address_of(OUTSIDER_KEY)}),
                KEY,
            )
            .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "valid world scene must reach actor authorization: {meta} {method} {path}: {value}"
            );
        }
        let (status, value) = call(&app, "GET", "/scene-admin", &meta, Value::Null, KEY).await;
        assert_eq!(
            status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "valid signed world scene must reach the deliberately closed store: {meta}: {value}"
        );
        for path in ["/scene-bans", "/scene-bans/addresses"] {
            let (status, value) = call(&app, "GET", path, &meta, Value::Null, KEY).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "valid signed world scene must reach actor authorization: {meta} {path}: {value}"
            );
            let (status, value) = call(&authorized, "GET", path, &meta, Value::Null, KEY).await;
            assert_eq!(
                status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "an authorized signer must reach the deliberately closed store: {meta} {path}: {value}"
            );
        }
        let (status, value) = call(
            &app,
            "GET",
            "/scene-bans?place_id=another-scene",
            &meta,
            Value::Null,
            KEY,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "unsigned selector remains bound: {value}"
        );
    }
    let shared = metadata("main", "Cid:Case", "42,42");
    for (method, path, body) in [
        (
            "POST",
            "/scene-admin",
            json!({"admin":address_of(OUTSIDER_KEY)}),
        ),
        ("GET", "/scene-admin", Value::Null),
    ] {
        let (status, value) = call(&app, method, path, &shared, body, KEY).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "shared room delimiter restriction remains: {value}"
        );
    }
}

pub(super) struct ActorPolicy {
    pub(super) pool: Option<PgPool>,
    pub(super) unavailable: bool,
    pub(super) protected: BTreeSet<Address>,
}

#[async_trait::async_trait]
impl AccessPolicy for ActorPolicy {
    async fn access_type(
        &self,
        _: &WorldName,
    ) -> Result<Option<AccessType>, AuthorityNotEstablished> {
        Ok(Some(AccessType::Unrestricted))
    }
    async fn world_owner(&self, _: &WorldName) -> Result<Option<Address>, AuthorityNotEstablished> {
        Ok(Some(Address::parse(&address_of(KEY)).unwrap()))
    }
    async fn land_document(
        &self,
        _: Parcel,
    ) -> Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished> {
        Ok(Some(Arc::new(Some(LandOperators {
            owner: address_of(KEY),
            ..Default::default()
        }))))
    }
    async fn can_access(
        &self,
        _: &WorldName,
        _: &Address,
        _: Option<&str>,
        _: Option<&SceneId>,
        _: Option<&str>,
        _: chrono::NaiveDateTime,
    ) -> Result<Access, AuthorityNotEstablished> {
        Ok(Access::Allowed(crate::access::AccessGrant::Unrestricted))
    }
    async fn is_blocked(&self, _: &Address) -> Result<bool, AuthorityNotEstablished> {
        Ok(false)
    }
    async fn is_admin(&self, scene: &SceneRef<'_>, actor: &Address) -> PermissionDecision {
        if self.unavailable {
            return PermissionDecision::undetermined("policy fixture", &sqlx::Error::PoolClosed);
        }
        if actor.as_str() == address_of(KEY) {
            return PermissionDecision::Allowed;
        }
        match &self.pool {
            Some(pool) => {
                super::super::moderation::Moderation::new(pool.clone())
                    .admin_decision(scene.place(), actor)
                    .await
            }
            None => PermissionDecision::refused("not authorized"),
        }
    }
    async fn protected_addresses(
        &self,
        _: &WorldName,
        _: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        let mut addresses = self.protected.clone();
        addresses.insert(Address::parse(&address_of(KEY)).unwrap());
        Ok(addresses)
    }
    async fn world_grantees(
        &self,
        _: &WorldName,
        _: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        Ok(self.protected.clone())
    }
}

struct Names(Result<Option<Address>, &'static str>);
#[async_trait::async_trait]
impl NameOwnerReader for Names {
    async fn name_owner(&self, _: &str) -> Result<Option<Address>, String> {
        self.0.clone().map_err(str::to_string)
    }
}

#[derive(Default)]
struct Media {
    metadata: BTreeMap<String, Value>,
    connected: BTreeMap<String, BTreeSet<String>>,
    requests: Vec<(String, Value)>,
    fail_inventory: bool,
    missing_rooms: BTreeSet<String>,
    observation_gate: Option<Arc<tokio::sync::Notify>>,
    observation_started: Arc<tokio::sync::Notify>,
    update_gate: Option<Arc<tokio::sync::Notify>>,
    update_started: Arc<tokio::sync::Notify>,
    reban_on_remove: Option<(sqlx::PgPool, String, Address)>,
}

async fn media_fixture() -> (
    String,
    Arc<parking_lot::Mutex<Media>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::response::IntoResponse;
    let media = Arc::new(parking_lot::Mutex::new(Media::default()));
    let capture = media.clone();
    let fixture = axum::Router::new().route("/twirp/livekit.RoomService/{method}", axum::routing::post(move |Path(method):Path<String>, Json(body):Json<Value>| {
        let capture = capture.clone();
        async move {
            let paused_observation = if method == "ListRooms" && body["names"][0].is_string() {
                let mut data = capture.lock();
                data.observation_gate.take().map(|gate| {
                    let room = body["names"][0].as_str().unwrap();
                    let info = json!({"rooms":[{"name":room,"sid":"RM_toolkit","metadata":data.metadata.get(room).cloned().unwrap_or(json!({})).to_string()}]});
                    (gate, data.observation_started.clone(), info)
                })
            } else { None };
            if let Some((gate, started, snapshot)) = paused_observation {
                started.notify_one();
                gate.notified().await;
                return Json(snapshot).into_response();
            }
            let paused_update = if method == "UpdateRoomMetadata" {
                let mut data = capture.lock();
                data.update_gate.take().map(|gate| (gate, data.update_started.clone()))
            } else { None };
            if let Some((gate, started)) = paused_update {
                started.notify_one();
                gate.notified().await;
            }
            let reban = if method == "UpdateRoomMetadata" {
                let fields: Value = serde_json::from_str(body["metadata"].as_str().unwrap()).unwrap();
                if fields["bannedAddresses"] == json!([]) {
                    capture.lock().reban_on_remove.take()
                } else { None }
            } else { None };
            if let Some((pool, key, wallet)) = reban {
                let moderation = super::super::moderation::Moderation::with_social(pool, Arc::new(crate::interfaces::test_support::StubDirectory::default()));
                moderation.scene_ban(&key, &wallet, &wallet, &[], "Scene", Some("world-mixed.dcl.eth")).await.unwrap();
            }
            let mut data = capture.lock();
            data.requests.push((method.clone(),body.clone()));
            match method.as_str() {
                "ListRooms" => {
                    if body.get("names").is_none() && data.fail_inventory {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    let rooms: Vec<String> = if let Some(room) = body["names"][0].as_str() { if data.missing_rooms.contains(room) { Vec::new() } else { vec![room.to_owned()] } } else { data.connected.keys().chain(data.metadata.keys()).cloned().collect::<BTreeSet<_>>().into_iter().collect() };
                    Json(json!({"rooms": rooms.into_iter().map(|room| json!({"name":room,"sid":"RM_toolkit","metadata":data.metadata.get(&room).cloned().unwrap_or(json!({"presenters":["canary"]})).to_string()})).collect::<Vec<_>>() })).into_response()
                }
                "UpdateRoomMetadata" => {
                    data.metadata.insert(body["room"].as_str().unwrap().to_owned(),serde_json::from_str(body["metadata"].as_str().unwrap()).unwrap());
                    Json(json!({"name":body["room"],"sid":"RM_toolkit"})).into_response()
                }
                "RemoveParticipant" => {
                    data.connected.entry(body["room"].as_str().unwrap().to_owned()).or_default().remove(body["identity"].as_str().unwrap());
                    Json(json!({})).into_response()
                }
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    (url, media, task)
}

#[tokio::test]
async fn toolkit_rejections_have_no_media_effect_and_reader_faults_stay_unavailable() {
    let (url, media, server) = media_fixture().await;
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.livekit.configured = true;
    state.livekit.api_url = url;
    state.policy = Arc::new(ActorPolicy {
        pool: None,
        unavailable: false,
        protected: BTreeSet::new(),
    });
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (method, path, body) in [
        ("POST", "/scene-admin", json!({"admin":address_of(KEY)})),
        ("DELETE", "/scene-admin", json!({"admin":address_of(KEY)})),
        (
            "POST",
            "/scene-bans",
            json!({"banned_address":address_of(KEY)}),
        ),
    ] {
        let (status, value) = call(&app, method, path, &meta, body, KEY).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}: {value}");
    }
    for (method, path, body) in [
        ("POST", "/scene-admin", json!({"name":"Alice"})),
        (
            "POST",
            "/scene-bans",
            json!({"banned_name":"Alice.dcl.eth"}),
        ),
        ("DELETE", "/scene-bans", json!({"banned_name":"Alice"})),
    ] {
        let (status, value) = call(&app, method, path, &meta, body, KEY).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}: {value}"
        );
    }
    assert!(media.lock().requests.is_empty());
    server.abort();

    for (result, expected) in [
        (Ok(None), StatusCode::NOT_FOUND),
        (Err("provider unavailable"), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let mut state = comms_state(lazy_pool(), Settings::for_tests());
        state.scenes = Arc::new(ToolkitScenes);
        state.policy = Arc::new(ActorPolicy {
            pool: None,
            unavailable: false,
            protected: BTreeSet::new(),
        });
        state.name_owners = Some(Arc::new(Names(result)));
        let app = super::super::router(Arc::new(state));
        let (status, value) = call(
            &app,
            "DELETE",
            "/scene-bans",
            &meta,
            json!({"banned_name":"Alice"}),
            KEY,
        )
        .await;
        assert_eq!(status, expected, "{value}");
    }
}

#[tokio::test]
async fn toolkit_signature_and_policy_fault_matrix_has_no_media_effect() {
    use super::super::auth::test_support::{Shape, signed_at};
    let (url, media, server) = media_fixture().await;
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.livekit.configured = true;
    state.livekit.api_url = url;
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (method, path, key) in [
        ("POST", "/scene-admin", "admin"),
        ("DELETE", "/scene-admin", "admin"),
        ("POST", "/scene-bans", "banned_address"),
        ("DELETE", "/scene-bans", "banned_address"),
    ] {
        let body = json!({key:address_of(OUTSIDER_KEY)}).to_string();
        let stale = (chrono::Utc::now().timestamp_millis() - 120_000).to_string();
        let wrong_meta =
            json!({"signer":"dcl:explorer","realmName":"mixed.dcl.eth","sceneId":"SceneB"});
        for headers in [
            HeaderMap::new(),
            signed(KEY, method, "/wrong-path", &meta.to_string()).await,
            signed(KEY, method, path, &wrong_meta.to_string()).await,
            signed_at(
                KEY,
                Shape::V6,
                method,
                path,
                &meta.to_string(),
                &meta.to_string(),
                &stale,
            )
            .await,
        ] {
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::from(body.clone()))
                .unwrap();
            request.headers_mut().extend(headers);
            let status = app.clone().oneshot(request).await.unwrap().status();
            assert!(
                matches!(status, StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED),
                "{method} {path}: {status}"
            );
        }
        let (status, value) = call(
            &app,
            method,
            path,
            &meta,
            json!({key:address_of(OUTSIDER_KEY)}),
            OUTSIDER_KEY,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{value}");
    }
    assert!(media.lock().requests.is_empty());
    server.abort();
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: None,
        unavailable: true,
        protected: BTreeSet::new(),
    });
    let app = super::super::router(Arc::new(state));
    let (status, value) = call(
        &app,
        "POST",
        "/scene-admin",
        &meta,
        json!({"admin":address_of(OUTSIDER_KEY)}),
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{value}");
}

/// A server reads the admins of the scene it signs, as a scene does: the
/// resolver's answer is kept, and a `place_id` names that scene (its entity
/// id, which older servers send, or its place).
#[tokio::test]
async fn a_server_signed_admin_list_answers_as_the_resolver_says() {
    let server = |scene: &str| {
        let mut meta = metadata("MiXeD.dcl.eth", scene, "1,1");
        meta["signer"] = json!(crate::gatekeeper::auth::SERVER_SIGNER);
        meta
    };
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    // 500: the request reached the deliberately closed store.
    for (scene, path, expected) in [
        ("SceneB", "/scene-admin", 500),
        ("SceneB", "/scene-admin?place_id=SceneB", 500),
        ("SceneB", "/scene-admin?place_id=SceneA", 400),
        ("Gone", "/scene-admin", 400),
        ("Gone", "/scene-admin?place_id=Gone", 400),
    ] {
        let (status, value) = call(&app, "GET", path, &server(scene), Value::Null, KEY).await;
        assert_eq!(status.as_u16(), expected, "{scene} {path}: {value}");
    }
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(crate::interfaces::test_support::StubScenes {
        room: Err(ResolveError::Db(sqlx::Error::PoolClosed)),
        ..Default::default()
    });
    let app = super::super::router(Arc::new(state));
    let (status, value) = call(
        &app,
        "GET",
        "/scene-admin",
        &server("SceneB"),
        Value::Null,
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{value}");
}

#[tokio::test]
async fn toolkit_current_placement_legacy_query_delete_and_mounted_signature_are_preserved() {
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (path, key) in [("/scene-admin", "admin"), ("/scene-bans", "banned_address")] {
        let path = format!("{path}?place_id=SceneB&{key}={}", address_of(OUTSIDER_KEY));
        let mut request = Request::delete(&path).body(Body::empty()).unwrap();
        request.headers_mut().extend(
            signed(
                KEY,
                "delete",
                path.split('?').next().unwrap(),
                &meta.to_string(),
            )
            .await,
        );
        let (status, value) = body_json(app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{value}");
    }
    let historical = metadata("main", "HistoricalGenesis", "42,42");
    let (status, value) = call(
        &app,
        "DELETE",
        "/scene-admin",
        &historical,
        json!({"admin":address_of(OUTSIDER_KEY)}),
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "historical: {value}");
    let mounted = axum::Router::new().nest("/comms-gatekeeper", app);
    let (status, value) = call(
        &mounted,
        "DELETE",
        "/comms-gatekeeper/scene-admin",
        &meta,
        json!({"admin":address_of(OUTSIDER_KEY)}),
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "mounted: {value}");
}

#[tokio::test]
async fn toolkit_store_fault_cannot_reach_media() {
    let (url, media, server) = media_fixture().await;
    let pool = lazy_pool();
    pool.close().await;
    let mut state = comms_state(pool, Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: None,
        unavailable: false,
        protected: BTreeSet::new(),
    });
    state.livekit.configured = true;
    state.livekit.api_url = url;
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (method, path, key) in [
        ("POST", "/scene-admin", "admin"),
        ("DELETE", "/scene-admin", "admin"),
        ("POST", "/scene-bans", "banned_address"),
        ("DELETE", "/scene-bans", "banned_address"),
    ] {
        let (status, value) = call(
            &app,
            method,
            path,
            &meta,
            json!({key:address_of(OUTSIDER_KEY)}),
            KEY,
        )
        .await;
        assert_eq!(
            (status, value),
            past_gate_store_fault(method, path, false),
            "{method} {path}"
        );
    }
    assert!(
        media
            .lock()
            .requests
            .iter()
            .all(|(method, _)| method == "ListRooms"),
        "store failures must not mutate media"
    );
    server.abort();
}

#[tokio::test]
async fn toolkit_ban_listings_bind_unsigned_selectors_to_the_signed_scene() {
    let pool = lazy_pool();
    pool.close().await;
    let mut state = comms_state(pool, Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "MiXeD.dcl.eth", "1,1");
    for path in [
        "/scene-bans?place_id=SceneA",
        "/scene-bans/addresses?place_id=SceneA",
    ] {
        let (status, value) = call(&app, "GET", path, &meta, Value::Null, KEY).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {value}");
    }
}

/// Both ban listings, on a world scene and a Genesis scene: an authorized
/// signer reaches the (closed) store, any other signer gets the upstream 401,
/// and an authority that cannot be decided stays 503.
#[tokio::test]
async fn toolkit_ban_listings_need_the_scene_owner_or_an_admin() {
    let app = |unavailable| {
        let mut state = comms_state(lazy_pool(), Settings::for_tests());
        state.scenes = Arc::new(ToolkitScenes);
        state.policy = Arc::new(ActorPolicy {
            pool: None,
            unavailable,
            protected: BTreeSet::new(),
        });
        super::super::router(Arc::new(state))
    };
    let (decided, undetermined) = (app(false), app(true));
    for meta in [
        metadata("MiXeD.dcl.eth", "SceneB", "1,1"),
        metadata("main", "GenesisA", "42,42"),
    ] {
        for path in ["/scene-bans", "/scene-bans/addresses"] {
            let (status, value) = call(&decided, "GET", path, &meta, Value::Null, KEY).await;
            assert_eq!(
                status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "{meta} {path}: {value}"
            );
            let (status, value) =
                call(&decided, "GET", path, &meta, Value::Null, OUTSIDER_KEY).await;
            assert_eq!(
                (status, value),
                (
                    StatusCode::UNAUTHORIZED,
                    json!({"error":"User does not have permission to list scene bans"})
                ),
                "{meta} {path}"
            );
            let (status, value) = call(&undetermined, "GET", path, &meta, Value::Null, KEY).await;
            assert_eq!(
                status,
                StatusCode::SERVICE_UNAVAILABLE,
                "{meta} {path}: {value}"
            );
        }
    }
}

/// Upstream's `isSceneOwnerOrAdmin` also admits the place's extended
/// holders to the ban listings: a world deployment or streaming grantee, a
/// LAND-document owner, operator, update operator, update manager or
/// approved-for-all address and a lease holder reach the store, an outsider and a
/// stale stored owner still get 401, and grants that cannot be read are 503.
#[tokio::test]
async fn toolkit_ban_listings_admit_extended_holders() {
    let holder = address_of(KEY);
    let (lease_url, server) = lease_document(&checksummed(&holder), "42,42").await;
    let app = |policy: StubPolicy, lease_url: Option<String>| {
        let settings = Settings {
            lease_authorizations_url: lease_url,
            ..Settings::for_tests()
        };
        let mut state = comms_state(lazy_pool(), settings);
        state.scenes = Arc::new(ToolkitScenes);
        state.policy = Arc::new(policy);
        super::super::router(Arc::new(state))
    };
    let world = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    let genesis = metadata("main", "GenesisA", "42,42");
    let grantee = StubPolicy {
        grantees: Ok([Address::parse(&holder).unwrap()].into_iter().collect()),
        ..StubPolicy::default()
    };
    // The ban-protection set still names a previous NAME holder when the
    // owner lookup faults; the listing never reads it.
    let stale_owner = StubPolicy {
        protected: Ok([Address::parse(&holder).unwrap()].into_iter().collect()),
        ..StubPolicy::default()
    };
    let unreadable = StubPolicy {
        grantees: Err(AuthorityNotEstablished::UndeterminedStoreUnavailable {
            store: "world permissions",
            reason_for_operators: "fixture".into(),
        }),
        ..StubPolicy::default()
    };
    let ise = StatusCode::INTERNAL_SERVER_ERROR;
    let mut cases = vec![("world grantee", app(grantee, None), &world, true, ise)];
    for (role, doc) in extended_land_roles(&holder) {
        cases.push((role, app(land_policy(doc), None), &genesis, false, ise));
    }
    cases.extend([
        (
            "lease holder",
            app(StubPolicy::default(), Some(lease_url.clone())),
            &genesis,
            false,
            ise,
        ),
        (
            "stale stored owner",
            app(stale_owner, None),
            &world,
            true,
            StatusCode::UNAUTHORIZED,
        ),
        (
            "unreadable world grants",
            app(unreadable, None),
            &world,
            true,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ]);
    for (case, app, meta, in_world, outcome) in cases {
        for path in ["/scene-bans", "/scene-bans/addresses"] {
            let (status, value) = call(&app, "GET", path, meta, Value::Null, KEY).await;
            assert_eq!(status, outcome, "{case} {path}: {value}");
            if outcome == StatusCode::INTERNAL_SERVER_ERROR {
                let (status, value) =
                    call(&app, "GET", path, meta, Value::Null, OUTSIDER_KEY).await;
                assert_eq!(status, StatusCode::UNAUTHORIZED, "{case} {path}: {value}");
            }
        }
        // The writes share the gate: a holder reaches the store, an outsider
        // is refused.
        for (method, path, key) in [
            ("POST", "/scene-admin", "admin"),
            ("DELETE", "/scene-admin", "admin"),
            ("POST", "/scene-bans", "banned_address"),
            ("DELETE", "/scene-bans", "banned_address"),
        ] {
            let body = json!({ key: "0x00000000000000000000000000000000000000aa" });
            let (status, value) = call(&app, method, path, meta, body.clone(), KEY).await;
            if outcome == StatusCode::INTERNAL_SERVER_ERROR {
                // Past the gate: the store behind it has no database here.
                assert_eq!(
                    (status, value),
                    past_gate_store_fault(method, path, in_world),
                    "{case} {method} {path}"
                );
            } else if outcome == StatusCode::UNAUTHORIZED {
                // A write refuses with 403 where a listing answers 401.
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{case} {method} {path}: {value}"
                );
            } else {
                assert_eq!(status, outcome, "{case} {method} {path}: {value}");
            }
            if outcome == StatusCode::INTERNAL_SERVER_ERROR {
                let (status, value) = call(&app, method, path, meta, body, OUTSIDER_KEY).await;
                assert_eq!(
                    status,
                    StatusCode::FORBIDDEN,
                    "{case} {method} {path}: {value}"
                );
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn toolkit_scene_provider_fault_and_extended_targets_fail_before_media() {
    let (url, media, server) = media_fixture().await;
    let protected = Address::parse(&address_of(OUTSIDER_KEY)).unwrap();
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: None,
        unavailable: false,
        protected: [protected.clone()].into_iter().collect(),
    });
    state.livekit.configured = true;
    state.livekit.api_url = url;
    let app = super::super::router(Arc::new(state));
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (method, path, key) in [
        ("POST", "/scene-admin", "admin"),
        ("DELETE", "/scene-admin", "admin"),
        ("POST", "/scene-bans", "banned_address"),
    ] {
        let (status, value) = call(
            &app,
            method,
            path,
            &meta,
            json!({key:protected.as_str()}),
            KEY,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    }
    assert!(media.lock().requests.is_empty());
    server.abort();
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(StubScenes {
        room: Err(ResolveError::Db(sqlx::Error::PoolClosed)),
        ..Default::default()
    });
    let app = super::super::router(Arc::new(state));
    let (status, value) = call(
        &app,
        "POST",
        "/scene-admin",
        &meta,
        json!({"admin":protected.as_str()}),
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{value}");
}

struct ContractProof([u8; 32]);
#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for ContractProof {
    async fn validate_signature(
        &self,
        contract: &str,
        hash: &[u8],
        _: &[u8],
    ) -> Result<bool, crate::auth::AuthError> {
        Ok(contract.eq_ignore_ascii_case(&address_of(KEY)) && hash == self.0)
    }
}

#[tokio::test]
async fn toolkit_body_writes_keep_contract_wallet_signature_validation() {
    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    for (method, path, key) in [
        ("POST", "/scene-admin", "admin"),
        ("DELETE", "/scene-admin", "admin"),
        ("POST", "/scene-bans", "banned_address"),
        ("DELETE", "/scene-bans", "banned_address"),
    ] {
        let mut headers = signed(KEY, method, path, &meta.to_string()).await;
        let mut link: Value =
            serde_json::from_str(headers["x-identity-auth-chain-1"].to_str().unwrap()).unwrap();
        let hash = alloy_primitives::keccak256(link["payload"].as_str().unwrap()).0;
        link["type"] = json!("ECDSA_EIP_1654_SIGNED_ENTITY");
        headers.insert(
            "x-identity-auth-chain-1",
            HeaderValue::from_str(&link.to_string()).unwrap(),
        );
        for (validator, expected) in [
            (None, StatusCode::SERVICE_UNAVAILABLE),
            (Some(Arc::new(ContractProof(hash))), StatusCode::FORBIDDEN),
            (
                Some(Arc::new(ContractProof([0; 32]))),
                StatusCode::UNAUTHORIZED,
            ),
        ] {
            let mut state = comms_state(lazy_pool(), Settings::for_tests());
            state.scenes = Arc::new(ToolkitScenes);
            state.eip1654 = validator.map(|v| v as Arc<dyn crate::auth::eip1654::Eip1654Validator>);
            let app = super::super::router(Arc::new(state));
            let mut request = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::from(
                    json!({key:address_of(OUTSIDER_KEY)}).to_string(),
                ))
                .unwrap();
            request.headers_mut().extend(headers.clone());
            let (status, value) = body_json(app.oneshot(request).await.unwrap()).await;
            assert_eq!(status, expected, "{method} {path}: {value}");
        }
    }
}

/// The node's validator (`eip1654_budget`, behind the layer that names each
/// request's client source) lets a source start only the pre-auth budget of
/// contract-wallet checks a minute: past it the gatekeeper answers 429 before
/// any `isValidSignature` call, and another source keeps its own budget.
#[tokio::test]
async fn contract_wallet_checks_are_budgeted_per_source_before_any_rpc_call() {
    use crate::shared::eip1654_budget::{SourceBudgeted, scope_client_source};
    use crate::shared::limits::PREAUTH_PER_MINUTE;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    struct Refusing(AtomicUsize);
    #[async_trait::async_trait]
    impl crate::auth::eip1654::Eip1654Validator for Refusing {
        async fn validate_signature(
            &self,
            _: &str,
            _: &[u8],
            _: &[u8],
        ) -> Result<bool, crate::auth::AuthError> {
            self.0.fetch_add(1, SeqCst);
            Ok(false)
        }
    }

    let meta = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    let mut headers = signed(KEY, "POST", "/scene-admin", &meta.to_string()).await;
    let mut link: Value =
        serde_json::from_str(headers["x-identity-auth-chain-1"].to_str().unwrap()).unwrap();
    link["type"] = json!("ECDSA_EIP_1654_SIGNED_ENTITY");
    headers.insert(
        "x-identity-auth-chain-1",
        HeaderValue::from_str(&link.to_string()).unwrap(),
    );
    let calls = Arc::new(Refusing(AtomicUsize::new(0)));
    let mut state = comms_state(lazy_pool(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.eip1654 = Some(Arc::new(SourceBudgeted::new(calls.clone())));
    let app = scope_client_source(super::super::router(Arc::new(state)), Vec::new());
    let send = |peer: &str| {
        let mut request = Request::builder()
            .method("POST")
            .uri("/scene-admin")
            .body(Body::from(
                json!({"admin": address_of(OUTSIDER_KEY)}).to_string(),
            ))
            .unwrap();
        request.headers_mut().extend(headers.clone());
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                peer.parse().unwrap(),
            ));
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    let started = std::time::Instant::now();
    let mut refused = 0;
    loop {
        match send("203.0.113.90:5000").await {
            StatusCode::UNAUTHORIZED => refused += 1,
            StatusCode::TOO_MANY_REQUESTS => break,
            other => panic!("unexpected {other}"),
        }
        assert!(
            refused <= 2 * PREAUTH_PER_MINUTE,
            "the source's budget trips"
        );
    }
    let spent = calls.0.load(SeqCst);
    assert!(refused > 0, "refused contracts first");
    let admitted = crate::shared::eip1654_budget::admitted_within(started.elapsed());
    assert!(
        admitted.contains(&spent),
        "the pre-auth budget of isValidSignature calls: {spent}, {admitted:?}"
    );
    assert_eq!(
        send("203.0.113.90:5000").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        calls.0.load(SeqCst),
        spent,
        "no isValidSignature call past the budget"
    );
    assert_eq!(
        send("198.51.100.90:5000").await,
        StatusCode::UNAUTHORIZED,
        "another source keeps its own budget"
    );
}

#[tokio::test]
async fn toolkit_all_writes_persist_get_state_and_target_canonical_metadata_and_connected_ban_fixture()
 {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!(
            "GUARDED toolkit persisted-state and Twirp closure: CATALYST_TEST_DATABASE_URL unset"
        );
        return;
    };
    let (url, media, server) = media_fixture().await;
    let target = Address::parse(&address_of(&random_key())).unwrap();
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    state.name_owners = Some(Arc::new(Names(Ok(Some(target.clone())))));
    state.livekit.configured = true;
    state.livekit.api_url = url;
    let app = super::super::router(Arc::new(state));
    // Literals independent of the room helper pin canonical mixed-case scope.
    for (realm, scene, parcel, rooms) in [
        ("main", "GenesisA", "42,42", vec!["scene:main:GenesisA"]),
        (
            "Single.eth",
            "SingleHash",
            "0,0",
            vec!["world-single.eth", "w1:a:single.ethSingleHash"],
        ),
        (
            "MiXeD.dcl.eth",
            "SceneA",
            "0,0",
            vec!["world-mixed.dcl.eth", "w1:d:mixed.dcl.ethSceneA"],
        ),
        (
            "MIXED.DCL.ETH",
            "SceneB",
            "1,1",
            vec!["world-mixed.dcl.eth", "w1:d:mixed.dcl.ethSceneB"],
        ),
    ] {
        let meta = metadata(realm, scene, parcel);
        let checksum = target
            .as_str()
            .parse::<alloy_primitives::Address>()
            .unwrap()
            .to_checksum(None);
        let before_media = media.lock().requests.len();
        for (method, path, key) in [
            ("POST", "/scene-admin", "admin"),
            ("DELETE", "/scene-admin", "admin"),
            ("POST", "/scene-bans", "banned_address"),
            ("DELETE", "/scene-bans", "banned_address"),
        ] {
            for (body, signer, status) in [
                (
                    json!({key:target.as_str(),"place_id":"OtherScene"}),
                    KEY,
                    StatusCode::BAD_REQUEST,
                ),
                (
                    json!({key:target.as_str()}),
                    OUTSIDER_KEY,
                    StatusCode::FORBIDDEN,
                ),
            ] {
                let (actual, value) = call(&app, method, path, &meta, body, signer).await;
                assert_eq!(actual, status, "{realm} {method} {path}: {value}");
            }
        }
        assert_eq!(media.lock().requests.len(), before_media);
        let rows:i64=sqlx::query_scalar("SELECT (SELECT count(*) FROM social.scene_admins WHERE place_id=$1 AND admin_address=$2 AND active)+(SELECT count(*) FROM social.scene_bans WHERE place_id=$1 AND banned_address=$2)")
            .bind(scene).bind(&target).fetch_one(&pool).await.unwrap();
        assert_eq!(
            rows, 0,
            "rejections must leave no persisted target mutation"
        );
        for named in [false, true] {
            let body = if named {
                json!({"name":"Alice.dcl.eth"})
            } else {
                json!({"admin":checksum})
            };
            let (status, value) = call(&app, "POST", "/scene-admin", &meta, body, KEY).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{realm} {scene}: {value}");
            let (status, value) = call(&app, "GET", "/scene-admin", &meta, Value::Null, KEY).await;
            assert_eq!(status, StatusCode::OK, "{value}");
            assert!(
                value
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["admin"] == target.as_str())
            );
            let admins: BTreeSet<String> = value
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["admin"].as_str().unwrap().to_owned())
                .collect();
            for room in &rooms {
                let data = media.lock();
                assert_eq!(
                    data.metadata[*room]["sceneAdmins"],
                    if room.starts_with("world-") {
                        json!([target.as_str()])
                    } else {
                        json!(admins)
                    }
                );
                assert_eq!(data.metadata[*room]["presenters"], json!(["canary"]));
            }
            let (status, value) = call(
                &app,
                "DELETE",
                "/scene-admin",
                &meta,
                json!({"admin":checksum}),
                KEY,
            )
            .await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
            let (_, value) = call(&app, "GET", "/scene-admin", &meta, Value::Null, KEY).await;
            assert!(
                !value
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["admin"] == target.as_str())
            );
            let remaining_admins: BTreeSet<String> = value
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["admin"].as_str().unwrap().to_owned())
                .collect();
            for room in &rooms {
                media
                    .lock()
                    .connected
                    .entry((*room).into())
                    .or_default()
                    .insert(target.as_str().into());
            }
            let body = if named {
                json!({"banned_name":"Alice"})
            } else {
                json!({"banned_address":checksum})
            };
            let (status, value) = call(&app, "POST", "/scene-bans", &meta, body, KEY).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
            let (status, value) = call(&app, "GET", "/scene-bans", &meta, Value::Null, KEY).await;
            assert_eq!(status, StatusCode::OK, "{value}");
            assert!(
                value["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["bannedAddress"] == target.as_str())
            );
            if realm != "main" {
                let mut alias = meta.clone();
                alias["sceneId"] = json!(realm);
                let (status, value) =
                    call(&app, "GET", "/scene-bans", &alias, Value::Null, KEY).await;
                assert_eq!(status, StatusCode::OK, "{value}");
                assert!(
                    value["results"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|entry| entry["bannedAddress"] == target.as_str())
                );
                let (status, value) = call(
                    &app,
                    "GET",
                    "/scene-bans/addresses",
                    &alias,
                    Value::Null,
                    KEY,
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{value}");
                assert!(
                    value["results"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(target.as_str()))
                );
            }
            for room in &rooms {
                let data = media.lock();
                assert!(!data.connected[*room].contains(target.as_str()));
                assert_eq!(
                    data.metadata[*room]["bannedAddresses"],
                    json!([target.as_str()])
                );
            }
            let body = if named {
                json!({"banned_name":"Alice.dcl.eth"})
            } else {
                json!({"banned_address":checksum})
            };
            let (status, value) = call(&app, "DELETE", "/scene-bans", &meta, body, KEY).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
            let (_, value) = call(&app, "GET", "/scene-bans", &meta, Value::Null, KEY).await;
            assert!(
                !value["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["bannedAddress"] == target.as_str())
            );
            for room in &rooms {
                let data = media.lock();
                assert_eq!(
                    data.metadata[*room]["sceneAdmins"],
                    if room.starts_with("world-") {
                        json!([])
                    } else {
                        json!(remaining_admins)
                    }
                );
                assert_eq!(data.metadata[*room]["bannedAddresses"], json!([]));
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn notification_failure_rolls_back_scene_ban_before_kick_or_room_metadata() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!(
            "GUARDED moderation notice failure/media assertions: CATALYST_TEST_DATABASE_URL unset"
        );
        return;
    };
    let (url, media, server) = media_fixture().await;
    let directory = Arc::new(crate::interfaces::test_support::StubDirectory::default());
    directory
        .fail_moderation_notifications
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let target = Address::parse(&address_of(&random_key())).unwrap();
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    state.moderation =
        super::super::moderation::Moderation::with_social(pool.clone(), directory.clone());
    state.social = directory;
    state.livekit.configured = true;
    state.livekit.api_url = url;
    let app = super::super::router(Arc::new(state));
    let (status, response) = call(
        &app,
        "POST",
        "/scene-bans",
        &metadata("MiXeD.dcl.eth", "SceneB", "1,1"),
        json!({"banned_address":target.as_str()}),
        KEY,
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    assert!(
        media
            .lock()
            .requests
            .iter()
            .all(|(method, _)| method == "ListRooms"),
        "failed persistence must not kick or alter room metadata"
    );
    let counts: (i64, i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM social.scene_bans WHERE banned_address=$1),(SELECT count(*) FROM social.livekit_removal_intents WHERE wallet=$1),(SELECT count(*) FROM social.notifications WHERE address=$1)").bind(&target).fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (0, 0, 0));
    let scopes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.world_lobby_metadata WHERE room_name='world-mixed.dcl.eth'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        scopes, 0,
        "notification failure rolls the lobby operation back with its canonical ban"
    );
    server.abort();
}

#[tokio::test]
async fn unban_commits_during_inventory_outage_and_preserves_a_reban_during_metadata_write() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    for reban in [false, true] {
        let (url, media, server) = media_fixture().await;
        let target = Address::parse(&address_of(&random_key())).unwrap();
        let key = "mixed.dcl.eth:1,1";
        let rooms = ["world-mixed.dcl.eth", "w1:d:mixed.dcl.ethSceneB"];
        sqlx::query(
            "INSERT INTO social.scene_bans(place_id,banned_address,banned_by) VALUES($1,$2,$2)",
        )
        .bind(key)
        .bind(&target)
        .execute(&pool)
        .await
        .unwrap();
        {
            let mut data = media.lock();
            data.fail_inventory = !reban;
            if reban {
                data.reban_on_remove = Some((pool.clone(), key.into(), target.clone()));
            }
            for room in rooms {
                data.metadata.insert(
                    room.into(),
                    json!({"bannedAddresses":[target.as_str()],"presenters":["canary"]}),
                );
            }
        }
        let mut state = comms_state(pool.clone(), Settings::for_tests());
        state.scenes = Arc::new(ToolkitScenes);
        state.policy = Arc::new(ActorPolicy {
            pool: Some(pool.clone()),
            unavailable: false,
            protected: BTreeSet::new(),
        });
        state.livekit.configured = true;
        state.livekit.api_url = url;
        let state = Arc::new(state);
        let app = super::super::router(state.clone());
        let (status, value) = call(
            &app,
            "DELETE",
            "/scene-bans",
            &metadata("MiXeD.dcl.eth", "SceneB", "1,1"),
            json!({"banned_address":target.as_str()}),
            KEY,
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{value}");
        assert_eq!(
            state
                .moderation
                .is_scene_banned(key, &target)
                .await
                .unwrap(),
            reban
        );
        {
            let data = media.lock();
            assert!(
                data.reban_on_remove.is_none(),
                "fixture re-banned during the stale metadata write"
            );
            for room in rooms {
                assert_eq!(
                    data.metadata[room]["bannedAddresses"],
                    if reban {
                        json!([target.as_str()])
                    } else {
                        json!([])
                    }
                );
                assert_eq!(data.metadata[room]["presenters"], json!(["canary"]));
            }
        }
        server.abort();
    }
}

/// The answer of a moderation write whose caller passed the gate and whose
/// store is closed. Removing an admin looks the target up first, and banning
/// where the live scene rooms cannot be listed fails there; both answer 503.
/// The admin 503 only shows "past the gate" because these fixtures' policies
/// never read `social.scene_admins`; a pooled policy's gate answers the same.
fn past_gate_store_fault(method: &str, path: &str, rooms_unlisted: bool) -> (StatusCode, Value) {
    match (method, path) {
        ("DELETE", "/scene-admin") => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "could not determine authority: backing store social.scene_admins unavailable"}),
        ),
        ("POST", "/scene-bans") if rooms_unlisted => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Scene room inventory unavailable; retry the moderation request."}),
        ),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal Server Error"}),
        ),
    }
}

/// While the attached land-authz index is not published, a Genesis scene's
/// admin listing cannot tell which admins LAND protects: it answers the
/// index's 503 instead of a list that marks every admin removable, and the
/// removal of that admin names the same source.
#[tokio::test]
async fn genesis_admin_listing_and_removal_name_the_unready_land_index() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let target = Address::parse(&address_of(&random_key())).unwrap();
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    let writable = super::super::router(Arc::new(state));
    let genesis = metadata("main", "GenesisA", "42,42");
    let (status, value) = call(
        &writable,
        "POST",
        "/scene-admin",
        &genesis,
        json!({"admin":target.as_str()}),
        KEY,
    )
    .await;
    assert!(status.is_success(), "{status}: {value}");

    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(crate::interfaces::test_support::StubPolicy {
        admin: PermissionDecision::Allowed,
        land: Err(AuthorityNotEstablished::land_index_not_ready()),
        ..Default::default()
    });
    let unready = super::super::router(Arc::new(state));
    let expected = json!({"error": scene::LAND_INDEX_UNREADY_MSG});
    let (status, value) = call(&unready, "GET", "/scene-admin", &genesis, Value::Null, KEY).await;
    assert_eq!(
        (status, value),
        (StatusCode::SERVICE_UNAVAILABLE, expected.clone()),
        "the listing"
    );
    let (status, value) = call(
        &unready,
        "DELETE",
        "/scene-admin",
        &genesis,
        json!({"admin":target.as_str()}),
        KEY,
    )
    .await;
    assert_eq!(
        (status, value),
        (StatusCode::SERVICE_UNAVAILABLE, expected),
        "the removal"
    );
}

fn lobby_state(pool: PgPool, api_url: &str, configured: bool) -> SharedState {
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    state.livekit.api_url = api_url.into();
    state.livekit.configured = configured;
    Arc::new(state)
}

async fn lobby_write(app: &axum::Router, method: &str, path: &str, scene: &str, target: &Address) {
    let key = if path == "/scene-admin" {
        "admin"
    } else {
        "banned_address"
    };
    let parcel = if scene == "SceneA" { "0,0" } else { "1,1" };
    let (status, body) = call(
        app,
        method,
        path,
        &metadata("mixed.dcl.eth", scene, parcel),
        json!({key:target.as_str()}),
        KEY,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "{method} {path} {scene}: {body}"
    );
}

#[tokio::test]
async fn world_lobby_operations_survive_disabled_replica_and_do_not_union_scene_authority() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let second = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let (url, media, server) = media_fixture().await;
    let enabled = lobby_state(pool.clone(), &url, true);
    let disabled = lobby_state(second.clone(), &url, false);
    let a = super::super::router(enabled.clone());
    let b = super::super::router(disabled);
    let target = wallet();
    for (path, field) in [
        ("/scene-admin", "sceneAdmins"),
        ("/scene-bans", "bannedAddresses"),
    ] {
        lobby_write(&a, "POST", path, "SceneA", &target).await;
        lobby_write(&b, "POST", path, "SceneB", &target).await;
        lobby_write(&a, "DELETE", path, "SceneA", &target).await;
        assert_eq!(
            media.lock().metadata["world-mixed.dcl.eth"][field],
            json!([])
        );
        let canonical: bool = if path == "/scene-admin" {
            let place = resolved(
                RealmId::World(WorldName::parse("mixed.dcl.eth").unwrap()),
                "SceneB",
                Parcel::parse("1,1").unwrap(),
            )
            .deployment
            .unwrap()
            .place_key();
            matches!(
                enabled.moderation.admin_decision(&place, &target).await,
                PermissionDecision::Allowed
            )
        } else {
            enabled
                .moderation
                .is_scene_banned("mixed.dcl.eth:1,1", &target)
                .await
                .unwrap()
        };
        assert!(
            canonical,
            "SceneB's canonical authority survives SceneA's lobby removal"
        );
        if path == "/scene-bans" {
            lobby_write(&b, "POST", path, "SceneB", &target).await;
            lobby_write(&a, "DELETE", path, "SceneA", &target).await;
            assert_eq!(
                media.lock().metadata["world-mixed.dcl.eth"][field],
                json!([]),
                "accepted no-row unban remains a lobby removal"
            );
        }
        lobby_write(&b, "DELETE", path, "SceneB", &target).await;
    }
    let negatives: i64 =
        sqlx::query_scalar("SELECT count(*) FROM social.world_lobby_members WHERE NOT enabled")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(negatives, 0);
    second.close().await;
    server.abort();
}

#[tokio::test]
async fn world_lobby_bootstrap_preserves_legacy_members_and_concurrent_explicit_operations() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let (url, media, server) = media_fixture().await;
    let state = lobby_state(pool.clone(), &url, true);
    let disabled = super::super::router(lobby_state(pool.clone(), &url, false));
    let removed = wallet();
    let added = wallet();
    let legacy = wallet();
    let room = "world-mixed.dcl.eth";
    lobby_write(&disabled, "DELETE", "/scene-bans", "SceneA", &removed).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = {
        let mut data = media.lock();
        data.metadata.insert(room.into(),json!({"bannedAddresses":[removed.as_str(),legacy.as_str()],"sceneAdmins":[],"presenters":["canary"],"other":"kept"}));
        data.observation_gate = Some(gate.clone());
        data.observation_started.clone()
    };
    let worker = state.clone();
    let project =
        tokio::spawn(
            async move { super::super::room_metadata::project(&worker, room, None).await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    lobby_write(&disabled, "POST", "/scene-bans", "SceneB", &added).await;
    lobby_write(&disabled, "DELETE", "/scene-bans", "SceneB", &removed).await;
    gate.notify_one();
    project.await.unwrap().unwrap();
    let actual: BTreeSet<String> =
        serde_json::from_value(media.lock().metadata[room]["bannedAddresses"].clone()).unwrap();
    assert_eq!(
        actual,
        [legacy.to_string(), added.to_string()]
            .into_iter()
            .collect()
    );
    assert_eq!(media.lock().metadata[room]["presenters"], json!(["canary"]));
    assert_eq!(media.lock().metadata[room]["other"], "kept");
    let facts:(bool,i64)=sqlx::query_as("SELECT initialized,(SELECT count(*) FROM social.world_lobby_members WHERE room_name=$1 AND NOT enabled) FROM social.world_lobby_metadata WHERE room_name=$1")
        .bind(room).fetch_one(&pool).await.unwrap();
    assert_eq!(facts, (true, 0));
    server.abort();
}

#[tokio::test]
async fn world_lobby_missing_and_malformed_bootstrap_stay_pending_until_restart_repair() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let (url, media, server) = media_fixture().await;
    let room = "world-mixed.dcl.eth";
    let state = lobby_state(pool.clone(), &url, true);
    let disabled = super::super::router(lobby_state(pool.clone(), &url, false));
    let target = wallet();
    lobby_write(&disabled, "POST", "/scene-bans", "SceneA", &target).await;
    media.lock().missing_rooms.insert(room.into());
    assert!(
        super::super::room_metadata::project(&state, room, None)
            .await
            .unwrap()
            .is_none()
    );
    media.lock().missing_rooms.clear();
    media
        .lock()
        .metadata
        .insert(room.into(), json!({"bannedAddresses":"invalid"}));
    assert!(
        super::super::room_metadata::project(&state, room, None)
            .await
            .is_err()
    );
    let facts:(bool,i64)=sqlx::query_as("SELECT initialized,(SELECT count(*) FROM social.room_metadata_projection WHERE room_name=$1) FROM social.world_lobby_metadata WHERE room_name=$1")
        .bind(room).fetch_one(&pool).await.unwrap();
    assert_eq!(facts, (false, 0));
    media
        .lock()
        .metadata
        .insert(room.into(), json!({"presenters":[],"other":"kept"}));
    let restarted = lobby_state(pool.clone(), &url, true);
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    super::super::room_metadata::spawn_recovery(&restarted, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if media.lock().metadata[room]["bannedAddresses"] == json!([target.as_str()]) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
    server.abort();
}

#[tokio::test]
async fn world_lobby_delayed_projection_is_repaired_from_an_independent_pool() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let second = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let (url, media, server) = media_fixture().await;
    let state = lobby_state(pool.clone(), &url, true);
    let b = lobby_state(second.clone(), &url, true);
    let disabled = super::super::router(lobby_state(second.clone(), &url, false));
    let target = wallet();
    let room = "world-mixed.dcl.eth";
    lobby_write(&disabled, "POST", "/scene-bans", "SceneA", &target).await;
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = {
        let mut data = media.lock();
        data.update_gate = Some(gate.clone());
        data.update_started.clone()
    };
    let worker = state.clone();
    let old =
        tokio::spawn(
            async move { super::super::room_metadata::project(&worker, room, None).await },
        );
    tokio::time::timeout(std::time::Duration::from_secs(3), started.notified())
        .await
        .unwrap();
    lobby_write(&disabled, "DELETE", "/scene-bans", "SceneA", &target).await;
    sqlx::query("UPDATE social.room_metadata_projection SET claim_until=now()-interval '1 second' WHERE room_name=$1")
        .bind(room).execute(&second).await.unwrap();
    super::super::room_metadata::project(&b, room, None)
        .await
        .unwrap();
    assert_eq!(media.lock().metadata[room]["bannedAddresses"], json!([]));
    gate.notify_one();
    old.await.unwrap().unwrap();
    assert_eq!(
        media.lock().metadata[room]["bannedAddresses"],
        json!([target.as_str()])
    );
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    super::super::room_metadata::spawn_recovery(&b, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while media.lock().metadata[room]["bannedAddresses"] != json!([]) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
    second.close().await;
    server.abort();
}

#[tokio::test]
async fn world_lobby_due_scan_advances_past_missing_rooms_without_inventory_discovery() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let (url, media, server) = media_fixture().await;
    let state = lobby_state(pool.clone(), &url, true);
    let target = wallet();
    for n in 0..18 {
        let room = format!("world-fair-{n:02}.dcl.eth");
        state
            .moderation
            .add_admin("scene", &target, &target, Some(&room))
            .await
            .unwrap();
        media.lock().missing_rooms.insert(room);
    }
    let available = "world-fair-99.dcl.eth";
    state
        .moderation
        .add_admin("scene", &target, &target, Some(available))
        .await
        .unwrap();
    media.lock().fail_inventory = true;
    let jobs = crate::jobs::Jobs::new()
        .with_fleet_jobs(false)
        .with_first_pass_now(true);
    super::super::room_metadata::spawn_recovery(&state, &jobs);
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            if media
                .lock()
                .metadata
                .get(available)
                .is_some_and(|value| value["sceneAdmins"] == json!([target.as_str()]))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("durable due work reaches the second page without full provider inventory");
    assert!(
        jobs.shutdown(std::time::Duration::from_secs(2))
            .await
            .is_empty()
    );
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.world_lobby_metadata WHERE NOT initialized",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pending, 18, "missing scopes never become empty authority");
    server.abort();
}

#[tokio::test]
async fn world_lobby_successful_churn_keeps_no_address_history() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (url, media, server) = media_fixture().await;
    let state = lobby_state(pool.clone(), &url, true);
    let room = "world-churn.dcl.eth";
    let target = wallet();
    state
        .moderation
        .add_admin("scene", &target, &target, Some(room))
        .await
        .unwrap();
    super::super::room_metadata::project(&state, room, None)
        .await
        .unwrap();
    for _ in 0..1000 {
        state
            .moderation
            .remove_admin("scene", &target, Some(room))
            .await
            .unwrap();
        state
            .moderation
            .add_admin("scene", &target, &target, Some(room))
            .await
            .unwrap();
    }
    state
        .moderation
        .remove_admin("scene", &target, Some(room))
        .await
        .unwrap();
    super::super::room_metadata::project(&state, room, None)
        .await
        .unwrap();
    let retained:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM social.world_lobby_metadata),(SELECT count(*) FROM social.world_lobby_members)")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(retained, (1, 0));
    assert_eq!(media.lock().metadata[room]["sceneAdmins"], json!([]));
    server.abort();
}

#[tokio::test]
async fn scene_screens_answer_what_an_admin_set_to_a_client_that_starts_later() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!("GUARDED scene screens through the router: CATALYST_TEST_DATABASE_URL unset");
        return;
    };
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    let app = super::super::router(Arc::new(state));
    let scene = metadata("MiXeD.dcl.eth", "SceneA", "0,0");
    let path = "/scene-screens";
    let cast = json!({"entity": 512, "src": "livekit-video://current-stream", "playing": true,
        "volume": 0.5, "loop": false, "source": "dcl-cast"});

    // Before any write a screen shows what the scene deployed.
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), OUTSIDER_KEY).await,
        (StatusCode::OK, json!({"screens": []}))
    );
    // A visitor cannot set a screen.
    let (status, _) = call(&app, "PUT", path, &scene, cast.clone(), OUTSIDER_KEY).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for invalid in [
        json!({"src": "https://example.test/a.mp4"}),
        json!({"entity": -1, "src": ""}),
        json!({"entity": 512, "src": "a".repeat(2049)}),
        json!({"entity": 512, "src": "a\nb"}),
        json!({"entity": 512, "src": "", "volume": 1.5}),
        json!({"entity": 512, "src": "", "source": "other"}),
    ] {
        let (status, _) = call(&app, "PUT", path, &scene, invalid.clone(), KEY).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), KEY).await.1,
        json!({"screens": []})
    );

    // The owner sets it with no other client in the scene; a visitor who starts later reads it.
    let (status, _) = call(&app, "PUT", path, &scene, cast.clone(), KEY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), OUTSIDER_KEY).await,
        (StatusCode::OK, json!({"screens": [cast]}))
    );
    // Another scene of the world is another place.
    let other = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    assert_eq!(
        call(&app, "GET", path, &other, json!({}), OUTSIDER_KEY)
            .await
            .1,
        json!({"screens": []})
    );
    // A later change replaces the screen; the fields it leaves out are stored as absent.
    let off = json!({"entity": 512, "src": ""});
    let (status, _) = call(&app, "PUT", path, &scene, off.clone(), KEY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), OUTSIDER_KEY)
            .await
            .1,
        json!({"screens": [off]})
    );
}

#[tokio::test]
async fn scene_screens_belong_to_one_deployment_and_are_bounded() {
    use super::super::moderation::screens::{MAX_SCREENS, Screen};
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!("GUARDED scene screens store: CATALYST_TEST_DATABASE_URL unset");
        return;
    };
    let store = super::super::moderation::Moderation::new(pool);
    let by = Address::parse(&address_of(KEY)).unwrap();
    let screen = |entity: u32, src: &str| Screen {
        entity,
        src: src.to_owned(),
        playing: Some(true),
        volume: None,
        looping: None,
        source: None,
    };
    for entity in 0..u32::try_from(MAX_SCREENS).unwrap() {
        assert!(
            store
                .put_screen("place", "first", &screen(entity, "a"), &by)
                .await
                .unwrap()
        );
    }
    // A full place takes a change of a screen it has, and no new screen.
    assert!(
        store
            .put_screen("place", "first", &screen(0, "b"), &by)
            .await
            .unwrap()
    );
    assert!(
        !store
            .put_screen("place", "first", &screen(4000, "a"), &by)
            .await
            .unwrap()
    );
    let first = store.screens("place", "first").await.unwrap();
    assert_eq!(first.len(), usize::try_from(MAX_SCREENS).unwrap());
    assert_eq!(first[0], screen(0, "b"));
    assert!(store.screens("other", "first").await.unwrap().is_empty());

    // Entity numbers of another deployment name other things: its first write drops them.
    assert!(store.screens("place", "second").await.unwrap().is_empty());
    assert!(
        store
            .put_screen("place", "second", &screen(7, "c"), &by)
            .await
            .unwrap()
    );
    assert!(store.screens("place", "first").await.unwrap().is_empty());
    assert_eq!(
        store.screens("place", "second").await.unwrap(),
        vec![screen(7, "c")]
    );
}

#[tokio::test]
async fn scene_screens_take_a_write_from_an_admin_while_the_grant_is_active() {
    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        eprintln!("GUARDED scene screens admin write: CATALYST_TEST_DATABASE_URL unset");
        return;
    };
    let mut state = comms_state(pool.clone(), Settings::for_tests());
    state.scenes = Arc::new(ToolkitScenes);
    state.policy = Arc::new(ActorPolicy {
        pool: Some(pool.clone()),
        unavailable: false,
        protected: BTreeSet::new(),
    });
    let app = super::super::router(Arc::new(state));
    let scene = metadata("MiXeD.dcl.eth", "SceneA", "0,0");
    let other = metadata("MiXeD.dcl.eth", "SceneB", "1,1");
    let path = "/scene-screens";
    let admin_key = random_key();
    let admin = json!({"admin": address_of(&admin_key)});
    let screen = |src: &str| json!({"entity": 512, "src": src});

    // A wallet with no grant is a visitor.
    let (status, _) = call(&app, "PUT", path, &scene, screen("a.mp4"), &admin_key).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The owner grants it on SceneA: it writes there, and not on another scene of the world.
    let (status, body) = call(&app, "POST", "/scene-admin", &scene, admin.clone(), KEY).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, _) = call(&app, "PUT", path, &scene, screen("a.mp4"), &admin_key).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "PUT", path, &other, screen("a.mp4"), &admin_key).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), OUTSIDER_KEY)
            .await
            .1,
        json!({"screens": [screen("a.mp4")]})
    );
    assert_eq!(
        call(&app, "GET", path, &other, json!({}), OUTSIDER_KEY)
            .await
            .1,
        json!({"screens": []})
    );

    // Once the grant is removed the wallet writes no more; what it set stays.
    let (status, body) = call(&app, "DELETE", "/scene-admin", &scene, admin, KEY).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, _) = call(&app, "PUT", path, &scene, screen("b.mp4"), &admin_key).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        call(&app, "GET", path, &scene, json!({}), OUTSIDER_KEY)
            .await
            .1,
        json!({"screens": [screen("a.mp4")]})
    );
}
