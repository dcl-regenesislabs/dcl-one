//! `/v1/orders` and `/v1/orders/open-by-items` merge off-chain v3 NFT
//! listings backed by the published trade and ownership indexes with legacy
//! Marketplace orders.
//!
//! A node that walks the nft index reads both legs on one read-only
//! [`book_snapshot`]. The legacy order book must hold the published nft
//! fold on every requested network. Open LAND and estate orders also need
//! the land-authz index. An open legacy order whose seller no longer holds
//! the token reads as `transferred`. The v3 leg uses the shared trade query
//! to prove that a listing is open and backed by the NFT or LAND fold.
//!
//! A node that does not walk the index keeps the collections subgraph
//! reader for legacy orders. Its v3 leg uses the same published proof on
//! a short local snapshot. Both routes emit `x-listings-owner-check: checked`.
//!
//! The two legs are sorted together over the `first + skip` window. The
//! graph reader goes past its 5,000 skip by keyset, up to
//! `readers::DEEP_WINDOW` (a deeper window is a 400). The legacy total is
//! capped at 5,000 or at the deep window for a deeper page. The routes
//! parse `nftName` for compatibility with the legacy query builder.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderName, HeaderValue};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Row, Transaction};

use super::catalog::{ITEM_ID_SHIFT, unified_trades_cte, unified_trades_cte_of};
use super::chain_walk::ChainNet;
use super::graph;
use super::owned_items::{self, Rule};
use super::readers::{self, GraphPage, Ttl, index_read_error as read_error, seconds_to_ms};
use super::wire::{
    ApiError, ChainId, DataTotalString, InvalidParameterError, Network, Params, clamp_first,
    clamp_skip, network_and_chain, wire_chain,
};
use super::{MarketplaceState, SharedState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderSortBy {
    Oldest,
    RecentlyListed,
    RecentlyUpdated,
    Cheapest,
    IssuedIdAsc,
    IssuedIdDesc,
}

#[derive(Debug, Clone, Default)]
pub struct OrderFilters {
    pub first: Option<i64>,
    pub skip: Option<i64>,
    pub sort_by: Option<OrderSortBy>,
    pub marketplace_address: Option<String>,
    pub owner: Option<String>,
    pub buyer: Option<String>,
    pub contract_address: Option<String>,
    pub token_id: Option<String>,
    pub status: Option<String>,
    pub network: Option<Network>,
    pub item_id: Option<String>,
    pub nft_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "market/", rename_all = "camelCase")
)]
pub struct Order {
    pub id: String,
    #[serde(rename = "marketplaceAddress")]
    pub marketplace_address: String,
    #[serde(rename = "contractAddress")]
    pub contract_address: String,
    #[serde(rename = "tokenId")]
    pub token_id: Option<String>,
    pub owner: String,
    pub buyer: Option<String>,
    pub price: String,
    pub status: String,
    #[serde(rename = "expiresAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub expires_at: i64,
    #[serde(rename = "createdAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub created_at: i64,
    #[serde(rename = "updatedAt")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub updated_at: i64,
    pub network: Network,
    #[serde(rename = "chainId")]
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub chain_id: ChainId,
    #[serde(rename = "issuedId")]
    pub issued_id: Option<String>,
    #[serde(rename = "tradeId")]
    pub trade_id: Option<String>,
    /// Who a v3 listing pays (its received asset's beneficiary); not on the wire.
    #[serde(skip)]
    pub payee: Option<String>,
}

/// The sort keys both legs carry so one comparison orders the merged list.
#[derive(Debug, Clone)]
pub struct Keyed {
    pub order: Order,
    pub sort_price: String,
    pub sort_token_id: String,
}

pub fn from_seconds_to_milliseconds(time: f64) -> i64 {
    #[allow(clippy::cast_precision_loss, reason = "10^11 is exact in f64")]
    let threshold = super::nft_index::LEGACY_EXPIRY_UNIT_THRESHOLD as f64;
    if time < threshold {
        super::casts::f64_to_i64((time * 1000.0).round())
    } else {
        super::casts::f64_to_i64(time.round())
    }
}

pub fn parse_filters(pairs: &[(String, String)]) -> Result<OrderFilters, InvalidParameterError> {
    let p = Params::new(pairs);
    let sort_by = p
        .get_value(
            "sortBy",
            &[
                "oldest",
                "recently_listed",
                "recently_updated",
                "cheapest",
                "issued_id_asc",
                "issued_id_desc",
            ],
            None,
        )
        .map(|s| match s.as_str() {
            "oldest" => OrderSortBy::Oldest,
            "recently_updated" => OrderSortBy::RecentlyUpdated,
            "cheapest" => OrderSortBy::Cheapest,
            "issued_id_asc" => OrderSortBy::IssuedIdAsc,
            "issued_id_desc" => OrderSortBy::IssuedIdDesc,
            _ => OrderSortBy::RecentlyListed,
        });
    let network = p
        .get_value("network", &["ETHEREUM", "MATIC"], None)
        .map(|s| {
            if s == "ETHEREUM" {
                Network::Ethereum
            } else {
                Network::Matic
            }
        });
    Ok(OrderFilters {
        first: p.get_integer("first"),
        skip: p.get_integer("skip"),
        sort_by,
        marketplace_address: p.get_string("marketplaceAddress", None),
        owner: p.get_string("owner", None),
        buyer: p.get_string("buyer", None),
        contract_address: p.get_string("contractAddress", None),
        token_id: p.get_string("tokenId", None),
        status: p.get_string("status", None),
        network,
        item_id: p.get_string("itemId", None),
        nft_name: p.get_string("nftName", None),
    })
}

pub const OPEN_BY_ITEMS_MAX_ITEMS: usize = 200;
pub const OPEN_BY_ITEMS_DEFAULT_PER_CONTRACT: i64 = 500;
pub const OPEN_BY_ITEMS_MAX_PER_CONTRACT: i64 = 5000;

pub(crate) fn parse_open_by_items(
    pairs: &[(String, String)],
) -> Result<(Vec<(String, String)>, i64), InvalidParameterError> {
    let p = Params::new(pairs);
    let raw = p.get_list("item", &[]);
    if raw.is_empty() {
        return Err(InvalidParameterError::new("item", ""));
    }
    if raw.len() > OPEN_BY_ITEMS_MAX_ITEMS {
        return Err(InvalidParameterError::new(
            "item",
            format!("{} items (max {OPEN_BY_ITEMS_MAX_ITEMS})", raw.len()),
        ));
    }
    let mut items = Vec::with_capacity(raw.len());
    for entry in &raw {
        let Some(item) = super::wire::split_item_wire_id(entry) else {
            return Err(InvalidParameterError::new("item", entry.clone()));
        };
        items.push(item);
    }
    let per_contract = p
        .get_integer("perContract")
        .unwrap_or(OPEN_BY_ITEMS_DEFAULT_PER_CONTRACT)
        .clamp(1, OPEN_BY_ITEMS_MAX_PER_CONTRACT);
    Ok((items, per_contract))
}

const TRADE_ORDER_COLUMNS: &str = "u.id::text AS id, u.trade_contract AS marketplace_address, u.contract_address_sent AS nft_address, u.token_id, \
        u.amount_received::text AS price, u.signer AS owner, u.beneficiary AS payee, \
        (EXTRACT(EPOCH FROM u.created_at) * 1000)::bigint AS created_at, (EXTRACT(EPOCH FROM u.expires_at) * 1000)::bigint AS expires_at, \
        upper(u.network) AS network, u.chain_id::bigint AS chain_id, mod(u.token_id::numeric, SHIFT::numeric)::text AS issued_id";
const TRADE_ORDER_CAP: i64 = 1000;
const TRADE_ORDER_FROM: &str =
    "FROM unified_trades u WHERE u.type = 'public_nft_order' AND u.token_id IS NOT NULL";

/// The response header naming how the v3 listings were checked.
pub const OWNER_CHECK_HEADER: &str = "x-listings-owner-check";

fn stamp_owner_check(mut response: Response) -> Response {
    response.headers_mut().insert(
        HeaderName::from_static(OWNER_CHECK_HEADER),
        HeaderValue::from_static("checked"),
    );
    response
}

/// `$1` is now, `$2` the trades floor; `extra` binds from `$3`. A read whose
/// only filter is its network (`network`, the parameter naming it) is read
/// as an unfiltered one, from that network's candidates.
///
/// Both shapes order the rows the same way, ties broken before the cap: a
/// trade's verified payment legs (one row each) by their price, then their
/// payee, as a token's latest order is picked ([`latest_trade_order_sql`]).
/// Rows still tied after that are the same order on the wire, so the cap
/// returns the same rows whatever plan reads them.
fn trades_leg_sql(extra: &str, network: Option<&str>) -> String {
    let trades = unified_trades_cte("$1", "$2");
    let columns = TRADE_ORDER_COLUMNS.replace("SHIFT", ITEM_ID_SHIFT);
    let network_only = network.map(|p| format!(" AND lower(u.network) = {p}"));
    if extra.is_empty() || network_only.as_deref() == Some(extra) {
        // Process candidates in creation order and verify each before
        // the limit so a newer unbacked trade cannot displace an older
        // eligible one, and the read stops once the cap is full.
        let on = network
            .map(|p| format!(" AND lower(network) = {p}"))
            .unwrap_or_default();
        format!(
            "WITH {trades}
             SELECT verified.* FROM (
                 SELECT id, created_at FROM shop.trades
                 WHERE type = 'public_nft_order' AND expires_at > $1 AND effective_since <= $1{on}
                 ORDER BY created_at DESC, id::text ASC OFFSET 0
             ) candidate
             CROSS JOIN LATERAL (
                 SELECT {columns} {TRADE_ORDER_FROM} AND u.id = candidate.id OFFSET 0
             ) verified
             ORDER BY {order} LIMIT {TRADE_ORDER_CAP}",
            order = latest_trade_order_sql(
                "candidate.created_at",
                "candidate.id::text",
                "verified.price::numeric",
                "verified.payee",
            ),
        )
    } else {
        format!(
            "WITH {trades} SELECT {columns} {TRADE_ORDER_FROM} {extra}
             ORDER BY {order} LIMIT {TRADE_ORDER_CAP}",
            order = latest_trade_order_sql(
                "u.created_at",
                "u.id::text",
                "u.amount_received",
                "u.beneficiary",
            ),
        )
    }
}

/// An open v3 listing ([`TRADE_ORDER_COLUMNS`]' row) as an order: its id is the
/// trade's, and `tradeId` names it so a client cancels that trade.
pub(super) fn trade_row_order(r: &sqlx::postgres::PgRow) -> Order {
    let (network, _) = network_and_chain(&r.get::<String, _>("network"));
    // The trade's own chain, which the leg keeps to the served one.
    let chain_id = wire_chain(r.get("chain_id"), network);
    let created_at: i64 = r.get("created_at");
    Order {
        id: r.get("id"),
        trade_id: Some(r.get("id")),
        marketplace_address: r
            .get::<Option<String>, _>("marketplace_address")
            .unwrap_or_default(),
        contract_address: r.get("nft_address"),
        token_id: r.get("token_id"),
        owner: r.get("owner"),
        buyer: Some(String::new()),
        price: r.get("price"),
        status: "open".to_string(),
        expires_at: r.get("expires_at"),
        created_at,
        updated_at: created_at,
        network,
        chain_id,
        issued_id: r.get("issued_id"),
        payee: r.get("payee"),
    }
}

/// The newest open v3 listing of each `(network, contract, token, owner)`,
/// signed by that owner: the `order` an nft page carries when it has no
/// legacy one. One statement for the whole page; `network` is the
/// database name (`matic`, `ethereum`), the rest lowercase.
pub async fn open_trade_orders(
    state: &MarketplaceState,
    wanted: &[(String, String, String, String)],
) -> Result<HashMap<(String, String, String), Order>, Response> {
    if wanted.is_empty() {
        return Ok(Default::default());
    }
    let (mut tx, now) = trade_snapshot(state, &ChainNet::ALL).await?;
    open_trade_orders_on(state, &mut *tx, wanted, now.naive_utc())
        .await
        .map_err(super::readers::index_read_error)
}

/// Newest listing and a stable choice when timestamps tie. The caller
/// supplies the same millisecond and numeric projections used on the wire.
pub(super) fn latest_trade_order_sql(time: &str, id: &str, price: &str, payee: &str) -> String {
    format!("{time} DESC, {id} ASC, {price}, {payee}")
}

pub(super) async fn open_trade_orders_on<'e>(
    state: &MarketplaceState,
    conn: impl sqlx::PgExecutor<'e>,
    wanted: &[(String, String, String, String)],
    now: chrono::NaiveDateTime,
) -> Result<HashMap<(String, String, String), Order>, sqlx::Error> {
    let mut out = HashMap::new();
    if wanted.is_empty() {
        return Ok(out);
    }
    let sql = format!(
        "WITH {} SELECT DISTINCT ON (x.network, x.nft_address, x.token_id) x.* FROM (SELECT {} {TRADE_ORDER_FROM} \
           AND (lower(u.network), u.contract_address_sent, u.token_id, u.signer) IN \
               (SELECT * FROM unnest($3::text[], $4::text[], $5::text[], $6::text[]))) x \
         ORDER BY x.network, x.nft_address, x.token_id, {}",
        unified_trades_cte("$1", "$2"),
        TRADE_ORDER_COLUMNS.replace("SHIFT", ITEM_ID_SHIFT),
        latest_trade_order_sql("x.created_at", "x.id", "x.price::numeric", "x.payee")
    );
    let column = |i: usize| {
        wanted
            .iter()
            .map(|w| match i {
                0 => w.0.clone(),
                1 => w.1.clone(),
                2 => w.2.clone(),
                _ => w.3.clone(),
            })
            .collect::<Vec<String>>()
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(super::trades::mirrored_since(&state.settings, now))
        .bind(column(0))
        .bind(column(1))
        .bind(column(2))
        .bind(column(3))
        .fetch_all(conn)
        .await?;
    for r in &rows {
        let order = trade_row_order(r);
        out.insert(
            (
                order.network.db_name().to_string(),
                order.contract_address.clone(),
                order.token_id.clone().unwrap_or_default(),
            ),
            order,
        );
    }
    Ok(out)
}

fn keyed(order: Order, sort_token_id: String) -> Keyed {
    let price = order.price.strip_prefix('+').unwrap_or(&order.price);
    let sort_price = if price.bytes().all(|digit| digit.is_ascii_digit()) {
        price.trim_start_matches('0').to_string()
    } else {
        String::new()
    };
    Keyed {
        order,
        sort_price,
        sort_token_id,
    }
}

/// A short read keeps the mirror check, trade verdict and ownership proof
/// together. Release it before requesting legacy orders from the graph.
async fn trade_snapshot(
    state: &MarketplaceState,
    nets: &[ChainNet],
) -> Result<(Transaction<'static, Postgres>, DateTime<Utc>), Response> {
    let (mut tx, now) = order_snapshot(state).await?;
    super::trades::ready_checked_for_networks_on(state, &mut tx, nets, now)
        .await
        .map_err(|error| error.into_response(read_error))?;
    Ok((tx, now))
}

async fn order_snapshot(
    state: &MarketplaceState,
) -> Result<(Transaction<'static, Postgres>, DateTime<Utc>), Response> {
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| ApiError::from(e).into_response())?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|e| ApiError::from(e).into_response())?;
    super::nft_reads::set_read_timeout(&mut tx)
        .await
        .map_err(super::readers::index_read_error)?;
    // set_read_timeout establishes the snapshot before this instant.
    Ok((tx, Utc::now()))
}

/// The networks a read of `network` names (both without a filter).
fn nets_of(network: Option<Network>) -> &'static [ChainNet] {
    match network {
        Some(Network::Ethereum) => &[ChainNet::Ethereum],
        Some(Network::Matic) => &[ChainNet::Matic],
        None => &ChainNet::ALL,
    }
}

/// Whether `contract` is one of the node's LAND or Estate registries.
fn is_land_registry(state: &MarketplaceState, contract: &str) -> bool {
    let r = served(state);
    !r.land.is_empty()
        && (contract.eq_ignore_ascii_case(&r.land) || contract.eq_ignore_ascii_case(&r.estate))
}

/// Whether a read of `f` could answer an open (or `transferred`) LAND or
/// estate order, whose seller is checked against the land-authz index: the
/// filters leave Ethereum and the registries in, and an order that is open
/// (a sold or cancelled status, or a buyer, which only a sale sets, keeps
/// none). An item filter keeps none either: a registry token has no
/// `shop.nft` row, and the Ethereum item check reads that row's wearable.
fn reads_land(state: &MarketplaceState, f: &OrderFilters) -> bool {
    let open_possible = f.buyer.is_none()
        && !matches!(f.status.as_deref(), Some(s) if s != "open" && s != "transferred");
    let land_possible = match &f.contract_address {
        Some(c) => is_land_registry(state, c),
        None => !served(state).land.is_empty(),
    };
    open_possible && land_possible && f.network != Some(Network::Matic) && f.item_id.is_none()
}

#[derive(Clone, Copy)]
pub(super) enum BookRoute {
    Orders,
    OpenByItems,
    Activity,
    Catalog,
    Nfts,
    Owners,
}

impl BookRoute {
    fn label(self) -> &'static str {
        match self {
            Self::Orders => "orders",
            Self::OpenByItems => "open_by_items",
            Self::Activity => "activity",
            Self::Catalog => "catalog",
            Self::Nfts => "nfts",
            Self::Owners => "owners",
        }
    }
}

/// Order-book checks of fold publication, including reads refused there.
pub const FOLD_READ_CHECKS: dcl_metrics::CounterFamily<2> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_order_book_fold_read_checks_total",
    "Order-book checks of the NFT fold publication, by network and route.",
    Some(dcl_metrics::Unit::Count),
    &["network", "route"],
);
pub const UNPUBLISHED_FOLD_READS: dcl_metrics::CounterFamily<2> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_order_book_unpublished_fold_reads_total",
    "Order-book reads refused because the NFT fold has unpublished writes, by network and route.",
    Some(dcl_metrics::Unit::Count),
    &["network", "route"],
);
const BOOK_READINESS_REFUSALS: dcl_metrics::CounterFamily<3> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_order_book_readiness_refusals_total",
    "Reads refused by legacy order book readiness, by network, reason and route.",
    Some(dcl_metrics::Unit::Count),
    &["network", "reason", "route"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    FOLD_READ_CHECKS.descriptor,
    UNPUBLISHED_FOLD_READS.descriptor,
    BOOK_READINESS_REFUSALS.descriptor,
];

/// The scope of the book and listings on their shared snapshot.
pub(super) struct BookRead {
    pub tx: Transaction<'static, Postgres>,
    pub now: DateTime<Utc>,
    nets: Vec<ChainNet>,
    land: bool,
}

impl BookRead {
    fn scoped_filter(&self, mut filters: OrderFilters) -> OrderFilters {
        filters.network = match self.nets.as_slice() {
            [ChainNet::Ethereum] => Some(Network::Ethereum),
            [ChainNet::Matic] => Some(Network::Matic),
            _ => filters.network,
        };
        filters
    }
}

/// Resolve the contract set using the catalogue evidence the book reads.
/// An address without a proven assignment keeps the whole read in scope.
/// A live mainnet trade keeps its network in scope through ownership
/// rewind. Testnet trades also require the verified catalogue or registry.
async fn book_networks(
    conn: &mut PgConnection,
    served: &Served,
    network: Option<Network>,
    contracts: &[String],
    trades: bool,
    now: DateTime<Utc>,
    mirrored_since: Option<chrono::NaiveDateTime>,
) -> Result<Vec<ChainNet>, sqlx::Error> {
    if network.is_some() || contracts.is_empty() {
        return Ok(nets_of(network).to_vec());
    }
    let contracts: Vec<_> = contracts.iter().map(|c| c.to_lowercase()).collect();
    let catalogue = served.catalogue_sql();
    let matched: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT requested.address, net.network
         FROM unnest($1::text[]) AS requested(address)
         CROSS JOIN (VALUES ('ethereum', $5::bigint), ('matic', $6::bigint))
              AS net(network, chain_id)
         WHERE (net.network = 'ethereum' AND requested.address <> ''
                AND requested.address IN ($2, $3, $4))
            OR EXISTS (SELECT 1 FROM shop.collections c
                       WHERE c.network = net.network AND c.contract_address = requested.address
                         AND {catalogue})
            OR ($7 AND net.chain_id IN ({ethereum}, {matic}) AND EXISTS (
                    SELECT 1 FROM shop.trade_assets sent JOIN shop.trades t ON t.id = sent.trade_id
                    WHERE sent.direction = 'sent' AND sent.asset_type = 3
                      AND sent.contract_address = requested.address
                      AND lower(t.network) = net.network AND t.chain_id = net.chain_id
                      AND t.type = 'public_nft_order' AND t.effective_since <= $8 AND t.expires_at > $8
                      AND {counted}
                      AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations c
                                      WHERE c.target_hashed_signature = t.hashed_signature)))",
        ethereum = ChainNet::Ethereum.chain_id(),
        matic = ChainNet::Matic.chain_id(),
        counted = super::trades::counted_sql("t.", "$9"),
    )))
    .bind(&contracts)
    .bind(&served.land)
    .bind(&served.estate)
    .bind(&served.names)
    .bind(served.ethereum)
    .bind(served.matic)
    .bind(trades)
    .bind(now.naive_utc())
    .bind(mirrored_since)
    .fetch_all(conn)
    .await?;
    if contracts
        .iter()
        .any(|address| !matched.iter().any(|(c, _)| c == address))
    {
        return Ok(ChainNet::ALL.to_vec());
    }
    Ok(ChainNet::ALL
        .into_iter()
        .filter(|net| matched.iter().any(|(_, network)| network == net.db_name()))
        .collect())
}

/// `f` for the legacy leg of a read on `conn`'s snapshot.
///
/// A composite `itemId` (`<contract>-<item id>`) names its own contract, and
/// the legacy leg reads only that contract's orders. On the one network that
/// [`book_networks`] gives the contract, the leg takes that network's arm of
/// [`book_from`], which keeps the order of the item's token range and reads
/// one count. A contract with no network proven, or on both, keeps both.
/// The read's own networks stay those of `contractAddress`: the v3 leg
/// matches an item ID on every contract.
async fn legacy_scope(
    conn: &mut PgConnection,
    served: &Served,
    mut f: OrderFilters,
    now: DateTime<Utc>,
) -> Result<OrderFilters, sqlx::Error> {
    let contract = match (&f.item_id, f.network) {
        (Some(item), None) => item.split_once('-').map(|(c, _)| c.to_string()),
        _ => None,
    };
    if let Some(contract) = contract {
        let nets = book_networks(conn, served, None, &[contract], false, now, None).await?;
        f.network = match nets.as_slice() {
            [ChainNet::Ethereum] => Some(Network::Ethereum),
            [ChainNet::Matic] => Some(Network::Matic),
            _ => None,
        };
    }
    Ok(f)
}

/// Check the requested book and optional v3 leg on the snapshot used by
/// every row and count. The statement bound applies to checks and reads.
pub(super) async fn book_snapshot(
    state: &MarketplaceState,
    network: Option<Network>,
    contracts: &[String],
    land_possible: bool,
    trades: bool,
    route: BookRoute,
) -> Result<BookRead, Response> {
    let (mut tx, now) = order_snapshot(state).await?;
    let nets = book_networks(
        &mut tx,
        &served(state),
        network,
        contracts,
        trades,
        now,
        super::trades::mirrored_since(&state.settings, now.naive_utc()),
    )
    .await
    .map_err(read_error)?;
    let land = land_possible && nets.contains(&ChainNet::Ethereum);
    if land {
        let chain = state.settings.catalogue().chain_id(ChainNet::Ethereum);
        readers::require_land_on(&mut tx, state, chain).await?;
    }
    require_published_book(state, &mut tx, &nets, now, route)
        .await
        .map_err(readers::index_source_error)?;
    if trades {
        super::trades::ready_checked_for_networks_on(state, &mut tx, &nets, now)
            .await
            .map_err(|error| error.into_response(read_error))?;
    }
    Ok(BookRead {
        tx,
        now,
        nets,
        land,
    })
}

/// The legacy book and its ownership fold must stand on this read's snapshot.
pub(super) async fn require_published_book(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    nets: &[ChainNet],
    now: DateTime<Utc>,
    route: BookRoute,
) -> Result<(), owned_items::ReadError> {
    owned_items::check(
        conn,
        state.settings.catalogue(),
        nets,
        Rule::Fresh,
        owned_items::Naming::Ownership,
        now,
    )
    .await?;
    // The ownership the book and the v3 listings read (and the
    // book itself) as the published fold left them: a fold committed past it
    // but not published yet, whichever binary wrote it, is not read.
    let projections: &[&str] = &["nft", "legacy_order"];
    for &net in nets {
        if !listing_rows_published_on(conn, net, route, projections, None).await? {
            return Err(owned_items::ReadError::NotReady(
                super::Source::NftIndex,
                format!(
                    "the {} nft index holds a fold it has not published yet",
                    net.db_name()
                ),
            ));
        }
    }
    for &net in nets {
        use super::legacy_orders::Readiness;
        let (reason, message) = match super::legacy_orders::readiness_on(conn, net).await? {
            Readiness::Published => continue,
            Readiness::Behind => (
                "fold_behind",
                format!(
                    "the {} legacy order book has not caught up with the published nft fold",
                    net.db_name()
                ),
            ),
            Readiness::RefoldQueued => (
                "refold_queued",
                format!(
                    "the {} legacy order book has a queued refold",
                    net.db_name()
                ),
            ),
        };
        BOOK_READINESS_REFUSALS
            .handle([net.db_name(), reason, route.label()])
            .increment(1);
        return Err(owned_items::ReadError::NotReady(
            super::Source::NftIndex,
            message,
        ));
    }
    Ok(())
}

/// Count one check of the NFT fold and any refusal on the reader's snapshot.
pub(super) async fn listing_rows_published_on(
    conn: &mut PgConnection,
    net: ChainNet,
    route: BookRoute,
    projections: &[&str],
    required_projection: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let labels = [net.db_name(), route.label()];
    FOLD_READ_CHECKS.handle(labels).increment(1);
    let published = super::chain_walk::rows_published_on(
        conn,
        super::chain_walk::INDEXER_NFT,
        net,
        projections,
        required_projection,
    )
    .await?;
    if !published {
        UNPUBLISHED_FOLD_READS.handle(labels).increment(1);
    }
    Ok(published)
}

fn reads_trades(f: &OrderFilters) -> bool {
    f.buyer.is_none() && f.status.as_deref().is_none_or(|s| s == "open")
}

/// The v3 leg's predicates for `f` and their binds (from `$3`); `None` when
/// the leg reads nothing (a status other than open, a buyer, or an item id
/// that is not a canonical decimal `uint256`).
/// The trade leg's filters on `u`, their binds from `$3`, and the parameter
/// naming the read's network when it filters one.
fn trades_filters(f: &OrderFilters) -> Option<(String, Vec<String>, Option<String>)> {
    if !reads_trades(f) {
        return None;
    }
    let mut extra = String::new();
    let mut binds: Vec<String> = Vec::new();
    let next = |binds: &mut Vec<String>, v: String| {
        binds.push(v);
        format!("${}", binds.len() + 2)
    };
    if let Some(v) = &f.marketplace_address {
        let p = next(&mut binds, v.to_lowercase());
        extra.push_str(&format!(" AND lower(u.trade_contract) = {p}"));
    }
    if let Some(v) = &f.owner {
        let p = next(&mut binds, v.to_lowercase());
        extra.push_str(&format!(" AND u.signer = {p}"));
    }
    if let Some(v) = &f.contract_address {
        let p = next(&mut binds, v.to_lowercase());
        extra.push_str(&format!(" AND u.contract_address_sent = {p}"));
    }
    if let Some(v) = &f.token_id {
        let p = next(&mut binds, v.clone());
        extra.push_str(&format!(" AND u.token_id = {p}"));
    }
    if let Some(v) = &f.item_id {
        let bare = v
            .rsplit_once('-')
            .map(|(_, id)| id.to_string())
            .unwrap_or_else(|| v.clone());
        if !super::listings::is_canonical_uint(&bare) {
            return None;
        }
        let p = next(&mut binds, bare);
        extra.push_str(&format!(" AND u.item_id = {p}::numeric"));
    }
    let mut network = None;
    if let Some(n) = f.network {
        let p = next(&mut binds, n.db_name().to_string());
        extra.push_str(&format!(" AND lower(u.network) = {p}"));
        network = Some(p);
    }
    Some((extra, binds, network))
}

/// The backed open v3 listings matching `f` on the caller's snapshot.
pub(super) async fn read_trades(
    conn: &mut PgConnection,
    state: &MarketplaceState,
    f: &OrderFilters,
    now: DateTime<Utc>,
) -> Result<Vec<Keyed>, sqlx::Error> {
    let Some((extra, binds, network)) = trades_filters(f) else {
        return Ok(Vec::new());
    };
    let now = now.naive_utc();
    let sql = trades_leg_sql(&extra, network.as_deref());
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .bind(super::trades::mirrored_since(&state.settings, now));
    for b in &binds {
        q = q.bind(b);
    }
    let rows = q.fetch_all(conn).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let order = trade_row_order(r);
            let token_id = order.token_id.clone().unwrap_or_default();
            keyed(order, token_id)
        })
        .collect())
}

/// What the book serves, on the chains the node serves (its catalogue,
/// `Settings::catalogue`, the chains its readiness checks): the
/// collections the nft index walks there ([`Served::catalogue_sql`]) and,
/// on Ethereum, that chain's LAND, Estate and names registrar, lowercase;
/// empty where the chain has none, so no order of theirs is served.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Served {
    ethereum: i64,
    matic: i64,
    land: String,
    estate: String,
    land_network: &'static str,
    names: String,
}

impl Served {
    /// `c` (a `shop.collections` row) is in the catalogue the nft index
    /// walks on its network's served chain: a row of that chain and, on a
    /// testnet, verified there (`NftIndex::load`'s address set). The
    /// marketplace log also holds orders for assets outside it; those are
    /// not served.
    fn catalogue_sql(&self) -> String {
        format!(
            "({} OR {})",
            super::catalogue::collection_membership_sql(ChainNet::Ethereum, self.ethereum),
            super::catalogue::collection_membership_sql(ChainNet::Matic, self.matic),
        )
    }

    /// `i` (a `shop.items` row an Ethereum item filter joins) is an item of
    /// the served Ethereum chain and, on a testnet, verified there, as
    /// `nft_reads::collection_source` requires of the item it shows.
    fn item_proof_sql(&self) -> String {
        format!(
            "i.chain_id = {}{}",
            self.ethereum,
            if self.ethereum == ChainNet::Ethereum.chain_id() {
                ""
            } else {
                " AND i.testnet_verified"
            }
        )
    }

    /// The wire `chainId` of a book row on `network`: the served chain.
    fn chain_id(&self, network: Network) -> ChainId {
        wire_chain(
            match network {
                Network::Ethereum => self.ethereum,
                Network::Matic => self.matic,
            },
            network,
        )
    }
}

fn served(state: &MarketplaceState) -> Served {
    let catalogue = state.settings.catalogue();
    let ethereum = catalogue.chain_id(ChainNet::Ethereum);
    let deployments =
        super::nft_index::deployments::Deployments::for_chain(ChainNet::Ethereum, ethereum);
    let land_deployment = deployments.and_then(|d| d.land);
    let (land, estate) = land_deployment
        .map(|n| {
            (
                n.land_registry.to_lowercase(),
                n.estate_registry.to_lowercase(),
            )
        })
        .unwrap_or_default();
    Served {
        ethereum,
        matic: catalogue.chain_id(ChainNet::Matic),
        land,
        estate,
        land_network: land_deployment.map_or("", |land| land.network),
        names: deployments
            .and_then(|d| d.registrar())
            .unwrap_or_default()
            .to_lowercase(),
    }
}

/// Whether `s` is a decimal `uint256` as the index stores token and item ids.
fn is_uint(s: &str) -> bool {
    !s.is_empty() && s.len() <= 78 && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) const BOOK_NFT_FOLD_JOIN: &str = "LEFT JOIN shop.chain_cursor nft_fold \
    ON nft_fold.indexer = 'nft' AND nft_fold.network = o.network";

/// The `shop.legacy_order` leg's `FROM ... WHERE` for `f` at `now_ms`, its
/// binds from `$1`, or `None` when no order can match (a token or item id
/// that is not a decimal). `land` joins the land-authz rights, whose owner
/// decides `transferred` for LAND and estate orders; without it no open
/// LAND or estate order may be read ([`reads_land`]).
fn book_from(
    served: &Served,
    f: &OrderFilters,
    now_ms: i64,
    land: bool,
) -> Option<(String, Vec<String>)> {
    let mut binds: Vec<String> = Vec::new();
    let next = |binds: &mut Vec<String>, v: String| {
        binds.push(v);
        format!("${}", binds.len())
    };
    let catalogue = served.catalogue_sql();
    let listed = format!(
        "(EXISTS (SELECT 1 FROM shop.collections c WHERE c.network = o.network AND c.contract_address = o.contract_address AND {catalogue}) \
          OR (o.network = 'ethereum' AND o.contract_address IN ({}, {}, {})))",
        next(&mut binds, served.land.clone()),
        next(&mut binds, served.estate.clone()),
        next(&mut binds, served.names.clone()),
    );
    let land_joins = if land {
        format!(
            "LEFT JOIN land_authz.index_cursor land_fold ON land_fold.network = '{}' AND o.network = 'ethereum' \
               AND land_fold.land_registry = $1 AND land_fold.estate_registry = $2 \
             LEFT JOIN land_authz.token_right tr ON o.network = 'ethereum' AND tr.token_address = o.contract_address AND tr.token_id = o.token_id",
            served.land_network,
        )
    } else {
        String::new()
    };
    let mut source = "shop.legacy_order".to_string();
    let mut sql = format!(
        "LEFT JOIN shop.nft n ON n.network = o.network AND n.contract_address = o.contract_address AND n.token_id = o.token_id \
         {BOOK_NFT_FOLD_JOIN} {land_joins} WHERE {listed}",
    );
    let status = book_status(land);
    if let Some(v) = &f.marketplace_address {
        let p = next(&mut binds, v.to_lowercase());
        sql.push_str(&format!(" AND o.marketplace_address = {p}"));
    }
    if let Some(v) = &f.owner {
        let p = next(&mut binds, v.to_lowercase());
        sql.push_str(&format!(" AND o.seller = {p}"));
    }
    if let Some(v) = &f.buyer {
        let p = next(&mut binds, v.to_lowercase());
        sql.push_str(&format!(" AND o.buyer = {p}"));
    }
    if let Some(v) = &f.contract_address {
        let p = next(&mut binds, v.to_lowercase());
        sql.push_str(&format!(" AND o.contract_address = {p}"));
    }
    if let Some(v) = &f.token_id {
        if !is_uint(v) {
            return None;
        }
        let p = next(&mut binds, v.clone());
        sql.push_str(&format!(" AND o.token_id = {p}::numeric"));
    }
    // As the subgraph `where` read: open is open and unexpired, another
    // status that status at any expiry, no status any unexpired order.
    match f.status.as_deref() {
        Some("open") => {
            let now_p = next(&mut binds, now_ms.to_string());
            sql.push_str(&format!(
                " AND o.status = 'open' AND o.expires_at > {now_p}::bigint AND {status} = 'open'"
            ))
        }
        Some("transferred") => sql.push_str(&format!(
            " AND o.status = 'open' AND {status} = 'transferred'"
        )),
        Some(s) => {
            let p = next(&mut binds, s.to_string());
            sql.push_str(&format!(" AND o.status = {p}"));
        }
        None => {
            let now_p = next(&mut binds, now_ms.to_string());
            sql.push_str(&format!(" AND o.expires_at > {now_p}::bigint"))
        }
    }
    if let Some(n) = f.network {
        let p = next(&mut binds, n.db_name().to_string());
        // An Ethereum item read finds its orders by the contract. With the
        // network as an index key the planner also reads every Ethereum
        // order from the primary key, to AND the two. Under another
        // collation the comparison is the same and no index holds its key.
        // An open order keeps the plain column: the open-expiry index holds
        // the network.
        let fixes_open = matches!(f.status.as_deref(), Some("open" | "transferred"));
        let column = if n == Network::Ethereum && f.item_id.is_some() && !fixes_open {
            "o.network COLLATE \"C\""
        } else {
            "o.network"
        };
        sql.push_str(&format!(" AND {column} = {p}"));
    }
    if let Some(v) = &f.item_id {
        // The subgraph's item is `<contract>-<item id>`; a bare id takes the
        // contract filter.
        let (contract, item) = match v.split_once('-') {
            Some((c, i)) => (c.to_lowercase(), i.to_string()),
            None => (
                f.contract_address.as_deref().unwrap_or("").to_lowercase(),
                v.clone(),
            ),
        };
        if !is_uint(&item) {
            return None;
        }
        let contract = next(&mut binds, contract);
        let item = next(&mut binds, item);
        // A Polygon token id is `item id * ITEM_ID_SHIFT + issued id`, so an
        // item's tokens are one range of `legacy_order_token_idx`. An
        // Ethereum order has no such range: its item is its NFT's wearable.
        let matic_range = |token: &str| {
            format!(
                "{token} >= {item}::numeric * {ITEM_ID_SHIFT}::numeric AND {token} < ({item}::numeric + 1) * {ITEM_ID_SHIFT}::numeric"
            )
        };
        // A leg reads a contract's orders only when the contract is a
        // collection of the leg's network, which `listed` (Polygon) and
        // `eth_exists` (Ethereum) require of each row.
        let collection_on = |network: &str| {
            format!(
                "EXISTS (SELECT 1 FROM shop.collections c WHERE c.network = '{network}' AND c.contract_address = {contract})"
            )
        };
        let eth_contract = collection_on("ethereum");
        let eth_exists = format!(
            "EXISTS (SELECT 1 FROM shop.collections c JOIN shop.items i ON i.network = c.network AND i.contract_address = c.contract_address AND i.urn = c.urn || ':' || n.wearable_id WHERE c.network = 'ethereum' AND c.contract_address = o.contract_address AND {catalogue} AND {item_proof} AND i.item_id = {item}::numeric)",
            item_proof = served.item_proof_sql()
        );
        match f.network {
            Some(Network::Matic) => sql.push_str(&format!(
                " AND o.contract_address = {contract} AND {}",
                matic_range("o.token_id")
            )),
            Some(Network::Ethereum) => sql.push_str(&format!(
                " AND o.contract_address = {contract} AND {eth_contract} AND {eth_exists}"
            )),
            // Without a network (a contract with no network proven, or on
            // both: `legacy_scope`), one `OR` over both would filter every
            // order of the contract. Each network is its own leg of the
            // source, so the Polygon leg seeks its range, and a leg is
            // skipped for a contract that is not a collection of its
            // network. Without that, the Polygon leg of item 0 would read
            // the tokens of an Ethereum collection, whose IDs are below
            // 2^216. The legs give no order, so a token ID sort reads both.
            None => {
                source = format!(
                    "(SELECT * FROM shop.legacy_order WHERE network = 'matic' AND contract_address = {contract} AND {} AND {} \
                      UNION ALL \
                      SELECT * FROM shop.legacy_order WHERE network = 'ethereum' AND contract_address = {contract} AND {eth_contract})",
                    matic_range("token_id"),
                    collection_on("matic")
                );
                sql.push_str(&format!(" AND (o.network = 'matic' OR {eth_exists})"));
            }
        }
    }
    Some((format!("FROM {source} o {sql}"), binds))
}

/// The status a legacy order reads. An open order stays open only while its
/// owner source proves the seller holds the token: `shop.nft` for the
/// collections and names, `land_authz.token_right` for the LAND and Estate
/// registries (`$1`, `$2` of [`book_from`]'s binds, joined only with
/// `land`). Use the same post-fold transfer and unfinished-history checks as
/// backed v3 listings. An open order whose ownership cannot be proven
/// reads `transferred`. `book_from` and the catalog aggregation supply
/// `BOOK_NFT_FOLD_JOIN` on their checked snapshot.
pub(super) fn book_status(land: bool) -> String {
    let nft = super::catalog::nft_owner_at_fold_sql("n", "nft_fold");
    let nft_backed = format!("(n.owner = o.seller AND {nft})");
    let backed = if land {
        let land = super::catalog::land_owner_at_fold_sql("tr", "land_fold.folded_block");
        format!(
            "(CASE WHEN o.network = 'ethereum' AND o.contract_address IN ($1, $2) \
                   THEN tr.owner = o.seller AND {land} ELSE {nft_backed} END)"
        )
    } else {
        nft_backed
    };
    format!(
        "(CASE WHEN o.status = 'open' AND NOT COALESCE({backed}, false) THEN 'transferred' ELSE o.status END)"
    )
}

/// The legacy leg's order for `sort_by`, ties by id as [`sort_merged`].
///
/// An item read (`item`) sorts a time or a price on `<column> + 0`, the same
/// order on a key no index holds. Each of these columns has an index over
/// the whole book, and for a small page the planner walks it until enough
/// orders of the item pass, in place of the item's range of
/// `legacy_order_token_idx`. With no index to walk it finds the item's
/// orders first, at any page size. The token ID order keeps its column: the
/// item's range of that index holds it.
fn book_order_by(sort_by: Option<OrderSortBy>, item: bool) -> String {
    let (column, direction) = match sort_by {
        Some(OrderSortBy::Oldest) => ("created_at", "ASC"),
        Some(OrderSortBy::RecentlyUpdated) => ("updated_at", "DESC"),
        Some(OrderSortBy::Cheapest) => ("price", "ASC"),
        Some(OrderSortBy::IssuedIdAsc) => ("token_id", "ASC"),
        Some(OrderSortBy::IssuedIdDesc) => ("token_id", "DESC"),
        _ => ("created_at", "DESC"),
    };
    let key = if item && column != "token_id" {
        " + 0"
    } else {
        ""
    };
    format!("o.{column}{key} {direction}, o.order_id ASC")
}

/// A legacy row's columns, with the names it shares with a v3 order.
fn book_order_columns(land: bool) -> String {
    format!(
        "o.order_id AS id, o.marketplace_address, o.contract_address AS nft_address, o.token_id::text AS token_id,
         o.seller AS owner, o.buyer, o.price::text AS price, {} AS status, o.expires_at, o.created_at, o.updated_at,
         upper(o.network) AS network,
         CASE WHEN o.network = 'matic' THEN mod(o.token_id, {ITEM_ID_SHIFT}::numeric)::text ELSE n.issued_id::text END AS issued_id",
        book_status(land)
    )
}

fn book_row(served: &Served, r: &sqlx::postgres::PgRow) -> Order {
    let (network, _) = network_and_chain(&r.get::<String, _>("network"));
    Order {
        id: r.get("id"),
        marketplace_address: r.get("marketplace_address"),
        contract_address: r.get("nft_address"),
        token_id: Some(r.get("token_id")),
        owner: r.get("owner"),
        buyer: r.get("buyer"),
        price: r.get("price"),
        status: r.get("status"),
        expires_at: r.get("expires_at"),
        created_at: seconds_to_ms(r.get("created_at")),
        updated_at: seconds_to_ms(r.get("updated_at")),
        network,
        chain_id: served.chain_id(network),
        issued_id: r.get("issued_id"),
        trade_id: Some(String::new()),
        payee: None,
    }
}

/// The statement of [`book_rows`] and its binds, or `None` when no order can
/// match.
fn book_rows_sql(
    served: &Served,
    f: &OrderFilters,
    window: i64,
    land: bool,
    now_ms: i64,
) -> Option<(String, Vec<String>)> {
    let (from, binds) = book_from(served, f, now_ms, land)?;
    let sql = format!(
        "SELECT {} {from} ORDER BY {} LIMIT {}",
        book_order_columns(land),
        book_order_by(f.sort_by, f.item_id.is_some()),
        window.max(0)
    );
    Some((sql, binds))
}

/// The legacy orders of `f` over the merged `window` from
/// `shop.legacy_order` on a [`book_snapshot`].
pub(super) async fn book_rows(
    conn: &mut PgConnection,
    state: &MarketplaceState,
    f: &OrderFilters,
    window: i64,
    land: bool,
    now_ms: i64,
) -> Result<Vec<Keyed>, sqlx::Error> {
    let served = served(state);
    let Some((sql, binds)) = book_rows_sql(&served, f, window, land, now_ms) else {
        return Ok(Vec::new());
    };
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for b in &binds {
        q = q.bind(b);
    }
    let rows = q.fetch_all(conn).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let order = book_row(&served, r);
            let token = order.token_id.clone().unwrap_or_default();
            keyed(order, token)
        })
        .collect())
}

/// How many legacy orders match `f` at `now_ms`: each network's count
/// capped at `cap`, summed, as the subgraph reader counts them.
pub(super) async fn book_total(
    conn: &mut PgConnection,
    state: &MarketplaceState,
    f: &OrderFilters,
    cap: i64,
    land: bool,
    now_ms: i64,
) -> Result<i64, sqlx::Error> {
    let Some((from, binds)) = book_from(&served(state), f, now_ms, land) else {
        return Ok(0);
    };
    let unfiltered = f.status.is_none()
        && f.marketplace_address.is_none()
        && f.owner.is_none()
        && f.buyer.is_none()
        && f.contract_address.is_none()
        && f.token_id.is_none()
        && f.item_id.is_none();
    let cap = cap.max(0);
    let mut total = 0;
    for net in nets_of(f.network) {
        // An item read on one network already names it, in the form
        // `book_from` chose.
        let from = if f.network.is_some() && f.item_id.is_some() {
            from.clone()
        } else {
            format!("{from} AND o.network = '{}'", net.db_name())
        };
        let sql = if unfiltered {
            // The open-expiry index can fill a shallow count on its own.
            // Count unexpired terminal orders only for the remaining cap.
            format!(
                "WITH live AS (
                     SELECT count(*) AS found FROM (
                         SELECT 1 {from} AND o.status = 'open' LIMIT {cap}
                     ) open_orders
                 )
                 SELECT live.found + (SELECT count(*) FROM (
                     SELECT 1 {from} AND o.status <> 'open' LIMIT ({cap} - live.found)
                 ) terminal_orders) FROM live"
            )
        } else {
            format!("SELECT count(*) FROM (SELECT 1 {from} LIMIT {cap}) x")
        };
        let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
        for b in &binds {
            q = q.bind(b);
        }
        let n: i64 = q.fetch_one(&mut *conn).await?;
        total += n;
    }
    Ok(total)
}

const ORDER_FIELDS: &str = "id marketplaceAddress nftAddress tokenId owner buyer price status expiresAt createdAt updatedAt nft { issuedId }";

fn legacy_where(f: &OrderFilters, now_ms: i64) -> Value {
    let mut w = json!({});
    if let Some(v) = &f.marketplace_address {
        w["marketplaceAddress"] = json!(v.to_lowercase());
    }
    if let Some(v) = &f.owner {
        w["owner"] = json!(v.to_lowercase());
    }
    if let Some(v) = &f.buyer {
        w["buyer"] = json!(v.to_lowercase());
    }
    if let Some(v) = &f.contract_address {
        w["nftAddress"] = json!(v.to_lowercase());
    }
    if let Some(v) = &f.token_id {
        w["tokenId"] = json!(v);
    }
    match f.status.as_deref() {
        Some("open") => {
            w["status"] = json!("open");
            w["and"] = readers::graph_unexpired("expiresAt", now_ms);
        }
        Some(s) => w["status"] = json!(s),
        None => w["and"] = readers::graph_unexpired("expiresAt", now_ms),
    }
    if let Some(v) = &f.item_id {
        let composite = if v.contains('-') {
            v.to_lowercase()
        } else {
            format!(
                "{}-{v}",
                f.contract_address.as_deref().unwrap_or("").to_lowercase()
            )
        };
        w["item"] = json!(composite);
    }
    w
}

fn legacy_order_by(sort_by: Option<OrderSortBy>) -> (&'static str, &'static str) {
    match sort_by {
        Some(OrderSortBy::Oldest) => ("createdAt", "asc"),
        Some(OrderSortBy::RecentlyUpdated) => ("updatedAt", "desc"),
        Some(OrderSortBy::Cheapest) => ("price", "asc"),
        Some(OrderSortBy::IssuedIdAsc) => ("tokenId", "asc"),
        Some(OrderSortBy::IssuedIdDesc) => ("tokenId", "desc"),
        _ => ("createdAt", "desc"),
    }
}

/// A subgraph `orders` row as the wire order.
pub fn order_from_graph(o: &Value, network: Network) -> Order {
    let ms = |key: &str| {
        let raw = readers::int_of(o, key);
        if raw != 0 && raw < super::nft_index::LEGACY_EXPIRY_UNIT_THRESHOLD {
            seconds_to_ms(raw)
        } else {
            raw
        }
    };
    Order {
        id: readers::str_of(o, "id"),
        marketplace_address: readers::str_of(o, "marketplaceAddress"),
        contract_address: readers::str_of(o, "nftAddress"),
        token_id: readers::opt_str_of(o, "tokenId"),
        owner: readers::str_of(o, "owner"),
        buyer: readers::opt_str_of(o, "buyer"),
        price: readers::str_of(o, "price"),
        status: readers::str_of(o, "status"),
        expires_at: ms("expiresAt"),
        created_at: ms("createdAt"),
        updated_at: ms("updatedAt"),
        network,
        chain_id: network.chain_id(),
        issued_id: readers::at(o, "nft/issuedId").and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        }),
        trade_id: Some(String::new()),
        payee: None,
    }
}

/// The legacy rows over the merged window and their capped total.
pub async fn legacy_leg(
    state: &MarketplaceState,
    f: &OrderFilters,
    window: i64,
    now_ms: i64,
) -> Result<(Vec<Keyed>, i64), Response> {
    let networks = match f.network {
        Some(n) => vec![n.graph()],
        None => vec![graph::Network::Ethereum, graph::Network::Matic],
    };
    let where_ = legacy_where(f, now_ms);
    // Only an `open` or unfiltered status carries the expiry filter.
    let any_expiry = !matches!(f.status.as_deref(), Some("open") | None);
    let (order_by, direction) = legacy_order_by(f.sort_by);
    let mut rows = Vec::new();
    let mut total = 0;
    for network in networks {
        let Some(url) = network.url(&state.index) else {
            continue;
        };
        let page = GraphPage {
            entity: "orders",
            filter_type: "Order_filter",
            fields: ORDER_FIELDS,
            where_: where_.clone(),
            order_by,
            direction,
            first: 0,
            skip: 0,
        };
        let got = readers::top_rows(state, network, url, Ttl::S30, &page, window)
            .await
            .map_err(|e| readers::upstream_failed("/v1/orders", &e))?;
        total += readers::count_to(
            state,
            network,
            url,
            "orders",
            "Order_filter",
            where_.clone(),
            readers::count_cap(0, window),
        )
        .await
        .map_err(|e| readers::upstream_failed("/v1/orders", &e))?;
        rows.extend(
            got.iter()
                .map(|o| order_from_graph(o, Network::from(network)))
                .filter(|order| any_expiry || readers::unexpired_at(order.expires_at, now_ms))
                .map(|order| {
                    let token = order.token_id.clone().unwrap_or_default();
                    keyed(order, token)
                }),
        );
    }
    Ok((rows, total))
}

/// Rows one batched open-orders request asks a subgraph for across its
/// contracts, which keeps its answer inside the client's body cap.
const OPEN_BATCH_ROWS: i64 = 5_000;

/// Each contract's `first` cheapest open legacy orders on both collections
/// subgraphs. A contract is one aliased `orders` field of a request, so a
/// network takes one request per [`OPEN_BATCH_ROWS`] rows asked for,
/// memoized like a page.
async fn legacy_open_cheapest(
    state: &MarketplaceState,
    contracts: &[String],
    first: i64,
    now_ms: i64,
) -> Result<HashMap<String, Vec<Keyed>>, Response> {
    let per_request = usize::try_from(OPEN_BATCH_ROWS / first).map_or(1, |n| n.max(1));
    let mut per = HashMap::<String, Vec<Keyed>>::new();
    for network in [graph::Network::Ethereum, graph::Network::Matic] {
        let Some(url) = network.url(&state.index) else {
            continue;
        };
        for batch in contracts.chunks(per_request) {
            let mut vars = json!({ "first": first });
            let (mut declared, mut fields) = (String::new(), String::new());
            for (i, contract) in batch.iter().enumerate() {
                let f = OrderFilters {
                    contract_address: Some(contract.clone()),
                    status: Some("open".into()),
                    ..Default::default()
                };
                vars[format!("w{i}")] = legacy_where(&f, now_ms);
                declared.push_str(&format!(", $w{i}: Order_filter"));
                fields.push_str(&format!(
                    " c{i}: orders(first: $first, orderBy: price, orderDirection: asc, where: $w{i}) {{ {ORDER_FIELDS} }}"
                ));
            }
            let document = format!("query OpenOrders($first: Int!{declared}) {{{fields} }}");
            let key = format!("open-orders:{}:{vars}", network.db_name());
            let data = readers::cached(state, Ttl::S30, key, || async {
                readers::query(state, url, &document, vars).await
            })
            .await
            .map_err(|e| readers::upstream_failed("/v1/orders", &e))?;
            for (i, contract) in batch.iter().enumerate() {
                per.entry(contract.clone()).or_default().extend(
                    readers::rows(&data, &format!("c{i}"))
                        .iter()
                        .map(|o| order_from_graph(o, Network::from(network)))
                        .filter(|order| readers::unexpired_at(order.expires_at, now_ms))
                        .map(|order| {
                            let token = order.token_id.clone().unwrap_or_default();
                            keyed(order, token)
                        }),
                );
            }
        }
    }
    Ok(per)
}

fn numeric_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

pub fn sort_merged(rows: &mut [Keyed], sort_by: Option<OrderSortBy>) {
    rows.sort_by(|a, b| {
        let id = a.order.id.cmp(&b.order.id);
        match sort_by {
            Some(OrderSortBy::Oldest) => a.order.created_at.cmp(&b.order.created_at).then(id),
            Some(OrderSortBy::RecentlyUpdated) => {
                b.order.updated_at.cmp(&a.order.updated_at).then(id)
            }
            Some(OrderSortBy::Cheapest) => numeric_cmp(&a.sort_price, &b.sort_price).then(id),
            Some(OrderSortBy::IssuedIdAsc) => {
                numeric_cmp(&a.sort_token_id, &b.sort_token_id).then(id)
            }
            Some(OrderSortBy::IssuedIdDesc) => {
                numeric_cmp(&b.sort_token_id, &a.sort_token_id).then(id)
            }
            _ => b.order.created_at.cmp(&a.order.created_at).then(id),
        }
    });
}

pub async fn list_orders(
    state: &MarketplaceState,
    f: &OrderFilters,
) -> Result<(Vec<Order>, i64), Response> {
    list_orders_for(state, f, BookRoute::Orders).await
}

pub(super) async fn list_orders_for(
    state: &MarketplaceState,
    f: &OrderFilters,
    route: BookRoute,
) -> Result<(Vec<Order>, i64), Response> {
    let limit = clamp_first(f.first, 1000).min(readers::READER_MAX_FIRST);
    let offset = clamp_skip(f.skip);
    readers::check_window(limit, offset)?;
    let window = offset + limit;
    let (mut merged, legacy_total, trades) = if owned_items::walks_here(state) {
        let mut read = book_snapshot(
            state,
            f.network,
            f.contract_address.as_slice(),
            reads_land(state, f),
            reads_trades(f),
            route,
        )
        .await?;
        let f = read.scoped_filter(f.clone());
        let now_ms = read.now.timestamp_millis();
        let (rows, total, trades) = async {
            let legacy = legacy_scope(&mut read.tx, &served(state), f.clone(), read.now).await?;
            let rows = book_rows(&mut read.tx, state, &legacy, window, read.land, now_ms).await?;
            let cap = readers::count_cap(0, window);
            let total = book_total(&mut read.tx, state, &legacy, cap, read.land, now_ms).await?;
            let trades = read_trades(&mut read.tx, state, &f, read.now).await?;
            Ok::<_, sqlx::Error>((rows, total, trades))
        }
        .await
        .map_err(read_error)?;
        read.tx.rollback().await.ok();
        (rows, total, trades)
    } else {
        readers::require_networks(state, f.network.map(|n| n.graph()))?;
        let (trades, now) = if reads_trades(f) {
            let (mut tx, now) = trade_snapshot(state, nets_of(f.network)).await?;
            let trades = read_trades(&mut tx, state, f, now)
                .await
                .map_err(read_error)?;
            drop(tx);
            (trades, now)
        } else {
            (Vec::new(), Utc::now())
        };
        let (rows, total) = legacy_leg(state, f, window, now.timestamp_millis()).await?;
        (rows, total, trades)
    };
    let total = legacy_total + crate::market::casts::len_i64(trades.len());
    merged.extend(trades);
    sort_merged(&mut merged, f.sort_by);
    let page = merged
        .into_iter()
        .skip(crate::market::casts::page(offset))
        .take(crate::market::casts::page(limit))
        .map(|k| k.order)
        .collect();
    Ok((page, total))
}

pub async fn get_orders(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let filters = match parse_filters(&pairs) {
        Ok(f) => f,
        Err(e) => return ApiError::from(e).into_response(),
    };
    match list_orders(&state, &filters).await {
        Ok((data, total)) => stamp_owner_check(
            Json(DataTotalString {
                data,
                total: total.to_string(),
            })
            .into_response(),
        ),
        Err(r) => r,
    }
}

/// The item id a collection token id encodes.
pub fn item_of_token(token_id: &str) -> Option<String> {
    let token = alloy_primitives::U256::from_str_radix(token_id, 10).ok()?;
    Some((token >> 216u32).to_string())
}

/// The local candidates for a batch on one snapshot. Legacy orders take the
/// cheapest window per contract. V3 listings take the same newest-first cap
/// as the single-contract query before they compete on price.
async fn open_candidates(
    conn: &mut PgConnection,
    state: &MarketplaceState,
    contracts: &[String],
    network: Option<Network>,
    now: DateTime<Utc>,
    land: bool,
    legacy_limit: Option<i64>,
) -> Result<HashMap<String, Vec<Keyed>>, sqlx::Error> {
    let served = served(state);
    let (legacy_from, legacy_binds) = if legacy_limit.is_some() {
        let filter = OrderFilters {
            status: Some("open".into()),
            network,
            ..Default::default()
        };
        book_from(&served, &filter, now.timestamp_millis(), land).expect("open order filter")
    } else {
        (String::new(), Vec::new())
    };
    let [contracts_p, now_p, since_p, network_p] =
        [1, 2, 3, 4].map(|offset| format!("${}", legacy_binds.len() + offset));
    let columns = "id, marketplace_address, nft_address, token_id, price, owner, payee,
                   created_at, expires_at, network, chain_id, issued_id, buyer, status, updated_at";
    let mut sql = format!(
        "WITH {}, ranked_trades AS (
             SELECT {}, NULL::text AS buyer, 'open'::text AS status, NULL::bigint AS updated_at,
                    row_number() OVER (PARTITION BY u.contract_address_sent ORDER BY u.created_at DESC, u.id::text ASC) AS row_num
             {TRADE_ORDER_FROM}
             AND ({network_p}::text IS NULL OR lower(u.network) = {network_p})
         )",
        unified_trades_cte_of(&now_p, &since_p, Some(&contracts_p)),
        TRADE_ORDER_COLUMNS.replace("SHIFT", ITEM_ID_SHIFT),
    );
    if let Some(limit) = legacy_limit {
        sql.push_str(&format!(
            ", legacy_batch AS (
                SELECT picked.* FROM unnest({contracts_p}::text[]) AS requested(address)
                CROSS JOIN LATERAL (
                    SELECT {}, NULL::text AS payee, NULL::bigint AS chain_id
                    {legacy_from} AND o.contract_address = requested.address
                    ORDER BY o.price, o.order_id LIMIT {}
                ) picked
            )",
            book_order_columns(land),
            limit.max(0)
        ));
    }
    sql.push_str(&format!(
        " SELECT {columns}, true AS is_trade FROM ranked_trades WHERE row_num <= {TRADE_ORDER_CAP}"
    ));
    if legacy_limit.is_some() {
        sql.push_str(&format!(
            " UNION ALL SELECT {columns}, false AS is_trade FROM legacy_batch"
        ));
    }
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for bind in legacy_binds {
        q = q.bind(bind);
    }
    let now = now.naive_utc();
    let rows = q
        .bind(contracts)
        .bind(now)
        .bind(super::trades::mirrored_since(&state.settings, now))
        .bind(network.map(|n| n.db_name()))
        .fetch_all(conn)
        .await?;
    let mut per = HashMap::<String, Vec<Keyed>>::new();
    for r in rows
        .iter()
        .filter(|r| !r.get::<bool, _>("is_trade"))
        .chain(rows.iter().filter(|r| r.get::<bool, _>("is_trade")))
    {
        let order = if r.get("is_trade") {
            trade_row_order(r)
        } else {
            book_row(&served, r)
        };
        let token = order.token_id.clone().unwrap_or_default();
        per.entry(order.contract_address.clone())
            .or_default()
            .push(keyed(order, token));
    }
    Ok(per)
}

/// Open orders of `(contract, item)` pairs within each contract's cheapest
/// window. An order for another item still takes its place in that window.
pub async fn open_orders_by_items(
    state: &MarketplaceState,
    items: &[(String, String)],
    per_contract: i64,
) -> Result<Vec<Order>, Response> {
    let contracts: Vec<String> = items
        .iter()
        .map(|(c, _)| c.to_ascii_lowercase())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let wanted: HashSet<(String, String)> = items
        .iter()
        .map(|(c, i)| (c.to_ascii_lowercase(), i.clone()))
        .collect();
    let per = if owned_items::walks_here(state) {
        let land = contracts.iter().any(|c| is_land_registry(state, c));
        let mut read =
            book_snapshot(state, None, &contracts, land, true, BookRoute::OpenByItems).await?;
        let network = read.scoped_filter(OrderFilters::default()).network;
        let per = open_candidates(
            &mut read.tx,
            state,
            &contracts,
            network,
            read.now,
            read.land,
            Some(per_contract),
        )
        .await
        .map_err(read_error)?;
        read.tx.rollback().await.ok();
        per
    } else {
        readers::require_both_collections(state)?;
        let (mut tx, now) = trade_snapshot(state, &ChainNet::ALL).await?;
        let mut per = open_candidates(&mut tx, state, &contracts, None, now, false, None)
            .await
            .map_err(read_error)?;
        drop(tx);
        let legacy = legacy_open_cheapest(
            state,
            &contracts,
            per_contract.min(graph::THE_GRAPH_PAGE_SIZE),
            now.timestamp_millis(),
        )
        .await?;
        for (contract, rows) in legacy {
            per.entry(contract).or_default().extend(rows);
        }
        per
    };
    let mut all: Vec<Keyed> = Vec::new();
    for (contract, mut rows) in per {
        sort_merged(&mut rows, Some(OrderSortBy::Cheapest));
        rows.truncate(crate::market::casts::page(per_contract));
        all.extend(rows.into_iter().filter(|k| {
            k.order
                .token_id
                .as_deref()
                .and_then(item_of_token)
                .is_some_and(|item| wanted.contains(&(contract.clone(), item)))
        }));
    }
    all.sort_by(|a, b| {
        a.order
            .contract_address
            .cmp(&b.order.contract_address)
            .then(numeric_cmp(&a.sort_price, &b.sort_price))
            .then(a.order.id.cmp(&b.order.id))
    });
    Ok(all.into_iter().map(|k| k.order).collect())
}

pub async fn get_open_orders_by_items(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let (items, per_contract) = match parse_open_by_items(&pairs) {
        Ok(v) => v,
        Err(e) => return ApiError::from(e).into_response(),
    };
    match open_orders_by_items(&state, &items, per_contract).await {
        Ok(data) => stamp_owner_check(
            Json(DataTotalString {
                total: data.len().to_string(),
                data,
            })
            .into_response(),
        ),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// The cap can fall between two verified payment legs of one trade: both
    /// shapes break that tie the same way before the cap (price, then payee),
    /// so a network page returns the same full rows, price and payee included,
    /// whichever shape reads it.
    #[tokio::test]
    async fn the_cap_cuts_a_trades_payment_legs_the_same_way_in_both_shapes() {
        use crate::market::chain_walk::ChainNet;
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_cap").await else {
            return;
        };
        let pool = own.pool.clone();
        crate::market::trade_events::tests::publish_cursors(&pool).await;
        crate::market::owned_items::test_support::publish(
            &pool,
            &[ChainNet::Matic],
            false,
            std::time::Duration::ZERO,
        )
        .await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        let marketplace = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0;
        // 1,000 backed resales, the oldest (g = 1) with a second payment leg:
        // 1,001 rows, so the cap falls between the oldest trade's two legs.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             SELECT md5('t' || g)::uuid, 'MATIC', 137, 's' || g, 'h' || g, '{{}}', '{a}', 'public_nft_order', '2100-01-01', '2000-01-01', '{marketplace}', \
                    timestamp '2023-01-01' + make_interval(secs => g) \
             FROM generate_series(1, 1000) g; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) \
             SELECT md5('sent' || g)::uuid, md5('t' || g)::uuid, 'sent', 3, '{c}', NULL, '0x' FROM generate_series(1, 1000) g; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) \
             SELECT md5('received' || g)::uuid, md5('t' || g)::uuid, 'received', 1, '0xmana', '{a}', '0x' FROM generate_series(1, 1000) g; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) \
             VALUES (md5('second')::uuid, md5('t1')::uuid, 'received', 2, '0xmana', '{b}', '0x'); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) SELECT md5('sent' || g)::uuid, g::text FROM generate_series(1, 1000) g; \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) \
             SELECT md5('received' || g)::uuid, CASE WHEN g = 1 THEN 99 ELSE 5 END FROM generate_series(1, 1000) g; \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('second')::uuid, 1); \
             INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) \
             SELECT md5('t' || g)::uuid, 'matic', 'open', 0 FROM generate_series(1, 1000) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, '{a}', 1, 1, 1, 0, 1 FROM generate_series(1, 1000) g"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let now = Utc::now().naive_utc();
        let rows = async |sql: String, binds: &[String]| -> Vec<serde_json::Value> {
            let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT to_jsonb(r) FROM ({sql}) r"
            )))
            .bind(now)
            .bind(None::<chrono::NaiveDateTime>);
            for b in binds {
                q = q.bind(b);
            }
            q.fetch_all(&pool).await.unwrap()
        };
        let oldest: String = sqlx::query_scalar("SELECT md5('t1')::uuid::text")
            .fetch_one(&pool)
            .await
            .unwrap();
        for q in [vec![("network", "MATIC")], vec![]] {
            let f = parse_filters(&pairs(&q)).unwrap();
            let (extra, binds, param) = trades_filters(&f).unwrap();
            let read = rows(trades_leg_sql(&extra, param.as_deref()), &binds).await;
            // The other shape: the same filter applied after verifying every listing.
            let whole = rows(trades_leg_sql(&format!("{extra} AND TRUE"), None), &binds).await;
            assert_eq!(read.len(), 1000, "{q:?}");
            assert_eq!(read, whole, "{q:?}");
            let last = &read[999];
            assert_eq!(
                (
                    last["id"].as_str(),
                    last["price"].as_str(),
                    last["payee"].as_str()
                ),
                (Some(oldest.as_str()), Some("1"), Some(b)),
                "{q:?}: the cheaper leg first"
            );
        }
        own.drop().await;
    }

    /// A read filtered only by its network verifies its candidates newest first
    /// and stops at the cap: its rows are those the read over every verified
    /// listing keeps, on each network, with unbacked resales and primaries left
    /// out of both.
    #[tokio::test]
    async fn a_network_page_reads_the_verified_listings_newest_first() {
        use crate::market::chain_walk::ChainNet;
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_net").await else {
            return;
        };
        let pool = own.pool.clone();
        crate::market::trade_events::tests::publish_cursors(&pool).await;
        crate::market::owned_items::test_support::publish(
            &pool,
            &[ChainNet::Matic, ChainNet::Ethereum],
            false,
            std::time::Duration::ZERO,
        )
        .await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        // (n, network, chain, type, signer, token, owner of the token): a resale
        // whose signer no longer holds its token is unbacked.
        let seeds = [
            (1, "MATIC", 137, "public_nft_order", a, 1, a),
            (2, "MATIC", 137, "public_nft_order", a, 2, b),
            (3, "MATIC", 137, "public_nft_order", b, 3, b),
            (4, "MATIC", 137, "public_item_order", a, 4, a),
            (5, "ETHEREUM", 1, "public_nft_order", a, 5, a),
            (6, "ETHEREUM", 1, "public_nft_order", b, 6, a),
            (7, "MATIC", 137, "public_nft_order", a, 7, a),
        ];
        for (n, network, chain, kind, signer, token, owner) in seeds {
            let net = if chain == 1 {
                ChainNet::Ethereum
            } else {
                ChainNet::Matic
            };
            let marketplace = crate::market::trade_events::marketplaces(net)[0].0;
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
                 VALUES (md5('t{n}')::uuid, '{network}', {chain}, 's{n}', 'h{n}', '{{}}', '{signer}', '{kind}', '2100-01-01', '2000-01-01', '{marketplace}', \
                         timestamp '2023-01-01' + make_interval(days => {n})); \
                 INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
                 VALUES (md5('sent{n}')::uuid, md5('t{n}')::uuid, 'sent', {sent_type}, '{c}', '0x'), \
                        (md5('received{n}')::uuid, md5('t{n}')::uuid, 'received', 1, '0xmana', '0x'); \
                 INSERT INTO shop.{sent_table} (asset_id, {sent_column}) VALUES (md5('sent{n}')::uuid, '{token}'); \
                 INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('received{n}')::uuid, {n}); \
                 INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) VALUES (md5('t{n}')::uuid, lower('{network}'), 'open', 0); \
                 INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
                 VALUES (lower('{network}'), '{c}', {token}, '{owner}', 1, 1, 1, 0, 1)",
                sent_type = if kind == "public_nft_order" { 3 } else { 4 },
                sent_table = if kind == "public_nft_order" { "trade_assets_erc721" } else { "trade_assets_item" },
                sent_column = if kind == "public_nft_order" { "token_id" } else { "item_id" },
            )))
            .execute(&pool)
            .await
            .unwrap();
        }
        let now = Utc::now().naive_utc();
        let ids = async |sql: String, binds: &[String]| -> Vec<String> {
            let mut q =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT id FROM ({sql}) r")))
                    .bind(now)
                    .bind(None::<chrono::NaiveDateTime>);
            for b in binds {
                q = q.bind(b);
            }
            q.fetch_all(&pool).await.unwrap()
        };
        let mut t = std::collections::HashMap::new();
        for n in [1, 3, 5, 7] {
            let id: String = sqlx::query_scalar("SELECT md5('t' || $1)::uuid::text")
                .bind(n.to_string())
                .fetch_one(&pool)
                .await
                .unwrap();
            t.insert(n, id);
        }
        let t = |n: i32| t[&n].clone();
        for (network, want) in [
            (Some("MATIC"), vec![t(7), t(3), t(1)]),
            (Some("ETHEREUM"), vec![t(5)]),
            (None, vec![t(7), t(5), t(3), t(1)]),
        ] {
            let q: Vec<(&str, &str)> = network.map(|n| ("network", n)).into_iter().collect();
            let f = parse_filters(&pairs(&q)).unwrap();
            let (extra, binds, param) = trades_filters(&f).unwrap();
            let read = ids(trades_leg_sql(&extra, param.as_deref()), &binds).await;
            // The read over every verified listing: the same filter, applied after.
            let whole = ids(trades_leg_sql(&extra, None), &binds).await;
            assert_eq!(read, want, "{network:?}");
            assert_eq!(read, whole, "{network:?}");
        }
        own.drop().await;
    }

    #[test]
    fn parses_repeated_items_and_the_window() {
        let (items, per) = parse_open_by_items(&pairs(&[
            ("item", "0x016A61FEB6377239E34425B82E5C4B367E52457F-12"),
            ("item", "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-0"),
            ("perContract", "500"),
        ]))
        .unwrap();
        assert_eq!(
            items,
            vec![
                (
                    "0x016a61feb6377239e34425b82e5c4b367e52457f".to_string(),
                    "12".to_string()
                ),
                (
                    "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
                    "0".to_string()
                )
            ]
        );
        assert_eq!(per, 500);
        let one = pairs(&[("item", "0x016a61feb6377239e34425b82e5c4b367e52457f-1")]);
        assert_eq!(parse_open_by_items(&one).unwrap().1, 500);
        assert_eq!(
            parse_open_by_items(&pairs(&[
                ("item", "0x016a61feb6377239e34425b82e5c4b367e52457f-1"),
                ("perContract", "999999")
            ]))
            .unwrap()
            .1,
            5000
        );
        assert_eq!(
            parse_open_by_items(&pairs(&[
                ("item", "0x016a61feb6377239e34425b82e5c4b367e52457f-1"),
                ("perContract", "0")
            ]))
            .unwrap()
            .1,
            1
        );
        for bad in [
            "",
            "0x016a61feb6377239e34425b82e5c4b367e52457f",
            "0x016a61feb6377239e34425b82e5c4b367e52457f-",
            "0x016a61feb6377239e34425b82e5c4b367e52457f-abc",
            "0x016a-12",
            "016a61feb6377239e34425b82e5c4b367e52457f-12",
        ] {
            assert!(
                parse_open_by_items(&pairs(&[("item", bad)])).is_err(),
                "{bad:?}"
            );
        }
        assert!(parse_open_by_items(&[]).is_err());
        let max_id = alloy_primitives::U256::MAX.to_string();
        let (items, _) = parse_open_by_items(&pairs(&[(
            "item",
            &format!("0x016A61FEB6377239E34425B82E5C4B367E52457F-{max_id}"),
        )]))
        .unwrap();
        assert_eq!(
            items,
            vec![(
                "0x016a61feb6377239e34425b82e5c4b367e52457f".to_string(),
                max_id.clone()
            )]
        );
        assert!(
            parse_open_by_items(&pairs(&[(
                "item",
                &format!("0x016a61feb6377239e34425b82e5c4b367e52457f-{max_id}0"),
            )]))
            .is_err()
        );
    }

    #[test]
    fn seconds_are_scaled_to_milliseconds_and_millis_pass_through() {
        assert_eq!(
            from_seconds_to_milliseconds(1_700_000_000.0),
            1_700_000_000_000
        );
        assert_eq!(from_seconds_to_milliseconds(0.0), 0);
        assert_eq!(
            from_seconds_to_milliseconds(1_700_000_000_000.0),
            1_700_000_000_000
        );
        assert_eq!(from_seconds_to_milliseconds(1e11_f64), 100_000_000_000);
    }

    #[test]
    fn the_token_id_encodes_the_item_and_the_legacy_filter_names_the_graph_fields() {
        assert_eq!(
            item_of_token("105312291668557186697918027683670432318895095400549111254310977536")
                .as_deref(),
            Some("1")
        );
        assert_eq!(item_of_token("7").as_deref(), Some("0"));
        assert_eq!(item_of_token("x"), None);
        let f = parse_filters(&pairs(&[
            ("contractAddress", "0xABC"),
            ("itemId", "12"),
            ("status", "open"),
            ("sortBy", "cheapest"),
        ]))
        .unwrap();
        // The expiry cutoff is the start of the instant's 30-second window.
        let w = legacy_where(&f, 61_500);
        assert_eq!(w, legacy_where(&f, 89_999));
        assert_ne!(w, legacy_where(&f, 90_000));
        assert_eq!(w["nftAddress"], "0xabc");
        assert_eq!(w["item"], "0xabc-12");
        assert_eq!(
            w["and"][0]["or"],
            json!([
                {"expiresAt_gt":"60","expiresAt_lt":"100000000000"},
                {"expiresAt_gt":"60000","expiresAt_gte":"100000000000"}
            ])
        );
        assert_eq!(legacy_order_by(f.sort_by), ("price", "asc"));
        let sql = trades_leg_sql(" AND u.signer = $3", None);
        assert!(
            sql.contains("JOIN shop.nft n")
                && sql.contains("JOIN land_authz.token_right n")
                && sql.contains("u.type = 'public_nft_order'")
                && sql.contains("trade_cancellations")
                && sql.contains("LIMIT 1000"),
            "{sql}"
        );
    }

    #[test]
    fn the_book_reads_the_served_contracts_with_the_subgraph_status_rules() {
        let registries = Served {
            ethereum: 1,
            matic: 137,
            land: "0xland".to_string(),
            estate: "0xestate".to_string(),
            land_network: "ethereum-mainnet",
            names: "0xnames".to_string(),
        };
        let open = parse_filters(&pairs(&[
            ("owner", "0xABC"),
            ("status", "open"),
            ("sortBy", "cheapest"),
        ]))
        .unwrap();
        let (sql, binds) = book_from(&registries, &open, 1_000, true).unwrap();
        assert!(
            sql.contains("FROM shop.legacy_order o")
                && sql.contains("shop.collections c WHERE c.network = o.network AND c.contract_address = o.contract_address AND ((c.network = 'ethereum' AND c.chain_id = 1) OR (c.network = 'matic' AND c.chain_id = 137)))")
                && sql.contains("o.contract_address IN ($1, $2, $3)")
                && sql.contains("LEFT JOIN land_authz.token_right tr")
                && sql.contains("o.seller = $4")
                && sql.contains("o.status = 'open' AND o.expires_at > $5::bigint")
                && sql.contains("THEN tr.owner = o.seller AND (tr.updated_block <= land_fold.folded_block")
                && sql.contains("n.transferred_block <= nft_fold.folded_block")
                && sql.contains("e.block_number > land_fold.folded_block")
                && sql.contains("e.block_number > nft_fold.folded_block")
                && sql.contains("watched.refold_owed"),
            "{sql}"
        );
        assert_eq!(
            binds,
            vec![
                "0xland".to_string(),
                "0xestate".to_string(),
                "0xnames".to_string(),
                "0xabc".to_string(),
                "1000".to_string()
            ]
        );
        assert_eq!(
            book_order_by(open.sort_by, false),
            "o.price ASC, o.order_id ASC"
        );
        let (polygon, _) = book_from(&registries, &open, 1_000, false).unwrap();
        assert!(!polygon.contains("land_authz"), "{polygon}");
        // Another status is that status at any expiry; none is any unexpired.
        let sold = parse_filters(&pairs(&[("status", "sold")])).unwrap();
        let (sql, binds) = book_from(&registries, &sold, 1_000, false).unwrap();
        assert!(
            sql.ends_with("AND o.status = $4") && !sql.contains("expires_at"),
            "{sql}"
        );
        assert_eq!(binds.last().map(String::as_str), Some("sold"));
        let any = parse_filters(&[]).unwrap();
        let (sql, _) = book_from(&registries, &any, 1_000, false).unwrap();
        assert!(sql.ends_with("AND o.expires_at > $4::bigint"), "{sql}");
        let moved = parse_filters(&pairs(&[("status", "transferred")])).unwrap();
        let (sql, _) = book_from(&registries, &moved, 1_000, false).unwrap();
        assert!(sql.contains("= 'transferred'"), "{sql}");
        // The subgraph's composite item, or a bare id beside the contract.
        let item = parse_filters(&pairs(&[("itemId", "0xC-3")])).unwrap();
        let (sql, binds) = book_from(&registries, &item, 0, false).unwrap();
        assert!(
            !sql.contains("div(o.token_id")
                && sql.contains(&format!(
                    "network = 'matic' AND contract_address = $5 AND token_id >= $6::numeric * {ITEM_ID_SHIFT}::numeric AND token_id < ($6::numeric + 1) * {ITEM_ID_SHIFT}::numeric"
                )),
            "{sql}"
        );
        assert!(
            sql.contains("c.contract_address = o.contract_address AND ((c.network = 'ethereum' AND c.chain_id = 1) OR (c.network = 'matic' AND c.chain_id = 137)) AND i.chain_id = 1 AND i.item_id = $6::numeric"),
            "{sql}"
        );
        assert!(binds.ends_with(&["0xc".to_string(), "3".to_string()]));
        let bare = parse_filters(&pairs(&[("contractAddress", "0xD"), ("itemId", "4")])).unwrap();
        let (_, binds) = book_from(&registries, &bare, 0, false).unwrap();
        assert!(binds.ends_with(&["0xd".to_string(), "4".to_string()]));
        // A token or item no index could hold matches no order.
        for bad in [("tokenId", "abc"), ("itemId", "0xc-x"), ("tokenId", "")] {
            let f = parse_filters(&pairs(&[bad])).unwrap();
            assert!(book_from(&registries, &f, 0, false).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn item_id_filter_is_sargable_on_both_legs() {
        let registries = Served {
            ethereum: 1,
            matic: 137,
            land: "0xland".to_string(),
            estate: "0xestate".to_string(),
            land_network: "ethereum-mainnet",
            names: "0xnames".to_string(),
        };
        let f = parse_filters(&pairs(&[("contractAddress", "0xABC"), ("itemId", "42")])).unwrap();
        let (sql, binds) = book_from(&registries, &f, 0, false).unwrap();
        // No network: each network is a leg of the source. The Polygon leg
        // is the item's token range, each leg is read only for a collection
        // of its network, and no `OR` holds the range.
        assert!(
            sql.starts_with(&format!(
                "FROM (SELECT * FROM shop.legacy_order WHERE network = 'matic' AND contract_address = $6 \
                 AND token_id >= $7::numeric * {ITEM_ID_SHIFT}::numeric AND token_id < ($7::numeric + 1) * {ITEM_ID_SHIFT}::numeric \
                 AND EXISTS (SELECT 1 FROM shop.collections c WHERE c.network = 'matic' AND c.contract_address = $6) \
                 UNION ALL SELECT * FROM shop.legacy_order WHERE network = 'ethereum' AND contract_address = $6 \
                 AND EXISTS (SELECT 1 FROM shop.collections c WHERE c.network = 'ethereum' AND c.contract_address = $6)) o \
                 LEFT JOIN shop.nft n "
            )),
            "{sql}"
        );
        let tail = &sql[sql.find(" AND (o.network = 'matic' OR EXISTS (").unwrap()..];
        assert!(
            !sql.contains("div(o.token_id")
                && !sql.contains("o.token_id >=")
                && tail.contains("n.wearable_id")
                && tail.ends_with("AND i.item_id = $7::numeric))"),
            "{sql}"
        );
        assert!(binds.ends_with(&["0xabc".to_string(), "42".to_string()]));

        let matic_only = parse_filters(&pairs(&[
            ("network", "MATIC"),
            ("contractAddress", "0xABC"),
            ("itemId", "42"),
        ]))
        .unwrap();
        let (msql, mbinds) = book_from(&registries, &matic_only, 0, false).unwrap();
        let mtail = &msql[msql.find("AND o.contract_address = $7").unwrap()..];
        assert!(
            msql.contains("AND o.network = $6")
                && mtail
                    == format!(
                        "AND o.contract_address = $7 AND o.token_id >= $8::numeric * {ITEM_ID_SHIFT}::numeric AND o.token_id < ($8::numeric + 1) * {ITEM_ID_SHIFT}::numeric"
                    ),
            "{msql}"
        );
        assert!(mbinds.ends_with(&["matic".to_string(), "0xabc".to_string(), "42".to_string()]));

        let eth_only = parse_filters(&pairs(&[
            ("network", "ETHEREUM"),
            ("contractAddress", "0xABC"),
            ("itemId", "42"),
        ]))
        .unwrap();
        let (esql, ebinds) = book_from(&registries, &eth_only, 0, false).unwrap();
        let etail = &esql[esql.find("AND o.contract_address = $7").unwrap()..];
        assert!(
            esql.contains("AND o.network COLLATE \"C\" = $6")
                && etail.starts_with(
                    "AND o.contract_address = $7 AND EXISTS (SELECT 1 FROM shop.collections c WHERE c.network = 'ethereum' AND c.contract_address = $7) \
                     AND EXISTS (SELECT 1 FROM shop.collections c JOIN shop.items i"
                )
                && etail.contains("n.wearable_id")
                && !etail.contains("o.token_id >=")
                && !etail.contains("o.network = 'matic'"),
            "{esql}"
        );
        assert!(ebinds.ends_with(&[
            "ethereum".to_string(),
            "0xabc".to_string(),
            "42".to_string()
        ]));
        // An open or transferred read keeps the network an index key, and so
        // does a read with no item.
        for (query, plain) in [
            (vec![("status", "open")], true),
            (vec![("status", "transferred")], true),
            (vec![("status", "sold")], false),
        ] {
            let mut pairs_of = vec![
                ("network", "ETHEREUM"),
                ("contractAddress", "0xABC"),
                ("itemId", "42"),
            ];
            pairs_of.extend(query);
            let f = parse_filters(&pairs(&pairs_of)).unwrap();
            let (sql, _) = book_from(&registries, &f, 0, false).unwrap();
            assert_eq!(sql.contains(" AND o.network = $"), plain, "{sql}");
            assert_eq!(
                sql.contains(" AND o.network COLLATE \"C\" = $"),
                !plain,
                "{sql}"
            );
        }
        let network_only = parse_filters(&pairs(&[("network", "ETHEREUM")])).unwrap();
        let (sql, _) = book_from(&registries, &network_only, 0, false).unwrap();
        assert!(sql.ends_with(" AND o.network = $5"), "{sql}");

        // An item read sorts a time or a price on a key no index holds, in
        // the same order.
        for (sort, plain, item) in [
            (
                None,
                "o.created_at DESC, o.order_id ASC",
                "o.created_at + 0 DESC, o.order_id ASC",
            ),
            (
                Some(OrderSortBy::Oldest),
                "o.created_at ASC, o.order_id ASC",
                "o.created_at + 0 ASC, o.order_id ASC",
            ),
            (
                Some(OrderSortBy::RecentlyUpdated),
                "o.updated_at DESC, o.order_id ASC",
                "o.updated_at + 0 DESC, o.order_id ASC",
            ),
            (
                Some(OrderSortBy::Cheapest),
                "o.price ASC, o.order_id ASC",
                "o.price + 0 ASC, o.order_id ASC",
            ),
            (
                Some(OrderSortBy::IssuedIdAsc),
                "o.token_id ASC, o.order_id ASC",
                "o.token_id ASC, o.order_id ASC",
            ),
            (
                Some(OrderSortBy::IssuedIdDesc),
                "o.token_id DESC, o.order_id ASC",
                "o.token_id DESC, o.order_id ASC",
            ),
        ] {
            assert_eq!(book_order_by(sort, false), plain);
            assert_eq!(book_order_by(sort, true), item);
        }
        let (rows_sql, _) = book_rows_sql(&registries, &f, 24, false, 0).unwrap();
        assert!(
            rows_sql.ends_with(" ORDER BY o.created_at + 0 DESC, o.order_id ASC LIMIT 24"),
            "{rows_sql}"
        );
        let no_item = parse_filters(&pairs(&[("contractAddress", "0xABC")])).unwrap();
        let (rows_sql, _) = book_rows_sql(&registries, &no_item, 24, false, 0).unwrap();
        assert!(
            rows_sql.ends_with(" ORDER BY o.created_at DESC, o.order_id ASC LIMIT 24"),
            "{rows_sql}"
        );

        let max_uint = alloy_primitives::U256::MAX.to_string();
        for (item_id, expected_bind) in [
            ("0", "0"),
            ("42", "42"),
            ("0xABC-7", "7"),
            (max_uint.as_str(), max_uint.as_str()),
        ] {
            let f = parse_filters(&pairs(&[("contractAddress", "0xABC"), ("itemId", item_id)]))
                .unwrap();
            let (extra, binds, _) = trades_filters(&f).expect(item_id);
            assert!(
                !extra.contains("u.item_id::text")
                    && extra.contains(" AND u.item_id = $4::numeric"),
                "{item_id}: {extra}"
            );
            assert_eq!(binds, vec!["0xabc".to_string(), expected_bind.to_string()]);
        }

        let too_long = "1".repeat(79);
        let over_u256 = "9".repeat(78);
        for bad in [
            "00",
            "07",
            "0xabc-07",
            "abc",
            "0xabc-x",
            "",
            "0xabc-",
            "+1",
            "1.0",
            too_long.as_str(),
            over_u256.as_str(),
        ] {
            let f = parse_filters(&pairs(&[("itemId", bad)])).unwrap();
            assert!(trades_filters(&f).is_none(), "{bad:?}");
        }
    }

    fn bench_served() -> Served {
        Served {
            ethereum: 1,
            matic: 137,
            land: "0xland".to_string(),
            estate: "0xestate".to_string(),
            land_network: "ethereum-mainnet",
            names: "0xnames".to_string(),
        }
    }

    /// A book for the plans of the item filter, and its two contracts.
    ///
    /// The Polygon collection holds `49 * n` orders with their tokens:
    /// `10 * n` of item 0, in the middle of the book by creation time, `n` of
    /// each of the items 1 to 39 and none of item 40. 200 more Polygon
    /// collections hold `50 * n` orders, half of item 0 and half over the
    /// items 0 to 49: every collection numbers its items from 0, so they
    /// share token ranges, and the contract is what selects an item's
    /// orders. The Ethereum collection holds `n` orders, half of each of its
    /// two items.
    async fn seed_item_book(pool: &sqlx::PgPool, n: i64) -> (String, String) {
        let polygon = format!("0x{:040x}", 1);
        let ethereum = format!("0x{:040x}", 300);
        let seller = "0x00000000000000000000000000000000000000aa";
        let market = "0x00000000000000000000000000000000000000dd";
        let collection = "network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at";
        let order = "network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, \
             status, created_block, created_log, created_at, updated_block, updated_log, updated_at";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections ({collection}) \
             SELECT 'matic', '0x' || lpad(to_hex(g), 40, '0'), 137, 'Bench ' || g, '{seller}', '{seller}', \
                    'urn:decentraland:matic:collections-v2:0x' || lpad(to_hex(g), 40, '0'), true, true, false, 0, 0, 0, now() \
             FROM generate_series(1, 201) g; \
             INSERT INTO shop.collections ({collection}) \
             VALUES ('ethereum', '{ethereum}', 1, 'Bench Ethereum', '{seller}', '{seller}', \
                     'urn:decentraland:ethereum:collections-v1:bench', true, true, false, 0, 0, 0, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'ethereum', '{ethereum}', g, 1, 'wearable_v1', 'urn:decentraland:ethereum:collections-v1:bench:w' || g, \
                    '{seller}', 'common', 1, 10, 9, 0, 'Wearable ' || g, 'hat', 0, 0, 0, now() \
             FROM generate_series(0, 1) g; \
             INSERT INTO shop.legacy_order ({order}) \
             SELECT 'matic', '{market}', 'bench-' || g, '{polygon}', \
                    (CASE WHEN g <= 10 * {n} THEN 0 ELSE (g - 10 * {n} - 1) / {n} + 1 END)::numeric * {ITEM_ID_SHIFT}::numeric + g, \
                    '{seller}', 1000 + g, 4102444800000, CASE WHEN g % 4 = 0 THEN 'open' ELSE 'sold' END, \
                    g, 0, 1600000000 + (g + 20 * {n}) % (49 * {n}), g, 0, 1600000000 + (g + 20 * {n}) % (49 * {n}) \
             FROM generate_series(1, 49 * {n}) g; \
             INSERT INTO shop.legacy_order ({order}) \
             SELECT 'matic', '{market}', 'other-' || g, '0x' || lpad(to_hex(2 + g % 200), 40, '0'), \
                    (CASE WHEN g % 2 = 0 THEN 0 ELSE g / 2 % 50 END)::numeric * {ITEM_ID_SHIFT}::numeric + g, \
                    '{seller}', 1000 + g, 4102444800000, 'open', \
                    g, 0, 1600000000 + g * 49 / 50, g, 0, 1600000000 + g * 49 / 50 \
             FROM generate_series(1, 50 * {n}) g; \
             INSERT INTO shop.legacy_order ({order}) \
             SELECT 'ethereum', '{market}', 'eth-' || g, '{ethereum}', g, '{seller}', 1000 + g, 4102444800000, 'open', \
                    g, 0, 1600000000 + g, g, 0, 1600000000 + g \
             FROM generate_series(1, {n}) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT network, contract_address, token_id, seller, \
                    CASE WHEN network = 'ethereum' THEN 'w' || token_id % 2 END, 1, 1, 1, 0, 1 \
             FROM shop.legacy_order WHERE contract_address IN ('{polygon}', '{ethereum}'); \
             ANALYZE shop.collections; ANALYZE shop.items; ANALYZE shop.legacy_order; ANALYZE shop.nft"
        )))
        .execute(pool)
        .await
        .unwrap();
        (polygon, ethereum)
    }

    /// The plan of `sql` on its second run, the shared buffers of its top
    /// node (hit and read) and the `shop.legacy_order` indexes it scans (a
    /// node that never ran scans none).
    async fn explain(
        conn: &mut PgConnection,
        sql: &str,
        binds: &[String],
    ) -> (Vec<String>, u64, Vec<String>) {
        let sql = format!("EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) {sql}");
        let mut lines: Vec<String> = Vec::new();
        for _ in 0..2 {
            let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.clone()));
            for b in binds {
                q = q.bind(b);
            }
            lines = q.fetch_all(&mut *conn).await.unwrap();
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
        for l in lines.iter().filter(|l| !l.contains("(never executed)")) {
            let name = l
                .split_once(" using ")
                .or(l.split_once("Bitmap Index Scan on "))
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .filter(|n| n.starts_with("legacy_order_"));
            if let Some(name) = name.filter(|n| !indexes.iter().any(|i| i == n)) {
                indexes.push(name.to_string());
            }
        }
        (lines, buffers, indexes)
    }

    /// Whether `plan` scans `legacy_order_token_idx` with the contract and
    /// both bounds of the item's `token_id` range in its index condition.
    fn seeks_item_range(plan: &[String]) -> bool {
        plan.windows(2).any(|w| {
            w[0].contains("legacy_order_token_idx")
                && w[1].trim_start().starts_with("Index Cond: ")
                && [
                    "(contract_address)::text = ",
                    "(token_id >= ",
                    "(token_id < ",
                ]
                .iter()
                .all(|bound| w[1].contains(bound))
        })
    }

    /// Whether `plan` reads the item's range in token ID order and stops at
    /// the page: its sort takes the tokens presorted.
    fn walks_in_token_order(plan: &[String]) -> bool {
        plan.iter()
            .any(|line| line.trim_start().starts_with("Presorted Key: o.token_id"))
    }

    /// An item's page seeks its range of `legacy_order_token_idx` at any
    /// page size and sort, with a status or without one: with a network,
    /// with a composite `itemId` on the network of its contract
    /// ([`legacy_scope`]) and, without a status, with both networks as
    /// legs. Item 0 holds a tenth of the book, so a planner that could walk
    /// the sort's index for a page of 1 would choose that walk. On one
    /// network, a page of 1 in token ID order walks the range in that order,
    /// for the first item of the contract and for a later one.
    #[tokio::test]
    async fn an_item_page_seeks_its_token_range_at_any_size() {
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_item_plan").await
        else {
            return;
        };
        let (polygon, _) = seed_item_book(&own.pool, 50).await;
        let served = bench_served();
        let mut conn = own.pool.acquire().await.unwrap();
        for item in ["0", "7"] {
            let composite = format!("{polygon}-{item}");
            for (arm, scoped) in [
                (
                    vec![
                        ("network", "MATIC"),
                        ("contractAddress", polygon.as_str()),
                        ("itemId", item),
                    ],
                    false,
                ),
                (vec![("itemId", composite.as_str())], true),
                (vec![("itemId", composite.as_str())], false),
            ] {
                for sort in [
                    "recently_listed",
                    "oldest",
                    "recently_updated",
                    "cheapest",
                    "issued_id_asc",
                    "issued_id_desc",
                ] {
                    let mut query = arm.clone();
                    query.push(("sortBy", sort));
                    let mut f = parse_filters(&pairs(&query)).unwrap();
                    if scoped {
                        f = legacy_scope(&mut conn, &served, f, Utc::now())
                            .await
                            .unwrap();
                        assert_eq!(f.network, Some(Network::Matic), "{query:?}");
                    }
                    let in_token_order = f.network.is_some() && sort.starts_with("issued_id");
                    for first in [1, 5, 24, 1000] {
                        let (sql, binds) = book_rows_sql(&served, &f, first, false, 0).unwrap();
                        let (plan, _, indexes) = explain(&mut conn, &sql, &binds).await;
                        assert!(
                            seeks_item_range(&plan) && indexes == ["legacy_order_token_idx"],
                            "{query:?} scoped={scoped} first={first}: {}",
                            plan.join("\n")
                        );
                        assert!(
                            !(in_token_order && first == 1) || walks_in_token_order(&plan),
                            "{query:?} scoped={scoped} first={first}: {}",
                            plan.join("\n")
                        );
                    }
                }
            }
        }
        // With a status the page seeks the range too: a later item of the
        // contract with each status, and the first item with a status that
        // no index of the book holds.
        for (item, statuses) in [
            ("7", vec!["open", "sold", "transferred"]),
            ("0", vec!["sold"]),
        ] {
            let composite = format!("{polygon}-{item}");
            for status in statuses {
                for (arm, scoped) in [
                    (
                        vec![
                            ("network", "MATIC"),
                            ("contractAddress", polygon.as_str()),
                            ("itemId", item),
                        ],
                        false,
                    ),
                    (vec![("itemId", composite.as_str())], true),
                ] {
                    for sort in ["recently_listed", "cheapest", "issued_id_asc"] {
                        let mut query = arm.clone();
                        query.push(("status", status));
                        query.push(("sortBy", sort));
                        let mut f = parse_filters(&pairs(&query)).unwrap();
                        if scoped {
                            f = legacy_scope(&mut conn, &served, f, Utc::now())
                                .await
                                .unwrap();
                        }
                        for first in [1, 1000] {
                            let (sql, binds) = book_rows_sql(&served, &f, first, false, 0).unwrap();
                            let (plan, _, _) = explain(&mut conn, &sql, &binds).await;
                            assert!(
                                seeks_item_range(&plan),
                                "{query:?} scoped={scoped} first={first}: {}",
                                plan.join("\n")
                            );
                        }
                    }
                }
            }
        }
        drop(conn);
        own.drop().await;
    }

    /// The rows of `sql`, each as JSON, in the statement's order.
    async fn json_rows(
        conn: &mut PgConnection,
        sql: &str,
        binds: &[String],
    ) -> Vec<serde_json::Value> {
        let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT to_jsonb(r) FROM ({sql}) r"
        )));
        for b in binds {
            q = q.bind(b);
        }
        q.fetch_all(conn).await.unwrap()
    }

    /// The item filter this module emitted before, which only the tests
    /// keep: one predicate over both networks, with `div()` on the token of
    /// a Polygon order. It follows the read's other filters, and the
    /// contract and the item are the binds `contract` and `item`.
    fn old_item_filter(contract: usize, item: usize) -> String {
        format!(
            " AND o.contract_address = ${contract} AND ((o.network = 'matic' AND div(o.token_id, {ITEM_ID_SHIFT}::numeric) = ${item}::numeric) \
             OR (o.network = 'ethereum' AND EXISTS (SELECT 1 FROM shop.collections c \
             JOIN shop.items i ON i.network = c.network AND i.contract_address = c.contract_address AND i.urn = c.urn || ':' || n.wearable_id \
             WHERE c.network = 'ethereum' AND c.contract_address = o.contract_address \
             AND ((c.network = 'ethereum' AND c.chain_id = 1) OR (c.network = 'matic' AND c.chain_id = 137)) \
             AND i.chain_id = 1 AND i.item_id = ${item}::numeric)))"
        )
    }

    /// The rows statement this module emitted before for `query`, whose last
    /// pair is the item filter, and its binds: [`old_item_filter`] after the
    /// other filters, the plain sort keys, and the land joins with `land`.
    fn old_rows_sql(
        served: &Served,
        query: &[(String, String)],
        first: i64,
        land: bool,
    ) -> (String, Vec<String>) {
        let f = parse_filters(query).unwrap();
        let rest = parse_filters(&query[..query.len() - 1]).unwrap();
        let (rest_from, rest_binds) = book_from(served, &rest, 0, land).unwrap();
        // Its binds: those of the other filters, then the contract and the
        // item.
        let (_, binds) = book_from(served, &f, 0, false).unwrap();
        assert_eq!(rest_binds[..], binds[..binds.len() - 2], "{query:?}");
        let sql = format!(
            "SELECT {} {rest_from}{} ORDER BY {} LIMIT {first}",
            book_order_columns(land),
            old_item_filter(binds.len() - 1, binds.len()),
            book_order_by(f.sort_by, false)
        );
        (sql, binds)
    }

    /// An item read returns the rows of the predicate it replaces
    /// ([`old_rows_sql`]), in the same order, on every arm: with a network,
    /// with a composite `itemId` on the network of its contract
    /// ([`legacy_scope`]) and with both networks as legs. The contracts are a
    /// Polygon collection, an Ethereum collection and an address with no
    /// catalogue row, and each network is also asked for the collection of
    /// the other. Half of the open orders read `transferred`.
    #[tokio::test]
    async fn an_item_read_returns_the_rows_of_the_old_predicate() {
        use crate::market::chain_walk::ChainNet;
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_item_rows").await
        else {
            return;
        };
        let (polygon, ethereum) = seed_item_book(&own.pool, 8).await;
        crate::market::owned_items::test_support::publish(
            &own.pool,
            &[ChainNet::Matic, ChainNet::Ethereum],
            false,
            std::time::Duration::ZERO,
        )
        .await;
        // The seller holds every token of an order at the published fold,
        // except each eighth one. On Polygon those are open orders.
        sqlx::query("UPDATE shop.nft SET owner = '0x00000000000000000000000000000000000000bb' WHERE mod(token_id, 8) = 0")
            .execute(&own.pool)
            .await
            .unwrap();
        let served = bench_served();
        let unplaced = format!("0x{:040x}", 999);
        let mut conn = own.pool.acquire().await.unwrap();
        const ALL: i64 = 1_000_000;
        let mut found_by_status = std::collections::BTreeMap::new();
        for (contract, items) in [
            (&polygon, [("0", 80), ("7", 8), ("40", 0)]),
            (&ethereum, [("0", 4), ("1", 4), ("40", 0)]),
            (&unplaced, [("0", 0), ("1", 0), ("40", 0)]),
        ] {
            for (item, orders) in items {
                let composite = format!("{contract}-{item}");
                // (the filters before the item, the item, whether the
                // legacy leg takes the network of the contract)
                for (filters, item_id, scoped) in [
                    (
                        vec![("network", "MATIC"), ("contractAddress", contract.as_str())],
                        item,
                        false,
                    ),
                    (
                        vec![
                            ("network", "ETHEREUM"),
                            ("contractAddress", contract.as_str()),
                        ],
                        item,
                        false,
                    ),
                    (vec![("contractAddress", contract.as_str())], item, false),
                    (vec![], composite.as_str(), false),
                    (vec![], composite.as_str(), true),
                ] {
                    for status in [None, Some("open"), Some("sold"), Some("transferred")] {
                        for sort in ["recently_listed", "issued_id_asc"] {
                            let mut query = filters.clone();
                            query.extend(status.map(|s| ("status", s)));
                            query.push(("sortBy", sort));
                            query.push(("itemId", item_id));
                            let query = pairs(&query);
                            let mut f = parse_filters(&query).unwrap();
                            // The land joins of the statement before: a
                            // read that could answer an open LAND order.
                            let old_land = f.contract_address.is_none()
                                && f.network != Some(Network::Matic)
                                && status != Some("sold");
                            if scoped {
                                f = legacy_scope(&mut conn, &served, f, Utc::now())
                                    .await
                                    .unwrap();
                            }
                            let (new, binds) = book_rows_sql(&served, &f, ALL, false, 0).unwrap();
                            let (old, old_binds) = old_rows_sql(&served, &query, ALL, old_land);
                            let found = json_rows(&mut conn, &new, &binds).await;
                            assert_eq!(
                                found,
                                json_rows(&mut conn, &old, &old_binds).await,
                                "{query:?} scoped={scoped}"
                            );
                            // An order is on the network of its collection.
                            let on_network = match f.network {
                                Some(Network::Matic) => contract == &polygon,
                                Some(Network::Ethereum) => contract == &ethereum,
                                None => true,
                            };
                            if status.is_none() {
                                assert_eq!(
                                    found.len(),
                                    if on_network { orders } else { 0 },
                                    "{query:?} scoped={scoped}"
                                );
                            }
                            *found_by_status.entry(status).or_insert(0) += found.len();
                        }
                    }
                }
            }
        }
        // No status of the comparison is empty.
        assert!(
            found_by_status.len() == 4 && found_by_status.values().all(|rows| *rows > 0),
            "{found_by_status:?}"
        );
        drop(conn);
        own.drop().await;
    }

    /// The count of an item read on one network is the read's own `FROM`,
    /// with no second network condition: a constant network brings the
    /// bitmap of every Ethereum order back. A read on both networks counts
    /// each network with the constant, which removes the other leg. The
    /// statements are those the connection prepared for [`book_total`].
    #[tokio::test]
    async fn the_count_of_an_item_read_on_one_network_does_not_repeat_the_network() {
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_item_count").await
        else {
            return;
        };
        use sqlx::{ConnectOptions as _, Connection as _};
        let (polygon, ethereum) = seed_item_book(&own.pool, 8).await;
        let mut settings = super::super::Settings::for_tests();
        settings.market.indexes.chain_id_ethereum = ChainNet::Ethereum.chain_id();
        settings.market.indexes.chain_id_matic = ChainNet::Matic.chain_id();
        let state = MarketplaceState::new(
            own.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        );
        let book = served(&state);
        let unplaced = format!("0x{:040x}-0", 999);
        let on_polygon = format!("{polygon}-7");
        for (query, scoped, orders, constants) in [
            (
                vec![
                    ("network", "MATIC"),
                    ("contractAddress", polygon.as_str()),
                    ("itemId", "7"),
                ],
                false,
                8,
                vec![],
            ),
            (
                vec![
                    ("network", "ETHEREUM"),
                    ("contractAddress", ethereum.as_str()),
                    ("itemId", "0"),
                ],
                false,
                4,
                vec![],
            ),
            (vec![("itemId", on_polygon.as_str())], true, 8, vec![]),
            (
                vec![("itemId", unplaced.as_str())],
                true,
                0,
                vec!["ethereum", "matic"],
            ),
        ] {
            // A connection of its own: it has prepared no other count.
            let mut conn = own.pool.connect_options().connect().await.unwrap();
            let mut f = parse_filters(&pairs(&query)).unwrap();
            if scoped {
                f = legacy_scope(&mut conn, &book, f, Utc::now()).await.unwrap();
            }
            assert_eq!(f.network.is_none(), !constants.is_empty(), "{query:?}");
            let total = book_total(&mut conn, &state, &f, 1000, false, 0)
                .await
                .unwrap();
            assert_eq!(total, orders, "{query:?}");
            let mut counts: Vec<String> = sqlx::query_scalar(
                "SELECT statement FROM pg_prepared_statements WHERE statement LIKE 'SELECT count(*) FROM (SELECT 1 FROM %'",
            )
            .fetch_all(&mut conn)
            .await
            .unwrap();
            counts.sort();
            let (from, _) = book_from(&book, &f, 0, false).unwrap();
            let mut expected: Vec<String> = if constants.is_empty() {
                vec![format!(
                    "SELECT count(*) FROM (SELECT 1 {from} LIMIT 1000) x"
                )]
            } else {
                constants
                    .iter()
                    .map(|network| {
                        format!(
                            "SELECT count(*) FROM (SELECT 1 {from} AND o.network = '{network}' LIMIT 1000) x"
                        )
                    })
                    .collect()
            };
            expected.sort();
            assert_eq!(counts, expected, "{query:?}");
            conn.close().await.unwrap();
        }
        own.drop().await;
    }

    /// The trade leg's item filter, `u.item_id = $p::numeric` for a
    /// canonical ID, returns the rows of the comparison it replaces,
    /// `u.item_id::text = $p`, which only this test keeps. The listings are
    /// tokens of three items, one of them stored with a leading zero, and
    /// the requests name the items as plain and composite IDs, canonical or
    /// not.
    #[tokio::test]
    async fn the_trade_item_filter_returns_the_rows_of_the_text_comparison() {
        use crate::market::chain_walk::ChainNet;
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_item_trades").await
        else {
            return;
        };
        let pool = own.pool.clone();
        crate::market::trade_events::tests::publish_cursors(&pool).await;
        crate::market::owned_items::test_support::publish(
            &pool,
            &[ChainNet::Matic],
            false,
            std::time::Duration::ZERO,
        )
        .await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        let marketplace = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0;
        // (n, item, issued ID, a zero before the stored token ID)
        for (n, item, issued, zero) in [
            (1, 7, 1, ""),
            (2, 7, 2, ""),
            (3, 0, 3, ""),
            (4, 70, 4, ""),
            (5, 7, 5, "0"),
        ] {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
                 VALUES (md5('t{n}')::uuid, 'MATIC', 137, 's{n}', 'h{n}', '{{}}', '{a}', 'public_nft_order', '2100-01-01', '2000-01-01', '{marketplace}', \
                         timestamp '2023-01-01' + make_interval(days => {n})); \
                 INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
                 VALUES (md5('sent{n}')::uuid, md5('t{n}')::uuid, 'sent', 3, '{c}', '0x'), \
                        (md5('received{n}')::uuid, md5('t{n}')::uuid, 'received', 1, '0xmana', '0x'); \
                 INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
                 VALUES (md5('sent{n}')::uuid, '{zero}' || ({item}::numeric * {ITEM_ID_SHIFT}::numeric + {issued})::text); \
                 INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('received{n}')::uuid, {n}); \
                 INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) VALUES (md5('t{n}')::uuid, 'matic', 'open', 0); \
                 INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
                 VALUES ('matic', '{c}', {item}::numeric * {ITEM_ID_SHIFT}::numeric + {issued}, '{a}', 1, 1, 1, 0, 1)"
            )))
            .execute(&pool)
            .await
            .unwrap();
        }
        let now = Utc::now().naive_utc();
        let rows = async |sql: String, binds: &[String]| -> Vec<serde_json::Value> {
            let mut q = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT to_jsonb(r) FROM ({sql}) r"
            )))
            .bind(now)
            .bind(None::<chrono::NaiveDateTime>);
            for b in binds {
                q = q.bind(b);
            }
            q.fetch_all(&pool).await.unwrap()
        };
        let composite = |item: &str| format!("{c}-{item}");
        for (item_id, listings) in [
            ("7".to_string(), 2),
            ("0".to_string(), 1),
            ("70".to_string(), 1),
            ("9".to_string(), 0),
            ("07".to_string(), 0),
            ("00".to_string(), 0),
            ("7.0".to_string(), 0),
            (composite("7"), 2),
            (composite("07"), 0),
        ] {
            for contract in [None, Some(c)] {
                let filters: Vec<(&str, &str)> = contract
                    .map(|c| ("contractAddress", c))
                    .into_iter()
                    .collect();
                let mut query = filters.clone();
                query.push(("itemId", item_id.as_str()));
                let new = match trades_filters(&parse_filters(&pairs(&query)).unwrap()) {
                    Some((extra, binds, network)) => {
                        assert!(extra.ends_with("::numeric"), "{extra}");
                        rows(trades_leg_sql(&extra, network.as_deref()), &binds).await
                    }
                    None => Vec::new(),
                };
                // The comparison before: the text of the item ID against
                // the ID as the request wrote it, after the other filters.
                let (extra, mut binds, _) =
                    trades_filters(&parse_filters(&pairs(&filters)).unwrap()).unwrap();
                let bare = item_id
                    .rsplit_once('-')
                    .map_or(item_id.as_str(), |(_, id)| id);
                binds.push(bare.to_string());
                let extra = format!("{extra} AND u.item_id::text = ${}", binds.len() + 2);
                let old = rows(trades_leg_sql(&extra, None), &binds).await;
                assert_eq!(new, old, "{item_id} {contract:?}");
                assert_eq!(new.len(), listings, "{item_id} {contract:?}");
            }
        }
        own.drop().await;
    }

    /// A composite `itemId` returns its orders in the order of the sort: on
    /// the one network of its contract, where the statement is that
    /// network's arm, and for a contract on both networks, where each
    /// network is a leg and the orders of the two legs interleave on every
    /// sort key. The pages are 1, 5 and 1,000 orders, at the start and past
    /// a skip of 3 (the route reads `skip + first` rows and skips itself).
    #[tokio::test]
    async fn a_composite_item_read_keeps_the_order_of_the_sort() {
        let Some(own) = crate::market::tests::support::OwnDb::create("orders_item_order").await
        else {
            return;
        };
        let (polygon, both) = seed_item_book(&own.pool, 8).await;
        // The seeded Ethereum collection becomes a Polygon collection too.
        // Its Ethereum orders of item 0 hold the even tokens 2 to 8, and the
        // Polygon orders of item 0 the odd tokens 1 to 9, with the times and
        // prices in the same alternation. Item 1 holds orders on both
        // networks too.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{both}', 137, 'Both', '0xaa', '0xaa', 'urn:decentraland:matic:collections-v2:{both}', \
                     true, true, false, 0, 0, 0, now()); \
             INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, \
                 expires_at, status, created_block, created_log, created_at, updated_block, updated_log, updated_at) \
             SELECT 'matic', '0xdd', 'both-' || item || '-' || g, '{both}', item::numeric * {ITEM_ID_SHIFT}::numeric + g, '0xaa', \
                    1000 + g, 4102444800000, 'open', g, 0, 1600000000 + g, g, 0, 1600000000 + g \
             FROM generate_series(0, 1) item, generate_series(1, 9, 2) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             SELECT network, contract_address, token_id, seller, 1, 1, 1, 0, 1 \
             FROM shop.legacy_order WHERE network = 'matic' AND contract_address = '{both}'"
        )))
        .execute(&own.pool)
        .await
        .unwrap();
        let served = bench_served();
        let mut conn = own.pool.acquire().await.unwrap();
        let number = |row: &serde_json::Value, column: &str| {
            let value = &row[column];
            let text = value
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| value.to_string());
            alloy_primitives::U256::from_str_radix(&text, 10).unwrap()
        };
        for (contract, networks, orders) in [
            (&polygon, vec!["MATIC"], 80),
            (&both, vec!["ETHEREUM", "MATIC"], 9),
        ] {
            for (sort, column, descending) in [
                ("recently_listed", "created_at", true),
                ("oldest", "created_at", false),
                ("recently_updated", "updated_at", true),
                ("cheapest", "price", false),
                ("issued_id_asc", "token_id", false),
                ("issued_id_desc", "token_id", true),
            ] {
                // The orders of each network's arm, sorted here.
                let mut expected = Vec::new();
                for network in &networks {
                    let f = parse_filters(&pairs(&[
                        ("network", *network),
                        ("contractAddress", contract.as_str()),
                        ("itemId", "0"),
                        ("sortBy", sort),
                    ]))
                    .unwrap();
                    let (sql, binds) = book_rows_sql(&served, &f, 1_000_000, false, 0).unwrap();
                    expected.extend(json_rows(&mut conn, &sql, &binds).await);
                }
                expected.sort_by(|a, b| {
                    let (x, y) = (number(a, column), number(b, column));
                    let key = if descending { y.cmp(&x) } else { x.cmp(&y) };
                    key.then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
                });
                assert_eq!(expected.len(), orders, "{contract} {sort}");
                let composite = format!("{contract}-0");
                let f = parse_filters(&pairs(&[("itemId", composite.as_str()), ("sortBy", sort)]))
                    .unwrap();
                let f = legacy_scope(&mut conn, &served, f, Utc::now())
                    .await
                    .unwrap();
                assert_eq!(
                    f.network,
                    (networks.len() == 1).then_some(Network::Matic),
                    "{contract}"
                );
                for skip in [0_usize, 3] {
                    for first in [1_usize, 5, 1000] {
                        let window = i64::try_from(skip + first).unwrap();
                        let (sql, binds) = book_rows_sql(&served, &f, window, false, 0).unwrap();
                        let found = json_rows(&mut conn, &sql, &binds).await;
                        let page = |rows: &[serde_json::Value]| -> Vec<serde_json::Value> {
                            rows.iter().skip(skip).take(first).cloned().collect()
                        };
                        assert_eq!(
                            page(&found),
                            page(&expected),
                            "{contract} {sort} skip={skip} first={first}"
                        );
                    }
                }
            }
        }
        drop(conn);
        own.drop().await;
    }

    /// The plans of the item filter over a seeded book: the statement this
    /// module emits against the statement it emitted before (one predicate
    /// over both networks, `div()` on the token, the land joins). It prints
    /// the shared buffers and the indexes of both plans. A composite
    /// `itemId` is read as the route reads it, on the network of its
    /// contract ([`legacy_scope`]). It fails unless both statements return
    /// the same rows in the same order, and unless a Polygon read seeks the
    /// item's `token_id` range of `legacy_order_token_idx` alone and reads
    /// fewer buffers (in token ID order: not more, and a page of 1 walks
    /// the range), and an Ethereum read scans no `legacy_order_pkey`. For a
    /// small page in a time or price order it also prints the plan with the
    /// plain sort keys.
    ///
    /// Run it from `services/catalyst`, with `CATALYST_TEST_DATABASE_URL`
    /// set as for `make catalyst-test`:
    /// `cargo test -p catalyst-shop --lib -- --ignored --nocapture market::orders::tests::item_filter_plans_benchmark`
    #[tokio::test]
    #[ignore = "benchmark"]
    async fn item_filter_plans_benchmark() {
        let own = crate::market::tests::support::OwnDb::create("orders_item_bench")
            .await
            .expect("the benchmark needs a database: set CATALYST_TEST_DATABASE_URL");
        let (polygon, ethereum) = seed_item_book(&own.pool, 1000).await;
        let served = bench_served();
        let composite = |contract: &str, item: u32| vec![("itemId", format!("{contract}-{item}"))];
        let on_network = |network: &'static str, contract: &str, item: u32| {
            vec![
                ("network", network.to_string()),
                ("contractAddress", contract.to_string()),
                ("itemId", item.to_string()),
            ]
        };
        let sorted = |mut query: Vec<(&'static str, String)>, sort: &str| {
            query.insert(0, ("sortBy", sort.to_string()));
            query
        };
        const ALL: i64 = 1_000_000;
        let mut conn = own.pool.acquire().await.unwrap();
        // (case, query with the item filter last, page size, orders of the
        // item, whether the read is a Polygon range)
        for (case, query, first, orders, range) in [
            (
                "composite itemId, no network, item with no order",
                composite(&polygon, 40),
                1000,
                0,
                true,
            ),
            (
                "composite itemId, no network, item with 1,000 orders",
                composite(&polygon, 7),
                1000,
                1000,
                true,
            ),
            (
                "composite itemId, no network, item with 10,000 orders",
                composite(&polygon, 0),
                1000,
                10_000,
                true,
            ),
            (
                "Polygon network, item with no order",
                on_network("MATIC", &polygon, 40),
                1000,
                0,
                true,
            ),
            (
                "Polygon network, item with 1,000 orders",
                on_network("MATIC", &polygon, 7),
                1000,
                1000,
                true,
            ),
            (
                "Polygon network, item with 10,000 orders",
                on_network("MATIC", &polygon, 0),
                1000,
                10_000,
                true,
            ),
            (
                "Polygon network, item with 10,000 orders, oldest first, page of 1",
                sorted(on_network("MATIC", &polygon, 0), "oldest"),
                1,
                10_000,
                true,
            ),
            (
                "Polygon network, item with 10,000 orders, newest first, page of 1",
                on_network("MATIC", &polygon, 0),
                1,
                10_000,
                true,
            ),
            (
                "Polygon network, item with 10,000 orders, newest first, page of 5",
                on_network("MATIC", &polygon, 0),
                5,
                10_000,
                true,
            ),
            (
                "composite itemId, no network, item with 10,000 orders, oldest first, page of 1",
                sorted(composite(&polygon, 0), "oldest"),
                1,
                10_000,
                true,
            ),
            (
                "composite itemId, no network, first item (10,000 orders), token ID order, page of 1",
                sorted(composite(&polygon, 0), "issued_id_asc"),
                1,
                10_000,
                true,
            ),
            (
                "composite itemId, no network, later item (1,000 orders), token ID order, page of 1",
                sorted(composite(&polygon, 7), "issued_id_asc"),
                1,
                1000,
                true,
            ),
            (
                "composite itemId, no network, later item (1,000 orders), highest token ID first, page of 1",
                sorted(composite(&polygon, 7), "issued_id_desc"),
                1,
                1000,
                true,
            ),
            (
                "Polygon network, first item (10,000 orders), token ID order, page of 1",
                sorted(on_network("MATIC", &polygon, 0), "issued_id_asc"),
                1,
                10_000,
                true,
            ),
            (
                "Polygon network, later item (1,000 orders), token ID order, page of 1",
                sorted(on_network("MATIC", &polygon, 7), "issued_id_asc"),
                1,
                1000,
                true,
            ),
            (
                "composite itemId, no network, Ethereum collection, item with 500 orders",
                composite(&ethereum, 0),
                1000,
                500,
                false,
            ),
            (
                "Ethereum network, item with 500 orders",
                on_network("ETHEREUM", &ethereum, 0),
                1000,
                500,
                false,
            ),
        ] {
            let query: Vec<(String, String)> = query
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect();
            let f = parse_filters(&query).unwrap();
            // The route joined the land rights unless the network was
            // Polygon. An item read joins none now.
            let old_land = f.network != Some(Network::Matic);
            // The legacy leg of a composite read is on the network of its
            // contract.
            let scoped = legacy_scope(&mut conn, &served, f.clone(), Utc::now())
                .await
                .unwrap();
            let statements = |first: i64| {
                let (new, binds) = book_rows_sql(&served, &scoped, first, false, 0).unwrap();
                let (old, old_binds) = old_rows_sql(&served, &query, first, old_land);
                (old, old_binds, new, binds)
            };
            let (old, old_binds, new, binds) = statements(first);
            let (old_plan, old_buffers, old_indexes) = explain(&mut conn, &old, &old_binds).await;
            let (new_plan, new_buffers, new_indexes) = explain(&mut conn, &new, &binds).await;
            let tenths = (old_buffers * 10 + new_buffers / 2) / new_buffers.max(1);
            println!(
                "{case}: old {old_buffers} buffers {old_indexes:?}, new {new_buffers} buffers {new_indexes:?}, ratio {}.{}",
                tenths / 10,
                tenths % 10
            );
            // The token ID order keeps its column: the item's range holds it.
            let token_order = book_order_by(f.sort_by, true) == book_order_by(f.sort_by, false);
            if first < 1000 && !token_order {
                let plain = new.replace(
                    &book_order_by(f.sort_by, true),
                    &book_order_by(f.sort_by, false),
                );
                assert_ne!(plain, new, "{case}");
                let (_, buffers, indexes) = explain(&mut conn, &plain, &binds).await;
                println!("    with the plain sort keys: {buffers} buffers {indexes:?}");
            }
            if range {
                assert!(
                    seeks_item_range(&new_plan) && new_indexes == ["legacy_order_token_idx"],
                    "{case}: {}",
                    new_plan.join("\n")
                );
                // In token ID order the old statement walked the contract
                // and stopped at the page, which the first item fills at
                // once: there the new read is not a gain, and not a loss.
                assert!(
                    new_buffers < old_buffers || (token_order && new_buffers == old_buffers),
                    "{case}: old plan\n{}\nnew plan\n{}",
                    old_plan.join("\n"),
                    new_plan.join("\n")
                );
                assert!(
                    !(token_order && first == 1) || walks_in_token_order(&new_plan),
                    "{case}: {}",
                    new_plan.join("\n")
                );
            } else {
                // An Ethereum read finds its orders by the contract alone.
                assert!(
                    !new_indexes.iter().any(|index| index == "legacy_order_pkey"),
                    "{case}: {}",
                    new_plan.join("\n")
                );
            }
            let (old, old_binds, new, binds) = statements(ALL);
            let found = json_rows(&mut conn, &new, &binds).await;
            assert_eq!(found.len(), orders, "{case}");
            assert_eq!(
                found,
                json_rows(&mut conn, &old, &old_binds).await,
                "{case}"
            );
        }
        drop(conn);
        own.drop().await;
    }

    /// A read joins the land rights only when it can answer an open LAND or
    /// Estate order. An item read cannot.
    #[tokio::test]
    async fn an_item_read_joins_no_land_rights() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres@127.0.0.1:1/unused")
            .unwrap();
        let mut settings = super::super::Settings::for_tests();
        settings.market.indexes.chain_id_ethereum = ChainNet::Ethereum.chain_id();
        settings.market.indexes.chain_id_matic = ChainNet::Matic.chain_id();
        let state = MarketplaceState::new(pool, crate::http::Outbound::for_tests(), settings);
        let land = served(&state).land;
        assert!(!land.is_empty());
        for (query, joins) in [
            (vec![], true),
            (vec![("contractAddress", land.as_str())], true),
            (vec![("network", "ETHEREUM")], true),
            (vec![("network", "MATIC")], false),
            (vec![("status", "sold")], false),
            (vec![("itemId", "0xc-1")], false),
            (vec![("network", "ETHEREUM"), ("itemId", "0xc-1")], false),
            (
                vec![("contractAddress", land.as_str()), ("itemId", "1")],
                false,
            ),
        ] {
            let f = parse_filters(&pairs(&query)).unwrap();
            assert_eq!(reads_land(&state, &f), joins, "{query:?}");
        }
    }

    /// The served-contracts filter names the registries of the chain the
    /// node serves on Ethereum, never mainnet's by default: on the
    /// Sepolia/Amoy pair, Sepolia's LAND, Estate and names registrar. Its
    /// collections are those the nft index walks there, verified on a
    /// testnet, and its rows carry the served chains.
    #[tokio::test]
    async fn the_served_registries_follow_the_served_ethereum_chain() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://postgres@127.0.0.1:1/unused")
            .unwrap();
        let state = |chain: i64| {
            let mut settings = super::super::Settings::for_tests();
            settings.market.indexes.chain_id_ethereum = chain;
            settings.market.indexes.chain_id_matic = if chain == ChainNet::Ethereum.chain_id() {
                ChainNet::Matic.chain_id()
            } else {
                ChainNet::Matic.testnet_chain_id()
            };
            MarketplaceState::new(pool.clone(), crate::http::Outbound::for_tests(), settings)
        };
        let deployments = |chain| {
            super::super::nft_index::deployments::Deployments::for_chain(ChainNet::Ethereum, chain)
                .unwrap()
        };
        for chain in [
            ChainNet::Ethereum.chain_id(),
            ChainNet::Ethereum.testnet_chain_id(),
        ] {
            let land = deployments(chain).land.unwrap();
            let served = served(&state(chain));
            assert_eq!(
                (
                    served.land.as_str(),
                    served.estate.as_str(),
                    served.names.as_str()
                ),
                (
                    land.land_registry.to_lowercase().as_str(),
                    land.estate_registry.to_lowercase().as_str(),
                    deployments(chain)
                        .registrar()
                        .unwrap()
                        .to_lowercase()
                        .as_str(),
                ),
                "{chain}"
            );
        }
        assert_ne!(
            served(&state(ChainNet::Ethereum.testnet_chain_id())).land,
            served(&state(ChainNet::Ethereum.chain_id())).land
        );
        let testnet = served(&state(ChainNet::Ethereum.testnet_chain_id()));
        assert_eq!(
            testnet.catalogue_sql(),
            "((c.network = 'ethereum' AND c.chain_id = 11155111 AND c.testnet_verified) \
             OR (c.network = 'matic' AND c.chain_id = 80002 AND c.testnet_verified))"
        );
        assert_eq!(
            (
                testnet.chain_id(Network::Ethereum),
                testnet.chain_id(Network::Matic)
            ),
            (ChainId::EthereumSepolia, ChainId::MaticAmoy)
        );
        let mainnet = served(&state(ChainNet::Ethereum.chain_id()));
        assert_eq!(
            (
                mainnet.chain_id(Network::Ethereum),
                mainnet.chain_id(Network::Matic)
            ),
            (ChainId::EthereumMainnet, ChainId::MaticMainnet)
        );
    }

    #[test]
    fn a_graph_order_keeps_the_wire_shape() {
        let o = json!({ "id": "0x1-1", "marketplaceAddress": "0xm", "nftAddress": "0xc", "tokenId": "5", "owner": "0xo", "buyer": null, "price": "10", "status": "open", "expiresAt": "1800000000000", "createdAt": "1700000000", "updatedAt": "1700000001", "nft": { "issuedId": "3" } });
        let order = order_from_graph(&o, Network::Matic);
        assert_eq!(
            serde_json::to_value(&order).unwrap(),
            json!({
                "id": "0x1-1", "marketplaceAddress": "0xm", "contractAddress": "0xc", "tokenId": "5", "owner": "0xo", "buyer": null, "price": "10", "status": "open",
                "expiresAt": 1_800_000_000_000i64, "createdAt": 1_700_000_000_000i64, "updatedAt": 1_700_000_001_000i64, "network": "MATIC", "chainId": 137, "issuedId": "3", "tradeId": ""
            })
        );
        let mut rows = vec![
            keyed(order.clone(), "5".into()),
            keyed(
                Order {
                    id: "b".into(),
                    price: "9".into(),
                    created_at: 1,
                    ..order.clone()
                },
                "12".into(),
            ),
        ];
        sort_merged(&mut rows, Some(OrderSortBy::Cheapest));
        assert_eq!(rows[0].order.id, "b");
        sort_merged(&mut rows, Some(OrderSortBy::IssuedIdDesc));
        assert_eq!(rows[0].sort_token_id, "12", "numeric, not lexicographic");
        sort_merged(&mut rows, None);
        assert_eq!(rows[0].order.id, "0x1-1", "newest first");
    }
}
