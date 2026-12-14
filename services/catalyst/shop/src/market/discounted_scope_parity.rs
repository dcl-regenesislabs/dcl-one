//! A read of discounted rows alone that names no contracts reads only the
//! open trades of the live coupons' collections (`CouponScope::Live`). Its
//! three builders ([`build_unified_items_sql`], [`build_unified_listings_sql`]
//! and [`build_shop_listings_sql`]) against their oracles over every open
//! trade, row for row and total for total on one snapshot, at one clock:
//! under every sort and a page past the first, with a live coupon, one taking
//! effect at the clock's instant, one expiring at it, one not yet effective,
//! an expired one, a live one another creator signed, a revoked one, a used
//! up one, an uncouponed collection, a MANA listing and a store row on the
//! couponed collection; with the trades read live, from the listing legs,
//! with a journaled trade beside them, and once no coupon is left.

use super::*;
use crate::market::chain_walk::ChainNet;
use crate::market::{listings, market_tests, owned_items, trade_events, trade_listing};
use chrono::NaiveDateTime;
use sqlx::PgPool;
use sqlx::postgres::PgRow;
use std::time::Duration;

/// Couponed by its creator, live.
const LIVE: &str = "0x00000000000000000000000000000000000000d1";
/// Couponed from tomorrow.
const FUTURE: &str = "0x00000000000000000000000000000000000000d2";
/// Couponed until an hour ago.
const EXPIRED: &str = "0x00000000000000000000000000000000000000d3";
/// Couponed, live, by someone other than its creator.
const FOREIGN: &str = "0x00000000000000000000000000000000000000d4";
/// No coupon.
const PLAIN: &str = "0x00000000000000000000000000000000000000d5";
/// Couponed from the clock's instant: live.
const STARTS_NOW: &str = "0x00000000000000000000000000000000000000d6";
/// Couponed until the clock's instant: not live.
const ENDS_NOW: &str = "0x00000000000000000000000000000000000000d7";
/// Couponed, live, revoked.
const REVOKED: &str = "0x00000000000000000000000000000000000000d8";
/// Couponed, live, every use spent.
const USED_UP: &str = "0x00000000000000000000000000000000000000d9";
const CREATOR: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
const OTHER: &str = "0xdddddddddddddddddddddddddddddddddddddddd";
const USD: &str = "5000000000000000000";

const QUERIES: [&str; 10] = [
    "discounted=true",
    "discounted=true&sortBy=discount",
    "discounted=true&sortBy=newest&listingType=primary",
    "discounted=true&sortBy=cheapest",
    "discounted=true&sortBy=most_expensive",
    "discounted=true&sortBy=name",
    "discounted=true&sortBy=discount&first=1&skip=1",
    "discounted=true&category=wearable",
    "discounted=true&contractAddress=0x00000000000000000000000000000000000000d1",
    "discounted=false",
];

fn pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// A creator coupon on `collection` signed by `signer`, discounting by half
/// with ten uses, effective from `since` until `until`, against the manager
/// paired with the v3 marketplace on Polygon. Answers its id.
async fn coupon(
    pool: &PgPool,
    n: u32,
    signer: &str,
    collection: &str,
    since: NaiveDateTime,
    until: NaiveDateTime,
) -> String {
    let marketplace = listings::offchain_marketplace_v3(137)
        .unwrap()
        .address
        .to_lowercase();
    let (_, _, manager) = coupon_pairings()
        .into_iter()
        .find(|(chain, m, _)| *chain == 137 && *m == marketplace)
        .unwrap();
    sqlx::query_scalar(
        "INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, coupon_address, checks, \
            discount_type, discount_ppm, root, collections, effective_since, expires_at) \
         VALUES ('MATIC', 137, lower($1), $2, $2, $2, $3, '0xc914507fe297b2dddd1232ac3a8903f1c125e794', '{\"uses\": 10}'::jsonb, 1, 500000, '0x00', \
            ARRAY[lower($4)], $5, $6) RETURNING id::text",
    )
    .bind(signer)
    .bind(format!("0x{n:064x}"))
    .bind(manager)
    .bind(collection)
    .bind(since)
    .bind(until)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The last on-chain read of the coupon `id`: `uses` spent, `revoked`.
async fn coupon_state(pool: &PgPool, id: &str, uses: i32, revoked: bool) {
    sqlx::query(
        "INSERT INTO shop.coupon_state (coupon_id, uses, revoked) VALUES ($1::uuid, $2, $3)",
    )
    .bind(id)
    .bind(uses)
    .bind(revoked)
    .execute(pool)
    .await
    .unwrap();
}

/// The fixture, with its coupons placed around `now`.
async fn seed(pool: &PgPool, now: NaiveDateTime) {
    trade_events::tests::publish_cursors(pool).await;
    owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;
    for item in ["0", "1", "2", "3"] {
        market_tests::seed_item_row(pool, LIVE, item, CREATOR).await;
    }
    let couponed = [
        FUTURE, EXPIRED, PLAIN, STARTS_NOW, ENDS_NOW, REVOKED, USED_UP,
    ];
    for contract in couponed {
        market_tests::seed_item_row(pool, contract, "0", CREATOR).await;
    }
    market_tests::seed_item_row(pool, FOREIGN, "0", OTHER).await;
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(pool)
        .await
        .unwrap();
    let listing = async |contract: &str, item: &str, price: &str| {
        market_tests::item_listing(pool, "MATIC", 137, contract, item, price).await
    };
    listing(LIVE, "0", USD).await;
    listing(LIVE, "1", USD).await;
    listing(LIVE, "1", "3000000000000000000").await;
    let mana = listing(LIVE, "2", USD).await;
    sqlx::query(
        "UPDATE shop.trade_assets SET asset_type = 1 WHERE trade_id = $1::uuid AND direction = 'received'",
    )
    .bind(&mana)
    .execute(pool)
    .await
    .unwrap();
    for contract in couponed.into_iter().chain([FOREIGN]) {
        listing(contract, "0", USD).await;
    }
    sqlx::query(
        "UPDATE shop.items SET search_is_store_minter = true, price = 2000000000000000000 \
         WHERE network = 'matic' AND contract_address = $1 AND item_id = 3",
    )
    .bind(LIVE)
    .execute(pool)
    .await
    .unwrap();
    let day = chrono::Duration::days(1);
    let hour = chrono::Duration::hours(1);
    coupon(pool, 1, CREATOR, LIVE, now - day, now + day).await;
    coupon(pool, 2, CREATOR, FUTURE, now + day, now + day + day).await;
    coupon(pool, 3, CREATOR, EXPIRED, now - day - day, now - hour).await;
    coupon(pool, 4, CREATOR, FOREIGN, now - day, now + day).await;
    coupon(pool, 5, CREATOR, STARTS_NOW, now, now + day).await;
    coupon(pool, 6, CREATOR, ENDS_NOW, now - day, now).await;
    let revoked = coupon(pool, 7, CREATOR, REVOKED, now - day, now + day).await;
    coupon_state(pool, &revoked, 0, true).await;
    let used_up = coupon(pool, 8, CREATOR, USED_UP, now - day, now + day).await;
    coupon_state(pool, &used_up, 10, false).await;
}

/// The total and the page of `b`, mapped as its route maps them.
async fn read(
    conn: &mut sqlx::PgConnection,
    b: Builder,
    map: fn(&PgRow) -> serde_json::Value,
) -> (i64, Vec<serde_json::Value>) {
    let (rows, total) = counted_page(fetch(conn, b).await.unwrap());
    (total, rows.iter().map(map).collect())
}

fn item(r: &PgRow) -> serde_json::Value {
    serde_json::to_value(map_unified_item(r)).unwrap()
}

fn listing(r: &PgRow) -> serde_json::Value {
    serde_json::to_value(map_unified_listing(r)).unwrap()
}

/// Every query on every builder at `clock`, scoped against its oracle on one
/// snapshot. Answers each case's total.
async fn compare_all(pool: &PgPool, clock: FeedClock) -> Vec<(String, i64)> {
    let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut totals = Vec::new();
    for query in QUERIES {
        let unified = parse_unified_filters(&pairs(&format!("{query}&groupBy=item")));
        let shop = parse_shop_filters(&pairs(query));
        let cases = [
            (
                "items",
                build_unified_items_sql(&unified, rate, clock),
                super::queries::build_unified_items_unscoped_sql(&unified, rate, clock),
                item as fn(&PgRow) -> serde_json::Value,
            ),
            (
                "listings",
                build_unified_listings_sql(&unified, rate, clock),
                super::queries::build_unified_listings_unscoped_sql(&unified, rate, clock),
                listing,
            ),
            (
                "shop",
                build_shop_listings_sql(&shop, clock),
                super::queries::build_shop_listings_unscoped_sql(&shop, clock),
                listing,
            ),
        ];
        let named = query.contains("contractAddress");
        for (feed, scoped, all, map) in cases {
            assert!(!all.sql.contains("unnest(c.collections)"), "{feed} {query}");
            assert_eq!(
                scoped.sql.contains("unnest(c.collections)"),
                query.starts_with("discounted=true") && !named,
                "{feed} {query}: the coupon scope applies exactly to discounted reads naming no contract"
            );
            assert_eq!(
                scoped.sql.contains("IN (SELECT unnest($"),
                named,
                "{feed} {query}: a read naming a contract keeps its bound list"
            );
            let want = read(&mut tx, all, map).await;
            let got = read(&mut tx, scoped, map).await;
            assert_eq!(got, want, "{feed} {query}");
            totals.push((format!("{feed} | {query}"), want.0));
        }
    }
    tx.rollback().await.unwrap();
    totals
}

fn total(totals: &[(String, i64)], key: &str) -> i64 {
    totals
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, n)| *n)
        .unwrap_or_else(|| panic!("no case {key}: {totals:?}"))
}

#[tokio::test]
async fn a_discounted_read_reads_the_rows_of_every_open_trade() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    // Whole milliseconds, as the coupon window stores them, so that the
    // window's ends fall exactly on the clock.
    let now = chrono::DateTime::from_timestamp_millis(chrono::Utc::now().timestamp_millis())
        .unwrap()
        .naive_utc();
    let clock = FeedClock { now, since: None };
    seed(&pool, now).await;
    // The legs are not built yet: every trade is read live.
    let live = compare_all(&pool, clock).await;
    // The live coupon discounts its creator's three USD listings on two
    // items, and the one taking effect at the clock's instant its listing;
    // nothing else is discounted.
    assert_eq!(total(&live, "items | discounted=true"), 3, "{live:?}");
    assert_eq!(total(&live, "listings | discounted=true"), 4, "{live:?}");
    assert_eq!(total(&live, "shop | discounted=true"), 4, "{live:?}");
    assert_eq!(total(&live, "items | discounted=false"), 9, "{live:?}");
    // The legs, built, read the same rows.
    trade_listing::drain_all(&pool).await.unwrap();
    assert_eq!(compare_all(&pool, clock).await, live);
    // A trade written since the drain is journaled and read live beside the
    // legs: a cheaper listing of a discounted item.
    market_tests::item_listing(&pool, "MATIC", 137, LIVE, "0", "2000000000000000000").await;
    let journaled: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.trade_listing_dirty")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(journaled > 0, "the new trade is journaled");
    let beside = compare_all(&pool, clock).await;
    assert_eq!(total(&beside, "items | discounted=true"), 3, "{beside:?}");
    assert_eq!(
        total(&beside, "listings | discounted=true"),
        5,
        "{beside:?}"
    );
    // With no coupon left, a discounted read is empty either way.
    sqlx::query("DELETE FROM shop.coupons")
        .execute(&pool)
        .await
        .unwrap();
    let none = compare_all(&pool, clock).await;
    assert_eq!(total(&none, "items | discounted=true"), 0, "{none:?}");
    assert_eq!(total(&none, "shop | discounted=true"), 0, "{none:?}");
}
