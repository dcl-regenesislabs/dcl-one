//! The tile types as api.decentraland.org serves them, and `/v2/tiles`
//! (bbox + `include`/`exclude` projection), `/v1/tiles` (the legacy numeric
//! shape) and `/v2/tiles/info` over the built grid. The unfiltered
//! `/v1/tiles` and `/v2/tiles`, what the LAND map asks for, answer from a
//! body gzipped once per grid ([`DefaultBodies`]): as stored to a client that
//! takes gzip, inflated as it is sent to any other, and 406 to one that
//! takes neither.

use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use dcl_metrics::{CounterFamily, Descriptor};
use serde::ser::{SerializeMap, SerializeSeq, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::Shared;
use super::{TileStore, http_cache};
use crate::casts;

/// Tile bodies built at once. A build holds its serialized body, written
/// straight from the grid's tiles, and each distinct bbox or projection is a
/// key of its own, so the per-key flight alone does not bound them.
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
    pub(super) fn max_price_per_day(&self) -> &str {
        let mut best = "0";
        for p in &self.periods {
            if numeric_str_gt(&p.price_per_day, best) {
                best = &p.price_per_day;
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

/// Bitmask of tile fields kept in a projected response. [`VALID_FIELDS`]
/// names the bit of each field a projection may select (bits 0..14); bits
/// 14 and 15 are the fields no projection selects (`nftId`,
/// `rentalListing`), present only when no projection is active. The 16 bits
/// are all taken: one more field needs a wider mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FieldMask(u16);

impl FieldMask {
    const ID: u16 = 1 << 0;
    const X: u16 = 1 << 1;
    const Y: u16 = 1 << 2;
    const TYPE: u16 = 1 << 3;
    const NAME: u16 = 1 << 4;
    const TOP: u16 = 1 << 5;
    const LEFT: u16 = 1 << 6;
    const TOP_LEFT: u16 = 1 << 7;
    const UPDATED_AT: u16 = 1 << 8;
    const OWNER: u16 = 1 << 9;
    const ESTATE_ID: u16 = 1 << 10;
    const TOKEN_ID: u16 = 1 << 11;
    const PRICE: u16 = 1 << 12;
    const EXPIRES_AT: u16 = 1 << 13;
    const NFT_ID: u16 = 1 << 14;
    const RENTAL_LISTING: u16 = 1 << 15;

    const PROJECTABLE: u16 = (1 << 14) - 1;
    const ALL: Self = Self(u16::MAX);

    #[inline]
    fn has(self, bit: u16) -> bool {
        (self.0 & bit) != 0
    }

    fn bit_for_valid(name: &str) -> Option<u16> {
        VALID_FIELDS
            .iter()
            .find(|(valid, _)| *valid == name)
            .map(|(_, bit)| *bit)
    }

    fn canonical_names(self) -> String {
        let mut out = String::new();
        for (name, bit) in VALID_FIELDS {
            if self.has(*bit) {
                if !out.is_empty() {
                    out.push(',');
                }
                out.push_str(name);
            }
        }
        out
    }
}

/// The bbox and projection a tiles request resolves to; the cache key is
/// built from these, so spellings that select the same tiles share one entry.
/// A bbox whose integer span is empty (`x1=1.2&x2=1.8`) has `min > max` and
/// selects no tile.
#[derive(Clone, Copy)]
struct TileQuery {
    bbox: Option<(i32, i32, i32, i32)>,
    fields: Option<FieldMask>,
}

impl TileQuery {
    /// No bbox and no projection: every tile, whole.
    const ALL: Self = Self {
        bbox: None,
        fields: None,
    };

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
        let named_mask = |k: &str| -> Option<u16> {
            let mut bits = 0u16;
            for name in q.get(k)?.split(',') {
                if let Some(bit) = FieldMask::bit_for_valid(name) {
                    bits |= bit;
                }
            }
            (bits != 0).then_some(bits)
        };
        let fields = if let Some(included) = named_mask("include") {
            Some(FieldMask(included))
        } else {
            named_mask("exclude").map(|excluded| FieldMask(FieldMask::PROJECTABLE & !excluded))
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
    let fields = match tq.fields {
        None => "*".to_string(),
        Some(mask) => mask.canonical_names(),
    };
    format!("{prefix}?bbox={bbox}&fields={fields}:{tag}")
}

/// The fields a projection may name, each with its bit, in the order of a
/// cache key: the one table that ties a name to a bit. The two writers read
/// the bits by their names.
const VALID_FIELDS: &[(&str, u16)] = &[
    ("id", FieldMask::ID),
    ("x", FieldMask::X),
    ("y", FieldMask::Y),
    ("type", FieldMask::TYPE),
    ("name", FieldMask::NAME),
    ("top", FieldMask::TOP),
    ("left", FieldMask::LEFT),
    ("topLeft", FieldMask::TOP_LEFT),
    ("updatedAt", FieldMask::UPDATED_AT),
    ("owner", FieldMask::OWNER),
    ("estateId", FieldMask::ESTATE_ID),
    ("tokenId", FieldMask::TOKEN_ID),
    ("price", FieldMask::PRICE),
    ("expiresAt", FieldMask::EXPIRES_AT),
];

fn unpriced_legacy_type(tile_type: TileType) -> i32 {
    match tile_type {
        TileType::District => 5,
        TileType::Owned => 9,
        TileType::Unowned => 11,
        TileType::Plaza => 8,
        TileType::Road => 7,
    }
}

struct SortedRentalPeriod<'a>(&'a RentalPeriod);

impl Serialize for SortedRentalPeriod<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Every field is named: a new `RentalPeriod` field does not compile
        // until this writer serves or skips it.
        let RentalPeriod {
            min_days,
            max_days,
            price_per_day,
        } = self.0;
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("maxDays", max_days)?;
        map.serialize_entry("minDays", min_days)?;
        map.serialize_entry("pricePerDay", price_per_day)?;
        map.end()
    }
}

struct SortedRentalPeriods<'a>(&'a [RentalPeriod]);

impl Serialize for SortedRentalPeriods<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for period in self.0 {
            seq.serialize_element(&SortedRentalPeriod(period))?;
        }
        seq.end()
    }
}

struct SortedRentalListing<'a>(&'a TileRentalListing);

impl Serialize for SortedRentalListing<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Every field is named, as in the writer of a period.
        let TileRentalListing {
            expiration,
            periods,
            updated_at,
        } = self.0;
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("expiration", expiration)?;
        map.serialize_entry("periods", &SortedRentalPeriods(periods))?;
        map.serialize_entry("updatedAt", updated_at)?;
        map.end()
    }
}

/// Borrowed v2 tile serializer emitting projected fields in lexicographic key order.
struct ProjectedTileV2<'a> {
    tile: &'a Tile,
    mask: FieldMask,
}

impl Serialize for ProjectedTileV2<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Every field is named: a new `Tile` field does not compile until
        // this writer serves or skips it.
        let Tile {
            id,
            x,
            y,
            nft_id,
            tile_type,
            top,
            left,
            top_left,
            updated_at,
            name,
            owner,
            estate_id,
            token_id,
            price,
            expires_at,
            rental_listing,
        } = self.tile;
        let m = self.mask;
        let mut map = serializer.serialize_map(None)?;
        if m.has(FieldMask::ESTATE_ID)
            && let Some(v) = estate_id
        {
            map.serialize_entry("estateId", v)?;
        }
        if m.has(FieldMask::EXPIRES_AT)
            && let Some(v) = expires_at
        {
            map.serialize_entry("expiresAt", v)?;
        }
        if m.has(FieldMask::ID) {
            map.serialize_entry("id", id)?;
        }
        if m.has(FieldMask::LEFT) {
            map.serialize_entry("left", left)?;
        }
        if m.has(FieldMask::NAME)
            && let Some(v) = name
        {
            map.serialize_entry("name", v)?;
        }
        if m.has(FieldMask::NFT_ID)
            && let Some(v) = nft_id
        {
            map.serialize_entry("nftId", v)?;
        }
        if m.has(FieldMask::OWNER)
            && let Some(v) = owner
        {
            map.serialize_entry("owner", v)?;
        }
        if m.has(FieldMask::PRICE)
            && let Some(v) = price
        {
            map.serialize_entry("price", v)?;
        }
        if m.has(FieldMask::RENTAL_LISTING)
            && let Some(v) = rental_listing
        {
            map.serialize_entry("rentalListing", &SortedRentalListing(v))?;
        }
        if m.has(FieldMask::TOKEN_ID)
            && let Some(v) = token_id
        {
            map.serialize_entry("tokenId", v)?;
        }
        if m.has(FieldMask::TOP) {
            map.serialize_entry("top", top)?;
        }
        if m.has(FieldMask::TOP_LEFT) {
            map.serialize_entry("topLeft", top_left)?;
        }
        if m.has(FieldMask::TYPE) {
            map.serialize_entry("type", tile_type)?;
        }
        if m.has(FieldMask::UPDATED_AT) {
            map.serialize_entry("updatedAt", updated_at)?;
        }
        if m.has(FieldMask::X) {
            map.serialize_entry("x", x)?;
        }
        if m.has(FieldMask::Y) {
            map.serialize_entry("y", y)?;
        }
        map.end()
    }
}

/// Borrowed v1 legacy tile serializer emitting projected fields in lexicographic
/// key order, matching the atlas's `toLegacyTile` over a projected tile: a
/// legacy key is kept only when its source field survives, `type` reads 10
/// (on sale) only when `price` survives, and `rentalPricePerDay` is emitted
/// only when no projection is active.
struct ProjectedTileV1<'a> {
    tile: &'a Tile,
    mask: FieldMask,
}

impl Serialize for ProjectedTileV1<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Every field is named: a new `Tile` field does not compile until
        // this writer serves or skips it.
        let Tile {
            id: _,
            x,
            y,
            nft_id: _,
            tile_type,
            top,
            left,
            top_left,
            updated_at: _,
            name,
            owner,
            estate_id,
            token_id: _,
            price,
            expires_at: _,
            rental_listing,
        } = self.tile;
        let m = self.mask;
        let mut map = serializer.serialize_map(None)?;
        if m.has(FieldMask::ESTATE_ID)
            && let Some(v) = estate_id
        {
            map.serialize_entry("estate_id", v)?;
        }
        if m.has(FieldMask::LEFT) && *left {
            map.serialize_entry("left", &1u8)?;
        }
        if m.has(FieldMask::NAME)
            && let Some(v) = name
        {
            map.serialize_entry("name", v)?;
        }
        if m.has(FieldMask::OWNER)
            && let Some(v) = owner
        {
            map.serialize_entry("owner", v)?;
        }
        if m.has(FieldMask::PRICE)
            && let Some(v) = price
        {
            map.serialize_entry("price", v)?;
        }
        if m.has(FieldMask::RENTAL_LISTING)
            && let Some(rl) = rental_listing
        {
            map.serialize_entry("rentalPricePerDay", rl.max_price_per_day())?;
        }
        if m.has(FieldMask::TOP) && *top {
            map.serialize_entry("top", &1u8)?;
        }
        if m.has(FieldMask::TOP_LEFT) && *top_left {
            map.serialize_entry("topLeft", &1u8)?;
        }
        if m.has(FieldMask::TYPE) {
            let legacy_ty = if price.is_some() && m.has(FieldMask::PRICE) {
                10
            } else {
                unpriced_legacy_type(*tile_type)
            };
            map.serialize_entry("type", &legacy_ty)?;
        }
        if m.has(FieldMask::X) {
            map.serialize_entry("x", x)?;
        }
        if m.has(FieldMask::Y) {
            map.serialize_entry("y", y)?;
        }
        map.end()
    }
}

enum TilesData<'a> {
    Scan {
        entries: &'a [(String, Tile)],
        bbox: Option<(i32, i32, i32, i32)>,
        mask: FieldMask,
        legacy: bool,
    },
    Indexed {
        entries: &'a [(String, Tile)],
        indices: Vec<usize>,
        mask: FieldMask,
        legacy: bool,
    },
}

impl Serialize for TilesData<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Scan {
                entries,
                bbox,
                mask,
                legacy,
            } => {
                let len_hint = bbox.is_none().then_some(entries.len());
                let mut map = serializer.serialize_map(len_hint)?;
                for (id, tile) in *entries {
                    if let Some((min_x, max_x, min_y, max_y)) = *bbox
                        && (tile.x < min_x || tile.x > max_x || tile.y < min_y || tile.y > max_y)
                    {
                        continue;
                    }
                    if *legacy {
                        map.serialize_entry(id, &ProjectedTileV1 { tile, mask: *mask })?;
                    } else {
                        map.serialize_entry(id, &ProjectedTileV2 { tile, mask: *mask })?;
                    }
                }
                map.end()
            }
            Self::Indexed {
                entries,
                indices,
                mask,
                legacy,
            } => {
                let mut map = serializer.serialize_map(Some(indices.len()))?;
                for &idx in indices {
                    let (id, tile) = &entries[idx];
                    if *legacy {
                        map.serialize_entry(id, &ProjectedTileV1 { tile, mask: *mask })?;
                    } else {
                        map.serialize_entry(id, &ProjectedTileV2 { tile, mask: *mask })?;
                    }
                }
                map.end()
            }
        }
    }
}

/// Top-level `{data, ok}` envelope with keys in lexicographic order.
#[derive(Serialize)]
struct TilesEnvelope<D: Serialize> {
    data: D,
    ok: bool,
}

fn select_tiles_data<'a>(tiles: &'a TileStore, tq: &TileQuery, legacy: bool) -> TilesData<'a> {
    let mask = tq.fields.unwrap_or(FieldMask::ALL);
    let entries = tiles.entries();
    let Some((min_x, max_x, min_y, max_y)) = tq.bbox else {
        return TilesData::Scan {
            entries,
            bbox: None,
            mask,
            legacy,
        };
    };
    if min_x > max_x || min_y > max_y {
        return TilesData::Indexed {
            entries,
            indices: Vec::new(),
            mask,
            legacy,
        };
    }
    let w = u64::from(max_x.abs_diff(min_x)) + 1;
    let h = u64::from(max_y.abs_diff(min_y)) + 1;
    let use_bbox = w
        .checked_mul(h)
        .is_some_and(|area| area < tiles.len() as u64);
    if use_bbox {
        let mut indices = Vec::new();
        for x in min_x..=max_x {
            for y in min_y..=max_y {
                if let Some(idx) = tiles.get_index_at(x, y) {
                    indices.push(idx);
                }
            }
        }
        // `entries` is sorted lexicographically by tile id, so sorting by
        // entry index preserves lexicographic id order without comparing strings.
        indices.sort_unstable();
        return TilesData::Indexed {
            entries,
            indices,
            mask,
            legacy,
        };
    }
    TilesData::Scan {
        entries,
        bbox: tq.bbox,
        mask,
        legacy,
    }
}

/// The `{data, ok}` body of a tiles answer over the query's tiles, in the
/// route's shape.
fn tiles_body(tiles: &TileStore, tq: &TileQuery, legacy: bool) -> Vec<u8> {
    let envelope = TilesEnvelope {
        data: select_tiles_data(tiles, tq, legacy),
        ok: true,
    };
    serde_json::to_vec(&envelope).unwrap_or_default()
}

struct CountingWriter<W> {
    inner: W,
    written: usize,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// One unfiltered body, gzipped, and the length of its identity form.
pub struct DefaultBody {
    pub gzip: Arc<Vec<u8>>,
    pub identity_len: usize,
}

/// The unfiltered `/v1/tiles` and `/v2/tiles` bodies, what the LAND map
/// asks for, built and gzipped once per grid when it is built or loaded
/// ([`super::Grid`]), so no request walks or serializes the ~90k tiles: a
/// client that takes gzip gets these bytes, any other one gets them inflated
/// as they are sent ([`inflated`]). `None` when compressing failed: those
/// requests take the per-request path.
pub struct DefaultBodies {
    pub v1: Option<DefaultBody>,
    pub v2: Option<DefaultBody>,
}

impl DefaultBodies {
    /// Streams and gzips every tile twice without materializing an intermediate
    /// JSON AST or uncompressed full-grid buffer: run it off the async workers.
    pub(super) fn build(tiles: &TileStore) -> Self {
        let gzipped = |legacy: bool| {
            let envelope = TilesEnvelope {
                data: select_tiles_data(tiles, &TileQuery::ALL, legacy),
                ok: true,
            };
            let enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            let mut writer = BufWriter::with_capacity(
                64 << 10,
                CountingWriter {
                    inner: enc,
                    written: 0,
                },
            );
            let serialized = serde_json::to_writer(&mut writer, &envelope)
                .map_err(std::io::Error::other)
                .and_then(|()| {
                    writer
                        .into_inner()
                        .map_err(std::io::IntoInnerError::into_error)
                })
                .and_then(|counted| {
                    let identity_len = counted.written;
                    counted.inner.finish().map(|gz| (gz, identity_len))
                });
            match serialized {
                Ok((gz, identity_len)) => Some(DefaultBody {
                    gzip: Arc::new(gz),
                    identity_len,
                }),
                Err(e) => {
                    tracing::warn!(error = %e, legacy, "gzipping the unfiltered tiles body");
                    None
                }
            }
        };
        Self {
            v1: gzipped(true),
            v2: gzipped(false),
        }
    }

    fn get(&self, legacy: bool) -> Option<&DefaultBody> {
        if legacy {
            self.v1.as_ref()
        } else {
            self.v2.as_ref()
        }
    }
}

/// How much of an identity body one poll inflates.
const INFLATE_CHUNK: usize = 64 << 10;

/// The identity form of a stored gzip body, inflated chunk by chunk as the
/// client reads it: no copy of the whole body is held, and the request takes
/// no build slot. The stored bytes stay shared with the grid.
fn inflated(gz: Arc<Vec<u8>>) -> axum::body::Body {
    use bytes::Buf as _;
    struct Chunks {
        decoder: flate2::read::GzDecoder<bytes::buf::Reader<bytes::Bytes>>,
        done: bool,
    }
    impl Iterator for Chunks {
        type Item = std::io::Result<bytes::Bytes>;
        fn next(&mut self) -> Option<Self::Item> {
            if self.done {
                return None;
            }
            let mut buf = vec![0u8; INFLATE_CHUNK];
            let mut filled = 0;
            while filled < buf.len() {
                match std::io::Read::read(&mut self.decoder, &mut buf[filled..]) {
                    Ok(0) => {
                        self.done = true;
                        break;
                    }
                    Ok(n) => filled += n,
                    Err(e) => {
                        self.done = true;
                        tracing::warn!(error = %e, "inflating a stored tiles body");
                        return Some(Err(e));
                    }
                }
            }
            if filled == 0 {
                return None;
            }
            buf.truncate(filled);
            Some(Ok(bytes::Bytes::from(buf)))
        }
    }
    let decoder = flate2::read::GzDecoder::new(super::shared_body(gz).reader());
    axum::body::Body::from_stream(futures::stream::iter(Chunks {
        decoder,
        done: false,
    }))
}

/// The representation of an unfiltered body a request accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Coding {
    Gzip,
    Identity,
}

/// Content negotiation over gzip and identity (RFC 9110 §12.5.3): `gzip`
/// (or `x-gzip`) and `identity` take their own weight, else that of `*`.
/// Identity named by neither is acceptable but comes last. The higher weight
/// wins, gzip on a tie, and gzip only when `gzip_stored`. No
/// `Accept-Encoding` at all: identity, which every client reads. `None`:
/// nothing the request accepts is available.
fn negotiate(headers: &HeaderMap, gzip_stored: bool) -> Option<Coding> {
    let mut values = headers.get_all(header::ACCEPT_ENCODING).iter().peekable();
    if values.peek().is_none() {
        return Some(Coding::Identity);
    }
    let (mut gzip, mut identity, mut any) = (None::<f32>, None::<f32>, None::<f32>);
    for value in values {
        let Ok(value) = value.to_str() else { continue };
        for entry in value.split(',') {
            let mut params = entry.split(';');
            let coding = params.next().unwrap_or("").trim().to_ascii_lowercase();
            let q = params
                .filter_map(|p| {
                    let (k, v) = p.split_once('=')?;
                    k.trim().eq_ignore_ascii_case("q").then(|| v.trim())
                })
                .next()
                .map_or(1.0, |q| q.parse::<f32>().unwrap_or(0.0).clamp(0.0, 1.0));
            let slot = match coding.as_str() {
                "gzip" | "x-gzip" => &mut gzip,
                "identity" => &mut identity,
                "*" => &mut any,
                _ => continue,
            };
            *slot = Some(slot.map_or(q, |seen| seen.max(q)));
        }
    }
    let gzip = if gzip_stored {
        gzip.or(any).unwrap_or(0.0)
    } else {
        0.0
    };
    match identity.or(any) {
        Some(identity) if identity > gzip => Some(Coding::Identity),
        Some(identity) if identity <= 0.0 && gzip <= 0.0 => None,
        _ if gzip > 0.0 => Some(Coding::Gzip),
        _ => Some(Coding::Identity),
    }
}

fn cached_json(body: Arc<Vec<u8>>, last: i64, key: &str) -> Response {
    let resp = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        super::shared_body(body),
    )
        .into_response();
    with_validators(resp, last, key)
}

fn with_validators(mut resp: Response, last: i64, key: &str) -> Response {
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

/// The unfiltered body varies by `Accept-Encoding`: a cache in front keeps
/// the gzipped and the plain answer apart.
fn vary_encoding(mut resp: Response) -> Response {
    resp.headers_mut().append(
        header::VARY,
        axum::http::HeaderValue::from_static("accept-encoding"),
    );
    resp
}

/// Neither representation the request accepts exists.
fn not_acceptable() -> Response {
    (
        StatusCode::NOT_ACCEPTABLE,
        [(header::CACHE_CONTROL, "no-store")],
        "the tiles are served as gzip or identity",
    )
        .into_response()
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
    let prefix = if legacy { "v1" } else { "v2" };
    let key = canonical_key(prefix, &tq, grid.bounds, grid.content_tag);
    // Every spelling that selects the whole grid, unprojected.
    if key == canonical_key(prefix, &TileQuery::ALL, grid.bounds, grid.content_tag) {
        return vary_encoding(serve_unfiltered(state, grid, headers, tq, &key, legacy).await);
    }
    if let Some(r) = http_cache::not_modified_etag(
        headers,
        last,
        &http_cache::etag_for(last, &key),
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    serve_built(state, grid, tq, &key, legacy).await
}

/// The whole grid: negotiated first, so a request that accepts neither
/// representation is refused before any validator or build; then 304, or
/// the stored body as gzip or inflated as it is sent.
async fn serve_unfiltered(
    state: &Shared,
    grid: Arc<super::Grid>,
    headers: &HeaderMap,
    tq: TileQuery,
    key: &str,
    legacy: bool,
) -> Response {
    let last = grid.last_updated_at;
    let stored = grid.default_tiles.get(legacy);
    let Some(coding) = negotiate(headers, stored.is_some()) else {
        return not_acceptable();
    };
    if let Some(r) = http_cache::not_modified_etag(
        headers,
        last,
        &http_cache::etag_for(last, key),
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    let Some(stored) = stored else {
        // Compressing failed when the grid was built (so `coding` is
        // identity): the per-request path.
        return serve_built(state, grid, tq, key, legacy).await;
    };
    match coding {
        Coding::Gzip => {
            let mut resp = cached_json(stored.gzip.clone(), last, key);
            resp.headers_mut().insert(
                header::CONTENT_ENCODING,
                axum::http::HeaderValue::from_static("gzip"),
            );
            resp
        }
        Coding::Identity => {
            let resp = (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/json".to_string()),
                    (header::CONTENT_LENGTH, stored.identity_len.to_string()),
                ],
                inflated(stored.gzip.clone()),
            )
                .into_response();
            with_validators(resp, last, key)
        }
    }
}

/// The body for `key` from the response cache, or built under its flight on
/// the blocking pool while holding both the per-key flight guard and a global
/// build slot until serialization and cache publication finish.
async fn serve_built(
    state: &Shared,
    grid: Arc<super::Grid>,
    tq: TileQuery,
    key: &str,
    legacy: bool,
) -> Response {
    let (last, key) = (grid.last_updated_at, key.to_string());
    if let Some(body) = state.map.cached_tiles(&key) {
        return cached_json(body, last, &key);
    }
    // Concurrent misses on one key build it once. One deadline covers the
    // wait behind that build and the wait for a slot: the misses queued
    // behind a build that gives up answer with it, not one wait later each.
    let deadline = tokio::time::Instant::now() + BUILD_QUEUE_WAIT;
    let flight = state.map.tiles_flight(&key);
    let Ok(building) = tokio::time::timeout_at(deadline, flight.lock_owned()).await else {
        return builder_busy();
    };
    if let Some(body) = state.map.cached_tiles(&key) {
        return cached_json(body, last, &key);
    }
    let Ok(Ok(slot)) =
        tokio::time::timeout_at(deadline, state.map.tile_builds().clone().acquire_owned()).await
    else {
        return builder_busy();
    };
    state.map.count_tiles_build();
    // Move the per-key flight guard, global build slot, and cache store into
    // the blocking task so cancelling the leader request cannot release the
    // guard early, discard the completed build, or trigger duplicate work.
    let state_for_build = state.clone();
    let store_key = key.clone();
    let body = match tokio::task::spawn_blocking(move || {
        let _building = building;
        let _slot = slot;
        let body = Arc::new(tiles_body(&grid.tiles, &tq, legacy));
        state_for_build.map.store_tiles(store_key, body.clone());
        body
    })
    .await
    {
        Ok(body) => body,
        Err(e) => return build_failed(e),
    };
    cached_json(body, last, &key)
}

/// The answer when the build task ended without a body (it panicked): a 500
/// that no cache keeps, logged one time, by `internal_error`.
fn build_failed(error: tokio::task::JoinError) -> Response {
    let mut resp = super::super::internal_error("building the tiles body", error);
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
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

/// `/v2/tiles/info`'s `landVersion`, the atlas's `getLandVersion`: a hash of
/// what draws the land (each tile's type, `top`/`left`/`topLeft` joins and
/// estate), over the ids sorted as strings, as
/// `id|type|{top}{left}{topLeft}|estateId` parts. It moves only when the
/// land does, not when a price or rental listing does. `entries` are the
/// grid's, sorted by id ([`super::TileStore`]).
///
/// The atlas hashes its tiles before trades price them; this hashes the
/// built grid, after [`super::build`]'s trades. The two inputs agree because
/// applying a trade sets only a tile's `price`, `expiresAt` and `updatedAt`,
/// never its type, joins or estate.
pub(super) fn land_version(entries: &[(String, Tile)]) -> String {
    use sha1::{Digest as _, Sha1};
    let mut hasher = Sha1::new();
    for (i, (id, t)) in entries.iter().enumerate() {
        if i > 0 {
            hasher.update(b";");
        }
        hasher.update(id.as_bytes());
        hasher.update(b"|");
        hasher.update(type_name(t.tile_type).as_bytes());
        hasher.update(b"|");
        let joins = [
            b'0' + u8::from(t.top),
            b'0' + u8::from(t.left),
            b'0' + u8::from(t.top_left),
        ];
        hasher.update(joins);
        hasher.update(b"|");
        if let Some(estate) = t.estate_id.as_deref() {
            hasher.update(estate.as_bytes());
        }
    }
    hex::encode(&hasher.finalize()[..8])
}

/// `/v2/tiles/info`'s `overlayVersion`, the atlas's `getOverlayVersion`: a
/// hash of `land_version` and, for each tile with a price or a rental
/// listing, `id|price|expiresAt|rentalListing.expiration` (absent values
/// empty), the parts sorted as strings. It moves when the land or a
/// listing does. A price prints as Rust's shortest `f64` form, which is
/// JavaScript's for the whole-MANA prices the build sets below 1e21 (where
/// JavaScript turns to exponent form).
pub(super) fn overlay_version(land_version: &str, entries: &[(String, Tile)]) -> String {
    use sha1::{Digest as _, Sha1};
    let opt = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
    let mut parts: Vec<String> = entries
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
    let mut hasher = Sha1::new();
    hasher.update(land_version.as_bytes());
    hasher.update(b";");
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            hasher.update(b";");
        }
        hasher.update(part.as_bytes());
    }
    hex::encode(&hasher.finalize()[..8])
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
mod bench;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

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
    fn filtered(
        tiles: &HashMap<String, Tile>,
        q: &HashMap<String, String>,
    ) -> Vec<(String, Value)> {
        let store = TileStore::from_map(tiles.clone());
        let tq = TileQuery::parse(q);
        let body = tiles_body(&store, &tq, false);
        let v: Value = serde_json::from_slice(&body).unwrap();
        v["data"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// The legacy tile as the replaced code made it, for the oracle below,
    /// which calls none of the functions the writers call.
    fn reference_unpriced_legacy_type(tile_type: TileType) -> i32 {
        match tile_type {
            TileType::District => 5,
            TileType::Owned => 9,
            TileType::Unowned => 11,
            TileType::Plaza => 8,
            TileType::Road => 7,
        }
    }

    fn legacy_type(tile: &Tile) -> i32 {
        if tile.price.is_some() {
            return 10;
        }
        reference_unpriced_legacy_type(tile.tile_type)
    }

    fn reference_max_price_per_day(listing: &TileRentalListing) -> String {
        // The prices as numbers: the first of the highest ones, else "0".
        let number = |price: &str| alloy_primitives::U256::from_str_radix(price, 10).unwrap();
        let mut best = "0".to_string();
        for p in &listing.periods {
            if number(&p.price_per_day) > number(&best) {
                best = p.price_per_day.clone();
            }
        }
        best
    }

    fn to_legacy(tile: &Tile) -> LegacyTile {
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
                .map(reference_max_price_per_day),
        }
    }

    fn legacy_projected(tile: &Tile, fields: Option<FieldMask>) -> Value {
        let mask = fields.unwrap_or(FieldMask::ALL);
        serde_json::to_value(ProjectedTileV1 { tile, mask }).unwrap()
    }

    /// The names a projection may select, written out here in the order of
    /// the replaced code's list: the oracle does not read [`VALID_FIELDS`] or
    /// a [`FieldMask`], so a name tied to the wrong bit fails the comparison.
    const ORACLE_FIELDS: [&str; 14] = [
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

    /// The projection of a query as the replaced code read it: `include`
    /// when it names a valid field, else `exclude` when it does.
    fn oracle_fields(q: &HashMap<String, String>) -> Option<Vec<&'static str>> {
        let named = |k: &str| -> Option<Vec<&str>> {
            let names: Vec<&str> = q.get(k)?.split(',').collect();
            ORACLE_FIELDS
                .iter()
                .any(|f| names.contains(f))
                .then_some(names)
        };
        if let Some(included) = named("include") {
            Some(
                ORACLE_FIELDS
                    .into_iter()
                    .filter(|f| included.contains(f))
                    .collect(),
            )
        } else {
            named("exclude").map(|excluded| {
                ORACLE_FIELDS
                    .into_iter()
                    .filter(|f| !excluded.contains(f))
                    .collect()
            })
        }
    }

    /// The body as the replaced code made it, from one JSON value for each
    /// tile: the comparison proves the same bytes from the direct writers.
    /// Only the bbox comes from [`TileQuery::parse`], which did not change.
    fn reference_tiles_body(
        tiles: &HashMap<String, Tile>,
        q: &HashMap<String, String>,
        legacy: bool,
    ) -> Vec<u8> {
        let tq = TileQuery::parse(q);
        let field_names = oracle_fields(q);
        let mut map = Map::new();
        for (id, tile) in tiles {
            if let Some((min_x, max_x, min_y, max_y)) = tq.bbox {
                if min_x > max_x || min_y > max_y {
                    continue;
                }
                if tile.x < min_x || tile.x > max_x || tile.y < min_y || tile.y > max_y {
                    continue;
                }
            }
            let value = if legacy {
                let mut l = to_legacy(tile);
                if let Some(fields) = &field_names {
                    if !fields.contains(&"price") {
                        l.tile_type = reference_unpriced_legacy_type(tile.tile_type);
                    }
                    let Value::Object(full) = serde_json::to_value(l).unwrap() else {
                        unreachable!()
                    };
                    fn source(k: &str) -> &str {
                        match k {
                            "estate_id" => "estateId",
                            "rentalPricePerDay" => "rentalListing",
                            other => other,
                        }
                    }
                    Value::Object(
                        full.into_iter()
                            .filter(|(k, _)| fields.contains(&source(k)))
                            .collect(),
                    )
                } else {
                    serde_json::to_value(l).unwrap()
                }
            } else {
                let obj = serde_json::to_value(tile).unwrap();
                match &field_names {
                    None => obj,
                    Some(fields) => {
                        let mut m = Map::new();
                        if let Value::Object(src) = obj {
                            for f in fields {
                                if let Some(v) = src.get(*f) {
                                    m.insert((*f).to_string(), v.clone());
                                }
                            }
                        }
                        Value::Object(m)
                    }
                }
            };
            map.insert(id.clone(), value);
        }
        serde_json::to_vec(&json!({ "ok": true, "data": Value::Object(map) })).unwrap()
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

        assert_eq!(legacy_projected(&tile, None)["type"], 10);
        let v = legacy_projected(&tile, fields(&[("include", "type,x,estateId")]));
        assert_eq!(v["type"], 9, "on sale only when the price survives");
        assert_eq!(lk(v), ["estate_id", "type", "x"]);
        let v = legacy_projected(&tile, fields(&[("exclude", "owner")]));
        assert_eq!(v["type"], 10);
        let k = lk(v);
        assert!(
            !k.contains(&"owner".to_string()) && k.contains(&"price".to_string()),
            "{k:?}"
        );
        assert!(!k.contains(&"rentalPricePerDay".to_string()), "{k:?}");
    }

    #[test]
    fn each_projectable_field_has_one_name_one_bit_and_its_place_in_both_writers() {
        // The names are the oracle's, in its order, and each has a bit of
        // its own below the two that no projection selects.
        let names: Vec<&str> = VALID_FIELDS.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ORACLE_FIELDS);
        let mut seen = 0u16;
        for (name, bit) in VALID_FIELDS {
            assert_eq!(bit.count_ones(), 1, "{name}");
            assert_eq!(seen & bit, 0, "{name} shares a bit");
            seen |= bit;
            assert_eq!(FieldMask(*bit).canonical_names(), *name);
        }
        assert_eq!(seen, FieldMask::PROJECTABLE);
        assert_eq!(
            FieldMask::PROJECTABLE | FieldMask::NFT_ID | FieldMask::RENTAL_LISTING,
            FieldMask::ALL.0
        );

        // A tile with each field set: a projection of one name is that field
        // of the tile and no other, in both routes, and a projection without
        // it is the tile without that field.
        let tile = owned_tile();
        let whole = serde_json::to_value(&tile).unwrap();
        let tiles = HashMap::from([(tile.id.clone(), tile)]);
        let store = TileStore::from_map(tiles.clone());
        for name in ORACLE_FIELDS {
            assert!(whole.get(name).is_some(), "the tile has no {name}");
            let only = filtered(&tiles, &query(&[("include", name)]));
            assert_eq!(only[0].1, json!({ name: whole[name] }), "include={name}");
            for legacy in [false, true] {
                for pairs in [[("include", name)], [("exclude", name)]] {
                    let q = query(&pairs);
                    assert_eq!(
                        String::from_utf8_lossy(&tiles_body(&store, &TileQuery::parse(&q), legacy)),
                        String::from_utf8_lossy(&reference_tiles_body(&tiles, &q, legacy)),
                        "legacy={legacy} query={pairs:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn a_build_task_that_ends_without_a_body_is_a_500_that_no_cache_keeps() {
        let state = crate::api::tests_support::state_without_db().await;
        let mut tiles = HashMap::new();
        for x in 0..2 {
            let mut t = owned_tile();
            (t.id, t.x, t.y) = (coords_to_id(x, 0), x, 0);
            tiles.insert(t.id.clone(), t);
        }
        let mut grid = super::super::Grid::from_tiles(tiles, 1, chrono::Utc::now().naive_utc());
        // An index that names an entry the store does not hold: the build
        // task of a bounding box over it ends in a panic.
        grid.tiles.coords = super::super::CoordIndex::Sparse(HashMap::from([((0, 0), usize::MAX)]));
        state.map.set(grid);
        // Each request of the route builds again: the failure is not kept.
        for builds in 1..=2 {
            let (status, headers, body) =
                get_with(&state, "/v2/tiles?x1=0&y1=0&x2=0&y2=0", &[]).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            // The body names the fixed context only, not the task's error.
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({ "error": "building the tiles body" })
            );
            assert_eq!(state.map.tiles_builds(), builds);
        }
    }

    #[test]
    fn streaming_tiles_serializer_is_byte_identical_to_value_ast_for_v1_and_v2() {
        let mut tiles = HashMap::new();
        // Full owned tile with price, rentalListing, nftId, estateId, negative coords
        let mut full_neg = owned_tile();
        full_neg.id = coords_to_id(-150, -3);
        full_neg.x = -150;
        full_neg.y = -3;
        full_neg.price = Some(10_000.5);
        tiles.insert(full_neg.id.clone(), full_neg);

        // Minimal road tile with all optional fields absent
        let road = Tile {
            id: coords_to_id(10, 2),
            x: 10,
            y: 2,
            nft_id: None,
            tile_type: TileType::Road,
            top: false,
            left: true,
            top_left: true,
            updated_at: 0,
            name: None,
            owner: None,
            estate_id: None,
            token_id: None,
            price: None,
            expires_at: None,
            rental_listing: None,
        };
        tiles.insert(road.id.clone(), road);

        // Plaza tile with integer-valued float price and no rental listing
        let mut plaza = owned_tile();
        plaza.id = coords_to_id(2, -10);
        plaza.x = 2;
        plaza.y = -10;
        plaza.tile_type = TileType::Plaza;
        plaza.top = false;
        plaza.left = false;
        plaza.top_left = false;
        plaza.price = Some(1200.0);
        plaza.rental_listing = None;
        plaza.nft_id = None;
        plaza.name = Some("Plaza \"Central\"\nLine2".into());
        tiles.insert(plaza.id.clone(), plaza);

        // District tile with rental listing (empty periods -> "0") and no price
        let mut district = owned_tile();
        district.id = coords_to_id(0, 0);
        district.x = 0;
        district.y = 0;
        district.tile_type = TileType::District;
        district.price = None;
        district.expires_at = None;
        district.estate_id = None;
        district.rental_listing = Some(TileRentalListing {
            expiration: 1_900_000_000_000,
            periods: Vec::new(),
            updated_at: 1_700_000_000_001,
        });
        tiles.insert(district.id.clone(), district);

        // Unowned tile with tiny fractional price (float_roundtrip check)
        let mut unowned = owned_tile();
        unowned.id = coords_to_id(-1, 20);
        unowned.x = -1;
        unowned.y = 20;
        unowned.tile_type = TileType::Unowned;
        unowned.price = Some(0.1 + 0.2);
        unowned.owner = None;
        unowned.token_id = None;
        unowned.rental_listing = None;
        tiles.insert(unowned.id.clone(), unowned);

        let store = TileStore::from_map(tiles.clone());
        let cases: &[&[(&str, &str)]] = &[
            &[],
            &[("include", "x,y")],
            &[("include", "type,x,estateId")],
            &[("include", "type,price,top,left,topLeft,owner,name")],
            &[(
                "include",
                "id,x,y,type,name,top,left,topLeft,updatedAt,owner,estateId,tokenId,price,expiresAt",
            )],
            &[("exclude", "owner")],
            &[("exclude", "price,name")],
            &[("include", "bogus")],
            &[("exclude", "bogus")],
            &[("include", "bogus"), ("exclude", "price")],
            &[("x1", "-1"), ("x2", "2"), ("y1", "-10"), ("y2", "0")],
            &[("x1", "-150"), ("x2", "10"), ("y1", "-10"), ("y2", "20")],
            &[("x1", "1.2"), ("x2", "1.8"), ("y1", "0"), ("y2", "0")],
            &[
                ("x1", "-Infinity"),
                ("x2", "Infinity"),
                ("y1", "-10"),
                ("y2", "2"),
            ],
            &[
                ("x1", "0"),
                ("x2", "0"),
                ("y1", "0"),
                ("y2", "0"),
                ("include", "type,x,y"),
            ],
        ];
        for legacy in [false, true] {
            for pairs in cases {
                let q = query(pairs);
                let tq = TileQuery::parse(&q);
                let streamed = tiles_body(&store, &tq, legacy);
                let reference = reference_tiles_body(&tiles, &q, legacy);
                assert_eq!(
                    String::from_utf8_lossy(&streamed),
                    String::from_utf8_lossy(&reference),
                    "legacy={legacy} query={pairs:?}"
                );
            }
        }

        // Prebuilt default gzipped bodies must inflate to the exact same bytes.
        let defaults = DefaultBodies::build(&store);
        for (legacy, body) in [(true, defaults.v1.unwrap()), (false, defaults.v2.unwrap())] {
            let reference = reference_tiles_body(&tiles, &HashMap::new(), legacy);
            let inflated = gunzip(&body.gzip);
            assert_eq!(inflated, reference, "default body legacy={legacy}");
            assert_eq!(body.identity_len, reference.len());
        }
    }

    #[test]
    fn sparse_extreme_coordinates_do_not_overflow_and_match_reference() {
        let mut tiles = HashMap::new();
        for (x, y) in [(i32::MIN, 0), (0, 0), (i32::MAX, -100_000)] {
            let mut t = owned_tile();
            t.id = coords_to_id(x, y);
            t.x = x;
            t.y = y;
            tiles.insert(t.id.clone(), t);
        }
        let store = TileStore::from_map(tiles.clone());
        assert!(store.get_at(i32::MIN, 0).is_some());
        assert!(store.get_at(i32::MAX, -100_000).is_some());
        assert!(store.get_at(1, 1).is_none());
        let q = query(&[("x1", "-Infinity"), ("x2", "0"), ("y1", "0"), ("y2", "0")]);
        let streamed = tiles_body(&store, &TileQuery::parse(&q), false);
        let reference = reference_tiles_body(&tiles, &q, false);
        assert_eq!(streamed, reference);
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

    async fn get_with(
        state: &Shared,
        uri: &str,
        headers: &[(header::HeaderName, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        use tower::ServiceExt as _;
        let mut req = axum::http::Request::get(uri);
        for (k, v) in headers {
            req = req.header(k, *v);
        }
        let resp = super::super::routes()
            .with_state(state.clone())
            .oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (resp.status(), resp.headers().clone());
        let body = axum::body::to_bytes(resp.into_body(), 1 << 24)
            .await
            .unwrap();
        (status, headers, body.to_vec())
    }

    fn gunzip(body: &[u8]) -> Vec<u8> {
        use std::io::Read as _;
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(body)
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    /// A state serving a fresh 12×2 grid of `owned_tile`s, as right after a
    /// revision swap: nothing in the response cache.
    async fn swapped_state() -> Shared {
        let state = crate::api::tests_support::state_without_db().await;
        let mut tiles = HashMap::new();
        for x in 0..12 {
            for y in 0..2 {
                let mut t = owned_tile();
                (t.id, t.x, t.y) = (coords_to_id(x, y), x, y);
                tiles.insert(t.id.clone(), t);
            }
        }
        state.map.set(super::super::Grid::from_tiles(
            tiles,
            1,
            chrono::Utc::now().naive_utc(),
        ));
        state
    }

    /// The whole grid, also as a bbox that covers it, per route.
    const UNFILTERED: [(&str, bool); 3] = [
        ("/v1/tiles", true),
        ("/v2/tiles", false),
        ("/v2/tiles?x1=-99&x2=99&y1=-99&y2=99", false),
    ];

    #[tokio::test]
    async fn every_representation_of_the_whole_grid_is_served_without_a_build() {
        let state = swapped_state().await;
        // Every build slot taken: a request that needed one would wait and 503.
        let _taken = state
            .map
            .tile_builds()
            .acquire_many(u32::try_from(MAX_CONCURRENT_BUILDS).unwrap())
            .await
            .unwrap();
        let grid = state.map.snapshot().unwrap();
        let gzip = Some("gzip");
        let representations: [(Option<&str>, Option<&str>); 6] = [
            (None, None),
            (Some(""), None),
            (Some("identity"), None),
            (Some("gzip;q=0, identity"), None),
            (Some("gzip;q=0.5, identity"), None),
            (Some("br, gzip;q=0.8"), gzip),
        ];
        for (uri, legacy) in UNFILTERED {
            let expected = tiles_body(&grid.tiles, &TileQuery::ALL, legacy);
            let mut etags = Vec::new();
            for (accept, encoding) in representations {
                let headers: Vec<(header::HeaderName, &str)> = accept
                    .map(|a| (header::ACCEPT_ENCODING, a))
                    .into_iter()
                    .collect();
                let (status, h, body) = get_with(&state, uri, &headers).await;
                let case = format!("{uri} with {accept:?}");
                assert_eq!(status, StatusCode::OK, "{case}");
                assert_eq!(
                    h.get(header::CONTENT_ENCODING).map(|v| v.to_str().unwrap()),
                    encoding,
                    "{case}"
                );
                assert_eq!(h[header::VARY], "accept-encoding", "{case}");
                let decoded = if encoding.is_some() {
                    gunzip(&body)
                } else {
                    body
                };
                assert_eq!(decoded, expected, "{case}: the same body either way");
                if encoding.is_none() {
                    assert_eq!(
                        h[header::CONTENT_LENGTH],
                        expected.len().to_string(),
                        "{case}"
                    );
                }
                etags.push(h[header::ETAG].clone());
            }
            assert!(etags.windows(2).all(|w| w[0] == w[1]), "{uri}: one ETag");
            // Revalidation in either representation.
            let etag = etags[0].to_str().unwrap();
            for accept in ["gzip", "identity"] {
                let (status, h, body) = get_with(
                    &state,
                    uri,
                    &[
                        (header::ACCEPT_ENCODING, accept),
                        (header::IF_NONE_MATCH, etag),
                    ],
                )
                .await;
                assert_eq!(status, StatusCode::NOT_MODIFIED, "{uri} {accept}");
                assert!(body.is_empty(), "{uri} {accept}");
                assert_eq!(h[header::VARY], "accept-encoding", "{uri} {accept}");
            }
        }
        assert_eq!(state.map.tiles_builds(), 0, "no request built a body");
    }

    #[tokio::test]
    async fn the_whole_grid_is_refused_when_no_representation_is_acceptable() {
        let state = swapped_state().await;
        for (uri, _) in UNFILTERED {
            let (_, ok, _) = get_with(&state, uri, &[(header::ACCEPT_ENCODING, "gzip")]).await;
            let etag = ok[header::ETAG].to_str().unwrap().to_string();
            for accept in [
                "br, identity;q=0",
                "*;q=0",
                "br;q=1, gzip;q=0, identity;q=0",
            ] {
                for validator in [None, Some(etag.as_str())] {
                    let mut headers = vec![(header::ACCEPT_ENCODING, accept)];
                    headers.extend(validator.map(|v| (header::IF_NONE_MATCH, v)));
                    let (status, h, _) = get_with(&state, uri, &headers).await;
                    let case = format!("{uri} with {accept:?}, If-None-Match {validator:?}");
                    assert_eq!(status, StatusCode::NOT_ACCEPTABLE, "{case}");
                    assert_eq!(h[header::VARY], "accept-encoding", "{case}");
                    assert_eq!(h[header::CACHE_CONTROL], "no-store", "{case}");
                }
            }
        }
        assert_eq!(state.map.tiles_builds(), 0);
    }

    #[tokio::test]
    async fn a_filtered_or_projected_request_keeps_the_per_request_body() {
        let state = swapped_state().await;
        for uri in ["/v2/tiles?x1=0&x2=3&y1=0&y2=0", "/v1/tiles?include=x,y"] {
            let (status, h, body) =
                get_with(&state, uri, &[(header::ACCEPT_ENCODING, "gzip")]).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert!(h.get(header::CONTENT_ENCODING).is_none(), "{uri}");
            assert!(h.get(header::VARY).is_none(), "{uri}");
            serde_json::from_slice::<Value>(&body).unwrap();
        }
        assert_eq!(state.map.tiles_builds(), 2);
    }

    #[test]
    fn negotiation_follows_the_weights() {
        let pick = |v: Option<&str>, stored: bool| {
            let mut h = HeaderMap::new();
            if let Some(v) = v {
                h.insert(header::ACCEPT_ENCODING, v.parse().unwrap());
            }
            negotiate(&h, stored)
        };
        let (gzip, identity) = (Some(Coding::Gzip), Some(Coding::Identity));
        assert_eq!(pick(None, true), identity, "no header: identity");
        assert_eq!(pick(Some(""), true), identity, "empty: identity only");
        assert_eq!(pick(Some("gzip"), true), gzip);
        assert_eq!(
            pick(Some("deflate, GZIP ; Q=0.5"), true),
            gzip,
            "an unnamed identity comes last"
        );
        assert_eq!(pick(Some("gzip;q=0.5, identity"), true), identity);
        assert_eq!(
            pick(Some("gzip;q=0.5, *"), true),
            identity,
            "* weighs identity"
        );
        assert_eq!(pick(Some("gzip, identity;q=0.5"), true), gzip);
        assert_eq!(pick(Some("x-gzip"), true), gzip);
        assert_eq!(pick(Some("*"), true), gzip, "a tie goes to gzip");
        assert_eq!(pick(Some("br, deflate"), true), identity);
        assert_eq!(pick(Some("gzip;q=0"), true), identity);
        assert_eq!(
            pick(Some("gzip;q=0.0, *"), true),
            identity,
            "an explicit refusal wins over *"
        );
        assert_eq!(pick(Some("gzip, identity;q=0"), true), gzip);
        assert_eq!(pick(Some("br, identity;q=0"), true), None);
        assert_eq!(pick(Some("*;q=0"), true), None);
        assert_eq!(pick(Some("identity;q=0, *"), true), gzip);
        assert_eq!(
            pick(Some("gzip"), false),
            identity,
            "nothing stored: identity"
        );
        assert_eq!(pick(Some("gzip, identity;q=0"), false), None);
    }

    /// A projection: a key the per-request path builds (the whole grid is
    /// served from the stored body).
    fn projected() -> HashMap<String, String> {
        HashMap::from([("include".to_string(), "x,y".to_string())])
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
                    serve_tiles(&state, &HeaderMap::new(), &projected(), false)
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

    #[test]
    fn a_build_whose_request_goes_away_is_published_and_not_repeated() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap()
            .block_on(cancel_queued_build());
    }

    async fn cancel_queued_build() {
        let state = crate::api::tests_support::state_without_db().await;
        let tile = owned_tile();
        state.map.set(super::super::Grid::from_tiles(
            HashMap::from([(tile.id.clone(), tile)]),
            1,
            chrono::Utc::now().naive_utc(),
        ));
        // Occupy the only blocking thread until the request has dropped its
        // join handle. Even a one-tile build must still be queued at that point.
        let (release, held) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            held.recv_timeout(crate::shared::test_wait::HANG_GUARD)
        });
        let (headers, q) = (HeaderMap::new(), projected());
        // The first request starts its build on the blocking pool and goes
        // away while it waits for it.
        {
            let gone = serve_tiles(&state, &headers, &q, false);
            tokio::pin!(gone);
            assert!(futures::poll!(&mut gone).is_pending());
        }
        assert_eq!(state.map.tiles_builds(), 1);

        // The next request must join that flight before the cache is filled.
        let next = serve_tiles(&state, &headers, &q, false);
        tokio::pin!(next);
        assert!(futures::poll!(&mut next).is_pending());
        assert_eq!(state.map.tiles_builds(), 1);
        release.send(()).unwrap();
        blocker.await.unwrap().unwrap();
        let resp = next.await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 8 << 20)
            .await
            .unwrap();
        let grid = state.map.snapshot().unwrap();
        assert!(body.as_ref() == tiles_body(&grid.tiles, &TileQuery::parse(&q), false).as_slice());
        assert_eq!(state.map.tiles_builds(), 1, "no second build ran");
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
        let (headers, q) = (HeaderMap::new(), projected());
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

    /// [`super::land_version`] of `tiles` as a grid holds them.
    fn land_version(tiles: &HashMap<String, Tile>) -> String {
        super::land_version(TileStore::from_map(tiles.clone()).entries())
    }

    /// [`super::overlay_version`] of `tiles` as a grid holds them.
    fn overlay_version(land_version: &str, tiles: &HashMap<String, Tile>) -> String {
        super::overlay_version(land_version, TileStore::from_map(tiles.clone()).entries())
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
