//! `GET /v1/items`, `GET /v3/catalog/items` and `GET /v1/trendings` over the
//! `items` mirror. The item row is `shop.items` (the old
//! `squid_marketplace.item` + metadata joins folded), read only where the
//! catalogue serves it ([`ServedItems`]); the one open v3 item order an item
//! carries (`tradeId`, `tradeExpiresAt`, the trade price) is the newest open
//! `public_item_order` of `shop.trades` for that item, as the old
//! `LATERAL ... ORDER BY id::text DESC LIMIT 1` picked it, and on
//! `/v3/catalog/items` the cheapest at its credit price, as the catalogue
//! prices an item by its cheapest open item order.
//! `/v3/catalog/items` prices in credits with the MANA/USD spot the economy
//! poller archives (`economy.price_snapshots`); without a spot younger than
//! `price::store::SNAPSHOT_MAX_AGE` it answers the price envelope, never a
//! price from a constant.
//! `/v1/trendings` ranks the last week's sales (`trending_sales`, at most
//! 1,000 per network: the published sales history on the same snapshot
//! where the node serves the mainnet sales index, else the collections
//! subgraphs' `sales`) and hydrates the winners through the items query.

use crate::types::{ASSET_TYPE_USD_PEGGED_MANA, ManaUsdRate};
use std::collections::HashMap;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use chrono::{NaiveTime, Utc};
use serde::Serialize;
use serde_json::json;
use sqlx::Row;

use super::catalog::{
    Builder, FRAGMENT_SMART_WEARABLE_V1, FRAGMENT_WEARABLE_V1, FRAGMENT_WEARABLE_V2,
    WEARABLE_ITEM_TYPES, escape_like, expand_urn_network_forms, push_item_id_filter,
    push_item_ids_filter, unified_trades_cte, v3_minter_expr,
};
use super::catalogue::{self, Access, CatalogueRead, Purpose};
use super::chain_walk::ChainNet;
use super::mirrors::Mirror;
use super::nft_index::Catalogue;
use super::readers::{self, Ttl, cached, int_of};
use super::shop::{MAX_USD_WEI, SHOP_SORT_VALUES, ShopSortBy};
use super::wire::{
    ApiError, ChainId, DataTotal, NETWORK_VALUES, NFT_CATEGORY_VALUES, Network, NftCategory,
    Params, body_shapes_for_genders, clamp_first, clamp_skip, emote_play_mode_clause, fix_urn,
};
use super::{MarketplaceState, SharedState};

pub const DEFAULT_LIMIT: i64 = 100;
/// The open item order `/v1/items` and the reads over it carry: the newest,
/// as the old lateral picked it.
const NEWEST_OFFER_ORDER: &str = "u.id::text DESC";
pub const USD_WEI_PER_CREDIT: u128 = 100_000_000_000_000_000;
const USD_WEI_PER_CREDIT_SQL: &str = "100000000000000000::numeric";

pub fn item_types_for(category: NftCategory) -> Vec<&'static str> {
    match category {
        NftCategory::Wearable => WEARABLE_ITEM_TYPES.to_vec(),
        NftCategory::Emote => vec!["emote_v1"],
        _ => vec![],
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemSortBy {
    Newest,
    RecentlyReviewed,
    RecentlySold,
    Name,
    Cheapest,
    RecentlyListed,
    /// The default of a search, meaningless without one (every row ties).
    Relevance,
}

impl ItemSortBy {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "newest" => Self::Newest,
            "recently_reviewed" => Self::RecentlyReviewed,
            "recently_sold" => Self::RecentlySold,
            "name" => Self::Name,
            "cheapest" => Self::Cheapest,
            "recently_listed" => Self::RecentlyListed,
            "relevance" => Self::Relevance,
            _ => return None,
        })
    }
}

/// The normalized words of a string, as the relevance tiers compare them:
/// lowercased, split on anything that is not a letter or digit.
fn search_words(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The relevance rank of the row whose name is `name_expr` for `search`,
/// lower first: 0 a name that IS the query (its words in any order), 1 a
/// name that starts with it as whole words, 2 every query word a whole word
/// of the name, 3 every one inside it, 4 the rest of the search's matches
/// (through the collection's name). "Hat", then "Hat Pirate", "Pirate Hat",
/// "Hatch". `None` for a search with no words.
pub fn search_relevance_rank(b: &mut Builder, name_expr: &str, search: &str) -> Option<String> {
    let words = search_words(search);
    if words.is_empty() {
        return None;
    }
    let phrase = format!("trim(regexp_replace(lower({name_expr}), '[^[:alnum:]]+', ' ', 'g'))");
    let mut sorted = words.clone();
    sorted.sort();
    let sorted_p = b.bind_string(sorted.join(" "));
    let prefix_p = b.bind_string(format!("{} %", escape_like(&words.join(" "))));
    let mut whole = Vec::new();
    let mut inside = Vec::new();
    for word in &words {
        let whole_p = b.bind_string(format!("% {} %", escape_like(word)));
        whole.push(format!("(' ' || {phrase} || ' ') LIKE {whole_p}"));
        let inside_p = b.bind_string(format!("%{}%", escape_like(word)));
        inside.push(format!("{phrase} LIKE {inside_p}"));
    }
    Some(format!(
        "CASE WHEN (SELECT string_agg(w, ' ' ORDER BY w) FROM regexp_split_to_table(lower({name_expr}), '[^[:alnum:]]+') AS w WHERE w <> '') = {sorted_p} THEN 0 \
              WHEN {phrase} LIKE {prefix_p} THEN 1 WHEN {whole} THEN 2 WHEN {inside} THEN 3 ELSE 4 END",
        whole = whole.join(" AND "),
        inside = inside.join(" AND "),
    ))
}

/// Whether a feed ranks by relevance: an explicit `relevance`, or no sort
/// on a search; `relevance` without a search falls back to the default.
pub fn ranks_by_relevance(explicit: Option<bool>, search: Option<&str>) -> bool {
    let searching = search.is_some_and(|s| !s.trim().is_empty());
    searching && explicit.unwrap_or(true)
}

#[derive(Debug, Clone)]
pub struct ItemFilters {
    pub first: Option<i64>,
    pub skip: Option<i64>,
    pub category: Option<NftCategory>,
    pub creator: Vec<String>,
    pub is_sold_out: bool,
    pub is_on_sale: Option<bool>,
    pub search: Option<String>,
    pub is_wearable_head: bool,
    pub is_wearable_accessory: bool,
    pub is_wearable_smart: bool,
    pub wearable_category: Option<String>,
    pub rarities: Vec<String>,
    pub wearable_genders: Vec<String>,
    pub emote_category: Option<String>,
    pub emote_genders: Vec<String>,
    pub emote_play_mode: Vec<String>,
    pub emote_has_geometry: bool,
    pub emote_has_sound: bool,
    pub emote_outcome_type: Option<String>,
    pub contract_addresses: Vec<String>,
    pub item_id: Option<String>,
    pub network: Option<Network>,
    pub max_price: Option<String>,
    pub min_price: Option<String>,
    pub urns: Vec<String>,
    pub ids: Vec<String>,
    pub sort_by: Option<ItemSortBy>,
    pub include_social_emotes: bool,
    /// Exactly these items (network, contract, item ID), whatever else the
    /// filters say: a page's rows read again ([`sold_out_rows_read_live`]).
    pub(crate) keys: Vec<super::trending_sales::ItemKey>,
}

impl Default for ItemFilters {
    fn default() -> Self {
        Self {
            first: None,
            skip: None,
            category: None,
            creator: Vec::new(),
            is_sold_out: false,
            is_on_sale: None,
            search: None,
            is_wearable_head: false,
            is_wearable_accessory: false,
            is_wearable_smart: false,
            wearable_category: None,
            rarities: Vec::new(),
            wearable_genders: Vec::new(),
            emote_category: None,
            emote_genders: Vec::new(),
            emote_play_mode: Vec::new(),
            emote_has_geometry: false,
            emote_has_sound: false,
            emote_outcome_type: None,
            contract_addresses: Vec::new(),
            item_id: None,
            network: None,
            max_price: None,
            min_price: None,
            urns: Vec::new(),
            ids: Vec::new(),
            sort_by: None,
            include_social_emotes: true,
            keys: Vec::new(),
        }
    }
}

/// The `shop.items` rows a read may answer with, as the catalogue binds them
/// ([`catalogue::membership_sql`]): of a network the read admitted item
/// metadata for, on the chain this node serves there, and on a testnet with
/// the row's proof (`testnet_verified`). A row another chain's source left
/// behind, or one not yet proven, is in no page and no total.
#[derive(Clone, Debug)]
pub struct ServedItems {
    catalogue: Catalogue,
    nets: Vec<ChainNet>,
}

impl ServedItems {
    /// The rows `read` admitted, for this node's catalogue.
    pub(crate) fn of(state: &MarketplaceState, read: &CatalogueRead) -> Self {
        Self {
            catalogue: state.settings.catalogue(),
            nets: ChainNet::ALL
                .into_iter()
                .filter(|&net| read.covers_items(net))
                .collect(),
        }
    }

    /// Every mainnet row, for the statement tests.
    #[cfg(test)]
    pub(crate) fn mainnets() -> Self {
        Self {
            catalogue: Catalogue::Mainnet,
            nets: ChainNet::ALL.to_vec(),
        }
    }

    /// Every proven testnet row, for the statement tests.
    #[cfg(test)]
    pub(crate) fn testnets() -> Self {
        Self {
            catalogue: Catalogue::Testnet,
            nets: ChainNet::ALL.to_vec(),
        }
    }

    /// The predicate over `alias`; `FALSE` when the read admitted no network.
    fn sql(&self, alias: &str) -> String {
        let members: Vec<String> = self
            .nets
            .iter()
            .map(|&net| catalogue::membership_sql(alias, net, self.catalogue.chain_id(net)))
            .collect();
        if members.is_empty() {
            "FALSE".to_string()
        } else {
            format!("({})", members.join(" OR "))
        }
    }
}

/// ethers `parseEther`: a decimal MANA amount as wei, at most 18 fraction digits.
pub fn parse_ether(value: &str) -> Option<String> {
    const DECIMALS: usize = 18;
    let (neg, body) = match value.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, value),
    };
    let mut parts = body.splitn(2, '.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next().unwrap_or("");
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
        || frac_part.len() > DECIMALS
    {
        return None;
    }
    let mut digits = String::with_capacity(int_part.len() + DECIMALS);
    digits.push_str(int_part);
    digits.push_str(frac_part);
    for _ in 0..(DECIMALS - frac_part.len()) {
        digits.push('0');
    }
    let trimmed = digits.trim_start_matches('0');
    let out = if trimmed.is_empty() { "0" } else { trimmed };
    if neg && out != "0" {
        Some(format!("-{out}"))
    } else {
        Some(out.to_string())
    }
}

/// A `minPrice`/`maxPrice` filter in MANA, as wei ([`parse_ether`]): absent
/// when missing or blank, a 400 naming the parameter where ethers would
/// throw. The legacy marketplace API read every MANA price filter this way
/// (`parsePrice`): items, catalog, nfts and stats; sales and prices take wei.
pub(crate) fn parse_price_param(p: &Params, key: &str) -> Result<Option<String>, ApiError> {
    match p.get_string(key, None) {
        // Past 78 digits of wei the amount is beyond uint256: a 400 here, not
        // a failed read further down (the subgraph's `searchOrderPrice_gte`).
        Some(raw) if !raw.trim().is_empty() => parse_ether(&raw)
            .filter(|wei| wei.trim_start_matches('-').len() <= 78)
            .map(Some)
            .ok_or_else(|| ApiError::bad_request(format!("Invalid {key} value: {raw}"))),
        _ => Ok(None),
    }
}

fn parse_optional_bool(p: &Params, key: &str) -> Option<bool> {
    if p.get_boolean(key) {
        p.get_string(key, None).map(|s| s == "true")
    } else {
        None
    }
}

pub fn parse_filters(pairs: &[(String, String)]) -> Result<ItemFilters, ApiError> {
    let p = Params::new(pairs);
    Ok(ItemFilters {
        first: p.get_integer("first"),
        skip: p.get_integer("skip"),
        category: p
            .get_value("category", NFT_CATEGORY_VALUES, None)
            .and_then(|s| NftCategory::parse(&s)),
        creator: p.get_list("creator", &[]),
        is_sold_out: p.get_boolean("isSoldOut"),
        is_on_sale: parse_optional_bool(&p, "isOnSale"),
        search: p.get_string("search", None),
        is_wearable_head: p.get_boolean("isWearableHead"),
        is_wearable_accessory: p.get_boolean("isWearableAccessory"),
        is_wearable_smart: p.get_boolean("isWearableSmart"),
        wearable_category: p.get_string("wearableCategory", None),
        rarities: p.get_list("rarity", &[]),
        wearable_genders: p.get_list("wearableGender", &[]),
        emote_category: p.get_string("emoteCategory", None),
        emote_genders: p.get_list("emoteGender", &[]),
        emote_play_mode: p.get_list("emotePlayMode", &[]),
        emote_has_geometry: p.get_boolean("emoteHasGeometry"),
        emote_has_sound: p.get_boolean("emoteHasSound"),
        emote_outcome_type: p.get_string("emoteOutcomeType", None),
        contract_addresses: p.get_address_list("contractAddress", false),
        item_id: p.get_string("itemId", None),
        network: p
            .get_value("network", NETWORK_VALUES, None)
            .and_then(|s| Network::parse(&s)),
        max_price: parse_price_param(&p, "maxPrice")?,
        min_price: parse_price_param(&p, "minPrice")?,
        urns: p.get_list("urn", &[]),
        ids: p.get_list("id", &[]),
        sort_by: p
            .get_string("sortBy", None)
            .and_then(|s| ItemSortBy::parse(&s)),
        include_social_emotes: p.get_string("includeSocialEmotes", None).as_deref()
            != Some("false"),
        keys: Vec::new(),
    })
}

/// `/v3/catalog/items` only: the shop's sort and the credit range.
#[derive(Debug, Clone, Default)]
pub struct CatalogItemsParams {
    pub sort_by: Option<ShopSortBy>,
    pub min_price_credits: Option<f64>,
    pub max_price_credits: Option<f64>,
}

pub fn parse_catalog_items_params(pairs: &[(String, String)]) -> CatalogItemsParams {
    let p = Params::new(pairs);
    CatalogItemsParams {
        sort_by: p
            .get_value("sortBy", SHOP_SORT_VALUES, None)
            .as_deref()
            .and_then(ShopSortBy::parse),
        min_price_credits: p
            .get_number("minPriceCredits", None)
            .filter(|n| n.is_finite()),
        max_price_credits: p
            .get_number("maxPriceCredits", None)
            .filter(|n| n.is_finite()),
    }
}

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct WearableData {
    #[serde(rename = "bodyShapes")]
    pub body_shapes: Vec<String>,
    pub category: String,
    pub description: String,
    pub rarity: String,
    #[serde(rename = "isSmart")]
    pub is_smart: bool,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
pub struct EmoteData {
    #[serde(rename = "bodyShapes")]
    pub body_shapes: Vec<String>,
    pub category: String,
    pub description: String,
    pub rarity: String,
    #[serde(rename = "loop")]
    pub r#loop: bool,
    #[serde(rename = "hasSound")]
    pub has_sound: bool,
    #[serde(rename = "hasGeometry")]
    pub has_geometry: bool,
    #[serde(rename = "outcomeType")]
    pub outcome_type: Option<String>,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(untagged)]
pub enum ItemData {
    Wearable { wearable: WearableData },
    Emote { emote: EmoteData },
}

#[derive(Debug, Serialize, Clone, Default, PartialEq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct PicksCount {
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub count: i64,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub thumbnail: String,
    pub url: String,
    pub category: NftCategory,
    #[serde(rename = "contractAddress")]
    pub contract_address: String,
    #[serde(rename = "itemId")]
    pub item_id: String,
    pub rarity: String,
    pub price: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    #[serde(rename = "isOnSale")]
    pub is_on_sale: bool,
    pub creator: String,
    pub beneficiary: Option<String>,
    #[serde(rename = "createdAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
    #[serde(rename = "reviewedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub reviewed_at: i64,
    #[serde(rename = "soldAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub sold_at: i64,
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub data: ItemData,
    pub network: Network,
    #[serde(rename = "chainId")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    pub urn: String,
    #[serde(rename = "firstListedAt", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "number", optional))]
    pub first_listed_at: Option<i64>,
    pub picks: PicksCount,
    pub utility: Option<String>,
    #[serde(rename = "tradeId")]
    pub trade_id: Option<String>,
    #[serde(rename = "tradeExpiresAt", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "number", optional))]
    pub trade_expires_at: Option<i64>,
    #[serde(rename = "tradeContractAddress")]
    pub trade_contract_address: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct CreditCatalogItem {
    #[serde(flatten)]
    #[cfg_attr(feature = "ts", ts(flatten))]
    pub item: Item,
    #[serde(rename = "priceCredits")]
    #[cfg_attr(feature = "ts", ts(rename = "priceCredits", type = "number"))]
    pub price_credits: i64,
}

pub fn is_address_zero(addr: &str) -> bool {
    addr.is_empty() || addr.eq_ignore_ascii_case("0x0000000000000000000000000000000000000000")
}

/// The credit price, a bare expression the WHERE and ORDER BY reuse so the
/// filter and the displayed price cannot disagree: a USD-pegged trade
/// bypasses the rate, a MANA one and the store price go through it.
///
/// A USD value above [`MAX_USD_WEI`] prices in no credits (0, as an item not
/// sold in credits), the ceiling the listings feed already drops rows over: a
/// price no bigint credit amount can hold (Amoy carries an item at 2^256-1 wei)
/// otherwise fails the cast, and with it every page that holds the row.
fn price_credits_expr(rate_p: &str) -> String {
    let usd_wei = format!(
        "CASE WHEN items.available > 0 AND ut.id IS NOT NULL AND {v3} THEN \
            CASE WHEN ut.received_asset_type = {usd} THEN ut.amount_received \
                 ELSE ut.amount_received * {rate_p}::numeric END \
         WHEN items.available > 0 AND items.search_is_store_minter = true THEN items.price * {rate_p}::numeric END",
        v3 = v3_minter_expr(),
        usd = ASSET_TYPE_USD_PEGGED_MANA,
    );
    format!(
        "CASE WHEN ({usd_wei}) <= {MAX_USD_WEI}::numeric THEN CEIL(({usd_wei}) / {credit}) ELSE 0 END",
        credit = USD_WEI_PER_CREDIT_SQL
    )
}

/// Item IDs on the wire concatenate the stored contract, a dash and the
/// numeric column's canonical text. A dash may belong to the contract or
/// to a signed numeric value. Only those two final separators can match.
fn requested_items_cte(b: &mut Builder, ids: &[String], served: &ServedItems) -> String {
    let mut contracts = Vec::new();
    let mut numbers = Vec::new();
    for id in ids {
        for (split, _) in id.rmatch_indices('-').take(2) {
            let number = &id[split + 1..];
            let digits = number.strip_prefix('-').unwrap_or(number);
            if number == "NaN"
                || number == "0"
                || (!digits.starts_with('0')
                    && (1..=78).contains(&digits.len())
                    && digits.bytes().all(|c| c.is_ascii_digit()))
            {
                contracts.push(id[..split].to_owned());
                numbers.push(number.to_owned());
            }
        }
    }
    let contracts = b.bind_strings(&contracts);
    let numbers = b.bind_strings(&numbers);
    let networks = b.bind_strings(
        &served
            .nets
            .iter()
            .map(|n| n.db_name().to_owned())
            .collect::<Vec<_>>(),
    );
    format!(
        "requested_items AS MATERIALIZED (
        SELECT DISTINCT n.network, k.contract_address, k.number::numeric AS item_id
        FROM unnest({contracts}::text[], {numbers}::text[]) k(contract_address, number)
        CROSS JOIN unnest({networks}::text[]) n(network))"
    )
}

/// Primary orders must carry an item leg for the creator check. Find those
/// legs by the page item's key, then apply the live listing predicates.
fn keyed_item_offers(now: &str, since: &str) -> String {
    let offers = super::catalog::unified_trades_live_sql(
        super::catalog::TradeTime::Live { now, since },
        None,
        Some(super::shop::ShopListingType::Primary),
        "matching_assets k CROSS JOIN shop.trades t",
        "sent.id = k.asset_id",
        None,
    );
    format!(
        "WITH matching_assets AS MATERIALIZED (
        SELECT a.asset_id FROM shop.trade_assets_item a
        WHERE a.contract_address = items.contract_address AND a.item_id = items.item_id::text
          AND a.item_id ~ '^(0|[1-9][0-9]{{0,77}})$')
        SELECT * FROM ({offers}) u"
    )
}

/// The credit feed's order of an item's open item orders `u`: the cheapest
/// by the value its credit price comes from (`price_credits_expr`), then the
/// newest, then the trade, so that only identical rows tie. Equal-price
/// payments of one trade can name different beneficiaries.
fn catalog_offer_order(rate_p: &str) -> String {
    format!(
        "CASE WHEN u.received_asset_type = {usd} THEN u.amount_received \
              ELSE u.amount_received * {rate_p}::numeric END ASC, u.created_at DESC, u.id::text DESC, u.received_asset_type ASC, \
              u.amount_received ASC, u.beneficiary COLLATE \"C\" ASC NULLS LAST",
        usd = ASSET_TYPE_USD_PEGGED_MANA,
    )
}

/// The columns of an item's open item order `ut` that the items statements
/// read, its key first, each with the type `unified_trades` gives it.
const ITEM_TRADE_COLUMNS: [(&str, &str); 10] = [
    ("network", "text"),
    ("contract_address_sent", "text"),
    ("item_id", "numeric"),
    ("id", "uuid"),
    ("received_asset_type", "int4"),
    ("amount_received", "numeric"),
    ("created_at", "timestamp"),
    ("beneficiary", "text"),
    ("expires_at", "timestamp"),
    ("trade_contract", "text"),
];

/// `item_trades` joined as `ut` on the item's key, as the lateral matches it.
const ITEM_TRADES_JOIN: &str = "LEFT JOIN item_trades ut ON ut.contract_address_sent = items.contract_address \
     AND ut.item_id = items.item_id AND lower(ut.network) = items.network";

/// Every item's winning open item order, read once per request
/// ([`read_item_winners`]): the columns of [`ITEM_TRADE_COLUMNS`] as text,
/// one entry per item key.
#[derive(Debug)]
pub(crate) struct ItemWinners([Vec<Option<String>>; ITEM_TRADE_COLUMNS.len()]);

impl ItemWinners {
    /// `item_trades`: the winners bound as arrays and cast back to their
    /// types. A bound array is estimated by its length, so the planner
    /// hashes it; a CTE over the trades is estimated at one row and would be
    /// rescanned for each item.
    fn cte_sql(&self, b: &mut Builder) -> String {
        let arrays = self
            .0
            .iter()
            .zip(ITEM_TRADE_COLUMNS)
            .map(|(values, (_, ty))| format!("{}::{ty}[]", b.bind_opt_strings(values)))
            .collect::<Vec<_>>()
            .join(", ");
        let names = ITEM_TRADE_COLUMNS.map(|(name, _)| name).join(", ");
        format!("item_trades AS (SELECT * FROM unnest({arrays}) AS winners({names}))")
    }

    /// Whether a winner matches the row of `key` (`shop.items`' network,
    /// contract and item ID) as [`ITEM_TRADES_JOIN`] matches it: the
    /// winner's network lowercased, its contract and item ID as they are.
    fn has(&self, (network, contract, item): &super::trending_sales::ItemKey) -> bool {
        let [networks, contracts, items, ..] = &self.0;
        networks
            .iter()
            .zip(contracts)
            .zip(items)
            .any(|((n, c), i)| {
                n.as_deref().map(str::to_lowercase).as_deref() == Some(network.as_str())
                    && c.as_deref() == Some(contract.as_str())
                    && i.as_deref() == Some(item.as_str())
            })
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0[0].len()
    }

    /// Each winner's columns as text, in [`ITEM_TRADE_COLUMNS`]' order.
    #[cfg(test)]
    pub(crate) fn rows(&self) -> Vec<Vec<Option<String>>> {
        (0..self.len())
            .map(|i| self.0.iter().map(|column| column[i].clone()).collect())
            .collect()
    }
}

/// [`build_item_winners_offers_query`]'s statement, for the tests' plans.
#[cfg(test)]
pub(crate) fn item_winners_offers_query_for_tests(
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    live: &[super::trending_sales::ItemKey],
) -> (String, sqlx::postgres::PgArguments) {
    build_item_winners_offers_query(rate, now, since, live)
}

/// [`build_item_winners_offers_query`]'s winners on `conn`, for the tests.
#[cfg(test)]
pub(crate) async fn read_item_winners_offers(
    conn: &mut sqlx::PgConnection,
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    live: &[super::trending_sales::ItemKey],
) -> Result<ItemWinners, sqlx::Error> {
    let (sql, args) = build_item_winners_offers_query(rate, now, since, live);
    winners_of(conn, sql, args).await
}

/// The winners' statement: for every item key, the open item order that the
/// per-item lateral of [`build_items_query`] picks, at the same clock, trades
/// floor and rate. `unified_trades`' `Primary` scope holds exactly the full
/// composition's item orders, and `DISTINCT ON` keeps each key's first row in
/// the lateral's order. Nothing about the item is read, so a sold-out,
/// unapproved or unserved item keeps its winner as the lateral finds it.
fn build_item_winners_query(
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    keys: Option<&[super::trending_sales::ItemKey]>,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let now_p = b.bind_time(now);
    let since_p = b.bind_opt_time(since);
    let rate_p = b.bind_string(rate.to_owned());
    let trades = match keys {
        None => super::catalog::unified_trades_cte_for_listing(
            &now_p,
            &since_p,
            None,
            Some(super::shop::ShopListingType::Primary),
            None,
        ),
        Some(keys) => {
            let bound = bind_keys(&mut b, keys);
            winners_trades_for_keys(&mut b, &now_p, &since_p, keys, &bound)
        }
    };
    let columns = ITEM_TRADE_COLUMNS
        .map(|(name, _)| format!("u.{name}::text"))
        .join(", ");
    b.push(&format!(
        "WITH {trades} SELECT DISTINCT ON (lower(u.network), u.contract_address_sent, u.item_id) {columns} \
         FROM unified_trades u WHERE u.type = 'public_item_order' \
         ORDER BY lower(u.network), u.contract_address_sent, u.item_id, {order}",
        order = catalog_offer_order(&rate_p),
    ));
    (b.sql, b.args)
}

/// `unified_trades` of [`build_item_winners_query`] restricted to `keys`:
/// the same composition, its item orders and listing legs those of the
/// keys' items (`catalog::unified_trades_cte_for_items`).
fn winners_trades_for_keys(
    b: &mut Builder,
    now_p: &str,
    since_p: &str,
    keys: &[super::trending_sales::ItemKey],
    bound: &BoundKeys,
) -> String {
    let mut owned: Vec<String> = keys.iter().map(|k| k.1.clone()).collect();
    owned.sort();
    owned.dedup();
    let contracts_p = b.bind_strings(&owned);
    super::catalog::unified_trades_cte_for_items(
        now_p,
        since_p,
        Some(&contracts_p),
        Some(super::catalog::ItemKeysSql {
            networks: &bound.networks,
            contracts: &bound.contracts,
            items: &bound.items,
        }),
        Some(super::shop::ShopListingType::Primary),
        None,
    )
}

/// Item keys bound as three `text[]`s, one per column: the placeholders.
struct BoundKeys {
    networks: String,
    contracts: String,
    items: String,
}

/// Binds `keys` once ([`BoundKeys`]), for every clause of a statement that
/// compares with them.
fn bind_keys(b: &mut Builder, keys: &[super::trending_sales::ItemKey]) -> BoundKeys {
    BoundKeys {
        networks: b.bind_strings(&keys.iter().map(|k| k.0.clone()).collect::<Vec<_>>()),
        contracts: b.bind_strings(&keys.iter().map(|k| k.1.clone()).collect::<Vec<_>>()),
        items: b.bind_strings(&keys.iter().map(|k| k.2.clone()).collect::<Vec<_>>()),
    }
}

impl BoundKeys {
    /// The `unnest` of the keys: (network, contract, item ID) rows to
    /// compare a key with.
    fn rows_sql(&self) -> String {
        format!(
            "SELECT k.network, k.contract_address, k.item_id::numeric \
             FROM unnest({}::text[], {}::text[], {}::text[]) AS k(network, contract_address, item_id)",
            self.networks, self.contracts, self.items
        )
    }
}

/// [`build_item_winners_query`]'s rows from the stored item offers
/// (`shop.item_offer`), for a read whose gate (`item_offer::gate`) served it
/// on this snapshot and named `live`, the keys it takes live: every other
/// key's stored item orders that serve the read
/// (`shop::stored_trade_served_sql`, the grouped read's clauses), and
/// `live`'s item orders read live by key, as the grouped read reads them;
/// then the same `DISTINCT ON` and order. A stored offer keeps its received
/// asset, so its `beneficiary` is that asset's. The store holds an item
/// order only while its item has `available > 0` (the decision's
/// `TRADE_ITEM_AVAILABLE`): a sold-out item has no winner here, which no
/// winners' read routed here decides membership or order by
/// ([`winners_from_offers`]).
fn build_item_winners_offers_query(
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    live: &[super::trending_sales::ItemKey],
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let now_p = b.bind_time(now);
    let since_p = b.bind_opt_time(since);
    let rate_p = b.bind_string(rate.to_owned());
    let columns = ITEM_TRADE_COLUMNS
        .map(|(name, _)| format!("u.{name}::text"))
        .join(", ");
    let cursor = super::shop::item_offer_cursor_cte_sql(&now_p);
    let stored = format!(
        "SELECT t.network, t.contract_address_sent, t.item_id, t.trade_id AS id, t.received_asset_type, \
                t.amount_received, t.created_at, ra.beneficiary, t.expires_at, t.trade_contract \
         FROM shop.item_offer t JOIN shop.trade_assets ra ON ra.id = t.received_asset_id \
         WHERE t.acquisition = 'trade' AND t.type = 'public_item_order' AND {served}",
        served = super::shop::stored_trade_served_sql(&now_p, &since_p),
    );
    // The live keys' item orders, as `build_item_winners_query` reads them
    // restricted to the keys; the offers' rows of those keys are left out.
    let (prefix, rows) = if live.is_empty() {
        (cursor, stored)
    } else {
        let bound = bind_keys(&mut b, live);
        let trades = winners_trades_for_keys(&mut b, &now_p, &since_p, live, &bound);
        let keys = bound.rows_sql();
        (
            format!("{cursor}, {trades}"),
            format!(
                "{stored} AND (t.network_key, t.contract_address, t.item_id) NOT IN ({keys}) \
                 UNION ALL \
                 SELECT u.network, u.contract_address_sent, u.item_id, u.id, u.received_asset_type, u.amount_received, \
                        u.created_at, u.beneficiary, u.expires_at, u.trade_contract \
                 FROM unified_trades u WHERE u.type = 'public_item_order' \
                   AND (lower(u.network), u.contract_address_sent, u.item_id) IN ({keys})"
            ),
        )
    };
    b.push(&format!(
        "WITH {prefix} SELECT DISTINCT ON (lower(u.network), u.contract_address_sent, u.item_id) {columns} \
         FROM ({rows}) u \
         ORDER BY lower(u.network), u.contract_address_sent, u.item_id, {order}",
        order = catalog_offer_order(&rate_p),
    ));
    (b.sql, b.args)
}

/// The winners of a read that takes them ([`reads_winners`]) on `conn`'s
/// snapshot, and whether they came from the stored item offers: from the
/// offers ([`build_item_winners_offers_query`]) when `ITEM_OFFER_READS`
/// serves and the gate (`item_offer::gate`) passes on this snapshot, else
/// live ([`build_item_winners_query`]). A read with a MANA price filter
/// (`minPrice`, `maxPrice`) is read live: those keep an item by its open
/// order with no `available > 0`, and the offers hold no sold-out item's
/// order. Every other consumer of the winners requires `available > 0`, so
/// the offers decide the same members and order. Counts the read's path
/// once it has answered, as the grouped reads do: a read that fails or is
/// cancelled is not counted.
async fn winners_from_offers(
    conn: &mut sqlx::PgConnection,
    f: &ItemFilters,
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
) -> Result<(ItemWinners, bool), sqlx::Error> {
    use super::item_offer::{self, WinnersPath};
    let live = if !item_offer::reads_served() {
        Some(WinnersPath::Off)
    } else if f.min_price.is_some() || f.max_price.is_some() {
        Some(WinnersPath::ManaPrice)
    } else {
        None
    };
    let (path, winners, stored) = match live {
        Some(path) => (
            path,
            read_item_winners(conn, rate, now, since).await?,
            false,
        ),
        None => match item_offer::gate(&mut *conn, now).await? {
            item_offer::Gate::Live(reason) => (
                WinnersPath::Live(reason),
                read_item_winners(conn, rate, now, since).await?,
                false,
            ),
            item_offer::Gate::Serve { live } => {
                let (sql, args) = build_item_winners_offers_query(rate, now, since, &live);
                let winners = crate::db::read_scope::named(
                    "items.stored_winners",
                    winners_of(conn, sql, args),
                )
                .await?;
                (WinnersPath::Offers, winners, true)
            }
        },
    };
    item_offer::count_winners_read(path);
    Ok((winners, stored))
}

/// The winners a winners' statement reads on `conn`, one array per column.
async fn winners_of(
    conn: &mut sqlx::PgConnection,
    sql: String,
    args: sqlx::postgres::PgArguments,
) -> Result<ItemWinners, sqlx::Error> {
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_all(conn)
        .await?;
    let mut columns: [Vec<Option<String>>; ITEM_TRADE_COLUMNS.len()] =
        std::array::from_fn(|_| Vec::with_capacity(rows.len()));
    for row in &rows {
        for (i, column) in columns.iter_mut().enumerate() {
            column.push(row.try_get(i)?);
        }
    }
    Ok(ItemWinners(columns))
}

/// Reads [`build_item_winners_query`] on `conn`, the read the page and its
/// total then run on.
pub(crate) async fn read_item_winners(
    conn: &mut sqlx::PgConnection,
    rate: &str,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
) -> Result<ItemWinners, sqlx::Error> {
    let (sql, args) = build_item_winners_query(rate, now, since, None);
    winners_of(conn, sql, args).await
}

/// Where an items statement takes each item's open item order from.
#[derive(Clone, Copy)]
pub(crate) enum ItemOffers<'a> {
    /// A lateral over the live `unified_trades` for each item it reaches.
    PerItem,
    /// The request's winners, joined on the item's key. Never for `ids=`,
    /// whose lateral already reads only the requested items.
    Winners(&'a ItemWinners),
}

/// How a statement that joins the winners is planned: without nested
/// loops, for the transaction (`SET LOCAL`) until [`fetch_items`] sets it
/// back. A page that walks an index to its LIMIT expects to stop early, so
/// the planner puts the winners on a Nested Loop's inner side, custom plan
/// or generic, and scans every winner again for each item it walks: under a
/// price range few items meet, every item times every winner (2.8 s on a
/// 12,000-item catalogue with 684 winners). Hashed, a walked item costs one
/// probe and each table is read once (44 ms).
const NESTED_LOOPS_OFF: &str = "SET LOCAL enable_nestloop = off";

/// Fetches an items statement on `conn`. One that joins the winners is
/// never prepared: their arrays are estimated by their length only in a
/// plan made for their values, and a cached generic plan takes them for 10
/// rows, so unnamed it is planned for its own arrays on every request. It
/// runs with [`NESTED_LOOPS_OFF`], and the transaction's own value is put
/// back after it, so the read's other statements plan as they would have,
/// whatever the caller set. `conn` must be in a transaction: outside one,
/// both settings last only for their own statement and the winners plan
/// with nested loops on.
async fn fetch_items(
    conn: &mut sqlx::PgConnection,
    (sql, args): (String, sqlx::postgres::PgArguments),
    offers: ItemOffers<'_>,
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    let winners = matches!(offers, ItemOffers::Winners(_));
    let before: Option<String> = if winners {
        let before = sqlx::query_scalar("SELECT current_setting('enable_nestloop')")
            .fetch_one(&mut *conn)
            .await?;
        sqlx::query(NESTED_LOOPS_OFF).execute(&mut *conn).await?;
        Some(before)
    } else {
        None
    };
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .persistent(!winners)
        .fetch_all(&mut *conn)
        .await?;
    if let Some(before) = before {
        sqlx::query("SELECT set_config('enable_nestloop', $1, true)")
            .bind(before)
            .execute(&mut *conn)
            .await?;
    }
    Ok(rows)
}

/// Whether an item's open item order decides which items pass `f`.
fn reads_trade(f: &ItemFilters, catalog: Option<&CatalogItemsParams>) -> bool {
    f.is_on_sale.is_some()
        || f.min_price.is_some()
        || f.max_price.is_some()
        || catalog.is_some_and(|c| c.min_price_credits.is_some() || c.max_price_credits.is_some())
}

/// Whether `/v3/catalog/items`' statement for `f` reads the open item
/// orders of more items than its page: where the order decides membership
/// (and the total), the price sorts, or the search relevance, which no index
/// gives. Each filtered item's order is then read before the LIMIT, and
/// [`ItemOffers::Winners`] reads them all once. The other pages stop at their
/// LIMIT on an index after one lateral per row, and keep it. So does a
/// key-fixed filter, which reaches at most [`key_fixed_rows`] items.
pub(crate) fn reads_winners(
    f: &ItemFilters,
    rate: Option<&str>,
    catalog: Option<&CatalogItemsParams>,
    count_only: bool,
) -> bool {
    let Some(catalog) = catalog.filter(|_| rate.is_some()) else {
        return false;
    };
    let decides_order = || {
        matches!(
            catalog.sort_by,
            Some(ShopSortBy::Cheapest | ShopSortBy::MostExpensive)
        ) || ranks_by_relevance(
            catalog.sort_by.map(|s| s == ShopSortBy::Relevance),
            f.search.as_deref(),
        )
    };
    f.ids.is_empty()
        && key_fixed_rows(f).is_none()
        && (reads_trade(f, Some(catalog)) || (!count_only && decides_order()))
}

/// The page query over the `served` items, one open item trade per item;
/// `rate` and `catalog` turn it into the `/v3/catalog/items` credit feed.
pub fn build_items_query(
    f: &ItemFilters,
    served: &ServedItems,
    rate: Option<&str>,
    catalog: Option<&CatalogItemsParams>,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    count_only: bool,
) -> (String, sqlx::postgres::PgArguments) {
    build_items_query_over(
        f,
        served,
        rate,
        catalog,
        now,
        since,
        count_only,
        ItemOffers::PerItem,
    )
}

/// [`build_items_query`] with each item's open item order from `offers`.
#[allow(
    clippy::too_many_arguments,
    reason = "build_items_query's arguments and where the offers come from"
)]
pub(crate) fn build_items_query_over(
    f: &ItemFilters,
    served: &ServedItems,
    rate: Option<&str>,
    catalog: Option<&CatalogItemsParams>,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    count_only: bool,
    offers: ItemOffers<'_>,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    b.push("WITH ");
    let keyed = catalog.is_some() && rate.is_some() && !f.ids.is_empty();
    // `reads_winners` never routes `ids=` to the winners: a call that does is
    // a bug the tests stop on. A release build still reads per item, since
    // the winners' statement would leave out the `ids=` filter, which only
    // the lateral's form applies to a keyed read.
    debug_assert!(
        !(keyed && matches!(offers, ItemOffers::Winners(_))),
        "a keyed read takes its items' orders per item"
    );
    let offers = if keyed { ItemOffers::PerItem } else { offers };
    // The lateral's rows: the requested items' live orders, or every open
    // trade's; none for the winners, which the statement carries.
    let (item_source, lateral_offers) = match offers {
        ItemOffers::Winners(winners) => {
            let cte = winners.cte_sql(&mut b);
            b.push(&cte);
            ("shop.items items", None)
        }
        ItemOffers::PerItem => {
            let now_p = b.bind_time(now);
            let since_p = b.bind_opt_time(since);
            if keyed {
                b.push(&super::catalog::trade_cursors_cte_sql(&now_p));
                b.push(", ");
                let keys = requested_items_cte(&mut b, &f.ids, served);
                b.push(&keys);
                (
                    "requested_items k JOIN shop.items items USING (network, contract_address, item_id)",
                    Some(keyed_item_offers(&now_p, &since_p)),
                )
            } else {
                b.push(&unified_trades_cte(&now_p, &since_p));
                (
                    "shop.items items",
                    Some("SELECT * FROM unified_trades u".to_owned()),
                )
            }
        }
    };
    let mut wheres: Vec<String> = vec![served.sql("items")];
    if catalog.is_some() {
        wheres.push("items.search_is_collection_approved = true".to_string());
    }
    if !f.keys.is_empty() {
        let keys = bind_keys(&mut b, &f.keys).rows_sql();
        wheres.push(format!(
            "(items.network, items.contract_address, items.item_id) IN ({keys})"
        ));
    }
    if let Some(c) = f.category {
        let types = item_types_for(c);
        if !types.is_empty() {
            let p = b.bind_strings(&types.into_iter().map(String::from).collect::<Vec<_>>());
            wheres.push(format!("items.item_type = ANY({p})"));
        }
    }
    if !f.creator.is_empty() {
        let p = b.bind_strings(
            &f.creator
                .iter()
                .map(|c| c.to_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("items.creator = ANY({p})"));
    }
    if !f.rarities.is_empty() {
        let p = b.bind_strings(&f.rarities);
        wheres.push(format!("items.rarity = ANY({p})"));
    }
    if f.is_sold_out {
        wheres.push("items.available = 0".to_string());
    }
    // `isOnSale=false` is the complement of `isOnSale=true` (marketplace-server's
    // items query), not a no-op: COALESCE keeps an item whose predicate is NULL.
    if let Some(on_sale) = f.is_on_sale {
        let predicate = format!(
            "(((ut.id IS NOT NULL AND {}) OR items.search_is_store_minter = true) AND items.available > 0)",
            v3_minter_expr()
        );
        wheres.push(if on_sale {
            predicate
        } else {
            format!("NOT COALESCE({predicate}, false)")
        });
    }
    if let Some(term) = f.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        for word in term.split_whitespace().take(8) {
            let p = b.bind_string(format!("%{}%", escape_like(word)));
            wheres.push(format!("(items.name ILIKE {p} OR c.name ILIKE {p})"));
        }
    }
    if f.is_wearable_head {
        wheres.push(format!(
            "items.category IN ({})",
            super::catalog::HEAD_CATEGORIES
                .iter()
                .map(|c| format!("'{c}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if f.is_wearable_accessory {
        wheres.push(format!(
            "items.category IN ({})",
            super::catalog::ACCESSORY_CATEGORIES
                .iter()
                .map(|c| format!("'{c}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if f.is_wearable_smart {
        wheres.push(format!("items.item_type = '{FRAGMENT_SMART_WEARABLE_V1}'"));
    }
    if let Some(wc) = &f.wearable_category {
        let p = b.bind_string(wc.clone());
        wheres.push(format!(
            "(items.category = {p} AND items.item_type <> 'emote_v1')"
        ));
    }
    if let Some(arr) = body_shapes_for_genders(&f.wearable_genders) {
        let p = b.bind_strings(&arr);
        wheres.push(format!(
            "(items.body_shapes @> {p} AND items.item_type <> 'emote_v1')"
        ));
    }
    if let Some(ec) = &f.emote_category {
        let p = b.bind_string(ec.clone());
        wheres.push(format!(
            "(items.category = {p} AND items.item_type = 'emote_v1')"
        ));
    }
    if let Some(arr) = body_shapes_for_genders(&f.emote_genders) {
        let p = b.bind_strings(&arr);
        wheres.push(format!(
            "(items.body_shapes @> {p} AND items.item_type = 'emote_v1')"
        ));
    }
    if let Some(mode) = emote_play_mode_clause(&f.emote_play_mode) {
        let p = b.bind_bool(mode);
        wheres.push(format!("items.emote_loop = {p}"));
    }
    if !f.contract_addresses.is_empty() {
        let p = b.bind_strings(
            &f.contract_addresses
                .iter()
                .map(|c| c.to_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("items.contract_address = ANY({p})"));
    }
    if let Some(it) = &f.item_id {
        push_item_id_filter(&mut b, &mut wheres, it);
    }
    if !keyed && !f.ids.is_empty() {
        push_item_ids_filter(&mut b, &mut wheres, &f.ids);
    }
    if let Some(n) = f.network {
        let p = b.bind_string(n.db_name().to_string());
        wheres.push(format!("items.network = {p}"));
    }
    if let Some(mn) = &f.min_price {
        let p = b.bind_string(mn.clone());
        wheres.push(format!("((items.search_is_store_minter = true AND items.price >= {p}::numeric) OR ({} AND ut.amount_received >= {p}::numeric))", v3_minter_expr()));
    }
    if let Some(mx) = &f.max_price {
        let p = b.bind_string(mx.clone());
        wheres.push(format!("((items.search_is_store_minter = true AND items.price <= {p}::numeric) OR ({} AND ut.amount_received <= {p}::numeric))", v3_minter_expr()));
    }
    if f.emote_has_sound {
        wheres.push("items.emote_has_sound = true".to_string());
    }
    if f.emote_has_geometry {
        wheres.push("items.emote_has_geometry = true".to_string());
    }
    if f.emote_outcome_type.is_some() {
        wheres.push("items.emote_outcome_type IS NOT NULL".to_string());
    }
    if !f.include_social_emotes {
        wheres.push("items.emote_outcome_type IS NULL".to_string());
    }
    if !f.urns.is_empty() {
        let p = b.bind_strings(&expand_urn_network_forms(&f.urns));
        wheres.push(format!("items.urn = ANY({p})"));
    }
    let (credits_column, credits_expr, offer_order) = match rate {
        Some(rate) => {
            let rate_p = b.bind_string(rate.to_string());
            let offer_order = if catalog.is_some() {
                catalog_offer_order(&rate_p)
            } else {
                NEWEST_OFFER_ORDER.to_string()
            };
            (
                format!(", {}::bigint AS price_credits", price_credits_expr(&rate_p)),
                Some(price_credits_expr(&rate_p)),
                offer_order,
            )
        }
        None => (String::new(), None, NEWEST_OFFER_ORDER.to_string()),
    };
    if let (Some(catalog), Some(expr)) = (catalog, credits_expr.as_deref()) {
        if let Some(min) = catalog.min_price_credits {
            let p = b.bind_string(min.to_string());
            wheres.push(format!("NULLIF({expr}, 0) >= {p}::numeric"));
        }
        if let Some(max) = catalog.max_price_credits {
            let p = b.bind_string(max.to_string());
            wheres.push(format!("NULLIF({expr}, 0) <= {p}::numeric"));
        }
    }
    let relevance = {
        let explicit = match (catalog, credits_expr.as_deref()) {
            (Some(catalog), Some(_)) => catalog.sort_by.map(|s| s == ShopSortBy::Relevance),
            _ => f.sort_by.map(|s| s == ItemSortBy::Relevance),
        };
        match f.search.as_deref() {
            Some(search) if !count_only && ranks_by_relevance(explicit, Some(search)) => {
                search_relevance_rank(&mut b, "items.name", search)
            }
            _ => None,
        }
    };
    let order_by = match (catalog, credits_expr.as_deref()) {
        _ if relevance.is_some() => {
            format!("ORDER BY {}, items.created_at DESC, items.contract_address ASC, items.item_id ASC", relevance.unwrap_or_default())
        }
        (Some(catalog), Some(expr)) => match catalog.sort_by {
            Some(ShopSortBy::Cheapest) => format!("ORDER BY NULLIF({expr}, 0) ASC NULLS LAST, items.contract_address ASC, items.item_id ASC"),
            Some(ShopSortBy::MostExpensive) => format!("ORDER BY {expr} DESC, items.contract_address ASC, items.item_id ASC"),
            Some(ShopSortBy::Name) => "ORDER BY items.name ASC, items.contract_address ASC, items.item_id ASC".to_string(),
            _ => "ORDER BY items.created_at DESC, items.contract_address ASC, items.item_id ASC".to_string(),
        },
        _ => match f.sort_by.unwrap_or(ItemSortBy::Newest) {
            ItemSortBy::Newest | ItemSortBy::Relevance => "ORDER BY items.created_at DESC, items.contract_address ASC, items.item_id ASC",
            ItemSortBy::RecentlyReviewed => "ORDER BY items.reviewed_at DESC, items.contract_address ASC, items.item_id ASC",
            ItemSortBy::RecentlySold => "ORDER BY items.sold_at DESC, items.contract_address ASC, items.item_id ASC",
            ItemSortBy::Name => "ORDER BY items.name ASC, items.contract_address ASC, items.item_id ASC",
            ItemSortBy::Cheapest => "ORDER BY items.price ASC, items.contract_address ASC, items.item_id ASC",
            ItemSortBy::RecentlyListed => "ORDER BY COALESCE(to_timestamp(items.first_listed_at) AT TIME ZONE 'UTC', ut.created_at) DESC NULLS LAST, items.contract_address ASC, items.item_id ASC",
        }
        .to_string(),
    };
    let where_clause = super::wire::where_from(&wheres);
    // An item's open listing is on the item's own network: the two networks'
    // contracts can share an address.
    let trade_lateral = match lateral_offers {
        Some(offers) => format!(
            "LEFT JOIN LATERAL ({offers} WHERE u.type = 'public_item_order' AND u.contract_address_sent = items.contract_address AND u.item_id = items.item_id AND lower(u.network) = items.network ORDER BY {offer_order} LIMIT 1) ut ON TRUE"
        ),
        None => ITEM_TRADES_JOIN.to_owned(),
    };
    // An item's collection, for its name (the search) and its minters (the
    // open trade's price): the served one, on the item's chain and, on a
    // testnet, proven there. The two chains of a network share its label.
    let collection_join = format!(
        "LEFT JOIN shop.collections c ON c.network = items.network AND c.contract_address = items.contract_address \
         AND c.chain_id = items.chain_id AND {served}",
        served = served.sql("c"),
    );
    let reads_trade = reads_trade(f, catalog);
    if count_only {
        // The count carries no window and joins the open trade only when a
        // predicate reads it: the approved default page is then one
        // index-only scan of `items_served_idx` (METRICS.md, "Items routes'
        // served rows").
        let reads_collection = f.search.is_some() || reads_trade;
        let collection = if reads_collection {
            collection_join.as_str()
        } else {
            ""
        };
        let lateral = if reads_trade {
            trade_lateral.as_str()
        } else {
            ""
        };
        b.push(&format!(" SELECT COUNT(*)::int8 AS count FROM {item_source} {collection} {lateral} {where_clause}"));
        return (b.sql, b.args);
    }
    let limit_p = b.bind_i64(clamp_first(f.first, DEFAULT_LIMIT));
    let offset_p = b.bind_i64(clamp_skip(f.skip));
    let (from, tail, hydrate_offer) = if keyed
        || (catalog.is_none()
            && rate.is_none()
            && !reads_trade
            && f.search.is_none()
            && f.sort_by != Some(ItemSortBy::RecentlyListed))
    {
        // Run only the joins that determine membership or order before LIMIT.
        // The network breaks ties between otherwise identical catalogue keys.
        let price_sort = catalog.is_some_and(|c| {
            matches!(
                c.sort_by,
                Some(ShopSortBy::Cheapest | ShopSortBy::MostExpensive)
            )
        });
        let needs_offer = reads_trade || price_sort;
        let collection = if needs_offer || f.search.is_some() {
            collection_join.as_str()
        } else {
            ""
        };
        // Carry the winning offer through the page when it already decided
        // membership or order. The outer projection reads those same columns.
        let (trade, offer_columns, page_alias, hydrate_offer) = if needs_offer {
            (
                trade_lateral.as_str(),
                ", ut.id, ut.received_asset_type, ut.amount_received, ut.created_at, ut.beneficiary, ut.expires_at, ut.trade_contract",
                "ut",
                "",
            )
        } else {
            ("", "", "page", trade_lateral.as_str())
        };
        let order = format!("{order_by}, items.network ASC");
        (
            format!(
                "FROM (SELECT items.network, items.contract_address, items.item_id{offer_columns} FROM {item_source} {collection} {trade} \
                 {where_clause} {order} LIMIT {limit_p} OFFSET {offset_p}) {page_alias} \
                 JOIN shop.items items USING (network, contract_address, item_id)"
            ),
            order,
            hydrate_offer,
        )
    } else {
        (
            "FROM shop.items items".to_string(),
            format!("{where_clause} {order_by} LIMIT {limit_p} OFFSET {offset_p}"),
            trade_lateral.as_str(),
        )
    };
    // No `COUNT(*) OVER()`: the window made the planner materialize every
    // approved row before the LIMIT (41 ms, 24k buffers at 11k items); the
    // total is a second, key-only statement, and only when the page is full.
    b.push(&format!(
        " SELECT items.contract_address, items.item_id::text AS item_id, items.image, items.rarity, \
                 items.price::text AS price, items.available::text AS available, items.creator, items.beneficiary, items.created_at, items.updated_at, \
                 items.reviewed_at, items.sold_at, items.urn, items.network, items.chain_id::int8 AS chain_id, items.search_is_store_minter, COALESCE({v3}, false) AS v3_minter, \
                 ut.id::text AS trade_id, items.name, items.body_shapes, items.category, items.item_type, items.emote_loop, items.emote_has_sound, \
                 items.emote_has_geometry, items.emote_outcome_type, items.description, \
                 COALESCE(to_timestamp(items.first_listed_at) AT TIME ZONE 'UTC', ut.created_at) AS first_listed_at, \
                 ut.beneficiary AS trade_beneficiary, ut.expires_at AS trade_expires_at, ut.trade_contract AS trade_contract, \
                 ut.amount_received::text AS trade_price{credits_column} \
          {from} {collection_join} {hydrate_offer} {tail}",
        v3 = v3_minter_expr()
    ));
    (b.sql, b.args)
}

fn row_to_item(r: &sqlx::postgres::PgRow) -> Item {
    let item_type: String = r.get("item_type");
    let is_wearable = matches!(
        item_type.as_str(),
        FRAGMENT_WEARABLE_V1 | FRAGMENT_WEARABLE_V2 | FRAGMENT_SMART_WEARABLE_V1
    );
    let available = available_of(&r.get::<String, _>("available"));
    let store_minter: bool = r.get("search_is_store_minter");
    let v3_minter: bool = r.get("v3_minter");
    let trade_id: Option<String> = r.get("trade_id");
    let has_trade = trade_id.is_some();
    let mut price = "0".to_string();
    if available > 0 {
        if has_trade && v3_minter {
            price = r
                .get::<Option<String>, _>("trade_price")
                .unwrap_or_else(|| "0".to_string());
        } else if store_minter {
            price = r.get("price");
        }
    }
    let beneficiary = r
        .get::<Option<String>, _>("trade_beneficiary")
        .or_else(|| r.get::<Option<String>, _>("beneficiary"))
        .unwrap_or_default();
    let beneficiary_out = if is_address_zero(&beneficiary) {
        None
    } else {
        Some(beneficiary)
    };
    let rarity: String = r.get("rarity");
    let contract: String = r.get("contract_address");
    let item_id: String = r.get("item_id");
    let (network, _) = super::wire::network_and_chain(&r.get::<String, _>("network"));
    // The row's own chain, which the served predicate bound to this node's.
    let chain_id = super::wire::wire_chain(r.get("chain_id"), network);
    let body_shapes: Vec<String> = r.get("body_shapes");
    let description: String = r
        .get::<Option<String>, _>("description")
        .unwrap_or_default();
    let category: String = r.get("category");
    let data = if is_wearable {
        ItemData::Wearable {
            wearable: WearableData {
                body_shapes,
                category,
                description,
                rarity: rarity.clone(),
                is_smart: item_type == FRAGMENT_SMART_WEARABLE_V1,
            },
        }
    } else {
        ItemData::Emote {
            emote: EmoteData {
                body_shapes,
                category,
                description,
                rarity: rarity.clone(),
                r#loop: r.get::<Option<bool>, _>("emote_loop").unwrap_or(false),
                has_sound: r.get::<Option<bool>, _>("emote_has_sound").unwrap_or(false),
                has_geometry: r
                    .get::<Option<bool>, _>("emote_has_geometry")
                    .unwrap_or(false),
                outcome_type: r.get("emote_outcome_type"),
            },
        }
    };
    Item {
        id: format!("{contract}-{item_id}"),
        name: r.get("name"),
        thumbnail: super::catalog::fix_thumbnail(
            &r.get::<Option<String>, _>("image").unwrap_or_default(),
            &item_id,
        ),
        url: format!("/contracts/{contract}/items/{item_id}"),
        category: if is_wearable {
            NftCategory::Wearable
        } else {
            NftCategory::Emote
        },
        contract_address: contract,
        item_id,
        rarity,
        price,
        available,
        is_on_sale: (store_minter || (has_trade && v3_minter)) && available > 0,
        creator: r.get("creator"),
        beneficiary: beneficiary_out,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        reviewed_at: r.get("reviewed_at"),
        sold_at: r.get("sold_at"),
        data,
        network,
        chain_id,
        urn: fix_urn(&r.get::<String, _>("urn")),
        first_listed_at: r
            .get::<Option<chrono::NaiveDateTime>, _>("first_listed_at")
            .map(|t| t.and_utc().timestamp_millis()),
        picks: PicksCount { count: 0 },
        utility: None,
        trade_id,
        trade_expires_at: r
            .get::<Option<chrono::NaiveDateTime>, _>("trade_expires_at")
            .map(|t| t.and_utc().timestamp_millis()),
        trade_contract_address: r.get("trade_contract"),
    }
}

/// The most rows a filter that names one contract and one item id can
/// match: `shop.items` keys on (network, contract_address, item_id) and holds
/// two networks.
fn key_fixed_rows(f: &ItemFilters) -> Option<i64> {
    (f.contract_addresses.len() == 1 && f.item_id.is_some()).then_some(2)
}

/// The page, then its total: a key-fixed filter reads all its rows in one
/// statement and pages them here; otherwise the rows themselves when the
/// first page came back short, one key-only count when it is full.
async fn run_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &ItemFilters,
    rate: Option<&str>,
    catalog: Option<&CatalogItemsParams>,
) -> Result<(Vec<sqlx::postgres::PgRow>, i64), ApiError> {
    // The read's clock: the trades check decided on the same instant.
    let now = read.now.naive_utc();
    let since = super::trades::mirrored_since(&state.settings, now);
    let served = ServedItems::of(state, read);
    items_rows(&mut read.tx, f, &served, rate, catalog, now, since).await
}

/// [`run_items`] on `conn`. Where the open item orders decide the work
/// ([`reads_winners`]), the winners are read first, once, on the same
/// snapshot, clock and trades floor as the page and its total. `conn` must
/// be in a `REPEATABLE READ` transaction, as the catalogue read's is: the
/// three statements share its snapshot, and [`fetch_items`]'s settings are
/// transaction-local.
#[allow(
    clippy::too_many_arguments,
    reason = "the read's connection, clock and trades floor, and the request"
)]
pub(crate) async fn items_rows(
    conn: &mut sqlx::PgConnection,
    f: &ItemFilters,
    served: &ServedItems,
    rate: Option<&str>,
    catalog: Option<&CatalogItemsParams>,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
) -> Result<(Vec<sqlx::postgres::PgRow>, i64), ApiError> {
    let whole = key_fixed_rows(f).map(|rows| ItemFilters {
        first: Some(rows),
        skip: None,
        ..f.clone()
    });
    let page = whole.as_ref().unwrap_or(f);
    let (winners, stored) = match rate {
        Some(rate) if reads_winners(page, Some(rate), catalog, false) => {
            let (winners, stored) = winners_from_offers(&mut *conn, page, rate, now, since).await?;
            (Some(winners), stored)
        }
        _ => (None, false),
    };
    let offers = |count_only: bool| match &winners {
        Some(winners) if reads_winners(f, rate, catalog, count_only) => {
            ItemOffers::Winners(winners)
        }
        _ => ItemOffers::PerItem,
    };
    let statement = build_items_query_over(
        page,
        served,
        rate,
        catalog,
        now,
        since,
        false,
        offers(false),
    );
    let mut rows = fetch_items(&mut *conn, statement, offers(false)).await?;
    let (limit, offset) = (clamp_first(f.first, DEFAULT_LIMIT), clamp_skip(f.skip));
    let total = if whole.is_some() {
        let total = crate::market::casts::len_i64(rows.len());
        rows = rows
            .into_iter()
            .skip(crate::market::casts::page(offset))
            .take(crate::market::casts::page(limit))
            .collect();
        total
    } else if offset == 0 && crate::market::casts::len_i64(rows.len()) < limit {
        crate::market::casts::len_i64(rows.len())
    } else {
        let statement =
            build_items_query_over(f, served, rate, catalog, now, since, true, offers(true));
        fetch_items(&mut *conn, statement, offers(true))
            .await?
            .first()
            .ok_or(sqlx::Error::RowNotFound)?
            .get("count")
    };
    if stored && let Some(rate) = rate {
        rows =
            sold_out_rows_read_live(&mut *conn, served, rate, catalog, (now, since), rows).await?;
    }
    Ok((rows, total))
}

/// An item row's `available`, from its text: anything that isn't an integer
/// reads as 0.
fn available_of(text: &str) -> i64 {
    text.parse().unwrap_or(0)
}

/// Whether an item row's `available` (its text) has supply, as
/// [`row_to_item`] reads it. A row without is read again over the live
/// winners: the stored offers keep an item's order only while
/// `available > 0`.
fn has_supply(text: &str) -> bool {
    available_of(text) > 0
}

/// A page read over the stored offers' winners ([`winners_from_offers`]),
/// answered as the live winners answer it. The offers decide the page's
/// members and order as the live winners do: only an item with
/// `available > 0` takes either from its order. But they hold no sold-out
/// item's order, and a sold-out row still shows it (its trade, expiry,
/// contract, beneficiary and first listing). So the page's sold-out rows
/// are read again: their keys' winners as [`build_item_winners_query`]
/// reads them for those keys alone, then the rows of exactly the items that
/// have one (`ItemFilters::keys`) over them, with the request's rate and
/// clock and no other filter. A sold-out row without a live winner has none
/// under either read, so it stays as the page read it. A page without a
/// sold-out row reads nothing more, and one whose sold-out rows have no
/// live winner reads only their winners.
async fn sold_out_rows_read_live(
    conn: &mut sqlx::PgConnection,
    served: &ServedItems,
    rate: &str,
    catalog: Option<&CatalogItemsParams>,
    (now, since): (chrono::NaiveDateTime, Option<chrono::NaiveDateTime>),
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<sqlx::postgres::PgRow>, ApiError> {
    type Key = super::trending_sales::ItemKey;
    let key = |row: &sqlx::postgres::PgRow| -> Key {
        (
            row.get("network"),
            row.get("contract_address"),
            row.get("item_id"),
        )
    };
    let sold_out: Vec<Key> = rows
        .iter()
        .filter(|row| !has_supply(&row.get::<String, _>("available")))
        .map(key)
        .collect();
    if sold_out.is_empty() {
        return Ok(rows);
    }
    let (sql, args) = build_item_winners_query(rate, now, since, Some(&sold_out));
    let winners = winners_of(&mut *conn, sql, args).await?;
    let with_winner: Vec<Key> = sold_out
        .into_iter()
        .filter(|key| winners.has(key))
        .collect();
    if with_winner.is_empty() {
        return Ok(rows);
    }
    let exact = ItemFilters {
        first: Some(crate::market::casts::len_i64(with_winner.len())),
        include_social_emotes: true,
        keys: with_winner,
        ..ItemFilters::default()
    };
    let offers = ItemOffers::Winners(&winners);
    let statement = build_items_query_over(
        &exact,
        served,
        Some(rate),
        catalog,
        now,
        since,
        false,
        offers,
    );
    let mut live: std::collections::HashMap<Key, sqlx::postgres::PgRow> =
        fetch_items(&mut *conn, statement, offers)
            .await?
            .into_iter()
            .map(|row| (key(&row), row))
            .collect();
    Ok(rows
        .into_iter()
        .map(|row| live.remove(&key(&row)).unwrap_or(row))
        .collect())
}

/// The items `f` selects, read in `read`'s snapshot.
pub async fn list_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &ItemFilters,
) -> Result<(Vec<Item>, i64), ApiError> {
    let (rows, total) = run_items(state, read, f, None, None).await?;
    Ok((rows.iter().map(row_to_item).collect(), total))
}

/// The rate as the exact decimal text a `NUMERIC` bind takes: never through
/// a float, whose 0.1 is 0.100000000000000006 and moves a CEIL across a credit.
pub fn rate_to_numeric_string(rate: ManaUsdRate) -> String {
    rate.decimal_text()
}

/// The Shop's MANA/USD. Where the marketplace's feed is wired
/// (`mana::feed_rate::current`), its last good answer, and the price route's
/// unavailable envelope when there is none. Otherwise the spot: the newest
/// row of `economy.price_snapshots` from any source (the `mana-price-poll`
/// job's archive: CoinGecko, or the exchange it fell back to), as the price
/// route reads it, memoized 60 s, accepted only while younger than
/// `price::store::SNAPSHOT_MAX_AGE`; otherwise the same envelope. There is no
/// fallback rate: a credit price from a constant is a wrong checkout amount
/// (the 0.02 the slice first shipped priced 75 MANA items at 15 credits
/// against 69 at the day's spot).
pub async fn mana_usd_rate(state: &MarketplaceState) -> Result<ManaUsdRate, Response> {
    if let Some(feed) = crate::mana::feed_rate::current() {
        return feed.ok().map(|shop| shop.rate).ok_or_else(|| {
            crate::price::unavailable(
                "the marketplace's MANA/USD feed has no current answer; credit prices need one",
            )
        });
    }
    let v = cached(state, Ttl::S60, "economy:mana_usd".into(), || async {
        let row = crate::db::read_scope::named(
            "economy.mana_usd",
            crate::mana::quote::newest_spot(&state.pool),
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(match row {
            Some((rate, taken_at)) => json!({ "rate": rate, "taken_at": taken_at }),
            None => json!({}),
        })
    })
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "price_snapshots read failed");
        super::internal_server_error()
    })?;
    let budget = i64::try_from(crate::price::store::SNAPSHOT_MAX_AGE.as_secs()).unwrap_or(i64::MAX);
    match (
        v["rate"].as_str().and_then(ManaUsdRate::parse_usd_per_mana),
        v["taken_at"].as_i64(),
    ) {
        (Some(rate), Some(taken_at))
            if crate::mana::quote::spot_is_fresh(taken_at, Utc::now().timestamp()) =>
        {
            Ok(rate)
        }
        (Some(_), Some(taken_at)) => Err(crate::price::unavailable(&format!(
            "the newest MANA spot on this node is {} s old, past the {budget} s freshness budget (the mana-price-poll job is off or failing); credit prices need a live spot",
            Utc::now().timestamp() - taken_at
        ))),
        _ => Err(crate::price::unavailable(
            "no MANA spot has been taken on this node yet; credit prices need one",
        )),
    }
}

/// [`priced_read`] as a [`catalogue::preflight`]: the gate and the trades
/// check, with no copy recorded for the answer unless the route says this
/// read supplied it ([`CatalogueRead::note`], [`CatalogueRead::stamp`]).
pub(crate) async fn priced_preflight(
    state: &MarketplaceState,
    scope: Option<Network>,
) -> Result<CatalogueRead, Response> {
    let mut read = catalogue::preflight(
        state,
        Purpose::Priced,
        &[Mirror::Items],
        scope.map(Network::graph),
    )
    .await?;
    read.trades_ready(state).await?;
    Ok(read)
}

/// The read an items route answers from: the catalogue (every row carries
/// the minter price and `available`, so priced: [`catalogue::begin`]) over
/// `scope`, and the trades mirror's pass and verdicts (the open item trade
/// every row carries: `tradeId`, the trade price, `isOnSale`), read in the
/// same snapshot at the same instant.
pub(crate) async fn priced_read(
    state: &MarketplaceState,
    scope: Option<Network>,
) -> Result<CatalogueRead, Response> {
    let mut read = catalogue::begin(
        state,
        Purpose::Priced,
        &[Mirror::Items],
        scope.map(Network::graph),
        Access::ReadOnly,
    )
    .await?;
    read.trades_ready(state).await?;
    Ok(read)
}

pub async fn get_items(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let filters = match parse_filters(&pairs) {
        Ok(f) => f,
        Err(e) => return e.into_response(),
    };
    let mut read = match priced_read(&state, filters.network).await {
        Ok(read) => read,
        Err(envelope) => return envelope,
    };
    let (mut data, total) = match list_items(&state, &mut read, &filters).await {
        Ok(page) => page,
        Err(e) => return readers::index_api_error(e),
    };
    // The picks are no catalogue rows: the read's connection goes back first,
    // so their pool read never waits on the one this request holds.
    drop(read);
    let ids = data.iter().map(|item| item.id.clone()).collect::<Vec<_>>();
    let counts = match super::lists::picks_stats(&state.pool, &ids, None).await {
        Ok(stats) => stats
            .into_iter()
            .map(|s| (s.item_id, s.count))
            .collect::<HashMap<_, _>>(),
        Err(e) => return readers::index_api_error(e),
    };
    for item in &mut data {
        item.picks.count = counts.get(&item.id).copied().unwrap_or_default();
    }
    Json(DataTotal { data, total }).into_response()
}

/// `/v3/catalog/items` for these parameters: the page and its total, or the
/// response a source that cannot answer gives (the search dropdown reads
/// the same grid).
/// `rate` is read before the catalogue read opens: no pool work waits while
/// the read holds its connection.
pub async fn catalog_items_page(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    pairs: &[(String, String)],
    rate: ManaUsdRate,
) -> Result<(Vec<CreditCatalogItem>, i64), Response> {
    let filters = parse_filters(pairs).map_err(IntoResponse::into_response)?;
    let catalog = parse_catalog_items_params(pairs);
    let rate = rate_to_numeric_string(rate);
    let (rows, total) = run_items(state, read, &filters, Some(&rate), Some(&catalog))
        .await
        .map_err(readers::index_api_error)?;
    let data = rows
        .iter()
        .map(|r| CreditCatalogItem {
            item: row_to_item(r),
            price_credits: r.try_get::<i64, _>("price_credits").unwrap_or(0),
        })
        .collect();
    Ok((data, total))
}

pub async fn get_catalog_items(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let scope = match parse_filters(&pairs) {
        Ok(f) => f.network,
        Err(e) => return e.into_response(),
    };
    let rate = match mana_usd_rate(&state).await {
        Ok(rate) => rate,
        Err(envelope) => return envelope,
    };
    let mut read = match priced_read(&state, scope).await {
        Ok(read) => read,
        Err(envelope) => return envelope,
    };
    match catalog_items_page(&state, &mut read, &pairs, rate).await {
        Ok((data, total)) => Json(DataTotal { data, total }).into_response(),
        Err(r) => r,
    }
}

const TRENDING_DEFAULT_SIZE: i64 = 20;
const SALES_CUT: f64 = 0.6;
const VOLUME_CUT: f64 = 0.4;
pub const TRENDING_WINDOW_DAYS: i64 = 7;

/// Midnight UTC `days` ago as unix seconds, the anchor upstream derived.
pub fn midnight_days_ago(days: i64) -> i64 {
    let date = Utc::now() - chrono::Duration::days(days);
    date.date_naive()
        .and_time(NaiveTime::MIN)
        .and_utc()
        .timestamp()
}

fn volume_of(item: &Item, sales_count: i64) -> u128 {
    item.price
        .parse::<u128>()
        .unwrap_or(0)
        .saturating_mul(u128::try_from(sales_count).unwrap_or(0))
}

/// The old selection: 60% of the slots to the most sold, 40% to the biggest
/// current-price volume among the rest, only items still on sale, then the
/// V8-compatible deterministic shuffle.
pub fn select_trending<K: std::hash::Hash + Eq + Clone>(
    order: &[K],
    counts: &HashMap<K, i64>,
    mut fetched: HashMap<K, Item>,
    size: i64,
) -> Vec<Item> {
    let mut owned: Vec<Item> = Vec::new();
    let mut index: HashMap<K, usize> = HashMap::new();
    for key in order {
        if let Some(it) = fetched.remove(key) {
            index.insert(key.clone(), owned.len());
            owned.push(it);
        }
    }
    let mut by_sales: Vec<(usize, i64)> = order
        .iter()
        .enumerate()
        .map(|(i, k)| (i, counts[k]))
        .collect();
    by_sales.sort_by_key(|b| std::cmp::Reverse(b.1));
    let size_f = f64::from(super::casts::clamp_i32(size));
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of `size`; `as` saturates a negative one to 0"
    )]
    let sales_cap = (size_f * SALES_CUT).floor() as usize;
    let mut chosen_sales: Vec<usize> = Vec::new();
    for (order_i, _) in &by_sales {
        if chosen_sales.len() >= sales_cap {
            break;
        }
        if let Some(idx) = index.get(&order[*order_i]).copied()
            && owned[idx].is_on_sale
        {
            chosen_sales.push(idx);
        }
    }
    let mut by_volume: Vec<(usize, i64)> = order
        .iter()
        .enumerate()
        .map(|(i, k)| (i, counts[k]))
        .collect();
    by_volume.sort_by(|a, b| {
        let va = index
            .get(&order[a.0])
            .map(|i| volume_of(&owned[*i], a.1))
            .unwrap_or(0);
        let vb = index
            .get(&order[b.0])
            .map(|i| volume_of(&owned[*i], b.1))
            .unwrap_or(0);
        vb.cmp(&va)
    });
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of `size`; `as` saturates a negative one to 0"
    )]
    let volume_cap = (size_f * VOLUME_CUT).floor() as usize;
    let mut chosen_volume: Vec<usize> = Vec::new();
    for (order_i, _) in &by_volume {
        if chosen_volume.len() >= volume_cap {
            break;
        }
        if let Some(idx) = index.get(&order[*order_i]).copied()
            && owned[idx].is_on_sale
            && !chosen_sales.contains(&idx)
            && !chosen_volume.contains(&idx)
        {
            chosen_volume.push(idx);
        }
    }
    let mut chosen = chosen_sales;
    chosen.extend(chosen_volume);
    let mut wrapped: Vec<Option<Item>> = owned.into_iter().map(Some).collect();
    let mut out: Vec<Item> = Vec::with_capacity(chosen.len());
    for idx in chosen {
        if let Some(it) = wrapped.get_mut(idx).and_then(Option::take) {
            out.push(it);
        }
    }
    seedrandom::det_shuffle(&mut out, |it| it.id.as_str());
    out
}

/// The catalogue rows of `sold`, each item on its own network, all of them
/// before the selection ranks. The catalogue's ids name no network, so each
/// network's ids are read with that network's filter, in batches the item
/// reader returns whole (it caps a page at [`super::wire::MAX_PAGE_LIMIT`]
/// rows).
async fn sold_items(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    sold: &[super::trending_sales::ItemKey],
    include_social_emotes: bool,
) -> Result<HashMap<super::trending_sales::ItemKey, Item>, ApiError> {
    let mut fetched = HashMap::new();
    for network in [Network::Ethereum, Network::Matic] {
        let ids: Vec<String> = sold
            .iter()
            .filter(|(n, _, _)| n == network.db_name())
            .map(|(_, c, i)| format!("{c}-{i}"))
            .collect();
        for batch in ids.chunks(usize::try_from(super::wire::MAX_PAGE_LIMIT).unwrap_or(1)) {
            let filters = ItemFilters {
                first: Some(crate::market::casts::len_i64(batch.len())),
                ids: batch.to_vec(),
                network: Some(network),
                include_social_emotes,
                ..Default::default()
            };
            let (items, _) = list_items(state, read, &filters).await?;
            for it in items {
                let key = (
                    it.network.db_name().to_string(),
                    it.contract_address.clone(),
                    it.item_id.clone(),
                );
                fetched.insert(key, it);
            }
        }
    }
    Ok(fetched)
}

pub async fn get_trendings(
    State(state): State<SharedState>,
    _headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let p = Params::new(&pairs);
    let size = p.get_integer("size").unwrap_or(TRENDING_DEFAULT_SIZE);
    let include_social_emotes =
        p.get_string("includeSocialEmotes", None).as_deref() != Some("false");
    let cache_control = [(CACHE_CONTROL, "no-cache")];
    // Without the mainnet sales index the signal is the subgraph reader's:
    // the gate first, on a short read, then the call with no connection
    // held, then the read again, rechecked, for the rows.
    let fetched = if super::trending_sales::native(&state) {
        None
    } else {
        if let Err(envelope) = priced_preflight(&state, None).await {
            return envelope;
        }
        if size <= 0 {
            return (cache_control, Json(json!({ "data": [] }))).into_response();
        }
        match super::trending_sales::subgraph_sales(&state, TRENDING_WINDOW_DAYS).await {
            Ok(sales) => Some(sales),
            Err(envelope) => return envelope,
        }
    };
    let mut read = match priced_read(&state, None).await {
        Ok(read) => read,
        Err(envelope) => return envelope,
    };
    if size <= 0 {
        return (cache_control, Json(json!({ "data": [] }))).into_response();
    }
    // The native signal, on the rows' own snapshot.
    let (published, sales) = match fetched {
        Some(sales) => (None, sales),
        None => {
            match super::trending_sales::recent(&state, &mut read.tx, TRENDING_WINDOW_DAYS).await {
                Ok((published, sales)) => (Some(published), sales),
                Err(envelope) => return envelope,
            }
        }
    };
    let mut counts: HashMap<super::trending_sales::ItemKey, i64> = HashMap::new();
    let mut order: Vec<super::trending_sales::ItemKey> = Vec::new();
    for sale in sales {
        if sale.contract_address.is_empty() || sale.item_id.is_empty() {
            continue;
        }
        // Each item on its own network: the two networks' contracts can
        // share an address.
        let key = sale.item();
        if !counts.contains_key(&key) {
            order.push(key.clone());
        }
        *counts.entry(key).or_insert(0) += 1;
    }
    if counts.is_empty() {
        if let Err(envelope) = super::trending_sales::ensure_fresh(published.as_ref()) {
            return envelope;
        }
        return (cache_control, Json(json!({ "data": [] }))).into_response();
    }
    let fetched = match sold_items(&state, &mut read, &order, include_social_emotes).await {
        Ok(fetched) => fetched,
        Err(e) => return readers::index_api_error(e),
    };
    let data = select_trending(&order, &counts, fetched, size);
    let _ = int_of;
    // The page answers only while the sales it ranked are still published.
    if let Err(envelope) = super::trending_sales::ensure_fresh(published.as_ref()) {
        return envelope;
    }
    (cache_control, Json(json!({ "data": data }))).into_response()
}

/// seedrandom's ARC4 first double, and the V8-sort-compatible shuffle the
/// marketplace-server used to spread a rail (`sort(() => seedrandom(a+b)() - 0.5)`).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "a port of seedrandom: the JS ToInt32 and byte wraps are the algorithm"
)]
pub mod seedrandom {
    const WIDTH: u32 = 256;
    const CHUNKS: u32 = 6;
    const MASK: u32 = WIDTH - 1;
    const STARTDENOM: f64 = 281_474_976_710_656.0;
    const SIGNIFICANCE: f64 = 4_503_599_627_370_496.0;
    const OVERFLOW: f64 = 9_007_199_254_740_992.0;

    fn to_int32(v: i64) -> i64 {
        (v as i32) as i64
    }

    fn mixkey(seed: &str) -> Vec<u8> {
        let units: Vec<u16> = seed.encode_utf16().collect();
        let mut key: Vec<Option<i64>> = vec![None; 256];
        let mut smear: i64 = 0;
        let mut max_written: i64 = -1;
        for (j, unit) in units.iter().enumerate() {
            let idx = (MASK as usize) & j;
            let cur = key[idx].unwrap_or(0);
            smear = to_int32(smear ^ to_int32(cur * 19));
            let mixed = to_int32(smear + *unit as i64);
            key[idx] = Some((MASK as i64) & mixed);
            if idx as i64 > max_written {
                max_written = idx as i64;
            }
        }
        if max_written < 0 {
            return Vec::new();
        }
        (0..=max_written as usize)
            .map(|i| key[i].unwrap_or(0) as u8)
            .collect()
    }

    struct Arc4 {
        s: [u32; 256],
        i: u32,
        j: u32,
    }

    impl Arc4 {
        fn new(key: &[u8]) -> Self {
            let key: Vec<u32> = if key.is_empty() {
                vec![0]
            } else {
                key.iter().map(|&b| b as u32).collect()
            };
            let keylen = key.len() as u32;
            let mut s = [0u32; 256];
            for (i, slot) in s.iter_mut().enumerate() {
                *slot = i as u32;
            }
            let mut j: u32 = 0;
            for i in 0..256u32 {
                let t = s[i as usize];
                j = MASK & (j.wrapping_add(key[(i % keylen) as usize]).wrapping_add(t));
                s[i as usize] = s[j as usize];
                s[j as usize] = t;
            }
            let mut arc4 = Arc4 { s, i: 0, j: 0 };
            arc4.g(WIDTH);
            arc4
        }

        fn g(&mut self, count: u32) -> f64 {
            let mut r: f64 = 0.0;
            let mut i = self.i;
            let mut j = self.j;
            for _ in 0..count {
                i = MASK & (i.wrapping_add(1));
                let t = self.s[i as usize];
                j = MASK & (j.wrapping_add(t));
                self.s[i as usize] = self.s[j as usize];
                self.s[j as usize] = t;
                let idx = MASK & (self.s[i as usize].wrapping_add(self.s[j as usize]));
                r = r * (WIDTH as f64) + self.s[idx as usize] as f64;
            }
            self.i = i;
            self.j = j;
            r
        }
    }

    pub fn first_double(seed: &str) -> f64 {
        let key = mixkey(seed);
        let mut arc4 = Arc4::new(&key);
        let mut n = arc4.g(CHUNKS);
        let mut d = STARTDENOM;
        let mut x: f64 = 0.0;
        while n < SIGNIFICANCE {
            n = (n + x) * (WIDTH as f64);
            d *= WIDTH as f64;
            x = arc4.g(1);
        }
        while n >= OVERFLOW {
            n /= 2.0;
            d /= 2.0;
            x = ((x as u32) >> 1) as f64;
        }
        (n + x) / d
    }

    /// V8's binary insertion sort under the seeded comparator.
    pub fn det_shuffle<T, F>(items: &mut [T], id: F)
    where
        F: Fn(&T) -> &str,
    {
        let n = items.len();
        if n < 2 {
            return;
        }
        let cmp = |a: &T, b: &T| -> std::cmp::Ordering {
            let seed = format!("{}{}", id(a), id(b));
            if first_double(&seed) > 0.5 {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Less
            }
        };
        for start in 1..n {
            let mut left = 0usize;
            let mut right = start;
            while left < right {
                let mid = (left + right) >> 1;
                if cmp(&items[start], &items[mid]) == std::cmp::Ordering::Less {
                    right = mid;
                } else {
                    left = mid + 1;
                }
            }
            items[left..=start].rotate_right(1);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn approx(a: f64, b: f64) {
            assert!((a - b).abs() < 1e-12, "expected {b}, got {a}");
        }

        #[test]
        fn known_vectors() {
            approx(first_double("hello"), 0.5463663768140734);
            approx(first_double(""), 0.23144008215179881);
            approx(first_double("0xabc0xdef"), 0.1646894869769447);
            approx(first_double("\u{1F480}emoji"), 0.6852670915645748);
            approx(first_double("long-seed-value-123"), 0.9333971911046186);
        }

        #[test]
        fn det_shuffle_matches_v8_sort() {
            let ids = [
                "0xaaa-1", "0xbbb-2", "0xccc-3", "0xddd-4", "0xeee-5", "0xfff-6", "0xggg-7",
                "0xhhh-8", "0xiii-9", "0xjjj-10", "0xkkk-11", "0xlll-12",
            ];
            let shuffle = |ids: &[&str]| {
                let mut v: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
                det_shuffle(&mut v, |s| s.as_str());
                v
            };
            assert_eq!(
                shuffle(&ids),
                vec![
                    "0xjjj-10", "0xddd-4", "0xccc-3", "0xaaa-1", "0xkkk-11", "0xeee-5", "0xhhh-8",
                    "0xggg-7", "0xlll-12", "0xfff-6", "0xbbb-2", "0xiii-9"
                ]
            );
            assert_eq!(shuffle(&ids[..3]), vec!["0xccc-3", "0xaaa-1", "0xbbb-2"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(raw: &[(&str, &str)]) -> Vec<(String, String)> {
        raw.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// A page's rows are read again over the live winners when their
    /// `available` has no supply as `row_to_item` reads it, not only when its
    /// text is `0`: the stored offers keep an order only while
    /// `available > 0`.
    #[test]
    fn rows_without_supply_are_read_again_as_row_to_item_reads_them() {
        for text in ["0", "0.0", "-1", "", "1.5e3"] {
            assert!(!has_supply(text), "{text}");
        }
        for text in ["1", "3", "120"] {
            assert!(has_supply(text), "{text}");
            assert_eq!(available_of(text).to_string(), text);
        }
    }

    #[test]
    fn only_one_contract_and_one_item_id_read_without_a_count() {
        const C: &str = "0x0768847951fddd4e73e670800da26d953a77059b";
        const D: &str = "0x1111111111111111111111111111111111111111";
        let rows = |raw: &[(&str, &str)]| key_fixed_rows(&parse_filters(&pairs(raw)).unwrap());
        assert_eq!(
            rows(&[("contractAddress", C), ("itemId", "0"), ("first", "1")]),
            Some(2),
            "the item page's read: one row per network"
        );
        assert_eq!(rows(&[("contractAddress", C), ("first", "1")]), None);
        assert_eq!(rows(&[("itemId", "0"), ("first", "1")]), None);
        assert_eq!(
            rows(&[
                ("contractAddress", C),
                ("contractAddress", D),
                ("itemId", "0")
            ]),
            None
        );
    }

    #[test]
    fn relevance_is_the_default_of_a_search_and_nothing_without_one() {
        assert_eq!(ItemSortBy::parse("relevance"), Some(ItemSortBy::Relevance));
        assert_eq!(ShopSortBy::parse("relevance"), Some(ShopSortBy::Relevance));
        assert!(
            ranks_by_relevance(None, Some("hat")) && ranks_by_relevance(Some(true), Some("hat"))
        );
        assert!(
            !ranks_by_relevance(Some(false), Some("hat")),
            "an explicit other sort wins"
        );
        assert!(
            !ranks_by_relevance(Some(true), None) && !ranks_by_relevance(Some(true), Some("  ")),
            "relevance without a search is the default sort"
        );
        assert_eq!(
            search_words("T-Shirt  Máscara!"),
            vec!["t", "shirt", "máscara"]
        );
        let mut b = Builder::new();
        assert!(search_relevance_rank(&mut b, "items.name", " -- ").is_none());
        let rank = search_relevance_rank(&mut b, "items.name", "pirate hat").unwrap();
        assert!(
            rank.starts_with("CASE WHEN") && !rank.contains("pirate"),
            "values are bound: {rank}"
        );
        let (sql, _) = build_items_query(
            &parse_filters(&pairs(&[("search", "hat")])).unwrap(),
            &ServedItems::mainnets(),
            None,
            None,
            chrono::Utc::now().naive_utc(),
            None,
            false,
        );
        assert!(
            sql.contains("ORDER BY CASE WHEN"),
            "a search ranks by relevance by default: {sql}"
        );
        let (sql, _) = build_items_query(
            &parse_filters(&pairs(&[("search", "hat"), ("sortBy", "name")])).unwrap(),
            &ServedItems::mainnets(),
            None,
            None,
            chrono::Utc::now().naive_utc(),
            None,
            false,
        );
        assert!(sql.contains("ORDER BY items.name ASC"), "{sql}");
        let (sql, _) = build_items_query(
            &parse_filters(&pairs(&[("search", "hat")])).unwrap(),
            &ServedItems::mainnets(),
            None,
            None,
            chrono::Utc::now().naive_utc(),
            None,
            true,
        );
        assert!(
            !sql.contains("regexp_split_to_table"),
            "the count binds no rank: {sql}"
        );
    }

    #[tokio::test]
    async fn the_relevance_rank_puts_the_name_that_is_the_query_first() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let mut b = Builder::new();
        let rank = search_relevance_rank(&mut b, "t.name", "hat").unwrap();
        b.push(&format!(
            "SELECT t.name FROM (VALUES ('Hatch'), ('Pirate Hat'), ('Treasure'), ('Hat Pirate'), ('HAT'), ('Red-Hat of Doom')) AS t(name) ORDER BY {rank}, t.name"
        ));
        let names: Vec<String> = sqlx::query_scalar_with(sqlx::AssertSqlSafe(b.sql), b.args)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(
            names,
            vec![
                "HAT",
                "Hat Pirate",
                "Pirate Hat",
                "Red-Hat of Doom",
                "Hatch",
                "Treasure"
            ]
        );
    }

    #[test]
    fn parse_ether_and_the_price_params() {
        assert_eq!(parse_ether("1").unwrap(), "1000000000000000000");
        assert_eq!(parse_ether("1.5").unwrap(), "1500000000000000000");
        assert_eq!(parse_ether(".5").unwrap(), "500000000000000000");
        assert_eq!(parse_ether("0.000000000000000001").unwrap(), "1");
        assert!(parse_ether("1.1234567890123456789").is_none());
        assert!(
            parse_ether("abc").is_none()
                && parse_ether("1,5").is_none()
                && parse_ether("").is_none()
        );
        assert_eq!(parse_ether("-0").unwrap(), "0");
        // As ethers v6: leading zeros and a bare trailing point parse; whitespace,
        // a sign, an exponent and hex do not.
        assert_eq!(parse_ether("01").unwrap(), "1000000000000000000");
        assert_eq!(parse_ether("5.").unwrap(), "5000000000000000000");
        assert_eq!(parse_ether("-1").unwrap(), "-1000000000000000000");
        for bad in [" 1", "1 ", "+1", "1e18", "0x10", ".", "-", "1.2.3"] {
            assert!(parse_ether(bad).is_none(), "{bad:?}");
        }
        let err = parse_filters(&pairs(&[("minPrice", "abc")])).unwrap_err();
        assert_eq!(err.message(), "Invalid minPrice value: abc");
        // Past 78 digits of wei (beyond uint256) a bound is a 400, not a failed read.
        let at_cap = "9".repeat(60);
        assert!(parse_filters(&pairs(&[("maxPrice", &at_cap)])).is_ok());
        let past = "9".repeat(61);
        let err = parse_filters(&pairs(&[("maxPrice", &past)])).unwrap_err();
        assert_eq!(err.message(), format!("Invalid maxPrice value: {past}"));
        let f = parse_filters(&pairs(&[
            ("maxPrice", "2"),
            ("sortBy", "cheapest"),
            ("isOnSale", "true"),
            ("includeSocialEmotes", "false"),
        ]))
        .unwrap();
        assert_eq!(f.max_price.as_deref(), Some("2000000000000000000"));
        assert_eq!(f.sort_by, Some(ItemSortBy::Cheapest));
        assert_eq!(f.is_on_sale, Some(true));
        assert!(!f.include_social_emotes);
        let c = parse_catalog_items_params(&pairs(&[
            ("sortBy", "most_expensive"),
            ("minPriceCredits", "2"),
            ("maxPriceCredits", "30"),
        ]));
        assert_eq!(c.sort_by, Some(ShopSortBy::MostExpensive));
        assert_eq!(
            (c.min_price_credits, c.max_price_credits),
            (Some(2.0), Some(30.0))
        );
        assert_eq!(
            parse_catalog_items_params(&pairs(&[("sortBy", "recently_listed")])).sort_by,
            None
        );
        let exact = |t: &str| rate_to_numeric_string(ManaUsdRate::parse_usd_per_mana(t).unwrap());
        assert_eq!(exact("0.02"), "0.02");
        assert_eq!(exact("0.1"), "0.1", "never 0.100000000000000006");
        assert_eq!(exact("0.26960836"), "0.26960836");
    }

    #[test]
    fn the_items_query_keeps_the_lateral_trade_and_the_v3_feed_prices_in_credits() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let (sql, _) = build_items_query(
            &ItemFilters {
                item_id: Some("7".into()),
                ..Default::default()
            },
            &ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            false,
        );
        assert!(sql.contains("LEFT JOIN LATERAL"), "{sql}");
        assert!(sql.contains("ORDER BY u.id::text DESC LIMIT 1"), "{sql}");
        assert!(
            !sql.contains("search_is_collection_approved"),
            "/v1/items serves unapproved collections too: {sql}"
        );
        assert!(!sql.contains("price_credits"), "{sql}");
        assert!(
            sql.contains("items.item_id = $3::numeric"),
            "the clock is $1, the trades floor $2: {sql}"
        );
        let (sql, _) = build_items_query(
            &ItemFilters::default(),
            &ServedItems::mainnets(),
            Some("0.020000000000000000"),
            Some(&CatalogItemsParams {
                sort_by: Some(ShopSortBy::Cheapest),
                min_price_credits: Some(3.0),
                ..Default::default()
            }),
            now,
            None,
            false,
        );
        assert!(
            sql.contains("items.search_is_collection_approved = true"),
            "{sql}"
        );
        assert!(
            sql.contains("ut.received_asset_type = 2"),
            "USD-pegged trades bypass the rate: {sql}"
        );
        assert!(sql.contains("END::bigint AS price_credits"), "{sql}");
        assert!(sql.contains("ORDER BY NULLIF(CASE"), "{sql}");
        assert!(sql.contains(", 0) >= $"), "{sql}");
        let (count, _) = build_items_query(
            &ItemFilters::default(),
            &ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            true,
        );
        assert!(
            count.contains("SELECT COUNT(*)::int8 AS count") && !count.contains("LIMIT $"),
            "{count}"
        );
        let from = &count[count.find("SELECT COUNT").unwrap()..];
        assert!(
            !from.contains("LEFT JOIN"),
            "a count no predicate of which reads the trade or the collection is over items alone (the CTE stays unreferenced): {count}"
        );
        let (count, _) = build_items_query(
            &ItemFilters {
                is_on_sale: Some(true),
                ..Default::default()
            },
            &ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            true,
        );
        assert!(
            count[count.find("SELECT COUNT").unwrap()..].contains("LEFT JOIN LATERAL"),
            "isOnSale reads ut: {count}"
        );
        assert!(
            !sql.contains("COUNT(*) OVER()"),
            "the page carries no window count: {sql}"
        );
        let (sql, _) = build_items_query(
            &ItemFilters {
                search: Some("pirate hat".into()),
                category: Some(NftCategory::Wearable),
                ..Default::default()
            },
            &ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            false,
        );
        assert_eq!(sql.matches("ILIKE").count(), 4, "{sql}");
        assert!(sql.contains("items.item_type = ANY("), "{sql}");
    }

    #[test]
    fn item_id_and_ids_predicates_stay_sargable_and_pair_exact() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let query = |f: ItemFilters| {
            build_items_query(&f, &ServedItems::mainnets(), None, None, now, None, true).0
        };

        for canonical in ["0", "7", &"9".repeat(78)] {
            let sql = query(ItemFilters {
                item_id: Some(canonical.into()),
                ..Default::default()
            });
            assert!(sql.contains("items.item_id = $3::numeric"), "{sql}");
            assert!(!sql.contains("items.item_id::text"), "{sql}");
        }
        for bad in ["", "00", "07", "-1", "abc", &"1".repeat(79)] {
            let sql = query(ItemFilters {
                item_id: Some(bad.into()),
                ..Default::default()
            });
            let tail = &sql[sql.find("SELECT COUNT").unwrap()..];
            assert!(tail.contains(" AND FALSE"), "{bad}: {tail}");
            assert!(!tail.contains("items.item_id ="), "{bad}: {tail}");
        }

        let single_contract = query(ItemFilters {
            ids: vec!["0xa-1".into(), "0xa-2".into()],
            ..Default::default()
        });
        assert!(
            single_contract.contains(
                "items.contract_address = ANY($3) AND items.item_id = ANY($4::text[]::numeric[])"
            ),
            "{single_contract}"
        );
        assert!(
            !single_contract.contains("unnest("),
            "single contract needs no pair disambiguation: {single_contract}"
        );

        let single_item = query(ItemFilters {
            ids: vec!["0xa-1".into(), "0xb-1".into()],
            ..Default::default()
        });
        assert!(
            single_item.contains(
                "items.contract_address = ANY($3) AND items.item_id = ANY($4::text[]::numeric[])"
            ),
            "{single_item}"
        );
        assert!(
            !single_item.contains("unnest("),
            "single item_id needs no pair disambiguation: {single_item}"
        );

        let multi = query(ItemFilters {
            ids: vec!["0xa-1".into(), "0xb-2".into(), "0xa-1".into()],
            ..Default::default()
        });
        assert!(
            !multi.contains("items.contract_address = ANY(")
                && !multi.contains("items.item_id = ANY("),
            "multi-contract multi-item avoids cartesian SAOP probes: {multi}"
        );
        assert!(
            multi.contains("(items.contract_address, items.item_id) IN (SELECT k.c, k.i::numeric FROM unnest($3::text[], $4::text[]) AS k(c, i))"),
            "multi-contract multi-item rejects cross-pairs: {multi}"
        );

        let malformed = query(ItemFilters {
            ids: vec!["0xa-00".into(), "no-num".into(), "-1".into(), "0xa-".into()],
            ..Default::default()
        });
        assert!(malformed.contains(" AND FALSE"), "{malformed}");
    }

    fn item(id: &str, price: &str, on_sale: bool) -> Item {
        let (c, i) = id.split_once('-').unwrap();
        Item {
            id: id.into(),
            name: id.into(),
            thumbnail: String::new(),
            url: String::new(),
            category: NftCategory::Wearable,
            contract_address: c.into(),
            item_id: i.into(),
            rarity: "epic".into(),
            price: price.into(),
            available: 1,
            is_on_sale: on_sale,
            creator: String::new(),
            beneficiary: None,
            created_at: 0,
            updated_at: 0,
            reviewed_at: 0,
            sold_at: 0,
            data: ItemData::Wearable {
                wearable: WearableData {
                    body_shapes: vec![],
                    category: "hat".into(),
                    description: String::new(),
                    rarity: "epic".into(),
                    is_smart: false,
                },
            },
            network: Network::Matic,
            chain_id: ChainId::MaticMainnet,
            urn: String::new(),
            first_listed_at: None,
            picks: PicksCount::default(),
            utility: None,
            trade_id: None,
            trade_expires_at: None,
            trade_contract_address: None,
        }
    }

    #[test]
    fn trending_takes_the_most_sold_then_the_biggest_volume_and_only_what_is_on_sale() {
        let ids = ["0xa-1", "0xb-2", "0xc-3", "0xd-4"];
        let order: Vec<(String, String)> = ids
            .iter()
            .map(|id| {
                let (c, i) = id.split_once('-').unwrap();
                (c.to_string(), i.to_string())
            })
            .collect();
        let mut counts = HashMap::new();
        counts.insert(order[0].clone(), 5);
        counts.insert(order[1].clone(), 3);
        counts.insert(order[2].clone(), 1);
        counts.insert(order[3].clone(), 9);
        let fetched: HashMap<(String, String), Item> = [
            item("0xa-1", "10", true),
            item("0xb-2", "1000", true),
            item("0xc-3", "5", true),
            item("0xd-4", "1", false),
        ]
        .into_iter()
        .map(|it| ((it.contract_address.clone(), it.item_id.clone()), it))
        .collect();
        let out = select_trending(&order, &counts, fetched, 3);
        let mut ids: Vec<&str> = out.iter().map(|i| i.id.as_str()).collect();
        ids.sort();
        assert_eq!(
            ids,
            vec!["0xa-1", "0xb-2"],
            "one sales slot (0xa, 0xd is not on sale) and one volume slot (0xb: 1000x3)"
        );
        let v = serde_json::to_value(item("0xa-1", "10", true)).unwrap();
        assert!(v.get("firstListedAt").is_none() && v.get("tradeExpiresAt").is_none());
        assert_eq!(
            v["picks"],
            json!({ "count": 0 }),
            "the old crate's PicksCount, not the TypeScript server's {{count, itemId}}"
        );
        // The old crate's serializers (ports/items/mod.rs, ts(type = "number")): numbers, where
        // marketplace-api.decentraland.org emits strings.
        for key in [
            "available",
            "createdAt",
            "updatedAt",
            "reviewedAt",
            "soldAt",
            "chainId",
        ] {
            assert!(v[key].is_number(), "{key} is a number on the old wire: {v}");
        }
        assert!(v["price"].is_string() && v["itemId"].is_string(), "{v}");
        assert_eq!(v["tradeId"], serde_json::Value::Null);
        assert_eq!(v["category"], "wearable");
    }

    #[tokio::test]
    async fn a_store_mint_prices_its_credits_at_the_exact_rate() {
        // A 1 MANA store mint at $0.10 a MANA is $0.10: one credit. Bound through a
        // float, 0.1 is 0.100000000000000006 and the CEIL makes it two.
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let credits = |rate: String| {
            let pool = pool.clone();
            async move {
                let mut b = Builder::new();
                let rate_p = b.bind_string(rate);
                b.push(&format!(
                    "SELECT CEIL(1000000000000000000::numeric * {rate_p}::numeric / {USD_WEI_PER_CREDIT_SQL})::text"
                ));
                sqlx::query_scalar_with::<_, String, _>(sqlx::AssertSqlSafe(b.sql), b.args)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        let rate = ManaUsdRate::parse_usd_per_mana("0.1").unwrap();
        assert_eq!(credits(rate_to_numeric_string(rate)).await, "1");
        assert_eq!(
            credits(format!("{:.18}", 0.1_f64)).await,
            "2",
            "what the float bind charged"
        );
    }

    /// Every node of `plan`, and whether it runs again for each row of a
    /// loop around it: on a Nested Loop's inner side, or in a SubPlan.
    fn looped_nodes(
        plan: &serde_json::Value,
        looped: bool,
        out: &mut Vec<(serde_json::Value, bool)>,
    ) {
        out.push((plan.clone(), looped));
        let nested = plan["Node Type"] == "Nested Loop";
        for child in plan["Plans"].as_array().into_iter().flatten() {
            let relationship = &child["Parent Relationship"];
            let inner = (nested && relationship == "Inner") || relationship == "SubPlan";
            looped_nodes(child, looped || inner, out);
        }
    }

    /// A keyed read (`ids=`) reads its items' orders per item: handing it the
    /// winners is the caller's bug, which a debug build stops on.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a keyed read takes its items' orders per item")]
    fn a_keyed_read_is_never_handed_the_winners() {
        let pairs: Vec<(String, String)> = [
            ("id", "0x00000000000000000000000000000000000000aa-1"),
            ("sortBy", "cheapest"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .to_vec();
        let f = parse_filters(&pairs).unwrap();
        let catalog = parse_catalog_items_params(&pairs);
        let winners = ItemWinners(std::array::from_fn(|_| Vec::new()));
        let now = chrono::NaiveDate::from_ymd_opt(2000, 1, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let _ = build_items_query_over(
            &f,
            &ServedItems::mainnets(),
            Some("0.5"),
            Some(&catalog),
            now,
            None,
            false,
            ItemOffers::Winners(&winners),
        );
    }

    /// [`fetch_items`] runs a statement that joins the winners, and only
    /// that statement, with nested loops off: the transaction's own value is
    /// back after it, for the read's next statement.
    #[tokio::test]
    async fn only_the_winners_statements_run_without_nested_loops() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let winners = ItemWinners(std::array::from_fn(|_| Vec::new()));
        let setting = "SELECT current_setting('enable_nestloop') AS setting";
        // The transaction's own value, whichever it is, holds after each.
        for own in ["on", "off"] {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SELECT set_config('enable_nestloop', $1, true)")
                .bind(own)
                .execute(&mut *tx)
                .await
                .unwrap();
            for (offers, during) in [
                (ItemOffers::PerItem, own),
                (ItemOffers::Winners(&winners), "off"),
                (ItemOffers::PerItem, own),
            ] {
                let rows = fetch_items(&mut tx, (setting.to_owned(), Default::default()), offers)
                    .await
                    .unwrap();
                assert_eq!(rows[0].get::<String, _>("setting"), during, "own {own}");
                let after: String = sqlx::query_scalar(setting)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                assert_eq!(after, own, "own {own}");
            }
            tx.rollback().await.unwrap();
        }
    }

    /// With [`NESTED_LOOPS_OFF`], the winners join the grid's page and total
    /// by hash, in the plan made for their values (the one they get,
    /// [`fetch_items`]) and in a generic plan, which takes them for
    /// 10 rows: no plan reads a trade, and the winners' scan is never on a
    /// Nested Loop's inner side, where each item would scan them again.
    /// Without it, a generic plan does put them there on a page that walks
    /// an index to its LIMIT. 6,000 items over 60 collections and 700
    /// winners, analyzed, as a catalogue's shape.
    #[tokio::test]
    async fn the_items_grid_joins_its_winners_by_hash() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let address = "'0x' || lpad(to_hex(c), 40, '0')";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', {address}, 137, 'Collection ' || c, {address}, {address}, \
                 'urn:decentraland:matic:collections-v2:' || {address}, true, true, false, ARRAY['{minter}'], 0, 0, 0, now() \
             FROM generate_series(1, 60) c;
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, \
                 mirrored_at, search_is_collection_approved, search_is_store_minter) \
             SELECT 'matic', {address}, i, 137, CASE WHEN i % 7 = 0 THEN 'emote_v1' ELSE 'wearable_v2' END, \
                 'urn:decentraland:matic:collections-v2:' || {address} || ':' || i, {address}, 'common', 0, 10, \
                 CASE WHEN i % 5 = 0 THEN 0 ELSE 10 END, i * 1000000000000000::numeric, '', \
                 CASE WHEN i % 3 = 0 THEN 'Red Hat ' ELSE 'Shirt ' END || c || '-' || i, \
                 CASE WHEN i % 7 = 0 THEN 'dance' ELSE 'hat' END, c * 1000 + i, 0, 0, now(), true, i % 4 = 0 \
             FROM generate_series(1, 60) c, generate_series(0, 99) i;
             ANALYZE shop.items; ANALYZE shop.collections;",
            minter = super::super::listings::offchain_marketplace_v3(137).unwrap().address,
        )))
        .execute(&pool)
        .await
        .unwrap();
        let value = |column: usize, n: usize| match ITEM_TRADE_COLUMNS[column].0 {
            "network" => "matic".to_owned(),
            "contract_address_sent" => format!("0x{:040x}", n % 60 + 1),
            "item_id" => (n / 60).to_string(),
            "id" => format!("00000000-0000-4000-8000-{n:012x}"),
            "received_asset_type" => "2".to_owned(),
            "amount_received" => format!("{}", 1_000_000_000_000_000_000_u128 + n as u128),
            "created_at" => "2026-01-01 00:00:00".to_owned(),
            "expires_at" => "2027-01-01 00:00:00".to_owned(),
            other => format!("0x{:040x}", other.len()),
        };
        let winners = ItemWinners(std::array::from_fn(|column| {
            (0..700).map(|n| Some(value(column, n))).collect()
        }));
        let now = chrono::NaiveDate::from_ymd_opt(2026, 6, 1)
            .unwrap()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let mut nested_without = Vec::new();
        for query in [
            "first=48&sortBy=cheapest",
            "first=48&category=wearable&sortBy=most_expensive",
            "first=48&sortBy=newest&isOnSale=false",
            "first=48&sortBy=name&isOnSale=true",
            "first=48&sortBy=newest&minPriceCredits=1&maxPriceCredits=500",
            "first=48&sortBy=newest&maxPrice=5000000000000000000",
            "first=48&sortBy=newest&minPriceCredits=100000",
            "first=48&search=hat",
            "first=48&creator=0x0000000000000000000000000000000000000001&sortBy=cheapest",
        ] {
            let raw: Vec<(String, String)> = query
                .split('&')
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (k.to_owned(), v.to_owned())
                })
                .collect();
            let f = parse_filters(&raw).unwrap();
            let catalog = parse_catalog_items_params(&raw);
            assert!(
                reads_winners(&f, Some("0.5"), Some(&catalog), false),
                "{query}"
            );
            let counts: &[bool] = if reads_winners(&f, Some("0.5"), Some(&catalog), true) {
                &[false, true]
            } else {
                &[false]
            };
            for &count_only in counts {
                for off in [true, false] {
                    let setting = if off {
                        NESTED_LOOPS_OFF
                    } else {
                        "SET LOCAL enable_nestloop TO DEFAULT"
                    };
                    sqlx::query(setting).execute(&mut *tx).await.unwrap();
                    let (sql, args) = build_items_query_over(
                        &f,
                        &ServedItems::mainnets(),
                        Some("0.5"),
                        Some(&catalog),
                        now,
                        None,
                        count_only,
                        ItemOffers::Winners(&winners),
                    );
                    // Bound, the values are the plan's: a custom plan, as an
                    // unnamed statement gets on every request.
                    let custom: serde_json::Value = sqlx::query_scalar_with(
                        sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")),
                        args,
                    )
                    .persistent(false)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                    let generic: serde_json::Value = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                        "EXPLAIN (FORMAT JSON, GENERIC_PLAN) {sql}"
                    )))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap()
                    .get(0);
                    for (mode, plan) in [("custom", custom), ("generic", generic)] {
                        let mut nodes = Vec::new();
                        looped_nodes(&plan[0]["Plan"], false, &mut nodes);
                        let scans: Vec<_> = nodes
                            .iter()
                            .filter(|(node, _)| {
                                node["Node Type"] == "Function Scan" && node["Alias"] == "winners"
                            })
                            .collect();
                        let what = format!("{mode} plan, count {count_only}: {query}");
                        assert_eq!(scans.len(), 1, "{what}: {plan:#}");
                        assert!(
                            !nodes.iter().any(|(node, _)| node["Relation Name"]
                                .as_str()
                                .is_some_and(|r| r.starts_with("trade"))),
                            "{what}: {plan:#}"
                        );
                        if off {
                            assert!(
                                !scans[0].1,
                                "the winners rescanned per item; {what}: {plan:#}"
                            );
                        } else if scans[0].1 {
                            nested_without.push(what);
                        }
                    }
                }
            }
        }
        assert!(
            !nested_without.is_empty(),
            "no plan nests the winners with nested loops on. That is the planner's choice on this fixture, \
             not a regression: if a Postgres upgrade or new statistics now hash them unaided, the expected \
             follow-up is to drop NESTED_LOOPS_OFF from fetch_items after checking the dense and sparse \
             pages in METRICS.md, not to change this fixture until a plan nests again"
        );
    }

    /// The plans of the item and `ids` filters over a seeded catalogue: the
    /// statement `build_items_query` emits against the same statement with
    /// the filter it had before (`item_id::text`, the joined
    /// `contract-item` text). It prints the shared buffers and the indexes
    /// of each plan, with `items_contract_item_idx` and after dropping it,
    /// and fails unless the emitted plan seeks the item in that index, and
    /// in `items_pkey` without it, and returns the old statement's rows.
    ///
    /// Run it from `services/catalyst`, with `CATALYST_TEST_DATABASE_URL`
    /// set as for `make catalyst-test`:
    /// `cargo test -p catalyst-shop --lib -- --ignored --nocapture market::items::tests::item_filter_plans_benchmark`
    #[tokio::test]
    #[ignore = "benchmark"]
    async fn item_filter_plans_benchmark() {
        let Some(own) = crate::market::tests::support::OwnDb::create("items_item_bench").await
        else {
            return;
        };
        let pool = own.pool.clone();
        // 6,150 collections of two items each, 6,000 on Polygon and 150 on
        // Ethereum, in rows as wide as a catalogue item's.
        sqlx::raw_sql(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT CASE WHEN g <= 6000 THEN 'matic' ELSE 'ethereum' END, '0x' || lpad(to_hex(g), 40, '0'), \
                    CASE WHEN g <= 6000 THEN 137 ELSE 1 END, 'Bench ' || g, '0x00000000000000000000000000000000000000aa', \
                    '0x00000000000000000000000000000000000000aa', 'urn:bench:' || g, true, true, false, g, 0, 0, now() \
             FROM generate_series(1, 6150) g; \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT CASE WHEN g <= 6000 THEN 'matic' ELSE 'ethereum' END, '0x' || lpad(to_hex(g), 40, '0'), i, \
                    CASE WHEN g <= 6000 THEN 137 ELSE 1 END, 'wearable_v2', 'urn:bench:' || g || ':' || i, \
                    '0x00000000000000000000000000000000000000aa', 'common', 0, 10, 10, 0, repeat(md5(g::text), 40), \
                    'Item', 'hat', 2 * g + i, 0, 0, now() \
             FROM generate_series(1, 6150) g CROSS JOIN generate_series(0, 1) i; \
             ANALYZE shop.collections; ANALYZE shop.items",
        )
        .execute(&pool)
        .await
        .unwrap();
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let contract = |n: u32| format!("0x{n:040x}");
        let id = |n: u32, item: u32| format!("{}-{item}", contract(n));
        let ids = |list: &[String]| ItemFilters {
            ids: list.to_vec(),
            ..Default::default()
        };
        let any_form =
            "items.contract_address = ANY($3) AND items.item_id = ANY($4::text[]::numeric[])";
        let pair_form = "(items.contract_address, items.item_id) IN (SELECT k.c, k.i::numeric FROM unnest($3::text[], $4::text[]) AS k(c, i))";
        // The `ids` filter before this change, its array bind as a literal.
        let old_ids = |list: &[String]| {
            format!(
                "(items.contract_address || '-' || items.item_id::text) = ANY('{{{}}}'::text[])",
                list.join(",")
            )
        };
        let one_contract = [id(7, 0), id(7, 1)];
        let pair = [id(7, 0), id(4242, 1)];
        let ten: Vec<String> = (1..=10).map(|n| id(577 * n, n % 2)).collect();
        // (case, filters, the emitted filter, the filter before, items found)
        let cases = [
            (
                "contractAddress and itemId",
                ItemFilters {
                    contract_addresses: vec![contract(7)],
                    item_id: Some("1".into()),
                    ..Default::default()
                },
                "items.item_id = $4::numeric",
                "items.item_id::text = $4".to_string(),
                1,
            ),
            (
                "ids, two items of one contract",
                ids(&one_contract),
                any_form,
                old_ids(&one_contract),
                2,
            ),
            (
                "ids, two items of two contracts",
                ids(&pair),
                pair_form,
                old_ids(&pair),
                2,
            ),
            (
                "ids, ten items of ten contracts",
                ids(&ten),
                pair_form,
                old_ids(&ten),
                10,
            ),
        ];
        // The statement for `f`, or the one before this change when `old`
        // names the filter it had.
        let statement = |f: &ItemFilters, new: &str, old: Option<&str>| {
            let (sql, args) =
                build_items_query(f, &ServedItems::mainnets(), None, None, now, None, false);
            assert!(sql.contains(new), "{sql}");
            (old.map_or(sql.clone(), |old| sql.replace(new, old)), args)
        };
        // The second run's plan, the shared buffers of its top node (hit and
        // read) and the `shop.items` indexes it scans.
        async fn explain(
            conn: &mut sqlx::PgConnection,
            (sql, args): (String, sqlx::postgres::PgArguments),
        ) -> (Vec<String>, u64, Vec<String>) {
            let sql = format!("EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) {sql}");
            let mut lines: Vec<String> = Vec::new();
            for _ in 0..2 {
                lines = sqlx::query_scalar_with(sqlx::AssertSqlSafe(sql.clone()), args.clone())
                    .fetch_all(&mut *conn)
                    .await
                    .unwrap();
            }
            let buffers = lines
                .iter()
                .take_while(|l| !l.starts_with("Planning"))
                .find_map(|l| l.trim().strip_prefix("Buffers: shared "))
                .map(|l| {
                    l.split(',')
                        .next()
                        .unwrap_or_default()
                        .split(' ')
                        .filter_map(|t| t.strip_prefix("hit=").or(t.strip_prefix("read=")))
                        .map(|n| n.parse::<u64>().unwrap())
                        .sum()
                })
                .unwrap_or(0);
            let mut indexes: Vec<String> = Vec::new();
            for l in &lines {
                let name = l
                    .split_once(" using ")
                    .or(l.split_once("Bitmap Index Scan on "))
                    .and_then(|(_, rest)| rest.split_whitespace().next())
                    .filter(|n| n.starts_with("items_"));
                if let Some(name) = name.filter(|n| !indexes.iter().any(|i| i == n)) {
                    indexes.push(name.to_string());
                }
            }
            (lines, buffers, indexes)
        }
        async fn found(
            conn: &mut sqlx::PgConnection,
            (sql, args): (String, sqlx::postgres::PgArguments),
        ) -> Vec<String> {
            sqlx::query_scalar_with(
                sqlx::AssertSqlSafe(format!(
                    "SELECT r.contract_address || '-' || r.item_id::text FROM ({sql}) r"
                )),
                args,
            )
            .fetch_all(conn)
            .await
            .unwrap()
        }
        // Whether the plan seeks the item in `index`.
        let seeks_item = |plan: &[String], index: &str| {
            plan.windows(2).any(|w| {
                w[0].contains(index) && w[1].contains("Index Cond") && w[1].contains("item_id")
            })
        };
        let mut conn = pool.acquire().await.unwrap();
        let mut indexed = Vec::new();
        for (case, f, new, _, _) in &cases {
            let (plan, buffers, indexes) = explain(&mut conn, statement(f, new, None)).await;
            assert!(
                seeks_item(&plan, "items_contract_item_idx"),
                "{case}: {}",
                plan.join("\n")
            );
            indexed.push((buffers, indexes));
        }
        sqlx::raw_sql("DROP INDEX shop.items_contract_item_idx")
            .execute(&mut *conn)
            .await
            .unwrap();
        for ((case, f, new, old, items), (buffers, indexes)) in cases.iter().zip(indexed) {
            let (old_plan, old_buffers, old_indexes) =
                explain(&mut conn, statement(f, new, Some(old))).await;
            let (plan, plain_buffers, plain_indexes) =
                explain(&mut conn, statement(f, new, None)).await;
            // The old statement's buffers over `new`, in tenths.
            let ratio = |new: u64| {
                let tenths = (old_buffers * 10 + new / 2) / new.max(1);
                format!("{}.{}", tenths / 10, tenths % 10)
            };
            println!(
                "{case}: old {old_buffers} buffers {old_indexes:?}; new {plain_buffers} buffers {plain_indexes:?}, ratio {}; \
                 new with items_contract_item_idx {buffers} buffers {indexes:?}, ratio {}",
                ratio(plain_buffers),
                ratio(buffers),
            );
            assert!(
                seeks_item(&plan, "items_pkey"),
                "{case}: {}",
                plan.join("\n")
            );
            assert!(
                plain_buffers <= old_buffers,
                "{case}: old plan\n{}",
                old_plan.join("\n")
            );
            let rows = found(&mut conn, statement(f, new, None)).await;
            assert_eq!(rows.len(), *items, "{case}");
            assert_eq!(
                rows,
                found(&mut conn, statement(f, new, Some(old))).await,
                "{case}"
            );
        }
        drop(conn);
        own.drop().await;
    }
}
