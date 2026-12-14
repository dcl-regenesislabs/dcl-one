//! The readers over the `nft` index (`nft_index`) and the LAND index
//! (`land_authz`): the `/v1/nfts` shapes the subgraph reader cannot serve
//! (`search`, a page past its window), the nft leg of `/v1/prices` (LAND,
//! estates and names on sale, and `assetType=nft`), `/v1/stats/estate/size`
//! and the asset descriptions of the trade notifications.
//!
//! One candidate row per nft from up to four sources, by the old routing:
//! collections (`shop.nft` joined to the mirrored item: a v2 token by
//! `(network, contract, token >> 216)`, a v1 token by its collection URN and
//! the Issue log's wearable id), names (`shop.nft` rows of the
//! DCLRegistrar), and parcels and estates (`land_authz.token_right`, their
//! names from `shop.land_data`, estate sizes from
//! `land_authz.estate_land`, and, when a filter asks, the distance to a plaza
//! and road adjacency from `shop.land_proximity`, the squid's static
//! LAND map). The order legs are the legacy Marketplace
//! order (`shop.nft_order`: open, unexpired at the bound `now`, its
//! seller still the owner) and the open v3 listing (`unified_trades`, the
//! trade-events verdict applied), a row in both belonging to the legacy one,
//! as the old query did. An index a route needs that is not published
//! answers the unavailable envelope naming it: the nft index under
//! `owned_items::Rule::Fresh` (and, for the collections, the items
//! mirror's first complete pass), checked again on the read's own
//! snapshot.

use std::collections::HashMap;

use axum::response::{IntoResponse, Response};
use chrono::Utc;
use sqlx::{PgConnection, PgPool, Row};

use super::catalog::{
    ACCESSORY_CATEGORIES, Builder, HEAD_CATEGORIES, escape_like, unified_trades_cte,
};
use super::chain_walk::ChainNet;
use super::nft_index::Catalogue;
#[cfg(test)]
use super::nft_index::DCL_REGISTRAR;
use super::nfts::{
    EmoteData, EnsData, EstateData, EstateParcel, Nft, NftData, NftFilters, NftResult, NftSortBy,
    ParcelData, ParcelEstate, WearableData,
};
use super::orders::Order;
use super::owned_items::{self, Rule};
use super::readers::index_read_error;
use super::wire::{ApiError, Histogram, Network, NftCategory, consolidate, fix_urn};
use super::{MarketplaceState, Source, unavailable};
use crate::land_authz::indexer::ReadySnapshot;
use crate::land_authz::{LandNetwork, land_network_of_registry};

/// The deepest window the index serves (`first + skip`); the total is an
/// exact count up to this bound and the bound past it.
pub const MAX_WINDOW: i64 = 100_000;

/// A LAND row's image as the map service's PNG under `LAND_IMAGE_BASE_URL`
/// (`MarketplaceSettings::land_image_base_url`): the land source emits the
/// `/v1/...` path, the reader puts this node's configured base in front.
pub fn land_image_url(land_image_base: &str, category: &str, image: String) -> String {
    match category {
        "parcel" | "estate" if image.starts_with('/') => {
            format!("{}{image}", land_image_base.trim_end_matches('/'))
        }
        _ => image,
    }
}

/// Which sources a filter set reads, by the old routing: parcels, estates
/// and names for the land shapes, the collections otherwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sources {
    pub collections: bool,
    pub names: bool,
    pub land: bool,
}

pub fn sources_for(f: &NftFilters) -> Sources {
    match f.category {
        Some(NftCategory::Parcel) | Some(NftCategory::Estate) => Sources {
            land: true,
            ..Default::default()
        },
        Some(NftCategory::Ens) => Sources {
            names: true,
            ..Default::default()
        },
        Some(NftCategory::Wearable) | Some(NftCategory::Emote) => Sources {
            collections: true,
            ..Default::default()
        },
        None if f.is_land
            || f.min_estate_size.is_some()
            || f.max_estate_size.is_some()
            || reads_geography(f) =>
        {
            Sources {
                land: true,
                ..Default::default()
            }
        }
        None => Sources {
            collections: true,
            ..Default::default()
        },
    }
}

/// Required sources for a walker page that can return a parcel or estate.
pub(super) fn land_page_sources(f: &NftFilters, land: LandNetwork) -> Option<Sources> {
    let sources = sources_for(f);
    if sources.land {
        return Some(sources);
    }
    if f.category.is_some()
        || matches!(f.network, Some(Network::Matic))
        || super::nfts::filters_collections_only(f)
    {
        return None;
    }
    if super::nfts::merges_land(f) {
        return Some(Sources {
            land: true,
            names: true,
            collections: true,
        });
    }
    let mut contracts = Sources::default();
    for address in &f.contract_addresses {
        if address.eq_ignore_ascii_case(land.land_registry)
            || address.eq_ignore_ascii_case(land.estate_registry)
        {
            contracts.land = true;
        } else if address.eq_ignore_ascii_case(Catalogue::from_land(land).registrar()) {
            contracts.names = true;
        } else {
            contracts.collections = true;
        }
    }
    contracts.land.then_some(contracts)
}

/// The networks a page of `sources` can return for `f`: the collections'
/// networks, and Ethereum for names and LAND.
fn page_networks(f: &NftFilters, sources: Sources) -> Vec<ChainNet> {
    let mut nets = if sources.collections {
        collection_networks(f)
    } else {
        Vec::new()
    };
    if (sources.names || sources.land) && !nets.contains(&ChainNet::Ethereum) {
        nets.push(ChainNet::Ethereum);
    }
    nets
}

/// A NAME page on a walker: read from the index, or the envelope of the
/// index source that kept it from being read.
pub(super) enum NamesPage {
    Served(Vec<NftResult>, i64, ReadConn),
    /// The names index or the Ethereum latest sales are confirmed not ready:
    /// the envelope naming that source. The caller reads the marketplace
    /// graph instead where one is configured, and answers this otherwise.
    NotAdmitted(Response),
}

/// A page that reads only names, on a walker, at the request clock `now`:
/// the index's page when the Ethereum latest sales are admitted on the
/// snapshot that supplies its rows ([`NamesPage::Served`]);
/// [`NamesPage::NotAdmitted`] when the names index or those latest sales are
/// confirmed not ready there; the read's error when a check cannot run. An
/// admitted page is held to the index path's rules: the `first + skip`
/// window, and the trades mirror's readiness on the same snapshot when it
/// filters or sorts on orders. The snapshot carries the reads' statement
/// timeout.
pub(super) async fn names_page_if_admitted(
    state: &MarketplaceState,
    f: &NftFilters,
    first: i64,
    skip: i64,
    now: chrono::DateTime<Utc>,
) -> Result<NamesPage, Response> {
    if first.saturating_add(skip) > MAX_WINDOW {
        return Err(
            ApiError::bad_request(format!("first + skip may not exceed {MAX_WINDOW}"))
                .into_response(),
        );
    }
    let sources = Sources {
        names: true,
        ..Default::default()
    };
    let mut conn = match open_read_conn(state, f, sources).await {
        Ok(conn) => conn,
        Err(ReadConnError::NftUnavailable(source, m)) => {
            return Ok(NamesPage::NotAdmitted(unavailable(source, &m)));
        }
        Err(ReadConnError::LandUnavailable) => {
            return Ok(NamesPage::NotAdmitted(land_unavailable()));
        }
        Err(ReadConnError::Pool(e)) => return Err(index_read_error(e)),
    };
    let admitted = admitted_last_sales(&mut conn, &[ChainNet::Ethereum], now).await?;
    if !admitted.contains(&ChainNet::Ethereum) {
        return Ok(NamesPage::NotAdmitted(unavailable(
            Source::SalesIndex,
            "NAME pages read their latest sales from the ethereum sales index, which is not published (catching up, stale, or MARKETPLACE_SALES_INDEX_ENABLED off)",
        )));
    }
    if needs_orders(f) {
        require_listing_sources(state, &mut conn, f, sources, now).await?;
    }
    let (data, total) = list_page_at(
        state,
        f,
        first,
        skip,
        sources,
        &mut conn,
        now,
        LastSale::of(&admitted),
    )
    .await?;
    Ok(NamesPage::Served(data, total, conn))
}

/// The networks the collection source reads for `f`.
fn collection_networks(f: &NftFilters) -> Vec<ChainNet> {
    match f.network {
        Some(Network::Ethereum) => vec![ChainNet::Ethereum],
        Some(Network::Matic) => vec![ChainNet::Matic],
        None => vec![ChainNet::Ethereum, ChainNet::Matic],
    }
}

/// The land_authz index is the LAND/estate source: published, recent, and
/// indexed from `net`'s registries. A yes/no for the gates only: a read of
/// the index runs on [`land_snapshot`].
pub async fn land_ready(pool: &PgPool, net: LandNetwork) -> bool {
    crate::land_authz::indexer::ready_cursor(
        pool,
        net.network,
        net.land_registry,
        net.estate_registry,
    )
    .await
    .is_some()
}

/// [`land_ready`] as the snapshot the LAND/estate reads run on: the check
/// and every read see one state
/// ([`crate::land_authz::indexer::ReadySnapshot`]), so a rebind of the
/// cursor between them cannot join `net`'s rights to another registry's
/// estate links. A database error reads as not ready.
pub async fn land_snapshot(pool: &PgPool, net: LandNetwork) -> Option<ReadySnapshot> {
    match crate::land_authz::indexer::ready_snapshot(
        pool,
        net.network,
        net.land_registry,
        net.estate_registry,
    )
    .await
    {
        Ok(snapshot) => snapshot,
        Err(e) => {
            // A cut still answers the unpublished index's 503; it is counted.
            crate::db::read_scope::observe(&e);
            tracing::warn!(error = %e, "cannot open the land-authz index snapshot");
            None
        }
    }
}

pub(crate) fn land_unavailable() -> Response {
    unavailable(
        Source::LandAuthzIndex,
        "LAND and estate ownership reads the land-authz index, which is not published yet",
    )
}

/// Where a read of [`Sources`] runs: on the land snapshot when it reads
/// LAND ([`land_snapshot`]), else on a read-only snapshot of its own; the
/// nft index is checked again on either.
pub(super) enum ReadConn {
    Land(ReadySnapshot),
    Pool(sqlx::Transaction<'static, sqlx::Postgres>),
}

impl std::ops::Deref for ReadConn {
    type Target = PgConnection;
    fn deref(&self) -> &PgConnection {
        match self {
            Self::Land(snapshot) => &snapshot.tx,
            Self::Pool(conn) => conn,
        }
    }
}

impl std::ops::DerefMut for ReadConn {
    fn deref_mut(&mut self) -> &mut PgConnection {
        match self {
            Self::Land(snapshot) => &mut snapshot.tx,
            Self::Pool(conn) => conn,
        }
    }
}

/// How long one statement of a `/v1/nfts`, prices or estate-size read may
/// run before Postgres cancels it (the pool's own bound is 60 s per
/// statement), answering [`index_read_error`]'s 503 past it. Each statement has its
/// own bound. A walking node holds the connection across publication checks,
/// the owner's count, page, capped total, estate members, rental reads and
/// order enrichment. Above the slowest
/// statements measured on the seeded index (DATABASE.md): 7 to 8 s for a
/// 32,000-token owner's capped total naming no category, 8.1 s for the
/// deepest page sorted by price naming no category.
pub const READ_STATEMENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Bounds the rest of the transaction's statements at [`READ_STATEMENT_TIMEOUT`],
/// or at the time a read request has left when that is shorter
/// ([`crate::db::read_scope::statement_bound`]), so the transaction-local
/// bound never lengthens the request's.
pub(super) async fn set_read_timeout(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    let bound = crate::db::read_scope::statement_bound().min(READ_STATEMENT_TIMEOUT);
    sqlx::query("SELECT set_config('statement_timeout', $1, true)")
        .bind(format!("{}ms", bound.as_millis()))
        .execute(conn)
        .await?;
    Ok(())
}

/// Past this many tokens, an owner's page sorted by price or listing time
/// is read in two parts like a page without an owner: one part looks up
/// the listing of every token the owner holds (7 to 8 s for 32,000 tokens),
/// two parts start from the listed tokens (0.6 s for the same owner, 240
/// ms for any owner), so the two meet at about a thousand tokens.
pub const LARGE_OWNER_TOKENS: i64 = 1_000;

/// Whether Postgres cancelled the statement ([`READ_STATEMENT_TIMEOUT`], or
/// the read request's bound): a pure predicate. The points that answer for a
/// cut call [`crate::db::read_scope::observe`], which also counts it.
pub(super) fn cancelled(e: &sqlx::Error) -> bool {
    crate::db::read_scope::is_cancelled(e)
}

/// The 503 of a read whose statement ran past [`READ_STATEMENT_TIMEOUT`].
pub(crate) fn timed_out() -> Response {
    super::service_unavailable(&format!(
        "the read ran past its {} s statement bound: narrow the filters or the page window",
        READ_STATEMENT_TIMEOUT.as_secs()
    ))
}

/// Whether `owner` holds more than [`LARGE_OWNER_TOKENS`] tokens in the nft
/// index (counted up to one past the bound).
async fn holds_many(conn: &mut PgConnection, owner: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) > $2 FROM (SELECT 1 FROM shop.nft WHERE owner = $1 LIMIT $2 + 1) t",
    )
    .bind(owner.to_lowercase())
    .bind(LARGE_OWNER_TOKENS)
    .fetch_one(conn)
    .await
}

/// Why no connection was opened for a read of [`Sources`].
enum ReadConnError {
    /// It reads LAND, and the land-authz index is not ready.
    LandUnavailable,
    /// The nft index (or the items mirror) stopped meeting its rule.
    NftUnavailable(Source, String),
    Pool(std::sync::Arc<sqlx::Error>),
}

/// The connection a read of `sources` for `f` runs on: the snapshot of the
/// index of the state's LAND network (`ETH_NETWORK`'s registries) when it
/// reads LAND (unavailable on a network without LAND), else a read-only
/// snapshot; on either the nft index is checked again ([`check_nft`]).
async fn open_read_conn(
    state: &MarketplaceState,
    f: &NftFilters,
    sources: Sources,
) -> Result<ReadConn, ReadConnError> {
    let (pool, land) = (&state.pool, state.land_network());
    let mut conn = if sources.land {
        let Some(net) = land else {
            return Err(ReadConnError::LandUnavailable);
        };
        land_snapshot(pool, net)
            .await
            .map(ReadConn::Land)
            .ok_or(ReadConnError::LandUnavailable)?
    } else {
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| ReadConnError::Pool(e.into()))?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(|e| ReadConnError::Pool(e.into()))?;
        ReadConn::Pool(tx)
    };
    // Transaction-local: the bound ends with the read.
    set_read_timeout(&mut conn)
        .await
        .map_err(|e| ReadConnError::Pool(e.into()))?;
    check_nft(
        &mut conn,
        land.map(Catalogue::from_land).unwrap_or(Catalogue::Mainnet),
        f,
        sources,
        state,
    )
    .await
    .map_err(|e| match e {
        owned_items::ReadError::NotReady(source, m) => ReadConnError::NftUnavailable(source, m),
        owned_items::ReadError::Db(e) => ReadConnError::Pool(e),
    })?;
    Ok(conn)
}

/// [`open_read_conn`] for a route: an index that is not ready answers its
/// unavailable envelope.
async fn read_conn(
    state: &MarketplaceState,
    f: &NftFilters,
    sources: Sources,
) -> Result<ReadConn, Response> {
    open_read_conn(state, f, sources)
        .await
        .map_err(|e| match e {
            ReadConnError::LandUnavailable => land_unavailable(),
            ReadConnError::NftUnavailable(source, m) => unavailable(source, &m),
            ReadConnError::Pool(e) => index_read_error(e),
        })
}

/// The networks whose nft index a read of `sources` for `f` needs: the
/// collections' (the items mirror too), and Ethereum for names and LAND
/// (the names, the LAND data and the legacy orders).
fn nft_networks(f: &NftFilters, sources: Sources) -> (Vec<ChainNet>, Vec<ChainNet>) {
    let collections = if sources.collections {
        collection_networks(f)
    } else {
        Vec::new()
    };
    let others = if (sources.names || sources.land) && !collections.contains(&ChainNet::Ethereum) {
        vec![ChainNet::Ethereum]
    } else {
        Vec::new()
    };
    (collections, others)
}

/// The nft index rule of a read of `sources` for `f`, on `conn`.
async fn check_nft(
    conn: &mut PgConnection,
    catalogue: Catalogue,
    f: &NftFilters,
    sources: Sources,
    state: &MarketplaceState,
) -> Result<(), owned_items::ReadError> {
    let (collections, others) = nft_networks(f, sources);
    let now = Utc::now();
    owned_items::check(
        conn,
        catalogue,
        &collections,
        Rule::Fresh,
        owned_items::Naming::Items(state),
        now,
    )
    .await?;
    owned_items::check(
        conn,
        catalogue,
        &others,
        Rule::Fresh,
        owned_items::Naming::Ownership,
        now,
    )
    .await
}

/// The LAND publication was withdrawn before the NFT histogram snapshot.
/// The route uses the same envelope as `/v1/nfts`.
pub(crate) const NFT_PRICES_LAND_UNAVAILABLE: &str =
    "the nft prices read LAND, and the land-authz index is not published";

/// [`nft_prices`]'s error for a statement [`READ_STATEMENT_TIMEOUT`]
/// cancelled; the route answers [`timed_out`]'s 503 for it.
pub(crate) const NFT_PRICES_TIMED_OUT: &str = "the nft prices read ran past its statement bound";

/// The prefix of [`nft_prices`]'s error for the nft index, the items mirror
/// or the collections index that stopped meeting its rule after
/// [`require_prices_sources`]:
/// then the source's name, `": "` and the envelope's message, which the
/// route reads back ([`nft_prices_not_ready`]) into the envelope `/v1/nfts`
/// answers in the same state.
const NFT_PRICES_NOT_READY: &str = "the nft prices source stopped being ready: ";

fn nft_prices_not_ready_error(source: Source, message: &str) -> String {
    format!("{NFT_PRICES_NOT_READY}{}: {message}", source.name())
}

/// The source and message an [`nft_prices`] error names when a source
/// stopped being ready after the gate.
pub(crate) fn nft_prices_not_ready(e: &str) -> Option<(Source, &str)> {
    let rest = e.strip_prefix(NFT_PRICES_NOT_READY)?;
    [
        Source::NftIndex,
        Source::ItemsMirror,
        Source::CollectionsIndex,
    ]
    .into_iter()
    .find_map(|source| {
        rest.strip_prefix(source.name())
            .and_then(|m| m.strip_prefix(": "))
            .map(|m| (source, m))
    })
}

/// `Err(envelope)` unless every index `sources` needs for `f` is published;
/// LAND reads the index of the state's LAND network (`ETH_NETWORK`'s
/// registries).
pub async fn require_ready(
    state: &MarketplaceState,
    f: &NftFilters,
    sources: Sources,
) -> Result<(), Response> {
    let (pool, land) = (&state.pool, state.land_network());
    let checked = async {
        let mut conn = pool.acquire().await?;
        check_nft(
            &mut conn,
            land.map(Catalogue::from_land).unwrap_or(Catalogue::Mainnet),
            f,
            sources,
            state,
        )
        .await
    };
    // A database error reads as not ready: the envelope, never a guess.
    checked.await.map_err(|e| match e {
        owned_items::ReadError::NotReady(source, m) => unavailable(source, &m),
        owned_items::ReadError::Db(e) => {
            if crate::db::read_scope::observe(&e) {
                timed_out()
            } else {
                tracing::warn!(error = %e, "cannot read shop.chain_cursor; treating the nft index as not ready");
                owned_items::not_ready("the nft index state cannot be read")
            }
        }
    })?;
    let land_ready = match land {
        Some(net) => land_ready(pool, net).await,
        None => false,
    };
    if sources.land && !land_ready {
        return Err(land_unavailable());
    }
    Ok(())
}

/// The networks whose latest sales (`shop.nft_last_sale`) a read folds into
/// `sold_at`: those `sale_fold::last_sale_networks` admits on its snapshot.
/// Elsewhere `sold_at` is the latest legacy `OrderSuccessful` alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LastSale {
    pub ethereum: bool,
    pub matic: bool,
}

impl LastSale {
    pub fn of(nets: &[ChainNet]) -> Self {
        Self {
            ethereum: nets.contains(&ChainNet::Ethereum),
            matic: nets.contains(&ChainNet::Matic),
        }
    }

    fn on(self, net: ChainNet) -> bool {
        match net {
            ChainNet::Ethereum => self.ethereum,
            ChainNet::Matic => self.matic,
        }
    }
}

/// `sold_at` from `legacy` and, when `on`, the token's latest sale joined
/// as `ls` by [`last_sale_join`].
fn sold_at(legacy: &str, on: bool) -> String {
    if on {
        format!("greatest({legacy}, ls.sold_at) AS sold_at")
    } else {
        format!("{legacy} AS sold_at")
    }
}

/// The token's latest sale as `ls`, keyed by `(network, contract, token)`
/// expressions, when `on`.
fn last_sale_join(on: bool, network: &str, contract: &str, token: &str) -> String {
    if on {
        format!(
            "LEFT JOIN shop.nft_last_sale ls ON ls.network = {network} AND ls.contract_address = {contract} \
             AND ls.token_id = {token}"
        )
    } else {
        String::new()
    }
}

/// How many index rows each sold part of a walk reads on each network of a
/// collection or NAME source, newest first ([`walked_page`]). The default
/// has no limit: each part reads its network's rows until it fills its
/// window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoldBudget(Option<i64>);

impl SoldBudget {
    /// A budget of `rows` index rows per part and network (one at least).
    fn rows(rows: i64) -> Self {
        Self(Some(rows.max(1)))
    }
}

/// The index rows a sold part reads, newest first, as `s`, with its
/// `columns`: `nft_last_sale_recent_idx` for the latest sales,
/// `nft_sold_order_idx` for the legacy orders. Ties follow the index, by
/// contract and token.
fn newest_sold(sale: bool, network: &str, columns: &str) -> String {
    let (table, held) = if sale {
        ("shop.nft_last_sale", "")
    } else {
        (
            "shop.nft",
            " AND s.sold_at IS NOT NULL AND s.owner IS NOT NULL",
        )
    };
    format!(
        "SELECT {columns} FROM {table} s WHERE s.network = '{network}'{held} \
         ORDER BY s.sold_at DESC, s.contract_address, s.token_id"
    )
}

/// The rows of a source that one part of the recently sold lane reads
/// ([`walks_sold`]). Each part orders its rows by its own time, the
/// source's `sold_key` column: a token's `sold_at` is the later of its
/// latest sale and its legacy order. So the top rows by `sold_at` are among
/// the top rows of the `Sale` part and of the `Legacy` part, compared on
/// the same filters and tie-broken by contract and token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SoldPart {
    /// Every row of the source; `sold_key` is NULL.
    Whole,
    /// The rows with a latest sale (`shop.nft_last_sale`), keyed by its time.
    /// Read only where the latest sales are admitted. Only those among the
    /// budget's newest index rows, where it has one ([`SoldBudget`]).
    Sale(SoldBudget),
    /// The rows with a legacy `OrderSuccessful`, keyed by its time; only
    /// those among the budget's newest index rows.
    Legacy(SoldBudget),
    /// The rows with neither, whose `sold_at` is NULL. The sort puts them
    /// last, by contract and token.
    Unsold,
}

impl SoldPart {
    /// Whether the part has rows on a network whose latest sales are `on`.
    fn reads(self, on: bool) -> bool {
        !matches!(self, Self::Sale(_)) || on
    }

    /// For a `shop.nft` source `n`: the FROM that starts its joins, its
    /// `sold_key`, and the condition the part adds to its WHERE. `on` says
    /// whether the source joins the latest sales as `ls` ([`last_sale_join`]).
    /// The `Sale` part reads `ls` first and joins it to its token, so that
    /// `nft_last_sale_recent_idx` gives its rows newest first. A part with a
    /// budget reads that many index rows before any filter: rows past them
    /// are never inspected, however many share a time.
    fn nft(self, on: bool, network: &str) -> (String, &'static str, String) {
        let read = |table: &str, sale: bool| match self.budget() {
            Some(rows) => format!("({} LIMIT {rows})", newest_sold(sale, network, "s.*")),
            None => table.to_string(),
        };
        match self {
            Self::Whole => ("shop.nft n".to_string(), "NULL::bigint", String::new()),
            // Each sale looks its token up on its own (`OFFSET 0` keeps the
            // lookup per row): the planner then counts one token per sale.
            // Joined on the key's three columns it multiplies their
            // selectivities, expects a few hundred tokens where there are a
            // network's sales, and past a shallow window sorts every sale.
            Self::Sale(_) => (
                format!(
                    "{} ls CROSS JOIN LATERAL (SELECT * FROM shop.nft t WHERE t.network = ls.network \
                     AND t.contract_address = ls.contract_address AND t.token_id = ls.token_id OFFSET 0) n",
                    read("shop.nft_last_sale", true)
                ),
                "ls.sold_at",
                format!(" AND ls.network = '{network}'"),
            ),
            Self::Legacy(_) => (
                format!("{} n", read("shop.nft", false)),
                "n.sold_at",
                " AND n.sold_at IS NOT NULL".to_string(),
            ),
            Self::Unsold if on => (
                "shop.nft n".to_string(),
                "NULL::bigint",
                " AND n.sold_at IS NULL AND ls.network IS NULL".to_string(),
            ),
            Self::Unsold => (
                "shop.nft n".to_string(),
                "NULL::bigint",
                " AND n.sold_at IS NULL".to_string(),
            ),
        }
    }

    /// The part's budget of index rows, when it has one.
    fn budget(self) -> Option<i64> {
        match self {
            Self::Sale(budget) | Self::Legacy(budget) => budget.0,
            Self::Whole | Self::Unsold => None,
        }
    }

    /// For a part with a budget on `network`: a query that finds a row past
    /// the budget. With none, the part read every row of its index.
    fn past_budget(self, network: &str) -> Option<String> {
        let rows = self.budget()?;
        let sale = matches!(self, Self::Sale(_));
        Some(format!(
            "{} OFFSET {rows} LIMIT 1",
            newest_sold(sale, network, "1")
        ))
    }

    /// A source's key columns: the `Sale` part reads them from the sale, so
    /// that its ties follow `nft_last_sale_recent_idx` too.
    fn key_columns(self) -> &'static str {
        if matches!(self, Self::Sale(_)) {
            "ls.network, ls.contract_address, ls.token_id"
        } else {
            "n.network, n.contract_address, n.token_id"
        }
    }

    /// The latest sales' join of a source whose part does not read them
    /// first.
    fn last_sale_join(self, on: bool, network: &str, contract: &str, token: &str) -> String {
        if matches!(self, Self::Sale(_)) {
            String::new()
        } else {
            last_sale_join(on, network, contract, token)
        }
    }
}

/// The collection candidates of one network (a v2 token by its item id, a
/// v1 token by its collection URN and wearable id), the rows of `part`.
fn collection_source(
    net: ChainNet,
    catalogue: Catalogue,
    last_sale: LastSale,
    part: SoldPart,
) -> String {
    let on = last_sale.on(net);
    let (from, key, cond) = part.nft(on, net.db_name());
    let registrar = catalogue.registrar();
    let proof = if catalogue == Catalogue::Testnet {
        let chain = catalogue.chain_id(net);
        format!(
            "AND c.testnet_verified AND i.testnet_verified AND c.chain_id={chain} AND i.chain_id={chain}"
        )
    } else {
        String::new()
    };
    let item_join = match net {
        ChainNet::Matic => {
            "JOIN shop.items i ON i.network = n.network AND i.contract_address = n.contract_address AND i.item_id = n.item_id \
                            JOIN shop.collections c ON c.network = n.network AND c.contract_address = n.contract_address"
        }
        ChainNet::Ethereum => {
            "JOIN shop.collections c ON c.network = n.network AND c.contract_address = n.contract_address \
                               JOIN shop.items i ON i.urn = c.urn || ':' || n.wearable_id"
        }
    };
    format!(
        "SELECT {keys}, CASE WHEN i.item_type = 'emote_v1' THEN 'emote' ELSE 'wearable' END AS category, \
                n.owner, i.name, COALESCE(i.image, '') AS image, n.minted_at AS created_at, n.transferred_at AS updated_at, {sold}, {key} AS sold_key, \
                n.issued_id, i.item_id AS item_blockchain_id, i.urn, i.item_type, i.rarity, i.category AS item_category, i.body_shapes, \
                i.description, i.is_smart, i.emote_loop, i.emote_has_sound, i.emote_has_geometry, i.emote_outcome_type, i.creator, \
                c.name AS collection_name, NULL::int AS x, NULL::int AS y, NULL::text AS parcel_estate_id, NULL::text AS parcel_estate_name, NULL::int AS estate_size, \
                NULL::int AS distance_to_plaza, NULL::boolean AS adjacent_to_road \
         FROM {from} {item_join} {last} \
         WHERE n.network = '{net}' AND n.owner IS NOT NULL AND n.contract_address <> '{registrar}' {proof}{cond}",
        keys = part.key_columns(),
        net = net.db_name(),
        sold = sold_at("n.sold_at", on),
        last = part.last_sale_join(on, "n.network", "n.contract_address", "n.token_id"),
    )
}

/// The NAME candidates, the rows of `part`.
fn names_source(catalogue: Catalogue, last_sale: LastSale, part: SoldPart) -> String {
    let registrar = catalogue.registrar();
    let on = last_sale.on(ChainNet::Ethereum);
    let (from, key, cond) = part.nft(on, "ethereum");
    format!(
        "SELECT {keys}, 'ens' AS category, n.owner, n.ens_subdomain AS name, '' AS image, \
                n.minted_at AS created_at, n.transferred_at AS updated_at, {sold}, {key} AS sold_key, NULL::numeric AS issued_id, NULL::numeric AS item_blockchain_id, \
                NULL::text AS urn, NULL::text AS item_type, NULL::text AS rarity, NULL::text AS item_category, NULL::text[] AS body_shapes, \
                NULL::text AS description, NULL::boolean AS is_smart, NULL::boolean AS emote_loop, NULL::boolean AS emote_has_sound, \
                NULL::boolean AS emote_has_geometry, NULL::text AS emote_outcome_type, NULL::text AS creator, NULL::text AS collection_name, \
                NULL::int AS x, NULL::int AS y, NULL::text AS parcel_estate_id, NULL::text AS parcel_estate_name, NULL::int AS estate_size, \
                NULL::int AS distance_to_plaza, NULL::boolean AS adjacent_to_road \
         FROM {from} {last} WHERE n.network = 'ethereum' AND n.contract_address = '{registrar}' AND n.owner IS NOT NULL{cond}",
        keys = part.key_columns(),
        sold = sold_at("n.sold_at", on),
        last = part.last_sale_join(on, "n.network", "n.contract_address", "n.token_id"),
    )
}

/// Whether the filters read the LAND geography (`land_proximity`).
fn reads_geography(f: &NftFilters) -> bool {
    f.adjacent_to_road || f.min_distance_to_plaza.is_some() || f.max_distance_to_plaza.is_some()
}

const LAND_MINT_JOIN: &str = "LEFT JOIN LATERAL (
    SELECT e.block_time FROM land_authz.authz_event e
    WHERE e.token_address = tr.token_address AND e.token_id = tr.token_id AND e.kind = 'transfer'
    ORDER BY e.block_number, e.log_index LIMIT 1
) minted ON true";

/// Which `land_authz.token_right` rows a LAND source reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LandRights<'a> {
    /// Every owned right.
    All,
    /// One registry's already selected Account page keys.
    Account { estate: bool },
    /// The first `window` (a bound parameter) by first `Transfer` time,
    /// ranked over every owned right before the details attach.
    Newest(&'a str),
    /// The keys of the named CTE, ranked from the maintained rank columns
    /// ([`build_ranked_land_page`]).
    Keys(&'a str),
    /// The keys of the named CTE in name order ([`build_ranked_land_page`]):
    /// one primary-key probe of the right per key, and the estate size the
    /// folds keep, which the rank's gate holds equal to the member count.
    NameKeys(&'a str),
    /// The keys of [`LAND_LISTING_KEYS`], paged from the stored offers
    /// ([`build_land_listing_page`]), with the geography stored with them.
    Listed,
}

/// Parcels and estates from land_authz: ownership from the latest
/// Transfer, the mint time from the first, an estate's size from its
/// current members, a parcel's estate from its membership row; with
/// `geography`, the squid's distance to a plaza and road adjacency from
/// `land_proximity` (an estate: its parcels' least known distance, -1 when
/// none has one, and whether any touches a road), else NULL. The rows are
/// `net`'s registries; with `None` the source matches no row. With
/// `on_sale`, only the tokens of the `on_sale` CTE ([`on_sale_ctes_sql`]), named
/// on the registry's own rows so the per-token lookups below run for the
/// listed tokens instead of for every parcel.
///
/// The rows of `part`. The legacy time is the token's latest
/// `OrderSuccessful` in `shop.nft_event`. The `Legacy` part aggregates the
/// registries' orders (`nft_event_successful_order`) and sorts them, so its
/// cost follows LAND's order history rather than the window; the other parts
/// look the order up per token. The `Sale` part walks the registries' own
/// sales. Neither reads a budget: LAND's sales and orders are its own.
fn land_source(
    net: Option<LandNetwork>,
    geography: bool,
    on_sale: bool,
    last_sale: LastSale,
    part: SoldPart,
    rights: LandRights<'_>,
) -> String {
    let on = last_sale.on(ChainNet::Ethereum);
    let (land, estate) = net.map_or(("", ""), |n| (n.land_registry, n.estate_registry));
    let owned = format!("tr.token_address IN ('{land}', '{estate}') AND tr.owner IS NOT NULL");
    let account = matches!(rights, LandRights::Account { .. });
    let account_estates = matches!(rights, LandRights::Account { estate: true });
    let (membership, membership_join) = if account_estates {
        (
            "NULL::text AS parcel_estate_id, NULL::text AS parcel_estate_name",
            String::new(),
        )
    } else {
        ("el.estate_token_id::text AS parcel_estate_id, eld.name AS parcel_estate_name",
         format!("LEFT JOIN land_authz.estate_land el ON tr.token_address = '{land}' AND el.land_token_id = tr.token_id
                  LEFT JOIN shop.land_data eld ON eld.token_address = '{estate}' AND eld.token_id = el.estate_token_id"))
    };
    let estate_size = if account {
        // The Account route already returns exactly these membership rows.
        "NULL::integer".into()
    } else if matches!(rights, LandRights::NameKeys(_)) {
        "tr.estate_size".to_owned()
    } else {
        format!(
            "CASE WHEN tr.token_address = '{estate}' THEN (SELECT count(*)::int FROM land_authz.estate_land m WHERE m.estate_token_id = tr.token_id) END"
        )
    };
    let stored_geography = rights == LandRights::Listed && part == SoldPart::Whole;
    let (rights, mint_join, mint_time) = match rights {
        LandRights::Account { .. } => ("land_authz.token_right tr".to_owned(), "", "k.minted_at"),
        // Newest needs the first Transfer for ranking. Name, membership,
        // last transfer and sale details only need the winning token keys.
        // Only the whole source is ranked so: a walk's parts read their
        // own sales, orders and keys.
        LandRights::Newest(window) if part == SoldPart::Whole => (
            format!(
                "(SELECT tr.*, COALESCE(minted.block_time, 0) AS created_at
                  FROM land_authz.token_right tr {LAND_MINT_JOIN} WHERE {owned}
                  ORDER BY created_at DESC, tr.token_address, tr.token_id LIMIT {window}) tr"
            ),
            "",
            "tr.created_at",
        ),
        LandRights::NameKeys(keys) if part == SoldPart::Whole => (
            format!(
                "(SELECT tr.*, COALESCE(minted.block_time, 0) AS created_at
                  FROM {keys} k CROSS JOIN LATERAL (
                    SELECT r.* FROM land_authz.token_right r
                    WHERE (r.token_address, r.token_id) = (k.token_address, k.token_id) LIMIT 1
                  ) tr {LAND_MINT_JOIN}) tr"
            ),
            "",
            "tr.created_at",
        ),
        // Paged from the stored offers: their geography comes with the keys.
        LandRights::Listed if part == SoldPart::Whole => (
            format!(
                "(SELECT tr.*, k.distance_to_plaza AS listed_distance_to_plaza,
                         k.adjacent_to_road AS listed_adjacent_to_road, COALESCE(minted.block_time, 0) AS created_at
                  FROM land_authz.token_right tr
                  JOIN {LAND_LISTING_KEYS} k ON k.token_address = tr.token_address AND k.token_id = tr.token_id
                  {LAND_MINT_JOIN}) tr"
            ),
            "",
            "tr.created_at",
        ),
        // Already ranked and paged: the details attach to these keys only.
        LandRights::Keys(keys) if part == SoldPart::Whole => (
            format!(
                "(SELECT tr.*, COALESCE(minted.block_time, 0) AS created_at
                  FROM land_authz.token_right tr
                  JOIN {keys} k ON k.token_address = tr.token_address AND k.token_id = tr.token_id
                  {LAND_MINT_JOIN}) tr"
            ),
            "",
            "tr.created_at",
        ),
        _ => (
            "land_authz.token_right tr".to_owned(),
            LAND_MINT_JOIN,
            "COALESCE(minted.block_time, 0)",
        ),
    };
    let orders_of = "FROM shop.nft_event s WHERE s.network = 'ethereum' AND s.contract_address = tr.token_address \
                     AND s.token_id = tr.token_id AND s.kind = 'order_successful'";
    let legacy_of = format!("(SELECT max(s.block_time) {orders_of})");
    let legacy_of = if account {
        "k.legacy_sold_at"
    } else {
        legacy_of.as_str()
    };
    let (from, legacy, key, cond) = match part {
        SoldPart::Whole => (
            rights,
            legacy_of,
            "NULL::bigint",
            String::new(),
        ),
        SoldPart::Sale(_) => (
            "shop.nft_last_sale ls JOIN land_authz.token_right tr ON tr.token_address = ls.contract_address \
             AND tr.token_id = ls.token_id"
                .to_string(),
            legacy_of,
            "ls.sold_at",
            format!(" AND ls.network = 'ethereum' AND ls.contract_address IN ('{land}', '{estate}')"),
        ),
        SoldPart::Legacy(_) => (
            format!(
                "(SELECT s.contract_address, s.token_id, max(s.block_time) AS sold_at FROM shop.nft_event s \
                  WHERE s.network = 'ethereum' AND s.kind = 'order_successful' AND s.contract_address IN ('{land}', '{estate}') \
                  GROUP BY s.contract_address, s.token_id) lg \
                 JOIN land_authz.token_right tr ON tr.token_address = lg.contract_address AND tr.token_id = lg.token_id"
            ),
            "lg.sold_at",
            "lg.sold_at",
            String::new(),
        ),
        SoldPart::Unsold => (
            rights,
            legacy_of,
            "NULL::bigint",
            format!(
                " AND NOT EXISTS (SELECT 1 {orders_of}){}",
                if on { " AND ls.network IS NULL" } else { "" }
            ),
        ),
    };
    let listed = if on_sale {
        " AND (tr.token_address, tr.token_id) IN (SELECT s.contract_address, s.token_id FROM on_sale s WHERE s.network = 'ethereum')"
    } else {
        ""
    };
    let (geo_columns, geo_join) = if geography && stored_geography {
        (
            "tr.listed_distance_to_plaza AS distance_to_plaza, tr.listed_adjacent_to_road AS adjacent_to_road"
                .to_string(),
            String::new(),
        )
    } else if geography {
        (
            format!(
                "CASE WHEN tr.token_address = '{land}' THEN COALESCE(lp.distance_to_plaza, -1) \
                      ELSE COALESCE((SELECT min(p.distance_to_plaza) FROM land_authz.estate_land m \
                                     JOIN land_authz.token_right pt ON pt.token_address = '{land}' AND pt.token_id = m.land_token_id \
                                     JOIN shop.land_proximity p ON p.x = pt.x AND p.y = pt.y \
                                     WHERE m.estate_token_id = tr.token_id AND p.distance_to_plaza >= 0), -1) END::int AS distance_to_plaza, \
                 CASE WHEN tr.token_address = '{land}' THEN COALESCE(lp.adjacent_to_road, false) \
                      ELSE EXISTS (SELECT 1 FROM land_authz.estate_land m \
                                   JOIN land_authz.token_right pt ON pt.token_address = '{land}' AND pt.token_id = m.land_token_id \
                                   JOIN shop.land_proximity p ON p.x = pt.x AND p.y = pt.y \
                                   WHERE m.estate_token_id = tr.token_id AND p.adjacent_to_road) END AS adjacent_to_road",
            ),
            format!(
                "LEFT JOIN shop.land_proximity lp ON tr.token_address = '{land}' AND lp.x = tr.x AND lp.y = tr.y"
            ),
        )
    } else {
        (
            "NULL::int AS distance_to_plaza, NULL::boolean AS adjacent_to_road".to_string(),
            String::new(),
        )
    };
    format!(
        "SELECT 'ethereum'::text AS network, tr.token_address AS contract_address, tr.token_id, \
                CASE WHEN tr.token_address = '{land}' THEN 'parcel' ELSE 'estate' END AS category, tr.owner, ld.name, \
                CASE WHEN tr.token_address = '{land}' THEN '/v1/parcels/' || tr.x || '/' || tr.y || '/map.png' \
                     ELSE '/v1/estates/' || tr.token_id || '/map.png' END AS image, \
                {mint_time} AS created_at, COALESCE(touched.block_time, 0) AS updated_at, \
                {sold}, {key} AS sold_key, \
                NULL::numeric AS issued_id, NULL::numeric AS item_blockchain_id, NULL::text AS urn, NULL::text AS item_type, NULL::text AS rarity, \
                NULL::text AS item_category, NULL::text[] AS body_shapes, ld.description, NULL::boolean AS is_smart, NULL::boolean AS emote_loop, \
                NULL::boolean AS emote_has_sound, NULL::boolean AS emote_has_geometry, NULL::text AS emote_outcome_type, NULL::text AS creator, \
                NULL::text AS collection_name, tr.x, tr.y, {membership}, \
                {estate_size} AS estate_size, \
                {geo_columns} \
         FROM {from} {geo_join} \
         LEFT JOIN shop.land_data ld ON ld.token_address = tr.token_address AND ld.token_id = tr.token_id \
         {membership_join} \
         {mint_join} \
         LEFT JOIN LATERAL (SELECT e.block_time FROM land_authz.authz_event e WHERE e.block_number = tr.updated_block AND e.log_index = tr.updated_log) touched ON true \
         {last} \
         WHERE {owned}{listed}{cond}",
        sold = sold_at(legacy, on),
        last = part.last_sale_join(on, "'ethereum'", "tr.token_address", "tr.token_id"),
    )
}

/// Whether a filter reads the order legs. The capped total needs them only
/// then: the legs are left joins of at most one row, so they change no
/// count, and a sort does not either.
fn filters_on_orders(f: &NftFilters) -> bool {
    f.is_on_sale.is_some() || f.min_price.is_some() || f.max_price.is_some()
}

/// Whether the filter set reads the order legs (a filter or sort on them).
pub(super) fn needs_orders(f: &NftFilters) -> bool {
    filters_on_orders(f)
        || matches!(
            f.sort_by,
            Some(NftSortBy::RecentlyListed) | Some(NftSortBy::CheapestParcel)
        )
}

fn body_shapes(genders: &[String]) -> Option<Vec<String>> {
    if genders.is_empty() {
        return None;
    }
    let unisex = genders.iter().any(|g| g == "unisex");
    let mut out = Vec::new();
    if unisex || genders.iter().any(|g| g == "male") {
        out.push("BaseMale".to_string());
    }
    if unisex || genders.iter().any(|g| g == "female") {
        out.push("BaseFemale".to_string());
    }
    (!out.is_empty()).then_some(out)
}

/// Splits canonical `contract-token` ids into lowercased contract addresses
/// and canonical decimal uint256 token ids. Malformed or non-canonical ids
/// (which can never match `contract_address || '-' || token_id::text`) are
/// skipped so `::numeric` casts never fail.
fn parse_nft_ids(ids: &[String]) -> (Vec<String>, Vec<String>) {
    let mut contracts = Vec::new();
    let mut tokens = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if let Some((contract, token)) = id.rsplit_once('-')
            && !contract.is_empty()
            && !token.is_empty()
            && token.len() <= 78
            && token.bytes().all(|b| b.is_ascii_digit())
            && (token == "0" || !token.starts_with('0'))
        {
            let contract = contract.to_ascii_lowercase();
            let token = token.to_string();
            if seen.insert((contract.clone(), token.clone())) {
                contracts.push(contract);
                tokens.push(token);
            }
        }
    }
    (contracts, tokens)
}

/// The WHERE of the candidate set, over the `c` alias.
fn push_filters(b: &mut Builder, f: &NftFilters, wheres: &mut Vec<String>) {
    if let Some(o) = &f.owner {
        let p = b.bind_string(o.to_ascii_lowercase());
        if f.unclaimed_land.is_empty() {
            wheres.push(format!("c.owner = {p}"));
        } else {
            wheres.push(format!("(c.owner = {p} OR c.held_for_lessor)"));
        }
    }
    match f.category {
        // The item's type, a plain column the planner has statistics for:
        // the `category` CASE over it was estimated at a fraction of a
        // percent, and an owner's page drove from the items into every
        // copy of each (2.8 s for a 30,000-token owner on 3.5M tokens,
        // 92 ms with this predicate).
        Some(NftCategory::Wearable) => wheres.push("c.item_type <> 'emote_v1'".into()),
        Some(NftCategory::Emote) => wheres.push("c.item_type = 'emote_v1'".into()),
        Some(cat) => {
            let p = b.bind_string(cat.as_str().to_string());
            wheres.push(format!("c.category = {p}"));
        }
        None => {}
    }
    if f.is_land {
        wheres.push("c.category IN ('parcel', 'estate')".into());
    }
    if let Some(t) = &f.token_id {
        let p = b.bind_string(t.clone());
        wheres.push(format!("c.token_id = {p}::numeric"));
    }
    if !f.contract_addresses.is_empty() {
        let p = b.bind_strings(
            &f.contract_addresses
                .iter()
                .map(|c| c.to_ascii_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("c.contract_address = ANY({p})"));
    }
    if !f.ids.is_empty() {
        let (contracts, tokens) = parse_nft_ids(&f.ids);
        if contracts.is_empty() {
            wheres.push("FALSE".into());
        } else {
            let mut unique_contracts = contracts.clone();
            unique_contracts.sort_unstable();
            unique_contracts.dedup();
            let mut unique_tokens = tokens.clone();
            unique_tokens.sort_unstable();
            unique_tokens.dedup();
            if unique_contracts.len() == 1 || unique_tokens.len() == 1 {
                let uc = b.bind_strings(&unique_contracts);
                let ut = b.bind_strings(&unique_tokens);
                wheres.push(format!("c.contract_address = ANY({uc})"));
                wheres.push(format!("c.token_id = ANY({ut}::text[]::numeric[])"));
            } else {
                let c = b.bind_strings(&contracts);
                let t = b.bind_strings(&tokens);
                wheres.push(format!(
                    "(c.contract_address, c.token_id) IN (SELECT k.c, k.t::numeric FROM unnest({c}::text[], {t}::text[]) AS k(c, t))"
                ));
            }
        }
    }
    if let Some(i) = &f.item_id {
        let id = i
            .rsplit_once('-')
            .map(|(_, id)| id.to_string())
            .unwrap_or_else(|| i.clone());
        let p = b.bind_string(id);
        wheres.push(format!("c.item_blockchain_id = {p}::numeric"));
    }
    if !f.creator.is_empty() {
        let p = b.bind_strings(
            &f.creator
                .iter()
                .map(|c| c.to_ascii_lowercase())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!("c.creator = ANY({p})"));
    }
    if !f.item_rarities.is_empty() {
        let p = b.bind_strings(&f.item_rarities);
        wheres.push(format!("c.rarity = ANY({p})"));
    }
    if let Some(wc) = &f.wearable_category {
        let p = b.bind_string(wc.clone());
        wheres.push(format!(
            "(c.category = 'wearable' AND c.item_category = {p})"
        ));
    }
    if let Some(ec) = &f.emote_category {
        let p = b.bind_string(ec.clone());
        wheres.push(format!("(c.category = 'emote' AND c.item_category = {p})"));
    }
    if f.is_wearable_head {
        let p = b.bind_strings(
            &HEAD_CATEGORIES
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!(
            "(c.category = 'wearable' AND c.item_category = ANY({p}))"
        ));
    }
    if f.is_wearable_accessory {
        let p = b.bind_strings(
            &ACCESSORY_CATEGORIES
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        );
        wheres.push(format!(
            "(c.category = 'wearable' AND c.item_category = ANY({p}))"
        ));
    }
    if f.is_wearable_smart {
        wheres.push("c.item_type = 'smart_wearable_v1'".into());
    }
    if let Some(shapes) = body_shapes(&f.wearable_genders) {
        let p = b.bind_strings(&shapes);
        wheres.push(format!(
            "(c.category = 'wearable' AND c.body_shapes @> {p})"
        ));
    }
    if let Some(shapes) = body_shapes(&f.emote_genders) {
        let p = b.bind_strings(&shapes);
        wheres.push(format!("(c.category = 'emote' AND c.body_shapes @> {p})"));
    }
    if !f.emote_play_mode.is_empty() && f.emote_play_mode.len() != 2 {
        let looped = f.emote_play_mode.iter().any(|m| m == "loop");
        wheres.push(format!("c.emote_loop = {looped}"));
    }
    if f.emote_has_sound {
        wheres.push("c.emote_has_sound".into());
    }
    if f.emote_has_geometry {
        wheres.push("c.emote_has_geometry".into());
    }
    if f.emote_outcome_type.is_some() {
        // A collections filter: the names and LAND rows of a read that
        // names no category (`item_type` NULL) are not narrowed by it.
        wheres.push("(c.item_type IS NULL OR c.emote_outcome_type IS NOT NULL)".into());
    }
    if f.include_social_emotes == Some(false) {
        wheres.push("c.emote_outcome_type IS NULL".into());
    }
    if let Some(mn) = f.min_estate_size {
        let p = b.bind_i64(super::casts::f64_to_i64(mn));
        wheres.push(format!("(c.category <> 'estate' OR c.estate_size >= {p})"));
    }
    if let Some(mx) = f.max_estate_size {
        let p = b.bind_i64(super::casts::f64_to_i64(mx));
        wheres.push(format!("(c.category <> 'estate' OR c.estate_size <= {p})"));
    }
    if matches!(f.category, Some(NftCategory::Estate))
        || f.is_land
        || f.min_estate_size.is_some()
        || f.max_estate_size.is_some()
    {
        wheres.push("(c.category <> 'estate' OR c.estate_size > 0)".into());
    }
    if let Some(mn) = f.min_distance_to_plaza {
        let p = b.bind_i64(super::casts::f64_to_i64(mn));
        wheres.push(format!("c.distance_to_plaza >= {p}"));
    }
    if let Some(mx) = f.max_distance_to_plaza {
        let p = b.bind_i64(super::casts::f64_to_i64(mx));
        wheres.push(format!("c.distance_to_plaza <= {p}"));
    }
    if f.adjacent_to_road {
        wheres.push("c.adjacent_to_road".into());
    }
    if let Some(term) = f.search.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        let like = b.bind_string(format!("%{}%", escape_like(term)));
        let exact = b.bind_string(term.replace(' ', ""));
        wheres.push(format!(
            "(c.name ILIKE {like} OR c.collection_name ILIKE {like} \
              OR (c.category = 'parcel' AND (c.x::text || ',' || c.y::text) = {exact}) \
              OR (c.category IN ('parcel', 'estate') AND c.description ILIKE {like}))"
        ));
    }
    if let Some(mn) = &f.min_price {
        let p = b.bind_string(mn.clone());
        wheres.push(format!("c.order_price >= {p}::numeric"));
    }
    if let Some(mx) = &f.max_price {
        let p = b.bind_string(mx.clone());
        wheres.push(format!("c.order_price <= {p}::numeric"));
    }
    match f.is_on_sale {
        Some(true) => wheres.push("c.order_price IS NOT NULL".into()),
        Some(false) => wheres.push("c.order_price IS NULL".into()),
        None => {}
    }
}

fn sort_sql(sort: Option<NftSortBy>) -> &'static str {
    match sort {
        Some(NftSortBy::Name) => "ORDER BY c.name ASC NULLS LAST, c.contract_address, c.token_id",
        // The network last: a contract address and token id can be held
        // on both networks, with the same sale time or none.
        Some(NftSortBy::RecentlySold) => {
            "ORDER BY c.sold_at DESC NULLS LAST, c.contract_address, c.token_id, c.network"
        }
        Some(NftSortBy::CheapestParcel) => {
            "ORDER BY c.order_price ASC NULLS LAST, c.contract_address, c.token_id"
        }
        Some(NftSortBy::RecentlyListed) => {
            "ORDER BY c.order_created_at DESC NULLS LAST, c.contract_address, c.token_id"
        }
        Some(NftSortBy::Newest) | None => {
            "ORDER BY c.created_at DESC, c.contract_address, c.token_id"
        }
    }
}

/// The widest window (`first + skip`) of every seller's on-sale page the
/// projection serves. Its scans cost the same up to here; its hydration
/// grows with `first`, which every read caps at `READER_MAX_FIRST` (100).
pub(super) const LISTED_PAGE_WINDOW: i64 = 1_000;

/// The on-sale pages the projection serves: the default Account page (an
/// owner's first 24) and every seller's page within [`LISTED_PAGE_WINDOW`].
pub(super) fn account_on_sale_page(
    f: &NftFilters,
    first: i64,
    skip: i64,
    land: Option<LandNetwork>,
) -> bool {
    let window = match f.owner {
        Some(_) => first == 24 && skip == 0,
        None => first > 0 && first.saturating_add(skip) <= LISTED_PAGE_WINDOW,
    };
    window && account_on_sale_filters(f, land)
}

/// The filters of the pages [`account_on_sale_page`] admits, in any window.
/// The live reader orders every such page by [`ACCOUNT_PAGE_ORDER`], past
/// the projection's window too, so a client paging across its edge reads one
/// order: a full tie at the edge is neither repeated nor skipped. Equality
/// includes every filter, so a new filter cannot silently widen the
/// projection's contract. The sort is the default, newest first, whether
/// the request leaves `sortBy` out or names it.
pub(super) fn account_on_sale_filters(f: &NftFilters, land: Option<LandNetwork>) -> bool {
    if f.include_social_emotes == Some(false) {
        return false;
    }
    let catalogue = land.map(Catalogue::from_land).unwrap_or(Catalogue::Mainnet);
    catalogue == Catalogue::Mainnet
        && *f
            == NftFilters {
                owner: f.owner.clone(),
                is_on_sale: Some(true),
                first: f.first,
                skip: f.skip,
                include_social_emotes: f.include_social_emotes,
                unclaimed_land: f.unclaimed_land.clone(),
                account_generation: f.account_generation,
                sort_by: f.sort_by.filter(|sort| *sort == NftSortBy::Newest),
                ..NftFilters::default()
            }
}

// Complete ties can cross networks or arise when a collection is also a LAND
// registry. The source kinds are fixed by the three candidate builders.
const ACCOUNT_IDENTITY_SQL: &str =
    "CASE network WHEN 'ethereum' THEN 1 WHEN 'matic' THEN 137 END AS account_chain_id,
    CASE category WHEN 'ens' THEN 'name' WHEN 'parcel' THEN 'land' WHEN 'estate' THEN 'land'
    ELSE 'collection' END AS account_source_kind";
const ACCOUNT_PAGE_ORDER: &str = "ORDER BY c.created_at DESC, c.contract_address, c.token_id,
    c.account_chain_id, c.account_source_kind COLLATE \"C\"";

/// Hydrate only the selected keys and retain their original positions: an
/// owner's Account page, or the window `first`/`skip` of every seller's.
/// `None` when every seller's page is left to the exact reader
/// ([`super::account_listing::listed_page_keys`]).
#[allow(
    clippy::too_many_arguments,
    reason = "the page's inputs, its window and its admitted latest sales"
)]
async fn account_page(
    conn: &mut PgConnection,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    window: (i64, i64),
    now: chrono::DateTime<Utc>,
    since: Option<chrono::NaiveDateTime>,
    last_sale: LastSale,
) -> sqlx::Result<Option<(Vec<sqlx::postgres::PgRow>, i64)>> {
    let (keys, total) = match f.owner.as_deref() {
        Some(owner) => {
            super::account_listing::page_keys(
                conn,
                &owner.to_ascii_lowercase(),
                sources,
                &f.unclaimed_land,
                now,
                since,
            )
            .await?
        }
        None => match super::account_listing::listed_page_keys(
            conn, sources, window, now, since, MAX_WINDOW,
        )
        .await?
        {
            Some(page) => page,
            None => return Ok(None),
        },
    };
    #[derive(Default)]
    struct Group {
        positions: Vec<i32>,
        contracts: Vec<String>,
        tokens: Vec<String>,
        minted: Vec<i64>,
        sales: Vec<Option<i64>>,
    }
    let mut groups = std::collections::BTreeMap::new();
    for (pos, key) in keys.into_iter().enumerate() {
        let estate =
            key.source == "land" && land.is_some_and(|l| l.estate_registry == key.contract);
        let group = groups
            .entry((key.chain_id, key.source, estate))
            .or_insert_with(Group::default);
        group
            .positions
            .push(i32::try_from(pos).expect("at most READER_MAX_FIRST candidates"));
        group.contracts.push(key.contract);
        group.tokens.push(key.token_id);
        group.minted.push(key.minted_at);
        group.sales.push(key.legacy_sold_at);
    }
    let mut rows = Vec::new();
    for ((chain, kind, estate), group) in groups {
        let details = match (chain, kind.as_str()) {
            (1, "collection") => collection_source(
                ChainNet::Ethereum,
                Catalogue::Mainnet,
                last_sale,
                SoldPart::Whole,
            ),
            (137, "collection") => collection_source(
                ChainNet::Matic,
                Catalogue::Mainnet,
                last_sale,
                SoldPart::Whole,
            ),
            (1, "land") => land_source(
                land,
                false,
                false,
                last_sale,
                SoldPart::Whole,
                LandRights::Account { estate },
            ),
            (1, "name") => names_source(Catalogue::Mainnet, last_sale, SoldPart::Whole),
            _ => return Err(sqlx::Error::Protocol("invalid Account NFT source".into())),
        };
        let sql = format!("SELECT k.pos,b.*,b.token_id::text AS token_text,b.issued_id::text AS issued_text,
              b.item_blockchain_id::text AS item_text,o.order_id,o.marketplace_address AS order_marketplace,
              o.price::text AS legacy_price_text,o.expires_at AS legacy_expires_at,o.created_at AS legacy_created_at,
              o.updated_at AS legacy_updated_at FROM unnest($1::int[],$2::text[],$3::text[],$5::bigint[],$6::bigint[]) k(pos,addr,token,minted_at,legacy_sold_at)
              CROSS JOIN LATERAL (SELECT d.* FROM ({details}) d WHERE d.contract_address=k.addr AND d.token_id=k.token::numeric OFFSET 0) b
              LEFT JOIN shop.nft_order o ON o.network=b.network AND o.contract_address=b.contract_address AND o.token_id=b.token_id
                  AND o.seller=b.owner AND o.status='open' AND o.expires_at>$4");
        rows.extend(
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(group.positions)
                .bind(group.contracts)
                .bind(group.tokens)
                .bind(now.timestamp_millis())
                .bind(group.minted)
                .bind(group.sales)
                .fetch_all(&mut *conn)
                .await?,
        );
    }
    rows.sort_unstable_by_key(|r| r.get::<i32, _>("pos"));
    Ok(Some((rows, total)))
}

/// The trades floor of a read now (`trades::mirrored_since`).
fn trades_since(state: &MarketplaceState) -> Option<chrono::NaiveDateTime> {
    super::trades::mirrored_since(&state.settings, Utc::now().naive_utc())
}

/// `require_ready`, and the trades mirror's rule when `f` reads the order
/// legs: the floor above only bounds a local copy, a mirrored one is judged
/// by its marker (`trades::require_ready`).
async fn require_sources(
    state: &MarketplaceState,
    f: &NftFilters,
    sources: Sources,
) -> Result<(), Response> {
    require_ready(state, f, sources).await?;
    if needs_orders(f) {
        super::trades::require_ready(state).await?;
    }
    Ok(())
}

/// Whether every row the filters keep has an order (`order_price` set):
/// the candidates are then read from the tokens with an open legacy order
/// or v3 listing ([`on_sale_ctes_sql`]) instead of from every token.
fn on_sale_only(f: &NftFilters) -> bool {
    f.is_on_sale == Some(true) || f.min_price.is_some() || f.max_price.is_some()
}

/// The `on_sale` CTE, one row per token with an open legacy order or a v3
/// nft listing within the read's [`OnSaleScope`]: a superset of the rows
/// whose `order_price` is set (that also needs the seller or signer to be
/// the owner), which the filters still apply. `now_ms_p` is the bound clock.
/// A v3 token id that is not a decimal is left out: the order leg compares
/// it as text with the decimal token id, so it never matches a token.
///
/// Each row also carries the token's v3 listings (`v3_listed`), one per
/// (token id as written, signer): the one the per-row lookup takes, by
/// `latest`. The arrays are parallel, ordered by that key, and NULL when the
/// token has only a legacy order. A canonical decimal token id passes the
/// filter (uint256 has 78 digits at most), so every listing that lookup
/// could match for a token is in its row.
fn on_sale_ctes_sql(now_ms_p: &str, latest: &str, scope: &OnSaleScope) -> String {
    let OnSaleScope { legacy, v3 } = scope;
    format!(
        "v3_listed AS MATERIALIZED ( \
         SELECT DISTINCT ON (lower(u.network), u.contract_address_sent, u.token_id, u.signer) \
                lower(u.network) AS network, u.contract_address_sent AS contract_address, u.token_id, u.signer, \
                u.amount_received, u.created_at \
         FROM unified_trades u WHERE u.type = 'public_nft_order' AND u.token_id ~ '^[0-9]{{1,78}}$'{v3} \
         ORDER BY lower(u.network), u.contract_address_sent, u.token_id, u.signer, {latest}), \
         on_sale AS MATERIALIZED ( \
         SELECT x.network, x.contract_address, x.token_id, \
                array_agg(x.v3_token ORDER BY x.v3_token, x.v3_signer) FILTER (WHERE x.v3_token IS NOT NULL) AS v3_tokens, \
                array_agg(x.v3_signer ORDER BY x.v3_token, x.v3_signer) FILTER (WHERE x.v3_token IS NOT NULL) AS v3_signers, \
                array_agg(x.v3_price ORDER BY x.v3_token, x.v3_signer) FILTER (WHERE x.v3_token IS NOT NULL) AS v3_prices, \
                array_agg(x.v3_created_at ORDER BY x.v3_token, x.v3_signer) FILTER (WHERE x.v3_token IS NOT NULL) AS v3_created_ats \
         FROM (SELECT o.network, o.contract_address, o.token_id, NULL::text AS v3_token, NULL::text AS v3_signer, \
                      NULL::numeric AS v3_price, NULL::timestamp AS v3_created_at \
               FROM shop.nft_order o WHERE o.status = 'open' AND o.expires_at > {now_ms_p}{legacy} \
               UNION ALL \
               SELECT v.network, v.contract_address, v.token_id::numeric, v.token_id, v.signer, v.amount_received, v.created_at \
               FROM v3_listed v) x \
         GROUP BY x.network, x.contract_address, x.token_id), "
    )
}

/// Predicates on `on_sale`'s legacy orders (`o`) and v3 listings (`u`)
/// that narrow its candidates by seller, signer or registry, leaving out
/// only listings that cannot price one of the read's rows. Every read that
/// builds `on_sale` keeps only rows with an `order_price` (an on-sale or
/// price filter, or the listed half of a split sort), and a row's price is
/// its owner's own order: the legacy lookup needs `o.seller = b.owner` and
/// the v3 lookups `signer = b.owner`. A kept listing may still price none
/// (the owner's order on a token someone else now holds): the final join
/// rules it out. So:
/// - an owner's read keeps the legacy orders whose seller is that owner and
///   the v3 listings that owner signed. A lessor's page also holds the LAND
///   the venue holds for it, listed by the venue, so it is not scoped;
/// - a read of the LAND registries or the NAME registrar alone keeps those
///   contracts' listings, all on `ethereum`: its legs read no other token.
///
/// Unscoped, `on_sale` holds every listed token, and an owner's read probed
/// each one's row to find the owner's: 74,170 probes and 23 s cold for
/// one seller on the deployed host (`METRICS.md` "On-sale NFT reads").
#[derive(Default)]
struct OnSaleScope {
    legacy: String,
    v3: String,
}

fn on_sale_scope(
    b: &mut Builder,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    catalogue: Catalogue,
) -> OnSaleScope {
    let mut scope = OnSaleScope::default();
    if let Some(owner) = f.owner.as_ref().filter(|_| f.unclaimed_land.is_empty()) {
        let p = b.bind_string(owner.to_ascii_lowercase());
        scope.legacy.push_str(&format!(" AND o.seller = {p}"));
        scope.v3.push_str(&format!(" AND u.signer = {p}"));
    }
    let registries = match (sources.collections, sources.names, sources.land, land) {
        (false, names, true, Some(net)) => {
            let mut contracts = vec![
                net.land_registry.to_string(),
                net.estate_registry.to_string(),
            ];
            if names {
                contracts.push(catalogue.registrar().to_string());
            }
            Some(contracts)
        }
        (false, true, false, _) => Some(vec![catalogue.registrar().to_string()]),
        _ => None,
    };
    if let Some(contracts) = registries {
        let p = b.bind_strings(&contracts);
        scope.legacy.push_str(&format!(
            " AND o.network = 'ethereum' AND o.contract_address = ANY({p})"
        ));
        scope.v3.push_str(&format!(
            " AND lower(u.network) = 'ethereum' AND u.contract_address_sent = ANY({p})"
        ));
    }
    scope
}

/// A restricted leg's join to its token's `on_sale` row: one row at most,
/// as the `IN` it replaces, since `on_sale` has one row per token.
const ON_SALE_JOIN: &str = " JOIN on_sale s ON s.network = b.network AND s.contract_address = b.contract_address AND s.token_id = b.token_id";

/// The owner's v3 listing of the token, read from its `on_sale` row: at
/// most one entry has this token id text and signer.
const ON_SALE_V3: &str = " LEFT JOIN LATERAL (SELECT x.amount_received, x.created_at \
    FROM unnest(s.v3_tokens, s.v3_signers, s.v3_prices, s.v3_created_ats) AS x(token_id, signer, amount_received, created_at) \
    WHERE x.token_id = b.token_id::text AND x.signer = b.owner) v3 ON true";

/// Which tokens a source's candidates are read from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Candidates<'a> {
    /// Every held token.
    Every,
    /// The listed tokens ([`on_sale_ctes_sql`]) when the filters keep only rows
    /// with an order ([`on_sale_only`]), else every held token.
    ListedWhenFiltered,
    /// The listed tokens.
    Listed,
    /// Unfiltered newest page. Rank LAND keys before attaching details.
    NewestLand(&'a str),
    /// The LAND keys of the named CTE, ranked and paged already
    /// ([`build_ranked_land_page`]).
    RankedLand(&'a str),
    /// The LAND keys of [`LAND_LISTING_KEYS`], paged already from the
    /// stored offers, whose order columns come from [`LAND_LISTING_PAGE`]
    /// rather than the live order legs ([`build_land_listing_page`]).
    ListedLand,
    /// Unfiltered capped count. Read the cheaper NAME source first.
    UnfilteredTotal,
    /// Every token of the filter's owner, each `shop.nft` leg reading that
    /// owner's tokens before anything else ([`reads_owner_first`]).
    OwnerTokens,
}

/// The tokens of the unexpired nft orders an owner signed (`owner_v3`), read
/// once through the signer's trades, as a membership set for the
/// per-candidate v3 lookup. Every `unified_trades` row, composed live or
/// copied into the listing legs, takes its signer, kind, expiry, network,
/// contract and token id from one such trade and its sent asset as they
/// stand: a trade inserted, updated or deleted since the legs were built is
/// marked in `shop.trade_listing_dirty` (the `trades_listing_*` triggers) and
/// read live from `shop.trades`, never from its copy. So a candidate the
/// owner holds whose key is outside the set has no listing signed by its
/// holder and skips the lookup; a candidate held by
/// anyone else (a lessor's LAND, which the rentals venue holds) is looked up
/// as before. Only ever read by `IN`: a MATERIALIZED CTE is estimated at one
/// row, and joined it would drive a nested loop over the candidates.
///
/// Each trade's sent token is read by its trade id (`OFFSET 0` keeps that
/// lookup per trade): an owner with thousands of expired listings is
/// estimated at hundreds of live ones, and a join would then hash every
/// sent asset of every trade.
const OWNER_V3: &str = "owner_v3 AS MATERIALIZED (SELECT lower(t.network) AS network, \
    s.contract_address, s.token_id FROM shop.trades t \
    CROSS JOIN LATERAL (SELECT sent.contract_address, e.token_id FROM shop.trade_assets sent \
        JOIN shop.trade_assets_erc721 e ON e.asset_id = sent.id \
        WHERE sent.trade_id = t.id AND sent.direction = 'sent' OFFSET 0) s \
    WHERE t.signer = {owner} AND t.type = 'public_nft_order' AND t.expires_at > {now}), ";

/// How [`OWNER_V3`]'s CTE starts in a statement.
#[cfg(test)]
const OWNER_V3_CTE: &str = "owner_v3 AS MATERIALIZED (";

/// The owner whose listings gate the per-candidate lookups of a read whose
/// legs look `per_candidate` orders up, lowercased like the owner filter.
fn owner_listings(f: &NftFilters, per_candidate: bool) -> Option<String> {
    #[cfg(test)]
    if !owner_gate::GATED.with(std::cell::Cell::get) {
        return None;
    }
    f.owner
        .as_ref()
        .filter(|_| per_candidate)
        .map(|owner| owner.to_ascii_lowercase())
}

/// The tests' switch for [`owner_listings`]: with the gate off, an owner's
/// read builds the per-candidate form it had before the gate, so one test
/// can compare both forms on one snapshot.
#[cfg(test)]
pub(crate) mod owner_gate {
    use std::cell::Cell;

    thread_local! {
        pub(super) static GATED: Cell<bool> = const { Cell::new(true) };
    }

    /// Restores this thread's gate when dropped.
    pub(crate) struct GateGuard(bool);

    impl Drop for GateGuard {
        fn drop(&mut self) {
            GATED.with(|gated| gated.set(self.0));
        }
    }

    /// [`super::owner_listings`] gates (`on`) or not on this thread until
    /// the guard drops. Thread-local, like
    /// `trade_listing::test_support::reads_on`: a statement built in a
    /// spawned task reads the default instead.
    pub(crate) fn gated(on: bool) -> GateGuard {
        GateGuard(GATED.with(|gated| gated.replace(on)))
    }
}

/// Whether an owner's page reads the owner's tokens first
/// ([`Candidates::OwnerTokens`]): sorted by mint (the default), by name or
/// by latest sale, with no order read, over a `shop.nft` source
/// (collections or NAMEs; the LAND source is read as before). Its page
/// statement is unnamed, so each request is planned for its owner: a
/// generic plan takes any owner for about a hundred tokens and probes each
/// token's item, latest sale and order in turn (about 2.5 s and 3.8 to 4.6 s
/// for owners of 95,000 and 144,000 tokens), where the owner's own plan
/// hashes them (0.4 to 0.7 s). Planning takes about 6 ms.
fn reads_owner_first(f: &NftFilters, sources: Sources) -> bool {
    #[cfg(test)]
    if !owner_tokens_first::ON.with(std::cell::Cell::get) {
        return false;
    }
    f.owner.is_some()
        && matches!(
            f.sort_by,
            None | Some(NftSortBy::Newest) | Some(NftSortBy::Name) | Some(NftSortBy::RecentlySold)
        )
        && !needs_orders(f)
        && (sources.collections || sources.names)
}

/// The tests' switch for [`reads_owner_first`]: off, an owner's page is
/// built as before it read the owner's tokens first.
#[cfg(test)]
pub(crate) mod owner_tokens_first {
    use std::cell::Cell;

    thread_local! {
        pub(super) static ON: Cell<bool> = const { Cell::new(true) };
    }

    /// Restores this thread's switch when dropped.
    pub(crate) struct Guard(bool);

    impl Drop for Guard {
        fn drop(&mut self) {
            ON.with(|on| on.set(self.0));
        }
    }

    /// [`super::reads_owner_first`] answers as usual (`on`) or never, on
    /// this thread until the guard drops; a statement built in a spawned
    /// task reads the default instead.
    pub(crate) fn on(on: bool) -> Guard {
        Guard(ON.with(|cell| cell.replace(on)))
    }
}

/// Whether the page sorts by an order column, which is NULL on a row with
/// no order (`sort_sql` puts those last, by contract and token).
fn sorts_on_orders(f: &NftFilters) -> bool {
    matches!(
        f.sort_by,
        Some(NftSortBy::RecentlyListed) | Some(NftSortBy::CheapestParcel)
    )
}

/// The candidate legs, one per source, each with its order legs (the
/// `listed` shape), and the CTE prefix they read (`unified_trades`, and
/// `on_sale` for [`on_sale_only`], when the filters read orders): empty, or
/// ending in `, `. LAND reads `land`'s registries, `now_ms` is the bound
/// clock, `since` the trades floor (`trades::mirrored_since`). Without
/// `orders` the order columns are NULL and no order leg is read. Each leg
/// holds the rows of `part`; a source with no rows in it has no leg. Beside
/// each leg, the network whose sales and orders its sold parts walk: a
/// collection's or the NAMEs', `None` for LAND's.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per input of the candidate SQL"
)]
fn candidate_legs(
    b: &mut Builder,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    from: Candidates<'_>,
    orders: bool,
    last_sale: LastSale,
    part: SoldPart,
) -> (String, Vec<String>, Vec<Option<ChainNet>>) {
    let (mut prefix, owner_v3, legs, walked) = candidate_legs_apart(
        b, f, sources, land, now_ms, since, from, orders, last_sale, part,
    );
    prefix.extend(owner_v3);
    (prefix, legs, walked)
}

/// [`candidate_legs`], with the owner's listings ([`OWNER_V3`], when the
/// legs read them) apart from the rest of the prefix: a statement that
/// joins two calls' legs (a large owner's split page) defines it once.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per input of the candidate SQL"
)]
fn candidate_legs_apart(
    b: &mut Builder,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    from: Candidates<'_>,
    orders: bool,
    last_sale: LastSale,
    part: SoldPart,
) -> (String, Option<String>, Vec<String>, Vec<Option<ChainNet>>) {
    let catalogue = land.map(Catalogue::from_land).unwrap_or(Catalogue::Mainnet);
    let restricted = orders
        && match from {
            Candidates::Every
            | Candidates::NewestLand(_)
            | Candidates::RankedLand(_)
            | Candidates::ListedLand
            | Candidates::UnfilteredTotal
            | Candidates::OwnerTokens => false,
            Candidates::ListedWhenFiltered => on_sale_only(f),
            Candidates::Listed => true,
        };
    // On a lessor page only the LAND leg evaluates the extra custody match.
    // FALSE simplifies the other legs to their indexed owner equality.
    let (other_custody, land_custody) = if f.unclaimed_land.is_empty() {
        ("", String::new())
    } else {
        let ids = b.bind_strings(&f.unclaimed_land);
        let venue = land
            .and_then(|net| crate::rentals::index::RentalsChain::from_land_network(net.network))
            .map(|chain| chain.venue())
            .unwrap_or(crate::rentals::index::RENTALS_MAINNET);
        (
            ", FALSE AS held_for_lessor",
            format!(
                ", (b.owner = '{venue}' AND (b.contract_address || '-' || b.token_id::text) = ANY({ids})) AS held_for_lessor"
            ),
        )
    };
    let ethereum = part.reads(last_sale.on(ChainNet::Ethereum));
    // An owner's page sorted by mint, name or latest sale reads the owner's tokens of
    // each `shop.nft` leg first: the owner equality inside the leg, behind
    // `OFFSET 0`, keeps a plan from walking a whole network's tokens in the
    // sort's order (`nft_mint_order_idx`) and filtering them by owner, which
    // costs whatever the age of the owner's tokens is. It repeats the outer
    // owner filter, so the leg keeps its rows. Never on the LAND leg: a
    // lessor's page also reads the rights the venue holds for it there.
    let owner_first = match (&from, f.owner.as_ref()) {
        (Candidates::OwnerTokens, Some(owner)) => {
            let p = b.bind_string(owner.to_ascii_lowercase());
            format!(" AND n.owner = {p} OFFSET 0")
        }
        _ => String::new(),
    };
    let mut parts = Vec::new();
    if sources.collections {
        parts.extend(
            collection_networks(f)
                .into_iter()
                .filter(|&net| part.reads(last_sale.on(net)))
                .map(|net| {
                    (
                        format!(
                            "{}{owner_first}",
                            collection_source(net, catalogue, last_sale, part)
                        ),
                        false,
                        other_custody,
                        Some(net),
                    )
                }),
        );
    }
    if sources.names && ethereum {
        let names = (
            format!("{}{owner_first}", names_source(catalogue, last_sale, part)),
            false,
            other_custody,
            Some(ChainNet::Ethereum),
        );
        if from == Candidates::UnfilteredTotal {
            parts.insert(0, names);
        } else {
            parts.push(names);
        }
    }
    if sources.land && ethereum {
        let rights = match from {
            Candidates::NewestLand(window) => LandRights::Newest(window),
            Candidates::RankedLand(keys) if f.sort_by == Some(NftSortBy::Name) => {
                LandRights::NameKeys(keys)
            }
            Candidates::RankedLand(keys) => LandRights::Keys(keys),
            Candidates::ListedLand => LandRights::Listed,
            _ => LandRights::All,
        };
        parts.push((
            land_source(
                land,
                reads_geography(f),
                restricted,
                last_sale,
                part,
                rights,
            ),
            restricted,
            land_custody.as_str(),
            None,
        ));
    }
    let now_ms_p = b.bind_i64(now_ms);
    let projected = from == Candidates::ListedLand;
    // An owner's read that looks each candidate's orders up (not for sale,
    // or an order sort without the on-sale filter) reads that owner's v3
    // listings once and skips the per-candidate lookup for tokens outside
    // them, and keeps the legacy lookup a key probe (`OWNER_V3`).
    let owner_listings = owner_listings(f, orders && !restricted && !projected);
    // Such a read also probes its legacy order by key: pulled up, the lookup
    // becomes a join on the owner's open orders, which a generic plan takes
    // for a few and rescans whole for every candidate.
    let fence = owner_listings.is_some();
    let legacy = if projected {
        // The page's own order columns, as [`land_listing::qualified_ctes_sql`]
        // decided them on this snapshot.
        format!(
            "LEFT JOIN LATERAL (SELECT p.order_id, p.order_marketplace AS marketplace_address, p.legacy_price AS price, \
                                       p.legacy_expires_at AS expires_at, p.legacy_created_at AS created_at, \
                                       p.legacy_updated_at AS updated_at \
                                FROM {LAND_LISTING_PAGE} p WHERE p.contract_address = b.contract_address \
                                  AND p.token_id = b.token_id AND p.order_id IS NOT NULL) lo ON true"
        )
    } else {
        format!(
            "LEFT JOIN LATERAL (SELECT o.* FROM shop.nft_order o WHERE o.network = b.network AND o.contract_address = b.contract_address \
                               AND o.token_id = b.token_id AND o.status = 'open' AND o.expires_at > {now_ms_p} AND o.seller = b.owner{fence}) lo ON true",
            fence = if fence { " OFFSET 0" } else { "" }
        )
    };
    let mut owner_v3 = None;
    let (prefix, columns, v3, restrict) = if orders && projected {
        (
            String::new(),
            "v3.amount_received AS v3_price, v3.created_at AS v3_created_at, \
             COALESCE(lo.price, v3.amount_received) AS order_price, \
             COALESCE(lo.created_at * 1000, (EXTRACT(EPOCH FROM v3.created_at) * 1000)::bigint) AS order_created_at",
            format!(
                " LEFT JOIN LATERAL (SELECT p.v3_price AS amount_received, p.v3_created_at AS created_at \
                FROM {LAND_LISTING_PAGE} p WHERE p.contract_address = b.contract_address AND p.token_id = b.token_id \
                AND p.v3_price IS NOT NULL) v3 ON true"
            ),
            false,
        )
    } else if orders {
        let now_p = b.bind_time(
            chrono::DateTime::from_timestamp_millis(now_ms)
                .unwrap_or_default()
                .naive_utc(),
        );
        let since_p = b.bind_opt_time(since);
        // created_at is timestamp(3), so the plain column preserves
        // the wire's millisecond ties. The measured lookup uses the token index.
        // Not materialized: each leg's listing lookup then reads the
        // trades its owner signed (`idx_trades_signer_created`) instead
        // of scanning every open listing for every candidate row, which on
        // 8,000 listed tokens and 4,600 listings took 2.9 s.
        let trades = unified_trades_cte(&now_p, &since_p);
        // The listing legs put their gate CTEs first (`trade_listing`).
        debug_assert!(trades.contains("unified_trades AS ("));
        let mut prefix = format!(
            "{}, ",
            trades.replacen(
                "unified_trades AS (",
                "unified_trades AS NOT MATERIALIZED (",
                1
            )
        );
        let latest = super::orders::latest_trade_order_sql(
            "u.created_at",
            "u.id::text",
            "u.amount_received",
            "u.beneficiary",
        );
        if restricted {
            let scope = on_sale_scope(b, f, sources, land, catalogue);
            prefix.push_str(&on_sale_ctes_sql(&now_ms_p, &latest, &scope));
        }
        let gate = match owner_listings {
            Some(owner) => {
                let p = b.bind_string(owner);
                owner_v3 = Some(OWNER_V3.replace("{owner}", &p).replace("{now}", &now_p));
                format!(
                    "(b.owner <> {p} OR (b.network, b.contract_address, b.token_id::text) \
                     IN (SELECT w.network, w.contract_address, w.token_id FROM owner_v3 w)) AND "
                )
            }
            None => String::new(),
        };
        (
            prefix,
            "v3.amount_received AS v3_price, v3.created_at AS v3_created_at, \
             COALESCE(lo.price, v3.amount_received) AS order_price, \
             COALESCE(lo.created_at * 1000, (EXTRACT(EPOCH FROM v3.created_at) * 1000)::bigint) AS order_created_at",
            format!(
                " LEFT JOIN LATERAL (SELECT u.amount_received, u.created_at FROM unified_trades u WHERE {gate}u.type = 'public_nft_order' \
                AND lower(u.network) = b.network AND u.contract_address_sent = b.contract_address AND u.token_id = b.token_id::text \
                AND u.signer = b.owner ORDER BY {latest} LIMIT 1) v3 ON true"
            ),
            restricted,
        )
    } else {
        (
            String::new(),
            "NULL::numeric AS v3_price, NULL::timestamp AS v3_created_at, NULL::numeric AS order_price, NULL::bigint AS order_created_at",
            String::new(),
            false,
        )
    };
    let walked = parts.iter().map(|part| part.3).collect();
    let legs = parts
        .into_iter()
        .map(|(source, listed_only, custody, _)| {
            // A leg restricted here joins its `on_sale` row and reads the
            // owner's v3 listing from that row's arrays: the listings are
            // evaluated once, in `v3_listed`, and nothing is looked up per
            // candidate. A leg that restricts itself (LAND) keeps the
            // lookup, as does an unrestricted read.
            let (join, v3) = if restrict && !listed_only {
                (ON_SALE_JOIN, ON_SALE_V3)
            } else {
                ("", v3.as_str())
            };
            format!(
                "SELECT b.*{custody}, lo.order_id, lo.marketplace_address AS order_marketplace, lo.price AS legacy_price, lo.expires_at AS legacy_expires_at, \
                        lo.created_at AS legacy_created_at, lo.updated_at AS legacy_updated_at, {columns} \
                 FROM ({source}) b{join} {legacy}{v3}"
            )
        })
        .collect();
    (prefix, owner_v3, legs, walked)
}

/// The candidate set with its order legs as `listed` (a CTE chain), for
/// the total and the histograms. LAND reads `land`'s registries, `now_ms`
/// is the bound clock, `since` the trades floor (`trades::mirrored_since`).
pub fn build_candidates(
    b: &mut Builder,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
) -> String {
    candidates_with(
        b,
        f,
        sources,
        land,
        now_ms,
        since,
        Candidates::ListedWhenFiltered,
        needs_orders(f),
    )
}

/// [`build_candidates`], reading the order legs only with `orders`.
#[allow(
    clippy::too_many_arguments,
    reason = "candidate query inputs plus the chosen source and order modes"
)]
fn candidates_with(
    b: &mut Builder,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    from: Candidates<'_>,
    orders: bool,
) -> String {
    let (prefix, legs, _) = candidate_legs(
        b,
        f,
        sources,
        land,
        now_ms,
        since,
        from,
        orders,
        LastSale::default(),
        SoldPart::Whole,
    );
    format!("WITH {prefix}listed AS ({})", legs.join(" UNION ALL "))
}

/// Whether a page sorted by the recently sold may walk its sources in the
/// parts of [`SoldPart`] instead of sorting every candidate. An owner's or a
/// lessor's page reads that owner's tokens (`nft_owner_idx`,
/// `token_right_owner_idx`) and sorts them, as does a page that keeps only
/// the listed tokens ([`on_sale_only`]); any other page walks when its
/// candidates are many ([`enough_to_walk`]) and its sold parts fill the
/// window early in their walk ([`walked_page`]).
fn walks_sold(f: &NftFilters) -> bool {
    matches!(f.sort_by, Some(NftSortBy::RecentlySold))
        && f.owner.is_none()
        && f.unclaimed_land.is_empty()
        && !on_sale_only(f)
}

/// Candidates per row of the window (`first + skip`) from which walking the
/// sold tokens newest first may cost less than sorting the candidates. A
/// walk whose filter keeps a share of the sold tokens like its share of the
/// held ones reads about `window × held / candidates` rows of each part
/// before it fills the window; a sort reads every candidate. On 3.5M held
/// tokens the two meet near `sqrt(window × held)` candidates, about 400 per
/// row at a window of 24; measured in METRICS.md, "Recently sold".
const WALK_CANDIDATES_PER_ROW: i64 = 400;

/// Whether `total` candidates (the capped total, [`MAX_WINDOW`] + 1 at
/// most) are enough for the walk to pay at `window`. A filter that keeps a
/// few hundred tokens (one creator's, a rare rarity, a search) is sorted
/// whole, from its own index. Past the cap the candidates are enough up to
/// a window of an eighth of the cap: deeper, a filter that keeps a tenth of
/// the sales (the emotes) needs more rows than the budget, and the walk is
/// read in vain before the sort. The share of the candidates that sold is
/// left to [`walked_page`].
fn enough_to_walk(total: i64, window: i64) -> bool {
    if total > MAX_WINDOW {
        window <= MAX_WINDOW / 8
    } else {
        total >= WALK_CANDIDATES_PER_ROW.saturating_mul(window)
    }
}

/// The page SQL and the capped total SQL (their own argument lists).
///
/// The page takes the `first + skip` best rows of each source under the
/// filters and the sort, then sorts and pages their union: the window of
/// the whole set is always among them, and a source read alone walks an
/// index in the sort's order (`nft_mint_order_idx` for the newest first)
/// instead of sorting every candidate. A sort by price or listing time
/// without an owner reads each source as its listed rows and its rows
/// without an order, which that sort puts last by contract and token.
/// The recently sold sort ([`walks_sold`]) reads each source as its rows
/// with a latest sale (`nft_last_sale_recent_idx`), its rows with a legacy
/// order (`nft_sold_order_idx`, newest first; LAND's aggregated from
/// `nft_event_successful_order`), and its rows with neither by contract and
/// token.
/// The capped total reads the order legs only when a filter needs them.
/// Measured times are in DATABASE.md, "Wearable and emote ownership
/// workload". The page is the whole sort's here; [`list_page_at`] routes
/// the recently sold sort ([`walked_page`]).
pub fn build_nfts_query(
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
) -> (
    (String, sqlx::postgres::PgArguments),
    (String, sqlx::postgres::PgArguments),
) {
    (
        build_nfts_page(
            f,
            sources,
            land,
            first,
            skip,
            now_ms,
            since,
            false,
            LastSale::default(),
            None,
        ),
        build_nfts_total(f, sources, land, now_ms, since),
    )
}

/// The page of [`build_nfts_query`], with `large_owner` when the filter's
/// owner holds more than [`LARGE_OWNER_TOKENS`] tokens: that owner's page
/// sorted by price or listing time is read in two parts too. `last_sale`
/// names the networks whose latest sales the page's `sold_at` takes. With
/// `walk`, the recently sold sort walks its sources ([`walks_sold`]),
/// each sold part of a collection or NAME source within its budget of
/// index rows ([`SoldBudget`]). A part that did not fill its window within
/// a budget its index exceeds empties the page; any row the page does
/// return is the whole sort's ([`walked_page`]).
#[allow(
    clippy::too_many_arguments,
    reason = "build_nfts_query's inputs, the owner's size, the latest sales and the routing"
)]
pub fn build_nfts_page(
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    large_owner: bool,
    last_sale: LastSale,
    walk: Option<SoldBudget>,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, f, &mut wheres);
    let window = b.bind_i64(first + skip);
    let orders = needs_orders(f);
    // A sort on an order column without a filter that keeps only the
    // listed rows: each source is read in two parts, so that no read
    // prices every candidate (below). An owner's page keeps one part:
    // its candidates are that owner's tokens, and reading every listed
    // token first costs a typical owner more than it saves; past
    // [`LARGE_OWNER_TOKENS`] it saves more than it costs.
    let split = sorts_on_orders(f) && !on_sale_only(f) && (f.owner.is_none() || large_owner);
    // The recently sold sort walks its sold rows newest first, in the
    // parts of [`SoldPart`], and its unsold rows by contract and token.
    let lane = walk.is_some() && walks_sold(f);
    let whole = SoldPart::Whole;
    let (mut prefix, owner_v3, mut legs, walked) = if split && f.is_on_sale != Some(false) {
        let from = Candidates::Listed;
        candidate_legs_apart(
            &mut b, f, sources, land, now_ms, since, from, orders, last_sale, whole,
        )
    } else {
        let part = match walk {
            Some(budget) if lane => SoldPart::Sale(budget),
            _ => whole,
        };
        let from = if sources.land
            && wheres.is_empty()
            && matches!(f.sort_by, None | Some(NftSortBy::Newest))
        {
            Candidates::NewestLand(&window)
        } else if part == whole && reads_owner_first(f, sources) {
            Candidates::OwnerTokens
        } else {
            Candidates::ListedWhenFiltered
        };
        candidate_legs_apart(
            &mut b, f, sources, land, now_ms, since, from, orders, last_sale, part,
        )
    };
    // The owner's listings ([`OWNER_V3`]): the first part's, or the
    // unlisted part's, which a restricted listed part never reads. The
    // other CTEs of the unlisted part are the listed part's.
    let mut owner_v3 = owner_v3;
    let unlisted = if split {
        let from = Candidates::Every;
        let (_, every_owner_v3, every, _) = candidate_legs_apart(
            &mut b, f, sources, land, now_ms, since, from, orders, last_sale, whole,
        );
        owner_v3 = owner_v3.or(every_owner_v3);
        if f.is_on_sale == Some(false) {
            // No listed row passes the filter.
            legs.clear();
        }
        every
    } else {
        Vec::new()
    };
    prefix.extend(owner_v3);
    let ((legacy, legacy_walked), unsold) = if lane {
        let from = Candidates::ListedWhenFiltered;
        let mut part = |part| {
            let (_, legs, walked) = candidate_legs(
                &mut b, f, sources, land, now_ms, since, from, orders, last_sale, part,
            );
            (legs, walked)
        };
        let budget = walk.unwrap_or_default();
        (part(SoldPart::Legacy(budget)), part(SoldPart::Unsold).0)
    } else {
        ((Vec::new(), Vec::new()), Vec::new())
    };
    let lim = b.bind_i64(first);
    let off = b.bind_i64(skip);
    let where_of = |extra: &str| {
        let all: Vec<&str> = wheres
            .iter()
            .map(String::as_str)
            .chain((!extra.is_empty()).then_some(extra))
            .collect();
        if all.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", all.join(" AND "))
        }
    };
    let sort = sort_sql(f.sort_by);
    // The rows with an order come from the listed tokens, under the
    // sort; the rows without one have NULL in both order columns, so
    // the sort orders them by contract and token, which their source
    // reads from its key. Each part gives its first `first + skip`
    // rows, and the two parts hold every candidate of the source.
    let listed_where = where_of(if split {
        "c.order_price IS NOT NULL"
    } else {
        ""
    });
    let unlisted_where = where_of("c.order_price IS NULL");
    // The walk's sold tops, each a CTE, and whether each part read within
    // a budget filled its window or read every row of its index.
    let mut sold_ctes = String::new();
    let mut complete = Vec::new();
    let tops: Vec<String> = if lane {
        // A sold row is in the `Sale` part, the `Legacy` part or both,
        // each read newest first by its own time: the first `first +
        // skip` rows of each hold those of the source by `sold_at`, and
        // a row read twice is kept once. The unsold rows follow every
        // sold one, by contract and token. A part read within a budget
        // holds its first rows when it found `first + skip` of them there,
        // or when its index holds no row past the budget. That index is
        // read only when the part fell short.
        let budget = walk.unwrap_or_default();
        let parts = legs
            .iter()
            .zip(&walked)
            .map(|leg| (leg, SoldPart::Sale(budget)))
            .chain(
                legacy
                    .iter()
                    .zip(&legacy_walked)
                    .map(|leg| (leg, SoldPart::Legacy(budget))),
            );
        let mut sold = Vec::new();
        for (k, ((leg, net), part)) in parts.enumerate() {
            sold_ctes.push_str(&format!(
                "sold_{k} AS MATERIALIZED (SELECT c.* FROM ({leg}) c {listed_where} \
                 ORDER BY c.sold_key DESC, c.contract_address, c.token_id LIMIT {window}), "
            ));
            sold.push(format!("SELECT * FROM sold_{k}"));
            if let Some(past) = net.and_then(|net| part.past_budget(net.db_name())) {
                complete.push(format!(
                    "((SELECT count(*) FROM sold_{k}) >= {window} OR NOT EXISTS ({past}))"
                ));
            }
        }
        (!sold.is_empty())
            .then(|| {
                format!(
                    "(SELECT DISTINCT ON (d.network, d.contract_address, d.token_id) d.* FROM ({}) d)",
                    sold.join(" UNION ALL ")
                )
            })
            .into_iter()
        .chain(unsold.iter().map(|leg| {
            format!(
                "(SELECT c.* FROM ({leg}) c {listed_where} ORDER BY c.contract_address, c.token_id LIMIT {window})"
            )
        }))
        .collect()
    } else {
        legs.iter()
            .map(|leg| {
                format!("(SELECT c.* FROM ({leg}) c {listed_where} {sort} LIMIT {window})")
            })
            .chain(unlisted.iter().map(|leg| {
                format!(
                    "(SELECT c.* FROM ({leg}) c {unlisted_where} ORDER BY c.contract_address, c.token_id LIMIT {window})"
                )
            }))
            .collect()
    };
    // A walk that did not fill a part's window reads no row at all: the
    // checks run first, in order, and the first that fails stops the read.
    let listed = if complete.is_empty() {
        tops.join(" UNION ALL ")
    } else {
        format!(
            "SELECT * FROM ({}) u WHERE {}",
            tops.join(" UNION ALL "),
            complete.join(" AND ")
        )
    };
    b.push(&format!(
        "WITH {prefix}{sold_ctes}listed AS ({listed}) SELECT c.*, c.token_id::text AS token_text, c.issued_id::text AS issued_text, \
                c.item_blockchain_id::text AS item_text, c.legacy_price::text AS legacy_price_text \
         FROM listed c {sort} LIMIT {lim} OFFSET {off}"
    ));
    (b.sql, b.args)
}

/// The LAND page's default "all" reads, which the maintained ranks answer
/// ([`ranked_land_counts`], [`build_ranked_land_page`]): newest first or by name, no
/// order status, owner or filter but a minimum estate size of at most one,
/// which the reader's `estate_size > 0` already implies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RankedLand {
    /// `isLand`: the owned parcels and the owned estates with members.
    Land,
    /// `category=parcel`: the owned parcels.
    Parcels,
    /// `category=estate`: the owned estates with members.
    Estates,
}

impl RankedLand {
    fn parcels(self) -> bool {
        matches!(self, Self::Land | Self::Parcels)
    }

    fn estates(self) -> bool {
        matches!(self, Self::Land | Self::Estates)
    }

    /// The shape's total from the rank's counts.
    fn total(self, (parcels, estates): (i64, i64)) -> i64 {
        match self {
            Self::Land => parcels + estates,
            Self::Parcels => parcels,
            Self::Estates => estates,
        }
    }
}

/// The ranked shape `f` asks for, if any. Every field is named, so a new
/// filter cannot pass for the default read unnoticed.
pub(super) fn ranked_land_shape(f: &NftFilters) -> Option<RankedLand> {
    let NftFilters {
        first: _,
        skip: _,
        sort_by,
        category,
        owner,
        tenant,
        is_on_sale,
        is_on_rent,
        search,
        is_land,
        is_wearable_head,
        is_wearable_accessory,
        is_wearable_smart,
        wearable_category,
        wearable_genders,
        emote_category,
        emote_genders,
        emote_play_mode,
        contract_addresses,
        creator,
        token_id,
        item_rarities,
        item_id,
        network,
        rental_status,
        adjacent_to_road,
        min_distance_to_plaza,
        max_distance_to_plaza,
        min_estate_size,
        max_estate_size,
        min_price,
        max_price,
        emote_has_geometry,
        emote_has_sound,
        emote_outcome_type,
        rental_days,
        ids,
        unclaimed_land,
        include_social_emotes: _,
        account_generation: _,
    } = f;
    let default_read = matches!(sort_by, None | Some(NftSortBy::Newest | NftSortBy::Name))
        && owner.is_none()
        && tenant.is_none()
        && is_on_sale.is_none()
        && !is_on_rent
        && search.as_deref().is_none_or(|s| s.trim().is_empty())
        && !is_wearable_head
        && !is_wearable_accessory
        && !is_wearable_smart
        && wearable_category.is_none()
        && wearable_genders.is_empty()
        && emote_category.is_none()
        && emote_genders.is_empty()
        && emote_play_mode.is_empty()
        && contract_addresses.is_empty()
        && creator.is_empty()
        && token_id.is_none()
        && item_rarities.is_empty()
        && item_id.is_none()
        && network.is_none()
        && rental_status.is_empty()
        && !adjacent_to_road
        && min_distance_to_plaza.is_none()
        && max_distance_to_plaza.is_none()
        && min_estate_size.is_none_or(|m| m <= 1.0)
        && max_estate_size.is_none()
        && min_price.is_none()
        && max_price.is_none()
        && !emote_has_geometry
        && !emote_has_sound
        && emote_outcome_type.is_none()
        && rental_days.is_empty()
        && ids.is_empty()
        && unclaimed_land.is_empty();
    if !default_read {
        return None;
    }
    match (is_land, category) {
        (true, None) => Some(RankedLand::Land),
        (false, Some(NftCategory::Parcel)) => Some(RankedLand::Parcels),
        (false, Some(NftCategory::Estate)) => Some(RankedLand::Estates),
        _ => None,
    }
}

/// [`ranked_land_counts`]'s statement, `$1` and `$2` the reader's land and
/// estate registries. The newest event is one backward probe of
/// `authz_event_pkey`, as in the cursor's readiness check.
const RANKED_LAND_GATE_SQL: &str = "SELECT r.owned_parcels, r.owned_nonempty_estates \
     FROM land_authz.token_rank r JOIN land_authz.index_cursor c ON c.network = r.network \
     WHERE c.land_registry = $1 AND c.estate_registry = $2 \
       AND r.land_registry = c.land_registry AND r.estate_registry = c.estate_registry \
       AND r.rewrites = c.rewrites AND r.ranked_through >= c.folded_block \
       AND COALESCE((SELECT max(e.block_number) FROM land_authz.authz_event e), -1) <= c.folded_block \
       AND c.history_timestamps_ready";

/// The owned parcels and the owned estates with members, when the rank
/// describes what `conn`'s snapshot publishes for `land`'s registries:
/// - the row names the cursor's registries and its `rewrites`;
/// - it was folded at or past the published `folded_block`, and no event
///   lies past that block. Every fold since the publication then folded
///   nothing, so the rights the rank describes are the published ones. A
///   fold committed but not yet published keeps the read ranked. An older
///   writer that published past the rank's height does not;
/// - the history's block times are repaired (so the first transfer's block
///   orders as its time).
///
/// `None`: read as before.
pub(super) async fn ranked_land_counts(
    conn: &mut PgConnection,
    land: LandNetwork,
) -> Result<Option<(i64, i64)>, sqlx::Error> {
    sqlx::query_as(RANKED_LAND_GATE_SQL)
        .bind(land.land_registry)
        .bind(land.estate_registry)
        .fetch_optional(conn)
        .await
}

/// The ranked shape of `f`, its LAND network and the rank's counts, when
/// the read is one of the default LAND shapes over the LAND source alone and
/// the rank is current on `conn`'s snapshot; `None` reads as before.
async fn ranked_land(
    conn: &mut PgConnection,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
) -> Result<Option<(RankedLand, LandNetwork, (i64, i64))>, Response> {
    let (Some(shape), Some(land)) = (ranked_land_shape(f), land) else {
        return Ok(None);
    };
    if sources
        != (Sources {
            land: true,
            ..Default::default()
        })
    {
        return Ok(None);
    }
    let counts = ranked_land_counts(conn, land)
        .await
        .map_err(index_read_error)?;
    Ok(counts.map(|counts| (shape, land, counts)))
}

/// The page of a [`RankedLand`] read: each registry's owned keys in mint
/// or name order, `first + skip` of them at most, merged and paged before
/// any detail attaches, then the LAND source's rows for those keys alone,
/// in the page's order. The first transfer's block orders as its time
/// while the rank is current ([`ranked_land_counts`]); a block's tokens
/// order by address and numeric id, as the page's `created_at` ties do.
/// By name, a registry's names up to 2,000 bytes and its longer names
/// (by their ordinal) each give one window, merged on the names themselves.
#[allow(
    clippy::too_many_arguments,
    reason = "build_nfts_page's inputs for the one ranked source"
)]
pub(super) fn build_ranked_land_page(
    f: &NftFilters,
    shape: RankedLand,
    land: LandNetwork,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    last_sale: LastSale,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, f, &mut wheres);
    let window = b.bind_i64(first + skip);
    let lim = b.bind_i64(first);
    let off = b.bind_i64(skip);
    let by_name = f.sort_by == Some(NftSortBy::Name);
    let stream = |registry: &str, nonempty: bool| {
        if by_name {
            let eligible = if nonempty { " AND r.nonempty" } else { "" };
            let source = format!(
                "FROM land_authz.token_name_rank r WHERE r.token_address = '{registry}' AND r.owned{eligible}"
            );
            return format!(
                "(SELECT * FROM ((SELECT r.token_address, r.token_id, r.name {source} \
                    AND (r.name IS NULL OR octet_length(r.name) <= 2000) \
                    ORDER BY r.name ASC NULLS LAST, r.token_id LIMIT {window}) UNION ALL \
                    (SELECT k.token_address, k.token_id, d.name FROM ( \
                       SELECT r.token_address, r.token_id {source} AND octet_length(r.name) > 2000 \
                       ORDER BY r.long_order, r.token_id LIMIT {window} \
                     ) k CROSS JOIN LATERAL (SELECT t.name FROM land_authz.token_name_rank t \
                       WHERE (t.token_address, t.token_id) = (k.token_address, k.token_id) LIMIT 1) d)) candidates \
                  ORDER BY name ASC NULLS LAST, token_id LIMIT {window})"
            );
        }
        format!(
            "(SELECT r.token_address, r.token_id, r.minted_block FROM land_authz.token_right r \
              WHERE r.token_address = '{registry}' AND r.owner IS NOT NULL{} \
              ORDER BY r.minted_block DESC NULLS LAST, r.token_id LIMIT {window})",
            if nonempty {
                " AND r.estate_size > 0"
            } else {
                ""
            }
        )
    };
    let mut streams = Vec::new();
    if shape.parcels() {
        streams.push(stream(land.land_registry, false));
    }
    if shape.estates() {
        streams.push(stream(land.estate_registry, true));
    }
    let sources = Sources {
        land: true,
        ..Default::default()
    };
    let (prefix, legs, _) = candidate_legs(
        &mut b,
        f,
        sources,
        Some(land),
        now_ms,
        since,
        Candidates::RankedLand("ranked_keys"),
        needs_orders(f),
        last_sale,
        SoldPart::Whole,
    );
    debug_assert_eq!(legs.len(), 1);
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    let rank_order = if by_name {
        "k.name ASC NULLS LAST"
    } else {
        "k.minted_block DESC NULLS LAST"
    };
    b.push(&format!(
        "WITH {prefix}ranked_keys AS MATERIALIZED ( \
           SELECT k.token_address, k.token_id FROM ({}) k \
           ORDER BY {rank_order}, k.token_address, k.token_id OFFSET {off} LIMIT {lim}), \
         listed AS ({}) \
         SELECT c.*, c.token_id::text AS token_text, c.issued_id::text AS issued_text, \
                c.item_blockchain_id::text AS item_text, c.legacy_price::text AS legacy_price_text \
         FROM listed c {where_sql} {}",
        streams.join(" UNION ALL "),
        legs.join(" UNION ALL "),
        sort_sql(f.sort_by),
    ));
    (b.sql, b.args)
}

/// The page of a gated LAND on-sale read ([`land_listing_shape`]), its
/// keys sorted and paged from the stored offers' winners before any detail
/// attaches.
const LAND_LISTING_PAGE: &str = "land_listing_page";

/// [`LAND_LISTING_PAGE`]'s keys and stored geography, as the LAND source
/// reads them ([`LandRights::Listed`]).
const LAND_LISTING_KEYS: &str = "land_listing_keys";

/// The LAND on-sale reads the stored offers answer (`land_listing`): on
/// sale, no owner or filter but a minimum estate size of at most one, which
/// the reader's `estate_size > 0` already implies, and the geography
/// filters, which apply to the geography stored with each offer. The sort is
/// the caller's to check ([`land_listing_sorts`]): the page answers
/// `recently_listed`, `cheapest` and `newest`, the price histogram any. Every
/// field is named, so a new filter cannot pass unnoticed.
pub(super) fn land_listing_shape(f: &NftFilters) -> Option<RankedLand> {
    let NftFilters {
        first: _,
        skip: _,
        sort_by: _,
        category,
        owner,
        tenant,
        is_on_sale,
        is_on_rent,
        search,
        is_land,
        is_wearable_head,
        is_wearable_accessory,
        is_wearable_smart,
        wearable_category,
        wearable_genders,
        emote_category,
        emote_genders,
        emote_play_mode,
        contract_addresses,
        creator,
        token_id,
        item_rarities,
        item_id,
        network,
        rental_status,
        // Each offer carries its token's geography, which `push_filters`
        // tests as it tests the live source's.
        adjacent_to_road: _,
        min_distance_to_plaza: _,
        max_distance_to_plaza: _,
        min_estate_size,
        max_estate_size,
        min_price,
        max_price,
        emote_has_geometry,
        emote_has_sound,
        emote_outcome_type,
        rental_days,
        ids,
        unclaimed_land,
        // Narrows items only: the live LAND source's rows carry no outcome
        // type, so it passes every one ([`land_listing_filters`]).
        include_social_emotes: _,
        // Set only with an owner, which this shape refuses.
        account_generation: _,
    } = f;
    let on_sale = *is_on_sale == Some(true)
        && owner.is_none()
        && tenant.is_none()
        && !is_on_rent
        && search.as_deref().is_none_or(|s| s.trim().is_empty())
        && !is_wearable_head
        && !is_wearable_accessory
        && !is_wearable_smart
        && wearable_category.is_none()
        && wearable_genders.is_empty()
        && emote_category.is_none()
        && emote_genders.is_empty()
        && emote_play_mode.is_empty()
        && contract_addresses.is_empty()
        && creator.is_empty()
        && token_id.is_none()
        && item_rarities.is_empty()
        && item_id.is_none()
        && network.is_none()
        && rental_status.is_empty()
        && min_estate_size.is_none_or(|m| m <= 1.0)
        && max_estate_size.is_none()
        && min_price.is_none()
        && max_price.is_none()
        && !emote_has_geometry
        && !emote_has_sound
        && emote_outcome_type.is_none()
        && rental_days.is_empty()
        && ids.is_empty()
        && unclaimed_land.is_empty();
    if !on_sale {
        return None;
    }
    match (is_land, category) {
        (true, None) => Some(RankedLand::Land),
        (false, Some(NftCategory::Parcel)) => Some(RankedLand::Parcels),
        (false, Some(NftCategory::Estate)) => Some(RankedLand::Estates),
        _ => None,
    }
}

/// `f` as the stored offers' reads filter it: without `includeSocialEmotes`.
/// That filter (`c.emote_outcome_type IS NULL`) narrows items only, and the
/// live LAND source's rows carry no outcome type, so it passes every LAND
/// row; the stored offers' rows have no such column to test.
fn land_listing_filters(f: &NftFilters) -> NftFilters {
    NftFilters {
        include_social_emotes: None,
        ..f.clone()
    }
}

/// Whether the stored offers answer a gated page in `sort`'s order: the
/// orders their qualified winners carry, `order_created_at`, `order_price`
/// and the mint time as `created_at` (`newest`, also the default), as the
/// live read's. Every other sort reads live.
fn land_listing_sorts(sort: Option<NftSortBy>) -> bool {
    match sort {
        Some(NftSortBy::RecentlyListed | NftSortBy::CheapestParcel | NftSortBy::Newest) | None => {
            true
        }
        Some(NftSortBy::Name | NftSortBy::RecentlySold) => false,
    }
}

/// The LAND network whose stored offers a read of `f` over `sources` may
/// take ([`land_listing_shape`] over the LAND source alone), before the
/// gate (`land_listing::gate`); `None` reads as before.
fn land_listing_network(
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
) -> Option<LandNetwork> {
    land_listing_shape(f)?;
    (sources
        == Sources {
            land: true,
            ..Default::default()
        })
    .then_some(land)
    .flatten()
}

/// The request clock `now_ms` as the gate and the offers' clauses compare
/// it: the timestamp the page binds.
fn land_listing_clock(now_ms: i64) -> chrono::NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_default()
        .naive_utc()
}

/// The page and capped total of a gated LAND on-sale read, in one statement
/// as [`build_nfts_on_sale`] answers them: the winners of the stored offers
/// at the bound clock (`land_listing::qualified_ctes_sql`), filtered,
/// counted up to [`MAX_WINDOW`] + 1, sorted and paged; then the LAND
/// source's rows for the page's keys alone, with the page's order columns.
#[allow(
    clippy::too_many_arguments,
    reason = "build_nfts_on_sale's inputs for the one LAND source"
)]
pub(super) fn build_land_listing_page(
    f: &NftFilters,
    land: LandNetwork,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    last_sale: LastSale,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, &land_listing_filters(f), &mut wheres);
    let now_p = b.bind_time(
        chrono::DateTime::from_timestamp_millis(now_ms)
            .unwrap_or_default()
            .naive_utc(),
    );
    let read_ms_p = b.bind_i64(now_ms);
    let since_p = b.bind_opt_time(since);
    let offers = super::land_listing::qualified_ctes_sql(land, &now_p, &read_ms_p, &since_p);
    let sort = sort_sql(f.sort_by);
    let cap = b.bind_i64(MAX_WINDOW + 1);
    let lim = b.bind_i64(first);
    let off = b.bind_i64(skip);
    let sources = Sources {
        land: true,
        ..Default::default()
    };
    let (prefix, legs, _) = candidate_legs(
        &mut b,
        f,
        sources,
        Some(land),
        now_ms,
        since,
        Candidates::ListedLand,
        true,
        last_sale,
        SoldPart::Whole,
    );
    debug_assert!(prefix.is_empty() && legs.len() == 1);
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    b.push(&format!(
        "WITH {offers}, \
         {LAND_LISTING_PAGE} AS MATERIALIZED (SELECT c.* FROM land_listing_qualified c {where_sql} {sort} LIMIT {lim} OFFSET {off}), \
         {LAND_LISTING_KEYS} AS (SELECT p.contract_address AS token_address, p.token_id, p.distance_to_plaza, \
                                        p.adjacent_to_road FROM {LAND_LISTING_PAGE} p), \
         capped AS (SELECT count(*) AS n FROM (SELECT 1 FROM land_listing_qualified c {where_sql} LIMIT {cap}) x), \
         listed AS ({}) \
         SELECT capped.n AS on_sale_capped_total, c.* FROM capped LEFT JOIN LATERAL ( \
           SELECT c.*, c.token_id::text AS token_text, c.issued_id::text AS issued_text, \
                  c.item_blockchain_id::text AS item_text, c.legacy_price::text AS legacy_price_text \
           FROM listed c {sort}) c ON true {sort}",
        legs.join(" UNION ALL "),
    ));
    (b.sql, b.args)
}

/// The price histogram of a gated LAND read: the winners' order prices, one
/// per token, as [`nft_prices_on`] reads them from `listed`.
pub(super) fn build_land_listing_prices(
    f: &NftFilters,
    land: LandNetwork,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, &land_listing_filters(f), &mut wheres);
    let now_p = b.bind_time(
        chrono::DateTime::from_timestamp_millis(now_ms)
            .unwrap_or_default()
            .naive_utc(),
    );
    let read_ms_p = b.bind_i64(now_ms);
    let since_p = b.bind_opt_time(since);
    let offers = super::land_listing::qualified_ctes_sql(land, &now_p, &read_ms_p, &since_p);
    b.push(&format!(
        "WITH {offers} SELECT c.order_price::text AS price FROM land_listing_qualified c WHERE {}",
        wheres.join(" AND ")
    ));
    (b.sql, b.args)
}

/// The capped total of [`build_nfts_query`]: [`MAX_WINDOW`] + 1 at most.
pub fn build_nfts_total(
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
) -> (String, sqlx::postgres::PgArguments) {
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, f, &mut wheres);
    let from = if wheres.is_empty() {
        Candidates::UnfilteredTotal
    } else {
        Candidates::ListedWhenFiltered
    };
    // A sort on the order legs does not change the count. Push filters and
    // the cap into each leg so semi-joins (e.g. multi-contract `ids`) seek
    // each source's primary key instead of scanning above the `UNION ALL`.
    let (prefix, legs, _) = candidate_legs(
        &mut b,
        f,
        sources,
        land,
        now_ms,
        since,
        from,
        filters_on_orders(f),
        LastSale::default(),
        SoldPart::Whole,
    );
    let cap = b.bind_i64(MAX_WINDOW + 1);
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    let counted: Vec<String> = legs
        .iter()
        .map(|leg| format!("(SELECT 1 FROM ({leg}) c {where_sql} LIMIT {cap})"))
        .collect();
    b.push(&format!(
        "WITH {prefix}listed AS ({}) SELECT count(*) FROM (SELECT 1 FROM listed c LIMIT {cap}) capped",
        counted.join(" UNION ALL ")
    ));
    (b.sql, b.args)
}

/// Whether an on-sale read of `f` may read its owner's held tokens instead
/// of every listed token, when that owner holds at most
/// [`LARGE_OWNER_TOKENS`] ([`holds_many`] counts `shop.nft.owner`): an
/// owner's Polygon collection items only. A LAND or lessor read also takes
/// `land_authz` rights and tokens held for the lessor, which that count
/// does not bound, so it keeps the listed tokens.
fn reads_own_tokens(f: &NftFilters, sources: Sources) -> bool {
    on_sale_only(f)
        && f.unclaimed_land.is_empty()
        && sources.collections
        && !sources.names
        && !sources.land
        && collection_networks(f) == [ChainNet::Matic]
}

/// Whether the route reads an on-sale page of `f` from its owner's tokens:
/// [`reads_own_tokens`], and the owner holds at most [`LARGE_OWNER_TOKENS`].
async fn small_owner_on_sale(
    conn: &mut PgConnection,
    f: &NftFilters,
    sources: Sources,
) -> Result<bool, sqlx::Error> {
    match &f.owner {
        Some(owner) if reads_own_tokens(f, sources) => Ok(!holds_many(conn, owner).await?),
        _ => Ok(false),
    }
}

/// [`build_nfts_page`] and [`build_nfts_total`] of a read that keeps only
/// the listed tokens ([`on_sale_only`]) in one statement, so that the
/// listings and the `on_sale` rows they hang on ([`on_sale_ctes_sql`]) are
/// built once for both. Such a page never walks ([`walks_sold`]), so it does
/// not wait for the total. The page keeps its per-source tops, latest sales,
/// sort and window, the total its legs and cap. Each output row carries the
/// capped total (`on_sale_capped_total`); an empty page is one row whose
/// page columns are NULL (`contract_address` among them), so the total
/// survives a window past the last row. With `own_tokens` the candidates
/// are the owner's held tokens, each looking its listing up
/// ([`reads_own_tokens`]), instead of every listed token's `on_sale` row.
#[allow(
    clippy::too_many_arguments,
    reason = "build_nfts_page's inputs without the routing, and the owner's size"
)]
pub fn build_nfts_on_sale(
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    last_sale: LastSale,
    own_tokens: bool,
) -> (String, sqlx::postgres::PgArguments) {
    debug_assert!(on_sale_only(f));
    debug_assert!(!own_tokens || f.owner.is_some());
    let mut b = Builder::new();
    let mut wheres = Vec::new();
    push_filters(&mut b, f, &mut wheres);
    let from = if own_tokens {
        Candidates::Every
    } else {
        Candidates::ListedWhenFiltered
    };
    let whole = SoldPart::Whole;
    let (prefix, legs, _) = candidate_legs(
        &mut b,
        f,
        sources,
        land,
        now_ms,
        since,
        from,
        needs_orders(f),
        last_sale,
        whole,
    );
    // Every page of the projection's filters, in or past its window.
    let account = account_on_sale_filters(f, land);
    let sort = if account {
        ACCOUNT_PAGE_ORDER
    } else {
        sort_sql(f.sort_by)
    };
    let cap = b.bind_i64(MAX_WINDOW + 1);
    let lim = b.bind_i64(first);
    let off = b.bind_i64(skip);
    // The broad Polygon recently-listed feed has one collection leg. Both
    // consumers need its eligible keys and order, but only the requested
    // page needs item descriptions, images and latest sale details.
    if f.network == Some(Network::Matic)
        && f.sort_by == Some(NftSortBy::RecentlyListed)
        && f.is_on_sale == Some(true)
        && wheres.len() == 1
        && sources.collections
        && let [leg] = legs.as_slice()
    {
        const ORDER_FIELDS: &str = "order_id, order_marketplace, legacy_price, legacy_expires_at, legacy_created_at, legacy_updated_at, v3_price, v3_created_at, order_price, order_created_at";
        let catalogue = land.map(Catalogue::from_land).unwrap_or(Catalogue::Mainnet);
        let details = collection_source(ChainNet::Matic, catalogue, last_sale, whole);
        b.push(&format!(
            "WITH {prefix}qualified AS MATERIALIZED (
               SELECT network, contract_address, token_id, {ORDER_FIELDS}
               FROM ({leg}) c WHERE {predicate}),
             capped AS (SELECT count(*) AS n FROM (SELECT FROM qualified LIMIT {cap}) x)
             SELECT capped.n AS on_sale_capped_total, c.* FROM capped LEFT JOIN LATERAL (
               SELECT b.*, {ORDER_FIELDS}, b.token_id::text AS token_text, b.issued_id::text AS issued_text,
                      b.item_blockchain_id::text AS item_text, p.legacy_price::text AS legacy_price_text
               FROM (SELECT * FROM qualified c {sort} LIMIT {lim} OFFSET {off}) p
               JOIN ({details}) b USING (network, contract_address, token_id)
             ) c ON true {sort}",
            predicate = wheres[0],
        ));
        return (b.sql, b.args);
    }
    let window = b.bind_i64(first + skip);
    // The total's legs read the same prefix: an on-sale read needs the
    // order legs in both.
    let (_, counted, _) = candidate_legs(
        &mut b,
        f,
        sources,
        land,
        now_ms,
        since,
        from,
        filters_on_orders(f),
        LastSale::default(),
        whole,
    );
    let where_sql = if wheres.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", wheres.join(" AND "))
    };
    let tops: Vec<String> = legs
        .into_iter()
        .map(|leg| {
            let leg = if account {
                format!("SELECT base.*, {ACCOUNT_IDENTITY_SQL} FROM ({leg}) base")
            } else {
                leg
            };
            format!("(SELECT c.* FROM ({leg}) c {where_sql} {sort} LIMIT {window})")
        })
        .collect();
    let counted_legs: Vec<String> = counted
        .iter()
        .map(|leg| format!("(SELECT 1 FROM ({leg}) c {where_sql} LIMIT {cap})"))
        .collect();
    // The page's sort again outside the lateral: it orders at most `first`
    // rows.
    b.push(&format!(
        "WITH {prefix}listed AS ({}), counted AS ({}), \
         capped AS (SELECT count(*) AS n FROM (SELECT 1 FROM counted c LIMIT {cap}) x) \
         SELECT capped.n AS on_sale_capped_total, c.* FROM capped LEFT JOIN LATERAL ( \
           SELECT c.*, c.token_id::text AS token_text, c.issued_id::text AS issued_text, \
                  c.item_blockchain_id::text AS item_text, c.legacy_price::text AS legacy_price_text \
           FROM listed c {sort} LIMIT {lim} OFFSET {off}) c ON true {sort}",
        tops.join(" UNION ALL "),
        counted_legs.join(" UNION ALL "),
    ));
    (b.sql, b.args)
}

/// The recently sold page of `total` candidates (capped) read by walking
/// its sources, when [`walks_sold`] and [`enough_to_walk`] allow it and the
/// walk fills its window within a budget of half of `total` index rows per
/// sold part ([`SoldBudget`], [`build_nfts_page`]). `None` when the page
/// must be sorted whole: a filter that keeps many tokens but few sold ones
/// (a large, rarely sold collection, the emotes deep in the list) then
/// reads at most that budget before it sorts, instead of walking every sale
/// of the network.
#[allow(
    clippy::too_many_arguments,
    reason = "the page's inputs, its admitted latest sales and its total"
)]
async fn walked_page(
    conn: &mut PgConnection,
    f: &NftFilters,
    sources: Sources,
    land: Option<LandNetwork>,
    first: i64,
    skip: i64,
    now_ms: i64,
    since: Option<chrono::NaiveDateTime>,
    last_sale: LastSale,
    total: i64,
) -> Result<Option<Vec<sqlx::postgres::PgRow>>, sqlx::Error> {
    if !walks_sold(f) || !enough_to_walk(total, first + skip) {
        return Ok(None);
    }
    let (sql, args) = build_nfts_page(
        f,
        sources,
        land,
        first,
        skip,
        now_ms,
        since,
        false,
        last_sale,
        Some(SoldBudget::rows(total / 2)),
    );
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_all(conn)
        .await?;
    // Empty: a part missed its window within the budget, or the window is
    // past every candidate. Either is read again, sorted whole.
    Ok((!rows.is_empty()).then_some(rows))
}

fn network_of(s: &str) -> Network {
    if s == "matic" {
        Network::Matic
    } else {
        Network::Ethereum
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// One page row as the reader's wire result.
fn row_to_result(
    r: &sqlx::postgres::PgRow,
    estates: &std::collections::HashMap<String, Vec<EstateParcel>>,
    land_image_base: &str,
    catalogue: Catalogue,
) -> NftResult {
    let network = network_of(&r.get::<String, _>("network"));
    let chain_id = super::wire::ChainId::try_from(
        super::casts::to_u64(catalogue.chain_id(network.graph().into())).unwrap_or(0),
    )
    .expect("supported NFT catalogue chain");
    let category: String = r.get("category");
    let contract: String = r.get("contract_address");
    let token_id: String = r.get("token_text");
    let name: Option<String> = r.get("name");
    let description: Option<String> = r.get("description");
    let data = match category.as_str() {
        "parcel" => NftData::Parcel {
            parcel: ParcelData {
                x: r.get::<Option<i32>, _>("x")
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                y: r.get::<Option<i32>, _>("y")
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                description: description.clone(),
                estate: r
                    .get::<Option<String>, _>("parcel_estate_id")
                    .map(|id| ParcelEstate {
                        name: r
                            .get::<Option<String>, _>("parcel_estate_name")
                            .unwrap_or_else(|| capitalize("estate")),
                        token_id: id,
                    }),
            },
        },
        "estate" => NftData::Estate {
            estate: EstateData {
                size: r
                    .get::<Option<i32>, _>("estate_size")
                    .map(i64::from)
                    .unwrap_or_else(|| {
                        i64::try_from(estates.get(&token_id).map_or(0, Vec::len))
                            .expect("estate membership fits in a PostgreSQL count")
                    }),
                description: description.clone(),
                parcels: estates.get(&token_id).cloned().unwrap_or_default(),
            },
        },
        "ens" => NftData::Ens {
            ens: EnsData {
                subdomain: name.clone().unwrap_or_default(),
            },
        },
        "emote" => NftData::Emote {
            emote: EmoteData {
                body_shapes: r
                    .get::<Option<Vec<String>>, _>("body_shapes")
                    .unwrap_or_default(),
                category: r
                    .get::<Option<String>, _>("item_category")
                    .unwrap_or_default(),
                description: description.clone().unwrap_or_default(),
                rarity: r.get::<Option<String>, _>("rarity").unwrap_or_default(),
                r#loop: r.get::<Option<bool>, _>("emote_loop").unwrap_or(false),
                has_sound: r.get::<Option<bool>, _>("emote_has_sound").unwrap_or(false),
                has_geometry: r
                    .get::<Option<bool>, _>("emote_has_geometry")
                    .unwrap_or(false),
                outcome_type: r.get("emote_outcome_type"),
            },
        },
        _ => NftData::Wearable {
            wearable: WearableData {
                body_shapes: r
                    .get::<Option<Vec<String>>, _>("body_shapes")
                    .unwrap_or_default(),
                category: r
                    .get::<Option<String>, _>("item_category")
                    .unwrap_or_default(),
                description: description.clone().unwrap_or_default(),
                rarity: r.get::<Option<String>, _>("rarity").unwrap_or_default(),
                is_smart: r.get::<Option<bool>, _>("is_smart").unwrap_or(false),
            },
        },
    };
    let owner: String = r.get::<Option<String>, _>("owner").unwrap_or_default();
    let order = r.get::<Option<String>, _>("order_id").map(|id| Order {
        id,
        marketplace_address: r
            .get::<Option<String>, _>("order_marketplace")
            .unwrap_or_default(),
        contract_address: contract.clone(),
        token_id: Some(token_id.clone()),
        owner: owner.clone(),
        buyer: None,
        price: r
            .get::<Option<String>, _>("legacy_price_text")
            .unwrap_or_default(),
        status: "open".to_string(),
        expires_at: r.get::<Option<i64>, _>("legacy_expires_at").unwrap_or(0),
        created_at: r.get::<Option<i64>, _>("legacy_created_at").unwrap_or(0) * 1000,
        updated_at: r.get::<Option<i64>, _>("legacy_updated_at").unwrap_or(0) * 1000,
        network,
        chain_id,
        issued_id: r.get("issued_text"),
        trade_id: Some(String::new()),
        payee: None,
    });
    let nft = Nft {
        active_order_id: order.as_ref().map(|o| o.id.clone()),
        category: category.clone(),
        chain_id,
        contract_address: contract.clone(),
        created_at: r.get::<i64, _>("created_at") * 1000,
        data,
        id: format!("{contract}-{token_id}"),
        image: land_image_url(
            land_image_base,
            &category,
            fix_urn(&r.get::<String, _>("image")),
        ),
        issued_id: r.get("issued_text"),
        item_id: r.get("item_text"),
        name: name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| capitalize(&category)),
        network,
        open_rental_id: None,
        owner,
        token_id: token_id.clone(),
        sold_at: r.get::<Option<i64>, _>("sold_at").unwrap_or(0) * 1000,
        updated_at: r.get::<i64, _>("updated_at") * 1000,
        url: format!("/contracts/{contract}/tokens/{token_id}"),
        urn: r.get::<Option<String>, _>("urn").map(|u| fix_urn(&u)),
    };
    NftResult {
        nft,
        order,
        rental: None,
    }
}

/// The member parcels of the page's estates, in one statement.
pub(super) async fn estate_parcels(
    conn: &mut PgConnection,
    estate_ids: &[String],
) -> Result<std::collections::HashMap<String, Vec<EstateParcel>>, sqlx::Error> {
    let mut out: std::collections::HashMap<String, Vec<EstateParcel>> =
        std::collections::HashMap::new();
    if estate_ids.is_empty() {
        return Ok(out);
    }
    let rows = sqlx::query(
        "SELECT el.estate_token_id::text AS estate, land_authz.token_x(el.land_token_id) AS x, land_authz.token_y(el.land_token_id) AS y \
         FROM land_authz.estate_land el WHERE el.estate_token_id = ANY($1::numeric[]) ORDER BY el.estate_token_id, x, y",
    )
    .bind(estate_ids)
    .fetch_all(conn)
    .await?;
    for r in rows {
        out.entry(r.get("estate")).or_default().push(EstateParcel {
            x: r.get("x"),
            y: r.get("y"),
        });
    }
    Ok(out)
}

/// Listing filters need the rows acknowledged by the source publications.
/// LAND ownership comes from the already admitted land-authz snapshot.
async fn require_listing_sources(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    f: &NftFilters,
    sources: Sources,
    now: chrono::DateTime<Utc>,
) -> Result<(), Response> {
    let nets = page_networks(f, sources);
    let collection_nets = if sources.collections {
        collection_networks(f)
    } else {
        Vec::new()
    };
    for &net in &nets {
        let nft_ownership =
            collection_nets.contains(&net) || (sources.names && net == ChainNet::Ethereum);
        let projections: &[&str] = if nft_ownership { &["nft"] } else { &[] };
        if !super::orders::listing_rows_published_on(
            conn,
            net,
            super::orders::BookRoute::Nfts,
            projections,
            Some("nft_order"),
        )
        .await
        .map_err(index_read_error)?
        {
            return Err(owned_items::not_ready(&format!(
                "the {} nft index has not published the listing rows",
                net.db_name()
            )));
        }
    }
    super::trades::ready_checked_for_networks_on(state, conn, &nets, now)
        .await
        .map(|_| ())
        .map_err(|error| error.into_response(index_read_error))
}

pub(super) async fn land_page_snapshot(
    state: &MarketplaceState,
    f: &NftFilters,
    sources: Sources,
    now: chrono::DateTime<Utc>,
) -> Result<ReadConn, Response> {
    let mut conn = read_conn(state, f, sources).await?;
    if sources.land && state.settings.catalogue() == Catalogue::Testnet {
        super::rentals::require_sepolia_listings(&mut conn).await?;
    }
    if needs_orders(f) {
        require_listing_sources(state, &mut conn, f, sources, now).await?;
    }
    Ok(conn)
}

const OPTIONAL_LAND_READ_FAILURES: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_nft_optional_land_read_failures_total",
    "Optional LAND snapshot read failures on mixed NFT pages, by network.",
    Some(dcl_metrics::Unit::Count),
    &["network"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[OPTIONAL_LAND_READ_FAILURES.descriptor];

/// A mixed reader keeps its original snapshot when an optional LAND check
/// fails, including when PostgreSQL has aborted the statement.
async fn optional_land_on(conn: &mut PgConnection, land: LandNetwork) -> Result<bool, Response> {
    let mut optional = sqlx::Connection::begin(conn)
        .await
        .map_err(index_read_error)?;
    match crate::land_authz::indexer::cursor_observed(&mut *optional, land.network).await {
        Ok(observation) => {
            optional.commit().await.map_err(index_read_error)?;
            Ok(observation.is_some_and(|publication| {
                crate::land_authz::indexer::observation_ready(
                    &publication,
                    land.land_registry,
                    land.estate_registry,
                )
            }))
        }
        Err(error) => {
            optional.rollback().await.map_err(index_read_error)?;
            OPTIONAL_LAND_READ_FAILURES
                .handle([land.network])
                .increment(1);
            tracing::debug!(%error, "cannot read the optional LAND publication for the NFT page");
            Ok(false)
        }
    }
}

/// `/v1/nfts` from the indexes: the page over the `first + skip` window and
/// its total (exact up to [`MAX_WINDOW`]).
pub(super) async fn indexed_page(
    state: &MarketplaceState,
    f: &NftFilters,
    first: i64,
    skip: i64,
    now: chrono::DateTime<Utc>,
) -> Result<(Vec<NftResult>, i64, ReadConn), Response> {
    if first.saturating_add(skip) > MAX_WINDOW {
        return Err(
            ApiError::bad_request(format!("first + skip may not exceed {MAX_WINDOW}"))
                .into_response(),
        );
    }
    let (mut conn, sources) = indexed_sources(state, f, now).await?;
    let (data, total) = list_page_on(state, f, first, skip, sources, &mut conn, now).await?;
    Ok((data, total, conn))
}

pub(super) async fn indexed_sources(
    state: &MarketplaceState,
    f: &NftFilters,
    now: chrono::DateTime<Utc>,
) -> Result<(ReadConn, Sources), Response> {
    let mut sources = sources_for(f);
    if f.category.is_none()
        && f.contract_addresses
            .iter()
            .any(|addr| addr.eq_ignore_ascii_case(state.settings.catalogue().registrar()))
    {
        sources.names = true;
        sources.collections = f
            .contract_addresses
            .iter()
            .any(|addr| !addr.eq_ignore_ascii_case(state.settings.catalogue().registrar()));
    }
    // The page and optional source decisions use one publication snapshot.
    let land = state.land_network();
    let mut conn = match open_read_conn(state, f, sources).await {
        Ok(conn) => conn,
        Err(ReadConnError::LandUnavailable) => {
            // Preserve the NFT refusal first when both are unavailable.
            require_ready(state, f, sources).await?;
            return Err(land_unavailable());
        }
        Err(ReadConnError::NftUnavailable(source, m)) => return Err(unavailable(source, &m)),
        Err(ReadConnError::Pool(e)) => {
            tracing::warn!(error = %e, "cannot open the NFT index snapshot");
            return Err(owned_items::not_ready("the nft index state cannot be read"));
        }
    };
    if super::nfts::merges_land(f) {
        // This mixed shape already admitted the Ethereum NFT publication
        // for collections, which also supplies the NAME ownership rows.
        sources.names = true;
        if let Some(land) = land {
            sources.land = optional_land_on(&mut conn, land).await?;
        }
    }
    if needs_orders(f) {
        require_listing_sources(state, &mut conn, f, sources, now).await?;
    }
    Ok((conn, sources))
}

pub(super) async fn list_page_on(
    state: &MarketplaceState,
    f: &NftFilters,
    first: i64,
    skip: i64,
    sources: Sources,
    conn: &mut PgConnection,
    now: chrono::DateTime<Utc>,
) -> Result<(Vec<NftResult>, i64), Response> {
    // The latest sales of a network whose sales publication is valid on
    // this read's snapshot; elsewhere `sold_at` keeps the legacy orders.
    // Only the networks the page can return are checked.
    let nets = admitted_last_sales(conn, &page_networks(f, sources), now).await?;
    list_page_at(
        state,
        f,
        first,
        skip,
        sources,
        conn,
        now,
        LastSale::of(&nets),
    )
    .await
}

/// The networks of `nets` whose latest sales a read on `conn` takes at
/// `now`; a check that cannot run is the read's error.
async fn admitted_last_sales(
    conn: &mut PgConnection,
    nets: &[ChainNet],
    now: chrono::DateTime<Utc>,
) -> Result<Vec<ChainNet>, Response> {
    super::sale_fold::last_sale_networks(conn, nets, now)
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "cannot read the sales publication for the nfts' latest sales");
            ApiError::internal("cannot read the sales publication").into_response()
        })
}

/// [`list_page_on`] at the request clock `now`, with the latest sales
/// already admitted on `conn`.
#[allow(
    clippy::too_many_arguments,
    reason = "the page's inputs, its clock and its admitted latest sales"
)]
pub(super) async fn list_page_at(
    state: &MarketplaceState,
    f: &NftFilters,
    first: i64,
    skip: i64,
    sources: Sources,
    conn: &mut PgConnection,
    now: chrono::DateTime<Utc>,
    last_sale: LastSale,
) -> Result<(Vec<NftResult>, i64), Response> {
    let land = state.land_network();
    let now_ms = now.timestamp_millis();
    let large_owner = match &f.owner {
        Some(owner) if sorts_on_orders(f) && !on_sale_only(f) => {
            holds_many(conn, owner).await.map_err(index_read_error)?
        }
        _ => false,
    };
    let since = super::trades::mirrored_since(&state.settings, now.naive_utc());
    // The LAND page's recently listed, cheapest and newest reads, from the
    // stored offers while the gate holds on this snapshot (`land_listing`).
    let offers =
        match land_listing_network(f, sources, land).filter(|_| land_listing_sorts(f.sort_by)) {
            Some(net) => super::land_listing::gate(conn, net, land_listing_clock(now_ms))
                .await
                .map_err(index_read_error)?
                .is_none()
                .then_some(net),
            None => None,
        };
    let projected = if f.account_generation.is_some() {
        account_page(conn, f, sources, land, (first, skip), now, since, last_sale)
            .await
            .map_err(index_read_error)?
    } else {
        None
    };
    // Held to the end of the read, which counts and logs it.
    let _signers = (f.account_generation.is_some() && projected.is_none())
        .then(|| super::account_listing::Fallback("signers", "listed", std::time::Instant::now()));
    let (rows, total) = if let Some(page) = projected {
        page
    } else if let Some(net) = offers {
        let (sql, args) = build_land_listing_page(f, net, first, skip, now_ms, since, last_sale);
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(&mut *conn)
            .await
            .map_err(index_read_error)?;
        let total: i64 = rows
            .first()
            .map(|r| r.get("on_sale_capped_total"))
            .unwrap_or_default();
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|r| r.get::<Option<String>, _>("contract_address").is_some())
            .collect();
        (rows, total)
    } else if on_sale_only(f) {
        // Page and total in one statement, each row with the total; an
        // empty page is one row without a token. A small owner's Polygon
        // collection items are read from that owner's tokens.
        let own_tokens = small_owner_on_sale(conn, f, sources)
            .await
            .map_err(index_read_error)?;
        let (sql, args) = build_nfts_on_sale(
            f, sources, land, first, skip, now_ms, since, last_sale, own_tokens,
        );
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(&mut *conn)
            .await
            .map_err(index_read_error)?;
        let total: i64 = rows
            .first()
            .map(|r| r.get("on_sale_capped_total"))
            .unwrap_or_default();
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|r| r.get::<Option<String>, _>("contract_address").is_some())
            .collect();
        (rows, total)
    } else if let Some((shape, land, counts)) = ranked_land(conn, f, sources, land).await? {
        // The LAND page's default read, from the maintained rank: the keys
        // of the page alone, and the totals the folds keep.
        let (sql, args) =
            build_ranked_land_page(f, shape, land, first, skip, now_ms, since, last_sale);
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(&mut *conn)
            .await
            .map_err(index_read_error)?;
        (rows, shape.total(counts))
    } else {
        // The capped total first: the recently sold page walks its sources
        // only when it says the walk may pay. All read one snapshot.
        let (total_sql, total_args) = build_nfts_total(f, sources, land, now_ms, since);
        let total: i64 = crate::db::read_scope::named(
            "nfts.total",
            sqlx::query_scalar_with(sqlx::AssertSqlSafe(total_sql), total_args)
                .fetch_one(&mut *conn),
        )
        .await
        .map_err(index_read_error)?;
        let walked = walked_page(
            conn, f, sources, land, first, skip, now_ms, since, last_sale, total,
        )
        .await
        .map_err(index_read_error)?;
        let rows = match walked {
            Some(rows) => rows,
            None => {
                let (page_sql, page_args) = build_nfts_page(
                    f,
                    sources,
                    land,
                    first,
                    skip,
                    now_ms,
                    since,
                    large_owner,
                    last_sale,
                    None,
                );
                // An owner-first page is planned for its owner on every
                // request ([`reads_owner_first`]). The page is fenced exactly
                // when that predicate holds: pinned over the route's shapes by
                // `an_owners_page_by_mint_name_or_latest_sale_reads_the_owners_tokens_first`.
                crate::db::read_scope::named(
                    "nfts.page",
                    sqlx::query_with(sqlx::AssertSqlSafe(page_sql), page_args)
                        .persistent(!reads_owner_first(f, sources))
                        .fetch_all(&mut *conn),
                )
                .await
                .map_err(index_read_error)?
            }
        };
        (rows, total)
    };
    let estates: Vec<String> = rows
        .iter()
        .filter(|r| r.get::<String, _>("category") == "estate")
        .map(|r| r.get::<String, _>("token_text"))
        .collect();
    let parcels = estate_parcels(conn, &estates)
        .await
        .map_err(index_read_error)?;
    Ok((
        rows.iter()
            .map(|r| {
                row_to_result(
                    r,
                    &parcels,
                    &state.settings.land_image_base_url,
                    state.settings.catalogue(),
                )
            })
            .collect(),
        total.min(MAX_WINDOW),
    ))
}

/// `nft_prices` reads every match on sale.
fn on_sale(f: &NftFilters) -> NftFilters {
    NftFilters {
        is_on_sale: Some(true),
        sort_by: None,
        ..f.clone()
    }
}

/// The sources `nft_prices` reads (the indexes, and the trades mirror for
/// its order legs), preserving the missing-source response order.
pub async fn require_prices_sources(
    state: &MarketplaceState,
    f: &NftFilters,
) -> Result<(), Response> {
    let f = on_sale(f);
    require_sources(state, &f, sources_for(&f)).await
}

/// The snapshot and clock for the NFT price histogram.
pub(crate) struct PricesRead {
    conn: ReadConn,
    now: chrono::DateTime<Utc>,
}

impl PricesRead {
    pub(super) async fn trades_ready(&mut self, state: &MarketplaceState) -> Result<(), Response> {
        super::trades::ready_on(state, &mut self.conn, self.now).await?;
        Ok(())
    }
}

/// Opens [`PricesRead`] for `f`, checking its sources on the snapshot. If
/// one stopped being ready after [`require_prices_sources`], the error is
/// the one [`nft_prices`] gives.
pub(crate) async fn prices_read(
    state: &MarketplaceState,
    f: &NftFilters,
) -> Result<PricesRead, String> {
    let f = on_sale(f);
    let sources = sources_for(&f);
    let conn = open_read_conn(state, &f, sources)
        .await
        .map_err(|e| match e {
            ReadConnError::LandUnavailable => NFT_PRICES_LAND_UNAVAILABLE.to_string(),
            ReadConnError::NftUnavailable(source, m) => nft_prices_not_ready_error(source, &m),
            ReadConnError::Pool(e) => {
                if crate::db::read_scope::observe(&e) {
                    NFT_PRICES_TIMED_OUT.to_string()
                } else {
                    format!("acquiring a connection for the nft prices: {e}")
                }
            }
        })?;
    Ok(PricesRead {
        conn,
        now: Utc::now(),
    })
}

/// The nft leg of `/v1/prices`: the order price of every nft on sale that
/// matches (upstream reads the nfts query with `isOnSale` for LAND, estates
/// and names); `category` narrows the sources as `/v1/nfts` does. Read
/// only after [`require_prices_sources`]; if the LAND index stops being
/// ready meanwhile, the error is [`NFT_PRICES_LAND_UNAVAILABLE`].
#[cfg(test)]
pub async fn nft_prices(state: &MarketplaceState, f: &NftFilters) -> Result<Histogram, String> {
    let mut read = prices_read(state, f).await?;
    nft_prices_on(&mut read, state, f).await
}

/// [`nft_prices`] on the read [`prices_read`] opened.
pub(crate) async fn nft_prices_on(
    read: &mut PricesRead,
    state: &MarketplaceState,
    f: &NftFilters,
) -> Result<Histogram, String> {
    let f = on_sale(f);
    let sources = sources_for(&f);
    let land = state.land_network();
    let conn: &mut PgConnection = &mut read.conn;
    let read_error = |e: sqlx::Error| {
        if crate::db::read_scope::observe(&e) {
            NFT_PRICES_TIMED_OUT.to_string()
        } else {
            e.to_string()
        }
    };
    let now_ms = read.now.timestamp_millis();
    if let Some(net) = land_listing_network(&f, sources, land)
        && super::land_listing::gate(conn, net, land_listing_clock(now_ms))
            .await
            .map_err(read_error)?
            .is_none()
    {
        // The stored offers' winners (`land_listing`), one price per token.
        let since = super::trades::mirrored_since(&state.settings, read.now.naive_utc());
        let (sql, args) = build_land_listing_prices(&f, net, now_ms, since);
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(&mut *conn)
            .await
            .map_err(read_error)?;
        return Ok(consolidate(
            rows.iter()
                .filter_map(|r| r.get::<Option<String>, _>("price")),
        ));
    }
    let mut b = Builder::new();
    let (prefix, legs, _) = candidate_legs(
        &mut b,
        &f,
        sources,
        land,
        read.now.timestamp_millis(),
        super::trades::mirrored_since(&state.settings, read.now.naive_utc()),
        Candidates::ListedWhenFiltered,
        needs_orders(&f),
        LastSale::default(),
        SoldPart::Whole,
    );
    let mut wheres = Vec::new();
    push_filters(&mut b, &f, &mut wheres);
    let where_sql = format!("WHERE {}", wheres.join(" AND "));
    let prices: Vec<String> = legs
        .iter()
        .map(|leg| format!("(SELECT c.order_price::text AS price FROM ({leg}) c {where_sql})"))
        .collect();
    b.push(&format!(
        "WITH {prefix}listed AS ({}) SELECT price FROM listed",
        prices.join(" UNION ALL ")
    ));
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(b.sql), b.args)
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| {
            if crate::db::read_scope::observe(&e) {
                NFT_PRICES_TIMED_OUT.to_string()
            } else {
                e.to_string()
            }
        })?;
    Ok(consolidate(
        rows.iter()
            .filter_map(|r| r.get::<Option<String>, _>("price")),
    ))
}

/// `/v1/stats/estate/size`: the sizes of the newest 100 estates that match
/// (the old port's bound), tallied.
pub async fn estate_sizes(state: &MarketplaceState, f: &NftFilters) -> Result<Histogram, Response> {
    let f = NftFilters {
        category: Some(NftCategory::Estate),
        sort_by: Some(NftSortBy::Newest),
        ..f.clone()
    };
    let sources = Sources {
        land: true,
        ..Default::default()
    };
    require_sources(state, &f, sources).await?;
    let land = state.land_network();
    let mut conn = read_conn(state, &f, sources).await?;
    let mut b = Builder::new();
    let ctes = build_candidates(
        &mut b,
        &f,
        sources,
        land,
        Utc::now().timestamp_millis(),
        trades_since(state),
    );
    let mut wheres = Vec::new();
    push_filters(&mut b, &f, &mut wheres);
    b.push(&format!(
        "{ctes} SELECT c.estate_size FROM listed c WHERE {} {} LIMIT 100",
        wheres.join(" AND "),
        sort_sql(f.sort_by)
    ));
    let sizes: Vec<Option<i32>> = sqlx::query_scalar_with(sqlx::AssertSqlSafe(b.sql), b.args)
        .fetch_all(&mut *conn)
        .await
        .map_err(index_read_error)?;
    Ok(consolidate(
        sizes.into_iter().flatten().map(|s| s.to_string()),
    ))
}

/// What a trade notification says about one nft.
#[derive(Clone, Debug, Default)]
pub struct AssetDescription {
    pub owner: String,
    pub image: String,
    pub category: String,
    pub rarity: Option<String>,
    pub name: Option<String>,
}

fn describe(r: &sqlx::postgres::PgRow, land_image_base: &str) -> AssetDescription {
    AssetDescription {
        owner: r.get::<Option<String>, _>("owner").unwrap_or_default(),
        image: land_image_url(
            land_image_base,
            &r.get::<String, _>("category"),
            r.get::<Option<String>, _>("image").unwrap_or_default(),
        ),
        category: r.get("category"),
        rarity: r.get("rarity"),
        name: r.get("name"),
    }
}

/// The source SQL that describes `contract`'s tokens; a LAND or estate
/// registry of any network reads that network's rows.
fn source_of(net: ChainNet, contract: &str, chain_id: i64) -> String {
    let (catalogue, registry) = registry_of(net, contract, chain_id);
    match registry {
        Some(Registry::Land(land)) => land_source(
            Some(land),
            false,
            false,
            LastSale::default(),
            SoldPart::Whole,
            LandRights::All,
        ),
        Some(Registry::Names) => names_source(catalogue, LastSale::default(), SoldPart::Whole),
        None => collection_source(net, catalogue, LastSale::default(), SoldPart::Whole),
    }
}

/// A registry whose tokens another source than the catalogue describes.
enum Registry {
    Land(LandNetwork),
    Names,
}

/// The catalogue `chain_id` names on `net`, and the registry `contract` is
/// on it, if it is one: a LAND registry or the NAME registrar.
fn registry_of(net: ChainNet, contract: &str, chain_id: i64) -> (Catalogue, Option<Registry>) {
    let catalogue = if chain_id == net.testnet_chain_id() {
        Catalogue::Testnet
    } else {
        Catalogue::Mainnet
    };
    if net == ChainNet::Ethereum {
        if let Some(land) = land_network_of_registry(contract)
            && Catalogue::from_land(land) == catalogue
        {
            return (catalogue, Some(Registry::Land(land)));
        }
        if contract == catalogue.registrar() {
            return (catalogue, Some(Registry::Names));
        }
    }
    (catalogue, None)
}

/// Whether the catalogue (`shop.collections`, `shop.items`) describes
/// `contract`'s tokens on `net`, as [`asset_metas`] reads them: every
/// contract but the LAND registries and the NAME registrar.
pub(crate) fn described_by_catalogue(net: ChainNet, contract: &str, chain_id: i64) -> bool {
    registry_of(net, &contract.to_ascii_lowercase(), chain_id)
        .1
        .is_none()
}

/// [`asset_meta`] of many `(contract, token_id)` at once, one query per
/// source, keyed as asked; non-numeric token ids describe nothing.
pub async fn asset_metas(
    conn: &mut sqlx::PgConnection,
    land_image_base: &str,
    network: &str,
    chain_id: i64,
    keys: &[(String, String)],
) -> Result<HashMap<(String, String), AssetDescription>, sqlx::Error> {
    let net = ChainNet::parse(network).unwrap_or(ChainNet::Matic);
    let mut groups: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    for (contract, token) in keys {
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let g = groups
            .entry(source_of(net, &contract.to_ascii_lowercase(), chain_id))
            .or_default();
        g.0.push(contract.clone());
        g.1.push(token.clone());
    }
    let mut out = HashMap::new();
    for (sources, (contracts, tokens)) in groups {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT u.contract, u.token, c.owner, c.image, c.category, c.rarity, c.name \
             FROM UNNEST($1::text[], $2::text[]) AS u(contract, token) \
             CROSS JOIN LATERAL (SELECT owner, image, category, rarity, name FROM ({sources}) c \
                 WHERE c.contract_address = lower(u.contract) AND c.token_id = u.token::numeric LIMIT 1) c"
        )))
        .bind(&contracts)
        .bind(&tokens)
        .fetch_all(&mut *conn)
        .await?;
        for r in &rows {
            out.insert(
                (r.get("contract"), r.get("token")),
                describe(r, land_image_base),
            );
        }
    }
    Ok(out)
}

/// One nft's description from the indexes (collections, names, LAND);
/// `None` when no index row names it.
pub async fn asset_meta<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    land_image_base: &str,
    network: &str,
    chain_id: i64,
    contract: &str,
    token_id: &str,
) -> Result<Option<AssetDescription>, sqlx::Error> {
    let net = ChainNet::parse(network).unwrap_or(ChainNet::Matic);
    let contract = contract.to_ascii_lowercase();
    let sources = source_of(net, &contract, chain_id);
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT owner, image, category, rarity, name FROM ({sources}) c WHERE c.contract_address = $1 AND c.token_id = $2::numeric LIMIT 1"
    )))
    .bind(&contract)
    .bind(token_id)
    .fetch_optional(conn)
    .await?;
    Ok(row.map(|r| describe(&r, land_image_base)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_authz::{ESTATE_REGISTRY_MAINNET, LAND_MAINNET, LAND_REGISTRY_MAINNET};
    use crate::market::nfts::parse_filters;

    /// A read connection carries the statement bound; a statement cancelled
    /// by it answers the 503 naming it, any other failure a 500; an owner
    /// counts as large past [`LARGE_OWNER_TOKENS`] tokens.
    #[tokio::test]
    async fn reads_are_bounded_and_large_owners_are_counted() {
        let Some(own) = crate::market::tests::support::OwnDb::create("read_bound").await else {
            return;
        };
        let pool = own.pool.clone();
        let node = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        let mut conn = open_read_conn(&node, &NftFilters::default(), Sources::default())
            .await
            .unwrap_or_else(|_| panic!("a read of no source opens"));
        let bound: String = sqlx::query_scalar("SELECT current_setting('statement_timeout')")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(bound, format!("{}s", READ_STATEMENT_TIMEOUT.as_secs()));

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SELECT set_config('statement_timeout', '20ms', true)")
            .execute(&mut *tx)
            .await
            .unwrap();
        let cancelled = sqlx::query("SELECT pg_sleep(1)")
            .execute(&mut *tx)
            .await
            .unwrap_err();
        tx.rollback().await.unwrap();
        // One cut handed to two requests: each answers the same 503.
        let shared = std::sync::Arc::new(cancelled);
        let response = index_read_error(shared.clone());
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("statement bound"),
            "{body:?}"
        );
        let again = index_read_error(shared);
        assert_eq!(again.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        let again = axum::body::to_bytes(again.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(again, body);
        let failed = sqlx::query("SELECT 1 / 0")
            .execute(&pool)
            .await
            .unwrap_err();
        assert_eq!(
            index_read_error(failed).status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );

        let owner = "0x00000000000000000000000000000000000000aa";
        let insert = |n: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
                     SELECT 'matic', '0x00000000000000000000000000000000000000c1', g, $1, 1, g, 1, 1, 1, 0, 1 \
                     FROM generate_series((SELECT count(*) FROM shop.nft) + 1, (SELECT count(*) FROM shop.nft) + $2) g",
                )
                .bind(owner)
                .bind(n)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        let large = || {
            let pool = pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                holds_many(&mut conn, &owner.to_uppercase().replace("0X", "0x"))
                    .await
                    .unwrap()
            }
        };
        insert(LARGE_OWNER_TOKENS).await;
        assert!(!large().await, "exactly the bound is not large");
        insert(1).await;
        assert!(large().await, "one past the bound is large");
        drop(conn);
        own.drop().await;
    }

    /// A pool that never hands out a connection fails each read the same
    /// way through every error that carries the failure: the read's
    /// sanitized 500 and its error line (`ReadConnError`), the readiness
    /// check's not-ready envelope and its warn line (`owned_items::ReadError`),
    /// and the price leg's message. Each names the pool's own error.
    #[tokio::test]
    async fn a_pool_failure_answers_and_logs_alike_through_each_error_it_travels_in() {
        use crate::market::tests::support::{Logs, state_without_db, status_and_json};
        use axum::http::StatusCode;
        use serde_json::json;
        const POOL: &str = "pool timed out while waiting for an open connection";
        let state = state_without_db();
        let emotes = parse_filters(&pairs(&[("category", "emote")])).unwrap();
        let logs = Logs::capture();

        let Err(response) = read_conn(&state, &emotes, sources_for(&emotes)).await else {
            panic!("a pool that never connects opens no read");
        };
        assert_eq!(
            status_and_json(response).await,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "ok": false, "message": "database error" })
            )
        );
        let logged = logs.take();
        assert_eq!(logged.lines().count(), 1, "{logged}");
        assert!(
            logged.contains(&format!("marketplace query failed error={POOL}")),
            "{logged}"
        );

        let Err(response) = require_ready(&state, &emotes, sources_for(&emotes)).await else {
            panic!("a pool that never connects is not ready");
        };
        assert_eq!(
            status_and_json(response).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({
                    "error": "Service Unavailable",
                    "source": "nft-index",
                    "configure": "MARKETPLACE_NFT_INDEX_ENABLED",
                    "message": "the nft index state cannot be read",
                })
            )
        );
        let logged = logs.take();
        assert_eq!(logged.lines().count(), 1, "{logged}");
        assert!(
            logged.contains(&format!(
                "cannot read shop.chain_cursor; treating the nft index as not ready error={POOL}"
            )),
            "{logged}"
        );

        let Err(message) = prices_read(&state, &emotes).await else {
            panic!("a pool that never connects reads no prices");
        };
        assert_eq!(
            message,
            format!("acquiring a connection for the nft prices: {POOL}")
        );
        assert_eq!(logs.take(), "");
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn the_sources_follow_the_old_routing() {
        let f = |p: &[(&str, &str)]| sources_for(&parse_filters(&pairs(p)).unwrap());
        assert_eq!(
            f(&[("category", "parcel")]),
            Sources {
                land: true,
                ..Default::default()
            }
        );
        assert_eq!(
            f(&[("category", "ens")]),
            Sources {
                names: true,
                ..Default::default()
            }
        );
        assert_eq!(
            f(&[("isLand", "true")]),
            Sources {
                land: true,
                ..Default::default()
            }
        );
        assert_eq!(
            f(&[("search", "hat")]),
            Sources {
                collections: true,
                ..Default::default()
            }
        );
        assert_eq!(
            f(&[("category", "emote")]),
            Sources {
                collections: true,
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_page_binds_every_filter_and_reads_orders_only_when_asked() {
        let f = parse_filters(&pairs(&[
            ("search", "pirate hat"),
            ("owner", "0xAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCd"),
            ("itemRarity", "epic"),
            ("network", "MATIC"),
        ]))
        .unwrap();
        let ((page, _), (total, _)) = build_nfts_query(
            &f,
            sources_for(&f),
            None,
            100,
            6_000,
            1_700_000_000_000,
            None,
        );
        assert!(
            page.contains("c.name ILIKE")
                && page.contains("c.owner = $")
                && page.contains("c.rarity = ANY("),
            "{page}"
        );
        assert!(
            page.contains("n.network = 'matic'") && !page.contains("n.network = 'ethereum'"),
            "a network filter reads one collection source"
        );
        assert!(
            !page.contains("unified_trades"),
            "no order filter, no v3 leg"
        );
        assert!(
            page.contains("ORDER BY c.created_at DESC")
                && page.contains("LIMIT $")
                && page.contains("OFFSET $")
        );
        assert!(
            total.contains("SELECT count(*) FROM (SELECT 1 FROM listed c"),
            "{total}"
        );
        let on_sale = parse_filters(&pairs(&[
            ("category", "estate"),
            ("isOnSale", "true"),
            ("sortBy", "cheapest_parcel"),
        ]))
        .unwrap();
        let ((page, _), _) =
            build_nfts_query(&on_sale, sources_for(&on_sale), None, 10, 0, 1, None);
        assert!(
            page.contains("unified_trades")
                && page.contains("shop.nft_order o")
                && page.contains("c.order_price IS NOT NULL"),
            "{page}"
        );
        assert!(
            page.contains("land_authz.token_right tr") && page.contains("c.estate_size > 0"),
            "{page}"
        );
        assert!(page.contains("ORDER BY c.order_price ASC NULLS LAST"));
        // The NAME browse's price range: both bounds on the listing price, which reads the order legs.
        let names = parse_filters(&pairs(&[
            ("category", "ens"),
            ("minPrice", "1000"),
            ("maxPrice", "2000"),
            ("sortBy", "cheapest"),
        ]))
        .unwrap();
        let ((page, _), _) = build_nfts_query(&names, sources_for(&names), None, 10, 0, 1, None);
        assert!(
            page.contains("shop.nft_order o")
                && page.contains("c.order_price >= $")
                && page.contains("c.order_price <= $")
                && page.contains("ORDER BY c.order_price ASC NULLS LAST"),
            "{page}"
        );
    }

    /// Which legs read a token's v3 listing from its `on_sale` row and which
    /// keep the per-row lookup: a leg restricted to the listed tokens reads
    /// the row; the LAND leg (which restricts itself), the unlisted half of
    /// a split sort and an unrestricted read keep the lookup, and the
    /// listings are built once only where a leg reads them.
    #[test]
    fn restricted_legs_read_listings_from_on_sale_and_the_others_look_them_up() {
        const LOOKUP: &str =
            "LEFT JOIN LATERAL (SELECT u.amount_received, u.created_at FROM unified_trades u";
        const SEMI_JOIN: &str = "IN (SELECT network, contract_address, token_id FROM on_sale)";
        let query = |q: &[(&str, &str)]| {
            let f = parse_filters(&pairs(q)).unwrap();
            let ((page, _), (total, _)) =
                build_nfts_query(&f, sources_for(&f), None, 24, 0, 1, None);
            (page, total)
        };
        // The Polygon on-sale route: count and page read the row, built once.
        let (page, total) = query(&[("network", "MATIC"), ("isOnSale", "true")]);
        for sql in [&page, &total] {
            assert!(
                sql.contains("v3_listed AS MATERIALIZED (")
                    && sql.contains("on_sale AS MATERIALIZED (")
                    && sql.contains(ON_SALE_JOIN)
                    && sql.contains(ON_SALE_V3)
                    && !sql.contains(LOOKUP)
                    && !sql.contains(SEMI_JOIN),
                "{sql}"
            );
        }
        // The route's on-sale statement: page and total over one build.
        let f = parse_filters(&pairs(&[("network", "MATIC"), ("isOnSale", "true")])).unwrap();
        let (one, _) = build_nfts_on_sale(
            &f,
            sources_for(&f),
            None,
            24,
            0,
            1,
            None,
            LastSale::default(),
            false,
        );
        assert!(
            one.matches("v3_listed AS MATERIALIZED (").count() == 1
                && one.matches("on_sale AS MATERIALIZED (").count() == 1
                && one.matches(ON_SALE_JOIN).count() >= 2
                && one.contains(
                    "SELECT capped.n AS on_sale_capped_total, c.* FROM capped LEFT JOIN LATERAL ("
                )
                && !one.contains(LOOKUP),
            "{one}"
        );
        // A split sort: the listed half reads the row, the unlisted half in
        // the same statement looks the listing up in `unified_trades`.
        let (page, _) = query(&[("network", "MATIC"), ("sortBy", "cheapest")]);
        assert!(
            page.contains("unified_trades AS NOT MATERIALIZED (")
                && page.contains(ON_SALE_JOIN)
                && page.contains(ON_SALE_V3)
                && page.contains(LOOKUP),
            "{page}"
        );
        // An owner's page sorted by price is unrestricted: every leg looks
        // its listing up, and no `on_sale` is built.
        let (page, _) = query(&[
            ("network", "MATIC"),
            ("owner", "0xabcdefabcdefabcdefabcdefabcdefabcdefabcd"),
            ("sortBy", "cheapest"),
        ]);
        assert!(
            page.contains(LOOKUP) && !page.contains("on_sale") && !page.contains("v3_listed"),
            "{page}"
        );
        // LAND restricts itself to the Ethereum `on_sale` rows and keeps the
        // lookup.
        let (page, _) = query(&[("category", "estate"), ("isOnSale", "true")]);
        assert!(
            page.contains("FROM on_sale s WHERE s.network = 'ethereum'")
                && page.contains(LOOKUP)
                && !page.contains(ON_SALE_JOIN)
                && !page.contains(SEMI_JOIN),
            "{page}"
        );
    }

    /// Only an owner's read that looks each candidate's orders up (not for
    /// sale, or sorted by an order column without the on-sale filter) reads
    /// the owner's listings once (`owner_v3`) and probes its legacy order by
    /// key; every other read is built byte for byte as without the gate.
    #[test]
    fn only_an_owners_per_candidate_reads_take_the_owner_gate() {
        const GATE: &str = "owner_v3 AS MATERIALIZED (";
        const FENCE: &str = "AND o.seller = b.owner OFFSET 0) lo ON true";
        let owner = "0xAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCd";
        // The page and total as built, and the large owner's page, with the
        // gate on or off.
        let built = |q: &[(&str, &str)], gated: bool| {
            let _gate = owner_gate::gated(gated);
            let f = parse_filters(&pairs(q)).unwrap();
            let mut s = sources_for(&f);
            if crate::market::nfts::merges_land(&f) {
                s.names = true;
                s.land = true;
            }
            let land = Some(LAND_MAINNET);
            let ((page, _), (total, _)) = build_nfts_query(&f, s, land, 48, 0, 1, None);
            let (large, _) =
                build_nfts_page(&f, s, land, 48, 0, 1, None, true, LastSale::default(), None);
            let (listing, _) =
                build_land_listing_page(&f, LAND_MAINNET, 48, 0, 1, None, LastSale::default());
            [page, total, large, listing]
        };
        let unchanged: &[&[(&str, &str)]] = &[
            &[],
            &[("isOnSale", "false")],
            &[("sortBy", "cheapest")],
            &[("sortBy", "recently_listed"), ("category", "wearable")],
            &[("owner", owner)],
            &[("owner", owner), ("sortBy", "name")],
            &[("owner", owner), ("sortBy", "recently_sold")],
            &[("owner", owner), ("category", "ens")],
            &[("owner", owner), ("isOnSale", "true")],
            &[
                ("owner", owner),
                ("isOnSale", "true"),
                ("sortBy", "cheapest"),
            ],
            &[("owner", owner), ("minPrice", "1")],
            &[("owner", owner), ("isLand", "true"), ("isOnSale", "true")],
        ];
        for q in unchanged {
            let (on, off) = (built(q, true), built(q, false));
            for (on, off) in on.iter().zip(&off) {
                assert_eq!(on, off, "{q:?}");
                assert!(!on.contains(GATE) && !on.contains(FENCE), "{q:?}: {on}");
            }
        }
        // The not-for-sale page and total, and an order sort's page; the
        // projected LAND listing page is never per candidate.
        let changed: &[&[(&str, &str)]] = &[
            &[("owner", owner), ("isOnSale", "false")],
            &[("owner", owner), ("isOnSale", "false"), ("sortBy", "name")],
            &[("owner", owner), ("isOnSale", "false"), ("category", "ens")],
            &[("owner", owner), ("isOnSale", "false"), ("isLand", "true")],
            &[("owner", owner), ("sortBy", "recently_listed")],
            &[("owner", owner), ("sortBy", "cheapest"), ("isLand", "true")],
        ];
        for q in changed {
            let [page, _, large, listing] = built(q, true);
            let [page_off, _, large_off, listing_off] = built(q, false);
            for (on, off) in [(&page, &page_off), (&large, &large_off)] {
                assert!(on.contains(GATE) && on.contains(FENCE), "{q:?}: {on}");
                // The gate binds the owner lowercased, like the owner filter.
                assert!(!on.contains("0xAbCd"), "{q:?}");
                assert!(!off.contains(GATE) && !off.contains(FENCE), "{q:?}: {off}");
            }
            assert_eq!(listing, listing_off, "{q:?}");
            assert!(!listing.contains(GATE), "{q:?}");
        }
        let not_for_sale = |gated| built(&[("owner", owner), ("isOnSale", "false")], gated);
        let [_, total, ..] = not_for_sale(true);
        let [_, total_off, ..] = not_for_sale(false);
        assert!(total.contains(GATE) && total.contains(FENCE), "{total}");
        assert!(!total_off.contains(GATE), "{total_off}");
        // The route's on-sale read of a small owner's own Polygon tokens
        // looks each token's listing up, so it is gated; the read of the
        // listed tokens isn't.
        let f = parse_filters(&pairs(&[
            ("owner", owner),
            ("network", "MATIC"),
            ("isOnSale", "true"),
        ]))
        .unwrap();
        let s = sources_for(&f);
        assert!(reads_own_tokens(&f, s));
        for own in [true, false] {
            let on_sale = |gated| {
                let _gate = owner_gate::gated(gated);
                build_nfts_on_sale(&f, s, None, 24, 0, 1, None, LastSale::default(), own).0
            };
            let (on, off) = (on_sale(true), on_sale(false));
            assert_eq!(
                on.contains(GATE) && on.contains(FENCE),
                own,
                "own tokens {own}: {on}"
            );
            assert!(!off.contains(GATE), "{off}");
            if !own {
                assert_eq!(on, off);
            }
        }
    }

    /// Each row's columns as raw bytes, with its column name and type.
    fn raw_rows(rows: &[sqlx::postgres::PgRow]) -> Vec<Vec<(String, Option<Vec<u8>>)>> {
        use sqlx::{Column, ValueRef};
        rows.iter()
            .map(|row| {
                row.columns()
                    .iter()
                    .map(|column| {
                        let value = row.try_get_raw(column.ordinal()).unwrap();
                        let bytes = (!value.is_null()).then(|| value.as_bytes().unwrap().to_vec());
                        (column.name().to_owned(), bytes)
                    })
                    .collect()
            })
            .collect()
    }

    /// The owner reads' fixture, at the clock it returns: collection
    /// tokens of two owners on Polygon with an item and an emote, NAMEs,
    /// LAND and estates; open and expired legacy orders and listings, the
    /// owner's on tokens another wallet holds and a previous holder's on
    /// tokens the owner holds, a listing not yet effective, a token id with a
    /// leading zero, a mirrored listing two days old; the rentals venue
    /// holding two of the owner's parcels, one listed by the venue. The
    /// owner is [`OWNER_READS_OWNER`].
    async fn seed_owner_reads(pool: &sqlx::PgPool) -> (i64, chrono::NaiveDateTime) {
        let pool = pool.clone();
        let now = 1_700_000_000_000;
        let clock = chrono::DateTime::from_timestamp_millis(now)
            .unwrap()
            .naive_utc();
        crate::market::trade_events::tests::publish_cursors_at(&pool, Some(clock)).await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = OWNER_READS_OWNER;
        let b = "0x00000000000000000000000000000000000000bb";
        let venue = crate::rentals::index::RENTALS_MAINNET;
        let marketplace = "0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Pirates', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('matic', '{c}', 1, 137, 'emote_v1', 'urn:decentraland:matic:collections-v2:{c}:1', '{a}', 'rare', 1, 9, 1, 5, 'i', 'Dance', 'dance', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', '{c}', g, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, g % 2, g, g, 100 + g / 3, g, 0, 100 + g, CASE WHEN g % 4 = 0 THEN 500 + g END \
             FROM generate_series(1, 12) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '{DCL_REGISTRAR}', 1000 + g, '{a}', 'name' || g, g, 101 + g / 2, g, 0, 101 + g FROM generate_series(1, 6) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('matic', '{c}', 2, 'o1', '{marketplace}', 'open', '{a}', 30, 4000000000000, 10, 10, 1, 0), \
                    ('matic', '{c}', 3, 'o2', '{marketplace}', 'open', '{a}', 10, 4000000000000, 11, 11, 1, 0), \
                    ('matic', '{c}', 4, 'o3', '{marketplace}', 'open', '{a}', 20, 4000000000000, 12, 12, 1, 0), \
                    ('matic', '{c}', 6, 'o8', '{marketplace}', 'open', '{a}', 22, 1600000000000, 12, 12, 1, 0), \
                    ('matic', '{c}', 12, 'o9', '{marketplace}', 'open', '{b}', 26, 4000000000000, 12, 12, 1, 0), \
                    ('ethereum', '{DCL_REGISTRAR}', 1002, 'o4', '{marketplace}', 'open', '{a}', 20, 4000000000000, 13, 13, 1, 0), \
                    ('ethereum', '{LAND_REGISTRY_MAINNET}', 2, 'o5', '{marketplace}', 'open', '{a}', 25, 4000000000000, 13, 13, 1, 0), \
                    ('ethereum', '{LAND_REGISTRY_MAINNET}', 5, 'o6', '{marketplace}', 'open', '{venue}', 15, 4000000000000, 14, 14, 1, 0), \
                    ('ethereum', '{ESTATE_REGISTRY_MAINNET}', 3, 'o7', '{marketplace}', 'open', '{b}', 40, 4000000000000, 15, 15, 1, 0); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             SELECT md5('t' || v.n)::uuid, 'MATIC', 137, 's' || v.n, 'h' || v.n, '{{}}', v.signer, 'public_nft_order', v.expires::timestamp, '2000-01-01', '{v3}', \
                    timestamp '2023-01-01' + make_interval(days => v.n) \
             FROM (VALUES (1, '{b}', '2100-01-01'), (2, '{b}', '2100-01-01'), (3, '{b}', '2100-01-01'), (4, '{a}', '2100-01-01'), \
                          (5, '{a}', '2100-01-01'), (6, '{a}', '2100-01-01'), (7, '{a}', '2100-01-01'), (8, '{a}', '2001-01-01'), \
                          (9, '{a}', '2100-01-01'), (10, '{b}', '2100-01-01')) v(n, signer, expires); \
             UPDATE shop.trades SET mirrored_from = 'gate-mirror', mirrored_at = timestamp '2023-11-12' WHERE id = md5('t9')::uuid; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             SELECT md5(d || n)::uuid, md5('t' || n)::uuid, d::shop.asset_direction_type, CASE d WHEN 'sent' THEN 3 ELSE 1 END, \
                    CASE d WHEN 'sent' THEN '{c}' ELSE '0xmana' END, '0x' \
             FROM generate_series(1, 10) n, (VALUES ('sent'), ('received')) x(d); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
             SELECT md5('sent' || v.n)::uuid, v.token FROM (VALUES (1, '5'), (2, '5'), (3, '6'), (4, '4'), (5, '010'), (6, '5'), (7, '8'), \
                                                               (8, '12'), (9, '2'), (10, '12')) v(n, token); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) \
             SELECT md5('received' || v.n)::uuid, v.price FROM (VALUES (1, 7), (2, 9), (3, 3), (4, 5), (5, 4), (6, 8), (7, 6), (8, 2), (9, 1), (10, 11)) v(n, price); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             VALUES (md5('t11')::uuid, 'ETHEREUM', 1, 's11', 'h11', '{{}}', '{venue}', 'public_nft_order', '2100-01-01', '2000-01-01', '{v3_eth}', '2023-02-01'); \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             VALUES (md5('sent11')::uuid, md5('t11')::uuid, 'sent', 3, '{LAND_REGISTRY_MAINNET}', '0x'), \
                    (md5('received11')::uuid, md5('t11')::uuid, 'received', 1, '0xmana', '0x'); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) VALUES (md5('sent11')::uuid, '5'); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('received11')::uuid, 13); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             VALUES (md5('t12')::uuid, 'MATIC', 137, 's12', 'h12', '{{}}', '{a}', 'public_nft_order', '2101-01-01', '2100-01-01', '{v3}', '2023-02-02'); \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             VALUES (md5('sent12')::uuid, md5('t12')::uuid, 'sent', 3, '{c}', '0x'), \
                    (md5('received12')::uuid, md5('t12')::uuid, 'received', 1, '0xmana', '0x'); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) VALUES (md5('sent12')::uuid, '10'); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('received12')::uuid, 14); \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             SELECT '{LAND_REGISTRY_MAINNET}', g, g, 0, CASE WHEN g >= 5 THEN '{venue}' ELSE '{a}' END, g, 0 FROM generate_series(1, 6) g; \
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
             SELECT '{ESTATE_REGISTRY_MAINNET}', g, '{b}', g, 1 FROM generate_series(3, 4) g; \
             INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (4, 3, 9, 0); \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             SELECT g, 0, 102 + g / 2, '{LAND_REGISTRY_MAINNET}', 'transfer', g, '{a}' FROM generate_series(1, 4) g",
            v3 = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0,
            v3_eth = crate::market::trade_events::marketplaces(ChainNet::Ethereum)[0].0,
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id)
             VALUES ('nft', 'matic', 0, 100, 100, 100, $1, true, 137)",
        )
        .bind(clock)
        .execute(&pool)
        .await
        .unwrap();
        // The LAND rights folded at the reads' clock: the venue's listing of
        // the lessor's LAND is backed by the venue's custody.
        sqlx::query(
            "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) \
             VALUES ($1, $2, $3, 100, 100, $4, true)",
        )
        .bind(LAND_MAINNET.network)
        .bind(LAND_REGISTRY_MAINNET)
        .bind(ESTATE_REGISTRY_MAINNET)
        .bind(clock)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block)
             SELECT id, lower(network), 'open', 0 FROM shop.trades",
        )
        .execute(&pool)
        .await
        .unwrap();
        crate::market::trade_listing::test_support::assert_matches_live_at(&pool, clock).await;
        (now, clock)
    }

    /// The owner of [`seed_owner_reads`].
    const OWNER_READS_OWNER: &str = "0x00000000000000000000000000000000000000aa";

    /// An owner's read that looks each candidate's orders up answers, page
    /// and total, row for row as without the owner gate (`owner_v3` and the
    /// legacy probe's fence), on one snapshot: with the listing legs off and
    /// on, with no trades floor and with one, for a small and a large owner's
    /// page. The states: the owner's open legacy orders and live listings;
    /// the owner's legacy order and listing on tokens another wallet holds;
    /// an expired listing and an expired legacy order; a previous holder's
    /// legacy order and listing on tokens the owner now holds; a listing with
    /// a leading zero in its token id; a mirrored listing behind the floor; a
    /// lessor's LAND the rentals venue holds, with and without the venue's
    /// order; NAMEs, LAND and estates; the owner named in mixed case.
    #[tokio::test]
    async fn the_owner_gate_reads_what_the_per_candidate_lookup_reads() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftgate").await else {
            return;
        };
        let pool = own.pool.clone();
        let (now, clock) = seed_owner_reads(&pool).await;
        let a = OWNER_READS_OWNER;
        let land = Some(LAND_MAINNET);
        let owner = a.to_uppercase().replacen("0X", "0x", 1);
        let floor = Some(clock - chrono::Duration::days(1));
        let lessor_land = vec![
            format!("{LAND_REGISTRY_MAINNET}-5"),
            format!("{LAND_REGISTRY_MAINNET}-6"),
        ];
        let (mut compared, mut gated_reads, mut v3_priced, mut legacy_priced) = (0, 0, 0, 0);
        let (mut venue_listed, mut not_yet_effective, mut own_tokens_compared) = (0, 0, 0);
        for legs in [false, true] {
            let _legs = crate::market::trade_listing::test_support::reads_on(legs);
            for since in [None, floor] {
                let mut tx = pool.begin().await.unwrap();
                sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                for (base, lessor) in [
                    (vec![], false),
                    (vec![], true),
                    (vec![("category", "wearable")], false),
                    (vec![("category", "emote")], false),
                    (vec![("category", "ens")], false),
                    (vec![("isLand", "true")], false),
                    (vec![("isLand", "true")], true),
                    (vec![("network", "MATIC")], false),
                    (vec![("network", "MATIC"), ("category", "wearable")], false),
                ] {
                    for on_sale in [None, Some("false"), Some("true")] {
                        for sort in [
                            "newest",
                            "name",
                            "recently_listed",
                            "recently_sold",
                            "cheapest",
                        ] {
                            let mut q = base.clone();
                            q.push(("owner", owner.as_str()));
                            q.push(("sortBy", sort));
                            if let Some(on_sale) = on_sale {
                                q.push(("isOnSale", on_sale));
                            }
                            let mut f = parse_filters(&pairs(&q)).unwrap();
                            if lessor {
                                f.unclaimed_land = lessor_land.clone();
                            }
                            let mut s = sources_for(&f);
                            if crate::market::nfts::merges_land(&f) {
                                s.names = true;
                                s.land = true;
                            }
                            for (first, skip) in [(2, 0), (3, 2), (50, 0)] {
                                // The route's on-sale statement of a small
                                // owner's own Polygon tokens, and of the
                                // listed tokens.
                                if reads_own_tokens(&f, s) {
                                    for own in [true, false] {
                                        let mut on_sale_read = async |gated: bool| {
                                            let _gate = owner_gate::gated(gated);
                                            let (sql, args) = build_nfts_on_sale(
                                                &f,
                                                s,
                                                land,
                                                first,
                                                skip,
                                                now,
                                                since,
                                                LastSale::default(),
                                                own,
                                            );
                                            let gate = sql.contains(OWNER_V3_CTE);
                                            let rows =
                                                sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                                                    .fetch_all(&mut *tx)
                                                    .await
                                                    .unwrap();
                                            (raw_rows(&rows), gate)
                                        };
                                        let (rows, gate) = on_sale_read(true).await;
                                        let (expected, _) = on_sale_read(false).await;
                                        assert_eq!(
                                            rows, expected,
                                            "{q:?}, own tokens {own}, legs {legs}, \
                                             floor {since:?}, window ({first}, {skip})"
                                        );
                                        assert_eq!(gate, own, "{q:?}, own tokens {own}");
                                        own_tokens_compared += usize::from(own);
                                    }
                                }
                                for large in [false, true] {
                                    let mut read = async |gated: bool| {
                                        let _gate = owner_gate::gated(gated);
                                        let (page, args) = build_nfts_page(
                                            &f,
                                            s,
                                            land,
                                            first,
                                            skip,
                                            now,
                                            since,
                                            large,
                                            LastSale::default(),
                                            None,
                                        );
                                        let (total, total_args) =
                                            build_nfts_total(&f, s, land, now, since);
                                        let gate = page.contains(OWNER_V3_CTE);
                                        let rows =
                                            sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                                                .fetch_all(&mut *tx)
                                                .await
                                                .unwrap();
                                        let total: i64 = sqlx::query_scalar_with(
                                            sqlx::AssertSqlSafe(total),
                                            total_args,
                                        )
                                        .fetch_one(&mut *tx)
                                        .await
                                        .unwrap();
                                        (raw_rows(&rows), total, gate)
                                    };
                                    let (rows, total, gate) = read(true).await;
                                    let (expected, expected_total, _) = read(false).await;
                                    assert_eq!(
                                        (&rows, total),
                                        (&expected, expected_total),
                                        "{q:?}, lessor {lessor}, legs {legs}, floor {since:?}, \
                                         window ({first}, {skip}), large {large}"
                                    );
                                    compared += 1;
                                    gated_reads += usize::from(gate);
                                    let priced = |column: &str| {
                                        rows.iter()
                                            .filter(|row| {
                                                row.iter().any(|(name, value)| {
                                                    name == column && value.is_some()
                                                })
                                            })
                                            .count()
                                    };
                                    v3_priced += priced("v3_price");
                                    legacy_priced += priced("legacy_price");
                                    // The owner's listing of token 10 isn't effective yet:
                                    // `owner_v3` holds it, the lookup drops it, and the
                                    // token stays not for sale.
                                    if on_sale == Some("false") && base.is_empty() && !lessor {
                                        not_yet_effective += rows
                                            .iter()
                                            .filter(|row| {
                                                row.iter().any(|(name, value)| {
                                                    name == "token_text"
                                                        && value.as_deref()
                                                            == Some(b"10".as_slice())
                                                })
                                            })
                                            .count();
                                    }
                                    // The venue's listing of the lessor's LAND.
                                    venue_listed += rows
                                        .iter()
                                        .filter(|row| {
                                            row.iter().any(|(name, value)| {
                                                name == "contract_address"
                                                    && value.as_deref()
                                                        == Some(LAND_REGISTRY_MAINNET.as_bytes())
                                            }) && row.iter().any(|(name, value)| {
                                                name == "v3_price" && value.is_some()
                                            })
                                        })
                                        .count();
                                }
                            }
                        }
                    }
                }
                tx.rollback().await.unwrap();
            }
        }
        // The gate ran on most reads, and the pages it answered carried both
        // kinds of listing.
        assert!(gated_reads > compared / 3, "{gated_reads} of {compared}");
        assert!(
            v3_priced > 0 && legacy_priced > 0,
            "{v3_priced} {legacy_priced}"
        );
        assert!(
            venue_listed > 0,
            "no lessor page priced the venue's listing"
        );
        assert!(
            not_yet_effective > 0,
            "token 10 never shown as not for sale"
        );
        assert!(
            own_tokens_compared > 0,
            "no own-tokens on-sale read compared"
        );
        own.drop().await;
    }

    /// The generic plan of `sql` as a named statement takes it: `sql`
    /// prepared with its arguments' types (sqlx's, which `GENERIC_PLAN`'s
    /// own inference can't match), then explained with
    /// `force_generic_plan`. A generic plan doesn't read the values, so the
    /// explained `EXECUTE` passes NULLs (`EXPLAIN` takes no parameters).
    async fn generic_plan(
        conn: &mut sqlx::PgConnection,
        sql: &str,
        args: sqlx::postgres::PgArguments,
    ) -> serde_json::Value {
        use sqlx::Arguments;
        let params = args.len();
        sqlx::query_with(sqlx::AssertSqlSafe(sql.to_owned()), args)
            .persistent(true)
            .fetch_all(&mut *conn)
            .await
            .unwrap();
        let name: String =
            sqlx::query_scalar("SELECT name FROM pg_prepared_statements WHERE statement = $1")
                .bind(sql)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        sqlx::raw_sql("SET LOCAL plan_cache_mode = force_generic_plan")
            .execute(&mut *conn)
            .await
            .unwrap();
        let plan: serde_json::Value = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (FORMAT JSON) EXECUTE {name}({})",
            vec!["NULL"; params].join(", ")
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        .get(0);
        sqlx::raw_sql("SET LOCAL plan_cache_mode = auto")
            .execute(&mut *conn)
            .await
            .unwrap();
        plan
    }

    /// Every node of `plan` with the node types above it and the name of the
    /// CTE or subplan it sits in.
    fn plan_nodes(
        plan: &serde_json::Value,
        above: &[String],
        within: Option<&str>,
        out: &mut Vec<(serde_json::Value, Vec<String>, Option<String>)>,
    ) {
        let within = plan["Subplan Name"].as_str().or(within);
        out.push((plan.clone(), above.to_vec(), within.map(str::to_owned)));
        let mut above = above.to_vec();
        above.push(plan["Node Type"].as_str().unwrap_or_default().to_owned());
        for child in plan["Plans"].as_array().into_iter().flatten() {
            plan_nodes(child, &above, within, out);
        }
    }

    /// An owner's not-for-sale page and total, and an order sort's page,
    /// planned for the owner's values (the custom plan) and for any owner
    /// (the generic plan, which a named statement takes after five runs):
    /// the per-candidate listing lookup sits under a one-time filter on the
    /// owner's listings set, hashed; the legacy order is a key probe
    /// (`nft_order_pkey`), never a Materialize of the owner's orders scanned
    /// per candidate; and `owner_v3` reads each trade's sent asset by its
    /// trade. 6,000 tokens of two owners, 2,000 open legacy orders and 2,520
    /// listings, most of the owner's expired, analyzed.
    #[tokio::test]
    async fn an_owners_listings_gate_each_candidate_lookup_in_both_plans() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftgateplan").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        let clock = chrono::DateTime::from_timestamp_millis(now)
            .unwrap()
            .naive_utc();
        crate::market::trade_events::tests::publish_cursors_at(&pool, Some(clock)).await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Pirates', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', '{c}', i, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:' || i, '{a}', 'rare', 1, 9, 1, 5, 'i', 'Hat ' || i, 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now() \
             FROM generate_series(0, 59) i; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, g % 60, g, g, 100 + g, g, 0, 100 + g \
             FROM generate_series(1, 6000) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             SELECT 'matic', '{c}', g, 'o' || g, '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, g, 4000000000000, g, g, 1, 0 \
             FROM generate_series(1, 6000) g WHERE g % 6 IN (0, 1); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             SELECT md5('t' || n)::uuid, 'MATIC', 137, 's' || n, 'h' || n, '{{}}', CASE WHEN n <= 2020 THEN '{a}' ELSE '{b}' END, 'public_nft_order', \
                    CASE WHEN n <= 2000 THEN timestamp '2001-01-01' ELSE timestamp '2100-01-01' END, '2000-01-01', '{v3}', timestamp '2023-01-01' + make_interval(mins => n) \
             FROM generate_series(1, 2520) n; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             SELECT md5(d || n)::uuid, md5('t' || n)::uuid, d::shop.asset_direction_type, CASE d WHEN 'sent' THEN 3 ELSE 1 END, \
                    CASE d WHEN 'sent' THEN '{c}' ELSE '0xmana' END, '0x' \
             FROM generate_series(1, 2520) n, (VALUES ('sent'), ('received')) x(d); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
             SELECT md5('sent' || n)::uuid, (CASE WHEN n <= 2020 THEN 2 * (n % 3000 + 1) ELSE 2 * (n % 3000) + 1 END)::text \
             FROM generate_series(1, 2520) n; \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) SELECT md5('received' || n)::uuid, n FROM generate_series(1, 2520) n; \
             INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) SELECT id, 'matic', 'open', 0 FROM shop.trades; \
             ANALYZE shop.nft, shop.nft_order, shop.trades, shop.trade_assets, shop.trade_assets_erc721, shop.items, shop.collections",
            v3 = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0,
        )))
        .execute(&pool)
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let mut checked = 0;
        for q in [
            vec![("owner", a), ("isOnSale", "false")],
            vec![("owner", a), ("isOnSale", "false"), ("sortBy", "name")],
            vec![("owner", a), ("sortBy", "recently_listed")],
        ] {
            let f = parse_filters(&pairs(&q)).unwrap();
            let s = sources_for(&f);
            let built = || {
                let ((page, page_args), (total, total_args)) =
                    build_nfts_query(&f, s, None, 48, 0, now, None);
                [("page", page, page_args), ("total", total, total_args)]
            };
            for ((what, sql, args), (_, _, again)) in built().into_iter().zip(built()) {
                if !sql.contains(OWNER_V3_CTE) {
                    // An order sort's total reads no orders.
                    continue;
                }
                let custom: serde_json::Value = sqlx::query_scalar_with(
                    sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")),
                    args,
                )
                .persistent(false)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                let generic = generic_plan(&mut tx, &sql, again).await;
                for (mode, plan) in [("custom", custom), ("generic", generic)] {
                    let what = format!("{mode} plan of the {what}: {q:?}");
                    let mut nodes = Vec::new();
                    plan_nodes(&plan[0]["Plan"], &[], None, &mut nodes);
                    let gated = nodes.iter().any(|(node, _, _)| {
                        node["One-Time Filter"]
                            .as_str()
                            .is_some_and(|filter| filter.contains("hashed SubPlan"))
                    });
                    assert!(gated, "the lookup isn't gated; {what}: {plan:#}");
                    let orders: Vec<_> = nodes
                        .iter()
                        .filter(|(node, _, _)| node["Relation Name"] == "nft_order")
                        .collect();
                    assert!(!orders.is_empty(), "{what}: {plan:#}");
                    for (node, above, _) in &orders {
                        assert_eq!(node["Index Name"], "nft_order_pkey", "{what}: {plan:#}");
                        assert!(
                            !above.iter().any(|kind| kind == "Materialize"),
                            "the owner's orders rescanned per candidate; {what}: {plan:#}"
                        );
                    }
                    let assets: Vec<_> = nodes
                        .iter()
                        .filter(|(node, _, within)| {
                            within.as_deref() == Some("CTE owner_v3")
                                && node["Relation Name"] == "trade_assets"
                        })
                        .collect();
                    assert!(!assets.is_empty(), "{what}: {plan:#}");
                    // By its trade: an index scan's condition, or a bitmap
                    // heap scan's recheck of it.
                    for (node, _, _) in assets {
                        let by_trade = ["Index Cond", "Recheck Cond"].iter().any(|key| {
                            node[*key]
                                .as_str()
                                .is_some_and(|cond| cond.starts_with("(trade_id = "))
                        });
                        assert!(
                            by_trade,
                            "owner_v3 reads every sent asset; {what}: {plan:#}"
                        );
                    }
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 10, "pages and totals planned");
        tx.rollback().await.unwrap();
        own.drop().await;
    }

    /// The owner-first fence of a `shop.nft` leg.
    const OWNER_FIRST: &str = " OFFSET 0) b ";

    /// `q`'s filters as [`owner_first_reads`] routes them: a lessor's when
    /// `lessor`.
    fn f_routed(q: &[(&str, &str)], lessor: bool) -> NftFilters {
        let mut f = parse_filters(&pairs(q)).unwrap();
        if lessor {
            f.unclaimed_land = vec![format!("{LAND_REGISTRY_MAINNET}-5")];
        }
        f
    }

    /// Builds `q`'s page (small and large owner) and total with the
    /// owner-first switch `on` or off, as `sources_for` and the LAND merge
    /// route them; a lessor's page when `lessor`.
    fn owner_first_reads(q: &[(&str, &str)], lessor: bool, on: bool) -> ([String; 3], Sources) {
        let _switch = owner_tokens_first::on(on);
        let f = f_routed(q, lessor);
        let mut s = sources_for(&f);
        if crate::market::nfts::merges_land(&f) {
            s.names = true;
            s.land = true;
        }
        let land = Some(LAND_MAINNET);
        let page = |large| {
            build_nfts_page(
                &f,
                s,
                land,
                48,
                0,
                1,
                None,
                large,
                LastSale::default(),
                None,
            )
            .0
        };
        let (total, _) = build_nfts_total(&f, s, land, 1, None);
        ([page(false), page(true), total], s)
    }

    /// An owner's page sorted by mint, name or latest sale reads the owner's tokens first
    /// in each `shop.nft` leg (collections and NAMEs), never in the LAND
    /// leg, which also reads the rights the venue holds for a lessor; its
    /// total, and every other read, are built byte for byte as before.
    #[test]
    fn an_owners_page_by_mint_name_or_latest_sale_reads_the_owners_tokens_first() {
        let owner = "0xAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCdEfAbCd";
        let changed: &[(&[(&str, &str)], bool)] = &[
            (&[("owner", owner)], false),
            (&[("owner", owner), ("sortBy", "newest")], false),
            (&[("owner", owner), ("sortBy", "name")], false),
            (&[("owner", owner), ("category", "wearable")], false),
            (
                &[("owner", owner), ("category", "emote"), ("sortBy", "name")],
                false,
            ),
            (&[("owner", owner), ("category", "ens")], false),
            (&[("owner", owner), ("sortBy", "recently_sold")], false),
            (&[("owner", owner)], true),
            (&[("owner", owner), ("sortBy", "name")], true),
        ];
        for &(q, lessor) in changed {
            let ([small, large, total], s) = owner_first_reads(q, lessor, true);
            let ([small_off, large_off, total_off], _) = owner_first_reads(q, lessor, false);
            let f = parse_filters(&pairs(q)).unwrap();
            let nft_legs = if s.collections {
                collection_networks(&f).len()
            } else {
                0
            } + usize::from(s.names);
            assert!(nft_legs > 0, "{q:?}");
            for page in [&small, &large] {
                // One fence per `shop.nft` leg: none on the LAND leg.
                assert_eq!(
                    page.matches(OWNER_FIRST).count(),
                    nft_legs,
                    "{q:?}, lessor {lessor}: {page}"
                );
            }
            // The fence binds the owner lowercased, like the owner filter. A
            // bound value isn't in the text, so
            // `an_owners_tokens_first_page_reads_the_same_rows` reads with a
            // mixed-case owner and compares the rows.
            //
            // The route marks the page unnamed when `reads_owner_first`
            // holds, which is exactly when the builder fences it.
            assert!(reads_owner_first(&f_routed(q, lessor), s), "{q:?}");
            for page in [&small_off, &large_off] {
                assert_eq!(page.matches(OWNER_FIRST).count(), 0, "{q:?}: {page}");
            }
            assert_eq!(
                total, total_off,
                "{q:?}, lessor {lessor}: the total is unchanged"
            );
        }
        let unchanged: &[(&[(&str, &str)], bool)] = &[
            (&[], false),
            (&[("sortBy", "name")], false),
            (&[("owner", owner), ("isLand", "true")], false),
            (
                &[("owner", owner), ("isLand", "true"), ("sortBy", "name")],
                true,
            ),
            (&[("sortBy", "recently_sold")], false),
            (&[("owner", owner), ("isOnSale", "false")], false),
            (&[("owner", owner), ("isOnSale", "true")], false),
            (&[("owner", owner), ("sortBy", "recently_listed")], false),
            (&[("owner", owner), ("sortBy", "cheapest")], false),
            (&[("owner", owner), ("minPrice", "1")], false),
        ];
        for &(q, lessor) in unchanged {
            let (on, s) = owner_first_reads(q, lessor, true);
            let (off, _) = owner_first_reads(q, lessor, false);
            assert_eq!(on, off, "{q:?}, lessor {lessor}");
            assert!(!reads_owner_first(&f_routed(q, lessor), s), "{q:?}");
            for sql in &on {
                assert_eq!(sql.matches(OWNER_FIRST).count(), 0, "{q:?}: {sql}");
            }
        }
        // A read that looks orders up never reads owner-first, so it stays
        // named: the route's on-sale statement (the owner's own Polygon
        // tokens, or the listed ones), and the page and total on sale or not
        // for sale. The same text and arguments with the switch on and off.
        use sqlx::Arguments;
        let ordered: &[&[(&str, &str)]] = &[
            &[
                ("owner", owner),
                ("network", "MATIC"),
                ("category", "wearable"),
                ("isOnSale", "true"),
            ],
            &[
                ("owner", owner),
                ("network", "MATIC"),
                ("category", "emote"),
                ("isOnSale", "true"),
            ],
            &[
                ("owner", owner),
                ("network", "MATIC"),
                ("category", "wearable"),
                ("isOnSale", "false"),
            ],
            &[("owner", owner), ("isOnSale", "false")],
        ];
        for q in ordered {
            let f = parse_filters(&pairs(q)).unwrap();
            let s = sources_for(&f);
            assert!(!reads_owner_first(&f, s), "{q:?}");
            let built = |on: bool| {
                let _switch = owner_tokens_first::on(on);
                let mut out = Vec::new();
                if on_sale_only(&f) {
                    assert!(reads_own_tokens(&f, s), "{q:?}");
                    for own in [true, false] {
                        let (sql, args) = build_nfts_on_sale(
                            &f,
                            s,
                            None,
                            24,
                            0,
                            1,
                            None,
                            LastSale::default(),
                            own,
                        );
                        out.push((sql, args.len()));
                    }
                }
                for large in [false, true] {
                    let (sql, args) = build_nfts_page(
                        &f,
                        s,
                        None,
                        24,
                        0,
                        1,
                        None,
                        large,
                        LastSale::default(),
                        None,
                    );
                    out.push((sql, args.len()));
                }
                let (sql, args) = build_nfts_total(&f, s, None, 1, None);
                out.push((sql, args.len()));
                out
            };
            let on = built(true);
            assert_eq!(on, built(false), "{q:?}");
            for (sql, _) in &on {
                assert_eq!(sql.matches(OWNER_FIRST).count(), 0, "{q:?}: {sql}");
            }
        }
    }

    /// An owner's page read owner-first answers row for row as before, on
    /// one snapshot: wearables, emotes, NAMEs and LAND, sorted by mint and
    /// by name, every window and both owner sizes; the lessor's page, whose
    /// LAND leg also reads the parcels the rentals venue holds for it; an
    /// owner of parcels, an estate and wearables, the estate holding a
    /// parcel the owner doesn't hold itself. Through the route the page
    /// statement is never prepared, and the total still is.
    #[tokio::test]
    async fn an_owners_tokens_first_page_reads_the_same_rows() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftownerfirst").await else {
            return;
        };
        let pool = own.pool.clone();
        let (now, _) = seed_owner_reads(&pool).await;
        let a = OWNER_READS_OWNER;
        // An estate of the owner's holding a parcel whose right is the
        // estate's, not the owner's; and an emote of the owner's.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', '0x00000000000000000000000000000000000000c1', 13, '{a}', 1, 13, 13, 104, 13, 0, 113); \
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
             VALUES ('{ESTATE_REGISTRY_MAINNET}', 5, '{a}', 5, 2); \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             VALUES ('{LAND_REGISTRY_MAINNET}', 7, 7, 0, '{ESTATE_REGISTRY_MAINNET}', 7, 0); \
             INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (7, 5, 9, 2)"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let owner = a.to_uppercase().replacen("0X", "0x", 1);
        let land = Some(LAND_MAINNET);
        let (mut compared, mut fenced, mut held_for_lessor, mut categories) =
            (0, 0, 0, std::collections::BTreeSet::new());
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await
            .unwrap();
        for (base, lessor) in [
            (vec![], false),
            (vec![], true),
            (vec![("category", "wearable")], false),
            (vec![("category", "emote")], false),
            (vec![("category", "ens")], false),
            (vec![("isLand", "true")], false),
            (vec![("isLand", "true")], true),
        ] {
            for sort in [None, Some("newest"), Some("name"), Some("recently_sold")] {
                let mut q = base.clone();
                q.push(("owner", owner.as_str()));
                if let Some(sort) = sort {
                    q.push(("sortBy", sort));
                }
                let mut f = parse_filters(&pairs(&q)).unwrap();
                if lessor {
                    f.unclaimed_land = vec![
                        format!("{LAND_REGISTRY_MAINNET}-5"),
                        format!("{LAND_REGISTRY_MAINNET}-6"),
                    ];
                }
                let mut s = sources_for(&f);
                if crate::market::nfts::merges_land(&f) {
                    s.names = true;
                    s.land = true;
                }
                for (first, skip) in [(2, 0), (3, 2), (50, 0)] {
                    for large in [false, true] {
                        let mut read = async |on: bool| {
                            // Thread-local, held across the await: sound on
                            // `#[tokio::test]`'s current-thread runtime only.
                            let _switch = owner_tokens_first::on(on);
                            let (page, args) = build_nfts_page(
                                &f,
                                s,
                                land,
                                first,
                                skip,
                                now,
                                None,
                                large,
                                LastSale::default(),
                                None,
                            );
                            let first_read = page.contains(OWNER_FIRST);
                            let rows = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                                .persistent(false)
                                .fetch_all(&mut *tx)
                                .await
                                .unwrap();
                            (raw_rows(&rows), first_read)
                        };
                        let (rows, first_read) = read(true).await;
                        let (expected, _) = read(false).await;
                        assert_eq!(
                            rows, expected,
                            "{q:?}, lessor {lessor}, window ({first}, {skip}), large {large}"
                        );
                        compared += 1;
                        fenced += usize::from(first_read);
                        for row in &rows {
                            for (name, value) in row {
                                if name == "held_for_lessor" && value.as_deref() == Some(&[1u8][..])
                                {
                                    held_for_lessor += 1;
                                }
                                if name == "category"
                                    && let Some(value) = value
                                {
                                    categories.insert(String::from_utf8(value.clone()).unwrap());
                                }
                            }
                        }
                    }
                }
            }
        }
        // The fence ran on most reads, the lessor's pages carried the
        // venue's parcels, and the owner's pages every kind of token.
        assert!(fenced > compared / 2, "{fenced} of {compared}");
        assert!(
            held_for_lessor > 0,
            "no lessor page held a parcel for the lessor"
        );
        for kind in ["wearable", "emote", "ens", "parcel", "estate"] {
            assert!(
                categories.contains(kind),
                "{kind} never shown: {categories:?}"
            );
        }
        tx.rollback().await.unwrap();
        // Through the route, on one connection: the owner-first page isn't
        // prepared, the total is.
        let state = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        let mut tx = pool.begin().await.unwrap();
        let f = parse_filters(&pairs(&[("owner", a), ("sortBy", "newest")])).unwrap();
        // The route's page is the owner-first one (the switch is on by
        // default), so the check below exercises the fence.
        let (routed, _) = build_nfts_page(
            &f,
            sources_for(&f),
            None,
            24,
            0,
            now,
            None,
            false,
            LastSale::default(),
            None,
        );
        assert!(routed.contains(OWNER_FIRST), "{routed}");
        let (page, total) = list_page_at(
            &state,
            &f,
            24,
            0,
            sources_for(&f),
            &mut tx,
            chrono::DateTime::from_timestamp_millis(now).unwrap(),
            LastSale::default(),
        )
        .await
        .unwrap();
        assert!(!page.is_empty() && total > 0, "{total}");
        let prepared: Vec<String> =
            sqlx::query_scalar("SELECT statement FROM pg_prepared_statements")
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        assert!(
            !prepared.iter().any(|sql| sql.contains(OWNER_FIRST)),
            "the owner-first page was prepared"
        );
        assert!(
            prepared
                .iter()
                .any(|sql| sql.contains("SELECT count(*) FROM (SELECT 1 FROM listed c LIMIT")),
            "the total is no longer prepared: {prepared:?}"
        );
        tx.rollback().await.unwrap();
        own.drop().await;
    }

    /// An owner whose tokens are a network's oldest, among 60,000 newer
    /// ones of other owners, analyzed: planned for that owner (the plan an
    /// unnamed statement gets), the owner-first page reads the owner's
    /// tokens and never walks `nft_mint_order_idx`, sorted by mint or by
    /// name; without the fence the same plan walks it.
    #[tokio::test]
    async fn an_owners_tokens_first_page_never_walks_the_mint_order() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftownerfirstplan").await
        else {
            return;
        };
        let pool = own.pool.clone();
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Pirates', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', '{c}', i, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:' || i, '{a}', 'rare', 1, 9, 1, 5, 'i', 'Hat ' || i, 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now() \
             FROM generate_series(0, 59) i; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, CASE WHEN g <= 600 THEN '{a}' ELSE '0x' || lpad(to_hex(g % 400 + 1), 40, '0') END, \
                    g % 60, g, g, 100 + g, g, 0, 100 + g \
             FROM generate_series(1, 60600) g; \
             ANALYZE shop.nft, shop.items, shop.collections"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let mut tx = pool.begin().await.unwrap();
        let mut walked_without = 0;
        for sort in ["newest", "name"] {
            let f = parse_filters(&pairs(&[("owner", a), ("sortBy", sort)])).unwrap();
            let s = sources_for(&f);
            for on in [true, false] {
                // Thread-local, held across the await: sound on
                // `#[tokio::test]`'s current-thread runtime only.
                let _switch = owner_tokens_first::on(on);
                let (page, args) = build_nfts_page(
                    &f,
                    s,
                    None,
                    48,
                    0,
                    1,
                    None,
                    false,
                    LastSale::default(),
                    None,
                );
                let fenced = page.contains(OWNER_FIRST);
                let plan: serde_json::Value = sqlx::query_scalar_with(
                    sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {page}")),
                    args,
                )
                .persistent(false)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                let mut nodes = Vec::new();
                plan_nodes(&plan[0]["Plan"], &[], None, &mut nodes);
                let walks = nodes
                    .iter()
                    .any(|(node, _, _)| node["Index Name"] == "nft_mint_order_idx");
                if on {
                    assert!(fenced, "{sort}: the owner-first page isn't fenced");
                    assert!(!walks, "{sort}, owner first: {plan:#}");
                } else {
                    walked_without += usize::from(walks);
                }
            }
        }
        assert!(
            walked_without > 0,
            "no plan walks the mint order without the fence: the fixture no longer shows what it rules out"
        );
        tx.rollback().await.unwrap();
        own.drop().await;
    }

    /// The geography filters route to LAND and bind their predicates; the
    /// land source reads `land_proximity` only when one is asked for.
    #[test]
    fn the_geography_filters_read_the_static_land_map() {
        let f = parse_filters(&pairs(&[
            ("adjacentToRoad", "true"),
            ("minDistanceToPlaza", "2"),
            ("maxDistanceToPlaza", "5"),
        ]))
        .unwrap();
        assert_eq!(
            sources_for(&f),
            Sources {
                land: true,
                ..Default::default()
            }
        );
        let ((page, _), _) =
            build_nfts_query(&f, sources_for(&f), Some(LAND_MAINNET), 10, 0, 1, None);
        assert!(
            page.contains("shop.land_proximity")
                && page.contains("c.adjacent_to_road")
                && page.contains("c.distance_to_plaza >= $")
                && page.contains("c.distance_to_plaza <= $"),
            "{page}"
        );
        let plain = parse_filters(&pairs(&[("category", "parcel")])).unwrap();
        let ((page, _), _) = build_nfts_query(
            &plain,
            sources_for(&plain),
            Some(LAND_MAINNET),
            10,
            0,
            1,
            None,
        );
        assert!(!page.contains("land_proximity"), "{page}");
    }

    /// The LAND source names no image host; the reader composes the
    /// configured `LAND_IMAGE_BASE_URL` in front of LAND rows only.
    #[test]
    fn land_images_carry_the_configured_base_only() {
        for geography in [false, true] {
            let sql = land_source(
                Some(LAND_MAINNET),
                geography,
                false,
                LastSale::default(),
                SoldPart::Whole,
                LandRights::All,
            );
            assert!(!sql.contains("://"), "{sql}");
        }
        assert_eq!(
            land_image_url(
                "https://maps.example/",
                "parcel",
                "/v1/parcels/1/2/map.png".into()
            ),
            "https://maps.example/v1/parcels/1/2/map.png"
        );
        assert_eq!(
            land_image_url(
                "https://maps.example",
                "estate",
                "/v1/estates/5/map.png".into()
            ),
            "https://maps.example/v1/estates/5/map.png"
        );
        assert_eq!(
            land_image_url(
                "https://maps.example",
                "wearable",
                "https://cdn/thumb.png".into()
            ),
            "https://cdn/thumb.png"
        );
    }

    /// A parcel near a plaza, one beside a road, one off the map, and an
    /// estate of the first two: the squid's values, the estate's least
    /// known distance and any road.
    #[tokio::test]
    async fn the_land_geography_is_the_squids_static_map() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let base = 900_000_000_000_000_000u64 + rand::random::<u32>() as u64 * 10;
        let ids: Vec<String> = (0..4).map(|i| (base + i).to_string()).collect();
        for (i, (contract, xy)) in [
            (LAND_REGISTRY_MAINNET, Some((-102, -10))),
            (LAND_REGISTRY_MAINNET, Some((-150, 63))),
            (LAND_REGISTRY_MAINNET, Some((160, 160))),
            (ESTATE_REGISTRY_MAINNET, None),
        ]
        .into_iter()
        .enumerate()
        {
            sqlx::query("INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) VALUES ($1, $2::numeric, $3, $4, '0x00000000000000000000000000000000000000aa', 1, 0)")
                .bind(contract)
                .bind(&ids[i])
                .bind(xy.map(|p| p.0))
                .bind(xy.map(|p| p.1))
                .execute(&pool)
                .await
                .unwrap();
        }
        for member in &ids[..2] {
            sqlx::query("INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES ($1::numeric, $2::numeric, 1, 0)").bind(member).bind(&ids[3]).execute(&pool).await.unwrap();
        }
        let rows: Vec<(String, i32, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT c.token_id::text, c.distance_to_plaza, c.adjacent_to_road FROM ({}) c WHERE c.token_id = ANY($1::numeric[]) ORDER BY c.token_id",
            land_source(
                Some(LAND_MAINNET),
                true,
                false,
                LastSale::default(),
                SoldPart::Whole,
                LandRights::All,
            )
        )))
        .bind(&ids)
        .fetch_all(&pool)
        .await
        .unwrap();
        let got: Vec<(i32, bool)> = rows.iter().map(|(_, d, r)| (*d, *r)).collect();
        assert_eq!(got, [(9, false), (-1, true), (-1, false), (9, true)]);
        // The LAND images sit under the configured base, not a built-in host.
        let parcel = asset_meta(
            &pool,
            "https://maps.example/",
            "ethereum",
            1,
            LAND_REGISTRY_MAINNET,
            &ids[0],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            parcel.image,
            "https://maps.example/v1/parcels/-102/-10/map.png"
        );
        let estate = asset_meta(
            &pool,
            "http://127.0.0.1:5210/api",
            "ethereum",
            1,
            ESTATE_REGISTRY_MAINNET,
            &ids[3],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            estate.image,
            format!("http://127.0.0.1:5210/api/v1/estates/{}/map.png", ids[3])
        );
        sqlx::query("DELETE FROM land_authz.estate_land WHERE estate_token_id = $1::numeric")
            .bind(&ids[3])
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM land_authz.token_right WHERE token_id = ANY($1::numeric[])")
            .bind(&ids)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// The page's per-source top window answers exactly the page of the
    /// whole candidate set sorted and paged, and the on-sale candidates
    /// read from the listed tokens answer what every token filtered on its
    /// order answers: over collections, names and LAND with tied mint
    /// times, for every sort, the on-sale and category filters, and pages
    /// that start inside and past the first source's rows. Under the sorts
    /// by price and listing time the listed rows (legacy orders, v3
    /// listings, tied prices and times across sources, a listing by an
    /// address that does not hold the token) come before the rows without
    /// an order, and the pages cross that boundary and start past it.
    #[tokio::test]
    async fn the_per_source_window_pages_like_the_whole_set() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftpage").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        // Current at the reads' fixed clock.
        crate::market::trade_events::tests::publish_cursors_at(
            &pool,
            chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc()),
        )
        .await;
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Pirates', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('matic', '{c}', 1, 137, 'emote_v1', 'urn:decentraland:matic:collections-v2:{c}:1', '{a}', 'rare', 1, 9, 1, 5, 'i', 'Dance', 'dance', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', '{c}', g, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, g % 2, g, g, 100 + g / 3, g, 0, 100 + g, CASE WHEN g % 4 = 0 THEN 500 + g END \
             FROM generate_series(1, 12) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '{DCL_REGISTRAR}', 1000 + g, '{a}', 'name' || g, g, 101 + g / 2, g, 0, 101 + g FROM generate_series(1, 6) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('matic', '{c}', 2, 'o1', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 30, 4000000000000, 10, 10, 1, 0), \
                    ('matic', '{c}', 3, 'o2', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 10, 4000000000000, 11, 11, 1, 0), \
                    ('matic', '{c}', 4, 'o3', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 20, 4000000000000, 12, 12, 1, 0), \
                    ('ethereum', '{DCL_REGISTRAR}', 1002, 'o4', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 20, 4000000000000, 13, 13, 1, 0), \
                    ('ethereum', '{LAND_REGISTRY_MAINNET}', 2, 'o5', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 25, 4000000000000, 13, 13, 1, 0), \
                    ('ethereum', '{LAND_REGISTRY_MAINNET}', 5, 'o6', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{venue}', 15, 4000000000000, 14, 14, 1, 0), \
                    ('ethereum', '{ESTATE_REGISTRY_MAINNET}', 3, 'o7', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{b}', 40, 4000000000000, 15, 15, 1, 0); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             SELECT md5('t' || v.n)::uuid, 'MATIC', 137, 's' || v.n, 'h' || v.n, '{{}}', v.signer, 'public_nft_order', '2100-01-01', '2000-01-01', '{marketplace}', \
                    timestamp '2023-01-01' + make_interval(days => v.n) \
             FROM (VALUES (1, '{b}'), (2, '{b}'), (3, '{b}'), (4, '{a}'), (5, '{a}'), (6, '{a}'), (7, '{a}')) v(n, signer); \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             SELECT md5(d || n)::uuid, md5('t' || n)::uuid, d::shop.asset_direction_type, CASE d WHEN 'sent' THEN 3 ELSE 1 END, \
                    CASE d WHEN 'sent' THEN '{c}' ELSE '0xmana' END, '0x' \
             FROM generate_series(1, 7) n, (VALUES ('sent'), ('received')) x(d); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
             SELECT md5('sent' || v.n)::uuid, v.token FROM (VALUES (1, '5'), (2, '5'), (3, '6'), (4, '4'), (5, '010'), (6, '5'), (7, '8')) v(n, token); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) \
             SELECT md5('received' || v.n)::uuid, v.price FROM (VALUES (1, 7), (2, 9), (3, 3), (4, 5), (5, 4), (6, 8), (7, 6)) v(n, price); \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             SELECT '{LAND_REGISTRY_MAINNET}', g, g, 0, CASE WHEN g=5 THEN '{venue}' ELSE '{a}' END, g, 0 FROM generate_series(1, 5) g; \
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
             SELECT '{ESTATE_REGISTRY_MAINNET}', g, '{b}', g, 1 FROM generate_series(3, 4) g; \
             INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (4, 3, 9, 0), (5, 4, 9, 1); \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             SELECT g, 0, 102 + g / 2, '{LAND_REGISTRY_MAINNET}', 'transfer', g, '{a}' FROM generate_series(1, 4) g; \
             UPDATE shop.items SET emote_outcome_type = 'so' WHERE contract_address = '{c}' AND item_id = 1",
            marketplace = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0,
            venue = crate::rentals::index::RENTALS_MAINNET
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id)
             VALUES ('nft', 'matic', 0, 100, 100, 100, $1, true, 137)",
        )
        .bind(chrono::DateTime::from_timestamp_millis(now).unwrap().naive_utc())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block)
             SELECT id, 'matic', 'open', 0 FROM shop.trades",
        )
        .execute(&pool)
        .await
        .unwrap();
        // Builds the legs (read with reads on) and checks them against the
        // live trades.
        crate::market::trade_listing::test_support::assert_matches_live_at(
            &pool,
            chrono::DateTime::from_timestamp_millis(now)
                .unwrap()
                .naive_utc(),
        )
        .await;
        let land = Some(LAND_MAINNET);
        let ids = |rows: &[sqlx::postgres::PgRow]| -> Vec<(String, String)> {
            rows.iter()
                .map(|r| (r.get("contract_address"), r.get("token_text")))
                .collect()
        };
        const PRICED: &str = "c.order_price::text AS price_text, c.order_created_at, \
                              c.v3_price::text AS v3_price_text, c.v3_created_at";
        type Priced = (
            String,
            String,
            Option<String>,
            Option<i64>,
            Option<String>,
            Option<chrono::NaiveDateTime>,
        );
        let priced = |rows: &[sqlx::postgres::PgRow]| -> Vec<Priced> {
            let mut out: Vec<Priced> = rows
                .iter()
                .map(|r| {
                    (
                        r.get("contract_address"),
                        r.get("token_text"),
                        r.get("price_text"),
                        r.get("order_created_at"),
                        r.get("v3_price_text"),
                        r.get("v3_created_at"),
                    )
                })
                .collect();
            out.sort();
            out
        };
        let mut compared = 0;
        let mut on_sale_cases = 0;
        // An owner's read, and the lessor's page over the same owner, which
        // also holds the LAND the venue holds for it.
        for (filters, lessor) in [
            (vec![], false),
            (vec![("category", "wearable")], false),
            (vec![("isOnSale", "true")], false),
            // 12 wei, in MANA as the route reads it.
            (vec![("minPrice", "0.000000000000000012")], false),
            (vec![("owner", a)], false),
            (vec![("owner", a)], true),
            (vec![("owner", a), ("isOnSale", "true")], false),
            (vec![("owner", a), ("isOnSale", "true")], true),
            (vec![("owner", b), ("isOnSale", "true")], false),
            (vec![("emoteOutcomeType", "so")], false),
            (vec![("isOnSale", "false")], false),
            (vec![("isLand", "true")], false),
            (vec![("isLand", "true"), ("isOnSale", "true")], false),
            (vec![("category", "ens")], false),
            (vec![("category", "ens"), ("isOnSale", "true")], false),
        ] {
            for sort in [
                "newest",
                "name",
                "recently_sold",
                "cheapest",
                "recently_listed",
            ] {
                let mut q = filters.clone();
                q.push(("sortBy", sort));
                let mut f = parse_filters(&pairs(&q)).unwrap();
                if lessor {
                    f.unclaimed_land = vec![format!("{LAND_REGISTRY_MAINNET}-5")];
                }
                let mut s = sources_for(&f);
                if crate::market::nfts::merges_land(&f) {
                    s.names = true;
                    s.land = true;
                }
                for (first, skip) in [
                    (2, 0),
                    (3, 2),
                    (2, 1),
                    (1, 4),
                    (2, 4),
                    (3, 5),
                    (6, 0),
                    (4, 7),
                    (50, 0),
                    (5, 30),
                ] {
                    let ((page, args), (total, total_args)) =
                        build_nfts_query(&f, s, land, first, skip, now, None);
                    if filters.is_empty() && sort == "newest" && first == 2 && skip == 0 {
                        // Six NAMEs leave room in the cap for the 12
                        // collection NFTs and seven LAND/estate rights.
                        let count: i64 =
                            sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), total_args)
                                .fetch_one(&pool)
                                .await
                                .unwrap();
                        assert_eq!(count, 25);
                    }
                    let got = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                    // An owner past LARGE_OWNER_TOKENS: the same page, read
                    // in two parts.
                    let large = if f.owner.is_some() {
                        let (page, args) = build_nfts_page(
                            &f,
                            s,
                            land,
                            first,
                            skip,
                            now,
                            None,
                            true,
                            LastSale::default(),
                            None,
                        );
                        Some(
                            sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                                .fetch_all(&pool)
                                .await
                                .unwrap(),
                        )
                    } else {
                        None
                    };
                    let mut bld = Builder::new();
                    let every = Candidates::Every;
                    let (prefix, legs, _) = candidate_legs(
                        &mut bld,
                        &f,
                        s,
                        land,
                        now,
                        None,
                        every,
                        needs_orders(&f),
                        LastSale::default(),
                        SoldPart::Whole,
                    );
                    let mut wheres = Vec::new();
                    push_filters(&mut bld, &f, &mut wheres);
                    let lim = bld.bind_i64(first);
                    let off = bld.bind_i64(skip);
                    let where_sql = if wheres.is_empty() {
                        String::new()
                    } else {
                        format!("WHERE {}", wheres.join(" AND "))
                    };
                    bld.push(&format!(
                        "WITH {prefix}listed AS ({}) SELECT c.contract_address, c.token_id::text AS token_text, {PRICED} FROM listed c {where_sql} {} LIMIT {lim} OFFSET {off}",
                        legs.join(" UNION ALL "),
                        sort_sql(f.sort_by)
                    ));
                    let want = sqlx::query_with(sqlx::AssertSqlSafe(bld.sql), bld.args)
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                    assert_eq!(ids(&got), ids(&want), "{q:?} first={first} skip={skip}");
                    // The same order columns on each row: the restricted
                    // read's listings come from `on_sale`, the reference's
                    // from the per-row lookup.
                    let ((page, args), _) = build_nfts_query(&f, s, land, first, skip, now, None);
                    let got = sqlx::query_with(
                        sqlx::AssertSqlSafe(format!(
                            "SELECT p.contract_address, p.token_text, {} FROM ({page}) p",
                            PRICED.replace("c.", "p.")
                        )),
                        args,
                    )
                    .fetch_all(&pool)
                    .await
                    .unwrap();
                    assert_eq!(
                        priced(&got),
                        priced(&want),
                        "{q:?} first={first} skip={skip}"
                    );
                    if on_sale_only(&f) {
                        // The page and the capped total in one statement:
                        // the same ordered page, prices and total.
                        let combined = || {
                            build_nfts_on_sale(
                                &f,
                                s,
                                land,
                                first,
                                skip,
                                now,
                                None,
                                LastSale::default(),
                                false,
                            )
                        };
                        let (sql, args) = combined();
                        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                            .fetch_all(&pool)
                            .await
                            .unwrap();
                        let capped: i64 = rows[0].get("on_sale_capped_total");
                        let page: Vec<_> = rows
                            .into_iter()
                            .filter(|r| r.get::<Option<String>, _>("contract_address").is_some())
                            .collect();
                        assert_eq!(ids(&page), ids(&got), "{q:?} first={first} skip={skip}");
                        let (sql, args) = combined();
                        let page = sqlx::query_with(
                            sqlx::AssertSqlSafe(format!(
                                "SELECT p.contract_address, p.token_text, {} FROM ({sql}) p \
                                 WHERE p.contract_address IS NOT NULL",
                                PRICED.replace("c.", "p.")
                            )),
                            args,
                        )
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                        assert_eq!(
                            priced(&page),
                            priced(&got),
                            "{q:?} first={first} skip={skip}"
                        );
                        let (total, args) = build_nfts_total(&f, s, land, now, None);
                        let total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), args)
                            .fetch_one(&pool)
                            .await
                            .unwrap();
                        assert_eq!(capped, total, "{q:?} first={first} skip={skip}");
                        on_sale_cases += 1;
                    }
                    if let Some(large) = &large {
                        assert_eq!(
                            ids(large),
                            ids(&want),
                            "{q:?} first={first} skip={skip}, a large owner"
                        );
                    }
                    compared += usize::from(!want.is_empty());
                }
            }
        }
        assert!(compared > 200, "the cases read rows: {compared}");
        assert!(on_sale_cases >= 150, "on-sale cases: {on_sale_cases}");
        // The listed rows, cheapest first: v3 listings by the tokens' owners
        // (token 8's alone, at 6, and token 5's latest, 9), the legacy
        // orders (one over a v3 listing of the same token), the parcels'
        // (one the venue holds and lists) and the estate's. Token 6 is listed, and token 3 has an order, by an
        // address that does not hold it; token 5 is also listed later, at 8,
        // by such an address. Token 10's owner lists token "010", which is
        // not token 10.
        let f = parse_filters(&pairs(&[("isOnSale", "true"), ("sortBy", "cheapest")])).unwrap();
        let s = Sources {
            names: true,
            land: true,
            ..sources_for(&f)
        };
        let ((page, args), (total, total_args)) = build_nfts_query(&f, s, land, 50, 0, now, None);
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
            .fetch_all(&pool)
            .await
            .unwrap();
        let on_sale: Vec<(String, String)> = [
            (c, "8"),
            (c, "5"),
            (LAND_REGISTRY_MAINNET, "5"),
            (c, "4"),
            (DCL_REGISTRAR, "1002"),
            (LAND_REGISTRY_MAINNET, "2"),
            (c, "2"),
            (ESTATE_REGISTRY_MAINNET, "3"),
        ]
        .iter()
        .map(|(contract, token)| (contract.to_string(), token.to_string()))
        .collect();
        assert_eq!(ids(&rows), on_sale);
        let total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), total_args)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(total, 8);
        // A sort on the order legs leaves them out of the capped total and
        // counts the same rows.
        let totals = |q: &'static [(&'static str, &'static str)]| {
            let f = parse_filters(&pairs(q)).unwrap();
            let s = Sources {
                names: true,
                land: true,
                ..sources_for(&f)
            };
            let (_, (total, args)) = build_nfts_query(&f, s, land, 50, 0, now, None);
            let pool = pool.clone();
            let reads_trades = total.contains("unified_trades");
            async move {
                let count: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), args)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                (count, reads_trades)
            }
        };
        assert_eq!(totals(&[]).await, (25, false));
        assert_eq!(totals(&[("sortBy", "cheapest")]).await, (25, false));
        assert_eq!(totals(&[("sortBy", "recently_listed")]).await, (25, false));
        assert_eq!(
            totals(&[("isOnSale", "false"), ("sortBy", "cheapest")]).await,
            (17, true)
        );
        // `emoteOutcomeType` narrows the collections to the emotes with an
        // outcome and leaves the names and LAND of the same read alone.
        let f = parse_filters(&pairs(&[("emoteOutcomeType", "so")])).unwrap();
        assert!(crate::market::nfts::merges_land(&f));
        let s = Sources {
            names: true,
            land: true,
            ..sources_for(&f)
        };
        let ((page, args), (total, total_args)) = build_nfts_query(&f, s, land, 50, 0, now, None);
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
            .fetch_all(&pool)
            .await
            .unwrap();
        let count = |category: &str| {
            rows.iter()
                .filter(|r| r.get::<String, _>("category") == category)
                .count()
        };
        assert_eq!(
            (
                count("emote"),
                count("wearable"),
                count("ens"),
                count("parcel")
            ),
            (6, 0, 6, 5)
        );
        let total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), total_args)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(total, 19);
        // What `on_sale` holds for each read, in listed tokens: every listed
        // token, the owner's own legacy orders and v3 listings, or the LAND
        // registries' or the registrar's. The listings it reads: the
        // collection's tokens 2, 3 and 4, NAME 1002 and parcel 2 by `a`
        // (legacy), tokens 4 and 8 by `a` and 5 by `b` (v3, by their
        // holders), parcel 5 by the venue and estate 3 by `b` (legacy).
        // `b` holds token 3, which `a` listed.
        let on_sale_rows = |q: Vec<(&'static str, &'static str)>, lessor: bool| {
            let mut f = parse_filters(&pairs(&q)).unwrap();
            if lessor {
                f.unclaimed_land = vec![format!("{LAND_REGISTRY_MAINNET}-5")];
            }
            let mut s = sources_for(&f);
            if crate::market::nfts::merges_land(&f) {
                s.names = true;
                s.land = true;
            }
            let (sql, args) =
                build_nfts_on_sale(&f, s, land, 24, 0, now, None, LastSale::default(), false);
            let pool = pool.clone();
            async move {
                let plan: serde_json::Value = sqlx::query_scalar_with(
                    sqlx::AssertSqlSafe(format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}")),
                    args,
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                fn cte(n: &serde_json::Value) -> Option<f64> {
                    if n["Subplan Name"] == "CTE on_sale" {
                        return n["Actual Rows"].as_f64();
                    }
                    n["Plans"].as_array()?.iter().find_map(cte)
                }
                cte(&plan[0]["Plan"]).expect("the read builds on_sale")
            }
        };
        assert_eq!(on_sale_rows(vec![("isOnSale", "true")], false).await, 9.0);
        assert_eq!(
            on_sale_rows(vec![("owner", a), ("isOnSale", "true")], false).await,
            6.0
        );
        assert_eq!(
            on_sale_rows(vec![("owner", a), ("isOnSale", "true")], true).await,
            9.0,
            "a lessor's page also prices the venue's listing"
        );
        assert_eq!(
            on_sale_rows(vec![("owner", b), ("isOnSale", "true")], false).await,
            2.0
        );
        assert_eq!(
            on_sale_rows(vec![("isLand", "true"), ("isOnSale", "true")], false).await,
            3.0
        );
        assert_eq!(
            on_sale_rows(vec![("category", "ens"), ("isOnSale", "true")], false).await,
            1.0
        );
        own.drop().await;
    }

    /// A page checks the latest sales only of the networks it can return:
    /// names and LAND read Ethereum, the collections their networks.
    #[test]
    fn a_page_checks_the_latest_sales_of_its_own_networks() {
        let nets = |q: &[(&str, &str)], names: bool, land: bool| {
            let f = parse_filters(&pairs(q)).unwrap();
            let mut s = sources_for(&f);
            s.names |= names;
            s.land |= land;
            page_networks(&f, s)
        };
        assert_eq!(
            nets(&[("category", "ens")], false, false),
            vec![ChainNet::Ethereum]
        );
        assert_eq!(
            nets(&[("category", "parcel")], false, false),
            vec![ChainNet::Ethereum]
        );
        assert_eq!(
            nets(
                &[("category", "wearable"), ("network", "MATIC")],
                false,
                false
            ),
            vec![ChainNet::Matic]
        );
        assert_eq!(
            nets(&[], true, true),
            vec![ChainNet::Ethereum, ChainNet::Matic]
        );
    }

    #[test]
    fn the_lane_walks_only_many_candidates() {
        // Past the cap the total says "more than the window can ever
        // reach", up to an eighth of the cap.
        assert!(enough_to_walk(MAX_WINDOW + 1, 24));
        assert!(enough_to_walk(MAX_WINDOW + 1, MAX_WINDOW / 8));
        assert!(!enough_to_walk(MAX_WINDOW + 1, MAX_WINDOW / 8 + 1));
        assert!(!enough_to_walk(MAX_WINDOW, MAX_WINDOW));
        // Otherwise enough per row of the window.
        assert!(enough_to_walk(400 * 24, 24));
        assert!(!enough_to_walk(400 * 24 - 1, 24));
        assert!(
            !enough_to_walk(90, 24),
            "a rare rarity's tokens are sorted whole"
        );
        assert!(!enough_to_walk(0, 1));
    }

    #[test]
    fn the_lane_leaves_owner_lessor_and_listed_pages_whole() {
        let sold = |q: &[(&str, &str)]| {
            let mut q = q.to_vec();
            q.push(("sortBy", "recently_sold"));
            parse_filters(&pairs(&q)).unwrap()
        };
        assert!(walks_sold(&sold(&[])));
        assert!(walks_sold(&sold(&[("isOnSale", "false")])));
        let owner = "0x00000000000000000000000000000000000000aa";
        assert!(!walks_sold(&sold(&[("owner", owner)])), "an owner's page");
        assert!(
            !walks_sold(&sold(&[("isOnSale", "true")])),
            "the listed tokens"
        );
        let mut lessor = sold(&[]);
        lessor.unclaimed_land = vec![format!("{LAND_REGISTRY_MAINNET}-1")];
        assert!(!walks_sold(&lessor), "a lessor's page");
        let newest = parse_filters(&pairs(&[("sortBy", "newest")])).unwrap();
        assert!(!walks_sold(&newest), "another sort");
    }

    /// A recently sold page walks ([`walked_page`]) only when each sold part
    /// fills the window within the network's `total / 2` newest index rows, or
    /// the network holds fewer rows than that: a large collection with no
    /// sale, or only sales older than the budget, is sorted whole; one whose
    /// latest sale and legacy order are both recent walks.
    #[tokio::test]
    async fn the_walk_reads_a_bounded_prefix() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftwalkbudget").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        crate::market::trade_events::tests::publish_cursors_at(
            &pool,
            chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc()),
        )
        .await;
        let hot = "0x00000000000000000000000000000000000000d1";
        let rare = "0x00000000000000000000000000000000000000d2";
        let a = "0x00000000000000000000000000000000000000aa";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, 137, 'Probe ' || x.c, '{a}', '{a}', 'urn:decentraland:matic:collections-v2:' || x.c, true, true, false, 1, 1, 1, now() \
             FROM (VALUES ('{hot}'), ('{rare}')) x(c); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:' || x.c || ':0', '{a}', 'rare', 1, 999, 1, 5, 'i', 'Item', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now() \
             FROM (VALUES ('{hot}'), ('{rare}')) x(c); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', '{hot}', g, '{a}', 0, g, g, 100 + g, g, 0, 100 + g, 1000 + g FROM generate_series(1, 600) g; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT 'matic', '{hot}', g, 2000 + g, 1 FROM generate_series(1, 600) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{rare}', g, '{a}', 0, g, g, 100 + g, g, 0, 100 + g FROM generate_series(1001, 1600) g;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let all = LastSale {
            ethereum: true,
            matic: true,
        };
        let mut conn = pool.acquire().await.unwrap();
        let mut walks = async |q: &[(&str, &str)], total: i64| {
            let mut q = q.to_vec();
            q.push(("sortBy", "recently_sold"));
            let f = parse_filters(&pairs(&q)).unwrap();
            walked_page(
                &mut conn,
                &f,
                sources_for(&f),
                None,
                1,
                0,
                now,
                None,
                all,
                total,
            )
            .await
            .unwrap()
            .is_some()
        };
        let rare_only = [("contractAddress", rare)];
        assert!(
            walks(&[], 500).await,
            "the newest sales match the whole set"
        );
        assert!(
            !walks(&rare_only, 500).await,
            "no sale of the collection among the 250 newest"
        );
        assert!(
            walks(&rare_only, 1300).await,
            "fewer rows than the budget: the walk reads them all"
        );
        assert!(!walks(&rare_only, 300).await, "too few candidates to walk");
        assert!(
            !walks(&[], 300).await,
            "too few candidates: sorted whole even where the walk would fill"
        );
        assert!(
            walks(&rare_only, 1200).await,
            "a budget of exactly the network's 600 rows reads them all"
        );
        assert!(
            !walks(&rare_only, 1198).await,
            "one row short of them bounds the walk"
        );
        assert!(
            !walks(&[("contractAddress", rare), ("owner", a)], 500).await,
            "an owner's page is sorted whole"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "UPDATE shop.nft SET sold_at = 1 WHERE contract_address = '{rare}' AND token_id = 1001; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) VALUES ('matic', '{rare}', 1001, 1, 1);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            !walks(&rare_only, 500).await,
            "sales older than the budget are not reached"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) VALUES ('matic', '{rare}', 1002, 9000, 1);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            !walks(&rare_only, 500).await,
            "a recent latest sale, but no recent legacy order"
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "UPDATE shop.nft SET sold_at = 9000 WHERE contract_address = '{rare}' AND token_id = 1003;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            walks(&rare_only, 500).await,
            "both parts fill the window early"
        );
        // A tie as large as the budget: 600 tokens of one collection sold
        // at the same second, newest, then two of another at that second,
        // past them in the index. The budget's rows hold none of the
        // second collection's: the walk misses without reading the rest of
        // the tie, and the page is sorted whole.
        let tied = "0x00000000000000000000000000000000000000e1";
        let after = "0x00000000000000000000000000000000000000e2";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, 137, 'Probe ' || x.c, '{a}', '{a}', 'urn:decentraland:matic:collections-v2:' || x.c, true, true, false, 1, 1, 1, now() \
             FROM (VALUES ('{tied}'), ('{after}')) x(c); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:' || x.c || ':0', '{a}', 'rare', 1, 999, 1, 5, 'i', 'Item', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now() \
             FROM (VALUES ('{tied}'), ('{after}')) x(c); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', x.c, g, '{a}', 0, g, g, 100 + g, g, 0, 100 + g, 9500 \
             FROM (VALUES ('{tied}', 600), ('{after}', 2)) x(c, n), generate_series(1, x.n) g; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT 'matic', x.c, g, 9500, 1 FROM (VALUES ('{tied}', 600), ('{after}', 2)) x(c, n), generate_series(1, x.n) g;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let after_only = [("contractAddress", after)];
        assert!(
            !walks(&after_only, 500).await,
            "the budget's 250 rows are all of the tie's first collection"
        );
        assert!(
            walks(&after_only, 1300).await,
            "a budget past the tie reaches the second collection"
        );
        let mut q = after_only.to_vec();
        q.push(("sortBy", "recently_sold"));
        let f = parse_filters(&pairs(&q)).unwrap();
        let s = sources_for(&f);
        let (sql, args) = build_nfts_page(&f, s, None, 2, 0, now, None, false, all, None);
        let whole: Vec<(String, String, Option<i64>)> =
            sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                .fetch_all(&pool)
                .await
                .unwrap()
                .iter()
                .map(|r| {
                    (
                        r.get("contract_address"),
                        r.get("token_text"),
                        r.get("sold_at"),
                    )
                })
                .collect();
        let sold = |token: &str| (after.to_string(), token.to_string(), Some(9500));
        assert_eq!(whole, vec![sold("1"), sold("2")], "the whole sort's page");
        // The index rows the missed walk inspects, read from its plan with
        // the indexes preferred: the budget's, and one past it to learn
        // that the index holds more.
        let budget: i32 = 250;
        let (sql, args) = build_nfts_page(
            &f,
            s,
            None,
            1,
            0,
            now,
            None,
            false,
            all,
            Some(SoldBudget::rows(budget.into())),
        );
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql("SET LOCAL enable_seqscan = off; SET LOCAL enable_bitmapscan = off")
            .execute(&mut *tx)
            .await
            .unwrap();
        let plan: serde_json::Value = sqlx::query_scalar_with(
            sqlx::AssertSqlSafe(format!("EXPLAIN (ANALYZE, FORMAT JSON) {sql}")),
            args,
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        fn inspected(node: &serde_json::Value, out: &mut Vec<(String, f64)>) {
            let index = node["Index Name"].as_str().unwrap_or_default();
            if index == "nft_last_sale_recent_idx" || index == "nft_sold_order_idx" {
                let rows = node["Actual Rows"].as_f64().unwrap_or_default()
                    * node["Actual Loops"].as_f64().unwrap_or_default();
                out.push((index.to_string(), rows));
            }
            for child in node["Plans"].as_array().into_iter().flatten() {
                inspected(child, out);
            }
        }
        let mut reads = Vec::new();
        inspected(&plan[0]["Plan"], &mut reads);
        assert!(
            reads.iter().any(|r| r.1 > 0.0),
            "the walk reads its index: {reads:?}"
        );
        assert!(
            reads.iter().all(|r| r.1 <= f64::from(budget + 1)),
            "at most the budget and one row past it: {reads:?}"
        );
        drop(conn);
        own.drop().await;
    }

    /// A contract address and token id held on both networks, sold at the
    /// same second or never: the recently sold sort orders the pair by
    /// network, so a page boundary between them falls in the same place in
    /// the walk and the whole sort.
    #[tokio::test]
    async fn a_token_on_both_networks_pages_by_network() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftbothnets").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        crate::market::trade_events::tests::publish_cursors_at(
            &pool,
            chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc()),
        )
        .await;
        let c = "0x00000000000000000000000000000000000000c7";
        let a = "0x00000000000000000000000000000000000000aa";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Twin', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 1, 'Twin', '{a}', '{a}', 'urn:decentraland:ethereum:collections-v1:twin', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 99, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 0, 1, 'wearable_v1', 'urn:decentraland:ethereum:collections-v1:twin:w0', '{a}', 'rare', 1, 99, 0, 0, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', '{c}', g, '{a}', 0, g, g, 100 + g, g, 0, 100 + g, CASE WHEN g <= 2 THEN 700 END FROM generate_series(1, 4) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'ethereum', '{c}', g, '{a}', 'w0', g, g, 100 + g, g, 0, 100 + g, CASE WHEN g <= 2 THEN 700 END FROM generate_series(1, 4) g; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT x.n, '{c}', 1, 700, 1 FROM (VALUES ('matic'), ('ethereum')) x(n);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let f = parse_filters(&pairs(&[("sortBy", "recently_sold")])).unwrap();
        let s = sources_for(&f);
        let all = LastSale {
            ethereum: true,
            matic: true,
        };
        let page = |skip: i64, walk: Option<SoldBudget>| {
            let pool = pool.clone();
            let f = f.clone();
            async move {
                let (sql, args) =
                    build_nfts_page(&f, s, None, 1, skip, now, None, false, all, walk);
                sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_all(&pool)
                    .await
                    .unwrap()
                    .iter()
                    .map(|r| {
                        (
                            r.get::<String, _>("token_text"),
                            r.get::<Option<i64>, _>("sold_at"),
                            r.get::<String, _>("network"),
                        )
                    })
                    .collect::<Vec<_>>()
            }
        };
        let row = |token: &str, sold: Option<i64>, net: &str| {
            vec![(token.to_string(), sold, net.to_string())]
        };
        let want = [
            row("1", Some(700), "ethereum"),
            row("1", Some(700), "matic"),
            row("2", Some(700), "ethereum"),
            row("2", Some(700), "matic"),
            row("3", None, "ethereum"),
            row("3", None, "matic"),
        ];
        for (skip, want) in want.iter().enumerate() {
            let skip = super::super::casts::len_i64(skip);
            for walk in [None, Some(SoldBudget::default()), Some(SoldBudget::rows(8))] {
                assert_eq!(&page(skip, walk).await, want, "skip={skip} walk={walk:?}");
            }
        }
        own.drop().await;
    }

    /// A contract address and token id listed on both networks: the
    /// on-sale read prices each network's token from its own `on_sale` row
    /// exactly as the per-row lookup over every token does, on the legs
    /// after a drain (or the live trades with reads off). Polygon's token 1
    /// is listed at 9 and Ethereum's at 55; Ethereum's token 2 has a legacy
    /// order at 40 over a listing at 30, and its token 3 two listings (the
    /// later, 8, wins). Polygon's token 4 is listed by an address that does
    /// not hold it. The sorts order twins by contract and token only, so
    /// the pages are compared as sets.
    #[tokio::test]
    async fn on_sale_rows_price_a_token_on_both_networks_like_the_lookup() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftsaletwins").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        let at = chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc());
        crate::market::trade_events::tests::publish_cursors_at(&pool, at).await;
        let c = "0x00000000000000000000000000000000000000c8";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Twin', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 1, 'Twin', '{a}', '{a}', 'urn:decentraland:ethereum:collections-v1:twin', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 99, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 0, 1, 'wearable_v1', 'urn:decentraland:ethereum:collections-v1:twin:w0', '{a}', 'rare', 1, 99, 0, 0, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, CASE WHEN g = 4 THEN '{b}' ELSE '{a}' END, 0, g, g, 100 + g, g, 0, 100 + g FROM generate_series(1, 4) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'ethereum', '{c}', g, '{a}', 'w0', g, g, 100 + g, g, 0, 100 + g FROM generate_series(1, 4) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('ethereum', '{c}', 2, 'o1', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', 40, 4000000000000, 10, 10, 1, 0); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             SELECT md5('t' || v.n)::uuid, v.net, CASE v.net WHEN 'MATIC' THEN 137 ELSE 1 END, 's' || v.n, 'h' || v.n, '{{}}', '{a}', 'public_nft_order', \
                    '2100-01-01', '2000-01-01', CASE v.net WHEN 'MATIC' THEN '{matic}' ELSE '{ethereum}' END, timestamp '2023-01-01' + make_interval(days => v.n) \
             FROM (VALUES (1, 'MATIC'), (2, 'ETHEREUM'), (3, 'MATIC'), (4, 'ETHEREUM'), (5, 'ETHEREUM'), (6, 'MATIC'), (7, 'ETHEREUM')) v(n, net); \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             SELECT md5(d || n)::uuid, md5('t' || n)::uuid, d::shop.asset_direction_type, CASE d WHEN 'sent' THEN 3 ELSE 1 END, \
                    CASE d WHEN 'sent' THEN '{c}' ELSE '0xmana' END, '0x' \
             FROM generate_series(1, 7) n, (VALUES ('sent'), ('received')) x(d); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
             SELECT md5('sent' || v.n)::uuid, v.token FROM (VALUES (1, '1'), (2, '1'), (3, '2'), (4, '3'), (5, '3'), (6, '4'), (7, '2')) v(n, token); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) \
             SELECT md5('received' || v.n)::uuid, v.price FROM (VALUES (1, 9), (2, 55), (3, 3), (4, 7), (5, 8), (6, 6), (7, 30)) v(n, price); \
             INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) SELECT id, lower(network), 'open', 0 FROM shop.trades;",
            matic = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0,
            ethereum = crate::market::trade_events::marketplaces(ChainNet::Ethereum)[0].0,
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id)
             VALUES ('nft', 'matic', 0, 100, 100, 100, $1, true, 137), ('nft', 'ethereum', 0, 100, 100, 100, $1, true, 1)",
        )
        .bind(at)
        .execute(&pool)
        .await
        .unwrap();
        // Builds the legs (read with reads on) and checks them against the
        // live trades.
        crate::market::trade_listing::test_support::assert_matches_live_at(&pool, at.unwrap())
            .await;
        type Priced = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<chrono::NaiveDateTime>,
        );
        let priced = |rows: Vec<sqlx::postgres::PgRow>| -> Vec<Priced> {
            let mut out: Vec<Priced> = rows
                .iter()
                .map(|r| {
                    (
                        r.get("network"),
                        r.get("token_text"),
                        r.get("price_text"),
                        r.get("v3_price_text"),
                        r.get("v3_created_at"),
                    )
                })
                .collect();
            out.sort();
            out
        };
        const PRICED: &str = "p.network, p.token_text, p.order_price::text AS price_text, \
                              p.v3_price::text AS v3_price_text, p.v3_created_at";
        let f = parse_filters(&pairs(&[("isOnSale", "true"), ("sortBy", "cheapest")])).unwrap();
        let s = sources_for(&f);
        let ((page, args), (total, total_args)) = build_nfts_query(&f, s, None, 50, 0, now, None);
        assert!(page.contains(ON_SALE_JOIN), "{page}");
        let got = sqlx::query_with(
            sqlx::AssertSqlSafe(format!("SELECT {PRICED} FROM ({page}) p")),
            args,
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut bld = Builder::new();
        let (prefix, legs, _) = candidate_legs(
            &mut bld,
            &f,
            s,
            None,
            now,
            None,
            Candidates::Every,
            true,
            LastSale::default(),
            SoldPart::Whole,
        );
        let mut wheres = Vec::new();
        push_filters(&mut bld, &f, &mut wheres);
        bld.push(&format!(
            "WITH {prefix}listed AS ({}) SELECT {} FROM listed p WHERE {}",
            legs.join(" UNION ALL "),
            PRICED.replace("p.token_text", "p.token_id::text AS token_text"),
            wheres.join(" AND ").replace("c.", "p.")
        ));
        assert!(!bld.sql.contains(ON_SALE_JOIN), "{}", bld.sql);
        let want = sqlx::query_with(sqlx::AssertSqlSafe(bld.sql), bld.args)
            .fetch_all(&pool)
            .await
            .unwrap();
        let (got, want) = (priced(got), priced(want));
        assert_eq!(got, want);
        let prices: Vec<(&str, &str, Option<&str>)> = got
            .iter()
            .map(|(net, token, price, _, _)| (net.as_str(), token.as_str(), price.as_deref()))
            .collect();
        assert_eq!(
            prices,
            [
                ("ethereum", "1", Some("55")),
                ("ethereum", "2", Some("40")),
                ("ethereum", "3", Some("8")),
                ("matic", "1", Some("9")),
                ("matic", "2", Some("3")),
            ]
        );
        let total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), total_args)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(total, 5);
        // The Polygon feed pages before loading metadata. Check every projected
        // value with both sale publications, including the empty-page sentinel.
        let polygon = parse_filters(&pairs(&[
            ("network", "MATIC"),
            ("isOnSale", "true"),
            ("sortBy", "recently_listed"),
        ]))
        .unwrap();
        let sources = sources_for(&polygon);
        for last_sale in [LastSale::default(), LastSale::of(&[ChainNet::Matic])] {
            for (first, skip) in [(24, 0), (1, 1), (24, 2)] {
                let (reference, args) = build_nfts_page(
                    &polygon, sources, None, first, skip, now, None, false, last_sale, None,
                );
                let expected: Vec<serde_json::Value> = sqlx::query_scalar_with(
                    sqlx::AssertSqlSafe(format!("SELECT to_jsonb(p) FROM ({reference}) p")),
                    args,
                )
                .fetch_all(&pool)
                .await
                .unwrap();
                let (combined, args) = build_nfts_on_sale(
                    &polygon, sources, None, first, skip, now, None, last_sale, false,
                );
                let got = sqlx::query_with(
                    sqlx::AssertSqlSafe(format!(
                        "SELECT p.on_sale_capped_total, CASE WHEN p.contract_address IS NOT NULL
                         THEN to_jsonb(p) - 'on_sale_capped_total' END AS page_row FROM ({combined}) p"
                    )),
                    args,
                )
                .fetch_all(&pool)
                .await
                .unwrap();
                assert_eq!(got[0].get::<i64, _>("on_sale_capped_total"), 2);
                let page: Vec<_> = got
                    .iter()
                    .filter_map(|r| r.get::<Option<serde_json::Value>, _>("page_row"))
                    .collect();
                assert_eq!(page, expected);
            }
        }
        // Through the route: the page and its total, a window past the last
        // row (no rows, the same total) and a filter nothing matches.
        let state = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        let route = |q: &'static [(&'static str, &'static str)], first: i64, skip: i64| {
            let (state, pool) = (&state, pool.clone());
            async move {
                let f = parse_filters(&pairs(q)).unwrap();
                let mut tx = pool.begin().await.unwrap();
                let (page, total) = list_page_at(
                    state,
                    &f,
                    first,
                    skip,
                    sources_for(&f),
                    &mut tx,
                    chrono::DateTime::from_timestamp_millis(now).unwrap(),
                    LastSale::default(),
                )
                .await
                .unwrap();
                (page.len(), total)
            }
        };
        let on_sale = &[("isOnSale", "true"), ("sortBy", "cheapest")];
        assert_eq!(route(on_sale, 50, 0).await, (5, 5));
        assert_eq!(route(on_sale, 2, 4).await, (1, 5));
        assert_eq!(route(on_sale, 2, 5).await, (0, 5));
        assert_eq!(route(on_sale, 24, 100).await, (0, 5));
        let nobody = &[
            ("isOnSale", "true"),
            ("owner", "0x00000000000000000000000000000000000000bb"),
        ];
        assert_eq!(route(nobody, 24, 0).await, (0, 0));
        // The Account boundary contains one of two same-contract, same-token
        // candidates with identical mint times. Insert Polygon's twin first.
        let seller = "0x00000000000000000000000000000000000000cd";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, wearable_id,
                                   issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
             SELECT n, '{c}', id, '{seller}', 0, 'w0', id, 1, 200, 1, 0, 200
             FROM (SELECT 'matic' AS n, generate_series(101,124) AS id UNION ALL SELECT 'ethereum',124) twins;
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address,
                                          status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log)
             SELECT network, contract_address, token_id, network || token_id::text, '{c}',
                    'open', owner, 1, 4000000000000, 1, 1, 1, 0 FROM shop.nft WHERE owner='{seller}'"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let account = parse_filters(&pairs(&[
            ("isOnSale", "true"),
            ("owner", seller),
            ("first", "24"),
            ("skip", "0"),
        ]))
        .unwrap();
        let (sql, args) = build_nfts_on_sale(
            &account,
            sources_for(&account),
            None,
            24,
            0,
            now,
            None,
            LastSale::default(),
            false,
        );
        let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(rows.len(), 24);
        assert!(
            rows.iter()
                .all(|row| row.get::<i64, _>("on_sale_capped_total") == 25)
        );
        assert_eq!(rows[23].get::<String, _>("network"), "ethereum");
        assert_eq!(rows[23].get::<String, _>("token_text"), "124");
        let generation = super::super::account_listing::build(&pool).await.unwrap();
        super::super::account_listing::activate(&pool, generation)
            .await
            .unwrap();
        let utc = chrono::DateTime::from_timestamp_millis(now).unwrap();
        let parity = async |requested: &str, expected_total: i64, utc: chrono::DateTime<Utc>| {
            let f = parse_filters(&pairs(&[
                ("owner", requested),
                ("isOnSale", "true"),
                ("first", "24"),
                ("skip", "0"),
            ]))
            .unwrap();
            let mut snapshot = pool.begin().await.unwrap();
            let mut snapshots = Vec::new();
            for published in [None, Some(generation)] {
                let f = NftFilters {
                    account_generation: published,
                    ..f.clone()
                };
                let (mut page, total) = list_page_at(
                    &state,
                    &f,
                    24,
                    0,
                    sources_for(&f),
                    &mut snapshot,
                    utc,
                    LastSale::default(),
                )
                .await
                .unwrap();
                assert_eq!(total, expected_total);
                let wanted: Vec<_> = page
                    .iter()
                    .filter(|r| r.order.is_none())
                    .map(|r| {
                        (
                            r.nft.network.db_name().to_owned(),
                            r.nft.contract_address.clone(),
                            r.nft.token_id.clone(),
                            r.nft.owner.clone(),
                        )
                    })
                    .collect();
                let mut orders = if published.is_some() {
                    super::super::account_listing::trade_orders(
                        &mut snapshot,
                        utc.naive_utc(),
                        super::super::trades::mirrored_since(&state.settings, utc.naive_utc()),
                        &wanted,
                    )
                    .await
                    .unwrap()
                } else {
                    super::super::orders::open_trade_orders_on(
                        &state,
                        &mut *snapshot,
                        &wanted,
                        utc.naive_utc(),
                    )
                    .await
                    .unwrap()
                };
                for row in &mut page {
                    if row.order.is_none() {
                        row.order = orders.remove(&(
                            row.nft.network.db_name().to_owned(),
                            row.nft.contract_address.clone(),
                            row.nft.token_id.clone(),
                        ));
                        row.nft.active_order_id = row.order.as_ref().map(|o| o.id.clone());
                    }
                }
                if requested == a {
                    assert!(page.iter().any(|r| {
                        r.order
                            .as_ref()
                            .is_some_and(|o| o.trade_id.as_deref() == Some(""))
                    }));
                    assert!(page.iter().any(|r| r.order.as_ref().is_some_and(|o| {
                        o.trade_id.as_deref().is_some_and(|id| !id.is_empty())
                    })));
                } else {
                    assert_eq!(page.last().unwrap().nft.network.db_name(), "ethereum");
                }
                snapshots.push(serde_json::to_value((&page, total)).unwrap());
            }
            assert_eq!(snapshots[0], snapshots[1]);
            snapshot.rollback().await.unwrap();
            snapshots.remove(0)
        };
        parity(seller, 25, utc).await;
        parity(a, 5, utc).await;

        // Every seller's on-sale page: each window, its total and its v3
        // orders through both readers on one snapshot, as the route serves
        // them (all three sources).
        let sources = Sources {
            collections: true,
            names: true,
            land: state.land_network().is_some(),
        };
        let listed = async |first: i64, skip: i64| {
            let f = parse_filters(&pairs(&[("isOnSale", "true")])).unwrap();
            let mut snapshot = pool.begin().await.unwrap();
            let mut snapshots = Vec::new();
            for published in [None, Some(generation)] {
                let f = NftFilters {
                    account_generation: published,
                    ..f.clone()
                };
                let (mut page, total) = list_page_at(
                    &state,
                    &f,
                    first,
                    skip,
                    sources,
                    &mut snapshot,
                    utc,
                    LastSale::default(),
                )
                .await
                .unwrap();
                let wanted: Vec<_> = page
                    .iter()
                    .filter(|r| r.order.is_none())
                    .map(|r| {
                        (
                            r.nft.network.db_name().to_owned(),
                            r.nft.contract_address.clone(),
                            r.nft.token_id.clone(),
                            r.nft.owner.clone(),
                        )
                    })
                    .collect();
                let since = super::super::trades::mirrored_since(&state.settings, utc.naive_utc());
                let mut orders = if published.is_some() {
                    super::super::account_listing::trade_orders(
                        &mut snapshot,
                        utc.naive_utc(),
                        since,
                        &wanted,
                    )
                    .await
                    .unwrap()
                } else {
                    super::super::orders::open_trade_orders_on(
                        &state,
                        &mut *snapshot,
                        &wanted,
                        utc.naive_utc(),
                    )
                    .await
                    .unwrap()
                };
                for row in &mut page {
                    if row.order.is_none() {
                        row.order = orders.remove(&(
                            row.nft.network.db_name().to_owned(),
                            row.nft.contract_address.clone(),
                            row.nft.token_id.clone(),
                        ));
                        row.nft.active_order_id = row.order.as_ref().map(|o| o.id.clone());
                    }
                }
                snapshots.push(serde_json::to_value((&page, total)).unwrap());
            }
            snapshot.rollback().await.unwrap();
            assert_eq!(snapshots[0], snapshots[1], "first {first}, skip {skip}");
            let (page, total): (Vec<serde_json::Value>, i64) =
                serde_json::from_value(snapshots.remove(0)).unwrap();
            (page.len(), total)
        };
        // The window's edge is LISTED_PAGE_WINDOW (first + skip = 1,000).
        let windows = [
            (24, 0),
            (1, 0),
            (1, 1),
            (5, 3),
            (100, 0),
            (24, 20),
            (24, 976),
        ];
        let mut counted = Vec::new();
        for (first, skip) in windows {
            counted.push(listed(first, skip).await);
        }
        assert_eq!(
            counted,
            [
                (24, 30),
                (1, 30),
                (1, 30),
                (5, 30),
                (30, 30),
                (10, 30),
                (0, 30)
            ]
        );
        // The total is capped as the exact reader's: at most `cap`, with the
        // page unchanged (the route's cap is MAX_WINDOW).
        let mut snapshot = pool.begin().await.unwrap();
        let since = super::super::trades::mirrored_since(&state.settings, utc.naive_utc());
        let (uncapped, total) = super::super::account_listing::listed_page_keys(
            &mut snapshot,
            sources,
            (5, 0),
            utc,
            since,
            MAX_WINDOW,
        )
        .await
        .unwrap()
        .expect("no signer bumps");
        assert_eq!(total, 30);
        for (cap, capped) in [(29, 29), (30, 30), (31, 30), (3, 3)] {
            let (keys, total) = super::super::account_listing::listed_page_keys(
                &mut snapshot,
                sources,
                (5, 0),
                utc,
                since,
                cap,
            )
            .await
            .unwrap()
            .expect("no signer bumps");
            assert_eq!(total, capped, "cap {cap}");
            let wire = |keys: &[super::super::account_listing::Key]| -> Vec<String> {
                keys.iter()
                    .map(|k| format!("{}-{}-{}", k.chain_id, k.contract, k.token_id))
                    .collect()
            };
            assert_eq!(wire(&keys), wire(&uncapped), "cap {cap}");
        }
        snapshot.rollback().await.unwrap();
        // A signer index raised past the trade fold voids that signer's v3
        // listings on its network while the cursor catches up. Each row reads
        // the bumps of its own seller: `b`'s bump leaves the page as it is,
        // `a`'s voids `a`'s two Polygon listings (tokens 1 and 2).
        let bump = async |block: i64, caller: &str| {
            sqlx::query(
                "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
                 VALUES ('matic', $1, 0, 1, $2, 'signer_index_increased', $3, 1, '0x1')",
            )
            .bind(block)
            .bind(crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0)
            .bind(caller)
            .execute(&pool)
            .await
            .unwrap();
        };
        bump(11, b).await;
        assert_eq!(listed(24, 0).await, (24, 30));
        assert_eq!(listed(100, 0).await, (30, 30));
        bump(12, a).await;
        assert_eq!(listed(24, 0).await, (24, 28));
        assert_eq!(listed(100, 0).await, (28, 28));
        sqlx::query(
            "DELETE FROM shop.trade_event WHERE network = 'matic' AND block_number IN (11, 12)",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(listed(24, 0).await, (24, 30));
        // Past the lookup's limit the page joins the signers. Each case bumps
        // `eth` signers on Ethereum and `matic` on Polygon: fillers that match
        // no seller, `b` on Polygon (no listing of `b`'s), and `a`, who lists
        // on both networks, on one or both, so a bump read from the wrong
        // network moves other rows. On each snapshot the joined statement and
        // today's lookup give the same keys and total; through the route,
        // the shape the counts pick gives the exact reader's page.
        let since = super::super::trades::mirrored_since(&state.settings, utc.naive_utc());
        let keys_of = |keys: &[super::super::account_listing::Key]| -> Vec<String> {
            keys.iter()
                .map(|k| {
                    format!(
                        "{}-{}-{}-{}",
                        k.chain_id, k.contract, k.token_id, k.minted_at
                    )
                })
                .collect()
        };
        let mut shapes = Vec::new();
        for (eth, matic, a_on, total) in [
            (17, 2, [true, false], 28),
            (2, 17, [false, true], 28),
            (16, 16, [false, true], 28),
            (17, 17, [true, true], 26),
        ] {
            let fillers = |n: usize, from: usize| -> Vec<String> {
                (from..from + n)
                    .map(|i| format!("0x{:040x}", 4096 + i))
                    .collect()
            };
            let mut eth_callers = fillers(eth - usize::from(a_on[0]), 0);
            let mut matic_callers = fillers(matic - 1 - usize::from(a_on[1]), 1000);
            matic_callers.push(b.to_owned());
            for (on, callers) in a_on.into_iter().zip([&mut eth_callers, &mut matic_callers]) {
                if on {
                    callers.push(a.to_owned());
                }
            }
            for (net, callers) in [
                (ChainNet::Ethereum, &eth_callers),
                (ChainNet::Matic, &matic_callers),
            ] {
                assert_eq!(
                    callers.len(),
                    if net == ChainNet::Ethereum {
                        eth
                    } else {
                        matic
                    }
                );
                sqlx::query(
                    "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
                     SELECT $1, 10 + g.i, 0, 1, $2, 'signer_index_increased', g.caller, 1, '0x1'
                     FROM unnest($3::text[]) WITH ORDINALITY g(caller, i)",
                )
                .bind(net.db_name())
                .bind(crate::market::trade_events::marketplaces(net)[0].0)
                .bind(callers)
                .execute(&pool)
                .await
                .unwrap();
            }
            shapes.push(super::super::account_listing::listed_shape(eth, matic));
            let rows = usize::try_from(total).unwrap();
            assert_eq!(listed(100, 0).await, (rows, total), "{eth}, {matic}");
            assert_eq!(listed(24, 0).await, (24, total), "{eth}, {matic}");
            let mut snapshot = pool.begin().await.unwrap();
            let mut pages = Vec::new();
            for joined in [false, true] {
                let (keys, total) = super::super::account_listing::listed_page_keys_shaped(
                    &mut snapshot,
                    sources,
                    (100, 0),
                    utc,
                    since,
                    joined,
                )
                .await
                .unwrap();
                pages.push((keys_of(&keys), total));
            }
            snapshot.rollback().await.unwrap();
            assert_eq!(pages[0], pages[1], "{eth}, {matic}");
            assert_eq!(pages[0].1, total, "{eth}, {matic}");
            // `a`'s v3-only listings leave on the bumped networks only:
            // Ethereum's tokens 1 and 3 (token 2 keeps its legacy order),
            // Polygon's 1 and 2.
            let listed_on = |chain: i64, token: &str| {
                pages[0]
                    .0
                    .iter()
                    .any(|k| k.starts_with(&format!("{chain}-{c}-{token}-")))
            };
            for (on, chain, tokens) in [(a_on[0], 1, ["1", "3"]), (a_on[1], 137, ["1", "2"])] {
                for token in tokens {
                    assert_eq!(
                        listed_on(chain, token),
                        !on,
                        "{eth}, {matic}: {chain}-{token}"
                    );
                }
            }
            assert!(listed_on(1, "2"), "{eth}, {matic}");
            sqlx::query(
                "DELETE FROM shop.trade_event WHERE kind = 'signer_index_increased' AND block_number > 10",
            )
                .execute(&pool)
                .await
                .unwrap();
        }
        {
            use super::super::account_listing::ListedShape::{Joined, Lookup};
            assert_eq!(shapes, [Joined, Joined, Lookup, Joined]);
        }
        assert_eq!(listed(24, 0).await, (24, 30));
        // A contract index raised past the trade fold voids every v3 listing
        // on that venue and network, whoever signed it: Polygon's tokens 1
        // and 2, through the contract bits.
        sqlx::query(
            "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
             VALUES ('matic', 11, 0, 1, $1, 'contract_index_increased', $2, 1, '0x1')",
        )
        .bind(crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0)
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(listed(24, 0).await, (24, 28));
        assert_eq!(listed(100, 0).await, (28, 28));
        sqlx::query("DELETE FROM shop.trade_event WHERE network = 'matic' AND block_number = 11")
            .execute(&pool)
            .await
            .unwrap();
        // Expired legacy orders, at the page clock's millisecond: Ethereum's
        // token 2 falls back to its v3 listing at 30 (still on sale), and
        // one of the seller's Polygon tokens leaves the page.
        let expire = async |expires: i64| {
            sqlx::query(
                "UPDATE shop.nft_order SET expires_at = $1
                 WHERE (network, token_id) IN (('ethereum', 2), ('matic', 101))",
            )
            .bind(expires)
            .execute(&pool)
            .await
            .unwrap();
        };
        for (expires, total) in [(now - 1, 29), (now, 29), (now + 1, 30)] {
            expire(expires).await;
            let rows = usize::try_from(total).unwrap();
            assert_eq!(listed(100, 0).await, (rows, total), "expires at {expires}");
        }
        expire(4_000_000_000_000).await;
        // The wide statement. A flagged contract refuses its v3 listings
        // (Polygon's tokens 1 and 2) and keeps its legacy orders; a token
        // moved to a catalogue key the catalogue lacks leaves the page.
        sqlx::query(
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, refold_owed)
             VALUES ('matic', $1, 1, true)",
        )
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(listed(100, 0).await, (28, 28));
        sqlx::query(
            "DELETE FROM shop.nft_contract WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
        let move_item = async |item: i64| {
            sqlx::query(
                "UPDATE shop.nft SET item_id = $1
                 WHERE network = 'matic' AND contract_address = $2 AND token_id = 101",
            )
            .bind(item)
            .bind(c)
            .execute(&pool)
            .await
            .unwrap();
        };
        move_item(7).await;
        let missing: Vec<String> =
            sqlx::query_scalar("SELECT item_key FROM shop.account_listing_missing")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(missing, [format!("matic:{c}:7")]);
        assert_eq!(listed(100, 0).await, (29, 29));
        move_item(0).await;
        assert_eq!(listed(100, 0).await, (30, 30));

        // A mirrored copy is counted at equality. Its microsecond cutoff
        // changes a winning order even where another listing retains the NFT.
        let since = super::super::trades::mirrored_since(&state.settings, utc.naive_utc()).unwrap();
        sqlx::query("UPDATE shop.trades SET mirrored_from='test',mirrored_at=$1 +
            CASE id WHEN md5('t1')::uuid THEN interval '350 microseconds' ELSE interval '650 microseconds' END
            WHERE id IN (md5('t1')::uuid, md5('t5')::uuid)")
            .bind(since).execute(&pool).await.unwrap();
        for (us, total, eth_price) in [
            (349, 5, "8"),
            (350, 5, "8"),
            (351, 4, "8"),
            (649, 4, "8"),
            (650, 4, "8"),
            (651, 4, "7"),
        ] {
            let wire = parity(a, total, utc + chrono::Duration::microseconds(us)).await;
            let data = wire[0].as_array().unwrap();
            let token = |net: &str, id: &str| {
                data.iter()
                    .find(|row| row["nft"]["network"] == net && row["nft"]["tokenId"] == id)
            };
            assert_eq!(token("MATIC", "1").is_some(), us <= 350);
            assert_eq!(token("ETHEREUM", "3").unwrap()["order"]["price"], eth_price);
        }

        // At the same instant the millisecond page clock can still reject
        // a future fold while the order-detail clock has just admitted it.
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_at=$1 WHERE network='ethereum' AND indexer='nft'",
        )
        .bind(
            utc.naive_utc()
                + super::super::chain_walk::MAX_CLOCK_SKEW
                + chrono::Duration::microseconds(650),
        )
        .execute(&pool)
        .await
        .unwrap();
        let wanted = vec![(
            "ethereum".to_owned(),
            c.to_owned(),
            "3".to_owned(),
            a.to_owned(),
        )];
        let f = NftFilters {
            owner: Some(a.into()),
            is_on_sale: Some(true),
            ..NftFilters::default()
        };
        let mut connection = pool.acquire().await.unwrap();
        for (us, has_detail, expected_total) in [
            (649, false, 2),
            (650, true, 2),
            (999, true, 2),
            (1000, true, 4),
        ] {
            let instant = utc + chrono::Duration::microseconds(us);
            let mut snapshots = Vec::new();
            for published in [None, Some(generation)] {
                let f = NftFilters {
                    account_generation: published,
                    ..f.clone()
                };
                let (page, total) = list_page_at(
                    &state,
                    &f,
                    24,
                    0,
                    sources_for(&f),
                    &mut connection,
                    instant,
                    LastSale::default(),
                )
                .await
                .unwrap();
                assert_eq!(total, expected_total);
                let orders = if published.is_some() {
                    super::super::account_listing::trade_orders(
                        &mut connection,
                        instant.naive_utc(),
                        super::super::trades::mirrored_since(&state.settings, instant.naive_utc()),
                        &wanted,
                    )
                    .await
                    .unwrap()
                } else {
                    super::super::orders::open_trade_orders_on(
                        &state,
                        &mut *connection,
                        &wanted,
                        instant.naive_utc(),
                    )
                    .await
                    .unwrap()
                };
                assert_eq!(!orders.is_empty(), has_detail);
                snapshots.push(
                    serde_json::to_value((&page, total, orders.values().collect::<Vec<_>>()))
                        .unwrap(),
                );
            }
            assert_eq!(snapshots[0], snapshots[1]);
        }
        drop(connection);
        own.drop().await;
    }

    /// One collection on both networks, `fillers` Polygon tokens minted
    /// newest, then token 5000 on both networks with one mint time (a full
    /// tie on time, contract and token; Ethereum's row stored first when
    /// `eth_first`), then 30 older Polygon tokens. Each token has an open
    /// legacy order by its owner, one of seven sellers. The NFT cursors are
    /// published at `at`.
    async fn seed_listed_edge(
        pool: &PgPool,
        fillers: i64,
        eth_first: bool,
        at: Option<chrono::NaiveDateTime>,
    ) {
        let (matic_twin, eth_twin) = if eth_first { (3, 2) } else { (2, 3) };
        let c = "0x00000000000000000000000000000000000000e8";
        let a = "0x00000000000000000000000000000000000000aa";
        crate::market::trade_events::tests::publish_cursors_at(pool, at).await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Edge', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 1, 'Edge', '{a}', '{a}', 'urn:decentraland:ethereum:collections-v1:edge', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 9999, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('ethereum', '{c}', 0, 1, 'wearable_v1', 'urn:decentraland:ethereum:collections-v1:edge:w0', '{a}', 'rare', 1, 9999, 0, 0, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, wearable_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT t.network, '{c}', t.token, '0x' || lpad(to_hex(t.token % 7 + 1), 40, '0'), 0, 'w0', t.token, 1, t.minted, 1, 0, t.minted FROM ( \
                 SELECT 'matic' AS network, g AS token, 10000 + g AS minted, 1 AS n FROM generate_series(1, {fillers}) g \
                 UNION ALL SELECT 'matic', 5000, 500, {matic_twin} UNION ALL SELECT 'ethereum', 5000, 500, {eth_twin} \
                 UNION ALL SELECT 'matic', 6000 + g, 100 + g, 4 FROM generate_series(1, 30) g) t ORDER BY t.n, t.token; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             SELECT network, contract_address, token_id, network || token_id::text, '{c}', 'open', owner, 1, 4000000000000, 1, 1, 1, 0 \
             FROM shop.nft ORDER BY minted_at DESC, (network = 'ethereum') = {eth_first} DESC"
        )))
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id)
             VALUES ('nft', 'matic', 0, 100, 100, 100, COALESCE($1, timezone('UTC', now())), true, 137),
                    ('nft', 'ethereum', 0, 100, 100, 100, COALESCE($1, timezone('UTC', now())), true, 1)",
        )
        .bind(at)
        .execute(pool)
        .await
        .unwrap();
    }

    /// A page's rows as `network-token`.
    fn page_keys_of(page: &[NftResult]) -> Vec<String> {
        page.iter()
            .map(|r| format!("{}-{}", r.nft.network.db_name(), r.nft.token_id))
            .collect()
    }

    /// Every page of the account filters, in or past the projection's
    /// window, sorts in the account order (chain and kind break a full tie),
    /// so paging across the edge reads one order. Other filters keep their
    /// sort.
    #[test]
    fn every_page_of_the_account_filters_sorts_in_the_account_order() {
        let owner = "0x00000000000000000000000000000000000000aa";
        let sorted = |q: &[(&str, &str)], first: i64, skip: i64| {
            let f = parse_filters(&pairs(q)).unwrap();
            let (sql, _) = build_nfts_on_sale(
                &f,
                sources_for(&f),
                Some(LAND_MAINNET),
                first,
                skip,
                1_700_000_000_000,
                None,
                LastSale::default(),
                false,
            );
            sql.contains(ACCOUNT_PAGE_ORDER)
        };
        let listed = &[("isOnSale", "true")][..];
        let owned = &[("isOnSale", "true"), ("owner", owner)][..];
        let newest = &[("isOnSale", "true"), ("sortBy", "newest")][..];
        for (q, first, skip) in [
            (listed, 24, 0),
            (listed, 24, 976),
            (listed, 2, 999),
            (listed, 24, 1000),
            (listed, 24, 5000),
            (owned, 24, 0),
            (owned, 24, 24),
            (owned, 100, 0),
            (newest, 24, 0),
            (newest, 24, 1000),
        ] {
            assert!(sorted(q, first, skip), "{q:?} {first} {skip}");
        }
        let listed_at = &[("isOnSale", "true"), ("sortBy", "recently_listed")][..];
        let worn = &[("isOnSale", "true"), ("category", "wearable")][..];
        for q in [listed_at, worn] {
            assert!(!sorted(q, 24, 1000), "{q:?}");
        }
    }

    /// Every seller's on-sale page, paged across the projection's window
    /// (`first + skip` = 1,000) with a full tie at its edge, in either
    /// storage order of the tied rows: the projection ends its last window
    /// with Ethereum's twin, and the exact reader past the window orders the
    /// tie the same way, so the next page starts with Polygon's and the tied
    /// row is read once. The window before the edge is not empty and both
    /// readers answer it alike.
    ///
    /// Not a guard for the order itself: the legs already emit the twins in
    /// chain order, so this passes under an order without the identity
    /// columns too. `every_page_of_the_account_filters_sorts_in_the_account_order`
    /// pins the order; keep both.
    #[tokio::test]
    async fn a_full_tie_at_the_listed_window_edge_is_read_once() {
        for eth_first in [false, true] {
            let name = if eth_first {
                "listededgeeth"
            } else {
                "listededgematic"
            };
            let Some(own) = crate::market::tests::support::OwnDb::create(name).await else {
                return;
            };
            let pool = own.pool.clone();
            let now = 1_700_000_000_000;
            let utc = chrono::DateTime::from_timestamp_millis(now).unwrap();
            // Ethereum's twin is row 999: the last of the projection's window.
            seed_listed_edge(&pool, 999, eth_first, Some(utc.naive_utc())).await;
            let generation = super::super::account_listing::build(&pool).await.unwrap();
            super::super::account_listing::activate(&pool, generation)
                .await
                .unwrap();
            let state = MarketplaceState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                crate::market::Settings::for_tests(),
            );
            let sources = Sources {
                collections: true,
                names: true,
                land: state.land_network().is_some(),
            };
            let f = parse_filters(&pairs(&[("isOnSale", "true")])).unwrap();
            let mut snapshot = pool.begin().await.unwrap();
            let mut read = async |published: Option<i64>, first: i64, skip: i64| {
                let f = NftFilters {
                    account_generation: published,
                    ..f.clone()
                };
                let (page, total) = list_page_at(
                    &state,
                    &f,
                    first,
                    skip,
                    sources,
                    &mut snapshot,
                    utc,
                    LastSale::default(),
                )
                .await
                .unwrap();
                assert_eq!(total, 999 + 2 + 30, "eth_first {eth_first}");
                page_keys_of(&page)
            };
            let before = read(Some(generation), 24, 976).await;
            assert_eq!(read(None, 24, 976).await, before, "eth_first {eth_first}");
            assert_eq!(before.len(), 24);
            assert_eq!(
                before.last().unwrap(),
                "ethereum-5000",
                "eth_first {eth_first}"
            );
            // Past the window: the exact reader, in the same order.
            assert_eq!(
                read(None, 2, 999).await,
                ["ethereum-5000", "matic-5000"],
                "eth_first {eth_first}"
            );
            let after = read(None, 24, 1000).await;
            assert_eq!(
                after.first().unwrap(),
                "matic-5000",
                "eth_first {eth_first}"
            );
            assert!(after.iter().all(|k| !before.contains(k)), "{after:?}");
            drop(read);
            snapshot.rollback().await.unwrap();
            own.drop().await;
        }
    }

    /// Through the route, every seller's page counts each exact read by its
    /// reason with `page="listed"`: before a build, before its activation,
    /// and while more signers than `LISTED_SIGNER_CAP` have an index bump
    /// past a trade cursor. Served from the rows it counts nothing, with
    /// the signers looked up or, past `LISTED_SIGNER_LOOKUP`, joined, and
    /// every answer is the exact reader's. An explicit `sortBy=newest` is
    /// the same page.
    #[test]
    fn every_sellers_page_counts_its_exact_reads_by_reason() {
        let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let counted = |reason: &str| {
            handle
                .render()
                .lines()
                .filter(|l| {
                    l.starts_with("catalyst_account_listing_exact_reads_total{")
                        && l.contains(&format!("reason=\"{reason}\""))
                        && l.contains("page=\"listed\"")
                })
                .map(|l| l.rsplit(' ').next().unwrap().parse::<u64>().unwrap())
                .sum::<u64>()
        };
        dcl_metrics::with_local_recorder(&recorder, || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let Some(own) =
                        crate::market::tests::support::OwnDb::create("listedreasons").await
                    else {
                        return;
                    };
                    let pool = own.pool.clone();
                    seed_listed_edge(&pool, 3, false, None).await;
                    // The route reads descriptions from mirrors that have
                    // completed a pass.
                    sqlx::raw_sql(
                        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at)
                         SELECT m, n, 'test', timezone('UTC', now())
                         FROM unnest(ARRAY['collections', 'items']) m, unnest(ARRAY['ethereum', 'matic']) n",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                    // Local trades are this node's own (no upstream).
                    let state = MarketplaceState::new(
                        pool.clone(),
                        crate::http::Outbound::for_tests(),
                        crate::market::Settings {
                            data_writes_enabled: true,
                            ..crate::market::Settings::for_tests()
                        },
                    );
                    let f = parse_filters(&pairs(&[("isOnSale", "true"), ("first", "10")]))
                        .unwrap();
                    let newest = parse_filters(&pairs(&[
                        ("isOnSale", "true"),
                        ("first", "10"),
                        ("sortBy", "newest"),
                    ]))
                    .unwrap();
                    let read = async |f: &NftFilters| {
                        let (page, total) = match super::super::nfts::list_nfts(&state, f).await {
                            Ok(page) => page,
                            Err(r) => {
                                let status = r.status();
                                let body = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
                                panic!("{status}: {}", String::from_utf8_lossy(&body));
                            }
                        };
                        (page_keys_of(&page), total)
                    };
                    let page = async || read(&f).await;
                    let exact = page().await;
                    assert_eq!(exact.1, 3 + 2 + 30);
                    assert_eq!(counted("pre_cutover"), 1);
                    let generation = super::super::account_listing::build(&pool).await.unwrap();
                    assert_eq!(page().await, exact);
                    assert_eq!(counted("not_activated"), 1);
                    // `sortBy=newest` names the default sort, so it takes
                    // the same gate (and is counted there).
                    assert_eq!(read(&newest).await, exact);
                    assert_eq!(counted("not_activated"), 2);
                    super::super::account_listing::activate(&pool, generation)
                        .await
                        .unwrap();
                    assert_eq!(page().await, exact);
                    assert_eq!(read(&newest).await, exact);
                    // Served from the rows: no reason moved.
                    assert_eq!(counted("pre_cutover"), 1);
                    assert_eq!(counted("not_activated"), 2);
                    // Signer bumps past the Polygon trade cursor (folded at
                    // block 10), one signer a block.
                    let bump = |signers: usize| {
                        let pool = pool.clone();
                        async move {
                            sqlx::query(
                                "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, new_index, tx_hash)
                                 SELECT 'matic', 10 + g, 0, 1, $1, 'signer_index_increased', '0x' || lpad(to_hex(4096 + g), 40, '0'), 1, '0x1'
                                 FROM generate_series(1, $2) g",
                            )
                            .bind(crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0)
                            .bind(i32::try_from(signers).unwrap())
                            .execute(&pool)
                            .await
                            .unwrap();
                        }
                    };
                    let clear = async || {
                        sqlx::query("DELETE FROM shop.trade_event WHERE network = 'matic'")
                            .execute(&pool)
                            .await
                            .unwrap();
                    };
                    let lookup = super::super::account_listing::LISTED_SIGNER_LOOKUP;
                    let cap = super::super::account_listing::LISTED_SIGNER_CAP;
                    for signers in [lookup, lookup + 1, cap] {
                        bump(signers).await;
                        assert_eq!(page().await, exact, "{signers} signers");
                        assert_eq!(counted("signers"), 0, "{signers} signers");
                        clear().await;
                    }
                    assert_eq!(counted("pre_cutover"), 1);
                    assert_eq!(counted("not_activated"), 2);
                    bump(cap + 1).await;
                    assert_eq!(page().await, exact);
                    assert_eq!(counted("signers"), 1);
                    assert_eq!(counted("pre_cutover"), 1);
                    assert_eq!(counted("not_activated"), 2);
                    let reasons: Vec<_> = handle
                        .render()
                        .lines()
                        .filter(|l| l.starts_with("catalyst_account_listing_exact_reads_total{"))
                        .map(str::to_owned)
                        .collect();
                    assert_eq!(reasons.len(), 3, "{reasons:#?}");
                    own.drop().await;
                });
        });
    }

    /// A small owner's on-sale page of Polygon collection items reads that
    /// owner's tokens, each looking its listing up, and answers what the
    /// listed tokens' `on_sale` rows answer: the same ordered pages, prices
    /// and totals, at exactly [`LARGE_OWNER_TOKENS`] tokens and one past it
    /// (where the route keeps the listed tokens). Owner `a` lists five
    /// tokens with legacy orders and one with a v3 listing; `b`'s listing
    /// is not `a`'s.
    #[tokio::test]
    async fn a_small_owners_on_sale_page_reads_their_tokens_like_the_listed_ones() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftsaleowner").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        let at = chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc());
        crate::market::trade_events::tests::publish_cursors_at(&pool, at).await;
        let c = "0x00000000000000000000000000000000000000ca";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        let held = LARGE_OWNER_TOKENS;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Owned', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 5000, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, '{a}', 0, g, 1, 100 + g, 1, 0, 100 + g FROM generate_series(1, {held}) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', '{c}', 5000, '{b}', 0, 5000, 1, 100, 1, 0, 100); \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             SELECT 'matic', '{c}', v.token, 'o' || v.token, '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', v.seller, v.price, 4000000000000, 10 + v.token, 10 + v.token, 1, 0 \
             FROM (VALUES (1, '{a}', 50), (2, '{a}', 40), (3, '{a}', 30), (4, '{a}', 20), (5, '{a}', 10), (5000, '{b}', 1)) v(token, seller, price); \
             INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
             VALUES (md5('t1')::uuid, 'MATIC', 137, 's1', 'h1', '{{}}', '{a}', 'public_nft_order', '2100-01-01', '2000-01-01', '{marketplace}', timestamp '2023-01-02'); \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, extra) \
             VALUES (md5('sent1')::uuid, md5('t1')::uuid, 'sent', 3, '{c}', '0x'), (md5('received1')::uuid, md5('t1')::uuid, 'received', 1, '0xmana', '0x'); \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) VALUES (md5('sent1')::uuid, '6'); \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES (md5('received1')::uuid, 7); \
             INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block) SELECT id, 'matic', 'open', 0 FROM shop.trades; \
             ANALYZE shop.nft, shop.nft_order;",
            marketplace = crate::market::trade_events::marketplaces(ChainNet::Matic)[0].0,
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id)
             VALUES ('nft', 'matic', 0, 100, 100, 100, $1, true, 137)",
        )
        .bind(at)
        .execute(&pool)
        .await
        .unwrap();
        crate::market::trade_listing::test_support::assert_matches_live_at(&pool, at.unwrap())
            .await;
        let state = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        // The page (ordered keys with their prices) and the capped total of
        // one shape of the statement.
        type Page = (Vec<(String, String, Option<String>, Option<i64>)>, i64);
        let read = |f: NftFilters, first: i64, skip: i64, own_tokens: bool| {
            let pool = pool.clone();
            async move {
                let (sql, args) = build_nfts_on_sale(
                    &f,
                    sources_for(&f),
                    None,
                    first,
                    skip,
                    now,
                    None,
                    LastSale::default(),
                    own_tokens,
                );
                assert_eq!(
                    !sql.contains("on_sale AS MATERIALIZED ("),
                    own_tokens,
                    "{sql}"
                );
                let rows = sqlx::query_with(
                    sqlx::AssertSqlSafe(format!(
                        "SELECT p.on_sale_capped_total, p.contract_address, p.token_text, \
                                p.order_price::text AS price_text, p.order_created_at FROM ({sql}) p"
                    )),
                    args,
                )
                .fetch_all(&pool)
                .await
                .unwrap();
                let total: i64 = rows[0].get("on_sale_capped_total");
                let page = rows
                    .iter()
                    .filter(|r| r.get::<Option<String>, _>("contract_address").is_some())
                    .map(|r| {
                        (
                            r.get("contract_address"),
                            r.get("token_text"),
                            r.get("price_text"),
                            r.get("order_created_at"),
                        )
                    })
                    .collect();
                (page, total)
            }
        };
        let route = |f: NftFilters| {
            let (state, pool) = (&state, pool.clone());
            async move {
                let mut tx = pool.begin().await.unwrap();
                let (page, total) = list_page_at(
                    state,
                    &f,
                    24,
                    0,
                    sources_for(&f),
                    &mut tx,
                    chrono::DateTime::from_timestamp_millis(now).unwrap(),
                    LastSale::default(),
                )
                .await
                .unwrap();
                (page.len(), total)
            }
        };
        // At the bound, a read that is not an on-sale read of one owner's
        // Polygon collection items keeps the listed tokens.
        for q in [
            vec![("owner", a), ("isOnSale", "true")],
            vec![("network", "MATIC"), ("isOnSale", "true")],
            vec![("network", "ETHEREUM"), ("owner", a), ("isOnSale", "true")],
            vec![
                ("network", "MATIC"),
                ("owner", a),
                ("isOnSale", "true"),
                ("category", "ens"),
            ],
            vec![("network", "MATIC"), ("owner", a), ("sortBy", "cheapest")],
        ] {
            let f = parse_filters(&pairs(&q)).unwrap();
            let mut conn = pool.acquire().await.unwrap();
            assert!(
                !small_owner_on_sale(&mut conn, &f, sources_for(&f))
                    .await
                    .unwrap(),
                "{q:?}"
            );
        }
        // The same read with the NAMEs or LAND merged in (an owner's page
        // can merge them) keeps the listed tokens too.
        let f = parse_filters(&pairs(&[
            ("network", "MATIC"),
            ("owner", a),
            ("isOnSale", "true"),
        ]))
        .unwrap();
        // So does a lessor's page, which also reads tokens held for it.
        let lessor = NftFilters {
            unclaimed_land: vec![format!("{LAND_REGISTRY_MAINNET}-5")],
            ..f.clone()
        };
        let mut conn = pool.acquire().await.unwrap();
        assert!(
            !small_owner_on_sale(&mut conn, &lessor, sources_for(&lessor))
                .await
                .unwrap()
        );
        drop(conn);
        for merged in [
            Sources {
                names: true,
                ..sources_for(&f)
            },
            Sources {
                land: true,
                ..sources_for(&f)
            },
        ] {
            let mut conn = pool.acquire().await.unwrap();
            assert!(!small_owner_on_sale(&mut conn, &f, merged).await.unwrap());
        }
        for (held, many) in [(LARGE_OWNER_TOKENS, false), (LARGE_OWNER_TOKENS + 1, true)] {
            let mut conn = pool.acquire().await.unwrap();
            assert_eq!(
                holds_many(&mut conn, a).await.unwrap(),
                many,
                "{held} tokens"
            );
            drop(conn);
            for sort in ["cheapest", "recently_listed", "newest", "name"] {
                let f = parse_filters(&pairs(&[
                    ("network", "MATIC"),
                    ("owner", a),
                    ("isOnSale", "true"),
                    ("sortBy", sort),
                ]))
                .unwrap();
                let mut conn = pool.acquire().await.unwrap();
                assert_eq!(
                    small_owner_on_sale(&mut conn, &f, sources_for(&f))
                        .await
                        .unwrap(),
                    !many,
                    "{held} tokens, {sort}"
                );
                drop(conn);
                for (first, skip) in [(24, 0), (2, 3), (5, 6), (24, 100)] {
                    let own: Page = read(f.clone(), first, skip, true).await;
                    let listed: Page = read(f.clone(), first, skip, false).await;
                    assert_eq!(
                        own, listed,
                        "{held} tokens, {sort} first={first} skip={skip}"
                    );
                    assert_eq!(own.1, 6, "{held} tokens, {sort}");
                }
                assert_eq!(route(f.clone()).await, (6, 6), "{held} tokens, {sort}");
            }
            let cheapest = parse_filters(&pairs(&[
                ("network", "MATIC"),
                ("owner", a),
                ("isOnSale", "true"),
                ("sortBy", "cheapest"),
            ]))
            .unwrap();
            let prices: Vec<Option<String>> = read(cheapest, 24, 0, true)
                .await
                .0
                .into_iter()
                .map(|(_, _, price, _)| price)
                .collect();
            assert_eq!(
                prices,
                ["7", "10", "20", "30", "40", "50"].map(|p| Some(p.to_string())),
                "the v3 listing, then the legacy orders, cheapest first"
            );
            if !many {
                // One more held token: past the bound the route keeps the
                // listed tokens.
                sqlx::query(
                    "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
                     VALUES ('matic', $1, 4000, $2, 0, 4000, 1, 100, 1, 0, 100)",
                )
                .bind(c)
                .bind(a)
                .execute(&pool)
                .await
                .unwrap();
            }
        }
        own.drop().await;
    }

    /// An on-sale read's total in one statement with its page is capped
    /// as the separate count is: one past [`MAX_WINDOW`] in SQL, the
    /// window itself through the route, and exact at the window.
    #[tokio::test]
    async fn an_on_sale_total_is_capped_like_the_separate_count() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftsalecap").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        let c = "0x00000000000000000000000000000000000000c9";
        let a = "0x00000000000000000000000000000000000000aa";
        let listed = MAX_WINDOW + 1;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Many', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, {listed}, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c}', g, '{a}', 0, g, 1, 100, 1, 0, 100 FROM generate_series(1, {listed}) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             SELECT 'matic', '{c}', g, 'o' || g, '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', 'open', '{a}', g, 4000000000000, 10, 10, 1, 0 FROM generate_series(1, {listed}) g; \
             ANALYZE shop.nft, shop.nft_order;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let state = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        let f = parse_filters(&pairs(&[
            ("network", "MATIC"),
            ("isOnSale", "true"),
            ("sortBy", "recently_listed"),
        ]))
        .unwrap();
        let s = sources_for(&f);
        let read = |first: i64, skip: i64| {
            let (state, pool, f) = (&state, pool.clone(), f.clone());
            async move {
                let (sql, args) = build_nfts_on_sale(
                    &f,
                    s,
                    None,
                    first,
                    skip,
                    now,
                    None,
                    LastSale::default(),
                    false,
                );
                let capped: i64 = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_all(&pool)
                    .await
                    .unwrap()[0]
                    .get("on_sale_capped_total");
                let (total, args) = build_nfts_total(&f, s, None, now, None);
                let separate: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(total), args)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                let mut tx = pool.begin().await.unwrap();
                let (page, total) = list_page_at(
                    state,
                    &f,
                    first,
                    skip,
                    s,
                    &mut tx,
                    chrono::DateTime::from_timestamp_millis(now).unwrap(),
                    LastSale::default(),
                )
                .await
                .unwrap();
                (capped, separate, page.len(), total)
            }
        };
        assert_eq!(
            read(24, 0).await,
            (MAX_WINDOW + 1, MAX_WINDOW + 1, 24, MAX_WINDOW)
        );
        sqlx::query("DELETE FROM shop.nft_order WHERE order_id = 'o1'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(read(24, 0).await, (MAX_WINDOW, MAX_WINDOW, 24, MAX_WINDOW));
        assert_eq!(
            read(24, MAX_WINDOW - 1).await,
            (MAX_WINDOW, MAX_WINDOW, 1, MAX_WINDOW)
        );
        assert_eq!(
            read(24, MAX_WINDOW).await,
            (MAX_WINDOW, MAX_WINDOW, 0, MAX_WINDOW)
        );
        own.drop().await;
    }

    /// `sold_at` takes a token's latest sale from `shop.nft_last_sale` on
    /// the networks a read admits, the later of it and the legacy order;
    /// the recently sold sort orders by it across the collections, names and
    /// LAND. On a network not admitted, `sold_at` is the legacy order alone.
    #[tokio::test]
    async fn sold_at_takes_the_latest_sale_of_the_admitted_networks() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftsold").await else {
            return;
        };
        let pool = own.pool.clone();
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000aa";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 137, 'Pirates', '{a}', '{a}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{a}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             VALUES ('matic', '{c}', 1, '{a}', 0, 1, 1, 101, 1, 0, 101, 500), ('matic', '{c}', 2, '{a}', 0, 2, 2, 102, 2, 0, 102, NULL), \
                    ('matic', '{c}', 3, '{a}', 0, 3, 3, 103, 3, 0, 103, NULL), ('matic', '{c}', 4, '{a}', 0, 4, 4, 104, 4, 0, 104, 900); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('ethereum', '{DCL_REGISTRAR}', 1001, '{a}', 'name', 1, 105, 1, 0, 105); \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             VALUES ('{LAND_REGISTRY_MAINNET}', 5, 1, 1, '{a}', 1, 0); \
             INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address, amount) \
             VALUES ('ethereum', 7, 0, 600, 'order_successful', '0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539', '{LAND_REGISTRY_MAINNET}', 5, '{a}', '{a}', 1); \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             VALUES ('matic', '{c}', 1, 400, 10), ('matic', '{c}', 2, 800, 20), ('matic', '{c}', 3, 1000, 30), \
                    ('ethereum', '{DCL_REGISTRAR}', 1001, 950, 40), ('ethereum', '{LAND_REGISTRY_MAINNET}', 5, 990, 50);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let f = parse_filters(&pairs(&[("sortBy", "recently_sold")])).unwrap();
        let page = |last_sale: LastSale| {
            let pool = pool.clone();
            let f = f.clone();
            async move {
                // The compatibility route's sources: collections, names and LAND.
                let mut sources = sources_for(&f);
                sources.names = true;
                sources.land = true;
                let land = Some(LAND_MAINNET);
                let (sql, args) =
                    build_nfts_page(&f, sources, land, 10, 0, 1, None, false, last_sale, None);
                sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_all(&pool)
                    .await
                    .unwrap()
                    .iter()
                    .map(|r| {
                        (
                            r.get::<String, _>("token_text"),
                            r.get::<Option<i64>, _>("sold_at"),
                        )
                    })
                    .collect::<Vec<_>>()
            }
        };
        let row = |t: &str, s: Option<i64>| (t.to_string(), s);
        assert_eq!(
            page(LastSale {
                ethereum: true,
                matic: true
            })
            .await,
            vec![
                row("3", Some(1000)),
                row("5", Some(990)),
                row("1001", Some(950)),
                row("4", Some(900)),
                row("2", Some(800)),
                row("1", Some(500)),
            ]
        );
        assert_eq!(
            page(LastSale {
                ethereum: false,
                matic: true
            })
            .await,
            vec![
                row("3", Some(1000)),
                row("4", Some(900)),
                row("2", Some(800)),
                row("5", Some(600)),
                row("1", Some(500)),
                row("1001", None),
            ]
        );
        assert_eq!(
            page(LastSale::default()).await,
            vec![
                row("4", Some(900)),
                row("5", Some(600)),
                row("1", Some(500)),
                row("2", None),
                row("3", None),
                row("1001", None),
            ]
        );
        own.drop().await;
    }

    /// The recently sold lane ([`walks_sold`]) pages exactly like the whole
    /// candidate set sorted by `sold_at`. The fixture covers every source
    /// (Polygon and Ethereum collections, names, parcels and estates) under
    /// each combination of admitted latest sales, with a legacy order newer
    /// than the latest sale and older, a block of tokens whose latest sales
    /// top every legacy order out of token order (so each part must walk its
    /// own time), a token with both or neither, a LAND
    /// token with several orders, `sold_at` tied across tokens, contracts
    /// and sources, and windows that cross from the sold rows into the
    /// unsold ones. An owner's page keeps the whole read, and pages the same.
    #[tokio::test]
    async fn the_recently_sold_lane_pages_like_the_whole_set() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftlane").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000;
        crate::market::trade_events::tests::publish_cursors_at(
            &pool,
            chrono::DateTime::from_timestamp_millis(now).map(|t| t.naive_utc()),
        )
        .await;
        let c1 = "0x00000000000000000000000000000000000000c1";
        let c2 = "0x00000000000000000000000000000000000000c2";
        let v1 = "0x00000000000000000000000000000000000000e1";
        let a = "0x00000000000000000000000000000000000000aa";
        let b = "0x00000000000000000000000000000000000000bb";
        let mkt = "0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, 137, 'Pirates ' || x.c, '{a}', '{a}', 'urn:decentraland:matic:collections-v2:' || x.c, true, true, false, 1, 1, 1, now() \
             FROM (VALUES ('{c1}'), ('{c2}')) x(c); \
             INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('ethereum', '{v1}', 1, 'Old', '{a}', '{a}', 'urn:decentraland:ethereum:collections-v1:old', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', x.c, k, 137, CASE WHEN k = 1 THEN 'emote_v1' ELSE 'wearable_v2' END, 'urn:decentraland:matic:collections-v2:' || x.c || ':' || k, '{a}', \
                    CASE WHEN k = 2 THEN 'epic' ELSE 'rare' END, 1, 99, 1, 5, 'i', 'Item ' || k, 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now() \
             FROM (VALUES ('{c1}'), ('{c2}')) x(c), generate_series(0, 2) k; \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('ethereum', '{v1}', 0, 1, 'wearable_v1', 'urn:decentraland:ethereum:collections-v1:old:w0', '{a}', 'rare', 1, 99, 0, 0, 'i', 'Old hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'matic', CASE WHEN g % 4 = 3 THEN '{c2}' ELSE '{c1}' END, g, CASE WHEN g % 3 = 0 THEN '{a}' ELSE '{b}' END, g % 3, g, g, 100 + g, g, 0, 100 + g, \
                    CASE WHEN g % 4 = 0 OR g % 7 = 0 THEN 500 + (g % 5) * 10 END \
             FROM generate_series(1, 48) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'ethereum', '{v1}', g, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, 'w0', g, g, 100 + g, g, 0, 100 + g, CASE WHEN g % 3 = 0 THEN 510 + (g % 4) * 10 END \
             FROM generate_series(1, 12) g; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at) \
             SELECT 'ethereum', '{DCL_REGISTRAR}', 1000 + g, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, 'name' || g, g, 100 + g, g, 0, 100 + g, \
                    CASE WHEN g % 4 = 1 THEN 520 + (g % 3) * 10 END \
             FROM generate_series(1, 14) g; \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             SELECT '{LAND_REGISTRY_MAINNET}', g, g, 0, CASE WHEN g % 2 = 0 THEN '{a}' ELSE '{b}' END, g, 0 FROM generate_series(1, 14) g; \
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
             SELECT '{ESTATE_REGISTRY_MAINNET}', g, '{b}', g, 1 FROM generate_series(30, 33) g; \
             INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) VALUES (13, 30, 9, 0), (14, 31, 9, 1); \
             INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address, amount) \
             SELECT 'ethereum', 100 + g, k, 490 + (g % 4) * 10 + k * 20, 'order_successful', '{mkt}', \
                    CASE WHEN g < 30 THEN '{LAND_REGISTRY_MAINNET}' ELSE '{ESTATE_REGISTRY_MAINNET}' END, g, '{a}', '{b}', 1 \
             FROM (VALUES (2), (3), (5), (8), (11), (30), (32)) t(g), generate_series(0, CASE WHEN g % 3 = 2 THEN 1 ELSE 0 END) k; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT n.network, n.contract_address, n.token_id, 480 + (n.token_id::int % 6) * 10, 1 FROM shop.nft n \
             WHERE n.token_id::int % 3 = 1 OR n.token_id::int % 5 = 0; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT 'ethereum', tr.token_address, tr.token_id, 480 + (tr.token_id::int % 6) * 10, 1 FROM land_authz.token_right tr \
             WHERE tr.token_id::int % 3 = 0 OR tr.token_id = 32; \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             SELECT 'matic', '{c2}', g, '{b}', g % 3, g, g, 100 + g, g, 0, 100 + g FROM generate_series(201, 240) g; \
             INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
             SELECT 'matic', '{c2}', g, 600 + (g * 37) % 41, 1 FROM generate_series(201, 240) g; \
             INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('matic', '{c1}', 4, 'o1', '{mkt}', 'open', '{b}', 30, 4000000000000, 10, 10, 1, 0), \
                    ('ethereum', '{LAND_REGISTRY_MAINNET}', 3, 'o2', '{mkt}', 'open', '{b}', 25, 4000000000000, 13, 13, 1, 0);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let land = Some(LAND_MAINNET);
        type Identity = (String, String, Option<i64>, String);
        let rows = |rows: &[sqlx::postgres::PgRow]| -> Vec<Identity> {
            rows.iter()
                .map(|r| {
                    (
                        r.get("contract_address"),
                        r.get("token_text"),
                        r.get("sold_at"),
                        r.get("network"),
                    )
                })
                .collect()
        };
        let admissions = [
            LastSale {
                ethereum: true,
                matic: true,
            },
            LastSale {
                ethereum: true,
                matic: false,
            },
            LastSale {
                ethereum: false,
                matic: true,
            },
            LastSale::default(),
        ];
        let (mut walked, mut compared) = (0, 0);
        let (mut bounded_complete, mut bounded_short) = (0, 0);
        for filters in [
            vec![],
            vec![("category", "wearable")],
            vec![("category", "emote")],
            vec![("category", "ens")],
            vec![("isLand", "true")],
            vec![("itemRarity", "epic")],
            vec![("contractAddress", c2)],
            vec![("search", "name1")],
            vec![("isOnSale", "false")],
            vec![("owner", a)],
            vec![("owner", b), ("category", "wearable")],
        ] {
            let mut q = filters.clone();
            q.push(("sortBy", "recently_sold"));
            let f = parse_filters(&pairs(&q)).unwrap();
            let mut s = sources_for(&f);
            if crate::market::nfts::merges_land(&f) {
                s.names = true;
                s.land = true;
            }
            assert_eq!(walks_sold(&f), f.owner.is_none(), "{q:?}");
            for last_sale in admissions {
                for (first, skip) in [
                    (3, 0),
                    (5, 2),
                    (1, 9),
                    (4, 14),
                    (6, 20),
                    (10, 30),
                    (3, 41),
                    (8, 50),
                    (24, 0),
                    (200, 0),
                ] {
                    // Routed to the walk with no limit to its budget: the lane
                    // reads the page wherever it may.
                    let unbounded = Some(SoldBudget::default());
                    let (page, args) = build_nfts_page(
                        &f, s, land, first, skip, now, None, false, last_sale, unbounded,
                    );
                    walked += usize::from(page.contains("DISTINCT ON (d.network"));
                    assert_eq!(
                        page.contains("DISTINCT ON (d.network"),
                        walks_sold(&f),
                        "{q:?}: the lane reads the page"
                    );
                    // Not routed to it: the whole set is sorted.
                    let (whole, _) = build_nfts_page(
                        &f, s, land, first, skip, now, None, false, last_sale, None,
                    );
                    assert!(!whole.contains("DISTINCT ON (d.network"), "{q:?}");
                    let got = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                    let mut bld = Builder::new();
                    let (prefix, legs, _) = candidate_legs(
                        &mut bld,
                        &f,
                        s,
                        land,
                        now,
                        None,
                        Candidates::Every,
                        needs_orders(&f),
                        last_sale,
                        SoldPart::Whole,
                    );
                    let mut wheres = Vec::new();
                    push_filters(&mut bld, &f, &mut wheres);
                    let lim = bld.bind_i64(first);
                    let off = bld.bind_i64(skip);
                    let where_sql = if wheres.is_empty() {
                        String::new()
                    } else {
                        format!("WHERE {}", wheres.join(" AND "))
                    };
                    bld.push(&format!(
                        "WITH {prefix}listed AS ({}) SELECT c.contract_address, c.token_id::text AS token_text, c.sold_at, c.network \
                         FROM listed c {where_sql} {} LIMIT {lim} OFFSET {off}",
                        legs.join(" UNION ALL "),
                        sort_sql(f.sort_by)
                    ));
                    let want = sqlx::query_with(sqlx::AssertSqlSafe(bld.sql), bld.args)
                        .fetch_all(&pool)
                        .await
                        .unwrap();
                    assert_eq!(
                        rows(&got),
                        rows(&want),
                        "{q:?} {last_sale:?} first={first} skip={skip}"
                    );
                    compared += usize::from(!want.is_empty());
                    if walks_sold(&f) {
                        // A small budget: a page the walk returns is the
                        // whole sort's.
                        for budget in [3, 12, 40] {
                            let (page, args) = build_nfts_page(
                                &f,
                                s,
                                land,
                                first,
                                skip,
                                now,
                                None,
                                false,
                                last_sale,
                                Some(SoldBudget::rows(budget)),
                            );
                            let bounded = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                                .fetch_all(&pool)
                                .await
                                .unwrap();
                            if !bounded.is_empty() {
                                assert_eq!(
                                    rows(&bounded),
                                    rows(&want),
                                    "{q:?} {last_sale:?} first={first} skip={skip} budget={budget}"
                                );
                                bounded_complete += 1;
                            } else if !want.is_empty() {
                                bounded_short += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(walked > 300, "the lane read the pages: {walked}");
        assert!(compared > 300, "the cases read rows: {compared}");
        assert!(
            bounded_complete > 100 && bounded_short > 100,
            "small budgets both fill and miss windows: {bounded_complete} {bounded_short}"
        );
        // The fixture holds what the lane must order: sold rows of every
        // source on both networks, ties, and unsold rows past them.
        let f = parse_filters(&pairs(&[("sortBy", "recently_sold")])).unwrap();
        let s = Sources {
            names: true,
            land: true,
            ..sources_for(&f)
        };
        let all = LastSale {
            ethereum: true,
            matic: true,
        };
        let (page, args) = build_nfts_page(
            &f,
            s,
            land,
            200,
            0,
            now,
            None,
            false,
            all,
            Some(SoldBudget::default()),
        );
        let got = rows(
            &sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                .fetch_all(&pool)
                .await
                .unwrap(),
        );
        let sold: Vec<_> = got.iter().filter(|r| r.2.is_some()).collect();
        assert!(sold.len() > 40 && got.len() > sold.len() + 20, "{got:?}");
        let times: std::collections::HashSet<_> = sold.iter().map(|r| r.2).collect();
        assert!(sold.len() - times.len() >= 20, "sold_at ties: {times:?}");
        for contract in [
            c1,
            c2,
            v1,
            DCL_REGISTRAR,
            LAND_REGISTRY_MAINNET,
            ESTATE_REGISTRY_MAINNET,
        ] {
            assert!(sold.iter().any(|r| r.0 == contract), "{contract} sold");
        }
        // Parcel 2 has two orders (510, then 530) and no latest sale; parcel 3
        // a latest sale (510) and a later order (520); parcel 6 a latest
        // sale (480) alone.
        let at = |token: &str| {
            got.iter()
                .find(|r| r.0 == LAND_REGISTRY_MAINNET && r.1 == token)
                .and_then(|r| r.2)
        };
        assert_eq!(
            (at("2"), at("3"), at("6")),
            (Some(530), Some(520), Some(480))
        );
        own.drop().await;
    }

    /// The ranked LAND page and total, read from the folds' rank, against
    /// the reads without it (`build_nfts_page`, `build_nfts_total`) over the
    /// same snapshot, for each default shape and windows inside, across and
    /// past the end: after a rebuild; after a fold that empties an estate
    /// and moves a parcel between two; after an older writer rewinds and
    /// republishes the same height with a replacement token, which the
    /// readers serve without the rank until a new writer's idle pass
    /// re-initialises it; and never before the block times are repaired.
    #[tokio::test]
    async fn the_ranked_land_page_pages_like_the_whole_set() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landrank").await else {
            return;
        };
        let pool = own.pool.clone();
        let now = 1_700_000_000_000_i64;
        let lands = crate::land_authz::LAND_MAINNET;
        let (land, estate) = (lands.land_registry, lands.estate_registry);
        let settings = crate::land_authz::Settings::for_tests();
        let owner = "0x00000000000000000000000000000000000000aa";
        sqlx::query(
            "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) \
             VALUES ($1, $2, $3, 1000, true, true)",
        )
        .bind(&settings.network)
        .bind(land)
        .bind(estate)
        .execute(&pool)
        .await
        .unwrap();
        // Parcels 1..40 minted at blocks 101..140; 41 and 42 in one block,
        // 42 first in the log. Estates: 1 (block 50, parcels 1..3), 2 (600,
        // empty), 3 (700, parcel 4), 4 (120, parcel 5).
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             SELECT 100 + g, 0, 1600000000 + 100 + g, '{land}', 'transfer', g, '{owner}' FROM generate_series(1, 40) g; \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) VALUES \
               (500, 0, 1600000500, '{land}', 'transfer', 42, '{owner}'), \
               (500, 1, 1600000500, '{land}', 'transfer', 41, '{owner}'), \
               (50, 0, 1600000050, '{estate}', 'transfer', 1, '{owner}'), \
               (600, 0, 1600000600, '{estate}', 'transfer', 2, '{owner}'), \
               (700, 0, 1600000700, '{estate}', 'transfer', 3, '{owner}'), \
               (120, 5, 1600000120, '{estate}', 'transfer', 4, '{owner}'); \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) VALUES \
               (60, 0, 1600000060, '{estate}', 'add_land', 1, 1), \
               (61, 0, 1600000061, '{estate}', 'add_land', 2, 1), \
               (62, 0, 1600000062, '{estate}', 'add_land', 3, 1), \
               (710, 0, 1600000710, '{estate}', 'add_land', 4, 3), \
               (121, 7, 1600000121, '{estate}', 'add_land', 5, 4);"
        )))
        .execute(&pool)
        .await
        .unwrap();
        let fold = |since: Option<i64>| {
            let (pool, settings) = (pool.clone(), settings.clone());
            async move {
                crate::land_authz::indexer::fold(&pool, &settings, since)
                    .await
                    .unwrap();
            }
        };
        let publish = |block: u64| {
            let (pool, settings) = (pool.clone(), settings.clone());
            async move {
                assert!(
                    crate::land_authz::indexer::mark_folded(&pool, &settings, block)
                        .await
                        .unwrap()
                );
            }
        };
        // Names can arrive before rights. Equal names span registries, 2 and
        // 10 tie numerically, empty sorts before letters, and missing metadata
        // and an explicit NULL belong to the same unnamed tail.
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}',1,'',1,0), ('{land}',2,'Hill',1,0), ('{land}',10,'Hill',1,0),
                    ('{land}',3,NULL,1,0), ('{estate}',1,'Hill',1,0), ('{estate}',2,'A',1,0),
                    ('{estate}',3,repeat('Z',2500),1,0);
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             SELECT addr,g,'A',1,0 FROM unnest(ARRAY['{land}','{estate}']) addr
             CROSS JOIN generate_series(1000,1999) g;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        fold(None).await;
        publish(1000).await;
        let state = MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::market::Settings::for_tests(),
        );
        let ranked = || {
            let pool = pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                ranked_land_counts(&mut conn, lands).await.unwrap()
            }
        };
        // The route's page and total (ranked when the rank is current), and
        // the same read without the rank.
        let both = |q: Vec<(&'static str, &'static str)>, first: i64, skip: i64| {
            let (pool, state) = (pool.clone(), &state);
            async move {
                let f = parse_filters(&pairs(&q)).unwrap();
                let sources = sources_for(&f);
                let mut tx = pool.begin().await.unwrap();
                sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                let (rows, total) = list_page_at(
                    state,
                    &f,
                    first,
                    skip,
                    sources,
                    &mut tx,
                    chrono::DateTime::from_timestamp_millis(now).unwrap(),
                    LastSale::default(),
                )
                .await
                .unwrap();
                let got: Vec<_> = rows
                    .iter()
                    .map(|r| serde_json::to_value(r).unwrap())
                    .collect();
                let (page, args) = build_nfts_page(
                    &f,
                    sources,
                    Some(lands),
                    first,
                    skip,
                    now,
                    None,
                    false,
                    LastSale::default(),
                    None,
                );
                let legacy = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
                    .fetch_all(&mut *tx)
                    .await
                    .unwrap();
                let estates = legacy
                    .iter()
                    .filter(|r| r.get::<String, _>("category") == "estate")
                    .map(|r| r.get("token_text"))
                    .collect::<Vec<_>>();
                let members = estate_parcels(&mut tx, &estates).await.unwrap();
                let want: Vec<_> = legacy
                    .iter()
                    .map(|r| {
                        let result = row_to_result(
                            r,
                            &members,
                            &state.settings.land_image_base_url,
                            state.settings.catalogue(),
                        );
                        serde_json::to_value(result).unwrap()
                    })
                    .collect();
                let (sql, args) = build_nfts_total(&f, sources, Some(lands), now, None);
                let want_total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                ((got, total), (want, want_total.min(MAX_WINDOW)))
            }
        };
        let shapes: [Vec<(&'static str, &'static str)>; 7] = [
            vec![
                ("isLand", "true"),
                ("minEstateSize", "1"),
                ("sortBy", "newest"),
            ],
            vec![("isLand", "true")],
            vec![("category", "parcel")],
            vec![("category", "estate"), ("minEstateSize", "1")],
            vec![
                ("isLand", "true"),
                ("minEstateSize", "1"),
                ("sortBy", "name"),
            ],
            vec![("category", "parcel"), ("sortBy", "name")],
            vec![
                ("category", "estate"),
                ("minEstateSize", "1"),
                ("sortBy", "name"),
            ],
        ];
        let windows = [(24, 0), (5, 3), (10, 20), (24, 40), (24, 100)];
        let compare = |label: &'static str| {
            let shapes = shapes.clone();
            let both = &both;
            async move {
                let mut rows = 0;
                for q in shapes {
                    for (first, skip) in windows {
                        let (got, want) = both(q.clone(), first, skip).await;
                        assert_eq!(got, want, "{label}: {q:?} first={first} skip={skip}");
                        rows += got.0.len();
                    }
                }
                assert!(rows > 100, "{label}: the windows read rows: {rows}");
            }
        };
        assert_eq!(ranked().await, Some((42, 3)), "after the rebuild");
        compare("rebuild").await;

        let events = |sql: String| {
            let pool = pool.clone();
            async move {
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        // A metadata-only fold can rename and remove names without moving
        // the rights cursor. Keep one unnamed parcel behind a dense prefix.
        events(format!(
            "INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             SELECT '{land}', g, 'Park', 5, 0 FROM generate_series(1,41) g
             ON CONFLICT (token_address,token_id) DO UPDATE SET name=EXCLUDED.name;
             UPDATE shop.land_data SET name='' WHERE token_address='{estate}' AND token_id=1;
             DELETE FROM shop.land_data WHERE token_address='{estate}' AND token_id=3;"
        ))
        .await;
        // A batch can insert several oversize names in reverse sort order.
        // Ties on those names use the token id just like short names.
        events(format!(
            "UPDATE shop.land_data SET name = repeat('M',2100) ||
                 CASE WHEN token_id IN (2,10) THEN 'a' ELSE (42-token_id)::text END
             WHERE token_address='{land}' AND token_id <= 12;
             UPDATE shop.land_data SET name = repeat('M',2100)||'a'
             WHERE token_address='{estate}' AND token_id=1;"
        ))
        .await;
        for q in [
            vec![
                ("isLand", "true"),
                ("minEstateSize", "1"),
                ("sortBy", "name"),
            ],
            vec![("category", "parcel"), ("sortBy", "name")],
            vec![
                ("category", "estate"),
                ("minEstateSize", "1"),
                ("sortBy", "name"),
            ],
        ] {
            for skip in [0, 1, 2, 4, 8, 11, 12, 39, 40, 41, 42] {
                let (got, want) = both(q.clone(), 2, skip).await;
                assert_eq!(got, want, "renamed metadata: {q:?} skip={skip}");
            }
        }
        let q = vec![("category", "parcel"), ("sortBy", "name")];
        let (before, legacy_before) = both(q.clone(), 1, 0).await;
        assert_eq!(before, legacy_before);
        let mut reader = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *reader)
            .await
            .unwrap();
        sqlx::query("SELECT pg_current_snapshot()")
            .execute(&mut *reader)
            .await
            .unwrap();
        // This snapshot has not touched either relation. An online TRUNCATE
        // could make its first access disagree with the old rank.
        for statement in ["TRUNCATE shop.land_data", "TRUNCATE land_authz.token_right"] {
            let error = sqlx::query(statement).execute(&pool).await.unwrap_err();
            assert!(
                error
                    .as_database_error()
                    .unwrap()
                    .message()
                    .contains("offline reset")
            );
        }
        events("DELETE FROM shop.land_data".to_owned()).await;
        let f = parse_filters(&pairs(&q)).unwrap();
        let (snapshot, count) = list_page_at(
            &state,
            &f,
            1,
            0,
            sources_for(&f),
            &mut reader,
            chrono::DateTime::from_timestamp_millis(now).unwrap(),
            LastSale::default(),
        )
        .await
        .unwrap();
        let saved: Vec<_> = snapshot
            .iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect();
        assert_eq!((saved, count), legacy_before);
        reader.commit().await.unwrap();
        let (after, legacy_after) = both(q, 1, 0).await;
        assert_eq!(after, legacy_after);
        assert_ne!(before.0[0]["nft"]["tokenId"], after.0[0]["nft"]["tokenId"]);
        compare("metadata rewind").await;

        let sizes = || {
            let pool = pool.clone();
            async move {
                let sizes: Vec<(String, Option<i32>)> = sqlx::query_as(
                    "SELECT token_id::text, estate_size FROM land_authz.token_right WHERE token_address = $1 ORDER BY token_id",
                )
                .bind(estate)
                .fetch_all(&pool)
                .await
                .unwrap();
                sizes
                    .into_iter()
                    .map(|(t, n)| (t.parse::<i32>().unwrap(), n.unwrap_or(-1)))
                    .collect::<Vec<_>>()
            }
        };
        type Rank = (i64, Option<i64>, i64, i64);
        let rank = || {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, Rank>(
                    "SELECT rewrites, ranked_through, owned_parcels, owned_nonempty_estates FROM land_authz.token_rank",
                )
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        // An older writer's fold: the rights, but neither the rank row, the
        // new tokens' mints nor the sizes of the memberships it changed.
        let older_writer = |kept: Rank, unminted: &'static [i64], stale_sizes: Vec<(i32, i32)>| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "UPDATE land_authz.token_rank SET rewrites = $1, ranked_through = $2, owned_parcels = $3, owned_nonempty_estates = $4",
                )
                .bind(kept.0)
                .bind(kept.1)
                .bind(kept.2)
                .bind(kept.3)
                .execute(&pool)
                .await
                .unwrap();
                for id in unminted {
                    sqlx::query("UPDATE land_authz.token_right SET minted_block = NULL, minted_log = NULL WHERE token_address = $1 AND token_id = $2")
                        .bind(land).bind(id).execute(&pool).await.unwrap();
                }
                for (id, n) in stale_sizes {
                    sqlx::query("UPDATE land_authz.token_right SET estate_size = $3 WHERE token_address = $1 AND token_id = $2")
                        .bind(estate).bind(id).bind(n).execute(&pool).await.unwrap();
                }
            }
        };

        // A fold whose only event removes estate 3's last parcel.
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) \
             VALUES (1001, 0, 1600001001, '{estate}', 'remove_land', 4, 3); \
             UPDATE land_authz.index_cursor SET last_block = 1001;"
        ))
        .await;
        fold(Some(1000)).await;
        publish(1001).await;
        assert_eq!(sizes().await, [(1, 3), (2, 0), (3, 0), (4, 1)]);
        assert_eq!(ranked().await, Some((42, 2)), "after the removal");
        compare("removal").await;

        // Parcel 5 moves from estate 4 to estate 1.
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) \
             VALUES (1002, 0, 1600001002, '{estate}', 'add_land', 5, 1); \
             UPDATE land_authz.index_cursor SET last_block = 1002;"
        ))
        .await;
        fold(Some(1001)).await;
        publish(1002).await;
        assert_eq!(sizes().await, [(1, 4), (2, 0), (3, 0), (4, 0)]);
        assert_eq!(ranked().await, Some((42, 1)), "after the move");
        compare("move").await;

        // A fold committed at 1003 while 1002 stays published, with its event
        // past the publication: read without the rank. The next fold from
        // 1002 extends it.
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             VALUES (1003, 0, 1600001003, '{land}', 'transfer', 50, '{owner}'); \
             UPDATE land_authz.index_cursor SET last_block = 1003;"
        ))
        .await;
        fold(Some(1002)).await;
        assert_eq!(ranked().await, None, "a fold not yet published");
        compare("unpublished").await;
        fold(Some(1002)).await;
        publish(1003).await;
        assert_eq!(ranked().await, Some((43, 1)), "published");
        compare("published").await;

        // An older writer folds and publishes 1004 forward.
        let kept = rank().await;
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             VALUES (1004, 0, 1600001004, '{land}', 'transfer', 51, '{owner}'); \
             UPDATE land_authz.index_cursor SET last_block = 1004;"
        ))
        .await;
        fold(Some(1003)).await;
        older_writer(kept, &[51], vec![]).await;
        publish(1004).await;
        assert_eq!(ranked().await, None, "an older writer's forward fold");
        compare("older writer forward").await;
        fold(Some(1004)).await;
        assert_eq!(ranked().await, Some((44, 1)), "re-initialised forward");
        compare("re-initialised forward").await;

        // An older writer rewinds to 1003 and republishes the same height,
        // 1004, with parcel 98 minted there instead of 51: only `rewrites`
        // tells the rank's history from the published one.
        let kept = rank().await;
        assert_eq!(kept.1, Some(1004));
        assert!(
            crate::land_authz::indexer::rewind_reorg(&pool, &settings, 1004, 1003, None)
                .await
                .unwrap()
        );
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             VALUES (1004, 0, 1600001004, '{land}', 'transfer', 98, '{owner}'); \
             UPDATE land_authz.index_cursor SET last_block = 1004;"
        ))
        .await;
        fold(None).await;
        older_writer(kept, &[98], vec![]).await;
        publish(1004).await;
        assert_eq!(ranked().await, None, "another history at the same height");
        compare("older writer, same height").await;
        fold(Some(1004)).await;
        let minted: (Option<i64>, Option<i32>) = sqlx::query_as(
            "SELECT minted_block, minted_log FROM land_authz.token_right WHERE token_address = $1 AND token_id = 98",
        )
        .bind(land)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(minted, (Some(1004), Some(0)));
        assert_eq!(
            ranked().await,
            Some((44, 1)),
            "re-initialised after the rewind"
        );
        compare("re-initialised rewind").await;

        // The branch on which nothing is minted at 1004: rewound again and
        // republished at the same height.
        let kept = rank().await;
        assert!(
            crate::land_authz::indexer::rewind_reorg(&pool, &settings, 1004, 1003, None)
                .await
                .unwrap()
        );
        events("UPDATE land_authz.index_cursor SET last_block = 1004;".into()).await;
        fold(None).await;
        older_writer(kept, &[], vec![]).await;
        publish(1004).await;
        assert_eq!(ranked().await, None, "the parcel's branch is gone");
        compare("never minted").await;
        fold(Some(1004)).await;
        assert_eq!(
            ranked().await,
            Some((43, 1)),
            "re-initialised without the parcel"
        );
        compare("re-initialised without the parcel").await;

        // A quiet advance to 1005, no event: the fold moves the rank's
        // height with the cursor and the read keeps ranking.
        events("UPDATE land_authz.index_cursor SET last_block = 1005;".into()).await;
        fold(Some(1004)).await;
        publish(1005).await;
        assert_eq!(rank().await.1, Some(1005));
        assert_eq!(ranked().await, Some((43, 1)), "a quiet advance");
        compare("quiet advance").await;

        // A quiet fold at 1006 left unpublished, 1005 still published (the
        // window before its publication, or a pass that skipped it): no
        // event lies past 1005, so the read keeps ranking.
        events("UPDATE land_authz.index_cursor SET last_block = 1006;".into()).await;
        fold(Some(1005)).await;
        assert_eq!(rank().await.1, Some(1006));
        assert_eq!(ranked().await, Some((43, 1)), "a quiet fold unpublished");
        compare("quiet fold unpublished").await;

        // An event at 1007 past the publication, folded by an older writer
        // that leaves the rank at 1006 and does not publish: the rank's
        // height still covers 1005, but not the rights.
        let kept = rank().await;
        events(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             VALUES (1007, 0, 1600001007, '{land}', 'transfer', 52, '{owner}'); \
             UPDATE land_authz.index_cursor SET last_block = 1007;"
        ))
        .await;
        fold(Some(1005)).await;
        older_writer(kept, &[52], vec![]).await;
        assert_eq!(ranked().await, None, "an older writer's fold unpublished");
        compare("older writer unpublished").await;
        // The next fold from 1005 extends the rank at 1006 over it.
        fold(Some(1005)).await;
        publish(1007).await;
        assert_eq!(rank().await.1, Some(1007));
        assert_eq!(ranked().await, Some((44, 1)), "extended and published");
        compare("extended and published").await;

        // Before the block times are repaired, nothing is ranked.
        sqlx::query("UPDATE land_authz.index_cursor SET history_timestamps_ready = false")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(ranked().await, None, "block times not repaired");
        own.drop().await;
    }

    async fn wait_for_land_writer(pool: &sqlx::PgPool, waiter: i32, blocker: i32) {
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                let waits: bool = sqlx::query_scalar("SELECT $1 = ANY(pg_blocking_pids($2))")
                    .bind(blocker)
                    .bind(waiter)
                    .fetch_one(pool)
                    .await
                    .unwrap();
                if waits {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("expected writer lock");
    }

    /// Install the object-pass rank over populated sources, then let the
    /// independent metadata writer race a rights write to the same token.
    #[tokio::test]
    async fn land_name_rank_seeds_and_retains_concurrent_source_changes() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landnameupgrade").await
        else {
            return;
        };
        let pool = &own.pool;
        sqlx::raw_sql(
            "DROP TRIGGER lock_right_name_rank ON land_authz.token_right;
             DROP TRIGGER lock_metadata_name_rank ON shop.land_data;
             DROP TRIGGER rank_right_for_name ON land_authz.token_right;
             DROP TRIGGER clear_rights_for_name ON land_authz.token_right;
             DROP TRIGGER rank_land_name ON shop.land_data;
             DROP TRIGGER clear_land_names ON shop.land_data;
             DROP TRIGGER order_inserted_long_names ON shop.land_data;
             DROP TRIGGER order_updated_long_names ON shop.land_data;
             DROP TRIGGER land_data_offline_truncate ON shop.land_data;
             DROP TABLE land_authz.token_name_rank;",
        )
        .execute(pool)
        .await
        .unwrap();
        // Both old writers have uncommitted changes when the real migrator
        // reads its stamp. Commit each only after it blocks trigger installation.
        let mut old_rights = pool.begin().await.unwrap();
        let rights_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *old_rights)
            .await
            .unwrap();
        sqlx::query("INSERT INTO land_authz.token_right(token_address,token_id,owner,estate_size,updated_block,updated_log)
                     VALUES ('registry',1,'owner',2,1,0),('registry',3,'owner',NULL,1,0)")
            .execute(&mut *old_rights).await.unwrap();
        let mut old_names = pool.begin().await.unwrap();
        let names_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *old_names)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO shop.land_data(token_address,token_id,name,updated_block,updated_log)
                     VALUES ('registry',1,'Hill',1,0),('registry',2,'Prior',1,0)",
        )
        .execute(&mut *old_names)
        .await
        .unwrap();
        let migration_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let mut session = migration_pool.acquire().await.unwrap();
        sqlx::query("SET default_transaction_isolation = 'repeatable read'")
            .execute(&mut *session)
            .await
            .unwrap();
        let migration_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *session)
            .await
            .unwrap();
        drop(session);
        let migrate = tokio::spawn(async move {
            crate::db::schema_migrate::migrate(
                &migration_pool,
                crate::db::SCHEMA_SQL,
                crate::db::MIGRATIONS_SQL,
            )
            .await
            .unwrap();
            migration_pool.close().await;
        });
        for (writer_pid, writer) in [(rights_pid, old_rights), (names_pid, old_names)] {
            wait_for_land_writer(pool, migration_pid, writer_pid).await;
            writer.commit().await.unwrap();
        }
        migrate.await.unwrap();
        let keys = || {
            sqlx::query_as::<_, (i64, Option<String>, bool, bool)>(
                "SELECT token_id::bigint,name,owned,nonempty FROM land_authz.token_name_rank ORDER BY token_id",
            )
            .fetch_all(pool)
        };
        assert_eq!(
            keys().await.unwrap(),
            vec![
                (1, Some("Hill".into()), true, true),
                (2, Some("Prior".into()), false, false),
                (3, None, true, false)
            ]
        );

        let mut rights = pool.begin().await.unwrap();
        let rights_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *rights)
            .await
            .unwrap();
        sqlx::query("INSERT INTO land_authz.token_right(token_address,token_id,owner,updated_block,updated_log) VALUES ('registry',2,'owner',1,1)")
            .execute(&mut *rights)
            .await
            .unwrap();
        let mut names = pool.begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *names)
            .await
            .unwrap();
        let rename = tokio::spawn(async move {
            sqlx::query("UPDATE shop.land_data SET name='West' WHERE token_id=1")
                .execute(&mut *names)
                .await
                .unwrap();
            sqlx::query("UPDATE shop.land_data SET name='' WHERE token_id=2")
                .execute(&mut *names)
                .await
                .unwrap();
            names.commit().await.unwrap();
        });
        wait_for_land_writer(pool, pid, rights_pid).await;
        sqlx::query("UPDATE land_authz.token_right SET estate_size=0 WHERE token_id=1")
            .execute(&mut *rights)
            .await
            .unwrap();
        rights.commit().await.unwrap();
        rename.await.unwrap();
        assert_eq!(
            keys().await.unwrap()[1],
            (2, Some(String::new()), true, false)
        );
        sqlx::raw_sql("BEGIN; SET LOCAL land_authz.offline_reset=on; SET LOCAL shop.account_listing_offline_reset=on; \
                       TRUNCATE land_authz.token_right; COMMIT;")
            .execute(pool).await.unwrap();
        assert_eq!(
            keys().await.unwrap(),
            vec![
                (1, Some("West".into()), false, false),
                (2, Some(String::new()), false, false)
            ]
        );
        // A metadata-only token may gain ownership later. Its long name
        // must already have the correct ordinal after overlapping renames.
        let mut first = pool.begin().await.unwrap();
        let first_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *first)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.land_data SET name=repeat('M',2100)||'z' WHERE token_id=1")
            .execute(&mut *first)
            .await
            .unwrap();
        let mut second = pool.begin().await.unwrap();
        let second_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *second)
            .await
            .unwrap();
        let later = tokio::spawn(async move {
            sqlx::query("UPDATE shop.land_data SET name=repeat('M',2100)||'a' WHERE token_id=2")
                .execute(&mut *second)
                .await
                .unwrap();
            second.commit().await.unwrap();
        });
        wait_for_land_writer(pool, second_pid, first_pid).await;
        first.commit().await.unwrap();
        later.await.unwrap();
        let ordered: Vec<i64> = sqlx::query_scalar(
            "SELECT token_id::bigint FROM land_authz.token_name_rank ORDER BY long_order,token_id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(ordered, [2, 1]);
        own.drop().await;
    }

    /// Names on empty estates or missing rights cannot consume a page's
    /// candidate budget. Missing metadata is indexed in the same stream.
    #[tokio::test]
    async fn land_name_pages_seek_each_eligible_section() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landnameio").await else {
            return;
        };
        let pool = &own.pool;
        let lands = crate::land_authz::LAND_MAINNET;
        let (land, estate) = (lands.land_registry, lands.estate_registry);
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.token_right
                (token_address, token_id, owner, estate_size, updated_block, updated_log)
             SELECT addr, g, 'owner', CASE WHEN addr='{estate}' THEN (g%2)::int END, g,0
             FROM unnest(ARRAY['{land}','{estate}']) addr
             CROSS JOIN generate_series(1,90000) g WHERE addr='{land}' OR g<=6500;
             INSERT INTO land_authz.estate_land (land_token_id,estate_token_id,updated_block,updated_log)
             SELECT g,g,g,0 FROM generate_series(1,6499,2) g;
             INSERT INTO shop.land_data (token_address,token_id,name,updated_block,updated_log)
             SELECT token_address,token_id, CASE WHEN token_address='{estate}' AND estate_size=0
                    THEN 'A' WHEN token_address='{estate}' OR token_id%16 IN (0,1) THEN repeat('M',2100)||token_id::text ELSE 'Hill' END, 1,0 FROM land_authz.token_right
             WHERE token_address='{estate}' OR token_id%8=0 OR token_id%16=1 OR token_id<=240;
             INSERT INTO shop.land_data (token_address,token_id,name,updated_block,updated_log)
             SELECT '{land}', g,'A',1,0 FROM generate_series(100001,104000) g;"
        )))
        .execute(pool)
        .await
        .unwrap();
        // Planned on statistics, as autovacuum keeps them on a live database.
        sqlx::raw_sql(
            "VACUUM ANALYZE land_authz.token_name_rank, land_authz.token_right, land_authz.estate_land, \
             land_authz.authz_event, shop.land_data",
        )
        .execute(pool)
        .await
        .unwrap();
        for (shape, mut filters) in [
            (
                RankedLand::Land,
                vec![("isLand", "true"), ("minEstateSize", "1")],
            ),
            (RankedLand::Parcels, vec![("category", "parcel")]),
            (
                RankedLand::Estates,
                vec![("category", "estate"), ("minEstateSize", "1")],
            ),
        ] {
            filters.push(("sortBy", "name"));
            let f = parse_filters(&pairs(&filters)).unwrap();
            assert_eq!(ranked_land_shape(&f), Some(shape));
            let (page, args) = build_ranked_land_page(
                &f,
                shape,
                lands,
                24,
                0,
                1_700_000_000_000,
                None,
                LastSale::of(&[ChainNet::Ethereum]),
            );
            let plan: serde_json::Value = sqlx::query_scalar_with(
                sqlx::AssertSqlSafe(format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {page}")),
                args,
            )
            .fetch_one(pool)
            .await
            .unwrap();
            // A top-N sort can still read every long name. Assert the work
            // under the limits too, even if those pages are all cached.
            let mut nodes = vec![&plan[0]["Plan"]];
            while let Some(node) = nodes.pop() {
                if node["Relation Name"] == "token_name_rank"
                    || node["Index Name"]
                        .as_str()
                        .is_some_and(|i| i.starts_with("token_name_"))
                {
                    let scanned = node["Actual Rows"].as_f64().unwrap()
                        + node["Rows Removed by Filter"].as_f64().unwrap_or_default();
                    assert!(
                        scanned <= 24.0,
                        "{shape:?} scanned {scanned} rank rows per loop: {node}"
                    );
                }
                if let Some(children) = node["Plans"].as_array() {
                    nodes.extend(children);
                }
            }
            let root = &plan[0]["Plan"];
            let buffers = root["Shared Hit Blocks"].as_u64().unwrap()
                + root["Shared Read Blocks"].as_u64().unwrap();
            assert_eq!(root["Actual Rows"].as_f64(), Some(24.0));
            eprintln!(
                "{shape:?} name page: {buffers} shared buffers, {} ms",
                plan[0]["Execution Time"]
            );
            assert!(buffers < 950, "{shape:?}: {buffers} buffers");
        }
        own.drop().await;
    }

    /// Every oversize name has an ordinal, the ordinals follow the names'
    /// collation order, and equal names share one.
    async fn assert_long_names_ordered(pool: &sqlx::PgPool, label: &str) {
        let (unplaced, misordered, mismatched): (i64, i64, i64) = sqlx::query_as(
            "WITH long AS (SELECT * FROM land_authz.token_name_rank WHERE octet_length(name) > 2000),
                  pairs AS (SELECT long_order, name, lag(long_order) OVER w AS prev_order, lag(name) OVER w AS prev_name
                            FROM long WHERE long_order IS NOT NULL
                            WINDOW w AS (PARTITION BY token_address ORDER BY long_order, token_id))
             SELECT (SELECT count(*) FROM long WHERE long_order IS NULL),
                    (SELECT count(*) FROM pairs WHERE prev_order IS NOT NULL
                       AND ((prev_order = long_order) <> (prev_name = name) OR (prev_order < long_order AND NOT prev_name < name))),
                    (SELECT count(*) FROM (SELECT array_agg(token_id ORDER BY long_order, token_id) IS DISTINCT FROM
                                                  array_agg(token_id ORDER BY name, token_id) AS differs
                                           FROM long GROUP BY token_address) d WHERE differs)",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!((unplaced, misordered, mismatched), (0, 0, 0), "{label}");
    }

    /// Oversize names stay in collation order through single placements,
    /// ties, renames, removals, a gap that runs out and bulk statements.
    /// Placing one name among thousands rewrites only its own ordinal.
    #[tokio::test]
    async fn oversize_land_names_are_placed_in_order() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landlongnames").await else {
            return;
        };
        let pool = &own.pool;
        let run = |sql: String| async move {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .unwrap();
        };
        // More than 256 in one statement rank by name, ties included.
        run("INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             SELECT 'L', g, repeat('M', 2100) || md5((g % 1500)::text), 1, 0 FROM generate_series(1, 2000) g"
            .to_owned())
        .await;
        assert_long_names_ordered(pool, "bulk insert").await;
        let ordinals = || async move {
            sqlx::query_as::<_, (i64, Option<i64>)>(
                "SELECT token_id::bigint, long_order FROM land_authz.token_name_rank ORDER BY token_id",
            )
            .fetch_all(pool)
            .await
            .unwrap()
        };
        for (id, suffix) in [
            (5001, "0000"),
            (5002, "zzzz"),
            (5003, "8"),
            (5004, "c4ca4238a0b923820dcc509a6f75849b"),
        ] {
            let before = ordinals().await;
            run(format!(
                "INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
                 VALUES ('L', {id}, repeat('M', 2100) || '{suffix}', 2, 0)"
            ))
            .await;
            assert_long_names_ordered(pool, suffix).await;
            let after = ordinals().await;
            let moved = after.iter().filter(|row| !before.contains(row)).count();
            assert_eq!(moved, 1, "placing {suffix} rewrote {moved} ordinals");
        }
        // Each name sorts before all the others: the first gap halves until
        // it runs out and the registry respaces, keeping its order.
        for i in 0..40 {
            run(format!(
                "INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
                 VALUES ('L', {}, repeat('A', 2100) || lpad('{}', 4, '0'), 3, 0)",
                6000 + i,
                1000 - i
            ))
            .await;
        }
        assert_long_names_ordered(pool, "front insertions").await;
        // Renames, a shortened name, a removal and a multi-row update.
        run(
            "UPDATE shop.land_data SET name = repeat('M', 2100) || 'renamed' WHERE token_id = 17;
             UPDATE shop.land_data SET name = 'short' WHERE token_id = 18;
             DELETE FROM shop.land_data WHERE token_id = 19;
             UPDATE shop.land_data SET name = repeat('Z', 2100) || md5(token_id::text)
             WHERE token_id BETWEEN 100 AND 140"
                .to_owned(),
        )
        .await;
        assert_long_names_ordered(pool, "renames").await;
        // A bulk update and one statement over two registries.
        run("UPDATE shop.land_data SET name = repeat('B', 2100) || md5(token_id::text) WHERE token_id BETWEEN 200 AND 600;
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             SELECT a, g, repeat('M', 2100) || md5((g % 7)::text), 4, 0
             FROM unnest(ARRAY['L', 'E']) a CROSS JOIN generate_series(7001, 7010) g"
            .to_owned())
        .await;
        assert_long_names_ordered(pool, "bulk update and two registries").await;
        own.drop().await;
    }

    /// The tokens of the parcels' name page at `first`: ranked by the keys,
    /// and as the legacy read pages them.
    async fn parcel_name_pages(pool: &sqlx::PgPool, first: i64) -> (Vec<String>, Vec<String>) {
        let lands = crate::land_authz::LAND_MAINNET;
        let f = parse_filters(&pairs(&[("category", "parcel"), ("sortBy", "name")])).unwrap();
        assert_eq!(ranked_land_shape(&f), Some(RankedLand::Parcels));
        let now = 1_700_000_000_000;
        let (page, args) = build_ranked_land_page(
            &f,
            RankedLand::Parcels,
            lands,
            first,
            0,
            now,
            None,
            LastSale::default(),
        );
        let ranked = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
            .fetch_all(pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get("token_text"))
            .collect();
        let (page, args) = build_nfts_page(
            &f,
            sources_for(&f),
            Some(lands),
            first,
            0,
            now,
            None,
            true,
            LastSale::default(),
            None,
        );
        let legacy = sqlx::query_with(sqlx::AssertSqlSafe(page), args)
            .fetch_all(pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get("token_text"))
            .collect();
        (ranked, legacy)
    }

    /// One metadata upsert that renames a token (its UPDATE batch) and
    /// names a token whose metadata was removed (its INSERT batch), as the
    /// metadata fold writes: each batch places its names against ordinals
    /// that still follow their names, so the two-row page is the legacy one.
    #[tokio::test]
    async fn a_mixed_name_upsert_pages_by_the_new_names() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landmixedupsert").await
        else {
            return;
        };
        let pool = &own.pool;
        let land = crate::land_authz::LAND_MAINNET.land_registry;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             SELECT '{land}', g, 'owner', 1, 0 FROM generate_series(1, 3) g;
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log) VALUES
               ('{land}', 1, repeat('M', 2100) || 'c', 1, 0), ('{land}', 2, repeat('M', 2100) || 'm', 1, 0),
               ('{land}', 3, repeat('M', 2100) || 'z', 1, 0);
             DELETE FROM shop.land_data WHERE token_id = 3;
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log) VALUES
               ('{land}', 2, repeat('M', 2100) || 'b', 2, 0), ('{land}', 3, repeat('M', 2100) || 'a', 2, 0)
             ON CONFLICT (token_address, token_id) DO UPDATE SET name = EXCLUDED.name,
                 updated_block = EXCLUDED.updated_block, updated_log = EXCLUDED.updated_log;"
        )))
        .execute(pool)
        .await
        .unwrap();
        assert_long_names_ordered(pool, "mixed upsert").await;
        let (ranked, legacy) = parcel_name_pages(pool, 2).await;
        assert_eq!(legacy, ["3", "2"]);
        assert_eq!(ranked, legacy);
        own.drop().await;
    }

    /// A database from before the name rank: its objects dropped, the
    /// installation marker included.
    async fn drop_land_name_rank(pool: &sqlx::PgPool) {
        sqlx::raw_sql(
            "DROP TRIGGER lock_right_name_rank ON land_authz.token_right;
             DROP TRIGGER lock_metadata_name_rank ON shop.land_data;
             DROP TRIGGER rank_right_for_name ON land_authz.token_right;
             DROP TRIGGER clear_rights_for_name ON land_authz.token_right;
             DROP TRIGGER rank_land_name ON shop.land_data;
             DROP TRIGGER clear_land_names ON shop.land_data;
             DROP TRIGGER order_inserted_long_names ON shop.land_data;
             DROP TRIGGER order_updated_long_names ON shop.land_data;
             DROP TRIGGER land_data_offline_truncate ON shop.land_data;
             DROP TABLE land_authz.token_name_rank;
             DROP TABLE land_authz.long_name_writer;",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    /// The real migrator, on its own connection, installs the rank.
    async fn install_land_name_rank(pool: &sqlx::PgPool) {
        let migration_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        crate::db::schema_migrate::migrate(
            &migration_pool,
            crate::db::SCHEMA_SQL,
            crate::db::MIGRATIONS_SQL,
        )
        .await
        .unwrap();
        migration_pool.close().await;
    }

    /// A repeatable-read transaction whose snapshot is taken now, touching
    /// neither source.
    async fn pinned_snapshot(pool: &sqlx::PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SELECT pg_current_snapshot()")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx
    }

    /// `sql` on `conn` fails to serialize.
    async fn refused_to_serialize(conn: &mut sqlx::PgConnection, sql: &str) {
        let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
            .execute(conn)
            .await
            .unwrap_err();
        assert_eq!(
            refused
                .as_database_error()
                .and_then(|e| e.code())
                .as_deref(),
            Some("40001"),
            "{sql}: {refused}"
        );
    }

    /// Writers whose snapshots predate the rank's installation delete a
    /// token's metadata or its right: neither commits over rank rows it
    /// cannot see. Their fresh retries leave the first page the legacy one.
    #[tokio::test]
    async fn old_snapshot_deletes_retry_after_the_rank_installs() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landolddeletes").await else {
            return;
        };
        let pool = &own.pool;
        let land = crate::land_authz::LAND_MAINNET.land_registry;
        drop_land_name_rank(pool).await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             SELECT '{land}', g, 'owner', 1, 0 FROM generate_series(1, 3) g;
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log) VALUES
               ('{land}', 1, 'Alpha', 1, 0), ('{land}', 2, 'Beta', 1, 0), ('{land}', 3, 'Gamma', 1, 0);"
        )))
        .execute(pool)
        .await
        .unwrap();
        let mut old_names = pinned_snapshot(pool).await;
        let mut old_rights = pinned_snapshot(pool).await;
        install_land_name_rank(pool).await;
        let unname = "DELETE FROM shop.land_data WHERE token_id = 1";
        let withdraw = "DELETE FROM land_authz.token_right WHERE token_id = 2";
        refused_to_serialize(&mut old_names, unname).await;
        old_names.rollback().await.unwrap();
        refused_to_serialize(&mut old_rights, withdraw).await;
        old_rights.rollback().await.unwrap();
        for retry in [unname, withdraw] {
            let mut tx = pinned_snapshot(pool).await;
            sqlx::raw_sql(sqlx::AssertSqlSafe(retry.to_owned()))
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let (ranked, legacy) = parcel_name_pages(pool, 1).await;
            assert_eq!(ranked, legacy, "after {retry}");
        }
        let (ranked, legacy) = parcel_name_pages(pool, 1).await;
        assert_eq!(legacy, ["3"]);
        assert_eq!(ranked, legacy);
        own.drop().await;
    }

    /// One UPDATE moves two metadata keys holding the same oversize name,
    /// 2 to 3 and then 1 to 2: the moved names are placed, the one landing
    /// on an equal name included, and the one-row page is the legacy one.
    #[tokio::test]
    async fn a_metadata_key_move_places_the_moved_names() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landkeymove").await else {
            return;
        };
        let pool = &own.pool;
        let land = crate::land_authz::LAND_MAINNET.land_registry;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             SELECT '{land}', g, 'owner', 1, 0 FROM generate_series(1, 4) g;
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}', 2, repeat('A', 2101) || 'a', 1, 0);
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}', 1, repeat('A', 2101) || 'a', 1, 0);
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}', 4, repeat('A', 2101) || 'z', 1, 0);"
        )))
        .execute(pool)
        .await
        .unwrap();
        // Heap order moves 2 first, so the key it frees takes 1.
        let moved: Vec<i64> = sqlx::raw_sql(
            "SET enable_indexscan = off; SET enable_bitmapscan = off;
             UPDATE shop.land_data SET token_id = token_id + 1 WHERE token_id IN (1, 2) RETURNING token_id::bigint;
             RESET enable_indexscan; RESET enable_bitmapscan;",
        )
        .fetch_all(pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
        assert_eq!(moved, [3, 2]);
        assert_long_names_ordered(pool, "key move").await;
        let (ranked, legacy) = parcel_name_pages(pool, 1).await;
        assert_eq!(legacy, ["2"]);
        assert_eq!(ranked, legacy);
        own.drop().await;
    }

    /// A repeatable-read writer whose snapshot predates the rank's
    /// installation cannot place an oversize name among ordinals it cannot
    /// see: it fails to serialize, and its retry places the name in order.
    #[tokio::test]
    async fn an_oversize_writer_older_than_the_rank_retries() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landlongretry").await else {
            return;
        };
        let pool = &own.pool;
        let land = crate::land_authz::LAND_MAINNET.land_registry;
        drop_land_name_rank(pool).await;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             VALUES ('{land}', 1, 'owner', 1, 0);
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}', 1, repeat('M', 2100) || 'z', 1, 0);"
        )))
        .execute(pool)
        .await
        .unwrap();
        // The old writer's snapshot, taken before the installation, touches
        // neither source.
        let mut old = pinned_snapshot(pool).await;
        install_land_name_rank(pool).await;
        let insert = format!(
            "INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
             VALUES ('{land}', 2, 'owner', 2, 0);
             INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log)
             VALUES ('{land}', 2, repeat('M', 2100) || 'a', 2, 0);"
        );
        let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(insert.clone()))
            .execute(&mut *old)
            .await
            .unwrap_err();
        assert_eq!(
            refused
                .as_database_error()
                .and_then(|e| e.code())
                .as_deref(),
            Some("40001"),
            "{refused}"
        );
        old.rollback().await.unwrap();
        let mut retry = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *retry)
            .await
            .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(insert))
            .execute(&mut *retry)
            .await
            .unwrap();
        retry.commit().await.unwrap();
        assert_long_names_ordered(pool, "retried writer").await;
        let (ranked, legacy) = parcel_name_pages(pool, 1).await;
        assert_eq!(legacy, ["2"]);
        assert_eq!(ranked, legacy);
        own.drop().await;
    }

    /// The ranked LAND page reads its own keys: on 20,000 parcels and 400
    /// estates (half with a member), the first page of 24 and a page at
    /// 1,000 touch a bounded number of buffers (448 and 469 when written),
    /// and the rank's totals the rank row, its cursor and the log's newest
    /// event (6).
    #[tokio::test]
    async fn the_ranked_land_page_reads_its_own_keys() {
        let Some(own) = crate::market::tests::support::OwnDb::create("landrankio").await else {
            return;
        };
        let pool = own.pool.clone();
        let lands = crate::land_authz::LAND_MAINNET;
        let (land, estate) = (lands.land_registry, lands.estate_registry);
        let settings = crate::land_authz::Settings::for_tests();
        let owner = "0x00000000000000000000000000000000000000aa";
        sqlx::query(
            "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, full_replay_started, history_timestamps_ready) \
             VALUES ($1, $2, $3, 100000, true, true)",
        )
        .bind(&settings.network)
        .bind(land)
        .bind(estate)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             SELECT g, 0, 1600000000 + g, '{land}', 'transfer', g, '{owner}' FROM generate_series(1, 20000) g; \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             SELECT g * 50, 1, 1600000000 + g * 50, '{estate}', 'transfer', g, '{owner}' FROM generate_series(1, 400) g; \
             INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, estate_id) \
             SELECT g * 50, 2, 1600000000 + g * 50, '{estate}', 'add_land', g, g FROM generate_series(1, 400) g WHERE g % 2 = 0;"
        )))
        .execute(&pool)
        .await
        .unwrap();
        crate::land_authz::indexer::fold(&pool, &settings, None)
            .await
            .unwrap();
        assert!(
            crate::land_authz::indexer::mark_folded(&pool, &settings, 100_000)
                .await
                .unwrap()
        );
        sqlx::raw_sql(
            "VACUUM ANALYZE land_authz.token_right, land_authz.authz_event, land_authz.estate_land",
        )
        .execute(&pool)
        .await
        .unwrap();
        let buffers = |plan: &serde_json::Value| -> u64 {
            let root = &plan[0]["Plan"];
            let counter = |name: &str| {
                root[name]
                    .as_u64()
                    .unwrap_or_else(|| panic!("the plan reports {name}: {plan}"))
            };
            counter("Shared Hit Blocks") + counter("Shared Read Blocks")
        };
        let explain = |sql: String, args: sqlx::postgres::PgArguments| {
            let pool = pool.clone();
            async move {
                let plan: serde_json::Value = sqlx::query_scalar_with(
                    sqlx::AssertSqlSafe(format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql}")),
                    args,
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                plan
            }
        };
        let f = parse_filters(&pairs(&[("isLand", "true"), ("minEstateSize", "1")])).unwrap();
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            ranked_land_counts(&mut conn, lands).await.unwrap(),
            Some((20_000, 200))
        );
        drop(conn);
        let now = 1_700_000_000_000;
        let mut pages = Vec::new();
        for skip in [0, 1_000] {
            let (sql, args) = build_ranked_land_page(
                &f,
                RankedLand::Land,
                lands,
                24,
                skip,
                now,
                None,
                LastSale::default(),
            );
            pages.push(buffers(&explain(sql, args).await));
        }
        let gate: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {RANKED_LAND_GATE_SQL}"
        )))
        .bind(land)
        .bind(estate)
        .fetch_one(&pool)
        .await
        .unwrap();
        let gate = buffers(&gate);
        eprintln!(
            "ranked LAND page buffers: first page {}, skip 1000 {}; totals {}",
            pages[0], pages[1], gate
        );
        assert!(
            pages[0] <= 600,
            "the first page touches {} buffers",
            pages[0]
        );
        assert!(
            pages[1] <= 1_000,
            "a page at 1,000 touches {} buffers",
            pages[1]
        );
        assert!(gate <= 10, "the totals touch {gate} buffers");
        own.drop().await;
    }

    #[test]
    fn ids_filter_parses_canonically_and_emits_sargable_predicates() {
        let max_u256 =
            "115792089237316195423570985008687907853269984665640564039457584007913129639935";
        let too_long = format!("0xabc-{}", "9".repeat(79));
        let (contracts, tokens) = parse_nft_ids(&[
            "0xAbC-0".into(),
            "0xabc-0".into(),
            format!("0xDeF-{max_u256}"),
            "nohyphen".into(),
            "-1".into(),
            "0xabc-".into(),
            "0xabc-00".into(),
            "0xabc-01".into(),
            "0xabc-+1".into(),
            "0xabc-1.0".into(),
            "0xabc-xyz".into(),
            too_long,
        ]);
        assert_eq!(contracts, vec!["0xabc", "0xdef"]);
        assert_eq!(tokens, vec!["0", max_u256]);

        // All malformed ids emit FALSE with no numeric cast.
        let bad = parse_filters(&pairs(&[("id", "bad"), ("id", "0xabc-01")])).unwrap();
        let ((page, _), (total, _)) =
            build_nfts_query(&bad, sources_for(&bad), None, 24, 0, 1, None);
        for sql in [&page, &total] {
            assert!(sql.contains("WHERE FALSE"), "{sql}");
            assert!(!sql.contains("|| '-' ||"), "{sql}");
            assert!(!sql.contains("unnest("), "{sql}");
        }

        // Single-contract ids emit SARGable ANY predicates without a pair semi-join.
        let one_contract = parse_filters(&pairs(&[
            ("id", "0xAbC-1"),
            ("id", "0xabc-2"),
            ("id", "0xabc-bad"),
        ]))
        .unwrap();
        let ((page, _), (total, _)) = build_nfts_query(
            &one_contract,
            sources_for(&one_contract),
            None,
            24,
            0,
            1,
            None,
        );
        for sql in [&page, &total] {
            assert!(
                sql.contains("c.contract_address = ANY($")
                    && sql.contains("c.token_id = ANY($")
                    && sql.contains("::text[]::numeric[])")
                    && !sql.contains("|| '-' ||")
                    && !sql.contains("unnest("),
                "{sql}"
            );
        }

        // Multi-contract, multi-token ids use exact-pair unnest pushed into
        // every UNION ALL leg of page, total, and on_sale (no cartesian SAOP
        // and no outer filter blocking pushdown across UNION ALL).
        let multi = parse_filters(&pairs(&[
            ("id", "0xaaa-1"),
            ("id", "0xbbb-2"),
            ("id", "0xAAA-1"),
        ]))
        .unwrap();
        let ((page, _), (total, _)) = build_nfts_query(
            &multi,
            sources_for(&multi),
            Some(LAND_MAINNET),
            24,
            0,
            1,
            None,
        );
        let multi_on_sale = parse_filters(&pairs(&[
            ("isOnSale", "true"),
            ("id", "0xaaa-1"),
            ("id", "0xbbb-2"),
        ]))
        .unwrap();
        let (on_sale_sql, _) = build_nfts_on_sale(
            &multi_on_sale,
            sources_for(&multi_on_sale),
            Some(LAND_MAINNET),
            24,
            0,
            1,
            None,
            LastSale::default(),
            false,
        );
        const PAIR_UNNEST: &str =
            "(c.contract_address, c.token_id) IN (SELECT k.c, k.t::numeric FROM unnest(";
        for (sql, min_legs) in [(&page, 2), (&total, 2), (&on_sale_sql, 4)] {
            assert!(
                !sql.contains("c.contract_address = ANY($")
                    && !sql.contains("c.token_id = ANY($")
                    && sql.matches(PAIR_UNNEST).count() >= min_legs
                    && !sql.contains("FROM listed c WHERE")
                    && !sql.contains("FROM counted c WHERE")
                    && !sql.contains("|| '-' ||"),
                "{sql}"
            );
        }
    }

    #[tokio::test]
    async fn ids_filter_matches_exact_pairs_and_rejects_cross_pairs_and_malformed_ids() {
        let Some(own) = crate::market::tests::support::OwnDb::create("nftids").await else {
            return;
        };
        let pool = own.pool.clone();
        let c1 = "0x00000000000000000000000000000000000000c1";
        let c2 = "0x00000000000000000000000000000000000000c2";
        let owner = "0x00000000000000000000000000000000000000aa";
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c1}', 137, 'C1', '{owner}', '{owner}', 'urn:decentraland:matic:collections-v2:{c1}', true, true, false, 1, 1, 1, now()), \
                    ('matic', '{c2}', 137, 'C2', '{owner}', '{owner}', 'urn:decentraland:matic:collections-v2:{c2}', true, true, false, 1, 1, 1, now()); \
             INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', '{c1}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c1}:0', '{owner}', 'rare', 2, 10, 8, 5, 'i', 'Hat 1', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()), \
                    ('matic', '{c2}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c2}:0', '{owner}', 'rare', 2, 10, 8, 5, 'i', 'Hat 2', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
             INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', '{c1}', 1, '{owner}', 0, 1, 1, 101, 1, 0, 101), \
                    ('matic', '{c1}', 2, '{owner}', 0, 2, 2, 102, 2, 0, 102), \
                    ('matic', '{c2}', 1, '{owner}', 0, 1, 3, 103, 3, 0, 103), \
                    ('matic', '{c2}', 2, '{owner}', 0, 2, 4, 104, 4, 0, 104); \
             INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             VALUES ('{LAND_REGISTRY_MAINNET}', 10, 1, 1, '{owner}', 1, 0), \
                    ('{LAND_REGISTRY_MAINNET}', 20, 2, 2, '{owner}', 2, 0); \
             INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log) \
             VALUES ('{ESTATE_REGISTRY_MAINNET}', 10, '{owner}', 3, 0), \
                    ('{ESTATE_REGISTRY_MAINNET}', 20, '{owner}', 4, 0); \
             INSERT INTO land_authz.estate_land (land_token_id, estate_token_id, updated_block, updated_log) \
             VALUES (10, 10, 3, 0), (20, 20, 4, 0);"
        )))
        .execute(&pool)
        .await
        .unwrap();

        let query = |params: &[(&str, &str)], land: Option<LandNetwork>| {
            let pool = pool.clone();
            let f = parse_filters(&pairs(params)).unwrap();
            async move {
                let ((page_sql, page_args), (total_sql, total_args)) =
                    build_nfts_query(&f, sources_for(&f), land, 24, 0, 1, None);
                let rows = sqlx::query_with(sqlx::AssertSqlSafe(page_sql), page_args)
                    .fetch_all(&pool)
                    .await
                    .unwrap();
                let total: i64 =
                    sqlx::query_scalar_with(sqlx::AssertSqlSafe(total_sql), total_args)
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                let mut got: Vec<(String, String)> = rows
                    .iter()
                    .map(|r| (r.get("contract_address"), r.get("token_text")))
                    .collect();
                got.sort();
                (got, total)
            }
        };

        // Cross-pairs (c1, 2) and (c2, 1) are rejected.
        assert_eq!(
            query(
                &[
                    ("network", "MATIC"),
                    ("id", &format!("{}-1", c1.to_uppercase())),
                    ("id", &format!("{c2}-2")),
                ],
                None,
            )
            .await,
            (
                vec![
                    (c1.to_string(), "1".to_string()),
                    (c2.to_string(), "2".to_string()),
                ],
                2
            )
        );

        // Malformed and non-canonical ids return empty without cast errors.
        assert_eq!(
            query(
                &[
                    ("network", "MATIC"),
                    ("id", &format!("{c1}-01")),
                    ("id", &format!("{c1}-notanumber")),
                    ("id", "garbage"),
                ],
                None,
            )
            .await,
            (vec![], 0)
        );

        // Valid ids alongside malformed ones match only the valid canonical pair.
        assert_eq!(
            query(
                &[
                    ("network", "MATIC"),
                    ("id", &format!("{c1}-2")),
                    ("id", &format!("{c1}-01")),
                    ("id", &format!("{c2}-abc")),
                ],
                None,
            )
            .await,
            (vec![(c1.to_string(), "2".to_string())], 1)
        );

        // LAND + Estate cross-pairs (LAND, 20) and (ESTATE, 10) are rejected.
        let mut expected_land = vec![
            (LAND_REGISTRY_MAINNET.to_string(), "10".to_string()),
            (ESTATE_REGISTRY_MAINNET.to_string(), "20".to_string()),
        ];
        expected_land.sort();
        assert_eq!(
            query(
                &[
                    ("isLand", "true"),
                    ("id", &format!("{LAND_REGISTRY_MAINNET}-10")),
                    ("id", &format!("{ESTATE_REGISTRY_MAINNET}-20")),
                ],
                Some(LAND_MAINNET),
            )
            .await,
            (expected_land, 2)
        );

        own.drop().await;
    }
}

#[cfg(test)]
#[path = "land_listing_tests.rs"]
mod land_listing_tests;
