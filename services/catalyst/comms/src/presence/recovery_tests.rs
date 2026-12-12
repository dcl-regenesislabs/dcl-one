use super::*;

#[test]
fn startup_has_unknown_source_time_and_no_admission_authority() {
    let presence = Presence::new();
    assert_eq!(presence.last_updated(), "1970-01-01T00:00:00.000Z");
    assert!(presence.world_counts().is_empty());
    assert!(
        presence
            .admission_count(&Scope::Lobby("foo.dcl.eth".into()))
            .is_none()
    );
}

#[test]
fn dirty_events_never_create_membership_or_source_time() {
    let presence = Presence::new();
    presence.invalidate_room("world-foo.dcl.eth");
    assert!(presence.world_counts().is_empty());
    assert_eq!(presence.last_updated(), "1970-01-01T00:00:00.000Z");
}

use crate::gatekeeper::{CommsState, Settings};
use crate::interfaces::test_support::{StubDirectory, StubPolicy};
use crate::rooms::{RoomClassification, RoomRefusal};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type SourceRooms = Vec<(String, String, Vec<(String, String)>)>;

#[derive(Default)]
struct Source {
    fail: AtomicBool,
    fail_inventory_after_roster: AtomicBool,
    empty: AtomicBool,
    sid_changed: AtomicBool,
    enumerate: AtomicUsize,
    rooms: Mutex<SourceRooms>,
    dirty_on_read: Mutex<Option<Arc<Presence>>>,
    /// The room a roster read's event names, when not the room being read.
    dirty_room: Mutex<Option<String>>,
    not_found_remaining: AtomicUsize,
    recreate_on_not_found: AtomicBool,
    roster_reads: AtomicUsize,
    /// Listed rooms whose node died: a roster read never answers until `CreateRoom` names the room.
    orphans: Mutex<Vec<String>>,
    /// Listed rooms that close while their roster is read: LiveKit answers that read with 503.
    closing: Mutex<Vec<String>>,
    /// Listed rooms whose node died, read through psrpc: a roster read answers 503 until
    /// `CreateRoom` names the room.
    refusing: Mutex<Vec<String>>,
    /// Rooms whose `CreateRoom` fails, and rooms it answers with a new SID.
    create_fails: Mutex<Vec<String>>,
    create_renews: Mutex<Vec<String>>,
    /// Rooms whose `CreateRoom` never answers.
    create_hangs: Mutex<Vec<String>>,
    /// A status every roster read answers with.
    roster_error: Mutex<Option<axum::http::StatusCode>>,
    created: Mutex<Vec<String>>,
}

async fn fixture() -> (Arc<CommsState>, Arc<Source>, tokio::task::JoinHandle<()>) {
    use axum::extract::OriginalUri;
    let source = Arc::new(Source::default());
    source.rooms.lock().push((
        "world-foo.dcl.eth".into(),
        "RM_1".into(),
        vec![("watch:foo".into(), "PA_1".into())],
    ));
    let app = Router::new().route("/twirp/livekit.RoomService/{method}", axum::routing::post(
        |State(source): State<Arc<Source>>, OriginalUri(uri): OriginalUri, Json(body): Json<Value>| async move {
            use axum::response::IntoResponse;
            if source.fail.load(Ordering::SeqCst) { return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(); }
            if uri.path().ends_with("CreateRoom") {
                let name = body["name"].as_str().unwrap().to_owned();
                if source.create_hangs.lock().contains(&name) {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                }
                if source.create_fails.lock().contains(&name) {
                    return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if source.create_renews.lock().contains(&name) {
                    return Json(json!({"name":name,"sid":"RM_renewed"})).into_response();
                }
                source.created.lock().push(name.clone());
                source.orphans.lock().retain(|orphan| *orphan != name);
                source.refusing.lock().retain(|orphan| *orphan != name);
                let mut rooms = source.rooms.lock();
                let sid = match rooms.iter().find(|(room, _, _)| *room == name) {
                    Some((_, sid, _)) => sid.clone(),
                    None => {
                        rooms.push((name.clone(), "RM_created".into(), vec![]));
                        "RM_created".into()
                    }
                };
                return Json(json!({"name":name,"sid":sid})).into_response();
            }
            if uri.path().ends_with("ListParticipants")
                && source.orphans.lock().iter().any(|orphan| Some(orphan.as_str()) == body["room"].as_str())
            {
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            if uri.path().ends_with("ListParticipants")
                && let Some(status) = *source.roster_error.lock()
            {
                return status.into_response();
            }
            if uri.path().ends_with("ListParticipants")
                && source.refusing.lock().iter().any(|orphan| Some(orphan.as_str()) == body["room"].as_str())
            {
                return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if uri.path().ends_with("ListParticipants")
                && let Some(room) = body["room"].as_str()
                && source.closing.lock().iter().any(|closing| closing == room)
            {
                source.rooms.lock().retain(|(name, _, _)| name != room);
                return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if uri.path().ends_with("ListRooms") {
                if source.fail_inventory_after_roster.load(Ordering::SeqCst)
                    && source.roster_reads.load(Ordering::SeqCst) != 0
                {
                    return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let call = source.enumerate.fetch_add(1, Ordering::SeqCst);
                let values = if source.empty.load(Ordering::SeqCst) { vec![] } else {
                    source.rooms.lock().iter()
                        .filter(|(name,_,_)| body.get("names").and_then(Value::as_array)
                            .is_none_or(|names| names.iter().any(|value| value.as_str() == Some(name.as_str()))))
                        .map(|(name,sid,_)| json!({"name":name,"sid":if source.sid_changed.load(Ordering::SeqCst) && call%2 == 1 { "RM_recreated" } else { sid }})).collect::<Vec<_>>()
                };
                Json(json!({"rooms":values})).into_response()
            } else {
                source.roster_reads.fetch_add(1, Ordering::SeqCst);
                if source.not_found_remaining.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                    if source.recreate_on_not_found.load(Ordering::SeqCst) {
                        source.rooms.lock()[0].1 = "RM_recreated_after_missing".into();
                    }
                    return axum::http::StatusCode::NOT_FOUND.into_response();
                }
                if let Some(presence) = source.dirty_on_read.lock().as_ref() {
                    let room = source.dirty_room.lock().clone();
                    presence.apply_room_event(&crate::protocol::bus::room_events::RoomEvent {
                        room: room.unwrap_or_else(|| body["room"].as_str().unwrap().to_owned()),
                        kind: crate::protocol::bus::room_events::RoomEventKind::Joined as i32,
                        ..Default::default()
                    });
                }
                let values = source.rooms.lock().iter().find(|(name,_,_)| Some(name.as_str()) == body["room"].as_str())
                    .map(|(_,_,people)| people.iter().map(|(identity,sid)| json!({"identity":identity,"sid":sid,"state":"ACTIVE"})).collect::<Vec<_>>()).unwrap_or_default();
                Json(json!({"participants":values})).into_response()
            }
        }
    )).with_state(source.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = replica(&api_url, Arc::new(crate::gatekeeper::bus::DisabledBus));
    (state, source, server)
}

/// One `serve` replica over the shared LiveKit `api_url` and NATS `bus`.
fn replica(api_url: &str, bus: Arc<dyn crate::gatekeeper::bus::NatsBus>) -> Arc<CommsState> {
    let mut settings = Settings::for_tests();
    settings.livekit.api_url = api_url.to_owned();
    settings.livekit_live_participants_api_url = Some(api_url.to_owned());
    Arc::new(
        CommsState::new(
            sqlx::PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap(),
            crate::http::Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(Catalogue::default()),
            Arc::new(Presence::new()),
            Arc::new(StubDirectory::default()),
        )
        .with_bus(bus),
    )
}

async fn get(app: &Router, path: &str) -> (axum::http::StatusCode, Value) {
    use tower::ServiceExt;
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::get(path)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn wait_pass(jobs: &crate::jobs::Jobs, pass: u64) {
    for _ in 0..500 {
        if jobs
            .report()
            .iter()
            .any(|r| r.name == "comms-occupancy-recovery" && r.passes >= pass)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    panic!("recovery worker did not finish pass {pass}");
}

async fn elapse(duration: Duration) {
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
    tokio::task::yield_now().await;
}

#[tokio::test]
async fn real_worker_source_down_keeps_http_healthy_expires_then_recovers_and_clears_on_replica() {
    let (state, source, server) = fixture().await;
    let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
    let app = router(state.presence.clone());
    let unknown = get(&app, "/live-data").await;
    assert_eq!(unknown.0, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        state
            .presence
            .admission_count(&Scope::Lobby("foo.dcl.eth".into()))
            .is_none()
    );
    state.spawn_presence_recovery(&jobs);
    wait_pass(&jobs, 1).await;
    let initial = get(&app, "/live-data").await.1;
    assert_eq!(initial["data"]["totalUsers"], 1);
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        1
    );
    let same = get(&app, "/live-data").await.1;
    assert_eq!(initial["lastUpdated"], same["lastUpdated"]);

    source.fail.store(true, Ordering::SeqCst);
    elapse(Duration::from_secs(31)).await;
    wait_pass(&jobs, 2).await;
    assert!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .is_err()
    );
    let stale = get(&app, "/live-data").await.1;
    assert_eq!(stale, initial);
    elapse(Duration::from_secs(60)).await;
    wait_pass(&jobs, 3).await;
    let (status, expired) = get(&app, "/live-data").await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(expired["error"], "Service Unavailable");
    assert_eq!(state.presence.last_updated(), initial["lastUpdated"]);
    assert_eq!(
        get(&app, "/wallet/watch:foo/connected-world").await.0,
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );

    // The error retry doubles to its 5 s cap (plus up to 1 s of jitter).
    for pass in 4..8 {
        elapse(Duration::from_secs(6)).await;
        wait_pass(&jobs, pass).await;
    }
    source.fail.store(false, Ordering::SeqCst);
    elapse(Duration::from_secs(6)).await;
    wait_pass(&jobs, 8).await;
    let restored = get(&app, "/live-data").await.1;
    assert_eq!(restored["data"]["totalUsers"], 1);
    assert_ne!(restored["lastUpdated"], initial["lastUpdated"]);
    source.empty.store(true, Ordering::SeqCst);
    elapse(Duration::from_secs(31)).await;
    wait_pass(&jobs, 9).await;
    let empty = get(&app, "/live-data").await.1;
    assert_eq!(empty["data"], json!({"totalUsers":0,"perWorld":[]}));
    assert_ne!(empty["lastUpdated"], restored["lastUpdated"]);
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        0
    );
    jobs.shutdown(Duration::from_secs(1)).await;
    server.abort();
}

#[tokio::test]
async fn remote_room_event_invalidates_admission_without_a_topology() {
    use crate::protocol::bus::room_events::{RoomEvent, RoomEventKind};
    let (state, source, server) = fixture().await;
    assert!(state.presence.topology.get().is_none());
    state.presence.recover_complete(&state).await.unwrap();
    let scope = Scope::Lobby("foo.dcl.eth".into());
    assert_eq!(state.presence.admission_count(&scope), Some(1));
    let observed_at = state.presence.last_updated();
    source.rooms.lock()[0]
        .2
        .push(("watch:second".into(), "PA_2".into()));
    let event = RoomEvent {
        room: "world-foo.dcl.eth".into(),
        kind: RoomEventKind::Joined as i32,
        ..Default::default()
    };
    state.presence.apply_room_event(&event);
    state.presence.apply_room_event(&event);
    assert!(state.presence.admission_count(&scope).is_none());
    assert_eq!(state.presence.last_updated(), observed_at);
    assert_eq!(state.presence.world_participant_count("foo.dcl.eth"), 1);
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        2
    );
    server.abort();
}

#[tokio::test]
async fn replacement_dirty_generation_partial_and_recreated_room_preserve_previous_complete_time() {
    let (state, source, server) = fixture().await;
    state.presence.recover_complete(&state).await.unwrap();
    let original_time = state.presence.last_updated();
    state.presence.invalidate_room("world-foo.dcl.eth");
    assert!(
        state
            .presence
            .admission_count(&Scope::Lobby("foo.dcl.eth".into()))
            .is_none()
    );
    assert_eq!(state.presence.last_updated(), original_time);
    assert_eq!(state.presence.world_participant_count("foo.dcl.eth"), 1);
    source.sid_changed.store(true, Ordering::SeqCst);
    assert!(state.presence.recover_complete(&state).await.is_err());
    assert_eq!(state.presence.last_updated(), original_time);
    source.sid_changed.store(false, Ordering::SeqCst);
    source.rooms.lock()[0].2 = vec![
        ("streamer".into(), "PA_new".into()),
        ("authoritative-server".into(), "PA_server".into()),
    ];
    state.presence.recover_complete(&state).await.unwrap();
    assert_eq!(state.presence.comms_stats().users, 1);
    assert_eq!(state.presence.get_peer_world("watch:foo").unwrap(), None);
    source.rooms.lock().push((
        "world-bar.dcl.eth".into(),
        "RM_2".into(),
        vec![("bad".into(), "".into())],
    ));
    let time = state.presence.last_updated();
    assert!(state.presence.recover_complete(&state).await.is_err());
    assert_eq!(state.presence.last_updated(), time);
    assert_eq!(state.presence.comms_stats().users, 1);
    server.abort();
}

#[tokio::test]
async fn waiter_and_permit_saturation_are_bounded_failures() {
    let (state, _, server) = fixture().await;
    let waiters = state.presence.waiters.acquire_many(64).await.unwrap();
    assert!(matches!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await,
        Err(RecoveryFailure::Budget)
    ));
    drop(waiters);
    let permits = state.presence.reads.acquire_many(4).await.unwrap();
    let result = state
        .presence
        .admission_occupancy(&state, "foo.dcl.eth", false)
        .await;
    assert!(matches!(result, Err(RecoveryFailure::Deadline)));
    drop(permits);
    server.abort();
}

#[tokio::test]
async fn local_event_between_roster_and_commit_rejects_complete_candidate() {
    let (state, source, server) = fixture().await;
    state.presence.recover_complete(&state).await.unwrap();
    let time = state.presence.last_updated();
    *source.dirty_on_read.lock() = Some(state.presence.clone());
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Changed)
    ));
    assert_eq!(state.presence.last_updated(), time);
    assert!(
        state
            .presence
            .admission_count(&Scope::Lobby("foo.dcl.eth".into()))
            .is_none()
    );
    server.abort();
}

#[tokio::test]
async fn unrelated_known_room_dirty_does_not_invalidate_fresh_scope_and_reserved_slot_survives() {
    let (state, source, server) = fixture().await;
    source
        .rooms
        .lock()
        .push(("world-bar.dcl.eth".into(), "RM_2".into(), vec![]));
    state.presence.recover_complete(&state).await.unwrap();
    state.presence.invalidate_room("world-bar.dcl.eth");
    assert_eq!(
        state
            .presence
            .admission_count(&Scope::Lobby("foo.dcl.eth".into())),
        Some(1)
    );
    assert_eq!(
        state
            .presence
            .admission_count(&Scope::Lobby("bar.dcl.eth".into())),
        None
    );
    let permits = state.presence.reads.acquire_many(3).await.unwrap();
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "bar.dcl.eth", false)
            .await
            .unwrap(),
        0
    );
    drop(permits);
    server.abort();
}

#[tokio::test]
async fn same_scope_refresh_is_single_flight_and_does_not_refresh_global_source_time() {
    let (state, source, server) = fixture().await;
    let results = futures::future::join_all((0..32).map(|_| {
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
    }))
    .await;
    assert!(results.iter().all(|result| matches!(result, Ok(1))));
    assert_eq!(source.enumerate.load(Ordering::SeqCst), 2);
    assert_eq!(state.presence.last_updated(), "1970-01-01T00:00:00.000Z");
    assert!(state.presence.world_counts().is_empty());
    server.abort();
}

#[tokio::test]
async fn island_and_voice_events_leave_occupancy_reads_valid_but_an_unseen_world_room_does_not() {
    let (state, source, server) = fixture().await;
    state.presence.recover_complete(&state).await.unwrap();
    let lobby = Scope::Lobby("foo.dcl.eth".into());
    for room in ["island-fixture", "voice-chat-private-fixture"] {
        state.presence.invalidate_room(room);
        assert_eq!(state.presence.admission_count(&lobby), Some(1), "{room}");
    }
    *source.dirty_on_read.lock() = Some(state.presence.clone());
    for room in ["island-fixture", "voice-chat-private-fixture"] {
        *source.dirty_room.lock() = Some(room.into());
        state.presence.recover_complete(&state).await.unwrap();
        // An unseen world room's event sends the next admission read to LiveKit.
        state.presence.invalidate_room("world-unseen.dcl.eth");
        assert_eq!(state.presence.admission_count(&lobby), None);
        assert_eq!(
            state
                .presence
                .admission_occupancy(&state, "foo.dcl.eth", false)
                .await
                .unwrap(),
            1,
            "{room}"
        );
    }
    *source.dirty_room.lock() = Some("world-unseen.dcl.eth".into());
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Changed)
    ));
    assert!(matches!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await,
        Err(RecoveryFailure::Changed)
    ));
    server.abort();
}

#[tokio::test]
async fn a_scoped_read_classifies_only_rooms_that_could_hold_its_participants() {
    let (mut state, source, server) = fixture().await;
    {
        let mut rooms = source.rooms.lock();
        rooms.push(("world-bar.dcl.eth".into(), "RM_bar".into(), vec![]));
        rooms.push(("island-fixture".into(), "RM_island".into(), vec![]));
        for index in 0..8 {
            rooms.push((
                format!("world-other{index}.dcl.eth"),
                format!("RM_other{index}"),
                vec![],
            ));
        }
    }
    let catalogue = Arc::new(Catalogue::default());
    Arc::get_mut(&mut state).unwrap().scenes = catalogue.clone();
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        1
    );
    let classified = std::mem::take(&mut *catalogue.classified.lock());
    assert!(!classified.is_empty());
    assert!(
        classified.iter().all(|room| room == "world-foo.dcl.eth"),
        "{classified:?}"
    );
    state.presence.recover_complete(&state).await.unwrap();
    assert!(
        catalogue
            .classified
            .lock()
            .iter()
            .any(|room| room == "world-other0.dcl.eth")
    );
    server.abort();
}

#[tokio::test]
async fn a_scenes_read_counts_its_world_scene_rooms_and_skips_other_worlds() {
    use crate::world_identity::{RealmId, SceneId, WorldName};
    let (mut state, source, server) = fixture().await;
    let mut catalogue = Catalogue::default();
    let mut rooms = vec![];
    for (world, watcher) in [
        ("foo.dcl.eth", "foo-scene-watch"),
        ("bar.dcl.eth", "bar-scene-watch"),
    ] {
        let world = WorldName::parse(world).unwrap();
        let scene = SceneId::parse("bafkscene").unwrap();
        let room = crate::rooms::worlds_service_scene_room(&world, &scene);
        rooms.push(room.clone());
        source.rooms.lock().push((
            room.clone(),
            format!("RM_{watcher}"),
            vec![(watcher.into(), format!("PA_{watcher}"))],
        ));
        catalogue.extra.insert(
            room.clone(),
            crate::rooms::ResolvedRoom {
                realm: RealmId::World(world),
                scene_id: Some(scene),
                deployment: None,
                room,
            },
        );
    }
    let catalogue = Arc::new(catalogue);
    Arc::get_mut(&mut state).unwrap().scenes = catalogue.clone();
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", true)
            .await
            .unwrap(),
        1
    );
    let classified = catalogue.classified.lock().clone();
    assert!(classified.contains(&rooms[0]), "{classified:?}");
    assert!(!classified.contains(&rooms[1]), "{classified:?}");
    server.abort();
}

#[derive(Default)]
struct Catalogue {
    refusal: Option<(String, RoomRefusal)>,
    legacy: Option<(
        String,
        crate::world_identity::WorldName,
        crate::world_identity::SceneId,
    )>,
    unavailable: Option<String>,
    extra: HashMap<String, crate::rooms::ResolvedRoom>,
    classified: Mutex<Vec<String>>,
}
#[async_trait::async_trait]
impl crate::interfaces::SceneIdentity for Catalogue {
    async fn classify_room(
        &self,
        room: &str,
    ) -> Result<RoomClassification, crate::rooms::ResolveError> {
        self.classified.lock().push(room.to_owned());
        if self.unavailable.as_deref() == Some(room) {
            return Err(crate::rooms::ResolveError::Db(sqlx::Error::Protocol(
                "injected catalogue outage".into(),
            )));
        }
        if let Some((refused, reason)) = &self.refusal
            && refused == room
        {
            return Ok(RoomClassification::RelevantRefused {
                room: room.into(),
                reason: *reason,
            });
        }
        if let Some((name, world, scene)) = &self.legacy
            && name == room
        {
            return Ok(RoomClassification::LegacyWorldScene {
                world: world.clone(),
                scene: scene.clone(),
            });
        }
        if let Some(resolved) = self.extra.get(room) {
            return Ok(RoomClassification::Canonical(resolved.clone()));
        }
        let shared_scene = match room {
            "scene:main:GenesisScene" => Some("GenesisScene"),
            "scene:main:EmptyScene" => Some("EmptyScene"),
            "scene:main:MissingScene" => Some("MissingScene"),
            _ => None,
        };
        if let Some(scene) = shared_scene {
            return Ok(RoomClassification::Canonical(crate::rooms::ResolvedRoom {
                realm: crate::world_identity::RealmId::Shared("main".into()),
                scene_id: Some(crate::world_identity::SceneId::parse(scene).unwrap()),
                deployment: None,
                room: room.into(),
            }));
        }
        // Explicit test catalogue: lobby existence is not inferred from syntax.
        let world = match room {
            "world-foo.dcl.eth" => Some("foo.dcl.eth"),
            "world-bar.dcl.eth" => Some("bar.dcl.eth"),
            _ => None,
        };
        if let Some(world) = world {
            return Ok(RoomClassification::Canonical(crate::rooms::ResolvedRoom {
                realm: crate::world_identity::RealmId::World(
                    crate::world_identity::WorldName::parse(world).unwrap(),
                ),
                scene_id: None,
                deployment: None,
                room: room.into(),
            }));
        }
        match room {
            "scene-foo.dcl.eth-scenea" | "scene-foo.dcl.eth-sceneb" => self
                .resolve(crate::rooms::RoomRequest::NamedWorldScene { room })
                .await
                .map(RoomClassification::Canonical),
            "island-fixture" | "voice-chat-private-fixture" => Ok(RoomClassification::Unrelated),
            _ => Ok(RoomClassification::RelevantRefused {
                room: room.into(),
                reason: RoomRefusal::Unresolved,
            }),
        }
    }

    async fn resolve(
        &self,
        request: crate::rooms::RoomRequest<'_>,
    ) -> Result<crate::rooms::ResolvedRoom, crate::rooms::ResolveError> {
        let room = match request {
            crate::rooms::RoomRequest::NamedWorldScene { room } => room,
            crate::rooms::RoomRequest::Adapter { realm, scene } => {
                let name = format!("scene:main:{}", scene.as_str());
                if matches!(realm, crate::world_identity::RealmId::Shared(name) if name == "main")
                    && matches!(
                        scene.as_str(),
                        "GenesisScene" | "EmptyScene" | "MissingScene"
                    )
                {
                    return Ok(crate::rooms::ResolvedRoom {
                        realm: realm.clone(),
                        scene_id: Some(scene.clone()),
                        deployment: None,
                        room: name,
                    });
                }
                return Err(crate::rooms::ResolveError::UnresolvedRoom(name));
            }
            _ => {
                return Err(crate::rooms::ResolveError::UnresolvedRoom(
                    "fixture request".into(),
                ));
            }
        };
        let scene = match room {
            "scene-foo.dcl.eth-scenea" => "SceneA",
            "scene-foo.dcl.eth-sceneb" => "SceneB",
            _ => return Err(crate::rooms::ResolveError::UnresolvedRoom(room.into())),
        };
        Ok(crate::rooms::ResolvedRoom {
            realm: crate::world_identity::RealmId::World(
                crate::world_identity::WorldName::parse("foo.dcl.eth").unwrap(),
            ),
            scene_id: Some(crate::world_identity::SceneId::parse(scene).unwrap()),
            deployment: None,
            room: room.into(),
        })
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

#[tokio::test]
async fn baseline_world_lobby_and_scene_counts_remain_scoped() {
    let (mut state, source, server) = fixture().await;
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(Catalogue::default());
    *source.rooms.lock() = vec![
        (
            "world-foo.dcl.eth".into(),
            "RM_lobby".into(),
            vec![
                ("wallet".into(), "PA_1".into()),
                ("WALLET".into(), "PA_2".into()),
                ("AUTHORITATIVE-SERVER".into(), "PA_3".into()),
                ("authoritative-server".into(), "PA_server".into()),
            ],
        ),
        (
            "scene-foo.dcl.eth-scenea".into(),
            "RM_a".into(),
            vec![
                ("wallet".into(), "PA_a".into()),
                ("stream-1-streamer".into(), "PA_stream".into()),
            ],
        ),
        (
            "scene-foo.dcl.eth-sceneb".into(),
            "RM_b".into(),
            vec![
                ("wallet".into(), "PA_b".into()),
                ("watch:room:1".into(), "PA_watch".into()),
            ],
        ),
    ];
    source.rooms.lock().push((
        "scene:main:GenesisScene".into(),
        "RM_shared".into(),
        vec![
            ("shared-wallet".into(), "PA_shared".into()),
            ("authoritative-server".into(), "PA_reserved".into()),
            ("authoritative-server-extra".into(), "PA_prefix".into()),
            ("AUTHORITATIVE-SERVER".into(), "PA_uppercase".into()),
        ],
    ));
    state.presence.recover_complete(&state).await.unwrap();
    assert_eq!(
        state.presence.world_counts(),
        vec![("foo.dcl.eth".into(), 3)]
    );
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", true)
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene-foo.dcl.eth-scenea")
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        state
            .presence
            .get_peer_world("authoritative-server")
            .unwrap(),
        None
    );
    assert_eq!(
        state.presence.get_peer_world("WALLET").unwrap(),
        Some("foo.dcl.eth".into())
    );
    let view = state.presence.complete();
    let oldest = view
        .rooms
        .iter()
        .map(|room| &room.observed)
        .min_by_key(|o| o.mono)
        .unwrap();
    assert_eq!(view.observed.as_ref().unwrap().mono, oldest.mono);
    assert_eq!(view.observed.as_ref().unwrap().utc, oldest.utc);
    assert_eq!(
        view.rooms
            .iter()
            .find(|r| r.name.ends_with("-scenea"))
            .unwrap()
            .scene
            .as_deref(),
        Some("SceneA")
    );
    assert_eq!(
        view.rooms
            .iter()
            .map(|r| r.participants.len())
            .sum::<usize>(),
        12
    );
    // Public lobby/discovery projections consume the same complete observation;
    // exact shared-scene admission remains separate from both world scene scopes.
    let app = router(state.presence.clone());
    let (_, live) = get(&app, "/live-data").await;
    assert_eq!(
        live["data"],
        json!({"totalUsers":3,"perWorld":[{"worldName":"foo.dcl.eth","users":3}]})
    );
    assert_eq!(live["lastUpdated"], state.presence.last_updated());
    assert_eq!(
        get(&app, "/wallet/WALLET/connected-world").await.0,
        axum::http::StatusCode::OK
    );
    assert_eq!(
        get(&app, "/wallet/Authoritative-Server/connected-world")
            .await
            .0,
        axum::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&app, "/wallet/shared-wallet/connected-world").await.0,
        axum::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene:main:GenesisScene")
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene-foo.dcl.eth-sceneb")
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        (
            state.presence.comms_stats().users,
            state.presence.comms_stats().rooms
        ),
        (5, 3)
    );
    server.abort();
}

/// A room this node refuses (a stray `world-` room with no catalogue row, an
/// upstream worlds-content-server room on a shared LiveKit project, a
/// non-canonical name) is left out of the observation: `/live-data` and
/// `connected-world` keep serving, and only the world whose participants it
/// could hold stays undetermined for admission (upstream counts what LiveKit
/// lists, `comms-adapter.ts:144-176`).
#[tokio::test]
async fn a_refused_room_is_left_out_and_keeps_only_its_own_world_undetermined() {
    let (mut state, source, server) = fixture().await;
    for (room, reason, holds_foo) in [
        ("scene:", RoomRefusal::Malformed, false),
        ("world-unknown.dcl.eth", RoomRefusal::Unresolved, false),
        (
            "world-scene-room-bar2.dcl.eth-bafy",
            RoomRefusal::Unresolved,
            false,
        ),
        ("scene-foo.dcl.eth-unknown", RoomRefusal::Unresolved, true),
        (
            "world-scene-room-foo.dcl.eth-bafy",
            RoomRefusal::Unresolved,
            true,
        ),
        ("world-foo.dcl.eth-scene", RoomRefusal::Ambiguous, true),
        ("world-Foo.dcl.eth", RoomRefusal::Noncanonical, true),
    ] {
        *source.rooms.lock() = vec![
            (
                "world-foo.dcl.eth".into(),
                "RM_1".into(),
                vec![("replacement-watch".into(), "PA_new".into())],
            ),
            (
                "world-bar.dcl.eth".into(),
                "RM_bar".into(),
                vec![("bar-watch".into(), "PA_bar".into())],
            ),
            (
                room.into(),
                "RM_refused".into(),
                vec![("refused-watch".into(), "PA_refused".into())],
            ),
        ];
        Arc::get_mut(&mut state).unwrap().scenes = Arc::new(Catalogue {
            refusal: Some((room.into(), reason)),
            ..Default::default()
        });
        state
            .presence
            .recover_complete(&state)
            .await
            .unwrap_or_else(|e| panic!("{room}: {e}"));
        assert_eq!(
            state.presence.world_counts(),
            vec![("bar.dcl.eth".into(), 1), ("foo.dcl.eth".into(), 1)],
            "{room}"
        );
        assert_eq!(
            state.presence.get_peer_world("refused-watch").unwrap(),
            None
        );
        assert_eq!(
            state
                .presence
                .get_peer_world("replacement-watch")
                .unwrap()
                .as_deref(),
            Some("foo.dcl.eth")
        );
        assert_eq!(
            state
                .presence
                .admission_occupancy(&state, "bar.dcl.eth", false)
                .await
                .unwrap(),
            1,
            "{room} cannot hold bar's participants"
        );
        let foo = state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await;
        if holds_foo {
            assert!(
                matches!(foo, Err(RecoveryFailure::Unresolved)),
                "{room} could hold foo's participants: {foo:?}"
            );
        } else {
            assert_eq!(foo.unwrap(), 1, "{room}");
        }
    }
    server.abort();
}

#[tokio::test]
async fn a_legacy_scene_room_locates_its_wallet_without_granting_room_authority() {
    use crate::world_identity::{SceneId, WorldName};
    let (mut state, source, server) = fixture().await;
    let room = "world-scene-room-foo.dcl.eth-scene";
    source.rooms.lock().push((
        room.into(),
        "RM_legacy".into(),
        vec![(
            "0x00000000000000000000000000000000000000aa".into(),
            "PA_legacy".into(),
        )],
    ));
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(Catalogue {
        legacy: Some((
            room.into(),
            WorldName::parse("foo.dcl.eth").unwrap(),
            SceneId::parse("Scene").unwrap(),
        )),
        ..Default::default()
    });
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    state.presence.recover_complete(&state).await.unwrap();
    let app = router(state.presence.clone());
    let (status, connected) = get(
        &app,
        "/wallet/0x00000000000000000000000000000000000000aa/connected-world",
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(connected["world"], "foo.dcl.eth");
    assert_eq!(get(&app, "/live-data").await.1["data"]["totalUsers"], 1);
    assert!(matches!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", true)
            .await,
        Err(RecoveryFailure::Unresolved)
    ));
    assert!(
        !topology
            .snapshot()
            .is_online("0x00000000000000000000000000000000000000aa")
    );
    server.abort();
}

#[test]
fn a_wallet_in_two_worlds_is_in_the_one_it_joined_last() {
    let presence = Presence::new();
    let room = |world: &str, joined_at_ms: i64| RecoveredRoom {
        name: format!("world-{world}"),
        sid: format!("RM_{world}"),
        realm: world.into(),
        is_world: true,
        legacy: false,
        scene: None,
        participants: vec![crate::shared::livekit::OccupancyParticipant {
            identity: "0xAaAa".into(),
            sid: format!("PA_{world}"),
            joined_at_ms,
            world_admission_grant: None,
        }],
        observed: Observation::now(),
        generation: 0,
    };
    let publish = |rooms: Vec<RecoveredRoom>| {
        presence.state.lock().complete = Arc::new(Complete {
            started: Some(Instant::now()),
            rooms,
            refused: vec![],
            observed: Some(Observation::now()),
            unknown_generation: 0,
        });
    };
    publish(vec![room("foo.dcl.eth", 2_000), room("bar.dcl.eth", 1_000)]);
    assert_eq!(
        presence.get_peer_world("0xaaaa").unwrap().as_deref(),
        Some("foo.dcl.eth")
    );
    publish(vec![room("foo.dcl.eth", 2_000), room("bar.dcl.eth", 3_000)]);
    assert_eq!(
        presence.get_peer_world("0xAAAA").unwrap().as_deref(),
        Some("bar.dcl.eth")
    );
    for order in [
        vec![room("foo.dcl.eth", 2_000), room("bar.dcl.eth", 2_000)],
        vec![room("bar.dcl.eth", 2_000), room("foo.dcl.eth", 2_000)],
    ] {
        publish(order);
        assert_eq!(
            presence.get_peer_world("0xaaaa").unwrap().as_deref(),
            Some("bar.dcl.eth")
        );
    }
}

#[tokio::test]
async fn classifier_store_error_among_valid_rooms_is_not_empty_or_successful_observation() {
    let (mut state, source, server) = fixture().await;
    state.presence.recover_complete(&state).await.unwrap();
    let published = state.presence.complete();
    let observed = state.presence.last_updated();
    source
        .rooms
        .lock()
        .push(("world-bar.dcl.eth".into(), "RM_unavailable".into(), vec![]));
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(Catalogue {
        unavailable: Some("world-bar.dcl.eth".into()),
        ..Default::default()
    });
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Source)
    ));
    assert!(Arc::ptr_eq(&state.presence.complete(), &published));
    assert_eq!(state.presence.last_updated(), observed);
    assert_eq!(state.presence.world_participant_count("foo.dcl.eth"), 1);
    // A scoped read classifies only the rooms that could hold its
    // participants: the outage keeps bar undetermined, not foo. An unseen
    // world room's event sends both reads to LiveKit.
    state.presence.invalidate_room("world-unseen.dcl.eth");
    assert!(matches!(
        state
            .presence
            .admission_occupancy(&state, "bar.dcl.eth", false)
            .await,
        Err(RecoveryFailure::Source)
    ));
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        1
    );
    assert!(Arc::ptr_eq(&state.presence.complete(), &published));
    assert_eq!(state.presence.last_updated(), observed);
    server.abort();
}

#[tokio::test]
async fn unrelated_inventory_is_ignored_and_unrelated_only_or_empty_scan_replaces_with_real_zero() {
    let (state, source, server) = fixture().await;
    source.rooms.lock().push((
        "island-fixture".into(),
        "RM_island".into(),
        vec![("island-only".into(), "PA_island".into())],
    ));
    source.rooms.lock().push((
        "voice-chat-private-fixture".into(),
        "RM_voice".into(),
        vec![("voice-only".into(), "PA_voice".into())],
    ));
    state.presence.recover_complete(&state).await.unwrap();
    assert_eq!(state.presence.world_participant_count("foo.dcl.eth"), 1);
    assert_eq!(state.presence.comms_stats().users, 1);
    let occupied = state.presence.complete();

    elapse(Duration::from_millis(2)).await;
    source
        .rooms
        .lock()
        .retain(|(room, _, _)| room != "world-foo.dcl.eth");
    state.presence.recover_complete(&state).await.unwrap();
    let unrelated = state.presence.complete();
    assert!(unrelated.rooms.is_empty());
    assert!(unrelated.observed.as_ref().unwrap().mono > occupied.observed.as_ref().unwrap().mono);
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        0
    );

    elapse(Duration::from_millis(2)).await;
    source.empty.store(true, Ordering::SeqCst);
    state.presence.recover_complete(&state).await.unwrap();
    let empty = state.presence.complete();
    assert!(empty.rooms.is_empty());
    assert!(empty.observed.as_ref().unwrap().mono > unrelated.observed.as_ref().unwrap().mono);
    let app = router(state.presence.clone());
    let (status, body) = get(&app, "/live-data").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body["data"], json!({"totalUsers":0,"perWorld":[]}));
    assert_ne!(body["lastUpdated"], "1970-01-01T00:00:00.000Z");
    server.abort();
}

#[tokio::test]
async fn not_found_reenumerates_and_reads_recreated_sid_without_fabricating_empty() {
    let (state, source, server) = fixture().await;
    source.not_found_remaining.store(1, Ordering::SeqCst);
    source.recreate_on_not_found.store(true, Ordering::SeqCst);
    state.presence.recover_complete(&state).await.unwrap();
    assert_eq!(source.enumerate.load(Ordering::SeqCst), 3);
    assert_eq!(source.roster_reads.load(Ordering::SeqCst), 2);
    let view = state.presence.complete();
    assert_eq!(view.rooms[0].sid, "RM_recreated_after_missing");
    assert_eq!(view.rooms[0].participants[0].identity, "watch:foo");
    assert_eq!(state.presence.world_participant_count("foo.dcl.eth"), 1);
    server.abort();
}

/// Waits for the recovery worker's `pass`, which ends after its re-homing.
async fn wait_real_pass(jobs: &crate::jobs::Jobs, pass: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while !jobs
        .report()
        .iter()
        .any(|r| r.name == "comms-occupancy-recovery" && r.passes >= pass)
    {
        assert!(std::time::Instant::now() < deadline, "no pass {pass}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A LiveKit node killed mid-shutdown leaves its rooms listed with no node to answer for them, and
/// nothing joins a room whose admission waits on that answer. `CreateRoom` re-homes such a room.
#[tokio::test]
async fn one_pass_rehomes_every_listed_room_no_node_answers_for() {
    let (state, source, server) = fixture().await;
    source.rooms.lock()[0].2.clear();
    let orphans = [
        "world-foo.dcl.eth",
        "world-bar.dcl.eth",
        "scene:main:EmptyScene",
        "scene:main:GenesisScene",
        "scene:main:MissingScene",
    ];
    for room in &orphans[1..] {
        source
            .rooms
            .lock()
            .push(((*room).into(), format!("RM_{room}"), vec![]));
    }
    *source.orphans.lock() = orphans[..4].iter().map(|room| (*room).into()).collect();
    *source.refusing.lock() = vec![orphans[4].into()];
    let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
    state.spawn_presence_recovery(&jobs);
    wait_real_pass(&jobs, 1).await;
    // More unanswered rooms than reads in flight: the pass read past the first failures.
    let mut created = source.created.lock().clone();
    created.sort_unstable();
    let mut expected = orphans.map(String::from).to_vec();
    expected.sort_unstable();
    assert_eq!(created, expected);
    wait_real_pass(&jobs, 2).await;
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        0
    );
    jobs.shutdown(Duration::from_secs(1)).await;
    server.abort();
}

#[tokio::test]
async fn the_worker_never_recreates_a_room_that_closed_after_it_was_listed() {
    let (state, source, server) = fixture().await;
    source
        .rooms
        .lock()
        .push(("world-bar.dcl.eth".into(), "RM_2".into(), vec![]));
    source
        .rooms
        .lock()
        .push(("scene:main:EmptyScene".into(), "RM_3".into(), vec![]));
    *source.closing.lock() = vec!["world-bar.dcl.eth".into()];
    *source.refusing.lock() = vec!["scene:main:EmptyScene".into()];
    let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
    state.spawn_presence_recovery(&jobs);
    wait_real_pass(&jobs, 1).await;
    assert_eq!(*source.created.lock(), ["scene:main:EmptyScene"]);
    wait_real_pass(&jobs, 2).await;
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        1
    );
    jobs.shutdown(Duration::from_secs(1)).await;
    server.abort();
}

/// Only a dead node's answer marks a room: any other LiveKit error fails the pass as before.
#[tokio::test]
async fn other_roster_errors_fail_the_pass_without_rehoming() {
    let (state, source, server) = fixture().await;
    source.rooms.lock()[0].2.clear();
    *source.roster_error.lock() = Some(axum::http::StatusCode::TOO_MANY_REQUESTS);
    let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
    state.spawn_presence_recovery(&jobs);
    wait_real_pass(&jobs, 1).await;
    assert!(source.created.lock().is_empty());
    jobs.shutdown(Duration::from_secs(1)).await;
    server.abort();
}

#[test]
fn rehoming_counts_each_rooms_result() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let metrics = recorder.handle();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    dcl_metrics::with_local_recorder(&recorder, || {
        runtime.block_on(async {
            let (state, source, server) = fixture().await;
            for (room, sid) in [
                ("world-bar.dcl.eth", "RM_2"),
                ("scene:main:EmptyScene", "RM_3"),
            ] {
                source.rooms.lock().push((room.into(), sid.into(), vec![]));
            }
            *source.create_renews.lock() = vec!["world-bar.dcl.eth".into()];
            *source.create_fails.lock() = vec!["scene:main:EmptyScene".into()];
            let room = |name: &str, sid: &str| crate::shared::livekit::OccupancyRoom {
                name: name.into(),
                sid: sid.into(),
            };
            state
                .rehome_rooms(
                    vec![
                        room("world-foo.dcl.eth", "RM_1"),
                        room("world-bar.dcl.eth", "RM_2"),
                        room("scene:main:EmptyScene", "RM_3"),
                        room("scene:main:GenesisScene", "RM_gone"),
                    ],
                    Duration::from_secs(20),
                )
                .await;
            server.abort();
        })
    });
    let rendered = metrics.render();
    for result in ["ok", "sid_changed", "failed", "not_listed"] {
        assert!(
            rendered.contains(&format!(
                "comms_presence_rehomed_rooms_total{{result=\"{result}\"}} 1"
            )),
            "{result}: {rendered}"
        );
    }
}

#[test]
fn rehoming_counts_the_rooms_its_limit_cut_off_as_failed() {
    let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
    let metrics = recorder.handle();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    dcl_metrics::with_local_recorder(&recorder, || {
        runtime.block_on(async {
            let (state, source, server) = fixture().await;
            for (room, sid) in [("world-bar.dcl.eth", "RM_2"), ("world-baz.dcl.eth", "RM_3")] {
                source.rooms.lock().push((room.into(), sid.into(), vec![]));
            }
            *source.create_hangs.lock() =
                vec!["world-bar.dcl.eth".into(), "world-baz.dcl.eth".into()];
            let room = |name: &str, sid: &str| crate::shared::livekit::OccupancyRoom {
                name: name.into(),
                sid: sid.into(),
            };
            state
                .rehome_rooms(
                    vec![
                        room("world-foo.dcl.eth", "RM_1"),
                        room("world-bar.dcl.eth", "RM_2"),
                        room("world-baz.dcl.eth", "RM_3"),
                    ],
                    Duration::from_secs(2),
                )
                .await;
            server.abort();
        })
    });
    let rendered = metrics.render();
    for (result, rooms) in [("ok", 1), ("failed", 2)] {
        assert!(
            rendered.contains(&format!(
                "comms_presence_rehomed_rooms_total{{result=\"{result}\"}} {rooms}"
            )),
            "{result}: {rendered}"
        );
    }
}

/// A 503 names the pass even when timeouts end first, and the pass still confirms the players
/// of the rooms that answered.
#[tokio::test]
async fn a_pass_with_timeouts_and_a_503_reports_the_503_and_confirms_what_it_read() {
    let (state, source, server) = fixture().await;
    let hung = [
        "scene:main:EmptyScene",
        "scene:main:GenesisScene",
        "scene:main:MissingScene",
    ];
    for room in hung {
        source
            .rooms
            .lock()
            .push((room.into(), format!("RM_{room}"), vec![]));
    }
    source.rooms.lock().push((
        "world-bar.dcl.eth".into(),
        "RM_bar".into(),
        vec![(WORLD_WALLET.into(), "PA_bar".into())],
    ));
    // The three hung rooms are read first, so their timeouts end before the 503 is asked for.
    *source.orphans.lock() = hung.map(String::from).to_vec();
    *source.refusing.lock() = vec!["world-foo.dcl.eth".into()];
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Unanswered)
    ));
    assert!(topology.snapshot().is_online(WORLD_WALLET));
    server.abort();
}

#[tokio::test]
async fn repeated_not_found_stops_after_one_retry_and_preserves_snapshot_and_time() {
    let (state, source, server) = fixture().await;
    state.presence.recover_complete(&state).await.unwrap();
    let published = state.presence.complete();
    let observed = state.presence.last_updated();
    source
        .not_found_remaining
        .store(usize::MAX, Ordering::SeqCst);
    source.roster_reads.store(0, Ordering::SeqCst);
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::RoomDisappeared)
    ));
    assert_eq!(source.roster_reads.load(Ordering::SeqCst), 2);
    assert!(Arc::ptr_eq(&state.presence.complete(), &published));
    assert_eq!(state.presence.last_updated(), observed);
    state.presence.invalidate_room("world-foo.dcl.eth");
    assert!(matches!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await,
        Err(RecoveryFailure::RoomDisappeared)
    ));
    assert_eq!(source.roster_reads.load(Ordering::SeqCst), 4);
    assert_eq!(state.presence.last_updated(), observed);
    server.abort();
}

#[tokio::test]
async fn equal_join_timestamps_select_the_first_world_then_follow_the_remaining_room() {
    let (state, source, server) = fixture().await;
    *source.rooms.lock() = vec![
        (
            "world-foo.dcl.eth".into(),
            "RM_foo".into(),
            vec![("0xAaAa".into(), "PA_foo".into())],
        ),
        (
            "world-bar.dcl.eth".into(),
            "RM_bar".into(),
            vec![("0xaaaa".into(), "PA_bar".into())],
        ),
    ];
    state.presence.recover_complete(&state).await.unwrap();
    let before = state.presence.complete();
    let app = router(state.presence.clone());
    let (status, body) = get(&app, "/wallet/0xAAAA/connected-world").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body, json!({"wallet":"0xAAAA","world":"bar.dcl.eth"}));
    assert!(Arc::ptr_eq(&state.presence.complete(), &before));
    assert_eq!(
        state.presence.world_counts(),
        vec![("bar.dcl.eth".into(), 1), ("foo.dcl.eth".into(), 1)]
    );
    source
        .rooms
        .lock()
        .retain(|(room, _, _)| room == "world-foo.dcl.eth");
    state.presence.recover_complete(&state).await.unwrap();
    let (status, body) = get(&app, "/wallet/0xAAAA/connected-world").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(body, json!({"wallet":"0xAAAA","world":"foo.dcl.eth"}));
    server.abort();
}

#[test]
fn a_scoped_read_uses_only_the_grants_it_observed() {
    let presence = Presence::new();
    let room = "world-foo.dcl.eth";
    for identity in [
        "retained", "replaced", "missing", "cleared", "rejoined", "undated",
    ] {
        presence.peer_joined(identity, "foo.dcl.eth", room, false);
    }
    let old = Uuid::new_v4();
    let new = Uuid::new_v4();
    let mut view = (*presence.complete()).clone();
    for player in &mut view.rooms[0].participants {
        player.world_admission_grant = Some(old);
        player.joined_at_ms = 1000;
    }
    let mut fresh = view.rooms[0].clone();
    fresh.participants.retain(|p| p.identity != "missing");
    fresh.participants[1].world_admission_grant = Some(new);
    fresh.participants[2].world_admission_grant = None;
    fresh.participants[3].joined_at_ms = 2000;
    fresh.participants[4].joined_at_ms = 0;
    fresh.participants.reverse();
    let members = ScopedMembers::from_rooms(&view, vec![fresh]);
    let roster = AdmissionRoster {
        view: Arc::new(view),
        count: 5,
        members: AdmissionMembers::Scoped(members),
        started: Instant::now(),
    };
    assert_eq!(
        roster.occupants().collect::<HashSet<_>>(),
        HashSet::from([
            (room, "retained"),
            (room, "replaced"),
            (room, "cleared"),
            (room, "rejoined"),
            (room, "undated")
        ])
    );
    assert_eq!(
        roster.redemptions().collect::<HashSet<_>>(),
        HashSet::from([
            (room, "retained", old, 1000),
            (room, "replaced", new, 1000),
            (room, "rejoined", old, 2000)
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn aggregate_exact_100000_records_across_bounded_responses_publish_but_one_more_retains_old_view()
 {
    let _clock = crate::shared::test_wait::hold_paused_clock();
    let (state, source, server) = fixture().await;
    let names = [
        "world-foo.dcl.eth",
        "world-bar.dcl.eth",
        "scene-foo.dcl.eth-scenea",
        "scene-foo.dcl.eth-sceneb",
    ];
    *source.rooms.lock() = names
        .into_iter()
        .enumerate()
        .map(|(room, name)| {
            let members = (room * 25_000..(room + 1) * 25_000)
                .map(|n| (format!("i{n}"), format!("p{n}")))
                .collect();
            (name.into(), format!("RM_{room}"), members)
        })
        .collect();
    state.presence.recover_complete(&state).await.unwrap();
    let view = state.presence.complete();
    assert_eq!(
        view.rooms
            .iter()
            .map(|r| r.participants.len())
            .sum::<usize>(),
        100_000
    );
    let observed = state.presence.last_updated();
    // A scoped refresh can reuse 25,000 entries of the full 100,000-record view.
    // Provider order has no meaning. A missing participant stays missing on the refreshed view.
    let departed = {
        let mut rooms = source.rooms.lock();
        rooms[0].2.reverse();
        rooms[0].2.pop().unwrap()
    };
    state.presence.invalidate_room(names[0]);
    let roster = state
        .presence
        .admission_roster(&state, "foo.dcl.eth", false)
        .await
        .unwrap();
    assert_eq!(roster.count, 24_999);
    assert_eq!(roster.occupants().count(), 24_999);
    assert!(
        roster
            .occupants()
            .all(|(_, identity)| identity != departed.0)
    );
    {
        let mut rooms = source.rooms.lock();
        rooms[0].2.push(departed);
        rooms[0].2.push(("i100000".into(), "p100000".into()));
    }
    state.presence.invalidate_room(names[0]);
    assert!(matches!(
        state
            .presence
            .admission_roster(&state, "foo.dcl.eth", false)
            .await,
        Err(RecoveryFailure::Budget)
    ));
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Budget)
    ));
    assert!(Arc::ptr_eq(&state.presence.complete(), &view));
    assert_eq!(state.presence.last_updated(), observed);
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn aggregate_exact_16_mebibytes_publish_but_one_more_decoded_byte_retains_old_view() {
    let _clock = crate::shared::test_wait::hold_paused_clock();
    let (mut state, source, server) = fixture().await;
    let mut catalogue = Catalogue::default();
    let mut rooms = Vec::new();
    let mut header_bytes = 0;
    for index in 0..16 {
        let world = format!("budget{index}.dcl.eth");
        let room = format!("world-{world}");
        let sid = format!("RM_{index}");
        header_bytes += world.len() + room.len() + sid.len();
        catalogue.extra.insert(
            room.clone(),
            crate::rooms::ResolvedRoom {
                realm: crate::world_identity::RealmId::World(
                    crate::world_identity::WorldName::parse(&world).unwrap(),
                ),
                scene_id: None,
                deployment: None,
                room: room.clone(),
            },
        );
        let participants = (index * 1024..(index + 1) * 1024)
            .map(|n| {
                let identity = format!("i{n:05}");
                let sid = format!("p{n:05}");
                (
                    format!("{identity}{}", "i".repeat(512 - identity.len())),
                    format!("{sid}{}", "s".repeat(512 - sid.len())),
                )
            })
            .collect::<Vec<_>>();
        rooms.push((room, sid, participants));
    }
    // All identity/SID fields are <=512 and remain nonempty. Subtract the
    // actual room/world/SID headers so the production decoded-byte sum lands
    // exactly on 16MiB, independently of the per-response JSON byte ceiling.
    let mut remaining = header_bytes;
    for (_, _, members) in &mut rooms {
        for (identity, _) in members {
            let remove = remaining.min(identity.len() - 1);
            identity.truncate(identity.len() - remove);
            remaining -= remove;
            if remaining == 0 {
                break;
            }
        }
        if remaining == 0 {
            break;
        }
    }
    assert_eq!(remaining, 0);
    *source.rooms.lock() = rooms;
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(catalogue);
    state.presence.recover_complete(&state).await.unwrap();
    let view = state.presence.complete();
    let decoded: usize = view
        .rooms
        .iter()
        .map(|r| {
            r.name.len()
                + r.sid.len()
                + r.realm.len()
                + r.scene.as_ref().map_or(0, String::len)
                + r.participants
                    .iter()
                    .map(|p| p.identity.len() + p.sid.len())
                    .sum::<usize>()
        })
        .sum();
    assert_eq!(decoded, 16 * 1024 * 1024);
    let observed = state.presence.last_updated();
    source.rooms.lock()[0].2[0].0.push('x');
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Budget)
    ));
    assert!(Arc::ptr_eq(&state.presence.complete(), &view));
    assert_eq!(state.presence.last_updated(), observed);
    // A complete view just below the byte ceiling has room for scope metadata
    // and pointers to its identities, but not for another copy of a room.
    {
        let mut rooms = source.rooms.lock();
        for (_, sid) in rooms[0].2.iter_mut().take(2) {
            sid.truncate(6);
        }
    }
    state.presence.recover_complete(&state).await.unwrap();
    state.presence.invalidate_room("world-budget0.dcl.eth");
    let reread = state
        .presence
        .admission_roster(&state, "budget0.dcl.eth", false)
        .await
        .unwrap();
    assert_eq!(reread.occupants().count(), 1024);
    for number in 0..3 {
        source.rooms.lock()[0].2.push((
            format!("n{number}{}", "y".repeat(510)),
            format!("new-{number}"),
        ));
    }
    state.presence.invalidate_room("world-budget0.dcl.eth");
    assert!(matches!(
        state
            .presence
            .admission_roster(&state, "budget0.dcl.eth", false)
            .await,
        Err(RecoveryFailure::Budget)
    ));
    server.abort();
}

#[tokio::test]
async fn shared_exact_scene_preserves_membership_without_widening_world_or_public_stats() {
    let (state, source, server) = fixture().await;
    *source.rooms.lock() = vec![
        (
            "world-foo.dcl.eth".into(),
            "RM_world".into(),
            vec![("0xAAA".into(), "PA_world".into())],
        ),
        (
            "scene:main:GenesisScene".into(),
            "RM_shared".into(),
            vec![
                ("0xaaa".into(), "PA_shared".into()),
                ("watch:shared".into(), "PA_watch".into()),
                ("AUTHORITATIVE-SERVER".into(), "PA_case".into()),
                ("authoritative-server".into(), "PA_server".into()),
            ],
        ),
        ("scene:main:EmptyScene".into(), "RM_empty".into(), vec![]),
    ];
    state.presence.recover_complete(&state).await.unwrap();
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene:main:GenesisScene")
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene:main:EmptyScene")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene:main:MissingScene")
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        state.presence.world_counts(),
        vec![("foo.dcl.eth".into(), 1)]
    );
    assert_eq!(
        (
            state.presence.comms_stats().users,
            state.presence.comms_stats().rooms
        ),
        (1, 1)
    );
    assert_eq!(
        state.presence.get_peer_world("0xaaa").unwrap(),
        Some("foo.dcl.eth".into())
    );
    assert_eq!(state.presence.get_peer_world("watch:shared").unwrap(), None);
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", false)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        state
            .presence
            .admission_occupancy(&state, "foo.dcl.eth", true)
            .await
            .unwrap(),
        0
    );
    let app = router(state.presence.clone());
    assert_eq!(
        get(&app, "/live-data").await.1["data"],
        json!({"totalUsers":1,"perWorld":[{"worldName":"foo.dcl.eth","users":1}]})
    );
    assert_eq!(
        get(&app, "/wallet/0xaaa/connected-world").await.0,
        axum::http::StatusCode::OK
    );
    let shared = state.presence.complete();
    let room = shared
        .rooms
        .iter()
        .find(|room| room.name == "scene:main:GenesisScene")
        .unwrap();
    assert!(!room.is_world);
    assert_eq!(room.realm, "main");
    assert_eq!(room.scene.as_deref(), Some("GenesisScene"));
    assert_eq!(room.participants.len(), 4);
    for (members, expected) in [
        (vec![("authoritative-server".into(), "PA_server".into())], 0),
        (vec![], 0),
        (vec![("watch:shared".into(), "PA_watch".into())], 1),
    ] {
        source.rooms.lock()[1].2 = members;
        state.presence.recover_complete(&state).await.unwrap();
        assert_eq!(
            state
                .presence
                .requested_scene_occupancy(&state, "scene:main:GenesisScene")
                .await
                .unwrap(),
            expected
        );
        assert_eq!(
            state.presence.world_counts(),
            vec![("foo.dcl.eth".into(), 1)]
        );
        assert_eq!(
            (
                state.presence.comms_stats().users,
                state.presence.comms_stats().rooms
            ),
            (1, 1)
        );
    }
    server.abort();
}

#[tokio::test]
async fn exact_scene_rejects_unsupported_or_unavailable_scope_even_with_fresh_complete_view() {
    let (mut state, source, server) = fixture().await;
    source.rooms.lock().push((
        "scene:main:GenesisScene".into(),
        "RM_shared".into(),
        vec![("watch:shared".into(), "PA_shared".into())],
    ));
    state.presence.recover_complete(&state).await.unwrap();
    let published = state.presence.complete();
    let observed = state.presence.last_updated();
    for name in [
        "world-foo.dcl.eth",
        "island-fixture",
        "voice-chat-private-fixture",
        "scene:main:UnknownScene",
        "scene:preview:PreviewScene",
        "scene:",
    ] {
        assert!(
            matches!(
                state.presence.requested_scene_occupancy(&state, name).await,
                Err(RecoveryFailure::Unresolved)
            ),
            "unsupported scope {name} must not become cached zero"
        );
    }
    Arc::get_mut(&mut state).unwrap().scenes = Arc::new(Catalogue {
        unavailable: Some("scene:main:GenesisScene".into()),
        ..Default::default()
    });
    assert!(matches!(
        state
            .presence
            .requested_scene_occupancy(&state, "scene:main:GenesisScene")
            .await,
        Err(RecoveryFailure::Source)
    ));
    assert!(Arc::ptr_eq(&state.presence.complete(), &published));
    assert_eq!(state.presence.last_updated(), observed);
    assert_eq!(state.presence.comms_stats().users, 1);
    server.abort();
}

const WORLD_WALLET: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const GENESIS_WALLET: &str = "0xcccccccccccccccccccccccccccccccccccccccc";

fn passes(jobs: &crate::jobs::Jobs) -> u64 {
    jobs.report()
        .iter()
        .find(|r| r.name == "comms-occupancy-recovery")
        .map_or(0, |r| r.passes)
}

/// A verified LiveKit webhook for `WORLD_WALLET`'s session `sid` in the foo lobby.
async fn webhook(app: &Router, id: &str, kind: &str, sid: &str) {
    use tower::ServiceExt;
    let settings = Settings::for_tests();
    let body = serde_json::to_vec(&json!({ "id": id, "createdAt": 1718900000, "event": kind, "room": { "name": "world-foo.dcl.eth","sid":"RM_1" }, "participant": { "identity": WORLD_WALLET, "sid": sid } })).unwrap();
    let jwt = crate::gatekeeper::webhook::test_support::webhook_jwt(
        &body,
        &settings.livekit.api_key,
        &settings.livekit.api_secret,
    );
    let response = app
        .clone()
        .oneshot(
            axum::http::Request::post("/livekit-webhook")
                .header("content-type", "application/webhook+json")
                .header("authorization", jwt)
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        status,
        axum::http::StatusCode::OK,
        "{id}: {}",
        String::from_utf8_lossy(&body)
    );
}

async fn advance_until_pass(jobs: &[crate::jobs::Jobs], pass: u64) {
    for _ in 0..10 {
        elapse(Duration::from_secs(6)).await;
        for _ in 0..100 {
            if jobs.iter().all(|jobs| passes(jobs) >= pass) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    panic!("recovery workers did not finish pass {pass}");
}

#[tokio::test]
async fn world_events_reach_every_replica_at_once_and_complete_reads_correct_drift() {
    let (first, source, server) = fixture().await;
    source.rooms.lock()[0].2 = vec![("authoritative-server".into(), "PA_server".into())];
    source.rooms.lock().push((
        "scene:main:GenesisScene".into(),
        "RM_genesis".into(),
        vec![(GENESIS_WALLET.into(), "PA_genesis".into())],
    ));
    let bus = Arc::new(crate::gatekeeper::bus::InProcessBus::new());
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let mut replicas = [
        replica(&first.livekit.api_url, bus.clone()),
        replica(&first.livekit.api_url, bus.clone()),
    ];
    for replica in &mut replicas {
        Arc::get_mut(replica).unwrap().pool = pool.clone();
    }
    let topologies = replicas.each_ref().map(|replica| {
        let topology = Arc::new(crate::topology::Topology::default());
        replica.presence.attach_topology(topology.clone());
        topology
    });
    let jobs = replicas.each_ref().map(|replica| {
        let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
        replica.spawn_presence_recovery(&jobs);
        jobs
    });
    for jobs in &jobs {
        wait_pass(jobs, 1).await;
    }
    assert!(
        topologies.iter().all(|t| t.snapshot().wallets.is_empty()),
        "World rooms only: Genesis comes from Pulse, servers never count"
    );

    // One replica's webhook; both replicas apply it before any read.
    let app = crate::gatekeeper::router(replicas[0].clone());
    webhook(&app, "EV_join", "participant_joined", "PA_1").await;
    assert!(
        topologies
            .iter()
            .all(|t| t.snapshot().is_online(WORLD_WALLET))
    );
    webhook(&app, "EV_join_again", "participant_joined", "PA_1").await;
    webhook(&app, "EV_leave", "participant_left", "PA_1").await;
    assert!(
        topologies
            .iter()
            .all(|t| !t.snapshot().is_online(WORLD_WALLET))
    );
    assert!(
        jobs.iter().all(|jobs| passes(jobs) == 1),
        "no read was needed"
    );

    // A join whose leave never arrives: the next complete read ends it.
    source.rooms.lock()[0].2 = vec![(WORLD_WALLET.into(), "PA_2".into())];
    webhook(&app, "EV_join_2", "participant_joined", "PA_2").await;
    source.rooms.lock()[0].2.clear();
    // Whichever wait each replica is in (the webhook replica's own invalidation
    // shortens its), advance until both have read again, well inside the TTL.
    advance_until_pass(&jobs, 2).await;
    assert!(
        topologies
            .iter()
            .all(|t| !t.snapshot().is_online(WORLD_WALLET))
    );

    // A restarted replica missed every event and recovers on its first read.
    source.rooms.lock()[0].2 = vec![(WORLD_WALLET.into(), "PA_3".into())];
    let restarted = replica(&first.livekit.api_url, bus.clone());
    let fresh = Arc::new(crate::topology::Topology::default());
    restarted.presence.attach_topology(fresh.clone());
    assert!(!fresh.snapshot().is_online(WORLD_WALLET));
    let restarted_jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
    restarted.spawn_presence_recovery(&restarted_jobs);
    wait_pass(&restarted_jobs, 1).await;
    assert!(fresh.snapshot().is_online(WORLD_WALLET));

    // LiveKit unreachable: an unconfirmed session ages out instead of staying online.
    source.fail.store(true, Ordering::SeqCst);
    elapse(crate::topology::WORLD_OCCUPANCY_TTL + Duration::from_secs(1)).await;
    assert!(!fresh.snapshot().is_online(WORLD_WALLET));

    for jobs in jobs.into_iter().chain([restarted_jobs]) {
        jobs.shutdown(Duration::from_secs(1)).await;
    }
    server.abort();
}

#[tokio::test]
async fn a_read_a_webhook_overtook_still_feeds_the_online_view() {
    let (state, source, server) = fixture().await;
    source.rooms.lock()[0].2 = vec![(WORLD_WALLET.into(), "PA_1".into())];
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    *source.dirty_on_read.lock() = Some(state.presence.clone());
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Changed)
    ));
    assert_eq!(state.presence.last_updated(), "1970-01-01T00:00:00.000Z");
    assert!(topology.snapshot().is_online(WORLD_WALLET));
    server.abort();
}

#[tokio::test]
async fn a_read_that_fails_after_listing_confirms_and_ends_nothing() {
    let (state, source, server) = fixture().await;
    source.rooms.lock()[0].2 = vec![(WORLD_WALLET.into(), "PA_listed".into())];
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    // Announced by an event, absent from LiveKit's listing.
    topology.apply_world_event("PA_unlisted", GENESIS_WALLET, true);
    // The inventory changes between enumerations: the read fails after its rosters.
    source.sid_changed.store(true, Ordering::SeqCst);
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Changed)
    ));
    let view = topology.snapshot();
    assert!(view.is_online(WORLD_WALLET), "listed: confirmed");
    assert!(
        view.is_online(GENESIS_WALLET),
        "unlisted: not ended by a failed read"
    );
    // LiveKit itself down: nothing is confirmed.
    source.sid_changed.store(false, Ordering::SeqCst);
    source.fail.store(true, Ordering::SeqCst);
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Source)
    ));
    elapse(crate::topology::WORLD_OCCUPANCY_TTL + Duration::from_secs(1)).await;
    let view = topology.snapshot();
    assert!(
        !view.is_online(WORLD_WALLET),
        "a source failure confirms nothing"
    );
    assert!(!view.is_online(GENESIS_WALLET));
    server.abort();
}

#[tokio::test]
async fn a_source_failure_discards_rosters_already_read() {
    let (state, source, server) = fixture().await;
    source.rooms.lock()[0].2 = vec![(WORLD_WALLET.into(), "PA_listed".into())];
    source
        .fail_inventory_after_roster
        .store(true, Ordering::SeqCst);
    let topology = Arc::new(crate::topology::Topology::default());
    state.presence.attach_topology(topology.clone());
    assert!(matches!(
        state.presence.recover_complete(&state).await,
        Err(RecoveryFailure::Source)
    ));
    assert_eq!(source.roster_reads.load(Ordering::SeqCst), 1);
    assert!(!topology.snapshot().is_online(WORLD_WALLET));
    server.abort();
}
