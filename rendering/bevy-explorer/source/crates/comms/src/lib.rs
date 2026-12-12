#![forbid(unsafe_code)]

pub mod access_status;
pub mod adapter;
mod anim_announce;
pub mod archipelago;
mod automation;
pub mod broadcast_position;
pub mod chat_reaction;
pub mod community_chat;
pub mod connectivity;
mod gait;
pub mod global_crdt;
#[cfg(feature = "livekit")]
pub mod livekit;
/// Publishes the messages queued on the LiveKit rooms; without LiveKit there is none to publish.
#[cfg(feature = "livekit")]
pub use livekit::room::plugin::process_network_message as publish_outgoing_messages;
#[cfg(not(feature = "livekit"))]
pub fn publish_outgoing_messages() {}
pub mod moderation;
mod movement_animation;
pub mod nearby_mutes;
pub mod preview;
#[cfg(feature = "livekit")]
pub mod private_chat;
pub mod profile;
pub mod pulse;
pub mod recovery;
pub mod room_connection;
mod scene_bans;
mod scene_crdt;
pub mod scene_messages;
pub mod scene_rooms;
pub mod scene_topics;
pub mod signed_login;
pub mod speaking;
#[cfg(test)]
mod test;
mod traffic;
#[cfg(feature = "transport_debug")]
mod transport_debug;
#[cfg(feature = "livekit")]
pub mod voice_chat;
pub mod websocket_room;

use std::marker::PhantomData;

use alloy_core::primitives::Address;
use bevy::{ecs::system::SystemParam, prelude::*};
use common::structs::{CurrentRealm, EmoteMask, MicState, WorldHold};
use preview::PreviewPlugin;
use serde::Serialize;
use signed_login::{SignedLoginPlugin, StartSignedLogin};
use tokio::sync::mpsc::Sender;

use dcl_component::{
    proto_components::{kernel::comms::rfc4, pulse as pulse_proto},
    DclWriter, ToDclWriter,
};
use prost::Message as _;
use wallet::Wallet;

use crate::global_crdt::ChannelControl;
pub use moderation::{
    AdmissionView, BanScope, BlockedOrBanned, SceneAdmission, SceneRoomModeration,
};
pub use scene_bans::SceneBanGate;

use self::{
    archipelago::{ArchipelagoPlugin, StartArchipelago},
    broadcast_position::BroadcastPositionPlugin,
    global_crdt::GlobalCrdtPlugin,
    profile::UserProfilePlugin,
    pulse::{
        from_movement,
        transport::{FrameKind, PulseFrame, PulseReliability},
        LocalEmote, PulseCtx,
    },
    websocket_room::{StartWsRoom, WebsocketRoomPlugin},
};

#[cfg(feature = "livekit")]
use self::livekit::{plugin::LivekitPlugin, StartLivekit};

use common::base_domain::Service;

fn gatekeeper_url() -> String {
    common::base_domain::url(Service::CommsGatekeeper, "/get-scene-adapter")
}
fn preview_gatekeeper_url() -> String {
    common::base_domain::url(Service::PreviewGatekeeper, "/get-scene-adapter")
}
// Authoritative-server endpoints: yield a token with the LiveKit identity
// `authoritative-server`, which clients target for authoritative-scene traffic.
fn server_gatekeeper_url() -> String {
    common::base_domain::url(Service::CommsGatekeeper, "/get-server-scene-adapter")
}
fn preview_server_gatekeeper_url() -> String {
    common::base_domain::url(Service::PreviewGatekeeper, "/get-server-scene-adapter")
}

pub mod chat_marker_things {
    pub const EMOTE: char = '␐';

    pub const ALL: [char; 3] = [EMOTE, '␑', '␆'];
}

/// The local state shared by scene runners with and without network transports.
/// Offline renderers install only this plugin and never start account or room services.
pub struct LocalSceneCommsPlugin;

impl Plugin for LocalSceneCommsPlugin {
    fn build(&self, app: &mut App) {
        app.add_event::<SetCurrentScene>()
            .init_resource::<SceneRoomConnection>()
            .init_resource::<SceneAdmission>()
            .init_resource::<ServerSceneRooms>()
            .init_resource::<MicState>()
            .init_resource::<global_crdt::NearbyPanning>()
            .init_resource::<nearby_mutes::NearbyMutes>()
            .init_resource::<profile::CurrentUserProfile>()
            .add_event::<common::structs::PreviewCommand>()
            .add_event::<common::structs::PlayerTeleported>()
            .add_event::<common::runtime_analytics::RuntimeAnalytics>()
            .add_plugins((
                GlobalCrdtPlugin,
                chat_reaction::ChatReactionPlugin,
                scene_topics::SceneTopicsPlugin,
            ));
    }
}

pub struct CommsPlugin;

impl Plugin for CommsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(LocalSceneCommsPlugin)
            .init_resource::<DisableSceneRoomGatekeeper>()
            .insert_resource(SceneRoomAdapterOverride(
                std::env::var("DCL_SCENE_ROOM_ADAPTER").ok(),
            ));

        app.add_plugins((
            room_connection::RoomConnectionPlugin,
            connectivity::ConnectivityPlugin,
            WebsocketRoomPlugin,
            SignedLoginPlugin,
            ArchipelagoPlugin,
            BroadcastPositionPlugin,
            UserProfilePlugin,
            PreviewPlugin,
            automation::CommsAutomationPlugin,
            nearby_mutes::NearbyMutesPlugin,
            speaking::SpeakingPlugin,
        ));

        #[cfg(feature = "livekit")]
        app.add_plugins((
            LivekitPlugin,
            private_chat::PrivateChatPlugin,
            voice_chat::VoiceChatPlugin,
        ));
        // Pulse movement transport. Inert until a `pulse::plugin::PulseConfig` resource is
        // inserted; the driver (native ENet thread / wasm no-op) is selected at compile time.
        app.add_plugins(pulse::plugin::PulsePlugin);

        app.add_systems(
            Update,
            (
                process_realm_change.run_if(not(resource_exists::<WorldHold>)),
                (connect_scene_room, update_scene_connection)
                    .chain()
                    .before(room_connection::finish_credentials),
            ),
        );

        #[cfg(feature = "transport_debug")]
        app.add_plugins(transport_debug::TransportDebugPlugin);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum TransportType {
    WebsocketRoom,
    Livekit,
    Archipelago,
    /// The realm's high-frequency avatar-state carrier (UDP/ENet). A real transport entity whose
    /// channel feeds a bridge that converts rfc4 bytes into Pulse `ClientMessage`s; spawned only on
    /// livekit realms (see `pulse::plugin`).
    Pulse,
}

bitflags::bitflags! {
    /// Which transports a broadcast targets, so a sender declares intent once (`broadcast_to`)
    /// instead of repeating `transport_type != X` filters at every call site. Flags compose, so a
    /// message bound for several transports is a single `broadcast_to` call (e.g.
    /// `PRIMARY | ARCHIPELAGO`) rather than one per transport. Pulse is just another transport here:
    /// its entity's channel feeds a bridge that converts the rfc4 bytes into Pulse `ClientMessage`s
    /// (see `pulse::plugin`), and drops anything it can't convert — so only `PULSE`-targeted
    /// (avatar-state) messages should carry the bit.
    #[derive(Clone, Copy, Debug)]
    pub struct BroadcastTarget: u8 {
        /// The local websocket dev server (the realm's non-LiveKit avatar-state byte transport).
        const WEBSOCKET = 1 << 0;
        const LIVEKIT = 1 << 1;
        /// The Archipelago island-assignment transport.
        const ARCHIPELAGO = 1 << 2;
        /// The realm's Pulse avatar-state transport (only carries convertible avatar state), and
        /// the only carrier of avatar state — movement, emotes and profile-version announcements
        /// all target this alone.
        const PULSE = 1 << 4;
    }
}

impl BroadcastTarget {
    fn flag_for(transport_type: &TransportType) -> BroadcastTarget {
        match transport_type {
            TransportType::WebsocketRoom => BroadcastTarget::WEBSOCKET,
            TransportType::Livekit => BroadcastTarget::LIVEKIT,
            TransportType::Archipelago => BroadcastTarget::ARCHIPELAGO,
            TransportType::Pulse => BroadcastTarget::PULSE,
        }
    }

    pub fn includes(self, transport_type: &TransportType) -> bool {
        self.contains(Self::flag_for(transport_type))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum NetworkMessageRecipient {
    All,
    Peer(Address),
    AuthServer,
    /// The server's message router on the private chat room, which fans community chat out to
    /// the community's members (see [`community_chat`]).
    MessageRouter,
}

/// A queued broadcast that carries its own per-transport encodings rather than pre-resolved bytes,
/// so a single message reaches transports that want different wire forms. Each receive side pulls the
/// representation it needs off [`Broadcast`]: byte transports (websocket/livekit/archipelago) take
/// `to_rfc4`; the Pulse transport takes `to_pulse`. Byte-only sends box already-encoded rfc4 bytes
/// (a `Vec<u8>`), while dual-representation messages (movement, emote) build each form on demand.
pub struct NetworkMessage {
    pub(crate) message: Box<dyn Broadcast>,
    pub unreliable: bool,
    pub recipient: NetworkMessageRecipient,
    /// LiveKit data-packet topic. Only LiveKit transports carry it; the rest ignore it.
    pub topic: Option<String>,
}

impl NetworkMessage {
    pub fn unreliable<D: ToDclWriter>(message: &D) -> Self {
        let mut data = Vec::new();
        let mut writer = DclWriter::new(&mut data);
        message.to_writer(&mut writer);
        Self {
            message: Box::new(data),
            unreliable: true,
            recipient: NetworkMessageRecipient::All,
            topic: None,
        }
    }

    pub fn reliable<D: ToDclWriter>(message: &D) -> Self {
        Self {
            unreliable: false,
            ..Self::unreliable(message)
        }
    }

    pub fn targetted_reliable<D: ToDclWriter>(
        message: &D,
        recipient: NetworkMessageRecipient,
    ) -> Self {
        Self {
            unreliable: false,
            recipient,
            ..Self::unreliable(message)
        }
    }
}

/// A message's per-transport representations. A type implements only the forms it has: the trivial
/// `Vec<u8>` carrier is already-encoded rfc4 bytes (no Pulse form), while dual-representation types
/// (movement, emote) build both, so each transport gets its native encoding without the other having
/// to re-decode. The receive side of every transport pulls the form it wants through this trait.
pub trait Broadcast: Send + Sync {
    /// rfc4 wire bytes for byte transports. `None` if this message has no rfc4 form.
    fn to_rfc4(&self) -> Option<Vec<u8>>;
    /// A Pulse frame for the Pulse transport. `None` (the default) if there's no Pulse form — so a
    /// byte-only message queued onto the Pulse transport is simply dropped there.
    fn to_pulse(&self, ctx: &mut PulseCtx) -> Option<PulseFrame> {
        let _ = ctx;
        None
    }
    /// Whether a client also sends this, when it targets Pulse alone, to the scene's
    /// `authoritative-server` on every LiveKit room. Only profile announcements: the server
    /// consumes them from a room, while it reads avatar state from Pulse and drops it from byte
    /// transports (`global_crdt::process_transport_updates`).
    fn copy_to_auth_server(&self) -> bool {
        false
    }
}

/// The trivial carrier: already-encoded rfc4 bytes. Byte-only senders encode upfront (via the
/// [`NetworkMessage`] constructors / [`broadcast_to`]) and box the bytes; Pulse drops them.
impl Broadcast for Vec<u8> {
    fn to_rfc4(&self) -> Option<Vec<u8>> {
        Some(self.clone())
    }
}

impl Broadcast for rfc4::Movement {
    fn to_rfc4(&self) -> Option<Vec<u8>> {
        Some(encode_packet(rfc4::packet::Message::Movement(self.clone())))
    }

    fn to_pulse(&self, ctx: &mut PulseCtx) -> Option<PulseFrame> {
        // Outside the grid the stale state is dropped too, so no emote or handshake carries it.
        let Some(state) = from_movement(self, ctx.grid) else {
            *ctx.last_state = None;
            return None;
        };
        // Cache the full state so a following emote can attach it — the Pulse server rejects an
        // `EmoteStart` with a null `player_state` — and the next handshake can carry it.
        *ctx.last_state = Some(state.clone());
        Some(PulseFrame {
            bytes: pulse_proto::ClientMessage {
                message: Some(pulse_proto::client_message::Message::Input(
                    pulse_proto::PlayerStateInput { state: Some(state) },
                )),
            }
            .encode_to_vec(),
            reliability: PulseReliability::UnreliableSequenced,
            kind: FrameKind::Input,
        })
    }
}

/// The longest one-shot the Pulse servers accept on an `EmoteStart` or handshake initial state
/// (dcl-one `hardening.rs` `DEFAULT_MAX_EMOTE_DURATION_MS`); a longer one ends the session for good.
pub const PULSE_MAX_EMOTE_DURATION_MS: u32 = 60_000;

/// The duration a one-shot goes out with over Pulse. One longer than the servers accept goes out
/// as `None`, like a loop: the sender ends it with an explicit stop, so observers see it whole
/// rather than cut at the cap.
pub fn pulse_emote_duration(duration_ms: Option<u32>) -> Option<u32> {
    duration_ms.filter(|&duration| duration <= PULSE_MAX_EMOTE_DURATION_MS)
}

/// A local emote start or stop. Dual-representation: an rfc4 `PlayerEmote` for byte transports and a
/// Pulse `EmoteStart`/`EmoteStop` for Pulse. Sent via [`broadcast`].
#[derive(Clone)]
pub struct Emote {
    pub urn: String,
    pub incremental_id: u32,
    pub timestamp: f64,
    /// `Some` for a one-shot (the Pulse server auto-completes it after the duration); `None` for a
    /// looping emote (ended by a later `stopping` send). Ignored on a stop.
    pub duration_ms: Option<u32>,
    /// A stop: clears a looping emote. rfc4 `is_stopping = true` / Pulse `EmoteStop`.
    pub stopping: bool,
    /// Which bones the emote drives. Sent over Pulse only: rfc4 `PlayerEmote.mask` (11) exists in
    /// the protocol but this client does not populate it yet.
    pub mask: EmoteMask,
}

impl Broadcast for Emote {
    fn to_rfc4(&self) -> Option<Vec<u8>> {
        Some(encode_packet(rfc4::packet::Message::PlayerEmote(
            rfc4::PlayerEmote {
                incremental_id: self.incremental_id,
                urn: self.urn.clone(),
                timestamp: self.timestamp as f32,
                is_stopping: Some(self.stopping),
                mask: None,
            },
        )))
    }

    fn to_pulse(&self, ctx: &mut PulseCtx) -> Option<PulseFrame> {
        let message = if self.stopping {
            *ctx.local_emote = None;
            pulse_proto::client_message::Message::EmoteStop(pulse_proto::EmoteStop {})
        } else {
            // The server rejects an `EmoteStart` with a null `player_state`. If we haven't sent any
            // movement yet there's nothing to attach, so skip the start rather than be disconnected;
            // an emote after the first movement goes out fine.
            let state = ctx.last_state.clone()?;
            let duration_ms = pulse_emote_duration(self.duration_ms);
            *ctx.local_emote = Some(LocalEmote {
                urn: self.urn.clone(),
                duration_ms,
                mask: self.mask.to_wire(),
                started_at: ctx.now,
            });
            pulse_proto::client_message::Message::EmoteStart(pulse_proto::EmoteStart {
                emote_id: self.urn.clone(),
                duration_ms,
                player_state: Some(state),
                mask: self.mask.to_wire(),
            })
        };
        Some(PulseFrame {
            bytes: pulse_proto::ClientMessage {
                message: Some(message),
            }
            .encode_to_vec(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Emote,
        })
    }
}

impl Broadcast for rfc4::AnnounceProfileVersion {
    fn to_rfc4(&self) -> Option<Vec<u8>> {
        Some(encode_packet(rfc4::packet::Message::ProfileVersion(
            self.clone(),
        )))
    }

    fn to_pulse(&self, _ctx: &mut PulseCtx) -> Option<PulseFrame> {
        Some(PulseFrame {
            bytes: pulse_proto::ClientMessage {
                message: Some(pulse_proto::client_message::Message::ProfileAnnouncement(
                    pulse_proto::ProfileVersionAnnouncement {
                        version: self.profile_version as i32,
                    },
                )),
            }
            .encode_to_vec(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        })
    }

    fn copy_to_auth_server(&self) -> bool {
        true
    }
}

/// A local profile update. Dual-representation: byte transports get the full rfc4 `ProfileResponse`
/// (peers apply it directly), while Pulse — which carries no profile payload — gets only a
/// `ProfileVersionAnnouncement`, on which peers refetch the profile from catalyst.
#[derive(Clone)]
pub struct ProfileUpdate {
    pub serialized_profile: String,
    pub base_url: String,
    pub version: u32,
}

impl Broadcast for ProfileUpdate {
    fn to_rfc4(&self) -> Option<Vec<u8>> {
        Some(encode_packet(rfc4::packet::Message::ProfileResponse(
            rfc4::ProfileResponse {
                serialized_profile: self.serialized_profile.clone(),
                base_url: self.base_url.clone(),
            },
        )))
    }

    fn to_pulse(&self, _ctx: &mut PulseCtx) -> Option<PulseFrame> {
        Some(PulseFrame {
            bytes: pulse_proto::ClientMessage {
                message: Some(pulse_proto::client_message::Message::ProfileAnnouncement(
                    pulse_proto::ProfileVersionAnnouncement {
                        version: self.version as i32,
                    },
                )),
            }
            .encode_to_vec(),
            reliability: PulseReliability::Reliable,
            kind: FrameKind::Control,
        })
    }

    fn copy_to_auth_server(&self) -> bool {
        true
    }
}

/// Encode an rfc4 oneof body into a protocol-version-100 `Packet`'s wire bytes.
fn encode_packet(message: rfc4::packet::Message) -> Vec<u8> {
    let mut data = Vec::new();
    let mut writer = DclWriter::new(&mut data);
    rfc4::Packet {
        message: Some(message),
        protocol_version: 100,
    }
    .to_writer(&mut writer);
    data
}

#[derive(Component)]
pub struct Transport {
    pub transport_type: TransportType,
    pub sender: Sender<NetworkMessage>,
    pub control: Option<Sender<ChannelControl>>,
    /// the crdt context (player-presence view) this transport feeds; fixed at connect
    /// time, so packets cannot reach another context's store
    pub context: Entity,
}

/// Encode `message` once and queue it onto every transport matching `target`. The single point that
/// turns a [`BroadcastTarget`] into per-transport sends; full channels are dropped (best-effort).
/// Returns how many transports took the message.
pub fn broadcast_to<'a, D: ToDclWriter>(
    transports: impl Iterator<Item = &'a Transport>,
    target: BroadcastTarget,
    unreliable: bool,
    message: &D,
) -> usize {
    let mut data = Vec::new();
    let mut writer = DclWriter::new(&mut data);
    message.to_writer(&mut writer);
    transports
        .filter(|t| target.includes(&t.transport_type))
        .filter(|transport| {
            transport
                .sender
                .try_send(NetworkMessage {
                    message: Box::new(data.clone()),
                    unreliable,
                    recipient: NetworkMessageRecipient::All,
                    topic: None,
                })
                .is_ok()
        })
        .count()
}

/// Queue a [`Broadcast`] message onto every transport matching `target`, boxed fresh per transport so
/// each receive side pulls its own representation ([`Broadcast::to_rfc4`] for byte transports,
/// [`Broadcast::to_pulse`] for Pulse). The counterpart to [`broadcast_to`] for messages that carry a
/// native (non-rfc4-bytes) form — currently [`rfc4::Movement`], [`Emote`] and [`ProfileUpdate`], all
/// sent on [`BroadcastTarget::PULSE`] (movement unreliable, the rest reliable).
pub fn broadcast<'a, B: Broadcast + Clone + 'static>(
    transports: impl Iterator<Item = &'a Transport>,
    target: BroadcastTarget,
    unreliable: bool,
    message: B,
) {
    broadcast_as(
        transports,
        target,
        unreliable,
        message,
        common::structs::server_mode(),
    );
}

/// [`broadcast`] for a client (`server == false`) or a server. A client also sends a Pulse-only
/// message that [`Broadcast::copy_to_auth_server`] names to the `authoritative-server` on every
/// LiveKit room (a no-op where none is in it); human peers get it from Pulse. A server is the
/// auth server and sends no copy.
fn broadcast_as<'a, B: Broadcast + Clone + 'static>(
    transports: impl Iterator<Item = &'a Transport>,
    target: BroadcastTarget,
    unreliable: bool,
    message: B,
    server: bool,
) {
    let auth_server_copy = !server
        && message.copy_to_auth_server()
        && target.contains(BroadcastTarget::PULSE)
        && !target.contains(BroadcastTarget::LIVEKIT);

    for transport in transports {
        if target.includes(&transport.transport_type) {
            let _ = transport.sender.try_send(NetworkMessage {
                message: Box::new(message.clone()),
                unreliable,
                recipient: NetworkMessageRecipient::All,
                topic: None,
            });
        } else if auth_server_copy && BroadcastTarget::LIVEKIT.includes(&transport.transport_type) {
            let _ = transport.sender.try_send(NetworkMessage {
                message: Box::new(message.clone()),
                unreliable,
                recipient: NetworkMessageRecipient::AuthServer,
                topic: None,
            });
        }
    }
}

fn process_realm_change(
    mut commands: Commands,
    realm: Res<CurrentRealm>,
    adapters: Query<Entity, With<room_connection::RealmRoom>>,
    mut manager: AdapterManager,
    wallet: Res<Wallet>,
    disable_realm_comms: Option<Res<DisableRealmComms>>,
    contexts: Query<Entity, With<global_crdt::GlobalCrdtState>>,
) {
    // headless servers must never join realm-wide comms (archipelago / world room /
    // preview ws-room) — they would show up as a ghost participant. Scene rooms are
    // managed separately with per-scene adapters, so when the (headless-only) gate is
    // set, skip the realm-driven transport lifecycle entirely.
    if disable_realm_comms.is_some_and(|d| d.0) {
        return;
    }

    if realm.is_changed() || wallet.is_changed() {
        for adapter in adapters.iter() {
            commands.entity(adapter).despawn();
        }

        if wallet.address().is_none() {
            info!("disconnecting comms, no identity");
            return;
        }

        if let Some(comms) = realm.comms.as_ref() {
            if let Some(adapter) = comms.adapter.as_ref() {
                let real_adapter = adapter.strip_prefix("v3:").unwrap_or(adapter);
                // realm transports are client-only (gate above): the single shared context
                let Ok(context) = contexts.single() else {
                    return;
                };
                manager.connect(real_adapter, context);
            } else if let Some(adapter) = comms.fixed_adapter.as_ref() {
                let Ok(context) = contexts.single() else {
                    return;
                };
                manager.connect(adapter, context);
            }
        } else {
            debug!("missing comms!");
        }
    }
}

#[derive(Serialize, Event, Clone, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SetCurrentScene {
    pub realm_name: String,
    #[serde(skip)]
    pub realm_about_url: String,
    pub scene_id: String,
}

#[derive(Component)]
pub struct SceneRoom(pub String);

#[derive(Component)]
pub(crate) struct SceneRoomTarget {
    scene: SetCurrentScene,
    is_world: bool,
}

#[derive(Resource, Default)]
pub struct SceneRoomConnection(pub Option<(SetCurrentScene, String, Entity)>);

/// Scene rooms held by a multi-scene authoritative server: scene hash -> (adapter, transport
/// entity). Additive alongside the client's single-room `SceneRoomConnection`; always empty
/// outside server mode, so client behavior is unchanged.
#[derive(Resource, Default)]
pub struct ServerSceneRooms(pub bevy::platform::collections::HashMap<String, (String, Entity)>);

/// Structurally disables the gatekeeper-signing scene-room path (`connect_scene_room`).
/// Set by orchestrated headless servers, whose room credentials are ALWAYS minted by the
/// trusted parent — the engine must never sign gatekeeper handshakes itself in that mode.
#[derive(Resource, Default)]
pub struct DisableSceneRoomGatekeeper(pub bool);

/// When set (headless servers only), the engine never joins realm-wide comms
/// (archipelago / world room / preview ws-room) — scene rooms via per-scene
/// adapters are unaffected. Absent everywhere else: clients connect as always.
#[derive(Resource, Default)]
pub struct DisableRealmComms(pub bool);

/// When set (via the `DCL_SCENE_ROOM_ADAPTER` env var), the client scene-room path uses
/// this adapter string directly instead of minting one from the comms gatekeeper — a
/// local/offline testing escape hatch that avoids any network round-trip. Only consulted
/// on the client path (`connect_scene_room`); orchestrated servers disable that path
/// entirely, so this never affects the authoritative-server adapter flow.
#[derive(Resource, Default)]
pub struct SceneRoomAdapterOverride(pub Option<String>);

fn connect_scene_room(
    mut commands: Commands,
    mut manager: AdapterManager,
    mut current: ResMut<SceneRoomConnection>,
    mut admission: ResMut<SceneAdmission>,
    mut scene: EventReader<SetCurrentScene>,
    wallet: Res<Wallet>,
    config: Res<common::structs::AppConfig>,
    disabled: Res<DisableSceneRoomGatekeeper>,
    adapter_override: Res<SceneRoomAdapterOverride>,
    preview_mode: Res<common::structs::PreviewMode>,
    contexts: Query<Entity, With<global_crdt::GlobalCrdtState>>,
    current_realm: Res<CurrentRealm>,
    world_secret: Res<ipfs::world_access::WorldCommsSecret>,
    rooms: Query<(
        Entity,
        &SceneRoomTarget,
        Option<&room_connection::RoomRecovery>,
    )>,
) {
    use room_connection::{CredentialRequest, NeedsAdapter, RoomContext};
    if disabled.0 {
        scene.clear();
        return;
    }
    if wallet.is_changed() || current_realm.is_changed() {
        admission.select_scene(&current_realm.about_url, wallet.address(), "");
    }
    let event = scene.read().last().cloned();
    if current_realm.is_changed() && event.is_none() {
        for (entity, target, recovery) in &rooms {
            if let Some(recovery) = recovery {
                admission.remember_retry(&target.scene.scene_id, recovery.retry.due);
            }
            commands.entity(entity).despawn();
        }
        current.0 = None;
        return;
    }
    let desired = event.or_else(|| {
        wallet
            .is_changed()
            .then(|| {
                rooms
                    .iter()
                    .next()
                    .map(|(_, target, _)| target.scene.clone())
            })
            .flatten()
    });
    let Some(ev) = desired else {
        return;
    };
    if !wallet.is_changed()
        && !current_realm.is_changed()
        && rooms.iter().any(|(_, target, _)| target.scene == ev)
    {
        return;
    }
    for (entity, target, recovery) in &rooms {
        if let Some(recovery) = recovery {
            admission.remember_retry(&target.scene.scene_id, recovery.retry.due);
        }
        commands.entity(entity).despawn();
    }
    current.0 = None;
    admission.select_scene(&current_realm.about_url, wallet.address(), &ev.scene_id);
    if ev.scene_id.is_empty()
        || ev.realm_about_url != current_realm.about_url
        || wallet.address().is_none()
    {
        admission.select_scene(&current_realm.about_url, wallet.address(), "");
        return;
    }
    let Ok(context) = contexts.single() else {
        return;
    };
    if let Some(adapter) = adapter_override
        .0
        .as_ref()
        .filter(|_| preview_mode.is_preview)
    {
        if !matches!(
            adapter::parse_adapter(adapter),
            Ok((adapter::AdapterKind::Livekit, _))
        ) {
            warn!("invalid scene room adapter override");
            return;
        }
        if let Some(entity) = manager.connect_scene(adapter, context) {
            admission.observe(
                SceneAdmission::allowed(&ev.scene_id)
                    .for_session(&ev.realm_about_url, wallet.address().unwrap()),
            );
            commands.entity(entity).insert((
                SceneRoom(ev.scene_id.clone()),
                SceneRoomTarget {
                    scene: ev,
                    is_world: false,
                },
            ));
        }
        return;
    }
    let preview = ev.scene_id.starts_with("b64-");
    let world = (!common::structs::server_mode() && !preview)
        .then(|| ipfs::world_access::world_name(&current_realm.about_url))
        .flatten();
    let url = match (&world, common::structs::server_mode(), preview) {
        (Some(world), _, _) => format!(
            "{}/worlds/{world}/scenes/{}/comms",
            common::base_domain::service(Service::WorldsServer),
            ev.scene_id
        ),
        (None, true, true) => preview_server_gatekeeper_url(),
        (None, true, false) => server_gatekeeper_url(),
        (None, false, true) => preview_gatekeeper_url(),
        (None, false, false) => gatekeeper_url(),
    };
    let meta = scene_room_metadata(
        &ev.realm_name,
        &ev.scene_id,
        common::base_domain::device_identifier_domain(&url).map(|_| config.user_id.as_str()),
        wallet.is_any_guest(),
        common::structs::server_mode() || world.is_some(),
        world_secret.0.as_deref().filter(|_| world.is_some()),
    );
    let mut room = commands.spawn((
        SceneRoom(ev.scene_id.clone()),
        SceneRoomTarget {
            scene: ev.clone(),
            is_world: world.is_some(),
        },
        RoomContext(context),
        room_connection::RoomAccessScope(access_status::AccessScope::Scene(ev.scene_id.clone())),
        CredentialRequest {
            method: "POST",
            url,
            metadata: meta.to_string(),
        },
        NeedsAdapter,
    ));
    if let Some(due) = admission.retry_due(&ev.scene_id) {
        let mut recovery = room_connection::RoomRecovery {
            failure: Some(room_connection::FailureKind::Denied),
            ..default()
        };
        recovery.retry.due = due;
        room.insert((recovery, room_connection::BanRecheck));
    }
}

/// Signed metadata of a scene-room credential request. Always the explorer's own handshake
/// (`signer`, `intent`, `isGuest`), never a scene's; `realm.serverName` only where the server reads
/// it (server mode, worlds), and a world's comms `secret` only for a world.
fn scene_room_metadata(
    realm_name: &str,
    scene_id: &str,
    device_identifier: Option<&str>,
    is_guest: bool,
    names_server: bool,
    world_secret: Option<&str>,
) -> serde_json::Value {
    let mut meta = serde_json::json!({
        "realmName": realm_name,
        "sceneId": scene_id,
        "intent": "dcl:explorer:comms-handshake",
        "signer": "dcl:explorer",
        "isGuest": is_guest,
    });
    if let Some(device_identifier) = device_identifier {
        meta["deviceIdentifier"] = serde_json::json!(device_identifier);
    }
    if names_server {
        meta["realm"] = serde_json::json!({ "serverName": realm_name });
    }
    if let Some(secret) = world_secret {
        meta["secret"] = serde_json::json!(secret);
    }
    meta
}

fn update_scene_connection(
    mut current: ResMut<SceneRoomConnection>,
    #[cfg(feature = "livekit")] rooms: Query<
        (Entity, &SceneRoomTarget, &livekit::LivekitTransport),
        With<livekit::room::Connected>,
    >,
) {
    #[cfg(feature = "livekit")]
    let next = rooms.iter().next().and_then(|(entity, target, transport)| {
        let (address, _) = adapter::livekit_credentials(&transport.address).ok()?;
        Some((target.scene.clone(), format!("livekit:{address}"), entity))
    });
    #[cfg(not(feature = "livekit"))]
    let next = None;
    if current.0 != next {
        current.0 = next;
    }
}

#[derive(SystemParam)]
pub struct AdapterManager<'w, 's> {
    commands: Commands<'w, 's>,
    ws_room_events: EventWriter<'w, StartWsRoom>,
    #[cfg(feature = "livekit")]
    livekit_events: EventWriter<'w, StartLivekit>,
    archipelago_events: EventWriter<'w, StartArchipelago>,
    // can't use event writer due to conflict on Res<Events>
    pub signed_login_events: ResMut<'w, Events<StartSignedLogin>>,
    _p: PhantomData<&'s ()>,
}

impl AdapterManager<'_, '_> {
    /// Connect the realm's island comms, feeding `context`.
    pub fn connect(&mut self, adapter: &str, context: Entity) -> Option<Entity> {
        let entity = self.connect_inner(adapter, context)?;
        self.commands
            .entity(entity)
            .insert(room_connection::RealmRoom);
        Some(entity)
    }

    /// Connect a per-scene messagebus room, feeding `context`. A scene room is distinguished only
    /// by its [`SceneRoom`] marker — its `TransportType` is its wire protocol (livekit/ws-room), so
    /// the realm island and a livekit scene room are otherwise identical here.
    pub fn connect_scene(&mut self, adapter: &str, context: Entity) -> Option<Entity> {
        self.connect_inner(adapter, context)
    }

    fn connect_inner(&mut self, adapter: &str, context: Entity) -> Option<Entity> {
        if adapter::parse_adapter(adapter).is_err() {
            warn!("invalid or insecure room adapter");
            return None;
        }
        let entity = self
            .commands
            .spawn(room_connection::RoomContext(context))
            .id();
        self.connect_existing(adapter, Some(context), entity);
        Some(entity)
    }

    pub(crate) fn connect_existing(
        &mut self,
        adapter: &str,
        context: Option<Entity>,
        entity: Entity,
    ) {
        use adapter::AdapterKind;
        let Ok((kind, address)) = adapter::parse_adapter(adapter) else {
            warn!("invalid or insecure room adapter");
            return;
        };
        match kind {
            AdapterKind::Websocket => {
                let Some(context) = context else {
                    return;
                };
                self.ws_room_events.write(StartWsRoom {
                    entity,
                    address,
                    context,
                });
            }
            AdapterKind::SignedLogin => {
                let Some(context) = context else {
                    return;
                };
                self.signed_login_events.send(StartSignedLogin {
                    entity,
                    address,
                    context,
                });
            }
            #[cfg(feature = "livekit")]
            AdapterKind::Livekit => {
                self.livekit_events.write(StartLivekit {
                    entity,
                    address,
                    context,
                });
            }
            #[cfg(not(feature = "livekit"))]
            AdapterKind::Livekit => {
                info!("livekit not enabled: comms offline");
            }
            AdapterKind::Offline => {
                info!("comms offline");
            }
            AdapterKind::Archipelago => {
                self.archipelago_events
                    .write(StartArchipelago { entity, address });
            }
        }
    }
}

#[cfg(test)]
mod scene_room_metadata_tests {
    use super::scene_room_metadata;

    #[test]
    fn a_genesis_scene_room_is_signed_as_the_explorer() {
        let meta = scene_room_metadata("main", "bafyscene", Some("device"), true, false, None);

        assert_eq!(meta["signer"], "dcl:explorer");
        assert_eq!(meta["intent"], "dcl:explorer:comms-handshake");
        assert_eq!(meta["isGuest"], true);
        assert_eq!(meta["realmName"], "main");
        assert_eq!(meta["sceneId"], "bafyscene");
        assert_eq!(meta["deviceIdentifier"], "device");
        // Genesis keeps `realm.serverName` out, as before.
        assert!(meta.get("realm").is_none());
        assert!(meta.get("secret").is_none());
    }

    #[test]
    fn a_server_scene_room_without_a_world_names_the_server_and_carries_no_secret() {
        let meta = scene_room_metadata("main", "bafyscene", None, false, true, None);

        assert_eq!(meta["signer"], "dcl:explorer");
        assert_eq!(meta["intent"], "dcl:explorer:comms-handshake");
        assert_eq!(meta["isGuest"], false);
        assert_eq!(meta["realm"]["serverName"], "main");
        assert!(meta.get("secret").is_none());
        assert!(meta.get("deviceIdentifier").is_none());
    }

    #[test]
    fn a_world_scene_room_also_names_the_server_and_carries_the_secret() {
        let meta = scene_room_metadata("w.dcl.eth", "bafy", None, false, true, Some("s3cret"));

        assert_eq!(meta["signer"], "dcl:explorer");
        assert_eq!(meta["intent"], "dcl:explorer:comms-handshake");
        assert_eq!(meta["isGuest"], false);
        assert_eq!(meta["realm"]["serverName"], "w.dcl.eth");
        assert_eq!(meta["secret"], "s3cret");
        assert!(meta.get("deviceIdentifier").is_none());
    }
}

#[cfg(test)]
mod broadcast_tests {
    use tokio::sync::mpsc::{self, Receiver};

    use super::*;

    /// A client's or server's transports: the realm's Pulse, a LiveKit room and the websocket
    /// dev server, each with the receiving end of its outgoing channel.
    struct Transports {
        transports: Vec<Transport>,
        pulse: Receiver<NetworkMessage>,
        livekit: Receiver<NetworkMessage>,
        websocket: Receiver<NetworkMessage>,
    }

    fn transports() -> Transports {
        let context = Entity::PLACEHOLDER;
        let transport = |transport_type| {
            let (sender, receiver) = mpsc::channel(16);
            (
                Transport {
                    transport_type,
                    sender,
                    control: None,
                    context,
                },
                receiver,
            )
        };
        let (pulse, pulse_rx) = transport(TransportType::Pulse);
        let (livekit, livekit_rx) = transport(TransportType::Livekit);
        let (websocket, websocket_rx) = transport(TransportType::WebsocketRoom);
        Transports {
            transports: vec![pulse, livekit, websocket],
            pulse: pulse_rx,
            livekit: livekit_rx,
            websocket: websocket_rx,
        }
    }

    impl Transports {
        fn send<B: Broadcast + Clone + 'static>(&self, message: B, server: bool) {
            broadcast_as(
                self.transports.iter(),
                BroadcastTarget::PULSE,
                false,
                message,
                server,
            );
        }
    }

    /// Each queued message's recipient and the rfc4 message it carries on a byte transport.
    fn drain(
        receiver: &mut Receiver<NetworkMessage>,
    ) -> Vec<(NetworkMessageRecipient, Option<rfc4::packet::Message>)> {
        std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|sent| {
                let message = sent
                    .message
                    .to_rfc4()
                    .and_then(|bytes| rfc4::Packet::decode(bytes.as_slice()).ok())
                    .and_then(|packet| packet.message);
                (sent.recipient, message)
            })
            .collect()
    }

    fn movement() -> rfc4::Movement {
        rfc4::Movement {
            position_x: 12.0,
            position_y: 1.0,
            position_z: -3.0,
            ..Default::default()
        }
    }

    fn emote(stopping: bool) -> Emote {
        Emote {
            urn: "wave".to_owned(),
            incremental_id: 1,
            timestamp: 0.0,
            duration_ms: Some(2_000),
            stopping,
            mask: EmoteMask::default(),
        }
    }

    fn profile_update() -> ProfileUpdate {
        ProfileUpdate {
            serialized_profile: "{}".to_owned(),
            base_url: "https://example.com/content/contents/".to_owned(),
            version: 7,
        }
    }

    /// A server of this engine reads avatar state from Pulse and drops it from byte transports,
    /// so a client's movement and emotes go to Pulse alone: no copy on any LiveKit room.
    #[test]
    fn a_clients_avatar_state_goes_to_pulse_alone() {
        let mut client = transports();
        client.send(movement(), false);
        client.send(emote(false), false);
        client.send(emote(true), false);

        let pulse = drain(&mut client.pulse);
        assert_eq!(pulse.len(), 3);
        assert!(pulse
            .iter()
            .all(|(recipient, _)| matches!(recipient, NetworkMessageRecipient::All)));
        assert!(drain(&mut client.livekit).is_empty());
        assert!(drain(&mut client.websocket).is_empty());
    }

    /// The server consumes profile announcements from its room, so a client still sends them to
    /// the auth server on LiveKit, to it alone, as well as to Pulse.
    #[test]
    fn a_clients_profile_announcements_also_go_to_the_auth_server() {
        let mut client = transports();
        client.send(rfc4::AnnounceProfileVersion { profile_version: 7 }, false);
        client.send(profile_update(), false);

        assert_eq!(drain(&mut client.pulse).len(), 2);
        let livekit = drain(&mut client.livekit);
        assert!(matches!(
            &livekit[..],
            [
                (
                    NetworkMessageRecipient::AuthServer,
                    Some(rfc4::packet::Message::ProfileVersion(
                        rfc4::AnnounceProfileVersion { profile_version: 7 }
                    ))
                ),
                (
                    NetworkMessageRecipient::AuthServer,
                    Some(rfc4::packet::Message::ProfileResponse(_))
                ),
            ]
        ));
        assert!(drain(&mut client.websocket).is_empty());
    }

    /// A server is the auth server: it sends nothing to one.
    #[test]
    fn a_server_sends_no_auth_server_copy() {
        let mut server = transports();
        server.send(movement(), true);
        server.send(emote(false), true);
        server.send(rfc4::AnnounceProfileVersion { profile_version: 7 }, true);
        server.send(profile_update(), true);

        assert_eq!(drain(&mut server.pulse).len(), 4);
        assert!(drain(&mut server.livekit).is_empty());
        assert!(drain(&mut server.websocket).is_empty());
    }

    /// A message aimed at LiveKit itself goes to the whole room, once, never as a copy.
    #[test]
    fn a_livekit_target_sends_one_message_to_the_room() {
        let mut client = transports();
        broadcast_as(
            client.transports.iter(),
            BroadcastTarget::PULSE | BroadcastTarget::LIVEKIT,
            false,
            rfc4::AnnounceProfileVersion { profile_version: 7 },
            false,
        );

        assert!(matches!(
            &drain(&mut client.livekit)[..],
            [(NetworkMessageRecipient::All, Some(_))]
        ));
        assert_eq!(drain(&mut client.pulse).len(), 1);
    }
}
