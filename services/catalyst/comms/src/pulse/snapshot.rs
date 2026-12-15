use std::collections::HashMap;
use std::sync::Arc;

use crate::protocol::pulse::decentraland::common::Vector3;
use crate::protocol::pulse::decentraland::pulse::{
    EmoteStopReason, GlideState, PlayerAnimationFlags, PlayerState, SceneAnimation, TeleportRequest,
};
use crate::pulse::interest::ParcelEncoder;
use crate::pulse::messages::spec;
use crate::pulse::realm_grids::RealmSpatialGrids;

pub const NO_SEQ: u32 = u32::MAX;

#[derive(Debug, Clone, PartialEq)]
pub struct EmoteState {
    pub emote_id: Option<Arc<str>>,
    pub start_seq: u32,
    pub start_tick: u32,
    pub duration_ms: Option<u32>,
    pub mask: Option<i32>,

    pub stop_reason: Option<EmoteStopReason>,
}

/// A file of a scene, a clip or a sound, with the id the server names it by to observers
/// (`SceneContentKey` in `pulse_server.proto`).
#[derive(Debug, PartialEq, Eq)]
pub struct SceneContent {
    pub id: u32,
    pub scene_hash: Arc<str>,
    pub content_hash: Arc<str>,
}

/// The id of every scene file some peer's connection or snapshot still names. A file is held for
/// as long as something names it, and an id is never given to another file.
#[derive(Debug, Default)]
pub struct SceneContentTable {
    by_file: HashMap<(Arc<str>, Arc<str>), std::sync::Weak<SceneContent>>,
    last_id: u32,
    /// The size past which the files nothing names any more are dropped.
    prune_at: usize,
}

impl SceneContentTable {
    pub fn intern(&mut self, scene_hash: &str, content_hash: &str) -> Arc<SceneContent> {
        let file: (Arc<str>, Arc<str>) = (Arc::from(scene_hash), Arc::from(content_hash));
        if let Some(held) = self.by_file.get(&file).and_then(std::sync::Weak::upgrade) {
            return held;
        }
        if self.by_file.len() >= self.prune_at {
            self.by_file.retain(|_, held| held.strong_count() > 0);
            self.prune_at = (self.by_file.len() * 2).max(1024);
        }
        // 0 is "no clip" on the wire.
        self.last_id = self.last_id.wrapping_add(1).max(1);
        let content = Arc::new(SceneContent {
            id: self.last_id,
            scene_hash: file.0.clone(),
            content_hash: file.1.clone(),
        });
        self.by_file.insert(file, Arc::downgrade(&content));
        content
    }
}

/// The scene files one connection registered (`SceneContentRegistration` in
/// `pulse_client.proto`), by the index its inputs name them with: the latest
/// [`Self::CAPACITY`] indices, in rising order.
#[derive(Debug, Clone, Default)]
pub struct SceneContentRegistry {
    entries: std::collections::VecDeque<(u32, Arc<SceneContent>)>,
    /// The animation of an input that names a file by an index the connection has not registered
    /// yet.
    awaited: Option<AwaitedClip>,
}

/// When and where a subject made an animation change that the server took in only later, once the
/// files it names were registered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChangeMoment {
    pub server_tick: u32,
    pub parcel: i32,
    pub position_x: u32,
    pub position_y: u32,
    pub position_z: u32,
    pub velocity_x: u32,
    pub velocity_y: u32,
    pub velocity_z: u32,
    pub rotation_y: u32,
}

impl ChangeMoment {
    /// A snapshot's own tick and pose.
    pub fn of_snapshot(snapshot: &PeerSnapshot) -> Self {
        Self {
            server_tick: snapshot.server_tick,
            parcel: snapshot.parcel,
            position_x: snapshot.position_x,
            position_y: snapshot.position_y,
            position_z: snapshot.position_z,
            velocity_x: snapshot.velocity_x,
            velocity_y: snapshot.velocity_y,
            velocity_z: snapshot.velocity_z,
            rotation_y: snapshot.rotation_y,
        }
    }

    /// An input that arrived at `server_tick`.
    pub fn of(server_tick: u32, state: &PlayerState) -> Self {
        Self {
            server_tick,
            parcel: state.parcel_index,
            position_x: state.position_x,
            position_y: state.position_y,
            position_z: state.position_z,
            velocity_x: state.velocity_x,
            velocity_y: state.velocity_y,
            velocity_z: state.velocity_z,
            rotation_y: state.rotation_y,
        }
    }
}

/// The animation of an input that named a file, its clip or a sound, by an index its connection
/// had not registered: what the input asked to play, and when and where.
#[derive(Debug, Clone)]
struct AwaitedClip {
    /// The highest of those indices: registrations come in rising order, so its registration is
    /// the last the input waits for.
    index: u32,
    animation: SceneAnimation,
    moment: ChangeMoment,
}

impl SceneContentRegistry {
    pub const CAPACITY: u32 = 256;

    /// Whether a registration may still bring `index`: it is above every index registered. The
    /// registration goes reliably and the input that names it does not, so the input can come
    /// first.
    fn may_register(&self, index: u32) -> bool {
        index > self.entries.back().map_or(0, |(last, _)| *last)
    }

    /// The highest index `animation` names, as its clip or a sound, that a registration may still
    /// bring.
    fn awaited_index(&self, animation: &SceneAnimation) -> Option<u32> {
        let named = animation.clip.iter().chain(&animation.sounds).copied();
        named.filter(|index| self.may_register(*index)).max()
    }

    /// Take in the animation of an input that arrived at `moment`. One that names a file by an
    /// index a registration may still bring waits for the highest such index, with its seek and
    /// sounds. The wait lasts while the inputs name the same clip, as the ones after it do,
    /// without its seek and sounds. Any other input ends the wait: the sender plays something
    /// else by now.
    pub fn note_input(
        &mut self,
        animation: Option<&SceneAnimation>,
        moment: impl FnOnce() -> ChangeMoment,
    ) {
        let Some(animation) = animation else {
            self.awaited = None;
            return;
        };
        if self.waits_through(animation) {
            return;
        }
        self.awaited = self.awaited_index(animation).map(|index| AwaitedClip {
            index,
            animation: animation.clone(),
            moment: moment(),
        });
    }

    /// Whether an input that carries `animation` is one a wait lasts through: it names the clip
    /// of the input that waits. It changes nothing of the animation either, or the clip would
    /// play ahead of the sounds that input waits for, and they would follow at an earlier time.
    fn waits_through(&self, animation: &SceneAnimation) -> bool {
        self.awaited
            .as_ref()
            .is_some_and(|awaited| awaited.animation.clip == animation.clip)
    }

    /// End a wait: the subject teleported, and an input that waited was made at the place it
    /// left. The inputs after it name the clip from the new place, and wait from there.
    pub fn end_wait(&mut self) {
        self.awaited = None;
    }

    /// The animation that waited for `index`, now registered, with when and where its input
    /// asked for it.
    pub fn take_awaited(&mut self, index: u32) -> Option<(SceneAnimation, ChangeMoment)> {
        let awaited = self.awaited.take_if(|awaited| awaited.index == index)?;
        Some((awaited.animation, awaited.moment))
    }

    /// Hold `content` under `index`, retiring the indices [`Self::CAPACITY`] or more below it.
    /// `false` for an index that is 0 or not above every one registered before: an index names
    /// one file for the whole connection.
    pub fn register(&mut self, index: u32, content: Arc<SceneContent>) -> bool {
        if index == 0 || self.entries.back().is_some_and(|(last, _)| index <= *last) {
            return false;
        }
        self.entries.push_back((index, content));
        // a lower index can no longer be registered
        self.awaited.take_if(|awaited| awaited.index < index);
        while self
            .entries
            .front()
            .is_some_and(|(first, _)| index - first >= Self::CAPACITY)
        {
            self.entries.pop_front();
        }
        true
    }

    pub fn get(&self, index: u32) -> Option<&Arc<SceneContent>> {
        let at = self
            .entries
            .binary_search_by_key(&index, |(held, _)| *held)
            .ok()?;
        Some(&self.entries[at].1)
    }
}

/// The clip a scene plays on a subject, as the server holds it (`SceneAnimation` in
/// `pulse_shared.proto`). The numbers are the sender's wire codes, relayed as sent.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneClip {
    pub content: Arc<SceneContent>,
    pub speed: u32,
    pub transition_seconds: u32,
    pub flags: u32,
    pub tilt_pitch: u32,
    pub tilt_roll: u32,
}

/// A subject's scene-driven animation: the clip it plays, if any, and the latest seek and set of
/// sounds with how many of each the server has accepted. The counts outlive the clip, so an
/// observer can tell a new seek or sound from one it has already been sent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SceneAnimationState {
    pub clip: Option<SceneClip>,
    pub seek_count: u32,
    pub playback_time: f32,
    pub sound_count: u32,
    pub sounds: Vec<Arc<SceneContent>>,
}

impl SceneAnimationState {
    /// What the subject plays after an input that carries `input`: no clip when it carries none,
    /// the held clip's file when it names an index `registered` does not hold (none if no clip is
    /// held), and a seek or sounds only while a clip plays. An input that names a file, its clip
    /// or a sound, by an index a registration may still bring changes nothing of the animation: it
    /// is taken in when the last of those registrations arrives
    /// ([`SceneContentRegistry::take_awaited`]). Nor do the inputs after it that name the same
    /// clip. Returns `held` itself when nothing changes.
    pub fn after_input(
        held: &Arc<Self>,
        input: Option<&SceneAnimation>,
        registered: &SceneContentRegistry,
    ) -> Arc<Self> {
        if input.is_some_and(|input| {
            registered.awaited_index(input).is_some() || registered.waits_through(input)
        }) {
            return held.clone();
        }
        let clip = input.and_then(|input| {
            let content = input
                .clip
                .and_then(|index| registered.get(index))
                .or_else(|| held.clip.as_ref().map(|clip| &clip.content))?
                .clone();
            Some(SceneClip {
                content,
                speed: input
                    .speed
                    .unwrap_or_else(|| spec::SCENE_ANIMATION_SPEED.encode(1.0)),
                transition_seconds: input.transition_seconds.unwrap_or(0),
                flags: input.flags.unwrap_or(0),
                tilt_pitch: input
                    .tilt_pitch
                    .unwrap_or_else(|| spec::SCENE_ANIMATION_TILT.encode(0.0)),
                tilt_roll: input
                    .tilt_roll
                    .unwrap_or_else(|| spec::SCENE_ANIMATION_TILT.encode(0.0)),
            })
        });
        let mut next = Self {
            clip,
            ..(**held).clone()
        };
        if let (Some(input), Some(_)) = (input, &next.clip) {
            if let Some(time) = input.playback_time {
                next.seek_count = next.seek_count.wrapping_add(1);
                next.playback_time = time;
            }
            let sounds: Vec<_> = input
                .sounds
                .iter()
                .filter_map(|index| registered.get(*index).cloned())
                .collect();
            if !sounds.is_empty() {
                next.sound_count = next.sound_count.wrapping_add(1);
                next.sounds = sounds;
            }
        }
        if next == **held {
            held.clone()
        } else {
            Arc::new(next)
        }
    }
}

/// Canonical per-peer state. Quantized fields hold the client's raw wire codes,
/// relayed verbatim to observers; `global_position` is the decoded world
/// position derived at publish time for AOI queries.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PeerSnapshot {
    pub seq: u32,
    pub server_tick: u32,

    pub parcel: i32,
    pub position_x: u32,
    pub position_y: u32,
    pub position_z: u32,
    pub global_position: Vector3,
    pub velocity_x: u32,
    pub velocity_y: u32,
    pub velocity_z: u32,
    pub rotation_y: u32,

    pub jump_count: i32,
    pub movement_blend: u32,
    pub slide_blend: u32,
    pub head_yaw: Option<u32>,
    pub head_pitch: Option<u32>,
    pub point_at_x: Option<u32>,
    pub point_at_y: Option<u32>,
    pub point_at_z: Option<u32>,
    pub animation_flags: i32,
    pub glide_state: i32,

    pub is_teleport: bool,

    pub emote: Option<EmoteState>,

    pub scene_animation: Arc<SceneAnimationState>,
    /// When and where the subject made the animation change this snapshot brings, when that is
    /// not this snapshot's own tick and pose: the change waited for a registration.
    pub animation_moment: Option<ChangeMoment>,

    pub realm: Option<Arc<str>>,

    pub last_teleport_seq: u32,
}

impl PeerSnapshot {
    /// Exact wire-code comparison after validation. A teleport always needs its first input.
    pub fn matches_player_state(
        &self,
        state: &PlayerState,
        registered: &SceneContentRegistry,
    ) -> bool {
        let point = state.point_at_raw();
        !self.is_teleport
            && self.parcel == state.parcel_index
            && self.position_x == state.position_x
            && self.position_y == state.position_y
            && self.position_z == state.position_z
            && self.velocity_x == state.velocity_x
            && self.velocity_y == state.velocity_y
            && self.velocity_z == state.velocity_z
            && self.rotation_y == state.rotation_y
            && self.jump_count == state.jump_count
            && self.movement_blend == state.movement_blend
            && self.slide_blend == state.slide_blend
            && self.head_yaw == state.head_yaw
            && self.head_pitch == state.head_pitch
            && self.point_at_x == point.map(|p| p.0)
            && self.point_at_y == point.map(|p| p.1)
            && self.point_at_z == point.map(|p| p.2)
            && self.animation_flags == state.state_flags.cast_signed()
            && self.glide_state == state.glide_state
            && Arc::ptr_eq(
                &self.scene_animation,
                &SceneAnimationState::after_input(
                    &self.scene_animation,
                    state.scene_animation.as_ref(),
                    registered,
                ),
            )
    }

    pub fn is_emoting(&self) -> bool {
        matches!(&self.emote, Some(e) if e.emote_id.is_some())
    }
}

struct PeerRing {
    ring: Vec<PeerSnapshot>,
    last_seq: u32,
    active: bool,
    scene_content: SceneContentRegistry,
}

pub struct SnapshotBoard {
    ring_capacity: usize,
    peers: Vec<PeerRing>,
    active_ids: Vec<u32>,
}

impl SnapshotBoard {
    pub fn new(max_peers: usize, ring_capacity: usize) -> Self {
        let mut peers = Vec::with_capacity(max_peers);
        for _ in 0..max_peers {
            peers.push(PeerRing {
                ring: vec![PeerSnapshot::default(); ring_capacity],
                last_seq: NO_SEQ,
                active: false,
                scene_content: SceneContentRegistry::default(),
            });
        }
        Self {
            ring_capacity,
            peers,
            active_ids: Vec::new(),
        }
    }

    /// Returns what was actually written: the caller's snapshot with `emote`, `realm` and
    /// `last_teleport_seq` resolved by carry-forward, so the realm grid is fed the resolved realm
    /// rather than the `None` a movement publish carries.
    pub fn publish(&mut self, id: u32, snapshot: PeerSnapshot) -> PeerSnapshot {
        let index = id as usize;
        let emote = snapshot
            .emote
            .clone()
            .or_else(|| self.inherit_emote_state(index));
        let realm = snapshot.realm.clone().or_else(|| self.inherit_realm(index));
        let last_teleport_seq = if snapshot.is_teleport {
            snapshot.seq
        } else {
            self.inherit_last_teleport_seq(index)
        };

        let to_write = PeerSnapshot {
            emote,
            realm,
            last_teleport_seq,
            ..snapshot
        };

        let slot = (to_write.seq as usize) % self.ring_capacity;
        let p = &mut self.peers[index];
        p.last_seq = to_write.seq;
        p.ring[slot] = to_write.clone();
        to_write
    }

    fn inherit_emote_state(&self, index: usize) -> Option<EmoteState> {
        let p = &self.peers[index];
        if p.last_seq == NO_SEQ {
            return None;
        }
        let prev = &p.ring[(p.last_seq as usize) % self.ring_capacity].emote;
        match prev {
            Some(e) if e.stop_reason.is_some() => None,
            other => other.clone(),
        }
    }

    fn inherit_realm(&self, index: usize) -> Option<Arc<str>> {
        let p = &self.peers[index];
        if p.last_seq == NO_SEQ {
            return None;
        }
        p.ring[(p.last_seq as usize) % self.ring_capacity]
            .realm
            .clone()
    }

    fn inherit_last_teleport_seq(&self, index: usize) -> u32 {
        let p = &self.peers[index];
        if p.last_seq == NO_SEQ {
            return 0;
        }
        p.ring[(p.last_seq as usize) % self.ring_capacity].last_teleport_seq
    }

    pub fn last_seq(&self, id: u32) -> u32 {
        self.peers[id as usize].last_seq
    }

    pub fn try_read(&self, id: u32) -> Option<&PeerSnapshot> {
        let p = &self.peers[id as usize];
        if !p.active || p.last_seq == NO_SEQ {
            return None;
        }
        Some(&p.ring[(p.last_seq as usize) % self.ring_capacity])
    }

    pub fn try_read_seq(&self, id: u32, seq: u32) -> Option<&PeerSnapshot> {
        let p = &self.peers[id as usize];
        if !p.active || p.last_seq == NO_SEQ {
            return None;
        }
        let snap = &p.ring[(seq as usize) % self.ring_capacity];
        if snap.seq == seq { Some(snap) } else { None }
    }

    pub fn is_emoting(&self, id: u32) -> bool {
        self.try_read(id).map(|s| s.is_emoting()).unwrap_or(false)
    }

    pub fn set_active(&mut self, id: u32) {
        if !self.peers[id as usize].active {
            self.peers[id as usize].active = true;
            if let Err(pos) = self.active_ids.binary_search(&id) {
                self.active_ids.insert(pos, id);
            }
        }
    }

    pub fn clear_active(&mut self, id: u32) {
        let p = &mut self.peers[id as usize];
        p.active = false;
        p.last_seq = NO_SEQ;
        for slot in p.ring.iter_mut() {
            *slot = PeerSnapshot::default();
        }
        if let Ok(pos) = self.active_ids.binary_search(&id) {
            self.active_ids.remove(pos);
        }
    }

    /// The scene files the peer's connection registered. They outlive the avatar's state: a
    /// suspended avatar keeps them, and the connection's end drops them.
    pub fn scene_content(&self, id: u32) -> &SceneContentRegistry {
        &self.peers[id as usize].scene_content
    }

    pub fn scene_content_mut(&mut self, id: u32) -> &mut SceneContentRegistry {
        &mut self.peers[id as usize].scene_content
    }

    pub fn active_peers(&self) -> &[u32] {
        &self.active_ids
    }
}

#[derive(Debug, Clone)]
pub struct EmoteInput {
    pub emote_id: String,
    pub duration_ms: Option<u32>,
    pub start_tick: Option<u32>,
    pub mask: Option<i32>,
}

fn decode_local_position(position_x: u32, position_y: u32, position_z: u32) -> Vector3 {
    Vector3 {
        x: spec::POSITION_X.decode(position_x),
        y: spec::POSITION_Y.decode(position_y),
        z: spec::POSITION_Z.decode(position_z),
    }
}

#[derive(Clone, Copy)]
pub struct TickBoards<'a> {
    pub board: &'a SnapshotBoard,
    pub identity: &'a IdentityBoard,
    pub profiles: &'a ProfileBoard,
}

impl<'a> TickBoards<'a> {
    pub fn new(
        board: &'a SnapshotBoard,
        identity: &'a IdentityBoard,
        profiles: &'a ProfileBoard,
    ) -> Self {
        Self {
            board,
            identity,
            profiles,
        }
    }
}

pub struct PeerSnapshotPublisher<'a> {
    pub board: &'a mut SnapshotBoard,
    pub grids: &'a mut RealmSpatialGrids,
    pub encoder: &'a ParcelEncoder,
}

impl PeerSnapshotPublisher<'_> {
    pub fn publish_from_player_state(
        self,
        from: u32,
        now: u32,
        state: &PlayerState,
        emote: Option<EmoteInput>,
        realm: Option<&str>,
    ) -> PeerSnapshot {
        let Self {
            board,
            grids,
            encoder,
        } = self;
        let seq = board.last_seq(from).wrapping_add(1);
        let local_position =
            decode_local_position(state.position_x, state.position_y, state.position_z);
        let global_position = encoder.decode_to_global_position(state.parcel_index, local_position);

        // An emote start keeps the clip the subject plays; only a movement input changes it.
        let held_animation = board
            .try_read(from)
            .map(|prev| prev.scene_animation.clone())
            .unwrap_or_default();
        let scene_animation = if emote.is_some() {
            held_animation
        } else {
            SceneAnimationState::after_input(
                &held_animation,
                state.scene_animation.as_ref(),
                board.scene_content(from),
            )
        };

        let emote_state = emote.map(|e| EmoteState {
            emote_id: Some(e.emote_id.into()),
            start_seq: seq,
            start_tick: e.start_tick.unwrap_or(now),
            duration_ms: e.duration_ms,
            mask: e.mask,
            stop_reason: None,
        });

        let point = state.point_at_raw();

        let snapshot = PeerSnapshot {
            seq,
            server_tick: now,
            parcel: state.parcel_index,
            position_x: state.position_x,
            position_y: state.position_y,
            position_z: state.position_z,
            global_position,
            velocity_x: state.velocity_x,
            velocity_y: state.velocity_y,
            velocity_z: state.velocity_z,
            rotation_y: state.rotation_y,
            jump_count: state.jump_count,
            movement_blend: state.movement_blend,
            slide_blend: state.slide_blend,
            head_yaw: state.head_yaw,
            head_pitch: state.head_pitch,
            point_at_x: point.map(|p| p.0),
            point_at_y: point.map(|p| p.1),
            point_at_z: point.map(|p| p.2),
            animation_flags: state.state_flags.cast_signed(),
            glide_state: state.glide_state,
            is_teleport: false,
            emote: emote_state,
            scene_animation,
            animation_moment: None,
            realm: realm.map(Arc::from),
            last_teleport_seq: 0,
        };

        let published = board.publish(from, snapshot);
        Self::place_in_realm_grid(grids, from, published.realm.as_deref(), global_position);
        published
    }

    pub fn publish_teleport(self, from: u32, now: u32, request: TeleportRequest) -> PeerSnapshot {
        let Self {
            board,
            grids,
            encoder,
        } = self;
        let TeleportRequest {
            parcel_index,
            position_x,
            position_y,
            position_z,
            realm,
        } = request;
        let seq = board.last_seq(from).wrapping_add(1);
        let local_position = decode_local_position(position_x, position_y, position_z);
        let global_position = encoder.decode_to_global_position(parcel_index, local_position);

        let mut rotation_y = 0;
        let mut head_yaw = None;
        let mut head_pitch = None;
        let mut point_at_x = None;
        let mut point_at_y = None;
        let mut point_at_z = None;
        let mut scene_animation = Arc::default();
        board.scene_content_mut(from).end_wait();
        if let Some(prev) = board.try_read(from) {
            scene_animation = prev.scene_animation.clone();
            rotation_y = prev.rotation_y;
            head_yaw = prev.head_yaw;
            head_pitch = prev.head_pitch;
            point_at_x = prev.point_at_x;
            point_at_y = prev.point_at_y;
            point_at_z = prev.point_at_z;
        }

        let snapshot = PeerSnapshot {
            seq,
            server_tick: now,
            parcel: parcel_index,
            position_x,
            position_y,
            position_z,
            global_position,
            velocity_x: 0,
            velocity_y: 0,
            velocity_z: 0,
            rotation_y,
            jump_count: 0,
            movement_blend: 0,
            slide_blend: 0,
            head_yaw,
            head_pitch,
            point_at_x,
            point_at_y,
            point_at_z,
            animation_flags: PlayerAnimationFlags::Grounded as i32,
            glide_state: GlideState::PropClosed as i32,
            is_teleport: true,
            emote: None,
            scene_animation,
            animation_moment: None,
            realm: Some(Arc::from(realm.as_str())),
            last_teleport_seq: 0,
        };

        let published = board.publish(from, snapshot);
        Self::place_in_realm_grid(grids, from, Some(realm.as_str()), global_position);
        published
    }

    /// A peer with no realm -- connected but neither seeded nor teleported -- belongs to no grid,
    /// so it is invisible to interest management and to cluster derivation until it has one.
    fn place_in_realm_grid(
        grids: &mut RealmSpatialGrids,
        peer: u32,
        realm: Option<&str>,
        global_position: Vector3,
    ) {
        let Some(realm) = realm else {
            return;
        };
        grids.set(peer, realm, global_position);
    }
}

/// Peer wallet addresses and the session each authenticated with, indexed by peer slot and
/// written once per peer at authentication time. The session is the lower-cased ephemeral address
/// of the peer's auth chain (the wallet itself when the chain carries no delegation): distinct per
/// device, stable across one device's reconnects, and what the cluster feed addresses a takeover
/// by. Written and cleared together with the wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NativeRegistration {
    pub peer: u32,
    pub session: String,
    pub registration: u64,
}

pub(crate) type NativeCurrent = Arc<std::sync::Mutex<HashMap<String, NativeRegistration>>>;

#[derive(Default)]
pub struct IdentityBoard {
    registration_counter: u64,
    registration_by_peer: Vec<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    wallets_by_peer: Vec<Option<String>>,
    sessions_by_peer: Vec<Option<String>>,
    current: NativeCurrent,
    assignments: std::sync::Weak<crate::pulse::cluster::feed::CurrentAssignments>,
}

impl IdentityBoard {
    pub fn new(max_peers: usize) -> Self {
        Self {
            registration_counter: 0,
            registration_by_peer: (0..max_peers)
                .map(|_| std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)))
                .collect(),
            wallets_by_peer: vec![None; max_peers],
            sessions_by_peer: vec![None; max_peers],
            current: Default::default(),
            assignments: Default::default(),
        }
    }

    /// Registers a wallet whose auth chain carried no delegation, so the session is the wallet.
    pub fn set(&mut self, id: u32, wallet: String) {
        let session = wallet.clone();
        self.set_with_session(id, wallet, session);
    }

    /// Attach before native authentication, sharing the existing wallet-current owner.
    pub(crate) fn attach_assignments(
        &mut self,
        assignments: Arc<crate::pulse::cluster::feed::CurrentAssignments>,
    ) {
        assert!(
            self.current
                .lock()
                .expect("current lock poisoned")
                .is_empty(),
            "attach before native registration"
        );
        self.current = assignments.native_current();
        self.assignments = Arc::downgrade(&assignments);
    }

    pub fn set_with_session(&mut self, id: u32, wallet: String, session: String) {
        let Some(epoch) = self.registration_counter.checked_add(1) else {
            return;
        };
        let Ok(mut current) = self.current.lock() else {
            return;
        };
        let assignments = self.assignments.upgrade();
        let mut view = match assignments.as_ref() {
            Some(assignments) => match assignments.lifecycle_view() {
                Some(view) => Some(view),
                None => return,
            },
            None => None,
        };
        if let Some(view) = view.as_mut() {
            view.invalidate_legacy(&wallet.to_ascii_lowercase());
        }
        if let Some(old) = self.wallets_by_peer[id as usize].as_ref() {
            let key = old.to_ascii_lowercase();
            if current
                .get(&key)
                .is_some_and(|r| r.peer == id && r.registration == self.registration_by_peer(id))
            {
                current.remove(&key);
            }
        }
        self.registration_counter = epoch;
        self.registration_by_peer[id as usize].store(epoch, std::sync::atomic::Ordering::SeqCst);
        current.insert(
            wallet.to_ascii_lowercase(),
            NativeRegistration {
                peer: id,
                session: session.to_ascii_lowercase(),
                registration: epoch,
            },
        );
        self.wallets_by_peer[id as usize] = Some(wallet);
        self.sessions_by_peer[id as usize] = Some(session);
    }

    pub fn wallet_by_peer(&self, id: u32) -> Option<&str> {
        self.wallets_by_peer[id as usize].as_deref()
    }

    pub fn registration_by_peer(&self, id: u32) -> u64 {
        self.registration_by_peer[id as usize].load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn registration_guard(&self, id: u32) -> std::sync::Arc<std::sync::atomic::AtomicU64> {
        self.registration_by_peer[id as usize].clone()
    }

    pub fn session_by_peer(&self, id: u32) -> Option<&str> {
        self.sessions_by_peer[id as usize].as_deref()
    }

    pub fn peer_by_wallet(&self, wallet: &str) -> Option<u32> {
        self.current
            .lock()
            .ok()?
            .get(&wallet.to_ascii_lowercase())
            .map(|r| r.peer)
    }

    pub fn remove(&mut self, id: u32) {
        let Ok(mut current) = self.current.lock() else {
            return;
        };
        if let Some(w) = self.wallets_by_peer[id as usize].take() {
            let key = w.to_ascii_lowercase();
            if current
                .get(&key)
                .is_some_and(|r| r.peer == id && r.registration == self.registration_by_peer(id))
            {
                current.remove(&key);
            }
        }
        self.registration_by_peer[id as usize].store(0, std::sync::atomic::Ordering::SeqCst);
        self.sessions_by_peer[id as usize] = None;
    }
}

#[derive(Default)]
pub struct ProfileBoard {
    versions: Vec<i32>,
}

impl ProfileBoard {
    pub fn new(max_peers: usize) -> Self {
        Self {
            versions: vec![0; max_peers],
        }
    }

    pub fn set(&mut self, id: u32, version: i32) {
        self.versions[id as usize] = version;
    }

    pub fn get(&self, id: u32) -> i32 {
        self.versions[id as usize]
    }

    pub fn remove(&mut self, id: u32) {
        self.versions[id as usize] = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v3(x: f32, y: f32, z: f32) -> Vector3 {
        Vector3 { x, y, z }
    }

    fn movement(seq_realm: Option<&str>) -> PeerSnapshot {
        PeerSnapshot {
            seq: 0,
            global_position: v3(1.0, 0.0, 1.0),
            realm: seq_realm.map(Arc::from),
            ..Default::default()
        }
    }

    #[test]
    fn last_seq_starts_at_sentinel_then_increments() {
        let mut board = SnapshotBoard::new(4, 8);
        board.set_active(0);
        assert_eq!(board.last_seq(0), NO_SEQ);
        board.publish(
            0,
            PeerSnapshot {
                seq: 0,
                ..movement(Some("r"))
            },
        );
        assert_eq!(board.last_seq(0), 0);
        board.publish(
            0,
            PeerSnapshot {
                seq: 1,
                ..movement(Some("r"))
            },
        );
        assert_eq!(board.last_seq(0), 1);
    }

    #[test]
    fn try_read_requires_active_slot() {
        let mut board = SnapshotBoard::new(4, 8);

        board.publish(
            0,
            PeerSnapshot {
                seq: 0,
                ..movement(Some("r"))
            },
        );
        assert!(board.try_read(0).is_none());
        board.set_active(0);
        assert!(board.try_read(0).is_some());
    }

    #[test]
    fn historical_read_by_seq_and_ring_wrap() {
        let mut board = SnapshotBoard::new(2, 4);
        board.set_active(0);
        for seq in 0..6u32 {
            board.publish(
                0,
                PeerSnapshot {
                    seq,
                    ..movement(Some("r"))
                },
            );
        }

        assert!(board.try_read_seq(0, 5).is_some());
        assert!(board.try_read_seq(0, 2).is_some());
        assert!(
            board.try_read_seq(0, 1).is_none(),
            "ring wrap evicts old seq"
        );
        assert!(board.try_read_seq(0, 0).is_none());
    }

    #[test]
    fn realm_carries_forward_after_teleport() {
        let mut board = SnapshotBoard::new(2, 8);
        board.set_active(0);

        board.publish(
            0,
            PeerSnapshot {
                seq: 0,
                is_teleport: true,
                realm: Some("realm-a".into()),
                ..Default::default()
            },
        );

        board.publish(
            0,
            PeerSnapshot {
                seq: 1,
                realm: None,
                ..Default::default()
            },
        );
        assert_eq!(board.try_read(0).unwrap().realm.as_deref(), Some("realm-a"));
    }

    #[test]
    fn last_teleport_seq_carries_forward() {
        let mut board = SnapshotBoard::new(2, 8);
        board.set_active(0);
        board.publish(
            0,
            PeerSnapshot {
                seq: 3,
                is_teleport: true,
                realm: Some("r".into()),
                ..Default::default()
            },
        );
        assert_eq!(board.try_read(0).unwrap().last_teleport_seq, 3);
        board.publish(
            0,
            PeerSnapshot {
                seq: 4,
                ..Default::default()
            },
        );

        assert_eq!(board.try_read(0).unwrap().last_teleport_seq, 3);
    }

    #[test]
    fn emote_carries_forward_then_stop_consumed() {
        let mut board = SnapshotBoard::new(2, 8);
        board.set_active(0);

        board.publish(
            0,
            PeerSnapshot {
                seq: 0,
                emote: Some(EmoteState {
                    emote_id: Some("wave".into()),
                    start_seq: 0,
                    start_tick: 100,
                    duration_ms: None,
                    mask: Some(5),
                    stop_reason: None,
                }),
                realm: Some("r".into()),
                ..Default::default()
            },
        );

        board.publish(
            0,
            PeerSnapshot {
                seq: 1,
                ..Default::default()
            },
        );
        assert!(board.is_emoting(0));
        let carried = board.try_read(0).unwrap().emote.clone().unwrap();
        assert_eq!(carried.emote_id.as_deref(), Some("wave"));
        assert_eq!(
            carried.start_seq, 0,
            "carry-forward keeps original start_seq"
        );
        assert_eq!(carried.mask, Some(5), "carry-forward keeps the emote mask");

        board.publish(
            0,
            PeerSnapshot {
                seq: 2,
                emote: Some(EmoteState {
                    emote_id: None,
                    start_seq: 0,
                    start_tick: 100,
                    duration_ms: None,
                    mask: None,
                    stop_reason: Some(EmoteStopReason::Cancelled),
                }),
                ..Default::default()
            },
        );

        board.publish(
            0,
            PeerSnapshot {
                seq: 3,
                ..Default::default()
            },
        );
        assert!(!board.is_emoting(0));
        assert!(board.try_read(0).unwrap().emote.is_none());
    }

    #[test]
    fn clear_active_resets_slot() {
        let mut board = SnapshotBoard::new(2, 8);
        board.set_active(0);
        board.publish(
            0,
            PeerSnapshot {
                seq: 0,
                ..movement(Some("r"))
            },
        );
        assert!(board.try_read(0).is_some());
        board.clear_active(0);
        assert!(board.try_read(0).is_none());
        assert_eq!(board.last_seq(0), NO_SEQ);
        assert!(!board.active_peers().contains(&0));
    }

    #[test]
    fn identity_board_roundtrip_case_insensitive() {
        let mut b = IdentityBoard::new(4);
        b.set(2, "0xABC".into());
        assert_eq!(b.wallet_by_peer(2), Some("0xABC"));
        assert_eq!(b.peer_by_wallet("0xabc"), Some(2));
        b.remove(2);
        assert_eq!(b.wallet_by_peer(2), None);
        assert_eq!(b.peer_by_wallet("0xabc"), None);
    }

    #[test]
    fn identity_board_remove_preserves_live_rebound_wallet() {
        let mut b = IdentityBoard::new(8);
        b.set(2, "0xW".into());
        b.set(5, "0xW".into());
        b.remove(2);
        assert_eq!(b.peer_by_wallet("0xw"), Some(5));
        assert_eq!(b.wallet_by_peer(2), None);
        b.remove(5);
        assert_eq!(b.peer_by_wallet("0xw"), None);
    }

    /// a file something still names keeps its id; one nothing names is forgotten, and comes back
    /// under an id no file has had
    #[test]
    fn a_scene_file_keeps_its_id_while_named_and_no_id_is_given_twice() {
        let mut table = SceneContentTable::default();
        let walk = table.intern("scene", "walk");
        assert_eq!(table.intern("scene", "walk").id, walk.id);
        assert_ne!(table.intern("other", "walk").id, walk.id);

        let mut ids = std::collections::HashSet::from([walk.id]);
        for n in 0..3000 {
            assert!(ids.insert(table.intern("scene", &format!("file-{n}")).id));
        }
        // the files nothing names were dropped along the way, the named one was not
        assert!(table.by_file.len() < 3000);
        assert_eq!(table.intern("scene", "walk").id, walk.id);

        let first = walk.id;
        drop(walk);
        assert!(
            ids.insert(table.intern("scene", "walk").id),
            "not {first} again"
        );
    }
}

#[cfg(test)]
mod registration_tests {
    use super::*;
    #[test]
    fn registration_counter_never_reuses_a_cleared_slot_or_wraps() {
        let mut board = IdentityBoard::new(1);
        board.set_with_session(0, "wallet".into(), "session".into());
        let first = board.registration_by_peer(0);
        let guard = board.registration_guard(0);
        board.remove(0);
        assert_eq!(guard.load(std::sync::atomic::Ordering::SeqCst), 0);
        board.set_with_session(0, "wallet".into(), "session".into());
        assert!(board.registration_by_peer(0) > first);
        let second = board.registration_by_peer(0);
        board.registration_counter = u64::MAX;
        board.set_with_session(0, "wallet".into(), "session".into());
        assert_eq!(board.wallet_by_peer(0), Some("wallet"));
        assert_eq!(board.registration_by_peer(0), second);
        assert_eq!(board.registration_counter, u64::MAX);
    }
}
