//! Benchmark of the tiles bodies: the two unfiltered bodies a grid stores,
//! the bodies a filtered or projected request builds, the grid build that
//! holds them, and how long a timer of the async runtime waits while two
//! requests build a body. A normal test run skips it. Run it with:
//!
//! ```text
//! cargo test --release --manifest-path services/catalyst/Cargo.toml -p catalyst-explore --lib -- --ignored --nocapture map::tiles::bench
//! ```
//!
//! Build `catalyst-explore` alone, as the command does. A build that also
//! has a crate with serde_json's `preserve_order` feature gives other bytes
//! for a body that goes through `serde_json::Value`.

use std::collections::HashMap;
use std::hint::black_box;
use std::io::Read as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::http::{HeaderMap, StatusCode};
use sha2::{Digest as _, Sha256};

use super::super::Grid;
use super::{
    DefaultBodies, RentalPeriod, Tile, TileQuery, TileRentalListing, TileType, coords_to_id,
    serve_tiles, tiles_body,
};

/// 90,000 parcels in a square around the origin: roads on each tenth row
/// and column, one parcel in five of the others without an owner, the owned
/// ones with their names and ids, one in eight of all with a price and one
/// in sixteen with a rental listing.
fn tiles() -> HashMap<String, Tile> {
    let mut tiles = HashMap::with_capacity(90_000);
    for x in -150..150 {
        for y in -150..150 {
            let n = i64::from((x + 150) * 300 + (y + 150));
            let road = x % 10 == 0 || y % 10 == 0;
            let owned = !road && n % 5 != 0;
            let priced = owned && n % 8 == 0;
            let id = coords_to_id(x, y);
            let tile = Tile {
                id: id.clone(),
                x,
                y,
                nft_id: owned
                    .then(|| format!("parcel-0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d-{n}")),
                tile_type: if road {
                    TileType::Road
                } else if owned {
                    TileType::Owned
                } else {
                    TileType::Unowned
                },
                top: owned && y % 2 == 0,
                left: owned && x % 2 == 0,
                top_left: false,
                updated_at: 1_700_000_000_000 + n,
                name: owned.then(|| format!("Parcel {x},{y}")),
                owner: owned.then(|| format!("0x{n:040x}")),
                estate_id: (owned && n % 3 == 0).then(|| (n / 30).to_string()),
                token_id: owned.then(|| (1_000_000_000_000_000_000 + n).to_string()),
                price: priced.then(|| f64::from(x + 151) * 100.0 + 0.5),
                expires_at: priced.then_some(1_800_000_000),
                rental_listing: (owned && n % 16 == 1).then(|| TileRentalListing {
                    expiration: 1_800_000_000_000,
                    periods: vec![
                        RentalPeriod {
                            min_days: 1,
                            max_days: 7,
                            price_per_day: "500".into(),
                        },
                        RentalPeriod {
                            min_days: 30,
                            max_days: 30,
                            price_per_day: "10000000000000000000".into(),
                        },
                    ],
                    updated_at: 1_700_000_000_000,
                }),
            };
            tiles.insert(id, tile);
        }
    }
    tiles
}

fn grid_of(tiles: HashMap<String, Tile>, stamp: i64) -> Grid {
    Grid::from_tiles(tiles, stamp, chrono::DateTime::UNIX_EPOCH.naive_utc())
}

fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn print_times(case: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    println!(
        "bench {case}: median_ns={} min_ns={} max_ns={} runs={}",
        times[times.len() / 2].as_nanos(),
        times[0].as_nanos(),
        times[times.len() - 1].as_nanos(),
        times.len(),
    );
}

/// Prints the median, the minimum and the maximum of `runs` timed calls,
/// after one call that is not timed. `input` makes what a call takes and is
/// not timed.
fn report<I>(case: &str, runs: usize, mut input: impl FnMut() -> I, mut call: impl FnMut(I)) {
    call(input());
    let times = (0..runs)
        .map(|_| {
            let given = input();
            let start = Instant::now();
            call(given);
            start.elapsed()
        })
        .collect();
    print_times(case, times);
}

/// The size of a body and the start of its SHA-256, to compare two trees.
fn print_body(what: &str, body: &[u8]) {
    println!(
        "bench-output {what}: bytes={} sha256={}",
        body.len(),
        hex::encode(&Sha256::digest(body)[..8]),
    );
}

#[test]
#[ignore = "benchmark"]
fn tiles_bodies_of_a_grid() {
    let tiles = tiles();
    let grid = grid_of(tiles.clone(), 1);

    report(
        "stored bodies, /v1/tiles and /v2/tiles, gzip",
        5,
        || (),
        |()| {
            black_box(DefaultBodies::build(black_box(&grid.tiles)));
        },
    );
    let stored = DefaultBodies::build(&grid.tiles);
    for (what, body) in [("/v1/tiles", &stored.v1), ("/v2/tiles", &stored.v2)] {
        let body = body.as_ref().expect("the body is stored");
        print_body(&format!("{what}, stored gzip"), &body.gzip);
        let mut inflated = Vec::new();
        flate2::read::GzDecoder::new(body.gzip.as_slice())
            .read_to_end(&mut inflated)
            .unwrap();
        print_body(&format!("{what}, stored gzip inflated"), &inflated);
    }

    let projected = TileQuery::parse(&query(&[("include", "x,y,type,price")]));
    let boxed = TileQuery::parse(&query(&[
        ("x1", "-16"),
        ("x2", "15"),
        ("y1", "-16"),
        ("y2", "15"),
    ]));
    for (case, tq, legacy, runs) in [
        ("/v2/tiles?include=x,y,type,price", &projected, false, 9),
        ("/v1/tiles?include=x,y,type,price", &projected, true, 9),
        ("/v2/tiles, 32x32 bounding box", &boxed, false, 15),
    ] {
        report(
            &format!("built body, {case}"),
            runs,
            || (),
            |()| {
                black_box(tiles_body(black_box(&grid.tiles), tq, legacy));
            },
        );
        print_body(case, &tiles_body(&grid.tiles, tq, legacy));
    }

    report(
        "grid build from its tiles",
        5,
        || tiles.clone(),
        |tiles| {
            black_box(grid_of(tiles, 2));
        },
    );
}

/// Two requests miss the response cache at the same time, on a runtime with
/// one worker. A task of that runtime sleeps 1 ms again and again; the case
/// is the longest time one of its sleeps ran late.
#[test]
#[ignore = "benchmark"]
fn a_timer_while_two_requests_build_a_body() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let state = crate::api::tests_support::state_without_db().await;
        let tiles = tiles();
        let (headers, q) = (HeaderMap::new(), query(&[("include", "x,y,type,price")]));
        let tick = Duration::from_millis(1);
        let mut late = Vec::new();
        for stamp in 0..6 {
            // A new grid: nothing in the response cache.
            state.map.set(grid_of(tiles.clone(), stamp));
            let done = Arc::new(AtomicBool::new(false));
            let timer = tokio::spawn({
                let done = done.clone();
                async move {
                    let mut longest = Duration::ZERO;
                    while !done.load(Ordering::Relaxed) {
                        let start = Instant::now();
                        tokio::time::sleep(tick).await;
                        longest = longest.max(start.elapsed().saturating_sub(tick));
                    }
                    longest
                }
            });
            tokio::task::yield_now().await;
            let (v1, v2) = tokio::join!(
                serve_tiles(&state, &headers, &q, true),
                serve_tiles(&state, &headers, &q, false),
            );
            assert_eq!((v1.status(), v2.status()), (StatusCode::OK, StatusCode::OK));
            done.store(true, Ordering::Relaxed);
            let longest = timer.await.unwrap();
            // The first round is not counted.
            if stamp > 0 {
                late.push(longest);
            }
        }
        print_times("longest late 1 ms timer, two body builds", late);
    });
}
