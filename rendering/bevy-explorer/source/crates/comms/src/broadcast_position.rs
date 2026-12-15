use alloy_core::primitives::Address;
use bevy::prelude::*;

use common::{
    dynamics::landed,
    movement_clip::ClipMotion,
    sets::PostUpdateSets,
    structs::{
        AvatarDynamicState, GroundCarry, HeadSync, LocalFilePathsClip, LocomotionSpeeds, MoveKind,
        PointAtSync, PrimaryUser, SceneDrivenAnim, SceneDrivenAnimationRequest,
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
    global_crdt::PulseCarriesSceneAnimation,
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

// Re-send the anim hash pair in the standalone packet at least this often so late joiners pick
// up the active clip.
const ANIM_URN_KEEPALIVE: f64 = 1.0;
// A head-yaw or head-pitch change beyond this threshold (in degrees) breaks the idle
// keepalive and gets the next packet sent at the next regular slot (see `MovementPacer`).
// Three degrees exceeds one 7-bit Pulse angle step (360 / 127 degrees). A smaller
// turn can still cross a wire step. It travels with the next movement or keepalive packet.
const HEAD_SYNC_EPSILON_DEG: f32 = 3.0;
// A change of the clip's playback speed by more than this fraction (of 1 for a slower clip) breaks
// the idle keepalive and goes out at the next regular slot; a smaller one rides the next send.
const ANIM_SPEED_EPSILON: f32 = 0.03;
// A move since the last send of at least this, in metres, goes out at the next regular slot: half
// the Pulse position step (16 m in 255 steps, 6.3 cm), so a pose that crosses a step on the wire
// goes out with it rather than with the keepalive.
const POSITION_DEAD_ZONE_M: f32 = 0.03;
// A change of velocity since the last send of at least this, in m/s, goes out at the next regular
// slot, so the slow tail of a stop is sent rather than left to the keepalive.
const VELOCITY_DEAD_ZONE: f32 = 0.05;

#[derive(Default)]
struct LastAnim {
    // The scene and content hash of the clip the last send carried, so clip transitions are
    // detected against it.
    sent_clip: Option<(String, String)>,
    // Whether the Pulse server carried the animation on the last frame.
    over_pulse: bool,
    // For the standalone packet, sent while the Pulse server does not carry the animation: decides
    // which sends carry the hash pair or the clear (change, repeats, keepalive).
    announcer: ClipAnnouncer,
    // Monotonic sequence of the standalone packets, for the receiver to order them by.
    sequence: u32,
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
    // The playback the last send carried for the active clip: speed, transition, loop, idle.
    sent_playback: Option<(f32, f32, bool, bool)>,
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
    /// The answer to sending that animation's local file paths, when a local dev server serves it
    /// ([`SceneDrivenAnimationRequest::goes_out`]).
    pub local_clip: Option<&'a LocalFilePathsClip>,
    pub head_sync: HeadSync,
    pub point_at: PointAtSync,
    pub speeds: LocomotionSpeeds,
    /// The velocity the ground under the player carries it at ([`GroundCarry`]): the velocity
    /// sent is the player's own plus this, so it explains the travel between two sent positions.
    /// The gait and the falling flags are still read from the player's own velocity.
    pub ground_carry: Vec3,
    /// Whether the Pulse server carries the scene-driven animation
    /// ([`PulseCarriesSceneAnimation`]).
    pub over_pulse: bool,
}

/// What one sent frame puts on the wire.
pub struct Outgoing {
    /// The movement, for Pulse. It carries the scene-driven animation while the Pulse server does.
    pub movement: rfc4::Movement,
    /// The standalone scene-driven animation packet, for the avatar renderers, while the Pulse
    /// server does not carry the animation and there is animation state to send.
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
            local_clip,
            head_sync,
            point_at,
            speeds,
            ground_carry,
            over_pulse,
        } = frame;
        // A withheld clip still decides the motion sent (glide state, jump count); its hashes,
        // sounds, seek and playback do not go out.
        let played_anim = scene_anim;
        let scene_anim = scene_anim.filter(|anim| anim.goes_out(local_clip));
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
        // transition. Holding the same list across frames doesn't re-latch. A withheld clip's list
        // is seen but not latched, so one still held when the clip goes out is not sent as new.
        let current_sounds: &[String] = played_anim.map(|a| a.sounds.as_slice()).unwrap_or(&[]);
        if current_sounds != last_anim.last_seen_sounds.as_slice() {
            if scene_anim.is_some() {
                last_anim
                    .pending_sounds
                    .extend(current_sounds.iter().cloned());
            }
            last_anim.last_seen_sounds = current_sounds.to_vec();
        }

        // the jump count updates every frame, before the send pacing, so that a jump clip shorter
        // than the broadcast interval still counts
        let grounded = landed(dynamics.ground_height);
        let motion = match played_anim {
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
        // The clip goes out again when its carrier changes: the new one has not been sent it, and
        // the Pulse server drops the clip of a connection it lost.
        if over_pulse != last_anim.over_pulse {
            last_anim.over_pulse = over_pulse;
            last_anim.sent_clip = None;
        }
        let anim_changed = current_hashes != last_anim.sent_clip;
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
        // A change of the active clip's playback that the next send would carry. Tilt needs no
        // check of its own: it is part of `rotation`, and any rotation change is movement.
        let playback = scene_anim.map(|a| {
            (
                a.usable_speed(),
                a.usable_transition_seconds(),
                a.r#loop,
                a.idle,
            )
        });
        let playback_changed = match (playback, last_anim.sent_playback) {
            (
                Some((speed, transition, r#loop, idle)),
                Some((sent_speed, sent_transition, sent_loop, sent_idle)),
            ) => {
                (speed - sent_speed).abs() > ANIM_SPEED_EPSILON * sent_speed.abs().max(1.0)
                    || transition != sent_transition
                    || r#loop != sent_loop
                    || idle != sent_idle
            }
            (current, sent) => current.is_some() != sent.is_some(),
        };
        // Pending seeks and sounds and playback changes are ordinary movement, not edges: they ride
        // the next regular slot. The latches above already hold the
        // most recent seek and every sound since the last send.
        let last_position = &self.last_position;
        let velocity_change = (sent_velocity - last_position.2).length();
        let moved = (translation - last_position.0).length_squared()
            >= POSITION_DEAD_ZONE_M * POSITION_DEAD_ZONE_M
            || rotation != last_position.1
            || velocity_change >= VELOCITY_DEAD_ZONE
            || last_anim.pending_seek.is_some()
            || !last_anim.pending_sounds.is_empty()
            || playback_changed
            || (!over_pulse && last_anim.announcer.repeat_pending())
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

        // Scene-driven animation rider, attached while a clip plays; its absence tells the Pulse
        // server none does. It names the clip by its hashes on every send: the Pulse transport
        // registers them once and sends an index. `playback_time` is only sent when the scene
        // explicitly requested a seek.
        let (scene_hash, content_hash) = current_hashes.clone().unzip();
        last_anim.sent_clip = current_hashes;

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

        last_anim.sent_playback = playback;
        let rider = rfc4::SceneDrivenAnimation {
            scene_hash,
            content_hash,
            speed,
            playback_time,
            transition_seconds,
            r#loop,
            sound_content_hashes,
            idle,
            tilt_pitch,
            tilt_roll,
            ..Default::default()
        };
        // Over Pulse the animation rides the movement. A Pulse server that does not carry it
        // leaves the standalone packet: the hash pair is sent on a transition (an empty
        // `scene_hash` clears a prior clip), repeated on the next sends so one lost datagram
        // doesn't leave a stale clip, and re-sent every ANIM_URN_KEEPALIVE seconds while active so
        // late joiners pick it up (see `ClipAnnouncer`). The packet goes out only when there is
        // something to say.
        let (scene_driven_animation, standalone_animation) = if over_pulse {
            (scene_anim.map(|_| rider), None)
        } else {
            let LastAnim {
                announcer,
                sent_clip,
                ..
            } = &mut *last_anim;
            let (scene_hash, content_hash) =
                match announcer.announce(time, sent_clip.as_ref(), ANIM_URN_KEEPALIVE) {
                    Announcement::Clip((scene, content)) => {
                        (Some(scene.clone()), Some(content.clone()))
                    }
                    Announcement::Clear => (Some(String::new()), None),
                    Announcement::Nothing => (None, None),
                };
            let standalone = (scene_anim.is_some() || scene_hash.is_some()).then(|| {
                last_anim.sequence = last_anim.sequence.wrapping_add(1);
                rfc4::SceneDrivenAnimation {
                    scene_hash,
                    content_hash,
                    origin_address: origin().map(|a| format!("{a:#x}")),
                    sequence: Some(last_anim.sequence),
                    ..rider
                }
            });
            (None, standalone)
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
            // Rides the movement, so the clip reaches other players with the position it was
            // played at.
            scene_driven_animation,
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
            scene_driven_animation: standalone_animation,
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
            Option<&LocalFilePathsClip>,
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
    over_pulse: Res<PulseCarriesSceneAnimation>,
) {
    // An authoritative server has no avatar to announce — hammurabi's reportPosition is
    // a no-op. Suppress so clients never see a ghost server player.
    if common::structs::server_mode() {
        return;
    }
    let Ok((player, dynamics, scene_anim, local_clip, head_sync, point_at, speeds, carry)) =
        player.single()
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
        local_clip,
        head_sync: head_sync.copied().unwrap_or_default(),
        point_at: point_at.copied().unwrap_or_default(),
        speeds: speeds.copied().unwrap_or_default(),
        ground_carry: carry.map_or(Vec3::ZERO, |carry| carry.velocity),
        over_pulse: over_pulse.0,
    };
    let Some(Outgoing {
        movement: movement_uncompressed,
        scene_driven_animation: standalone_animation,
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

    // To the avatar renderers that carry it: LiveKit and the websocket dev server.
    if let Some(anim) = standalone_animation {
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
    use common::structs::{PermissionState, SceneDrivenAnimationRequest};
    use prost::Message as _;
    use tokio::sync::mpsc;

    use super::*;
    use crate::TransportType;

    /// The scene animation the player's client sends other players when its scene asks for
    /// `request`.
    fn sent_animation(request: SceneDrivenAnimationRequest) -> rfc4::SceneDrivenAnimation {
        sent_packets(request, true)
            .into_iter()
            .find_map(|message| match message {
                rfc4::packet::Message::Movement(movement) => movement.scene_driven_animation,
                _ => None,
            })
            .expect("the scene animation goes out with the movement")
    }

    /// What the player's client sends on its first frame while its scene asks for `request`: to
    /// the Pulse transport when the Pulse server carries the animation, to a LiveKit room when
    /// it does not.
    fn sent_packets(
        request: SceneDrivenAnimationRequest,
        over_pulse: bool,
    ) -> Vec<rfc4::packet::Message> {
        sent_for(
            SceneDrivenAnim {
                active: Some(SceneDrivenAnimationRequest {
                    scene_hash: "bafyscene".to_owned(),
                    content_hash: "bafywalk".to_owned(),
                    r#loop: true,
                    ..request
                }),
            },
            over_pulse,
        )
    }

    /// What the client of a player that also has `player` sends on its first frame, as
    /// [`sent_packets`].
    fn sent_for(player: impl Bundle, over_pulse: bool) -> Vec<rfc4::packet::Message> {
        let mut app = App::new();
        app.add_plugins(TimePlugin)
            .init_resource::<Wallet>()
            .insert_resource(PulseCarriesSceneAnimation(over_pulse))
            .add_plugins(BroadcastPositionPlugin);
        let context = app.world_mut().spawn_empty().id();
        let (sender, mut sent) = mpsc::channel(16);
        app.world_mut().spawn(Transport {
            transport_type: if over_pulse {
                TransportType::Pulse
            } else {
                TransportType::Livekit
            },
            sender,
            control: None,
            context,
        });
        app.world_mut().spawn((
            PrimaryUser::default(),
            GlobalTransform::default(),
            AvatarDynamicState::default(),
            player,
        ));
        app.update();

        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|message| message.message.to_rfc4())
            .filter_map(|bytes| rfc4::Packet::decode(bytes.as_slice()).ok())
            .filter_map(|packet| packet.message)
            .collect()
    }

    /// a Pulse server that does not carry the animation leaves the standalone packet: it goes to
    /// the room, naming the clip, its sender and its place in the sequence
    #[test]
    fn without_pulse_support_the_animation_goes_out_in_its_own_packet() {
        let sent = sent_packets(SceneDrivenAnimationRequest::default(), false);
        let [rfc4::packet::Message::SceneDrivenAnimation(animation)] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        assert_eq!(animation.scene_hash.as_deref(), Some("bafyscene"));
        assert_eq!(animation.content_hash.as_deref(), Some("bafywalk"));
        assert_eq!(animation.sequence, Some(1));
        assert_eq!(animation.r#loop, Some(true));
    }

    /// a local dev server's clip goes out on neither carrier, sounds and seek included, until the
    /// player allows it, while the motion it plays still sets the movement's animation
    #[test]
    fn a_withheld_clip_goes_out_as_its_motion_alone() {
        let glide = SceneDrivenAnimationRequest {
            src: "Gliding_AvatarForwardRig.glb".to_owned(),
            scene_hash: "b64-scene".to_owned(),
            content_hash: "b64-glide".to_owned(),
            movement_scene: true,
            seek: Some(0.5),
            sounds: vec!["b64-whoosh".to_owned()],
            ..Default::default()
        };
        let answered = |answer| LocalFilePathsClip {
            scene: Entity::PLACEHOLDER,
            content_hash: glide.content_hash.clone(),
            answer,
        };
        let sent = |answer: Option<PermissionState>, over_pulse| {
            let anim = SceneDrivenAnim {
                active: Some(glide.clone()),
            };
            match answer {
                Some(answer) => sent_for((anim, answered(answer)), over_pulse),
                None => sent_for(anim, over_pulse),
            }
        };
        let movement = |answer| {
            sent(answer, true)
                .into_iter()
                .find_map(|message| match message {
                    rfc4::packet::Message::Movement(movement) => Some(movement),
                    _ => None,
                })
                .expect("the movement goes out")
        };

        let shared = movement(Some(PermissionState::Resolved(true)));
        assert!(shared.scene_driven_animation.is_some());
        assert_eq!(
            shared.glide_state,
            rfc4::movement::GlideState::Gliding as i32,
            "the clip says the glide"
        );
        for answer in [
            None,
            Some(PermissionState::Pending),
            Some(PermissionState::Resolved(false)),
        ] {
            assert_eq!(
                movement(answer),
                rfc4::Movement {
                    scene_driven_animation: None,
                    ..shared.clone()
                },
                "{answer:?}"
            );
            let sent = sent(answer, false);
            assert!(
                !sent.iter().any(|message| matches!(
                    message,
                    rfc4::packet::Message::SceneDrivenAnimation(_)
                )),
                "{answer:?}: {sent:?}"
            );
        }
        let sent = sent(Some(PermissionState::Resolved(true)), false);
        assert!(
            sent.iter()
                .any(|message| matches!(message, rfc4::packet::Message::SceneDrivenAnimation(_))),
            "an allowed clip goes out in its own packet: {sent:?}"
        );
    }

    /// a sound the scene still holds when its withheld clip is allowed is not sent as a new one;
    /// a sound it starts after is
    #[test]
    fn a_sound_held_across_a_withheld_clip_being_allowed_is_not_replayed() {
        let whoosh = SceneDrivenAnimationRequest {
            scene_hash: "b64-scene".to_owned(),
            content_hash: "b64-glide".to_owned(),
            sounds: vec!["b64-whoosh".to_owned()],
            ..Default::default()
        };
        let thud = SceneDrivenAnimationRequest {
            sounds: vec!["b64-thud".to_owned()],
            ..whoosh.clone()
        };
        let answered = |answer| LocalFilePathsClip {
            scene: Entity::PLACEHOLDER,
            content_hash: whoosh.content_hash.clone(),
            answer,
        };
        let pending = answered(PermissionState::Pending);
        let allowed = answered(PermissionState::Resolved(true));
        let dynamics = AvatarDynamicState::default();
        let mut sender = PositionSender::default();
        let mut sounds_sent =
            |time: f64, request: &SceneDrivenAnimationRequest, local_clip: &LocalFilePathsClip| {
                sender
                    .frame(
                        PlayerFrame {
                            time,
                            translation: Vec3::ZERO,
                            rotation: Quat::IDENTITY,
                            dynamics: &dynamics,
                            scene_anim: Some(request),
                            local_clip: Some(local_clip),
                            head_sync: HeadSync::default(),
                            point_at: PointAtSync::default(),
                            speeds: LocomotionSpeeds::default(),
                            ground_carry: Vec3::ZERO,
                            over_pulse: true,
                        },
                        || None,
                    )
                    .and_then(|sent| sent.movement.scene_driven_animation)
                    .map(|anim| anim.sound_content_hashes)
            };
        sounds_sent(0.0, &whoosh, &pending);
        assert_eq!(
            sounds_sent(0.2, &whoosh, &allowed),
            Some(vec![]),
            "the clip goes out"
        );
        assert_eq!(
            sounds_sent(0.4, &thud, &allowed),
            Some(vec!["b64-thud".to_owned()])
        );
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
            .init_resource::<PulseCarriesSceneAnimation>()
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
                    local_clip: None,
                    head_sync: HeadSync::default(),
                    point_at: PointAtSync::default(),
                    speeds: LocomotionSpeeds::default(),
                    ground_carry: Vec3::ZERO,
                    over_pulse: false,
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

    /// a player standing in a clip sends it at once when the Pulse server carries the animation
    /// again (a reconnect), not with the keepalive: the server dropped it with the connection
    #[test]
    fn a_playing_clip_goes_out_at_once_when_its_carrier_changes() {
        let clip = SceneDrivenAnimationRequest {
            scene_hash: "bafyscene".to_owned(),
            content_hash: "bafywalk".to_owned(),
            r#loop: true,
            ..Default::default()
        };
        let dynamics = AvatarDynamicState::default();
        let mut sender = PositionSender::default();
        let mut sends = |time: f64, over_pulse: bool| {
            sender
                .frame(
                    PlayerFrame {
                        time,
                        translation: Vec3::ZERO,
                        rotation: Quat::IDENTITY,
                        dynamics: &dynamics,
                        scene_anim: Some(&clip),
                        local_clip: None,
                        head_sync: HeadSync::default(),
                        point_at: PointAtSync::default(),
                        speeds: LocomotionSpeeds::default(),
                        ground_carry: Vec3::ZERO,
                        over_pulse,
                    },
                    || None,
                )
                .is_some()
        };
        assert!(sends(0.0, true));
        assert!(!sends(0.3, true), "standing waits for the keepalive");
        // the connection is lost, then accepted again
        sends(0.4, false);
        assert!(sends(0.6, true));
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
