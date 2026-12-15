#![forbid(unsafe_code)]

pub mod avatar_movement;
mod camera;
mod camera_collision;
mod camera_look;
mod camera_zoom;
mod debug_panel;
pub mod point_at;

use bevy::{app::Propagate, ecs::query::Has, prelude::*, render::view::RenderLayers};

use bevy_console::ConsoleCommand;
use camera::update_cursor_lock;
use common::{
    sets::{PostUpdateSets, SceneSets},
    structs::{
        CursorLocks, EngineMovementControl, HidePlayerAvatar, PhotoMode, PlayerModifiers,
        PrimaryCamera, PrimaryUser, PRIMARY_AVATAR_LIGHT_LAYER_INDEX,
    },
};
use console::DoAddConsoleCommand;
use scene_runner::{
    update_scene::pointer_lock::update_pointer_lock,
    update_world::mesh_collider::PlayerCollisionToggled, OutOfWorld,
};

use crate::avatar_movement::AvatarMovementPlugin;
use crate::point_at::PointAtPlugin;

use self::camera::{update_camera, update_camera_position};

static TRANSITION_TIME: f32 = 0.5;

// plugin to pass user input messages to the scene
pub struct UserInputPlugin;

impl Plugin for UserInputPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((AvatarMovementPlugin, PointAtPlugin));
        app.add_plugins(debug_panel::InputDebugPanelPlugin);
        app.add_systems(
            Update,
            update_camera
                .chain()
                .in_set(SceneSets::Input)
                .after(update_pointer_lock),
        );
        app.add_systems(Update, manage_player_visibility.in_set(SceneSets::PostLoop));
        app.add_systems(
            PostUpdate,
            (
                update_camera_position.in_set(PostUpdateSets::CameraUpdate),
                update_cursor_lock,
            )
                .chain(),
        );
        app.add_event::<PlayerCollisionToggled>();
        app.add_systems(PostUpdate, camera_collision::tag_camera_obstacle_meshes);
        app.init_resource::<EngineMovementControl>()
            .init_resource::<CursorLocks>()
            .init_resource::<camera_collision::CameraCollision>();
        require_camera_state(app);
        app.add_preview_console_command::<NoClipCommand, _>(no_clip);
        app.add_preview_console_command::<SpeedCommand, _>(speed_cmd);
        app.add_preview_console_command::<JumpCommand, _>(jump_cmd);
    }
}

fn require_camera_state(app: &mut App) {
    app.register_required_components::<PrimaryCamera, camera_zoom::CameraZoom>()
        .register_required_components::<PrimaryCamera, camera_look::LookAxes>()
        .register_required_components::<PrimaryCamera, camera_collision::CameraCollisionState>();
}

fn manage_player_visibility(
    camera: Query<(&GlobalTransform, Has<PhotoMode>), With<PrimaryCamera>>,
    mut player: Query<
        (
            &GlobalTransform,
            &mut Visibility,
            &mut Propagate<RenderLayers>,
            Has<OutOfWorld>,
            &PlayerModifiers,
            Has<HidePlayerAvatar>,
        ),
        With<PrimaryUser>,
    >,
) {
    if let (
        Ok((cam_transform, photo_mode)),
        Ok((player_transform, mut vis, mut layers, is_oow, modifiers, debug_hidden)),
    ) = (camera.single(), player.single_mut())
    {
        #[allow(clippy::collapsible_else_if)]
        if is_oow || modifiers.hide || debug_hidden {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            return;
        } else {
            if *vis != Visibility::Inherited {
                *vis = Visibility::Inherited;
            }
        }

        let distance = (cam_transform.translation()
            - player_transform.translation()
            - Vec3::Y * camera_zoom::FOCUS_HEIGHT)
            .length();

        // the photo camera may pass through the head; the avatar stays whole for the photo
        #[allow(clippy::collapsible_else_if)]
        if distance < 0.5 && !photo_mode {
            layers.0 = layers
                .0
                .clone()
                .with(PRIMARY_AVATAR_LIGHT_LAYER_INDEX)
                .without(0);
        } else {
            layers.0 = layers
                .0
                .clone()
                .with(0)
                .without(PRIMARY_AVATAR_LIGHT_LAYER_INDEX);
        }
    }
}

// turn clipping on/off
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/idnoclip")]
pub(crate) struct NoClipCommand {
    clip: Option<bool>,
}

pub(crate) fn no_clip(
    mut input: ConsoleCommand<NoClipCommand>,
    mut control: ResMut<EngineMovementControl>,
) {
    if let Some(Ok(command)) = input.take() {
        let currently_clipping = !control.suppress_clipping.contains("noclip");
        let new_clipping = command.clip.unwrap_or(!currently_clipping);
        if new_clipping {
            control.suppress_clipping.remove("noclip");
        } else {
            control.suppress_clipping.insert("noclip");
        }
        input.reply_ok(format!("clipping set to {}", new_clipping));
    }
}

// set speed and friction
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/speed")]
pub(crate) struct SpeedCommand {
    walk: f32,
    jog: f32,
    run: f32,
}

pub(crate) fn speed_cmd(
    mut input: ConsoleCommand<SpeedCommand>,
    mut user: Query<&mut PrimaryUser>,
) {
    if let Some(Ok(command)) = input.take() {
        let Ok(mut user) = user.single_mut() else {
            input.reply_failed("player not found");
            return;
        };
        user.run_speed = command.run;
        user.walk_speed = command.walk;
        user.jog_speed = command.jog;
        input.reply_ok(format!(
            "run speed: {}, jog speed: {}, walk speed: {}",
            command.run, command.jog, command.walk
        ));
    }
}

// set jump height, gravity, max fall speed
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/jump")]
pub(crate) struct JumpCommand {
    jump_height: f32,
    run_jump_height: f32,
}

pub(crate) fn jump_cmd(mut input: ConsoleCommand<JumpCommand>, mut user: Query<&mut PrimaryUser>) {
    if let Some(Ok(command)) = input.take() {
        let Ok(mut user) = user.single_mut() else {
            input.reply_failed("player not found");
            return;
        };
        user.jump_height = command.jump_height;
        user.run_jump_height = command.run_jump_height;
        input.reply_ok(format!(
            "jump height: {}, running jump height: {}",
            command.jump_height, command.run_jump_height
        ));
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    /// A debug tool's hide keeps the player's avatar hidden while the player's visibility is set
    /// every frame, and the avatar shows again once the hide is gone.
    #[test]
    fn a_debug_hidden_avatar_stays_hidden() {
        let mut world = World::new();
        world.spawn((
            PrimaryCamera::default(),
            GlobalTransform::from_xyz(0.0, 2.0, 5.0),
        ));
        let player = world
            .spawn((
                PrimaryUser::default(),
                GlobalTransform::default(),
                Visibility::Inherited,
                Propagate(RenderLayers::default()),
                PlayerModifiers::default(),
                HidePlayerAvatar,
            ))
            .id();
        for _ in 0..2 {
            world.run_system_once(manage_player_visibility).unwrap();
            assert_eq!(world.get::<Visibility>(player), Some(&Visibility::Hidden));
        }
        world.entity_mut(player).remove::<HidePlayerAvatar>();
        world.run_system_once(manage_player_visibility).unwrap();
        assert_eq!(
            world.get::<Visibility>(player),
            Some(&Visibility::Inherited)
        );
    }
}
