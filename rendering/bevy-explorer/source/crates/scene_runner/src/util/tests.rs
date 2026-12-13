use bevy::{ecs::system::RunSystemOnce, prelude::*};
use common::structs::{
    AvatarDynamicState, EngineMovementControl, Landing, OutOfWorld, PrimaryUser,
};

use super::{reload_all, reload_hash, ParcelReloadTarget};
use crate::initialize_scene::{LiveScenes, PointerResult, ScenePointers};

const STANDING: Vec3 = Vec3::new(8.0, 3.0, -8.0);

/// The player stands on parcel (0, 0), which holds the scene "h"; the scene "other" runs on
/// parcel (1, 0).
fn world() -> (World, Entity) {
    let mut world = World::new();
    let mut pointers = ScenePointers::default();
    pointers.set_realm(IVec2::ZERO, IVec2::new(1, 0));
    for (parcel, hash) in [(IVec2::ZERO, "h"), (IVec2::new(1, 0), "other")] {
        pointers.insert(
            parcel,
            PointerResult::Exists {
                hash: hash.to_owned(),
                urn: None,
            },
        );
    }
    let mut live = LiveScenes::default();
    for hash in ["h", "other"] {
        let root = world.spawn_empty().id();
        live.scenes.insert(hash.to_owned(), root);
    }
    world.insert_resource(pointers);
    world.insert_resource(live);
    world.init_resource::<EngineMovementControl>();
    let player = world
        .spawn((
            PrimaryUser::default(),
            Transform::from_translation(STANDING),
            GlobalTransform::from_translation(STANDING),
            AvatarDynamicState {
                velocity: Vec3::new(4.0, -9.0, 0.0),
                ..Default::default()
            },
        ))
        .id();
    (world, player)
}

fn engine_holds_the_avatar(world: &World) -> bool {
    world
        .resource::<EngineMovementControl>()
        .suppress_avatar_physics
        .contains(EngineMovementControl::RELOAD_HOLD)
}

fn velocity(world: &World, player: Entity) -> Vec3 {
    world.get::<AvatarDynamicState>(player).unwrap().velocity
}

fn reload(world: &mut World, hash: &'static str) {
    world
        .run_system_once(
            move |mut commands: Commands,
                  mut live: ResMut<LiveScenes>,
                  targets: ParcelReloadTarget| {
                reload_hash(&mut live, &targets, &mut commands, hash);
            },
        )
        .unwrap();
}

fn landing(world: &World, player: Entity) -> Option<Landing> {
    world
        .entity(player)
        .get::<OutOfWorld>()
        .map(|out_of_world| out_of_world.landing.clone())
}

#[test]
fn a_reload_of_the_players_scene_keeps_them_where_they_stand() {
    let (mut world, player) = world();

    reload(&mut world, "h");

    assert!(!world.resource::<LiveScenes>().scenes.contains_key("h"));
    assert_eq!(landing(&world, player), Some(Landing::Stay(STANDING)));
}

#[test]
fn a_held_player_is_kept_still_by_the_engine_until_they_land() {
    let (mut world, player) = world();

    reload(&mut world, "h");

    assert!(engine_holds_the_avatar(&world));
    assert_eq!(velocity(&world, player), Vec3::ZERO);
}

#[test]
fn a_reload_of_a_neighbouring_scene_leaves_the_player_in_the_world() {
    let (mut world, player) = world();

    reload(&mut world, "other");

    assert!(!world.resource::<LiveScenes>().scenes.contains_key("other"));
    assert_eq!(landing(&world, player), None);
    assert!(!engine_holds_the_avatar(&world));
    assert_eq!(velocity(&world, player), Vec3::new(4.0, -9.0, 0.0));
}

#[test]
fn a_landing_under_way_wins_over_a_reload() {
    let (mut world, player) = world();
    world
        .entity_mut(player)
        .insert(OutOfWorld::at_spawn_point(Some("door".to_owned())));

    reload(&mut world, "h");

    assert_eq!(
        landing(&world, player),
        Some(Landing::SpawnPoint(Some("door".to_owned())))
    );
    assert!(!engine_holds_the_avatar(&world));
}

#[test]
fn reloading_every_scene_keeps_the_player_where_they_stand() {
    let (mut world, player) = world();

    world
        .run_system_once(
            |mut commands: Commands, mut live: ResMut<LiveScenes>, targets: ParcelReloadTarget| {
                reload_all(&mut live, &targets, &mut commands);
            },
        )
        .unwrap();

    assert!(world.resource::<LiveScenes>().scenes.is_empty());
    assert_eq!(landing(&world, player), Some(Landing::Stay(STANDING)));
}
