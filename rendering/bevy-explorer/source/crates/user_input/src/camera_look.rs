//! How the player camera turns under look input. Each zoom level runs its yaw and pitch as axes
//! whose speed eases towards what the input asks for: in over the axis's acceleration time, out
//! over its deceleration time. In first person, a pitch that runs into the end of its range
//! slows over the last tenth of it.

use bevy::prelude::*;
use common::structs::{CameraSmoothing, CameraZoomLevel, LOOK_RADIANS_PER_UNIT};

use crate::camera_zoom::pitch_limit;

/// ln(0.01): an ease time is the time the gap takes to close to 1%.
const LN_RESIDUAL: f32 = -4.605_170_2;
/// The part of a pitch range, at either end, over which a pitch running into that end slows.
const END_SLOWDOWN: f32 = 0.1;
/// The share of the asked pitch speed the first-person camera eases to over the last tenth of its
/// range: what unity-explorer's slowdown keeps at 60 fps. unity-explorer brakes once a frame, so
/// it keeps less at higher frame rates; a fixed share keeps the same at any. Its orbit levels slow
/// only while a frame moves their 0 to 1 pitch axis by more than Cinemachine's damping cutoff,
/// which at 144 fps and above is never, so here they do not slow.
const FIRST_PERSON_END_SHARE: f32 = 0.87;
const EPSILON: f32 = 0.0001;

/// One axis's easing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisResponse {
    /// Seconds the speed takes to rise to what the input asks for.
    pub accel: f32,
    /// Seconds the speed takes to fall to what the input asks for.
    pub decel: f32,
}

/// The yaw and pitch easing of a level; `None` is a scene's camera that lets the player turn it.
pub fn level_response(level: Option<CameraZoomLevel>) -> [AxisResponse; 2] {
    let response = |accel, decel| AxisResponse { accel, decel };
    match level {
        Some(CameraZoomLevel::FirstPerson) | None => [response(0.1, 0.03), response(0.1, 0.03)],
        Some(CameraZoomLevel::ThirdPerson) => [response(0.1, 0.15), response(0.0, 0.066)],
        Some(CameraZoomLevel::Drone) => [response(0.1, 0.2), response(0.1, 0.1)],
    }
}

/// The part of `gap` an ease over `time` seconds closes in `dt`.
fn damp(gap: f32, time: f32, dt: f32) -> f32 {
    if time < EPSILON || gap.abs() < EPSILON {
        return gap;
    }
    if dt < EPSILON {
        return 0.0;
    }
    gap * (1.0 - (LN_RESIDUAL / time * dt).exp())
}

/// The yaw and pitch speeds the player camera turns at, kept from frame to frame beside
/// `PrimaryCamera`.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct LookAxes {
    /// Radians per second: yaw, then pitch, positive left and up.
    speed: [f32; 2],
    /// The level the speeds belong to; a change of level starts them from rest.
    level: Option<Option<CameraZoomLevel>>,
    /// The filtered input of the heavy smoothing setting.
    filtered: Vec2,
}

impl LookAxes {
    /// The yaw and pitch, in radians, the camera turns by this frame. `input` is this frame's look
    /// input after the sensitivity settings, right and down positive; `pitch` is the camera's
    /// pitch now, which the pitch slows towards the end of the level's range by.
    pub fn turn(
        &mut self,
        level: Option<CameraZoomLevel>,
        input: Vec2,
        pitch: f32,
        smoothing: CameraSmoothing,
        dt: f32,
    ) -> Vec2 {
        if self.level != Some(level) {
            self.level = Some(level);
            self.speed = [0.0; 2];
        }
        // radians each axis is asked to turn this frame, left and up positive
        let asked = -input * LOOK_RADIANS_PER_UNIT;

        match smoothing {
            CameraSmoothing::Raw => {
                self.speed = [0.0; 2];
                asked
            }
            CameraSmoothing::Drunk => {
                self.speed = [0.0; 2];
                smoothing.smooth(asked, &mut self.filtered, dt)
            }
            CameraSmoothing::Smoothed => {
                if dt < EPSILON {
                    return Vec2::ZERO;
                }
                let response = level_response(level);
                let pitch_target = asked.y / dt * end_share(level, pitch, asked.y);
                let yaw = step(&mut self.speed[0], asked.x / dt, response[0], dt);
                let pitch = step(&mut self.speed[1], pitch_target, response[1], dt);
                Vec2::new(yaw, pitch)
            }
        }
    }
}

/// The share of the asked pitch speed `asked` the pitch eases to at `pitch`: in first person,
/// [`FIRST_PERSON_END_SHARE`] while it runs into an end from within the last tenth of the range,
/// and all of it otherwise.
fn end_share(level: Option<CameraZoomLevel>, pitch: f32, asked: f32) -> f32 {
    if level != Some(CameraZoomLevel::FirstPerson) || asked == 0.0 {
        return 1.0;
    }
    let limit = pitch_limit(CameraZoomLevel::FirstPerson);
    let left = if asked > 0.0 {
        limit - pitch
    } else {
        pitch + limit
    };
    if left < END_SLOWDOWN * 2.0 * limit {
        FIRST_PERSON_END_SHARE
    } else {
        1.0
    }
}

/// Moves `speed` (radians per second) towards `target` and returns the turn it makes in `dt`.
fn step(speed: &mut f32, target: f32, response: AxisResponse, dt: f32) -> f32 {
    let time = if target.abs() < speed.abs() {
        response.decel
    } else {
        response.accel
    };
    *speed += damp(target - *speed, time, dt);
    *speed * dt
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    fn run(
        axes: &mut LookAxes,
        level: Option<CameraZoomLevel>,
        frames: usize,
        input: Vec2,
        pitch: &mut f32,
        dt: f32,
    ) -> Vec2 {
        let mut total = Vec2::ZERO;
        for _ in 0..frames {
            let turn = axes.turn(level, input, *pitch, CameraSmoothing::Smoothed, dt);
            *pitch += turn.y;
            total += turn;
        }
        total
    }

    /// Held motion turns every level at the look speed once the speed has caught up.
    #[test]
    fn a_held_motion_settles_at_the_look_speed() {
        for level in [
            CameraZoomLevel::FirstPerson,
            CameraZoomLevel::ThirdPerson,
            CameraZoomLevel::Drone,
        ] {
            let mut axes = LookAxes::default();
            let mut pitch = 0.0;
            run(
                &mut axes,
                Some(level),
                30,
                Vec2::new(10.0, 0.0),
                &mut pitch,
                FRAME,
            );
            let turn = run(
                &mut axes,
                Some(level),
                1,
                Vec2::new(10.0, 1.0),
                &mut pitch,
                FRAME,
            );
            assert!(
                (turn.x + 10.0 * LOOK_RADIANS_PER_UNIT).abs() < 1e-5,
                "{level:?} yaw {turn}"
            );
            // the pitch had been at rest: an ease of zero reaches its speed at once
            if level == CameraZoomLevel::ThirdPerson {
                assert!(
                    (turn.y + LOOK_RADIANS_PER_UNIT).abs() < 1e-6,
                    "{level:?} pitch {turn}"
                );
            } else {
                assert!(
                    turn.y < 0.0 && turn.y > -LOOK_RADIANS_PER_UNIT,
                    "{level:?} {turn}"
                );
            }
        }
    }

    /// The first frame of motion turns a part of what was asked, and after the motion stops the
    /// camera runs on for a moment.
    #[test]
    fn a_turn_eases_in_and_out() {
        let mut axes = LookAxes::default();
        let mut pitch = 0.0;
        let level = Some(CameraZoomLevel::ThirdPerson);
        let first = run(&mut axes, level, 1, Vec2::new(10.0, 0.0), &mut pitch, FRAME);
        let asked = -10.0 * LOOK_RADIANS_PER_UNIT;
        // 0.1 s to close the gap to 1%: one frame closes 1 - exp(-4.6 / 6)
        let expected = asked * (1.0 - (-4.605_17f32 / 6.0).exp());
        assert!((first.x - expected).abs() < 1e-6, "{first}");

        run(
            &mut axes,
            level,
            30,
            Vec2::new(10.0, 0.0),
            &mut pitch,
            FRAME,
        );
        let after = run(&mut axes, level, 1, Vec2::ZERO, &mut pitch, FRAME);
        assert!(after.x < 0.0, "runs on after the motion stops: {after}");
        let rest = run(&mut axes, level, 60, Vec2::ZERO, &mut pitch, FRAME);
        // a frame's turn, kept at 0.6 of itself each frame over a 0.15 s ease: q / (1 - q) turns
        // more, about one and a half
        let q = (-4.605_17f32 / (60.0 * 0.15)).exp();
        let coast = (after + rest).x;
        assert!((coast - asked * q / (1.0 - q)).abs() < 1e-5, "{coast}");
        let still = run(&mut axes, level, 1, Vec2::ZERO, &mut pitch, FRAME);
        assert!(still.x.abs() < 1e-6, "comes to rest: {still}");
    }

    /// How far a held motion turns does not depend on the frame rate.
    #[test]
    fn a_held_motion_turns_alike_at_any_frame_rate() {
        let level = Some(CameraZoomLevel::Drone);
        let at = |fps: f32| {
            let mut axes = LookAxes::default();
            let mut pitch = 0.0;
            let frames = fps as usize;
            // the same motion per second, split over the frames
            let per_frame = Vec2::new(600.0, 0.0) / fps;
            let held = run(&mut axes, level, frames, per_frame, &mut pitch, 1.0 / fps);
            let coast = run(&mut axes, level, frames, Vec2::ZERO, &mut pitch, 1.0 / fps);
            held + coast
        };
        let (slow, fast) = (at(30.0), at(144.0));
        assert!(
            (slow.x - fast.x).abs() < 0.02 * slow.x.abs(),
            "{slow} {fast}"
        );
        // a slower ease out than in carries the camera a little past what was asked
        let asked = 600.0 * LOOK_RADIANS_PER_UNIT;
        assert!(slow.x < -asked && slow.x > -1.05 * asked, "{slow}");
    }

    /// The share of the asked speed a pitch running steadily up keeps from the start of the last
    /// tenth of `level`'s range to 1% short of its end, at `fps`.
    fn kept_over_the_last_tenth(level: CameraZoomLevel, fps: f32) -> f32 {
        let limit = pitch_limit(level);
        let (start, stop) = (0.8 * limit, 0.98 * limit);
        // half a radian a second, up
        let asked = 0.5;
        let input = Vec2::new(0.0, -asked / fps / LOOK_RADIANS_PER_UNIT);
        let dt = 1.0 / fps;
        let mut axes = LookAxes::default();
        let (mut pitch, mut time, mut entered) = (0.0, 0.0, None);
        for _ in 0..(10.0 * fps) as usize {
            let turn = axes.turn(Some(level), input, pitch, CameraSmoothing::Smoothed, dt);
            let next = pitch + turn.y;
            // the moment within the frame the pitch crosses each mark
            if entered.is_none() && next >= start {
                entered = Some(time + dt * (start - pitch) / (next - pitch));
            }
            if next >= stop {
                let left = time + dt * (stop - pitch) / (next - pitch);
                return (stop - start) / asked / (left - entered.unwrap());
            }
            pitch = next;
            time += dt;
        }
        panic!("{level:?} at {fps} fps never reached the end");
    }

    /// The first-person pitch slows into the end of its range by the same share at any frame
    /// rate, and the orbit levels do not slow.
    #[test]
    fn the_pitch_slows_into_the_end_alike_at_any_frame_rate() {
        for fps in [30.0, 60.0, 144.0, 240.0] {
            let first = kept_over_the_last_tenth(CameraZoomLevel::FirstPerson, fps);
            assert!(
                (first - FIRST_PERSON_END_SHARE).abs() < 0.01,
                "first person at {fps} fps keeps {first}"
            );
            for level in [CameraZoomLevel::ThirdPerson, CameraZoomLevel::Drone] {
                let kept = kept_over_the_last_tenth(level, fps);
                assert!(
                    (kept - 1.0).abs() < 0.01,
                    "{level:?} at {fps} fps keeps {kept}"
                );
            }
        }
    }

    /// A first-person pitch within the last tenth of its range slows only while it runs into
    /// the end, not while it moves away from it.
    #[test]
    fn only_a_pitch_running_into_the_end_slows() {
        let level = Some(CameraZoomLevel::FirstPerson);
        let near_end = 0.95 * pitch_limit(CameraZoomLevel::FirstPerson);
        // the pitch turned over three frames from rest, from `pitch`
        let turn = |mut pitch: f32, input: Vec2| {
            run(&mut LookAxes::default(), level, 3, input, &mut pitch, FRAME).y
        };
        let (down, up) = (Vec2::new(0.0, 5.0), Vec2::new(0.0, -5.0));
        let (free, away) = (turn(0.0, down), turn(near_end, down));
        assert!((away - free).abs() < 1e-6, "{free} {away}");
        let (free, into) = (turn(0.0, up), turn(near_end, up));
        assert!(into > 0.0 && into < free, "{free} {into}");
    }

    /// A change of level starts both axes from rest.
    #[test]
    fn a_new_level_starts_at_rest() {
        let mut axes = LookAxes::default();
        let mut pitch = 0.0;
        run(
            &mut axes,
            Some(CameraZoomLevel::ThirdPerson),
            30,
            Vec2::new(10.0, 0.0),
            &mut pitch,
            FRAME,
        );
        let turn = run(
            &mut axes,
            Some(CameraZoomLevel::FirstPerson),
            1,
            Vec2::ZERO,
            &mut pitch,
            FRAME,
        );
        assert_eq!(turn, Vec2::ZERO);
    }

    /// The raw setting turns at the look speed at once, with no easing.
    #[test]
    fn raw_input_turns_at_once() {
        let turn = LookAxes::default().turn(
            Some(CameraZoomLevel::ThirdPerson),
            Vec2::new(10.0, 10.0),
            0.0,
            CameraSmoothing::Raw,
            FRAME,
        );
        assert!(
            (turn + Vec2::splat(10.0 * LOOK_RADIANS_PER_UNIT)).length() < 1e-6,
            "{turn}"
        );
    }
}
