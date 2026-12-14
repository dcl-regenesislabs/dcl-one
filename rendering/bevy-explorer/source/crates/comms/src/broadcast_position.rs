use alloy_core::primitives::Address;
use bevy::prelude::*;

use common::{
    dynamics::landed,
    movement_clip::ClipMotion,
    sets::PostUpdateSets,
    structs::{
        AvatarDynamicState, GroundCarry, HeadSync, LocomotionSpeeds, MoveKind, PointAtSync,
        PrimaryUser, SceneDrivenAnim, SceneDrivenAnimationRequest,
    },
};
use dcl_component::{
    proto_components::kernel::comms::rfc4,
    transform_and_parent::{DclQuat, DclTranslation},
};
use wallet::Wallet;

use crate::{
    anim_announce::{Announcement, ClipAnnouncer},
    broadcast, broadcast_to,
    movement_animation::{wire_animation, JumpCount},
    pulse::movement_pacing::{Change, MovementPacer, REST_SPEED},
    BroadcastTarget,
};

use super::Transport;

pub struct BroadcastPositionPlugin;

impl Plugin for BroadcastPositionPlugin {
    fn build(&self, app: &mut App) {
        // The player's movement writes its pose and velocity in `PostUpdate`; once they have
        // propagated, the frame goes out with that pose, velocity and time stamp, of one frame.
        app.add_systems(
            PostUpdate,
            broadcast_position.in_set(PostUpdateSets::Broadcast),
        );
    }
}

// Re-send the anim hash pair at least this often so late joiners pick up the active clip.
const ANIM_URN_KEEPALIVE: f64 = 1.0;
// A head-yaw or head-pitch change beyond this threshold (in degrees) breaks the idle
// keepalive and gets the next packet sent at the next regular slot (see `MovementPacer`).
// Three degrees exceeds one 7-bit Pulse angle step (360 / 127 degrees). A smaller
// turn can still cross a wire step. It travels with the next movement or keepalive packet.
const HEAD_SYNC_EPSILON_DEG: f32 = 3.0;
// A move since the last send of at least this, in metres, goes out at the next regular slot: half
// the Pulse position step (16 m in 255 steps, 6.3 cm), so a pose that crosses a step on the wire
// goes out with it rather than with the keepalive.
const POSITION_DEAD_ZONE_M: f32 = 0.03;
// A change of velocity since the last send of at least this, in m/s, goes out at the next regular
// slot, so the slow tail of a stop is sent rather than left to the keepalive.
const VELOCITY_DEAD_ZONE: f32 = 0.05;

#[derive(Default)]
struct LastAnim {
    // Decides which sends carry the hash pair or the clear (change, repeats, keepalive). It also
    // remembers the clip as of the previous send, so clip transitions are detected through it.
    announcer: ClipAnnouncer,
    // Latched seek from the scene. The scene publishes `seek` for a single frame;
    // we hold it here until a broadcast goes out so we don't miss it between the
    // regular (`REGULAR_SPACING_SECONDS`) and idle keepalive broadcast intervals.
    pending_seek: Option<f32>,
    // Latched sound content hashes from the scene. Accumulated across frames so
    // single-frame sound triggers still make it out on the next broadcast; drained
    // on send.
    pending_sounds: Vec<String>,
    // Previous frame's sound list, used to avoid re-latching the same list multiple
    // times when the scene holds it across frames between broadcasts.
    last_seen_sounds: Vec<String>,
    // Monotonic counter stamped onto each outbound SDA so the (unreliable) receiver can
    // order datagrams and drop reordered/duplicate ones. Carries no timing.
    sequence: u32,
    jump_count: JumpCount,
}

/// What the local player's client has on one frame, for [`PositionSender::frame`].
pub struct PlayerFrame<'a> {
    /// The engine clock, in seconds.
    pub time: f64,
    pub translation: Vec3,
    pub rotation: Quat,
    pub dynamics: &'a AvatarDynamicState,
    /// The animation a scene plays on the player, if any.
    pub scene_anim: Option<&'a SceneDrivenAnimationRequest>,
    pub head_sync: HeadSync,
    pub point_at: PointAtSync,
    pub speeds: LocomotionSpeeds,
    /// The velocity the ground under the player carries it at ([`GroundCarry`]): the velocity
    /// sent is the player's own plus this, so it explains the travel between two sent positions.
    /// The gait and the falling flags are still read from the player's own velocity.
    pub ground_carry: Vec3,
}

/// What one sent frame puts on the wire.
pub struct Outgoing {
    /// The movement, for Pulse.
    pub movement: rfc4::Movement,
    /// The scene-driven animation packet, for the avatar renderers, when there is animation state
    /// to send.
    pub scene_driven_animation: Option<rfc4::SceneDrivenAnimation>,
    /// The player's position in wire coordinates, for Archipelago.
    pub dcl_position: DclTranslation,
}

/// The local player's sender from frame to frame: which frames go out and what each carries.
/// `broadcast_position` hands what it returns to the transports.
#[derive(Default)]
pub struct PositionSender {
    last_position: (Vec3, Quat, Vec3),
    last_head_sync: HeadSync,
    last_point_at: PointAtSync,
    pacer: MovementPacer,
    last_anim: LastAnim,
}

impl PositionSender {
    /// What goes out on `frame`, or `None` when the frame is not sent. `origin` names the player
    /// on the animation packet; it is asked only when that packet goes out.
    pub fn frame(
        &mut self,
        frame: PlayerFrame,
        origin: impl FnOnce() -> Option<Address>,
    ) -> Option<Outgoing> {
        let PlayerFrame {
            time,
            translation,
            rotation,
            dynamics,
            scene_anim,
            head_sync,
            point_at,
            speeds,
            ground_carry,
        } = frame;
        // What is sent as the velocity: the player's own with the ground's.
        let sent_velocity = dynamics.velocity + ground_carry;
        let last_anim = &mut self.last_anim;

        // Latch any single-frame seek from the scene so we still send it even if the
        // broadcast cadence skipped the frame it was published on.
        if let Some(seek) = scene_anim.and_then(|a| a.usable_seek()) {
            last_anim.pending_seek = Some(seek);
        }

        // Latch new sound triggers from the scene. Scene owns the lifecycle: a new list
        // (including a one-frame write that clears next frame) gets accumulated once per
        // transition. Holding the same list across frames doesn't re-latch.
        let current_sounds: &[String] = scene_anim.map(|a| a.sounds.as_slice()).unwrap_or(&[]);
        if current_sounds != last_anim.last_seen_sounds.as_slice() {
            last_anim
                .pending_sounds
                .extend(current_sounds.iter().cloned());
            last_anim.last_seen_sounds = current_sounds.to_vec();
        }

        // the jump count updates every frame, before the send pacing, so that a jump clip shorter
        // than the broadcast interval still counts
        let grounded = landed(dynamics.ground_height);
        let motion = match scene_anim {
            Some(anim) if anim.movement_scene => ClipMotion::of_clip(&anim.src),
            Some(anim) => ClipMotion::of_other_scene_clip(&anim.src),
            None => ClipMotion::of_move_kind(dynamics.move_kind),
        };
        let jump_count = last_anim
            .jump_count
            .update(grounded, motion, dynamics.jump_time > 0.0);

        // An anim change (e.g. jump → idle on landing) must go out promptly: when the
        // player comes to rest, velocity/position stop changing, and without this
        // bypass the transition would wait on the idle keepalive (`IDLE_KEEPALIVE_SECONDS`).
        let current_hashes = scene_anim.map(|a| (a.scene_hash.clone(), a.content_hash.clone()));
        let anim_changed = last_anim.announcer.changed(current_hashes.as_ref());
        // Toggling either enabled flag, or a yaw/pitch delta past the threshold, breaks the
        // keepalive and goes out at the next regular slot. Sub-threshold drift just rides the
        // 1Hz keepalive.
        let last_head_sync = &self.last_head_sync;
        let head_changed = head_sync.yaw_enabled != last_head_sync.yaw_enabled
            || head_sync.pitch_enabled != last_head_sync.pitch_enabled
            || (head_sync.yaw_deg - last_head_sync.yaw_deg).abs() > HEAD_SYNC_EPSILON_DEG
            || (head_sync.pitch_deg - last_head_sync.pitch_deg).abs() > HEAD_SYNC_EPSILON_DEG;
        // Point-at toggling or any non-trivial coord change breaks the keepalive.
        // No degree-style threshold: target coords can move continuously when the
        // user drags, and the receiver visually integrates whatever it gets.
        let last_point_at = &self.last_point_at;
        let point_at_changed = point_at.is_pointing != last_point_at.is_pointing
            || (point_at.is_pointing
                && (point_at.target_world - last_point_at.target_world).length_squared() > 0.01);
        // Pending seeks and the repeats of a clip change are ordinary movement, not edges: they
        // ride the next regular slot. The latch above already holds the most recent seek.
        let last_position = &self.last_position;
        let velocity_change = (sent_velocity - last_position.2).length();
        let moved = (translation - last_position.0).length_squared()
            >= POSITION_DEAD_ZONE_M * POSITION_DEAD_ZONE_M
            || rotation != last_position.1
            || velocity_change >= VELOCITY_DEAD_ZONE
            || last_anim.pending_seek.is_some()
            || last_anim.announcer.repeat_pending()
            || head_changed
            || point_at_changed;
        // A new clip, or a velocity change no ordinary acceleration makes (a jump impulse, a
        // landing, an abrupt start, stop or turn), goes out on the frame it happens; the rest
        // waits for its slot. The flags a packet carries are computed for the frame that is sent,
        // so they travel with the edge.
        let change = Change::since_last_send(anim_changed, velocity_change, moved);
        if !self.pacer.should_send(time, change) {
            return None;
        }

        let dcl_position = DclTranslation::from_bevy_translation(translation);

        // Scene-driven animation carrier. The hash pair is sent on transition (new clip, or
        // an empty `scene_hash` to clear a prior active anim), repeated on the next sends so one
        // lost datagram doesn't leave a stale clip, and re-sent every ANIM_URN_KEEPALIVE seconds
        // while active so late joiners pick it up (see `ClipAnnouncer`). The other
        // fields ride along whenever an animation is active. `playback_time` is only sent
        // when the scene explicitly requested a seek this frame. The nested message itself
        // is only attached to the packet when there's something anim-related to say —
        // that way a receiver that's not interested (or that never sees us transition out
        // of an inactive state) costs no bytes.
        let (scene_hash, content_hash) =
            match last_anim
                .announcer
                .announce(time, current_hashes.as_ref(), ANIM_URN_KEEPALIVE)
            {
                Announcement::Clip((scene, content)) => {
                    (Some(scene.clone()), Some(content.clone()))
                }
                // Transition active → none: signal clear with an empty scene_hash.
                Announcement::Clear => (Some(String::new()), None),
                Announcement::Nothing => (None, None),
            };

        // as this client plays them, so another player's client can play them too
        let speed = scene_anim.map(|a| a.usable_speed());
        let transition_seconds = scene_anim.map(|a| a.usable_transition_seconds());
        let r#loop = scene_anim.map(|a| a.r#loop);
        let idle = scene_anim.map(|a| a.idle);
        // Render-only lean, carried so remotes can bank a tilted avatar. Rides along with an
        // active anim, like speed/loop; receivers compose it on top of the yaw in rotation_y.
        // Derived from the same composed rotation we extract yaw from above — `apply_rotation`
        // baked the lean in as `from_euler(YXZ, yaw, pitch, roll)`, so `.1`/`.2` recover it.
        let (tilt_pitch, tilt_roll) = match scene_anim {
            Some(_) => {
                let (_, pitch, roll) = rotation.to_euler(bevy::math::EulerRot::YXZ);
                (Some(pitch.to_degrees()), Some(roll.to_degrees()))
            }
            None => (None, None),
        };
        // The latch above already mirrors the freshest `seek` seen since the last
        // broadcast. Only send if there's an active anim to apply it to.
        let playback_time = scene_anim.and(last_anim.pending_seek.take());
        // Drain pending sounds on every broadcast. Sounds depend on `scene_hash` to
        // identify their host scene, so only ship them while an anim is active.
        let sound_content_hashes = if scene_anim.is_some() {
            std::mem::take(&mut last_anim.pending_sounds)
        } else {
            last_anim.pending_sounds.clear();
            Vec::new()
        };

        // Attach the nested message only when there's anim state to communicate — that is,
        // when we have an active animation (ride-along, keepalive, or transition-in) or
        // when we're transitioning out (scene_hash == Some("")). Otherwise leave it None
        // so the field isn't serialized at all. The monotonic `sequence` is for ordering only;
        // the receiver derives apply timing from our movement stream's server tick instead.
        let scene_driven_animation = if scene_anim.is_some() || scene_hash.is_some() {
            last_anim.sequence = last_anim.sequence.wrapping_add(1);
            Some(rfc4::SceneDrivenAnimation {
                scene_hash,
                content_hash,
                speed,
                playback_time,
                transition_seconds,
                r#loop,
                sound_content_hashes,
                origin_address: origin().map(|a| format!("{a:#x}")),
                idle,
                tilt_pitch,
                tilt_roll,
                sequence: Some(last_anim.sequence),
            })
        } else {
            None
        };

        let animation = wire_animation(dynamics.velocity, &speeds, grounded, motion, jump_count);

        let movement = rfc4::Movement {
            timestamp: time as f32,
            position_x: dcl_position.0[0],
            position_y: dcl_position.0[1],
            position_z: dcl_position.0[2],
            // Yaw in [0, 360). Pulse quantizes rotation_y over [0, 360] on the delta tier, so a
            // negative angle clamps to 0 there and freezes remote rotation. The receiver maps it
            // back with `from_rotation_y(-rotation_y)`.
            rotation_y: (-rotation.to_euler(bevy::math::EulerRot::YXZ).0.to_degrees())
                .rem_euclid(360.0),
            // Raw velocity, which Pulse quantizes server-side.
            // z is negated to match the receiver's `-velocity_z` DCL-space flip.
            velocity_x: sent_velocity.x,
            velocity_y: sent_velocity.y,
            velocity_z: -sent_velocity.z,
            slide_blend_value: 0.0,
            is_long_jump: false,
            is_emoting: dynamics.move_kind == MoveKind::Emote,
            // Interpolation hint other clients read; this sender never teleports through it.
            is_instant: false,
            head_ik_yaw_enabled: head_sync.yaw_enabled,
            head_ik_pitch_enabled: head_sync.pitch_enabled,
            head_yaw: head_sync.yaw_deg,
            head_pitch: head_sync.pitch_deg,
            point_at_x: point_at.target_world.x,
            point_at_y: point_at.target_world.y,
            point_at_z: point_at.target_world.z,
            is_pointing_at: point_at.is_pointing,
            // Scene-driven animation no longer rides the movement — it goes out as its own packet.
            scene_driven_animation: None,
            // Receive-side only (the Pulse decoder stamps it); never set on the send path, so it
            // stays out of the serialized packet.
            position_precision: None,
            ..animation
        };

        self.last_position = (translation, rotation, sent_velocity);
        self.last_head_sync = head_sync;
        self.last_point_at = point_at;
        self.pacer
            .record_send(time, sent_velocity.length() < REST_SPEED);
        Some(Outgoing {
            movement,
            scene_driven_animation,
            dcl_position,
        })
    }
}

/// Sends the local player's frame, at the end of the frame, when the pacing lets it go.
fn broadcast_position(
    player: Query<
        (
            &GlobalTransform,
            &AvatarDynamicState,
            Option<&SceneDrivenAnim>,
            Option<&HeadSync>,
            Option<&PointAtSync>,
            Option<&LocomotionSpeeds>,
            Option<&GroundCarry>,
        ),
        With<PrimaryUser>,
    >,
    transports: Query<&Transport>,
    mut sender: Local<PositionSender>,
    mut last_index: Local<u32>,
    time: Res<Time>,
    wallet: Res<Wallet>,
) {
    // An authoritative server has no avatar to announce — hammurabi's reportPosition is
    // a no-op. Suppress so clients never see a ghost server player.
    if common::structs::server_mode() {
        return;
    }
    let Ok((player, dynamics, scene_anim, head_sync, point_at, speeds, carry)) = player.single()
    else {
        return;
    };
    let (_, rotation, translation) = player.to_scale_rotation_translation();
    let frame = PlayerFrame {
        time: time.elapsed_secs_f64(),
        translation,
        rotation,
        dynamics,
        scene_anim: scene_anim.and_then(|s| s.active.as_ref()),
        head_sync: head_sync.copied().unwrap_or_default(),
        point_at: point_at.copied().unwrap_or_default(),
        speeds: speeds.copied().unwrap_or_default(),
        ground_carry: carry.map_or(Vec3::ZERO, |carry| carry.velocity),
    };
    let Some(Outgoing {
        movement: movement_uncompressed,
        scene_driven_animation,
        dcl_position,
    }) = sender.frame(frame, || wallet.address())
    else {
        return;
    };

    debug!("sending movement: {movement_uncompressed:?}");

    // Movement rides each rfc4 packet to exactly its consumer: `Movement` to Pulse alone (its routing
    // transport bridges it into a `PlayerStateInput`), and `Position` to Archipelago, which clusters
    // islands from it. Every realm is a Pulse realm, so no byte transport carries avatar state — a
    // peer that can't be reached over Pulse can't be reached at all.
    let dcl_rotation = DclQuat::from_bevy_quat(rotation);
    let position_packet = rfc4::Packet {
        message: Some(rfc4::packet::Message::Position(rfc4::Position {
            index: *last_index,
            position_x: dcl_position.0[0],
            position_y: dcl_position.0[1],
            position_z: dcl_position.0[2],
            rotation_x: dcl_rotation.0[0],
            rotation_y: dcl_rotation.0[1],
            rotation_z: dcl_rotation.0[2],
            rotation_w: dcl_rotation.0[3],
        })),
        protocol_version: 100,
    };
    broadcast(
        transports.iter(),
        BroadcastTarget::PULSE,
        true,
        movement_uncompressed,
    );
    broadcast_to(
        transports.iter(),
        BroadcastTarget::ARCHIPELAGO,
        true,
        &position_packet,
    );
    *last_index = last_index.wrapping_add(1);

    // Scene-driven animation rides its own packet (unreliable, like the old movement) to the avatar
    // renderers — LiveKit and the websocket dev server — only when there's anim state to send. Not
    // Archipelago (island assignment, no rendering) nor Pulse (no animation conversion). Carries a
    // monotonic sequence (for ordering); the receiver aligns it to our Pulse positions using its own
    // last-received movement tick from us.
    if let Some(anim) = scene_driven_animation {
        let packet = rfc4::Packet {
            message: Some(rfc4::packet::Message::SceneDrivenAnimation(anim)),
            protocol_version: 100,
        };
        broadcast_to(
            transports.iter(),
            BroadcastTarget::WEBSOCKET | BroadcastTarget::LIVEKIT,
            true,
            &packet,
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::Duration;

    use bevy::time::{TimePlugin, TimeUpdateStrategy};
    use common::structs::SceneDrivenAnimationRequest;
    use prost::Message as _;
    use tokio::sync::mpsc;

    use super::*;
    use crate::TransportType;

    /// The scene animation the player's client sends other players when its scene asks for
    /// `request`.
    fn sent_animation(request: SceneDrivenAnimationRequest) -> rfc4::SceneDrivenAnimation {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .init_resource::<Wallet>()
            .add_plugins(BroadcastPositionPlugin);
        let context = app.world_mut().spawn_empty().id();
        let (sender, mut sent) = mpsc::channel(16);
        app.world_mut().spawn(Transport {
            transport_type: TransportType::Livekit,
            sender,
            control: None,
            context,
        });
        app.world_mut().spawn((
            PrimaryUser::default(),
            GlobalTransform::default(),
            AvatarDynamicState::default(),
            SceneDrivenAnim {
                active: Some(SceneDrivenAnimationRequest {
                    scene_hash: "bafyscene".to_owned(),
                    content_hash: "bafywalk".to_owned(),
                    r#loop: true,
                    ..request
                }),
            },
        ));
        app.update();

        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| message.message.to_rfc4())
            .filter_map(|bytes| rfc4::Packet::decode(bytes.as_slice()).ok())
            .find_map(|packet| match packet.message {
                Some(rfc4::packet::Message::SceneDrivenAnimation(anim)) => Some(anim),
                _ => None,
            })
            .expect("the scene animation goes out")
    }

    /// A player that moves 1 m every frame, as the player's movement moves it: in `PostUpdate`,
    /// before the transforms propagate. Frames last 100 ms, so each one has a regular slot. The
    /// send set runs after the propagation, as `scene_runner` configures it.
    pub(crate) fn app_moving_the_player() -> App {
        let mut app = App::new();
        app.add_plugins((TimePlugin, TransformPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )))
            .configure_sets(
                PostUpdate,
                PostUpdateSets::Broadcast.after(TransformSystem::TransformPropagate),
            )
            .init_resource::<Wallet>()
            .add_plugins(BroadcastPositionPlugin)
            .add_systems(
                PostUpdate,
                move_the_player.before(TransformSystem::TransformPropagate),
            );
        app.world_mut().spawn((
            PrimaryUser::default(),
            Transform::default(),
            AvatarDynamicState::default(),
        ));
        app
    }

    /// Puts the player at x = the number of the frame.
    fn move_the_player(
        mut player: Query<&mut Transform, With<PrimaryUser>>,
        mut frame: Local<f32>,
    ) {
        *frame += 1.0;
        for mut transform in &mut player {
            transform.translation.x = *frame;
        }
    }

    /// A frame goes out with the pose the player's movement wrote in that frame, not the frame
    /// before's: the pose, the velocity and the time stamp are of one frame.
    #[test]
    fn a_sent_frame_carries_the_pose_of_its_own_frame() {
        let mut app = app_moving_the_player();
        let context = app.world_mut().spawn_empty().id();
        let (sender, mut out) = mpsc::channel(16);
        app.world_mut().spawn(Transport {
            transport_type: TransportType::Archipelago,
            sender,
            control: None,
            context,
        });
        let mut sent = 0;
        for frame in 1..=10 {
            app.update();
            let positions: Vec<rfc4::Position> = std::iter::from_fn(|| out.try_recv().ok())
                .filter_map(|message| message.message.to_rfc4())
                .filter_map(|bytes| rfc4::Packet::decode(bytes.as_slice()).ok())
                .filter_map(|packet| match packet.message {
                    Some(rfc4::packet::Message::Position(position)) => Some(position),
                    _ => None,
                })
                .collect();
            for position in &positions {
                assert_eq!(position.position_x, frame as f32, "frame {frame}");
            }
            sent += positions.len();
        }
        assert!(sent >= 9, "{sent} of 10 frames went out");
    }

    /// Whether the sender sends at `time` a player `x` m east, moving east at `speed` m/s.
    fn sends(sender: &mut PositionSender, time: f64, x: f32, speed: f32) -> bool {
        let dynamics = AvatarDynamicState {
            velocity: Vec3::X * speed,
            ..Default::default()
        };
        sender
            .frame(
                PlayerFrame {
                    time,
                    translation: Vec3::X * x,
                    rotation: Quat::IDENTITY,
                    dynamics: &dynamics,
                    scene_anim: None,
                    head_sync: HeadSync::default(),
                    point_at: PointAtSync::default(),
                    speeds: LocomotionSpeeds::default(),
                    ground_carry: Vec3::ZERO,
                },
                || None,
            )
            .is_some()
    }

    /// a move of 4 cm or a creep of 0.07 m/s goes out at the next regular slot, not with the
    /// keepalive a second later; 2 cm does not
    #[test]
    fn a_small_move_or_a_slow_creep_goes_out_at_the_next_slot() {
        let mut sender = PositionSender::default();
        assert!(sends(&mut sender, 0.0, 0.0, 0.0));
        assert!(sends(&mut sender, 0.2, 0.04, 0.0));
        assert!(!sends(&mut sender, 0.4, 0.06, 0.0));
        assert!(sends(&mut sender, 0.6, 0.06, 0.07));
    }

    /// a walk that stops sends the rest again 0.1, 0.3 and 0.7 s after the stop, then the
    /// keepalive a second after the last repeat
    #[test]
    fn a_stop_goes_out_again_then_the_keepalive() {
        let mut sender = PositionSender::default();
        for step in 0..5 {
            let time = step as f64 * 0.1;
            assert!(sends(&mut sender, time, 1.5 * time as f32, 1.5), "{time}");
        }
        assert!(sends(&mut sender, 0.5, 0.7, 0.0), "the stop");
        let mut sent = Vec::new();
        let mut time = 0.5;
        for _ in 0..120 {
            time += 1.0 / 60.0;
            if sends(&mut sender, time, 0.7, 0.0) {
                sent.push(time);
            }
        }
        let expected = [0.6, 0.8, 1.2, 2.2];
        assert_eq!(sent.len(), expected.len(), "{sent:?}");
        for (at, due) in sent.iter().zip(expected) {
            assert!((at - due).abs() < 1e-6, "{sent:?}");
        }
    }

    /// a transition time no `Duration` holds goes out as one that does, so another player's
    /// client can play it: the default for NaN, an infinite one or one too long to hold, a cut
    /// for a negative one; a long one goes out as it is
    #[test]
    fn a_scene_animations_unusable_transition_time_goes_out_usable() {
        for (asked, expected) in [
            (f32::NAN, 0.2),
            (-1.0, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::INFINITY, 0.2),
            (f32::MAX, 0.2),
            (30.0, 30.0),
            (0.4, 0.4),
        ] {
            let sent = sent_animation(SceneDrivenAnimationRequest {
                speed: 1.0,
                transition_seconds: asked,
                ..Default::default()
            });
            assert_eq!(sent.transition_seconds, Some(expected), "{asked}");
        }
    }

    /// a NaN or infinite speed goes out as 1, and a NaN or negative seek as the top, as this client
    /// plays them
    #[test]
    fn a_scene_animations_unusable_speed_and_seek_go_out_usable() {
        for (speed, seek, expected) in [
            (f32::NAN, None, (Some(1.0), None)),
            (f32::INFINITY, None, (Some(1.0), None)),
            (0.5, Some(f32::NAN), (Some(0.5), Some(0.0))),
            (0.5, Some(-1.0), (Some(0.5), Some(0.0))),
            (0.5, Some(0.25), (Some(0.5), Some(0.25))),
        ] {
            let sent = sent_animation(SceneDrivenAnimationRequest {
                speed,
                transition_seconds: 0.2,
                seek,
                ..Default::default()
            });
            assert_eq!(
                (sent.speed, sent.playback_time),
                expected,
                "speed {speed}, seek {seek:?}"
            );
        }
    }
}
