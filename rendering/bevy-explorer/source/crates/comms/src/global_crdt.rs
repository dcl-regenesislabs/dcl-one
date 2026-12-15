use std::{f32::consts::TAU, sync::Arc};

use alloy_core::primitives::Address;
use bevy::{
    app::Propagate,
    ecs::{component::HookContext, system::SystemParam, world::DeferredWorld},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::view::RenderLayers,
};
use bimap::BiMap;
use common::{
    rpc::{PeerMessage, RpcCall, RpcCallEvent, RpcEventSender, RpcOrigin, RpcStreamSender},
    structs::{
        AudioDecoderError, EmoteCommand, EmoteLifecycle, EmoteLifecycleEvent, EmoteLifecycleSource,
        EmoteMask, GlobalCrdtStateUpdate, HeadSync, MoveKind, PlayerAddress, PlayerLanguage,
        PlayerModifiers, PointAtSync, SceneDrivenAnimationRequest, TimeOfDay,
        EMOTE_TRANSITION_SECONDS,
    },
    util::{AsH160, ModifyComponentExt},
};
use serde_json::json;
use system_bridge::{SystemApi, VoiceMessage};
use tokio::sync::{broadcast, mpsc, oneshot};

use dcl_component::{
    proto_components::{
        kernel::comms::rfc4::{self, packet::Message},
        sdk::components::{PbExplorerConfiguration, PbPlayerIdentityData},
    },
    transform_and_parent::{DclQuat, DclTransformAndParent, DclTranslation},
    DclReader, DclWriter, GlobalCrdtData, Localizer, SceneComponentId, SceneEntityId, SceneOrigin,
};
use dcl_types::{
    crdt::{append_component, delete_entity, put_component},
    interface::{CrdtStore, CrdtType},
    CommsMessageType,
};

use crate::{
    chat_reaction::{canonical_message_id, received_emoji, ChatReactionEvent},
    pulse::PulseReceipt,
    scene_rooms::SceneRooms,
    scene_topics::SceneTopicRouter,
    Transport, TransportType,
};

#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::StreamingSoundData;

#[cfg(target_arch = "wasm32")]
pub struct StreamingSoundData<T>(std::marker::PhantomData<fn() -> T>);

/// Allocates foreign-player entity ids within `SceneEntityId::FOREIGN_PLAYER_RANGE` for a
/// single crdt context. Freed ids are re-issued with a bumped generation so scenes treat
/// the recycled id as a fresh entity.
#[derive(Default)]
struct PlayerIdAllocator {
    free: Vec<SceneEntityId>,
    next_fresh: u16,
}

impl PlayerIdAllocator {
    fn alloc(&mut self) -> Option<SceneEntityId> {
        if let Some(id) = self.free.pop() {
            return Some(id);
        }
        let range = SceneEntityId::FOREIGN_PLAYER_RANGE;
        let id = range.start().checked_add(self.next_fresh)?;
        if id > *range.end() {
            return None;
        }
        self.next_fresh += 1;
        Some(SceneEntityId::new(id, 0))
    }

    fn free(&mut self, id: SceneEntityId) {
        self.free
            .push(SceneEntityId::new(id.id, id.generation.wrapping_add(1)));
    }
}

pub struct GlobalCrdtPlugin;

/// Drop incoming `NetworkUpdate::Player` messages without spawning
/// ForeignPlayer entities or updating the profile cache. Set by headless
/// consumers (e.g. the `impost` baker) that don't need remote-player state
/// and would otherwise pay for unbounded ProfileCache growth, foreign
/// entity churn, and the associated despawn-timeout work over long runs.
#[derive(Resource, Default)]
pub struct DiscardPlayerUpdates(pub bool);

impl Plugin for GlobalCrdtPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DiscardPlayerUpdates>();

        // the shared context: the client's single player view, which every transport and
        // scene resolves to unless a room-specific context exists for its hash. An
        // orchestrated server spawns one additional context per scene room.
        let shared = app.world_mut().spawn(GlobalCrdtState::new(None)).id();
        let mut contexts = CrdtContexts::default();
        contexts.0.insert(String::new(), shared);
        app.insert_resource(contexts);
        app.init_resource::<SceneRealms>();

        app.add_observer(remove_context_players);

        let (sender, _) = tokio::sync::broadcast::channel(1_000);
        app.insert_resource(LocalAudioSource { sender });

        app.init_resource::<VoiceMessageStreams>();

        app.add_event::<EmoteLifecycleEvent>();
        app.add_systems(
            Update,
            (
                retire_unhealthy_sockets,
                process_transport_updates,
                despawn_players,
            )
                .chain()
                // What arrived reaches the scenes this frame, not the next.
                .in_set(common::sets::SceneSets::Input),
        );
        app.init_resource::<PlayerLanguage>();
        // a server has no local player, so no language to report
        if !common::structs::server_mode() {
            app.add_systems(
                Update,
                push_explorer_configuration.run_if(resource_changed::<PlayerLanguage>),
            );
        }
        app.add_observer(remove_transport_from_foreign_audio_source);
        app.add_observer(remove_transport_from_foreign_players);
        // a headless app plays no voices, so never subscribes to foreign audio
        if app
            .world()
            .get_resource::<common::structs::NoRenderApp>()
            .is_none()
        {
            app.add_systems(Update, handle_foreign_audio);
        }
        app.add_systems(
            Update,
            (
                drop_closed_voice_message_senders,
                receive_new_voice_message_senders.run_if(on_event::<SystemApi>),
            )
                .chain(),
        );
        app.add_event::<PlayerPositionEvent>();
        app.add_event::<PlayerSceneAnimEvent>();
        app.init_resource::<PulseCarriesSceneAnimation>();
        app.add_event::<ProfileEvent>();
        app.add_event::<ChatEvent>();
        app.add_event::<ReactionEvent>();
    }
}

/// Scenes read the explorer's configuration from `EXPLORER_CONFIGURATION` on their root entity.
fn push_explorer_configuration(
    language: Res<PlayerLanguage>,
    mut contexts: Query<&mut GlobalCrdtState>,
) {
    let configuration = PbExplorerConfiguration {
        locale: language.0.clone(),
    };
    for mut global_crdt in contexts.iter_mut() {
        global_crdt.update_crdt(
            SceneComponentId::EXPLORER_CONFIGURATION,
            CrdtType::LWW_ANY,
            SceneEntityId::ROOT,
            &configuration,
        );
    }
}

// `PlayerData` wraps the full rfc4 message set, whose largest variants (Movement, the new
// SceneDrivenAnimation) dwarf the others. Boxing it would add a heap allocation on every inbound
// message — this is the hot path — so keep it inline and silence the size-difference lint.
#[allow(clippy::large_enum_variant)]
pub enum PlayerMessage {
    /// The transport saw this peer join, with nothing to report beyond that. Presence is registered
    /// by a `PlayerUpdate` arriving at all (see `NetworkUpdate::Player`), so this carries no payload
    /// — it exists so a transport can say "they are here" without waiting for them to send data.
    /// Transports that learn about joins should emit it; `PlayerLeft` is the counterpart.
    Joined,
    PlayerData(rfc4::packet::Message),
    /// Pulse-decoded movement, delivered natively rather than as an rfc4 `Movement` packet (those
    /// are no longer supported). Boxed because the decoder already hands us a `Box`. `teleport` marks
    /// a discontinuous reposition (`TeleportPerformed`) so foreign dynamics snaps rather than lerps.
    Movement {
        movement: Box<rfc4::Movement>,
        teleport: bool,
        /// Server tick in seconds. `f64`, and carried beside the `rfc4::Movement` rather than in
        /// its proto `float` timestamp, which is too narrow for an absolute millisecond tick.
        timestamp: f64,
        /// How and when the state came in; `None` from a source that does not say.
        receipt: Option<PulseReceipt>,
    },
    /// Pulse-decoded emote start, delivered natively for the same reason as
    /// [`PlayerMessage::Movement`]: an rfc4 `PlayerEmote` on a byte transport is a duplicate to be
    /// dropped, so the Pulse copy must be distinguishable from it by variant.
    EmoteStart {
        urn: String,
        /// The server tick the emote started on; ordering only.
        incremental_id: u32,
        /// Which bones the emote drives.
        mask: EmoteMask,
    },
    /// Pulse-decoded emote stop. The wire doesn't say which emote: it ends the one playing.
    EmoteStop {
        /// The server's one-shot timer expired (a natural finish) rather than the player
        /// cancelling.
        completed: bool,
    },
    AudioStreamAvailable {
        transport: Entity,
    },
    AudioStreamUnavailable {
        transport: Entity,
    },
}

impl std::fmt::Debug for PlayerMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let var_name = match self {
            Self::Joined => f.write_str("Joined"),
            Self::PlayerData(arg0) => f.debug_tuple("PlayerData").field(arg0).finish(),
            Self::Movement {
                movement,
                teleport,
                timestamp,
                receipt,
            } => f
                .debug_struct("Movement")
                .field("movement", movement)
                .field("teleport", teleport)
                .field("timestamp", timestamp)
                .field("receipt", receipt)
                .finish(),
            Self::EmoteStart {
                urn,
                incremental_id,
                mask,
            } => f
                .debug_struct("EmoteStart")
                .field("urn", urn)
                .field("incremental_id", incremental_id)
                .field("mask", mask)
                .finish(),
            Self::EmoteStop { completed } => f
                .debug_struct("EmoteStop")
                .field("completed", completed)
                .finish(),
            Self::AudioStreamAvailable { transport } => f
                .debug_tuple("AudioStreamAvailable")
                .field(transport)
                .finish(),
            Self::AudioStreamUnavailable { transport } => f
                .debug_tuple("AudioStreamUnavailable")
                .field(transport)
                .finish(),
        };
        var_name
    }
}

#[derive(Debug)]
pub struct PlayerUpdate {
    pub transport_id: Entity,
    pub message: PlayerMessage,
    pub address: Address,
}

#[derive(Debug)]
pub struct NonPlayerUpdate {
    pub transport_id: Entity,
    pub address: String,
    pub message: rfc4::packet::Message,
}

#[derive(Debug)]
pub enum NetworkUpdate {
    Player(PlayerUpdate),
    NonPlayer(NonPlayerUpdate),
    PlayerLeft {
        transport_id: Entity,
        address: Address,
    },
}

impl From<PlayerUpdate> for NetworkUpdate {
    fn from(value: PlayerUpdate) -> Self {
        NetworkUpdate::Player(value)
    }
}

impl From<NonPlayerUpdate> for NetworkUpdate {
    fn from(value: NonPlayerUpdate) -> Self {
        NetworkUpdate::NonPlayer(value)
    }
}

/// One player-presence view: a crdt store of foreign players plus the channels feeding
/// it (from transports) and fanning it out (to scenes). The client has exactly one (the
/// shared context); an orchestrated multi-tenant server spawns one per scene room, so a
/// scene can only ever observe players connected to its own room — packets cannot reach
/// another context's store because routing is fixed when a transport binds to a context.
#[derive(Component)]
pub struct GlobalCrdtState {
    /// scene-room hash this context serves; `None` = the shared context
    pub room: Option<String>,
    // receiver from sockets
    ext_receiver: mpsc::UnboundedReceiver<NetworkUpdate>,
    // sender for sockets to post to
    ext_sender: mpsc::UnboundedSender<NetworkUpdate>,
    // sender for broadcast updates
    int_sender: broadcast::Sender<GlobalCrdtStateUpdate>,
    allocator: PlayerIdAllocator,
    store: CrdtStore,
    lookup: BiMap<Address, Entity>,
    pub(crate) realm_bounds: (IVec2, IVec2),
    // per-component localizer registry (populated as components are first sent)
    localizers: HashMap<SceneComponentId, Localizer>,
}

impl GlobalCrdtState {
    pub fn new(room: Option<String>) -> Self {
        let (ext_sender, ext_receiver) = mpsc::unbounded_channel();
        let (int_sender, _) = broadcast::channel(1000);
        Self {
            room,
            ext_receiver,
            ext_sender,
            int_sender,
            allocator: Default::default(),
            store: Default::default(),
            lookup: Default::default(),
            realm_bounds: (IVec2::MAX, IVec2::MIN),
            localizers: Default::default(),
        }
    }

    /// The entity of the player with `address` in this context.
    pub fn player(&self, address: &Address) -> Option<Entity> {
        self.lookup.get_by_left(address).copied()
    }
}

/// Resolves the network-update sender of the crdt context a given transport feeds —
/// the only route by which transport-scoped systems may inject player updates.
#[derive(bevy::ecs::system::SystemParam)]
pub struct TransportSenders<'w, 's> {
    transports: Query<'w, 's, &'static Transport>,
    contexts: Query<'w, 's, &'static GlobalCrdtState>,
}

impl TransportSenders<'_, '_> {
    pub fn get(&self, transport: Entity) -> Option<mpsc::UnboundedSender<NetworkUpdate>> {
        let transport = self.transports.get(transport).ok()?;
        Some(self.contexts.get(transport.context).ok()?.get_sender())
    }
}

/// Index of live crdt contexts: scene-room hash (`""` = the shared context; scene hashes
/// are never empty) → the entity holding its `GlobalCrdtState`. The shared context
/// always exists; room contexts are spawned/despawned by the orchestrated server
/// alongside their scene rooms.
#[derive(Resource, Default)]
pub struct CrdtContexts(pub HashMap<String, Entity>);

/// The realm each hosted scene belongs to, by scene hash. Only an orchestrated server populates it,
/// from the `realm` its orchestrator states per `add-scene`, and only it needs to: that is the one
/// deployment where scenes come from several realms at once (one server cohosting
/// `cozyfarm.dcl.eth` and `towerofmadness.dcl.eth`), so `CurrentRealm` cannot answer the question.
/// Everywhere else — a client, a standalone preview server — it stays empty and the realm the
/// process is on is the answer for every scene.
#[derive(Resource, Default)]
pub struct SceneRealms(pub HashMap<String, String>);

impl SceneRealms {
    /// The realm to announce for a scene: the one its orchestrator stated, or `default` — the realm
    /// this process is on, which is the answer for every deployment that isn't orchestrated. `None`
    /// when neither applies: an orchestrated engine is on no realm of its own, so a scene it was
    /// handed without one has no realm to fall back to.
    pub fn for_scene_hash(&self, hash: &str, default: Option<&str>) -> Option<String> {
        self.0
            .get(hash)
            .cloned()
            .or_else(|| default.map(str::to_owned))
    }
}

impl CrdtContexts {
    pub fn shared(&self) -> Entity {
        *self.0.get("").expect("shared crdt context missing")
    }

    /// The context a scene with the given hash should use. On the client (and on a
    /// standalone single-scene server) room contexts never exist, so every scene
    /// resolves to the single shared context. On a multi-tenant server every scene's
    /// room context is registered before the scene is queued and lives until the scene
    /// is gone, so a miss is an ordering bug — and falling back to the shared context
    /// would silently cross-contaminate room presence, so panic instead.
    pub fn for_scene_hash(&self, hash: &str) -> Entity {
        self.try_for_scene_hash(hash)
            .unwrap_or_else(|| panic!("no crdt context for scene {hash} on a multi-tenant server"))
    }

    /// [`Self::for_scene_hash`] without the panic, for callers that sweep every loaded scene rather
    /// than acting on one being queued: on a multi-tenant server a scene whose context isn't
    /// registered yet is simply not ready to be routed to, not a bug.
    pub fn try_for_scene_hash(&self, hash: &str) -> Option<Entity> {
        self.0
            .get(hash)
            .copied()
            .or_else(|| (!common::structs::multi_tenant()).then(|| self.shared()))
    }

    /// Removes the contexts `keep` rejects and returns their entities. Marks the resource changed
    /// only when something was removed: change-detecting readers (the listener AoI rebuild) must
    /// not run on every frame of a per-frame sweep.
    pub fn reap(contexts: &mut ResMut<Self>, mut keep: impl FnMut(&str) -> bool) -> Vec<Entity> {
        let doomed: Vec<String> = contexts
            .0
            .iter()
            .filter(|(hash, _)| !keep(hash))
            .map(|(hash, _)| hash.clone())
            .collect();
        if doomed.is_empty() {
            return Vec::new();
        }
        doomed
            .iter()
            .filter_map(|hash| contexts.0.remove(hash))
            .collect()
    }
}

impl GlobalCrdtState {
    /// The context's update channel, drained every frame; sends fail only once it is gone.
    pub fn get_sender(&self) -> mpsc::UnboundedSender<NetworkUpdate> {
        self.ext_sender.clone()
    }

    /// Get a clone of the current CRDT store (with position data localized for the given
    /// scene origin) and a channel from which future updates can be received.
    pub fn subscribe(
        &self,
        scene_origin: bevy::prelude::Vec3,
    ) -> (CrdtStore, broadcast::Receiver<GlobalCrdtStateUpdate>) {
        let mut store = self.store.clone();
        let origin = SceneOrigin(scene_origin);

        // Localize position-containing entries in the initial store snapshot
        for (component_id, localizer) in &self.localizers {
            if matches!(localizer, Localizer::None | Localizer::Unimplemented) {
                continue;
            }
            if let Some(lww_state) = store.lww.get_mut(component_id) {
                for entry in lww_state.last_write.values_mut() {
                    if entry.is_some && !entry.data.is_empty() {
                        entry.data = localizer.localize_payload(&entry.data, &origin);
                    }
                }
            }
        }

        (store, self.int_sender.subscribe())
    }

    pub fn set_bounds(&mut self, min: IVec2, max: IVec2) {
        info!("bounds: {min}-{max}");
        self.realm_bounds = (min, max);
    }

    pub fn update_crdt<T: GlobalCrdtData>(
        &mut self,
        component_id: SceneComponentId,
        crdt_type: CrdtType,
        id: SceneEntityId,
        data: &T,
    ) {
        let localizer = T::localizer();
        assert!(
            matches!(crdt_type, CrdtType::LWW(_)) || matches!(localizer, Localizer::None),
            "GO components with explicit localization are not supported"
        );
        if !matches!(localizer, Localizer::None) {
            self.localizers
                .entry(component_id)
                .or_insert_with(|| localizer.clone());
        }

        let mut buf = Vec::new();
        DclWriter::new(&mut buf).write(data);
        let timestamp =
            self.store
                .force_update(component_id, crdt_type, id, Some(&mut DclReader::new(&buf)));
        let crdt_message = match crdt_type {
            CrdtType::LWW(_) => put_component(&id, &component_id, &timestamp, Some(&buf)),
            CrdtType::GO(_) => append_component(&id, &component_id, &buf),
        };
        self.send_update(
            GlobalCrdtStateUpdate::Crdt(crdt_message, localizer),
            "foreign player",
        );
    }

    pub fn delete_crdt(&mut self, component_id: SceneComponentId, id: SceneEntityId) {
        let crdt_type = CrdtType::LWW_ANY;
        let timestamp = self.store.force_update(component_id, crdt_type, id, None);
        let crdt_message = put_component(&id, &component_id, &timestamp, None);
        self.send_update(
            GlobalCrdtStateUpdate::Crdt(crdt_message, Localizer::None),
            "component delete",
        );
    }

    pub fn delete_entity(&mut self, id: SceneEntityId) {
        self.store.clean_up(&HashSet::from_iter(Some(id)));
        let crdt_message = delete_entity(&id);
        self.send_update(
            GlobalCrdtStateUpdate::Crdt(crdt_message, Localizer::None),
            "foreign player",
        );
    }

    pub fn update_time(&mut self, time: TimeOfDay) {
        self.send_update(GlobalCrdtStateUpdate::Time(time), "time");
    }

    pub fn update_camera_fov(&mut self, fov_y: f32) {
        self.send_update(GlobalCrdtStateUpdate::CameraFov(fov_y), "camera fov");
    }

    // a broadcast send fails exactly when there are no subscribers, which is the
    // normal state whenever no scenes are live — not an error, just nobody listening
    fn send_update(&self, update: GlobalCrdtStateUpdate, what: &str) {
        if self.int_sender.receiver_count() == 0 {
            return;
        }
        if let Err(e) = self.int_sender.send(update) {
            error!("failed to send {what} update to scenes: {e}");
        }
    }
}

/// Requires `ForeignAvatar`: the avatar crate tells remote avatars apart by that marker, as it
/// does not depend on comms. Inserting it also inserts the entity's `PlayerAddress`.
#[derive(Component, Debug)]
#[require(common::structs::ForeignAvatar)]
#[component(on_insert = Self::on_insert)]
pub struct ForeignPlayer {
    /// The same as the entity's `PlayerAddress`; use that for local or foreign players.
    pub address: Address,
    /// the crdt context (player-presence view) this player entity belongs to; the same
    /// wallet connected to several rooms is a separate entity in each room's context
    pub context: Entity,
    /// Transports this player is currently connected through. Membership is implied
    /// by receiving data; transports report explicit departures (`NetworkUpdate::PlayerLeft`)
    /// and transport despawn removes the entity from every set. Empty set = disconnected.
    pub transports: HashSet<Entity>,
    pub scene_id: SceneEntityId,
    pub profile_version: u32,
    /// Stamp of the newest movement applied: an older one leaves the transform alone.
    newest_movement: f64,
    audio_sender: mpsc::Sender<ForeignAudioData>,
}

impl ForeignPlayer {
    fn on_insert(mut world: DeferredWorld, context: HookContext) {
        let Some(address) = world
            .get::<Self>(context.entity)
            .map(|player| player.address)
        else {
            return;
        };
        world
            .commands()
            .entity(context.entity)
            .try_insert(PlayerAddress(address));
    }

    /// Whether the local user may see the player's avatar, the Max Avatars cap aside: not blocked
    /// or banned, not hidden by a scene's modifier area, and on a Pulse transport that still
    /// exists. The player's visibility and the cap's count both ask it, so a player hidden for
    /// one of these never takes a slot from one that would show.
    pub fn is_shown_apart_from_cap(
        &self,
        moderated: bool,
        modifiers: &PlayerModifiers,
        transports: &Query<&Transport>,
    ) -> bool {
        !moderated && !modifiers.hide && self.has_pulse_transport(transports)
    }

    /// Whether the player belongs to a Pulse transport that still exists.
    pub fn has_pulse_transport(&self, transports: &Query<&Transport>) -> bool {
        self.transports.iter().any(|&entity| {
            transports
                .get(entity)
                .is_ok_and(|transport| transport.transport_type == TransportType::Pulse)
        })
    }
}

pub enum ChannelControl {
    VoiceSubscribe(
        Address,
        oneshot::Sender<StreamingSoundData<AudioDecoderError>>,
    ),
    VoiceUnsubscribe(Address),
}

pub enum ForeignAudioData {
    TransportAvailable(Entity),
    TransportUnavailable(Entity),
}

#[derive(Resource)]
pub struct NearbyPanning {
    pub spatialize: bool,
    pub smooth: bool,
    pub strength: f32,
}

impl NearbyPanning {
    /// How far a voice at one side is moved from the centre, 0 to 1. Measured from the player,
    /// anyone beside you is fully to one side at any distance, and at 1 the far ear would hear
    /// nothing.
    pub const DEFAULT_STRENGTH: f32 = 0.75;
}

impl Default for NearbyPanning {
    fn default() -> Self {
        Self {
            spatialize: true,
            smooth: false,
            strength: Self::DEFAULT_STRENGTH,
        }
    }
}

#[derive(Component, Default)]
pub struct VoicePan(Option<f32>);

impl VoicePan {
    pub fn update(&mut self, pan: f32, settings: &NearbyPanning, dt: f32) -> f32 {
        let target = if settings.spatialize {
            0.5 + (pan - 0.5) * settings.strength
        } else {
            0.5
        };
        let value = if settings.smooth {
            target + (self.0.unwrap_or(target) - target) * (-dt * 12.0).exp()
        } else {
            target
        };
        self.0 = Some(value);
        value
    }
}

#[derive(Component)]
#[require(VoicePan)]
pub struct ForeignAudioSource {
    audio_available_receiver: mpsc::Receiver<ForeignAudioData>,
    available_transports: HashSet<Entity>,
    pub current_transport: Option<Entity>,
    pub audio_receiver: Option<oneshot::Receiver<StreamingSoundData<AudioDecoderError>>>,
}

#[derive(Clone)]
pub struct LocalAudioFrame {
    pub data: Arc<[i16]>,
    pub sample_rate: u32,
    pub num_channels: u32,
    pub samples_per_channel: u32,
}

#[derive(Resource)]
pub struct LocalAudioSource {
    pub sender: tokio::sync::broadcast::Sender<LocalAudioFrame>,
}

impl LocalAudioSource {
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<LocalAudioFrame> {
        self.sender.subscribe()
    }
}

/// A positional update for a foreign player from the Pulse-decoded movement stream, with the
/// scene-driven animation it brought.
#[derive(Event, Clone)]
pub struct PlayerPositionEvent {
    pub player: Entity,
    /// The source clock for this update, in seconds: the Pulse server tick, or the sender's own
    /// clock on the LiveKit path. Remote avatar playback orders the states of one source by it and
    /// plays them, and the clips they brought, on it.
    ///
    /// `f64` because a Pulse tick is absolute milliseconds (~2.4e9). In `f32` that has a 256ms
    /// quantum, so consecutive deltas collapse onto one value and the strictly-newer gate drops
    /// them — which stranded foreign avatars mid-slide when the update that zeroed their velocity
    /// was discarded.
    pub timestamp: f64,
    pub translation: DclTranslation,
    pub rotation: DclQuat,
    pub velocity: Vec3,
    pub grounded: Option<bool>,
    /// The sender's jump count as sent: 1 after a jump until the ground, 2 in an air jump or a
    /// glide. Some senders keep it on the ground after landing.
    pub jump_count: u32,
    pub glide_state: rfc4::movement::GlideState,
    /// `is_jumping` or `is_long_jump`. Pulse sends no `is_jumping`.
    pub jumping: bool,
    /// The sender's `movement_blend_value`: 0 to 3 over idle, walk, jog and run (see `gait`).
    /// On Pulse's far tier it is the value of the last nearer state.
    pub movement_blend: f32,
    /// This update is a discontinuous reposition, such as a Pulse `TeleportPerformed` or the
    /// first snapshot for a newly observed join. The avatar snaps to this position.
    pub teleport: bool,
    /// Per-axis ± box the true position lies within (the position quantization half-step). `ZERO`
    /// for precise sources (LiveKit); set by the Pulse receiver on every state, where position
    /// arrives quantized. Remote avatar playback resolves the position inside this
    /// box instead of taking `translation`, so a slowly-moving peer doesn't jitter on the grid.
    pub precision: Vec3,
    /// What this update changed in the player's scene-driven animation; `None` when it changed
    /// nothing. Remote avatar playback applies it when its playhead reaches this update.
    pub scene_anim: Option<ForeignSceneAnim>,
    /// For a Pulse state: its kind, sequence and clock epoch, and when the transport read it.
    /// `None` from a source that does not say; playback then reads `timestamp` as the sender's
    /// own clock and the frame's real time as the receive time.
    pub receipt: Option<PulseReceipt>,
}

impl PlayerPositionEvent {
    /// The movement state this update announces (see [`remote_move_kind`]).
    pub fn move_kind(&self) -> Option<MoveKind> {
        remote_move_kind(
            self.glide_state,
            self.jump_count,
            self.jumping,
            self.grounded.unwrap_or(true),
        )
    }
}

/// Whether the Pulse server this client is connected to carries scene-driven animation in the
/// player state (see `pulse::FEATURE_SCENE_ANIMATION`). While it does not, a clip travels in the
/// standalone `SceneDrivenAnimation` packet over LiveKit: this client sends that packet and plays
/// the ones it receives.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct PulseCarriesSceneAnimation(pub bool);

/// Scene-driven animation state for a foreign player, decoded from the standalone
/// `SceneDrivenAnimation` packet (LiveKit). `time` is the local receive time; `foreign_dynamics`
/// holds the clip for the foreign-position interpolation lag from there so it lands with the
/// visible (delayed) avatar rather than the freshly-arrived data.
#[derive(Event)]
pub struct PlayerSceneAnimEvent {
    pub player: Entity,
    pub time: f64,
    /// Resolved animation; `None` clears any active one.
    pub anim: Option<SceneDrivenAnimationRequest>,
    /// Render-only avatar lean (pitch, roll) in degrees, composed onto the interpolated yaw in
    /// `foreign_dynamics`. `(0, 0)` is upright.
    pub tilt: (f32, f32),
}

/// A foreign player's scene-driven animation as a Pulse update states it.
#[derive(Debug, Clone, PartialEq)]
pub struct ForeignSceneAnim {
    /// The clip the player plays from this update on; `None` when it plays none.
    pub anim: Option<SceneDrivenAnimationRequest>,
    /// Render-only avatar lean (pitch, roll) in degrees, composed onto the interpolated yaw in
    /// `foreign_dynamics`. `(0, 0)` is upright.
    pub tilt: (f32, f32),
}

pub enum ProfileEventType {
    Request {
        request: rfc4::ProfileRequest,
        /// The transport the request arrived on — where the response is sent. A peer only
        /// reaches us over a transport we share, so this is the one channel we know works,
        /// rather than a guess made when some earlier message happened to arrive.
        transport: Entity,
    },
    Version(rfc4::AnnounceProfileVersion),
    Response(rfc4::ProfileResponse),
}

#[derive(Event)]
pub struct ProfileEvent {
    pub sender: Entity,
    pub event: ProfileEventType,
}

#[derive(Event, Debug)]
pub struct ChatEvent {
    pub timestamp: f64,
    pub sender: Entity,
    pub channel: String,
    pub message: String,
}

/// An rfc4 `Reaction` as a peer sent it: an emoji to show over their avatar, `count` times.
/// Nothing in it is checked yet.
#[derive(Event, Debug, Clone)]
pub struct ReactionEvent {
    pub sender: Entity,
    pub reaction: rfc4::Reaction,
}

/// The rfc4 chat wire timestamp for now. unity-explorer decodes it with DateTime.FromOADate: days
/// since 1899-12-30 UTC (25569 = the OADate of the unix epoch). Receivers only need it monotonic
/// per sender.
pub fn chat_wire_timestamp() -> f64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        / 86_400.0
        + 25_569.0
}

#[derive(Default, Resource, Deref, DerefMut)]
pub struct VoiceMessageStreams {
    streams: Vec<RpcStreamSender<VoiceMessage>>,
}

/// Per-player scene-driven-animation receive state, bundled into one [`Local`] to stay under
/// Bevy's system-parameter limit.
#[derive(Default)]
pub struct RemoteAnimState {
    /// Cached hash pair + URN per player, so ride-along packets (which omit the hashes between
    /// keepalives) keep resolving without rebuilding.
    cache: HashMap<Entity, CachedRemoteAnim>,
    /// Highest SDA sequence seen per player, to drop reordered/duplicate datagrams (unreliable).
    last_sequence: HashMap<Entity, u32>,
}

impl RemoteAnimState {
    /// Drop state for players that no longer exist. Keys are only ever live players when
    /// inserted, so a map can only hold stale keys worth scanning for once it outgrows the
    /// live player count; below that it is left alone, keeping the per-frame cost O(1).
    fn prune_players(&mut self, live_players: usize, is_live: impl Fn(Entity) -> bool) {
        prune_player_map(&mut self.cache, live_players, &is_live);
        prune_player_map(&mut self.last_sequence, live_players, &is_live);
    }
}

/// Retain only live players' entries in `map`, but only once it holds more entries than there
/// are live players (see [`RemoteAnimState::prune_players`]).
fn prune_player_map<V>(
    map: &mut HashMap<Entity, V>,
    live_players: usize,
    is_live: impl Fn(Entity) -> bool,
) {
    if map.len() > live_players {
        map.retain(|e, _| is_live(*e));
    }
}

/// The movement state a movement packet announces, `None` when it announces none; first match
/// wins:
///   - `glide_state` is `OPENING_PROP` or `GLIDING`, or `CLOSING_PROP` in the air → `Glide`
///   - `jump_count >= 2` in the air → `DoubleJump`
///   - `jump_count == 1`, `is_jumping` or `is_long_jump` → `Jump`
///
/// Remote avatar playback applies it when its playhead reaches the packet: it drives the
/// take-off and the matching clip (DoubleJump / Glide); a Jump after DoubleJump or Glide continues
/// the fall.
pub(crate) fn remote_move_kind(
    glide_state: rfc4::movement::GlideState,
    jump_count: u32,
    jumping: bool,
    grounded: bool,
) -> Option<MoveKind> {
    use rfc4::movement::GlideState::{ClosingProp, Gliding, OpeningProp};
    // Glide is checked before DoubleJump because senders keep `jump_count` at its last value
    // (usually 2) through the whole glide, closing included, so the DoubleJump-first ordering
    // would mask the glide. A glider closing on the ground is the landing, not a glide, and a
    // count some senders keep on the ground after an air jump is no air jump.
    match (glide_state, jump_count, jumping) {
        (OpeningProp | Gliding, _, _) => Some(MoveKind::Glide),
        (ClosingProp, _, _) if !grounded => Some(MoveKind::Glide),
        (_, c, _) if c >= 2 && !grounded => Some(MoveKind::DoubleJump),
        (_, 1, _) | (_, _, true) => Some(MoveKind::Jump),
        _ => None,
    }
}

/// Apply a foreign player's [`rfc4::Movement`], whether it arrived over Pulse (as
/// [`PlayerMessage::Movement`]) or as a legacy rfc4 packet over a websocket transport (as
/// [`PlayerMessage::PlayerData`]). Writes the CRDT transform and emits a [`PlayerPositionEvent`]
/// for `foreign_dynamics` to interpolate. A `stale` movement, one stamped before a movement
/// already applied, only emits the event: its pose is behind the one scenes read.
fn apply_foreign_movement(
    m: &rfc4::Movement,
    entity: Entity,
    scene_id: SceneEntityId,
    timestamp: f64,
    teleport: bool,
    receipt: Option<PulseReceipt>,
    stale: bool,
    commands: &mut Commands,
    state: &mut GlobalCrdtState,
    position_events: &mut EventWriter<PlayerPositionEvent>,
) {
    debug!("movement data: {m:?}");
    if !stale {
        commands.entity(entity).try_insert(movement_sync(m));
    }
    let event = position_event(m, entity, timestamp, teleport, receipt);
    let dcl_transform = DclTransformAndParent {
        translation: event.translation,
        rotation: event.rotation,
        scale: Vec3::ONE,
        parent: SceneEntityId::WORLD_ORIGIN,
    };
    if !stale {
        state.update_crdt(
            SceneComponentId::TRANSFORM,
            CrdtType::LWW_ANY,
            scene_id,
            &dcl_transform,
        );
    }
    position_events.write(event);
}

/// The head and pointing a foreign player's [`rfc4::Movement`] sets on its avatar, inserted from
/// every movement as it arrives.
pub fn movement_sync(m: &rfc4::Movement) -> (HeadSync, PointAtSync) {
    (
        HeadSync {
            yaw_deg: m.head_yaw,
            pitch_deg: m.head_pitch,
            yaw_enabled: m.head_ik_yaw_enabled,
            pitch_enabled: m.head_ik_pitch_enabled,
        },
        PointAtSync {
            target_world: Vec3::new(m.point_at_x, m.point_at_y, m.point_at_z),
            is_pointing: m.is_pointing_at,
        },
    )
}

/// The [`PlayerPositionEvent`] a foreign player's [`rfc4::Movement`] gives `foreign_dynamics`:
/// `timestamp` is the source clock, in seconds (see the event).
pub fn position_event(
    m: &rfc4::Movement,
    player: Entity,
    timestamp: f64,
    teleport: bool,
    receipt: Option<PulseReceipt>,
) -> PlayerPositionEvent {
    let pos = Vec3::new(m.position_x, m.position_y, -m.position_z);
    let vel = Vec3::new(m.velocity_x, m.velocity_y, -m.velocity_z);
    // Yaw only — the render-only lean is not composed here. It rides the scene-driven
    // animation and is applied in `foreign_dynamics`, so the transform other clients read
    // (and this CRDT entry) stays the bare yaw.
    let rot = Quat::from_rotation_y(-m.rotation_y / 360.0 * TAU);
    // Set for every Pulse state; absent (→ ZERO, exact) for LiveKit.
    // A symmetric ± box, so the z-axis negation above doesn't affect it.
    let precision = m
        .position_precision
        .as_ref()
        .map(|p| Vec3::new(p.x, p.y, p.z))
        .unwrap_or(Vec3::ZERO);
    PlayerPositionEvent {
        player,
        timestamp,
        translation: DclTranslation::from_bevy_translation(pos),
        rotation: DclQuat::from_bevy_quat(rot),
        velocity: vel,
        grounded: Some(m.is_grounded),
        jump_count: m.jump_count.max(0) as u32,
        glide_state: m.glide_state(),
        jumping: m.is_jumping || m.is_long_jump,
        movement_blend: m.movement_blend_value,
        teleport,
        precision,
        scene_anim: m.scene_driven_animation.as_ref().map(foreign_scene_anim),
        receipt,
    }
}

pub fn process_transport_updates(
    mut commands: Commands,
    mut contexts: Query<(Entity, &mut GlobalCrdtState)>,
    mut players: Query<&mut ForeignPlayer>,
    time: Res<Time>,
    mut profile_events: EventWriter<ProfileEvent>,
    mut position_events: EventWriter<PlayerPositionEvent>,
    mut anim_events: EventWriter<PlayerSceneAnimEvent>,
    mut emote_events: EventWriter<EmoteLifecycleEvent>,
    (mut chat_events, mut reaction_events, mut situational_events): (
        EventWriter<ChatEvent>,
        EventWriter<ChatReactionEvent>,
        EventWriter<ReactionEvent>,
    ),
    mut messagebus: SceneMessageBus,
    mut subscribers: EventReader<RpcCallEvent>,
    mut duplicate_chat_filter: Local<HashMap<Entity, f64>>,
    mut remote_anim: Local<RemoteAnimState>,
    (discard_player_updates, over_pulse, transports): (
        Res<DiscardPlayerUpdates>,
        Res<PulseCarriesSceneAnimation>,
        Query<(
            &Transport,
            Option<&crate::room_connection::ConnectionHealth>,
        )>,
    ),
) {
    // gather any event receivers
    for ev in subscribers.read() {
        match (&ev.origin, &ev.call) {
            (RpcOrigin::Scene { hash, .. }, RpcCall::SubscribeMessageBus { sender }) => {
                messagebus
                    .string_senders
                    .insert(hash.to_string(), sender.clone());
            }
            (RpcOrigin::Scene { hash, .. }, RpcCall::SubscribeBinaryBus { sender }) => {
                messagebus
                    .binary_senders
                    .insert(hash.to_string(), sender.clone());
            }
            _ => (),
        }
    }
    messagebus.string_senders.retain(|_, s| !s.is_closed());
    messagebus.binary_senders.retain(|_, s| !s.is_closed());

    // forget per-player state for despawned players (cheap unless a map outgrew the live set)
    let live_players = players.iter().len();
    prune_player_map(&mut duplicate_chat_filter, live_players, |e| {
        players.contains(e)
    });
    remote_anim.prune_players(live_players, |e| players.contains(e));

    // each context is fully independent: its own transports feed it, its own player
    // entities live in it, and only its own scenes observe it
    for (context_entity, mut state) in contexts.iter_mut() {
        let mut created_this_frame: HashMap<
            Address,
            (Entity, SceneEntityId, mpsc::Sender<ForeignAudioData>, f64),
        > = HashMap::new();

        while let Ok(network_update) = state.ext_receiver.try_recv() {
            match network_update {
                NetworkUpdate::Player(update) => {
                    if discard_player_updates.0 {
                        continue;
                    }
                    // queued before its transport was despawned: registering a dead transport
                    // would hold the player forever, as nothing can remove it again
                    if !transports
                        .get(update.transport_id)
                        .is_ok_and(|(_, health)| health.is_none_or(|health| health.is_connected()))
                    {
                        debug!(
                            "dropping update from {} on despawned transport {}",
                            update.address, update.transport_id
                        );
                        continue;
                    }
                    // create/update timestamp/transport_id on the foreign player
                    let (entity, scene_id, audio_channel) =
                        if let Some((entity, scene_id, channel, _)) =
                            created_this_frame.get(&update.address)
                        {
                            // The spawn is queued, so register later arrivals on this entity in
                            // the command queue alongside any departures in this same batch.
                            let transport_id = update.transport_id;
                            commands.entity(*entity).modify_component(
                                move |foreign_player: &mut ForeignPlayer| {
                                    foreign_player.transports.insert(transport_id);
                                },
                            );
                            (*entity, *scene_id, channel.clone())
                        } else if let Some(existing) = state.lookup.get_by_left(&update.address) {
                            let mut foreign_player = players.get_mut(*existing).unwrap();
                            foreign_player.transports.insert(update.transport_id);
                            (
                                *existing,
                                foreign_player.scene_id,
                                foreign_player.audio_sender.clone(),
                            )
                        } else {
                            let Some(next_free) = state.allocator.alloc() else {
                                warn!("no space for any more players!");
                                continue;
                            };

                            state.update_crdt(
                                SceneComponentId::PLAYER_IDENTITY_DATA,
                                CrdtType::LWW_ANY,
                                next_free,
                                &PbPlayerIdentityData {
                                    address: format!("{:#x}", update.address),
                                    is_guest: true,
                                },
                            );

                            let (audio_sender, audio_receiver) =
                                mpsc::channel::<ForeignAudioData>(10);

                            let new_entity = commands
                                .spawn((
                                    // Below ground until a position arrives, so a peer with no
                                    // avatar-state channel is not shown standing at the origin.
                                    Transform::from_xyz(0.0, -10.0, 0.0),
                                    Visibility::default(),
                                    ForeignPlayer {
                                        address: update.address,
                                        context: context_entity,
                                        transports: HashSet::from_iter([update.transport_id]),
                                        scene_id: next_free,
                                        profile_version: 0,
                                        newest_movement: f64::NEG_INFINITY,
                                        audio_sender: audio_sender.clone(),
                                    },
                                    ForeignAudioSource {
                                        audio_available_receiver: audio_receiver,
                                        audio_receiver: None,
                                        available_transports: Default::default(),
                                        current_transport: None,
                                    },
                                    HeadSync::default(),
                                    PointAtSync::default(),
                                    Propagate(RenderLayers::default()),
                                ))
                                .id();

                            state.lookup.insert(update.address, new_entity);

                            info!(
                                "creating new player: {} -> {:?} / {}",
                                update.address, new_entity, next_free
                            );
                            created_this_frame.insert(
                                update.address,
                                (
                                    new_entity,
                                    next_free,
                                    audio_sender.clone(),
                                    f64::NEG_INFINITY,
                                ),
                            );
                            (new_entity, next_free, audio_sender)
                        };

                    // process update
                    match update.message {
                        // presence only — registering the transport above was the whole point
                        PlayerMessage::Joined => (),
                        PlayerMessage::AudioStreamAvailable { transport } => {
                            // pass through
                            debug!("{transport} available for {entity}!");
                            let _ = audio_channel
                                .try_send(ForeignAudioData::TransportAvailable(transport));
                        }
                        PlayerMessage::AudioStreamUnavailable { transport } => {
                            // pass through
                            debug!("{transport} not available for {entity}!");
                            let _ = audio_channel
                                .try_send(ForeignAudioData::TransportUnavailable(transport));
                        }
                        // rfc4 avatar state is not ingested from any byte transport: movement and
                        // emotes arrive over Pulse alone, as `PlayerMessage::Movement` /
                        // `PlayerMessage::Emote` below. Applying a byte-transport copy as well would
                        // double-drive the avatar, and the two clocks can't be reconciled — an rfc4
                        // timestamp is the sender's, a Pulse one is the server tick.
                        PlayerMessage::PlayerData(
                            Message::Position(_)
                            | Message::MovementCompressed(_)
                            | Message::Movement(_)
                            | Message::PlayerEmote(_),
                        ) => {}
                        PlayerMessage::PlayerData(Message::ProfileVersion(version)) => {
                            profile_events.write(ProfileEvent {
                                sender: entity,
                                event: ProfileEventType::Version(version),
                            });
                        }
                        PlayerMessage::PlayerData(Message::ProfileRequest(request)) => {
                            profile_events.write(ProfileEvent {
                                sender: entity,
                                event: ProfileEventType::Request {
                                    request,
                                    transport: update.transport_id,
                                },
                            });
                        }
                        PlayerMessage::PlayerData(Message::ProfileResponse(response)) => {
                            profile_events.write(ProfileEvent {
                                sender: entity,
                                event: ProfileEventType::Response(response),
                            });
                        }
                        PlayerMessage::PlayerData(Message::Chat(chat)) => {
                            let last = duplicate_chat_filter.entry(entity).or_default();

                            // a non-finite timestamp can't name the message for reactions
                            if chat.timestamp.is_finite() && *last < chat.timestamp {
                                debug!("chat data: `{chat:#?}`");
                                chat_events.write(ChatEvent {
                                    sender: entity,
                                    timestamp: chat.timestamp,
                                    channel: "Nearby".to_owned(),
                                    message: chat.message,
                                });
                                *last = chat.timestamp;
                            }
                        }
                        PlayerMessage::PlayerData(Message::Scene(scene)) => {
                            let address = format!("{:#x}", update.address);
                            if let Some(room_hash) = &state.room {
                                // a client may only address the scene owning this context's
                                // room — rejects bus injection via a forged scene_id
                                if scene.scene_id != *room_hash {
                                    debug!(
                                        "dropping cross-room bus message from {address}: declared scene {} != room {room_hash}",
                                        scene.scene_id
                                    );
                                    continue;
                                }
                            }
                            messagebus.process(scene, address, update.transport_id, false);
                        }
                        PlayerMessage::PlayerData(Message::Voice(_)) => (),
                        PlayerMessage::Movement {
                            movement,
                            teleport,
                            timestamp,
                            receipt,
                        } => {
                            // A teleport starts the player's stamps anew: a join, or a new
                            // connection whose server counts from elsewhere.
                            let is_stale = |newest: &mut f64| {
                                let stale = !teleport && timestamp < *newest;
                                if !stale {
                                    *newest = timestamp;
                                }
                                stale
                            };
                            let stale = if let Some((.., newest)) =
                                created_this_frame.get_mut(&update.address)
                            {
                                // Spawned in this batch and not readable yet: its stamp is
                                // kept with it, and put on the player after the batch.
                                is_stale(newest)
                            } else {
                                players.get_mut(entity).is_ok_and(|mut player| {
                                    // Not a change of the player its watchers act on.
                                    is_stale(&mut player.bypass_change_detection().newest_movement)
                                })
                            };
                            apply_foreign_movement(
                                &movement,
                                entity,
                                scene_id,
                                timestamp,
                                teleport,
                                receipt,
                                stale,
                                &mut commands,
                                &mut state,
                                &mut position_events,
                            );
                        }
                        // The wire is the only source of a foreign player's emote lifecycle for
                        // scenes: raised here in wire order, on the client and the headless server
                        // alike, so both report the same sequence.
                        PlayerMessage::EmoteStart {
                            urn,
                            incremental_id,
                            mask,
                        } => {
                            debug!("emote: {urn} (mask: {mask:?})");
                            if !acceptable_emote_urn(&urn) {
                                debug!(
                                    "dropping emote with unacceptable urn from {:#x}",
                                    update.address
                                );
                            } else {
                                commands.entity(entity).try_insert(EmoteCommand {
                                    timestamp: incremental_id as i64,
                                    urn: urn.clone(),
                                    r#loop: false,
                                    mask,
                                });
                                emote_events.write(EmoteLifecycleEvent {
                                    avatar: entity,
                                    event: EmoteLifecycle::Started {
                                        urn,
                                        r#loop: false,
                                        mask,
                                    },
                                    source: EmoteLifecycleSource::Wire,
                                });
                            }
                        }
                        // Explicit stop (a looping emote cancelled, or a one-shot's server
                        // completion). Foreign emotes no longer self-cancel on motion (see
                        // `animate`), so the wire stop is what ends a looping one.
                        PlayerMessage::EmoteStop { completed } => {
                            debug!("emote stop (completed: {completed})");
                            commands.entity(entity).remove::<EmoteCommand>();
                            emote_events.write(EmoteLifecycleEvent {
                                avatar: entity,
                                event: if completed {
                                    EmoteLifecycle::Finished
                                } else {
                                    EmoteLifecycle::Interrupted
                                },
                                source: EmoteLifecycleSource::Wire,
                            });
                        }
                        PlayerMessage::PlayerData(Message::SceneDrivenAnimation(sda)) => {
                            // Standalone scene-driven animation, the path used while the Pulse server
                            // does not carry it (`PulseCarriesSceneAnimation`); while it does, the
                            // packet is dropped. `foreign_dynamics` holds the resolved anim for the
                            // foreign-position interpolation lag so it lands with the visible avatar.
                            if over_pulse.0 {
                                continue;
                            }
                            if let Some(event) = scene_anim_event(
                                &mut remote_anim,
                                entity,
                                update.address,
                                sda,
                                time.elapsed_secs_f64(),
                            ) {
                                anim_events.write(event);
                            }
                        }
                        PlayerMessage::PlayerData(Message::SceneEmote(scene_emote)) => {
                            debug!("scene emote: {scene_emote:?}");
                        }
                        PlayerMessage::PlayerData(Message::LookAtPosition(look_at_position)) => {
                            debug!("look at position: {look_at_position:?}");
                        }
                        PlayerMessage::PlayerData(Message::Reaction(reaction)) => {
                            debug!("reaction from {:#x}: {reaction:?}", update.address);
                            situational_events.write(ReactionEvent {
                                sender: entity,
                                reaction,
                            });
                        }
                        PlayerMessage::PlayerData(Message::ChatReaction(chat_reaction)) => {
                            debug!(
                                "chat reaction from {:#x}: {chat_reaction:?}",
                                update.address
                            );
                            if let (Some(message_id), Some((emoji, remove))) = (
                                canonical_message_id(&chat_reaction.message_id),
                                received_emoji(
                                    &chat_reaction.emoji,
                                    chat_reaction.emoji_index,
                                    chat_reaction.remove,
                                ),
                            ) {
                                reaction_events.write(ChatReactionEvent {
                                    origin: crate::chat_reaction::ReactionOrigin::Received,
                                    channel: "Nearby".to_owned(),
                                    message_id,
                                    emoji,
                                    from: update.address,
                                    remove,
                                });
                            }
                        }
                    }
                }
                NetworkUpdate::NonPlayer(update) => {
                    let is_presenter_state = update
                        .address
                        .strip_prefix("presentation-bot:")
                        .is_some_and(|id| !id.is_empty())
                        && transports
                            .get(update.transport_id)
                            .is_ok_and(|(transport, health)| {
                                transport.transport_type == TransportType::Livekit
                                    && transport.context == context_entity
                                    && health.is_none_or(|health| health.is_connected())
                            })
                        && matches!(&update.message, Message::Scene(scene)
                            if scene.data.starts_with(b"\x03\x0c\x00presentation"));
                    if update.address != "authoritative-server" && !is_presenter_state {
                        warn!(
                            "skipping unexpected update from {}: {:?}",
                            update.address, update.message
                        );
                        continue;
                    }

                    match update.message {
                        Message::Scene(scene) => {
                            // same cross-room guard as the Player arm: the message may only
                            // address the scene owning this context's room
                            if let Some(room_hash) = &state.room {
                                if scene.scene_id != *room_hash {
                                    debug!(
                                        "dropping cross-room message from {}: declared scene {} != room {room_hash}",
                                        update.address, scene.scene_id
                                    );
                                    continue;
                                }
                            }

                            let authoritative = update.address == "authoritative-server";
                            messagebus.process(
                                scene,
                                update.address,
                                update.transport_id,
                                authoritative,
                            );
                        }
                        // a server resolving a guest profile asks the guest directly — the
                        // only source there is. The request handler reads the requested
                        // address and the reply transport, never the sender entity, so the
                        // transport entity stands in for the (playerless) server.
                        Message::ProfileRequest(request) => {
                            profile_events.write(ProfileEvent {
                                sender: update.transport_id,
                                event: ProfileEventType::Request {
                                    request,
                                    transport: update.transport_id,
                                },
                            });
                        }
                        message => {
                            warn!(
                                "skipping unexpected update from {}: {:?}",
                                update.address, message
                            );
                        }
                    }
                }
                NetworkUpdate::PlayerLeft {
                    transport_id,
                    address,
                } => {
                    if let Some(entity) = state.lookup.get_by_left(&address) {
                        debug!("player {address:#x} left transport {transport_id}");
                        if let Ok(mut foreign_player) = players.get_mut(*entity) {
                            foreign_player.transports.remove(&transport_id);
                        } else {
                            // players spawned earlier this frame aren't in the query yet
                            commands.entity(*entity).modify_component(
                                move |foreign_player: &mut ForeignPlayer| {
                                    foreign_player.transports.remove(&transport_id);
                                },
                            );
                        }
                    }
                }
            }
        }

        for (entity, _, _, newest) in created_this_frame.into_values() {
            commands
                .entity(entity)
                .modify_component(move |player: &mut ForeignPlayer| {
                    player.newest_movement = newest;
                });
        }
    }
}

// Resolves a standalone `SceneDrivenAnimation` packet into the full state. An empty
// `scene_hash` clears the state; absent hash fields (None) reuse the last cached pair
// for this entity so we keep animating between keepalives. Returns `None` when the
// sender has no active scene-driven animation. The resolved state is emitted as a
// `PlayerSceneAnimEvent` for `foreign_dynamics` to play.
pub struct CachedRemoteAnim {
    scene_hash: String,
    content_hash: String,
    urn: String,
}

/// The [`PlayerSceneAnimEvent`] a foreign player's standalone [`rfc4::SceneDrivenAnimation`] gives
/// `foreign_dynamics`, received at `now` (local seconds). `None` for a datagram the unreliable
/// transport reordered or repeated, judged by the sender's monotonic sequence.
pub fn scene_anim_event(
    state: &mut RemoteAnimState,
    player: Entity,
    sender: Address,
    sda: rfc4::SceneDrivenAnimation,
    now: f64,
) -> Option<PlayerSceneAnimEvent> {
    let sequence = sda.sequence();
    if state
        .last_sequence
        .get(&player)
        .is_some_and(|&prev| sequence <= prev)
    {
        return None;
    }
    state.last_sequence.insert(player, sequence);
    let tilt = (sda.tilt_pitch(), sda.tilt_roll());
    let anim = resolve_remote_anim(player, sender, &mut state.cache, Some(sda));
    Some(PlayerSceneAnimEvent {
        player,
        time: now,
        anim,
        tilt,
    })
}

fn resolve_remote_anim(
    entity: Entity,
    sender: Address,
    last_anims: &mut HashMap<Entity, CachedRemoteAnim>,
    anim: Option<dcl_component::proto_components::kernel::comms::rfc4::SceneDrivenAnimation>,
) -> Option<SceneDrivenAnimationRequest> {
    // Sender didn't attach the nested carrier; nothing to do (and nothing to clear,
    // since we only cache hashes the sender itself told us about).
    let mut anim = anim?;

    // Guard against mirror-class bugs where a buggy remote re-emits someone else's
    // nested message byte-for-byte (observed against a Unity client that pooled
    // protobuf instances without discarding unknown fields). `origin_address` must be
    // present and match the packet sender; anything else is either a mirror or a
    // sender that predates this field and is therefore also potentially a mirror
    // victim. Be strict and drop it.
    let sender_str = format!("{sender:#x}");
    match anim.origin_address.as_deref() {
        Some(origin) if origin.eq_ignore_ascii_case(&sender_str) => {}
        _ => {
            debug!(
                "dropping scene_driven_animation without matching origin_address: origin={:?} sender={}",
                anim.origin_address, sender_str
            );
            last_anims.remove(&entity);
            return None;
        }
    }

    // Wire convention: on transition the sender ships both hashes (or an empty
    // scene_hash to clear); between transitions both are omitted and we re-apply the
    // cached entry (hashes + pre-built URN) so ride-along fields (speed, loop, seek)
    // keep updating without rebuilding the URN per packet.
    let (scene_hash, content_hash, urn) = match anim.scene_hash.take() {
        Some(s) if s.is_empty() => {
            last_anims.remove(&entity);
            return None;
        }
        Some(s) => {
            let c = anim.content_hash.take()?;
            let urn = scene_anim_urn(&s, &c);
            last_anims.insert(
                entity,
                CachedRemoteAnim {
                    scene_hash: s.clone(),
                    content_hash: c.clone(),
                    urn: urn.clone(),
                },
            );
            (s, c, urn)
        }
        None => {
            let cached = last_anims.get(&entity)?;
            (
                cached.scene_hash.clone(),
                cached.content_hash.clone(),
                cached.urn.clone(),
            )
        }
    };

    scene_anim_request(urn, scene_hash, content_hash, anim)
}

/// The URN a scene clip plays under.
fn scene_anim_urn(scene_hash: &str, content_hash: &str) -> String {
    format!("urn:decentraland:off-chain:scene-emote:{scene_hash}-{content_hash}-false")
}

/// The request to play the clip `anim` states, from either carrier. `None` without a speed.
fn scene_anim_request(
    urn: String,
    scene_hash: String,
    content_hash: String,
    anim: rfc4::SceneDrivenAnimation,
) -> Option<SceneDrivenAnimationRequest> {
    Some(SceneDrivenAnimationRequest {
        src: String::new(),
        urn,
        scene_hash,
        content_hash,
        r#loop: anim.r#loop.unwrap_or(false),
        speed: anim.speed?,
        // Foot-IK on remote avatars gates on this — without it, remotes never apply
        // foot-IK to a scene-driven animation. Defaults to false if the sender
        // predates the field, which matches the conservative pre-field behaviour.
        idle: anim.idle.unwrap_or(false),
        transition_seconds: anim.transition_seconds.unwrap_or(EMOTE_TRANSITION_SECONDS),
        seek: anim.playback_time,
        sounds: anim.sound_content_hashes,
        movement_scene: false,
    })
}

/// The animation a movement's rider states: the clip it names (none for an empty or missing hash),
/// with the seek and sounds the rider brought.
fn foreign_scene_anim(anim: &rfc4::SceneDrivenAnimation) -> ForeignSceneAnim {
    let tilt = (anim.tilt_pitch(), anim.tilt_roll());
    let request = match (anim.scene_hash.as_deref(), anim.content_hash.as_deref()) {
        (Some(scene), Some(content)) if !scene.is_empty() => scene_anim_request(
            scene_anim_urn(scene, content),
            scene.to_owned(),
            content.to_owned(),
            anim.clone(),
        ),
        _ => None,
    };
    ForeignSceneAnim {
        anim: request,
        tilt,
    }
}

/// Scene bus subscriptions and delivery policy used by transport processing.
#[derive(SystemParam)]
pub struct SceneMessageBus<'w, 's> {
    string_senders: Local<'s, HashMap<String, RpcEventSender>>,
    binary_senders: Local<'s, HashMap<String, RpcStreamSender<PeerMessage>>>,
    scene_rooms: SceneRooms<'w, 's>,
    scene_topics: SceneTopicRouter<'w, 's>,
    realm: Res<'w, common::structs::CurrentRealm>,
    preview: Res<'w, common::structs::PreviewMode>,
}

impl SceneMessageBus<'_, '_> {
    fn process(
        &mut self,
        mut scene: rfc4::Scene,
        address: String,
        transport: Entity,
        authoritative: bool,
    ) {
        let is_topic = scene.data.first() == Some(&(CommsMessageType::CommsData as u8));
        if !self.scene_rooms.carries(transport, &scene.scene_id) {
            if is_topic {
                self.scene_topics.drop_topic_message();
            }
            return;
        }
        let trusted = match crate::scene_messages::peer_trust(
            self.scene_rooms.moderation(&scene.scene_id),
            address.as_h160(),
            authoritative || self.preview.is_preview || self.realm.is_local(),
        ) {
            crate::scene_messages::PeerTrust::Banned => {
                self.scene_topics.record_banned(is_topic);
                return;
            }
            crate::scene_messages::PeerTrust::Peer => false,
            crate::scene_messages::PeerTrust::Trusted => true,
        };
        let Some(filtered) = crate::scene_messages::filter_scene_message(&scene.data, trusted)
        else {
            self.scene_topics.record_invalid(is_topic);
            return;
        };
        if let std::borrow::Cow::Owned(filtered) = filtered {
            self.scene_topics.record_filtered_inbound();
            scene.data = filtered;
        }
        let Some((&kind, _)) = scene.data.split_first() else {
            return;
        };
        let comms_type = match kind {
            c if c == CommsMessageType::String as u8 => {
                scene.data.remove(0);
                CommsMessageType::String
            }
            c if c == CommsMessageType::Binary as u8 => {
                scene.data.remove(0);
                CommsMessageType::Binary
            }
            c if c == CommsMessageType::CommsData as u8 => {
                scene.data.remove(0);
                CommsMessageType::CommsData
            }
            _ => CommsMessageType::String,
        };

        debug!(
            "messagebus received from {} to scene {}: [{:?}] `{:?}`",
            address, scene.scene_id, comms_type, scene.data
        );

        match comms_type {
            CommsMessageType::String => {
                if let Some(sender) = self.string_senders.get(&scene.scene_id) {
                    let _ = sender.send(
                        json!({
                            "message": String::from_utf8(scene.data).unwrap_or_default(),
                            "sender": address,
                        })
                        .to_string(),
                    );
                }
            }
            CommsMessageType::Binary => {
                if let Some(sender) = self.binary_senders.get(&scene.scene_id) {
                    let _ = sender.send(PeerMessage::new(address, scene.data));
                }
            }
            CommsMessageType::CommsData => {
                self.scene_topics
                    .deliver(&scene.scene_id, address, scene.data);
            }
        }
    }
}

/// Socket retry owners survive disconnection; their peer memberships do not.
/// LiveKit and Pulse already withdraw their rosters through their protocol events.
fn retire_unhealthy_sockets(
    health: Query<&crate::room_connection::ConnectionHealth>,
    mut players: Query<&mut ForeignPlayer>,
    mut audio: Query<&mut ForeignAudioSource>,
) {
    let connected = |entity: &Entity| {
        health
            .get(*entity)
            .map_or(true, |health| health.is_connected())
    };
    for mut player in &mut players {
        player.transports.retain(connected);
    }
    for mut audio in &mut audio {
        audio.available_transports.retain(connected);
    }
}

fn despawn_players(
    mut commands: Commands,
    players: Query<(Entity, &ForeignPlayer)>,
    mut contexts: Query<&mut GlobalCrdtState>,
) {
    for (entity, player) in players.iter() {
        if player.transports.is_empty() {
            if let Ok(mut commands) = commands.get_entity(entity) {
                info!("removing disconnected player: {entity:?} : {player:?}");
                commands.despawn();
            }

            // context may already be gone if its scene room was torn down
            if let Ok(mut state) = contexts.get_mut(player.context) {
                state.delete_entity(player.scene_id);
                state.allocator.free(player.scene_id);
                state.lookup.remove_by_right(&entity);
            }
        }
    }
}

/// A despawned context (scene room torn down) takes its player entities with it.
fn remove_context_players(
    trigger: Trigger<OnReplace, GlobalCrdtState>,
    players: Query<(Entity, &ForeignPlayer)>,
    mut commands: Commands,
) {
    let context = trigger.target();
    for (entity, player) in players.iter() {
        if player.context == context {
            info!(
                "removing player {:#x} with despawned context {context}",
                player.address
            );
            commands.entity(entity).try_despawn();
        }
    }
}

fn remove_transport_from_foreign_players(
    trigger: Trigger<OnReplace, Transport>,
    mut players: Query<&mut ForeignPlayer>,
) {
    let transport_id = trigger.target();

    for mut player in players.iter_mut() {
        player.transports.remove(&transport_id);
    }
}

fn remove_transport_from_foreign_audio_source(
    trigger: Trigger<OnReplace, Transport>,
    foreign_audio_sources: Query<&mut ForeignAudioSource>,
) {
    let entity = trigger.target();

    for mut foreign_audio_source in foreign_audio_sources {
        foreign_audio_source.available_transports.remove(&entity);
    }
}

fn handle_foreign_audio(
    transports: Query<(Entity, &Transport)>,
    mut q: Query<(
        &mut ForeignAudioSource,
        &ForeignPlayer,
        Has<crate::BlockedOrBanned>,
    )>,
    #[cfg(feature = "livekit")] call_rooms: Query<
        &crate::livekit::participant::ParticipantIndex,
        With<crate::voice_chat::VoiceRoom>,
    >,
) {
    let transports = transports
        .iter()
        .filter_map(|(e, transport)| transport.control.as_ref().map(|t| (e, t)))
        .collect::<HashMap<_, _>>();

    for (mut source, player, blocked_or_banned) in q.iter_mut() {
        let prev_available = source.available_transports.clone();
        let prev_transport = source.current_transport;

        // handle publish/unpublish
        while let Ok(event) = source.audio_available_receiver.try_recv() {
            match event {
                ForeignAudioData::TransportAvailable(entity) => {
                    source.available_transports.insert(entity);
                }
                ForeignAudioData::TransportUnavailable(entity) => {
                    source.available_transports.remove(&entity);
                }
            }
        }

        // validate available transports
        source
            .available_transports
            .retain(|t| transports.contains_key(t));

        // validate current source
        if source
            .current_transport
            .is_some_and(|current| !source.available_transports.contains(&current))
        {
            source.current_transport = None;
            source.audio_receiver = None;
        }

        // A call's peers are heard flat through the call, not spatially as well. Skipping after
        // the availability events are read keeps a long skip from filling their channel.
        #[cfg(feature = "livekit")]
        let in_call_with = call_rooms.iter().any(|index| {
            index.contains_key(&crate::livekit::participant::ParticipantIndex::key(
                &format!("{:#x}", player.address),
            ))
        });
        #[cfg(not(feature = "livekit"))]
        let in_call_with = false;
        if in_call_with || blocked_or_banned {
            if let Some(current) = source.current_transport.take() {
                if let Some(control) = transports.get(&current) {
                    let _ = control.try_send(ChannelControl::VoiceUnsubscribe(player.address));
                }
                source.audio_receiver = None;
            }
        } else if source.current_transport.is_none() {
            // request a new source
            if let Some(entity) = source.available_transports.iter().next() {
                let control = transports.get(entity).unwrap();
                let (sx, rx) = oneshot::channel();
                if let Ok(()) = control.try_send(ChannelControl::VoiceSubscribe(player.address, sx))
                {
                    source.current_transport = Some(*entity);
                    source.audio_receiver = Some(rx);
                }
            }
        }

        if source.available_transports != prev_available {
            debug!(
                "available: {:?} -> {:?}",
                prev_available, source.available_transports
            );
        }
        if source.current_transport != prev_transport {
            debug!(
                "current: {:?} -> {:?}",
                prev_transport, source.current_transport
            );
        }
    }
}

fn drop_closed_voice_message_senders(mut voice_message_streams: ResMut<VoiceMessageStreams>) {
    voice_message_streams.retain(|vms| !vms.is_closed());
}

fn receive_new_voice_message_senders(
    mut event_reader: EventReader<SystemApi>,
    mut voice_message_streams: ResMut<VoiceMessageStreams>,
) {
    for event in event_reader.read() {
        if let SystemApi::GetVoiceStream(stream) = event {
            voice_message_streams.push(stream.clone());
        }
    }
}

/// Room for any collectible or scene-emote urn, not for a peer to fill scene crdt with.
const MAX_EMOTE_URN_BYTES: usize = 256;

/// Whether a peer's emote urn may reach scenes: it lands verbatim in `AvatarEmoteCommand`, and
/// nothing upstream bounds it (Pulse validates an emote's duration and position, not its id).
pub fn acceptable_emote_urn(urn: &str) -> bool {
    !urn.is_empty()
        && urn.len() <= MAX_EMOTE_URN_BYTES
        && !urn.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A speaker fully to one side is placed at three quarters of the way, not the edge, by
    /// default, and a full-strength setting still reaches the edge.
    #[test]
    fn voices_pan_at_three_quarter_strength_by_default() {
        let settings = NearbyPanning::default();
        assert_eq!(settings.strength, 0.75);
        let mut pan = VoicePan::default();
        assert_eq!(pan.update(1.0, &settings, 0.0), 0.875);
        assert_eq!(pan.update(0.0, &settings, 0.0), 0.125);
        assert_eq!(pan.update(0.5, &settings, 0.0), 0.5);
        let full = NearbyPanning {
            strength: 1.0,
            ..Default::default()
        };
        assert_eq!(pan.update(1.0, &full, 0.0), 1.0);
    }

    #[derive(Resource, Default)]
    struct Doomed(Option<String>);

    #[derive(Resource, Default)]
    struct Observed {
        changed: bool,
    }

    fn reap_doomed(mut contexts: ResMut<CrdtContexts>, doomed: Res<Doomed>) {
        CrdtContexts::reap(&mut contexts, |hash| Some(hash) != doomed.0.as_deref());
    }

    fn observe(contexts: Res<CrdtContexts>, mut observed: ResMut<Observed>) {
        observed.changed = contexts.is_changed();
    }

    #[test]
    fn reaping_marks_contexts_changed_only_when_something_is_removed() {
        let mut app = App::new();
        let shared = app.world_mut().spawn_empty().id();
        let room = app.world_mut().spawn_empty().id();
        app.insert_resource(CrdtContexts(HashMap::from_iter([
            (String::new(), shared),
            ("room".to_owned(), room),
        ])))
        .init_resource::<Doomed>()
        .init_resource::<Observed>()
        .add_systems(Update, (reap_doomed, observe).chain());

        // the first frame sees the resource as added
        app.update();
        assert!(app.world().resource::<Observed>().changed);

        app.update();
        assert!(!app.world().resource::<Observed>().changed);
        assert_eq!(app.world().resource::<CrdtContexts>().0.len(), 2);

        app.world_mut().resource_mut::<Doomed>().0 = Some("room".to_owned());
        app.update();
        assert!(app.world().resource::<Observed>().changed);
        assert_eq!(
            app.world()
                .resource::<CrdtContexts>()
                .0
                .keys()
                .collect::<Vec<_>>(),
            vec![""]
        );

        app.update();
        assert!(!app.world().resource::<Observed>().changed);
    }

    #[test]
    fn a_packet_names_the_movement_state_it_announces() {
        use rfc4::movement::GlideState::{ClosingProp, Gliding, OpeningProp, PropClosed};
        let kind = |glide, count, jumping| remote_move_kind(glide, count, jumping, false);

        assert_eq!(kind(PropClosed, 0, false), None);
        // Pulse never sets `is_jumping`; a first jump travels as a jump count of 1
        assert_eq!(kind(PropClosed, 1, false), Some(MoveKind::Jump));
        assert_eq!(kind(PropClosed, 0, true), Some(MoveKind::Jump));
        assert_eq!(kind(PropClosed, 2, false), Some(MoveKind::DoubleJump));
        // the jump count stays at 2 through a glide, which wins
        assert_eq!(kind(OpeningProp, 2, false), Some(MoveKind::Glide));
        assert_eq!(kind(Gliding, 2, true), Some(MoveKind::Glide));
        assert_eq!(kind(Gliding, 0, false), Some(MoveKind::Glide));
        // closing the glider in the air is still the glide, not a second air jump
        assert_eq!(kind(ClosingProp, 2, false), Some(MoveKind::Glide));
        // closing it on landing is the landing
        assert_eq!(remote_move_kind(ClosingProp, 0, false, true), None);
    }

    /// Some senders keep the jump count of an air jump after they land. On the ground it is no
    /// air jump, while a count that goes from 0 to 2 within one tick, in the air, still is.
    #[test]
    fn a_jump_count_of_two_on_the_ground_is_no_double_jump() {
        use rfc4::movement::GlideState::PropClosed;
        for count in [2, 3] {
            assert_eq!(remote_move_kind(PropClosed, count, false, true), None);
            assert_eq!(
                remote_move_kind(PropClosed, count, false, false),
                Some(MoveKind::DoubleJump)
            );
        }
        // a jump announced on the ground stays a jump: its clip may start before the feet leave
        assert_eq!(
            remote_move_kind(PropClosed, 1, false, true),
            Some(MoveKind::Jump)
        );
    }

    #[test]
    fn peer_emote_urns_are_bounded() {
        assert!(acceptable_emote_urn(
            "urn:decentraland:off-chain:base-emotes:wave"
        ));
        assert!(acceptable_emote_urn(&"x".repeat(MAX_EMOTE_URN_BYTES)));
        assert!(!acceptable_emote_urn(""));
        assert!(!acceptable_emote_urn(&"x".repeat(MAX_EMOTE_URN_BYTES + 1)));
        assert!(!acceptable_emote_urn("urn:with space"));
        assert!(!acceptable_emote_urn("urn:with\nnewline"));
        assert!(!acceptable_emote_urn("urn:with\u{0}nul"));
    }

    #[test]
    fn remote_anim_state_drops_despawned_players() {
        let mut world = World::new();
        let live = world.spawn_empty().id();
        let gone = world.spawn_empty().id();

        let mut state = RemoteAnimState::default();
        for entity in [live, gone] {
            state.last_sequence.insert(entity, 7);
            state.cache.insert(
                entity,
                CachedRemoteAnim {
                    scene_hash: "scene".to_owned(),
                    content_hash: "content".to_owned(),
                    urn: "urn".to_owned(),
                },
            );
        }

        // no scan while the maps don't outnumber the live players
        state.prune_players(2, |_| panic!("should not scan"));

        world.despawn(gone);
        state.prune_players(1, |e| world.get_entity(e).is_ok());

        assert!(state.cache.contains_key(&live));
        assert!(state.last_sequence.contains_key(&live));
        assert!(!state.cache.contains_key(&gone));
        assert!(!state.last_sequence.contains_key(&gone));

        // a recycled entity index gets a new generation, so it can't inherit stale state
        let reused = world.spawn_empty().id();
        assert_eq!(reused.index(), gone.index());
        assert!(!state.cache.contains_key(&reused));
        assert!(!state.last_sequence.contains_key(&reused));
    }

    fn anim_packet(
        sender: Address,
        hashes: Option<(&str, &str)>,
        clear: bool,
    ) -> rfc4::SceneDrivenAnimation {
        rfc4::SceneDrivenAnimation {
            scene_hash: clear
                .then(String::new)
                .or_else(|| hashes.map(|(s, _)| s.to_owned())),
            content_hash: hashes.map(|(_, c)| c.to_owned()),
            speed: Some(1.0),
            origin_address: Some(format!("{sender:#x}")),
            ..Default::default()
        }
    }

    #[test]
    fn a_repeated_clip_announcement_resolves_to_the_clip_already_playing() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let sender = Address::repeat_byte(0x11);
        let mut cache = HashMap::default();
        let mut resolve = |packet| resolve_remote_anim(entity, sender, &mut cache, Some(packet));

        let announced = resolve(anim_packet(sender, Some(("scene", "clip")), false));
        let repeated = resolve(anim_packet(sender, Some(("scene", "clip")), false));
        let ride_along = resolve(anim_packet(sender, None, false));

        let announced = announced.expect("the announcement resolves");
        // Checks that a repeated announcement resolves to a request equal to the first, with no
        // seek or sounds. That the avatar then keeps the clip running rests on the animation
        // system restarting a clip only when its URN differs; this test does not cover that.
        assert_eq!(repeated.as_ref(), Some(&announced));
        assert_eq!(ride_along.as_ref(), Some(&announced));
        assert_eq!(announced.seek, None);
        assert!(announced.sounds.is_empty());
    }

    #[test]
    fn a_repeated_clear_leaves_the_avatar_without_a_clip() {
        let mut world = World::new();
        let entity = world.spawn_empty().id();
        let sender = Address::repeat_byte(0x11);
        let mut cache = HashMap::default();
        let mut resolve = |packet| resolve_remote_anim(entity, sender, &mut cache, Some(packet));

        assert!(resolve(anim_packet(sender, Some(("scene", "clip")), false)).is_some());
        assert!(resolve(anim_packet(sender, None, true)).is_none());
        assert!(resolve(anim_packet(sender, None, true)).is_none());
        // a ride-along that outlives the clear has no cached clip to revive
        assert!(resolve(anim_packet(sender, None, false)).is_none());
        assert!(cache.is_empty());
    }

    #[test]
    fn a_rider_naming_a_clip_resolves_to_its_scene_emote() {
        let anim = foreign_scene_anim(&rfc4::SceneDrivenAnimation {
            scene_hash: Some("scene".to_owned()),
            content_hash: Some("clip".to_owned()),
            speed: Some(1.5),
            r#loop: Some(true),
            playback_time: Some(0.25),
            sound_content_hashes: vec!["step".to_owned()],
            tilt_roll: Some(10.0),
            ..Default::default()
        });
        let request = anim.anim.expect("the clip resolves");
        assert_eq!(
            request.urn,
            "urn:decentraland:off-chain:scene-emote:scene-clip-false"
        );
        assert_eq!(request.speed, 1.5);
        assert!(request.r#loop);
        assert_eq!(request.transition_seconds, EMOTE_TRANSITION_SECONDS);
        assert_eq!(request.seek, Some(0.25));
        assert_eq!(request.sounds, ["step"]);
        assert_eq!(anim.tilt, (0.0, 10.0));
    }

    #[test]
    fn a_rider_without_a_clip_clears_it() {
        for (scene, content) in [(Some(""), None), (None, None), (Some("scene"), None)] {
            let anim = foreign_scene_anim(&rfc4::SceneDrivenAnimation {
                scene_hash: scene.map(str::to_owned),
                content_hash: content,
                ..Default::default()
            });
            assert_eq!(anim.anim, None, "{scene:?}");
        }
    }

    /// The presence pipeline as the plugin wires it, on a bare world: one shared context, the
    /// update/despawn systems and the transport-removal observer.
    fn presence_app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<DiscardPlayerUpdates>();
        app.init_resource::<PulseCarriesSceneAnimation>();
        app.init_resource::<common::structs::PreviewMode>();
        app.add_event::<RpcCallEvent>();
        app.add_event::<ProfileEvent>();
        app.add_event::<PlayerPositionEvent>();
        app.add_event::<PlayerSceneAnimEvent>();
        app.add_event::<EmoteLifecycleEvent>();
        app.add_event::<ChatEvent>();
        app.add_event::<ChatReactionEvent>();
        app.add_event::<ReactionEvent>();
        crate::scene_rooms::test_support::init_scene_rooms(&mut app);
        app.add_plugins(crate::scene_topics::SceneTopicsRoutingPlugin);
        app.add_systems(
            Update,
            (
                retire_unhealthy_sockets,
                process_transport_updates,
                despawn_players,
            )
                .chain(),
        );
        app.add_observer(remove_transport_from_foreign_players);
        let context = app.world_mut().spawn(GlobalCrdtState::new(None)).id();
        (app, context)
    }

    fn spawn_transport(app: &mut App, context: Entity) -> Entity {
        let (sender, _receiver) = mpsc::channel(1);
        app.world_mut()
            .spawn(Transport {
                transport_type: crate::TransportType::WebsocketRoom,
                sender,
                control: None,
                context,
            })
            .id()
    }

    fn queue_joined(app: &mut App, context: Entity, transport: Entity, address: Address) {
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    message: PlayerMessage::Joined,
                    address,
                }
                .into(),
            )
            .unwrap();
    }

    fn queue_scene_message(
        app: &mut App,
        context: Entity,
        transport: Entity,
        address: Address,
        data: Vec<u8>,
    ) {
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    message: PlayerMessage::PlayerData(Message::Scene(rfc4::Scene {
                        scene_id: "bafyscene".to_owned(),
                        data,
                    })),
                    address,
                }
                .into(),
            )
            .unwrap();
    }

    /// Subscribes a scene with `hash` to the message bus and to topic messages.
    fn subscribe_scene(
        app: &mut App,
        hash: &str,
    ) -> (
        common::rpc::RpcStreamReceiver<String>,
        common::rpc::RpcStreamReceiver<PeerMessage>,
    ) {
        let (bus, bus_rx) = RpcStreamSender::<String>::channel();
        let (topics, topics_rx) = RpcStreamSender::<PeerMessage>::channel();
        let scene = app.world_mut().spawn_empty().id();
        let origin = || RpcOrigin::Scene {
            entity: scene,
            hash: hash.into(),
        };
        app.world_mut().send_event(RpcCallEvent {
            origin: origin(),
            call: RpcCall::SubscribeMessageBus { sender: bus },
        });
        app.world_mut().send_event(RpcCallEvent {
            origin: origin(),
            call: RpcCall::SubscribeSceneTopics { sender: topics },
        });
        app.update();
        (bus_rx, topics_rx)
    }

    fn queue_presenter_message(
        app: &App,
        context: Entity,
        transport: Entity,
        identity: &str,
        scene: &str,
        data: Vec<u8>,
    ) {
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                NonPlayerUpdate {
                    transport_id: transport,
                    address: identity.to_owned(),
                    message: Message::Scene(rfc4::Scene {
                        scene_id: scene.to_owned(),
                        data,
                    }),
                }
                .into(),
            )
            .unwrap();
    }

    fn presentation_state_frame() -> Vec<u8> {
        let mut frame = vec![3, 12, 0];
        frame.extend_from_slice(b"presentation");
        frame.extend_from_slice(
            br#"{"type":"presentation:state","id":"slides","currentSlide":0,"slideCount":2}"#,
        );
        frame
    }

    #[test]
    fn presentation_bot_state_reaches_the_scene_topic_inbox() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");
        let frame = presentation_state_frame();
        queue_presenter_message(
            &app,
            context,
            room,
            "presentation-bot:session",
            "bafyscene",
            frame.clone(),
        );
        app.update();
        assert_eq!(
            topics_rx.try_recv().expect("presentation state delivered"),
            PeerMessage::new("presentation-bot:session", frame[1..].to_vec())
        );
        assert!(bus_rx.try_recv().is_err());
    }

    #[test]
    fn authoritative_server_retains_video_crdt_authority() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        let (binary, mut binary_rx) = RpcStreamSender::<PeerMessage>::channel();
        let scene = app.world_mut().spawn_empty().id();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "bafyscene".into(),
            },
            call: RpcCall::SubscribeBinaryBus { sender: binary },
        });
        app.update();
        // Binary scene frame, CRDT batch, then a VideoPlayer put with an empty value.
        let mut frame = vec![2, 1];
        for word in [
            24_u32,
            1,
            1,
            dcl_component::SceneComponentId::VIDEO_PLAYER.0,
            1,
            0,
        ] {
            frame.extend(word.to_le_bytes());
        }
        queue_presenter_message(
            &app,
            context,
            room,
            "authoritative-server",
            "bafyscene",
            frame.clone(),
        );
        app.update();
        assert_eq!(
            binary_rx.try_recv().unwrap(),
            PeerMessage::new("authoritative-server", frame[1..].to_vec())
        );
    }

    #[test]
    fn presentation_bot_cannot_deliver_other_topics_or_use_another_transport() {
        use crate::scene_rooms::test_support::{spawn_client_room, spawn_server_room};
        let (mut app, context) = presence_app();
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        let (server_room, _) = spawn_server_room(&mut app, "bafyscene", context);
        let (other_server_room, _) = spawn_server_room(&mut app, "bafyother", context);
        let socket = spawn_transport(&mut app, context);
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");
        for (transport, identity, scene, frame) in [
            (
                room,
                "stream:session",
                "bafyscene",
                presentation_state_frame(),
            ),
            (
                room,
                "presentation-bot:",
                "bafyscene",
                presentation_state_frame(),
            ),
            (
                room,
                "presentation-bot:session",
                "another-scene",
                presentation_state_frame(),
            ),
            (
                other_server_room,
                "presentation-bot:session",
                "bafyscene",
                presentation_state_frame(),
            ),
            (
                socket,
                "presentation-bot:session",
                "bafyscene",
                presentation_state_frame(),
            ),
            (
                room,
                "presentation-bot:session",
                "bafyscene",
                vec![3, 1, 0, b't', b'x'],
            ),
            (
                server_room,
                "presentation-bot:session",
                "bafyscene",
                b"\x03\x0d\x00presentation2{}".to_vec(),
            ),
            (
                room,
                "presentation-bot:session",
                "bafyscene",
                vec![1, b'h', b'i'],
            ),
            (
                room,
                "presentation-bot:session",
                "bafyscene",
                vec![3, 12, 0, b'p'],
            ),
        ] {
            queue_presenter_message(&app, context, transport, identity, scene, frame);
        }
        app.update();
        assert!(topics_rx.try_recv().is_err());
        assert!(bus_rx.try_recv().is_err());
        queue_presenter_message(
            &app,
            context,
            server_room,
            "presentation-bot:session",
            "bafyscene",
            presentation_state_frame(),
        );
        app.update();
        assert_eq!(
            topics_rx.try_recv().unwrap(),
            PeerMessage::new(
                "presentation-bot:session",
                presentation_state_frame()[1..].to_vec(),
            )
        );
        // Only socket rooms carry `ConnectionHealth`. This case stands for a LiveKit transport
        // that would carry one: the gate then reads it, and a lost connection delivers nothing.
        app.world_mut()
            .entity_mut(server_room)
            .insert(crate::room_connection::ConnectionHealth::default());
        queue_presenter_message(
            &app,
            context,
            server_room,
            "presentation-bot:session",
            "bafyscene",
            presentation_state_frame(),
        );
        app.update();
        assert!(
            topics_rx.try_recv().is_err(),
            "a disconnected presenter cannot deliver queued state"
        );
        app.world_mut()
            .entity_mut(server_room)
            .remove::<crate::room_connection::ConnectionHealth>();
        app.world_mut()
            .get_mut::<Transport>(server_room)
            .unwrap()
            .context = Entity::PLACEHOLDER;
        queue_presenter_message(
            &app,
            context,
            server_room,
            "presentation-bot:session",
            "bafyscene",
            presentation_state_frame(),
        );
        app.update();
        assert!(
            topics_rx.try_recv().is_err(),
            "a presenter cannot enter another context"
        );
        app.world_mut()
            .get_mut::<Transport>(server_room)
            .unwrap()
            .context = context;
        app.world_mut()
            .get_mut::<Transport>(server_room)
            .unwrap()
            .transport_type = TransportType::WebsocketRoom;
        queue_presenter_message(
            &app,
            context,
            server_room,
            "presentation-bot:session",
            "bafyscene",
            presentation_state_frame(),
        );
        app.update();
        assert!(
            topics_rx.try_recv().is_err(),
            "a websocket cannot impersonate a LiveKit presenter"
        );
    }

    const TOPIC_MESSAGE: [u8; 5] = [3, 1, 0, b't', b'x'];
    const BUS_MESSAGE: [u8; 3] = [1, b'h', b'i'];

    #[test]
    fn banned_scene_senders_cannot_deliver_any_message_channel() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        queue_joined(&mut app, context, room, peer);
        app.update();
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");
        let (binary, mut binary_rx) = RpcStreamSender::<PeerMessage>::channel();
        let scene = app.world_mut().spawn_empty().id();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "bafyscene".into(),
            },
            call: RpcCall::SubscribeBinaryBus { sender: binary },
        });
        let mut metadata = crate::SceneRoomModeration::default();
        metadata.scene_admins.insert(peer);
        metadata.banned_addresses.insert(peer);
        app.world_mut().entity_mut(room).insert(metadata);
        app.update();
        for data in [BUS_MESSAGE.to_vec(), TOPIC_MESSAGE.to_vec(), vec![2, 0, 42]] {
            queue_scene_message(&mut app, context, room, peer, data);
        }
        app.update();
        assert!(bus_rx.try_recv().is_err());
        assert!(topics_rx.try_recv().is_err());
        assert!(binary_rx.try_recv().is_err());
        assert_eq!(
            app.world()
                .resource::<crate::scene_messages::SceneMessageTraffic>()
                .banned_senders,
            3
        );
        let traffic = app
            .world()
            .resource::<crate::scene_messages::SceneMessageTraffic>();
        assert_eq!((traffic.received, traffic.receive_dropped), (1, 1));
        app.world_mut()
            .get_mut::<crate::SceneRoomModeration>(room)
            .unwrap()
            .banned_addresses
            .clear();
        queue_scene_message(&mut app, context, room, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(bus_rx.try_recv().is_ok());
    }

    #[test]
    fn development_peers_can_sync_video_without_admins_but_bans_still_win() {
        use crate::scene_rooms::test_support::spawn_client_room;
        for development in ["production", "preview", "local"] {
            let (mut app, context) = presence_app();
            app.world_mut()
                .resource_mut::<common::structs::PreviewMode>()
                .is_preview = development == "preview";
            if development == "local" {
                app.world_mut()
                    .resource_mut::<common::structs::CurrentRealm>()
                    .config
                    .local_scene_parcels = Some(vec!["0,0".into()]);
            }
            let peer = Address::repeat_byte(0xab);
            let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
            queue_joined(&mut app, context, room, peer);
            let (sender, mut rx) = RpcStreamSender::<PeerMessage>::channel();
            let scene = app.world_mut().spawn_empty().id();
            app.world_mut().send_event(RpcCallEvent {
                origin: RpcOrigin::Scene {
                    entity: scene,
                    hash: "bafyscene".into(),
                },
                call: RpcCall::SubscribeBinaryBus { sender },
            });
            app.update();
            for envelope in [vec![1], vec![3, 0]] {
                let mut frame = vec![CommsMessageType::Binary as u8];
                frame.extend_from_slice(&envelope);
                for word in [24_u32, 1, 1, SceneComponentId::VIDEO_PLAYER.0, 1, 0] {
                    frame.extend(word.to_le_bytes());
                }
                queue_scene_message(&mut app, context, room, peer, frame.clone());
                app.update();
                assert_eq!(
                    rx.try_recv().unwrap().data,
                    if development == "production" {
                        envelope
                    } else {
                        frame[1..].to_vec()
                    },
                    "{development}"
                );
            }
            let mut frame = vec![2, 1];
            for word in [24_u32, 1, 1, SceneComponentId::VIDEO_PLAYER.0, 1, 0] {
                frame.extend(word.to_le_bytes());
            }
            let mut moderation = crate::SceneRoomModeration::default();
            moderation.banned_addresses.insert(peer);
            app.world_mut().entity_mut(room).insert(moderation);
            queue_scene_message(&mut app, context, room, peer, frame);
            app.update();
            assert!(rx.try_recv().is_err(), "a ban must win in {development}");
        }
    }

    #[test]
    fn scene_video_crdt_requires_room_admin_permissions() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        queue_joined(&mut app, context, room, peer);
        let (sender, mut rx) = RpcStreamSender::<PeerMessage>::channel();
        let scene = app.world_mut().spawn_empty().id();
        app.world_mut().send_event(RpcCallEvent {
            origin: RpcOrigin::Scene {
                entity: scene,
                hash: "bafyscene".into(),
            },
            call: RpcCall::SubscribeBinaryBus { sender },
        });
        app.update();
        let mut frame = vec![2, 1];
        for word in [24_u32, 1, 1, SceneComponentId::VIDEO_PLAYER.0, 1, 0] {
            frame.extend(word.to_le_bytes());
        }
        queue_scene_message(&mut app, context, room, peer, frame.clone());
        app.update();
        assert_eq!(rx.try_recv().unwrap().data, vec![1]);
        let mut metadata = crate::SceneRoomModeration::default();
        metadata.scene_admins.insert(peer);
        app.world_mut().entity_mut(room).insert(metadata);
        queue_scene_message(&mut app, context, room, peer, frame.clone());
        app.update();
        assert_eq!(rx.try_recv().unwrap().data, frame[1..]);
    }

    #[test]
    fn scene_messages_reach_the_scene_on_its_own_room_only() {
        use crate::scene_rooms::test_support::spawn_server_room;
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (own, _) = spawn_server_room(&mut app, "bafyscene", context);
        let (other, _) = spawn_server_room(&mut app, "bafyother", context);
        for room in [own, other] {
            queue_joined(&mut app, context, room, peer);
        }
        app.update();
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");

        // another scene's room carries nothing for this scene
        queue_scene_message(&mut app, context, other, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, other, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(topics_rx.try_recv().is_err());
        assert!(bus_rx.try_recv().is_err());

        queue_scene_message(&mut app, context, own, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, own, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert_eq!(
            topics_rx.try_recv().unwrap(),
            PeerMessage::new(format!("{peer:#x}"), vec![1, 0, b't', b'x'])
        );
        assert!(topics_rx.try_recv().is_err());
        // the topic message is not taken for a message bus string
        assert!(bus_rx.try_recv().unwrap().contains("hi"));
        assert!(bus_rx.try_recv().is_err());
    }

    #[test]
    fn a_transport_that_is_not_the_scene_room_delivers_no_scene_messages() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let island = spawn_transport(&mut app, context);
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        queue_joined(&mut app, context, island, peer);
        queue_joined(&mut app, context, room, peer);
        app.update();
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");

        queue_scene_message(&mut app, context, island, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, island, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(topics_rx.try_recv().is_err());
        assert!(bus_rx.try_recv().is_err());

        queue_scene_message(&mut app, context, room, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, room, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(topics_rx.try_recv().is_ok());
        assert!(bus_rx.try_recv().is_ok());
    }

    #[test]
    fn a_shared_room_delivers_to_a_scene_other_than_the_one_it_was_dialed_for() {
        use crate::scene_rooms::test_support::{local_preview, spawn_client_room};
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (room, _) = spawn_client_room(&mut app, "bafyroom", context);
        queue_joined(&mut app, context, room, peer);
        app.update();
        let (mut bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");

        queue_scene_message(&mut app, context, room, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, room, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(
            topics_rx.try_recv().is_err() && bus_rx.try_recv().is_err(),
            "isolated rooms carry only their own scene"
        );

        local_preview(&mut app);
        queue_scene_message(&mut app, context, room, peer, TOPIC_MESSAGE.to_vec());
        queue_scene_message(&mut app, context, room, peer, BUS_MESSAGE.to_vec());
        app.update();
        assert!(topics_rx.try_recv().is_ok());
        assert!(bus_rx.try_recv().is_ok());
    }

    #[test]
    fn topic_messages_over_the_size_limit_are_dropped() {
        use crate::scene_rooms::test_support::spawn_client_room;
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (room, _) = spawn_client_room(&mut app, "bafyscene", context);
        queue_joined(&mut app, context, room, peer);
        app.update();
        let (_bus_rx, mut topics_rx) = subscribe_scene(&mut app, "bafyscene");

        let mut at_limit = vec![3, 1, 0, b't'];
        at_limit.resize(dcl_types::MAX_TOPIC_MESSAGE_BYTES, b'd');
        let mut over_limit = at_limit.clone();
        over_limit.push(b'd');
        queue_scene_message(&mut app, context, room, peer, over_limit);
        queue_scene_message(&mut app, context, room, peer, at_limit);
        app.update();
        let payload = topics_rx.try_recv().unwrap().data;
        assert_eq!(payload.len(), dcl_types::MAX_TOPIC_MESSAGE_BYTES - 1);
        assert!(topics_rx.try_recv().is_err());
    }

    #[test]
    fn unpublished_own_profile_does_not_delay_peer_version_events() {
        use crate::profile::{process_profile_events, CurrentUserProfile, ProfileCache};
        use bevy::asset::{io::memory::MemoryAssetReader, AssetPlugin};
        use ipfs::{IpfsIo, IpfsResource};

        let (mut app, context) = presence_app();
        let owner = Address::repeat_byte(7);
        let mut wallet = wallet::Wallet::default();
        wallet.finalize_remote(owner, owner, vec![], false);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .insert_resource(wallet)
            .init_resource::<CurrentUserProfile>()
            .init_resource::<ProfileCache>()
            .insert_resource(IpfsResource {
                inner: Arc::new(IpfsIo::new(
                    false,
                    Box::new(MemoryAssetReader { root: default() }),
                    None,
                    default(),
                    1,
                    mpsc::unbounded_channel().0,
                )),
            })
            .add_systems(Update, process_profile_events);
        let transport = spawn_transport(&mut app, context);
        queue_joined(&mut app, context, transport, Address::repeat_byte(8));
        app.update();
        let peer = app
            .world_mut()
            .query_filtered::<Entity, With<ForeignPlayer>>()
            .single(app.world())
            .unwrap();

        for event in [
            ProfileEventType::Request {
                request: rfc4::ProfileRequest {
                    address: format!("{owner:#x}"),
                    ..default()
                },
                transport,
            },
            ProfileEventType::Version(rfc4::AnnounceProfileVersion { profile_version: 3 }),
        ] {
            app.world_mut().send_event(ProfileEvent {
                sender: peer,
                event,
            });
        }
        app.update();
        assert_eq!(
            app.world()
                .get::<ForeignPlayer>(peer)
                .unwrap()
                .profile_version,
            3
        );
    }

    /// Each foreign player's presence set.
    fn foreign_players(app: &mut App) -> Vec<HashSet<Entity>> {
        app.world_mut()
            .query::<&ForeignPlayer>()
            .iter(app.world())
            .map(|player| player.transports.clone())
            .collect()
    }

    #[test]
    fn update_queued_before_transport_despawn_does_not_register_presence() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);

        // control: a live transport registers the peer
        let live = spawn_transport(&mut app, context);
        queue_joined(&mut app, context, live, peer);
        app.update();
        let players = foreign_players(&mut app);
        assert_eq!(players, vec![HashSet::from_iter([live])]);

        // an update still queued when the transport goes (a realm sweep) must not put the dead
        // transport back into the peer's presence set — nothing could ever remove it again
        queue_joined(&mut app, context, live, peer);
        app.world_mut().despawn(live);
        app.update();
        assert!(foreign_players(&mut app).is_empty());

        // and a peer first seen on an already-despawned transport is not spawned at all
        let gone = spawn_transport(&mut app, context);
        queue_joined(&mut app, context, gone, peer);
        app.world_mut().despawn(gone);
        app.update();
        assert!(foreign_players(&mut app).is_empty());
    }

    /// A clip released by a late key comes as a movement stamped before ones already applied:
    /// it reaches `foreign_dynamics`, and leaves what scenes read where the newer one put it.
    #[test]
    fn a_movement_older_than_one_applied_leaves_the_scene_state_alone() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let transport = spawn_transport(&mut app, context);
        let queue = |app: &mut App, timestamp: f64, head_yaw: f32| {
            let movement = rfc4::Movement {
                head_yaw,
                ..Default::default()
            };
            app.world()
                .get::<GlobalCrdtState>(context)
                .unwrap()
                .get_sender()
                .send(
                    PlayerUpdate {
                        transport_id: transport,
                        message: PlayerMessage::Movement {
                            movement: Box::new(movement),
                            teleport: false,
                            timestamp,
                            receipt: None,
                        },
                        address: peer,
                    }
                    .into(),
                )
                .unwrap();
        };
        let stamps = |app: &mut App| -> Vec<f64> {
            app.world_mut()
                .resource_mut::<Events<PlayerPositionEvent>>()
                .drain()
                .map(|event| event.timestamp)
                .collect()
        };
        let head_yaw = |app: &mut App| {
            let head = app.world_mut().query::<&HeadSync>().single(app.world());
            head.unwrap().yaw_deg
        };

        // in the batch the player is spawned in
        queue_joined(&mut app, context, transport, peer);
        queue(&mut app, 2.0, 20.0);
        queue(&mut app, 1.0, 10.0);
        app.update();
        assert_eq!(stamps(&mut app), [2.0, 1.0]);
        assert_eq!(head_yaw(&mut app), 20.0);

        // in the next one, against the stamp that batch left
        queue(&mut app, 1.5, 15.0);
        app.update();
        assert_eq!(stamps(&mut app), [1.5]);
        assert_eq!(head_yaw(&mut app), 20.0);

        // and for the player once known
        queue(&mut app, 4.0, 40.0);
        queue(&mut app, 3.0, 30.0);
        app.update();
        assert_eq!(stamps(&mut app), [4.0, 3.0]);
        assert_eq!(head_yaw(&mut app), 40.0);
    }

    #[test]
    fn a_peers_reaction_is_raised_for_its_player_as_sent() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let transport = spawn_transport(&mut app, context);
        let reaction = rfc4::Reaction {
            emoji_index: -7,
            timestamp: 12.5,
            count: 900,
        };
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    message: PlayerMessage::PlayerData(Message::Reaction(reaction.clone())),
                    address: peer,
                }
                .into(),
            )
            .unwrap();
        app.update();

        let mut players = app.world_mut().query::<(Entity, &ForeignPlayer)>();
        let (player, heard) = players.single(app.world()).unwrap();
        assert_eq!(heard.address, peer);
        let raised = app
            .world()
            .resource::<Events<ReactionEvent>>()
            .iter_current_update_events()
            .collect::<Vec<_>>();
        assert_eq!(raised.len(), 1);
        assert_eq!(raised[0].sender, player);
        // its bounds are the reader's to enforce: the event carries what the peer sent
        assert_eq!(raised[0].reaction, reaction);
    }

    #[test]
    fn more_than_a_thousand_updates_between_frames_arrive_in_order_before_the_leave() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let transport = spawn_transport(&mut app, context);
        let sender = app
            .world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender();
        queue_joined(&mut app, context, transport, peer);
        for n in 1..=1500 {
            let chat = rfc4::Chat {
                message: n.to_string(),
                timestamp: f64::from(n),
                ..Default::default()
            };
            let update = PlayerUpdate {
                transport_id: transport,
                message: PlayerMessage::PlayerData(Message::Chat(chat)),
                address: peer,
            };
            sender.send(update.into()).unwrap();
        }
        sender
            .send(NetworkUpdate::PlayerLeft {
                transport_id: transport,
                address: peer,
            })
            .unwrap();
        app.update();

        let heard = app
            .world()
            .resource::<Events<ChatEvent>>()
            .iter_current_update_events()
            .map(|chat| chat.timestamp)
            .collect::<Vec<_>>();
        assert_eq!(heard, (1..=1500).map(f64::from).collect::<Vec<_>>());
        assert!(foreign_players(&mut app).is_empty());
    }

    /// The standalone animation packet is the carrier only while the Pulse server carries no
    /// scene-driven animation: while it does, the packet raises nothing.
    #[test]
    fn a_standalone_animation_packet_is_dropped_while_pulse_carries_the_animation() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let transport = spawn_transport(&mut app, context);
        let raised = |app: &mut App, sequence: u32| {
            let packet = rfc4::SceneDrivenAnimation {
                scene_hash: Some("scene".to_owned()),
                content_hash: Some("clip".to_owned()),
                speed: Some(1.0),
                origin_address: Some(format!("{peer:#x}")),
                sequence: Some(sequence),
                ..Default::default()
            };
            app.world()
                .get::<GlobalCrdtState>(context)
                .unwrap()
                .get_sender()
                .send(
                    PlayerUpdate {
                        transport_id: transport,
                        message: PlayerMessage::PlayerData(Message::SceneDrivenAnimation(packet)),
                        address: peer,
                    }
                    .into(),
                )
                .unwrap();
            app.update();
            app.world_mut()
                .resource_mut::<Events<PlayerSceneAnimEvent>>()
                .drain()
                .count()
        };

        assert_eq!(raised(&mut app, 1), 1);
        app.insert_resource(PulseCarriesSceneAnimation(true));
        assert_eq!(raised(&mut app, 2), 0);
        app.insert_resource(PulseCarriesSceneAnimation(false));
        assert_eq!(raised(&mut app, 3), 1);
    }

    /// A Pulse state reaches `foreign_dynamics` with the receipt the decoder gave it: the time the
    /// transport read it, not the time of the frame that applies it. Its gait blend rides along.
    #[test]
    fn a_pulse_movement_keeps_the_time_the_transport_read_it() {
        use bevy::platform::time::Instant;
        use std::time::Duration;

        let (mut app, context) = presence_app();
        let transport = spawn_transport(&mut app, context);
        let startup = Instant::now();
        let receipt = PulseReceipt {
            kind: crate::pulse::PulseSampleKind::ResyncReply,
            seq: 6,
            clock_epoch: 2,
            received_at: startup + Duration::from_millis(1250),
        };
        app.world()
            .get::<GlobalCrdtState>(context)
            .unwrap()
            .get_sender()
            .send(
                PlayerUpdate {
                    transport_id: transport,
                    message: PlayerMessage::Movement {
                        movement: Box::new(rfc4::Movement {
                            movement_blend_value: 2.5,
                            ..Default::default()
                        }),
                        teleport: false,
                        timestamp: 3.0,
                        receipt: Some(receipt),
                    },
                    address: Address::repeat_byte(0xab),
                }
                .into(),
            )
            .unwrap();
        app.update();

        let events = app
            .world()
            .resource::<Events<PlayerPositionEvent>>()
            .iter_current_update_events()
            .collect::<Vec<_>>();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].receipt, Some(receipt));
        assert_eq!(events[0].movement_blend, 2.5);
        // on the scale `Time<Real>` counts its elapsed time on
        let real = Time::<bevy::time::Real>::new(startup);
        assert_eq!(receipt.received_secs(&real), 1.25);
    }

    /// A room member that sends no data stays present on the room it joined, and avatar state
    /// that does arrive over a byte transport (an older client's copy to the server) is dropped:
    /// it neither moves the player nor starts an emote.
    #[test]
    fn a_room_member_is_present_without_data_and_its_byte_avatar_state_is_dropped() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let (sender, _receiver) = mpsc::channel(1);
        let room = app
            .world_mut()
            .spawn(Transport {
                transport_type: crate::TransportType::Livekit,
                sender,
                control: None,
                context,
            })
            .id();
        queue_joined(&mut app, context, room, peer);
        app.update();
        app.update();
        assert_eq!(foreign_players(&mut app), vec![HashSet::from_iter([room])]);

        let queue = |app: &mut App, message| {
            app.world()
                .get::<GlobalCrdtState>(context)
                .unwrap()
                .get_sender()
                .send(
                    PlayerUpdate {
                        transport_id: room,
                        message: PlayerMessage::PlayerData(message),
                        address: peer,
                    }
                    .into(),
                )
                .unwrap();
        };
        queue(
            &mut app,
            Message::Movement(rfc4::Movement {
                position_x: 20.0,
                position_y: 5.0,
                position_z: 20.0,
                ..Default::default()
            }),
        );
        queue(
            &mut app,
            Message::PlayerEmote(rfc4::PlayerEmote {
                incremental_id: 1,
                urn: "wave".to_owned(),
                ..Default::default()
            }),
        );
        app.update();

        assert!(app
            .world()
            .resource::<Events<PlayerPositionEvent>>()
            .is_empty());
        assert!(app
            .world()
            .resource::<Events<EmoteLifecycleEvent>>()
            .is_empty());
        let mut players = app
            .world_mut()
            .query_filtered::<&Transform, With<ForeignPlayer>>();
        let transform = players.single(app.world()).unwrap();
        assert_eq!(transform.translation, Vec3::new(0.0, -10.0, 0.0));
        assert_eq!(foreign_players(&mut app), vec![HashSet::from_iter([room])]);
    }

    #[test]
    fn disconnected_socket_retires_presence_without_removing_other_room_memberships() {
        let (mut app, context) = presence_app();
        let peer = Address::repeat_byte(0xab);
        let socket = spawn_transport(&mut app, context);
        let other = spawn_transport(&mut app, context);
        let health = crate::room_connection::ConnectionHealth::default();
        health.connected();
        app.world_mut().entity_mut(socket).insert(health.clone());
        queue_joined(&mut app, context, socket, peer);
        app.update();
        queue_joined(&mut app, context, other, peer);
        app.update();
        health.disconnected();
        queue_joined(&mut app, context, socket, peer);
        queue_joined(&mut app, context, socket, Address::repeat_byte(0xcd));
        app.update();
        assert_eq!(foreign_players(&mut app), vec![HashSet::from_iter([other])]);
        assert!(app.world().get::<Transport>(socket).is_some());
        health.connected();
        queue_joined(&mut app, context, socket, peer);
        app.update();
        assert_eq!(
            foreign_players(&mut app),
            vec![HashSet::from_iter([other, socket])]
        );
    }

    fn voice_app() -> (App, Entity, Entity, mpsc::Receiver<ChannelControl>) {
        let mut app = App::new();
        app.add_systems(Update, handle_foreign_audio);
        let context = app.world_mut().spawn(GlobalCrdtState::new(None)).id();
        let (sender, _) = mpsc::channel(1);
        let (control, control_rx) = mpsc::channel(8);
        let transport = app
            .world_mut()
            .spawn(Transport {
                transport_type: crate::TransportType::Livekit,
                sender,
                control: Some(control),
                context,
            })
            .id();
        let peer = Address::repeat_byte(0xab);
        let (audio_sender, audio_receiver) = mpsc::channel(10);
        audio_sender
            .try_send(ForeignAudioData::TransportAvailable(transport))
            .unwrap();
        let player = app
            .world_mut()
            .spawn((
                ForeignPlayer {
                    address: peer,
                    context,
                    transports: HashSet::from_iter([transport]),
                    scene_id: SceneEntityId::new(*SceneEntityId::FOREIGN_PLAYER_RANGE.start(), 0),
                    profile_version: 0,
                    newest_movement: f64::NEG_INFINITY,
                    audio_sender,
                },
                ForeignAudioSource {
                    audio_available_receiver: audio_receiver,
                    audio_receiver: None,
                    available_transports: Default::default(),
                    current_transport: None,
                },
            ))
            .id();
        (app, player, transport, control_rx)
    }

    fn voice_controls(rx: &mut mpsc::Receiver<ChannelControl>) -> Vec<&'static str> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|control| match control {
                ChannelControl::VoiceSubscribe(..) => "subscribe",
                ChannelControl::VoiceUnsubscribe(_) => "unsubscribe",
            })
            .collect()
    }

    #[test]
    fn a_foreign_player_also_gets_its_player_address() {
        let (app, player, ..) = voice_app();
        assert_eq!(
            app.world().get::<PlayerAddress>(player),
            Some(&PlayerAddress(Address::repeat_byte(0xab)))
        );
    }

    #[test]
    fn a_blocked_or_banned_player_is_unsubscribed_and_heard_again_once_cleared() {
        let (mut app, player, _, mut controls) = voice_app();
        app.update();
        assert_eq!(voice_controls(&mut controls), ["subscribe"]);

        app.world_mut()
            .entity_mut(player)
            .insert(crate::BlockedOrBanned);
        app.update();
        app.update();
        assert_eq!(voice_controls(&mut controls), ["unsubscribe"]);

        app.world_mut()
            .entity_mut(player)
            .remove::<crate::BlockedOrBanned>();
        app.update();
        assert_eq!(voice_controls(&mut controls), ["subscribe"]);
    }

    #[test]
    fn a_blocked_or_banned_player_is_never_subscribed_and_keeps_its_streams_known() {
        let (mut app, player, transport, mut controls) = voice_app();
        app.world_mut()
            .entity_mut(player)
            .insert(crate::BlockedOrBanned);
        app.update();
        assert!(voice_controls(&mut controls).is_empty());
        let mut sources = app.world_mut().query::<&ForeignAudioSource>();
        let source = sources.single(app.world()).unwrap();
        assert!(source.available_transports.contains(&transport));
        assert!(source.current_transport.is_none());
    }
}
