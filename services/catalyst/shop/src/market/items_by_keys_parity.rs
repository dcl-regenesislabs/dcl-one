//! The hydration by keys ([`build_items_by_keys_sql`]) against the
//! contract-scoped oracle
//! ([`queries::build_items_by_keys_contract_scoped_sql`]), row for row on one
//! snapshot: for key sets that split a contract, name an item on one network
//! of a contract and item ID both networks list, carry malformed IDs or name
//! nothing, under the trending rail's and the suggested rail's filters,
//! before the listing legs are built, after, and with a journaled trade. And
//! the trending rounds ([`recommendations::hydrate_trending`]) on one
//! snapshot: a key whose listing ends between two rounds, from another
//! connection, does not change the answer.

use super::*;
use crate::market::chain_walk::ChainNet;
use crate::market::trending_sales::ItemKey;
use crate::market::{listings, market_tests, owned_items, trade_events, trade_listing};
use sqlx::PgPool;
use std::time::Duration;

/// Listed on both networks at item `1`, with items `0` to `3` on Polygon.
const A: &str = "0x00000000000000000000000000000000000000c1";
const B: &str = "0x00000000000000000000000000000000000000c2";
const CREATOR: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
const USD: &str = "5000000000000000000";

fn key(network: &str, contract: &str, item: &str) -> ItemKey {
    (network.into(), contract.into(), item.into())
}

fn filters(query: &str) -> UnifiedCatalogFilters {
    let pairs: Vec<(String, String)> = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    parse_unified_filters(&pairs)
}

/// The rows of `b`, mapped as the routes map them, in a total order.
async fn rows(conn: &mut sqlx::PgConnection, b: Builder) -> Vec<serde_json::Value> {
    let mut rows: Vec<serde_json::Value> = fetch(conn, b)
        .await
        .unwrap()
        .iter()
        .map(|r| serde_json::to_value(map_unified_item(r)).unwrap())
        .collect();
    rows.sort_by_key(|r| r.to_string());
    rows
}

/// An item row and its collection on Ethereum, which lists `contract` too.
async fn seed_ethereum_item(pool: &PgPool, contract: &str, item_id: &str) {
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
             total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('ethereum', lower($1), $2::numeric, 1, 'wearable_v1', $3, lower($4), 'common', 0, 10, 10, 0, '', 'Item', 'hat', 0, 0, 0, now())",
    )
    .bind(contract)
    .bind(item_id)
    .bind(format!("urn:decentraland:ethereum:collections-v1:{contract}:{item_id}"))
    .bind(CREATOR)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('ethereum', lower($1), 1, 'Item fixture', lower($2), lower($2), $3, true, true, false, ARRAY[$4], 0, 0, 0, now()) \
         ON CONFLICT (network, contract_address) DO NOTHING",
    )
    .bind(contract)
    .bind(CREATOR)
    .bind(format!("urn:decentraland:ethereum:collections-v1:{contract}"))
    .bind(listings::offchain_marketplace_v3(1).unwrap().address)
    .execute(pool)
    .await
    .unwrap();
}

async fn exec(pool: &PgPool, sql: &str, id: &str) {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Item orders on both networks, two of them for one item, one paid in
/// MANA; NFT resales on the keyed contract; a store row. Answers the item
/// order of `A`-`0` on Polygon.
async fn seed(pool: &PgPool) -> String {
    trade_events::tests::publish_cursors(pool).await;
    owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;
    for item in ["0", "1", "2", "3"] {
        market_tests::seed_item_row(pool, A, item, CREATOR).await;
    }
    market_tests::seed_item_row(pool, B, "0", CREATOR).await;
    seed_ethereum_item(pool, A, "1").await;
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(pool)
        .await
        .unwrap();
    let listing = async |network: &str, chain: i64, contract: &str, item: &str, price: &str| {
        market_tests::item_listing(pool, network, chain, contract, item, price).await
    };
    let a0 = listing("MATIC", 137, A, "0", USD).await;
    listing("MATIC", 137, A, "1", USD).await;
    listing("MATIC", 137, A, "1", "3000000000000000000").await;
    let mana = listing("MATIC", 137, A, "2", USD).await;
    exec(
        pool,
        "UPDATE shop.trade_assets SET asset_type = 1 WHERE trade_id = $1::uuid AND direction = 'received'",
        &mana,
    )
    .await;
    listing("MATIC", 137, B, "0", USD).await;
    listing("ETHEREUM", 1, A, "1", "7000000000000000000").await;
    // Resales of the keyed contract's tokens: their item is the token's high
    // bits, item 0 here.
    market_tests::backed_resale(pool, "matic", 137, A, "1").await;
    market_tests::backed_resale(pool, "matic", 137, A, "2").await;
    // A store row, priced in MANA.
    sqlx::query(
        "UPDATE shop.items SET search_is_store_minter = true, price = 2000000000000000000 \
         WHERE network = 'matic' AND contract_address = $1 AND item_id = 3",
    )
    .bind(A)
    .execute(pool)
    .await
    .unwrap();
    a0
}

/// Every key set under every filter, the keyed build against the oracle on
/// one snapshot. Answers the oracle's row count per case.
async fn compare_all(pool: &PgPool) -> Vec<(String, usize)> {
    let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let clock = FeedClock::unbounded();
    let all = vec![
        key("matic", A, "0"),
        key("matic", A, "1"),
        key("matic", A, "2"),
        key("matic", A, "3"),
        key("matic", B, "0"),
        key("ethereum", A, "1"),
    ];
    let key_sets: [(&str, Vec<ItemKey>); 6] = [
        ("all", all),
        (
            "polygon A-1, listed on Ethereum too",
            vec![key("matic", A, "1")],
        ),
        (
            "ethereum A-1, listed on Polygon too",
            vec![key("ethereum", A, "1")],
        ),
        ("A-0 and its resales", vec![key("matic", A, "0")]),
        (
            "malformed beside B-0",
            vec![
                key("matic", A, "01"),
                key("matic", A, "x"),
                key("matic", B, "0"),
            ],
        ),
        ("unlisted", vec![key("matic", A, "9")]),
    ];
    let queries = [
        "",
        "includeSocialEmotes=false",
        "listingType=primary&includeSocialEmotes=false",
        "listingType=secondary",
        "category=wearable&includeSocialEmotes=false",
        "includeLegacySecondary=true",
    ];
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut counts = Vec::new();
    for (what, keys) in &key_sets {
        for query in queries {
            let f = filters(query);
            let old = rows(
                &mut tx,
                super::queries::build_items_by_keys_contract_scoped_sql(keys, &f, rate, clock),
            )
            .await;
            let new = rows(&mut tx, build_items_by_keys_sql(keys, &f, rate, clock)).await;
            assert_eq!(new, old, "{what}, filters {query:?}");
            counts.push((format!("{what} | {query}"), old.len()));
        }
    }
    tx.rollback().await.unwrap();
    counts
}

fn count(counts: &[(String, usize)], key: &str) -> usize {
    counts
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, n)| *n)
        .unwrap_or_else(|| panic!("no case {key}: {counts:?}"))
}

#[tokio::test]
async fn the_keyed_hydration_reads_the_rows_of_the_contract_scoped_one() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    seed(&pool).await;
    // The legs are not built yet: every trade is read live.
    let live = compare_all(&pool).await;
    // The fixture reaches the reads: every key set's listed items, the
    // resales through the secondary read, none for the unlisted key.
    assert!(count(&live, "all | ") >= 5, "{live:?}");
    assert_eq!(count(&live, "polygon A-1, listed on Ethereum too | "), 1);
    assert_eq!(count(&live, "ethereum A-1, listed on Polygon too | "), 1);
    assert_eq!(
        count(&live, "A-0 and its resales | listingType=secondary"),
        1
    );
    assert_eq!(count(&live, "malformed beside B-0 | "), 1);
    assert_eq!(count(&live, "unlisted | "), 0);
    // The legs, built, read the same rows.
    trade_listing::drain_all(&pool).await.unwrap();
    assert_eq!(compare_all(&pool).await, live);
    // A trade written since the drain is journaled and read live beside the
    // legs.
    market_tests::item_listing(&pool, "MATIC", 137, A, "3", USD).await;
    let journaled = compare_all(&pool).await;
    assert_eq!(compare_all(&pool).await, journaled);
}

/// [`build_items_by_keys_sql`] on `tx`; before the second batch, the trade
/// `ends` expires from another connection.
struct EndsBetweenRounds<'a> {
    tx: &'a mut sqlx::Transaction<'static, sqlx::Postgres>,
    pool: &'a PgPool,
    ends: &'a str,
    filters: &'a UnifiedCatalogFilters,
    rate: ManaUsdRate,
    clock: FeedClock,
    calls: usize,
}

impl super::recommendations::HydrateKeys for EndsBetweenRounds<'_> {
    type Error = ApiError;

    async fn hydrate(&mut self, keys: Vec<ItemKey>) -> Result<Vec<UnifiedItem>, ApiError> {
        self.calls += 1;
        if self.calls == 2 {
            exec(
                self.pool,
                "UPDATE shop.trades SET expires_at = timezone('UTC', now()) - interval '1 hour' WHERE id = $1::uuid",
                self.ends,
            )
            .await;
        }
        let rows = fetch(
            self.tx,
            build_items_by_keys_sql(&keys, self.filters, self.rate, self.clock),
        )
        .await?;
        Ok(rows.iter().map(map_unified_item).collect())
    }
}

/// The rounds hydrate on one snapshot: the key the second round finds,
/// whose listing ends between the rounds from another connection, is still
/// the answer, as hydrating every key on that snapshot gives.
#[tokio::test]
async fn the_trending_rounds_read_one_snapshot() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let a0 = seed(&pool).await;
    let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let clock = FeedClock::unbounded();
    let f = filters("listingType=primary&includeSocialEmotes=false");
    // The two best sellers are not listed, and the first round's volume
    // picks pass over A-0, so a page of one needs a second round, which
    // reaches A-0.
    let signal = |sales: i64, volume: u128| SaleSignal { sales, volume };
    let signals: HashMap<ItemKey, SaleSignal> = [
        (key("matic", A, "7"), signal(10, 1)),
        (key("matic", A, "8"), signal(9, 1)),
        (key("matic", A, "0"), signal(8, 1)),
        (key("matic", A, "1"), signal(7, 5)),
        (key("matic", A, "2"), signal(6, 4)),
        (key("matic", B, "0"), signal(5, 3)),
        (key("ethereum", A, "1"), signal(4, 2)),
    ]
    .into();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    let all: Vec<ItemKey> = signals.keys().cloned().collect();
    let every_key: Vec<UnifiedItem> =
        fetch(&mut tx, build_items_by_keys_sql(&all, &f, rate, clock))
            .await
            .unwrap()
            .iter()
            .map(map_unified_item)
            .collect();
    let expected = rank_trending(every_key, &signals, 1);
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].item.contract_address, A);
    assert_eq!(expected[0].item.item_id.as_deref(), Some("0"));
    let mut hydrator = EndsBetweenRounds {
        tx: &mut tx,
        pool: &pool,
        ends: &a0,
        filters: &f,
        rate,
        clock,
        calls: 0,
    };
    let ranked = super::recommendations::hydrate_trending(&signals, 1, &mut hydrator)
        .await
        .unwrap();
    let calls = hydrator.calls;
    assert!(calls >= 2, "the page took a second round: {calls}");
    let ranked = rank_trending(ranked, &signals, 1);
    let ids = |r: &[TrendingItem]| {
        r.iter()
            .map(|t| {
                (
                    t.item.network,
                    t.item.contract_address.clone(),
                    t.item.item_id.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&ranked), ids(&expected));
    tx.rollback().await.unwrap();
    // A read after the change no longer finds A-0.
    let mut conn = pool.acquire().await.unwrap();
    let now = fetch(
        &mut conn,
        build_items_by_keys_sql(&[key("matic", A, "0")], &f, rate, FeedClock::unbounded()),
    )
    .await
    .unwrap();
    assert!(now.is_empty(), "the listing ended");
}
