//! The open-trade listing legs (#2852): `unified_trades` without the
//! per-token NFT probes.
//!
//! `shop.trade_listing_legs` holds, per (trade, sent leg, received leg) that
//! the listing join produces and that passes its static clauses, the trade's
//! and the legs' columns as the join projects them, and for an NFT order off
//! the LAND branch a copy of its token's `shop.nft` row (present, owner,
//! transferred block). No decision is stored: a read applies today's
//! predicate fragments to these rows and reads every other input live
//! (`catalog::unified_trades_cte_for_listing`).
//!
//! Triggers in the schema journal every change to a materialized source in
//! the writer's own transaction (`shop.trade_listing_dirty`): trade ids, both
//! sides of a move, raw `shop.nft` keys, and network rebuilds. A trade the
//! journal names is read live until [`drain`] recomputes it. The drain takes
//! its network's lock, consumes the journal with `DELETE … RETURNING`, and
//! decides from that batch alone whether to rebuild the network or recompute
//! the trades it names, from statements that see a snapshot no older than
//! the batch's. A reader serves a network's legs only while they were built
//! by this predicate version for its served chain, and no rebuild is owed.

use std::sync::LazyLock;
use std::time::Duration;

use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::chain_walk::ChainNet;

/// The version of the predicate the legs are built for: a reader of another
/// version reads the network live, and the drain rebuilds a network built by
/// an older one. Version 2's Ethereum drain also copies what it consumes into
/// the LAND on-sale offers' journal (`land_listing`), whose readers require
/// it. Version 3's drain of either network also copies it into the item
/// offers' journal (`item_offer`), whose readers will require it.
pub const PREDICATE_VERSION: i32 = 3;

/// Past this many journal entries, a network is rebuilt (and read live
/// meanwhile). The triggers apply the same bound to one statement.
pub const REBUILD_PAST: i64 = 10_000;

/// How often the drain runs.
const DRAIN_EVERY: Duration = Duration::from_secs(1);

/// The least time between two rebuilds of a network by the same predicate
/// version: during a bulk write (an indexer catching up, a refold) every
/// pass would otherwise find a rebuild owed and rebuild the whole network
/// back to back. Meanwhile the entries stay, so the network reads live.
const REBUILD_AT_MOST_EVERY: Duration = Duration::from_secs(300);

/// How long a newer predicate version's drain may go without a recorded
/// pass ([`HEARTBEAT_EVERY`]) before an older one takes the network over (a
/// rollback past a version bump). The LAND offers' refresh stands down on
/// the same terms (`land_listing::refresh_at`).
pub(super) const NEWER_STALE_AFTER: Duration = Duration::from_secs(600);

/// How often a pass that changes nothing records itself: the legs drain's
/// `drained_at`, and the LAND and item offers' refreshes' `refreshed_at`
/// (`land_listing::refresh_at`, `item_offer::refresh_at`), are rewritten by
/// such a pass only once they are this old, so an idle pass commits no
/// write. Their only reader is an older version's stand-down
/// ([`NEWER_STALE_AFTER`]), which this must stay well below: a running
/// version's recorded pass is never older than this plus one pass.
pub(super) const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);
const _: () = assert!(HEARTBEAT_EVERY.as_secs() * 5 <= NEWER_STALE_AFTER.as_secs());

/// The columns the drain writes, in [`super::catalog::listing_legs_select_sql`]'s order.
const LEG_COLUMNS: &str = "trade_id, sent_asset_id, received_asset_id, network, network_key, chain_id, type, \
    signer, trade_contract, hashed_signature, created_at, expires_at, effective_since, mirrored_from, mirrored_at, \
    contract_address_sent, item_id, item_num, token_num, token_id, received_asset_type, received_contract, \
    amount_received, beneficiary, land_branch, nft_present, nft_owner, nft_transferred_block";

/// Whether reads use the listing legs: `TRADE_LISTING_LEGS_READS` (`on`,
/// `true`, `yes`, `1`; `off`, `false`, `no`, `0`; any case), read once at
/// startup, so a change needs a restart. Off by default: the item-keyed
/// feeds' plans over the legs are not yet within their bounds. Off, every
/// read is today's live `unified_trades`; the drain keeps the legs either
/// way. On in tests, which compare both paths, unless a test sets
/// [`test_support::reads_on`] on its thread.
pub fn reads_enabled() -> bool {
    #[cfg(test)]
    if let Some(on) = test_support::READS.with(std::cell::Cell::get) {
        return on;
    }
    static ON: LazyLock<bool> = LazyLock::new(|| {
        match std::env::var("TRADE_LISTING_LEGS_READS")
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref()
        {
            Ok("on" | "true" | "yes" | "1") => true,
            Ok("off" | "false" | "no" | "0") => false,
            _ => cfg!(test),
        }
    });
    *ON
}

/// The served chain of `net` for this process (`MARKETPLACE_INDEX_CHAIN_ID_*`).
fn served_chain(net: ChainNet) -> i64 {
    let (ethereum, matic) = super::catalog::served_chains();
    match net {
        ChainNet::Ethereum => ethereum,
        ChainNet::Matic => matic,
    }
}

/// The (network, trade) pairs the journal entries of `owed` name (a relation
/// with `network`, `kind`, `trade_id`, `asset_id`, `contract_address`,
/// `token_id`): its trade ids; the trades of its legs, by their current parent
/// and by the legs projected earlier; and the trades whose sent ERC-721 is one
/// of its `shop.nft` keys, now or in the legs projected earlier. The readers
/// and the drain map entries to trades with this one statement, each on its
/// own snapshot.
fn owed_trades_sql(owed: &str) -> String {
    format!(
        "SELECT d.network, d.trade_id FROM {owed} d WHERE d.kind = 'trade'
         UNION
         SELECT d.network, a.trade_id FROM {owed} d
         JOIN shop.trade_assets a ON a.id = d.asset_id WHERE d.kind = 'asset'
         UNION
         SELECT d.network, l.trade_id FROM {owed} d
         JOIN shop.trade_listing_legs l ON l.network_key = d.network AND l.sent_asset_id = d.asset_id
         WHERE d.kind = 'asset'
         UNION
         SELECT d.network, l.trade_id FROM {owed} d
         JOIN shop.trade_listing_legs l ON l.network_key = d.network AND l.received_asset_id = d.asset_id
         WHERE d.kind = 'asset'
         UNION
         SELECT d.network, a.trade_id FROM {owed} d
         JOIN shop.trade_assets_erc721 e ON e.token_id = d.token_id::text
         JOIN shop.trade_assets a ON a.id = e.asset_id AND a.direction = 'sent'
              AND a.contract_address = d.contract_address
         WHERE d.kind = 'nft'
         UNION
         SELECT d.network, l.trade_id FROM {owed} d
         JOIN shop.trade_listing_legs l ON l.network_key = d.network
              AND l.contract_address_sent = d.contract_address AND l.token_num = d.token_id
         WHERE d.kind = 'nft'"
    )
}

/// The read's gate, as CTE items: `trade_listing_gate` (per network, whether
/// its legs serve: built by this version for the served chain, no rebuild
/// owed, at most [`REBUILD_PAST`] entries owed), `trade_listing_owed` (the
/// entries of the networks whose legs serve) and `trade_listing_dirty_ids`
/// (the (network, trade) pairs they name, [`owed_trades_sql`]). Read on the
/// statement's own snapshot.
pub fn gate_ctes_sql() -> String {
    let (ethereum, matic) = super::catalog::served_chains();
    format!(
        "trade_listing_gate AS MATERIALIZED (
            SELECT n.network,
                   (s.predicate_version = {PREDICATE_VERSION} AND s.served_chain_id = n.chain
                    AND NOT EXISTS (SELECT 1 FROM shop.trade_listing_dirty d
                                    WHERE d.network = n.network AND d.kind = 'rebuild')
                    AND NOT EXISTS (SELECT 1 FROM shop.trade_listing_dirty d
                                    WHERE d.network = n.network OFFSET {REBUILD_PAST})) IS TRUE AS use_table
            FROM (VALUES ('ethereum', {ethereum}::bigint), ('matic', {matic}::bigint)) AS n(network, chain)
            LEFT JOIN shop.trade_listing_state s ON s.network = n.network
        ),
        trade_listing_owed AS MATERIALIZED (
            SELECT d.* FROM shop.trade_listing_dirty d
            WHERE d.network IN (SELECT network FROM trade_listing_gate WHERE use_table)
        ),
        trade_listing_dirty_ids AS MATERIALIZED ({})",
        owed_trades_sql("trade_listing_owed")
    )
}

/// What one [`drain`] of a network did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drained {
    /// Nothing was owed.
    Idle,
    /// The legs were built by a newer predicate version whose drain is
    /// running: this drain consumed nothing.
    StoodDown,
    /// A rebuild was owed within [`REBUILD_AT_MOST_EVERY`] of the last one:
    /// this drain consumed nothing, and the network reads live until the
    /// next rebuild.
    Deferred,
    /// The trades the batch named were recomputed.
    Trades { entries: i64, trades: usize },
    /// The network was rebuilt.
    Rebuilt { entries: i64, legs: u64 },
}

/// The journal entries owed per network, up to [`REBUILD_PAST`] + 1.
const OWED_ENTRIES: dcl_metrics::GaugeFamily<1> = dcl_metrics::GaugeFamily::new(
    "catalyst_trade_listing_owed_entries",
    "Trade listing journal entries owed per network, counted up to 10,001.",
    Some(dcl_metrics::Unit::Count),
    &["network"],
);

/// The duration of a drain pass that committed or found nothing owed.
const DRAIN_SECONDS: dcl_metrics::HistogramFamily<1> = dcl_metrics::HistogramFamily::new(
    "catalyst_trade_listing_drain_seconds",
    "Duration of a trade listing drain pass per network.",
    Some(dcl_metrics::Unit::Seconds),
    &["network"],
    &[
        0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
    ],
);

const REBUILDS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_trade_listing_rebuilds_total",
    "Committed rebuilds of a network's trade listing legs.",
    Some(dcl_metrics::Unit::Count),
    &["network"],
);

const REBUILDS_DEFERRED: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_trade_listing_rebuilds_deferred_total",
    "Drain passes that deferred a rebuild owed within the rebuild interval.",
    Some(dcl_metrics::Unit::Count),
    &["network"],
);

const DRAIN_FAILURES: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_trade_listing_drain_failures_total",
    "Failed trade listing drain passes per network.",
    Some(dcl_metrics::Unit::Count),
    &["network"],
);

/// The drain's metric families, declared in the index process's registry.
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    OWED_ENTRIES.descriptor,
    DRAIN_SECONDS.descriptor,
    REBUILDS.descriptor,
    REBUILDS_DEFERRED.descriptor,
    DRAIN_FAILURES.descriptor,
];

/// How long a network whose drain failed waits before its next attempt; the
/// other network keeps draining every [`DRAIN_EVERY`].
const NETWORK_BACKOFF: Duration = Duration::from_secs(60);

/// What a network's legs were last built and drained with.
#[derive(sqlx::FromRow)]
struct Built {
    predicate_version: i32,
    served_chain_id: i64,
    /// Seconds since the last rebuild.
    built_ago: f64,
    /// Seconds since the last pass of the drain that built them.
    drained_ago: f64,
}

/// Drains the journal of `net`, in a READ COMMITTED transaction whatever the
/// pool's default (set before any statement takes a snapshot):
///
/// - under the network's lock, reads the build state, and stands down while
///   a newer predicate version's drain runs ([`NEWER_STALE_AFTER`]);
/// - consumes every visible entry with one `DELETE … RETURNING`, from which
///   PostgreSQL returns the count, whether a rebuild is owed, and the keys
///   only of an incremental batch within [`REBUILD_PAST`];
/// - from that batch alone, rebuilds the network (a `rebuild` entry, more
///   than [`REBUILD_PAST`] entries, or legs built by another version or
///   chain), or recomputes the trades the batch names
///   ([`owed_trades_sql`]), restricted to `net`. A rebuild owed within
///   [`REBUILD_AT_MOST_EVERY`] of the last one by this version rolls back
///   instead: the entries stay, and the network reads live meanwhile.
///
/// Each later statement sees a snapshot no older than the batch's, so
/// whatever the batch accounted for is in the recompute; an entry committed
/// after it stays for readers and the next drain. A failure rolls the whole
/// drain back.
///
/// On Ethereum, the same transaction copies what it consumed into the LAND
/// on-sale offers' journal (`land_listing::copy_consumed`): the trades the
/// batch names and its leg ids, or one `rebuild` for a rebuild, whatever
/// its reason. On either network it copies the same, and the batch's
/// `shop.nft` keys, into the item offers' journal
/// (`item_offer::copy_consumed`). Every identity is then visible in one
/// journal or another.
pub async fn drain(pool: &PgPool, net: ChainNet) -> anyhow::Result<Drained> {
    let network = net.db_name();
    let started = std::time::Instant::now();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', '5s', true), set_config('statement_timeout', '300s', true)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("shop.trade_listing_legs:{network}"))
        .execute(&mut *tx)
        .await?;
    // Under the lock, before consuming anything: a newer version's legs
    // belong to its drain, which keeps every entry this one would remove,
    // while that drain runs.
    let built: Option<Built> = sqlx::query_as(
        "SELECT predicate_version, served_chain_id, \
                extract(epoch FROM timezone('UTC', clock_timestamp()) - built_at)::float8 AS built_ago, \
                extract(epoch FROM timezone('UTC', clock_timestamp()) - drained_at)::float8 AS drained_ago \
         FROM shop.trade_listing_state WHERE network = $1",
    )
    .bind(network)
    .fetch_optional(&mut *tx)
    .await?;
    if built.as_ref().is_some_and(|b| {
        b.predicate_version > PREDICATE_VERSION && b.drained_ago < NEWER_STALE_AFTER.as_secs_f64()
    }) {
        tx.rollback().await?;
        return Ok(Drained::StoodDown);
    }
    // Within the rebuild interval of this version's last rebuild, a rebuild
    // already owed (a visible marker, or more than [`REBUILD_PAST`] entries,
    // checked with bounded reads) is deferred before anything is deleted, so
    // a deferral rewrites nothing. The consuming DELETE below stays the
    // authority for a batch it takes: a marker committed after this check
    // can still make it roll back once.
    let recently_built = built.as_ref().is_some_and(|b| {
        b.predicate_version == PREDICATE_VERSION
            && b.served_chain_id == served_chain(net)
            && b.built_ago < REBUILD_AT_MOST_EVERY.as_secs_f64()
    });
    if recently_built {
        let owed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM shop.trade_listing_dirty WHERE network = $1 AND kind = 'rebuild') \
                 OR EXISTS (SELECT 1 FROM shop.trade_listing_dirty WHERE network = $1 OFFSET {REBUILD_PAST})"
        )))
        .bind(network)
        .fetch_one(&mut *tx)
        .await?;
        if owed {
            // Nothing was changed: only the pass is recorded, at most every
            // [`HEARTBEAT_EVERY`].
            note_pass(&mut *tx, network, true).await?;
            tx.commit().await?;
            REBUILDS_DEFERRED.handle([network]).increment(1);
            return Ok(Drained::Deferred);
        }
    }
    let batch = sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH gone AS (
             DELETE FROM shop.trade_listing_dirty WHERE network = $1
             RETURNING kind, trade_id, asset_id, contract_address, token_id
         ), n AS (
             SELECT count(*) AS entries, COALESCE(bool_or(kind = 'rebuild'), false) AS rebuild FROM gone
         )
         SELECT n.entries, n.rebuild,
                CASE WHEN NOT n.rebuild AND n.entries <= {REBUILD_PAST}
                     THEN (SELECT array_agg(g.kind) FROM gone g) END AS kinds,
                CASE WHEN NOT n.rebuild AND n.entries <= {REBUILD_PAST}
                     THEN (SELECT array_agg(g.trade_id) FROM gone g) END AS trade_ids,
                CASE WHEN NOT n.rebuild AND n.entries <= {REBUILD_PAST}
                     THEN (SELECT array_agg(g.asset_id) FROM gone g) END AS asset_ids,
                CASE WHEN NOT n.rebuild AND n.entries <= {REBUILD_PAST}
                     THEN (SELECT array_agg(g.contract_address::text) FROM gone g) END AS contracts,
                CASE WHEN NOT n.rebuild AND n.entries <= {REBUILD_PAST}
                     THEN (SELECT array_agg(g.token_id::text) FROM gone g) END AS tokens
         FROM n"
    )))
    .bind(network)
    .fetch_one(&mut *tx)
    .await?;
    let entries: i64 = batch.try_get("entries")?;
    let rebuild = batch.try_get::<bool, _>("rebuild")?
        || entries > REBUILD_PAST
        || !built.as_ref().is_some_and(|b| {
            b.predicate_version == PREDICATE_VERSION && b.served_chain_id == served_chain(net)
        });
    let outcome = if rebuild {
        if recently_built {
            // A marker committed after the check above, consumed here: the
            // consumption rolls back, and the pass is recorded on its own,
            // at most every [`HEARTBEAT_EVERY`].
            tx.rollback().await?;
            note_pass(pool, network, true).await?;
            REBUILDS_DEFERRED.handle([network]).increment(1);
            return Ok(Drained::Deferred);
        }
        sqlx::query("DELETE FROM shop.trade_listing_legs WHERE network_key = $1")
            .bind(network)
            .execute(&mut *tx)
            .await?;
        let legs = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.trade_listing_legs ({LEG_COLUMNS}) {}",
            super::catalog::listing_legs_select_sql("lower(t.network) = $1")
        )))
        .bind(network)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query(
            "INSERT INTO shop.trade_listing_state (network, predicate_version, served_chain_id, built_at, drained_at) \
             VALUES ($1, $2, $3, timezone('UTC', clock_timestamp()), timezone('UTC', clock_timestamp())) \
             ON CONFLICT (network) DO UPDATE SET predicate_version = EXCLUDED.predicate_version, \
                 served_chain_id = EXCLUDED.served_chain_id, built_at = EXCLUDED.built_at, \
                 drained_at = EXCLUDED.drained_at",
        )
        .bind(network)
        .bind(PREDICATE_VERSION)
        .bind(served_chain(net))
        .execute(&mut *tx)
        .await?;
        if net == ChainNet::Ethereum {
            super::land_listing::copy_consumed(&mut tx, &[], &[], true).await?;
        }
        super::item_offer::copy_consumed(&mut tx, net, &[], &[], &[], true).await?;
        Drained::Rebuilt { entries, legs }
    } else {
        let mut trades = 0;
        if entries > 0 {
            let kinds: Vec<String> = batch
                .try_get::<Option<Vec<String>>, _>("kinds")?
                .unwrap_or_default();
            let trade_ids: Vec<Option<Uuid>> = batch
                .try_get::<Option<Vec<Option<Uuid>>>, _>("trade_ids")?
                .unwrap_or_default();
            let asset_ids: Vec<Option<Uuid>> = batch
                .try_get::<Option<Vec<Option<Uuid>>>, _>("asset_ids")?
                .unwrap_or_default();
            let contracts: Vec<Option<String>> = batch
                .try_get::<Option<Vec<Option<String>>>, _>("contracts")?
                .unwrap_or_default();
            let tokens: Vec<Option<String>> = batch
                .try_get::<Option<Vec<Option<String>>>, _>("tokens")?
                .unwrap_or_default();
            let affected: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "WITH owed AS (
                     SELECT $1::text AS network, o.kind, o.trade_id, o.asset_id, o.contract_address,
                            o.token_id::numeric AS token_id
                     FROM unnest($2::text[], $3::uuid[], $4::uuid[], $5::text[], $6::text[])
                         AS o(kind, trade_id, asset_id, contract_address, token_id)
                 )
                 SELECT DISTINCT m.trade_id FROM ({}) m",
                owed_trades_sql("owed")
            )))
            .bind(network)
            .bind(&kinds)
            .bind(&trade_ids)
            .bind(&asset_ids)
            .bind(&contracts)
            .bind(&tokens)
            .fetch_all(&mut *tx)
            .await?;
            sqlx::query(
                "DELETE FROM shop.trade_listing_legs WHERE network_key = $1 AND trade_id = ANY($2)",
            )
            .bind(network)
            .bind(&affected)
            .execute(&mut *tx)
            .await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO shop.trade_listing_legs ({LEG_COLUMNS}) {}",
                super::catalog::listing_legs_select_sql("lower(t.network) = $1 AND t.id = ANY($2)")
            )))
            .bind(network)
            .bind(&affected)
            .execute(&mut *tx)
            .await?;
            trades = affected.len();
            let legs: Vec<Uuid> = kinds
                .iter()
                .zip(&asset_ids)
                .filter(|(kind, _)| kind.as_str() == "asset")
                .filter_map(|(_, id)| *id)
                .collect();
            if net == ChainNet::Ethereum {
                super::land_listing::copy_consumed(&mut tx, &affected, &legs, false).await?;
            }
            let nfts: Vec<(String, String)> = kinds
                .iter()
                .zip(contracts.iter().zip(&tokens))
                .filter(|(kind, _)| kind.as_str() == "nft")
                .filter_map(|(_, (contract, token))| Some((contract.clone()?, token.clone()?)))
                .collect();
            super::item_offer::copy_consumed(&mut tx, net, &affected, &legs, &nfts, false).await?;
        }
        // An idle pass (nothing consumed) records itself at most every
        // [`HEARTBEAT_EVERY`]: its DELETE matched no row, so with the
        // record skipped its transaction writes nothing.
        note_pass(&mut *tx, network, entries == 0).await?;
        if entries == 0 {
            Drained::Idle
        } else {
            Drained::Trades { entries, trades }
        }
    };
    tx.commit().await?;
    if matches!(outcome, Drained::Rebuilt { .. }) {
        // A rebuild replaces the network's legs wholesale: the readers plan
        // their per-token lookups and the part sizes on fresh statistics,
        // not on an empty or older table's.
        // The rebuild is committed: a failed ANALYZE leaves older
        // statistics, which the next rebuild or autovacuum renews.
        if let Err(e) = sqlx::query("ANALYZE shop.trade_listing_legs")
            .execute(pool)
            .await
        {
            tracing::warn!(network, error = %e, "trade listing legs: ANALYZE after a rebuild failed");
        }
        REBUILDS.handle([network]).increment(1);
    }
    DRAIN_SECONDS
        .handle([network])
        .record(started.elapsed().as_secs_f64());
    Ok(outcome)
}

/// Records a pass of this version's drain (`drained_at`, the clock at the
/// statement), which an older version's drain reads before it takes the
/// network over ([`NEWER_STALE_AFTER`]). Legs another version built are
/// left to its drain. A pass that changed nothing (`idle`: nothing owed, or
/// a deferred rebuild) records itself only once the last record is
/// [`HEARTBEAT_EVERY`] old; otherwise it matches no row and writes nothing.
async fn note_pass<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    network: &str,
    idle: bool,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE shop.trade_listing_state SET drained_at = timezone('UTC', clock_timestamp()) \
         WHERE network = $1 AND predicate_version = $2 \
           AND (NOT $3 OR drained_at < timezone('UTC', clock_timestamp()) - make_interval(secs => $4))",
    )
    .bind(network)
    .bind(PREDICATE_VERSION)
    .bind(idle)
    .bind(HEARTBEAT_EVERY.as_secs_f64())
    .execute(conn)
    .await?;
    Ok(())
}

/// The journal entries owed on each network, up to [`REBUILD_PAST`] + 1 (a
/// network past it reads live and rebuilds): the depth the drain exports.
async fn owed_depth(pool: &PgPool, net: ChainNet) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM (SELECT 1 FROM shop.trade_listing_dirty WHERE network = $1 LIMIT {}) d",
        REBUILD_PAST + 1
    )))
    .bind(net.db_name())
    .fetch_one(pool)
    .await?)
}

/// When each network may be drained again after a failed pass: `wait`
/// ([`NETWORK_BACKOFF`]) after its failure.
pub(crate) struct Backoff {
    wait: Duration,
    until: std::collections::HashMap<&'static str, std::time::Instant>,
}

impl Backoff {
    fn new(wait: Duration) -> Self {
        Self {
            wait,
            until: std::collections::HashMap::new(),
        }
    }

    fn waiting(&self, network: &str, now: std::time::Instant) -> bool {
        self.until.get(network).is_some_and(|until| now < *until)
    }

    /// When every network is waiting out a failure, the earliest moment one
    /// may run again.
    fn all_waiting_until(&self) -> Option<std::time::Instant> {
        let now = std::time::Instant::now();
        ChainNet::ALL
            .into_iter()
            .map(|net| {
                self.until
                    .get(net.db_name())
                    .copied()
                    .filter(|until| now < *until)
            })
            .collect::<Option<Vec<_>>>()?
            .into_iter()
            .min()
    }
}

/// One pass over the networks.
struct Pass {
    /// The networks drained (not waiting out a failure).
    ran: usize,
    failed: Vec<&'static str>,
}

/// [`drain`] of each network `backoff` lets run, each on its own: a failure
/// is logged, counted (`catalyst_trade_listing_drain_failures_total`) and
/// makes that network wait out `backoff`, while the others drain on time. Then each network's journal depth is exported
/// (`catalyst_trade_listing_owed_entries`).
async fn drain_due(pool: &PgPool, backoff: &mut Backoff) -> Pass {
    let mut pass = Pass {
        ran: 0,
        failed: Vec::new(),
    };
    for net in ChainNet::ALL {
        let network = net.db_name();
        if !backoff.waiting(network, std::time::Instant::now()) {
            pass.ran += 1;
            match drain(pool, net).await {
                Ok(outcome) => {
                    backoff.until.remove(network);
                    match outcome {
                        Drained::Rebuilt { entries, legs } => {
                            tracing::info!(network, entries, legs, "trade listing legs rebuilt");
                        }
                        Drained::Deferred => tracing::info!(
                            network,
                            "trade listing legs: a rebuild is owed again within the rebuild interval; reading live meanwhile"
                        ),
                        _ => {}
                    }
                }
                Err(e) => {
                    tracing::warn!(network, error = %format!("{e:#}"), "trade listing legs: the drain failed");
                    DRAIN_FAILURES.handle([network]).increment(1);
                    backoff
                        .until
                        .insert(network, std::time::Instant::now() + backoff.wait);
                    pass.failed.push(network);
                }
            }
        }
        if let Ok(depth) = owed_depth(pool, net).await {
            #[allow(clippy::cast_precision_loss, reason = "a bounded count")]
            OWED_ENTRIES.handle([network]).set(depth as f64);
        }
    }
    pass
}

/// [`drain`] of every network, each on its own; an error names the
/// networks that failed.
pub async fn drain_all(pool: &PgPool) -> anyhow::Result<()> {
    let pass = drain_due(pool, &mut Backoff::new(NETWORK_BACKOFF)).await;
    if pass.failed.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "the trade listing legs drain failed on {}",
            pass.failed.join(", ")
        ))
    }
}

/// One pass of the job. While every network waits out a failure, it first
/// waits for the earliest to become eligible, so a shared outage neither
/// completes a pass nor reads the database until a network may run; then
/// [`drain_due`]. It fails when every network it ran failed, and when the
/// wait is cancelled (shutdown or a lost lease): it drained nothing.
async fn job_pass(
    pool: &PgPool,
    backoff: &mut Backoff,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<()> {
    if let Some(until) = backoff.all_waiting_until() {
        tokio::select! {
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(until)) => {}
            () = cancel.cancelled() => {
                return Err(anyhow::anyhow!(
                    "cancelled while every network waited out a failure: nothing was drained"
                ));
            }
        }
    }
    let pass = drain_due(pool, backoff).await;
    if pass.ran > 0 && pass.failed.len() == pass.ran {
        Err(anyhow::anyhow!(
            "the trade listing legs drain failed on {}",
            pass.failed.join(", ")
        ))
    } else {
        Ok(())
    }
}

/// Spawns the drain as the fleet-wide job `trade-listing-legs`, every
/// [`DRAIN_EVERY`]. A network whose drain fails waits [`NETWORK_BACKOFF`]
/// on its own ([`drain_due`]) while the other drains on time; while every
/// network waits, the next pass waits for the first ([`job_pass`]).
/// Meanwhile the journaled trades are read live. The process installs its
/// served chains first (`catalog::install_served_chains`): without them the
/// legs are built for mainnet's.
pub fn spawn(jobs: &crate::jobs::Jobs, pool: PgPool) {
    if !super::catalog::served_chains_installed() {
        tracing::warn!(
            "trade listing legs: this process installed no served chains; the legs are built for mainnet (1, 137)"
        );
    }
    spawn_with(jobs, pool, DRAIN_EVERY, NETWORK_BACKOFF);
}

/// [`spawn`] at `every`, with `network_backoff` after a network's failure.
fn spawn_with(
    jobs: &crate::jobs::Jobs,
    pool: PgPool,
    every: Duration,
    network_backoff: Duration,
) -> tokio_util::sync::CancellationToken {
    let backoff = std::sync::Arc::new(tokio::sync::Mutex::new(Backoff::new(network_backoff)));
    jobs.spawn_periodic_leased(
        "trade-listing-legs",
        crate::jobs::PeriodicCfg::every(every).with_error_backoff(network_backoff),
        move |ctx| {
            let (pool, backoff) = (pool.clone(), backoff.clone());
            async move { job_pass(&pool, &mut *backoff.lock().await, &ctx.cancel).await }
        },
    )
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::Cell;

    use sqlx::PgPool;

    thread_local! {
        pub(super) static READS: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// Restores this thread's [`super::reads_enabled`] when dropped.
    pub(crate) struct ReadsGuard(Option<bool>);

    impl Drop for ReadsGuard {
        fn drop(&mut self) {
            READS.with(|reads| reads.set(self.0));
        }
    }

    /// [`super::reads_enabled`] answers `on` on this thread until the guard
    /// drops. A single-threaded test builds its statements on it, so it can
    /// compare the statements of both settings in one process. Only on this
    /// thread: a statement built in a spawned task (`tokio::spawn`, which on
    /// the `multi_thread` flavour can run on another worker) reads the
    /// environment's setting instead, and the comparison quietly runs one
    /// setting twice. Build the statements in the test's own body.
    pub(crate) fn reads_on(on: bool) -> ReadsGuard {
        ReadsGuard(READS.with(|reads| reads.replace(Some(on))))
    }

    /// `unified_trades`' rows from `cte` (CTE items defining it), each as
    /// its row text, sorted: two reads are equal as multisets (`EXCEPT ALL`
    /// both ways empty) when these vectors are equal.
    async fn rows(pool: &PgPool, cte: &str, now: chrono::NaiveDateTime) -> Vec<String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "WITH {cte} SELECT u::text FROM unified_trades u ORDER BY 1"
        )))
        .bind(now)
        .bind(None::<chrono::NaiveDateTime>)
        .fetch_all(pool)
        .await
        .expect("unified_trades rows")
    }

    /// The live `unified_trades` (the oracle) and what the reads serve, at
    /// `now`: equal before a drain (the journaled trades read live) and after
    /// it (the legs), and after it every network's legs serve with nothing
    /// owed.
    pub(crate) async fn assert_matches_live_at(pool: &PgPool, now: chrono::NaiveDateTime) {
        let served =
            super::super::catalog::unified_trades_cte_for_listing("$1", "$2", None, None, None);
        let expected = rows(pool, super::verification::ORACLE, now).await;
        assert_eq!(rows(pool, &served, now).await, expected, "before the drain");
        super::drain_all(pool).await.expect("drain");
        assert_eq!(rows(pool, &served, now).await, expected, "after the drain");
        let (built, owed): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM shop.trade_listing_state), \
                    (SELECT count(*) FROM shop.trade_listing_dirty)",
        )
        .fetch_one(pool)
        .await
        .expect("listing state");
        assert_eq!((built, owed), (2, 0), "both networks built, nothing owed");
    }

    /// [`assert_matches_live_at`] now.
    pub(crate) async fn assert_matches_live(pool: &PgPool) {
        assert_matches_live_at(pool, chrono::Utc::now().naive_utc()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An item order on `network`, selling item 0 of `contract` for `amount`
    /// of an ERC-20: its trade id.
    async fn item_order(
        pool: &PgPool,
        network: &str,
        chain_id: i32,
        signature: &str,
        amount: i64,
    ) -> Uuid {
        sqlx::query_scalar(
            "WITH t AS (INSERT INTO shop.trades (network, chain_id, signature, hashed_signature, checks, signer, type, \
                                               expires_at, effective_since) \
                        VALUES ($1, $2, $3, $3 || '-h', '{}', '0x00000000000000000000000000000000000000aa', \
                                'public_item_order', timezone('UTC', now()) + interval '1 day', timezone('UTC', now())) \
                        RETURNING id), \
                  sent AS (INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address) \
                           SELECT id, 'sent', 4, '0x00000000000000000000000000000000000000c0' FROM t RETURNING id), \
                  sent_item AS (INSERT INTO shop.trade_assets_item (asset_id, item_id) SELECT id, '0' FROM sent), \
                  recv AS (INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address) \
                           SELECT id, 'received', 1, '0x00000000000000000000000000000000000000d0' FROM t RETURNING id), \
                  recv_erc20 AS (INSERT INTO shop.trade_assets_erc20 (asset_id, amount) SELECT id, $4 FROM recv) \
             SELECT id FROM t",
        )
        .bind(network)
        .bind(chain_id)
        .bind(signature)
        .bind(amount)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn legs(pool: &PgPool, trade: Uuid) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT network_key, amount_received::text FROM shop.trade_listing_legs WHERE trade_id = $1 ORDER BY 1",
        )
        .bind(trade)
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// A trade that moves to the other network keeps its leg ids. Each
    /// network's drain writes its own copy whichever runs first, and both
    /// commit (the key leads with the network).
    #[tokio::test]
    async fn a_moved_trade_drains_in_either_order() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let first = item_order(&pool, "ETHEREUM", 1, "sig-a", 10).await;
        let second = item_order(&pool, "ETHEREUM", 1, "sig-b", 10).await;
        drain_all(&pool).await.unwrap();
        for (trade, order) in [
            (first, [ChainNet::Matic, ChainNet::Ethereum]),
            (second, [ChainNet::Ethereum, ChainNet::Matic]),
        ] {
            assert_eq!(
                legs(&pool, trade).await,
                vec![("ethereum".into(), "10".into())]
            );
            sqlx::query("UPDATE shop.trades SET network = 'MATIC', chain_id = 137 WHERE id = $1")
                .bind(trade)
                .execute(&pool)
                .await
                .unwrap();
            for net in order {
                drain(&pool, net).await.unwrap();
            }
            assert_eq!(
                legs(&pool, trade).await,
                vec![("matic".into(), "10".into())],
                "drained {order:?}"
            );
        }
    }

    async fn owed(pool: &PgPool, network: &str, kind: &str) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM shop.trade_listing_dirty WHERE network = $1 AND kind = $2",
        )
        .bind(network)
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// A drain that finds the legs built by a newer predicate version, whose
    /// drain is still passing, stands down before consuming anything, even
    /// with REPEATABLE READ as the pool's default: the drain pins READ
    /// COMMITTED before any statement, so the state it reads under the lock
    /// is the newer drain's committed one, not a snapshot taken before it.
    /// Here the newer drain holds the lock while it moves the state to its
    /// version; the older one starts and waits on the lock; a trade commits
    /// its entries meanwhile. The older drain stands down and every entry
    /// stays. Once the newer drain has gone ten minutes without a pass, the
    /// older one takes the network over and rebuilds it.
    #[tokio::test]
    async fn an_older_drain_stands_down_while_a_newer_one_passes() {
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        sqlx::query("SELECT set_config('default_transaction_isolation', 'repeatable read', false)")
            .execute(&pool)
            .await
            .unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{database}\" SET default_transaction_isolation = 'repeatable read'"
        )))
        .execute(&pool)
        .await
        .unwrap();
        // Fresh connections take the database's default.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap();
        let default: String = sqlx::query_scalar("SHOW default_transaction_isolation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(default, "repeatable read");
        drain_all(&pool).await.unwrap();
        let mut newer = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('shop.trade_listing_legs:matic', 0))",
        )
        .execute(&mut *newer)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE shop.trade_listing_state SET predicate_version = $1, drained_at = timezone('UTC', now()) \
             WHERE network = 'matic'",
        )
        .bind(PREDICATE_VERSION + 1)
        .execute(&mut *newer)
        .await
        .unwrap();
        let older = tokio::spawn({
            let pool = pool.clone();
            async move { drain(&pool, ChainNet::Matic).await }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                                WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the older drain never waited on the lock"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        item_order(&pool, "matic", 137, "sig-c", 10).await;
        let entries = owed(&pool, "matic", "trade").await;
        assert!(entries > 0);
        newer.commit().await.unwrap();
        assert_eq!(older.await.unwrap().unwrap(), Drained::StoodDown);
        assert_eq!(
            owed(&pool, "matic", "trade").await,
            entries,
            "every entry stays"
        );
        sqlx::query(
            "UPDATE shop.trade_listing_state SET drained_at = drained_at - interval '11 minutes' \
             WHERE network = 'matic'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            matches!(
                drain(&pool, ChainNet::Matic).await.unwrap(),
                Drained::Rebuilt { .. }
            ),
            "the newer drain went stale: the older takes the network over"
        );
        assert_eq!(owed(&pool, "matic", "trade").await, 0);
        let version: i32 = sqlx::query_scalar(
            "SELECT predicate_version FROM shop.trade_listing_state WHERE network = 'matic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(version, PREDICATE_VERSION);
    }

    /// A rebuild owed again within five minutes of the last one is deferred
    /// before anything is deleted: two deferred passes leave every journal
    /// row untouched (no delete, not even one rolled back, which would leave
    /// its `xmax`), the network reads live meanwhile, and once the interval
    /// has passed the backlog drains. For a visible marker and for a backlog
    /// past the bound alike.
    #[tokio::test]
    async fn a_rebuild_owed_again_soon_is_deferred_without_deleting() {
        for case in ["marker", "backlog"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            drain_all(&pool).await.unwrap();
            match case {
                "marker" => {
                    sqlx::query(
                        "INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('matic', 'rebuild')",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
                "backlog" => {
                    sqlx::query(
                        "INSERT INTO shop.trade_listing_dirty (network, kind, trade_id) \
                         SELECT 'matic', 'trade', gen_random_uuid() FROM generate_series(1, $1::int)",
                    )
                    .bind(i32::try_from(REBUILD_PAST + 1).unwrap())
                    .execute(&pool)
                    .await
                    .unwrap();
                }
                other => unreachable!("no case {other}"),
            }
            let untouched = || async {
                sqlx::query_as::<_, (i64, bool)>(
                    "SELECT count(*), COALESCE(bool_and(xmax::text = '0'), true) \
                     FROM shop.trade_listing_dirty WHERE network = 'matic'",
                )
                .fetch_one(&pool)
                .await
                .unwrap()
            };
            let before = untouched().await;
            assert!(before.0 > 0 && before.1, "{case}: {before:?}");
            for pass in 1..=2 {
                sqlx::query(
                    "UPDATE shop.trade_listing_state SET drained_at = drained_at - interval '1 hour' \
                     WHERE network = 'matic'",
                )
                .execute(&pool)
                .await
                .unwrap();
                assert_eq!(
                    drain(&pool, ChainNet::Matic).await.unwrap(),
                    Drained::Deferred,
                    "{case}: pass {pass}"
                );
                assert_eq!(
                    untouched().await,
                    before,
                    "{case}: pass {pass} deleted nothing"
                );
                let recorded: bool = sqlx::query_scalar(
                    "SELECT drained_at > timezone('UTC', clock_timestamp()) - interval '1 minute' \
                     FROM shop.trade_listing_state WHERE network = 'matic'",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert!(recorded, "{case}: pass {pass} records the drain's pass");
            }
            sqlx::query(
                "UPDATE shop.trade_listing_state SET built_at = built_at - interval '6 minutes' \
                 WHERE network = 'matic'",
            )
            .execute(&pool)
            .await
            .unwrap();
            assert!(
                matches!(
                    drain(&pool, ChainNet::Matic).await.unwrap(),
                    Drained::Rebuilt { .. }
                ),
                "{case}: drains after the interval"
            );
            assert_eq!(untouched().await.0, 0, "{case}");
        }
    }

    /// The `drained_at` of `network`'s state and its row version (`xmin`,
    /// `ctid`): an `UPDATE` that matches the row changes both.
    async fn heartbeat(pool: &PgPool, network: &str) -> (chrono::NaiveDateTime, String, String) {
        sqlx::query_as(
            "SELECT drained_at, xmin::text, ctid::text FROM shop.trade_listing_state WHERE network = $1",
        )
        .bind(network)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Moves `network`'s `drained_at` `secs` seconds back.
    async fn age_heartbeat(pool: &PgPool, network: &str, secs: f64) {
        sqlx::query(
            "UPDATE shop.trade_listing_state SET drained_at = drained_at - make_interval(secs => $2) \
             WHERE network = $1",
        )
        .bind(network)
        .bind(secs)
        .execute(pool)
        .await
        .unwrap();
    }

    /// An idle pass, and a deferred one, whose version recorded a pass less
    /// than [`HEARTBEAT_EVERY`] ago write nothing: `drained_at` and the row
    /// version stay.
    #[tokio::test]
    async fn a_pass_with_nothing_to_do_and_a_fresh_heartbeat_writes_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        age_heartbeat(&pool, "matic", 10.0).await;
        let before = heartbeat(&pool, "matic").await;
        assert_eq!(drain(&pool, ChainNet::Matic).await.unwrap(), Drained::Idle);
        assert_eq!(heartbeat(&pool, "matic").await, before, "idle");
        sqlx::query(
            "INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('matic', 'rebuild')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            drain(&pool, ChainNet::Matic).await.unwrap(),
            Drained::Deferred
        );
        assert_eq!(heartbeat(&pool, "matic").await, before, "deferred");
    }

    /// An idle pass whose version's recorded pass is older than
    /// [`HEARTBEAT_EVERY`] records itself.
    #[tokio::test]
    async fn an_idle_pass_refreshes_a_heartbeat_older_than_the_interval() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        age_heartbeat(&pool, "matic", HEARTBEAT_EVERY.as_secs_f64() + 5.0).await;
        assert_eq!(drain(&pool, ChainNet::Matic).await.unwrap(), Drained::Idle);
        let quiet: f64 = sqlx::query_scalar(
            "SELECT extract(epoch FROM timezone('UTC', clock_timestamp()) - drained_at)::float8 \
             FROM shop.trade_listing_state WHERE network = 'matic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(quiet < 5.0, "the idle pass recorded itself: {quiet} s ago");
    }

    /// A newer version whose idle passes record themselves only every
    /// [`HEARTBEAT_EVERY`] still holds the network: an older drain stands
    /// down while the newer one's last record is older than the interval
    /// but within [`NEWER_STALE_AFTER`].
    #[tokio::test]
    async fn a_throttled_heartbeat_of_a_newer_version_still_stands_an_older_one_down() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        sqlx::query(
            "UPDATE shop.trade_listing_state SET predicate_version = $1, \
                 drained_at = timezone('UTC', clock_timestamp()) - make_interval(secs => $2) \
             WHERE network = 'matic'",
        )
        .bind(PREDICATE_VERSION + 1)
        .bind(HEARTBEAT_EVERY.as_secs_f64() * 1.5)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            drain(&pool, ChainNet::Matic).await.unwrap(),
            Drained::StoodDown
        );
    }

    /// A network whose drain fails waits out its own backoff while the other
    /// drains on time, and the job's pass fails only when every network it
    /// ran failed.
    #[tokio::test]
    async fn a_failing_network_backs_off_alone() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        // Polygon's lock held elsewhere: its drain waits out the lock timeout
        // and fails.
        let mut holder = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('shop.trade_listing_legs:matic', 0))",
        )
        .execute(&mut *holder)
        .await
        .unwrap();
        let journal = |network: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM shop.trade_listing_dirty WHERE network = $1",
                )
                .bind(network)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let owe = |network: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO shop.trade_listing_dirty (network, kind, trade_id) VALUES ($1, 'trade', gen_random_uuid())",
                )
                .bind(network)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        let mut backoff = Backoff::new(NETWORK_BACKOFF);
        owe("ethereum").await;
        let pass = drain_due(&pool, &mut backoff).await;
        assert_eq!((pass.ran, pass.failed), (2, vec!["matic"]));
        assert!(backoff.until.contains_key("matic") && !backoff.until.contains_key("ethereum"));
        assert_eq!(journal("ethereum").await, 0, "ethereum drained");
        // Within Polygon's backoff it is not attempted, and Ethereum drains.
        owe("ethereum").await;
        owe("matic").await;
        let started = std::time::Instant::now();
        let pass = drain_due(&pool, &mut backoff).await;
        assert_eq!((pass.ran, pass.failed.len()), (1, 0));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "Polygon waited out no lock: {:?}",
            started.elapsed()
        );
        assert_eq!((journal("ethereum").await, journal("matic").await), (0, 1));
        holder.rollback().await.unwrap();
        // Past the backoff, Polygon drains again and leaves it.
        backoff
            .until
            .insert("matic", std::time::Instant::now() - Duration::from_secs(1));
        let pass = drain_due(&pool, &mut backoff).await;
        assert_eq!((pass.ran, pass.failed.len()), (2, 0));
        assert!(backoff.until.is_empty());
        assert_eq!(journal("matic").await, 0);
    }

    /// The job named `trade-listing-legs` in `jobs`' report.
    fn drain_job(jobs: &crate::jobs::Jobs) -> crate::jobs::JobReport {
        jobs.report()
            .into_iter()
            .find(|r| r.name == "trade-listing-legs")
            .expect("the job runs")
    }

    /// Waits up to `within` for `jobs`' drain to have completed `n` passes.
    async fn passes_reach(jobs: &crate::jobs::Jobs, n: u64, within: Duration) {
        let deadline = std::time::Instant::now() + within;
        while drain_job(jobs).passes < n {
            assert!(
                std::time::Instant::now() < deadline,
                "pass {n} never completed"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Journal entries owed on `network`.
    async fn owed_on(pool: &PgPool, network: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM shop.trade_listing_dirty WHERE network = $1")
            .bind(network)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Through the job runner, with the two networks' failures five seconds
    /// apart: the failed pass is reported, then no pass completes while both
    /// wait; the first pass after Ethereum's deadline drains Ethereum alone,
    /// and Polygon drains once its own deadline arrives.
    #[tokio::test]
    async fn a_shared_outage_completes_no_pass_until_a_network_may_retry() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        // Ethereum's drain fails at once (the journal is out of reach);
        // Polygon's waits out the 5 s lock timeout on a held lock first.
        let mut holder = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('shop.trade_listing_legs:matic', 0))",
        )
        .execute(&mut *holder)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE shop.trade_listing_dirty RENAME TO trade_listing_dirty_away")
            .execute(&pool)
            .await
            .unwrap();
        let jobs = crate::jobs::Jobs::new();
        let network_backoff = Duration::from_secs(8);
        let started = std::time::Instant::now();
        // Ethereum's deadline is at least this: it fails after the start.
        let first_deadline = started + network_backoff;
        spawn_with(
            &jobs,
            pool.clone(),
            Duration::from_millis(100),
            network_backoff,
        );
        passes_reach(&jobs, 1, Duration::from_secs(20)).await;
        let error = drain_job(&jobs).last_error.unwrap_or_default();
        assert!(
            error.contains("ethereum") && error.contains("matic"),
            "both networks failed: {error}"
        );
        holder.rollback().await.unwrap();
        // While both wait, no pass completes: no success, no depth poll.
        while std::time::Instant::now() < first_deadline - Duration::from_millis(1_500) {
            let now = drain_job(&jobs);
            assert_eq!(now.passes, 1, "{:?}", now.progress);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        sqlx::query("ALTER TABLE shop.trade_listing_dirty_away RENAME TO trade_listing_dirty")
            .execute(&pool)
            .await
            .unwrap();
        for network in ["ethereum", "matic"] {
            sqlx::query(
                "INSERT INTO shop.trade_listing_dirty (network, kind, trade_id) VALUES ($1, 'trade', gen_random_uuid())",
            )
            .bind(network)
            .execute(&pool)
            .await
            .unwrap();
        }
        passes_reach(&jobs, 2, Duration::from_secs(20)).await;
        assert!(
            std::time::Instant::now() >= first_deadline,
            "pass 2 waited for Ethereum's deadline: {:?}",
            started.elapsed()
        );
        assert!(
            drain_job(&jobs)
                .progress
                .as_deref()
                .is_some_and(|p| p.starts_with("pass 2 ok")),
            "{:?}",
            drain_job(&jobs).progress
        );
        assert_eq!(
            owed_on(&pool, "ethereum").await,
            0,
            "Ethereum drained on its deadline"
        );
        assert_eq!(owed_on(&pool, "matic").await, 1, "Polygon is still waiting");
        // Ethereum keeps its cadence; Polygon drains once its deadline comes.
        let polygon_by = std::time::Instant::now() + Duration::from_secs(20);
        while owed_on(&pool, "matic").await > 0 {
            assert!(
                std::time::Instant::now() < polygon_by,
                "Polygon never drained"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(drain_job(&jobs).passes > 2, "Ethereum drained meanwhile");
        jobs.shutdown(Duration::from_secs(5)).await;
    }

    /// A pass waiting out a shared outage ends promptly when the job is
    /// cancelled, reported as failed: nothing was drained.
    #[tokio::test]
    async fn cancelling_the_shared_wait_reports_no_drain() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        drain_all(&pool).await.unwrap();
        sqlx::query("ALTER TABLE shop.trade_listing_dirty RENAME TO trade_listing_dirty_away")
            .execute(&pool)
            .await
            .unwrap();
        let jobs = crate::jobs::Jobs::new();
        let cancel = spawn_with(
            &jobs,
            pool.clone(),
            Duration::from_millis(100),
            Duration::from_secs(60),
        );
        passes_reach(&jobs, 1, Duration::from_secs(20)).await;
        // Pass 2 is waiting for the first network's deadline.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(drain_job(&jobs).passes, 1);
        cancel.cancel();
        passes_reach(&jobs, 2, Duration::from_secs(2)).await;
        let job = drain_job(&jobs);
        assert!(
            job.progress
                .as_deref()
                .is_some_and(|p| p.starts_with("pass 2 failed")),
            "{:?}",
            job.progress
        );
        assert!(
            job.last_error
                .as_deref()
                .is_some_and(|e| e.contains("nothing was drained")),
            "{:?}",
            job.last_error
        );
        jobs.shutdown(Duration::from_secs(5)).await;
    }

    /// A statement past 10,000 rows journals one `rebuild` per network it
    /// touched and no keys; one within the bound journals its keys.
    #[tokio::test]
    async fn a_bulk_statement_journals_a_rebuild_not_its_keys() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let insert = |from: i64, to: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                                           transferred_block, transferred_log, transferred_at) \
                     SELECT 'matic', '0x00000000000000000000000000000000000000c1', g, \
                            '0x00000000000000000000000000000000000000aa', 1, 1, 1, 0, 1 \
                     FROM generate_series($1::bigint, $2::bigint) g",
                )
                .bind(from)
                .bind(to)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        insert(1, 10_001).await;
        assert_eq!(
            (
                owed(&pool, "matic", "rebuild").await,
                owed(&pool, "matic", "nft").await
            ),
            (1, 0)
        );
        insert(20_000, 20_009).await;
        assert_eq!(owed(&pool, "matic", "nft").await, 10);
    }

    /// Trade entries name only the networks a drain consumes: a trade on
    /// another network journals nothing, a move out of a drained network
    /// journals the side it left, and upper-case spellings are journaled
    /// lower-case.
    #[tokio::test]
    async fn only_drained_networks_are_journaled() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let trades_owed = || async {
            sqlx::query_scalar::<_, String>(
                "SELECT DISTINCT network FROM shop.trade_listing_dirty WHERE kind = 'trade' ORDER BY 1",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let elsewhere = item_order(&pool, "POLYGON", 137, "sig-p", 10).await;
        sqlx::query("DELETE FROM shop.trade_listing_dirty")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.trades SET signer = signer WHERE id = $1")
            .bind(elsewhere)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            trades_owed().await.is_empty(),
            "no drain consumes 'polygon'"
        );
        let moved = item_order(&pool, "MATIC", 137, "sig-m", 10).await;
        sqlx::query("DELETE FROM shop.trade_listing_dirty")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.trades SET network = 'POLYGON' WHERE id = $1")
            .bind(moved)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(trades_owed().await, vec!["matic"], "the side it left");
        sqlx::query("UPDATE shop.trades SET network = 'ETHEREUM', chain_id = 1 WHERE id = $1")
            .bind(moved)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            trades_owed().await,
            vec!["ethereum", "matic"],
            "the side it entered"
        );
    }

    /// A TRUNCATE of a materialized source is refused online: a read whose
    /// snapshot predates it would lose the source rows while still seeing
    /// the copies. With the offline switch it journals a rebuild of both
    /// networks.
    #[tokio::test]
    async fn an_online_truncate_of_a_source_is_refused() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        for table in [
            "shop.trades",
            "shop.trade_assets",
            "shop.trade_assets_erc721",
            "shop.trade_assets_erc20",
            "shop.trade_assets_item",
            "shop.nft",
        ] {
            // Isolate the trade-listing guard from the overlapping Account guard.
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("SET LOCAL shop.account_listing_offline_reset = on")
                .execute(&mut *tx)
                .await
                .unwrap();
            let refused = sqlx::query(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
                .execute(&mut *tx)
                .await;
            assert!(
                refused.is_err_and(|e| e.to_string().contains("offline reset")),
                "{table}"
            );
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql("SET LOCAL shop.account_listing_offline_reset = on; SET LOCAL shop.trade_listing_offline_reset = on")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("TRUNCATE shop.trade_assets_item")
            .execute(&mut *tx)
            .await
            .unwrap();
        let rebuilds: Vec<String> = sqlx::query_scalar(
            "SELECT network FROM shop.trade_listing_dirty WHERE kind = 'rebuild' ORDER BY 1",
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(rebuilds, vec!["ethereum", "matic"]);
    }
}

#[cfg(test)]
#[path = "trade_listing_checks/verification.rs"]
mod verification;
