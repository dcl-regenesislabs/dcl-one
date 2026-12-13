//! The self replica's recording, one JSON object a line:
//!
//! - `header`, first: `format` ([`FORMAT`]), `clock` (what `t` counts), `tickMs` (the server
//!   model's tick), `seed`, `offsetEast` (metres the ghost is drawn east of where it plays; its
//!   recorded `pos` has it taken off), `tuning` (what reaches the ghost and where it is
//!   drawn, as `/self_replica status` reports it), `playback` (how every remote avatar plays, the
//!   ghost among them, as `/remote_playback show` reports it) and `net` (the conditions, as
//!   `/net_impair` reports them).
//! - `frame`, one a rendered frame from the first after the start: `i`, `t` and `dt` (real
//!   seconds since the start, the one clock of both sides), `player` and `ghost` ([`Side`]; `ghost`
//!   is null until its first state arrived; its `play` is [`playback_json`]'s), and `io`: what the
//!   frame sent (`sent` frames, `sentAnims` of them with a scene animation packet) and what reached
//!   the ghost (`movements`, `teleports` of them flagged as a teleport, `anims`).
//! - `net`, when `/net_impair` changes the conditions mid-run: `t` and `net`.
//! - `tuning`, when the debug panel changes what reaches the ghost mid-run: `t` and `tuning`.
//! - `playback`, when `/remote_playback` changes how remote avatars play mid-run: `t` and
//!   `playback`.
//! - `teleport`, when the player is moved at once: `t`, `pos` (engine space, where it was moved to)
//!   and `sent` (whether the teleport went to the server model: false off the Pulse grid).
//! - `footer`, last, on stop: `frames`, `dropped` (lines dropped undrained, oldest first; never the
//!   header) and `links` (what each hop of the loopback did with its sends).

use bevy::prelude::*;
use common::structs::MoveKind;
use serde_json::{json, Value};

use crate::foreign_dynamics::{PlaybackProbe, RemoteGait};
use crate::remote_timeline::{buffer::Point, legacy_animation::Announced};

use super::{loopback::LoopbackStats, move_kind_name, server::CLOCK_START_MS};

pub(super) const FORMAT: &str = "dcl-self-replica/2";

/// One clip on an avatar's animation player in a frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct PlayingClip {
    /// The movement scene's file name for a clip it requested (`Walk`), else the clip's urn.
    pub(super) clip: String,
    /// The weight as the player holds it.
    pub(super) weight: f32,
    /// Seconds into the clip.
    pub(super) seek: f32,
    /// The clip's length, seconds; 0 when unknown.
    pub(super) duration: f32,
    /// The playback speed, 0 while paused.
    pub(super) speed: f32,
}

/// The clip an avatar's animation selects: its name (as [`PlayingClip::clip`]), what selected it
/// and the transition it takes into it, seconds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Selection {
    pub(super) clip: String,
    /// `scene` (the movement scene's animation), `velocity` (the engine's pick from the
    /// movement) or `emote`.
    pub(super) source: &'static str,
    pub(super) transition: f32,
}

/// One side's avatar in a frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Side {
    /// Engine space, metres.
    pub(super) pos: Vec3,
    /// Degrees about up, zero facing north (`-z`), counter-clockwise seen from above.
    pub(super) yaw: f32,
    /// The velocity the animation reads, metres per second.
    pub(super) vel: Vec3,
    /// The movement state the animation reads (`walk`, `jump`, ...).
    pub(super) kind: &'static str,
    pub(super) grounded: bool,
    /// A jump's take-off is in flight.
    pub(super) jump: bool,
    pub(super) selection: Option<Selection>,
    /// The clips with weight, `None` while the avatar has no animation player yet.
    pub(super) clips: Option<Vec<PlayingClip>>,
}

/// What a frame sent and what reached the ghost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FrameIo {
    pub(super) sent: u32,
    pub(super) sent_anims: u32,
    pub(super) movements: u32,
    /// Movements that reached the ghost flagged as a teleport.
    pub(super) teleports: u32,
    pub(super) anims: u32,
}

pub(super) fn round(v: f64, places: i32) -> Value {
    if !v.is_finite() {
        return Value::Null;
    }
    let scale = 10f64.powi(places);
    json!((v * scale).round() / scale)
}

fn vec3(v: Vec3) -> Value {
    json!([
        round(v.x as f64, 4),
        round(v.y as f64, 4),
        round(v.z as f64, 4)
    ])
}

/// The clips' `[{clip, w, t, speed}]`, heaviest first: `w` the weight over the clips' sum, `t` the
/// phase (seconds over the clip's length, its fractional part), clips of one name as one entry at
/// their summed weight and the heavier one's phase and speed.
pub(super) fn clips_json(clips: &[PlayingClip]) -> Value {
    let total: f64 = clips.iter().map(|c| c.weight.max(0.0) as f64).sum();
    // name, summed weight, heaviest weight, its phase and speed
    let mut entries: Vec<(&str, f64, f64, f64, f32)> = Vec::new();
    for clip in clips.iter().filter(|c| c.weight > 0.0) {
        let weight = clip.weight as f64;
        let phase = if clip.duration > 0.0 {
            (clip.seek as f64 / clip.duration as f64).rem_euclid(1.0)
        } else {
            0.0
        };
        match entries.iter_mut().find(|e| e.0 == clip.clip) {
            Some(entry) => {
                entry.1 += weight;
                if weight > entry.2 {
                    (entry.2, entry.3, entry.4) = (weight, phase, clip.speed);
                }
            }
            None => entries.push((clip.clip.as_str(), weight, weight, phase, clip.speed)),
        }
    }
    entries.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    Value::Array(
        entries
            .iter()
            .map(|(clip, weight, _, phase, speed)| {
                json!({
                    "clip": clip,
                    "w": round(weight / total, 4),
                    "t": round(*phase, 4),
                    "speed": round(*speed as f64, 3),
                })
            })
            .collect(),
    )
}

pub(super) fn side_json(side: &Side) -> Value {
    json!({
        "pos": vec3(side.pos),
        "yaw": round(side.yaw as f64, 2),
        "vel": vec3(side.vel),
        "kind": side.kind,
        "grounded": side.grounded,
        "jump": side.jump,
        "sel": side.selection.as_ref().map(|s| json!({
            "clip": s.clip,
            "source": s.source,
            "transition": round(s.transition as f64, 3),
        })),
        "anim": side.clips.as_deref().map(clips_json),
    })
}

/// The movement a state of the path shows: what it announces, else falling off the ground, else
/// the gait of its blend; `None` where the far tier sends no blend.
fn point_kind(point: &Point) -> Option<&'static str> {
    match point.announced {
        Announced::Jump => Some(move_kind_name(MoveKind::Jump)),
        Announced::DoubleJump => Some(move_kind_name(MoveKind::DoubleJump)),
        Announced::Glide => Some(move_kind_name(MoveKind::Glide)),
        Announced::None if !point.grounded => Some(move_kind_name(MoveKind::Falling)),
        Announced::None => RemoteGait(point.movement_blend)
            .move_kind()
            .map(move_kind_name),
    }
}

/// A state of the ghost's path: `t` (when it reached the server model, on the recording's
/// clock), `pos` (where it plays, `offset_east` taken off as in the frames), `vel`, `yaw` (its
/// heading, degrees in `[-180, 180)`) and `kind`.
pub(super) fn point_json(point: &Point, offset_east: f32) -> Value {
    json!({
        "t": round(point.s - CLOCK_START_MS / 1000.0, 4),
        "pos": vec3(point.position - Vec3::X * offset_east),
        "vel": point.velocity.map(vec3),
        "yaw": round(f64::from(yaw_degrees(point.yaw)), 2),
        "kind": point_kind(point),
    })
}

/// A heading in radians, as unwrapped as it comes, in degrees within `[-180, 180)`.
fn yaw_degrees(radians: f32) -> f32 {
    (radians.to_degrees() + 180.0).rem_euclid(360.0) - 180.0
}

/// The ghost's playback in a frame: `d` (the delay, s), `tPlay` (the playhead,
/// server seconds), `tSrc` (the playhead on the recording's clock: when the state it plays reached
/// the server model, one uplink delay after the player sent it), `tSent` (`t_sent`: when the
/// player sent the state the playhead plays, on the recording's clock, so `t - tSent` is how far
/// the ghost plays behind the player), `lead` (how far the newest state is ahead of the playhead,
/// s), `rate`, `hardReset`, `extrapolating`, `correction` (m), `buffered` and `farTier`.
pub(super) fn playback_json(probe: &PlaybackProbe, t_sent: Option<f64>) -> Value {
    let server_zero = CLOCK_START_MS / 1000.0;
    json!({
        "d": probe.target_delay.map(|delay| round(delay, 4)),
        "tPlay": probe.t_play.map(|t| round(t, 4)),
        "tSrc": probe.t_play.map(|t| round(t - server_zero, 4)),
        "tSent": t_sent.map(|t| round(t, 4)),
        "lead": probe
            .t_play
            .zip(probe.newest_server_secs)
            .map(|(t_play, newest)| round(newest - t_play, 4)),
        "rate": probe.rate.map(|rate| round(rate, 4)),
        "hardReset": probe.hard_reset,
        "extrapolating": probe.extrapolating,
        "correction": probe.correction.map(|m| round(m as f64, 4)),
        "buffered": probe.buffered,
        "farTier": probe.far_tier,
    })
}

pub(super) fn frame_line(
    i: u64,
    t: f64,
    dt: f64,
    player: &Side,
    ghost: Option<(&Side, &PlaybackProbe, Option<f64>)>,
    io: &FrameIo,
) -> String {
    json!({
        "type": "frame",
        "i": i,
        "t": round(t, 5),
        "dt": round(dt, 5),
        "player": side_json(player),
        "ghost": ghost.map(|(side, probe, t_sent)| {
            let mut ghost = side_json(side);
            ghost["play"] = playback_json(probe, t_sent);
            ghost
        }),
        "io": {
            "sent": io.sent,
            "sentAnims": io.sent_anims,
            "movements": io.movements,
            "teleports": io.teleports,
            "anims": io.anims,
        },
    })
    .to_string()
}

fn link_json(stats: &crate::link_sim::LinkStats) -> Value {
    json!({
        "sent": stats.sent,
        "lost": stats.lost,
        "retransmits": stats.retransmits,
        "delivered": stats.delivered,
        "droppedStale": stats.dropped_stale,
    })
}

pub(super) fn links_json(stats: &LoopbackStats) -> Value {
    json!({
        "pulseUp": link_json(&stats.pulse_up),
        "pulseDown": link_json(&stats.pulse_down),
        "resyncsUp": link_json(&stats.resyncs_up),
        "livekitUp": link_json(&stats.livekit_up),
        "livekitDown": link_json(&stats.livekit_down),
    })
}

/// The file stem of a movement scene clip's `src` (`assets/animations/Walk.glb` gives `Walk`).
pub(super) fn src_stem(src: &str) -> String {
    let file = src.rsplit(['/', '\\']).next().unwrap_or(src);
    let stem = file.len().checked_sub(4).filter(|&n| {
        file.get(n..)
            .is_some_and(|extension| extension.eq_ignore_ascii_case(".glb"))
    });
    file[..stem.unwrap_or(file.len())].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// a heading shows in degrees within a turn about north, however far it was unwrapped
    #[test]
    fn a_states_yaw_shows_in_degrees_within_a_turn() {
        use std::f32::consts::PI;
        for (radians, degrees) in [
            (0.25 * PI, 45.0),
            (1.5 * PI, -90.0),
            (-2.25 * PI, -45.0),
            (4.0 * PI + 0.5 * PI, 90.0),
        ] {
            let shown = yaw_degrees(radians);
            assert!((shown - degrees).abs() < 1e-3, "{radians} rad: {shown}");
            assert!((-180.0..180.0).contains(&shown), "{shown}");
        }
    }

    fn clip(name: &str, weight: f32, seek: f32, duration: f32) -> PlayingClip {
        PlayingClip {
            clip: name.into(),
            weight,
            seek,
            duration,
            speed: 1.0,
        }
    }

    #[test]
    fn clips_are_weighted_over_their_sum_heaviest_first_and_merged_by_name() {
        let clips = [
            clip("Jog", 0.25, 2.0, 1.6),
            clip("Walk", 0.375, 3.3, 1.2),
            clip("Walk", 0.125, 0.6, 1.2),
            clip("Idle", 0.0, 0.0, 2.0),
        ];
        assert_eq!(
            clips_json(&clips),
            json!([
                {"clip": "Walk", "w": 0.6667, "t": 0.75, "speed": 1.0},
                {"clip": "Jog", "w": 0.3333, "t": 0.25, "speed": 1.0},
            ])
        );
        assert_eq!(clips_json(&[]), json!([]));
    }

    #[test]
    fn a_frame_carries_both_sides_and_the_ghosts_playback_on_one_clock() {
        let side = Side {
            pos: Vec3::new(1.0, 0.0, -2.5),
            yaw: 90.0,
            vel: Vec3::X,
            kind: "walk",
            grounded: true,
            jump: false,
            selection: Some(Selection {
                clip: "Walk".into(),
                source: "scene",
                transition: 0.2,
            }),
            clips: Some(vec![clip("Walk", 1.0, 0.3, 1.2)]),
        };
        let probe = PlaybackProbe {
            target_delay: Some(0.145),
            t_play: Some(CLOCK_START_MS / 1000.0 + 2.5),
            rate: Some(1.0),
            hard_reset: false,
            extrapolating: Some(false),
            correction: Some(0.01),
            buffered: 4,
            far_tier: false,
            newest_server_secs: Some(CLOCK_START_MS / 1000.0 + 2.6),
        };
        let line: Value = serde_json::from_str(&frame_line(
            3,
            2.75,
            0.016,
            &side,
            Some((&side, &probe, Some(2.41))),
            &FrameIo::default(),
        ))
        .unwrap();
        assert_eq!(line["type"], "frame");
        assert_eq!(line["t"], 2.75);
        assert_eq!(line["player"]["pos"], json!([1.0, 0.0, -2.5]));
        assert_eq!(line["player"]["sel"]["clip"], "Walk");
        assert_eq!(line["player"]["anim"][0]["t"], 0.25);
        let play = &line["ghost"]["play"];
        assert_eq!(play["d"], 0.145);
        assert_eq!(play["tSrc"], 2.5);
        assert_eq!(play["tSent"], 2.41);
        assert_eq!(play["lead"], 0.1);
        let without: Value =
            serde_json::from_str(&frame_line(0, 0.0, 0.0, &side, None, &FrameIo::default()))
                .unwrap();
        assert!(without["ghost"].is_null());
    }

    #[test]
    fn a_scene_clip_is_named_by_its_file() {
        assert_eq!(src_stem("assets/animations/Jump_Start.glb"), "Jump_Start");
        assert_eq!(src_stem(r"assets\Run.GLB"), "Run");
        assert_eq!(src_stem("Idle"), "Idle");
    }
}
