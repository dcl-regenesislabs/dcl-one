//! The source client's sender: `comms`' own [`PositionSender`], which `broadcast_position` runs
//! every frame, given a scripted source's frames. It decides which frames go out and builds the
//! movement and the scene-driven animation packet; the movement then becomes its Pulse input as
//! the Pulse transport converts it.

use alloy_core::primitives::Address;
use bevy::prelude::*;
use common::{
    movement_clip::ClipMotion,
    structs::{
        AvatarDynamicState, HeadSync, LocomotionSpeeds, PointAtSync, SceneDrivenAnimationRequest,
    },
};
use comms::{
    broadcast_position::{Outgoing, PlayerFrame, PositionSender},
    pulse::{from_movement, PulseParcelGrid},
};
use dcl_component::proto_components::{kernel::comms::rfc4, pulse};

use super::{
    source::{SourceFrame, START},
    Clip,
};

/// The movement scene's hash, as the animation packet names it.
const SCENE_HASH: &str = "movement";

/// What one sent frame puts on each transport.
pub struct Sent {
    /// The Pulse input; `None` off the Pulse grid, where the sender drops it and still sends the
    /// animation packet and counts the frame as sent.
    pub state: Option<pulse::PlayerState>,
    /// The LiveKit animation packet, when there is animation state to send.
    pub anim: Option<rfc4::SceneDrivenAnimation>,
}

pub struct Sender {
    address: Address,
    grid: PulseParcelGrid,
    sender: PositionSender,
}

/// The file of a movement scene clip that says `motion` of the avatar (`ClipMotion::of_clip`), or,
/// for no motion, one named after `clip`.
fn clip_file(motion: ClipMotion, clip: Clip) -> String {
    let stem = match motion {
        ClipMotion::Jump => "Jump_Start",
        ClipMotion::DoubleJump => "DoubleJump_Base",
        ClipMotion::GlideOpening => "Gliding_AvatarStartRig",
        ClipMotion::Gliding => "Gliding_AvatarForwardRig",
        ClipMotion::GlideClosing => "Gliding_AvatarEndRig",
        ClipMotion::None => clip.scene_name(),
    };
    format!("assets/animations/{stem}.glb")
}

impl Sender {
    pub fn new(address: Address, grid: PulseParcelGrid) -> Self {
        Self {
            address,
            grid,
            sender: PositionSender::default(),
        }
    }

    /// What the source client sends on the frame `frame`, if it sends.
    pub fn frame(&mut self, frame: &SourceFrame) -> Option<Sent> {
        let dynamics = AvatarDynamicState {
            velocity: frame.vel,
            ground_height: frame.pos.y - START.y,
            // the take-off time while a jump is in flight; the sender reads only that it is set
            jump_time: if frame.jump_in_flight { frame.t } else { -1.0 },
            move_kind: frame.move_kind,
            ..Default::default()
        };
        let scene_anim = frame
            .scene_clip
            .map(|(clip, idle)| SceneDrivenAnimationRequest {
                src: clip_file(frame.motion, clip),
                scene_hash: SCENE_HASH.to_owned(),
                content_hash: clip.scene_name().to_owned(),
                r#loop: true,
                speed: 1.0,
                idle,
                transition_seconds: frame.transition,
                movement_scene: true,
                ..Default::default()
            });
        let player = PlayerFrame {
            time: frame.t,
            translation: frame.pos,
            rotation: Quat::from_rotation_y(frame.yaw),
            dynamics: &dynamics,
            scene_anim: scene_anim.as_ref(),
            head_sync: HeadSync::default(),
            point_at: PointAtSync::default(),
            speeds: LocomotionSpeeds::default(),
            ground_carry: Vec3::ZERO,
        };
        let address = self.address;
        let Outgoing {
            movement,
            scene_driven_animation,
            ..
        } = self.sender.frame(player, || Some(address))?;
        Some(Sent {
            state: from_movement(&movement, &self.grid),
            anim: scene_driven_animation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the sender reads the motion from the clip's file, so each file names the motion it stands
    /// for
    #[test]
    fn each_clip_file_names_its_motion() {
        for motion in [
            ClipMotion::None,
            ClipMotion::Jump,
            ClipMotion::DoubleJump,
            ClipMotion::GlideOpening,
            ClipMotion::Gliding,
            ClipMotion::GlideClosing,
        ] {
            for clip in Clip::ALL {
                assert_eq!(ClipMotion::of_clip(&clip_file(motion, clip)), motion);
            }
        }
    }
}
