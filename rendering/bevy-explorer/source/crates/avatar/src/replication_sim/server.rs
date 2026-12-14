//! The Pulse server as one observer sees one subject, after `services/catalyst/comms`'s peer
//! simulation: each input that changes the subject's state becomes its newest, stamped with the
//! time it arrived, and an input the newest state already matches is dropped, as the server's
//! `matches_player_state` drops it, so a player standing still goes silent; on each tick the observer is sent what changed since the state last sent to it, as a delta
//! against that state, unreliable and sequenced. The first state goes out as the join, and a
//! resync is answered with the full state, both reliable. Several inputs between two ticks leave
//! only the last.

use alloy_core::primitives::Address;
use dcl_component::proto_components::pulse;

/// The subject's id on the observer's connection.
const SUBJECT: u32 = 7;
/// The server tick of the run's start, milliseconds, far from zero as a running server's is.
const CLOCK_START_MS: f64 = 1_000_000.0;

/// What the server sends the observer on one tick, and whether it goes reliable.
pub type Outgoing = (pulse::ServerMessage, bool);

struct Snapshot {
    seq: u32,
    tick: u32,
    state: pulse::PlayerState,
}

pub struct Server {
    wallet: Address,
    latest: Option<Snapshot>,
    /// The sequence and state last sent to the observer.
    sent: Option<(u32, pulse::PlayerState)>,
    resync_requested: bool,
}

impl Server {
    pub fn new(wallet: Address) -> Self {
        Self {
            wallet,
            latest: None,
            sent: None,
            resync_requested: false,
        }
    }

    /// An input from the subject that arrived at `at_ms`.
    pub fn input(&mut self, at_ms: f64, state: pulse::PlayerState) {
        if self
            .latest
            .as_ref()
            .is_some_and(|latest| matches_player_state(&latest.state, &state))
        {
            return;
        }
        let seq = self.latest.as_ref().map_or(1, |latest| latest.seq + 1);
        self.latest = Some(Snapshot {
            seq,
            tick: (CLOCK_START_MS + at_ms).round() as u32,
            state,
        });
    }

    /// A resync request from the observer.
    pub fn resync(&mut self, _request: pulse::ResyncRequest) {
        self.resync_requested = true;
    }

    /// What one tick sends the observer.
    pub fn tick(&mut self) -> Option<Outgoing> {
        use pulse::server_message::Message;

        let latest = self.latest.as_ref()?;
        let full = || pulse::PlayerStateFull {
            subject_id: SUBJECT,
            sequence: latest.seq,
            server_tick: latest.tick,
            state: Some(latest.state.clone()),
        };
        let (message, reliable) = match &self.sent {
            None => (
                Message::PlayerJoined(pulse::PlayerJoined {
                    user_id: format!("{:#x}", self.wallet),
                    profile_version: 1,
                    state: Some(full()),
                    realm: "rig".to_owned(),
                }),
                true,
            ),
            Some(_) if self.resync_requested => (Message::PlayerStateFull(full()), true),
            Some((seq, _)) if *seq == latest.seq => return None,
            Some((seq, from)) => (Message::PlayerStateDelta(delta(*seq, from, latest)), false),
        };
        self.resync_requested = false;
        self.sent = Some((latest.seq, latest.state.clone()));
        Some((
            pulse::ServerMessage {
                message: Some(message),
            },
            reliable,
        ))
    }
}

/// Whether `state` changes nothing the server keeps of `current`: the fields its
/// `PeerSnapshot::matches_player_state` compares. The rig never teleports, and the server keeps a
/// pointing target only while the pointing flag is set.
fn matches_player_state(current: &pulse::PlayerState, state: &pulse::PlayerState) -> bool {
    let point = |s: &pulse::PlayerState| {
        (s.state_flags & pulse::PlayerAnimationFlags::PointingAt as u32 != 0).then_some((
            s.point_at_x,
            s.point_at_y,
            s.point_at_z,
        ))
    };
    current.parcel_index == state.parcel_index
        && current.position_x == state.position_x
        && current.position_y == state.position_y
        && current.position_z == state.position_z
        && current.velocity_x == state.velocity_x
        && current.velocity_y == state.velocity_y
        && current.velocity_z == state.velocity_z
        && current.rotation_y == state.rotation_y
        && current.jump_count == state.jump_count
        && current.movement_blend == state.movement_blend
        && current.slide_blend == state.slide_blend
        && current.head_yaw == state.head_yaw
        && current.head_pitch == state.head_pitch
        && point(current) == point(state)
        && current.state_flags == state.state_flags
        && current.glide_state == state.glide_state
}

/// The tier 0 delta from `from` (sequence `baseline_seq`) to `to`: the fields that changed.
fn delta(
    baseline_seq: u32,
    from: &pulse::PlayerState,
    to: &Snapshot,
) -> pulse::PlayerStateDeltaTier0 {
    let s = &to.state;
    let changed = |a: u32, b: u32| (a != b).then_some(b);
    pulse::PlayerStateDeltaTier0 {
        subject_id: SUBJECT,
        baseline_seq,
        new_seq: to.seq,
        server_tick: to.tick,
        parcel_index: (from.parcel_index != s.parcel_index).then_some(s.parcel_index),
        position_x: changed(from.position_x, s.position_x),
        position_y: changed(from.position_y, s.position_y),
        position_z: changed(from.position_z, s.position_z),
        velocity_x: changed(from.velocity_x, s.velocity_x),
        velocity_y: changed(from.velocity_y, s.velocity_y),
        velocity_z: changed(from.velocity_z, s.velocity_z),
        rotation_y: changed(from.rotation_y, s.rotation_y),
        movement_blend: changed(from.movement_blend, s.movement_blend),
        slide_blend: changed(from.slide_blend, s.slide_blend),
        head_yaw: s.head_yaw.filter(|_| from.head_yaw != s.head_yaw),
        head_pitch: s.head_pitch.filter(|_| from.head_pitch != s.head_pitch),
        state_flags: changed(from.state_flags, s.state_flags),
        glide_state: (from.glide_state != s.glide_state).then_some(s.glide_state),
        jump_count: (from.jump_count != s.jump_count).then_some(s.jump_count),
        point_at_x: s.point_at_x.filter(|_| from.point_at_x != s.point_at_x),
        point_at_y: s.point_at_y.filter(|_| from.point_at_y != s.point_at_y),
        point_at_z: s.point_at_z.filter(|_| from.point_at_z != s.point_at_z),
    }
}

#[cfg(test)]
mod tests {
    use comms::pulse::PulseParcelGrid;

    use super::*;
    use crate::replication_sim::{
        rig::{SOURCE_WALLET, TICK},
        sender::Sender,
        source::{Scenario, SOURCE_FRAME},
    };

    /// a player standing still keeps sending its unchanged state, and the server sends the
    /// observer nothing of it past the join
    #[test]
    fn a_standing_source_sends_nothing_after_the_join() {
        let mut sender = Sender::new(SOURCE_WALLET, PulseParcelGrid::default());
        let mut server = Server::new(SOURCE_WALLET);
        let frames_a_tick = (TICK / SOURCE_FRAME).round() as usize;
        let (mut inputs, mut messages) = (0, Vec::new());
        for (i, frame) in Scenario::stand().frames.iter().enumerate() {
            if let Some(sent) = sender.frame(frame) {
                inputs += 1;
                server.input(frame.t * 1000.0, sent.state.expect("on the grid"));
            }
            if i % frames_a_tick == 0 {
                messages.extend(server.tick());
            }
        }
        assert!(inputs > 2, "the sender's keepalives: {inputs} inputs");
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(matches!(
            messages[0].0.message,
            Some(pulse::server_message::Message::PlayerJoined(_))
        ));
    }
}
