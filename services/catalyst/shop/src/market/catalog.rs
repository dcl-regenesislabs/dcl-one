//! `GET /v1/catalog` and `GET /v2/catalog` over the admitted item catalogue.
//! Resale pages read the published legacy order book and NFT ownership
//! on the same snapshot as the item rows. V2 also reads backed off-chain
//! listings and mint offers at that snapshot's clock. Mint-only pages skip
//! the legacy book. Listing filters and sorts require the book and report
//! its named readiness error when unavailable. Ordinary pages can answer
//! from the item catalogue and populate legacy listing fields when the
//! book is published.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde::ser::{SerializeSeq, SerializeStruct, Serializer};
use sqlx::Arguments;
use sqlx::Row;
use sqlx::postgres::PgArguments;

use crate::shared::cache::TtlMap;

use super::catalogue::{self, CatalogueRead, Purpose};
use super::chain_walk::ChainNet;
use super::lists::{PickStats, picks_stats};
use super::mirrors::Mirror;
use super::nft_index::Catalogue;
use super::signed::optional_signer;
use super::wire::{
    ApiError, ChainId, MAX_PAGE_LIMIT, NETWORK_VALUES, NFT_CATEGORY_VALUES, Network, NftCategory,
    Params, clamp_first, clamp_skip,
};
use super::{MarketplaceState, SharedState};

pub const FRAGMENT_WEARABLE_V1: &str = "wearable_v1";
pub const FRAGMENT_WEARABLE_V2: &str = "wearable_v2";
pub const FRAGMENT_SMART_WEARABLE_V1: &str = "smart_wearable_v1";
pub const FRAGMENT_EMOTE_V1: &str = "emote_v1";
pub const WEARABLE_ITEM_TYPES: [&str; 3] = [
    FRAGMENT_WEARABLE_V1,
    FRAGMENT_WEARABLE_V2,
    FRAGMENT_SMART_WEARABLE_V1,
];

/// uint256 max: what the squid wrote into `price` for "no price set", and
/// the `LEAST` sentinel of the old price CASEs. It never reaches the wire:
/// `min_max_price_cases` maps it to NULL, so an item with no open leg
/// carries no `minPrice`/`minListingPrice` (production emits none either).
pub const MAX_NUMERIC_NUMBER: &str =
    "115792089237316195423570985008687907853269984665640564039457584007913129639935";

/// 2^216: a collection token id is `item_id << 216 | issued_id`, the rule
/// that gives an nft-order leg its item without an nft table.
pub use crate::shared::collections::ITEM_SHIFT as ITEM_ID_SHIFT;

/// The off-chain marketplace contracts of every version, mainnets and
/// testnets: a collection listing one of them as a minter is what the squid
/// flagged `search_is_marketplace_v3_minter`.
pub static OFFCHAIN_MARKETPLACE_MINTERS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut minters: Vec<&str> = super::trade_events::OFFCHAIN_MARKETPLACE_CHAINS
        .iter()
        .flat_map(|&chain| super::trade_events::deployments(chain))
        .map(|&(address, _, _)| address)
        .collect();
    minters.sort_unstable();
    minters.dedup();
    minters
});

pub const HEAD_CATEGORIES: [&str; 5] = ["eyebrows", "eyes", "facial_hair", "hair", "mouth"];
pub const ACCESSORY_CATEGORIES: [&str; 7] = [
    "earring", "eyewear", "hat", "helmet", "mask", "tiara", "top_head",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogSortBy {
    Newest,
    RecentlyListed,
    RecentlySold,
    Cheapest,
    MostExpensive,
    Suggested,
}

impl CatalogSortBy {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "newest" => Self::Newest,
            "recently_listed" => Self::RecentlyListed,
            "recently_sold" => Self::RecentlySold,
            "cheapest" => Self::Cheapest,
            "most_expensive" => Self::MostExpensive,
            "suggested" => Self::Suggested,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CatalogSortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CatalogFilters {
    pub first: Option<i64>,
    pub skip: Option<i64>,
    pub sort_by: Option<CatalogSortBy>,
    pub explicit_sort: bool,
    pub sort_direction: Option<CatalogSortDirection>,
    pub only_listing: bool,
    pub only_minting: bool,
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
    pub include_social_emotes: Option<bool>,
}

impl CatalogFilters {
    fn sorts_on_listings(&self) -> bool {
        matches!(
            self.sort_by,
            Some(
                CatalogSortBy::Cheapest
                    | CatalogSortBy::MostExpensive
                    | CatalogSortBy::RecentlyListed
            )
        )
    }

    fn has_listing_filters(&self) -> bool {
        self.only_listing
            || self.is_on_sale.is_some()
            || self.min_price.is_some()
            || self.max_price.is_some()
    }

    // Concrete lookups use the existing scoped query.
    fn can_rank_page(&self) -> bool {
        self.contract_addresses.is_empty()
            && self.ids.is_empty()
            && self.item_id.is_none()
            && clamp_skip(self.skip) <= MAX_PAGE_LIMIT - clamp_first(self.first, MAX_PAGE_LIMIT)
    }

    fn uses_price_prefix(&self) -> bool {
        self.sort_by == Some(CatalogSortBy::Cheapest)
            && !self.has_listing_filters()
            && self.can_rank_page()
    }

    fn listing_rank_sort(&self) -> Option<CatalogSortBy> {
        if !self.can_rank_page()
            || self.first.is_none_or(|first| first <= 0)
            || self.only_listing
            || self.only_minting
            || self.min_price.is_some()
            || self.max_price.is_some()
        {
            return None;
        }
        match (self.sort_by?, self.is_on_sale) {
            (sort @ CatalogSortBy::RecentlyListed, None | Some(true))
            | (sort @ (CatalogSortBy::Cheapest | CatalogSortBy::RecentlySold), Some(true)) => {
                Some(sort)
            }
            _ => None,
        }
    }

    fn needs_resales(&self) -> bool {
        !self.only_minting
            && (self.has_listing_filters() || (self.explicit_sort && self.sorts_on_listings()))
    }
}

const DEFAULT_PAGE_SIZE: i64 = 20;
pub const WEARABLE_CATEGORY_VALUES: &[&str] = &[
    "eyebrows",
    "eyes",
    "facial_hair",
    "hair",
    "body_shape",
    "mouth",
    "upper_body",
    "lower_body",
    "feet",
    "earring",
    "eyewear",
    "hat",
    "helmet",
    "mask",
    "tiara",
    "top_head",
    "skin",
    "hands_wear",
];
pub const EMOTE_CATEGORY_VALUES: &[&str] = &[
    "dance",
    "stunt",
    "greetings",
    "fun",
    "poses",
    "reactions",
    "horror",
    "miscellaneous",
];
pub const RARITY_VALUES: &[&str] = &[
    "unique",
    "mythic",
    "exotic",
    "legendary",
    "epic",
    "rare",
    "uncommon",
    "common",
];
pub const GENDER_VALUES: &[&str] = &["male", "female", "unisex"];
pub const EMOTE_PLAY_MODE_VALUES: &[&str] = &["simple", "loop"];
pub const EMOTE_OUTCOME_VALUES: &[&str] = &["so", "mo", "ro"];
const SORT_BY_VALUES: &[&str] = &[
    "newest",
    "recently_sold",
    "cheapest",
    "most_expensive",
    "recently_listed",
    "suggested",
];

pub fn parse_catalog_filters(pairs: &[(String, String)]) -> Result<CatalogFilters, ApiError> {
    let p = Params::new(pairs);
    let is_on_sale = if p.get_boolean("isOnSale") {
        Some(p.get_string("isOnSale", None).as_deref() == Some("true"))
    } else {
        None
    };
    Ok(CatalogFilters {
        first: Some(p.get_integer("first").unwrap_or(DEFAULT_PAGE_SIZE)),
        skip: Some(p.get_integer("skip").unwrap_or(0)),
        sort_by: p
            .get_value("sortBy", SORT_BY_VALUES, Some("cheapest"))
            .and_then(|s| CatalogSortBy::parse(&s)),
        explicit_sort: p.get_value("sortBy", SORT_BY_VALUES, None).is_some(),
        sort_direction: p
            .get_value("sortDirection", &["asc", "desc"], Some("asc"))
            .map(|s| {
                if s == "desc" {
                    CatalogSortDirection::Desc
                } else {
                    CatalogSortDirection::Asc
                }
            }),
        only_listing: p.get_boolean("onlyListing"),
        only_minting: p.get_boolean("onlyMinting"),
        category: p
            .get_value("category", NFT_CATEGORY_VALUES, None)
            .and_then(|s| NftCategory::parse(&s)),
        creator: p.get_list("creator", &[]),
        is_sold_out: p.get_boolean("isSoldOut"),
        is_on_sale,
        search: p.get_string("search", None),
        is_wearable_head: p.get_boolean("isWearableHead"),
        is_wearable_accessory: p.get_boolean("isWearableAccessory"),
        is_wearable_smart: p.get_boolean("isWearableSmart"),
        wearable_category: p.get_value("wearableCategory", WEARABLE_CATEGORY_VALUES, None),
        rarities: p.get_list("rarity", RARITY_VALUES),
        wearable_genders: p.get_list("wearableGender", GENDER_VALUES),
        emote_category: p.get_value("emoteCategory", EMOTE_CATEGORY_VALUES, None),
        emote_genders: p.get_list("emoteGender", GENDER_VALUES),
        emote_play_mode: p.get_list("emotePlayMode", EMOTE_PLAY_MODE_VALUES),
        emote_has_geometry: p.get_boolean("emoteHasGeometry"),
        emote_has_sound: p.get_boolean("emoteHasSound"),
        emote_outcome_type: p.get_value("emoteOutcomeType", EMOTE_OUTCOME_VALUES, None),
        contract_addresses: p.get_address_list("contractAddress", false),
        item_id: p.get_string("itemId", None),
        network: p
            .get_value("network", NETWORK_VALUES, None)
            .and_then(|s| Network::parse(&s)),
        max_price: super::items::parse_price_param(&p, "maxPrice")?,
        min_price: super::items::parse_price_param(&p, "minPrice")?,
        urns: p.get_list("urn", &[]),
        ids: p.get_list("id", &[]),
        include_social_emotes: Some(
            p.get_string("includeSocialEmotes", None).as_deref() != Some("false"),
        ),
    })
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct WearableData {
    pub description: Option<String>,
    pub category: Option<String>,
    #[serde(rename = "bodyShapes")]
    pub body_shapes: Vec<String>,
    pub rarity: String,
    #[serde(rename = "isSmart")]
    pub is_smart: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(untagged)]
pub enum ItemData {
    Wearable { wearable: WearableData },
    Emote { emote: serde_json::Value },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct CatalogItem {
    pub id: String,
    pub beneficiary: Option<String>,
    #[serde(rename = "itemId")]
    pub item_id: String,
    pub name: String,
    pub thumbnail: String,
    pub url: String,
    pub urn: String,
    pub category: &'static str,
    #[serde(rename = "contractAddress")]
    pub contract_address: String,
    pub rarity: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub available: i64,
    #[serde(rename = "isOnSale")]
    pub is_on_sale: bool,
    /// Present iff the price came from an open v3 item trade (marketplace-server #387).
    #[serde(rename = "tradeId", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub trade_id: Option<String>,
    pub creator: String,
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub data: ItemData,
    pub network: Network,
    #[serde(rename = "chainId")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    pub price: String,
    #[serde(rename = "createdAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
    #[serde(rename = "reviewedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub reviewed_at: i64,
    #[serde(rename = "firstListedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub first_listed_at: Option<i64>,
    #[serde(rename = "soldAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub sold_at: i64,
    #[serde(rename = "minPrice", skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub min_price: Option<String>,
    #[serde(rename = "maxListingPrice")]
    pub max_listing_price: Option<String>,
    #[serde(rename = "minListingPrice")]
    pub min_listing_price: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub listings: Option<i64>,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub owners: Option<i64>,
    pub picks: Option<PickStats>,
}

/// `{"data": [...], "total": N}` with the caller's picks folded in; only the
/// items carrying picks are cloned off the cached page.
pub struct CatalogPage {
    page: Arc<(Vec<CatalogItem>, i64)>,
    picks: Vec<Option<PickStats>>,
}

impl Serialize for CatalogPage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct Data<'a>(&'a CatalogPage);
        impl Serialize for Data<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let items = &self.0.page.0;
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for (item, pick) in items.iter().zip(&self.0.picks) {
                    if pick.is_none() && item.picks.is_none() {
                        seq.serialize_element(item)?;
                    } else {
                        let mut owned = item.clone();
                        owned.picks = pick.clone();
                        seq.serialize_element(&owned)?;
                    }
                }
                seq.end()
            }
        }
        let mut s = serializer.serialize_struct("DataTotal", 2)?;
        s.serialize_field("data", &Data(self))?;
        s.serialize_field("total", &self.page.1)?;
        s.end()
    }
}

type Page = Arc<(Vec<CatalogItem>, i64)>;

type BookCopy = Vec<(String, i64, chrono::NaiveDateTime, Option<i64>)>;
type CatalogPageKey = (CatalogFilters, String, Option<BookCopy>);

/// V1 pages keyed by filters, the catalogue and the book's publication
/// and expiry interval. Anonymous pick stats are keyed by the page's ids.
/// Both use `MARKETPLACE_CATALOG_CACHE_TTL_SECS` (0 disables).
pub struct Cache {
    enabled: bool,
    pages: TtlMap<CatalogPageKey, Page>,
    picks: TtlMap<Vec<String>, (i64, Arc<Vec<PickStats>>)>,
    picks_revision: std::sync::atomic::AtomicI64,
}

const CACHE_ENTRIES: usize = 256;

impl Cache {
    pub fn new(ttl: Duration) -> Self {
        let ttl_or_min = if ttl.is_zero() {
            Duration::from_secs(1)
        } else {
            ttl
        };
        Self {
            enabled: !ttl.is_zero(),
            pages: TtlMap::bounded(ttl_or_min, CACHE_ENTRIES),
            picks: TtlMap::bounded(ttl_or_min, CACHE_ENTRIES),
            picks_revision: std::sync::atomic::AtomicI64::new(0),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// A local pick write happened: every cached page's counts are stale.
    pub fn invalidate(&self) {
        self.pages.clear();
        self.picks.clear();
    }

    /// A page read through the caller's catalogue read, which only the
    /// fetching request keeps
    /// ([`crate::shared::cache::TtlMap::get_or_fetch_holding_shared`]); a
    /// failed read's answer reaches every request that waited on it
    /// ([`super::readers::shared_response_holding`]).
    async fn page_or_fetch_holding<F>(
        &self,
        key: CatalogPageKey,
        held: &mut Option<CatalogueRead>,
        fetch: F,
    ) -> Result<Option<Page>, Response>
    where
        F: AsyncFnOnce(&mut CatalogueRead) -> Result<Page, Response>,
    {
        if !self.enabled {
            let read = held.as_mut().expect("a request holds its read");
            return fetch(read).await.map(Some);
        }
        super::readers::shared_response_holding(&self.pages, key, held, fetch).await
    }

    async fn picks_or_fetch<F, Fut>(
        &self,
        ids: Vec<String>,
        fetch: F,
    ) -> Result<Arc<Vec<PickStats>>, ApiError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<Arc<Vec<PickStats>>, ApiError>>,
    {
        if !self.enabled {
            return fetch().await;
        }
        if let Some((revision, hit)) = self.picks.get_fresh(&ids)
            && revision
                == self
                    .picks_revision
                    .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(hit);
        }
        let refreshed = tokio::time::timeout(
            Duration::from_secs(5),
            self.picks.get_or_fetch_shared_if(
                ids.clone(),
                |(revision, _)| {
                    *revision
                        == self
                            .picks_revision
                            .load(std::sync::atomic::Ordering::Acquire)
                },
                || async {
                    let revision = self
                        .picks_revision
                        .load(std::sync::atomic::Ordering::Acquire);
                    fetch().await.map(|value| (revision, value))
                },
            ),
        )
        .await
        .unwrap_or_else(|_| Err(ApiError::internal("pick display refresh timed out")))
        .map(|(_, value)| value);
        match refreshed {
            Ok(value) => Ok(value),
            Err(error) => self
                .picks
                .get_stale(&ids)
                .map(|(_, value)| value)
                .ok_or(error),
        }
    }

    async fn reload_picks(&self, pool: &sqlx::PgPool) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let revision: i64 = tokio::time::timeout(
            Duration::from_secs(5),
            sqlx::query_scalar(
                "SELECT COALESCE((SELECT revision FROM shop.picks_revision WHERE singleton), 0)",
            )
            .fetch_one(pool),
        )
        .await??;
        self.picks_revision
            .store(revision, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

pub(crate) fn spawn_picks_reload(state: &Arc<MarketplaceState>, jobs: &crate::jobs::Jobs) {
    let state = state.clone();
    jobs.spawn_periodic(
        "catalogue-picks-reload",
        crate::jobs::PeriodicCfg::every(Duration::from_secs(5)).after_first_interval(),
        move |_ctx| {
            let state = state.clone();
            async move { state.catalog_cache.reload_picks(&state.pool).await }
        },
    );
}

pub struct Builder {
    pub sql: String,
    pub args: PgArguments,
    next_index: usize,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    pub fn new() -> Self {
        Self {
            sql: String::new(),
            args: PgArguments::default(),
            next_index: 1,
        }
    }
    pub fn push(&mut self, s: &str) -> &mut Self {
        self.sql.push_str(s);
        self
    }
    pub fn bind_string(&mut self, v: String) -> String {
        self.args.add(v).expect("add string arg");
        self.placeholder()
    }
    pub fn bind_strings(&mut self, v: &[String]) -> String {
        self.bind_text_array(v)
    }
    /// A `text[]` whose elements may be NULL.
    pub fn bind_opt_strings(&mut self, v: &[Option<String>]) -> String {
        self.bind_text_array(v)
    }
    fn bind_text_array<T: Clone>(&mut self, v: &[T]) -> String
    where
        Vec<T>: for<'q> sqlx::Encode<'q, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        self.args.add(v.to_vec()).expect("add string[] arg");
        self.placeholder()
    }
    pub fn bind_bool(&mut self, v: bool) -> String {
        self.args.add(v).expect("add bool arg");
        self.placeholder()
    }
    pub fn bind_i64(&mut self, v: i64) -> String {
        self.args.add(v).expect("add i64 arg");
        self.placeholder()
    }
    pub fn bind_time(&mut self, v: chrono::NaiveDateTime) -> String {
        self.args.add(v).expect("add timestamp arg");
        self.placeholder()
    }
    pub fn bind_opt_time(&mut self, v: Option<chrono::NaiveDateTime>) -> String {
        self.args.add(v).expect("add timestamp arg");
        self.placeholder()
    }
    fn placeholder(&mut self) -> String {
        let p = format!("${}", self.next_index);
        self.next_index += 1;
        p
    }
}

/// The chains this node's trade readers serve, installed once by the binary.
static SERVED: std::sync::OnceLock<(i64, i64)> = std::sync::OnceLock::new();

/// Installs the served chains (`MARKETPLACE_INDEX_CHAIN_ID_*`) for the
/// process; the first call wins. Without it the readers serve mainnet (1, 137).
pub fn install_served_chains(indexes: &super::chain_walk::IndexSettings) {
    use super::chain_walk::ChainNet;
    let _ = SERVED.set((
        indexes.chain_id(ChainNet::Ethereum),
        indexes.chain_id(ChainNet::Matic),
    ));
}

/// Whether this process installed its served chains ([`install_served_chains`]).
pub fn served_chains_installed() -> bool {
    SERVED.get().is_some()
}

/// `(ethereum, matic)`.
pub fn served_chains() -> (i64, i64) {
    SERVED.get().copied().unwrap_or((1, 137))
}

/// `alias`'s trade is on the chain this node serves for its network.
pub fn served_chain_sql(alias: &str) -> String {
    let (eth, matic) = served_chains();
    format!(
        "{alias}.chain_id = CASE lower({alias}.network) WHEN 'ethereum' THEN {eth} ELSE {matic} END"
    )
}

/// `alias`'s trade is one this node serves: on its chain for the network, and
/// an item order only when the item's creator signed it.
pub fn served_trade_sql(alias: &str) -> String {
    format!(
        "{served} AND ({alias}.type <> 'public_item_order' OR EXISTS ( \
           SELECT 1 FROM shop.trade_assets sa \
           JOIN shop.trade_assets_item si ON si.asset_id = sa.id \
           JOIN shop.items ci ON ci.network = lower({alias}.network) \
             AND ci.contract_address = lower(sa.contract_address) AND ci.item_id = {item_num} \
           WHERE sa.trade_id = {alias}.id AND sa.direction = 'sent' AND lower(ci.creator) = lower({alias}.signer)))",
        served = served_chain_sql(alias),
        item_num = uint_or_null("si.item_id"),
    )
}

/// `expr` (a stored token or item id, text) as numeric, NULL when it is not
/// a canonical decimal (`listings::is_canonical_uint`). The CASE keeps one
/// malformed row from failing the whole read with a cast error, whatever
/// order the planner evaluates the predicates in.
pub fn uint_or_null(expr: &str) -> String {
    format!("(CASE WHEN {expr} ~ '^(0|[1-9][0-9]{{0,77}})$' THEN {expr}::numeric END)")
}

/// Prove the NFT owner against the cursor's published fold. Testnet
/// collections require an active watch. The mainnets and the Ethereum NAME
/// registrar have fixed coverage. The aliases are trusted query fragments.
pub(super) fn nft_owner_at_fold_sql(nft: &str, cursor: &str) -> String {
    nft_owner_at_fold_with_tail_sql(nft, cursor, false)
}

const POLYGON_TRANSFER_TAIL_LIMIT: i32 = 1_024;

fn nft_owner_at_fold_with_tail_sql(nft: &str, cursor: &str, polygon_tail: bool) -> String {
    let tail = if polygon_tail {
        TransferTail::Polygon
    } else {
        TransferTail::PerToken
    };
    nft_owner_at_fold_tail_sql(nft, cursor, tail)
}

/// How a read proves no transfer of a token past the published fold.
#[derive(Clone, Copy)]
enum TransferTail {
    /// A probe of the token's events (`nft_event_token_idx`).
    PerToken,
    /// The Polygon tail read once (`polygon_transfer_tail`), per token over
    /// its limit.
    Polygon,
    /// Each network's tail read once (`trade_listing_nft_tail`, with the
    /// networks over the limit in `trade_listing_nft_tail_full`), per token
    /// on a network over its limit.
    Listing,
}

fn nft_owner_at_fold_tail_sql(nft: &str, cursor: &str, tail: TransferTail) -> String {
    let per_token = format!(
        "NOT EXISTS (
            SELECT FROM shop.nft_event e
            WHERE e.network = {nft}.network AND e.contract_address = {nft}.contract_address
              AND e.token_id = {nft}.token_id AND e.kind = 'transfer'
              AND e.block_number > {cursor}.folded_block
        )"
    );
    // If the probe hit its limit, use the complete per-token proof. A
    // partial tail can miss an earlier transfer above the published fold.
    let no_transfer = match tail {
        TransferTail::PerToken => per_token,
        TransferTail::Polygon => format!(
            "CASE WHEN EXISTS (SELECT FROM polygon_transfer_tail OFFSET {POLYGON_TRANSFER_TAIL_LIMIT})
             THEN {per_token}
             ELSE ({nft}.contract_address, {nft}.token_id) NOT IN (
                 SELECT e.contract_address, e.token_id FROM polygon_transfer_tail e WHERE e.kind = 'transfer'
             ) END"
        ),
        TransferTail::Listing => format!(
            "CASE WHEN {nft}.network IN (SELECT network FROM trade_listing_nft_tail_full)
             THEN {per_token}
             ELSE ({nft}.network, {nft}.contract_address, {nft}.token_id) NOT IN (
                 SELECT e.network, e.contract_address, e.token_id FROM trade_listing_nft_tail e WHERE e.kind = 'transfer'
             ) END"
        ),
    };
    format!(
        "({nft}.transferred_block <= {cursor}.folded_block
          AND ({cursor}.chain_id IN ({ethereum}, {polygon})
            OR ({cursor}.network = 'ethereum' AND {nft}.contract_address = '{registrar}')
            OR EXISTS (
                SELECT FROM shop.nft_contract watched
                JOIN shop.collections active ON active.network = watched.network
                   AND active.contract_address = watched.contract_address
                WHERE watched.network = {nft}.network AND watched.contract_address = {nft}.contract_address
                  AND active.chain_id = {cursor}.chain_id AND active.testnet_verified
            )
          )
          AND {no_transfer}
          AND NOT EXISTS (
              SELECT FROM shop.nft_contract watched
              WHERE watched.network = {nft}.network AND watched.contract_address = {nft}.contract_address
                AND (watched.refold_owed OR ({backfill_pending}))
          ))",
        ethereum = ChainNet::Ethereum.chain_id(),
        polygon = ChainNet::Matic.chain_id(),
        registrar = super::nft_index::Catalogue::Testnet.registrar(),
        backfill_pending = super::nft_index::BACKFILL_PENDING_SQL,
    )
}

pub(super) fn land_owner_at_fold_sql(right: &str, folded_block: &str) -> String {
    format!(
        "({right}.updated_block <= {folded_block}
          AND NOT EXISTS (
              SELECT FROM land_authz.authz_event e
              WHERE e.token_address = {right}.token_address AND e.token_id = {right}.token_id
                AND e.kind = 'transfer' AND e.block_number > {folded_block}
          ))"
    )
}

/// The LAND and Estate registries of both Ethereum chains, as a SQL list.
pub(super) fn land_registries_sql() -> String {
    use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA};
    format!(
        "('{}', '{}', '{}', '{}')",
        LAND_MAINNET.land_registry,
        LAND_MAINNET.estate_registry,
        LAND_SEPOLIA.land_registry,
        LAND_SEPOLIA.estate_registry
    )
}

/// The sent ERC-721 (`sent_contract`, token `token_num`) is proven by the
/// LAND/Estate fold: its signer (`t.signer`) owns it at the published fold.
/// With `fresh`, that fold was published within the readiness window of
/// `now_p`; without, the reader applies the window (the LAND listing
/// projection's decision, `land_listing`).
fn land_backed_sql(
    now_p: &str,
    sent_contract: &str,
    token_num: &str,
    eth: i64,
    fresh: bool,
) -> String {
    use super::chain_walk::{MAX_CLOCK_SKEW, READY_WINDOW};
    use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA};
    let land = if eth == 11_155_111 {
        LAND_SEPOLIA
    } else {
        LAND_MAINNET
    };
    format!(
        "EXISTS (
              SELECT FROM land_authz.index_cursor c
              JOIN land_authz.token_right n ON n.token_address = {sent_contract}
                   AND n.token_id = {token_num}
              WHERE c.network = '{land_network}'
                AND c.land_registry = '{land_registry}' AND c.estate_registry = '{estate_registry}'
                AND {sent_contract} IN (c.land_registry, c.estate_registry)
                AND c.full_replay_started AND c.folded_block IS NOT NULL{fresh}
                AND n.owner = lower(t.signer) AND {land_owner_at_fold}
          )",
        land_owner_at_fold = land_owner_at_fold_sql("n", "c.folded_block"),
        fresh = if fresh {
            format!(
                "
                AND c.folded_at BETWEEN {now_p} - interval '{window} seconds'
                                    AND {now_p} + interval '{skew} seconds'",
                window = READY_WINDOW.num_seconds(),
                skew = MAX_CLOCK_SKEW.num_seconds(),
            )
        } else {
            String::new()
        },
        land_network = land.network,
        land_registry = land.land_registry,
        estate_registry = land.estate_registry,
    )
}

/// Ownership of the sent ERC-721 in the same snapshot as the trade verdict;
/// `fresh` as in [`land_backed_sql`].
fn nft_trade_backed_sql(now_p: &str, token_num: &str, eth: i64, matic: i64, fresh: bool) -> String {
    let nft_ready = crate::chain_index::catalogue::published_sql_on("c", now_p, eth, matic);
    format!(
        "(sent.asset_type = 3 AND {token_num} IS NOT NULL
          AND NOT EXISTS (
              SELECT FROM shop.trade_assets other
              WHERE other.trade_id = t.id AND other.direction = 'sent' AND other.id <> sent.id
          )
          AND CASE WHEN lower(t.network) = 'ethereum' AND sent.contract_address IN {land_registries}
          THEN {land_backed} ELSE EXISTS (
              SELECT FROM shop.chain_cursor c
              JOIN shop.nft n ON n.network = c.network AND n.contract_address = sent.contract_address
                   AND n.token_id = {token_num}
              WHERE c.indexer = 'nft' AND c.network = lower(t.network) AND {nft_ready}
                AND n.owner = lower(t.signer) AND {nft_owner_at_fold}
          ) END)",
        land_registries = land_registries_sql(),
        land_backed = land_backed_sql(now_p, "sent.contract_address", token_num, eth, fresh),
        nft_owner_at_fold = nft_owner_at_fold_sql("n", "c"),
    )
}

/// [`nft_trade_backed_sql`] over a listing-legs row `t`
/// (`shop.trade_listing_legs`): the static clauses held when the row was
/// built, and the NFT row is the leg's copy of `shop.nft` (present, owner,
/// transferred block), read against the published fold on this snapshot with
/// each network's tail read once; `fresh` as in [`land_backed_sql`].
pub(super) fn nft_leg_backed_sql(now_p: &str, eth: i64, matic: i64, fresh: bool) -> String {
    let nft_ready = crate::chain_index::catalogue::published_sql_on("c", now_p, eth, matic);
    format!(
        "(CASE WHEN t.land_branch
          THEN {land_backed} ELSE EXISTS (
              SELECT FROM shop.chain_cursor c
              CROSS JOIN LATERAL (SELECT t.network_key AS network, t.contract_address_sent AS contract_address,
                                         t.token_num AS token_id, t.nft_transferred_block AS transferred_block) n
              WHERE c.indexer = 'nft' AND c.network = t.network_key AND {nft_ready}
                AND t.nft_present AND t.nft_owner = lower(t.signer) AND {nft_owner_at_fold}
          ) END)",
        land_backed = land_backed_sql(now_p, "t.contract_address_sent", "t.token_num", eth, fresh),
        nft_owner_at_fold = nft_owner_at_fold_tail_sql("n", "c", TransferTail::Listing),
    )
}

/// An item order of `t` (sending `sent_contract`'s item `item_num`) is
/// signed by the item's creator and sold through one of the collection's
/// minters, on the trade's chain (testnets: verified collections only).
fn item_order_checks_sql(sent_contract: &str, item_num: &str) -> String {
    use super::chain_walk::ChainNet;
    let mainnet = format!(
        "t.chain_id IN ({}, {})",
        ChainNet::Ethereum.chain_id(),
        ChainNet::Matic.chain_id()
    );
    format!(
        "(t.type <> 'public_item_order' OR EXISTS ( \
               SELECT 1 FROM shop.items ci \
               WHERE ci.network = lower(t.network) AND ci.contract_address = lower({sent_contract}) \
                 AND ci.chain_id = t.chain_id AND ({mainnet} OR ci.testnet_verified) \
                 AND ci.item_id = {item_num} AND lower(ci.creator) = lower(t.signer))) \
         AND (t.type <> 'public_item_order' OR EXISTS ( \
               SELECT 1 FROM shop.collections mc \
               WHERE mc.network = lower(t.network) AND mc.contract_address = lower({sent_contract}) \
                 AND mc.chain_id = t.chain_id AND ({mainnet} OR mc.testnet_verified) \
                 AND lower(t.contract) = ANY(mc.minters)))"
    )
}

/// `unified_trades`: the open off-chain listings of `shop.trades` as
/// one row per trade with its sent asset resolved to `(contract, item_id,
/// token_id)` and its received amount, asset type and token contract. Open = effective, not expired at
/// `now_p` (a bound timestamp, never `now()`), not in `trade_cancellations`,
/// and listable on chain (`trade_events::listable_on_cursors_sql` over the
/// statement's `unified_trade_cursors`: its
/// network's trade-events index is current and no verdict sold, cancelled
/// or left it unverifiable; a trade of a network whose index is behind is
/// left out, never listed on a stale verdict); and counted at
/// `since_p` (a bound nullable timestamp, `trades::mirrored_since`). An item
/// order also needs its creator's signature and its marketplace among the
/// collection's minters. An NFT order needs current ownership evidence
/// for its signer from the published NFT or LAND/Estate fold.
pub fn unified_trades_cte(now_p: &str, since_p: &str) -> String {
    unified_trades_cte_of(now_p, since_p, None)
}

/// [`unified_trades_cte`]; with `contracts_p` (a `text[]` parameter or
/// expression), only the trades that sell from those contracts, as a
/// semi-join that stays hashed whatever the array's length.
pub fn unified_trades_cte_of(now_p: &str, since_p: &str, contracts_p: Option<&str>) -> String {
    unified_trades_cte_for_listing(now_p, since_p, contracts_p, None, None)
}

/// The trade kinds a listing type reads.
fn trade_kind_sql(listing_type: Option<super::shop::ShopListingType>) -> &'static str {
    use super::shop::ShopListingType;
    match listing_type {
        Some(ShopListingType::Primary) => "t.type = 'public_item_order'",
        Some(ShopListingType::Secondary) => "t.type = 'public_nft_order'",
        None => "t.type IN ('public_item_order', 'public_nft_order')",
    }
}

/// What a read takes of `unified_trades` from the trades of one kind
/// (`Primary`: item orders, `Secondary`: NFT orders): a predicate over the
/// trade `t` and its received asset `recv`.
pub(super) type TradeReads<'a> = &'a dyn Fn(super::shop::ShopListingType) -> String;

/// Item keys a read is restricted to, as three bound `text[]` parameters of
/// one length: each key's network (`shop.items.network`), contract and
/// canonical item ID (`0` or `[1-9][0-9]{0,77}`, as `numeric::text` spells
/// it). `unified_trades` then holds no item order and no listing leg of
/// another item. Its rows remain a superset of the keys' rows: a read that
/// keeps only the keys' items answers the same.
#[derive(Clone, Copy, Debug)]
pub(super) struct ItemKeysSql<'a> {
    pub networks: &'a str,
    pub contracts: &'a str,
    pub items: &'a str,
}

impl ItemKeysSql<'_> {
    /// The sent assets of the keys' item orders, on any network (a
    /// superset), through `trade_assets_item_contract_item_idx`, whose
    /// partial predicate the regex repeats so that the planner can use it.
    fn sent_item_assets(&self) -> String {
        format!(
            "SELECT ai.asset_id FROM unnest({c}::text[], {i}::text[]) k(contract_address, item_id) \
             JOIN shop.trade_assets_item ai ON ai.contract_address = k.contract_address AND ai.item_id = k.item_id \
             AND ai.item_id ~ '^(0|[1-9][0-9]{{0,77}})$'",
            c = self.contracts,
            i = self.items,
        )
    }

    /// A listing leg (`l`) of one of the keys, through
    /// `trade_listing_legs_read_item`.
    fn legs_predicate(&self) -> String {
        format!(
            "(lower(l.network), l.contract_address_sent, l.item_id) IN (\
             SELECT k.network, k.contract_address, k.item_id::numeric \
             FROM unnest({n}::text[], {c}::text[], {i}::text[]) k(network, contract_address, item_id))",
            n = self.networks,
            c = self.contracts,
            i = self.items,
        )
    }
}

/// The CTE of `unified_trades` holding the `trade_events` cursors its
/// listable check reads (`trade_events::trade_cursors_sql`), read once per
/// statement rather than once per trade.
const TRADE_CURSORS: &str = "unified_trade_cursors";

pub(super) fn trade_cursors_cte_sql(now_p: &str) -> String {
    format!(
        "{TRADE_CURSORS} AS MATERIALIZED ({})",
        super::trade_events::trade_cursors_sql(now_p)
    )
}

/// When `unified_trades` is decided.
#[derive(Clone, Copy)]
pub(super) enum TradeTime<'a> {
    /// At the bound clock `now` (a timestamp) with the trades floor `since`
    /// (`trades::mirrored_since`): every clause, as every read applies it.
    Live { now: &'a str, since: &'a str },
    /// The LAND listing projection's decision (`land_listing`): expiry at
    /// `cutoff`, and neither `effective_since`, the trades floor nor the
    /// LAND fold's freshness, which its reader applies. The listable check
    /// runs on the build cursor ([`build_cursors_cte_sql`]). Each row also
    /// carries its legs' ids, those inputs and its verdict's height.
    Decision { cutoff: &'a str },
    /// The item offers' decision (`item_offer`): a [`Self::Decision`] whose
    /// NFT orders keep only their static clauses (one ERC-721 sent, a
    /// parseable token, off the LAND branch), and carry the token's
    /// `shop.nft` facts (`token_num`, `nft_present`, `nft_owner`,
    /// `nft_transferred_block`) for the reader to verify: no ownership,
    /// NFT cursor, fold, tail or `land_authz` is read.
    ItemDecision { cutoff: &'a str },
}

impl TradeTime<'_> {
    /// The clock the fragments that keep one read: `now`, or `cutoff`
    /// (where only the non-LAND branch reads it, which a decision's LAND
    /// scope never reaches).
    fn clock(&self) -> &str {
        match self {
            Self::Live { now, .. } => now,
            Self::Decision { cutoff } | Self::ItemDecision { cutoff } => cutoff,
        }
    }

    fn live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }

    fn item_decision(&self) -> bool {
        matches!(self, Self::ItemDecision { .. })
    }

    /// The trade `t` is open: not expired and effective (live), or not
    /// expired at the cutoff (a decision).
    fn open_sql(&self) -> String {
        match self {
            Self::Live { now, .. } => {
                format!("t.expires_at > {now} AND t.effective_since <= {now}")
            }
            Self::Decision { cutoff } | Self::ItemDecision { cutoff } => {
                format!("t.expires_at > {cutoff}")
            }
        }
    }

    /// The trades floor on `t`, or TRUE for a decision.
    fn counted_sql(&self) -> String {
        match self {
            Self::Live { since, .. } => super::trades::counted_sql("t.", since),
            Self::Decision { .. } | Self::ItemDecision { .. } => "TRUE".to_string(),
        }
    }

    /// A decision's extra columns, after the live row's: the sent and
    /// received legs' ids (`sent`, `recv`), the clock inputs and the
    /// verdict's height; for the item offers' decision, then `nft`, the
    /// token columns of the arm ([`Self::ItemDecision`]).
    fn decision_columns(&self, sent: &str, recv: &str, nft: &str) -> String {
        if self.live() {
            return String::new();
        }
        let nft = if self.item_decision() {
            format!(", {nft}")
        } else {
            String::new()
        };
        format!(
            ", {sent} AS sent_asset_id, {recv} AS received_asset_id, t.effective_since, t.mirrored_from, t.mirrored_at, \
             (SELECT s.folded_block FROM shop.trade_chain_state s WHERE s.trade_id = t.id) AS verdict_block{nft}"
        )
    }
}

/// An NFT order's static clauses on the live join (`sent`, its token
/// `token_num`): [`nft_trade_backed_sql`] without the ownership proof, and
/// off the LAND branch. The item offers' decision ([`TradeTime::ItemDecision`]).
fn nft_trade_static_sql(token_num: &str) -> String {
    format!(
        "(sent.asset_type = 3 AND {token_num} IS NOT NULL
          AND NOT EXISTS (
              SELECT FROM shop.trade_assets other
              WHERE other.trade_id = t.id AND other.direction = 'sent' AND other.id <> sent.id
          )
          AND NOT (lower(t.network) = 'ethereum' AND sent.contract_address IN {land_registries}))",
        land_registries = land_registries_sql(),
    )
}

/// The build cursor of a decision, in [`TRADE_CURSORS`]' place: the served
/// Ethereum chain at every height, its log caught up. The listable check
/// then keeps every verdict that is open, settled and from a watched venue
/// on that chain, at any height from 0, and reads no tail; the reader
/// compares the verdict's height with the published fold.
fn build_cursors_cte_sql() -> String {
    build_cursors_cte_sql_for(&[super::chain_walk::ChainNet::Ethereum])
}

/// [`build_cursors_cte_sql`] with one row per network of `networks`, each
/// on its served chain: the item offers' decision (`item_offer`), whose
/// trades are on either network.
fn build_cursors_cte_sql_for(networks: &[super::chain_walk::ChainNet]) -> String {
    use super::chain_walk::ChainNet;
    let (eth, matic) = served_chains();
    let rows = networks
        .iter()
        .map(|net| {
            let chain = match net {
                ChainNet::Ethereum => eth,
                ChainNet::Matic => matic,
            };
            format!(
                "SELECT '{network}'::text AS network, {chain}::bigint AS chain_id, \
                 9223372036854775807::bigint AS folded_block, true AS caught_up",
                network = net.db_name(),
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    format!("{TRADE_CURSORS} AS MATERIALIZED ({rows})")
}

/// The decision rows of `unified_trades` for the LAND listing projection
/// (`land_listing`), selling from `contracts_p` (a bound `text[]`) with
/// expiry at `cutoff_p` ([`TradeTime::Decision`]). Always the listing legs'
/// composition, whatever `trade_listing::reads_enabled` says: the current
/// networks' legs less the journaled trades, those trades read live, and the
/// networks whose legs are not current read live, as
/// [`unified_trades_cte_for_listing`] composes them with the legs on.
pub(super) fn unified_trades_decision_cte(cutoff_p: &str, contracts_p: &str) -> String {
    let time = TradeTime::Decision { cutoff: cutoff_p };
    let kind = Some(super::shop::ShopListingType::Secondary);
    format!(
        "{gate}, {tail}, {cursors}, unified_trades AS ({legs} UNION ALL {dirty} UNION ALL {stale})",
        gate = super::trade_listing::gate_ctes_sql(),
        tail = listing_nft_tail_ctes_sql(),
        cursors = build_cursors_cte_sql(),
        legs = unified_trades_legs_sql(
            time,
            TradeScope {
                contracts: Some(contracts_p),
                items: None,
                accepted: false,
            },
            kind,
            None
        ),
        dirty = unified_trades_live_sql(
            time,
            Some(contracts_p),
            kind,
            "trade_listing_dirty_ids d JOIN shop.trades t ON t.id = d.trade_id AND lower(t.network) = d.network",
            "TRUE",
            None,
        ),
        stale = unified_trades_live_sql(
            time,
            Some(contracts_p),
            kind,
            "shop.trades t",
            "EXISTS (SELECT 1 FROM trade_listing_gate WHERE NOT use_table) \
             AND lower(t.network) IN (SELECT network FROM trade_listing_gate WHERE NOT use_table)",
            None,
        ),
    )
}

/// The decision rows of `unified_trades` for the item offers
/// (`item_offer`), with expiry at `cutoff_p` ([`TradeTime::ItemDecision`]):
/// item orders, and NFT orders received in USD-pegged MANA (legacy MANA
/// resales are not stored), on both networks, each checked as listable on
/// its network's build cursor ([`build_cursors_cte_sql_for`]). With `keys`,
/// only the trades of those item keys' contracts, their item orders and legs
/// those of the keys ([`ItemKeysSql`]): a superset of the keys' rows. Always
/// the listing legs' composition, as [`unified_trades_decision_cte`].
pub(super) fn item_offers_decision_cte(cutoff_p: &str, keys: Option<ItemKeysSql<'_>>) -> String {
    use super::chain_walk::ChainNet;
    use super::shop::ShopListingType;
    let time = TradeTime::ItemDecision { cutoff: cutoff_p };
    let scope = TradeScope {
        contracts: keys.map(|k| k.contracts),
        items: keys,
        accepted: false,
    };
    let usd = crate::types::ASSET_TYPE_USD_PEGGED_MANA;
    let reads = move |kind: ShopListingType| match kind {
        ShopListingType::Primary => "TRUE".to_string(),
        ShopListingType::Secondary => format!("recv.asset_type = {usd}"),
    };
    format!(
        "{gate}, {cursors}, unified_trades AS ({legs} UNION ALL {dirty} UNION ALL {stale})",
        gate = super::trade_listing::gate_ctes_sql(),
        cursors = build_cursors_cte_sql_for(&ChainNet::ALL),
        legs = unified_trades_legs_sql(time, scope, None, Some(&reads)),
        dirty = unified_trades_live_scoped_sql(
            time,
            scope,
            None,
            "trade_listing_dirty_ids d JOIN shop.trades t ON t.id = d.trade_id AND lower(t.network) = d.network",
            "TRUE",
            Some(&reads),
        ),
        stale = unified_trades_live_scoped_sql(
            time,
            scope,
            None,
            "shop.trades t",
            "EXISTS (SELECT 1 FROM trade_listing_gate WHERE NOT use_table) \
             AND lower(t.network) IN (SELECT network FROM trade_listing_gate WHERE NOT use_table)",
            Some(&reads),
        ),
    )
}

/// [`unified_trades_cte`]'s rows, after the cursors they are checked on
/// ([`TRADE_CURSORS`]). With the listing legs on
/// (`trade_listing::reads_enabled`), three disjoint parts on one snapshot:
/// (A) the legs (`shop.trade_listing_legs`) of each network whose legs are
/// built and current (`trade_listing_gate`), less the trades the journal
/// names (`trade_listing_dirty_ids`); (B) those trades, read live; (C) the
/// networks whose legs are not current, read live. Every part applies the
/// same predicate fragments; (A) applies the NFT ones to the leg's copy of
/// its token's `shop.nft` row and reads each network's NFT tail once. With
/// `reads`, a read of `listing_type` takes only the rows it accepts of each
/// trade kind, applied in every part before anything is verified.
pub(super) fn unified_trades_cte_for_listing(
    now_p: &str,
    since_p: &str,
    contracts_p: Option<&str>,
    listing_type: Option<super::shop::ShopListingType>,
    reads: Option<TradeReads>,
) -> String {
    unified_trades_cte_for_items(now_p, since_p, contracts_p, None, listing_type, reads)
}

/// [`unified_trades_cte_for_listing`], with its item orders and listing
/// legs restricted to `items` when given ([`ItemKeysSql`]). NFT orders read
/// live keep the contract scope alone: an ERC-721 token's item comes from
/// its ID, which no index lists.
pub(super) fn unified_trades_cte_for_items(
    now_p: &str,
    since_p: &str,
    contracts_p: Option<&str>,
    items: Option<ItemKeysSql<'_>>,
    listing_type: Option<super::shop::ShopListingType>,
    reads: Option<TradeReads>,
) -> String {
    let cursors = trade_cursors_cte_sql(now_p);
    let time = TradeTime::Live {
        now: now_p,
        since: since_p,
    };
    let scope = TradeScope {
        contracts: contracts_p,
        items,
        accepted: false,
    };
    if !super::trade_listing::reads_enabled() {
        return format!(
            "{cursors}, unified_trades AS ({})",
            unified_trades_live_scoped_sql(
                time,
                scope,
                listing_type,
                "shop.trades t",
                "TRUE",
                reads,
            )
        );
    }
    format!(
        "{gate}, {tail}, {cursors}, {trades}",
        gate = super::trade_listing::gate_ctes_sql(),
        tail = listing_nft_tail_ctes_sql(),
        trades = legs_composition_sql(time, scope, listing_type, reads),
    )
}

/// `unified_trades` in the listing legs' composition: the legs of the
/// networks whose legs are current less the journaled trades, those trades
/// read live, and every trade of a network whose legs are not current read
/// live. After `trade_listing::gate_ctes_sql()`, [`listing_nft_tail_ctes_sql`]
/// and the trade cursors' CTE.
fn legs_composition_sql(
    time: TradeTime<'_>,
    scope: TradeScope<'_>,
    listing_type: Option<super::shop::ShopListingType>,
    reads: Option<TradeReads>,
) -> String {
    format!(
        "unified_trades AS ({legs} UNION ALL {dirty} UNION ALL {stale})",
        legs = unified_trades_legs_sql(time, scope, listing_type, reads),
        dirty = unified_trades_live_scoped_sql(
            time,
            scope,
            listing_type,
            "trade_listing_dirty_ids d JOIN shop.trades t ON t.id = d.trade_id AND lower(t.network) = d.network",
            "TRUE",
            reads,
        ),
        stale = unified_trades_live_scoped_sql(
            time,
            scope,
            listing_type,
            "shop.trades t",
            "EXISTS (SELECT 1 FROM trade_listing_gate WHERE NOT use_table) \
             AND lower(t.network) IN (SELECT network FROM trade_listing_gate WHERE NOT use_table)",
            reads,
        ),
    )
}

/// The predicate of `trade_listing_legs_offer_item`, verbatim, over a legs
/// row `l`: the legs the item offers' decision accepts (item orders, and
/// NFT orders not received in ERC-20 MANA). Written as the index's own
/// predicate, so the planner matches the partial index without proving an
/// implication.
pub(super) const OFFER_ITEM_LEGS: &str =
    "(l.type = 'public_item_order' OR l.received_asset_type <> 1)";

/// `unified_trades` for the item keys a gated item-offers read takes live
/// (`items`, of the contracts `contracts_p`), at `now_p` with the trades
/// floor `since_p`: the listing legs' composition whatever
/// `TRADE_LISTING_LEGS_READS` says, since the reader's gate proved both
/// networks' legs current on this snapshot, and the legs arm reads only the
/// legs the partial index holds ([`OFFER_ITEM_LEGS`]). Live NFT orders keep
/// the contracts' scope, as in [`unified_trades_cte_for_items`]. After
/// `trade_listing::gate_ctes_sql()` and [`listing_nft_tail_ctes_sql`],
/// which the caller writes once for the whole read.
pub(super) fn unified_trades_cte_for_offer_keys(
    now_p: &str,
    since_p: &str,
    contracts_p: &str,
    items: ItemKeysSql<'_>,
    listing_type: Option<super::shop::ShopListingType>,
    reads: Option<TradeReads>,
) -> String {
    let time = TradeTime::Live {
        now: now_p,
        since: since_p,
    };
    let scope = TradeScope {
        contracts: Some(contracts_p),
        items: Some(items),
        accepted: true,
    };
    format!(
        "{cursors}, {trades}",
        cursors = trade_cursors_cte_sql(now_p),
        trades = legs_composition_sql(time, scope, listing_type, reads),
    )
}

/// What `unified_trades` sells from: the contracts of a `text[]` parameter
/// or expression, and the item keys of [`ItemKeysSql`]; each, when given, a
/// restriction.
#[derive(Clone, Copy, Default)]
struct TradeScope<'a> {
    contracts: Option<&'a str>,
    items: Option<ItemKeysSql<'a>>,
    /// The legs arm reads only the legs `trade_listing_legs_offer_item`
    /// holds, with its predicate verbatim ([`OFFER_ITEM_LEGS`]).
    accepted: bool,
}

/// The live rows of `unified_trades`: the trades `trades_from` names (it
/// binds `t`), that `scope` keeps, verified on this snapshot. The oracle of
/// the listing legs. A read of both kinds with `reads` reads each kind
/// apart, as two disjoint arms: each arm then starts from the open trades
/// of its kind (`idx_trades_type_expires`) or from the trades its reads
/// accept (`idx_trade_assets_received_usd`), not from every trade's
/// received asset.
pub(super) fn unified_trades_live_sql(
    time: TradeTime<'_>,
    contracts_p: Option<&str>,
    listing_type: Option<super::shop::ShopListingType>,
    trades_from: &str,
    scope: &str,
    reads: Option<TradeReads>,
) -> String {
    let contracts = TradeScope {
        contracts: contracts_p,
        items: None,
        accepted: false,
    };
    unified_trades_live_scoped_sql(time, contracts, listing_type, trades_from, scope, reads)
}

/// [`unified_trades_live_sql`] over the trades of `sells`.
/// `unified_trades` read live from `shop.trades` at `now_p` with the trades
/// floor `since_p`, every open trade in scope, whatever the legs switch
/// says, after its cursors' CTE: the item offers' oracle (never the legs,
/// never the decision mode).
#[cfg(test)]
pub(super) fn unified_trades_live_cte_sql(now_p: &str, since_p: &str, reads: TradeReads) -> String {
    format!(
        "{cursors}, unified_trades AS ({live})",
        cursors = trade_cursors_cte_sql(now_p),
        live = unified_trades_live_scoped_sql(
            TradeTime::Live {
                now: now_p,
                since: since_p,
            },
            TradeScope {
                contracts: None,
                items: None,
                accepted: false,
            },
            None,
            "shop.trades t",
            "TRUE",
            Some(reads),
        ),
    )
}

fn unified_trades_live_scoped_sql(
    time: TradeTime<'_>,
    sells: TradeScope<'_>,
    listing_type: Option<super::shop::ShopListingType>,
    trades_from: &str,
    scope: &str,
    reads: Option<TradeReads>,
) -> String {
    use super::shop::ShopListingType::{Primary, Secondary};
    let arm = |kind: Option<super::shop::ShopListingType>, reads: Option<&str>| {
        unified_trades_live_kind_sql(time, sells, kind, trades_from, scope, reads)
    };
    match (listing_type, reads) {
        (None, Some(reads)) => [Primary, Secondary]
            .map(|kind| arm(Some(kind), Some(&reads(kind))))
            .join(" UNION ALL "),
        (kind, reads) => arm(kind, kind.zip(reads).map(|(k, r)| r(k)).as_deref()),
    }
}

/// [`unified_trades_live_sql`]'s rows of the trade kinds `listing_type`
/// reads that `reads` accepts. An arm of item orders alone with item keys
/// starts from the keys' sent assets ([`ItemKeysSql::sent_item_assets`]),
/// not from every sent asset of their contracts.
fn unified_trades_live_kind_sql(
    time: TradeTime<'_>,
    sells: TradeScope<'_>,
    listing_type: Option<super::shop::ShopListingType>,
    trades_from: &str,
    scope: &str,
    reads: Option<&str>,
) -> String {
    // Two price legs can share a materialized CTE. Filter the trade kind
    // before it verifies rows that neither leg can use.
    let trade_kind = trade_kind_sql(listing_type);
    let contracts = sells
        .contracts
        .map(|p| format!(" AND sent.contract_address IN (SELECT unnest({p}::text[]))"))
        .unwrap_or_default();
    let items = match (sells.items, listing_type) {
        (Some(keys), Some(super::shop::ShopListingType::Primary)) => {
            format!(" AND sent.id IN ({})", keys.sent_item_assets())
        }
        _ => String::new(),
    };
    let of = format!("{contracts}{items}");
    let (eth, matic) = served_chains();
    let token_num = uint_or_null("sent_erc721.token_id");
    let item_num = uint_or_null("sent_item.item_id");
    // The item offers' decision carries the token's `shop.nft` facts, as
    // the listing legs copy them (`listing_legs_select_sql`), and keeps only
    // the NFT arm's static clauses: the reader verifies the rest.
    let (nft_join, backed) = if time.item_decision() {
        (
            format!(
                "LEFT JOIN LATERAL (SELECT true AS present, n.owner, n.transferred_block FROM shop.nft n \
                 WHERE t.type = 'public_nft_order' AND n.network = lower(t.network) \
                 AND n.contract_address = sent.contract_address AND n.token_id = {token_num}) nft ON true "
            ),
            nft_trade_static_sql(&token_num),
        )
    } else {
        (
            String::new(),
            nft_trade_backed_sql(time.clock(), &token_num, eth, matic, time.live()),
        )
    };
    let nft_columns = format!(
        "{token_num} AS token_num, COALESCE(nft.present, false) AS nft_present, nft.owner AS nft_owner, \
         nft.transferred_block AS nft_transferred_block"
    );
    format!(
        "SELECT t.id, t.type::text AS type, t.signer, t.created_at, t.expires_at, t.network, t.chain_id, t.contract AS trade_contract, \
                  sent.contract_address AS contract_address_sent, \
                  COALESCE({item_num}, div({token_num}, {shift}::numeric)) AS item_id, \
                  sent_erc721.token_id AS token_id, \
                  recv.asset_type::int4 AS received_asset_type, \
                  recv.contract_address AS received_contract, \
                  recv_erc20.amount AS amount_received, \
                  recv.beneficiary AS beneficiary{decision} \
           FROM {trades_from} \
           JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent'{of} \
           LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id \
           LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id \
           {nft_join}JOIN shop.trade_assets recv ON recv.trade_id = t.id AND recv.direction = 'received' AND recv.asset_type IN (1, 2) \
           JOIN shop.trade_assets_erc20 recv_erc20 ON recv_erc20.asset_id = recv.id \
           WHERE {trade_kind} AND ({scope}) \
             AND {open}{reads} \
             AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations c WHERE c.target_hashed_signature = t.hashed_signature) \
             AND {listable} \
             AND {counted} \
             AND {served} \
             AND (sent_item.asset_id IS NULL OR {item_num} IS NOT NULL) \
             AND (sent_erc721.asset_id IS NULL OR {token_num} IS NOT NULL) \
             AND (t.type <> 'public_nft_order' OR {backed}) \
             AND {item_checks}",
        served = served_chain_sql("t"),
        shift = ITEM_ID_SHIFT,
        listable = super::trade_events::listable_on_cursors_sql("t", TRADE_CURSORS),
        counted = time.counted_sql(),
        open = time.open_sql(),
        decision = time.decision_columns("sent.id", "recv.id", &nft_columns),
        item_checks = item_order_checks_sql("sent.contract_address", &item_num),
        reads = reads.map(|p| format!(" AND {p}")).unwrap_or_default(),
    )
}

/// Part (A) of `unified_trades`: the listing legs of the networks whose legs
/// are current, less the trades the journal names, through the same
/// read-time fragments as the live rows. With item keys, each leg is one of
/// the keys' items, of either kind ([`ItemKeysSql::legs_predicate`]).
fn unified_trades_legs_sql(
    time: TradeTime<'_>,
    sells: TradeScope<'_>,
    listing_type: Option<super::shop::ShopListingType>,
    reads: Option<TradeReads>,
) -> String {
    use super::shop::ShopListingType::{Primary, Secondary};
    let trade_kind = trade_kind_sql(listing_type);
    let reads = match (listing_type, reads) {
        (None, Some(reads)) => Some(format!(
            "((t.type = 'public_item_order' AND {}) OR (t.type = 'public_nft_order' AND {}))",
            reads(Primary),
            reads(Secondary)
        )),
        (kind, reads) => kind.zip(reads).map(|(k, r)| r(k)),
    };
    let contracts = sells
        .contracts
        .map(|p| format!(" AND l.contract_address_sent IN (SELECT unnest({p}::text[]))"))
        .unwrap_or_default();
    let items = sells
        .items
        .map(|keys| format!(" AND {}", keys.legs_predicate()))
        .unwrap_or_default();
    let accepted = if sells.accepted {
        format!(" AND {OFFER_ITEM_LEGS}")
    } else {
        String::new()
    };
    let of = format!("{contracts}{items}{accepted}");
    // The legs of the networks whose legs are current. The item offers'
    // decision names a leg's network as `lower(l.network)`, the leading
    // expression of `trade_listing_legs_offer_item`, so that index serves
    // its whole-table read too: on `network_key`, the planner ANDs that
    // index with another legs index read across the network
    // (`trade_listing_legs_sent_asset` on dcl.dev).
    // The rows are the same: the drains write `network_key` as
    // `lower(t.network)` ([`listing_legs_select_sql`]), and nothing else
    // writes the legs.
    let network = if time.item_decision() {
        "lower(l.network)"
    } else {
        "l.network_key"
    };
    let (eth, matic) = served_chains();
    format!(
        "SELECT t.id, t.type, t.signer, t.created_at, t.expires_at, t.network, t.chain_id, t.trade_contract, \
                t.contract_address_sent, t.item_id, t.token_id, t.received_asset_type, t.received_contract, \
                t.amount_received, t.beneficiary{decision} \
           FROM (SELECT l.trade_id AS id, l.sent_asset_id, l.received_asset_id, l.type, l.signer, l.created_at, \
                        l.expires_at, l.effective_since, \
                        l.network, l.network_key, l.chain_id, l.trade_contract AS contract, l.trade_contract, \
                        l.hashed_signature, l.mirrored_from, l.mirrored_at, l.contract_address_sent, l.item_id, \
                        l.item_num, l.token_num, l.token_id, l.received_asset_type, l.received_contract, \
                        l.amount_received, l.beneficiary, l.land_branch, l.nft_present, l.nft_owner, \
                        l.nft_transferred_block \
                 FROM shop.trade_listing_legs l \
                 WHERE {network} IN (SELECT network FROM trade_listing_gate WHERE use_table) \
                   AND NOT EXISTS (SELECT 1 FROM trade_listing_dirty_ids d \
                                   WHERE d.network = l.network_key AND d.trade_id = l.trade_id){of}) t \
           CROSS JOIN LATERAL (SELECT t.received_asset_type AS asset_type, t.received_contract AS contract_address) recv \
           WHERE {trade_kind} \
             AND {open}{reads} \
             AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations c WHERE c.target_hashed_signature = t.hashed_signature) \
             AND {listable} \
             AND {counted} \
             AND {served} \
             AND (t.type <> 'public_nft_order' OR {backed}) \
             AND {item_checks}",
        served = served_chain_sql("t"),
        listable = super::trade_events::listable_on_cursors_sql("t", TRADE_CURSORS),
        // A leg holds only rows that passed the static clauses when it was
        // built; the item offers' decision then leaves the LAND branch out.
        backed = if time.item_decision() {
            "NOT t.land_branch".to_string()
        } else {
            nft_leg_backed_sql(time.clock(), eth, matic, time.live())
        },
        counted = time.counted_sql(),
        open = time.open_sql(),
        decision = time.decision_columns(
            "t.sent_asset_id",
            "t.received_asset_id",
            "t.token_num, t.nft_present, t.nft_owner, t.nft_transferred_block"
        ),
        item_checks = item_order_checks_sql("t.contract_address_sent", "t.item_num"),
        reads = reads.map(|p| format!(" AND {p}")).unwrap_or_default(),
    )
}

/// Each served network's NFT tail past its published fold, read once in
/// block order on the event key (`trade_listing_nft_tail`, one extra row to
/// tell a full tail), and the networks whose tail is over the limit
/// (`trade_listing_nft_tail_full`): their tokens take the per-token proof.
pub(super) fn listing_nft_tail_ctes_sql() -> String {
    format!(
        "trade_listing_nft_tail AS MATERIALIZED (
            SELECT c.network, e.contract_address, e.token_id, e.kind
            FROM shop.chain_cursor c
            CROSS JOIN LATERAL (
                SELECT e.contract_address, e.token_id, e.kind FROM shop.nft_event e
                WHERE e.network = c.network AND e.block_number > c.folded_block
                ORDER BY e.block_number DESC, e.log_index DESC LIMIT {limit}
            ) e
            WHERE c.indexer = 'nft' AND c.network IN (SELECT network FROM trade_listing_gate WHERE use_table)
        ),
        trade_listing_nft_tail_full AS MATERIALIZED (
            SELECT network FROM trade_listing_nft_tail GROUP BY network HAVING count(*) > {POLYGON_TRANSFER_TAIL_LIMIT}
        )",
        limit = POLYGON_TRANSFER_TAIL_LIMIT + 1,
    )
}

/// The listing legs of the trades `scope` keeps (a predicate on `t`), as
/// `shop.trade_listing_legs` rows: the join, the projection and the static
/// clauses of [`unified_trades_live_sql`], with each NFT order's copy of its
/// token's `shop.nft` row (off the LAND branch). Nothing read-time: no
/// clock, cursor, verdict, cancellation, catalogue or tail.
pub(super) fn listing_legs_select_sql(scope: &str) -> String {
    let token_num = uint_or_null("sent_erc721.token_id");
    let item_num = uint_or_null("sent_item.item_id");
    let land_branch = format!(
        "(lower(t.network) = 'ethereum' AND sent.contract_address IN {})",
        land_registries_sql()
    );
    format!(
        "SELECT t.id, sent.id, recv.id, t.network, lower(t.network), t.chain_id, t.type::text, t.signer, t.contract, \
                t.hashed_signature, t.created_at, t.expires_at, t.effective_since, t.mirrored_from, t.mirrored_at, \
                sent.contract_address, COALESCE({item_num}, div({token_num}, {shift}::numeric)), {item_num}, {token_num}, \
                sent_erc721.token_id, recv.asset_type::int4, recv.contract_address, recv_erc20.amount, recv.beneficiary, \
                {land_branch}, n.network IS NOT NULL, n.owner, n.transferred_block \
         FROM shop.trades t \
         JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent' \
         LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id \
         LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id \
         JOIN shop.trade_assets recv ON recv.trade_id = t.id AND recv.direction = 'received' AND recv.asset_type IN (1, 2) \
         JOIN shop.trade_assets_erc20 recv_erc20 ON recv_erc20.asset_id = recv.id \
         LEFT JOIN shop.nft n ON t.type = 'public_nft_order' AND NOT {land_branch} \
              AND n.network = lower(t.network) AND n.contract_address = sent.contract_address AND n.token_id = {token_num} \
         WHERE t.type IN ('public_item_order', 'public_nft_order') AND ({scope}) \
           AND (sent_item.asset_id IS NULL OR {item_num} IS NOT NULL) \
           AND (sent_erc721.asset_id IS NULL OR {token_num} IS NOT NULL) \
           AND (t.type <> 'public_nft_order' OR (sent.asset_type = 3 AND {token_num} IS NOT NULL \
                AND NOT EXISTS (SELECT FROM shop.trade_assets other \
                                WHERE other.trade_id = t.id AND other.direction = 'sent' AND other.id <> sent.id)))",
        shift = ITEM_ID_SHIFT,
    )
}

/// The `items` alias' v3-minter flag: the collection lists an off-chain marketplace as a minter.
pub fn v3_minter_expr() -> String {
    let list: Vec<String> = OFFCHAIN_MARKETPLACE_MINTERS
        .iter()
        .map(|a| format!("'{a}'"))
        .collect();
    format!("(c.minters && ARRAY[{}]::text[])", list.join(", "))
}

fn build_offchain_orders_cte(b: &mut Builder, f: &CatalogFilters, books: Option<&CatalogScope>) {
    // Ethereum v1 token IDs are sequential. The collection's Issue gives the
    // wearable name used by its item URN, even for a resale on a v3 venue.
    let (item, joins) = if let Some(books) = books.filter(|_| !f.only_minting) {
        let joins = format!(
            " LEFT JOIN shop.nft n ON lower(u.network) = 'ethereum' AND u.type = 'public_nft_order'
                     AND n.network = 'ethereum' AND n.contract_address = u.contract_address_sent
                     AND n.token_id = {token}
              LEFT JOIN shop.collections c ON c.network = n.network AND c.contract_address = n.contract_address
                     AND c.chain_id = u.chain_id AND {collection_chain}
              {wearable_item}",
            token = uint_or_null("u.token_id"),
            collection_chain = catalogue_chain_sql("c", books.catalogue),
            wearable_item = legacy_wearable_item_join(books.catalogue),
        );
        (
            "CASE WHEN lower(u.network) = 'ethereum' AND u.type = 'public_nft_order' THEN i.item_id ELSE u.item_id END",
            joins,
        )
    } else {
        ("u.item_id", String::new())
    };
    b.push(&format!(
        ", offchain_orders AS (
           SELECT lower(u.network) AS network, u.chain_id, u.contract_address_sent, {item} AS item_id,
                  COUNT(*) AS count,
                  COUNT(*) FILTER (WHERE u.type = 'public_nft_order') AS nfts_listings_count,
                  COUNT(*) FILTER (WHERE u.type = 'public_item_order') AS items_listings_count,
                  MIN(u.amount_received) FILTER (WHERE u.type = 'public_nft_order') AS min_order_amount_received,
                  MAX(u.amount_received) FILTER (WHERE u.type = 'public_nft_order') AS max_order_amount_received,
                  MAX(u.created_at) AS max_created_at,
                  (array_agg(u.id::text ORDER BY u.amount_received, u.created_at DESC, u.id) FILTER (WHERE u.type = 'public_item_order'))[1] AS open_item_trade_id,
                  MIN(u.amount_received) FILTER (WHERE u.type = 'public_item_order') AS open_item_trade_price,
                  MIN(u.created_at) FILTER (WHERE u.type = 'public_item_order') AS item_first_listed_at
           FROM unified_trades u{joins} WHERE ({item}) IS NOT NULL"
    ));
    if f.only_minting {
        b.push(" AND u.type = 'public_item_order'");
    }
    if let Some(scope) = books {
        let mints = scope
            .v3_mints
            .iter()
            .map(|net| net.db_name().to_owned())
            .collect::<Vec<_>>();
        let resales = scope
            .v3_resales
            .iter()
            .map(|net| net.db_name().to_owned())
            .collect::<Vec<_>>();
        let mints = b.bind_strings(&mints);
        let resales = b.bind_strings(&resales);
        b.push(&format!(
            " AND ((u.type='public_item_order' AND lower(u.network)=ANY({mints}))
               OR (u.type='public_nft_order' AND lower(u.network)=ANY({resales})))"
        ));
    }
    if let Some(mn) = &f.min_price {
        let p = b.bind_string(mn.clone());
        b.push(&format!(" AND u.amount_received >= {p}::numeric"));
    }
    if let Some(mx) = &f.max_price {
        let p = b.bind_string(mx.clone());
        b.push(&format!(" AND u.amount_received <= {p}::numeric"));
    }
    b.push(" GROUP BY lower(u.network), u.chain_id, u.contract_address_sent, 4 )");
}

struct CatalogScope {
    catalogue: Catalogue,
    nets: Vec<ChainNet>,
    reads_book: bool,
    /// The legacy listings come from the Account listing rows
    /// (`shop.account_listing_token`), not `shop.legacy_order`: a `/v1` read
    /// of the mainnet catalogue while they serve it
    /// (`account_listing::catalog_mode`).
    projected: bool,
    /// A `/v1` read of the book the rows would have served, by the reason
    /// they don't (`account_listing::catalog_mode`). Each page fetch that
    /// reads the book counts it (`catalyst_account_listing_exact_reads_total`);
    /// a page the cache answers reads nothing and counts nothing.
    fallback: Option<&'static str>,
    v3_mints: Vec<ChainNet>,
    v3_resales: Vec<ChainNet>,
}

impl CatalogScope {
    fn new(catalogue: Catalogue, nets: Vec<ChainNet>) -> Self {
        Self {
            catalogue,
            nets,
            reads_book: false,
            projected: false,
            fallback: None,
            v3_mints: Vec::new(),
            v3_resales: Vec::new(),
        }
    }
}

fn catalogue_chain_sql(alias: &str, catalogue: Catalogue) -> String {
    let belongs = |net| catalogue::membership_sql(alias, net, catalogue.chain_id(net));
    format!(
        "({} OR {})",
        belongs(ChainNet::Ethereum),
        belongs(ChainNet::Matic)
    )
}

/// Resolve an Ethereum v1 order's Issue wearable ID on the served chain.
fn legacy_wearable_item_join(catalogue: Catalogue) -> String {
    format!(
        " LEFT JOIN shop.items i ON n.network = 'ethereum'
          AND i.network = n.network AND i.contract_address = n.contract_address
          AND i.urn = c.urn || ':' || n.wearable_id AND {}",
        catalogue_chain_sql("i", catalogue),
    )
}

/// Concrete contract filters also bound the order aggregation.
fn listing_contracts(f: &CatalogFilters) -> Vec<String> {
    if !f.contract_addresses.is_empty() {
        return f
            .contract_addresses
            .iter()
            .map(|c| c.to_lowercase())
            .collect();
    }
    f.ids
        .iter()
        .filter_map(|id| super::wire::split_item_wire_id(id).map(|(contract, _)| contract))
        .collect()
}

/// The contracts that bound the order aggregation, as a `text[]` expression:
/// [`listing_contracts`] bound as given, else, for a filter that names item
/// URNs, the contracts of the items holding those URNs in any of their
/// spellings ([`expand_urn_network_forms`]): an uncorrelated subquery on the
/// `urn` key, evaluated once where it appears (once per trade leg and per
/// legacy network branch). `None` leaves the aggregation unbounded. Every
/// row the page can return is an item of one of these contracts, and an
/// item's aggregated orders all sell from its own contract, so the bound
/// changes no row the page returns.
fn bind_listing_contracts(b: &mut Builder, f: &CatalogFilters) -> Option<String> {
    let contracts = listing_contracts(f);
    if !contracts.is_empty() {
        return Some(b.bind_strings(&contracts));
    }
    if f.urns.is_empty() {
        return None;
    }
    let urns = b.bind_strings(&expand_urn_network_forms(&f.urns));
    Some(format!(
        "ARRAY(SELECT DISTINCT i.contract_address::text FROM shop.items i WHERE i.urn = ANY({urns}::text[]))"
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LegacyRows {
    Book,
    PricePrefix,
    ListingRank(CatalogSortBy),
    RankedPage,
}

/// Every legacy listing is bound to a token of the collection's served chain.
/// A v1 token's Issue identifies the wearable by its name in the collection URN.
fn build_legacy_orders_cte(
    b: &mut Builder,
    f: &CatalogFilters,
    books: &CatalogScope,
    now: &str,
    page_first: bool,
    rows: LegacyRows,
) {
    let contracts = if page_first {
        None
    } else {
        bind_listing_contracts(b, f)
    };
    let min = f.min_price.as_ref().map(|v| b.bind_string(v.clone()));
    let max = f.max_price.as_ref().map(|v| b.bind_string(v.clone()));
    // Ranking by resale inputs probes the whole Polygon book. Read the
    // small unpublished event tail once, in block order on the event PK.
    // Read one extra row to detect when the tail needs per-token checks.
    let polygon_tail =
        (!page_first || rows == LegacyRows::RankedPage) && books.nets.contains(&ChainNet::Matic);
    if polygon_tail {
        b.push(&format!(
            "polygon_transfer_tail AS MATERIALIZED (
                SELECT e.contract_address, e.token_id, e.kind FROM shop.nft_event e
                WHERE e.network = 'matic' AND e.block_number > (
                    SELECT folded_block FROM shop.chain_cursor
                    WHERE indexer = 'nft' AND network = 'matic'
                )
                ORDER BY e.block_number DESC, e.log_index DESC LIMIT {}
            ), ",
            POLYGON_TRANSFER_TAIL_LIMIT + 1
        ));
    }
    b.push("legacy_orders AS (");
    for (idx, &net) in books.nets.iter().enumerate() {
        if idx != 0 {
            b.push(" UNION ALL ");
        }
        let network = net.db_name();
        let chain = books.catalogue.chain_id(net);
        let collections = catalogue::membership_sql("c", net, chain);
        let (item, wearable) = match net {
            ChainNet::Matic => ("n.item_id", String::new()),
            ChainNet::Ethereum => (
                "i.item_id",
                format!(
                    "JOIN LATERAL (
                         SELECT i.item_id FROM shop.items i
                         WHERE i.urn = c.urn || ':' || n.wearable_id AND i.network = o.network
                           AND i.contract_address = o.contract_address AND {}
                         OFFSET 0
                     ) i ON true",
                    catalogue::membership_sql("i", net, chain)
                ),
            ),
        };
        let ordered_polygon = polygon_tail && net == ChainNet::Matic;
        let owner_at_fold = nft_owner_at_fold_with_tail_sql("n", "nft_fold", ordered_polygon);
        let mut live = format!(
            "o.network = '{network}' AND {collections} AND o.status = 'open' AND o.expires_at > {now}"
        );
        if let Some(contracts) = &contracts {
            live.push_str(&format!(" AND o.contract_address = ANY({contracts})"));
        }
        if let Some(min) = &min {
            live.push_str(&format!(" AND o.price >= {min}::numeric"));
        }
        if let Some(max) = &max {
            live.push_str(&format!(" AND o.price <= {max}::numeric"));
        }
        if let (LegacyRows::ListingRank(sort), ChainNet::Matic) = (rows, net) {
            build_polygon_listing_rank(b, sort, &live, &owner_at_fold);
            continue;
        }
        let order_rows = match (rows, net) {
            (LegacyRows::PricePrefix, _) => "legacy_price_prefix o".to_owned(),
            // nft_index::FOLD_NFT_SQL sets Polygon item_id = div(token_id, ITEM_SHIFT).
            // Use the same interval to reach the page's orders by their index.
            (LegacyRows::RankedPage, ChainNet::Matic) => format!(
                "catalog_candidates candidate JOIN LATERAL (
                    SELECT o.* FROM shop.legacy_order o
                    WHERE o.network = 'matic' AND o.contract_address = candidate.contract_address
                      AND o.token_id >= candidate.item_id * {ITEM_ID_SHIFT}::numeric
                      AND o.token_id < (candidate.item_id + 1) * {ITEM_ID_SHIFT}::numeric
                      AND o.status = 'open' AND o.expires_at > {now}
                    OFFSET 0
                ) o ON candidate.network = 'matic'"
            ),
            _ => "shop.legacy_order o".to_owned(),
        };
        let book = format!(
            "{order_rows} JOIN shop.collections c
             ON c.network = o.network AND c.contract_address = o.contract_address"
        );
        if rows == LegacyRows::RankedPage && net == ChainNet::Ethereum {
            live.push_str(
                " AND o.contract_address IN (
                    SELECT contract_address FROM catalog_candidates WHERE network = 'ethereum'
                )",
            );
        }
        let (book, live) = if ordered_polygon {
            // Walk the NFT keyspace in order even when the expiry index
            // yields a large, scattered book. Keep the sort below the probes.
            (
                format!(
                    "(SELECT o.network, o.contract_address, o.token_id, o.seller, o.price, o.created_at
                      FROM {book} WHERE {live} ORDER BY o.contract_address, o.token_id OFFSET 0) o"
                ),
                String::new(),
            )
        } else {
            (book, format!(" AND {live}"))
        };
        b.push(&format!(
            "SELECT o.network, o.contract_address, {item} AS item_id,
                   count(*) AS listings_count, min(o.price) AS min_price, max(o.price) AS max_price,
                   max(o.created_at) AS latest
             FROM {book}
             JOIN LATERAL (
                 SELECT n.network, n.contract_address, n.token_id, n.owner, n.transferred_block,
                        n.item_id, n.wearable_id
                 FROM shop.nft n
                 WHERE n.network = o.network AND n.contract_address = o.contract_address
                   AND n.token_id = o.token_id AND n.owner = o.seller
                 OFFSET 0
             ) n ON true
             {nft_fold}
             {wearable}
             WHERE {item} IS NOT NULL AND {owner_at_fold}{live}",
            nft_fold = super::orders::BOOK_NFT_FOLD_JOIN,
        ));
        if page_first {
            b.push(&format!(
                " AND o.contract_address IN (SELECT contract_address FROM catalog_candidates)
                  AND (o.network, o.contract_address, {item})
                      IN (SELECT network, contract_address, item_id FROM catalog_candidates)",
            ));
        }
        b.push(" GROUP BY o.network, o.contract_address, 3");
    }
    b.push(") ");
}

/// Which Account listing rows a projected `legacy_orders` reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectedRows {
    /// Every live row of the scope's networks: one scan of the table (by
    /// contract through `account_listing_token_key` when the filters name
    /// contracts).
    All,
    /// The rows of the items in `catalog_candidates` only: Polygon through
    /// `account_listing_token_item`, Ethereum by contract through
    /// `account_listing_token_key`.
    Candidates,
}

/// The published NFT fold of row `q`'s network, as `BOOK_NFT_FOLD_JOIN`
/// reads it (`shop.chain_cursor`, no freshness clause): one InitPlan per
/// network.
fn projected_fold_sql() -> String {
    let fold = |net: &str| {
        format!(
            "(SELECT c.folded_block FROM shop.chain_cursor c WHERE c.indexer = 'nft' AND c.network = '{net}')"
        )
    };
    format!(
        "CASE q.network WHEN 'ethereum' THEN {} ELSE {} END",
        fold("ethereum"),
        fold("matic")
    )
}

/// `legacy_orders` from the Account listing rows (`shop.account_listing_token`)
/// instead of `shop.legacy_order`: the same columns, each item's live legacy
/// listings counted and priced. A row stands for its seller's open order on
/// the token (`shop.nft_order`, the token's latest), and is live when it is
/// as [`nft_owner_at_fold_with_tail_sql`] proves an order's NFT row:
/// - `owner_match`: the seller owns the token (`n.owner = o.seller`);
/// - `transferred_block` at or before the fold, and no transfer past it:
///   `max_transfer_block` is the token's latest transfer event, which the
///   rows' capture keeps current;
/// - its contract neither owes a refold nor waits on a backfill: the
///   statement reads the list of those contracts once, as the account pages
///   do ([`super::account_listing::flagged_contracts_sql`]);
/// - the fold's chain is a served mainnet one: the rows are built on mainnet
///   only, where the other proofs of membership never apply;
/// - `legacy_expires_ms` past `now`: the refresh keeps only an open order of
///   the row's seller.
///
/// Rows are aggregated per catalogue key first, then each group resolves
/// its item as `build_legacy_orders_cte` resolves an order's: Polygon by the
/// key's item id, Ethereum by the collection URN and the key's wearable id.
fn build_projected_orders_cte(
    b: &mut Builder,
    f: &CatalogFilters,
    books: &CatalogScope,
    now: &str,
    rows: ProjectedRows,
) {
    let fold = projected_fold_sql();
    let mut live = format!(
        "q.kind = 'collection' AND q.owner_match AND q.legacy_expires_ms > {now}
         AND q.transferred_block <= {fold} AND coalesce(q.max_transfer_block, -1) <= {fold}"
    );
    if let Some(min) = &f.min_price {
        let min = b.bind_string(min.clone());
        live.push_str(&format!(" AND q.legacy_price >= {min}::numeric"));
    }
    if let Some(max) = &f.max_price {
        let max = b.bind_string(max.clone());
        live.push_str(&format!(" AND q.legacy_price <= {max}::numeric"));
    }
    let select = "SELECT q.network, q.contract, q.item_key, q.legacy_price, q.legacy_created_at
                  FROM shop.account_listing_token q";
    let source = match rows {
        ProjectedRows::All => {
            let nets: Vec<String> = books.nets.iter().map(|n| n.db_name().to_owned()).collect();
            let nets = b.bind_strings(&nets);
            let contracts = bind_listing_contracts(b, f)
                .map(|contracts| format!(" AND q.contract = ANY({contracts}::text[])"))
                .unwrap_or_default();
            format!("{select} WHERE q.network = ANY({nets}::text[]){contracts} AND {live}")
        }
        ProjectedRows::Candidates => books
            .nets
            .iter()
            .map(|net| match net {
                ChainNet::Matic => format!(
                    "{select} WHERE q.item_key IS NOT NULL AND q.item_key = ANY(ARRAY(
                         SELECT 'matic:' || c.contract_address || ':' || c.item_id::text
                         FROM catalog_candidates c WHERE c.network = 'matic')) AND {live}"
                ),
                ChainNet::Ethereum => format!(
                    "{select} WHERE q.network = 'ethereum' AND q.contract = ANY(ARRAY(
                         SELECT c.contract_address::text FROM catalog_candidates c
                         WHERE c.network = 'ethereum')) AND {live}"
                ),
            })
            .collect::<Vec<_>>()
            .join(" UNION ALL "),
    };
    b.push(&format!(
        "listing_groups AS MATERIALIZED (
            SELECT q.network, q.contract, q.item_key, count(*) AS listings_count,
                   min(q.legacy_price) AS min_price, max(q.legacy_price) AS max_price,
                   max(q.legacy_created_at) AS latest
            FROM ({source}) q
            GROUP BY 1, 2, 3
        ), legacy_orders AS ("
    ));
    let (eth, matic) = (ChainNet::Ethereum.chain_id(), ChainNet::Matic.chain_id());
    for (idx, &net) in books.nets.iter().enumerate() {
        if idx != 0 {
            b.push(" UNION ALL ");
        }
        let network = net.db_name();
        let chain = books.catalogue.chain_id(net);
        let collections = catalogue::membership_sql("c", net, chain);
        // A Polygon key's item part is its NFT's item id, or empty without
        // one (never joined, as the live read's NULL `n.item_id`).
        let (item, resolve) = match net {
            ChainNet::Matic => (
                "nullif(shop.account_listing_item_part(g.item_key), '')::numeric",
                " AND shop.account_listing_item_part(g.item_key) <> ''",
            ),
            ChainNet::Ethereum => ("i.item_id", ""),
        };
        // Polygon's groups (about 2,000 on the dev database) meet their
        // collections in one hash join: behind the fence the planner cannot
        // probe the primary key once per group, which cost three buffers a
        // group. Ethereum's few groups probe it.
        let (collection, member) = match net {
            ChainNet::Matic => (
                format!(
                    "JOIN (SELECT c.network, c.contract_address FROM shop.collections c
                           WHERE {collections} OFFSET 0) c"
                ),
                String::new(),
            ),
            ChainNet::Ethereum => (
                "JOIN shop.collections c".to_owned(),
                format!(" AND {collections}"),
            ),
        };
        let wearable = match net {
            ChainNet::Matic => String::new(),
            ChainNet::Ethereum => format!(
                "JOIN LATERAL (
                     SELECT i.item_id FROM shop.items i
                     WHERE i.urn = c.urn || ':' || shop.account_listing_item_part(g.item_key)
                       AND i.network = g.network AND i.contract_address = g.contract AND {}
                     OFFSET 0
                 ) i ON true",
                catalogue::membership_sql("i", net, chain)
            ),
        };
        b.push(&format!(
            "SELECT g.network, g.contract AS contract_address, {item} AS item_id,
                    g.listings_count, g.min_price, g.max_price, g.latest
             FROM listing_groups g
             {collection} ON c.network = g.network AND c.contract_address = g.contract
             JOIN shop.chain_cursor nft_fold ON nft_fold.indexer = 'nft' AND nft_fold.network = g.network
             {wearable}
             WHERE g.network = '{network}'{member}{resolve}
               AND nft_fold.chain_id IN ({eth}, {matic})
               AND (g.network || ':' || g.contract) <> ALL (CAST({flagged} AS text[]))",
            flagged = super::account_listing::flagged_contracts_sql(),
        ));
    }
    b.push(") ");
}

/// The rank of a `/v1` page that sorts or filters on legacy listings, from
/// one read of the Account listing rows: the page's item keys with their
/// listing values, in page order, and the total of the ranked items, also
/// when the window is past them (one row, its keys NULL). Each item's
/// values are those [`build_legacy_orders_cte`]'s book gives it, so
/// [`build_where`] and [`build_order_by`] rank as on the book; only the
/// columns the ranking reads are kept, so the window over every matching
/// item stays in memory.
fn build_catalog_projection_probe(
    f: &CatalogFilters,
    scope: &CatalogScope,
    now_ms: i64,
) -> Builder {
    let mut b = Builder::new();
    let now = b.bind_i64(now_ms);
    b.push("WITH ");
    build_projected_orders_cte(&mut b, f, scope, &now, ProjectedRows::All);
    b.push(", ranked AS MATERIALIZED (SELECT ");
    let listings = ListingValues::new(true, false);
    min_max_price_cases(&mut b, f, false, &listings);
    b.push(
        "items.network, items.contract_address, items.item_id, items.first_listed_at, items.sold_at,
         legacy_orders.listings_count AS listing_count, legacy_orders.min_price AS listing_min,
         legacy_orders.max_price AS listing_max, legacy_orders.latest AS listing_latest",
    );
    catalog_item_joins(&mut b, false);
    b.push(CATALOG_LEGACY_JOIN);
    build_where(&mut b, f, false, &listings, Some(scope));
    b.push(
        ") SELECT page.network, page.contract_address, page.item_id::text AS item_id, counted.total,
                  true AS covered, page.listing_count AS listings_count,
                  page.listing_min::text AS min_price, page.listing_max::text AS max_price,
                  page.listing_latest AS latest
           FROM (SELECT count(*) AS total FROM ranked) counted
           LEFT JOIN LATERAL (SELECT items.* FROM ranked items ",
    );
    build_order_by(
        &mut b,
        f,
        false,
        &ListingValues {
            latest: "items.listing_latest",
            ..listings
        },
    );
    catalog_limit(&mut b, f);
    b.push(") page ON true");
    b
}

/// The first verified order in rank order suffices for each item's rank
/// and sale membership. Full listing fields come from the selected page.
fn build_polygon_listing_rank(
    b: &mut Builder,
    sort: CatalogSortBy,
    live: &str,
    owner_at_fold: &str,
) {
    let (priority, membership) = match sort {
        CatalogSortBy::RecentlyListed => (" ORDER BY o.created_at DESC", ""),
        CatalogSortBy::Cheapest => (" ORDER BY o.price", ""),
        // Sold time lives on the item. An available store offer already
        // proves membership without a resale.
        _ => ("", " AND NOT ranked.has_store_offer"),
    };
    // nft_index::FOLD_NFT_SQL derives Polygon item_id from these token bits.
    // Each live order's item is computed once, behind an `OFFSET 0` fence,
    // and joined to the candidates by hash. Without the fence the planner
    // may reach orders per candidate through the contract index: on a page
    // with few candidates (emotes), every candidate rescans its contract's
    // whole open book.
    b.push(&format!(
        "SELECT 'matic'::text AS network, g.contract_address, g.item_id,
                1::bigint AS listings_count, chosen.price AS min_price,
                chosen.price AS max_price, chosen.created_at AS latest
         FROM (
             SELECT o.contract_address, ranked.item_id,
                    array_agg(ROW(o.token_id, o.seller::text, o.price, o.created_at){priority}) AS orders
             FROM (
                 SELECT o.contract_address, o.token_id, o.seller, o.price, o.created_at,
                        div(o.token_id, {ITEM_ID_SHIFT}::numeric) AS item_id
                 FROM shop.legacy_order o
                 JOIN shop.collections c ON c.network = o.network AND c.contract_address = o.contract_address
                 WHERE {live}
                 OFFSET 0
             ) o
             JOIN listing_rank_items ranked ON ranked.network = 'matic'
                 AND ranked.contract_address = o.contract_address
                 AND ranked.item_id = o.item_id
             WHERE true{membership}
             GROUP BY o.contract_address, ranked.item_id
         ) g
         JOIN LATERAL (
             SELECT o.price, o.created_at
             FROM ROWS FROM (
                 unnest(g.orders) AS (token_id numeric, seller text, price numeric, created_at bigint)
             ) WITH ORDINALITY o
             JOIN LATERAL (
                 SELECT n.network, n.contract_address, n.token_id, n.item_id, n.transferred_block
                 FROM shop.nft n
                 WHERE n.network = 'matic' AND n.contract_address = g.contract_address
                   AND n.token_id = o.token_id AND n.owner = o.seller
                 OFFSET 0
             ) n ON true
             JOIN shop.chain_cursor nft_fold ON nft_fold.indexer = 'nft' AND nft_fold.network = 'matic'
             WHERE n.item_id = g.item_id AND {owner_at_fold}
             ORDER BY o.ordinality LIMIT 1
         ) chosen ON true"
    ));
}

struct ListingValues {
    count: &'static str,
    min: &'static str,
    max: &'static str,
    latest: &'static str,
}

impl ListingValues {
    fn new(legacy: bool, v3: bool) -> Self {
        match (legacy, v3) {
            (true, true) => Self {
                count: "(COALESCE(legacy_orders.listings_count, 0) + COALESCE(offchain_orders.nfts_listings_count, 0))",
                min: "LEAST(legacy_orders.min_price, offchain_orders.min_order_amount_received)",
                max: "GREATEST(legacy_orders.max_price, offchain_orders.max_order_amount_received)",
                latest: "GREATEST(legacy_orders.latest, ROUND(EXTRACT(EPOCH FROM offchain_orders.max_created_at)))",
            },
            (true, false) => Self {
                count: "COALESCE(legacy_orders.listings_count, 0)",
                min: "legacy_orders.min_price",
                max: "legacy_orders.max_price",
                latest: "legacy_orders.latest",
            },
            (false, true) => Self {
                count: "COALESCE(offchain_orders.nfts_listings_count, 0)",
                min: "offchain_orders.min_order_amount_received",
                max: "offchain_orders.max_order_amount_received",
                latest: "ROUND(EXTRACT(EPOCH FROM offchain_orders.max_created_at))",
            },
            (false, false) => Self {
                count: "0",
                min: "NULL::numeric",
                max: "NULL::numeric",
                latest: "NULL::bigint",
            },
        }
    }
}

fn head_or_accessory_list(list: &[&str]) -> String {
    list.iter()
        .map(|c| format!("'{c}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A canonical decimal uint256 (`0` or `[1-9][0-9]{0,77}`): the exact
/// spellings `shop.items.item_id::text` can produce, safe to cast `::numeric`.
pub(super) fn is_canonical_item_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 78
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'))
}

pub(super) fn push_item_id_filter(b: &mut Builder, clauses: &mut Vec<String>, item_id: &str) {
    if is_canonical_item_id(item_id) {
        let p = b.bind_string(item_id.to_string());
        clauses.push(format!("items.item_id = {p}::numeric"));
    } else {
        clauses.push("FALSE".to_string());
    }
}

pub(super) fn push_item_ids_filter(b: &mut Builder, clauses: &mut Vec<String>, ids: &[String]) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut seen_pairs = std::collections::HashSet::new();
    let mut unique_contracts: Vec<String> = Vec::new();
    let mut unique_items: Vec<String> = Vec::new();
    let mut seen_contracts = std::collections::HashSet::new();
    let mut seen_items = std::collections::HashSet::new();
    for id in ids {
        let Some((contract, item)) = id.rsplit_once('-') else {
            continue;
        };
        if contract.is_empty() || !is_canonical_item_id(item) {
            continue;
        }
        if !seen_pairs.insert((contract, item)) {
            continue;
        }
        if seen_contracts.insert(contract) {
            unique_contracts.push(contract.to_string());
        }
        if seen_items.insert(item) {
            unique_items.push(item.to_string());
        }
        pairs.push((contract.to_string(), item.to_string()));
    }
    if pairs.is_empty() {
        clauses.push("FALSE".to_string());
        return;
    }
    if unique_contracts.len() == 1 || unique_items.len() == 1 {
        let uc = b.bind_strings(&unique_contracts);
        let ui = b.bind_strings(&unique_items);
        clauses.push(format!(
            "items.contract_address = ANY({uc}) AND items.item_id = ANY({ui}::text[]::numeric[])"
        ));
    } else {
        let (contracts, items): (Vec<String>, Vec<String>) = pairs.into_iter().unzip();
        let c = b.bind_strings(&contracts);
        let i = b.bind_strings(&items);
        clauses.push(format!(
            "(items.contract_address, items.item_id) IN (SELECT k.c, k.i::numeric FROM unnest({c}::text[], {i}::text[]) AS k(c, i))"
        ));
    }
}

/// The item-level predicates every catalog shape applies (old `build_collections_where`).
const STORE_OFFER_SQL: &str = "(items.search_is_store_minter = true AND items.available > 0)";

fn build_where(
    b: &mut Builder,
    f: &CatalogFilters,
    is_v2: bool,
    listings: &ListingValues,
    books: Option<&CatalogScope>,
) {
    let mut parts: Vec<String> = vec!["items.search_is_collection_approved = true".to_string()];
    if let Some(books) = books {
        let networks: Vec<String> = books
            .nets
            .iter()
            .map(|net| net.db_name().to_owned())
            .collect();
        let nets = b.bind_strings(&networks);
        parts.push(format!("items.network = ANY({nets})"));
        parts.push(catalogue_chain_sql("items", books.catalogue));
    }
    if f.include_social_emotes == Some(false) {
        parts.push("items.emote_outcome_type IS NULL".to_string());
    }
    if let Some(cat) = f.category {
        match cat {
            NftCategory::Wearable => {
                if f.is_wearable_smart {
                    parts.push(format!("items.item_type = '{FRAGMENT_SMART_WEARABLE_V1}'"));
                } else {
                    parts.push(format!(
                        "items.item_type IN ({})",
                        WEARABLE_ITEM_TYPES
                            .iter()
                            .map(|t| format!("'{t}'"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            NftCategory::Emote => parts.push(format!("items.item_type = '{FRAGMENT_EMOTE_V1}'")),
            _ => parts.push("TRUE".to_string()),
        }
    }
    if !f.rarities.is_empty() {
        let p = b.bind_strings(&f.rarities);
        parts.push(format!("items.rarity = ANY({p})"));
    }
    if !f.creator.is_empty() {
        let lower: Vec<String> = f.creator.iter().map(|c| c.to_lowercase()).collect();
        let p = b.bind_strings(&lower);
        parts.push(format!("items.creator = ANY({p})"));
    }
    if f.is_sold_out {
        parts.push("items.available = 0".to_string());
    }
    let store = STORE_OFFER_SQL;
    let trade_mint = if is_v2 {
        format!(
            "(COALESCE({}, false) AND COALESCE(offchain_orders.items_listings_count, 0) > 0 AND items.available > 0)",
            v3_minter_expr()
        )
    } else {
        "false".to_owned()
    };
    let mint = format!("({store} OR {trade_mint})");
    if let Some(on_sale) = f.is_on_sale {
        let sale = if f.only_minting {
            mint.clone()
        } else {
            format!("({mint} OR {} > 0)", listings.count)
        };
        parts.push(if on_sale { sale } else { format!("NOT {sale}") });
    }
    if f.is_wearable_head {
        parts.push(format!(
            "items.category IN ({})",
            head_or_accessory_list(&HEAD_CATEGORIES)
        ));
    }
    if f.is_wearable_accessory {
        parts.push(format!(
            "items.category IN ({})",
            head_or_accessory_list(&ACCESSORY_CATEGORIES)
        ));
    }
    if let Some(c) = &f.wearable_category {
        let p = b.bind_string(c.clone());
        parts.push(format!(
            "items.category = {p} AND items.item_type <> '{FRAGMENT_EMOTE_V1}'"
        ));
    }
    if !f.wearable_genders.is_empty() {
        let mut shapes: Vec<String> = Vec::new();
        for g in &f.wearable_genders {
            match g.as_str() {
                "female" => shapes.push("BaseFemale".to_string()),
                "male" => shapes.push("BaseMale".to_string()),
                _ => {}
            }
        }
        if !shapes.is_empty() {
            let p = b.bind_strings(&shapes);
            parts.push(format!("items.body_shapes @> {p}"));
        }
    }
    if let Some(c) = &f.emote_category {
        let p = b.bind_string(c.clone());
        parts.push(format!(
            "items.category = {p} AND items.item_type = '{FRAGMENT_EMOTE_V1}'"
        ));
    }
    if f.emote_play_mode.len() == 1 {
        let p = b.bind_bool(f.emote_play_mode[0] == "loop");
        parts.push(format!("items.emote_loop = {p}"));
    }
    if !f.contract_addresses.is_empty() {
        let lower: Vec<String> = f
            .contract_addresses
            .iter()
            .map(|c| c.to_lowercase())
            .collect();
        let p = b.bind_strings(&lower);
        parts.push(format!("items.contract_address = ANY({p})"));
    }
    if let Some(id) = f.item_id.as_deref().filter(|s| !s.is_empty()) {
        push_item_id_filter(b, &mut parts, id);
    }
    let mint_price = mint_price_sql(is_v2);
    if let Some(mn) = &f.min_price {
        let p = b.bind_string(mn.clone());
        parts.push(if f.only_minting {
            format!("{mint_price} >= {p}::numeric")
        } else if f.only_listing {
            format!("{} >= {p}::numeric", listings.min)
        } else {
            format!(
                "({mint_price} >= {p}::numeric OR {} >= {p}::numeric)",
                listings.min
            )
        });
    }
    if let Some(mx) = &f.max_price {
        let p = b.bind_string(mx.clone());
        parts.push(if f.only_minting {
            format!("{mint_price} <= {p}::numeric")
        } else if f.only_listing {
            format!("{} <= {p}::numeric", listings.max)
        } else {
            format!(
                "({mint_price} <= {p}::numeric OR {} <= {p}::numeric)",
                listings.max
            )
        });
    }
    if f.only_listing {
        parts.push(format!("(NOT {mint} AND {} > 0)", listings.count));
    }
    if f.only_minting {
        parts.push(mint);
    }
    if !f.ids.is_empty() {
        push_item_ids_filter(b, &mut parts, &f.ids);
    }
    if f.emote_has_sound {
        parts.push("items.emote_has_sound = true".to_string());
    }
    if f.emote_has_geometry {
        parts.push("items.emote_has_geometry = true".to_string());
    }
    if f.emote_outcome_type.is_some() {
        parts.push("items.emote_outcome_type IS NOT NULL".to_string());
    }
    if !f.urns.is_empty() {
        let p = b.bind_strings(&expand_urn_network_forms(&f.urns));
        parts.push(format!("items.urn = ANY({p})"));
    }
    if let Some(n) = f.network {
        let p = b.bind_string(n.db_name().to_string());
        parts.push(format!("items.network = {p}"));
    }
    if let Some(term) = f.search.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        for word in term.split_whitespace().take(8) {
            let p = b.bind_string(format!("%{}%", escape_like(word)));
            parts.push(format!("(items.name ILIKE {p} OR c.name ILIKE {p})"));
        }
    }
    b.push(&format!(" WHERE {} ", parts.join(" AND ")));
}

pub fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn expand_urn_network_forms(urns: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(urns.len());
    let mut seen = std::collections::HashSet::new();
    for u in urns {
        for v in [
            u.clone(),
            u.replace(":mainnet:", ":ethereum:"),
            u.replace(":ethereum:", ":mainnet:"),
        ] {
            if seen.insert(v.clone()) {
                out.push(v);
            }
        }
    }
    out
}

fn build_order_by(b: &mut Builder, f: &CatalogFilters, is_v2: bool, listings: &ListingValues) {
    let sort_by = f.sort_by.unwrap_or(CatalogSortBy::Newest);
    if f.is_on_sale == Some(false) && sort_by != CatalogSortBy::Newest {
        b.push(" ORDER BY items.contract_address, items.item_id, items.network ");
        return;
    }
    b.push(" ORDER BY ");
    if f.search.is_some() && !f.ids.is_empty() {
        let p = b.bind_strings(&f.ids);
        b.push(&format!(
            "array_position({p}::text[], items.contract_address || '-' || items.item_id::text), "
        ));
    }
    let recent = format!(
        "GREATEST({}, items.first_listed_at) DESC NULLS LAST",
        listings.latest
    );
    let clause = match (sort_by, is_v2) {
        (CatalogSortBy::Newest | CatalogSortBy::Suggested, true) => {
            "GREATEST(COALESCE(ROUND(EXTRACT(EPOCH FROM offchain_orders.item_first_listed_at)), 0), items.first_listed_at) DESC NULLS LAST"
        }
        (CatalogSortBy::Newest | CatalogSortBy::Suggested, false) => {
            "items.first_listed_at DESC NULLS LAST"
        }
        (CatalogSortBy::MostExpensive, _) => "max_price_num DESC NULLS LAST",
        (CatalogSortBy::RecentlyListed, _) => &recent,
        (CatalogSortBy::RecentlySold, _) => "items.sold_at DESC",
        (CatalogSortBy::Cheapest, _) => "min_price_num ASC NULLS LAST, items.first_listed_at DESC",
    };
    b.push(clause);
    b.push(", items.contract_address ASC, items.item_id ASC, items.network ASC ");
}

/// V2 uses the priced mint offer that the item card displays. V1 keeps the
/// indexed mint price. Which resale legs were admitted cannot change it.
fn mint_price_sql(is_v2: bool) -> String {
    let v3 = v3_minter_expr();
    let store_price = format!("NULLIF(items.price, '{MAX_NUMERIC_NUMBER}'::numeric)");
    if is_v2 {
        format!(
            "(CASE WHEN items.available > 0 THEN CASE
                    WHEN {v3} AND offchain_orders.open_item_trade_id IS NOT NULL
                        THEN offchain_orders.open_item_trade_price
                    WHEN items.search_is_store_minter THEN {store_price}
                  END END)"
        )
    } else {
        format!(
            "(CASE WHEN items.available > 0 AND (items.search_is_store_minter OR {v3})
                THEN {store_price} END)"
        )
    }
}

fn min_max_price_cases(b: &mut Builder, f: &CatalogFilters, is_v2: bool, listings: &ListingValues) {
    if f.only_listing {
        b.push(&format!(
            " {} AS min_price_num, {}::text AS min_price, {} AS max_price_num, {}::text AS max_price, ",
            listings.min, listings.min, listings.max, listings.max
        ));
        return;
    }
    let mint = mint_price_sql(is_v2);
    let min_mint = if let Some(mn) = &f.min_price {
        let p = b.bind_string(mn.clone());
        format!("CASE WHEN {mint} >= {p}::numeric THEN {mint} END")
    } else {
        mint.clone()
    };
    let max_mint = if let Some(mx) = &f.max_price {
        let p = b.bind_string(mx.clone());
        format!("CASE WHEN {mint} <= {p}::numeric THEN {mint} END")
    } else {
        mint
    };
    let min = format!("LEAST({min_mint}, {})", listings.min);
    let max = format!("GREATEST({max_mint}, {})", listings.max);
    b.push(&format!(" {min} AS min_price_num, {min}::text AS min_price, {max} AS max_price_num, {max}::text AS max_price, "));
}

/// The page query: `is_v2` joins the off-chain legs, `count` swaps the
/// projection for `COUNT(*)` (the total when the page is empty past the end).
pub fn build_catalog_query(
    f: &CatalogFilters,
    is_v2: bool,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    count: bool,
) -> (String, PgArguments) {
    build_catalog_page_query(f, is_v2, now, since, count, None, None)
}

fn catalog_item_joins(b: &mut Builder, is_v2: bool) {
    b.push(" FROM shop.items items LEFT JOIN shop.collections c ON c.network = items.network AND c.contract_address = items.contract_address AND c.chain_id = items.chain_id ");
    if is_v2 {
        b.push(" LEFT JOIN offchain_orders ON offchain_orders.network = items.network AND offchain_orders.chain_id = items.chain_id AND offchain_orders.contract_address_sent = items.contract_address AND offchain_orders.item_id = items.item_id ");
    }
}

const CATALOG_LEGACY_JOIN: &str = " LEFT JOIN legacy_orders
    ON legacy_orders.network = items.network AND legacy_orders.contract_address = items.contract_address
      AND legacy_orders.item_id = items.item_id ";

/// Includes a lookahead order to distinguish an exhausted book from a price
/// boundary. At a full prefix, only prices strictly below its highest price
/// prove a complete rank, including all ties and the mint offers.
const CATALOG_PRICE_PREFIX_LIMIT: i64 = 2_049;

fn build_catalog_price_prefix(f: &CatalogFilters, scope: &CatalogScope, now_ms: i64) -> Builder {
    let mut b = Builder::new();
    let now = b.bind_i64(now_ms);
    let network = if scope.nets == [ChainNet::Matic] {
        " AND network = 'matic'"
    } else {
        ""
    };
    b.push(&format!(
        "WITH legacy_price_prefix AS MATERIALIZED (
            SELECT network, contract_address, token_id, seller, price, created_at, status, expires_at
            FROM shop.legacy_order
            WHERE status = 'open' AND expires_at > {now}{network}
            ORDER BY price LIMIT {CATALOG_PRICE_PREFIX_LIMIT}
        ), price_bound AS MATERIALIZED (
            SELECT count(*) < {CATALOG_PRICE_PREFIX_LIMIT} AS exhaustive, max(price) AS frontier
            FROM legacy_price_prefix
        ), "
    ));
    build_legacy_orders_cte(&mut b, f, scope, &now, false, LegacyRows::PricePrefix);
    let min_price = format!("LEAST({}, legacy_orders.min_price)", mint_price_sql(false));
    b.push(&format!(
        "SELECT items.network, items.contract_address, items.item_id::text AS item_id,
                COUNT(*) OVER()::int8 AS total,
                (price_bound.exhaustive OR COALESCE({min_price} < price_bound.frontier, false)) AS covered,
                {min_price} AS min_price_num"
    ));
    catalog_item_joins(&mut b, false);
    b.push(CATALOG_LEGACY_JOIN);
    b.push(" CROSS JOIN price_bound ");
    let listings = ListingValues::new(true, false);
    build_where(&mut b, f, false, &listings, Some(scope));
    build_order_by(&mut b, f, false, &listings);
    catalog_limit(&mut b, f);
    b
}

fn build_catalog_listing_rank(
    f: &CatalogFilters,
    scope: &CatalogScope,
    now_ms: i64,
    sort: CatalogSortBy,
) -> Builder {
    let mut b = Builder::new();
    let now = b.bind_i64(now_ms);
    let mint_price = mint_price_sql(false);
    b.push(&format!(
        "WITH listing_rank_items AS MATERIALIZED (
            SELECT items.network, items.contract_address, items.item_id,
                   items.first_listed_at, items.sold_at,
                   {STORE_OFFER_SQL} AS has_store_offer, {mint_price} AS mint_price"
    ));
    catalog_item_joins(&mut b, false);
    let metadata = CatalogFilters {
        is_on_sale: None,
        ..f.clone()
    };
    let listings = ListingValues::new(true, false);
    build_where(&mut b, &metadata, false, &listings, Some(scope));
    b.push("), ");
    build_legacy_orders_cte(&mut b, f, scope, &now, false, LegacyRows::ListingRank(sort));
    b.push(
        ", ranked_listings AS MATERIALIZED (
            SELECT items.network, items.contract_address, items.item_id,
                   items.first_listed_at, items.sold_at, legacy_orders.latest,
                   LEAST(items.mint_price, legacy_orders.min_price) AS min_price_num
            FROM listing_rank_items items ",
    );
    b.push(CATALOG_LEGACY_JOIN);
    if f.is_on_sale == Some(true) {
        b.push(" WHERE items.has_store_offer OR legacy_orders.listings_count > 0 ");
    }
    b.push(
        ") SELECT page.network, page.contract_address, page.item_id, total, true AS covered
           FROM (SELECT count(*) AS total FROM ranked_listings) counted
           LEFT JOIN LATERAL (
               SELECT items.network, items.contract_address, items.item_id::text AS item_id
               FROM ranked_listings items ",
    );
    build_order_by(
        &mut b,
        f,
        false,
        &ListingValues {
            latest: "items.latest",
            ..listings
        },
    );
    catalog_limit(&mut b, f);
    b.push(") page ON true");
    b
}

#[derive(sqlx::FromRow)]
struct RankedCatalogItem {
    network: Option<String>,
    contract_address: Option<String>,
    item_id: Option<String>,
    total: i64,
    covered: bool,
    /// The item's legacy listing values, from a probe that read them
    /// ([`build_catalog_projection_probe`]): NULL without a live listing.
    #[sqlx(default)]
    listings_count: Option<i64>,
    #[sqlx(default)]
    min_price: Option<String>,
    #[sqlx(default)]
    max_price: Option<String>,
    #[sqlx(default)]
    latest: Option<i64>,
}

struct CatalogItemKey {
    network: String,
    contract_address: String,
    item_id: String,
    listing: ListedValues,
}

/// One ranked item's legacy listing values, as `legacy_orders` gives them.
struct ListedValues {
    count: Option<i64>,
    min: Option<String>,
    max: Option<String>,
    latest: Option<i64>,
}

struct RankedCatalogPage {
    items: Vec<CatalogItemKey>,
    total: i64,
    /// The items carry their legacy listing values: the page statement binds
    /// them as its `legacy_orders` instead of reading a book.
    valued: bool,
}

impl RankedCatalogPage {
    fn covered(items: Vec<RankedCatalogItem>) -> Option<Self> {
        let total = items.first()?.total;
        if items.iter().any(|item| !item.covered) {
            return None;
        }
        let items = items
            .into_iter()
            .filter_map(|item| {
                Some(CatalogItemKey {
                    network: item.network?,
                    contract_address: item.contract_address?,
                    item_id: item.item_id?,
                    listing: ListedValues {
                        count: item.listings_count,
                        min: item.min_price,
                        max: item.max_price,
                        latest: item.latest,
                    },
                })
            })
            .collect();
        Some(Self {
            items,
            total,
            valued: false,
        })
    }

    /// The ranked items' `legacy_orders`: their bound listing values, one
    /// row per item with a live listing, typed as the book's aggregate.
    fn bind_listing_values(&self, b: &mut Builder) {
        let column = |value: fn(&CatalogItemKey) -> Option<String>| {
            self.items.iter().map(value).collect::<Vec<_>>()
        };
        let networks = b.bind_opt_strings(&column(|i| Some(i.network.clone())));
        let contracts = b.bind_opt_strings(&column(|i| Some(i.contract_address.clone())));
        let items = b.bind_opt_strings(&column(|i| Some(i.item_id.clone())));
        let counts = b.bind_opt_strings(&column(|i| i.listing.count.map(|c| c.to_string())));
        let mins = b.bind_opt_strings(&column(|i| i.listing.min.clone()));
        let maxes = b.bind_opt_strings(&column(|i| i.listing.max.clone()));
        let latest = b.bind_opt_strings(&column(|i| i.listing.latest.map(|l| l.to_string())));
        b.push(&format!(
            "legacy_orders AS (
                SELECT k.network, k.contract_address, k.item_id::numeric AS item_id,
                       k.listings_count::int8 AS listings_count, k.min_price::numeric AS min_price,
                       k.max_price::numeric AS max_price, k.latest::int8 AS latest
                FROM unnest({networks}::text[], {contracts}::text[], {items}::text[], {counts}::text[],
                            {mins}::text[], {maxes}::text[], {latest}::text[])
                     AS k(network, contract_address, item_id, listings_count, min_price, max_price, latest)
                WHERE k.listings_count IS NOT NULL
            ) "
        ));
    }

    fn bind_candidates(&self, b: &mut Builder) {
        let mut networks = Vec::with_capacity(self.items.len());
        let mut contracts = Vec::with_capacity(self.items.len());
        let mut items = Vec::with_capacity(self.items.len());
        for item in &self.items {
            networks.push(item.network.clone());
            contracts.push(item.contract_address.clone());
            items.push(item.item_id.clone());
        }
        let networks = b.bind_strings(&networks);
        let contracts = b.bind_strings(&contracts);
        let items = b.bind_strings(&items);
        let total = b.bind_i64(self.total);
        b.push(&format!(
            "catalog_candidates AS MATERIALIZED (
                SELECT items.network, items.chain_id, items.contract_address, items.item_id, {total}::bigint AS total
                FROM unnest({networks}::text[], {contracts}::text[], {items}::text[])
                     AS k(network, contract_address, item_id)
                JOIN shop.items items ON items.network = k.network AND items.contract_address = k.contract_address
                  AND items.item_id = k.item_id::numeric
            ), "
        ));
    }
}

fn catalog_limit(b: &mut Builder, f: &CatalogFilters) {
    if f.first.is_some() || f.skip.is_some() {
        let li = b.bind_i64(clamp_first(f.first, MAX_PAGE_LIMIT));
        let oi = b.bind_i64(clamp_skip(f.skip));
        b.push(&format!(" LIMIT {li} OFFSET {oi}"));
    }
}

fn build_catalog_page_query(
    f: &CatalogFilters,
    is_v2: bool,
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    count: bool,
    scope: Option<&CatalogScope>,
    ranked: Option<&RankedCatalogPage>,
) -> (String, PgArguments) {
    let mut b = Builder::new();
    let page_first = ranked.is_some()
        || !count
            && scope.is_some_and(|s| s.reads_book)
            && !f.needs_resales()
            && !f.sorts_on_listings();
    let books = scope.filter(|s| s.reads_book && (!count || f.needs_resales()));
    if is_v2 || books.is_some() {
        b.push("WITH ");
    }
    if is_v2 {
        let now_p = b.bind_time(now);
        let since_p = b.bind_opt_time(since);
        let contracts_p = bind_listing_contracts(&mut b, f);
        b.push(&unified_trades_cte_of(
            &now_p,
            &since_p,
            contracts_p.as_deref(),
        ));
        build_offchain_orders_cte(&mut b, f, scope);
        b.push(if books.is_some() { ", " } else { " " });
    }
    if let Some(ranked) = ranked {
        ranked.bind_candidates(&mut b);
    } else if page_first {
        let listings = ListingValues::new(false, is_v2);
        b.push(
            "catalog_candidates AS MATERIALIZED (
            SELECT items.network, items.chain_id, items.contract_address, items.item_id,
                   COUNT(*) OVER()::int8 AS total",
        );
        catalog_item_joins(&mut b, is_v2);
        build_where(&mut b, f, is_v2, &listings, scope);
        build_order_by(&mut b, f, is_v2, &listings);
        catalog_limit(&mut b, f);
        b.push("), ");
    }
    if let Some(books) = books {
        if let Some(ranked) = ranked.filter(|ranked| ranked.valued) {
            ranked.bind_listing_values(&mut b);
        } else if books.projected {
            let now = b.bind_i64(now.and_utc().timestamp_millis());
            let rows = if page_first {
                ProjectedRows::Candidates
            } else {
                ProjectedRows::All
            };
            build_projected_orders_cte(&mut b, f, books, &now, rows);
        } else {
            let now = b.bind_i64(now.and_utc().timestamp_millis());
            let rows = if ranked.is_some() {
                LegacyRows::RankedPage
            } else {
                LegacyRows::Book
            };
            build_legacy_orders_cte(&mut b, f, books, &now, page_first, rows);
        }
    }
    let listings = ListingValues::new(books.is_some(), is_v2);
    if count {
        b.push("SELECT COUNT(*)::int8 AS total ");
    } else {
        b.push(
            "SELECT items.contract_address, items.item_id::text AS item_id, items.item_type, items.urn, items.creator, items.beneficiary, \
                    items.rarity, items.available::text AS available, items.price::text AS price, items.image, items.name, items.description, \
                    items.category, items.body_shapes, items.emote_loop, items.emote_has_sound, items.emote_has_geometry, items.emote_outcome_type, \
                    items.search_is_store_minter, items.network, items.chain_id::bigint AS chain_id, items.created_at, items.updated_at, items.reviewed_at, items.sold_at, ",
        );
        b.push(&format!(
            "COALESCE({}, false) AS v3_minter, ",
            v3_minter_expr()
        ));
        if is_v2 {
            b.push(" offchain_orders.open_item_trade_id::text AS open_item_trade_id, offchain_orders.open_item_trade_price::text AS open_item_trade_price, ");
        } else {
            b.push(" NULL::text AS open_item_trade_id, NULL::text AS open_item_trade_price, ");
        }
        b.push(&format!(
            " {}::text AS min_listing_price, {}::text AS max_listing_price, {}::int8 AS listings_count, ",
            listings.min, listings.max, listings.count
        ));
        if is_v2 && f.is_on_sale == Some(true) {
            b.push(" LEAST(items.first_listed_at, ROUND(EXTRACT(EPOCH FROM offchain_orders.item_first_listed_at))::bigint) AS first_listed_at, ");
        } else {
            b.push(" items.first_listed_at, ");
        }
        min_max_price_cases(&mut b, f, is_v2, &listings);
        b.push(if page_first {
            " catalog_candidates.total AS total "
        } else {
            " COUNT(*) OVER()::int8 AS total "
        });
    }
    catalog_item_joins(&mut b, is_v2);
    if books.is_some() {
        b.push(CATALOG_LEGACY_JOIN);
    }
    if page_first {
        b.push(
            " JOIN catalog_candidates ON catalog_candidates.network = items.network
            AND catalog_candidates.chain_id = items.chain_id
            AND catalog_candidates.contract_address = items.contract_address
            AND catalog_candidates.item_id = items.item_id ",
        );
    } else {
        build_where(&mut b, f, is_v2, &listings, scope);
    }
    if !count {
        build_order_by(&mut b, f, is_v2, &listings);
        if !page_first {
            catalog_limit(&mut b, f);
        }
    }
    (b.sql, b.args)
}

/// The old `fix_thumbnail`, on the item URN of a thumbnail URL and nothing
/// else: a URN that is the whole input or one segment of the URL's path. The
/// query and fragment (from the first `?` or `#`) are never read, and an
/// authority is one only right after a `scheme://` or `//` at the start. The
/// URN's network is spelled as the catalogue spells it (`polygon` as `matic`,
/// `mainnet` as `ethereum`). An L2 `collections-v2` URN with a bare contract
/// gets its `0x`, and, when the contract is the URN's last part before
/// `/thumbnail`, the item's `blockchain_id`. Every other byte (the scheme, the
/// authority with its port, the other segments, the query and the fragment) is
/// kept, and a URL whose path holds no such segment comes back as it is.
pub fn fix_thumbnail(thumbnail: &str, blockchain_id: &str) -> String {
    const URN: &str = "urn:decentraland:";
    let (prefix, suffix) =
        thumbnail.split_at(thumbnail.find(['?', '#']).unwrap_or(thumbnail.len()));
    let is_scheme = |scheme: &str| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    };
    let authority = prefix
        .find("://")
        .filter(|&at| is_scheme(&prefix[..at]))
        .map(|at| at + 3)
        .or_else(|| prefix.starts_with("//").then_some(2));
    let path_start = authority.map_or(0, |authority| {
        prefix[authority..]
            .find('/')
            .map_or(prefix.len(), |slash| authority + slash)
    });
    let path = &prefix[path_start..];
    let at = if authority.is_none() && path.starts_with(URN) {
        Some(0)
    } else {
        path.find(&format!("/{URN}"))
            .map(|slash| path_start + slash + 1)
    };
    let Some(at) = at else {
        return thumbnail.to_string();
    };
    let (head, rest) = prefix.split_at(at);
    let (urn, tail) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let mut parts: Vec<String> = urn.split(':').map(String::from).collect();
    match parts[2].as_str() {
        "polygon" => parts[2] = "matic".to_string(),
        "mainnet" => parts[2] = "ethereum".to_string(),
        _ => {}
    }
    let bare_v2 = parts[2] != "ethereum"
        && parts.get(3).is_some_and(|kind| kind == "collections-v2")
        && parts
            .get(4)
            .is_some_and(|contract| !contract.is_empty() && !contract.starts_with("0x"));
    if bare_v2 {
        parts[4] = format!("0x{}", parts[4]);
        if parts.len() == 5 && tail.starts_with("/thumbnail") {
            parts.push(blockchain_id.to_string());
        }
    }
    format!("{head}{}{tail}{suffix}", parts.join(":"))
}

fn row_to_item(r: &sqlx::postgres::PgRow) -> CatalogItem {
    let contract: String = r.get("contract_address");
    let item_id: String = r.get("item_id");
    let item_type: String = r.get("item_type");
    let rarity: String = r.get("rarity");
    let available: i64 = r.get::<String, _>("available").parse().unwrap_or(0);
    let store_minter: bool = r.get("search_is_store_minter");
    let v3_minter: bool = r.get("v3_minter");
    let open_item_trade_id: Option<String> = r.get("open_item_trade_id");
    let open_item_trade_price: Option<String> = r.get("open_item_trade_price");
    let priced_by_trade = available > 0 && open_item_trade_id.is_some() && v3_minter;
    let price: String = if available > 0 {
        if priced_by_trade {
            open_item_trade_price.clone().unwrap_or_else(|| "0".into())
        } else if store_minter {
            r.get("price")
        } else {
            "0".into()
        }
    } else {
        "0".into()
    };
    let description: Option<String> = r.get("description");
    let category: String = r.get("category");
    let body_shapes: Vec<String> = r.get("body_shapes");
    let (name, wire_category, data): (String, &'static str, ItemData) = if item_type
        == FRAGMENT_EMOTE_V1
    {
        (
            r.get("name"),
            "emote",
            ItemData::Emote {
                emote: serde_json::json!({
                    "description": description,
                    "category": category.to_lowercase(),
                    "bodyShapes": body_shapes,
                    "rarity": rarity,
                    "loop": r.get::<Option<bool>, _>("emote_loop").unwrap_or(false),
                    "hasGeometry": r.get::<Option<bool>, _>("emote_has_geometry").unwrap_or(false),
                    "hasSound": r.get::<Option<bool>, _>("emote_has_sound").unwrap_or(false),
                    "outcomeType": r.get::<Option<String>, _>("emote_outcome_type"),
                }),
            },
        )
    } else {
        (
            r.get("name"),
            "wearable",
            ItemData::Wearable {
                wearable: WearableData {
                    description,
                    category: Some(category),
                    body_shapes,
                    rarity: rarity.clone(),
                    is_smart: item_type == FRAGMENT_SMART_WEARABLE_V1,
                },
            },
        )
    };
    let network = super::wire::network_and_chain(&r.get::<String, _>("network")).0;
    let chain_id = super::wire::wire_chain(r.get("chain_id"), network);
    let listings: Option<i64> = r.get("listings_count");
    CatalogItem {
        id: format!("{contract}-{item_id}"),
        beneficiary: r.get("beneficiary"),
        item_id: item_id.clone(),
        name,
        thumbnail: fix_thumbnail(
            &r.get::<Option<String>, _>("image").unwrap_or_default(),
            &item_id,
        ),
        url: format!("/contracts/{contract}/items/{item_id}"),
        urn: r.get("urn"),
        category: wire_category,
        contract_address: contract,
        rarity,
        available,
        is_on_sale: (store_minter || (open_item_trade_id.is_some() && v3_minter)) && available > 0,
        trade_id: if priced_by_trade {
            open_item_trade_id
        } else {
            None
        },
        creator: r.get("creator"),
        data,
        network,
        chain_id,
        price,
        created_at: r.get("created_at"),
        updated_at: r.get("updated_at"),
        reviewed_at: r.get("reviewed_at"),
        first_listed_at: r.get("first_listed_at"),
        sold_at: r.get("sold_at"),
        min_price: r.get("min_price"),
        max_listing_price: r.get("max_listing_price"),
        min_listing_price: r.get("min_listing_price"),
        listings,
        owners: None,
        picks: None,
    }
}

fn catalog_page_error(e: sqlx::Error) -> Response {
    tracing::error!(error = ?e, "catalog query failed");
    if crate::db::read_scope::observe(&e) {
        super::nft_reads::timed_out()
    } else {
        ApiError::bad_request("Couldn't fetch the catalog with the filters provided")
            .into_response()
    }
}

async fn rank_catalog_page(
    read: &mut CatalogueRead,
    f: &CatalogFilters,
    is_v2: bool,
    books: Option<&CatalogScope>,
) -> Result<Option<RankedCatalogPage>, sqlx::Error> {
    let Some(scope) = books.filter(|scope| !is_v2 && scope.reads_book) else {
        return Ok(None);
    };
    let now = read.now.timestamp_millis();
    if scope.projected {
        // An item-ordered page reads its items' rows only, in the page.
        if !f.needs_resales() && !f.sorts_on_listings() {
            return Ok(None);
        }
        let probe = build_catalog_projection_probe(f, scope, now);
        let rows = sqlx::query_as_with(sqlx::AssertSqlSafe(probe.sql), probe.args)
            .fetch_all(&mut *read.tx)
            .await?;
        return Ok(
            RankedCatalogPage::covered(rows).map(|page| RankedCatalogPage {
                valued: true,
                ..page
            }),
        );
    }
    let listing_sort = if scope.nets.contains(&ChainNet::Matic) {
        f.listing_rank_sort()
    } else {
        None
    };
    let probe = if let Some(sort) = listing_sort {
        build_catalog_listing_rank(f, scope, now, sort)
    } else if f.uses_price_prefix()
        && (scope.nets.len() == ChainNet::ALL.len()
            || (f.network == Some(Network::Matic) && scope.nets == [ChainNet::Matic]))
    {
        build_catalog_price_prefix(f, scope, now)
    } else {
        return Ok(None);
    };
    let rows = sqlx::query_as_with(sqlx::AssertSqlSafe(probe.sql), probe.args)
        .fetch_all(&mut *read.tx)
        .await?;
    // A full prefix proves only prices before its frontier. An empty
    // page may still need the original count query for a nonzero skip.
    let ranked = RankedCatalogPage::covered(rows);
    if listing_sort.is_none() {
        tracing::debug!(covered = ranked.is_some(), "catalog price prefix evaluated");
    }
    Ok(ranked)
}

async fn fetch_page(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &CatalogFilters,
    is_v2: bool,
    books: Option<&CatalogScope>,
) -> Result<(Vec<CatalogItem>, i64), Response> {
    fetch_page_answering(state, read, f, is_v2, books, catalog_page_error).await
}

/// [`fetch_page`], a failed page statement answered by `page_error`.
async fn fetch_page_answering(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &CatalogFilters,
    is_v2: bool,
    books: Option<&CatalogScope>,
    page_error: fn(sqlx::Error) -> Response,
) -> Result<(Vec<CatalogItem>, i64), Response> {
    // A page the rows would have served reads the book: counted once per
    // fetch, with the fetch's latency.
    let _fallback = books.and_then(|scope| scope.fallback).map(|reason| {
        super::account_listing::Fallback(reason, "catalog", std::time::Instant::now())
    });
    // The read's clock: the trades check decided on the same instant.
    let now = read.now.naive_utc();
    let since = super::trades::mirrored_since(&state.settings, now);
    let ranked = rank_catalog_page(read, f, is_v2, books)
        .await
        .map_err(page_error)?;
    if let Some(page) = &ranked
        && page.items.is_empty()
    {
        return Ok((Vec::new(), page.total));
    }
    let (sql, args) = build_catalog_page_query(f, is_v2, now, since, false, books, ranked.as_ref());
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_all(&mut *read.tx)
        .await
        .map_err(page_error)?;
    let total: i64 = match rows.first() {
        Some(r) => r.get("total"),
        None if clamp_skip(f.skip) > 0 => {
            let (sql, args) = build_catalog_page_query(f, is_v2, now, since, true, books, None);
            sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                .fetch_one(&mut *read.tx)
                .await
                .map_err(super::readers::index_read_error)?
                .get("total")
        }
        None => 0,
    };
    Ok((rows.iter().map(row_to_item).collect(), total))
}

/// A `/v1` read of the mainnet catalogue's legacy listings takes them from
/// the Account listing rows while those serve with this binary's shape
/// (`account_listing::catalog_mode`), on the read's snapshot. Otherwise it
/// reads the book, and each page fetch counts the reason. `/v2`, a testnet
/// catalogue and a read without the book never ask.
async fn project_listings(
    read: &mut CatalogueRead,
    scope: &mut CatalogScope,
    is_v2: bool,
) -> Result<(), Response> {
    use super::account_listing::{Mode, catalog_mode};
    if is_v2 || !scope.reads_book || scope.catalogue != Catalogue::Mainnet {
        return Ok(());
    }
    match catalog_mode(&mut read.tx, read.now)
        .await
        .map_err(super::readers::index_read_error)?
    {
        Mode::Serving(_) => scope.projected = true,
        Mode::Exact(reason) => scope.fallback = Some(reason),
    }
    Ok(())
}

/// Scope item and listing evidence to what this page can return.
async fn catalog_scope(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    f: &CatalogFilters,
    is_v2: bool,
) -> Result<CatalogScope, Response> {
    let walkers = super::owned_items::walks_here(state);
    let needs_book = f.needs_resales();
    if needs_book && !walkers {
        return Err(super::owned_items::not_ready(
            "this node does not walk the nft index required by the catalogue's legacy orders",
        ));
    }
    super::nft_reads::set_read_timeout(&mut read.tx)
        .await
        .map_err(super::readers::index_read_error)?;
    let catalogue = state.settings.catalogue();
    let mut nets: Vec<_> = ChainNet::ALL
        .into_iter()
        .filter(|&net| {
            read.covers_items(net)
                && f.network
                    .is_none_or(|network| network.db_name() == net.db_name())
        })
        .collect();
    if !f.contract_addresses.is_empty()
        || !f.ids.is_empty()
        || f.item_id.is_some()
        || !f.urns.is_empty()
    {
        let mut b = Builder::new();
        b.push("SELECT DISTINCT items.network");
        catalog_item_joins(&mut b, false);
        // Readiness is scoped to items that survive the request's metadata
        // filters. Sale state may decide which of those items make the page.
        let candidates = CatalogFilters {
            is_on_sale: None,
            min_price: None,
            max_price: None,
            only_listing: false,
            only_minting: false,
            ..f.clone()
        };
        let scope = CatalogScope::new(catalogue, nets.clone());
        build_where(
            &mut b,
            &candidates,
            false,
            &ListingValues::new(false, false),
            Some(&scope),
        );
        let contracts = listing_contracts(f);
        if !contracts.is_empty() {
            let contracts = b.bind_strings(&contracts);
            b.push(&format!(" AND items.contract_address = ANY({contracts})"));
        }
        let matched: Vec<String> = sqlx::query_scalar_with(sqlx::AssertSqlSafe(b.sql), b.args)
            .fetch_all(&mut *read.tx)
            .await
            .map_err(super::readers::index_read_error)?;
        nets.retain(|net| matched.iter().any(|network| network == net.db_name()));
    }
    let mut scope = CatalogScope::new(catalogue, nets);
    if scope.nets.is_empty() {
        return Ok(scope);
    }
    // Ordinary reads omit an unavailable listing leg. A page that filters
    // or sorts on a listing requires the inputs that decide its results.
    let book = if walkers && !f.only_minting {
        let verdict = super::orders::require_published_book(
            state,
            &mut read.tx,
            &scope.nets,
            read.now,
            super::orders::BookRoute::Catalog,
        )
        .await;
        match verdict {
            Ok(()) => true,
            Err(super::owned_items::ReadError::NotReady(..)) if !needs_book => false,
            Err(error) => return Err(super::readers::index_source_error(error)),
        }
    } else {
        false
    };
    if !book && !is_v2 {
        return Ok(scope);
    }
    let mut collections = Vec::new();
    for &net in &scope.nets {
        match catalogue::require_collections_on(&mut read.tx, state, net, read.now).await {
            Ok(pass) => {
                if let Some(at) = pass {
                    read.note_collection_copy(net, at);
                }
                collections.push(net);
            }
            Err(super::owned_items::ReadError::NotReady(..))
                if !needs_book && !(is_v2 && f.only_minting) => {}
            Err(error) => return Err(super::readers::index_source_error(error)),
        }
    }
    scope.reads_book = book && collections.len() == scope.nets.len();
    project_listings(read, &mut scope, is_v2).await?;
    if is_v2 {
        scope.v3_mints = collections;
        if !f.only_minting {
            for &net in &scope.nets {
                // Polygon mainnet resolves the folded item without the
                // collections copy. Ethereum's wearable URN and either
                // testnet's catalogue proof still require that copy.
                if !(scope.catalogue == Catalogue::Mainnet && net == ChainNet::Matic)
                    && !scope.v3_mints.contains(&net)
                {
                    continue;
                }
                // A missing legacy book does not withdraw the NFT fold.
                let published = scope.reads_book
                    || super::chain_walk::cursor_with_rows_publication(
                        &mut read.tx,
                        super::chain_walk::INDEXER_NFT,
                        net,
                        &["nft"],
                    )
                    .await
                    .map_err(super::readers::index_read_error)?
                    .is_some_and(|(cursor, rows)| {
                        rows && super::chain_walk::fresh_fold_on(
                            &cursor,
                            scope.catalogue.chain_id(net),
                            read.now,
                        )
                        .is_some()
                    });
                if published {
                    scope.v3_resales.push(net);
                }
            }
        }
    }
    Ok(scope)
}

/// The admitted NFT folds and, for the v1 memo, the next raw order
/// expiry on each network. Within the same deadline interval the set of unexpired book
/// rows is constant. The check may include expiries the page cannot return.
async fn read_book_copy(
    read: &mut CatalogueRead,
    nets: &[ChainNet],
    with_expiry: bool,
) -> Result<BookCopy, sqlx::Error> {
    let networks: Vec<&str> = nets.iter().map(|net| net.db_name()).collect();
    sqlx::query_as(
        "SELECT c.network, c.folded_block, c.folded_at, CASE WHEN $3 THEN (
             SELECT o.expires_at FROM shop.legacy_order o
             WHERE o.network=c.network AND o.status='open' AND o.expires_at>$2
             ORDER BY o.expires_at LIMIT 1
         ) END
         FROM shop.chain_cursor c
         WHERE c.indexer='nft' AND c.network=ANY($1) ORDER BY c.network",
    )
    .bind(&networks)
    .bind(read.now.timestamp_millis())
    .bind(with_expiry)
    .fetch_all(&mut *read.tx)
    .await
}

/// The item a first-wear notice names, when it can be bought now: the row
/// `/v2/catalog?urn=<urn>&network=<its network>&isOnSale=true` answers.
/// "On sale" is the catalogue's own rule: the item mints (store-minted with
/// stock, or a v3 mint), or an open legacy order or v3 resale of one of its
/// tokens stands, each attributed to its item as the catalogue attributes
/// it (an Ethereum v1 token by its wearable id). Only collection items
/// (`collections-v1`, `collections-v2`) on the two networks are looked up.
/// `Ok(None)` covers four cases: anything else, an unknown or unnamed item,
/// nothing to buy, and a node that does not walk the nft index (it cannot
/// read the listings). A catalogue, book or trades copy that cannot answer
/// now, or a failed statement, is the route's envelope (503 or 500).
pub async fn on_sale_item(
    state: &MarketplaceState,
    urn: &str,
) -> Result<Option<CatalogItem>, Response> {
    let segments: Vec<&str> = urn.split(':').collect();
    let (Some(&network), Some(&kind)) = (segments.get(2), segments.get(3)) else {
        return Ok(None);
    };
    if !matches!(kind, "collections-v1" | "collections-v2") {
        return Ok(None);
    }
    let network = match network {
        "ethereum" | "mainnet" => Network::Ethereum,
        "matic" | "polygon" => Network::Matic,
        _ => return Ok(None),
    };
    if !super::owned_items::walks_here(state) {
        return Ok(None);
    }
    // The catalogue spells a Polygon item's network `matic`.
    let mut canonical = segments.clone();
    if network == Network::Matic {
        canonical[2] = "matic";
    }
    let pairs = [
        ("urn", canonical.join(":")),
        ("network", network.wire().to_string()),
        ("isOnSale", "true".to_string()),
        ("first", "1".to_string()),
    ]
    .map(|(key, value)| (key.to_string(), value));
    let filters = parse_catalog_filters(&pairs).map_err(IntoResponse::into_response)?;
    let mut read = catalogue::preflight(
        state,
        Purpose::Priced,
        &[Mirror::Items],
        Some(network.graph()),
    )
    .await?;
    let scope = catalog_scope(state, &mut read, &filters, true).await?;
    let networks: Vec<_> = scope
        .nets
        .iter()
        .copied()
        .filter(|net| scope.v3_mints.contains(net) || scope.v3_resales.contains(net))
        .collect();
    if !networks.is_empty() {
        let now = read.now;
        super::trades::ready_checked_for_networks_on(state, &mut read.tx, &networks, now)
            .await
            .map_err(|error| error.into_response(super::readers::index_read_error))?;
    }
    // The filters are fixed, so a failed statement is the database's fault,
    // never the request's: answered as an index read (503 or 500), not 400.
    let (items, _) = fetch_page_answering(
        state,
        &mut read,
        &filters,
        true,
        Some(&scope),
        super::readers::index_read_error,
    )
    .await?;
    Ok(items
        .into_iter()
        .next()
        .filter(|item| !item.name.trim().is_empty()))
}

async fn catalog_inner(
    state: SharedState,
    headers: HeaderMap,
    pairs: Vec<(String, String)>,
    is_v2: bool,
) -> Response {
    let filters = match parse_catalog_filters(&pairs) {
        Ok(filters) => filters,
        Err(e) => return e.into_response(),
    };
    // The page memo holds the read only in the request that fetches it: one
    // that waits on another's fetch drops it first, and starts again if that
    // fetch failed. The stamp is the copy the page was read from.
    let page = loop {
        if !filters.ids.is_empty()
            && !filters
                .ids
                .iter()
                .any(|id| super::wire::split_item_wire_id(id).is_some())
        {
            break Arc::new((Vec::new(), 0));
        }
        // Every row carries the item's minter price: the money rule.
        let mut read = match catalogue::preflight(
            &state,
            Purpose::Priced,
            &[Mirror::Items],
            filters.network.map(Network::graph),
        )
        .await
        {
            Ok(read) => read,
            Err(envelope) => return envelope,
        };
        let scope = match catalog_scope(&state, &mut read, &filters, is_v2).await {
            Ok(scope) => scope,
            Err(envelope) => return envelope,
        };
        if is_v2 {
            let networks: Vec<_> = scope
                .nets
                .iter()
                .copied()
                .filter(|net| scope.v3_mints.contains(net) || scope.v3_resales.contains(net))
                .collect();
            if !networks.is_empty() {
                let now = read.now;
                if let Err(error) = super::trades::ready_checked_for_networks_on(
                    &state,
                    &mut read.tx,
                    &networks,
                    now,
                )
                .await
                {
                    return error.into_response(super::readers::index_read_error);
                }
            }
        }
        let listing_nft_networks = if scope.reads_book {
            &scope.nets
        } else {
            &scope.v3_resales
        };
        let orders = if !listing_nft_networks.is_empty() {
            match read_book_copy(
                &mut read,
                listing_nft_networks,
                scope.reads_book && !is_v2 && state.catalog_cache.enabled(),
            )
            .await
            {
                Ok(book) => Some(book),
                Err(error) => return super::readers::index_read_error(error),
            }
        } else {
            None
        };
        let mut stamp = read.stamp();
        for (_, _, folded_at, _) in orders.iter().flatten() {
            stamp.note_fold(*folded_at);
        }
        if is_v2 {
            match fetch_page(&state, &mut read, &filters, is_v2, Some(&scope)).await {
                Ok(page) => {
                    stamp.note(&state);
                    break Arc::new(page);
                }
                Err(e) => return e,
            }
        }
        let key = (filters.clone(), read.key(), orders);
        let mut held = Some(read);
        match state
            .catalog_cache
            .page_or_fetch_holding(key, &mut held, async |read: &mut CatalogueRead| {
                fetch_page(&state, read, &filters, false, Some(&scope))
                    .await
                    .map(Arc::new)
            })
            .await
        {
            Ok(Some(page)) => {
                stamp.note(&state);
                break page;
            }
            Ok(None) => continue,
            Err(e) => return e.into_response(),
        }
    };
    // The picks are no catalogue rows, and the signer check may call the
    // chain (EIP-1654): the read went back with the loop's scope, so neither
    // waits while this request holds a connection.
    let route = if is_v2 { "/v2/catalog" } else { "/v1/catalog" };
    let picked_by = match optional_signer(state.eip1654.as_deref(), &headers, "get", route).await {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let ids: Vec<String> = page.0.iter().map(|i| i.id.clone()).collect();
    let stats: Vec<PickStats> = match picked_by.as_deref() {
        Some(user) => match picks_stats(&state.pool, &ids, Some(user)).await {
            Ok(s) => s,
            Err(e) => return e.into_response(),
        },
        None => match state
            .catalog_cache
            .picks_or_fetch(ids.clone(), || async {
                picks_stats(&state.pool, &ids, None).await.map(Arc::new)
            })
            .await
        {
            Ok(s) => s.as_ref().clone(),
            Err(e) => return e.into_response(),
        },
    };
    let mut by_id: HashMap<String, PickStats> =
        stats.into_iter().map(|s| (s.item_id.clone(), s)).collect();
    let picks = page.0.iter().map(|i| by_id.remove(&i.id)).collect();
    Json(CatalogPage { page, picks }).into_response()
}

pub async fn get_catalog_v1(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    catalog_inner(state, headers, pairs, false).await
}

pub async fn get_catalog_v2(
    State(state): State<SharedState>,
    headers: HeaderMap,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    catalog_inner(state, headers, pairs, true).await
}

#[cfg(test)]
pub(super) async fn fixture_catalog_page(
    state: &MarketplaceState,
    filters: &CatalogFilters,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<(Vec<CatalogItem>, i64), Response> {
    let mut read = catalogue::begin_unchecked(state).await;
    read.now = now;
    let mut scope = CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec());
    scope.reads_book = true;
    scope.v3_mints = scope.nets.clone();
    scope.v3_resales = scope.nets.clone();
    fetch_page(state, &mut read, filters, false, Some(&scope)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A page that names items by URN bounds both order aggregates, the
    /// off-chain trades and the legacy book (or its projected rows), to the
    /// contracts of the URNs' items. A contract filter, when given too, is
    /// the bound instead.
    #[test]
    fn a_page_by_urn_bounds_its_order_aggregates_to_the_urns_contracts() {
        let build = |is_v2: bool, projected: bool, query: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = query
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let f = parse_catalog_filters(&pairs).unwrap();
            let mut scope = CatalogScope::new(Catalogue::Mainnet, vec![ChainNet::Matic]);
            scope.reads_book = true;
            scope.projected = projected;
            scope.v3_mints = scope.nets.clone();
            scope.v3_resales = scope.nets.clone();
            let now = chrono::Utc::now().naive_utc();
            build_catalog_page_query(&f, is_v2, now, None, false, Some(&scope), None).0
        };
        let page = |query: &[(&str, &str)]| build(true, false, query);
        let contract = "0x0000000000000000000000000000000000000001";
        let urn = format!("urn:decentraland:matic:collections-v2:{contract}:0");
        let of_urns =
            "ARRAY(SELECT DISTINCT i.contract_address::text FROM shop.items i WHERE i.urn = ANY(";
        let sql = page(&[
            ("urn", urn.as_str()),
            ("network", "MATIC"),
            ("isOnSale", "true"),
            ("first", "1"),
        ]);
        let book = sql.split("legacy_orders AS (").nth(1).unwrap();
        assert!(
            book.contains(&format!("o.contract_address = ANY({of_urns}")),
            "{sql}"
        );
        // Every trade leg the same page by ID bounds, and only those.
        let id = format!("{contract}-0");
        let by_id = page(&[("id", id.as_str()), ("isOnSale", "true"), ("first", "1")]);
        let legs = by_id.matches("IN (SELECT unnest($").count();
        assert!(legs > 0, "{by_id}");
        assert_eq!(
            sql.matches(&format!("IN (SELECT unnest({of_urns}")).count(),
            legs,
            "{sql}"
        );
        assert_eq!(sql.matches("IN (SELECT unnest(").count(), legs, "{sql}");
        let sql = build(false, true, &[("urn", urn.as_str()), ("isOnSale", "true")]);
        assert!(
            sql.contains(&format!("q.contract = ANY({of_urns}")),
            "projected rows: {sql}"
        );
        let sql = page(&[
            ("urn", urn.as_str()),
            ("contractAddress", contract),
            ("isOnSale", "true"),
        ]);
        assert!(!sql.contains(of_urns), "{sql}");
        assert!(sql.contains("o.contract_address = ANY($"), "{sql}");
        let sql = page(&[("network", "MATIC"), ("isOnSale", "true")]);
        assert!(!sql.contains("o.contract_address = ANY("), "{sql}");
    }

    #[tokio::test]
    async fn pick_revision_does_not_accept_an_old_inflight_fill_and_keeps_outage_fallback() {
        let cache = Arc::new(Cache::new(Duration::from_secs(300)));
        let ids = vec!["urn:fixture".to_owned()];
        let old = Arc::new(Vec::new());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let filling = {
            let cache = cache.clone();
            let ids = ids.clone();
            let old = old.clone();
            tokio::spawn(async move {
                cache
                    .picks_or_fetch(ids, || async {
                        started_tx.send(()).unwrap();
                        release_rx.await.unwrap();
                        Ok(old)
                    })
                    .await
                    .unwrap()
            })
        };
        started_rx.await.unwrap();
        cache
            .picks_revision
            .store(1, std::sync::atomic::Ordering::Release);
        release_tx.send(()).unwrap();
        filling.await.unwrap();
        let fallback = cache
            .picks_or_fetch(ids.clone(), || async {
                Err(ApiError::bad_request("database unavailable"))
            })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&old, &fallback));
        let new = Arc::new(Vec::new());
        let current = cache
            .picks_or_fetch(ids.clone(), || async { Ok(new.clone()) })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&new, &current));
        let hit = cache
            .picks_or_fetch(ids, || async {
                panic!("hot display hit must not query SQL")
            })
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&new, &hit));
    }

    #[tokio::test]
    async fn pick_local_invalidation_rejects_an_inflight_fill() {
        let cache = Cache::new(Duration::from_secs(300));
        let ids = vec!["urn:fixture".to_owned()];
        cache
            .picks_or_fetch(ids.clone(), || async {
                cache.invalidate();
                Ok(Arc::new(Vec::new()))
            })
            .await
            .unwrap();
        assert!(cache.picks.get_stale(&ids).is_none());
    }

    #[tokio::test]
    async fn slow_pick_refills_do_not_block_unrelated_cold_keys() {
        let cache = Arc::new(Cache::new(Duration::from_secs(300)));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let slow = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .picks_or_fetch(vec!["slow".into()], || async {
                        started_tx.send(()).unwrap();
                        std::future::pending().await
                    })
                    .await
            })
        };
        started_rx.await.unwrap();
        tokio::time::timeout(
            Duration::from_millis(100),
            cache.picks_or_fetch(vec!["cold".into()], || async { Ok(Arc::new(Vec::new())) }),
        )
        .await
        .expect("unrelated keys fill concurrently")
        .unwrap();
        slow.abort();
        let _ = slow.await;
        cache
            .picks_or_fetch(vec!["slow".into()], || async { Ok(Arc::new(Vec::new())) })
            .await
            .expect("cancelled leader releases its key");
    }

    #[tokio::test]
    async fn pick_statement_deadline_releases_a_single_connection_pool() {
        let Some(db) = super::super::tests::support::OwnDb::create("pick_statement_deadline").await
        else {
            return;
        };
        let reader = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*db.pool.connect_options()).clone())
            .await
            .unwrap();
        let mut lock = db.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.picks IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(4),
            super::super::lists::picks_stats(&reader, &["fixture".into()], None),
        )
        .await
        .expect("server cancels before request deadline");
        let Err(ApiError::Database(error)) = result else {
            panic!("expected a PostgreSQL statement timeout");
        };
        let sqlx::Error::Database(error) = &*error else {
            panic!("expected a PostgreSQL statement timeout");
        };
        assert_eq!(error.code().as_deref(), Some("57014"));
        tokio::time::timeout(
            Duration::from_secs(1),
            sqlx::query("SELECT 1").execute(&reader),
        )
        .await
        .expect("cancelled statement releases the pool connection")
        .unwrap();
        lock.rollback().await.unwrap();
        reader.close().await;
        db.drop().await;
    }

    #[tokio::test]
    async fn the_book_memo_key_changes_at_the_exact_expiry_boundary() {
        let Some(db) = super::super::tests::support::OwnDb::create("catalog_book_expiry").await
        else {
            return;
        };
        let state = MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::Settings::for_tests(),
        );
        sqlx::raw_sql(
            "INSERT INTO shop.legacy_order (network,marketplace_address,order_id,
               contract_address,token_id,seller,price,expires_at,status,created_block,
               created_log,created_at,updated_block,updated_log,updated_at)
             VALUES ('matic',repeat('a',42),'book',repeat('b',42),1,repeat('c',42),
               20,2001,'open',1,0,1,1,0,1);
             INSERT INTO shop.chain_cursor (indexer,network,chain_id,start_block,last_block,folded_block,folded_at,full_history)
             VALUES ('nft','matic',137,0,105,100,timezone('UTC',now()),true)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let scope = CatalogScope::new(Catalogue::Mainnet, vec![ChainNet::Matic]);
        let mut read = catalogue::begin_unchecked(&state).await;
        read.now = chrono::DateTime::from_timestamp_millis(2000).unwrap();
        let first = read_book_copy(&mut read, &scope.nets, true).await.unwrap();
        assert_eq!(first[0].3, Some(2001));
        read.now = chrono::DateTime::from_timestamp_millis(2001).unwrap();
        let next = read_book_copy(&mut read, &scope.nets, true).await.unwrap();
        assert_eq!(next[0].3, None);
        assert_eq!(first[0].1, next[0].1);
        assert_eq!(first[0].2, next[0].2);
        assert_ne!(first, next);
        drop(read);
        db.drop().await;
    }

    #[tokio::test]
    async fn ranked_catalog_pages_match_the_full_book() {
        let Some(db) = super::super::tests::support::OwnDb::create("catalog_prefix").await else {
            return;
        };
        let state = MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            super::super::Settings::for_tests(),
        );
        let contract = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let owner = "0xcccccccccccccccccccccccccccccccccccccccc";
        let unrelated = "0xdddddddddddddddddddddddddddddddddddddddd";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections
                (network,contract_address,chain_id,name,creator,owner,urn,is_completed,
                 is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at)
             SELECT network,'{contract}',chain,'Fixture','{owner}','{owner}',
                 'urn:fixture:'||network,true,true,false,1,1,1,now()
             FROM (VALUES ('ethereum',1),('matic',137)) chains(network,chain);
             INSERT INTO shop.items
                (network,contract_address,item_id,chain_id,item_type,urn,creator,rarity,
                 total_supply,max_supply,available,price,name,category,first_listed_at,
                 created_at,updated_at,reviewed_at,mirrored_at,
                 search_is_collection_approved,search_is_store_minter)
             SELECT network,'{contract}',id,chain,kind,'urn:fixture:'||network||':'||id,
                 '{owner}','common',1,10,9,price,'Fixture','hat',listed,1,1,1,now(),true,mint
             FROM (VALUES ('ethereum',1,1,'wearable_v1',90,NULL::bigint,false),
                          ('matic',137,1,'wearable_v2',90,1,false),
                          ('matic',137,2,'wearable_v2',7,2,true),
                          ('ethereum',1,3,'wearable_v1',0,3,false)) items(network,chain,id,kind,price,listed,mint);
             INSERT INTO shop.nft
               (network,contract_address,token_id,owner,item_id,wearable_id,minted_block,minted_at,
                transferred_block,transferred_log,transferred_at)
             VALUES ('ethereum','{contract}',1,'{owner}',NULL,'1',1,1,1,0,1),
                    ('ethereum','{contract}',2,'{owner}',NULL,'1',1,1,1,0,1),
                    ('ethereum','{contract}',3,'{owner}',NULL,'1',1,1,1,0,1),
                    ('matic','{contract}',{ITEM_ID_SHIFT}::numeric+1,'{owner}',1,NULL,1,1,1,0,1),
                    ('matic','{contract}',{ITEM_ID_SHIFT}::numeric+2,'{owner}',1,NULL,1,1,1,0,1);
             INSERT INTO shop.legacy_order
               (network,marketplace_address,order_id,contract_address,token_id,seller,price,expires_at,status,
                created_block,created_log,created_at,updated_block,updated_log,updated_at)
             SELECT network,'{contract}',token::text,'{contract}',token,'{owner}',price,expiry,'open',1,0,1,1,0,1
             FROM (VALUES ('ethereum',1::numeric,5,5000),('ethereum',2,80,5000),('ethereum',3,1,2000),
                          ('matic',{ITEM_ID_SHIFT}::numeric+1,5,5000),
                          ('matic',{ITEM_ID_SHIFT}::numeric+2,90,5000)) offers(network,token,price,expiry)
             UNION ALL
             SELECT 'matic','{contract}','extra-'||g,'{unrelated}',g,'{owner}',8,5000,'open',1,0,1,1,0,1
             FROM generate_series(1,{CATALOG_PRICE_PREFIX_LIMIT}) g;"
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        super::super::owned_items::test_support::publish(
            &db.pool,
            &ChainNet::ALL,
            false,
            std::time::Duration::ZERO,
        )
        .await;
        let mut scope = CatalogScope::new(Catalogue::Mainnet, ChainNet::ALL.to_vec());
        scope.reads_book = true;
        for ties in [false, true] {
            if ties {
                sqlx::raw_sql(
                    "UPDATE shop.legacy_order SET price=5 WHERE order_id LIKE 'extra-%';
                     UPDATE shop.items SET price=5, search_is_store_minter=true WHERE item_id=1;",
                )
                .execute(&db.pool)
                .await
                .unwrap();
            }
            let mut read = catalogue::begin_unchecked(&state).await;
            read.now = chrono::DateTime::from_timestamp_millis(2000).unwrap();
            for (skip, expected_coverage) in [(0, !ties), (1, !ties), (2, false), (12, false)] {
                let f = CatalogFilters {
                    sort_by: Some(CatalogSortBy::Cheapest),
                    first: Some(2),
                    skip: Some(skip),
                    ..Default::default()
                };
                assert!(f.uses_price_prefix());
                let now = read.now.naive_utc();
                let ranked = rank_catalog_page(&mut read, &f, false, Some(&scope))
                    .await
                    .unwrap();
                assert_eq!(ranked.is_some(), expected_coverage);
                let (old, args) =
                    build_catalog_page_query(&f, false, now, None, false, Some(&scope), None);
                let expected = sqlx::query_with(sqlx::AssertSqlSafe(old), args)
                    .fetch_all(&mut *read.tx)
                    .await
                    .unwrap();
                let legacy: Vec<_> = expected.iter().map(row_to_item).collect();
                let (page, total) = fetch_page(&state, &mut read, &f, false, Some(&scope))
                    .await
                    .unwrap();
                assert_eq!(total, 4, "skip={skip}, ties={ties}");
                assert_eq!(
                    serde_json::to_value(&page).unwrap(),
                    serde_json::to_value(&legacy).unwrap(),
                    "skip={skip}, ties={ties}"
                );
                if skip == 0 {
                    assert_eq!(page[0].network, Network::Ethereum);
                    assert_eq!(page[1].network, Network::Matic);
                    assert_eq!(page[0].min_listing_price.as_deref(), Some("5"));
                    assert_eq!(page[0].max_listing_price.as_deref(), Some("80"));
                    assert_eq!(page[1].max_listing_price.as_deref(), Some("90"));
                }
            }
        }

        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.legacy_order
                (network,marketplace_address,order_id,contract_address,token_id,seller,price,expires_at,
                 status,created_block,created_log,created_at,updated_block,updated_log,updated_at)
             SELECT 'ethereum','{contract}','extra-eth-'||g,'{unrelated}',g,'{owner}',2,5000,'open',
                    1,0,1,1,0,1
             FROM generate_series(1,{CATALOG_PRICE_PREFIX_LIMIT}) g;
             UPDATE shop.legacy_order SET price=8
             WHERE network='matic' AND contract_address='{unrelated}';"
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        let mut read = catalogue::begin_unchecked(&state).await;
        read.now = chrono::DateTime::from_timestamp_millis(2000).unwrap();
        let polygon = CatalogScope {
            reads_book: true,
            ..CatalogScope::new(Catalogue::Mainnet, vec![ChainNet::Matic])
        };
        for (skip, expected_price) in [(0, Some("90")), (1, None)] {
            let filters = parse_catalog_filters(&pairs(&[
                ("network", "MATIC"),
                ("first", "1"),
                ("skip", &skip.to_string()),
            ]))
            .unwrap();
            // The cheaper Ethereum orders must stay out of the raw prefix.
            let ranked = rank_catalog_page(&mut read, &filters, false, Some(&polygon))
                .await
                .unwrap()
                .expect("the scoped Polygon prefix proves the page");
            assert_eq!(ranked.total, 2);
            let (sql, args) = build_catalog_page_query(
                &filters,
                false,
                read.now.naive_utc(),
                None,
                false,
                Some(&polygon),
                None,
            );
            let expected = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                .fetch_all(&mut *read.tx)
                .await
                .unwrap();
            let (page, total) = fetch_page(&state, &mut read, &filters, false, Some(&polygon))
                .await
                .unwrap();
            assert_eq!(total, 2);
            assert_eq!(page[0].network, Network::Matic);
            assert_eq!(page[0].max_listing_price.as_deref(), expected_price);
            assert_eq!(
                serde_json::to_value(&page).unwrap(),
                serde_json::to_value(expected.iter().map(row_to_item).collect::<Vec<_>>()).unwrap()
            );
        }
        for targeted in [
            CatalogFilters {
                contract_addresses: vec![contract.to_owned()],
                ..Default::default()
            },
            CatalogFilters {
                ids: vec![format!("{contract}-1")],
                ..Default::default()
            },
            CatalogFilters {
                item_id: Some("1".to_owned()),
                ..Default::default()
            },
        ] {
            let filters = CatalogFilters {
                sort_by: Some(CatalogSortBy::Cheapest),
                first: Some(2),
                ..targeted
            };
            assert!(!filters.uses_price_prefix());
            let (page, total) = fetch_page(&state, &mut read, &filters, false, Some(&scope))
                .await
                .unwrap();
            assert_eq!(page.len(), 2);
            assert_eq!(page[0].network, Network::Ethereum);
            assert_eq!(page[1].network, Network::Matic);
            let expected_total = if filters.contract_addresses.is_empty() {
                2
            } else {
                4
            };
            assert_eq!(total, expected_total);
        }
        drop(read);

        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "DELETE FROM shop.legacy_order WHERE contract_address = '{unrelated}';
             UPDATE shop.chain_cursor SET last_block = 101
             WHERE indexer = 'nft' AND network = 'matic';
             INSERT INTO shop.nft_event
                (network, block_number, log_index, block_time, kind, emitter, contract_address,
                 token_id, from_address, to_address)
             VALUES ('matic', 101, 1, 2, 'transfer', '{contract}', '{contract}',
                     {ITEM_ID_SHIFT}::numeric+2, '{owner}', '{unrelated}');"
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        let mut read = catalogue::begin_unchecked(&state).await;
        read.now = chrono::DateTime::from_timestamp_millis(2000).unwrap();
        let filters = CatalogFilters {
            sort_by: Some(CatalogSortBy::Cheapest),
            first: Some(8),
            ..Default::default()
        };
        let ranked = rank_catalog_page(&mut read, &filters, false, Some(&scope))
            .await
            .unwrap()
            .expect("the exhausted prefix proves even the unpriced item");
        assert_eq!(ranked.items.len(), 4);
        let (page, total) = fetch_page(&state, &mut read, &filters, false, Some(&scope))
            .await
            .unwrap();
        assert_eq!(total, 4);
        assert_eq!(page.len(), 4);
        assert_eq!(page[1].network, Network::Matic);
        assert_eq!(page[1].max_listing_price.as_deref(), Some("5"));
        assert_eq!(page[3].min_listing_price, None);
        assert!(
            !CatalogFilters {
                skip: Some(MAX_PAGE_LIMIT),
                ..filters
            }
            .uses_price_prefix()
        );
        drop(read);

        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "UPDATE shop.legacy_order SET price=1, created_at=99
             WHERE network='matic' AND token_id={ITEM_ID_SHIFT}::numeric+2;
             UPDATE shop.items SET search_is_store_minter=false WHERE item_id=1;
             UPDATE shop.items SET item_type='emote_v1', search_is_store_minter=true
             WHERE network='ethereum' AND item_id=3;"
        )))
        .execute(&db.pool)
        .await
        .unwrap();
        let mut read = catalogue::begin_unchecked(&state).await;
        read.now = chrono::DateTime::from_timestamp_millis(2000).unwrap();
        for (book, network) in [(&scope, None), (&polygon, Some(Network::Matic))] {
            for (sort, sale) in [
                (CatalogSortBy::RecentlyListed, None),
                (CatalogSortBy::RecentlyListed, Some(true)),
                (CatalogSortBy::Cheapest, Some(true)),
                (CatalogSortBy::RecentlySold, Some(true)),
            ] {
                for skip in [0, 1, 7] {
                    let f = CatalogFilters {
                        sort_by: Some(sort),
                        network,
                        is_on_sale: sale,
                        category: sale.map(|_| NftCategory::Wearable),
                        first: Some(1),
                        skip: Some(skip),
                        ..Default::default()
                    };
                    let ranked = rank_catalog_page(&mut read, &f, false, Some(book))
                        .await
                        .unwrap()
                        .expect("exact listing rank");
                    let expected_total = match (network, sale) {
                        (Some(_), _) => 2,
                        (None, Some(_)) => 3,
                        (None, None) => 4,
                    };
                    assert_eq!(ranked.total, expected_total);
                    assert_eq!(ranked.items.is_empty(), skip == 7);
                    let (sql, args) = build_catalog_page_query(
                        &f,
                        false,
                        read.now.naive_utc(),
                        None,
                        false,
                        Some(book),
                        None,
                    );
                    let expected = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                        .fetch_all(&mut *read.tx)
                        .await
                        .unwrap();
                    let (page, total) = fetch_page(&state, &mut read, &f, false, Some(book))
                        .await
                        .unwrap();
                    assert_eq!(total, expected_total);
                    assert_eq!(
                        serde_json::to_value(&page).unwrap(),
                        serde_json::to_value(expected.iter().map(row_to_item).collect::<Vec<_>>())
                            .unwrap(),
                        "{sort:?}, {sale:?}, {network:?}, offset {skip}"
                    );
                }
            }
        }
        let zero_page = CatalogFilters {
            sort_by: Some(CatalogSortBy::RecentlyListed),
            is_on_sale: Some(true),
            first: Some(0),
            ..Default::default()
        };
        assert!(zero_page.listing_rank_sort().is_none());
        let (page, total) = fetch_page(&state, &mut read, &zero_page, false, Some(&scope))
            .await
            .unwrap();
        assert!(page.is_empty());
        assert_eq!(total, 0);
        drop(read);
        db.drop().await;
    }

    fn pairs(raw: &[(&str, &str)]) -> Vec<(String, String)> {
        raw.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn wearable_item() -> CatalogItem {
        CatalogItem {
            id: "0xc-1".into(),
            beneficiary: Some("0xbeef".into()),
            item_id: "1".into(),
            name: "hat".into(),
            thumbnail: "thumb".into(),
            url: "/contracts/0xc/items/1".into(),
            urn: "urn:x".into(),
            category: "wearable",
            contract_address: "0xc".into(),
            rarity: "epic".into(),
            available: 2,
            is_on_sale: true,
            trade_id: Some("t-1".into()),
            creator: "0xcr".into(),
            data: ItemData::Wearable {
                wearable: WearableData {
                    description: Some("d".into()),
                    category: Some("hat".into()),
                    body_shapes: vec!["BaseMale".into()],
                    rarity: "epic".into(),
                    is_smart: false,
                },
            },
            network: Network::Ethereum,
            chain_id: ChainId::EthereumMainnet,
            price: "10".into(),
            created_at: 1,
            updated_at: 2,
            reviewed_at: 3,
            first_listed_at: Some(99),
            sold_at: 4,
            min_price: Some("7".into()),
            max_listing_price: Some("20".into()),
            min_listing_price: Some("7".into()),
            listings: Some(3),
            owners: Some(5),
            picks: None,
        }
    }

    fn emote_item() -> CatalogItem {
        CatalogItem {
            id: "0xe-3".into(),
            beneficiary: None,
            item_id: "3".into(),
            name: "dance".into(),
            thumbnail: "et".into(),
            url: "/contracts/0xe/items/3".into(),
            urn: "urn:e".into(),
            category: "emote",
            contract_address: "0xe".into(),
            rarity: "rare".into(),
            available: 1,
            is_on_sale: false,
            trade_id: None,
            creator: "0xec".into(),
            data: ItemData::Emote {
                emote: json!({ "description": "edesc", "category": "dance", "bodyShapes": ["BaseFemale"], "rarity": "rare", "loop": true, "hasGeometry": false, "hasSound": true, "outcomeType": "win" }),
            },
            network: Network::Matic,
            chain_id: ChainId::MaticMainnet,
            price: "0".into(),
            created_at: 10,
            updated_at: 20,
            reviewed_at: 30,
            first_listed_at: None,
            sold_at: 40,
            min_price: None,
            max_listing_price: None,
            min_listing_price: None,
            listings: None,
            owners: None,
            picks: None,
        }
    }

    /// The listing rank never runs with a concrete contract, item or price
    /// filter: those pages keep the scoped full query. (`live` would carry
    /// the contract and price predicates into the rank's fenced scan; only
    /// `listing_rank_sort` keeps them out.)
    #[test]
    fn the_listing_rank_runs_only_without_contract_item_or_price_filters() {
        let shallow = || CatalogFilters {
            sort_by: Some(CatalogSortBy::RecentlyListed),
            is_on_sale: Some(true),
            first: Some(24),
            ..Default::default()
        };
        assert_eq!(
            shallow().listing_rank_sort(),
            Some(CatalogSortBy::RecentlyListed)
        );
        let contract = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        for (filter, f) in [
            (
                "contract_addresses",
                CatalogFilters {
                    contract_addresses: vec![contract.to_string()],
                    ..shallow()
                },
            ),
            (
                "ids",
                CatalogFilters {
                    ids: vec![format!("{contract}-1")],
                    ..shallow()
                },
            ),
            (
                "item_id",
                CatalogFilters {
                    item_id: Some("1".to_string()),
                    ..shallow()
                },
            ),
            (
                "min_price",
                CatalogFilters {
                    min_price: Some("1".to_string()),
                    ..shallow()
                },
            ),
            (
                "max_price",
                CatalogFilters {
                    max_price: Some("1".to_string()),
                    ..shallow()
                },
            ),
        ] {
            assert_eq!(f.listing_rank_sort(), None, "{filter}");
        }
    }

    /// Every Polygon listing rank reads the live orders once, behind the
    /// `OFFSET 0` fence, and joins the candidates on the item ID that
    /// subquery computes. Without the fence the planner may rescan a
    /// contract's open book per candidate (#2896). The live predicates (open,
    /// unexpired, in a Polygon mainnet collection) stay inside the fence: out
    /// of it, the scan would read the whole book, or rank filled and expired
    /// orders.
    #[test]
    fn the_listing_rank_joins_candidates_to_one_fenced_scan_of_the_live_orders() {
        let fenced = "div(o.token_id, $SHIFT::numeric) AS item_id \
             FROM shop.legacy_order o \
             JOIN shop.collections c ON c.network = o.network AND c.contract_address = o.contract_address \
             WHERE o.network = 'matic' AND"
            .replace("$SHIFT", ITEM_ID_SHIFT);
        let joined = "OFFSET 0 ) o JOIN listing_rank_items ranked ON ranked.network = 'matic' \
             AND ranked.contract_address = o.contract_address AND ranked.item_id = o.item_id";
        for nets in [ChainNet::ALL.to_vec(), vec![ChainNet::Matic]] {
            let mut scope = CatalogScope::new(Catalogue::Mainnet, nets.clone());
            scope.reads_book = true;
            for sort in [
                CatalogSortBy::RecentlyListed,
                CatalogSortBy::Cheapest,
                CatalogSortBy::RecentlySold,
            ] {
                let f = CatalogFilters {
                    sort_by: Some(sort),
                    is_on_sale: Some(true),
                    first: Some(24),
                    ..Default::default()
                };
                assert_eq!(f.listing_rank_sort(), Some(sort));
                let sql = build_catalog_listing_rank(&f, &scope, 0, sort)
                    .sql
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(sql.contains(&fenced), "{nets:?} {sort:?}: {sql}");
                assert!(sql.contains(joined), "{nets:?} {sort:?}: {sql}");
                let start = sql.find("AS item_id FROM shop.legacy_order o").unwrap();
                let end = start + sql[start..].find(joined).unwrap();
                let inside = &sql[start..end];
                for predicate in [
                    "o.network = 'matic'",
                    "c.chain_id = 137",
                    "o.status = 'open'",
                    "o.expires_at >",
                ] {
                    assert!(
                        inside.contains(predicate),
                        "{nets:?} {sort:?}: {predicate} left the fence: {sql}"
                    );
                }
            }
        }
    }

    #[test]
    fn catalog_page_serializes_byte_identical_to_data_total() {
        let stats = PickStats {
            count: 8,
            item_id: "0xc-1".into(),
            picked_by_user: Some(true),
        };
        for picks in [
            vec![None, None],
            vec![Some(stats.clone()), None],
            vec![None, Some(stats.clone())],
        ] {
            let items = vec![wearable_item(), emote_item()];
            let mut expected = items.clone();
            for (item, pick) in expected.iter_mut().zip(&picks) {
                item.picks = pick.clone();
            }
            let expected = serde_json::to_string(&super::super::wire::DataTotal {
                data: expected,
                total: 7,
            })
            .unwrap();
            let got = serde_json::to_string(&CatalogPage {
                page: Arc::new((items, 7)),
                picks,
            })
            .unwrap();
            assert_eq!(got, expected);
        }
    }

    /// The squid's Polygon minter check takes OffChainMarketplace v1, v2 and v3, which
    /// the contract map names MarketplaceV3, V4 and V5.
    #[test]
    fn every_polygon_offchain_marketplace_version_is_a_minter() {
        let map: serde_json::Value =
            serde_json::from_slice(crate::evm::contracts::ADDRESSES_JSON).unwrap();
        for network in ["matic", "amoy"] {
            for key in ["MarketplaceV3", "MarketplaceV4", "MarketplaceV5"] {
                let address = map[network][key]
                    .as_str()
                    .unwrap_or_else(|| panic!("{network} {key} missing"))
                    .to_lowercase();
                assert!(
                    OFFCHAIN_MARKETPLACE_MINTERS.contains(&address.as_str()),
                    "{network} {key}"
                );
            }
        }
    }

    /// The pinned upstream `/v1/catalog?first=1` answer (tests/fixtures/upstream/catalog-first1.json
    /// of the old crate): every key, in kind.
    #[test]
    fn a_catalog_item_carries_every_upstream_key() {
        let v = serde_json::to_value(wearable_item()).unwrap();
        for key in [
            "id",
            "beneficiary",
            "itemId",
            "name",
            "thumbnail",
            "url",
            "urn",
            "category",
            "contractAddress",
            "rarity",
            "available",
            "isOnSale",
            "creator",
            "data",
            "network",
            "chainId",
            "price",
            "createdAt",
            "updatedAt",
            "reviewedAt",
            "firstListedAt",
            "soldAt",
            "minPrice",
            "maxListingPrice",
            "minListingPrice",
            "listings",
            "owners",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        assert_eq!(v["data"]["wearable"]["isSmart"], false);
        assert_eq!(v["network"], "ETHEREUM");
        assert_eq!(v["chainId"], 1);
        assert_eq!(v["tradeId"], "t-1");
        let e = serde_json::to_value(emote_item()).unwrap();
        assert!(
            e.get("tradeId").is_none() && e.get("minPrice").is_none(),
            "absent optionals are omitted"
        );
        assert_eq!(e["maxListingPrice"], serde_json::Value::Null);
        assert_eq!(e["data"]["emote"]["loop"], true);
    }

    #[test]
    fn filters_parse_with_upstream_defaults() {
        let f = parse_catalog_filters(&pairs(&[
            ("first", "34"),
            ("id", "0x7dd2c14796d6a411439f3ed465071fb1626084a8-0"),
            ("id", "0x0bf152a83a6fc55066c2b664b164ca2916ad38f5-2"),
        ]))
        .unwrap();
        assert_eq!(f.first, Some(34));
        assert_eq!(f.skip, Some(0));
        assert_eq!(
            f.sort_by,
            Some(CatalogSortBy::Cheapest),
            "cheapest is the default sort"
        );
        assert_eq!(f.ids.len(), 2);
        assert_eq!(f.include_social_emotes, Some(true));
        let f = parse_catalog_filters(&pairs(&[
            ("isOnSale", "false"),
            ("rarity", "epic"),
            ("rarity", "bogus"),
            ("wearableGender", "male"),
            ("includeSocialEmotes", "false"),
            ("network", "MATIC"),
        ]))
        .unwrap();
        assert_eq!(f.is_on_sale, Some(false));
        assert_eq!(f.rarities, vec!["epic"]);
        assert_eq!(f.network, Some(Network::Matic));
        assert_eq!(f.include_social_emotes, Some(false));
        let f = parse_catalog_filters(&pairs(&[])).unwrap();
        assert_eq!((f.first, f.skip, f.is_on_sale), (Some(20), Some(0), None));
        // The price bounds are MANA (the legacy `parseEther`), bound as wei.
        let f = parse_catalog_filters(&pairs(&[("minPrice", "2"), ("maxPrice", "2.75")])).unwrap();
        assert_eq!(
            (f.min_price.as_deref(), f.max_price.as_deref()),
            (Some("2000000000000000000"), Some("2750000000000000000"))
        );
        let f = parse_catalog_filters(&pairs(&[("minPrice", " "), ("maxPrice", "")])).unwrap();
        assert_eq!((f.min_price, f.max_price), (None, None));
        for bad in ["abc", "1e18", "0.0000000000000000001"] {
            let err = parse_catalog_filters(&pairs(&[("minPrice", bad)])).unwrap_err();
            assert_eq!(err.message(), format!("Invalid minPrice value: {bad}"));
        }
    }

    #[test]
    fn the_v2_query_joins_the_open_trades_and_the_v1_query_does_not() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let f = CatalogFilters {
            first: Some(24),
            is_on_sale: Some(true),
            min_price: Some("1".into()),
            ..Default::default()
        };
        let (v2, _) = build_catalog_query(&f, true, now, None, false);
        assert!(
            v2.starts_with("WITH ") && v2.contains("unified_trades AS ("),
            "{v2}"
        );
        assert!(
            v2.contains("NOT EXISTS (SELECT 1 FROM shop.trade_cancellations"),
            "{v2}"
        );
        assert!(
            v2.contains("t.expires_at > $1 AND t.effective_since <= $1"),
            "the clock is a bound parameter: {v2}"
        );
        assert!(
            v2.contains(ITEM_ID_SHIFT),
            "nft-order legs map token -> item by the layout: {v2}"
        );
        assert!(v2.contains("items.search_is_collection_approved = true"));
        assert!(v2.contains("LIMIT $"), "{v2}");
        assert!(
            !v2.contains("now()"),
            "no moving clock in the predicate: {v2}"
        );
        assert!(v2.contains(&format!(
            "NULLIF(items.price, '{MAX_NUMERIC_NUMBER}'::numeric)"
        )));
        assert!(v2.contains("THEN offchain_orders.open_item_trade_price"));
        let (v1, _) = build_catalog_query(&f, false, now, None, false);
        assert!(!v1.contains("unified_trades"), "{v1}");
        assert!(v1.contains("NULL::text AS open_item_trade_id"), "{v1}");
        let (count, _) = build_catalog_query(&f, true, now, None, true);
        assert!(
            count.starts_with("WITH ")
                && count.contains("unified_trades AS (")
                && count.contains("SELECT COUNT(*)::int8 AS total")
                && !count
                    .replace(&listing_nft_tail_ctes_sql(), "")
                    .replace(&crate::market::trade_events::caught_up_sql("c"), "")
                    .contains("LIMIT"),
            "{count}"
        );
        let ids = CatalogFilters {
            ids: vec!["0xc-1".into()],
            search: Some("hat pirate".into()),
            ..Default::default()
        };
        let (sql, _) = build_catalog_query(&ids, true, now, None, false);
        assert!(
            sql.contains("items.contract_address = ANY(")
                && sql.contains("items.item_id = ANY(")
                && sql.contains("::text[]::numeric[])"),
            "{sql}"
        );
        assert!(
            sql.contains("array_position("),
            "a search with ids keeps the ids' order: {sql}"
        );
        assert_eq!(
            sql.matches("ILIKE").count(),
            4,
            "one name-or-collection arm per word: {sql}"
        );
        let sorted = CatalogFilters {
            sort_by: Some(CatalogSortBy::Suggested),
            ..Default::default()
        };
        let (sql, _) = build_catalog_query(&sorted, false, now, None, false);
        assert!(
            sql.contains("ORDER BY items.first_listed_at DESC NULLS LAST"),
            "suggested falls back to newest: {sql}"
        );
    }

    #[test]
    fn catalog_item_id_and_ids_predicates_stay_sargable_and_pair_exact() {
        let now = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let query = |f: CatalogFilters| build_catalog_query(&f, false, now, None, true).0;

        let canonical = query(CatalogFilters {
            item_id: Some("0".into()),
            ..Default::default()
        });
        assert!(canonical.contains("items.item_id = $"), "{canonical}");
        assert!(canonical.contains("::numeric"), "{canonical}");
        assert!(!canonical.contains("items.item_id::text"), "{canonical}");

        let empty_item = query(CatalogFilters {
            item_id: Some(String::new()),
            ..Default::default()
        });
        assert!(
            !empty_item.contains("FALSE") && !empty_item.contains("items.item_id ="),
            "empty item_id remains a no-op in catalog: {empty_item}"
        );

        for bad in ["00", "01", "not-a-number"] {
            let sql = query(CatalogFilters {
                item_id: Some(bad.into()),
                ..Default::default()
            });
            assert!(sql.contains(" AND FALSE "), "{bad}: {sql}");
        }

        let single = query(CatalogFilters {
            ids: vec!["0xc-1".into(), "0xc-2".into()],
            ..Default::default()
        });
        assert!(
            single.contains("items.contract_address = ANY(")
                && single.contains("items.item_id = ANY(")
                && !single.contains("unnest("),
            "{single}"
        );

        let multi = query(CatalogFilters {
            ids: vec!["0xc-1".into(), "0xd-2".into(), "0xc-1".into()],
            ..Default::default()
        });
        assert!(
            !multi.contains("items.contract_address = ANY(")
                && !multi.contains("items.item_id = ANY(")
                && multi.contains("(items.contract_address, items.item_id) IN (SELECT k.c, k.i::numeric FROM unnest("),
            "{multi}"
        );

        let malformed = query(CatalogFilters {
            ids: vec!["0xc-00".into(), "broken".into()],
            ..Default::default()
        });
        assert!(malformed.contains(" AND FALSE "), "{malformed}");
    }

    #[test]
    fn thumbnails_and_urns_normalize_as_before() {
        assert_eq!(
            fix_thumbnail(
                "https://peer.decentraland.org/lambdas/collections/contents/urn:decentraland:polygon:collections-v2:c5aaaa47d4ed16932d9970352afbd5e0df5a4925/thumbnail",
                "0"
            ),
            "https://peer.decentraland.org/lambdas/collections/contents/urn:decentraland:matic:collections-v2:0xc5aaaa47d4ed16932d9970352afbd5e0df5a4925:0/thumbnail"
        );
        assert_eq!(fix_thumbnail("", "1"), "");
        assert_eq!(
            fix_thumbnail(
                "https://x/urn:decentraland:mainnet:collections-v1:atari_launch:hat/thumbnail",
                "1"
            ),
            "https://x/urn:decentraland:ethereum:collections-v1:atari_launch:hat/thumbnail"
        );
        // A port, or a network word in the authority, moves no part of the URN; a
        // canonical URL, with or without them, comes back byte for byte.
        let contents = "https://peer.example:443/lambdas/collections/contents";
        assert_eq!(
            fix_thumbnail(
                &format!(
                    "{contents}/urn:decentraland:polygon:collections-v2:c5aaaa47d4ed16932d9970352afbd5e0df5a4925/thumbnail"
                ),
                "0"
            ),
            format!(
                "{contents}/urn:decentraland:matic:collections-v2:0xc5aaaa47d4ed16932d9970352afbd5e0df5a4925:0/thumbnail"
            )
        );
        for canonical in [
            format!("{contents}/urn:decentraland:matic:collections-v2:0xc5aaaa47d4ed16932d9970352afbd5e0df5a4925:0/thumbnail"),
            "https://polygon-mainnet.example:8443/contents/urn:decentraland:matic:collections-v2:0xabc:1/thumbnail".to_string(),
            "https://x/urn:decentraland:amoy:collections-v2:0xabc:1/thumbnail".to_string(),
            "https://x/urn:decentraland:matic:collections-thirdparty:brand:sneakers:1/thumbnail".to_string(),
            "urn:decentraland:matic:collections-v2:0xabc:0".to_string(),
            "https://x/thumbnail.png".to_string(),
        ] {
            assert_eq!(fix_thumbnail(&canonical, "7"), canonical);
        }
        // A URN only in the query or the fragment is the origin's, not the item's:
        // the URL comes back byte for byte. A URN in the path is repaired and the
        // query after it kept as it is.
        for opaque in [
            "https://cdn.example:8443/thumb.png?source=urn:decentraland:polygon:collections-v2:1111111111111111111111111111111111111111&sig=abc",
            "https://cdn.example/thumb.png#urn:decentraland:polygon:collections-v2:1111111111111111111111111111111111111111",
            "https://cdn.example/a-urn:decentraland:polygon:collections-v2:abc/thumbnail",
        ] {
            assert_eq!(fix_thumbnail(opaque, "5"), opaque);
        }
        assert_eq!(
            fix_thumbnail(
                &format!(
                    "{contents}/urn:decentraland:polygon:collections-v2:abc/thumbnail?sig=urn:decentraland:polygon:collections-v2:abc&v=1#urn:decentraland:mainnet:x"
                ),
                "5"
            ),
            format!(
                "{contents}/urn:decentraland:matic:collections-v2:0xabc:5/thumbnail?sig=urn:decentraland:polygon:collections-v2:abc&v=1#urn:decentraland:mainnet:x"
            )
        );
        // A URL with an empty path: the slash after `?` or `#` is the query's or the
        // fragment's, not a path segment's. A `://` in a relative URL's query is no
        // scheme: the path URN before it is repaired.
        let urn =
            "urn:decentraland:polygon:collections-v2:1111111111111111111111111111111111111111";
        for opaque in [
            format!("https://cdn.example?image=/{urn}/thumbnail&sig=abc"),
            format!("https://cdn.example#/{urn}/thumbnail"),
            format!("//cdn.example?image=/{urn}/thumbnail"),
        ] {
            assert_eq!(fix_thumbnail(&opaque, "5"), opaque);
        }
        assert_eq!(
            fix_thumbnail(
                &format!("/contents/{urn}/thumbnail?origin=https://cdn.example/x"),
                "5"
            ),
            "/contents/urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:5/thumbnail?origin=https://cdn.example/x"
        );
        assert_eq!(
            fix_thumbnail(&format!("//cdn.example:8443/{urn}/thumbnail"), "5"),
            "//cdn.example:8443/urn:decentraland:matic:collections-v2:0x1111111111111111111111111111111111111111:5/thumbnail"
        );
        // A bare contract followed by its item id gets only its `0x`.
        assert_eq!(
            fix_thumbnail(
                "https://x:80/urn:decentraland:polygon:collections-v2:abc:3/thumbnail",
                "3"
            ),
            "https://x:80/urn:decentraland:matic:collections-v2:0xabc:3/thumbnail"
        );
        let out = expand_urn_network_forms(&[
            "urn:decentraland:ethereum:collections-v1:0xabc:0".to_string()
        ]);
        assert!(out.contains(&"urn:decentraland:mainnet:collections-v1:0xabc:0".to_string()));
        assert_eq!(escape_like("50%_off\\"), "50\\%\\_off\\\\");
    }

    #[tokio::test]
    async fn sepolia_land_uses_its_ownership_publication_with_clock_skew() {
        use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA};
        use crate::market::chain_walk::ChainNet;
        let Some(db) = crate::test_db::OwnDatabase::create("listing_sepolia").await else {
            return;
        };
        let pool = &db.pool;
        let now = chrono::Utc::now().naive_utc();
        let signer = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        for land in [LAND_MAINNET, LAND_SEPOLIA] {
            sqlx::query(
                "INSERT INTO land_authz.index_cursor (network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started)
                 VALUES ($1, $2, $3, 101, 100, $4, true)",
            )
            .bind(land.network)
            .bind(land.land_registry)
            .bind(land.estate_registry)
            .bind(now + chrono::Duration::minutes(5))
            .execute(pool).await.unwrap();
            sqlx::query(
                "INSERT INTO land_authz.token_right (token_address,token_id,owner,updated_block,updated_log)
                 VALUES ($1, 1, $2, 90, 0)",
            )
            .bind(land.land_registry).bind(signer)
            .execute(pool).await.unwrap();
        }
        let backed = nft_trade_backed_sql(
            "$1::timestamp",
            "1::numeric",
            ChainNet::Ethereum.testnet_chain_id(),
            ChainNet::Matic.testnet_chain_id(),
            true,
        );
        let query = format!(
            "SELECT {backed} FROM (SELECT 'ETHEREUM' AS network, $2::text AS signer, gen_random_uuid() AS id) t
             CROSS JOIN (SELECT 3 AS asset_type, $3::text AS contract_address, gen_random_uuid() AS id) sent"
        );
        for (registry, expected) in [
            (LAND_SEPOLIA.land_registry, true),
            (LAND_MAINNET.land_registry, false),
        ] {
            let held: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(query.as_str()))
                .bind(now)
                .bind(signer)
                .bind(registry)
                .fetch_one(pool)
                .await
                .unwrap();
            assert_eq!(held, expected, "{registry}");
        }
        db.drop().await;
    }

    #[tokio::test]
    async fn amoy_listing_ownership_needs_a_verified_watched_collection() {
        use crate::market::chain_walk::ChainNet;
        let Some(db) = crate::test_db::OwnDatabase::create("listing_amoy").await else {
            return;
        };
        let pool = &db.pool;
        let now = chrono::Utc::now().naive_utc();
        let signer = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let contract = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.chain_cursor (indexer, network, chain_id, start_block, last_block, folded_block, folded_at, full_history)
             VALUES ('nft', 'matic', 80002, 0, 100, 100, timezone('UTC', now()), true);
             INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_at, transferred_log)
             VALUES ('matic', '{contract}', 1, '{signer}', 2, 2, 2, 2, 0);
             INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', '{contract}', 1);
             INSERT INTO shop.collections
               (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
             VALUES ('matic', '{contract}', 80002, 'Amoy', '{signer}', '{signer}', 'urn:amoy:collection', true, true, false, 1, 1, 1, now())"
        ))).execute(pool).await.unwrap();
        let backed = nft_trade_backed_sql(
            "$1::timestamp",
            "1::numeric",
            ChainNet::Ethereum.testnet_chain_id(),
            ChainNet::Matic.testnet_chain_id(),
            true,
        );
        let query = format!(
            "SELECT {backed} FROM (SELECT 'MATIC' AS network, $2::text AS signer, gen_random_uuid() AS id) t
             CROSS JOIN (SELECT 3 AS asset_type, $3::text AS contract_address, gen_random_uuid() AS id) sent"
        );
        let held = || async {
            sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(query.as_str()))
                .bind(now)
                .bind(signer)
                .bind(contract)
                .fetch_one(pool)
                .await
                .unwrap()
        };
        assert!(
            !held().await,
            "an unverified collection cannot prove ownership"
        );
        sqlx::query(
            "UPDATE shop.collections SET testnet_verified = true WHERE contract_address = $1",
        )
        .bind(contract)
        .execute(pool)
        .await
        .unwrap();
        assert!(
            held().await,
            "the verified and watched collection proves ownership"
        );
        sqlx::query(
            "DELETE FROM shop.nft_contract WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(contract)
        .execute(pool)
        .await
        .unwrap();
        assert!(
            !held().await,
            "removing the contract's watch withdraws the ownership proof"
        );
        db.drop().await;
    }

    /// Two open item orders for one item: the catalogue names the cheapest
    /// and its own price, never one order's id with another's price.
    #[tokio::test]
    async fn the_open_item_trade_id_and_price_come_from_one_order() {
        use crate::market::listings::{self, test_support};
        let Some(state) =
            crate::market::tests::support::state_with_db(super::super::Settings::for_tests()).await
        else {
            return;
        };
        let pool = &state.pool;
        crate::market::trade_events::tests::publish_cursors(pool).await;
        let contract = format!("0xc0ffee00{}", uuid::Uuid::new_v4().simple());
        let signer = test_support::signer().address().to_checksum(None);
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 1, 137, 'wearable_v2', $2, lower($3), 'common', 0, 10, 10, 0, '', 'Item', 'hat', 0, 0, 0, now())",
        )
        .bind(&contract)
        .bind(format!("urn:decentraland:matic:collections-v2:{contract}:1"))
        .bind(&signer)
        .execute(pool)
        .await
        .unwrap();
        let marketplace = listings::offchain_marketplace_v3(137).unwrap();
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 137, 'Minter fixture', lower($2), lower($2), $3, true, true, false, ARRAY[$4], 0, 0, 0, now())",
        )
        .bind(&contract)
        .bind(&signer)
        .bind(format!("urn:decentraland:matic:collections-v2:{contract}"))
        .bind(marketplace.address.to_lowercase())
        .execute(pool)
        .await
        .unwrap();
        let mut ids = Vec::new();
        for salt in ["0x21", "0x22"] {
            let mut order = test_support::parse(
                &test_support::trade_json_on(&signer, "0x00", 137)
                    .replace(
                        r#""type": "public_nft_order""#,
                        r#""type": "public_item_order""#,
                    )
                    .replace(r#""assetType": 3"#, r#""assetType": 4"#)
                    .replace(r#""tokenId": "42""#, r#""itemId": "1""#)
                    .replace(r#""salt": "0x1234""#, &format!(r#""salt": "{salt}""#)),
            );
            order.sent[0].contract_address = contract.clone();
            test_support::sign(&mut order, &marketplace);
            ids.push(
                listings::insert_trade(pool, &order, "MATIC", marketplace.address)
                    .await
                    .unwrap(),
            );
        }
        for id in &ids {
            crate::test_db::open_trade_verdict(pool, id).await;
        }
        // The greater id gets the lower price, so neither MAX pairs them.
        ids.sort();
        let (cheap, dear) = (ids[1].clone(), ids[0].clone());
        for (id, price) in [(&cheap, "5"), (&dear, "9")] {
            sqlx::query(
                "UPDATE shop.trade_assets_erc20 e SET amount = $2::numeric FROM shop.trade_assets a \
                 WHERE e.asset_id = a.id AND a.trade_id = $1::uuid",
            )
            .bind(id)
            .bind(price)
            .execute(pool)
            .await
            .unwrap();
        }
        let open_item_orders = || async {
            let mut b = Builder::new();
            let now_p = b.bind_time(chrono::Utc::now().naive_utc());
            let since_p = b.bind_opt_time(None);
            b.push("WITH ");
            b.push(&unified_trades_cte(&now_p, &since_p));
            build_offchain_orders_cte(&mut b, &CatalogFilters::default(), None);
            let contract_p = b.bind_string(contract.clone());
            b.push(&format!(
                " SELECT open_item_trade_id, open_item_trade_price::text FROM offchain_orders \
                  WHERE contract_address_sent = {contract_p}"
            ));
            sqlx::query_as_with::<_, (String, String), _>(sqlx::AssertSqlSafe(b.sql), b.args)
                .fetch_optional(pool)
                .await
                .unwrap()
        };
        assert_eq!(open_item_orders().await, Some((cheap, "5".to_string())));

        // A marketplace the collection does not list as a minter cannot sell its items.
        sqlx::query(
            "UPDATE shop.collections SET minters = ARRAY['0x0000000000000000000000000000000000000001'] \
             WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(&contract)
        .execute(pool)
        .await
        .unwrap();
        assert_eq!(open_item_orders().await, None);

        for id in &ids {
            sqlx::query("DELETE FROM shop.trades WHERE id = $1::uuid")
                .bind(id)
                .execute(pool)
                .await
                .unwrap();
        }
        for delete in [
            "DELETE FROM shop.items WHERE contract_address = $1",
            "DELETE FROM shop.collections WHERE contract_address = $1",
        ] {
            sqlx::query(delete)
                .bind(&contract)
                .execute(pool)
                .await
                .unwrap();
        }
    }
}

#[cfg(test)]
#[path = "unified_trades_parity.rs"]
mod unified_trades_parity;

#[cfg(test)]
#[path = "catalog_projection_tests.rs"]
mod projection_tests;
