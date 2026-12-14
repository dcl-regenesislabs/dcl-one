//! The open-trade CTE ([`super::unified_trades_cte_for_listing`]) against its
//! previous build, read for read: the same rows on one fixture and one
//! snapshot, for every listing type, reads predicate and contract scope, with
//! the listing legs unbuilt and built, and with a network's verdicts stale or
//! its event log past the fold.

use super::*;
use crate::market::chain_walk::ChainNet;
use crate::market::shop::{ShopListingType, UnifiedCatalogFilters, parse_unified_filters};
use crate::market::{market_tests, owned_items, trade_events, trade_listing};
use chrono::{NaiveDateTime, Utc};
use sqlx::PgPool;
use std::time::Duration;

/// The CTE as main built it before each trade kind was read apart and the
/// cursors were read once: one reads predicate over both kinds, and the
/// listable check reading each trade's cursor. Kept verbatim as the oracle,
/// the listable check included ([`listable`]), so an edit to the builder's
/// listable check changes one side only. Both sides still share the helpers
/// the change left as they were: the venue list, the verdicts' readiness, the
/// caught-up check and the other predicates the CTE calls.
mod previous {
    use super::super::*;

    /// The listable check of trade `t` as main built it, reading its
    /// network's cursor once per trade.
    fn listable(t: &str, now_p: &str) -> String {
        let watched = crate::market::trade_events::DEPLOYMENTS
            .iter()
            .flat_map(|(chain, deployments)| {
                deployments
                    .iter()
                    .map(move |(address, _, requires_digest)| {
                        format!("({chain}::bigint, '{address}', {requires_digest})")
                    })
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "EXISTS (SELECT FROM shop.chain_cursor c
                 JOIN (VALUES {watched}) AS venue(chain_id, address, requires_digest)
                   ON venue.chain_id = c.chain_id AND venue.address = lower({t}.contract)
                 JOIN shop.trade_chain_state s ON s.trade_id = {t}.id AND s.network = c.network
                 WHERE c.indexer = 'trade_events' AND c.network = lower({t}.network)
                   AND c.chain_id = {t}.chain_id AND {ready}
                   AND s.status = 'open' AND s.digest_failed_at IS NULL
                   AND s.folded_block BETWEEN 0 AND c.folded_block
                   AND (NOT venue.requires_digest OR s.digest IS NOT NULL)
                   AND ({caught_up} OR (
                   NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block
                         AND e.hashed_signature IN ({t}.hashed_signature, s.digest)
                         AND ((e.kind = 'traded' AND e.signer = {t}.signer)
                           OR (e.kind = 'signature_cancelled' AND e.caller = {t}.signer))
                   )
                   AND NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block AND e.new_index IS NOT NULL
                         AND e.kind = 'signer_index_increased' AND e.caller = {t}.signer
                   )
                   AND NOT EXISTS (
                       SELECT FROM shop.trade_event e
                       WHERE e.network = c.network AND e.marketplace_address = venue.address
                         AND e.block_number > c.folded_block AND e.new_index IS NOT NULL
                         AND e.kind = 'contract_index_increased'
                   ))))",
            ready = crate::market::trade_events::verdicts_ready_sql("c", now_p),
            caught_up = crate::market::trade_events::caught_up_sql("c"),
        )
    }

    pub(super) fn cte(
        now_p: &str,
        since_p: &str,
        contracts_p: Option<&str>,
        listing_type: Option<crate::market::shop::ShopListingType>,
        reads: Option<&str>,
        legs: bool,
    ) -> String {
        if !legs {
            return format!(
                "unified_trades AS ({})",
                live_sql(
                    now_p,
                    since_p,
                    contracts_p,
                    listing_type,
                    "shop.trades t",
                    "TRUE",
                    reads,
                )
            );
        }
        let gate = crate::market::trade_listing::gate_ctes_sql();
        let tail = listing_nft_tail_ctes_sql();
        format!(
            "{gate}, {tail}, unified_trades AS ({legs} UNION ALL {dirty} UNION ALL {stale})",
            legs = legs_sql(now_p, since_p, contracts_p, listing_type, reads),
            dirty = live_sql(
                now_p,
                since_p,
                contracts_p,
                listing_type,
                "trade_listing_dirty_ids d JOIN shop.trades t ON t.id = d.trade_id AND lower(t.network) = d.network",
                "TRUE",
                reads,
            ),
            stale = live_sql(
                now_p,
                since_p,
                contracts_p,
                listing_type,
                "shop.trades t",
                "EXISTS (SELECT 1 FROM trade_listing_gate WHERE NOT use_table) \
                 AND lower(t.network) IN (SELECT network FROM trade_listing_gate WHERE NOT use_table)",
                reads,
            ),
        )
    }

    pub(super) fn live_sql(
        now_p: &str,
        since_p: &str,
        contracts_p: Option<&str>,
        listing_type: Option<crate::market::shop::ShopListingType>,
        trades_from: &str,
        scope: &str,
        reads: Option<&str>,
    ) -> String {
        // Two price legs can share a materialized CTE. Filter the trade kind
        // before it verifies rows that neither leg can use.
        let trade_kind = trade_kind_sql(listing_type);
        let of = contracts_p
            .map(|p| format!(" AND sent.contract_address IN (SELECT unnest({p}::text[]))"))
            .unwrap_or_default();
        let (eth, matic) = served_chains();
        let token_num = uint_or_null("sent_erc721.token_id");
        let item_num = uint_or_null("sent_item.item_id");
        format!(
            "SELECT t.id, t.type::text AS type, t.signer, t.created_at, t.expires_at, t.network, t.chain_id, t.contract AS trade_contract, \
                      sent.contract_address AS contract_address_sent, \
                      COALESCE({item_num}, div({token_num}, {shift}::numeric)) AS item_id, \
                      sent_erc721.token_id AS token_id, \
                      recv.asset_type::int4 AS received_asset_type, \
                      recv.contract_address AS received_contract, \
                      recv_erc20.amount AS amount_received, \
                      recv.beneficiary AS beneficiary \
               FROM {trades_from} \
               JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent'{of} \
               LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id \
               LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id \
               JOIN shop.trade_assets recv ON recv.trade_id = t.id AND recv.direction = 'received' AND recv.asset_type IN (1, 2) \
               JOIN shop.trade_assets_erc20 recv_erc20 ON recv_erc20.asset_id = recv.id \
               WHERE {trade_kind} AND ({scope}) \
                 AND t.expires_at > {now_p} AND t.effective_since <= {now_p}{reads} \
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
            listable = listable("t", now_p),
            backed = nft_trade_backed_sql(now_p, &token_num, eth, matic, true),
            counted = crate::market::trades::counted_sql("t.", since_p),
            item_checks = item_order_checks_sql("sent.contract_address", &item_num),
            reads = reads.map(|p| format!(" AND {p}")).unwrap_or_default(),
        )
    }

    fn legs_sql(
        now_p: &str,
        since_p: &str,
        contracts_p: Option<&str>,
        listing_type: Option<crate::market::shop::ShopListingType>,
        reads: Option<&str>,
    ) -> String {
        let trade_kind = trade_kind_sql(listing_type);
        let of = contracts_p
            .map(|p| format!(" AND l.contract_address_sent IN (SELECT unnest({p}::text[]))"))
            .unwrap_or_default();
        let (eth, matic) = served_chains();
        format!(
            "SELECT t.id, t.type, t.signer, t.created_at, t.expires_at, t.network, t.chain_id, t.trade_contract, \
                    t.contract_address_sent, t.item_id, t.token_id, t.received_asset_type, t.received_contract, \
                    t.amount_received, t.beneficiary \
               FROM (SELECT l.trade_id AS id, l.type, l.signer, l.created_at, l.expires_at, l.effective_since, \
                            l.network, l.network_key, l.chain_id, l.trade_contract AS contract, l.trade_contract, \
                            l.hashed_signature, l.mirrored_from, l.mirrored_at, l.contract_address_sent, l.item_id, \
                            l.item_num, l.token_num, l.token_id, l.received_asset_type, l.received_contract, \
                            l.amount_received, l.beneficiary, l.land_branch, l.nft_present, l.nft_owner, \
                            l.nft_transferred_block \
                     FROM shop.trade_listing_legs l \
                     WHERE l.network_key IN (SELECT network FROM trade_listing_gate WHERE use_table) \
                       AND NOT EXISTS (SELECT 1 FROM trade_listing_dirty_ids d \
                                       WHERE d.network = l.network_key AND d.trade_id = l.trade_id){of}) t \
               CROSS JOIN LATERAL (SELECT t.received_asset_type AS asset_type, t.received_contract AS contract_address) recv \
               WHERE {trade_kind} \
                 AND t.expires_at > {now_p} AND t.effective_since <= {now_p}{reads} \
                 AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations c WHERE c.target_hashed_signature = t.hashed_signature) \
                 AND {listable} \
                 AND {counted} \
                 AND {served} \
                 AND (t.type <> 'public_nft_order' OR {backed}) \
                 AND {item_checks}",
            served = served_chain_sql("t"),
            listable = listable("t", now_p),
            backed = nft_leg_backed_sql(now_p, eth, matic, true),
            counted = crate::market::trades::counted_sql("t.", since_p),
            item_checks = item_order_checks_sql("t.contract_address_sent", "t.item_num"),
            reads = reads.map(|p| format!(" AND {p}")).unwrap_or_default(),
        )
    }
    /// The reads predicate main built for `filters`, over both kinds.
    pub(super) fn reads(filters: &crate::market::shop::UnifiedCatalogFilters) -> String {
        use crate::market::shop::UnifiedSource;
        let mut reads = Vec::new();
        if filters.source.is_none_or(|s| s == UnifiedSource::Native) {
            reads.push("recv.asset_type = 2".to_string());
        }
        if filters.source.is_none_or(|s| s == UnifiedSource::Legacy) {
            reads.push(if !filters.include_legacy_secondary {
                "(recv.asset_type = 1 AND t.type = 'public_item_order')".to_string()
            } else {
                "recv.asset_type = 1".to_string()
            });
        }
        match reads.as_slice() {
            [] => "FALSE".to_string(),
            _ => format!("({})", reads.join(" OR ")),
        }
    }
}

const ITEMS: &str = "0x00000000000000000000000000000000000000a1";
const NFTS: &str = "0x00000000000000000000000000000000000000b1";
const NFTS_ETH: &str = "0x00000000000000000000000000000000000000b2";
const CREATOR: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
const STRANGER: &str = "0xdddddddddddddddddddddddddddddddddddddddd";

/// The reads of the unified feeds' filter sets.
const READS: [&str; 5] = [
    "",
    "source=native",
    "source=legacy",
    "includeLegacySecondary=true",
    "source=legacy&includeLegacySecondary=true",
];

fn filters(query: &str) -> UnifiedCatalogFilters {
    let pairs: Vec<(String, String)> = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    parse_unified_filters(&pairs)
}

/// The rows of `old` and `new` (CTE items defining `unified_trades`) at
/// `now`, on one snapshot: how many `old` holds, after asserting that
/// neither holds a row the other lacks (EXCEPT ALL keeps repeated rows).
async fn compare(pool: &PgPool, old: &str, new: &str, now: NaiveDateTime, what: &str) -> i64 {
    let query = format!(
        "WITH old_rows AS MATERIALIZED (WITH {old} SELECT * FROM unified_trades),
              new_rows AS MATERIALIZED (WITH {new} SELECT * FROM unified_trades),
              missing AS (TABLE old_rows EXCEPT ALL TABLE new_rows),
              extra AS (TABLE new_rows EXCEPT ALL TABLE old_rows)
         SELECT (SELECT count(*) FROM old_rows), (SELECT count(*) FROM missing), (SELECT count(*) FROM extra),
                (SELECT to_jsonb(m) FROM missing m LIMIT 1), (SELECT to_jsonb(e) FROM extra e LIMIT 1)"
    );
    let (rows, missing, extra, m, e): (
        i64,
        i64,
        i64,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
    ) = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(now)
        .bind(None::<NaiveDateTime>)
        .bind(vec![ITEMS.to_string(), NFTS.to_string()])
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        (missing, extra),
        (0, 0),
        "{what}: first missing {m:?}, first extra {e:?}"
    );
    rows
}

/// Every read of the CTE on `pool` at `now`, old against new, both as the
/// process builds it (listing legs as configured) and live alone, as a
/// deployment without the legs reads it. Answers the rows of each read, by
/// listing type and reads, for the plain build and no contract scope.
async fn compare_all(pool: &PgPool, now: NaiveDateTime) -> Vec<(String, i64)> {
    let legs = trade_listing::reads_enabled();
    let mut counts = Vec::new();
    for listing_type in [
        None,
        Some(ShopListingType::Primary),
        Some(ShopListingType::Secondary),
    ] {
        for reads in [None].into_iter().chain(READS.map(Some)) {
            let f = reads.map(filters);
            let old_reads = f.as_ref().map(previous::reads);
            let new_reads = f
                .as_ref()
                .map(|f| move |kind| crate::market::shop::trades_read_by(f, kind));
            let new_reads = new_reads.as_ref().map(|r| r as TradeReads);
            for contracts in [None, Some("$3")] {
                let what = format!("{listing_type:?} reads {reads:?} contracts {contracts:?}");
                let old = previous::cte(
                    "$1",
                    "$2",
                    contracts,
                    listing_type,
                    old_reads.as_deref(),
                    legs,
                );
                let new =
                    unified_trades_cte_for_listing("$1", "$2", contracts, listing_type, new_reads);
                let built = compare(pool, &old, &new, now, &format!("{what}, as built")).await;
                let old_live = previous::cte(
                    "$1",
                    "$2",
                    contracts,
                    listing_type,
                    old_reads.as_deref(),
                    false,
                );
                let new_live = format!(
                    "{}, unified_trades AS ({})",
                    trade_cursors_cte_sql("$1"),
                    unified_trades_live_sql(
                        TradeTime::Live {
                            now: "$1",
                            since: "$2",
                        },
                        contracts,
                        listing_type,
                        "shop.trades t",
                        "TRUE",
                        new_reads
                    )
                );
                let live = compare(pool, &old_live, &new_live, now, &format!("{what}, live")).await;
                assert_eq!(built, live, "{what}: the legs and the live read agree");
                if contracts.is_none() {
                    counts.push((format!("{listing_type:?} {reads:?}"), built));
                }
            }
        }
    }
    counts
}

fn count(counts: &[(String, i64)], key: &str) -> i64 {
    counts
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, n)| *n)
        .unwrap_or_else(|| panic!("no read {key}"))
}

async fn exec(pool: &PgPool, sql: &str, id: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Open item and NFT orders on both networks, paid in USD-pegged MANA and in
/// MANA, beside trades each check must leave out: expired, not yet
/// effective, sold on chain, cancelled off chain, signed by a stranger and
/// no longer backed by its NFT.
async fn seed(pool: &PgPool) {
    trade_events::tests::publish_cursors(pool).await;
    owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;
    market_tests::seed_item_row(pool, ITEMS, "1", CREATOR).await;
    market_tests::seed_item_row(pool, ITEMS, "2", CREATOR).await;
    let usd = "5000000000000000000";
    let item = async |n: &str| market_tests::item_listing(pool, "MATIC", 137, ITEMS, n, usd).await;
    let resale = async |net: &str, chain: i64, contract: &str, token: &str| -> String {
        market_tests::backed_resale(pool, net, chain, contract, token).await;
        sqlx::query_scalar(
            "SELECT t.id::text FROM shop.trades t JOIN shop.trade_assets a ON a.trade_id = t.id AND a.direction = 'sent' \
             JOIN shop.trade_assets_erc721 e ON e.asset_id = a.id WHERE a.contract_address = $1 AND e.token_id = $2",
        )
        .bind(contract)
        .bind(token)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let mana = "UPDATE shop.trade_assets SET asset_type = 1 WHERE trade_id = $1::uuid AND direction = 'received'";
    item("1").await;
    exec(pool, mana, &item("2").await).await;
    exec(pool, "UPDATE shop.trades SET expires_at = timezone('UTC', now()) - interval '1 hour' WHERE id = $1::uuid", &item("1").await).await;
    exec(pool, "UPDATE shop.trades SET effective_since = timezone('UTC', now()) + interval '1 hour' WHERE id = $1::uuid", &item("1").await).await;
    exec(
        pool,
        "UPDATE shop.trade_chain_state SET status = 'sold' WHERE trade_id = $1::uuid",
        &item("2").await,
    )
    .await;
    exec(
        pool,
        "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) \
         SELECT hashed_signature, 'signer', signer, signature FROM shop.trades WHERE id = $1::uuid",
        &item("1").await,
    )
    .await;
    exec(
        pool,
        &format!("UPDATE shop.trades SET signer = '{STRANGER}' WHERE id = $1::uuid"),
        &item("2").await,
    )
    .await;
    resale("matic", 137, NFTS, "1").await;
    exec(pool, mana, &resale("matic", 137, NFTS, "2").await).await;
    resale("ethereum", 1, NFTS_ETH, "1").await;
    exec(pool, mana, &resale("ethereum", 1, NFTS_ETH, "2").await).await;
    exec(pool, "UPDATE shop.trades SET expires_at = timezone('UTC', now()) - interval '1 hour' WHERE id = $1::uuid", &resale("matic", 137, NFTS, "3").await).await;
    resale("matic", 137, NFTS, "4").await;
    sqlx::query("UPDATE shop.nft SET owner = $1 WHERE network = 'matic' AND contract_address = $2 AND token_id = 4")
        .bind(STRANGER)
        .bind(NFTS)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_open_trades_are_the_same_rows_for_every_read() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    seed(&pool).await;
    let now = Utc::now().naive_utc();
    let counts = compare_all(&pool, now).await;
    // Both kinds and both payments reach the reads: two item orders and
    // four resales, one of each paid in MANA per network and kind.
    assert_eq!(count(&counts, "None None"), 6, "{counts:?}");
    assert_eq!(count(&counts, "Some(Primary) Some(\"\")"), 2, "{counts:?}");
    assert_eq!(count(&counts, "None Some(\"\")"), 4, "{counts:?}");
    assert_eq!(
        count(&counts, "Some(Secondary) Some(\"source=native\")"),
        2,
        "{counts:?}"
    );
    assert_eq!(
        count(&counts, "None Some(\"includeLegacySecondary=true\")"),
        6,
        "{counts:?}"
    );
    // The listing legs, built, read the same rows.
    trade_listing::drain_all(&pool).await.unwrap();
    assert_eq!(compare_all(&pool, now).await, counts);
    // Ethereum's verdicts go stale: its trades leave every read alike.
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = folded_at - interval '1 day' \
         WHERE indexer = 'trade_events' AND network = 'ethereum'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let stale = compare_all(&pool, now).await;
    assert_eq!(count(&stale, "None None"), 4, "{stale:?}");
    // Polygon's log holds a sale past the fold: the checks for such events
    // run, and the sold resale leaves every read alike.
    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, \
             hashed_signature, signer, tx_hash) \
         SELECT 'matic', 11, 0, 0, lower(t.contract), 'traded', t.signer, t.hashed_signature, t.signer, '0x01' \
         FROM shop.trades t JOIN shop.trade_assets a ON a.trade_id = t.id AND a.direction = 'sent' \
         JOIN shop.trade_assets_erc721 e ON e.asset_id = a.id WHERE a.contract_address = $1 AND e.token_id = '1'",
    )
    .bind(NFTS)
    .execute(&pool)
    .await
    .unwrap();
    let past_fold = compare_all(&pool, now).await;
    assert_eq!(count(&past_fold, "None None"), 3, "{past_fold:?}");
}
