//! The population stream end to end, in process: a real Pulse server's member pass, the
//! statistics state that carries it, and the reader every `serve` runs. No broker.
use catalyst::comms::gatekeeper::bus::InProcessBus;
use catalyst::comms::protocol::bus::statistics::{
    Event, Frames, Member, Observation, ProducerReply, ProducerRequest, SNAPSHOTS_SUBJECT, Update,
};
use catalyst::comms::protocol::pulse::decentraland::common::Vector3;
use catalyst::comms::pulse::cluster::ClusterPass;
use catalyst::comms::pulse::cluster::ClusterSession;
use catalyst::comms::pulse::cluster::feed::{ClusterFeedPublisher, CurrentAssignment};
use catalyst::comms::pulse::interest::SceneListenerState;
use catalyst::comms::pulse::server::PulseServer;
use catalyst::comms::pulse::simulation::{PeerConnectionState, PeerState};
use catalyst::comms::pulse::snapshot::PeerSnapshot;
use catalyst::comms::pulse::statistics::Statistics;
use catalyst::comms::stats::Reader;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

const PLAYER_ONE: &str = "0x00000000000000000000000000000000000000a1";
const PLAYER_TWO: &str = "0x00000000000000000000000000000000000000a2";
const SCENE_LISTENER: &str = "0x00000000000000000000000000000000000000b1";
/// Connected to `/ws` and heartbeating, with no Pulse session.
const WS_ONLY: &str = "0x00000000000000000000000000000000000000c1";

/// The statistics side of the publisher: what a running Pulse feeds from its member pass.
struct StatisticsFeed(Mutex<Statistics>);

impl ClusterFeedPublisher for StatisticsFeed {
    fn publish_cluster_change(&self, _: &str, _: &str, _: &str, _: &ClusterSession) {}
    fn publish_topology(&self, _: &ClusterPass, _: u32) {}
    fn replace_assignments(&self, _: u64, _: Duration, _: Vec<CurrentAssignment>) {}
    fn publish_members(&self, taken_at_ms: i64, members: Vec<Member>) {
        self.0.lock().members(taken_at_ms, members);
    }
}

fn player(server: &mut PulseServer, peer: u32, wallet: &str, realm: &str, parcel: (i32, i32)) {
    let mut state = PeerState::new(PeerConnectionState::Authenticated, 0);
    state.wallet_id = Some(wallet.into());
    server.peers.insert(peer, state);
    server.identity.set(peer, wallet.into());
    server.board.set_active(peer);
    server.board.publish(
        peer,
        PeerSnapshot {
            parcel: server.encoder.encode(parcel.0, parcel.1),
            global_position: Vector3 {
                x: f32::from(i16::try_from(parcel.0 * 16).unwrap()) + 4.0,
                y: 0.0,
                z: f32::from(i16::try_from(parcel.1 * 16).unwrap()) + 4.0,
            },
            realm: Some(realm.into()),
            ..Default::default()
        },
    );
}

/// Sends every update the state has ready to the reader, framed as Pulse frames it.
fn deliver(
    stats: &mut Statistics,
    bus: &InProcessBus,
    producer: uuid::Uuid,
    sequence: &mut u64,
    checkpoint: bool,
) -> usize {
    let mut changes = 0;
    while let Some(update) = stats.next_update(checkpoint) {
        changes += usize::from(matches!(update, Update::Change { .. }));
        *sequence += 1;
        let frames = Frames::new(&update, producer, *sequence, 65_536).expect("frames");
        for frame in frames {
            bus.inject(SNAPSHOTS_SUBJECT, &frame);
        }
        if checkpoint && matches!(update, Update::Snapshot { .. }) {
            break;
        }
    }
    changes
}

#[tokio::test]
async fn two_native_peers_one_listener_and_one_ws_only_heartbeat_are_two_members() {
    let producer = uuid::Uuid::new_v4();
    let feed = Arc::new(StatisticsFeed(Mutex::new(Statistics::with_incarnation(
        producer,
    ))));
    let mut server = PulseServer::new();
    server.population = Some(feed.clone());

    player(&mut server, 1, PLAYER_ONE, "main", (0, 0));
    player(&mut server, 2, PLAYER_TWO, "main", (10, -3));
    // A scene listener: admitted, known by wallet, never active on the board.
    let mut listener = PeerState::new(PeerConnectionState::Authenticated, 0);
    listener.wallet_id = Some(SCENE_LISTENER.into());
    listener.scene_listener = Some(Arc::new(SceneListenerState::new(
        Default::default(),
        Default::default(),
    )));
    server.peers.insert(3, listener);
    server.identity.set(3, SCENE_LISTENER.into());
    // A `/ws`-only client: only a statistics heartbeat, through a registered connector.
    {
        let mut stats = feed.0.lock();
        let ProducerReply::Grant(grant) = stats.control(ProducerRequest::Begin {
            incarnation: producer,
            producer: uuid::Uuid::nil(),
        }) else {
            panic!("grant")
        };
        stats.control(ProducerRequest::Confirm(grant.clone()));
        assert!(stats.observe(
            Observation {
                version: 2,
                incarnation: grant.incarnation,
                generation: grant.generation,
                producer: uuid::Uuid::nil(),
                sequence: 1,
                event: Event::Heartbeat {
                    address: WS_ONLY.into(),
                    position: [1.0, 0.0, 1.0],
                },
            },
            1,
        ));
    }

    server.run_member_pass(1_000);

    let bus = InProcessBus::new();
    let reader = Arc::new(Reader::default());
    let _subscription = reader.subscribe(&bus);
    let mut sequence = 0;
    // The checkpoint, then the member change that followed the first pass.
    deliver(&mut feed.0.lock(), &bus, producer, &mut sequence, true);
    let view = reader.snapshot();
    let mut wallets: Vec<&str> = view.members.iter().map(|m| &*m.wallet).collect();
    wallets.sort_unstable();
    assert_eq!(
        wallets,
        [PLAYER_ONE, PLAYER_TWO],
        "exactly the two native peers"
    );
    assert_eq!(view.taken_at_ms, 1_000);
    let two = view
        .members
        .iter()
        .find(|m| &*m.wallet == PLAYER_TWO)
        .unwrap();
    assert_eq!(two.realm.as_deref(), Some("main"));
    assert_eq!(two.parcel, Some((10, -3)));
    assert_eq!(two.position, [164.0, 0.0, -44.0]);
    assert_eq!(
        view.peers
            .iter()
            .map(|p| p.address.as_str())
            .collect::<Vec<_>>(),
        [WS_ONLY],
        "the heartbeat still reaches `peers`, and nowhere else"
    );

    // Player two leaves; player one walks inside its parcel: one remove, no upsert.
    server.board.clear_active(2);
    server.identity.remove(2);
    server.peers.remove(&2);
    server.board.publish(
        1,
        PeerSnapshot {
            parcel: server.encoder.encode(0, 0),
            global_position: Vector3 {
                x: 9.0,
                y: 0.0,
                z: 9.0,
            },
            realm: Some("main".into()),
            ..Default::default()
        },
    );
    server.run_member_pass(2_000);
    let changes = deliver(&mut feed.0.lock(), &bus, producer, &mut sequence, false);
    assert_eq!(
        changes, 1,
        "the leave is the only change: the walk inside a parcel records none"
    );
    let view = reader.snapshot();
    assert_eq!(
        view.members.iter().map(|m| &*m.wallet).collect::<Vec<_>>(),
        [PLAYER_ONE]
    );
}
