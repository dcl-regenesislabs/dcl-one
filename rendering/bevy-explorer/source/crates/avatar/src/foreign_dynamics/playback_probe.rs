//! What the self replica and the debug reports read of a remote avatar's playback.

use bevy::prelude::*;

use super::RemoteTimeline;
use crate::remote_timeline::{buffer::Point, curve::evaluate, delay::Tier};

/// One frame of a remote avatar's playback, as [`RemoteTimeline::probe`] reads it after the
/// playback systems ran.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlaybackProbe {
    /// The target delay behind the server's clock, seconds; `None` while none is measured yet.
    pub(crate) target_delay: Option<f64>,
    /// This frame's playhead, server seconds; `None` before the first state.
    pub(crate) t_play: Option<f64>,
    /// Server seconds played per real second this frame.
    pub(crate) rate: Option<f64>,
    /// The playhead jumped to its goal this frame instead of dilating.
    pub(crate) hard_reset: bool,
    /// The pose ran past the newest received state.
    pub(crate) extrapolating: Option<bool>,
    /// The correction still hidden under the drawn pose, metres.
    pub(crate) correction: Option<f32>,
    /// Points of the path kept.
    pub(crate) buffered: usize,
    /// The avatar plays at the far tier's cadence.
    pub(crate) far_tier: bool,
    /// The newest received state's server time, seconds.
    pub(crate) newest_server_secs: Option<f64>,
}

/// The points of the path around a remote avatar's playhead, and the corrections its pose
/// snapped, as the self replica's debug panel shows them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PlaybackView {
    /// The newest point at or before the playhead: the state the pose comes from.
    pub(crate) past: Option<Point>,
    /// The point after it: the state the pose goes to. `None` past the newest point.
    pub(crate) next: Option<Point>,
    /// Corrections the pose snapped rather than settled, since the avatar's playback started.
    pub(crate) snaps: u64,
}

impl RemoteTimeline {
    pub(crate) fn probe(&self) -> PlaybackProbe {
        PlaybackProbe {
            target_delay: self.target_delay(),
            t_play: self.step.map(|step| step.t_play),
            rate: self.step.map(|step| step.rate),
            hard_reset: self.step.is_some_and(|step| step.hard_reset),
            extrapolating: self.pose.map(|pose| pose.extrapolating),
            correction: self.pose.map(|pose| pose.offset.length()),
            buffered: self.buffer.points().len(),
            far_tier: self.cadence.tier() == Tier::Far,
            newest_server_secs: self.newest.map(|newest| newest.sample.server_secs),
        }
    }

    pub(crate) fn view(&self) -> PlaybackView {
        let points = self.buffer.points();
        let (past, next) = match self.step {
            Some(step) => {
                let after = points.partition_point(|point| point.s <= step.t_play);
                (
                    after.checked_sub(1).map(|i| points[i]),
                    points.get(after).copied(),
                )
            }
            None => (None, None),
        };
        PlaybackView {
            past,
            next,
            snaps: self.sampler.snaps(),
        }
    }

    /// The points of the path kept, oldest first: what the self replica's trajectory draws.
    pub(crate) fn points(&self) -> &[Point] {
        self.buffer.points()
    }

    /// The correction still hidden under this frame's drawn pose, metres: the pose is the path's
    /// position plus it. `None` before the first pose.
    pub(crate) fn correction_offset(&self) -> Option<Vec3> {
        self.pose.map(|pose| pose.offset)
    }

    /// Where the path through the kept points is at server time `t`, before any correction, as
    /// this avatar's playback draws it: its segments as the remote playback settings draw them,
    /// and held at the newest point past it when they do not extrapolate. `None` while nothing is
    /// kept.
    pub(crate) fn path_at(&self, t: f64) -> Option<Vec3> {
        let shaping = self.sampler.shaping();
        let points = self.buffer.points();
        let t = match points.last() {
            Some(last) if !shaping.extrapolate => t.min(last.s),
            _ => t,
        };
        evaluate(points, t, shaping.edge, shaping.reach).map(|pose| {
            if pose.extrapolating {
                pose.position + self.blocked
            } else {
                pose.position
            }
        })
    }
}

/// The Pulse clock's offset that every remote avatar on the Pulse connection plays by, for tests
/// that check what leaves it alone.
#[cfg(test)]
pub(crate) fn shared_pulse_theta(world: &bevy::prelude::World) -> Option<f64> {
    world.get_resource::<super::PulseClock>()?.floor.theta()
}
