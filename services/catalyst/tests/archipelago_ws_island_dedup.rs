// from: catalyrst/crates/catalyrst-archipelago/tests/ws_island_dedup.rs
use crate::gate;
#[path = "support/nats_broker.rs"]
mod nats_broker;
use crate::archipelago;
use alloy::signers::{SignerSync, local::PrivateKeySigner};
use catalyst::comms::archipelago::AppState;
use catalyst::comms::archipelago::config::Settings;
use catalyst::comms::archipelago::feed::{Routed, route_island};
use catalyst::comms::gatekeeper::admission::cluster::sockets::IslandSockets;
use catalyst::comms::gatekeeper::bus::{BrokerBus, InProcessBus, NatsBus, RequestError};
use catalyst::comms::protocol::archipelago::archipelago::{
    ChallengeRequestMessage, ClientPacket, IslandChangedMessage, ServerPacket,
    SignedChallengeMessage, client_packet, server_packet,
};
use catalyst::comms::protocol::bus::cluster::ClusterLookup;
use futures::{SinkExt, StreamExt};
use prost::Message as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message as WsMessage;

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn test_config(island_changed_dedup_ms: u64) -> Settings {
    let mut settings = archipelago::settings();
    settings.server.island_changed_dedup_ms =
        f64::from(u32::try_from(island_changed_dedup_ms).unwrap());
    settings
}

/// The connector over an in-process gatekeeper link, which records what reaches the broker.
async fn start_server(dedup_ms: u64) -> (u16, AppState, Arc<InProcessBus>) {
    let bus = Arc::new(InProcessBus::new());
    let state = archipelago::state_with(
        test_config(dedup_ms),
        archipelago::lazy_pool(),
        archipelago::gatekeeper(Some(bus.clone())),
    )
    .await;
    let port = archipelago::serve(state.clone()).await;
    (port, state, bus)
}

/// The (wallet, session) of every lookup the island subscriber asked Pulse, in order.
type Lookups = Arc<Mutex<Vec<(String, String)>>>;

/// [`start_server`] with the gatekeeper's island subscriber running beside the connector, as
/// `serve` wires them: each session the connector announces becomes one lookup, which goes
/// unanswered.
async fn start_announcing_server(dedup_ms: u64) -> (u16, AppState, Arc<InProcessBus>, Lookups) {
    let bus = Arc::new(InProcessBus::new());
    let lookups = Lookups::default();
    let asked = lookups.clone();
    bus.respond_to_requests(Arc::new(move |subject, payload| {
        if let Ok(lookup) = ClusterLookup::decode(subject, payload) {
            asked.lock().unwrap().push((lookup.wallet, lookup.session));
        }
        Err(RequestError::TimedOut)
    }));
    let state = archipelago::state_with(
        test_config(dedup_ms),
        archipelago::lazy_pool(),
        archipelago::gatekeeper(Some(bus.clone())),
    )
    .await;
    archipelago::start_island_feed(&state, &catalyst::jobs::Jobs::new());
    let port = archipelago::serve(state.clone()).await;
    (port, state, bus, lookups)
}

/// The sessions of `address` the subscriber was asked about, once at least `count` have been.
async fn announced(lookups: &Lookups, address: &str, count: usize) -> Vec<String> {
    let of_address = || {
        lookups
            .lock()
            .unwrap()
            .iter()
            .filter(|(wallet, _)| wallet == address)
            .map(|(_, session)| session.clone())
            .collect::<Vec<_>>()
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        while of_address().len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the announcements never reached the island subscriber");
    of_address()
}

fn encode(msg: client_packet::Message) -> tokio_tungstenite::tungstenite::Bytes {
    ClientPacket {
        request_sequence: 0,
        message: Some(msg),
    }
    .encode_to_vec()
    .into()
}

async fn recv_msg(ws: &mut WsStream, timeout: Duration) -> Option<server_packet::Message> {
    loop {
        let frame = tokio::time::timeout(timeout, ws.next()).await.ok()??;
        match frame.ok()? {
            WsMessage::Binary(bytes) => {
                return ServerPacket::decode(bytes.as_ref()).ok()?.message;
            }
            WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
            _ => return None,
        }
    }
}

async fn recv_island(ws: &mut WsStream, timeout: Duration) -> Option<String> {
    match recv_msg(ws, timeout).await {
        Some(server_packet::Message::IslandChanged(m)) => Some(m.island_id),
        _ => None,
    }
}

struct Device {
    ephemeral: PrivateKeySigner,
}

impl Device {
    fn new() -> Self {
        Self {
            ephemeral: PrivateKeySigner::random(),
        }
    }

    fn session(&self) -> String {
        format!("{:#x}", self.ephemeral.address())
    }
}

/// A full delegating chain: the wallet signs the ephemeral's mandate, the ephemeral signs the
/// challenge. This is the only shape that gives one wallet two distinct session keys, which is
/// what island assignments are addressed by.
async fn handshake(port: u16, wallet: &PrivateKeySigner, device: &Device) -> WsStream {
    let (mut ws, challenge) = begin_handshake(port, wallet).await;
    finish_handshake(&mut ws, wallet, device, &challenge).await;
    ws
}

async fn begin_handshake(port: u16, wallet: &PrivateKeySigner) -> (WsStream, String) {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/ws"))
        .await
        .expect("ws connect");

    let address = format!("{:#x}", wallet.address());
    ws.send(WsMessage::Binary(encode(
        client_packet::Message::ChallengeRequest(ChallengeRequestMessage {
            address: address.clone(),
        }),
    )))
    .await
    .expect("send challenge request");

    let challenge = match recv_msg(&mut ws, Duration::from_secs(3)).await {
        Some(server_packet::Message::ChallengeResponse(r)) => r.challenge_to_sign,
        other => panic!("expected ChallengeResponse, got {other:?}"),
    };
    assert!(challenge.starts_with("dcl-"));
    assert_eq!(challenge.len(), 68);
    (ws, challenge)
}

async fn finish_handshake(
    ws: &mut WsStream,
    wallet: &PrivateKeySigner,
    device: &Device,
    challenge: &str,
) {
    ws.send(WsMessage::Binary(signed_challenge(
        wallet, device, challenge,
    )))
    .await
    .expect("send signed challenge");

    match recv_msg(ws, Duration::from_secs(3)).await {
        Some(server_packet::Message::Welcome(_)) => {}
        other => panic!("expected Welcome, got {other:?}"),
    }
}

fn signed_challenge(
    wallet: &PrivateKeySigner,
    device: &Device,
    challenge: &str,
) -> tokio_tungstenite::tungstenite::Bytes {
    let address = format!("{:#x}", wallet.address());
    let mandate = format!(
        "Decentraland Login\nEphemeral address: {}\nExpiration: 2099-12-31T00:00:00.000Z",
        device.session()
    );
    let mandate_sig = wallet
        .sign_hash_sync(&alloy::primitives::eip191_hash_message(mandate.as_bytes()))
        .expect("sign mandate");
    let challenge_sig = device
        .ephemeral
        .sign_hash_sync(&alloy::primitives::eip191_hash_message(
            challenge.as_bytes(),
        ))
        .expect("sign challenge");

    let chain = serde_json::json!([
        { "type": "SIGNER", "payload": address, "signature": "" },
        { "type": "ECDSA_EPHEMERAL", "payload": mandate, "signature": mandate_sig.to_string() },
        { "type": "ECDSA_SIGNED_ENTITY", "payload": challenge, "signature": challenge_sig.to_string() }
    ]);

    encode(client_packet::Message::SignedChallenge(
        SignedChallengeMessage {
            auth_chain_json: chain.to_string(),
        },
    ))
}

#[tokio::test]
async fn concurrent_same_wallet_challenges_both_welcome_and_route_independently() {
    let (port, state, _publisher) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let first_device = Device::new();
    let second_device = Device::new();
    let (mut first, a) = begin_handshake(port, &wallet).await;
    let (mut second, b) = begin_handshake(port, &wallet).await;
    assert_ne!(a, b);
    finish_handshake(&mut first, &wallet, &first_device, &a).await;
    finish_handshake(&mut second, &wallet, &second_device, &b).await;
    for (device, socket, room) in [
        (&first_device, &mut first, "first"),
        (&second_device, &mut second, "second"),
    ] {
        assert!(
            state
                .registry
                .peer_link(&address, &device.session())
                .is_some()
        );
        route_island(&state, &address, &device.session(), &island(room));
        assert_eq!(
            recv_island(socket, Duration::from_secs(3)).await.as_deref(),
            Some(room)
        );
    }
}

#[tokio::test]
async fn a_later_authentication_completion_replaces_the_same_sessions_socket() {
    let (port, state, _publisher) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let (mut older, older_challenge) = begin_handshake(port, &wallet).await;
    let (mut newer, newer_challenge) = begin_handshake(port, &wallet).await;

    finish_handshake(&mut newer, &wallet, &device, &newer_challenge).await;
    let previous = state
        .registry
        .peer_link(&address, &device.session())
        .expect("newer handshake was admitted");
    finish_handshake(&mut older, &wallet, &device, &older_challenge).await;
    let replacement = state
        .registry
        .peer_link(&address, &device.session())
        .expect("last successful authentication was admitted");
    assert_ne!(replacement.id, previous.id);
    assert!(previous.is_closed());
    match recv_msg(&mut newer, Duration::from_secs(3)).await {
        Some(server_packet::Message::Kicked(_)) => {}
        other => panic!("expected the replaced socket to be Kicked, got {other:?}"),
    }
    let _ = newer.close(None).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.handlers.available_permits() != state.settings.server.max_sockets as usize - 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the replaced socket handler did not finish");
    // A delayed disconnect still carries the exact link that originally registered it.
    state
        .registry
        .on_peer_disconnected(&address, &device.session(), previous.id);
    assert_eq!(
        state
            .registry
            .peer_link(&address, &device.session())
            .map(|link| link.id),
        Some(replacement.id)
    );
    assert_eq!(state.registry.sessions_of(&address).len(), 1);

    assert_eq!(
        route_island(
            &state,
            &address,
            &device.session(),
            &island("last-completion-owns"),
        ),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut older, Duration::from_secs(3))
            .await
            .as_deref(),
        Some("last-completion-owns")
    );
}

fn island(island_id: &str) -> IslandChangedMessage {
    IslandChangedMessage {
        assignment_context: None,
        island_id: island_id.into(),
        conn_str: "livekit:wss://example.invalid?access_token=t".into(),
        from_island_id: None,
        peers: Default::default(),
    }
}

#[tokio::test]
async fn the_feed_delivers_a_room_only_to_the_session_it_names() {
    let (port, state, _pub) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());

    let desktop = Device::new();
    let mobile = Device::new();
    let mut ws_desktop = handshake(port, &wallet, &desktop).await;
    let mut ws_mobile = handshake(port, &wallet, &mobile).await;
    assert!(
        state
            .registry
            .peer_link(&address, &desktop.session())
            .unwrap()
            .needs_assignment()
    );
    assert!(
        state
            .registry
            .peer_link(&address, &mobile.session())
            .unwrap()
            .needs_assignment()
    );

    assert_eq!(
        route_island(&state, &address, &desktop.session(), &island("island-A")),
        Routed::Delivered
    );

    assert_eq!(
        recv_island(&mut ws_desktop, Duration::from_secs(3)).await,
        Some("island-A".into())
    );
    assert!(
        !state
            .registry
            .peer_link(&address, &desktop.session())
            .unwrap()
            .needs_assignment()
    );
    assert!(
        state
            .registry
            .peer_link(&address, &mobile.session())
            .unwrap()
            .needs_assignment()
    );
    assert_eq!(
        recv_island(&mut ws_mobile, Duration::from_millis(400)).await,
        None,
        "the other device of the same wallet is not told about this assignment"
    );
    assert_eq!(
        state.enforcement.island_of(&address).as_deref(),
        Some("island-A"),
        "the assignment is recorded even though no heartbeat has arrived yet"
    );
}

#[tokio::test]
async fn a_repeated_room_inside_the_window_is_dropped_and_a_new_one_is_not() {
    let (port, state, _pub) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let session = device.session();

    route_island(&state, &address, &session, &island("island-A"));
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-A".into())
    );
    route_island(&state, &address, &session, &island("island-A"));
    assert_eq!(recv_island(&mut ws, Duration::from_millis(100)).await, None);
    assert_eq!(state.feed.coalesced_count(), 0);
    assert_eq!(state.feed.socket_assignments_written_count(), 1);
    route_island(&state, &address, &session, &island("island-B"));
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-B".into()),
        "the repeat is dropped, so the next packet is the new room"
    );
    assert_eq!(
        recv_island(&mut ws, Duration::from_millis(400)).await,
        None,
        "nothing else follows"
    );
    assert_eq!(
        state.feed.delivered_count(),
        3,
        "the feed itself delivered all three; the window is a socket-side filter"
    );
    assert_eq!(
        state.feed.deduplicated_count(),
        1,
        "the suppressed repeat is the counter the runbook reads"
    );
}

#[tokio::test]
async fn a_zero_window_forwards_every_repeat() {
    let (port, state, _pub) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let session = device.session();

    route_island(&state, &address, &session, &island("island-A"));
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-A".into())
    );
    route_island(&state, &address, &session, &island("island-A"));
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-A".into())
    );
}

#[tokio::test]
async fn a_stale_session_and_an_unknown_wallet_are_told_apart() {
    let (port, state, _pub) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let _ws = handshake(port, &wallet, &device).await;

    let stale = format!("{:#x}", PrivateKeySigner::random().address());
    assert_eq!(
        route_island(&state, &address, &stale, &island("island-A")),
        Routed::NoSessionSocket
    );
    assert_eq!(
        route_island(
            &state,
            "0x00000000000000000000000000000000000000ff",
            &stale,
            &island("island-A"),
        ),
        Routed::NoSocket
    );
    assert_eq!(state.feed.no_session_socket_count(), 1);
}

#[tokio::test]
async fn a_reconnect_of_the_same_device_supersedes_the_previous_socket() {
    let (port, state, _pub) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();

    let mut old = handshake(port, &wallet, &device).await;
    let mut fresh = handshake(port, &wallet, &device).await;

    match recv_msg(&mut old, Duration::from_secs(3)).await {
        Some(server_packet::Message::Kicked(_)) => {}
        other => panic!("the superseded socket must be kicked, got {other:?}"),
    }

    assert_eq!(
        route_island(&state, &address, &device.session(), &island("island-A"),),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut fresh, Duration::from_secs(3)).await,
        Some("island-A".into())
    );
}

/// The welcome announces the session to the gatekeeper's island subscriber by call, which asks
/// Pulse for that session's cluster; nothing crosses the broker for it.
#[tokio::test]
async fn the_welcome_announces_the_session() {
    let (port, _state, bus, lookups) = start_announcing_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();

    let _ws = handshake(port, &wallet, &device).await;

    let sessions = announced(&lookups, &address, 1).await;
    assert!(
        sessions.iter().all(|session| session == &device.session()),
        "the announce names the session, so the minter can address this device: {sessions:?}"
    );
    assert!(bus.published().is_empty(), "the announce crosses no broker");
}

/// Closing every authenticated socket emits an independent statistical disconnect.
#[tokio::test]
async fn a_closed_socket_publishes_only_its_statistics_disconnect() {
    let (port, state, bus, lookups) = start_announcing_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();

    let mut ws = handshake(port, &wallet, &device).await;
    announced(&lookups, &address, 1).await;
    ws.close(None).await.ok();
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.registry.has_peer(&address) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the closed socket was never retired");
    tokio::time::timeout(
        catalyst::shared::test_wait::HANG_GUARD,
        state
            .gatekeeper
            .island_subscriber()
            .upgrade()
            .unwrap()
            .settle(),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while bus.published().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let published = bus.published();
    assert_eq!(published.len(), 1);
    assert_eq!(
        published[0].0,
        catalyst::comms::protocol::bus::statistics::OBSERVATIONS_SUBJECT
    );
    let observation =
        catalyst::comms::protocol::bus::statistics::Observation::decode(&published[0].1).unwrap();
    assert_eq!(
        observation.event,
        catalyst::comms::protocol::bus::statistics::Event::Disconnect { address }
    );
    assert_eq!(state.outbox.dropped(), 0);
}

/// The feed job's re-announce pass, seen where it lands: each session it announces is one lookup
/// the island subscriber makes. A link that drops and returns restarts the cycle with a full
/// sweep, so every live session is announced again within a readiness sample of the return.
#[tokio::test]
async fn a_re_announce_pass_announces_every_live_session() {
    let (port, _state, bus, lookups) = start_announcing_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());

    let desktop = Device::new();
    let mobile = Device::new();
    let _ws_desktop = handshake(port, &wallet, &desktop).await;
    let _ws_mobile = handshake(port, &wallet, &mobile).await;
    let sessions = |announced: &[String]| {
        let mut sessions = announced.to_vec();
        sessions.sort();
        sessions.dedup();
        sessions
    };
    let mut expected = vec![desktop.session(), mobile.session()];
    expected.sort();

    let welcomed = announced(&lookups, &address, 2).await;
    assert_eq!(
        sessions(&welcomed),
        expected,
        "the handshakes themselves announced each session"
    );

    assert!(catalyst::shared::test_wait::until(async || _state.feed.link_observed()).await);
    let subscriber = _state.gatekeeper.island_subscriber().upgrade().unwrap();
    tokio::time::timeout(catalyst::shared::test_wait::HANG_GUARD, subscriber.settle())
        .await
        .unwrap();
    let before = announced(&lookups, &address, 0).await.len();
    bus.set_connected(false);
    assert!(catalyst::shared::test_wait::until(async || !_state.feed.link_observed()).await);
    tokio::time::timeout(catalyst::shared::test_wait::HANG_GUARD, subscriber.settle())
        .await
        .unwrap();
    assert_eq!(
        announced(&lookups, &address, 0).await.len(),
        before,
        "nothing is asked while the link is down"
    );

    bus.set_connected(true);
    let all = announced(&lookups, &address, before + 2).await;
    assert_eq!(
        sessions(&all[before..]),
        expected,
        "every live session is re-announced, so a connect lost while the link was down is replayed"
    );
}

#[tokio::test]
async fn a_live_socket_retains_its_assignment_until_teardown_without_heartbeat_expiry() {
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    assert_eq!(
        route_island(&state, &address, &device.session(), &island("island-kept")),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-kept".into())
    );
    archipelago::snapshot(&state, |snapshot| {
        snapshot
            .peers
            .push(catalyst::comms::protocol::bus::statistics::Peer {
                address: address.clone(),
                position: [0.; 3],
                time: chrono::Utc::now().timestamp_millis() - 86_400_000,
            })
    })
    .await;
    assert!(
        archipelago::peer(&state, &address).is_some(),
        "statistics have no peer TTL"
    );
    assert_eq!(
        state.enforcement.island_of(&address),
        Some("island-kept".into())
    );
    ws.close(None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.registry.has_peer(&address) || state.enforcement.island_of(&address).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("socket teardown must clear its assignment");
}

#[tokio::test]
async fn an_oversized_assignment_is_counted_without_breaking_the_live_socket() {
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let session = device.session();
    let oversized = IslandChangedMessage {
        conn_str: "x".repeat(catalyst::comms::archipelago::registry::MAX_ASSIGNMENT_BYTES),
        ..island("island-oversized")
    };
    assert_eq!(
        route_island(&state, &address, &session, &oversized),
        Routed::TooLarge
    );
    assert_eq!(state.feed.assignment_oversized_count(), 1);
    assert_eq!(
        route_island(&state, &address, &session, &island("island-valid")),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("island-valid".into())
    );
}

#[tokio::test]
async fn an_assignment_backlog_preserves_every_accepted_room_in_order() {
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let session = device.session();
    for index in 0..64 {
        assert_eq!(
            route_island(
                &state,
                &address,
                &session,
                &island(&format!("island-{index}"))
            ),
            Routed::Delivered
        );
    }
    assert_eq!(
        route_island(&state, &address, &session, &island("overflow")),
        Routed::Full
    );
    assert_eq!(state.feed.assignment_full_count(), 1);
    for index in 0..64 {
        assert_eq!(
            recv_island(&mut ws, Duration::from_secs(3)).await,
            Some(format!("island-{index}"))
        );
    }
    assert_eq!(recv_island(&mut ws, Duration::from_millis(100)).await, None);
    assert_eq!(state.feed.coalesced_count(), 0);
    assert_eq!(state.feed.socket_assignments_written_count(), 64);
    // Exhaustion rejected this item before dedup acceptance; it can be sent after release.
    assert_eq!(
        route_island(&state, &address, &session, &island("overflow")),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("overflow".into())
    );
    assert_eq!(
        route_island(&state, &address, &session, &island("overflow")),
        Routed::Delivered
    );
    assert_eq!(recv_island(&mut ws, Duration::from_millis(100)).await, None);
    assert_eq!(state.feed.deduplicated_count(), 1);
}

#[tokio::test]
async fn a_kick_preempts_the_assignment_backlog_and_rejects_later_updates() {
    let (port, state, _) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let session = device.session();
    for index in 0..1_024 {
        route_island(
            &state,
            &address,
            &session,
            &island(&format!("island-{index}")),
        );
    }
    assert_eq!(state.registry.kick(&address), 1);
    assert_eq!(
        route_island(&state, &address, &session, &island("too-late")),
        Routed::NoSocket
    );
    assert!(
        matches!(
            recv_msg(&mut ws, Duration::from_secs(3)).await,
            Some(server_packet::Message::Kicked(_))
        ),
        "a kick must take precedence over queued assignment work"
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.registry.has_peer(&address) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the kicked socket did not retire its registration");
}

#[tokio::test]
async fn an_oversized_client_frame_retires_only_its_socket() {
    let (port, state, _) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let first_device = Device::new();
    let second_device = Device::new();
    let mut first = handshake(port, &wallet, &first_device).await;
    let mut second = handshake(port, &wallet, &second_device).await;
    first
        .send(WsMessage::Binary(
            vec![0; catalyst::comms::archipelago::registry::MAX_ASSIGNMENT_BYTES + 1].into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while state
            .registry
            .peer_link(&address, &first_device.session())
            .is_some()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("oversized frame did not retire its socket");
    assert!(
        state
            .registry
            .peer_link(&address, &second_device.session())
            .is_some()
    );
    assert_eq!(
        route_island(
            &state,
            &address,
            &second_device.session(),
            &island("still-live")
        ),
        Routed::Delivered
    );
    assert_eq!(
        recv_island(&mut second, Duration::from_secs(3)).await,
        Some("still-live".into())
    );
}

#[tokio::test]
async fn a_non_reading_socket_is_retired_on_write_timeout_or_kick() {
    for kick in [false, true] {
        let (port, state, _) = start_server(0).await;
        let wallet = PrivateKeySigner::random();
        let address = format!("{:#x}", wallet.address());
        let device = Device::new();
        let tcp = tokio::net::TcpSocket::new_v4().unwrap();
        tcp.set_recv_buffer_size(2_048).unwrap();
        let tcp = tcp.connect(([127, 0, 0, 1], port).into()).await.unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(
            format!("ws://127.0.0.1:{port}/ws"),
            tokio_tungstenite::MaybeTlsStream::Plain(tcp),
        )
        .await
        .unwrap();
        ws.send(WsMessage::Binary(encode(
            client_packet::Message::ChallengeRequest(ChallengeRequestMessage {
                address: address.clone(),
            }),
        )))
        .await
        .unwrap();
        let challenge = match recv_msg(&mut ws, Duration::from_secs(3)).await {
            Some(server_packet::Message::ChallengeResponse(response)) => response.challenge_to_sign,
            _ => panic!("expected challenge"),
        };
        finish_handshake(&mut ws, &wallet, &device, &challenge).await;
        let link = state
            .registry
            .peer_link(&address, &device.session())
            .unwrap();
        let session = device.session();
        let mut previous = 0;
        let mut unchanged = 0;
        let mut blocked = false;
        // Keep the actual TCP socket alive, but stop polling its WebSocket reader.
        for index in 0..1_024 {
            let assignment = IslandChangedMessage {
                assignment_context: None,
                island_id: format!("room-{index}"),
                conn_str: "x".repeat(48 * 1024),
                ..Default::default()
            };
            route_island(&state, &address, &session, &assignment);
            tokio::time::sleep(Duration::from_millis(2)).await;
            let written = state.feed.socket_assignments_written_count();
            if written == previous && written > 0 {
                unchanged += 1;
            } else {
                unchanged = 0;
            }
            previous = written;
            if unchanged == 20 {
                blocked = true;
                break;
            }
        }
        assert!(blocked, "fixture never exerted TCP write backpressure");
        assert!(!link.is_closed());
        if kick {
            assert_eq!(state.registry.kick(&address), 1);
        }
        let budget = if kick {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(7)
        };
        tokio::time::timeout(budget, async {
            while state.registry.has_peer(&address) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a non-reading socket held its registration after retirement");
        assert!(link.is_closed());
        assert!(state.enforcement.island_of(&address).is_none());
        assert_eq!(state.feed.socket_write_timeout_count(), u64::from(!kick));
        drop(ws);
    }
}

/// Over a live broker the connector's announces reach the island subscriber by call, and the
/// subscriber's lookups are what crosses the broker: an observer subscribed to
/// `peer.{wallet}.cluster_lookup` stands in for Pulse and never answers.
#[tokio::test]
async fn an_assigned_socket_recovers_a_lost_move_and_reannounces_after_broker_restart() {
    let Some(binary) = gate::require_env("ARCHIPELAGO_NATS_SERVER_BIN") else {
        return;
    };
    struct Task(tokio::task::JoinHandle<()>);
    impl Drop for Task {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    async fn next_lookup(sub: &mut async_nats::Subscriber) -> async_nats::Message {
        tokio::time::timeout(Duration::from_secs(40), sub.next())
            .await
            .expect("an assigned socket was never reconciled")
            .expect("lookup subscription ended")
    }
    async fn wait_until(mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(12), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("broker state did not converge");
    }

    let broker = nats_broker::Broker::start(&binary, None);
    let broker_port = broker.port;
    let cfg = test_config(0);
    let bus: Arc<dyn NatsBus> = Arc::new(BrokerBus::new(Some(broker.url()), "catalyst-comms"));
    let jobs = catalyst::jobs::Jobs::new();
    let state = catalyst::comms::archipelago::build_state(
        cfg,
        archipelago::gatekeeper(Some(bus.clone())),
        std::sync::Arc::new(catalyst::comms::interfaces::test_support::RecordedLogins::default()),
        &jobs,
    )
    .await
    .expect("state");
    archipelago::start_island_feed(&state, &jobs);
    assert!(state.gatekeeper.bus.is_enabled());
    wait_until(|| bus.is_ready()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = catalyst::comms::archipelago::mounts(
        state.clone(),
        true,
        Default::default(),
        std::sync::Arc::new(catalyst::content::Denylist::default()),
    )
    .stats;
    let _server = Task(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }));
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let observer = async_nats::connect(broker.url()).await.unwrap();
    let mut lookups = observer
        .subscribe(format!("peer.{address}.cluster_lookup"))
        .await
        .unwrap();
    observer.flush().await.unwrap();
    let mut ws = handshake(port, &wallet, &device).await;
    assert_eq!(
        next_lookup(&mut lookups).await.payload.as_ref(),
        device.session().as_bytes()
    );
    let link = state
        .registry
        .peer_link(&address, &device.session())
        .unwrap();
    state.deliver_island(&address, &device.session(), &island("before-move"), None);
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("before-move".into())
    );
    assert!(
        !link.needs_assignment(),
        "the first assignment reached the wire"
    );
    assert!(catalyst::shared::test_wait::until(async || state.feed.restoration_complete()).await);
    tokio::time::timeout(
        catalyst::shared::test_wait::HANG_GUARD,
        state
            .gatekeeper
            .island_subscriber()
            .upgrade()
            .unwrap()
            .settle(),
    )
    .await
    .unwrap();
    let mut startup_announcements = 0;
    // Settled means published, not delivered: the subscription drains until
    // it is quiet.
    while let Ok(Some(message)) =
        tokio::time::timeout(Duration::from_millis(500), lookups.next()).await
    {
        assert_eq!(message.payload.as_ref(), device.session().as_bytes());
        startup_announcements += 1;
    }
    assert!(
        startup_announcements <= 3,
        "startup restoration exceeded its immediate pass and two followups"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(6), lookups.next())
            .await
            .is_err(),
        "assigned sockets should not use the five-second initial-assignment retry"
    );

    // The source moves, but its edge-triggered assignment is lost. Only a new
    // current-session announcement can ask the downstream pipeline to recover it.
    assert_eq!(
        next_lookup(&mut lookups).await.payload.as_ref(),
        device.session().as_bytes()
    );
    assert!(bus.is_ready());
    assert_eq!(
        state
            .registry
            .peer_link(&address, &device.session())
            .unwrap()
            .id,
        link.id,
        "recovery must not require replacing the authenticated socket"
    );
    state.deliver_island(&address, &device.session(), &island("after-move"), None);
    assert_eq!(
        recv_island(&mut ws, Duration::from_secs(3)).await,
        Some("after-move".into())
    );
    drop(broker);
    wait_until(|| !bus.is_ready()).await;
    let _restarted = nats_broker::Broker::start(&binary, Some(broker_port));
    wait_until(|| bus.is_ready()).await;
    let message = tokio::time::timeout(Duration::from_secs(12), lookups.next())
        .await
        .expect("broker restoration did not reannounce an already-assigned socket")
        .unwrap();
    assert_eq!(message.payload.as_ref(), device.session().as_bytes());
    assert!(!link.needs_assignment());
    ws.close(None).await.unwrap();
    jobs.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn same_room_refreshes_deliver_the_entire_assignment_to_only_the_named_session() {
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let desktop = Device::new();
    let mobile = Device::new();
    let mut first = handshake(port, &wallet, &desktop).await;
    let mut second = handshake(port, &wallet, &mobile).await;
    let mut assignment = island("same-room");
    for step in 0..5 {
        match step {
            1 => {
                assignment.conn_str = "livekit:wss://example.invalid?access_token=refreshed".into()
            }
            2 => assignment.from_island_id = Some("previous-room".into()),
            3 => {
                assignment.peers.insert(
                    "peer".into(),
                    catalyst::comms::protocol::archipelago::Position {
                        x: 1.0,
                        y: 2.0,
                        z: 3.0,
                    },
                );
            }
            4 => assignment.assignment_context = Some(Default::default()),
            _ => {}
        }
        assert_eq!(
            route_island(&state, &address, &desktop.session(), &assignment),
            Routed::Delivered
        );
        assert_eq!(
            recv_msg(&mut first, Duration::from_secs(3)).await,
            Some(server_packet::Message::IslandChanged(assignment.clone())),
            "refresh step {step}"
        );
        assert_eq!(recv_msg(&mut second, Duration::from_millis(50)).await, None);
        route_island(&state, &address, &desktop.session(), &assignment);
        assert_eq!(recv_msg(&mut first, Duration::from_millis(50)).await, None);
    }
    // A second session of the same wallet starts with its own delivery state.
    route_island(&state, &address, &mobile.session(), &assignment);
    assert_eq!(
        recv_msg(&mut second, Duration::from_secs(3)).await,
        Some(server_packet::Message::IslandChanged(assignment))
    );
}

#[tokio::test]
async fn an_expired_window_delivers_the_identical_assignment_again() {
    let (port, state, _) = start_server(50).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut ws = handshake(port, &wallet, &device).await;
    let assignment = island("same-room");
    for attempt in 0..2 {
        route_island(&state, &address, &device.session(), &assignment);
        assert_eq!(
            recv_msg(&mut ws, Duration::from_secs(3)).await,
            Some(server_packet::Message::IslandChanged(assignment.clone()))
        );
        if attempt == 0 {
            // Deduplication follows wall time; advancing Tokio's monotonic test clock
            // does not advance that contract. Exact clock jumps have unit coverage.
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    }
}

#[tokio::test]
async fn replacement_socket_has_no_predecessor_delivery_state_or_delayed_predecessor_updates() {
    use catalyst::comms::archipelago::registry::SocketEvent;
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut old = handshake(port, &wallet, &device).await;
    let predecessor = state
        .registry
        .peer_link(&address, &device.session())
        .unwrap();
    let assignment = island("same-room");
    route_island(&state, &address, &device.session(), &assignment);
    assert_eq!(
        recv_msg(&mut old, Duration::from_secs(3)).await,
        Some(server_packet::Message::IslandChanged(assignment.clone()))
    );
    let mut fresh = handshake(port, &wallet, &device).await;
    assert!(matches!(
        recv_msg(&mut old, Duration::from_secs(3)).await,
        Some(server_packet::Message::Kicked(_))
    ));
    let mut delayed = assignment.clone();
    delayed.conn_str = "stale-predecessor-token".into();
    assert!(
        !predecessor.send(SocketEvent::IslandChanged(delayed.encode_to_vec(), None)),
        "a closed predecessor must reject even a changed assignment"
    );
    assert_eq!(recv_msg(&mut fresh, Duration::from_millis(100)).await, None);
    assert_eq!(state.feed.socket_assignments_written_count(), 1);
    route_island(&state, &address, &device.session(), &assignment);
    assert_eq!(
        recv_msg(&mut fresh, Duration::from_secs(3)).await,
        Some(server_packet::Message::IslandChanged(assignment))
    );
    assert_eq!(state.feed.socket_assignments_written_count(), 2);
}

#[tokio::test]
async fn each_device_disconnect_removes_statistics_but_only_last_socket_clears_enforcement() {
    use catalyst::comms::protocol::archipelago::{Position, archipelago::Heartbeat};
    use catalyst::comms::protocol::bus::statistics::{
        OBSERVATIONS_SUBJECT, Observation, ProducerReply, ProducerRequest,
    };
    let (port, state, bus) = start_server(0).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let first = Device::new();
    let second = Device::new();
    let mut a = handshake(port, &wallet, &first).await;
    let mut b = handshake(port, &wallet, &second).await;
    assert_eq!(state.registry.authenticated_count(), 2);
    assert_eq!(
        route_island(
            &state,
            &address,
            &first.session(),
            &island("island-retained")
        ),
        Routed::Delivered
    );
    let beat = |x| {
        WsMessage::Binary(
            ClientPacket {
                request_sequence: 0,
                message: Some(client_packet::Message::Heartbeat(Heartbeat {
                    position: Some(Position { x, y: 2., z: 3. }),
                    desired_room: Some("invalid\ncontrol-realm".into()),
                    sample_sequence: None,
                })),
            }
            .encode_to_vec()
            .into(),
        )
    };
    let events = || {
        bus.published()
            .iter()
            .filter(|(subject, _)| subject == OBSERVATIONS_SUBJECT)
            .map(|(_, bytes)| Observation::decode(bytes).expect("valid statistical observation"))
            .collect::<Vec<_>>()
    };
    let settle = |count| {
        let bus = bus.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                while bus
                    .published()
                    .iter()
                    .filter(|(subject, _)| subject == OBSERVATIONS_SUBJECT)
                    .count()
                    < count
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
        }
    };
    a.send(beat(1.)).await.unwrap();
    settle(1).await;
    b.send(beat(2.)).await.unwrap();
    settle(2).await;
    let observed = events()[0].clone();
    let begin = ProducerRequest::Begin {
        incarnation: observed.incarnation,
        producer: observed.producer,
    };
    let response = bus
        .statistics_control(begin.encode().unwrap())
        .await
        .unwrap();
    let Some(ProducerReply::Active(active)) = ProducerReply::decode(&response) else {
        panic!("connector producer must already be registered")
    };
    assert_eq!(active.incarnation, observed.incarnation);
    assert_eq!(active.producer, observed.producer);
    assert_eq!(active.generation, observed.generation);
    // Replay the wire events through an independently registered Pulse projection.
    let mut pulse =
        catalyst::comms::pulse::statistics::Statistics::with_incarnation(active.incarnation);
    let ProducerReply::Grant(grant) = pulse.control(begin) else {
        panic!("replay producer candidate")
    };
    assert_eq!(grant.incarnation, active.incarnation);
    assert_eq!(grant.producer, active.producer);
    assert_eq!(grant.generation, active.generation);
    assert_eq!(
        pulse.control(ProducerRequest::Confirm(grant.clone())),
        ProducerReply::Active(grant)
    );
    let mut replayed = 0;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 100));
        replayed += 1;
    }
    assert_eq!(pulse.snapshot().peers.len(), 1);
    assert_eq!(pulse.snapshot().peers[0].position[0], 2.);
    a.close(None).await.unwrap();
    settle(3).await;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 200));
        replayed += 1;
    }
    assert!(pulse.snapshot().peers.is_empty());
    assert_eq!(state.registry.authenticated_count(), 1);
    assert_eq!(
        state.enforcement.island_of(&address).as_deref(),
        Some("island-retained")
    );
    b.send(beat(f32::INFINITY)).await.unwrap();
    settle(4).await;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 300));
        replayed += 1;
    }
    assert_eq!(pulse.snapshot().peers[0].position[0], f64::INFINITY);
    let mut replacement = handshake(port, &wallet, &second).await;
    settle(5).await;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 400));
        replayed += 1;
    }
    assert!(
        pulse.snapshot().peers.is_empty(),
        "replaced socket disconnect is still a statistical deletion"
    );
    assert_eq!(state.registry.authenticated_count(), 1);
    assert_eq!(
        state.enforcement.island_of(&address).as_deref(),
        Some("island-retained")
    );
    replacement.send(beat(4.)).await.unwrap();
    settle(6).await;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 500));
        replayed += 1;
    }
    assert_eq!(pulse.snapshot().peers[0].time, 500);
    replacement.close(None).await.unwrap();
    settle(7).await;
    for event in events().into_iter().skip(replayed) {
        assert!(pulse.observe(event, 600));
        replayed += 1;
    }
    assert_eq!(replayed, 7);
    assert!(pulse.snapshot().peers.is_empty());
    tokio::time::timeout(Duration::from_secs(3), async {
        while state.enforcement.island_of(&address).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn source_contract_dedup_compares_received_assignment_bytes() {
    let (port, state, _publisher) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut socket = handshake(port, &wallet, &device).await;
    let link = state
        .registry
        .peer_link(&address, &device.session())
        .unwrap();
    let mut bytes = island("same-fields").encode_to_vec();
    link.send(
        catalyst::comms::archipelago::registry::SocketEvent::IslandChanged(bytes.clone(), None),
    );
    let expected = ServerPacket {
        request_sequence: 0,
        message: Some(server_packet::Message::IslandChanged(island("same-fields"))),
    }
    .encode_to_vec();
    let first = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first, WsMessage::Binary(expected.clone().into()));
    // Distinct received bytes remain eligible even when their decoded output is equal.
    bytes.extend_from_slice(&[0x98, 0x06, 0x01]);
    link.send(
        catalyst::comms::archipelago::registry::SocketEvent::IslandChanged(bytes.clone(), None),
    );
    let frame = tokio::time::timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let WsMessage::Binary(wire) = frame else {
        panic!("binary assignment expected")
    };
    assert_eq!(
        wire.as_ref(),
        expected.as_slice(),
        "output removes unknown fields through decoded ServerPacket serialization"
    );
    link.send(
        catalyst::comms::archipelago::registry::SocketEvent::IslandChanged(bytes.clone(), None),
    );
    assert!(
        recv_island(&mut socket, Duration::from_millis(100))
            .await
            .is_none()
    );
    assert_eq!(state.feed.socket_assignments_written_count(), 2);
    assert_eq!(state.feed.deduplicated_count(), 1);
}

#[tokio::test]
async fn assignment_fifo_crosses_mailbox_validation_and_physical_writer_in_order() {
    use axum::extract::ws::Message;
    use catalyst::comms::archipelago::ws::assignment_test_support::AssignmentWriter;
    let mut writer = AssignmentWriter::new(archipelago::state(test_config(0)).await).await;
    let payloads: Vec<_> = ["A", "B", "C"]
        .into_iter()
        .map(|name| island(name).encode_to_vec())
        .collect();
    for payload in &payloads {
        assert!(writer.send(payload));
    }
    writer.take_for_validation().await;
    assert_eq!(writer.available(), 61);
    assert!(writer.admit().await);
    writer.step().await;
    assert!(
        writer.frames().is_empty(),
        "physical readiness is still held"
    );
    assert!(writer.admit().await);
    // A is in the physical writer, B in its queue, C in the mailbox.
    assert_eq!(writer.available(), 61);
    writer.readiness(true, true);
    writer.step().await;
    assert!(writer.admit().await);
    writer.step().await;
    let frames = writer.frames();
    assert_eq!(frames.len(), 3);
    for (frame, payload) in frames.iter().zip(&payloads) {
        let Message::Binary(bytes) = frame else {
            panic!("assignment frame")
        };
        assert_eq!(
            ServerPacket::decode(bytes.clone()).unwrap().message,
            Some(server_packet::Message::IslandChanged(
                IslandChangedMessage::decode(payload.as_slice()).unwrap()
            ))
        );
    }
    assert_eq!(writer.available(), 64);
    writer.finish().await;
}

#[tokio::test]
async fn assignment_capacity_stays_charged_through_validation_and_physical_flush() {
    use catalyst::comms::archipelago::ws::assignment_test_support::AssignmentWriter;
    let mut writer = AssignmentWriter::new(archipelago::state(test_config(0)).await).await;
    for value in 0..64 {
        assert!(writer.send(&island(&value.to_string()).encode_to_vec()));
    }
    let rejected = island("exact-rejected-bytes").encode_to_vec();
    writer.take_for_validation().await;
    assert!(!writer.send(&rejected));
    assert!(writer.admit().await);
    writer.step().await;
    assert!(!writer.send(&rejected));
    writer.readiness(true, false);
    writer.step().await;
    assert_eq!(writer.frames().len(), 1);
    assert!(
        !writer.send(&rejected),
        "start_send does not release the flush credit"
    );
    writer.readiness(true, true);
    writer.step().await;
    assert_eq!(writer.available(), 1);
    assert!(writer.send(&rejected));
    assert_eq!(writer.available(), 0);
    writer.take_for_validation().await;
    writer.reject_validation();
    assert_eq!(writer.available(), 1);
    writer.finish().await;
    assert_eq!(
        writer.available(),
        64,
        "retirement clears the mailbox and writer"
    );
}

#[tokio::test]
async fn full_assignment_budget_keeps_terminal_kick_and_releases_cancelled_work() {
    use axum::extract::ws::Message;
    use catalyst::comms::archipelago::registry::SocketEvent;
    use catalyst::comms::archipelago::ws::assignment_test_support::AssignmentWriter;
    for partial in [false, true] {
        let mut writer = AssignmentWriter::new(archipelago::state(test_config(0)).await).await;
        for value in 0..64 {
            assert!(writer.send(&island(&value.to_string()).encode_to_vec()));
        }
        assert!(writer.admit().await);
        writer.readiness(partial, false);
        writer.step().await;
        if !partial {
            assert!(writer.owner.send(SocketEvent::Kicked));
        }
        writer.finish().await;
        assert_eq!(writer.available(), 64);
        let frames = writer.frames();
        if partial {
            assert_eq!(
                frames.len(),
                1,
                "a cancelled partial frame cannot drain more output"
            );
        } else {
            assert_eq!(frames.len(), 2);
            let Message::Binary(bytes) = &frames[0] else {
                panic!("terminal kick")
            };
            assert!(matches!(
                ServerPacket::decode(bytes.clone()).unwrap().message,
                Some(server_packet::Message::Kicked(_))
            ));
            assert!(matches!(frames[1], Message::Close(None)));
        }
    }
}

#[tokio::test]
async fn a_suppressed_repeat_does_not_extend_the_original_acceptance_window() {
    let (port, state, _) = start_server(2_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut socket = handshake(port, &wallet, &device).await;
    let assignment = island("original-window");
    route_island(&state, &address, &device.session(), &assignment);
    assert_eq!(
        recv_island(&mut socket, Duration::from_secs(3)).await,
        Some("original-window".into())
    );
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    route_island(&state, &address, &device.session(), &assignment);
    assert!(
        recv_msg(&mut socket, Duration::from_millis(50))
            .await
            .is_none()
    );
    assert_eq!(state.feed.deduplicated_count(), 1);
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    route_island(&state, &address, &device.session(), &assignment);
    assert_eq!(
        recv_island(&mut socket, Duration::from_secs(3)).await,
        Some("original-window".into())
    );
    assert_eq!(state.feed.deduplicated_count(), 1);
}

async fn ping_with_full_mailbox() -> (WsStream, AppState, String) {
    let (port, state, _) = start_server(10_000).await;
    let wallet = PrivateKeySigner::random();
    let address = format!("{:#x}", wallet.address());
    let device = Device::new();
    let mut socket = handshake(port, &wallet, &device).await;
    state.ws_ping_gate.arm();
    socket
        .send(WsMessage::Ping(b"full-mailbox".as_slice().into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), state.ws_ping_gate.entered())
        .await
        .unwrap();
    assert_eq!(
        state.ws_ping_gate.available(),
        64,
        "Welcome must have flushed"
    );
    assert_eq!(state.ws_ping_gate.writer_pending(), 0);
    for index in 0..64 {
        assert_eq!(
            route_island(
                &state,
                &address,
                &device.session(),
                &island(&format!("queued-{index}"))
            ),
            Routed::Delivered
        );
    }
    assert_eq!(state.ws_ping_gate.available(), 0);
    assert_eq!(
        state.ws_ping_gate.writer_pending(),
        0,
        "all credits are in the real mailbox"
    );
    assert_eq!(state.feed.socket_assignments_written_count(), 0);
    assert_eq!(
        route_island(&state, &address, &device.session(), &island("overflow")),
        Routed::Full
    );
    (socket, state, address)
}

#[tokio::test]
async fn production_ping_at_full_mailbox_delivers_pong_and_every_accepted_assignment() {
    let (mut socket, state, address) = ping_with_full_mailbox().await;
    state.ws_ping_gate.release();
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut pong = false;
        let mut assignments = 0;
        while !pong || assignments < 64 {
            match socket.next().await.unwrap().unwrap() {
                WsMessage::Pong(payload) => {
                    assert_eq!(payload.as_ref(), b"full-mailbox");
                    pong = true;
                }
                WsMessage::Binary(bytes) => {
                    let packet = ServerPacket::decode(bytes).unwrap();
                    let Some(server_packet::Message::IslandChanged(assignment)) = packet.message
                    else {
                        panic!("unexpected packet")
                    };
                    assert_eq!(assignment, island(&format!("queued-{assignments}")));
                    assignments += 1;
                }
                frame => panic!("healthy writer must not retire: {frame:?}"),
            }
        }
        while state.ws_ping_gate.available() != 64 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the actual Ping handler must drain its mailbox while Pong waits for capacity");
    assert!(state.registry.has_peer(&address));
    assert_eq!(state.feed.socket_assignments_written_count(), 64);
    assert_eq!(state.feed.dropped_close_count(), 0);
    socket.close(None).await.unwrap();
}

#[tokio::test]
async fn production_full_mailbox_ping_preserves_kick_restart_and_retirement() {
    for terminal in ["kick", "restart", "retire"] {
        let (mut socket, state, address) = ping_with_full_mailbox().await;
        match terminal {
            "kick" => {
                assert_eq!(state.registry.kick(&address), 1);
            }
            "restart" => state.restart.cancel(),
            "retire" => state.registry.sessions_of(&address)[0].close(),
            _ => unreachable!(),
        }
        state.ws_ping_gate.release();
        tokio::time::timeout(Duration::from_secs(3), async {
            let mut kicked = false;
            loop {
                match socket.next().await.unwrap().unwrap() {
                    WsMessage::Pong(_) => {}
                    WsMessage::Binary(bytes) => {
                        assert_eq!(terminal, "kick");
                        assert!(matches!(
                            ServerPacket::decode(bytes).unwrap().message,
                            Some(server_packet::Message::Kicked(_))
                        ));
                        kicked = true;
                    }
                    WsMessage::Close(frame) => {
                        if terminal == "restart" {
                            assert_eq!(u16::from(frame.unwrap().code), 1012);
                        }
                        assert_eq!(kicked, terminal == "kick");
                        break;
                    }
                    frame => panic!("unexpected terminal frame: {frame:?}"),
                }
            }
            while state.registry.has_peer(&address) || state.ws_ping_gate.available() != 64 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("terminal handling must preempt the full mailbox/Pong wait");
        assert_eq!(state.feed.socket_assignments_written_count(), 0);
        assert_eq!(state.feed.dropped_close_count(), 0);
    }
}
