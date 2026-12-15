use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context as _;
use prost::Message as _;
use sha2::{Digest, Sha256};

use crate::protocol::pulse::decentraland::pulse::{
    ClientMessage, EmoteStopReason, HandshakeResponse, PlayerInitialState, SceneAnimation,
    SceneListenerAoi, SceneListenerHandshakeRequest, SceneListenerUpdate, ServerMessage,
    client_message, server_message,
};
use crate::protocol::realm::{DEFAULT_MAX_REALM_LENGTH, realm_within_limit};
use crate::pulse::handshake::{VerifiedHandshake, verify_handshake_bytes};
use crate::pulse::hardening::{
    BanList, CorruptedPacketLimiter, DEFAULT_DISCRETE_BURST, DEFAULT_DISCRETE_RATE_PER_SEC,
    DEFAULT_INPUT_BURST, DEFAULT_INPUT_MAX_HZ, DEFAULT_MAX_CONCURRENT_PRE_AUTH_PER_IP,
    DEFAULT_MAX_EMOTE_DURATION_MS, DEFAULT_MAX_HANDSHAKE_ATTEMPTS, DEFAULT_PRE_AUTH_BUDGET,
    DEFAULT_SCENE_LISTENER_MAX_PARCELS, DisconnectReason, GameplayRateLimiter,
    HandshakeAttemptPolicy, HandshakeReplayPolicy, PreAuthAdmission, ReplayRejection,
    SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES, SCENE_LISTENER_REALM_BUDGET_COST,
};
use crate::pulse::interest::{
    ParcelEncoder, ParcelEncoderOptions, SPATIAL_GRID_CELL_SIZE, SceneListenerCellMapper,
    SceneListenerState, SpatialAreaOfInterest, SpatialAreaOfInterestOptions,
};
use crate::pulse::ip_limiter::{IpLimiter, IpLimiterOptions};
use crate::pulse::realm_grids::RealmSpatialGrids;
use crate::pulse::simulation::{
    HandshakeProtocol, OutgoingMessage, PacketMode, PeerConnectionState, PeerSimulation, PeerState,
};
use crate::pulse::snapshot::{
    ChangeMoment, EmoteInput, IdentityBoard, PeerSnapshotPublisher, ProfileBoard,
    SceneAnimationState, SceneContentTable, SnapshotBoard, TickBoards,
};
use crate::pulse::transport::webtransport::{WtConfig, WtHost};
use crate::pulse::transport::{Event, Host, HostConfig, Packet, Transports};
mod application;
mod avatar_admission;
pub mod inspection;
mod population;
pub(crate) use avatar_admission::HttpAvatarAuthority;
use avatar_admission::{AvatarAdmissions, Placement, Update as AvatarUpdate};
pub use avatar_admission::{AvatarAuthority, Verdict as AvatarAdmissionVerdict};

pub mod channel {

    pub const RELIABLE: u8 = 0;

    pub const UNRELIABLE_SEQUENCED: u8 = 1;

    pub const UNRELIABLE_UNSEQUENCED: u8 = 2;
}

pub const DEFAULT_SIMULATION_STEPS: [u32; 3] = [50, 100, 200];

pub const DEFAULT_RING_CAPACITY: usize = 20;

pub const ENET_CAPACITY_U32: u32 = 4095;
pub const ENET_CAPACITY: usize = ENET_CAPACITY_U32 as usize;
pub const WT_CAPACITY: usize = 4096;
pub(super) const PEER_SLOT_CAPACITY: usize = ENET_CAPACITY + WT_CAPACITY;
pub(super) const DEFAULT_MAX_PEERS: usize = ENET_CAPACITY;

const _: () = assert!(PEER_SLOT_CAPACITY <= u16::MAX as usize);

pub const FEATURE_DELTA_BATCH: u32 = 1 << 0;
pub const FEATURE_DELTA_BATCH_BASELINE: u32 = 1 << 1;
pub const FEATURE_DELTA_BATCH_DICTIONARY: u32 = 1 << 2;
pub const FEATURE_APPLICATION_RELAY: u32 = 1 << 3;
pub const FEATURE_DELTA_BATCH_SAMPLE_TICK: u32 = 1 << 4;
/// The peer reads the scene-driven animation of the subjects it observes: `SceneAnimation` in a
/// full state, the `SceneAnimationChange` list of a delta, and `SceneContentKey`. A peer without
/// it is sent none of the three.
pub const FEATURE_SCENE_ANIMATION: u32 = 1 << 5;
pub const SERVER_FEATURES: u32 = FEATURE_DELTA_BATCH
    | FEATURE_DELTA_BATCH_BASELINE
    | FEATURE_DELTA_BATCH_DICTIONARY
    | FEATURE_DELTA_BATCH_SAMPLE_TICK
    | FEATURE_SCENE_ANIMATION;

fn grantable_features(features: u32) -> u32 {
    if features & (FEATURE_DELTA_BATCH_BASELINE | FEATURE_DELTA_BATCH_DICTIONARY) == 0 {
        features & !FEATURE_DELTA_BATCH_SAMPLE_TICK
    } else {
        features
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Reply(ServerMessage),

    Authenticated {
        wallet: String,
        session: String,
        duplicate_of: Option<u32>,
        initial_state: Option<Box<PlayerInitialState>>,
        features: u32,
    },

    AuthenticatedListener {
        wallet: String,
        session: String,
        duplicate_of: Option<u32>,
        listener: Arc<SceneListenerState>,
        scope: Option<Arc<crate::pulse::listener_grant::ListenerScope>>,
        features: u32,
    },

    Application(client_message::Message),

    Applied,

    Reject {
        reply: Option<ServerMessage>,
        reason: DisconnectReason,
    },

    Ignore,
}

struct Admitted {
    wallet: String,
    session: String,
    duplicate_of: Option<u32>,
}

enum Admission {
    Ok(Admitted),
    Deny(Box<Action>),
}

/// What a peer may send while its handshake answer waits for the replay journal. A peer that
/// sends more is refused once the answer is released, and nothing more of it is kept.
const MAX_HELD_PACKETS: usize = 64;
const MAX_HELD_BYTES: usize = 16 * 1024;

/// A handshake outcome held until the replay journal has synced every job up to `journaled`,
/// with the packets its peer sent meanwhile, replayed in order once it is applied.
#[derive(Debug)]
struct HeldHandshake {
    journaled: u64,
    peer: u32,
    action: Action,
    now: u32,
    packets: Vec<HeldPacket>,
    held_bytes: usize,
    overflowed: bool,
}

#[derive(Debug)]
struct HeldPacket {
    channel: u8,
    data: Vec<u8>,
    now_ms: i64,
    now: u32,
}

fn scene_listener_max_parcels_from_env() -> usize {
    std::env::var("PULSE_SCENE_LISTENER_MAX_PARCELS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_SCENE_LISTENER_MAX_PARCELS)
}

fn handshake_response(success: bool, error: Option<String>) -> ServerMessage {
    ServerMessage {
        message: Some(server_message::Message::Handshake(HandshakeResponse {
            success,
            error,
            protocol_features: SERVER_FEATURES,
            application_relay_nonce: Vec::new(),
        })),
    }
}

fn top_level_has_arm(mut data: &[u8], first: u64, last: u64) -> bool {
    use prost::encoding::{DecodeContext, decode_key, skip_field};
    while !data.is_empty() {
        let Ok((tag, wire)) = decode_key(&mut data) else {
            return false;
        };
        if (first..=last).contains(&u64::from(tag)) {
            return true;
        }
        if skip_field(wire, tag, &mut data, DecodeContext::default()).is_err() {
            return false;
        }
    }
    false
}

mod validate {
    use crate::protocol::pulse::decentraland::pulse::{
        PlayerState, SceneAnimation, SceneContentRegistration, TeleportRequest,
    };
    use crate::pulse::interest::ParcelEncoder;
    use crate::pulse::messages::spec;

    /// Longest scene or content hash a registered scene file may have, in bytes. A content
    /// identifier is well under it; a preview scene's hash, which encodes the file's absolute
    /// path, can run to a few hundred bytes.
    pub const MAX_SCENE_CONTENT_HASH_BYTES: usize = 512;
    /// Most sounds one input may trigger.
    pub const MAX_SCENE_ANIMATION_SOUNDS: usize = 8;

    pub fn player_state(state: &PlayerState, encoder: &ParcelEncoder) -> bool {
        encoder.is_valid_index(state.parcel_index)
            && state.are_quantized_fields_in_range()
            && state.scene_animation.as_ref().is_none_or(scene_animation)
    }

    /// Every code within its field's range and the seek finite, so the held state compares and
    /// relays as sent.
    pub fn scene_animation(anim: &SceneAnimation) -> bool {
        let within = |code: Option<u32>, max: u32| code.is_none_or(|code| code <= max);
        within(anim.speed, spec::SCENE_ANIMATION_SPEED.max_code())
            && within(
                anim.transition_seconds,
                spec::SCENE_ANIMATION_TRANSITION.max_code(),
            )
            && within(anim.tilt_pitch, spec::SCENE_ANIMATION_TILT.max_code())
            && within(anim.tilt_roll, spec::SCENE_ANIMATION_TILT.max_code())
            && anim.sounds.len() <= MAX_SCENE_ANIMATION_SOUNDS
            && anim.playback_time.is_none_or(f32::is_finite)
    }

    pub fn scene_content(registration: &SceneContentRegistration) -> bool {
        let hash_ok = |hash: &str| !hash.is_empty() && hash.len() <= MAX_SCENE_CONTENT_HASH_BYTES;
        hash_ok(&registration.scene_hash) && hash_ok(&registration.content_hash)
    }

    pub fn teleport(req: &TeleportRequest, encoder: &ParcelEncoder) -> bool {
        !req.realm.is_empty()
            && encoder.is_valid_index(req.parcel_index)
            && req.are_quantized_fields_in_range()
    }

    pub fn emote_duration(duration_ms: Option<u32>, max_duration_ms: u32) -> bool {
        max_duration_ms == 0 || duration_ms.is_none_or(|duration| duration <= max_duration_ms)
    }
}

pub struct PulseServer {
    pub peers: HashMap<u32, PeerState>,
    pub board: SnapshotBoard,
    scene_content: SceneContentTable,
    pub grids: RealmSpatialGrids,
    pub encoder: ParcelEncoder,
    pub cell_mapper: SceneListenerCellMapper,
    pub aoi: SpatialAreaOfInterest,
    pub identity: IdentityBoard,
    pub profiles: ProfileBoard,
    pub simulation: PeerSimulation,

    pub replay_policy: HandshakeReplayPolicy,
    /// Handshake outcomes waiting for their replay record to be durable, in journal order.
    held_handshakes: std::collections::VecDeque<HeldHandshake>,

    pub application_relay: Option<crate::pulse::application_relay::ApplicationRelay>,
    avatar_admissions: Option<AvatarAdmissions>,
    avatar_departures: Vec<OutgoingMessage>,

    pub ban_list: BanList,
    pub ban_snapshots: Option<tokio::sync::watch::Receiver<Option<Vec<String>>>>,

    pub attempt_policy: HandshakeAttemptPolicy,

    // Keep the transport reservation after early application cleanup, until the
    // driver actually releases the peer ID.
    admitted_connections: HashSet<u32>,
    pub(super) max_admitted_connections: usize,
    pre_auth: PreAuthAdmission,

    pub max_emote_duration_ms: u32,

    pub corrupted_limiter: CorruptedPacketLimiter,

    pub gameplay_limiter: GameplayRateLimiter,

    pub max_realm_length: usize,

    pub max_scene_listener_parcels: usize,

    /// Wallets (lowercase) that may hold a scene listener without a grant; `None` admits any
    /// authenticated wallet and is for embedded use only.
    pub scene_listener_wallets: Option<HashSet<String>>,

    /// Authenticated host wallets eligible for the scene-listener parcel budget exemption, which
    /// a granted listener also gets.
    pub(super) authoritative_listener_wallets: HashSet<String>,

    /// Addresses (lowercase) whose signature a scene-listener grant may carry; empty refuses
    /// every grant.
    pub scene_listener_grant_signers: HashSet<String>,

    /// Granted listeners by peer, with the unix ms past which their grant no longer holds.
    listener_grant_deadlines: HashMap<u32, i64>,

    /// Live connection limits and trusted source IPs. The whitelist also exempts the parcel
    /// budget and is read on every listener announcement, including established sessions.
    pub ip_limiter_options: IpLimiterOptions,
    pub ip_limiter: IpLimiter,
    pub flag_snapshots: Option<tokio::sync::watch::Receiver<IpLimiterOptions>>,

    pub scene_listener_forbidden_drops: u64,

    /// `None` leaves every cluster path -- pass, board, publisher -- entirely out of the loop,
    /// which is what `PULSE_CLUSTERS_ENABLED=0` buys: not a tracker publishing nothing.
    pub clusters: Option<crate::pulse::cluster::ClusterTracker>,

    /// Where the member pass hands this server's native members. Set whenever a broker is
    /// configured, whether or not clustering runs; `None` leaves the member pass out of the
    /// loop.
    pub population: Option<Arc<dyn crate::pulse::cluster::feed::ClusterFeedPublisher>>,

    tick_counter: u32,
}

impl Default for PulseServer {
    fn default() -> Self {
        Self::new()
    }
}

impl PulseServer {
    pub fn new() -> Self {
        Self::with_config(
            PEER_SLOT_CAPACITY,
            DEFAULT_RING_CAPACITY,
            &DEFAULT_SIMULATION_STEPS,
            false,
        )
    }

    /// Replaces the pre-auth admission limits. For a server that has admitted no connection yet:
    /// the replacement starts with nothing in flight.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_pre_auth_limits(mut self, per_ip_cap: i64, global_budget: i64) -> Self {
        self.pre_auth = PreAuthAdmission::new(per_ip_cap, global_budget);
        self
    }

    pub fn with_config(
        max_peers: usize,
        ring_capacity: usize,
        simulation_steps: &[u32],
        resync_with_delta: bool,
    ) -> Self {
        let grids = RealmSpatialGrids::new(SPATIAL_GRID_CELL_SIZE, max_peers);
        let encoder = ParcelEncoder::new(ParcelEncoderOptions::default());
        let cell_mapper = SceneListenerCellMapper::new(&grids, &encoder);
        Self {
            peers: HashMap::new(),
            board: SnapshotBoard::new(max_peers, ring_capacity),
            scene_content: SceneContentTable::default(),
            grids,
            encoder,
            cell_mapper,
            aoi: SpatialAreaOfInterest::new(SpatialAreaOfInterestOptions::default()),
            identity: IdentityBoard::new(max_peers),
            profiles: ProfileBoard::new(max_peers),
            simulation: PeerSimulation::new(simulation_steps, resync_with_delta),

            replay_policy: HandshakeReplayPolicy::new(
                true,
                crate::pulse::handshake::MAX_TIMESTAMP_SKEW_MS,
                max_peers,
            ),
            held_handshakes: std::collections::VecDeque::new(),
            application_relay: None,
            avatar_admissions: None,
            avatar_departures: Vec::new(),
            ban_list: BanList::new(),
            ban_snapshots: None,
            attempt_policy: HandshakeAttemptPolicy::new(DEFAULT_MAX_HANDSHAKE_ATTEMPTS),
            admitted_connections: HashSet::new(),
            max_admitted_connections: DEFAULT_MAX_PEERS,
            pre_auth: PreAuthAdmission::new(
                DEFAULT_MAX_CONCURRENT_PRE_AUTH_PER_IP,
                DEFAULT_PRE_AUTH_BUDGET,
            ),
            max_emote_duration_ms: DEFAULT_MAX_EMOTE_DURATION_MS,
            corrupted_limiter: CorruptedPacketLimiter::new(
                crate::pulse::hardening::DEFAULT_CORRUPT_MAX_PER_MINUTE,
                crate::pulse::hardening::DEFAULT_CORRUPT_BURST,
            ),
            gameplay_limiter: GameplayRateLimiter::new(
                DEFAULT_INPUT_MAX_HZ,
                DEFAULT_INPUT_BURST,
                DEFAULT_DISCRETE_RATE_PER_SEC,
                DEFAULT_DISCRETE_BURST,
            ),
            max_realm_length: DEFAULT_MAX_REALM_LENGTH,
            max_scene_listener_parcels: scene_listener_max_parcels_from_env(),
            scene_listener_wallets: None,
            authoritative_listener_wallets: HashSet::new(),
            scene_listener_grant_signers: HashSet::new(),
            listener_grant_deadlines: HashMap::new(),
            ip_limiter_options: IpLimiterOptions::default(),
            ip_limiter: IpLimiter::default(),
            flag_snapshots: None,
            scene_listener_forbidden_drops: 0,
            clusters: None,
            population: None,
            tick_counter: 0,
        }
    }

    pub fn dispatch(
        &mut self,
        peer: u32,
        channel: u8,
        data: &[u8],
        now_ms: i64,
        now: u32,
    ) -> Action {
        if data.len() > 4096 && top_level_has_arm(data, 12, 14) {
            return self.reject_gameplay(peer, DisconnectReason::PacketCorrupted);
        }
        // Reserved V4 Hello/Auth arms must never enter legacy admission, even when
        // a frame also contains a valid legacy handshake.
        if top_level_has_arm(data, 20, 21) {
            return self.reject_gameplay(peer, DisconnectReason::InvalidHandshakeField);
        }
        let Ok(msg) = ClientMessage::decode(data) else {
            if self
                .corrupted_limiter
                .register_and_check_exhausted(peer, now)
            {
                return self.reject_gameplay(peer, DisconnectReason::PacketCorrupted);
            }
            return Action::Ignore;
        };
        let Some(inner) = msg.message else {
            return Action::Ignore;
        };

        let protocol = match &inner {
            client_message::Message::Handshake(_)
            | client_message::Message::SceneListenerHandshake(_) => Some(HandshakeProtocol::Legacy),
            _ => None,
        };
        if let Some(protocol) = protocol {
            let Some(state) = self.peers.get_mut(&peer) else {
                return Action::Ignore;
            };
            if state
                .handshake_protocol
                .is_some_and(|selected| selected != protocol)
            {
                state.connection_state = PeerConnectionState::PendingDisconnect;
                return Action::Reject {
                    reply: None,
                    reason: DisconnectReason::InvalidHandshakeField,
                };
            }
            state.handshake_protocol = Some(protocol);
        }

        let is_handshake = matches!(
            inner,
            client_message::Message::Handshake(_)
                | client_message::Message::SceneListenerHandshake(_)
        );
        let fingerprint = is_handshake.then(|| <[u8; 32]>::from(Sha256::digest(data)));
        if is_handshake
            && self.is_authenticated(peer)
            && self.peers[&peer].handshake_fingerprint == fingerprint
        {
            return Action::Reply(handshake_response(true, None));
        }

        if matches!(
            inner,
            client_message::Message::ApplicationJoin(_)
                | client_message::Message::ApplicationLeave(_)
                | client_message::Message::ApplicationSend(_)
        ) {
            if !self.is_authenticated(peer)
                || self.peers[&peer].features & FEATURE_APPLICATION_RELAY == 0
            {
                return Action::Ignore;
            }
            let reliable = !matches!(&inner, client_message::Message::ApplicationSend(send) if send.unreliable);
            if reliable && channel != channel::RELIABLE {
                return Action::Ignore;
            }
            return Action::Application(inner);
        }

        if self.is_scene_listener(peer)
            && !matches!(
                inner,
                client_message::Message::Resync(_)
                    | client_message::Message::SceneListenerUpdate(_)
            )
        {
            self.scene_listener_forbidden_drops =
                self.scene_listener_forbidden_drops.wrapping_add(1);
            crate::pulse::metrics::scene_listener_forbidden_dropped();
            return Action::Ignore;
        }

        let action = match inner {
            client_message::Message::Handshake(req) => self.handle_handshake(peer, req, now_ms),
            client_message::Message::SceneListenerHandshake(req) => {
                self.handle_scene_listener_handshake(peer, req, now_ms)
            }
            client_message::Message::SceneListenerUpdate(req) => {
                self.handle_scene_listener_update(peer, req, now)
            }
            other => {
                if !self.is_authenticated(peer) {
                    return Action::Ignore;
                }
                self.apply_gameplay(peer, now, other)
            }
        };
        if matches!(
            action,
            Action::Authenticated { .. } | Action::AuthenticatedListener { .. }
        ) {
            self.peers
                .get_mut(&peer)
                .expect("admitted peer exists")
                .handshake_fingerprint = fingerprint;
        }
        action
    }

    fn is_scene_listener(&self, peer: u32) -> bool {
        self.peers
            .get(&peer)
            .map(|s| s.connection_state == PeerConnectionState::Authenticated && s.is_listener())
            .unwrap_or(false)
    }

    fn handle_handshake(
        &mut self,
        peer: u32,
        req: crate::protocol::pulse::decentraland::pulse::HandshakeRequest,
        now_ms: i64,
    ) -> Action {
        crate::pulse::metrics::handshake("legacy", "player_attempt");
        if self.is_authenticated(peer) {
            return Action::Ignore;
        }

        let admitted = match self.verify_and_admit(peer, &req.auth_chain, now_ms) {
            Admission::Ok(a) => a,
            Admission::Deny(action) => return *action,
        };

        if let Some(init) = req.initial_state.as_ref()
            && !self.validate_handshake_initial_state(init)
        {
            if let Some(state) = self.peers.get_mut(&peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
            return Action::Reject {
                reply: Some(handshake_response(
                    false,
                    Some("Invalid initial state".into()),
                )),
                reason: DisconnectReason::InvalidHandshakeField,
            };
        }

        Action::Authenticated {
            wallet: admitted.wallet,
            session: admitted.session,
            duplicate_of: admitted.duplicate_of,
            initial_state: req.initial_state.map(Box::new),
            features: grantable_features(req.protocol_features & SERVER_FEATURES),
        }
    }

    fn verify_and_admit(&mut self, peer: u32, auth_chain: &[u8], now_ms: i64) -> Admission {
        if self.peers.get(&peer).map(|state| state.connection_state)
            != Some(PeerConnectionState::PendingAuth)
        {
            return Admission::Deny(Box::new(Action::Ignore));
        }

        if let Some(state) = self.peers.get_mut(&peer) {
            match self
                .attempt_policy
                .try_record_attempt(state.handshake_attempts)
            {
                Some(next) => state.handshake_attempts = next,
                None => {
                    state.connection_state = PeerConnectionState::PendingDisconnect;
                    return Admission::Deny(Box::new(Action::Reject {
                        reply: None,
                        reason: DisconnectReason::AuthFailed,
                    }));
                }
            }
        }

        let verified = match verify_handshake_bytes(auth_chain, now_ms) {
            Ok(v) => v,
            Err(e) => {
                return Admission::Deny(Box::new(Action::Reply(handshake_response(
                    false,
                    Some(e.message()),
                ))));
            }
        };
        let VerifiedHandshake {
            user_address,
            session,
            timestamp,
        } = verified;

        if self.ban_list.is_banned(&user_address) {
            if let Some(state) = self.peers.get_mut(&peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
            return Admission::Deny(Box::new(Action::Reject {
                reply: Some(handshake_response(false, Some("banned".into()))),
                reason: DisconnectReason::Banned,
            }));
        }

        // Trusted infrastructure is not held to the per-source share of the replay table; its
        // handshakes share the one whitelisted bucket instead.
        let ip = self
            .peers
            .get(&peer)
            .and_then(|state| state.ip.as_deref())
            .filter(|ip| !self.ip_limiter_options.whitelist.contains(ip))
            .map(str::to_string);
        match self.replay_policy.try_admit(
            now_ms,
            ip.as_deref(),
            &user_address,
            &timestamp,
        ) {
            Ok(()) => {}
            Err(ReplayRejection::Forgotten) => {
                return Admission::Deny(Box::new(Action::Reply(handshake_response(
                    false,
                    Some(
                        "timestamp is older than this server accepts; sign a new handshake".into(),
                    ),
                ))))
            }
            Err(ReplayRejection::FutureDated) => {
                return Admission::Deny(Box::new(Action::Reply(handshake_response(
                    false,
                    Some(
                        "timestamp is too far ahead of this server; synchronize the clock and sign a new handshake"
                            .into(),
                    ),
                ))))
            }
            Err(rejection) => {
                if let Some(state) = self.peers.get_mut(&peer) {
                    state.connection_state = PeerConnectionState::PendingDisconnect;
                }
                return Admission::Deny(Box::new(Action::Reject {
                    reply: None,
                    reason: match rejection {
                        ReplayRejection::Capacity | ReplayRejection::Storage => {
                            DisconnectReason::ServerFull
                        }
                        ReplayRejection::SourceQuota => {
                            crate::pulse::metrics::handshake("legacy", "replay_source_quota");
                            tracing::debug!(
                                source = crate::shared::client_ip::source_key(ip.as_deref().unwrap_or_default()),
                                "Pulse handshake refused: source holds its replay-table quota"
                            );
                            DisconnectReason::PreAuthIpLimitExhausted
                        }
                        ReplayRejection::WhitelistedQuota => {
                            crate::pulse::metrics::handshake("legacy", "replay_whitelisted_quota");
                            tracing::debug!(
                                "Pulse handshake refused: whitelisted sources hold their replay-table quota"
                            );
                            DisconnectReason::PreAuthBudgetExhausted
                        }
                        // A retryable pre-auth refusal: the wallet's entries leave the table
                        // within two freshness windows, and its client is then admitted again.
                        ReplayRejection::WalletQuota => {
                            crate::pulse::metrics::handshake("legacy", "replay_wallet_quota");
                            tracing::debug!(
                                "Pulse handshake refused: wallet holds its replay-table quota"
                            );
                            DisconnectReason::PreAuthBudgetExhausted
                        }
                        _ => DisconnectReason::HandshakeReplayRejected,
                    },
                }));
            }
        }

        let duplicate_of = self
            .identity
            .peer_by_wallet(&user_address)
            .filter(|p| *p != peer);
        Admission::Ok(Admitted {
            wallet: user_address,
            session,
            duplicate_of,
        })
    }

    fn handle_scene_listener_handshake(
        &mut self,
        peer: u32,
        req: SceneListenerHandshakeRequest,
        now_ms: i64,
    ) -> Action {
        crate::pulse::metrics::handshake("legacy", "listener_attempt");
        if self.peers.get(&peer).map(|s| s.connection_state)
            != Some(PeerConnectionState::PendingAuth)
        {
            return Action::Ignore;
        }

        let admitted = match self.verify_and_admit(peer, &req.auth_chain, now_ms) {
            Admission::Ok(a) => a,
            Admission::Deny(action) => return *action,
        };

        // A configured listener keeps its unscoped session and any grant it sends is ignored;
        // anyone else is admitted only by a valid grant, which scopes the session.
        let wallet = admitted.wallet.to_ascii_lowercase();
        let configured = self.authoritative_listener_wallets.contains(&wallet)
            || self
                .scene_listener_wallets
                .as_ref()
                .is_some_and(|allowed| allowed.contains(&wallet));
        let scope = match &req.grant {
            _ if configured => None,
            Some(grant) => match crate::pulse::listener_grant::verify(
                grant,
                &self.scene_listener_grant_signers,
                &admitted.session.to_ascii_lowercase(),
                now_ms,
                &self.encoder,
            ) {
                Ok(scope) => Some(Arc::new(scope)),
                Err(error) => {
                    crate::pulse::metrics::handshake("legacy", error.label());
                    return self
                        .reject_gameplay(peer, DisconnectReason::SceneListenerGrantRejected);
                }
            },
            None if self.scene_listener_wallets.is_some() => {
                crate::pulse::metrics::handshake("legacy", "listener_not_allowed");
                return self.reject_gameplay(peer, DisconnectReason::AuthFailed);
            }
            None => None,
        };

        // before pricing: an AoI outside the grant is the grant's refusal, not a field's
        if scope.as_ref().is_some_and(|scope| !scope.admits(&req.aoi)) {
            crate::pulse::metrics::handshake("legacy", "grant_out_of_scope");
            return self.reject_gameplay(peer, DisconnectReason::SceneListenerGrantRejected);
        }

        // as on updates: the grant's area, not the parcel budget, bounds the work, so an AoI
        // that repeats granted parcels past it is refused
        if scope
            .as_ref()
            .is_some_and(|scope| scope.overlap(&req.aoi) > scope.parcels())
        {
            crate::pulse::metrics::handshake("legacy", "grant_overlap_over_area");
            return self.reject_gameplay(peer, DisconnectReason::InvalidSceneListenerField);
        }

        let enforce_budget =
            self.enforces_listener_budget(peer, Some(&admitted.wallet), scope.is_some(), &req.aoi);
        let Some(listener) = self.build_listener(&req.aoi, enforce_budget) else {
            if let Some(state) = self.peers.get_mut(&peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
            return Action::Reject {
                reply: None,
                reason: DisconnectReason::InvalidHandshakeField,
            };
        };

        if !self
            .ip_limiter
            .reclassify_listener(peer, &self.ip_limiter_options)
        {
            if let Some(state) = self.peers.get_mut(&peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
            return Action::Reject {
                reply: None,
                reason: DisconnectReason::SceneListenerIpLimitExceeded,
            };
        }
        Action::AuthenticatedListener {
            wallet: admitted.wallet,
            session: admitted.session,
            duplicate_of: admitted.duplicate_of,
            listener: Arc::new(listener),
            scope,
            features: grantable_features(req.protocol_features & SERVER_FEATURES),
        }
    }

    /// Reassigns a scene listener's AoI in place: the connection and identity stay, only the
    /// descriptor is swapped, and the simulation reads it afresh every tick so the new set is in
    /// force on the next one. Subjects the listener dropped stop being collected and age out
    /// through the ordinary stale-view sweep, exactly like a player walking out of range.
    fn handle_scene_listener_update(
        &mut self,
        peer: u32,
        req: SceneListenerUpdate,
        now: u32,
    ) -> Action {
        if !self.is_authenticated(peer) {
            return Action::Ignore;
        }
        if !self.is_scene_listener(peer) {
            self.scene_listener_forbidden_drops =
                self.scene_listener_forbidden_drops.wrapping_add(1);
            crate::pulse::metrics::scene_listener_forbidden_dropped();
            return Action::Ignore;
        }
        if !self.gameplay_limiter.try_accept_discrete(peer, now) {
            return self.reject_gameplay(peer, DisconnectReason::DiscreteEventRateExceeded);
        }

        let (scope, wallet) = match self.peers.get(&peer) {
            Some(state) => (
                state.scene_listener_scope.clone(),
                state.wallet_id.as_deref(),
            ),
            None => (None, None),
        };
        let enforce_budget = self.enforces_listener_budget(peer, wallet, scope.is_some(), &req.aoi);
        let aoi = match &scope {
            Some(scope) => {
                // clipping costs what the AoI overlaps, which disjoint rects keep within the
                // grant's area
                if !self.listener_aoi_priced(&req.aoi, enforce_budget)
                    || scope.overlap(&req.aoi) > scope.parcels()
                {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidSceneListenerField);
                }
                let (clipped, cut) = scope.clip(&req.aoi);
                if cut {
                    crate::pulse::metrics::scene_listener_aoi_clipped();
                }
                clipped
            }
            None => req.aoi,
        };
        let updated = if aoi.is_empty() && scope.is_some() {
            // clipped to nothing: observes nothing
            Some(SceneListenerState::new(
                HashMap::new(),
                std::collections::HashSet::new(),
            ))
        } else {
            self.build_listener(&aoi, enforce_budget)
        };
        let Some(updated) = updated else {
            return self.reject_gameplay(peer, DisconnectReason::InvalidSceneListenerField);
        };

        let Some(state) = self.peers.get_mut(&peer) else {
            return Action::Ignore;
        };
        let (previous_parcel_count, previous_realm_count) = state
            .scene_listener
            .as_ref()
            .map(|l| (l.parcel_count(), l.realm_count()))
            .unwrap_or((0, 0));
        let parcel_count = updated.parcel_count();
        let realm_count = updated.realm_count();
        let cell_count = updated.cell_count();
        tracing::debug!(
            peer,
            realms = ?updated.parcels_by_realm.keys().collect::<Vec<_>>(),
            "scene listener now observes"
        );
        state.scene_listener = Some(Arc::new(updated));

        crate::pulse::metrics::scene_listener_parcels(parcel_count);
        tracing::info!(
            peer,
            parcel_count,
            realm_count,
            cell_count,
            previous_parcel_count,
            previous_realm_count,
            "scene listener reassigned its AoI"
        );
        Action::Applied
    }

    /// Shared gate for both scene-listener announcements. Every realm is checked and every rect
    /// bounds-checked and priced before that realm's rects are expanded, so a rejected
    /// announcement buys no expansion work on its way out; the budget spans the whole
    /// announcement, realms and parcels alike, so neither can be bought by adding more of the
    /// other. Overlapping rects are budgeted by sum, not union. The second pass also takes the
    /// covering grid cells off each rect, the only point that holds both a rect and its set.
    /// Parcel expansion stops once a realm's union already covers the world, but its cell cover
    /// never does: the cover is O(covered cells) rather than O(area), and running it for every
    /// rect is what keeps the cell set independent of rect order. No test can hold that ordering:
    /// a rect behind a world-covering union only ever contributes cells the union already holds,
    /// so moving `add_covering_cells` after the `continue` stays invisible in a single world.
    /// With `enforce_budget` false both charges, per realm and per rect area, are waived and every
    /// other rule still applies. For a trusted IP or the authoritative host, the AoI size ceiling,
    /// the presize clamp and the world-coverage stop then bound the expansion. A granted update
    /// arrives clipped, and its pieces may encode far past that ceiling: its caller's check that
    /// the AoI's overlap with the grant is at most the grant's area bounds it instead.
    fn build_listener(
        &self,
        aoi: &[SceneListenerAoi],
        enforce_budget: bool,
    ) -> Option<SceneListenerState> {
        if !self.listener_aoi_priced(aoi, enforce_budget) {
            return None;
        }

        let world_parcels = usize::try_from(self.encoder.max_index_exclusive()).unwrap_or(0);
        let mut parcels_by_realm: HashMap<String, std::collections::HashSet<i32>> =
            HashMap::with_capacity(aoi.len());
        let mut cell_keys = std::collections::HashSet::new();

        for realm_aoi in aoi {
            let realm = &realm_aoi.realm;
            let realm_area: i64 = realm_aoi
                .parcel_rects
                .iter()
                .map(crate::pulse::listener_grant::area)
                .sum();

            let mut parcels = std::collections::HashSet::with_capacity(
                usize::try_from(realm_area).map_or(world_parcels, |a| a.min(world_parcels)),
            );
            for r in &realm_aoi.parcel_rects {
                self.cell_mapper.add_covering_cells(
                    &mut cell_keys,
                    r.min_x,
                    r.min_z,
                    r.max_x,
                    r.max_z,
                );
                if parcels.len() >= world_parcels {
                    continue;
                }
                for z in r.min_z..=r.max_z {
                    for x in r.min_x..=r.max_x {
                        parcels.insert(self.encoder.encode(x, z));
                    }
                }
            }
            parcels_by_realm.insert(realm.clone(), parcels);
        }

        Some(SceneListenerState::new(parcels_by_realm, cell_keys))
    }

    /// Every realm and rect of an announcement valid, and the whole priced within the budget
    /// (waived with `enforce_budget` false), before any expansion work.
    fn listener_aoi_priced(&self, aoi: &[SceneListenerAoi], enforce_budget: bool) -> bool {
        if aoi.is_empty() {
            return false;
        }
        let max_budget = i64::try_from(self.max_scene_listener_parcels).unwrap_or(i64::MAX);
        let realm_cost = i64::try_from(SCENE_LISTENER_REALM_BUDGET_COST).unwrap_or(i64::MAX);
        let mut budget: i64 = 0;
        let mut realms = std::collections::HashSet::with_capacity(aoi.len());
        for realm_aoi in aoi {
            let realm = &realm_aoi.realm;
            if realm.is_empty()
                || !realm_within_limit(realm, self.max_realm_length)
                || !realms.insert(realm.as_str())
                || realm_aoi.parcel_rects.is_empty()
            {
                return false;
            }
            budget += realm_cost;
            if enforce_budget && budget > max_budget {
                return false;
            }
            for r in &realm_aoi.parcel_rects {
                if r.min_x > r.max_x
                    || r.min_z > r.max_z
                    || !self.encoder.is_valid_coordinate(r.min_x, r.min_z)
                    || !self.encoder.is_valid_coordinate(r.max_x, r.max_z)
                {
                    return false;
                }
                budget += crate::pulse::listener_grant::area(r);
                if enforce_budget && budget > max_budget {
                    return false;
                }
            }
        }
        true
    }

    /// Every exemption uses the same encoded AoI ceiling. The handshake supplies its verified
    /// root signer and updates use the same signer bound to the authenticated session.
    /// `signer_address` and the configured host addresses are both normalized to lowercase.
    /// A granted session is exempt because the authoritative key signed its grant; its grant's
    /// area bounds it instead (`ListenerScope::parcels`).
    fn enforces_listener_budget(
        &self,
        peer: u32,
        wallet: Option<&str>,
        granted: bool,
        aoi: &[SceneListenerAoi],
    ) -> bool {
        let trusted_host = wallet.is_some_and(|wallet| {
            self.authoritative_listener_wallets
                .contains(&wallet.to_ascii_lowercase())
        });
        let trusted_ip = self
            .peers
            .get(&peer)
            .and_then(|state| state.ip.as_deref())
            .is_some_and(|ip| self.ip_limiter_options.whitelist.contains(ip));
        !(trusted_ip || trusted_host || granted)
            || aoi.iter().map(prost::Message::encoded_len).sum::<usize>()
                > SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES
    }

    fn validate_handshake_initial_state(&self, init: &PlayerInitialState) -> bool {
        let state_ok = init
            .state
            .as_ref()
            .map(|s| validate::player_state(s, &self.encoder))
            .unwrap_or(false);
        state_ok
            && !init.realm.is_empty()
            && validate::emote_duration(init.emote_duration_ms, self.max_emote_duration_ms)
            && realm_within_limit(&init.realm, self.max_realm_length)
    }

    fn is_authenticated(&self, peer: u32) -> bool {
        self.peers
            .get(&peer)
            .map(|s| s.connection_state == PeerConnectionState::Authenticated)
            .unwrap_or(false)
    }

    // Transition on the owning dispatch path, before transport work or another queued packet.
    fn reject_gameplay(&mut self, peer: u32, reason: DisconnectReason) -> Action {
        if let Some(state) = self.peers.get_mut(&peer) {
            state.connection_state = PeerConnectionState::PendingDisconnect;
        }
        Action::Reject {
            reply: None,
            reason,
        }
    }

    fn apply_gameplay(&mut self, peer: u32, now: u32, msg: client_message::Message) -> Action {
        let accepted = match &msg {
            client_message::Message::Input(_) => self.gameplay_limiter.try_accept_input(peer, now),
            client_message::Message::Teleport(_)
            | client_message::Message::EmoteStart(_)
            | client_message::Message::EmoteStop(_) => {
                self.gameplay_limiter.try_accept_discrete(peer, now)
            }
            // A budget of their own, and one over it is dropped, not refused: the inputs that
            // name its index keep the clip the server holds.
            client_message::Message::SceneContent(_) => {
                if !self.gameplay_limiter.try_accept_registration(peer, now) {
                    return Action::Ignore;
                }
                true
            }
            client_message::Message::ProfileAnnouncement(_)
            | client_message::Message::Resync(_)
            | client_message::Message::Handshake(_)
            | client_message::Message::SceneListenerHandshake(_)
            | client_message::Message::SceneListenerUpdate(_)
            | client_message::Message::ApplicationJoin(_)
            | client_message::Message::ApplicationLeave(_)
            | client_message::Message::ApplicationSend(_) => true,
        };
        if !accepted {
            let reason = if matches!(&msg, client_message::Message::Input(_)) {
                DisconnectReason::InputRateExceeded
            } else {
                DisconnectReason::DiscreteEventRateExceeded
            };
            return self.reject_gameplay(peer, reason);
        }
        if self.avatar_admissions.is_some()
            && !self.is_scene_listener(peer)
            && !matches!(
                msg,
                client_message::Message::Teleport(_)
                    | client_message::Message::ProfileAnnouncement(_)
                    // The sender names a registered file by its index for the whole connection.
                    | client_message::Message::SceneContent(_)
            )
            && !self.avatar_admitted(peer)
        {
            return Action::Ignore;
        }
        match msg {
            client_message::Message::Input(input) => {
                let Some(state) = input.state else {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidInputField);
                };
                if !validate::player_state(&state, &self.encoder) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidInputField);
                }
                self.board
                    .scene_content_mut(peer)
                    .note_input(state.scene_animation.as_ref(), || {
                        ChangeMoment::of(now, &state)
                    });
                if self.board.try_read(peer).is_some_and(|current| {
                    current.matches_player_state(&state, self.board.scene_content(peer))
                }) {
                    return Action::Ignore;
                }
                PeerSnapshotPublisher {
                    board: &mut self.board,
                    grids: &mut self.grids,
                    encoder: &self.encoder,
                }
                .publish_from_player_state(peer, now, &state, None, None);
                Action::Applied
            }
            client_message::Message::Teleport(t) => {
                if !realm_within_limit(&t.realm, self.max_realm_length) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidTeleportField);
                }
                if !validate::teleport(&t, &self.encoder) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidTeleportField);
                }
                self.request_avatar_placement(peer, now, Placement::Teleport(t));
                Action::Applied
            }
            client_message::Message::EmoteStart(e) => {
                if !validate::emote_duration(e.duration_ms, self.max_emote_duration_ms) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidEmoteField);
                }
                let Some(state) = e.player_state else {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidEmoteField);
                };
                if !validate::player_state(&state, &self.encoder) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidEmoteField);
                }
                PeerSnapshotPublisher {
                    board: &mut self.board,
                    grids: &mut self.grids,
                    encoder: &self.encoder,
                }
                .publish_from_player_state(
                    peer,
                    now,
                    &state,
                    Some(EmoteInput {
                        emote_id: e.emote_id,
                        duration_ms: e.duration_ms,
                        start_tick: None,
                        mask: e.mask,
                    }),
                    None,
                );
                Action::Applied
            }
            client_message::Message::EmoteStop(_) => {
                self.publish_emote_stop(peer, now, EmoteStopReason::Cancelled);
                Action::Applied
            }
            client_message::Message::SceneContent(registration) => {
                if !validate::scene_content(&registration) {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidInputField);
                }
                let content = self
                    .scene_content
                    .intern(&registration.scene_hash, &registration.content_hash);
                if !self
                    .board
                    .scene_content_mut(peer)
                    .register(registration.index, content)
                {
                    return self.reject_gameplay(peer, DisconnectReason::InvalidInputField);
                }
                let awaited = self
                    .board
                    .scene_content_mut(peer)
                    .take_awaited(registration.index);
                if let Some((animation, moment)) = awaited {
                    self.publish_awaited_clip(peer, now, &animation, moment);
                }
                Action::Applied
            }
            client_message::Message::ProfileAnnouncement(p) => {
                if p.version >= 0 && p.version > self.profiles.get(peer) {
                    self.profiles.set(peer, p.version);
                }
                Action::Applied
            }
            client_message::Message::Resync(r) => {
                if let Some(state) = self.peers.get_mut(&peer) {
                    state.request_resync(r.subject_id, r.known_seq);
                }
                Action::Applied
            }
            client_message::Message::Handshake(_)
            | client_message::Message::SceneListenerHandshake(_)
            | client_message::Message::SceneListenerUpdate(_)
            | client_message::Message::ApplicationJoin(_)
            | client_message::Message::ApplicationLeave(_)
            | client_message::Message::ApplicationSend(_) => Action::Ignore,
        }
    }

    /// The last registration an input's animation waited for has arrived while the subject's
    /// inputs still name its clip: the subject plays it from now, as a change it made when that
    /// input asked for it. A teleport is left to its first input, which brings the clip.
    fn publish_awaited_clip(
        &mut self,
        peer: u32,
        now: u32,
        animation: &SceneAnimation,
        moment: ChangeMoment,
    ) {
        let Some(current) = self.board.try_read(peer).cloned() else {
            return;
        };
        if current.is_teleport {
            return;
        }
        let scene_animation = SceneAnimationState::after_input(
            &current.scene_animation,
            Some(animation),
            self.board.scene_content(peer),
        );
        if Arc::ptr_eq(&scene_animation, &current.scene_animation) {
            return;
        }
        let played = crate::pulse::snapshot::PeerSnapshot {
            seq: self.board.last_seq(peer).wrapping_add(1),
            server_tick: now,
            scene_animation,
            animation_moment: Some(moment),
            ..current
        };
        self.board.publish(peer, played);
    }

    fn publish_emote_stop(&mut self, peer: u32, now: u32, reason: EmoteStopReason) {
        let Some(current) = self.board.try_read(peer).cloned() else {
            return;
        };
        let Some(active) = current.emote.clone().filter(|e| e.emote_id.is_some()) else {
            return;
        };
        let stop = crate::pulse::snapshot::PeerSnapshot {
            seq: self.board.last_seq(peer).wrapping_add(1),
            server_tick: now,
            emote: Some(crate::pulse::snapshot::EmoteState {
                emote_id: None,
                start_seq: active.start_seq,
                start_tick: active.start_tick,
                duration_ms: None,
                mask: None,
                stop_reason: Some(reason),
            }),
            ..current
        };
        self.board.publish(peer, stop);
    }

    fn complete_expired_emotes(&mut self, now: u32) {
        let expired: Vec<u32> = self
            .peers
            .iter()
            .filter(|(_, state)| state.connection_state == PeerConnectionState::Authenticated)
            .filter_map(|(peer, _)| {
                let emote = self.board.try_read(*peer)?.emote.as_ref()?;
                emote.emote_id.as_ref()?;
                let duration_ms = emote.duration_ms?;
                (now >= emote.start_tick && now - emote.start_tick >= duration_ms).then_some(*peer)
            })
            .collect();
        for peer in expired {
            self.publish_emote_stop(peer, now, EmoteStopReason::Completed);
        }
    }

    async fn apply(
        &mut self,
        transports: &mut Transports,
        peer: u32,
        action: Action,
        now: u32,
    ) -> anyhow::Result<()> {
        match action {
            Action::Reply(msg) => {
                self.send(transports, peer, channel::RELIABLE, &msg).await?;
            }
            Action::Reject { reply, reason } => {
                if let Some(msg) = reply {
                    self.send(transports, peer, channel::RELIABLE, &msg).await?;
                }
                self.pre_auth.release_on_disconnect(peer);
                transports.disconnect(peer, reason.code()).await?;
                tracing::info!(peer, ?reason, "peer rejected by hardening");
            }
            Action::Authenticated {
                wallet,
                session,
                duplicate_of,
                initial_state,
                features,
            } => {
                if !self.peers.contains_key(&peer) {
                    return Ok(());
                }
                if let Some(dup) = duplicate_of {
                    self.pre_auth.release_on_disconnect(dup);
                    transports
                        .disconnect(dup, DisconnectReason::DuplicateSession.code())
                        .await?;
                    self.begin_disconnect(transports, dup).await?;
                }
                if let Some(s) = self.peers.get_mut(&peer) {
                    s.wallet_id = Some(wallet.clone());
                    s.connection_state = PeerConnectionState::Authenticated;
                    s.features = features;
                }

                self.pre_auth.release_on_promotion(peer);
                self.identity
                    .set_with_session(peer, wallet.clone(), session);
                self.board.set_active(peer);

                if let Some(init) = initial_state {
                    self.request_avatar_placement(peer, now, Placement::Initial(init));
                }
                let ok = handshake_response(true, None);
                self.send(transports, peer, channel::RELIABLE, &ok).await?;
                tracing::info!(peer, %wallet, "peer authenticated");
            }
            Action::AuthenticatedListener {
                wallet,
                session,
                duplicate_of,
                listener,
                scope,
                features,
            } => {
                if !self.peers.contains_key(&peer) {
                    return Ok(());
                }
                if let Some(dup) = duplicate_of {
                    self.pre_auth.release_on_disconnect(dup);
                    transports
                        .disconnect(dup, DisconnectReason::DuplicateSession.code())
                        .await?;
                    self.begin_disconnect(transports, dup).await?;
                }
                let parcel_count = listener.parcel_count();
                let realm_count = listener.realm_count();
                let cell_count = listener.cell_count();
                tracing::debug!(
                    peer,
                    realms = ?listener.parcels_by_realm.keys().collect::<Vec<_>>(),
                    "scene listener observes"
                );
                if let Some(scope) = &scope {
                    self.track_listener_grant(peer, scope);
                }
                if let Some(s) = self.peers.get_mut(&peer) {
                    s.wallet_id = Some(wallet.clone());
                    s.connection_state = PeerConnectionState::Authenticated;
                    s.features = features;
                    s.scene_listener = Some(listener);
                    s.scene_listener_scope = scope;
                }

                self.pre_auth.release_on_promotion(peer);
                self.identity
                    .set_with_session(peer, wallet.clone(), session);
                crate::pulse::metrics::scene_listener_connected_inc();
                crate::pulse::metrics::scene_listener_parcels(parcel_count);

                let ok = handshake_response(true, None);
                self.send(transports, peer, channel::RELIABLE, &ok).await?;
                tracing::info!(peer, %wallet, parcel_count, realm_count, cell_count, "scene listener authenticated");
            }
            Action::Application(message) => {
                self.apply_application(transports, peer, message).await?;
            }
            Action::Applied | Action::Ignore => {}
        }
        transports.flush();
        Ok(())
    }

    fn seed_initial_state(&mut self, peer: u32, now: u32, init: &PlayerInitialState) {
        let Some(state) = init.state.as_ref() else {
            return;
        };
        let emote = init
            .emote_id
            .as_ref()
            .filter(|id| !id.is_empty())
            .map(|id| {
                let offset = init.emote_start_offset_ms.unwrap_or(0);
                let start_tick = now.saturating_sub(offset);
                EmoteInput {
                    emote_id: id.clone(),
                    duration_ms: init.emote_duration_ms,
                    start_tick: Some(start_tick),
                    mask: init.emote_mask,
                }
            });
        PeerSnapshotPublisher {
            board: &mut self.board,
            grids: &mut self.grids,
            encoder: &self.encoder,
        }
        .publish_from_player_state(peer, now, state, emote, Some(&init.realm));
    }

    pub fn with_avatar_authority(mut self, authority: Arc<dyn AvatarAuthority>) -> Self {
        self.avatar_admissions = Some(AvatarAdmissions::new(authority));
        self
    }

    fn avatar_admitted(&self, peer: u32) -> bool {
        self.avatar_admissions.as_ref().is_none_or(|admissions| {
            admissions.valid(
                peer,
                self.identity.registration_by_peer(peer),
                tokio::time::Instant::now(),
            )
        })
    }

    fn request_avatar_placement(&mut self, peer: u32, now: u32, placement: Placement) {
        if let Some(admissions) = self.avatar_admissions.as_mut() {
            let (Some(wallet), Some(session)) = (
                self.identity.wallet_by_peer(peer),
                self.identity.session_by_peer(peer),
            ) else {
                return;
            };
            if !admissions.place(
                peer,
                self.identity.registration_by_peer(peer),
                wallet,
                session,
                placement.clone(),
                tokio::time::Instant::now(),
            ) {
                self.suspend_avatar(peer);
                return;
            }
        }
        self.publish_avatar_placement(peer, now, placement);
    }

    fn publish_avatar_placement(&mut self, peer: u32, now: u32, placement: Placement) {
        self.board.set_active(peer);
        match placement {
            Placement::Initial(initial) => self.seed_initial_state(peer, now, &initial),
            Placement::Teleport(teleport) => {
                if self.board.try_read(peer).and_then(|s| s.realm.as_deref())
                    != Some(teleport.realm.as_str())
                    && let Some(state) = self.peers.get_mut(&peer)
                {
                    state.observer_views_invalidated = true;
                }
                PeerSnapshotPublisher {
                    board: &mut self.board,
                    grids: &mut self.grids,
                    encoder: &self.encoder,
                }
                .publish_teleport(peer, now, teleport);
            }
        }
    }

    fn suspend_avatar(&mut self, peer: u32) {
        self.board.clear_active(peer);
        self.grids.remove(peer);
        if let Some(state) = self.peers.get_mut(&peer) {
            state.resync_requests = None;
            state.observer_views_invalidated = true;
        }
        self.simulation
            .retire_avatar_views(peer, &mut self.avatar_departures);
    }

    fn apply_avatar_update(&mut self, update: AvatarUpdate, now: u32) {
        match update {
            AvatarUpdate::Publish { peer, placement }
                if self.avatar_admitted(peer) && self.is_authenticated(peer) =>
            {
                self.publish_avatar_placement(peer, now, placement);
            }
            AvatarUpdate::Suspend { peer } => self.suspend_avatar(peer),
            _ => {}
        }
    }

    fn simulate(&mut self, now: u32) -> Vec<OutgoingMessage> {
        self.tick_counter = self.tick_counter.wrapping_add(1);
        self.simulation.outbox.clear();
        self.complete_expired_emotes(now);
        self.simulation.simulate_tick(
            &mut self.peers,
            TickBoards::new(&self.board, &self.identity, &self.profiles),
            &self.grids,
            &self.aoi,
            self.tick_counter,
            now,
        );
        std::mem::take(&mut self.simulation.outbox)
    }

    async fn run_tick(&mut self, transports: &mut Transports, now: u32) -> anyhow::Result<()> {
        let expired = self
            .avatar_admissions
            .as_mut()
            .map_or_else(Vec::new, |admissions| {
                let instant = tokio::time::Instant::now();
                let expired = admissions.expire(instant);
                admissions.schedule(instant);
                expired
            });
        for peer in expired {
            self.suspend_avatar(peer);
        }
        if !self.avatar_departures.is_empty() {
            let departed = std::mem::take(&mut self.avatar_departures);
            self.flush(transports, departed).await?;
        }
        let outbox = self.simulate(now);
        self.flush(transports, outbox).await?;

        let expired = std::mem::take(&mut self.simulation.expired);
        for e in expired {
            tracing::info!(peer = e.peer, reason = ?e.reason, "reaping peer");
            if e.reason == crate::pulse::simulation::ExpiredReason::AuthTimeout {
                self.pre_auth.release_on_disconnect(e.peer);
                transports
                    .disconnect(e.peer, DisconnectReason::AuthTimeout.code())
                    .await?;
            }
            self.cleanup_peer(transports, e.peer).await?;
        }
        Ok(())
    }

    async fn flush(
        &mut self,
        transports: &mut Transports,
        outbox: Vec<OutgoingMessage>,
    ) -> anyhow::Result<()> {
        for out in outbox {
            let channel = match out.mode {
                PacketMode::Reliable => channel::RELIABLE,
                PacketMode::UnreliableSequenced => channel::UNRELIABLE_SEQUENCED,
                PacketMode::UnreliableUnsequenced => channel::UNRELIABLE_UNSEQUENCED,
            };
            self.send(transports, out.target, channel, &out.message)
                .await?;
        }
        transports.flush();
        Ok(())
    }

    pub async fn run(self, bind: SocketAddr) -> anyhow::Result<()> {
        let tick_ms = u64::from(self.simulation.base_tick_ms);
        self.run_with_tick(bind, tick_ms).await
    }

    pub async fn run_with_tick(self, bind: SocketAddr, tick_ms: u64) -> anyhow::Result<()> {
        let enet = Host::bind(HostConfig {
            bind,
            max_peers: ENET_CAPACITY,
            channel_limit: 8,
        })
        .await?;
        tracing::info!(%bind, "catalyrst-pulse listening (enet)");
        let transports = Transports::enet_only(enet, ENET_CAPACITY_U32);
        self.serve(transports, tick_ms).await
    }

    pub async fn run_with_webtransport(
        self,
        bind: SocketAddr,
        tick_ms: u64,
        wt: Option<WtConfig>,
    ) -> anyhow::Result<()> {
        self.run_with_webtransport_until(bind, tick_ms, wt, std::future::pending())
            .await
    }

    pub(crate) async fn run_with_webtransport_until(
        self,
        bind: SocketAddr,
        tick_ms: u64,
        wt: Option<WtConfig>,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> anyhow::Result<()> {
        let enet = Host::bind(HostConfig {
            bind,
            max_peers: ENET_CAPACITY,
            channel_limit: 8,
        })
        .await?;
        tracing::info!(%bind, local = %enet.local_addr()?, "catalyrst-pulse listening (enet)");
        let transports = match wt {
            Some(cfg) => {
                let wt_bind = cfg.bind_addr;
                let (host, events) =
                    tokio::task::spawn_blocking(move || WtHost::start(cfg)).await??;
                tracing::info!(bind = %wt_bind, local = %host.local_addr(),
                    "catalyrst-pulse listening (webtransport)");
                Transports::with_webtransport(enet, ENET_CAPACITY_U32, host, events)
            }
            None => Transports::enet_only(enet, ENET_CAPACITY_U32),
        };
        self.run_inspected(transports, tick_ms, None, shutdown)
            .await
    }

    pub async fn serve(self, transports: Transports, tick_ms: u64) -> anyhow::Result<()> {
        self.run_inspected(transports, tick_ms, None, std::future::pending())
            .await
    }

    pub async fn serve_with_inspection(
        self,
        transports: Transports,
        tick_ms: u64,
        requests: inspection::Requests,
    ) -> anyhow::Result<()> {
        self.run_inspected(transports, tick_ms, Some(requests), std::future::pending())
            .await
    }

    async fn run_inspected(
        mut self,
        mut transports: Transports,
        tick_ms: u64,
        mut inspection: Option<inspection::Requests>,
        shutdown: impl std::future::Future<Output = ()>,
    ) -> anyhow::Result<()> {
        tokio::pin!(shutdown);
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(tick_ms));
        let mut cluster_ticker = tokio::time::interval(std::time::Duration::from_millis(
            self.clusters
                .as_ref()
                .map(|c| c.pass_interval_ms())
                .unwrap_or(crate::pulse::cluster::DEFAULT_PASS_INTERVAL_MS),
        ));
        cluster_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut member_ticker = tokio::time::interval(population::MEMBER_PASS_INTERVAL);
        member_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        self.replay_policy
            .forget_before(chrono::Utc::now().timestamp_millis());
        let started = std::time::Instant::now();
        loop {
            let relay_wakeup = self
                .application_relay
                .as_ref()
                .and_then(|relay| relay.next_renewal());
            tokio::select! {
                _ = &mut shutdown => {
                    transports.shutdown_enet(DisconnectReason::Graceful.code());
                    return Ok(());
                }
                settings = async {
                    match self.flag_snapshots.as_mut() {
                        Some(rx) => { if rx.changed().await.is_err() { return None; } Some(rx.borrow_and_update().clone()) },
                        None => std::future::pending().await,
                    }
                } => match settings {
                    Some(settings) => self.apply_ip_limiter_options(settings),
                    None => self.flag_snapshots = None,
                },
                snapshot = async {
                    match self.ban_snapshots.as_mut() {
                        Some(rx) => {
                            if rx.changed().await.is_err() { return None; }
                            rx.borrow_and_update().clone()
                        },
                        None => std::future::pending().await,
                    }
                } => {
                    match snapshot {
                        Some(addresses) => self.apply_bans(&mut transports, addresses).await?,
                        None => self.ban_snapshots = None,
                    }
                }
                request = async {
                    match inspection.as_mut() {
                        Some(requests) => requests.0.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(request) = request {
                        let mut snapshot = inspection::snapshot(&self, &request.wallet);
                        if let Some(snapshot) = snapshot.as_mut() {
                            snapshot.inspected_at_tick = elapsed_tick(started);
                        }
                        let _ = request.reply.send(snapshot);
                    } else {
                        inspection = None;
                    }
                }
                serviced = transports.service() => {
                    match serviced.context("the Pulse transport failed")? {
                        Some(Event::ReceiveLimitExceeded { peer, kind, .. }) => {
                            self.receive_limit(&mut transports, peer as u32, kind).await?;
                        }
                        Some(Event::Connect { peer, ip, webtransport_connection }) => {
                            let now = elapsed_tick(started);

                            let ip = ip
                                .or_else(|| transports.peer_ip(peer as u32))
                                .unwrap_or_default();
                            if let Err(reason) = self.connect_pending(peer as u32, ip, now) {
                                if let Some(connection) = webtransport_connection {
                                    transports.refuse_webtransport_connection(connection, reason.code());
                                } else {
                                    self.disconnect_now(&mut transports, peer as u32, reason).await?;
                                }
                            }
                        }
                        Some(Event::Receive { peer, channel, packet }) => {
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            let now = elapsed_tick(started);
                            self.receive(&mut transports, peer as u32, channel, &packet.data, now_ms, now).await?;
                        }
                        Some(Event::Corrupt { peer }) => {
                            let now = elapsed_tick(started);
                            if self
                                .corrupted_limiter
                                .register_and_check_exhausted(peer as u32, now)
                            {
                                self.pre_auth.release_on_disconnect(peer as u32);
                                transports
                                    .disconnect(peer as u32, DisconnectReason::PacketCorrupted.code())
                                    .await?;
                                tracing::info!(peer, "webtransport peer disconnected (corrupt budget)");
                            }
                        }
                        Some(Event::Oversized { peer }) => {
                            self.pre_auth.release_on_disconnect(peer as u32);
                            transports
                                .disconnect(peer as u32, DisconnectReason::PacketCorrupted.code())
                                .await?;
                            tracing::info!(peer, "webtransport peer disconnected (stream frame over twice the message cap)");
                        }
                        Some(Event::Disconnect { peer }) => {
                            self.on_disconnect(&mut transports, peer as u32).await?;
                        }
                        None => {}
                    }
                }
                _ = async {
                    match relay_wakeup {
                        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(relay) = self.application_relay.as_mut() { relay.schedule_renewals(std::time::Instant::now()); }
                }
                completed = async {
                    match self.application_relay.as_mut() {
                        Some(relay) if relay.has_jobs() => relay.completed().await,
                        _ => std::future::pending().await,
                    }
                } => {
                    self.deliver_application(&mut transports, completed.0, completed.1).await?;
                }
                update = async {
                    match self.avatar_admissions.as_mut() {
                        Some(admissions) if admissions.has_jobs() => admissions.completed().await,
                        _ => std::future::pending().await,
                    }
                } => {
                    if let Some(update) = update {
                        self.apply_avatar_update(update, elapsed_tick(started));
                    }
                }
                scheduled = ticker.tick() => {
                    let tick_started = tokio::time::Instant::now();
                    let instant = std::time::Instant::now();
                    let mut expired = self.application_relay.as_mut().map(|relay| relay.maintenance(instant)).unwrap_or_default();
                    expired.extend(self.silent_relay_scopes(&transports, instant));
                    self.deliver_application(&mut transports, expired, vec![]).await?;
                    let now = elapsed_tick(started);
                    self.run_tick(&mut transports, now).await?;
                    self.end_expired_listener_grants(&mut transports, chrono::Utc::now().timestamp_millis()).await?;
                    crate::pulse::metrics::simulation_tick(
                        tick_started.saturating_duration_since(scheduled),
                        tick_started.elapsed(),
                        self.admitted_connections.len(),
                        self.pre_auth.in_flight(),
                    );
                }
                _ = self.replay_policy.journal_progressed() => {
                    self.release_journaled(&mut transports).await?;
                }
                _ = cluster_ticker.tick(), if self.clusters.is_some() => {
                    self.run_cluster_pass();
                }
                _ = member_ticker.tick(), if self.population.is_some() => {
                    self.run_member_pass(chrono::Utc::now().timestamp_millis());
                }
            }
        }
    }

    async fn receive_limit(
        &mut self,
        transports: &mut Transports,
        peer: u32,
        kind: rusty_enet::ReceiveLimitKind,
    ) -> anyhow::Result<()> {
        if kind == rusty_enet::ReceiveLimitKind::PacketSize {
            self.disconnect_now(transports, peer, DisconnectReason::PacketCorrupted)
                .await?;
        }
        Ok(())
    }

    async fn receive(
        &mut self,
        transports: &mut Transports,
        peer: u32,
        channel: u8,
        data: &[u8],
        now_ms: i64,
        now: u32,
    ) -> anyhow::Result<()> {
        // The native driver bounds incoming allocation before reassembly. Match
        // the baseline's 4096-byte
        // receive buffer before decoding any message or mutating peer state.
        if !transports.owns_wt(peer) && data.len() > 4096 {
            if data.len() > 8192 {
                self.disconnect_now(transports, peer, DisconnectReason::PacketCorrupted)
                    .await?;
            } else if self
                .corrupted_limiter
                .register_and_check_exhausted(peer, now)
            {
                let action = self.reject_gameplay(peer, DisconnectReason::PacketCorrupted);
                self.apply(transports, peer, action, now).await?;
            }
            return Ok(());
        }
        let Some(action) = self.dispatch_or_hold(peer, channel, data, now_ms, now) else {
            return Ok(());
        };
        self.apply(transports, peer, action, now).await
    }

    /// [`Self::dispatch`], except that an outcome which issued a replay-journal record is held
    /// until that record is durable (`None`), as are the peer's packets behind it.
    fn dispatch_or_hold(
        &mut self,
        peer: u32,
        channel: u8,
        data: &[u8],
        now_ms: i64,
        now: u32,
    ) -> Option<Action> {
        if let Some(held) = self
            .held_handshakes
            .iter_mut()
            .find(|held| held.peer == peer)
        {
            if held.overflowed {
                return None;
            }
            held.held_bytes += data.len();
            if held.packets.len() >= MAX_HELD_PACKETS || held.held_bytes > MAX_HELD_BYTES {
                held.overflowed = true;
                held.packets = Vec::new();
                crate::pulse::metrics::handshake("legacy", "held_packets_overflow");
                tracing::debug!(
                    peer,
                    "Pulse peer sent too much while its handshake was held"
                );
                return None;
            }
            held.packets.push(HeldPacket {
                channel,
                data: data.to_vec(),
                now_ms,
                now,
            });
            return None;
        }
        let issued = self.replay_policy.journal_issued();
        let action = self.dispatch(peer, channel, data, now_ms, now);
        let journaled = self.replay_policy.journal_issued();
        if journaled == issued {
            return Some(action);
        }
        self.held_handshakes.push_back(HeldHandshake {
            journaled,
            peer,
            action,
            now,
            packets: Vec::new(),
            held_bytes: 0,
            overflowed: false,
        });
        None
    }

    /// Removes the held outcomes the journal has made durable, in order. Once the journal has
    /// failed, the rest become a `ServerFull` refusal without a reply. A peer that overflowed
    /// its held packets is refused with `InputRateExceeded` and no reply.
    fn take_journaled(&mut self) -> Vec<HeldHandshake> {
        let progress = self.replay_policy.journal_progress();
        let mut ready = Vec::new();
        while let Some(held) = self.held_handshakes.front() {
            if held.journaled > progress.durable_through && !progress.failed {
                break;
            }
            let mut held = self.held_handshakes.pop_front().expect("front exists");
            if held.journaled > progress.durable_through {
                if let Some(state) = self.peers.get_mut(&held.peer) {
                    state.connection_state = PeerConnectionState::PendingDisconnect;
                }
                held.action = Action::Reject {
                    reply: None,
                    reason: DisconnectReason::ServerFull,
                };
            } else if held.overflowed {
                if let Some(state) = self.peers.get_mut(&held.peer) {
                    state.connection_state = PeerConnectionState::PendingDisconnect;
                }
                held.action = Action::Reject {
                    reply: None,
                    reason: DisconnectReason::InputRateExceeded,
                };
            }
            ready.push(held);
        }
        ready
    }

    /// A held admission is applied against the state at release: a ban that arrived meanwhile
    /// refuses it, and the incumbent session of its wallet is looked up again.
    fn recheck_held(&mut self, peer: u32, mut action: Action) -> Action {
        let (Action::Authenticated {
            wallet,
            duplicate_of,
            ..
        }
        | Action::AuthenticatedListener {
            wallet,
            duplicate_of,
            ..
        }) = &mut action
        else {
            return action;
        };
        if self.ban_list.is_banned(wallet) {
            if let Some(state) = self.peers.get_mut(&peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
            return Action::Reject {
                reply: Some(handshake_response(false, Some("banned".into()))),
                reason: DisconnectReason::Banned,
            };
        }
        *duplicate_of = self.identity.peer_by_wallet(wallet).filter(|p| *p != peer);
        action
    }

    async fn release_journaled(&mut self, transports: &mut Transports) -> anyhow::Result<()> {
        for held in self.take_journaled() {
            if !self.peers.contains_key(&held.peer) {
                continue;
            }
            let action = self.recheck_held(held.peer, held.action);
            self.apply(transports, held.peer, action, held.now).await?;
            for packet in held.packets {
                self.receive(
                    transports,
                    held.peer,
                    packet.channel,
                    &packet.data,
                    packet.now_ms,
                    packet.now,
                )
                .await?;
            }
        }
        Ok(())
    }
    fn connect_pending(&mut self, peer: u32, ip: String, now: u32) -> Result<(), DisconnectReason> {
        // A transport slot is already allocated, but no application admission work has run.
        // Preserve a live reservation even if application state was cleaned up before its
        // eventual transport Disconnect. Native slot reuse must follow that event.
        if self.peers.contains_key(&peer) || self.admitted_connections.contains(&peer) {
            return Err(DisconnectReason::IpConnectionLimitExceeded);
        }
        if !self.ip_limiter.acquire(peer, &ip, &self.ip_limiter_options) {
            return Err(DisconnectReason::IpConnectionLimitExceeded);
        }
        let refusal = if self.admitted_connections.len() >= self.max_admitted_connections {
            Some(DisconnectReason::ServerFull)
        } else {
            let admit = self.pre_auth.try_admit(peer, &ip);
            crate::pulse::hardening::pre_auth_refusal_reason(admit)
        };
        if let Some(reason) = refusal {
            self.ip_limiter.release(peer);
            return Err(reason);
        }
        self.admitted_connections.insert(peer);
        let mut state = PeerState::new(PeerConnectionState::PendingAuth, now);
        state.ip = Some(ip);
        self.peers.insert(peer, state);
        Ok(())
    }

    pub fn apply_ip_limiter_options(&mut self, options: IpLimiterOptions) {
        if options.whitelist != self.ip_limiter_options.whitelist {
            tracing::info!(entries = ?options.whitelist.entries(), "Pulse IP whitelist changed");
        }
        // Existing reservations remain intact: caps and exemptions only affect new admission
        // and listener reclassification, while the parcel budget reads this snapshot per update.
        self.ip_limiter_options = options;
    }

    async fn apply_bans(
        &mut self,
        transports: &mut Transports,
        addresses: Vec<String>,
    ) -> anyhow::Result<()> {
        self.ban_list.replace(addresses);
        // Scan every connected identity, including duplicate/native listener bindings.
        let peers: Vec<u32> = self
            .peers
            .iter()
            .filter_map(|(&peer, state)| {
                state
                    .wallet_id
                    .as_deref()
                    .filter(|wallet| self.ban_list.is_banned(wallet))
                    .map(|_| peer)
            })
            .collect();
        for peer in peers {
            transports
                .disconnect(peer, DisconnectReason::Banned.code())
                .await?;
            self.cleanup_peer(transports, peer).await?;
        }
        Ok(())
    }

    /// Holds `peer` to its grant's expiry, plus the skew, for the life of its session.
    pub(crate) fn track_listener_grant(
        &mut self,
        peer: u32,
        scope: &crate::pulse::listener_grant::ListenerScope,
    ) {
        let deadline = scope
            .expires_at_ms
            .saturating_add(crate::pulse::listener_grant::GRANT_SKEW_MS);
        self.listener_grant_deadlines.insert(peer, deadline);
    }

    /// Granted listeners whose grant has run out at `now_ms`, marked for disconnect.
    pub(crate) fn expired_listener_grants(&mut self, now_ms: i64) -> Vec<u32> {
        let mut expired: Vec<u32> = self
            .listener_grant_deadlines
            .iter()
            .filter(|&(_, &deadline)| now_ms > deadline)
            .map(|(&peer, _)| peer)
            .collect();
        expired.sort_unstable();
        for peer in &expired {
            self.listener_grant_deadlines.remove(peer);
            if let Some(state) = self.peers.get_mut(peer) {
                state.connection_state = PeerConnectionState::PendingDisconnect;
            }
        }
        expired
    }

    /// Ends each granted listener past its grant with `AuthFailed`, which clients redial.
    async fn end_expired_listener_grants(
        &mut self,
        transports: &mut Transports,
        now_ms: i64,
    ) -> anyhow::Result<()> {
        for peer in self.expired_listener_grants(now_ms) {
            crate::pulse::metrics::handshake("legacy", "grant_session_expired");
            tracing::info!(peer, "scene listener grant expired; ending its session");
            self.pre_auth.release_on_disconnect(peer);
            transports
                .disconnect(peer, DisconnectReason::AuthFailed.code())
                .await?;
            self.begin_disconnect(transports, peer).await?;
        }
        Ok(())
    }

    async fn begin_disconnect(
        &mut self,
        transports: &mut Transports,
        peer: u32,
    ) -> anyhow::Result<()> {
        self.cleanup_peer(transports, peer).await
    }

    async fn disconnect_now(
        &mut self,
        transports: &mut Transports,
        peer: u32,
        reason: DisconnectReason,
    ) -> anyhow::Result<()> {
        transports.disconnect_now(peer, reason.code()).await?;
        // WebTransport returns the slot through its queued Disconnect event.
        if !transports.owns_wt(peer) {
            self.on_disconnect(transports, peer).await?;
        }
        Ok(())
    }

    async fn on_disconnect(
        &mut self,
        transports: &mut Transports,
        peer: u32,
    ) -> anyhow::Result<()> {
        self.release_connection(peer);
        self.pre_auth.release_on_disconnect(peer);
        self.corrupted_limiter.release(peer);
        self.cleanup_peer(transports, peer).await
    }

    fn release_connection(&mut self, peer: u32) {
        self.admitted_connections.remove(&peer);
        self.ip_limiter.release(peer);
    }

    fn remove_peer_state(&mut self, peer: u32) -> Vec<u32> {
        self.held_handshakes.retain(|held| held.peer != peer);
        if let Some(admissions) = self.avatar_admissions.as_mut() {
            admissions.remove(peer);
        }
        self.avatar_departures
            .retain(|departure| departure.target != peer);
        self.listener_grant_deadlines.remove(&peer);
        let Some(state) = self.peers.remove(&peer) else {
            return Vec::new();
        };
        self.pre_auth.release_on_disconnect(peer);
        self.corrupted_limiter.release(peer);
        self.board.clear_active(peer);
        // The next connection on this peer id registers its own.
        std::mem::take(self.board.scene_content_mut(peer));
        self.grids.remove(peer);
        self.identity.remove(peer);
        self.profiles.remove(peer);
        self.gameplay_limiter.release(peer);
        if state.is_listener() {
            crate::pulse::metrics::scene_listener_connected_dec();
        }
        self.simulation.cleanup_observer_views(peer)
    }

    async fn cleanup_peer(&mut self, transports: &mut Transports, peer: u32) -> anyhow::Result<()> {
        let relay_left = self
            .application_relay
            .as_mut()
            .map(|relay| relay.disconnect(peer))
            .unwrap_or_default();
        let observers = self.remove_peer_state(peer);
        let relay = self
            .deliver_application(transports, relay_left, vec![])
            .await;
        let departure = self.notify_player_left(transports, peer, observers).await;
        relay.and(departure)
    }

    async fn notify_player_left(
        &self,
        transports: &mut Transports,
        peer: u32,
        observers: Vec<u32>,
    ) -> anyhow::Result<()> {
        if observers.is_empty() {
            return Ok(());
        }
        let left = ServerMessage {
            message: Some(server_message::Message::PlayerLeft(
                crate::protocol::pulse::decentraland::pulse::PlayerLeft { subject_id: peer },
            )),
        };
        let mut result = Ok(());
        for observer in observers {
            if self.is_authenticated(observer) {
                let sent = self
                    .send(transports, observer, channel::RELIABLE, &left)
                    .await;
                result = result.and(sent);
            }
        }
        transports.flush();
        result
    }

    async fn send(
        &self,
        transports: &mut Transports,
        peer: u32,
        channel: u8,
        msg: &ServerMessage,
    ) -> anyhow::Result<()> {
        let bytes = msg.encode_to_vec();
        let packet = if channel == channel::RELIABLE {
            Packet::reliable(channel, bytes)
        } else if channel == channel::UNRELIABLE_UNSEQUENCED {
            Packet::unsequenced(channel, bytes)
        } else {
            Packet::unthrottled(channel, bytes)
        };
        transports.send(peer, packet).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/// Milliseconds since `started` as the u32 server tick.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the u32 millisecond tick keeps the low 32 bits by design; readers use wrapping_sub"
)]
fn elapsed_tick(started: std::time::Instant) -> u32 {
    started.elapsed().as_millis() as u32
}
