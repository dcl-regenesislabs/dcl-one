//! Benchmark of the map image (`render_png`) with and without selected
//! parcels. A normal test run skips it. Run it with:
//!
//! ```text
//! cargo test --release --manifest-path services/catalyst/Cargo.toml -p catalyst-explore --lib -- --ignored --nocapture map::render::bench
//! ```

use std::collections::HashMap;
use std::hint::black_box;
use std::time::{Duration, Instant};

use super::super::Grid;
use super::super::tiles::{Tile, TileType, coords_to_id};
use super::{Coord, MapView, render_png};

/// A square grid of 90,000 parcels around the origin: roads on each tenth
/// row and column, a plaza at the centre, owned parcels elsewhere, one in
/// eight of them on sale.
fn grid() -> Grid {
    let mut tiles = HashMap::with_capacity(90_000);
    for x in -150i32..150 {
        for y in -150i32..150 {
            let road = x % 10 == 0 || y % 10 == 0;
            let tile_type = if x.abs() < 5 && y.abs() < 5 {
                TileType::Plaza
            } else if road {
                TileType::Road
            } else {
                TileType::Owned
            };
            let id = coords_to_id(x, y);
            let tile = Tile {
                id: id.clone(),
                x,
                y,
                nft_id: None,
                tile_type,
                top: !road && y % 2 == 0,
                left: !road && x % 2 == 0,
                top_left: false,
                updated_at: 0,
                name: None,
                owner: None,
                estate_id: None,
                token_id: None,
                price: (tile_type == TileType::Owned && (x + y) % 8 == 0).then_some(1000.0),
                expires_at: None,
                rental_listing: None,
            };
            tiles.insert(id, tile);
        }
    }
    Grid::from_tiles(tiles, 1, chrono::DateTime::UNIX_EPOCH.naive_utc())
}

/// Prints the median, the minimum and the maximum of `runs` timed calls,
/// after one call that is not timed.
fn report(case: &str, runs: usize, mut call: impl FnMut()) {
    call();
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            call();
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    println!(
        "bench {case}: median_ns={} min_ns={} max_ns={} runs={runs}",
        times[runs / 2].as_nanos(),
        times[0].as_nanos(),
        times[runs - 1].as_nanos(),
    );
}

#[test]
#[ignore = "benchmark"]
fn map_images_with_selected_parcels() {
    let grid = grid();
    // 64 parcels in an 8 by 8 block, all of them in view.
    let block: Vec<Coord> = (0..64)
        .map(|i| Coord {
            x: 20 + i % 8,
            y: 20 + i / 8,
        })
        .collect();
    for side in [1024, 2048, 4096] {
        for selected in [0, 1, 64] {
            let view = MapView {
                width: side,
                height: side,
                size: 5,
                center: Coord { x: 0, y: 0 },
                selected: &block[..selected],
                show_on_sale: true,
                show_on_rent: false,
            };
            report(
                &format!("map image, {side}x{side}, {selected} selected"),
                5,
                || {
                    black_box(render_png(&grid, black_box(&view)).unwrap());
                },
            );
        }
    }
}
