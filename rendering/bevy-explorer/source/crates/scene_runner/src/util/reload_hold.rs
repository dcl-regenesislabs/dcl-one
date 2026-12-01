//! Keeps the player where a reload of their scene found them, until its new instance can hold
//! them: the old instance's colliders go with it, and without a hold the player falls to the
//! ground plane before the new floor exists.

use bevy::prelude::*;
use bevy_console::ConsoleCommand;
use common::{sets::PostUpdateSets, structs::EngineMovementControl};
use console::{AddDebugSection, DebugSection, DoAddConsoleCommand};

use super::ParcelReloadTarget;
use crate::{
    initialize_scene::{LiveScenes, SceneLoading},
    renderer_context::RendererSceneContext,
    stage::Stage,
};

const HOLD_KEY: &str = "scene_reload";
const TIMEOUT_SECONDS: f64 = 20.0;

pub(super) struct ReloadHoldPlugin;

impl Plugin for ReloadHoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ReloadHold>()
            .init_resource::<EngineMovementControl>()
            .add_console_command::<ReloadHoldCommand, _>(command)
            .add_systems(PostUpdate, hold_player.before(PostUpdateSets::PlayerUpdate))
            .add_debug_section(DebugSection {
                title: "Scene Reload Hold",
                query: "/scene_reload_hold",
                fields: &[
                    ("Status", "status"),
                    ("Reloading scene", "hash"),
                    ("Seconds held", "seconds"),
                ],
                actions: &[],
                inputs: &[],
            });
    }
}

/// The reload the player is held for: the scene's hash, and when the hold began.
#[derive(Resource, Default)]
pub(crate) struct ReloadHold(Option<(String, Option<f64>)>);

impl ReloadHold {
    /// Holds the player if they stand in `hash`, until its next instance has loaded.
    pub(super) fn arm(&mut self, hash: &str) {
        self.0 = Some((hash.to_owned(), None));
    }
}

fn hold_player(
    mut hold: ResMut<ReloadHold>,
    mut control: ResMut<EngineMovementControl>,
    targets: ParcelReloadTarget,
    live: Res<LiveScenes>,
    scenes: Query<(Option<&SceneLoading>, Option<&RendererSceneContext>)>,
    time: Res<Time<Real>>,
) {
    let Some((hash, since)) = &mut hold.0 else {
        return;
    };
    let now = time.elapsed_secs_f64();
    let since = *since.get_or_insert(now);
    let loaded = live
        .scenes
        .get(hash.as_str())
        .and_then(|scene| scenes.get(*scene).ok())
        .is_some_and(|(loading, context)| {
            let stage = Stage::of(loading, context);
            stage.is_ready()
                || stage.halted(context).is_some()
                || context.is_some_and(|context| context.inspected)
        });
    let release =
        loaded || now - since >= TIMEOUT_SECONDS || targets.parcel_hash() != Some(hash.as_str());
    if release {
        hold.0 = None;
        control.suppress_avatar_physics.remove(HOLD_KEY);
    } else {
        control.suppress_avatar_physics.insert(HOLD_KEY);
    }
}

/// Whether the player is held for a reload of their scene, which, and for how long.
#[derive(clap::Parser, ConsoleCommand)]
#[command(name = "/scene_reload_hold")]
struct ReloadHoldCommand;

fn command(
    mut input: ConsoleCommand<ReloadHoldCommand>,
    hold: Res<ReloadHold>,
    time: Res<Time<Real>>,
) {
    if let Some(Ok(_)) = input.take() {
        let held = hold.0.as_ref();
        let seconds = held
            .and_then(|(_, since)| *since)
            .map(|since| ((time.elapsed_secs_f64() - since) * 10.0).round() / 10.0);
        input.reply_ok(
            serde_json::json!({
                "status": if held.is_some() { "Holding the player" } else { "Not holding" },
                "hash": held.map(|(hash, _)| hash),
                "seconds": seconds,
                "unavailable": {
                    "hash": "No scene reload under the player.",
                    "seconds": "No scene reload under the player.",
                }
            })
            .to_string(),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use common::structs::PrimaryUser;
    use dcl_types::SceneId;
    use scene_material::SceneBounds;

    use super::*;
    use crate::{
        initialize_scene::{PointerResult, ScenePointers},
        renderer_context::{FROZEN_BLOCK, STARTUP_TICKS},
        update_world::gltf_container::GLTF_LOADING,
    };

    /// The player stands on parcel (0, 0), which holds the scene "h".
    fn app() -> App {
        let mut app = App::new();
        let mut pointers = ScenePointers::default();
        pointers.set_realm(IVec2::ZERO, IVec2::ONE);
        pointers.insert(
            IVec2::ZERO,
            PointerResult::Exists {
                hash: "h".to_owned(),
                urn: None,
            },
        );
        app.insert_resource(pointers)
            .init_resource::<LiveScenes>()
            .init_resource::<ReloadHold>()
            .init_resource::<EngineMovementControl>()
            .init_resource::<Time<Real>>()
            .add_systems(Update, hold_player);
        app.world_mut().spawn((
            PrimaryUser::default(),
            GlobalTransform::from_translation(Vec3::new(8.0, 0.0, -8.0)),
        ));
        app
    }

    fn spawn_instance(app: &mut App, hash: &str) -> Entity {
        let root = app.world_mut().spawn_empty().id();
        let context = RendererSceneContext::new(
            SceneId(root),
            hash.to_owned(),
            String::new(),
            false,
            0,
            "title".to_owned(),
            IVec2::ZERO,
            [IVec2::ZERO].into_iter().collect(),
            Vec::new(),
            SceneBounds::default(),
            Vec::new(),
            root,
            0.0,
            false,
            "7",
            false,
            false,
        );
        app.world_mut().entity_mut(root).insert(context);
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .insert(hash.to_owned(), root);
        root
    }

    fn reload(app: &mut App, hash: &str) {
        app.world_mut()
            .resource_mut::<LiveScenes>()
            .scenes
            .remove(hash);
        app.world_mut().resource_mut::<ReloadHold>().arm(hash);
    }

    fn step(app: &mut App, seconds: f32) -> bool {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_secs_f32(seconds));
        app.update();
        !app.world()
            .resource::<EngineMovementControl>()
            .suppress_avatar_physics
            .is_empty()
    }

    fn context(app: &mut App, root: Entity) -> Mut<'_, RendererSceneContext> {
        app.world_mut()
            .get_mut::<RendererSceneContext>(root)
            .unwrap()
    }

    #[test]
    fn the_player_stays_put_until_the_reloaded_editor_scene_can_hold_them() {
        let mut app = app();
        spawn_instance(&mut app, "h");
        reload(&mut app, "h");
        assert!(step(&mut app, 0.1), "held while the old instance is gone");

        let root = spawn_instance(&mut app, "h");
        assert!(step(&mut app, 0.1), "held while the new instance starts");

        context(&mut app, root).tick_number = STARTUP_TICKS;
        let mut scene = context(&mut app, root);
        scene.blocked.insert(FROZEN_BLOCK);
        scene.blocked.insert(GLTF_LOADING);
        assert!(
            step(&mut app, 0.1),
            "held while the frozen scene still loads the models it stands the player on"
        );

        context(&mut app, root).blocked.remove(GLTF_LOADING);
        assert!(
            !step(&mut app, 0.1),
            "released once the frozen scene has its models"
        );
    }

    #[test]
    fn the_player_is_released_once_the_reloaded_scene_runs() {
        let mut app = app();
        spawn_instance(&mut app, "h");
        reload(&mut app, "h");
        let root = spawn_instance(&mut app, "h");
        assert!(step(&mut app, 0.1));
        context(&mut app, root).tick_number = STARTUP_TICKS + 1;
        assert!(!step(&mut app, 0.1));
    }

    #[test]
    fn a_reload_of_a_scene_the_player_is_not_in_moves_nothing() {
        let mut app = app();
        spawn_instance(&mut app, "other");
        reload(&mut app, "other");
        assert!(!step(&mut app, 0.1));
        assert!(app.world().resource::<ReloadHold>().0.is_none());
    }

    #[test]
    fn a_reload_that_never_loads_lets_the_player_go_after_the_timeout() {
        let mut app = app();
        spawn_instance(&mut app, "h");
        reload(&mut app, "h");
        assert!(step(&mut app, 0.1));
        assert!(step(&mut app, TIMEOUT_SECONDS as f32 - 1.0));
        assert!(!step(&mut app, 1.0));
    }
}
