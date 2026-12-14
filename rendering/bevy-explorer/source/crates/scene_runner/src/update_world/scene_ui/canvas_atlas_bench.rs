//! Benchmark of `update_canvas_atlas` for one scene whose canvases need an atlas wider than the
//! device limit, and for one whose canvases fit.
//!
//! Run: `cargo test --release -p scene_runner --lib -- --ignored --nocapture update_world::scene_ui::canvas_atlas_bench`
//!
//! The device limit comes from a renderer with no window, so the run needs a graphics adapter; a
//! software one is enough, and `WGPU_BACKEND` selects the backend. Each case prints one line: the
//! time of one run of the system in an app that holds only the atlas, and how many times 100
//! frames change the atlas image. The renderer makes the texture again for each change, which
//! this app does not measure.

use std::hint::black_box;

use bevy::platform::time::Instant;

use super::*;

const CANVASES: usize = 8;
const WARMUP_FRAMES: usize = 20;
const BATCHES: usize = 200;
const BATCH: usize = 100;

/// The capabilities of the device of a renderer with no window.
fn device_capabilities() -> RenderCapabilities {
    let mut app = pipeline_test::headless_app_without_embedded_assets();
    app.finish();
    app.cleanup();
    app.world().resource::<RenderCapabilities>().clone()
}

fn run(name: &str, capabilities: RenderCapabilities, width: f32) {
    let fixture =
        tests::setup_canvas_atlas_app_with(CANVASES, Some(black_box(width)), Some(capabilities));
    let mut app = fixture.app;
    let image = fixture.image.id();
    for _ in 0..WARMUP_FRAMES {
        app.update();
    }
    let mut cursor = app
        .world()
        .resource::<Events<AssetEvent<Image>>>()
        .get_cursor_current();
    let mut changes = 0;
    for _ in 0..100 {
        app.update();
        let events = app.world().resource::<Events<AssetEvent<Image>>>();
        changes += cursor
            .read(events)
            .filter(|event| matches!(event, AssetEvent::Modified { id } if *id == image))
            .count();
    }

    let system = app.world_mut().register_system(update_canvas_atlas);
    let mut micros: Vec<f64> = (0..BATCHES)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..BATCH {
                app.world_mut().run_system(system).unwrap();
            }
            start.elapsed().as_secs_f64() * 1e6 / BATCH as f64
        })
        .collect();
    micros.sort_by(f64::total_cmp);

    println!(
        "canvas_atlas {name}: median {:.3} us/run, min {:.3}, max {:.3}, batches {BATCHES} of {BATCH} runs, image changes per 100 frames {changes}",
        micros[BATCHES / 2],
        micros[0],
        micros[BATCHES - 1],
    );
}

#[test]
#[ignore = "benchmark; needs a GPU"]
fn bench_canvas_atlas() {
    let capabilities = device_capabilities();
    let limit = capabilities.limits().max_texture_dimension_2d as f32;
    run("over_the_device_limit", capabilities.clone(), limit * 2.0);
    run("under_the_device_limit", capabilities, limit * 0.5);
}
