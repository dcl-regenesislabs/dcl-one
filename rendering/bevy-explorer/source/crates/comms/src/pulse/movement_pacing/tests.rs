use super::*;

/// The most sends in any window of one second: the burst plus a second of refill.
const MOVEMENT_MAX_SENDS_PER_SECOND: u32 = (MOVEMENT_BURST + MOVEMENT_REFILL_PER_SECOND) as u32;

/// Asks at `now` for a player in motion and records the send when it is allowed.
fn ask(pacer: &mut MovementPacer, now: f64, change: Change) -> bool {
    ask_for(pacer, now, change, false)
}

/// Asks at `now` for a player at rest and records the send when it is allowed.
fn ask_at_rest(pacer: &mut MovementPacer, now: f64, change: Change) -> bool {
    ask_for(pacer, now, change, true)
}

fn ask_for(pacer: &mut MovementPacer, now: f64, change: Change, at_rest: bool) -> bool {
    let send = pacer.should_send(now, change);
    if send {
        pacer.record_send(now, at_rest);
    }
    send
}

/// The sends of a player at rest with nothing changing, asking every 60 Hz frame after `from` up
/// to `to`.
fn sends_at_rest(pacer: &mut MovementPacer, from: f64, to: f64) -> Vec<f64> {
    let mut sends = Vec::new();
    let mut now = from + 1.0 / 60.0;
    while now < to {
        if ask_at_rest(pacer, now, Change::Idle) {
            sends.push(now);
        }
        now += 1.0 / 60.0;
    }
    sends
}

/// Every send in `sends` falls on the frame of its time in `due`, or the frame after.
fn assert_sent_at(sends: &[f64], due: &[f64]) {
    assert_eq!(sends.len(), due.len(), "{sends:?}, due {due:?}");
    for (sent, due_at) in sends.iter().zip(due) {
        assert!(
            *sent > due_at - 1e-6 && *sent < due_at + 1.0 / 60.0,
            "{sends:?}, due {due:?}"
        );
    }
}

/// The most sends in any window of one second (open at its start) among `sends`.
fn busiest_second(sends: &[f64]) -> usize {
    sends
        .iter()
        .map(|&end| sends.iter().filter(|&&t| t > end - 1.0 && t <= end).count())
        .max()
        .unwrap_or(0)
}

#[test]
fn first_send_goes_out_at_once() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 0.0, Change::Idle));
}

#[test]
fn an_edge_inside_the_regular_slot_goes_out_at_once() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 5.0, Change::Moving));
    assert!(!ask(&mut pacer, 5.016, Change::Moving));
    assert!(ask(&mut pacer, 5.032, Change::Edge));
}

#[test]
fn a_burst_of_edges_never_exceeds_the_budget_in_any_second() {
    let mut pacer = MovementPacer::default();
    let mut sends = Vec::new();
    // An edge on every 60 Hz frame for five seconds.
    for frame in 0..300 {
        let now = 10.0 + frame as f64 / 60.0;
        if ask(&mut pacer, now, Change::Edge) {
            sends.push(now);
        }
    }
    assert!(busiest_second(&sends) <= MOVEMENT_MAX_SENDS_PER_SECOND as usize);
}

#[test]
fn a_storm_of_edges_settles_to_the_regular_cadence_without_gaps() {
    let mut pacer = MovementPacer::default();
    let mut sends = Vec::new();
    // An edge on every 60 Hz frame for ten seconds.
    for frame in 0..600 {
        let now = 10.0 + frame as f64 / 60.0;
        if ask(&mut pacer, now, Change::Edge) {
            sends.push(now);
        }
    }
    // The first sends spend the burst; after that no gap is much longer than one regular spacing.
    let settled = &sends[MOVEMENT_BURST as usize..];
    let longest = settled
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .fold(0.0, f64::max);
    assert!(
        longest <= REGULAR_SPACING_SECONDS + 1.0 / 60.0 + 1e-9,
        "longest gap {longest}"
    );
    // And it keeps sending: about ten a second, not a burst and a silence.
    assert!(sends.len() >= 95, "{} sends in ten seconds", sends.len());
}

#[test]
fn edges_mixed_with_regular_movement_stay_inside_the_budget() {
    let mut pacer = MovementPacer::default();
    let mut sends = Vec::new();
    for frame in 0..600 {
        let now = frame as f64 / 120.0;
        let change = if frame % 7 == 0 {
            Change::Edge
        } else {
            Change::Moving
        };
        if ask(&mut pacer, now, change) {
            sends.push(now);
        }
    }
    assert!(busiest_second(&sends) <= MOVEMENT_MAX_SENDS_PER_SECOND as usize);
}

#[test]
fn a_held_back_edge_goes_out_once_a_token_returns() {
    let mut pacer = MovementPacer::default();
    for step in 0..MOVEMENT_BURST as u32 {
        assert!(ask(&mut pacer, step as f64 * 0.01, Change::Edge));
    }
    assert!(!ask(&mut pacer, 0.05, Change::Edge));
    assert!(ask(&mut pacer, 0.13, Change::Edge));
}

#[test]
fn the_idle_keepalive_stays_at_one_hertz() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 0.0, Change::Idle));
    assert!(!ask(&mut pacer, 0.5, Change::Idle));
    assert!(!ask(&mut pacer, 0.99, Change::Idle));
    assert!(ask(&mut pacer, 1.0, Change::Idle));
    assert!(!ask(&mut pacer, 1.5, Change::Idle));
    assert!(ask(&mut pacer, 2.0, Change::Idle));
}

#[test]
fn regular_movement_keeps_its_hundred_millisecond_spacing() {
    let mut pacer = MovementPacer::default();
    let mut sends = Vec::new();
    // The clock adds up frame lengths, as the game's does, so its times carry rounding error.
    let mut now = 0.0;
    for _ in 0..600 {
        if ask(&mut pacer, now, Change::Moving) {
            sends.push(now);
        }
        now += 1.0 / 60.0;
    }
    // Every send is 100 ms after the one before, six frames, so steady movement sends at 10 Hz.
    for pair in sends.windows(2) {
        assert!(
            (pair[1] - pair[0] - REGULAR_SPACING_SECONDS).abs() < 1e-6,
            "gap {}",
            pair[1] - pair[0]
        );
    }
    assert_eq!(sends.len(), 100);
}

/// The server's input limits, as `DEFAULT_INPUT_MAX_HZ` and `DEFAULT_INPUT_BURST` in
/// `services/catalyst/comms/src/pulse/hardening.rs` (lines 694-696) set them. The server crate is not
/// a dependency here: when those change, change these.
const SERVER_INPUT_MAX_HZ: u32 = 20;
const SERVER_INPUT_BURST: u32 = 16;

/// The server's input bucket: refilled in whole steps of 1000 / `SERVER_INPUT_MAX_HZ` ms
/// (`GameplayRateLimiter` in the same file).
struct ServerInputBucket {
    tokens: u32,
    refilled_at_ms: u32,
}

impl ServerInputBucket {
    fn new(now_ms: u32) -> Self {
        Self {
            tokens: SERVER_INPUT_BURST,
            refilled_at_ms: now_ms,
        }
    }

    fn accepts(&mut self, now_ms: u32) -> bool {
        let interval = 1000 / SERVER_INPUT_MAX_HZ;
        let refills = (now_ms - self.refilled_at_ms) / interval;
        if refills > 0 {
            self.tokens = (self.tokens + refills).min(SERVER_INPUT_BURST);
            self.refilled_at_ms += refills * interval;
        }
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }
}

#[test]
fn the_server_accepts_every_send_of_a_storm_and_of_mixed_movement() {
    for change_of in [(|_| Change::Edge) as fn(u32) -> Change, |frame| {
        if frame % 7 == 0 {
            Change::Edge
        } else {
            Change::Moving
        }
    }] {
        let mut pacer = MovementPacer::default();
        let mut server = ServerInputBucket::new(1000);
        let mut now = 1.0;
        for frame in 0..1200 {
            if ask(&mut pacer, now, change_of(frame)) {
                assert!(server.accepts((now * 1000.0) as u32), "frame {frame}");
            }
            now += 1.0 / 120.0;
        }
    }
}

#[test]
fn the_client_budget_stays_under_the_servers_limits() {
    assert!(MOVEMENT_REFILL_PER_SECOND < SERVER_INPUT_MAX_HZ as f64);
    assert!(MOVEMENT_BURST < SERVER_INPUT_BURST as f64);
    const { assert!(MOVEMENT_MAX_SENDS_PER_SECOND < SERVER_INPUT_BURST) };
}

#[test]
fn the_server_accepts_a_stall_of_a_second_delivered_at_once() {
    // An edge on every 60 Hz frame; the network holds every send of a window and delivers the lot
    // in one millisecond, to a server whose bucket is full.
    let mut pacer = MovementPacer::default();
    let mut sends = Vec::new();
    let mut now = 10.0;
    for _ in 0..600 {
        if ask(&mut pacer, now, Change::Edge) {
            sends.push(now);
        }
        now += 1.0 / 60.0;
    }
    for &end in &sends {
        let held = sends.iter().filter(|&&t| t > end - 1.0 && t <= end).count();
        let mut server = ServerInputBucket::new(0);
        let accepted = (0..held).filter(|_| server.accepts(5000)).count();
        assert_eq!(accepted, held, "a stall ending at {end}");
    }
}

#[test]
fn a_new_clip_is_an_edge_whatever_the_velocity() {
    assert_eq!(Change::since_last_send(true, 0.0, false), Change::Edge);
    assert_eq!(Change::since_last_send(true, 0.0, true), Change::Edge);
}

#[test]
fn an_impulse_is_an_edge_and_ordinary_acceleration_is_not() {
    // A jump leaves the ground at over 10 m/s, and landing from it takes as much away.
    assert_eq!(Change::since_last_send(false, 10.5, true), Change::Edge);
    // An abrupt start or stop at the default jog speed.
    assert_eq!(Change::since_last_send(false, 8.18, true), Change::Edge);
    // Free fall between two regular sends, and a start at walking speed.
    assert_eq!(Change::since_last_send(false, 3.2, true), Change::Moving);
    assert_eq!(Change::since_last_send(false, 2.5, true), Change::Moving);
    // The threshold itself is not past the threshold.
    assert_eq!(
        Change::since_last_send(false, EDGE_VELOCITY_CHANGE, true),
        Change::Moving
    );
}

#[test]
fn without_an_edge_the_change_is_moving_or_idle() {
    assert_eq!(Change::since_last_send(false, 0.0, true), Change::Moving);
    assert_eq!(Change::since_last_send(false, 0.0, false), Change::Idle);
}

#[test]
fn a_stop_goes_out_again_after_a_tenth_three_tenths_and_seven_tenths_of_a_second() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 4.9, Change::Moving));
    assert!(ask_at_rest(&mut pacer, 5.0, Change::Moving), "the stop");
    // then the keepalive, a second after the last repeat
    assert_sent_at(&sends_at_rest(&mut pacer, 5.0, 7.0), &[5.1, 5.3, 5.7, 6.7]);
}

#[test]
fn a_player_who_has_not_moved_sends_only_the_keepalive() {
    let mut pacer = MovementPacer::default();
    assert!(ask_at_rest(&mut pacer, 0.0, Change::Idle));
    assert_sent_at(&sends_at_rest(&mut pacer, 0.0, 2.5), &[1.0, 2.0]);
}

#[test]
fn moving_again_ends_the_repeats_and_the_next_stop_starts_its_own() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 0.9, Change::Moving));
    assert!(
        ask_at_rest(&mut pacer, 1.0, Change::Moving),
        "the first stop"
    );
    for step in 1..=5 {
        let now = 1.0 + step as f64 * 0.1;
        assert!(ask(&mut pacer, now, Change::Moving), "{now}");
    }
    assert!(
        ask_at_rest(&mut pacer, 1.6, Change::Moving),
        "the second stop"
    );
    // the first stop's repeats (1.1, 1.3, 1.7) are gone: the second's are 1.7, 1.9 and 2.3
    assert_sent_at(&sends_at_rest(&mut pacer, 1.6, 3.5), &[1.7, 1.9, 2.3, 3.3]);
}

#[test]
fn a_send_at_rest_between_repeats_keeps_them_on_the_stops_schedule() {
    let mut pacer = MovementPacer::default();
    assert!(ask(&mut pacer, 1.0, Change::Moving));
    assert!(ask_at_rest(&mut pacer, 1.1, Change::Moving), "the stop");
    // a head turn at rest 0.15 s after the stop stands for the repeat due at 1.2
    assert!(
        ask_at_rest(&mut pacer, 1.25, Change::Moving),
        "the head turn"
    );
    assert_sent_at(&sends_at_rest(&mut pacer, 1.25, 3.0), &[1.4, 1.8, 2.8]);
}

#[test]
fn the_repeats_of_stops_stay_inside_the_budget() {
    // Stop and go every 0.15 s for ten seconds at 120 Hz: each stop asks for its repeats.
    let mut pacer = MovementPacer::default();
    let mut server = ServerInputBucket::new(1000);
    let mut sends = Vec::new();
    let mut now = 1.0;
    for frame in 0..1200 {
        let at_rest = (frame / 18) % 2 == 1;
        let change = if frame % 18 == 0 {
            Change::Edge
        } else if at_rest {
            Change::Idle
        } else {
            Change::Moving
        };
        if ask_for(&mut pacer, now, change, at_rest) {
            assert!(server.accepts((now * 1000.0) as u32), "frame {frame}");
            sends.push(now);
        }
        now += 1.0 / 120.0;
    }
    assert!(busiest_second(&sends) <= MOVEMENT_MAX_SENDS_PER_SECOND as usize);
}
