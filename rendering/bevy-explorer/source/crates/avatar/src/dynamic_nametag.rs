use bevy::{
    ecs::query::QueryData,
    math::{FloatOrd, Mat3A, Vec3A},
    prelude::*,
};
use common::{
    inputs::SystemAction,
    sets::{PostUpdateSets, SceneSets},
    structs::{
        AttachPoints, AvatarDynamicState, MoveKind, PhotoMode, PlayerModifiers, PrimaryCamera,
        PrimaryUser,
    },
};
use comms::BlockedOrBanned;
use input_manager::{InputManager, InputPriority};

use crate::{ghost::AvatarGhost, BeyondMaxAvatars};
use bevy_console::ConsoleCommand;
use console::DoAddConsoleCommand;

/// where the nametag sits while a player's ghost stands in for their avatar
const GHOST_NAMETAG_HEIGHT: f32 = 2.0;
/// the gap between the top of what a player wears and their nametag
const HEAD_OFFSET_BUFFER: f32 = 0.025;
/// a measured offset above this is taken for a broken model, and replaced
const HEAD_OFFSET_MAX: f32 = 2.0;
const HEAD_OFFSET_BOUNDED: f32 = 1.0;
/// the least a head reaches above its bone
const HEAD_TOP_MIN: f32 = 0.1;
/// the offset of an avatar whose meshes gave no bounds
const HEAD_OFFSET_DEFAULT: f32 = 0.4;
/// an avatar scaled below this on an axis is scaled to nothing
const SCALE_MIN: f32 = 1e-6;
/// how much higher the nametag sits over a glider
const GLIDE_OFFSET: f32 = 0.8;

pub struct DynamicNametagPlugin;

impl Plugin for DynamicNametagPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            dynamic_nametag_position.in_set(PostUpdateSets::Nametag),
        );

        app.insert_resource(NametagsVisible(true))
            .add_systems(Update, toggle_nametags_on_key.in_set(SceneSets::Input))
            .add_console_command::<Nametags, _>(nametags_command);
    }
}

/// Visibility of the nametags; the nametags key flips it, and the value stays until the next
/// flip.
#[derive(Resource)]
pub struct NametagsVisible(pub bool);

/// The nametags key, whose only reader this is. In the world it is read at the scenes' level, so
/// a key typed into a text field, or pressed under a HUD page, popup or the lobby, flips nothing.
/// In photo mode the HUD holds every input at its own level for the overlay, so the key is read
/// at that level there.
fn toggle_nametags_on_key(
    input_manager: InputManager,
    photo_mode: Query<(), (With<PrimaryCamera>, With<PhotoMode>)>,
    mut visible: ResMut<NametagsVisible>,
) {
    let level = if photo_mode.is_empty() {
        InputPriority::Scene
    } else {
        InputPriority::Ui
    };
    if input_manager.just_down(SystemAction::HideNames, level) {
        visible.0 = !visible.0;
    }
}

/// Read or set visibility of the nametags.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/nametags")]
struct Nametags {
    visible: Option<bool>,
}

fn nametags_command(mut cmd: ConsoleCommand<Nametags>, mut visible: ResMut<NametagsVisible>) {
    let Some(Ok(request)) = cmd.take() else {
        return;
    };
    if let Some(value) = request.visible {
        visible.0 = value;
    }
    cmd.reply_ok(serde_json::json!({"visible": visible.0}).to_string());
}

/// On an avatar: how far above the head bone their nametag sits, clear of what they wear, in
/// the avatar's own units (metres at a scale of one). It is there while the avatar has a body
/// it was measured on.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct NametagHeadOffset(pub f32);

impl NametagHeadOffset {
    /// From how far the avatar's meshes reach above the head bone, in the avatar's units. A
    /// reach that doesn't clear a bare head is not a measurement of one: the default stands in.
    pub fn above_head(top: f32) -> Self {
        let offset = top + HEAD_OFFSET_BUFFER;
        Self(if !offset.is_finite() || top < HEAD_TOP_MIN {
            HEAD_OFFSET_DEFAULT
        } else if offset <= HEAD_OFFSET_MAX {
            offset
        } else {
            HEAD_OFFSET_BOUNDED
        })
    }
}

/// How high above the avatar's root its nametag goes, in the avatar's units: over the head, or
/// over whichever of the toes and hips an animation has lifted above it. `head_scale` is the
/// head bone's own scale, which enlarges what the head wears with it.
fn nametag_height(head: f32, head_scale: f32, others: [f32; 3], offset: f32, gliding: bool) -> f32 {
    let other = others.into_iter().map(FloatOrd).max().map_or(head, |y| y.0);
    let height = if head >= other {
        head + offset * head_scale
    } else {
        other + offset
    };
    if gliding {
        height + GLIDE_OFFSET
    } else {
        height
    }
}

/// What of a player decides whether anything shows over their head. The nametag and the
/// reactions both ask it, so an avatar hidden for one is hidden for the other.
#[derive(QueryData)]
pub(crate) struct Overhead {
    is_local: Has<PrimaryUser>,
    beyond_max: Has<BeyondMaxAvatars>,
    blocked: Has<BlockedOrBanned>,
    modifiers: Option<&'static PlayerModifiers>,
    drawn: Option<&'static InheritedVisibility>,
}

impl OverheadItem<'_> {
    pub(crate) fn is_local(&self) -> bool {
        self.is_local
    }

    /// Whether the space over the player's head is one to draw in: nametags are on, and the
    /// avatar, standing at `avatar`, is not one too many, blocked, hidden or scaled to
    /// nothing, nor the local player's own seen through their eyes (`first_person`).
    pub(crate) fn shows(
        &self,
        visible: &NametagsVisible,
        avatar: &GlobalTransform,
        first_person: bool,
    ) -> bool {
        visible.0
            && !self.beyond_max
            && !self.blocked
            && !self.modifiers.is_some_and(|modifiers| modifiers.hide)
            // a scene hides its avatars by their visibility, their parents' or a scale of
            // nothing
            && self.drawn.is_none_or(|drawn| drawn.get())
            && avatar_units(avatar).is_some()
            && !(self.is_local && first_person)
    }
}

/// An avatar's height scale, and the way from the world's axes back to the avatar's own. A
/// scene can scale, turn and tilt an avatar: heights are the world's, straight up, counted in
/// the avatar's units, so the offsets grow and shrink with it, and the anchor, the avatar's
/// child, takes what is placed in the world back through the avatar's whole transform. An
/// avatar scaled to nothing has no such way back, and no place for a nametag.
pub(crate) fn avatar_units(avatar: &GlobalTransform) -> Option<(f32, Mat3A)> {
    let to_world = avatar.affine().matrix3;
    // a scale of nothing reaches here as a sliver, on any of the axes
    let scales = axis_scales(avatar);
    let to_avatar = to_world.inverse();
    (scales.into_iter().all(|scale| scale > SCALE_MIN) && to_avatar.is_finite())
        .then_some((scales[1], to_avatar))
}

fn axis_scales(avatar: &GlobalTransform) -> [f32; 3] {
    let to_world = avatar.affine().matrix3;
    [to_world.x_axis, to_world.y_axis, to_world.z_axis].map(Vec3A::length)
}

/// The least an avatar's transform scales any of its axes by; `None` for an avatar scaled to
/// nothing.
pub(crate) fn smallest_scale(avatar: &GlobalTransform) -> Option<f32> {
    let smallest = axis_scales(avatar).into_iter().map(FloatOrd).min()?.0;
    (smallest > SCALE_MIN).then_some(smallest)
}

pub(crate) fn dynamic_nametag_position(
    players: Query<(
        &AttachPoints,
        Option<&AvatarGhost>,
        Option<&NametagHeadOffset>,
        Option<&AvatarDynamicState>,
    )>,
    mut transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    global_transforms: Query<&GlobalTransform>,
) {
    for (attach_points, ghost, head_offset, dynamic_state) in &players {
        let Ok(position_gt) = global_transforms.get(attach_points.position) else {
            continue;
        };
        let origin = position_gt.translation();
        let Some((scale, to_avatar)) = avatar_units(position_gt) else {
            continue;
        };
        let head_position = global_transforms
            .get(attach_points.head)
            .unwrap_or(position_gt)
            .translation();
        let height_of = |point: Entity| {
            global_transforms
                .get(point)
                .map_or(0.0, |gt| (gt.translation().y - origin.y) / scale)
        };

        // the head attach point only reaches the head once the avatar is built; the ghost stands
        // in for it at a fixed height until then
        let height = if ghost.is_some_and(AvatarGhost::showing) {
            GHOST_NAMETAG_HEIGHT
        } else {
            // the attach point hangs off the head bone once the avatar is built
            let head_scale = parents
                .get(attach_points.head)
                .ok()
                .and_then(|parent| transforms.get(parent.parent()).ok())
                .map_or(1.0, |bone| bone.scale.y);
            nametag_height(
                height_of(attach_points.head),
                head_scale,
                [
                    attach_points.left_toe_base,
                    attach_points.right_toe_base,
                    attach_points.hip,
                ]
                .map(height_of),
                head_offset.map_or(HEAD_OFFSET_DEFAULT, |offset| offset.0),
                dynamic_state.is_some_and(|state| state.move_kind == MoveKind::Glide),
            )
        };

        let Ok(mut nametag_transform) = transforms.get_mut(attach_points.nametag) else {
            continue;
        };
        nametag_transform.translation = to_avatar
            * Vec3::new(
                head_position.x - origin.x,
                height * scale,
                head_position.z - origin.z,
            );
    }
}

#[cfg(test)]
mod tests {
    use common::inputs::{Action, InputIdentifier, InputMap};
    use input_manager::{CumulativeAxisData, InputPriorities, InputType};

    use super::*;

    /// The nametags key's system over the default bindings, with the nametags showing.
    fn key_app() -> App {
        let mut app = App::new();
        app.init_resource::<InputMap>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<CumulativeAxisData>()
            .init_resource::<InputPriorities>()
            .insert_resource(NametagsVisible(true))
            .add_systems(Update, toggle_nametags_on_key);
        app
    }

    /// `key` goes down, is held for a frame and comes up; whether the nametags show after it.
    fn tap(app: &mut App, key: KeyCode) -> bool {
        for step in [Some(true), None, Some(false)] {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear();
            match step {
                Some(true) => keys.press(key),
                Some(false) => keys.release(key),
                None => {}
            }
            app.update();
        }
        app.world().resource::<NametagsVisible>().0
    }

    #[test]
    fn the_nametags_key_hides_the_nametags_and_shows_them_again() {
        let mut app = key_app();
        // one flip for the press, none for the frames the key is held or comes up
        assert!(!tap(&mut app, KeyCode::KeyN));
        assert!(tap(&mut app, KeyCode::KeyN));
        // a key of another action
        assert!(tap(&mut app, KeyCode::KeyU));
    }

    #[test]
    fn a_key_typed_into_a_field_or_pressed_under_a_page_flips_nothing() {
        for (ty, level) in [
            (InputType::Keyboard, InputPriority::TextEntry),
            (InputType::Keyboard, InputPriority::UiText),
            (InputType::All, InputPriority::Ui),
        ] {
            let mut app = key_app();
            app.world_mut()
                .resource_mut::<InputPriorities>()
                .reserve(ty, level);
            assert!(tap(&mut app, KeyCode::KeyN), "{ty:?} held at {level:?}");
            app.world_mut()
                .resource_mut::<InputPriorities>()
                .release(ty, level);
            assert!(!tap(&mut app, KeyCode::KeyN), "{ty:?} released");
        }
    }

    #[test]
    fn photo_mode_reads_the_nametags_key_under_the_hold_of_its_overlay() {
        let mut app = key_app();
        let camera = app
            .world_mut()
            .spawn((PrimaryCamera::default(), PhotoMode))
            .id();
        // opened with nothing holding the input, as from the console: one flip for a press
        assert!(!tap(&mut app, KeyCode::KeyN));
        assert!(tap(&mut app, KeyCode::KeyN));

        // the overlay's hold leaves the key working
        app.world_mut()
            .resource_mut::<InputPriorities>()
            .reserve(InputType::All, InputPriority::Ui);
        assert!(!tap(&mut app, KeyCode::KeyN));

        // closing photo mode keeps what the key left, and a hold that outlasts it blocks the key
        // as a page's does
        app.world_mut().entity_mut(camera).remove::<PhotoMode>();
        app.update();
        assert!(!app.world().resource::<NametagsVisible>().0);
        assert!(!tap(&mut app, KeyCode::KeyN));
        app.world_mut()
            .resource_mut::<InputPriorities>()
            .release(InputType::All, InputPriority::Ui);
        assert!(tap(&mut app, KeyCode::KeyN));
    }

    #[test]
    fn a_key_typed_into_a_field_in_photo_mode_flips_nothing() {
        let mut app = key_app();
        app.world_mut().spawn((PrimaryCamera::default(), PhotoMode));
        app.world_mut()
            .resource_mut::<InputPriorities>()
            .reserve(InputType::Keyboard, InputPriority::UiText);
        assert!(tap(&mut app, KeyCode::KeyN));
    }

    #[test]
    fn a_rebound_nametags_key_is_the_one_that_flips() {
        let mut app = key_app();
        app.world_mut().resource_mut::<InputMap>().inputs.insert(
            Action::System(SystemAction::HideNames),
            vec![InputIdentifier::Key(KeyCode::F8)],
        );
        assert!(tap(&mut app, KeyCode::KeyN));
        assert!(!tap(&mut app, KeyCode::F8));
    }

    #[test]
    fn the_offset_clears_what_the_avatar_wears() {
        assert_eq!(
            NametagHeadOffset::above_head(0.3).0,
            0.3 + HEAD_OFFSET_BUFFER
        );
        // a model reaching absurdly high is not followed
        assert_eq!(NametagHeadOffset::above_head(5.0).0, HEAD_OFFSET_BOUNDED);
        // no meshes measured, or nothing that reaches over the head
        for unmeasured in [f32::NEG_INFINITY, f32::NAN, -1.4, 0.02] {
            assert_eq!(
                NametagHeadOffset::above_head(unmeasured).0,
                HEAD_OFFSET_DEFAULT
            );
        }
    }

    #[test]
    fn a_scaled_avatar_keeps_its_nametag_over_its_head() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TransformPlugin))
            .add_systems(PostUpdate, dynamic_nametag_position);
        let world = app.world_mut();
        let attach_points = AttachPoints::new(&mut world.commands());
        world.flush();
        let (head, nametag) = (attach_points.head, attach_points.nametag);
        let avatar = world
            .spawn((
                Transform::from_xyz(3.0, 1.0, -2.0).with_scale(Vec3::splat(1.5)),
                NametagHeadOffset(0.3),
            ))
            .add_children(&attach_points.entities())
            .insert(attach_points)
            .id();
        // a built avatar: the head attach point hangs off the head bone
        let bone = world
            .spawn((Transform::from_xyz(0.0, 1.6, 0.0), ChildOf(avatar)))
            .id();
        world.entity_mut(head).insert(ChildOf(bone));
        // once to propagate the transforms, once to read them
        app.update();
        app.update();

        // the anchor is the avatar's child: it stays in the avatar's units, scaled with it
        let anchor = app.world().get::<Transform>(nametag).unwrap().translation;
        assert!(
            (anchor - Vec3::new(0.0, 1.9, 0.0)).length() < 1e-4,
            "{anchor}"
        );

        // turned, tilted and stretched: the tag stays straight over the head in the world, by
        // the offset at the avatar's height scale
        let stretched = Transform::from_xyz(3.0, 1.0, -2.0)
            .with_rotation(Quat::from_euler(EulerRot::YXZ, 1.0, 0.4, 0.0))
            .with_scale(Vec3::new(0.5, 2.0, 3.0));
        app.world_mut().entity_mut(avatar).insert(stretched);
        app.update();
        app.update();
        let world = |entity| {
            app.world()
                .get::<GlobalTransform>(entity)
                .unwrap()
                .translation()
        };
        let over_head = world(nametag) - world(head);
        assert!(
            (over_head - Vec3::new(0.0, 0.3 * 2.0, 0.0)).length() < 1e-3,
            "{over_head}"
        );
    }

    #[test]
    fn the_nametag_follows_the_highest_of_head_toes_and_hips() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
        // standing: over the head, by the scaled offset
        assert!(close(
            nametag_height(1.6, 1.0, [0.1, 0.1, 0.9], 0.3, false),
            1.9
        ));
        assert!(close(
            nametag_height(1.6, 2.0, [0.1, 0.1, 0.9], 0.3, false),
            2.2
        ));
        // a handstand: over the toes, by the unscaled offset
        assert!(close(
            nametag_height(0.2, 2.0, [1.7, 1.5, 0.9], 0.3, false),
            2.0
        ));
        // gliding lifts it over the glider
        assert!(close(
            nametag_height(1.6, 1.0, [0.1, 0.1, 0.9], 0.3, true),
            1.9 + GLIDE_OFFSET
        ));
    }
}
