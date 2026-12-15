//! The timing core of remote avatar playback: every remote avatar plays its received states on
//! the Pulse server's clock, a target delay behind the newest one.
//!
//! - [`ClockFloor`](clock::ClockFloor) (one per Pulse clock epoch, shared by every avatar; one
//!   per avatar for states without a receipt, on their sender's clock) estimates the offset of
//!   local time from server time as the lower envelope of receive time minus server time over
//!   recent regular deltas.
//! - [`DelayController`](delay::DelayController) (one per avatar) measures how long after a
//!   state's position was due to change the next delta arrived, keeps the target delay above a
//!   weighted mean of that, and moves the avatar's playhead toward `now − offset − delay` by time
//!   dilation. An avatar with nothing measured yet plays the set delay behind.
//! - [`SampleBuffer`](buffer::SampleBuffer) (one per avatar) keeps its received states in
//!   server-time order and resolves them into the points of its path.
//! - [`PoseSampler`](curve::PoseSampler) (one per avatar) reads that path at the playhead and
//!   hides corrections of the path under an offset that decays.
//! - [`StateSampler`](legacy_animation::StateSampler) (one per avatar) steps the movement state
//!   (grounded, the announced jump, air jump or glide, the take-off) as the playhead passes the
//!   points, and reads the sender's gait blend at the playhead.
//!
//! Plain arithmetic on seconds and vectors, no ECS: the receiver systems own the samples and
//! call in.

use bevy::math::Vec3;

pub(crate) mod buffer;
pub(crate) mod clock;
pub(crate) mod curve;
pub(crate) mod delay;
pub(crate) mod legacy_animation;

/// Why a sample was sent. Only a regular delta is stamped close to its send time; every other
/// kind can carry the server time of an older state (a standing player's full state can be
/// seconds old), so its receive time minus server time says nothing about the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleKind {
    /// A delta in the regular stream.
    Delta,
    /// A delta the server sent reliably to answer a resync request.
    ResyncReply,
    /// A full state: a first sighting in view, a tier promotion, a recovery.
    Full,
    Teleport,
    Join,
    /// A held delta applied once a full state supplied its baseline.
    Replay,
    /// A state stamped before the message that brought it, a later delta or the key its clip
    /// waited for: a point of the path that says nothing of when the stream's states arrive.
    Change,
}

/// The body pose of one received avatar state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pose {
    pub(crate) position: Vec3,
    /// The sender's velocity, m/s. `None` where the server sends none (the far tier) or the one
    /// it holds is stale.
    pub(crate) velocity: Option<Vec3>,
    /// Heading about +Y, radians.
    pub(crate) yaw: f32,
    pub(crate) grounded: bool,
    /// The sender's jump count as sent: a change is a jump impulse, an edge of the path.
    pub(crate) jump_count: u32,
    pub(crate) announced: legacy_animation::Announced,
    /// The sender's `movement_blend`, 0 to 3 over idle, walk, jog and run. `None` where the
    /// server sends none (the far tier).
    pub(crate) movement_blend: Option<f32>,
    /// The sender plays a movement animation, so its velocity is how the body moves, the ground
    /// it stands on included, and no gait is read from it.
    pub(crate) full_velocity: bool,
    /// Half the quantization step of the position on each axis: the true position lies within
    /// `position ± half_step`. Zero for an exact position.
    pub(crate) half_step: Vec3,
}

/// The timing of one received avatar state.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sample {
    /// Server time of the state, seconds: the Pulse `server_tick`, unwrapped.
    pub(crate) server_secs: f64,
    /// Local real time of the frame that decoded it, seconds. Real, not virtual, time: the
    /// network does not pause or clamp its frame delta.
    pub(crate) received_secs: f64,
    pub(crate) kind: SampleKind,
    /// Bumped on every Pulse reconnect or server change: server times of different epochs are
    /// not comparable.
    pub(crate) clock_epoch: u32,
    pub(crate) pose: Pose,
}

impl Sample {
    /// Whether the sample may feed the clock floor.
    fn feeds_statistics(&self) -> bool {
        self.kind == SampleKind::Delta
    }

    /// Whether the sample is of the regular stream or can stand in for a part of it that was
    /// lost: its arrival is when the stream's next state came. A join or a teleport is neither.
    fn continues_stream(&self) -> bool {
        matches!(
            self.kind,
            SampleKind::Delta | SampleKind::ResyncReply | SampleKind::Replay | SampleKind::Full
        )
    }
}

/// `angle` brought into `[−π, π)`, radians.
fn wrap_angle(angle: f32) -> f32 {
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}
