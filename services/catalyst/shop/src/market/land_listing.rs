//! The LAND on-sale offers (`shop.land_listing`): what the LAND page's
//! on-sale reads and the LAND price histograms read instead of verifying
//! every open listing per request.
//!
//! - **The decision.** [`refresh`] stores every offer today's on-sale
//!   predicate could admit for an owned LAND or Estate token: the owner's
//!   open legacy order, and each candidate leg of an open NFT trade the owner
//!   signed. The trades are decided by the open-trade builder in decision
//!   mode (`catalog::unified_trades_decision_cte`): expiry at a cutoff, and
//!   neither the clock, the trades floor, the LAND fold's freshness nor the
//!   trade-events publication, which the reader applies.
//! - **What owes a refresh.** The schema's triggers journal verdict, legacy
//!   order and cancellation writes (`shop.land_listing_dirty`); the
//!   listing-legs drain copies every identity it consumes into the same
//!   journal, unfiltered, in its own transaction (`trade_listing::drain`).
//!   The refresh is its own fleet-wide job ([`spawn`]), so the legs drain of
//!   either network never waits on it.
//!   Whether an entry changes the offers is decided only where the offers
//!   cannot change under the decision: by the refresh, which holds its lock
//!   from consuming the journal to publishing, and by each reader on its own
//!   snapshot ([`relevant_entry_sql`]).
//! - **The gate.** A reader serves the offers only while nothing they
//!   depend on moved past what they were built from ([`gate`]); otherwise it
//!   reads as before, page, total and histogram alike.
//! - **The read.** The clock and publication clauses apply to the stored
//!   offers, then each token's winner is taken as the live read takes it
//!   ([`qualified_ctes_sql`]).
//! - **The explorer map** (`land_map`) reads every served offer the map
//!   prices, `map_mana` (a MANA price, the map's own rule, published with
//!   the row so a change to it is a new generation), behind the same gate
//!   ([`gate_fallback`], [`map_offers_sql`]), and marks them with the
//!   generation and the next clock, floor and publication transitions
//!   ([`map_marks_sql`]).

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::chain_walk::{MAX_CLOCK_SKEW, READY_WINDOW};
use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA, LandNetwork};

/// The version of the decision the offers are built by: a reader of
/// another version reads live, and the refresh rebuilds offers another
/// version built. Version 2 publishes `map_mana`; version 3 each offer's
/// geography; version 4 each offer's mint time (`minted_at`).
pub const VERSION: i32 = 4;

/// How far before the refresh's clock an offer must have expired to be left
/// out (`cutoff`). A reader whose clock precedes the cutoff reads live, so
/// the margin only absorbs clock skew between the hosts.
const CUTOFF_MARGIN_MS: i64 = 10 * 60 * 1000;

/// The most journal entries of each journal a reader resolves; past it, it
/// reads live.
pub(super) const GATE_BUDGET: i64 = 256;

/// The LAND network the offers are built for: the served Ethereum chain's,
/// as the trades' LAND check reads it.
pub(super) fn land_network() -> LandNetwork {
    let (eth, _) = super::catalog::served_chains();
    if eth == 11_155_111 {
        LAND_SEPOLIA
    } else {
        LAND_MAINNET
    }
}

/// Rule R on the trade id `t` (an SQL expression): the trade fed a stored
/// offer, or it sells a LAND or Estate token now. A trade that is neither
/// has no offer stored and none live on the same snapshot, so a change to
/// it changes no offer.
fn relevant_trade_sql(t: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM shop.land_listing l WHERE l.kind = 'v3' AND l.trade_id = {t}) \
          OR EXISTS (SELECT 1 FROM shop.trade_assets a WHERE a.trade_id = {t} AND a.direction = 'sent' \
                     AND a.contract_address IN {registries}))",
        registries = super::catalog::land_registries_sql(),
    )
}

/// Rule R on the leg id `a`: a stored offer was fed by it, or its trade now
/// (its current parent) or before (the legs projected earlier) is relevant.
fn relevant_asset_sql(a: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 FROM shop.land_listing l WHERE l.kind = 'v3' \
                  AND (l.sent_asset_id = {a} OR l.received_asset_id = {a})) \
          OR EXISTS (SELECT 1 FROM shop.trade_assets x WHERE x.id = {a} AND {current}) \
          OR EXISTS (SELECT 1 FROM shop.trade_listing_legs g WHERE g.network_key = 'ethereum' \
                     AND (g.sent_asset_id = {a} OR g.received_asset_id = {a}) AND {earlier}))",
        current = relevant_trade_sql("x.trade_id"),
        earlier = relevant_trade_sql("g.trade_id"),
    )
}

/// Whether the journal entry `d` (of either journal: `kind`, `trade_id`,
/// `asset_id`) may change the offers: an `order` or `rebuild` always, a
/// trade or leg by rule R, a `shop.nft` key never (the LAND branch reads no
/// `shop.nft` row).
fn relevant_entry_sql(d: &str) -> String {
    format!(
        "({d}.kind IN ('order', 'rebuild') OR ({d}.kind = 'trade' AND {trade}) OR ({d}.kind = 'asset' AND {asset}))",
        trade = relevant_trade_sql(&format!("{d}.trade_id")),
        asset = relevant_asset_sql(&format!("{d}.asset_id")),
    )
}

/// The clauses [`gate_sql`] names, in its order.
const GATE_CLAUSES: [&str; 8] = [
    "state",
    "land_cursor",
    "land_events",
    "trade_events",
    "legs_state",
    "land_journal",
    "legs_journal",
    "clock",
];

/// [`gate`]'s statement: `$1` the LAND network, `$2` and `$3` its
/// registries, `$4` the served Ethereum chain, `$5` the request's clock.
/// The first clause that fails names the fallback; NULL when every one
/// holds:
/// - `state`: the offers were built by this version for these registries
///   and chain;
/// - `land_cursor`: the LAND cursor's `rewrites` is the build's and its
///   published `folded_block` is at or past the build's (`land_stamp`);
/// - `land_events`: no LAND event lies past `land_stamp`, so the rights,
///   memberships and transfers the build read are current;
/// - `trade_events`: the Ethereum trade-event log is caught up on its
///   cursor, so no trade's events past the fold need reading;
/// - `legs_state`: the listing legs' drain is this version's, which copies
///   what it consumes into the journal;
/// - `land_journal` and `legs_journal`: no visible entry of either journal
///   may change the offers, each resolved within [`GATE_BUDGET`] entries;
/// - `clock`: the request's clock is at or after the cutoff.
fn gate_sql() -> String {
    format!(
        "SELECT CASE \
           WHEN s.network IS NULL OR s.version <> {VERSION} OR s.land_registry <> $2 OR s.estate_registry <> $3 \
                OR s.served_chain_id <> $4 THEN 'state' \
           WHEN c.network IS NULL OR c.rewrites <> s.land_rewrites OR c.folded_block IS NULL \
                OR c.folded_block < s.land_stamp THEN 'land_cursor' \
           WHEN COALESCE((SELECT max(e.block_number) FROM land_authz.authz_event e), -1) > s.land_stamp THEN 'land_events' \
           WHEN EXISTS (SELECT 1 FROM shop.chain_cursor t WHERE t.indexer = 'trade_events' AND t.network = 'ethereum' \
                        AND NOT {caught_up}) THEN 'trade_events' \
           WHEN NOT EXISTS (SELECT 1 FROM shop.trade_listing_state l WHERE l.network = 'ethereum' \
                            AND l.predicate_version = {legs_version} AND l.served_chain_id = $4) THEN 'legs_state' \
           WHEN {land_owes} THEN 'land_journal' \
           WHEN {legs_owes} THEN 'legs_journal' \
           WHEN $5::timestamp < s.cutoff THEN 'clock' \
         END AS fallback \
         FROM (SELECT 1) one \
         LEFT JOIN shop.land_listing_state s ON s.network = 'ethereum' \
         LEFT JOIN land_authz.index_cursor c ON c.network = $1 AND c.land_registry = $2 AND c.estate_registry = $3",
        caught_up = super::trade_events::caught_up_sql("t"),
        legs_version = super::trade_listing::PREDICATE_VERSION,
        land_owes = journal_owes_sql("shop.land_listing_dirty d"),
        legs_owes = journal_owes_sql("shop.trade_listing_dirty d WHERE d.network = 'ethereum'"),
    )
}

/// Whether the visible entries of `from` (binding `d`) may change the
/// offers, in one scan of at most [`GATE_BUDGET`] + 1 entries: more than the
/// budget owes without resolving them, otherwise any relevant one
/// ([`relevant_entry_sql`]) does.
fn journal_owes_sql(from: &str) -> String {
    format!(
        "(SELECT count(*) > {GATE_BUDGET} OR COALESCE(bool_or(x.relevant), false) \
          FROM (SELECT {relevant} AS relevant FROM {from} LIMIT {over}) x)",
        relevant = relevant_entry_sql("d"),
        over = GATE_BUDGET + 1,
    )
}

/// [`staging_sql`] for the served chain's LAND network, for the tests' plans.
#[cfg(test)]
pub(crate) fn staging_sql_for_tests() -> String {
    staging_sql(land_network())
}

/// [`gate_sql`], for the tests' plans.
#[cfg(test)]
pub(crate) fn gate_sql_for_tests() -> String {
    gate_sql()
}

const READS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_land_listing_reads_total",
    "LAND on-sale reads by path: the offers, or the gate clause that sent them live.",
    Some(dcl_metrics::Unit::Count),
    &["path"],
);

const REFRESHES: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_land_listing_refreshes_total",
    "Refreshes of the LAND on-sale offers that built (by reason), cleared or stood down.",
    Some(dcl_metrics::Unit::Count),
    &["reason"],
);

const REFRESH_FAILURES: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_land_listing_refresh_failures_total",
    "Refresh passes of the LAND on-sale offers that failed and rolled back.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

const COPIED: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_land_listing_copied_total",
    "Identities the listing-legs drain copied into the LAND offers' journal, by kind.",
    Some(dcl_metrics::Unit::Count),
    &["kind"],
);

const MAP_READS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_land_listing_map_reads_total",
    "Explorer map passes' LAND trade reads by path: the offers, or what sent them live.",
    Some(dcl_metrics::Unit::Count),
    &["path"],
);

/// The offers' metric families, declared in the index process's registry
/// (the refresh) and the server's (the reads).
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    READS.descriptor,
    REFRESHES.descriptor,
    REFRESH_FAILURES.descriptor,
    COPIED.descriptor,
    MAP_READS.descriptor,
];

/// `None` when a read on `conn`'s snapshot at `now` may serve the offers of
/// `land`'s registries; otherwise the gate clause that sends it live
/// ([`gate_sql`]). Not counted: [`gate`] counts the LAND page's reads, and
/// the map counts its passes ([`count_map_read`]).
pub(super) async fn gate_fallback(
    conn: &mut PgConnection,
    land: LandNetwork,
    now: NaiveDateTime,
) -> Result<Option<String>, sqlx::Error> {
    let (eth, _) = super::catalog::served_chains();
    sqlx::query_scalar(sqlx::AssertSqlSafe(gate_sql()))
        .bind(land.network)
        .bind(land.land_registry)
        .bind(land.estate_registry)
        .bind(eth)
        .bind(now)
        .fetch_one(conn)
        .await
}

/// [`gate_fallback`], counted as a LAND page read.
pub(super) async fn gate(
    conn: &mut PgConnection,
    land: LandNetwork,
    now: NaiveDateTime,
) -> Result<Option<String>, sqlx::Error> {
    let fallback = gate_fallback(conn, land, now).await?;
    READS.handle([path_label(fallback.as_deref())]).increment(1);
    Ok(fallback)
}

/// The metric label of a read's path: `offers`, or the gate clause.
fn path_label(fallback: Option<&str>) -> &'static str {
    match fallback {
        None => "offers",
        Some(reason) => GATE_CLAUSES
            .iter()
            .copied()
            .find(|clause| *clause == reason)
            .unwrap_or("unknown"),
    }
}

/// Counts one map pass's trade read: on the offers (`None`), live for a gate
/// clause, or live because the map's chain or registries are not the
/// offers' (`network`).
pub(super) fn count_map_read(fallback: Option<&str>) {
    let path = match fallback {
        Some("network") => "network",
        other => path_label(other),
    };
    MAP_READS.handle([path]).increment(1);
}

/// The CTE items naming what a read at `now_p` may publish:
/// `land_listing_trade_cursor`, the Ethereum trade-events cursor ready at
/// `now_p`, and `land_listing_fresh`, a row while the LAND fold of `land`'s
/// registries is fresh at `now_p`.
pub(super) fn publication_ctes_sql(land: LandNetwork, now_p: &str) -> String {
    format!(
        "land_listing_trade_cursor AS MATERIALIZED ( \
           SELECT c.chain_id, c.folded_block FROM shop.chain_cursor c \
           WHERE c.indexer = 'trade_events' AND c.network = 'ethereum' AND {ready}), \
         land_listing_fresh AS MATERIALIZED ( \
           SELECT 1 AS fresh FROM land_authz.index_cursor c \
           WHERE c.network = '{network}' AND c.land_registry = '{land_registry}' AND c.estate_registry = '{estate_registry}' \
             AND c.full_replay_started AND c.folded_block IS NOT NULL \
             AND c.folded_at BETWEEN {now_p} - interval '{window} seconds' AND {now_p} + interval '{skew} seconds')",
        ready = super::trade_events::verdicts_ready_sql("c", now_p),
        network = land.network,
        land_registry = land.land_registry,
        estate_registry = land.estate_registry,
        window = READY_WINDOW.num_seconds(),
        skew = MAX_CLOCK_SKEW.num_seconds(),
    )
}

/// The clauses that serve a stored v3 offer `l` at `now_p` with trades floor
/// `since_p`, after [`publication_ctes_sql`]: not expired, effective, past
/// the floor, its verdict published by the trade-events cursor of its
/// chain, and the LAND fold fresh.
pub(super) fn served_v3_sql(now_p: &str, since_p: &str) -> String {
    format!(
        "l.expires_at > {now_p} AND l.effective_since <= {now_p} AND {counted} \
             AND EXISTS (SELECT 1 FROM land_listing_trade_cursor c \
                         WHERE c.chain_id = l.chain_id AND l.verdict_block BETWEEN 0 AND c.folded_block) \
             AND EXISTS (SELECT 1 FROM land_listing_fresh)",
        counted = super::trades::counted_sql("l.", since_p),
    )
}

/// The explorer map's trades on the offers, at `now_p` with trades floor
/// `since_p`: every served v3 offer priced in MANA (`map_mana`), in the
/// columns of the map's live read (`land_map::trades_sql`), which on a
/// snapshot the gate passes are its rows. Examines the eligible offers
/// only, by `land_listing_map_expires_idx` (or, generic, the verdict
/// index).
pub(super) fn map_offers_sql(land: LandNetwork, now_p: &str, since_p: &str) -> String {
    format!(
        "WITH {publication} \
         SELECT l.trade_id::text AS id, l.token_address::text AS contract_address_sent, \
                l.token_id::text AS token_id, l.owner::text AS signer, l.amount::text AS price, \
                (EXTRACT(EPOCH FROM l.created_at) * 1000)::bigint AS created_at_ms \
         FROM shop.land_listing l WHERE l.kind = 'v3' AND l.map_mana AND {served}",
        publication = publication_ctes_sql(land, now_p),
        served = served_v3_sql(now_p, since_p),
    )
}

/// What [`map_offers_sql`] returns depends on, as text: one scalar
/// subquery, after [`publication_ctes_sql`]'s CTE items (`L.`, then
/// dot-separated):
/// - the state's `generation` and `base_generation`: a publication that
///   changes any row takes a new generation from a sequence that never goes
///   back, one that changes none keeps it, and only the refresh writes the
///   rows;
/// - of the eligible offers, the earliest `expires_at` and `effective_since`
///   after `now_p`, the earliest `mirrored_at` at or after the floor
///   `since_p` (`all` without a floor), and the earliest `verdict_block`
///   past the ready trade-events cursor's `folded_block`: the clock, the
///   floor and the cursor change which offers are served only by crossing
///   one of them, which moves it;
/// - whether the LAND fold is fresh.
///
/// Each minimum is one seek of its partial index
/// (`land_listing_map_*_idx`). With no state row it is NULL.
pub(super) fn map_marks_sql(now_p: &str, since_p: &str) -> String {
    format!(
        "(SELECT concat_ws('.', 'L', s.generation, s.base_generation, \
            coalesce((SELECT min(l.expires_at) FROM shop.land_listing l \
                      WHERE l.kind = 'v3' AND l.map_mana AND l.expires_at > {now_p})::text, '-'), \
            coalesce((SELECT min(l.effective_since) FROM shop.land_listing l \
                      WHERE l.kind = 'v3' AND l.map_mana AND l.effective_since > {now_p})::text, '-'), \
            CASE WHEN {since_p}::timestamp IS NULL THEN 'all' \
                 ELSE coalesce((SELECT min(l.mirrored_at) FROM shop.land_listing l \
                                WHERE l.kind = 'v3' AND l.map_mana AND l.mirrored_from IS NOT NULL \
                                  AND l.mirrored_at >= {since_p}::timestamp)::text, '-') END, \
            coalesce((SELECT min(l.verdict_block) FROM shop.land_listing l \
                      WHERE l.kind = 'v3' AND l.map_mana \
                        AND l.verdict_block > (SELECT max(c.folded_block) FROM land_listing_trade_cursor c))::text, '-'), \
            EXISTS (SELECT 1 FROM land_listing_fresh)) \
          FROM shop.land_listing_state s WHERE s.network = 'ethereum')"
    )
}

/// The CTE items of a gated read at the bound clock `now_p` (a timestamp),
/// `now_ms_p` (its milliseconds) and trades floor `since_p`, ending with
/// `land_listing_qualified`: one row per token with a live offer, its
/// category, estate size and geography (`distance_to_plaza` as the live
/// read's `int`), its mint time as `created_at` (the live read's `newest`
/// key), and the order columns the live read's `listed` carries for it:
/// - the legacy offer, if it has not expired;
/// - the v3 winner among the offers that have not expired, are effective,
///   pass the trades floor, whose verdict the trade-events cursor publishes
///   on their chain (ready at `now_p`), while the LAND fold is fresh: by
///   `orders::latest_trade_order_sql`, as the live per-token lookup;
/// - `order_price` and `order_created_at`, the legacy offer's first.
pub(super) fn qualified_ctes_sql(
    land: LandNetwork,
    now_p: &str,
    now_ms_p: &str,
    since_p: &str,
) -> String {
    let latest = super::orders::latest_trade_order_sql(
        "l.created_at",
        "l.trade_id::text",
        "l.amount",
        "l.beneficiary",
    );
    format!(
        "{publication}, \
         land_listing_v3 AS MATERIALIZED ( \
           SELECT DISTINCT ON (l.token_address, l.token_id) l.token_address, l.token_id, l.category, l.estate_size, \
                  l.distance_to_plaza, l.adjacent_to_road, l.minted_at, l.amount, l.created_at \
           FROM shop.land_listing l \
           WHERE l.kind = 'v3' AND {served} \
           ORDER BY l.token_address, l.token_id, {latest}), \
         land_listing_legacy AS MATERIALIZED ( \
           SELECT l.token_address, l.token_id, l.category, l.estate_size, l.distance_to_plaza, l.adjacent_to_road, \
                  l.minted_at, l.order_id, l.marketplace_address, l.legacy_price, l.legacy_expires_at, l.legacy_created_at, \
                  l.legacy_updated_at \
           FROM shop.land_listing l WHERE l.kind = 'legacy' AND l.legacy_expires_at > {now_ms_p}), \
         land_listing_qualified AS MATERIALIZED ( \
           SELECT 'ethereum'::text AS network, k.token_address AS contract_address, k.token_id, k.category, k.estate_size, \
                  k.distance_to_plaza::int AS distance_to_plaza, k.adjacent_to_road, k.minted_at AS created_at, \
                  lo.order_id, lo.marketplace_address AS order_marketplace, lo.legacy_price, lo.legacy_expires_at, \
                  lo.legacy_created_at, lo.legacy_updated_at, v.amount AS v3_price, v.created_at AS v3_created_at, \
                  COALESCE(lo.legacy_price, v.amount) AS order_price, \
                  COALESCE(lo.legacy_created_at * 1000, (EXTRACT(EPOCH FROM v.created_at) * 1000)::bigint) AS order_created_at \
           FROM (SELECT token_address, token_id, category, estate_size, distance_to_plaza, adjacent_to_road, minted_at \
                 FROM land_listing_legacy \
                 UNION SELECT token_address, token_id, category, estate_size, distance_to_plaza, adjacent_to_road, minted_at \
                 FROM land_listing_v3) k \
           LEFT JOIN land_listing_legacy lo ON lo.token_address = k.token_address AND lo.token_id = k.token_id \
           LEFT JOIN land_listing_v3 v ON v.token_address = k.token_address AND v.token_id = k.token_id)",
        publication = publication_ctes_sql(land, now_p),
        served = served_v3_sql(now_p, since_p),
    )
}

/// The staging statement of a refresh for `land`: one temporary table,
/// from one statement snapshot, holding the build's stamps (`m_*`, the LAND
/// cursor's `rewrites` and published `folded_block`) on every row, and the
/// candidate offers (`present`), each with its token's geography and mint
/// time, computed once per token as the live read computes them
/// (`nft_reads::land_source`).
/// With no candidate it holds one row whose
/// `present` is NULL; with no published LAND cursor of these registries,
/// none. `carried_generation` is the generation of the published row a
/// candidate equals in every column, if any (keys are unique, so at most
/// one). `$1` is the cutoff (a timestamp), `$2` its milliseconds, `$3` the
/// registries (`text[]`), `$4` the served Ethereum chain's MANA token (the
/// explorer map's price rule, `map_mana`: a received ERC-20 of that token).
fn staging_sql(land: LandNetwork) -> String {
    let LandNetwork {
        network,
        land_registry,
        estate_registry,
        ..
    } = land;
    let shape = format!(
        "CASE WHEN tr.token_address = '{land_registry}' THEN 'parcel' ELSE 'estate' END AS category, \
         CASE WHEN tr.token_address = '{estate_registry}' \
              THEN (SELECT count(*)::int FROM land_authz.estate_land m WHERE m.estate_token_id = tr.token_id) END AS estate_size, \
         tr.owner"
    );
    format!(
        "CREATE TEMP TABLE land_listing_next ON COMMIT DROP AS \
         WITH {trades}, \
         land_listing_meta AS MATERIALIZED ( \
           SELECT c.rewrites AS m_land_rewrites, c.folded_block AS m_land_stamp FROM land_authz.index_cursor c \
           WHERE c.network = '{network}' AND c.land_registry = '{land_registry}' AND c.estate_registry = '{estate_registry}' \
             AND c.folded_block IS NOT NULL), \
         land_listing_cand AS ( \
           SELECT true AS present, 'legacy'::text AS kind, tr.token_address, tr.token_id, {shape}, \
                  o.order_id, o.marketplace_address, o.price AS legacy_price, o.expires_at AS legacy_expires_at, \
                  o.created_at AS legacy_created_at, o.updated_at AS legacy_updated_at, \
                  NULL::uuid AS trade_id, NULL::uuid AS sent_asset_id, NULL::uuid AS received_asset_id, \
                  NULL::bigint AS chain_id, NULL::timestamp(3) AS created_at, NULL::timestamp(3) AS expires_at, \
                  NULL::timestamp(3) AS effective_since, NULL::text AS mirrored_from, NULL::timestamp AS mirrored_at, \
                  NULL::numeric AS amount, NULL::varchar(42) AS beneficiary, NULL::bigint AS verdict_block, \
                  NULL::boolean AS map_mana \
           FROM shop.nft_order o \
           JOIN land_authz.token_right tr ON tr.token_address = o.contract_address AND tr.token_id = o.token_id \
           WHERE o.network = 'ethereum' AND o.contract_address IN ('{land_registry}', '{estate_registry}') \
             AND o.status = 'open' AND o.expires_at > $2 AND tr.owner IS NOT NULL AND o.seller = tr.owner \
           UNION ALL \
           SELECT true, 'v3', tr.token_address, tr.token_id, {shape}, \
                  NULL, NULL, NULL, NULL, NULL, NULL, \
                  u.id, u.sent_asset_id, u.received_asset_id, u.chain_id, u.created_at, u.expires_at, \
                  u.effective_since, u.mirrored_from, u.mirrored_at, u.amount_received, u.beneficiary, u.verdict_block, \
                  coalesce(u.received_asset_type = 1 AND lower(u.received_contract) = $4, false) \
           FROM unified_trades u \
           JOIN land_authz.token_right tr ON tr.token_address = u.contract_address_sent \
                AND tr.token_id = CASE WHEN u.token_id ~ '^[0-9]{{1,78}}$' THEN u.token_id::numeric END \
           WHERE u.type = 'public_nft_order' AND lower(u.network) = 'ethereum' \
             AND u.contract_address_sent IN ('{land_registry}', '{estate_registry}') \
             AND tr.token_id::text = u.token_id AND tr.owner IS NOT NULL AND u.signer = tr.owner), \
         land_listing_geo AS MATERIALIZED ( \
           SELECT t.token_address, t.token_id, \
                  CASE WHEN t.token_address = '{land_registry}' THEN COALESCE(lp.distance_to_plaza, -1) \
                       ELSE COALESCE((SELECT min(p.distance_to_plaza) FROM land_authz.estate_land m \
                                      JOIN land_authz.token_right pt ON pt.token_address = '{land_registry}' AND pt.token_id = m.land_token_id \
                                      JOIN shop.land_proximity p ON p.x = pt.x AND p.y = pt.y \
                                      WHERE m.estate_token_id = t.token_id AND p.distance_to_plaza >= 0), -1) END::smallint AS distance_to_plaza, \
                  CASE WHEN t.token_address = '{land_registry}' THEN COALESCE(lp.adjacent_to_road, false) \
                       ELSE EXISTS (SELECT 1 FROM land_authz.estate_land m \
                                    JOIN land_authz.token_right pt ON pt.token_address = '{land_registry}' AND pt.token_id = m.land_token_id \
                                    JOIN shop.land_proximity p ON p.x = pt.x AND p.y = pt.y \
                                    WHERE m.estate_token_id = t.token_id AND p.adjacent_to_road) END AS adjacent_to_road, \
                  COALESCE((SELECT e.block_time FROM land_authz.authz_event e \
                            WHERE e.token_address = t.token_address AND e.token_id = t.token_id AND e.kind = 'transfer' \
                            ORDER BY e.block_number, e.log_index LIMIT 1), 0) AS minted_at \
           FROM (SELECT DISTINCT token_address, token_id FROM land_listing_cand) t \
           LEFT JOIN land_authz.token_right tr ON t.token_address = '{land_registry}' \
                AND tr.token_address = t.token_address AND tr.token_id = t.token_id \
           LEFT JOIN shop.land_proximity lp ON lp.x = tr.x AND lp.y = tr.y), \
         land_listing_offer AS ( \
           SELECT c.*, g.distance_to_plaza, g.adjacent_to_road, g.minted_at \
           FROM land_listing_cand c JOIN land_listing_geo g USING (token_address, token_id)) \
         SELECT m.*, c.*, o.generation AS carried_generation \
         FROM land_listing_meta m LEFT JOIN land_listing_offer c ON true \
         LEFT JOIN shop.land_listing o ON o.kind = c.kind AND o.token_address = c.token_address \
              AND o.token_id = c.token_id AND {same}",
        trades = super::catalog::unified_trades_decision_cte("$1", "$3"),
        same = same_offer_sql("o", "c"),
    )
}

/// `a` and `b` hold the same offer in every column ([`OFFER_COLUMNS`]).
fn same_offer_sql(a: &str, b: &str) -> String {
    let side = |p: &str| {
        OFFER_COLUMNS
            .split(',')
            .map(|c| format!("{p}.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!("ROW({}) IS NOT DISTINCT FROM ROW({})", side(a), side(b))
}

/// The columns of an offer, in `shop.land_listing`'s and the staging
/// table's spelling.
const OFFER_COLUMNS: &str = "kind, token_address, token_id, category, estate_size, owner, order_id, \
    marketplace_address, legacy_price, legacy_expires_at, legacy_created_at, legacy_updated_at, trade_id, \
    sent_asset_id, received_asset_id, chain_id, created_at, expires_at, effective_since, mirrored_from, \
    mirrored_at, amount, beneficiary, verdict_block, map_mana, distance_to_plaza, adjacent_to_road, minted_at";

/// What a refresh did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// Nothing owed: the consumed entries (if any) change no offer.
    Idle,
    /// The offers were published (`offers` of them), for `reason`.
    Built { reason: &'static str, offers: u64 },
    /// No published LAND cursor of these registries: offers and state
    /// removed, so readers read live.
    Cleared,
    /// A newer version's worker owns the offers: nothing consumed or
    /// written.
    StoodDown,
}

/// Refreshes the offers ([`refresh_at`]) with the cutoff
/// [`CUTOFF_MARGIN_MS`] before this host's clock.
pub async fn refresh(pool: &PgPool) -> anyhow::Result<Refreshed> {
    let now = chrono::Utc::now().timestamp_millis() - CUTOFF_MARGIN_MS;
    let cutoff = chrono::DateTime::from_timestamp_millis(now)
        .unwrap_or_default()
        .naive_utc();
    refresh_at(pool, cutoff, AfterStaging::Publish).await
}

/// How often the refresh job runs: as often as the legs drain whose copies
/// it consumes. A pass with nothing owed reads a few rows, and records
/// itself at most every `trade_listing::HEARTBEAT_EVERY`.
const REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// The longest wait between failed refresh passes: the job runner waits
/// [`REFRESH_EVERY`] after the first failure and doubles it while passes
/// keep failing, up to this (1, 2, 4, 8, then every 10 s). Readers read live
/// meanwhile; the legs drain keeps its own cadence.
const REFRESH_BACKOFF: std::time::Duration = std::time::Duration::from_secs(10);

/// Spawns the refresh as the fleet-wide job `land-listing-refresh`, every
/// [`REFRESH_EVERY`], apart from the legs drain (`trade_listing::spawn`): a
/// held refresh lock or a slow staging delays only the offers. The drain's
/// copy stays in its own transaction, so nothing it consumed is lost while
/// the refresh waits.
pub fn spawn(jobs: &crate::jobs::Jobs, pool: PgPool) -> tokio_util::sync::CancellationToken {
    jobs.spawn_periodic_leased(
        "land-listing-refresh",
        crate::jobs::PeriodicCfg::every(REFRESH_EVERY).with_error_backoff(REFRESH_BACKOFF),
        move |_| {
            let pool = pool.clone();
            async move { refresh_pass(&pool).await }
        },
    )
}

/// One pass of the job: [`refresh`], its failure counted and returned, so
/// the job runner reports it and waits its backoff.
async fn refresh_pass(pool: &PgPool) -> anyhow::Result<()> {
    match refresh(pool).await {
        Ok(_) => Ok(()),
        Err(e) => {
            REFRESH_FAILURES.handle([]).increment(1);
            Err(e.context("land listing: the refresh failed"))
        }
    }
}

/// What a refresh does between staging and publishing.
pub(crate) enum AfterStaging {
    /// Publishes.
    Publish,
    /// Stops with an error, rolling everything back (tests).
    #[cfg(test)]
    Fail,
    /// Signals `staged`, waits for `resume`, then publishes (tests: a
    /// refresh held between its decision and its publication).
    #[cfg(test)]
    Wait {
        staged: std::sync::Arc<tokio::sync::Notify>,
        resume: std::sync::Arc<tokio::sync::Notify>,
    },
}

/// One refresh, in its own READ COMMITTED transaction, under
/// `shop.land_listing:ethereum`'s lock from consuming the journal to
/// publishing (two refreshes never interleave, so an older staging never
/// lands over a newer one):
///
/// 1. consumes `shop.land_listing_dirty` with one `DELETE … RETURNING`;
/// 2. decides, in later statements (a snapshot no older than the batch's):
///    a consumed entry that may change the offers ([`relevant_entry_sql`]),
///    a state of another version, registries, chain or LAND history, or a
///    LAND event past the build that the cursor now publishes. A LAND event
///    past the publication waits for it: readers read live meanwhile;
/// 3. stages the candidates and the stamps in one statement
///    ([`staging_sql`]), then publishes from it in ordered statements: the
///    rows no candidate equals are deleted and their tokens noted in
///    `shop.land_listing_removed`, the candidates no row equals are inserted,
///    both at a new generation (none when no row changes), and the state
///    takes the generation, cutoff and stamps.
///
/// An entry committed after step 1 stays for readers and the next refresh.
/// A failure rolls everything back, the consumed entries included.
pub(crate) async fn refresh_at(
    pool: &PgPool,
    cutoff: NaiveDateTime,
    after_staging: AfterStaging,
) -> anyhow::Result<Refreshed> {
    let land = land_network();
    let (eth, _) = super::catalog::served_chains();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', '5s', true), set_config('statement_timeout', '300s', true)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('shop.land_listing:ethereum', 0))")
        .execute(&mut *tx)
        .await?;
    let batch = sqlx::query(
        "WITH gone AS (DELETE FROM shop.land_listing_dirty RETURNING kind, trade_id, asset_id) \
         SELECT count(*) AS entries, COALESCE(bool_or(kind IN ('order', 'rebuild')), false) AS whole, \
                COALESCE(array_agg(DISTINCT trade_id) FILTER (WHERE trade_id IS NOT NULL), '{}') AS trades, \
                COALESCE(array_agg(DISTINCT asset_id) FILTER (WHERE asset_id IS NOT NULL), '{}') AS assets \
         FROM gone",
    )
    .fetch_one(&mut *tx)
    .await?;
    // Under the lock, after consuming: a newer version's worker owns the
    // offers while its legs drain or its refresh ran within
    // [`trade_listing::NEWER_STALE_AFTER`]. Rolling back leaves what this pass
    // consumed, and the state that worker wrote, to it. Checked after the
    // DELETE, so a takeover whose entries it took is visible here.
    let superseded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.trade_listing_state WHERE network = 'ethereum' \
                        AND predicate_version > $1 \
                        AND drained_at > timezone('UTC', clock_timestamp()) - make_interval(secs => $3)) \
             OR EXISTS (SELECT 1 FROM shop.land_listing_state WHERE network = 'ethereum' AND version > $2 \
                        AND refreshed_at > timezone('UTC', clock_timestamp()) - make_interval(secs => $3))",
    )
    .bind(super::trade_listing::PREDICATE_VERSION)
    .bind(VERSION)
    .bind(super::trade_listing::NEWER_STALE_AFTER.as_secs_f64())
    .fetch_one(&mut *tx)
    .await?;
    if superseded {
        tx.rollback().await?;
        REFRESHES.handle(["stood_down"]).increment(1);
        return Ok(Refreshed::StoodDown);
    }
    let whole: bool = batch.try_get("whole")?;
    let trades: Vec<Uuid> = batch.try_get("trades")?;
    let assets: Vec<Uuid> = batch.try_get("assets")?;
    let journal = whole
        || ((!trades.is_empty() || !assets.is_empty())
            && sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM unnest($1::uuid[]) AS d(id) WHERE {trade}) \
                     OR EXISTS (SELECT 1 FROM unnest($2::uuid[]) AS d(id) WHERE {asset})",
                trade = relevant_trade_sql("d.id"),
                asset = relevant_asset_sql("d.id"),
            )))
            .bind(&trades)
            .bind(&assets)
            .fetch_one(&mut *tx)
            .await?);
    let state = sqlx::query(
        "SELECT s.version, s.land_registry, s.estate_registry, s.served_chain_id, s.land_rewrites, s.land_stamp, \
                c.rewrites, c.folded_block, \
                COALESCE((SELECT max(e.block_number) FROM land_authz.authz_event e), -1) AS newest \
         FROM (SELECT 1) one \
         LEFT JOIN shop.land_listing_state s ON s.network = 'ethereum' \
         LEFT JOIN land_authz.index_cursor c ON c.network = $1 AND c.land_registry = $2 AND c.estate_registry = $3",
    )
    .bind(land.network)
    .bind(land.land_registry)
    .bind(land.estate_registry)
    .fetch_one(&mut *tx)
    .await?;
    let version: Option<i32> = state.try_get("version")?;
    let built_for = (
        state.try_get::<Option<String>, _>("land_registry")?,
        state.try_get::<Option<String>, _>("estate_registry")?,
        state.try_get::<Option<i64>, _>("served_chain_id")?,
    );
    let stamp: (Option<i64>, Option<i64>) = (
        state.try_get("land_rewrites")?,
        state.try_get("land_stamp")?,
    );
    let cursor: (Option<i64>, Option<i64>) =
        (state.try_get("rewrites")?, state.try_get("folded_block")?);
    let newest: i64 = state.try_get("newest")?;
    let reason = if cursor.1.is_none() {
        // No published LAND history of these registries: nothing to build
        // from. Offers already built are removed, so readers read live.
        if version.is_none() {
            tx.commit().await?;
            return Ok(Refreshed::Idle);
        }
        "land_cursor"
    } else if version != Some(VERSION)
        || built_for
            != (
                Some(land.land_registry.to_string()),
                Some(land.estate_registry.to_string()),
                Some(eth),
            )
        || stamp.0 != cursor.0
        || stamp.1.is_none_or(|s| cursor.1.is_some_and(|f| f < s))
    {
        "state"
    } else if journal {
        "journal"
    } else if stamp.1.is_some_and(|s| newest > s) && cursor.1.is_some_and(|f| newest <= f) {
        "land"
    } else {
        // Nothing owed: this version's state stays, and records the pass at
        // most every [`trade_listing::HEARTBEAT_EVERY`]; a fresher record
        // matches no row, and a pass that consumed nothing writes nothing.
        sqlx::query(
            "UPDATE shop.land_listing_state SET refreshed_at = timezone('UTC', clock_timestamp()) \
             WHERE network = 'ethereum' AND version = $1 \
               AND refreshed_at < timezone('UTC', clock_timestamp()) - make_interval(secs => $2)",
        )
        .bind(VERSION)
        .bind(super::trade_listing::HEARTBEAT_EVERY.as_secs_f64())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(Refreshed::Idle);
    };
    let staged = sqlx::query(sqlx::AssertSqlSafe(staging_sql(land)))
        .bind(cutoff)
        .bind(cutoff.and_utc().timestamp_millis())
        .bind(vec![
            land.land_registry.to_string(),
            land.estate_registry.to_string(),
        ])
        .bind(super::listings::mana_token(eth))
        .execute(&mut *tx)
        .await?
        .rows_affected();
    match after_staging {
        AfterStaging::Publish => {}
        #[cfg(test)]
        AfterStaging::Fail => anyhow::bail!("the refresh was stopped after staging"),
        #[cfg(test)]
        AfterStaging::Wait { staged, resume } => {
            staged.notify_one();
            resume.notified().await;
        }
    }
    if staged == 0 {
        sqlx::query("DELETE FROM shop.land_listing")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM shop.land_listing_state")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        REFRESHES.handle(["cleared"]).increment(1);
        return Ok(Refreshed::Cleared);
    }
    // No row changes when every published row equals one candidate and
    // every candidate one row: the generation stays.
    let counts = sqlx::query(
        "SELECT (SELECT count(*) FROM land_listing_next WHERE present) AS offers, \
                (SELECT count(*) FROM land_listing_next WHERE present AND carried_generation IS NOT NULL) AS kept, \
                (SELECT count(*) FROM shop.land_listing) AS published, \
                (SELECT s.generation FROM shop.land_listing_state s WHERE s.network = 'ethereum') AS generation",
    )
    .fetch_one(&mut *tx)
    .await?;
    let offers: i64 = counts.try_get("offers")?;
    let kept: i64 = counts.try_get("kept")?;
    let published: i64 = counts.try_get("published")?;
    let generation = match counts.try_get::<Option<i64>, _>("generation")? {
        Some(generation) if offers == kept && published == kept => generation,
        _ => {
            sqlx::query_scalar::<_, i64>("SELECT nextval('shop.land_listing_generation')")
                .fetch_one(&mut *tx)
                .await?
        }
    };
    // The rows no candidate equals go and their tokens are noted, then the
    // candidates no row equals arrive: a changed key is deleted by an
    // earlier statement than the one that inserts it.
    sqlx::query(
        "WITH gone AS ( \
           DELETE FROM shop.land_listing o WHERE NOT EXISTS ( \
             SELECT 1 FROM land_listing_next n WHERE n.present AND n.carried_generation IS NOT NULL \
               AND n.kind = o.kind AND n.token_address = o.token_address AND n.token_id = o.token_id \
               AND n.trade_id IS NOT DISTINCT FROM o.trade_id \
               AND n.sent_asset_id IS NOT DISTINCT FROM o.sent_asset_id \
               AND n.received_asset_id IS NOT DISTINCT FROM o.received_asset_id) \
           RETURNING o.token_address, o.token_id) \
         INSERT INTO shop.land_listing_removed (token_address, token_id, generation) \
         SELECT DISTINCT token_address, token_id, $1::bigint FROM gone \
         ON CONFLICT (token_address, token_id) DO UPDATE SET generation = EXCLUDED.generation",
    )
    .bind(generation)
    .execute(&mut *tx)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.land_listing ({OFFER_COLUMNS}, generation) \
         SELECT {OFFER_COLUMNS}, $1 FROM land_listing_next WHERE present AND carried_generation IS NULL"
    )))
    .bind(generation)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO shop.land_listing_state (network, version, land_registry, estate_registry, served_chain_id, \
                                              land_rewrites, land_stamp, cutoff, built_at, refreshed_at, \
                                              generation, base_generation) \
         SELECT 'ethereum', $1, $2, $3, $4, m_land_rewrites, m_land_stamp, $5, \
                timezone('UTC', clock_timestamp()), timezone('UTC', clock_timestamp()), $6, $6 \
         FROM land_listing_next LIMIT 1 \
         ON CONFLICT (network) DO UPDATE SET version = EXCLUDED.version, land_registry = EXCLUDED.land_registry, \
             estate_registry = EXCLUDED.estate_registry, served_chain_id = EXCLUDED.served_chain_id, \
             land_rewrites = EXCLUDED.land_rewrites, land_stamp = EXCLUDED.land_stamp, cutoff = EXCLUDED.cutoff, \
             built_at = EXCLUDED.built_at, refreshed_at = EXCLUDED.refreshed_at, generation = EXCLUDED.generation",
    )
    .bind(VERSION)
    .bind(land.land_registry)
    .bind(land.estate_registry)
    .bind(eth)
    .bind(cutoff)
    .bind(generation)
    .execute(&mut *tx)
    .await?;
    let offers = u64::try_from(offers)?;
    tx.commit().await?;
    REFRESHES.handle([reason]).increment(1);
    Ok(Refreshed::Built { reason, offers })
}

/// The listing-legs drain's copy, in its transaction (`trade_listing::drain`):
/// every trade its batch names and every leg id it consumed, or one `rebuild`
/// when it rebuilt the legs. Unfiltered: whether they change the offers is
/// decided by the refresh and the readers.
pub(super) async fn copy_consumed(
    conn: &mut PgConnection,
    trades: &[Uuid],
    assets: &[Uuid],
    rebuilt: bool,
) -> sqlx::Result<()> {
    if rebuilt {
        sqlx::query("INSERT INTO shop.land_listing_dirty (kind) VALUES ('rebuild')")
            .execute(&mut *conn)
            .await?;
        COPIED.handle(["rebuild"]).increment(1);
        return Ok(());
    }
    if !trades.is_empty() {
        sqlx::query(
            "INSERT INTO shop.land_listing_dirty (kind, trade_id) SELECT 'trade', t FROM unnest($1::uuid[]) t",
        )
        .bind(trades)
        .execute(&mut *conn)
        .await?;
        COPIED
            .handle(["trade"])
            .increment(u64::try_from(trades.len()).unwrap_or(u64::MAX));
    }
    if !assets.is_empty() {
        sqlx::query(
            "INSERT INTO shop.land_listing_dirty (kind, asset_id) SELECT 'asset', a FROM unnest($1::uuid[]) a",
        )
        .bind(assets)
        .execute(&mut *conn)
        .await?;
        COPIED
            .handle(["asset"])
            .increment(u64::try_from(assets.len()).unwrap_or(u64::MAX));
    }
    Ok(())
}
