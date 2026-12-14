//! Benchmark of `update_billboards` with the transform propagation that follows it.
//!
//! Run: `cargo test --release -p scene_runner --lib -- --ignored --nocapture update_world::billboard::bench`
//!
//! Each case prints one line: the time of one run of `PostUpdate` in an app that holds only the
//! billboards, their parents and the camera, and how many billboard transforms a run marks
//! changed. The schedule runs on one thread.

use std::hint::black_box;

use bevy::{ecs::schedule::ExecutorKind, platform::time::Instant};

use super::*;

const SIBLINGS: usize = 10;
const WARMUP_FRAMES: usize = 20;
const FRAMES: usize = 2000;

fn camera_at(angle: f32) -> Transform {
    Transform::from_translation(Vec3::new(40.0 * angle.cos(), 6.0, 40.0 * angle.sin()))
        .with_rotation(Quat::from_euler(EulerRot::YXZ, 0.3, -0.2, 0.4))
}

/// `count` billboards that face the camera, `SIBLINGS` under each parent.
fn billboards_app(count: usize) -> (App, Entity, Vec<Entity>) {
    let mut app = App::new();
    app.add_plugins(TransformPlugin).add_systems(
        PostUpdate,
        update_billboards.before(TransformSystem::TransformPropagate),
    );
    app.edit_schedule(PostUpdate, |schedule| {
        schedule.set_executor_kind(ExecutorKind::SingleThreaded);
    });
    let camera = app
        .world_mut()
        .spawn((PrimaryCamera::default(), camera_at(0.0)))
        .id();

    let mut billboards = Vec::with_capacity(count);
    let mut parent = Entity::PLACEHOLDER;
    for index in 0..count {
        let group = index / SIBLINGS;
        let sibling = (index % SIBLINGS) as f32;
        if index % SIBLINGS == 0 {
            let transform = Transform::from_translation(Vec3::new(
                (group % 16) as f32 * 4.0,
                0.0,
                (group / 16) as f32 * 4.0,
            ))
            .with_rotation(Quat::from_rotation_y(group as f32 * 0.37));
            parent = app
                .world_mut()
                .spawn((transform, GlobalTransform::from(transform)))
                .id();
        }
        let transform = Transform::from_translation(Vec3::new(
            sibling * 0.5 - 2.0,
            1.0 + sibling * 0.1,
            sibling * 0.3,
        ));
        billboards.push(
            app.world_mut()
                .spawn((
                    transform,
                    ChildOf(parent),
                    Billboard {
                        mode: BillboardMode(BillboardMode::ALL),
                        target: None,
                    },
                    SceneEntity {
                        root: parent,
                        scene_id: crate::SceneId(parent),
                        id: SceneEntityId::new(index as u16 + 1, 0),
                    },
                ))
                .id(),
        );
    }
    (app, camera, billboards)
}

fn run(name: &str, count: usize, camera_moves: bool) {
    let (mut app, camera, billboards) = billboards_app(black_box(count));
    let mut angle = 0.0_f32;
    let mut frame = |app: &mut App| {
        if camera_moves {
            angle += 0.01;
            *app.world_mut().get_mut::<Transform>(camera).unwrap() = camera_at(angle);
        }
        let start = Instant::now();
        app.world_mut().run_schedule(PostUpdate);
        start.elapsed().as_secs_f64() * 1e6
    };
    for _ in 0..WARMUP_FRAMES {
        frame(&mut app);
    }
    let mut micros: Vec<f64> = (0..FRAMES).map(|_| frame(&mut app)).collect();
    micros.sort_by(f64::total_cmp);

    let before = app.world().read_change_tick();
    app.world_mut().increment_change_tick();
    frame(&mut app);
    let after = app.world().read_change_tick();
    let changed = billboards
        .iter()
        .filter(|billboard| {
            app.world()
                .entity(**billboard)
                .get_ref::<Transform>()
                .unwrap()
                .last_changed()
                .is_newer_than(before, after)
        })
        .count();

    println!(
        "billboard {name}: median {:.2} us/frame, min {:.2}, max {:.2}, frames {FRAMES}, changed transforms per frame {changed}",
        micros[FRAMES / 2],
        micros[0],
        micros[FRAMES - 1],
    );
}

#[test]
#[ignore = "benchmark"]
fn bench_billboards() {
    run("static_200", 200, false);
    run("static_1500", 1500, false);
    run("moving_camera_1500", 1500, true);
}
