//! What the explorer map's tile grid takes from Shop for the LAND and Estate
//! tokens (`explore::api::map::LandMarket`, implemented by `serve` over
//! [`land_market`], since Explore sits below Shop): the legacy order of each
//! token (`shop.nft_order`, whatever its status, so the grid can tell a live
//! order and date the last order event), the open off-chain listings that
//! sell one ([`super::catalog::unified_trades_cte_of`]: Shop's own open-trade
//! rule, so the map prices what the Shop lists), the LAND data names
//! (`shop.land_data`, with the time of the log that wrote each) and this
//! node's open rental listings (`signatures.*`, an empty set being the truth),
//! and, for the parcel metadata documents, one LAND's data name and
//! description ([`parcel_data`]).
//!
//! Every read, readiness included, runs on the caller's connection: the
//! explorer map passes the REPEATABLE READ snapshot its LAND rows came from,
//! so the LAND facts, the index cursors and these rows are one state of the
//! database. A rewind that withdraws a publication and deletes rows after
//! the snapshot began is invisible to it; the next build sees it whole.
//!
//! Readiness, the stage-5 rule (`check_ready`), on the caller's clock (the
//! map build passes its snapshot's transaction clock, the one every
//! comparison of the build uses): the grid's chain must be
//! Ethereum mainnet (the nft index walks only it), the nft index published
//! on Ethereum (it folds the orders and the names; `chain_walk::ready_sql`,
//! the cursor bound to chain 1) and `shop.trades` readable
//! ([`super::trades::readiness_on`]), and the trade-events index current on
//! Ethereum (`trade_events::stale_networks_on`); otherwise
//! [`LandMarketError::Unready`] names the source and the grid is not built.
//! The trades' chain verdicts (`shop.trade_chain_state`) close sold and
//! cancelled listings, as they do for the Shop (`unified_trades`).
//! Trades count only when priced in MANA: an ERC-20 (received asset type 1)
//! whose token is the chain's MANA (`listings::mana_token`); another token,
//! or a price in USD-pegged MANA, is not a MANA amount. Rental listings are the ones
//! signed for the grid's chain and its Rentals contract.
//!
//! The trades are read from the LAND on-sale offers (`land_listing`) when
//! their gate passes on the caller's snapshot at its clock and the grid's
//! chain and registries are the offers' ([`trades_path`]): every served offer
//! the map prices (`land_listing::map_offers_sql`), which on such a snapshot
//! are the rows of the live read. Otherwise they are read live
//! ([`trades_sql`]). The marks and the pass decide the path alike, each on
//! its own snapshot, and the marks name it.

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{PgConnection, Row};

use super::chain_walk::{self, ChainNet, INDEXER_NFT};
use super::{MarketplaceState, Source};
use crate::rentals::signature::rentals_contract;

/// `shop.nft_order`'s row of a LAND or Estate token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandOrder {
    pub contract_address: String,
    pub token_id: String,
    pub open: bool,
    pub seller: String,
    /// Wei, decimal.
    pub price: String,
    pub expires_at_ms: i64,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds.
    pub updated_at: i64,
}

/// An open `public_nft_order` selling a LAND or Estate token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandTrade {
    pub id: String,
    pub contract_address: String,
    pub token_id: String,
    pub signer: String,
    /// Wei, decimal.
    pub price: String,
    pub created_at_ms: i64,
}

/// An open, unexpired rental listing of a LAND or Estate token; periods as
/// `(min_days, max_days, price_per_day)`, by `min_days`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandRental {
    pub contract_address: String,
    pub token_id: String,
    pub expiration_ms: i64,
    pub updated_at_ms: i64,
    pub periods: Vec<(i64, i64, String)>,
}

/// `shop.land_data`'s row of a LAND or Estate token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandData {
    pub contract_address: String,
    pub token_id: String,
    pub name: Option<String>,
    /// Unix seconds of the Update log that wrote it.
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct LandMarket {
    pub orders: Vec<LandOrder>,
    pub trades: Vec<LandTrade>,
    pub rentals: Vec<LandRental>,
    pub data: Vec<LandData>,
}

#[derive(Debug)]
pub enum LandMarketError {
    Unready(Source, String),
    Failed(anyhow::Error),
}

impl From<sqlx::Error> for LandMarketError {
    fn from(e: sqlx::Error) -> Self {
        Self::Failed(e.into())
    }
}

/// A shared database error: the error itself when no one else holds it, so
/// the `anyhow` chain is the same as for an unshared one. While another
/// holder keeps it (a failed read handed to several requests), the error is
/// the `Arc`: its chain and `{:#}` read the same, but
/// `downcast_ref::<sqlx::Error>()` finds nothing, its type being
/// `Arc<sqlx::Error>`. No caller downcasts it: the map adds context to it or
/// formats it.
impl From<std::sync::Arc<sqlx::Error>> for LandMarketError {
    fn from(e: std::sync::Arc<sqlx::Error>) -> Self {
        match std::sync::Arc::try_unwrap(e) {
            Ok(e) => e.into(),
            Err(e) => Self::Failed(e.into()),
        }
    }
}

/// The `shop.nft_order` rows (as `alias`) the build reads: the legacy orders
/// on Ethereum of the registries `registry` matches (`= ANY($1)`, both
/// registries, for the build; `= a.addr`, one registry, for [`marks_sql`],
/// which positions the same rows one registry at a time).
fn orders_filter(alias: &str, registry: &str) -> String {
    format!("{alias}.network = 'ethereum' AND {alias}.contract_address {registry}")
}

/// The `shop.land_data` rows (as `alias`) the build reads: the names of the
/// registries `registry` matches, as in [`orders_filter`].
fn data_filter(alias: &str, registry: &str) -> String {
    format!("{alias}.token_address {registry}")
}

/// The columns the build reads of an order (as `o`).
const ORDER_COLUMNS: &str = "o.contract_address, o.token_id::text AS token_id, o.status = 'open' AS open, o.seller, \
    o.price::text AS price, o.expires_at, o.created_at, o.updated_at";

/// Every order of the registries `$1`.
fn orders_sql() -> String {
    format!(
        "SELECT {ORDER_COLUMNS} FROM shop.nft_order o WHERE {}",
        orders_filter("o", "= ANY($1)")
    )
}

/// The orders of the registries `$1` written past the position (`$2`
/// block, `$3` log), up to block `$4`, the newest order's in the same
/// snapshot: one range of `nft_order_position_idx` per registry.
///
/// No order of the snapshot is past the newest, so the closed range
/// selects the same rows as the open one; it is there for the planner,
/// which estimates the range from `updated_block`'s statistics over every
/// network. Polygon's block numbers run higher than Ethereum's, so an open
/// range past an Ethereum block looks like most of the table, and the
/// planner takes the primary key instead and filters every order of the
/// registries. A range between two Ethereum blocks is estimated as the few
/// rows it holds.
fn orders_since_sql() -> String {
    format!(
        "SELECT {ORDER_COLUMNS} FROM unnest($1::text[]) a(addr) \
         JOIN shop.nft_order o ON {} AND o.updated_block BETWEEN $2::bigint AND $4::bigint \
           AND (o.updated_block, o.updated_log) > ($2::bigint, $3::int)",
        orders_filter("o", "= a.addr")
    )
}

/// The columns the build reads of a name (as `d`), and its time. The time
/// stored with the row is taken while it is its position's
/// (`updated_time_block = updated_block`) and positive. Otherwise the log that
/// wrote the name is read by primary key (`shop.nft_event`): a row not filled
/// yet, one an older binary folded, and one whose log had no time when it was
/// written. Either way the value is the log's time.
const DATA_COLUMNS: &str = "d.token_address, d.token_id::text AS token_id, d.name, \
    CASE WHEN d.updated_time_block = d.updated_block AND d.updated_time > 0 THEN d.updated_time \
         ELSE (SELECT e.block_time FROM shop.nft_event e \
               WHERE e.network = 'ethereum' AND e.block_number = d.updated_block AND e.log_index = d.updated_log) \
    END AS block_time";

/// Every name of the registries `$1`.
fn data_sql() -> String {
    format!(
        "SELECT {DATA_COLUMNS} FROM shop.land_data d WHERE {}",
        data_filter("d", "= ANY($1)")
    )
}

/// The names of the registries `$1` written past the position (`$2`
/// block, `$3` log), up to block `$4`, the newest name's in the same
/// snapshot: one range of `land_data_position_idx` per registry. The range
/// is closed as in [`orders_since_sql`].
fn data_since_sql() -> String {
    format!(
        "SELECT {DATA_COLUMNS} FROM unnest($1::text[]) a(addr) \
         JOIN shop.land_data d ON {} AND d.updated_block BETWEEN $2::bigint AND $4::bigint \
           AND (d.updated_block, d.updated_log) > ($2::bigint, $3::int)",
        data_filter("d", "= a.addr")
    )
}

/// The open, unexpired rental listings of the registries `contracts_p` at
/// `now_p` signed for chain `chain_p` and its Rentals contract `venue_p`, with
/// their periods: what the build reads, and what [`marks_sql`] digests.
fn rentals_sql(contracts_p: &str, now_p: &str, chain_p: &str, venue_p: &str) -> String {
    format!(
        "SELECT r.id, r.contract_address, r.token_id::text AS token_id, r.expiration, r.updated_at, \
           (SELECT jsonb_agg(jsonb_build_array(p.min_days, p.max_days, p.price_per_day::text) ORDER BY p.min_days, p.max_days) \
              FROM signatures.rental_periods p WHERE p.rental_id = r.id) AS periods \
         FROM signatures.rentals r \
         WHERE r.status = 'open' AND r.contract_address = ANY({contracts_p}) AND r.expiration >= {now_p} \
           AND r.chain_id = {chain_p} AND lower(r.rental_contract_address) = {venue_p} \
           AND EXISTS (SELECT 1 FROM signatures.rental_periods p WHERE p.rental_id = r.id)"
    )
}

/// The `unified_trades` rows the map prices LAND and Estate tokens with:
/// sells of a token on Ethereum, received in the MANA token `mana_p`.
fn land_trades_filter(mana_p: &str) -> String {
    format!(
        "u.type = 'public_nft_order' AND u.token_id IS NOT NULL AND lower(u.network) = 'ethereum' \
         AND u.received_asset_type = 1 AND lower(u.received_contract) = {mana_p}"
    )
}

/// The columns the build reads of a `unified_trades` row, and [`marks_sql`]
/// digests.
const TRADE_COLUMNS: &str = "u.id::text AS id, u.contract_address_sent, u.token_id, u.signer, \
    u.amount_received::text AS price, (EXTRACT(EPOCH FROM u.created_at) * 1000)::bigint AS created_at_ms";

/// The open trades of the LAND and Estate registries on Ethereum priced in
/// MANA: `$1` now, `$2` the trades floor (`trades::mirrored_since`), `$3`
/// the two registries, `$4` the chain's MANA token.
fn trades_sql() -> String {
    format!(
        "WITH {} SELECT {TRADE_COLUMNS} FROM unified_trades u WHERE {}",
        super::catalog::unified_trades_cte_of("$1", "$2", Some("$3")),
        land_trades_filter("$4")
    )
}

/// `None` when the trades are read from the LAND on-sale offers on `conn`'s
/// snapshot at `now`: the grid's chain is the served Ethereum chain, its
/// registries are the offers' (`land_listing::land_network`) and the
/// offers' gate passes (`land_listing::gate_fallback`). Otherwise what sends
/// them live: `network`, or the gate clause.
async fn trades_path(
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    estate: &str,
    now: DateTime<Utc>,
) -> Result<Option<String>, sqlx::Error> {
    let offers = super::land_listing::land_network();
    let (eth, _) = super::catalog::served_chains();
    if chain_id != eth
        || !land.eq_ignore_ascii_case(offers.land_registry)
        || !estate.eq_ignore_ascii_case(offers.estate_registry)
    {
        return Ok(Some("network".to_string()));
    }
    super::land_listing::gate_fallback(conn, offers, now.naive_utc()).await
}

/// The hex SHA-256 of the rows of `rows_sql` (a subquery), as text, ordered
/// by `order_by` and then by the whole row: a total order, so equal rows
/// give equal digests whatever plan reads them (a trade has a row per
/// asset, so its `id` alone ties).
fn rows_digest(rows_sql: &str, order_by: &str) -> String {
    format!(
        "(SELECT encode(sha256(convert_to(coalesce(string_agg(x::text, ',' ORDER BY {order_by}, x::text), ''), 'UTF8')), 'hex') \
          FROM ({rows_sql}) x)"
    )
}

/// What the map build watches on Shop's side ([`land_market_marks`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LandMarketMarks {
    /// Every source [`land_market`] needs is ready.
    pub ready: bool,
    /// Moves whenever a row [`land_market`] reads changes, or its readiness
    /// does; opaque, compared for equality only.
    pub marks: String,
}

/// The newest write of the rows of `table` (as `t`) that `filter` selects
/// for a registry `a.addr`: one maximum over all the registries
/// `contracts_p`, not one per registry, in columns `b` (block) and `l` (log),
/// and no row when they have none. One maximum is enough: the fold stamps
/// every row it writes with an event newer than every row of either
/// registry, so a write to any of them moves it. Each registry is one
/// backward seek of an index that leads with the registry and ends with the
/// position (`nft_order_position_idx`, `land_data_position_idx`), so it
/// reads a few pages however many rows the registries hold.
fn newest_row(table: &str, filter: &str, contracts_p: &str) -> String {
    format!(
        "SELECT p.b, p.l FROM unnest({contracts_p}::text[]) a(addr) \
           CROSS JOIN LATERAL (SELECT t.updated_block AS b, t.updated_log AS l FROM {table} t WHERE {filter} \
                               ORDER BY t.updated_block DESC, t.updated_log DESC LIMIT 1) p \
           ORDER BY p.b DESC, p.l DESC LIMIT 1"
    )
}

/// [`newest_row`], the maximum over all the registries, as `block.log`, or
/// `-`.
fn newest_position(table: &str, filter: &str, contracts_p: &str) -> String {
    format!(
        "coalesce((SELECT n.b || '.' || n.l FROM ({}) n), '-')",
        newest_row(table, filter, contracts_p)
    )
}

/// The second at which the build next drops a live order of the registries
/// `contracts_p`, or `-`. An order is live at `now_s` (now in seconds
/// rounded half up) while its expiry, rounded half up to seconds, is past
/// it: `floor((expires_at + 500) / 1000) > now_s`, which for whole
/// milliseconds is `expires_at >= now_s * 1000 + 500`. That form is a range
/// of `nft_order_open_idx`, so the earliest live expiry is one seek per
/// registry, and saturated expiries round without overflow as numeric.
fn next_expiry(contracts_p: &str, now_s_p: &str) -> String {
    format!(
        "coalesce((SELECT min(x.s)::text FROM unnest({contracts_p}::text[]) a(addr) \
           CROSS JOIN LATERAL (SELECT floor((o.expires_at::numeric + 500) / 1000) AS s FROM shop.nft_order o \
                               WHERE {orders} AND o.status = 'open' AND o.expires_at >= {now_s_p}::bigint * 1000 + 500 \
                               ORDER BY o.expires_at LIMIT 1) x), '-')",
        orders = orders_filter("o", "= a.addr"),
    )
}

/// [`land_market_marks`]' one statement: `$1` now, `$2` now in seconds rounded
/// half up (as the map build rounds it), `$3` the
/// two registries, `$4` the trades floor, `$5` the MANA token, `$6` the
/// chain, `$7` its Rentals contract.
///
/// The nft index's orders and names are marked by the cursor's rewrite
/// counts and their newest positions, each one maximum over both
/// registries. `reorg_rewinds` and `rebuilds` are
/// raised in the transaction of every rewrite in place: a rewind, the
/// rebuild that clears the projection, and the estate repair's refold, the
/// only writes that delete these rows or set an older position. Between two
/// raises the walk only appends events and the fold stamps each row it
/// writes with the event it applies, which is newer than every row's, so
/// any change moves the newest position. One edge is left: the walk records
/// a fold's block (`chain_walk::record_fold`) in a transaction after the
/// fold's own, so after a crash between the two the next pass folds those
/// blocks again, and an estate repair reopened meanwhile can make that
/// refold write an Estate name at an older position, with no count raised.
/// The repair's end replaces the Estate names and raises `rebuilds` in one
/// transaction, so these marks move and the next build whose snapshot sees
/// that commit reads the names whole; the served grid then follows as for
/// any change, subject to the map's publication floor. The clock alone changes
/// which orders are live: [`next_expiry`] is the second it next does, so the
/// marks move at the very instant the build drops an expired order. Each of
/// these reads a few index pages, not the registries' rows.
///
/// The rentals are a small set, marked by a digest of the very rows
/// [`land_market`] reads at `$1`. The trades are marked by the path they are
/// read on ([`trades_path`]): on the offers (`offers`), by what the offers
/// read depends on (`land_listing::map_marks_sql`: the generation and the
/// next clock, floor and publication transitions, a few index pages);
/// live, by a digest of the rows, which have both an open verdict and
/// published LAND or Estate ownership.
fn marks_sql(offers: bool) -> String {
    let (cte, trades) = trade_marks_sql(offers);
    format!(
        "WITH {cte} \
         SELECT EXISTS (SELECT 1 FROM shop.chain_cursor c WHERE c.indexer = 'nft' AND c.network = 'ethereum' AND {nft_ready}) AS nft_ready, \
           EXISTS (SELECT 1 FROM shop.chain_cursor c WHERE c.indexer = 'trade_events' AND c.network = 'ethereum' AND {verdicts_ready}) AS verdicts_ready, \
           concat_ws('|', \
             coalesce((SELECT c.reorg_rewinds || '.' || c.rebuilds FROM shop.chain_cursor c WHERE c.indexer = 'nft' AND c.network = 'ethereum'), '-'), \
             {next_expiry}, \
             {orders}, \
             {data}, \
             coalesce({trades}, '-'), \
             {rentals}) AS marks",
        nft_ready = chain_walk::ready_sql("c", "$1"),
        next_expiry = next_expiry("$3", "$2"),
        orders = newest_position("shop.nft_order", &orders_filter("t", "= a.addr"), "$3"),
        data = newest_position("shop.land_data", &data_filter("t", "= a.addr"), "$3"),
        verdicts_ready = super::trade_events::verdicts_ready_sql("c", "$1"),
        rentals = rows_digest(&rentals_sql("$3", "$1", "$6", "$7"), "x.id"),
    )
}

/// The trades' part of [`marks_sql`] (same parameters): its CTE items and
/// its expression, `L.` and what the offers read depends on, or `T.` and the
/// digest of the live rows.
fn trade_marks_sql(offers: bool) -> (String, String) {
    if offers {
        let land = super::land_listing::land_network();
        (
            super::land_listing::publication_ctes_sql(land, "$1"),
            super::land_listing::map_marks_sql("$1", "$4"),
        )
    } else {
        (
            super::catalog::unified_trades_cte_of("$1", "$4", Some("$3")),
            format!(
                "'T.' || {}",
                rows_digest(
                    &format!(
                        "SELECT {TRADE_COLUMNS} FROM unified_trades u WHERE {}",
                        land_trades_filter("$5")
                    ),
                    "x.id",
                )
            ),
        )
    }
}

/// The marks of what [`land_market`] would read for `land` and `estate` on
/// chain `chain_id` at `now`, on `conn`: one read-only statement, cheap
/// enough to run every few seconds, so the map rebuilds when Shop's side of
/// its inputs changes rather than on a timer.
pub async fn land_market_marks(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    estate: &str,
    now: DateTime<Utc>,
) -> Result<LandMarketMarks, LandMarketError> {
    let mainnet = ChainNet::Ethereum.chain_id();
    let (Some(mana), true) = (super::listings::mana_token(chain_id), chain_id == mainnet) else {
        return Ok(LandMarketMarks {
            ready: false,
            marks: format!("chain {chain_id}"),
        });
    };
    let trades_ready = match super::trades::readiness_on(state, conn, now).await {
        Ok(_) => true,
        Err(super::trades::NotReady::Refused(_)) => false,
        Err(super::trades::NotReady::Database(e)) => return Err(e.into()),
    };
    let contracts = vec![land.to_ascii_lowercase(), estate.to_ascii_lowercase()];
    let naive_now = now.naive_utc();
    let offers = trades_path(conn, chain_id, land, estate, now)
        .await?
        .is_none();
    let (nft_ready, verdicts_ready, marks): (bool, bool, String) =
        sqlx::query_as(sqlx::AssertSqlSafe(marks_sql(offers)))
            .bind(naive_now)
            .bind((now.timestamp_millis() + 500).div_euclid(1000))
            .bind(&contracts)
            .bind(super::trades::mirrored_since(&state.settings, naive_now))
            .bind(mana)
            .bind(crate::market::casts::to_i32(chain_id).map_err(sqlx::Error::from)?)
            .bind(rentals_contract(
                crate::market::casts::to_u64(chain_id).map_err(sqlx::Error::from)?,
            ))
            .fetch_one(&mut *conn)
            .await?;
    // Every source the build's `check_ready` asks for, the trade-events
    // verdicts current on Ethereum included (`trade_events::stale_networks_on`
    // over the same `verdicts_ready_sql`).
    Ok(LandMarketMarks {
        ready: nft_ready && trades_ready && verdicts_ready,
        marks: format!("{nft_ready}|{trades_ready}|{verdicts_ready}|{marks}"),
    })
}

/// The LAND and Estate facts of `land` and `estate` (lowercase registry
/// addresses of chain `chain_id`) at `now`, read on `conn` (see the module
/// docs), or the source that is not ready.
pub async fn land_market(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    estate: &str,
    now: DateTime<Utc>,
) -> Result<LandMarket, LandMarketError> {
    check_ready(state, conn, chain_id, now).await?;
    read(state, conn, chain_id, land, estate, now).await
}

/// What a read covered of the nft index's LAND and Estate orders and names:
/// the Ethereum cursor's rewrite counts (`reorg_rewinds`, `rebuilds`) and
/// the newest position of each, one maximum over both registries, `None`
/// when there is no row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LandMarketGeneration {
    pub rewrites: (i32, i32),
    pub orders: Option<(i64, i32)>,
    pub data: Option<(i64, i32)>,
}

/// A [`land_market_since`] read.
#[derive(Debug, Clone)]
pub struct LandMarketDelta {
    /// `rows` is every row, as [`land_market`] reads them: no generation was
    /// held, or the nft index rewrote rows in place since it.
    pub complete: bool,
    /// Otherwise, the orders and names written past the held generation,
    /// each the current row of its token, and every trade and rental.
    pub rows: LandMarket,
    /// What these rows cover, for the next read.
    pub generation: LandMarketGeneration,
}

/// [`LandMarketGeneration`] in one statement: `$1` the two registries.
fn generation_sql() -> String {
    format!(
        "SELECT c.reorg_rewinds, c.rebuilds, o.b AS order_block, o.l AS order_log, d.b AS data_block, d.l AS data_log \
         FROM (SELECT 1) one \
         LEFT JOIN shop.chain_cursor c ON c.indexer = 'nft' AND c.network = 'ethereum' \
         LEFT JOIN LATERAL ({orders}) o ON true \
         LEFT JOIN LATERAL ({data}) d ON true",
        orders = newest_row("shop.nft_order", &orders_filter("t", "= a.addr"), "$1"),
        data = newest_row("shop.land_data", &data_filter("t", "= a.addr"), "$1"),
    )
}

/// [`land_market`] continued from `held`, the generation of an earlier read
/// of the same registries and chain whose rows the caller keeps.
///
/// While the nft index has not rewritten rows in place since `held` (its
/// rewrite counts are equal), every order or name that changed was written
/// with a position past the held one: the fold stamps each row it writes
/// with the newer event it applies, and only a rewind, the rebuild's clear
/// or the estate repair's refold delete a row or set an older position,
/// each raising a count in its transaction. So those rows, written over the
/// held ones by token, give what [`land_market`] reads now. They are read
/// by range of the position indexes, a few pages plus the rows. Trades and
/// rentals are read whole: they carry no such position. With no `held`, or
/// with the counts moved, every row is read (`complete`). The marks' one
/// edge holds here too: an Estate name a refold writes at an older position
/// after a crash between the fold and its record is not read until the
/// estate repair's end raises `rebuilds`; the first read whose snapshot sees
/// that commit is whole.
///
/// Readiness is checked as in [`land_market`], and every read runs on
/// `conn`, the caller's snapshot, so the generation is the rows'.
pub async fn land_market_since(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    estate: &str,
    now: DateTime<Utc>,
    held: Option<&LandMarketGeneration>,
) -> Result<LandMarketDelta, LandMarketError> {
    check_ready(state, conn, chain_id, now).await?;
    let contracts = vec![land.to_ascii_lowercase(), estate.to_ascii_lowercase()];
    let row = sqlx::query(sqlx::AssertSqlSafe(generation_sql()))
        .bind(&contracts)
        .fetch_one(&mut *conn)
        .await?;
    let position = |block: &str, log: &str| -> Option<(i64, i32)> {
        Some((
            row.get::<Option<i64>, _>(block)?,
            row.get::<Option<i32>, _>(log)?,
        ))
    };
    let generation = LandMarketGeneration {
        // `check_ready` found the cursor published, so the row exists.
        rewrites: (
            row.get::<Option<i32>, _>("reorg_rewinds").unwrap_or(-1),
            row.get::<Option<i32>, _>("rebuilds").unwrap_or(-1),
        ),
        orders: position("order_block", "order_log"),
        data: position("data_block", "data_log"),
    };
    let Some(held) = held.filter(|h| h.rewrites == generation.rewrites) else {
        return Ok(LandMarketDelta {
            complete: true,
            rows: read(state, conn, chain_id, land, estate, now).await?,
            generation,
        });
    };
    // The rows past the held position up to the newest one. With no held
    // row, every row is past it; with no row now, there is none to read (a
    // row leaves only with a raised count, which reads whole above).
    let since = |held: Option<(i64, i32)>, newest: Option<(i64, i32)>| {
        newest.map(|(newest, _)| Since {
            held: held.unwrap_or((-1, -1)),
            newest,
        })
    };
    let orders = match since(held.orders, generation.orders) {
        Some(since) => read_orders(conn, &contracts, Some(since)).await?,
        None => Vec::new(),
    };
    let data = match since(held.data, generation.data) {
        Some(since) => read_data(conn, &contracts, Some(since)).await?,
        None => Vec::new(),
    };
    let rows = LandMarket {
        orders,
        data,
        trades: read_trades(state, conn, chain_id, &contracts, now).await?,
        rentals: read_rentals(conn, chain_id, &contracts, now).await?,
    };
    Ok(LandMarketDelta {
        complete: false,
        rows,
        generation,
    })
}

/// A LAND token's own data document (`shop.land_data`), as its metadata
/// documents name and describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParcelData {
    pub name: Option<String>,
    pub description: Option<String>,
}

/// The data document of LAND `token_id` (decimal) of registry `land`
/// (of chain `chain_id`, any case) at `now`, on `conn`: `None` when the
/// token has none. Read in one statement with the nft index's publication on
/// Ethereum, the one index that folds the documents; the trades sources the
/// grid also waits for do not gate it.
pub async fn parcel_data(
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    token_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<ParcelData>, LandMarketError> {
    let mainnet = ChainNet::Ethereum.chain_id();
    if chain_id != mainnet {
        return Err(LandMarketError::Unready(
            Source::NftIndex,
            format!(
                "the nft index walks Ethereum mainnet (chain {mainnet}) only, not chain {chain_id}"
            ),
        ));
    }
    let (published, has_data, name, description): (bool, bool, Option<String>, Option<String>) =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM shop.chain_cursor c \
                            WHERE c.indexer = $2 AND c.network = 'ethereum' AND {}), \
                    d.token_id IS NOT NULL, d.name, d.description \
             FROM (SELECT 1) one \
             LEFT JOIN shop.land_data d ON d.token_address = $3 AND d.token_id = $4::numeric",
            chain_walk::ready_sql("c", "$1")
        )))
        .bind(now.naive_utc())
        .bind(INDEXER_NFT)
        .bind(land.to_ascii_lowercase())
        .bind(token_id)
        .fetch_one(&mut *conn)
        .await?;
    if !published {
        return Err(LandMarketError::Unready(
            Source::NftIndex,
            "the nft index has not published a recent fold on Ethereum (LAND names and descriptions)".into(),
        ));
    }
    Ok(has_data.then_some(ParcelData { name, description }))
}

/// The stage-5 gate of [`land_market`], on `conn`.
async fn check_ready(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    now: DateTime<Utc>,
) -> Result<(), LandMarketError> {
    let mainnet = ChainNet::Ethereum.chain_id();
    if chain_id != mainnet {
        return Err(LandMarketError::Unready(
            Source::NftIndex,
            format!(
                "the nft index walks Ethereum mainnet (chain {mainnet}) only, and this node's LAND index is on chain {chain_id}"
            ),
        ));
    }
    let published: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 FROM shop.chain_cursor c \
         WHERE c.indexer = $2 AND c.network = 'ethereum' AND {})",
        chain_walk::ready_sql("c", "$1")
    )))
    .bind(now.naive_utc())
    .bind(INDEXER_NFT)
    .fetch_one(&mut *conn)
    .await?;
    if !published {
        return Err(LandMarketError::Unready(
            Source::NftIndex,
            "the nft index has not published a recent fold on Ethereum (LAND and Estate orders and names)"
                .into(),
        ));
    }
    match super::trades::readiness_on(state, conn, now).await {
        Ok(_) => {}
        Err(super::trades::NotReady::Refused(why)) => {
            return Err(LandMarketError::Unready(Source::TradesMirror, why));
        }
        Err(super::trades::NotReady::Database(e)) => return Err(e.into()),
    }
    let stale = super::trade_events::stale_networks_on(conn, &[ChainNet::Ethereum], now).await?;
    if !stale.is_empty() {
        return Err(LandMarketError::Unready(
            Source::TradeEventsIndex,
            super::trade_events::stale_message(&stale),
        ));
    }
    Ok(())
}

/// The rows of [`land_market`], on `conn`, once `check_ready` passed there.
async fn read(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    land: &str,
    estate: &str,
    now: DateTime<Utc>,
) -> Result<LandMarket, LandMarketError> {
    let contracts = vec![land.to_ascii_lowercase(), estate.to_ascii_lowercase()];
    Ok(LandMarket {
        orders: read_orders(conn, &contracts, None).await?,
        data: read_data(conn, &contracts, None).await?,
        trades: read_trades(state, conn, chain_id, &contracts, now).await?,
        rentals: read_rentals(conn, chain_id, &contracts, now).await?,
    })
}

/// A continued read's range of positions (`(updated_block,
/// updated_log)`): past `held`, up to block `newest`, the newest row's in
/// the read's snapshot.
#[derive(Debug, Clone, Copy)]
struct Since {
    held: (i64, i32),
    newest: i64,
}

/// The orders of `contracts` on `conn`: every one, or with `since` only
/// those written in that range, one range of `nft_order_position_idx` per
/// registry ([`orders_since_sql`]).
async fn read_orders(
    conn: &mut PgConnection,
    contracts: &[String],
    since: Option<Since>,
) -> Result<Vec<LandOrder>, LandMarketError> {
    let rows = match since {
        None => {
            sqlx::query(sqlx::AssertSqlSafe(orders_sql()))
                .bind(contracts)
                .fetch_all(&mut *conn)
                .await?
        }
        Some(Since {
            held: (block, log),
            newest,
        }) => {
            sqlx::query(sqlx::AssertSqlSafe(orders_since_sql()))
                .bind(contracts)
                .bind(block)
                .bind(log)
                .bind(newest)
                .fetch_all(&mut *conn)
                .await?
        }
    };
    Ok(rows
        .iter()
        .map(|r| LandOrder {
            contract_address: r.get("contract_address"),
            token_id: r.get("token_id"),
            open: r.get("open"),
            seller: r.get("seller"),
            price: r.get("price"),
            expires_at_ms: r.get("expires_at"),
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
        })
        .collect())
}

/// The names of `contracts` on `conn`, as [`read_orders`] reads orders.
async fn read_data(
    conn: &mut PgConnection,
    contracts: &[String],
    since: Option<Since>,
) -> Result<Vec<LandData>, LandMarketError> {
    let rows = match since {
        None => {
            sqlx::query(sqlx::AssertSqlSafe(data_sql()))
                .bind(contracts)
                .fetch_all(&mut *conn)
                .await?
        }
        Some(Since {
            held: (block, log),
            newest,
        }) => {
            sqlx::query(sqlx::AssertSqlSafe(data_since_sql()))
                .bind(contracts)
                .bind(block)
                .bind(log)
                .bind(newest)
                .fetch_all(&mut *conn)
                .await?
        }
    };
    Ok(rows
        .iter()
        .map(|r| LandData {
            contract_address: r.get("token_address"),
            token_id: r.get("token_id"),
            name: r.get("name"),
            updated_at: r.get::<Option<i64>, _>("block_time").filter(|t| *t > 0),
        })
        .collect())
}

/// The open trades of `contracts` (the LAND and Estate registries, in that
/// order) priced in the chain's MANA at `now`, with the node's trades floor
/// ([`read_trades_at`]); the path is counted.
async fn read_trades(
    state: &MarketplaceState,
    conn: &mut PgConnection,
    chain_id: i64,
    contracts: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<LandTrade>, LandMarketError> {
    let since = super::trades::mirrored_since(&state.settings, now.naive_utc());
    let (path, trades) = read_trades_at(conn, chain_id, contracts, now, since).await?;
    super::land_listing::count_map_read(path.as_deref());
    Ok(trades)
}

/// The open trades of `contracts` priced in the chain's MANA at `now` with
/// the trades floor `since`: from the offers when [`trades_path`] allows
/// (`None`), otherwise live; with the path read.
async fn read_trades_at(
    conn: &mut PgConnection,
    chain_id: i64,
    contracts: &[String],
    now: DateTime<Utc>,
    since: Option<NaiveDateTime>,
) -> Result<(Option<String>, Vec<LandTrade>), LandMarketError> {
    let naive_now = now.naive_utc();
    let path = trades_path(conn, chain_id, &contracts[0], &contracts[1], now).await?;
    let rows = match super::listings::mana_token(chain_id) {
        Some(_) if path.is_none() => {
            let land = super::land_listing::land_network();
            sqlx::query(sqlx::AssertSqlSafe(super::land_listing::map_offers_sql(
                land, "$1", "$2",
            )))
            .bind(naive_now)
            .bind(since)
            .fetch_all(&mut *conn)
            .await?
        }
        Some(mana) => {
            sqlx::query(sqlx::AssertSqlSafe(trades_sql()))
                .bind(naive_now)
                .bind(since)
                .bind(contracts)
                .bind(mana)
                .fetch_all(&mut *conn)
                .await?
        }
        // No MANA on this chain: no trade can be priced in it.
        None => Vec::new(),
    };
    Ok((path, rows.iter().map(land_trade).collect()))
}

fn land_trade(r: &sqlx::postgres::PgRow) -> LandTrade {
    LandTrade {
        id: r.get("id"),
        contract_address: r.get("contract_address_sent"),
        token_id: r.get("token_id"),
        signer: r.get("signer"),
        price: r.get("price"),
        created_at_ms: r.get("created_at_ms"),
    }
}

/// Test hooks on Ethereum mainnet's registries, on `conn`'s snapshot at
/// `now` with the trades floor `since`: the trades the map reads and the
/// path it read them on; today's live read alone; and the trades' marks.
#[cfg(test)]
pub(crate) mod for_tests {
    use super::*;

    fn contracts() -> Vec<String> {
        let land = crate::land_authz::LAND_MAINNET;
        vec![
            land.land_registry.to_string(),
            land.estate_registry.to_string(),
        ]
    }

    pub(crate) async fn trades(
        conn: &mut PgConnection,
        now: DateTime<Utc>,
        since: Option<NaiveDateTime>,
    ) -> (Option<String>, Vec<LandTrade>) {
        read_trades_at(conn, 1, &contracts(), now, since)
            .await
            .map_err(|e| format!("{e:?}"))
            .unwrap()
    }

    pub(crate) async fn live_trades(
        conn: &mut PgConnection,
        now: DateTime<Utc>,
        since: Option<NaiveDateTime>,
    ) -> Vec<LandTrade> {
        sqlx::query(sqlx::AssertSqlSafe(trades_sql()))
            .bind(now.naive_utc())
            .bind(since)
            .bind(contracts())
            .bind(super::super::listings::mana_token(1).unwrap())
            .fetch_all(&mut *conn)
            .await
            .unwrap()
            .iter()
            .map(land_trade)
            .collect()
    }

    /// The trades' part of the marks ([`trade_marks_sql`]) on the path
    /// [`trades_path`] decides.
    pub(crate) async fn trade_marks(
        conn: &mut PgConnection,
        now: DateTime<Utc>,
        since: Option<NaiveDateTime>,
    ) -> String {
        let [land, estate] = <[String; 2]>::try_from(contracts()).unwrap();
        let offers = trades_path(conn, 1, &land, &estate, now)
            .await
            .unwrap()
            .is_none();
        let (cte, expr) = trade_marks_sql(offers);
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "WITH {cte} SELECT coalesce({expr}, '-')"
        )))
        .bind(now.naive_utc())
        .bind((now.timestamp_millis() + 500).div_euclid(1000))
        .bind(contracts())
        .bind(since)
        .bind(super::super::listings::mana_token(1).unwrap())
        .fetch_one(&mut *conn)
        .await
        .unwrap()
    }

    /// The plans' text of the offers read and of the marks' probes on
    /// `conn` (`EXPLAIN`), at `now` with the floor `since`.
    pub(crate) async fn plans(
        conn: &mut PgConnection,
        now: DateTime<Utc>,
        since: Option<NaiveDateTime>,
    ) -> (String, String) {
        let land = crate::land_authz::LAND_MAINNET;
        let explain = |sql: String| format!("EXPLAIN (COSTS OFF) {sql}");
        let read: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(explain(
            super::super::land_listing::map_offers_sql(land, "$1", "$2"),
        )))
        .bind(now.naive_utc())
        .bind(since)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        let (cte, expr) = trade_marks_sql(true);
        let marks: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(explain(format!(
            "WITH {cte} SELECT {expr}"
        ))))
        .bind(now.naive_utc())
        .bind((now.timestamp_millis() + 500).div_euclid(1000))
        .bind(contracts())
        .bind(since)
        .bind(super::super::listings::mana_token(1).unwrap())
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        (read.join("\n"), marks.join("\n"))
    }
}

/// The open, unexpired rental listings of `contracts` at `now` signed for
/// chain `chain_id` and its Rentals contract.
async fn read_rentals(
    conn: &mut PgConnection,
    chain_id: i64,
    contracts: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<LandRental>, LandMarketError> {
    let Some(venue) =
        rentals_contract(crate::market::casts::to_u64(chain_id).map_err(sqlx::Error::from)?)
    else {
        // No Rentals contract on this chain: no listing can be signed for it.
        return Ok(Vec::new());
    };
    Ok(
        sqlx::query(sqlx::AssertSqlSafe(rentals_sql("$1", "$2", "$3", "$4")))
            .bind(contracts)
            .bind(now.naive_utc())
            .bind(crate::market::casts::to_i32(chain_id).map_err(sqlx::Error::from)?)
            .bind(venue)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| {
                let periods: Option<serde_json::Value> = r.get("periods");
                LandRental {
                    contract_address: r.get("contract_address"),
                    token_id: r.get("token_id"),
                    expiration_ms: r
                        .get::<NaiveDateTime, _>("expiration")
                        .and_utc()
                        .timestamp_millis(),
                    updated_at_ms: r
                        .get::<NaiveDateTime, _>("updated_at")
                        .and_utc()
                        .timestamp_millis(),
                    periods: periods
                        .as_ref()
                        .and_then(serde_json::Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|p| {
                            Some((
                                p.get(0)?.as_i64()?,
                                p.get(1)?.as_i64()?,
                                p.get(2)?.as_str()?.to_string(),
                            ))
                        })
                        .collect(),
                }
            })
            .collect(),
    )
}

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
    use crate::market::Settings;
    use crate::market::tests::support::OwnDb;

    const LAND: &str = "0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d";
    const ESTATE: &str = "0x959e104e1a4db6317fa58f8295f586e1a978c297";
    const SEPOLIA: i64 = crate::types::ChainId::SEPOLIA.0 as i64;

    fn addr(c: char) -> String {
        format!("0x{}", c.to_string().repeat(40))
    }

    /// A database error that arrives shared reads, in the map's log line
    /// (`{:#}`), as one that arrives bare; held by no one else it is the
    /// bare error again, down to its type.
    #[test]
    fn a_shared_database_error_fails_the_land_market_as_a_bare_one() {
        let text = |e: LandMarketError| match e {
            LandMarketError::Failed(e) => (format!("{e:#}"), e.chain().count()),
            LandMarketError::Unready(..) => panic!("a database error is a failure"),
        };
        let bare = text(sqlx::Error::PoolTimedOut.into());
        assert_eq!(
            bare.0,
            "pool timed out while waiting for an open connection"
        );
        let alone = LandMarketError::from(std::sync::Arc::new(sqlx::Error::PoolTimedOut));
        let LandMarketError::Failed(ref e) = alone else {
            panic!("a database error is a failure");
        };
        assert!(e.downcast_ref::<sqlx::Error>().is_some(), "{e:?}");
        assert_eq!(text(alone), bare);
        let shared = std::sync::Arc::new(sqlx::Error::PoolTimedOut);
        let _other_waiter = shared.clone();
        assert_eq!(text(LandMarketError::from(shared)), bare);
    }

    /// A REPEATABLE READ, READ ONLY snapshot, as the map build opens one.
    async fn snapshot(pool: &sqlx::PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx
    }

    /// One build's read: its own snapshot and clock (a cursor published
    /// after the clock would look published in the future).
    async fn market(
        state: &MarketplaceState,
        chain_id: i64,
    ) -> Result<LandMarket, LandMarketError> {
        let mut tx = snapshot(&state.pool).await;
        land_market(state, &mut tx, chain_id, LAND, ESTATE, Utc::now()).await
    }

    fn unready(r: Result<LandMarket, LandMarketError>) -> Source {
        match r {
            Err(LandMarketError::Unready(source, _)) => source,
            other => panic!("expected a source not ready, got {other:?}"),
        }
    }

    async fn publish_nft(pool: &sqlx::PgPool) {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ('nft', 'ethereum', 1, 100, 100, 100, timezone('UTC', now()), true, 1)",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn insert_orders(pool: &sqlx::PgPool) {
        sqlx::query(
            "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) VALUES \
             ('ethereum', $1, 7, '0x01', $3, 'open', $4, 1500000000000000000000, 4102444800000, 1700000100, 1700000100, 50, 0), \
             ('ethereum', $2, 5, '0x02', $3, 'cancelled', $5, 9000000000000000000, 4102444800000, 1700000000, 1700000200, 51, 0), \
             ('ethereum', $6, 5, '0x03', $3, 'open', $5, 1, 4102444800000, 1700000000, 1700000200, 52, 0), \
             ('matic', $2, 6, '0x04', $3, 'open', $5, 1, 4102444800000, 1700000000, 1700000200, 53, 0)",
        )
        .bind(ESTATE)
        .bind(LAND)
        .bind(addr('7'))
        .bind(addr('b'))
        .bind(addr('a'))
        .bind(addr('6'))
        .execute(pool)
        .await
        .unwrap();
    }

    /// An open public_nft_order selling `token` of `contract` for `mana`.
    async fn trade(
        pool: &sqlx::PgPool,
        tag: &str,
        contract: &str,
        token: &str,
        signer: &str,
        mana: u64,
        expires_in: &str,
    ) {
        let mana_token = super::super::listings::mana_token(1).unwrap();
        priced_trade(
            pool,
            tag,
            contract,
            token,
            signer,
            mana,
            expires_in,
            (1, mana_token),
        )
        .await;
    }

    /// [`trade`] received as `(asset type, token contract)`: (1, the chain's
    /// MANA) is a MANA price; another ERC-20, or type 2 (USD-pegged MANA),
    /// is not.
    #[allow(
        clippy::too_many_arguments,
        reason = "one argument per seeded trade field"
    )]
    async fn priced_trade(
        pool: &sqlx::PgPool,
        tag: &str,
        contract: &str,
        token: &str,
        signer: &str,
        mana: u64,
        expires_in: &str,
        (received, received_token): (i16, &str),
    ) {
        let id: uuid::Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.trades (network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract) \
             VALUES ('ETHEREUM', 1, $1, $2, '{{\"uses\": 1}}', $3, 'public_nft_order', \
                     timezone('UTC', now()) + interval '{expires_in}', timezone('UTC', now()) - interval '1 day', $4) RETURNING id"
        )))
        .bind(format!("sig-{tag}"))
        .bind(format!("hash-{tag}"))
        .bind(signer)
        .bind(super::super::trade_events::marketplaces(super::super::chain_walk::ChainNet::Ethereum)[0].0)
        .fetch_one(pool)
        .await
        .unwrap();
        let sent: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address) VALUES ($1, 'sent', 3, $2) RETURNING id",
        )
        .bind(id)
        .bind(contract)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) VALUES ($1, $2)")
            .bind(sent)
            .bind(token)
            .execute(pool)
            .await
            .unwrap();
        let received: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address, beneficiary) VALUES ($1, 'received', $4, $2, $3) RETURNING id",
        )
        .bind(id)
        .bind(received_token)
        .bind(signer)
        .bind(received)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO shop.trade_assets_erc20 (asset_id, amount) VALUES ($1, $2::numeric * 1000000000000000000)")
            .bind(received)
            .bind(mana as i64)
            .execute(pool)
            .await
            .unwrap();
        crate::test_db::open_trade_verdict(pool, &id.to_string()).await;
        if [LAND, ESTATE].contains(&contract) {
            crate::test_db::publish_land_owner(pool, contract, token, signer).await;
        }
    }

    /// An open rental listing of `token` of `contract`, signed for `chain_id`
    /// and the Rentals contract `venue`, expiring in `expires_in`.
    async fn rental(
        pool: &sqlx::PgPool,
        contract: &str,
        token: i64,
        chain_id: i32,
        venue: &str,
        expires_in: &str,
    ) {
        let nft_id = format!("{contract}-{token}");
        sqlx::query(
            "INSERT INTO signatures.rental_assets (contract_address, token_id, nft_id, network, chain_id, category, search_text, nft_created_at, nft_updated_at, fetched_at) \
             VALUES ($1, $2, $3, 'ethereum', $4, 'estate', '', timezone('UTC', now()), timezone('UTC', now()), timezone('UTC', now()))",
        )
        .bind(contract)
        .bind(token)
        .bind(&nft_id)
        .bind(chain_id)
        .execute(pool)
        .await
        .unwrap();
        let id: uuid::Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "INSERT INTO signatures.rentals (contract_address, token_id, network, chain_id, expiration, nonces, signature, rental_contract_address) \
             VALUES ($1, $2, 'ethereum', $3, timezone('UTC', now()) + interval '{expires_in}', ARRAY['0','0','0'], $4, $5) RETURNING id"
        )))
        .bind(contract)
        .bind(token)
        .bind(chain_id)
        .bind(format!("rental-{nft_id}"))
        .bind(venue)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO signatures.rental_listings (id, lessor) VALUES ($1, $2)")
            .bind(id)
            .bind(addr('b'))
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO signatures.rental_periods (rental_id, min_days, max_days, price_per_day) VALUES \
             ($1, 30, 30, 10), ($1, 1, 7, 500000000000000000000)",
        )
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    }

    fn state_over(pool: &sqlx::PgPool, settings: Settings) -> MarketplaceState {
        MarketplaceState::new(pool.clone(), crate::http::Outbound::for_tests(), settings)
    }

    fn local_trades() -> Settings {
        Settings {
            data_writes_enabled: true,
            ..Settings::for_tests()
        }
    }

    #[tokio::test]
    async fn parcel_data_waits_for_the_nft_index_only_then_reads_the_document() {
        let Some(db) = OwnDb::create("land_map_parcel").await else {
            return;
        };
        let read = |chain_id: i64, token: &'static str| {
            let pool = db.pool.clone();
            async move {
                let mut conn = pool.acquire().await.unwrap();
                parcel_data(&mut conn, chain_id, LAND, token, Utc::now()).await
            }
        };
        let is_unready = |r: Result<Option<ParcelData>, LandMarketError>| {
            matches!(r, Err(LandMarketError::Unready(Source::NftIndex, _)))
        };
        assert!(is_unready(read(1, "5").await), "unpublished");
        publish_nft(&db.pool).await;
        for (change, why) in [
            (
                "quarantined_at = timezone('UTC', now()), quarantine_reason = 'test'",
                "quarantined",
            ),
            (
                "folded_at = timezone('UTC', now()) - interval '1 hour'",
                "folded too long ago",
            ),
        ] {
            let restore = "quarantined_at = NULL, quarantine_reason = NULL, folded_at = timezone('UTC', now())";
            for set in [change, restore] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "UPDATE shop.chain_cursor SET {set} WHERE indexer = 'nft' AND network = 'ethereum'"
                )))
                .execute(&db.pool)
                .await
                .unwrap();
                if set == change {
                    assert!(is_unready(read(1, "5").await), "{why}");
                }
            }
        }
        assert!(is_unready(read(SEPOLIA, "5").await), "another chain");
        sqlx::query(
            "INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log) VALUES \
             ($1, 5, 'Corner', 'By the plaza', 60, 3), ($2, 6, 'Estate six', 'Not LAND', 61, 0)",
        )
        .bind(LAND)
        .bind(ESTATE)
        .execute(&db.pool)
        .await
        .unwrap();
        // Published, with no trades source: the trades do not gate names.
        assert_eq!(
            read(1, "5").await.unwrap(),
            Some(ParcelData {
                name: Some("Corner".into()),
                description: Some("By the plaza".into()),
            })
        );
        assert_eq!(read(1, "6").await.unwrap(), None, "another registry's row");
    }

    #[tokio::test]
    async fn land_market_waits_for_its_sources_then_reads_orders_trades_names_and_rentals() {
        let Some(db) = OwnDb::create("land_map").await else {
            return;
        };
        let state = state_over(&db.pool, local_trades());

        // The nft index has not published: no answer.
        assert_eq!(unready(market(&state, 1).await), Source::NftIndex);

        // Published on mainnet; a LAND index of another chain is refused
        // rather than read against it.
        publish_nft(&db.pool).await;
        assert_eq!(unready(market(&state, SEPOLIA).await), Source::NftIndex);

        // shop.trades has no source on a node that takes no trades.
        let closed = state_over(&db.pool, Settings::for_tests());
        assert_eq!(unready(market(&closed, 1).await), Source::TradesMirror);

        // Orders (any status, any registry token), names with their log's time.
        insert_orders(&db.pool).await;
        sqlx::query(
            "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, detail) \
             VALUES ('ethereum', 60, 3, 1700000900, 'land_data', $1, $1, 5, '0,\"Corner\",\"\"')",
        )
        .bind(LAND)
        .execute(&db.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log) VALUES \
             ($1, 5, 'Corner', NULL, 60, 3), ($2, 7, 'Seven', NULL, 61, 0)",
        )
        .bind(LAND)
        .bind(ESTATE)
        .execute(&db.pool)
        .await
        .unwrap();
        // Two open trades of the registries, one expired, one of another contract.
        trade(&db.pool, "estate", ESTATE, "7", &addr('b'), 1200, "1 day").await;
        trade(&db.pool, "land", LAND, "5", &addr('a'), 42, "1 day").await;
        trade(&db.pool, "expired", LAND, "5", &addr('a'), 41, "-1 hour").await;
        trade(&db.pool, "other", &addr('6'), "5", &addr('a'), 40, "1 day").await;
        // LAND trades priced in another ERC-20 and in USD-pegged MANA: not
        // MANA prices.
        let mana_token = super::super::listings::mana_token(1).unwrap();
        priced_trade(
            &db.pool,
            "other-token",
            LAND,
            "6",
            &addr('a'),
            38,
            "1 day",
            (1, &addr('8')),
        )
        .await;
        priced_trade(
            &db.pool,
            "usd",
            LAND,
            "6",
            &addr('a'),
            39,
            "1 day",
            (2, mana_token),
        )
        .await;
        // Rentals: the estate's open mainnet listing; an expired one; one of
        // the same LAND contract signed for Sepolia; one naming another
        // Rentals contract on mainnet.
        let mainnet_venue = rentals_contract(1).unwrap();
        rental(&db.pool, ESTATE, 7, 1, mainnet_venue, "1 day").await;
        rental(&db.pool, LAND, 6, 1, mainnet_venue, "-1 day").await;
        rental(
            &db.pool,
            LAND,
            5,
            SEPOLIA as i32,
            rentals_contract(SEPOLIA as u64).unwrap(),
            "1 day",
        )
        .await;
        rental(&db.pool, LAND, 8, 1, &addr('4'), "1 day").await;

        // The trades' chain verdicts are not current on Ethereum: no
        // answer, rather than sold or cancelled trades read as open. The
        // map reads Ethereum only, so Polygon's cursor is not asked for.
        assert_eq!(unready(market(&state, 1).await), Source::TradeEventsIndex);
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ('trade_events', 'ethereum', 1, 10, 10, 10, timezone('UTC', now()), true, 1)",
        )
        .execute(&db.pool)
        .await
        .unwrap();

        let m = market(&state, 1).await.unwrap();
        let mut orders = m.orders.clone();
        orders.sort_by(|a, b| a.token_id.cmp(&b.token_id));
        assert_eq!(
            orders.len(),
            2,
            "both registries' Ethereum rows, whatever their status"
        );
        assert_eq!(
            (
                orders[0].contract_address.as_str(),
                orders[0].token_id.as_str(),
                orders[0].open,
                orders[0].updated_at
            ),
            (LAND, "5", false, 1_700_000_200)
        );
        assert_eq!(
            (
                orders[1].token_id.as_str(),
                orders[1].open,
                orders[1].seller.as_str(),
                orders[1].price.as_str()
            ),
            ("7", true, addr('b').as_str(), "1500000000000000000000")
        );
        assert_eq!(orders[1].expires_at_ms, 4_102_444_800_000);
        let mut data = m.data.clone();
        data.sort_by(|a, b| a.token_id.cmp(&b.token_id));
        assert_eq!(
            data,
            vec![
                LandData {
                    contract_address: LAND.into(),
                    token_id: "5".into(),
                    name: Some("Corner".into()),
                    updated_at: Some(1_700_000_900),
                },
                LandData {
                    contract_address: ESTATE.into(),
                    token_id: "7".into(),
                    name: Some("Seven".into()),
                    updated_at: None,
                },
            ]
        );
        let mut trades: Vec<(String, String, String, String)> = m
            .trades
            .iter()
            .map(|t| {
                (
                    t.contract_address.clone(),
                    t.token_id.clone(),
                    t.signer.clone(),
                    t.price.clone(),
                )
            })
            .collect();
        trades.sort();
        assert_eq!(
            trades,
            vec![
                (
                    ESTATE.into(),
                    "7".into(),
                    addr('b'),
                    "1200000000000000000000".into()
                ),
                (
                    LAND.into(),
                    "5".into(),
                    addr('a'),
                    "42000000000000000000".into()
                ),
            ],
            "the open MANA trades of the two registries only"
        );
        assert!(m.trades.iter().all(|t| t.created_at_ms > 0));
        assert_eq!(
            m.rentals
                .iter()
                .map(|r| (r.contract_address.as_str(), r.token_id.as_str()))
                .collect::<Vec<_>>(),
            [(ESTATE, "7")],
            "the expired, Sepolia and other-contract listings are left out"
        );
        let rental = &m.rentals[0];
        assert_eq!(
            rental.periods,
            vec![
                (1, 7, "500000000000000000000".to_string()),
                (30, 30, "10".to_string())
            ],
            "by min_days"
        );
        assert!(rental.expiration_ms > Utc::now().timestamp_millis());

        sqlx::query(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
             VALUES (101, 0, 1700000900, $1, 'transfer', 7, $2)",
        )
        .bind(ESTATE)
        .bind(addr('c'))
        .execute(&db.pool)
        .await
        .unwrap();
        let held = market(&state, 1).await.unwrap().trades;
        assert_eq!(
            held.iter().map(|t| t.token_id.as_str()).collect::<Vec<_>>(),
            ["5"]
        );
        sqlx::query("DELETE FROM land_authz.authz_event WHERE block_number = 101")
            .execute(&db.pool)
            .await
            .unwrap();

        // A sold trade closes as soon as the trade-events index folds it.
        let estate_trade: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM shop.trades WHERE signature = 'sig-estate'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        sqlx::query(
            "INSERT INTO shop.trade_chain_state (trade_id, network, executions, status, folded_block) VALUES ($1, 'ethereum', 1, 'sold', 10)
             ON CONFLICT (trade_id) DO UPDATE SET status='sold', executions=1, folded_block=10",
        )
        .bind(estate_trade)
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            market(&state, 1)
                .await
                .unwrap()
                .trades
                .iter()
                .map(|t| t.token_id.clone())
                .collect::<Vec<_>>(),
            ["5"],
            "the sold estate trade is closed"
        );
        let before_transfer = marks_at(&state, Utc::now()).await;
        sqlx::query(
            "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
             VALUES (101, 0, 1700000900, $1, 'transfer', 5, $2)",
        )
        .bind(LAND)
        .bind(addr('c'))
        .execute(&db.pool)
        .await
        .unwrap();
        assert!(
            market(&state, 1).await.unwrap().trades.is_empty(),
            "a transfer ahead of the fold hides the stale LAND owner's listing"
        );
        assert_ne!(before_transfer, marks_at(&state, Utc::now()).await);
        // A stale publish is not trusted: no answer, never the sold trade
        // read as open again.
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = folded_at - interval '31 minutes' WHERE indexer = 'trade_events'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(unready(market(&state, 1).await), Source::TradeEventsIndex);
        db.drop().await;
    }

    async fn marks_at(state: &MarketplaceState, now: DateTime<Utc>) -> LandMarketMarks {
        let mut tx = snapshot(&state.pool).await;
        land_market_marks(state, &mut tx, 1, LAND, ESTATE, now)
            .await
            .unwrap()
    }

    /// The marks move with every row [`land_market`] reads for the two
    /// registries (an expiry at `now` included) and with readiness, and stay
    /// put for another contract.
    #[tokio::test]
    async fn the_marks_move_with_every_input_and_not_for_another_contract() {
        let Some(db) = OwnDb::create("land_map_marks").await else {
            return;
        };
        let state = state_over(&db.pool, local_trades());
        let now = Utc::now();
        let unpublished = marks_at(&state, now).await;
        assert!(!unpublished.ready, "the nft index has not published");
        let mut tx = snapshot(&db.pool).await;
        let sepolia = land_market_marks(&state, &mut tx, SEPOLIA, LAND, ESTATE, now)
            .await
            .unwrap();
        assert!(!sepolia.ready, "only mainnet is read");
        drop(tx);

        publish_nft(&db.pool).await;
        let nft_only = marks_at(&state, Utc::now()).await;
        assert!(
            !nft_only.ready,
            "the trade-events verdicts are not published yet, so the build would not run"
        );
        assert_ne!(nft_only.marks, unpublished.marks, "publication moves them");
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ('trade_events', 'ethereum', 1, 10, 10, 10, timezone('UTC', now()), true, 1)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let mut last = marks_at(&state, Utc::now()).await;
        assert!(last.ready, "every source the build needs is published");
        assert_ne!(last.marks, nft_only.marks, "and so does the verdicts'");
        // Each step must move the marks.
        fn step(last: &mut LandMarketMarks, what: &str, next: LandMarketMarks) {
            assert_ne!(next.marks, last.marks, "{what} moves the marks");
            *last = next;
        }

        insert_orders(&db.pool).await;
        step(&mut last, "an order", marks_at(&state, Utc::now()).await);
        // An order of another contract.
        sqlx::query(
            "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('ethereum', $1, 9, '0x09', $1, 'open', $1, 1, 4102444800000, 1, 1, 999, 0)",
        )
        .bind(addr('3'))
        .execute(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            marks_at(&state, Utc::now()).await.marks,
            last.marks,
            "another contract's order does not"
        );
        sqlx::query(
            "INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log) VALUES ($1, 5, 'Corner', NULL, 60, 3)",
        )
        .bind(LAND)
        .execute(&db.pool)
        .await
        .unwrap();
        step(&mut last, "a name", marks_at(&state, Utc::now()).await);
        trade(&db.pool, "land", LAND, "5", &addr('a'), 42, "1 hour").await;
        step(&mut last, "a trade", marks_at(&state, Utc::now()).await);
        trade(&db.pool, "other", &addr('3'), "5", &addr('a'), 42, "1 day").await;
        assert_eq!(
            marks_at(&state, Utc::now()).await.marks,
            last.marks,
            "another contract's trade does not"
        );
        sqlx::query(
            "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) VALUES ('hash-land', 'signer', $1, 'sig')",
        )
        .bind(addr('a'))
        .execute(&db.pool)
        .await
        .unwrap();
        step(
            &mut last,
            "a cancellation",
            marks_at(&state, Utc::now()).await,
        );
        trade(&db.pool, "estate", ESTATE, "7", &addr('b'), 1200, "1 day").await;
        step(
            &mut last,
            "another trade",
            marks_at(&state, Utc::now()).await,
        );
        let estate_trade: uuid::Uuid =
            sqlx::query_scalar("SELECT id FROM shop.trades WHERE signature = 'sig-estate'")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        sqlx::query(
            "INSERT INTO shop.trade_chain_state (trade_id, network, executions, status, folded_block) VALUES ($1, 'ethereum', 1, 'sold', 10)
             ON CONFLICT (trade_id) DO UPDATE SET status='sold', executions=1, folded_block=10",
        )
        .bind(estate_trade)
        .execute(&db.pool)
        .await
        .unwrap();
        step(
            &mut last,
            "a folded sale verdict",
            marks_at(&state, Utc::now()).await,
        );
        rental(
            &db.pool,
            ESTATE,
            7,
            1,
            rentals_contract(1).unwrap(),
            "2 hours",
        )
        .await;
        step(
            &mut last,
            "a rental listing",
            marks_at(&state, Utc::now()).await,
        );

        // What a count, a newest time and a sum of times would miss.
        let same_created_at = |tag: &'static str, like: &'static str| {
            let pool = db.pool.clone();
            async move {
                sqlx::query(
                    "UPDATE shop.trades SET created_at = (SELECT created_at FROM shop.trades WHERE signature = $2) \
                     WHERE signature = $1",
                )
                .bind(format!("sig-{tag}"))
                .bind(format!("sig-{like}"))
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        trade(&db.pool, "swap-a", LAND, "5", &addr('a'), 50, "1 day").await;
        step(&mut last, "a trade", marks_at(&state, Utc::now()).await);
        trade(&db.pool, "swap-b", LAND, "5", &addr('a'), 60, "1 day").await;
        same_created_at("swap-b", "swap-a").await;
        sqlx::query(
            "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) VALUES ('hash-swap-a', 'signer', $1, 'sig')",
        )
        .bind(addr('a'))
        .execute(&db.pool)
        .await
        .unwrap();
        step(
            &mut last,
            "a trade replaced by another created at the same time",
            marks_at(&state, Utc::now()).await,
        );
        trade(&db.pool, "verdict-a", ESTATE, "7", &addr('b'), 70, "1 day").await;
        trade(&db.pool, "verdict-b", ESTATE, "7", &addr('b'), 80, "1 day").await;
        same_created_at("verdict-b", "verdict-a").await;
        let trade_id = |tag: &'static str| {
            let pool = db.pool.clone();
            async move {
                sqlx::query_scalar::<_, uuid::Uuid>(
                    "SELECT id FROM shop.trades WHERE signature = $1",
                )
                .bind(format!("sig-{tag}"))
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let (verdict_a, verdict_b) = (trade_id("verdict-a").await, trade_id("verdict-b").await);
        let sold = "INSERT INTO shop.trade_chain_state (trade_id, network, executions, status, folded_block) VALUES ($1, 'ethereum', 1, 'sold', 10)
             ON CONFLICT (trade_id) DO UPDATE SET status='sold', executions=1, folded_block=10";
        sqlx::query(sold)
            .bind(verdict_a)
            .execute(&db.pool)
            .await
            .unwrap();
        step(
            &mut last,
            "two trades, one sold on chain",
            marks_at(&state, Utc::now()).await,
        );
        crate::test_db::open_trade_verdict(&db.pool, &verdict_a.to_string()).await;
        sqlx::query(sold)
            .bind(verdict_b)
            .execute(&db.pool)
            .await
            .unwrap();
        step(
            &mut last,
            "the verdict moved to the other trade",
            marks_at(&state, Utc::now()).await,
        );
        sqlx::query("UPDATE signatures.rental_periods SET price_per_day = price_per_day + 1 WHERE min_days = 30")
            .execute(&db.pool)
            .await
            .unwrap();
        step(
            &mut last,
            "a rental period repriced in place",
            marks_at(&state, Utc::now()).await,
        );
        // The nft index rewrites rows in place only in a reorg rewind or a
        // rebuild, each counted in the cursor by its own statement.
        sqlx::query(
            "UPDATE shop.chain_cursor SET reorg_rewinds = reorg_rewinds + 1 WHERE indexer = 'nft'",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        step(
            &mut last,
            "a reorg rewind of the nft index",
            marks_at(&state, Utc::now()).await,
        );
        sqlx::query("UPDATE shop.chain_cursor SET rebuilds = rebuilds + 1 WHERE indexer = 'nft'")
            .execute(&db.pool)
            .await
            .unwrap();
        step(
            &mut last,
            "a rebuild of the nft index",
            marks_at(&state, Utc::now()).await,
        );

        // Expiries, read at a later clock (the cursors published then, so
        // both reads are ready): the order (2100) outlives it, the rental
        // (2 hours) does not.
        let at_now = marks_at(&state, Utc::now()).await;
        let later = Utc::now() + chrono::Duration::hours(3);
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = $1::timestamp WHERE indexer IN ('nft', 'trade_events')")
            .bind(later.naive_utc())
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.trades SET expires_at = expires_at + interval '1 day' WHERE signature = 'sig-land'")
            .execute(&db.pool)
            .await
            .unwrap();
        let at_later = marks_at(&state, later).await;
        assert!(at_now.ready && at_later.ready);
        assert_ne!(
            at_later.marks, at_now.marks,
            "an expiry at the clock moves them"
        );

        // An order expires on the build's rounded second: live until half a
        // second before its expiry second, as `build::compose` reads it.
        let expiry_s = later.timestamp() + 3600;
        sqlx::query(
            "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('ethereum', $1, 77, '0x77', $1, 'open', $1, 1, $2, 1, 1, 998, 0)",
        )
        .bind(LAND)
        .bind(expiry_s * 1000)
        .execute(&db.pool)
        .await
        .unwrap();
        let at_ms = |ms: i64| marks_at(&state, DateTime::from_timestamp_millis(ms).unwrap());
        let (before, half, at_expiry) = (
            at_ms(expiry_s * 1000 - 501).await,
            at_ms(expiry_s * 1000 - 500).await,
            at_ms(expiry_s * 1000).await,
        );
        assert_ne!(
            before.marks, half.marks,
            "the half second before its expiry drops it"
        );
        assert_eq!(
            half.marks, at_expiry.marks,
            "and nothing moves at the raw expiry"
        );
        // An expiry on a half second rounds up: still live in the second it
        // falls in, dropped from the next one on, never earlier.
        let half_s = later.timestamp() + 7200;
        sqlx::query(
            "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
             VALUES ('ethereum', $1, 78, '0x78', $1, 'open', $1, 1, $2, 1, 1, 998, 1)",
        )
        .bind(ESTATE)
        .bind(half_s * 1000 + 500)
        .execute(&db.pool)
        .await
        .unwrap();
        let folded_at = |at: DateTime<Utc>| {
            let pool = db.pool.clone();
            async move {
                sqlx::query("UPDATE shop.chain_cursor SET folded_at = $1::timestamp WHERE indexer IN ('nft', 'trade_events')")
                    .bind(at.naive_utc())
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        };
        folded_at(DateTime::from_timestamp(half_s, 0).unwrap()).await;
        let (earlier, within, after) = (
            at_ms((half_s - 1) * 1000).await,
            at_ms(half_s * 1000).await,
            at_ms((half_s + 1) * 1000).await,
        );
        folded_at(later).await;
        assert!(earlier.ready && within.ready && after.ready);
        assert_eq!(
            earlier.marks, within.marks,
            "live through the second its expiry falls in"
        );
        assert_ne!(within.marks, after.marks, "and dropped in the next");

        // The map's build job reads them in snapshots of its own and in the
        // build's, and compares the two: equal rows at an equal clock read
        // the same on any connection.
        let mut pooled = db.pool.acquire().await.unwrap();
        let outside = land_market_marks(&state, &mut pooled, 1, LAND, ESTATE, later)
            .await
            .unwrap();
        drop(pooled);
        assert_eq!(outside, marks_at(&state, later).await);

        // Readiness withdrawn.
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) WHERE indexer IN ('nft', 'trade_events')")
            .execute(&db.pool)
            .await
            .unwrap();
        let published = marks_at(&state, Utc::now()).await;
        assert!(published.ready);
        // Stale trade-events verdicts withdraw it too, as they withdraw the
        // build (`check_ready`).
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = folded_at - interval '31 minutes' WHERE indexer = 'trade_events'")
            .execute(&db.pool)
            .await
            .unwrap();
        let stale = marks_at(&state, Utc::now()).await;
        assert!(!stale.ready, "stale verdicts are not ready");
        assert_ne!(stale.marks, published.marks);
        sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) WHERE indexer = 'trade_events'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert!(marks_at(&state, Utc::now()).await.ready);
        sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'nft'")
            .execute(&db.pool)
            .await
            .unwrap();
        let withdrawn = marks_at(&state, Utc::now()).await;
        assert!(!withdrawn.ready);
        assert_ne!(withdrawn.marks, published.marks);
        db.drop().await;
    }

    /// A rewind committed after the snapshot passed readiness (the cursor's
    /// publication withdrawn, the orders deleted) is invisible to that
    /// snapshot's reads, which return the coherent earlier state; the next
    /// snapshot sees the withdrawal and answers not ready.
    #[tokio::test]
    async fn a_withdrawal_committed_after_readiness_does_not_reach_the_snapshot_reads() {
        let Some(db) = OwnDb::create("land_map_window").await else {
            return;
        };
        let state = state_over(&db.pool, local_trades());
        publish_nft(&db.pool).await;
        crate::market::trade_events::tests::publish_cursors(&db.pool).await;
        insert_orders(&db.pool).await;

        let mut tx = snapshot(&db.pool).await;
        check_ready(&state, &mut tx, 1, Utc::now()).await.unwrap();
        sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'nft'")
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM shop.nft_order")
            .execute(&db.pool)
            .await
            .unwrap();
        let held = read(&state, &mut tx, 1, LAND, ESTATE, Utc::now())
            .await
            .unwrap();
        assert_eq!(
            held.orders.len(),
            2,
            "the snapshot keeps the rows readiness saw"
        );
        drop(tx);

        assert_eq!(unready(market(&state, 1).await), Source::NftIndex);
        db.drop().await;
    }

    /// `held` with the orders and names of `changes` written over it by
    /// token, and its trades and rentals: what the map does with a read
    /// that is not complete.
    fn patched(held: &LandMarket, changes: LandMarket) -> LandMarket {
        let key = |c: &str, t: &str| (c.to_string(), t.to_string());
        let mut orders: std::collections::BTreeMap<_, _> = held
            .orders
            .iter()
            .map(|o| (key(&o.contract_address, &o.token_id), o.clone()))
            .collect();
        orders.extend(
            changes
                .orders
                .into_iter()
                .map(|o| (key(&o.contract_address, &o.token_id), o)),
        );
        let mut data: std::collections::BTreeMap<_, _> = held
            .data
            .iter()
            .map(|d| (key(&d.contract_address, &d.token_id), d.clone()))
            .collect();
        data.extend(
            changes
                .data
                .into_iter()
                .map(|d| (key(&d.contract_address, &d.token_id), d)),
        );
        LandMarket {
            orders: orders.into_values().collect(),
            trades: changes.trades,
            rentals: changes.rentals,
            data: data.into_values().collect(),
        }
    }

    type SortedMarket = (
        Vec<LandOrder>,
        Vec<LandData>,
        Vec<LandTrade>,
        Vec<LandRental>,
    );

    fn sorted(m: &LandMarket) -> SortedMarket {
        let mut orders = m.orders.clone();
        orders.sort_by(|a, b| {
            (&a.contract_address, &a.token_id).cmp(&(&b.contract_address, &b.token_id))
        });
        let mut data = m.data.clone();
        data.sort_by(|a, b| {
            (&a.contract_address, &a.token_id).cmp(&(&b.contract_address, &b.token_id))
        });
        let mut trades = m.trades.clone();
        trades.sort_by(|a, b| a.id.cmp(&b.id));
        let mut rentals = m.rentals.clone();
        rentals.sort_by(|a, b| {
            (&a.contract_address, &a.token_id).cmp(&(&b.contract_address, &b.token_id))
        });
        (orders, data, trades, rentals)
    }

    /// A read continued from the last read's generation
    /// ([`land_market_since`]), written over the held rows, gives what a
    /// whole read gives: random order and name writes at newer positions,
    /// of the two registries and of another contract, orders expiring with
    /// no event, and a rewind and a rebuild, after which the read is whole.
    #[tokio::test]
    async fn a_continued_map_market_read_is_a_whole_read() {
        let Some(db) = OwnDb::create("land_map_since").await else {
            return;
        };
        let state = state_over(&db.pool, local_trades());
        publish_nft(&db.pool).await;
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ('trade_events', 'ethereum', 1, 10, 10, 10, timezone('UTC', now()), true, 1)",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            i64::try_from(seed % n).unwrap()
        };
        let other = addr('3');
        let contracts = [LAND, ESTATE, other.as_str()];
        let mut block = 1_000_i64;
        let mut clock = Utc::now();
        let mut held: Option<(LandMarket, LandMarketGeneration)> = None;
        let (mut continued, mut whole) = (0, 0);
        for step in 0..80 {
            let rewrite = step % 30 == 29;
            if step == 29 {
                // A rewind: the rows past a block go, the count raised in
                // the same transaction.
                let mut tx = db.pool.begin().await.unwrap();
                for sql in [
                    "DELETE FROM shop.nft_order WHERE network = 'ethereum' AND updated_block > $1",
                    "DELETE FROM shop.land_data WHERE updated_block > $1",
                ] {
                    sqlx::query(sql)
                        .bind(block - 12)
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                }
                sqlx::query("UPDATE shop.chain_cursor SET reorg_rewinds = reorg_rewinds + 1 WHERE indexer = 'nft'")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                block -= 12;
            } else if step == 59 {
                // A rebuild: the projection folded again, rows rewritten at
                // older positions, the count raised.
                let mut tx = db.pool.begin().await.unwrap();
                sqlx::query("UPDATE shop.nft_order SET status = 'cancelled', updated_block = updated_block - 500 WHERE token_id % 2 = 0")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query("UPDATE shop.land_data SET name = name || ' (rebuilt)', updated_block = updated_block - 500")
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                sqlx::query(
                    "UPDATE shop.chain_cursor SET rebuilds = rebuilds + 1 WHERE indexer = 'nft'",
                )
                .execute(&mut *tx)
                .await
                .unwrap();
                tx.commit().await.unwrap();
            } else {
                for _ in 0..1 + below(3) {
                    block += 1 + below(2);
                    let log = i32::try_from(below(4)).unwrap();
                    let contract = contracts[usize::try_from(below(3)).unwrap()];
                    let token = 1 + below(6);
                    if below(2) == 0 {
                        // An order event folded: open, sold or cancelled,
                        // expiring around the clock.
                        let status = ["open", "open", "sold", "cancelled"]
                            [usize::try_from(below(4)).unwrap()];
                        let expires =
                            clock.timestamp_millis() + (below(7) - 3) * 60_000 + below(1000);
                        sqlx::query(
                            "INSERT INTO shop.nft_order (network, contract_address, token_id, order_id, marketplace_address, status, seller, price, expires_at, created_at, updated_at, updated_block, updated_log) \
                             VALUES ('ethereum', $1, $2, 'o' || $5, $1, $3, $1, $5 * 1000, $4, $5, $5, $5, $6) \
                             ON CONFLICT (network, contract_address, token_id) DO UPDATE SET order_id = EXCLUDED.order_id, status = EXCLUDED.status, \
                               price = EXCLUDED.price, expires_at = EXCLUDED.expires_at, created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at, \
                               updated_block = EXCLUDED.updated_block, updated_log = EXCLUDED.updated_log",
                        )
                        .bind(contract)
                        .bind(token)
                        .bind(status)
                        .bind(expires)
                        .bind(block)
                        .bind(log)
                        .execute(&db.pool)
                        .await
                        .unwrap();
                    } else {
                        // A name document folded, with the log that wrote it.
                        sqlx::query(
                            "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id) \
                             VALUES ('ethereum', $1, $2, 1700000000 + $1, 'land_data', $3, $3, $4) ON CONFLICT DO NOTHING",
                        )
                        .bind(block)
                        .bind(log)
                        .bind(contract)
                        .bind(token)
                        .execute(&db.pool)
                        .await
                        .unwrap();
                        sqlx::query(
                            "INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log) \
                             VALUES ($1, $2, 'name ' || $3, NULL, $3, $4) \
                             ON CONFLICT (token_address, token_id) DO UPDATE SET name = EXCLUDED.name, updated_block = EXCLUDED.updated_block, updated_log = EXCLUDED.updated_log",
                        )
                        .bind(contract)
                        .bind(token)
                        .bind(block)
                        .bind(log)
                        .execute(&db.pool)
                        .await
                        .unwrap();
                    }
                }
            }
            // The clock moves on, past some expiries, with no event.
            clock += chrono::Duration::minutes(1);
            sqlx::query("UPDATE shop.chain_cursor SET folded_at = $1::timestamp WHERE indexer IN ('nft', 'trade_events')")
                .bind(clock.naive_utc())
                .execute(&db.pool)
                .await
                .unwrap();
            let mut tx = snapshot(&db.pool).await;
            let whole_rows = land_market(&state, &mut tx, 1, LAND, ESTATE, clock)
                .await
                .unwrap();
            let read = land_market_since(
                &state,
                &mut tx,
                1,
                LAND,
                ESTATE,
                clock,
                held.as_ref().map(|(_, generation)| generation),
            )
            .await
            .unwrap();
            drop(tx);
            assert_eq!(
                read.complete,
                held.is_none() || rewrite,
                "step {step}: whole only without a held read or after a rewrite"
            );
            let next = match (&held, read.complete) {
                (Some((rows, _)), false) => {
                    continued += 1;
                    patched(rows, read.rows)
                }
                _ => {
                    whole += 1;
                    read.rows
                }
            };
            assert_eq!(
                sorted(&next),
                sorted(&whole_rows),
                "step {step}: the continued rows are the whole read's"
            );
            held = Some((next, read.generation));
        }
        assert_eq!((continued, whole), (77, 3));
        let (rows, _) = held.unwrap();
        assert!(
            rows.orders.len() > 4 && rows.data.len() > 4,
            "the history reached both tables"
        );
    }

    /// A name's time is the one stored with its position only while that
    /// position is the row's own and the time is positive; every other row
    /// reads the log, as each row did before the time was stored. The logs
    /// carry times the stored ones differ from, so each row shows which it
    /// read. Both the whole read and the continued read.
    #[tokio::test]
    async fn a_name_reads_its_stored_time_only_at_its_own_position() {
        let Some(db) = OwnDb::create("land_map").await else {
            return;
        };
        for (block, time) in [(60_i64, 600_i64), (61, 610), (62, 620), (63, 630), (65, 0)] {
            sqlx::query(
                "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, detail) \
                 VALUES ('ethereum', $1, 0, $2, 'land_data', $3, $3, $1, '')",
            )
            .bind(block)
            .bind(time)
            .bind(LAND)
            .execute(&db.pool)
            .await
            .unwrap();
        }
        // token: position, stored time, block the stored time is for.
        sqlx::query(
            "INSERT INTO shop.land_data (token_address, token_id, name, updated_block, updated_log, updated_time, updated_time_block) VALUES \
             ($1, 1, 'own', 60, 0, 1, 60), \
             ($1, 2, 'moved', 61, 0, 1, 59), \
             ($1, 3, 'zero', 62, 0, 0, 62), \
             ($1, 4, 'unfilled', 63, 0, NULL, NULL), \
             ($1, 5, 'no log', 64, 0, NULL, NULL), \
             ($1, 6, 'zero log', 65, 0, NULL, NULL)",
        )
        .bind(LAND)
        .execute(&db.pool)
        .await
        .unwrap();
        let expected: Vec<(String, Option<i64>)> = vec![
            ("1".into(), Some(1)),
            ("2".into(), Some(610)),
            ("3".into(), Some(620)),
            ("4".into(), Some(630)),
            ("5".into(), None),
            ("6".into(), None),
        ];
        let contracts = vec![LAND.to_owned(), ESTATE.to_owned()];
        let mut conn = db.pool.acquire().await.unwrap();
        for since in [
            None,
            Some(Since {
                held: (59, 0),
                newest: 65,
            }),
        ] {
            let continued = since.is_some();
            let mut times: Vec<(String, Option<i64>)> = read_data(&mut conn, &contracts, since)
                .await
                .unwrap()
                .into_iter()
                .map(|d| (d.token_id, d.updated_at))
                .collect();
            times.sort();
            assert_eq!(times, expected, "continued read: {continued}");
        }
    }
}
