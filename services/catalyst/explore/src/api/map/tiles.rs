//! The tile types as api.decentraland.org serves them, and `/v2/tiles`
//! (bbox + `include`/`exclude` projection), `/v1/tiles` (the legacy numeric
//! shape) and `/v2/tiles/info` over the built grid.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dcl_metrics::{CounterFamily, Descriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::super::Shared;
use super::http_cache;
use crate::casts;

/// Tile bodies built at once. A build holds the projected grid as JSON
/// values and then its serialized body, and each distinct bbox or projection
/// is a key of its own, so the per-key flight alone does not bound them.
pub(super) const MAX_CONCURRENT_BUILDS: usize = 2;
/// How long a miss waits for its key's build and a build slot, together,
/// before it answers 503.
const BUILD_QUEUE_WAIT: Duration = Duration::from_secs(10);

const BUILDS_BUSY: CounterFamily<0> = CounterFamily::new(
    "dcl_map_tile_builds_busy_total",
    "Tile body misses refused because no build could start in time.",
    None,
    &[],
);
pub const FAMILIES: &[Descriptor] = &[BUILDS_BUSY.descriptor];

fn builder_busy() -> Response {
    BUILDS_BUSY.handle([]).increment(1);
    super::busy("tile builder busy")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "map/", rename_all = "lowercase")
)]
pub enum TileType {
    Owned,
    Unowned,
    Plaza,
    Road,
    District,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct RentalPeriod {
    #[serde(rename = "minDays")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub min_days: i64,
    #[serde(rename = "maxDays")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub max_days: i64,
    #[serde(rename = "pricePerDay")]
    pub price_per_day: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct TileRentalListing {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub expiration: i64,
    pub periods: Vec<RentalPeriod>,
    #[serde(rename = "updatedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
}

impl TileRentalListing {
    pub fn max_price_per_day(&self) -> String {
        let mut best = "0".to_string();
        for p in &self.periods {
            if numeric_str_gt(&p.price_per_day, &best) {
                best = p.price_per_day.clone();
            }
        }
        best
    }
}

fn numeric_str_gt(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    if a.len() != b.len() {
        return a.len() > b.len();
    }
    a > b
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct Tile {
    pub id: String,
    pub x: i32,
    pub y: i32,
    #[serde(rename = "nftId", default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub nft_id: Option<String>,
    #[serde(rename = "type")]
    pub tile_type: TileType,
    pub top: bool,
    pub left: bool,
    #[serde(rename = "topLeft")]
    pub top_left: bool,
    #[serde(rename = "updatedAt", default)]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub owner: Option<String>,
    #[serde(rename = "estateId", default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub estate_id: Option<String>,
    #[serde(rename = "tokenId", default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub token_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub price: Option<f64>,
    #[serde(rename = "expiresAt", default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub expires_at: Option<i64>,
    #[serde(
        rename = "rentalListing",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rental_listing: Option<TileRentalListing>,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct LegacyTile {
    #[serde(rename = "type")]
    pub tile_type: i32,
    pub x: i32,
    pub y: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub top: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub left: Option<u8>,
    #[serde(rename = "topLeft", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub top_left: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub estate_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub price: Option<f64>,
    #[serde(rename = "rentalPricePerDay", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rental_price_per_day: Option<String>,
}

pub fn coords_to_id(x: i32, y: i32) -> String {
    format!("{x},{y}")
}

/// The bbox and projection a tiles request resolves to; the cache key is
/// built from these, so spellings that select the same tiles share one entry.
/// A bbox whose integer span is empty (`x1=1.2&x2=1.8`) has `min > max` and
/// selects no tile.
struct TileQuery {
    bbox: Option<(i32, i32, i32, i32)>,
    fields: Option<Vec<&'static str>>,
}

impl TileQuery {
    /// The atlas's `getTilesFilter`: the bbox applies when all four bounds
    /// are non-empty and read as a JavaScript `Number` (`1.5`, `1e2`, `0x10`
    /// and ` 3 ` included); tiles sit on integer coordinates, so the mins
    /// round up and the maxes down. `include` applies when it names a valid
    /// field, else `exclude` when it does, else neither.
    fn parse(q: &HashMap<String, String>) -> Self {
        let bound = |k: &str| {
            q.get(k)
                .filter(|s| !s.is_empty())
                .and_then(|s| js_number(s))
        };
        let bbox = match (bound("x1"), bound("x2"), bound("y1"), bound("y2")) {
            (Some(x1), Some(x2), Some(y1), Some(y2)) => Some((
                casts::f64_i32(x1.min(x2).ceil()),
                casts::f64_i32(x1.max(x2).floor()),
                casts::f64_i32(y1.min(y2).ceil()),
                casts::f64_i32(y1.max(y2).floor()),
            )),
            _ => None,
        };
        let named = |k: &str| -> Option<Vec<&str>> {
            let names: Vec<&str> = q.get(k)?.split(',').collect();
            VALID_FIELDS
                .iter()
                .any(|f| names.contains(f))
                .then_some(names)
        };
        let fields = if let Some(included) = named("include") {
            Some(
                VALID_FIELDS
                    .iter()
                    .copied()
                    .filter(|f| included.contains(f))
                    .collect(),
            )
        } else {
            named("exclude").map(|excluded| {
                VALID_FIELDS
                    .iter()
                    .copied()
                    .filter(|f| !excluded.contains(f))
                    .collect()
            })
        };
        Self { bbox, fields }
    }
}

/// JavaScript's `Number(s)`, `None` for NaN.
fn js_number(s: &str) -> Option<f64> {
    let n = catalyst_shared::js::number_from_str(s);
    (!n.is_nan()).then_some(n)
}

/// `bounds` is the grid's extent: a bbox is clamped to it, so every bbox
/// covering the grid keys as no bbox and every disjoint one as empty.
fn canonical_key(
    prefix: &str,
    tq: &TileQuery,
    bounds: Option<(i32, i32, i32, i32)>,
    tag: u64,
) -> String {
    let bbox = match (tq.bbox, bounds) {
        (None, _) => "all".to_string(),
        (Some(b), None) => format!("{},{},{},{}", b.0, b.1, b.2, b.3),
        (Some((x1, x2, y1, y2)), Some((bx1, bx2, by1, by2))) => {
            let (x1, x2, y1, y2) = (x1.max(bx1), x2.min(bx2), y1.max(by1), y2.min(by2));
            if x1 > x2 || y1 > y2 {
                "none".to_string()
            } else if (x1, x2, y1, y2) == (bx1, bx2, by1, by2) {
                "all".to_string()
            } else {
                format!("{x1},{x2},{y1},{y2}")
            }
        }
    };
    let fields = match &tq.fields {
        None => "*".to_string(),
        Some(f) => f.join(","),
    };
    format!("{prefix}?bbox={bbox}&fields={fields}:{tag}")
}

const VALID_FIELDS: &[&str] = &[
    "id",
    "x",
    "y",
    "type",
    "name",
    "top",
    "left",
    "topLeft",
    "updatedAt",
    "owner",
    "estateId",
    "tokenId",
    "price",
    "expiresAt",
];

/// The tiles inside the query's bbox, unprojected. A bbox smaller than the
/// grid is walked coordinate by coordinate; otherwise the grid is.
fn filter_tiles<'a>(
    tiles: &'a HashMap<String, Tile>,
    tq: &TileQuery,
) -> Vec<(&'a String, &'a Tile)> {
    let bbox = tq.bbox;
    let use_bbox = match bbox {
        Some((min_x, max_x, min_y, max_y)) => {
            if min_x > max_x || min_y > max_y {
                return Vec::new();
            }
            let w = u64::from(max_x.abs_diff(min_x)) + 1;
            let h = u64::from(max_y.abs_diff(min_y)) + 1;
            w.checked_mul(h)
                .map(|area| area < tiles.len() as u64)
                .unwrap_or(false)
        }
        None => false,
    };
    if let (true, Some((min_x, max_x, min_y, max_y))) = (use_bbox, bbox) {
        let mut out = Vec::new();
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                if let Some(entry) = tiles.get_key_value(&coords_to_id(x, y)) {
                    out.push(entry);
                }
            }
        }
        return out;
    }
    tiles
        .iter()
        .filter(|(_, t)| {
            bbox.is_none_or(|(min_x, max_x, min_y, max_y)| {
                t.x >= min_x && t.x <= max_x && t.y >= min_y && t.y <= max_y
            })
        })
        .collect()
}

fn project(tile: &Tile, fields: &Option<Vec<&'static str>>) -> Value {
    let obj = serde_json::to_value(tile).unwrap_or(Value::Null);
    let Some(fields) = fields else { return obj };
    let mut m = Map::new();
    if let Value::Object(src) = obj {
        for f in fields {
            if let Some(v) = src.get(*f) {
                m.insert(f.to_string(), v.clone());
            }
        }
    }
    Value::Object(m)
}

fn legacy_type(tile: &Tile) -> i32 {
    if tile.price.is_some() {
        return 10;
    }
    unpriced_legacy_type(tile.tile_type)
}

fn unpriced_legacy_type(tile_type: TileType) -> i32 {
    match tile_type {
        TileType::District => 5,
        TileType::Owned => 9,
        TileType::Unowned => 11,
        TileType::Plaza => 8,
        TileType::Road => 7,
    }
}

pub fn to_legacy(tile: &Tile) -> LegacyTile {
    LegacyTile {
        tile_type: legacy_type(tile),
        x: tile.x,
        y: tile.y,
        top: tile.top.then_some(1),
        left: tile.left.then_some(1),
        top_left: tile.top_left.then_some(1),
        owner: tile.owner.clone(),
        name: tile.name.clone(),
        estate_id: tile.estate_id.clone(),
        price: tile.price,
        rental_price_per_day: tile
            .rental_listing
            .as_ref()
            .map(|rl| rl.max_price_per_day()),
    }
}

/// `/v1/tiles`' tile: the atlas runs `toLegacyTile` on the projected tile,
/// so under an applied `include`/`exclude` a legacy key is kept only when
/// its source field survives, the type reads 10 (on sale) only when `price`
/// does, and `rentalPricePerDay` (from `rentalListing`, never a projectable
/// field) is dropped.
fn legacy_value(tile: &Tile, fields: &Option<Vec<&'static str>>) -> Value {
    let Some(fields) = fields else {
        return serde_json::to_value(to_legacy(tile)).unwrap_or(Value::Null);
    };
    let has = |f: &str| fields.contains(&f);
    let mut legacy = to_legacy(tile);
    if !has("price") {
        legacy.tile_type = unpriced_legacy_type(tile.tile_type);
    }
    let Value::Object(full) = serde_json::to_value(legacy).unwrap_or(Value::Null) else {
        return Value::Null;
    };
    fn source(key: &str) -> &str {
        match key {
            "estate_id" => "estateId",
            "rentalPricePerDay" => "rentalListing",
            k => k,
        }
    }
    Value::Object(full.into_iter().filter(|(k, _)| has(source(k))).collect())
}

fn cached_json(body: Arc<Vec<u8>>, last: i64, key: &str) -> Response {
    let mut resp = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        super::shared_body(body),
    )
        .into_response();
    let etag = http_cache::etag_for(last, key);
    http_cache::apply_etag(
        &mut resp,
        last,
        &etag,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    );
    resp
}

async fn serve_tiles(
    state: &Shared,
    headers: &HeaderMap,
    q: &HashMap<String, String>,
    legacy: bool,
) -> Response {
    // One grid for the key, the stamp and the body, so a concurrent swap
    // cannot key one grid's body under the other's tag. Without a grid, the
    // envelope as it is: never a 304 for a stamp no grid carries.
    let Some(grid) = state.map.snapshot() else {
        return state.map.unavailable();
    };
    let last = grid.last_updated_at;
    let tq = TileQuery::parse(q);
    let key = canonical_key(
        if legacy { "v1" } else { "v2" },
        &tq,
        grid.bounds,
        grid.content_tag,
    );
    if let Some(r) = http_cache::not_modified_etag(
        headers,
        last,
        &http_cache::etag_for(last, &key),
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    if let Some(body) = state.map.cached_tiles(&key) {
        return cached_json(body, last, &key);
    }
    // Concurrent misses on one key build it once. One deadline covers the
    // wait behind that build and the wait for a slot: the misses queued
    // behind a build that gives up answer with it, not one wait later each.
    let deadline = tokio::time::Instant::now() + BUILD_QUEUE_WAIT;
    let flight = state.map.tiles_flight(&key);
    let Ok(_building) = tokio::time::timeout_at(deadline, flight.lock()).await else {
        return builder_busy();
    };
    if let Some(body) = state.map.cached_tiles(&key) {
        return cached_json(body, last, &key);
    }
    let Ok(Ok(_slot)) = tokio::time::timeout_at(deadline, state.map.tile_builds().acquire()).await
    else {
        return builder_busy();
    };
    state.map.count_tiles_build();
    let mut map = Map::new();
    for (id, tile) in filter_tiles(&grid.tiles, &tq) {
        let value = if legacy {
            legacy_value(tile, &tq.fields)
        } else {
            project(tile, &tq.fields)
        };
        map.insert(id.clone(), value);
    }
    let body = Arc::new(
        serde_json::to_vec(&json!({ "ok": true, "data": Value::Object(map) })).unwrap_or_default(),
    );
    state.map.store_tiles(key.clone(), body.clone());
    cached_json(body, last, &key)
}

/// The query as the atlas reads it (`URLSearchParams.get`): a repeated key
/// keeps its first value.
fn first_values(pairs: Vec<(String, String)>) -> HashMap<String, String> {
    let mut q = HashMap::with_capacity(pairs.len());
    for (k, v) in pairs {
        q.entry(k).or_insert(v);
    }
    q
}

pub async fn get_tiles(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    serve_tiles(&state, &headers, &first_values(q), false).await
}

pub async fn get_legacy_tiles(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(q): Query<Vec<(String, String)>>,
) -> Response {
    serve_tiles(&state, &headers, &first_values(q), true).await
}

/// The atlas's tile type name, as `/v2/tiles` serves it.
fn type_name(t: TileType) -> &'static str {
    match t {
        TileType::Owned => "owned",
        TileType::Unowned => "unowned",
        TileType::Plaza => "plaza",
        TileType::Road => "road",
        TileType::District => "district",
    }
}

/// The first 16 hex digits of the SHA-1 of the parts joined by `;`, fed to
/// the hasher one part at a time rather than joined into one string.
fn short_sha1<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    use sha1::{Digest as _, Sha1};
    let mut hasher = Sha1::new();
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            hasher.update(b";");
        }
        hasher.update(part.as_bytes());
    }
    hex::encode(&hasher.finalize()[..8])
}

/// `/v2/tiles/info`'s `landVersion`, the atlas's `getLandVersion`: a hash of
/// what draws the land (each tile's type, `top`/`left`/`topLeft` joins and
/// estate), over the ids sorted as strings, as
/// `id|type|{top}{left}{topLeft}|estateId` parts. It moves only when the
/// land does, not when a price or rental listing does.
///
/// The atlas hashes its tiles before trades price them; this hashes the
/// built grid, after [`super::build`]'s trades. The two inputs agree because
/// applying a trade sets only a tile's `price`, `expiresAt` and `updatedAt`,
/// never its type, joins or estate.
pub fn land_version(tiles: &HashMap<String, Tile>) -> String {
    let mut ids: Vec<&String> = tiles.keys().collect();
    ids.sort_unstable();
    let parts: Vec<String> = ids
        .into_iter()
        .map(|id| {
            let t = &tiles[id];
            format!(
                "{id}|{}|{}{}{}|{}",
                type_name(t.tile_type),
                u8::from(t.top),
                u8::from(t.left),
                u8::from(t.top_left),
                t.estate_id.as_deref().unwrap_or("")
            )
        })
        .collect();
    short_sha1(parts.iter().map(String::as_str))
}

/// `/v2/tiles/info`'s `overlayVersion`, the atlas's `getOverlayVersion`: a
/// hash of `land_version` and, for each tile with a price or a rental
/// listing, `id|price|expiresAt|rentalListing.expiration` (absent values
/// empty), the parts sorted as strings. It moves when the land or a
/// listing does. A price prints as Rust's shortest `f64` form, which is
/// JavaScript's for the whole-MANA prices the build sets below 1e21 (where
/// JavaScript turns to exponent form).
pub fn overlay_version(land_version: &str, tiles: &HashMap<String, Tile>) -> String {
    let opt = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
    let mut parts: Vec<String> = tiles
        .iter()
        .filter(|(_, t)| t.price.is_some() || t.rental_listing.is_some())
        .map(|(id, t)| {
            format!(
                "{id}|{}|{}|{}",
                t.price.map(|p| p.to_string()).unwrap_or_default(),
                opt(t.expires_at),
                opt(t.rental_listing.as_ref().map(|r| r.expiration)),
            )
        })
        .collect();
    parts.sort_unstable();
    // `${landVersion};${parts}`: the separator stays when no tile is listed.
    short_sha1([format!("{land_version};{}", parts.join(";")).as_str()])
}

/// `/v2/tiles/info`'s body: the grid's content stamp (`lastUpdatedAt`), its
/// land and overlay versions (computed once per installed revision, see
/// [`land_version`] and [`overlay_version`]), and when the build last found
/// it current against its sources (`checkedAt`, ms; absent before any
/// check), what the map's age label reads. `serverNow` is this process's
/// clock when it answers (ms), so a client measures `checkedAt`'s age on the
/// server's clock without reading the `Date` header, which a cross-origin
/// client may not be allowed to.
fn info_body(grid: &super::Grid, checked_at: i64, server_now: i64) -> Value {
    let mut body = json!({
        "lastUpdatedAt": grid.last_updated_at,
        "landVersion": grid.land_version,
        "overlayVersion": grid.overlay_version,
        "serverNow": server_now,
    });
    if checked_at > 0 {
        body["checkedAt"] = json!(checked_at);
    }
    body
}

pub async fn tiles_info(State(state): State<Shared>) -> Response {
    let Some(grid) = state.map.snapshot() else {
        return state.map.unavailable();
    };
    (
        StatusCode::OK,
        [("cache-control", "no-cache")],
        Json(info_body(
            &grid,
            state.map.checked_at(),
            chrono::Utc::now().timestamp_millis(),
        )),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn owned_tile() -> Tile {
        Tile {
            id: "1,2".into(),
            x: 1,
            y: 2,
            nft_id: Some("parcel-0xf87e-5".into()),
            tile_type: TileType::Owned,
            top: true,
            left: false,
            top_left: false,
            updated_at: 1_700_000_000_000,
            name: Some("A parcel".into()),
            owner: Some("0xabc".into()),
            estate_id: Some("77".into()),
            token_id: Some("5".into()),
            price: Some(1000.0),
            expires_at: Some(1_800_000_000),
            rental_listing: Some(TileRentalListing {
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
        }
    }

    /// The selected tiles, projected as `/v2/tiles` serves them.
    fn filtered<'a>(
        tiles: &'a HashMap<String, Tile>,
        q: &HashMap<String, String>,
    ) -> Vec<(&'a String, Value)> {
        let tq = TileQuery::parse(q);
        filter_tiles(tiles, &tq)
            .into_iter()
            .map(|(id, t)| (id, project(t, &tq.fields)))
            .collect()
    }

    fn keys(v: &Value) -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    }

    #[test]
    fn v2_tile_round_trips_the_upstream_shape() {
        let upstream = json!({
            "id": "-150,-3", "x": -150, "y": -3,
            "nftId": "parcel-0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d-1157",
            "updatedAt": 1768950167312_i64, "type": "owned", "top": false, "left": false, "topLeft": false,
            "name": "WESTERN COAST OCEAN LOT", "owner": "0xcecbe670c11d4d28678955f23e0d2d708d79c893", "tokenId": "1157",
            "rentalListing": {"expiration": 1676304000000_i64, "periods": [{"minDays": 365, "maxDays": 365, "pricePerDay": "10000000000000000000"}], "updatedAt": 1673753917265_i64},
            "price": 10000
        });
        let tile: Tile = serde_json::from_value(upstream.clone()).unwrap();
        assert_eq!(tile.tile_type, TileType::Owned);
        assert_eq!(tile.price, Some(10000.0));
        let back = serde_json::to_value(&tile).unwrap();
        assert_eq!(keys(&back), keys(&upstream));
        assert_eq!(back["rentalListing"], upstream["rentalListing"]);
    }

    #[test]
    fn unowned_tile_omits_optional_fields() {
        let tile: Tile = serde_json::from_value(json!({"id": "3,4", "x": 3, "y": 4, "type": "road", "top": true, "left": true, "topLeft": true})).unwrap();
        let v = serde_json::to_value(&tile).unwrap();
        assert_eq!(
            keys(&v),
            [
                "id",
                "left",
                "top",
                "topLeft",
                "type",
                "updatedAt",
                "x",
                "y"
            ]
        );
    }

    #[test]
    fn legacy_tile_carries_rental_price_per_day_and_the_numeric_type() {
        let legacy = to_legacy(&owned_tile());
        assert_eq!(legacy.tile_type, 10, "a priced tile is type 10");
        assert_eq!(
            legacy.rental_price_per_day.as_deref(),
            Some("10000000000000000000")
        );
        assert_eq!(legacy.top, Some(1));
        assert_eq!(legacy.left, None);
        let mut unpriced = owned_tile();
        unpriced.price = None;
        assert_eq!(to_legacy(&unpriced).tile_type, 9);
    }

    #[test]
    fn include_projects_only_valid_fields_and_exclude_keeps_the_rest() {
        let mut tiles = HashMap::new();
        tiles.insert("1,2".to_string(), owned_tile());
        let q: HashMap<String, String> =
            [("include".to_string(), "x,y,owner,bogus".to_string())].into();
        let out = filtered(&tiles, &q);
        assert_eq!(keys(&out[0].1), ["owner", "x", "y"]);
        let q: HashMap<String, String> = [("exclude".to_string(), "owner,name".to_string())].into();
        let out = filtered(&tiles, &q);
        let k = keys(&out[0].1);
        assert!(
            !k.contains(&"owner".to_string()) && k.contains(&"estateId".to_string()),
            "{k:?}"
        );
    }

    #[test]
    fn bbox_filters_and_walks_the_area_when_it_is_smaller_than_the_grid() {
        let mut tiles = HashMap::new();
        for x in 0..20 {
            for y in 0..20 {
                let mut t = owned_tile();
                t.id = coords_to_id(x, y);
                t.x = x;
                t.y = y;
                tiles.insert(t.id.clone(), t);
            }
        }
        let bbox = |x1: i32, x2: i32, y1: i32, y2: i32| -> HashMap<String, String> {
            [("x1", x1), ("x2", x2), ("y1", y1), ("y2", y2)]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert_eq!(filtered(&tiles, &bbox(0, 1, 0, 1)).len(), 4);
        assert_eq!(
            filtered(&tiles, &bbox(19, 0, 19, 0)).len(),
            400,
            "reversed bounds are normalized"
        );
        assert_eq!(filtered(&tiles, &bbox(-5, -1, 0, 1)).len(), 0);
    }

    #[test]
    fn param_order_collapses_to_one_key() {
        let a: HashMap<String, String> = [("include".to_string(), "x,y,owner".to_string())].into();
        let b: HashMap<String, String> = [("include".to_string(), "owner,y,x".to_string())].into();
        assert_eq!(
            canonical_key("v2", &TileQuery::parse(&a), None, 7),
            canonical_key("v2", &TileQuery::parse(&b), None, 7)
        );
        assert_ne!(
            canonical_key("v2", &TileQuery::parse(&a), None, 7),
            canonical_key("v2", &TileQuery::parse(&a), None, 8),
            "the grid tag is part of the key"
        );
    }

    fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn junk_spellings_collapse_to_the_same_key() {
        let bounds = Some((-150, 150, -150, 150));
        let key = |pairs: &[(&str, &str)]| {
            canonical_key("v2", &TileQuery::parse(&query(pairs)), bounds, 1)
        };
        assert_eq!(key(&[("exclude", "junk1")]), key(&[("exclude", "junk2")]));
        assert_eq!(
            key(&[("include", "x,bogus")]),
            key(&[("include", "x,x,other")])
        );
        assert_eq!(
            key(&[("x1", "01"), ("x2", "5"), ("y1", "0"), ("y2", "5")]),
            key(&[("x1", "1"), ("x2", "5"), ("y1", "0"), ("y2", "5")])
        );
        assert_eq!(
            key(&[
                ("x1", "-9000"),
                ("x2", "9000"),
                ("y1", "-200"),
                ("y2", "200")
            ]),
            key(&[("x1", "x")]),
            "a bbox covering the grid keys as no bbox"
        );
        assert_eq!(
            key(&[("x1", "500"), ("x2", "600"), ("y1", "0"), ("y2", "0")]),
            key(&[("x1", "700"), ("x2", "800"), ("y1", "0"), ("y2", "0")]),
            "disjoint bboxes share the empty key"
        );
        assert_ne!(
            key(&[("x1", "0"), ("x2", "1"), ("y1", "0"), ("y2", "1")]),
            key(&[("x1", "0"), ("x2", "2"), ("y1", "0"), ("y2", "1")]),
            "distinct areas keep distinct keys"
        );
        assert_ne!(key(&[("include", "x")]), key(&[("include", "y")]));
        assert_eq!(
            key(&[("x1", "-200"), ("x2", "10"), ("y1", "5"), ("y2", "500")]),
            key(&[("x1", "-150"), ("x2", "10"), ("y1", "5"), ("y2", "150")]),
            "a partly overlapping bbox keys as its part inside the grid"
        );
        let legacy = |pairs: &[(&str, &str)]| {
            canonical_key("v1", &TileQuery::parse(&query(pairs)), bounds, 1)
        };
        assert_ne!(
            legacy(&[("include", "x")]),
            legacy(&[("exclude", "owner")]),
            "the legacy shape keys its projection"
        );
        assert_eq!(key(&[("include", "bogus")]), key(&[]));
        assert_eq!(key(&[("exclude", "bogus")]), key(&[]));
        assert_eq!(
            key(&[("include", "bogus"), ("exclude", "owner")]),
            key(&[("exclude", "owner")]),
            "an include naming no valid field gives way to the exclude"
        );
        assert_eq!(
            key(&[("x1", "1.2"), ("x2", "1.8"), ("y1", "0"), ("y2", "0")]),
            key(&[("x1", "700"), ("x2", "800"), ("y1", "0"), ("y2", "0")]),
            "a bbox holding no integer coordinate selects nothing"
        );
    }

    #[test]
    fn bounds_read_as_javascript_numbers() {
        for (s, n) in [
            ("1", 1.0),
            ("-1.5", -1.5),
            (" 3 ", 3.0),
            (" ", 0.0),
            ("1e2", 100.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("+7", 7.0),
            ("0x10", 16.0),
            ("0b11", 3.0),
            ("0o17", 15.0),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            assert_eq!(js_number(s), Some(n), "{s:?}");
        }
        for s in [
            "x", "1x", "inf", "nan", "infinity", "-0x10", "0x", "1e", "--1", "1,2",
        ] {
            assert_eq!(js_number(s), None, "{s:?}");
        }
    }

    #[test]
    fn fractional_and_padded_bounds_select_like_the_atlas() {
        let mut tiles = HashMap::new();
        for x in 0..5 {
            for y in 0..5 {
                let mut t = owned_tile();
                t.id = coords_to_id(x, y);
                t.x = x;
                t.y = y;
                tiles.insert(t.id.clone(), t);
            }
        }
        let n = |pairs: &[(&str, &str)]| filtered(&tiles, &query(pairs)).len();
        assert_eq!(
            n(&[("x1", "0.5"), ("x2", "2.5"), ("y1", "0"), ("y2", "0")]),
            2
        );
        assert_eq!(
            n(&[("x1", "1.2"), ("x2", "1.8"), ("y1", "0"), ("y2", "4")]),
            0
        );
        assert_eq!(
            n(&[("x1", " 1 "), ("x2", "1"), ("y1", "0x0"), ("y2", "1e0")]),
            2
        );
        assert_eq!(
            n(&[
                ("x1", "-Infinity"),
                ("x2", "Infinity"),
                ("y1", "0"),
                ("y2", "0")
            ]),
            5
        );
        assert_eq!(
            n(&[("x1", ""), ("x2", "1"), ("y1", "0"), ("y2", "0")]),
            25,
            "an empty bound drops the bbox"
        );
    }

    #[test]
    fn no_valid_field_leaves_the_tile_whole() {
        let mut tiles = HashMap::new();
        tiles.insert("1,2".to_string(), owned_tile());
        let whole = keys(&filtered(&tiles, &HashMap::new())[0].1);
        for pairs in [[("include", "bogus")], [("exclude", "junk")]] {
            assert_eq!(
                keys(&filtered(&tiles, &query(&pairs))[0].1),
                whole,
                "{pairs:?}"
            );
        }
        assert!(whole.contains(&"rentalListing".to_string()), "{whole:?}");
    }

    #[test]
    fn legacy_tiles_follow_the_projection() {
        let mut tile = owned_tile();
        tile.price = Some(100.0);
        let fields = |pairs: &[(&str, &str)]| TileQuery::parse(&query(pairs)).fields;
        let lk = |v: Value| keys(&v);

        assert_eq!(legacy_value(&tile, &None)["type"], 10);
        let v = legacy_value(&tile, &fields(&[("include", "type,x,estateId")]));
        assert_eq!(v["type"], 9, "on sale only when the price survives");
        assert_eq!(lk(v), ["estate_id", "type", "x"]);
        let v = legacy_value(&tile, &fields(&[("exclude", "owner")]));
        assert_eq!(v["type"], 10);
        let k = lk(v);
        assert!(
            !k.contains(&"owner".to_string()) && k.contains(&"price".to_string()),
            "{k:?}"
        );
        assert!(!k.contains(&"rentalPricePerDay".to_string()), "{k:?}");
    }

    /// The map routes over a grid of `owned_tile`s at 0..12 × 0..2.
    async fn tiles_app() -> axum::Router {
        let state = crate::api::tests_support::state_without_db().await;
        let mut tiles = HashMap::new();
        for x in 0..12 {
            for y in 0..2 {
                let mut t = owned_tile();
                t.id = coords_to_id(x, y);
                t.x = x;
                t.y = y;
                tiles.insert(t.id.clone(), t);
            }
        }
        state.map.set(super::super::Grid::from_tiles(
            tiles,
            1,
            chrono::Utc::now().naive_utc(),
        ));
        super::super::routes().with_state(state)
    }

    async fn get_data(app: &axum::Router, uri: &str) -> Map<String, Value> {
        use tower::ServiceExt as _;
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::get(uri)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let body = axum::body::to_bytes(resp.into_body(), 1 << 24)
            .await
            .unwrap();
        let mut v: Value = serde_json::from_slice(&body).unwrap();
        match v["data"].take() {
            Value::Object(m) => m,
            other => panic!("{uri}: {other}"),
        }
    }

    #[tokio::test]
    async fn the_routes_project_and_select_like_the_atlas() {
        let app = tiles_app().await;

        let data = get_data(&app, "/v1/tiles?include=x,y").await;
        assert_eq!(data.len(), 24);
        assert_eq!(keys(&data["1,1"]), ["x", "y"], "/v1 applies the projection");
        let data = get_data(&app, "/v1/tiles").await;
        assert_eq!(data["1,1"]["type"], 10);
        assert!(data["1,1"].get("rentalPricePerDay").is_some());

        let data = get_data(&app, "/v2/tiles?include=bogus&exclude=owner").await;
        let k = keys(&data["1,1"]);
        assert!(
            !k.contains(&"owner".to_string()) && k.contains(&"estateId".to_string()),
            "an include naming no valid field gives way to the exclude: {k:?}"
        );

        // A repeated key keeps its first value, as URLSearchParams.get does.
        let data = get_data(&app, "/v2/tiles?x1=0&x1=5&x2=10&y1=0&y2=0").await;
        assert_eq!(data.len(), 11, "x 0..=10 on row 0");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_tile_misses_build_the_body_exactly_once() {
        let state = crate::api::tests_support::state_without_db().await;
        let mut tiles = HashMap::new();
        for x in 0..50 {
            for y in 0..50 {
                let mut t = owned_tile();
                t.id = coords_to_id(x, y);
                t.x = x;
                t.y = y;
                tiles.insert(t.id.clone(), t);
            }
        }
        state.map.set(super::super::Grid::from_tiles(
            tiles,
            1,
            chrono::Utc::now().naive_utc(),
        ));
        let barrier = Arc::new(tokio::sync::Barrier::new(16));
        let calls: Vec<_> = (0..16)
            .map(|_| {
                let state = state.clone();
                let barrier = barrier.clone();
                tokio::spawn(async move {
                    barrier.wait().await;
                    serve_tiles(&state, &HeaderMap::new(), &HashMap::new(), false)
                        .await
                        .status()
                })
            })
            .collect();
        for call in calls {
            assert_eq!(call.await.unwrap(), StatusCode::OK);
        }
        assert_eq!(state.map.tiles_builds(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn misses_with_every_build_slot_taken_answer_503_at_one_deadline() {
        let state = crate::api::tests_support::state_without_db().await;
        state.map.set(super::super::Grid::from_tiles(
            HashMap::from([(coords_to_id(0, 0), owned_tile())]),
            1,
            chrono::Utc::now().naive_utc(),
        ));
        let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let _taken = state
            .map
            .tile_builds()
            .acquire_many(u32::try_from(MAX_CONCURRENT_BUILDS).unwrap())
            .await
            .unwrap();
        let started = tokio::time::Instant::now();
        // Three misses on one key: two wait behind the first one's flight.
        let (headers, q) = (HeaderMap::new(), HashMap::new());
        let misses =
            futures::future::join_all((0..3).map(|_| serve_tiles(&state, &headers, &q, false)))
                .await;
        assert_eq!(started.elapsed(), BUILD_QUEUE_WAIT);
        for resp in misses {
            assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
            assert_eq!(resp.headers()[header::RETRY_AFTER], "5");
        }
        assert_eq!(state.map.tiles_builds(), 0);
        let scrape = recorder.handle().render();
        assert!(
            scrape
                .lines()
                .any(|line| line.starts_with("dcl_map_tile_builds_busy_total")
                    && line.ends_with(" 3")),
            "{scrape}"
        );
    }

    /// Two tiles whose ids sort differently as strings and as numbers.
    fn versioned_tiles() -> HashMap<String, Tile> {
        let mut priced = owned_tile();
        (priced.id, priced.x, priced.y) = ("10,2".into(), 10, 2);
        (priced.price, priced.expires_at, priced.rental_listing) =
            (Some(1200.0), Some(1_800_000_000), None);
        let mut road = owned_tile();
        (road.id, road.x, road.y, road.tile_type) = ("2,3".into(), 2, 3, TileType::Road);
        (road.top, road.left, road.top_left, road.estate_id) = (false, true, true, None);
        (road.price, road.expires_at) = (None, None);
        road.rental_listing.as_mut().unwrap().expiration = 5;
        [("10,2".to_string(), priced), ("2,3".to_string(), road)].into()
    }

    #[test]
    fn the_versions_follow_the_atlas_recipe() {
        let tiles = versioned_tiles();
        let land = land_version(&tiles);
        // sha1("10,2|owned|100|77;2,3|road|011|")[..16] and
        // sha1(land + ";10,2|1200|1800000000|;2,3|||5")[..16].
        assert_eq!(land, "262061902f026652");
        assert_eq!(overlay_version(&land, &tiles), "c14791edaf210220");
    }

    #[test]
    fn an_unlisted_grid_hashes_the_land_version_and_its_separator() {
        let mut tiles = versioned_tiles();
        for t in tiles.values_mut() {
            (t.price, t.rental_listing) = (None, None);
        }
        let land = land_version(&tiles);
        assert_eq!(land, "262061902f026652", "listings are no land input");
        // sha1("262061902f026652;")[..16]
        assert_eq!(overlay_version(&land, &tiles), "a01a6bba570ad86e");
    }

    #[test]
    fn the_versions_are_deterministic_across_loads() {
        let tiles = versioned_tiles();
        let at = chrono::Utc::now().naive_utc();
        let built = super::super::Grid::from_tiles(tiles.clone(), 1, at);
        let loaded = super::super::Grid::from_json(
            &super::super::build::canonical_body(&tiles),
            1,
            at,
            None,
        )
        .unwrap();
        assert_eq!(
            (&built.land_version, &built.overlay_version),
            (&loaded.land_version, &loaded.overlay_version),
            "a replica loading the stored row answers the builder's versions"
        );
        assert_eq!(built.land_version.len(), 16);
        assert_eq!(built.overlay_version.len(), 16);
    }

    #[test]
    fn a_listing_moves_only_the_overlay_version() {
        let tiles = versioned_tiles();
        let land = land_version(&tiles);
        let overlay = overlay_version(&land, &tiles);
        let changes: [fn(&mut Tile); 5] = [
            |t| t.price = Some(1300.0),
            |t| t.price = None,
            |t| t.expires_at = Some(1_900_000_000),
            |t| {
                t.rental_listing = owned_tile().rental_listing;
            },
            |t| t.updated_at += 1,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut moved = tiles.clone();
            change(moved.get_mut("10,2").unwrap());
            assert_eq!(land_version(&moved), land, "change {i} keeps the land");
            let moved_overlay = overlay_version(&land, &moved);
            if i == 4 {
                assert_eq!(moved_overlay, overlay, "updatedAt is no overlay input");
            } else {
                assert_ne!(moved_overlay, overlay, "change {i} moves the overlay");
            }
        }
    }

    #[test]
    fn a_land_change_moves_both_versions() {
        let tiles = versioned_tiles();
        let land = land_version(&tiles);
        let overlay = overlay_version(&land, &tiles);
        let changes: [fn(&mut Tile); 6] = [
            |t| t.tile_type = TileType::Unowned,
            |t| t.estate_id = Some("78".into()),
            |t| t.estate_id = None,
            |t| t.top = !t.top,
            |t| t.left = !t.left,
            |t| t.top_left = !t.top_left,
        ];
        for (i, change) in changes.into_iter().enumerate() {
            let mut moved = tiles.clone();
            change(moved.get_mut("10,2").unwrap());
            let moved_land = land_version(&moved);
            assert_ne!(moved_land, land, "change {i} moves the land");
            assert_ne!(
                overlay_version(&moved_land, &moved),
                overlay,
                "change {i} moves the overlay with the land"
            );
        }
        let mut owner = tiles.clone();
        owner.get_mut("10,2").unwrap().owner = Some("0xdef".into());
        assert_eq!(land_version(&owner), land, "an owner is no land input");
    }

    #[test]
    fn the_info_body_carries_both_versions() {
        let grid =
            super::super::Grid::from_tiles(versioned_tiles(), 42, chrono::Utc::now().naive_utc());
        assert_eq!(
            info_body(&grid, 0, 7),
            json!({
                "lastUpdatedAt": 42,
                "landVersion": "262061902f026652",
                "overlayVersion": "c14791edaf210220",
                "serverNow": 7,
            }),
            "no check yet: no checkedAt"
        );
        assert_eq!(info_body(&grid, 9, 7)["checkedAt"], json!(9));
    }

    #[test]
    fn type_names_are_the_served_ones() {
        for t in [
            TileType::Owned,
            TileType::Unowned,
            TileType::Plaza,
            TileType::Road,
            TileType::District,
        ] {
            assert_eq!(
                json!(type_name(t)),
                serde_json::to_value(t).unwrap(),
                "{t:?}"
            );
        }
    }

    #[test]
    fn an_empty_estate_id_hashes_as_no_estate() {
        // The atlas prints `estateId ?? ''`, so an empty id and none agree.
        let tiles = versioned_tiles();
        let mut empty = tiles.clone();
        empty.get_mut("10,2").unwrap().estate_id = Some(String::new());
        let mut none = tiles;
        none.get_mut("10,2").unwrap().estate_id = None;
        assert_eq!(land_version(&empty), land_version(&none));
    }

    #[test]
    fn prices_print_in_shortest_form_even_past_javascripts_cutoff() {
        // JavaScript prints 1e21 and above in exponent form; this prints every
        // digit. The build sets whole-MANA prices, so only a listing of
        // 1e21 MANA or more would hash differently from the atlas.
        assert_eq!(1200.0_f64.to_string(), "1200");
        assert_eq!(1e20_f64.to_string(), "100000000000000000000");
        assert_eq!(1e21_f64.to_string(), "1000000000000000000000");
    }
}
