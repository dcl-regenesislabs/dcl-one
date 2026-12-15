//! Pulse Bevy plugin — the shared, platform-agnostic protocol layer.
//!
//! Owns the [`PulseDecoder`] and the driver lifecycle, and pumps the byte boundary: inbound
//! `ServerMessage` bytes are decoded and dispatched; outbound `ClientMessage`s (handshake, teleport,
//! resync today; input later) are encoded onto the driver. The driver itself (native thread / wasm
//! task) is selected at compile time and never seen here.
//!
//! Connect sequence, mirroring the Unity reference client: once the driver reports
//! [`PulseStatus::Connected`] we send a [`pulse::HandshakeRequest`] (a signed auth chain, identical
//! in shape to the platform's `x-identity-*` header dictionary but delivered as protobuf bytes,
//! with the player's last state as its initial state once built); on the server's
//! `HandshakeResponse` we send the first gameplay message, a [`pulse::TeleportRequest`] announcing
//! our realm + position so the server starts streaming same-realm peers — unless the initial state
//! already carried this realm — and then the profile version, which the servers ignore in the
//! handshake. Teleports and emotes leave through a [`DiscreteEventPacer`]: the servers end the
//! session of a peer that overruns the budget they share.
//!
//! Reconnection model: a driver runs exactly one connection attempt and, when that attempt ends,
//! drops its channel ends. Its last status (the server's `Disconnected(reason)`, or a failure of its
//! own), or failing that the pipe close, says the transport is gone; the protocol layer also closes
//! a connection itself when its one handshake fails. Either way it rebuilds the whole driver/link
//! from `Down` when the [`ReconnectPolicy`] says, or parks in `Dead` for a terminal reason. Initial
//! connect is just the first such build.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use alloy_core::primitives::Address;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::tasks::{IoTaskPool, Task};
use common::{
    bounds_calc::scene_regions,
    sets::PostUpdateSets,
    structs::{CurrentRealm, EmoteMask, OutOfWorld, PlayerTeleported, PrimaryUser, WorldHold},
    token_bucket::TokenBucket,
    util::{TaskCompat, TaskExt},
};
use dcl_component::proto_components::kernel::comms::rfc4;
use dcl_component::proto_components::pulse;
use dcl_component::transform_and_parent::DclTranslation;
use ipfs::{ActiveEntitiesRequest, EntityDefinition, IpfsAssetServer, IpfsIo};
use multihash_codetable::MultihashDigest;
use prost::Message as _;
use tokio::sync::mpsc;
use wallet::Wallet;

#[path = "debug.rs"]
mod debug;

use super::grant::{expires_at_ms, PulseListenerGrants, RENEW_WITHIN_MS};
use super::pacing::DiscreteEventPacer;
use super::reconnect::{Failure, Next, ReconnectPolicy};
use super::transport::{
    self, FrameKind, PulseDriverHandle, PulseFrame, PulseLink, PulseReliability, PulseStatus,
    PulseTransportConfig,
};
use super::{
    LocalEmote, PulseCtx, PulseDecoder, PulseEvent, PulseParcelGrid, PulseReceipt,
    SceneContentIndices,
};
use crate::global_crdt::{
    process_transport_updates, CrdtContexts, GlobalCrdtState, NetworkUpdate, PlayerMessage,
    PlayerUpdate, PulseCarriesSceneAnimation, SceneRealms,
};
use crate::profile::CurrentUserProfile;
use crate::room_connection::{FailureKind, RealmRoom, RoomRecovery};
use crate::{NetworkMessage, Transport, TransportType};
use bevy::platform::collections::{HashMap, HashSet};

/// Realm to announce verbatim, instead of deriving one from the realm we're in — `--pulse-realm`
/// on a `--server-mode` engine. The orchestrator that spawns a local-preview server already knows
/// the LSD realm key (it mints it), so handing it over saves the server deriving it and works
/// before any scene has loaded. Orchestrated servers don't use this: they host several realms at
/// once and get one per scene on the `add-scene` command.
#[derive(Resource)]
pub struct PulseRealmOverride(pub String);

/// Insert this resource to connect to a Pulse server. Absent → the plugin is fully inert.
#[derive(Resource, Clone)]
pub struct PulseConfig {
    pub transport: PulseTransportConfig,
    pub parcel_grid: PulseParcelGrid,
    /// Identifies this server instance; folded into the handshake connect signature. Empty on dev.
    pub server_id: String,
}

/// The Pulse connection's lifecycle — a single linear progression with three off-ramps (`Down` to
/// rebuild, `Dead` to give up, `Paused` where the user parked it). The driver/link are live from
/// `Connecting` through `Established`; `Paused`, `Down` and `Dead` have no driver. There are no side-flags beyond `PulseSession::accepted`, kept
/// for the reconnect policy: the transport-up signal *is* the `Connecting → Idle` transition, and a
/// disconnect's reason is consumed the moment it arrives.
#[derive(Debug)]
enum Connection {
    /// Explicitly disconnected by the user. Only an explicit resume dials again.
    Paused,
    /// No live driver. The next tick after `respawn_at` (re)builds one. This is both the initial
    /// state and where every retryable failure lands, at the time the [`ReconnectPolicy`] gives.
    Down { respawn_at: f64 },
    /// Driver up, waiting for it to report `Connected` (the ENet/WebTransport connect completing).
    Connecting,
    /// Transport connected, ready to sign once an identity is present.
    Idle,
    /// Signing the auth chain off-thread; resolves to the encoded `ClientMessage(handshake)` bytes.
    /// Re-signed on each attempt so the connect-signature timestamp is fresh when sent.
    Signing(Task<Result<Vec<u8>, String>>),
    /// Handshake sent; awaiting the server's `HandshakeResponse` until `timeout_at`.
    AwaitingResponse { timeout_at: f64 },
    /// Handshake accepted and the realm announced, by its initial state or a teleport; steady state.
    Established,
    /// Terminally disconnected (banned, evicted by a newer session, flagged for misbehaviour, or a
    /// code this build doesn't know) — no reconnect attempted. A listener whose announcement was
    /// rejected retries instead (see [`ReconnectPolicy`]). A realm change while here sets
    /// `Down { respawn_at: 0.0 }` and resets the [`ReconnectPolicy`].
    Dead,
}

/// Cooldown before looking the local scene development realm up again after a failed lookup.
const RETRY_COOLDOWN_SECS: f64 = 2.0;
/// How long the server has to answer the handshake, from the moment it is sent, before the
/// connection is closed as failed. The servers' own pre-auth deadline is 30 s.
const HANDSHAKE_RESPONSE_TIMEOUT_SECS: f64 = 10.0;

/// How long a renewing listener has to be accepted again before its held peers are let go.
const RENEWAL_REDIAL_SECS: f64 = 15.0;
/// How long the accepted session has to name a held peer: Pulse marks no end of its first view.
const RENEWAL_SETTLE_SECS: f64 = 5.0;
/// Minimum spacing between a listener's `SceneListenerUpdate`s. An update rides the server's
/// discrete-event bucket (20/s sustained, 16 burst) and overrunning it is a terminal disconnect,
/// while a busy server's scene set changes many frames in a row — an orchestrator re-adding every
/// scene after an engine restart, a scene reloading. So updates are coalesced: whatever the set is
/// when the interval elapses is what goes out, never one per change.
const AOI_UPDATE_MIN_INTERVAL_SECS: f64 = 1.0;

#[derive(Resource)]
pub(crate) struct PulseSession {
    /// The byte boundary to the current driver. `None` between attempts (`Down`/`Dead`).
    link: Option<PulseLink>,
    /// Current driver; dropping it stops the thread. `None` between attempts. Replaced wholesale on
    /// every (re)connect — this is the "machinery" we reinitialise when the pipe closes.
    _driver: Option<PulseDriverHandle>,
    decoder: PulseDecoder,
    resyncs: [(u64, u32); 60],
    /// What this session is on the wire — see [`PulseRole`]. Everything that differs between a
    /// player and a listening server lives in there.
    role: PulseRole,
    /// The realm announced on a locally served realm: the LSD key derived from the preview scene
    /// entity id (see [`lsd_realm_key`]), so two `dcl start` previews don't share a Pulse partition
    /// even though every dev server advertises the same realm name. Resolved off the dev server
    /// by `resolve_lsd_realm`, which re-announces once it lands; meaningless off a local realm.
    lsd_realm: LsdRealm,
    /// Realm announced verbatim, from [`PulseRealmOverride`]. A server told which realm it hosts
    /// derives nothing: it is up before any scene has loaded, and in a local preview the key is
    /// minted by the orchestrator that spawned it.
    realm_override: Option<String>,
    /// World ↔ parcel mapping, used to build our own `TeleportRequest`.
    grid: PulseParcelGrid,
    /// Where to (re)connect — kept so we can rebuild the driver without the `PulseConfig` resource.
    transport_config: PulseTransportConfig,
    /// Server instance id, folded into the connect signature (re-signed on each attempt).
    server_id: String,
    /// Last `PlayerState` we built, cached by movement's `Broadcast::to_pulse` whether or not
    /// anything is sent. An outbound `EmoteStart` attaches this — the server rejects an emote with
    /// a null `player_state` — and the next handshake carries it. One connection, one outbound
    /// stream, so it lives with the session rather than with any one of the transports feeding it.
    last_state: Option<pulse::PlayerState>,
    /// The scene files this connection registered for its inputs to name by index. It starts
    /// empty on every connection: the server holds the registrations of one connection only.
    scene_content: SceneContentIndices,
    /// The emote we last started, cached by the emote's `Broadcast::to_pulse` until it is stopped,
    /// for the next handshake's initial state. Kept like `last_state`: whether or not there is a
    /// connection to send it on.
    local_emote: Option<LocalEmote>,
    /// Teleports and emotes waiting for the servers' event budget. They are offered from the
    /// moment the handshake is being signed ([`Self::offers_paced`]) and let out only while
    /// `Established`, so one made while the handshake is in flight waits here for the acceptance,
    /// and one made before signing starts is never offered: the handshake's initial state carries
    /// the pose instead. A realm change drops a waiting teleport, which names the realm left. A
    /// new driver starts with none: what waited was meant for the last connection.
    pacer: DiscreteEventPacer,
    /// When to connect again after a failure, and when to stop.
    policy: ReconnectPolicy,
    /// Whether the current connection's handshake was accepted.
    accepted: bool,
    /// The capabilities the server of the current connection stated in its handshake response.
    server_features: u32,
    /// The server ended the session for a newer one of the same wallet (`DuplicateSession`).
    /// Kept for the session: the HUD's Session Ended dialog only exits.
    taken_over: bool,
    /// The realm the pending or accepted handshake's initial state carried. The server holds the
    /// player there, so acceptance needs no teleport into it.
    initial_realm: Option<String>,
    /// A teleport was skipped because the player stood outside the parcel grid: the server still
    /// places them where the last one did, or nowhere. Sent from the player's position, in the
    /// realm current then, once they are back inside ([`pulse_teleport_on_grid_reentry`]).
    teleport_owed: bool,
    /// The realm the server holds the player in on this connection, as far as we know: the
    /// handshake's initial state, then each teleport offered. A teleport into another realm is
    /// never owed: a realm the server never hears of would leave the avatar frozen in the old one.
    placed_realm: Option<String>,
    state: Connection,
    /// The scene and grant the current listener handshake carried.
    grant_carried: Option<(String, pulse::SceneListenerGrant)>,
    /// Pulse refused that grant (disconnect 20); handled once per refusal.
    grant_refused: bool,
    /// Peers kept through a grant renewal until the next session names them, and whether emoting.
    held_peers: BTreeMap<Address, bool>,
    /// When the peers still held are given up.
    held_until: f64,
}

/// Where the LSD realm key for the realm we're on is at — see `resolve_lsd_realm`.
enum LsdRealm {
    /// Nothing in flight; the next tick after `retry_at` on a local realm starts a fetch.
    Unresolved { retry_at: f64 },
    /// Reading the preview scene's entity id off the dev server.
    Fetching(Task<Result<String, String>>),
    /// The key, as announced.
    Resolved(String),
}

/// What a session joined Pulse as. The two roles share a connection and a decoder and almost
/// nothing else: they announce different things at handshake, only one of them may ever send, and
/// inbound state lands somewhere different. One enum rather than a pair of `Option` fields that must
/// never both be set — the role is decided once, at session creation, and never changes.
enum PulseRole {
    /// A player on a realm. Pulse is the realm's avatar-state transport, so everything it receives
    /// feeds the one shared crdt context through one routing transport.
    Player(PlayerRole),
    /// An authoritative server, joined receive-only as a *scene listener* over the parcels it hosts.
    /// It is never a subject, and what it receives is demuxed into the per-scene crdt contexts.
    Listener(ListenerRole),
}

/// A client session's end of the routing.
struct PlayerRole {
    /// The crdt context this session feeds: Pulse is the *realm's* avatar-state transport, so that
    /// is always the shared context.
    context: Entity,
    /// `context`'s update channel, kept only to seed the routing transport's [`PulseSink`] when one
    /// is spawned. Routing never reads it — the component on the transport is what resolves.
    sink: mpsc::UnboundedSender<NetworkUpdate>,
    /// The realm's routing `Transport` entity, which doubles as the `transport_id` every inbound
    /// Pulse update is attributed to. `None` off a Pulse realm (the entity is despawned with the
    /// realm's transports): nothing routes then, so peers the decoder still tracks stay out of
    /// the engine until a routing entity exists again.
    ///
    /// Using the real transport entity — rather than a synthetic marker — is what makes presence
    /// work: `ForeignPlayer.transports` holds it, so despawning it on a realm change drops every
    /// Pulse peer from their presence set, exactly as it does for LiveKit and ws-room.
    routing_transport: Option<Entity>,
    /// The realm `routing_transport` was spawned for: `follow_realm` rebuilds the transport only
    /// when this no longer matches the current realm.
    routing_realm: Option<String>,
    /// Set by `follow_realm` on a realm change, cleared by `flush_replay` once it has re-emitted the
    /// decoder's held state for the realm — see [`PulseDecoder::replay`]. A flag rather than an
    /// immediate replay because the routing entity it delivers on is spawned by a deferred command.
    replay_pending: bool,
}

/// A scene listener's view of the world it hosts: which crdt context owns each parcel, the AoI those
/// parcels add up to, and the per-context plumbing inbound state is routed through.
///
/// The AoI is announced in the handshake and reassigned afterwards with `SceneListenerUpdate`, the
/// one post-auth message a listener may send besides `Resync`. The server swaps the set in place, so
/// the connection and identity survive a change — see [`set_listener_aoi`].
#[derive(Default)]
struct ListenerRole {
    /// Realm → hosted parcel → the Pulse `Transport` of the context whose scene covers it. Pulse
    /// reports *where* a peer is; this is what makes that *whose scene* it is in. Keyed by realm as
    /// well as parcel because a parcel index only means something inside one: every world numbers
    /// its parcels from 0,0, so a server cohosting two worlds has two different scenes at `0,0`.
    transport_by_parcel: HashMap<String, HashMap<IVec2, Entity>>,
    /// The AoI we want observed: one entry per hosted realm. A world is its hosted parcels'
    /// bounding box ([`is_world_realm`]), which counts its whole area against the server's Σ-area
    /// budget; with grants required it is its exact rects instead, since a grant admits nothing
    /// outside its own. Any other realm is its parcels consolidated into one rect per contiguous
    /// rectangular block ([`scene_regions`]), which tile the parcel set exactly — no overlap, no
    /// over-coverage — so for those consolidating is purely a wire-size win.
    aoi: Vec<pulse::SceneListenerAoi>,
    /// The AoI the server holds: what the handshake carried, then what the last update carried.
    /// `flush_listener_aoi` sends an update whenever `aoi` differs from this, so a change is never
    /// lost — only deferred — however many frames it took to settle.
    announced: Vec<pulse::SceneListenerAoi>,
    /// Earliest time the next update may go out — see [`AOI_UPDATE_MIN_INTERVAL_SECS`].
    next_update_at: f64,
    /// The transport each peer was last routed to, so moving between scenes reports a departure on
    /// the one it left. Pulse gives us positions, not scene membership; this turns the one into the
    /// other. Never pruned: an entry for a despawned transport simply stops resolving, and the
    /// peer's next movement re-places it.
    peer_transport: HashMap<Address, Entity>,
}

/// The crdt context channel a Pulse `Transport` feeds, held by the transport entity itself. Every
/// Pulse transport has one — the realm's routing transport on a client, one per hosted context on a
/// listening server — so a route exists exactly as long as its entity does. Despawning the transport
/// is the whole teardown: the peers it carried lose it from their presence set, and any routing that
/// still points at it simply stops resolving. No map to keep in step with the world.
#[derive(Component)]
struct PulseSink(mpsc::UnboundedSender<NetworkUpdate>);

/// Deliver an inbound update on `transport`. A silent no-op once the transport is despawned, which
/// is what makes a stale route harmless rather than a leak.
fn deliver(sinks: &Query<&PulseSink>, transport: Entity, address: Address, message: PlayerMessage) {
    let Ok(sink) = sinks.get(transport) else {
        return;
    };
    let _ = sink.0.send(
        PlayerUpdate {
            transport_id: transport,
            message,
            address,
        }
        .into(),
    );
}

/// Report that `address` is no longer reachable on `transport`. Presence is the union of the
/// transports a peer is seen on, so this drops it from that one — and once none is left, the peer is
/// despawned.
fn report_left(sinks: &Query<&PulseSink>, transport: Entity, address: Address) {
    let Ok(sink) = sinks.get(transport) else {
        return;
    };
    let _ = sink.0.send(NetworkUpdate::PlayerLeft {
        transport_id: transport,
        address,
    });
}

impl PulseRole {
    /// The transport inbound state for `address` should be delivered on. `None` when nobody should
    /// see it: a client off a Pulse realm (its routing transport is gone, and a straggling packet
    /// must not resurrect a peer whose transport went with it), or a listener that has not placed
    /// this peer in any of its scenes.
    fn route(&self, address: Address) -> Option<Entity> {
        match self {
            Self::Player(player) => player.routing_transport,
            Self::Listener(listener) => listener.peer_transport.get(&address).copied(),
        }
    }

    /// Place `address` in whichever of our scenes covers `parcel` of `realm`, returning the
    /// transport it just left when that moves it — Pulse presence is per context, so the one it left
    /// has to be told. A client places nobody: its realm *is* its area of interest.
    fn place(&mut self, address: Address, realm: &str, parcel: IVec2) -> Option<Entity> {
        let Self::Listener(listener) = self else {
            return None;
        };

        let transport = listener
            .transport_by_parcel
            .get(realm)
            .and_then(|parcels| parcels.get(&parcel))
            .copied();

        let left = match listener.peer_transport.get(&address).copied() {
            Some(previous) if Some(previous) != transport => {
                listener.peer_transport.remove(&address);
                Some(previous)
            }
            _ => None,
        };

        if let Some(transport) = transport {
            listener.peer_transport.insert(address, transport);
        }

        left
    }

    /// Forget `address` entirely, returning the transport to report its departure on.
    fn forget(&mut self, address: Address) -> Option<Entity> {
        match self {
            Self::Player(player) => player.routing_transport,
            Self::Listener(listener) => listener.peer_transport.remove(&address),
        }
    }

    /// Whether there is anything to connect for. A player always has: avatar state rides Pulse on
    /// every realm, so its connection is dialled as soon as there is an identity and kept alive
    /// across realm changes. A listener has only while it has scenes to observe — an empty AoI is
    /// not announceable, and burning a connection on one only earns a rejection.
    fn wants_connection(&self) -> bool {
        match self {
            Self::Player(_) => true,
            Self::Listener(listener) => !listener.aoi.is_empty(),
        }
    }

    /// What this role announces itself as at handshake. `None` when there is nothing to announce
    /// yet (see [`Self::wants_connection`]).
    fn announcement(
        &self,
        profile_version: i32,
        initial_state: Option<pulse::PlayerInitialState>,
    ) -> Option<Announcement> {
        if !self.wants_connection() {
            return None;
        }
        Some(match self {
            Self::Player(_) => Announcement::Player {
                profile_version,
                initial_state: initial_state.map(Box::new),
            },
            Self::Listener(listener) => Announcement::Listener {
                aoi: listener.aoi.clone(),
                grant: None,
            },
        })
    }

    fn listener_mut(&mut self) -> Option<&mut ListenerRole> {
        match self {
            Self::Listener(listener) => Some(listener),
            Self::Player(_) => None,
        }
    }

    /// `handshake` / `scene-listener handshake (2 realms, 5 rects, 12 parcels)`, for logs: the AoI
    /// the handshake carries, which `aoi` may have moved on from by the time it is sent.
    fn handshake_label(&self) -> String {
        match self {
            Self::Player(_) => "handshake".to_owned(),
            Self::Listener(listener) => {
                format!(
                    "scene-listener handshake ({})",
                    describe_aoi(&listener.announced)
                )
            }
        }
    }

    fn player_mut(&mut self) -> Option<&mut PlayerRole> {
        match self {
            Self::Player(player) => Some(player),
            Self::Listener(_) => None,
        }
    }
}

/// `2 realms, 5 rects, 12 parcels`: an AoI's shape for logs, overlaps counted per rect as the
/// server's budget counts them.
fn describe_aoi(aoi: &[pulse::SceneListenerAoi]) -> String {
    let rects: usize = aoi.iter().map(|realm| realm.parcel_rects.len()).sum();
    let area: i64 = aoi
        .iter()
        .flat_map(|realm| &realm.parcel_rects)
        .map(rect_area)
        .sum();
    format!("{} realms, {rects} rects, {area} parcels", aoi.len())
}

/// A pending handshake's contents, before it is signed. Both variants carry the same auth chain;
/// they differ in what they assert about the peer — a player its profile version and, once it has
/// been somewhere, where it is, a listener the parcels it wants to observe.
enum Announcement {
    Player {
        profile_version: i32,
        initial_state: Option<Box<pulse::PlayerInitialState>>,
    },
    Listener {
        aoi: Vec<pulse::SceneListenerAoi>,
        grant: Option<pulse::SceneListenerGrant>,
    },
}

impl Announcement {
    /// Sign and encode into the `ClientMessage` that opens the session.
    async fn into_message(self, wallet: Wallet, server_id: String) -> Result<Vec<u8>, String> {
        let message = match self {
            Self::Player {
                profile_version,
                initial_state,
            } => pulse::client_message::Message::Handshake(
                build_handshake_request(
                    &wallet,
                    &server_id,
                    profile_version,
                    initial_state.map(|state| *state),
                )
                .await?,
            ),
            Self::Listener { aoi, grant } => {
                pulse::client_message::Message::SceneListenerHandshake(
                    build_listener_handshake_request(&wallet, &server_id, aoi, grant).await?,
                )
            }
        };

        Ok(pulse::ClientMessage {
            message: Some(message),
        }
        .encode_to_vec())
    }
}

impl PulseSession {
    /// Watchdog input: authenticated multiplayer health and intentional/terminal suspension.
    pub(crate) fn connectivity(&self) -> (bool, bool) {
        (
            matches!(self.state, Connection::Established),
            matches!(self.state, Connection::Paused | Connection::Dead),
        )
    }

    /// Whether the server ended this session for another device of the same wallet.
    pub(crate) fn taken_over(&self) -> bool {
        self.taken_over
    }

    /// Whether this session is a player's, which carries its avatar, rather than a scene server's.
    pub(crate) fn is_player(&self) -> bool {
        matches!(self.role, PulseRole::Player(_))
    }

    fn connection_enabled(&self, no_render: bool) -> Result<bool, &'static str> {
        if no_render || common::structs::server_mode() {
            return Err("Only a graphical player client can control the Pulse connection");
        }
        if !matches!(self.role, PulseRole::Player(_)) {
            return Err("Only a player session can control its Pulse connection");
        }
        match self.state {
            Connection::Dead => Err("A terminal disconnect holds until the realm changes"),
            Connection::Paused => Ok(false),
            _ => Ok(true),
        }
    }

    fn set_connection_enabled(
        &mut self,
        enabled: bool,
        no_render: bool,
        commands: &mut Commands,
    ) -> Result<(), &'static str> {
        if self.connection_enabled(no_render)? == enabled {
            return Ok(());
        }
        if enabled {
            // A resume is the user's own fresh start, like a realm change after a terminal stop:
            // it dials at once, and the backoff counts from the first attempt again.
            self.state = Connection::Down { respawn_at: 0.0 };
            self.policy.reset();
        } else {
            if let Some(transport) = self
                .role
                .player_mut()
                .and_then(|p| p.routing_transport.take())
            {
                commands.entity(transport).try_despawn();
            }
            self.link = None;
            self._driver = None;
            self.decoder.reset();
            self.scene_content = SceneContentIndices::default();
            self.last_state = None;
            self.accepted = false;
            self.state = Connection::Paused;
        }
        Ok(())
    }

    /// Forward an inbound Pulse update for a peer standing in `parcel` of `realm`, re-homing it
    /// first if that lands in a different scene than the one it was last routed to. A peer that has
    /// left every hosted parcel is reported as departed and its state dropped.
    fn forward_at(
        &mut self,
        sinks: &Query<&PulseSink>,
        address: Address,
        realm: &str,
        parcel: IVec2,
        message: PlayerMessage,
    ) {
        if let Some(left) = self.role.place(address, realm, parcel) {
            report_left(sinks, left, address);
        }
        self.forward(sinks, address, message);
    }

    /// Forward an inbound Pulse update to whoever should see it — see [`PulseRole::route`]. Events
    /// that carry no position (emotes, profile versions) ride the placement the peer's last movement
    /// established.
    fn forward(&self, sinks: &Query<&PulseSink>, address: Address, message: PlayerMessage) {
        if let Some(transport) = self.role.route(address) {
            deliver(sinks, transport, address, message);
        }
    }

    /// Report a peer's departure from wherever it currently is, and forget it. Used for a Pulse
    /// `Left` — it fell out of our interest set, or disconnected.
    fn forget(&mut self, sinks: &Query<&PulseSink>, address: Address) {
        if let Some(transport) = self.role.forget(address) {
            report_left(sinks, transport, address);
        }
    }

    /// Whether a teleport or an emote made now is offered to the pacer: a player's, on a live link
    /// whose handshake is being signed, awaits its answer or was accepted. A listener is never a
    /// subject, and the server refuses it every post-auth message but `Resync`. Before signing
    /// starts, while `Connecting` or `Idle`, one is dropped: the handshake's initial state, built
    /// when signing starts, carries the pose and the emote the player has broadcast by then, and a
    /// teleport from before that, let out after the acceptance, would put the player back where
    /// it was.
    fn offers_paced(&self) -> bool {
        matches!(self.role, PulseRole::Player(_))
            && self.link.is_some()
            && matches!(
                self.state,
                Connection::Signing(_)
                    | Connection::AwaitingResponse { .. }
                    | Connection::Established
            )
    }
}

/// The drain end of a Pulse `Transport` entity's channel — its companion, like
/// `WebsocketRoomTransport.receiver`. `drain_pulse_outbox` decodes and bridges what lands here.
#[derive(Component)]
struct PulseOutbox(mpsc::Receiver<NetworkMessage>);

/// A remote player's playback asks Pulse for the player's state: its newest state moves and
/// nothing has come since. Pulse drops inputs that change nothing, so a still player sends nothing,
/// and a lost delta that stopped the player looks the same. The playback raises one every frame
/// while the silence lasts; [`send_silence_probes`] sends one `Resync` for a silence when the
/// decoder lets it ([`PulseDecoder::probe_at`]), within [`SilenceProbeBudget`], at the end of the
/// frame that raised it.
#[derive(Event, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilenceProbe {
    pub address: Address,
    /// The sequence of the newest state the playback holds: a newer one ends the silence.
    pub seq: u32,
}

/// Silence probes the client sends a second on average, in bursts of up to this many after a
/// quiet spell, so a burst and the refill after it can put up to about twice this many into one
/// second: the server does not limit resync requests, so the client does. A probe over the limit
/// is dropped, and the playback raises it again the next frame while its silence lasts.
pub(crate) const SILENCE_PROBES_PER_SECOND: usize = 10;

/// The client's silence probes, paced on the frame clock as the teleports and emotes are.
#[derive(Resource)]
pub(crate) struct SilenceProbeBudget(TokenBucket);

impl Default for SilenceProbeBudget {
    fn default() -> Self {
        let rate = SILENCE_PROBES_PER_SECOND as f64;
        Self(TokenBucket::new(rate, rate))
    }
}

pub struct PulsePlugin;

impl Plugin for PulsePlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(debug::PulseDebugPlugin);
        app.add_event::<PlayerTeleported>();
        app.add_event::<SilenceProbe>();
        app.init_resource::<SilenceProbeBudget>();
        app.init_resource::<PulseListenerGrants>();
        app.add_systems(Startup, configure_pulse);
        app.add_systems(
            Update,
            (
                connect_pulse,
                // ahead of `follow_realm`: a realm change clears the derived key here, so the
                // re-announce that `follow_realm` may send can't carry the previous realm's one.
                resolve_lsd_realm,
                follow_realm,
                // On the threaded executor, the drain could empty the channel between a join
                // and its snapshot. Finish pumping before applying membership.
                pump_pulse.before(process_transport_updates),
                // Ahead of the readers of this frame's joins: one in the same batch as the
                // handshake response states a clip that is not reported again until it changes.
                publish_scene_animation_carrier.before(process_transport_updates),
                drain_pulse_outbox,
            )
                .chain()
                // After the realm-change sweep, so the routing entity `follow_realm` spawns for
                // the new realm is never the one that sweep despawns.
                .after(crate::process_realm_change),
        );
        send_at_end_of_frame(app);
        // Only a server listens, so only a server pays for keeping the listener's routing in step
        // with its scenes — a client has no server contexts to route to and would sweep every
        // entity definition it loads for nothing. Latched by the headless binary before the app
        // is built, so it is fixed by the time this runs.
        if common::structs::server_mode() {
            app.add_systems(
                Update,
                update_listener_aoi
                    .after(connect_pulse)
                    .before(resolve_lsd_realm),
            );
        }
    }
}

/// The Pulse port when the endpoint names none: native speaks ENet/UDP, wasm has no ENet so it
/// speaks WebTransport.
const DEFAULT_PULSE_PORT: u16 = if cfg!(target_arch = "wasm32") {
    7743
} else {
    7777
};

/// The SHA-256 the wasm WebTransport driver pins the server's certificate to through
/// `serverCertificateHashes`, for a self-signed server (a local or test deployment). Set by the
/// page before the engine starts (src/web.rs `engine_set_pulse_certificate_hash`) — once per
/// instance of the module, so an in-page scene server (deploy/web/engine/headless.js), over its
/// own memory, sets its own. Unset, production's CA-signed certificate is trusted by default;
/// native (ENet) never needs one.
static CERTIFICATE_HASH: OnceLock<[u8; 32]> = OnceLock::new();

/// Pin the Pulse certificate to `digest` for the rest of the process; a later call is ignored.
pub fn set_certificate_hash(digest: [u8; 32]) {
    let _ = CERTIFICATE_HASH.set(digest);
}

/// A certificate's SHA-256 as the server states it: 64 hex digits, or the base64 the Pulse dev
/// server logs for its generated certificate.
pub fn parse_certificate_hash(text: &str) -> Result<[u8; 32], String> {
    use base64::prelude::*;
    let text = text.trim();
    let invalid = || format!("pulse certificate hash {text:?}: must be a SHA-256 in hex or base64");
    let bytes = if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        (0..64)
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    } else {
        BASE64_STANDARD.decode(text).map_err(|_| invalid())?
    };
    <[u8; 32]>::try_from(bytes).map_err(|_| invalid())
}

/// Insert the [`PulseConfig`] that activates the transport, on clients and servers alike — a server
/// joins as a scene listener rather than a subject (see [`ListenerRole`]). Targets, in order of
/// precedence, the `--pulse-server` / `?pulseServer=` override, the `PULSE_SERVER` env var, then
/// `pulse-server.<base domain>` — each `host` or `host:port`, a missing port being the
/// platform's. Zone and prod are separate Pulse servers with identical realm names, so a zone
/// deployment must be told to use the zone server or its players land among prod's; the realm a
/// client is on is deliberately not used to infer it. The grid is the Decentraland Genesis City
/// `ParcelEncoder` from the server's appsettings ([`PulseParcelGrid::default`]).
fn configure_pulse(mut commands: Commands) {
    use common::base_domain::{service, service_override, with_default_port, Service};
    let (authority, source) = match service_override(Service::PulseServer) {
        Some(authority) => (authority.to_owned(), "--pulse-server"),
        None => match std::env::var("PULSE_SERVER") {
            Ok(authority) => (authority, "PULSE_SERVER"),
            Err(_) => (service(Service::PulseServer), "base domain"),
        },
    };
    let (host, port) = match with_default_port(&authority, DEFAULT_PULSE_PORT) {
        Ok(endpoint) => endpoint,
        Err(e) => {
            warn!("pulse: server endpoint {authority:?} ({source}): {e}");
            return;
        }
    };
    let cert_hash = CERTIFICATE_HASH.get().map(|digest| digest.to_vec());
    info!(
        "pulse: configured for {host}:{port} ({source}){}",
        if cert_hash.is_some() {
            ", certificate pinned"
        } else {
            ""
        }
    );
    commands.insert_resource(PulseConfig {
        transport: PulseTransportConfig {
            host,
            port,
            cert_hash,
        },
        parcel_grid: PulseParcelGrid::default(),
        server_id: String::new(),
    });
}

/// Build a fresh driver + its protocol-side link for `config`.
fn spawn_driver(config: &PulseTransportConfig) -> (PulseLink, PulseDriverHandle) {
    let (link, channels) = transport::pulse_channels(1024);
    let driver = transport::spawn_pulse_driver(config.clone(), channels);
    (link, driver)
}

/// Bring a session up once a [`PulseConfig`] is present. No-op afterwards (session exists). The
/// driver itself isn't spawned here — the session starts in `Down`, and `pump_pulse` builds it on
/// the first tick, so initial connect and reconnect share one path.
fn connect_pulse(
    mut commands: Commands,
    contexts: Res<CrdtContexts>,
    crdt: Query<&GlobalCrdtState>,
    config: Option<Res<PulseConfig>>,
    session: Option<Res<PulseSession>>,
    realm_override: Option<Res<PulseRealmOverride>>,
) {
    let (Some(config), None) = (config, session) else {
        return;
    };

    // client-only (`configure_pulse` bails in server mode): the realm's avatar state feeds the
    // single shared context, which is spawned with the plugin and outlives every session.
    let context = contexts.shared();
    let Ok(crdt) = crdt.get(context) else {
        return;
    };

    let role = if common::structs::server_mode() {
        PulseRole::Listener(ListenerRole::default())
    } else {
        PulseRole::Player(PlayerRole {
            context,
            sink: crdt.get_sender(),
            routing_transport: None,
            routing_realm: None,
            replay_pending: false,
        })
    };

    commands.insert_resource(PulseSession {
        link: None,
        _driver: None,
        decoder: PulseDecoder::new(config.parcel_grid),
        resyncs: [(0, 0); 60],
        role,
        lsd_realm: LsdRealm::Unresolved { retry_at: 0.0 },
        realm_override: realm_override.map(|announced| announced.0.clone()),
        grid: config.parcel_grid,
        transport_config: config.transport.clone(),
        server_id: config.server_id.clone(),
        last_state: None,
        scene_content: SceneContentIndices::default(),
        local_emote: None,
        pacer: DiscreteEventPacer::default(),
        policy: ReconnectPolicy::default(),
        accepted: false,
        server_features: 0,
        taken_over: false,
        initial_realm: None,
        teleport_owed: false,
        placed_realm: None,
        state: Connection::Down { respawn_at: 0.0 },
        grant_carried: None,
        grant_refused: false,
        held_peers: BTreeMap::new(),
        held_until: 0.0,
    });

    info!(
        "pulse: session created for {}:{}",
        config.transport.host, config.transport.port
    );
}

/// Keep the routing `Transport` entity in step with the current realm: (re)spawn it on a realm
/// change and — if already connected — announce the new realm with a teleport, or, after a terminal
/// disconnect, connect again. Pulse is the realm's avatar-state transport whatever its byte
/// protocol is, so this follows the realm itself rather than any island or room the realm's comms
/// bring up. A teleport still waiting for the servers' budget names the realm left, so a realm
/// change drops it before anything else is offered.
///
/// `process_realm_change` sweeps every `Transport` on a realm change, ours included, and with it
/// every peer the old entity carried, while the server keeps its view of them for us across our own
/// realm change and will not announce them again on a quick return. So a realm change also flags a
/// replay of the decoder's held state for the realm entered ([`PulseDecoder::replay`]), which
/// `flush_replay` delivers once the new entity is queryable.
fn follow_realm(
    mut commands: Commands,
    session: Option<ResMut<PulseSession>>,
    realm: Res<CurrentRealm>,
    player: Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
    routing: Query<(), With<PulseOutbox>>,
) {
    let Some(mut session) = session else {
        // `PulseConfig` absent, or `connect_pulse`'s deferred insert hasn't applied yet.
        return;
    };

    if matches!(session.state, Connection::Paused) {
        return;
    }
    let Some(player_role) = session.role.player_mut() else {
        // A listener has no realm to follow: its transports track the scenes it hosts, not the
        // realm the process is on. `update_listener_aoi` owns them.
        return;
    };
    // Only a realm change sweeps the transports (`process_realm_change` despawns everything
    // `With<Transport>`), so only then is a new routing entity needed. Rebuilding it otherwise
    // would be actively harmful: Pulse peers are held in `ForeignPlayer.transports` by this entity
    // alone, and a player with an empty set is despawned on the spot — so every peer would be
    // despawned and respawned, firing `playerDisconnected`/`onLeaveScene` for people who never
    // left. The realm's island can hop (archipelago) without touching this: a peer's Pulse
    // transport does not change with the island.
    let realm_changed = player_role.routing_realm.as_deref() != Some(realm.address.as_str());
    // Confirmed against the world rather than trusted from the id alone. Nothing sweeps transports
    // while the realm is unchanged, so this particular check cannot race a deferred despawn — and if
    // the entity did go away for some other reason (a wallet change sweeps too), falling through
    // rebuilds it instead of leaving Pulse silently holding a dead id with nothing to send on.
    let routing_alive = player_role
        .routing_transport
        .is_some_and(|entity| routing.contains(entity));
    if !realm_changed && routing_alive {
        return;
    }

    // A realm change: the sweep may have queued our old entity for despawn this same frame, but
    // that is a deferred command we cannot observe yet — so drop the one we own explicitly
    // (idempotent) and spawn fresh, rather than presence-checking and racing the flush.
    if let Some(previous) = player_role.routing_transport.take() {
        if let Ok(mut entity) = commands.get_entity(previous) {
            entity.despawn();
        }
    }

    let (sender, receiver) = mpsc::channel(1000);
    let routing_transport = commands
        .spawn((
            Transport {
                transport_type: TransportType::Pulse,
                sender,
                control: None,
                context: player_role.context,
            },
            PulseOutbox(receiver),
            PulseSink(player_role.sink.clone()),
        ))
        .id();

    let player_role = session.role.player_mut().expect("checked above");
    player_role.routing_transport = Some(routing_transport);
    player_role.routing_realm = Some(realm.address.clone());
    player_role.replay_pending = true;
    // A teleport still waiting names the realm left. Let out on the acceptance of the handshake in
    // flight, or as the bucket refills, it would put the player back there.
    if realm_changed {
        session.pacer.drop_waiting(FrameKind::Teleport);
        if let Some(link) = session.link.as_mut() {
            link.withdraw_teleport();
        }
        // The dropped teleport may be the edge placement; the server never saw that realm.
        session.placed_realm = None;
    }
    // Already up (a later realm) → re-teleport now, unless out of world (position provisional behind
    // the loading screen); the spawn `PlayerTeleported` re-announces realm + position. Otherwise the
    // first handshake's `on_handshake_response` sends the initial teleport once established.
    if matches!(session.state, Connection::Established) && in_world(&player) {
        send_teleport(&mut session, &realm, &player);
    }
    // A terminal stop lasts until the user moves to another realm: a recovery they start, so it
    // never loops. Rebuilding a lost routing entity in the same realm is not one.
    if realm_changed && matches!(session.state, Connection::Dead) {
        info!("pulse: realm changed after a terminal disconnect — reconnecting");
        session.state = Connection::Down { respawn_at: 0.0 };
        session.policy.reset();
    }
}

/// Drains the outbox again after `broadcast_position` (`PostUpdateSets::Broadcast`), which sends the
/// player's frame at the end of the frame, once its pose is final: the movement goes to the server
/// in the frame it was taken in. The drain in `Update` takes what the rest of the engine sends.
///
/// The player's teleports are offered beside that frame, from this frame's pose, and the drain lets
/// them out first: a teleport made anywhere in `Update` goes ahead of the first movement from its
/// new position, so peers snap to it rather than glide.
fn send_at_end_of_frame(app: &mut App) {
    app.add_systems(
        PostUpdate,
        (
            (
                pulse_teleport_on_local_move,
                pulse_teleport_on_grid_reentry.after(pulse_teleport_on_local_move),
                // after all of `Update`: the probes this frame raised, at what it received
                send_silence_probes,
            )
                .in_set(PostUpdateSets::Broadcast),
            drain_pulse_outbox.after(PostUpdateSets::Broadcast),
        ),
    );
}

/// Drain the Pulse routing entity's channel each frame and convert each queued message to a Pulse
/// frame via [`Broadcast::to_pulse`] — movement → `PlayerStateInput`, emote → `EmoteStart`/`EmoteStop`
/// — sending what comes back, except an emote, which goes to the pacer to wait for the servers'
/// event budget with the teleports. Messages with no Pulse form (e.g. byte-only chat/profile that
/// happened onto this transport) yield `None` and are dropped. The conversion happens whatever the
/// state of the connection, because it keeps the session's caches current; only an `Established`
/// session sends, an emote made while the handshake is in flight waits for its acceptance, and one
/// made before signing starts is dropped ([`PulseSession::offers_paced`]). First of all, what the
/// pacer allows now goes out: a teleport offered since the last drain goes ahead of the movement
/// queued with it, which already stands at the new position.
fn drain_pulse_outbox(
    session: Option<ResMut<PulseSession>>,
    time: Res<Time>,
    mut outboxes: Query<&mut PulseOutbox>,
) {
    let Some(session) = session else {
        return;
    };
    let session = session.into_inner();
    let now = time.elapsed_secs_f64();
    // Only a player transmits, and keeps the caches a handshake is built from: a listener is never a
    // subject, and the server refuses every message it could send anyway. Its outboxes are still
    // drained — a transport that silently backs up is worse than one that visibly discards.
    let player = matches!(session.role, PulseRole::Player(_));
    let grid = session.grid;
    release_paced(session, now);
    for mut outbox in outboxes.iter_mut() {
        while let Ok(message) = outbox.0.try_recv() {
            if !player {
                continue;
            }
            let mut ctx = PulseCtx {
                grid: &grid,
                last_state: &mut session.last_state,
                local_emote: &mut session.local_emote,
                scene_content: &mut session.scene_content,
                now,
            };
            let frame = message.message.to_pulse(&mut ctx);
            // The files an input names for the first time are registered ahead of it, reliably.
            // An input that does not go out leaves them unregistered, and so does a registration
            // the link's queue has no room for.
            let registrations = session.scene_content.take_unsent();
            let (Some(frame), true) = (frame, registrations.is_empty() || session.sends_inputs())
            else {
                session.scene_content.forget(registrations);
                continue;
            };
            if let Some(link) = session.link.as_mut() {
                send_registrations(link, &mut session.scene_content, registrations);
            }
            if DiscreteEventPacer::paces(frame.kind) {
                // Out at once if the bucket allows, ahead of what was queued after it. The
                // handshake in flight carries what the player was doing when signing started,
                // and the acceptance seeds that: an emote made since waits for it, and one made
                // before is not offered (`offers_paced`).
                if session.offers_paced() {
                    session.pacer.offer(frame);
                    release_paced(session, now);
                }
            } else if let (Some(link), Connection::Established) =
                (session.link.as_mut(), &session.state)
            {
                // Not before: an input is superseded by the next one anyway, and the acceptance
                // announces the profile version.
                link.send(frame);
            }
        }
    }
}

impl PulseSession {
    /// Whether an input offered now goes out: only on an established connection.
    fn sends_inputs(&self) -> bool {
        self.link.is_some() && matches!(self.state, Connection::Established)
    }
}

/// Queue `registrations` on the link, reliably. One the queue has no room for is forgotten, so its
/// file is registered afresh when an input next names it.
fn send_registrations(
    link: &mut PulseLink,
    indices: &mut SceneContentIndices,
    registrations: Vec<pulse::SceneContentRegistration>,
) {
    let mut unsent = Vec::new();
    for registration in registrations {
        let sent = link.send(PulseFrame {
            bytes: pulse::ClientMessage {
                message: Some(pulse::client_message::Message::SceneContent(
                    registration.clone(),
                )),
            }
            .encode_to_vec(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        });
        if !sent {
            unsent.push(registration);
        }
    }
    indices.forget(unsent);
}

/// Tell the engine whether the Pulse server carries scene-driven animation: only an accepted
/// connection to a server that stated the capability does. Otherwise the animation travels in the
/// standalone `SceneDrivenAnimation` packet over LiveKit.
fn publish_scene_animation_carrier(
    session: Option<Res<PulseSession>>,
    mut carrier: ResMut<PulseCarriesSceneAnimation>,
) {
    // A listener asks for no animation, so it is sent none whatever the server states.
    let carries = session.is_some_and(|session| {
        matches!(session.role, PulseRole::Player(_))
            && session.accepted
            && session.server_features & super::FEATURE_SCENE_ANIMATION != 0
    });
    carrier.set_if_neq(PulseCarriesSceneAnimation(carries));
}

/// Send the teleports and emotes the pacer allows at `now`. Only an `Established` connection sends;
/// in any other state they keep waiting.
fn release_paced(session: &mut PulseSession, now: f64) {
    let (Some(link), Connection::Established) = (session.link.as_mut(), &session.state) else {
        return;
    };
    for frame in session.pacer.release(now) {
        link.send(frame);
    }
}

/// Drain status + inbound bytes each frame; advance the connection; decode and dispatch.
fn pump_pulse(
    session: Option<ResMut<PulseSession>>,
    realm: Res<CurrentRealm>,
    wallet: Res<Wallet>,
    time: Res<Time>,
    player: Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
    profile: Option<Res<CurrentUserProfile>>,
    sinks: Query<&PulseSink>,
    world_hold: Option<Res<WorldHold>>,
    mut realm_rooms: Query<&mut RoomRecovery, With<RealmRoom>>,
    mut grants: ResMut<PulseListenerGrants>,
) {
    let Some(session) = session else {
        return;
    };
    let session = session.into_inner();
    let now = time.elapsed_secs_f64();
    let in_world = in_world(&player);

    // Version to announce in the handshake — our connect-time profile announce on Pulse. 0 until the
    // profile loads; the periodic announce (`profile::mod`) corrects it once available. Like that
    // announce, never an edit still deploying.
    let profile_version = profile
        .and_then(|p| p.peer_profile().map(|p| p.version as i32))
        .unwrap_or(0);

    if drain_status(session, &sinks, now) && matches!(session.role, PulseRole::Player(_)) {
        // Another device of this wallet signed in. The archipelago replaces only this device's
        // own socket, so Pulse is what tells this one: the island ends too, in the identity
        // conflict nothing retries, until a realm change replaces the realm's rooms as it ends
        // this terminal stop. Their owners close what is still open.
        warn!("pulse: another device of this wallet took the session over — ending the island");
        session.taken_over = true;
        for mut recovery in &mut realm_rooms {
            recovery.failure = Some(FailureKind::IdentityConflict);
        }
    }
    // Only a discarded grant changes which scene is listened; the rest is bookkeeping that must
    // not wake `update_listener_aoi` every frame.
    let tracked = grants.bypass_change_detection();
    let discarded = follow_grant(session, &sinks, tracked, now);
    drive_connection(
        session,
        &sinks,
        &wallet,
        &realm,
        in_world,
        world_hold.is_some(),
        profile_version,
        tracked,
        now,
    );
    flush_replay(session, &sinks, &realm);
    drain_inbound(
        session,
        &sinks,
        &realm,
        &player,
        in_world,
        profile_version,
        now,
    );
    settle_held_peers(session, &sinks, now);
    retry_resyncs(session, Instant::now(), now);
    flush_listener_aoi(session, now);
    if let (Connection::Established, Some((scene, _))) = (&session.state, &session.grant_carried) {
        tracked.on_accepted(scene);
    }
    if discarded {
        grants.set_changed();
    }
}

/// A listener's grant against what Pulse did with it. A refused grant is discarded and the
/// session waits in `Down` for its replacement rather than ending; a session whose grant no
/// longer belongs to the listened scene, or was renewed, is closed so the next one carries it.
/// Whether a grant was discarded.
fn follow_grant(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    grants: &mut PulseListenerGrants,
    now: f64,
) -> bool {
    let refused = std::mem::take(&mut session.grant_refused);
    if !grants.is_required() {
        if refused {
            warn!("pulse: terminal disconnect — not reconnecting until restart");
        }
        return false;
    }
    grants.poll(now);
    if refused {
        info!("pulse: listener grant refused — waiting for a new one");
        let discarded = session.grant_carried.take();
        if let Some((scene, grant)) = &discarded {
            grants.on_refused(scene, &grant.signature, now);
        }
        // terminal for that grant only: `drive_connection` dials again once a usable one lands
        session.policy.reset();
        session.state = Connection::Down { respawn_at: now };
        return discarded.is_some();
    }
    let listened = grants.listened().map(|(scene, _)| scene);
    if session.link.is_some()
        && session
            .grant_carried
            .as_ref()
            .is_some_and(|(scene, _)| Some(scene.as_str()) != listened)
    {
        info!("pulse: the listened scene changed — reconnecting with its grant");
        session.grant_carried = None;
        lost_connection(session, sinks, Failure::Unreached, now);
        return false;
    }
    // Pulse ends a session at its grant's expiry: renew ahead and move over to the new grant.
    if matches!(session.state, Connection::Established) && session.link.is_some() {
        if let Some((scene, carried)) = session.grant_carried.clone() {
            match grants.listened() {
                // a grant that adds less than the renewal window would be renewed again at once
                Some((listened, grant)) if listened == scene && outlasts(grant, &carried) => {
                    info!("pulse: listener grant renewed — reconnecting with it");
                    session.grant_carried = None;
                    renew_connection(session, sinks, now);
                }
                _ => grants.renew_if_due(unix_millis(), now),
            }
        }
    }
    false
}

/// Whether `grant` expires at least the renewal window after `carried`.
fn outlasts(grant: &pulse::SceneListenerGrant, carried: &pulse::SceneListenerGrant) -> bool {
    match (expires_at_ms(grant), expires_at_ms(carried)) {
        (Some(new), Some(old)) => new >= old.saturating_add(RENEW_WITHIN_MS),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

fn retry_resyncs(session: &mut PulseSession, now: Instant, stats_now: f64) {
    if matches!(session.state, Connection::Established) && session.link.is_some() {
        for event in session.decoder.retry_resyncs(now) {
            if let PulseEvent::Resync(request) = event {
                send_resync(
                    session.link.as_mut(),
                    &mut session.resyncs,
                    &mut session.decoder,
                    request,
                    stats_now,
                );
            }
        }
    }
}

/// Send the frame's [`SilenceProbe`]s ([`send_probes`]). Only an established connection sends:
/// a probe made without one is dropped, as the next connection announces every player with its
/// state anyway.
fn send_silence_probes(
    session: Option<ResMut<PulseSession>>,
    mut probes: EventReader<SilenceProbe>,
    mut budget: ResMut<SilenceProbeBudget>,
    time: Res<Time>,
) {
    let session = session
        .map(ResMut::into_inner)
        .filter(|session| matches!(session.state, Connection::Established));
    if let Some(session) = session {
        send_probes(
            session,
            probes.read(),
            &mut budget,
            Instant::now(),
            time.elapsed_secs_f64(),
        );
    }
    probes.clear();
}

/// Send each probe the decoder lets go as one `Resync` from the sequence held, while
/// [`SilenceProbeBudget`] has a token at `stats_now`. The decoder and the budget count a probe only
/// once the link took it: one the link refused is raised again the next frame.
fn send_probes<'a>(
    session: &mut PulseSession,
    probes: impl IntoIterator<Item = &'a SilenceProbe>,
    budget: &mut SilenceProbeBudget,
    now: Instant,
    stats_now: f64,
) {
    for probe in probes {
        if !budget.0.has_token(stats_now) {
            return;
        }
        let Some(request) = session.decoder.probe_at(probe.address, probe.seq, now) else {
            continue;
        };
        let subject_id = request.subject_id;
        if send_resync(
            session.link.as_mut(),
            &mut session.resyncs,
            &mut session.decoder,
            request,
            stats_now,
        ) {
            session.decoder.probe_sent(subject_id, now);
            budget.0.try_spend(stats_now);
        }
    }
}

/// Initial requests and timed retries share enqueue accounting. A full queue keeps the decoder's
/// deadline, so it cannot turn incoming gap bursts into immediate send attempts.
fn send_resync(
    link: Option<&mut PulseLink>,
    resyncs: &mut [(u64, u32); 60],
    decoder: &mut PulseDecoder,
    request: pulse::ResyncRequest,
    now: f64,
) -> bool {
    let subject_id = request.subject_id;
    let message = pulse::ClientMessage {
        message: Some(pulse::client_message::Message::Resync(request)),
    };
    let sent = link.is_some_and(|link| {
        link.send(PulseFrame {
            bytes: message.encode_to_vec(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        })
    });
    if sent {
        decoder.resync_sent(subject_id);
        let second = now as u64;
        let bucket = &mut resyncs[(second % 60) as usize];
        if bucket.0 != second {
            *bucket = (second, 0);
        }
        bucket.1 += 1;
    }
    sent
}

/// Deliver a `PulseDecoder::replay` of the realm just entered, the frame after `follow_realm` flagged
/// it — its routing entity is a deferred spawn, and delivery resolves the `PulseSink` on it. Held
/// while the realm can't be named yet (a local realm's key may still be fetching); a realm change in
/// the meantime re-flags it for the new realm, and nothing is replayed for the one skipped.
fn flush_replay(session: &mut PulseSession, sinks: &Query<&PulseSink>, realm: &CurrentRealm) {
    let Some(player) = session.role.player_mut() else {
        return;
    };
    if !player.replay_pending {
        return;
    }
    match player.routing_transport {
        Some(transport) if sinks.contains(transport) => {}
        Some(_) => return,
        None => {
            player.replay_pending = false;
            return;
        }
    }
    let Some(realm_name) = realm_name(session, realm) else {
        return;
    };
    session
        .role
        .player_mut()
        .expect("checked above")
        .replay_pending = false;

    let events = session.decoder.replay(&realm_name);
    if events.is_empty() {
        return;
    }
    info!(
        "pulse: replaying {} held peer(s) for realm {realm_name}",
        events.len() / 2
    );
    for event in events {
        match event {
            PulseEvent::Joined {
                address,
                profile_version,
                parcel,
                realm,
                ..
            } => {
                session.forward_at(sinks, address, &realm, parcel, PlayerMessage::Joined);
                bridge_profile_version(session, sinks, address, profile_version);
            }
            PulseEvent::Movement {
                address,
                movement,
                realm,
                teleport,
                timestamp,
                receipt,
            } => forward_movement(
                session, sinks, address, &realm, movement, teleport, timestamp, receipt,
            ),
            // `replay` emits only the two above
            _ => {}
        }
    }
}

/// Bridge a decoded movement into the shared foreign-player pipeline as its own
/// `PlayerMessage::Movement`, reusing `update_player` / `foreign_dynamics` verbatim. Realm + position
/// is the placement: together they decide which of the server's scenes the peer is in, and so which
/// context sees this and everything after it.
fn forward_movement(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    address: Address,
    realm: &str,
    movement: Box<rfc4::Movement>,
    teleport: bool,
    timestamp: f64,
    receipt: PulseReceipt,
) {
    let parcel = session.grid.parcel_coords(Vec3::new(
        movement.position_x,
        movement.position_y,
        movement.position_z,
    ));
    session.forward_at(
        sinks,
        address,
        realm,
        parcel,
        PlayerMessage::Movement {
            movement,
            teleport,
            timestamp,
            receipt: Some(receipt),
        },
    )
}

/// Drain the driver's status channel into the connection state machine. `link`'s borrow ends at
/// `try_recv`, so the arms are free to mutate `session`. A `Disconnected`/`Failed` status is the
/// driver signing off, handled as the teardown; a bare channel close means it vanished with no word
/// (e.g. panicked) — the fallback teardown. Either way `lost_connection` nulls the link, ending the
/// loop and making a status-then-close sequence idempotent. Returns whether the server ended the
/// session for a newer one of the same wallet (`DuplicateSession`).
fn drain_status(session: &mut PulseSession, sinks: &Query<&PulseSink>, now: f64) -> bool {
    let mut taken_over = false;
    while let Some(status) = session.link.as_mut().map(|link| link.status.try_recv()) {
        match status {
            Ok(PulseStatus::Connecting) => debug!("pulse: connecting"),
            Ok(PulseStatus::Connected) => {
                info!("pulse: connected");
                if matches!(session.state, Connection::Connecting) {
                    session.state = Connection::Idle;
                }
            }
            Ok(PulseStatus::Disconnected(reason)) => {
                let hint = match reason {
                    transport::PulseDisconnect::None => {
                        ": no reason code, e.g. a transport timeout"
                    }
                    _ => "",
                };
                warn!(
                    "pulse: disconnected ({reason:?}{hint}; handshake accepted: {})",
                    session.accepted
                );
                if let (
                    transport::PulseDisconnect::InvalidHandshakeField
                    | transport::PulseDisconnect::PacketCorrupted
                    | transport::PulseDisconnect::InvalidSceneListenerField,
                    PulseRole::Listener(listener),
                ) = (reason, &session.role)
                {
                    warn!(
                        "pulse: the server rejected the scene-listener announcement ({}); retrying on the backoff",
                        describe_aoi(&listener.announced)
                    );
                }
                taken_over |= reason == transport::PulseDisconnect::DuplicateSession;
                session.grant_refused |=
                    reason == transport::PulseDisconnect::SceneListenerGrantRejected;
                let failure = Failure::Disconnected {
                    reason,
                    accepted: session.accepted,
                    listener: matches!(session.role, PulseRole::Listener(_)),
                };
                lost_connection(session, sinks, failure, now);
            }
            // A failure the driver reports itself, before or after the connection came up — always
            // retryable.
            Ok(PulseStatus::Failed(error)) => {
                warn!("pulse: failed ({error})");
                lost_connection(session, sinks, Failure::Unreached, now);
            }
            Err(mpsc::error::TryRecvError::Empty) => break,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                lost_connection(session, sinks, Failure::Unreached, now);
                break;
            }
        }
    }
    taken_over
}

/// Advance the connection one step. `Down` (re)builds the driver; `Connecting` waits passively for
/// the transport-up status; signing waits additionally for an identity (`PulseConfig` may be present
/// before login). A connection carries one handshake: a sign error or a response timeout closes it,
/// as a rejection does, and the next attempt is a new connection.
fn drive_connection(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    wallet: &Wallet,
    realm: &CurrentRealm,
    in_world: bool,
    world_held: bool,
    profile_version: i32,
    grants: &mut PulseListenerGrants,
    now: f64,
) {
    match &mut session.state {
        // Passive states: `Connecting` waits for the transport-up status; the others are terminal or
        // steady.
        Connection::Paused
        | Connection::Dead
        | Connection::Established
        | Connection::Connecting => {}
        Connection::Down { respawn_at } => {
            // Nothing to dial for without an identity to hand the handshake; the server drops an
            // unauthenticated peer after a timeout, which would otherwise cycle the connection
            // for as long as the login screen is up. Nor while the world is held: the lobby
            // signs in before the account is settled, and the server evicts any other session
            // of a wallet that connects.
            if !session.role.wants_connection()
                || now < *respawn_at
                || wallet.address().is_none()
                || world_held
            {
                return;
            }
            // a listener dials only with a grant it can use, when one is required
            if matches!(session.role, PulseRole::Listener(_))
                && grants.is_required()
                && !grants.ready_to_dial(unix_millis(), now)
            {
                return;
            }
            let (link, driver) = spawn_driver(&session.transport_config);
            session.link = Some(link);
            session._driver = Some(driver);
            session.accepted = false;
            // A new peer to the servers, with a full budget of its own; nothing waiting was meant
            // for it.
            session.pacer = DiscreteEventPacer::default();
            session.state = Connection::Connecting;
        }
        Connection::Idle => {
            // Hold off until we have an identity to sign with.
            if wallet.address().is_none() {
                return;
            }
            // Where the player already is, for a handshake that follows a pose broadcast before.
            // The realm is named silently: the teleport after acceptance is the one to warn about
            // it.
            let initial = initial_state(
                session.last_state.as_ref(),
                session.local_emote.as_ref(),
                realm_name(session, realm).as_deref(),
                in_world,
                now,
            );
            // A required grant gone while the link came up (its scene removed): close and wait in
            // `Down` for one, rather than sign a handshake Pulse can only refuse.
            let required = Some(&*grants).filter(|grants| grants.is_required());
            if matches!(session.role, PulseRole::Listener(_))
                && required.is_some_and(|grants| grants.listened().is_none())
            {
                info!("pulse: no listener grant to sign with — closing until one arrives");
                lost_connection(session, sinks, Failure::Unreached, now);
                session.policy.reset();
                session.state = Connection::Down { respawn_at: now };
                return;
            }
            // Nothing to announce means nothing to connect for — a listener with no scenes yet
            // would only earn a rejection for an empty AoI.
            let Some(mut announcement) = session.role.announcement(profile_version, initial) else {
                return;
            };
            if let Announcement::Listener { grant, .. } = &mut announcement {
                let listened = required.and_then(PulseListenerGrants::listened);
                session.grant_carried =
                    listened.map(|(scene, listened)| (scene.to_owned(), listened.clone()));
                *grant = listened.map(|(_, listened)| listened.clone());
            }
            // What the handshake carries is what the server will hold once it is accepted; a
            // change that lands while it is in flight goes out as an update afterwards — a
            // listener's AoI as one, a player's realm as a teleport on acceptance.
            if let (Announcement::Listener { aoi, .. }, Some(listener)) =
                (&announcement, session.role.listener_mut())
            {
                listener.announced = aoi.clone();
            }
            if let Announcement::Player { initial_state, .. } = &announcement {
                session.initial_realm = initial_state.as_ref().map(|state| state.realm.clone());
                // An initial state places the player afresh.
                session.teleport_owed &= initial_state.is_none();
                session.placed_realm = session.initial_realm.clone();
            }
            let wallet = wallet.clone();
            let server_id = session.server_id.clone();
            let task = IoTaskPool::get()
                .spawn_compat(async move { announcement.into_message(wallet, server_id).await });
            session.state = Connection::Signing(task);
        }
        Connection::Signing(task) => {
            if let Some(result) = task.complete() {
                match result {
                    Ok(bytes) => {
                        let size = bytes.len();
                        if let Some(link) = session.link.as_mut() {
                            link.send(PulseFrame {
                                bytes,
                                reliability: PulseReliability::Reliable,
                                kind: FrameKind::Control,
                            });
                        }
                        info!(
                            "pulse: {} sent, {size} bytes",
                            session.role.handshake_label()
                        );
                        session.state = Connection::AwaitingResponse {
                            timeout_at: now + HANDSHAKE_RESPONSE_TIMEOUT_SECS,
                        };
                    }
                    Err(err) => {
                        warn!("pulse: failed to build handshake: {err}");
                        lost_connection(session, sinks, Failure::HandshakeFailed, now);
                    }
                }
            }
        }
        Connection::AwaitingResponse { timeout_at } => {
            if now > *timeout_at {
                warn!("pulse: handshake response timed out");
                lost_connection(session, sinks, Failure::HandshakeFailed, now);
            }
        }
    }
}

/// Decode + route inbound `ServerMessage` bytes. Same borrow trick: `link` is released at `try_recv`,
/// so the body can drive the decoder and event handlers through `session`.
fn drain_inbound(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    realm: &CurrentRealm,
    player: &Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
    in_world: bool,
    profile_version: i32,
    now: f64,
) {
    // A player's realm is its whole area of interest, so a peer the server places anywhere else is
    // not for the engine: a delta still in flight from the realm just left, or a peer teleporting
    // out of this one. The decoder keeps tracking them regardless — that is what a later
    // `replay` on returning to their realm, or the join it synthesizes when they enter ours, is
    // built from. A listener places by realm itself.
    let own_realm = match session.role {
        PulseRole::Player(_) => realm_name(session, realm),
        PulseRole::Listener(_) => None,
    };
    let for_engine = |peer_realm: &str| own_realm.as_deref().is_none_or(|own| own == peer_realm);

    while let Some(inbound) = session.link.as_mut().and_then(PulseLink::receive) {
        let events = match pulse::ServerMessage::decode(inbound.bytes.as_slice()) {
            // The driver's stamp goes into the receipts, not this frame's time: a frame spent
            // elsewhere is not network. Recovery is scheduled from now.
            Ok(message) => session.decoder.handle_received(
                message,
                Instant::now(),
                inbound.received_at,
                inbound.reliable,
            ),
            Err(err) => {
                warn!("pulse: failed to decode ServerMessage: {err}");
                continue;
            }
        };
        for event in events {
            match event {
                // The handshake ack drives the connect sequence.
                PulseEvent::Connected {
                    success,
                    error,
                    features,
                } => {
                    session.server_features = features;
                    on_handshake_response(
                        session,
                        sinks,
                        realm,
                        player,
                        in_world,
                        profile_version,
                        now,
                        success,
                        error,
                    )
                }
                PulseEvent::Movement {
                    address,
                    movement,
                    realm,
                    teleport,
                    timestamp,
                    receipt,
                } => {
                    if !for_engine(&realm) {
                        continue;
                    }
                    forward_movement(
                        session, sinks, address, &realm, movement, teleport, timestamp, receipt,
                    )
                }
                // A sequence gap was detected — ask the server to replay full state, reliably.
                PulseEvent::Resync(request) => {
                    send_resync(
                        session.link.as_mut(),
                        &mut session.resyncs,
                        &mut session.decoder,
                        request,
                        now,
                    );
                }
                // Emote start/stop are delivered natively (`PlayerMessage::EmoteStart` / `EmoteStop`)
                // rather than as an rfc4 `PlayerEmote`: byte-transport emotes are dropped as
                // duplicates, so the Pulse copy has to be distinguishable from them by variant,
                // exactly as movement is.
                PulseEvent::EmoteStart {
                    address,
                    urn,
                    tick,
                    realm,
                    mask,
                } => {
                    if !for_engine(&realm) {
                        continue;
                    }
                    session.forward(
                        sinks,
                        address,
                        PlayerMessage::EmoteStart {
                            urn,
                            incremental_id: tick,
                            mask: EmoteMask::from_wire(mask),
                        },
                    )
                }
                PulseEvent::EmoteStop {
                    address,
                    completed,
                    realm,
                } => {
                    if !for_engine(&realm) {
                        continue;
                    }
                    session.forward(sinks, address, PlayerMessage::EmoteStop { completed })
                }
                // A peer entered our interest set. Report the arrival, then their initial profile
                // version; the version alone would register presence, but saying so explicitly
                // matches the other transports and doesn't depend on it carrying one.
                PulseEvent::Joined {
                    address,
                    profile_version,
                    parcel,
                    realm,
                    ..
                } => {
                    if !for_engine(&realm) {
                        continue;
                    }
                    // its stop may have been missed; Pulse names the emote again if it plays
                    if session.held_peers.remove(&address) == Some(true) {
                        session.forward(
                            sinks,
                            address,
                            PlayerMessage::EmoteStop { completed: false },
                        );
                    }
                    session.forward_at(sinks, address, &realm, parcel, PlayerMessage::Joined);
                    bridge_profile_version(session, sinks, address, profile_version);
                }
                // A later announcement. Bridged as an rfc4 `AnnounceProfileVersion` so it reuses the
                // same profile path as the byte transports; the set is idempotent.
                PulseEvent::ProfileVersion {
                    address,
                    version,
                    realm,
                } => {
                    if !for_engine(&realm) {
                        continue;
                    }
                    bridge_profile_version(session, sinks, address, version)
                }
                // The peer left our interest set (or disconnected). Report the departure on the
                // transport that was carrying it: presence is the union of the transports a peer is
                // seen on, so this drops them from the set and — once no transport is left —
                // despawns them. On a listening server that is the Pulse transport of whichever
                // scene context it was last placed in.
                PulseEvent::Left { address } => session.forget(sinks, address),
            }
        }
    }
}

/// Bridge a Pulse-announced profile version into the shared foreign-player pipeline as an rfc4
/// `AnnounceProfileVersion`, reusing the same handling as the LiveKit/websocket profile-version path
/// (`global_crdt` → `ProfileEvent::Version`). The address resolves to (or creates) the foreign player.
fn bridge_profile_version(
    session: &PulseSession,
    sinks: &Query<&PulseSink>,
    address: Address,
    version: i32,
) {
    session.forward(
        sinks,
        address,
        PlayerMessage::PlayerData(rfc4::packet::Message::ProfileVersion(
            rfc4::AnnounceProfileVersion {
                profile_version: version.max(0) as u32,
            },
        )),
    );
}

/// Drop the link (the driver closes with GRACEFUL), report every held peer as left, reset the
/// decoder, and go where the policy says. Idempotent: with no live link it's a no-op, so a
/// `Disconnected` status followed by the pipe close only acts once.
fn lost_connection(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    failure: Failure,
    now: f64,
) {
    if session.link.is_none() {
        return;
    }
    // The link goes first: its drop is what ends the driver, even mid DNS lookup, so the handle's
    // drop that follows joins the thread promptly.
    session.link = None;
    session._driver = None;

    // Whatever the next connection announces is the whole truth; nothing held from this one is. The
    // peers go now rather than freeze until it does, and anyone who left meanwhile stays gone.
    for wallet in session.decoder.reset() {
        session.forget(sinks, wallet);
    }
    // The next connection holds none of this one's registrations, so the state its handshake
    // carries names no clip by an index of this one.
    session.scene_content = SceneContentIndices::default();
    if let Some(state) = &mut session.last_state {
        state.scene_animation = None;
    }
    // a renewal that did not come back up: the peers it held go too
    release_held_peers(session, sinks);
    session.accepted = false;
    session.state = match session.policy.next(failure, now) {
        Next::RetryAt(respawn_at) => {
            info!(
                "pulse: connection lost — reconnecting in {:.0} s",
                respawn_at - now
            );
            Connection::Down { respawn_at }
        }
        Next::Dead => {
            // Only a player follows a realm, so only for a player does a realm change end the stop.
            let until = match session.role {
                PulseRole::Player(_) => "the realm changes",
                PulseRole::Listener(_) => "restart",
            };
            // a refused grant is `follow_grant`'s to report: it may revive the session
            if !session.grant_refused {
                warn!("pulse: terminal disconnect — not reconnecting until {until}");
            }
            Connection::Dead
        }
    };
}

/// Close the link to dial again with a renewed grant, holding the peers instead of dropping them.
fn renew_connection(session: &mut PulseSession, sinks: &Query<&PulseSink>, now: f64) {
    // an earlier renewal's leftovers were not named by the session now closing
    release_held_peers(session, sinks);
    session.link = None;
    session._driver = None;
    let emoting = session.decoder.emoting();
    session.held_peers = session
        .decoder
        .reset()
        .into_iter()
        .map(|wallet| (wallet, emoting.contains(&wallet)))
        .collect();
    session.held_until = now + RENEWAL_REDIAL_SECS;
    session.accepted = false;
    session.policy.reset();
    session.state = Connection::Down { respawn_at: now };
}

/// Report every peer still held from a renewal as left.
fn release_held_peers(session: &mut PulseSession, sinks: &Query<&PulseSink>) {
    for wallet in std::mem::take(&mut session.held_peers).into_keys() {
        session.forget(sinks, wallet);
    }
}

/// Let go of held peers the new session did not name in time, or that it never came up for.
fn settle_held_peers(session: &mut PulseSession, sinks: &Query<&PulseSink>, now: f64) {
    if now >= session.held_until {
        release_held_peers(session, sinks);
    }
}

/// Handle the server's `HandshakeResponse`. On success, send the first gameplay message — a
/// `TeleportRequest` announcing our realm + position, so the server begins streaming same-realm
/// peers (peers in different realms never see each other) — unless the handshake's initial state
/// has put us in this realm already. Then announce the profile version, once there is one.
fn on_handshake_response(
    session: &mut PulseSession,
    sinks: &Query<&PulseSink>,
    realm: &CurrentRealm,
    player: &Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
    in_world: bool,
    profile_version: i32,
    now: f64,
    success: bool,
    error: Option<String>,
) {
    // Ignore a stray response we're not waiting on (e.g. a duplicate after we've established).
    if !matches!(session.state, Connection::AwaitingResponse { .. }) {
        return;
    }
    if !success {
        warn!("pulse: handshake rejected: {}", error.unwrap_or_default());
        lost_connection(session, sinks, Failure::HandshakeFailed, now);
        return;
    }
    info!("pulse: handshake accepted");
    session.policy.on_accepted();
    session.accepted = true;
    session.state = Connection::Established;
    // A listener has no position to announce and is refused every message but `Resync`; its AoI went
    // out with the handshake.
    if matches!(session.role, PulseRole::Listener(_)) {
        session.held_until = now + RENEWAL_SETTLE_SECS;
        return;
    }
    // Suppress the connect-time teleport while out of world — our position is provisional behind the
    // loading screen. The teleport sent when the player is placed in-world (`PlayerTeleported`, via
    // `pulse_teleport_on_local_move`) announces the real position + realm once we have one. Nor is
    // it needed when the initial state carried this realm: the server has us there already, and
    // the inputs that follow move us on. A handshake without one carried no realm.
    let carried =
        session.initial_realm.is_some() && session.initial_realm == realm_name(session, realm);
    if !in_world {
        debug!("pulse: out of world at handshake, deferring teleport to spawn");
    } else if carried {
        debug!("pulse: the handshake's initial state carried the realm, no teleport");
    } else {
        send_teleport(session, realm, player);
    }
    // A fresh connection has its whole budget, so that teleport goes now, and ahead of the
    // announcement; so does a teleport or an emote the player made while the handshake was in
    // flight.
    release_paced(session, now);
    // The servers ignore the version the handshake carries, so it is announced as a message of its
    // own. Until the profile loads there is none, and the periodic announce (`profile::mod`) takes
    // it from there.
    if profile_version > 0 {
        send_profile_version(session, profile_version);
    }
}

/// Whether the current realm serves scenes off a local `dcl start` dev server, which the preview
/// server signals by listing the project's parcels in its `about`. Those realms all advertise the
/// same realm name, so their Pulse partition is keyed differently — see `resolve_lsd_realm`.
fn is_local_realm(realm: &CurrentRealm) -> bool {
    realm.is_local()
}

/// Keep a listening server's routing in step with the scenes it hosts: which context owns each
/// hosted parcel, a Pulse `Transport` per context, and the AoI the whole lot adds up to.
/// Registered in server mode only — a client has no listener and no server contexts.
fn update_listener_aoi(
    mut commands: Commands,
    session: Option<ResMut<PulseSession>>,
    definitions: Res<Assets<EntityDefinition>>,
    mut definition_events: EventReader<AssetEvent<EntityDefinition>>,
    crdt_contexts: Res<CrdtContexts>,
    scene_realms: Res<SceneRealms>,
    realm: Res<CurrentRealm>,
    states: Query<&GlobalCrdtState>,
    existing: Query<(Entity, &Transport), With<PulseSink>>,
    added_states: Query<(), Added<GlobalCrdtState>>,
    mut announced_default: Local<Option<String>>,
    mut scene_definitions: Local<HashSet<AssetId<EntityDefinition>>>,
    mut rebuild_pending: Local<bool>,
    grants: Res<PulseListenerGrants>,
) {
    // The whole map is rebuilt from scratch below, so only do it when one of its inputs moved: the
    // loaded scene definitions, the scene→context registry, a context's state landing (spawned by
    // deferred commands after its registration), the orchestrator's scene→realm map, or the realm a
    // scene without one of its own falls back to. Drained unconditionally — leaving events unread
    // just means reading a bigger backlog next frame.
    let mut definitions_changed = false;
    for event in definition_events.read() {
        definitions_changed |= match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                // profiles and wearables have no parcel pointers and never touch the map
                if definitions
                    .get(id)
                    .is_some_and(|d| definition_parcels(d).next().is_some())
                {
                    scene_definitions.insert(id);
                    true
                } else {
                    scene_definitions.remove(&id)
                }
            }
            // the asset is already gone, so only the record of what it was is left to ask
            AssetEvent::Removed { id } => scene_definitions.remove(&id),
            AssetEvent::Unused { .. } | AssetEvent::LoadedWithDependencies { .. } => false,
        };
    }
    // kept until a complete rebuild, so a change seen before the listener exists is not lost
    // With grants required, only the granted scene is announced: Pulse refuses the rest.
    let listened = grants
        .is_required()
        .then(|| grants.listened().map(|(scene, _)| scene.to_owned()));
    *rebuild_pending |= definitions_changed
        || crdt_contexts.is_changed()
        || scene_realms.is_changed()
        || !added_states.is_empty()
        || (grants.is_required() && grants.is_changed());

    let Some(session) = session else {
        return;
    };
    let session = session.into_inner();
    if session.role.listener_mut().is_none() {
        return;
    }
    // The realm for a scene that didn't come with one of its own — the one this process is on. On a
    // local preview that's the LSD key rather than the bare realm name every dev server advertises,
    // so a listener lands in the same partition its clients announce. `None` on an orchestrated
    // engine, which is on no realm at all: it hosts several at once and each scene states its own.
    // Not a resource, so it is compared rather than change-detected: `resolve_lsd_realm` can fill
    // the key in at any time.
    let default_realm = announced_realm(session, &realm);
    let default_changed = *announced_default != default_realm;
    if !*rebuild_pending && !default_changed {
        return;
    }
    *rebuild_pending = false;
    announced_default.clone_from(&default_realm);

    let Some(listener) = session.role.listener_mut() else {
        return;
    };

    // Every loaded entity definition with parcel pointers — which on a server is exactly the scenes
    // it hosts — mapped to the crdt context that scene runs on (one per room on an orchestrated
    // server, the shared one on the standalone local-dev server). Non-scene entities (profiles,
    // wearables) point at addresses and urns, so they fall out of the parse; a scene whose context
    // isn't registered yet simply isn't routable yet, and gets picked up on a later frame.
    let mut context_by_parcel: HashMap<String, HashMap<IVec2, Entity>> = HashMap::default();
    let mut live_contexts: HashSet<Entity> = HashSet::default();
    for (_, definition) in definitions.iter() {
        let mut parcels = definition_parcels(definition);
        let Some(first) = parcels.next() else {
            continue;
        };
        if listened
            .as_ref()
            .is_some_and(|scene| scene.as_deref() != Some(definition.id.as_str()))
        {
            continue;
        }
        let Some(context) = crdt_contexts.try_for_scene_hash(&definition.id) else {
            continue;
        };
        // A scene whose realm is neither stated nor inherited can't be announced — but it is the
        // only thing that's unroutable, so skip it rather than dropping the whole AoI.
        let Some(scene_realm) =
            scene_realms.for_scene_hash(&definition.id, default_realm.as_deref())
        else {
            continue;
        };
        live_contexts.insert(context);
        let realm_parcels = context_by_parcel.entry(scene_realm).or_default();
        for parcel in std::iter::once(first).chain(parcels) {
            realm_parcels.insert(parcel, context);
        }
    }

    // The transports that exist now, by the context each serves — the world is the record, so
    // there is no parallel map to fall out of step with it.
    let mut transport_for: HashMap<Entity, Entity> = existing
        .iter()
        .map(|(transport, served)| (served.context, transport))
        .collect();

    // A context that no longer hosts anything loses its transport, which drops every peer it was
    // carrying (the despawn observer sweeps them out of `ForeignPlayer.transports`) — the same
    // teardown a scene room gets when its room goes away.
    transport_for.retain(|context, transport| {
        let keep = live_contexts.contains(context);
        if !keep {
            if let Ok(mut entity) = commands.get_entity(*transport) {
                entity.despawn();
            }
        }
        keep
    });

    for &context in &live_contexts {
        if transport_for.contains_key(&context) {
            continue;
        }
        let Ok(state) = states.get(context) else {
            // spawned by deferred commands: `added_states` brings it back once the state lands
            continue;
        };
        // A whole transport, both halves, exactly like a client's: inbound state for this context
        // is attributed to it and delivered down its `PulseSink`, and anything queued on it is
        // drained by `drain_pulse_outbox` — which discards rather than transmits while the session
        // is a listener, since a listener may not send. The connection under all of them is the one
        // session link.
        let (sender, receiver) = mpsc::channel(1000);
        let transport = commands
            .spawn((
                Transport {
                    transport_type: TransportType::Pulse,
                    sender,
                    control: None,
                    context,
                },
                PulseOutbox(receiver),
                PulseSink(state.get_sender()),
            ))
            .id();
        transport_for.insert(context, transport);
    }

    // Routing points at the transports, not at the contexts behind them, so a despawn is the whole
    // teardown: a peer still pointed at a dead one simply stops resolving.
    listener.transport_by_parcel = context_by_parcel
        .into_iter()
        .map(|(realm, parcels)| {
            let parcels = parcels
                .into_iter()
                .filter_map(|(parcel, context)| Some((parcel, *transport_for.get(&context)?)))
                .collect();
            (realm, parcels)
        })
        .collect();

    // One entry per realm: a world as the bounding box of its hosted parcels (exact rects when
    // grants are required, since a grant admits nothing outside its own rects), anything else
    // with its parcels consolidated into one rect per contiguous rectangular block — blocks from
    // adjacent scenes in the same realm merging is fine, the AoI is only a filter. Sorted so an
    // unchanged AoI compares equal across frames (HashMap iteration order does not). A realm whose
    // scenes have no transport yet is left out: the server rejects a realm with no rects.
    let mut aoi: Vec<_> = listener
        .transport_by_parcel
        .iter()
        .filter(|(_, parcels)| !parcels.is_empty())
        .map(|(realm, parcels)| {
            // a grant admits only rects inside its own, so a granted scene is never boxed
            let parcel_rects = if listened.is_none() && is_world_realm(realm) {
                let min = parcels.keys().fold(IVec2::MAX, |a, b| a.min(*b));
                let max = parcels.keys().fold(IVec2::MIN, |a, b| a.max(*b));
                vec![parcel_rect(min, max)]
            } else {
                // ordered input: rects come out in its order
                let mut parcels: Vec<IVec2> = parcels.keys().copied().collect();
                parcels.sort_unstable_by_key(|p| (p.x, p.y));
                scene_regions(parcels.into_iter())
                    .into_iter()
                    .map(|region| parcel_rect(region.min, region.max))
                    .collect()
            };
            pulse::SceneListenerAoi {
                realm: realm.clone(),
                parcel_rects,
            }
        })
        .collect();
    aoi.sort_by(|a, b| a.realm.cmp(&b.realm));

    set_listener_aoi(session, aoi);
}

/// Whether `realm` is a world, judged by its name: a world served under its NAME or ENS name ends
/// in `.eth`, and a Genesis City realm or a local preview key never does. A world whose realm name
/// is something else (renamed, or with `.dcl.eth` stripped by the worlds server that publishes it)
/// is announced exactly. A world is announced as its bounding box, one rect however irregular it
/// is: only the world's own scenes are inside it, so the extra parcels are empty ground, and
/// routing still uses the exact parcels, so a peer standing there reaches no scene. With grants
/// required the granted scene is announced exactly, world or not.
fn is_world_realm(realm: &str) -> bool {
    realm.ends_with(".eth")
}

/// The parcels `rect` covers.
fn rect_area(rect: &pulse::ParcelRect) -> i64 {
    (i64::from(rect.max_x) - i64::from(rect.min_x) + 1)
        * (i64::from(rect.max_z) - i64::from(rect.min_z) + 1)
}

fn parcel_rect(min: IVec2, max: IVec2) -> pulse::ParcelRect {
    pulse::ParcelRect {
        min_x: min.x,
        min_z: min.y,
        max_x: max.x,
        max_z: max.y,
    }
}

/// The parcels a definition points at. Only scenes have any: profiles and wearables point at
/// addresses and urns.
fn definition_parcels(definition: &EntityDefinition) -> impl Iterator<Item = IVec2> + '_ {
    definition.pointers.iter().filter_map(|pointer| {
        let (x, z) = pointer.split_once(',')?;
        Some(IVec2::new(x.trim().parse().ok()?, z.trim().parse().ok()?))
    })
}

/// Record the AoI we want observed. Before the handshake it decides what the handshake carries,
/// and whether there is anything to connect for at all; afterwards `flush_listener_aoi` tells the
/// server, on its own schedule.
fn set_listener_aoi(session: &mut PulseSession, aoi: Vec<pulse::SceneListenerAoi>) {
    let Some(listener) = session.role.listener_mut() else {
        return;
    };
    if listener.aoi == aoi {
        return;
    }
    listener.aoi = aoi;
    // An empty set is not announceable — the server rejects a `SceneListenerUpdate` with no rects
    // and disconnects, and there is nothing to connect for either. On a live server it is also
    // nearly always momentary: a scene reload drops the old entity definition a frame before the
    // new one lands. So hold the last announced AoI and wait for the next non-empty one rather
    // than cycling the connection over a reload. `drive_connection` stays idle until there is
    // something to observe (`PulseRole::wants_connection`).
}

/// Bring the server's AoI up to date with ours: one `SceneListenerUpdate` carrying the current set
/// whenever it differs from the announced one, no sooner than [`AOI_UPDATE_MIN_INTERVAL_SECS`]
/// after the last. A run of changes inside one interval collapses into a single update of the
/// final set. The connection stays up and the server swaps the AoI in place, which costs no
/// re-authentication and no gap in the positional stream.
fn flush_listener_aoi(session: &mut PulseSession, now: f64) {
    let (Some(link), Connection::Established) = (session.link.as_mut(), &session.state) else {
        return;
    };
    let Some(listener) = session.role.listener_mut() else {
        return;
    };
    if listener.aoi.is_empty()
        || listener.aoi == listener.announced
        || now < listener.next_update_at
    {
        return;
    }

    listener.announced = listener.aoi.clone();
    listener.next_update_at = now + AOI_UPDATE_MIN_INTERVAL_SECS;
    let bytes = pulse::ClientMessage {
        message: Some(pulse::client_message::Message::SceneListenerUpdate(
            pulse::SceneListenerUpdate {
                aoi: listener.announced.clone(),
            },
        )),
    }
    .encode_to_vec();
    info!(
        "pulse: scene-listener AoI update sent ({}), {} bytes",
        describe_aoi(&listener.announced),
        bytes.len()
    );
    link.send(PulseFrame {
        bytes,
        reliability: PulseReliability::Reliable,
        kind: FrameKind::Control,
    });
}

/// The realm string we announce to Pulse — the partition key every participant must derive
/// identically (the server compares realms with an ordinal string match). Empty/missing is rejected
/// by the server. `None` until the realm name is known, and on a locally served realm until a
/// `b64-` addressed scene has loaded.
fn announced_realm(session: &PulseSession, realm: &CurrentRealm) -> Option<String> {
    let name = realm_name(session, realm);
    if name.is_none() && !common::structs::multi_tenant() && !is_local_realm(realm) {
        warn!("pulse: no realm name yet (no peers will be visible)");
    }
    name
}

/// The realm name as `announced_realm` resolves it, silently — for the per-frame inbound filter
/// and the replay hold, which retry rather than complain.
fn realm_name(session: &PulseSession, realm: &CurrentRealm) -> Option<String> {
    if let Some(announced) = session.realm_override.as_ref() {
        return Some(announced.clone());
    }

    // An orchestrated engine is on no realm of its own — `change_realm` leaves the name unset there
    // — and every scene it hosts states its own. Nothing to announce, and nothing missing, so this
    // returns before the warning below.
    if common::structs::multi_tenant() {
        return None;
    }

    if is_local_realm(realm) {
        // Every `dcl start` dev server advertises the same realm name, so a preview announces the
        // LSD key derived from the scene it serves instead — see `resolve_lsd_realm`.
        let LsdRealm::Resolved(key) = &session.lsd_realm else {
            debug!("pulse: local realm without a preview scene id yet; deferring announce");
            return None;
        };
        return Some(key.clone());
    }

    realm
        .config
        .realm_name
        .clone()
        .filter(|name| !name.is_empty())
}

/// Pulse's `FieldValidator` `MaxRealmLength`.
const PULSE_MAX_REALM_LENGTH: usize = 255;
const LSD_REALM_PREFIX: &str = "lsd:";
const LSD_REALM_HASHED_PREFIX: &str = "lsd:sha256:";

/// The Local Scene Development realm key for a preview scene entity id — the same string
/// `@dcl/sdk-commands` (`logic/lsd-realm.ts`) mints and unity-explorer derives, byte for byte.
/// Nothing is exchanged at runtime: every party computes this independently, so an implementation
/// that drifts doesn't error, its peers just never see it. Over the limit the id is hashed rather
/// than truncated for the same reason — over the id *including* its `b64-` prefix, lowercase hex.
fn lsd_realm_key(preview_scene_id: &str) -> String {
    let key = format!("{LSD_REALM_PREFIX}{preview_scene_id}");
    if key.len() <= PULSE_MAX_REALM_LENGTH {
        return key;
    }

    let digest = multihash_codetable::Code::Sha2_256.digest(preview_scene_id.as_bytes());
    let hex: String = digest.digest().iter().map(|b| format!("{b:02x}")).collect();
    format!("{LSD_REALM_HASHED_PREFIX}{hex}")
}

/// Resolve the LSD realm key for the local realm we're on and cache it on the session, then
/// re-announce if we already handshook without it. The key comes from the preview scene's *entity
/// id* — `b64-<base64(`{projectRoot}-{machineId}`)>`, minted by the dev server and served
/// identically to every client, so all of them land in the same partition. A locally computed
/// machine id could not do that (a LAN/QR preview peer would compute its own), and the dev
/// server's port could not either (it moves when the port is taken).
///
/// Which scene, and how it is looked up, follows unity-explorer's `LocalSceneEntityIdSource`
/// exactly: the dev server's `scene.json` names the project's base parcel, and the active entity
/// at that parcel is the scene. Asked of the server rather than picked out of whatever scenes
/// happen to be loaded here, so a workspace serving several projects keys off the same one on
/// every client.
fn resolve_lsd_realm(
    session: Option<ResMut<PulseSession>>,
    realm: Res<CurrentRealm>,
    ipfs: IpfsAssetServer,
    time: Res<Time>,
    player: Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
) {
    let Some(session) = session else {
        return;
    };
    let session = session.into_inner();
    if session.realm_override.is_some() {
        return;
    }
    if realm.is_changed() {
        session.lsd_realm = LsdRealm::Unresolved { retry_at: 0.0 };
    }
    if !is_local_realm(&realm) {
        return;
    }

    let now = time.elapsed_secs_f64();
    let preview_scene_id = match &mut session.lsd_realm {
        LsdRealm::Resolved(_) => return,
        LsdRealm::Unresolved { retry_at } if now < *retry_at => return,
        LsdRealm::Unresolved { .. } => {
            let base_url = realm
                .about_url
                .strip_suffix("/about")
                .unwrap_or(&realm.about_url)
                .to_owned();
            session.lsd_realm =
                LsdRealm::Fetching(fetch_preview_scene_id(ipfs.ipfs().clone(), base_url));
            return;
        }
        LsdRealm::Fetching(task) => {
            match task.complete() {
                None => return,
                Some(Ok(id)) => id,
                Some(Err(err)) => {
                    warn!("pulse: failed to resolve the local scene development realm, retrying: {err}");
                    session.lsd_realm = LsdRealm::Unresolved {
                        retry_at: now + RETRY_COOLDOWN_SECS,
                    };
                    return;
                }
            }
        }
    };

    let key = lsd_realm_key(&preview_scene_id);
    info!("pulse: local scene development realm resolved to {key}");
    session.lsd_realm = LsdRealm::Resolved(key);
    // A listener has no position to announce and is refused every message but `Resync`; the realm
    // it just learned reaches the server as an AoI update from `update_listener_aoi` instead.
    if matches!(session.role, PulseRole::Player(_))
        && matches!(session.state, Connection::Established)
        && in_world(&player)
    {
        send_teleport(session, &realm, &player);
        release_paced(session, now);
    }
}

/// The dev server's two-step lookup of the preview scene's entity id, as unity-explorer does it:
/// `GET {realm}/scene.json` for the project's base parcel, then the active entity at that parcel.
fn fetch_preview_scene_id(ipfs: Arc<IpfsIo>, base_url: String) -> Task<Result<String, String>> {
    #[derive(serde::Deserialize)]
    struct SceneJson {
        scene: SceneJsonScene,
    }
    #[derive(serde::Deserialize)]
    struct SceneJsonScene {
        base: String,
    }

    IoTaskPool::get().spawn_compat(async move {
        let url = format!("{base_url}/scene.json");
        let scene_json: SceneJson = ipfs
            .client()
            .get(&url)
            .send()
            .await
            .and_then(|response| response.error_for_status())
            .map_err(|e| format!("{url}: {e}"))?
            .json()
            .await
            .map_err(|e| format!("{url}: {e}"))?;
        let base = scene_json.scene.base;

        let entities = ipfs
            .active_entities(ActiveEntitiesRequest::Pointers(vec![base.clone()]), None)
            .await
            .map_err(|e| format!("active entities at {base}: {e}"))?;
        entities
            .into_iter()
            .next()
            .map(|entity| entity.id)
            .ok_or_else(|| format!("no active entity at base parcel {base}"))
    })
}

/// Whether the local player is placed in the world rather than sitting behind the loading screen on
/// a provisional position. No player at all (a server) counts as in-world: there is nothing
/// provisional about a position that does not exist.
fn in_world(player: &Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>) -> bool {
    !player.single().map(|(_, out)| out).unwrap_or(false)
}

/// Send a `TeleportRequest` announcing our current realm + position, so the server (re)starts
/// streaming same-realm peers (peers in different realms never see each other). The `realm` string is
/// the load-bearing field; a one-frame stale position is corrected by the next movement packet. Sent
/// reliably, as the pacer lets it out, and only where [`send_teleport_at`] offers one; no-op without
/// a realm name. Used both on first handshake and on every later realm change (the server supports
/// same-peer re-teleports).
fn send_teleport(
    session: &mut PulseSession,
    realm: &CurrentRealm,
    player: &Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
) {
    let world = player
        .single()
        .map(|(transform, _)| transform.translation())
        .unwrap_or(Vec3::ZERO);
    send_teleport_at(session, realm, world);
}

/// Send a `TeleportRequest` for an explicit Bevy world-space position. Used by [`send_teleport`] (the
/// player's current position) and by [`pulse_teleport_on_local_move`] (an instant move, whose final
/// position is passed directly so it doesn't depend on transform propagation having run this frame).
///
/// The request is offered to the session's pacer, which lets it out when the servers' event budget
/// allows, and drops it for a newer one if that is not yet. Whoever knows the time releases what is
/// due at once ([`release_paced`]); `drain_pulse_outbox` does so every frame. Only a player offers
/// one, on a live link whose handshake is being signed, awaits its answer or was accepted
/// ([`PulseSession::offers_paced`]): a teleport made while the handshake is in flight waits for the
/// acceptance, and one made before signing starts, while `Connecting` or `Idle`, is dropped: the
/// handshake's initial state, built then, carries the pose instead.
fn send_teleport_at(session: &mut PulseSession, realm: &CurrentRealm, world: Vec3) {
    if !session.offers_paced() {
        return;
    }

    let Some(realm_name) = announced_realm(session, realm) else {
        return;
    };

    // Bevy render position → DCL world coords (the `-z` flip), then split into parcel + local —
    // exactly the inverse of how inbound state is decoded.
    let dcl = DclTranslation::from_bevy_translation(world).0;
    let dcl = Vec3::new(dcl[0], dcl[1], dcl[2]);
    // The server refuses an out-of-grid teleport for good. Within the realm it is owed until
    // re-entry; into another realm it goes now from the nearest edge, and re-entry snaps again.
    let encoded = match session.grid.encode_to_parcel(dcl) {
        Some(encoded) => {
            session.teleport_owed = false;
            encoded
        }
        None => {
            super::warn_out_of_grid(super::OutOfGrid::Teleport, dcl);
            session.teleport_owed = true;
            if session.placed_realm.as_deref() == Some(realm_name.as_str()) {
                return;
            }
            let Some(edge) = session.grid.encode_clamped(dcl) else {
                return;
            };
            edge
        }
    };
    let (parcel_index, local) = encoded;
    session.placed_realm = Some(realm_name.clone());

    let teleport = pulse::TeleportRequest {
        parcel_index,
        position_x: pulse::TeleportRequest::position_x_quantized(local.x),
        position_y: pulse::TeleportRequest::position_y_quantized(local.y),
        position_z: pulse::TeleportRequest::position_z_quantized(local.z),
        realm: realm_name.clone(),
    };
    let message = pulse::ClientMessage {
        message: Some(pulse::client_message::Message::Teleport(teleport)),
    };
    session.pacer.offer(PulseFrame {
        bytes: message.encode_to_vec(),
        reliability: PulseReliability::Reliable,
        kind: FrameKind::Teleport,
    });
    debug!("pulse: teleport queued (realm {realm_name}, parcel {parcel_index})");
}

/// Send a `ProfileVersionAnnouncement` for `version`, reliably: peers fetch the profile when it is
/// newer than the one they hold. No-op without a live link.
fn send_profile_version(session: &mut PulseSession, version: i32) {
    let Some(link) = session.link.as_mut() else {
        return;
    };
    let message = pulse::ClientMessage {
        message: Some(pulse::client_message::Message::ProfileAnnouncement(
            pulse::ProfileVersionAnnouncement { version },
        )),
    };
    link.send(PulseFrame {
        bytes: message.encode_to_vec(),
        reliability: PulseReliability::Reliable,
        kind: FrameKind::Control,
    });
    info!("pulse: profile version {version} announced");
}

/// The local player was instantly repositioned (durationless `move_player_to`, `teleport_player`, a
/// spawn snap). Announce it to the Pulse server as a `TeleportRequest` so peers snap to the new
/// position instead of interpolating across the jump. The event carries the final world position, so
/// this doesn't depend on `GlobalTransform` propagation having run this frame. Only a player
/// announces one, from the moment its handshake is being signed ([`send_teleport_at`]): a teleport
/// made while the handshake is in flight goes out on the acceptance, and one made before signing
/// starts, while `Connecting` or `Idle`, is dropped, the handshake's initial state carrying the pose
/// instead.
fn pulse_teleport_on_local_move(
    session: Option<ResMut<PulseSession>>,
    realm: Res<CurrentRealm>,
    mut events: EventReader<PlayerTeleported>,
) {
    // Coalesce to the latest reposition this frame; earlier ones are superseded.
    let Some(position) = events.read().last().map(|ev| ev.position) else {
        return;
    };
    let Some(mut session) = session else {
        return;
    };
    send_teleport_at(&mut session, &realm, position);
}

/// Send the teleport skipped outside the parcel grid once the player is back inside it.
fn pulse_teleport_on_grid_reentry(
    session: Option<ResMut<PulseSession>>,
    realm: Res<CurrentRealm>,
    player: Query<(&GlobalTransform, Has<OutOfWorld>), With<PrimaryUser>>,
) {
    let Some(mut session) = session else {
        return;
    };
    if !session.teleport_owed {
        return;
    }
    // Behind the loading screen the position is provisional; the spawn teleport announces it.
    let Ok((transform, false)) = player.single() else {
        return;
    };
    let world = transform.translation();
    let dcl = DclTranslation::from_bevy_translation(world).0;
    if session
        .grid
        .encode_to_parcel(Vec3::new(dcl[0], dcl[1], dcl[2]))
        .is_some()
    {
        send_teleport_at(&mut session, &realm, world);
    }
}

/// What a handshake says about where the player already is: the last pose built, the realm it is
/// in and, if an emote is still playing (a loop, or a one-shot within its duration), which one and
/// how long ago it started. `None` out of world, where a position behind the loading screen is
/// provisional, and with no pose to restore or no realm to put it in.
fn initial_state(
    last_state: Option<&pulse::PlayerState>,
    emote: Option<&LocalEmote>,
    realm: Option<&str>,
    in_world: bool,
    now: f64,
) -> Option<pulse::PlayerInitialState> {
    if !in_world {
        return None;
    }
    let mut initial = pulse::PlayerInitialState {
        state: Some(last_state?.clone()),
        realm: realm?.to_owned(),
        ..default()
    };

    if let Some(emote) = emote {
        // A duration of 0 is none: the emote loops.
        let duration_ms = emote.duration_ms.filter(|&duration| duration > 0);
        let elapsed_ms = ((now - emote.started_at) * 1000.0) as u32;
        if duration_ms.is_none_or(|duration| elapsed_ms < duration) {
            initial.emote_id = Some(emote.urn.clone());
            initial.emote_duration_ms = duration_ms;
            initial.emote_start_offset_ms = Some(elapsed_ms).filter(|&elapsed| elapsed > 0);
            initial.emote_mask = emote.mask;
        }
    }
    Some(initial)
}

/// Build a `SceneListenerHandshakeRequest`: the same signed-fetch auth chain as the player handshake
/// (the server authenticates both through one pipeline), plus the announced AoI — the parcels this
/// server hosts, per realm. No initial state — a listener is never a subject.
async fn build_listener_handshake_request(
    wallet: &Wallet,
    server_id: &str,
    aoi: Vec<pulse::SceneListenerAoi>,
    grant: Option<pulse::SceneListenerGrant>,
) -> Result<pulse::SceneListenerHandshakeRequest, String> {
    Ok(pulse::SceneListenerHandshakeRequest {
        protocol_features: 0,
        auth_chain: build_auth_chain(wallet, server_id).await?,
        aoi,
        grant,
    })
}

/// Build a `HandshakeRequest`: sign `connect:/{server_id}:{ts}:{}` with the local identity and pack
/// the resulting auth chain into the platform's canonical `x-identity-*` dictionary (JSON object,
/// every value a string), serialized as UTF-8 bytes — identical in shape to the HTTP signed-fetch
/// headers, just carried in a protobuf `bytes` field. Mirrors Unity's `BuildAuthChain`.
/// `initial_state` is where the player already is, when it has been anywhere (see [`initial_state`]).
async fn build_handshake_request(
    wallet: &Wallet,
    server_id: &str,
    profile_version: i32,
    initial_state: Option<pulse::PlayerInitialState>,
) -> Result<pulse::HandshakeRequest, String> {
    Ok(pulse::HandshakeRequest {
        protocol_features: super::FEATURE_SCENE_ANIMATION,
        auth_chain: build_auth_chain(wallet, server_id).await?,
        profile_version,
        initial_state,
    })
}

fn unix_millis() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

/// The signed-fetch auth chain both handshakes carry: sign `connect:/{server_id}:{ts}:{}` with the
/// local identity and pack the resulting chain into the platform's canonical `x-identity-*`
/// dictionary (JSON object, every value a string) as UTF-8 bytes — identical in shape to the HTTP
/// signed-fetch headers, just carried in a protobuf `bytes` field. Mirrors Unity's `BuildAuthChain`.
async fn build_auth_chain(wallet: &Wallet, server_id: &str) -> Result<Vec<u8>, String> {
    let timestamp = web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();

    // NB: not lowercased — the server verifies the signature over this exact string, and Unity
    // signs it verbatim.
    let payload = format!("connect:/{server_id}:{timestamp}:{{}}");
    let auth_chain = wallet
        .sign_message(payload)
        .await
        .map_err(|e| e.to_string())?;

    let mut dict = serde_json::Map::new();
    for header in auth_chain.headers() {
        let (key, value) = header.map_err(|e| e.to_string())?;
        dict.insert(key, serde_json::Value::String(value));
    }
    dict.insert(
        "x-identity-timestamp".to_owned(),
        serde_json::Value::String(timestamp.to_string()),
    );
    dict.insert(
        "x-identity-metadata".to_owned(),
        serde_json::Value::String("{}".to_owned()),
    );
    serde_json::to_vec(&dict).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        configure_pulse, lsd_realm_key, parse_certificate_hash, send_registrations, transport,
        FrameKind, PulseConfig, PulseFrame, PulseReliability, SceneContentIndices,
        DEFAULT_PULSE_PORT,
    };
    use bevy::prelude::*;

    /// a registration the link's queue has no room for is forgotten: the next input that names the
    /// file registers it again, under a new index
    #[test]
    fn a_registration_the_queue_refuses_is_made_again() {
        let mut indices = SceneContentIndices::default();
        let (mut link, _driver) = transport::pulse_channels(1);

        let sent = indices.index_of("scene", "walk", 0.0).unwrap();
        let registrations = indices.take_unsent();
        send_registrations(&mut link, &mut indices, registrations);
        assert_eq!(indices.index_of("scene", "walk", 1.0), Some(sent), "held");

        // the queue's one place is taken
        let refused = indices.index_of("scene", "jump", 2.0).unwrap();
        let registrations = indices.take_unsent();
        send_registrations(&mut link, &mut indices, registrations);
        let again = indices.index_of("scene", "jump", 3.0).unwrap();
        assert!(again > refused);
        assert_eq!(indices.take_unsent().len(), 1);
        assert!(!link.send(PulseFrame {
            bytes: Vec::new(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        }));
    }

    /// Hex in either case, or the base64 the Pulse dev server logs — the same digest; anything
    /// that is not exactly 32 bytes is refused.
    #[test]
    fn certificate_hash_is_a_sha256_in_hex_or_base64() {
        let hex = "391d5e8c087abc6e76bc6f76a3aa79cd199b66949c3a0466e9d6526790aceb9e";
        let digest = parse_certificate_hash(hex).unwrap();
        assert_eq!(digest[..3], [0x39, 0x1d, 0x5e]);
        assert_eq!(digest[31], 0x9e);
        assert_eq!(parse_certificate_hash(&hex.to_uppercase()), Ok(digest));
        assert_eq!(
            parse_certificate_hash(" OR1ejAh6vG52vG92o6p5zRmbZpScOgRm6dZSZ5Cs654= "),
            Ok(digest)
        );
        for bad in [
            "",
            "ab",
            &hex[..62],
            &format!("{hex}00"),
            &"zz".repeat(32),
            &"+a".repeat(32),
            "OR1ejAh6vG52vG92o6p5zRmbZpScOgRm6dZSZ5Cs6w==",
            "OR1ejAh6vG52vG92o6p5zRmbZpScOgRm6dZSZ5Cs654",
        ] {
            assert!(parse_certificate_hash(bad).is_err(), "`{bad}`");
        }
    }

    /// The endpoint `configure_pulse` settles on for a given env var (and whatever override is
    /// latched).
    fn configured_endpoint(env: Option<&str>) -> String {
        match env {
            Some(env) => std::env::set_var("PULSE_SERVER", env),
            None => std::env::remove_var("PULSE_SERVER"),
        }
        let mut app = App::new();
        app.add_systems(Startup, configure_pulse);
        app.update();
        let config = app.world().resource::<PulseConfig>();
        format!("{}:{}", config.transport.host, config.transport.port)
    }

    /// The env var beats the base domain, the `--pulse-server` override beats both, and a bare
    /// host takes the platform port. One test rather than several: the env var is process-wide
    /// and the override latches once.
    #[test]
    fn endpoint_precedence() {
        assert_eq!(
            configured_endpoint(None),
            format!("pulse-server.decentraland.org:{DEFAULT_PULSE_PORT}")
        );
        assert_eq!(configured_endpoint(Some("env:2")), "env:2");
        assert_eq!(
            configured_endpoint(Some("env")),
            format!("env:{DEFAULT_PULSE_PORT}")
        );
        common::base_domain::set_services([(
            common::base_domain::Service::PulseServer,
            "startup:1",
        )])
        .unwrap();
        assert_eq!(configured_endpoint(Some("env:2")), "startup:1");
        std::env::remove_var("PULSE_SERVER");
    }

    /// The worked examples published in js-sdk-toolchain's `docs/lsd-identity-and-pulse-realm.md`
    /// (`machineId = "dev-box"`). No party ever sends this key, so drifting from the CLI that mints
    /// it and the other explorers that derive it is silent — hence pinning it here.
    #[test]
    fn matches_the_published_vectors() {
        // project root `/home/dev/my-scene`
        assert_eq!(
            lsd_realm_key("b64-L2hvbWUvZGV2L215LXNjZW5lLWRldi1ib3g="),
            "lsd:b64-L2hvbWUvZGV2L215LXNjZW5lLWRldi1ib3g="
        );

        // project root `/home/dev/` + 200 `a`s — 300 characters raw, so it collapses
        assert_eq!(
            lsd_realm_key(
                "b64-L2hvbWUvZGV2L2FhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhLWRldi1ib3g="
            ),
            "lsd:sha256:783635fb50eadaed0300d80104920bfc55894d5ad2ab69ab6b48c6ff1ddb9da5"
        );
    }

    /// Hashed strictly past `MaxRealmLength`, never at it — a boundary the server would enforce as
    /// a disconnect and the other implementations only as invisibility.
    #[test]
    fn collapses_only_past_the_limit() {
        let at_the_limit = format!("b64-{}", "a".repeat(247));
        assert_eq!(lsd_realm_key(&at_the_limit).len(), 255);
        assert!(lsd_realm_key(&at_the_limit).ends_with(&at_the_limit));

        let over = format!("b64-{}", "a".repeat(248));
        assert_eq!(lsd_realm_key(&over).len(), 75);
        assert!(lsd_realm_key(&over).starts_with("lsd:sha256:"));
    }
}

#[cfg(test)]
mod connection_tests;

#[cfg(test)]
mod listener_aoi_tests;
