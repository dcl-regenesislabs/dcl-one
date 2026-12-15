use std::collections::HashSet;

use alloy_core::primitives::Address;
use dcl_component::proto_components::pulse;

use super::*;

const SUBJECT: u32 = 42;
const WALLET: &str = "0x0000000000000000000000000000000000000001";

fn decoder_with_retry_gap(now: Instant) -> PulseDecoder {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);
    let events = decoder.handle_at(delta(SUBJECT, 7, 8, 1500, 5.0), now);
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
    decoder
}

#[test]
fn unanswered_resyncs_retry_at_bounded_deadlines_without_inbound_packets() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    for seconds in [1, 3, 7, 12, 17, 22] {
        let deadline = now + Duration::from_secs(seconds);
        assert!(decoder
            .retry_resyncs(deadline - Duration::from_nanos(1))
            .is_empty());
        let events = decoder.retry_resyncs(deadline);
        assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
        assert!(decoder.retry_resyncs(deadline).is_empty());
    }
}

#[test]
fn a_late_retry_poll_makes_one_attempt_and_schedules_from_the_current_time() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    let later = now + Duration::from_secs(3600);
    assert!(is_one_resync(&decoder.retry_resyncs(later), SUBJECT, 5));
    assert!(decoder.retry_resyncs(later).is_empty());
    assert!(decoder
        .retry_resyncs(later + Duration::from_millis(1999))
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(later + Duration::from_secs(2)),
        SUBJECT,
        5
    ));
}

#[test]
fn stale_and_equal_snapshots_and_duplicate_gaps_preserve_retry_deadlines() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    for message in [
        player_state_full(4, 900, 0.0),
        player_state_full(5, 1000, 1.0),
        emote_started(5, 1100, "wave", 1.0),
        emote_stopped(5, 1200, 1.0),
        delta(SUBJECT, 7, 8, 1500, 5.0),
    ] {
        decoder.handle_at(message, now + Duration::from_millis(900));
    }
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(1)),
        SUBJECT,
        5
    ));
    for message in [
        player_state_full(4, 900, 0.0),
        emote_started(5, 1100, "wave", 1.0),
        delta(SUBJECT, 7, 8, 1500, 5.0),
    ] {
        decoder.handle_at(message, now + Duration::from_secs(2));
    }
    assert!(decoder
        .retry_resyncs(now + Duration::from_millis(2999))
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(3)),
        SUBJECT,
        5
    ));
}

#[test]
fn sequence_progress_resets_backoff_and_recovery_stops_all_retries() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    decoder.retry_resyncs(now + Duration::from_secs(1));
    let progress_at = now + Duration::from_millis(1500);
    let events = decoder.handle_at(player_state_full(6, 1400, 4.0), progress_at);
    assert!(events
        .iter()
        .any(|event| matches!(event, PulseEvent::Resync(request) if request.known_seq == 6)));
    assert!(decoder
        .retry_resyncs(progress_at + Duration::from_millis(999))
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(progress_at + Duration::from_secs(1)),
        SUBJECT,
        6
    ));
    let recovered_at = progress_at + Duration::from_millis(1100);
    decoder.handle_at(player_state_full(7, 1450, 4.0), recovered_at);
    assert!(decoder.pending_resync.is_empty());
    assert!(decoder
        .retry_resyncs(recovered_at + Duration::from_secs(60))
        .is_empty());
}

#[test]
fn a_displaced_delta_destination_keeps_retrying_after_its_payload_is_gone() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    decoder.handle_at(delta(SUBJECT, 6, 7, 1400, 4.0), now);
    let progressed_at = now + Duration::from_millis(100);
    decoder.handle_at(player_state_full(6, 1300, 3.0), progressed_at);
    assert!(decoder.subjects[&SUBJECT].pending_delta.is_none());
    assert_eq!(decoder.subjects[&SUBJECT].last_seq, 7);
    assert!(is_one_resync(
        &decoder.retry_resyncs(progressed_at + Duration::from_secs(1)),
        SUBJECT,
        7
    ));
}

#[test]
fn retry_deadlines_end_with_the_subject_or_connection_lifetime() {
    let now = Instant::now();
    for ending in ["left", "reset", "rejoined", "id-reused", "wallet-replaced"] {
        let mut decoder = decoder_with_retry_gap(now);
        match ending {
            "left" => {
                decoder.handle_at(
                    server_msg(pulse::server_message::Message::PlayerLeft(
                        pulse::PlayerLeft {
                            subject_id: SUBJECT,
                        },
                    )),
                    now,
                );
            }
            "reset" => {
                decoder.reset();
            }
            "rejoined" => {
                decoder.handle_at(server_msg(joined(9, (1.0, 2.0, 3.0), 0)), now);
            }
            "id-reused" => {
                let pulse::server_message::Message::PlayerJoined(mut replacement) =
                    joined(0, (1.0, 2.0, 3.0), 0)
                else {
                    unreachable!()
                };
                replacement.user_id = "0x0000000000000000000000000000000000000002".to_owned();
                decoder.handle_at(
                    server_msg(pulse::server_message::Message::PlayerJoined(replacement)),
                    now,
                );
            }
            "wallet-replaced" => {
                let pulse::server_message::Message::PlayerJoined(mut replacement) =
                    joined(0, (1.0, 2.0, 3.0), 0)
                else {
                    unreachable!()
                };
                replacement.state.as_mut().unwrap().subject_id = SUBJECT + 1;
                decoder.handle_at(
                    server_msg(pulse::server_message::Message::PlayerJoined(replacement)),
                    now,
                );
            }
            _ => unreachable!(),
        }
        assert!(decoder.pending_resync.is_empty(), "{ending}");
        assert!(
            decoder
                .retry_resyncs(now + Duration::from_secs(60))
                .is_empty(),
            "{ending}"
        );
    }
}

#[test]
fn subjects_have_independent_retry_deadlines_and_recovery() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    let pulse::server_message::Message::PlayerJoined(mut other) = joined(5, (1.0, 2.0, 3.0), 0)
    else {
        unreachable!()
    };
    other.user_id = "0x0000000000000000000000000000000000000002".to_owned();
    other.state.as_mut().unwrap().subject_id = SUBJECT + 1;
    decoder.handle_at(
        server_msg(pulse::server_message::Message::PlayerJoined(other)),
        now,
    );
    decoder.handle_at(
        delta(SUBJECT + 1, 7, 8, 1500, 5.0),
        now + Duration::from_millis(500),
    );
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(1)),
        SUBJECT,
        5
    ));
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_millis(1500)),
        SUBJECT + 1,
        5
    ));
    decoder.handle_at(
        player_state_full(7, 1400, 3.0),
        now + Duration::from_secs(2),
    );
    assert!(decoder
        .retry_resyncs(now + Duration::from_secs(3))
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_millis(3500)),
        SUBJECT + 1,
        5
    ));
}

// Parcel (10, 20) under the default grid: min_x = min_z = -150 - 2 = -152, width = 318.
// index = (10 - -152) + (20 - -152) * 318 = 162 + 172*318 = 54858. World base = (160, _, 320).
const PARCEL_INDEX: i32 = 54858;

fn wallet() -> Address {
    WALLET.parse().unwrap()
}

fn server_msg(message: pulse::server_message::Message) -> pulse::ServerMessage {
    pulse::ServerMessage {
        message: Some(message),
    }
}

fn player_state(local: (f32, f32, f32), flags: u32) -> pulse::PlayerState {
    pulse::PlayerState {
        parcel_index: PARCEL_INDEX,
        position_x: pulse::PlayerState::position_x_quantized(local.0),
        position_y: pulse::PlayerState::position_y_quantized(local.1),
        position_z: pulse::PlayerState::position_z_quantized(local.2),
        state_flags: flags,
        ..Default::default()
    }
}

fn joined(sequence: u32, local: (f32, f32, f32), flags: u32) -> pulse::server_message::Message {
    pulse::server_message::Message::PlayerJoined(pulse::PlayerJoined {
        user_id: WALLET.to_string(),
        profile_version: 7,
        state: Some(pulse::PlayerStateFull {
            subject_id: SUBJECT,
            sequence,
            server_tick: 1000,
            state: Some(player_state(local, flags)),
        }),
        // announced by the server since protocol #31; the decoder does not read it yet
        realm: String::new(),
    })
}

fn only_movement(events: Vec<PulseEvent>) -> rfc4::Movement {
    let mut found = None;
    for event in events {
        if let PulseEvent::Movement { movement, .. } = event {
            assert!(found.is_none(), "expected exactly one Movement event");
            found = Some(*movement);
        }
    }
    found.expect("no Movement event")
}

fn approx(a: f32, b: f32) {
    assert!((a - b).abs() < 0.05, "expected ~{b}, got {a}");
}

fn movement_timestamps(events: Vec<PulseEvent>) -> Vec<f64> {
    events
        .into_iter()
        .filter_map(|event| match event {
            PulseEvent::Movement { timestamp, .. } => Some(timestamp),
            _ => None,
        })
        .collect()
}

/// Real ticks captured from a live session, where a peer's stop went missing. They are milliseconds
/// and only ~100ms apart at ~2.35e9, which is past the point where an `f32` can tell them apart:
/// all three collapse onto 2350530.75. The receiver drops any update that is not strictly newer
/// than the last applied one, so the deltas that decelerated and then zeroed the peer's velocity
/// were discarded, and the avatar kept dead-reckoning at its last-known speed indefinitely.
#[test]
fn consecutive_ticks_stay_distinct_at_realistic_magnitudes() {
    const TICKS: [u32; 3] = [2350530722, 2350530821, 2350530940];

    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 5, TICKS[0] - 100, 1.0));

    let stamps: Vec<f64> = TICKS
        .iter()
        .enumerate()
        .flat_map(|(i, tick)| {
            let delta = pulse::PlayerStateDeltaTier0 {
                subject_id: SUBJECT,
                baseline_seq: 5 + i as u32,
                new_seq: 6 + i as u32,
                server_tick: *tick,
                position_x: Some(128 + i as u32),
                ..Default::default()
            };
            movement_timestamps(decoder.handle(server_msg(
                pulse::server_message::Message::PlayerStateDelta(delta),
            )))
        })
        .collect();

    assert_eq!(
        stamps.len(),
        TICKS.len(),
        "every delta should emit movement"
    );
    for (a, b) in stamps.iter().zip(stamps.iter().skip(1)) {
        assert!(
            b > a,
            "ticks must stay strictly increasing after conversion, got {a} then {b}"
        );
    }
    // and the gaps must survive intact, not just be non-zero
    assert!((stamps[1] - stamps[0] - 0.099).abs() < 1e-6);
    assert!((stamps[2] - stamps[1] - 0.119).abs() < 1e-6);
}

#[test]
fn parcel_decode_matches_server_scheme() {
    let grid = PulseParcelGrid::default();
    let world = grid.decode_to_world(PARCEL_INDEX, Vec3::new(1.0, 2.0, 3.0));
    approx(world.x, 161.0); // 10*16 + 1
    approx(world.y, 2.0);
    approx(world.z, 323.0); // 20*16 + 3
}

#[test]
fn encoding_covers_the_grid_edges_and_refuses_beyond_them() {
    // Default grid: x in [-152, 165], z in [-152, 160] (bounds plus 2 padding), 16 m parcels.
    let grid = PulseParcelGrid::default();
    let at = |x: f32, z: f32| grid.encode_to_parcel(Vec3::new(x, 0.0, z));
    let (width, height) = (165 - -152 + 1, 160 - -152 + 1);

    assert_eq!(at(-152.0 * 16.0, -152.0 * 16.0).unwrap().0, 0);
    let (last, local) = at(166.0 * 16.0 - 0.01, 161.0 * 16.0 - 0.01).unwrap();
    assert_eq!(last, width * height - 1);
    assert!(local.x < 16.0 && local.z < 16.0);
    // A round trip through the decoder lands on the same spot.
    let world = Vec3::new(161.0, 2.0, 323.0);
    let (index, local) = grid.encode_to_parcel(world).unwrap();
    assert_eq!(grid.decode_to_world(index, local), world);

    // One past each edge: z would be an index the server refuses, x would wrap into another row.
    assert_eq!(at(-152.0 * 16.0 - 0.01, 0.0), None);
    assert_eq!(at(166.0 * 16.0, 0.0), None);
    assert_eq!(at(0.0, -152.0 * 16.0 - 0.01), None);
    assert_eq!(at(0.0, 161.0 * 16.0), None);
    assert_eq!(at(f32::MAX, 0.0), None);
    assert_eq!(at(0.0, f32::MIN), None);
    assert_eq!(at(f32::NAN, 0.0), None);
}

#[test]
fn clamping_moves_a_position_onto_the_nearest_edge() {
    let grid = PulseParcelGrid::default();
    let (index, local) = grid.encode_clamped(Vec3::new(1e9, 2.0, -1e9)).unwrap();
    // Far x edge (165) in the near z row (-152).
    assert_eq!(index, 165 - -152);
    assert!(local.x < 16.0 && local.z >= 0.0 && local.y == 2.0);
    let inside = Vec3::new(161.0, 2.0, 323.0);
    assert_eq!(grid.encode_clamped(inside), grid.encode_to_parcel(inside));
    assert_eq!(grid.encode_clamped(Vec3::NAN), None);
}

#[test]
fn skipped_inputs_and_teleports_are_logged_apart() {
    let mut log = OutOfGridLog::default();
    let now = Instant::now();

    assert!(log.should_log(OutOfGrid::Input, now));
    assert!(!log.should_log(OutOfGrid::Input, now));
    // A stream of skipped inputs does not hide a skipped teleport.
    assert!(log.should_log(OutOfGrid::Teleport, now));
    assert!(log.should_log(OutOfGrid::Input, now + OUT_OF_GRID_LOG_INTERVAL));
}

#[test]
fn movement_outside_the_grid_has_no_pulse_state() {
    let movement = rfc4::Movement {
        position_x: 0.0,
        position_z: 161.0 * 16.0,
        ..Default::default()
    };

    assert_eq!(from_movement(&movement, &PulseParcelGrid::default()), None);
}

#[test]
fn join_emits_alias_and_world_movement() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    let grounded = pulse::PlayerAnimationFlags::Grounded as u32;
    let events = decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), grounded)));

    let join = events
        .iter()
        .find_map(|e| match e {
            PulseEvent::Joined {
                subject_id,
                address,
                profile_version,
                ..
            } => Some((*subject_id, *address, *profile_version)),
            _ => None,
        })
        .expect("no Joined event");
    assert_eq!(join, (SUBJECT, wallet(), 7));

    let movement = only_movement(events);
    approx(movement.position_x, 161.0);
    approx(movement.position_z, 323.0);
    assert!(movement.is_grounded);
    // stated whole: here, that no clip plays
    assert_eq!(
        movement.scene_driven_animation,
        Some(rfc4::SceneDrivenAnimation {
            scene_hash: Some(String::new()),
            ..Default::default()
        })
    );
}

#[test]
fn in_sequence_delta_applies_and_dequantizes() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    // position_x is local, 8 bits over [0,16]; encoded 128 → 128/255*16 ≈ 8.031.
    let delta = pulse::PlayerStateDeltaTier0 {
        subject_id: SUBJECT,
        baseline_seq: 5,
        new_seq: 6,
        server_tick: 1033,
        position_x: Some(128),
        ..Default::default()
    };
    let movement = only_movement(decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(delta),
    )));

    // local x replaced (8.031), y/z carried forward from the join (2, 3); parcel base (160, 320).
    approx(movement.position_x, 168.031);
    approx(movement.position_y, 2.0);
    approx(movement.position_z, 323.0);
}

#[test]
fn head_angles_round_trip_signed() {
    // A left/up look: negative yaw and pitch. Head angles quantize over the unsigned [0, 360]
    // range, so without the sender's `rem_euclid` wrap + receiver's `signed_angle` unwrap these
    // would clamp to 0 — only right/down (positive) would survive.
    let grid = PulseParcelGrid::default();
    let movement = rfc4::Movement {
        position_x: 161.0,
        position_y: 2.0,
        position_z: 323.0,
        head_ik_yaw_enabled: true,
        head_ik_pitch_enabled: true,
        head_yaw: -30.0,
        head_pitch: -20.0,
        ..Default::default()
    };
    let state = from_movement(&movement, &grid).unwrap();

    let mut decoder = PulseDecoder::new(grid);
    let out = only_movement(decoder.handle(server_msg(
        pulse::server_message::Message::PlayerJoined(pulse::PlayerJoined {
            user_id: WALLET.to_string(),
            profile_version: 1,
            state: Some(pulse::PlayerStateFull {
                subject_id: SUBJECT,
                sequence: 1,
                server_tick: 1000,
                state: Some(state),
            }),
            realm: String::new(),
        }),
    )));

    assert!(out.head_ik_yaw_enabled && out.head_ik_pitch_enabled);
    // 7 bits over 360° ≈ 2.83°/step.
    assert!((out.head_yaw - (-30.0)).abs() < 3.0, "yaw {}", out.head_yaw);
    assert!(
        (out.head_pitch - (-20.0)).abs() < 3.0,
        "pitch {}",
        out.head_pitch
    );
}

#[test]
fn sequence_gap_requests_resync_without_applying() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    // baseline_seq 6 is ahead of our last_seq 5 → we missed an intermediate delta.
    let delta = pulse::PlayerStateDeltaTier0 {
        subject_id: SUBJECT,
        baseline_seq: 6,
        new_seq: 7,
        server_tick: 1100,
        position_x: Some(200),
        ..Default::default()
    };
    let events = decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(delta),
    ));

    assert_eq!(events.len(), 1);
    match &events[0] {
        PulseEvent::Resync(r) => {
            assert_eq!(r.subject_id, SUBJECT);
            assert_eq!(r.known_seq, 5);
        }
        other => panic!("expected Resync, got {other:?}"),
    }
}

#[test]
fn stale_delta_is_dropped() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    // new_seq 5 == last_seq 5 → already applied.
    let delta = pulse::PlayerStateDeltaTier0 {
        subject_id: SUBJECT,
        baseline_seq: 4,
        new_seq: 5,
        ..Default::default()
    };
    assert!(decoder
        .handle(server_msg(
            pulse::server_message::Message::PlayerStateDelta(delta)
        ))
        .is_empty());
}

/// A subject not held is about to be announced, with its full state, or has left, and the server
/// answers nothing for a subject out of view. Either way there is nothing to ask for.
#[test]
fn a_delta_for_an_unknown_subject_is_dropped() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    let delta = pulse::PlayerStateDeltaTier0 {
        subject_id: 99,
        baseline_seq: 0,
        new_seq: 1,
        ..Default::default()
    };
    let events = decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(delta),
    ));
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn left_drops_subject_and_emits_address() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(server_msg(pulse::server_message::Message::PlayerLeft(
        pulse::PlayerLeft {
            subject_id: SUBJECT,
        },
    )));
    match &events[0] {
        PulseEvent::Left { address } => assert_eq!(*address, wallet()),
        other => panic!("expected Left, got {other:?}"),
    }

    // After leaving, a delta that would follow on from the join applies to nothing, proving the
    // baseline is gone: it is an unknown subject's, and dropped.
    let delta = pulse::PlayerStateDeltaTier0 {
        subject_id: SUBJECT,
        baseline_seq: 5,
        new_seq: 6,
        ..Default::default()
    };
    let events = decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(delta),
    ));
    assert!(events.is_empty(), "{events:?}");
}

/// Server ticks are `u32` milliseconds since the Pulse server started and roll over after ~49.7
/// days. The converted timestamps must keep increasing across the rollover, or the receiver's
/// strictly-newer gate would drop every update after it.
#[test]
fn ticks_stay_monotonic_across_u32_rollover() {
    const TICKS: [u32; 4] = [u32::MAX - 50, u32::MAX - 10, 30, 70];

    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(pulse::server_message::Message::PlayerJoined(
        pulse::PlayerJoined {
            user_id: WALLET.to_string(),
            profile_version: 7,
            state: Some(pulse::PlayerStateFull {
                subject_id: SUBJECT,
                sequence: 5,
                server_tick: u32::MAX - 100,
                state: Some(player_state((1.0, 2.0, 3.0), 0)),
            }),
            realm: String::new(),
        },
    )));

    let stamps: Vec<f64> = TICKS
        .iter()
        .enumerate()
        .flat_map(|(i, tick)| {
            let delta = pulse::PlayerStateDeltaTier0 {
                subject_id: SUBJECT,
                baseline_seq: 5 + i as u32,
                new_seq: 6 + i as u32,
                server_tick: *tick,
                position_x: Some(128 + i as u32),
                ..Default::default()
            };
            movement_timestamps(decoder.handle(server_msg(
                pulse::server_message::Message::PlayerStateDelta(delta),
            )))
        })
        .collect();

    assert_eq!(stamps.len(), TICKS.len());
    for (a, b) in stamps.iter().zip(stamps.iter().skip(1)) {
        assert!(
            b > a,
            "ticks must stay increasing across the rollover, got {a} then {b}"
        );
    }
    assert!((stamps[1] - stamps[0] - 0.040).abs() < 1e-6);
    assert!((stamps[2] - stamps[1] - 0.041).abs() < 1e-6);
    assert!((stamps[3] - stamps[2] - 0.040).abs() < 1e-6);
}

fn joined_in_realm(
    subject_id: u32,
    wallet: &str,
    realm: &str,
    local: (f32, f32, f32),
) -> pulse::server_message::Message {
    pulse::server_message::Message::PlayerJoined(pulse::PlayerJoined {
        user_id: wallet.to_string(),
        profile_version: 3,
        state: Some(pulse::PlayerStateFull {
            subject_id,
            sequence: 1,
            server_tick: 1000,
            state: Some(player_state(local, 0)),
        }),
        realm: realm.to_string(),
    })
}

fn delta(
    subject_id: u32,
    baseline_seq: u32,
    new_seq: u32,
    tick: u32,
    x: f32,
) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::PlayerStateDelta(
        pulse::PlayerStateDeltaTier0 {
            subject_id,
            baseline_seq,
            new_seq,
            server_tick: tick,
            position_x: Some(pulse::PlayerStateDeltaTier0::position_x_quantized(x)),
            ..Default::default()
        },
    ))
}

/// A realm change despawns every peer client-side while the server keeps its view of them for us,
/// so a quick return brings no re-announcement. The decoder replays what it still holds for that
/// realm — and only that realm — as a join plus a teleport-flagged snapshot of the latest state.
#[test]
fn replay_re_emits_held_subjects_of_that_realm_only() {
    const OTHER_WALLET: &str = "0x0000000000000000000000000000000000000002";
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT + 1,
        OTHER_WALLET,
        "elsewhere",
        (1.0, 2.0, 3.0),
    )));
    // state moves on after the join: the replay must carry the latest, not the join snapshot
    decoder.handle(delta(SUBJECT, 1, 2, 1500, 5.0));
    decoder.handle(server_msg(
        pulse::server_message::Message::PlayerProfileVersionAnnounced(
            pulse::PlayerProfileVersionsAnnounced {
                subject_id: SUBJECT,
                version: 9,
            },
        ),
    ));

    let events = decoder.replay("home");
    assert_eq!(
        events.len(),
        2,
        "one join + one movement for the one home subject"
    );
    let PulseEvent::Joined {
        subject_id,
        address,
        profile_version,
        realm,
        ..
    } = &events[0]
    else {
        panic!("expected Joined first, got {:?}", events[0]);
    };
    assert_eq!(
        (*subject_id, *address, *profile_version),
        (SUBJECT, wallet(), 9)
    );
    assert_eq!(&**realm, "home");
    let PulseEvent::Movement {
        address,
        movement,
        teleport,
        timestamp,
        ..
    } = &events[1]
    else {
        panic!("expected Movement second, got {:?}", events[1]);
    };
    assert_eq!(*address, wallet());
    assert!(
        *teleport,
        "a replayed snapshot is a discontinuity, not travel"
    );
    approx(movement.position_x, 165.0); // 10*16 + 5 after the delta
    assert!(
        (*timestamp - 1.5).abs() < 1e-6,
        "stamped with the delta's tick"
    );

    assert!(decoder.replay("nowhere").is_empty());
    // replay is a read: the other realm's subject is still held for its own return
    assert_eq!(decoder.replay("elsewhere").len(), 2);
}

#[test]
fn reset_forgets_every_subject() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    assert_eq!(decoder.reset(), [wallet()]);
    assert!(decoder.replay("home").is_empty());
    // and a delta for it is now a stranger's: dropped rather than applied
    let events = decoder.handle(delta(SUBJECT, 1, 2, 1500, 5.0));
    assert!(events.is_empty(), "{events:?}");
}

fn teleported(sequence: u32, tick: u32, realm: &str) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::Teleported(
        pulse::TeleportPerformed {
            subject_id: SUBJECT,
            sequence,
            server_tick: tick,
            state: Some(player_state((4.0, 0.0, 4.0), 0)),
            realm: realm.to_string(),
        },
    ))
}

/// An observer in the destination realm filtered out whatever it was sent while the subject was
/// elsewhere, and the server won't re-announce a subject it already has in view, so a teleport
/// into another realm is announced as a join (with the held profile version) ahead of its movement.
/// A teleport within the realm is just movement.
#[test]
fn teleport_into_another_realm_emits_join_first() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "elsewhere",
        (1.0, 2.0, 3.0),
    )));
    decoder.handle(server_msg(
        pulse::server_message::Message::PlayerProfileVersionAnnounced(
            pulse::PlayerProfileVersionsAnnounced {
                subject_id: SUBJECT,
                version: 9,
            },
        ),
    ));

    let events = decoder.handle(teleported(2, 1500, "home"));
    let [PulseEvent::Joined {
        address,
        profile_version,
        realm: join_realm,
        ..
    }, PulseEvent::Movement {
        realm, teleport, ..
    }] = events.as_slice()
    else {
        panic!("expected Joined then Movement, got {events:?}");
    };
    assert_eq!((*address, *profile_version), (wallet(), 9));
    assert_eq!((&**join_realm, &**realm), ("home", "home"));
    assert!(*teleport);

    let events = decoder.handle(teleported(3, 1600, "home"));
    assert!(matches!(events.as_slice(), [PulseEvent::Movement { .. }]));
}

fn player_state_full(sequence: u32, tick: u32, x: f32) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::PlayerStateFull(
        pulse::PlayerStateFull {
            subject_id: SUBJECT,
            sequence,
            server_tick: tick,
            state: Some(player_state((x, 2.0, 3.0), 0)),
        },
    ))
}

fn emote_started(sequence: u32, tick: u32, urn: &str, x: f32) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::EmoteStarted(
        pulse::EmoteStarted {
            subject_id: SUBJECT,
            sequence,
            server_tick: tick,
            emote_id: urn.to_string(),
            player_state: Some(player_state((x, 2.0, 3.0), 0)),
            mask: None,
        },
    ))
}

fn emote_stopped(sequence: u32, tick: u32, x: f32) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::EmoteStopped(
        pulse::EmoteStopped {
            subject_id: SUBJECT,
            server_tick: tick,
            reason: pulse::EmoteStopReason::Completed as i32,
            sequence,
            player_state: Some(player_state((x, 2.0, 3.0), 0)),
        },
    ))
}

/// A delta that carries no field: the subject stays wherever its baseline has it.
fn bare_delta(baseline_seq: u32, new_seq: u32, tick: u32) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::PlayerStateDelta(
        pulse::PlayerStateDeltaTier0 {
            subject_id: SUBJECT,
            baseline_seq,
            new_seq,
            server_tick: tick,
            ..Default::default()
        },
    ))
}

/// Whether `events` is exactly one `Resync`, for `subject_id` from `known_seq`.
fn is_one_resync(events: &[PulseEvent], subject_id: u32, known_seq: u32) -> bool {
    matches!(
        events,
        [PulseEvent::Resync(request)]
            if (request.subject_id, request.known_seq) == (subject_id, known_seq)
    )
}

fn emits_emote_start(events: &[PulseEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, PulseEvent::EmoteStart { .. }))
}

/// The reply to a resync and the regular deltas travel on different channels, so one can arrive
/// leading on from a state we have already passed while advertising a newer destination.
#[test]
fn a_delta_behind_the_baseline_requests_its_newer_destination_without_applying_its_mask() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    // new_seq 6 is ahead of our last_seq 5, but baseline_seq 4 is behind it.
    let events = decoder.handle(delta(SUBJECT, 4, 6, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
    assert_eq!(decoder.subjects[&SUBJECT].last_seq, 5);
    assert_eq!(decoder.subjects[&SUBJECT].latest_pending_seq, 6);
}

#[test]
fn a_late_resync_delta_with_an_old_base_recovers_after_a_full_state_closed_the_gap() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);
    decoder.handle_at(delta(SUBJECT, 6, 7, 1500, 5.0), now);
    decoder.handle_at(player_state_full(8, 1800, 4.0), now);
    assert!(decoder.pending_resync.is_empty());

    let events = decoder.handle_at(delta(SUBJECT, 5, 9, 1900, 9.0), now);
    assert!(is_one_resync(&events, SUBJECT, 8), "{events:?}");
    assert_eq!(decoder.subjects[&SUBJECT].last_seq, 8);
    assert!(decoder.subjects[&SUBJECT].pending_delta.is_none());
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(1)),
        SUBJECT,
        8
    ));
    let events = decoder.handle_at(
        delta(SUBJECT, 8, 9, 2000, 9.0),
        now + Duration::from_secs(1),
    );
    approx(only_movement(events).position_x, 169.0);
    assert!(decoder.pending_resync.is_empty());
    assert!(decoder
        .retry_resyncs(now + Duration::from_secs(60))
        .is_empty());
}

/// A gap shows in every delta after it, so one resync stays in flight per subject until something
/// answers it.
#[test]
fn a_burst_of_gaps_sends_one_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events: Vec<PulseEvent> = [(7, 8), (8, 9), (9, 10)]
        .into_iter()
        .flat_map(|(baseline, new)| decoder.handle(delta(SUBJECT, baseline, new, 1500, 5.0)))
        .collect();

    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
}

#[test]
fn a_consecutive_delta_renews_the_remaining_gap_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    // the stream is back on track, whether this is the resync's reply or just the next in line
    let events = decoder.handle(delta(SUBJECT, 5, 6, 1600, 5.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { .. }, PulseEvent::Resync(request)] if request.known_seq == 6),
        "{events:?}"
    );

    // The remaining gap is already requested from the updated baseline.
    let events = decoder.handle(delta(SUBJECT, 8, 9, 1700, 5.0));
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn a_full_state_clears_the_pending_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    let events = decoder.handle(player_state_full(9, 1600, 5.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { .. }]),
        "{events:?}"
    );

    let events = decoder.handle(delta(SUBJECT, 11, 12, 1700, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 9), "{events:?}");
}

/// An unknown subject's deltas leave nothing waiting on a resync. Once it is held, its gaps ask
/// as any held subject's do: once.
#[test]
fn an_unknown_subject_leaves_nothing_pending() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());

    let events: Vec<PulseEvent> = [(0, 1), (1, 2)]
        .into_iter()
        .flat_map(|(baseline, new)| decoder.handle(delta(99, baseline, new, 1500, 5.0)))
        .collect();
    assert!(events.is_empty(), "{events:?}");
    assert!(decoder.pending_resync.is_empty());

    decoder.handle(server_msg(joined_in_realm(
        99,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    let events: Vec<PulseEvent> = [(3, 4), (4, 5)]
        .into_iter()
        .flat_map(|(baseline, new)| decoder.handle(delta(99, baseline, new, 1600, 5.0)))
        .collect();
    assert!(is_one_resync(&events, 99, 1), "{events:?}");
}

/// A full state travels reliably, so it can arrive behind a delta sent after it, and then describes
/// a place the subject has already left.
#[test]
fn an_older_full_state_does_not_move_the_peer_back() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 5, 6, 1500, 5.0));

    let events = decoder.handle(player_state_full(5, 1400, 1.0));
    assert!(events.is_empty(), "{events:?}");

    // the next delta applies without a resync, onto the position the first delta left
    let events = decoder.handle(bare_delta(6, 7, 1600));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { .. }]),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 165.0); // 10*16 + 5 from the delta, not 161
}

#[test]
fn an_emote_stop_overtaken_by_a_delta_stops_without_moving_back() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(emote_started(6, 1500, "wave", 1.0));
    decoder.handle(delta(SUBJECT, 6, 7, 1600, 5.0));

    // the stop carries the state at sequence 6, which the delta has since moved on from
    let events = decoder.handle(emote_stopped(6, 1700, 1.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::EmoteStop { .. }]),
        "{events:?}"
    );

    let events = decoder.handle(bare_delta(7, 8, 1800));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { .. }]),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 165.0);
}

/// A stop at a sequence is terminal for it: an emote needs a higher sequence to play again.
#[test]
fn a_stop_wins_over_a_start_at_the_same_sequence() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    decoder.handle(emote_stopped(8, 1500, 1.0));
    let events = decoder.handle(emote_started(8, 1600, "wave", 1.0));
    assert!(!emits_emote_start(&events), "{events:?}");

    let events = decoder.handle(emote_started(9, 1700, "wave", 1.0));
    assert!(emits_emote_start(&events), "{events:?}");
}

#[test]
fn a_stale_teleport_keeps_the_realm() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    decoder.handle(teleported(3, 1500, "home"));

    // an older teleport, into a realm they have since left, arriving behind the newer one
    let events = decoder.handle(teleported(2, 1400, "away"));
    assert!(events.is_empty(), "{events:?}");

    let events = decoder.handle(delta(SUBJECT, 3, 4, 1600, 5.0));
    let [PulseEvent::Movement { realm, .. }] = events.as_slice() else {
        panic!("expected one Movement, got {events:?}");
    };
    assert_eq!(&**realm, "home");
}

/// An old reply does not complete the request for a newer baseline.
#[test]
fn an_older_full_state_keeps_the_outstanding_gap_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 5, 6, 1500, 5.0));

    let events = decoder.handle(delta(SUBJECT, 8, 9, 1600, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 6), "{events:?}");

    let events = decoder.handle(player_state_full(5, 1400, 1.0));
    assert!(events.is_empty(), "{events:?}");

    let events = decoder.handle(delta(SUBJECT, 8, 9, 1700, 5.0));
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn a_join_clears_the_pending_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    // announced afresh: whatever the resync was for, this supersedes it
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1600, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
}

#[test]
fn a_leave_clears_the_pending_resync() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    decoder.handle(server_msg(pulse::server_message::Message::PlayerLeft(
        pulse::PlayerLeft {
            subject_id: SUBJECT,
        },
    )));
    assert!(decoder.pending_resync.is_empty());

    // a delta the leave overtook is a stranger's: it asks for nothing, so nothing waits on an
    // answer the server will never send
    let events = decoder.handle(delta(SUBJECT, 8, 9, 1600, 5.0));
    assert!(events.is_empty(), "{events:?}");
    assert!(decoder.pending_resync.is_empty());
}

#[test]
fn reset_clears_the_pending_resyncs() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(delta(SUBJECT, 7, 8, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    // the request went with the connection that is gone; nothing waits on its answer
    decoder.reset();
    assert!(decoder.pending_resync.is_empty());

    // and the subject's deltas are a stranger's now, which ask for nothing
    let events = decoder.handle(delta(SUBJECT, 7, 8, 1600, 5.0));
    assert!(events.is_empty(), "{events:?}");
    assert!(decoder.pending_resync.is_empty());
}

#[test]
fn newer_gaps_preserve_the_pending_request_and_its_initial_retry_deadline() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);

    let events = decoder.handle_at(delta(SUBJECT, 7, 8, 1500, 5.0), now);
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    // A later gap extends the recovery goal without another immediate request.
    assert!(decoder
        .handle_at(
            delta(SUBJECT, 8, 9, 1600, 5.0),
            now + Duration::from_millis(900),
        )
        .is_empty());
    assert!(decoder
        .retry_resyncs(now + Duration::from_millis(999))
        .is_empty());
    let events = decoder.retry_resyncs(now + Duration::from_secs(1));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
}

#[test]
fn an_older_baseline_reply_extends_a_pending_goal_without_duplicating_or_delaying_the_request() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    let events = decoder.handle_at(
        delta(SUBJECT, 4, 9, 1800, 6.0),
        now + Duration::from_millis(900),
    );
    assert!(events.is_empty(), "{events:?}");
    assert!(decoder
        .retry_resyncs(now + Duration::from_millis(999))
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(1)),
        SUBJECT,
        5
    ));

    // The held 7 → 8 delta still replays; the incompatible 4 → 9 fields do not.
    let events = decoder.handle_at(
        player_state_full(7, 1400, 3.0),
        now + Duration::from_millis(1100),
    );
    assert!(
        events.iter().any(|event| matches!(event,
            PulseEvent::Resync(request) if request.known_seq == 8
        )),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 165.0);
    let events = decoder.handle_at(
        delta(SUBJECT, 8, 9, 1900, 7.0),
        now + Duration::from_millis(1200),
    );
    approx(only_movement(events).position_x, 167.0);
    assert!(decoder
        .retry_resyncs(now + Duration::from_secs(60))
        .is_empty());
}

#[test]
fn acknowledging_a_request_after_its_subject_left_does_not_restore_retry_state() {
    let now = Instant::now();
    let mut decoder = decoder_with_retry_gap(now);
    decoder.handle_at(left(SUBJECT), now);

    decoder.resync_sent(SUBJECT);

    assert!(decoder.pending_resync.is_empty());
    assert!(!decoder.subjects.contains_key(&SUBJECT));
    assert!(decoder
        .retry_resyncs(now + Duration::from_secs(60))
        .is_empty());
}

#[test]
fn an_emote_event_older_than_the_last_is_ignored() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    let events = decoder.handle(emote_started(8, 1500, "wave", 1.0));
    assert!(emits_emote_start(&events), "{events:?}");

    // an earlier emote's start and stop, arriving behind it
    let events = decoder.handle(emote_started(7, 1400, "dance", 1.0));
    assert!(events.is_empty(), "{events:?}");
    let events = decoder.handle(emote_stopped(7, 1450, 1.0));
    assert!(events.is_empty(), "{events:?}");

    // the one playing still ends with its own stop
    let events = decoder.handle(emote_stopped(8, 1600, 1.0));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, PulseEvent::EmoteStop { .. })),
        "{events:?}"
    );
}

/// When the server has evicted the snapshot for a sequence a delta already carried, the emote event
/// reuses that sequence with a state of its own, and that one is authoritative. Nothing else may.
#[test]
fn only_an_emote_event_replaces_the_state_at_the_held_sequence() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 5, 6, 1500, 5.0));

    let events = decoder.handle(player_state_full(6, 1600, 1.0));
    assert!(events.is_empty(), "{events:?}");

    let events = decoder.handle(emote_started(6, 1700, "wave", 1.0));
    let [PulseEvent::Movement { movement, .. }, PulseEvent::EmoteStart { .. }] = events.as_slice()
    else {
        panic!("expected Movement then EmoteStart, got {events:?}");
    };
    approx(movement.position_x, 161.0); // 10*16 + 1 from the emote event, not 165 from the delta
}

const OTHER: &str = "0x0000000000000000000000000000000000000002";

fn other() -> Address {
    OTHER.parse().unwrap()
}

/// `wallet` joining as `subject_id`, in "home".
fn joined_home(subject_id: u32, wallet: &str) -> pulse::ServerMessage {
    server_msg(joined_in_realm(subject_id, wallet, "home", (1.0, 2.0, 3.0)))
}

fn left(subject_id: u32) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::PlayerLeft(
        pulse::PlayerLeft { subject_id },
    ))
}

/// A peer that reconnects is announced under its new id, and the servers have already ended the old
/// session, whose messages can still arrive. They are a stranger's: the avatar stays with the
/// newcomer, and the old id's leave removes nothing.
#[test]
fn a_newer_join_replaces_the_older_subject() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));

    let events = decoder.handle(joined_home(SUBJECT + 1, WALLET));
    assert!(
        matches!(
            events.as_slice(),
            [
                PulseEvent::Joined { subject_id, .. },
                PulseEvent::Movement { teleport: true, .. }
            ] if *subject_id == SUBJECT + 1
        ),
        "{events:?}"
    );

    for message in [
        delta(SUBJECT, 1, 2, 1500, 5.0),
        player_state_full(3, 1600, 5.0),
        emote_started(4, 1700, "wave", 5.0),
        teleported(5, 1800, "home"),
        left(SUBJECT),
    ] {
        let events = decoder.handle(message);
        assert!(events.is_empty(), "{events:?}");
    }

    let events = decoder.handle(delta(SUBJECT + 1, 1, 2, 1900, 5.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { address, .. }] if *address == wallet()),
        "{events:?}"
    );
}

#[test]
fn the_current_subjects_leave_removes_the_wallet() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(joined_home(SUBJECT + 1, WALLET));

    let events = decoder.handle(left(SUBJECT + 1));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Left { address }] if *address == wallet()),
        "{events:?}"
    );
    // the subject it replaced is not held either
    assert!(decoder.reset().is_empty());
}

#[test]
fn a_reused_id_retires_the_previous_wallet() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));

    let events = decoder.handle(joined_home(SUBJECT, OTHER));
    let [PulseEvent::Left { address: gone }, PulseEvent::Joined {
        address: arrived, ..
    }, PulseEvent::Movement { .. }] = events.as_slice()
    else {
        panic!("expected Left, Joined then Movement, got {events:?}");
    };
    assert_eq!((*gone, *arrived), (wallet(), other()));
}

#[test]
fn a_left_for_an_unknown_subject_is_ignored() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());

    let events = decoder.handle(left(99));
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn reset_returns_each_held_wallet_once() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(joined_home(SUBJECT + 1, WALLET));
    decoder.handle(joined_home(SUBJECT + 2, OTHER));

    let wallets = decoder.reset();
    assert_eq!(wallets.len(), 2, "{wallets:?}");
    assert_eq!(
        wallets.into_iter().collect::<HashSet<_>>(),
        HashSet::from([wallet(), other()])
    );
}

#[test]
fn replay_emits_only_the_newer_session() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(joined_home(SUBJECT + 1, WALLET));

    let events = decoder.replay("home");
    assert!(
        matches!(
            events.as_slice(),
            [PulseEvent::Joined { subject_id, .. }, PulseEvent::Movement { .. }]
                if *subject_id == SUBJECT + 1
        ),
        "{events:?}"
    );
}

/// The avatar may be playing the replaced session's emote, and the newcomer has none yet.
#[test]
fn a_newcomer_stops_the_emote_of_the_session_it_replaces() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(emote_started(2, 1500, "wave", 1.0));

    let events = decoder.handle(joined_home(SUBJECT + 1, WALLET));
    assert!(
        matches!(
            events.as_slice(),
            [
                PulseEvent::Joined { .. },
                PulseEvent::Movement { teleport: true, .. },
                PulseEvent::EmoteStop {
                    completed: false,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
}

/// The avatar stood in the replaced subject's realm, so a newcomer in another takes the wallet out
/// of it first. The emote goes with the `Left`: there is none to stop.
#[test]
fn a_subject_replaced_from_another_realm_leaves_its_realm() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(emote_started(2, 1500, "wave", 1.0));

    let events = decoder.handle(server_msg(joined_in_realm(
        SUBJECT + 1,
        WALLET,
        "away",
        (1.0, 2.0, 3.0),
    )));
    assert!(
        matches!(
            events.as_slice(),
            [
                PulseEvent::Left { address },
                PulseEvent::Joined { realm: joined, .. },
                PulseEvent::Movement { realm: moved, teleport: true, .. }
            ] if *address == wallet() && &**joined == "away" && &**moved == "away"
        ),
        "{events:?}"
    );
}

/// The replaced subject's session is gone, so nothing will answer the resync it was waiting on.
#[test]
fn a_replaced_subject_leaves_no_resync_pending() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    let events = decoder.handle(delta(SUBJECT, 5, 6, 1500, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 1), "{events:?}");

    decoder.handle(joined_home(SUBJECT + 1, WALLET));
    assert!(decoder.pending_resync.is_empty());
}

/// Once its last subject has left, a wallet is no longer held: it comes back as a first sighting,
/// and a reset does not report it.
#[test]
fn reconnect_snapshot_for_a_wallet_that_left_is_discontinuous() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(joined_home(SUBJECT + 1, OTHER));
    decoder.handle(left(SUBJECT));

    let events = decoder.handle(joined_home(SUBJECT + 2, WALLET));
    assert!(
        matches!(
            events.as_slice(),
            [
                PulseEvent::Joined { .. },
                PulseEvent::Movement { teleport: true, .. }
            ]
        ),
        "{events:?}"
    );
    decoder.handle(left(SUBJECT + 2));
    assert_eq!(decoder.reset(), [other()]);
    // nor, after the reset, is any other
    assert!(decoder.reset().is_empty());
}

#[test]
fn buffered_delta_applies_when_its_full_baseline_arrives() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 5, 6, 1500, 2.0));
    assert!(is_one_resync(
        &decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0)),
        SUBJECT,
        6
    ));

    let events = decoder.handle(player_state_full(7, 1600, 3.0));
    assert!(
        matches!(
            events.as_slice(),
            [PulseEvent::Movement { timestamp, teleport: false, .. }] if *timestamp == 1.7
        ),
        "{events:?}"
    );
    let movement = only_movement(events);
    approx(movement.position_x, 165.0);
    assert!(movement.position_precision.is_some());
    assert!(decoder.pending_resync.is_empty());
    approx(
        only_movement(decoder.handle(delta(SUBJECT, 8, 9, 1800, 6.0))).position_x,
        166.0,
    );
}

#[test]
fn buffered_delta_applies_when_a_delta_reaches_its_baseline() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));

    let events = decoder.handle(delta(SUBJECT, 5, 7, 1600, 3.0));
    assert!(
        matches!(
            events.as_slice(),
            [PulseEvent::Movement { timestamp, .. }] if *timestamp == 1.7
        ),
        "{events:?}"
    );
    let movement = only_movement(events);
    approx(movement.position_x, 165.0);
    assert!(decoder.pending_resync.is_empty());
    approx(
        only_movement(decoder.handle(bare_delta(8, 9, 1800))).position_x,
        165.0,
    );
}

#[test]
fn buffered_delta_keeps_the_newest_update_from_the_same_baseline() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 7, 9, 1700, 6.0));
    decoder.handle(delta(SUBJECT, 7, 8, 1600, 5.0));
    decoder.handle(delta(SUBJECT, 7, 10, 1800, 7.0));

    approx(
        only_movement(decoder.handle(player_state_full(7, 1500, 3.0))).position_x,
        167.0,
    );
    assert!(decoder.handle(bare_delta(9, 10, 1900)).is_empty());
    approx(
        only_movement(decoder.handle(bare_delta(10, 11, 2000))).position_x,
        167.0,
    );
}

#[test]
fn buffered_delta_prefers_the_nearest_missing_baseline_during_a_burst() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 8, 9, 1800, 6.0));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
    for baseline in 9..100 {
        assert!(decoder
            .handle(delta(SUBJECT, baseline, baseline + 1, 1900, 7.0))
            .is_empty());
    }

    let events = decoder.handle(player_state_full(7, 1600, 3.0));
    assert!(
        events.iter().any(|event| matches!(event,
            PulseEvent::Resync(request) if request.known_seq == 8
        )),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 165.0);
    // Displaced later states remain a gap until the stream or a resync supplies them.
    approx(
        only_movement(decoder.handle(bare_delta(8, 9, 2000))).position_x,
        165.0,
    );
}

#[test]
fn buffered_delta_renews_resync_when_a_full_state_does_not_close_the_gap() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 8, 9, 1800, 6.0));

    let events = decoder.handle(player_state_full(7, 1600, 3.0));
    assert!(
        events.iter().any(|event| matches!(event,
            PulseEvent::Resync(request) if (request.subject_id, request.known_seq) == (SUBJECT, 7)
        )),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 163.0);
    for sequence in [7, 6, 7, 5] {
        let events = decoder.handle(player_state_full(sequence, 1600, 3.0));
        assert!(events.is_empty(), "{events:?}");
    }
    approx(
        only_movement(decoder.handle(player_state_full(8, 1700, 4.0))).position_x,
        166.0,
    );
}

#[test]
fn buffered_delta_renews_resync_when_a_delta_does_not_close_the_gap() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 8, 9, 1800, 6.0));

    let events = decoder.handle(delta(SUBJECT, 5, 7, 1600, 3.0));
    assert!(
        events.iter().any(|event| matches!(event,
            PulseEvent::Resync(request) if request.known_seq == 7
        )),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 163.0);
    approx(
        only_movement(decoder.handle(delta(SUBJECT, 7, 8, 1700, 4.0))).position_x,
        166.0,
    );
}

#[test]
fn buffered_delta_survives_a_stale_full_state_and_a_retry() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);
    decoder.handle_at(delta(SUBJECT, 7, 8, 1700, 5.0), now);
    let stale = decoder.handle_at(player_state_full(4, 900, 0.0), now);
    assert!(stale.is_empty(), "{stale:?}");
    assert!(decoder
        .handle_at(delta(SUBJECT, 7, 8, 1700, 5.0), now)
        .is_empty());
    assert!(is_one_resync(
        &decoder.retry_resyncs(now + Duration::from_secs(1)),
        SUBJECT,
        5
    ));
    approx(
        only_movement(decoder.handle_at(
            player_state_full(7, 1600, 3.0),
            now + Duration::from_secs(1),
        ))
        .position_x,
        165.0,
    );
}

#[test]
fn buffered_delta_is_discarded_when_a_full_state_has_passed_it() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
    let movement = only_movement(decoder.handle(player_state_full(9, 1800, 6.0)));
    approx(movement.position_x, 166.0);
    assert!(movement.position_precision.is_some());
    assert!(decoder.pending_resync.is_empty());
    assert!(decoder.handle(player_state_full(7, 1600, 3.0)).is_empty());
    approx(
        only_movement(decoder.handle(bare_delta(9, 10, 1900))).position_x,
        166.0,
    );
}

#[test]
fn buffered_delta_preserves_a_teleport_and_its_new_realm() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));

    let events = decoder.handle(teleported(7, 1600, "elsewhere"));
    assert!(
        matches!(events.as_slice(), [
            PulseEvent::Joined { realm: joined_realm, .. },
            PulseEvent::Movement { realm, teleport: true, timestamp, .. },
        ] if &**joined_realm == "elsewhere" && &**realm == "elsewhere" && *timestamp == 1.7
        ),
        "{events:?}"
    );
    let movement = only_movement(events);
    approx(movement.position_x, 165.0);
    let precision = movement
        .position_precision
        .expect("a Pulse position's precision");
    assert_eq!(precision.x, 16.0 / 255.0 * 0.5);
    assert_eq!(precision.y, 200.0 / 8191.0 * 0.5);
    assert_eq!(precision.z, 16.0 / 255.0 * 0.5);
}

#[test]
fn buffered_delta_is_discarded_when_a_teleport_passes_its_destination() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined_in_realm(
        SUBJECT,
        WALLET,
        "home",
        (1.0, 2.0, 3.0),
    )));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));

    let events = decoder.handle(teleported(9, 1800, "elsewhere"));
    assert!(
        matches!(events.as_slice(), [
            PulseEvent::Joined { realm: joined_realm, .. },
            PulseEvent::Movement { realm, teleport: true, timestamp, .. },
        ] if &**joined_realm == "elsewhere" && &**realm == "elsewhere" && *timestamp == 1.8
        ),
        "{events:?}"
    );
    let movement = only_movement(events);
    approx(movement.position_x, 164.0);
    assert!(movement.position_precision.is_some());
    assert!(decoder.pending_resync.is_empty());
    approx(
        only_movement(decoder.handle(bare_delta(9, 10, 1900))).position_x,
        164.0,
    );
}

#[test]
fn buffered_delta_is_applied_before_an_emote_start_or_stop() {
    for start in [true, false] {
        let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
        decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
        decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
        let events = decoder.handle(if start {
            emote_started(7, 1600, "wave", 3.0)
        } else {
            emote_stopped(7, 1600, 3.0)
        });
        assert!(
            matches!(events.first(), Some(PulseEvent::Movement { timestamp, .. }) if *timestamp == 1.7),
            "{events:?}"
        );
        assert!(
            matches!(
                events.last(),
                Some(PulseEvent::EmoteStart { .. } | PulseEvent::EmoteStop { .. })
            ),
            "{events:?}"
        );
        approx(only_movement(events).position_x, 165.0);
    }
}

#[test]
fn buffered_delta_does_not_cross_a_subject_lifetime() {
    const OTHER: &str = "0x0000000000000000000000000000000000000002";
    for ending in ["leave", "reset", "rejoin", "wallet replacement", "id reuse"] {
        let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
        decoder.handle(joined_home(SUBJECT, WALLET));
        decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
        match ending {
            "leave" => {
                decoder.handle(left(SUBJECT));
            }
            "reset" => {
                decoder.reset();
            }
            "rejoin" => {}
            "wallet replacement" => {
                decoder.handle(joined_home(SUBJECT + 1, WALLET));
            }
            "id reuse" => {
                decoder.handle(joined_home(SUBJECT, OTHER));
            }
            _ => unreachable!(),
        }
        decoder.handle(joined_home(SUBJECT, WALLET));
        let events = decoder.handle(player_state_full(7, 1600, 3.0));
        assert!(
            matches!(events.as_slice(), [PulseEvent::Movement { .. }]),
            "{ending}: {events:?}"
        );
        approx(only_movement(events).position_x, 163.0);
        assert!(decoder.pending_resync.is_empty(), "{ending}");
    }
}

#[test]
fn buffered_delta_is_isolated_from_other_subjects() {
    const OTHER: &str = "0x0000000000000000000000000000000000000002";
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_home(SUBJECT, WALLET));
    decoder.handle(joined_home(SUBJECT + 1, OTHER));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
    let events = decoder.handle(delta(SUBJECT + 1, 1, 7, 1600, 3.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { address, .. }] if *address == other()),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 163.0);
    approx(
        only_movement(decoder.handle(player_state_full(7, 1600, 3.0))).position_x,
        165.0,
    );
}

#[test]
fn buffered_delta_rejects_nonadvancing_sequences_without_losing_a_valid_link() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));
    for (baseline, new) in [(6, 6), (6, 5), (8, 7)] {
        assert!(decoder
            .handle(delta(SUBJECT, baseline, new, 1800, 6.0))
            .is_empty());
    }
    approx(
        only_movement(decoder.handle(player_state_full(7, 1600, 3.0))).position_x,
        165.0,
    );
}

#[test]
fn buffered_delta_is_not_retained_before_a_subject_joins() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    assert!(decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0)).is_empty());
    decoder.handle(joined_home(SUBJECT, WALLET));
    approx(
        only_movement(decoder.handle(player_state_full(7, 1600, 3.0))).position_x,
        163.0,
    );
}

#[test]
fn buffered_delta_renews_resync_when_progress_passes_its_baseline_but_not_its_end() {
    for full_state in [true, false] {
        let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
        decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
        decoder.handle(delta(SUBJECT, 7, 10, 1800, 6.0));

        let events = decoder.handle(if full_state {
            player_state_full(8, 1700, 4.0)
        } else {
            delta(SUBJECT, 5, 8, 1700, 4.0)
        });
        assert!(
            events.iter().any(|event| matches!(event,
                PulseEvent::Resync(request) if request.known_seq == 8
            )),
            "{events:?}"
        );
        // The old baseline cannot safely be overlaid on sequence 8.
        approx(only_movement(events).position_x, 164.0);
        approx(
            only_movement(decoder.handle(player_state_full(10, 1900, 6.0))).position_x,
            166.0,
        );
        assert!(decoder.pending_resync.is_empty());
    }
}

#[test]
fn buffered_delta_remembers_a_later_destination_after_keeping_a_nearer_link() {
    for nearest_first in [true, false] {
        let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
        decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
        let nearest = delta(SUBJECT, 7, 8, 1700, 5.0);
        let later = delta(SUBJECT, 9, 10, 1900, 7.0);
        if nearest_first {
            decoder.handle(nearest);
            decoder.handle(later);
        } else {
            decoder.handle(later);
            decoder.handle(nearest);
        }

        let events = decoder.handle(player_state_full(7, 1600, 3.0));
        assert!(
            events.iter().any(|event| matches!(event,
                PulseEvent::Resync(request) if request.known_seq == 8
            )),
            "{events:?}"
        );
        approx(only_movement(events).position_x, 165.0);
        approx(
            only_movement(decoder.handle(player_state_full(10, 2000, 7.0))).position_x,
            167.0,
        );
        assert!(decoder.pending_resync.is_empty());
    }
}

#[test]
fn buffered_delta_keeps_one_request_during_repeated_stale_and_equal_snapshots() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    assert!(is_one_resync(
        &decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0)),
        SUBJECT,
        5
    ));

    for _ in 0..4 {
        for message in [
            player_state_full(4, 900, 0.0),
            player_state_full(5, 1000, 1.0),
            teleported(4, 900, "old"),
            teleported(5, 1000, "old"),
        ] {
            let events = decoder.handle(message);
            assert!(events.is_empty(), "{events:?}");
            assert!(decoder.pending_resync.contains_key(&SUBJECT));
        }
    }
    approx(
        only_movement(decoder.handle(player_state_full(7, 1600, 3.0))).position_x,
        165.0,
    );
    assert!(decoder.pending_resync.is_empty());
}

#[test]
fn buffered_delta_keeps_its_request_while_equal_sequence_emotes_are_reported() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder.handle(delta(SUBJECT, 7, 8, 1700, 5.0));

    let events = decoder.handle(emote_started(5, 1100, "wave", 1.0));
    assert!(
        matches!(
            events.as_slice(),
            [PulseEvent::Movement { .. }, PulseEvent::EmoteStart { .. }]
        ),
        "{events:?}"
    );
    assert!(decoder.pending_resync.contains_key(&SUBJECT));

    for _ in 0..3 {
        let events = decoder.handle(emote_started(5, 1100, "wave", 1.0));
        assert!(
            matches!(
                events.as_slice(),
                [PulseEvent::Movement { .. }, PulseEvent::EmoteStart { .. }]
            ),
            "{events:?}"
        );
        assert!(decoder.pending_resync.contains_key(&SUBJECT));
    }

    let events = decoder.handle(emote_stopped(5, 1200, 1.0));
    assert!(
        matches!(
            events.as_slice(),
            [PulseEvent::Movement { .. }, PulseEvent::EmoteStop { .. }]
        ),
        "{events:?}"
    );
    assert!(decoder.pending_resync.contains_key(&SUBJECT));
    approx(
        only_movement(decoder.handle(player_state_full(7, 1600, 3.0))).position_x,
        165.0,
    );
    assert!(decoder.pending_resync.is_empty());
}

fn joined_with_tick(wallet: &str, sequence: u32, tick: u32, x: f32) -> pulse::ServerMessage {
    let pulse::server_message::Message::PlayerJoined(mut message) =
        joined_in_realm(SUBJECT, wallet, "home", (x, 2.0, 3.0))
    else {
        unreachable!()
    };
    let full = message.state.as_mut().unwrap();
    full.sequence = sequence;
    full.server_tick = tick;
    server_msg(pulse::server_message::Message::PlayerJoined(message))
}

#[test]
fn a_reused_subject_id_drops_deltas_from_before_its_join() {
    const OTHER: &str = "0x0000000000000000000000000000000000000002";
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 2, 1000, 1.0));
    decoder.handle(left(SUBJECT));
    decoder.handle(joined_with_tick(OTHER, 0, 10000, 10.0));

    let events = decoder.handle(delta(SUBJECT, 2, 3, 1000, 2.0));
    assert!(events.is_empty(), "{events:?}");
    assert!(decoder.pending_resync.is_empty());
    let events = decoder.handle(delta(SUBJECT, 0, 2, 10100, 11.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { address, timestamp, .. }]
        if *address == other() && *timestamp == 10.1),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 171.0);
    approx(
        only_movement(decoder.handle(delta(SUBJECT, 2, 3, 10200, 12.0))).position_x,
        172.0,
    );
}

#[test]
fn a_subject_accepts_deltas_at_the_exact_join_tick() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 0, 10000, 10.0));
    assert!(is_one_resync(
        &decoder.handle(delta(SUBJECT, 2, 3, 10000, 12.0)),
        SUBJECT,
        0
    ));
    let events = decoder.handle(delta(SUBJECT, 0, 2, 10000, 11.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { timestamp, .. }]
        if *timestamp == 10.0),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 172.0);
}

#[test]
fn a_subject_lifetime_floor_unwraps_the_server_tick_rollover() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 0, u32::MAX - 50, 10.0));
    assert!(decoder
        .handle(delta(SUBJECT, 2, 3, u32::MAX - 100, 2.0))
        .is_empty());
    let events = decoder.handle(delta(SUBJECT, 0, 2, 25, 11.0));
    assert!(
        matches!(events.as_slice(), [PulseEvent::Movement { timestamp, .. }]
        if (*timestamp - ((1u64 << 32) + 25) as f64 / 1000.0).abs() < 1e-6),
        "{events:?}"
    );
    approx(only_movement(events).position_x, 171.0);
    approx(
        only_movement(decoder.handle(delta(SUBJECT, 2, 3, 30, 12.0))).position_x,
        172.0,
    );
}

#[test]
fn a_subject_can_resume_after_a_full_tick_rollover_while_other_peers_advance_the_clock() {
    const OTHER: &str = "0x0000000000000000000000000000000000000002";
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 0, 1000, 10.0));
    let pulse::server_message::Message::PlayerJoined(mut peer) =
        joined_in_realm(SUBJECT + 1, OTHER, "home", (4.0, 2.0, 3.0))
    else {
        unreachable!()
    };
    peer.state.as_mut().unwrap().sequence = 0;
    decoder.handle(server_msg(pulse::server_message::Message::PlayerJoined(
        peer,
    )));
    for (sequence, tick) in [0x4000_0000, 0x8000_0000, 0xc000_0000, 0x100]
        .into_iter()
        .enumerate()
    {
        let sequence = sequence as u32;
        let events = decoder.handle(delta(SUBJECT + 1, sequence, sequence + 1, tick, 4.0));
        assert!(
            matches!(events.as_slice(), [PulseEvent::Movement { .. }]),
            "{events:?}"
        );
    }
    let events = decoder.handle(delta(SUBJECT, 0, 1, 0x101, 11.0));
    approx(only_movement(events).position_x, 171.0);
}

#[test]
fn an_emote_start_before_the_join_does_not_lower_the_delta_lifetime_floor() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(joined_with_tick(WALLET, 0, 10000, 10.0));
    let events = decoder.handle(emote_started(0, 1000, "wave", 10.0));
    assert!(emits_emote_start(&events), "{events:?}");
    approx(only_movement(events).position_x, 170.0);
    assert!(decoder.handle(delta(SUBJECT, 2, 3, 2000, 2.0)).is_empty());
    approx(
        only_movement(decoder.handle(delta(SUBJECT, 0, 2, 10100, 11.0))).position_x,
        171.0,
    );
}

/// The ids the server names the scene's files by.
const WALK: u32 = 7;
const RUN: u32 = 8;
const STEP: u32 = 9;

fn key(id: u32, content: &str) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::SceneContentKey(
        pulse::SceneContentKey {
            id,
            scene_hash: "scene".into(),
            content_hash: content.into(),
        },
    ))
}

/// The server registers no file with an empty hash or one over 512 bytes, so a key with one is
/// not held.
#[test]
fn a_key_with_a_hash_no_sender_can_register_is_not_held() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(key(WALK, &"w".repeat(513)));
    decoder.handle(key(RUN, ""));
    assert!(decoder.scene_content.is_empty());
    decoder.handle(key(WALK, &"w".repeat(512)));
    assert!(decoder.scene_content.contains_key(&WALK));
}

/// A decoder holding the subject, told the keys of the scene's files.
fn decoder_with_keys() -> PulseDecoder {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    for (id, content) in [(WALK, "walk"), (RUN, "run"), (STEP, "step")] {
        assert!(decoder.handle(key(id, content)).is_empty());
    }
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    decoder
}

fn walk_clip() -> pulse::SceneAnimation {
    use pulse::SceneAnimation as A;
    A {
        clip: Some(WALK),
        speed: Some(A::speed_quantized(1.0)),
        transition_seconds: Some(A::transition_seconds_quantized(0.2)),
        flags: Some(pulse::SceneAnimationFlags::SafLoop as u32),
        tilt_pitch: Some(A::tilt_pitch_quantized(0.0)),
        tilt_roll: Some(A::tilt_roll_quantized(5.0)),
        ..Default::default()
    }
}

/// What a delta to `sequence` changes in the animation, and nothing else.
fn animation_delta(sequence: u32, change: pulse::SceneAnimation) -> pulse::ServerMessage {
    server_msg(pulse::server_message::Message::PlayerStateDelta(
        pulse::PlayerStateDeltaTier0 {
            subject_id: SUBJECT,
            baseline_seq: sequence - 1,
            new_seq: sequence,
            server_tick: 1000 + sequence * 100,
            scene_animation_changes: vec![pulse::SceneAnimationChange {
                animation: Some(change),
                ..Default::default()
            }],
            ..Default::default()
        },
    ))
}

fn movements(events: Vec<PulseEvent>) -> Vec<(f64, rfc4::Movement)> {
    events
        .into_iter()
        .filter_map(|event| match event {
            PulseEvent::Movement {
                movement,
                timestamp,
                ..
            } => Some((timestamp, *movement)),
            _ => None,
        })
        .collect()
}

fn rider(events: Vec<PulseEvent>) -> Option<rfc4::SceneDrivenAnimation> {
    only_movement(events).scene_driven_animation
}

/// The rider a clip comes in as, with no seek or sounds. The numbers are the wire's steps.
fn walk_rider() -> rfc4::SceneDrivenAnimation {
    walk_clip_rider("walk")
}

fn walk_clip_rider(content: &str) -> rfc4::SceneDrivenAnimation {
    let clip = walk_clip();
    rfc4::SceneDrivenAnimation {
        scene_hash: Some("scene".into()),
        content_hash: Some(content.into()),
        speed: clip.speed_dequantized(),
        transition_seconds: clip.transition_seconds_dequantized(),
        r#loop: Some(true),
        idle: Some(false),
        tilt_pitch: clip.tilt_pitch_dequantized(),
        tilt_roll: clip.tilt_roll_dequantized(),
        ..Default::default()
    }
}

/// the wire's steps keep the values that matter exact: speed 1, an upright avatar
#[test]
fn the_animation_codes_keep_one_and_zero_exact() {
    let rider = walk_rider();
    assert_eq!(rider.speed, Some(1.0));
    assert_eq!(rider.tilt_pitch, Some(0.0));
    approx(rider.transition_seconds.unwrap(), 0.2);
    assert!((rider.tilt_roll.unwrap() - 5.0).abs() < 0.4);
}

/// every change a delta lists becomes a movement: one made on the way at its own tick and pose,
/// the one made with the delta's state on the delta's movement
#[test]
fn a_delta_listing_several_changes_emits_a_movement_for_each() {
    let mut decoder = decoder_with_keys();

    use pulse::SceneAnimationChange as Change;
    let on_the_way = Change {
        age_ms: 150,
        animation: Some(walk_clip()),
        // the subject's own parcel
        parcel_index: None,
        position_x: Some(Change::position_x_quantized(4.0)),
        position_y: Some(Change::position_y_quantized(2.0)),
        position_z: Some(Change::position_z_quantized(3.0)),
        velocity_x: Some(Change::velocity_x_quantized(0.0)),
        velocity_y: Some(Change::velocity_y_quantized(0.0)),
        velocity_z: Some(Change::velocity_z_quantized(0.0)),
        rotation_y: Some(Change::rotation_y_quantized(0.0)),
    };
    let arrived = Change {
        animation: Some(pulse::SceneAnimation {
            clip: Some(RUN),
            ..Default::default()
        }),
        ..Default::default()
    };
    let events = decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(pulse::PlayerStateDeltaTier0 {
            subject_id: SUBJECT,
            baseline_seq: 5,
            new_seq: 8,
            server_tick: 2000,
            scene_animation_changes: vec![on_the_way, arrived],
            ..Default::default()
        }),
    ));
    let movements = movements(events);
    let [(early_at, early), (late_at, late)] = movements.as_slice() else {
        panic!("{movements:?}");
    };
    approx((*early_at) as f32, 1.85);
    approx((*late_at) as f32, 2.0);
    approx(early.position_x - late.position_x, 3.0);
    assert_eq!(early.scene_driven_animation, Some(walk_rider()));
    assert_eq!(late.scene_driven_animation, Some(walk_clip_rider("run")));
}

#[test]
fn a_delta_brings_the_whole_clip_and_its_seek_and_sounds_once() {
    let mut decoder = decoder_with_keys();

    assert_eq!(
        rider(decoder.handle(animation_delta(6, walk_clip()))),
        Some(walk_rider())
    );

    // only the speed changed; the rider restates the clip
    let faster = rider(decoder.handle(animation_delta(
        7,
        pulse::SceneAnimation {
            speed: Some(pulse::SceneAnimation::speed_quantized(2.0)),
            ..Default::default()
        },
    )));
    assert_eq!(
        faster,
        Some(rfc4::SceneDrivenAnimation {
            speed: Some(2.0),
            ..walk_rider()
        })
    );

    let seek_and_step = rider(decoder.handle(animation_delta(
        8,
        pulse::SceneAnimation {
            playback_time: Some(0.5),
            seek_count: Some(1),
            sounds: vec![STEP],
            sound_count: Some(1),
            ..Default::default()
        },
    )))
    .unwrap();
    assert_eq!(seek_and_step.playback_time, Some(0.5));
    assert_eq!(seek_and_step.sound_content_hashes, ["step"]);

    // a delta that leaves the animation alone carries no rider
    assert_eq!(rider(decoder.handle(delta(SUBJECT, 8, 9, 2000, 4.0))), None);

    assert_eq!(
        rider(decoder.handle(animation_delta(
            10,
            pulse::SceneAnimation {
                clip: Some(0),
                ..Default::default()
            },
        ))),
        Some(rfc4::SceneDrivenAnimation {
            scene_hash: Some(String::new()),
            ..Default::default()
        })
    );
}

/// a delta can outrun the key of a file it names: the change waits, and goes out when the key
/// arrives, at the server tick and the pose it was made at
#[test]
fn a_change_waits_for_the_key_of_its_clip() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    // seq 6: the clip changes, its key not here yet
    assert_eq!(rider(decoder.handle(animation_delta(6, walk_clip()))), None);
    // seq 7: the subject moves on; the waiting change still does not go out, nor one behind it
    let moved = movements(decoder.handle(delta(SUBJECT, 6, 7, 1750, 9.0)));
    assert!(matches!(moved.as_slice(), [(_, m)] if m.scene_driven_animation.is_none()));
    let faster = pulse::SceneAnimation {
        speed: Some(pulse::SceneAnimation::speed_quantized(2.0)),
        ..Default::default()
    };
    assert_eq!(rider(decoder.handle(animation_delta(8, faster))), None);

    assert!(decoder.handle(key(RUN, "run")).is_empty(), "another file");
    let released = movements(decoder.handle(key(WALK, "walk")));
    let [(first_at, first), (second_at, second)] = released.as_slice() else {
        panic!("{released:?}");
    };
    approx((*first_at) as f32, 1.6);
    approx((*second_at) as f32, 1.8);
    // where the subject was when it made each change
    approx(second.position_x - first.position_x, 8.0);
    assert_eq!(first.scene_driven_animation, Some(walk_rider()));
    assert_eq!(
        second.scene_driven_animation,
        Some(rfc4::SceneDrivenAnimation {
            speed: Some(2.0),
            ..walk_rider()
        })
    );
    // nothing is left waiting
    assert!(decoder.handle(key(STEP, "step")).is_empty());
}

/// a delta that fills the gap before a held one lists a change that came with its own state: the
/// held delta takes the subject past that state, so the change goes out as a movement of its own,
/// at that state's tick and pose, and not on the held delta's movement
#[test]
fn a_change_before_a_held_delta_keeps_its_own_state() {
    let mut decoder = decoder_with_keys();
    let held = movements(decoder.handle(delta(SUBJECT, 6, 7, 1700, 9.0)));
    assert!(held.is_empty(), "{held:?}");

    let released = movements(decoder.handle(animation_delta(6, walk_clip())));
    let [(change_at, change), (state_at, state)] = released.as_slice() else {
        panic!("{released:?}");
    };
    approx((*change_at) as f32, 1.6);
    approx((*state_at) as f32, 1.7);
    approx(state.position_x - change.position_x, 8.0);
    assert_eq!(change.scene_driven_animation, Some(walk_rider()));
    assert_eq!(state.scene_driven_animation, None);
}

/// a change that can play supersedes an earlier one still waiting for the key of another file:
/// the earlier one is dropped, and its key releases nothing when it arrives
#[test]
fn a_change_that_can_play_supersedes_one_waiting_for_another_key() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    assert!(decoder.handle(key(RUN, "run")).is_empty());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));

    use pulse::SceneAnimationChange as Change;
    let waiting = Change {
        age_ms: 150,
        animation: Some(walk_clip()),
        position_x: Some(Change::position_x_quantized(4.0)),
        position_y: Some(Change::position_y_quantized(2.0)),
        position_z: Some(Change::position_z_quantized(3.0)),
        ..Default::default()
    };
    let playable = Change {
        animation: Some(pulse::SceneAnimation {
            clip: Some(RUN),
            ..Default::default()
        }),
        ..Default::default()
    };
    let events = decoder.handle(server_msg(
        pulse::server_message::Message::PlayerStateDelta(pulse::PlayerStateDeltaTier0 {
            subject_id: SUBJECT,
            baseline_seq: 5,
            new_seq: 8,
            server_tick: 2000,
            scene_animation_changes: vec![waiting, playable],
            ..Default::default()
        }),
    ));
    assert_eq!(rider(events), Some(walk_clip_rider("run")));
    assert!(decoder.handle(key(WALK, "walk")).is_empty());
}

#[test]
fn a_full_state_brings_the_clip_only_when_it_changed_and_never_its_seek_or_sounds() {
    let full = |sequence: u32, anim: pulse::SceneAnimation| {
        server_msg(pulse::server_message::Message::PlayerStateFull(
            pulse::PlayerStateFull {
                subject_id: SUBJECT,
                sequence,
                server_tick: 1000 + sequence * 100,
                state: Some(pulse::PlayerState {
                    scene_animation: Some(anim),
                    ..player_state((1.0, 2.0, 3.0), 0)
                }),
            },
        ))
    };
    let with_counts = pulse::SceneAnimation {
        seek_count: Some(3),
        sound_count: Some(2),
        ..walk_clip()
    };

    let mut decoder = decoder_with_keys();
    assert_eq!(
        rider(decoder.handle(full(6, with_counts.clone()))),
        Some(walk_rider())
    );
    assert_eq!(rider(decoder.handle(full(7, with_counts))), None);
    let run = pulse::SceneAnimation {
        clip: Some(RUN),
        ..walk_clip()
    };
    assert_eq!(
        rider(decoder.handle(full(8, run))),
        Some(walk_clip_rider("run"))
    );
}

/// an outgoing rider names its clip and sounds by index, registering each file once
#[test]
fn an_outgoing_rider_registers_its_files_once_and_names_them_by_index() {
    let mut indices = SceneContentIndices::default();
    let seek_and_step = rfc4::SceneDrivenAnimation {
        playback_time: Some(0.5),
        sound_content_hashes: vec!["step".into()],
        ..walk_rider()
    };
    let sent = scene_animation_input(&seek_and_step, &mut indices, 0.0).unwrap();
    assert_eq!(
        sent,
        pulse::SceneAnimation {
            clip: Some(1),
            playback_time: Some(0.5),
            sounds: vec![2],
            // left out: the server reads speed 1 and no pitch
            speed: None,
            tilt_pitch: None,
            ..walk_clip()
        }
    );
    let registered: Vec<_> = indices
        .take_unsent()
        .into_iter()
        .map(|r| (r.index, r.scene_hash, r.content_hash))
        .collect();
    assert_eq!(
        registered,
        [
            (1, "scene".to_string(), "walk".to_string()),
            (2, "scene".to_string(), "step".to_string()),
        ]
    );

    // the same clip again: the same index, nothing to register
    let again = scene_animation_input(&walk_rider(), &mut indices, 0.0).unwrap();
    assert_eq!(again.clip, Some(1));
    assert!(indices.take_unsent().is_empty());

    // a clip at every default is its index alone
    let plain = rfc4::SceneDrivenAnimation {
        scene_hash: Some("scene".into()),
        content_hash: Some("walk".into()),
        ..Default::default()
    };
    assert_eq!(
        scene_animation_input(&plain, &mut indices, 0.0),
        Some(pulse::SceneAnimation {
            clip: Some(1),
            ..Default::default()
        })
    );

    let clear = rfc4::SceneDrivenAnimation {
        scene_hash: Some(String::new()),
        ..Default::default()
    };
    assert_eq!(scene_animation_input(&clear, &mut indices, 0.0), None);
}

/// a seek the server would refuse, and a file it would refuse to register, are not sent: either
/// would end the sender's session
#[test]
fn a_seek_or_file_the_server_would_refuse_is_left_out() {
    let mut indices = SceneContentIndices::default();
    for seek in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        let rider = rfc4::SceneDrivenAnimation {
            playback_time: Some(seek),
            ..walk_rider()
        };
        let sent = scene_animation_input(&rider, &mut indices, 0.0).unwrap();
        assert_eq!(sent.playback_time, None, "{seek}");
    }

    let long = "x".repeat(513);
    let unnameable_clip = rfc4::SceneDrivenAnimation {
        content_hash: Some(long.clone()),
        ..walk_rider()
    };
    assert_eq!(
        scene_animation_input(&unnameable_clip, &mut indices, 0.0),
        None
    );
    let unnameable_sound = rfc4::SceneDrivenAnimation {
        sound_content_hashes: vec![long, "step".into()],
        ..walk_rider()
    };
    let sent = scene_animation_input(&unnameable_sound, &mut indices, 0.0).unwrap();
    assert_eq!(sent.sounds.len(), 1);
    assert!(indices
        .take_unsent()
        .iter()
        .all(|r| r.content_hash.len() <= 512));
}

/// the server drops a registration over its budget, so new files are registered at a pace well
/// inside it: one that has to wait is not named, and is registered once the pace allows
#[test]
fn registrations_are_paced_and_a_waiting_clip_goes_out_unnamed() {
    let mut indices = SceneContentIndices::default();
    let rider = |n: usize| rfc4::SceneDrivenAnimation {
        content_hash: Some(format!("clip-{n}")),
        ..walk_rider()
    };
    let named = (0..40)
        .filter(|n| {
            scene_animation_input(&rider(*n), &mut indices, 0.0)
                .unwrap()
                .clip
                .is_some()
        })
        .count();
    assert_eq!(named, 16, "the burst");
    assert_eq!(indices.take_unsent().len(), 16);

    // the last one waited: half a second later it is registered
    let later = scene_animation_input(&rider(39), &mut indices, 0.5).unwrap();
    assert_eq!(later.clip, Some(17));
}

/// an index is never given to another file: one the server is about to retire is registered again
/// under a new index, and a registration that was not sent is made again
#[test]
fn a_retired_or_unsent_file_is_registered_again_under_a_new_index() {
    let mut indices = SceneContentIndices::default();
    // far enough apart that the pace never holds a registration back
    let mut now = 0.0;
    let mut index_of = |indices: &mut SceneContentIndices, content: &str| {
        now += 1.0;
        indices.index_of("scene", content, now).unwrap()
    };
    assert_eq!(index_of(&mut indices, "walk"), 1);
    // an index is named until it is 16 short of retiring
    let held = SceneContentIndices::CAPACITY - 16;
    for n in 0..held - 1 {
        index_of(&mut indices, &format!("clip-{n}"));
    }
    assert_eq!(index_of(&mut indices, "walk"), 1, "still held");
    assert_eq!(index_of(&mut indices, "one-more"), held + 1);
    assert_eq!(index_of(&mut indices, "walk"), held + 2, "about to retire");
    indices.take_unsent();

    assert_eq!(index_of(&mut indices, "late"), held + 3);
    let unsent = indices.take_unsent();
    indices.forget(unsent);
    assert_eq!(index_of(&mut indices, "late"), held + 4);
    assert_eq!(indices.take_unsent().len(), 1);
}

/// a full state can outrun the key of the clip it names: the clip plays when the key arrives, at
/// the tick and the pose of that state
#[test]
fn a_clip_joined_ahead_of_its_key_plays_when_the_key_arrives() {
    let pulse::server_message::Message::PlayerJoined(mut join) = joined(5, (1.0, 2.0, 3.0), 0)
    else {
        unreachable!()
    };
    let state = join.state.as_mut().and_then(|full| full.state.as_mut());
    state.unwrap().scene_animation = Some(walk_clip());

    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    let join = pulse::server_message::Message::PlayerJoined(join);
    let joined = only_movement(decoder.handle(server_msg(join)));
    assert_eq!(joined.scene_driven_animation, None);

    let released = movements(decoder.handle(key(WALK, "walk")));
    let [(at, movement)] = released.as_slice() else {
        panic!("{released:?}");
    };
    approx((*at) as f32, 1.0);
    approx(movement.position_x, joined.position_x);
    assert_eq!(movement.scene_driven_animation, Some(walk_rider()));
}

/// the server counts a client as holding only the latest keys it sent: the older ones give way
/// here too, but for the key of a clip a subject still plays, which the server sends again only
/// before a new state that names it
#[test]
fn the_oldest_keys_give_way_but_for_a_clip_still_played() {
    let mut decoder = decoder_with_keys();
    assert_eq!(
        rider(decoder.handle(animation_delta(6, walk_clip()))),
        Some(walk_rider())
    );
    for id in (100..).take(MAX_SCENE_CONTENT_TOLD) {
        assert!(decoder.handle(key(id, "other")).is_empty());
    }
    assert_eq!(decoder.scene_content.len(), MAX_SCENE_CONTENT_TOLD + 1);

    // the clip the subject plays still resolves
    let faster = pulse::SceneAnimation {
        speed: Some(pulse::SceneAnimation::speed_quantized(2.0)),
        ..Default::default()
    };
    assert_eq!(
        rider(decoder.handle(animation_delta(7, faster))),
        Some(rfc4::SceneDrivenAnimation {
            speed: Some(2.0),
            ..walk_rider()
        })
    );
    // one nothing named is gone, and comes back with its key
    let run = pulse::SceneAnimation {
        clip: Some(RUN),
        ..Default::default()
    };
    assert_eq!(rider(decoder.handle(animation_delta(8, run))), None);
    let released = movements(decoder.handle(key(RUN, "run")));
    assert!(
        matches!(released.as_slice(), [(_, m)] if m.scene_driven_animation.as_ref().and_then(|a| a.content_hash.as_deref()) == Some("run")),
        "{released:?}"
    );
    // the walk clip is no longer played, so the next key lets it go
    assert!(decoder.handle(key(5000, "other")).is_empty());
    assert!(!decoder.scene_content.contains_key(&WALK));
}

/// an age no server sends cannot step the connection's clock across the tick rollover
#[test]
fn an_impossible_change_age_leaves_the_clock_alone() {
    let mut decoder = decoder_with_keys();
    let aged = server_msg(pulse::server_message::Message::PlayerStateDelta(
        pulse::PlayerStateDeltaTier0 {
            subject_id: SUBJECT,
            baseline_seq: 5,
            new_seq: 6,
            server_tick: 1600,
            scene_animation_changes: vec![pulse::SceneAnimationChange {
                age_ms: 0x8000_0000 + 1000,
                animation: Some(walk_clip()),
                ..Default::default()
            }],
            ..Default::default()
        },
    ));
    decoder.handle(aged);
    let moved = movements(decoder.handle(delta(SUBJECT, 6, 7, 1750, 9.0)));
    let [(at, _)] = moved.as_slice() else {
        panic!("{moved:?}");
    };
    approx((*at) as f32, 1.75);
}

/// updates merged into one rider keep an earlier seek only for the clip it was made on
#[test]
fn a_merged_rider_keeps_a_seek_only_for_the_same_clip() {
    let seeked = rfc4::SceneDrivenAnimation {
        playback_time: Some(0.5),
        sound_content_hashes: vec!["a".into()],
        ..walk_rider()
    };
    let same = merge_riders(seeked.clone(), walk_rider());
    assert_eq!(same.playback_time, Some(0.5));

    let other = merge_riders(seeked, walk_clip_rider("run"));
    assert_eq!(other.playback_time, None);
    assert_eq!(other.sound_content_hashes, ["a"]);
}

/// The receipt of the one movement in `events`.
fn only_receipt(events: &[PulseEvent]) -> PulseReceipt {
    let receipts: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            PulseEvent::Movement { receipt, .. } => Some(*receipt),
            _ => None,
        })
        .collect();
    let [receipt] = receipts.as_slice() else {
        panic!("expected exactly one Movement: {events:?}")
    };
    *receipt
}

/// A delta that answers a `Resync`, a gap's or a probe's, left the server reliably and late, so
/// its arrival says nothing about the regular stream; the deltas around it are regular.
#[test]
fn a_delta_answering_a_resync_is_marked_as_its_reply() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0)));
    let kind_and_seq = |events: Vec<PulseEvent>| {
        let receipt = only_receipt(&events);
        (receipt.kind, receipt.seq)
    };

    let events = decoder.handle(delta(SUBJECT, 5, 6, 1100, 4.0));
    assert_eq!(kind_and_seq(events), (PulseSampleKind::Delta, 6));

    // a gap, and the reply to its resync
    let events = decoder.handle(delta(SUBJECT, 7, 8, 1300, 5.0));
    assert!(is_one_resync(&events, SUBJECT, 6), "{events:?}");
    let events = decoder.handle(delta(SUBJECT, 6, 9, 1400, 6.0));
    assert_eq!(kind_and_seq(events), (PulseSampleKind::ResyncReply, 9));
    let events = decoder.handle(delta(SUBJECT, 9, 10, 1500, 7.0));
    assert_eq!(kind_and_seq(events), (PulseSampleKind::Delta, 10));

    // a probe, and its reply
    let probed = Instant::now() + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 10, probed).is_some());
    let events = reliably(&mut decoder, delta(SUBJECT, 10, 11, 1600, 8.0), probed);
    assert_eq!(kind_and_seq(events), (PulseSampleKind::ResyncReply, 11));
    let events = decoder.handle(delta(SUBJECT, 11, 12, 1700, 9.0));
    assert_eq!(kind_and_seq(events), (PulseSampleKind::Delta, 12));
}

/// A subject that was really still gets the probe answered with its current state at the sequence
/// held. That answer settles the probe, so the delta of its next start is a regular one.
#[test]
fn a_probe_answered_with_the_state_held_leaves_the_next_delta_regular() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);

    let probed = now + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 5, probed).is_some());
    let events = decoder.handle_at(player_state_full(5, 1100, 1.0), probed);
    assert!(events.is_empty(), "{events:?}");

    let at = probed + Duration::from_secs(1);
    let receipt = only_receipt(&decoder.handle_at(delta(SUBJECT, 5, 6, 1200, 4.0), at));
    assert_eq!((receipt.kind, receipt.seq), (PulseSampleKind::Delta, 6));
}

/// A probe's reply comes within the window a gap's request waits; a delta later than that is the
/// subject moving again, whatever became of the probe.
#[test]
fn a_delta_long_after_a_probe_is_regular() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);

    let probed = now + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 5, probed).is_some());
    let at = probed + PROBE_REPLY_WINDOW + Duration::from_millis(1);
    let receipt = only_receipt(&reliably(&mut decoder, delta(SUBJECT, 5, 6, 1200, 4.0), at));
    assert_eq!(receipt.kind, PulseSampleKind::Delta);

    // inside the window it is the reply
    let probed = at + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 6, probed).is_some());
    let reply_at = probed + PROBE_REPLY_WINDOW;
    let receipt = only_receipt(&reliably(
        &mut decoder,
        delta(SUBJECT, 6, 7, 1300, 5.0),
        reply_at,
    ));
    assert_eq!(receipt.kind, PulseSampleKind::ResyncReply);
}

/// The subject's own regular delta, late for it alone, can arrive after its probe went and before
/// the reply. It came as a datagram, in the regular stream, so it stays regular and feeds the
/// clock floor and the delay statistics; the reply comes reliably.
#[test]
fn a_regular_delta_arriving_after_a_probe_is_no_reply() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);

    let probed = now + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 5, probed).is_some());
    let late = probed + Duration::from_millis(50);
    let receipt = only_receipt(&decoder.handle_at(delta(SUBJECT, 5, 6, 1200, 4.0), late));
    assert_eq!((receipt.kind, receipt.seq), (PulseSampleKind::Delta, 6));

    let probed = late + LINK_SILENCE_HOLD;
    assert!(send_probe(&mut decoder, 6, probed).is_some());
    let reply = reliably(&mut decoder, delta(SUBJECT, 6, 7, 1300, 5.0), probed);
    let receipt = only_receipt(&reply);
    assert_eq!(
        (receipt.kind, receipt.seq),
        (PulseSampleKind::ResyncReply, 7)
    );
}

/// `message` handled at `at`, read off the reliable stream as a resync's answer is.
fn reliably(
    decoder: &mut PulseDecoder,
    message: pulse::ServerMessage,
    at: Instant,
) -> Vec<PulseEvent> {
    decoder.handle_received(message, at, at, true)
}

/// A probe asks once and leaves nothing to retry: `retry_resyncs` keeps only subjects with a
/// state still missing, and asserts as much.
#[test]
fn a_probe_sends_one_resync_and_schedules_no_retry() {
    let now = Instant::now();
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);

    let probed = now + LINK_SILENCE_HOLD;
    assert_eq!(
        send_probe(&mut decoder, 5, probed),
        Some(pulse::ResyncRequest {
            subject_id: SUBJECT,
            known_seq: 5,
        })
    );
    assert!(decoder.pending_resync.is_empty());
    for seconds in [1, 5, 60] {
        let events = decoder.retry_resyncs(now + Duration::from_secs(seconds));
        assert!(events.is_empty(), "{events:?}");
    }

    // nothing for a wallet not held, nor beside a gap's own request
    let later = probed + Duration::from_secs(10);
    assert_eq!(decoder.probe_at(Address::repeat_byte(0x09), 5, later), None);
    let events = decoder.handle_at(delta(SUBJECT, 7, 8, 1300, 5.0), probed);
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");
    assert_eq!(decoder.probe_at(wallet(), 5, later), None);
}

/// A gap's request out for a subject never probed keeps the probe back: its answer brings the
/// state either way.
#[test]
fn a_gap_request_out_holds_back_the_probe_of_a_subject_never_probed() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    let events = decoder.handle_at(delta(SUBJECT, 7, 8, 1300, 5.0), at(0.1));
    assert!(is_one_resync(&events, SUBJECT, 5), "{events:?}");

    assert_eq!(decoder.probe_at(wallet(), 5, at(5.0)), None);
}

/// [`PulseDecoder::probe_at`] for `wallet()` at `seq` and `at`, recorded as sent when it goes.
fn send_probe(decoder: &mut PulseDecoder, seq: u32, at: Instant) -> Option<pulse::ResyncRequest> {
    let request = decoder.probe_at(wallet(), seq, at)?;
    decoder.probe_sent(request.subject_id, at);
    Some(request)
}

/// Another subject in view, whose messages keep the connection from silence.
const OTHER_SUBJECT: u32 = 43;

/// The decoder with `wallet()` at sequence 5 and [`OTHER_SUBJECT`] at 1, both joined at `now`.
fn decoder_with_two(now: Instant) -> PulseDecoder {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    decoder.handle_at(server_msg(joined(5, (1.0, 2.0, 3.0), 0)), now);
    decoder.handle_at(
        server_msg(joined_in_realm(
            OTHER_SUBJECT,
            "0x0000000000000000000000000000000000000002",
            "",
            (4.0, 2.0, 3.0),
        )),
        now,
    );
    decoder
}

/// The probe of a silence goes once, and nothing counts until it was sent; the next silence of
/// the subject is probed a second after the last probe at the earliest.
#[test]
fn a_silence_is_probed_once_and_a_subject_at_most_once_a_second() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    decoder.handle_at(delta(OTHER_SUBJECT, 1, 2, 1100, 4.0), at(0.1));

    // asked for and not sent: asked for again
    assert!(decoder.probe_at(wallet(), 5, at(0.3)).is_some());
    assert!(send_probe(&mut decoder, 5, at(0.3)).is_some());
    assert_eq!(decoder.probe_at(wallet(), 5, at(5.0)), None);

    // a new silence half a second later waits for the second to pass
    decoder.handle_at(delta(SUBJECT, 5, 6, 1500, 5.0), at(0.5));
    decoder.handle_at(delta(OTHER_SUBJECT, 2, 3, 1600, 4.0), at(0.6));
    assert_eq!(decoder.probe_at(wallet(), 6, at(0.9)), None);
    assert!(decoder.probe_at(wallet(), 6, at(1.3)).is_some());
}

/// A probe raised from a state a newer one has since replaced is dropped: the newer state ended
/// that silence.
#[test]
fn a_probe_from_a_replaced_state_is_dropped() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    decoder.handle_at(delta(SUBJECT, 5, 6, 1100, 5.0), at(0.1));
    decoder.handle_at(delta(OTHER_SUBJECT, 1, 2, 1200, 4.0), at(0.2));
    assert_eq!(decoder.probe_at(wallet(), 5, at(0.5)), None);
    assert!(decoder.probe_at(wallet(), 6, at(0.5)).is_some());
}

/// While nothing at all has come in since a subject's newest state, its silence may be the
/// connection stalling, and its probe waits: a message of any kind from anyone since lets it go,
/// and so does a silence of the whole connection past [`LINK_SILENCE_HOLD`].
#[test]
fn a_probe_waits_while_the_whole_connection_is_silent() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    decoder.handle_at(delta(SUBJECT, 5, 6, 1100, 5.0), at(0.1));

    assert_eq!(decoder.probe_at(wallet(), 6, at(0.5)), None);
    let held = 0.1 + LINK_SILENCE_HOLD.as_secs_f64();
    assert_eq!(decoder.probe_at(wallet(), 6, at(held - 0.01)), None);
    assert!(decoder.probe_at(wallet(), 6, at(held)).is_some());

    // the other subject's profile version is news on the connection
    decoder.handle_at(
        server_msg(
            pulse::server_message::Message::PlayerProfileVersionAnnounced(
                pulse::PlayerProfileVersionsAnnounced {
                    subject_id: OTHER_SUBJECT,
                    version: 4,
                },
            ),
        ),
        at(0.55),
    );
    assert!(decoder.probe_at(wallet(), 6, at(0.6)).is_some());
}

/// A newer full state is the subject's newest state as a delta is: the whole connection silent
/// since holds its probe back.
#[test]
fn a_probe_waits_while_the_whole_connection_is_silent_after_a_full_state() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    decoder.handle_at(player_state_full(6, 1100, 5.0), at(0.1));

    assert_eq!(decoder.probe_at(wallet(), 6, at(0.5)), None);
    let held = 0.1 + LINK_SILENCE_HOLD.as_secs_f64();
    assert!(decoder.probe_at(wallet(), 6, at(held)).is_some());
}

/// A stall holds every delta back and lets them through at once. A probe made during it would be
/// answered from the sequence before them and ask again from the sequence they reached; none
/// goes, and the burst brings no request.
#[test]
fn a_stalled_connection_is_not_probed_and_its_burst_asks_for_nothing() {
    let now = Instant::now();
    let at = |secs: f64| now + Duration::from_secs_f64(secs);
    let mut decoder = decoder_with_two(now);
    decoder.handle_at(delta(SUBJECT, 5, 6, 1100, 5.0), at(0.1));
    decoder.handle_at(delta(OTHER_SUBJECT, 1, 2, 1100, 4.0), at(0.1));

    // half a second of nothing from anyone
    assert_eq!(decoder.probe_at(wallet(), 6, at(0.45)), None);
    let mut events = Vec::new();
    for seq in 7..12 {
        let tick = 1100 + 100 * (seq - 6);
        events.extend(decoder.handle_at(delta(SUBJECT, seq - 1, seq, tick, 5.0), at(0.6)));
        events
            .extend(decoder.handle_at(delta(OTHER_SUBJECT, seq - 5, seq - 4, tick, 4.0), at(0.6)));
    }
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, PulseEvent::Resync(_))),
        "{events:?}"
    );
    assert!(decoder.pending_resync.is_empty());
}

/// A receipt's time reads on the scale of `Time<Real>::elapsed`, which starts at the first update,
/// not at the clock's creation: an app that takes seconds to build must not have every state read
/// that much later than it was.
#[test]
fn a_receipt_reads_on_the_real_clocks_elapsed_scale() {
    let startup = Instant::now();
    let mut real = bevy::time::Time::<bevy::time::Real>::new(startup);
    real.update_with_instant(startup + Duration::from_secs(3));
    real.update_with_instant(startup + Duration::from_millis(3500));
    let receipt = PulseReceipt {
        kind: PulseSampleKind::Delta,
        seq: 1,
        clock_epoch: 0,
        received_at: startup + Duration::from_millis(3400),
    };
    assert_eq!(real.elapsed_secs_f64(), 0.5);
    assert!((receipt.received_secs(&real) - 0.4).abs() < 1e-9);
}

/// Every new connection follows a reset, and its server ticks are not comparable with the last
/// one's: the states it brings carry a new clock epoch, shared by all of them.
#[test]
fn a_reset_starts_a_new_clock_epoch() {
    let mut decoder = PulseDecoder::new(PulseParcelGrid::default());
    let before = only_receipt(&decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0))));

    decoder.reset();

    let rejoined = only_receipt(&decoder.handle(server_msg(joined(5, (1.0, 2.0, 3.0), 0))));
    let next = only_receipt(&decoder.handle(delta(SUBJECT, 5, 6, 1100, 4.0)));
    assert_ne!(rejoined.clock_epoch, before.clock_epoch);
    assert_eq!(next.clock_epoch, rejoined.clock_epoch);
}
