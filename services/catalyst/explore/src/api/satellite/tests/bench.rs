//! Benchmark of the satellite tile: the paint of the parcel layer of one
//! tile, the first request of a tile, a request after a map update that
//! changed prices only (these with no satellite region installed, so no blob
//! is read), and the first request of tiles over regions read from a store
//! in a temporary directory, with no moderation database behind it. A normal
//! test run skips it. Run it with:
//!
//! ```text
//! cargo test --release --manifest-path services/catalyst/Cargo.toml -p catalyst-explore --lib -- --ignored --nocapture satellite::tests::bench
//! ```

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::{
    SatelliteState, TILE_PX, Variant, WORLD_PARCELS, paint_base, tile_world_bounds,
};
use super::storage;
use crate::api::map::Grid;
use crate::api::map::tiles::{Tile, TileType, coords_to_id};

/// The parcels of a square of 90,000 around the origin that `keep` takes:
/// roads on each tenth row and column, owned parcels elsewhere, joined in
/// pairs. `price` is the price of each owned parcel.
fn grid(keep: impl Fn(i32, i32) -> bool, price: Option<f64>, stamp: i64) -> Arc<Grid> {
    let mut tiles = HashMap::new();
    for x in -150..150 {
        for y in -150..150 {
            if !keep(x, y) {
                continue;
            }
            let road = x % 10 == 0 || y % 10 == 0;
            let id = coords_to_id(x, y);
            let tile = Tile {
                id: id.clone(),
                x,
                y,
                nft_id: None,
                tile_type: if road {
                    TileType::Road
                } else {
                    TileType::Owned
                },
                top: !road && y % 2 == 0,
                left: !road && x % 2 == 0,
                top_left: false,
                updated_at: stamp,
                name: None,
                owner: None,
                estate_id: None,
                token_id: None,
                price: price.filter(|_| !road),
                expires_at: None,
                rental_listing: None,
            };
            tiles.insert(id, tile);
        }
    }
    Arc::new(Grid::from_tiles(
        tiles,
        stamp,
        chrono::DateTime::UNIX_EPOCH.naive_utc(),
    ))
}

/// Half of the parcels, spread without a pattern.
fn one_in_two(x: i32, y: i32) -> bool {
    let mixed = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)).wrapping_mul(40_503);
    (mixed >> 16) & 1 == 0
}

/// Prints the median, the minimum and the maximum of `runs` timed calls,
/// after one call that is not timed. `input` makes what a call takes and is
/// not timed.
fn report<I>(case: &str, runs: usize, mut input: impl FnMut() -> I, mut call: impl FnMut(I)) {
    call(input());
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let given = input();
            let start = Instant::now();
            call(given);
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

/// The tile of zoom `z` whose north-west corner is the origin.
fn centre(z: i32) -> (i32, i32) {
    let half = (1 << z) / 2;
    (half, half)
}

/// One timed call paints the parcel layer of tile `z/x/y` 10 times.
fn paint(case: &str, base: &Grid, z: i32, (x, y): (i32, i32)) {
    let (wx0, _, _, wy1) = tile_world_bounds(z, x, y);
    let ppp_out = WORLD_PARCELS / f64::from(1i32 << z) / f64::from(TILE_PX);
    let mut out = vec![0u8; (TILE_PX * TILE_PX * 4) as usize];
    report(
        case,
        15,
        || (),
        |()| {
            for _ in 0..10 {
                paint_base(black_box(&mut out), base, wx0, wy1, ppp_out);
            }
        },
    );
}

#[test]
#[ignore = "benchmark"]
fn parcel_layer_of_a_satellite_tile() {
    let full = grid(|_, _| true, None, 1);
    let half = grid(one_in_two, None, 1);
    println!("bench-output half of the parcels: {}", half.tiles.len());
    for z in [0, 4, 8] {
        paint(
            &format!("paint, each parcel, zoom {z}"),
            &full,
            z,
            centre(z),
        );
        paint(
            &format!("paint, half of the parcels, zoom {z}"),
            &half,
            z,
            centre(z),
        );
    }
    // The tile at the north-west corner of the world is outside the grid.
    for z in [4, 8] {
        paint(
            &format!("paint, no parcel in the tile, zoom {z}"),
            &full,
            z,
            (0, 0),
        );
    }
}

#[test]
#[ignore = "benchmark"]
fn requests_of_a_satellite_tile() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (storage, _tmp) = runtime.block_on(storage());
    let full = grid(|_, _| true, None, 1);
    let priced = grid(|_, _| true, Some(1000.0), 2);
    assert_eq!(full.land_version, priced.land_version);
    assert_ne!(full.content_tag, priced.content_tag);

    for z in [0, 4, 8] {
        let (x, y) = centre(z);
        report(
            &format!("tile, first request, zoom {z}"),
            9,
            || SatelliteState::new(1 << 20, 64),
            |state| {
                let tile = runtime.block_on(state.tile_png(&storage, z, x, y, Some(full.clone())));
                black_box(tile.unwrap().unwrap());
            },
        );
    }

    // One timed call is 100 requests of one tile; before each request the
    // map changes between two grids that differ in their prices only.
    let (z, (x, y)) = (4, centre(4));
    let state = SatelliteState::new(1 << 20, 64);
    report(
        "tile, request after a price-only map update, zoom 4",
        15,
        || (),
        |()| {
            runtime.block_on(async {
                for _ in 0..50 {
                    for base in [&full, &priced] {
                        let tile = state.tile_png(&storage, z, x, y, Some(base.clone())).await;
                        black_box(tile.unwrap().unwrap());
                    }
                }
            });
        },
    );
}

/// A region render of 64 px a parcel (1,088 px a side) with a pattern that
/// changes from pixel to pixel, so the PNG is not a flat one.
fn region_png(seed: u32) -> Vec<u8> {
    let side = 17 * 64;
    let mut pixmap = tiny_skia::Pixmap::new(side, side).unwrap();
    for (i, pixel) in pixmap
        .data_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .enumerate()
    {
        let i = u32::try_from(i).unwrap();
        let (px, py) = (i % side, i / side);
        let mixed = (px.wrapping_mul(73_856_093) ^ py.wrapping_mul(19_349_663) ^ seed)
            .wrapping_mul(40_503)
            .to_le_bytes();
        // A slow gradient with noise in the low bits; each pixel opaque.
        pixel.copy_from_slice(&[
            (px / 5).to_le_bytes()[0] ^ (mixed[0] & 7),
            (py / 5).to_le_bytes()[0] ^ (mixed[1] & 7),
            mixed[2] | 32,
            255,
        ]);
    }
    pixmap.encode_png().unwrap()
}

#[test]
#[ignore = "benchmark"]
fn requests_of_a_tile_over_stored_regions() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (storage, _tmp) = runtime.block_on(storage());
    // Eight regions in a row east of the origin, each under one zoom 5 tile
    // row: region `i` is centred on parcel (8 + 17 i, 8).
    let rows: Vec<(i32, i32, Variant, String)> = (0..8i32)
        .map(|i| {
            let png = region_png(i.unsigned_abs());
            let cid = crate::auth::hash::hash_bytes_v1(&png);
            runtime
                .block_on(storage.store(&cid, bytes::Bytes::from(png)))
                .unwrap();
            (8 + 17 * i, 8, Variant::Full, cid)
        })
        .collect();
    let base = grid(|_, _| true, None, 1);
    // A state with no decoded region and no stored tile for each timed call.
    let cold = || {
        let state = SatelliteState::new(256 << 20, 64);
        state.install(rows.clone());
        state
    };

    // Zoom 5: a tile of 16 parcels a side, the region sampled down. Zoom 9:
    // one parcel, the region sampled up. Each call reads and decodes the
    // region blob, paints and encodes.
    for (z, (x, y)) in [(5, (16, 15)), (9, (264, 247))] {
        report(
            &format!("tile over one stored region, first request, zoom {z}"),
            9,
            cold,
            |state| {
                let tile = runtime.block_on(state.tile_png(&storage, z, x, y, Some(base.clone())));
                black_box(tile.unwrap().unwrap());
            },
        );
    }

    // The eight zoom 5 tiles over the eight regions, asked for together.
    report(
        "eight tiles over eight stored regions, first requests together, zoom 5",
        9,
        cold,
        |state| {
            let tiles = runtime.block_on(futures::future::join_all(
                (16..24).map(|x| state.tile_png(&storage, 5, x, 15, Some(base.clone()))),
            ));
            for tile in tiles {
                black_box(tile.unwrap().unwrap());
            }
        },
    );
}
