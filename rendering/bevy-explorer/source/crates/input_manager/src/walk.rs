//! Walking. A tap of the walk key (`IaWalk`) toggles it and a hold walks while the key is down,
//! as a right-button tap toggles the camera lock. A player can then tap the key and press forward
//! without forming the chord the key makes with it (Ctrl+W closes the browser tab).
//!
//! Scenes see the result as the key: [`WalkToggle::started`] and [`WalkToggle::stopped`] are
//! `IaWalk` going down and up in a scene's root events (scene_runner's `send_action_events`), so
//! they show it held while walking is toggled on. [`InputManager::scene_edges`] reports the key
//! itself: an entity's pointer events hear the key go down and up, as any button's,
//! so a press an entity captures ends with the key. The SDK's `isPressed` takes the latest down or
//! up from the root and the entities together, so in a scene with an entity that listens for the
//! key's up, a tap's up reads it let go while walking stays on, and a hold's down and up reach the
//! scene twice, at the root and at the entity. Unbinding the key stops walking. Photo mode reads
//! the key itself: its camera slows while the key is held, not while walking is toggled on.

use bevy::prelude::*;
use common::inputs::CommonInputAction;

use crate::{
    tap_or_hold::{ClickState, PressEdges, TapOrHold},
    InputManager, InputPriority,
};

/// The level the walk key is read at: the level scenes read it at, so whatever holds input above
/// scenes keeps the key from the toggle as it keeps it from scenes. A HUD surface (a menu, photo
/// mode) or a text field (Ctrl+C typed in chat) neither toggles walking nor sends scenes the
/// walk key; walking toggled on before stays on. Photo mode still slows its camera while the key
/// is held: it reads the key at its own level, never the toggle.
const WALK_PRIORITY: InputPriority = InputPriority::Scene;

#[derive(Resource, Default, Debug)]
pub struct WalkToggle {
    press: TapOrHold,
    toggled: bool,
    /// the player walks: the key is held, or a tap toggled walking on
    active: bool,
    was_active: bool,
}

impl WalkToggle {
    /// A tap turned walking on, until the next tap (`/movement_state` reads it).
    pub fn toggled(&self) -> bool {
        self.toggled
    }

    /// Walking started this frame: a scene's root hears `IaWalk` go down.
    pub fn started(&self) -> bool {
        self.active && !self.was_active
    }

    /// Walking stopped this frame: a scene's root hears `IaWalk` go up.
    pub fn stopped(&self) -> bool {
        !self.active && self.was_active
    }

    /// Moves on one frame at `now` (seconds) with the walk key's edges. With no key `bound` to walk
    /// nothing could stop walking toggled on, so it stops.
    pub(crate) fn step(&mut self, now: f64, edges: PressEdges, bound: bool) {
        self.was_active = self.active;
        if !bound {
            self.press = TapOrHold::default();
            self.toggled = false;
            self.active = false;
            return;
        }
        let state = self.press.update(now, edges);
        if state == ClickState::Clicked {
            self.toggled = !self.toggled;
        }
        self.active = self.toggled || state == ClickState::Held;
    }
}

/// Steps [`WalkToggle`] on the frame's walk key. `InputManagerPlugin` runs it; a rig that reads the
/// walk edges without the plugin adds it.
pub fn update_walk_toggle(input: InputManager, mut walk: ResMut<WalkToggle>, time: Res<Time>) {
    let edges = input.press_edges(CommonInputAction::IaWalk, WALK_PRIORITY);
    let bound = input
        .inputs(CommonInputAction::IaWalk.into())
        .next()
        .is_some();
    walk.step(time.elapsed_secs_f64(), edges, bound);
}

#[cfg(test)]
mod tests {
    use bevy::input::ButtonInput;
    use common::inputs::{Action, InputIdentifier, InputMap};

    use super::*;
    use crate::{CumulativeAxisData, InputPriorities, InputType};

    /// What a frame's readers saw: the scene stream's walk edges, the walk state and what photo
    /// mode reads to slow its camera.
    #[derive(Resource, Default)]
    struct Seen {
        downs: usize,
        ups: usize,
        walking: bool,
        photo_slow: bool,
    }

    fn read(input: InputManager, toggle: Res<WalkToggle>, mut seen: ResMut<Seen>) {
        let walk = CommonInputAction::IaWalk;
        seen.downs += usize::from(toggle.started());
        seen.ups += usize::from(toggle.stopped());
        seen.walking = toggle.active;
        // as photo mode reads it (camera_reel's move_photo_camera)
        seen.photo_slow = input.is_down(walk, InputPriority::Ui);
    }

    struct Rig(App);

    impl Rig {
        fn new() -> Self {
            let mut app = App::new();
            app.init_resource::<InputMap>()
                .init_resource::<Time>()
                .init_resource::<ButtonInput<MouseButton>>()
                .init_resource::<ButtonInput<KeyCode>>()
                .init_resource::<CumulativeAxisData>()
                .init_resource::<InputPriorities>()
                .init_resource::<WalkToggle>()
                .init_resource::<Seen>()
                .add_systems(Update, (update_walk_toggle, read).chain());
            assert!(
                app.world().resource::<InputMap>().inputs
                    [&Action::Scene(CommonInputAction::IaWalk)]
                    .contains(&InputIdentifier::Key(KeyCode::ControlLeft)),
                "left Ctrl walks by default"
            );
            Self(app)
        }

        /// One frame that took `millis` before it, then the edges cleared as bevy does.
        fn frame(&mut self, millis: u64) {
            self.0
                .world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(millis));
            self.0.update();
            self.0
                .world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .clear();
        }

        fn keys(&mut self) -> Mut<'_, ButtonInput<KeyCode>> {
            self.0.world_mut().resource_mut::<ButtonInput<KeyCode>>()
        }

        fn press(&mut self) {
            self.keys().press(KeyCode::ControlLeft);
        }

        fn release(&mut self) {
            self.keys().release(KeyCode::ControlLeft);
        }

        /// A tap: down for one 100 ms frame.
        fn tap(&mut self) {
            self.press();
            self.frame(16);
            self.release();
            self.frame(100);
        }

        /// (downs, ups, walking) seen so far.
        fn seen(&self) -> (usize, usize, bool) {
            let seen = self.0.world().resource::<Seen>();
            (seen.downs, seen.ups, seen.walking)
        }

        /// Photo mode's camera slowed in the last frame.
        fn photo_slow(&self) -> bool {
            self.0.world().resource::<Seen>().photo_slow
        }
    }

    #[test]
    fn a_tap_toggles_walking_on_and_scenes_see_the_key_held() {
        let mut rig = Rig::new();
        rig.tap();
        assert_eq!(rig.seen(), (1, 0, true), "down once, never up");
        for _ in 0..10 {
            rig.frame(100);
        }
        assert_eq!(rig.seen(), (1, 0, true), "walking stays on");
    }

    #[test]
    fn the_next_tap_toggles_walking_off() {
        let mut rig = Rig::new();
        rig.tap();
        rig.frame(100);
        rig.press();
        rig.frame(16);
        assert_eq!(
            rig.seen(),
            (1, 0, true),
            "the second press sends no second down"
        );
        rig.release();
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 1, false));
    }

    #[test]
    fn a_hold_walks_while_the_key_is_down() {
        let mut rig = Rig::new();
        rig.press();
        rig.frame(16);
        assert_eq!(rig.seen(), (1, 0, true), "walking from the press");
        for _ in 0..5 {
            rig.frame(100);
        }
        rig.release();
        rig.frame(16);
        assert_eq!(rig.seen(), (1, 1, false), "the hold's release stops it");
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 1, false), "and does not toggle it on");
    }

    #[test]
    fn a_hold_while_toggled_on_leaves_walking_on() {
        let mut rig = Rig::new();
        rig.tap();
        rig.press();
        rig.frame(16);
        for _ in 0..5 {
            rig.frame(100);
        }
        rig.release();
        rig.frame(16);
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 0, true));
    }

    #[test]
    fn a_press_and_release_in_one_frame_toggles() {
        let mut rig = Rig::new();
        rig.press();
        rig.release();
        rig.frame(16);
        assert_eq!(rig.seen(), (1, 0, true));
    }

    #[test]
    fn a_fast_double_tap_toggles_walking_on_and_back_off() {
        let mut rig = Rig::new();
        // at about 10 fps: the first tap whole in one frame, the second press in the next
        rig.press();
        rig.release();
        rig.frame(100);
        rig.press();
        rig.frame(100);
        rig.release();
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 1, false));
    }

    #[test]
    fn a_double_tap_let_go_and_pressed_again_in_one_frame_toggles_on_and_back_off() {
        let mut rig = Rig::new();
        // at about 10 fps: the first tap's release and the second press in one frame
        rig.press();
        rig.frame(100);
        rig.release();
        rig.press();
        rig.frame(100);
        rig.release();
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 1, false));
    }

    /// The input map, to change the walk key's bindings.
    fn walk_bindings(rig: &mut Rig) -> Mut<'_, InputMap> {
        rig.0.world_mut().resource_mut::<InputMap>()
    }

    #[test]
    fn letting_go_of_one_of_two_walk_keys_held_together_walks_on() {
        let mut rig = Rig::new();
        walk_bindings(&mut rig)
            .inputs
            .get_mut(&Action::Scene(CommonInputAction::IaWalk))
            .unwrap()
            .push(InputIdentifier::Key(KeyCode::KeyV));
        rig.keys().press(KeyCode::KeyV);
        rig.frame(16);
        for _ in 0..5 {
            rig.frame(100);
        }
        rig.tap();
        assert_eq!(rig.seen(), (1, 0, true), "the other key still holds it");
        rig.keys().release(KeyCode::KeyV);
        rig.frame(16);
        assert_eq!(
            rig.seen(),
            (1, 1, false),
            "the last key let go ends the hold"
        );
    }

    #[test]
    fn unbinding_the_walk_key_stops_walking_toggled_on() {
        let mut rig = Rig::new();
        rig.tap();
        walk_bindings(&mut rig)
            .inputs
            .remove(&Action::Scene(CommonInputAction::IaWalk));
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 1, false), "scenes see the key let go");
        walk_bindings(&mut rig).inputs.insert(
            Action::Scene(CommonInputAction::IaWalk),
            vec![InputIdentifier::Key(KeyCode::ControlLeft)],
        );
        rig.frame(100);
        rig.tap();
        assert_eq!(rig.seen(), (2, 1, true), "bound again, a tap toggles it on");
    }

    #[test]
    fn a_text_field_holding_the_keyboard_keeps_the_key() {
        let mut rig = Rig::new();
        rig.0
            .world_mut()
            .resource_mut::<InputPriorities>()
            .reserve(InputType::Keyboard, InputPriority::UiText);
        rig.tap();
        assert_eq!(rig.seen(), (0, 0, false), "Ctrl+C typed in chat");
    }

    /// A menu or photo mode holds input above scenes.
    fn hud_surface(rig: &mut Rig, open: bool) {
        let mut priorities = rig.0.world_mut().resource_mut::<InputPriorities>();
        if open {
            priorities.reserve(InputType::All, InputPriority::Ui);
        } else {
            priorities.release(InputType::All, InputPriority::Ui);
        }
    }

    #[test]
    fn a_hud_surface_keeps_the_key_from_the_toggle_and_from_scenes() {
        let mut rig = Rig::new();
        hud_surface(&mut rig, true);
        rig.press();
        rig.frame(16);
        assert_eq!(rig.seen(), (0, 0, false));
        assert!(rig.photo_slow(), "photo mode sees the key held");
        rig.release();
        rig.frame(100);
        assert_eq!(rig.seen(), (0, 0, false), "the tap toggled nothing");
        assert!(!rig.photo_slow());
    }

    #[test]
    fn walking_toggled_on_stays_on_under_a_hud_surface() {
        let mut rig = Rig::new();
        rig.tap();
        rig.frame(100);
        hud_surface(&mut rig, true);
        rig.frame(100);
        assert!(
            !rig.photo_slow(),
            "walking toggled on leaves photo mode's camera at its pace"
        );
        rig.tap();
        rig.frame(100);
        assert_eq!(rig.seen(), (1, 0, true), "Ctrl+C in a HUD panel");
        hud_surface(&mut rig, false);
        rig.tap();
        assert_eq!(rig.seen(), (1, 1, false));
    }
}
