use std::time::{Duration, Instant};

use bevy::ecs::system::RunSystemOnce;
use bevy::tasks::TaskPool;
use tokio::sync::mpsc::error::TryRecvError;

use super::*;
use crate::profile::UserProfile;
use crate::pulse::from_movement;
use crate::pulse::transport::{PulseDisconnect, PulseDriverChannels, PulseInbound};
use crate::{Broadcast, Emote, NetworkMessageRecipient};

const HOME: &str = "home";
const W1: &str = "0x0000000000000000000000000000000000000001";
const W2: &str = "0x0000000000000000000000000000000000000002";

fn address(wallet: &str) -> Address {
    wallet.parse().unwrap()
}

/// A session on a stub link, `Connecting` as a freshly spawned driver leaves it, and the driver's
/// end of that link, for the test to play.
pub(super) fn session_with_link(role: PulseRole) -> (PulseSession, PulseDriverChannels) {
    let (link, driver) = transport::pulse_channels(16);
    let grid = PulseParcelGrid::default();
    let session = PulseSession {
        link: Some(link),
        _driver: None,
        decoder: PulseDecoder::new(grid),
        resyncs: [(0, 0); 60],
        role,
        lsd_realm: LsdRealm::Unresolved { retry_at: 0.0 },
        realm_override: None,
        grid,
        transport_config: PulseTransportConfig {
            host: String::new(),
            port: 0,
            cert_hash: None,
        },
        server_id: String::new(),
        last_state: None,
        scene_content: SceneContentIndices::default(),
        server_features: 0,
        local_emote: None,
        pacer: DiscreteEventPacer::default(),
        // Exact waits, so a test can name the time a reconnect is due; the policy's own tests pin
        // the jitter.
        policy: ReconnectPolicy::exact(),
        accepted: false,
        taken_over: false,
        initial_realm: None,
        teleport_owed: false,
        placed_realm: None,
        grant_carried: None,
        grant_refused: false,
        held_peers: BTreeMap::new(),
        held_until: 0.0,
        state: Connection::Connecting,
    };
    (session, driver)
}

/// The realm at `name`, called that too.
fn realm(name: &str) -> CurrentRealm {
    let mut realm = CurrentRealm {
        address: name.to_owned(),
        ..default()
    };
    realm.config.realm_name = Some(name.to_owned());
    realm
}

fn handshake_response(success: bool) -> pulse::server_message::Message {
    pulse::server_message::Message::Handshake(pulse::HandshakeResponse {
        success,
        ..default()
    })
}

/// `wallet` entering `HOME` as `subject_id`.
fn joined(subject_id: u32, wallet: &str) -> pulse::server_message::Message {
    joined_at(subject_id, wallet, 0)
}

/// `wallet` entering `HOME` as `subject_id`, in the parcel the servers index as `parcel_index`.
fn joined_at(subject_id: u32, wallet: &str, parcel_index: i32) -> pulse::server_message::Message {
    pulse::server_message::Message::PlayerJoined(pulse::PlayerJoined {
        user_id: wallet.to_owned(),
        profile_version: 1,
        state: Some(pulse::PlayerStateFull {
            subject_id,
            state: Some(pulse::PlayerState {
                parcel_index,
                ..default()
            }),
            ..default()
        }),
        realm: HOME.to_owned(),
    })
}

/// The departures reported to `updates` since the last look: each peer, with the transport it left.
fn departures(updates: &mut mpsc::UnboundedReceiver<NetworkUpdate>) -> Vec<(Entity, Address)> {
    std::iter::from_fn(|| updates.try_recv().ok())
        .filter_map(|update| match update {
            NetworkUpdate::PlayerLeft {
                transport_id,
                address,
            } => Some((transport_id, address)),
            _ => None,
        })
        .collect()
}

/// When a `Down` connection is dialled again; `None` in any other state.
fn respawn_at(session: &PulseSession) -> Option<f64> {
    match session.state {
        Connection::Down { respawn_at } => Some(respawn_at),
        _ => None,
    }
}

/// A pose the player could have sent last.
fn pose() -> pulse::PlayerState {
    pulse::PlayerState {
        parcel_index: 7,
        ..default()
    }
}

/// The local movement the engine broadcasts, at a spot of its own.
fn movement() -> rfc4::Movement {
    rfc4::Movement {
        position_x: 8.0,
        position_y: 1.0,
        position_z: 8.0,
        ..default()
    }
}

/// The local emote the engine broadcasts: a one-shot of 1.5 s on the upper body.
fn emote(stopping: bool) -> Emote {
    Emote {
        urn: "wave".to_owned(),
        incremental_id: 1,
        timestamp: 0.0,
        duration_ms: Some(1500),
        stopping,
        mask: EmoteMask::UpperBody,
    }
}

/// A frame the server was sent: the kind it rode in, and the message.
type Sent = (FrameKind, pulse::client_message::Message);

/// The announcement of a profile `version`, as it goes out.
fn profile_announcement(version: i32) -> Sent {
    (
        FrameKind::Control,
        pulse::client_message::Message::ProfileAnnouncement(pulse::ProfileVersionAnnouncement {
            version,
        }),
    )
}

/// Where a scene puts the player: the middle of parcel `x`, 0.
fn standing_in(x: i32) -> Vec3 {
    Vec3::new(16.0 * x as f32 + 8.0, 1.0, 0.0)
}

/// The index the servers give the parcel `standing_in(x)` is in, as a teleport names it.
fn parcel_index(x: i32) -> i32 {
    PulseParcelGrid::default()
        .encode_to_parcel(standing_in(x))
        .unwrap()
        .0
}

/// The parcel of each teleport among `sent`, in order.
fn teleported_parcels(sent: &[Sent]) -> Vec<i32> {
    sent.iter()
        .filter_map(|(_, message)| match message {
            pulse::client_message::Message::Teleport(teleport) => Some(teleport.parcel_index),
            _ => None,
        })
        .collect()
}

/// A player's session in a world on `HOME`. The test holds the far end of each of its channels: the
/// driver's end of the link, the receiver behind the routing transport's sink, which stands in for
/// the engine, and the sender behind its outbox, where the engine queues what it broadcasts. The
/// player stands in the world. No wallet is signed in, except by `idle` for a connection that never
/// goes `Down`, so nothing here dials a real server.
struct Harness {
    world: World,
    driver: PulseDriverChannels,
    updates: mpsc::UnboundedReceiver<NetworkUpdate>,
    broadcasts: mpsc::Sender<NetworkMessage>,
    routing: Entity,
    user: Entity,
    /// Teleport withdrawals the driver was handed, which carry no message.
    withdrawals: usize,
}

impl Harness {
    /// A player whose connection is in `state`.
    fn player(state: Connection) -> Self {
        let mut world = World::new();
        let (sink, updates) = mpsc::unbounded_channel();
        let (broadcasts, outbox) = mpsc::channel(8);
        let routing = world
            .spawn((PulseOutbox(outbox), PulseSink(sink.clone())))
            .id();
        let user = world
            .spawn((PrimaryUser::default(), GlobalTransform::default()))
            .id();
        let (mut session, driver) = session_with_link(PulseRole::Player(PlayerRole {
            context: Entity::PLACEHOLDER,
            sink,
            routing_transport: Some(routing),
            routing_realm: Some(HOME.to_owned()),
            replay_pending: false,
        }));
        session.state = state;
        world.insert_resource(session);
        world.insert_resource(realm(HOME));
        world.init_resource::<Wallet>();
        world.init_resource::<Time>();
        world.init_resource::<crate::pulse::grant::PulseListenerGrants>();
        world.init_resource::<Events<PlayerTeleported>>();
        Self {
            world,
            driver,
            updates,
            broadcasts,
            routing,
            user,
            withdrawals: 0,
        }
    }

    /// A player whose handshake the server accepted at `now`.
    fn established(now: f64) -> Self {
        let mut harness = Self::player(Connection::AwaitingResponse {
            timeout_at: now + HANDSHAKE_RESPONSE_TIMEOUT_SECS,
        });
        harness.receive(handshake_response(true));
        harness.pump_at(now);
        harness
    }

    /// A scene listener in the player's place, its handshake accepted, hosting a scene of `HOME` at
    /// each of `parcels`. Each scene has a Pulse transport of its own, and the receiver behind
    /// each one's sink, which stands in for that scene's crdt context, comes back with the
    /// transport, in the order of `parcels`.
    fn listener<const N: usize>(
        parcels: [IVec2; N],
    ) -> (Self, [(Entity, mpsc::UnboundedReceiver<NetworkUpdate>); N]) {
        let mut harness = Self::player(Connection::Established);
        let scenes = parcels.map(|_| {
            let (sink, updates) = mpsc::unbounded_channel();
            (harness.world.spawn(PulseSink(sink)).id(), updates)
        });
        let hosted = parcels
            .iter()
            .zip(&scenes)
            .map(|(parcel, (transport, _))| (*parcel, *transport))
            .collect();
        // What its handshake announced: a rect for each scene.
        let aoi = vec![pulse::SceneListenerAoi {
            realm: HOME.to_owned(),
            parcel_rects: parcels
                .iter()
                .map(|parcel| pulse::ParcelRect {
                    min_x: parcel.x,
                    min_z: parcel.y,
                    max_x: parcel.x,
                    max_z: parcel.y,
                })
                .collect(),
        }];
        let (mut session, driver) = session_with_link(PulseRole::Listener(ListenerRole {
            transport_by_parcel: [(HOME.to_owned(), hosted)].into_iter().collect(),
            announced: aoi.clone(),
            aoi,
            ..default()
        }));
        session.state = Connection::Established;
        session.accepted = true;
        harness.world.insert_resource(session);
        harness.driver = driver;
        (harness, scenes)
    }

    /// A player at `Idle`, ready to sign: the wallet has an identity, and the profile is at 7.
    fn idle() -> Self {
        IoTaskPool::get_or_init(TaskPool::default);
        let mut harness = Self::player(Connection::Idle);
        let mut wallet = Wallet::default();
        wallet.finalize_as_guest();
        harness.world.insert_resource(wallet);
        harness.profile(7);
        harness
    }

    fn session(&self) -> &PulseSession {
        self.world.resource::<PulseSession>()
    }

    fn session_mut(&mut self) -> Mut<'_, PulseSession> {
        self.world.resource_mut::<PulseSession>()
    }

    /// The session dials again and comes up in `state` on a fresh link, whose driver end replaces
    /// the harness's.
    fn redial(&mut self, state: Connection) {
        let (link, driver) = transport::pulse_channels(16);
        let mut session = self.world.resource_mut::<PulseSession>();
        session.link = Some(link);
        session.state = state;
        self.driver = driver;
    }

    /// The profile has loaded, at `version`.
    fn profile(&mut self, version: u32) {
        self.world.insert_resource(CurrentUserProfile {
            is_deployed: true,
            profile: Some(UserProfile {
                version,
                ..default()
            }),
            ..default()
        });
    }

    /// The player is behind the loading screen.
    fn leave_world(&mut self) {
        self.world
            .entity_mut(self.user)
            .insert(OutOfWorld::default());
    }

    /// The player is placed in the world.
    fn enter_world(&mut self) {
        self.world.entity_mut(self.user).remove::<OutOfWorld>();
    }

    /// Pumps at `now` until the handshake is signed and sent — the IO pool does that off this
    /// thread — and returns what it asks. A connection that is not signing it is not going to
    /// send it: a sign error closes it.
    fn signed_handshake(&mut self, now: f64) -> pulse::HandshakeRequest {
        let deadline = Instant::now() + Duration::from_secs(30);
        self.pump_at(now);
        while !matches!(self.session().state, Connection::AwaitingResponse { .. }) {
            assert!(
                matches!(self.session().state, Connection::Signing(_)),
                "the handshake was not sent: the connection is {:?}",
                self.session().state
            );
            assert!(Instant::now() < deadline, "the handshake was never sent");
            std::thread::sleep(Duration::from_millis(1));
            self.pump_at(now);
        }
        let sent = self.sent();
        let [(FrameKind::Control, pulse::client_message::Message::Handshake(handshake))] =
            sent.as_slice()
        else {
            panic!("{sent:?}")
        };
        handshake.clone()
    }

    /// The player is instantly repositioned to `position`, and the engine says so.
    fn teleport_to(&mut self, position: Vec3) {
        self.world.send_event(PlayerTeleported { position });
        self.world
            .run_system_once(pulse_teleport_on_local_move)
            .unwrap();
    }

    /// The engine broadcasts `message` on the routing transport.
    fn broadcast(&self, message: impl Broadcast + 'static) {
        self.broadcasts
            .try_send(NetworkMessage {
                message: Box::new(message),
                unreliable: false,
                recipient: NetworkMessageRecipient::All,
                topic: None,
            })
            .unwrap();
    }

    /// What the driver was handed since the last look; withdrawals are counted apart.
    fn sent(&mut self) -> Vec<Sent> {
        let frames: Vec<_> = std::iter::from_fn(|| self.driver.outbound.try_recv().ok()).collect();
        let (withdrawals, frames): (Vec<_>, Vec<_>) = frames
            .into_iter()
            .partition(|frame| frame.kind == FrameKind::WithdrawTeleport);
        self.withdrawals += withdrawals.len();
        frames
            .into_iter()
            .map(|frame| {
                let message = pulse::ClientMessage::decode(frame.bytes.as_slice())
                    .unwrap()
                    .message
                    .unwrap();
                (frame.kind, message)
            })
            .collect()
    }

    /// The server sends `message`.
    fn receive(&self, message: pulse::server_message::Message) {
        self.receive_read_at(message, Instant::now());
    }

    /// The server sends `message`, and the driver reads it at `read_at`.
    fn receive_read_at(&self, message: pulse::server_message::Message, read_at: Instant) {
        let bytes = pulse::ServerMessage {
            message: Some(message),
        }
        .encode_to_vec();
        self.driver
            .inbound
            .try_send(PulseInbound {
                bytes,
                received_at: read_at,
                reliable: true,
            })
            .unwrap();
    }

    /// The driver reports `status`.
    fn report(&self, status: PulseStatus) {
        self.driver.status.try_send(status).unwrap();
    }

    fn advance_to(&mut self, now: f64) {
        self.world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f64(now));
    }

    /// One `pump_pulse`, with the engine's clock at `now`.
    fn pump_at(&mut self, now: f64) {
        self.advance_to(now);
        self.world.run_system_once(pump_pulse).unwrap();
    }

    /// One `drain_pulse_outbox`, with the engine's clock at `now`.
    fn drain_at(&mut self, now: f64) {
        self.advance_to(now);
        self.world.run_system_once(drain_pulse_outbox).unwrap();
    }

    fn follow_realm(&mut self) {
        self.world.run_system_once(follow_realm).unwrap();
    }

    /// The debug panel connects the player, or disconnects it.
    fn set_connection_enabled(&mut self, enabled: bool) {
        self.world
            .run_system_once(
                move |mut session: ResMut<PulseSession>, mut commands: Commands| {
                    session.set_connection_enabled(enabled, false, &mut commands)
                },
            )
            .unwrap()
            .unwrap();
    }

    /// The peers reported as left since the last look, every one of them on the routing transport.
    fn left(&mut self) -> Vec<Address> {
        departures(&mut self.updates)
            .into_iter()
            .map(|(transport, address)| {
                assert_eq!(transport, self.routing);
                address
            })
            .collect()
    }
}

#[test]
fn a_drop_reports_every_held_peer_as_left() {
    let mut harness = Harness::established(10.0);
    harness.receive(joined(1, W1));
    harness.receive(joined(2, W2));
    harness.pump_at(15.0);

    harness.report(PulseStatus::Disconnected(PulseDisconnect::None));
    harness.pump_at(20.0);

    assert_eq!(harness.left(), [address(W1), address(W2)]);
    assert_eq!(respawn_at(harness.session()), Some(23.0));
}

/// A movement is received when the driver read it off the transport, not when a later frame
/// drains the queue: a frame this client spends elsewhere is not network lateness.
#[test]
fn a_movement_is_received_when_the_driver_read_it() {
    let mut harness = Harness::established(10.0);
    let read_at = Instant::now()
        .checked_sub(Duration::from_millis(250))
        .unwrap();
    harness.receive_read_at(joined(1, W1), read_at);
    harness.pump_at(10.5);

    let receipts: Vec<_> = std::iter::from_fn(|| harness.updates.try_recv().ok())
        .filter_map(|update| match update {
            NetworkUpdate::Player(PlayerUpdate {
                message: PlayerMessage::Movement { receipt, .. },
                ..
            }) => Some(receipt),
            _ => None,
        })
        .collect();
    let [Some(receipt)] = receipts.as_slice() else {
        panic!("{receipts:?}")
    };
    assert_eq!(receipt.received_at, read_at);
    assert_eq!(receipt.kind, crate::pulse::PulseSampleKind::Join);
}

/// A message read well before its drain is received when it was read, but the `Resync` its gap
/// asks for waits its retry delay from the drain: the pump's retry pass right after sends nothing.
#[test]
fn a_gap_read_long_before_its_drain_asks_once() {
    let mut harness = Harness::established(10.0);
    let read_at = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
    harness.receive_read_at(joined(42, W1), read_at);
    harness.receive_read_at(
        pulse::server_message::Message::PlayerStateDelta(pulse::PlayerStateDeltaTier0 {
            subject_id: 42,
            baseline_seq: 1,
            new_seq: 2,
            ..default()
        }),
        read_at,
    );
    harness.pump_at(10.5);

    let resyncs = harness
        .sent()
        .into_iter()
        .filter(|(_, message)| matches!(message, pulse::client_message::Message::Resync(_)))
        .count();
    assert_eq!(resyncs, 1);
}

/// A Pulse server that restarts closes every client with GRACEFUL.
#[test]
fn a_server_restart_drops_peers_and_reconnects_after_three_seconds() {
    let mut harness = Harness::established(40.0);
    harness.receive(joined(1, W1));
    harness.pump_at(45.0);

    harness.report(PulseStatus::Disconnected(PulseDisconnect::Graceful));
    harness.pump_at(50.0);

    assert_eq!(harness.left(), [address(W1)]);
    assert_eq!(respawn_at(harness.session()), Some(53.0));
}

/// A scene listener routes each peer to the scene it stands in, so a drop reports each departure
/// on that scene's own transport: presence is per context.
#[test]
fn a_listeners_peers_leave_their_scene_transports_on_a_drop() {
    let (mut harness, [(first, mut first_updates), (second, mut second_updates)]) =
        Harness::listener([IVec2::new(0, 0), IVec2::new(5, 0)]);
    harness.receive(joined_at(1, W1, parcel_index(0)));
    harness.receive(joined_at(2, W2, parcel_index(5)));
    harness.pump_at(5.0);

    harness.report(PulseStatus::Disconnected(PulseDisconnect::Graceful));
    harness.pump_at(10.0);

    assert_eq!(departures(&mut first_updates), [(first, address(W1))]);
    assert_eq!(departures(&mut second_updates), [(second, address(W2))]);
}

/// The servers refuse at connect, before any handshake, and the floor holds there too.
#[test]
fn a_refusal_at_connect_waits_for_its_floor() {
    let mut harness = Harness::player(Connection::Connecting);

    harness.report(PulseStatus::Disconnected(PulseDisconnect::ServerFull));
    harness.pump_at(10.0);

    assert_eq!(respawn_at(harness.session()), Some(70.0));
}

#[test]
fn a_rejected_handshake_closes_the_connection_and_backs_off() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });

    harness.receive(handshake_response(false));
    harness.pump_at(5.0);

    assert!(harness.session().link.is_none());
    assert_eq!(respawn_at(harness.session()), Some(6.0));
    // closed, with nothing sent after the rejection: no second handshake goes out on it
    assert_eq!(
        harness.driver.outbound.try_recv().unwrap_err(),
        TryRecvError::Disconnected
    );
}

#[test]
fn an_unanswered_handshake_closes_the_connection() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 10.0 });

    harness.pump_at(10.5);

    assert!(harness.session().link.is_none());
    assert_eq!(respawn_at(harness.session()), Some(11.5));
}

#[test]
fn a_terminal_reason_parks_until_the_next_realm_change() {
    let mut harness = Harness::established(1.0);

    harness.report(PulseStatus::Disconnected(PulseDisconnect::Banned));
    harness.pump_at(2.0);
    assert!(matches!(harness.session().state, Connection::Dead));

    // The routing entity is lost and built again in the same realm: no way out of `Dead`.
    harness.world.despawn(harness.routing);
    harness.follow_realm();
    assert!(matches!(harness.session().state, Connection::Dead));

    harness.world.insert_resource(realm("away"));
    harness.follow_realm();
    assert_eq!(respawn_at(harness.session()), Some(0.0));
}

/// The realm's room and its island, connected, and a scene room beside them; in that order.
fn realm_rooms(world: &mut World) -> [Entity; 3] {
    use crate::room_connection::{RealmRoom, RoomRecovery};
    let realm_room = world.spawn((RealmRoom, RoomRecovery::default())).id();
    let island = world
        .spawn((
            RealmRoom,
            RoomRecovery::default(),
            crate::archipelago::IslandOwner(realm_room),
        ))
        .id();
    let scene_room = world
        .spawn((
            crate::SceneRoom("scene".to_owned()),
            RoomRecovery::default(),
        ))
        .id();
    [realm_room, island, scene_room]
}

fn room_failure(world: &World, room: Entity) -> Option<crate::room_connection::FailureKind> {
    world
        .get::<crate::room_connection::RoomRecovery>(room)
        .unwrap()
        .failure
}

/// Pulse's `DuplicateSession` is the one word this device gets when another device of its wallet
/// signs in: the archipelago replaces only this device's own socket. So the island ends with Pulse,
/// in the identity-conflict state that nothing retries, until the realm changes; scene rooms stay.
#[test]
fn a_duplicate_session_ends_the_island_connection() {
    use crate::room_connection::FailureKind;
    let mut harness = Harness::established(1.0);
    let [realm_room, island, scene_room] = realm_rooms(&mut harness.world);

    assert!(harness.session().is_player());
    harness.report(PulseStatus::Disconnected(PulseDisconnect::DuplicateSession));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Dead));
    // the HUD's Session Ended reads this for the rest of the session
    assert!(harness.session().taken_over());
    for room in [realm_room, island] {
        assert_eq!(
            room_failure(&harness.world, room),
            Some(FailureKind::IdentityConflict)
        );
        assert!(!harness
            .world
            .get::<crate::room_connection::RoomRecovery>(room)
            .unwrap()
            .can_retry(1000.0));
    }
    assert_eq!(room_failure(&harness.world, scene_room), None);
}

/// A terminal reason that says nothing about another device, an overrun event budget here, ends
/// Pulse alone: the island stays connected.
#[test]
fn a_rate_limit_disconnect_leaves_the_island_connection() {
    let mut harness = Harness::established(1.0);
    let rooms = realm_rooms(&mut harness.world);

    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::DiscreteEventRateExceeded,
    ));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Dead));
    assert!(!harness.session().taken_over());
    for room in rooms {
        assert_eq!(room_failure(&harness.world, room), None);
    }
}

/// A scene listener is not a player: a `DuplicateSession` ends its Pulse session and nothing else.
#[test]
fn a_duplicate_session_on_a_listener_ends_only_pulse() {
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let rooms = realm_rooms(&mut harness.world);
    // a scene server carries no avatar: the HUD's Multiplayer status lists no Pulse row for it
    assert!(!harness.session().is_player());

    harness.report(PulseStatus::Disconnected(PulseDisconnect::DuplicateSession));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Dead));
    assert!(!harness.session().taken_over());
    for room in rooms {
        assert_eq!(room_failure(&harness.world, room), None);
    }
}

/// The attempts that failed before an accepted connection are forgiven: the next failure is the
/// first of a new run, which waits the first second again.
#[test]
fn acceptance_resets_the_backoff() {
    let mut harness = Harness::player(Connection::Connecting);

    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(10.0);
    assert_eq!(respawn_at(harness.session()), Some(11.0));

    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(20.0);
    assert_eq!(respawn_at(harness.session()), Some(22.0));

    harness.redial(Connection::AwaitingResponse { timeout_at: 40.0 });
    harness.receive(handshake_response(true));
    harness.pump_at(30.0);
    assert!(matches!(harness.session().state, Connection::Established));

    harness.report(PulseStatus::Failed("reset".to_owned()));
    harness.pump_at(31.0);
    assert_eq!(respawn_at(harness.session()), Some(32.0));
}

/// The attempts that failed before a terminal stop are forgiven when a realm change ends it: the
/// next failure is the first of a new run, which waits the first second again.
#[test]
fn a_realm_change_out_of_a_terminal_stop_starts_the_backoff_over() {
    let mut harness = Harness::player(Connection::Connecting);

    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(10.0);
    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(20.0);
    assert_eq!(respawn_at(harness.session()), Some(22.0));

    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Disconnected(PulseDisconnect::Banned));
    harness.pump_at(30.0);
    assert!(matches!(harness.session().state, Connection::Dead));

    harness.world.insert_resource(realm("away"));
    harness.follow_realm();
    assert_eq!(respawn_at(harness.session()), Some(0.0));

    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(40.0);
    assert_eq!(respawn_at(harness.session()), Some(41.0));
}

/// A pause from the debug panel parks the session with no link, and nothing dials it. A resume is
/// the user's own fresh start, as a realm change out of a terminal stop is: it dials at once, and
/// the next failure waits the first second again.
#[test]
fn a_resume_dials_at_once_and_starts_the_backoff_over() {
    let mut harness = Harness::player(Connection::Connecting);

    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(10.0);
    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(20.0);
    assert_eq!(respawn_at(harness.session()), Some(22.0));

    harness.set_connection_enabled(false);
    harness.pump_at(30.0);
    assert!(matches!(harness.session().state, Connection::Paused));
    assert!(harness.session().link.is_none());

    harness.set_connection_enabled(true);
    assert_eq!(respawn_at(harness.session()), Some(0.0));

    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Failed("no route".to_owned()));
    harness.pump_at(40.0);
    assert_eq!(respawn_at(harness.session()), Some(41.0));
}

#[test]
fn no_initial_state_out_of_world_or_without_a_realm_or_pose() {
    let pose = pose();

    assert_eq!(
        initial_state(Some(&pose), None, Some(HOME), false, 1.0),
        None
    );
    assert_eq!(initial_state(Some(&pose), None, None, true, 1.0), None);
    assert_eq!(initial_state(None, None, Some(HOME), true, 1.0), None);
}

#[test]
fn the_initial_state_carries_the_realm_and_the_last_pose() {
    let pose = pose();

    assert_eq!(
        initial_state(Some(&pose), None, Some(HOME), true, 1.0),
        Some(pulse::PlayerInitialState {
            state: Some(pose),
            realm: HOME.to_owned(),
            ..default()
        })
    );
}

#[test]
fn a_looping_emote_is_carried_with_its_elapsed_time() {
    let emote = LocalEmote {
        urn: "wave".to_owned(),
        duration_ms: None,
        mask: Some(1),
        started_at: 10.0,
    };

    let initial = initial_state(Some(&pose()), Some(&emote), Some(HOME), true, 12.5).unwrap();

    assert_eq!(initial.emote_id.as_deref(), Some("wave"));
    assert_eq!(initial.emote_start_offset_ms, Some(2500));
    assert_eq!(initial.emote_duration_ms, None);
    assert_eq!(initial.emote_mask, Some(1));
}

/// Still playing: it goes with its duration, and with no offset until some time has passed.
#[test]
fn a_one_shot_emote_within_its_duration_is_carried_with_it() {
    let emote = LocalEmote {
        urn: "wave".to_owned(),
        duration_ms: Some(3000),
        mask: None,
        started_at: 10.0,
    };

    let at_the_start = initial_state(Some(&pose()), Some(&emote), Some(HOME), true, 10.0).unwrap();
    assert_eq!(at_the_start.emote_id.as_deref(), Some("wave"));
    assert_eq!(at_the_start.emote_duration_ms, Some(3000));
    assert_eq!(at_the_start.emote_start_offset_ms, None);
    assert_eq!(at_the_start.emote_mask, None);

    let later = initial_state(Some(&pose()), Some(&emote), Some(HOME), true, 11.0).unwrap();
    assert_eq!(later.emote_id.as_deref(), Some("wave"));
    assert_eq!(later.emote_duration_ms, Some(3000));
    assert_eq!(later.emote_start_offset_ms, Some(1000));
}

#[test]
fn a_finished_one_shot_emote_is_not_carried() {
    let pose = pose();
    let emote = LocalEmote {
        urn: "wave".to_owned(),
        duration_ms: Some(1000),
        mask: Some(1),
        started_at: 10.0,
    };

    assert_eq!(
        initial_state(Some(&pose), Some(&emote), Some(HOME), true, 11.5),
        Some(pulse::PlayerInitialState {
            state: Some(pose),
            realm: HOME.to_owned(),
            ..default()
        })
    );
}

#[test]
fn an_accepted_initial_state_sends_no_teleport_and_announces_the_version() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    harness.session_mut().initial_realm = Some(HOME.to_owned());
    harness.profile(7);

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    assert!(matches!(harness.session().state, Connection::Established));
    assert_eq!(harness.sent(), [profile_announcement(7)]);
}

#[test]
fn a_realm_change_while_signing_sends_a_teleport_on_acceptance() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    harness.session_mut().initial_realm = Some(HOME.to_owned());
    harness.world.insert_resource(realm("away"));
    harness.profile(7);

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    let sent = harness.sent();
    let [(FrameKind::Teleport, pulse::client_message::Message::Teleport(teleport)), announcement] =
        sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    assert_eq!(teleport.realm, "away");
    assert_eq!(*announcement, profile_announcement(7));
}

/// Out of the world the position is provisional, so the teleport waits for the player to be
/// placed; the version is no position, and goes out.
#[test]
fn an_acceptance_out_of_world_defers_the_teleport_but_announces_the_version() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    harness.leave_world();
    harness.profile(7);

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    assert_eq!(harness.sent(), [profile_announcement(7)]);
}

#[test]
fn no_announcement_before_the_profile_loads() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    harness.world.insert_resource(CurrentUserProfile::default());

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    let sent = harness.sent();
    assert!(
        matches!(sent.as_slice(), [(FrameKind::Teleport, _)]),
        "{sent:?}"
    );
}

/// A movement that plays a scene's clip, as the engine broadcasts it.
fn movement_playing(content: &str) -> rfc4::Movement {
    rfc4::Movement {
        scene_driven_animation: Some(rfc4::SceneDrivenAnimation {
            scene_hash: Some("scene".to_owned()),
            content_hash: Some(content.to_owned()),
            ..default()
        }),
        ..movement()
    }
}

/// The file an input names for the first time is registered ahead of it, once; a registration
/// made while nothing goes out is made again on the connection that sends it.
#[test]
fn a_clip_is_registered_ahead_of_the_input_that_names_it() {
    let mut harness = Harness::established(10.0);
    harness.sent();

    harness.broadcast(movement_playing("walk"));
    harness.drain_at(11.0);
    let sent = harness.sent();
    let [(FrameKind::Control, pulse::client_message::Message::SceneContent(registration)), (FrameKind::Input, pulse::client_message::Message::Input(input))] =
        sent.as_slice()
    else {
        panic!("{sent:?}");
    };
    assert_eq!(
        (registration.index, registration.content_hash.as_str()),
        (1, "walk")
    );
    let named =
        |input: &pulse::PlayerStateInput| input.state.as_ref()?.scene_animation.as_ref()?.clip;
    assert_eq!(named(input), Some(1));

    // the same clip again: the input alone
    harness.broadcast(movement_playing("walk"));
    harness.drain_at(11.2);
    let sent = harness.sent();
    assert!(
        matches!(sent.as_slice(), [(FrameKind::Input, pulse::client_message::Message::Input(input))] if named(input) == Some(1)),
        "{sent:?}"
    );

    // while nothing goes out, a new clip is not counted as registered
    harness.session_mut().state = Connection::AwaitingResponse { timeout_at: 100.0 };
    harness.broadcast(movement_playing("run"));
    harness.drain_at(11.4);
    assert!(harness.sent().is_empty());
    harness.session_mut().state = Connection::Established;
    harness.broadcast(movement_playing("run"));
    harness.drain_at(11.6);
    let sent = harness.sent();
    assert!(
        matches!(sent.as_slice(), [(_, pulse::client_message::Message::SceneContent(registration)), (FrameKind::Input, _)] if registration.content_hash == "run"),
        "{sent:?}"
    );
}

#[test]
fn the_outbox_keeps_the_caches_while_disconnected() {
    // A link that is up but has not been accepted yet carries nothing either.
    for state in [
        Connection::Down { respawn_at: 100.0 },
        Connection::AwaitingResponse { timeout_at: 100.0 },
    ] {
        let mut harness = Harness::player(state);

        harness.broadcast(movement());
        harness.drain_at(5.0);

        assert_eq!(
            harness.session().last_state,
            from_movement(&movement(), &PulseParcelGrid::default())
        );
        assert_eq!(
            harness.driver.outbound.try_recv().unwrap_err(),
            TryRecvError::Empty
        );
    }
}

/// An emote is kept from its start to its stop, so a handshake in between can say what is playing.
#[test]
fn an_emote_is_kept_from_its_start_to_its_stop() {
    let mut harness = Harness::established(10.0);
    // Acceptance sent its teleport; the frames below are the ones to look at.
    harness.sent();

    // Before any pose is sent there is nothing to start it from: no frame, and nothing kept.
    harness.broadcast(emote(false));
    harness.drain_at(11.0);
    assert_eq!(harness.session().local_emote, None);
    assert!(harness.sent().is_empty());

    harness.broadcast(movement());
    harness.broadcast(emote(false));
    harness.drain_at(12.0);
    assert_eq!(
        harness.session().local_emote,
        Some(LocalEmote {
            urn: "wave".to_owned(),
            duration_ms: Some(1500),
            mask: Some(1),
            started_at: 12.0,
        })
    );
    let kinds: Vec<_> = harness.sent().iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [FrameKind::Input, FrameKind::Emote]);

    harness.broadcast(emote(true));
    harness.drain_at(13.0);
    assert_eq!(harness.session().local_emote, None);
    let kinds: Vec<_> = harness.sent().iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [FrameKind::Emote]);
}

/// A one-shot longer than the servers accept goes out durationless, like a loop, and is kept as
/// one for the handshake, so neither the start nor a later handshake ends the session.
#[test]
fn a_one_shot_too_long_for_pulse_goes_out_durationless() {
    let mut harness = Harness::established(10.0);
    harness.sent();
    harness.broadcast(movement());

    for (duration_ms, sent_as) in [
        (
            crate::PULSE_MAX_EMOTE_DURATION_MS,
            Some(crate::PULSE_MAX_EMOTE_DURATION_MS),
        ),
        (crate::PULSE_MAX_EMOTE_DURATION_MS + 1, None),
    ] {
        harness.broadcast(Emote {
            duration_ms: Some(duration_ms),
            ..emote(false)
        });
        harness.drain_at(12.0);

        let sent = harness.sent();
        let Some((_, pulse::client_message::Message::EmoteStart(start))) = sent.last() else {
            panic!("{sent:?}")
        };
        assert_eq!(start.duration_ms, sent_as);
        assert_eq!(
            harness.session().local_emote.as_ref().unwrap().duration_ms,
            sent_as
        );
    }

    // Long past the cap the handshake still names it, with no duration the server would refuse.
    let initial = initial_state(
        Some(&pose()),
        harness.session().local_emote.as_ref(),
        Some(HOME),
        true,
        200.0,
    )
    .unwrap();
    assert_eq!(initial.emote_id.as_deref(), Some("wave"));
    assert_eq!(initial.emote_duration_ms, None);
}

/// Outside the parcel grid nothing is sent that the server would refuse for good: no input, no
/// teleport, and no stale pose kept for an emote or a handshake to carry.
#[test]
fn nothing_is_sent_from_outside_the_parcel_grid() {
    let mut harness = Harness::established(10.0);
    harness.sent();
    harness.broadcast(movement());
    harness.drain_at(11.0);
    assert!(harness.session().last_state.is_some());
    harness.sent();

    harness.broadcast(rfc4::Movement {
        position_z: 16.0 * 1000.0,
        ..movement()
    });
    harness.drain_at(12.0);
    assert_eq!(harness.session().last_state, None);

    harness.teleport_to(standing_in(1000));
    harness.drain_at(13.0);
    harness.broadcast(emote(false));
    harness.drain_at(14.0);
    let sent = harness.sent();
    assert!(sent.is_empty(), "{sent:?}");
}

impl Harness {
    /// The player stands at `position` (Bevy world space).
    fn stand_at(&mut self, position: Vec3) {
        let user = self.user;
        self.world
            .entity_mut(user)
            .insert(GlobalTransform::from_translation(position));
    }

    /// The owed teleport is checked at `now`, and what is due drained.
    fn reenter_at(&mut self, now: f64) {
        self.world
            .run_system_once(pulse_teleport_on_grid_reentry)
            .unwrap();
        self.drain_at(now);
    }
}

/// The edge parcel nearest `standing_in(x)` (DCL convention, z = 0).
fn edge_index(x: i32) -> i32 {
    PulseParcelGrid::default()
        .encode_clamped(standing_in(x))
        .unwrap()
        .0
}

/// A realm change outside the grid is never owed: the server would keep the avatar frozen in the
/// realm left. It goes at once from the nearest edge, and re-entry snaps to the real position.
#[test]
fn a_realm_change_outside_the_grid_goes_from_the_edge() {
    let mut harness = Harness::established(10.0);
    harness.sent();

    harness.world.insert_resource(realm("away"));
    harness.teleport_to(standing_in(1000));
    harness.drain_at(11.0);

    let sent = harness.sent();
    let [(_, pulse::client_message::Message::Teleport(teleport))] = sent.as_slice() else {
        panic!("{sent:?}")
    };
    assert_eq!(teleport.realm, "away");
    assert_eq!(teleport.parcel_index, edge_index(1000));
    assert!(harness.session().teleport_owed);

    harness.stand_at(standing_in(3));
    harness.reenter_at(12.0);
    assert_eq!(teleported_parcels(&harness.sent()), [parcel_index(3)]);
    assert!(!harness.session().teleport_owed);
}

/// A realm change can drop a queued edge teleport, so no realm counts as placed until one goes.
#[test]
fn a_realm_change_forgets_the_placed_realm() {
    let mut harness = Harness::established(10.0);
    harness.session_mut().placed_realm = Some(HOME.to_owned());
    harness.leave_world();

    harness.world.insert_resource(realm("away"));
    harness.follow_realm();

    assert_eq!(harness.session().placed_realm, None);
}

/// Behind the loading screen the position is provisional: an owed teleport waits for the player to
/// be placed.
#[test]
fn an_owed_teleport_waits_out_the_loading_screen() {
    let mut harness = Harness::established(10.0);
    harness.sent();
    harness.teleport_to(standing_in(1000));
    harness.drain_at(11.0);
    assert!(harness.sent().is_empty());

    harness.stand_at(standing_in(3));
    harness.leave_world();
    harness.reenter_at(12.0);
    assert!(harness.sent().is_empty());
    assert!(harness.session().teleport_owed);

    harness.enter_world();
    harness.reenter_at(13.0);
    assert_eq!(teleported_parcels(&harness.sent()), [parcel_index(3)]);
}

/// A teleport owed when the connection drops is still owed on the next one, whose handshake has no
/// pose to carry from outside the grid: acceptance places the player at the edge, and re-entry
/// where they are. A handshake that does carry a pose settles it.
#[test]
fn an_owed_teleport_survives_a_reconnect() {
    let mut harness = Harness::idle();
    harness.stand_at(standing_in(1000));
    harness.session_mut().teleport_owed = true;
    harness.session_mut().placed_realm = Some(HOME.to_owned());

    let handshake = harness.signed_handshake(4.5);
    assert_eq!(handshake.initial_state, None);
    harness.receive(handshake_response(true));
    harness.pump_at(5.0);
    let sent = harness.sent();
    assert_eq!(teleported_parcels(&sent), [edge_index(1000)]);
    assert!(harness.session().teleport_owed);

    harness.stand_at(standing_in(3));
    harness.reenter_at(6.0);
    harness.reenter_at(7.0);
    assert_eq!(teleported_parcels(&harness.sent()), [parcel_index(3)]);

    // Owed again, but the next handshake carries a pose: nothing more to send on re-entry.
    let mut harness = Harness::idle();
    harness.session_mut().teleport_owed = true;
    harness.session_mut().last_state = Some(pose());
    let handshake = harness.signed_handshake(4.5);
    assert!(handshake.initial_state.is_some());
    assert!(!harness.session().teleport_owed);
}

/// A teleport skipped outside the grid goes once the player is back inside, from where they are
/// then and in the realm current then, and only once.
#[test]
fn a_teleport_skipped_outside_the_grid_goes_on_reentry() {
    let mut harness = Harness::established(10.0);
    harness.sent();

    harness.teleport_to(standing_in(1000));
    harness.drain_at(11.0);
    assert!(harness.sent().is_empty());
    assert!(harness.session().teleport_owed);

    // Still outside: nothing yet.
    let user = harness.user;
    harness
        .world
        .entity_mut(user)
        .insert(GlobalTransform::from_translation(standing_in(1000)));
    harness
        .world
        .run_system_once(pulse_teleport_on_grid_reentry)
        .unwrap();
    harness.drain_at(12.0);
    assert!(harness.sent().is_empty());

    harness.world.insert_resource(realm("away"));
    harness
        .world
        .entity_mut(user)
        .insert(GlobalTransform::from_translation(standing_in(3)));
    for now in [13.0, 14.0] {
        harness
            .world
            .run_system_once(pulse_teleport_on_grid_reentry)
            .unwrap();
        harness.drain_at(now);
    }

    let sent = harness.sent();
    assert_eq!(teleported_parcels(&sent), [parcel_index(3)]);
    let [(_, pulse::client_message::Message::Teleport(teleport))] = sent.as_slice() else {
        panic!("{sent:?}")
    };
    assert_eq!(teleport.realm, "away");
    assert!(!harness.session().teleport_owed);
}

/// An emote the bucket allows leaves in its place in the queue. A start carries the pose it was
/// made in, so behind a newer movement it would step the avatar back.
#[test]
fn an_emote_queued_before_a_movement_leaves_before_it() {
    let mut harness = Harness::player(Connection::Established);
    // The player has moved before, so the emote has a pose to start from.
    harness.session_mut().last_state = Some(pose());

    harness.broadcast(emote(false));
    harness.broadcast(movement());
    harness.drain_at(10.0);

    let kinds: Vec<_> = harness.sent().iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, [FrameKind::Emote, FrameKind::Input]);
}

/// The whole way: a player that has sent a pose and an emote connects, and its handshake says where
/// it is and what it plays; the server accepts that as placing it in the realm.
#[test]
fn a_handshake_carries_the_players_state_and_the_acceptance_trusts_it() {
    let mut harness = Harness::idle();
    harness.session_mut().last_state = Some(pose());
    harness.session_mut().local_emote = Some(LocalEmote {
        urn: "wave".to_owned(),
        duration_ms: None,
        mask: Some(1),
        started_at: 2.0,
    });

    let handshake = harness.signed_handshake(4.5);
    assert_eq!(handshake.profile_version, 7);
    assert_eq!(
        handshake.initial_state,
        Some(pulse::PlayerInitialState {
            state: Some(pose()),
            realm: HOME.to_owned(),
            emote_id: Some("wave".to_owned()),
            emote_start_offset_ms: Some(2500),
            emote_mask: Some(1),
            ..default()
        })
    );

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);
    assert_eq!(harness.sent(), [profile_announcement(7)]);
}

/// Connecting behind the loading screen: the handshake carries nothing, and the realm the
/// connection before it carried is no reason to skip the teleport once the player is placed.
#[test]
fn a_handshake_out_of_world_carries_nothing_and_the_acceptance_teleports() {
    let mut harness = Harness::idle();
    harness.session_mut().last_state = Some(pose());
    harness.session_mut().initial_realm = Some(HOME.to_owned());
    harness.leave_world();

    let handshake = harness.signed_handshake(4.5);
    assert_eq!(handshake.initial_state, None);

    harness.enter_world();
    harness.receive(handshake_response(true));
    harness.pump_at(5.0);
    let sent = harness.sent();
    let [(FrameKind::Teleport, _), announcement] = sent.as_slice() else {
        panic!("{sent:?}")
    };
    assert_eq!(*announcement, profile_announcement(7));
}

/// A teleport the player makes while the handshake is in flight is held, not lost: nothing goes
/// before the connection is accepted, and then it goes ahead of the profile announcement.
#[test]
fn a_teleport_made_while_the_handshake_is_in_flight_goes_out_on_acceptance() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    // The handshake carried this realm, so acceptance sends no teleport of its own.
    harness.session_mut().initial_realm = Some(HOME.to_owned());
    harness.profile(7);

    harness.teleport_to(standing_in(3));
    harness.drain_at(2.0);
    assert!(harness.sent().is_empty());

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    let sent = harness.sent();
    let [(FrameKind::Teleport, pulse::client_message::Message::Teleport(teleport)), announcement] =
        sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    assert_eq!(teleport.realm, HOME);
    assert_eq!(teleport.parcel_index, parcel_index(3));
    assert_eq!(*announcement, profile_announcement(7));
}

/// The handshake's initial state is built when signing starts, from the pose the player has
/// broadcast by then. A teleport made before that is not held for the acceptance: let out after
/// it, it would put the player back where it was.
#[test]
fn a_teleport_made_before_signing_starts_is_not_sent_on_acceptance() {
    for state in [Connection::Connecting, Connection::Idle] {
        let label = format!("{state:?}");
        let mut harness = Harness::idle();
        harness.session_mut().state = state;
        harness.session_mut().last_state = Some(pose());

        harness.teleport_to(standing_in(3));
        harness.report(PulseStatus::Connected);
        let initial = harness.signed_handshake(4.5).initial_state;
        assert_eq!(initial.map(|initial| initial.realm).as_deref(), Some(HOME));

        harness.receive(handshake_response(true));
        harness.pump_at(5.0);
        assert_eq!(harness.sent(), [profile_announcement(7)], "{label}");
    }
}

/// A teleport held for the acceptance names the realm it was made in, so a realm change drops it.
/// Out of world at the acceptance, nothing is sent then: the player's placement in the new realm
/// announces it.
#[test]
fn a_realm_change_drops_the_teleport_held_for_the_acceptance() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 15.0 });
    harness.session_mut().initial_realm = Some(HOME.to_owned());
    harness.profile(7);
    harness.teleport_to(standing_in(3));

    harness.world.insert_resource(realm("away"));
    harness.follow_realm();
    harness.leave_world();
    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    assert_eq!(harness.sent(), [profile_announcement(7)]);
}

/// The handshake carries the loop playing when it was signed, and the server plays it from the
/// acceptance on. A stop made while the handshake is in flight goes out after the acceptance, or
/// every observer would see the loop until the player emoted again.
#[test]
fn an_emote_stopped_while_the_handshake_is_in_flight_stops_on_acceptance() {
    let mut harness = Harness::idle();
    harness.session_mut().last_state = Some(pose());
    harness.session_mut().local_emote = Some(LocalEmote {
        urn: "wave".to_owned(),
        duration_ms: None,
        mask: Some(1),
        started_at: 2.0,
    });

    let initial = harness.signed_handshake(4.5).initial_state.unwrap();
    assert_eq!(initial.emote_id.as_deref(), Some("wave"));
    assert_eq!(initial.emote_duration_ms, None);

    harness.broadcast(emote(true));
    harness.drain_at(4.6);
    assert!(harness.sent().is_empty());

    harness.receive(handshake_response(true));
    harness.pump_at(5.0);

    let sent = harness.sent();
    let [(FrameKind::Emote, pulse::client_message::Message::EmoteStop(_)), announcement] =
        sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    assert_eq!(*announcement, profile_announcement(7));
}

/// A scene that repositions the player every frame would empty the servers' bucket in under a
/// second, and an overrun ends the session. Of twenty teleports in an instant only a burst goes
/// out; the one after it goes as a token returns, and it is the latest.
#[test]
fn a_burst_of_teleports_is_paced_and_ends_at_the_last_one() {
    let mut harness = Harness::player(Connection::Established);

    for x in 0..20 {
        harness.teleport_to(standing_in(x));
        harness.drain_at(10.0);
    }
    assert_eq!(
        teleported_parcels(&harness.sent()),
        (0..8).map(parcel_index).collect::<Vec<_>>()
    );

    harness.drain_at(10.11);
    assert_eq!(teleported_parcels(&harness.sent()), [parcel_index(19)]);
}

/// Emotes ride the servers' bucket with the teleports: with it empty, an emote waits for a token,
/// and the latest command is the one that goes.
#[test]
fn an_emote_waits_while_the_bucket_is_empty() {
    let mut harness = Harness::player(Connection::Established);
    harness.broadcast(movement());
    for x in 0..8 {
        harness.teleport_to(standing_in(x));
        harness.drain_at(10.0);
    }
    // The pose and the eight teleports are not what is looked at here.
    harness.sent();

    harness.broadcast(emote(false));
    harness.drain_at(10.0);
    assert!(harness.sent().is_empty());

    // Stopped before it has gone out, the stop takes the start's place.
    harness.broadcast(emote(true));
    harness.drain_at(10.05);
    assert!(harness.sent().is_empty());

    harness.drain_at(10.11);
    let sent = harness.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [(
                FrameKind::Emote,
                pulse::client_message::Message::EmoteStop(_)
            )]
        ),
        "{sent:?}"
    );
}

/// `follow_realm` knows no time, so a realm change only offers its teleport; the frame's drain
/// lets it out.
#[test]
fn a_realm_change_while_connected_teleports_with_the_drain() {
    let mut harness = Harness::player(Connection::Established);
    harness.world.insert_resource(realm("away"));

    harness.follow_realm();
    assert!(harness.sent().is_empty());
    // A teleport the driver holds back names the realm left.
    assert_eq!(harness.withdrawals, 1);

    harness.drain_at(5.0);
    let sent = harness.sent();
    let [(FrameKind::Teleport, pulse::client_message::Message::Teleport(teleport))] =
        sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    assert_eq!(teleport.realm, "away");
}

fn begin_resync_gap(session: &mut PulseSession, now: Instant) -> pulse::ResyncRequest {
    session.decoder.handle_at(
        pulse::ServerMessage {
            message: Some(joined(42, W1)),
        },
        now,
    );
    let events = session.decoder.handle_at(
        pulse::ServerMessage {
            message: Some(pulse::server_message::Message::PlayerStateDelta(
                pulse::PlayerStateDeltaTier0 {
                    subject_id: 42,
                    baseline_seq: 1,
                    new_seq: 2,
                    ..default()
                },
            )),
        },
        now,
    );
    let [PulseEvent::Resync(request)] = events.as_slice() else {
        panic!("{events:?}");
    };
    request.clone()
}

#[test]
fn partial_queue_admission_rotates_retries_while_an_admitted_subject_never_answers() {
    let (mut session, _) = session_with_link(PulseRole::Listener(ListenerRole::default()));
    let (link, mut driver) = transport::pulse_channels(1);
    session.link = Some(link);
    session.state = Connection::Established;
    let start = Instant::now();
    // Each subject gets its own wallet and outstanding gap.
    for id in 42..45 {
        let wallet = format!("0x{id:040x}");
        session.decoder.handle_at(
            pulse::ServerMessage {
                message: Some(joined(id, &wallet)),
            },
            start,
        );
        let events = session.decoder.handle_at(
            pulse::ServerMessage {
                message: Some(pulse::server_message::Message::PlayerStateDelta(
                    pulse::PlayerStateDeltaTier0 {
                        subject_id: id,
                        baseline_seq: 1,
                        new_seq: 2,
                        ..default()
                    },
                )),
            },
            start,
        );
        for event in events {
            if let PulseEvent::Resync(request) = event {
                send_resync(
                    session.link.as_mut(),
                    &mut session.resyncs,
                    &mut session.decoder,
                    request,
                    0.0,
                );
            }
        }
    }
    driver.outbound.try_recv().unwrap(); // Only subject 42 fit initially.
    let mut admitted = Vec::new();
    for seconds in [1, 3, 7, 12, 17, 22] {
        let now = start + Duration::from_secs(seconds);
        retry_resyncs(&mut session, now, 0.0);
        let frame = driver.outbound.try_recv().unwrap();
        let Some(pulse::client_message::Message::Resync(request)) =
            pulse::ClientMessage::decode(frame.bytes.as_slice())
                .unwrap()
                .message
        else {
            panic!("expected a resync")
        };
        admitted.push(request.subject_id);
        // Subject 42 never responds. Others recover and leave the retry set.
        if request.subject_id != 42 {
            session.decoder.handle_at(
                pulse::ServerMessage {
                    message: Some(pulse::server_message::Message::PlayerStateFull(
                        pulse::PlayerStateFull {
                            subject_id: request.subject_id,
                            sequence: 2,
                            server_tick: 2000,
                            state: Some(pose()),
                        },
                    )),
                },
                now,
            );
        }
        retry_resyncs(&mut session, now, 0.0);
        assert!(driver.outbound.try_recv().is_err());
    }
    assert_eq!(&admitted[..3], &[42, 43, 44]);
    assert_eq!(session.decoder.pending_resync.len(), 1);
    assert!(session.decoder.pending_resync.contains_key(&42));
    assert_eq!(session.resyncs[0], (0, 7));
}

#[test]
fn a_full_send_queue_recovers_through_the_pump_without_inbound_or_game_time_progress() {
    let mut harness = Harness::player(Connection::Established);
    let (link, driver) = transport::pulse_channels(1);
    harness.session_mut().link = Some(link);
    harness.driver = driver;
    let start = Instant::now();
    {
        let mut session = harness.session_mut();
        let request = begin_resync_gap(&mut session, start);
        assert!(session.link.as_mut().unwrap().send(PulseFrame {
            bytes: Vec::new(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        }));
        let session = &mut *session;
        assert!(!send_resync(
            session.link.as_mut(),
            &mut session.resyncs,
            &mut session.decoder,
            request,
            0.0
        ));
        assert_eq!(
            session.resyncs.iter().map(|(_, count)| count).sum::<u32>(),
            0
        );
    }
    harness.driver.outbound.try_recv().unwrap();

    // Make the request due without relying on an Instant before the clock's origin.
    harness
        .session_mut()
        .decoder
        .pending_resync
        .get_mut(&42)
        .unwrap()
        .retry_at = start;
    // The real pump has no inbound packet and its game clock remains at zero.
    harness.pump_at(0.0);
    let frame = harness.driver.outbound.try_recv().unwrap();
    assert_eq!(frame.reliability, PulseReliability::Reliable);
    assert_eq!(frame.kind, FrameKind::Control);
    assert!(matches!(
        pulse::ClientMessage::decode(frame.bytes.as_slice())
            .unwrap()
            .message,
        Some(pulse::client_message::Message::Resync(
            pulse::ResyncRequest {
                subject_id: 42,
                known_seq: 0,
            }
        ))
    ));
    assert_eq!(harness.session().resyncs[0], (0, 1));

    harness.receive(pulse::server_message::Message::PlayerStateFull(
        pulse::PlayerStateFull {
            subject_id: 42,
            sequence: 2,
            server_tick: 2000,
            state: Some(pose()),
        },
    ));
    harness.pump_at(0.0);
    assert!(harness.session().decoder.pending_resync.is_empty());
    retry_resyncs(
        &mut harness.session_mut(),
        Instant::now() + Duration::from_secs(60),
        0.0,
    );
    assert!(harness.sent().is_empty());
    assert_eq!(harness.session().resyncs[0], (0, 1));
}

#[test]
fn an_unanswered_resync_retries_over_the_link_only_when_due() {
    let (mut session, mut driver) = session_with_link(PulseRole::Listener(ListenerRole::default()));
    session.state = Connection::Established;
    let start = Instant::now();
    let request = begin_resync_gap(&mut session, start);
    assert!(send_resync(
        session.link.as_mut(),
        &mut session.resyncs,
        &mut session.decoder,
        request,
        0.0
    ));
    driver.outbound.try_recv().unwrap();
    retry_resyncs(&mut session, start + Duration::from_millis(999), 0.0);
    assert!(driver.outbound.try_recv().is_err());
    retry_resyncs(&mut session, start + Duration::from_secs(1), 0.0);
    let frame = driver.outbound.try_recv().unwrap();
    assert!(matches!(
        pulse::ClientMessage::decode(frame.bytes.as_slice())
            .unwrap()
            .message,
        Some(pulse::client_message::Message::Resync(
            pulse::ResyncRequest {
                subject_id: 42,
                known_seq: 0,
            }
        ))
    ));
    retry_resyncs(&mut session, start + Duration::from_secs(1), 0.0);
    assert!(driver.outbound.try_recv().is_err());
    assert_eq!(session.resyncs[0], (0, 2));
}

#[test]
fn retry_polling_waits_for_an_established_connection_and_a_link() {
    let (mut session, mut driver) = session_with_link(PulseRole::Listener(ListenerRole::default()));
    let start = Instant::now();
    begin_resync_gap(&mut session, start);
    let due = start + Duration::from_secs(1);
    for state in [
        Connection::Connecting,
        Connection::Idle,
        Connection::AwaitingResponse { timeout_at: 10.0 },
        Connection::Dead,
    ] {
        session.state = state;
        retry_resyncs(&mut session, due, 0.0);
        assert!(driver.outbound.try_recv().is_err());
    }
    session.state = Connection::Established;
    let link = session.link.take();
    retry_resyncs(&mut session, due, 0.0);
    session.link = link;
    retry_resyncs(&mut session, due, 0.0);
    assert!(driver.outbound.try_recv().is_ok());
    assert_eq!(session.resyncs[0], (0, 1));
}

fn granted(expires_in_secs: i64) -> pulse::SceneListenerGrant {
    let expiration = chrono::Utc::now() + chrono::TimeDelta::try_seconds(expires_in_secs).unwrap();
    pulse::SceneListenerGrant {
        payload: format!(
            "Decentraland scene listener grant\nVersion: 1\nRealm: home\nSceneId: scene\nSession: 0x0000000000000000000000000000000000000001\nRects: 0,0,0,0\nExpiration: {}",
            expiration.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
        ),
        signature: "0x00".to_owned(),
    }
}

/// A refused grant ends that grant, not the listener: it is discarded, a new one is asked for,
/// and the session waits in `Down` for it instead of stopping for good.
#[test]
fn a_refused_grant_waits_for_a_new_one() {
    use crate::pulse::grant::{GrantEvent, PulseListenerGrants};
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", granted(3600));
    harness.world.insert_resource(grants);
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(3600)));

    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::SceneListenerGrantRejected,
    ));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Down { .. }));
    let mut grants = harness.world.resource_mut::<PulseListenerGrants>();
    assert!(!grants.has("scene"));
    assert_eq!(
        grants.drain_events(),
        [
            GrantEvent::Rejected("scene".to_owned()),
            GrantEvent::Request("scene".to_owned())
        ]
    );
}

/// A listener that needs no grant treats a refusal as terminal, like any other.
#[test]
fn a_refusal_without_a_required_grant_is_terminal() {
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::SceneListenerGrantRejected,
    ));
    harness.pump_at(2.0);
    assert!(matches!(harness.session().state, Connection::Dead));
}

/// A required grant gates the dial: with none, a listener with something to observe stays down.
#[test]
fn a_required_listener_does_not_dial_without_a_grant() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut wallet = Wallet::default();
    wallet.finalize_as_guest();
    harness.world.insert_resource(wallet);
    harness
        .world
        .insert_resource(PulseListenerGrants::required());
    {
        let mut session = harness.session_mut();
        session.link = None;
        session.state = Connection::Down { respawn_at: 0.0 };
    }
    harness.pump_at(1.0);
    assert!(matches!(harness.session().state, Connection::Down { .. }));
    assert!(harness.session().link.is_none());
}

/// The listener handshake carries the listened scene's grant.
#[test]
fn the_listener_handshake_carries_the_grant() {
    use crate::pulse::grant::PulseListenerGrants;
    IoTaskPool::get_or_init(TaskPool::default);
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut wallet = Wallet::default();
    wallet.finalize_as_guest();
    harness.world.insert_resource(wallet);
    let grant = granted(3600);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", grant.clone());
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Idle;

    let deadline = Instant::now() + Duration::from_secs(30);
    harness.pump_at(1.0);
    while matches!(harness.session().state, Connection::Signing(_)) {
        assert!(Instant::now() < deadline, "the handshake was never sent");
        std::thread::sleep(Duration::from_millis(1));
        harness.pump_at(1.0);
    }
    assert_eq!(
        harness.session().grant_carried,
        Some(("scene".to_owned(), grant.clone()))
    );
    let frame = harness.driver.outbound.try_recv().unwrap();
    let message = pulse::ClientMessage::decode(frame.bytes.as_slice()).unwrap();
    let Some(pulse::client_message::Message::SceneListenerHandshake(handshake)) = message.message
    else {
        panic!("a listener sends a listener handshake");
    };
    assert_eq!(handshake.grant, Some(grant));
}

/// Without `--require-pulse-grant` the listener behaves as before: a stored grant is not sent.
#[test]
fn an_optional_grant_is_not_sent() {
    use crate::pulse::grant::PulseListenerGrants;
    IoTaskPool::get_or_init(TaskPool::default);
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut wallet = Wallet::default();
    wallet.finalize_as_guest();
    harness.world.insert_resource(wallet);
    let mut grants = PulseListenerGrants::default();
    grants.set("scene", granted(3600));
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Idle;

    let handshake = signed_listener_handshake(&mut harness, 1.0);
    assert_eq!(handshake.grant, None);
    assert_eq!(harness.session().grant_carried, None);
}

/// A required listener never stops for good on reason 20, even with no grant in the handshake.
#[test]
fn a_required_listener_refused_without_a_grant_waits() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    harness
        .world
        .insert_resource(PulseListenerGrants::required());
    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::SceneListenerGrantRejected,
    ));
    harness.pump_at(2.0);
    assert!(matches!(harness.session().state, Connection::Down { .. }));
}

/// A renewal that landed while the refused handshake was in flight is kept for the next dial.
#[test]
fn a_renewal_in_flight_survives_the_refusal() {
    use crate::pulse::grant::{GrantEvent, PulseListenerGrants};
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    let mut renewal = granted(3600);
    renewal.signature = "0x01".to_owned();
    grants.set("scene", renewal.clone());
    harness.world.insert_resource(grants);
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(3600)));

    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::SceneListenerGrantRejected,
    ));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Down { .. }));
    let mut grants = harness.world.resource_mut::<PulseListenerGrants>();
    assert_eq!(grants.listened(), Some(("scene", &renewal)));
    assert_eq!(
        grants.drain_events(),
        [GrantEvent::Rejected("scene".to_owned())]
    );
}

/// The scene is removed while the link comes up: no handshake is signed without a grant, and the
/// session waits in `Down` instead.
#[test]
fn a_grant_removed_while_connecting_closes_to_down() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut wallet = Wallet::default();
    wallet.finalize_as_guest();
    harness.world.insert_resource(wallet);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", granted(3600));
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Connecting;
    harness.session_mut().accepted = false;

    harness
        .world
        .resource_mut::<PulseListenerGrants>()
        .remove("scene");
    harness.report(PulseStatus::Connected);
    harness.pump_at(1.0);

    assert!(matches!(harness.session().state, Connection::Down { .. }));
    assert!(harness.session().link.is_none());
    assert!(
        harness.driver.outbound.try_recv().is_err(),
        "nothing was signed"
    );
}

/// An established listener asks for its next grant once the carried one is near expiry.
#[test]
fn an_established_listener_renews_its_grant_ahead_of_expiry() {
    use crate::pulse::grant::{GrantEvent, PulseListenerGrants};
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", granted(60));
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Established;
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(60)));

    harness.pump_at(1.0);
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Established));
    assert_eq!(
        harness
            .world
            .resource_mut::<PulseListenerGrants>()
            .drain_events(),
        [GrantEvent::Request("scene".to_owned())],
        "asked once, throttled"
    );
}

/// A grant far from expiry asks for nothing while the session lives.
#[test]
fn an_established_listener_with_a_fresh_grant_asks_nothing() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", granted(3600));
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Established;
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(3600)));

    harness.pump_at(1.0);

    assert!(matches!(harness.session().state, Connection::Established));
    assert!(!harness.world.resource::<PulseListenerGrants>().has_events());
}

/// The renewed grant replaces the carried one before Pulse ends the session at expiry.
#[test]
fn a_renewed_grant_moves_the_listener_over_before_expiry() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    let mut renewal = granted(3600);
    renewal.signature = "0x01".to_owned();
    grants.set("scene", renewal);
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Established;
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(60)));

    harness.pump_at(5.0);

    assert!(matches!(
        harness.session().state,
        Connection::Down { respawn_at } if respawn_at <= 5.0
    ));
    assert_eq!(harness.session().grant_carried, None);
    assert!(!harness.world.resource::<PulseListenerGrants>().has_events());
}

/// A grant that does not outlast the carried one by the renewal window (re-sent, shorter, or a
/// few minutes longer) is no reason to reconnect.
#[test]
fn a_grant_that_adds_less_than_the_renewal_window_keeps_the_session() {
    use crate::pulse::grant::PulseListenerGrants;
    for expires_in_secs in [1800, 600, 1920] {
        let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
        let mut grants = PulseListenerGrants::required();
        let mut resent = granted(expires_in_secs);
        resent.signature = "0x01".to_owned();
        grants.set("scene", resent);
        harness.world.insert_resource(grants);
        harness.session_mut().state = Connection::Established;
        let carried = ("scene".to_owned(), granted(1800));
        harness.session_mut().grant_carried = Some(carried.clone());

        harness.pump_at(5.0);

        assert!(matches!(harness.session().state, Connection::Established));
        assert!(harness.session().link.is_some());
        assert_eq!(harness.session().grant_carried, Some(carried));
    }
}

/// A listener with `W1` in parcel 0 and `W2` in parcel 5 that closed its session at 6 s to renew.
fn renewing_listener() -> (
    Harness,
    [(Entity, mpsc::UnboundedReceiver<NetworkUpdate>); 2],
) {
    renewing_listener_after(None)
}

/// `renewing_listener`, with `last` the last thing its first session heard.
fn renewing_listener_after(
    last: Option<pulse::server_message::Message>,
) -> (
    Harness,
    [(Entity, mpsc::UnboundedReceiver<NetworkUpdate>); 2],
) {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, scenes) = Harness::listener([IVec2::new(0, 0), IVec2::new(5, 0)]);
    harness.receive(joined_at(1, W1, parcel_index(0)));
    harness.receive(joined_at(2, W2, parcel_index(5)));
    if let Some(last) = last {
        harness.receive(last);
    }
    harness.pump_at(5.0);

    let mut grants = PulseListenerGrants::required();
    let mut renewal = granted(3600);
    renewal.signature = "0x01".to_owned();
    grants.set("scene", renewal);
    harness.world.insert_resource(grants);
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(60)));
    harness.pump_at(6.0);
    assert!(harness.session().link.is_none());
    (harness, scenes)
}

/// The renewed session of `renewing_listener` is accepted at `now`.
fn accept_renewed(harness: &mut Harness, now: f64) {
    harness.redial(Connection::AwaitingResponse {
        timeout_at: now + HANDSHAKE_RESPONSE_TIMEOUT_SECS,
    });
    let mut renewal = granted(3600);
    renewal.signature = "0x01".to_owned();
    harness.session_mut().grant_carried = Some(("scene".to_owned(), renewal));
    harness.receive(handshake_response(true));
}

/// A peer the renewed session names never leaves; one it does not name leaves after 5 s.
#[test]
fn a_renewal_keeps_the_peers_the_new_session_names() {
    let (mut harness, [(_, mut first_updates), (second, mut second_updates)]) = renewing_listener();
    assert!(departures(&mut first_updates).is_empty());
    assert!(departures(&mut second_updates).is_empty());

    accept_renewed(&mut harness, 7.0);
    harness.receive(joined_at(9, W1, parcel_index(0)));
    harness.pump_at(7.0);
    assert!(matches!(harness.session().state, Connection::Established));
    harness.pump_at(11.5);
    assert!(
        departures(&mut second_updates).is_empty(),
        "still within its time"
    );

    harness.pump_at(12.5);
    assert!(departures(&mut first_updates).is_empty());
    assert_eq!(departures(&mut second_updates), [(second, address(W2))]);
}

/// A peer that crossed into another hosted scene during the renewal leaves the one it was in.
#[test]
fn a_renewal_rehomes_a_peer_that_moved_meanwhile() {
    let (mut harness, [(first, mut first_updates), (_, mut second_updates)]) = renewing_listener();

    accept_renewed(&mut harness, 7.0);
    harness.receive(joined_at(9, W1, parcel_index(5)));
    harness.receive(joined_at(8, W2, parcel_index(5)));
    harness.pump_at(7.0);
    harness.pump_at(20.0);

    assert_eq!(departures(&mut first_updates), [(first, address(W1))]);
    assert!(departures(&mut second_updates).is_empty());
}

/// A renewed session that fails to come up is a drop like any other: the held peers leave.
#[test]
fn a_renewal_that_fails_reports_the_held_peers_as_left() {
    let (mut harness, [(first, mut first_updates), (second, mut second_updates)]) =
        renewing_listener();

    harness.redial(Connection::Connecting);
    harness.report(PulseStatus::Disconnected(PulseDisconnect::None));
    harness.pump_at(7.0);

    assert_eq!(departures(&mut first_updates), [(first, address(W1))]);
    assert_eq!(departures(&mut second_updates), [(second, address(W2))]);
}

/// A renewal that never dials again does not hold its peers for ever.
#[test]
fn a_renewal_that_never_redials_lets_its_peers_go() {
    let (mut harness, [(first, mut first_updates), (second, mut second_updates)]) =
        renewing_listener();

    harness.pump_at(20.5);
    assert!(departures(&mut first_updates).is_empty());
    assert!(departures(&mut second_updates).is_empty());

    harness.pump_at(21.5);
    assert_eq!(departures(&mut first_updates), [(first, address(W1))]);
    assert_eq!(departures(&mut second_updates), [(second, address(W2))]);
}

/// A stop can be missed between the sessions, so a held peer that was emoting is told to stop.
#[test]
fn a_renewal_stops_the_emote_a_held_peer_was_playing() {
    let (mut harness, [(_, mut first_updates), (_, mut second_updates)]) =
        renewing_listener_after(Some(pulse::server_message::Message::EmoteStarted(
            pulse::EmoteStarted {
                subject_id: 1,
                sequence: 1,
                server_tick: 1,
                emote_id: "wave".to_owned(),
                player_state: Some(pulse::PlayerState {
                    parcel_index: parcel_index(0),
                    ..default()
                }),
                mask: None,
            },
        )));
    let stops = |updates: &mut mpsc::UnboundedReceiver<NetworkUpdate>| {
        std::iter::from_fn(|| updates.try_recv().ok())
            .filter(|update| {
                matches!(
                    update,
                    NetworkUpdate::Player(player)
                        if matches!(player.message, PlayerMessage::EmoteStop { .. })
                )
            })
            .count()
    };
    assert_eq!(stops(&mut first_updates), 0);
    assert_eq!(stops(&mut second_updates), 0);

    accept_renewed(&mut harness, 7.0);
    harness.receive(joined_at(9, W1, parcel_index(0)));
    harness.receive(joined_at(8, W2, parcel_index(5)));
    harness.pump_at(7.0);

    assert_eq!(stops(&mut first_updates), 1);
    assert_eq!(stops(&mut second_updates), 0);
}

/// Pulse ends a session whose grant ran out with `AuthFailed`: the listener redials.
#[test]
fn a_session_ended_at_grant_expiry_is_redialled() {
    use crate::pulse::grant::PulseListenerGrants;
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut grants = PulseListenerGrants::required();
    grants.set("scene", granted(-60));
    harness.world.insert_resource(grants);
    harness.session_mut().state = Connection::Established;
    harness.session_mut().accepted = true;
    harness.session_mut().grant_carried = Some(("scene".to_owned(), granted(-60)));

    harness.report(PulseStatus::Disconnected(PulseDisconnect::AuthFailed));
    harness.pump_at(2.0);

    assert!(matches!(harness.session().state, Connection::Down { .. }));
}

/// What a listener asks in the handshake it signs at `now`, pumping until it is sent.
fn signed_listener_handshake(
    harness: &mut Harness,
    now: f64,
) -> pulse::SceneListenerHandshakeRequest {
    let deadline = Instant::now() + Duration::from_secs(30);
    harness.pump_at(now);
    while !matches!(harness.session().state, Connection::AwaitingResponse { .. }) {
        assert!(
            matches!(harness.session().state, Connection::Signing(_)),
            "the handshake was not sent: the connection is {:?}",
            harness.session().state
        );
        assert!(Instant::now() < deadline, "the handshake was never sent");
        std::thread::sleep(Duration::from_millis(1));
        harness.pump_at(now);
    }
    let sent = harness.sent();
    let [(FrameKind::Control, pulse::client_message::Message::SceneListenerHandshake(handshake))] =
        sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    handshake.clone()
}

/// The AoI of one rect from `min` to `max` in `HOME`.
fn home_aoi(min: IVec2, max: IVec2) -> Vec<pulse::SceneListenerAoi> {
    vec![pulse::SceneListenerAoi {
        realm: HOME.to_owned(),
        parcel_rects: vec![parcel_rect(min, max)],
    }]
}

/// A listener retries a rejected announcement, and the next handshake carries the current AoI.
#[test]
fn a_listener_rejected_for_its_announcement_retries_with_the_current_aoi() {
    for reason in [
        PulseDisconnect::InvalidHandshakeField,
        PulseDisconnect::PacketCorrupted,
    ] {
        let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
        harness.session_mut().state = Connection::AwaitingResponse { timeout_at: 100.0 };
        harness.session_mut().accepted = false;

        harness.report(PulseStatus::Disconnected(reason));
        harness.pump_at(5.0);
        assert_eq!(respawn_at(harness.session()), Some(15.0), "{reason:?}");

        let smaller = home_aoi(IVec2::ZERO, IVec2::new(1, 0));
        set_listener_aoi(&mut harness.session_mut(), smaller.clone());
        IoTaskPool::get_or_init(TaskPool::default);
        let mut wallet = Wallet::default();
        wallet.finalize_as_guest();
        harness.world.insert_resource(wallet);
        harness.redial(Connection::Idle);

        assert_eq!(signed_listener_handshake(&mut harness, 15.0).aoi, smaller);
    }
}

/// An update the server rejects on an accepted connection is retried too.
#[test]
fn a_listener_rejected_for_an_update_retries() {
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);

    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::InvalidSceneListenerField,
    ));
    harness.pump_at(5.0);

    assert_eq!(respawn_at(harness.session()), Some(15.0));
}

/// A player's malformed message would only repeat: it stops.
#[test]
fn a_player_rejected_for_a_malformed_handshake_stops() {
    let mut harness = Harness::player(Connection::AwaitingResponse { timeout_at: 100.0 });

    harness.report(PulseStatus::Disconnected(
        PulseDisconnect::InvalidHandshakeField,
    ));
    harness.pump_at(5.0);

    assert!(matches!(harness.session().state, Connection::Dead));
}

/// Under a grant an L-shaped world scene is announced as its exact rects, which the grant
/// admits: its bounding box would take in the notch and be refused.
#[test]
fn a_granted_l_shaped_world_scene_is_announced_exactly() {
    use crate::pulse::grant::PulseListenerGrants;
    use bevy::ecs::system::RunSystemOnce;
    const WORLD: &str = "track.dcl.eth";
    IoTaskPool::get_or_init(TaskPool::default);
    let (mut harness, _scenes) = Harness::listener([IVec2::ZERO]);
    let mut wallet = Wallet::default();
    wallet.finalize_as_guest();
    harness.world.insert_resource(wallet);
    let mut grants = PulseListenerGrants::required();
    assert!(grants.set("scene", granted(3600)));
    harness.world.insert_resource(grants);

    let context = harness
        .world
        .spawn(GlobalCrdtState::new(Some("scene".to_owned())))
        .id();
    let mut definitions = Assets::<EntityDefinition>::default();
    definitions.add(EntityDefinition {
        id: "scene".to_owned(),
        pointers: ["0,0", "0,1", "1,0"].map(str::to_owned).to_vec(),
        ..default()
    });
    harness.world.insert_resource(definitions);
    harness
        .world
        .init_resource::<Events<AssetEvent<EntityDefinition>>>();
    harness.world.init_resource::<CurrentRealm>();
    harness
        .world
        .insert_resource(CrdtContexts(HashMap::from_iter([(
            "scene".to_owned(),
            context,
        )])));
    harness
        .world
        .insert_resource(SceneRealms(HashMap::from_iter([(
            "scene".to_owned(),
            WORLD.to_owned(),
        )])));
    harness.world.run_system_once(update_listener_aoi).unwrap();
    harness.session_mut().state = Connection::Idle;

    let handshake = signed_listener_handshake(&mut harness, 1.0);
    assert_eq!(handshake.grant, Some(granted_at_dial(&harness)));
    assert_eq!(
        handshake.aoi,
        [pulse::SceneListenerAoi {
            realm: WORLD.to_owned(),
            parcel_rects: vec![
                parcel_rect(IVec2::new(0, 0), IVec2::new(0, 1)),
                parcel_rect(IVec2::new(1, 0), IVec2::new(1, 0)),
            ],
        }]
    );
}

/// The grant the session carried into its handshake.
fn granted_at_dial(harness: &Harness) -> pulse::SceneListenerGrant {
    harness.session().grant_carried.clone().unwrap().1
}

#[test]
fn a_departure_reported_behind_more_than_a_thousand_updates_is_still_delivered() {
    let mut world = World::new();
    let (sink, mut updates) = mpsc::unbounded_channel();
    let transport = world.spawn(PulseSink(sink)).id();
    let peer = address(W1);
    world
        .run_system_once(move |sinks: Query<&PulseSink>| {
            for _ in 0..1500 {
                deliver(&sinks, transport, peer, PlayerMessage::Joined);
            }
            report_left(&sinks, transport, peer);
        })
        .unwrap();

    let queued = std::iter::from_fn(|| updates.try_recv().ok()).collect::<Vec<_>>();
    assert_eq!(queued.len(), 1501);
    assert!(matches!(
        queued.last(),
        Some(NetworkUpdate::PlayerLeft { transport_id, address })
            if *transport_id == transport && *address == peer
    ));
}

/// Raise `probes` at the sequence each wallet joined at and run [`send_silence_probes`] once.
fn raise_probes(harness: &mut Harness, probes: &[&str]) {
    harness.world.init_resource::<Events<SilenceProbe>>();
    harness.world.init_resource::<SilenceProbeBudget>();
    for wallet in probes {
        harness.world.send_event(SilenceProbe {
            address: address(wallet),
            seq: 0,
        });
    }
    harness.world.run_system_once(send_silence_probes).unwrap();
}

/// `wallet` joined as `subject_id`, read at `at`.
fn join_at(harness: &mut Harness, subject_id: u32, wallet: &str, at: Instant) {
    harness.session_mut().decoder.handle_at(
        pulse::ServerMessage {
            message: Some(joined(subject_id, wallet)),
        },
        at,
    );
}

/// The `n`th of the wallets [`many_joined`] joins.
fn nth_wallet(n: usize) -> String {
    format!("0x{:040x}", n + 1)
}

/// The probe of each wallet at the sequence it joined at.
fn probes_of(wallets: &[String]) -> Vec<SilenceProbe> {
    wallets
        .iter()
        .map(|wallet| SilenceProbe {
            address: address(wallet),
            seq: 0,
        })
        .collect()
}

/// The subjects the resync requests among `sent` ask for.
fn resynced(sent: &[Sent]) -> Vec<u32> {
    sent.iter()
        .map(|(kind, message)| match message {
            pulse::client_message::Message::Resync(request) if *kind == FrameKind::Control => {
                request.subject_id
            }
            other => panic!("{other:?}"),
        })
        .collect()
}

/// A silence probe goes out as one `Resync` from the sequence held, for a held wallet only, and
/// only on an established connection.
#[test]
fn a_silence_probe_sends_one_resync_from_the_sequence_held() {
    let mut harness = Harness::player(Connection::Established);
    join_at(
        &mut harness,
        42,
        W1,
        Instant::now() - Duration::from_secs(2),
    );
    raise_probes(&mut harness, &[W1, W2]);
    let sent = harness.sent();
    let [(FrameKind::Control, pulse::client_message::Message::Resync(request))] = sent.as_slice()
    else {
        panic!("{sent:?}")
    };
    assert_eq!(
        *request,
        pulse::ResyncRequest {
            subject_id: 42,
            known_seq: 0,
        }
    );
    // nothing is scheduled to ask again
    assert!(harness.session().decoder.pending_resync.is_empty());

    let mut harness = Harness::player(Connection::Down { respawn_at: 100.0 });
    join_at(
        &mut harness,
        42,
        W1,
        Instant::now() - Duration::from_secs(2),
    );
    raise_probes(&mut harness, &[W1]);
    assert!(harness.sent().is_empty());
}

/// The whole probes `budget` holds at `now`.
fn probe_tokens(budget: &SilenceProbeBudget, now: f64) -> usize {
    let mut bucket = budget.0;
    (0..).take_while(|_| bucket.try_spend(now)).count()
}

/// A probe the link refuses leaves no trace: the decoder and the budget count it only once sent,
/// so the same silence goes on the next try.
#[test]
fn a_probe_the_link_refuses_goes_on_the_next_try() {
    let mut harness = Harness::player(Connection::Established);
    let (link, driver) = transport::pulse_channels(1);
    harness.session_mut().link = Some(link);
    harness.driver = driver;
    let start = Instant::now();
    join_at(&mut harness, 42, W1, start);
    assert!(harness
        .session_mut()
        .link
        .as_mut()
        .unwrap()
        .send(PulseFrame {
            bytes: Vec::new(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        }));
    let now = start + Duration::from_secs(2);
    let mut budget = SilenceProbeBudget::default();
    let probes = probes_of(&[W1.to_owned()]);
    send_probes(&mut harness.session_mut(), &probes, &mut budget, now, 0.0);
    assert_eq!(probe_tokens(&budget, 0.0), SILENCE_PROBES_PER_SECOND);
    harness.driver.outbound.try_recv().unwrap();

    send_probes(&mut harness.session_mut(), &probes, &mut budget, now, 0.0);
    assert_eq!(resynced(&harness.sent()), [42]);
    assert_eq!(probe_tokens(&budget, 0.0), SILENCE_PROBES_PER_SECOND - 1);
}

/// Fifteen avatars go silent at once: ten probes go at once, the other five as the budget refills
/// at ten a second, and none twice.
#[test]
fn silence_probes_go_ten_a_second() {
    let mut harness = Harness::player(Connection::Established);
    let start = Instant::now();
    let wallets: Vec<String> = (0..15).map(nth_wallet).collect();
    for (n, wallet) in wallets.iter().enumerate() {
        join_at(&mut harness, 100 + n as u32, wallet, start);
    }
    let probes = probes_of(&wallets);
    let mut budget = SilenceProbeBudget::default();
    let mut send_at = |harness: &mut Harness, secs: f64| {
        let now = start + Duration::from_secs_f64(secs);
        send_probes(&mut harness.session_mut(), &probes, &mut budget, now, secs);
        resynced(&harness.sent())
    };
    let first = send_at(&mut harness, 2.0);
    assert_eq!(first.len(), SILENCE_PROBES_PER_SECOND, "{first:?}");
    assert!(send_at(&mut harness, 2.05).is_empty());
    let second = send_at(&mut harness, 2.3);
    assert_eq!(second.len(), 3, "{second:?}");
    let third = send_at(&mut harness, 2.5);
    assert_eq!(third.len(), 2, "{third:?}");
    let mut all: Vec<u32> = first.into_iter().chain(second).chain(third).collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 15);
    assert!(send_at(&mut harness, 10.0).is_empty());
}

/// An app that moves the player every frame, with an established Pulse player session whose
/// outbox both drains take, as the plugin runs them, and the driver's end of its link.
fn app_sending_the_player() -> (App, PulseDriverChannels) {
    let mut app = crate::broadcast_position::tests::app_moving_the_player();
    let (sink, _updates) = mpsc::unbounded_channel();
    let (sender, outbox) = mpsc::channel(8);
    let routing = app
        .world_mut()
        .spawn((
            Transport {
                transport_type: TransportType::Pulse,
                sender,
                control: None,
                context: Entity::PLACEHOLDER,
            },
            PulseOutbox(outbox),
            PulseSink(sink.clone()),
        ))
        .id();
    let (mut session, driver) = session_with_link(PulseRole::Player(PlayerRole {
        context: Entity::PLACEHOLDER,
        sink,
        routing_transport: Some(routing),
        routing_realm: Some(HOME.to_owned()),
        replay_pending: false,
    }));
    session.state = Connection::Established;
    app.insert_resource(session)
        .insert_resource(realm(HOME))
        .init_resource::<SilenceProbeBudget>()
        .add_event::<SilenceProbe>()
        .add_event::<PlayerTeleported>();
    // The drain in `Update`, as the plugin runs it.
    app.add_systems(Update, drain_pulse_outbox);
    send_at_end_of_frame(&mut app);
    (app, driver)
}

/// The player's movement goes to the server in the frame it was taken in: the frame
/// `broadcast_position` sends at the end of a frame is drained in that frame, not the next.
#[test]
fn a_movement_goes_to_the_server_in_the_frame_it_was_taken_in() {
    let (mut app, mut driver) = app_sending_the_player();
    for frame in 1..=5 {
        app.update();
        let inputs = std::iter::from_fn(|| driver.outbound.try_recv().ok())
            .filter(|sent| sent.kind == FrameKind::Input)
            .count();
        assert_eq!(inputs, 1, "frame {frame}");
    }
}

/// A teleport owed since the player left the grid goes, on re-entry, from where the player stands
/// at the end of that frame, as the movement after it does: not from the frame before's pose.
#[test]
fn a_teleport_on_reentry_goes_from_this_frames_pose() {
    let (mut app, mut driver) = app_sending_the_player();
    let parcel = |x: f32| {
        PulseParcelGrid::default()
            .encode_to_parcel(Vec3::new(x, 0.0, 0.0))
            .unwrap()
            .0
    };
    assert_ne!(parcel(15.0), parcel(16.0));
    // frames 1 to 15 put the player at x = 1 to 15
    for _ in 1..16 {
        app.update();
    }
    while driver.outbound.try_recv().is_ok() {}
    app.world_mut().resource_mut::<PulseSession>().teleport_owed = true;
    // frame 16 puts it at x = 16, in the next parcel
    app.update();
    let teleported: Vec<i32> = std::iter::from_fn(|| driver.outbound.try_recv().ok())
        .filter(|sent| sent.kind == FrameKind::Teleport)
        .filter_map(|sent| {
            match pulse::ClientMessage::decode(sent.bytes.as_slice())
                .ok()?
                .message?
            {
                pulse::client_message::Message::Teleport(teleport) => Some(teleport.parcel_index),
                _ => None,
            }
        })
        .collect();
    assert_eq!(teleported, [parcel(16.0)]);
}

/// A teleport made in `Update`, even after the drain there, goes to the server in its own frame and
/// ahead of that frame's movement, which already stands at the new position: peers snap to it
/// rather than glide.
#[test]
fn a_teleport_goes_ahead_of_the_movement_from_its_new_position() {
    let (mut app, mut driver) = app_sending_the_player();
    app.add_systems(
        Update,
        (|mut teleports: EventWriter<PlayerTeleported>, mut frame: Local<u32>| {
            *frame += 1;
            if *frame == 3 {
                teleports.write(PlayerTeleported {
                    position: standing_in(3),
                });
            }
        })
        .after(drain_pulse_outbox),
    );
    for frame in 1..=5 {
        app.update();
        let kinds: Vec<_> = std::iter::from_fn(|| driver.outbound.try_recv().ok())
            .map(|sent| sent.kind)
            .collect();
        if frame == 3 {
            assert_eq!(
                kinds,
                [FrameKind::Teleport, FrameKind::Input],
                "frame {frame}"
            );
        } else {
            assert_eq!(kinds, [FrameKind::Input], "frame {frame}");
        }
    }
}
