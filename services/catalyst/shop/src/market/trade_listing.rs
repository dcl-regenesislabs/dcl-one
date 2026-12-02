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
/// an older one.
pub const PREDICATE_VERSION: i32 = 1;

/// Past this many journal entries, a network is rebuilt (and read live
/// meanwhile). The triggers apply the same bound to one statement.
pub const REBUILD_PAST: i64 = 10_000;

/// How often the drain runs.
const DRAIN_EVERY: Duration = Duration::from_secs(1);

/// The columns the drain writes, in [`super::catalog::listing_legs_select_sql`]'s order.
const LEG_COLUMNS: &str = "trade_id, sent_asset_id, received_asset_id, network, network_key, chain_id, type, \
    signer, trade_contract, hashed_signature, created_at, expires_at, effective_since, mirrored_from, mirrored_at, \
    contract_address_sent, item_id, item_num, token_num, token_id, received_asset_type, received_contract, \
    amount_received, beneficiary, land_branch, nft_present, nft_owner, nft_transferred_block";

/// Whether reads use the listing legs (`TRADE_LISTING_LEGS_READS`, on unless
/// `false` or `0`). Off, every read is today's live `unified_trades`; the
/// drain keeps the legs either way.
pub fn reads_enabled() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("TRADE_LISTING_LEGS_READS")
            .map(|v| !matches!(v.trim(), "false" | "0"))
            .unwrap_or(true)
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

/// The read's gate, as CTE items: `trade_listing_gate` (per network, whether
/// its legs serve: built by this version for the served chain, no rebuild
/// owed, at most [`REBUILD_PAST`] entries owed) and `trade_listing_dirty_ids`
/// (the (network, trade) pairs the journal names on the networks the legs
/// serve: trade ids; the trades of journaled legs, by their current parent
/// and by the legs projected earlier; and the trades whose sent ERC-721 is a
/// journaled `shop.nft` key, now or in the legs projected earlier). Read on
/// the statement's own snapshot.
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
        trade_listing_dirty_ids AS MATERIALIZED (
            SELECT d.network, d.trade_id FROM trade_listing_owed d WHERE d.kind = 'trade'
            UNION
            SELECT d.network, a.trade_id FROM trade_listing_owed d
            JOIN shop.trade_assets a ON a.id = d.asset_id WHERE d.kind = 'asset'
            UNION
            SELECT d.network, l.trade_id FROM trade_listing_owed d
            JOIN shop.trade_listing_legs l ON l.network_key = d.network AND l.sent_asset_id = d.asset_id
            WHERE d.kind = 'asset'
            UNION
            SELECT d.network, l.trade_id FROM trade_listing_owed d
            JOIN shop.trade_listing_legs l ON l.network_key = d.network AND l.received_asset_id = d.asset_id
            WHERE d.kind = 'asset'
            UNION
            SELECT d.network, a.trade_id FROM trade_listing_owed d
            JOIN shop.trade_assets_erc721 e ON e.token_id = d.token_id::text
            JOIN shop.trade_assets a ON a.id = e.asset_id AND a.direction = 'sent'
                 AND a.contract_address = d.contract_address
            WHERE d.kind = 'nft'
            UNION
            SELECT d.network, l.trade_id FROM trade_listing_owed d
            JOIN shop.trade_listing_legs l ON l.network_key = d.network
                 AND l.contract_address_sent = d.contract_address AND l.token_num = d.token_id
            WHERE d.kind = 'nft'
        )"
    )
}

/// What one [`drain`] of a network did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drained {
    /// Nothing was owed.
    Idle,
    /// The legs were built by a newer predicate version: this drain consumed
    /// nothing.
    StoodDown,
    /// The trades the batch named were recomputed.
    Trades { entries: usize, trades: usize },
    /// The network was rebuilt.
    Rebuilt { entries: usize, legs: u64 },
}

/// Drains the journal of `net`: under the network's lock, consumes every
/// visible entry (`DELETE … RETURNING`), then, from that batch alone,
/// rebuilds the network (a `rebuild` entry, more than [`REBUILD_PAST`]
/// entries, or legs built by another version or chain) or recomputes the
/// trades the batch names (its trade ids, and the trades whose sent ERC-721
/// is one of its `shop.nft` keys), restricted to `net`. Each later statement
/// sees a snapshot no older than the batch's, so whatever the batch accounted
/// for is in the recompute; an entry committed after it stays for readers and
/// the next drain. A failure rolls the whole drain back.
pub async fn drain(pool: &PgPool, net: ChainNet) -> anyhow::Result<Drained> {
    let network = net.db_name();
    let mut tx = pool.begin().await?;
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
    // belong to its drain, which keeps every entry this one would remove.
    let built: Option<(i32, i64)> = sqlx::query_as(
        "SELECT predicate_version, served_chain_id FROM shop.trade_listing_state WHERE network = $1",
    )
    .bind(network)
    .fetch_optional(&mut *tx)
    .await?;
    if built.is_some_and(|(version, _)| version > PREDICATE_VERSION) {
        tx.rollback().await?;
        return Ok(Drained::StoodDown);
    }
    let batch = sqlx::query(
        "DELETE FROM shop.trade_listing_dirty WHERE network = $1 \
         RETURNING kind, trade_id, asset_id, contract_address, token_id::text AS token_id",
    )
    .bind(network)
    .fetch_all(&mut *tx)
    .await?;
    let mut trade_ids: Vec<Uuid> = Vec::new();
    let mut asset_ids: Vec<Uuid> = Vec::new();
    let mut contracts: Vec<String> = Vec::new();
    let mut tokens: Vec<String> = Vec::new();
    let mut rebuild_owed = false;
    for row in &batch {
        match row.try_get::<String, _>("kind")?.as_str() {
            "trade" => trade_ids.extend(row.try_get::<Option<Uuid>, _>("trade_id")?),
            "asset" => asset_ids.extend(row.try_get::<Option<Uuid>, _>("asset_id")?),
            "nft" => {
                if let (Some(c), Some(t)) = (
                    row.try_get::<Option<String>, _>("contract_address")?,
                    row.try_get::<Option<String>, _>("token_id")?,
                ) {
                    contracts.push(c);
                    tokens.push(t);
                }
            }
            _ => rebuild_owed = true,
        }
    }
    let entries = batch.len();
    let rebuild = rebuild_owed
        || i64::try_from(entries).unwrap_or(i64::MAX) > REBUILD_PAST
        || built != Some((PREDICATE_VERSION, served_chain(net)));
    let outcome = if rebuild {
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
            "INSERT INTO shop.trade_listing_state (network, predicate_version, served_chain_id, built_at) \
             VALUES ($1, $2, $3, timezone('UTC', now())) \
             ON CONFLICT (network) DO UPDATE SET predicate_version = EXCLUDED.predicate_version, \
                 served_chain_id = EXCLUDED.served_chain_id, built_at = EXCLUDED.built_at",
        )
        .bind(network)
        .bind(PREDICATE_VERSION)
        .bind(served_chain(net))
        .execute(&mut *tx)
        .await?;
        Drained::Rebuilt { entries, legs }
    } else if entries == 0 {
        Drained::Idle
    } else {
        // The batch's trades: its trade ids; its legs' trades, by current
        // parent and by the legs projected earlier; its tokens' trades, now
        // and in the legs projected earlier. All on this statement's
        // snapshot, no older than the batch's.
        let affected: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT q.id FROM ( \
                 SELECT unnest($1::uuid[]) AS id \
                 UNION ALL \
                 SELECT a.trade_id FROM shop.trade_assets a WHERE a.id = ANY($4::uuid[]) \
                 UNION ALL \
                 SELECT l.trade_id FROM shop.trade_listing_legs l \
                 WHERE l.network_key = $5 AND l.sent_asset_id = ANY($4::uuid[]) \
                 UNION ALL \
                 SELECT l.trade_id FROM shop.trade_listing_legs l \
                 WHERE l.network_key = $5 AND l.received_asset_id = ANY($4::uuid[]) \
                 UNION ALL \
                 SELECT a.trade_id FROM unnest($2::text[], $3::text[]) AS k(contract_address, token_id) \
                 JOIN shop.trade_assets_erc721 e ON e.token_id = k.token_id \
                 JOIN shop.trade_assets a ON a.id = e.asset_id AND a.direction = 'sent' \
                      AND a.contract_address = k.contract_address \
                 UNION ALL \
                 SELECT l.trade_id FROM unnest($2::text[], $3::text[]) AS k(contract_address, token_id) \
                 JOIN shop.trade_listing_legs l ON l.network_key = $5 \
                      AND l.contract_address_sent = k.contract_address AND l.token_num = k.token_id::numeric \
             ) q",
        )
        .bind(&trade_ids)
        .bind(&contracts)
        .bind(&tokens)
        .bind(&asset_ids)
        .bind(network)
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
        Drained::Trades {
            entries,
            trades: affected.len(),
        }
    };
    tx.commit().await?;
    Ok(outcome)
}

/// [`drain`] of every network, in turn.
pub async fn drain_all(pool: &PgPool) -> anyhow::Result<()> {
    for net in ChainNet::ALL {
        let drained = drain(pool, net).await?;
        if let Drained::Rebuilt { entries, legs } = drained {
            tracing::info!(
                network = net.db_name(),
                entries,
                legs,
                "trade listing legs rebuilt"
            );
        }
    }
    Ok(())
}

/// Spawns the drain as the fleet-wide job `trade-listing-legs`, every
/// [`DRAIN_EVERY`]. The job runner logs a pass that fails or panics, and the
/// next one runs on time; meanwhile the journaled trades are read live.
pub fn spawn(jobs: &crate::jobs::Jobs, pool: PgPool) {
    jobs.spawn_periodic_leased(
        "trade-listing-legs",
        crate::jobs::PeriodicCfg::every(DRAIN_EVERY),
        move |_| {
            let pool = pool.clone();
            async move { drain_all(&pool).await }
        },
    );
}

#[cfg(test)]
pub(crate) mod test_support {
    use sqlx::PgPool;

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
        let live_cte = format!(
            "unified_trades AS ({})",
            super::super::catalog::unified_trades_live_sql(
                "$1",
                "$2",
                None,
                None,
                "shop.trades t",
                "TRUE"
            )
        );
        let served_cte =
            super::super::catalog::unified_trades_cte_for_listing("$1", "$2", None, None);
        let live = rows(pool, &live_cte, now).await;
        assert_eq!(rows(pool, &served_cte, now).await, live, "before the drain");
        super::drain_all(pool).await.expect("drain");
        assert_eq!(rows(pool, &served_cte, now).await, live, "after the drain");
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

    /// A drain that finds the legs built by a newer predicate version stands
    /// down before consuming anything: every entry stays for that version's
    /// drain.
    #[tokio::test]
    async fn an_older_drain_stands_down_and_consumes_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO shop.trade_listing_state (network, predicate_version, served_chain_id, built_at) \
             VALUES ('matic', $1, 137, timezone('UTC', now()))",
        )
        .bind(PREDICATE_VERSION + 1)
        .execute(&pool)
        .await
        .unwrap();
        item_order(&pool, "matic", 137, "sig-c", 10).await;
        let owed = || async {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM shop.trade_listing_dirty WHERE network = 'matic'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let before = owed().await;
        assert!(before > 0);
        assert_eq!(
            drain(&pool, ChainNet::Matic).await.unwrap(),
            Drained::StoodDown
        );
        assert_eq!(owed().await, before);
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
            let refused = sqlx::query(sqlx::AssertSqlSafe(format!("TRUNCATE {table} CASCADE")))
                .execute(&pool)
                .await;
            assert!(
                refused.is_err_and(|e| e.to_string().contains("offline reset")),
                "{table}"
            );
        }
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL shop.trade_listing_offline_reset = 'on'")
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
