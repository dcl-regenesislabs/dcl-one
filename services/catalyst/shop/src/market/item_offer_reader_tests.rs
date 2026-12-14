//! The grouped read on the stored item offers: its gate (`item_offer::gate`)
//! and the statement the gate lets it take
//! (`build_unified_items_offers_sql`). Every request's page and total equal
//! today's statement's, legs on, and the legs-free oracle's, on one
//! snapshot, whatever the gate decided.

use super::*;
use crate::market::item_offer::{Gate, LiveReason, ReadPath, WinnersPath};

/// The items grid's requests (`/v3/catalog/items`): the price sorts on sale
/// or not, the default pages, the credit and MANA price ranges (the MANA
/// ones read live), sold out, a category, a search, a creator and one item.
fn grid_requests() -> Vec<String> {
    let mut requests = Vec::new();
    for page in ["first=48", "first=2&skip=2"] {
        for sort in ["newest", "cheapest", "most_expensive", "name"] {
            for status in ["", "&isOnSale=false", "&isOnSale=true"] {
                requests.push(format!("{page}&sortBy={sort}{status}"));
            }
        }
    }
    requests.extend(
        [
            "first=48&minPriceCredits=1",
            "first=48&maxPriceCredits=10&sortBy=cheapest",
            "first=48&minPrice=1",
            "first=48&maxPrice=5000000000000000000&sortBy=cheapest",
            "first=48&isSoldOut=true",
            "first=48&isSoldOut=true&isOnSale=false",
            "first=48&category=emote&sortBy=cheapest",
            "first=48&search=Item",
            "first=3&search=Item&sortBy=cheapest",
        ]
        .map(str::to_owned),
    );
    requests.push(format!("first=48&creator={CREATOR}&sortBy=cheapest"));
    requests.push(format!("contractAddress={POLY}&itemId=5&sortBy=cheapest"));
    requests
}

/// The offers' winners read `shop.item_offer` once and leave out the keys
/// the gate takes live through a hashed subplan, in the plan made for the
/// keys and in the generic one a named statement takes (prepared with
/// sqlx's types, explained with NULLs: a generic plan reads no value).
async fn winners_leave_out_the_live_keys(
    tx: &mut sqlx::PgConnection,
    label: &str,
    live: &[(String, String, String)],
    feed: FeedClock,
) {
    use crate::market::items;
    use sqlx::Arguments;
    let built = || items::item_winners_offers_query_for_tests("0.5", feed.now, feed.since, live);
    let (sql, args) = built();
    let custom: Value = sqlx::query_scalar_with(
        sqlx::AssertSqlSafe(format!("EXPLAIN (FORMAT JSON) {sql}")),
        args,
    )
    .persistent(false)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let (_, args) = built();
    let params = args.len();
    sqlx::query_with(sqlx::AssertSqlSafe(sql.clone()), args)
        .persistent(true)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let name: String =
        sqlx::query_scalar("SELECT name FROM pg_prepared_statements WHERE statement = $1")
            .bind(&sql)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    sqlx::raw_sql("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *tx)
        .await
        .unwrap();
    let generic: Value = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) EXECUTE {name}({})",
        vec!["NULL"; params].join(", ")
    )))
    .fetch_one(&mut *tx)
    .await
    .unwrap()
    .get(0);
    sqlx::raw_sql("SET LOCAL plan_cache_mode = auto")
        .execute(&mut *tx)
        .await
        .unwrap();
    for (mode, plan) in [("custom", custom), ("generic", generic)] {
        let mut scans = Vec::new();
        offer_scans(&plan[0]["Plan"], &mut scans);
        assert_eq!(
            scans.len(),
            1,
            "{label}, {mode}: one read of the offers: {plan:#}"
        );
        let filter = scans[0]["Filter"].as_str().unwrap_or_default();
        assert!(
            filter.contains("hashed SubPlan"),
            "{label}, {mode}: the live keys left out by a hashed subplan: {plan:#}"
        );
    }
}

/// Every node of `plan` that reads `shop.item_offer`.
fn offer_scans(plan: &Value, out: &mut Vec<Value>) {
    if plan["Relation Name"] == "item_offer" {
        out.push(plan.clone());
    }
    for child in plan["Plans"].as_array().into_iter().flatten() {
        offer_scans(child, out);
    }
}

/// An items grid page's rows, each as its columns' raw bytes.
type GridRows = Vec<Vec<(String, Option<Vec<u8>>)>>;

/// [`GridRows`] of `rows`.
fn grid_rows(rows: &[sqlx::postgres::PgRow]) -> GridRows {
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

/// One request of the grouped read per sort, filter and page.
fn requests() -> Vec<String> {
    let mut requests: Vec<String> = [
        "",
        "sortBy=newest",
        "sortBy=cheapest",
        "sortBy=most_expensive",
        "sortBy=name",
        "sortBy=discount",
        "sortBy=relevance&search=item",
        "search=Item 3",
        "first=2",
        "first=2&skip=2",
        "sortBy=cheapest&first=3&skip=3",
        "first=1&skip=40",
        "source=native",
        "source=legacy",
        "listingType=primary",
        "listingType=secondary",
        "rarity=common",
        "rarity=epic",
        "category=wearable",
        "category=emote",
        "wearableCategory=hat",
        "wearableGender=male",
        "wearableGender=female",
        "isSmart=true",
        "includeSocialEmotes=false",
        "emotePlayMode=loop",
        "emoteHasSound=true",
        "minPriceCredits=30",
        "maxPriceCredits=45",
        "minPriceCredits=10&maxPriceCredits=90&sortBy=most_expensive",
        "discounted=true",
        "discounted=false",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    requests.extend([
        format!("contractAddress={POLY}"),
        format!("contractAddress={BOTH}"),
        format!("items={POLY}-0,{ETH}-0"),
        format!("items={BOTH}-0"),
        format!("creator={CREATOR}"),
        format!("creator={OTHER}"),
    ]);
    requests
}

fn pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap();
            (k.to_string(), v.to_string())
        })
        .collect()
}

/// A grouped read's page, as wire JSON, and its total.
async fn page(conn: &mut sqlx::PgConnection, b: Builder) -> (Vec<Value>, i64) {
    let (rows, total) = counted_page(fetch(conn, b).await.unwrap());
    (
        rows.iter()
            .map(|r| serde_json::to_value(map_unified_item(r)).unwrap())
            .collect(),
        total,
    )
}

/// The key a gate takes live.
fn live_key(network: &str, contract: &str, item: i64) -> (String, String, String) {
    (network.to_string(), contract.to_string(), item.to_string())
}

impl Fx {
    /// The feed clock at `at`, mirrored trades counted from two hours
    /// before the fixture's clock.
    fn feed(&self, at: i64) -> FeedClock {
        FeedClock {
            now: clock(at),
            since: Some(clock(self.now - 120 * MINUTE)),
        }
    }

    /// On one snapshot read at `at`: the gate, then every request through
    /// the gated read when the gate serves it, today's statement and the
    /// legs-free oracle, which agree on the page and the total. Answers the
    /// gate and the default request's page.
    async fn read_parity_at(&self, label: &str, at: i64) -> (Gate, Vec<Value>) {
        let mut tx = self.snapshot().await;
        let feed = self.feed(at);
        let gate = item_offer::gate(&mut tx, feed.now).await.unwrap();
        let first = self.requests_agree(&mut tx, label, &gate, feed).await;
        (gate, first)
    }

    async fn read_parity(&self, label: &str) -> (Gate, Vec<Value>) {
        self.read_parity_at(label, self.now).await
    }

    /// Every request on `tx` at `feed`: the gated read under `gate` (when
    /// it serves), today's statement and the legs-free oracle agree.
    async fn requests_agree(
        &self,
        tx: &mut sqlx::PgConnection,
        label: &str,
        gate: &Gate,
        feed: FeedClock,
    ) -> Vec<Value> {
        let mut first = Vec::new();
        for query in requests() {
            let f = parse_unified_filters(&pairs(&query));
            let today = page(tx, build_unified_items_sql(&f, rate(), feed)).await;
            let oracle = page(
                tx,
                super::super::queries::build_unified_items_live_sql(&f, rate(), feed),
            )
            .await;
            assert_eq!(
                today, oracle,
                "{label}: today's read and the oracle on `{query}`"
            );
            if let Gate::Serve { live } = gate {
                let b = build_unified_items_offers_sql(&f, rate(), feed, live)
                    .expect("a read of no legacy resales");
                let got = page(tx, b).await;
                assert_eq!(
                    got, today,
                    "{label}: the gated read on `{query}`, live {live:?}"
                );
            }
            if query.is_empty() {
                first = today.0;
            }
        }
        self.grid_agrees(tx, label, gate, feed).await;
        first
    }

    /// The items grid (`/v3/catalog/items`) on `tx` at `feed`, under
    /// `gate`: every request through the route's read (the winners from the
    /// offers when the gate serves, the page's rows read again by key) and
    /// today's per-item lookup agree, page and total. Under a gate that
    /// serves, the offers' winners are the live winners less those of
    /// sold-out items the gate doesn't take live: the offers hold no order
    /// of a sold-out item.
    async fn grid_agrees(
        &self,
        tx: &mut sqlx::PgConnection,
        label: &str,
        gate: &Gate,
        feed: FeedClock,
    ) {
        use crate::market::items;
        let served = items::ServedItems::mainnets();
        let rate = "0.5";
        for query in grid_requests() {
            let pairs = pairs(&query);
            let f = items::parse_filters(&pairs).unwrap();
            let catalog = items::parse_catalog_items_params(&pairs);
            let expected = {
                let (sql, args) = items::build_items_query(
                    &f,
                    &served,
                    Some(rate),
                    Some(&catalog),
                    feed.now,
                    feed.since,
                    false,
                );
                let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_all(&mut *tx)
                    .await
                    .unwrap();
                let (sql, args) = items::build_items_query(
                    &f,
                    &served,
                    Some(rate),
                    Some(&catalog),
                    feed.now,
                    feed.since,
                    true,
                );
                let total: i64 = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap()
                    .get("count");
                (grid_rows(&rows), total)
            };
            let (rows, total) = items::items_rows(
                tx,
                &f,
                &served,
                Some(rate),
                Some(&catalog),
                feed.now,
                feed.since,
            )
            .await
            .unwrap();
            let got = (grid_rows(&rows), total);
            // The grid orders by its sort, then the contract and the item id,
            // and breaks no tie across networks (`BOTH`'s twins): the two
            // forms may order such a pair either way. So the order is
            // compared without the network, and the rows as a set.
            let order = |rows: &GridRows| {
                rows.iter()
                    .map(|row| {
                        row.iter()
                            .filter(|(name, _)| name == "contract_address" || name == "item_id")
                            .cloned()
                            .collect::<Vec<_>>()
                    })
                    .collect::<Vec<_>>()
            };
            let what = format!("{label}: the items grid on `{query}`, gate {gate:?}");
            assert_eq!(got.1, expected.1, "{what}: the total");
            assert_eq!(order(&got.0), order(&expected.0), "{what}: the order");
            // At a window's edge either twin can be the one in the page: a
            // twin row is compared by its key alone, every other row whole.
            let twin = BOTH.to_string().into_bytes();
            let rows = |rows: &GridRows| {
                let mut out: GridRows = rows
                    .iter()
                    .map(|row| {
                        let is_twin = row.iter().any(|(name, value)| {
                            name == "contract_address" && value.as_deref() == Some(twin.as_slice())
                        });
                        if is_twin {
                            row.iter()
                                .filter(|(name, _)| name == "contract_address" || name == "item_id")
                                .cloned()
                                .collect()
                        } else {
                            row.clone()
                        }
                    })
                    .collect();
                out.sort();
                out
            };
            assert_eq!(rows(&got.0), rows(&expected.0), "{what}: the rows");
        }
        if let Gate::Serve { live } = gate {
            let all = items::read_item_winners(&mut *tx, rate, feed.now, feed.since)
                .await
                .unwrap()
                .rows();
            let stored =
                items::read_item_winners_offers(&mut *tx, rate, feed.now, feed.since, live)
                    .await
                    .unwrap()
                    .rows();
            let sold_out: Vec<(String, String, String)> = sqlx::query_as(
                "SELECT network, contract_address, item_id::text FROM shop.items WHERE available = 0",
            )
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            let listed: Vec<(String, String, String)> =
                sqlx::query_as("SELECT network, contract_address, item_id::text FROM shop.items")
                    .fetch_all(&mut *tx)
                    .await
                    .unwrap();
            let key = |row: &Vec<Option<String>>| {
                (
                    row[0].clone().unwrap().to_lowercase(),
                    row[1].clone().unwrap(),
                    row[2].clone().unwrap(),
                )
            };
            // A key the gate takes live is read as the live winners read it,
            // sold out or not.
            let expected: Vec<_> = all
                .into_iter()
                .filter(|row| {
                    listed.contains(&key(row))
                        && (!sold_out.contains(&key(row)) || live.contains(&key(row)))
                })
                .collect();
            assert_eq!(
                stored, expected,
                "{label}: the offers' winners, live {live:?}"
            );
            if !live.is_empty() {
                winners_leave_out_the_live_keys(tx, label, live, feed).await;
            }
        }
    }

    async fn served(&self, label: &str, live: Vec<(String, String, String)>) -> Vec<Value> {
        let (gate, first) = self.read_parity(label).await;
        assert_eq!(gate, Gate::Serve { live }, "{label}");
        first
    }

    async fn sent_live(&self, label: &str, reason: &str) {
        let (gate, _) = self.read_parity(label).await;
        let named = match &gate {
            Gate::Live(reason) => Some(reason.label()),
            Gate::Serve { .. } => None,
        };
        assert_eq!(named, Some(reason), "{label}: {gate:?}");
    }

    async fn rename(&self, network: &str, contract: &str, item: i64, name: &str) {
        self.sql(&format!(
            "UPDATE shop.items SET name = '{name}' \
             WHERE network = '{network}' AND contract_address = '{contract}' AND item_id = {item}"
        ))
        .await;
    }
}

/// The catalogue of the item offers' oracle test, with an epic, a smart
/// wearable, a female wearable, a looping emote with sound, two mirrored
/// trades on either side of the trades floor, an open verdict folded at
/// block 8, and the creator's coupon on POLY. Answers the MANA item order, the backed Polygon NFT order's
/// token and the Ethereum NFT order.
async fn seed(fx: &Fx) -> (Trade, String, Trade) {
    for i in 0..8 {
        fx.item("matic", POLY, i, CREATOR, true).await;
    }
    fx.item("matic", UNAPPROVED, 0, CREATOR, false).await;
    fx.item("matic", BOTH, 0, CREATOR, true).await;
    fx.item("ethereum", BOTH, 0, CREATOR, true).await;
    fx.item("ethereum", ETH, 0, CREATOR, true).await;
    fx.item("ethereum", ETH, 1, CREATOR, true).await;
    let poly =
        |i: i64| format!("network = 'matic' AND contract_address = '{POLY}' AND item_id = {i}");
    fx.sql(&format!(
        "UPDATE shop.items SET rarity = 'epic' WHERE {}",
        poly(4)
    ))
    .await;
    fx.sql(&format!(
        "UPDATE shop.items SET item_type = 'smart_wearable_v1' WHERE {}",
        poly(3)
    ))
    .await;
    fx.sql(&format!(
        "UPDATE shop.items SET body_shapes = ARRAY['BaseFemale'] WHERE {}",
        poly(2)
    ))
    .await;
    fx.sql(&format!(
        "UPDATE shop.items SET item_type = 'emote_v1', category = 'dance', body_shapes = '{{}}', \
                emote_loop = true, emote_has_sound = true WHERE {}",
        poly(6)
    ))
    .await;

    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, "3000000000000000000")
        .await;
    let mana = fx
        .item_order("matic", POLY, 1, CREATOR, 1, "8000000000000000000")
        .await;
    // Sold out, never listed by the item's mirror, and with a beneficiary
    // of its own: a grid row reads its open order's trade, beneficiary and
    // first listing, which the offers don't hold.
    fx.sql(&format!(
        "UPDATE shop.items SET available = 0, first_listed_at = NULL, beneficiary = '{OTHER}' WHERE {}",
        poly(5)
    ))
    .await;
    fx.item_order("matic", POLY, 5, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 6, OTHER, 2, USD).await;
    let late = fx
        .item_order("matic", POLY, 6, CREATOR, 2, "6000000000000000000")
        .await;
    // Its open verdict folded at block 8, within the cursor's 10.
    fx.sql(&format!(
        "UPDATE shop.trade_chain_state SET folded_block = 8 WHERE trade_id = '{}'",
        late.id
    ))
    .await;
    fx.item_order_at(
        "matic",
        POLY,
        0,
        CREATOR,
        2,
        "4000000000000000000",
        -5 * MINUTE,
        -24 * 60 * MINUTE,
    )
    .await;
    fx.item_order_at(
        "matic",
        POLY,
        1,
        CREATOR,
        2,
        "4000000000000000000",
        30_000,
        -24 * 60 * MINUTE,
    )
    .await;
    fx.item_order_at(
        "matic",
        POLY,
        7,
        CREATOR,
        2,
        "4000000000000000000",
        30 * 24 * 60 * MINUTE,
        30_000,
    )
    .await;
    fx.item_order("matic", UNAPPROVED, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", BOTH, 0, CREATOR, 2, USD).await;
    fx.item_order("ethereum", BOTH, 0, CREATOR, 2, "7000000000000000000")
        .await;
    fx.item_order("ethereum", ETH, 0, CREATOR, 2, USD).await;
    let fresh = fx
        .item_order("matic", POLY, 4, CREATOR, 2, "2500000000000000000")
        .await;
    let stale = fx
        .item_order("ethereum", ETH, 1, CREATOR, 2, "1500000000000000000")
        .await;
    for (t, ago) in [(&fresh, 60), (&stale, 180)] {
        fx.sql(&format!(
            "UPDATE shop.trades SET mirrored_from = 'https://trades.example', mirrored_at = '{}' WHERE id = '{}'",
            clock(fx.now - ago * MINUTE),
            t.id
        ))
        .await;
    }

    let held = fx.token(3, 1).await;
    fx.own_nft("matic", POLY, &held, HOLDER).await;
    fx.nft_order("matic", POLY, &held, HOLDER, 2, "2000000000000000000")
        .await;
    let unbacked = fx.token(3, 2).await;
    fx.own_nft("matic", POLY, &unbacked, OTHER).await;
    fx.nft_order("matic", POLY, &unbacked, HOLDER, 2, "2000000000000000000")
        .await;
    let resold = fx.token(4, 1).await;
    fx.own_nft("matic", POLY, &resold, HOLDER).await;
    fx.nft_order("matic", POLY, &resold, HOLDER, 1, "2000000000000000000")
        .await;
    let eth_token = fx.token(1, 1).await;
    fx.own_nft("ethereum", ETH, &eth_token, HOLDER).await;
    let eth_nft = fx
        .nft_order(
            "ethereum",
            ETH,
            &eth_token,
            HOLDER,
            2,
            "9000000000000000000",
        )
        .await;

    fx.in_store(POLY, 2, "1000000000000000000").await;
    fx.in_store(POLY, 0, "6000000000000000000").await;

    // The creator's coupon on POLY: half off, ten uses, three spent.
    let marketplace = listings::offchain_marketplace_v3(137)
        .unwrap()
        .address
        .to_lowercase();
    let (_, _, manager) = coupon_pairings()
        .into_iter()
        .find(|(chain, m, _)| *chain == 137 && *m == marketplace)
        .unwrap();
    fx.sql(&format!(
        "WITH c AS (INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, \
             coupon_address, checks, discount_type, discount_ppm, root, collections, effective_since, expires_at) \
           VALUES ('MATIC', 137, lower('{CREATOR}'), '0x01', '0x01', '0x01', '{manager}', '0xc914507fe297b2dddd1232ac3a8903f1c125e794', \
             '{{\"uses\": 10}}'::jsonb, 1, 500000, '0x00', ARRAY['{POLY}'], '{}', '{}') RETURNING id) \
         INSERT INTO shop.coupon_state (coupon_id, uses, revoked) SELECT id, 3, false FROM c",
        clock(fx.now - 24 * 60 * MINUTE),
        clock(fx.now + 24 * 60 * MINUTE),
    ))
    .await;
    (mana, held, eth_nft)
}

/// The gated read is today's on both networks, for every sort, filter and
/// page: on the offers alone after a refresh; with the keys that changed
/// since read live, through the item journal and through the legs journal,
/// drained or not; and today's statement itself whenever a clause fails,
/// each clause by its own cause.
#[tokio::test]
async fn the_gated_read_is_todays_read() {
    let Some(fx) = Fx::new("itemofferreader").await else {
        return;
    };
    let (mana, held, eth_nft) = seed(&fx).await;
    fx.sent_live("before any refresh", "state").await;

    fx.settle().await;
    let rows = fx.served("settled", vec![]).await;
    assert!(rows.len() >= 8, "{rows:#?}");
    for network in ["ETHEREUM", "MATIC"] {
        assert!(
            rows.iter().any(|r| r["network"] == network),
            "{network}: {rows:#?}"
        );
    }

    // Later clocks: trades expiring and taking effect within the minute, and
    // a trade-events cursor no longer published after thirty.
    for (label, later) in [("a minute later", MINUTE), ("unpublished", 31 * MINUTE)] {
        let (gate, _) = fx.read_parity_at(label, fx.now + later).await;
        assert_eq!(gate, Gate::Serve { live: vec![] }, "{label}");
    }
    // A cursor folded back below a stored verdict.
    let fold = |block: i64| {
        format!(
            "UPDATE shop.chain_cursor SET folded_block = {block} WHERE indexer = 'trade_events' AND network = 'matic'"
        )
    };
    fx.sql(&fold(7)).await;
    fx.served("a verdict past the cursor", vec![]).await;
    fx.sql(&fold(10)).await;

    // An item's change, journaled and not refreshed: its key reads live.
    fx.rename("matic", POLY, 0, "Renamed").await;
    fx.served("renamed", vec![live_key("matic", POLY, 0)]).await;
    // The same item sold out after its offers were decided: its open orders
    // are read live until the refresh re-decides it, and then not stored.
    fx.sql(&format!(
        "UPDATE shop.items SET available = 0, first_listed_at = NULL, beneficiary = '{OTHER}' \
         WHERE network = 'matic' AND contract_address = '{POLY}' AND item_id = 0"
    ))
    .await;
    fx.served("renamed, sold out", vec![live_key("matic", POLY, 0)])
        .await;

    // A new listing, on the legs journal before the drain and on the item
    // journal after it.
    fx.item_order("matic", POLY, 2, CREATOR, 2, USD).await;
    let both = vec![live_key("matic", POLY, 0), live_key("matic", POLY, 2)];
    fx.served("listed, not drained", both.clone()).await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    fx.served("listed, drained", both).await;
    fx.refresh().await;
    fx.served("refreshed", vec![]).await;

    // A verdict, a token changing hands, an Ethereum listing.
    fx.sql(&format!(
        "UPDATE shop.trade_chain_state SET status = 'sold', folded_block = 5 WHERE trade_id = '{}'",
        eth_nft.id
    ))
    .await;
    fx.served("sold verdict", vec![live_key("ethereum", ETH, 1)])
        .await;
    fx.own_nft("matic", POLY, &held, OTHER).await;
    fx.item_order("ethereum", ETH, 0, CREATOR, 1, USD).await;
    fx.served(
        "token changed hands, Ethereum listing",
        vec![
            live_key("ethereum", ETH, 0),
            live_key("ethereum", ETH, 1),
            live_key("matic", POLY, 3),
        ],
    )
    .await;
    fx.settle().await;
    fx.served("settled again", vec![]).await;

    // A stored offer's trade deleted: only the stored offer names its key.
    fx.sql(&format!(
        "DELETE FROM shop.trades WHERE id = (SELECT o.trade_id FROM shop.item_offer o \
         WHERE o.network_key = 'ethereum' AND o.contract_address = '{ETH}' AND o.item_id = 0 \
           AND o.acquisition = 'trade' ORDER BY o.trade_id LIMIT 1)"
    ))
    .await;
    fx.served("a trade deleted", vec![live_key("ethereum", ETH, 0)])
        .await;
    fx.settle().await;

    // A token of an item with more open accepted legs than a mapping reads:
    // the item is owed (E3).
    for _ in 0..8 {
        fx.item_order("matic", BOTH, 0, CREATOR, 2, USD).await;
    }
    fx.settle().await;
    let token = fx.token(0, 1).await;
    fx.own_nft("matic", BOTH, &token, HOLDER).await;
    fx.served(
        "a token of a crowded item",
        vec![live_key("matic", BOTH, 0)],
    )
    .await;
    fx.settle().await;

    // More keys than a read takes live.
    for i in 0..5 {
        fx.rename("matic", POLY, i, "Five").await;
    }
    fx.sent_live("five keys", "over_keys").await;
    fx.settle().await;

    // More entries than a read resolves.
    for i in 0..8 {
        fx.rename("matic", POLY, i, "Nine").await;
    }
    fx.rename("ethereum", ETH, 0, "Nine").await;
    fx.sent_live("nine entries", "over_journal").await;
    fx.settle().await;

    // One key with more open accepted legs than a read takes live.
    for _ in 0..17 {
        fx.item_order("matic", POLY, 7, CREATOR, 2, USD).await;
    }
    fx.settle().await;
    fx.served("seventeen legs, settled", vec![]).await;
    fx.rename("matic", POLY, 7, "Crowded").await;
    fx.sent_live("seventeen legs of a live key", "over_rows")
        .await;
    fx.settle().await;

    // A read clocked before the cutoff.
    let (gate, _) = fx
        .read_parity_at("before the cutoff", fx.now - 11 * MINUTE)
        .await;
    assert_eq!(gate, Gate::Live(LiveReason::Clock));

    // A cancellation owes the refresh a rebuild.
    fx.sql(&format!(
        "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) \
         VALUES ('{}', 'signer', '{CREATOR}', 'sig')",
        mana.hashed
    ))
    .await;
    fx.sent_live("cancelled", "owed_rebuild").await;
    fx.settle().await;
    fx.served("rebuilt", vec![]).await;

    // The offers' state, the legs' state and the trade-event log.
    fx.sql("UPDATE shop.item_offer_state SET version = version - 1")
        .await;
    fx.sent_live("an older version", "state").await;
    fx.sql("UPDATE shop.item_offer_state SET version = version + 1")
        .await;
    fx.sql("UPDATE shop.trade_listing_state SET predicate_version = predicate_version + 1 WHERE network = 'ethereum'")
        .await;
    fx.sent_live("Ethereum's legs not current", "legs_state")
        .await;
    fx.sql("UPDATE shop.trade_listing_state SET predicate_version = predicate_version - 1 WHERE network = 'ethereum'")
        .await;
    fx.served("legs current again", vec![]).await;
    fx.sql(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, marketplace_address, kind, caller, hashed_signature, tx_hash) \
         VALUES ('matic', 1000000000, 0, 1, '0x540fb08edb56aae562864b390542c97f562825ba', 'signature_cancelled', \
                 '0x00000000000000000000000000000000000000a1', '0xunfolded', '0xtx')",
    )
    .await;
    fx.sent_live("an event past the fold", "trade_events").await;
    fx.drop().await;
}

/// A collection's change owes the refresh: the gate sends the read live
/// until a refresh maps it whole, and a change committed between a gate and
/// its read is seen by neither, the two sharing one snapshot (E2).
#[tokio::test]
async fn a_collection_change_is_owed_to_the_refresh() {
    let Some(fx) = Fx::new("itemofferowed").await else {
        return;
    };
    seed(&fx).await;
    fx.settle().await;
    fx.served("settled", vec![]).await;

    let revoke = format!(
        "UPDATE shop.collections SET minters = '{{}}' WHERE network = 'matic' AND contract_address = '{BOTH}'"
    );
    fx.sql(&revoke).await;
    fx.sent_live("minters revoked", "owed_collection").await;
    fx.settle().await;
    let rows = fx.served("refreshed", vec![]).await;
    assert!(
        !rows
            .iter()
            .any(|r| r["contractAddress"] == BOTH && r["network"] == "MATIC"),
        "the revoked collection's item order is gone: {rows:#?}"
    );

    // The gate passes on a snapshot; a collection change and an item change
    // commit; the read on that snapshot is still today's.
    let mut tx = fx.snapshot().await;
    let feed = fx.feed(fx.now);
    let gate = item_offer::gate(&mut tx, feed.now).await.unwrap();
    assert_eq!(gate, Gate::Serve { live: vec![] });
    fx.sql(&format!(
        "UPDATE shop.collections SET minters = ARRAY['{}'] WHERE network = 'matic' AND contract_address = '{BOTH}'",
        listings::offchain_marketplace_v3(137).unwrap().address
    ))
    .await;
    fx.rename("matic", POLY, 0, "Between").await;
    fx.requests_agree(
        &mut tx,
        "a writer between the gate and the read",
        &gate,
        feed,
    )
    .await;
    drop(tx);
    fx.sent_live("after the writer", "owed_collection").await;
    fx.settle().await;
    fx.served("refreshed again", vec![]).await;
    fx.drop().await;
}

/// A row of the journals' columns, for a journal written by hand.
fn journal_row(
    kind: &str,
    network: &str,
    trade: Option<Uuid>,
    asset: Option<Uuid>,
    contract: Option<&str>,
    token: Option<&str>,
) -> String {
    let text = |v: Option<String>, cast: &str| {
        v.map_or(format!("NULL::{cast}"), |v| format!("'{v}'::{cast}"))
    };
    format!(
        "SELECT '{kind}'::text AS kind, '{network}'::text AS network, {} AS trade_id, {} AS asset_id, \
         {} AS contract_address, {} AS token_id, NULL::numeric(78,0) AS item_id",
        text(trade.map(|t| t.to_string()), "uuid"),
        text(asset.map(|a| a.to_string()), "uuid"),
        text(contract.map(str::to_string), "varchar(42)"),
        text(token.map(str::to_string), "numeric(78,0)"),
    )
}

impl Fx {
    /// The gate over `entry` alone, the journals emptied first.
    async fn gate_over(&self, entry: &str) -> Gate {
        self.sql("DELETE FROM shop.item_offer_dirty; DELETE FROM shop.trade_listing_dirty")
            .await;
        let mut tx = self.snapshot().await;
        item_offer::gate_over_for_tests(&mut tx, entry, clock(self.now))
            .await
            .unwrap()
    }

    /// [`Fx::gate_over`], which must name every key the refresh's mapping
    /// (`item_offer::mapped_keys_sql`) names for `entry` at the stored
    /// cutoff: a key the refresh would re-decide that a read served from the
    /// offers would be served stale.
    async fn gate_covering(&self, entry: &str) -> Gate {
        let gate = self.gate_over(entry).await;
        let redecided = self.refresh_keys(entry).await;
        assert!(
            !redecided.is_empty(),
            "the refresh maps the entry to no key: {entry}"
        );
        if let Gate::Serve { live } = &gate {
            let missing: Vec<_> = redecided.iter().filter(|key| !live.contains(key)).collect();
            assert!(
                missing.is_empty(),
                "the gate leaves out keys the refresh re-decides: {missing:?} (gate {live:?})"
            );
        }
        gate
    }

    /// The keys the refresh's mapping names for `entry` at the stored cutoff.
    async fn refresh_keys(&self, entry: &str) -> Vec<(String, String, String)> {
        type Batch = (
            Vec<String>,
            Vec<Option<String>>,
            Vec<Option<Uuid>>,
            Vec<Option<Uuid>>,
            Vec<Option<String>>,
            Vec<Option<String>>,
            Vec<Option<String>>,
        );
        let mut tx = self.snapshot().await;
        let (kinds, networks, trades, assets, contracts, tokens, items): Batch =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT array_agg(e.kind), array_agg(e.network), array_agg(e.trade_id), array_agg(e.asset_id), \
                 array_agg(e.contract_address::text), array_agg(e.token_id::text), array_agg(e.item_id::text) \
                 FROM ({entry}) e"
            )))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        let cutoff: chrono::NaiveDateTime =
            sqlx::query_scalar("SELECT cutoff FROM shop.item_offer_state")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let mut keys: Vec<(String, String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(item_offer::mapped_keys_sql()))
                .bind(kinds)
                .bind(networks)
                .bind(trades)
                .bind(assets)
                .bind(contracts)
                .bind(tokens)
                .bind(items)
                .bind(cutoff)
                .fetch_all(&mut *tx)
                .await
                .unwrap();
        keys.sort();
        keys
    }

    async fn uuid(&self, sql: &str) -> Uuid {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// Each arm of the gate's mapping names the keys only it can name: over a
/// journal written by hand, after a change the triggers would also have
/// journaled under other arms. For one entry of every kind the gate maps,
/// it names every key the refresh's mapping names ([`Fx::gate_covering`]);
/// on the two kinds it doesn't map, it owes.
#[tokio::test]
async fn each_mapping_arm_names_the_keys_only_it_can() {
    let Some(fx) = Fx::new("itemofferarms").await else {
        return;
    };
    let (_, held, _) = seed(&fx).await;
    fx.settle().await;
    let item_entry = format!(
        "SELECT 'item'::text AS kind, 'matic'::text AS network, NULL::uuid AS trade_id, NULL::uuid AS asset_id, \
         '{POLY}'::varchar(42) AS contract_address, NULL::numeric(78,0) AS token_id, 5::numeric(78,0) AS item_id"
    );
    assert_eq!(
        fx.gate_covering(&item_entry).await,
        Gate::Serve {
            live: vec![live_key("matic", POLY, 5)]
        },
        "an item entry"
    );

    // A stored item order's trade now sells another item: the stored offer
    // names the old key, the trade the new one.
    let moved = fx
        .uuid(&format!(
            "SELECT trade_id FROM shop.item_offer WHERE network_key = 'matic' AND contract_address = '{POLY}' \
             AND item_id = 0 AND acquisition = 'trade' AND type = 'public_item_order' ORDER BY trade_id LIMIT 1"
        ))
        .await;
    fx.sql(&format!(
        "UPDATE shop.trade_assets_item SET item_id = '7' WHERE asset_id = \
         (SELECT id FROM shop.trade_assets WHERE trade_id = '{moved}' AND direction = 'sent')"
    ))
    .await;
    assert_eq!(
        fx.gate_covering(&journal_row(
            "trade",
            "matic",
            Some(moved),
            None,
            None,
            None
        ))
        .await,
        Gate::Serve {
            live: vec![live_key("matic", POLY, 0), live_key("matic", POLY, 7)]
        },
        "a trade entry"
    );

    // An asset no trade and no leg names any more: only the stored offer.
    let (trade, asset): (Uuid, Uuid) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT trade_id, received_asset_id FROM shop.item_offer WHERE network_key = 'matic' \
         AND contract_address = '{BOTH}' AND item_id = 0 AND acquisition = 'trade'"
    )))
    .fetch_one(&fx.pool)
    .await
    .unwrap();
    fx.sql(&format!(
        "DELETE FROM shop.trade_listing_legs WHERE trade_id = '{trade}'; \
         DELETE FROM shop.trade_assets_erc20 WHERE asset_id = '{asset}'; \
         DELETE FROM shop.trade_assets WHERE id = '{asset}'"
    ))
    .await;
    assert_eq!(
        fx.gate_covering(&journal_row(
            "asset",
            "matic",
            None,
            Some(asset),
            None,
            None
        ))
        .await,
        Gate::Serve {
            live: vec![live_key("matic", BOTH, 0)]
        },
        "an asset entry"
    );

    // A stored NFT offer whose leg is gone: only the stored offer.
    let backed = fx
        .uuid(&format!(
            "SELECT trade_id FROM shop.item_offer WHERE network_key = 'matic' AND contract_address = '{POLY}' \
             AND token_num = {held}"
        ))
        .await;
    fx.sql(&format!(
        "DELETE FROM shop.trade_listing_legs WHERE trade_id = '{backed}'"
    ))
    .await;
    assert_eq!(
        fx.gate_covering(&journal_row(
            "nft",
            "matic",
            None,
            None,
            Some(POLY),
            Some(&held)
        ))
        .await,
        Gate::Serve {
            live: vec![live_key("matic", POLY, 3)]
        },
        "an nft entry of a stored offer"
    );

    // A new NFT order the legs hold and the offers don't: only its leg.
    let fresh = fx.token(2, 1).await;
    fx.own_nft("matic", POLY, &fresh, HOLDER).await;
    fx.nft_order("matic", POLY, &fresh, HOLDER, 2, USD).await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    assert_eq!(
        fx.gate_covering(&journal_row(
            "nft",
            "matic",
            None,
            None,
            Some(POLY),
            Some(&fresh)
        ))
        .await,
        Gate::Serve {
            live: vec![live_key("matic", POLY, 2)]
        },
        "an nft entry of a leg"
    );

    // The two kinds the gate owes on rather than map.
    assert_eq!(
        fx.gate_over(&journal_row(
            "collection",
            "matic",
            None,
            None,
            Some(POLY),
            None
        ))
        .await,
        Gate::Live(LiveReason::OwedCollection),
        "a collection entry"
    );
    assert_eq!(
        fx.gate_over(&journal_row("rebuild", "matic", None, None, None, None))
            .await,
        Gate::Live(LiveReason::OwedRebuild),
        "a rebuild entry"
    );
    fx.drop().await;
}

/// A gate whose statement fails sends the read live on its snapshot, which
/// the read then takes today's statement on: a row another connection
/// commits after the read's snapshot stays out of it once the gate has
/// failed. A gate cancelled by its bound is the read's error, so the read
/// answers the bound's 503.
#[tokio::test]
async fn a_failed_gate_sends_the_read_live_on_its_snapshot() {
    let Some(fx) = Fx::new("itemoffergatefails").await else {
        return;
    };
    seed(&fx).await;
    fx.settle().await;
    sqlx::query("CREATE TABLE public.item_offer_snapshot_probe (id int)")
        .execute(&fx.pool)
        .await
        .unwrap();
    let entry = |item_id: &str| {
        format!(
            "SELECT 'item'::text AS kind, 'matic'::text AS network, NULL::uuid AS trade_id, NULL::uuid AS asset_id, \
             '{POLY}'::varchar(42) AS contract_address, NULL::numeric(78,0) AS token_id, {item_id} AS item_id"
        )
    };
    let mut tx = fx.snapshot().await;
    let before = current_snapshot(&mut tx).await;
    sqlx::query("INSERT INTO public.item_offer_snapshot_probe VALUES (1)")
        .execute(&fx.pool)
        .await
        .unwrap();
    let gate = item_offer::gate_over_for_tests(
        &mut tx,
        &entry("(SELECT 1 / (count(*) - count(*)) FROM shop.item_offer)::numeric(78,0)"),
        clock(fx.now),
    )
    .await
    .unwrap();
    assert_eq!(gate, Gate::Live(LiveReason::GateError), "an SQL error");
    let committed_since: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.item_offer_snapshot_probe")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(
        committed_since, 0,
        "the read's snapshot: a row committed after it is not visible"
    );
    assert_eq!(
        current_snapshot(&mut tx).await,
        before,
        "the read's snapshot"
    );

    // A live key the reader's binding would drop is a failure too.
    let gate = item_offer::gate_over_for_tests(&mut tx, &entry("5.0::numeric"), clock(fx.now))
        .await
        .unwrap();
    assert_eq!(
        gate,
        Gate::Live(LiveReason::GateError),
        "a non-canonical item ID"
    );
    let gate = item_offer::gate_over_for_tests(&mut tx, &entry("5::numeric(78,0)"), clock(fx.now))
        .await
        .unwrap();
    assert_eq!(
        gate,
        Gate::Serve {
            live: vec![live_key("matic", POLY, 5)]
        },
        "the same key, canonical"
    );
    tx.rollback().await.unwrap();

    let mut tx = fx.snapshot().await;
    sqlx::query("SET LOCAL statement_timeout = '100ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let error = item_offer::gate_over_for_tests(
        &mut tx,
        &entry("(SELECT 5 FROM pg_sleep(1))::numeric(78,0)"),
        clock(fx.now),
    )
    .await
    .unwrap_err();
    assert!(crate::db::read_scope::is_cancelled(&error), "{error}");
    drop(tx);
    fx.drop().await;
}

/// A failed gate whose savepoint can't be restored answers with the
/// rollback's error when Postgres cancelled the rollback (the bound's 503),
/// and with the gate's own otherwise (a 500). Real errors: a division by
/// zero (22012) and a statement cut by its timeout (57014).
#[tokio::test]
async fn a_cancelled_rollback_of_a_failed_gate_answers_the_bound() {
    let Some(fx) = Fx::new("itemoffergaterollback").await else {
        return;
    };
    let code = |error: &sqlx::Error| {
        error
            .as_database_error()
            .and_then(|e| e.code())
            .map(|c| c.into_owned())
    };
    let answered = item_offer::unrestored_for_tests(
        divided_by_zero(&fx.pool).await,
        timed_out(&fx.pool).await,
    );
    assert!(crate::db::read_scope::is_cancelled(&answered), "{answered}");
    let answered = item_offer::unrestored_for_tests(
        divided_by_zero(&fx.pool).await,
        divided_by_zero(&fx.pool).await,
    );
    assert_eq!(code(&answered).as_deref(), Some("22012"), "{answered}");
    assert!(
        !crate::db::read_scope::is_cancelled(&answered),
        "{answered}"
    );
    fx.drop().await;
}

/// A real division by zero (SQLSTATE 22012).
async fn divided_by_zero(pool: &sqlx::PgPool) -> sqlx::Error {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 / (random() * 0)::int")
        .execute(&mut *tx)
        .await
        .unwrap_err()
}

/// A real statement cut by its timeout (SQLSTATE 57014).
async fn timed_out(pool: &sqlx::PgPool) -> sqlx::Error {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL statement_timeout = '50ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SELECT pg_sleep(1)")
        .execute(&mut *tx)
        .await
        .unwrap_err()
}

async fn current_snapshot(tx: &mut sqlx::PgConnection) -> String {
    sqlx::query_scalar("SELECT pg_current_snapshot()::text")
        .fetch_one(tx)
        .await
        .unwrap()
}

/// `ITEM_OFFER_READS` reads the words `TRADE_LISTING_LEGS_READS` does, in
/// any case and with spaces around; any other value is unknown (logged, and
/// off outside the tests).
#[test]
fn the_switch_reads_the_legs_switch_words() {
    for on in ["serve", "on", "true", "yes", "1", " Serve ", "ON"] {
        assert_eq!(
            item_offer::reads_switch_for_tests(Some(on)),
            Some(true),
            "{on:?}"
        );
    }
    for off in ["off", "false", "no", "0", " OFF "] {
        assert_eq!(
            item_offer::reads_switch_for_tests(Some(off)),
            Some(false),
            "{off:?}"
        );
    }
    for unknown in ["", "served", "enabled", "2"] {
        assert_eq!(
            item_offer::reads_switch_for_tests(Some(unknown)),
            None,
            "{unknown:?}"
        );
    }
    assert_eq!(
        item_offer::reads_switch_for_tests(None),
        Some(true),
        "unset, in the tests"
    );
}

/// The items grid winners' family labels every path a read takes, each
/// once: the offers, each of the gate's reasons (its failure's too), the
/// switch and the MANA price filters. The grouped reads' `legacy_secondary`
/// is not among them: no winners' path names it.
#[test]
fn every_winners_path_is_a_metric_label() {
    let mut labels: Vec<&str> = LiveReason::CLAUSES
        .into_iter()
        .chain([LiveReason::GateError])
        .map(WinnersPath::Live)
        .chain([
            WinnersPath::Offers,
            WinnersPath::Off,
            WinnersPath::ManaPrice,
        ])
        .map(WinnersPath::label)
        .collect();
    labels.sort_unstable();
    assert_eq!(
        labels,
        [
            "clock",
            "gate_error",
            "legs_state",
            "mana_price",
            "off",
            "offers",
            "over_journal",
            "over_keys",
            "over_rows",
            "owed_collection",
            "owed_rebuild",
            "state",
            "trade_events"
        ]
    );
}

/// The clauses the gate's statement names are [`LiveReason::CLAUSES`], in
/// its order, so a clause the enum doesn't know can't reach the metric as
/// an unknown label; and every path of a grouped read has its own label.
#[test]
fn every_gate_reason_is_a_metric_label() {
    let sql = item_offer::gate_sql_for_tests();
    let reasons: Vec<&str> = sql
        .split("THEN '")
        .skip(1)
        .map(|rest| rest.split('\'').next().unwrap())
        .collect();
    assert_eq!(
        reasons,
        [
            "state",
            "trade_events",
            "legs_state",
            "over_journal",
            "owed_rebuild",
            "owed_collection",
            "over_keys",
            "over_rows",
            "clock"
        ]
    );
    assert_eq!(reasons, LiveReason::CLAUSES.map(LiveReason::label));
    let mut labels: Vec<&str> = LiveReason::CLAUSES
        .into_iter()
        .chain([LiveReason::GateError])
        .map(|reason| ReadPath::Live(reason).label())
        .chain([ReadPath::Offers, ReadPath::LegacySecondary, ReadPath::Off].map(ReadPath::label))
        .collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(labels.len(), 13, "every path has its own label: {labels:?}");
}

/// A legs index read of a plan: its node, index, condition and filter, and
/// per loop the rows it returned and the rows its filter removed.
#[derive(Debug)]
struct LegsRead {
    kind: String,
    index: String,
    cond: String,
    rows: f64,
    removed: f64,
    loops: f64,
}

/// Every read of `shop.trade_listing_legs` under `node`.
fn legs_reads(node: &Value, out: &mut Vec<LegsRead>) {
    let text = |k: &str| node[k].as_str().unwrap_or_default().to_string();
    let index = text("Index Name");
    if text("Relation Name") == "trade_listing_legs" || index.starts_with("trade_listing_legs") {
        out.push(LegsRead {
            kind: text("Node Type"),
            index,
            cond: text("Index Cond"),
            rows: node["Actual Rows"].as_f64().unwrap_or_default(),
            removed: node["Rows Removed by Filter"].as_f64().unwrap_or_default(),
            loops: node["Actual Loops"].as_f64().unwrap_or_default(),
        });
    }
    for child in node["Plans"].as_array().into_iter().flatten() {
        legs_reads(child, out);
    }
}

/// `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` of the statement `sql` under a
/// generic plan: run once as sqlx prepares it, so that its binds' types can
/// be read back, then prepared with those types and executed with `args`.
async fn explain_generic(
    conn: &mut sqlx::PgConnection,
    sql: &str,
    first: sqlx::postgres::PgArguments,
    args: sqlx::postgres::PgArguments,
) -> Value {
    sqlx::query_with(sqlx::AssertSqlSafe(sql.to_string()), first)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let types: Vec<String> = sqlx::query_scalar(
        "SELECT t::text FROM pg_prepared_statements p CROSS JOIN LATERAL unnest(p.parameter_types) WITH ORDINALITY AS u(t, n) \
         WHERE p.statement = $1 ORDER BY u.n",
    )
    .bind(sql)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert!(!types.is_empty(), "the statement was prepared");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SET plan_cache_mode = force_generic_plan; PREPARE item_offer_read({}) AS {sql}",
        types.join(", ")
    )))
    .execute(&mut *conn)
    .await
    .unwrap();
    // A utility statement takes no parameters: the binds, as literals.
    let quoted: Vec<String> = (1..=types.len())
        .map(|i| format!("quote_nullable(${i}::text)"))
        .collect();
    let literals: Vec<String> = sqlx::query_scalar_with(
        sqlx::AssertSqlSafe(format!("SELECT ARRAY[{}]", quoted.join(", "))),
        args,
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let params: Vec<String> = literals
        .iter()
        .zip(&types)
        .map(|(v, t)| format!("{v}::{t}"))
        .collect();
    let plan = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE item_offer_read({})",
        params.join(", ")
    )))
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    sqlx::raw_sql("DEALLOCATE item_offer_read; RESET plan_cache_mode")
        .execute(&mut *conn)
        .await
        .unwrap();
    plan
}

/// A cap's reads at most: the cap plus the one row that proves it reached.
fn limit(cap: i64) -> f64 {
    f64::from(u16::try_from(cap + 1).unwrap())
}

/// What 2a's verdict carried here (P3): no Seq Scan on the legs, and no
/// read of `_read_item` or `_read_token` on the network alone.
fn whole_network_reads(label: &str, reads: &[LegsRead]) -> Vec<String> {
    reads
        .iter()
        .filter(|r| {
            r.kind == "Seq Scan"
                || ([
                    "trade_listing_legs_read_item",
                    "trade_listing_legs_read_token",
                ]
                .contains(&r.index.as_str())
                    && !r.cond.contains("contract_address_sent"))
        })
        .map(|r| format!("{label}: a whole-network read: {r:?}"))
        .collect()
}

/// The gate maps an `nft` entry through the accepted legs' index, on the
/// network, contract, item and expiry, reading at most `MAP_ROWS + 1` legs
/// of an item with 3,000 MANA resales (E3), and counts a live key's rows on
/// the same index. The live key's legs are read on that index too, through
/// its predicate verbatim. Under both plan modes, and no plan reads a whole
/// network's legs (2a's P3).
#[tokio::test]
async fn the_gate_and_the_live_keys_read_the_accepted_legs_through_their_index() {
    const ACCEPTED: i64 = 100;
    const RESALES: i64 = 3_000;
    const RESOLD: i64 = 100;
    let Some(fx) = Fx::new("itemofferreaderplan").await else {
        return;
    };
    for (network, contract) in [("ethereum", ETH), ("matic", POLY)] {
        for i in 1..=ACCEPTED {
            fx.item(network, contract, i, CREATOR, true).await;
            fx.item_order(network, contract, i, CREATOR, 2, USD).await;
        }
        fx.resales_on(network, UNAPPROVED, RESALES).await;
    }
    // The resold item, with one open accepted NFT order among its resales.
    fx.item("matic", UNAPPROVED, RESOLD, CREATOR, true).await;
    let accepted = fx.token(RESOLD, RESALES + 1).await;
    fx.own_nft("matic", UNAPPROVED, &accepted, HOLDER).await;
    fx.nft_order("matic", UNAPPROVED, &accepted, HOLDER, 2, USD)
        .await;
    fx.settle().await;
    fx.sql("ANALYZE").await;
    // An `nft` entry on another of its tokens, and its key changed.
    let moved = fx.token(RESOLD, 1).await;
    fx.own_nft("matic", UNAPPROVED, &moved, OTHER).await;
    fx.rename("matic", UNAPPROVED, RESOLD, "Resold").await;
    let live = vec![live_key("matic", UNAPPROVED, RESOLD)];
    let feed = fx.feed(fx.now);
    {
        let mut tx = fx.snapshot().await;
        let gate = item_offer::gate(&mut tx, feed.now).await.unwrap();
        assert_eq!(gate, Gate::Serve { live: live.clone() });
    }

    let mut wrong = Vec::new();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let mut conn = fx.pool.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET plan_cache_mode = {mode}; PREPARE item_offer_gate(timestamp) AS {}",
            item_offer::gate_sql_for_tests()
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE item_offer_gate('{}')",
            feed.now
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        sqlx::raw_sql("DEALLOCATE item_offer_gate; RESET plan_cache_mode")
            .execute(&mut *conn)
            .await
            .unwrap();
        let mut reads = Vec::new();
        legs_reads(&plan[0]["Plan"], &mut reads);
        let label = format!("gate, {mode}");
        wrong.extend(whole_network_reads(&label, &reads));
        let accepted_reads: Vec<&LegsRead> = reads
            .iter()
            .filter(|r| r.index == "trade_listing_legs_offer_item")
            .collect();
        // The `nft` mapping and the `rows` count, each on the accepted legs'
        // index with the network, contract, item and expiry as its keys.
        if accepted_reads.len() < 2 {
            wrong.push(format!(
                "{label}: the accepted legs' index read {} times: {reads:#?}",
                accepted_reads.len()
            ));
        }
        for r in &accepted_reads {
            if ![
                "lower(network)",
                "contract_address_sent",
                "item_id",
                "expires_at",
            ]
            .iter()
            .all(|k| r.cond.contains(k))
            {
                wrong.push(format!(
                    "{label}: not keyed on the network, contract, item and expiry: {r:?}"
                ));
            }
            if r.rows + r.removed > limit(item_offer::MAP_ROWS) {
                wrong.push(format!("{label}: read past MAP_ROWS + 1 legs: {r:?}"));
            }
        }
        // The other legs reads are the named trades' probes, by asset or by
        // token.
        for r in reads
            .iter()
            .filter(|r| r.index != "trade_listing_legs_offer_item")
        {
            if !["asset_id", "token_num"]
                .iter()
                .any(|probe| r.cond.contains(probe))
            {
                wrong.push(format!("{label}: another legs read: {r:?}"));
            }
        }
    }

    // A gate sent live by its first clause reads no legs: the mapping and the
    // row count run only when the clauses before them hold.
    fx.sql("UPDATE shop.item_offer_state SET version = version - 1")
        .await;
    {
        let mut conn = fx.pool.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "PREPARE item_offer_gate(timestamp) AS {}",
            item_offer::gate_sql_for_tests()
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, FORMAT JSON) EXECUTE item_offer_gate('{}')",
            feed.now
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        sqlx::raw_sql("DEALLOCATE item_offer_gate")
            .execute(&mut *conn)
            .await
            .unwrap();
        let mut reads = Vec::new();
        legs_reads(&plan[0]["Plan"], &mut reads);
        for r in reads.iter().filter(|r| r.loops > 0.0) {
            wrong.push(format!("a gate sent live by `state` read legs: {r:?}"));
        }
    }
    fx.sql("UPDATE shop.item_offer_state SET version = version + 1")
        .await;

    // The gated read, its live key's legs on the accepted legs' index.
    let f = parse_unified_filters(&[]);
    for generic in [false, true] {
        let b = build_unified_items_offers_sql(&f, rate(), feed, &live).unwrap();
        let mut conn = fx.pool.acquire().await.unwrap();
        let plan: Value = if generic {
            let again = build_unified_items_offers_sql(&f, rate(), feed, &live).unwrap();
            explain_generic(&mut conn, &b.sql, b.args, again.args).await
        } else {
            sqlx::query_scalar_with(
                sqlx::AssertSqlSafe(format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}", b.sql)),
                b.args,
            )
            .fetch_one(&mut *conn)
            .await
            .unwrap()
        };
        let mut reads = Vec::new();
        legs_reads(&plan[0]["Plan"], &mut reads);
        let label = format!("read, generic {generic}");
        wrong.extend(whole_network_reads(&label, &reads));
        if !reads.iter().any(|r| {
            r.index == "trade_listing_legs_offer_item"
                && ["lower(network)", "contract_address_sent", "item_id"]
                    .iter()
                    .all(|k| r.cond.contains(k))
        }) {
            wrong.push(format!(
                "{label}: the live key's legs aren't read on the accepted legs' index: {reads:#?}"
            ));
        }
        for r in reads
            .iter()
            .filter(|r| r.index == "trade_listing_legs_offer_item")
        {
            if r.rows + r.removed > limit(item_offer::DIRTY_ROWS) {
                wrong.push(format!(
                    "{label}: the live key read past its accepted legs: {r:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    fx.drop().await;
}

/// The items grid winners' family counts each read once, on the path it
/// took: a price-sorted read the gate serves under `offers`, a MANA price
/// read under `mana_price`.
#[tokio::test(flavor = "current_thread")]
async fn each_items_grid_winners_read_is_counted_on_its_path() {
    use crate::market::items;
    let Some(fx) = Fx::new("itemofferwinnersmetric").await else {
        return;
    };
    seed(&fx).await;
    fx.settle().await;
    fx.served("settled", vec![]).await;
    let recorder = dcl_metrics::Registry::new(&[item_offer::READ_FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder();
    let metrics = recorder.handle();
    // Thread-local, held across the awaits: sound on this current-thread
    // runtime only.
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let served = items::ServedItems::mainnets();
    let feed = fx.feed(fx.now);
    let mut tx = fx.snapshot().await;
    for query in ["first=48&sortBy=cheapest", "first=48&minPrice=1"] {
        let pairs = pairs(query);
        let f = items::parse_filters(&pairs).unwrap();
        let catalog = items::parse_catalog_items_params(&pairs);
        items::items_rows(
            &mut tx,
            &f,
            &served,
            Some("0.5"),
            Some(&catalog),
            feed.now,
            feed.since,
        )
        .await
        .unwrap();
    }
    tx.rollback().await.unwrap();
    let text = metrics.render();
    for path in ["offers", "mana_price"] {
        let line = format!("catalyst_shop_item_winners_reads_total{{path=\"{path}\"}} 1\n");
        assert!(text.contains(&line), "{path}: {text}");
    }
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("catalyst_shop_item_winners_reads_total{"))
            .count(),
        2,
        "{text}"
    );
    fx.drop().await;
}

/// A winners' read that fails after its path is known is not counted: the
/// path counts once the read has answered, as the grouped reads' does. The
/// gate reads no rate and answers, so a rate the statements can't cast fails
/// only the winners' read: the stored one (`offers`) and the live one
/// (`mana_price`) alike.
#[tokio::test(flavor = "current_thread")]
async fn a_winners_read_that_fails_is_not_counted() {
    use crate::market::items;
    let Some(fx) = Fx::new("itemofferwinnersfails").await else {
        return;
    };
    seed(&fx).await;
    fx.settle().await;
    fx.served("settled", vec![]).await;
    let recorder = dcl_metrics::Registry::new(&[item_offer::READ_FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder();
    let metrics = recorder.handle();
    // Thread-local, held across the awaits: sound on this current-thread
    // runtime only.
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let served = items::ServedItems::mainnets();
    let feed = fx.feed(fx.now);
    for query in ["first=48&sortBy=cheapest", "first=48&minPrice=1"] {
        let pairs = pairs(query);
        let f = items::parse_filters(&pairs).unwrap();
        let catalog = items::parse_catalog_items_params(&pairs);
        let mut tx = fx.snapshot().await;
        let read = items::items_rows(
            &mut tx,
            &f,
            &served,
            Some("not-a-rate"),
            Some(&catalog),
            feed.now,
            feed.since,
        )
        .await;
        assert!(read.is_err(), "{query}");
        tx.rollback().await.unwrap();
    }
    let text = metrics.render();
    assert!(
        !text
            .lines()
            .any(|l| l.starts_with("catalyst_shop_item_winners_reads_total{")),
        "{text}"
    );
    fx.drop().await;
}
