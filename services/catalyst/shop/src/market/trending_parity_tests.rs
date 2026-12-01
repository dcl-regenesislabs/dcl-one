//! Route parity for the trending readers. `fixtures/trending/trending-goldens.json`
//! holds what `/v1/trendings`, `/v3/catalog/trending`, `/v3/catalog/creators`,
//! `/v3/catalog/suggested` and `/v3/catalog/suggest` answered when their
//! signal came from the collections subgraphs' `sales`: recorded on the
//! subgraph-backed readers over the catalogue [`seed_catalogue`] writes, with
//! one stub subgraph per network serving the captured `sales` fixtures under
//! the query's `timestamp_gt` and `first`, as the subgraph does. The routes
//! must answer the same from the sales history, with every subgraph URL
//! unset.
//!
//! The fixtures are shifted by whole days to today, so each sale keeps its
//! time of day and the windows (from midnight UTC) take the same sales
//! whenever the test runs.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use super::chain_walk::ChainNet;
use super::{MarketplaceState, Settings, listings, market_router};

/// The routes the goldens hold, each read once in this order.
const ROUTES: [&str; 8] = [
    "/v1/trendings",
    "/v1/trendings?size=40",
    "/v3/catalog/trending?first=50",
    "/v3/catalog/trending?first=50&days=1",
    "/v3/catalog/creators?days=30",
    "/v3/catalog/creators?days=365&first=50",
    "/v3/catalog/suggested?first=12",
    "/v3/catalog/suggest?search=fixture&collections=10&items=3",
];

/// One captured `sales` row, shifted to today.
#[derive(Clone, Debug)]
pub(super) struct FixtureSale {
    pub net: ChainNet,
    pub id: u64,
    pub time: i64,
    pub kind: String,
    pub contract: String,
    pub item: String,
    pub price: String,
    pub creator: String,
}

/// Both fixtures' sales in the subgraph's order (newest first, a tie by id
/// descending), Ethereum's first, shifted by the whole days from the
/// Polygon capture's day to today.
pub(super) fn fixture_sales() -> Vec<FixtureSale> {
    let matic: Value =
        serde_json::from_str(include_str!("fixtures/trending/subgraph-sales-matic.json")).unwrap();
    let captured = matic["block"]["timestamp"].as_i64().unwrap();
    let today = chrono::Utc::now().timestamp().div_euclid(86_400);
    let shift = (today - captured.div_euclid(86_400)) * 86_400;
    let ethereum: Value = serde_json::from_str(include_str!(
        "fixtures/trending/subgraph-sales-ethereum.json"
    ))
    .unwrap();
    [(ChainNet::Ethereum, ethereum), (ChainNet::Matic, matic)]
        .into_iter()
        .flat_map(|(net, v)| {
            v["sales"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    let text = |k: &str| s[k].as_str().unwrap().to_string();
                    FixtureSale {
                        net,
                        id: text("id").parse().unwrap(),
                        time: text("timestamp").parse::<i64>().unwrap() + shift,
                        kind: text("type"),
                        contract: text("searchContractAddress"),
                        item: text("searchItemId"),
                        price: text("price"),
                        creator: text("creator"),
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The catalogue the routes read: every fixture item, approved, on sale in
/// the store at a price of its own, in a collection named after its
/// contract; ten more items per creator in a filler collection, so every
/// creator passes the creators route's catalogue floor; both mirrors' passes,
/// a MANA price and published trades.
pub(super) async fn seed_catalogue(pool: &PgPool) {
    let sales = fixture_sales();
    let mut items: BTreeMap<(ChainNet, String, String), String> = BTreeMap::new();
    for s in &sales {
        items
            .entry((s.net, s.contract.clone(), s.item.clone()))
            .or_insert_with(|| s.creator.clone());
    }
    let creators: BTreeSet<String> = items.values().cloned().collect();
    let mut rows: Vec<(ChainNet, String, String, String)> = items
        .into_iter()
        .map(|((net, contract, item), creator)| (net, contract, item, creator))
        .collect();
    for creator in &creators {
        let filler = format!("0xf1{}", &creator[4..]);
        for item in 0..10 {
            rows.push((
                ChainNet::Matic,
                filler.clone(),
                item.to_string(),
                creator.clone(),
            ));
        }
    }
    let store = super::sales_index::STORE_MATIC;
    let v3 = listings::offchain_marketplace_v3(137).unwrap().address;
    for (net, contract, item, creator) in &rows {
        let filler = contract.starts_with("0xf1");
        let price = format!(
            "{}000000000000000000",
            item.parse::<u64>().unwrap_or(0) % 7 + 1
        );
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, body_shapes, \
                 search_is_collection_approved, search_is_store_minter, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ($1, $2, $3::text::numeric, $4, $5, $6, $7, 'common', 0, 1000, 1000, $8::text::numeric, '', $9, \
                 'hat', ARRAY['BaseMale'], true, true, 1, 1, 1, timezone('UTC', now()))",
        )
        .bind(net.db_name())
        .bind(contract)
        .bind(item)
        .bind(net.chain_id())
        .bind(if *net == ChainNet::Ethereum { "wearable_v1" } else { "wearable_v2" })
        .bind(item_urn(*net, contract, item))
        .bind(creator)
        .bind(&price)
        .bind(format!("Item {}-{item}", &contract[2..8]))
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ($1, $2, $3, $4, $5, $5, $6, true, true, false, ARRAY[$7, $8], 1, 1, 1, timezone('UTC', now())) \
             ON CONFLICT (network, contract_address) DO NOTHING",
        )
        .bind(net.db_name())
        .bind(contract)
        .bind(net.chain_id())
        .bind(if filler { format!("Filler {}", &contract[2..8]) } else { format!("Fixture {}", &contract[2..8]) })
        .bind(creator)
        .bind(collection_urn(*net, contract))
        .bind(store)
        .bind(v3)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) \
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO economy.price_snapshots (source, mana_usd, taken_at) \
         VALUES ('coingecko', 0.25, timezone('UTC', now()))",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A v1 collection's URN on Ethereum, a v2 one's on Polygon.
fn collection_urn(net: ChainNet, contract: &str) -> String {
    match net {
        ChainNet::Ethereum => format!("urn:decentraland:ethereum:collections-v1:{contract}"),
        ChainNet::Matic => format!("urn:decentraland:matic:collections-v2:{contract}"),
    }
}

/// The wearable ID an Ethereum v1 item has in its collection (and its
/// tokens' Issue names).
fn wearable_id(item: &str) -> String {
    format!("w{item}")
}

/// An item's URN: an Ethereum v1 item's is its collection's and its
/// wearable ID, a Polygon one's its collection's and its item ID.
fn item_urn(net: ChainNet, contract: &str, item: &str) -> String {
    match net {
        ChainNet::Ethereum => format!("{}:{}", collection_urn(net, contract), wearable_id(item)),
        ChainNet::Matic => format!("{}:{item}", collection_urn(net, contract)),
    }
}

/// Writes `sales` as the fold writes them and returns the highest block:
/// each timestamp its block (from 2), the subgraph's counter id, which
/// grows in log order, its log and its token. A Polygon sale carries its
/// item ID; an Ethereum v1 resale only its token ID, and the token's Issue
/// (block 1) names the item's wearable ID, as the chain does.
pub(super) async fn insert_fixture_sales(pool: &PgPool, sales: &[FixtureSale]) -> i64 {
    use super::sale_fold::test_support::{Sale, asset_kind, insert};
    let mut top = 0;
    for net in ChainNet::ALL {
        let mut by_time: BTreeMap<i64, Vec<&FixtureSale>> = BTreeMap::new();
        for s in sales.iter().filter(|s| s.net == net) {
            by_time.entry(s.time).or_default().push(s);
        }
        let mut issued = 0i32;
        for (block, (time, mut rows)) in (2i64..).zip(by_time) {
            rows.sort_by_key(|s| s.id);
            for (log, s) in (0i32..).zip(rows) {
                let execution = match s.kind.as_str() {
                    "mint" => "store",
                    "bid" => "bid",
                    _ => "order",
                };
                let v1 = net == ChainNet::Ethereum;
                if v1 {
                    sqlx::query(
                        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
                             contract_address, token_id, from_address, to_address, amount, detail, tx_hash) \
                         VALUES ('ethereum', 1, $1, 1, 'issue_v1', $2, $2, $3::text::numeric, NULL, $4, $3::text::numeric, $5, NULL)",
                    )
                    .bind(issued)
                    .bind(&s.contract)
                    .bind(s.id.to_string())
                    .bind("0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                    .bind(wearable_id(&s.item))
                    .execute(pool)
                    .await
                    .unwrap();
                    issued += 1;
                }
                insert(
                    pool,
                    &Sale {
                        net,
                        block,
                        log,
                        ordinal: 0,
                        time,
                        execution,
                        kind: asset_kind(execution),
                        contract: s.contract.clone(),
                        item_id: (!v1).then(|| s.item.clone()),
                        token_id: Some(s.id.to_string()),
                        price: s.price.clone(),
                        currency: None,
                        buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                        seller: (execution != "store")
                            .then(|| "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
                    },
                )
                .await;
            }
            top = top.max(block);
        }
    }
    top
}

fn state_with(pool: &PgPool, settings: Settings) -> Arc<MarketplaceState> {
    Arc::new(MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ))
}

/// Each route's status and body, with the read's stamp (`as_of`,
/// `stale_after_secs`), which follows the clock, left out.
async fn answers(state: &Arc<MarketplaceState>) -> Value {
    let mut out = serde_json::Map::new();
    for uri in ROUTES {
        let response = market_router(state.clone())
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let mut body: Value = serde_json::from_slice(&bytes).unwrap();
        if let Some(map) = body.as_object_mut() {
            map.remove("as_of");
            map.remove("stale_after_secs");
        }
        out.insert(
            uri.to_string(),
            json!({ "status": status.as_u16(), "body": body }),
        );
    }
    Value::Object(out)
}

/// The routes answer from the sales history, with every subgraph URL unset
/// and the collections index serving the catalogue, what the
/// subgraph-backed readers answered on the same catalogue and sales. A run
/// that crosses midnight UTC, which moves the fixtures' shift and the
/// windows apart, runs again.
#[tokio::test]
async fn the_trending_readers_answer_the_subgraph_goldens() {
    let today = || chrono::Utc::now().timestamp().div_euclid(86_400);
    for _ in 0..2 {
        let day = today();
        let Some(got) = goldens_run().await else {
            return;
        };
        if today() != day {
            continue;
        }
        let goldens: Value =
            serde_json::from_str(include_str!("fixtures/trending/trending-goldens.json")).unwrap();
        for uri in ROUTES {
            assert_eq!(got[uri]["status"], 200, "{uri}: {}", got[uri]);
            assert_eq!(got[uri], goldens["routes"][uri], "{uri}");
        }
        return;
    }
    panic!("two runs crossed midnight UTC");
}

/// Trades move only what they sold. Over the captured fixtures, a trade's
/// primary sale, a resale and an accepted bid today of an item by the
/// 30-day ranking's last creator, which sold nothing that day:
/// - put it at the top of the day's trending page with three sales, the
///   goldens' items following in their order, with their answers;
/// - add their count and volume to its creator's 30-day sales, the other
///   creators keeping the goldens' answers, ranked by volume as before.
#[tokio::test]
async fn trades_move_only_what_they_sold_on_the_captured_fixtures() {
    use super::sale_fold::test_support::Sale;
    const PRICE: u128 = 5_000_000_000_000_000_000;
    let goldens: Value =
        serde_json::from_str(include_str!("fixtures/trending/trending-goldens.json")).unwrap();
    let day = ROUTES[3];
    let creators = ROUTES[4];
    let body = |uri: &str| {
        goldens["routes"][uri]["body"]["data"]
            .as_array()
            .unwrap()
            .clone()
    };
    let (listed, ranked) = (body(day), body(creators));
    let creator = ranked.last().unwrap()["id"].as_str().unwrap().to_string();
    let sold = fixture_sales()
        .into_iter()
        .find(|s| s.net == ChainNet::Matic && s.creator == creator)
        .unwrap();
    let (contract, item) = (sold.contract, sold.item);
    assert!(
        listed.iter().all(|i| i["creator"] != json!(creator)),
        "the creator sold nothing that day"
    );
    let trades = |top: i64| {
        let now = chrono::Utc::now().timestamp() - 120;
        [("mint", None), ("order", Some(2)), ("bid", Some(3))]
            .into_iter()
            .zip(1..)
            .map(|((kind, token), n)| Sale {
                net: ChainNet::Matic,
                block: top + n,
                log: 0,
                ordinal: 0,
                time: now + n,
                execution: "trade",
                kind,
                contract: contract.clone(),
                item_id: Some(item.clone()),
                token_id: token.map(|t: i64| t.to_string()),
                price: PRICE.to_string(),
                currency: None,
                buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                seller: Some("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            })
            .collect::<Vec<_>>()
    };
    let today = || chrono::Utc::now().timestamp().div_euclid(86_400);
    for _ in 0..2 {
        let started = today();
        let Some(got) = fixtures_run(trades).await else {
            return;
        };
        if today() != started {
            continue;
        }
        assert_eq!(got[day]["status"], 200, "{}", got[day]);
        let page = got[day]["body"]["data"].as_array().unwrap();
        let top = &page[0];
        assert_eq!(
            (&top["contractAddress"], &top["itemId"], &top["creator"]),
            (&json!(contract), &json!(item), &json!(creator)),
            "{top}"
        );
        assert_eq!(top["trendingSales"], 3, "{top}");
        assert_eq!(page[1..], listed[..]);

        let mut expected = ranked.clone();
        let creator = expected
            .iter_mut()
            .find(|c| c["id"] == json!(creator))
            .unwrap();
        for count in ["sales", "totalSales"] {
            creator[count] = json!(creator[count].as_i64().unwrap() + 3);
        }
        let volume: u128 = creator["volumeWei"].as_str().unwrap().parse().unwrap();
        creator["volumeWei"] = json!((volume + 3 * PRICE).to_string());
        let wei = |c: &Value| c["volumeWei"].as_str().unwrap().parse::<u128>().unwrap();
        expected.sort_by(|a, b| {
            wei(b)
                .cmp(&wei(a))
                .then(a["id"].as_str().cmp(&b["id"].as_str()))
        });
        assert_eq!(got[creators]["status"], 200, "{}", got[creators]);
        assert_eq!(got[creators]["body"]["data"], json!(expected));
        return;
    }
    panic!("two runs crossed midnight UTC");
}

async fn goldens_run() -> Option<Value> {
    fixtures_run(|_| Vec::new()).await
}

/// The routes' answers over the captured fixtures and `extra(top)`, sales
/// written above the fixtures' highest block `top`.
async fn fixtures_run(
    extra: impl FnOnce(i64) -> Vec<super::sale_fold::test_support::Sale>,
) -> Option<Value> {
    let pool = crate::db::scratch::isolated_pool(4).await?;
    seed_catalogue(&pool).await;
    let mut top = insert_fixture_sales(&pool, &fixture_sales()).await;
    for sale in extra(top) {
        super::sale_fold::test_support::insert(&pool, &sale).await;
        top = top.max(sale.block);
    }
    let got = answers(&serving(&pool, top).await).await;
    pool.close().await;
    Some(got)
}

/// A node over `pool`'s sales and catalogue, both published through `top`,
/// with every subgraph URL unset: the collections index serves both
/// networks' catalogue, the same rows, published.
async fn serving(pool: &PgPool, top: i64) -> Arc<MarketplaceState> {
    for net in ChainNet::ALL {
        assert_eq!(
            super::sale_fold::test_support::publish(pool, net, top).await,
            top
        );
    }
    super::trade_events::tests::publish_cursors(pool).await;
    for net in ChainNet::ALL {
        super::catalogue::owning::own(pool, net.db_name(), net.chain_id(), top, 0).await;
    }
    let mut settings = Settings::for_tests();
    settings.data_writes_enabled = true;
    settings.market.indexes.sales_enabled = true;
    settings.market.indexes.collections_enabled = true;
    settings.market.indexes.collections_owned = ChainNet::ALL.to_vec();
    assert!(settings.eth_collections_subgraph_url.is_none());
    assert!(settings.matic_collections_subgraph_url.is_none());
    assert!(settings.marketplace_subgraph_url.is_none());
    state_with(pool, settings)
}

/// `uri`'s status and body.
async fn route(state: &Arc<MarketplaceState>, uri: &str) -> (u16, Value) {
    let response = market_router(state.clone())
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Both networks have a collection at one address, with the same name and
/// an item 0 each: Polygon's is on sale in the store, Ethereum's (v1) is
/// not. Its one sale is an Ethereum v1 trade of token 123, whose Issue
/// names Ethereum's item; another Polygon item has one sale; and an
/// Ethereum sale names a third Polygon item's contract and item ID, which
/// Ethereum's catalogue lacks. Returns the shared address and the other and
/// third items.
async fn shared_address(pool: &PgPool) -> (String, FixtureSale, FixtureSale) {
    use super::sale_fold::test_support::{Sale, insert};
    seed_catalogue(pool).await;
    let polygon: Vec<FixtureSale> = fixture_sales()
        .into_iter()
        .filter(|s| s.net == ChainNet::Matic)
        .collect();
    let shared = polygon.iter().find(|s| s.item == "0").unwrap();
    let other = polygon
        .iter()
        .find(|s| s.contract != shared.contract)
        .unwrap();
    let third = polygon
        .iter()
        .find(|s| s.contract != shared.contract && s.contract != other.contract)
        .unwrap();
    let contract = shared.contract.as_str();
    sqlx::query(
        "INSERT INTO shop.collections SELECT (jsonb_populate_record(c, jsonb_build_object( \
             'network', 'ethereum', 'chain_id', 1, 'urn', $2::text))).* \
         FROM shop.collections c WHERE c.network = 'matic' AND c.contract_address = $1",
    )
    .bind(contract)
    .bind(collection_urn(ChainNet::Ethereum, contract))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.items SELECT (jsonb_populate_record(i, jsonb_build_object( \
             'network', 'ethereum', 'chain_id', 1, 'item_type', 'wearable_v1', 'urn', $3::text, \
             'available', 0))).* \
         FROM shop.items i WHERE i.network = 'matic' AND i.contract_address = $1 \
           AND i.item_id = $2::text::numeric",
    )
    .bind(contract)
    .bind(&shared.item)
    .bind(item_urn(ChainNet::Ethereum, contract, &shared.item))
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, amount, detail) \
         VALUES ('ethereum', 1, 0, 1, 'issue_v1', $1, $1, 123, 123, $2)",
    )
    .bind(contract)
    .bind(wearable_id(&shared.item))
    .execute(pool)
    .await
    .unwrap();
    let now = chrono::Utc::now().timestamp() - 60;
    let sale = |net, contract: &str, item: Option<&str>, token: &str, execution, kind| Sale {
        net,
        block: 2,
        log: 0,
        ordinal: 0,
        time: now,
        execution,
        kind,
        contract: contract.to_string(),
        item_id: item.map(str::to_string),
        token_id: Some(token.to_string()),
        price: "1000000000000000000".into(),
        currency: None,
        buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        seller: Some("0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
    };
    insert(
        pool,
        &sale(ChainNet::Ethereum, contract, None, "123", "trade", "order"),
    )
    .await;
    insert(
        pool,
        &sale(
            ChainNet::Matic,
            &other.contract,
            Some(&other.item),
            "7",
            "store",
            "mint",
        ),
    )
    .await;
    let mut elsewhere = sale(
        ChainNet::Ethereum,
        &third.contract,
        Some(&third.item),
        "8",
        "order",
        "order",
    );
    elsewhere.log = 1;
    insert(pool, &elsewhere).await;
    (contract.to_string(), other.clone(), third.clone())
}

/// A sale counts only for its own network's item ([`shared_address`]):
/// - `/v3/catalog/trending` and `/v1/trendings` rank the other item alone:
///   neither the Polygon row of the shared address nor the third item;
/// - the suggest keeps the two networks' collections apart, and its
///   tiebreak counts the sale for Ethereum's alone.
#[tokio::test]
async fn a_sale_counts_only_for_its_own_networks_item() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, other, _) = shared_address(&pool).await;
    let contract = contract.as_str();
    let state = serving(&pool, 2).await;

    let shared_polygon_row =
        |r: &Value| r["network"] == "MATIC" && r["contractAddress"] == json!(contract);
    for uri in ["/v3/catalog/trending?days=1", "/v1/trendings"] {
        let (status, body) = route(&state, uri).await;
        assert_eq!(status, 200, "{uri}: {body}");
        let rows = body["data"].as_array().unwrap();
        assert!(!rows.iter().any(shared_polygon_row), "{uri}: {body}");
        let ranked: Vec<(&Value, &Value)> = rows
            .iter()
            .map(|r| (&r["contractAddress"], &r["itemId"]))
            .collect();
        assert_eq!(
            ranked,
            [(&json!(other.contract), &json!(other.item))],
            "{uri}: {body}"
        );
    }
    let trending = route(&state, "/v3/catalog/trending?days=1").await.1;
    assert_eq!(trending["data"][0]["trendingSales"], 1);

    let polygon_items: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shop.items WHERE network = 'matic' AND contract_address = $1 \
           AND search_is_collection_approved",
    )
    .bind(contract)
    .fetch_one(&pool)
    .await
    .unwrap();
    let search = format!(
        "/v3/catalog/suggest?search=Fixture%20{}&collections=10",
        &contract[2..8]
    );
    let (status, body) = route(&state, &search).await;
    assert_eq!(status, 200, "{body}");
    let mut hits: Vec<(i64, i64)> = body["collections"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["contractAddress"] == json!(contract))
        .map(|c| (c["items"].as_i64().unwrap(), c["sales"].as_i64().unwrap()))
        .collect();
    hits.sort_unstable();
    let mut expected = vec![(polygon_items, 0), (1, 1)];
    expected.sort_unstable();
    assert_eq!(
        hits, expected,
        "Polygon's collection, then Ethereum's: {body}"
    );
    drop(state);
    pool.close().await;
}

/// A listing on one network never shadows the other network's item. With an
/// open, backed resale of Ethereum's token 123 ([`shared_address`]), its
/// item is on sale and has the shared address's one sale. So it ranks on
/// `/v3/catalog/trending` and fills the suggested rail whether or not
/// Polygon's item at the same contract and item ID is on sale in the store,
/// and that Polygon item ranks on neither.
#[tokio::test]
async fn a_listing_on_one_network_never_shadows_the_others_item() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, _, _) = shared_address(&pool).await;
    super::market_tests::backed_resale(&pool, "ethereum", 1, &contract, "123").await;
    let state = serving(&pool, 2).await;
    for store in [false, true] {
        sqlx::query(
            "UPDATE shop.items SET search_is_store_minter = $1 \
             WHERE network = 'matic' AND contract_address = $2 AND item_id = 0",
        )
        .bind(store)
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
        for uri in [
            "/v3/catalog/trending?days=1",
            "/v3/catalog/suggested?first=12",
        ] {
            let (status, body) = route(&state, uri).await;
            assert_eq!(status, 200, "{uri}: {body}");
            let rows = body["data"].as_array().unwrap();
            let at = |network: &str| {
                rows.iter()
                    .find(|r| r["network"] == network && r["contractAddress"] == json!(contract))
            };
            let ethereum = at("ETHEREUM");
            assert!(
                ethereum.is_some_and(|r| r["itemId"] == "0"),
                "{uri}, Polygon store {store}: {body}"
            );
            assert!(
                at("MATIC").is_none(),
                "{uri}, Polygon store {store}: {body}"
            );
            if uri.starts_with("/v3/catalog/trending") {
                assert_eq!(ethereum.unwrap()["trendingSales"], 1, "{body}");
            }
        }
    }
    drop(state);
    pool.close().await;
}

/// `/v1/trendings` reads every sold item before it ranks. 501 items exist on
/// both networks at one contract, 1,002 catalogue rows, more than the item
/// reader's page; Polygon sold item 501 five times and each other item
/// once. Item 501 is the catalogue's oldest, so a single page in creation
/// order would cut it. It is ranked on the rail.
#[tokio::test]
async fn v1_trendings_reads_every_sold_item_before_ranking() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    seed_catalogue(&pool).await;
    let mut base = fixture_sales()
        .into_iter()
        .find(|s| s.net == ChainNet::Matic)
        .unwrap();
    let contract = "0xcccccccccccccccccccccccccccccccccccccccc";
    sqlx::query(
        "INSERT INTO shop.items SELECT (jsonb_populate_record(i::shop.items, jsonb_build_object( \
             'network', net, 'chain_id', CASE WHEN net = 'matic' THEN 137 ELSE 1 END, \
             'contract_address', $2::text, 'item_id', j, 'created_at', CASE WHEN j = 501 THEN 0 ELSE 1 END, \
             'urn', concat(net, ':', $2::text, ':', j)))).* \
         FROM (SELECT * FROM shop.items WHERE network = 'matic' AND contract_address = $1 LIMIT 1) i \
         CROSS JOIN generate_series(1, 501) j CROSS JOIN unnest(ARRAY['matic', 'ethereum']) net",
    )
    .bind(&base.contract)
    .bind(contract)
    .execute(&pool)
    .await
    .unwrap();
    base.time = chrono::Utc::now().timestamp() - 60;
    base.contract = contract.into();
    base.kind = "mint".into();
    let sales: Vec<FixtureSale> = (1..=505u64)
        .map(|id| FixtureSale {
            id,
            item: id.min(501).to_string(),
            ..base.clone()
        })
        .collect();
    let top = insert_fixture_sales(&pool, &sales).await;
    let state = serving(&pool, top).await;
    let (status, body) = route(&state, "/v1/trendings").await;
    assert_eq!(status, 200, "{body}");
    let ranked: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["itemId"].as_str().unwrap())
        .collect();
    assert!(ranked.contains(&"501"), "the five-sale item: {ranked:?}");
    drop(state);
    pool.close().await;
}

/// An item's listing is on its own network. Ethereum's item at the shared
/// address ([`shared_address`]) has its sale and units available, but no
/// listing, so `/v1/trendings` doesn't show it, and still doesn't once a
/// primary listing opens for Polygon's item at the same contract and item
/// ID. The control: a listing on the other sold Polygon item's own network
/// is the one its row carries.
#[tokio::test]
async fn v1_trendings_takes_each_items_listing_on_its_own_network() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, other, _) = shared_address(&pool).await;
    sqlx::query(
        "UPDATE shop.items SET available = 2, search_is_store_minter = false \
         WHERE network = 'ethereum' AND contract_address = $1 AND item_id = 0",
    )
    .bind(&contract)
    .execute(&pool)
    .await
    .unwrap();
    let state = serving(&pool, 2).await;
    let rows = |body: &Value| body["data"].as_array().unwrap().clone();
    let ethereum = |body: &Value| {
        rows(body)
            .into_iter()
            .find(|r| r["network"] == "ETHEREUM" && r["contractAddress"] == json!(contract))
    };
    let (status, before) = route(&state, "/v1/trendings").await;
    assert_eq!(status, 200, "{before}");
    assert_eq!(ethereum(&before), None, "{before}");

    let foreign = super::market_tests::item_listing(
        &pool,
        "MATIC",
        137,
        &contract,
        "0",
        "43000000000000000000",
    )
    .await;
    let own = super::market_tests::item_listing(
        &pool,
        "MATIC",
        137,
        &other.contract,
        &other.item,
        "7000000000000000000",
    )
    .await;
    let (status, after) = route(&state, "/v1/trendings").await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(
        ethereum(&after),
        None,
        "Polygon's listing {foreign}: {after}"
    );
    assert!(
        rows(&after).iter().all(|r| r["tradeId"] != json!(foreign)),
        "{after}"
    );
    let other_row = rows(&after)
        .into_iter()
        .find(|r| r["contractAddress"] == json!(other.contract) && r["itemId"] == json!(other.item))
        .unwrap();
    assert_eq!(
        (&other_row["network"], &other_row["tradeId"]),
        (&json!("MATIC"), &json!(own)),
        "{after}"
    );
    drop(state);
    pool.close().await;
}

/// The creators ranking counts a creator's collections by network and
/// contract. The shared address's creator ([`shared_address`]) has Polygon's
/// collection there and Ethereum's twin; with a second sale in the day, a
/// Polygon one, `/v3/catalog/creators?days=1` lists them with both
/// collections counted.
#[tokio::test]
async fn the_creators_ranking_counts_each_networks_collection() {
    use super::sale_fold::test_support::{Sale, insert};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, _, _) = shared_address(&pool).await;
    insert(
        &pool,
        &Sale {
            net: ChainNet::Matic,
            block: 2,
            log: 2,
            ordinal: 0,
            time: chrono::Utc::now().timestamp() - 60,
            execution: "store",
            kind: "mint",
            contract: contract.clone(),
            item_id: Some("0".into()),
            token_id: Some("9".into()),
            price: "1000000000000000000".into(),
            currency: None,
            buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            seller: None,
        },
    )
    .await;
    let (creator, polygon_collections): (String, i64) = sqlx::query_as(
        "SELECT i.creator, (SELECT count(DISTINCT contract_address) FROM shop.items \
             WHERE network = 'matic' AND creator = i.creator AND search_is_collection_approved) \
         FROM shop.items i WHERE i.network = 'matic' AND i.contract_address = $1 AND i.item_id = 0",
    )
    .bind(&contract)
    .fetch_one(&pool)
    .await
    .unwrap();
    let state = serving(&pool, 2).await;
    let (status, body) = route(&state, "/v3/catalog/creators?days=1").await;
    assert_eq!(status, 200, "{body}");
    let row = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == json!(creator))
        .cloned()
        .unwrap_or_else(|| panic!("{creator} is ranked: {body}"));
    assert_eq!(row["sales"], 2, "{row}");
    assert_eq!(row["collections"], polygon_collections + 1, "{row}");
    drop(state);
    pool.close().await;
}

/// The window bounds the read, not the subgraph's 1,000. Over the fixtures'
/// catalogue, one Polygon item sold 1,000 times in the last hour and another
/// three times two days before: the 1,000 newest sales are all the first
/// item's. `/v3/catalog/trending` and `/v1/trendings` rank both, the older
/// item with its three sales.
#[tokio::test]
async fn a_window_past_a_thousand_sales_ranks_its_older_items() {
    use super::sale_fold::test_support::{Sale, insert};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    seed_catalogue(&pool).await;
    let polygon: Vec<FixtureSale> = fixture_sales()
        .into_iter()
        .filter(|s| s.net == ChainNet::Matic)
        .collect();
    let busy = &polygon[0];
    let older = polygon
        .iter()
        .find(|s| s.contract != busy.contract)
        .unwrap();
    let now = chrono::Utc::now().timestamp() - 3600;
    let sale = |block: i64, time: i64, s: &FixtureSale| Sale {
        net: ChainNet::Matic,
        block,
        log: 0,
        ordinal: 0,
        time,
        execution: "store",
        kind: "mint",
        contract: s.contract.clone(),
        item_id: Some(s.item.clone()),
        token_id: Some(block.to_string()),
        price: "1000000000000000000".into(),
        currency: None,
        buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        seller: None,
    };
    for i in 0..3 {
        insert(&pool, &sale(2 + i, now - 2 * 86_400 + i, older)).await;
    }
    for i in 0..1000 {
        insert(&pool, &sale(10 + i, now + i, busy)).await;
    }
    let state = serving(&pool, 1009).await;
    let ranked = |body: &Value| -> Vec<(String, String, Option<i64>)> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["contractAddress"].as_str().unwrap().to_string(),
                    r["itemId"].as_str().unwrap().to_string(),
                    r["trendingSales"].as_i64(),
                )
            })
            .collect()
    };
    let (status, body) = route(&state, "/v3/catalog/trending?days=7&first=50").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        ranked(&body),
        [
            (busy.contract.clone(), busy.item.clone(), Some(1000)),
            (older.contract.clone(), older.item.clone(), Some(3)),
        ]
    );
    let (status, body) = route(&state, "/v1/trendings").await;
    assert_eq!(status, 200, "{body}");
    let mut items: Vec<(String, String)> =
        ranked(&body).into_iter().map(|(c, i, _)| (c, i)).collect();
    items.sort();
    let mut expected = vec![
        (busy.contract.clone(), busy.item.clone()),
        (older.contract.clone(), older.item.clone()),
    ];
    expected.sort();
    assert_eq!(items, expected, "{body}");
    drop(state);
    pool.close().await;
}

/// A creators ranking never outlives its window's UTC day. An item's creator
/// has two sales: one a minute ago, and one exactly at today's start of
/// `days=1` (yesterday's midnight), which the window excludes. Yesterday that
/// window started a day earlier and held both. A ranking memoized then is
/// filled here through `top_creators` with that earlier start, on the same
/// publications and catalogue copy. Today's `/v3/catalog/creators?days=1`
/// must not answer from it: it ranks one sale, below the two-sale floor, so
/// the creator is left out.
#[tokio::test]
async fn a_creators_ranking_is_keyed_by_its_window_start() {
    use super::sale_fold::test_support::{Sale, insert};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    seed_catalogue(&pool).await;
    let item = fixture_sales()
        .into_iter()
        .find(|s| s.net == ChainNet::Matic)
        .unwrap();
    let from = super::items::midnight_days_ago(1);
    let sale = |block: i64, time: i64| Sale {
        net: ChainNet::Matic,
        block,
        log: 0,
        ordinal: 0,
        time,
        execution: "store",
        kind: "mint",
        contract: item.contract.clone(),
        item_id: Some(item.item.clone()),
        token_id: Some(block.to_string()),
        price: "1000000000000000000".into(),
        currency: None,
        buyer: "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        seller: None,
    };
    insert(&pool, &sale(2, from)).await;
    insert(&pool, &sale(3, chrono::Utc::now().timestamp() - 60)).await;
    let state = serving(&pool, 3).await;
    let creator = |body: &Value| {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == json!(item.creator))
            .map(|c| c["sales"].clone())
    };

    // Yesterday's ranking of the same window, memoized.
    let mut read = super::items::priced_preflight(&state, None).await.unwrap();
    let published = super::trending_sales::published(&state, &mut read.tx)
        .await
        .unwrap();
    let mut held = Some(read);
    let yesterday = super::shop::top_creators(
        &state,
        &mut held,
        None,
        Some(1),
        from - 86_400,
        super::shop::CreatorSales::Published(&published),
    )
    .await
    .unwrap()
    .unwrap();
    drop(held);
    let yesterday = serde_json::json!({ "data": yesterday });
    assert_eq!(creator(&yesterday), Some(json!(2)), "{yesterday}");

    let (status, today) = route(&state, "/v3/catalog/creators?days=1").await;
    assert_eq!(status, 200, "{today}");
    assert_eq!(creator(&today), None, "{today}");
    drop(state);
    pool.close().await;
}

/// The unified feed keeps each network's item at a shared contract and item
/// ID ([`shared_address`]): Polygon's, on sale in the store, and Ethereum's,
/// listed for resale, are two rows, each with its own network's listing and
/// count.
#[tokio::test]
async fn the_unified_feed_keeps_each_networks_item() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, _, _) = shared_address(&pool).await;
    super::market_tests::backed_resale(&pool, "ethereum", 1, &contract, "123").await;
    let state = serving(&pool, 2).await;
    let uri = format!("/v3/catalog/unified?groupBy=item&contractAddress={contract}&first=50");
    let (status, body) = route(&state, &uri).await;
    assert_eq!(status, 200, "{body}");
    let mut rows: Vec<(String, String, i64)> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["itemId"] == "0")
        .map(|r| {
            (
                r["network"].as_str().unwrap().to_string(),
                r["acquisition"].as_str().unwrap().to_string(),
                r["listingCount"].as_i64().unwrap(),
            )
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            ("ETHEREUM".to_string(), "trade".to_string(), 1),
            ("MATIC".to_string(), "store".to_string(), 1),
        ],
        "{body}"
    );
    drop(state);
    pool.close().await;
}

/// The related rail's anchor is one network's item ([`shared_address`]).
/// With Ethereum's named, Polygon's item at the same contract and item ID is
/// another item, so the rail shows it (it is the newest); with no network
/// named, the anchor is Polygon's, which the rail leaves out, also when the
/// item ID is spelled `00`.
#[tokio::test]
async fn the_related_rail_reads_its_anchor_on_its_network() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, _, _) = shared_address(&pool).await;
    sqlx::query(
        "UPDATE shop.items SET created_at = 2000000000 \
         WHERE network = 'matic' AND contract_address = $1 AND item_id = 0",
    )
    .bind(&contract)
    .execute(&pool)
    .await
    .unwrap();
    let state = serving(&pool, 2).await;
    let shows_polygons = |body: &Value| {
        body["data"].as_array().unwrap().iter().any(|r| {
            r["network"] == "MATIC" && r["contractAddress"] == json!(contract) && r["itemId"] == "0"
        })
    };
    let related = format!("/v3/catalog/related?contractAddress={contract}&itemId=0&first=10");
    let (status, ethereum) = route(&state, &format!("{related}&network=ETHEREUM")).await;
    assert_eq!(status, 200, "{ethereum}");
    assert!(shows_polygons(&ethereum), "{ethereum}");
    let (status, default) = route(&state, &related).await;
    assert_eq!(status, 200, "{default}");
    assert!(!default["data"].as_array().unwrap().is_empty(), "{default}");
    assert!(!shows_polygons(&default), "{default}");
    // Another spelling of the same item ID names the same anchor.
    let padded = related.replace("itemId=0&", "itemId=00&");
    let (status, padded) = route(&state, &padded).await;
    assert_eq!(status, 200, "{padded}");
    assert!(!shows_polygons(&padded), "{padded}");
    drop(state);
    pool.close().await;
}

/// The suggested market over [`shared_address`]: `WALLET` holds Ethereum's
/// item 0 (token 123, received at time 1). Ethereum's item 0 has four
/// Polygon neighbours, then Polygon's item 0; Polygon's item 0 has four
/// others. Returns the address and Ethereum's item's four neighbours.
async fn suggested_market(pool: &PgPool) -> (String, Vec<FixtureSale>) {
    let (contract, _, _) = shared_address(pool).await;
    let wallet = WALLET;
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, minted_block, minted_at, \
             transferred_block, transferred_log, transferred_at) \
         VALUES ('ethereum', $1, 123, $2, $3, 1, 1, 1, 0, 1)",
    )
    .bind(&contract)
    .bind(wallet)
    .bind(wearable_id("0"))
    .execute(pool)
    .await
    .unwrap();
    let mut others: Vec<FixtureSale> = Vec::new();
    for s in fixture_sales()
        .into_iter()
        .filter(|s| s.net == ChainNet::Matic)
    {
        if s.contract != contract && others.iter().all(|o| o.contract != s.contract) {
            others.push(s);
        }
        if others.len() == 8 {
            break;
        }
    }
    let (ethereums, polygons) = others.split_at(4);
    sqlx::query(
        "INSERT INTO shop.item_neighbors_meta (id, built_at, algorithm, wallets, items, rows_written) \
         VALUES (1, now(), 'test', 10, 10, 9)",
    )
    .execute(pool)
    .await
    .unwrap();
    let neighbour = |seed: &'static str, net: &'static str, c: String, item: String, sim: f32| {
        let pool = pool.clone();
        let contract = contract.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.item_neighbors (network, contract_address, item_id, neighbor_network, \
                     neighbor_contract_address, neighbor_item_id, sim, support, rank) \
                 VALUES ($1, $2, 0, $3, $4, $5::text::numeric, $6, 5, 1)",
            )
            .bind(seed)
            .bind(contract)
            .bind(net)
            .bind(c)
            .bind(item)
            .bind(sim)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    for (n, s) in ethereums.iter().enumerate() {
        let sim = 0.9 - 0.1 * f32::from(u8::try_from(n).unwrap());
        neighbour("ethereum", "matic", s.contract.clone(), s.item.clone(), sim).await;
    }
    neighbour("ethereum", "matic", contract.clone(), "0".into(), 0.4).await;
    for s in polygons {
        neighbour("matic", "matic", s.contract.clone(), s.item.clone(), 0.9).await;
    }
    (contract, ethereums.to_vec())
}

/// The wallet of [`suggested_market`].
const WALLET: &str = "0x00000000000000000000000000000000000000d0";

/// A suggested profile keeps its items' networks. A wallet holds only
/// Ethereum's item at the shared address ([`shared_address`]). Its personal
/// rows are that item's neighbours, each naming it, and not the neighbours
/// of Polygon's item at the same contract and item ID; and Polygon's item,
/// one of those neighbours, stays recommendable though the wallet holds its
/// Ethereum twin.
#[tokio::test]
async fn a_suggested_profile_keeps_its_items_network() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, ethereums) = suggested_market(&pool).await;
    let wallet = WALLET;
    let state = serving(&pool, 2).await;
    let (status, body) = route(
        &state,
        &format!("/v3/catalog/suggested?address={wallet}&first=5"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["personalized"], true, "{body}");
    let mut rows: Vec<(String, String, String, String)> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["network"].as_str().unwrap().to_string(),
                format!(
                    "{}-{}",
                    r["contractAddress"].as_str().unwrap(),
                    r["itemId"].as_str().unwrap()
                ),
                r["reason"]["kind"].as_str().unwrap().to_string(),
                r["reason"]["itemId"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect();
    rows.sort();
    let seed = format!("{contract}-0");
    let mut expected: Vec<(String, String, String, String)> = ethereums
        .iter()
        .map(|s| format!("{}-{}", s.contract, s.item))
        .chain(std::iter::once(seed.clone()))
        .map(|id| {
            (
                "MATIC".to_string(),
                id,
                "co_owned".to_string(),
                seed.clone(),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(rows, expected, "{body}");
    drop(state);
    pool.close().await;
}

/// A suggested rail never recommends an item the wallet holds, whichever of
/// its holdings seed the profile. [`suggested_market`]'s wallet also holds
/// 199 newer items and, oldest of all, Polygon's item 0. So its 200 newest
/// holdings, the profile's seeds, hold Ethereum's item 0 but not Polygon's.
/// Polygon's item, a neighbour of Ethereum's, is still left out: the rows
/// are Ethereum's item's four other neighbours.
#[tokio::test]
async fn a_suggested_rail_never_recommends_a_held_item() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let (contract, ethereums) = suggested_market(&pool).await;
    sqlx::query(
        "UPDATE shop.nft SET transferred_at = 1000 WHERE network = 'ethereum' AND owner = $1",
    )
    .bind(WALLET)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, minted_block, minted_at, \
             transferred_block, transferred_log, transferred_at) \
         SELECT 'matic', '0x00000000000000000000000000000000000000e0', g, $1, g, 1, 1, 1, 0, 500 \
         FROM generate_series(1, 199) g \
         UNION ALL SELECT 'matic', $2, 7, $1, 0, 1, 1, 1, 0, 1",
    )
    .bind(WALLET)
    .bind(&contract)
    .execute(&pool)
    .await
    .unwrap();
    let state = serving(&pool, 2).await;
    let (status, body) = route(
        &state,
        &format!("/v3/catalog/suggested?address={WALLET}&first=5"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let mut personal: Vec<String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["reason"]["kind"] != "trending")
        .map(|r| {
            format!(
                "{}-{}",
                r["contractAddress"].as_str().unwrap(),
                r["itemId"].as_str().unwrap()
            )
        })
        .collect();
    personal.sort();
    let mut expected: Vec<String> = ethereums
        .iter()
        .map(|s| format!("{}-{}", s.contract, s.item))
        .collect();
    expected.sort();
    assert_eq!(personal, expected, "{body}");
    drop(state);
    pool.close().await;
}
