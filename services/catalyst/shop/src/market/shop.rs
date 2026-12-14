// from: marketplace-server src/ports/shop-catalog/component.ts (couponJoin), catalyrst/crates/catalyrst-market/src/handlers/shop_catalog.rs, catalyrst/crates/catalyrst-market/src/ports/shop_catalog/types.rs, catalyrst/crates/catalyrst-market/src/ports/shop_catalog/sql.rs, catalyrst/crates/catalyrst-market/src/ports/shop_catalog/component.rs, catalyrst/crates/catalyrst-market/src/ports/shop_catalog/unified/mod.rs, catalyrst/crates/catalyrst-market/src/ports/shop_catalog/unified/params.rs, catalyrst/crates/catalyrst-market/src/handlers/suggestions.rs (the fallback envelope), catalyrst/crates/catalyrst-market/src/handlers/coupons.rs (the route list)
//! The shop's feeds (`/v3/catalog/shop|legacy|unified|related|trending|
//! creators|importable|suggested`) over the items mirror and the trades
//! mirror. The old feeds joined `mv_trades` to the squid's item, nft and
//! metadata tables and a coupon table; here every listing resolves to a row
//! of `shop.items` (an item order by its item id, an nft order by
//! `token_id >> 216`), so what the mirror does not carry the shop does not
//! sell: LAND, estate and name resales wait for the nft indexer. A native
//! primary carries the creator's best live coupon from `shop.coupons`
//! (paired with the marketplace version and chain the listing settles on):
//! it is priced, filtered (`discounted`) and sorted at the sale price, with
//! the list price as the compare-at; every other branch has no sale. The credit price of a
//! MANA listing uses the economy price snapshot (`items::mana_usd_rate`;
//! the price envelope without a fresh one).
//! `/v3/catalog/trending` and `/v3/catalog/creators` rank on the sales
//! signal (`trending_sales`: the last days of the published sales history on
//! the request's snapshot where the node serves the mainnet sales index, else
//! the collections subgraphs' `sales`; at most 1000 rows per network), so a window
//! longer than those rows cover is truncated to them, and a creator's
//! `totalSales` is the windowed count rather than all time.
//! `/v3/catalog/suggested` ranks the co-ownership neighbours of a wallet's
//! holdings and the request's seeds (`neighbours`, built from the nft
//! index), with the trending floor filling the rest and answering alone
//! until a build exists (`personalized: false`). Coupons are stored and
//! served by `/v1/coupons` (`coupons`). Listing pages read current proofs
//! from their own snapshot.

#[path = "shop_queries.rs"]
mod queries;
use queries::ReferenceItem;
pub(crate) use queries::coupon_pairings;
#[cfg(test)]
pub(crate) use queries::trades_read_by;
pub use queries::{
    FeedClock, build_importable_listings_sql, build_items_by_keys_sql, build_legacy_listings_sql,
    build_related_items_sql, build_shop_listings_sql, build_unified_items_offers_sql,
    build_unified_items_sql, build_unified_listings_sql,
};
pub(crate) use queries::{
    TRADE_ITEM_AVAILABLE, TRADE_ITEM_KEY, item_offer_cursor_cte_sql, store_items_predicate,
    stored_trade_served_sql,
};
#[cfg(test)]
use queries::{
    id_contracts, named_contracts, related_rarity_sort_key, unified_branch, unified_selection,
};
#[path = "shop_projection.rs"]
mod projection;
use projection::{
    listing_type, map_unified_item, map_unified_listing, opt, parse_available, top_level_category,
};
#[path = "shop_recommendations.rs"]
mod recommendations;
#[cfg(test)]
use recommendations::{
    MAX_EQUIPPED, RailCandidate, SeedSource, build_profile, item_id_values, rerank_for_diversity,
    urn_to_item_id,
};
use recommendations::{MIN_PERSONAL_ROWS, personal_rows};
pub use recommendations::{aggregate_sales, rank_trending};

use crate::types::{ASSET_TYPE_ERC20, ASSET_TYPE_USD_PEGGED_MANA, ManaUsdRate};
use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;
use sqlx::postgres::PgRow;

use super::catalog::{
    Builder, ITEM_ID_SHIFT, MAX_NUMERIC_NUMBER, escape_like, unified_trades_cte_for_items,
};
use super::catalogue::CatalogueRead;
use super::item_offer;
use super::items::{
    USD_WEI_PER_CREDIT, mana_usd_rate, priced_preflight, priced_read, rate_to_numeric_string,
};
use super::readers::{self, Ttl};
use super::search::{self, CreatorProfile};
use super::trending_sales::{self, SignalSale};
use super::wire::{
    ApiError, ChainId, DataTotal, Network, Params, body_shapes_for_genders, emote_play_mode_clause,
    network_and_chain, where_from,
};
use super::{MarketplaceState, SharedState};

pub const SHOP_DEFAULT_PAGE_SIZE: i64 = 48;
pub const SHOP_MIN_PAGE_SIZE: i64 = 1;
pub const SHOP_MAX_PAGE_SIZE: i64 = 1000;

/// The smallest published catalogue a "top creator" can have: a 30-day
/// window can be won on one lucky item and the rail exists to send a shopper
/// off to browse.
pub const TOP_CREATORS_MIN_ITEMS: i64 = 10;
/// A rate: this many sales per default-length window, scaled to the window asked for.
pub const TOP_CREATORS_MIN_SALES_PER_WINDOW: i64 = 5;
pub const TOP_CREATORS_MIN_WINDOW_SALES_FLOOR: i64 = 2;
pub const TOP_CREATORS_DEFAULT_LIMIT: i64 = 30;
pub const TOP_CREATORS_MIN_LIMIT: i64 = 1;
pub const TOP_CREATORS_MAX_LIMIT: i64 = 60;
pub const TOP_CREATORS_DEFAULT_DAYS: i64 = 30;
pub const TOP_CREATORS_MIN_DAYS: i64 = 1;
pub const TOP_CREATORS_MAX_DAYS: i64 = 365;

pub const TRENDING_DEFAULT_LIMIT: i64 = 12;
pub const TRENDING_MAX_LIMIT: i64 = 50;
pub const TRENDING_DEFAULT_DAYS: i64 = 7;
pub const TRENDING_MIN_DAYS: i64 = 1;
pub const TRENDING_MAX_DAYS: i64 = 7;
/// Share of the rail's slots going to the highest sale count; the rest go to
/// the biggest traded volume among what the first pass left behind.
pub const TRENDING_SALES_CUT: f64 = 0.6;

pub const RELATED_DEFAULT_LIMIT: i64 = 10;
pub const RELATED_MAX_LIMIT: i64 = 50;

/// 1e30 USD wei: rows above it are dropped rather than overflowing the bigint credit cast.
pub const MAX_USD_WEI: &str = "1000000000000000000000000000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShopListingType {
    Primary,
    Secondary,
}

pub const SHOP_LISTING_TYPE_VALUES: &[&str] = &["primary", "secondary"];

impl ShopListingType {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "primary" => Some(Self::Primary),
            "secondary" => Some(Self::Secondary),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShopSortBy {
    Newest,
    Cheapest,
    MostExpensive,
    Name,
    Discount,
    /// The default of a search; without one, `newest`.
    Relevance,
}

pub const SHOP_SORT_VALUES: &[&str] = &[
    "newest",
    "cheapest",
    "most_expensive",
    "name",
    "discount",
    "relevance",
];

impl ShopSortBy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "newest" => Some(Self::Newest),
            "cheapest" => Some(Self::Cheapest),
            "most_expensive" => Some(Self::MostExpensive),
            "name" => Some(Self::Name),
            "discount" => Some(Self::Discount),
            "relevance" => Some(Self::Relevance),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedSource {
    Native,
    Legacy,
}

pub const UNIFIED_SOURCE_VALUES: &[&str] = &["native", "legacy"];

impl UnifiedSource {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "native" => Some(Self::Native),
            "legacy" => Some(Self::Legacy),
            _ => None,
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Legacy => "legacy",
        }
    }
}

/// `Trade`: a signed off-chain order, bought with `accept`. `Store`: a
/// CollectionStore mint, bought with `CollectionStore.buy`: no order, no
/// signature, finite supply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnifiedAcquisition {
    Trade,
    Store,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnifiedGroupBy {
    #[default]
    Listing,
    Item,
}

pub const UNIFIED_GROUP_BY_VALUES: &[&str] = &["listing", "item"];

impl UnifiedGroupBy {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "listing" => Some(Self::Listing),
            "item" => Some(Self::Item),
            _ => None,
        }
    }
}

pub fn parse_unified_group_by(pairs: &[(String, String)]) -> UnifiedGroupBy {
    Params::new(pairs)
        .get_value("groupBy", UNIFIED_GROUP_BY_VALUES, None)
        .as_deref()
        .and_then(UnifiedGroupBy::parse)
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct ShopCatalogFilters {
    pub first: Option<i64>,
    pub skip: Option<i64>,
    pub category: Option<String>,
    pub contract_address: Option<String>,
    pub item_id: Option<String>,
    /// `creator`: one or more comma-separated creator addresses, any of which matches.
    pub creator: Vec<String>,
    pub rarities: Vec<String>,
    pub wearable_categories: Vec<String>,
    pub is_smart: bool,
    pub wearable_genders: Vec<String>,
    pub min_price_credits: Option<f64>,
    pub max_price_credits: Option<f64>,
    pub search: Option<String>,
    pub sort_by: Option<ShopSortBy>,
    pub discounted: Option<bool>,
    pub include_social_emotes: bool,
    pub listing_type: Option<ShopListingType>,
    /// `emotePlayMode` (`loop` | `simple`): `Some(true)` loops only, `Some(false)`
    /// plays once only; both or neither is no filter (as `/v3/catalog/items`).
    pub emote_loop: Option<bool>,
    /// `emoteHasSound` / `emoteHasGeometry`: emotes with sound / with props.
    pub emote_has_sound: bool,
    pub emote_has_geometry: bool,
}

impl Default for ShopCatalogFilters {
    fn default() -> Self {
        Self {
            first: None,
            skip: None,
            category: None,
            contract_address: None,
            item_id: None,
            creator: Vec::new(),
            rarities: Vec::new(),
            wearable_categories: Vec::new(),
            is_smart: false,
            wearable_genders: Vec::new(),
            min_price_credits: None,
            max_price_credits: None,
            search: None,
            sort_by: None,
            discounted: None,
            include_social_emotes: true,
            listing_type: None,
            emote_loop: None,
            emote_has_sound: false,
            emote_has_geometry: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LegacyCatalogFilters {
    pub first: Option<i64>,
    pub skip: Option<i64>,
    pub category: Option<String>,
    pub rarities: Vec<String>,
    pub wearable_categories: Vec<String>,
    pub search: Option<String>,
    pub sort_by: Option<ShopSortBy>,
}

#[derive(Debug, Clone, Default)]
pub struct UnifiedCatalogFilters {
    pub base: ShopCatalogFilters,
    pub source: Option<UnifiedSource>,
    /// `None` is no collection filter; `Some(vec![])` is a named set that resolved to nothing and yields an empty page.
    pub contract_addresses: Option<Vec<String>>,
    /// Individual items (`items=<contract>-<itemId>`), UNIONED with
    /// `contract_addresses`: the selection is empty only when both sets are,
    /// so a campaign whose collections resolved to nothing still shows the
    /// loose items it named. The singular `itemId` still intersects.
    pub item_ids: Option<Vec<String>>,
    /// Whether the legacy (MANA) trade branch may contribute resales; only an explicit `includeLegacySecondary=true` opens it.
    pub include_legacy_secondary: bool,
}

#[derive(Debug, Clone, Default)]
pub struct RelatedItemsFilters {
    pub include_legacy_secondary: bool,
    pub listing_type: Option<ShopListingType>,
}

pub struct TrendingRequest {
    pub first: Option<i64>,
    pub days: Option<i64>,
    pub filters: UnifiedCatalogFilters,
}

fn csv(value: Option<String>) -> Vec<String> {
    value
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "float-to-int `as` saturates; the page readers clamp the result"
)]
fn finite_i64(v: Option<f64>) -> Option<i64> {
    v.filter(|n| n.is_finite()).map(|n| n as i64)
}

/// Read as a string: a presence check would read `discounted=false` as true.
fn parse_discounted(value: Option<String>) -> Option<bool> {
    match value.as_deref() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    }
}

/// An unrecognized value drops the filter, as upstream's `getValue` did.
fn parse_listing_type(p: &Params) -> Option<ShopListingType> {
    p.get_value("listingType", SHOP_LISTING_TYPE_VALUES, None)
        .as_deref()
        .and_then(ShopListingType::parse)
}

pub const SHOP_GENDER_VALUES: &[&str] = &["male", "female", "unisex"];

/// Either encoding: the comma list or the repeated key; anything outside the values is dropped.
fn parse_wearable_genders(p: &Params) -> Vec<String> {
    p.get_list("wearableGender", &[])
        .into_iter()
        .flat_map(|v| {
            v.split(',')
                .map(|s| s.trim().to_lowercase())
                .collect::<Vec<_>>()
        })
        .filter(|g| SHOP_GENDER_VALUES.contains(&g.as_str()))
        .collect()
}

/// The collections the unified feed is restricted to, or `None` when the
/// caller named none. A blank value reads as absent; a present non-address
/// yields an empty set.
fn contract_address_list(p: &Params) -> Option<Vec<String>> {
    let raw: Vec<String> = p
        .get_list("contractAddress", &[])
        .into_iter()
        .flat_map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|s| !s.is_empty())
        .collect();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.into_iter()
            .filter(|v| super::is_valid_eth_address(v))
            .map(|v| v.to_lowercase())
            .collect(),
    )
}

/// The individual items the unified feed selects, as `<contract>-<itemId>`
/// composite ids (the id the catalogue reports), or `None` when the caller
/// named none. Both encodings; malformed entries are dropped (a typo costs
/// one item, not the page), and leading zeros of the item id are stripped
/// since the column compares as `7`, never `007`.
fn item_id_list(p: &Params) -> Option<Vec<String>> {
    let raw: Vec<String> = p
        .get_list("items", &[])
        .into_iter()
        .flat_map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|s| !s.is_empty())
        .collect();
    if raw.is_empty() {
        return None;
    }
    Some(
        raw.into_iter()
            .filter_map(|v| {
                let (contract, item_id) = v.rsplit_once('-')?;
                if !super::is_valid_eth_address(contract)
                    || item_id.is_empty()
                    || !item_id.bytes().all(|c| c.is_ascii_digit())
                {
                    return None;
                }
                let item_id = item_id.trim_start_matches('0');
                Some(format!(
                    "{}-{}",
                    contract.to_lowercase(),
                    if item_id.is_empty() { "0" } else { item_id }
                ))
            })
            .collect(),
    )
}

pub fn parse_shop_filters(pairs: &[(String, String)]) -> ShopCatalogFilters {
    let p = Params::new(pairs);
    ShopCatalogFilters {
        first: finite_i64(p.get_number("first", None)),
        skip: finite_i64(p.get_number("skip", None)),
        category: p.get_string("category", None),
        contract_address: p.get_string("contractAddress", None),
        item_id: p.get_string("itemId", None),
        creator: csv(p.get_string("creator", None)),
        rarities: csv(p.get_string("rarity", None)),
        wearable_categories: csv(p.get_string("wearableCategory", None)),
        is_smart: p.get_boolean("isSmart"),
        wearable_genders: Vec::new(),
        min_price_credits: p.get_number("minPriceCredits", None),
        max_price_credits: p.get_number("maxPriceCredits", None),
        search: p.get_string("search", None),
        sort_by: p
            .get_value("sortBy", SHOP_SORT_VALUES, None)
            .as_deref()
            .and_then(ShopSortBy::parse),
        discounted: parse_discounted(p.get_string("discounted", None)),
        include_social_emotes: p.get_string("includeSocialEmotes", None).as_deref()
            != Some("false"),
        listing_type: parse_listing_type(&p),
        emote_loop: emote_play_mode_clause(&p.get_list("emotePlayMode", &["loop", "simple"])),
        emote_has_sound: p.get_boolean("emoteHasSound"),
        emote_has_geometry: p.get_boolean("emoteHasGeometry"),
    }
}

pub fn parse_legacy_filters(pairs: &[(String, String)]) -> LegacyCatalogFilters {
    let p = Params::new(pairs);
    LegacyCatalogFilters {
        first: finite_i64(p.get_number("first", None)),
        skip: finite_i64(p.get_number("skip", None)),
        category: p.get_string("category", None),
        rarities: csv(p.get_string("rarity", None)),
        wearable_categories: csv(p.get_string("wearableCategory", None)),
        search: p.get_string("search", None),
        sort_by: p
            .get_value("sortBy", SHOP_SORT_VALUES, None)
            .as_deref()
            .and_then(ShopSortBy::parse),
    }
}

fn parse_include_legacy_secondary(p: &Params) -> bool {
    p.get_string("includeLegacySecondary", None).as_deref() == Some("true")
}

pub fn parse_unified_filters(pairs: &[(String, String)]) -> UnifiedCatalogFilters {
    let p = Params::new(pairs);
    let mut base = parse_shop_filters(pairs);
    base.wearable_genders = parse_wearable_genders(&p);
    let contract_addresses = contract_address_list(&p);
    if contract_addresses.is_some() {
        base.contract_address = None;
    }
    UnifiedCatalogFilters {
        base,
        source: p
            .get_value("source", UNIFIED_SOURCE_VALUES, None)
            .as_deref()
            .and_then(UnifiedSource::parse),
        contract_addresses,
        item_ids: item_id_list(&p),
        include_legacy_secondary: parse_include_legacy_secondary(&p),
    }
}

pub fn parse_related_filters(pairs: &[(String, String)]) -> RelatedItemsFilters {
    let p = Params::new(pairs);
    RelatedItemsFilters {
        include_legacy_secondary: parse_include_legacy_secondary(&p),
        listing_type: parse_listing_type(&p),
    }
}

/// Narrowed to what the old trending handler read: a browse-only parameter
/// has no effect, the ranking is the sort and a rail has no pages.
pub fn parse_trending_filters(pairs: &[(String, String)]) -> TrendingRequest {
    let p = Params::new(pairs);
    let base = ShopCatalogFilters {
        category: p.get_string("category", None),
        rarities: csv(p.get_string("rarity", None)),
        wearable_categories: csv(p.get_string("wearableCategory", None)),
        include_social_emotes: p.get_string("includeSocialEmotes", None).as_deref()
            != Some("false"),
        listing_type: parse_listing_type(&p),
        ..Default::default()
    };
    TrendingRequest {
        first: finite_i64(p.get_number("first", None)),
        days: finite_i64(p.get_number("days", None)),
        filters: UnifiedCatalogFilters {
            base,
            source: p
                .get_value("source", UNIFIED_SOURCE_VALUES, None)
                .as_deref()
                .and_then(UnifiedSource::parse),
            contract_addresses: None,
            item_ids: None,
            include_legacy_secondary: parse_include_legacy_secondary(&p),
        },
    }
}

fn shop_clamp_first(first: Option<i64>) -> i64 {
    first
        .unwrap_or(SHOP_DEFAULT_PAGE_SIZE)
        .clamp(SHOP_MIN_PAGE_SIZE, SHOP_MAX_PAGE_SIZE)
}

fn shop_clamp_skip(skip: Option<i64>) -> i64 {
    skip.unwrap_or(0).max(0)
}

fn top_creators_clamp_first(first: Option<i64>) -> i64 {
    first
        .unwrap_or(TOP_CREATORS_DEFAULT_LIMIT)
        .clamp(TOP_CREATORS_MIN_LIMIT, TOP_CREATORS_MAX_LIMIT)
}

fn top_creators_clamp_days(days: Option<i64>) -> i64 {
    days.unwrap_or(TOP_CREATORS_DEFAULT_DAYS)
        .clamp(TOP_CREATORS_MIN_DAYS, TOP_CREATORS_MAX_DAYS)
}

/// `days` already clamped; never below the floor, so a one-day window cannot round the bar to one sale.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "clamped days and small constants"
)]
pub(super) fn top_creators_min_sales(days: i64) -> i64 {
    let scaled =
        (days as f64 / TOP_CREATORS_DEFAULT_DAYS as f64) * TOP_CREATORS_MIN_SALES_PER_WINDOW as f64;
    (scaled.round() as i64).max(TOP_CREATORS_MIN_WINDOW_SALES_FLOOR)
}

fn trending_clamp_first(first: Option<i64>) -> i64 {
    first
        .unwrap_or(TRENDING_DEFAULT_LIMIT)
        .clamp(SHOP_MIN_PAGE_SIZE, TRENDING_MAX_LIMIT)
}

fn trending_clamp_days(days: Option<i64>) -> i64 {
    days.unwrap_or(TRENDING_DEFAULT_DAYS)
        .clamp(TRENDING_MIN_DAYS, TRENDING_MAX_DAYS)
}

fn related_clamp_first(first: Option<i64>) -> i64 {
    first
        .unwrap_or(RELATED_DEFAULT_LIMIT)
        .clamp(SHOP_MIN_PAGE_SIZE, RELATED_MAX_LIMIT)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "non-negative after `max`; float-to-int `as` saturates"
)]
pub fn credits_to_wei(credits: f64) -> Option<u128> {
    if !credits.is_finite() {
        return None;
    }
    Some((credits.max(0.0).floor() as u128).saturating_mul(USD_WEI_PER_CREDIT))
}

fn unified_min_price_bound_wei(min_credits: f64) -> Option<u128> {
    let min_wei = credits_to_wei(min_credits)?;
    if min_wei == 0 {
        return None;
    }
    Some(min_wei - USD_WEI_PER_CREDIT)
}

/// The TypeScript shape of the `coupon` object [`COUPON_COLUMNS`] builds
/// (plus the `proof` the row mapping adds): the buy side hands it to
/// `acceptWithCoupon` as is.
#[cfg(feature = "ts")]
pub mod coupon_shape {
    #[derive(ts_rs::TS)]
    #[ts(export, export_to = "market/", rename_all = "camelCase")]
    pub struct ShopCouponRow {
        pub id: String,
        pub signer: String,
        pub coupon_manager: String,
        pub coupon_address: String,
        #[ts(
            type = "{ uses: number; expiration: number; effective: number; salt: string; contractSignatureIndex: number; signerSignatureIndex: number; allowedRoot: string; externalChecks: Array<{ contractAddress: string; selector: string; value: string; required: boolean }> }"
        )]
        pub checks: (),
        #[ts(type = "number")]
        pub discount_type: i64,
        /// Parts per million: 300_000 is 30% off.
        #[ts(type = "number")]
        pub discount: i64,
        pub root: String,
        pub collections: Vec<String>,
        pub signature: String,
        /// Purchases already settled with this coupon (`shop.coupon_state.uses`).
        #[ts(type = "number")]
        pub used: i64,
    }

    #[derive(ts_rs::TS)]
    #[ts(export, export_to = "market/", rename_all = "camelCase")]
    pub struct ShopCoupon {
        #[ts(flatten)]
        pub row: ShopCouponRow,
        pub proof: Vec<String>,
    }
}

/// The sale half of a row: a creator coupon's discount on a native primary
/// (`sale_fields`), all `None` otherwise.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct ShopSaleFields {
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub compare_at_credits: Option<i64>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub sale_ends_at: Option<i64>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub sale_units_left: Option<i64>,
    #[cfg_attr(feature = "ts", ts(as = "Option<coupon_shape::ShopCoupon>"))]
    pub coupon: Option<Value>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct ShopListing {
    pub trade_id: String,
    pub listing_type: String,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub token_id: Option<String>,
    pub name: String,
    pub thumbnail: String,
    pub rarity: String,
    pub category: String,
    pub wearable_category: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "\"male\" | \"female\" | \"unisex\" | null"))]
    pub gender: Option<String>,
    pub creator: String,
    pub seller: Option<String>,
    pub issued_id: Option<String>,
    /// `None` on a resale row: credits never price an existing token (SHOP.md).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub price_credits: Option<u64>,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub sale: ShopSaleFields,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    pub network: Network,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct ImportableListing {
    pub old_trade_id: String,
    pub listing_type: String,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub token_id: Option<String>,
    pub name: String,
    pub thumbnail: String,
    pub rarity: String,
    pub category: String,
    pub wearable_category: Option<String>,
    pub mana_wei: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    pub network: Network,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct LegacyListing {
    pub trade_id: String,
    pub listing_type: String,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub name: String,
    pub thumbnail: String,
    pub rarity: String,
    pub category: String,
    pub wearable_category: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "\"male\" | \"female\" | \"unisex\" | null"))]
    pub gender: Option<String>,
    pub creator: String,
    pub mana_wei: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    pub network: Network,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct UnifiedListing {
    #[cfg_attr(feature = "ts", ts(type = "\"native\" | \"legacy\""))]
    pub source: String,
    #[cfg_attr(feature = "ts", ts(type = "\"trade\" | \"store\""))]
    pub acquisition: String,
    /// `None` for a CollectionStore mint: no trade exists and a fabricated id would reach the money ledger.
    pub trade_id: Option<String>,
    pub listing_type: String,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub token_id: Option<String>,
    pub name: String,
    pub thumbnail: String,
    pub rarity: String,
    pub category: String,
    pub wearable_category: Option<String>,
    /// `None` is "not an emote", `false` is "plays once"; the key always reaches the wire.
    pub emote_loop: Option<bool>,
    #[cfg_attr(feature = "ts", ts(type = "\"male\" | \"female\" | \"unisex\" | null"))]
    pub gender: Option<String>,
    pub creator: String,
    pub seller: Option<String>,
    pub issued_id: Option<String>,
    /// `None` on a resale row: credits never price an existing token (SHOP.md).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub price_credits: Option<i64>,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub sale: ShopSaleFields,
    pub mana_wei: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    pub network: Network,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct UnifiedItem {
    #[cfg_attr(feature = "ts", ts(type = "\"native\" | \"legacy\""))]
    pub source: String,
    #[cfg_attr(feature = "ts", ts(type = "\"trade\" | \"store\""))]
    pub acquisition: String,
    pub trade_id: Option<String>,
    pub listing_type: String,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub token_id: Option<String>,
    pub name: String,
    pub thumbnail: String,
    pub rarity: String,
    pub category: String,
    pub wearable_category: Option<String>,
    pub emote_loop: Option<bool>,
    #[cfg_attr(feature = "ts", ts(type = "\"male\" | \"female\" | \"unisex\" | null"))]
    pub gender: Option<String>,
    pub creator: String,
    pub seller: Option<String>,
    pub issued_id: Option<String>,
    /// `None` on a resale row: credits never price an existing token (SHOP.md).
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub price_credits: Option<i64>,
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub sale: ShopSaleFields,
    pub mana_wei: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub listing_count: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    pub network: Network,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    // Never set on the row itself: `with_creator_profiles` adds it to each response's JSON, after
    // the memo, under the content denylist as it stands.
    /// The creator's profile on the item and trending feeds (`name_creators`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub creator_profile: Option<CreatorProfile>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct TrendingItem {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub item: UnifiedItem,
    #[serde(rename = "trendingSales")]
    #[cfg_attr(feature = "ts", ts(rename = "trendingSales", type = "number"))]
    pub trending_sales: i64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct TopCreator {
    pub id: String,
    pub volume_wei: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub sales: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub total_sales: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub collections: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub items: i64,
    /// Set by `get_top_creators`, never cached with the ranking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub profile: Option<CreatorProfile>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct ImportableResponseBody {
    pub data: Vec<ImportableListing>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct RelatedResponseBody {
    pub data: Vec<UnifiedItem>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct TrendingResponseBody {
    pub data: Vec<TrendingItem>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct TopCreatorsResponseBody {
    pub data: Vec<TopCreator>,
}

/// The `kind` strings `SuggestionReason` carries.
#[cfg(feature = "ts")]
#[derive(ts_rs::TS)]
#[ts(export, export_to = "market/", rename_all = "snake_case")]
pub enum SuggestionReasonKind {
    CoOwned,
    CreatorAffinity,
    FavoriteSimilar,
    EquippedSimilar,
    SeedSimilar,
    Trending,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct SuggestionReason {
    #[cfg_attr(feature = "ts", ts(as = "SuggestionReasonKind"))]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub item_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub creator: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct SuggestedItem {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub item: UnifiedItem,
    pub reason: SuggestionReason,
    pub score: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct SuggestionsResponse {
    pub data: Vec<SuggestedItem>,
    pub personalized: bool,
    pub algorithm: String,
}

pub const SUGGESTIONS_ALGORITHM_VERSION: &str = "v1";

/// `b`'s rows, read in `conn` (a catalogue read's snapshot).
async fn fetch(conn: &mut sqlx::PgConnection, b: Builder) -> Result<Vec<PgRow>, ApiError> {
    Ok(sqlx::query_with(sqlx::AssertSqlSafe(b.sql), b.args)
        .fetch_all(conn)
        .await?)
}

// The count side always returns one row, even when OFFSET exhausts the
// page. Discard its NULL page before mapping the non-null listing fields.
fn counted_page(mut rows: Vec<PgRow>) -> (Vec<PgRow>, i64) {
    let total = rows.first().map(|r| r.get::<i64, _>("total")).unwrap_or(0);
    rows.retain(|r| r.get::<Option<bool>, _>("page_present") == Some(true));
    (rows, total)
}

pub async fn shop_listings(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &ShopCatalogFilters,
) -> Result<(Vec<ShopListing>, i64), ApiError> {
    let (rows, total) = counted_page(
        fetch(
            &mut read.tx,
            build_shop_listings_sql(f, FeedClock::of(state, read.now)),
        )
        .await?,
    );
    let data = rows
        .iter()
        .map(|r| {
            let l = map_unified_listing(r);
            ShopListing {
                trade_id: l.trade_id.unwrap_or_default(),
                listing_type: l.listing_type,
                contract_address: l.contract_address,
                item_id: l.item_id,
                token_id: l.token_id,
                name: l.name,
                thumbnail: l.thumbnail,
                rarity: l.rarity,
                category: l.category,
                wearable_category: l.wearable_category,
                gender: l.gender,
                creator: l.creator,
                seller: l.seller,
                issued_id: l.issued_id,
                price_credits: l.price_credits.map(|c| u64::try_from(c).unwrap_or(0)),
                sale: l.sale,
                available: l.available,
                network: l.network,
                chain_id: l.chain_id,
                created_at: l.created_at,
            }
        })
        .collect();
    Ok((data, total))
}

pub async fn legacy_listings(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &LegacyCatalogFilters,
) -> Result<(Vec<LegacyListing>, i64), ApiError> {
    let (rows, total) = counted_page(
        fetch(
            &mut read.tx,
            build_legacy_listings_sql(f, FeedClock::of(state, read.now)),
        )
        .await?,
    );
    let data = rows
        .iter()
        .map(|r| {
            let (network, chain_id) =
                network_and_chain(&opt::<String>(r, "network").unwrap_or_default());
            LegacyListing {
                trade_id: r.get("trade_id"),
                listing_type: "primary".to_string(),
                contract_address: opt::<String>(r, "contract_address").unwrap_or_default(),
                item_id: opt(r, "item_id"),
                name: opt::<String>(r, "name").unwrap_or_default(),
                thumbnail: opt::<String>(r, "image").unwrap_or_default(),
                rarity: opt::<String>(r, "rarity")
                    .as_deref()
                    .unwrap_or("common")
                    .to_lowercase(),
                category: top_level_category(opt::<String>(r, "item_type").as_deref()).to_string(),
                wearable_category: opt(r, "wearable_category"),
                gender: opt(r, "gender"),
                creator: opt::<String>(r, "creator").unwrap_or_default(),
                mana_wei: opt::<String>(r, "mana_wei").unwrap_or_default(),
                available: parse_available(opt::<String>(r, "available").as_deref()),
                network,
                chain_id,
                created_at: r.get("created_at"),
            }
        })
        .collect();
    Ok((data, total))
}

pub async fn importable_listings(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    seller: &str,
) -> Result<Vec<ImportableListing>, ApiError> {
    let rows = fetch(
        &mut read.tx,
        build_importable_listings_sql(seller, FeedClock::of(state, read.now)),
    )
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let (network, chain_id) =
                network_and_chain(&opt::<String>(r, "network").unwrap_or_default());
            let trade_type: String = r.get("trade_type");
            ImportableListing {
                old_trade_id: r.get("trade_id"),
                listing_type: listing_type(&trade_type).to_string(),
                contract_address: opt::<String>(r, "contract_address").unwrap_or_default(),
                item_id: opt(r, "item_id"),
                token_id: opt(r, "token_id"),
                name: opt::<String>(r, "name").unwrap_or_default(),
                thumbnail: opt::<String>(r, "image").unwrap_or_default(),
                rarity: opt::<String>(r, "rarity")
                    .as_deref()
                    .unwrap_or("common")
                    .to_lowercase(),
                category: top_level_category(opt::<String>(r, "item_type").as_deref()).to_string(),
                wearable_category: opt(r, "wearable_category"),
                mana_wei: opt::<String>(r, "mana_wei").unwrap_or_default(),
                available: parse_available(opt::<String>(r, "available").as_deref()),
                network,
                chain_id,
            }
        })
        .collect())
}

pub async fn unified_listings(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
) -> Result<(Vec<UnifiedListing>, i64), ApiError> {
    let (rows, total) = counted_page(
        fetch(
            &mut read.tx,
            build_unified_listings_sql(f, rate, FeedClock::of(state, read.now)),
        )
        .await?,
    );
    Ok((rows.iter().map(map_unified_listing).collect(), total))
}

pub async fn unified_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
) -> Result<(Vec<UnifiedItem>, i64), ApiError> {
    let clock = FeedClock::of(state, read.now);
    let (path, sql) = match item_offers_read(read, f, rate, clock).await? {
        (path, Some(sql)) => (path, sql),
        (path, None) => (path, build_unified_items_sql(f, rate, clock)),
    };
    let (rows, total) = counted_page(fetch(&mut read.tx, sql).await?);
    item_offer::count_read(path);
    Ok((rows.iter().map(map_unified_item).collect(), total))
}

/// The grouped read on the stored item offers
/// ([`build_unified_items_offers_sql`]) when they serve it on the read's
/// snapshot (`item_offer::gate`), else `None`, and the read is today's
/// statement; with the path the read takes, which the caller counts once
/// the read has answered.
async fn item_offers_read(
    read: &mut CatalogueRead,
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
) -> Result<(item_offer::ReadPath, Option<Builder>), ApiError> {
    use item_offer::ReadPath;
    if !item_offer::reads_served() {
        return Ok((ReadPath::Off, None));
    }
    if f.include_legacy_secondary {
        return Ok((ReadPath::LegacySecondary, None));
    }
    Ok(match item_offer::gate(&mut read.tx, clock.now).await? {
        item_offer::Gate::Live(reason) => (ReadPath::Live(reason), None),
        item_offer::Gate::Serve { live } => {
            // The builder answers `None` only for a read of legacy MANA
            // resales, which returned above. Were it to answer `None` here,
            // the read would take today's statement, which is always right.
            let sql = build_unified_items_offers_sql(f, rate, clock, &live);
            debug_assert!(
                sql.is_some(),
                "only a legacy resales read has no offers statement"
            );
            match sql {
                Some(sql) => (ReadPath::Offers, Some(sql)),
                None => (ReadPath::LegacySecondary, None),
            }
        }
    })
}

/// The unified rows of `keys`, each item on its own network
/// ([`build_items_by_keys_sql`]).
pub async fn items_by_keys(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    keys: &[trending_sales::ItemKey],
    f: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
) -> Result<Vec<UnifiedItem>, ApiError> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let rows = fetch(
        &mut read.tx,
        build_items_by_keys_sql(keys, f, rate, FeedClock::of(state, read.now)),
    )
    .await?;
    Ok(rows.iter().map(map_unified_item).collect())
}

/// The related rail's anchor: the item at `contract_address` and `item_id`
/// on `network`, or, with no network named, Polygon's before Ethereum's (the
/// two networks' contracts can share an address), with its network and its
/// canonical item ID (`00` names item `0`).
async fn reference_item(
    conn: &mut sqlx::PgConnection,
    network: Option<Network>,
    contract_address: &str,
    item_id: &str,
) -> Result<Option<(Network, String, ReferenceItem)>, ApiError> {
    let row: Option<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT network, item_id::text, rarity, item_type, category FROM shop.items \
         WHERE contract_address = $1 AND item_id = $2::numeric AND ($3::text IS NULL OR network = $3) \
         ORDER BY network DESC LIMIT 1",
    )
    .bind(contract_address.to_lowercase())
    .bind(item_id)
    .bind(network.map(Network::db_name))
    .fetch_optional(&mut *conn)
    .await?;
    Ok(
        row.and_then(|(network, item_id, rarity, item_type, category)| {
            Some((
                Network::parse(&network)?,
                item_id,
                ReferenceItem {
                    category: top_level_category(Some(&item_type)),
                    wearable_category: Some(category),
                    rarity: Some(rarity),
                },
            ))
        }),
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "the anchor's identity, the page, the rail's filters and the rate"
)]
pub async fn related_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    network: Option<Network>,
    contract_address: &str,
    item_id: &str,
    first: Option<i64>,
    rail: &RelatedItemsFilters,
    rate: ManaUsdRate,
) -> Result<Vec<UnifiedItem>, ApiError> {
    let Some((network, item_id, reference)) =
        reference_item(&mut read.tx, network, contract_address, item_id).await?
    else {
        return Ok(Vec::new());
    };
    // The anchor leaves the rail under its canonical item ID.
    let rows = fetch(
        &mut read.tx,
        build_related_items_sql(
            network,
            contract_address,
            &item_id,
            reference.category,
            reference.wearable_category.as_deref(),
            reference.rarity.as_deref(),
            first,
            rail,
            rate,
            FeedClock::of(state, read.now),
        ),
    )
    .await?;
    Ok(rows.iter().map(map_unified_item).collect())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SaleSignal {
    pub sales: i64,
    pub volume: u128,
}

/// The trending rail over `sales` ([`trending_sales::recent`] on `read`).
/// Only the keys the ranking can reach are hydrated, in rounds on `read`'s
/// one snapshot (`recommendations::TrendingRounds`): the answer is the one
/// every key's rows would give.
pub async fn trending_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    first: Option<i64>,
    sales: &[SignalSale],
    filters: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
) -> Result<Vec<TrendingItem>, Response> {
    let first = trending_clamp_first(first);
    let signals = aggregate_sales(sales);
    // Each sold item on its own network: a listing on the other network at
    // the same contract and item ID neither shadows nor stands in for it.
    let mut hydrator = KeysOnRead {
        state,
        read,
        filters,
        rate,
    };
    let items = recommendations::hydrate_trending(&signals, first, &mut hydrator)
        .await
        .map_err(readers::index_api_error)?;
    Ok(rank_trending(items, &signals, first))
}

/// The trending rounds' rows: [`items_by_keys`] on one catalogue read.
struct KeysOnRead<'r> {
    state: &'r MarketplaceState,
    read: &'r mut CatalogueRead,
    filters: &'r UnifiedCatalogFilters,
    rate: ManaUsdRate,
}

impl recommendations::HydrateKeys for KeysOnRead<'_> {
    type Error = ApiError;

    async fn hydrate(
        &mut self,
        keys: Vec<trending_sales::ItemKey>,
    ) -> Result<Vec<UnifiedItem>, ApiError> {
        items_by_keys(self.state, self.read, &keys, self.filters, self.rate).await
    }
}

#[cfg(test)]
thread_local! {
    /// The creators ranking's reads of the native signal's window on this
    /// thread (a test's runtime).
    pub(crate) static CREATORS_WINDOW_READS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// Creators ranked by windowed revenue, attributing each sale to the item's
/// creator (the reader's `item.creator`) so primary mints count; floors keep
/// a thin window out of a revenue ranking and a one-hit month with nothing to
/// browse off the rail. The sales are the signal's over the clamped `days`
/// ([`CreatorSales`]); the native ones are read on `held` when the ranking
/// is not memoized.
///
/// A ranking keeps the route's largest page ([`TOP_CREATORS_MAX_LIMIT`]) and
/// answers `first` from it, so every page size takes one ranking. It is
/// shared (memoized, and a cold fill coalesced) only under the exact key of
/// `top_creators_key`; without one it is ranked on `held` for this request.
pub async fn top_creators(
    state: &MarketplaceState,
    held: &mut Option<CatalogueRead>,
    first: Option<i64>,
    days: Option<i64>,
    from: i64,
    sales: CreatorSales<'_>,
) -> Result<Option<Vec<TopCreator>>, Response> {
    let published = match sales {
        CreatorSales::Published(published) => Some(published),
        CreatorSales::Fetched(_) => None,
    };
    let read = held.as_mut().expect("a request holds its read");
    let mut key = top_creators_key(days, from, read, published);
    let days = top_creators_clamp_days(days);
    if days == 30
        && let Some(fallback_key) = key.as_mut()
    {
        use super::creator_rail::{self, Lookup};
        match creator_rail::lookup(&mut read.tx, from, top_creators_clamp_first(first)).await? {
            Lookup::Page(rows) => return Ok(Some(rows)),
            // A repair can change attribution without a new sale block. Only
            // this native 30-day window has a source-witnessed fallback memo.
            Lookup::Miss(witness) => fallback_key.push_str(&witness),
            Lookup::Unavailable => key = None,
        }
    }
    let ranked = match key {
        Some(key) => {
            let value = readers::memoized_holding_response(
                state,
                Ttl::M15,
                key,
                held,
                async move |read: &mut CatalogueRead| {
                    let rows = rank_creators(read, days, from, sales).await?;
                    serde_json::to_value(rows).map_err(|e| {
                        readers::upstream_failed("/v3/catalog/creators", &e.to_string())
                    })
                },
            )
            .await?;
            let Some(value) = value else {
                return Ok(None);
            };
            creators_of(&value)?
        }
        None => {
            let read = held.as_mut().expect("a request holds its read");
            rank_creators(read, days, from, sales).await?
        }
    };
    Ok(Some(first_creators(ranked, first)))
}

/// The ranking of [`top_creators`] over the clamped `days` from `from`, read
/// on `read`: its first [`TOP_CREATORS_MAX_LIMIT`] creators, so a smaller
/// `first` is a prefix of it (the floors depend on `days` alone).
async fn rank_creators(
    read: &mut CatalogueRead,
    days: i64,
    from: i64,
    sales: CreatorSales<'_>,
) -> Result<Vec<TopCreator>, Response> {
    let min_sales = top_creators_min_sales(days);
    let sales = match sales {
        CreatorSales::Published(published) => {
            #[cfg(test)]
            CREATORS_WINDOW_READS.with(|n| n.set(n.get() + 1));
            published.sales_since(&mut read.tx, from).await?
        }
        CreatorSales::Fetched(sales) => sales.to_vec(),
    };
    let ranked = creator_tally(&sales);
    let creators: Vec<String> = ranked
        .iter()
        .filter(|(_, (_, sales))| *sales >= min_sales)
        .map(|(c, _)| c.clone())
        .collect();
    let catalogue: Vec<(String, i64, i64)> = sqlx::query_as(
        // A collection is its network and contract: the two networks'
        // contracts can share an address.
        "SELECT creator, COUNT(*)::int8 AS items, COUNT(DISTINCT (network, contract_address))::int8 AS collections \
         FROM shop.items WHERE search_is_collection_approved = true AND creator = ANY($1) GROUP BY creator",
    )
    .bind(&creators)
    .fetch_all(&mut *read.tx)
    .await
    .map_err(|e| {
        if super::nft_reads::cancelled(&e) {
            readers::index_read_error(e)
        } else {
            readers::upstream_failed("/v3/catalog/creators", &e.to_string())
        }
    })?;
    let catalogue: HashMap<String, (i64, i64)> = catalogue
        .into_iter()
        .map(|(c, items, collections)| (c, (items, collections)))
        .collect();
    let mut rows: Vec<TopCreator> = creators
        .into_iter()
        .filter_map(|creator| {
            let (volume, sales) = ranked.get(&creator).copied()?;
            let (items, collections) = catalogue.get(&creator).copied().unwrap_or((0, 0));
            (items >= TOP_CREATORS_MIN_ITEMS).then(|| TopCreator {
                id: creator,
                volume_wei: volume.to_string(),
                sales,
                total_sales: sales,
                collections,
                items,
                profile: None,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b.volume_wei
            .parse::<u128>()
            .unwrap_or(0)
            .cmp(&a.volume_wei.parse::<u128>().unwrap_or(0))
            .then(a.id.cmp(&b.id))
    });
    rows.truncate(crate::market::casts::page(TOP_CREATORS_MAX_LIMIT));
    Ok(rows)
}

/// A ranking's first `first` creators (clamped as the route clamps it).
fn first_creators(mut rows: Vec<TopCreator>, first: Option<i64>) -> Vec<TopCreator> {
    rows.truncate(crate::market::casts::page(top_creators_clamp_first(first)));
    rows
}

/// Windowed revenue (wei) and sale count per creator, lowercased: each sale
/// counts for its item's creator in the catalogue; a sale of an item the
/// catalogue lacks counts for no one.
pub(crate) fn creator_tally(sales: &[SignalSale]) -> HashMap<String, (u128, i64)> {
    let mut ranked: HashMap<String, (u128, i64)> = HashMap::new();
    for sale in sales {
        let Some(creator) = sale.creator.as_deref() else {
            continue;
        };
        let entry = ranked.entry(creator.to_lowercase()).or_default();
        entry.0 = entry.0.saturating_add(sale.wei());
        entry.1 += 1;
    }
    ranked
}

/// Where a creators ranking takes its sales from.
#[derive(Clone, Copy)]
pub enum CreatorSales<'a> {
    /// The native signal within these publications, read on the ranking's
    /// own snapshot.
    Published(&'a trending_sales::Published),
    /// The subgraph reader's sales, fetched before the snapshot opened.
    Fetched(&'a [SignalSale]),
}

/// The key a creators ranking is shared under: the clamped `days`, the
/// window's start `from` (unix seconds), so a ranking never outlives its
/// window's UTC day, the catalogue copy of `read` and each network's sales
/// publication. Not `first`: a ranking answers every page size.
///
/// `None`, so the ranking is not shared, unless the key names exactly what
/// the ranking reads:
/// - the native signal: the subgraph's sales carry no identity;
/// - a catalogue whose every network the collections index's projection
///   owns, which commits its rows with the publication the copy names. A
///   mirror commits its pages one by one under a copy that names only its
///   completed passes ([`CatalogueRead::reads_mirrors`]), so a page
///   committed between two requests would leave the copy unchanged.
fn top_creators_key(
    days: Option<i64>,
    from: i64,
    read: &CatalogueRead,
    sales: Option<&trending_sales::Published>,
) -> Option<String> {
    let sales = sales?;
    if read.reads_mirrors() {
        return None;
    }
    Some(format!(
        "creators:{}:{from}:{}:{}",
        top_creators_clamp_days(days),
        read.key(),
        sales.key(),
    ))
}

fn creators_of(value: &Value) -> Result<Vec<TopCreator>, Response> {
    serde_json::from_value(value.clone()).map_err(|_| super::internal_server_error())
}

pub async fn get_shop_catalog(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    match shop_listings(&state, &mut read, &parse_shop_filters(&pairs)).await {
        Ok((data, total)) => Json(DataTotal { data, total }).into_response(),
        Err(e) => readers::index_api_error(e),
    }
}

pub async fn get_legacy_catalog(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    match legacy_listings(&state, &mut read, &parse_legacy_filters(&pairs)).await {
        Ok((data, total)) => Json(DataTotal { data, total }).into_response(),
        Err(e) => readers::index_api_error(e),
    }
}

/// Whether a read names what it reads (a collection, an item, a creator or a search): an item
/// page, checkout, the cart's price read, a creator page or a typed search. It reads fresh and
/// carries no creator profiles, so it never waits on the creator directory.
fn names_its_rows(f: &UnifiedCatalogFilters) -> bool {
    let b = &f.base;
    f.contract_addresses.is_some()
        || f.item_ids.is_some()
        || b.contract_address.is_some()
        || b.item_id.is_some()
        || !b.creator.is_empty()
        || b.search.is_some()
}

fn body_of(v: impl Serialize) -> Result<Value, ApiError> {
    serde_json::to_value(v).map_err(|e| ApiError::Internal(e.to_string()))
}

/// A grouped browse read carries its creators' profiles, read after the
/// listing snapshot is released, for the page's creators only
/// ([`page_creator_profiles`]).
pub async fn get_unified_catalog(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let filters = parse_unified_filters(&pairs);
    let group_by = parse_unified_group_by(&pairs);
    // Read before the snapshot opens: no pool work waits while it holds its
    // connection.
    let rate = match mana_usd_rate(&state).await {
        Ok(rate) => rate,
        Err(envelope) => return envelope,
    };
    let with_profiles = !names_its_rows(&filters) && group_by == UnifiedGroupBy::Item;
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    let result = match group_by {
        UnifiedGroupBy::Item => unified_items(&state, &mut read, &filters, rate)
            .await
            .and_then(|(data, total)| body_of(DataTotal { data, total })),
        UnifiedGroupBy::Listing => unified_listings(&state, &mut read, &filters, rate)
            .await
            .and_then(|(data, total)| body_of(DataTotal { data, total })),
    };
    let sources = read.sources();
    drop(read);
    let profiles = match (&result, with_profiles) {
        (Ok(body), true) => {
            page_creator_profiles(&state, search::Caller::Unified, &sources, body).await
        }
        _ => None,
    };
    match result {
        Ok(body) => with_creator_profiles(body, profiles.as_ref()),
        Err(e) => readers::index_api_error(e),
    }
}

pub async fn get_importable_listings(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    let seller = Params::new(&pairs).get_address("seller", true, None);
    let data = match seller {
        Some(seller) => match importable_listings(&state, &mut read, &seller).await {
            Ok(data) => data,
            Err(e) => return readers::index_api_error(e),
        },
        None => Vec::new(),
    };
    Json(ImportableResponseBody { data }).into_response()
}

/// Digits only, not a u64 parse: a huge id must still be accepted.
fn is_numeric_item_id(item_id: &str) -> bool {
    !item_id.is_empty() && item_id.bytes().all(|b| b.is_ascii_digit())
}

/// A malformed deep link yields an empty rail without touching the database.
pub async fn get_related_catalog(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let p = Params::new(&pairs);
    let contract_address = p.get_address("contractAddress", true, None);
    let item_id = p.get_string("itemId", None);
    // The anchor's network: Polygon's item first when none is named.
    let network = p
        .get_string("network", None)
        .and_then(|s| Network::parse(&s));
    let first = finite_i64(p.get_number("first", None));
    let target = match (contract_address, item_id) {
        (Some(contract_address), Some(item_id)) if is_numeric_item_id(&item_id) => {
            // Read before the snapshot opens: no pool work waits while it
            // holds its connection.
            match mana_usd_rate(&state).await {
                Ok(rate) => Some((contract_address, item_id, rate)),
                Err(envelope) => return envelope,
            }
        }
        _ => None,
    };
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    let data = match target {
        Some((contract_address, item_id, rate)) => {
            match related_items(
                &state,
                &mut read,
                network,
                &contract_address,
                &item_id,
                first,
                &parse_related_filters(&pairs),
                rate,
            )
            .await
            {
                Ok(data) => data,
                Err(e) => return readers::index_api_error(e),
            }
        }
        None => Vec::new(),
    };
    Json(RelatedResponseBody { data }).into_response()
}

/// Read listing proofs on the snapshot that supplies the trending page.
pub async fn get_trending_catalog(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let req = parse_trending_filters(&pairs);
    let (first, days) = (
        trending_clamp_first(req.first),
        trending_clamp_days(req.days),
    );
    // Pool work first: the reads below hold their connection.
    let rate = match mana_usd_rate(&state).await {
        Ok(rate) => rate,
        Err(envelope) => return envelope,
    };
    // Without the mainnet sales index the signal is the subgraph reader's:
    // unavailable trades refuse first, then the call runs with no
    // connection held, and the page checks again on its own read.
    let fetched = if trending_sales::native(&state) {
        None
    } else {
        match priced_preflight(&state, None).await {
            Ok(read) => drop(read),
            Err(r) => return r,
        }
        match trending_sales::subgraph_sales(&state, days).await {
            Ok(sales) => Some(sales),
            Err(r) => return r,
        }
    };
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    // The native signal and the page on one snapshot.
    let (published, sales) = match fetched {
        Some(sales) => (None, sales),
        None => match trending_sales::recent(&state, &mut read.tx, days).await {
            Ok((published, sales)) => (Some(published), sales),
            Err(r) => return r,
        },
    };
    let data = trending_items(&state, &mut read, Some(first), &sales, &req.filters, rate).await;
    let body = match data.and_then(|data| {
        body_of(TrendingResponseBody { data }).map_err(IntoResponse::into_response)
    }) {
        Ok(body) => body,
        Err(e) => return e.into_response(),
    };
    let sources = read.sources();
    drop(read);
    let profiles = page_creator_profiles(&state, search::Caller::Trending, &sources, &body).await;
    // The page answers only while the sales it ranked are still published.
    if let Err(r) = trending_sales::ensure_fresh(published.as_ref()) {
        return r;
    }
    with_creator_profiles(body, profiles.as_ref())
}

/// The profiles of the creators of `body`'s rows, read by `sources`' bounded
/// page seek (`search::ranked_profiles`) with no connection of the page held.
/// `None` when it can't answer in time: the page then answers without inline
/// profiles, and its cards ask `/lambdas/profiles`.
async fn page_creator_profiles(
    state: &SharedState,
    caller: search::Caller,
    sources: &str,
    body: &Value,
) -> Option<HashMap<String, CreatorProfile>> {
    let mut creators: Vec<String> = page_creators(body).into_iter().collect();
    creators.sort_unstable();
    search::ranked_profiles(state, caller, sources, &creators).await
}

/// The creators of `body`'s rows, lowercase.
fn page_creators(body: &Value) -> HashSet<String> {
    body.get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(creator_of)
        .collect()
}

/// A row's creator, lowercase.
fn creator_of(row: &Value) -> Option<String> {
    row.get("creator")
        .and_then(Value::as_str)
        .map(str::to_lowercase)
}

/// Name the page's creators, and revalidate every listing page.
fn with_creator_profiles(
    mut body: Value,
    profiles: Option<&HashMap<String, CreatorProfile>>,
) -> Response {
    if let Some(profiles) = profiles {
        name_creators(&mut body, profiles);
    }
    (profiles_revalidate(), Json(body)).into_response()
}

/// Short cache for top creators while the profile directory is refreshing.
fn brief_cache() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public,max-age=60,s-maxage=60"),
    );
    headers
}

/// The `Cache-Control` of a response that carries creator profiles: a cache may keep it only to
/// revalidate it, so a profile the content denylist withholds is gone from its next answer.
fn profiles_revalidate() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers
}

/// Sets each row's `creatorProfile` from its creator's profile (rows of creators with none get
/// none, and the cards ask `/lambdas/profiles`), so the overview's cards need no request.
fn name_creators(body: &mut Value, profiles: &HashMap<String, CreatorProfile>) {
    let Some(rows) = body.get_mut("data").and_then(Value::as_array_mut) else {
        return;
    };
    for row in rows.iter_mut() {
        let profile = creator_of(row).and_then(|c| profiles.get(&c));
        let Some(fields) = row.as_object_mut() else {
            continue;
        };
        match profile.map(serde_json::to_value) {
            Some(Ok(profile)) => {
                fields.insert("creatorProfile".to_string(), profile);
            }
            _ => {
                fields.remove("creatorProfile");
            }
        }
    }
}

pub async fn get_suggested_catalog(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    // Pool work first: the reads below hold their connection. Whether the
    // neighbours are built is no catalogue row, and a failed check must not
    // abort the read's transaction.
    let rate = match mana_usd_rate(&state).await {
        Ok(rate) => rate,
        Err(envelope) => return envelope,
    };
    let built = super::neighbours::built(&state.pool).await;
    // The gate first, on a short read: a refusal answers without waiting on
    // the signer's EIP-1654 call, which runs with no connection held.
    if let Err(r) = priced_preflight(&state, None).await {
        return r;
    }
    let verified = match super::signed::optional_signer(
        state.eip1654.as_deref(),
        &headers,
        "get",
        "/v3/catalog/suggested",
    )
    .await
    {
        Ok(v) => v.map(|a| a.to_lowercase()),
        Err(e) => return e.into_response(),
    };
    let p = Params::new(&pairs);
    let first = finite_i64(p.get_number("first", None));
    let limit = crate::market::casts::page(first.unwrap_or(12).clamp(1, 40));
    let filters = UnifiedCatalogFilters {
        base: ShopCatalogFilters {
            category: p.get_string("category", None),
            include_social_emotes: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let personal_on = async |read: &mut CatalogueRead| {
        suggested_personal(
            &state,
            read,
            built,
            &p,
            verified.as_deref(),
            &filters,
            rate,
            limit,
        )
        .await
    };
    let mut read = match priced_preflight(&state, None).await {
        Ok(read) => read,
        Err(r) => return r,
    };
    let mut data = match personal_on(&mut read).await {
        Ok(rows) => rows,
        Err(r) => return r,
    };
    let mut personalized = !data.is_empty();
    let mut signal = None;
    if data.len() < limit {
        let sales = if trending_sales::native(&state) {
            // The trending floor, from the sales signal on the same snapshot.
            match trending_sales::recent(&state, &mut read.tx, trending_clamp_days(None)).await {
                Ok((published, sales)) => {
                    signal = Some(published);
                    sales
                }
                Err(r) => return r,
            }
        } else {
            // The subgraph reader's call: the read is released for it and
            // opened again, rechecked, and the whole page, its personal rows
            // included, is read on that one snapshot.
            drop(read);
            let sales =
                match trending_sales::subgraph_sales(&state, trending_clamp_days(None)).await {
                    Ok(sales) => sales,
                    Err(r) => return r,
                };
            read = match priced_read(&state, None).await {
                Ok(read) => read,
                Err(r) => return r,
            };
            data = match personal_on(&mut read).await {
                Ok(rows) => rows,
                Err(r) => return r,
            };
            personalized = !data.is_empty();
            sales
        };
        if data.len() < limit {
            let trending = match trending_items(
                &state,
                &mut read,
                Some(crate::market::casts::len_i64(limit) * 2),
                &sales,
                &filters,
                rate,
            )
            .await
            {
                Ok(items) => items,
                Err(r) => return r,
            };
            fill_with_trending(&mut data, trending, limit);
        }
    }
    // A floor answers only while the sales it ranked are still published.
    if let Err(r) = trending_sales::ensure_fresh(signal.as_ref()) {
        return r;
    }
    // The whole page answers from this read.
    read.note(&state);
    (
        [(CACHE_CONTROL, "private, no-store")],
        Json(SuggestionsResponse {
            data,
            personalized,
            algorithm: SUGGESTIONS_ALGORITHM_VERSION.to_string(),
        }),
    )
        .into_response()
}

/// The suggested feed's personal rows on `read`: none until the neighbours
/// are built, and none unless there are at least [`MIN_PERSONAL_ROWS`].
#[allow(
    clippy::too_many_arguments,
    reason = "the feed's inputs, read once by the handler"
)]
async fn suggested_personal(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    built: bool,
    p: &Params<'_>,
    verified: Option<&str>,
    filters: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    limit: usize,
) -> Result<Vec<SuggestedItem>, Response> {
    if !built {
        return Ok(Vec::new());
    }
    match personal_rows(state, read, p, verified, filters, rate, limit).await {
        Ok(rows) if rows.len() >= MIN_PERSONAL_ROWS => Ok(rows),
        Ok(_) => Ok(Vec::new()),
        Err(e) => Err(readers::index_api_error(e)),
    }
}

/// Fills `data` up to `limit` with the trending items it does not hold yet.
fn fill_with_trending(data: &mut Vec<SuggestedItem>, trending: Vec<TrendingItem>, limit: usize) {
    // An item is its network, contract and item ID: the two networks'
    // contracts can share an address.
    let key = |i: &UnifiedItem| {
        (
            i.network,
            i.contract_address.clone(),
            i.item_id.clone().unwrap_or_default(),
        )
    };
    for t in trending {
        if data.len() >= limit {
            break;
        }
        let id = key(&t.item);
        if data.iter().any(|d| key(&d.item) == id) {
            continue;
        }
        data.push(SuggestedItem {
            item: t.item,
            reason: SuggestionReason {
                kind: "trending",
                item_id: None,
                creator: None,
            },
            score: 0.0,
        });
    }
}

pub async fn get_top_creators(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let p = Params::new(&pairs);
    let (first, days) = (
        finite_i64(p.get_number("first", None)),
        finite_i64(p.get_number("days", None)),
    );
    // The gate, the sales publications and the ranking memo on one read: a
    // refusal or a warm ranking answers from it, and a miss ranks on it. A
    // ranking is shared only under an exact key (`top_creators_key`), every
    // `first` from one. Without the mainnet sales index a miss releases the
    // read for the subgraph reader's call, then starts again on a new one.
    let native = trending_sales::native(&state);
    // The window's start, taken once: the memo key and the sales read use
    // the same one, so a ranking can't cross a UTC midnight.
    let from = super::items::midnight_days_ago(top_creators_clamp_days(days));
    let mut fetched: Option<Vec<SignalSale>> = None;
    let (mut data, sources, published) = loop {
        let mut read = match priced_preflight(&state, None).await {
            Ok(read) => read,
            Err(r) => return r,
        };
        let published = if native {
            match trending_sales::published(&state, &mut read.tx).await {
                Ok(published) => Some(published),
                Err(r) => return r,
            }
        } else {
            None
        };
        // A 30-day answer first checks the database standings and repair witness on this read.
        let key = top_creators_key(days, from, &read, published.as_ref())
            .filter(|_| top_creators_clamp_days(days) != 30);
        let (stamp, sources) = (read.stamp(), read.sources());
        if let Some(value) = key.and_then(|key| state.readers.fresh(Ttl::M15, &key)) {
            // A warm ranking answers from this read's copy, so its stamp is
            // this one.
            drop(read);
            stamp.note(&state);
            let ranked = match creators_of(&value) {
                Ok(data) => first_creators(data, first),
                Err(r) => return r,
            };
            break (ranked, sources, published);
        }
        let sales = match (&published, &fetched) {
            (Some(published), _) => CreatorSales::Published(published),
            (None, Some(sales)) => CreatorSales::Fetched(sales),
            (None, None) => {
                drop(read);
                match trending_sales::subgraph_sales_since(&state, from).await {
                    Ok(sales) => {
                        fetched = Some(sales);
                        continue;
                    }
                    Err(_) => {
                        return readers::upstream_failed(
                            "/v3/catalog/creators",
                            "sales reader unavailable",
                        );
                    }
                }
            }
        };
        // The ranking memo holds the read only in the request that fetches
        // it; one that waits drops it first, and starts again if that fetch
        // failed.
        let mut held = Some(read);
        match top_creators(&state, &mut held, first, days, from, sales).await {
            Ok(Some(data)) => {
                // Released before the directory, which may read the pool.
                drop(held);
                stamp.note(&state);
                break (data, sources, published);
            }
            Ok(None) => continue,
            Err(r) => return r,
        }
    };
    let ids: Vec<_> = data.iter().map(|creator| creator.id.clone()).collect();
    let profiles = search::ranked_profiles(&state, search::Caller::Creators, &sources, &ids).await;
    if let Err(r) = trending_sales::ensure_fresh(published.as_ref()) {
        return r;
    }
    let cache = if let Some(mut profiles) = profiles {
        for creator in &mut data {
            creator.profile = profiles.remove(&creator.id);
        }
        profiles_revalidate()
    } else {
        brief_cache()
    };
    (cache, Json(TopCreatorsResponseBody { data })).into_response()
}

#[cfg(test)]
#[path = "items_by_keys_parity.rs"]
mod items_by_keys_parity;

#[cfg(test)]
#[path = "discounted_scope_parity.rs"]
mod discounted_scope_parity;

#[cfg(test)]
#[path = "item_offer_tests.rs"]
mod item_offer_tests;

#[cfg(test)]
mod tests {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "test fixtures use small literal values"
    )]

    use super::*;
    use serde_json::json;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn numeric_item_id_guard_keeps_non_digit_ids_away_from_the_numeric_cast() {
        for junk in [
            "abc",
            "1e3",
            "-1",
            "1.5",
            "3; DROP TABLE item",
            " ",
            "0x03",
            "",
        ] {
            assert!(!is_numeric_item_id(junk), "{junk:?}");
        }
        assert!(is_numeric_item_id("3") && is_numeric_item_id("90071992547409910000"));
    }

    #[test]
    fn the_unified_parameters_read_both_encodings() {
        let f = parse_unified_filters(&pairs(&[
            ("wearableGender", "male,female"),
            (
                "contractAddress",
                "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA,junk",
            ),
            ("includeLegacySecondary", "true"),
            ("source", "legacy"),
            ("discounted", "false"),
        ]));
        assert_eq!(f.base.wearable_genders, vec!["male", "female"]);
        assert_eq!(
            f.contract_addresses,
            Some(vec![
                "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string()
            ])
        );
        assert!(f.base.contract_address.is_none() && f.include_legacy_secondary);
        assert_eq!(
            (f.source, f.base.discounted),
            (Some(UnifiedSource::Legacy), Some(false))
        );
        assert_eq!(
            parse_unified_group_by(&pairs(&[("groupBy", "item")])),
            UnifiedGroupBy::Item
        );
        assert_eq!(
            parse_unified_group_by(&pairs(&[("groupBy", "nope")])),
            UnifiedGroupBy::Listing
        );
        let blank = parse_unified_filters(&pairs(&[("contractAddress", " ")]));
        assert!(blank.contract_addresses.is_none());
        let junk = parse_unified_filters(&pairs(&[("contractAddress", "junk")]));
        assert_eq!(junk.contract_addresses, Some(vec![]));
        assert_eq!(
            body_shapes_for_genders(&["unisex".to_string()]),
            Some(vec!["BaseMale".to_string(), "BaseFemale".to_string()])
        );
        assert!(
            !parse_shop_filters(&pairs(&[("includeSocialEmotes", "false")])).include_social_emotes
        );
        assert_eq!(
            parse_shop_filters(&pairs(&[("listingType", "typo")])).listing_type,
            None
        );
    }

    fn candidate(
        id: &str,
        collection: &str,
        creator: &str,
        sub: &str,
        wearable: bool,
        trigger: &str,
        score: f64,
    ) -> RailCandidate {
        RailCandidate {
            id: id.into(),
            collection: collection.into(),
            creator: creator.into(),
            sub_category: sub.into(),
            is_wearable: wearable,
            trigger: Some(trigger.into()),
            score,
        }
    }

    /// Equal scores keep the order the wire ids give, whatever order the
    /// candidates came in; only the same wire id on two networks falls to
    /// the network.
    #[test]
    fn a_tie_is_broken_by_the_wire_id_then_the_network() {
        let tied = |id: &str, collection: &str| {
            candidate(id, collection, collection, "hat", true, collection, 1.0)
        };
        let candidates = vec![
            tied("matic:0x111-0", "a"),
            tied("ethereum:0x999-0", "b"),
            tied("matic:0xaaa-0", "c"),
            tied("ethereum:0xaaa-0", "d"),
        ];
        let order = |input: Vec<RailCandidate>| {
            rerank_for_diversity(input, 4, 1.0)
                .into_iter()
                .map(|c| c.id)
                .collect::<Vec<_>>()
        };
        let expected = [
            "matic:0x111-0",
            "ethereum:0x999-0",
            "ethereum:0xaaa-0",
            "matic:0xaaa-0",
        ];
        assert_eq!(order(candidates.clone()), expected);
        assert_eq!(order(candidates.into_iter().rev().collect()), expected);
    }

    #[test]
    fn the_rail_is_re_ranked_for_variety_and_relaxes_in_tiers() {
        // Eight items from one drop by one creator outscore everything else.
        let sub = |i: usize| {
            if i.is_multiple_of(2) {
                "wearable:hat"
            } else {
                "wearable:shoes"
            }
        };
        let mut pool: Vec<RailCandidate> = (0..8)
            .map(|i| {
                candidate(
                    &format!("a-{i}"),
                    "a",
                    "alice",
                    sub(i),
                    true,
                    &format!("t{i}"),
                    10.0 - i as f64,
                )
            })
            .collect();
        pool.push(candidate(
            "b-0",
            "b",
            "bob",
            "wearable:mask",
            true,
            "t8",
            1.0,
        ));
        pool.push(candidate(
            "e-0",
            "e",
            "erin",
            "wearable:top",
            true,
            "t9",
            0.95,
        ));
        pool.push(candidate(
            "c-0",
            "c",
            "carol",
            "emote:dance",
            false,
            "t10",
            0.9,
        ));
        let rail = rerank_for_diversity(pool.clone(), 4, 0.7);
        let ids: Vec<&str> = rail.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["a-0", "a-1", "b-0", "c-0"],
            "two per collection, then the emote share over a fourth wearable: {ids:?}"
        );
        let same_sub = vec![
            candidate("h-0", "h", "h", "wearable:hat", true, "u0", 3.0),
            candidate("i-0", "i", "i", "wearable:hat", true, "u1", 2.0),
            candidate("j-0", "j", "j", "wearable:shoes", true, "u2", 1.0),
        ];
        let ids: Vec<String> = rerank_for_diversity(same_sub, 3, 1.0)
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(
            ids,
            vec!["h-0", "j-0", "i-0"],
            "no sub-category twice in a row while supply allows"
        );
        // Short supply relaxes rather than returning a short rail.
        let rail = rerank_for_diversity(pool[..8].to_vec(), 5, 0.7);
        assert_eq!(
            rail.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["a-0", "a-1", "a-2", "a-3", "a-4"],
            "the last tier is score order"
        );
    }

    #[test]
    fn one_profile_item_explains_at_most_two_rows() {
        let pool: Vec<RailCandidate> = (0..6)
            .map(|i| {
                candidate(
                    &format!("x{i}-0"),
                    &format!("x{i}"),
                    &format!("creator{i}"),
                    &format!("wearable:c{i}"),
                    true,
                    if i < 4 { "ruler" } else { "other" },
                    10.0 - i as f64,
                )
            })
            .collect();
        let rail = rerank_for_diversity(pool, 4, 1.0);
        let triggers: Vec<&str> = rail.iter().map(|c| c.trigger.as_deref().unwrap()).collect();
        assert_eq!(
            triggers.iter().filter(|t| **t == "ruler").count(),
            2,
            "{triggers:?}"
        );
        assert_eq!(
            rail.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            vec!["x0-0", "x1-0", "x4-0", "x5-0"]
        );
    }

    #[test]
    fn the_profile_keeps_each_items_strongest_signal_and_reads_both_spellings() {
        let c = "0xcccccccccccccccccccccccccccccccccccccccc";
        assert_eq!(
            urn_to_item_id(&format!(
                "urn:decentraland:matic:collections-v2:{}:7",
                c.to_uppercase().replace("0X", "0x")
            )),
            Some(format!("{c}-7"))
        );
        assert_eq!(
            urn_to_item_id(&format!("urn:decentraland:amoy:collections-v2:{c}:0")),
            Some(format!("{c}-0"))
        );
        assert_eq!(
            urn_to_item_id("urn:decentraland:off-chain:base-avatars:eyebrows_00"),
            None
        );
        assert_eq!(
            urn_to_item_id(&format!("urn:decentraland:ethereum:collections-v1:{c}:7")),
            None
        );
        let pairs = pairs(&[(
            "equipped",
            &format!("urn:decentraland:matic:collections-v2:{c}:1,{c}-1,{c}-2,junk,{c}-x"),
        )]);
        let p = Params::new(&pairs);
        assert_eq!(
            item_id_values(&p, "equipped", MAX_EQUIPPED),
            vec![format!("matic:{c}-1"), format!("{c}-1"), format!("{c}-2")],
            "a URN names Polygon's item; a bare id names no network, until the \
             profile resolves it (Polygon's first) and merges the two"
        );
        assert_eq!(item_id_values(&p, "equipped", 1).len(), 1);
        let profile = build_profile(
            &["a-1".into(), "a-2".into()],
            &["a-2".into()],
            &["a-1".into()],
            &["a-2".into(), "a-3".into()],
        );
        assert_eq!(
            profile,
            vec![
                ("a-1".to_string(), SeedSource::Equipped),
                ("a-2".to_string(), SeedSource::Favorite),
                ("a-3".to_string(), SeedSource::Seed)
            ]
        );
        assert_eq!(
            [
                SeedSource::Owned,
                SeedSource::Favorite,
                SeedSource::Equipped,
                SeedSource::Seed
            ]
            .map(SeedSource::reason),
            [
                "co_owned",
                "favorite_similar",
                "equipped_similar",
                "seed_similar"
            ]
        );
    }

    #[test]
    fn a_coupon_pairs_with_the_marketplace_its_manager_is_wired_into() {
        let pairings = coupon_pairings();
        let mainnet_v3 = (
            "0xe38ef22abe871513555cba89adfe45ab4f548ada".to_string(),
            "0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813".to_string(),
        );
        let mainnet_v2 = (
            "0xa40b1d129b8906888720686f3a01921ddf37716f".to_string(),
            "0x3fd3056ee72a2a85e9392fab3a450e7736536081".to_string(),
        );
        assert!(
            pairings.contains(&(137, mainnet_v3.0.clone(), mainnet_v3.1.clone())),
            "{pairings:?}"
        );
        assert!(
            pairings.contains(&(137, mainnet_v2.0.clone(), mainnet_v2.1.clone())),
            "{pairings:?}"
        );
        assert!(
            !pairings.contains(&(137, mainnet_v3.0, mainnet_v2.1)),
            "a manager redeems only through its own marketplace"
        );
        assert!(
            pairings
                .iter()
                .all(|(chain, _, _)| [137, 1].contains(chain)),
            "only the chains this deployment serves: {pairings:?}"
        );
        let mut b = Builder::new();
        let legacy = unified_branch(
            &mut b,
            UnifiedSource::Legacy,
            UnifiedAcquisition::Store,
            Some("$1"),
            &UnifiedCatalogFilters::default(),
            "$2",
        );
        assert!(
            !legacy.contains("shop.coupons") && legacy.contains("NULL::jsonb AS coupon"),
            "{legacy}"
        );
    }

    #[test]
    fn individual_items_are_parsed_and_unioned_with_the_collections() {
        let a = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let c = "0xcccccccccccccccccccccccccccccccccccccccc";
        let f = parse_unified_filters(&pairs(&[
            (
                "items",
                "0xCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC-007,junk,0xcc-1",
            ),
            ("items", &format!("{c}-0, {c}-x")),
        ]));
        assert_eq!(
            f.item_ids,
            Some(vec![format!("{c}-7"), format!("{c}-0")]),
            "zeros stripped, malformed dropped"
        );
        assert!(f.contract_addresses.is_none());
        assert!(
            parse_unified_filters(&pairs(&[("items", " , ")]))
                .item_ids
                .is_none(),
            "blank reads as absent"
        );
        assert_eq!(
            parse_unified_filters(&pairs(&[("items", "junk")])).item_ids,
            Some(vec![])
        );

        let where_of = |f: &UnifiedCatalogFilters| {
            let mut b = Builder::new();
            unified_selection(&mut b, f)
        };
        let both = UnifiedCatalogFilters {
            contract_addresses: Some(vec![a.into()]),
            item_ids: Some(vec![format!("{c}-7")]),
            ..Default::default()
        };
        let clause = where_of(&both).unwrap();
        assert!(
            clause.contains(" OR ")
                && clause.contains("mv.contract_address || '-' || mv.item_id::text = ANY("),
            "a union: {clause}"
        );
        let only_items = UnifiedCatalogFilters {
            contract_addresses: Some(vec![]),
            item_ids: Some(vec![format!("{c}-7")]),
            ..Default::default()
        };
        let clause = where_of(&only_items).unwrap();
        assert!(
            !clause.contains("FALSE") && !clause.contains(" OR "),
            "an empty collection set keeps the named items: {clause}"
        );
        let none = UnifiedCatalogFilters {
            contract_addresses: Some(vec![]),
            item_ids: Some(vec![]),
            ..Default::default()
        };
        assert_eq!(
            where_of(&none).as_deref(),
            Some("FALSE"),
            "both empty fails closed"
        );
        assert_eq!(where_of(&UnifiedCatalogFilters::default()), None);
    }

    #[test]
    fn items_by_keys_read_only_the_open_trades_of_the_keys_contracts() {
        let ids = vec![
            "0xaa-1".to_string(),
            "0xAA-2".to_string(),
            "0xbb-3".to_string(),
        ];
        assert_eq!(id_contracts(&ids), vec!["0xaa", "0xbb"]);
        let keys: Vec<trending_sales::ItemKey> =
            [("matic", "0xaa", "1"), ("ethereum", "0xbb", "3")]
                .map(|(n, c, i)| (n.into(), c.into(), i.into()))
                .into();
        let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
        let by_keys = build_items_by_keys_sql(
            &keys,
            &UnifiedCatalogFilters::default(),
            rate,
            FeedClock::unbounded(),
        )
        .sql;
        assert!(
            by_keys.contains(
                "sent.direction = 'sent' AND sent.contract_address IN (SELECT unnest($3::text[]))"
            ) && by_keys.contains(
                "(lower(d.network) || ':' || d.contract_address || '-' || d.item_id) = ANY("
            ),
            "{by_keys}"
        );
        let feed = build_unified_items_sql(
            &UnifiedCatalogFilters::default(),
            rate,
            FeedClock::unbounded(),
        )
        .sql;
        assert!(
            !feed.contains("unnest("),
            "a feed reads every open trade: {feed}"
        );
    }

    #[test]
    fn a_read_names_the_contracts_of_its_filter_and_its_selection() {
        let (a, b, c) = (
            "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "0xcccccccccccccccccccccccccccccccccccccccc",
        );
        let named = |list: &[(&str, &str)]| named_contracts(&parse_unified_filters(&pairs(list)));
        assert_eq!(named(&[("first", "5")]), None);
        assert_eq!(
            named(&[("contractAddress", a), ("itemId", "0")]),
            Some(vec![a.to_lowercase()])
        );
        let items = format!("{c}-1,{a}-2");
        assert_eq!(
            named(&[("contractAddress", b), ("items", &items)]),
            Some(vec![a.to_lowercase(), b.to_string(), c.to_string()])
        );
        assert_eq!(named(&[("contractAddress", "nope")]), Some(vec![]));
    }

    #[test]
    fn clamps_and_floors_follow_the_old_bounds() {
        // The native page and creator_rail_page partial index use these floors.
        assert_eq!(
            (top_creators_min_sales(30), TOP_CREATORS_MIN_ITEMS),
            (5, 10)
        );
        assert_eq!(
            (
                shop_clamp_first(None),
                shop_clamp_first(Some(0)),
                shop_clamp_first(Some(5000))
            ),
            (48, 1, 1000)
        );
        assert_eq!(
            (
                top_creators_min_sales(30),
                top_creators_min_sales(7),
                top_creators_min_sales(1),
                top_creators_min_sales(365)
            ),
            (5, 2, 2, 61)
        );
        assert_eq!(
            (
                trending_clamp_days(None),
                trending_clamp_days(Some(30)),
                trending_clamp_first(Some(500))
            ),
            (7, 7, 50)
        );
        assert_eq!(credits_to_wei(2.7), Some(2 * USD_WEI_PER_CREDIT));
        assert_eq!(credits_to_wei(1e40), Some(u128::MAX));
        assert_eq!(unified_min_price_bound_wei(0.0), None);
        assert_eq!(
            unified_min_price_bound_wei(3.0),
            Some(2 * USD_WEI_PER_CREDIT)
        );
        assert_eq!(
            related_rarity_sort_key(Some("epic"))
                .unwrap()
                .matches("WHEN")
                .count(),
            8
        );
        assert!(related_rarity_sort_key(Some("weird")).is_none());
    }

    #[test]
    fn the_feeds_read_the_mirror_tables_and_bind_everything() {
        let shop = build_shop_listings_sql(
            &parse_shop_filters(&pairs(&[
                ("search", "hat"),
                ("rarity", "Epic"),
                ("minPriceCredits", "3"),
                ("sortBy", "cheapest"),
                ("discounted", "true"),
            ])),
            FeedClock::unbounded(),
        );
        assert!(
            shop.sql.contains("shop.items i")
                && shop.sql.contains("unified_trades u")
                && shop.sql.contains("u.received_asset_type = 2"),
            "{}",
            shop.sql
        );
        assert!(
            shop.sql.contains("cp.id IS NOT NULL")
                && shop.sql.contains("ORDER BY sub.usd_wei ASC, sub.trade_id"),
            "{}",
            shop.sql
        );
        assert!(
            shop.sql.contains("LEFT JOIN LATERAL") && shop.sql.contains("FROM shop.coupons c"),
            "the native branch joins the coupons: {}",
            shop.sql
        );
        assert!(
            !shop.sql.contains("hat") && !shop.sql.contains("epic"),
            "values are bound: {}",
            shop.sql
        );
        let legacy = build_legacy_listings_sql(
            &parse_legacy_filters(&pairs(&[("category", "emote"), ("sortBy", "discount")])),
            FeedClock::unbounded(),
        );
        assert!(
            legacy.sql.contains("u.received_asset_type = 1")
                && legacy.sql.contains("u.type = 'public_item_order'")
                && legacy.sql.contains("ILIKE 'emote%'")
                && legacy.sql.contains("ORDER BY sub.created_at DESC"),
            "{}",
            legacy.sql
        );
        // The parts of the open-trade CTE a read of `f` builds.
        let trades_parts = |f: &UnifiedCatalogFilters| {
            crate::market::catalog::unified_trades_cte_for_listing(
                "$1",
                "$2",
                None,
                f.base.listing_type,
                Some(&|kind| trades_read_by(f, kind)),
            )
            .matches("UNION ALL")
            .count()
        };
        let grouped = parse_unified_filters(&pairs(&[("groupBy", "item")]));
        let unified = build_unified_items_sql(
            &grouped,
            ManaUsdRate::parse_usd_per_mana("0.5").unwrap(),
            FeedClock::unbounded(),
        );
        // Two branches of the feed's own, besides the open-trade CTE's parts.
        assert_eq!(
            unified.sql.matches("UNION ALL").count(),
            2 + trades_parts(&grouped),
            "{}",
            unified.sql
        );
        assert!(
            unified.sql.contains("search_is_store_minter = true")
                && unified
                    .sql
                    .contains("DISTINCT ON (f.network, f.contract_address, f.item_id)")
                && unified.sql.contains("listing_count"),
            "{}",
            unified.sql
        );
        let native_filters = parse_unified_filters(&pairs(&[("source", "native")]));
        let native = build_unified_listings_sql(
            &native_filters,
            ManaUsdRate::parse_usd_per_mana("0.5").unwrap(),
            FeedClock::unbounded(),
        );
        assert!(
            native.sql.matches("UNION ALL").count()
                == if native.sql.contains("unified_trades AS (") {
                    trades_parts(&native_filters)
                } else {
                    0
                }
                && !native.sql.contains("store"),
            "{}",
            native.sql
        );
        let importable = build_importable_listings_sql("0xABC", FeedClock::unbounded());
        assert!(
            importable.sql.contains("WHERE sub.signer =")
                && !importable.sql.contains(" AND u.type = 'public_item_order'"),
            "{}",
            importable.sql
        );
        let related = build_related_items_sql(
            Network::Matic,
            "0xabc",
            "7",
            "wearable",
            Some("hat"),
            Some("rare"),
            None,
            &RelatedItemsFilters::default(),
            ManaUsdRate::parse_usd_per_mana("0.5").unwrap(),
            FeedClock::unbounded(),
        );
        let creator = build_shop_listings_sql(
            &parse_shop_filters(&pairs(&[("creator", "0xabc")])),
            FeedClock::unbounded(),
        );
        assert!(
            creator.sql.contains("JOIN shop.items i ON i.contract_address = u.contract_address_sent AND i.item_id = u.item_id AND i.network = lower(u.network)")
                && !creator.sql.contains("OFFSET 0) i ON TRUE"),
            "creator-filtered items keep the ordinary full-key join: {}",
            creator.sql
        );
        for feed in [&shop, &legacy, &related, &importable] {
            assert!(
                feed.sql.contains(
                    "i.item_id = u.item_id AND i.network = lower(u.network) OFFSET 0) i ON TRUE"
                ),
                "keep the full item key inside the per-trade lookup: {}",
                feed.sql
            );
        }
        assert!(
            related.sql.contains("CASE lower(d.rarity)")
                && related.sql.contains("NOT ILIKE 'emote%'"),
            "{}",
            related.sql
        );
    }

    fn unified_item(c: &str, i: &str) -> UnifiedItem {
        UnifiedItem {
            source: "native".into(),
            acquisition: "trade".into(),
            trade_id: Some("t".into()),
            listing_type: "primary".into(),
            contract_address: c.into(),
            item_id: Some(i.into()),
            token_id: None,
            name: String::new(),
            thumbnail: String::new(),
            rarity: "common".into(),
            category: "wearable".into(),
            wearable_category: None,
            emote_loop: None,
            gender: None,
            creator: String::new(),
            seller: None,
            issued_id: None,
            price_credits: Some(1),
            sale: ShopSaleFields::default(),
            mana_wei: None,
            listing_count: 1,
            available: 1,
            network: Network::Matic,
            chain_id: ChainId::MaticMainnet,
            created_at: 0,
            creator_profile: None,
        }
    }

    #[test]
    fn the_feeds_name_their_creators_inline() {
        let row = |creator: &str| UnifiedItem {
            creator: creator.into(),
            ..unified_item("0xc", "1")
        };
        let page = serde_json::to_value(DataTotal {
            data: vec![row("0xAA"), row("0xcc")],
            total: 2,
        })
        .unwrap();
        assert!(
            page["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("creatorProfile").is_none()),
            "a memoized page carries no profile"
        );
        let profiles = HashMap::from([(
            "0xaa".to_string(),
            CreatorProfile {
                name: "Quack".into(),
                face: None,
                claimed: true,
            },
        )]);
        let mut body = page.clone();
        name_creators(&mut body, &profiles);
        assert_eq!(
            body["data"][0]["creatorProfile"],
            json!({ "name": "Quack", "face": null, "claimed": true }),
            "a row's creator is matched in lowercase"
        );
        assert!(
            body["data"][1].get("creatorProfile").is_none(),
            "an unknown creator is left to the client: {}",
            body["data"][1]
        );
    }

    /// Two networks' items at one contract and item ID, tied on sales and
    /// volume, rank the same whichever order the lookup returns them in.
    #[test]
    fn rank_trending_breaks_a_tie_by_network() {
        let first = |networks: [Network; 2]| {
            let rows = networks.map(|network| {
                let mut row = unified_item("0xa", "0");
                row.network = network;
                row
            });
            let signals = rows
                .iter()
                .map(|r| {
                    (
                        (r.network.db_name().to_string(), "0xa".into(), "0".into()),
                        SaleSignal {
                            sales: 1,
                            volume: 1,
                        },
                    )
                })
                .collect();
            rank_trending(Vec::from(rows), &signals, 1)[0].item.network
        };
        assert_eq!(
            first([Network::Ethereum, Network::Matic]),
            Network::Ethereum
        );
        assert_eq!(
            first([Network::Matic, Network::Ethereum]),
            Network::Ethereum
        );
    }

    /// The rows of the `available` keys, as a hydration of one snapshot
    /// answers them; it fails a test that asks for a key twice.
    struct Masked<'a> {
        available: &'a HashSet<trending_sales::ItemKey>,
        seen: HashSet<trending_sales::ItemKey>,
        calls: usize,
    }

    impl super::recommendations::HydrateKeys for Masked<'_> {
        type Error = ();

        async fn hydrate(
            &mut self,
            keys: Vec<trending_sales::ItemKey>,
        ) -> Result<Vec<UnifiedItem>, ()> {
            self.calls += 1;
            let mut rows = Vec::new();
            for key in keys {
                assert!(self.seen.insert(key.clone()), "{key:?} hydrated twice");
                if self.available.contains(&key) {
                    let (network, contract, item) = &key;
                    let mut row = unified_item(contract, item);
                    row.network = Network::parse(network).unwrap();
                    rows.push(row);
                }
            }
            Ok(rows)
        }
    }

    /// Hydrating the trending keys in rounds (`TrendingRounds`) ranks what
    /// hydrating every key ranks:
    /// - over generated signals tied on sales and on volume, on both
    ///   networks, some at one contract and item ID on each;
    /// - with nothing, everything, every other key, or the top of both
    ///   orders sold out, or a random third available;
    /// - for pages of 1, 12 and 50.
    ///
    /// No key is hydrated twice, a page whose top is available takes one
    /// round, and the rounds stay within `2 + log2(n / (2 × first) + 1)`.
    #[tokio::test]
    async fn ranked_hydration_ranks_what_every_key_ranks() {
        let mut seed: u64 = 0x5eed;
        let mut next = move |m: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % m
        };
        for n in [0, 1, 7, 60, 463] {
            let mut signals: HashMap<trending_sales::ItemKey, SaleSignal> = HashMap::new();
            while signals.len() < n {
                let network = if next(2) == 0 { "matic" } else { "ethereum" };
                let key = (
                    network.to_string(),
                    format!("0x{:040x}", next(n as u64 / 3 + 1)),
                    next(4).to_string(),
                );
                let signal = SaleSignal {
                    sales: 1 + next(4) as i64,
                    volume: u128::from(next(3)) * 1_000_000_000_000_000_000,
                };
                signals.insert(key, signal);
            }
            let mut ordered: Vec<&trending_sales::ItemKey> = signals.keys().collect();
            ordered.sort_by(|a, b| {
                let (sa, sb) = (&signals[*a], &signals[*b]);
                sb.sales.cmp(&sa.sales).then(a.cmp(b))
            });
            let mut by_volume = ordered.clone();
            by_volume.sort_by(|a, b| {
                let (sa, sb) = (&signals[*a], &signals[*b]);
                sb.volume.cmp(&sa.volume).then(a.cmp(b))
            });
            let top: HashSet<&trending_sales::ItemKey> = ordered
                .iter()
                .take(30)
                .chain(by_volume.iter().take(30))
                .copied()
                .collect();
            let masks: Vec<(&str, HashSet<trending_sales::ItemKey>)> = vec![
                ("none", HashSet::new()),
                ("all", signals.keys().cloned().collect()),
                (
                    "every other",
                    ordered.iter().step_by(2).map(|k| (*k).clone()).collect(),
                ),
                (
                    "top sold out",
                    signals
                        .keys()
                        .filter(|k| !top.contains(k))
                        .cloned()
                        .collect(),
                ),
                (
                    "a third",
                    signals.keys().filter(|_| next(3) == 0).cloned().collect(),
                ),
            ];
            let row = |(network, contract, item): &trending_sales::ItemKey| {
                let mut row = unified_item(contract, item);
                row.network = Network::parse(network).unwrap();
                row
            };
            for (mask, available) in &masks {
                let every_key: Vec<UnifiedItem> = available.iter().map(row).collect();
                for first in [1, 12, 50] {
                    let what = format!("{n} keys, {mask} available, first {first}");
                    let ids = |r: Vec<TrendingItem>| {
                        r.into_iter()
                            .map(|t| {
                                (
                                    t.item.network,
                                    t.item.contract_address,
                                    t.item.item_id,
                                    t.trending_sales,
                                )
                            })
                            .collect::<Vec<_>>()
                    };
                    let expected = ids(rank_trending(every_key.clone(), &signals, first));
                    let mut fake = Masked {
                        available,
                        seen: HashSet::new(),
                        calls: 0,
                    };
                    let rows = super::recommendations::hydrate_trending(&signals, first, &mut fake)
                        .await
                        .unwrap();
                    assert_eq!(
                        ids(rank_trending(rows, &signals, first)),
                        expected,
                        "{what}"
                    );
                    let calls = fake.calls;
                    if n > 0 {
                        let bound = 2.0 + (n as f64 / (2.0 * first as f64) + 1.0).log2().ceil();
                        assert!(calls as f64 <= bound, "{what}: {calls} rounds");
                    }
                    if *mask == "all" && n >= 2 * first as usize {
                        assert_eq!(calls, 1, "{what}");
                    }
                }
            }
        }
    }

    /// The suggested rail's trending fill takes an item by its network,
    /// contract and item ID: a trending item on the other network at a
    /// personal row's contract and item ID fills, the same item doesn't.
    #[test]
    fn the_trending_fill_keeps_the_other_networks_item() {
        let mut ethereum = unified_item("0xa", "1");
        ethereum.network = Network::Ethereum;
        let row = |item: UnifiedItem| SuggestedItem {
            item,
            reason: SuggestionReason {
                kind: "similar",
                item_id: None,
                creator: None,
            },
            score: 1.0,
        };
        let mut data = vec![row(unified_item("0xa", "1"))];
        let trending = [unified_item("0xa", "1"), ethereum]
            .into_iter()
            .map(|item| TrendingItem {
                item,
                trending_sales: 1,
            })
            .collect();
        fill_with_trending(&mut data, trending, 5);
        let networks: Vec<Network> = data.iter().map(|d| d.item.network).collect();
        assert_eq!(networks, [Network::Matic, Network::Ethereum]);
    }

    #[test]
    fn trending_takes_the_sales_cut_then_volume() {
        let mk = unified_item;
        let on = |network: &str, c: &str, i: &str, n: usize, price: &str| {
            (0..n)
                .map(|_| crate::market::trending_sales::SignalSale {
                    network: network.into(),
                    contract_address: c.into(),
                    item_id: i.into(),
                    price: price.into(),
                    creator: None,
                })
                .collect::<Vec<_>>()
        };
        let sales = |c: &str, i: &str, n: usize, price: &str| on("matic", c, i, n, price);
        let mut all = sales("0xa", "1", 5, "1");
        all.extend(sales("0xb", "2", 3, "1"));
        all.extend(sales("0xc", "3", 1, "1000"));
        all.extend(sales("0xd", "4", 2, "1"));
        // Ethereum's item at a Polygon row's contract and item ID.
        all.extend(on("ethereum", "0xe", "5", 9, "1"));
        let signals = aggregate_sales(&all);
        assert_eq!(
            signals[&("matic".into(), "0xc".into(), "3".into())],
            SaleSignal {
                sales: 1,
                volume: 1000
            }
        );
        let unsold = rank_trending(vec![mk("0xe", "5"), mk("0xa", "1")], &signals, 5);
        assert_eq!(
            unsold
                .iter()
                .map(|t| t.item.contract_address.as_str())
                .collect::<Vec<_>>(),
            ["0xa"],
            "the Polygon row has no sales of its own"
        );
        let ranked = rank_trending(
            vec![
                mk("0xd", "4"),
                mk("0xc", "3"),
                mk("0xb", "2"),
                mk("0xa", "1"),
            ],
            &signals,
            3,
        );
        let ids: Vec<(String, i64)> = ranked
            .iter()
            .map(|t| (t.item.contract_address.clone(), t.trending_sales))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("0xa".to_string(), 5),
                ("0xb".to_string(), 3),
                ("0xc".to_string(), 1)
            ],
            "two by sales, one by volume"
        );
        let body = serde_json::to_value(&ranked[0]).unwrap();
        assert!(
            body.get("trendingSales").is_some()
                && body.get("compareAtCredits").is_some()
                && body["emoteLoop"].is_null(),
            "flattened: {body}"
        );
    }
}
