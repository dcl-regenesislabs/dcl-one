//! Benchmark of the parcel lookups of the map grid: the minimaps, the tile
//! filters and the parcel documents ask the grid for the tile at `(x, y)`.
//! A normal test run skips it. Run it with:
//!
//! ```text
//! cargo test --release --manifest-path services/catalyst/Cargo.toml -p catalyst-explore --lib -- --ignored --nocapture map::index_bench
//! ```

use std::collections::HashMap;
use std::hint::black_box;
use std::time::{Duration, Instant};

use super::Grid;
use super::tiles::{Tile, TileType, coords_to_id};

/// The tile at `(x, y)`, as the routes ask for it. To measure a tree from
/// before the coordinate index, this line is the lookup its routes made:
/// `grid.tiles.get(&coords_to_id(x, y))`.
fn tile_at(grid: &Grid, x: i32, y: i32) -> Option<&Tile> {
    grid.tiles.get_at(x, y)
}

/// A square grid of 90,000 parcels around the origin.
fn grid() -> Grid {
    let mut tiles = HashMap::with_capacity(90_000);
    for x in -150..150 {
        for y in -150..150 {
            let id = coords_to_id(x, y);
            let tile = Tile {
                id: id.clone(),
                x,
                y,
                nft_id: None,
                tile_type: TileType::Owned,
                top: false,
                left: false,
                top_left: false,
                updated_at: 0,
                name: None,
                owner: None,
                estate_id: None,
                token_id: None,
                price: None,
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

/// One timed call asks for each parcel of a 64 by 64 viewport, 100 times.
fn viewport(grid: &Grid, west: i32, south: i32) -> usize {
    let mut found = 0;
    for _ in 0..100 {
        for x in west..west + 64 {
            for y in south..south + 64 {
                found += usize::from(tile_at(grid, black_box(x), black_box(y)).is_some());
            }
        }
    }
    found
}

#[test]
#[ignore = "benchmark"]
fn parcel_lookups_over_a_viewport() {
    let grid = grid();
    report("lookups, 64x64 viewport inside the grid", 15, || {
        assert_eq!(black_box(viewport(&grid, -32, -32)), 409_600);
    });
    report("lookups, 64x64 viewport outside the grid", 15, || {
        assert_eq!(black_box(viewport(&grid, 160, 160)), 0);
    });
}
