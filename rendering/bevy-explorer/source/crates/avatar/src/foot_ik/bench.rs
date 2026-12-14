//! Times `apply_foot_ik` over rigged avatars on a floor of 30 colliders: avatars that walk (no
//! idle emote, so the IK weight is zero) and avatars that stand idle. Run in release:
//! `cargo test --release -p avatar --lib -- --ignored --nocapture --test-threads=1 foot_ik::bench::`

use std::time::Duration;

use bevy::platform::time::Instant;

use rapier3d_f64::prelude::{ColliderBuilder, Group, InteractionGroups, InteractionTestMode};
use scene_runner::{
    initialize_scene::{LiveScenes, PortableScenes, ScenePointers},
    update_world::mesh_collider::ColliderId,
};

use super::{tests::idle_emote, *};

/// A floor of 30 tiles of 10 m, 6 by 5, with its top at y = 0.15 so the idle IK bends the legs.
fn spawn_floor(world: &mut World) {
    let mut colliders = SceneColliderData::default();
    let group = Group::from_bits_truncate(GROUND_COLLISION_MASK);
    for tile in 0..30u32 {
        let centre = Vec3::new(
            (tile % 6) as f32 * 10.0 - 25.0,
            -0.35,
            (tile / 6) as f32 * 10.0 - 20.0,
        );
        let floor = ColliderBuilder::cuboid(5.0, 0.5, 5.0)
            .translation(centre.as_dvec3().into())
            .collision_groups(InteractionGroups::new(
                group,
                group,
                InteractionTestMode::And,
            ))
            .build();
        colliders.set_collider(
            &ColliderId::new(dcl_component::SceneEntityId::new(10, 0), None, tile),
            floor,
            None,
        );
    }
    world.spawn((GlobalGroundCollider, colliders));
}

fn bone(world: &mut World, name: &str, at: Vec3, parent: Entity) -> Entity {
    world
        .spawn((
            Name::new(name.to_owned()),
            Transform::from_translation(at),
            GlobalTransform::default(),
            ChildOf(parent),
        ))
        .id()
}

/// An avatar at `at` with its hips and two legs of three bones.
fn spawn_avatar(world: &mut World, at: Vec3, idle: bool) -> Entity {
    let avatar = world
        .spawn((
            AvatarShape(Default::default()),
            Transform::from_translation(at),
            GlobalTransform::from_translation(at),
        ))
        .id();
    if idle {
        world.entity_mut(avatar).insert(idle_emote());
    }
    let hips = bone(world, "Avatar_Hips", Vec3::new(0.0, 0.9, 0.0), avatar);
    for (side, x) in [("Left", -0.1), ("Right", 0.1)] {
        let upper = bone(
            world,
            &format!("Avatar_{side}UpLeg"),
            Vec3::new(x, 0.0, 0.0),
            hips,
        );
        let lower = bone(
            world,
            &format!("Avatar_{side}Leg"),
            Vec3::new(0.0, -0.45, -0.05),
            upper,
        );
        bone(
            world,
            &format!("Avatar_{side}Foot"),
            Vec3::new(0.0, -0.35, 0.05),
            lower,
        );
    }
    avatar
}

fn measure(case: &str, avatars: usize, idle: bool, runs: u32) {
    let mut world = World::new();
    world.init_resource::<FootIkConfig>();
    world.init_resource::<Time>();
    world.init_resource::<ScenePointers>();
    world.init_resource::<LiveScenes>();
    world.init_resource::<PortableScenes>();
    world
        .resource_mut::<Time>()
        .advance_by(Duration::from_millis(16));
    spawn_floor(&mut world);
    let spawned: Vec<Entity> = (0..avatars)
        .map(|index| {
            let at = Vec3::new(
                (index % 10) as f32 * 2.0 - 9.0,
                0.0,
                (index / 10) as f32 * 2.0 - 9.0,
            );
            spawn_avatar(&mut world, at, idle)
        })
        .collect();

    let mut cache = IntoSystem::into_system(cache_foot_ik_rig);
    cache.initialize(&mut world);
    cache.run((), &mut world);
    assert!(spawned
        .iter()
        .all(|&avatar| world.entity(avatar).contains::<FootIkRig>()));

    let mut apply = IntoSystem::into_system(apply_foot_ik);
    apply.initialize(&mut world);
    for _ in 0..runs / 10 {
        apply.run((), &mut world);
    }
    let start = Instant::now();
    for _ in 0..runs {
        apply.run((), &mut world);
    }
    let nanos = start.elapsed().as_secs_f64() * 1e9 / f64::from(runs);
    println!("bench avatar | apply_foot_ik, {case} | {nanos:.1} ns per run");
}

#[test]
#[ignore = "benchmark"]
fn apply_foot_ik_frames() {
    measure("100 rigged avatars that walk", 100, false, 20_000);
    measure("1 rigged avatar that walks", 1, false, 300_000);
    measure("100 rigged avatars that stand idle", 100, true, 3_000);
}
