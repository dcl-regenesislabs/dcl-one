//! Scripted source players: what the player's own client has, frame by frame, for the sender to
//! send, and the clip its own avatar shows. Speeds, jump heights and the glide follow the movement
//! scene's constants (`movement-scene/src/constants.ts`).

use std::sync::Arc;

use bevy::prelude::*;
use common::{movement_clip::ClipMotion, structs::MoveKind};

use super::Clip;
use crate::animate::{fallback_gait, FALLBACK_TRANSITION, VELOCITY_DAMPING_SECS};

/// Seconds between the source client's frames.
pub const SOURCE_FRAME: f64 = 1.0 / 60.0;

/// The movement scene's ground acceleration, m/s².
const GROUND_ACCEL: f32 = 20.0;
/// How fast the avatar turns to face where it moves, rad/s.
const TURN_RATE: f32 = 10.0;
/// A walk and a jog, m/s: either side of the velocity fallback's run threshold
/// (`animate`'s `FALLBACK_WALK_SPEED`).
const WALK: f32 = 1.5;
const JOG: f32 = 6.0;
/// The jump's slowdown on its way up and the fall's gravity, m/s².
const JUMP_RISE_DECEL: f32 = 40.0;
const GRAVITY: f32 = 10.0;
const JUMP_HEIGHT: f32 = 1.0;
const DOUBLE_JUMP_HEIGHT: f32 = 2.0;
/// How long the air jump's clip plays.
const DOUBLE_JUMP_CLIP: f64 = 0.5;
const GLIDE_OPEN_TIME: f64 = 0.36;
const GLIDE_CLOSE_TIME: f64 = 0.28;
const GLIDE_FALL_SPEED: f32 = 1.0;
const GLIDE_HORIZONTAL_SPEED: f32 = 6.0;
/// The velocity fallback keeps playing the jump clip once landed until the clip ends. The clip
/// player is a stand-in, so both sides take this long for that end.
pub const LANDING_TAIL: f64 = 0.25;

/// Parcel 20,40, in the engine's world (`-z` is north), on a point of the Pulse position grid
/// (16 m in 255 steps) near the parcel's middle, so a player standing there is sent exactly.
pub const START: Vec3 = Vec3::new(
    320.0 + 127.0 * 16.0 / 255.0,
    0.0,
    -(640.0 + 127.0 * 16.0 / 255.0),
);
/// North, the way the avatar faces at a yaw of zero.
const NORTH: Vec3 = Vec3::NEG_Z;

/// One frame of the source client.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceFrame {
    pub t: f64,
    pub pos: Vec3,
    /// Radians about up, zero facing north.
    pub yaw: f32,
    pub vel: Vec3,
    pub grounded: bool,
    /// What the movement scene's clip says of the motion (jumps and the glider): while
    /// [`Self::scene_clip`] is set, the sender reads it from the clip's file for the wire's
    /// animation fields.
    pub motion: ClipMotion,
    /// What `animate` makes of the player's own motion when no scene drives the avatar: the wire's
    /// animation fields come from it then. The engine has no air jump or glider of its own.
    pub move_kind: MoveKind,
    /// A jump of the engine's is in flight.
    pub jump_in_flight: bool,
    /// The clip the source's own avatar shows, and the transition it takes into it.
    pub clip: Clip,
    pub transition: f32,
    /// Under the movement scene, the clip the scene plays and whether it is an idle one; it rides
    /// the animation packet. `None` when no scene drives the avatar.
    pub scene_clip: Option<(Clip, bool)>,
}

/// The gait clip for a horizontal speed, at the velocity fallback's thresholds.
fn gait_clip(speed: f32) -> Clip {
    match fallback_gait(speed) {
        MoveKind::Walk => Clip::Walk,
        MoveKind::Jog => Clip::Run,
        _ => Clip::Idle,
    }
}

/// The movement scene's transition between its clips.
const SCENE_TRANSITION: f32 = 0.2;

/// A scripted player on a kinematic body.
pub struct Scenario {
    pub name: &'static str,
    pub duration: f64,
    pub frames: Vec<SourceFrame>,
    /// What the player does at each moment of one play of the script.
    script: Arc<dyn Fn(f64) -> Input + Send + Sync>,
    /// How long one play of the script takes, seconds.
    period: f64,
    /// The source's client is on a Pulse server that carries the scene-driven animation: its
    /// scene clips go in its Pulse inputs, and none in the animation packet.
    pub clips_over_pulse: bool,
}

/// What the script asks of the body for one frame.
#[derive(Clone, Copy, Default)]
struct Input {
    /// The horizontal velocity the ground accelerates toward.
    want: Vec3,
    /// Start a jump this frame (on the ground) or, under the movement scene, an air jump (in the
    /// air).
    jump: bool,
    /// Hold the glider open, under the movement scene.
    glide: bool,
    /// Under the movement scene.
    scene: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Air {
    Ground,
    Rise,
    Fall,
    DoubleJump { since: f64 },
    GlideOpen { since: f64 },
    Gliding,
    GlideClose { since: f64 },
}

struct Body {
    pos: Vec3,
    vel: Vec3,
    damped: Vec3,
    yaw: f32,
    air: Air,
    jumped: bool,
    took_off: Option<f64>,
    landed_at: Option<f64>,
}

impl Body {
    fn step(&mut self, t: f64, dt: f32, input: Input) -> SourceFrame {
        let gliding = matches!(
            self.air,
            Air::GlideOpen { .. } | Air::Gliding | Air::GlideClose { .. }
        );
        // the horizontal speed eases toward what the input asks
        let horizontal = Vec3::new(self.vel.x, 0.0, self.vel.z);
        let want = if gliding {
            input.want.normalize_or_zero() * GLIDE_HORIZONTAL_SPEED
        } else {
            input.want
        };
        let step = (want - horizontal).clamp_length_max(GROUND_ACCEL * dt);
        self.vel.x += step.x;
        self.vel.z += step.z;
        // and the avatar turns toward it
        if want.length_squared() > 0.01 {
            let facing = (-want.x).atan2(-want.z);
            let turn = (facing - self.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
                - std::f32::consts::PI;
            self.yaw += turn.clamp(-TURN_RATE * dt, TURN_RATE * dt);
        }

        // vertical: jumps, the air jump and the glider
        match self.air {
            Air::Ground if input.jump => {
                self.air = Air::Rise;
                self.jumped = true;
                self.took_off = Some(t);
                self.vel.y = (2.0 * JUMP_RISE_DECEL * JUMP_HEIGHT).sqrt();
            }
            Air::Rise | Air::Fall if input.jump && input.scene => {
                self.air = Air::DoubleJump { since: t };
                self.vel.y = (2.0 * JUMP_RISE_DECEL * DOUBLE_JUMP_HEIGHT).sqrt();
            }
            Air::DoubleJump { since } if t - since >= DOUBLE_JUMP_CLIP => {
                self.air = if input.glide {
                    Air::GlideOpen { since: t }
                } else {
                    Air::Fall
                };
            }
            Air::GlideOpen { since } if t - since >= GLIDE_OPEN_TIME => self.air = Air::Gliding,
            Air::Gliding if !input.glide => self.air = Air::GlideClose { since: t },
            Air::GlideClose { since } if t - since >= GLIDE_CLOSE_TIME => self.air = Air::Fall,
            _ => {}
        }
        match self.air {
            Air::Ground => self.vel.y = 0.0,
            Air::GlideOpen { .. } | Air::Gliding | Air::GlideClose { .. } => {
                self.vel.y = (self.vel.y - GRAVITY * dt).max(-GLIDE_FALL_SPEED)
            }
            _ => {
                let decel = if self.vel.y > 0.0 {
                    JUMP_RISE_DECEL
                } else {
                    GRAVITY
                };
                self.vel.y -= decel * dt;
            }
        }
        if self.air == Air::Rise && self.vel.y <= 0.0 {
            self.air = Air::Fall;
        }
        self.pos += self.vel * dt;
        if self.air != Air::Ground && self.pos.y <= START.y && self.vel.y <= 0.0 {
            self.pos.y = START.y;
            self.vel.y = 0.0;
            self.air = Air::Ground;
            self.landed_at = Some(t);
        }
        let ratio = dt / VELOCITY_DAMPING_SECS;
        self.damped = self.vel * ratio + self.damped * (1.0 - ratio);

        let grounded = self.air == Air::Ground;
        if grounded {
            self.jumped = false;
        }
        let motion = match self.air {
            Air::Rise => ClipMotion::Jump,
            Air::DoubleJump { .. } => ClipMotion::DoubleJump,
            Air::GlideOpen { .. } => ClipMotion::GlideOpening,
            Air::Gliding => ClipMotion::Gliding,
            Air::GlideClose { .. } => ClipMotion::GlideClosing,
            Air::Ground | Air::Fall => ClipMotion::None,
        };
        let landing = self.landed_at.is_some_and(|at| t - at < LANDING_TAIL);
        let (clip, transition) = match self.air {
            Air::DoubleJump { .. } => (Clip::DoubleJump, 0.1),
            Air::GlideOpen { .. } | Air::Gliding | Air::GlideClose { .. } => (Clip::Glide, 0.1),
            Air::Rise | Air::Fall => (Clip::Air, 0.1),
            // the scene plays the gait the input asks, from the moment it asks; the rig gives it
            // the fallback's thresholds
            Air::Ground if input.scene => (gait_clip(want.length()), SCENE_TRANSITION),
            Air::Ground if landing => (Clip::Air, 0.1),
            // the fallback's own choice from the damped velocity
            Air::Ground => (gait_clip(self.damped.xz().length()), FALLBACK_TRANSITION),
        };
        // `animate`'s jump: the first half of the rise to a jump's peak under the engine's gravity
        let just_jumped = self.took_off.is_some_and(|at| {
            t - at < f64::from((JUMP_HEIGHT * GRAVITY * 2.0).sqrt() / GRAVITY / 2.0)
        });
        let move_kind = match clip {
            Clip::Idle => MoveKind::Idle,
            Clip::Walk => MoveKind::Walk,
            Clip::Run => MoveKind::Jog,
            _ if just_jumped => MoveKind::Jump,
            _ => MoveKind::Falling,
        };
        SourceFrame {
            t,
            pos: self.pos,
            yaw: self.yaw,
            vel: self.vel,
            grounded,
            motion,
            move_kind,
            jump_in_flight: self.jumped && !grounded,
            clip,
            transition,
            scene_clip: input.scene.then_some((clip, clip == Clip::Idle)),
        }
    }
}

impl Scenario {
    /// Run `script` at the source's frame rate for `duration` seconds.
    fn record(
        name: &'static str,
        duration: f64,
        script: impl Fn(f64) -> Input + Send + Sync + 'static,
    ) -> Self {
        Self::play(name, duration, 1, Arc::new(script))
    }

    /// This scenario with its script played `times` over, back to back: each play starts with the
    /// body where and as the one before left it.
    pub fn repeated(&self, times: usize) -> Self {
        Self {
            clips_over_pulse: self.clips_over_pulse,
            ..Self::play(self.name, self.period, times, self.script.clone())
        }
    }

    /// This scenario on a Pulse server that carries the scene-driven animation
    /// ([`Self::clips_over_pulse`]).
    pub fn over_pulse(self) -> Self {
        Self {
            clips_over_pulse: true,
            ..self
        }
    }

    /// Run `script`, `period` seconds long, `times` over at the source's frame rate.
    fn play(
        name: &'static str,
        period: f64,
        times: usize,
        script: Arc<dyn Fn(f64) -> Input + Send + Sync>,
    ) -> Self {
        let mut body = Body {
            pos: START,
            vel: Vec3::ZERO,
            damped: Vec3::ZERO,
            yaw: 0.0,
            air: Air::Ground,
            jumped: false,
            took_off: None,
            landed_at: None,
        };
        let per_play = (period / SOURCE_FRAME).round() as usize;
        let last = per_play * times;
        let frames = (0..=last)
            .map(|i| {
                // The script's own time: the last frame ends the last play, every other frame is
                // in the play it starts.
                let played = if i == last { per_play } else { i % per_play };
                body.step(
                    i as f64 * SOURCE_FRAME,
                    SOURCE_FRAME as f32,
                    script(played as f64 * SOURCE_FRAME),
                )
            })
            .collect();
        Self {
            name,
            duration: period * times as f64,
            frames,
            script,
            period,
            clips_over_pulse: false,
        }
    }

    fn north_between(t: f64, start: f64, stop: f64, speed: f32) -> Vec3 {
        if (start..stop).contains(&t) {
            NORTH * speed
        } else {
            Vec3::ZERO
        }
    }

    fn once(t: f64, at: f64) -> bool {
        (at..at + SOURCE_FRAME).contains(&t)
    }

    /// S1: stand 1 s, walk north 3 s, stop and stand 1.5 s.
    pub fn walk() -> Self {
        Self::record("S1 walk", 5.5, |t| Input {
            want: Self::north_between(t, 1.0, 4.0, WALK),
            ..Default::default()
        })
    }

    /// S2 and S5: stand 1 s, jog north 3 s, stop and stand 1.5 s; with the movement scene's clips
    /// or the velocity fallback's.
    pub fn jog_start_stop(scene: bool) -> Self {
        let name = if scene {
            "S2/S5 jog start and stop, movement scene"
        } else {
            "S2/S5 jog start and stop"
        };
        Self::record(name, 5.5, move |t| Input {
            want: Self::north_between(t, 1.0, 4.0, JOG),
            scene,
            ..Default::default()
        })
    }

    /// S4: stand 5 s, then jog 2 s and stop.
    pub fn start_after_standing() -> Self {
        Self::record("S4 start after 5 s standing", 8.0, |t| Input {
            want: Self::north_between(t, 5.0, 7.0, JOG),
            ..Default::default()
        })
    }

    /// S6: jog north 1.5 s, turn round and jog south 1.5 s, stop.
    pub fn reverse() -> Self {
        Self::record("S6 180° turn while jogging", 5.0, |t| Input {
            want: if (1.0..2.5).contains(&t) {
                NORTH * JOG
            } else if (2.5..4.0).contains(&t) {
                -NORTH * JOG
            } else {
                Vec3::ZERO
            },
            ..Default::default()
        })
    }

    /// S7: jog north with the strafe switching left and right every 0.5 s.
    pub fn zigzag() -> Self {
        Self::record("S7 zigzag", 5.0, |t| {
            let side = if ((t - 1.0) / 0.5).floor() as i64 % 2 == 0 {
                Vec3::X
            } else {
                Vec3::NEG_X
            };
            Input {
                want: if (1.0..4.0).contains(&t) {
                    (NORTH + side).normalize() * JOG
                } else {
                    Vec3::ZERO
                },
                ..Default::default()
            }
        })
    }

    /// C1: jog north from the first frame for 4 s, stop and stand 1.5 s. Every other scenario
    /// stands first, sending nothing past the join; here the observer's receiver starts on a
    /// player already moving.
    pub fn jog_from_the_start() -> Self {
        Self::record("C1 jog from the first frame", 5.5, |t| Input {
            want: Self::north_between(t, 0.0, 4.0, JOG),
            ..Default::default()
        })
    }

    /// C2: walk north from the first frame for 4 s, stop and stand 1.5 s.
    pub fn walk_from_the_start() -> Self {
        Self::record("C2 walk from the first frame", 5.5, |t| Input {
            want: Self::north_between(t, 0.0, 4.0, WALK),
            ..Default::default()
        })
    }

    /// S21: stand 10 s.
    pub fn stand() -> Self {
        Self::record("S21 stand 10 s", 10.0, |_| Input::default())
    }

    /// S9: a jump from standing.
    pub fn jump_standing() -> Self {
        Self::record("S9 jump from standing", 3.0, |t| Input {
            jump: Self::once(t, 1.0),
            ..Default::default()
        })
    }

    /// S10: a jump while jogging north; with the movement scene's clips or the velocity fallback's.
    pub fn jump_running(scene: bool) -> Self {
        let name = if scene {
            "S10 jump while jogging, movement scene"
        } else {
            "S10 jump while jogging"
        };
        Self::record(name, 4.0, move |t| Input {
            want: Self::north_between(t, 0.5, 3.0, JOG),
            jump: Self::once(t, 1.5),
            scene,
            ..Default::default()
        })
    }

    /// S11: a jump and an air jump near its apex, under the movement scene, which has the air jump.
    pub fn double_jump() -> Self {
        Self::record("S11 double jump, movement scene", 4.0, |t| Input {
            jump: Self::once(t, 1.0) || Self::once(t, 1.22),
            scene: true,
            ..Default::default()
        })
    }

    /// S12: under the movement scene, which has the glider: a jump, an air jump, the glider open
    /// north for 2 s, closed in the air, and the fall.
    pub fn glide() -> Self {
        Self::record("S12 glide closed in the air, movement scene", 6.0, |t| {
            Input {
                want: Self::north_between(t, 1.0, 4.5, GLIDE_HORIZONTAL_SPEED),
                jump: Self::once(t, 1.0) || Self::once(t, 1.22),
                glide: (1.5..3.9).contains(&t),
                scene: true,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standing_jump_rises_a_metre_and_lands() {
        let s = Scenario::jump_standing();
        let peak = s.frames.iter().map(|f| f.pos.y).fold(0.0, f32::max);
        assert!((peak - JUMP_HEIGHT).abs() < 0.1, "peak {peak}");
        assert!(s.frames.last().unwrap().grounded);
        assert!(s.frames.iter().any(|f| f.clip == Clip::Air));
        assert_eq!(s.frames.last().unwrap().clip, Clip::Idle);
    }

    #[test]
    fn the_glide_opens_glides_and_closes_in_the_air() {
        let s = Scenario::glide();
        let motions: Vec<ClipMotion> = s.frames.iter().map(|f| f.motion).collect();
        for motion in [
            ClipMotion::Jump,
            ClipMotion::DoubleJump,
            ClipMotion::GlideOpening,
            ClipMotion::Gliding,
            ClipMotion::GlideClosing,
        ] {
            assert!(motions.contains(&motion), "{motion:?}");
        }
        let closing = s
            .frames
            .iter()
            .find(|f| f.motion == ClipMotion::GlideClosing)
            .unwrap();
        assert!(closing.pos.y > 0.3, "closes at {}", closing.pos.y);
        assert!(s.frames.last().unwrap().grounded);
    }

    /// the engine has no air jump: without the movement scene a second press in the air does
    /// nothing, and the move kind the sender reads then names no air jump or glide
    #[test]
    fn without_the_scene_there_is_no_air_jump() {
        let s = Scenario::record("air jump without the scene", 4.0, |t| Input {
            jump: Scenario::once(t, 1.0) || Scenario::once(t, 1.22),
            ..Default::default()
        });
        assert!(s.frames.iter().all(|f| f.clip != Clip::DoubleJump));
        assert!(s
            .frames
            .iter()
            .all(|f| ClipMotion::of_move_kind(f.move_kind).jumps() <= 1));
        assert!(s.frames.iter().any(|f| f.move_kind == MoveKind::Jump));
    }

    #[test]
    fn a_turn_takes_a_few_frames() {
        let s = Scenario::reverse();
        let steepest = s
            .frames
            .windows(2)
            .map(|w| (w[1].yaw - w[0].yaw).abs())
            .fold(0.0, f32::max);
        assert!(steepest <= TURN_RATE * SOURCE_FRAME as f32 + 1e-4);
        let last = s.frames.last().unwrap();
        assert!(
            (last.yaw.abs() - std::f32::consts::PI).abs() < 0.01,
            "{}",
            last.yaw
        );
    }
}
