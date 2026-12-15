//! The silence probe: a remote avatar whose newest Pulse state is moving, and that has heard
//! nothing since for a few of its delta intervals, asks Pulse for its state.
//!
//! Pulse drops an input that changes nothing and sends no delta while a player's state stays the
//! same, so a still player is silent. The delta that stopped the player goes unreliable: when it
//! is lost, the silence looks the same, and the avatar would run past its last moving state and
//! hold there until the player moves again. The probe is one `Resync` from the state held
//! ([`comms::pulse::PulseDecoder::probe_at`]): the server answers with the newer state it holds, or
//! with the same one, which the decoder drops.
//!
//! The playback raises a [`SilenceProbe`] every frame while the silence lasts, only at a nearer
//! tier's cadence (the far tier sends no velocity). Comms decides which go: once a silence, one a
//! second for an avatar, ten a second on average for the client, in bursts of up to ten, and while
//! the whole connection is silent, none until it has been for a second (`send_silence_probes` in
//! `comms::pulse::plugin`).

use bevy::prelude::*;
use common::structs::PlayerAddress;
use comms::pulse::{plugin::SilenceProbe, REST_SPEED};

use super::{RemoteTimeline, SENDER_CLOCK_EPOCH};

/// The silence that starts a probe, in delta intervals of the avatar's cadence: a single lost
/// delta leaves a gap of two.
const PROBE_SILENCE_INTERVALS: f64 = 3.0;
/// The shortest silence that starts a probe, seconds.
const PROBE_MIN_SILENCE_SECS: f64 = 0.3;
/// The delta interval of an avatar whose cadence is not measured yet, seconds: the sender's.
const NOMINAL_INTERVAL_SECS: f64 = 0.1;

impl RemoteTimeline {
    /// The Pulse sequence of the avatar's newest state, when that is a Pulse state that moves, and
    /// nothing has been received since for [`PROBE_SILENCE_INTERVALS`] of its
    /// cadence (at least [`PROBE_MIN_SILENCE_SECS`]) by `now_real`, real seconds.
    pub(crate) fn silent_in_motion(&self, now_real: f64) -> Option<u32> {
        let newest = self.newest?;
        if newest.sample.clock_epoch == SENDER_CLOCK_EPOCH {
            return None;
        }
        self.silent_after_motion(now_real)
    }

    /// [`Self::silent_in_motion`] whatever clock the newest state is timed on: the self replica's
    /// ghost plays Pulse states on the sender's clock.
    pub(crate) fn silent_after_motion(&self, now_real: f64) -> Option<u32> {
        let newest = self.newest?;
        let sample = newest.sample;
        // A state the sender would not send as a stop moves. A lost stop from a slower state
        // leaves the avatar a few centimetres off, but the probe costs one request a silence, so
        // it asks anyway.
        let moving = sample
            .pose
            .velocity
            .is_some_and(|velocity| velocity.length() >= REST_SPEED);
        // a far-tier state carries no velocity, so never moves here
        if !moving {
            return None;
        }
        let interval = self.cadence.interval().unwrap_or(NOMINAL_INTERVAL_SECS);
        let silence = (PROBE_SILENCE_INTERVALS * interval).max(PROBE_MIN_SILENCE_SECS);
        (now_real - sample.received_secs >= silence).then_some(newest.seq)
    }
}

/// Raises a [`SilenceProbe`] for each remote avatar silent in motion
/// ([`RemoteTimeline::silent_in_motion`]).
pub(super) fn probe_silent_avatars(
    timelines: Query<(&RemoteTimeline, &PlayerAddress)>,
    real: Res<Time<Real>>,
    mut probes: EventWriter<SilenceProbe>,
) {
    let now = real.elapsed_secs_f64();
    for (timeline, address) in &timelines {
        if let Some(seq) = timeline.silent_in_motion(now) {
            probes.write(SilenceProbe {
                address: address.0,
                seq,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use alloy_core::primitives::Address;
    use bevy::time::TimeUpdateStrategy;
    use common::structs::ForeignAvatar;
    use comms::{
        global_crdt::{position_event, PlayerPositionEvent, PlayerSceneAnimEvent},
        pulse::{PulseReceipt, PulseSampleKind},
    };
    use dcl_component::proto_components::kernel::comms::rfc4;

    use super::*;
    use crate::foreign_dynamics::add_playback_systems;

    /// A 60 Hz frame.
    const FRAME: Duration = Duration::from_micros(16_667);
    /// Server clock minus the receiver's real clock, seconds.
    const SERVER_AHEAD: f64 = 1000.0;
    /// How long a delta takes to reach the transport, seconds.
    const PATH: f64 = 0.02;

    /// The playback systems at 60 frames a second, with `avatars` remote avatars that have
    /// received nothing yet.
    fn app_with(avatars: usize) -> (App, Vec<Entity>) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME))
            .add_event::<PlayerPositionEvent>()
            .add_event::<PlayerSceneAnimEvent>();
        add_playback_systems(&mut app);
        let avatars = (0..avatars)
            .map(|i| {
                app.world_mut()
                    .spawn((
                        ForeignAvatar,
                        PlayerAddress(Address::repeat_byte(i as u8 + 1)),
                        Transform::default(),
                    ))
                    .id()
            })
            .collect();
        // the clocks read zero until their second update
        app.update();
        (app, avatars)
    }

    /// A Pulse state of `kind` at sequence `seq` and server time `s`, at `x` on the x axis moving
    /// along it at `speed`, read by the transport [`PATH`] after it was sent; `None` for a state
    /// without a receipt.
    fn state(
        app: &App,
        avatar: Entity,
        (seq, s): (u32, f64),
        x: f32,
        speed: f32,
        kind: Option<PulseSampleKind>,
    ) -> (f64, PlayerPositionEvent) {
        let received = s - SERVER_AHEAD + PATH;
        let first = app.world().resource::<Time<Real>>().first_update().unwrap();
        let receipt = kind.map(|kind| PulseReceipt {
            kind,
            seq,
            clock_epoch: 0,
            received_at: first + Duration::from_secs_f64(received),
        });
        let movement = rfc4::Movement {
            position_x: x,
            velocity_x: speed,
            is_grounded: true,
            ..Default::default()
        };
        (
            received,
            position_event(&movement, avatar, s, false, receipt),
        )
    }

    /// Deltas of a walk along +x at 1 m/s from server time `s0`, `count` of them `step` seconds
    /// apart at sequences 1, 2 and on, the last one at `last_speed`.
    fn walk_every(
        app: &App,
        avatar: Entity,
        (s0, step): (f64, f64),
        count: usize,
        last_speed: f32,
        kind: Option<PulseSampleKind>,
    ) -> Vec<(f64, PlayerPositionEvent)> {
        (0..count)
            .map(|k| {
                let speed = if k + 1 == count { last_speed } else { 1.0 };
                let s = s0 + step * k as f64;
                let x = (step * k as f64) as f32;
                state(app, avatar, (k as u32 + 1, s), x, speed, kind)
            })
            .collect()
    }

    /// [`walk_every`] 100 ms, the nearer tiers' cadence.
    fn walk(
        app: &App,
        avatar: Entity,
        s0: f64,
        count: usize,
        last_speed: f32,
        kind: Option<PulseSampleKind>,
    ) -> Vec<(f64, PlayerPositionEvent)> {
        walk_every(app, avatar, (s0, 0.1), count, last_speed, kind)
    }

    /// Plays `states` frame by frame until `until`, real seconds: each is decoded in the frame its
    /// receipt falls in. Returns each probe raised with the real time of its frame.
    fn play(
        app: &mut App,
        mut states: Vec<(f64, PlayerPositionEvent)>,
        until: f64,
    ) -> Vec<(f64, SilenceProbe)> {
        states.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut states = std::collections::VecDeque::from(states);
        let mut probes = Vec::new();
        loop {
            let now = app.world().resource::<Time<Real>>().elapsed_secs_f64();
            if now > until {
                return probes;
            }
            let next = now + FRAME.as_secs_f64();
            while states.front().is_some_and(|(r, _)| *r <= next) {
                let (_, ev) = states.pop_front().unwrap();
                app.world_mut().send_event(ev);
            }
            app.update();
            let now = app.world().resource::<Time<Real>>().elapsed_secs_f64();
            probes.extend(
                app.world_mut()
                    .resource_mut::<Events<SilenceProbe>>()
                    .drain()
                    .map(|probe| (now, probe)),
            );
        }
    }

    /// The last of ten deltas 100 ms apart moves and nothing comes after it: the probe is raised
    /// three delta intervals after it was read, at its sequence, every frame until the stop
    /// comes, and not after it.
    #[test]
    fn a_moving_avatar_raises_a_probe_from_three_intervals_until_a_state_comes() {
        let (mut app, avatars) = app_with(1);
        let avatar = avatars[0];
        let mut states = walk(
            &app,
            avatar,
            SERVER_AHEAD + 0.1,
            10,
            1.0,
            Some(PulseSampleKind::Delta),
        );
        let last_read = states.last().unwrap().0;
        // the stop, half a second into the silence
        let (stop_read, stop) = state(
            &app,
            avatar,
            (11, SERVER_AHEAD + 1.55),
            1.0,
            0.0,
            Some(PulseSampleKind::ResyncReply),
        );
        states.push((stop_read, stop));
        let probes = play(&mut app, states, stop_read + 2.0);

        let (first, _) = probes.first().expect("no probe");
        let silence = first - last_read;
        assert!(
            (0.3..0.3 + 2.0 * FRAME.as_secs_f64()).contains(&silence),
            "raised {silence} s after the last state"
        );
        let expected = SilenceProbe {
            address: Address::repeat_byte(1),
            seq: 10,
        };
        assert!(
            probes.iter().all(|(_, probe)| *probe == expected),
            "{probes:?}"
        );
        let frames = ((stop_read - first) / FRAME.as_secs_f64()) as usize;
        assert!(
            probes.len().abs_diff(frames) <= 2,
            "{} probes in {frames} frames",
            probes.len()
        );
        assert!(probes
            .iter()
            .all(|(at, _)| *at <= stop_read + FRAME.as_secs_f64()));
    }

    /// In one run, a walking avatar whose last state moves is probed, and so is one whose last
    /// state creeps at 0.1 m/s; one that stands, one off Pulse and one at the far tier's cadence
    /// are never.
    #[test]
    fn only_a_moving_pulse_avatar_at_a_nearer_tier_is_probed() {
        let (mut app, avatars) = app_with(5);
        let pulse = Some(PulseSampleKind::Delta);
        let s0 = SERVER_AHEAD + 0.1;
        let mut states = walk(&app, avatars[0], s0, 10, 1.0, pulse);
        states.extend(walk(&app, avatars[1], s0, 10, 0.1, pulse));
        states.extend(walk(&app, avatars[2], s0, 10, 0.0, pulse));
        states.extend(walk(&app, avatars[3], s0, 10, 1.0, None));
        states.extend(walk_every(&app, avatars[4], (s0, 0.2), 10, 1.0, pulse));
        let probes = play(&mut app, states, 5.0);
        let mut probed: Vec<_> = probes.iter().map(|(_, probe)| probe.address).collect();
        probed.sort();
        probed.dedup();
        assert_eq!(
            probed,
            [Address::repeat_byte(1), Address::repeat_byte(2)],
            "{probes:?}"
        );
    }
}
