//! Room identity conformance at signed HTTP and LiveKit Twirp boundaries.
//! Scene identity is deterministic; mint and durable revocation fixtures use scratch storage.
use super::*;
use crate::interfaces::SceneIdentity;
use crate::rooms::{ActiveDeployment, ResolveError, ResolvedRoom, RoomRequest};
use crate::world_identity::{Parcel, RealmId, SceneId, WorldName};

struct Catalogue;

fn deployment(world: &WorldName, id: &str) -> ActiveDeployment {
    let base = Parcel::parse(if id == "SceneA" { "0,0" } else { "1,1" }).unwrap();
    ActiveDeployment {
        title: None,
        scene_id: SceneId::parse(id).unwrap(),
        parcels: [base].into_iter().collect(),
        base,
        namespace: crate::world_identity::SceneNamespace::new(
            &RealmId::World(world.clone()),
            base,
            None,
        ),
        local: true,
    }
}

#[async_trait::async_trait]
impl SceneIdentity for Catalogue {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        use crate::rooms::{RoomRefusal as R, refused_room};
        let reason = match room {
            "world-foo.dcl.eth-scene" => Some(R::Ambiguous),
            "world-mixed.dcl.eth-scenea" => Some(R::Legacy),
            "world-deleted.dcl.eth-scene" => Some(R::Unresolved),
            _ => None,
        };
        if let Some(reason) = reason {
            return Ok(refused_room(room, reason));
        }
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        let (world, dep) = match request {
            RoomRequest::NamedWorldScene { room } => {
                if room == "w1:j:mixed.dcl.eth-otherSceneA" {
                    let world = WorldName::parse("mixed.dcl.eth-other").unwrap();
                    let dep = deployment(&world, "SceneA");
                    return Ok(ResolvedRoom {
                        realm: RealmId::World(world),
                        scene_id: Some(dep.scene_id.clone()),
                        deployment: Some(dep),
                        room: room.to_owned(),
                    });
                }
                let id = match room {
                    "w1:d:mixed.dcl.ethSceneA" => "SceneA",
                    "w1:d:mixed.dcl.ethSceneB" => "SceneB",
                    _ => return Err(ResolveError::UnresolvedRoom(room.to_owned())),
                };
                let world = WorldName::parse("mixed.dcl.eth").unwrap();
                let dep = deployment(&world, id);
                return Ok(ResolvedRoom {
                    realm: RealmId::World(world),
                    scene_id: Some(dep.scene_id.clone()),
                    deployment: Some(dep),
                    room: room.to_owned(),
                });
            }
            RoomRequest::WorldLobby { world } => (world, None),
            RoomRequest::WorldScene { world, scene } => {
                let dep = self.world_scene(world, scene).await?.ok_or_else(|| {
                    ResolveError::SceneNotInWorld {
                        world: world.to_string(),
                        scene: scene.to_string(),
                    }
                })?;
                (world, Some(dep))
            }
            RoomRequest::Adapter {
                realm: RealmId::World(world),
                scene,
            } => {
                let dep = if scene.is_world_shaped() {
                    self.world_active_scene(world).await?
                } else {
                    self.world_scene(world, scene).await?
                }
                .ok_or_else(|| ResolveError::WorldHasNoScene(world.to_string()))?;
                (world, Some(dep))
            }
            RoomRequest::Parcel {
                realm: RealmId::World(world),
                parcel,
            } => {
                let id = match parcel.canonical().as_str() {
                    "0,0" => "SceneA",
                    "1,1" => "SceneB",
                    _ => {
                        return Err(ResolveError::NoSceneAtParcel {
                            realm: world.to_string(),
                            parcel: parcel.to_string(),
                        });
                    }
                };
                (
                    world,
                    self.world_scene(world, &SceneId::parse(id).unwrap())
                        .await?,
                )
            }
            // One Genesis scene; any other is not deployed here.
            RoomRequest::Adapter {
                realm: realm @ RealmId::Shared(_),
                scene,
            } if scene.as_str() == "GenesisA" => {
                let base = Parcel::parse("5,5").unwrap();
                return Ok(ResolvedRoom {
                    room: crate::rooms::gatekeeper_scene_room(realm.as_str(), scene.as_str()),
                    scene_id: Some(scene.clone()),
                    deployment: Some(ActiveDeployment {
                        title: None,
                        scene_id: scene.clone(),
                        parcels: [base].into_iter().collect(),
                        base,
                        namespace: crate::world_identity::SceneNamespace::new(realm, base, None),
                        local: true,
                    }),
                    realm: realm.clone(),
                });
            }
            RoomRequest::Adapter {
                realm: RealmId::Shared(_),
                scene,
            } => return Err(ResolveError::UnresolvedRoom(scene.to_string())),
            _ => panic!("this fixture resolves world rooms only"),
        };
        let room = match &dep {
            Some(dep) => crate::rooms::worlds_service_scene_room(world, &dep.scene_id),
            None => crate::rooms::worlds_service_world_room(world),
        };
        Ok(ResolvedRoom {
            realm: RealmId::World(world.clone()),
            scene_id: dep.as_ref().map(|d| d.scene_id.clone()),
            deployment: dep,
            room,
        })
    }

    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        Ok(
            ((world.key() == "mixed.dcl.eth" && matches!(scene.as_str(), "SceneA" | "SceneB"))
                || (world.key() == "single.eth" && scene.as_str() == "SingleHash"))
                .then(|| deployment(world, scene.as_str())),
        )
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

fn canonical_state() -> CommsState {
    let mut state = comms_state(lazy_pool(), with_authoritative(AUTHORITATIVE_KEY))
        .with_ban_status(Arc::new(
            super::super::moderation::test_support::StubBanStatus(Ok(None)),
        ));
    state.scenes = Arc::new(Catalogue);
    state.presence.complete_empty_fixture();
    state
}

// Mints order their signed authorization stamp against the durable world row.
async fn canonical_stored_state(worlds: &[&str]) -> Option<CommsState> {
    let pool = scratch().await?;
    for world in worlds {
        sqlx::query("INSERT INTO worlds.worlds (name) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(WorldName::parse(world).unwrap().key())
            .execute(&pool)
            .await
            .unwrap();
    }
    let mut state = canonical_state();
    state.pool = pool;
    Some(state)
}

fn jwt_claims(adapter: &str) -> serde_json::Value {
    super::super::livekit::decode_jwt_payload(adapter.split("access_token=").nth(1).unwrap())
}

struct BoundaryCatalogue {
    world: WorldName,
    scene: SceneId,
}

#[async_trait::async_trait]
impl SceneIdentity for BoundaryCatalogue {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        let (world, scene) = match request {
            RoomRequest::WorldScene { world, scene } => (world.clone(), scene.clone()),
            RoomRequest::NamedWorldScene { room } => crate::rooms::decode_world_scene_room(room)
                .ok_or_else(|| ResolveError::UnresolvedRoom(room.into()))?,
            _ => panic!("boundary fixture expects an exact world scene"),
        };
        let dep = self.world_scene(&world, &scene).await?.ok_or_else(|| {
            ResolveError::SceneNotInWorld {
                world: world.to_string(),
                scene: scene.to_string(),
            }
        })?;
        Ok(ResolvedRoom {
            realm: RealmId::World(world.clone()),
            scene_id: Some(scene.clone()),
            deployment: Some(dep),
            room: crate::rooms::worlds_service_scene_room(&world, &scene),
        })
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        Ok((world == &self.world && scene == &self.scene)
            .then(|| deployment(world, scene.as_str())))
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        self.world_scene(world, &self.scene).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

async fn mint_boundary_token(world: &str, scene: &str) -> Option<(Arc<CommsState>, String)> {
    let mut state = canonical_stored_state(&[world]).await?;
    state.livekit.configured = true;
    state.livekit.api_secret = "s".repeat(32);
    state.scenes = Arc::new(BoundaryCatalogue {
        world: WorldName::parse(world).unwrap(),
        scene: SceneId::parse(scene).unwrap(),
    });
    let state = Arc::new(state);
    let world_path: String = url::form_urlencoded::byte_serialize(world.as_bytes()).collect();
    let scene_path: String = url::form_urlencoded::byte_serialize(scene.as_bytes()).collect();
    let path = format!("/worlds/{world_path}/scenes/{scene_path}/comms");
    let mut request = Request::post(&path).body(Body::empty()).unwrap();
    request
        .headers_mut()
        .extend(signed(KEY, "post", &path, "{}").await);
    let (status, value) = body_json(
        super::super::admission::world_mint::router(state.clone())
            .oneshot(request)
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "boundary keys remain valid mint inputs: {value}"
    );
    Some((
        state,
        value["fixedAdapter"]
            .as_str()
            .unwrap()
            .split("access_token=")
            .nth(1)
            .unwrap()
            .to_owned(),
    ))
}

fn verify_boundary_proof(
    state: &CommsState,
    jwt: &str,
) -> Result<crate::gatekeeper::admission::relay_authority::proof::VerifiedRoom, &'static str> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::{Digest, Sha256};
    let (hp, signature) = jwt.rsplit_once('.').unwrap();
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
    let wallet = address_of(KEY);
    let wallet_bytes = crate::protocol::room_authority::address_bytes(&wallet).unwrap();
    let nonce = [7; 32];
    let mut proof = Hmac::<Sha256>::new_from_slice(&signature).unwrap();
    proof.update(crate::protocol::room_authority::PROOF_DOMAIN);
    proof.update(&nonce);
    proof.update(&wallet_bytes);
    proof.update(&wallet_bytes);
    proof.update(&Sha256::digest(hp.as_bytes()));
    crate::gatekeeper::admission::relay_authority::proof::ProofVerifier::new(
        state.livekit.api_key.clone(),
        state.livekit.api_secret.as_bytes().to_vec(),
    )
    .unwrap()
    .verify(
        hp,
        &proof.finalize().into_bytes(),
        &nonce,
        &wallet,
        &wallet,
        crate::casts::unix_secs(),
    )
}

#[tokio::test]
async fn canonical_mint_preserves_previously_valid_relay_room_byte_budgets() {
    for (world, scene) in [
        (format!("{}.dcl.eth", "a".repeat(177)), "b".repeat(59)),
        (format!("{}.dcl.eth", "a".repeat(182)), "b".repeat(59)),
        ("w".to_owned(), "K".repeat(248)),
    ] {
        let legacy = format!("scene-{world}-{}", scene.to_lowercase());
        assert!(legacy.len() <= 256);
        let Some((state, jwt)) = mint_boundary_token(&world, &scene).await else {
            return;
        };
        let mut legacy_claims = super::super::livekit::decode_jwt_payload(&jwt);
        legacy_claims["video"]["room"] = serde_json::json!(legacy);
        let legacy_jwt = crate::shared::livekit::sign_hs256(
            &state.livekit.api_secret,
            br#"{"alg":"HS256","typ":"JWT"}"#,
            &serde_json::to_vec(&legacy_claims).unwrap(),
        )
        .unwrap();
        assert!(
            verify_boundary_proof(&state, &legacy_jwt).is_ok(),
            "same minted claims with the old room fit the old relay contract"
        );
        assert!(
            verify_boundary_proof(&state, &jwt).is_ok(),
            "valid minted tuple world{} / scene{} must remain relay-admissible",
            world.len(),
            scene.len()
        );
    }
}

#[tokio::test]
async fn canonical_mint_preserves_previously_valid_webhook_room_byte_budgets() {
    for (world, scene) in [
        (format!("{}.dcl.eth", "a".repeat(177)), "b".repeat(320)),
        ("w".to_owned(), "K".repeat(504)),
    ] {
        assert_eq!(format!("scene-{world}-{}", scene.to_lowercase()).len(), 512);
        let Some((state, jwt)) = mint_boundary_token(&world, &scene).await else {
            return;
        };
        let room = super::super::livekit::decode_jwt_payload(&jwt)["video"]["room"]
            .as_str()
            .unwrap()
            .to_owned();
        let raw = serde_json::to_vec(&serde_json::json!({"id":"EV_boundary","createdAt":1718900000,"event":"participant_joined","room":{"name":room},"participant":{"identity":address_of(KEY),"sid":"PA_boundary"}})).unwrap();
        let bearer = super::super::webhook::test_support::webhook_jwt(
            &raw,
            &state.livekit.api_key,
            &state.livekit.api_secret,
        );
        let app = super::super::router(state);
        assert_eq!(
            post_webhook(&app, Some(&bearer), &raw).await,
            StatusCode::SERVICE_UNAVAILABLE,
            "a valid512-byte scene room reaches unavailable metadata authority; it must not fail name/signature validation"
        );
    }
}

#[tokio::test]
async fn canonical_escape_rooms_reach_twirp_metadata_kicks_and_ingress_verbatim() {
    let Some((state, jwt)) = mint_boundary_token("w", "\u{212a}\u{1e9e}").await else {
        return;
    };
    let room = super::super::livekit::decode_jwt_payload(&jwt)["video"]["room"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(room, "w1:1:w/ A");
    let observed = Arc::new(parking_lot::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let capture = observed.clone();
    let fixture = axum::Router::new().route("/twirp/{service}/{method}",axum::routing::post(move |Path((service,method)):Path<(String,String)>,Json(body):Json<serde_json::Value>| {
        let capture=capture.clone(); async move {
            capture.lock().push((format!("{service}/{method}"),body.clone()));
            match method.as_str() {
                "ListRooms" => Json(serde_json::json!({"rooms":[{"name":body["names"][0],"metadata":"{\"presenters\":[\"kept\"]}"}]})),
                "ListParticipants" => Json(serde_json::json!({"participants":[]})),
                "CreateIngress" => Json(serde_json::json!({"ingressId":"IN_escape"})),
                _ => Json(serde_json::json!({})),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = Arc::try_unwrap(state).ok().unwrap();
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    state.room_service().list_participants(&room).await.unwrap();
    state
        .room_service()
        .merge_room_metadata(
            &room,
            serde_json::json!({"sceneAdmins":[address_of(KEY)]})
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
        .unwrap();
    state
        .room_service()
        .remove_participant(&room, &address_of(KEY))
        .await
        .unwrap();
    state
        .ingress()
        .create_ingress(&room, "streamer")
        .await
        .unwrap();
    let requests = observed.lock();
    assert_eq!(requests.len(), 5);
    for (method, body) in requests.iter() {
        let sent = body
            .get("room")
            .or_else(|| body.get("roomName"))
            .or_else(|| body["names"].get(0))
            .unwrap();
        assert_eq!(sent, &serde_json::json!(room), "{method}");
    }
    let metadata: serde_json::Value = serde_json::from_str(
        requests
            .iter()
            .find(|(method, _)| method.ends_with("UpdateRoomMetadata"))
            .unwrap()
            .1["metadata"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(metadata["presenters"], serde_json::json!(["kept"]));
    assert_eq!(
        metadata["sceneAdmins"],
        serde_json::json!([address_of(KEY)])
    );
    server.abort();
}

#[tokio::test]
async fn canonical_world_client_and_authoritative_tokens_are_byte_identical() {
    let Some(state) = canonical_stored_state(&["mixed.dcl.eth", "single.eth"]).await else {
        return;
    };
    let state = Arc::new(state);
    for (realm, scene, expected) in [
        ("MiXeD.dcl.eth", "SceneA", "w1:d:mixed.dcl.ethSceneA"),
        ("MIXED.DCL.ETH", "SceneB", "w1:d:mixed.dcl.ethSceneB"),
        ("Single.eth", "SingleHash", "w1:a:single.ethSingleHash"),
        ("MiXeD.dcl.eth", "MiXeD.dcl.eth", "w1:d:mixed.dcl.ethSceneA"),
    ] {
        let metadata = serde_json::json!({"realmName":realm,"sceneId":scene});
        let Json(host) = handlers::get_server_scene_adapter(
            State(state.clone()),
            at("/get-server-scene-adapter"),
            signed(
                AUTHORITATIVE_KEY,
                "post",
                "/get-server-scene-adapter",
                &metadata.to_string(),
            )
            .await,
        )
        .await
        .unwrap();
        let claims = jwt_claims(&host.adapter);
        assert_eq!(
            claims["video"]["room"], expected,
            "host for {realm}/{scene}"
        );
        assert_eq!(claims["sub"], "authoritative-server");
        let path = format!(
            "/worlds/{realm}/scenes/{}/comms",
            if scene.ends_with(".eth") {
                "SceneA"
            } else {
                scene
            }
        );
        let mut request = Request::post(&path).body(Body::empty()).unwrap();
        request
            .headers_mut()
            .extend(signed(KEY, "post", &path, "{}").await);
        let (status, value) = body_json(
            super::super::admission::world_mint::router(state.clone())
                .oneshot(request)
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{value}");
        let client = jwt_claims(value["fixedAdapter"].as_str().unwrap());
        assert_eq!(client["video"]["room"], expected);
        assert_eq!(client["video"]["room"], claims["video"]["room"]);
    }
}

#[derive(Default)]
struct ProjectedSink(parking_lot::Mutex<Vec<crate::protocol::bus::room_events::RoomEvent>>);

impl super::super::events::RoomEventSink for ProjectedSink {
    fn observe_room_event(&self, event: &crate::protocol::bus::room_events::RoomEvent) {
        self.0.lock().push(event.clone());
    }
}

#[tokio::test]
async fn canonical_webhook_projects_world_scene_lobby_and_shared_identity_once() {
    use crate::protocol::bus::room_events::{RoomEventKind, RoomType};
    let sink = Arc::new(ProjectedSink::default());
    let mut state = canonical_state().with_room_event_sink(sink.clone());
    state.livekit.configured = true;
    // This fixture projects identity without a current moderation footprint.
    // Initial metadata writes have their own SQL/SFU-backed conformance tests.
    state.scenes = Arc::new(RetryCatalogue(std::sync::atomic::AtomicBool::new(false)));
    let (key, secret) = (
        state.livekit.api_key.clone(),
        state.livekit.api_secret.clone(),
    );
    let app = super::super::router(Arc::new(state));
    for (n, (room, kind, realm, scene, room_type)) in [
        (
            "w1:d:mixed.dcl.ethSceneA",
            "participant_joined",
            "mixed.dcl.eth",
            "SceneA",
            RoomType::World,
        ),
        (
            "w1:d:mixed.dcl.ethSceneB",
            "participant_left",
            "mixed.dcl.eth",
            "SceneB",
            RoomType::World,
        ),
        (
            "world-mixed.dcl.eth",
            "participant_joined",
            "mixed.dcl.eth",
            "",
            RoomType::World,
        ),
        (
            "scene:main:GenesisA",
            "participant_joined",
            "main",
            "GenesisA",
            RoomType::Scene,
        ),
        (
            "scene:LocalPreview:GenesisA",
            "participant_joined",
            "LocalPreview",
            "GenesisA",
            RoomType::Scene,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let raw = serde_json::to_vec(&serde_json::json!({"id":format!("EV_{n}"),"createdAt":1718900000+n,"event":kind,"room":{"name":room},"participant":{"identity":"0xAaAa","sid":format!("PA_{n}")}})).unwrap();
        let jwt = super::super::webhook::test_support::webhook_jwt(&raw, &key, &secret);
        assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
        assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
        let events = sink.0.lock();
        assert_eq!(events.len(), n + 1, "deduplication holds");
        let projected = &events[n];
        assert_eq!(
            (projected.realm_name.as_str(), projected.scene_id.as_str()),
            (realm, scene)
        );
        assert_eq!(projected.room_type(), room_type);
        assert_eq!(
            projected.kind(),
            if kind == "participant_joined" {
                RoomEventKind::Joined
            } else {
                RoomEventKind::Left
            }
        );
        assert_eq!(projected.identity, "0xAaAa");
        assert_eq!(projected.participant_sid, format!("PA_{n}"));
        assert_eq!(projected.event_id, format!("EV_{n}"));
        assert_eq!(projected.event_time_ms, (1718900000 + n as u64) * 1000);
        assert_eq!(
            crate::protocol::bus::room_events::RoomEvent::decode(&projected.encode().unwrap())
                .unwrap(),
            *projected
        );
        if room.starts_with("world-") {
            assert!(
                projected.scene_id.is_empty(),
                "a lobby supplies no scene to start"
            );
        }
    }
}

/// A verified join and leave in a Genesis scene room and in a world scene room
/// reach `comms.room_events.v1` once each, with the scene the scheduler starts.
#[tokio::test]
async fn canonical_scene_and_world_scene_join_and_leave_reach_the_bus() {
    use crate::protocol::bus::room_events::{RoomEvent, RoomEventKind, RoomType, SUBJECT};
    let bus = Arc::new(super::super::bus::InProcessBus::new());
    let mut state = canonical_state().with_bus(bus.clone());
    state.livekit.configured = true;
    state.scenes = Arc::new(RetryCatalogue(std::sync::atomic::AtomicBool::new(false)));
    let (key, secret) = (
        state.livekit.api_key.clone(),
        state.livekit.api_secret.clone(),
    );
    let app = super::super::router(Arc::new(state));
    let rooms = [
        ("scene:main:GenesisA", RoomType::Scene, "main", "GenesisA"),
        (
            "w1:d:mixed.dcl.ethSceneA",
            RoomType::World,
            "mixed.dcl.eth",
            "SceneA",
        ),
    ];
    let mut at = 1718900000;
    for (room, ..) in rooms {
        for kind in ["participant_joined", "participant_left"] {
            at += 1;
            let raw = serde_json::to_vec(&serde_json::json!({"id":format!("{room}-{kind}"),"createdAt":at,"event":kind,"room":{"name":room},"participant":{"identity":"0xAaAa","sid":format!("PA_{room}")}})).unwrap();
            let jwt = super::super::webhook::test_support::webhook_jwt(&raw, &key, &secret);
            assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
            // A redelivery is not published again.
            assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
        }
    }
    let published: Vec<_> = bus
        .published()
        .into_iter()
        .filter(|(subject, _)| subject == SUBJECT)
        .map(|(_, payload)| RoomEvent::decode(&payload).unwrap())
        .collect();
    assert_eq!(published.len(), 4);
    for (pair, (room, room_type, realm, scene)) in published.chunks(2).zip(rooms) {
        for (event, kind) in pair
            .iter()
            .zip([RoomEventKind::Joined, RoomEventKind::Left])
        {
            assert_eq!(event.kind(), kind);
            assert_eq!(event.room, room);
            assert_eq!(event.room_type(), room_type);
            assert_eq!(event.realm_name, realm);
            assert_eq!(event.scene_id, scene);
            assert_eq!(event.identity, "0xAaAa");
            assert_eq!(event.participant_sid, format!("PA_{room}"));
        }
        assert_eq!(pair[1].event_id, format!("{room}-participant_left"));
    }
}

struct RetryCatalogue(std::sync::atomic::AtomicBool);
#[async_trait::async_trait]
impl SceneIdentity for RetryCatalogue {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, crate::rooms::ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        if self.0.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(ResolveError::Db(sqlx::Error::PoolClosed));
        }
        let mut resolved = match request {
            RoomRequest::Adapter {
                realm: RealmId::Shared(realm),
                scene,
            } => ResolvedRoom {
                room: crate::rooms::gatekeeper_scene_room(realm, scene.as_str()),
                realm: RealmId::Shared(realm.clone()),
                scene_id: Some(scene.clone()),
                deployment: None,
            },
            _ => Catalogue.resolve(request).await?,
        };
        resolved.deployment = None;
        Ok(resolved)
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        Catalogue.world_scene(world, scene).await
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        Catalogue.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

#[tokio::test]
async fn canonical_webhook_catalogue_fault_retries_before_marking_applied() {
    let sink = Arc::new(ProjectedSink::default());
    let mut state = canonical_state().with_room_event_sink(sink.clone());
    state.livekit.configured = true;
    state.scenes = Arc::new(RetryCatalogue(std::sync::atomic::AtomicBool::new(true)));
    let raw=serde_json::to_vec(&serde_json::json!({"id":"EV_retry","createdAt":1718900000,"event":"participant_joined","room":{"name":"w1:d:mixed.dcl.ethSceneA"},"participant":{"identity":"0xAaAa","sid":"PA_retry"}})).unwrap();
    let jwt = super::super::webhook::test_support::webhook_jwt(
        &raw,
        &state.livekit.api_key,
        &state.livekit.api_secret,
    );
    let app = super::super::router(Arc::new(state));
    assert_eq!(
        post_webhook(&app, Some(&jwt), &raw).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(sink.0.lock().is_empty());
    assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
    assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
    assert_eq!(sink.0.lock().len(), 1);
}

#[tokio::test]
async fn canonical_webhook_removed_deployment_leave_invalidates_without_inventing_observation() {
    let sink = Arc::new(ProjectedSink::default());
    let mut state = canonical_state().with_room_event_sink(sink.clone());
    state.livekit.configured = true;
    state.presence.peer_joined(
        "0xAaAa",
        "mixed.dcl.eth",
        "scene-mixed.dcl.eth-replaced",
        true,
    );
    let presence = state.presence.clone();
    let raw=serde_json::to_vec(&serde_json::json!({"id":"EV_removed_leave","createdAt":1718900000,"event":"participant_left","room":{"name":"scene-mixed.dcl.eth-replaced"},"participant":{"identity":"0xAaAa","sid":"PA_removed"}})).unwrap();
    let jwt = super::super::webhook::test_support::webhook_jwt(
        &raw,
        &state.livekit.api_key,
        &state.livekit.api_secret,
    );
    let app = super::super::router(Arc::new(state));
    assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
    assert_eq!(
        presence.get_peer_world("0xAaAa").unwrap().as_deref(),
        Some("mixed.dcl.eth"),
        "a delayed leave cannot overwrite complete membership; recovery owns replacement"
    );
    assert!(
        sink.0.lock().is_empty(),
        "unknown deployment cannot invent a hosting event"
    );
}

fn verified_room(room: &str) -> crate::gatekeeper::admission::relay_authority::proof::VerifiedRoom {
    let wallet = address_of(KEY);
    crate::gatekeeper::admission::relay_authority::proof::VerifiedRoom {
        claims: serde_json::from_value(serde_json::json!({"iss":"key","sub":wallet,"exp":u64::MAX,"video":{"room":room,"roomJoin":true,"canPublishData":true}})).unwrap(),
        wallet, session:address_of(OUTSIDER_KEY),is_guest:false,header_payload:String::new(),nonce:[0;32],proof:vec![],
    }
}

#[tokio::test]
async fn canonical_relay_world_rooms_keep_world_policy_deployment_bans_and_host_identity() {
    use super::super::admission::relay_authority::{RelayPolicy, policy::CurrentRoomPolicy};
    use super::super::moderation::test_support::StubBanStatus;
    use crate::protocol::room_authority::denied::Reason as DenialReason;
    let actor = Address::parse(&address_of(AUTHORITATIVE_KEY)).unwrap();
    let policy = CurrentRoomPolicy::new(
        Arc::new(Catalogue),
        Arc::new(StubPolicy::default()),
        Arc::new(StubBanStatus(Ok(None))),
        Some(actor.clone()),
    );
    let allowed = verified_room("w1:d:mixed.dcl.ethSceneA");
    assert_eq!(policy.authorize(&allowed).await, Ok(()));
    for room in [
        "world-foo.dcl.eth-scene",
        "world-mixed.dcl.eth-scenea",
        "world-deleted.dcl.eth-scene",
        "scene-other.dcl.eth-scenea",
        "scene-mixed.dcl.eth-replaced",
        "scene-MIXED.dcl.eth-scenea",
        "scene-mixed.dcl.eth- SceneA",
        "scene-mixed.dcl.eth-a/b",
    ] {
        assert_eq!(
            policy.authorize(&verified_room(room)).await,
            Err(DenialReason::NotAuthorized),
            "{room}"
        );
    }
    let deny_world = CurrentRoomPolicy::new(
        Arc::new(Catalogue),
        Arc::new(StubPolicy {
            access: Ok(crate::access::Access::NotAllowed),
            ..Default::default()
        }),
        Arc::new(StubBanStatus(Ok(None))),
        None,
    );
    assert_eq!(
        deny_world.authorize(&allowed).await,
        Err(DenialReason::NotAuthorized)
    );
    assert_eq!(
        deny_world
            .authorize(&verified_room("scene:main:GenesisA"))
            .await,
        Ok(()),
        "shared scenes preserve their own authority path"
    );
    // A Genesis room no deployment stands behind is refused, and a store
    // fault is unavailable, never a ban list on the entity id.
    assert_eq!(
        policy
            .authorize(&verified_room("scene:main:GenesisGone"))
            .await,
        Err(DenialReason::NotAuthorized)
    );
    let down = CurrentRoomPolicy::new(
        Arc::new(crate::interfaces::test_support::StubScenes {
            room: Err(ResolveError::Db(sqlx::Error::PoolClosed)),
            ..Default::default()
        }),
        Arc::new(StubPolicy::default()),
        Arc::new(StubBanStatus(Ok(None))),
        None,
    );
    assert_eq!(
        down.authorize(&verified_room("scene:main:GenesisA")).await,
        Err(DenialReason::Unavailable)
    );
    for ban in [crate::access::Ban::Platform, crate::access::Ban::Scene] {
        let banned = CurrentRoomPolicy::new(
            Arc::new(Catalogue),
            Arc::new(StubPolicy::default()),
            Arc::new(StubBanStatus(Ok(Some(ban)))),
            None,
        );
        assert_eq!(
            banned.authorize(&allowed).await,
            Err(DenialReason::NotAuthorized)
        );
    }
    let mut host = allowed;
    host.claims.sub = "authoritative-server".into();
    assert_eq!(
        policy.authorize(&host).await,
        Err(DenialReason::NotAuthorized)
    );
    host.claims.metadata =
        serde_json::json!({"catalyrstAuthoritativeServer":{"wallet":actor.as_str()}}).to_string();
    assert_eq!(policy.authorize(&host).await, Ok(()));
    host.claims.metadata =
        serde_json::json!({"catalyrstAuthoritativeServer":{"wallet":address_of(OUTSIDER_KEY)}})
            .to_string();
    assert_eq!(
        policy.authorize(&host).await,
        Err(DenialReason::NotAuthorized)
    );
}

/// A ban of the world scene is answered 403 apart from the world's own 401,
/// whichever key the permission core found it under.
#[tokio::test]
async fn a_world_scene_ban_at_the_adapter_is_answered_apart_from_the_world_refusal() {
    use crate::access::{Access, Ban};
    let key = random_key();
    let metadata = serde_json::json!({
        "signer": "dcl:explorer", "realmName": "mixed.dcl.eth", "sceneId": "SceneA",
    })
    .to_string();
    for (access, expected) in [
        (
            Access::Banned(Ban::Scene),
            (403, crate::gatekeeper::moderation::store::SCENE_BANNED_MSG),
        ),
        (
            Access::NotAllowed,
            (
                401,
                "Access denied, you are not authorized to access this world",
            ),
        ),
    ] {
        let Some(pool) = scratch().await else { return };
        sqlx::query(
            "INSERT INTO worlds.worlds (name) VALUES ('mixed.dcl.eth') ON CONFLICT DO NOTHING",
        )
        .execute(&pool)
        .await
        .unwrap();
        // The platform and scene-key bans are read from the store; the
        // world's own answer is the stub's.
        let mut state = comms_state(pool, with_authoritative(AUTHORITATIVE_KEY));
        state.scenes = Arc::new(Catalogue);
        state.presence.complete_empty_fixture();
        state.policy = Arc::new(StubPolicy {
            access: Ok(access),
            ..StubPolicy::default()
        });
        let err = handlers::get_scene_adapter(
            State(Arc::new(state)),
            at("/get-scene-adapter"),
            signed(&key, "post", "/get-scene-adapter", &metadata).await,
            writes_on(),
            axum::body::Bytes::new(),
        )
        .await
        .unwrap_err();
        assert_eq!((err.code, err.message.as_str()), expected);
    }
}

#[tokio::test]
async fn canonical_adapter_rejects_malformed_signed_keys_and_cross_world_deployments() {
    let state = Arc::new(canonical_state());
    for (realm, scene, status) in [
        (" mixed.dcl.eth", "SceneA", 400),
        ("mixed.dcl.eth", " SceneA", 400),
        ("mixed.dcl.eth", "SceneA ", 400),
        ("mixed.dcl.eth", "bad/scene", 400),
        ("main", "bad scene", 400),
        ("main:other", "SceneA", 400),
        ("main", "SceneA:other", 400),
        ("bad/realm", "SceneA", 400),
        ("other.dcl.eth", "SceneA", 404),
        ("mixed.dcl.eth", "ReplacedScene", 404),
    ] {
        let metadata = serde_json::json!({"realmName":realm,"sceneId":scene});
        let err = handlers::get_server_scene_adapter(
            State(state.clone()),
            at("/get-server-scene-adapter"),
            signed(
                AUTHORITATIVE_KEY,
                "post",
                "/get-server-scene-adapter",
                &metadata.to_string(),
            )
            .await,
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, status, "{realm:?}/{scene:?}: {}", err.message);
    }
}

#[tokio::test]
async fn canonical_participant_lookup_targets_the_deployment_and_distinct_lobby() {
    let observed = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let capture = observed.clone();
    let fixture = axum::Router::new().route("/twirp/livekit.RoomService/ListParticipants", axum::routing::post(move |Json(body): Json<serde_json::Value>| {
        let capture = capture.clone();
        async move {
            capture.lock().push(body["room"].as_str().unwrap().to_string());
            Json(serde_json::json!({"participants":[{"identity":"authoritative-server"},{"identity":"0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    for pointer in [Some("0,0"), Some("1,1"), None] {
        let addresses = handlers::participants(
            &state,
            handlers::ParticipantsQuery {
                realm_name: Some("MiXeD.dcl.eth".into()),
                room: None,
                pointer: pointer.map(str::to_string),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            addresses,
            vec!["0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]
        );
    }
    assert_eq!(
        *observed.lock(),
        [
            "w1:d:mixed.dcl.ethSceneA",
            "w1:d:mixed.dcl.ethSceneB",
            "world-mixed.dcl.eth"
        ]
    );
    server.abort();
}

#[tokio::test]
async fn canonical_world_scene_name_resolves_original_case_before_relay_authorization() {
    let resolved = crate::rooms::resolve_room_name(&Catalogue, "w1:d:mixed.dcl.ethSceneA")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved.realm.world().unwrap().key(), "mixed.dcl.eth");
    assert_eq!(resolved.scene_id.unwrap().as_str(), "SceneA");
    assert!(
        crate::rooms::resolve_room_name(&Catalogue, "scene-other.dcl.eth-scenea")
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        crate::rooms::resolve_room_name(&Catalogue, "scene-mixed.dcl.eth-replaced")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn canonical_moderation_metadata_and_kick_target_the_joined_scene_and_lobby() {
    let observed = Arc::new(parking_lot::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let capture = observed.clone();
    let api=axum::Router::new().route("/twirp/livekit.RoomService/{method}",axum::routing::post(move |Path(method):Path<String>,Json(body):Json<serde_json::Value>|{
        let capture=capture.clone(); async move {
            capture.lock().push((method.clone(),body.clone()));
            if method=="ListRooms" { Json(serde_json::json!({"rooms":[{"name":body["names"][0],"metadata":"{\"presenters\":[\"retained\"]}"}]})) }
            else if method=="ListParticipants" {
                // The banned wallet's Cast watcher and another viewer's.
                let room = body["room"].as_str().unwrap();
                Json(serde_json::json!({"participants":[
                    {"identity":format!("watch:{room}:banned"),"sid":"PA_w1","attributes":{"dcl.castWatcher":address_of(KEY)}},
                    {"identity":format!("watch:{room}:other"),"sid":"PA_w2","attributes":{"dcl.castWatcher":address_of(OUTSIDER_KEY)}},
                ]}))
            }
            else { Json(serde_json::json!({})) }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
    let ctx = RoomContext {
        place_id: "fixture-place".into(),
        realm_name: Some("MiXeD.DCL.ETH".into()),
        scene_id: Some("SceneB".into()),
        parcel: Some("1,1".into()),
    };
    let place = scene::test_support::cached_place(
        &state,
        "fixture-place",
        scene::PlaceInfo {
            world: true,
            world_name: Some("mixed.dcl.eth".into()),
            positions: vec!["0,0".into(), "1,1".into()],
            base_position: Some("0,0".into()),
        },
    );
    let rooms = scene::resolve_rooms(&state, &ctx, &place).await.unwrap();
    assert_eq!(rooms, ["world-mixed.dcl.eth", "w1:d:mixed.dcl.ethSceneB"]);
    let actor = Address::parse(&address_of(KEY)).unwrap();
    scene::add_ban(&state, &rooms, &actor).await;
    scene::kick(&state, &rooms, &actor).await;
    let requests = observed.lock();
    for room in ["world-mixed.dcl.eth", "w1:d:mixed.dcl.ethSceneB"] {
        let metadata = &requests
            .iter()
            .find(|(method, body)| method == "UpdateRoomMetadata" && body["room"] == room)
            .expect("metadata update")
            .1;
        let value: serde_json::Value =
            serde_json::from_str(metadata["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(
            value["bannedAddresses"],
            serde_json::json!([actor.as_str()])
        );
        assert_eq!(value["presenters"], serde_json::json!(["retained"]));
        assert!(
            requests
                .iter()
                .any(|(method, body)| method == "RemoveParticipant"
                    && body["room"] == room
                    && body["identity"] == actor.as_str()),
            "kick must reach {room}"
        );
        let watchers: Vec<&str> = requests
            .iter()
            .filter(|(method, body)| method == "RemoveParticipant" && body["room"] == room)
            .filter_map(|(_, body)| body["identity"].as_str())
            .filter(|identity| identity.starts_with("watch:"))
            .collect();
        assert_eq!(watchers, [format!("watch:{room}:banned")], "{room}");
    }
    assert!(
        !requests
            .iter()
            .any(|(_, body)| body["room"] == "w1:d:mixed.dcl.ethSceneA"),
        "other deployment is isolated"
    );
    server.abort();
}

#[tokio::test]
async fn canonical_stream_route_creates_and_persists_ingress_for_the_joined_scene() {
    let Some(pool) = scratch().await else { return };
    let place_id = format!("canonical-stream-{}", tag());
    seed_place(&pool,&place_id,serde_json::json!({"world":true,"world_name":"mixed.dcl.eth","positions":["1,1"],"owner":address_of(KEY)}),"1,1").await;
    let observed = Arc::new(parking_lot::Mutex::new(Vec::<serde_json::Value>::new()));
    let capture = observed.clone();
    let fixture=axum::Router::new().route("/twirp/livekit.Ingress/CreateIngress",axum::routing::post(move|Json(body):Json<serde_json::Value>|{
        let capture=capture.clone();async move{capture.lock().push(body);Json(serde_json::json!({"ingressId":"IN_canonical","url":"rtmp://ingress.example/live","streamKey":"fixture-key"}))}
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = comms_state(pool.clone(), with_authoritative(AUTHORITATIVE_KEY))
        .with_ban_status(Arc::new(
            super::super::moderation::test_support::StubBanStatus(Ok(None)),
        ));
    state.scenes = Arc::new(Catalogue);
    state.policy = Arc::new(StubPolicy {
        admin: PermissionDecision::Allowed,
        ..Default::default()
    });
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let state = Arc::new(state);
    let signer = super::super::auth::SCENE_SIGNER;
    // With and without the parcel the world scene binds to its own deployment.
    for metadata in [
        serde_json::json!({"signer":signer,"realmName":"MiXeD.DCL.ETH","sceneId":"SceneB","parcel":"1,1"}),
        serde_json::json!({"signer":signer,"realmName":"MiXeD.DCL.ETH","sceneId":"SceneB"}),
    ] {
        let response = super::super::streaming::scene_stream_access(
            State(state.clone()),
            at("/scene-stream-access"),
            axum::http::Method::POST,
            signed(KEY, "post", "/scene-stream-access", &metadata.to_string()).await,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{metadata}");
        assert_eq!(
            observed.lock().last().unwrap()["roomName"],
            "w1:d:mixed.dcl.ethSceneB"
        );
        // The key is the scene's, stored under its place.
        let world = WorldName::parse("mixed.dcl.eth").unwrap();
        let scene_place = deployment(&world, "SceneB").place_key();
        let stored: String = sqlx::query_scalar(
            "SELECT room_id FROM social.scene_stream_access WHERE place_id = $1 AND active",
        )
        .bind(&scene_place)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stored, "w1:d:mixed.dcl.ethSceneB");
        sqlx::query("DELETE FROM social.scene_stream_access WHERE place_id = $1")
            .bind(&scene_place)
            .execute(&pool)
            .await
            .unwrap();
    }
    // A scene of the same world signed on a parcel it does not stand on.
    let foreign = serde_json::json!({"signer":signer,"realmName":"MiXeD.DCL.ETH","sceneId":"SceneA","parcel":"1,1"});
    let error = super::super::streaming::scene_stream_access(
        State(state.clone()),
        at("/scene-stream-access"),
        axum::http::Method::POST,
        signed(KEY, "post", "/scene-stream-access", &foreign.to_string()).await,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, 400);
    assert_eq!(observed.lock().len(), 2);
    sqlx::query("DELETE FROM explore.place WHERE id = $1")
        .bind(&place_id)
        .execute(&pool)
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn canonical_world_revocation_inventory_rejects_another_worlds_shared_prefix() {
    let fixture=axum::Router::new().route("/twirp/livekit.RoomService/ListRooms",axum::routing::post(||async{Json(serde_json::json!({"rooms":[{"name":"world-mixed.dcl.eth"},{"name":"w1:d:mixed.dcl.ethSceneA"},{"name":"w1:d:mixed.dcl.ethSceneB"},{"name":"w1:j:mixed.dcl.eth-otherSceneA"},{"name":"world-other.eth"}]}))}));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let mut rooms = scene::live_world_rooms(&state, &WorldName::parse("MiXeD.dcl.eth").unwrap())
        .await
        .unwrap();
    rooms.sort();
    assert_eq!(
        rooms,
        [
            "w1:d:mixed.dcl.ethSceneA",
            "w1:d:mixed.dcl.ethSceneB",
            "world-mixed.dcl.eth"
        ]
    );
    server.abort();
}

#[tokio::test]
async fn refused_complete_rooms_never_project_webhook_identity_or_host_events() {
    let sink = Arc::new(ProjectedSink::default());
    let mut state = canonical_state().with_room_event_sink(sink.clone());
    state.livekit.configured = true;
    let presence = state.presence.clone();
    let key = state.livekit.api_key.clone();
    let secret = state.livekit.api_secret.clone();
    let app = super::super::router(Arc::new(state));
    for (index, room) in [
        "world-foo.dcl.eth-scene",
        "world-mixed.dcl.eth-scenea",
        "world-deleted.dcl.eth-scene",
        "world-MiXeD.dcl.eth",
    ]
    .into_iter()
    .enumerate()
    {
        let raw = serde_json::to_vec(&serde_json::json!({"id":format!("EV_refused_{index}"), "createdAt":1718900000,"event":"participant_joined", "room":{"name":room}, "participant":{"identity":"0xAaAa","sid":"PA_refused"}})).unwrap();
        let jwt = super::super::webhook::test_support::webhook_jwt(&raw, &key, &secret);
        assert_eq!(post_webhook(&app, Some(&jwt), &raw).await, StatusCode::OK);
    }
    assert!(sink.0.lock().is_empty());
    assert_eq!(presence.get_peer_world("0xAaAa").unwrap(), None);
}

#[tokio::test]
async fn unrelated_refused_room_does_not_block_target_world_revocation_inventory() {
    let fixture = axum::Router::new().route("/twirp/livekit.RoomService/ListRooms", axum::routing::post(|| async { Json(serde_json::json!({"rooms":[{"name":"w1:d:mixed.dcl.ethSceneA"},{"name":"world-foo.dcl.eth-scene"}]})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let rooms = scene::live_world_rooms(&state, &WorldName::parse("mixed.dcl.eth").unwrap())
        .await
        .unwrap();
    assert_eq!(rooms, vec!["w1:d:mixed.dcl.ethSceneA"]);
    server.abort();
}

#[tokio::test]
async fn relay_classifier_store_fault_is_unavailable() {
    use super::super::admission::relay_authority::{RelayPolicy, policy::CurrentRoomPolicy};
    use super::super::moderation::test_support::StubBanStatus;
    use crate::protocol::room_authority::denied::Reason as DenialReason;
    let policy = CurrentRoomPolicy::new(
        Arc::new(RetryCatalogue(std::sync::atomic::AtomicBool::new(true))),
        Arc::new(StubPolicy::default()),
        Arc::new(StubBanStatus(Ok(None))),
        None,
    );
    assert_eq!(
        policy
            .authorize(&verified_room("w1:d:mixed.dcl.ethSceneA"))
            .await,
        Err(DenialReason::Unavailable)
    );
}

#[tokio::test]
async fn world_inventory_is_target_scoped_and_independent_of_catalogue_authority() {
    let responses = Arc::new(parking_lot::Mutex::new(std::collections::VecDeque::from([
        (StatusCode::OK, serde_json::json!({"rooms":[]})),
        (
            StatusCode::OK,
            serde_json::json!({"rooms":[{"name":"island-example"},{"name":"voice-chat-private-example"}]}),
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            serde_json::json!({"error":"unavailable"}),
        ),
        (
            StatusCode::OK,
            serde_json::json!({"rooms":[{"name":"world-mixed.dcl.eth"}]}),
        ),
    ])));
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/ListRooms",
        axum::routing::post(move || {
            let responses = responses.clone();
            async move {
                let (status, value) = responses.lock().pop_front().unwrap();
                (status, Json(value))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let world = WorldName::parse("mixed.dcl.eth").unwrap();
    assert!(
        scene::live_world_rooms(&state, &world)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        scene::live_world_rooms(&state, &world)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(scene::live_world_rooms(&state, &world).await.is_err());
    state.scenes = Arc::new(RetryCatalogue(std::sync::atomic::AtomicBool::new(true)));
    assert_eq!(
        scene::live_world_rooms(&state, &world).await.unwrap(),
        vec!["world-mixed.dcl.eth"]
    );
    server.abort();
}

struct RedeployCatalogue(Arc<std::sync::atomic::AtomicBool>);

#[async_trait::async_trait]
impl SceneIdentity for RedeployCatalogue {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError> {
        crate::interfaces::test_support::classify_fixture(self, room).await
    }

    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst)
            && matches!(&request, RoomRequest::NamedWorldScene { room } if *room == "w1:d:mixed.dcl.ethSceneA")
        {
            return Err(ResolveError::UnresolvedRoom(
                "w1:d:mixed.dcl.ethSceneA".into(),
            ));
        }
        Catalogue.resolve(request).await
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst)
            && world.key() == "mixed.dcl.eth"
            && scene.as_str() == "SceneA"
        {
            return Ok(None);
        }
        Catalogue.world_scene(world, scene).await
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) && world.key() == "mixed.dcl.eth" {
            return Catalogue
                .world_scene(world, &SceneId::parse("SceneB").unwrap())
                .await;
        }
        Catalogue.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

#[tokio::test]
async fn canonical_world_revocation_reaches_a_connected_room_after_redeployment() {
    use super::super::RoomRevocation;
    for access_changed in [false, true] {
        let requests = Arc::new(parking_lot::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let capture = requests.clone();
        // Each RemoveParticipant room, signalled as the SFU receives it: the
        // test awaits the eviction itself instead of a wall-clock window.
        let (removal, mut removals) = tokio::sync::mpsc::unbounded_channel::<String>();
        let fixture = axum::Router::new().route("/twirp/livekit.RoomService/{method}",axum::routing::post(move |Path(method):Path<String>,Json(body):Json<serde_json::Value>| {
            let (capture,removal)=(capture.clone(),removal.clone()); async move {
                capture.lock().push((method.clone(),body.clone()));
                if method == "RemoveParticipant" {
                    let _ = removal.send(body["room"].as_str().unwrap_or_default().to_owned());
                }
                match method.as_str() {
                    "ListRooms" => Json(serde_json::json!({"rooms":[{"name":"w1:d:mixed.dcl.ethSceneA","sid":"RM_deployed_a","metadata":"{}"},{"name":"w1:j:mixed.dcl.eth-otherSceneA","sid":"RM_other","metadata":"{}"}]})),
                    "ListParticipants" => Json(serde_json::json!({"participants":[{"identity":address_of(KEY),"sid":"PA_connected","metadata":"{}"}]})),
                    _ => Json(serde_json::json!({})),
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let removed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let Some(mut state) = canonical_stored_state(&["mixed.dcl.eth"]).await else {
            return;
        };
        state.scenes = Arc::new(RedeployCatalogue(removed.clone()));
        state.livekit.configured = true;
        state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
        if access_changed {
            sqlx::query("INSERT INTO social.world_access_rechecks (world_name, revision, changed_at, next_attempt_at) VALUES ($1, $2, timezone('UTC', now()), timezone('UTC', now())) ON CONFLICT (world_name) DO UPDATE SET revision=EXCLUDED.revision, changed_at=EXCLUDED.changed_at, next_attempt_at=EXCLUDED.next_attempt_at")
                .bind("mixed.dcl.eth")
                .bind(uuid::Uuid::new_v4())
                .execute(&state.pool)
                .await
                .unwrap();
            state.policy = Arc::new(StubPolicy {
                access: Ok(crate::access::Access::NotAllowed),
                admission: Some(crate::access::WorldAdmission::Open(
                    crate::access::AccessType::AllowList,
                )),
                ..Default::default()
            });
        }
        let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
        let state = Arc::new(state);
        // The live scene room was admitted and had a uniquely resolved owner
        // before the normal replacement removed its catalogue row.
        assert_eq!(
            scene::live_world_rooms(&state, &WorldName::parse("mixed.dcl.eth").unwrap())
                .await
                .unwrap(),
            vec!["w1:d:mixed.dcl.ethSceneA"]
        );
        removed.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(
            crate::rooms::resolve_room_name(state.scenes.as_ref(), "w1:d:mixed.dcl.ethSceneA")
                .await
                .unwrap()
                .is_none(),
            "old room ownership is independent of active-deployment authority"
        );
        assert!(
            state
                .scenes
                .world_scene(
                    &WorldName::parse("mixed.dcl.eth").unwrap(),
                    &SceneId::parse("SceneA").unwrap()
                )
                .await
                .unwrap()
                .is_none()
        );
        let world = WorldName::parse("mixed.dcl.eth").unwrap();
        state.revoke(if access_changed {
            RoomRevocation::WorldAccess { world }
        } else {
            RoomRevocation::WorldAddress {
                world,
                address: Address::parse(&address_of(KEY)).unwrap(),
            }
        });
        // The revocation runs on a detached task; the bound only ends a hang.
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if removals.recv().await.as_deref() == Some("w1:d:mixed.dcl.ethSceneA") {
                    break;
                }
            }
        })
        .await
        .expect("redeployment must not hide an already connected room from revocation");
        // Rooms are revoked in name order and the other world's room sorts
        // after the expected one: let any later removal arrive before the
        // isolation check.
        while let Ok(Some(_)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), removals.recv()).await
        {
        }
        assert!(
            !requests
                .lock()
                .iter()
                .any(|(method, body)| method == "RemoveParticipant"
                    && body["room"] == "w1:j:mixed.dcl.eth-otherSceneA"),
            "another world's shared prefix must remain isolated"
        );
        server.abort();
    }
}

/// `can_access` per wallet over a [`StubPolicy`]: `undetermined` errors
/// (for its first `undetermined_failures` calls, then is refused), `denied`
/// is refused, everyone else admitted.
struct PerWalletPolicy {
    inner: StubPolicy,
    denied: Vec<Address>,
    undetermined: Address,
    undetermined_failures: parking_lot::Mutex<usize>,
}

#[async_trait::async_trait]
impl crate::interfaces::AccessPolicy for PerWalletPolicy {
    async fn access_type(
        &self,
        world: &WorldName,
    ) -> Result<Option<crate::access::AccessType>, crate::AuthorityNotEstablished> {
        self.inner.access_type(world).await
    }
    async fn world_admission(
        &self,
        world: &WorldName,
        now: chrono::NaiveDateTime,
    ) -> Result<crate::access::WorldAdmission, crate::AuthorityNotEstablished> {
        self.inner.world_admission(world, now).await
    }
    async fn world_owner(
        &self,
        world: &WorldName,
    ) -> Result<Option<Address>, crate::AuthorityNotEstablished> {
        self.inner.world_owner(world).await
    }
    async fn land_document(
        &self,
        parcel: Parcel,
    ) -> Result<Option<Arc<Option<crate::access::LandOperators>>>, crate::AuthorityNotEstablished>
    {
        self.inner.land_document(parcel).await
    }
    async fn can_access(
        &self,
        _world: &WorldName,
        actor: &Address,
        secret: Option<&str>,
        _scene: Option<&SceneId>,
        _device_id: Option<&str>,
        _now: chrono::NaiveDateTime,
    ) -> Result<crate::access::Access, crate::AuthorityNotEstablished> {
        if secret == Some("valid-fixture-secret") {
            return Ok(crate::access::Access::Allowed(
                crate::access::AccessGrant::SharedSecret,
            ));
        }
        if matches!(
            self.inner.admission,
            Some(crate::access::WorldAdmission::Open(
                crate::access::AccessType::Unrestricted
            ))
        ) {
            return Ok(crate::access::Access::Allowed(
                crate::access::AccessGrant::Unrestricted,
            ));
        }
        let undetermined = *actor == self.undetermined && {
            let mut left = self.undetermined_failures.lock();
            let fails = *left > 0;
            if fails && *left != usize::MAX {
                *left -= 1;
            }
            fails
        };
        if self.denied.contains(actor) || (*actor == self.undetermined && !undetermined) {
            if matches!(
                self.inner.admission,
                Some(crate::access::WorldAdmission::Open(
                    crate::access::AccessType::AllowList
                ))
            ) {
                Ok(crate::access::Access::NotAllowed)
            } else {
                Ok(crate::access::Access::InvalidSecret)
            }
        } else if undetermined {
            Err(
                crate::AuthorityNotEstablished::UndeterminedStoreUnavailable {
                    store: "worlds.worlds",
                    reason_for_operators: "down".into(),
                },
            )
        } else {
            Ok(crate::access::Access::Allowed(
                crate::access::AccessGrant::AllowListed,
            ))
        }
    }
    async fn is_blocked(&self, actor: &Address) -> Result<bool, crate::AuthorityNotEstablished> {
        self.inner.is_blocked(actor).await
    }
    async fn is_admin(
        &self,
        scene: &crate::access::SceneRef<'_>,
        actor: &Address,
    ) -> PermissionDecision {
        self.inner.is_admin(scene, actor).await
    }
    async fn protected_addresses(
        &self,
        world: &WorldName,
        parcels: &crate::world_identity::ParcelSet,
    ) -> Result<std::collections::BTreeSet<Address>, crate::AuthorityNotEstablished> {
        self.inner.protected_addresses(world, parcels).await
    }
    async fn world_grantees(
        &self,
        world: &WorldName,
        parcels: &crate::world_identity::ParcelSet,
    ) -> Result<std::collections::BTreeSet<Address>, crate::AuthorityNotEstablished> {
        self.inner.world_grantees(world, parcels).await
    }
}

#[tokio::test]
async fn an_access_change_evicts_only_who_lost_access_and_never_the_protected() {
    use crate::access::{AccessType, WorldAdmission};
    let wallet = |n: u8| Address::parse(&format!("0x{n:040x}")).unwrap();
    let (owner, deployer, streamer, denied, undetermined, admitted) = (
        wallet(1),
        wallet(2),
        wallet(6),
        wallet(3),
        wallet(4),
        wallet(5),
    );
    for (admission, expected) in [
        (AccessType::Unrestricted, vec![]),
        (AccessType::SharedSecret, vec![denied.clone()]),
        (AccessType::AllowList, vec![denied.clone()]),
    ] {
        let requests = Arc::new(parking_lot::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let capture = requests.clone();
        let everyone: Vec<serde_json::Value> = [
            &owner,
            &deployer,
            &streamer,
            &denied,
            &undetermined,
            &admitted,
        ]
        .iter()
        .map(|a| serde_json::json!({"identity": a.as_str(), "sid": "PA", "metadata": "{}"}))
        .collect();
        let fixture = axum::Router::new().route(
            "/twirp/livekit.RoomService/{method}",
            axum::routing::post(
                move |Path(method): Path<String>, Json(body): Json<serde_json::Value>| {
                    let (capture, everyone) = (capture.clone(), everyone.clone());
                    async move {
                        capture.lock().push((method.clone(), body));
                        match method.as_str() {
                            "ListRooms" => Json(
                                serde_json::json!({"rooms": [{"name": "w1:d:mixed.dcl.ethSceneA", "sid": "RM_a", "metadata": "{}"}]}),
                            ),
                            "ListParticipants" => {
                                Json(serde_json::json!({"participants": everyone}))
                            }
                            _ => Json(serde_json::json!({})),
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut state = canonical_state();
        state.livekit.configured = true;
        state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
        state.policy = Arc::new(PerWalletPolicy {
            inner: StubPolicy {
                admission: Some(WorldAdmission::Open(admission)),
                protected: Ok([owner.clone(), deployer.clone(), streamer.clone()]
                    .into_iter()
                    .collect()),
                ..Default::default()
            },
            denied: vec![deployer.clone(), streamer.clone(), denied.clone()],
            undetermined: undetermined.clone(),
            undetermined_failures: usize::MAX.into(),
        });
        let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
        let complete = scene::readmit_world_rooms(
            &state,
            &WorldName::parse("mixed.dcl.eth").unwrap(),
            i64::MAX,
        )
        .await
        .unwrap();
        assert_eq!(
            complete,
            admission == AccessType::Unrestricted,
            "{admission:?}"
        );
        let removed: Vec<Address> = requests
            .lock()
            .iter()
            .filter(|(method, _)| method == "RemoveParticipant")
            .map(|(_, body)| Address::parse(body["identity"].as_str().unwrap()).unwrap())
            .collect();
        assert_eq!(removed, expected, "{admission:?}");
        server.abort();
    }
}

/// `Catalogue` whose `SceneB` lookup fails.
struct FlakySceneB;

#[async_trait::async_trait]
impl SceneIdentity for FlakySceneB {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<crate::rooms::RoomClassification, ResolveError> {
        Catalogue.classify_room(room).await
    }
    async fn resolve(&self, request: RoomRequest<'_>) -> Result<ResolvedRoom, ResolveError> {
        Catalogue.resolve(request).await
    }
    async fn world_scene(
        &self,
        world: &WorldName,
        scene: &SceneId,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        if scene.as_str() == "SceneB" {
            return Err(ResolveError::Db(sqlx::Error::PoolTimedOut));
        }
        Catalogue.world_scene(world, scene).await
    }
    async fn world_active_scene(
        &self,
        world: &WorldName,
    ) -> Result<Option<ActiveDeployment>, ResolveError> {
        Catalogue.world_active_scene(world).await
    }
    async fn world_scene_count(
        &self,
        world: &crate::world_identity::WorldName,
    ) -> Result<usize, crate::rooms::ResolveError> {
        Ok(usize::from(self.world_active_scene(world).await?.is_some()))
    }
}

#[tokio::test]
async fn a_failed_scene_lookup_keeps_that_room_and_the_pass_goes_on() {
    use crate::access::{AccessType, WorldAdmission};
    let wallet = |n: u8| Address::parse(&format!("0x{n:040x}")).unwrap();
    let (owner, denied) = (wallet(1), wallet(3));
    let requests = Arc::new(parking_lot::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let capture = requests.clone();
    let mut everyone: Vec<serde_json::Value> = [&owner, &denied]
        .iter()
        .map(|a| serde_json::json!({"identity": a.as_str(), "sid": "PA", "metadata": "{}"}))
        .collect();
    // Cast watchers: the world policy reaches them through their token's wallet.
    let (denied_watcher, owner_watcher) = ("watch:mixed:denied", "watch:mixed:owner");
    for (identity, wallet) in [(denied_watcher, &denied), (owner_watcher, &owner)] {
        everyone.push(
            serde_json::json!({"identity": identity, "sid": "PA", "metadata": "{}",
            "attributes": {"dcl.castWatcher": wallet.as_str()}}),
        );
    }
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/{method}",
        axum::routing::post(
            move |Path(method): Path<String>, Json(body): Json<serde_json::Value>| {
                let (capture, everyone) = (capture.clone(), everyone.clone());
                async move {
                    capture.lock().push((method.clone(), body));
                    match method.as_str() {
                        "ListRooms" => Json(serde_json::json!({"rooms": [
                            {"name": "w1:d:mixed.dcl.ethSceneA", "sid": "RM_a", "metadata": "{}"},
                            {"name": "w1:d:mixed.dcl.ethSceneB", "sid": "RM_b", "metadata": "{}"}
                        ]})),
                        "ListParticipants" => Json(serde_json::json!({"participants": everyone})),
                        _ => Json(serde_json::json!({})),
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.scenes = Arc::new(FlakySceneB);
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    state.policy = Arc::new(PerWalletPolicy {
        inner: StubPolicy {
            admission: Some(WorldAdmission::Open(AccessType::SharedSecret)),
            protected: Ok([owner.clone()].into_iter().collect()),
            ..Default::default()
        },
        denied: vec![denied.clone()],
        undetermined: wallet(4),
        undetermined_failures: usize::MAX.into(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    assert!(
        !scene::readmit_world_rooms(
            &state,
            &WorldName::parse("mixed.dcl.eth").unwrap(),
            i64::MAX,
        )
        .await
        .unwrap(),
        "an undecided room leaves the pass incomplete"
    );
    let removed: Vec<(String, String)> = requests
        .lock()
        .iter()
        .filter(|(method, _)| method == "RemoveParticipant")
        .map(|(_, body)| {
            (
                body["room"].as_str().unwrap().to_string(),
                body["identity"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        removed,
        vec![
            (
                "w1:d:mixed.dcl.ethSceneA".to_string(),
                denied.as_str().to_string()
            ),
            (
                "w1:d:mixed.dcl.ethSceneA".to_string(),
                denied_watcher.to_string()
            )
        ]
    );
    server.abort();
}

#[tokio::test]
async fn an_undetermined_access_decision_is_retried_until_it_evicts() {
    use crate::access::{AccessType, WorldAdmission};
    let wallet = |n: u8| Address::parse(&format!("0x{n:040x}")).unwrap();
    let (owner, flaky) = (wallet(1), wallet(4));
    let requests = Arc::new(parking_lot::Mutex::new(
        Vec::<(String, serde_json::Value)>::new(),
    ));
    let capture = requests.clone();
    let everyone: Vec<serde_json::Value> = [&owner, &flaky]
        .iter()
        .map(|a| serde_json::json!({"identity": a.as_str(), "sid": "PA", "metadata": "{}"}))
        .collect();
    let fixture = axum::Router::new().route(
        "/twirp/livekit.RoomService/{method}",
        axum::routing::post(
            move |Path(method): Path<String>, Json(body): Json<serde_json::Value>| {
                let (capture, everyone) = (capture.clone(), everyone.clone());
                async move {
                    capture.lock().push((method.clone(), body));
                    match method.as_str() {
                        "ListRooms" => Json(serde_json::json!({"rooms": [
                            {"name": "w1:d:mixed.dcl.ethSceneA", "sid": "RM_a", "metadata": "{}"}
                        ]})),
                        "ListParticipants" => Json(serde_json::json!({"participants": everyone})),
                        _ => Json(serde_json::json!({})),
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = canonical_state();
    state.livekit.configured = true;
    state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
    state.policy = Arc::new(PerWalletPolicy {
        inner: StubPolicy {
            admission: Some(WorldAdmission::Open(AccessType::AllowList)),
            protected: Ok([owner.clone()].into_iter().collect()),
            ..Default::default()
        },
        denied: vec![wallet(3)],
        undetermined: flaky.clone(),
        undetermined_failures: 2.into(),
    });
    let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let world = WorldName::parse("mixed.dcl.eth").unwrap();
    let removed = || -> Vec<String> {
        requests
            .lock()
            .iter()
            .filter(|(method, _)| method == "RemoveParticipant")
            .map(|(_, body)| body["identity"].as_str().unwrap().to_string())
            .collect()
    };

    let delay = [std::time::Duration::from_millis(1)];
    assert!(!scene::readmit_until_settled(&state, &world, &delay).await);
    assert!(removed().is_empty(), "two undetermined passes evict nobody");
    assert!(scene::readmit_until_settled(&state, &world, &delay).await);
    assert_eq!(removed(), vec![flaky.as_str().to_string()]);
    server.abort();
}

#[tokio::test]
async fn readmission_requires_signed_freshness_and_retains_failed_rosters() {
    use crate::access::{AccessType, WorldAdmission};
    use axum::response::IntoResponse;
    for mode in ["attribute", "legacy", "invalid-attribute"] {
        let wallet = |n: u8| Address::parse(&format!("0x{n:040x}")).unwrap();
        let (stale, rejoined) = (wallet(3), wallet(5));
        let mut state = canonical_state();
        let fresh_metadata = serde_json::json!({
            "worldAuthorization": super::super::admission::world_mint::authorization_proof(
                &state.livekit.api_secret,
                &WorldName::parse("mixed.dcl.eth").unwrap(),
                rejoined.as_str(),
                "w1:d:mixed.dcl.ethSceneA",
                chrono::DateTime::from_timestamp(201, 0).unwrap().naive_utc(),
            )
        })
        .to_string();
        // Cast watchers of the same wallet: one whose token carries a proof
        // signed after the edit, one without any.
        let (fresh_watcher, stale_watcher) = (
            "watch:w1:d:mixed.dcl.ethSceneA:fresh",
            "watch:w1:d:mixed.dcl.ethSceneA:stale",
        );
        let watcher_proof = serde_json::json!({
            "worldAuthorization": super::super::admission::world_mint::authorization_proof(
                &state.livekit.api_secret,
                &WorldName::parse("mixed.dcl.eth").unwrap(),
                fresh_watcher,
                "w1:d:mixed.dcl.ethSceneA",
                chrono::DateTime::from_timestamp(201, 0).unwrap().naive_utc(),
            )
        })
        .to_string();
        let requests = Arc::new(parking_lot::Mutex::new(
            Vec::<(String, serde_json::Value)>::new(),
        ));
        let capture = requests.clone();
        // Both reconnected after the edit; only freshly signed authorization survives.
        let mut roster = serde_json::json!({"participants": [
            {"identity": stale.as_str(), "sid": "PA_a", "metadata": "{}", "joinedAt": "201"},
            {"identity": rejoined.as_str(), "sid": "PA_b", "metadata": "{\"displayName\":\"Unity replacement\"}", "attributes": {"dcl.worldAuthorization": fresh_metadata}, "joinedAt": "201"},
        ]});
        for (identity, proof) in [(fresh_watcher, Some(&watcher_proof)), (stale_watcher, None)] {
            let mut attributes = serde_json::json!({"dcl.castWatcher": rejoined.as_str()});
            if let Some(proof) = proof {
                attributes["dcl.worldAuthorization"] = serde_json::json!(proof);
            }
            roster["participants"].as_array_mut().unwrap().push(serde_json::json!({
                "identity": identity, "sid": "PA_w", "metadata": "{}", "attributes": attributes, "joinedAt": "201",
            }));
        }
        if mode != "attribute" {
            roster["participants"][1]["metadata"] = serde_json::json!(fresh_metadata);
            if mode == "legacy" {
                roster["participants"][1]
                    .as_object_mut()
                    .unwrap()
                    .remove("attributes");
            } else {
                roster["participants"][1]["attributes"]["dcl.worldAuthorization"] =
                    serde_json::json!("invalid");
            }
        }
        let fixture = axum::Router::new().route(
            "/twirp/livekit.RoomService/{method}",
            axum::routing::post(
                move |Path(method): Path<String>, Json(body): Json<serde_json::Value>| {
                    let (capture, roster) = (capture.clone(), roster.clone());
                    async move {
                        capture.lock().push((method.clone(), body.clone()));
                        match method.as_str() {
                        "ListRooms" => Json(serde_json::json!({"rooms": [
                            {"name": "w1:d:mixed.dcl.ethSceneA", "sid": "RM_a", "metadata": "{}"},
                            {"name": "w1:d:mixed.dcl.ethSceneB", "sid": "RM_b", "metadata": "{}"}
                        ]}))
                        .into_response(),
                        "ListParticipants" if body["room"] == "w1:d:mixed.dcl.ethSceneB" => {
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
                        }
                        "ListParticipants" => Json(roster).into_response(),
                        _ => Json(serde_json::json!({})).into_response(),
                    }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        state.livekit.configured = true;
        state.livekit.api_url = format!("http://{}", listener.local_addr().unwrap());
        state.policy = Arc::new(PerWalletPolicy {
            inner: StubPolicy {
                admission: Some(WorldAdmission::Open(AccessType::SharedSecret)),
                protected: Ok(Default::default()),
                ..Default::default()
            },
            denied: vec![rejoined.clone()],
            undetermined: stale.clone(),
            undetermined_failures: 0.into(),
        });
        let server = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });

        let complete =
            scene::readmit_world_rooms(&state, &WorldName::parse("mixed.dcl.eth").unwrap(), 200)
                .await
                .unwrap();

        assert!(!complete, "a failed roster leaves the pass incomplete");
        let removed: Vec<String> = requests
            .lock()
            .iter()
            .filter(|(method, _)| method == "RemoveParticipant")
            .map(|(_, body)| body["identity"].as_str().unwrap().to_string())
            .collect();
        let expected = if mode == "invalid-attribute" {
            vec![
                stale.as_str().to_string(),
                rejoined.as_str().to_string(),
                stale_watcher.to_string(),
            ]
        } else {
            vec![stale.as_str().to_string(), stale_watcher.to_string()]
        };
        assert_eq!(removed, expected, "{mode}");
        server.abort();
    }
}

#[tokio::test]
async fn independent_access_bypasses_exhausted_ip_budget_but_secret_retry_does_not() {
    use crate::access::{AccessType, WorldAdmission};
    let Some(mut state) = canonical_stored_state(&["mixed.dcl.eth"]).await else {
        return;
    };
    let wallet = |n: u8| Address::parse(&format!("0x{n:040x}")).unwrap();
    let (owner, ordinary, uncertain) = (wallet(1), wallet(2), wallet(3));
    state.world_mint.max_secret_attempts = 1;
    state.policy = Arc::new(PerWalletPolicy {
        inner: StubPolicy {
            admission: Some(WorldAdmission::Open(AccessType::SharedSecret)),
            ..Default::default()
        },
        denied: vec![ordinary.clone()],
        undetermined: uncertain.clone(),
        undetermined_failures: usize::MAX.into(),
    });
    let throttle = super::super::admission::world_mint::SecretThrottle {
        pool: &state.pool,
        world: "mixed.dcl.eth",
        subject: "192.0.2.1",
        max_attempts: 1,
    };
    assert!(
        throttle
            .reserve(chrono::Utc::now().naive_utc())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        scene::has_world_access_permission(
            &state,
            &owner,
            "mixed.dcl.eth",
            Some("SceneA"),
            None,
            None,
            "192.0.2.1"
        )
        .await
        .unwrap()
    );
    for actor in [&ordinary, &uncertain] {
        assert!(
            scene::has_world_access_permission(
                &state,
                actor,
                "mixed.dcl.eth",
                Some("SceneA"),
                Some("valid-fixture-secret"),
                None,
                "192.0.2.1"
            )
            .await
            .is_err()
        );
    }
    // An independent authority failure does not invalidate a secret: the full policy
    // may authorize it, but only after reserving a different caller's budget.
    assert!(
        scene::has_world_access_permission(
            &state,
            &uncertain,
            "mixed.dcl.eth",
            Some("SceneA"),
            Some("valid-fixture-secret"),
            None,
            "192.0.2.2"
        )
        .await
        .unwrap()
    );
    assert!(
        scene::has_world_access_permission(
            &state,
            &uncertain,
            "mixed.dcl.eth",
            Some("SceneA"),
            Some("wrong"),
            None,
            "192.0.2.2"
        )
        .await
        .is_err()
    );
}
