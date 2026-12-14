//! How another player's movement and locomotion animation reach this client, replayed on a virtual
//! clock: a scripted source player ([`source`]), the client's own sender ([`sender`]),
//! a model of the Pulse server's ticks ([`server`]), the network paths ([`link_sim`]) and
//! the Pulse decoder, then a [`Receiver`] that turns what arrives into the remote avatar's pose and
//! clip, frame by frame ([`rig`]). [`metrics`] compares the observer's recording with the source's.
//!
//! [`Receiver`] is the seam: what arrives in, one rendered frame out. The network model, the rig
//! and the metrics know nothing of how a receiver works, so any receiver is measured the same way;
//! [`current`] puts the client's own receive path behind it.
//!
//! A cell is one scenario under one set of network conditions. The tests in `cells` hold each cell
//! to the thresholds it should meet; a cell lists the measures the current receiver misses, each
//! with its recorded value, so every cell runs, and a new miss, a fixed one or a listed one grown
//! worse fails it.
//!
//! The clip player is a stand-in ([`Crossfade`]): it hands the pose from clip to clip linearly
//! over each selection's transition, as the avatar's animation transitions do, without loading any
//! clip.

mod cells;
mod current;
mod link_sim;
mod metrics;
mod rig;
mod sender;
mod server;
mod source;

use std::collections::BTreeMap;

use bevy::math::Vec3;
use collectibles::EmoteUrn;
use dcl_component::proto_components::kernel::comms::rfc4;
use link_sim::LinkSpec;

use crate::animate::{URN_DOUBLE_JUMP, URN_GLIDE, URN_IDLE, URN_JUMP, URN_RUN, URN_WALK};

/// The clip an avatar shows, as both sides name it. Jog and run are one clip: the velocity
/// fallback has one clip for both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Clip {
    Idle,
    Walk,
    Run,
    /// A jump's take-off, its fall and its landing: the velocity fallback plays one clip for all.
    Air,
    DoubleJump,
    Glide,
    /// A selection that names none of the clips above: never what the source plays.
    Other,
}

impl Clip {
    const ALL: [Clip; 7] = [
        Clip::Idle,
        Clip::Walk,
        Clip::Run,
        Clip::Air,
        Clip::DoubleJump,
        Clip::Glide,
        Clip::Other,
    ];

    /// The name the source's scene gives the clip, which rides the animation packet as its content
    /// hash.
    pub fn scene_name(self) -> &'static str {
        match self {
            Clip::Idle => "Idle",
            Clip::Walk => "Walk",
            Clip::Run => "Jog",
            Clip::Air => "Air",
            Clip::DoubleJump => "DoubleJump",
            Clip::Glide => "Glide",
            Clip::Other => "",
        }
    }

    fn of_scene_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .filter(|clip| *clip != Clip::Other)
            .find(|clip| clip.scene_name().eq_ignore_ascii_case(name))
    }

    /// The clip an observer's selection plays, from its urn: one of the engine's own clips that
    /// `animate` picks, or a scene clip, whose urn ends `{scene}-{content}-{loop}`.
    pub fn of_urn(urn: &EmoteUrn) -> Option<Self> {
        let engine = [
            (&*URN_IDLE, Clip::Idle),
            (&*URN_WALK, Clip::Walk),
            (&*URN_RUN, Clip::Run),
            (&*URN_JUMP, Clip::Air),
            (&*URN_DOUBLE_JUMP, Clip::DoubleJump),
            (&*URN_GLIDE, Clip::Glide),
        ];
        match engine.into_iter().find(|(engine, _)| *engine == urn) {
            Some((_, clip)) => Some(clip),
            None => urn
                .as_str()
                .rsplit(':')
                .next()?
                .split('-')
                .nth(1)
                .and_then(Clip::of_scene_name),
        }
    }
}

/// What reaches the observer's avatar from the network. The transports have done their own
/// decoding (the Pulse decoder has rebuilt the state from its deltas); nothing of the avatar's
/// receive path has run.
#[derive(Debug, Clone)]
pub enum Arrival {
    /// A movement state of the source, as the Pulse decoder hands it on: `timestamp` is the server
    /// tick in seconds, and `teleport` marks a discontinuity.
    Movement {
        movement: Box<rfc4::Movement>,
        timestamp: f64,
        teleport: bool,
    },
    /// A scene-driven animation packet of the source, as LiveKit delivers it.
    SceneAnim(rfc4::SceneDrivenAnimation),
}

/// One frame of the remote avatar as the observer renders it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemotePose {
    /// Engine space, metres.
    pub pos: Vec3,
    /// Radians about up, zero facing north (`-z`).
    pub yaw: f32,
    /// The clip the avatar plays and the transition it takes into it ([`Clip::Other`] when the
    /// selection names none of the source's clips); `None` while it has no selection.
    pub anim: Option<(Clip, f32)>,
}

/// A receive path for one remote player: what arrives in, one rendered frame out. Times are
/// seconds on the rig's clock.
pub trait Receiver {
    /// Hand over what arrived at `at`. Everything that arrives by a frame is handed over, in
    /// arrival order, before that frame.
    fn receive(&mut self, at: f64, arrival: Arrival);
    /// Render the frame at `now`. `None` while the avatar is not placed yet.
    fn frame(&mut self, now: f64) -> Option<RemotePose>;
}

/// The clip player stand-in: each clip's share of the pose. Playing a clip hands the pose to it
/// linearly over the transition, from the share it already had; the others give up theirs in
/// proportion. Shares always sum to one.
#[derive(Debug, Clone, Default)]
pub struct Crossfade {
    /// The shares when the running transition started.
    from: BTreeMap<Clip, f32>,
    target: Option<Clip>,
    duration: f32,
    elapsed: f32,
}

impl Crossfade {
    /// Start handing the pose to `clip` over `seconds`. Playing the clip already targeted keeps
    /// its transition.
    pub fn play(&mut self, clip: Clip, seconds: f32) {
        if self.target == Some(clip) {
            return;
        }
        self.from = self.weights();
        self.target = Some(clip);
        self.duration = seconds.max(0.0);
        self.elapsed = 0.0;
    }

    pub fn advance(&mut self, seconds: f32) {
        self.elapsed += seconds;
    }

    fn progress(&self) -> f32 {
        if self.duration <= 0.0 {
            1.0
        } else {
            (self.elapsed / self.duration).min(1.0)
        }
    }

    pub fn weights(&self) -> BTreeMap<Clip, f32> {
        let Some(target) = self.target else {
            return BTreeMap::new();
        };
        let p = self.progress();
        let mut weights: BTreeMap<Clip, f32> = self
            .from
            .iter()
            .filter(|(clip, _)| **clip != target)
            .map(|(clip, w)| (*clip, w * (1.0 - p)))
            .filter(|(_, w)| *w > 0.0)
            .collect();
        let start = self.from.get(&target).copied().unwrap_or(0.0);
        let start = if self.from.is_empty() { 1.0 } else { start };
        weights.insert(target, start + (1.0 - start) * p);
        weights
    }
}

/// The network between the source player and the observer. Each path is two hops, the source's
/// connection and the observer's, and `pulse` and `livekit` set each hop of their own path.
#[derive(Debug, Clone, Copy)]
pub struct Net {
    pub name: &'static str,
    pub pulse: LinkSpec,
    pub livekit: LinkSpec,
    /// Only the observer's hop stalls: everything sent to it from the first time to the second, in
    /// milliseconds of the run, and everything on its way that would arrive then, leaves together
    /// at its end (see [`LinkSpec::stall`]).
    pub observer_stall: Option<(f64, f64)>,
}

impl Net {
    const fn both(name: &'static str, spec: LinkSpec) -> Self {
        Self {
            name,
            pulse: spec,
            livekit: spec,
            observer_stall: None,
        }
    }

    /// Whether the conditions are clean enough for the stricter thresholds.
    pub fn clean(&self) -> bool {
        let quiet = |spec: &LinkSpec| spec.jitter_ms <= 10.0 && spec.loss == 0.0;
        quiet(&self.pulse) && quiet(&self.livekit) && self.observer_stall.is_none()
    }

    /// The mean time the Pulse path takes over both hops, seconds.
    pub fn pulse_delay(&self) -> f64 {
        2.0 * self.pulse.one_way_ms / 1000.0
    }

    /// N0: a clean path, 5 ms each hop.
    pub const N0: Net = Net::both("N0 clean", LinkSpec::delay(5.0));
    /// N1: 40 ± 10 ms each hop.
    pub const N1: Net = Net::both(
        "N1 40±10 ms",
        LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
    );
    /// N2, poor Wi-Fi: 80 ± 40 ms each hop, some reordering, 2 % lost in bursts.
    pub const N2: Net = Net::both(
        "N2 80±40 ms, reorder, 2% burst loss",
        LinkSpec {
            jitter_ms: 40.0,
            loss: 0.02,
            burst_len: 3.0,
            reorder: 0.05,
            ..LinkSpec::delay(80.0)
        },
    );
    /// N3: 30 ms each hop, 10 % of unreliable sends lost.
    pub const N3: Net = Net::both(
        "N3 30 ms, 10% loss",
        LinkSpec {
            loss: 0.1,
            ..LinkSpec::delay(30.0)
        },
    );
    /// N4: N1 with the observer's hop stalled for 500 ms mid-run.
    pub const N4: Net = Net {
        observer_stall: Some((2000.0, 2500.0)),
        ..Net::both(
            "N4 500 ms stall",
            LinkSpec {
                jitter_ms: 10.0,
                ..LinkSpec::delay(40.0)
            },
        )
    };
    /// N5: N1 with LiveKit 150 ms slower than Pulse over both hops.
    pub const N5_LIVEKIT_LATE: Net = Net {
        name: "N5 LiveKit +150 ms",
        pulse: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
        livekit: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(115.0)
        },
        observer_stall: None,
    };
    /// N5: N1 with Pulse 150 ms slower than LiveKit over both hops.
    pub const N5_PULSE_LATE: Net = Net {
        name: "N5 Pulse +150 ms",
        pulse: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(115.0)
        },
        livekit: LinkSpec {
            jitter_ms: 10.0,
            ..LinkSpec::delay(40.0)
        },
        observer_stall: None,
    };
    /// N6: 150 ± 30 ms each hop.
    pub const N6: Net = Net::both(
        "N6 150±30 ms",
        LinkSpec {
            jitter_ms: 30.0,
            ..LinkSpec::delay(150.0)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crossfade_hands_the_pose_over_linearly() {
        let mut fade = Crossfade::default();
        fade.play(Clip::Idle, 0.2);
        assert_eq!(fade.weights()[&Clip::Idle], 1.0);
        fade.advance(1.0);
        fade.play(Clip::Run, 0.4);
        fade.advance(0.1);
        let w = fade.weights();
        assert!((w[&Clip::Idle] - 0.75).abs() < 1e-6 && (w[&Clip::Run] - 0.25).abs() < 1e-6);
        // back to idle mid-way resumes from its share
        fade.play(Clip::Idle, 0.4);
        fade.advance(0.2);
        let w = fade.weights();
        assert!((w[&Clip::Idle] - 0.875).abs() < 1e-6, "{w:?}");
        assert!((w.values().sum::<f32>() - 1.0).abs() < 1e-6);
        fade.advance(1.0);
        assert_eq!(fade.weights().len(), 1);
    }

    #[test]
    fn urns_name_their_clips() {
        let of = |urn: &str| Clip::of_urn(&EmoteUrn::new(urn).unwrap());
        assert_eq!(of("idle_male"), Some(Clip::Idle));
        assert_eq!(of("run"), Some(Clip::Run));
        assert_eq!(
            of("urn:decentraland:off-chain:scene-emote:movement-Jog-false"),
            Some(Clip::Run)
        );
        assert_eq!(of("wave"), None);
    }
}
