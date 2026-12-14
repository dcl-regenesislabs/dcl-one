//! Times the two IK rig caches, `cache_foot_ik_rig` and `cache_point_at_rig`, over avatars with a
//! skeleton of 60 named nodes: the scan that finds the bones, and the frames of avatars whose
//! skeleton has no IK bone. Run in release:
//! `cargo test --release -p avatar --lib -- --ignored --nocapture --test-threads=1 point_at_ik::bench::`

use std::time::{Duration, Instant};

use super::*;
use crate::foot_ik::{cache_foot_ik_rig, FootIkConfig, FootIkRig};

const FINGERS: [&str; 5] = ["Thumb", "Index", "Middle", "Ring", "Pinky"];
const MESHES: [&str; 6] = ["Hair", "Head", "UBody", "LBody", "Feet", "Eyes"];

fn bone(world: &mut World, name: String, parent: Entity) -> Entity {
    world
        .spawn((
            Name::new(name),
            Transform::default(),
            GlobalTransform::default(),
            ChildOf(parent),
        ))
        .id()
}

fn chain(world: &mut World, prefix: &str, names: &[&str], mut parent: Entity) -> Entity {
    for name in names {
        parent = bone(world, format!("{prefix}_{name}"), parent);
    }
    parent
}

/// An avatar with an armature of 54 bones and 6 mesh nodes, named `<prefix>_<bone>`. The IK
/// caches find their bones under the prefix `Avatar`.
fn spawn_avatar(world: &mut World, prefix: &str) -> Entity {
    let avatar = world
        .spawn((
            AvatarShape(Default::default()),
            Transform::default(),
            GlobalTransform::default(),
        ))
        .id();
    let armature = bone(world, "Armature".to_owned(), avatar);
    let hips = bone(world, format!("{prefix}_Hips"), armature);
    let chest = chain(world, prefix, &["Spine", "Spine1", "Spine2"], hips);
    chain(world, prefix, &["Neck", "Head", "HeadTop_End"], chest);
    for side in ["Left", "Right"] {
        let arm = [
            format!("{side}Shoulder"),
            format!("{side}Arm"),
            format!("{side}ForeArm"),
            format!("{side}Hand"),
        ];
        let hand = chain(world, prefix, &arm.each_ref().map(String::as_str), chest);
        for finger in FINGERS {
            let joints = [1, 2, 3].map(|joint| format!("{side}Hand{finger}{joint}"));
            chain(world, prefix, &joints.each_ref().map(String::as_str), hand);
        }
        let leg = [
            format!("{side}UpLeg"),
            format!("{side}Leg"),
            format!("{side}Foot"),
            format!("{side}ToeBase"),
        ];
        chain(world, prefix, &leg.each_ref().map(String::as_str), hips);
    }
    for mesh in MESHES {
        bone(world, format!("M_{mesh}"), armature);
    }
    avatar
}

struct Caches<F, P> {
    foot: F,
    point_at: P,
}

fn caches(
    world: &mut World,
) -> Caches<impl System<In = (), Out = ()>, impl System<In = (), Out = ()>> {
    world.init_resource::<FootIkConfig>();
    let mut foot = IntoSystem::into_system(cache_foot_ik_rig);
    let mut point_at = IntoSystem::into_system(cache_point_at_rig);
    foot.initialize(world);
    point_at.initialize(world);
    Caches { foot, point_at }
}

/// Runs both caches `runs` times after a warm-up of a tenth of them, with `before` ahead of each
/// run and outside the measured time, and prints the mean time of one run.
fn report<F, P>(
    case: &str,
    world: &mut World,
    caches: &mut Caches<F, P>,
    runs: u32,
    mut before: impl FnMut(&mut World),
) where
    F: System<In = (), Out = ()>,
    P: System<In = (), Out = ()>,
{
    let mut elapsed = Duration::ZERO;
    for run in 0..runs / 10 + runs {
        before(world);
        let start = Instant::now();
        caches.foot.run((), world);
        caches.point_at.run((), world);
        if run >= runs / 10 {
            elapsed += start.elapsed();
        }
    }
    let nanos = elapsed.as_secs_f64() * 1e9 / f64::from(runs);
    println!("bench avatar | {case} | {nanos:.1} ns per run");
}

/// The scan of avatars that have no rig yet: each run starts with the rigs removed.
fn scan(case: &str, avatars: usize, runs: u32) {
    let mut world = World::new();
    let spawned: Vec<Entity> = (0..avatars)
        .map(|_| spawn_avatar(&mut world, "Avatar"))
        .collect();
    let mut caches = caches(&mut world);
    report(case, &mut world, &mut caches, runs, |world| {
        world.clear_trackers();
        for &avatar in &spawned {
            world
                .entity_mut(avatar)
                .remove::<(FootIkRig, PointAtIkRig)>();
        }
    });
    for avatar in spawned {
        let avatar = world.entity(avatar);
        assert!(avatar.contains::<FootIkRig>());
        assert_eq!(
            avatar.get::<PointAtIkRig>().unwrap().curled_fingers.len(),
            FINGERS.len() * 3
        );
    }
}

#[test]
#[ignore = "benchmark"]
fn ik_rig_caches() {
    scan(
        "IK rig caches, scan of 100 avatars without a rig",
        100,
        1_000,
    );
    scan("IK rig caches, scan of 1 avatar without a rig", 1, 50_000);

    let mut world = World::new();
    for _ in 0..50 {
        spawn_avatar(&mut world, "Bone");
    }
    let mut caches = caches(&mut world);
    report(
        "IK rig caches, 50 avatars whose skeleton has no IK bone, steady",
        &mut world,
        &mut caches,
        5_000,
        |_| {},
    );
}
