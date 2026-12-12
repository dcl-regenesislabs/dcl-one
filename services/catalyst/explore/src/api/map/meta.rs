// from: atlas-server@b20adc5dbeb7555e80bacb0b2a84ecf599247c33:src/modules/district/data/{districts,contributions}.json (districts.json, contributions.json, byte for byte)
//! The atlas API's JSON routes: the OpenSea-shaped LAND and Estate metadata
//! (`/v2/parcels/{x}/{y}`, `/v2/estates/{id}`, `/v2/contracts/{address}/
//! tokens/{id}`), the district documents (`/v2/districts[/{id}]`,
//! `/v2/addresses/{address}/contributions`) and the probes (`/ping`,
//! `/ready`). The old handlers read the squid `parcel`/`estate`/`data`
//! tables; v2 has no squid database, so the token id, the name and the
//! estate membership come from the built tile grid (which fills a tile's
//! `name` and `tokenId` from the same LAND data), the token id is
//! derived from the coordinates when the grid carries none. A parcel is
//! named and described by its own LAND data document, read per request
//! through Shop's reader (`LandMarket::parcel_data`); while that read has no
//! answer, it takes the tile's name and an empty description, uncached. A
//! live estate's name comes from its tiles and its description from the grid's
//! estate descriptions (empty without one). An estate the
//! grid does not hold answers from the LAND index when that index proves it
//! minted and holding no LAND (a dissolved estate, size 0), named by its
//! latest Estate data document; that answer, and the 404 of an estate
//! neither source holds, is not validated on the grid stamp. The district
//! and contribution documents are upstream's vendored data at the revision
//! production still serves (42 districts, 1,695 contributing addresses; the
//! old crate and atlas-server `8b2c3620`, #142, ship them as `[]`/`{}` while
//! `api.decentraland.org` kept answering the earlier data, which the
//! conformance fixtures `explore/api/district*` captured).

use std::collections::HashMap;
use std::sync::OnceLock;

use alloy_primitives::U256;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::Shared;
use super::{Grid, http_cache};
use crate::casts;
use crate::land_authz::DissolvedEstate;

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct NftAttribute {
    pub trait_type: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub value: i64,
    pub display_type: String,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "map/"))]
pub struct NftMetadata {
    pub id: String,
    pub name: String,
    pub description: String,
    pub image: String,
    pub external_url: Option<String>,
    pub background_color: String,
    pub attributes: Vec<NftAttribute>,
}

const PROXIMITY_JSON: &str = include_str!("proximity.json");
const DISTRICTS_JSON: &str = include_str!("districts.json");
const CONTRIBUTIONS_JSON: &str = include_str!("contributions.json");

#[derive(Debug, Clone, Deserialize)]
struct CoordProximity {
    district: Option<i64>,
    plaza: Option<i64>,
    road: Option<i64>,
}

fn proximity_table() -> &'static HashMap<String, CoordProximity> {
    static T: OnceLock<HashMap<String, CoordProximity>> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(PROXIMITY_JSON).expect("proximity.json must parse"))
}

fn min_proximity(coords: &[(i32, i32)]) -> Option<(Option<i64>, Option<i64>, Option<i64>)> {
    let t = proximity_table();
    let (mut district, mut plaza, mut road): (Option<i64>, Option<i64>, Option<i64>) =
        (None, None, None);
    let mut any = false;
    let keep_min = |slot: &mut Option<i64>, v: Option<i64>| {
        if let Some(v) = v
            && slot.is_none_or(|cur| v < cur)
        {
            *slot = Some(v);
        }
    };
    for (x, y) in coords {
        if let Some(cp) = t.get(&format!("{x},{y}")) {
            any = true;
            keep_min(&mut district, cp.district);
            keep_min(&mut plaza, cp.plaza);
            keep_min(&mut road, cp.road);
        }
    }
    any.then_some((district, plaza, road))
}

fn distance_attr(name: &str, value: i64) -> NftAttribute {
    NftAttribute {
        trait_type: format!("Distance to {name}"),
        value,
        display_type: "number".into(),
    }
}

/// The minimum distance to a district, plaza and road over `coords`, in
/// that order, each only when known for at least one coordinate.
pub fn append_proximity(attributes: &mut Vec<NftAttribute>, coords: &[(i32, i32)]) {
    let Some((district, plaza, road)) = min_proximity(coords) else {
        return;
    };
    if let Some(d) = district {
        attributes.push(distance_attr("District", d));
    }
    if let Some(p) = plaza {
        attributes.push(distance_attr("Plaza", p));
    }
    if let Some(r) = road {
        attributes.push(distance_attr("Road", r));
    }
}

pub fn districts() -> &'static Vec<Value> {
    static D: OnceLock<Vec<Value>> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(DISTRICTS_JSON).expect("districts.json must parse"))
}

pub fn district(id: &str) -> Option<&'static Value> {
    districts()
        .iter()
        .find(|d| d.get("id").and_then(Value::as_str) == Some(id))
}

fn contributions() -> &'static HashMap<String, Value> {
    static C: OnceLock<HashMap<String, Value>> = OnceLock::new();
    C.get_or_init(|| {
        serde_json::from_str(CONTRIBUTIONS_JSON).expect("contributions.json must parse")
    })
}

pub fn contributions_for(address: &str) -> Value {
    contributions()
        .get(&address.to_lowercase())
        .cloned()
        .unwrap_or_else(|| Value::Array(vec![]))
}

/// LAND's `_encodeTokenId`: the signed x in the high 128 bits, the signed
/// y in the low 128 (`land_authz::decode_land_token_id` is the inverse),
/// as the decimal string the old squid rows carried.
pub fn encode_land_token_id(x: i32, y: i32) -> String {
    let hi = U256::from(i128::from(x).cast_unsigned()).wrapping_shl(128);
    let lo = U256::from(i128::from(y).cast_unsigned());
    (hi | lo).to_string()
}

/// A decimal LAND token id back to its coordinates (the low 32 bits of
/// each half carry the sign, as the SQL twin decodes them).
#[allow(
    clippy::cast_possible_truncation,
    reason = "keeps the low 32 bits of each half by design"
)]
pub fn decode_land_token_id(decimal: &str) -> Option<(i32, i32)> {
    let v = U256::from_str_radix(decimal.trim(), 10).ok()?;
    let hi: u128 = v.wrapping_shr(128).to::<u128>();
    let lo: u128 = (v & U256::from(u128::MAX)).to::<u128>();
    Some(((hi as u32).cast_signed(), (lo as u32).cast_signed()))
}

fn finalize(mut resp: Response, last: i64) -> Response {
    http_cache::apply(
        &mut resp,
        last,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    );
    resp
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "ok": false, "error": "Not Found" })),
    )
        .into_response()
}

fn ok_nft(nft: NftMetadata) -> Response {
    (
        StatusCode::OK,
        Json(serde_json::to_value(nft).unwrap_or(Value::Null)),
    )
        .into_response()
}

/// What the parcel documents know of a LAND's own data document.
pub(crate) enum ParcelDocument {
    /// Shop answered: the document, or `None` when the LAND has none.
    Read(Option<super::ParcelData>),
    /// No answer (no LAND index or Shop reader attached, the nft index not
    /// published, a database error, no read slot in time, or the backoff
    /// after one of those): not a fact about the parcel, so the
    /// document built without it is never cached.
    Unknown,
}

/// LAND `token_id`'s data document, read through Shop's reader on this
/// node's LAND chain and registry. An answer is reused for
/// `PARCEL_DOC_TTL`; at most `PARCEL_READS` reads run at once; and after a
/// refused or failed read none is made for `PARCEL_REFUSED_BACKOFF`, so a
/// burst of uncached requests, or one during an outage, costs the shared
/// pool little.
pub(crate) async fn parcel_document(state: &Shared, token_id: &str) -> ParcelDocument {
    let map = &state.map;
    let key = token_id.to_string();
    if let Some(data) = map.parcel_docs.get_fresh(&key) {
        return ParcelDocument::Read(data);
    }
    if map
        .parcel_refused_until
        .lock()
        .is_some_and(|until| std::time::Instant::now() < until)
    {
        return ParcelDocument::Unknown;
    }
    let (Some(land), Some(market)) = (state.land_authz.get(), state.land_market.get()) else {
        return ParcelDocument::Unknown;
    };
    let Some(chain_id) = super::build::land_chain_id(&land.settings.network) else {
        return ParcelDocument::Unknown;
    };
    let Ok(Ok(_slot)) =
        tokio::time::timeout(super::PARCEL_READ_WAIT, map.parcel_reads.acquire()).await
    else {
        tracing::debug!("parcel metadata: every LAND data read slot is taken");
        return ParcelDocument::Unknown;
    };
    // Read by a request this one waited behind.
    if let Some(data) = map.parcel_docs.get_fresh(&key) {
        return ParcelDocument::Read(data);
    }
    let refuse = || {
        *map.parcel_refused_until.lock() =
            Some(std::time::Instant::now() + super::PARCEL_REFUSED_BACKOFF);
        ParcelDocument::Unknown
    };
    let mut conn = match state.pool.acquire().await {
        Ok(conn) => conn,
        Err(e) => {
            tracing::warn!(error = %e, "parcel metadata: no connection for the LAND data read");
            return refuse();
        }
    };
    match market
        .parcel_data(
            &mut conn,
            chain_id,
            &land.settings.land_registry,
            token_id,
            chrono::Utc::now(),
        )
        .await
    {
        Ok(data) => {
            map.parcel_docs.insert(key, data.clone());
            ParcelDocument::Read(data)
        }
        Err(super::LandMarketError::Unready(source, why)) => {
            tracing::debug!(?source, %why, "parcel metadata: LAND data not ready");
            refuse()
        }
        Err(super::LandMarketError::Failed(e)) => {
            tracing::warn!(error = %format!("{e:#}"), "parcel metadata: LAND data read failed");
            refuse()
        }
    }
}

/// The parcel at `x,y` the grid holds, named and described by its own data
/// document (`Parcel x,y` and an empty description without one, as the
/// atlas's `buildParcel`), and whether that document was read: without it
/// the name is the tile's (an estate parcel's is its estate's) and the
/// description empty.
pub(crate) async fn parcel_nft(
    state: &Shared,
    grid: &Grid,
    x: i32,
    y: i32,
) -> Option<(NftMetadata, bool)> {
    let tile = grid.tiles.get_at(x, y)?;
    let token_id = tile
        .token_id
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| encode_land_token_id(x, y));
    let (name, description, read) = match parcel_document(state, &token_id).await {
        ParcelDocument::Read(data) => {
            let (name, description) = data.map_or((None, None), |d| (d.name, d.description));
            (name, description.unwrap_or_default(), true)
        }
        ParcelDocument::Unknown => (tile.name.clone(), String::new(), false),
    };
    let mut attributes = vec![
        NftAttribute {
            trait_type: "X".into(),
            value: x as i64,
            display_type: "number".into(),
        },
        NftAttribute {
            trait_type: "Y".into(),
            value: y as i64,
            display_type: "number".into(),
        },
    ];
    append_proximity(&mut attributes, &[(x, y)]);
    let s = &state.settings;
    let nft = NftMetadata {
        name: name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Parcel {x},{y}")),
        description,
        image: format!(
            "{}/parcels/{x}/{y}/map.png?size=24&width=1024&height=1024",
            s.map_image_base_url
        ),
        external_url: s.map_external_base_url.as_ref().map(|b| {
            format!(
                "{b}/contracts/{}/tokens/{token_id}",
                s.land_contract_address
            )
        }),
        background_color: "000000".into(),
        attributes,
        id: token_id,
    };
    Some((nft, read))
}

/// A document built without the parcel's data document: never stored.
fn uncacheable(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// Owned parcels first, then every parcel carrying the estate id (the
/// `map.png` estate selection's rule); the estate's name is the name its
/// tiles carry and its description comes from the grid's estate descriptions.
pub(crate) fn estate_nft(state: &Shared, grid: &Grid, id: &str) -> Option<NftMetadata> {
    let coords: Vec<(i32, i32)> = grid
        .estates_owned
        .get(id)
        .filter(|v| !v.is_empty())
        .or_else(|| grid.estates_all.get(id))
        .cloned()
        .unwrap_or_default();
    if coords.is_empty() {
        return None;
    }
    let name = coords
        .iter()
        .filter_map(|&(x, y)| grid.tiles.get_at(x, y))
        .filter_map(|t| t.name.clone())
        .find(|n| !n.is_empty())
        .unwrap_or_default();
    let description = grid
        .estate_descriptions
        .get(id)
        .cloned()
        .unwrap_or_default();
    Some(estate_document(state, id, name, description, &coords))
}

/// An estate the LAND index proves minted and empty (the atlas's
/// `buildDissolvedEstate`): its latest data document's name and
/// description, size 0, no proximity.
pub(crate) fn dissolved_estate_nft(
    state: &Shared,
    id: &str,
    data: crate::land_authz::EstateData,
) -> NftMetadata {
    estate_document(state, id, data.name, data.description, &[])
}

fn estate_document(
    state: &Shared,
    id: &str,
    name: String,
    description: String,
    coords: &[(i32, i32)],
) -> NftMetadata {
    let mut attributes = vec![NftAttribute {
        trait_type: "Size".into(),
        value: casts::len_i64(coords.len()),
        display_type: "number".into(),
    }];
    append_proximity(&mut attributes, coords);
    let s = &state.settings;
    NftMetadata {
        id: id.to_string(),
        name,
        description,
        image: format!(
            "{}/estates/{id}/map.png?size=24&width=1024&height=1024",
            s.map_image_base_url
        ),
        external_url: s
            .map_external_base_url
            .as_ref()
            .map(|b| format!("{b}/contracts/{}/tokens/{id}", s.estate_contract_address)),
        background_color: "000000".into(),
        attributes,
    }
}

/// A grid answer: 304 when the request's `If-Modified-Since` covers the
/// grid stamp, else `resp` with that stamp as its validator.
fn validated(headers: &HeaderMap, last: i64, resp: impl FnOnce() -> Response) -> Response {
    match http_cache::not_modified(
        headers,
        last,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        Some(not_modified) => not_modified,
        None => finalize(resp(), last),
    }
}

/// An estate id as the grid and the LAND index both spell it: the decimal
/// of the number, so `0500` and `+500` name estate `500`. `None` when `id`
/// is not a number.
pub(crate) fn canonical_estate_id(id: &str) -> Option<String> {
    id.parse::<i64>().ok().map(|n| n.to_string())
}

/// The document of estate `id` (canonical decimal). One the grid holds is a grid
/// answer ([`validated`]). One it does not hold answers from the LAND index:
/// 200 when dissolved, 404 otherwise. The grid stamp says nothing of the
/// index, so that answer carries the cache policy without `Last-Modified`
/// and is never 304. A 404 the index could not decide (none attached, not
/// ready, a database error) is `no-store`: only a definite one (never
/// minted, holding LAND) may be cached downstream.
async fn estate_response(
    state: &Shared,
    headers: &HeaderMap,
    last: i64,
    grid: &Grid,
    id: &str,
) -> Response {
    if let Some(nft) = estate_nft(state, grid, id) {
        return validated(headers, last, || ok_nft(nft));
    }
    let dissolved = match state.land_authz.get() {
        Some(land) => land.dissolved_estate(id).await,
        None => DissolvedEstate::Unknown,
    };
    let mut resp = match dissolved {
        DissolvedEstate::Dissolved(data) => ok_nft(dissolved_estate_nft(state, id, data)),
        DissolvedEstate::NotDissolved => not_found(),
        DissolvedEstate::Unknown => return uncacheable(not_found()),
    };
    http_cache::apply_policy(
        &mut resp,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    );
    resp
}

/// `/v2/parcels/{x}/{y}`. A document read with the parcel's data document
/// carries the cache policy but no validator: the data document is read
/// apart from the grid, so the grid stamp cannot tell whether it changed
/// (it stops moving while the grid waits for a source the read does not).
/// Built without that document, it is `no-store`.
pub async fn get_parcel(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((x, y)): Path<(String, String)>,
) -> Response {
    let Some(grid) = state.map.snapshot() else {
        return state.map.unavailable();
    };
    let last = grid.last_updated_at;
    let (Ok(xi), Ok(yi)) = (x.trim().parse::<i32>(), y.trim().parse::<i32>()) else {
        return validated(&headers, last, || {
            (StatusCode::FORBIDDEN, "Invalid x or y").into_response()
        });
    };
    if grid.tiles.get_at(xi, yi).is_none() {
        return validated(&headers, last, not_found);
    }
    match parcel_nft(&state, &grid, xi, yi).await {
        Some((nft, true)) => {
            let mut resp = ok_nft(nft);
            http_cache::apply_policy(
                &mut resp,
                http_cache::DEFAULT_MAX_AGE,
                http_cache::DEFAULT_SWR,
            );
            resp
        }
        Some((nft, false)) => uncacheable(ok_nft(nft)),
        None => finalize(not_found(), last),
    }
}

pub async fn get_estate(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Some(grid) = state.map.snapshot() else {
        return state.map.unavailable();
    };
    let last = grid.last_updated_at;
    let Some(id) = canonical_estate_id(&id) else {
        return validated(&headers, last, || {
            (StatusCode::FORBIDDEN, "Invalid id").into_response()
        });
    };
    estate_response(&state, &headers, last, &grid, &id).await
}

/// A LAND token answers its parcel (immutable: the coordinates are the
/// id), an Estate token its estate; any other contract is 404.
pub async fn get_token(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path((address, id)): Path<(String, String)>,
) -> Response {
    let Some(grid) = state.map.snapshot() else {
        return state.map.unavailable();
    };
    let last = grid.last_updated_at;
    let addr = address.to_lowercase();
    if addr == state.settings.estate_contract_address
        && let Some(id) = canonical_estate_id(&id)
    {
        return estate_response(&state, &headers, last, &grid, &id).await;
    }
    // A LAND document found is not validated on the grid stamp
    // ([`get_parcel`]); it keeps the atlas's cache policy.
    if addr == state.settings.land_contract_address
        && let Some((x, y)) = decode_land_token_id(&id)
        && grid.tiles.get_at(x, y).is_some()
    {
        return match parcel_nft(&state, &grid, x, y).await {
            Some((nft, true)) => {
                let mut resp = ok_nft(nft);
                if let Ok(v) = HeaderValue::from_str(http_cache::LAND_IMMUTABLE_CACHE_CONTROL) {
                    resp.headers_mut().insert(header::CACHE_CONTROL, v);
                }
                resp
            }
            Some((nft, false)) => uncacheable(ok_nft(nft)),
            None => finalize(not_found(), last),
        };
    }
    validated(&headers, last, not_found)
}

pub async fn get_districts(State(state): State<Shared>, headers: HeaderMap) -> Response {
    let last = state.map.last_updated_at();
    if let Some(r) = http_cache::not_modified(
        &headers,
        last,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    finalize(
        Json(json!({ "ok": true, "data": districts() })).into_response(),
        last,
    )
}

pub async fn get_district(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let last = state.map.last_updated_at();
    if let Some(r) = http_cache::not_modified(
        &headers,
        last,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    let resp = match district(&id) {
        Some(d) => Json(json!({ "ok": true, "data": d })).into_response(),
        None => (StatusCode::NOT_FOUND, "Not found").into_response(),
    };
    finalize(resp, last)
}

pub async fn get_contributions(
    State(state): State<Shared>,
    headers: HeaderMap,
    Path(address): Path<String>,
) -> Response {
    let last = state.map.last_updated_at();
    if let Some(r) = http_cache::not_modified(
        &headers,
        last,
        http_cache::DEFAULT_MAX_AGE,
        http_cache::DEFAULT_SWR,
    ) {
        return r;
    }
    finalize(
        Json(json!({ "ok": true, "data": contributions_for(&address) })).into_response(),
        last,
    )
}

pub async fn ping() -> &'static str {
    "ok"
}

pub async fn ready(State(state): State<Shared>) -> Response {
    if state.map.is_ready() {
        (StatusCode::OK, "ok").into_response()
    } else {
        state.map.unavailable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;

    #[test]
    fn land_token_ids_round_trip_with_the_contract_encoding() {
        assert_eq!(encode_land_token_id(0, 0), "0");
        assert_eq!(encode_land_token_id(0, 1), "1");
        assert_eq!(
            encode_land_token_id(1, 0),
            "340282366920938463463374607431768211456"
        );
        // -1,-1: both halves all ones.
        assert_eq!(
            encode_land_token_id(-1, -1),
            "115792089237316195423570985008687907853269984665640564039457584007913129639935"
        );
        for (x, y) in [
            (0, 0),
            (1, 0),
            (0, 1),
            (-1, -1),
            (-150, 150),
            (102, -33),
            (-64, -128),
        ] {
            let id = encode_land_token_id(x, y);
            assert_eq!(decode_land_token_id(&id), Some((x, y)), "{x},{y} -> {id}");
            let hex = format!("0x{:064x}", U256::from_str_radix(&id, 10).unwrap());
            assert_eq!(
                crate::land_authz::decode_land_token_id(&hex),
                Some((x, y)),
                "the land_authz decoder agrees"
            );
        }
        assert_eq!(decode_land_token_id("nope"), None);
    }

    #[test]
    fn proximity_attributes_appended_for_known_coord() {
        let mut attrs: Vec<NftAttribute> = vec![
            NftAttribute {
                trait_type: "X".into(),
                value: 102,
                display_type: "number".into(),
            },
            NftAttribute {
                trait_type: "Y".into(),
                value: -33,
                display_type: "number".into(),
            },
        ];
        append_proximity(&mut attrs, &[(102, -33)]);
        assert!(attrs.len() > 2, "expected proximity traits appended");
        for a in &attrs[2..] {
            assert!(
                a.trait_type.starts_with("Distance to "),
                "unexpected trait_type: {}",
                a.trait_type
            );
            assert_eq!(a.display_type, "number");
        }
        assert!(
            attrs
                .iter()
                .any(|a| a.trait_type == "Distance to Road" && a.value == 4)
        );
        assert_eq!(attrs[2].trait_type, "Distance to Road");
    }

    #[test]
    fn proximity_noop_for_unknown_coord() {
        let mut attrs: Vec<NftAttribute> = vec![];
        append_proximity(&mut attrs, &[(99999, 99999)]);
        assert!(attrs.is_empty());
    }

    #[test]
    fn proximity_takes_the_minimum_over_an_estate() {
        let mut attrs = vec![];
        append_proximity(&mut attrs, &[(102, -33), (18, -139)]);
        let road = attrs
            .iter()
            .find(|a| a.trait_type == "Distance to Road")
            .unwrap();
        assert_eq!(road.value, 0);
        let plaza = attrs
            .iter()
            .find(|a| a.trait_type == "Distance to Plaza")
            .unwrap();
        assert_eq!(plaza.value, 5);
        assert_eq!(
            attrs
                .iter()
                .map(|a| a.trait_type.as_str())
                .collect::<Vec<_>>(),
            ["Distance to Plaza", "Distance to Road"]
        );
    }

    /// The embedded district data is upstream's, not the empty files the old
    /// crate shipped: the SciArt Lab document of the conformance capture
    /// (`tests/fixtures/conformance/explore/api/district-by-id.json`).
    #[test]
    fn the_district_documents_are_upstreams_vendored_data() {
        let all = districts();
        assert_eq!(all.len(), 42);
        let plaza = district("55327350-d9f0-4cae-b0f3-8745a0431099").expect("Genesis Plaza");
        assert_eq!(
            (
                plaza["totalParcels"].clone(),
                plaza["parcels"].as_array().unwrap().len()
            ),
            (Value::Null, 3588),
            "served as upstream vendored it, null and all"
        );
        let sciart = district("ea2c3a3e-bbd6-49d9-814c-3b64b37b057a").expect("SciArt Lab");
        assert_eq!(sciart["name"], "SciArt Lab");
        assert_eq!(sciart["totalParcels"], 208);
        assert_eq!(sciart["parcels"][0], "12,61");
        assert!(district("no-such-district").is_none());
        let rows = contributions_for("0x004398361D0FAD60D7FCF5533D94398EE9FC8DDC");
        assert_eq!(
            rows,
            json!([{"address": "0x004398361d0fad60d7fcf5533d94398ee9fc8ddc", "districtId": "219ac351-e6ce-4e17-8b84-eb008afddf69", "totalParcels": 6}])
        );
        assert_eq!(
            contributions_for("0x8d6f63e382d73cf53858864f673f39e9ff915a1e"),
            json!([]),
            "the contributions capture's address has no rows"
        );
    }

    fn grid_with_estate(id: &str) -> Grid {
        let tile: super::super::tiles::Tile = serde_json::from_value(json!({
            "id": "1,1", "x": 1, "y": 1, "type": "owned", "top": false, "left": false,
            "topLeft": false, "updatedAt": 0, "estateId": id, "name": "Kept"
        }))
        .unwrap();
        Grid::from_tiles(
            [("1,1".to_string(), tile)].into(),
            1,
            chrono::Utc::now().naive_utc(),
        )
    }

    /// `/v2/estates/{id}` and the Estate registry's `/v2/contracts/.../tokens/{id}`.
    async fn estate_and_token_responses(
        state: &Shared,
        id: &str,
        headers: &HeaderMap,
    ) -> [Response; 2] {
        let estate = get_estate(State(state.clone()), headers.clone(), Path(id.into())).await;
        let token = get_token(
            State(state.clone()),
            headers.clone(),
            Path((
                state.settings.estate_contract_address.to_uppercase(),
                id.into(),
            )),
        )
        .await;
        [estate, token]
    }

    async fn estate_and_token(state: &Shared, id: &str) -> [(StatusCode, Value); 2] {
        let body = |resp: Response| async move {
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            )
        };
        let [estate, token] = estate_and_token_responses(state, id, &HeaderMap::new()).await;
        [body(estate).await, body(token).await]
    }

    /// `If-Modified-Since` an hour ahead: the grid stamp never passes it.
    fn revalidating() -> HeaderMap {
        let ahead = chrono::Utc::now().timestamp_millis() + 3_600_000;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_MODIFIED_SINCE,
            http_cache::format_http_date(ahead).parse().unwrap(),
        );
        headers
    }

    /// The grid stamp validates only what the grid answers: an estate it
    /// holds is revalidated as 304, one it does not hold gets its full
    /// answer without `Last-Modified`; with no LAND index attached that 404
    /// decides nothing of the estate and is `no-store`.
    #[tokio::test]
    async fn only_a_grid_estate_is_revalidated_on_the_grid_stamp() {
        let state = crate::api::tests_support::state_without_db().await;
        state.map.set(grid_with_estate("500"));
        for resp in estate_and_token_responses(&state, "500", &revalidating()).await {
            assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
            assert!(resp.headers().contains_key(header::LAST_MODIFIED));
        }
        for resp in estate_and_token_responses(&state, "500", &HeaderMap::new()).await {
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(resp.headers().contains_key(header::LAST_MODIFIED));
        }
        for headers in [revalidating(), HeaderMap::new()] {
            for resp in estate_and_token_responses(&state, "501", &headers).await {
                assert_eq!(resp.status(), StatusCode::NOT_FOUND, "no LAND index");
                assert!(!resp.headers().contains_key(header::LAST_MODIFIED));
                assert_eq!(resp.headers()[header::CACHE_CONTROL], "no-store");
            }
        }
    }

    /// Every spelling of an estate's number answers that estate's document,
    /// from the grid as from the LAND index; what is not a number keeps its
    /// answer on each route.
    #[tokio::test]
    async fn an_estate_id_is_read_as_its_number() {
        let state = crate::api::tests_support::state_without_db().await;
        state.map.set(grid_with_estate("500"));
        let canonical = estate_and_token(&state, "500").await;
        for id in ["0500", "+500", "000500"] {
            let answers = estate_and_token(&state, id).await;
            for (status, body) in &answers {
                assert_eq!(*status, StatusCode::OK, "{id}");
                assert_eq!(body["id"], "500", "{id}");
                assert_eq!(body["name"], "Kept", "{id}");
            }
            assert_eq!(answers, canonical, "{id}");
        }
        for id in ["abc", "5e2", "500 ", "99999999999999999999"] {
            let [(estate, _), (token, _)] = estate_and_token(&state, id).await;
            assert_eq!(estate, StatusCode::FORBIDDEN, "{id}");
            assert_eq!(token, StatusCode::NOT_FOUND, "{id}");
        }
    }

    /// Without a LAND index an estate the grid does not hold stays 404 on
    /// both routes; one it holds answers 200.
    #[tokio::test]
    async fn an_estate_outside_the_grid_is_not_found_without_the_land_index() {
        let state = crate::api::tests_support::state_without_db().await;
        state.map.set(grid_with_estate("500"));
        for (status, body) in estate_and_token(&state, "501").await {
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body, json!({"ok": false, "error": "Not Found"}));
        }
        for (status, body) in estate_and_token(&state, "500").await {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["name"], "Kept");
            assert_eq!(body["attributes"][0]["value"], 1);
        }
    }

    /// atlas-server `handlers.ts` `estateRequestHandler`/`tokenRequestHandler`
    /// and `buildDissolvedEstate`: an estate the grid does not hold answers
    /// 200 when the LAND index proves it minted and empty, named by its
    /// latest data document (empty strings without one); never minted or
    /// still holding LAND answers a cacheable 404, an unready index a
    /// `no-store` one.
    #[tokio::test]
    async fn a_dissolved_estate_answers_from_the_land_index() {
        let Some(db) = crate::api::tests_support::scratch_database().await else {
            return;
        };
        let mut settings = crate::api::Settings::for_tests(crate::api::Sources::defaults());
        settings.map_image_base_url = "https://img.example/v2".into();
        settings.map_external_base_url = Some("https://market.example".into());
        let state = crate::api::tests::node_on_pool_state(settings, db.pool.clone()).await;
        state.map.set(grid_with_estate("500"));
        let land_settings = crate::land_authz::Settings::for_tests();
        let estate = land_settings.estate_registry.clone();
        sqlx::query(
            "INSERT INTO land_authz.token_right (token_address, token_id, updated_block, updated_log) \
             VALUES ($1, 501, 1, 0), ($1, 502, 1, 1), ($1, 503, 1, 3)",
        )
        .bind(&estate)
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
             VALUES (7, 502, 1, 2)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO land_authz.estate_data_event (block_number, log_index, token_address, estate_id, name, description) \
             VALUES (1, 4, $1, 501, 'First', 'first words'), (1, 5, $1, 501, 'Dissolved', 'Once an estate')",
        )
        .bind(&estate)
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(state.attach_land_authz(std::sync::Arc::new(
            crate::land_authz::LandAuthzState::new(
                db.pool.clone(),
                crate::http::Outbound::for_tests(),
                land_settings.clone(),
            )
        )));
        for (status, _) in estate_and_token(&state, "501").await {
            assert_eq!(status, StatusCode::NOT_FOUND, "the index is not ready");
        }
        for resp in estate_and_token_responses(&state, "501", &revalidating()).await {
            assert_eq!(
                resp.status(),
                StatusCode::NOT_FOUND,
                "an unready index is never revalidated on the grid stamp"
            );
            assert!(!resp.headers().contains_key(header::LAST_MODIFIED));
            assert_eq!(
                resp.headers()[header::CACHE_CONTROL],
                "no-store",
                "a 404 the index could not decide is not cached"
            );
        }
        sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) VALUES ($1, $2, $3, 1, 1, timezone('UTC', now()), true)")
            .bind(&land_settings.network)
            .bind(&land_settings.land_registry)
            .bind(&estate)
            .execute(&db.pool)
            .await
            .unwrap();
        for (id, name, description) in [("501", "Dissolved", "Once an estate"), ("503", "", "")] {
            for (status, body) in estate_and_token(&state, id).await {
                assert_eq!(status, StatusCode::OK, "{id}");
                assert_eq!(
                    body,
                    json!({
                        "id": id,
                        "name": name,
                        "description": description,
                        "image": format!("https://img.example/v2/estates/{id}/map.png?size=24&width=1024&height=1024"),
                        "external_url": format!("https://market.example/contracts/{estate}/tokens/{id}"),
                        "background_color": "000000",
                        "attributes": [{"trait_type": "Size", "value": 0, "display_type": "number"}],
                    })
                );
            }
        }
        // Another spelling of a dissolved estate's number is that estate.
        let canonical = estate_and_token(&state, "501").await;
        for id in ["0501", "+501"] {
            let answers = estate_and_token(&state, id).await;
            assert_eq!(answers[0].0, StatusCode::OK, "{id}");
            assert_eq!(answers[0].1["id"], "501", "{id}");
            assert_eq!(answers, canonical, "{id}");
        }
        // Holding LAND, and never minted: a definite 404, cached as any
        // other answer of the index.
        for id in ["502", "999"] {
            for resp in estate_and_token_responses(&state, id, &revalidating()).await {
                assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{id}");
                assert!(!resp.headers().contains_key(header::LAST_MODIFIED));
                assert_eq!(
                    resp.headers()[header::CACHE_CONTROL],
                    "max-age=120, s-maxage=120, stale-while-revalidate=180, public",
                    "{id}"
                );
            }
        }
        // The grid stamp says nothing of the index: a conditional request
        // gets the whole document, without a validator.
        for resp in estate_and_token_responses(&state, "501", &revalidating()).await {
            assert_eq!(resp.status(), StatusCode::OK);
            assert!(!resp.headers().contains_key(header::LAST_MODIFIED));
            assert_eq!(
                resp.headers()[header::CACHE_CONTROL],
                "max-age=120, s-maxage=120, stale-while-revalidate=180, public"
            );
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["name"], "Dissolved");
        }
        for resp in estate_and_token_responses(&state, "500", &revalidating()).await {
            assert_eq!(resp.status(), StatusCode::NOT_MODIFIED, "a grid estate");
        }
        db.teardown().await;
    }

    /// The wire shape the old parity test pinned (`fixtures/nft_parcel.json`).
    #[test]
    fn nft_metadata_envelope_parity() {
        let nft = NftMetadata {
            id: "0".into(),
            name: "Parcel 0,0".into(),
            description: String::new(),
            image: "https://example.test/v2/parcels/0/0/map.png?size=24&width=1024&height=1024"
                .into(),
            external_url: None,
            background_color: "000000".into(),
            attributes: vec![
                NftAttribute {
                    trait_type: "X".into(),
                    value: 0,
                    display_type: "number".into(),
                },
                NftAttribute {
                    trait_type: "Y".into(),
                    value: 0,
                    display_type: "number".into(),
                },
            ],
        };
        let wire = serde_json::to_string(&nft).unwrap();
        let keys: Vec<&str> = wire
            .split('"')
            .skip(1)
            .step_by(2)
            .filter(|k| {
                [
                    "id",
                    "name",
                    "description",
                    "image",
                    "external_url",
                    "background_color",
                    "attributes",
                ]
                .contains(k)
            })
            .collect();
        assert_eq!(
            keys,
            [
                "id",
                "name",
                "description",
                "image",
                "external_url",
                "background_color",
                "attributes"
            ],
            "NFT wire key order drifted"
        );
        let got: Value = serde_json::from_str(&wire).unwrap();
        assert!(
            got["external_url"].is_null(),
            "external_url must serialize null"
        );
        assert_eq!(got["background_color"], "000000");
        let attr = serde_json::to_string(&nft.attributes[0]).unwrap();
        assert!(
            attr.starts_with("{\"trait_type\":\"X\",\"value\":0,\"display_type\":\"number\"}"),
            "{attr}"
        );
    }

    /// `/v2/parcels/1/1` and its LAND token, with `headers`.
    async fn parcel_and_token(
        state: &Shared,
        headers: &HeaderMap,
    ) -> [(StatusCode, HeaderMap, Value); 2] {
        let parcel = get_parcel(
            State(state.clone()),
            headers.clone(),
            Path(("1".into(), "1".into())),
        )
        .await;
        let token = get_token(
            State(state.clone()),
            headers.clone(),
            Path((
                state.settings.land_contract_address.clone(),
                encode_land_token_id(1, 1),
            )),
        )
        .await;
        let mut out = Vec::new();
        for resp in [parcel, token] {
            let (status, headers) = (resp.status(), resp.headers().clone());
            let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap();
            out.push((
                status,
                headers,
                serde_json::from_slice(&bytes).unwrap_or(Value::Null),
            ));
        }
        out.try_into().unwrap()
    }

    /// A node holding the grid of [`grid_with_estate`] and the LAND index,
    /// with `market` as Shop's reader when given.
    async fn parcel_node(
        pool: &sqlx::PgPool,
        market: Option<std::sync::Arc<crate::api::tests::ParcelDataStub>>,
    ) -> Shared {
        let settings = crate::api::Settings::for_tests(crate::api::Sources::defaults());
        let state = crate::api::tests::node_on_pool_state(settings, pool.clone()).await;
        state.map.set(grid_with_estate("500"));
        assert!(state.attach_land_authz(std::sync::Arc::new(
            crate::land_authz::LandAuthzState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                crate::land_authz::Settings::for_tests(),
            )
        )));
        if let Some(market) = market {
            assert!(state.attach_land_market(market));
        }
        state
    }

    fn docs(doc: Option<super::super::ParcelData>) -> crate::api::tests::ParcelAnswers {
        crate::api::tests::ParcelAnswers::Docs(
            doc.into_iter()
                .map(|d| (encode_land_token_id(1, 1), d))
                .collect(),
        )
    }

    fn data(name: Option<&str>, description: Option<&str>) -> super::super::ParcelData {
        super::super::ParcelData {
            name: name.map(str::to_string),
            description: description.map(str::to_string),
        }
    }

    /// atlas-server `buildParcel`: a parcel is named and described by its
    /// own data document, never its estate's, `Parcel x,y` and "" without
    /// one. The document is read apart from the grid, so the grid stamp
    /// never validates it. Without an answer from Shop the tile's name is
    /// served, uncached.
    #[tokio::test]
    async fn a_parcel_takes_its_own_data_document() {
        use crate::api::tests::{ParcelAnswers, ParcelDataStub};
        let Some(db) = crate::api::tests_support::scratch_database().await else {
            return;
        };
        let undecided = |answers: [(StatusCode, HeaderMap, Value); 2], why: &str| {
            for (status, headers, body) in answers {
                assert_eq!(status, StatusCode::OK, "{why}");
                assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{why}");
                assert!(!headers.contains_key(header::LAST_MODIFIED), "{why}");
                assert_eq!(body["name"], "Kept", "{why}: the tile's name");
                assert_eq!(body["description"], "", "{why}");
            }
        };
        let none = HeaderMap::new();
        let node = parcel_node(&db.pool, None).await;
        undecided(
            parcel_and_token(&node, &none).await,
            "no Shop reader attached",
        );
        for (answers, why) in [
            (ParcelAnswers::Unready, "the nft index not published"),
            (ParcelAnswers::Failed, "a database error"),
        ] {
            let market = ParcelDataStub::new(answers);
            let node = parcel_node(&db.pool, Some(market.clone())).await;
            undecided(parcel_and_token(&node, &none).await, why);
            assert_eq!(
                market.reads(),
                1,
                "{why}: the next read waits out the backoff"
            );
        }

        let market = ParcelDataStub::new(docs(Some(data(Some("Corner"), Some("By the plaza")))));
        let node = parcel_node(&db.pool, Some(market.clone())).await;
        // A conditional request the grid stamp would answer 304.
        for headers in [none.clone(), revalidating()] {
            let [(ps, ph, pb), (ts, th, tb)] = parcel_and_token(&node, &headers).await;
            assert_eq!((ps, ts), (StatusCode::OK, StatusCode::OK));
            for body in [&pb, &tb] {
                assert_eq!(body["name"], "Corner");
                assert_eq!(body["description"], "By the plaza");
            }
            for h in [&ph, &th] {
                assert!(!h.contains_key(header::LAST_MODIFIED), "no grid validator");
            }
            assert_ne!(ph[header::CACHE_CONTROL], "no-store");
            assert_eq!(
                th[header::CACHE_CONTROL],
                http_cache::LAND_IMMUTABLE_CACHE_CONTROL
            );
        }
        assert_eq!(market.reads(), 1, "the document is reused, not read again");

        for (answer, why) in [
            (Some(data(Some(""), None)), "an empty name"),
            (None, "no document"),
        ] {
            let node = parcel_node(&db.pool, Some(ParcelDataStub::new(docs(answer)))).await;
            for (status, headers, body) in parcel_and_token(&node, &none).await {
                assert_eq!(status, StatusCode::OK, "{why}");
                assert_ne!(headers[header::CACHE_CONTROL], "no-store", "{why}");
                assert_eq!(body["name"], "Parcel 1,1", "{why}: never the estate's name");
                assert_eq!(body["description"], "", "{why}");
            }
        }
        db.teardown().await;
    }

    #[tokio::test]
    async fn live_estate_carries_its_description_from_the_grid_and_roundtrips() {
        let tile: super::super::tiles::Tile = serde_json::from_value(json!({
            "id": "1,1", "x": 1, "y": 1, "type": "owned", "top": false, "left": false,
            "topLeft": false, "updatedAt": 0, "estateId": "500", "name": "Kept"
        }))
        .unwrap();
        let tiles: HashMap<String, super::super::tiles::Tile> = [("1,1".to_string(), tile)].into();
        let empty_body = super::super::build::canonical_body_with_estates(&tiles, &HashMap::new());
        let empty_json: Value = serde_json::from_slice(&empty_body).unwrap();
        assert!(empty_json.get("estateDescriptions").is_none());
        assert_eq!(empty_body, super::super::build::canonical_body(&tiles));

        let descriptions: HashMap<String, String> = [(
            "500".to_string(),
            "The first estate to be ever created".to_string(),
        )]
        .into();
        let body = super::super::build::canonical_body_with_estates(&tiles, &descriptions);
        let loaded = Grid::from_json(
            &body,
            1_700_000_000_000,
            chrono::Utc::now().naive_utc(),
            None,
        )
        .unwrap();

        let state = crate::api::tests_support::state_without_db().await;
        state.map.set(loaded);
        for (status, body) in estate_and_token(&state, "500").await {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["name"], "Kept");
            assert_eq!(body["description"], "The first estate to be ever created");
        }
        for resp in estate_and_token_responses(&state, "500", &revalidating()).await {
            assert_eq!(resp.status(), StatusCode::NOT_MODIFIED);
            assert!(resp.headers().contains_key(header::LAST_MODIFIED));
        }

        // Without an entry in estate_descriptions, description falls back to "".
        state.map.set(grid_with_estate("500"));
        for (status, body) in estate_and_token(&state, "500").await {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["description"], "");
        }
    }
}
