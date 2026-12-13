//! Pulse transport — read side.
//!
//! Pulse is the server-authoritative realtime movement backend (UDP/ENet). This module owns the
//! *decode + per-subject sliding-window state* and reconstructs each subject's full state into an
//! [`rfc4::Movement`], so that everything downstream (`global_crdt::update_player`,
//! `foreign_dynamics` interpolation, scene-driven-animation resolution) is reused verbatim — the
//! rest of the client never learns Pulse exists below the `PlayerUpdate` line.
//!
//! Two contracts are agreed out-of-band, not on the wire:
//!   * the quantization ABI (linear `{min,max,bits}` or power-law `{max,pow,bits}` per delta field)
//!     — handled by the `*_dequantized()` accessors generated from the proto descriptor in
//!     `dcl_component`;
//!   * the parcel grid ([`PulseParcelGrid`]) — the server's `ParcelEncoder` config, which maps a
//!     `parcel_index` + in-parcel local position back to world coordinates.
//!
//! The animation rider that today rides on LiveKit `Movement` packets has no Pulse equivalent, so
//! the synthesized `Movement` carries `scene_driven_animation = None`; the real rider keeps
//! arriving over LiveKit and converges on the same wallet `Address`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use alloy_core::primitives::Address;
use bevy::math::{IVec2, Vec3};
use bevy::platform::time::Instant;
use common::sync::MutexExt;
use dcl_component::proto_components::{kernel::comms::rfc4, pulse};

pub mod grant;
pub(crate) mod movement_pacing;
pub use movement_pacing::REST_SPEED;
pub mod pacing;
pub mod plugin;
pub mod reconnect;
pub mod transport;

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod wasm;
// The wasm driver's wire framing, split out so it's unit-testable on the native `test` target.
#[cfg(any(target_arch = "wasm32", test))]
mod framing;

/// World ↔ parcel mapping, mirroring the server's `ParcelEncoder`. The server folds `Padding` into
/// the bounds, so we recompute `min`/`width` exactly the same way rather than pre-baking a width —
/// a padding change on the server can't silently desync the decode.
///
/// These values are a per-server-instance deployment constant (one global grid shared across all
/// realms; `realm` only partitions visibility), not realm-derived and not transmitted.
#[derive(Debug, Clone, Copy)]
pub struct PulseParcelGrid {
    min_x: i32,
    min_z: i32,
    width: i32,
    height: i32,
    parcel_size: i32,
}

impl PulseParcelGrid {
    /// Takes the server's full `ParcelEncoder` option set (1:1) so deployments can be configured
    /// straight from the instance's `appsettings`. `max_parcel_z` bounds what we encode, as it bounds
    /// index validity on the server (`width * height`); decoding trusts server-issued indices.
    pub fn new(
        min_parcel_x: i32,
        min_parcel_z: i32,
        max_parcel_x: i32,
        max_parcel_z: i32,
        padding: i32,
        parcel_size: i32,
    ) -> Self {
        let min_x = min_parcel_x - padding;
        let min_z = min_parcel_z - padding;
        let max_x = max_parcel_x + padding;
        let max_z = max_parcel_z + padding;
        let width = max_x - min_x + 1;
        let height = max_z - min_z + 1;
        Self {
            min_x,
            min_z,
            width,
            height,
            parcel_size,
        }
    }

    /// Inverse of the server's `ParcelEncoder.DecodeToGlobalPosition`. `local` is the in-parcel
    /// offset (DCL world convention; the `-z` render flip happens later in `update_player`).
    pub fn decode_to_world(&self, parcel_index: i32, local: Vec3) -> Vec3 {
        let x = parcel_index.rem_euclid(self.width) + self.min_x;
        let z = parcel_index.div_euclid(self.width) + self.min_z;
        Vec3::new(
            (x * self.parcel_size) as f32 + local.x,
            local.y,
            (z * self.parcel_size) as f32 + local.z,
        )
    }

    /// Inverse of [`Self::decode_to_world`]: a world position (DCL convention) → the server's
    /// `parcel_index` plus the in-parcel local offset, matching the server's `ParcelEncoder.Encode`
    /// plus relative-position split. Used to build our own `TeleportRequest` and inputs. `None` outside
    /// the grid, where the server refuses the index for good and an x past the edge would wrap into
    /// the next row.
    pub fn encode_to_parcel(&self, world: Vec3) -> Option<(i32, Vec3)> {
        if !world.is_finite() {
            return None;
        }
        let size = self.parcel_size as f32;
        let (x, z) = ((world.x / size).floor(), (world.z / size).floor());
        // Checked as floats so a huge coordinate can't saturate into range.
        let in_range = |value: f32, min: i32, len: i32| {
            value >= min as f32 && value < (min as i64 + len as i64) as f32
        };
        if !in_range(x, self.min_x, self.width) || !in_range(z, self.min_z, self.height) {
            return None;
        }
        let parcel = IVec2::new(x as i32, z as i32);
        let parcel_index = (parcel.x - self.min_x) + (parcel.y - self.min_z) * self.width;
        let local = Vec3::new(
            world.x - (parcel.x * self.parcel_size) as f32,
            world.y,
            world.z - (parcel.y * self.parcel_size) as f32,
        );
        Some((parcel_index, local))
    }

    /// [`Self::encode_to_parcel`] for the nearest point inside the grid: a position past an edge
    /// moves onto it. `None` only for a non-finite position.
    pub fn encode_clamped(&self, world: Vec3) -> Option<(i32, Vec3)> {
        if !world.is_finite() {
            return None;
        }
        let size = self.parcel_size as f32;
        // Just inside the far edge, so the floor lands on the last parcel.
        let clamp = |value: f32, min: i32, len: i32| {
            let low = min as f32 * size;
            let high = (min as i64 + len as i64) as f32 * size - 0.01;
            value.clamp(low, high)
        };
        let clamped = Vec3::new(
            clamp(world.x, self.min_x, self.width),
            world.y,
            clamp(world.z, self.min_z, self.height),
        );
        self.encode_to_parcel(clamped)
    }

    /// The parcel a world position (DCL convention) stands in, as `(x, z)` coordinates rather than
    /// the server's packed index. A scene listener routes by this: Pulse says where a peer is, the
    /// listener's parcel→context map says whose scene that is.
    pub fn parcel_coords(&self, world: Vec3) -> IVec2 {
        let size = self.parcel_size as f32;
        IVec2::new(
            (world.x / size).floor() as i32,
            (world.z / size).floor() as i32,
        )
    }
}

impl Default for PulseParcelGrid {
    /// Server `appsettings.json` defaults (Genesis-City-sized bounding grid). Override per
    /// deployment with the target instance's `ParcelEncoder` section.
    fn default() -> Self {
        Self::new(-150, -150, 163, 158, 2, 16)
    }
}

/// Result of feeding one [`pulse::ServerMessage`] to the decoder. The Bevy glue wraps `Movement`
/// into a `PlayerUpdate { transport_id, address, message }`, applies `Joined`/`Left` to the alias
/// map, and transmits `Resync` reliably back to the server.
#[derive(Debug)]
pub enum PulseEvent {
    /// Handshake ack from the server. `success == false` carries the rejection reason.
    Connected {
        success: bool,
        error: Option<String>,
    },
    /// Reconstructed full movement state for a subject, ready to push through the rfc4 pipeline.
    /// `teleport` marks a discontinuous reposition, not travel — a `TeleportPerformed`, a replay,
    /// or another subject taking the wallet's avatar over — so foreign dynamics snaps to it instead
    /// of interpolating.
    Movement {
        address: Address,
        movement: Box<rfc4::Movement>,
        /// The realm the subject is in. A scene listener routes on (realm, parcel) — parcels
        /// repeat across worlds — and the server only states the realm on join and teleport, so
        /// the decoder carries its per-subject value forward onto every update.
        realm: Arc<str>,
        teleport: bool,
        /// The server tick this state belongs to, in seconds. Carried here rather than on the
        /// `rfc4::Movement` because that field is a proto `float`, and the tick is absolute
        /// milliseconds (~2.4e9): an `f32` mantissa cannot resolve consecutive ticks at that
        /// magnitude — deltas milliseconds apart round to the same value, and the receiver's
        /// strictly-newer gate then discards the later one as a stale duplicate.
        timestamp: f64,
        /// How and when the state came in.
        receipt: PulseReceipt,
    },
    /// Subject entered the interest set (or connected). Establishes the subject↔wallet alias.
    Joined {
        subject_id: u32,
        address: Address,
        profile_version: i32,
        /// Where they are, so a scene listener can route the join (and the profile version riding
        /// with it) to the right context without waiting for the `Movement` that follows.
        parcel: IVec2,
        realm: Arc<str>,
    },
    /// The wallet's subject left the interest set (or disconnected), or was replaced by a newer
    /// session of the wallet that joined in another realm. Drop the alias / foreign player.
    Left { address: Address },
    /// Subject announced a new profile version. `realm` is where the server last placed them, as on
    /// every per-subject event.
    ProfileVersion {
        address: Address,
        version: i32,
        realm: Arc<str>,
    },
    /// Subject started an emote. Emitted alongside the piggybacked `Movement`. `tick` is the
    /// server tick, used downstream only as a monotonic id so re-triggering the same urn replays.
    EmoteStart {
        address: Address,
        urn: String,
        tick: u32,
        realm: Arc<str>,
        /// Wire enum: absent/`0` full body, `1` upper body.
        mask: Option<i32>,
    },
    /// Subject's emote stopped. `completed`: the server's one-shot timer expired (a natural
    /// finish) rather than the player cancelling a looping emote.
    EmoteStop {
        address: Address,
        completed: bool,
        realm: Arc<str>,
    },
    /// A sequence gap was detected — transmit this reliably so the server replays full state.
    Resync(pulse::ResyncRequest),
}

/// Why a Pulse movement state reached this client. Only a regular delta left the server close to
/// its `server_tick`; every other kind can carry the tick of an older state, so its arrival says
/// nothing about the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PulseSampleKind {
    /// A delta in the regular stream.
    Delta,
    /// A delta the server sent reliably to answer a `Resync`: a gap's or a probe's.
    ResyncReply,
    /// A full state: a refresh, a recovery, an emote event's state.
    Full,
    Teleport,
    /// A first sighting, or a held subject announced again on returning to its realm.
    Join,
    /// A held delta applied once a full state or a resync reply supplied its baseline: its tick
    /// is older than its arrival.
    Replay,
}

/// How and when a Pulse movement state came in, for the receiver's playback clock. Kept beside
/// the movement, never on the wire.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseReceipt {
    pub kind: PulseSampleKind,
    /// The subject's sequence the state is at.
    pub seq: u32,
    /// Changes with every connection: the server ticks of two epochs are not comparable.
    pub clock_epoch: u32,
    /// When the transport read the message that carried the state (see
    /// [`transport::PulseInbound`]).
    pub received_at: Instant,
}

impl PulseReceipt {
    /// [`Self::received_at`] on the scale of `real`'s `elapsed`: seconds since its first update,
    /// which comes after its startup by however long the app took to build.
    pub fn received_secs(&self, real: &bevy::time::Time<bevy::time::Real>) -> f64 {
        self.received_at
            .saturating_duration_since(real.first_update().unwrap_or(real.startup()))
            .as_secs_f64()
    }
}

/// The local emote as last started, kept whether or not anything is sent, for the next handshake's
/// initial state.
#[derive(Debug, PartialEq)]
pub struct LocalEmote {
    pub urn: String,
    /// `Some` for a one-shot, as sent; `None` for a loop.
    pub duration_ms: Option<u32>,
    /// The wire mask, as sent.
    pub mask: Option<i32>,
    /// The engine clock when it was started.
    pub started_at: f64,
}

/// Borrowed context handed to `Broadcast::to_pulse` so an outbound message can build its Pulse frame:
/// the parcel grid (to encode world position) and the last `PlayerState` we built (movement caches it
/// here so an emote can attach the full state the server requires on an `EmoteStart`). The emote
/// last started is cached here too, stamped with `now`, the engine clock; both are kept whether or
/// not anything is sent, and go into the next handshake's initial state.
pub struct PulseCtx<'a> {
    pub grid: &'a PulseParcelGrid,
    pub last_state: &'a mut Option<pulse::PlayerState>,
    pub local_emote: &'a mut Option<LocalEmote>,
    pub now: f64,
}

/// Per-subject baseline. Pulse sends field-masked deltas against the last sequence we acked, so we
/// keep the last reconstructed full state and overlay deltas onto it.
struct Subject {
    wallet: Address,
    /// The realm the server last placed them in — from `PlayerJoined`, updated by a
    /// `TeleportPerformed` (the only thing that can move a peer between realms). Deltas carry
    /// none and don't need to: a realm change is always a teleport. A listener observing several
    /// realms needs this to tell two identically-numbered parcels apart.
    realm: Arc<str>,
    /// Latest version the server has told us of, from `PlayerJoined` then each announcement.
    profile_version: i32,
    /// Unwrapped snapshot time of this subject's join. Subject ids can be reused while an old
    /// unreliable delta is still in flight; its sequence can look ahead of the new subject's.
    joined_at: f64,
    last_seq: u32,
    /// Raw server tick of the state in `baseline`, so a replay can stamp it honestly.
    last_tick: u32,
    baseline: SubjectState,
    emote: EmoteTrack,
    /// One missing link per live subject. Prefer the closest future baseline, then the newest
    /// update for that baseline, so later gaps cannot displace the first one we can bridge.
    pending_delta: Option<pulse::PlayerStateDeltaTier0>,
    /// A displaced update can still be newer than the state we recover. Remember its destination
    /// so recovery requests it after the nearest missing link has been supplied.
    latest_pending_seq: u32,
    /// When a [`PulseDecoder::probe_at`] request went out, while no state has come in since: the next delta
    /// within [`PROBE_REPLY_WINDOW`], if it came reliably, is its reply. A full state answers it
    /// too, newer or not.
    probed_at: Option<Instant>,
    /// When the last probe for the subject went ([`PulseDecoder::probe_sent`]), and the sequence
    /// it asked from: a silence is probed once, and probes of one subject go
    /// [`PROBE_MIN_GAP`] apart.
    last_probe: Option<(Instant, u32)>,
    /// When the transport read the message that carried the subject's newest state.
    heard_at: Instant,
}

const RESYNC_RETRY_INITIAL: Duration = Duration::from_secs(1);
const RESYNC_RETRY_MAX: Duration = Duration::from_secs(5);
/// How long after a probe a delta is still taken as its reply: as long as a gap's request waits
/// at most before it is asked again. A later delta is the regular stream resuming.
const PROBE_REPLY_WINDOW: Duration = RESYNC_RETRY_MAX;
/// The shortest time between two probes of one subject.
const PROBE_MIN_GAP: Duration = Duration::from_secs(1);
/// How long a silence of the whole connection holds a probe back. While nothing has come from
/// anyone since a subject's newest state, its silence may be the connection stalling rather than
/// a lost delta: its deltas then arrive late, and a probe answered after them asks again from the
/// sequence they reached. A connection that stays silent this long has nothing more on its way,
/// and the probe goes: with one subject in view, that is the only silence there is.
const LINK_SILENCE_HOLD: Duration = Duration::from_secs(1);

struct ResyncRetry {
    retry_at: Instant,
    delay: Duration,
    /// Failed admissions keep their place; a successful enqueue moves to the back.
    admission_order: u64,
}

impl Subject {
    fn apply_delta(&mut self, delta: &pulse::PlayerStateDeltaTier0) {
        self.baseline.apply_delta(delta);
        self.last_seq = delta.new_seq;
        self.last_tick = delta.server_tick;
    }

    /// A full state or delta may supply the missing baseline. Take in the held update before
    /// emitting movement so a teleport keeps its discontinuity at the final position.
    fn replay_pending_delta(&mut self) -> bool {
        let Some(delta) = self.pending_delta.take() else {
            return false;
        };
        if delta.baseline_seq > self.last_seq {
            self.pending_delta = Some(delta);
            return false;
        }
        if delta.baseline_seq != self.last_seq {
            return false;
        }
        self.apply_delta(&delta);
        true
    }
}

/// What a subject's emote events have left of its emote. It keeps a sequence of its own because an
/// emote event can arrive after a delta has taken the baseline past it, and can carry the sequence
/// of a state already held (see [`PulseDecoder::on_full`]).
#[derive(Default)]
struct EmoteTrack {
    /// Sequence of the last start or stop taken in.
    seq: Option<u32>,
    /// The emote playing, as its urn and wire mask; `None` before the first start and after a stop.
    active: Option<(String, Option<i32>)>,
}

impl EmoteTrack {
    /// Take in a start; `false` if it is not news. It is not when it is behind the last emote
    /// event, or at the sequence of a stop: a stop stays terminal for its sequence, and an emote
    /// needs a higher one to play again.
    fn start(&mut self, seq: u32, urn: &str, mask: Option<i32>) -> bool {
        if self
            .seq
            .is_some_and(|held| seq < held || (seq == held && self.active.is_none()))
        {
            return false;
        }
        self.seq = Some(seq);
        self.active = Some((urn.to_owned(), mask));
        true
    }

    /// Take in a stop; `false` if it is behind the last emote event. At that event's own sequence
    /// it still lands, ending the emote that started there or repeating the stop already taken in:
    /// only an older sequence is stale.
    fn stop(&mut self, seq: u32) -> bool {
        if self.seq.is_some_and(|held| seq < held) {
            return false;
        }
        self.seq = Some(seq);
        self.active = None;
        true
    }
}

/// A subject's reconstructed full state, in floats. Both full [`pulse::PlayerState`] snapshots and
/// field-masked deltas dequantize into this, each field via its own proto-derived accessor.
/// `to_movement` then reads it directly, and gives every position the half step of a delta's: a
/// full state's position is quantized as a delta's is.
#[derive(Debug, Clone, Default)]
struct SubjectState {
    parcel_index: i32,
    /// In-parcel local position (world altitude in `y`); parcel-decoded to world in `to_movement`.
    position: Vec3,
    velocity: Vec3,
    rotation_y: f32,
    movement_blend: f32,
    slide_blend: f32,
    head_yaw: Option<f32>,
    head_pitch: Option<f32>,
    state_flags: u32,
    /// Raw `GlideState` discriminant (shared verbatim with rfc4's identical enum).
    glide_state: i32,
    jump_count: i32,
    /// Absolute world point-at target; only meaningful when `POINTING_AT` is set in `state_flags`.
    point_at: Vec3,
}

impl SubjectState {
    /// Dequantize a wire full state into the float baseline.
    fn from_player_state(s: &pulse::PlayerState) -> Self {
        Self {
            parcel_index: s.parcel_index,
            position: Vec3::new(
                s.position_x_dequantized(),
                s.position_y_dequantized(),
                s.position_z_dequantized(),
            ),
            velocity: Vec3::new(
                s.velocity_x_dequantized(),
                s.velocity_y_dequantized(),
                s.velocity_z_dequantized(),
            ),
            rotation_y: s.rotation_y_dequantized(),
            movement_blend: s.movement_blend_dequantized(),
            slide_blend: s.slide_blend_dequantized(),
            head_yaw: s.head_yaw_dequantized(),
            head_pitch: s.head_pitch_dequantized(),
            state_flags: s.state_flags,
            glide_state: s.glide_state,
            jump_count: s.jump_count,
            point_at: Vec3::new(
                s.point_at_x_dequantized().unwrap_or_default(),
                s.point_at_y_dequantized().unwrap_or_default(),
                s.point_at_z_dequantized().unwrap_or_default(),
            ),
        }
    }

    /// Overlay a field-masked delta. Present fields replace (dequantized via the delta's own
    /// accessors); absent fields carry forward. Discrete fields (parcel, flags, glide, jump) are
    /// plain; position/velocity/head/point-at are quantized.
    fn apply_delta(&mut self, delta: &pulse::PlayerStateDeltaTier0) {
        if let Some(parcel) = delta.parcel_index {
            self.parcel_index = parcel;
        }
        if let Some(x) = delta.position_x_dequantized() {
            self.position.x = x;
        }
        if let Some(y) = delta.position_y_dequantized() {
            self.position.y = y;
        }
        if let Some(z) = delta.position_z_dequantized() {
            self.position.z = z;
        }
        if let Some(x) = delta.velocity_x_dequantized() {
            self.velocity.x = x;
        }
        if let Some(y) = delta.velocity_y_dequantized() {
            self.velocity.y = y;
        }
        if let Some(z) = delta.velocity_z_dequantized() {
            self.velocity.z = z;
        }
        if let Some(rotation_y) = delta.rotation_y_dequantized() {
            self.rotation_y = rotation_y;
        }
        if let Some(movement_blend) = delta.movement_blend_dequantized() {
            self.movement_blend = movement_blend;
        }
        if let Some(slide_blend) = delta.slide_blend_dequantized() {
            self.slide_blend = slide_blend;
        }
        if let Some(head_yaw) = delta.head_yaw_dequantized() {
            self.head_yaw = Some(head_yaw);
        }
        if let Some(head_pitch) = delta.head_pitch_dequantized() {
            self.head_pitch = Some(head_pitch);
        }
        if let Some(state_flags) = delta.state_flags {
            self.state_flags = state_flags;
        }
        if let Some(glide_state) = delta.glide_state {
            self.glide_state = glide_state;
        }
        if let Some(jump_count) = delta.jump_count {
            self.jump_count = jump_count;
        }
        if let Some(x) = delta.point_at_x_dequantized() {
            self.point_at.x = x;
        }
        if let Some(y) = delta.point_at_y_dequantized() {
            self.point_at.y = y;
        }
        if let Some(z) = delta.point_at_z_dequantized() {
            self.point_at.z = z;
        }
    }
}

/// The message a full state came in. It decides what the state may replace, and what it announces.
enum FullKind {
    /// A `PlayerStateFull`. Replaces a state of a lower sequence.
    Refresh,
    /// A `TeleportPerformed`, with the realm it puts the subject in. Replaces as `Refresh` does.
    Teleport(String),
    /// An `EmoteStarted` or `EmoteStopped`. Replaces a state of the same sequence too: when the
    /// server has evicted the snapshot for the sequence a delta or a teleport already carried, the
    /// emote event reuses it, and its state is the authoritative one.
    Emote,
}

/// Owns all Pulse-specific sliding-window state. Single-threaded; lives inside the Pulse transport.
pub struct PulseDecoder {
    grid: PulseParcelGrid,
    subjects: HashMap<u32, Subject>,
    /// The subject held for each wallet. Both servers disconnect a wallet's older session once a
    /// newer one authenticates, though the older one's `PlayerLeft` can arrive after the newer
    /// one's join, so a join replaces the subject held for its wallet under another id.
    wallets: HashMap<Address, u32>,
    /// Subjects with an outstanding `Resync`. Only sequence progress releases the request gate;
    /// if a newer observed destination is still missing, recovery starts another request from
    /// the advanced baseline. Stale states and equal-sequence emotes preserve the gate. A join,
    /// leave or `reset` also releases it. Each subject keeps a retry deadline, so a full outbound
    /// queue or an unanswered request cannot leave a stopped peer stranded. No entry outlives
    /// its subject.
    pending_resync: HashMap<u32, ResyncRetry>,
    /// The decoder's clock while it handles a message: helpers schedule initial recovery and
    /// time probe replies from it. The connection pump passes its own time to `retry_resyncs`.
    resync_now: Instant,
    /// When the transport read the message being handled: the receive time of the states it
    /// carries, and nothing else. Scheduling from it would make a message read long before its
    /// drain retry its first `Resync` at once.
    received_at: Instant,
    /// The message being handled came on the reliable stream, as a probe's reply does.
    received_reliable: bool,
    next_resync_order: u64,
    /// Server ticks are `u32` milliseconds since the Pulse server started, so they roll over after
    /// ~49.7 days of server uptime. The newest raw tick seen, and the number of milliseconds to
    /// add to it (a multiple of 2^32) to keep the emitted timestamps monotonic across rollovers.
    newest_tick: Option<u32>,
    tick_epoch_ms: u64,
    /// Bumped by [`Self::reset`], which every new connection follows; the session keeps this
    /// decoder across them all, so a server change is a new connection too.
    clock_epoch: u32,
}

impl PulseDecoder {
    pub fn new(grid: PulseParcelGrid) -> Self {
        Self {
            grid,
            subjects: HashMap::new(),
            wallets: HashMap::new(),
            pending_resync: HashMap::new(),
            resync_now: Instant::now(),
            received_at: Instant::now(),
            received_reliable: false,
            next_resync_order: 0,
            newest_tick: None,
            tick_epoch_ms: 0,
            clock_epoch: 0,
        }
    }

    /// Decode one server message, advancing per-subject state and emitting downstream events.
    /// Received now, as a datagram: the connection pump hands the transport's own stamp and
    /// channel to [`Self::handle_received`].
    pub fn handle(&mut self, msg: pulse::ServerMessage) -> Vec<PulseEvent> {
        self.handle_at(msg, Instant::now())
    }

    /// [`Self::handle`] at `now` on the connection's monotonic clock, which schedules any resync
    /// the message starts, for a caller that keeps its own clock.
    pub fn handle_at(&mut self, msg: pulse::ServerMessage, now: Instant) -> Vec<PulseEvent> {
        self.handle_received(msg, now, now, false)
    }

    /// [`Self::handle_at`] for a message the transport read at `received_at`, which only the
    /// receipts of its states carry, off the reliable stream or as a datagram: only a delta that
    /// came reliably answers a probe.
    pub fn handle_received(
        &mut self,
        msg: pulse::ServerMessage,
        now: Instant,
        received_at: Instant,
        reliable: bool,
    ) -> Vec<PulseEvent> {
        self.resync_now = now;
        self.received_at = received_at;
        self.received_reliable = reliable;
        use pulse::server_message::Message;

        let Some(message) = msg.message else {
            return Vec::new();
        };

        match message {
            Message::Handshake(h) => vec![PulseEvent::Connected {
                success: h.success,
                error: h.error,
            }],
            Message::PlayerJoined(j) => self.on_joined(j),
            Message::PlayerLeft(l) => self.on_left(l.subject_id),
            Message::PlayerStateFull(f) => self.on_full(
                f.subject_id,
                f.sequence,
                f.server_tick,
                f.state,
                FullKind::Refresh,
            ),
            // Teleport / emote start / stop all piggyback full state; treat them as a full refresh
            // so the subject's position never goes stale, then (for emotes) emit the emote event so
            // the avatar pipeline plays/stops it. Order: movement first so the position is current
            // before the emote starts. Teleport is flagged so foreign dynamics snaps rather than
            // interpolates across the jump.
            Message::Teleported(t) => {
                // The one message that can move a peer between realms, and the only one after the
                // join that states which realm it is in.
                self.on_full(
                    t.subject_id,
                    t.sequence,
                    t.server_tick,
                    t.state,
                    FullKind::Teleport(t.realm),
                )
            }
            Message::EmoteStarted(e) => self.on_emote_started(e),
            Message::EmoteStopped(e) => self.on_emote_stopped(e),
            Message::PlayerStateDelta(d) => self.on_delta(d),
            Message::PlayerProfileVersionAnnounced(p) => self.on_profile(p.subject_id, p.version),
            // The server's v4 handshake, batched deltas and application relay are not on this
            // client's wire yet; they are ignored rather than failing the stream.
            Message::PlayerStateDeltaBatch(_)
            | Message::PlayerStateDeltaBatchBaseline(_)
            | Message::ApplicationJoinResult(_)
            | Message::ApplicationPeerJoined(_)
            | Message::ApplicationPeerLeft(_)
            | Message::ApplicationData(_)
            | Message::ApplicationSendFailed(_) => Vec::new(),
        }
    }

    fn on_joined(&mut self, joined: pulse::PlayerJoined) -> Vec<PulseEvent> {
        let Some(full) = joined.state else {
            return Vec::new();
        };
        let Some(state) = full.state else {
            return Vec::new();
        };
        let Ok(address) = joined.user_id.parse::<Address>() else {
            bevy::log::warn!(
                "pulse: PlayerJoined with unparseable user_id {:?}",
                joined.user_id
            );
            return Vec::new();
        };

        // The server has handed the id to another wallet: the subject that held it is gone.
        let held_wallet = self.subjects.get(&full.subject_id).map(|held| held.wallet);
        let mut events = match held_wallet {
            Some(wallet) if wallet != address => self.on_left(full.subject_id),
            _ => Vec::new(),
        };
        // A newer session of a wallet held under another id: that subject's session is already
        // gone (`wallets`).
        let replaced = match self.wallets.insert(address, full.subject_id) {
            Some(previous) if previous != full.subject_id => {
                self.pending_resync.remove(&previous);
                self.subjects.remove(&previous)
            }
            _ => None,
        };

        let baseline = SubjectState::from_player_state(&state);
        let movement = self.to_movement(&baseline);
        let joined_at = self.tick_secs(full.server_tick);
        let realm: Arc<str> = Arc::from(joined.realm.as_str());
        // A newcomer in another realm: the wallet leaves the replaced subject's, and its emote
        // goes with it.
        let elsewhere = replaced
            .as_ref()
            .is_some_and(|previous| previous.realm != realm);
        if elsewhere {
            events.push(PulseEvent::Left { address });
        }
        self.subjects.insert(
            full.subject_id,
            Subject {
                wallet: address,
                realm: realm.clone(),
                profile_version: joined.profile_version,
                joined_at,
                last_seq: full.sequence,
                last_tick: full.server_tick,
                baseline,
                emote: EmoteTrack::default(),
                pending_delta: None,
                latest_pending_seq: full.sequence,
                probed_at: None,
                last_probe: None,
                heard_at: self.received_at,
            },
        );
        self.pending_resync.remove(&full.subject_id);

        events.extend([
            PulseEvent::Joined {
                subject_id: full.subject_id,
                address,
                profile_version: joined.profile_version,
                parcel: self.grid.parcel_coords(Vec3::new(
                    movement.position_x,
                    movement.position_y,
                    movement.position_z,
                )),
                realm: realm.clone(),
            },
            PulseEvent::Movement {
                address,
                movement: Box::new(movement),
                realm: realm.clone(),
                // A newly observed subject starts a fresh pose even if a room kept this
                // wallet's avatar entity through the Pulse departure.
                teleport: held_wallet != Some(address),
                timestamp: joined_at,
                receipt: self.receipt(PulseSampleKind::Join, full.sequence, self.received_at),
            },
        ]);
        // The avatar may be playing the replaced subject's emote, and this one has none yet.
        if replaced.is_some_and(|previous| !elsewhere && previous.emote.active.is_some()) {
            events.push(PulseEvent::EmoteStop {
                address,
                completed: false,
                realm,
            });
        }
        events
    }

    /// A leave for an id not held, such as a subject a newer join of its wallet replaced, is
    /// ignored.
    fn on_left(&mut self, subject_id: u32) -> Vec<PulseEvent> {
        self.pending_resync.remove(&subject_id);
        let Some(leaver) = self.subjects.remove(&subject_id) else {
            return Vec::new();
        };
        self.wallets.remove(&leaver.wallet);
        vec![PulseEvent::Left {
            address: leaver.wallet,
        }]
    }

    /// The emote playing on `wallet`'s avatar, by urn, as its subject's emote track holds it:
    /// `None` when the wallet is not held, `Some(None)` when it plays none. For the debug panel.
    fn emote_of(&self, wallet: Address) -> Option<Option<&str>> {
        let subject = self.subjects.get(self.wallets.get(&wallet)?)?;
        Some(subject.emote.active.as_ref().map(|(urn, _)| urn.as_str()))
    }

    /// Replace a known subject's baseline from a server-supplied full state, if it is newer than the
    /// one held: a higher sequence, or for an emote event an equal one too ([`FullKind`]). Older
    /// states preserve the baseline, realm and outstanding resync without emitting events.
    /// Sequence progress, including a buffered replay, releases the request gate and requests
    /// any still-missing destination from the advanced baseline. Unknown subjects are dropped:
    /// full state carries no wallet, so without a prior `PlayerJoined` we can't address it.
    fn on_full(
        &mut self,
        subject_id: u32,
        sequence: u32,
        server_tick: u32,
        state: Option<pulse::PlayerState>,
        kind: FullKind,
    ) -> Vec<PulseEvent> {
        let Some(state) = state else {
            return Vec::new();
        };
        let Some(subject) = self.subjects.get_mut(&subject_id) else {
            return Vec::new();
        };

        // A silent subject's server answers a probe with its current state, at the sequence held.
        subject.probed_at = None;
        let previous_seq = subject.last_seq;
        let newer = match kind {
            FullKind::Refresh | FullKind::Teleport(_) => sequence > subject.last_seq,
            FullKind::Emote => sequence >= subject.last_seq,
        };
        if !newer {
            return Vec::new();
        }

        subject.baseline = SubjectState::from_player_state(&state);
        subject.last_seq = sequence;
        subject.last_tick = server_tick;
        subject.heard_at = self.received_at;
        let teleport = matches!(kind, FullKind::Teleport(_));
        // Only a teleport carries one, and only then can it differ.
        let changed_realm = match kind {
            FullKind::Teleport(realm) if &*subject.realm != realm.as_str() => {
                subject.realm = Arc::from(realm.as_str());
                true
            }
            _ => false,
        };
        let address = subject.wallet;
        let realm = subject.realm.clone();
        let replayed = subject.replay_pending_delta();
        let tick = subject.last_tick;
        let seq = subject.last_seq;
        if subject.last_seq > previous_seq {
            self.pending_resync.remove(&subject_id);
        }
        let movement = self.to_movement_for(subject_id);
        // A teleport stays one when a held delta lands on it: the discontinuity matters more
        // than the age of the delta's tick.
        let sample_kind = match (teleport, replayed) {
            (true, _) => PulseSampleKind::Teleport,
            (false, true) => PulseSampleKind::Replay,
            (false, false) => PulseSampleKind::Full,
        };
        // Entering a realm is announced like a first sighting: an observer there filtered out
        // whatever it was sent while the subject was elsewhere, and the server won't re-announce a
        // subject it already has in view.
        let mut events = Vec::with_capacity(2);
        if changed_realm {
            events.push(self.joined_event(subject_id, &movement));
        }
        events.push(PulseEvent::Movement {
            address,
            movement: Box::new(movement),
            realm,
            teleport,
            timestamp: self.tick_secs(tick),
            receipt: self.receipt(sample_kind, seq, self.received_at),
        });
        events.extend(self.resync_buffered_delta(subject_id));
        events
    }

    /// An emote event's state refreshes the baseline as any full state does, but the emote itself is
    /// judged by [`EmoteTrack`] alone: a state too old to replace the baseline still starts the emote
    /// if the emote events themselves say it is news.
    fn on_emote_started(&mut self, e: pulse::EmoteStarted) -> Vec<PulseEvent> {
        let mut events = self.on_full(
            e.subject_id,
            e.sequence,
            e.server_tick,
            e.player_state,
            FullKind::Emote,
        );
        if let Some(subject) = self.subjects.get_mut(&e.subject_id) {
            if subject.emote.start(e.sequence, &e.emote_id, e.mask) {
                events.push(PulseEvent::EmoteStart {
                    address: subject.wallet,
                    urn: e.emote_id,
                    tick: e.server_tick,
                    realm: subject.realm.clone(),
                    mask: e.mask,
                });
            }
        }
        events
    }

    fn on_emote_stopped(&mut self, e: pulse::EmoteStopped) -> Vec<PulseEvent> {
        let mut events = self.on_full(
            e.subject_id,
            e.sequence,
            e.server_tick,
            e.player_state,
            FullKind::Emote,
        );
        if let Some(subject) = self.subjects.get_mut(&e.subject_id) {
            if subject.emote.stop(e.sequence) {
                events.push(PulseEvent::EmoteStop {
                    address: subject.wallet,
                    completed: e.reason == pulse::EmoteStopReason::Completed as i32,
                    realm: subject.realm.clone(),
                });
            }
        }
        events
    }

    fn on_delta(&mut self, delta: pulse::PlayerStateDeltaTier0) -> Vec<PulseEvent> {
        let Some(subject) = self.subjects.get(&delta.subject_id) else {
            // Not held. Either its `PlayerJoined`, reliable and carrying the full state, is still
            // on its way, or it has left, or a newer join of its wallet replaced it, and this delta
            // arrived after that (the two channels keep no order between them), and the server
            // answers nothing for a subject out of our view. A resync is no use either way, so the
            // delta is dropped.
            return Vec::new();
        };

        // Already have this (e.g. a reliable resync retransmit of a seq we applied unreliably).
        if delta.new_seq <= subject.last_seq || delta.new_seq <= delta.baseline_seq {
            return Vec::new();
        }
        let joined_at = subject.joined_at;
        if self.tick_secs(delta.server_tick) < joined_at {
            return Vec::new();
        }
        let subject = self.subjects.get_mut(&delta.subject_id).unwrap();

        // A reliable baseline may still be in flight. Keep one future update to chain when it
        // arrives; request a resync too, since the gap may be genuine packet loss.
        if delta.baseline_seq > subject.last_seq {
            let subject_id = delta.subject_id;
            subject.latest_pending_seq = subject.latest_pending_seq.max(delta.new_seq);
            if subject.pending_delta.as_ref().is_none_or(|held| {
                delta.baseline_seq < held.baseline_seq
                    || (delta.baseline_seq == held.baseline_seq && delta.new_seq > held.new_seq)
            }) {
                subject.pending_delta = Some(delta);
            }
            let known_seq = subject.last_seq;
            return self.request_resync(subject_id, known_seq);
        }
        // A delayed reply may start behind us yet advertise a newer destination. Its mask is
        // relative to the old baseline, so ask again from our current state without applying it.
        if delta.baseline_seq < subject.last_seq {
            subject.latest_pending_seq = subject.latest_pending_seq.max(delta.new_seq);
            let known_seq = subject.last_seq;
            return self.request_resync(delta.subject_id, known_seq);
        }

        // Back on track, whether this is the next in line or the reply to the resync. Taken as
        // the reply while a request is out, or while a recent probe is out and it came reliably:
        // either way it did not come in the regular stream. The regular stream's deltas come as
        // datagrams, so one late for this subject alone, arriving after the probe went, stays
        // regular.
        let now = self.resync_now;
        let probed = subject
            .probed_at
            .take()
            .is_some_and(|at| now.saturating_duration_since(at) <= PROBE_REPLY_WINDOW)
            && self.received_reliable;
        let answers_resync = self.pending_resync.remove(&delta.subject_id).is_some() || probed;
        subject.apply_delta(&delta);
        subject.heard_at = self.received_at;
        let sample_kind = if subject.replay_pending_delta() {
            PulseSampleKind::Replay
        } else if answers_resync {
            PulseSampleKind::ResyncReply
        } else {
            PulseSampleKind::Delta
        };
        let tick = subject.last_tick;
        let seq = subject.last_seq;
        let address = subject.wallet;
        let realm = subject.realm.clone();
        let movement = self.to_movement_for(delta.subject_id);
        let mut events = vec![PulseEvent::Movement {
            address,
            movement: Box::new(movement),
            realm,
            teleport: false,
            timestamp: self.tick_secs(tick),
            receipt: self.receipt(sample_kind, seq, self.received_at),
        }];
        events.extend(self.resync_buffered_delta(delta.subject_id));
        events
    }

    /// Only an admitted request yields its place to subjects whose outbound queue was full.
    pub fn resync_sent(&mut self, subject_id: u32) {
        if let Some(retry) = self.pending_resync.get_mut(&subject_id) {
            retry.admission_order = self.next_resync_order;
            self.next_resync_order += 1;
        }
    }

    /// A response can advance the baseline without reaching the latest observed destination.
    /// Request that remaining gap from the new baseline. Its retry deadline survives a rejected
    /// enqueue or a missing answer, independently of later movement packets.
    fn resync_buffered_delta(&mut self, subject_id: u32) -> Vec<PulseEvent> {
        let Some(subject) = self.subjects.get(&subject_id) else {
            return Vec::new();
        };
        if subject.last_seq < subject.latest_pending_seq {
            self.request_resync(subject_id, subject.last_seq)
        } else {
            Vec::new()
        }
    }

    /// Retry unanswered or unqueued requests on the connection's monotonic clock. A late poll
    /// makes one attempt per subject and schedules from `now`, without catching up missed ticks.
    pub fn retry_resyncs(&mut self, now: Instant) -> Vec<PulseEvent> {
        let mut due = Vec::new();
        let subjects = &self.subjects;
        self.pending_resync.retain(|subject_id, retry| {
            let Some(subject) = subjects.get(subject_id) else {
                return false;
            };
            // Sequence progress cancels recovery before scheduling any remaining gap.
            debug_assert!(subject.last_seq < subject.latest_pending_seq);
            if subject.last_seq >= subject.latest_pending_seq {
                return false;
            }
            if now >= retry.retry_at {
                retry.delay = (retry.delay * 2).min(RESYNC_RETRY_MAX);
                retry.retry_at = now + retry.delay;
                due.push((
                    retry.admission_order,
                    pulse::ResyncRequest {
                        subject_id: *subject_id,
                        known_seq: subject.last_seq,
                    },
                ));
            }
            true
        });
        due.sort_unstable_by_key(|(order, _)| *order);
        due.into_iter()
            .map(|(_, request)| PulseEvent::Resync(request))
            .collect()
    }

    /// A `Resync` for `subject_id`, unless one is already waiting on its answer.
    fn request_resync(&mut self, subject_id: u32, known_seq: u32) -> Vec<PulseEvent> {
        if !self.subjects.contains_key(&subject_id) {
            return Vec::new();
        }
        let std::collections::hash_map::Entry::Vacant(entry) =
            self.pending_resync.entry(subject_id)
        else {
            return Vec::new();
        };
        // The deadline survives a full outbound queue as well as an unanswered sent request.
        entry.insert(ResyncRetry {
            retry_at: self.resync_now + RESYNC_RETRY_INITIAL,
            delay: RESYNC_RETRY_INITIAL,
            admission_order: self.next_resync_order,
        });
        self.next_resync_order += 1;
        vec![PulseEvent::Resync(pulse::ResyncRequest {
            subject_id,
            known_seq,
        })]
    }

    /// One `Resync` for `wallet`'s subject from the state held, to learn whether a silent subject
    /// has a newer state the unreliable stream lost: the server answers with a delta when it has
    /// one, sent reliably, and that delta, if within [`PROBE_REPLY_WINDOW`], comes out as a
    /// [`PulseSampleKind::ResyncReply`]; otherwise with its current full state. No retry is
    /// scheduled: unlike a gap, nothing is known to be missing.
    ///
    /// `seq` is the sequence of the newest state the caller holds. `None` when:
    /// - the wallet is not held, or a recovery request is already out for it;
    /// - a newer state came in after `seq`, which ends the silence;
    /// - the silence at this sequence was probed already, or the subject's last probe went less
    ///   than [`PROBE_MIN_GAP`] ago;
    /// - nothing has come from anyone since the subject's newest state, for less than
    ///   [`LINK_SILENCE_HOLD`].
    ///
    /// `now` reads the clock `handle_at` is given. Nothing is recorded until the caller sent the
    /// request ([`Self::probe_sent`]).
    pub fn probe_at(
        &self,
        wallet: Address,
        seq: u32,
        now: Instant,
    ) -> Option<pulse::ResyncRequest> {
        let subject_id = *self.wallets.get(&wallet)?;
        let subject = self.subjects.get(&subject_id)?;
        let asked = subject.last_probe.is_some_and(|(at, asked_seq)| {
            asked_seq == subject.last_seq || now.saturating_duration_since(at) < PROBE_MIN_GAP
        });
        let link_silent = self.received_at <= subject.heard_at
            && now.saturating_duration_since(subject.heard_at) < LINK_SILENCE_HOLD;
        if subject.last_seq != seq
            || asked
            || link_silent
            || self.pending_resync.contains_key(&subject_id)
        {
            return None;
        }
        Some(pulse::ResyncRequest {
            subject_id,
            known_seq: subject.last_seq,
        })
    }

    /// A [`Self::probe_at`] request went out at `now`: its reply is awaited, and the silence it asked
    /// about is not asked about again.
    pub fn probe_sent(&mut self, subject_id: u32, now: Instant) {
        if let Some(subject) = self.subjects.get_mut(&subject_id) {
            subject.probed_at = Some(now);
            subject.last_probe = Some((now, subject.last_seq));
        }
    }

    /// The receipt of a state of `kind` at `seq`, read by the transport at `received_at`.
    fn receipt(&self, kind: PulseSampleKind, seq: u32, received_at: Instant) -> PulseReceipt {
        PulseReceipt {
            kind,
            seq,
            clock_epoch: self.clock_epoch,
            received_at,
        }
    }

    fn on_profile(&mut self, subject_id: u32, version: i32) -> Vec<PulseEvent> {
        match self.subjects.get_mut(&subject_id) {
            Some(subject) => {
                subject.profile_version = version;
                vec![PulseEvent::ProfileVersion {
                    address: subject.wallet,
                    version,
                    realm: subject.realm.clone(),
                }]
            }
            None => Vec::new(),
        }
    }

    /// The wallets whose subject has an emote playing.
    pub(crate) fn emoting(&self) -> Vec<Address> {
        self.subjects
            .values()
            .filter(|subject| subject.emote.active.is_some())
            .map(|subject| subject.wallet)
            .collect()
    }

    /// Forget every subject and return each wallet that was held, once. For a new connection: the
    /// server starts it with an empty view set and re-announces everyone, and the ids it hands out
    /// are its own, so nothing from the previous connection can be trusted — least of all the
    /// promise that a `PlayerLeft` would have arrived for anyone who left while the link was down.
    /// Nor is any resync still waiting on its answer: that request went to the connection that is
    /// gone, and the new one has to be able to ask again. A new clock epoch starts: the next
    /// connection's server need not be this one, nor its ticks comparable.
    pub fn reset(&mut self) -> Vec<Address> {
        self.subjects.clear();
        self.pending_resync.clear();
        self.clock_epoch = self.clock_epoch.wrapping_add(1);
        let mut wallets: Vec<Address> = self.wallets.drain().map(|(wallet, _)| wallet).collect();
        wallets.sort_unstable();
        wallets
    }

    /// Re-emit the join + last known state of every subject the server placed in `realm`, as if
    /// they had just been announced. The server keeps its per-observer view of a subject across the
    /// observer's own realm change and only sends `PlayerJoined` on first sight, so a return to a
    /// realm within its stale-view window brings no announcement at all; but it does send a
    /// `PlayerLeft` for anyone dropped from that view, and every message reaches this decoder, so a
    /// subject still held here is still held there. The baselines match too — deltas are diffed
    /// from the last state the server sent us — so the first delta after the return corrects a
    /// replayed position rather than fighting it. Flagged as a teleport: the state is a snapshot,
    /// not travel. Subjects tagged with other realms stay as they are, untouched.
    pub fn replay(&mut self, realm: &str) -> Vec<PulseEvent> {
        let mut ids: Vec<u32> = self
            .subjects
            .iter()
            .filter(|(_, subject)| &*subject.realm == realm)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();

        // Nothing was read: the states are held ones, announced again now.
        let now = Instant::now();
        let mut events = Vec::with_capacity(ids.len() * 2);
        for id in ids {
            let subject = &self.subjects[&id];
            let address = subject.wallet;
            let realm = subject.realm.clone();
            let last_tick = subject.last_tick;
            let seq = subject.last_seq;
            let movement = self.to_movement(&subject.baseline);
            events.push(self.joined_event(id, &movement));
            events.push(PulseEvent::Movement {
                address,
                movement: Box::new(movement),
                realm,
                teleport: true,
                timestamp: self.tick_secs(last_tick),
                receipt: self.receipt(PulseSampleKind::Join, seq, now),
            });
        }
        events
    }

    /// A `Joined` for a held subject, from its stored identity and `movement` (its converted
    /// baseline).
    fn joined_event(&self, subject_id: u32, movement: &rfc4::Movement) -> PulseEvent {
        let subject = &self.subjects[&subject_id];
        PulseEvent::Joined {
            subject_id,
            address: subject.wallet,
            profile_version: subject.profile_version,
            parcel: self.grid.parcel_coords(Vec3::new(
                movement.position_x,
                movement.position_y,
                movement.position_z,
            )),
            realm: subject.realm.clone(),
        }
    }

    /// Convenience: convert an already-stored subject baseline.
    fn to_movement_for(&self, subject_id: u32) -> rfc4::Movement {
        self.to_movement(&self.subjects[&subject_id].baseline)
    }

    /// A server tick (absolute milliseconds) as seconds, unwrapped across the `u32` rollover. `f64`
    /// throughout — see [`PulseEvent::Movement`]'s `timestamp`.
    fn tick_secs(&mut self, server_tick: u32) -> f64 {
        let Some(newest) = self.newest_tick else {
            self.newest_tick = Some(server_tick);
            return server_tick as f64 / 1000.0;
        };
        // Wrapping difference against the newest tick seen: anything less than half the range
        // ahead is forward progress (including across the rollover); the rest are reordered or
        // stale packets from before it.
        let delta = server_tick.wrapping_sub(newest) as i32;
        let newest = if delta >= 0 {
            if server_tick < newest {
                self.tick_epoch_ms += 1 << 32;
            }
            self.newest_tick = Some(server_tick);
            server_tick
        } else {
            newest
        };
        let newest_ms = (self.tick_epoch_ms + newest as u64) as i64;
        (newest_ms + delta.min(0) as i64) as f64 / 1000.0
    }

    /// Reconstruct an `rfc4::Movement` from a subject's float baseline. Position is parcel-decoded
    /// to world; `state_flags` is unpacked into the rfc4 bool fields; the animation rider is left
    /// empty (it arrives over LiveKit).
    fn to_movement(&self, state: &SubjectState) -> rfc4::Movement {
        let world = self
            .grid
            .decode_to_world(state.parcel_index, state.position);
        let velocity = state.velocity;
        let point_at = state.point_at;
        let flags = state.state_flags;

        rfc4::Movement {
            // Pulse has no client-side send timestamp; the unified server clock (ms→s) is
            // monotonic per subject, which is what the interpolator needs.
            // The Pulse server tick rides `PulseEvent::Movement::timestamp` as an `f64`; this
            // proto float is too narrow to hold it (see there). Left at 0: nothing reads it on
            // this path, and the LiveKit path sets its own sender-clock value.
            timestamp: 0.0,
            position_x: world.x,
            position_y: world.y,
            position_z: world.z,
            velocity_x: velocity.x,
            velocity_y: velocity.y,
            velocity_z: velocity.z,
            movement_blend_value: state.movement_blend,
            slide_blend_value: state.slide_blend,
            is_grounded: flag(flags, pulse::PlayerAnimationFlags::Grounded),
            // No Pulse equivalent: single jumps are inferred downstream from jump_count / velocity.
            is_jumping: false,
            is_long_jump: flag(flags, pulse::PlayerAnimationFlags::LongJump),
            is_long_fall: flag(flags, pulse::PlayerAnimationFlags::LongFall),
            is_falling: flag(flags, pulse::PlayerAnimationFlags::Falling),
            is_stunned: flag(flags, pulse::PlayerAnimationFlags::Stunned),
            rotation_y: state.rotation_y,
            is_emoting: false,
            // Pulse carries no teleport hint; the interpolator treats every update as continuous.
            is_instant: false,
            jump_count: state.jump_count,
            // Pulse GlideState and rfc4 GlideState share identical enum values.
            glide_state: state.glide_state,
            point_at_x: point_at.x,
            point_at_y: point_at.y,
            point_at_z: point_at.z,
            is_pointing_at: flag(flags, pulse::PlayerAnimationFlags::PointingAt),
            head_ik_yaw_enabled: flag(flags, pulse::PlayerAnimationFlags::HeadYaw),
            head_ik_pitch_enabled: flag(flags, pulse::PlayerAnimationFlags::HeadPitch),
            // Head angles are quantized over the unsigned [0, 360] range, so the sender wraps
            // negatives (via `rem_euclid`); undo that to the signed range the head-IK consumer
            // expects (pitch especially — it's clamped to ±cone, not wrapped).
            head_yaw: state.head_yaw.map(signed_angle).unwrap_or(0.0),
            head_pitch: state.head_pitch.map(signed_angle).unwrap_or(0.0),
            scene_driven_animation: None,
            // Every Pulse position is on the grid: a full state, a join and a teleport carry
            // the `PlayerState` a delta's fields are quantized as.
            position_precision: Some(rfc4::PositionPrecision {
                x: pulse::PlayerStateDeltaTier0::position_x_step() * 0.5,
                y: pulse::PlayerStateDeltaTier0::position_y_step() * 0.5,
                z: pulse::PlayerStateDeltaTier0::position_z_step() * 0.5,
            }),
        }
    }
}

fn flag(flags: u32, f: pulse::PlayerAnimationFlags) -> bool {
    flags & (f as u32) != 0
}

/// Map a dequantized head angle from the wire's unsigned [0, 360) range back to the signed
/// (-180, 180] range the head-IK consumer works in. Inverse of the sender's `rem_euclid(360)`.
fn signed_angle(deg: f32) -> f32 {
    if deg > 180.0 {
        deg - 360.0
    } else {
        deg
    }
}

/// Inverse of [`PulseDecoder::to_movement`]: pack a locally-built [`rfc4::Movement`] into the Pulse
/// [`PlayerState`] we send. World position is split into `parcel_index` + in-parcel local; the rfc4
/// bool fields are folded back into `state_flags`; head yaw/pitch and point-at ride only when their
/// enable flag is set (matching Unity's `WritePlayerState`). Fields with no Pulse equivalent
/// (`is_jumping`, `is_emoting`, `scene_driven_animation`) are dropped — animation stays on LiveKit.
/// `None` outside the parcel grid: the server would refuse the input for good.
pub fn from_movement(
    movement: &rfc4::Movement,
    grid: &PulseParcelGrid,
) -> Option<pulse::PlayerState> {
    let world = Vec3::new(
        movement.position_x,
        movement.position_y,
        movement.position_z,
    );
    let Some((parcel_index, local)) = grid.encode_to_parcel(world) else {
        warn_out_of_grid(OutOfGrid::Input, world);
        return None;
    };

    let mut state_flags = 0u32;
    let mut set = |on: bool, f: pulse::PlayerAnimationFlags| {
        if on {
            state_flags |= f as u32;
        }
    };
    set(movement.is_grounded, pulse::PlayerAnimationFlags::Grounded);
    set(movement.is_long_jump, pulse::PlayerAnimationFlags::LongJump);
    set(movement.is_long_fall, pulse::PlayerAnimationFlags::LongFall);
    set(movement.is_falling, pulse::PlayerAnimationFlags::Falling);
    set(movement.is_stunned, pulse::PlayerAnimationFlags::Stunned);
    set(
        movement.head_ik_yaw_enabled,
        pulse::PlayerAnimationFlags::HeadYaw,
    );
    set(
        movement.head_ik_pitch_enabled,
        pulse::PlayerAnimationFlags::HeadPitch,
    );
    set(
        movement.is_pointing_at,
        pulse::PlayerAnimationFlags::PointingAt,
    );

    use pulse::PlayerState as P;
    Some(pulse::PlayerState {
        parcel_index,
        position_x: P::position_x_quantized(local.x),
        position_y: P::position_y_quantized(local.y),
        position_z: P::position_z_quantized(local.z),
        velocity_x: P::velocity_x_quantized(movement.velocity_x),
        velocity_y: P::velocity_y_quantized(movement.velocity_y),
        velocity_z: P::velocity_z_quantized(movement.velocity_z),
        rotation_y: P::rotation_y_quantized(movement.rotation_y),
        movement_blend: P::movement_blend_quantized(movement.movement_blend_value),
        slide_blend: P::slide_blend_quantized(movement.slide_blend_value),
        // Head angles quantize over the unsigned [0, 360] range; wrap negatives so a left/up look
        // (negative yaw/pitch) doesn't clamp to 0. The receiver undoes this via `signed_angle`.
        head_yaw: movement
            .head_ik_yaw_enabled
            .then(|| P::head_yaw_quantized(movement.head_yaw.rem_euclid(360.0))),
        head_pitch: movement
            .head_ik_pitch_enabled
            .then(|| P::head_pitch_quantized(movement.head_pitch.rem_euclid(360.0))),
        state_flags,
        glide_state: movement.glide_state,
        jump_count: movement.jump_count,
        point_at_x: movement
            .is_pointing_at
            .then(|| P::point_at_x_quantized(movement.point_at_x)),
        point_at_y: movement
            .is_pointing_at
            .then(|| P::point_at_y_quantized(movement.point_at_y)),
        point_at_z: movement
            .is_pointing_at
            .then(|| P::point_at_z_quantized(movement.point_at_z)),
    })
}

/// How often a skipped out-of-grid send is logged.
const OUT_OF_GRID_LOG_INTERVAL: Duration = Duration::from_secs(10);

/// What a skipped out-of-grid send was; each kind is rate-limited on its own, so a stream of
/// skipped inputs never hides a skipped teleport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutOfGrid {
    Input,
    Teleport,
}

/// When each kind of skipped send was last logged.
#[derive(Default)]
pub(crate) struct OutOfGridLog([Option<Instant>; 2]);

impl OutOfGridLog {
    /// Whether a skip of `kind` at `now` is logged: at most once per [`OUT_OF_GRID_LOG_INTERVAL`].
    pub(crate) fn should_log(&mut self, kind: OutOfGrid, now: Instant) -> bool {
        let last = &mut self.0[kind as usize];
        if last.is_some_and(|last| now.duration_since(last) < OUT_OF_GRID_LOG_INTERVAL) {
            return false;
        }
        *last = Some(now);
        true
    }
}

/// Log a send skipped because `world` (DCL convention) is outside the parcel grid, at most once per
/// [`OUT_OF_GRID_LOG_INTERVAL`] for each kind: a player standing outside skips one every tick.
pub(crate) fn warn_out_of_grid(kind: OutOfGrid, world: Vec3) {
    static LOG: std::sync::Mutex<OutOfGridLog> = std::sync::Mutex::new(OutOfGridLog([None; 2]));
    let mut log = LOG.lock_ignore_poison();
    if log.should_log(kind, Instant::now()) {
        bevy::log::warn!("pulse: {kind:?} at {world} is outside the parcel grid; not sent as is");
    }
}

#[cfg(test)]
mod test;
