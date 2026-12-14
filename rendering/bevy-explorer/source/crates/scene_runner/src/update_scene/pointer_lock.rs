use std::marker::PhantomData;

use bevy::{ecs::system::SystemParam, prelude::*, window::PrimaryWindow};
use common::{
    inputs::{Action, CommonInputAction, SystemAction, POINTER_SET},
    structs::{
        ActiveDialog, AppConfig, CameraOverride, ClientWindowFocus, CursorLocks, PhotoMode,
        PrimaryCamera, CAMERA_CURSOR_LOCK,
    },
};
use input_manager::{ClickState, InputManager, InputPriority, InputType, TapOrHold};
use platform::{platform_pointer_is_locked, platform_pointer_lock_requested};

use super::{
    left_drag_pan::{self, Frame, LeftDragPan, Reason},
    pointer_results::{PointerActionTarget, UiPointerTarget},
};
use crate::{
    initialize_scene::SuperUserScene, renderer_context::RendererSceneContext,
    update_world::AddCrdtInterfaceExt, HudFocus, InteractableArea, SceneSets,
};
use dcl_component::{
    proto_components::{
        common::Vector3,
        sdk::components::{PbPointerLock, PbPrimaryPointerInfo, PointerType},
    },
    SceneComponentId, SceneEntityId,
};
use dcl_types::interface::{ComponentPosition, CrdtType};

pub struct PointerLockPlugin;

impl Plugin for PointerLockPlugin {
    fn build(&self, app: &mut App) {
        app.add_crdt_lww_component::<PbPointerLock, PointerLock>(
            SceneComponentId::POINTER_LOCK,
            ComponentPosition::EntityOnly,
        );
        app.add_event::<ExitFullscreenRequest>();
        app.add_systems(Update, update_pointer_lock.in_set(SceneSets::Input));
    }
}

/// The player's Cancel found the cursor already free and nothing above the world to close. On the
/// web the page then leaves fullscreen: there the keyboard lock keeps Escape from the browser, so a
/// first Cancel frees a locked cursor and a second one leaves fullscreen.
#[derive(Event, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExitFullscreenRequest;

#[derive(Component)]
pub struct CumulativePointerDelta {
    pub delta: Vec2,
    pub since: f64,
}

#[derive(Component)]
pub struct PointerLock(PbPointerLock);

impl From<PbPointerLock> for PointerLock {
    fn from(value: PbPointerLock) -> Self {
        Self(value)
    }
}

#[derive(SystemParam)]
pub struct CameraInteractionState<'w, 's> {
    input_manager: InputManager<'w, 's>,
    state: Local<'s, TapOrHold>,
    time: Res<'w, Time>,
    _p: PhantomData<&'s ()>,
}

impl CameraInteractionState<'_, '_> {
    pub fn update(&mut self, action: Action) -> ClickState {
        let edges = self.input_manager.press_edges(action, InputPriority::None);
        self.state.update(self.time.elapsed_secs_f64(), edges)
    }
}

/// What the left-button pan reads besides the input. The pan and the pointer results it reads are
/// absent in a headless app (see `LeftDragPanPlugin`), which then never pans; nor does it track
/// window focus. Public only because `update_pointer_lock`, which other crates order against,
/// takes it; its fields are private.
#[derive(SystemParam)]
pub struct LeftDragCamera<'w, 's> {
    pan: Option<ResMut<'w, LeftDragPan>>,
    ui_target: Option<Res<'w, UiPointerTarget>>,
    action_target: Option<Res<'w, PointerActionTarget>>,
    focus: Option<Res<'w, ClientWindowFocus>>,
    _p: PhantomData<&'s ()>,
}

impl LeftDragCamera<'_, '_> {
    fn is_panning(&self) -> bool {
        self.pan.as_ref().is_some_and(|pan| pan.is_panning())
    }

    fn interrupt(&mut self, reason: Reason) {
        if let Some(pan) = self.pan.as_mut() {
            pan.interrupt(reason);
        }
    }

    /// Advances the pan one frame; returns whether it holds the camera lock. `camera_blocked` is
    /// what the caller knows already stops the pan this frame (a dialog, the camera held by the
    /// right button or a scene, a scene camera, photo mode).
    fn tick(
        &mut self,
        input: &InputManager,
        window: &Window,
        enabled: bool,
        camera_blocked: Option<Reason>,
    ) -> bool {
        if self.pan.is_none() {
            return false;
        }
        let pointer = Action::Scene(CommonInputAction::IaPointer);
        let press = input.just_down(pointer, InputPriority::Scene);
        // read every frame, so a grant during the pan is recorded
        let lock_lost = self
            .pan
            .as_mut()
            .is_some_and(|pan| pan.lock_lost(platform_pointer_is_locked()));

        let blocked = if camera_blocked.is_some() {
            camera_blocked
        } else if self
            .action_target
            .as_ref()
            .is_some_and(|t| t.holds_pointer_drag())
        {
            Some(Reason::SceneDrag)
        } else if self.focus.as_deref() == Some(&ClientWindowFocus::NoFocus) {
            Some(Reason::NoFocus)
        } else if lock_lost {
            Some(Reason::LockLost)
        } else {
            None
        };

        let frame = Frame {
            press,
            held: input.is_button_down(pointer, InputPriority::Scene),
            motion: input.get_analog(POINTER_SET, InputPriority::Scroll),
            enabled,
            // a mouse button or key press gives the page user activation, so a browser refusing
            // its pointer lock ends the pan; a gamepad press does not
            press_activates: press && input.any_button_just_pressed(),
            press_refusal: if press {
                self.press_refusal(window)
            } else {
                None
            },
            blocked,
        };
        self.pan.as_mut().is_some_and(|pan| pan.tick(&frame))
    }

    fn press_refusal(&self, window: &Window) -> Option<Reason> {
        // settled in `PreUpdate`, so it is this frame's, unlike the resolved `PointerTarget`.
        // Scene UI on screen and scene UI drawn in the world both refuse: their content scrolls
        // by dragging without reserving the pointer
        if self
            .ui_target
            .as_ref()
            .is_some_and(|t| t.0.entity().is_some())
        {
            return Some(Reason::OverUi);
        }
        let Some(cursor) = window.cursor_position() else {
            return Some(Reason::NoCursor);
        };
        let margin = left_drag_pan::EDGE_MARGIN;
        let inside = cursor.x >= margin
            && cursor.y >= margin
            && cursor.x <= window.width() - margin
            && cursor.y <= window.height() - margin;
        (!inside).then_some(Reason::NearEdge)
    }
}

pub fn update_pointer_lock(
    mut commands: Commands,
    mut scenes: Query<(
        Entity,
        &mut RendererSceneContext,
        Option<&mut CumulativePointerDelta>,
        Has<SuperUserScene>,
    )>,
    changed_pointer_locks: Query<&PointerLock, Changed<PointerLock>>,
    window: Query<&Window, With<PrimaryWindow>>,
    camera: Query<(&Camera, &GlobalTransform, &PrimaryCamera, Has<PhotoMode>)>,
    mut prev_coords: Local<(Option<Vec2>, Option<Vec2>)>,
    mut locks: ResMut<CursorLocks>,
    config: Res<AppConfig>,
    mut mb_state: CameraInteractionState,
    active_dialog: Option<Res<ActiveDialog>>,
    mut toggle: Local<bool>,
    mut dialog_was_open: Local<bool>,
    interactable_area: Res<InteractableArea>,
    hud_focus: Res<HudFocus>,
    mut left_drag: LeftDragCamera,
    (mut exit_fullscreen, mut cancel_was_held): (EventWriter<ExitFullscreenRequest>, Local<bool>),
) {
    let Ok(window) = window.single() else {
        return;
    };
    let Ok((camera, camera_position, primary, photo_mode)) = camera.single() else {
        return;
    };

    let (constrained_coordinates, unconstrained_coordinates) = if locks.0.contains("pointer") {
        *prev_coords
    } else {
        let real_window_size = Vec2::new(window.width(), window.height());
        let [left, top, right, bottom] = if config.constrain_scene_ui {
            interactable_area.get_or_default(real_window_size.x, real_window_size.y)
        } else {
            Vec4::ZERO
        }
        .to_array();

        let constrained_window_size = real_window_size - Vec2::new(right + left, bottom + top);
        if window.cursor_options.grab_mode == bevy::window::CursorGrabMode::Locked {
            // if pointer locked, just middle
            (
                Some(constrained_window_size / 2.0),
                Some(real_window_size / 2.0),
            )
        } else {
            let window_origin = Vec2::new(left, top);
            (
                window
                    .cursor_position()
                    .map(|cp| (cp - window_origin).clamp(Vec2::ZERO, constrained_window_size)),
                window.cursor_position(),
            )
        }
    };
    *prev_coords = (constrained_coordinates, unconstrained_coordinates);

    // a dialog or HUD surface frees the cursor while it is up, and the toggle is kept so the lock
    // comes back after. while it is up the toggle can be cleared but not set
    let dialog_open = active_dialog.is_some_and(|ad| ad.in_use()) || hud_focus.0;

    // the cursor as the last frame left it: no lock of the camera, a scene's drag or photo mode
    let cursor_was_free = locks.0.is_empty();

    // a scene's focused text field holds Cancel and lets go of it in `defocus` (ui_core) in the
    // frame its Cancel arrives, the pad's Select too, which the keyboard's reservation misses: a
    // Cancel held by anything when the last frame ended only ended that
    let cancel_held = mb_state
        .input_manager
        .priorities()
        .get(InputType::Action(Action::System(SystemAction::Cancel)))
        > InputPriority::None;
    let cancel_was_held = std::mem::replace(&mut *cancel_was_held, cancel_held);

    // Handle mouse input
    let mut state = mb_state.update(Action::System(SystemAction::CameraLock));
    let input_manager = &mb_state.input_manager;
    // read at no reservation: a dialog, a HUD surface or a text field takes Cancel first
    if cursor_was_free
        && !cancel_was_held
        && input_manager.just_down(SystemAction::Cancel, InputPriority::None)
    {
        exit_fullscreen.write(ExitFullscreenRequest);
    }
    if state == ClickState::None
        && (input_manager.just_down(SystemAction::Cancel, InputPriority::None)
            || (!dialog_open && platform_pointer_is_locked() == Some(false)))
        && *toggle
    {
        // override
        state = ClickState::Released;
        *toggle = false;
    }

    if state == ClickState::Clicked {
        *toggle = !*toggle && !dialog_open;
        if *toggle {
            platform_pointer_lock_requested();
        }
    }

    if *dialog_was_open && !dialog_open && *toggle {
        platform_pointer_lock_requested();
    }
    *dialog_was_open = dialog_open;

    // the right button held or toggled already holds the camera: a left press then is a click
    // on the entity under the reticle, never a pan
    let camera_blocked = if dialog_open {
        Some(Reason::Dialog)
    } else if state == ClickState::Held || *toggle {
        Some(Reason::CameraLocked)
    } else if matches!(primary.scene_override, Some(CameraOverride::Cinematic(_))) {
        Some(Reason::Cinematic)
    } else if photo_mode {
        Some(Reason::PhotoMode)
    } else {
        None
    };
    let was_panning = left_drag.is_panning();
    let panning = left_drag.tick(
        input_manager,
        window,
        config.left_drag_camera,
        camera_blocked,
    );
    if panning && !was_panning {
        platform_pointer_lock_requested();
    }

    let mut camera_locked = !dialog_open && (state == ClickState::Held || *toggle || panning);

    for changed_lock in changed_pointer_locks.iter() {
        if dialog_open {
            if !changed_lock.0.is_pointer_locked {
                *toggle = false;
            }
            continue;
        }
        info!("lock updated by scene");
        left_drag.interrupt(Reason::SceneLock);
        *toggle = changed_lock.0.is_pointer_locked;
        if *toggle {
            platform_pointer_lock_requested();
        }
        camera_locked = *toggle;
    }

    if camera_locked {
        locks.0.insert(CAMERA_CURSOR_LOCK);
    } else {
        locks.0.remove(CAMERA_CURSOR_LOCK);
    }

    let pointer_lock = PbPointerLock {
        is_pointer_locked: camera_locked,
    };

    let frame_delta = input_manager.get_analog(POINTER_SET, InputPriority::Scene);

    let ray = unconstrained_coordinates
        .and_then(|coords| camera.viewport_to_world(camera_position, coords).ok())
        .map(|ray| Vector3::world_vec_from_vec3(&ray.direction));

    for (entity, mut context, maybe_pointer_delta, is_super) in scenes.iter_mut() {
        let mut screen_delta = Vec2::ZERO;

        if let Some(mut pointer_delta) = maybe_pointer_delta {
            if context.last_sent == pointer_delta.since {
                pointer_delta.delta += frame_delta;
            } else {
                pointer_delta.delta = frame_delta;
                pointer_delta.since = context.last_sent;
            };
            screen_delta += pointer_delta.delta;
        } else {
            commands.entity(entity).try_insert(CumulativePointerDelta {
                delta: frame_delta,
                since: context.last_sent,
            });
        }

        let pointer_info = PbPrimaryPointerInfo {
            pointer_type: Some(PointerType::PotMouse as i32),
            screen_coordinates: if is_super {
                unconstrained_coordinates
            } else {
                constrained_coordinates
            }
            .map(Into::into),
            screen_delta: Some(screen_delta.into()),
            world_ray_direction: ray,
        };

        context.update_crdt_if_different(
            SceneComponentId::PRIMARY_POINTER_INFO,
            CrdtType::LWW_ENT,
            SceneEntityId::ROOT,
            &pointer_info,
        );

        context.update_crdt_if_different(
            SceneComponentId::POINTER_LOCK,
            CrdtType::LWW_ENT,
            SceneEntityId::CAMERA,
            &pointer_lock,
        );
    }
}

#[cfg(test)]
mod tests {
    use bevy::{math::FloatOrd, platform::collections::HashSet};
    use common::{
        inputs::{InputIdentifier, InputMap},
        structs::PointerTargetType,
    };
    use dcl_types::SceneId;
    use input_manager::{CumulativeAxisData, InputPriorities, InputType};
    use prost::Message;
    use scene_material::SceneBounds;

    use super::*;
    use crate::update_scene::{
        left_drag_pan::Phase,
        pointer_results::{
            ActionCandidateMode, PointerTargetInfo, PressCapture, UiPointerTargetValue,
        },
    };
    use dcl_component::proto_components::sdk::components::common::InputAction;

    /// The pointer moves one pixel to the right a frame while this key is down.
    const MOTION_KEY: KeyCode = KeyCode::KeyL;

    struct Rig {
        app: App,
        scene: Entity,
    }

    impl Rig {
        fn new(setting_on: bool) -> Self {
            let mut app = App::new();
            let mut map = InputMap::default();
            map.inputs.insert(
                Action::System(SystemAction::PointerRight),
                vec![InputIdentifier::Key(MOTION_KEY)],
            );
            app.insert_resource(map)
                .init_resource::<Time>()
                .init_resource::<ButtonInput<MouseButton>>()
                .init_resource::<ButtonInput<KeyCode>>()
                .init_resource::<CumulativeAxisData>()
                .init_resource::<InputPriorities>()
                .init_resource::<CursorLocks>()
                .insert_resource(AppConfig {
                    left_drag_camera: setting_on,
                    ..Default::default()
                })
                .init_resource::<InteractableArea>()
                .init_resource::<HudFocus>()
                .init_resource::<LeftDragPan>()
                .init_resource::<UiPointerTarget>()
                .init_resource::<PointerActionTarget>()
                .add_event::<ExitFullscreenRequest>()
                .add_systems(Update, update_pointer_lock);
            let mut window = Window::default();
            window.set_cursor_position(Some(Vec2::new(400.0, 300.0)));
            app.world_mut().spawn((window, PrimaryWindow));
            app.world_mut().spawn((
                Camera::default(),
                GlobalTransform::default(),
                PrimaryCamera::default(),
            ));
            let scene = app
                .world_mut()
                .spawn(RendererSceneContext::new(
                    SceneId::DUMMY,
                    "hash".to_owned(),
                    "storage_root".to_owned(),
                    false,
                    0,
                    "title".to_owned(),
                    IVec2::ZERO,
                    HashSet::from_iter([IVec2::ZERO]),
                    vec![],
                    SceneBounds::default(),
                    vec![],
                    Entity::PLACEHOLDER,
                    0.,
                    false,
                    "sdk7",
                    false,
                    false,
                ))
                .id();
            Self { app, scene }
        }

        /// One frame with the edges the held state implies, then the edges cleared as bevy does.
        fn frame(&mut self) {
            self.app.update();
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .clear();
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
        }

        fn press(&mut self, button: MouseButton) {
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(button);
        }

        fn release(&mut self, button: MouseButton) {
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .release(button);
        }

        /// A right click as two frames see it: the press, then the release.
        fn right_click(&mut self) {
            self.press(MouseButton::Right);
            self.frame();
            self.release(MouseButton::Right);
            self.frame();
        }

        /// Moves the frame clock on, as a frame that took this long does for the next one.
        fn advance(&mut self, millis: u64) {
            self.app
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(millis));
        }

        fn move_pointer(&mut self, moving: bool) {
            let mut keys = self.app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            if moving {
                keys.press(MOTION_KEY);
            } else {
                keys.release(MOTION_KEY);
            }
        }

        /// Presses left and drags for three frames: the pan has started when it will.
        fn drag(&mut self) {
            self.press(MouseButton::Left);
            self.frame();
            self.move_pointer(true);
            self.frame();
            self.frame();
        }

        fn camera_locked(&self) -> bool {
            self.app
                .world()
                .resource::<CursorLocks>()
                .0
                .contains(CAMERA_CURSOR_LOCK)
        }

        fn crdt_lock(&self) -> bool {
            let context = self.app.world().get::<RendererSceneContext>(self.scene);
            let entry = context
                .unwrap()
                .crdt_store
                .lww
                .get(&SceneComponentId::POINTER_LOCK)
                .and_then(|state| state.last_write.get(&SceneEntityId::CAMERA))
                .expect("the lock is always written");
            PbPointerLock::decode(entry.data.as_slice())
                .unwrap()
                .is_pointer_locked
        }

        fn phase(&self) -> Phase {
            self.app.world().resource::<LeftDragPan>().phase()
        }

        /// A tap of the cancel key (Escape by default) as two frames see it.
        fn cancel(&mut self) {
            let escape = KeyCode::Escape;
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(escape);
            self.frame();
            self.app
                .world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(escape);
            self.frame();
        }

        /// The requests to leave fullscreen since the last call.
        fn exit_requests(&mut self) -> usize {
            self.app
                .world_mut()
                .resource_mut::<Events<ExitFullscreenRequest>>()
                .drain()
                .count()
        }

        fn set_scene_lock(&mut self, locked: bool) {
            self.app.world_mut().spawn(PointerLock(PbPointerLock {
                is_pointer_locked: locked,
            }));
        }
    }

    #[test]
    fn setting_off_left_drag_changes_nothing() {
        let mut rig = Rig::new(false);
        rig.drag();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
        assert_eq!(rig.phase(), Phase::Idle);
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(!rig.camera_locked());
    }

    #[test]
    fn a_drag_holds_the_camera_lock_until_release() {
        let mut rig = Rig::new(true);
        rig.drag();
        assert!(rig.camera_locked() && rig.crdt_lock());
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
        assert_eq!(rig.phase(), Phase::Idle);
    }

    #[test]
    fn a_release_without_an_up_edge_drops_the_lock() {
        let mut rig = Rig::new(true);
        rig.drag();
        assert!(rig.camera_locked());
        // the button let go outside the window: it reads as up, with no `just_released` edge
        rig.app
            .world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .reset(MouseButton::Left);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
        assert_eq!(rig.phase(), Phase::Idle);
    }

    #[test]
    fn a_click_without_motion_never_locks() {
        let mut rig = Rig::new(true);
        rig.press(MouseButton::Left);
        rig.frame();
        assert!(!rig.camera_locked());
        rig.frame();
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
    }

    #[test]
    fn a_locked_cursor_does_not_pan() {
        let mut rig = Rig::new(true);
        rig.right_click();
        assert!(rig.camera_locked(), "a right click toggles the lock on");
        rig.drag();
        assert_eq!(rig.phase(), Phase::Spent);
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(rig.camera_locked(), "the toggle is still held");
    }

    #[test]
    fn the_right_button_and_the_pan_both_hold_the_lock() {
        let mut rig = Rig::new(true);
        rig.drag();
        rig.press(MouseButton::Right);
        rig.frame();
        // held longer than a click, so releasing it does not toggle the lock
        rig.advance(300);
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(rig.camera_locked(), "the right button still holds it");
        rig.release(MouseButton::Right);
        rig.frame();
        rig.frame();
        assert!(!rig.camera_locked());
    }

    #[test]
    fn a_scene_lock_mid_drag_outlives_the_release() {
        let mut rig = Rig::new(true);
        rig.drag();
        rig.set_scene_lock(true);
        rig.frame();
        assert_eq!(rig.phase(), Phase::Spent);
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(rig.camera_locked() && rig.crdt_lock());
    }

    #[test]
    fn a_scene_unlock_mid_drag_ends_the_pan() {
        let mut rig = Rig::new(true);
        rig.drag();
        rig.set_scene_lock(false);
        rig.frame();
        assert!(!rig.camera_locked());
        rig.frame();
        assert!(!rig.camera_locked(), "the button still down does nothing");
        assert_eq!(rig.phase(), Phase::Spent);
    }

    #[test]
    fn a_dialog_mid_drag_ends_the_pan_for_good() {
        let mut rig = Rig::new(true);
        rig.drag();
        // as `SetUiFocus` does: the HUD surface takes all input at the UI level
        rig.app.world_mut().resource_mut::<HudFocus>().0 = true;
        rig.app
            .world_mut()
            .resource_mut::<InputPriorities>()
            .reserve(InputType::All, InputPriority::Ui);
        rig.frame();
        assert!(!rig.camera_locked());
        rig.app.world_mut().resource_mut::<HudFocus>().0 = false;
        rig.app
            .world_mut()
            .resource_mut::<InputPriorities>()
            .release(InputType::All, InputPriority::Ui);
        rig.frame();
        rig.frame();
        assert!(
            !rig.camera_locked(),
            "closing it with the button down does not resume"
        );
        rig.release(MouseButton::Left);
        rig.frame();
        assert_eq!(rig.phase(), Phase::Idle);
    }

    #[test]
    fn a_scene_drag_wins_over_the_pan() {
        let mut rig = Rig::new(true);
        rig.press(MouseButton::Left);
        rig.frame();
        let info = PointerTargetInfo {
            container: Entity::PLACEHOLDER,
            mesh_name: None,
            distance: FloatOrd(1.0),
            camera_distance: FloatOrd(1.0),
            in_scene: true,
            position: None,
            normal: None,
            face: None,
            ty: PointerTargetType::World,
            screen_space: false,
        };
        rig.app
            .world_mut()
            .resource_mut::<PointerActionTarget>()
            .capture_for_test(
                InputAction::IaPointer,
                PressCapture {
                    info,
                    mode: ActionCandidateMode::Cursor,
                    lock: false,
                },
            );
        rig.move_pointer(true);
        rig.frame();
        rig.frame();
        assert!(!rig.camera_locked());
        assert_eq!(rig.phase(), Phase::Spent);
    }

    #[test]
    fn a_press_near_the_edge_never_pans() {
        let mut rig = Rig::new(true);
        let mut window = rig
            .app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        window
            .single_mut(rig.app.world_mut())
            .unwrap()
            .set_cursor_position(Some(Vec2::new(4.0, 300.0)));
        rig.drag();
        assert!(!rig.camera_locked());
        assert_eq!(rig.phase(), Phase::Spent);
    }

    #[test]
    fn a_press_on_scene_ui_never_pans() {
        for ui in [
            UiPointerTargetValue::Primary(Entity::PLACEHOLDER, None),
            UiPointerTargetValue::World(Entity::PLACEHOLDER, None),
        ] {
            let mut rig = Rig::new(true);
            rig.app.world_mut().resource_mut::<UiPointerTarget>().0 = ui.clone();
            rig.drag();
            assert!(!rig.camera_locked(), "{ui:?}");
            assert_eq!(
                rig.app.world().resource::<LeftDragPan>().last_reason(),
                Some(Reason::OverUi),
                "{ui:?}"
            );
        }
    }

    #[test]
    fn a_press_without_a_cursor_position_never_pans() {
        let mut rig = Rig::new(true);
        let mut window = rig
            .app
            .world_mut()
            .query_filtered::<&mut Window, With<PrimaryWindow>>();
        window
            .single_mut(rig.app.world_mut())
            .unwrap()
            .set_cursor_position(None);
        rig.drag();
        assert!(!rig.camera_locked());
        assert_eq!(rig.phase(), Phase::Spent);
        assert_eq!(
            rig.app.world().resource::<LeftDragPan>().last_reason(),
            Some(Reason::NoCursor)
        );
    }

    #[test]
    fn a_headless_app_without_the_pan_never_pans() {
        let mut rig = Rig::new(true);
        rig.app.world_mut().remove_resource::<LeftDragPan>();
        rig.drag();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
    }

    #[test]
    fn a_left_drag_while_the_right_button_is_held_is_not_a_pan() {
        let mut rig = Rig::new(true);
        rig.press(MouseButton::Right);
        rig.frame();
        assert!(rig.camera_locked(), "the right button holds the camera");
        rig.drag();
        assert_eq!(rig.phase(), Phase::Spent);
        assert_eq!(
            rig.app.world().resource::<LeftDragPan>().last_reason(),
            Some(Reason::CameraLocked)
        );
        rig.release(MouseButton::Left);
        rig.frame();
        assert!(rig.camera_locked(), "the right button still holds it");
        assert_eq!(rig.phase(), Phase::Idle);
    }

    #[test]
    fn a_right_click_within_one_frame_frees_a_locked_cursor() {
        let mut rig = Rig::new(true);
        rig.right_click();
        assert!(rig.camera_locked(), "a right click toggles the lock on");
        rig.frame();
        // both edges arrive together, as they do after a frame longer than the click
        rig.press(MouseButton::Right);
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
        rig.frame();
        assert!(!rig.camera_locked(), "nothing is left held");
        rig.right_click();
        assert!(rig.camera_locked(), "the next click is read as a click");
    }

    #[test]
    fn a_right_click_within_one_frame_locks_a_free_cursor() {
        let mut rig = Rig::new(true);
        rig.press(MouseButton::Right);
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(
            rig.camera_locked() && rig.crdt_lock(),
            "the click toggles the lock on"
        );
        rig.frame();
        rig.frame();
        rig.right_click();
        assert!(
            !rig.camera_locked(),
            "the first click after it frees the cursor"
        );
    }

    #[test]
    fn a_right_press_in_the_frame_after_a_click_is_the_next_click() {
        let mut rig = Rig::new(true);
        // a fast double click: the first within one frame, the second pressed in the next
        rig.press(MouseButton::Right);
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(rig.camera_locked(), "the first click toggles the lock on");
        rig.right_click();
        assert!(
            !rig.camera_locked() && !rig.crdt_lock(),
            "the second click toggles it off"
        );
    }

    #[test]
    fn a_right_button_let_go_and_pressed_again_in_one_frame_is_two_clicks() {
        let mut rig = Rig::new(true);
        rig.press(MouseButton::Right);
        rig.frame();
        // a fast double click at a low frame rate: one frame brings the first release and the
        // second press
        rig.release(MouseButton::Right);
        rig.press(MouseButton::Right);
        rig.frame();
        assert!(rig.camera_locked(), "the first click toggles the lock on");
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(
            !rig.camera_locked() && !rig.crdt_lock(),
            "the second click toggles it off"
        );
    }

    #[test]
    fn a_click_released_after_a_long_frame_frees_a_locked_cursor() {
        let mut rig = Rig::new(true);
        rig.right_click();
        assert!(rig.camera_locked(), "a right click toggles the lock on");
        rig.frame();
        rig.press(MouseButton::Right);
        rig.frame();
        // the frame that saw the press took 400 ms, so the release is seen that much later
        rig.advance(400);
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
    }

    #[test]
    fn a_button_seen_down_past_the_click_time_is_a_hold() {
        let mut rig = Rig::new(true);
        // from a free cursor: the camera is held while the button is down, and no longer
        rig.press(MouseButton::Right);
        rig.frame();
        assert!(rig.camera_locked(), "the held button holds the camera");
        rig.advance(300);
        rig.frame();
        rig.release(MouseButton::Right);
        rig.frame();
        assert!(!rig.camera_locked() && !rig.crdt_lock());
        rig.frame();
        assert!(!rig.camera_locked(), "the hold did not toggle the lock on");

        // from a locked cursor: the hold leaves the lock on
        rig.right_click();
        assert!(rig.camera_locked(), "a right click toggles the lock on");
        rig.frame();
        rig.press(MouseButton::Right);
        rig.frame();
        rig.advance(300);
        rig.frame();
        rig.release(MouseButton::Right);
        rig.frame();
        rig.frame();
        assert!(rig.camera_locked(), "the hold did not toggle the lock off");
    }
    #[test]
    fn a_cancel_with_the_cursor_free_asks_to_leave_fullscreen() {
        let mut rig = Rig::new(false);
        rig.cancel();
        assert_eq!(rig.exit_requests(), 1);
    }

    #[test]
    fn a_cancel_frees_a_locked_cursor_first_and_the_next_leaves_fullscreen() {
        let mut rig = Rig::new(false);
        rig.right_click();
        assert!(rig.camera_locked(), "a right click toggles the lock on");
        rig.frame();
        rig.cancel();
        assert!(!rig.camera_locked(), "the first cancel frees the cursor");
        assert_eq!(rig.exit_requests(), 0, "and stays in fullscreen");
        rig.cancel();
        assert_eq!(rig.exit_requests(), 1, "the second one leaves it");
    }

    #[test]
    fn a_cancel_a_hud_surface_takes_does_not_leave_fullscreen() {
        let mut rig = Rig::new(false);
        rig.app.world_mut().resource_mut::<HudFocus>().0 = true;
        rig.app
            .world_mut()
            .resource_mut::<InputPriorities>()
            .reserve(InputType::All, InputPriority::Ui);
        rig.cancel();
        assert_eq!(rig.exit_requests(), 0);
    }

    #[test]
    fn a_cancel_that_ends_a_text_fields_focus_does_not_leave_fullscreen() {
        let mut rig = Rig::new(false);
        // the focus code that holds Cancel while a scene's text field has the focus and lets go
        // of it as the press that ends the focus arrives (a pad's Select passes the keyboard's
        // reservation)
        rig.app.add_plugins(ui_core::focus::FocusPlugin);
        rig.app.world_mut().spawn(ui_core::focus::Focus);
        rig.frame();
        rig.cancel();
        assert!(
            rig.app
                .world_mut()
                .query::<&ui_core::focus::Focus>()
                .iter(rig.app.world())
                .next()
                .is_none(),
            "the cancel ended the focus"
        );
        assert_eq!(rig.exit_requests(), 0, "and only that");
        rig.cancel();
        assert_eq!(rig.exit_requests(), 1, "the next one leaves fullscreen");
    }
}
