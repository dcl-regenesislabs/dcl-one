//! Moves over time: `movePlayerTo` as the engine asks for it, the way the console's
//! `/move_player_to` does, so its target is a world position and needs no permission.

use std::f32::consts::PI;

use common::rpc::RpcResultReceiver;
use tokio::sync::oneshot::error::TryRecvError;

use super::*;

const START: Vec3 = Vec3::new(8.0, 0.0, -8.0);
/// 10 m from [`START`] along +x.
const TARGET: Vec3 = Vec3::new(18.0, 0.0, -8.0);
/// From [`TARGET`], straight along -z.
const LOOK_AT: Vec3 = Vec3::new(18.0, 0.0, -30.0);

/// The module's app with the player at [`START`] facing +z, after its first frame. The movement
/// step (`apply_movement`, in `user_input`) is not part of it, so a velocity read here is the one
/// the move left.
fn moves() -> (App, Entity) {
    let (mut app, player, _camera) = app();
    *app.world_mut().get_mut::<Transform>(player).unwrap() =
        Transform::from_translation(START).with_rotation(Quat::from_rotation_y(PI));
    app.update();
    (app, player)
}

/// Ask for a move and run the frame that starts it.
fn request(
    app: &mut App,
    to: Vec3,
    looking_at: Option<Vec3>,
    duration: Option<f32>,
) -> RpcResultReceiver<bool> {
    let (response, answer) = RpcResultSender::channel();
    app.world_mut()
        .send_event(RpcCallEvent::engine(RpcCall::MovePlayer {
            to,
            looking_at,
            duration,
            camera_rotation: None,
            response: Some(response),
        }));
    app.update();
    answer
}

fn run(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
    }
}

fn position(app: &App, player: Entity) -> Vec3 {
    app.world().get::<Transform>(player).unwrap().translation
}

fn facing(app: &App, player: Entity) -> Vec3 {
    app.world()
        .get::<Transform>(player)
        .unwrap()
        .forward()
        .as_vec3()
}

fn velocity(app: &App, player: Entity) -> Vec3 {
    app.world()
        .get::<AvatarDynamicState>(player)
        .unwrap()
        .velocity
}

/// The velocity the move told the controller scene it applied since the last call, and whether a
/// requested velocity went with it. Taking it stands in for `broadcast_movement_info`
/// (`user_input`), which sends the report and clears it every frame.
fn take_reported(app: &mut App) -> Option<Vec3> {
    let mut info = app.world_mut().resource_mut::<AvatarMovementInfo>();
    assert_eq!(info.0.requested_velocity, None);
    info.0
        .actual_velocity
        .take()
        .map(|velocity| velocity.world_vec_to_vec3())
}

fn physics_suppressed(app: &App) -> bool {
    app.world()
        .resource::<EngineMovementControl>()
        .avatar_physics_suppressed()
}

fn moving(app: &App, player: Entity) -> bool {
    app.world().get::<ActivePlayerMove>(player).is_some()
}

#[track_caller]
fn assert_close(actual: Vec3, expected: Vec3) {
    assert!(
        actual.abs_diff_eq(expected, 1e-3),
        "{actual} is not {expected}"
    );
}

#[test]
fn a_timed_move_faces_its_travel_and_reports_its_velocity_mid_way() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, Some(LOOK_AT), Some(1.0));
    run(&mut app, 24);

    // 25 frames of a 50 frame move
    assert_close(position(&app, player), START.lerp(TARGET, 0.5));
    assert_close(facing(&app, player), Vec3::X);
    assert_close(velocity(&app, player), Vec3::new(10.0, 0.0, 0.0));
    assert!(physics_suppressed(&app));
    assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn a_timed_move_tells_the_controller_the_velocity_it_applies_until_it_ends() {
    let (mut app, player) = moves();
    let _answer = request(&mut app, TARGET + Vec3::Y * 5.0, None, Some(1.0));
    run(&mut app, 24);
    // the rise included, which the avatar's own velocity leaves out
    assert_close(take_reported(&mut app).unwrap(), Vec3::new(10.0, 5.0, 0.0));
    assert_close(velocity(&app, player), Vec3::new(10.0, 0.0, 0.0));

    // on every frame of the move, and on none from the one it arrives on
    let mut frames = 0;
    loop {
        app.update();
        if !moving(&app, player) {
            break;
        }
        assert_close(take_reported(&mut app).unwrap(), Vec3::new(10.0, 5.0, 0.0));
        frames += 1;
    }
    assert!(frames > 20, "{frames}");
    assert_eq!(take_reported(&mut app), None);
    app.update();
    assert_eq!(take_reported(&mut app), None);
}

#[test]
fn a_timed_move_that_covers_no_ground_still_tells_the_controller_of_it() {
    // straight up: no horizontal velocity, and the rise
    let (mut app, player) = moves();
    let _answer = request(&mut app, START + Vec3::Y * 5.0, None, Some(1.0));
    run(&mut app, 24);
    assert_close(take_reported(&mut app).unwrap(), Vec3::Y * 5.0);
    assert_eq!(velocity(&app, player), Vec3::ZERO);

    // to where the player stands: a velocity of zero, which is still a move's
    let (mut app, player) = moves();
    let _answer = request(&mut app, START, None, Some(1.0));
    run(&mut app, 24);
    assert_eq!(take_reported(&mut app), Some(Vec3::ZERO));
    assert!(moving(&app, player));
}

#[test]
fn a_timed_move_turns_to_its_target_on_arrival() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, Some(LOOK_AT), Some(1.0));
    run(&mut app, 60);

    assert_eq!(position(&app, player), TARGET);
    assert_close(facing(&app, player), Vec3::NEG_Z);
    // the move takes its velocity away with it
    assert_eq!(velocity(&app, player), Vec3::ZERO);
    assert!(!physics_suppressed(&app));
    assert!(!moving(&app, player));
    assert_eq!(answer.try_recv(), Ok(true));
    // the facing is held against the controller's ticks sent before the arrival
    let control = app.world().resource::<EngineMovementControl>();
    assert!(control.accept_movement_after > 0.9);
    // the player is deliberately inside whatever the move left it in
    assert!(app
        .world()
        .entity(player)
        .contains::<user_input::avatar_movement::PlacedByScene>());
}

#[test]
fn a_timed_move_with_no_target_to_face_keeps_its_travel_facing() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, None, Some(1.0));
    run(&mut app, 60);

    assert_eq!(position(&app, player), TARGET);
    assert_close(facing(&app, player), Vec3::X);
    assert_eq!(answer.try_recv(), Ok(true));
}

#[test]
fn a_rise_adds_no_velocity_and_a_move_straight_up_keeps_the_facing() {
    let (mut app, player) = moves();
    let _answer = request(&mut app, TARGET + Vec3::Y * 5.0, None, Some(1.0));
    run(&mut app, 24);
    assert_close(
        position(&app, player),
        START.lerp(TARGET, 0.5) + Vec3::Y * 2.5,
    );
    assert_close(velocity(&app, player), Vec3::new(10.0, 0.0, 0.0));

    let (mut app, player) = moves();
    let _answer = request(&mut app, START + Vec3::Y * 5.0, None, Some(1.0));
    run(&mut app, 24);
    assert_close(position(&app, player), START + Vec3::Y * 2.5);
    assert_close(facing(&app, player), Vec3::Z);
    assert_eq!(velocity(&app, player), Vec3::ZERO);
}

#[test]
fn a_move_faster_than_a_scene_may_move_the_player_reports_that_cap() {
    let (mut app, player) = moves();
    // 50 m in 0.1 s
    let far = START + Vec3::X * 50.0;
    let _answer = request(&mut app, far, None, Some(0.1));
    run(&mut app, 1);

    // two frames of five: the position keeps the move's own pace
    assert_close(position(&app, player), START.lerp(far, 0.4));
    assert_close(velocity(&app, player), Vec3::X * MAX_SCENE_SPEED);
    assert_close(take_reported(&mut app).unwrap(), Vec3::X * MAX_SCENE_SPEED);

    // a rise is capped the same way, on its own
    let (mut app, player) = moves();
    let high = START + Vec3::new(50.0, 100.0, 0.0);
    let _answer = request(&mut app, high, None, Some(0.1));
    run(&mut app, 1);
    assert_close(position(&app, player), START.lerp(high, 0.4));
    assert_close(
        take_reported(&mut app).unwrap(),
        Vec3::new(MAX_SCENE_SPEED, MAX_SCENE_SPEED, 0.0),
    );
}

#[test]
fn a_controller_velocity_cancels_a_timed_move_where_it_is() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, Some(LOOK_AT), Some(1.0));
    run(&mut app, 24);
    let reached = position(&app, player);

    app.world_mut()
        .get_mut::<ActivePlayerComponent<AvatarMovement>>(player)
        .unwrap()
        .component
        .velocity = Vec3::new(0.0, 0.0, 3.0);
    assert!(take_reported(&mut app).is_some());
    app.update();

    assert_eq!(answer.try_recv(), Ok(false));
    // the cancelled move reports no velocity on the frame it ends
    assert_eq!(take_reported(&mut app), None);
    assert_eq!(position(&app, player), reached);
    // it never turns to the target it did not reach
    assert_close(facing(&app, player), Vec3::X);
    // the controller's own velocity is the movement step's to apply
    assert_eq!(velocity(&app, player), Vec3::ZERO);
    assert!(!physics_suppressed(&app));
    assert!(!moving(&app, player));
}

#[test]
fn a_second_move_replaces_a_timed_move_under_way() {
    let (mut app, player) = moves();
    let mut first = request(&mut app, TARGET, Some(LOOK_AT), Some(1.0));
    run(&mut app, 24);
    let reached = position(&app, player);

    let mut second = request(&mut app, reached + Vec3::Z * 10.0, None, Some(1.0));
    run(&mut app, 24);

    assert_eq!(first.try_recv(), Ok(false));
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    assert_close(position(&app, player), reached + Vec3::Z * 5.0);
    assert_close(facing(&app, player), Vec3::Z);
    assert_close(velocity(&app, player), Vec3::new(0.0, 0.0, 10.0));
    assert!(physics_suppressed(&app));
}

#[test]
fn an_untimed_move_replacing_a_timed_move_leaves_no_velocity() {
    let (mut app, player) = moves();
    let mut first = request(&mut app, TARGET, None, Some(1.0));
    run(&mut app, 24);
    assert_close(velocity(&app, player), Vec3::new(10.0, 0.0, 0.0));

    let mut second = request(&mut app, START, Some(LOOK_AT), None);

    assert_eq!(first.try_recv(), Ok(false));
    assert_eq!(second.try_recv(), Ok(true));
    assert_eq!(position(&app, player), START);
    assert_eq!(velocity(&app, player), Vec3::ZERO);
    assert!(!physics_suppressed(&app));
    assert!(!moving(&app, player));
}

#[test]
fn a_move_shorter_than_a_frame_arrives_reporting_no_velocity() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, Some(LOOK_AT), Some(FRAME / 4.0));

    assert_eq!(position(&app, player), TARGET);
    assert_close(facing(&app, player), Vec3::NEG_Z);
    assert_eq!(velocity(&app, player), Vec3::ZERO);
    assert_eq!(take_reported(&mut app), None);
    assert!(!physics_suppressed(&app));
    assert_eq!(answer.try_recv(), Ok(true));
}

#[test]
fn an_untimed_move_turns_to_its_target_at_once() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, Some(LOOK_AT), None);

    assert_eq!(position(&app, player), TARGET);
    assert_close(facing(&app, player), Vec3::NEG_Z);
    assert!(!physics_suppressed(&app));
    assert_eq!(answer.try_recv(), Ok(true));
}

#[test]
fn an_untimed_move_with_no_facing_still_holds_the_controller_ticks_sent_before_it() {
    let (mut app, player) = moves();
    let mut answer = request(&mut app, TARGET, None, None);

    assert_eq!(position(&app, player), TARGET);
    assert_eq!(answer.try_recv(), Ok(true));
    // their velocity was for where the player was: until a tick sent after the move, the
    // movement step applies none of it and reports no requested velocity
    let now = app.world().resource::<Time>().elapsed_secs_f64();
    assert!(now > 0.0);
    let control = app.world().resource::<EngineMovementControl>();
    assert_eq!(control.accept_movement_after, now);
}
