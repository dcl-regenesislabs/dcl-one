use prost::Message as _;
use std::collections::HashMap;
use std::sync::Arc;

use crate::protocol::pulse::decentraland::pulse::{
    EmoteStarted, EmoteStopReason, EmoteStopped, PlayerJoined, PlayerLeft,
    PlayerProfileVersionsAnnounced, PlayerState, PlayerStateDeltaBatch, PlayerStateDeltaTier0,
    PlayerStateFull, SceneAnimation, SceneAnimationChange, SceneContentKey, ServerMessage,
    TeleportPerformed, server_message,
};
use crate::pulse::batch::{BatchSubject, SeqEncoding};
use crate::pulse::hardening::{SCENE_CONTENT_BURST, SCENE_CONTENT_RATE_PER_SEC, TokenBucket};
use crate::pulse::interest::{
    InterestCollector, InterestEntry, PeerViewSimulationTier, SceneListenerState,
    SpatialAreaOfInterest,
};
use crate::pulse::realm_grids::RealmSpatialGrids;
use crate::pulse::snapshot::{
    ChangeMoment, EmoteState, IdentityBoard, PeerSnapshot, ProfileBoard, SceneAnimationState,
    SceneClip, SceneContent, SnapshotBoard, TickBoards,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketMode {
    Reliable,
    UnreliableSequenced,
    UnreliableUnsequenced,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingMessage {
    pub target: u32,
    pub message: ServerMessage,
    pub mode: PacketMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerConnectionState {
    None,
    PendingAuth,
    Authenticated,
    PendingDisconnect,
    Disconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeProtocol {
    Legacy,
}

#[derive(Debug, Clone)]
pub struct PeerState {
    pub wallet_id: Option<String>,
    pub connection_state: PeerConnectionState,
    pub connection_time: u32,
    pub disconnection_time: u32,

    pub handshake_attempts: u8,
    pub handshake_fingerprint: Option<[u8; 32]>,
    pub handshake_protocol: Option<HandshakeProtocol>,

    pub ip: Option<String>,

    pub features: u32,

    /// Shared, never mutated: an update swaps in a fresh descriptor, and the tick clones the
    /// handle rather than the parcel sets.
    pub scene_listener: Option<Arc<SceneListenerState>>,

    /// The grant a scene listener was admitted with, pinned for the session; its updates are
    /// clipped to it. `None` for a listener admitted without one.
    pub scene_listener_scope: Option<Arc<crate::pulse::listener_grant::ListenerScope>>,

    /// Latched by accepted realm changes until this observer is simulated.
    pub observer_views_invalidated: bool,
    pub resync_requests: Option<HashMap<u32, u32>>,
}

impl PeerState {
    pub fn new(connection_state: PeerConnectionState, now: u32) -> Self {
        Self {
            wallet_id: None,
            connection_state,
            connection_time: now,
            disconnection_time: 0,
            handshake_attempts: 0,
            handshake_fingerprint: None,
            handshake_protocol: None,
            ip: None,
            features: 0,
            scene_listener: None,
            scene_listener_scope: None,
            observer_views_invalidated: false,
            resync_requests: None,
        }
    }

    pub fn is_listener(&self) -> bool {
        self.scene_listener.is_some()
    }

    pub fn request_resync(&mut self, subject: u32, known_seq: u32) {
        self.resync_requests
            .get_or_insert_with(HashMap::new)
            .insert(subject, known_seq);
    }
}

#[derive(Debug, Clone)]
pub struct PeerToPeerView {
    pub onto: u32,
    pub last_sent_snapshot: PeerSnapshot,
    pub last_seen_tick: u32,
    pub last_sent_profile_version: i32,
    pub last_sent_emote: Option<EmoteState>,
    pub last_sent_teleport_seq: Option<u32>,
    pub last_sent_seq: u32,
    pub last_sent_wallet_id: Option<String>,
    pub last_sent_tier: PeerViewSimulationTier,
    pub content_keys: ContentKeys,
}

/// The keys of a subject's scene files one observer is sent: no faster than the subject may
/// register files, however many it names again once the observer has forgotten them.
#[derive(Debug, Clone, Default)]
pub struct ContentKeys {
    budget: TokenBucket,
    /// A key past the budget was not sent. Until the observer holds the keys of the state last
    /// sent to it, each sweep of the subject sends them as the budget allows: a change that names
    /// one waits for it, and the subject may change nothing more to bring it.
    owed: bool,
}

pub fn create_delta_message(
    subject_id: u32,
    from: &PeerSnapshot,
    to: &PeerSnapshot,
    tier: PeerViewSimulationTier,
) -> PlayerStateDeltaTier0 {
    #[cfg(test)]
    ENCODE_CALLS.with(|c| c.set(c.get() + 1));
    let mut delta = PlayerStateDeltaTier0 {
        subject_id,
        baseline_seq: from.seq,
        new_seq: to.seq,
        server_tick: to.server_tick,
        ..Default::default()
    };

    if tier == PeerViewSimulationTier::TIER_0 {
        if from.slide_blend != to.slide_blend {
            delta.slide_blend = Some(to.slide_blend);
        }
        if from.head_yaw != to.head_yaw
            && let Some(v) = to.head_yaw
        {
            delta.head_yaw = Some(v);
        }
        if from.head_pitch != to.head_pitch
            && let Some(v) = to.head_pitch
        {
            delta.head_pitch = Some(v);
        }
    }

    if from.animation_flags != to.animation_flags {
        delta.state_flags = Some(to.animation_flags.cast_unsigned());
    }

    if from.glide_state != to.glide_state {
        delta.glide_state = Some(to.glide_state);
    }

    if from.parcel != to.parcel {
        delta.parcel_index = Some(to.parcel);
    }

    if from.position_x != to.position_x {
        delta.position_x = Some(to.position_x);
    }
    if from.position_y != to.position_y {
        delta.position_y = Some(to.position_y);
    }
    if from.position_z != to.position_z {
        delta.position_z = Some(to.position_z);
    }

    if from.rotation_y != to.rotation_y {
        delta.rotation_y = Some(to.rotation_y);
    }

    if from.jump_count != to.jump_count {
        delta.jump_count = Some(to.jump_count);
    }

    if let Some(v) = to.point_at_x
        && from.point_at_x != Some(v)
    {
        delta.point_at_x = Some(v);
    }
    if let Some(v) = to.point_at_y
        && from.point_at_y != Some(v)
    {
        delta.point_at_y = Some(v);
    }
    if let Some(v) = to.point_at_z
        && from.point_at_z != Some(v)
    {
        delta.point_at_z = Some(v);
    }

    if tier == PeerViewSimulationTier::TIER_0 || tier == PeerViewSimulationTier::TIER_1 {
        if from.velocity_x != to.velocity_x {
            delta.velocity_x = Some(to.velocity_x);
        }
        if from.velocity_y != to.velocity_y {
            delta.velocity_y = Some(to.velocity_y);
        }
        if from.velocity_z != to.velocity_z {
            delta.velocity_z = Some(to.velocity_z);
        }
        if from.movement_blend != to.movement_blend {
            delta.movement_blend = Some(to.movement_blend);
        }
    }

    delta
}

/// The scene files one observer has been sent the key of, by id.
#[derive(Default)]
struct ContentTold {
    ids: std::collections::HashSet<u32>,
    /// The ids in the order they were told, oldest first.
    order: std::collections::VecDeque<u32>,
}

impl ContentTold {
    /// Whether the observer is counted as holding the key of `content`.
    fn holds(&self, content: &SceneContent) -> bool {
        self.ids.contains(&content.id)
    }

    /// Whether `content` is news to the observer; it is told from now on. Past
    /// [`MAX_SCENE_CONTENT_TOLD`] the key told longest ago is forgotten, and told again when a
    /// state next names it.
    fn tell(&mut self, content: &SceneContent) -> bool {
        if !self.ids.insert(content.id) {
            return false;
        }
        self.order.push_back(content.id);
        if self.order.len() > MAX_SCENE_CONTENT_TOLD
            && let Some(oldest) = self.order.pop_front()
        {
            self.ids.remove(&oldest);
        }
        true
    }
}

/// A delta as every observer on the same baseline is sent it, with the scene files its animation
/// changes name: an observer is told a file's key before the first delta that names it.
struct CachedDelta {
    delta: PlayerStateDeltaTier0,
    content: Vec<Arc<SceneContent>>,
}

/// The two snapshots a delta leads between, and the history the changes on the way are read from.
struct DeltaSpan<'a> {
    board: &'a SnapshotBoard,
    baseline: &'a PeerSnapshot,
    target: &'a PeerSnapshot,
}

/// The most scene-animation changes one delta lists. Past it the oldest are left out, and the
/// first one listed states what differs from the baseline.
pub const MAX_SCENE_ANIMATION_CHANGES: usize = 8;

/// The most scene file keys an observer is counted as holding: the last ones it was told, in the
/// order they were told (`SceneContentKey`).
pub const MAX_SCENE_CONTENT_TOLD: usize = 1024;

/// What the changes of one delta may take, encoded, so the delta stays within one datagram.
pub const MAX_SCENE_ANIMATION_CHANGE_BYTES: usize = 900;

/// Every change of a subject's animation between two snapshots, oldest first, each with how long
/// before `to` the server took it in and the subject's pose then, with the scene files they name.
/// Read from the subject's snapshot history, so an observer sent only every few ticks still
/// receives each change. Every tier: the clip is visible at any distance, and it changes far less
/// often than the pose.
pub fn scene_animation_changes(
    board: &SnapshotBoard,
    subject_id: u32,
    from: &PeerSnapshot,
    to: &PeerSnapshot,
) -> (Vec<SceneAnimationChange>, Vec<Arc<SceneContent>>) {
    if Arc::ptr_eq(&from.scene_animation, &to.scene_animation) {
        return Default::default();
    }
    let mut moments: Vec<&PeerSnapshot> = Vec::new();
    let mut held = &from.scene_animation;
    let mut seq = from.seq.wrapping_add(1);
    while seq < to.seq {
        if let Some(snapshot) = board.try_read_seq(subject_id, seq)
            && !Arc::ptr_eq(held, &snapshot.scene_animation)
        {
            held = &snapshot.scene_animation;
            moments.push(snapshot);
        }
        seq += 1;
    }
    if !Arc::ptr_eq(held, &to.scene_animation) {
        moments.push(to);
    }

    let mut kept = moments.len().min(MAX_SCENE_ANIMATION_CHANGES);
    loop {
        let cut = moments.len() - kept;
        let listed = &moments[cut..];
        let left_out = cut
            .checked_sub(1)
            .map(|last| &*moments[last].scene_animation);
        let (changes, content) = chain_animation_changes(from, left_out, listed, to);
        let bytes: usize = changes.iter().map(|change| change.encoded_len()).sum();
        if kept <= 1 || bytes <= MAX_SCENE_ANIMATION_CHANGE_BYTES {
            return (changes, content);
        }
        kept -= 1;
    }
}

/// The scene files a subject's animation names: its clip and its latest sounds.
fn animation_content(state: &SceneAnimationState) -> impl Iterator<Item = &Arc<SceneContent>> {
    state
        .clip
        .iter()
        .map(|clip| &clip.content)
        .chain(&state.sounds)
}

/// `moments` as changes, each stating what differs from the one before it (from `from`, for the
/// first), with the scene files they name: each one's clip, and the sounds it lists. A moment that
/// is `to` itself carries no pose: the delta states it. A change that waited for a registration
/// carries the time and pose its input asked for it at.
///
/// `left_out` is the animation of the last change left out ahead of `moments`, if one was. A seek
/// or sounds it brought would be late at the first listed change's time, so that change states
/// their counts without them, as a full state does.
fn chain_animation_changes(
    from: &PeerSnapshot,
    left_out: Option<&SceneAnimationState>,
    moments: &[&PeerSnapshot],
    to: &PeerSnapshot,
) -> (Vec<SceneAnimationChange>, Vec<Arc<SceneContent>>) {
    let mut held = &from.scene_animation;
    let mut changes = Vec::with_capacity(moments.len());
    let mut content = Vec::new();
    for (at, moment) in moments.iter().enumerate() {
        let animation = scene_animation_delta(held, &moment.scene_animation);
        held = &moment.scene_animation;
        let Some(mut animation) = animation else {
            continue;
        };
        if let Some(left_out) = left_out.filter(|_| at == 0) {
            if left_out.seek_count == moment.scene_animation.seek_count {
                animation.playback_time = None;
            }
            if left_out.sound_count == moment.scene_animation.sound_count {
                animation.sounds.clear();
            }
        }
        content.extend(
            moment
                .scene_animation
                .clip
                .iter()
                .map(|clip| clip.content.clone()),
        );
        if !animation.sounds.is_empty() {
            content.extend(moment.scene_animation.sounds.iter().cloned());
        }
        let made = moment
            .animation_moment
            .or_else(|| (moment.seq != to.seq).then(|| ChangeMoment::of_snapshot(moment)));
        let mut change = SceneAnimationChange {
            age_ms: to
                .server_tick
                .wrapping_sub(made.map_or(to.server_tick, |made| made.server_tick)),
            animation: Some(animation),
            ..Default::default()
        };
        if let Some(made) = made {
            change.parcel_index = Some(made.parcel);
            change.position_x = Some(made.position_x);
            change.position_y = Some(made.position_y);
            change.position_z = Some(made.position_z);
            change.velocity_x = Some(made.velocity_x);
            change.velocity_y = Some(made.velocity_y);
            change.velocity_z = Some(made.velocity_z);
            change.rotation_y = Some(made.rotation_y);
        }
        changes.push(change);
    }
    (changes, content)
}

/// A subject's animation as a full state carries it: absent while no clip plays. The counts of
/// seeks and sounds ride without the seek or the sounds: one a delta has not brought is late.
fn scene_animation_full(state: &SceneAnimationState) -> Option<SceneAnimation> {
    let clip = state.clip.as_ref()?;
    Some(SceneAnimation {
        clip: Some(clip.content.id),
        speed: Some(clip.speed),
        transition_seconds: Some(clip.transition_seconds),
        flags: Some(clip.flags),
        tilt_pitch: Some(clip.tilt_pitch),
        tilt_roll: Some(clip.tilt_roll),
        playback_time: None,
        seek_count: Some(state.seek_count),
        sounds: Vec::new(),
        sound_count: Some(state.sound_count),
    })
}

/// What changed in a subject's animation between two of its states, or `None` when nothing an
/// observer plays did. An ended clip is `clip` 0; a new seek or set of sounds is sent with its
/// count, and only while a clip plays.
fn scene_animation_delta(
    from: &SceneAnimationState,
    to: &SceneAnimationState,
) -> Option<SceneAnimation> {
    let mut delta = SceneAnimation::default();
    let Some(clip) = &to.clip else {
        return from.clip.is_some().then(|| SceneAnimation {
            clip: Some(0),
            ..Default::default()
        });
    };
    let held = from.clip.as_ref();
    let differs =
        |same: fn(&SceneClip, &SceneClip) -> bool| held.is_none_or(|held| !same(held, clip));
    if differs(|a, b| a.content.id == b.content.id) {
        delta.clip = Some(clip.content.id);
    }
    if differs(|a, b| a.speed == b.speed) {
        delta.speed = Some(clip.speed);
    }
    if differs(|a, b| a.transition_seconds == b.transition_seconds) {
        delta.transition_seconds = Some(clip.transition_seconds);
    }
    if differs(|a, b| a.flags == b.flags) {
        delta.flags = Some(clip.flags);
    }
    if differs(|a, b| a.tilt_pitch == b.tilt_pitch) {
        delta.tilt_pitch = Some(clip.tilt_pitch);
    }
    if differs(|a, b| a.tilt_roll == b.tilt_roll) {
        delta.tilt_roll = Some(clip.tilt_roll);
    }
    if from.seek_count != to.seek_count {
        delta.seek_count = Some(to.seek_count);
        delta.playback_time = Some(to.playback_time);
    }
    if from.sound_count != to.sound_count {
        delta.sound_count = Some(to.sound_count);
        delta.sounds = to.sounds.iter().map(|sound| sound.id).collect();
    }
    (delta != SceneAnimation::default()).then_some(delta)
}

/// `animation`: whether the observer reads the scene-driven animation (`FEATURE_SCENE_ANIMATION`).
fn create_player_state(snapshot: &PeerSnapshot, animation: bool) -> PlayerState {
    PlayerState {
        parcel_index: snapshot.parcel,
        position_x: snapshot.position_x,
        position_y: snapshot.position_y,
        position_z: snapshot.position_z,
        velocity_x: snapshot.velocity_x,
        velocity_y: snapshot.velocity_y,
        velocity_z: snapshot.velocity_z,
        rotation_y: snapshot.rotation_y,
        movement_blend: snapshot.movement_blend,
        slide_blend: snapshot.slide_blend,
        state_flags: snapshot.animation_flags.cast_unsigned(),
        glide_state: snapshot.glide_state,
        jump_count: snapshot.jump_count,
        head_yaw: snapshot.head_yaw,
        head_pitch: snapshot.head_pitch,
        point_at_x: snapshot.point_at_x,
        point_at_y: snapshot.point_at_y,
        point_at_z: snapshot.point_at_z,
        scene_animation: animation
            .then(|| scene_animation_full(&snapshot.scene_animation))
            .flatten(),
    }
}

fn create_full_state(subject_id: u32, snapshot: &PeerSnapshot, animation: bool) -> PlayerStateFull {
    PlayerStateFull {
        subject_id,
        sequence: snapshot.seq,
        server_tick: snapshot.server_tick,
        state: Some(create_player_state(snapshot, animation)),
    }
}

pub const SELF_MIRROR_WALLET_ID: &str = "self_mirror";

/// How often the stale-view sweep runs, in ticks (1 s at a 50 ms base tick). Paired with
/// `VIEW_STALE_TICKS` it bounds eviction latency: a view is swept between
/// `VIEW_STALE_TICKS + 1` and `VIEW_STALE_TICKS + SWEEP_CHECK_INTERVAL` ticks after it was last
/// stamped (3.05 s to 4.0 s). Disconnect cleanup retires retained views immediately.
pub const SWEEP_CHECK_INTERVAL: u32 = 20;

/// How many ticks a view may go unstamped before the sweep evicts it (3 s at a 50 ms base
/// tick). Tier period and publish rate do not enter into it: a view is re-stamped on every tick
/// its subject is collected, ahead of the tier gate, so only a subject that actually left the
/// interest set goes stale.
pub const VIEW_STALE_TICKS: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpiredPeer {
    pub peer: u32,
    pub reason: ExpiredReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiredReason {
    AuthTimeout,

    DisconnectCleanTimeout,
}

pub struct PeerSimulation {
    observer_views: HashMap<u32, HashMap<u32, PeerToPeerView>>,
    tier_divisors: Vec<u32>,
    self_mirror_enabled: bool,
    self_mirror_tier: PeerViewSimulationTier,
    resync_with_delta: bool,
    seq_encoding: SeqEncoding,
    pub base_tick_ms: u32,

    pending_auth_clean_timeout_ms: u32,

    disconnection_clean_timeout_ms: u32,

    pub outbox: Vec<OutgoingMessage>,

    pub expired: Vec<ExpiredPeer>,
    collector: InterestCollector,

    observer_features: u32,
    delta_batch_buffer: Vec<BatchSubject>,
    delta_batch_legacy: Vec<PlayerStateDeltaTier0>,

    tick_scan_cache: HashMap<(u32, u32), Arc<IntermediateScan>>,
    tick_delta_cache: HashMap<(u32, u32, u8, bool), Arc<CachedDelta>>,
    /// The scene files each observer has been sent the key of.
    scene_content_told: HashMap<u32, ContentTold>,
    /// The time of the tick being simulated.
    now_ms: u32,
}

pub const DEFAULT_PENDING_AUTH_CLEAN_TIMEOUT_MS: u32 = 30_000;
pub const DEFAULT_DISCONNECTION_CLEAN_TIMEOUT_MS: u32 = 5_000;

impl PeerSimulation {
    pub fn new(simulation_steps: &[u32], resync_with_delta: bool) -> Self {
        let base_tick_ms = simulation_steps[0];
        let tier_divisors = simulation_steps.iter().map(|s| s / base_tick_ms).collect();

        Self {
            observer_views: HashMap::new(),
            tier_divisors,
            self_mirror_enabled: false,
            self_mirror_tier: PeerViewSimulationTier::TIER_0,
            resync_with_delta,
            seq_encoding: SeqEncoding::Absolute,
            base_tick_ms,
            pending_auth_clean_timeout_ms: DEFAULT_PENDING_AUTH_CLEAN_TIMEOUT_MS,
            disconnection_clean_timeout_ms: DEFAULT_DISCONNECTION_CLEAN_TIMEOUT_MS,
            outbox: Vec::new(),
            expired: Vec::new(),
            collector: InterestCollector::default(),
            observer_features: 0,
            delta_batch_buffer: Vec::new(),
            delta_batch_legacy: Vec::new(),
            tick_scan_cache: HashMap::new(),
            tick_delta_cache: HashMap::new(),
            scene_content_told: HashMap::new(),
            now_ms: 0,
        }
    }

    pub fn set_seq_encoding(&mut self, mode: SeqEncoding) {
        self.seq_encoding = mode;
    }

    fn send(&mut self, target: u32, message: ServerMessage, mode: PacketMode) {
        self.outbox.push(OutgoingMessage {
            target,
            message,
            mode,
        });
    }

    pub fn simulate_tick(
        &mut self,
        peers: &mut HashMap<u32, PeerState>,
        boards: TickBoards<'_>,
        grids: &RealmSpatialGrids,
        aoi: &SpatialAreaOfInterest,
        tick_counter: u32,
        now_ms: u32,
    ) {
        self.now_ms = now_ms;
        self.expired.clear();
        self.tick_scan_cache.clear();
        self.tick_delta_cache.clear();

        let observer_ids: Vec<u32> = peers.keys().copied().collect();

        for observer_id in observer_ids {
            let peer = &peers[&observer_id];
            let connection_state = peer.connection_state;

            if connection_state == PeerConnectionState::PendingAuth {
                if now_ms.wrapping_sub(peer.connection_time) >= self.pending_auth_clean_timeout_ms {
                    self.expired.push(ExpiredPeer {
                        peer: observer_id,
                        reason: ExpiredReason::AuthTimeout,
                    });
                }
                continue;
            }

            if connection_state == PeerConnectionState::Disconnecting {
                if now_ms.wrapping_sub(peer.disconnection_time)
                    >= self.disconnection_clean_timeout_ms
                {
                    self.expired.push(ExpiredPeer {
                        peer: observer_id,
                        reason: ExpiredReason::DisconnectCleanTimeout,
                    });
                }
                continue;
            }

            if connection_state != PeerConnectionState::Authenticated {
                continue;
            }

            let listener = peers
                .get(&observer_id)
                .and_then(|s| s.scene_listener.clone());
            let observer_snapshot = if listener.is_some() {
                None
            } else {
                match boards.board.try_read(observer_id).cloned() {
                    Some(s) => Some(s),
                    None => continue,
                }
            };

            self.observer_features = peers.get(&observer_id).map(|s| s.features).unwrap_or(0);
            self.delta_batch_buffer.clear();
            self.delta_batch_legacy.clear();

            let mut resync = peers
                .get_mut(&observer_id)
                .and_then(|s| s.resync_requests.take());

            if let Some(state) = peers.get_mut(&observer_id)
                && std::mem::take(&mut state.observer_views_invalidated)
                && let Some(views) = self.observer_views.remove(&observer_id)
            {
                for subject_id in views.keys().copied() {
                    self.send(
                        observer_id,
                        ServerMessage {
                            message: Some(server_message::Message::PlayerLeft(PlayerLeft {
                                subject_id,
                            })),
                        },
                        PacketMode::Reliable,
                    );
                }
            }
            self.observer_views.entry(observer_id).or_default();

            self.collector.clear();

            let mut collector = std::mem::take(&mut self.collector);
            let positional_only = if let Some(listener) = &listener {
                listener.get_visible_subjects(boards.board, grids, observer_id, &mut collector);
                true
            } else {
                let snap = observer_snapshot
                    .as_ref()
                    .expect("an observer without a listener has a snapshot");
                aoi.get_visible_subjects(
                    boards.board,
                    grids,
                    observer_id,
                    snap.realm.as_deref(),
                    snap.global_position,
                    &mut collector,
                );
                if self.self_mirror_enabled && snap.realm.is_some() {
                    collector.add(observer_id, self.self_mirror_tier);
                }
                false
            };

            self.process_visible_subjects(
                observer_id,
                boards,
                &collector,
                resync.as_mut(),
                tick_counter,
                positional_only,
            );

            if positional_only {
                crate::pulse::metrics::scene_listener_visible_subjects(collector.count());
            }
            self.collector = collector;

            self.flush_delta_batch(observer_id, now_ms);

            if let Some(state) = peers.get_mut(&observer_id) {
                state.resync_requests = None;
            }
            let _ = &mut resync;

            if tick_counter.is_multiple_of(SWEEP_CHECK_INTERVAL) {
                self.sweep_stale_views(observer_id, tick_counter);
            }
        }
    }

    fn process_visible_subjects(
        &mut self,
        observer_id: u32,
        boards: TickBoards<'_>,
        collector: &InterestCollector,
        mut resync: Option<&mut HashMap<u32, u32>>,
        tick_counter: u32,
        positional_only: bool,
    ) {
        let (board, identity, profiles) = (boards.board, boards.identity, boards.profiles);
        for &entry in &collector.entries {
            let is_self_mirror = entry.subject == observer_id;
            if is_self_mirror && !self.self_mirror_enabled {
                continue;
            }

            // Resolve the active snapshot before retiring identity or applying tier pacing.
            // TickBoards are borrowed for the entire synchronous tick, so registration and
            // snapshot ownership cannot change between these sends.
            let Some(latest) = board.try_read(entry.subject).cloned() else {
                continue;
            };

            let has_view = self
                .observer_views
                .get(&observer_id)
                .map(|m| m.contains_key(&entry.subject))
                .unwrap_or(false);
            let mut is_new = !has_view;

            if !is_new
                && self.detect_and_handle_aliasing(
                    observer_id,
                    entry.subject,
                    is_self_mirror,
                    identity,
                )
            {
                is_new = true;
            }

            if !is_new
                && self.observer_views[&observer_id][&entry.subject]
                    .last_sent_snapshot
                    .realm
                    != latest.realm
            {
                self.send(
                    observer_id,
                    ServerMessage {
                        message: Some(server_message::Message::PlayerLeft(PlayerLeft {
                            subject_id: entry.subject,
                        })),
                    },
                    PacketMode::Reliable,
                );
                if let Some(views) = self.observer_views.get_mut(&observer_id) {
                    views.remove(&entry.subject);
                }
                is_new = true;
                if let Some(requests) = resync.as_deref_mut() {
                    requests.remove(&entry.subject);
                }
            }

            if !is_new
                && let Some(v) = self
                    .observer_views
                    .get_mut(&observer_id)
                    .and_then(|m| m.get_mut(&entry.subject))
            {
                v.last_seen_tick = tick_counter;
            }

            let has_resync = !is_new
                && resync
                    .as_deref()
                    .map(|r| r.contains_key(&entry.subject))
                    .unwrap_or(false);
            let tier_index = entry.tier.value() as usize;
            if !has_resync
                && tier_index < self.tier_divisors.len()
                && !tick_counter.is_multiple_of(self.tier_divisors[tier_index])
            {
                continue;
            }

            if is_new {
                let view = self.handle_new_subject(
                    observer_id,
                    entry,
                    &latest,
                    is_self_mirror,
                    boards,
                    resync.as_deref_mut(),
                );
                let mut view = view;
                view.last_seen_tick = tick_counter;
                self.observer_views
                    .entry(observer_id)
                    .or_default()
                    .insert(entry.subject, view);
                continue;
            }

            if !positional_only {
                self.try_announce_profile(observer_id, entry.subject, profiles);
            }

            let mut view = self.observer_views[&observer_id][&entry.subject].clone();
            let last_sent_state = self.process_existing_subject(
                observer_id,
                entry,
                &mut view,
                board,
                &latest,
                resync.as_deref_mut(),
            );
            view.last_sent_snapshot = last_sent_state;
            self.tell_owed_keys(observer_id, &mut view);
            view.last_seen_tick = tick_counter;
            self.observer_views
                .entry(observer_id)
                .or_default()
                .insert(entry.subject, view);
        }
    }

    fn detect_and_handle_aliasing(
        &mut self,
        observer_id: u32,
        subject_id: u32,
        is_self_mirror: bool,
        identity: &IdentityBoard,
    ) -> bool {
        let current_wallet: Option<&str> = if is_self_mirror {
            Some(SELF_MIRROR_WALLET_ID)
        } else {
            identity.wallet_by_peer(subject_id)
        };

        let last_sent = self
            .observer_views
            .get(&observer_id)
            .and_then(|m| m.get(&subject_id))
            .and_then(|v| v.last_sent_wallet_id.as_deref());

        let same = match (last_sent, current_wallet) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }

        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::PlayerLeft(PlayerLeft {
                    subject_id,
                })),
            },
            PacketMode::Reliable,
        );
        if let Some(m) = self.observer_views.get_mut(&observer_id) {
            m.remove(&subject_id);
        }
        true
    }

    fn handle_new_subject(
        &mut self,
        observer_id: u32,
        entry: InterestEntry,
        latest: &PeerSnapshot,
        is_self_mirror: bool,
        boards: TickBoards<'_>,
        resync: Option<&mut HashMap<u32, u32>>,
    ) -> PeerToPeerView {
        let (subject_id, tier) = (entry.subject, entry.tier);
        if let Some(r) = resync {
            r.remove(&subject_id);
        }

        let profile_version = boards.profiles.get(subject_id);
        let user_id = if is_self_mirror {
            SELF_MIRROR_WALLET_ID.to_string()
        } else {
            boards
                .identity
                .wallet_by_peer(subject_id)
                .unwrap_or("")
                .to_string()
        };

        let mut content_keys = ContentKeys::default();
        self.tell_clip(observer_id, &mut content_keys, latest);
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::PlayerJoined(PlayerJoined {
                    user_id: user_id.clone(),
                    profile_version,
                    state: Some(create_full_state(
                        subject_id,
                        latest,
                        self.sends_scene_animation(),
                    )),
                    realm: latest.realm.as_deref().unwrap_or_default().to_string(),
                })),
            },
            PacketMode::Reliable,
        );

        let mut view = PeerToPeerView {
            onto: subject_id,
            last_sent_profile_version: profile_version,
            last_sent_teleport_seq: Some(latest.seq),
            last_sent_snapshot: latest.clone(),
            last_sent_wallet_id: Some(user_id),
            last_sent_emote: None,
            last_sent_seq: latest.seq,
            last_seen_tick: 0,
            last_sent_tier: tier,
            content_keys,
        };

        match latest.emote.clone().filter(|e| e.emote_id.is_some()) {
            Some(active) => {
                self.send_emote_started(observer_id, &mut view, subject_id, latest, &active);
                view.last_sent_emote = Some(active);
            }
            _ => {
                view.last_sent_seq = latest.seq;
            }
        }

        view
    }

    fn process_existing_subject(
        &mut self,
        observer_id: u32,
        entry: InterestEntry,
        view: &mut PeerToPeerView,
        board: &SnapshotBoard,
        latest: &PeerSnapshot,
        mut resync: Option<&mut HashMap<u32, u32>>,
    ) -> PeerSnapshot {
        let mut last_sent_state = view.last_sent_snapshot.clone();
        let mut discrete_event_sent = false;
        let promoted = entry.tier.value() < view.last_sent_tier.value();
        view.last_sent_tier = entry.tier;

        let from_seq = view.last_sent_snapshot.seq;
        let scan = self
            .tick_scan_cache
            .entry((entry.subject, from_seq))
            .or_insert_with(|| {
                Arc::new(scan_intermediate_events(
                    board,
                    entry.subject,
                    from_seq,
                    latest,
                ))
            })
            .clone();
        debug_assert_eq!(
            scan.target_seq, latest.seq,
            "cached scan built for a different subject snapshot"
        );

        if let Some(tp) = &scan.last_teleport
            && view.last_sent_teleport_seq.unwrap_or(0) < tp.last_teleport_seq
        {
            let tp = resolve_event_pose(tp, latest);
            self.send_teleport(observer_id, view, entry.subject, tp);
            if let Some(r) = resync.as_deref_mut() {
                r.remove(&entry.subject);
            }
            view.last_sent_teleport_seq = Some(tp.last_teleport_seq);
            last_sent_state = tp.clone();
            discrete_event_sent = true;
        }

        let effective_start = scan
            .last_emote_start
            .as_ref()
            .filter(|start| start.seq > scan.last_emote_stop.as_ref().map(|s| s.seq).unwrap_or(0));

        if let Some(es) = effective_start
            && let Some(emote) = es.emote.clone().filter(|e| e.emote_id.is_some())
        {
            let dup = view
                .last_sent_emote
                .as_ref()
                .map(|l| l.emote_id == emote.emote_id && l.start_seq == emote.start_seq)
                .unwrap_or(false);
            if !dup {
                let es = resolve_event_pose(es, latest);
                self.send_emote_started(observer_id, view, entry.subject, es, &emote);
                if let Some(r) = resync.as_deref_mut() {
                    r.remove(&entry.subject);
                }
                view.last_sent_emote = Some(emote);
                if es.seq > last_sent_state.seq {
                    last_sent_state = es.clone();
                }
                discrete_event_sent = true;
            }
        }

        if effective_start.is_none() {
            self.try_sync_emote_stop(
                observer_id,
                entry.subject,
                view,
                &mut last_sent_state,
                scan.last_emote_stop.as_ref(),
                latest,
            );
        }

        if !discrete_event_sent {
            last_sent_state = self.handle_resync_or_delta(
                observer_id,
                SubjectUpdate {
                    entry,
                    latest,
                    promoted,
                },
                view,
                last_sent_state,
                board,
                resync,
            );
        }

        last_sent_state
    }

    fn try_sync_emote_stop(
        &mut self,
        observer_id: u32,
        subject_id: u32,
        view: &mut PeerToPeerView,
        last_sent_state: &mut PeerSnapshot,
        stop_snapshot: Option<&PeerSnapshot>,
        latest: &PeerSnapshot,
    ) {
        if view
            .last_sent_emote
            .as_ref()
            .map(|e| e.emote_id.is_none())
            .unwrap_or(true)
        {
            return;
        }
        if let Some(stop) = stop_snapshot {
            if let Some(reason) = stop.emote.as_ref().and_then(|e| e.stop_reason) {
                let stop = resolve_event_pose(stop, latest);
                self.send_emote_stopped(observer_id, view, subject_id, stop, reason);
                view.last_sent_emote = None;
                if stop.seq > last_sent_state.seq {
                    *last_sent_state = stop.clone();
                }
            }
        } else if !latest.is_emoting() {
            // The transient stop marker may have been evicted. The idle ledger proves
            // completion, but cannot recover its reason; match the cancelled fallback.
            let reason = latest
                .emote
                .as_ref()
                .and_then(|e| e.stop_reason)
                .unwrap_or(EmoteStopReason::Cancelled);
            self.send_emote_stopped(observer_id, view, subject_id, latest, reason);
            view.last_sent_emote = None;
            if latest.seq > last_sent_state.seq {
                *last_sent_state = latest.clone();
            }
        }
    }

    fn handle_resync_or_delta(
        &mut self,
        observer_id: u32,
        update: SubjectUpdate<'_>,
        view: &mut PeerToPeerView,
        last_sent_state: PeerSnapshot,
        board: &SnapshotBoard,
        resync: Option<&mut HashMap<u32, u32>>,
    ) -> PeerSnapshot {
        let (entry, latest, promoted) = (update.entry, update.latest, update.promoted);
        let last_known = resync.and_then(|r| r.remove(&entry.subject));

        let Some(last_known_seq) = last_known else {
            if promoted {
                self.send_full_state(observer_id, view, entry.subject, latest);
                return latest.clone();
            }
            self.send_delta(
                observer_id,
                view,
                entry,
                DeltaSpan {
                    board,
                    baseline: &last_sent_state,
                    target: latest,
                },
                PacketMode::UnreliableSequenced,
            );
            return latest.clone();
        };

        let known = if self.resync_with_delta && !promoted {
            board.try_read_seq(entry.subject, last_known_seq).cloned()
        } else {
            None
        };

        match known {
            Some(known_snapshot) if known_snapshot.seq != latest.seq => {
                self.send_delta(
                    observer_id,
                    view,
                    entry,
                    DeltaSpan {
                        board,
                        baseline: &known_snapshot,
                        target: latest,
                    },
                    PacketMode::Reliable,
                );
                crate::pulse::metrics::resync_seq_gap(
                    crate::pulse::metrics::RESYNC_OUTCOME_DELTA,
                    latest.seq,
                    last_known_seq,
                );
            }
            _ => {
                self.send_full_state(observer_id, view, entry.subject, latest);
                crate::pulse::metrics::resync_seq_gap(
                    crate::pulse::metrics::RESYNC_OUTCOME_FULL,
                    latest.seq,
                    last_known_seq,
                );
            }
        }

        latest.clone()
    }

    /// Whether the observer being simulated reads the scene-driven animation.
    fn sends_scene_animation(&self) -> bool {
        self.observer_features & crate::pulse::server::FEATURE_SCENE_ANIMATION != 0
    }

    /// Send the observer the key of a scene file, unless it has been sent it or does not read
    /// the animation. A key past the subject's budget (`keys`) is not sent, nor counted as told:
    /// the observer holds the change that names it until the key goes out on a later sweep
    /// ([`Self::tell_owed_keys`]).
    fn tell_scene_content(
        &mut self,
        observer_id: u32,
        keys: &mut ContentKeys,
        content: &Arc<SceneContent>,
    ) {
        if !self.sends_scene_animation() {
            return;
        }
        let told = self.scene_content_told.entry(observer_id).or_default();
        if told.holds(content) {
            return;
        }
        if !keys
            .budget
            .try_take(SCENE_CONTENT_RATE_PER_SEC, SCENE_CONTENT_BURST, self.now_ms)
        {
            keys.owed = true;
            return;
        }
        told.tell(content);
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::SceneContentKey(SceneContentKey {
                    id: content.id,
                    scene_hash: content.scene_hash.to_string(),
                    content_hash: content.content_hash.to_string(),
                })),
            },
            PacketMode::Reliable,
        );
    }

    /// Send the observer the key of the clip a full state of `snapshot` names.
    fn tell_clip(&mut self, observer_id: u32, keys: &mut ContentKeys, snapshot: &PeerSnapshot) {
        if let Some(clip) = &snapshot.scene_animation.clip {
            self.tell_scene_content(observer_id, keys, &clip.content);
        }
    }

    /// Send the observer the keys a budget held back: those of the files the state last sent to
    /// it names, its clip and its latest sounds. The newest change it was sent names no other, and
    /// once it can play it supersedes the changes before it that still wait.
    fn tell_owed_keys(&mut self, observer_id: u32, view: &mut PeerToPeerView) {
        if !std::mem::take(&mut view.content_keys.owed) {
            return;
        }
        for content in animation_content(&view.last_sent_snapshot.scene_animation) {
            self.tell_scene_content(observer_id, &mut view.content_keys, content);
        }
    }

    fn send_full_state(
        &mut self,
        observer_id: u32,
        view: &mut PeerToPeerView,
        subject_id: u32,
        snapshot: &PeerSnapshot,
    ) {
        self.tell_clip(observer_id, &mut view.content_keys, snapshot);
        view.last_sent_seq = snapshot.seq;
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::PlayerStateFull(create_full_state(
                    subject_id,
                    snapshot,
                    self.sends_scene_animation(),
                ))),
            },
            PacketMode::Reliable,
        );
    }

    fn send_teleport(
        &mut self,
        observer_id: u32,
        view: &mut PeerToPeerView,
        subject_id: u32,
        snapshot: &PeerSnapshot,
    ) {
        self.tell_clip(observer_id, &mut view.content_keys, snapshot);
        view.last_sent_seq = snapshot.seq;
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::Teleported(TeleportPerformed {
                    subject_id,
                    sequence: snapshot.seq,
                    server_tick: snapshot.server_tick,
                    state: Some(create_player_state(snapshot, self.sends_scene_animation())),
                    realm: snapshot.realm.as_deref().unwrap_or_default().to_string(),
                })),
            },
            PacketMode::Reliable,
        );
    }

    fn send_emote_started(
        &mut self,
        observer_id: u32,
        view: &mut PeerToPeerView,
        subject_id: u32,
        snapshot: &PeerSnapshot,
        emote: &EmoteState,
    ) {
        self.tell_clip(observer_id, &mut view.content_keys, snapshot);
        view.last_sent_seq = snapshot.seq;
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::EmoteStarted(EmoteStarted {
                    subject_id,
                    sequence: snapshot.seq,
                    server_tick: emote.start_tick,
                    emote_id: emote.emote_id.as_deref().unwrap_or_default().to_string(),
                    player_state: Some(create_player_state(snapshot, self.sends_scene_animation())),
                    mask: emote.mask,
                })),
            },
            PacketMode::Reliable,
        );
    }

    fn send_emote_stopped(
        &mut self,
        observer_id: u32,
        view: &mut PeerToPeerView,
        subject_id: u32,
        snapshot: &PeerSnapshot,
        reason: EmoteStopReason,
    ) {
        self.tell_clip(observer_id, &mut view.content_keys, snapshot);
        view.last_sent_seq = snapshot.seq;
        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::EmoteStopped(EmoteStopped {
                    subject_id,
                    server_tick: snapshot.server_tick,
                    reason: reason as i32,
                    sequence: snapshot.seq,
                    player_state: Some(create_player_state(snapshot, self.sends_scene_animation())),
                })),
            },
            PacketMode::Reliable,
        );
    }

    fn send_delta(
        &mut self,
        observer_id: u32,
        view: &mut PeerToPeerView,
        entry: InterestEntry,
        span: DeltaSpan<'_>,
        mode: PacketMode,
    ) {
        let DeltaSpan {
            board,
            baseline,
            target,
        } = span;
        let (subject_id, tier) = (entry.subject, entry.tier);
        if baseline.seq == target.seq {
            return;
        }
        let animation = self.sends_scene_animation();
        let delta = self
            .tick_delta_cache
            .entry((subject_id, baseline.seq, tier.value(), animation))
            .or_insert_with(|| {
                let mut delta = create_delta_message(subject_id, baseline, target, tier);
                let (changes, content) = if animation {
                    scene_animation_changes(board, subject_id, baseline, target)
                } else {
                    Default::default()
                };
                delta.scene_animation_changes = changes;
                Arc::new(CachedDelta { delta, content })
            })
            .clone();
        for content in &delta.content {
            self.tell_scene_content(observer_id, &mut view.content_keys, content);
        }
        let delta = &delta.delta;
        debug_assert_eq!(
            delta.new_seq, target.seq,
            "cached delta built for a different target snapshot"
        );
        view.last_sent_seq = target.seq;

        // A batch has no place for the animation changes.
        if mode == PacketMode::UnreliableSequenced
            && delta.scene_animation_changes.is_empty()
            && (self.observer_features
                & (crate::pulse::server::FEATURE_DELTA_BATCH
                    | crate::pulse::server::FEATURE_DELTA_BATCH_BASELINE
                    | crate::pulse::server::FEATURE_DELTA_BATCH_DICTIONARY))
                != 0
        {
            let subject = BatchSubject::from_delta(delta, target.animation_flags.cast_unsigned());
            if subject.is_representable() {
                self.delta_batch_buffer.push(subject);
                self.delta_batch_legacy.push((*delta).clone());
                return;
            }
        }

        self.send(
            observer_id,
            ServerMessage {
                message: Some(server_message::Message::PlayerStateDelta((*delta).clone())),
            },
            mode,
        );
    }

    fn flush_delta_batch(&mut self, observer_id: u32, server_tick: u32) {
        if self.delta_batch_buffer.is_empty() {
            return;
        }
        let dictionary =
            self.observer_features & crate::pulse::server::FEATURE_DELTA_BATCH_DICTIONARY != 0;
        let baseline = dictionary
            || self.observer_features & crate::pulse::server::FEATURE_DELTA_BATCH_BASELINE != 0;
        let sample_tick = baseline
            && self.observer_features & crate::pulse::server::FEATURE_DELTA_BATCH_SAMPLE_TICK != 0;
        let batches = if dictionary {
            crate::pulse::batch::encode_dictionary_batches_with(
                server_tick,
                &self.delta_batch_buffer,
                crate::pulse::batch::MAX_BATCH_BYTES,
                sample_tick,
            )
        } else {
            crate::pulse::batch::encode_batches_with(
                server_tick,
                &self.delta_batch_buffer,
                crate::pulse::batch::MAX_BATCH_BYTES,
                if baseline {
                    SeqEncoding::AbsoluteBaseline
                } else {
                    self.seq_encoding
                },
                sample_tick,
            )
        };
        let mut offset = 0;
        for b in batches {
            let count = b.subject_count as usize;
            let payload = PlayerStateDeltaBatch {
                server_tick: b.server_tick,
                subject_count: b.subject_count,
                payload: b.payload,
            };
            let message = ServerMessage {
                message: Some(if baseline {
                    server_message::Message::PlayerStateDeltaBatchBaseline(payload)
                } else {
                    server_message::Message::PlayerStateDeltaBatch(payload)
                }),
            };
            let legacy_bytes = self.delta_batch_legacy[offset..offset + count]
                .iter()
                .map(|delta| {
                    ServerMessage {
                        message: Some(server_message::Message::PlayerStateDelta(delta.clone())),
                    }
                    .encoded_len()
                })
                .sum::<usize>();
            if baseline && legacy_bytes <= message.encoded_len() {
                for index in offset..offset + count {
                    self.send(
                        observer_id,
                        ServerMessage {
                            message: Some(server_message::Message::PlayerStateDelta(
                                self.delta_batch_legacy[index].clone(),
                            )),
                        },
                        PacketMode::UnreliableSequenced,
                    );
                }
            } else {
                self.send(observer_id, message, PacketMode::UnreliableSequenced);
            }
            offset += count;
        }
        self.delta_batch_buffer.clear();
        self.delta_batch_legacy.clear();
    }

    fn try_announce_profile(&mut self, observer_id: u32, subject_id: u32, profiles: &ProfileBoard) {
        let current = profiles.get(subject_id);
        let last = self
            .observer_views
            .get(&observer_id)
            .and_then(|m| m.get(&subject_id))
            .map(|v| v.last_sent_profile_version);
        if last != Some(current) {
            self.send(
                observer_id,
                ServerMessage {
                    message: Some(server_message::Message::PlayerProfileVersionAnnounced(
                        PlayerProfileVersionsAnnounced {
                            subject_id,
                            version: current,
                        },
                    )),
                },
                PacketMode::Reliable,
            );
            if let Some(v) = self
                .observer_views
                .get_mut(&observer_id)
                .and_then(|m| m.get_mut(&subject_id))
            {
                v.last_sent_profile_version = current;
            }
        }
    }

    /// Forget the departing observer's view and return everyone who retained it as a subject.
    pub fn cleanup_observer_views(&mut self, peer_id: u32) -> Vec<u32> {
        self.observer_views.remove(&peer_id);
        self.scene_content_told.remove(&peer_id);
        self.observer_views
            .iter_mut()
            .filter_map(|(&observer, views)| views.remove(&peer_id).map(|_| observer))
            .collect()
    }

    /// Clear the avatar from both directions while its authenticated connection stays up.
    pub(crate) fn retire_avatar_views(&mut self, peer_id: u32, outbox: &mut Vec<OutgoingMessage>) {
        let mut departures = self
            .observer_views
            .remove(&peer_id)
            .into_iter()
            .flat_map(|views| views.into_keys().map(move |subject| (peer_id, subject)))
            .collect::<Vec<_>>();
        departures.extend(
            self.cleanup_observer_views(peer_id)
                .into_iter()
                .map(|observer| (observer, peer_id)),
        );
        outbox.extend(
            departures
                .into_iter()
                .map(|(target, subject_id)| OutgoingMessage {
                    target,
                    message: ServerMessage {
                        message: Some(server_message::Message::PlayerLeft(PlayerLeft {
                            subject_id,
                        })),
                    },
                    mode: PacketMode::Reliable,
                }),
        );
    }

    fn sweep_stale_views(&mut self, observer_id: u32, tick_counter: u32) {
        let stale: Vec<u32> = self
            .observer_views
            .get(&observer_id)
            .map(|views| {
                views
                    .iter()
                    .filter(|(_, v)| tick_counter.wrapping_sub(v.last_seen_tick) > VIEW_STALE_TICKS)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();

        for id in stale {
            self.send(
                observer_id,
                ServerMessage {
                    message: Some(server_message::Message::PlayerLeft(PlayerLeft {
                        subject_id: id,
                    })),
                },
                PacketMode::Reliable,
            );
            if let Some(m) = self.observer_views.get_mut(&observer_id) {
                m.remove(&id);
            }
        }
    }
}

fn resolve_event_pose<'a>(event: &'a PeerSnapshot, latest: &'a PeerSnapshot) -> &'a PeerSnapshot {
    if event.realm != latest.realm {
        latest
    } else {
        event
    }
}

struct SubjectUpdate<'a> {
    entry: InterestEntry,
    latest: &'a PeerSnapshot,
    promoted: bool,
}

struct IntermediateScan {
    last_emote_start: Option<PeerSnapshot>,
    last_emote_stop: Option<PeerSnapshot>,
    last_teleport: Option<PeerSnapshot>,
    /// Guards the tick cache against returning a scan built for a different `latest`.
    target_seq: u32,
}

#[cfg(test)]
thread_local! {
    pub static SCAN_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub static ENCODE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn scan_intermediate_events(
    board: &SnapshotBoard,
    subject_id: u32,
    from_seq: u32,
    latest: &PeerSnapshot,
) -> IntermediateScan {
    #[cfg(test)]
    SCAN_CALLS.with(|c| c.set(c.get() + 1));
    let mut last_emote_start = None;
    let mut last_emote_stop = None;
    let mut last_teleport = None;
    let mut earliest_carry: Option<PeerSnapshot> = None;

    let mut seq = from_seq.wrapping_add(1);
    while seq <= latest.seq {
        if let Some(snapshot) = board.try_read_seq(subject_id, seq) {
            if let Some(e) = &snapshot.emote
                && e.emote_id.is_some()
            {
                if snapshot.seq == e.start_seq {
                    last_emote_start = Some(snapshot.clone());
                    earliest_carry = None;
                } else if earliest_carry.is_none() {
                    earliest_carry = Some(snapshot.clone());
                }
            }
            if snapshot
                .emote
                .as_ref()
                .map(|e| e.stop_reason.is_some())
                .unwrap_or(false)
            {
                last_emote_stop = Some(snapshot.clone());
            }
            if snapshot.is_teleport {
                last_teleport = Some(snapshot.clone());
            }
        }
        seq += 1;
    }

    if last_emote_start.is_none() {
        if let Some(carry) = earliest_carry {
            last_emote_start = Some(carry);
        } else if latest
            .emote
            .as_ref()
            .map(|e| e.emote_id.is_some() && e.stop_reason.is_none())
            .unwrap_or(false)
        {
            last_emote_start = Some(latest.clone());
        }
    }

    if last_teleport.is_none() && latest.last_teleport_seq > from_seq {
        last_teleport = Some(latest.clone());
    }

    IntermediateScan {
        last_emote_start,
        last_emote_stop,
        last_teleport,
        target_seq: latest.seq,
    }
}

#[cfg(test)]
mod tests;
