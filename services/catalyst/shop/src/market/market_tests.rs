//! The market slice on the scratch database: a fake subgraph on the loopback
//! feeds the collections and items mirrors (walk, budget, failure, resume,
//! the readiness gate) and the readers, then every route group answers over
//! it; the favorites, admin and signed-trade flows run over the local tables.
//! Without `CATALYST_TEST_DATABASE_URL` the database tests skip.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]

mod cutover;
mod nft_listings;
mod owners;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use super::tests::support::{
    MIRROR_STATE_LOCK, serve_empty_graph, state_with_db, state_without_db_settings,
};
use super::{MarketSettings, Settings, SharedState, listings, lists, market_router, mirrors};
use crate::shared::signed_fetch::test_support::{self as sf, signed_headers};

const WALLET_A: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WALLET_B: &str = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const CREATOR: &str = "0xcccccccccccccccccccccccccccccccccccccccc";
const ITEM_ROWS: usize = 1005;

#[test]
fn debug_output_never_carries_the_market_admin_bearer() {
    let market = MarketSettings {
        admin_token: Some("s3cret-bearer".into()),
        ..MarketSettings::default()
    };
    assert!(!format!("{market:?}").contains("s3cret-bearer"));
}

#[tokio::test]
async fn mounted_shop_signatures_use_the_incoming_path() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    for mount in ["/shop-api", "/marketplace-api"] {
        let app = Router::new().nest(mount, market_router(state.clone()));
        let path = format!("{mount}/v1/lists");
        for v6 in [false, true] {
            let headers = signed_headers("get", &path, "{}", v6).await;
            let (status, body) = call(
                app.clone(),
                "GET",
                &format!("{path}?limit=1"),
                headers,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{mount}: {body}");
            assert_eq!(body["data"]["results"][0]["id"], lists::DEFAULT_LIST_ID);
        }
        for (method, signed_path) in [
            ("post", path.as_str()),
            ("get", "/other/v1/lists"),
            ("get", "/shop-api/v1/picks/stats"),
        ] {
            let mut headers = signed_headers(method, signed_path, "{}", true).await;
            headers.insert("x-original-path", signed_path.parse().unwrap());
            let (status, _) = call(app.clone(), "GET", &path, headers, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {signed_path}");
        }
        // Older callers sign the service-relative route; retain that contract.
        let headers = signed_headers("get", "/v1/lists", "{}", true).await;
        assert_eq!(
            call(app, "GET", &path, headers, None).await.0,
            StatusCode::OK
        );
    }
}

fn tag() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn contract_of(t: &str, n: u8) -> String {
    format!("0x{:0>38}{n:02}", &t[..30]).to_lowercase()
}

async fn call(
    router: Router,
    method: &str,
    uri: &str,
    headers: HeaderMap,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers.iter() {
        req = req.header(k, v);
    }
    let req = match body {
        Some(b) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = router.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
    };
    (status, value)
}

/// Whether the catalogue gate lets a descriptive read of the items through.
async fn items_ready(state: &super::MarketplaceState) -> Result<(), axum::response::Response> {
    super::catalogue::begin(
        state,
        super::catalogue::Purpose::Describe,
        &[mirrors::Mirror::Items],
        None,
        super::catalogue::Access::ReadOnly,
    )
    .await
    .map(|_| ())
}

async fn get(router: Router, uri: &str) -> (StatusCode, Value) {
    call(router, "GET", uri, HeaderMap::new(), None).await
}

/// A GET and its `Cache-Control` (empty when the response sets none).
async fn get_cached(router: Router, uri: &str) -> (Value, String) {
    let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
    let resp = router.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    let cache = resp
        .headers()
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (serde_json::from_slice(&bytes).unwrap(), cache)
}

fn bearer(token: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    h
}

/// One GraphQL endpoint answering every entity the mirrors and readers ask
/// for from canned rows: `items` and `collections` by their keysets, the
/// rest by `first`/`skip`/`id_gt`. `fail_next_items_page` makes every
/// items page past the first answer 500 (through the client's retries) until cleared;
/// `hang` makes every request wait without an answer; `pause` holds the
/// next request between `arrived` and `release`.
struct FakeGraph {
    rows: std::sync::Mutex<BTreeMap<&'static str, Vec<Value>>>,
    fail_next_items_page: AtomicBool,
    hang: AtomicBool,
    pause: AtomicBool,
    arrived: tokio::sync::Notify,
    release: tokio::sync::Notify,
    requests: std::sync::Mutex<Vec<String>>,
}

impl FakeGraph {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            rows: std::sync::Mutex::new(BTreeMap::new()),
            fail_next_items_page: AtomicBool::new(false),
            hang: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            arrived: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            requests: std::sync::Mutex::new(Vec::new()),
        })
    }

    fn set(&self, entity: &'static str, rows: Vec<Value>) {
        self.rows.lock().unwrap().insert(entity, rows);
    }

    fn entity_of(query: &str) -> String {
        let after = &query[query.find('{').map(|i| i + 1).unwrap_or(0)..];
        after
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect()
    }

    /// One request. A document of aliased fields (`c0: orders(... where:
    /// $w0)`, `c1: ...`) answers each alias as the page of its own filter.
    fn answer(&self, query: &str, vars: &Value) -> Result<Value, ()> {
        let Some(first_alias) = query.find("c0: ") else {
            self.requests.lock().unwrap().push(Self::entity_of(query));
            return self.page(query, vars);
        };
        let field = format!("{{ {}", &query[first_alias + "c0: ".len()..]);
        self.requests.lock().unwrap().push(Self::entity_of(&field));
        let mut data = serde_json::Map::new();
        for i in 0.. {
            let Some(where_) = vars.get(format!("w{i}")) else {
                break;
            };
            let page = self.page(&field, &json!({ "first": vars["first"], "where": where_ }))?;
            let Some(rows) = page["data"].as_object().and_then(|d| d.values().next()) else {
                return Ok(page);
            };
            data.insert(format!("c{i}"), rows.clone());
        }
        Ok(json!({ "data": data }))
    }

    fn page(&self, query: &str, vars: &Value) -> Result<Value, ()> {
        let entity = Self::entity_of(query);
        // The Graph's own bounds: a request past them is a GraphQL error
        // (HTTP 200), never a longer page.
        for (arg, max) in [("first", 1000), ("skip", 5000)] {
            if let Some(n) = vars
                .get(arg)
                .and_then(Value::as_i64)
                .filter(|n| *n < 0 || *n > max)
            {
                return Ok(
                    json!({ "errors": [{ "message": format!("The `{arg}` argument must be between 0 and {max}, but is {n}") }] }),
                );
            }
        }
        let all = self
            .rows
            .lock()
            .unwrap()
            .get(entity.as_str())
            .cloned()
            .unwrap_or_default();
        let first = vars.get("first").and_then(Value::as_i64).unwrap_or(1000) as usize;
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let rows: Vec<Value> = match entity.as_str() {
            "items" => {
                let from = s(vars, "idFrom");
                if !from.is_empty() && self.fail_next_items_page.load(Ordering::SeqCst) {
                    return Err(());
                }
                let mut rows: Vec<Value> = all.into_iter().filter(|r| s(r, "id") > from).collect();
                rows.sort_by_key(|a| s(a, "id"));
                rows.into_iter().take(first).collect()
            }
            "collections" => {
                let from = s(vars, "idFrom");
                let mut rows: Vec<Value> = all.into_iter().filter(|r| s(r, "id") > from).collect();
                rows.sort_by_key(|a| s(a, "id"));
                rows.into_iter().take(first).collect()
            }
            _ => {
                let where_ = vars.get("where").cloned().unwrap_or(json!({}));
                fn valid_filter(filter: &Value) -> bool {
                    filter.as_object().is_none_or(|fields| {
                        (!fields.contains_key("or")
                            || fields
                                .keys()
                                .all(|key| matches!(key.as_str(), "or" | "and" | "_change_block")))
                            && fields
                                .iter()
                                .filter(|(key, _)| matches!(key.as_str(), "and" | "or"))
                                .all(|(_, branches)| {
                                    branches
                                        .as_array()
                                        .is_some_and(|branches| branches.iter().all(valid_filter))
                                })
                    })
                }
                if !valid_filter(&where_) {
                    return Err(());
                }
                let id_gt = s(&where_, "id_gt");
                let skip = vars.get("skip").and_then(Value::as_i64).unwrap_or(0) as usize;
                fn matches(r: &Value, where_: &Value) -> bool {
                    where_.as_object().into_iter().flatten().all(|(key, want)| {
                        let field = |name: &str| match r.get(name) {
                            Some(Value::Object(o)) => {
                                o.get("address").cloned().unwrap_or(Value::Null)
                            }
                            Some(v) => v.clone(),
                            None => Value::Null,
                        };
                        let same = |have: &Value, want: &Value| {
                            have == want
                                || have
                                    .as_str()
                                    .map(|h| h.eq_ignore_ascii_case(want.as_str().unwrap_or("")))
                                    .unwrap_or(false)
                                || *have == *want
                        };
                        let number = |v: &Value| {
                            v.as_i64()
                                .map(i128::from)
                                .or_else(|| v.as_str().and_then(|s| s.parse::<i128>().ok()))
                        };
                        let bound = ["_lte", "_gte", "_lt", "_gt"]
                            .iter()
                            .find_map(|op| key.strip_suffix(op).map(|name| (name, *op)));
                        if key == "or" {
                            want.as_array().is_some_and(|branches| {
                                branches.iter().any(|branch| matches(r, branch))
                            })
                        } else if key == "and" {
                            want.as_array().is_some_and(|branches| {
                                branches.iter().all(|branch| matches(r, branch))
                            })
                        } else if let Some(name) = key.strip_suffix("_in") {
                            want.as_array()
                                .is_some_and(|list| list.iter().any(|w| same(&field(name), w)))
                        } else if let Some((name, op)) = bound.filter(|(name, _)| *name != "id") {
                            match (number(&field(name)), number(want)) {
                                (Some(have), Some(want)) => match op {
                                    "_lte" => have <= want,
                                    "_gte" => have >= want,
                                    "_lt" => have < want,
                                    _ => have > want,
                                },
                                _ => true,
                            }
                        } else if key.contains('_') {
                            true
                        } else {
                            same(&field(key), want)
                        }
                    })
                }
                let mut rows: Vec<Value> = all
                    .into_iter()
                    .filter(|r| (id_gt.is_empty() || s(r, "id") > id_gt) && matches(r, &where_))
                    .collect();
                let ident = |after: &str| {
                    query.find(after).map(|i| {
                        query[i + after.len()..]
                            .chars()
                            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                            .collect::<String>()
                    })
                };
                let order_by = if id_gt.is_empty() {
                    ident("orderBy: ").unwrap_or_else(|| "id".to_string())
                } else {
                    "id".to_string()
                };
                let desc = ident("orderDirection: ").is_some_and(|d| d == "desc");
                rows.sort_by(|a, b| {
                    let (x, y) = (
                        a.get(&order_by).cloned().unwrap_or(Value::Null),
                        b.get(&order_by).cloned().unwrap_or(Value::Null),
                    );
                    let numeric = |v: &Value| {
                        v.as_i64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                    };
                    let ord = match (numeric(&x), numeric(&y)) {
                        (Some(p), Some(q)) => p.cmp(&q),
                        _ => x.to_string().cmp(&y.to_string()),
                    };
                    if desc { ord.reverse() } else { ord }
                });
                rows.into_iter().skip(skip).take(first).collect()
            }
        };
        Ok(json!({ "data": { entity: rows } }))
    }
}

async fn serve_graph(up: Arc<FakeGraph>) -> String {
    use axum::extract::State;
    use axum::routing::post;
    async fn gql(
        State(up): State<Arc<FakeGraph>>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        if up.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        if up.pause.swap(false, Ordering::SeqCst) {
            up.arrived.notify_one();
            up.release.notified().await;
        }
        let query = body.get("query").and_then(Value::as_str).unwrap_or("");
        let vars = body.get("variables").cloned().unwrap_or(json!({}));
        match up.answer(query, &vars) {
            Ok(v) => axum::Json(v).into_response(),
            Err(()) => (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response(),
        }
    }
    use axum::response::IntoResponse;
    let app = Router::new().route("/", post(gql)).with_state(up);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/")
}

pub(super) async fn job_ctx(jobs: &crate::jobs::Jobs) -> crate::jobs::JobContext {
    let (tx, rx) = tokio::sync::oneshot::channel();
    jobs.spawn("ctx", move |ctx| async move {
        let _ = tx.send(ctx);
        Ok(())
    });
    rx.await.unwrap()
}

/// The matic fake carries the rows; the ethereum reader is configured and
/// empty, since a route without a network filter needs both.
fn market_settings(url: &str, eth_url: &str, writes: bool) -> Settings {
    Settings {
        matic_collections_subgraph_url: Some(url.to_string()),
        eth_collections_subgraph_url: Some(eth_url.to_string()),
        data_writes_enabled: writes,
        ..Settings::for_tests()
    }
    .with_market(MarketSettings {
        mirrors_enabled: true,
        mirror_pages_per_tick: 1,
        catalog_cache_ttl: Duration::ZERO,
        admin_token: Some("s3cr3t".to_string()),
        ..MarketSettings::default()
    })
}

/// The market settings over `url` on a database of its own with the nft
/// walk on: the test publishes the index there without touching the
/// shared one.
async fn state_over_own(
    url: &str,
    writes: bool,
) -> Option<(SharedState, super::tests::support::OwnDb)> {
    let own = super::tests::support::OwnDb::create("mirrors").await?;
    let eth_url = serve_empty_graph().await;
    let settings =
        super::owned_items::test_support::walking(market_settings(url, &eth_url, writes));
    let state = std::sync::Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    Some((state, own))
}

/// A priced sale of `contract`'s item `item` at `time` (unix seconds), as
/// the sales history holds it: `execution` is its venue's kind (`store` for
/// a primary mint, `order`, `bid`, `trade`), each sale its own block.
fn signal_sale(
    net: super::chain_walk::ChainNet,
    block: i64,
    time: i64,
    execution: &'static str,
    contract: &str,
    item: &str,
    price: &str,
) -> super::sale_fold::test_support::Sale {
    super::sale_fold::test_support::Sale {
        net,
        block,
        log: 0,
        ordinal: 0,
        time,
        execution,
        kind: super::sale_fold::test_support::asset_kind(execution),
        contract: contract.to_string(),
        item_id: Some(item.to_string()),
        token_id: Some(block.to_string()),
        price: price.to_string(),
        currency: None,
        buyer: WALLET_B.to_string(),
        seller: (execution != "store").then(|| WALLET_A.to_string()),
    }
}

/// `state`'s settings with the sales index enabled: the trending readers
/// take their signal from the sales history.
fn sales_settings(state: &SharedState) -> Settings {
    let mut settings = state.settings.clone();
    settings.market.indexes.sales_enabled = true;
    settings
}

/// A state over `state`'s pool with the sales index enabled
/// ([`sales_settings`]).
fn with_sales(state: &SharedState) -> SharedState {
    let st = Arc::new(super::MarketplaceState::new(
        state.pool.clone(),
        crate::http::Outbound::for_tests(),
        sales_settings(state),
    ));
    st.test_allow_loopback.store(true, Ordering::Relaxed);
    st
}

/// Holds the sales history's executions under an exclusive lock: a request
/// that reaches its sales read waits there, on the snapshot it has already
/// taken, until the returned transaction ends.
async fn hold_sales_reads(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE shop.sale_execution IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Waits until a request of this database waits on [`hold_sales_reads`].
async fn until_a_sales_read_waits(pool: &PgPool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT FROM pg_stat_activity WHERE datname = current_database() \
                   AND pid <> pg_backend_pid() AND wait_event_type = 'Lock' \
                   AND query LIKE '%shop.sale_execution%')",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a request waits on its sales read");
}

/// Both networks' sales histories published through block 100 (or an
/// existing input cursor's lower block), holding `sales`, each at a block
/// the publication covers.
async fn publish_sales(pool: &PgPool, sales: &[super::sale_fold::test_support::Sale]) {
    for sale in sales {
        super::sale_fold::test_support::insert(pool, sale).await;
    }
    for net in super::chain_walk::ChainNet::ALL {
        let through = super::sale_fold::test_support::publish(pool, net, 100).await;
        assert!(
            sales
                .iter()
                .filter(|s| s.net == net)
                .all(|s| s.block <= through),
            "every sale is in the {} publication through {through}",
            net.db_name()
        );
    }
}

struct Asset {
    asset_type: i32,
    contract: String,
    value: String,
}

async fn insert_trade(
    pool: &PgPool,
    kind: &str,
    signer: &str,
    sent: Asset,
    received: Asset,
) -> (String, String) {
    insert_trade_on(pool, "MATIC", 137, kind, signer, sent, received).await
}

/// [`insert_trade`] on another network (`ETHEREUM`, 1).
/// An open resale of `token` at `contract` on `network` (`ethereum` or
/// `matic`) for 1 MANA, backed: the signer holds the NFT.
pub(super) async fn backed_resale(
    pool: &PgPool,
    network: &str,
    chain_id: i64,
    contract: &str,
    token: &str,
) {
    insert_trade_on(
        pool,
        &network.to_uppercase(),
        chain_id,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.into(),
            value: token.into(),
        },
        Asset {
            asset_type: 2,
            contract: listings::mana_token(chain_id).unwrap().into(),
            value: "1000000000000000000".into(),
        },
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
             transferred_block, transferred_log, transferred_at) \
         VALUES ($1, $2, $3::text::numeric, $4, 1, 1, 1, 0, 1)",
    )
    .bind(network)
    .bind(contract)
    .bind(token)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
}

/// An open primary listing of `item` at `contract` on `network` (`ETHEREUM`
/// or `MATIC`), signed by the item's creator there, for `price` wei of
/// USD-pegged MANA. Returns the trade's id.
pub(super) async fn item_listing(
    pool: &PgPool,
    network: &str,
    chain_id: i64,
    contract: &str,
    item: &str,
    price: &str,
) -> String {
    let signer: String = sqlx::query_scalar(
        "SELECT creator FROM shop.items \
         WHERE network = lower($1) AND contract_address = $2 AND item_id = $3::text::numeric",
    )
    .bind(network)
    .bind(contract)
    .bind(item)
    .fetch_one(pool)
    .await
    .unwrap();
    let (id, _) = insert_trade_on(
        pool,
        network,
        chain_id,
        "public_item_order",
        &signer,
        Asset {
            asset_type: 4,
            contract: contract.into(),
            value: item.into(),
        },
        Asset {
            asset_type: 2,
            contract: listings::mana_token(chain_id).unwrap().into(),
            value: price.into(),
        },
    )
    .await;
    id
}

async fn insert_trade_on(
    pool: &PgPool,
    network: &str,
    chain_id: i64,
    kind: &str,
    signer: &str,
    sent: Asset,
    received: Asset,
) -> (String, String) {
    let id = uuid::Uuid::new_v4().to_string();
    let signature = format!("0x{}", tag()).to_lowercase();
    let hashed = listings::hashed_signature(&signature);
    sqlx::query(
        "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, effective_since, contract, created_at) \
         VALUES ($1::uuid, $7, $8, $2, $3, '{\"uses\": 1}'::jsonb, $4, $5::shop.trade_type, timezone('UTC', now()) + interval '30 days', timezone('UTC', now()) - interval '1 day', $6, timezone('UTC', now()))",
    )
    .bind(&id)
    .bind(&signature)
    .bind(&hashed)
    .bind(signer)
    .bind(kind)
    .bind(listings::offchain_marketplace_v3(chain_id).unwrap().address)
    .bind(network)
    .bind(chain_id)
    .execute(pool)
    .await
    .unwrap();
    for (direction, a) in [("sent", sent), ("received", received)] {
        let asset_id = uuid::Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) VALUES ($1::uuid, $2::uuid, $3::shop.asset_direction_type, $4, $5, $6, '')")
            .bind(&asset_id)
            .bind(&id)
            .bind(direction)
            .bind(a.asset_type as i16)
            .bind(&a.contract)
            .bind(signer)
            .execute(pool)
            .await
            .unwrap();
        let (table, column) = match a.asset_type {
            3 => ("trade_assets_erc721", "token_id"),
            4 => ("trade_assets_item", "item_id"),
            _ => ("trade_assets_erc20", "amount"),
        };
        let cast = if a.asset_type == 1 || a.asset_type == 2 {
            "::numeric"
        } else {
            ""
        };
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO shop.{table} (asset_id, {column}) VALUES ($1::uuid, $2{cast})"
        )))
        .bind(&asset_id)
        .bind(&a.value)
        .execute(pool)
        .await
        .unwrap();
    }
    if matches!(kind, "public_item_order" | "public_nft_order") {
        crate::test_db::open_trade_verdict(pool, &id).await;
    }
    (id, hashed)
}

async fn delete_trade(pool: &PgPool, id: &str) {
    sqlx::query("DELETE FROM shop.trade_cancellations WHERE target_hashed_signature IN (SELECT hashed_signature FROM shop.trades WHERE id = $1::uuid)").bind(id).execute(pool).await.unwrap();
    sqlx::query("DELETE FROM shop.trades WHERE id = $1::uuid")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

async fn cleanup_mirror(pool: &PgPool, contracts: &[String]) {
    sqlx::query("DELETE FROM shop.picks WHERE split_part(item_id, '-', 1) = ANY($1)")
        .bind(contracts)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM shop.items WHERE contract_address = ANY($1)")
        .bind(contracts)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM shop.collections WHERE contract_address = ANY($1)")
        .bind(contracts)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn upgrading_a_completed_mainnet_mirror_keeps_the_catalogue_available() {
    let url = format!("{}missing", serve_graph(FakeGraph::new()).await);
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    sqlx::query("INSERT INTO shop.mirror_state(mirror,network,source_url,last_complete_pass_at,last_complete_pass_rows,cursor_id)
                 VALUES ('items','matic',$1,timezone('UTC',now()),17,'old-key'),
                        ('collections','ethereum','https://subgraph.decentraland.org/collections-ethereum-mainnet',timezone('UTC',now()),19,'key')")
        .bind(&url).execute(&state.pool).await.unwrap();
    sqlx::raw_sql(include_str!(concat!(
        env!("DCL_ONE_ROOT"),
        "/schemas/migrations/0070_shop_mirror_chain.sql"
    )))
    .execute(&state.pool)
    .await
    .unwrap();
    assert!(
        super::nft_index::mirror_complete(&state.pool, super::chain_walk::ChainNet::Ethereum, 1)
            .await
    );
    sqlx::query("UPDATE shop.mirror_state SET pass_started_at=last_complete_pass_at+interval '1 second' WHERE mirror='items'")
        .execute(&state.pool).await.unwrap();
    let before = mirrors::load(
        &state.pool,
        mirrors::Mirror::Items,
        super::graph::Network::Matic,
    )
    .await
    .unwrap()
    .unwrap();
    // The first page at the custom mainnet source fails. The already served
    // copy and the keyset for its in-progress pass must survive a retry.
    let jobs = crate::jobs::Jobs::new();
    let ctx = job_ctx(&jobs).await;
    assert!(
        mirrors::run_tick(&state, mirrors::Mirror::Items, &ctx)
            .await
            .is_err()
    );
    let after = mirrors::load(
        &state.pool,
        mirrors::Mirror::Items,
        super::graph::Network::Matic,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(after.chain_id, Some(137));
    assert_eq!(after.last_complete_pass_at, before.last_complete_pass_at);
    assert_eq!(after.last_complete_pass_rows, Some(17));
    assert_eq!(after.cursor_id.as_deref(), Some("old-key"));
    assert!(items_ready(&state).await.is_ok());
    own.drop().await;
}

#[tokio::test]
async fn the_mirrors_walk_the_subgraph_and_every_market_route_answers_over_them() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let (c1, c2, c_nft) = (contract_of(&t, 1), contract_of(&t, 2), contract_of(&t, 3));
    let v3_minter = listings::offchain_marketplace_v3(137).unwrap().address;

    let mut collections = vec![
        mirrors::collections::fixture(&c1, "First", CREATOR, true),
        mirrors::collections::fixture(&c2, "Second", CREATOR, true),
    ];
    for c in &mut collections {
        c["minters"] = json!([v3_minter]);
    }
    up.set("collections", collections);
    let items: Vec<Value> = (0..ITEM_ROWS)
        .map(|i| {
            let (contract, kind) = if i % 5 == 0 {
                (&c2, "emote_v1")
            } else {
                (&c1, "wearable_v2")
            };
            let mut row =
                mirrors::items::fixture(contract, &i.to_string(), kind, &format!("Item {i:04}"));
            row["updatedAt"] = json!((1_700_000_000 + i as i64 / 3).to_string());
            row
        })
        .collect();
    up.set("items", items);

    let jobs = crate::jobs::Jobs::new();
    let ctx = job_ctx(&jobs).await;
    let _mirror_rows = MIRROR_STATE_LOCK.lock().await;
    sqlx::query("DELETE FROM shop.mirror_state WHERE mirror IN ('collections', 'items')")
        .execute(&pool)
        .await
        .unwrap();

    // Before any pass the mirror-served routes answer the envelope, never an empty page.
    let (status, body) = get(market_router(state.clone()), "/v2/catalog?first=2").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "items-mirror");
    assert_eq!(body["configure"], "MARKETPLACE_MIRRORS_ENABLED");

    mirrors::run_tick(&state, mirrors::Mirror::Collections, &ctx)
        .await
        .unwrap();
    let c = mirrors::load(
        &pool,
        mirrors::Mirror::Collections,
        super::graph::Network::Matic,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        c.last_complete_pass_at.is_some() && c.rows_upserted == 2 && c.pages_fetched == 1,
        "{c:?}"
    );

    // Tick 1: one page of 1000 (the budget), the pass stays open at the persisted keyset.
    mirrors::run_tick(&state, mirrors::Mirror::Items, &ctx)
        .await
        .unwrap();
    let c = mirrors::load(&pool, mirrors::Mirror::Items, super::graph::Network::Matic)
        .await
        .unwrap()
        .unwrap();
    assert!(
        c.in_progress()
            && c.last_complete_pass_at.is_none()
            && c.pages_fetched == 1
            && c.rows_upserted == 1000,
        "{c:?}"
    );
    assert!(
        c.cursor_id
            .as_deref()
            .is_some_and(|id| id.starts_with(&c1) || id.starts_with(&c2))
            && c.cursor_updated_at.is_none(),
        "the id keyset is persisted per page (a whole walk, no updatedAt): {c:?}"
    );
    let (status, body) = get(market_router(state.clone()), "/v2/catalog?first=2").await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "no complete pass yet: {body}"
    );

    // Tick 2 fails upstream: the error lands on the row, the cursor does not move.
    up.fail_next_items_page.store(true, Ordering::SeqCst);
    let err = mirrors::run_tick(&state, mirrors::Mirror::Items, &ctx)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("items mirror"), "{err}");
    up.fail_next_items_page.store(false, Ordering::SeqCst);
    let c = mirrors::load(&pool, mirrors::Mirror::Items, super::graph::Network::Matic)
        .await
        .unwrap()
        .unwrap();
    assert!(c.last_error.is_some() && c.pages_fetched == 1, "{c:?}");

    // Tick 3 resumes at the keyset: the short page completes the pass and only the tail was re-read.
    up.requests.lock().unwrap().clear();
    mirrors::run_tick(&state, mirrors::Mirror::Items, &ctx)
        .await
        .unwrap();
    assert_eq!(
        up.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.as_str() == "items")
            .count(),
        1
    );
    let c = mirrors::load(&pool, mirrors::Mirror::Items, super::graph::Network::Matic)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !c.in_progress() && c.last_complete_pass_at.is_some() && c.last_error.is_none(),
        "{c:?}"
    );
    assert_eq!((c.pages_fetched, c.rows_upserted), (2, ITEM_ROWS as i64));
    let mirrored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM shop.items WHERE contract_address = ANY($1)")
            .bind(vec![c1.clone(), c2.clone()])
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(mirrored, ITEM_ROWS as i64);
    // The resale's item: the feed joins every trade to its mirrored item.
    sqlx::query(
        "INSERT INTO shop.items SELECT (jsonb_populate_record(NULL::shop.items, to_jsonb(i) \
           || jsonb_build_object('contract_address', $2::text, 'item_id', 2, 'urn', $3::text))).* \
         FROM shop.items i WHERE i.contract_address = $1 AND i.item_id = 1",
    )
    .bind(&c1)
    .bind(&c_nft)
    .bind(format!("urn:decentraland:matic:collections-v2:{c_nft}:2"))
    .execute(&pool)
    .await
    .unwrap();

    // A native (USD-pegged) primary listing, a MANA nft resale and a bid over the mirrored items.
    let (primary_id, primary_hash) = insert_trade(
        &pool,
        "public_item_order",
        CREATOR,
        Asset {
            asset_type: 4,
            contract: c1.clone(),
            value: "1".into(),
        },
        Asset {
            asset_type: 2,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "250000000000000000".into(),
        },
    )
    .await;
    let token_1_of_item_2 = format!(
        "{}",
        alloy_primitives::U256::from(2u64) << 216u32 | alloy_primitives::U256::from(7u64)
    );
    let (status, body) = get(
        market_router(state.clone()),
        "/v1/prices?assetType=nft&category=wearable",
    )
    .await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "the nft leg waits for the nft index to publish"
    );
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', $1, $2::numeric, $3, 2, 7, 10, 1700000000, 10, 0, 1700000000)",
    )
    .bind(&c_nft)
    .bind(&token_1_of_item_2)
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();
    let (resale_id, _) = insert_trade(
        &pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: c_nft.clone(),
            value: token_1_of_item_2,
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "3000000000000000000".into(),
        },
    )
    .await;
    let (bid_id, _) = insert_trade(
        &pool,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 4,
            contract: c1.clone(),
            value: "3".into(),
        },
    )
    .await;

    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    let app = || market_router(state.clone());

    // The catalog, its v1 shape and the picks join.
    let (status, body) = get(
        app(),
        &format!("/v2/catalog?first=2&contractAddress={c1}&sortBy=newest"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 2);
    assert!(body["total"].as_i64().unwrap() >= 800, "{}", body["total"]);
    let first = &body["data"][0];
    assert_eq!(first["contractAddress"], c1);
    assert_eq!(
        first["isOnSale"], true,
        "a store-minted item with stock is on sale: {first}"
    );
    assert!(
        ["5000000000000000000", "250000000000000000"].contains(&first["price"].as_str().unwrap()),
        "the store price, or the open v3 listing's: {first}"
    );
    assert_eq!(first["network"], "MATIC");
    assert!(
        first["urn"]
            .as_str()
            .unwrap()
            .starts_with("urn:decentraland:matic:collections-v2:")
    );
    assert!(first.get("picks").is_some());
    let (status, body) = get(app(), &format!("/v2/catalog?id={c1}-1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["id"], format!("{c1}-1"));
    assert_eq!(
        body["data"][0]["tradeId"].as_str(),
        Some(primary_id.as_str()),
        "the v3 primary listing rides the item: {}",
        body["data"][0]
    );
    let (status, body) = get(
        app(),
        &format!("/v1/catalog?first=1&contractAddress={c2}&category=emote"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"][0]["data"]["emote"]["loop"].is_boolean(),
        "{}",
        body["data"][0]
    );

    // /v1/items and the credit-priced /v3/catalog/items: the credit routes need a
    // MANA spot younger than the budget (the price envelope otherwise, never a
    // constant rate); one is seeded at 0.02 and swept at the end.
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=3&sortBy=cheapest"),
    )
    .await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("mana-price-poll")),
        "no spot, no credit price: {body}"
    );
    let _spot = crate::price::test_support::SNAPSHOTS.lock().await;
    sqlx::query("INSERT INTO economy.price_snapshots (source, mana_usd, taken_at) VALUES ('coingecko', 0.02, timezone('UTC', now()))").execute(&pool).await.unwrap();
    state.readers.clear();
    let (status, body) = get(app(), &format!("/v1/items?contractAddress={c1}&itemId=4")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (body["data"][0]["itemId"].as_str(), body["total"].as_i64()),
        (Some("4"), Some(1))
    );
    assert_eq!(body["data"][0]["data"]["wearable"]["category"], "hat");
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=3&sortBy=cheapest"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"][0]["priceCredits"], 1,
        "5 MANA at the seeded 0.02 spot is one credit: {}",
        body["data"][0]
    );
    // A price no credit amount can hold (Amoy carries an item at 2^256-1 wei)
    // leaves its row in the page, priced in no credits, instead of failing the
    // whole page on the bigint cast.
    let priced = body["data"][0]["itemId"].as_str().unwrap().to_string();
    let price: String = sqlx::query_scalar(
        "SELECT price::text FROM shop.items WHERE contract_address = $1 AND item_id = $2::numeric",
    )
    .bind(c1.clone())
    .bind(&priced)
    .fetch_one(&pool)
    .await
    .unwrap();
    let set_price = |value: String| {
        sqlx::query(
            "UPDATE shop.items SET price = $1::numeric WHERE contract_address = $2 AND item_id = $3::numeric",
        )
        .bind(value)
        .bind(c1.clone())
        .bind(priced.clone())
        .execute(&pool)
    };
    set_price(
        "115792089237316195423570985008687907853269984665640564039457584007913129639935".into(),
    )
    .await
    .unwrap();
    state.readers.clear();
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=1000"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an absurd price fails no page: {body}"
    );
    let row = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["itemId"] == priced.as_str())
        .cloned()
        .unwrap_or_else(|| panic!("item {priced} stays in the page: {body}"));
    assert_eq!(row["priceCredits"], 0, "priced in no credits: {row}");
    set_price(price).await.unwrap();
    state.readers.clear();
    // isOnSale=false is the complement of isOnSale=true, not the whole list:
    // item 4 sold out is the one item of c1 not on sale.
    let sold_out = |available: i32| {
        sqlx::query(
            "UPDATE shop.items SET available = $1 WHERE contract_address = $2 AND item_id = '4'",
        )
        .bind(available)
        .bind(c1.clone())
        .execute(&pool)
    };
    let stock: i32 = sqlx::query_scalar(
        "SELECT available::int FROM shop.items WHERE contract_address = $1 AND item_id = '4'",
    )
    .bind(c1.clone())
    .fetch_one(&pool)
    .await
    .unwrap();
    sold_out(0).await.unwrap();
    state.readers.clear();
    let total = |body: &Value| body["total"].as_i64().unwrap();
    let (_, all) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=1000"),
    )
    .await;
    let (_, on) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=1000&isOnSale=true"),
    )
    .await;
    let (status, off) = get(
        app(),
        &format!("/v3/catalog/items?contractAddress={c1}&first=1000&isOnSale=false"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{off}");
    assert_eq!(total(&off), 1, "{off}");
    assert_eq!(off["data"][0]["itemId"], "4", "{off}");
    assert_eq!(off["data"][0]["isOnSale"], false, "{off}");
    assert_eq!(
        total(&on) + total(&off),
        total(&all),
        "on {} / all {}",
        total(&on),
        total(&all)
    );
    sold_out(stock).await.unwrap();
    state.readers.clear();

    // The collections mirror behind /v1/contracts and /v1/collections.
    let (status, body) = get(app(), "/v1/contracts?first=1000").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["address"] == c1 && c["name"] == "First"),
        "{body}"
    );
    let (status, body) = get(app(), &format!("/v1/collections?contractAddress={c2}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"][0]["name"].as_str(),
            body["data"][0]["chainId"].as_i64()
        ),
        (Some("Second"), Some(137))
    );

    // The shop feeds: the native listing in credits, the store mints in the unified item feed.
    let (status, body) = get(app(), &format!("/v3/catalog/shop?contractAddress={c1}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    let listing = &body["data"][0];
    assert_eq!(listing["tradeId"].as_str(), Some(primary_id.as_str()));
    assert_eq!(
        (
            listing["priceCredits"].as_i64(),
            listing["listingType"].as_str(),
            listing["gender"].as_str()
        ),
        (Some(3), Some("primary"), Some("male"))
    );
    assert!(listing["coupon"].is_null() && listing["compareAtCredits"].is_null());
    // `creator` takes a comma-separated list, any of which matches, in any case (the Shop's creators filter).
    let stranger = "0x00000000000000000000000000000000000000aa";
    for feed in ["/v3/catalog/shop?", "/v3/catalog/unified?groupBy=item&"] {
        let (_, all) = get(app(), &format!("{feed}contractAddress={c1}")).await;
        let listed = all["total"].as_i64().unwrap();
        assert!(listed > 0, "{feed}: {all}");
        for (creators, want) in [
            (
                format!("{stranger},0x{}", CREATOR[2..].to_uppercase()),
                listed,
            ),
            (stranger.to_string(), 0),
        ] {
            let (status, body) = get(
                app(),
                &format!("{feed}contractAddress={c1}&creator={creators}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                body["total"].as_i64(),
                Some(want),
                "{feed}creator={creators}: {body}"
            );
        }
    }
    // The creator's live coupon discounts the listing, but only one signed
    // against the manager paired with the marketplace the listing settles on
    // (the V3 trade here): the bigger V2-manager coupon never applies.
    let mut coupon_ids: Vec<String> = Vec::new();
    for (manager, ppm) in [
        ("0x3fd3056ee72a2a85e9392fab3a450e7736536081", 700_000),
        ("0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813", 500_000),
    ] {
        let sig = format!("0x{}", tag());
        let id: String = sqlx::query_scalar(
            "INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, coupon_address, checks, \
                discount_type, discount_ppm, root, collections, effective_since, expires_at) \
             VALUES ('MATIC', 137, $1, $2, $2, $2, $3, '0xc914507fe297b2dddd1232ac3a8903f1c125e794', '{\"uses\": 10}'::jsonb, 1, $4, '0x00', ARRAY[$5], \
                timezone('UTC', now()) - interval '1 day', timezone('UTC', now()) + interval '1 day') RETURNING id::text",
        )
        .bind(CREATOR)
        .bind(&sig)
        .bind(manager)
        .bind(ppm)
        .bind(&c1)
        .fetch_one(&pool)
        .await
        .unwrap();
        coupon_ids.push(id);
    }
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/shop?contractAddress={c1}&discounted=true"),
    )
    .await;
    assert_eq!(
        (status, body["total"].as_i64()),
        (StatusCode::OK, Some(1)),
        "{body}"
    );
    let sale = &body["data"][0];
    assert_eq!(
        (
            sale["priceCredits"].as_i64(),
            sale["compareAtCredits"].as_i64()
        ),
        (Some(2), Some(3)),
        "half of 0.25 USD rounds up to 2 credits: {sale}"
    );
    assert_eq!(
        (
            sale["coupon"]["discount"].as_i64(),
            sale["coupon"]["couponManager"].as_str()
        ),
        (
            Some(500_000),
            Some("0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813")
        ),
        "{sale}"
    );
    assert_eq!(
        sale["coupon"]["proof"],
        json!([]),
        "a one-collection coupon needs no proof: {sale}"
    );
    assert!(
        sale["saleEndsAt"].as_i64().unwrap() > chrono::Utc::now().timestamp()
            && sale["saleUnitsLeft"].as_i64().unwrap() <= 10,
        "{sale}"
    );
    let (_, body) = get(
        app(),
        &format!("/v3/catalog/shop?contractAddress={c1}&discounted=false"),
    )
    .await;
    assert_eq!(
        body["total"], 0,
        "the discounted listing is not a full-price one: {body}"
    );
    sqlx::query("DELETE FROM shop.coupons WHERE id::text = ANY($1)")
        .bind(&coupon_ids)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&first=2&sortBy=cheapest"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let item = &body["data"][0];
    assert_eq!(
        (item["source"].as_str(), item["acquisition"].as_str()),
        (Some("legacy"), Some("store"))
    );
    assert!(
        item["tradeId"].is_null(),
        "a store mint has no trade: {item}"
    );
    assert_eq!(item["priceCredits"], 1);
    assert_eq!(item["manaWei"], "5000000000000000000");
    assert!(
        item["emoteLoop"].is_null() && item.get("emoteLoop").is_some(),
        "the key reaches the wire: {item}"
    );
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&itemId=1&source=native"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"][0]["tradeId"].as_str(),
            body["data"][0]["listingCount"].as_i64()
        ),
        (Some(primary_id.as_str()), Some(1))
    );
    // A resale row (the nft order) is MANA only: no credit price, whatever its listing carries (shop::guards::catalog).
    let (status, body) = get(app(), &format!("/v3/catalog/unified?contractAddress={c_nft}&includeLegacySecondary=true&listingType=secondary")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["total"].as_i64().unwrap() >= 1,
        "the resale listing is in the feed: {body}"
    );
    let resale = &body["data"][0];
    assert_eq!(
        (resale["listingType"].as_str(), resale["tradeId"].as_str()),
        (Some("secondary"), Some(resale_id.as_str())),
        "{resale}"
    );
    assert!(
        resale["priceCredits"].is_null() && resale.get("priceCredits").is_some(),
        "a resale row carries no credit price: {resale}"
    );
    assert_eq!(
        resale["manaWei"], "3000000000000000000",
        "its MANA price stays: {resale}"
    );
    // Unmirrored again: the order legs below read the resale without an item.
    sqlx::query("DELETE FROM shop.items WHERE contract_address = $1")
        .bind(&c_nft)
        .execute(&pool)
        .await
        .unwrap();
    // Individual items select alongside whole collections (a union), and an
    // empty collection set still shows the named items.
    let unified_total = |body: &Value| body["total"].as_i64().unwrap();
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&items={c2}-5,{c2}-0010,junk&first=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut picked: Vec<String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            format!(
                "{}-{}",
                d["contractAddress"].as_str().unwrap(),
                d["itemId"].as_str().unwrap()
            )
        })
        .collect();
    picked.sort();
    assert_eq!(
        picked,
        vec![format!("{c2}-10"), format!("{c2}-5")],
        "{body}"
    );
    // The emote attributes: c2's items 5 and 10 are emotes on sale; 5 loops
    // with sound, 10 plays once with props.
    let emote = |item: &'static str, looped: bool, sound: bool, geometry: bool| {
        sqlx::query("UPDATE shop.items SET emote_loop = $1, emote_has_sound = $2, emote_has_geometry = $3 WHERE contract_address = $4 AND item_id = $5::numeric")
            .bind(looped)
            .bind(sound)
            .bind(geometry)
            .bind(c2.clone())
            .bind(item)
            .execute(&pool)
    };
    emote("5", true, true, false).await.unwrap();
    emote("10", false, false, true).await.unwrap();
    let picked_with = |filter: &'static str| {
        let app = app();
        let uri =
            format!("/v3/catalog/unified?groupBy=item&items={c2}-5,{c2}-10&first=10&{filter}");
        async move {
            let (status, body) = get(app, &uri).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let mut ids: Vec<String> = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["itemId"].as_str().unwrap().to_string())
                .collect();
            ids.sort();
            ids
        }
    };
    assert_eq!(picked_with("emotePlayMode=loop").await, vec!["5"]);
    assert_eq!(picked_with("emotePlayMode=simple").await, vec!["10"]);
    assert_eq!(
        picked_with("emotePlayMode=loop&emotePlayMode=simple").await,
        vec!["10", "5"],
        "both modes is no filter"
    );
    assert_eq!(picked_with("emoteHasSound=true").await, vec!["5"]);
    assert_eq!(picked_with("emoteHasGeometry=true").await, vec!["10"]);
    assert!(
        picked_with("emoteHasSound=true&emoteHasGeometry=true")
            .await
            .is_empty()
    );
    let (_, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress=junk&items={c2}-5"),
    )
    .await;
    assert_eq!(unified_total(&body), 1, "{body}");
    let (_, body) = get(
        app(),
        "/v3/catalog/unified?groupBy=item&contractAddress=junk&items=junk",
    )
    .await;
    assert_eq!(
        unified_total(&body),
        0,
        "both named sets empty is an empty page: {body}"
    );
    let (_, only_c1) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&first=1"),
    )
    .await;
    let (_, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&items={c2}-5&first=1"),
    )
    .await;
    assert_eq!(unified_total(&body), unified_total(&only_c1) + 1, "{body}");
    let (status, body) = get(app(), "/v3/catalog/legacy?first=2&search=Item%200004").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["total"], 0,
        "no MANA-priced primary trade was listed: {body}"
    );
    let (status, body) = get(
        app(),
        &format!("/v3/catalog/related?contractAddress={c1}&itemId=1&first=3"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 3);
    assert!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["itemId"] != "1" && d["category"] == "wearable")
    );
    let (status, body) = get(app(), &format!("/v3/catalog/importable?seller={CREATOR}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"].as_array().unwrap().is_empty(),
        "the native listing is not a MANA listing: {body}"
    );
    let (status, body) = get(app(), "/v1/coupons").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("A valid signer address is required")
        ),
        "the coupon store is served: a signer is required"
    );

    // The price histogram over the on-sale items.
    let (status, body) = get(
        app(),
        &format!("/v1/prices?contractAddress={c1}&category=wearable"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"]["5000000000000000000"].as_i64().unwrap() >= 800,
        "{body}"
    );
    // A memo is filed under every mirror pass it read, not only the oldest:
    // Polygon's newer pass with a new price answers the new histogram,
    // though Ethereum's older pass stays the oldest.
    let pass = |network: &'static str, minutes_ago: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE shop.mirror_state SET last_complete_pass_at = \
                   date_trunc('second', timezone('UTC', now())) - make_interval(mins => $2) \
                 WHERE network = $1",
            )
            .bind(network)
            .bind(minutes_ago)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    pass("ethereum", 3).await;
    pass("matic", 2).await;
    let prices_uri = format!("/v1/prices?contractAddress={c1}&category=wearable");
    let (_, warm) = get(app(), &prices_uri).await;
    let repriced: Vec<String> = sqlx::query_scalar(
        "UPDATE shop.items SET price = 7000000000000000000 \
         WHERE contract_address = $1 AND price = 5000000000000000000 RETURNING item_id::text",
    )
    .bind(&c1)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(!repriced.is_empty());
    pass("matic", 1).await;
    let (status, fresh) = get(app(), &prices_uri).await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert!(
        fresh["data"]["7000000000000000000"].as_i64().is_some(),
        "{fresh}"
    );
    assert_ne!(warm, fresh);
    sqlx::query(
        "UPDATE shop.items SET price = 5000000000000000000 \
         WHERE contract_address = $1 AND item_id::text = ANY($2)",
    )
    .bind(&c1)
    .bind(&repriced)
    .execute(&pool)
    .await
    .unwrap();

    // The readers: canned subgraph rows merged with the mirror legs.
    let now_s = chrono::Utc::now().timestamp();
    let far = (now_s + 86_400 * 30) * 1000;
    // The legacy order book is the nft index's on this walking node: the
    // order sits in `shop.legacy_order`, and its contract is a collection
    // the node serves (kept only around the order routes below).
    sqlx::query(
        "INSERT INTO shop.collections SELECT (jsonb_populate_record(NULL::shop.collections, to_jsonb(c) \
           || jsonb_build_object('contract_address', $2::text))).* FROM shop.collections c WHERE c.network = 'matic' AND c.contract_address = $1",
    )
    .bind(&c1)
    .bind(&c_nft)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status, \
             created_block, created_log, created_at, updated_block, updated_log, updated_at) \
         VALUES ('matic', '0x480a0f4e360e8964e68858dd231c2922f1df45ef', 'legacy-order-1', $1, 5, $2, 1000000000000000000, $3, 'open', 1, 0, $4, 1, 0, $4)",
    )
    .bind(&c_nft)
    .bind(WALLET_A)
    .bind(far)
    .bind(now_s - 100)
    .execute(&pool)
    .await
    .unwrap();
    up.set("bids", vec![json!({ "id": "legacy-bid-1", "bidAddress": "0xb1d", "nftAddress": c_nft, "tokenId": "5", "bidder": WALLET_B, "seller": WALLET_A, "price": "2000000000000000000", "fingerprint": "0x", "status": "open", "blockchainId": "bid-1", "blockNumber": "1", "expiresAt": far.to_string(), "createdAt": (now_s - 1000).to_string(), "updatedAt": (now_s - 1000).to_string() })]);
    // The trending signal: six sales of c1's item 1 in the last hours, the
    // even ones primary mints.
    let sale = |i: i64| {
        signal_sale(
            super::chain_walk::ChainNet::Matic,
            i,
            now_s - 3600 * i,
            if i % 2 == 0 { "store" } else { "order" },
            &c1,
            "1",
            "5000000000000000000",
        )
    };
    up.set("accounts", vec![json!({ "id": WALLET_A, "address": WALLET_A, "sales": 3, "purchases": 1, "spent": "5", "earned": "30", "royalties": "0", "collections": 1, "primarySales": 2, "primarySalesEarned": "20", "uniqueCollectorsTotal": 2, "uniqueAndMythicItemsTotal": 0, "creatorsSupportedTotal": 1 }), json!({ "id": WALLET_B, "address": WALLET_B, "sales": 1, "purchases": 4, "spent": "50", "earned": "1", "royalties": "0", "collections": 0, "primarySales": 0, "primarySalesEarned": "0", "uniqueCollectorsTotal": 0, "uniqueAndMythicItemsTotal": 3, "creatorsSupportedTotal": 2 })]);
    up.set("itemsDayDatas", vec![json!({ "id": format!("19000-{c1}-1"), "sales": 2, "volume": "10", "searchWearableCategory": "hat" }), json!({ "id": format!("19001-{c1}-1"), "sales": 1, "volume": "5", "searchWearableCategory": "hat" })]);
    up.set("analyticsDayDatas", vec![json!({ "id": "19001", "date": now_s - 100, "sales": 4, "volume": "40", "creatorsEarnings": "1", "daoEarnings": "2" })]);
    let owned_urn = format!("urn:decentraland:matic:collections-v2:{c1}:4");
    // The graph's holder of c1's item 4 (token "4"), which a walking node's
    // `/v1/owners` does not read: it answers the nft index's copy below.
    up.set("nfts", vec![
        json!({ "id": format!("{c1}-{}", "4"), "tokenId": "4", "contractAddress": c1, "category": "wearable", "itemType": "wearable_v2", "urn": owned_urn, "image": "", "issuedId": "1", "itemBlockchainId": "4", "transferredAt": "1700000000", "createdAt": "1700000000", "updatedAt": "1700000001", "soldAt": "0", "owner": { "address": WALLET_A }, "item": { "id": format!("{c1}-4"), "rarity": "epic", "price": "5000000000000000000" }, "metadata": { "wearable": { "name": "Item 0004", "description": "a hat", "category": "hat", "rarity": "epic", "bodyShapes": ["BaseMale"] }, "emote": null }, "activeOrder": null }),
    ]);
    // The nft index publishes; WALLET_A holds copy 1 of c1's item 4 there.
    super::owned_items::test_support::publish(
        &state.pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    let owned_token = (alloy_primitives::U256::from(4u64) << 216u32
        | alloy_primitives::U256::from(1u64))
    .to_string();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', $1, $2::numeric, $3, 4, 1, 10, 1700000000, 10, 0, 1700000000)",
    )
    .bind(&c1)
    .bind(&owned_token)
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.usage_grants (grantee_address, urn, token_id, collection, category, unlock_at) VALUES ($1, $2, '9', $3, 'wearable', timezone('UTC', now()) + interval '2 days')")
        .bind(WALLET_A)
        .bind(format!("urn:decentraland:matic:collections-v2:{c1}:6"))
        .bind(&c1)
        .execute(&pool)
        .await
        .unwrap();
    // The nft rows above are the published fold.
    republish_nft(&pool).await;

    let (status, body) = get(
        app(),
        &format!("/v1/orders?contractAddress={c_nft}&sortBy=cheapest"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["total"], "2",
        "the legacy order and the mirrored v3 resale: {body}"
    );
    assert_eq!(body["data"][0]["id"], "legacy-order-1");
    assert_eq!(
        body["data"][1]["tradeId"].as_str(),
        Some(resale_id.as_str())
    );
    // The item filter reads the order's Polygon token range: token 5 is
    // copy 5 of item 0. The route takes the network from the request or
    // from the collection of `contractAddress`.
    for (query, listed) in [
        ("itemId=0", true),
        ("itemId=0&network=MATIC", true),
        ("itemId=0&network=ETHEREUM", false),
        ("itemId=1", false),
        ("itemId=1&network=MATIC", false),
    ] {
        let (status, body) = get(
            app(),
            &format!("/v1/orders?contractAddress={c_nft}&{query}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{query}: {body}");
        let found = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|order| order["id"] == "legacy-order-1");
        assert_eq!(found, listed, "{query}: {body}");
    }
    // A composite item with no contract address names no network: the
    // legacy leg takes the network of the item's collection.
    for (item, listed) in [(0, true), (1, false)] {
        for sort in ["", "&sortBy=issued_id_asc&first=1"] {
            let (status, body) =
                get(app(), &format!("/v1/orders?itemId={c_nft}-{item}{sort}")).await;
            assert_eq!(status, StatusCode::OK, "{item}{sort}: {body}");
            let found = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|order| order["id"] == "legacy-order-1");
            assert_eq!(found, listed, "{item}{sort}: {body}");
        }
    }
    // `/v1/nfts` gives a token with no legacy order its open v3 listing,
    // but only one its current owner signed.
    let resold_token = format!(
        "{}",
        alloy_primitives::U256::from(2u64) << 216u32 | alloy_primitives::U256::from(7u64)
    );
    let wanted = |owner: &str| {
        vec![(
            "matic".to_string(),
            c_nft.to_ascii_lowercase(),
            resold_token.clone(),
            owner.to_string(),
        )]
    };
    let listed = super::orders::open_trade_orders(&state, &wanted(WALLET_A))
        .await
        .unwrap();
    let order = listed
        .get(&(
            "matic".to_string(),
            c_nft.to_ascii_lowercase(),
            resold_token.clone(),
        ))
        .expect("the owner's open listing");
    assert_eq!(
        (order.id.as_str(), order.trade_id.as_deref()),
        (resale_id.as_str(), Some(resale_id.as_str()))
    );
    assert_eq!(order.price, "3000000000000000000");
    assert!(
        super::orders::open_trade_orders(&state, &wanted(CREATOR))
            .await
            .unwrap()
            .is_empty(),
        "a listing its signer no longer owns is not the token's order"
    );
    assert_eq!(body["data"][1]["issuedId"], "7");
    let (status, body) = get(app(), &format!("/v1/orders/open-by-items?item={c_nft}-2")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["total"], "1",
        "only the token whose id encodes item 2: {body}"
    );
    sqlx::query("DELETE FROM shop.collections WHERE network = 'matic' AND contract_address = $1")
        .bind(&c_nft)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(app(), "/v1/bids?sortBy=most_expensive").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["data"]["results"].as_array().unwrap();
    assert!(
        results
            .iter()
            .any(|b| b["id"] == bid_id && b["seller"] == CREATOR && b["itemId"] == "3"),
        "the mirror bid names the item's creator: {body}"
    );
    assert!(
        results
            .iter()
            .any(|b| b["id"] == "legacy-bid-1" && b["bidAddress"] == "0xb1d")
    );
    assert_eq!(results[0]["id"], bid_id, "9 MANA before 2 MANA");
    // A configured graph with rows cannot supply an unpublished sales index.
    for path in [
        "/v1/sales?first=2&type=mint".to_string(),
        "/v1/accounts?sortBy=most_spent&first=1".to_string(),
        format!("/v1/sales/summary?seller={CREATOR}"),
    ] {
        let (status, body) = get(app(), &path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["source"], "sales-index");
    }
    let (status, body) = get(app(), &format!("/v1/owners?contractAddress={c1}&itemId=4")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "data": [{ "issuedId": "1", "ownerId": WALLET_A, "tokenId": owned_token }], "total": 1 })
    );
    for path in [
        "/v1/rankings/wearables/week?first=1",
        "/v1/rankings/creators/all?first=1",
        "/v1/rankings/collectors/all?sortBy=most_sales",
        "/v1/volume/week",
        "/v1/volume/all",
    ] {
        let (status, body) = get(app(), path).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path} {body}");
        assert_eq!(body["source"], "sales-index");
    }
    let (status, body) = get(app(), "/v1/nfts?first=1&category=wearable").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"][0]["nft"]["id"].as_str(),
            body["total"].as_i64()
        ),
        (Some(format!("{c1}-{owned_token}").as_str()), Some(1))
    );
    publish_sales(&pool, &(1..=6).map(sale).collect::<Vec<_>>()).await;
    // The trending readers on a state that serves the sales index.
    let selling = with_sales(&state);
    let app = || market_router(selling.clone());
    let (status, body) = get(app(), "/v1/trendings?size=3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["id"], format!("{c1}-1"));
    let (status, body) = get(app(), "/v3/catalog/trending?first=3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"][0]["itemId"].as_str(),
            body["data"][0]["trendingSales"].as_i64()
        ),
        (Some("1"), Some(6))
    );
    let (status, body) = get(app(), "/v3/catalog/suggested?first=2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["personalized"].as_bool(),
            body["data"][0]["reason"]["kind"].as_str()
        ),
        (Some(false), Some("trending"))
    );
    let (status, body) = get(app(), "/v3/catalog/creators?days=7").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["id"], CREATOR);
    assert!(
        body["data"][0]["items"].as_i64().unwrap() >= 800 && body["data"][0]["sales"] == 6,
        "{body}"
    );

    // Every catalogue route answers on a pool of one connection: no request
    // waits on a second connection while its catalogue read holds the first.
    // Each answer, cold, is the one a cold state on a wide pool gives (a leg
    // that timed out on the pool would answer 200 with fewer rows), and each
    // request must finish well inside the pool's acquire timeout (a wait for
    // a second connection panics here rather than degrade).
    let cold = |p: sqlx::PgPool| {
        let st = Arc::new(super::MarketplaceState::new(
            p,
            crate::http::Outbound::for_tests(),
            sales_settings(&state),
        ));
        st.test_allow_loopback.store(true, Ordering::Relaxed);
        st
    };
    let single = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(20))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let one = cold(single.clone());
    let wide = cold(pool.clone());
    let routes = [
        "/v1/catalog?first=2".to_string(),
        "/v2/catalog?first=2".to_string(),
        format!("/v1/items?contractAddress={c1}&itemId=1"),
        format!("/v3/catalog/items?contractAddress={c1}&first=3"),
        "/v1/trendings?size=3".to_string(),
        format!("/v1/prices?contractAddress={c1}&category=wearable"),
        format!("/v3/catalog/shop?contractAddress={c1}"),
        "/v3/catalog/legacy?first=2&search=Item%200004".to_string(),
        "/v3/catalog/unified?groupBy=item&first=3".to_string(),
        "/v3/catalog/trending?first=3".to_string(),
        "/v3/catalog/creators?days=7".to_string(),
        "/v3/catalog/suggested?first=2".to_string(),
        format!("/v3/catalog/related?contractAddress={c1}&itemId=1&first=3"),
        format!("/v3/catalog/importable?seller={CREATOR}"),
        "/v3/catalog/suggest?search=item".to_string(),
        format!("/v1/collections?contractAddress={c2}"),
        "/v1/contracts?first=1000".to_string(),
    ];
    let lambdas = [
        "/lambdas/collections".to_string(),
        "/lambdas/collections/wearables?textSearch=item".to_string(),
    ];
    let on = |st: &Arc<super::MarketplaceState>, uri: &str| {
        if uri.starts_with("/lambdas/") {
            super::router(st.clone())
        } else {
            market_router(st.clone())
        }
    };
    // This fixture lists no MANA-priced trade (legacy, importable) and
    // deploys no wearable entity (lambdas wearables: its one-connection
    // answer with rows is `cold_wearables_answer_the_base_leg_on_a_one_
    // connection_pool`); their bodies are still compared.
    const EMPTY_BY_FIXTURE: [&str; 3] = [
        "/v3/catalog/legacy?first=2&search=Item%200004",
        "/v3/catalog/importable?seller=0xcccccccccccccccccccccccccccccccccccccccc",
        "/lambdas/collections/wearables?textSearch=item",
    ];
    let mut empty = Vec::new();
    for uri in routes.iter().chain(&lambdas) {
        let (status, expected) = get(on(&wide, uri), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri} (wide pool): {expected}");
        fn has_rows(v: &Value) -> bool {
            match v {
                Value::Array(a) => !a.is_empty(),
                // `/v1/prices` answers its buckets as a `data` map.
                Value::Object(o) => o.iter().any(|(k, v)| {
                    has_rows(v) || (k == "data" && v.as_object().is_some_and(|d| !d.is_empty()))
                }),
                _ => false,
            }
        }
        if !has_rows(&expected) && !EMPTY_BY_FIXTURE.contains(&uri.as_str()) {
            empty.push(format!("{uri}: {expected}"));
        }
        let (status, body) = tokio::time::timeout(Duration::from_secs(10), get(on(&one, uri), uri))
            .await
            .unwrap_or_else(|_| panic!("{uri} waited on the pool"));
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
        assert_eq!(body, expected, "{uri} answered otherwise on one connection");
    }
    assert!(empty.is_empty(), "routes that answered no rows: {empty:#?}");
    drop((one, wide));
    single.close().await;

    let (status, body) = get(
        app(),
        &format!(
            "/v1/users/{}/wearables",
            WALLET_A.to_uppercase().replace("0X", "0x")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let elements = body["data"]["elements"].as_array().unwrap();
    assert_eq!(
        (
            elements.len(),
            body["data"]["totalItems"].as_i64(),
            body["data"]["page"].as_i64()
        ),
        (1, Some(1), Some(1)),
        "a row left in shop.usage_grants is not a listed copy: {body}"
    );
    assert_eq!(elements[0]["urn"], owned_urn);
    assert!(elements[0].get("status").is_none());
    let (status, body) = get(
        app(),
        &format!("/v1/users/{WALLET_A}/wearables/grouped?orderBy=name&direction=asc"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"]["elements"][0]["amount"].as_str(),
            body["data"]["elements"][0]["itemType"].as_str()
        ),
        (Some("1"), Some("wearable_v2"))
    );
    let (status, body) = get(app(), &format!("/v1/users/{WALLET_A}/wearables/urn-token")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["elements"][0]["tokenId"], owned_token.as_str());
    // The NAMEs read the nft index this node walks (no subgraph asked):
    // the wallet holds none.
    let (status, body) = get(app(), &format!("/v1/users/{WALLET_A}/names")).await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(0)),
        "{body}"
    );

    // A marketplace the collection does not list as a minter cannot mint: every leg drops its order.
    let set_minter = |minter: &'static str| {
        let (pool, c1) = (pool.clone(), c1.clone());
        async move {
            sqlx::query(
                "UPDATE shop.collections SET minters = ARRAY[$2] WHERE contract_address = $1",
            )
            .bind(&c1)
            .bind(minter)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    set_minter(listings::offchain_marketplace_v2(137).unwrap().address).await;
    selling.readers.clear();
    let (status, body) = get(app(), &format!("/v1/items?contractAddress={c1}&itemId=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"][0]["tradeId"].is_null(), "{}", body["data"][0]);
    let (status, body) = get(app(), &format!("/v2/catalog?id={c1}-1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"][0]["tradeId"].is_null(), "{}", body["data"][0]);
    let (status, body) = get(app(), &format!("/v3/catalog/shop?contractAddress={c1}")).await;
    assert_eq!(
        (status, body["total"].as_i64()),
        (StatusCode::OK, Some(0)),
        "{body}"
    );
    set_minter(listings::offchain_marketplace_v3(137).unwrap().address).await;
    selling.readers.clear();
    let (status, body) = get(app(), &format!("/v1/items?contractAddress={c1}&itemId=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"][0]["tradeId"].as_str(),
        Some(primary_id.as_str()),
        "{}",
        body["data"][0]
    );

    // Warm the trending rail before the cancellation.
    selling.readers.clear();
    let (status, trending) = get(app(), "/v3/catalog/trending?first=3").await;
    assert_eq!(status, StatusCode::OK, "{trending}");
    // An operator cancellation drops the listing from every leg.
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/listings/order/{primary_hash}/force-cancel"),
        bearer("s3cr3t"),
        Some(json!({ "reason": "test" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["target_hash"], primary_hash);
    let (status, body) = get(app(), &format!("/v3/catalog/shop?contractAddress={c1}")).await;
    assert_eq!(
        (status, body["total"].as_i64()),
        (StatusCode::OK, Some(0)),
        "{body}"
    );
    let (status, body) = get(app(), &format!("/v2/catalog?id={c1}-1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"][0]["tradeId"].is_null(), "{}", body["data"][0]);
    // Both the item read and the warm trending rail drop the cancelled listing.
    let (_, body) = get(
        app(),
        &format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&itemId=1&source=native"),
    )
    .await;
    assert_eq!(unified_total(&body), 0, "{body}");
    let carries_primary = |body: &Value| {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["tradeId"] == primary_id.as_str())
    };
    assert!(carries_primary(&trending), "{trending}");
    let (_, body) = get(app(), "/v3/catalog/trending?first=3").await;
    assert!(!carries_primary(&body), "{body}");
    // No feed reads the creator directory: a browse read and the trending rail read their page's
    // profiles only.
    use super::readers::Ttl;
    let directory = super::search::directory_key("mirror");
    selling.readers.clear();
    for uri in [
        format!("/v3/catalog/unified?groupBy=item&contractAddress={c1}&itemId=1&source=native"),
        "/v3/catalog/unified?groupBy=item&first=3".to_string(),
        "/v3/catalog/trending?first=3".to_string(),
    ] {
        let (status, body) = get(app(), &uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    assert!(
        !selling.readers.holds(Ttl::M15, &directory),
        "a feed starts no directory read"
    );

    // The feeds apply the profile denylist per response and require revalidation.
    let profile_entity = format!("bafyprofile{t}");
    sqlx::query(
        "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
         VALUES ($1, 'v3', 'profile', $2, $3::json, now(), ARRAY[$1], now(), '[]'::json)",
    )
    .bind(CREATOR)
    .bind(&profile_entity)
    .bind(json!({ "v": { "avatars": [{ "name": "Creatorname", "avatar": { "snapshots": { "face256": "bafyface" } } }] } }).to_string())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'profile')")
        .bind(CREATOR)
        .bind(&profile_entity)
        .execute(&pool)
        .await
        .unwrap();
    selling.readers.clear();
    // With no directory read: each feed reads its page's profiles on its own snapshot.
    let feeds = [
        "/v3/catalog/unified?groupBy=item&first=12",
        "/v3/catalog/trending?first=10&days=3650",
        "/v3/catalog/creators?days=7",
    ];
    let creator_profile = |body: &Value| {
        let rows = body["data"].as_array().unwrap();
        let row = rows
            .iter()
            .find(|r| r["creator"] == CREATOR || r["id"] == CREATOR)
            .unwrap_or_else(|| panic!("a row of the creator: {body}"));
        row.get("creatorProfile")
            .or_else(|| row.get("profile"))
            .cloned()
            .unwrap_or(Value::Null)
    };
    for uri in feeds {
        let (body, cache) = get_cached(app(), uri).await;
        assert_eq!(
            creator_profile(&body)["name"],
            "Creatorname",
            "{uri}: {body}"
        );
        assert!(
            creator_profile(&body)["face"].as_str().is_some(),
            "{uri}: {body}"
        );
        assert_eq!(cache, "no-cache", "{uri}");
    }
    assert!(
        !selling.readers.holds(Ttl::M15, &directory),
        "the feeds named their creators without the directory"
    );
    let listed = "https://registry.example/denylist";
    selling
        .denylist
        .set_remote(listed, [profile_entity.clone()]);
    for uri in feeds {
        let (body, cache) = get_cached(app(), uri).await;
        assert_eq!(
            creator_profile(&body),
            json!({ "name": "", "face": null, "claimed": false }),
            "{uri}: {body}"
        );
        assert_eq!(cache, "no-cache", "{uri}");
    }
    selling.denylist.set_remote(listed, Vec::<String>::new());
    // The creators rail seeks its ranked page.
    selling.readers.clear();
    let creators_uri = "/v3/catalog/creators?days=7";
    let (body, cache) = get_cached(app(), creators_uri).await;
    assert_eq!(creator_profile(&body)["name"], "Creatorname");
    assert_eq!(cache, "no-cache");
    selling
        .denylist
        .set_remote(listed, [profile_entity.clone()]);
    let (body, cache) = get_cached(app(), creators_uri).await;
    assert_eq!(
        creator_profile(&body),
        json!({ "name": "", "face": null, "claimed": false })
    );
    assert_eq!(cache, "no-cache");
    selling.denylist.set_remote(listed, Vec::<String>::new());

    // Block only profile lookup. The ranking and the feeds still answer, within the profile
    // seek's bound and without profiles, and the same page can include profiles again as soon
    // as the database releases the lock.
    selling.readers.clear();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.active_pointers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let (body, cache) = get_cached(app(), creators_uri).await;
    assert_eq!(creator_profile(&body), Value::Null);
    assert_eq!(cache, "public,max-age=60,s-maxage=60");
    for uri in &feeds[..2] {
        let started = std::time::Instant::now();
        let (body, cache) = get_cached(app(), uri).await;
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{uri} waited {:?} on the locked profiles",
            started.elapsed()
        );
        assert_eq!(creator_profile(&body), Value::Null, "{uri}: {body}");
        assert_eq!(cache, "no-cache", "{uri}");
    }
    lock.rollback().await.unwrap();
    let (body, cache) = get_cached(app(), creators_uri).await;
    assert_eq!(creator_profile(&body)["name"], "Creatorname");
    assert_eq!(cache, "no-cache");
    sqlx::query("DELETE FROM content.active_pointers WHERE pointer = $1")
        .bind(CREATOR)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM content.deployments WHERE entity_id = $1")
        .bind(&profile_entity)
        .execute(&pool)
        .await
        .unwrap();
    // The successful page seeks also revalidate when no active pointer exists.
    selling.readers.clear();
    for uri in [
        "/v3/catalog/trending?first=10&days=3650",
        "/v3/catalog/creators?days=7",
    ] {
        let (body, cache) = get_cached(app(), uri).await;
        assert!(
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r.get("creatorProfile").is_none() && r.get("profile").is_none()),
            "{uri}: {body}"
        );
        assert_eq!(cache, "no-cache", "{uri}");
    }

    sqlx::query("DELETE FROM shop.usage_grants WHERE grantee_address = $1")
        .bind(WALLET_A)
        .execute(&pool)
        .await
        .unwrap();
    for id in [primary_id, resale_id, bid_id] {
        delete_trade(&pool, &id).await;
    }
    cleanup_mirror(&pool, &[c1, c2, c_nft]).await;
    sqlx::query("DELETE FROM economy.price_snapshots WHERE source = 'coingecko' AND mana_usd = 0.02::numeric").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM shop.mirror_state WHERE mirror IN ('collections', 'items')")
        .execute(&pool)
        .await
        .unwrap();
    jobs.shutdown(Duration::from_secs(1)).await;
    own.drop().await;
}

async fn insert_list(pool: &PgPool, name: &str, owner: &str) -> String {
    sqlx::query_scalar("INSERT INTO shop.lists (name, user_address, is_private) VALUES ($1, $2, true) RETURNING id::text").bind(name).bind(owner).fetch_one(pool).await.unwrap()
}

async fn grant(pool: &PgPool, list_id: &str, permission: &str, grantee: &str) {
    sqlx::query(
        "INSERT INTO shop.list_acl (list_id, permission, grantee) VALUES ($1::uuid, $2, $3)",
    )
    .bind(list_id)
    .bind(permission)
    .bind(grantee)
    .execute(pool)
    .await
    .unwrap();
}

async fn picks_in(pool: &PgPool, list_id: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*)::int8 FROM shop.picks WHERE list_id = $1::uuid")
        .bind(list_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

fn opts(item_id: Option<&str>) -> lists::GetListsOptions<'_> {
    lists::GetListsOptions {
        limit: 100,
        offset: 0,
        sort_by: lists::ListSortBy::CreatedAt,
        sort_direction: lists::ListSortDirection::Desc,
        item_id,
        q: None,
    }
}

/// What the stub contract wallet answers to `isValidSignature`.
#[derive(Clone, Copy)]
enum ContractWallet {
    Accepts,
    Refuses,
    Unreachable,
    /// The client source spent its contract-wallet checks (`eip1654_budget`).
    RateLimited,
}

struct StubEip1654(ContractWallet);

#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for StubEip1654 {
    /// It asks the contract on every call, as the RPC validator does.
    fn fresh_validator(&self) -> Option<&dyn crate::auth::eip1654::Eip1654Validator> {
        Some(self)
    }

    async fn validate_signature(
        &self,
        _contract_address: &str,
        _hash: &[u8],
        _signature: &[u8],
    ) -> Result<bool, crate::auth::AuthError> {
        match self.0 {
            ContractWallet::Accepts => Ok(true),
            ContractWallet::Refuses => Ok(false),
            ContractWallet::Unreachable => Err(crate::auth::AuthError::Eip1654ValidationFailed(
                "rpc unavailable".into(),
            )),
            ContractWallet::RateLimited => Err(crate::auth::AuthError::Eip1654RateLimited),
        }
    }
}

/// A contract wallet's chain for `method path`: SIGNER (the contract), its
/// EIP-1654 ephemeral delegation, and the request payload the ephemeral key
/// signs.
async fn contract_wallet_headers(contract: &str, method: &str, path: &str) -> HeaderMap {
    contract_wallet_headers_with(contract, method, path, "{}").await
}

/// [`contract_wallet_headers`] signing `metadata`.
async fn contract_wallet_headers_with(
    contract: &str,
    method: &str,
    path: &str,
    metadata: &str,
) -> HeaderMap {
    use alloy::signers::Signer as _;
    let ephemeral = alloy::signers::local::PrivateKeySigner::random();
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let expiration =
        (chrono::Utc::now() + chrono::Duration::hours(1)).format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let payload = crate::shared::signed_fetch::build_payload_v6(method, path, &timestamp, metadata);
    let signature = ephemeral
        .sign_message(payload.as_bytes())
        .await
        .unwrap()
        .to_string();
    let links = [
        json!({"type": "SIGNER", "payload": contract, "signature": ""}),
        json!({"type": "ECDSA_EIP_1654_EPHEMERAL",
            "payload": format!("Decentraland Login\nEphemeral address: {:#x}\nExpiration: {expiration}", ephemeral.address()),
            "signature": format!("0x{}", "11".repeat(65))}),
        json!({"type": "ECDSA_SIGNED_ENTITY", "payload": payload, "signature": signature}),
    ];
    let mut headers = HeaderMap::new();
    for (index, link) in links.iter().enumerate() {
        headers.insert(
            axum::http::HeaderName::try_from(format!("x-identity-auth-chain-{index}")).unwrap(),
            link.to_string().parse().unwrap(),
        );
    }
    headers.insert("x-identity-timestamp", timestamp.parse().unwrap());
    headers.insert("x-identity-metadata", metadata.parse().unwrap());
    headers
}

/// A contract wallet (EIP-1654) picks an item and reads its picks as an EOA
/// does, through the node's validator (`isValidSignature`), as upstream's
/// crypto middleware verified it. A contract that refuses the signature is a
/// 401, a check that cannot run (the RPC failed) is a 503 and one the client
/// source's budget refused is a 429: never the signer, on the required (POST)
/// and the optional (GET) route alike.
#[tokio::test]
async fn a_contract_wallet_picks_through_the_eip1654_validator() {
    let Some(mut state) = state_with_db(Settings {
        data_writes_enabled: true,
        ..Settings::for_tests()
    })
    .await
    else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = format!("0x{:0>40}", "c0de1").to_lowercase();
    let item = format!("{}-0", contract_of(&t, 7));
    mirrors::items::upsert(
        &pool,
        super::graph::Network::Matic,
        137,
        false,
        &[mirrors::items::fixture(
            &contract_of(&t, 7),
            "0",
            "wearable_v2",
            "Picked by a contract",
        )],
    )
    .await
    .unwrap();
    let path = format!("/v1/picks/{item}");
    let with = |state: &mut SharedState, wallet| {
        Arc::get_mut(state).expect("an unshared state").eip1654 =
            Some(Arc::new(StubEip1654(wallet)));
    };

    with(&mut state, ContractWallet::Accepts);
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &path,
        contract_wallet_headers(&contract, "post", &path).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["pickedByUser"], true, "{body}");
    let (status, body) = call(
        market_router(state.clone()),
        "GET",
        &path,
        contract_wallet_headers(&contract, "get", &path).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"]["results"][0]["userAddress"], contract,
        "the caller (the contract) first: {body}"
    );

    for (wallet, code) in [
        (ContractWallet::Refuses, StatusCode::UNAUTHORIZED),
        (ContractWallet::Unreachable, StatusCode::SERVICE_UNAVAILABLE),
        (ContractWallet::RateLimited, StatusCode::TOO_MANY_REQUESTS),
    ] {
        with(&mut state, wallet);
        let (status, body) = call(
            market_router(state.clone()),
            "POST",
            &path,
            contract_wallet_headers(&contract, "post", &path).await,
            Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
        )
        .await;
        assert_eq!(status, code, "POST: {body}");
        let (status, body) = call(
            market_router(state.clone()),
            "GET",
            &path,
            contract_wallet_headers(&contract, "get", &path).await,
            None,
        )
        .await;
        assert_eq!(status, code, "GET: {body}");
    }

    // `/v1/activity` (its own refusal codes, a marketplace signer required):
    // the contract's own activity when it accepts, the 503 when the check
    // cannot run, never a 400 that blames the request.
    let activity = format!("/v1/activity?address={contract}");
    let marketplace = r#"{"signer":"dcl:marketplace"}"#;
    for (wallet, code) in [
        (ContractWallet::Accepts, StatusCode::OK),
        (ContractWallet::Refuses, StatusCode::UNAUTHORIZED),
        (ContractWallet::Unreachable, StatusCode::SERVICE_UNAVAILABLE),
        (ContractWallet::RateLimited, StatusCode::TOO_MANY_REQUESTS),
    ] {
        with(&mut state, wallet);
        let (status, body) = call(
            market_router(state.clone()),
            "GET",
            &activity,
            contract_wallet_headers_with(&contract, "get", "/v1/activity", marketplace).await,
            None,
        )
        .await;
        assert_eq!(status, code, "/v1/activity: {body}");
    }

    // Without a validator the chain is the 501 it was before.
    Arc::get_mut(&mut state).expect("an unshared state").eip1654 = None;
    let (status, _) = call(
        market_router(state.clone()),
        "POST",
        &path,
        contract_wallet_headers(&contract, "post", &path).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    sqlx::query("DELETE FROM shop.picks WHERE user_address = $1")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
}

/// A contract that refuses every signature and counts the `isValidSignature`
/// calls it was asked.
#[derive(Default)]
struct CountingRefusal(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for CountingRefusal {
    async fn validate_signature(
        &self,
        _contract_address: &str,
        _hash: &[u8],
        _signature: &[u8],
    ) -> Result<bool, crate::auth::AuthError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }
}

/// The public reads that verify an optional contract-wallet chain spend the
/// node's RPC quota, so the node's validator (`eip1654_budget`, behind the
/// layer that names each request's client source) lets each source start only
/// the `/forward-blockchain` pre-auth budget of checks a minute: past it the
/// answer is a 429 before any `isValidSignature` call, and another source
/// keeps its own budget.
#[tokio::test]
async fn contract_wallet_checks_are_budgeted_per_source_before_any_rpc_call() {
    use crate::shared::eip1654_budget::{SourceBudgeted, scope_client_source};
    let Some(mut state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let counter = Arc::new(CountingRefusal::default());
    Arc::get_mut(&mut state).expect("an unshared state").eip1654 =
        Some(Arc::new(SourceBudgeted::new(counter.clone())));
    let contract = format!("0x{:0>40}", "c0de2").to_lowercase();
    let path = format!("/v1/picks/{}-0", contract_of(&tag(), 8));
    let get_from = |peer: &'static str| {
        let (app, path, contract) = (
            scope_client_source(market_router(state.clone()), Vec::new()),
            path.clone(),
            contract.clone(),
        );
        async move {
            let mut req = Request::builder().uri(&path).body(Body::empty()).unwrap();
            *req.headers_mut() = contract_wallet_headers(&contract, "get", &path).await;
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo::<std::net::SocketAddr>(
                    peer.parse().unwrap(),
                ));
            app.oneshot(req).await.unwrap().status()
        }
    };
    let started = std::time::Instant::now();
    let mut tripped = None;
    for sent in 0..400 {
        let before = counter.0.load(Ordering::SeqCst);
        let status = get_from("203.0.113.77:40000").await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            tripped = Some((sent, before, counter.0.load(Ordering::SeqCst)));
            break;
        }
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a refused contract");
        assert_eq!(
            counter.0.load(Ordering::SeqCst) - before,
            2,
            "the raw and prefixed signature checks each spend a token"
        );
    }
    let (sent, before, after) = tripped.expect("the source's budget trips");
    assert!(sent > 0, "refused contracts first");
    let admitted = crate::shared::eip1654_budget::admitted_within(started.elapsed());
    assert!(
        admitted.contains(&after),
        "the /forward-blockchain pre-auth budget of isValidSignature calls: {after}, {admitted:?}"
    );
    assert!(
        after - before <= 1,
        "the request stops before its refused signature check: {before} -> {after}"
    );
    // A retry may earn tokens while the task is descheduled, but every
    // check it reaches must still fit the same source's refilled budget.
    let retry = get_from("203.0.113.77:40000").await;
    let retried = counter.0.load(Ordering::SeqCst);
    if retry == StatusCode::TOO_MANY_REQUESTS {
        assert!(retried - after <= 1, "the refused check never reaches RPC");
    } else {
        assert_eq!(retry, StatusCode::UNAUTHORIZED);
        assert_eq!(retried - after, 2);
    }
    let admitted = crate::shared::eip1654_budget::admitted_within(started.elapsed());
    assert!(
        admitted.contains(&retried),
        "the retry also spends tokens: {retried}, {admitted:?}"
    );
    assert_eq!(
        get_from("198.51.100.9:40000").await,
        StatusCode::UNAUTHORIZED,
        "another source keeps its own budget"
    );
}

/// The shared cache within its acceptance TTL after a contract wallet's
/// owner was removed: the cached answer still accepts, the contract (the
/// fresh path) refuses.
struct StaleAcceptance(StubEip1654);

#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for StaleAcceptance {
    fn fresh_validator(&self) -> Option<&dyn crate::auth::eip1654::Eip1654Validator> {
        Some(&self.0)
    }

    async fn validate_signature(
        &self,
        _contract_address: &str,
        _hash: &[u8],
        _signature: &[u8],
    ) -> Result<bool, crate::auth::AuthError> {
        Ok(true)
    }
}

/// A write asks the contract itself (`signed::fresh`), so a delegation stops
/// authorizing the moment its owner is removed; a read keeps the shared
/// cache. The optional signer of the public reads (catalog `pickedBy`, the
/// suggested feed) verifies a contract wallet too, and a check that cannot
/// run is a 503 there, never an anonymous visitor.
#[tokio::test]
async fn writes_ask_the_contract_and_optional_reads_fail_closed() {
    let Some(mut state) = state_with_db(Settings {
        data_writes_enabled: true,
        ..Settings::for_tests()
    })
    .await
    else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = format!("0x{:0>40}", "c0de3").to_lowercase();
    let item = format!("{}-0", contract_of(&t, 9));
    mirrors::items::upsert(
        &pool,
        super::graph::Network::Matic,
        137,
        false,
        &[mirrors::items::fixture(
            &contract_of(&t, 9),
            "0",
            "wearable_v2",
            "Stale",
        )],
    )
    .await
    .unwrap();
    Arc::get_mut(&mut state).expect("an unshared state").eip1654 = Some(Arc::new(StaleAcceptance(
        StubEip1654(ContractWallet::Refuses),
    )));
    let path = format!("/v1/picks/{item}");
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &path,
        contract_wallet_headers(&contract, "post", &path).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a write asks the contract: {body}"
    );
    let (status, body) = call(
        market_router(state.clone()),
        "GET",
        &path,
        contract_wallet_headers(&contract, "get", &path).await,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a read keeps the cached answer: {body}"
    );

    use super::wire::ApiError;
    let optional = |wallet| {
        let contract = contract.clone();
        async move {
            let headers = contract_wallet_headers(&contract, "get", "/v1/catalog").await;
            super::signed::optional_signer(
                Some(&StubEip1654(wallet)),
                &headers,
                "get",
                "/v1/catalog",
            )
            .await
        }
    };
    assert_eq!(
        optional(ContractWallet::Accepts).await.unwrap(),
        Some(contract.clone())
    );
    assert!(matches!(
        optional(ContractWallet::Refuses).await,
        Err(ApiError::Http { code: 401, .. })
    ));
    assert!(matches!(
        optional(ContractWallet::Unreachable).await,
        Err(ApiError::Http { code: 503, .. })
    ));
}

#[tokio::test]
async fn favorites_lists_and_picks_keep_the_old_authorization_and_counting_rules() {
    let Some(state) = state_with_db(Settings {
        data_writes_enabled: true,
        ..Settings::for_tests()
    })
    .await
    else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let (wallet_a, wallet_b) = (
        format!("0x{:0>40}", &t[..20])
            .replace('-', "a")
            .to_lowercase(),
        format!("0x{:0>40}", format!("b{}", &t[..19])).to_lowercase(),
    );
    let (wallet_a, wallet_b) = (
        format!("0xa{}", &wallet_a[3..]),
        format!("0xb{}", &wallet_b[3..]),
    );
    let item_x = format!("{}-0", contract_of(&t, 1));
    let item_y = format!("{}-0", contract_of(&t, 2));

    // A private list without ACL rows rejects a non-owner (upstream lists-authorization.spec.ts).
    let victim = insert_list(&pool, "victim private list", &wallet_a).await;
    let denied = lists::pick_and_unpick_in_bulk(
        &pool,
        &item_x,
        &wallet_b,
        std::slice::from_ref(&victim),
        &[],
    )
    .await
    .unwrap_err();
    assert!(matches!(denied, lists::PicksError::ListsNotFound(ids) if ids == [victim.clone()]));

    // The default list, own lists and edit-granted lists are editable; a view grant is not.
    let own = insert_list(&pool, "attacker own list", &wallet_b).await;
    let shared = insert_list(&pool, "victim shared list", &wallet_a).await;
    grant(&pool, &shared, "edit", &wallet_b).await;
    let public = insert_list(&pool, "everyone edits", &wallet_a).await;
    grant(&pool, &public, "edit", "*").await;
    let targets = [
        lists::DEFAULT_LIST_ID.to_string(),
        own.clone(),
        shared.clone(),
        public.clone(),
    ];
    lists::pick_and_unpick_in_bulk(&pool, &item_y, &wallet_b, &targets, &[])
        .await
        .unwrap();
    for list in &targets {
        assert_eq!(
            picks_in(&pool, list).await,
            if list == lists::DEFAULT_LIST_ID {
                picks_in(&pool, list).await
            } else {
                1
            },
            "{list}"
        );
    }
    let viewable = insert_list(&pool, "view only", &wallet_a).await;
    grant(&pool, &viewable, "view", &wallet_b).await;
    let denied = lists::pick_and_unpick_in_bulk(
        &pool,
        &item_x,
        &wallet_b,
        std::slice::from_ref(&viewable),
        &[],
    )
    .await
    .unwrap_err();
    assert!(matches!(denied, lists::PicksError::ListsNotFound(ids) if ids == [viewable.clone()]));
    let missing = uuid::Uuid::new_v4().to_string();
    let denied = lists::pick_and_unpick_in_bulk(
        &pool,
        &item_y,
        &wallet_b,
        std::slice::from_ref(&missing),
        std::slice::from_ref(&shared),
    )
    .await
    .unwrap_err();
    assert!(matches!(denied, lists::PicksError::ListsNotFound(ids) if ids == [missing]));
    assert_eq!(
        picks_in(&pool, &shared).await,
        1,
        "a missing pick target suppresses the valid unpick"
    );

    // A foreign pick does not move the owner's counts or preview; isItemInList is the caller's.
    lists::pick_and_unpick_in_bulk(
        &pool,
        &item_x,
        &wallet_a,
        std::slice::from_ref(&shared),
        &[],
    )
    .await
    .unwrap();
    assert_eq!(
        picks_in(&pool, &shared).await,
        2,
        "both picks physically exist in the list"
    );
    let (rows, _) = lists::get_lists_rows(&pool, &wallet_a, &opts(Some(&item_y)))
        .await
        .unwrap();
    let l = rows
        .iter()
        .find(|r| r.id == shared)
        .expect("owner sees own list");
    assert_eq!(
        (
            l.items_count,
            l.preview_of_item_ids.clone(),
            l.is_item_in_list
        ),
        (1, vec![item_x.clone()], Some(false))
    );
    let (rows, _) = lists::get_lists_rows(&pool, &wallet_a, &opts(Some(&item_x)))
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .find(|r| r.id == shared)
            .unwrap()
            .is_item_in_list,
        Some(true)
    );
    let (rows, _) = lists::get_lists_rows(&pool, &wallet_b, &opts(None))
        .await
        .unwrap();
    assert!(
        rows.iter().all(|r| r.id != shared),
        "a grant does not list somebody else's list"
    );

    // The shared Wishlist is first, counted, and caller-scoped; isPrivate is derived from the ACL.
    let (rows, total) = lists::get_lists_rows(&pool, &wallet_a, &opts(None))
        .await
        .unwrap();
    assert!(
        total >= 2
            && rows[0].id == lists::DEFAULT_LIST_ID
            && rows[0].is_default_list
            && rows[0].user_address == lists::DEFAULT_LIST_USER_ADDRESS,
        "{rows:?}"
    );
    assert_eq!(
        rows[0].items_count, 0,
        "the shared Wishlist's itemsCount is the caller's picks"
    );
    assert!(
        rows[0].is_private,
        "no ACL rows reads private though the stored column says false"
    );
    assert!(
        !rows.iter().find(|r| r.id == public).unwrap().is_private,
        "a '*' grant reads public"
    );

    // The wire counts joined grants even though each distinct pick appears once.
    grant(&pool, &shared, "view", &wallet_a).await;
    grant(&pool, &shared, "view", "*").await;
    for (viewer, expected) in [(Some(wallet_b.as_str()), 5), (None, 2)] {
        let (picks, total) = lists::get_picks_by_list_id(&pool, &shared, viewer, 10, 0)
            .await
            .unwrap();
        assert_eq!((picks.len(), total), (2, expected));
        let (picks, total) = lists::get_picks_by_list_id(&pool, &shared, viewer, 10, 2)
            .await
            .unwrap();
        assert!(picks.is_empty());
        assert_eq!(total, 0);
    }

    // The routes: signed picks and lists.
    let signer = sf::address();
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &format!("/v1/picks/{item_x}"),
        signed_headers("post", &format!("/v1/picks/{item_x}"), "{}", true).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "the item is not in the mirror: {body}"
    );
    assert_eq!(body["data"]["itemId"], item_x);
    mirrors::items::upsert(
        &pool,
        super::graph::Network::Matic,
        137,
        false,
        &[mirrors::items::fixture(
            &contract_of(&t, 1),
            "0",
            "wearable_v2",
            "Picked",
        )],
    )
    .await
    .unwrap();
    let missing = uuid::Uuid::new_v4().to_string();
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &format!("/v1/picks/{item_x}"),
        signed_headers("post", &format!("/v1/picks/{item_x}"), "{}", true).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID, missing] })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["data"]["listIds"], json!([missing]));
    assert!(
        !lists::is_picked_by_user(&pool, &item_x, &signer)
            .await
            .unwrap()
    );
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &format!("/v1/picks/{item_x}"),
        signed_headers("post", &format!("/v1/picks/{item_x}"), "{}", true).await,
        Some(json!({ "pickedFor": [lists::DEFAULT_LIST_ID] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["pickedByUser"], true);
    let (status, body) = get(
        market_router(state.clone()),
        &format!("/v1/picks/stats?itemId={item_x}&checkingUserAddress={signer}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        (
            body["data"][0]["count"].as_i64(),
            body["data"][0]["pickedByUser"].as_bool()
        ),
        (Some(2), Some(true)),
        "wallet A's pick in the shared list and the signer's in the Wishlist: {body}"
    );
    let (status, body) = call(
        market_router(state.clone()),
        "GET",
        "/v1/lists",
        signed_headers("get", "/v1/lists", "{}", true).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["results"][0]["id"], lists::DEFAULT_LIST_ID);
    assert_eq!(body["data"]["results"][0]["itemsCount"], 1);
    let (status, body) = call(
        market_router(state.clone()),
        "GET",
        &format!("/v1/lists/{}/picks", lists::DEFAULT_LIST_ID),
        signed_headers(
            "get",
            &format!("/v1/lists/{}/picks", lists::DEFAULT_LIST_ID),
            "{}",
            true,
        )
        .await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["itemId"] == item_x),
        "{body}"
    );
    let (status, _) = call(
        market_router(state.clone()),
        "DELETE",
        &format!("/v1/picks/{item_x}"),
        signed_headers("delete", &format!("/v1/picks/{item_x}"), "{}", true).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        &format!("/v1/picks/{item_x}"),
        HeaderMap::new(),
        Some(json!({})),
    )
    .await;
    assert_eq!(
        (status, body["message"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("Invalid Auth Chain"))
    );

    // The write switch: the same call is a 503 with writes off, the reads stay open.
    let gated = state_without_db_settings(Settings::for_tests());
    let (status, body) = call(
        market_router(gated.clone()),
        "POST",
        &format!("/v1/picks/{item_x}"),
        HeaderMap::new(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (status, _) = get(
        market_router(gated),
        "/v1/picks/stats?itemId=0x1111111111111111111111111111111111111111-0",
    )
    .await;
    assert_ne!(status, StatusCode::SERVICE_UNAVAILABLE);

    sqlx::query("DELETE FROM shop.picks WHERE user_address = ANY($1) OR item_id = ANY($2)")
        .bind(vec![wallet_a.clone(), wallet_b.clone(), signer])
        .bind(vec![item_x.clone(), item_y.clone()])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM shop.lists WHERE user_address = ANY($1)")
        .bind(vec![wallet_a, wallet_b])
        .execute(&pool)
        .await
        .unwrap();
    cleanup_mirror(&pool, &[contract_of(&t, 1)]).await;
}

/// The first-wear lookup ([`super::catalog::on_sale_item`]) reads the item
/// as `/v2/catalog?urn=&isOnSale=true` does: a store-minted item with stock
/// is buyable; one that does not mint is buyable only while an open order
/// of a token its seller holds stands; an unknown item, a third-party URN or
/// another network's is `None`; a catalogue or book that cannot answer is
/// its envelope, never `None`.
#[tokio::test]
async fn a_first_wear_item_is_buyable_as_the_routes_read_it() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let c = contract_of(&tag(), 1).to_lowercase();
    seed_item_row(&pool, &c, "1", CREATOR).await;
    seed_item_row(&pool, &c, "2", CREATOR).await;
    sqlx::query(
        "UPDATE shop.items SET search_is_store_minter = (item_id = 1), search_is_collection_approved = true \
         WHERE contract_address = $1",
    )
    .bind(&c)
    .execute(&pool)
    .await
    .unwrap();
    let urn = |item: u8| format!("urn:decentraland:matic:collections-v2:{c}:{item}");
    let lookup = |urn: String| {
        let state = state.clone();
        async move { super::catalog::on_sale_item(&state, &urn).await }
    };

    // Nothing published: the envelope, not "nothing to buy".
    let unready = lookup(urn(1)).await.unwrap_err();
    assert_eq!(unready.status(), StatusCode::SERVICE_UNAVAILABLE);
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        true,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT 'collections', n, 'test', timezone('UTC', now()) FROM unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();

    let minting = lookup(urn(1))
        .await
        .unwrap()
        .expect("store-minted with stock");
    assert_eq!(minting.id, format!("{c}-1"));
    assert_eq!(minting.creator, CREATOR.to_lowercase());
    assert!(lookup(urn(2)).await.unwrap().is_none(), "no mint, no order");
    assert!(lookup(urn(9)).await.unwrap().is_none(), "unknown item");
    for outside in [
        "urn:decentraland:matic:collections-thirdparty:tp:1",
        "urn:decentraland:amoy:collections-v2:0xeee:1",
    ] {
        assert!(lookup(outside.into()).await.unwrap().is_none(), "{outside}");
    }
    // The `polygon` spelling of the network names the same item.
    let aliased = lookup(urn(1).replace(":matic:", ":polygon:"))
        .await
        .unwrap();
    assert_eq!(aliased.map(|item| item.id), Some(format!("{c}-1")));

    // An open order of a token of item 2, its seller still holding it.
    let token = (alloy_primitives::U256::from(2u64) << 216u32 | alloy_primitives::U256::from(1u64))
        .to_string();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', $1, $2::numeric, $3, 2, 1, 1, 1, 1, 0, 1)",
    )
    .bind(&c)
    .bind(&token)
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();
    let market =
        super::nft_index::deployments::Deployments::mainnet(super::chain_walk::ChainNet::Matic)
            .markets[1]
            .0;
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status, \
             created_block, created_log, created_at, updated_block, updated_log, updated_at) \
         VALUES ('matic', $1, 'first-wear-order', $2, $3::numeric, $4, 1000, $5, 'open', 1, 0, 1, 1, 0, 1)",
    )
    .bind(market)
    .bind(&c)
    .bind(&token)
    .bind(WALLET_A)
    .bind((chrono::Utc::now().timestamp() + 86_400) * 1000)
    .execute(&pool)
    .await
    .unwrap();
    republish_nft(&pool).await;
    let listed = lookup(urn(2)).await.unwrap().expect("an open order stands");
    assert_eq!(listed.id, format!("{c}-2"));

    // An item without a name names nothing worth a notice.
    sqlx::query("UPDATE shop.items SET name = '' WHERE contract_address = $1 AND item_id = 1")
        .bind(&c)
        .execute(&pool)
        .await
        .unwrap();
    assert!(lookup(urn(1)).await.unwrap().is_none(), "an unnamed item");

    // A book behind the published fold cannot answer: its envelope.
    sqlx::query("UPDATE shop.legacy_order_cursor SET folded_through = 50 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let behind = lookup(urn(2)).await.unwrap_err();
    assert_eq!(behind.status(), StatusCode::SERVICE_UNAVAILABLE);
    own.drop().await;
}

/// A page that names its items by URN aggregates their orders as the same
/// page by item ID does: the order aggregation is bounded to the contracts
/// of the URNs' items, and another contract's orders, cheaper ones included,
/// change nothing it returns. The first-wear lookup reads the same row.
#[tokio::test]
async fn a_page_by_urn_reads_the_orders_of_its_items_as_by_id() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let (a, b) = (
        contract_of(&t, 1).to_lowercase(),
        contract_of(&t, 2).to_lowercase(),
    );
    for c in [&a, &b] {
        seed_item_row(&pool, c, "1", CREATOR).await;
        seed_item_row(&pool, c, "2", CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET search_is_store_minter = false, search_is_collection_approved = true \
         WHERE contract_address = ANY($1)",
    )
    .bind(vec![a.clone(), b.clone()])
    .execute(&pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        true,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT 'collections', n, 'test', timezone('UTC', now()) FROM unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();

    // Item 2 of each contract: an open order of a token its seller holds,
    // the other contract's cheaper. Item 1 of each: a v3 resale.
    let token = |item: u64| {
        (alloy_primitives::U256::from(item) << 216u32 | alloy_primitives::U256::from(1u64))
            .to_string()
    };
    let market =
        super::nft_index::deployments::Deployments::mainnet(super::chain_walk::ChainNet::Matic)
            .markets[1]
            .0;
    for (c, price) in [(&a, "3000"), (&b, "1000")] {
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', $1, $2::numeric, $3, 2, 1, 1, 1, 1, 0, 1)",
        )
        .bind(c)
        .bind(token(2))
        .bind(WALLET_A)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status, \
                 created_block, created_log, created_at, updated_block, updated_log, updated_at) \
             VALUES ('matic', $1, $2, $3, $4::numeric, $5, $6::numeric, $7, 'open', 1, 0, 1, 1, 0, 1)",
        )
        .bind(market)
        .bind(format!("urn-order-{c}"))
        .bind(c)
        .bind(token(2))
        .bind(WALLET_A)
        .bind(price)
        .bind((chrono::Utc::now().timestamp() + 86_400) * 1000)
        .execute(&pool)
        .await
        .unwrap();
        backed_resale(&pool, "matic", 137, c, &token(1)).await;
    }
    republish_nft(&pool).await;

    let urn = |c: &str, item: u8| format!("urn:decentraland:matic:collections-v2:{c}:{item}");
    let page = |query: String| {
        let state = state.clone();
        async move {
            let (code, data) = get(
                market_router(state),
                &format!("/v2/catalog?isOnSale=true&{query}"),
            )
            .await;
            assert_eq!(code, StatusCode::OK, "{query}: {data}");
            data
        }
    };
    for named in [
        vec![(a.as_str(), 1)],
        vec![(a.as_str(), 2)],
        vec![(a.as_str(), 2), (b.as_str(), 1)],
    ] {
        let by_urn = named
            .iter()
            .map(|(c, item)| format!("urn={}", urn(c, *item)))
            .collect::<Vec<_>>()
            .join("&");
        let by_id = named
            .iter()
            .map(|(c, item)| format!("id={c}-{item}"))
            .collect::<Vec<_>>()
            .join("&");
        let (urn_page, id_page) = (
            page(format!("{by_urn}&network=MATIC")).await,
            page(by_id).await,
        );
        assert_eq!(urn_page["total"], named.len(), "{urn_page}");
        assert_eq!(urn_page["data"], id_page["data"], "{named:?}");
    }
    let row = &page(format!("urn={}&network=MATIC", urn(&a, 2))).await["data"][0];
    assert_eq!(
        (
            row["id"].as_str(),
            row["listings"].as_i64(),
            row["minListingPrice"].as_str()
        ),
        (Some(format!("{a}-2").as_str()), Some(1), Some("3000")),
        "{row}"
    );
    let first_wear = super::catalog::on_sale_item(&state, &urn(&a, 2))
        .await
        .unwrap()
        .expect("an open order stands");
    assert_eq!(first_wear.id, format!("{a}-2"));
    own.drop().await;
}

/// A page by URN that names items on both chains and no `network` keeps both
/// networks: the creator-hub inspector's read of a Polygon and an Ethereum v1
/// wearable, with both indexes published. It equals the page by ID on `/v1`
/// and `/v2`, and a page of the Polygon URN alone keeps `matic`.
#[tokio::test]
async fn a_page_by_urns_on_both_chains_keeps_both_networks() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let (polygon, ethereum) = (
        contract_of(&t, 1).to_lowercase(),
        contract_of(&t, 2).to_lowercase(),
    );
    seed_item_row(&pool, &polygon, "1", CREATOR).await;
    seed_item_row(&pool, &ethereum, "42", CREATOR).await;
    let collection = format!("urn:decentraland:ethereum:collections-v1:mix{}", &t[..12]);
    sqlx::query(
        "UPDATE shop.collections SET network = 'ethereum', chain_id = 1, urn = $2 WHERE contract_address = $1",
    )
    .bind(&ethereum)
    .bind(&collection)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.items SET network = 'ethereum', chain_id = 1, item_type = 'wearable_v1', urn = $2 || ':hat' \
         WHERE contract_address = $1",
    )
    .bind(&ethereum)
    .bind(&collection)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved = true WHERE contract_address = ANY($1)",
    )
    .bind(vec![polygon.clone(), ethereum.clone()])
    .execute(&pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        true,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) \
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n \
         ON CONFLICT (mirror, network) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();

    let polygon_urn = format!("urn:decentraland:matic:collections-v2:{polygon}:1");
    let ethereum_urn = format!("{collection}:hat");
    let page = |uri: String| {
        let state = state.clone();
        async move {
            let (code, data) = get(market_router(state), &uri).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {data}");
            data
        }
    };
    for version in [1, 2] {
        let by_id = page(format!(
            "/v{version}/catalog?first=2&id={polygon}-1&id={ethereum}-42"
        ))
        .await;
        assert_eq!(by_id["total"], 2, "v{version}: {by_id}");
        let by_urn = page(format!(
            "/v{version}/catalog?first=2&urn={polygon_urn}&urn={ethereum_urn}"
        ))
        .await;
        assert_eq!(by_urn["total"], 2, "v{version}: {by_urn}");
        assert_eq!(by_urn["data"], by_id["data"], "v{version} both chains");

        let by_id = page(format!("/v{version}/catalog?first=1&id={polygon}-1")).await;
        assert_eq!(by_id["total"], 1, "v{version}: {by_id}");
        let by_urn = page(format!("/v{version}/catalog?first=1&urn={polygon_urn}")).await;
        assert_eq!(by_urn["data"], by_id["data"], "v{version} Polygon alone");
    }
    own.drop().await;
}

pub(super) async fn seed_item_row(pool: &PgPool, contract: &str, item_id: &str, creator: &str) {
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
             total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', lower($1), $2::numeric, 137, 'wearable_v2', $3, lower($4), 'common', 0, 10, 10, 0, '', 'Item', 'hat', 0, 0, 0, now())",
    )
    .bind(contract)
    .bind(item_id)
    .bind(format!("urn:decentraland:matic:collections-v2:{contract}:{item_id}"))
    .bind(creator)
    .execute(pool)
    .await
    .unwrap();
    // Its collection lets the v3 marketplace mint, so its item orders are served.
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', lower($1), 137, 'Item fixture', lower($2), lower($2), $3, true, true, false, ARRAY[$4], 0, 0, 0, now()) \
         ON CONFLICT (network, contract_address) DO NOTHING",
    )
    .bind(contract)
    .bind(creator)
    .bind(format!("urn:decentraland:matic:collections-v2:{contract}"))
    .bind(listings::offchain_marketplace_v3(137).unwrap().address)
    .execute(pool)
    .await
    .unwrap();
}

/// The trending readers take their signal from the sales history, not a
/// subgraph: with both collections subgraphs accepting and never answering,
/// they answer on a pool of two without calling them, and so do the other
/// catalogue routes.
#[tokio::test]
async fn the_trending_readers_never_wait_on_a_subgraph() {
    use std::sync::atomic::AtomicUsize;
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&pool).await;
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) \
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO economy.price_snapshots (source, mana_usd, taken_at) VALUES ('coingecko', 0.02, timezone('UTC', now()))")
        .execute(&pool)
        .await
        .unwrap();
    publish_sales(&pool, &[]).await;
    // A subgraph that accepts and never answers, counting its callers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hanging = format!("http://{}/subgraph", listener.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let held = tokio::spawn({
        let calls = calls.clone();
        async move {
            let mut sockets = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                calls.fetch_add(1, Ordering::SeqCst);
                sockets.push(socket);
            }
        }
    });
    let narrow = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(3))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let mut settings = Settings {
        eth_collections_subgraph_url: Some(hanging.clone()),
        matic_collections_subgraph_url: Some(hanging),
        data_writes_enabled: true,
        ..Settings::for_tests()
    };
    settings.market.indexes.sales_enabled = true;
    let state = Arc::new(super::MarketplaceState::new(
        narrow.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    for uri in [
        "/v1/trendings",
        "/v3/catalog/trending?first=3",
        "/v3/catalog/creators",
        "/v3/catalog/suggested?first=2",
        "/v3/catalog/suggest?search=hat",
        "/v1/collections?first=1",
        "/v1/contracts?first=1",
        "/v1/catalog?first=1",
    ] {
        let (status, body) = tokio::time::timeout(
            Duration::from_secs(10),
            get(market_router(state.clone()), uri),
        )
        .await
        .unwrap_or_else(|_| panic!("{uri} waited behind the hanging subgraph"));
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no route called a subgraph"
    );
    held.abort();
    drop(state);
    narrow.close().await;
    pool.close().await;
}

/// The pages of one read are read at its instant: a native listing and a
/// coupon that expire between the read's first and second OFFSET page are
/// counted and priced alike on both; a later read no longer has them, and a
/// read held at the first one's instant still does.
#[tokio::test]
async fn the_pages_of_one_read_decide_expiries_at_its_instant() {
    use super::shop::{parse_shop_filters, shop_listings};
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        Settings::for_tests(),
    ));
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let (c1, c2) = (contract_of(&t, 1), contract_of(&t, 2));
    let mut trades = Vec::new();
    for c in [&c1, &c2] {
        seed_item_row(&pool, c, "0", CREATOR).await;
        let sent = Asset {
            asset_type: 4,
            contract: c.clone(),
            value: "0".into(),
        };
        let received = Asset {
            asset_type: 2,
            contract: "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0".into(),
            value: "250000000000000000".into(),
        };
        trades.push(
            insert_trade(&pool, "public_item_order", CREATOR, sent, received)
                .await
                .0,
        );
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(&pool)
        .await
        .unwrap();
    // c1's listing (first page, the newer) and c2's coupon (second page;
    // half off: a sale the card shows) end 3 s from now.
    sqlx::query("UPDATE shop.trades SET expires_at = timezone('UTC', now()) + interval '3 seconds' WHERE id = $1::uuid")
        .bind(&trades[0])
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.trades SET created_at = created_at - interval '1 hour' WHERE id = $1::uuid",
    )
    .bind(&trades[1])
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, coupon_address, checks, \
            discount_type, discount_ppm, root, collections, effective_since, expires_at) \
            VALUES ('MATIC', 137, $1, $2, $2, $2, '0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813', '0xc914507fe297b2dddd1232ac3a8903f1c125e794', \
                '{\"uses\": 10}', 1, 500000, '0x00', ARRAY[$3], timezone('UTC', now()) - interval '1 day', timezone('UTC', now()) + interval '3 seconds')")
        .bind(CREATOR)
        .bind(format!("0x{}", tag()))
        .bind(&c2)
        .execute(&pool)
        .await
        .unwrap();
    let page = |skip: &str| {
        parse_shop_filters(&[
            ("first".to_string(), "1".to_string()),
            ("skip".to_string(), skip.to_string()),
        ])
    };
    let mut read = super::catalogue::begin_unchecked(&state).await;
    let instant = read.now;
    let (first, total) = shop_listings(&state, &mut read, &page("0")).await.unwrap();
    assert_eq!((first.len(), total), (1, 2));
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let (second, total) = shop_listings(&state, &mut read, &page("1")).await.unwrap();
    assert_eq!((second.len(), total), (1, 2), "the second page of the read");
    assert_eq!(
        (first[0].trade_id.as_str(), second[0].trade_id.as_str()),
        (trades[0].as_str(), trades[1].as_str())
    );
    assert!(
        second[0].sale.coupon.is_some(),
        "the coupon holds at the read's instant"
    );
    drop(read);

    let mut later = super::catalogue::begin_unchecked(&state).await;
    let (rows, total) = shop_listings(&state, &mut later, &page("0")).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(rows[0].trade_id, trades[1]);
    assert!(rows[0].sale.coupon.is_none(), "the coupon ended");
    drop(later);

    // The read's clock decides, not the database's: a read held at the
    // first one's instant still has both.
    let mut held = super::catalogue::begin_unchecked(&state).await;
    held.now = instant;
    let all = parse_shop_filters(&[("first".to_string(), "10".to_string())]);
    let (rows, total) = shop_listings(&state, &mut held, &all).await.unwrap();
    assert_eq!(total, 2);
    assert!(
        rows[1].sale.coupon.is_some(),
        "the coupon at the read's instant"
    );
    drop(held);
    pool.close().await;
}

/// One contract and one item id on both networks: the read that names both
/// pages the two rows itself and keeps the exact total on every page, as the
/// paged read and its count do over the whole contract.
#[tokio::test]
async fn an_item_on_two_networks_keeps_its_total_on_every_page() {
    use super::items::{ItemFilters, list_items};
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    let contract = contract_of(&tag(), 3);
    for (network, chain_id, item_id, created_at) in [
        ("matic", 137, "7", 2),
        ("ethereum", 1, "7", 1),
        ("matic", 137, "8", 3),
    ] {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ($1, $2, $3::numeric, $4, 'wearable_v2', $5, $6, 'common', 0, 10, 10, 0, '', 'Item', 'hat', $7, 0, 0, now())",
        )
        .bind(network)
        .bind(&contract)
        .bind(item_id)
        .bind(chain_id)
        .bind(format!("urn:decentraland:{network}:collections-v2:{contract}:{item_id}"))
        .bind(CREATOR)
        .bind(created_at)
        .execute(&pool)
        .await
        .unwrap();
    }
    let read = |item_id: Option<&str>, first: i64, skip: i64| {
        let f = ItemFilters {
            contract_addresses: vec![contract.clone()],
            item_id: item_id.map(String::from),
            first: Some(first),
            skip: Some(skip),
            ..ItemFilters::default()
        };
        let state = state.clone();
        async move {
            let mut read = crate::market::catalogue::begin_unchecked(&state).await;
            let (items, total) = list_items(&state, &mut read, &f).await.unwrap();
            let chains: Vec<i64> = items
                .iter()
                .map(|i| {
                    serde_json::to_value(i).unwrap()["chainId"]
                        .as_i64()
                        .unwrap()
                })
                .collect();
            (chains, total)
        }
    };
    for (first, skip, chains) in [
        (1, 0, vec![137]),
        (1, 1, vec![1]),
        (1, 2, vec![]),
        (5, 0, vec![137, 1]),
        (0, 0, vec![]),
    ] {
        assert_eq!(
            read(Some("7"), first, skip).await,
            (chains, 2),
            "first={first} skip={skip}"
        );
    }
    assert_eq!(
        read(None, 1, 0).await,
        (vec![137], 3),
        "the whole contract: a full page, then its count"
    );
    sqlx::query("DELETE FROM shop.items WHERE contract_address = $1")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
}

/// The `public_item_order` ids the shared `unified_trades` view serves now.
async fn open_item_order_ids(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "WITH {} SELECT id::text FROM unified_trades WHERE type = 'public_item_order'",
        super::catalog::unified_trades_cte("$1", "$2")
    )))
    .bind(chrono::Utc::now().naive_utc())
    .bind(None::<chrono::NaiveDateTime>)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn item_order_json(signer: &str, contract: &str) -> String {
    format!(
        r#"{{ "signer": "{signer}", "signature": "0x00", "type": "public_item_order", "network": "MATIC", "chainId": 137,
             "checks": {{ "uses": 1, "expiration": 4102444800000, "effective": 0, "salt": "0x1234", "contractSignatureIndex": 0, "signerSignatureIndex": 0, "allowedRoot": "0x", "externalChecks": [] }},
             "sent": [ {{"assetType": 4, "contractAddress": "{contract}", "itemId": "1", "extra": "0x"}} ],
             "received": [ {{"assetType": 1, "contractAddress": "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", "amount": "1000000000000000000", "extra": "0x", "beneficiary": "{signer}"}} ] }}"#
    )
}

/// On a network the collections index owns, a public item order's signer
/// is checked against the item's creator under the index's authorizing
/// publication, read in the statement that reads the creator.
#[tokio::test]
async fn on_an_owned_network_an_item_order_needs_an_authorizing_publication() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    use super::catalogue::owning;
    super::trade_events::tests::publish_cursors(&pool).await;
    let contract = contract_of(&tag(), 9);
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let mut trade = listings::test_support::parse(&item_order_json(
        &listings::test_support::signer().address().to_checksum(None),
        &contract,
    ));
    listings::test_support::sign(&mut trade, &marketplace);
    let signer = trade.signer.clone();
    seed_item_row(&pool, &contract, "1", WALLET_A).await;
    sqlx::query("UPDATE shop.items SET creator = lower($2) WHERE contract_address = $1")
        .bind(&contract)
        .bind(&signer)
        .execute(&pool)
        .await
        .unwrap();
    let unavailable = |e: listings::TradeCreationError| match e {
        listings::TradeCreationError::CatalogueUnavailable(why) => why,
        other => panic!("expected the index to refuse: {other}"),
    };

    // A creatorship transfer walked past the publication, a stale
    // publication, a rewind: no order is authorized on them.
    owning::own(&pool, "matic", 137, 100, 60).await;
    owning::walk_past(&pool, "matic", 101, &contract).await;
    let why = unavailable(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
    );
    assert!(why.contains("walked"), "{why}");
    owning::own(&pool, "matic", 137, 101, 31 * 60).await;
    unavailable(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
    );
    owning::rewind(&pool, "matic").await;
    unavailable(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
    );

    // Published a minute ago: the creator signs it.
    owning::own(&pool, "matic", 137, 101, 60).await;
    let id = listings::create_trade(&pool, None, &trade, &signer, 1_000)
        .await
        .unwrap();
    crate::test_db::open_trade_verdict(&pool, &id).await;
    assert!(open_item_order_ids(&pool).await.contains(&id));
}

#[tokio::test]
async fn a_signed_item_order_is_stored_once_and_only_behind_the_write_switch() {
    use alloy::signers::SignerSync;
    let Some(state) = state_with_db(Settings {
        data_writes_enabled: true,
        ..Settings::for_tests()
    })
    .await
    else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let contract = contract_of(&t, 9);
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();

    // The direct path: an item order needs no ownership call; the second insert is the duplicate.
    let mut trade = listings::test_support::parse(&item_order_json(
        &listings::test_support::signer().address().to_checksum(None),
        &contract,
    ));
    listings::test_support::sign(&mut trade, &marketplace);
    let signer = trade.signer.clone();
    // A primary sale is the creator's: an unmirrored item, or another
    // creator's, is refused before the insert.
    assert!(matches!(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
        listings::TradeCreationError::ItemUnknown
    ));
    seed_item_row(&pool, &contract, "1", WALLET_A).await;
    assert!(matches!(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
        listings::TradeCreationError::NotTheCreator
    ));
    // The rows a reader serves leave out an item order its creator did not sign.
    let foreign = listings::insert_trade(&pool, &trade, "MATIC", marketplace.address)
        .await
        .unwrap();
    assert!(!open_item_order_ids(&pool).await.contains(&foreign));
    delete_trade(&pool, &foreign).await;
    sqlx::query("UPDATE shop.items SET creator = lower($2) WHERE contract_address = $1")
        .bind(&contract)
        .bind(&signer)
        .execute(&pool)
        .await
        .unwrap();
    let id = listings::create_trade(&pool, None, &trade, &signer, 1_000)
        .await
        .unwrap();
    assert!(!open_item_order_ids(&pool).await.contains(&id));
    crate::test_db::open_trade_verdict(&pool, &id).await;
    assert!(open_item_order_ids(&pool).await.contains(&id));
    assert!(matches!(
        listings::create_trade(&pool, None, &trade, &signer, 1_000)
            .await
            .unwrap_err(),
        listings::TradeCreationError::Duplicate
    ));
    seed_item_row(&pool, &contract_of(&t, 8), "1", &sf::address()).await;
    let (kind, stored_signer, contract_col, assets): (String, String, String, i64) = sqlx::query_as(
        "SELECT t.type::text, t.signer, t.contract, (SELECT count(*) FROM shop.trade_assets a WHERE a.trade_id = t.id) FROM shop.trades t WHERE t.id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (kind.as_str(), stored_signer, contract_col.as_str(), assets),
        (
            "public_item_order",
            signer.to_lowercase(),
            marketplace.address,
            2
        )
    );
    let item_id: String = sqlx::query_scalar("SELECT i.item_id FROM shop.trade_assets_item i JOIN shop.trade_assets a ON a.id = i.asset_id WHERE a.trade_id = $1::uuid").bind(&id).fetch_one(&pool).await.unwrap();
    assert_eq!(item_id, "1");
    let (status, body) = get(market_router(state.clone()), &format!("/v1/trades/{id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["type"], "public_item_order");
    assert!(
        body["data"].get("mirroredFrom").is_none(),
        "a local trade: {}",
        body["data"]
    );

    // The route: the auth-chain wallet signs both the fetch and the EIP-712 trade.
    let wallet: alloy::signers::local::PrivateKeySigner = sf::KEY.parse().unwrap();
    let mut trade =
        listings::test_support::parse(&item_order_json(&sf::address(), &contract_of(&t, 8)));
    let hash = listings::signing_hash(&trade, &marketplace).unwrap();
    trade.signature = format!(
        "0x{}",
        hex::encode(wallet.sign_hash_sync(&hash).unwrap().as_bytes())
    );
    let body_json: Value = serde_json::from_str(
        &item_order_json(&sf::address(), &contract_of(&t, 8)).replace(
            "\"signature\": \"0x00\"",
            &format!("\"signature\": \"{}\"", trade.signature),
        ),
    )
    .unwrap();
    let metadata = r#"{"signer":"dcl:marketplace","intent":"dcl:create-trade"}"#;
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        "/v1/trades",
        signed_headers("post", "/v1/trades", metadata, true).await,
        Some(body_json.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["ok"], true);
    let created = body["data"]["id"].as_str().unwrap().to_string();
    // The 201 carries the stored trade, `received` included, as the read answers it.
    assert_eq!(
        body["data"]["received"].as_array().map(Vec::len),
        Some(1),
        "{body}"
    );
    let (status, read) = get(
        market_router(state.clone()),
        &format!("/v1/trades/{created}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(body["data"], read["data"]);
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        "/v1/trades",
        signed_headers("post", "/v1/trades", metadata, true).await,
        Some(body_json.clone()),
    )
    .await;
    assert_eq!(
        (status, body["ok"].as_bool()),
        (StatusCode::CONFLICT, Some(false)),
        "{body}"
    );
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        "/v1/trades",
        signed_headers(
            "post",
            "/v1/trades",
            r#"{"signer":"dcl:marketplace"}"#,
            true,
        )
        .await,
        Some(body_json.clone()),
    )
    .await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("Invalid auth intent to perform this operation")
        )
    );
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        "/v1/trades",
        HeaderMap::new(),
        Some(body_json.clone()),
    )
    .await;
    assert_eq!(
        (status, body["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Invalid auth signer"))
    );
    let mut other_signer = body_json.clone();
    other_signer["signer"] = json!(WALLET_A);
    let (status, body) = call(
        market_router(state.clone()),
        "POST",
        "/v1/trades",
        signed_headers("post", "/v1/trades", metadata, true).await,
        Some(other_signer),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the authenticated address is not the trade signer: {body}"
    );

    // Writes off: the same request is the switch's 503 before any verification.
    let off = state_without_db_settings(Settings::for_tests());
    let (status, body) = call(
        market_router(off),
        "POST",
        "/v1/trades",
        HeaderMap::new(),
        Some(body_json),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");

    // A signature this node does not store is the upstream 404, index or not.
    let (status, body) = get(market_router(state.clone()), "/v1/trades/0xabc/accept").await;
    assert_eq!(
        (status, body["ok"].as_bool()),
        (StatusCode::NOT_FOUND, Some(false))
    );

    for id in [id, created] {
        delete_trade(&pool, &id).await;
    }
    cleanup_mirror(&pool, &[contract, contract_of(&t, 8)]).await;
}

fn item_bid_json(signer: &str, contract: &str, item_id: &str) -> String {
    format!(
        r#"{{ "signer": "{signer}", "signature": "0x00", "type": "bid", "network": "MATIC", "chainId": 137,
             "checks": {{ "uses": 1, "expiration": 4102444800000, "effective": 0, "salt": "0x1234", "contractSignatureIndex": 0, "signerSignatureIndex": 0, "allowedRoot": "0x", "externalChecks": [] }},
             "sent": [ {{"assetType": 1, "contractAddress": "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", "amount": "1500000000000000000", "extra": "0x"}} ],
             "received": [ {{"assetType": 4, "contractAddress": "{contract}", "itemId": "{item_id}", "extra": "0x", "beneficiary": "{signer}"}} ] }}"#
    )
}

async fn bid_notifications(pool: &PgPool, address: &str) -> Vec<(uuid::Uuid, Value)> {
    sqlx::query_as("SELECT id, metadata FROM social.notifications WHERE address = $1 AND type = 'bid_received'")
        .bind(address)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_local_bid_notifies_the_item_creator_once() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = contract_of(&t, 7);
    let creator = contract_of(&t, 6);
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
             total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', $1, 1, 137, 'wearable_v2', $2, $3, 'legendary', 0, 10, 10, 0, 'https://img.example/1.png', 'Space Jams', 'hat', 0, 0, 0, now())",
    )
    .bind(&contract)
    .bind(format!("urn:decentraland:matic:collections-v2:{contract}:1"))
    .bind(&creator)
    .execute(&pool)
    .await
    .unwrap();
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let signer = listings::test_support::signer().address().to_checksum(None);
    let bid = |item: &str| {
        let mut trade = listings::test_support::parse(&item_bid_json(&signer, &contract, item));
        listings::test_support::sign(&mut trade, &marketplace);
        trade
    };

    let trade = bid("1");
    let id = listings::create_trade(&pool, Some(&state), &trade, &signer, 1_000)
        .await
        .unwrap();
    assert!(matches!(
        listings::create_trade(&pool, Some(&state), &trade, &signer, 1_000)
            .await
            .unwrap_err(),
        listings::TradeCreationError::Duplicate
    ));
    // A bid on an item no index describes is stored without a notification.
    let unknown = listings::create_trade(&pool, Some(&state), &bid("2"), &signer, 1_000)
        .await
        .unwrap();
    let rows = bid_notifications(&pool, &creator).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].1,
        json!({
            "image": "https://img.example/1.png",
            "seller": creator,
            "category": "wearable",
            "rarity": "legendary",
            "link": "https://decentraland.org/marketplace/account?section=bids",
            "nftName": "Space Jams",
            "price": "1500000000000000000",
            "title": "Bid Received",
            "description": "You received a bid of 1.5 MANA for this Space Jams.",
            "network": "MATIC",
        })
    );

    sqlx::query("DELETE FROM social.notifications WHERE address = $1")
        .bind(&creator)
        .execute(&pool)
        .await
        .unwrap();
    delete_trade(&pool, &id).await;
    delete_trade(&pool, &unknown).await;
    cleanup_mirror(&pool, &[contract]).await;
}

/// A bid on the bidder's own item notifies nobody, and a failing
/// notification insert leaves the bid stored.
#[tokio::test]
async fn a_bid_stands_without_its_notification() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = contract_of(&t, 8);
    let creator = contract_of(&t, 9);
    let signer = listings::test_support::signer().address().to_checksum(None);
    let own = signer.to_ascii_lowercase();
    for (item, by) in [("1", &creator), ("2", &own)] {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, $2::numeric, 137, 'wearable_v2', $3, $4, 'rare', 0, 10, 10, 0, 'https://img.example/1.png', 'Hat', 'hat', 0, 0, 0, now())",
        )
        .bind(&contract)
        .bind(item)
        .bind(format!("urn:decentraland:matic:collections-v2:{contract}:{item}"))
        .bind(by)
        .execute(&pool)
        .await
        .unwrap();
    }
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let bid = |item: &str| {
        let mut trade = listings::test_support::parse(&item_bid_json(&signer, &contract, item));
        listings::test_support::sign(&mut trade, &marketplace);
        trade
    };

    let self_bid = listings::create_trade(&pool, Some(&state), &bid("2"), &signer, 1_000)
        .await
        .unwrap();
    assert!(
        bid_notifications(&pool, &own).await.is_empty(),
        "no self-notification"
    );

    let func = format!("fail_bid_{t}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE FUNCTION public.{func}() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN IF NEW.address = '{creator}' THEN RAISE EXCEPTION 'notification refused'; END IF; RETURN NEW; END $f$"
    )))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER {func} BEFORE INSERT ON social.notifications FOR EACH ROW EXECUTE FUNCTION public.{func}()"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let stored = listings::create_trade(&pool, Some(&state), &bid("1"), &signer, 1_000).await;
    for drop in [
        format!("DROP TRIGGER {func} ON social.notifications"),
        format!("DROP FUNCTION public.{func}()"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(drop))
            .execute(&pool)
            .await
            .unwrap();
    }
    let id = stored.expect("the bid is created although its notification failed");
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM shop.trades WHERE id = $1::uuid)")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(exists);
    assert!(bid_notifications(&pool, &creator).await.is_empty());

    delete_trade(&pool, &id).await;
    delete_trade(&pool, &self_bid).await;
    cleanup_mirror(&pool, &[contract]).await;
}

/// marketplace-server ae872a4a `validateTradeByType` refuses a second open
/// order for an item or NFT and a second open bid by the same bidder on the
/// same asset (409); a closed one no longer counts.
#[tokio::test]
async fn a_second_open_order_or_bid_on_the_same_asset_is_refused() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = contract_of(&t, 4);
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let signer = listings::test_support::signer().address().to_checksum(None);
    seed_item_row(&pool, &contract, "1", &signer).await;
    let signed = |json: String, salt: &str| {
        let mut trade = listings::test_support::parse(
            &json.replace(r#""salt": "0x1234""#, &format!(r#""salt": "{salt}""#)),
        );
        listings::test_support::sign(&mut trade, &marketplace);
        trade
    };
    let create = |trade: listings::TradeCreation| {
        let (pool, signer) = (pool.clone(), signer.clone());
        let now_ms = chrono::Utc::now().timestamp_millis();
        async move { listings::create_trade(&pool, None, &trade, &signer, now_ms).await }
    };

    let first = create(signed(item_order_json(&signer, &contract), "0x01"))
        .await
        .unwrap();
    let second = create(signed(item_order_json(&signer, &contract), "0x02")).await;
    let err = second.unwrap_err();
    assert!(
        matches!(err, listings::TradeCreationError::DuplicateOpen(_)),
        "{err}"
    );
    assert_eq!(
        err.to_string(),
        "There is already an open order for this Item"
    );
    // A first order without a verified V3 digest is left out of the
    // listings, but still counts: it may still execute on chain, or be
    // verified later, and two open orders would then be listed.
    sqlx::query("INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block, digest_failed_at) VALUES ($1::uuid, 'matic', 'open', 10, timezone('UTC', now()))
         ON CONFLICT (trade_id) DO UPDATE SET digest_failed_at=EXCLUDED.digest_failed_at")
        .bind(&first)
        .execute(&pool)
        .await
        .unwrap();
    let marked = create(signed(item_order_json(&signer, &contract), "0x03")).await;
    assert!(
        matches!(marked, Err(listings::TradeCreationError::DuplicateOpen(_))),
        "{marked:?}"
    );
    sqlx::query("DELETE FROM shop.trade_chain_state WHERE trade_id = $1::uuid")
        .bind(&first)
        .execute(&pool)
        .await
        .unwrap();
    // Once the first order is closed, the item can be listed again.
    sqlx::query("UPDATE shop.trades SET expires_at = '2000-01-01' WHERE id = $1::uuid")
        .bind(&first)
        .execute(&pool)
        .await
        .unwrap();
    let relisted = create(signed(item_order_json(&signer, &contract), "0x02"))
        .await
        .unwrap();

    let bid = create(signed(item_bid_json(&signer, &contract, "7"), "0x03"))
        .await
        .unwrap();
    let err = create(signed(item_bid_json(&signer, &contract, "7"), "0x04"))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "There is already a bid with the same parameters"
    );
    // Another item is another asset.
    let other_bid = create(signed(item_bid_json(&signer, &contract, "8"), "0x04"))
        .await
        .unwrap();

    for id in [first, relisted, bid, other_bid] {
        delete_trade(&pool, &id).await;
    }
    cleanup_mirror(&pool, &[contract]).await;
}

/// An open NFT order blocks only its own signer's second order: another
/// wallet's still-open order (a previous owner's, never executed) does not
/// block the current owner, and a cancelled order releases the token.
#[tokio::test]
async fn an_open_nft_order_blocks_only_its_signers_second_order() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let contract = contract_of(&t, 5);
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let signer = listings::test_support::signer().address().to_checksum(None);
    let order = |token_id: &str, salt: &str, by: &str| {
        let mut trade = listings::test_support::parse(
            &listings::test_support::trade_json_on(&signer, "0x00", 137)
                .replace(r#""salt": "0x1234""#, &format!(r#""salt": "{salt}""#)),
        );
        trade.sent[0].contract_address = contract.clone();
        trade.sent[0].token_id = Some(token_id.to_string());
        listings::test_support::sign(&mut trade, &marketplace);
        trade.signer = by.to_string();
        trade
    };
    let now = chrono::Utc::now().naive_utc();
    let check = |trade: listings::TradeCreation| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            let out = listings::refuse_duplicate_open(&mut tx, &trade, "MATIC", None, now).await;
            tx.rollback().await.unwrap();
            out
        }
    };
    let mine = listings::insert_trade(
        &pool,
        &order("5", "0x31", &signer),
        "MATIC",
        marketplace.address,
    )
    .await
    .unwrap();
    let previous_owner = listings::insert_trade(
        &pool,
        &order("6", "0x32", WALLET_A),
        "MATIC",
        marketplace.address,
    )
    .await
    .unwrap();

    let err = check(order("5", "0x33", &signer)).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "There is already an open order for this NFT"
    );
    check(order("5", "0x33", WALLET_A))
        .await
        .expect("another wallet's order is not this signer's duplicate");
    check(order("6", "0x34", &signer))
        .await
        .expect("a previous owner's open order does not block the current owner");

    let hashed: String =
        sqlx::query_scalar("SELECT hashed_signature FROM shop.trades WHERE id = $1::uuid")
            .bind(&mine)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) VALUES ($1, 'signer', lower($2), '0x00')",
    )
    .bind(&hashed)
    .bind(&signer)
    .execute(&pool)
    .await
    .unwrap();
    check(order("5", "0x33", &signer))
        .await
        .expect("a cancelled order releases the token");

    for id in [mine, previous_owner] {
        delete_trade(&pool, &id).await;
    }
}

/// A token or item id stored before the create path checked it (an empty
/// string, a hex spelling) is left out of the open bids and listings, never a
/// cast error that fails the whole read.
#[tokio::test]
async fn a_stored_malformed_token_id_does_not_break_the_bid_or_listing_reads() {
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let contract = contract_of(&t, 3);
    let marketplace = listings::offchain_marketplace_v3(137).unwrap();
    let signer = listings::test_support::signer().address().to_checksum(None);
    let nft_bid = |token_id: &str, salt: &str| {
        let mut trade = listings::test_support::parse(
            &item_bid_json(&signer, &contract, "1")
                .replace(r#""assetType": 4"#, r#""assetType": 3"#)
                .replace(r#""itemId": "1""#, &format!(r#""tokenId": "{token_id}""#))
                .replace(r#""salt": "0x1234""#, &format!(r#""salt": "{salt}""#)),
        );
        listings::test_support::sign(&mut trade, &marketplace);
        trade
    };
    let mut ids = Vec::new();
    for (token_id, salt) in [("", "0x11"), ("0x2a", "0x12"), ("42", "0x13")] {
        ids.push(
            listings::insert_trade(
                &pool,
                &nft_bid(token_id, salt),
                "MATIC",
                marketplace.address,
            )
            .await
            .unwrap(),
        );
    }
    let mut order =
        listings::test_support::parse(&listings::test_support::trade_json_on(&signer, "0x00", 137));
    order.sent[0].contract_address = contract.clone();
    order.sent[0].token_id = Some(String::new());
    listings::test_support::sign(&mut order, &marketplace);
    ids.push(
        listings::insert_trade(&pool, &order, "MATIC", marketplace.address)
            .await
            .unwrap(),
    );

    let bids: Vec<(String, String)> =
        sqlx::query_as(sqlx::AssertSqlSafe(super::bids::test_trades_bids_sql()))
            .bind(chrono::Utc::now().naive_utc())
            .bind(None::<chrono::NaiveDateTime>)
            .fetch_all(&pool)
            .await
            .expect("one malformed row does not fail the bids read");
    let listed: Vec<&String> = bids
        .iter()
        .map(|(id, _)| id)
        .filter(|id| ids.contains(id))
        .collect();
    assert_eq!(listed, vec![&ids[2]], "{bids:?}");
    let listings: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "WITH {} SELECT id::text FROM unified_trades",
        super::catalog::unified_trades_cte("$1", "$2")
    )))
    .bind(chrono::Utc::now().naive_utc())
    .bind(None::<chrono::NaiveDateTime>)
    .fetch_all(&pool)
    .await
    .expect("one malformed row does not fail the listings read");
    assert!(!listings.contains(&ids[3]));

    for id in ids {
        delete_trade(&pool, &id).await;
    }
}

#[tokio::test]
async fn catalogue_id_pages_keep_the_filtered_rows_and_offer_order() {
    use super::items::{CatalogItemsParams, ItemFilters, ServedItems, build_items_query};
    use super::shop::ShopSortBy;

    let Some(own) = super::tests::support::OwnDb::create("catalogue_id_pages").await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let contract = contract_of(&tag(), 1);
    for id in ["0", "1", "2", "3"] {
        seed_item_row(pool, &contract, id, CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved=true, created_at=item_id::bigint",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut offers = Vec::new();
    for (id, amount) in [
        ("1", "200000000000000000"),
        ("1", "100000000000000000"),
        ("2", "300000000000000000"),
    ] {
        let sent = Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: id.into(),
        };
        let received = Asset {
            asset_type: 2,
            contract: "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0".into(),
            value: amount.into(),
        };
        offers.push(
            insert_trade(pool, "public_item_order", CREATOR, sent, received)
                .await
                .0,
        );
    }
    // Give the cheapest trade two equal-price payments with different
    // beneficiaries. The lower beneficiary wins on both read paths.
    sqlx::query(
        "WITH payment AS (
            INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address, beneficiary)
            SELECT trade_id, direction, asset_type, contract_address, $2
            FROM shop.trade_assets WHERE trade_id=$1::uuid AND direction='received' RETURNING id)
         INSERT INTO shop.trade_assets_erc20 (asset_id, amount)
         SELECT id, 100000000000000000 FROM payment",
    )
    .bind(&offers[1])
    .bind(WALLET_B)
    .execute(pool)
    .await
    .unwrap();
    super::trade_listing::drain_all(pool).await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM shop.trade_listing_legs WHERE trade_id=$1::uuid",
        )
        .bind(&offers[1])
        .fetch_one(pool)
        .await
        .unwrap(),
        2
    );
    let ids = ["1", "01", "2", "2", "3", "0-extra"]
        .map(|id| format!("{contract}-{id}"))
        .to_vec();
    let now = chrono::Utc::now().naive_utc();
    let rows = async |filter: &ItemFilters, catalog: &CatalogItemsParams, count: bool| {
        let (sql, args) = build_items_query(
            filter,
            &ServedItems::mainnets(),
            Some("1"),
            Some(catalog),
            now,
            None,
            count,
        );
        sqlx::query_scalar_with::<_, Value, _>(
            sqlx::AssertSqlSafe(format!("SELECT to_jsonb(result) FROM ({sql}) result")),
            args,
        )
        .fetch_all(pool)
        .await
        .unwrap()
    };
    for (sort, sale, min, search) in [
        (ShopSortBy::Newest, None, None, None),
        (ShopSortBy::Name, None, None, Some("fixture")),
        (ShopSortBy::Cheapest, Some(true), Some(1.0), None),
        (ShopSortBy::MostExpensive, Some(false), None, None),
    ] {
        let catalog = CatalogItemsParams {
            sort_by: Some(sort),
            min_price_credits: min,
            ..Default::default()
        };
        let full = ItemFilters {
            is_on_sale: sale,
            search: search.map(str::to_owned),
            ..Default::default()
        };
        let expected: Vec<_> = rows(&full, &catalog, false)
            .await
            .into_iter()
            .filter(|r| {
                let id = format!(
                    "{}-{}",
                    r["contract_address"].as_str().unwrap(),
                    r["item_id"].as_str().unwrap()
                );
                ids.contains(&id)
            })
            .collect();
        if sort == ShopSortBy::Newest {
            assert_eq!(expected.len(), 3);
            let cheapest = expected.last().unwrap();
            assert_eq!(cheapest["trade_id"], offers[1]);
            assert_eq!(cheapest["trade_beneficiary"], WALLET_B);
            assert_eq!(cheapest["trade_price"], "100000000000000000");
            assert_eq!(cheapest["price_credits"], 1);
        }
        let mut batch = ItemFilters {
            ids: ids.clone(),
            ..full
        };
        assert_eq!(
            rows(&batch, &catalog, true).await[0]["count"],
            expected.len()
        );
        for skip in 0..=expected.len() {
            batch.skip = Some(i64::try_from(skip).unwrap());
            batch.first = Some(1);
            assert_eq!(
                rows(&batch, &catalog, false).await,
                expected[skip..].iter().take(1).cloned().collect::<Vec<_>>()
            );
        }
    }

    let unpriced = ItemFilters {
        ids: ids.clone(),
        sort_by: Some(super::items::ItemSortBy::RecentlyListed),
        ..Default::default()
    };
    let (sql, args) = build_items_query(
        &unpriced,
        &ServedItems::mainnets(),
        None,
        Some(&CatalogItemsParams::default()),
        now,
        None,
        false,
    );
    assert_eq!(
        sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
            .fetch_all(pool)
            .await
            .unwrap()
            .len(),
        3
    );

    let malformed = ItemFilters {
        ids: vec![
            format!("{contract}-01"),
            format!("{contract}-1-extra"),
            format!("{}-1", contract.to_uppercase()),
            format!("{contract}-{}", "9".repeat(79)),
        ],
        ..Default::default()
    };
    assert!(
        rows(&malformed, &CatalogItemsParams::default(), false)
            .await
            .is_empty()
    );
    assert_eq!(
        rows(&malformed, &CatalogItemsParams::default(), true).await[0]["count"],
        0
    );

    // Every stored numeric spelling that the wire ID can name is retained.
    for (c, id) in [
        ("fixture-dash", "-7"),
        ("fixture-dash-", "7"),
        ("fixture-dash", "NaN"),
    ] {
        seed_item_row(pool, c, id, CREATOR).await;
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved=true WHERE contract_address LIKE 'fixture-dash%'")
        .execute(pool).await.unwrap();
    let ambiguous = ItemFilters {
        ids: vec!["fixture-dash--7".into(), "fixture-dash-NaN".into()],
        ..Default::default()
    };
    assert_eq!(
        rows(&ambiguous, &CatalogItemsParams::default(), true).await[0]["count"],
        3
    );

    // Same contract and item on both served networks, with all sort keys tied.
    sqlx::query(
        "UPDATE shop.items SET network='ethereum',chain_id=1,urn=urn||'-ethereum'
        WHERE item_id=3",
    )
    .execute(pool)
    .await
    .unwrap();
    seed_item_row(pool, &contract, "3", CREATOR).await;
    sqlx::query(
        "UPDATE shop.items SET created_at=3,search_is_collection_approved=true WHERE item_id=3",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut tied = ItemFilters {
        ids: vec![format!("{contract}-3")],
        first: Some(1),
        ..Default::default()
    };
    assert_eq!(
        rows(&tied, &CatalogItemsParams::default(), false).await[0]["network"],
        "ethereum"
    );
    tied.skip = Some(1);
    assert_eq!(
        rows(&tied, &CatalogItemsParams::default(), false).await[0]["network"],
        "matic"
    );
    own.drop().await;
}

/// A row as its columns: name, type (a `varchar` is read as `text`) and raw
/// value.
type RawRow = Vec<(String, String, Option<Vec<u8>>)>;

/// A page and its total.
type GridAnswer = (Vec<RawRow>, i64);

fn raw_rows(rows: &[sqlx::postgres::PgRow]) -> Vec<RawRow> {
    use sqlx::{Column, Row, TypeInfo, ValueRef};
    rows.iter()
        .map(|row| {
            row.columns()
                .iter()
                .map(|column| {
                    let value = row.try_get_raw(column.ordinal()).unwrap();
                    let ty = match column.type_info().name() {
                        "VARCHAR" => "TEXT".to_owned(),
                        ty => ty.to_owned(),
                    };
                    let bytes = (!value.is_null()).then(|| value.as_bytes().unwrap().to_vec());
                    (column.name().to_owned(), ty, bytes)
                })
                .collect()
        })
        .collect()
}

/// The grid as the per-item lateral reads it: `f`'s page and its total.
async fn lateral_grid(
    conn: &mut sqlx::PgConnection,
    f: &super::items::ItemFilters,
    catalog: &super::items::CatalogItemsParams,
    (served, rate): (&super::items::ServedItems, &str),
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
) -> GridAnswer {
    use super::items::build_items_query;
    use sqlx::Row;
    let (sql, args) = build_items_query(f, served, Some(rate), Some(catalog), now, since, false);
    let rows = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
    let (sql, args) = build_items_query(f, served, Some(rate), Some(catalog), now, since, true);
    let total = sqlx::query_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_one(&mut *conn)
        .await
        .unwrap()
        .get("count");
    (raw_rows(&rows), total)
}

/// What [`assert_grid_reads_its_winners`] saw over its requests.
struct GridRun {
    /// The winners' count.
    winners: usize,
    /// How many requests read the winners.
    reading: usize,
    /// How many of those answered a page with a row and a positive total.
    reading_answered: usize,
    /// Every item (contract, item ID) a page showed.
    shown: std::collections::BTreeSet<(String, String)>,
}

/// Every request of `requests` answers on one snapshot as the per-item
/// lateral does, for the items `served` admits at MANA's USD `rate`.
async fn assert_grid_reads_its_winners(
    pool: &PgPool,
    requests: &[String],
    now: chrono::NaiveDateTime,
    since: Option<chrono::NaiveDateTime>,
    legs: bool,
    (served, rate): (&super::items::ServedItems, &str),
    phase: &str,
) -> GridRun {
    use super::items::{
        items_rows, parse_catalog_items_params, parse_filters, read_item_winners, reads_winners,
    };
    use sqlx::Row;
    let _legs = super::trade_listing::test_support::reads_on(legs);
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .unwrap();
    let winners = read_item_winners(&mut tx, rate, now, since).await.unwrap();
    let (mut read, mut read_answered) = (0, 0);
    let mut shown = std::collections::BTreeSet::new();
    for query in requests {
        let pairs: Vec<(String, String)> = query
            .split('&')
            .map(|kv| {
                let (k, v) = kv.split_once('=').unwrap();
                (k.to_owned(), v.to_owned())
            })
            .collect();
        let f = parse_filters(&pairs).unwrap();
        let catalog = parse_catalog_items_params(&pairs);
        let expected = lateral_grid(&mut tx, &f, &catalog, (served, rate), now, since).await;
        let (rows, total) = items_rows(&mut tx, &f, served, Some(rate), Some(&catalog), now, since)
            .await
            .unwrap();
        assert_eq!(
            (raw_rows(&rows), total),
            expected,
            "{phase}, legs {legs}, floor {since:?}, rate {rate}: {query}"
        );
        // The read's next statement plans with nested loops again.
        let nested: String = sqlx::query_scalar("SELECT current_setting('enable_nestloop')")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(nested, "on", "{phase}: {query}");
        let reading = reads_winners(&f, Some(rate), Some(&catalog), false);
        read += usize::from(reading);
        read_answered += usize::from(reading && !rows.is_empty() && total > 0);
        shown.extend(rows.iter().map(|row| {
            (
                row.get::<String, _>("contract_address"),
                row.get::<String, _>("item_id"),
            )
        }));
    }
    // The statements that carry the winners are never prepared, so no
    // generic plan is ever made for them; the winners' own statement is.
    let prepared: Vec<String> = sqlx::query_scalar("SELECT statement FROM pg_prepared_statements")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert!(
        !prepared.iter().any(|s| s.contains("item_trades")),
        "{phase}: {prepared:?}"
    );
    assert!(
        prepared
            .iter()
            .any(|s| s.contains("SELECT DISTINCT ON (lower(u.network)")),
        "{phase}"
    );
    tx.rollback().await.unwrap();
    GridRun {
        winners: winners.len(),
        reading: read,
        reading_answered: read_answered,
        shown,
    }
}

/// `/v3/catalog/items` reads each open item order once where the orders
/// decide which items pass or their order: the price sorts, on sale or not,
/// the price ranges in credits and in MANA, and the search relevance. Every
/// request answers byte for byte as the per-item lateral does, page and
/// total, on one snapshot: with the listing legs off, and on before the
/// drain (every trade live), after it (the legs) and with a trade the
/// journal names; with no trades floor and with one. The states: two orders
/// of equal credit price, MANA against USD-pegged, broken by `created_at`;
/// one trade paying two beneficiaries the same; a sold-out item with an
/// open order; expired, not yet effective, cancelled and sold orders; a
/// signer who is not the creator; a store item whose collection dropped the
/// marketplace; one contract on both networks; an unapproved item; a store
/// price of 0; a price past the credit ceiling; a mirrored order behind
/// the floor; emotes, one of them social.
#[tokio::test]
async fn the_items_grid_reads_each_open_item_order_once() {
    use super::items::{parse_catalog_items_params, parse_filters, reads_winners};

    let Some(own) = super::tests::support::OwnDb::create("items_grid_winners").await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let a = contract_of(&tag(), 1);
    let b = contract_of(&tag(), 2);
    for id in 1..=14 {
        seed_item_row(pool, &a, &id.to_string(), CREATOR).await;
    }
    seed_item_row(pool, &b, "1", CREATOR).await;
    // Item 12 on both networks, each with its collection naming its marketplace.
    sqlx::query(
        "UPDATE shop.items SET network = 'ethereum', chain_id = 1, urn = urn || '-ethereum' \
         WHERE contract_address = $1 AND item_id = 12",
    )
    .bind(&a)
    .execute(pool)
    .await
    .unwrap();
    seed_item_row(pool, &a, "12", CREATOR).await;
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'ethereum', contract_address, 1, name, creator, owner, urn || '-ethereum', is_completed, is_approved, \
             is_editable, ARRAY[$2], created_at, updated_at, reviewed_at, mirrored_at \
         FROM shop.collections WHERE network = 'matic' AND contract_address = $1",
    )
    .bind(&a)
    .bind(listings::offchain_marketplace_v3(1).unwrap().address)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.items i SET search_is_collection_approved = true, created_at = i.item_id::bigint * 10, \
             name = v.name, rarity = v.rarity, category = v.category, item_type = v.item_type \
         FROM (VALUES (1, 'Red Hat', 'epic', 'hat', 'wearable_v2'), (2, 'Blue Hat', 'common', 'hat', 'wearable_v2'), \
                      (3, 'Green Shirt', 'epic', 'upper_body', 'wearable_v2'), (4, 'Gold Shirt', 'common', 'upper_body', 'wearable_v2'), \
                      (5, 'Fake Hat', 'common', 'hat', 'wearable_v2'), (6, 'Store Hat', 'epic', 'hat', 'wearable_v2'), \
                      (7, 'Mirrored Cap', 'common', 'hat', 'wearable_v2'), (8, 'Free Cap', 'common', 'hat', 'wearable_v2'), \
                      (9, 'Huge Cap', 'epic', 'hat', 'wearable_v2'), (10, 'Plain Mask', 'common', 'mask', 'wearable_v2'), \
                      (11, 'Hidden Mask', 'common', 'mask', 'wearable_v2'), (12, 'Twin Hat', 'common', 'hat', 'wearable_v2'), \
                      (13, 'Wave', 'common', 'dance', 'emote_v1'), (14, 'Hug', 'common', 'dance', 'emote_v1')) \
              v(id, name, rarity, category, item_type) \
         WHERE i.contract_address IN ($1, $2) AND i.item_id = v.id",
    )
    .bind(&a)
    .bind(&b)
    .execute(pool)
    .await
    .unwrap();
    // The grid orders by one column, then the contract and the item id, and
    // breaks no tie across networks: the two item 12s get their own
    // creation time and name, so every page has one order to compare.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.items SET created_at = 125, name = 'Twin Hat L1' WHERE contract_address = '{a}' AND item_id = 12 \
             AND network = 'ethereum';
         UPDATE shop.items SET available = 0 WHERE contract_address = '{a}' AND item_id = 3;
         UPDATE shop.items SET search_is_store_minter = true, price = 7000000000000000000 WHERE contract_address = '{a}' AND item_id = 6;
         UPDATE shop.items SET search_is_store_minter = true, price = 0 WHERE contract_address = '{a}' AND item_id = 8;
         UPDATE shop.items SET search_is_collection_approved = false WHERE contract_address = '{a}' AND item_id = 11;
         UPDATE shop.items SET emote_outcome_type = 'simple_outcome' WHERE contract_address = '{a}' AND item_id = 14;
         UPDATE shop.items SET search_is_store_minter = true, price = 5000000000000000000 WHERE contract_address = '{b}';
         UPDATE shop.collections SET minters = ARRAY['0x00000000000000000000000000000000000000aa'] WHERE contract_address = '{b}';"
    )))
    .execute(pool)
    .await
    .unwrap();
    let order = async |network: &str,
                       contract: &str,
                       item: &str,
                       signer: &str,
                       asset: i32,
                       amount: &str| {
        let chain = if network == "ETHEREUM" { 1 } else { 137 };
        insert_trade_on(
            pool,
            network,
            chain,
            "public_item_order",
            signer,
            Asset {
                asset_type: 4,
                contract: contract.into(),
                value: item.into(),
            },
            Asset {
                asset_type: asset,
                contract: listings::mana_token(chain).unwrap().into(),
                value: amount.into(),
            },
        )
        .await
    };
    let exec = async |sql: &str, id: &str| {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    };
    // Item 1: 1 USD and 2 MANA at 0.5 USD are one credit value; the newer wins.
    let (usd, _) = order("MATIC", &a, "1", CREATOR, 2, "1000000000000000000").await;
    let (mana, _) = order("MATIC", &a, "1", CREATOR, 1, "2000000000000000000").await;
    exec(
        "UPDATE shop.trades SET created_at = created_at - interval '2 hours' WHERE id = $1::uuid",
        &usd,
    )
    .await;
    exec(
        "UPDATE shop.trades SET created_at = created_at - interval '1 hour' WHERE id = $1::uuid",
        &mana,
    )
    .await;
    // Item 2: one trade paying two beneficiaries the same.
    let (split, _) = order("MATIC", &a, "2", CREATOR, 2, "3000000000000000000").await;
    sqlx::query(
        "WITH payment AS (
            INSERT INTO shop.trade_assets (trade_id, direction, asset_type, contract_address, beneficiary)
            SELECT trade_id, direction, asset_type, contract_address, $2
            FROM shop.trade_assets WHERE trade_id = $1::uuid AND direction = 'received' RETURNING id)
         INSERT INTO shop.trade_assets_erc20 (asset_id, amount)
         SELECT id, 3000000000000000000 FROM payment",
    )
    .bind(&split)
    .bind(WALLET_B)
    .execute(pool)
    .await
    .unwrap();
    // Item 3 is sold out; item 4's cheaper orders are expired, not yet
    // effective, cancelled and sold.
    order("MATIC", &a, "3", CREATOR, 2, "4000000000000000000").await;
    order("MATIC", &a, "4", CREATOR, 2, "6000000000000000000").await;
    let (expired, _) = order("MATIC", &a, "4", CREATOR, 2, "500000000000000000").await;
    exec("UPDATE shop.trades SET expires_at = timezone('UTC', now()) - interval '1 hour' WHERE id = $1::uuid", &expired).await;
    let (early, _) = order("MATIC", &a, "4", CREATOR, 2, "500000000000000000").await;
    exec("UPDATE shop.trades SET effective_since = timezone('UTC', now()) + interval '1 day' WHERE id = $1::uuid", &early).await;
    let (_, cancelled) = order("MATIC", &a, "4", CREATOR, 2, "500000000000000000").await;
    exec(
        &format!("INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) VALUES ($1, 'signer', '{CREATOR}', 'grid-cancel')"),
        &cancelled,
    )
    .await;
    let (sold, _) = order("MATIC", &a, "4", CREATOR, 2, "500000000000000000").await;
    exec(
        "UPDATE shop.trade_chain_state SET status = 'sold' WHERE trade_id = $1::uuid",
        &sold,
    )
    .await;
    // Item 5's order is signed by another wallet; collection b's item no
    // longer names the marketplace among its minters.
    order("MATIC", &a, "5", WALLET_A, 2, "100000000000000000").await;
    order("MATIC", &b, "1", CREATOR, 2, "100000000000000000").await;
    // Item 7's order is a mirror's copy from two days ago.
    let (mirrored, _) = order("MATIC", &a, "7", CREATOR, 2, "200000000000000000").await;
    exec(
        "UPDATE shop.trades SET mirrored_from = 'grid-mirror', mirrored_at = timezone('UTC', now()) - interval '2 days' WHERE id = $1::uuid",
        &mirrored,
    )
    .await;
    // Item 9 asks more than a credit amount holds.
    order(
        "MATIC",
        &a,
        "9",
        CREATOR,
        2,
        "115792089237316195423570985008687907853269984665640564039457584007913129639935",
    )
    .await;
    order("MATIC", &a, "11", CREATOR, 2, "100000000000000000").await;
    order("MATIC", &a, "12", CREATOR, 2, "8000000000000000000").await;
    order("ETHEREUM", &a, "12", CREATOR, 2, "900000000000000000").await;
    order("MATIC", &a, "13", CREATOR, 2, "2000000000000000000").await;
    order("MATIC", &a, "14", CREATOR, 1, "2000000000000000000").await;

    let mut requests = Vec::new();
    for page in ["first=3", "first=3&skip=3", "first=48"] {
        for sort in ["newest", "cheapest", "most_expensive", "name"] {
            for status in ["", "&isOnSale=false", "&isOnSale=true"] {
                requests.push(format!("{page}&sortBy={sort}{status}"));
            }
        }
    }
    requests.extend(
        [
            // `/v1/search`'s items section sends the search and `first` alone.
            "first=3&search=hat",
            "first=48&search=hat",
            "first=3&skip=3&search=hat&sortBy=relevance",
            "first=3&search=hat&sortBy=cheapest",
            "first=3&search=hat&sortBy=newest&isOnSale=false",
            "first=3&sortBy=cheapest&minPriceCredits=1",
            "first=3&sortBy=newest&maxPriceCredits=5",
            "first=48&minPriceCredits=1&maxPriceCredits=10",
            "first=3&sortBy=newest&minPrice=1000000000000000000",
            "first=48&maxPrice=5000000000000000000",
            "first=48&sortBy=cheapest&minPrice=1",
            "first=3&sortBy=cheapest&isSoldOut=true",
            "first=48&isSoldOut=true&isOnSale=false",
            "first=3&category=wearable&sortBy=cheapest",
            "first=3&category=emote&sortBy=cheapest&isOnSale=false",
            "first=48&category=wearable&wearableCategory=hat&sortBy=most_expensive",
            "first=3&rarity=epic&sortBy=cheapest",
            "first=48&includeSocialEmotes=true&sortBy=cheapest",
            "first=48&includeSocialEmotes=false&sortBy=most_expensive&isOnSale=true",
        ]
        .map(str::to_owned),
    );
    requests.extend([
        format!("first=3&creator={CREATOR}&sortBy=cheapest"),
        format!("first=3&skip=3&creator={CREATOR}&isOnSale=false"),
        format!("first=3&contractAddress={a}&sortBy=most_expensive"),
        format!("contractAddress={a}&itemId=1&sortBy=cheapest"),
        format!("contractAddress={a}&itemId=12&sortBy=cheapest&isOnSale=true"),
        format!("first=1&skip=1&contractAddress={a}&itemId=12&sortBy=cheapest"),
    ]);
    // Which requests read the winners: the default pages, a key-fixed filter
    // and `ids=` keep the lateral.
    for (query, winners) in [
        ("first=48&sortBy=newest".to_owned(), false),
        ("first=48&sortBy=name".to_owned(), false),
        ("first=3&search=hat&sortBy=newest".to_owned(), false),
        (
            format!("contractAddress={a}&itemId=1&sortBy=cheapest"),
            false,
        ),
        (format!("id={a}-1&sortBy=cheapest"), false),
        ("first=48&sortBy=cheapest".to_owned(), true),
        ("first=48&sortBy=most_expensive".to_owned(), true),
        ("first=48&sortBy=newest&isOnSale=false".to_owned(), true),
        ("first=48&sortBy=name&maxPriceCredits=5".to_owned(), true),
        ("first=48&minPrice=1".to_owned(), true),
        ("first=3&search=hat".to_owned(), true),
    ] {
        let pairs: Vec<(String, String)> = query
            .split('&')
            .map(|kv| {
                let (k, v) = kv.split_once('=').unwrap();
                (k.to_owned(), v.to_owned())
            })
            .collect();
        let f = parse_filters(&pairs).unwrap();
        let catalog = parse_catalog_items_params(&pairs);
        assert_eq!(
            reads_winners(&f, Some("0.5"), Some(&catalog), false),
            winners,
            "{query}"
        );
    }

    let now = chrono::Utc::now().naive_utc();
    let floor = Some(now - chrono::Duration::days(1));
    // Winners: items 1, 2, 3, 4, 9, 11, 13, 14, 12 on each network, and 7
    // until the floor leaves its copy out.
    // Two rates: which of a MANA and a USD-pegged order is cheaper, and the
    // credit ranges, move with it.
    let mainnets = super::items::ServedItems::mainnets();
    let check = async |phase: &str, expected: usize| {
        for rate in ["0.5", "0.123456789"] {
            for legs in [false, true] {
                for (since, winners) in [(None, expected + 1), (floor, expected)] {
                    let run = assert_grid_reads_its_winners(
                        pool,
                        &requests,
                        now,
                        since,
                        legs,
                        (&mainnets, rate),
                        phase,
                    )
                    .await;
                    assert_eq!(
                        run.winners, winners,
                        "{phase}, legs {legs}, floor {since:?}, rate {rate}"
                    );
                    assert!(run.reading > requests.len() / 2, "{phase}");
                }
            }
        }
    };
    check("before the drain", 10).await;
    super::trade_listing::drain_all(pool).await.unwrap();
    check("after the drain", 10).await;
    // A cheaper order of the sold-out item after the drain: the journal names it.
    order("MATIC", &a, "3", CREATOR, 2, "100000000000000000").await;
    check("journaled", 10).await;
    // A testnet node serves only the rows proven on its chains: the Polygon
    // items moved to Amoy, half of them proven, answer as the lateral does;
    // the Ethereum twin of item 12 stays on mainnet, so it isn't served (and
    // can't tie with its Polygon copy on the cheapest sort, which breaks no
    // tie across networks).
    sqlx::query(
        "UPDATE shop.items SET chain_id = 80002, testnet_verified = (item_id % 2 = 0) \
         WHERE network = 'matic' AND contract_address = ANY($1)",
    )
    .bind(vec![a.clone(), b.clone()])
    .execute(pool)
    .await
    .unwrap();
    let proven: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM shop.items WHERE contract_address = ANY($1) AND testnet_verified",
    )
    .bind(vec![a.clone(), b.clone()])
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(proven > 0, "no proven testnet item to serve");
    let testnets = super::items::ServedItems::testnets();
    for legs in [false, true] {
        let run = assert_grid_reads_its_winners(
            pool,
            &requests,
            now,
            None,
            legs,
            (&testnets, "0.5"),
            "testnet",
        )
        .await;
        // The pages aren't empty: the winners' statements answer with rows,
        // the proven items among them, and never an unproven one.
        assert!(run.reading > requests.len() / 2, "testnet, legs {legs}");
        assert!(run.reading_answered > 0, "testnet, legs {legs}");
        let even = |item: &str| item.parse::<u32>().unwrap() % 2 == 0;
        assert!(
            run.shown.iter().any(|(_, item)| even(item)),
            "testnet, legs {legs}: {:?}",
            run.shown
        );
        assert!(
            run.shown.iter().all(|(_, item)| even(item)),
            "testnet, legs {legs}: an unproven item served: {:?}",
            run.shown
        );
    }
    own.drop().await;
}

/// A read that names a contract reads only that contract's open trades; its
/// rows are those of the read over every open trade, restricted to it.
#[tokio::test]
async fn a_read_naming_a_contract_keeps_the_rows_of_the_whole_read() {
    use super::shop::{
        FeedClock, build_shop_listings_sql, build_unified_items_sql, build_unified_listings_sql,
        parse_shop_filters, parse_unified_filters,
    };
    let Some(state) = state_with_db(Settings::for_tests()).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let (c1, c2) = (contract_of(&t, 1), contract_of(&t, 2));
    for (c, item) in [(&c1, "0"), (&c1, "1"), (&c2, "0")] {
        seed_item_row(&pool, c, item, CREATOR).await;
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true WHERE contract_address = ANY($1)")
        .bind(vec![c1.clone(), c2.clone()])
        .execute(&pool)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for (c, kind, sent_type, value, received_type, amount) in [
        (&c1, "public_item_order", 4, "0", 2, "250000000000000000"),
        (&c1, "public_item_order", 4, "1", 1, "5000000000000000000"),
        (&c1, "public_nft_order", 3, "7", 2, "400000000000000000"),
        (&c1, "public_nft_order", 3, "8", 1, "6000000000000000000"),
        (&c2, "public_item_order", 4, "0", 2, "300000000000000000"),
    ] {
        let asset = |asset_type, contract: &str, value: &str| Asset {
            asset_type,
            contract: contract.to_string(),
            value: value.to_string(),
        };
        let sent = asset(sent_type, c, value);
        let received = asset(
            received_type,
            "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0",
            amount,
        );
        ids.push(insert_trade(&pool, kind, CREATOR, sent, received).await.0);
    }

    let rate = crate::types::ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let build = |kind: &str, pairs: &[(String, String)]| match kind {
        "shop" => build_shop_listings_sql(&parse_shop_filters(pairs), FeedClock::unbounded()),
        "items" => {
            build_unified_items_sql(&parse_unified_filters(pairs), rate, FeedClock::unbounded())
        }
        _ => {
            build_unified_listings_sql(&parse_unified_filters(pairs), rate, FeedClock::unbounded())
        }
    };
    let rows = async |b: super::catalog::Builder| -> Vec<Value> {
        let sql = format!("SELECT to_jsonb(q) - 'total' FROM ({}) q", b.sql);
        sqlx::query_scalar_with(sqlx::AssertSqlSafe(sql), b.args)
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    for (kind, params) in [
        ("listings", &[("includeLegacySecondary", "true")][..]),
        ("listings", &[("itemId", "0"), ("listingType", "primary")]),
        ("listings", &[("itemId", "1"), ("source", "legacy")]),
        ("items", &[("includeLegacySecondary", "true")]),
        ("shop", &[]),
    ] {
        let whole: Vec<(String, String)> = params
            .iter()
            .chain(&[("first", "1000")])
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut named = whole.clone();
        named.push((
            "contractAddress".to_string(),
            c1.to_uppercase().replace("0X", "0x"),
        ));
        let (named, whole) = (build(kind, &named), build(kind, &whole));
        assert!(
            named
                .sql
                .contains("sent.contract_address IN (SELECT unnest(")
                && !whole.sql.contains("unnest("),
            "{}",
            named.sql
        );
        let of_c1: Vec<Value> = rows(whole)
            .await
            .into_iter()
            .filter(|r| r["contract_address"] == c1.as_str())
            .collect();
        assert!(!of_c1.is_empty(), "{kind} {params:?}");
        assert_eq!(rows(named).await, of_c1, "{kind} {params:?}");
    }

    for id in ids {
        delete_trade(&pool, &id).await;
    }
    cleanup_mirror(&pool, &[c1, c2]).await;
}

/// The open-trades CTE verifies only the rows some branch of the read takes (a USD-pegged
/// trade for the native branch, a MANA primary for the legacy one, a MANA resale too with
/// `includeLegacySecondary`). The read's rows are those of the same read over every open
/// trade, across sources, listing types and the legacy-resale choice, with listed and
/// refused trades of each kind and payment; a refused trade stays out of both.
#[tokio::test]
async fn a_read_verifies_only_the_trades_its_branches_take() {
    use super::shop::{
        FeedClock, build_importable_listings_sql, build_legacy_listings_sql,
        build_shop_listings_sql, build_unified_items_sql, build_unified_listings_sql,
        parse_legacy_filters, parse_shop_filters, parse_unified_filters,
    };
    // A database of its own: the cursors this test publishes and the rows it reads are no other test's.
    let Some(own) = super::tests::support::OwnDb::create("trades_read_by").await else {
        return;
    };
    let pool = own.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    super::owned_items::test_support::publish(
        &pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    let t = tag();
    let c = contract_of(&t, 1);
    for item in ["0", "1"] {
        seed_item_row(&pool, &c, item, CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved = true WHERE contract_address = $1",
    )
    .bind(&c)
    .execute(&pool)
    .await
    .unwrap();
    let mana = |asset_type| Asset {
        asset_type,
        contract: "0x7ad72b9f944ea9793cf4055d88f81138cc2c63a0".into(),
        value: if asset_type == 2 {
            "400000000000000000"
        } else {
            "6000000000000000000"
        }
        .into(),
    };
    // (kind, signer, item or token, received asset, listed): item 0's tokens are 7 to 10.
    let seeds = [
        ("public_item_order", CREATOR, "0", 2, true),
        ("public_item_order", CREATOR, "1", 1, true),
        ("public_item_order", WALLET_B, "0", 2, false),
        ("public_item_order", WALLET_B, "1", 1, false),
        ("public_nft_order", WALLET_A, "7", 2, true),
        ("public_nft_order", WALLET_A, "8", 1, true),
        ("public_nft_order", WALLET_A, "9", 2, false),
        ("public_nft_order", WALLET_A, "10", 1, false),
    ];
    let mut listed = Vec::new();
    let mut refused = Vec::new();
    for (kind, signer, value, received, ok) in seeds {
        let sent = Asset {
            asset_type: if kind == "public_item_order" { 4 } else { 3 },
            contract: c.clone(),
            value: value.into(),
        };
        let (id, _) = insert_trade(&pool, kind, signer, sent, mana(received)).await;
        if kind == "public_nft_order" {
            // A refused resale's token is held by someone else than its signer.
            sqlx::query(
                "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                     transferred_block, transferred_log, transferred_at) \
                 VALUES ('matic', $1, $2::text::numeric, $3, 1, 1, 1, 0, 1)",
            )
            .bind(&c)
            .bind(value)
            .bind(if ok { WALLET_A } else { WALLET_B })
            .execute(&pool)
            .await
            .unwrap();
        }
        if ok {
            listed.push(id)
        } else {
            refused.push(id)
        }
    }

    let rate = crate::types::ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let pairs = |params: &[(&str, &str)]| -> Vec<(String, String)> {
        params
            .iter()
            .chain(&[("first", "1000")])
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    // One clock for every statement, so the two reads of a pair decide on the same instant.
    let clock = FeedClock::unbounded();
    let build = |kind: &str, params: &[(&str, &str)]| {
        let p = pairs(params);
        match kind {
            "items" => build_unified_items_sql(&parse_unified_filters(&p), rate, clock),
            "listings" => build_unified_listings_sql(&parse_unified_filters(&p), rate, clock),
            "shop" => build_shop_listings_sql(&parse_shop_filters(&p), clock),
            "legacy" => build_legacy_listings_sql(&parse_legacy_filters(&p), clock),
            "importable" => build_importable_listings_sql(params[0].1, clock),
            _ => unreachable!(),
        }
    };
    let rows = async |b: super::catalog::Builder| -> Vec<Value> {
        let sql = format!("SELECT to_jsonb(q) FROM ({}) q", b.sql);
        sqlx::query_scalar_with(sqlx::AssertSqlSafe(sql), b.args)
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    let mut seen = std::collections::BTreeSet::new();
    let reads: Vec<(&str, Vec<(&str, &str)>)> = [
        vec![],
        vec![("source", "native")],
        vec![("source", "legacy")],
        vec![("includeLegacySecondary", "true")],
        vec![("source", "legacy"), ("includeLegacySecondary", "true")],
        vec![("listingType", "primary")],
        vec![("listingType", "secondary")],
        vec![
            ("listingType", "secondary"),
            ("includeLegacySecondary", "true"),
        ],
    ]
    .into_iter()
    .flat_map(|params| [("items", params.clone()), ("listings", params)])
    .chain([
        ("shop", vec![]),
        ("legacy", vec![]),
        ("importable", vec![("seller", WALLET_A)]),
        ("importable", vec![("seller", CREATOR)]),
    ])
    .collect();
    for (kind, params) in &reads {
        let scoped = build(kind, params);
        // The whole read: the same statement without the branches' predicate.
        let mut whole = build(kind, params);
        let (head, rest) = whole.sql.split_once("t.effective_since <= $1").unwrap();
        let (predicate, tail) = rest
            .split_once(" AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations")
            .unwrap();
        assert!(
            predicate.starts_with(" AND (") && predicate.contains("recv.asset_type = "),
            "{kind} {params:?}: {predicate}"
        );
        whole.sql = format!(
            "{head}t.effective_since <= $1 AND NOT EXISTS (SELECT 1 FROM shop.trade_cancellations{tail}"
        );
        // The complete ordered results, the total and an empty page's counted row included.
        let (scoped, whole) = (rows(scoped).await, rows(whole).await);
        assert_eq!(scoped, whole, "{kind} {params:?}");
        for row in &whole {
            if let Some(id) = row["trade_id"].as_str() {
                seen.insert(id.to_string());
            }
        }
    }
    for id in &listed {
        assert!(seen.contains(id), "listed trade {id} reached no read");
    }
    for id in &refused {
        assert!(!seen.contains(id), "refused trade {id} was read");
    }

    own.drop().await;
}

#[tokio::test]
async fn admin_moderation_is_bearer_gated_audited_and_idempotent() {
    let Some(state) = state_with_db(
        Settings {
            data_writes_enabled: true,
            ..Settings::for_tests()
        }
        .with_market(MarketSettings {
            admin_token: Some("s3cr3t".to_string()),
            ..MarketSettings::default()
        }),
    )
    .await
    else {
        return;
    };
    let pool = state.pool.clone();
    let t = tag();
    let (id, hash) = insert_trade(
        &pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract_of(&t, 5),
            value: "42".into(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "1".into(),
        },
    )
    .await;
    let app = || market_router(state.clone());

    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/moderation/order/{hash}/flag"),
        HeaderMap::new(),
        Some(json!({ "severity": "hide" })),
    )
    .await;
    assert_eq!(
        (status, body["ok"].as_bool()),
        (StatusCode::FORBIDDEN, Some(false)),
        "{body}"
    );
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/moderation/order/{hash}/flag"),
        bearer("nope"),
        Some(json!({ "severity": "hide" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/moderation/order/{hash}/flag"),
        bearer("s3cr3t"),
        Some(json!({ "severity": "hide", "reason": "spam" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "ok": true, "target_kind": "order", "target_hash": hash, "severity": "hide" })
    );
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/moderation/order/0x{}/flag", "9".repeat(64)),
        bearer("s3cr3t"),
        Some(json!({ "severity": "hide" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "an unknown target: {body}");
    let (status, body) = call(
        app(),
        "GET",
        "/v1/admin/moderation/flags?kind=order",
        bearer("s3cr3t"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["target_hash"] == hash && f["severity"] == "hide"),
        "{body}"
    );
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/disputes/{hash}/open"),
        bearer("s3cr3t"),
        Some(json!({ "reason": "buyer complaint" })),
    )
    .await;
    assert_eq!(
        (status, body["status"].as_str()),
        (StatusCode::OK, Some("open")),
        "{body}"
    );
    let (status, body) = call(
        app(),
        "POST",
        &format!("/v1/admin/disputes/{hash}/resolve"),
        bearer("s3cr3t"),
        Some(json!({ "status": "resolved", "resolution": "refunded" })),
    )
    .await;
    assert_eq!(
        (status, body["status"].as_str()),
        (StatusCode::OK, Some("resolved")),
        "{body}"
    );
    let (status, body) = call(
        app(),
        "GET",
        "/v1/admin/disputes?status=resolved",
        bearer("s3cr3t"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["trade_hash"] == hash),
        "{body}"
    );
    let (status, first) = call(
        app(),
        "POST",
        &format!("/v1/admin/listings/order/{hash}/force-cancel"),
        bearer("s3cr3t"),
        Some(json!({ "reason": "stolen" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert!(first.get("already_cancelled").is_none());
    let (status, again) = call(
        app(),
        "POST",
        &format!("/v1/admin/listings/order/{hash}/force-cancel"),
        bearer("s3cr3t"),
        None,
    )
    .await;
    assert_eq!(
        (status, again["already_cancelled"].as_bool()),
        (StatusCode::OK, Some(true)),
        "{again}"
    );
    assert_eq!(first["cancellation_hash"], again["cancellation_hash"]);
    let (kind, signer): (String, String) = sqlx::query_as(
        "SELECT kind, signer FROM shop.trade_cancellations WHERE target_hashed_signature = $1",
    )
    .bind(&hash)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (kind.as_str(), signer.as_str()),
        ("operator", "operator:admin-token")
    );
    let (status, body) = call(
        app(),
        "DELETE",
        &format!("/v1/admin/moderation/order/{hash}/flag"),
        bearer("s3cr3t"),
        None,
    )
    .await;
    assert_eq!(
        (status, body["removed"].as_bool()),
        (StatusCode::OK, Some(true)),
        "{body}"
    );
    let (status, body) = call(
        app(),
        "GET",
        &format!("/v1/admin/audit?target={hash}"),
        bearer("s3cr3t"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let actions: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a["action"].as_str())
        .collect();
    assert!(
        actions.len() >= 5 && actions.iter().all(|a| !a.is_empty()),
        "{actions:?}"
    );

    // Writes off: the moderation writes are the switch's 503, the reads still need the bearer.
    let off = state_without_db_settings(Settings::for_tests().with_market(MarketSettings {
        admin_token: Some("s3cr3t".to_string()),
        ..MarketSettings::default()
    }));
    let (status, _) = call(
        market_router(off.clone()),
        "POST",
        &format!("/v1/admin/moderation/order/{hash}/flag"),
        bearer("s3cr3t"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = call(
        market_router(off),
        "GET",
        "/v1/admin/audit",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    sqlx::query("DELETE FROM shop.admin_audit WHERE target_hash = $1")
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM shop.disputes WHERE trade_hash = $1")
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();
    delete_trade(&pool, &id).await;
}

#[tokio::test]
async fn every_reader_route_names_its_missing_source_instead_of_answering_empty() {
    let state = state_without_db_settings(Settings::for_tests());
    let app = || market_router(state.clone());
    for (uri, source) in [
        ("/v1/nfts?first=1", "nft-index"),
        ("/v1/orders?first=1", "collections-subgraph:matic"),
        ("/v1/bids", "collections-subgraph:matic"),
        ("/v1/sales?first=1", "sales-index"),
        (
            "/v1/sales/summary?seller=0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "sales-index",
        ),
        (
            "/v1/owners?contractAddress=0xa&itemId=1",
            "collections-subgraph:matic",
        ),
        ("/v1/accounts", "sales-index"),
        ("/v1/rankings/wearables/week", "sales-index"),
        ("/v1/volume/week", "sales-index"),
        (
            "/v1/users/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/wearables",
            "nft-index",
        ),
        // The catalogue routes (`/v1/collections`, `/v1/contracts`,
        // `/v1/catalog`, `/v1/items`, `/v1/trendings`, `/v3/catalog/shop`,
        // the item prices)
        // read which source owns each network from the database: an index
        // that owns one answers without a subgraph
        // (`tests::without_a_subgraph_descriptive_reads_serve_the_recorded_copy`,
        // `catalogue::tests::without_a_subgraph_a_priced_read_needs_a_source_per_network`).
        ("/v1/nfts?search=hat", "nft-index"),
        ("/v1/nfts?first=1&skip=6000", "nft-index"),
        ("/v1/stats/estate/size", "nft-index"),
        ("/v1/prices?category=estate", "nft-index"),
    ] {
        let (status, body) = get(app(), uri).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body["source"].as_str(), Some(source), "{uri}: {body}");
        assert_eq!(body["error"], "Service Unavailable", "{uri}");
    }
    // The NAMEs: on mainnet the nft index is their source even where this
    // process does not walk it (another may publish into its database), so
    // a database that does not answer is a failed read; off mainnet without
    // the subgraph the source is missing.
    let names = "/v1/users/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/names";
    let (status, body) = get(app(), names).await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("upstream reader unavailable")
        ),
        "{body}"
    );
    let testnet = state_without_db_settings(Settings {
        eth_network: "sepolia".into(),
        ..Settings::for_tests()
    });
    let (status, body) = get(market_router(testnet), names).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("marketplace-subgraph")
        ),
        "{body}"
    );
    let (status, body) = get(app(), "/v1/coupons").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = get(app(), "/v1/rankings/houses/week").await;
    assert_eq!(
        (status, body["ok"].as_bool()),
        (StatusCode::BAD_REQUEST, Some(false))
    );
    let (status, body) = get(app(), "/v1/owners?itemId=1").await;
    assert_eq!(
        (status, body["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("itemId and contractAddress are necessary params.")
        )
    );
}

#[tokio::test]
async fn account_inventory_pages_indexed_participants_and_excludes_sender_only_wallets() {
    const CURATOR_ONLY: &str = "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    const RELAY_ONLY: &str = "0x3434343434343434343434343434343434343434";
    const PAYER: &str = "0x5656565656565656565656565656565656565656";
    const MIXED_PAYER: &str = "0x5757575757575757575757575757575757575757";
    const MIXED_PAYEE: &str = "0x9191919191919191919191919191919191919191";
    const SELLER: &str = "0x7878787878787878787878787878787878787878";
    const OTHER_TOKEN: &str = "0x9090909090909090909090909090909090909090";
    const FORMER_MEMBER: &str = "0xdddddddddddddddddddddddddddddddddddddddd";
    const FUTURE_HOLDER: &str = "0xffffffffffffffffffffffffffffffffffffffff";
    const MINT_RECIPIENT: &str = "0x1234567890123456789012345678901234567890";
    const ISSUE_RECIPIENT: &str = "0xaaaaaaaa00000000000000000000000000000001";
    const NAME_RECIPIENT: &str = "0xbbbbbbbb00000000000000000000000000000002";
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((mut state, own)) = state_over_own(&url, false).await else {
        return;
    };
    let indexes = &mut Arc::get_mut(&mut state).unwrap().settings.market.indexes;
    indexes.sales_enabled = true;
    indexes.collections_enabled = true;
    indexes.committee_enabled = true;
    let pool = &own.pool;
    let app = market_router(state.clone());
    let (venue, deployment_block, _) = super::trade_events::deployments(137)[0];
    let height = deployment_block as i64 + 1;
    let hash = format!("0x{:064x}", 91);
    sqlx::query(
        "INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
          full_history,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
         SELECT ix,n,CASE n WHEN 'matic' THEN 137 ELSE 1 END,1,$1,$2,true,$1,timezone('UTC',now()),$3,$1,0
         FROM unnest(ARRAY['nft','sales','trade_events','collections','committee']) ix
         CROSS JOIN unnest(ARRAY['matic','ethereum']) n WHERE n='matic' OR ix IN ('nft','sales','trade_events')",
    ).bind(height).bind(&hash).bind(super::sale_history::VERSION).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_publication(network,block_number,block_hash,input_version,input_epochs,
            input_revisions,late_collections,published_at)
         SELECT network,$1,$2,$3,array_agg(sale_input_epoch ORDER BY indexer),
                array_agg(sale_history_revision ORDER BY indexer),0,timezone('UTC',now())
         FROM shop.chain_cursor WHERE indexer IN ('nft','sales','trade_events') GROUP BY network",
    ).bind(height).bind(&hash).bind(super::sale_fold::PUBLICATION_VERSION).execute(pool).await.unwrap();

    // The same 700 wallets received a different protocol cut on each network.
    sqlx::query(
        "INSERT INTO shop.sale_account_total(network,currency,address,sales,purchases,spent,gross_sold,
             net_sold,unknown_proceeds,received,royalties,fees_received)
         SELECT n,CASE n WHEN 'ethereum' THEN $1 ELSE $2 END,'0x'||lpad(to_hex(i),40,'0'),
                0,0,0,0,0,0,amount,0,amount FROM generate_series(1,700) i
         CROSS JOIN unnest(ARRAY['matic','ethereum']) n
         CROSS JOIN LATERAL (SELECT i*2+(n='matic')::int AS amount) v",
    ).bind(listings::mana_token(1)).bind(listings::mana_token(137)).execute(pool).await.unwrap();
    let (status, before) = get(app.clone(), "/v1/accounts?first=10&skip=995").await;
    assert_eq!(status, StatusCode::OK, "{before}");
    assert_eq!(before["total"], 1400);
    let (volume_status, warm_volume) = get(app.clone(), "/v1/volume/all").await;
    assert_eq!(volume_status, StatusCode::OK);
    let accounts_slot = state.sales_accounts_slots.try_acquire().unwrap();
    assert_eq!(
        get(app.clone(), "/v1/accounts?skip=111").await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // An accounts miss cannot consume the independent rankings/volume budget.
    assert_eq!(get(app.clone(), "/v1/volume/week").await.0, StatusCode::OK);
    let analytics_slots = state.sales_analytics_slots.try_acquire_many(2).unwrap();
    // Forward cursor progress and freshness updates leave an already
    // published prefix usable while the auxiliary folds catch up.
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block=last_block+1,
        updated_at=timezone('UTC',now()),folded_at=timezone('UTC',now())
        WHERE network='matic' AND indexer IN ('collections','committee')",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        get(app.clone(), "/v1/accounts?first=10&skip=995").await,
        (StatusCode::OK, before.clone())
    );
    assert_eq!(
        get(app.clone(), "/v1/volume/all").await,
        (StatusCode::OK, warm_volume)
    );
    assert_eq!(
        get(app.clone(), "/v1/accounts?address=invalid").await.0,
        StatusCode::BAD_REQUEST
    );
    sqlx::query(
        "UPDATE shop.chain_cursor SET sale_history_revision=sale_history_revision+1
        WHERE network='matic' AND indexer='committee'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, busy) = get(app.clone(), "/v1/accounts?first=10&skip=995").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{busy}");
    assert_eq!(busy["message"], "sales analytics is busy");
    let too_many = (0..51)
        .map(|i| format!("address=0x{i:040x}"))
        .collect::<Vec<_>>()
        .join("&");
    assert_eq!(
        get(app.clone(), &format!("/v1/accounts?{too_many}"))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    drop(analytics_slots);
    drop(accounts_slot);
    let earned: Vec<_> = before["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["earned"].as_str().unwrap())
        .collect();
    assert_eq!(
        earned,
        (995..1005)
            .map(|i| (1401 - i).to_string())
            .collect::<Vec<_>>()
    );

    sqlx::query(
        "INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,
                                    token_id,from_address,to_address)
         VALUES('matic',$1,1,100,'transfer',$2,$2,3,$3,$4),
               ('matic',$1+1,1,101,'transfer',$2,$2,3,$4,$5),
               ('matic',$1,21,100,'issue_v1',$2,$2,4,$6,$7),
               ('matic',$1,22,100,'name_registered',$2,$2,5,NULL,$8),
               ('matic',$1,23,100,'transfer',$2,$2,6,'0x0000000000000000000000000000000000000000',$4)",
    ).bind(height).bind(CREATOR).bind(WALLET_A).bind(WALLET_B).bind(FUTURE_HOLDER)
     .bind(RELAY_ONLY).bind(ISSUE_RECIPIENT).bind(NAME_RECIPIENT).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_event(network,block_number,log_index,block_time,kind,emitter,contract_address,
                                     token_id,item_id,buyer,tx_hash)
         VALUES('matic',$1,8,100,'mint',$2,$2,1,1,$3,$4)",
    ).bind(height).bind(CREATOR).bind(MINT_RECIPIENT).bind(&hash).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,contract_address,account,previous_account)
         VALUES('matic',$1-2,1,98,'proxy_created',$2,$2,NULL),('matic',$1-1,1,99,'creatorship_transferred',$2,$3,$2)",
    ).bind(height).bind(CREATOR).bind(WALLET_B).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.committee_event(network,block_number,log_index,block_time,contract_address,member,is_member)
         VALUES('matic',$1-1,2,99,$2,$3,true),('matic',$1,2,100,$2,$3,false)",
    ).bind(height).bind(super::committee_index::POLYGON.contracts[0]).bind(FORMER_MEMBER).execute(pool).await.unwrap();
    // A trade with an unsupported token proves both parties. The payer
    // has no other evidence and paid for a different NFT recipient.
    let assets = json!({
        "sent":[{"assetType":"3","contractAddress":CREATOR,"value":"5","beneficiary":WALLET_A}],
        "received":[{"assetType":"1","contractAddress":OTHER_TOKEN,"value":"25","beneficiary":SELLER}]
    });
    let mixed = json!({
        "sent":[{"assetType":"3","contractAddress":CREATOR,"value":"6","beneficiary":WALLET_A}],
        "received":[
            {"assetType":"1","contractAddress":listings::mana_token(137).unwrap(),"value":"10","beneficiary":SELLER},
            {"assetType":"1","contractAddress":OTHER_TOKEN,"value":"15","beneficiary":MIXED_PAYEE}
        ]
    });
    for (log, payer, assets) in [(9, PAYER, assets), (11, MIXED_PAYER, mixed)] {
        sqlx::query(
            "INSERT INTO shop.trade_event(network,block_number,log_index,block_time,marketplace_address,
                   kind,caller,signer,assets,tx_hash,hashed_signature)
             VALUES('matic',$1,$2,100,$3,'traded',$4,$5,$6,$7,$7)",
        )
        .bind(height)
        .bind(log)
        .bind(venue)
        .bind(payer)
        .bind(SELLER)
        .bind(assets)
        .bind(&hash)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO shop.nft_contract(network,contract_address,walked_from_block) VALUES('matic',$1,$2)")
        .bind(CREATOR).bind(height).execute(pool).await.unwrap();
    super::sale_fold::write_rows(
        &mut pool.acquire().await.unwrap(),
        super::chain_walk::ChainNet::Matic,
        height - 1,
        height,
    )
    .await
    .unwrap();

    let (price, currency, payer): (Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT a.price::text,a.currency,m.payer FROM shop.sale_asset a
         JOIN shop.sale_payment m USING(network,block_number,log_index,ordinal)
         WHERE a.network='matic' AND a.block_number=$1 AND a.log_index=9",
    )
    .bind(height)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((price, currency, payer.as_str()), (None, None, PAYER));
    let (status, list) = get(
        app.clone(),
        "/v1/accounts?network=MATIC&sortBy=most_collections",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["total"], 711);
    assert_eq!(
        list["data"][0],
        json!({"id":CREATOR,"address":CREATOR,"sales":0,"purchases":0,
        "spent":"0","earned":"0","royalties":"0","collections":1})
    );
    // Compare the wallet probes to the original unfiltered inventory. These
    // wallets all have zero earnings, after the 700 positive-earning accounts.
    let (status, tail) = get(
        app.clone(),
        "/v1/accounts?network=MATIC&sortBy=most_earned&skip=700",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tail}");
    let wanted = [WALLET_A, WALLET_B, ISSUE_RECIPIENT, NAME_RECIPIENT];
    let expected: Vec<_> = tail["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| wanted.contains(&row["address"].as_str().unwrap()))
        .collect();
    assert_eq!(expected.len(), wanted.len());
    let wallets = format!(
        "address={WALLET_A}&address={WALLET_B}&address={ISSUE_RECIPIENT}&address={NAME_RECIPIENT}&address={RELAY_ONLY}&address={FUTURE_HOLDER}&address=0x0000000000000000000000000000000000000000"
    );
    let (status, filtered) = get(
        app.clone(),
        &format!("/v1/accounts?network=MATIC&sortBy=most_earned&{wallets}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered, json!({"total":expected.len(),"data":expected}));

    for wallet in [
        WALLET_A,
        WALLET_B,
        MINT_RECIPIENT,
        FORMER_MEMBER,
        PAYER,
        MIXED_PAYER,
        MIXED_PAYEE,
        SELLER,
    ] {
        let (status, page) = get(
            app.clone(),
            &format!("/v1/accounts?network=MATIC&id={wallet}-matic"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 1);
        assert_eq!(
            page["data"][0],
            json!({"id":wallet,"address":wallet,"sales":0,"purchases":0,
            "spent":"0","earned":"0","royalties":"0","collections":0})
        );
    }

    // SetApproved records the flag. Only the legacy graph inventories accounts
    // created from the outer transaction sender of an approval or relayed call.
    sqlx::query(
        "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,contract_address,flag)
         VALUES('matic',$1,10,100,'set_approved',$2,true)",
    ).bind(height).bind(CREATOR).execute(pool).await.unwrap();
    graph.set(
        "accounts",
        [(CURATOR_ONLY, 1), (RELAY_ONLY, 0)].map(|(address, curations)| json!({
            "id":address,"address":address,"totalCurations":curations,"sales":0,"purchases":0,
            "spent":"0","earned":"0","royalties":"0","collections":0
        })).to_vec(),
    );
    let (_, after) = get(
        app.clone(),
        "/v1/accounts?network=MATIC&sortBy=most_collections",
    )
    .await;
    assert_eq!(after, list);
    sqlx::query("UPDATE shop.sale_publication SET generation=gen_random_uuid()")
        .execute(pool)
        .await
        .unwrap();
    let (status, ranked) = get(app.clone(), "/v1/accounts?first=10&skip=995").await;
    assert_eq!(status, StatusCode::OK, "{ranked}");
    assert_eq!(ranked["data"], before["data"]);
    for wallet in [CURATOR_ONLY, RELAY_ONLY] {
        for selector in ["id", "address"] {
            let (status, page) =
                get(app.clone(), &format!("/v1/accounts?{selector}={wallet}")).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            assert_eq!(page, json!({"data":[],"total":0}));
        }
    }
    let (status, future) = get(
        app.clone(),
        &format!("/v1/accounts?address={FUTURE_HOLDER}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{future}");
    assert_eq!(future, json!({"data":[],"total":0}));
    let (status, empty) = get(app.clone(), "/v1/accounts?first=2&skip=1411").await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty, json!({"data":[],"total":1411}));
    assert!(graph.requests.lock().unwrap().is_empty());

    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at=NULL WHERE network='matic' AND indexer='committee'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, missing) = get(app.clone(), "/v1/accounts").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{missing}");
    assert_eq!(missing["source"], "committee-index");
    let (status, healthy) = get(app, "/v1/accounts?network=ETHEREUM&first=1").await;
    assert_eq!(status, StatusCode::OK, "{healthy}");
    assert_eq!(healthy["total"], 700);
    assert_eq!(healthy["data"][0]["earned"], "1400");
    own.drop().await;
}

/// One inventory request opens one snapshot: the gate's. The copies are read
/// on it, a memoized answer costs no query after the gate, and the gate
/// still fails the request after the memo was filled.
#[tokio::test]
async fn an_inventory_read_reuses_its_gate_snapshot_and_gates_every_request() {
    use super::owned_items::{owned_copies, require_inventory, test_support};
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 9);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{WALLET_B}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
         INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', '{c}', 1, '{WALLET_A}', 0, 1, 1, 1, 1, 0, 1)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        true,
        Duration::ZERO,
    )
    .await;
    // Every other connection of the pool is held: a read that opened a
    // second snapshot would wait for one.
    let mut held = Vec::new();
    for _ in 1..pool.options().get_max_connections() {
        held.push(pool.acquire().await.unwrap());
    }
    for pass in ["read", "memoized"] {
        let Ok(gate) = require_inventory(&state, "wearable", super::internal_server_error).await
        else {
            panic!("{pass}: the published index passes the gate")
        };
        let copies = tokio::time::timeout(
            Duration::from_secs(10),
            owned_copies(&state, gate, WALLET_A, "wearable"),
        )
        .await
        .unwrap_or_else(|_| panic!("{pass}: the read waited for a second connection"))
        .unwrap();
        assert_eq!(copies.len(), 1, "{pass}");
    }
    drop(held);
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'nft'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let Err(resp) = require_inventory(&state, "wearable", super::internal_server_error).await
    else {
        panic!("the memo does not answer for an unpublished index")
    };
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    own.drop().await;
}

/// An inventory memo is filed under the catalogue copy its items were named
/// from, read in the gate's snapshot. On a network the collections index
/// owns, a row rewritten without a republication is still served from the
/// warm memo, and a republication of the catalogue alone (an item renamed at
/// the same nft publication) misses it, in the owner's copies and in the
/// by-owner answer (`/lambdas/users/{a}/wearables`), whose key is the same.
#[tokio::test]
async fn a_warm_inventory_follows_a_catalogue_only_republication() {
    use super::catalogue::owning;
    use super::owned_items::{owned_copies, require_inventory, test_support};
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 9);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{WALLET_B}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
         INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', '{c}', 1, '{WALLET_A}', 0, 1, 1, 1, 1, 0, 1)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        true,
        Duration::ZERO,
    )
    .await;
    owning::own(&pool, "matic", 137, 100, 60).await;
    let names = |state: SharedState| async move {
        let Ok(gate) = require_inventory(&state, "wearable", super::internal_server_error).await
        else {
            panic!("the published index passes the gate")
        };
        let publications = gate.publications();
        let copies = owned_copies(&state, gate, WALLET_A, "wearable")
            .await
            .unwrap();
        (
            copies.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
            publications,
        )
    };
    let by_owner = |state: SharedState| async move {
        let (status, body) = get(
            super::router(state),
            &format!("/lambdas/users/{WALLET_A}/wearables"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["elements"][0]["name"].as_str().map(str::to_string)
    };
    let (before, first) = names(state.clone()).await;
    assert_eq!(before, ["Hat"]);
    assert_eq!(by_owner(state.clone()).await.as_deref(), Some("Hat"));

    // Rewritten without a republication: the warm memos answer.
    sqlx::query("UPDATE shop.items SET name = 'Cap' WHERE contract_address = $1")
        .bind(&c)
        .execute(&pool)
        .await
        .unwrap();
    let (warm, again) = names(state.clone()).await;
    assert_eq!(
        (warm, again),
        (vec!["Hat".to_string()], first),
        "a memo hit"
    );
    assert_eq!(by_owner(state.clone()).await.as_deref(), Some("Hat"));

    // The catalogue alone republishes: both miss.
    owning::own(&pool, "matic", 137, 100, 60).await;
    let (after, second) = names(state.clone()).await;
    assert_eq!(
        (second.ethereum, second.matic),
        (first.ethereum, first.matic)
    );
    assert_ne!(second, first, "the catalogue copy is in the key");
    assert_eq!(after, ["Cap"]);
    assert_eq!(by_owner(state.clone()).await.as_deref(), Some("Cap"));
    own.drop().await;
}

/// Both order legs require their published sources on a walking node.
/// The graph-backed legacy reader still requires published proof for v3.
#[tokio::test]
async fn an_open_listing_stays_only_while_its_signer_holds_that_token() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let t = tag();
    let c = contract_of(&t, 7);
    let unindexed = contract_of(&t, 8);
    let token = |issued: u64| {
        (alloy_primitives::U256::from(3u64) << 216u32 | alloy_primitives::U256::from(issued))
            .to_string()
    };
    let list = |contract: String, token: String| {
        let pool = pool.clone();
        async move {
            insert_trade(
                &pool,
                "public_nft_order",
                WALLET_A,
                Asset {
                    asset_type: 3,
                    contract,
                    value: token,
                },
                Asset {
                    asset_type: 1,
                    contract: "0x2222222222222222222222222222222222222222".into(),
                    value: "1000".into(),
                },
            )
            .await
            .0
        }
    };
    let held = list(c.clone(), token(1)).await;
    let sold = list(c.clone(), token(2)).await;
    let burned = list(c.clone(), token(4)).await;
    let elsewhere = list(unindexed.clone(), "5".into()).await;
    let land = insert_trade_on(
        &pool,
        "ETHEREUM",
        1,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: crate::land_authz::LAND_REGISTRY_MAINNET.into(),
            value: "77".into(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "1000".into(),
        },
    )
    .await
    .0;
    for (issued, owner) in [
        (1, Some(WALLET_A)),
        (2, Some(WALLET_B)),
        (3, Some(WALLET_A)),
        (4, None),
    ] {
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', $1, $2::numeric, $3, 3, $4, 1, 1, 1, 0, 1)",
        )
        .bind(&c)
        .bind(token(issued))
        .bind(owner)
        .bind(issued as i64)
        .execute(&pool)
        .await
        .unwrap();
    }
    let open = super::orders::OrderFilters {
        status: Some("open".into()),
        owner: Some(WALLET_A.into()),
        ..Default::default()
    };
    let ids_of = |rows: Vec<super::orders::Order>| {
        let mut ids: Vec<String> = rows.into_iter().map(|o| o.id).collect();
        ids.sort();
        ids
    };
    let unavailable = |r: Result<_, axum::response::Response>| r.err().map(|r| r.status());
    assert_eq!(
        unavailable(super::orders::list_orders(&state, &open).await),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "an unpublished book answers the envelope"
    );

    crate::test_db::publish_land_owner(
        &pool,
        crate::land_authz::LAND_REGISTRY_MAINNET,
        "77",
        WALLET_A,
    )
    .await;
    let not_walking = std::sync::Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    not_walking
        .test_allow_loopback
        .store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&not_walking));
    let (rows, _) = super::orders::list_orders(&not_walking, &open)
        .await
        .unwrap();
    assert_eq!(ids_of(rows), vec![land.clone()]);
    super::trade_listing::test_support::assert_matches_live(&pool).await;

    super::owned_items::test_support::publish(
        &pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    assert_eq!(
        unavailable(super::orders::list_orders(&state, &open).await),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "a book read of both networks waits for Ethereum"
    );
    let matic = super::orders::OrderFilters {
        network: Some(super::wire::Network::Matic),
        ..open.clone()
    };
    let (rows, _) = super::orders::list_orders(&state, &matic).await.unwrap();
    assert_eq!(ids_of(rows), vec![held.clone()]);
    super::owned_items::test_support::publish(
        &pool,
        &[super::chain_walk::ChainNet::Ethereum],
        false,
        Duration::ZERO,
    )
    .await;
    let mut want = vec![held.clone(), land.clone()];
    want.sort();
    for reader in [&state, &not_walking] {
        let (rows, _) = super::orders::list_orders(reader, &open).await.unwrap();
        assert_eq!(
            ids_of(rows),
            want,
            "exclude {sold}, {burned}, and {elsewhere}"
        );
    }
    super::trade_listing::test_support::assert_matches_live(&pool).await;
    sqlx::query(
        "UPDATE shop.chain_cursor SET chain_id=80002 WHERE indexer='nft' AND network='matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        unavailable(super::orders::list_orders(&state, &open).await),
        Some(StatusCode::SERVICE_UNAVAILABLE),
        "another chain's publication cannot serve the local book"
    );
    let (rows, _) = super::orders::list_orders(&not_walking, &open)
        .await
        .unwrap();
    assert_eq!(
        ids_of(rows),
        vec![land],
        "other-chain ownership cannot back the v3 listing"
    );
    super::trade_listing::test_support::assert_matches_live(&pool).await;
    own.drop().await;
}

/// Both the creator and minter evidence must come from the order's chain.
#[tokio::test]
async fn an_item_listing_requires_creator_and_minter_rows_on_its_chain() {
    let up = FakeGraph::new();
    let Some((pool, state, contract)) = owned_polygon_market(&up).await else {
        return;
    };
    // A second item under the same contract must never inherit the first listing.
    seed_item_row(&pool, &contract, "1234", CREATOR).await;
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true WHERE network = 'matic' AND contract_address = $1 AND item_id = 1234")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
    let (id, _) = insert_trade(
        &pool,
        "public_item_order",
        CREATOR,
        Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: "0".into(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(137).unwrap().into(),
            value: "1000000000000000000".into(),
        },
    )
    .await;
    // Reference the original join and signer expression on this fixture:
    // two items share the seller and contract, but only one has a sent asset.
    let reference: (String, String) = sqlx::query_as(
        "SELECT t.id::text, i.item_id::text FROM shop.trades t
         JOIN shop.trade_assets a ON a.trade_id = t.id AND a.direction = 'sent'
         JOIN shop.trade_assets_item sent ON sent.asset_id = a.id
         JOIN shop.items i ON i.network = lower(t.network) AND i.contract_address = lower(a.contract_address)
              AND i.item_id = sent.item_id::numeric
         WHERE lower(t.signer) = $1 AND t.id = $2::uuid",
    )
    .bind(CREATOR)
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let listed = async |expected: bool| {
        super::trade_listing::test_support::assert_matches_live(&pool).await;
        let seller = format!("0x{}", CREATOR[2..].to_uppercase());
        let uri = format!("/v3/catalog/importable?seller={seller}");
        let (status, body) = get(market_router(state.clone()), &uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["data"].as_array().unwrap().len(),
            usize::from(expected)
        );
        let actual = body["data"].as_array().unwrap().first().map(|row| {
            (
                row["oldTradeId"].as_str().unwrap(),
                row["itemId"].as_str().unwrap(),
            )
        });
        assert_eq!(
            actual,
            expected.then_some((reference.0.as_str(), reference.1.as_str()))
        );
    };
    listed(true).await;
    for (set, restore) in [
        (
            "UPDATE shop.items SET chain_id = 80002, testnet_verified = true WHERE contract_address = $1",
            "UPDATE shop.items SET chain_id = 137, testnet_verified = false WHERE contract_address = $1",
        ),
        (
            "UPDATE shop.collections SET chain_id = 80002, testnet_verified = true WHERE contract_address = $1",
            "UPDATE shop.collections SET chain_id = 137, testnet_verified = false WHERE contract_address = $1",
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(set))
            .bind(&contract)
            .execute(&pool)
            .await
            .unwrap();
        listed(false).await;
        sqlx::query(sqlx::AssertSqlSafe(restore))
            .bind(&contract)
            .execute(&pool)
            .await
            .unwrap();
        listed(true).await;
    }
    pool.close().await;
}

/// Repeat the exact same reads while their trade and ownership publications
/// change independently of the catalogue. Every leg uses the new proof.
#[tokio::test]
async fn listing_routes_stop_serving_a_trade_as_soon_as_its_proof_is_withdrawn() {
    let up = FakeGraph::new();
    let Some((pool, fixture, contract)) = owned_polygon_market(&up).await else {
        return;
    };
    let mut settings = fixture.settings.clone();
    settings.market.catalog_cache_ttl = Duration::from_secs(60);
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    let token = "1"; // item 0, issued 1
    let (id, hashed_signature) = insert_trade(
        &pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: token.into(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "3000000000000000000".into(),
        },
    )
    .await;
    super::owned_items::test_support::publish(
        &pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', $1, 1, $2, 0, 1, 10, 1, 10, 0, 1)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();

    super::owned_items::test_support::publish(
        &pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    let catalog_state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        super::owned_items::test_support::walking(state.settings.clone()),
    ));
    let routes = [
        format!(
            "/v3/catalog/unified?contractAddress={contract}&includeLegacySecondary=true&listingType=secondary"
        ),
        "/v3/catalog/unified?includeLegacySecondary=true&listingType=secondary".into(),
        format!("/v3/catalog/importable?seller={WALLET_A}"),
        format!("/v1/orders?contractAddress={contract}"),
        format!("/v1/orders/open-by-items?item={contract}-0"),
    ];
    let assert_listed = async |expected: bool| {
        super::trade_listing::test_support::assert_matches_live(&pool).await;
        for route in &routes {
            let (status, body) = get(market_router(state.clone()), route).await;
            assert_eq!(status, StatusCode::OK, "{route}: {body}");
            let data = body["data"].as_array().expect("listing data");
            assert_eq!(data.len(), usize::from(expected), "{route}: {body}");
            if let Some(row) = data.first() {
                let listing_id = row.get("oldTradeId").unwrap_or(&row["tradeId"]);
                assert_eq!(listing_id, &id, "{route}: {body}");
            }
            if let Some(total) = body.get("total") {
                assert_eq!(
                    total.as_u64().or_else(|| total.as_str()?.parse().ok()),
                    Some(u64::from(expected)),
                    "{route}: {body}"
                );
            }
        }
        let (status, catalogue) = get(
            market_router(catalog_state.clone()),
            &format!("/v2/catalog?contractAddress={contract}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{catalogue}");
        assert_eq!(
            catalogue["data"][0]["listings"],
            usize::from(expected),
            "{catalogue}"
        );
        let (status, nft) = get(
            market_router(state.clone()),
            &format!(
                "/v1/nfts?category=wearable&network=MATIC&contractAddress={contract}&tokenId=1"
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{nft}");
        assert_eq!(nft["data"].as_array().map(Vec::len), Some(1), "{nft}");
        assert_eq!(
            nft["data"][0]["order"]["tradeId"].as_str(),
            expected.then_some(id.as_str()),
            "{nft}"
        );
        let (status, prices) = get(
            market_router(state.clone()),
            &format!("/v1/prices?assetType=nft&category=wearable&network=MATIC&contractAddress={contract}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{prices}");
        assert_eq!(
            prices["data"]["3000000000000000000"].as_u64(),
            expected.then_some(1),
            "{prices}"
        );
    };
    assert_listed(true).await;

    let venue = async |address: &str| {
        sqlx::query("UPDATE shop.trades SET contract = $1 WHERE id = $2::uuid")
            .bind(address)
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
    };
    venue("0x9999999999999999999999999999999999999999").await;
    assert_listed(false).await;
    venue(super::trade_events::marketplaces(super::chain_walk::ChainNet::Matic)[0].0).await;
    sqlx::query("UPDATE shop.trade_chain_state SET digest = NULL WHERE trade_id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_listed(true).await;
    venue(listings::offchain_marketplace_v3(137).unwrap().address).await;
    crate::test_db::open_trade_verdict(&pool, &id).await;
    sqlx::query("UPDATE shop.chain_cursor SET last_block = last_block + 10 WHERE network = 'matic' AND indexer IN ('nft', 'trade_events')")
        .execute(&pool).await.unwrap();
    assert_listed(true).await;

    sqlx::query("INSERT INTO shop.nft_contract(network, contract_address, walked_from_block, backfill_from_block) VALUES ('matic', $1, 50, 1)")
        .bind(&contract).execute(&pool).await.unwrap();
    assert_listed(false).await;
    sqlx::query("UPDATE shop.nft_contract SET backfilled_to_block = 49, refold_owed = true WHERE network='matic' AND contract_address=$1")
        .bind(&contract).execute(&pool).await.unwrap();
    assert_listed(false).await;
    sqlx::query("UPDATE shop.nft_contract SET refold_owed = false WHERE network='matic' AND contract_address=$1")
        .bind(&contract).execute(&pool).await.unwrap();
    assert_listed(true).await;

    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address) \
         VALUES ('matic', 101, 0, 2, 'transfer', $1, $1, 1, $2, $3)",
    )
    .bind(&contract).bind(WALLET_A).bind(WALLET_B)
    .execute(&pool).await.unwrap();
    assert_listed(false).await;
    sqlx::query("DELETE FROM shop.nft_event WHERE network = 'matic' AND contract_address = $1")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
    assert_listed(true).await;

    sqlx::query(
        "INSERT INTO shop.trade_event (network, block_number, log_index, block_time, kind, marketplace_address, caller, hashed_signature, tx_hash) \
         VALUES ('matic', 11, 0, 2, 'signature_cancelled', $1, $2, $3, 'tx')",
    )
    .bind(listings::offchain_marketplace_v3(137).unwrap().address)
    .bind(WALLET_A)
    .bind("another-trade")
    .execute(&pool).await.unwrap();
    assert_listed(true).await;

    sqlx::query("UPDATE shop.trade_event SET hashed_signature = $1 WHERE network = 'matic' AND block_number = 11")
        .bind(hashed_signature).execute(&pool).await.unwrap();
    assert_listed(false).await;

    // Signer index changes only affect that signer. Contract index changes
    // affect every order at the same venue.
    sqlx::query("UPDATE shop.trade_event SET kind = 'signer_index_increased', hashed_signature = NULL, new_index = 1, caller = $1 WHERE network = 'matic' AND block_number = 11")
        .bind(WALLET_B).execute(&pool).await.unwrap();
    assert_listed(true).await;
    sqlx::query(
        "UPDATE shop.trade_event SET caller = $1 WHERE network = 'matic' AND block_number = 11",
    )
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();
    assert_listed(false).await;
    sqlx::query("UPDATE shop.trade_event SET kind = 'contract_index_increased', caller = $1 WHERE network = 'matic' AND block_number = 11")
        .bind(WALLET_B).execute(&pool).await.unwrap();
    assert_listed(false).await;

    for closed in ["cancelled", "sold"] {
        sqlx::query("UPDATE shop.trade_chain_state SET status = $1, folded_block = 11 WHERE trade_id = $2::uuid")
            .bind(closed).bind(&id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE shop.chain_cursor SET folded_block = 11 WHERE network = 'matic' AND indexer = 'trade_events'")
            .execute(&pool).await.unwrap();
        assert_listed(false).await;
    }
    sqlx::query("UPDATE shop.trade_chain_state SET status = 'open', digest = NULL WHERE trade_id = $1::uuid")
        .bind(&id).execute(&pool).await.unwrap();
    assert_listed(false).await; // the fold saw the trade before its digest
    sqlx::query("DELETE FROM shop.trade_chain_state WHERE trade_id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_listed(false).await;
    pool.close().await;
}

/// Both orders routes keep a transferred token out during a rewind and
/// retest the surviving LAND order against its independent publication.
#[tokio::test]
async fn a_sold_listing_stays_out_through_a_rewind_and_its_refill() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = state.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let c = contract_of(&tag(), 9);
    let token = (alloy_primitives::U256::from(3u64) << 216u32 | alloy_primitives::U256::from(1u64))
        .to_string();
    let price = || Asset {
        asset_type: 1,
        contract: "0x2222222222222222222222222222222222222222".into(),
        value: "1000".into(),
    };
    let sold = insert_trade(
        &pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: c.clone(),
            value: token.clone(),
        },
        price(),
    )
    .await
    .0;
    let land = insert_trade_on(
        &pool,
        "ETHEREUM",
        1,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: crate::land_authz::LAND_REGISTRY_MAINNET.into(),
            value: "77".into(),
        },
        price(),
    )
    .await
    .0;
    crate::test_db::publish_land_owner(
        &pool,
        crate::land_authz::LAND_REGISTRY_MAINNET,
        "77",
        WALLET_A,
    )
    .await;
    // The fold: the token belongs to WALLET_B now.
    let fold = || {
        let (pool, c, token) = (pool.clone(), c.clone(), token.clone());
        async move {
            sqlx::query(
                "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
                 VALUES ('matic', $1, $2::numeric, $3, 3, 1, 1, 1, 2, 0, 2)",
            )
            .bind(&c)
            .bind(&token)
            .bind(WALLET_B)
            .execute(&pool)
            .await
            .unwrap();
            super::owned_items::test_support::publish(
                &pool,
                &super::chain_walk::ChainNet::ALL,
                false,
                Duration::ZERO,
            )
            .await;
        }
    };
    let open = super::orders::OrderFilters {
        status: Some("open".into()),
        owner: Some(WALLET_A.into()),
        ..Default::default()
    };
    let items = vec![
        (c.clone(), "3".to_string()),
        (
            crate::land_authz::LAND_REGISTRY_MAINNET.to_string(),
            "0".to_string(),
        ),
    ];
    let withdrawn = || async {
        (
            super::orders::list_orders(&state, &open)
                .await
                .err()
                .map(|r| r.status()),
            super::orders::open_orders_by_items(&state, &items, 10)
                .await
                .err()
                .map(|r| r.status()),
        )
    };
    let routes = || async {
        super::trade_listing::test_support::assert_matches_live(&pool).await;
        let (orders, _) = super::orders::list_orders(&state, &open)
            .await
            .unwrap_or_else(|_| panic!("/v1/orders answers"));
        let by_items = super::orders::open_orders_by_items(&state, &items, 10)
            .await
            .unwrap_or_else(|_| panic!("/v1/orders/open-by-items answers"));
        let ids = |orders: Vec<super::orders::Order>| -> Vec<String> {
            let mut ids: Vec<String> = orders.into_iter().map(|o| o.id).collect();
            ids.sort();
            ids
        };
        (ids(orders), ids(by_items))
    };
    fold().await;
    let want = (vec![land.clone()], vec![land.clone()]);
    assert_eq!(routes().await, want, "published: {sold} drops out");
    // A rewind deletes the token's row and withdraws the publication.
    sqlx::query("DELETE FROM shop.nft WHERE network = 'matic' AND contract_address = $1")
        .bind(&c)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'nft'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        withdrawn().await,
        (
            Some(StatusCode::SERVICE_UNAVAILABLE),
            Some(StatusCode::SERVICE_UNAVAILABLE)
        ),
        "rewound: the routes answer the envelope, never {sold} unguarded"
    );
    fold().await;
    assert_eq!(routes().await, want, "refilled: {sold} still drops out");
    own.drop().await;
}

/// The legacy order book of a walking node is `shop.legacy_order` on one
/// snapshot: only the orders of the contracts it serves (a collection, the
/// LAND and Estate registries, names), and an open order `open` only while
/// its owner source proves the seller holds the token (`shop.nft`, or
/// `land_authz.token_right` for LAND and estates): another owner, a burned
/// or dissolved token and a token with no row there all read
/// `transferred`, in the page, the status filters and the totals alike;
/// the unavailable envelope naming the
/// nft index while it is not published on a network the read names, and
/// the land-authz index's while it is not ready for a read that could
/// answer an open LAND order.
#[tokio::test]
async fn the_legacy_order_book_is_the_index_with_the_subgraph_statuses() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let pool = state.pool.clone();
    let t = tag();
    let (c, stray) = (contract_of(&t, 1), contract_of(&t, 2));
    let land = crate::land_authz::LAND_REGISTRY_MAINNET.to_lowercase();
    let estate = crate::land_authz::ESTATE_REGISTRY_MAINNET.to_lowercase();
    let (m_eth, m_matic) = (
        super::nft_index::deployments::Deployments::mainnet(super::chain_walk::ChainNet::Ethereum)
            .markets[0]
            .0,
        super::nft_index::deployments::Deployments::mainnet(super::chain_walk::ChainNet::Matic)
            .markets[1]
            .0,
    );
    let token = |item: u64, issued: u64| {
        (alloy_primitives::U256::from(item) << 216u32 | alloy_primitives::U256::from(issued))
            .to_string()
    };
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', $1, 137, 'Pirates', $2, $2, 'urn:decentraland:matic:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now())",
    )
    .bind(&c)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    let far = (chrono::Utc::now().timestamp() + 86_400) * 1000;
    let order = |network: &'static str,
                 market: &'static str,
                 id: &'static str,
                 contract: String,
                 token: String,
                 seller: &'static str,
                 price: i64,
                 created: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status, \
                     created_block, created_log, created_at, updated_block, updated_log, updated_at) \
                 VALUES ($1, $2, $3, $4, $5::numeric, $6, $7, $8, 'open', $9, 0, $9, $9, 0, $9)",
            )
            .bind(network)
            .bind(market)
            .bind(id)
            .bind(contract)
            .bind(token)
            .bind(seller)
            .bind(price)
            .bind(far)
            .bind(created)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    // held: the seller still holds it; moved: the index holds it elsewhere;
    // burned: the index holds it with no owner; unheld: the index has no row
    // for it; parcel / parcel_moved / parcel_unindexed / estate_dissolved:
    // LAND and an estate, checked on the land index (the seller's, another
    // owner's, no row, no owner); stray: a contract the node does not serve.
    order(
        "matic",
        m_matic,
        "held",
        c.clone(),
        token(3, 1),
        WALLET_A,
        30,
        1_000,
    )
    .await;
    order(
        "matic",
        m_matic,
        "moved",
        c.clone(),
        token(3, 2),
        WALLET_A,
        20,
        1_001,
    )
    .await;
    order(
        "ethereum",
        m_eth,
        "parcel",
        land.clone(),
        "77".into(),
        WALLET_A,
        10,
        1_002,
    )
    .await;
    order(
        "ethereum",
        m_eth,
        "parcel_moved",
        land.clone(),
        "78".into(),
        WALLET_A,
        40,
        1_003,
    )
    .await;
    order(
        "matic",
        m_matic,
        "stray",
        stray.clone(),
        "5".into(),
        WALLET_A,
        5,
        1_004,
    )
    .await;
    order(
        "matic",
        m_matic,
        "burned",
        c.clone(),
        token(3, 4),
        WALLET_A,
        50,
        1_005,
    )
    .await;
    order(
        "matic",
        m_matic,
        "unheld",
        c.clone(),
        token(3, 5),
        WALLET_A,
        60,
        1_006,
    )
    .await;
    order(
        "ethereum",
        m_eth,
        "parcel_unindexed",
        land.clone(),
        "79".into(),
        WALLET_A,
        70,
        1_007,
    )
    .await;
    order(
        "ethereum",
        m_eth,
        "estate_dissolved",
        estate.clone(),
        "500".into(),
        WALLET_A,
        80,
        1_008,
    )
    .await;
    for (issued, owner) in [(1, Some(WALLET_A)), (2, Some(WALLET_B)), (4, None)] {
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', $1, $2::numeric, $3, 3, $4, 1, 1, 1, 0, 1)",
        )
        .bind(&c)
        .bind(token(3, issued))
        .bind(owner)
        .bind(issued as i64)
        .execute(&pool)
        .await
        .unwrap();
    }
    let app = || market_router(state.clone());
    let ids = |body: &Value| -> Vec<(String, String)> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                (
                    o["id"].as_str().unwrap().to_string(),
                    o["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    // Not published: the envelope, never a partial page.
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    let recorder = dcl_metrics::Registry::new(&[super::orders::FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder();
    let handle = recorder.handle();
    let recording = dcl_metrics::set_default_local_recorder(&recorder);
    // A book that trails the published fold (an earlier binary folded the
    // nft index past it) is not served beside that ownership.
    sqlx::query("UPDATE shop.legacy_order_cursor SET folded_through = 50 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    assert_eq!(
        body["message"],
        "the matic legacy order book has not caught up with the published nft fold",
        "{body}"
    );
    sqlx::query("UPDATE shop.legacy_order_cursor SET folded_through = 100 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    // Nor one with a refold queued on its network: an earlier binary
    // repaired a sale the book has folded and republished the same height
    // without folding it. Another network's queue does not withhold it.
    let queue = |network: &'static str| {
        let (pool, c) = (pool.clone(), c.clone());
        async move {
            sqlx::query(
                "INSERT INTO shop.legacy_order_refold (network, contract_address, token_id) VALUES ($1, $2, 1)",
            )
            .bind(network)
            .bind(c)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    queue("ethereum").await;
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(status, StatusCode::OK, "another network's queue: {body}");
    queue("matic").await;
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    assert_eq!(
        body["message"], "the matic legacy order book has a queued refold",
        "{body}"
    );
    drop(recording);
    let rendered = handle.render();
    for reason in ["fold_behind", "refold_queued"] {
        assert!(
            rendered.contains(&format!("catalyst_shop_order_book_readiness_refusals_total{{network=\"matic\",reason=\"{reason}\",route=\"orders\"}} 1")),
            "{rendered}"
        );
    }
    let fold = |net| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            super::legacy_orders::fold(&mut tx, net, 100).await.unwrap();
            tx.commit().await.unwrap();
        }
    };
    use super::chain_walk::ChainNet;
    fold(ChainNet::Matic).await;
    let queued: Vec<String> = sqlx::query_scalar("SELECT network FROM shop.legacy_order_refold")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(queued, ["ethereum"]);
    republish_nft(&pool).await;
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    fold(ChainNet::Ethereum).await;
    republish_nft(&pool).await;
    // Nor one folded on a branch the walk no longer has: an earlier binary
    // republished block 100 with another hash.
    let republish = |hash: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE shop.chain_checkpoint SET block_hash = $1 WHERE indexer = 'nft' AND network = 'matic' AND block_number = 100",
            )
            .bind(hash)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    republish("0x1111111111111111111111111111111111111111111111111111111111111111").await;
    let (status, body) = get(app(), "/v1/orders?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    republish("0x0000000000000000000000000000000000000000000000000000000000000000").await;
    // Polygon alone needs no LAND index.
    let (status, body) = get(app(), "/v1/orders?network=MATIC&sortBy=cheapest").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![
            ("moved".to_string(), "transferred".to_string()),
            ("held".to_string(), "open".to_string()),
            ("burned".to_string(), "transferred".to_string()),
            ("unheld".to_string(), "transferred".to_string()),
        ],
        "the stray contract is not served; a burned or unindexed token is not proof of ownership: {body}"
    );
    assert_eq!(body["total"], "4", "{body}");
    assert_eq!(
        (
            body["data"][1]["issuedId"].as_str(),
            body["data"][1]["owner"].as_str(),
            body["data"][1]["tradeId"].as_str(),
            body["data"][1]["chainId"].as_i64()
        ),
        (Some("1"), Some(WALLET_A), Some(""), Some(137))
    );
    // An open LAND order could be answered: the LAND index must be ready.
    let (status, body) = get(app(), "/v1/orders?status=open").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "{body}"
    );
    let (status, body) = get(app(), "/v1/orders?status=sold").await;
    assert_eq!(
        (status, body["total"].as_str()),
        (StatusCode::OK, Some("0")),
        "a sold order needs no LAND owner: {body}"
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) \
         VALUES ('ethereum-mainnet', '{land}', '{estate}', 1, 1, timezone('UTC', now()), true); \
         INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) VALUES \
            ('{land}', 77, 0, 77, '{WALLET_A}', 1, 0), ('{land}', 78, 0, 78, '{WALLET_B}', 1, 1), \
            ('{estate}', 500, NULL, NULL, NULL, 1, 2)",
    )))
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), "/v1/orders?sortBy=oldest").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![
            ("held".to_string(), "open".to_string()),
            ("moved".to_string(), "transferred".to_string()),
            ("parcel".to_string(), "open".to_string()),
            ("parcel_moved".to_string(), "transferred".to_string()),
            ("burned".to_string(), "transferred".to_string()),
            ("unheld".to_string(), "transferred".to_string()),
            ("parcel_unindexed".to_string(), "transferred".to_string()),
            ("estate_dissolved".to_string(), "transferred".to_string()),
        ],
        "{body}"
    );
    assert_eq!(
        (
            body["data"][2]["network"].as_str(),
            body["data"][2]["issuedId"].clone()
        ),
        (Some("ETHEREUM"), Value::Null)
    );
    let (_, body) = get(app(), "/v1/orders?status=open").await;
    assert_eq!(
        ids(&body),
        vec![
            ("parcel".to_string(), "open".to_string()),
            ("held".to_string(), "open".to_string())
        ],
        "open, newest first, leaves out a listing whose seller lost the token: {body}"
    );
    assert_eq!(
        body["total"], "2",
        "the total counts the page's status: {body}"
    );
    let (_, body) = get(app(), "/v1/orders?status=transferred&sortBy=oldest").await;
    assert_eq!(
        ids(&body),
        vec![
            ("moved".to_string(), "transferred".to_string()),
            ("parcel_moved".to_string(), "transferred".to_string()),
            ("burned".to_string(), "transferred".to_string()),
            ("unheld".to_string(), "transferred".to_string()),
            ("parcel_unindexed".to_string(), "transferred".to_string()),
            ("estate_dissolved".to_string(), "transferred".to_string()),
        ],
        "{body}"
    );
    assert_eq!(body["total"], "6", "{body}");
    let (_, body) = get(app(), "/v1/orders?status=transferred&network=ETHEREUM").await;
    assert_eq!(
        ids(&body),
        vec![
            ("estate_dissolved".to_string(), "transferred".to_string()),
            ("parcel_unindexed".to_string(), "transferred".to_string()),
            ("parcel_moved".to_string(), "transferred".to_string()),
        ],
        "{body}"
    );
    let (_, body) = get(
        app(),
        &format!("/v1/orders?contractAddress={c}&itemId=3&status=open"),
    )
    .await;
    assert_eq!(
        ids(&body),
        vec![("held".to_string(), "open".to_string())],
        "{body}"
    );
    let (status, body) = get(app(), &format!("/v1/orders/open-by-items?item={c}-3")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![("held".to_string(), "open".to_string())],
        "{body}"
    );
    own.drop().await;
}

#[tokio::test]
async fn legacy_and_v3_open_orders_share_the_published_ownership_proof() {
    use super::chain_walk::ChainNet;
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let nft = contract_of(&tag(), 1);
    let land = crate::land_authz::LAND_REGISTRY_MAINNET;
    let estate = crate::land_authz::ESTATE_REGISTRY_MAINNET;
    let far = (chrono::Utc::now().timestamp() + 86_400) * 1000;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', '{nft}', 137, 'Pirates', '{CREATOR}', '{CREATOR}', 'urn:decentraland:matic:collections-v2:{nft}', true, true, false, 1, 1, 1, timezone('UTC', now()));
         INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('matic', '{nft}', 1, '{WALLET_A}', 1, 1, 1, 0, 1);
         INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started)
         VALUES ('ethereum-mainnet', '{land}', '{estate}', 100, 100, timezone('UTC', now()), true);
         INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log)
         VALUES ('{land}', 77, 0, 77, '{WALLET_A}', 1, 0);
         INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status,
                                        created_block, created_log, created_at, updated_block, updated_log, updated_at)
         VALUES ('matic', '0xmarket', 'legacy-nft', '{nft}', 1, '{WALLET_A}', 1, {far}, 'open', 2, 0, 2, 2, 0, 2),
                ('ethereum', '0xmarket', 'legacy-land', '{land}', 77, '{WALLET_A}', 1, {far}, 'open', 2, 0, 2, 2, 0, 2)"
    )))
    .execute(pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;

    let app = market_router(state);
    let mut cases = Vec::new();
    for (network, chain, contract, token, legacy) in [
        ("MATIC", 137, nft.as_str(), "1", "legacy-nft"),
        ("ETHEREUM", 1, land, "77", "legacy-land"),
    ] {
        let (trade, _) = insert_trade_on(
            pool,
            network,
            chain,
            "public_nft_order",
            WALLET_A,
            Asset {
                asset_type: 3,
                contract: contract.into(),
                value: token.into(),
            },
            Asset {
                asset_type: 1,
                contract: "0x2222222222222222222222222222222222222222".into(),
                value: "1000".into(),
            },
        )
        .await;
        let uri =
            format!("/v1/orders?network={network}&contractAddress={contract}&tokenId={token}");
        let (status, body) = get(app.clone(), &format!("{uri}&status=open")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], "2", "{body}");
        assert!(
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == trade),
            "{body}"
        );
        cases.push((uri, legacy));
    }
    // A full v3 window of newer candidates still leaves room for the
    // older listings with published verdict and owner evidence.
    sqlx::query(
        "INSERT INTO shop.trades
            (network, chain_id, signature, hashed_signature, checks, signer, type,
             expires_at, effective_since, created_at)
         SELECT 'MATIC', 137, 'unverified-' || n, 'unverified-hash-' || n, '{}', $1,
                'public_nft_order', now() + interval '30 days',
                now() - interval '1 day', now() + interval '1 day'
         FROM generate_series(1, 1000) n",
    )
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), "/v1/orders?first=24").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "4", "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 4, "{body}");

    let (nft_uri, _) = &cases[0];
    let (land_uri, _) = &cases[1];

    // Both NFT legs wait for the contract's outstanding refold.
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, refold_owed)
         VALUES ('matic', $1, 1, true)",
    )
    .bind(&nft)
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), &format!("{nft_uri}&status=open")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "0", "{body}");
    sqlx::query("UPDATE shop.nft_contract SET refold_owed = false WHERE contract_address = $1")
        .bind(&nft)
        .execute(pool)
        .await
        .unwrap();

    // Even a retained LAND owner row naming the seller is too new at 101.
    sqlx::query("UPDATE land_authz.token_right SET updated_block = 101 WHERE token_address = $1 AND token_id = 77")
        .bind(land)
        .execute(pool)
        .await
        .unwrap();
    let (status, body) = get(app.clone(), &format!("{land_uri}&status=open")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "0", "{body}");

    // Both tokens leave and return in the raw walk at block 101. The NFT
    // book is still published at 100, and LAND withdraws while its facts
    // await publication.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address)
         VALUES ('matic', 101, 0, 101, 'transfer', '{nft}', '{nft}', 1, '{WALLET_A}', '{WALLET_B}'),
                ('matic', 101, 1, 101, 'transfer', '{nft}', '{nft}', 1, '{WALLET_B}', '{WALLET_A}');
         UPDATE shop.chain_cursor SET last_block = 101, last_block_hash = '0x' || repeat('1', 64)
         WHERE network = 'matic' AND indexer = 'nft';
         INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         VALUES ('nft', 'matic', 101, '0x' || repeat('1', 64), 101);
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
         VALUES (101, 0, 101, '{land}', 'transfer', 77, '{WALLET_B}'),
                (101, 1, 101, '{land}', 'transfer', 77, '{WALLET_A}');
         UPDATE land_authz.index_cursor SET last_block = 101 WHERE network = 'ethereum-mainnet'"
    )))
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), &format!("{nft_uri}&status=open")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "0", "{body}");
    assert_eq!(body["data"], json!([]), "{body}");
    let (status, body) = get(app.clone(), &format!("{nft_uri}&status=transferred")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "1", "{body}");
    assert_eq!(body["data"][0]["id"], "legacy-nft", "{body}");
    assert_eq!(body["data"][0]["status"], "transferred", "{body}");
    let (status, body) = get(app.clone(), &format!("{land_uri}&status=open")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "land-authz-index", "{body}");

    let mut tx = pool.begin().await.unwrap();
    super::legacy_orders::fold(&mut tx, ChainNet::Matic, 100)
        .await
        .unwrap();
    sqlx::raw_sql(
        "UPDATE shop.nft SET transferred_block = 101, transferred_log = 1 WHERE network = 'matic';
         UPDATE shop.chain_cursor SET fold_through = 101, folded_block = 101, folded_at = timezone('UTC', now())
         WHERE network = 'matic' AND indexer = 'nft';
         UPDATE land_authz.token_right SET updated_block = 101, updated_log = 1;
         UPDATE land_authz.index_cursor SET folded_block = 101, folded_at = timezone('UTC', now())
         WHERE network = 'ethereum-mainnet'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for (uri, legacy) in cases {
        let (status, body) = get(app.clone(), &format!("{uri}&status=open")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], "2", "{body}");
        assert!(
            body["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == legacy && row["status"] == "open"),
            "{body}"
        );
        let (status, body) = get(app.clone(), &format!("{uri}&status=transferred")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], "0", "{body}");
    }
    own.drop().await;
}

/// The auditor's rollout case: an earlier binary's nft fold, which knows
/// nothing of the book's marker, returns a token to its order's seller at
/// 101 while the book and the published fold both still say 100. The order
/// must not read open (in the page or its total) before that fold is
/// published; a raw walk advance alone still serves the book at 100; once
/// published, the order is open.
#[tokio::test]
async fn an_earlier_writers_unpublished_transfer_never_reopens_an_order() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 1);
    let token = (alloy_primitives::U256::from(3u64) << 216u32 | alloy_primitives::U256::from(1u64))
        .to_string();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', '{c}', 137, 'Pirates', '{CREATOR}', '{CREATOR}', 'urn:decentraland:matic:collections-v2:{c}', true, true, false, 1, 1, 1, timezone('UTC', now()));
         INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('matic', '{c}', {token}, '{WALLET_B}', 3, 1, 1, 1, 50, 0, 50);
         INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, price, expires_at, status,
             created_block, created_log, created_at, updated_block, updated_log, updated_at)
         VALUES ('matic', '0xmarket', 'returned', '{c}', {token}, '{WALLET_A}', 10, {far}, 'open', 60, 0, 60, 60, 0, 60)",
        far = (chrono::Utc::now().timestamp() + 86_400) * 1000,
    )))
    .execute(&pool)
    .await
    .unwrap();
    // The fixtures are the published fold at 100.
    super::owned_items::test_support::publish(
        &state.pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        std::time::Duration::ZERO,
    )
    .await;
    let app = || market_router(state.clone());
    let read = |status: &'static str| {
        let router = app();
        let pool = pool.clone();
        async move {
            super::trade_listing::test_support::assert_matches_live(&pool).await;
            let (code, body) =
                get(router, &format!("/v1/orders?network=MATIC&status={status}")).await;
            (
                code,
                body["total"].as_str().map(str::to_string),
                body["source"].as_str().map(str::to_string),
            )
        }
    };
    let served = |total: &str| (StatusCode::OK, Some(total.to_string()), None);
    let refused = (
        StatusCode::SERVICE_UNAVAILABLE,
        None,
        Some("nft-index".to_string()),
    );
    assert_eq!(
        read("open").await,
        served("0"),
        "the token left its seller at 50"
    );
    assert_eq!(read("transferred").await, served("1"));
    // The walk advanced to 120 without folding: the book at 100 is served.
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = 120 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(read("open").await, served("0"));
    // The earlier binary's fold through 120 returns the token to its seller
    // at 101; nothing of it is published, and the book's marker is untouched.
    sqlx::query("UPDATE shop.nft SET owner = $1, transferred_block = 101 WHERE network = 'matic' AND contract_address = $2")
        .bind(WALLET_A)
        .bind(&c)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        read("open").await,
        refused,
        "the reopened order is not exposed"
    );
    assert_eq!(read("transferred").await, refused);
    // Published at 120 (with the book folded there): the order is open.
    sqlx::query(
        "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
         VALUES ('nft', 'matic', 120, '0x' || repeat('0', 64), 0) ON CONFLICT DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE shop.legacy_order_cursor SET folded_through = 120 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET fold_through = 120, folded_block = 120, folded_at = timezone('UTC', now()) \
         WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        read("open").await,
        served("1"),
        "published: the order is open"
    );
    assert_eq!(read("transferred").await, served("0"));
    own.drop().await;
}

/// Publishes the nft cursors again where they stand: fixtures written after
/// a publication are pending writes (`shop.projection_write`) until one
/// commits after them.
async fn republish_nft(pool: &PgPool) {
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) \
         WHERE indexer = 'nft' AND folded_block IS NOT NULL",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// One event of a token's history, for the subgraph model below.
#[derive(Clone, Copy, Debug)]
enum TokenEvent {
    /// `OrderCreated(id)` on Marketplace `market` (0 or 1) by `seller`.
    Created(u8, usize, &'static str),
    /// `Transfer` to `to`.
    Transfer(&'static str),
    /// `OrderSuccessful(id)` on `market` to `buyer`.
    Sold(u8, usize, &'static str),
    /// `OrderCancelled(id)` on `market`.
    Cancelled(u8, usize),
}

/// The order statuses the collections graph leaves after `events`
/// (`handlers/marketplace.ts`, `marketplaceV2.ts`, `modules/nft`:
/// `cancelActiveOrder`, `updateNFTOrderProperties`, `handleTransferOrder`).
fn subgraph_statuses(events: &[TokenEvent]) -> std::collections::BTreeMap<u8, &'static str> {
    use std::collections::BTreeMap;
    let mut orders: BTreeMap<u8, (&'static str, &'static str)> = BTreeMap::new();
    // None: never set; Some(None): cleared (''); Some(Some(id)): active.
    let mut active: Option<Option<u8>> = None;
    for event in events {
        match *event {
            TokenEvent::Created(id, _, seller) => {
                if let Some(Some(old)) = active
                    && let Some(order) = orders.get_mut(&old)
                    && matches!(order.0, "open" | "transferred")
                {
                    order.0 = "cancelled";
                }
                orders.insert(id, ("open", seller));
                active = Some(Some(id));
            }
            TokenEvent::Sold(id, _, _) => {
                if let Some(order) = orders.get_mut(&id) {
                    order.0 = "sold";
                    active = Some(None);
                }
            }
            TokenEvent::Cancelled(id, _) => {
                if let Some(order) = orders.get_mut(&id) {
                    order.0 = "cancelled";
                    active = Some(None);
                }
            }
            TokenEvent::Transfer(to) => {
                if let Some(Some(id)) = active
                    && let Some(order) = orders.get_mut(&id)
                {
                    if order.0 == "open" {
                        order.0 = "transferred";
                    } else if order.0 == "transferred" && order.1 == to {
                        order.0 = "open";
                    }
                }
            }
        }
    }
    orders
        .into_iter()
        .map(|(id, (status, _))| (id, status))
        .collect()
}

/// The order book against the collections graph over the traces that
/// decide `transferred`: a token sent away and back, away for good, relisted
/// by its new owner, relisted by its seller, sold, cancelled then moved;
/// every status agrees. The one known difference is pinned: an order
/// superseded on the other Polygon Marketplace whose token is sold there
/// and comes back to its seller reads `open` here (its seller holds the
/// token and it is still executable on chain), where the graph, having
/// cleared the token's active order with the sale, keeps it `transferred`.
#[tokio::test]
async fn the_order_book_agrees_with_the_subgraph_on_transfers_away_and_back() {
    use TokenEvent::*;
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 4);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', $1, 137, 'Trace', $2, $2, 'urn:decentraland:matic:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now())",
    )
    .bind(&c)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    let markets =
        super::nft_index::deployments::Deployments::mainnet(super::chain_walk::ChainNet::Matic)
            .markets;
    const S: &str = WALLET_A;
    const B: &str = WALLET_B;
    const X: &str = CREATOR;
    let traces: Vec<(&str, Vec<TokenEvent>)> = vec![
        (
            "away and back",
            vec![Created(1, 0, S), Transfer(B), Transfer(S)],
        ),
        (
            "away for good",
            vec![Created(2, 0, S), Transfer(B), Transfer(X)],
        ),
        (
            "relisted by the new owner",
            vec![Created(3, 0, S), Transfer(B), Created(4, 1, B)],
        ),
        (
            "relisted by its seller",
            vec![Created(5, 0, S), Created(6, 0, S)],
        ),
        ("sold", vec![Created(7, 1, S), Transfer(B), Sold(7, 1, B)]),
        (
            "cancelled, then away and back",
            vec![Created(8, 0, S), Cancelled(8, 0), Transfer(B), Transfer(S)],
        ),
        (
            "superseded, sold on the other Marketplace, back",
            vec![
                Created(9, 0, S),
                Created(10, 1, S),
                Transfer(X),
                Sold(9, 0, X),
                Transfer(S),
            ],
        ),
    ];
    let order_id = |n: u8| format!("0x{n:064x}");
    let mut block = 100i64;
    for (token, (_, events)) in traces.iter().enumerate() {
        let mut owner = S;
        for event in events {
            block += 1;
            let (kind, market, from, to, detail): (
                &str,
                &str,
                Option<&str>,
                Option<&str>,
                Option<String>,
            ) = match *event {
                Created(id, m, seller) => (
                    "order_created",
                    markets[m].0,
                    Some(seller),
                    None,
                    Some(order_id(id)),
                ),
                Transfer(to) => ("transfer", c.as_str(), Some(owner), Some(to), None),
                Sold(id, m, buyer) => (
                    "order_successful",
                    markets[m].0,
                    Some(owner),
                    Some(buyer),
                    Some(order_id(id)),
                ),
                Cancelled(id, m) => (
                    "order_cancelled",
                    markets[m].0,
                    Some(owner),
                    None,
                    Some(order_id(id)),
                ),
            };
            if let Transfer(to) = *event {
                owner = to;
            }
            sqlx::query(
                "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address, amount, expires_at, detail) \
                 VALUES ('matic', $1, 0, $1, $2, $3, $4, $5::numeric, $6, $7, 1000, CASE WHEN $2 = 'order_created' THEN 4000000000000 END, $8)",
            )
            .bind(block)
            .bind(kind)
            .bind(market)
            .bind(&c)
            .bind(token.to_string())
            .bind(from)
            .bind(to)
            .bind(detail)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('matic', $1, $2::numeric, $3, 0, $2::numeric, 1, 1, $4, 0, $4)",
        )
        .bind(&c)
        .bind(token.to_string())
        .bind(owner)
        .bind(block)
        .execute(&pool)
        .await
        .unwrap();
    }
    // The traces extend past the generic fixture's block 100. Certify that
    // suffix before opening a build, as the NFT writer does.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = $1, fold_through = $1,
             folded_block = $1, last_block_hash = '0x' || repeat('1', 64)
         WHERE indexer = 'nft' AND network = 'matic'",
    )
    .bind(block)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         SELECT indexer, network, last_block, last_block_hash, last_block FROM shop.chain_cursor
         WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    super::legacy_orders::fold(&mut tx, super::chain_walk::ChainNet::Matic, -1)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    loop {
        let mut tx = pool.begin().await.unwrap();
        let step =
            super::legacy_orders::rebuild_batch(&mut tx, super::chain_walk::ChainNet::Matic, 100)
                .await
                .unwrap();
        tx.commit().await.unwrap();
        if step != super::legacy_orders::RebuildStep::Batched {
            break;
        }
    }
    republish_nft(&pool).await;
    for (token, (label, events)) in traces.iter().enumerate() {
        let (status, body) = get(
            market_router(state.clone()),
            &format!("/v1/orders?contractAddress={c}&tokenId={token}&network=MATIC"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{label}: {body}");
        let ours: std::collections::BTreeMap<u8, String> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                let id = o["id"].as_str().unwrap();
                (
                    u8::from_str_radix(id.trim_start_matches("0x"), 16).unwrap(),
                    o["status"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        let mut graph: std::collections::BTreeMap<u8, String> = subgraph_statuses(events)
            .into_iter()
            .map(|(id, status)| (id, status.to_string()))
            .collect();
        if *label == "superseded, sold on the other Marketplace, back" {
            assert_eq!(
                graph.get(&10).map(String::as_str),
                Some("transferred"),
                "{label}: the graph"
            );
            assert_eq!(
                ours.get(&10).map(String::as_str),
                Some("open"),
                "{label}: the book"
            );
            graph.insert(10, "open".to_string());
        }
        assert_eq!(ours, graph, "{label}: {body}");
    }
    own.drop().await;
}

/// The legacy order book's total counts each network up to the reader's
/// cap and sums them, as the subgraph reader did: 3,000 sold orders on each
/// network total 6,000 on a shallow page, not 5,000.
#[tokio::test]
async fn the_legacy_order_total_caps_each_network_and_sums_them() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 6);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', $1, 137, 'Counted', $2, $2, 'urn:decentraland:matic:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now())",
    )
    .bind(&c)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, buyer, price, expires_at, status, \
             created_block, created_log, created_at, updated_block, updated_log, updated_at) \
         SELECT n, 'm', n || i, CASE n WHEN 'matic' THEN $1 ELSE $2 END, i, $3, $4, 1, 0, 'sold', i, 0, i, i, 0, i \
         FROM generate_series(1, 3000) i, unnest(ARRAY['matic', 'ethereum']) n",
    )
    .bind(&c)
    .bind(crate::land_authz::LAND_REGISTRY_MAINNET.to_lowercase())
    .bind(WALLET_A)
    .bind(WALLET_B)
    .execute(&pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(
        &pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    let app = || market_router(state.clone());
    let (status, body) = get(app(), "/v1/orders?status=sold&first=1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "6000", "{body}");
    let (_, body) = get(app(), "/v1/orders?status=sold&first=1&network=MATIC").await;
    assert_eq!(body["total"], "3000", "{body}");
    let land = crate::land_authz::LAND_MAINNET;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor
            (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started)
         VALUES ('{network}', '{land_registry}', '{estate_registry}', 100, 100, timezone('UTC', now()), true);
         UPDATE shop.legacy_order SET expires_at = 4102444800000
         WHERE network = 'matic' OR token_id > 1;
         INSERT INTO shop.legacy_order
            (network, marketplace_address, order_id, contract_address, token_id, seller,
             price, expires_at, status, created_block, created_log, created_at,
             updated_block, updated_log, updated_at)
         SELECT net, 'm', 'open-' || i, address, i, '{WALLET_A}',
                1, 4102444800000, 'open', i, 0, i, i, 0, i
         FROM (VALUES ('matic', '{c}', 3000), ('ethereum', '{land_registry}', 2000)) t(net, address, n)
         CROSS JOIN LATERAL generate_series(1, n) i",
        network = land.network,
        land_registry = land.land_registry,
        estate_registry = land.estate_registry,
    )))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) WHERE indexer = 'nft'",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (path, total) in [
        ("/v1/orders?first=1", "9999"),
        ("/v1/orders?first=1&network=MATIC", "5000"),
    ] {
        let (status, body) = get(app(), path).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["total"], total, "{body}");
    }
    own.drop().await;
}

/// `/v1/activity` keeps its partial 200 when an order leg's index is not
/// ready, and names each source that left a leg out in
/// `x-activity-unavailable-sources`: both while neither is ready, then the
/// land-authz index while an owner's orders (which may hold an open LAND
/// order) need it; no header once every leg answers.
#[tokio::test]
async fn a_partial_activity_names_the_unavailable_sources() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let me = crate::shared::signed_fetch::test_support::address();
    let marketplace = r#"{"signer":"dcl:marketplace"}"#;
    let activity = || {
        let state = state.clone();
        let me = me.clone();
        async move {
            let headers = signed_headers("get", "/v1/activity", marketplace, true).await;
            let mut req = Request::builder().uri(format!("/v1/activity?address={me}"));
            for (k, v) in headers.iter() {
                req = req.header(k, v);
            }
            let resp = market_router(state)
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let status = resp.status();
            let named = resp
                .headers()
                .get(super::activity::UNAVAILABLE_SOURCES_HEADER)
                .map(|v| v.to_str().unwrap().to_string());
            (status, named)
        }
    };
    assert_eq!(
        activity().await,
        (
            StatusCode::OK,
            Some("land-authz-index, nft-index, sales-index".to_string())
        ),
        "neither is ready: the owner's orders stop at the LAND index, the buyer's at the nft index; \
         the transfers leg waits on the sales index, which this node does not enable"
    );
    super::owned_items::test_support::publish(
        &state.pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    assert_eq!(
        activity().await,
        (
            StatusCode::OK,
            Some("land-authz-index, sales-index".to_string())
        ),
        "an owner's orders may hold an open LAND order"
    );
    sqlx::query("INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, folded_block, folded_at, full_replay_started) VALUES ('ethereum-mainnet', $1, $2, 1, 1, timezone('UTC', now()), true)")
        .bind(crate::land_authz::LAND_REGISTRY_MAINNET)
        .bind(crate::land_authz::ESTATE_REGISTRY_MAINNET)
        .execute(&state.pool)
        .await
        .unwrap();
    assert_eq!(
        activity().await,
        (StatusCode::OK, Some("sales-index".to_string())),
        "every order leg answered; only the transfers leg is left out"
    );
    own.drop().await;
}

/// A contract can pin the order read even without the network filter.
#[tokio::test]
async fn order_readiness_follows_the_requested_contracts_and_legs() {
    use super::chain_walk::ChainNet;
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    let contract = contract_of(&tag(), 1);
    let unknown = contract_of(&tag(), 2);
    let collection = |network: &'static str, chain: i32| {
        let contract = &contract;
        async move {
            sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
             VALUES ($1, $2, $3, 'Orders', $4, $4, $2, true, true, false, 1, 1, 1, timezone('UTC', now()))
             ON CONFLICT (network, contract_address) DO UPDATE SET chain_id = EXCLUDED.chain_id",
        )
        .bind(network)
        .bind(contract)
        .bind(chain)
        .bind(CREATOR)
        .execute(pool)
        .await
        .unwrap();
        }
    };
    collection("matic", 137).await;
    collection("ethereum", 11155111).await;
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, buyer, price, expires_at, status,
             created_block, created_log, created_at, updated_block, updated_log, updated_at)
         VALUES ('matic', '0xmarket', 'sold', $1, 1, $2, $3, 10, 0, 'sold', 1, 0, 1, 1, 0, 1)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .bind(WALLET_B)
    .execute(pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    super::trade_events::tests::publish_cursors(pool).await;
    sqlx::query(
        "DELETE FROM shop.chain_cursor WHERE indexer = 'trade_events' AND network = 'ethereum'",
    )
    .execute(pool)
    .await
    .unwrap();

    let call = |uri: String| {
        let router = market_router(state.clone());
        async move { get(router, &uri).await }
    };
    let (status, body) = call(format!("/v1/orders?contractAddress={contract}&status=open")).await;
    assert_eq!(
        (status, body["total"].as_str()),
        (StatusCode::OK, Some("0")),
        "{body}"
    );
    let (status, body) = call(format!("/v1/orders/open-by-items?item={contract}-0")).await;
    assert_eq!(
        (status, body["total"].as_str()),
        (StatusCode::OK, Some("0")),
        "{body}"
    );

    for uri in [
        format!("/v1/orders?status=sold&contractAddress={unknown}"),
        format!("/v1/orders?status=sold&contractAddress={contract}&network=ETHEREUM"),
        format!("/v1/orders/open-by-items?item={contract}-0&item={unknown}-0"),
    ] {
        let (status, body) = call(uri).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
            "{body}"
        );
    }

    collection("ethereum", 1).await;
    let (status, body) = call(format!("/v1/orders?status=sold&contractAddress={contract}")).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    // An explicit network limits both the snapshot and the returned rows.
    sqlx::query(
        "DELETE FROM shop.chain_cursor WHERE indexer = 'trade_events' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    for (suffix, count) in [
        ("status=sold".to_string(), "1"),
        ("status=cancelled".to_string(), "0"),
        ("status=transferred".to_string(), "0"),
        (format!("buyer={WALLET_B}"), "0"),
    ] {
        let (status, body) = call(format!(
            "/v1/orders?contractAddress={contract}&network=MATIC&{suffix}"
        ))
        .await;
        assert_eq!(
            (status, body["total"].as_str()),
            (StatusCode::OK, Some(count)),
            "{suffix}: {body}"
        );
    }
    let (status, body) = call(format!(
        "/v1/orders?contractAddress={contract}&network=MATIC&status=open"
    ))
    .await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("trade-events-index")),
        "{body}"
    );
    own.drop().await;
}

/// Scope follows the live trade while the rewind removes its backing NFT.
#[tokio::test]
async fn a_trade_keeps_its_network_in_scope_after_its_nft_row_is_rewound() {
    use super::chain_walk::ChainNet;
    let url = serve_graph(FakeGraph::new()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    let contract = contract_of(&tag(), 1);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', $1, 137, 'Orders', $2, $2, $1, true, true, false, 1, 1, 1, timezone('UTC', now()))",
    )
    .bind(&contract)
    .bind(CREATOR)
    .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum', $1, 1, $2, 1, 1, 1, 0, 1)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .execute(pool).await.unwrap();
    super::owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;
    super::trade_events::tests::publish_cursors(pool).await;
    let (listing, _) = insert_trade_on(
        pool,
        "ETHEREUM",
        1,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: "1".into(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "1000".into(),
        },
    )
    .await;
    sqlx::query("UPDATE shop.trades SET mirrored_from = 'https://trades.example', mirrored_at = timezone('UTC', now()) WHERE id=$1::uuid")
        .bind(&listing).execute(pool).await.unwrap();
    let read = || async {
        get(
            market_router(state.clone()),
            &format!("/v1/orders?contractAddress={contract}&status=open"),
        )
        .await
    };
    let (status, body) = read().await;
    assert_eq!(
        (status, body["data"][0]["id"].as_str()),
        (StatusCode::OK, Some(listing.as_str())),
        "{body}"
    );
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM shop.nft WHERE network='ethereum'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=NULL, folded_at=NULL WHERE indexer='nft' AND network='ethereum'")
        .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let (status, body) = read().await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    super::owned_items::test_support::publish(pool, &[ChainNet::Ethereum], false, Duration::ZERO)
        .await;
    let (status, body) = read().await;
    assert_eq!(
        (status, body["total"].as_str()),
        (StatusCode::OK, Some("0")),
        "{body}"
    );
    own.drop().await;
}

/// Awaiting the graph leaves the pool free even when it has only one connection.
#[tokio::test]
async fn graph_orders_release_the_backed_listing_snapshot_before_the_graph_call() {
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some(db) = super::tests::support::OwnDb::create("order_graph_snapshot").await else {
        return;
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(db.pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    super::trade_events::tests::publish_cursors(&pool).await;
    graph.pause.store(true, Ordering::SeqCst);
    let route = tokio::spawn(get(
        market_router(state.clone()),
        "/v1/orders?network=MATIC",
    ));
    tokio::time::timeout(Duration::from_secs(3), graph.arrived.notified())
        .await
        .unwrap();
    let available = tokio::time::timeout(Duration::from_secs(3), pool.acquire()).await;
    graph.release.notify_one();
    drop(available.unwrap().unwrap());
    assert_eq!(route.await.unwrap().0, StatusCode::OK);
    sqlx::query("DELETE FROM shop.chain_cursor WHERE indexer = 'trade_events'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(
        market_router(state),
        "/v1/orders?network=MATIC&status=cancelled",
    )
    .await;
    assert_eq!(
        (status, body["total"].as_str()),
        (StatusCode::OK, Some("0")),
        "{body}"
    );
    pool.close().await;
    db.drop().await;
}

async fn publish_trades_mirror_for_timeout_test(state: &mut SharedState, pool: &PgPool) {
    let upstream = "https://example.invalid/v1/trades";
    Arc::get_mut(state)
        .unwrap()
        .settings
        .trades_sync_upstream_url = Some(upstream.into());
    sqlx::query(
        "INSERT INTO shop.trades_mirror (id, upstream_url, completed_at)
         VALUES (1, $1, timezone('UTC', now()))",
    )
    .bind(upstream)
    .execute(pool)
    .await
    .unwrap();
}

/// Hold the marker long enough for PostgreSQL to cancel the route's read.
async fn assert_trades_readiness_timeout(
    pool: &PgPool,
    app: Router,
    uri: &str,
    lock_sql: &'static str,
) {
    let (status, body) = get(app.clone(), uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");

    let mut lock = pool.begin().await.unwrap();
    sqlx::query(lock_sql).execute(&mut *lock).await.unwrap();
    let response = tokio::time::timeout(
        super::nft_reads::READ_STATEMENT_TIMEOUT + Duration::from_secs(5),
        get(app.clone(), uri),
    )
    .await;
    lock.rollback().await.unwrap();

    let (status, body) = response.expect("PostgreSQL cancelled the blocked marker read");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
    let message = format!(
        "the read ran past its {} s statement bound: narrow the filters or the page window",
        super::nft_reads::READ_STATEMENT_TIMEOUT.as_secs()
    );
    assert_eq!(
        body["message"].as_str(),
        Some(message.as_str()),
        "{uri}: {body}"
    );

    let (status, body) = get(app, uri).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
}

#[tokio::test]
async fn the_order_book_preserves_a_trades_mirror_timeout() {
    let url = serve_empty_graph().await;
    let Some((mut state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    publish_trades_mirror_for_timeout_test(&mut state, pool).await;
    super::owned_items::test_support::publish(
        pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    assert_trades_readiness_timeout(
        pool,
        market_router(state),
        "/v1/orders?network=MATIC&status=open",
        "LOCK TABLE shop.trades_mirror IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    own.drop().await;
}

#[tokio::test]
async fn the_graph_order_path_preserves_a_trade_events_marker_timeout() {
    let Some(own) = super::tests::support::OwnDb::create("order_marker_timeout").await else {
        return;
    };
    let url = serve_empty_graph().await;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&state));
    super::trade_events::tests::publish_cursors(&own.pool).await;
    let app = market_router(state);
    assert_trades_readiness_timeout(
        &own.pool,
        app.clone(),
        "/v1/orders?network=MATIC&status=open",
        "LOCK TABLE shop.chain_cursor IN ACCESS EXCLUSIVE MODE",
    )
    .await;
    sqlx::query("ALTER TABLE shop.chain_cursor RENAME TO unavailable_chain_cursor")
        .execute(&own.pool)
        .await
        .unwrap();
    for uri in [
        "/v1/orders?network=MATIC&status=open",
        "/v1/bids?network=MATIC",
    ] {
        let (status, body) = get(app.clone(), uri).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body["source"], "trade-events-index", "{uri}: {body}");
    }
    own.drop().await;
}

#[tokio::test]
async fn open_orders_batch_preserves_each_contracts_cheapest_window() {
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    let fixture = tag();
    let matic = contract_of(&fixture, 1);
    let ethereum = contract_of(&fixture, 2);
    let token = |item: u64, issued: u64| {
        ((alloy_primitives::U256::from(item) << 216u32) + alloy_primitives::U256::from(issued))
            .to_string()
    };
    for (network, chain, contract) in [("matic", 137, &matic), ("ethereum", 1, &ethereum)] {
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner,
                urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
             VALUES ($1, $2, $3, 'Orders', $4, $4, $2, true, true, false, 1, 1, 1, timezone('UTC', now()))",
        )
        .bind(network).bind(contract).bind(chain).bind(CREATOR).execute(pool).await.unwrap();
    }
    for (network, contract, item, issued, id, price) in [
        ("matic", &matic, 2, 1, "unrequested", "1"),
        ("matic", &matic, 3, 2, "legacy", "2"),
        ("matic", &matic, 3, 3, "v3-token", "20"),
        ("ethereum", &ethereum, 3, 1, "eth-cheap", "1"),
        (
            "ethereum",
            &ethereum,
            3,
            2,
            "eth-wide",
            "340282366920938463463374607431768211456",
        ),
    ] {
        let token_id = token(item, issued);
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at,
                                    transferred_block, transferred_log, transferred_at)
             VALUES ($1, $2, $3::numeric, $4, 1, 1, 1, 0, 1)",
        )
        .bind(network).bind(contract).bind(&token_id).bind(WALLET_A).execute(pool).await.unwrap();
        if id == "v3-token" {
            continue;
        }
        sqlx::query(
            "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address,
                token_id, seller, price, expires_at, status, created_block, created_log, created_at,
                updated_block, updated_log, updated_at)
             VALUES ($1, '0xmarket', $2, $3, $4::numeric, $5, $6::numeric, 4102444800000, 'open', 1, 0, 1, 1, 0, 1)",
        )
        .bind(network).bind(id).bind(contract).bind(token_id).bind(WALLET_A).bind(price)
        .execute(pool).await.unwrap();
    }
    let (trade, _) = insert_trade(
        pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: matic.clone(),
            value: token(3, 3),
        },
        Asset {
            asset_type: 1,
            contract: CREATOR.into(),
            value: "2".into(),
        },
    )
    .await;
    super::owned_items::test_support::publish(
        pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    republish_nft(pool).await;

    let app = market_router(state.clone());
    for (cap, expected) in [
        (2, vec![trade.as_str(), "eth-cheap", "eth-wide"]),
        (3, vec![trade.as_str(), "eth-cheap", "eth-wide", "legacy"]),
    ] {
        let (status, body) = get(app.clone(), &format!(
            "/v1/orders/open-by-items?item={matic}-3&item={matic}-3&item={ethereum}-3&perContract={cap}"
        )).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let mut ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|order| order["id"].as_str().unwrap())
            .collect();
        ids.sort_unstable();
        let mut expected = expected;
        expected.sort_unstable();
        assert_eq!(ids, expected, "{body}");
    }
    let (status, body) = get(
        app,
        &format!("/v1/orders/open-by-items?item={matic}-2&item={matic}-3&perContract=2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "2");
    assert_eq!(body["data"][0]["id"], "unrequested");
    assert_eq!(body["data"][1]["id"], trade);

    // The full decimal price matters both at the cutoff and when both legs fit.
    sqlx::query(
        "UPDATE shop.trade_assets_erc20 SET amount = 340282366920938463463374607431768211456
         WHERE asset_id IN (SELECT id FROM shop.trade_assets WHERE trade_id=$1::uuid)",
    )
    .bind(&trade)
    .execute(pool)
    .await
    .unwrap();
    let app = market_router(state.clone());
    for (cap, expected) in [
        (1, vec!["unrequested"]),
        (3, vec!["unrequested", "legacy", trade.as_str()]),
    ] {
        let (status, body) = get(
            app.clone(),
            &format!("/v1/orders/open-by-items?item={matic}-2&item={matic}-3&perContract={cap}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let ids: Vec<&str> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|order| order["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, expected, "{body}");
    }
    // The graph-backed path merges the same local v3 candidate with the
    // legacy page from the configured subgraph.
    graph.set(
        "orders",
        vec![json!({
            "id": "graph-legacy", "marketplaceAddress": "0xmarket", "nftAddress": matic,
            "tokenId": token(3, 2), "owner": WALLET_A, "price": "1", "status": "open",
            "expiresAt": "4102444800000", "createdAt": "1700000000", "updatedAt": "1700000000",
        })],
    );
    let graph_settings = market_settings(&url, &serve_empty_graph().await, true);
    let graph_state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        graph_settings,
    ));
    graph_state
        .test_allow_loopback
        .store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&graph_state));
    let (status, body) = get(
        market_router(graph_state),
        &format!("/v1/orders/open-by-items?item={matic}-3&perContract=2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "2", "{body}");
    assert_eq!(body["data"][0]["id"], "graph-legacy", "{body}");
    assert_eq!(body["data"][1]["id"], trade, "{body}");
    own.drop().await;
}

#[tokio::test]
async fn open_orders_batch_keeps_the_newest_v3_cap_per_contract() {
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    let fixture = tag();
    let primary = contract_of(&fixture, 1);
    let secondary = contract_of(&fixture, 2);
    let contracts = [primary.clone(), secondary.clone()];
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner,
            urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         SELECT 'matic', c, 137, 'Orders', $2, $2, c, true, true, false, 1, 1, 1, timezone('UTC', now())
         FROM unnest($1::text[]) c",
    )
    .bind(contracts.as_slice()).bind(CREATOR).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at,
            transferred_block, transferred_log, transferred_at)
         SELECT 'matic', c, 1, $2, 1, 1, 1, 0, 1 FROM unnest($1::text[]) c",
    )
    .bind(contracts.as_slice())
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "CREATE TEMP TABLE newest_cap_fixture ON COMMIT DROP AS
         SELECT g, gen_random_uuid() AS trade, gen_random_uuid() AS sent, gen_random_uuid() AS received,
            CASE WHEN g = 1001 THEN $2::text ELSE $1::text END AS contract, $3::text AS owner
         FROM generate_series(0, 1001) g",
    )
    .bind(&primary).bind(&secondary).bind(WALLET_A).execute(&mut *tx).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer,
                                   type, expires_at, effective_since, contract, created_at)
         SELECT trade, 'MATIC', 137, trade::text, trade::text, '{\"uses\":1}', owner, 'public_nft_order',
                timezone('UTC', now()) + interval '1 day', timezone('UTC', now()) - interval '1 day',
                '0xe38ef22abe871513555cba89adfe45ab4f548ada',
                timezone('UTC', now()) - CASE g WHEN 0 THEN interval '2 minutes'
                                                WHEN 1001 THEN interval '1 minute' ELSE interval '1 second' END
         FROM newest_cap_fixture;
         INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary)
         SELECT sent, trade, 'sent'::shop.asset_direction_type, 3, contract, owner FROM newest_cap_fixture
         UNION ALL
         SELECT received, trade, 'received'::shop.asset_direction_type, 1, '0x2222222222222222222222222222222222222222', owner
         FROM newest_cap_fixture;
         INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) SELECT sent, '1' FROM newest_cap_fixture;
         INSERT INTO shop.trade_assets_erc20 (asset_id, amount)
         SELECT received, CASE g WHEN 0 THEN 1 WHEN 1001 THEN 2 ELSE 10 END FROM newest_cap_fixture;
         INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block, digest)
         SELECT trade, 'matic', 'open', 0, trade::text FROM newest_cap_fixture;",
    )
    .execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    super::owned_items::test_support::publish(
        pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    republish_nft(pool).await;

    let (status, body) = get(
        market_router(state),
        &format!("/v1/orders/open-by-items?item={primary}-0&item={secondary}-0&perContract=1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], "2");
    let prices: BTreeMap<_, _> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|order| {
            (
                order["contractAddress"].as_str().unwrap(),
                order["price"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        prices[primary.as_str()],
        "10",
        "the older cheap order was outside the newest 1,000"
    );
    assert_eq!(
        prices[secondary.as_str()],
        "2",
        "the other contract keeps its own window"
    );
    own.drop().await;
}

#[tokio::test]
async fn order_publication_counters_name_the_route_of_each_check() {
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &own.pool;
    let contract = contract_of(&tag(), 1);
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner,
             urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('matic', $1, 137, 'Orders', $2, $2, $1, true, true, false, 1, 1, 1, timezone('UTC', now()))",
    ).bind(&contract).bind(CREATOR).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id,
            seller, buyer, price, expires_at, status, created_block, created_log, created_at,
            updated_block, updated_log, updated_at)
         SELECT 'matic', '0xmarket', g::text, $1, g, $2, $3, 1, 4102444800000, 'sold', 1, 0, g, 1, 0, g
         FROM generate_series(1, 101) g",
    ).bind(&contract).bind(WALLET_A).bind(WALLET_B).execute(pool).await.unwrap();
    super::owned_items::test_support::publish(
        pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    republish_nft(pool).await;
    sqlx::query(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry,
            last_block, folded_block, folded_at, full_replay_started)
         VALUES ('ethereum-mainnet', $1, $2, 1, 1, timezone('UTC', now()), true)",
    )
    .bind(crate::land_authz::LAND_REGISTRY_MAINNET)
    .bind(crate::land_authz::ESTATE_REGISTRY_MAINNET)
    .execute(pool)
    .await
    .unwrap();

    let recorder = crate::comms::metrics::prometheus_builder()
        .unwrap()
        .build_recorder();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let app = market_router(state.clone());
    let uri = "/v1/orders?network=MATIC&status=sold";
    assert_eq!(get(app.clone(), uri).await.0, StatusCode::OK);
    sqlx::query(
        "UPDATE shop.legacy_order SET updated_at=200 WHERE network='matic' AND order_id='1'",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        get(app.clone(), uri).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    republish_nft(pool).await;
    assert_eq!(
        get(app, &format!("/v1/orders/open-by-items?item={contract}-0"))
            .await
            .0,
        StatusCode::OK
    );
    let (_, _, unavailable) = super::activity::user_activity(&state, WALLET_A, None, None).await;
    assert!(!unavailable.contains("orders"), "{unavailable:?}");

    let rendered = recorder.handle().render();
    let check = |metric: &str, route: &str, count: &str| {
        let network = "network=\"matic\"";
        let route = format!("route=\"{route}\"");
        assert!(
            rendered.lines().any(|line| line.starts_with(metric)
                && line.contains(network)
                && line.contains(&route)
                && line.ends_with(count)),
            "{metric} {route}: {rendered}"
        );
    };
    check(
        "catalyst_shop_order_book_fold_read_checks_total",
        "orders",
        " 2",
    );
    check(
        "catalyst_shop_order_book_unpublished_fold_reads_total",
        "orders",
        " 1",
    );
    check(
        "catalyst_shop_order_book_fold_read_checks_total",
        "open_by_items",
        " 1",
    );
    // Two seller pages and the empty buyer page each check this network.
    check(
        "catalyst_shop_order_book_fold_read_checks_total",
        "activity",
        " 3",
    );
    own.drop().await;
}

/// A book read pins the trades readiness and the backed listings leg
/// together. Quarantine is visible to the next read.
#[tokio::test]
async fn the_book_and_backed_listings_share_their_read_snapshot() {
    use super::chain_walk::ChainNet;
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = own.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let contract = contract_of(&tag(), 1);
    let (listing, _) = insert_trade(
        &pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: "1".into(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "1000".into(),
        },
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('matic', $1, 1, $2, 1, 1, 1, 0, 1)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .execute(&pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(&pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    let mut read = match super::orders::book_snapshot(
        &state,
        Some(super::wire::Network::Matic),
        &[],
        false,
        true,
        super::orders::BookRoute::Orders,
    )
    .await
    {
        Ok(snapshot) => snapshot,
        Err(r) => panic!("the trades mirror is ready: {}", r.status()),
    };
    sqlx::query(
        "UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' \
         WHERE indexer = 'trade_events' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rows = super::orders::read_trades(
        &mut read.tx,
        &state,
        &super::orders::OrderFilters::default(),
        read.now,
    )
    .await
    .unwrap();
    read.tx.rollback().await.unwrap();
    assert_eq!(
        rows.into_iter().map(|k| k.order.id).collect::<Vec<_>>(),
        vec![listing],
        "the rows are the checked snapshot's"
    );
    let (status, body) = get(market_router(state.clone()), "/v1/orders?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("trade-events-index")),
        "{body}"
    );
    own.drop().await;
}

/// On the Sepolia/Amoy pair a walking node reads its orders from the book,
/// never 1/137 by default and never from the subgraph: before publication
/// `/v1/orders`, open-by-items and the activity orders leg name the nft
/// index; after it they serve only the collections the nft index walks there
/// (of that chain and verified on it), in the page and the total, with the
/// served chains as `chainId`; and no request reaches the order graph. A
/// publication bound to the mainnets does not serve it.
#[tokio::test]
async fn the_order_book_reads_the_served_testnet_pair() {
    use super::chain_walk::ChainNet;
    let Some(own) = super::tests::support::OwnDb::create("testnet_orders").await else {
        return;
    };
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let mut settings = super::owned_items::test_support::walking(market_settings(&url, &url, true));
    settings.eth_network = "sepolia".into();
    settings.market.indexes.chain_id_ethereum = ChainNet::Ethereum.testnet_chain_id();
    settings.market.indexes.chain_id_matic = ChainNet::Matic.testnet_chain_id();
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(
        super::owned_items::walks_here(&state),
        "a Sepolia/Amoy walker reads the book"
    );
    let pool = own.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let app = || market_router(state.clone());
    let t = tag();
    let (verified, unverified, retained) =
        (contract_of(&t, 1), contract_of(&t, 2), contract_of(&t, 3));
    // Not published: each route names the nft index.
    for uri in [
        "/v1/orders?status=sold".to_string(),
        format!("/v1/orders/open-by-items?item={verified}-3"),
    ] {
        let (status, body) = get(app(), &uri).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
            "{uri}: {body}"
        );
    }
    // The signed activity read: its status and the sources it names.
    let me = crate::shared::signed_fetch::test_support::address();
    let activity = || {
        let (state, me) = (state.clone(), me.clone());
        async move {
            let headers = signed_headers(
                "get",
                "/v1/activity",
                r#"{"signer":"dcl:marketplace"}"#,
                true,
            )
            .await;
            let mut req = Request::builder().uri(format!("/v1/activity?address={me}"));
            for (k, v) in headers.iter() {
                req = req.header(k, v);
            }
            let resp = market_router(state)
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
            let named = resp
                .headers()
                .get(super::activity::UNAVAILABLE_SOURCES_HEADER)
                .map(|v| v.to_str().unwrap().to_string());
            (resp.status(), named)
        }
    };
    let (status, named) = activity().await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        named.as_deref().is_some_and(|v| v.contains("nft-index")),
        "{named:?}"
    );
    let publish = |testnet: bool| {
        let pool = pool.clone();
        async move {
            for net in ChainNet::ALL {
                let chain = if testnet {
                    net.testnet_chain_id()
                } else {
                    net.chain_id()
                };
                sqlx::query(
                    "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id) \
                     VALUES ('nft', $1, 1, 100, '0x' || repeat('0', 64), 100, 100, timezone('UTC', now()), true, $2) \
                     ON CONFLICT (indexer, network) DO UPDATE SET chain_id = EXCLUDED.chain_id",
                )
                .bind(net.db_name())
                .bind(chain)
                .execute(&pool)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) VALUES ('nft', $1, 100, '0x' || repeat('0', 64), 0) ON CONFLICT DO NOTHING",
                )
                .bind(net.db_name())
                .execute(&pool)
                .await
                .unwrap();
                sqlx::query(
                    "INSERT INTO shop.legacy_order_cursor (network, folded_through, through_hash) VALUES ($1, 100, '0x' || repeat('0', 64)) ON CONFLICT DO NOTHING",
                )
                .bind(net.db_name())
                .execute(&pool)
                .await
                .unwrap();
            }
        }
    };
    publish(true).await;
    // A retained mainnet row stays out even when marked verified.
    for (contract, chain, checked) in [
        (&verified, 80_002, true),
        (&unverified, 80_002, false),
        (&retained, 137, true),
    ] {
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified) \
             SELECT 'matic', $1, $2, 'Pirates', $3, $3, 'urn:decentraland:amoy:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now()), $4",
        )
        .bind(contract)
        .bind(chain)
        .bind(CREATOR)
        .bind(checked)
        .execute(&pool)
        .await
        .unwrap();
    }
    let sepolia_land = super::nft_index::deployments::Deployments::for_chain(
        ChainNet::Ethereum,
        ChainNet::Ethereum.testnet_chain_id(),
    )
    .and_then(|d| d.land)
    .unwrap()
    .land_registry
    .to_lowercase();
    let token = (alloy_primitives::U256::from(3u64) << 216u32 | alloy_primitives::U256::from(1u64))
        .to_string();
    for (network, id, contract, token) in [
        ("matic", "verified", &verified, token.as_str()),
        ("matic", "unverified", &unverified, token.as_str()),
        ("matic", "retained", &retained, token.as_str()),
        ("ethereum", "parcel", &sepolia_land, "77"),
    ] {
        sqlx::query(
            "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, buyer, price, expires_at, status, \
                 created_block, created_log, created_at, updated_block, updated_log, updated_at) \
             VALUES ($1, '0xmarket', $2, $3, $4::numeric, $5, $6, 10, 0, 'sold', 1, 0, 1, 1, 0, 1)",
        )
        .bind(network)
        .bind(id)
        .bind(contract)
        .bind(token)
        .bind(WALLET_A)
        .bind(WALLET_B)
        .execute(&pool)
        .await
        .unwrap();
    }
    republish_nft(&pool).await;
    let read = |uri: String| {
        let router = app();
        async move {
            let (status, body) = get(router, &uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            let mut page: Vec<(String, i64)> = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| {
                    (
                        o["id"].as_str().unwrap().to_string(),
                        o["chainId"].as_i64().unwrap(),
                    )
                })
                .collect();
            page.sort();
            (page, body["total"].as_str().map(str::to_string))
        }
    };
    assert_eq!(
        read("/v1/orders?status=sold".into()).await,
        (
            vec![
                ("parcel".to_string(), 11_155_111),
                ("verified".to_string(), 80_002),
            ],
            Some("2".to_string())
        ),
        "the walked catalogue and the served registries, on the served chains"
    );
    for (contract, expected) in [(&verified, 1), (&unverified, 0), (&retained, 0)] {
        let (page, total) = read(format!("/v1/orders?status=sold&itemId={contract}-3")).await;
        assert_eq!(
            (page.len(), total),
            (expected, Some(expected.to_string())),
            "{contract}"
        );
    }
    let (status, body) = get(
        app(),
        &format!("/v1/orders/open-by-items?item={verified}-3"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (uncatalogued, _) = insert_trade_on(
        &pool,
        "ETHEREUM",
        11_155_111,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: verified.clone(),
            value: token.clone(),
        },
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "1000".into(),
        },
    )
    .await;
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=NULL, folded_at=NULL WHERE indexer='nft' AND network='ethereum'")
        .execute(&pool).await.unwrap();
    for uri in [
        format!("/v1/orders?status=open&contractAddress={verified}"),
        format!("/v1/orders/open-by-items?item={verified}-3"),
    ] {
        let (status, body) = get(app(), &uri).await;
        assert_eq!(
            (status, body["total"].as_str()),
            (StatusCode::OK, Some("0")),
            "{uri}: {body}"
        );
    }
    delete_trade(&pool, &uncatalogued).await;
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=100, folded_at=timezone('UTC',now()) WHERE indexer='nft' AND network='ethereum'")
        .execute(&pool).await.unwrap();
    // An Ethereum item filter reads the v1 wearable's item, which must be
    // of the served chain and verified there too, as the collection is.
    let v1 = contract_of(&t, 4);
    let urn = "urn:decentraland:sepolia:collections-v1:halloween";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified)
         VALUES ('ethereum', '{v1}', 11155111, 'Halloween', '{CREATOR}', '{CREATOR}', '{urn}', true, true, false, 1, 1, 1, timezone('UTC', now()), true);
         INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum', '{v1}', 9, '{WALLET_A}', 'hat', 1, 1, 1, 0, 1);
         INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address, token_id, seller, buyer, price, expires_at, status,
             created_block, created_log, created_at, updated_block, updated_log, updated_at)
         VALUES ('ethereum', '0xmarket', 'hat', '{v1}', 9, '{WALLET_A}', '{WALLET_B}', 10, 0, 'sold', 1, 0, 1, 1, 0, 1)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    republish_nft(&pool).await;
    for (chain, checked, expected) in [(11_155_111, false, 0), (1, true, 0), (11_155_111, true, 1)]
    {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, \
                 price, name, category, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified) \
             VALUES ('ethereum', $1, 5, $2, 'wearable_v1', $3 || ':hat', $4, 'common', 1, 1, 0, 0, 'Hat', 'hat', 1, 1, 1, timezone('UTC', now()), $5) \
             ON CONFLICT (network, contract_address, item_id) DO UPDATE SET chain_id = EXCLUDED.chain_id, testnet_verified = EXCLUDED.testnet_verified",
        )
        .bind(&v1)
        .bind(chain)
        .bind(urn)
        .bind(CREATOR)
        .bind(checked)
        .execute(&pool)
        .await
        .unwrap();
        let (page, total) = read(format!("/v1/orders?status=sold&itemId={v1}-5")).await;
        assert_eq!(
            (page.len(), total),
            (expected, Some(expected.to_string())),
            "an item of chain {chain}, verified {checked}"
        );
    }
    let (status, named) = activity().await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        named.as_deref().is_none_or(|v| !v.contains("nft-index")),
        "the activity orders leg answers from the book: {named:?}"
    );
    assert!(
        !up.requests.lock().unwrap().iter().any(|e| e == "orders"),
        "no order read asks the subgraph: {:?}",
        up.requests.lock().unwrap()
    );
    // A v3 listing carries its trade's chain, which the leg keeps to the
    // served one, never the network's default.
    let listing = sqlx::query(
        "SELECT 'listing' AS id, NULL::text AS marketplace_address, '0xc' AS nft_address, '5' AS token_id, '10' AS price, \
                '0xo' AS owner, NULL::text AS payee, 0::bigint AS created_at, 0::bigint AS expires_at, 'MATIC' AS network, \
                80002::bigint AS chain_id, '5' AS issued_id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        super::orders::trade_row_order(&listing).chain_id,
        super::wire::ChainId::MaticAmoy
    );
    // Publications bound to the mainnets do not serve this node.
    publish(false).await;
    let (status, body) = get(app(), "/v1/orders?status=sold").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    own.drop().await;
}

#[tokio::test]
async fn v1_item_key_pages_match_enrichment_before_pagination() {
    use super::items::{ItemFilters, build_items_query};
    let Some(db) = crate::test_db::OwnDatabase::create("item_page_keys").await else {
        return;
    };
    let contract = contract_of(&tag(), 1);
    for id in ["2", "10", "20"] {
        seed_item_row(&db.pool, &contract, id, CREATOR).await;
    }
    super::trade_events::tests::publish_cursors(&db.pool).await;
    let listed = item_listing(
        &db.pool,
        "MATIC",
        137,
        &contract,
        "10",
        "1000000000000000000",
    )
    .await;
    let now = chrono::Utc::now().naive_utc();
    let page = async |first: i64, skip: i64, search: Option<String>| {
        let f = ItemFilters {
            first: Some(first),
            skip: Some(skip),
            search,
            ..Default::default()
        };
        let (sql, args) = build_items_query(
            &f,
            &super::items::ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            false,
        );
        sqlx::query_scalar_with::<_, serde_json::Value, _>(
            sqlx::AssertSqlSafe(format!("SELECT to_jsonb(p) FROM ({sql}) p")),
            args,
        )
        .fetch_all(&db.pool)
        .await
        .unwrap()
    };
    // Empty search adds no predicate or relevance rank, and exercises the
    // original joined page, which also handles real collection name searches.
    for (first, skip) in [(3, 0), (1, 1), (2, 2), (2, 3), (2, 100)] {
        let reference = page(first, skip, Some(String::new())).await;
        assert_eq!(page(first, skip, None).await, reference);
    }
    let rows = page(3, 0, None).await;
    let keys: Vec<_> = rows
        .iter()
        .map(|r| r["item_id"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["2", "10", "20"]);
    assert_eq!(rows[1]["trade_id"], listed);

    for f in [
        ItemFilters {
            is_on_sale: Some(true),
            ..Default::default()
        },
        ItemFilters {
            sort_by: Some(super::items::ItemSortBy::RecentlyListed),
            ..Default::default()
        },
    ] {
        let f = ItemFilters {
            first: Some(1),
            ..f
        };
        let (sql, args) = build_items_query(
            &f,
            &super::items::ServedItems::mainnets(),
            None,
            None,
            now,
            None,
            false,
        );
        let id: String = sqlx::query_scalar_with(
            sqlx::AssertSqlSafe(format!("SELECT p.item_id FROM ({sql}) p")),
            args,
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(id, "10");
    }

    // All sort columns tie between the two networks. Each page must enrich
    // just the network it selected.
    sqlx::query(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator,
             rarity, total_supply, max_supply, available, price, name, category, created_at, updated_at,
             reviewed_at, mirrored_at)
         SELECT 'ethereum', contract_address, item_id, 1, item_type, replace(urn, 'matic', 'ethereum'),
             creator, rarity, total_supply, max_supply, available, price, 'Ethereum', category,
             created_at, updated_at, reviewed_at, mirrored_at FROM shop.items WHERE item_id = 10",
    ).execute(&db.pool).await.unwrap();
    let eth = page(1, 1, None).await;
    let matic = page(1, 2, None).await;
    assert_eq!((eth.len(), matic.len()), (1, 1));
    assert_eq!(eth[0]["network"], "ethereum");
    assert!(eth[0]["trade_id"].is_null());
    assert_eq!(matic[0]["network"], "matic");
    assert_eq!(matic[0]["trade_id"], listed);
    let (sql, args) = build_items_query(
        &ItemFilters::default(),
        &super::items::ServedItems::mainnets(),
        None,
        None,
        now,
        None,
        true,
    );
    let total: i64 = sqlx::query_scalar_with(sqlx::AssertSqlSafe(sql), args)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(total, 4);
    db.drop().await;
}

#[tokio::test]
async fn shop_feed_totals_survive_exact_and_past_end_offsets() {
    use super::shop::*;
    use sqlx::Row;
    let Some(db) = crate::test_db::OwnDatabase::create("shop_page_totals").await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&db.pool).await;
    // Prices, names, timestamps, relevance and discount each induce a different order.
    let fixture = tag();
    for (id, name, price, created) in [
        (1, "Hat", 10, 2),
        (2, "Hat Blue", 30, 3),
        (3, "A Hat", 20, 1),
    ] {
        let contract = contract_of(&fixture, id);
        seed_item_row(&db.pool, &contract, &id.to_string(), CREATOR).await;
        sqlx::query("UPDATE shop.items SET name = $2, search_is_collection_approved = true WHERE network = 'matic' AND contract_address = $1")
            .bind(&contract).bind(name).execute(&db.pool).await.unwrap();
        if id == 3 {
            sqlx::query("INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, coupon_address, checks,
                discount_type, discount_ppm, root, collections, effective_since, expires_at)
                VALUES ('MATIC', 137, $1, $2, $2, $2, '0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813', '0xc914507fe297b2dddd1232ac3a8903f1c125e794',
                    '{\"uses\": 10}', 1, 100000, '0x00', ARRAY[$3], now() - interval '1 day', now() + interval '1 day')")
                .bind(CREATOR).bind(format!("0x{}", tag())).bind(&contract).execute(&db.pool).await.unwrap();
        }
        for asset_type in [1, 2] {
            let (trade, _) = insert_trade(
                &db.pool,
                "public_item_order",
                CREATOR,
                Asset {
                    asset_type: 4,
                    contract: contract.clone(),
                    value: id.to_string(),
                },
                Asset {
                    asset_type,
                    contract: contract.clone(),
                    value: format!("{price}000000000000000000"),
                },
            )
            .await;
            sqlx::query("UPDATE shop.trades SET created_at = timestamp '2026-01-01' + $2 * interval '1 day' WHERE id = $1::uuid")
                .bind(trade).bind(f64::from(created)).execute(&db.pool).await.unwrap();
        }
    }
    let rate = crate::types::ManaUsdRate::parse_usd_per_mana("1").unwrap();
    for feed in ["shop", "legacy", "unified listings", "unified items"] {
        for (sort, expected) in [
            (ShopSortBy::Newest, ["2", "1", "3"]),
            (ShopSortBy::Cheapest, ["1", "3", "2"]),
            (ShopSortBy::MostExpensive, ["2", "3", "1"]),
            (ShopSortBy::Name, ["3", "1", "2"]),
            (ShopSortBy::Discount, ["3", "2", "1"]),
            (ShopSortBy::Relevance, ["1", "2", "3"]),
        ] {
            // The legacy catalog only supports date, price and name ordering.
            let expected = if feed == "legacy"
                && matches!(sort, ShopSortBy::Discount | ShopSortBy::Relevance)
            {
                ["2", "1", "3"]
            } else {
                expected
            };
            for skip in [0, 2, 3, 1000] {
                let base = ShopCatalogFilters {
                    first: Some(2),
                    skip: Some(skip),
                    search: Some("Hat".into()),
                    sort_by: Some(sort),
                    ..Default::default()
                };
                let unified = UnifiedCatalogFilters {
                    base: base.clone(),
                    source: Some(UnifiedSource::Native),
                    ..Default::default()
                };
                let b = match feed {
                    "shop" => build_shop_listings_sql(&base, FeedClock::unbounded()),
                    "legacy" => build_legacy_listings_sql(
                        &LegacyCatalogFilters {
                            first: base.first,
                            skip: base.skip,
                            search: base.search,
                            sort_by: base.sort_by,
                            ..Default::default()
                        },
                        FeedClock::unbounded(),
                    ),
                    "unified listings" => {
                        build_unified_listings_sql(&unified, rate, FeedClock::unbounded())
                    }
                    "unified items" => {
                        build_unified_items_sql(&unified, rate, FeedClock::unbounded())
                    }
                    _ => unreachable!(),
                };
                let rows = sqlx::query_with(sqlx::AssertSqlSafe(b.sql), b.args)
                    .fetch_all(&db.pool)
                    .await
                    .unwrap();
                let label = format!("{feed} {sort:?} skip={skip}");
                assert!(!rows.is_empty(), "{label}: missing total");
                for row in &rows {
                    assert_eq!(row.get::<i64, _>("total"), 3, "{label}");
                }
                if skip >= 3 {
                    assert_eq!(rows.len(), 1, "{label}");
                    assert_eq!(
                        rows[0].get::<Option<bool>, _>("page_present"),
                        None,
                        "{label}"
                    );
                } else {
                    let ids: Vec<&str> = rows
                        .iter()
                        .map(|row| {
                            assert_eq!(
                                row.get::<Option<bool>, _>("page_present"),
                                Some(true),
                                "{label}"
                            );
                            row.get("item_id")
                        })
                        .collect();
                    let start = skip as usize;
                    assert_eq!(ids, expected[start..(start + 2).min(3)], "{label}");
                }
            }
        }
    }
    db.drop().await;
}

/// With Polygon taken by the collections index, the mirror skips it (no
/// page read, no row written) and still walks Ethereum. A hand-back returns
/// Polygon to the mirror: strict reads wait until its next complete passes,
/// which leave only the mirror's rows.
#[tokio::test]
async fn the_mirror_walks_ethereum_while_the_index_owns_polygon_then_takes_polygon_back() {
    use super::chain_walk::ChainNet;
    use super::collections_projection;
    let (matic, eth) = (FakeGraph::new(), FakeGraph::new());
    let (matic_url, eth_url) = (
        serve_graph(matic.clone()).await,
        serve_graph(eth.clone()).await,
    );
    let Some(own) = super::tests::support::OwnDb::create("collections-takeover").await else {
        return;
    };
    let pool = own.pool.clone();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&matic_url, &eth_url, false),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    let t = tag();
    let (mirrored, native, ethereum) = (contract_of(&t, 1), contract_of(&t, 2), contract_of(&t, 3));
    matic.set(
        "collections",
        vec![mirrors::collections::fixture(
            &mirrored, "Mirrored", CREATOR, true,
        )],
    );
    matic.set(
        "items",
        vec![mirrors::items::fixture(
            &mirrored,
            "0",
            "wearable_v2",
            "Hat",
        )],
    );
    eth.set(
        "collections",
        vec![mirrors::collections::fixture(
            &ethereum, "Ethereum", CREATOR, true,
        )],
    );
    eth.set(
        "items",
        vec![mirrors::items::fixture(
            &ethereum,
            "0",
            "wearable_v2",
            "Mask",
        )],
    );

    // The index has taken Polygon: a row the mirror never had stands there.
    mirrors::collections::upsert(
        &pool,
        super::graph::Network::Matic,
        137,
        false,
        &[mirrors::collections::fixture(
            &native, "Native", CREATOR, true,
        )],
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collection_projection (network, owned_at, projected_through, generation) \
         VALUES ('matic', timezone('UTC', now()), 100, 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let jobs = crate::jobs::Jobs::new();
    let ctx = job_ctx(&jobs).await;
    let tick = || async {
        for mirror in [mirrors::Mirror::Collections, mirrors::Mirror::Items] {
            mirrors::run_tick(&state, mirror, &ctx).await.unwrap();
        }
    };
    let contracts = |network: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT contract_address FROM shop.collections WHERE network = $1 ORDER BY contract_address",
            )
            .bind(network)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    tick().await;
    assert!(
        matic.requests.lock().unwrap().is_empty(),
        "Polygon's pages are not read"
    );
    assert_eq!(contracts("matic").await, vec![native.clone()]);
    assert_eq!(contracts("ethereum").await, vec![ethereum.clone()]);
    for mirror in [mirrors::Mirror::Collections, mirrors::Mirror::Items] {
        let pass = mirrors::load(&pool, mirror, super::graph::Network::Ethereum)
            .await
            .unwrap()
            .unwrap();
        assert!(pass.last_complete_pass_at.is_some(), "{pass:?}");
    }

    assert!(
        collections_projection::hand_back(&pool, ChainNet::Matic)
            .await
            .unwrap()
    );
    assert_eq!(contracts("matic").await, Vec::<String>::new());
    let err = items_ready(&state).await.unwrap_err();
    assert_eq!(
        err.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "no Polygon pass yet"
    );
    let (owned, generation): (bool, i64) = sqlx::query_as(
        "SELECT owned_at IS NOT NULL, generation FROM shop.collection_projection WHERE network = 'matic'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((owned, generation), (false, 2));

    tick().await;
    assert!(items_ready(&state).await.is_ok());
    assert_eq!(
        contracts("matic").await,
        vec![mirrored.clone()],
        "the mirror's rows alone"
    );
    let (minters, allowances): (Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT minters, minter_allowances::text[] FROM shop.items WHERE network = 'matic'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(minters.is_empty() && allowances.is_empty());

    // A hand-back repeated after its commit went unconfirmed changes nothing.
    let passes = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM shop.mirror_state WHERE network = 'matic' AND last_complete_pass_at IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(passes().await, 2);
    assert!(
        !collections_projection::hand_back(&pool, ChainNet::Matic)
            .await
            .unwrap()
    );
    assert_eq!(contracts("matic").await, vec![mirrored.clone()]);
    assert_eq!(passes().await, 2);
    let generation: i64 = sqlx::query_scalar(
        "SELECT generation FROM shop.collection_projection WHERE network = 'matic'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(generation, 2);
    own.drop().await;
}

/// The collections index owns Polygon, published at block 100.
async fn own_polygon(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, \
                full_history, chain_id, folded_block, folded_at) \
         VALUES ('collections', 'matic', 1, 100, $1, true, 137, 100, timezone('UTC', now()))",
    )
    .bind("0xabababababababababababababababababababababababababababababababab")
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collection_projection (network, owned_at, projected_through, pending, generation) \
         VALUES ('matic', timezone('UTC', now()), 100, 0, 1)",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// Both mirrors' complete passes on `network` now, proven on `chain`.
async fn mirror_passes(pool: &PgPool, network: &str, chain: Option<i64>) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at, chain_id, marks_item_rows) \
         SELECT m, $1, 'test', timezone('UTC', now()), $2, m = 'items' AND COALESCE($2 IN (11155111, 80002), false) \
         FROM unnest(ARRAY['collections', 'items']) m \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at, \
             chain_id = EXCLUDED.chain_id, marks_item_rows = EXCLUDED.marks_item_rows",
    )
    .bind(network)
    .bind(chain)
    .execute(pool)
    .await
    .unwrap();
}

/// The contracts of a `/v1/collections` answer, sorted.
fn collection_contracts(body: &Value) -> Vec<String> {
    let mut out: Vec<String> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["contractAddress"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn a_cold_native_catalogue_waits_for_each_network() {
    let Some(own) = super::tests::support::OwnDb::create("catalogue-cutover").await else {
        return;
    };
    let pool = &own.pool;
    let t = tag();
    let (polygon, ethereum) = (contract_of(&t, 1), contract_of(&t, 2));
    let mut both = vec![polygon.clone(), ethereum.clone()];
    both.sort();

    let mut settings = Settings::for_tests();
    settings.market.indexes.collections_enabled = true;
    settings.market.indexes.collections_owned = super::chain_walk::ChainNet::ALL.to_vec();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings.clone(),
    ));
    let app = || market_router(state.clone());
    let ethereum_page = "/v1/collections?network=ETHEREUM";
    let polygon_page = "/v1/collections?network=MATIC";
    let combined_page = "/v1/collections";

    mirrors::collections::upsert(
        pool,
        super::graph::Network::Matic,
        137,
        false,
        &[mirrors::collections::fixture(&polygon, "C", CREATOR, true)],
    )
    .await
    .unwrap();
    own_polygon(pool).await;
    for page in [ethereum_page, combined_page] {
        let (status, body) = get(app(), page).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{page}: {body}");
        assert_eq!(body["source"], "collections-index", "{page}: {body}");
    }
    let (status, body) = get(app(), polygon_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), [polygon]);

    // A pass for a different chain and a legacy pass with no chain cannot
    // serve while Ethereum's native catalogue is cold.
    for chain in [Some(11155111), None] {
        mirror_passes(pool, "ethereum", chain).await;
        let (status, body) = get(app(), ethereum_page).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["source"], "collections-index", "{body}");
    }
    mirror_passes(pool, "ethereum", Some(1)).await;
    let (status, body) = get(app(), ethereum_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(collection_contracts(&body).is_empty());

    mirrors::collections::upsert(
        pool,
        super::graph::Network::Ethereum,
        1,
        false,
        &[mirrors::collections::fixture(&ethereum, "C", CREATOR, true)],
    )
    .await
    .unwrap();
    mirror_passes(pool, "ethereum", Some(1)).await;
    let (status, body) = get(app(), ethereum_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), [ethereum]);
    let (status, body) = get(app(), combined_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), both);

    settings.market.indexes.collections_owned = vec![super::chain_walk::ChainNet::Matic];
    settings.eth_collections_subgraph_url = Some("http://127.0.0.1:9".into());
    let partial = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    let (status, body) = get(market_router(partial), combined_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), both);

    super::catalogue::owning::own(pool, "ethereum", 1, 101, 0).await;
    sqlx::query("DELETE FROM shop.mirror_state WHERE network = 'ethereum'")
        .execute(pool)
        .await
        .unwrap();
    let (status, body) = get(app(), combined_page).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), both);
    own.drop().await;
}

/// A read returns rows only of networks the gate checked: a network left by
/// an older configuration (no subgraph for it now) still has its mirror
/// pass bound to this node's chain checked, whether the index owns the
/// other network or a mirror serves it. A testnet reader never reads a
/// projection bound to Polygon mainnet.
#[tokio::test]
async fn the_catalogue_reads_only_networks_and_chains_it_checked() {
    let Some(own) = super::tests::support::OwnDb::create("collections-chains").await else {
        return;
    };
    let pool = own.pool.clone();
    let t = tag();
    let (polygon, ethereum) = (contract_of(&t, 1), contract_of(&t, 2));
    for (network, chain, contract) in [
        (super::graph::Network::Matic, 137, &polygon),
        (super::graph::Network::Ethereum, 1, &ethereum),
    ] {
        mirrors::collections::upsert(
            &pool,
            network,
            chain,
            false,
            &[mirrors::collections::fixture(contract, "C", CREATOR, true)],
        )
        .await
        .unwrap();
    }
    let mut both = vec![polygon.clone(), ethereum.clone()];
    both.sort();
    let state_with = |settings: Settings| {
        let state = Arc::new(super::MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        move || market_router(state.clone())
    };
    let only_polygon = Settings {
        eth_collections_subgraph_url: None,
        ..market_settings("http://127.0.0.1:9", "http://127.0.0.1:9", false)
    };

    // The index owns Polygon, the only network with a subgraph; Ethereum's
    // rows were left by an older configuration.
    own_polygon(&pool).await;
    let app = state_with(only_polygon.clone());
    mirror_passes(&pool, "ethereum", Some(11155111)).await;
    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-mirror");
    mirror_passes(&pool, "ethereum", Some(1)).await;
    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), both);

    // Nothing owned: an explicit read of the network without a subgraph,
    // beside Polygon's pass.
    sqlx::query("UPDATE shop.collection_projection SET owned_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    mirror_passes(&pool, "matic", Some(137)).await;
    mirror_passes(&pool, "ethereum", Some(11155111)).await;
    let (code, body) = get(app(), "/v1/collections?network=ETHEREUM").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    mirror_passes(&pool, "ethereum", Some(1)).await;
    let (code, body) = get(app(), "/v1/collections?network=ETHEREUM").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(collection_contracts(&body), vec![ethereum.clone()]);

    // Static Ethereum contracts and the Polygon catalogue share one page. An
    // Ethereum row retained in the database cannot enter the Polygon result.
    let (status, body) = get(app(), "/v1/contracts?network=MATIC").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["data"][0]["address"], polygon);
    let (status, body) = get(app(), "/v1/contracts?network=MATIC&skip=1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1);
    assert_eq!(body["data"], json!([]));

    // A testnet reader: Polygon owned again, its projection bound to 137.
    sqlx::query("UPDATE shop.collection_projection SET owned_at = timezone('UTC', now())")
        .execute(&pool)
        .await
        .unwrap();
    let amoy = state_with(Settings {
        eth_network: "sepolia".into(),
        ..market_settings("http://127.0.0.1:9", "http://127.0.0.1:9", false)
    });
    let (code, body) = get(amoy(), "/v1/collections?network=MATIC").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-index");
    own.drop().await;
}

/// The lambdas catalogue never stands in a subgraph for a network the index
/// owns: rewound, it answers the index's envelope; published beside an
/// Ethereum mirror with no pass, the mirror's; neither asks the graph. With
/// nothing owned and the mirrors refusing, the legacy graph path answers.
#[tokio::test]
async fn lambdas_never_read_a_subgraph_for_a_network_the_index_owns() {
    let (matic, eth) = (FakeGraph::new(), FakeGraph::new());
    let (matic_url, eth_url) = (
        serve_graph(matic.clone()).await,
        serve_graph(eth.clone()).await,
    );
    let Some(own) = super::tests::support::OwnDb::create("collections-lambdas").await else {
        return;
    };
    let pool = own.pool.clone();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&matic_url, &eth_url, false),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    let app = || super::router(state.clone());
    let routes = [
        "/lambdas/collections/wearables?textSearch=hat",
        "/lambdas/collections/emotes?textSearch=hat",
    ];
    let asked = || matic.requests.lock().unwrap().len() + eth.requests.lock().unwrap().len();

    own_polygon(&pool).await;
    mirror_passes(&pool, "ethereum", Some(1)).await;
    mirror_passes(&pool, "matic", Some(137)).await;
    sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    for route in routes {
        let (code, body) = get(app(), route).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{route}: {body}");
        assert_eq!(body["source"], "collections-index", "{route}");
    }
    assert_eq!(asked(), 0, "no graph read for an owned network");

    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_block = 100, folded_at = timezone('UTC', now()) \
         WHERE indexer = 'collections'",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM shop.mirror_state WHERE network = 'ethereum'")
        .execute(&pool)
        .await
        .unwrap();
    for route in routes {
        let (code, body) = get(app(), route).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{route}: {body}");
        assert_eq!(body["source"], "items-mirror", "{route}");
    }
    assert_eq!(
        asked(),
        0,
        "a healthy owned network is never replaced by the graph"
    );

    // Nothing owned, the mirrors refusing: the legacy graph path.
    sqlx::query("UPDATE shop.collection_projection SET owned_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let (code, body) = get(app(), routes[0]).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(asked() > 0, "the graph answered for the mirrors");
    own.drop().await;
}

#[tokio::test]
async fn a_pending_native_network_prevents_a_partial_graph_fallback() {
    let Some(own) = super::tests::support::OwnDb::create("catalogue-pending-lambdas").await else {
        return;
    };
    let up = FakeGraph::new();
    let eth_url = serve_graph(up.clone()).await;
    let mut settings = market_settings(&eth_url, &eth_url, false);
    settings.matic_collections_subgraph_url = None;
    settings.market.indexes.collections_enabled = true;
    settings.market.indexes.collections_owned = vec![super::chain_walk::ChainNet::Matic];

    seed_item_row(&own.pool, &contract_of(&tag(), 1), "0", CREATOR).await;
    mirror_passes(&own.pool, "matic", Some(137)).await;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    let (status, body) = get(
        super::router(state),
        "/lambdas/collections/wearables?textSearch=hat",
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "items-mirror", "{body}");
    assert!(up.requests.lock().unwrap().is_empty());
    own.drop().await;
}

/// A catalogue whose Polygon the collections index owns, published now at
/// block 100: one approved Polygon item, both mirrors' passes, local trades,
/// a MANA price, both subgraph readers on `up`, and the sales history
/// published with one primary sale of the item an hour ago.
async fn owned_polygon_market(up: &Arc<FakeGraph>) -> Option<(PgPool, SharedState, String)> {
    let pool = crate::db::scratch::isolated_pool(4).await?;
    let url = serve_graph(up.clone()).await;
    let mut settings = market_settings(&url, &url, true);
    settings.market.indexes.sales_enabled = true;
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    super::trade_events::tests::publish_cursors(&pool).await;
    let polygon = contract_of(&tag(), 1);
    seed_item_row(&pool, &polygon, "0", CREATOR).await;
    let sale = signal_sale(
        super::chain_walk::ChainNet::Matic,
        1,
        chrono::Utc::now().timestamp() - 3600,
        "store",
        &polygon,
        "0",
        "1000000000000000000",
    );
    publish_sales(&pool, &[sale]).await;
    // On sale in the store, so the trending rail has its row.
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved = true, search_is_store_minter = true, \
                price = 1000000000000000000",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) \
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO economy.price_snapshots (source, mana_usd, taken_at) VALUES ('coingecko', 0.25, timezone('UTC', now()))")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, \
                full_history, chain_id, folded_block, folded_at) \
         VALUES ('collections', 'matic', 1, 100, '0xabababababababababababababababababababababababababababababababab', true, 137, 100, timezone('UTC', now()))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collection_projection (network, owned_at, projected_through, pending, generation) \
         VALUES ('matic', timezone('UTC', now()), 100, 0, 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    Some((pool, state, polygon))
}

#[tokio::test]
async fn direct_collection_readers_answer_after_both_catalogues_publish() {
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    super::catalogue::owning::own(&pool, "ethereum", 1, 100, 0).await;
    let mut settings = state.settings.clone();
    settings.market.indexes.collections_enabled = true;
    settings.market.indexes.collections_owned = super::chain_walk::ChainNet::ALL.to_vec();
    let direct_readers = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    direct_readers
        .test_allow_loopback
        .store(true, Ordering::Relaxed);
    let jobs = crate::jobs::Jobs::new();
    let ctx = job_ctx(&jobs).await;
    for mirror in [mirrors::Mirror::Collections, mirrors::Mirror::Items] {
        mirrors::run_tick(&direct_readers, mirror, &ctx)
            .await
            .unwrap();
    }
    assert!(
        up.requests.lock().unwrap().is_empty(),
        "both mirrors skip owned networks"
    );
    for route in [
        format!("/v1/owners?contractAddress={polygon}&itemId=1"),
        "/v1/trendings".to_string(),
    ] {
        let (status, body) = get(market_router(direct_readers.clone()), &route).await;
        assert_eq!(status, StatusCode::OK, "{route}: {body}");
    }
    assert!(!up.requests.lock().unwrap().is_empty());
    drop(direct_readers);
    drop(state);
    pool.close().await;
}

/// The creators ranking is memoized under the sales history it ranked: a
/// warm ranking refuses once that history's publication is withdrawn, and a
/// replaced history (a new generation) is ranked again.
#[tokio::test]
async fn a_creators_ranking_follows_the_sales_history() {
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_market(&up).await else {
        return;
    };
    for i in 1..=10 {
        seed_item_row(&pool, &polygon, &i.to_string(), CREATOR).await;
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(&pool)
        .await
        .unwrap();
    let now_s = chrono::Utc::now().timestamp();
    let sales: Vec<_> = (2..=6)
        .map(|block| {
            signal_sale(
                super::chain_walk::ChainNet::Matic,
                block,
                now_s - 60,
                "store",
                &polygon,
                "1",
                "1000000000000000000",
            )
        })
        .collect();
    publish_sales(&pool, &sales).await;
    let creators = "/v3/catalog/creators?days=30";
    let ranked = |body: &Value| -> Vec<(String, i64)> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["id"].as_str().unwrap().to_string(),
                    c["sales"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let (status, body) = get(market_router(state.clone()), creators).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ranked(&body), [(CREATOR.to_string(), 6)], "{body}");

    // Withdrawn: the warm ranking refuses.
    sqlx::query("UPDATE shop.sale_publication SET published_at = NULL WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(market_router(state.clone()), creators).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "{body}"
    );

    // Replaced: four of the sales are gone, and the ranking is read again.
    sqlx::query(
        "DELETE FROM shop.sale_execution WHERE network = 'matic' AND block_number BETWEEN 3 AND 6",
    )
    .execute(&pool)
    .await
    .unwrap();
    publish_sales(&pool, &[]).await;
    let (status, body) = get(market_router(state.clone()), creators).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        ranked(&body).is_empty(),
        "two sales are below the floor: {body}"
    );
    drop(state);
    pool.close().await;
}

/// A ranking memoized from a later publication never answers an earlier
/// snapshot: the memo is filed under each network's published height, so a
/// snapshot that admits one sale ranks its own sales (below the floor) even
/// after a request on the advanced publication filled the memo with six. And
/// that late fill of the earlier snapshot never replaces the later ranking.
#[tokio::test]
async fn a_creators_ranking_never_reads_past_its_snapshots_publication() {
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_market(&up).await else {
        return;
    };
    for i in 1..=10 {
        seed_item_row(&pool, &polygon, &i.to_string(), CREATOR).await;
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET block_number = 1 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let mut early = super::items::priced_preflight(&state, None).await.unwrap();
    let published = super::trending_sales::published(&state, &mut early.tx)
        .await
        .unwrap();
    assert_eq!(published.sales(&mut early.tx, 30).await.unwrap().len(), 1);
    for block in 2..=6 {
        let sale = signal_sale(
            super::chain_walk::ChainNet::Matic,
            block,
            chrono::Utc::now().timestamp() - 60,
            "store",
            &polygon,
            "1",
            "1000000000000000000",
        );
        super::sale_fold::test_support::insert(&pool, &sale).await;
    }
    // The same generation, advanced: an append-only publication.
    sqlx::query("UPDATE shop.sale_publication SET block_number = 6 WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, warm) = get(market_router(state.clone()), "/v3/catalog/creators?days=30").await;
    assert_eq!(status, StatusCode::OK, "{warm}");
    assert_eq!(warm["data"][0]["sales"], 6, "{warm}");
    let mut held = Some(early);
    let ranked = super::shop::top_creators(
        &state,
        &mut held,
        None,
        Some(30),
        super::items::midnight_days_ago(30),
        super::shop::CreatorSales::Published(&published),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        ranked.is_empty(),
        "one sale in the snapshot's publication, below the floor: {ranked:?}"
    );
    drop(held);
    let (status, warm) = get(market_router(state.clone()), "/v3/catalog/creators?days=30").await;
    assert_eq!(status, StatusCode::OK, "{warm}");
    assert_eq!(
        warm["data"][0]["sales"], 6,
        "the later ranking stands: {warm}"
    );
    drop(state);
    pool.close().await;
}

/// [`owned_polygon_market`] with Ethereum's catalogue owned by the
/// collections index too: every network projection-owned, as on mainnet, so
/// a creators ranking is shared ([`super::shop::top_creators`]).
async fn owned_market(up: &Arc<FakeGraph>) -> Option<(PgPool, SharedState, String)> {
    let (pool, state, polygon) = owned_polygon_market(up).await?;
    super::catalogue::owning::own(&pool, "ethereum", 1, 100, 0).await;
    Some((pool, state, polygon))
}

/// [`owned_market`] with one creator more than the creators route's largest
/// page, each of ten approved Polygon items on a collection of its own:
/// creator `n` sold its item `0` five times a minute ago for `n + 1` MANA
/// each, so the creators rank by `n`, highest first. Returns them in that
/// order with their collections.
async fn ranked_creators_market(
    up: &Arc<FakeGraph>,
) -> Option<(PgPool, SharedState, Vec<(String, String)>)> {
    let (pool, state, _) = owned_market(up).await?;
    let t = tag();
    let now_s = chrono::Utc::now().timestamp();
    let mut creators = Vec::new();
    for n in 0..=super::shop::TOP_CREATORS_MAX_LIMIT {
        let creator = format!("0x{:040x}", 0xc000 + n);
        let contract = contract_of(&t, u8::try_from(n).unwrap());
        for item in 0..10 {
            seed_item_row(&pool, &contract, &item.to_string(), &creator).await;
        }
        let price = format!("{}000000000000000000", n + 1);
        for k in 0..5 {
            // All in block 2, within the publication, each its own log.
            let log = i32::try_from(n * 5 + k).unwrap();
            let mut sale = signal_sale(
                super::chain_walk::ChainNet::Matic,
                2,
                now_s - 60,
                "store",
                &contract,
                "0",
                &price,
            );
            sale.log = log;
            sale.token_id = Some(format!("2{log:03}"));
            super::sale_fold::test_support::insert(&pool, &sale).await;
        }
        creators.push((creator, contract));
    }
    sqlx::query("UPDATE shop.items SET search_is_collection_approved = true")
        .execute(&pool)
        .await
        .unwrap();
    creators.reverse();
    Some((pool, state, creators))
}

/// Compare the native home rail to the original signal-row tally, including a
/// catalogue publication that removes the leader without changing a sale.
#[tokio::test]
async fn creators_ranking_matches_signal_rows_after_a_catalogue_only_change() {
    let up = FakeGraph::new();
    let Some((pool, state, creators)) = ranked_creators_market(&up).await else {
        return;
    };
    let (leader, contract) = &creators[0];
    // All five sales are of item 0. Only its ten unsold siblings count
    // towards the catalogue floor. Approval does not filter the sales.
    seed_item_row(&pool, contract, "10", leader).await;
    sqlx::query("UPDATE shop.items SET search_is_collection_approved=(item_id <> 0) WHERE network='matic' AND contract_address=$1")
        .bind(contract)
        .execute(&pool)
        .await
        .unwrap();
    for withdraw in [false, true] {
        if withdraw {
            let mut tx = pool.begin().await.unwrap();
            let changed = sqlx::query("UPDATE shop.items SET search_is_collection_approved=false WHERE network='matic' AND contract_address=$1 AND item_id=1")
                .bind(contract).execute(&mut *tx).await.unwrap();
            assert_eq!(changed.rows_affected(), 1);
            sqlx::query("UPDATE shop.collection_projection SET generation=generation+1 WHERE network='matic'")
                .execute(&mut *tx).await.unwrap();
            super::creator_rail::publish(
                &mut tx,
                super::chain_walk::ChainNet::Matic,
                super::creator_rail::Writer::Catalogue,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        }
        if !withdraw {
            // Start the two writers on both networks together. All four must
            // attest their own publication before the route can use the page.
            let both = |net| {
                [
                    (net, super::creator_rail::Writer::Sales),
                    (net, super::creator_rail::Writer::Catalogue),
                ]
            };
            futures::future::try_join_all(
                super::chain_walk::ChainNet::ALL
                    .into_iter()
                    .flat_map(both)
                    .map(|(net, writer)| {
                        let pool = &pool;
                        async move {
                            let mut tx = pool.begin().await?;
                            super::creator_rail::publish(&mut tx, net, writer).await?;
                            tx.commit().await
                        }
                    }),
            )
            .await
            .unwrap();
        }
        let from = super::items::midnight_days_ago(30);
        let mut read = super::items::priced_preflight(&state, None).await.unwrap();
        let published = super::trending_sales::published(&state, &mut read.tx)
            .await
            .unwrap();
        let signals = published.sales_since(&mut read.tx, from).await.unwrap();
        let expected = super::shop::top_creators(
            &state,
            &mut Some(read),
            Some(30),
            Some(30),
            from,
            super::shop::CreatorSales::Fetched(&signals),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(expected.len(), 30);
        assert_eq!(expected.iter().any(|row| row.id == *leader), !withdraw);
        if withdraw {
            assert_eq!(expected[29].id, creators[30].0);
        } else {
            assert_eq!(expected[0].id, *leader);
            assert_eq!((expected[0].sales, expected[0].items), (5, 10));
        }
        let before = creators_window_reads();
        let (status, body) = get(
            market_router(state.clone()),
            "/v3/catalog/creators?first=30&days=30",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            creators_window_reads(),
            before,
            "the admitted standings served the page"
        );
        assert_eq!(body["data"], serde_json::to_value(expected).unwrap());
    }
    drop(state);
    pool.close().await;
}

#[tokio::test]
async fn creator_rail_tracks_rotation_bootstrap_midnight_and_handback() {
    use super::chain_walk::ChainNet;
    use super::creator_rail::{self, Writer};
    let Some((pool, state, creators)) = ranked_creators_market(&FakeGraph::new()).await else {
        return;
    };
    let from = super::items::midnight_days_ago(30);
    async fn covered(pool: &PgPool, from: i64) -> bool {
        creator_rail::coverage(&mut pool.acquire().await.unwrap(), from)
            .await
            .unwrap()
            .0
    }
    assert!(!covered(&pool, from).await);
    // One leader sale is exactly at tomorrow's cutoff, and drops out then.
    sqlx::query("UPDATE shop.sale_execution SET block_time=$1 WHERE network='matic' AND block_number=2 AND log_index=300")
        .bind(from+86400).execute(&pool).await.unwrap();
    for net in ChainNet::ALL {
        for writer in [Writer::Sales, Writer::Catalogue] {
            let mut tx = pool.begin().await.unwrap();
            creator_rail::publish(&mut tx, net, writer).await.unwrap();
            tx.commit().await.unwrap();
        }
    }
    for (start, expected) in [(from, &creators[0].0), (from + 86400, &creators[1].0)] {
        assert!(covered(&pool, start).await);
        assert_eq!(
            &creator_rail::page(&mut pool.acquire().await.unwrap(), start, 1)
                .await
                .unwrap()[0]
                .id,
            expected
        );
    }
    assert!(!covered(&pool, from + 2 * 86400).await);
    // Reuse yesterday's approved roster during rollover, then independently
    // rebuild it from items and compare both complete network contributions.
    {
        let mut tx = pool.begin().await.unwrap();
        let tomorrow = from + 86400;
        let rows = "SELECT coalesce(jsonb_agg(to_jsonb(p) ORDER BY window_start,creator),'[]')
            FROM shop.creator_rail_part p WHERE network='matic' AND window_start >= $1";
        let mut results = Vec::<Value>::new();
        for previous in [Some(from), None] {
            creator_rail::build_parts(&mut tx, ChainNet::Matic, 100, tomorrow, 50_000, previous)
                .await
                .unwrap();
            results.push(
                sqlx::query_scalar(rows)
                    .bind(tomorrow)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap(),
            );
        }
        assert!(!results[0].as_array().unwrap().is_empty());
        assert_eq!(results[0], results[1]);
        tx.rollback().await.unwrap();
    }

    // The Rust tally parses the price's text as u128. A numerically equal
    // decimal representation still changes the contribution to zero.
    let before: String = sqlx::query_scalar("SELECT volume::text FROM shop.creator_rail_part WHERE network='matic' AND window_start=$1 AND creator=$2")
        .bind(from).bind(&creators[0].0).fetch_one(&pool).await.unwrap();
    let amount: String = sqlx::query_scalar("UPDATE shop.sale_asset SET price=price*1.0 WHERE network='matic' AND block_number=2 AND log_index=300 RETURNING trunc(price)::text")
        .fetch_one(&pool).await.unwrap();
    assert!(!covered(&pool, from).await);
    for (correction, expected) in [
        (
            false,
            before.parse::<u128>().unwrap() - amount.parse::<u128>().unwrap(),
        ),
        (true, before.parse::<u128>().unwrap()),
    ] {
        if correction {
            sqlx::query("UPDATE shop.sale_asset SET price=trunc(price) WHERE network='matic' AND block_number=2 AND log_index=300")
                .execute(&pool).await.unwrap();
        }
        let (status, body) = get(
            market_router(state.clone()),
            "/v3/catalog/creators?first=60&days=30",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let leader = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == creators[0].0)
            .unwrap();
        assert_eq!(
            leader["volumeWei"],
            expected.to_string(),
            "fallback memo observes the correction"
        );
    }
    sqlx::query("UPDATE shop.sale_asset SET price=price*1.0 WHERE network='matic' AND block_number=2 AND log_index=300")
        .execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Sales)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let after: String=sqlx::query_scalar("SELECT volume::text FROM shop.creator_rail_part WHERE network='matic' AND window_start=$1 AND creator=$2")
        .bind(from).bind(&creators[0].0).fetch_one(&pool).await.unwrap();
    assert_eq!(
        before.parse::<u128>().unwrap() - amount.parse::<u128>().unwrap(),
        after.parse::<u128>().unwrap()
    );
    // Simulate an older writer rotating a marker, then the native publisher certifying it.
    sqlx::query(
        "UPDATE shop.sale_publication SET generation=gen_random_uuid() WHERE network='matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(!covered(&pool, from).await);
    let mut tx = pool.begin().await.unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Sales)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(covered(&pool, from).await);
    sqlx::query("TRUNCATE shop.sale_asset")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!covered(&pool, from).await);
    let mut tx = pool.begin().await.unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Sales)
        .await
        .unwrap();
    creator_rail::publish(&mut tx, ChainNet::Ethereum, Writer::Sales)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(covered(&pool, from).await);
    assert!(
        creator_rail::page(&mut pool.acquire().await.unwrap(), from, 30)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        super::collections_projection::hand_back(&pool, ChainNet::Matic)
            .await
            .unwrap()
    );
    assert!(!covered(&pool, from).await);
    drop(state);
    pool.close().await;
}

#[tokio::test]
async fn creator_rail_failure_preserves_source_markers_and_exact_http_tally() {
    use super::{
        chain_walk::ChainNet,
        creator_rail::{self, Writer},
    };
    let Some((pool, state, creators)) = ranked_creators_market(&FakeGraph::new()).await else {
        return;
    };
    let from = super::items::midnight_days_ago(30);
    let uri = "/v3/catalog/creators?first=30&days=30";
    let (status, reference) = get(market_router(state.clone()), uri).await;
    assert_eq!(status, StatusCode::OK);
    let publish = async |net, writer| {
        let mut tx = pool.begin().await.unwrap();
        creator_rail::publish(&mut tx, net, writer).await.unwrap();
        tx.commit().await.unwrap();
    };
    for net in ChainNet::ALL {
        publish(net, Writer::Sales).await;
        publish(net, Writer::Catalogue).await;
    }
    let covered = async || {
        creator_rail::coverage(&mut pool.acquire().await.unwrap(), from)
            .await
            .unwrap()
            .0
    };
    assert!(covered().await);

    // Every repair must invalidate the route on its own, before another
    // publication. These rows do not belong to a creator in the ranked page.
    for (net, change) in [
        (ChainNet::Ethereum, "INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,amount,detail)
            VALUES ('ethereum',2,901,1,'issue_v1','repair','repair',1,1,'one')"),
        (ChainNet::Ethereum, "UPDATE shop.nft_event SET detail='two' WHERE network='ethereum' AND log_index=901"),
        (ChainNet::Matic, "UPDATE shop.collections SET urn=urn||':repair' WHERE network='matic'"),
    ] {
        assert!(sqlx::query(change).execute(&pool).await.unwrap().rows_affected()>0);
        assert!(!covered().await);
        let before = creators_window_reads();
        let (status, fallback) = get(market_router(state.clone()), uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fallback, reference);
        assert!(creators_window_reads()>before);
        publish(net, Writer::Catalogue).await;
        assert!(covered().await);
    }

    // A competing writer can also hold the attestation itself. The timed-out
    // build and its invalidation must let the primary marker advance anyway.
    let mut blocker = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT network FROM shop.creator_rail_publication WHERE network='matic' FOR UPDATE",
    )
    .fetch_one(&mut *blocker)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout='100ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let changed: uuid::Uuid = sqlx::query_scalar(
        "UPDATE shop.sale_publication SET generation=gen_random_uuid()
        WHERE network='matic' RETURNING generation",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Sales)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(!covered().await);
    assert_eq!(
        sqlx::query_scalar::<_, uuid::Uuid>(
            "SELECT generation FROM shop.sale_publication WHERE network='matic'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        changed
    );
    blocker.rollback().await.unwrap();
    publish(ChainNet::Matic, Writer::Sales).await;
    assert!(covered().await);

    // Reject the final attestation after the build has already updated parts.
    sqlx::raw_sql("CREATE FUNCTION shop.reject_test_attestation() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'injected derived write failure'; END $$;
        CREATE TRIGGER reject_test_attestation BEFORE UPDATE ON shop.creator_rail_publication
        FOR EACH ROW WHEN (NEW.window_start IS NOT NULL) EXECUTE FUNCTION shop.reject_test_attestation()")
        .execute(&pool).await.unwrap();
    let part = "SELECT volume::text FROM shop.creator_rail_part WHERE network='matic' AND window_start=$1 AND creator=$2";
    let before_part: String = sqlx::query_scalar(part)
        .bind(from)
        .bind(&creators[0].0)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE shop.sale_asset SET price=1 WHERE network='matic' AND block_number=2 AND log_index=300")
        .execute(&mut *tx).await.unwrap();
    let rotated: uuid::Uuid = sqlx::query_scalar(
        "UPDATE shop.sale_publication SET generation=gen_random_uuid()
        WHERE network='matic' RETURNING generation",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Sales)
        .await
        .unwrap();
    let advanced: i64 = sqlx::query_scalar(
        "UPDATE shop.collection_projection SET generation=generation+1
        WHERE network='matic' RETURNING generation",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    creator_rail::publish(&mut tx, ChainNet::Matic, Writer::Catalogue)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let markers: (uuid::Uuid, i64, Option<i64>) = sqlx::query_as(
        "SELECT s.generation,k.generation,p.window_start
        FROM shop.sale_publication s JOIN shop.collection_projection k USING(network)
        JOIN shop.creator_rail_publication p USING(network) WHERE s.network='matic'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(markers, (rotated, advanced, None));
    let after_part: String = sqlx::query_scalar(part)
        .bind(from)
        .bind(&creators[0].0)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(after_part, before_part);
    let (status, corrected) = get(market_router(state.clone()), uri).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(corrected["data"], reference["data"]);

    // The failed coverage SELECT poisons only its savepoint. There is no
    // trusted witness key, so each request tallies again on its admitted read.
    sqlx::query("ALTER TABLE shop.creator_rail_publication RENAME TO inaccessible_test_rail")
        .execute(&pool)
        .await
        .unwrap();
    publish(ChainNet::Matic, Writer::Sales).await;
    for _ in 0..2 {
        let before = creators_window_reads();
        let (status, fallback) = get(market_router(state.clone()), uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fallback, corrected);
        assert!(creators_window_reads() > before);
    }
}

#[tokio::test]
async fn creator_rail_bulk_witnesses_mark_networks_in_order_and_skip_unrelated_updates() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let mut c = pool.acquire().await.unwrap();
    sqlx::raw_sql(
        "CREATE TEMP TABLE observed_mark(seq bigserial, network text);
        CREATE FUNCTION pg_temp.observe_mark() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN INSERT INTO observed_mark(network) VALUES (NEW.network); RETURN NULL; END $$;
        CREATE TRIGGER observe_test_mark AFTER INSERT OR UPDATE ON shop.creator_rail_change
            FOR EACH ROW EXECUTE FUNCTION pg_temp.observe_mark()",
    )
    .execute(&mut *c)
    .await
    .unwrap();
    let observe = async |c: &mut sqlx::PgConnection, statement: &'static str| {
        sqlx::query("DELETE FROM observed_mark")
            .execute(&mut *c)
            .await
            .unwrap();
        sqlx::raw_sql(statement).execute(&mut *c).await.unwrap();
        sqlx::query_scalar::<_, String>("SELECT network FROM observed_mark ORDER BY seq")
            .fetch_all(c)
            .await
            .unwrap()
    };
    let both = ["ethereum", "matic"];
    let rows = "INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id,amount,detail)
            VALUES ('matic',2,901,1,'issue_v1','repair','repair',1,1,'one'),
                   ('ethereum',2,901,1,'issue_v1','repair','repair',1,1,'one')";
    assert_eq!(observe(&mut c, rows).await, both);
    assert_eq!(
        observe(&mut c, "UPDATE shop.nft_event SET detail='two'").await,
        both
    );
    assert!(
        observe(&mut c, "UPDATE shop.nft_event SET block_time=3")
            .await
            .is_empty()
    );
    assert_eq!(
        observe(
            &mut c,
            "UPDATE shop.nft_event SET kind='transfer' WHERE network='matic'"
        )
        .await,
        ["matic"]
    );
    assert_eq!(
        observe(&mut c, "DELETE FROM shop.nft_event").await,
        ["ethereum"]
    );
}

#[tokio::test]
async fn creator_rail_catalogue_and_sales_witness_ranges_do_not_collide() {
    let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
        return;
    };
    let mut catalogue = pool.begin().await.unwrap();
    let slot: i32 = sqlx::query_scalar("SELECT pg_backend_pid()%32")
        .fetch_one(&mut *catalogue)
        .await
        .unwrap();
    let mut sales = pool.begin().await.unwrap();
    // Model a sales backend with the same PID modulo 32. Keep its witness
    // locked while the catalogue writer holds its own transaction open.
    sqlx::query("INSERT INTO shop.creator_rail_change(network,slot,changed)
        VALUES ('ethereum',$1,pg_current_xact_id()) ON CONFLICT(network,slot) DO UPDATE SET changed=excluded.changed")
        .bind(slot).execute(&mut *sales).await.unwrap();
    sqlx::query("SET LOCAL lock_timeout='500ms'")
        .execute(&mut *catalogue)
        .await
        .unwrap();
    sqlx::query("INSERT INTO shop.collections(network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,minters,created_at,updated_at,reviewed_at,mirrored_at)
        VALUES ('ethereum','c',1,'c','a','a','urn:c',true,true,false,'{}',1,1,1,now())")
        .execute(&mut *catalogue).await.unwrap();
    let marked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM shop.creator_rail_change
        WHERE network='ethereum' AND slot=$1 AND changed=pg_current_xact_id())",
    )
    .bind(64 + slot)
    .fetch_one(&mut *catalogue)
    .await
    .unwrap();
    assert!(marked);
    catalogue.commit().await.unwrap();
    sales.commit().await.unwrap();
    pool.close().await;
}

#[tokio::test]
async fn creator_rail_combines_networks_before_floors_and_clamps_only_the_display_sum() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    sqlx::raw_sql("INSERT INTO shop.creator_rail_part(network,window_start,creator,volume,sales,items,collections)
        VALUES('ethereum',0,'c',340282366920938463463374607431768211455,2,5,1),('matic',0,'c',10,3,5,1)").execute(&pool).await.unwrap();
    let mut c = pool.acquire().await.unwrap();
    let page = super::creator_rail::page(&mut c, 0, 30).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(
        (page[0].sales, page[0].items, page[0].collections),
        (5, 10, 2)
    );
    assert_eq!(page[0].volume_wei, u128::MAX.to_string());
    sqlx::query("UPDATE shop.creator_rail_part SET volume=1 WHERE network='ethereum'")
        .execute(&mut *c)
        .await
        .unwrap();
    assert_eq!(
        super::creator_rail::page(&mut c, 0, 30).await.unwrap()[0].volume_wei,
        "11"
    );
    sqlx::query("DELETE FROM shop.creator_rail_part WHERE network='matic'")
        .execute(&mut *c)
        .await
        .unwrap();
    assert!(
        super::creator_rail::page(&mut c, 0, 30)
            .await
            .unwrap()
            .is_empty()
    );
}

/// The creators ranking's window reads on this test's thread.
fn creators_window_reads() -> usize {
    super::shop::CREATORS_WINDOW_READS.with(std::cell::Cell::get)
}

/// `/v3/catalog/creators?days=30&first={first}`'s creators, in order.
async fn creators_page(state: &SharedState, first: usize) -> Vec<String> {
    let uri = format!("/v3/catalog/creators?days=30&first={first}");
    let (status, body) = get(market_router(state.clone()), &uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect()
}

/// Creators rankings that differ only in `first` share one ranking: one read
/// of the window answers every page size, each a prefix of the route's
/// largest page, which the ranking keeps whole.
#[tokio::test]
async fn creators_rankings_that_differ_in_first_share_one_read() {
    let up = FakeGraph::new();
    let Some((pool, state, creators)) = ranked_creators_market(&up).await else {
        return;
    };
    let ids: Vec<String> = creators.into_iter().map(|(id, _)| id).collect();
    let before = creators_window_reads();
    assert_eq!(creators_page(&state, 10).await, ids[..10]);
    assert_eq!(
        creators_page(&state, 60).await,
        ids[..60],
        "the largest page, whole"
    );
    assert_eq!(creators_page(&state, 1).await, ids[..1]);
    assert_eq!(creators_window_reads() - before, 1, "one window read");
    drop(state);
    pool.close().await;
}

/// Concurrent cold requests with different `first` join one fill: while the
/// first to miss waits on its window read, none of them answers, and then
/// all of them answer from that one read.
#[tokio::test]
async fn concurrent_cold_creators_requests_read_the_window_once() {
    let up = FakeGraph::new();
    let Some((pool, state, creators)) = ranked_creators_market(&up).await else {
        return;
    };
    let ids: Vec<String> = creators.into_iter().map(|(id, _)| id).collect();
    let before = creators_window_reads();
    let lock = hold_sales_reads(&pool).await;
    let requests: Vec<_> = [5, 10, 15, 20, 30, 40, 50, 60]
        .into_iter()
        .map(|first| {
            let state = state.clone();
            (
                first,
                tokio::spawn(async move { creators_page(&state, first).await }),
            )
        })
        .collect();
    until_a_sales_read_waits(&pool).await;
    assert!(
        requests.iter().all(|(_, request)| !request.is_finished()),
        "no request answers before the window is read"
    );
    lock.rollback().await.unwrap();
    for (first, request) in requests {
        assert_eq!(request.await.unwrap(), ids[..first], "first={first}");
    }
    assert_eq!(creators_window_reads() - before, 1, "one window read");
    drop(state);
    pool.close().await;
}

/// A catalogue the mirrors serve is ranked per request. A mirror commits its
/// pages one by one under a copy that names only its completed passes, so a
/// page committed between two requests leaves the copy unchanged. With
/// Polygon handed back to the mirrors, a page that gives the leader's items
/// to another creator is ranked by the next request, whatever its `first`.
#[tokio::test]
async fn a_mirror_served_creators_ranking_is_ranked_per_request() {
    let up = FakeGraph::new();
    let Some((pool, state, creators)) = ranked_creators_market(&up).await else {
        return;
    };
    sqlx::query("DELETE FROM shop.collection_projection WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (leader, contract) = creators[0].clone();
    let before = creators_window_reads();
    assert_eq!(creators_page(&state, 10).await[0], leader);
    let heir = "0x00000000000000000000000000000000000000c2";
    let page: Vec<Value> = (0..10)
        .map(|id| {
            let mut item =
                mirrors::items::fixture(&contract, &id.to_string(), "wearable_v2", "Hat");
            item["creator"] = json!(heir);
            item
        })
        .collect();
    assert_eq!(
        mirrors::items::upsert(&pool, super::graph::Network::Matic, 137, false, &page)
            .await
            .unwrap(),
        10
    );
    assert_eq!(creators_page(&state, 10).await[0], heir, "the same first");
    assert_eq!(creators_page(&state, 30).await[0], heir);
    assert_eq!(creators_window_reads() - before, 3, "a read per request");
    drop(state);
    pool.close().await;
}

/// A projection that republishes the catalogue gives a new copy: the
/// leader's items move to another creator in the transaction that raises
/// Polygon's projection generation at the same height, as a same-height
/// repair does, and the next request ranks the new attribution.
#[tokio::test]
async fn a_catalogue_republish_is_a_new_creators_copy() {
    let up = FakeGraph::new();
    let Some((pool, state, creators)) = ranked_creators_market(&up).await else {
        return;
    };
    let (leader, contract) = creators[0].clone();
    let before = creators_window_reads();
    assert_eq!(creators_page(&state, 10).await[0], leader);
    let heir = "0x00000000000000000000000000000000000000c2";
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE shop.items SET creator = $1 WHERE network = 'matic' AND contract_address = $2",
    )
    .bind(heir)
    .bind(&contract)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.collection_projection SET generation = generation + 1 WHERE network = 'matic'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(creators_page(&state, 10).await[0], heir);
    assert_eq!(creators_window_reads() - before, 2, "the new copy is read");
    drop(state);
    pool.close().await;
}

/// Sets Polygon's sales publication to expire `secs` from now, and returns
/// a transaction holding `table` under an exclusive lock with its backend.
async fn expiring_publication_and_lock(
    pool: &PgPool,
    secs: i64,
    table: &str,
) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    sqlx::query(
        "UPDATE shop.sale_publication \
         SET published_at = timezone('UTC', clock_timestamp()) - interval '30 minutes' + make_interval(secs => $1) \
         WHERE network = 'matic'",
    )
    .bind(secs as f64)
    .execute(pool)
    .await
    .unwrap();
    let mut lock = pool.begin().await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE"
    )))
    .execute(&mut *lock)
    .await
    .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *lock)
        .await
        .unwrap();
    (lock, pid)
}

/// The query a request blocked on `holder`'s lock is running.
async fn blocked_query(pool: &PgPool, holder: i32) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let query: Option<String> = sqlx::query_scalar(
                "SELECT query FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)) LIMIT 1",
            )
            .bind(holder)
            .fetch_optional(pool)
            .await
            .unwrap();
            if let Some(query) = query {
                break query;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a request waits on the lock")
}

/// A ranking answers only while the sales history its snapshot took is
/// published: a warm creators request whose publication expires while it
/// waits answers `503 sales-index`, and so does a trending page, the
/// `/v1/trendings` rail or a suggested floor whose listing read, after the
/// signal read, waits past the deadline.
#[tokio::test]
async fn a_trending_answer_refuses_once_its_publication_expires() {
    let up = FakeGraph::new();
    let Some((pool, state, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let creators = "/v3/catalog/creators?days=30";
    let (status, body) = get(market_router(state.clone()), creators).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let refused = |(status, body): (StatusCode, Value)| {
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
            "{body}"
        );
    };

    // Warm: the request waits on the publication's own read.
    let (lock, pid) = expiring_publication_and_lock(&pool, 2, "shop.sale_publication").await;
    let call = tokio::spawn(get(market_router(state.clone()), creators));
    blocked_query(&pool, pid).await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    lock.rollback().await.unwrap();
    refused(call.await.unwrap());
    refused(get(market_router(state.clone()), creators).await);

    // After the signal: each page's listing read waits.
    for page in [
        "/v3/catalog/trending?first=3",
        "/v1/trendings",
        "/v3/catalog/suggested?first=2",
    ] {
        super::sale_fold::test_support::publish(&pool, super::chain_walk::ChainNet::Matic, 100)
            .await;
        let (status, body) = get(market_router(state.clone()), page).await;
        assert_eq!(status, StatusCode::OK, "{page}: {body}");
        let (lock, pid) = expiring_publication_and_lock(&pool, 2, "shop.trades").await;
        let call = tokio::spawn(get(market_router(state.clone()), page));
        let query = blocked_query(&pool, pid).await;
        assert!(
            !query.contains("sale_publication") && !query.contains("sale_execution"),
            "{page}: {query}"
        );
        tokio::time::sleep(Duration::from_millis(2100)).await;
        lock.rollback().await.unwrap();
        refused(call.await.unwrap());
    }
    drop(state);
    pool.close().await;
}

/// Where the node serves the mainnet sales index the trending readers take
/// the published sales history; elsewhere (the index off, or a testnet) they
/// keep the collections subgraphs' `sales`, which need both readers, as
/// before. The history holds two sales of the item, a store sale and a
/// trade's primary sale, which no subgraph indexed. Both subgraph readers
/// (on one fake) answer the same three sales; the Ethereum reader's count
/// for its own network's item at that address, not the Polygon one, so the
/// Polygon item has three, and `trendingSales` says which signal answered.
#[tokio::test]
async fn the_trending_signal_is_native_only_where_the_sales_index_serves() {
    let up = FakeGraph::new();
    let Some((pool, native, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    let now_s = chrono::Utc::now().timestamp();
    let mut trade = signal_sale(
        super::chain_walk::ChainNet::Matic,
        2,
        now_s - 1800,
        "trade",
        &polygon,
        "0",
        "1000000000000000000",
    );
    trade.kind = "mint";
    append_sales(&pool, super::chain_walk::ChainNet::Matic, &[trade], 100).await;
    up.set(
        "sales",
        (1..=3)
            .map(|i| {
                json!({
                    "id": format!("sale-{i}"), "searchItemId": "0", "searchContractAddress": polygon,
                    "price": "1000000000000000000", "timestamp": (now_s - 60 * i).to_string(),
                    "type": "mint", "seller": CREATOR, "buyer": WALLET_A,
                    "item": { "id": format!("{polygon}-0"), "creator": CREATOR }
                })
            })
            .collect(),
    );
    let sales_asked = || {
        up.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|entity| entity.as_str() == "sales")
            .count()
    };
    let over = |settings: Settings| {
        let state = Arc::new(super::MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ));
        state.test_allow_loopback.store(true, Ordering::Relaxed);
        state
    };
    let trending_sales = |body: &Value| body["data"][0]["trendingSales"].as_i64();
    let routes = [
        "/v1/trendings",
        "/v3/catalog/trending?first=3",
        "/v3/catalog/creators",
        "/v3/catalog/suggested?first=2",
        "/v3/catalog/suggest?search=item",
    ];

    // A walking mainnet node: the history, no subgraph call.
    for uri in routes {
        let (status, body) = get(market_router(native.clone()), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    let (_, body) = get(market_router(native.clone()), routes[1]).await;
    assert_eq!(trending_sales(&body), Some(2), "{body}");
    assert_eq!(sales_asked(), 0);

    // The sales index off: the subgraph reader, on every route.
    let mut off = native.settings.clone();
    off.market.indexes.sales_enabled = false;
    let off = over(off);
    for uri in routes {
        let (status, body) = get(market_router(off.clone()), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    }
    let (_, body) = get(market_router(off.clone()), routes[1]).await;
    assert_eq!(trending_sales(&body), Some(3), "{body}");
    let (_, body) = get(market_router(off.clone()), routes[0]).await;
    assert_eq!(body["data"][0]["id"], format!("{polygon}-0"), "{body}");
    assert!(sales_asked() > 0);

    // A testnet with the index on: still the subgraph reader's signal.
    let mut sepolia = native.settings.clone();
    sepolia.eth_network = "sepolia".into();
    assert!(!super::trending_sales::native(&over(sepolia)));

    // Without the index and with a subgraph unset, the routes refuse as before.
    let mut unset = off.settings.clone();
    unset.matic_collections_subgraph_url = None;
    let unset = over(unset);
    for uri in [routes[0], routes[1], routes[3]] {
        let (status, body) = get(market_router(unset.clone()), uri).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(
            body["source"], "collections-subgraph:matic",
            "{uri}: {body}"
        );
    }
    // The creators route's own refusal for its reader, as before.
    let (status, body) = get(market_router(unset.clone()), routes[2]).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["message"], "upstream reader unavailable", "{body}");
    let (status, body) = get(market_router(unset.clone()), routes[4]).await;
    assert_eq!(status, StatusCode::OK, "the tiebreak drops: {body}");
    drop((native, off, unset));
    pool.close().await;
}

/// Appends `sales` to `net`'s published history and advances its publication
/// to `through` as an append-only pass does: the input cursors and the
/// publication's block move, and its generation stays.
async fn append_sales(
    pool: &PgPool,
    net: super::chain_walk::ChainNet,
    sales: &[super::sale_fold::test_support::Sale],
    through: i64,
) {
    for sale in sales {
        assert!(sale.block <= through);
        super::sale_fold::test_support::insert(pool, sale).await;
    }
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = greatest(last_block, $2), folded_block = $2, \
             sale_verified_through = $2 \
         WHERE network = $1 AND indexer IN ('nft', 'sales', 'trade_events')",
    )
    .bind(net.db_name())
    .bind(through)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET block_number = $2 WHERE network = $1")
        .bind(net.db_name())
        .bind(through)
        .execute(pool)
        .await
        .unwrap();
}

/// The suggest tiebreak counts exactly what its own snapshot's SQL sees, and
/// nothing is carried between requests. An older snapshot stays open while
/// two things change:
/// - a Polygon sale is appended, with the same generation;
/// - an items pass adds the item an Ethereum v1 resale's Issue names, so the
///   resale (a token ID, no item ID) becomes attributable.
/// A newer request counts both, as its own read of the rows does. The older
/// one counts neither, as its own read does.
#[tokio::test]
async fn an_older_snapshot_counts_exactly_what_its_sql_sees() {
    use super::chain_walk::ChainNet;
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    let from = super::items::midnight_days_ago(super::search::COLLECTION_SALES_WINDOW_DAYS);
    let price = "1000000000000000000";
    let now_s = chrono::Utc::now().timestamp();
    let vintage = "0x00000000000000000000000000000000000000e1";
    let urn = "urn:decentraland:ethereum:collections-v1:vintage";
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, \
             is_completed, is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('ethereum', $1, 1, 'Vintage', $2, $2, $3, true, true, false, ARRAY[]::text[], 1, 1, 1, \
             timezone('UTC', now()))",
    )
    .bind(vintage)
    .bind(CREATOR)
    .bind(urn)
    .execute(&pool)
    .await
    .unwrap();
    let item_sql = "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, \
             creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, \
             search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('ethereum', $1, $2, 1, 'wearable_v1', $3, $4, 'rare', 1, 100, 99, 1, 'https://img/x', 'item', \
             'hat', ARRAY['BaseMale'], true, 1, 1, 1, timezone('UTC', now()))";
    sqlx::query(item_sql)
        .bind(vintage)
        .bind(8_i64)
        .bind(format!("{urn}:cap"))
        .bind(CREATOR)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, to_address, amount, detail) \
         VALUES ('ethereum', 1, 1, 1, 'issue_v1', $1, $1, 1, $2, 1, 'hat')",
    )
    .bind(vintage)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    let mut resale = signal_sale(
        ChainNet::Ethereum,
        5,
        now_s - 30,
        "order",
        vintage,
        "0",
        price,
    );
    resale.item_id = None;
    resale.token_id = Some("1".into());
    append_sales(&pool, ChainNet::Ethereum, &[resale], 120).await;

    let count = |sales: &[super::trending_sales::SignalSale], contract: &str| {
        i64::try_from(
            sales
                .iter()
                .filter(|s| s.contract_address == contract)
                .count(),
        )
        .unwrap()
    };
    let mut older = super::items::priced_preflight(&state, None).await.unwrap();
    let old_pub = super::trending_sales::published(&state, &mut older.tx)
        .await
        .unwrap();

    let added = signal_sale(
        ChainNet::Matic,
        110,
        now_s - 30,
        "store",
        &polygon,
        "0",
        price,
    );
    append_sales(&pool, ChainNet::Matic, &[added], 120).await;
    let mut pass = pool.begin().await.unwrap();
    sqlx::query(item_sql)
        .bind(vintage)
        .bind(7_i64)
        .bind(format!("{urn}:hat"))
        .bind(CREATOR)
        .execute(&mut *pass)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.mirror_state SET last_complete_pass_at = timezone('UTC', now()) \
         WHERE network = 'ethereum' AND mirror = 'items'",
    )
    .execute(&mut *pass)
    .await
    .unwrap();
    pass.commit().await.unwrap();

    let mut newer = super::items::priced_preflight(&state, None).await.unwrap();
    let new_pub = super::trending_sales::published(&state, &mut newer.tx)
        .await
        .unwrap();
    let sql = new_pub.sales_since(&mut newer.tx, from).await.unwrap();
    assert_eq!((count(&sql, &polygon), count(&sql, vintage)), (2, 1));
    let counted = super::search::collection_sales_since(&state, &mut newer, from).await;
    let on = |network: &str, contract: &str| (network.to_string(), contract.to_string());
    assert_eq!(
        counted.get(&on("matic", &polygon)).copied(),
        Some(count(&sql, &polygon))
    );
    assert_eq!(
        counted.get(&on("ethereum", vintage)).copied(),
        Some(count(&sql, vintage))
    );
    drop(newer);

    let sql = old_pub.sales_since(&mut older.tx, from).await.unwrap();
    assert_eq!((count(&sql, &polygon), count(&sql, vintage)), (1, 0));
    let counted = super::search::collection_sales_since(&state, &mut older, from).await;
    assert_eq!(
        counted.get(&on("matic", &polygon)).copied(),
        Some(count(&sql, &polygon)),
        "the older snapshot counts the sales its own SQL sees"
    );
    assert_eq!(
        counted.get(&on("ethereum", vintage)),
        None,
        "nor a v1 resale its own catalogue can't attribute"
    );
    drop(older);
    drop(state);
    pool.close().await;
}

/// A suggest whose query matches no collection reads no sales. With the sales
/// rows locked it still answers at once, while one that shows a collection
/// waits on them, then counts its sale.
#[tokio::test]
async fn a_suggest_with_no_collection_reads_no_sales() {
    let up = FakeGraph::new();
    let Some((pool, state, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let blocker = hold_sales_reads(&pool).await;
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(5),
        get(
            market_router(state.clone()),
            "/v3/catalog/suggest?search=zzzzqqqq",
        ),
    )
    .await
    .expect("it answers without the sales rows");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["collections"]["data"], json!([]), "{body}");

    let mut shown = Box::pin(get(
        market_router(state.clone()),
        "/v3/catalog/suggest?search=item",
    ));
    tokio::select! {
        answer = &mut shown => panic!("a shown collection reads the sales: {answer:?}"),
        () = until_a_sales_read_waits(&pool) => {}
    }
    blocker.rollback().await.unwrap();
    let (status, body) = shown.await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["collections"]["data"][0]["sales"], 1, "{body}");
    drop(state);
    pool.close().await;
}

/// Only an unexpected refusal is logged when the suggest drops its sales
/// tiebreak. The `503 sales-index` of a withdrawn, stale or unpublished
/// history is not, nor is a 500, already logged where it was built. A
/// statement timeout or another index's refusal is.
#[tokio::test]
async fn only_an_unexpected_refusal_logs_a_dropped_tiebreak() {
    use super::search::dropped_tiebreak;
    assert_eq!(
        dropped_tiebreak(super::sale_reads::no_fresh_publication()).await,
        None
    );
    let (status, _) = dropped_tiebreak(super::nft_reads::timed_out())
        .await
        .expect("a timeout is logged");
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        dropped_tiebreak(super::internal_server_error()).await,
        None,
        "a 500 was logged where it was built"
    );
    let (_, source) = dropped_tiebreak(super::unavailable(
        super::Source::CollectionsIndex,
        "not the sales history",
    ))
    .await
    .expect("another index's refusal is logged");
    assert_eq!(source.as_deref(), Some("collections-index"));
}

/// The suggest tiebreak answers only while the sales history is published:
/// once Polygon's publication is withdrawn, the strict readers refuse and the
/// suggest drops its tiebreak, still answering.
#[tokio::test]
async fn a_withdrawn_sales_history_drops_the_suggest_tiebreak() {
    let up = FakeGraph::new();
    let Some((pool, state, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let uri = "/v3/catalog/suggest?search=item";
    let (status, first) = get(market_router(state.clone()), uri).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["collections"]["data"][0]["sales"], 1, "{first}");
    let withdrawn = sqlx::query("DELETE FROM shop.sale_publication WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(withdrawn, 1);
    let (status, body) = get(market_router(state.clone()), "/v1/trendings").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "sales-index", "{body}");
    let (status, after) = get(market_router(state.clone()), uri).await;
    assert_eq!(status, StatusCode::OK, "{after}");
    assert_eq!(
        after["collections"]["data"][0]["sales"], 0,
        "no counts from an unpublished history: {after}"
    );
    drop(state);
    pool.close().await;
}

/// The suggest tiebreak counts the window it is given, which starts at the
/// midnight taken once for the request. A sale at noon of a window's first
/// day counts for that window and not for the next day's.
#[tokio::test]
async fn the_suggest_tiebreak_counts_the_window_it_is_given() {
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    let before_midnight =
        super::items::midnight_days_ago(super::search::COLLECTION_SALES_WINDOW_DAYS);
    let after_midnight = before_midnight + 86_400;
    let aging = signal_sale(
        super::chain_walk::ChainNet::Matic,
        2,
        before_midnight + 43_200,
        "store",
        &polygon,
        "0",
        "1000000000000000000",
    );
    publish_sales(&pool, &[aging]).await;
    let mut read = super::items::priced_preflight(&state, None).await.unwrap();
    let before = super::search::collection_sales_since(&state, &mut read, before_midnight).await;
    let key = ("matic".to_string(), polygon.clone());
    assert_eq!(
        before.get(&key),
        Some(&2),
        "both sales in the window: {before:?}"
    );
    let after = super::search::collection_sales_since(&state, &mut read, after_midnight).await;
    assert_eq!(
        after.get(&key),
        Some(&1),
        "the first day's sale aged out: {after:?}"
    );
    drop(read);
    drop(state);
    pool.close().await;
}

/// The trending readers never wait on a stalled graph: their signal is the
/// sales history. An unpublished catalogue still refuses first.
#[tokio::test]
async fn a_stalled_graph_never_masks_the_gate() {
    let up = FakeGraph::new();
    let Some((pool, state, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let within = |uri: &'static str| {
        let app = market_router(state.clone());
        async move {
            tokio::time::timeout(Duration::from_secs(3), get(app, uri))
                .await
                .unwrap_or_else(|_| panic!("{uri} waited on the stalled subgraph"))
        }
    };
    let trend = "/v3/catalog/trending?first=3";
    let (status, page) = within(trend).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["data"].as_array().map(Vec::len), Some(1), "{page}");
    up.hang.store(true, Ordering::SeqCst);
    let (status, body) = within(trend).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"], page["data"]);
    sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    for uri in [
        "/v1/trendings",
        "/v3/catalog/trending?first=3",
        "/v3/catalog/creators",
        "/v3/catalog/suggested?first=2",
        "/v3/catalog/suggest?search=item",
        "/v1/catalog?first=1",
    ] {
        let (status, body) = within(uri).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("collections-index")),
            "{uri}: {body}"
        );
    }
    drop(state);
    pool.close().await;
}

/// Requests that wait on another's memo fetch hold no connection. A lock on
/// a table only the fetch reads (the creator directory's deployments, read by
/// the creator search and the search suggest) holds the
/// leader; four identical cold requests wait on it, and another catalogue
/// route still gets a connection on a pool of two. Once the lock goes, every
/// waiter answers. A burst of eight identical cold `/v1/catalog` pages (whose
/// query reads only tables the gate reads too, so no lock can hold it alone)
/// all answer on the same pool.
#[tokio::test]
async fn memo_waiters_hold_no_connection() {
    let up = FakeGraph::new();
    let Some((pool, wide, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let mut settings = wide.settings.clone();
    settings.market.catalog_cache_ttl = Duration::from_secs(60);
    let narrow = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(2))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let state = Arc::new(super::MarketplaceState::new(
        narrow.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    for (table, uri) in [
        (
            "content.deployments",
            "/v3/catalog/creators/search?search=cc",
        ),
        ("content.deployments", "/v3/catalog/suggest?search=item"),
    ] {
        state.readers.clear();
        state.catalog_cache.invalidate();
        let mut lock = pool.begin().await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "LOCK TABLE {table} IN ACCESS EXCLUSIVE MODE"
        )))
        .execute(&mut *lock)
        .await
        .unwrap();
        let waiting: Vec<_> = (0..4)
            .map(|_| {
                let state = state.clone();
                tokio::spawn(async move { get(market_router(state), uri).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            waiting.iter().all(|t| !t.is_finished()),
            "{uri}: the fetch waits on the lock"
        );
        let (status, body) = tokio::time::timeout(
            Duration::from_secs(10),
            get(market_router(state.clone()), "/v1/collections?first=1"),
        )
        .await
        .unwrap_or_else(|_| panic!("/v1/collections waited behind {uri}'s memo"));
        assert_eq!(status, StatusCode::OK, "beside {uri}: {body}");
        lock.rollback().await.unwrap();
        let mut bodies = Vec::new();
        for task in waiting {
            let (status, body) = task.await.unwrap();
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            bodies.push(body);
        }
        assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{uri}: one page");
    }
    state.catalog_cache.invalidate();
    let burst = futures::future::join_all(
        (0..8).map(|_| get(market_router(state.clone()), "/v1/catalog?first=2")),
    )
    .await;
    for (status, body) in &burst {
        assert_eq!(*status, StatusCode::OK, "{body}");
        assert_eq!(body, &burst[0].1, "one page for the burst");
    }
    drop((state, wide));
    narrow.close().await;
    pool.close().await;
}

/// A suggested page is read on one snapshot. A full personal page answers
/// without reading the sales; one that falls back to the trending rail reads
/// the sales signal and the rail's rows on the snapshot its personal rows
/// came from, so a publication committed meanwhile never mixes into it.
#[tokio::test]
async fn a_suggested_page_never_mixes_two_publications() {
    let up = FakeGraph::new();
    let Some((pool, state, c)) = owned_polygon_market(&up).await else {
        return;
    };
    for i in 1..=4 {
        seed_item_row(&pool, &c, &i.to_string(), CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET name = 'before', search_is_collection_approved = true, \
                search_is_store_minter = true, price = 1000000000000000000",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.item_neighbors_meta (id, built_at, algorithm, wallets, items, rows_written) VALUES (1, now(), 'test', 10, 5, 4)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO shop.item_neighbors (network, contract_address, item_id, neighbor_network, \
                neighbor_contract_address, neighbor_item_id, sim, support, rank) \
         SELECT 'matic', $1, 0, 'matic', $1, g, 0.9, 5, g FROM generate_series(1, 4) g",
    )
    .bind(&c)
    .execute(&pool)
    .await
    .unwrap();

    // Four personal rows fill a page of four: it reads no sales, so it
    // answers while the sales history is locked.
    let held = hold_sales_reads(&pool).await;
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(5),
        get(
            market_router(state.clone()),
            &format!("/v3/catalog/suggested?first=4&seeds={c}-0"),
        ),
    )
    .await
    .expect("a full personal page reads no sales");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].as_array().map(Vec::len), Some(4), "{body}");

    // A page of five falls back to the trending rail; the catalogue is
    // republished while its sales read waits.
    let uri = format!("/v3/catalog/suggested?first=5&seeds={c}-0");
    let task = {
        let state = state.clone();
        tokio::spawn(async move { get(market_router(state), &uri).await })
    };
    until_a_sales_read_waits(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE shop.items SET name = 'after', price = 2000000000000000000")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.collection_projection SET generation = generation + 1 WHERE network = 'matic'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();
    held.rollback().await.unwrap();
    let (status, body) = task.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows: Vec<(Value, Value)> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["name"].clone(), r["reason"]["kind"].clone()))
        .collect();
    assert_eq!(rows.len(), 5, "{body}");
    assert!(
        rows.iter().all(|(name, _)| name == "before"),
        "one publication: {rows:?}"
    );
    assert!(
        rows.iter().any(|(_, kind)| kind == "trending")
            && rows.iter().any(|(_, kind)| kind != "trending"),
        "{rows:?}"
    );
    assert_eq!(body["personalized"], true);
    drop(state);
    pool.close().await;
}

/// A page is stamped with the copy it was read from: a trending page whose
/// sales read waits while the catalogue is republished answers from, and
/// carries the `as_of` of, the copy its snapshot took.
#[tokio::test]
async fn a_page_is_stamped_with_the_copy_it_was_read_from() {
    let up = FakeGraph::new();
    let Some((pool, state, _)) = owned_polygon_market(&up).await else {
        return;
    };
    let old: chrono::NaiveDateTime = sqlx::query_scalar(
        "UPDATE shop.chain_cursor SET folded_at = date_trunc('second', timezone('UTC', now())) - interval '10 minutes' \
         WHERE network = 'matic' AND indexer = 'collections' RETURNING folded_at",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    // The copy the page reads: Ethereum's items pass and Polygon's
    // publication as it stands; the oldest stamps the page.
    let expected: chrono::NaiveDateTime = sqlx::query_scalar(
        "SELECT least( \
           (SELECT last_complete_pass_at FROM shop.mirror_state WHERE mirror = 'items' AND network = 'ethereum'), \
           (SELECT folded_at FROM shop.chain_cursor WHERE indexer = 'collections' AND network = 'matic'))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let held = hold_sales_reads(&pool).await;
    let task = {
        let state = state.clone();
        tokio::spawn(async move { get(market_router(state), "/v3/catalog/trending?first=3").await })
    };
    until_a_sales_read_waits(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE shop.items SET name = 'after'")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.collection_projection SET generation = generation + 1 WHERE network = 'matic'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) WHERE network = 'matic' AND indexer = 'collections'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    held.rollback().await.unwrap();
    let (status, body) = task.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let names: Vec<&Value> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["name"])
        .collect();
    assert!(!names.is_empty(), "{body}");
    assert!(
        names.iter().all(|n| *n == "Item"),
        "the rows the snapshot read: {body}"
    );
    let stamp = chrono::DateTime::parse_from_rfc3339(body["as_of"].as_str().unwrap())
        .unwrap()
        .timestamp_millis();
    assert_eq!(stamp, expected.and_utc().timestamp_millis(), "{body}");
    assert_eq!(
        expected, old,
        "Polygon's publication as the snapshot took it stamps the page"
    );
    drop(state);
    pool.close().await;
}

/// The shop's priced and descriptive routes and the import check follow an
/// owned network's publication: all answer a fresh one; a publication older
/// than the money window refuses the priced and authorizing routes (503
/// `collections-index`) while the descriptive ones answer; a rewind refuses
/// them all. (The lambdas catalogue's owned-network case is
/// `lambdas_never_read_a_subgraph_for_a_network_the_index_owns`; credits,
/// campaign tags and the favourites job go through the same gate.) The creator directory is filed
/// under the sources that serve each network, so a hand-back files it anew.
#[tokio::test]
async fn every_gated_route_follows_an_owned_networks_publication() {
    use super::readers::Ttl;
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    let app = || market_router(state.clone());
    let priced = [
        "/v1/catalog?first=1".to_string(),
        "/v2/catalog?first=1".to_string(),
        "/v1/items?first=1".to_string(),
        "/v3/catalog/items?first=1".to_string(),
        format!("/v1/prices?contractAddress={polygon}&category=wearable"),
        "/v3/catalog/shop".to_string(),
        "/v3/catalog/legacy".to_string(),
        "/v3/catalog/unified?groupBy=item".to_string(),
        format!("/v3/catalog/importable?seller={CREATOR}"),
        "/v3/catalog/suggest?search=item".to_string(),
        "/v1/trendings".to_string(),
        "/v3/catalog/trending?first=3".to_string(),
        "/v3/catalog/suggested?first=2".to_string(),
        "/v3/catalog/creators".to_string(),
    ];
    let descriptive = [
        "/v1/collections".to_string(),
        "/v1/contracts?first=10".to_string(),
        "/v3/catalog/creators/search?search=cc".to_string(),
    ];
    let import = || async {
        let path = crate::import::CHECK_PATH;
        call(
            app(),
            "POST",
            path,
            signed_headers("post", path, "{}", true).await,
            Some(json!({ "chainId": 137, "contractAddress": polygon, "itemId": "0" })),
        )
        .await
    };
    let index = (
        StatusCode::SERVICE_UNAVAILABLE,
        Some("collections-index".to_string()),
    );
    let refused =
        |status: StatusCode, body: &Value| (status, body["source"].as_str().map(str::to_string));
    for uri in priced.iter().chain(&descriptive) {
        let (status, body) = get(app(), uri).await;
        assert_eq!(status, StatusCode::OK, "a fresh publication: {uri}: {body}");
    }
    let (status, body) = import().await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a fresh publication: import: {body}"
    );

    sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '2 hours' WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    for uri in &priced {
        let (status, body) = get(app(), uri).await;
        assert_eq!(
            refused(status, &body),
            index,
            "an old publication: {uri}: {body}"
        );
    }
    let (status, body) = import().await;
    assert_eq!(
        refused(status, &body),
        index,
        "an old publication: import: {body}"
    );
    for uri in &descriptive {
        let (status, body) = get(app(), uri).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "a description of an old publication: {uri}: {body}"
        );
    }

    sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    for uri in priced.iter().chain(&descriptive) {
        let (status, body) = get(app(), uri).await;
        assert_eq!(refused(status, &body), index, "a rewind: {uri}: {body}");
    }
    let (status, body) = import().await;
    assert_eq!(refused(status, &body), index, "a rewind: import: {body}");

    // The creator directory, which creator search reads: filed under the
    // index serving Polygon, then anew under the mirrors once Polygon is
    // handed back.
    sqlx::query("UPDATE shop.chain_cursor SET folded_block = 100, folded_at = timezone('UTC', now()) WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    let filed = |sources: &'static str| {
        let state = state.clone();
        async move {
            let key = super::search::directory_key(sources);
            tokio::time::timeout(Duration::from_secs(20), async {
                while !state.readers.holds(Ttl::M15, &key) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .is_ok()
        }
    };
    let (status, body) = get(app(), "/v3/catalog/creators/search?search=cc").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(filed("mirror|index:matic").await);
    assert!(
        !state
            .readers
            .holds(Ttl::M15, &super::search::directory_key("mirror"))
    );
    assert!(
        super::collections_projection::hand_back(&pool, super::chain_walk::ChainNet::Matic)
            .await
            .unwrap()
    );
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, 'matic', 'test', timezone('UTC', now()) FROM unnest(ARRAY['collections', 'items']) m \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), "/v3/catalog/creators/search?search=cc").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        filed("mirror").await,
        "an ownership change files the directory anew"
    );
    drop(state);
    pool.close().await;
}

/// A catalogue route answers owned Polygon from the index's publication and
/// Ethereum from the mirror in one read: a rewind on Polygon makes it answer
/// the index's envelope, its republication answers again, and after a
/// hand-back it follows the mirror, which has no Polygon pass yet.
#[tokio::test]
async fn a_route_reads_owned_polygon_beside_mirrored_ethereum() {
    let Some(own) = super::tests::support::OwnDb::create("collections-readers").await else {
        return;
    };
    let pool = own.pool.clone();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings("http://127.0.0.1:9", "http://127.0.0.1:9", false),
    ));
    let t = tag();
    let (polygon, ethereum) = (contract_of(&t, 1), contract_of(&t, 2));
    for (network, chain, contract) in [
        (super::graph::Network::Matic, 137, &polygon),
        (super::graph::Network::Ethereum, 1, &ethereum),
    ] {
        mirrors::collections::upsert(
            &pool,
            network,
            chain,
            false,
            &[mirrors::collections::fixture(contract, "C", CREATOR, true)],
        )
        .await
        .unwrap();
    }
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) \
         SELECT m, n, 'test', timezone('UTC', now()) \
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, \
                full_history, chain_id, folded_block, folded_at) \
         VALUES ('collections', 'matic', 1, 100, '0xabababababababababababababababababababababababababababababababab', true, 137, 100, timezone('UTC', now()))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.collection_projection (network, owned_at, projected_through, pending, generation) \
         VALUES ('matic', timezone('UTC', now()), 100, 0, 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let app = || market_router(state.clone());
    let contracts = |body: &Value| -> Vec<String> {
        let mut out: Vec<String> = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["contractAddress"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    };
    let mut both = vec![polygon.clone(), ethereum.clone()];
    both.sort();

    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(contracts(&body), both);

    sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'collections'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.collection_projection SET projected_through = NULL WHERE network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-index");
    let (code, _) = get(app(), "/v1/collections?network=ETHEREUM").await;
    assert_eq!(
        code,
        StatusCode::OK,
        "a read of Ethereum alone does not wait on Polygon's index"
    );

    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_block = 100, folded_at = timezone('UTC', now()) \
         WHERE indexer = 'collections'",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.collection_projection SET projected_through = 100 WHERE network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(contracts(&body), both);

    assert!(
        super::collections_projection::hand_back(&pool, super::chain_walk::ChainNet::Matic)
            .await
            .unwrap()
    );
    let (code, body) = get(app(), "/v1/collections").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-mirror");
    own.drop().await;
}

#[tokio::test]
async fn land_pages_read_the_published_catalogue_and_enrich_the_same_snapshot() {
    use crate::land_authz::LAND_MAINNET;
    let Some(db) = super::tests::support::OwnDb::create("land_nft_pages").await else {
        return;
    };
    let names = super::nft_index::DCL_REGISTRAR;
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let app = |network: &str, walker: bool, trades_upstream: Option<String>| {
        let mut settings = Settings::for_tests();
        settings.eth_network = network.into();
        settings.market.indexes.nft_enabled = walker;
        settings.trades_sync_upstream_url = trades_upstream;
        settings.marketplace_subgraph_url = Some(url.clone());
        let state = super::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        );
        state.test_allow_loopback.store(true, Ordering::Relaxed);
        market_router(Arc::new(state))
    };
    let walker = app("mainnet", true, None);
    let land = LAND_MAINNET.land_registry;
    let estate = LAND_MAINNET.estate_registry;
    let parcel = (alloy_primitives::U256::from((-102_i128) as u128) << 128_usize)
        | alloy_primitives::U256::from((-10_i128) as u128);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started)
         VALUES ('ethereum-mainnet','{land}','{estate}',20,20,timezone('UTC',now()),true);
         INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,folded_block,folded_at,full_history,chain_id)
         VALUES ('nft','ethereum',0,20,20,timezone('UTC',now()),true,1), ('nft','matic',0,20,20,timezone('UTC',now()),true,137), ('rentals','ethereum',0,20,20,timezone('UTC',now()),true,1);
         INSERT INTO shop.mirror_state(mirror,network,source_url,last_complete_pass_at)
         VALUES ('items','ethereum','test',now()),('items','matic','test',now());
         INSERT INTO land_authz.token_right(token_address,token_id,owner,x,y,updated_block,updated_log)
         VALUES ('{land}',{parcel},'{WALLET_A}',-102,-10,10,0),('{estate}',42,'{WALLET_A}',NULL,NULL,11,1);
         INSERT INTO land_authz.estate_land VALUES({parcel},42,11,2);
         INSERT INTO shop.nft(network,contract_address,token_id,owner,ens_subdomain,minted_block,minted_at,transferred_block,transferred_log,transferred_at)
         VALUES('ethereum','{names}',9,'{WALLET_A}','alice',1,1,1,0,1);
         INSERT INTO shop.land_data VALUES('{estate}',42,'North estate','Two words',12,1);
         INSERT INTO shop.nft_order(network,contract_address,token_id,order_id,marketplace_address,status,seller,price,expires_at,created_at,updated_at,updated_block,updated_log)
         VALUES('ethereum','{estate}',42,'order-42','{CREATOR}','open','{WALLET_A}',25,4102444800000,1,2,13,0)"
    ))).execute(&db.pool).await.unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET folded_at=timezone('UTC',now()) WHERE indexer='nft' AND network='ethereum'")
        .execute(&db.pool).await.unwrap();
    let rental = crate::rentals::index::tests::seed_listing(
        &db.pool, estate, "42", ["0"; 3], "0x42", WALLET_A, CREATOR,
    )
    .await;
    let (code, result) = get(
        walker.clone(),
        &format!("/v1/nfts?contractAddress={estate}&tokenId=42"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    let item = &result["data"][0];
    assert_eq!(item["nft"]["name"], "North estate");
    assert_eq!(item["nft"]["owner"], WALLET_A);
    assert_eq!(item["nft"]["data"]["estate"]["size"], 1);
    assert_eq!(
        item["nft"]["data"]["estate"]["parcels"],
        json!([{"x":-102,"y":-10}])
    );
    assert_eq!(item["order"]["id"], "order-42");
    assert_eq!(item["rental"]["id"], rental.to_string());
    let (code, result) = get(walker.clone(), "/v1/nfts?isLand=true&isOnRent=true").await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    assert_eq!(result["data"][0]["nft"]["tokenId"], "42");
    let (code, result) = get(
        walker.clone(),
        "/v1/nfts?category=parcel&minDistanceToPlaza=9&maxDistanceToPlaza=9",
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["data"][0]["nft"]["tokenId"], parcel.to_string());
    let (code, result) = get(
        walker.clone(),
        &format!("/v1/nfts?owner={WALLET_A}&contractAddress={estate}&contractAddress={names}"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 2);
    assert!(
        result["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["nft"]["name"] == "alice")
    );
    assert!(
        result["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["nft"]["name"] == "North estate")
    );
    for skip in [0, 1, 5001] {
        let (code, result) = get(
            walker.clone(),
            &format!("/v1/nfts?owner={WALLET_A}&first=1&skip={skip}"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 3);
        assert_eq!(
            result["data"].as_array().unwrap().len(),
            usize::from(skip < 2)
        );
    }

    let unavailable_trades = app("mainnet", true, Some(url.clone()));
    for query in [
        "isOnSale=true".to_owned(),
        format!("contractAddress={land}&tokenId={parcel}"),
    ] {
        let (code, result) = get(unavailable_trades.clone(), &format!("/v1/nfts?{query}")).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
        assert_eq!(result["source"], "trades-mirror");
    }
    let (code, result) = get(unavailable_trades, "/v1/nfts?first=24").await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 3);
    // The node's own trades are readable (no upstream, writes on), but the
    // trade-events verdicts are not published: both readers of a page's v3
    // orders on the LAND snapshot answer that index's envelope instead of
    // dropping the orders; once it publishes on both networks they serve.
    let local_trades = {
        let mut settings = Settings::for_tests();
        settings.eth_network = "mainnet".into();
        settings.market.indexes.nft_enabled = true;
        settings.data_writes_enabled = true;
        settings.marketplace_subgraph_url = Some(url.clone());
        let state = super::MarketplaceState::new(
            db.pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        );
        state.test_allow_loopback.store(true, Ordering::Relaxed);
        market_router(Arc::new(state))
    };
    let order_reads = [
        "isOnSale=true".to_owned(),
        format!("contractAddress={land}&tokenId={parcel}"),
    ];
    for query in &order_reads {
        let (code, result) = get(local_trades.clone(), &format!("/v1/nfts?{query}")).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{query}: {result}");
        assert_eq!(result["source"], "trade-events-index", "{query}");
    }
    super::trade_events::tests::publish_cursors(&db.pool).await;
    for query in &order_reads {
        let (code, result) = get(local_trades.clone(), &format!("/v1/nfts?{query}")).await;
        assert_eq!(code, StatusCode::OK, "{query}: {result}");
    }
    let mixed_contracts = format!("/v1/nfts?contractAddress={estate}&contractAddress={WALLET_B}");
    let (code, result) = get(walker.clone(), &mixed_contracts).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=NULL WHERE network='matic'")
        .execute(&db.pool)
        .await
        .unwrap();
    let (code, result) = get(walker.clone(), &mixed_contracts).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result["source"], "nft-index");
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=last_block WHERE network='matic'")
        .execute(&db.pool)
        .await
        .unwrap();

    // A missing rental table must not manufacture an empty rental result.
    sqlx::query("ALTER TABLE signatures.rental_periods RENAME TO held_periods")
        .execute(&db.pool)
        .await
        .unwrap();
    for query in ["category=estate", "category=estate&isOnRent=true"] {
        let (code, _) = get(walker.clone(), &format!("/v1/nfts?{query}")).await;
        assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR);
    }
    sqlx::query("ALTER TABLE signatures.held_periods RENAME TO rental_periods")
        .execute(&db.pool)
        .await
        .unwrap();

    // Hold the final rental lookup after the LAND/NFT snapshot is established.
    let mut writer = db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE signatures.rentals IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *writer)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *writer)
        .await
        .unwrap();
    let request = tokio::spawn(get(walker.clone(), "/v1/nfts?category=estate"));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)) AND query LIKE '%FROM signatures.rentals%')")
                .bind(pid).fetch_one(&db.pool).await.unwrap();
            if waiting { break; }
            tokio::task::yield_now().await;
        }
    }).await.expect("page reached the rental enrichment");
    sqlx::query("UPDATE signatures.rentals SET status='cancelled' WHERE id=$1")
        .bind(rental)
        .execute(&mut *writer)
        .await
        .unwrap();
    sqlx::query("UPDATE land_authz.index_cursor SET folded_block=NULL")
        .execute(&mut *writer)
        .await
        .unwrap();
    writer.commit().await.unwrap();
    let (code, result) = request.await.unwrap();
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["data"][0]["rental"]["id"], rental.to_string());
    for query in [
        format!("owner={WALLET_A}"),
        "first=24".into(),
        "category=estate&isOnRent=true".into(),
    ] {
        let (code, result) = get(walker.clone(), &format!("/v1/nfts?{query}")).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
        assert_eq!(result["source"], "land-authz-index");
    }
    sqlx::query("UPDATE land_authz.index_cursor SET folded_block=last_block")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET folded_block=NULL WHERE network='ethereum'")
        .execute(&db.pool)
        .await
        .unwrap();
    let (code, result) = get(walker.clone(), "/v1/nfts?category=parcel").await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result["source"], "nft-index");
    assert!(graph.requests.lock().unwrap().is_empty());

    for (network, enabled) in [("mainnet", false), ("sepolia", true)] {
        let (code, result) = get(app(network, enabled, None), "/v1/nfts?category=parcel").await;
        assert_eq!(code, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 0);
        assert!(!std::mem::take(&mut *graph.requests.lock().unwrap()).is_empty());
    }
    drop(walker);
    db.drop().await;
}

#[tokio::test]
async fn testnet_collection_and_name_pages_bind_the_mirrored_rows_and_registrar() {
    use super::nft_index::Catalogue;
    use crate::chain_index::names::Purpose;

    let Some(db) = super::tests::support::OwnDb::create("testnet_catalogue").await else {
        return;
    };
    let mut settings = Settings::for_tests();
    settings.eth_network = "sepolia".into();
    settings.market.indexes.nft_enabled = true;
    settings.market.indexes.chain_id_ethereum = 11_155_111;
    settings.market.indexes.chain_id_matic = 80_002;
    let state = Arc::new(super::MarketplaceState::new(
        db.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    let app = market_router(state);
    let registrar = Catalogue::Testnet.registrar();
    let wearable = "/v1/nfts?category=wearable&network=MATIC";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,folded_block,folded_at,full_history)
      VALUES('nft','ethereum',11155111,1,101,100,now(),true),('nft','matic',80002,1,101,100,now(),true);
      INSERT INTO shop.collections(network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at,testnet_verified)
      VALUES('matic','{WALLET_B}',80002,'Amoy collection','{WALLET_A}','{WALLET_A}','urn:decentraland:amoy:collections-v2:{WALLET_B}',true,true,false,1,1,1,now(),true);
      INSERT INTO shop.items(network,contract_address,item_id,chain_id,item_type,urn,creator,rarity,total_supply,max_supply,available,price,image,name,category,body_shapes,search_is_collection_approved,created_at,updated_at,reviewed_at,mirrored_at,testnet_verified)
      SELECT 'matic','{WALLET_B}',n,80002,'wearable_v2','urn:decentraland:amoy:collections-v2:{WALLET_B}:'||n,'{WALLET_A}','rare',1,1,0,5,'img','Hat','hat',ARRAY['BaseMale'],true,1,1,1,now(),n=1 FROM generate_series(1,2)n;
      INSERT INTO shop.nft(network,contract_address,token_id,owner,item_id,issued_id,minted_block,minted_at,transferred_block,transferred_log,transferred_at)
      SELECT 'matic','{WALLET_B}',n,'{WALLET_A}',n,n,1,1,1,0,1 FROM generate_series(1,2)n;
      INSERT INTO shop.nft(network,contract_address,token_id,owner,ens_subdomain,minted_block,minted_at,transferred_block,transferred_log,transferred_at)
      VALUES ('ethereum','{registrar}',8,'{WALLET_A}','testname',1,1,1,0,1)"))).execute(&db.pool).await.unwrap();
    let (code, out) = get(app.clone(), wearable).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{out}");
    assert_eq!(out["source"], "items-mirror");
    sqlx::query("INSERT INTO shop.mirror_state(mirror,network,source_url,chain_id,last_complete_pass_at,marks_item_rows) VALUES('items','matic','graph',80002,now(),true)").execute(&db.pool).await.unwrap();
    let (code, out) = get(app.clone(), wearable).await;
    assert_eq!(code, StatusCode::OK, "{out}");
    assert_eq!(out["total"], 1, "{out}");
    assert_eq!(out["data"][0]["nft"]["chainId"], 80002);
    let (code, out) = get(
        app,
        &format!("/v1/nfts?contractAddress={registrar}&tokenId=8"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{out}");
    assert_eq!(out["data"][0]["nft"]["chainId"], 11155111, "{out}");
    {
        let mut conn = db.pool.acquire().await.unwrap();
        assert!(
            super::names::check(
                Catalogue::Testnet,
                &mut conn,
                Purpose::Authorize,
                chrono::Utc::now()
            )
            .await
            .is_ok()
        );
        sqlx::query("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id)
            VALUES('ethereum',101,0,1,'transfer',$1,$1,8)").bind(registrar).execute(&mut *conn).await.unwrap();
        assert!(
            super::names::check(
                Catalogue::Testnet,
                &mut conn,
                Purpose::Authorize,
                chrono::Utc::now()
            )
            .await
            .is_err()
        );
    }
    db.drop().await;
}

#[tokio::test]
async fn sepolia_owner_pages_require_the_matching_publications_and_keep_the_wire_owner() {
    use crate::land_authz::LAND_SEPOLIA;
    let venue = crate::rentals::index::RentalsChain::Sepolia.venue();
    let Some(db) = super::tests::support::OwnDb::create("sepolia_local_inventory").await else {
        return;
    };
    let mut settings = Settings::for_tests();
    settings.eth_network = "sepolia".into();
    settings.market.indexes.nft_enabled = true;
    settings.market.indexes.chain_id_ethereum = 11_155_111;
    settings.market.indexes.chain_id_matic = 80_002;
    let graph = FakeGraph::new();
    settings.marketplace_subgraph_url = Some(serve_graph(graph.clone()).await);
    let state = Arc::new(super::MarketplaceState::new(
        db.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    let app = market_router(state);
    let land = LAND_SEPOLIA.land_registry;
    let estate = LAND_SEPOLIA.estate_registry;
    let url = format!("/v1/nfts?category=parcel&owner={WALLET_A}");
    let run = |sql: String| async {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&db.pool)
            .await
            .unwrap();
    };
    run(format!("INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started)
      VALUES ('ethereum-sepolia','{land}','{estate}',35,35,timezone('UTC',now()),true);
      INSERT INTO land_authz.token_right(token_address,token_id,owner,x,y,updated_block,updated_log)
      VALUES ('{land}',13,'{venue}',0,13,12,0);
      INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
      VALUES ('{land}',13,'transfer',12,0,100,'{venue}');
      INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,folded_block,folded_at,full_history,chain_id)
      VALUES ('nft','ethereum',0,39,35,timezone('UTC',now()),true,1),
             ('rentals','ethereum',0,40,40,timezone('UTC',now()),true,1);
      INSERT INTO shop.rental_event(network,rentals_address,kind,contract_address,token_id,block_number,log_index,block_time,signer,tenant,rental_days,price_per_day,is_extension,signature,tx_hash)
      VALUES ('sepolia','{venue}','rented','{land}',13,12,1,100,'{WALLET_A}','{WALLET_B}',1,1,false,'0x01','0x02')")).await;
    let request = || get(app.clone(), &url);
    let (status, page) = request().await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert_eq!(page["source"], "nft-index");
    run("UPDATE shop.chain_cursor SET chain_id=11155111 WHERE indexer='nft'".into()).await;
    for seed in ["", "INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,folded_block,folded_at,full_history,chain_id)
           VALUES ('rentals_sepolia','ethereum',0,40,30,timezone('UTC',now()),true,11155111)"] {
        if !seed.is_empty() {run(seed.into()).await;}
        let (status,page)=request().await;
        assert_eq!(status,StatusCode::SERVICE_UNAVAILABLE,"{page}");
        assert_eq!(page["source"],"rentals-index");
    }
    run("INSERT INTO shop.worker_progress(worker,scope,position,ceiling) VALUES ('rental_listing_generation',11155111,0,0)".into()).await;
    let (status, page) = request().await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 1);
    let nft = &page["data"][0]["nft"];
    assert_eq!(nft["owner"], venue);
    assert_eq!(nft["chainId"], 11155111);
    let (status, empty) = get(app, "/v1/nfts?category=parcel&network=MATIC").await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["total"], 0);
    assert!(graph.requests.lock().unwrap().is_empty());
    db.drop().await;
}

/// Cancelling an optional V3 statement leaves the parcel page's required
/// rental read usable on the same snapshot.
#[tokio::test]
async fn a_parcel_list_keeps_rentals_when_optional_orders_time_out() {
    use crate::land_authz::LAND_MAINNET;
    use crate::rentals::index::RENTALS_MAINNET;
    let graph = FakeGraph::new();
    let url = serve_graph(graph).await;
    let Some((state, db)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &db.pool;
    let land = LAND_MAINNET.land_registry;
    for token in ["1", "2"] {
        crate::test_db::publish_land_owner(pool, land, token, WALLET_A).await;
    }
    sqlx::query("UPDATE land_authz.token_right SET x=0,y=token_id::int WHERE token_address=$1")
        .bind(land)
        .execute(pool)
        .await
        .unwrap();
    super::owned_items::test_support::publish(
        pool,
        &[super::chain_walk::ChainNet::Ethereum],
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    sqlx::query(
        "INSERT INTO shop.nft_order(network,contract_address,token_id,order_id,marketplace_address,status,seller,price,expires_at,created_at,updated_at,updated_block,updated_log)
         VALUES('ethereum',$1,1,'legacy-1',$2,'open',$3,25,4102444800000,1,2,13,0)",
    )
    .bind(land).bind(CREATOR).bind(WALLET_A).execute(pool).await.unwrap();
    let rental = crate::rentals::index::tests::seed_listing(
        pool,
        land,
        "2",
        ["0"; 3],
        "0x42",
        WALLET_A,
        RENTALS_MAINNET,
    )
    .await
    .to_string();

    let app = market_router(state);
    let uri = "/v1/nfts?category=parcel&first=2";
    let check = |status, body: &Value| {
        assert_eq!(status, StatusCode::OK, "{body}");
        let rows = body["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{body}");
        assert!(
            rows.iter().any(|r| r["order"]["id"] == "legacy-1"),
            "{body}"
        );
        assert!(rows.iter().any(|r| r["rental"]["id"] == rental), "{body}");
    };
    let (status, before) = get(app.clone(), uri).await;
    check(status, &before);
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE shop.trades IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let (status, after) = get(app, uri).await;
    lock.rollback().await.unwrap();
    assert!(started.elapsed() >= super::nft_reads::READ_STATEMENT_TIMEOUT);
    check(status, &after);
    db.drop().await;
}

#[tokio::test]
async fn owner_pages_include_only_current_unclaimed_land_before_pagination() {
    use crate::land_authz::LAND_MAINNET;
    use crate::rentals::index::RENTALS_MAINNET as VENUE;

    let Some(db) = super::tests::support::OwnDb::create("owner_rented_land").await else {
        return;
    };
    let mut settings = Settings::for_tests();
    settings.data_writes_enabled = true;
    settings.eth_network = "mainnet".into();
    settings.market.indexes.nft_enabled = true;
    let state = Arc::new(super::MarketplaceState::new(
        db.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    let app = market_router(state.clone());
    let run = |sql: String| async {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&db.pool)
            .await
            .unwrap();
    };
    let land = LAND_MAINNET.land_registry;
    let estate = LAND_MAINNET.estate_registry;
    let owner_url = format!("/v1/nfts?owner={WALLET_A}");
    run(format!(
        "INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started)
         VALUES ('ethereum-mainnet','{land}','{estate}',40,40,timezone('UTC',now()),true);
         INSERT INTO shop.chain_cursor(indexer,network,start_block,last_block,folded_block,folded_at,full_history,chain_id)
         VALUES ('nft','ethereum',0,40,40,timezone('UTC',now()),true,1),
                ('nft','matic',0,40,40,timezone('UTC',now()),true,137),
                ('rentals','ethereum',0,38,30,timezone('UTC',now()),true,1);
         INSERT INTO shop.mirror_state(mirror,network,source_url,last_complete_pass_at)
         VALUES ('items','ethereum','test',now()),('items','matic','test',now());
         INSERT INTO land_authz.token_right(token_address,token_id,owner,x,y,updated_block,updated_log)
         VALUES ('{land}',1,'{WALLET_A}',0,1,10,0),('{land}',2,'{VENUE}',0,2,12,0),('{estate}',3,'{VENUE}',NULL,NULL,15,1);
         INSERT INTO land_authz.estate_land VALUES (801,3,14,1);
         INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
         VALUES ('{land}',1,'transfer',10,0,100,'{WALLET_A}'),('{land}',2,'transfer',12,0,120,'{VENUE}'),
                ('{estate}',3,'transfer',15,1,150,'{VENUE}');"
    )).await;
    let rent = |contract: &str, id: i32, block: i64, log: i32, signer: &str, extension: bool| {
        format!(
        "INSERT INTO shop.rental_event(network,rentals_address,kind,contract_address,token_id,block_number,log_index,block_time,signer,tenant,rental_days,price_per_day,is_extension,signature,tx_hash)
         VALUES ('ethereum','{VENUE}','rented','{contract}',{id},{block},{log},100,'{signer}','{WALLET_B}',1,1,{extension},'0x01','0x02')"
    )
    };
    run(rent(land, 2, 12, 1, WALLET_A, false)).await;
    run(rent(land, 2, 14, 0, WALLET_A, true)).await;
    run(rent(estate, 3, 15, 2, WALLET_A, false)).await;
    // Rentals has walked to 38 but published through 30. The owner page
    // stays available and the event at 35 cannot change its published answer.
    run(rent(land, 2, 35, 0, WALLET_B, false)).await;
    // The Account route includes a venue-listed parcel for its current
    // lessor. Admission still depends on the global Rentals/LAND frontier.
    super::trade_events::tests::publish_cursors(&db.pool).await;
    run(format!("INSERT INTO shop.nft_order(network,contract_address,token_id,order_id,marketplace_address,
                    status,seller,price,expires_at,created_at,updated_at,updated_block,updated_log)
        VALUES ('ethereum','{land}',2,'venue-order','{VENUE}','open','{VENUE}',42,4102444800000,1,1,1,0)")).await;
    republish_nft(&db.pool).await;
    let account_url = format!("{owner_url}&isOnSale=true&first=24&skip=0");
    let (status, exact) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{exact}");
    assert_eq!(exact["total"], 1, "{exact}");
    assert_eq!(exact["data"][0]["nft"]["owner"], VENUE);
    assert_eq!(exact["data"][0]["order"]["id"], "venue-order");
    let generation = super::account_listing::build(&db.pool).await.unwrap();
    super::account_listing::activate(&db.pool, generation)
        .await
        .unwrap();
    let (status, fast) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{fast}");
    assert_eq!(fast, exact);
    run(format!("INSERT INTO land_authz.token_right(token_address,token_id,owner,x,y,updated_block,updated_log)
        VALUES ('{land}',7,'{VENUE}',0,7,31,0);
        INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
        VALUES ('{land}',7,'transfer',31,0,310,'{VENUE}')")).await;
    let (status, unrelated_arrival) = get(app.clone(), &account_url).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{unrelated_arrival}"
    );
    assert_eq!(unrelated_arrival["source"], "rentals-index");
    run("UPDATE shop.chain_cursor SET folded_block=31 WHERE indexer='rentals'".into()).await;
    let (status, caught_up) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{caught_up}");
    assert_eq!(caught_up, exact);
    run(format!("INSERT INTO shop.nft_event(network,block_number,log_index,block_time,kind,emitter,contract_address,token_id)
         VALUES ('ethereum',11,0,500,'order_successful','{VENUE}','{land}',2),
                ('ethereum',13,0,400,'order_successful','{VENUE}','{land}',2)")).await;
    let (status, sold) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    assert_eq!(sold["data"][0]["nft"]["soldAt"], 500_000);
    run("DELETE FROM shop.nft_event WHERE network='ethereum' AND block_number=11".into()).await;
    let (status, rewound) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{rewound}");
    assert_eq!(rewound["data"][0]["nft"]["soldAt"], 400_000);

    let mut tokens = std::collections::BTreeMap::new();
    for skip in 0..3 {
        let (code, result) = get(app.clone(), &format!("{owner_url}&first=1&skip={skip}")).await;
        assert_eq!(code, StatusCode::OK, "{result}");
        assert_eq!(result["total"], 3);
        let nft = &result["data"][0]["nft"];
        tokens.insert(
            nft["tokenId"].as_str().unwrap().to_owned(),
            nft["owner"].clone(),
        );
    }
    assert_eq!(tokens.len(), 3);
    assert_eq!(tokens["1"], WALLET_A);
    assert_eq!(tokens["2"], VENUE);
    assert_eq!(tokens["3"], VENUE);
    let listing = crate::rentals::index::tests::seed_listing(
        &db.pool, land, "2", ["0"; 3], "0xabb1", WALLET_A, VENUE,
    )
    .await;
    sqlx::query("UPDATE signatures.rentals SET status='executed' WHERE id=$1")
        .bind(listing)
        .execute(&db.pool)
        .await
        .unwrap();
    for (status, total) in [("executed", 1), ("open", 0)] {
        let (code, result) = get(
            app.clone(),
            &format!("{owner_url}&category=parcel&isOnRent=true&rentalStatus={status}"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{result}");
        assert_eq!(result["total"], total);
        if total == 1 {
            assert_eq!(result["data"][0]["nft"]["tokenId"], "2");
            assert_eq!(result["data"][0]["rental"]["id"], listing.to_string());
        }
    }
    let claim = |block: i64, log: i32| {
        format!(
        "INSERT INTO shop.rental_event(network,rentals_address,kind,contract_address,token_id,block_number,log_index,block_time,tx_hash)
         VALUES ('ethereum','{VENUE}','claimed','{land}',2,{block},{log},200,'0x03')"
    )
    };
    run(claim(20, 0)).await;
    let (code, result) = get(app.clone(), &owner_url).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 2, "a claim removes the parcel");
    let (status, after_claim) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{after_claim}");
    assert_eq!(after_claim["total"], 0);
    let transfer = |block: i64, log: i32, owner: &str| {
        format!(
        "INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
         VALUES ('{land}',2,'transfer',{block},{log},200,'{owner}');
         UPDATE land_authz.token_right SET owner='{owner}',updated_block={block},updated_log={log} WHERE token_address='{land}' AND token_id=2"
    )
    };
    // LAND catches up with the claim: the parcel returns through direct ownership.
    run(transfer(20, 1, WALLET_A)).await;
    let (code, result) = get(app.clone(), &owner_url).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 3);
    run(transfer(20, 2, VENUE)).await;
    run(rent(land, 2, 20, 3, WALLET_B, false)).await;
    let (code, result) = get(
        app.clone(),
        &format!("/v1/nfts?owner={WALLET_B}&category=parcel"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    assert_eq!(result["data"][0]["nft"]["tokenId"], "2");

    // The new arrival has no published lessor yet. An owner with no rent
    // history cannot safely be answered either.
    run(format!(
        "INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
         VALUES ('{land}',2,'transfer',36,1,360,'{VENUE}');
         UPDATE land_authz.token_right SET updated_block=36,updated_log=1 WHERE token_address='{land}' AND token_id=2"
    )).await;
    let (status, lagged) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{lagged}");
    assert_eq!(lagged["source"], "rentals-index");
    for owner in [
        WALLET_A,
        WALLET_B,
        "0xcccccccccccccccccccccccccccccccccccccccc",
    ] {
        let (code, result) = get(app.clone(), &format!("/v1/nfts?owner={owner}")).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
        assert_eq!(result["source"], "rentals-index");
    }
    run(
        "UPDATE shop.chain_cursor SET last_block=40,folded_block=40 WHERE indexer='rentals'".into(),
    )
    .await;
    // The latest rent for B preceded the new arrival, even with a rent
    // earlier in the same block. The arrival log itself qualifies.
    run(rent(land, 2, 36, 0, WALLET_B, false)).await;
    let url_b = format!("/v1/nfts?owner={WALLET_B}&category=parcel");
    let (code, result) = get(app.clone(), &url_b).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 0);
    run(rent(land, 2, 36, 1, WALLET_B, false)).await;
    let (code, result) = get(app.clone(), &url_b).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 1);
    let account_b = format!("/v1/nfts?owner={WALLET_B}&isOnSale=true&first=24&skip=0");
    let (status, reattributed) = get(app.clone(), &account_b).await;
    assert_eq!(status, StatusCode::OK, "{reattributed}");
    assert_eq!(reattributed["total"], 1);
    assert_eq!(reattributed["data"][0]["nft"]["owner"], VENUE);
    assert_eq!(reattributed["data"][0]["order"]["id"], "venue-order");
    // Rewinding the rental fold hides the qualifying rent. Once the fold
    // returns to the arrival height, the venue order belongs on B's page again.
    run("UPDATE shop.chain_cursor SET folded_block=35 WHERE indexer='rentals'".into()).await;
    let (status, rewound_rental) = get(app.clone(), &account_b).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{rewound_rental}");
    assert_eq!(rewound_rental["source"], "rentals-index");
    run("UPDATE shop.chain_cursor SET folded_block=36 WHERE indexer='rentals'".into()).await;
    let (status, restored) = get(app.clone(), &account_b).await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    assert_eq!(restored, reattributed);
    run("UPDATE shop.chain_cursor SET folded_block=40 WHERE indexer='rentals'".into()).await;
    run(format!("INSERT INTO shop.rental_event(network,rentals_address,kind,contract_address,token_id,block_number,log_index,block_time,tx_hash)
        VALUES ('ethereum','{VENUE}','claimed','{estate}',3,38,1,380,'0x04')")).await;
    let (code, result) = get(app.clone(), &format!("{owner_url}&category=estate")).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    assert_eq!(result["total"], 0);
    run("UPDATE shop.chain_cursor SET folded_block=NULL WHERE indexer='rentals'".into()).await;
    let (code, result) = get(app.clone(), &owner_url).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result["source"], "rentals-index");
    let (code, result) = get(app.clone(), "/v1/nfts?category=parcel").await;
    assert_eq!(code, StatusCode::OK, "{result}");
    // The switch controls the writer. Without a cursor the reader cannot
    // establish LAND custody, while a wearable-only page still has all its sources.
    assert!(
        super::chain_jobs::expected_cursors(
            &state,
            super::chain_walk::ChainNet::Ethereum,
            Some(false)
        )
        .iter()
        .all(|(index, _)| index.indexer() != "rentals")
    );
    run("DELETE FROM shop.chain_cursor WHERE indexer='rentals'".into()).await;
    let (code, result) = get(app.clone(), &owner_url).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{result}");
    assert_eq!(result["source"], "rentals-index");
    let (code, result) = get(app.clone(), &format!("{owner_url}&category=wearable")).await;
    assert_eq!(code, StatusCode::OK, "{result}");
    // One registry can also name a collection. Both source rows appear,
    // but the post-page v3 order is consumed once, in response order.
    let trade_market =
        super::trade_events::marketplaces(super::chain_walk::ChainNet::Ethereum)[0].0;
    run(format!("INSERT INTO shop.chain_cursor(indexer, network, start_block,last_block,folded_block,folded_at,full_history,chain_id)
        VALUES ('rentals','ethereum',0,40,40,timezone('UTC',now()),true,1);
        INSERT INTO shop.collections(network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at)
        VALUES ('ethereum','{land}',1,'collection','{WALLET_A}','{WALLET_A}','test:land',true,true,false,1,1,1,now());
        INSERT INTO shop.items(network,contract_address,item_id,chain_id,item_type,urn,creator,rarity,total_supply,max_supply,available,price,name,category,created_at,updated_at,reviewed_at,mirrored_at)
        VALUES ('ethereum','{land}',1,1,'wearable_v1','test:land:item','{WALLET_A}','rare',1,1,0,1,'item','hat',1,1,1,now());
        INSERT INTO shop.nft(network,contract_address,token_id,owner,wearable_id,issued_id,minted_at,minted_block,transferred_at,transferred_block,transferred_log)
        VALUES ('ethereum','{land}',20,'{WALLET_A}','item',20,200,20,200,20,0);
        INSERT INTO land_authz.token_right(token_address,token_id,owner,x,y,updated_block,updated_log)
        VALUES ('{land}',20,'{WALLET_A}',0,20,20,9);
        INSERT INTO land_authz.authz_event(token_address,token_id,kind,block_number,log_index,block_time,account)
        VALUES ('{land}',20,'transfer',20,9,200,'{WALLET_A}');
        INSERT INTO shop.trades(id,network,chain_id,signature,hashed_signature,checks,signer,type,expires_at,effective_since,contract)
        VALUES (md5('overlap')::uuid,'ETHEREUM',1,'overlap-sig','overlap-hash','{{}}','{WALLET_A}','public_nft_order','2100-01-01','2000-01-01','{trade_market}');
        INSERT INTO shop.trade_assets(id,trade_id,direction,asset_type,contract_address,extra)
        VALUES (md5('overlap-sent')::uuid,md5('overlap')::uuid,'sent',3,'{land}','0x'),
               (md5('overlap-payment')::uuid,md5('overlap')::uuid,'received',1,'{CREATOR}','0x');
        INSERT INTO shop.trade_assets_erc721(asset_id,token_id) VALUES (md5('overlap-sent')::uuid,'20');
        INSERT INTO shop.trade_assets_erc20(asset_id,amount) VALUES (md5('overlap-payment')::uuid,11);
        INSERT INTO shop.trade_chain_state(trade_id,network,status,folded_block)
        VALUES (md5('overlap')::uuid,'ethereum','open',0)")).await;
    republish_nft(&db.pool).await;
    super::account_listing::deactivate(&db.pool).await.unwrap();
    let (status, overlap) = get(app.clone(), &account_url).await;
    assert_eq!(status, StatusCode::OK, "{overlap}");
    assert_eq!(overlap["total"], 2, "{overlap}");
    assert_eq!(overlap["data"][0]["nft"]["category"], "wearable");
    assert_eq!(overlap["data"][1]["nft"]["category"], "parcel");
    assert!(overlap["data"][0]["order"].is_object());
    assert!(overlap["data"][1]["order"].is_null());
    super::account_listing::activate(&db.pool, generation)
        .await
        .unwrap();
    let (status, published) = get(app, &account_url).await;
    assert_eq!(status, StatusCode::OK, "{published}");
    assert_eq!(published, overlap);
    db.drop().await;
}

async fn publish_bid_collections(pool: &PgPool, chain: i64) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at, chain_id) \
         VALUES ('collections', 'matic', 'test', timezone('UTC', now()), $1) \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at, \
             chain_id = EXCLUDED.chain_id",
    )
    .bind(chain)
    .execute(pool)
    .await
    .unwrap();
}

/// A walking node with the sales index on, over its own database: Polygon's
/// legacy bids come from `shop.nft_bid`.
async fn state_with_the_bid_book(url: &str) -> Option<(SharedState, super::tests::support::OwnDb)> {
    let own = super::tests::support::OwnDb::create("bid_book").await?;
    publish_bid_collections(&own.pool, 137).await;
    let eth_url = serve_empty_graph().await;
    let settings = super::owned_items::test_support::walking(market_settings(url, &eth_url, true));
    let market = MarketSettings {
        indexes: super::chain_walk::IndexSettings {
            sales_enabled: true,
            ..settings.market.indexes.clone()
        },
        ..settings.market.clone()
    };
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings.with_market(market),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    Some((state, own))
}

#[tokio::test]
async fn the_bid_book_preserves_trades_readiness_timeouts() {
    let url = serve_empty_graph().await;
    let Some((mut state, own)) = state_with_the_bid_book(&url).await else {
        return;
    };
    let pool = &own.pool;
    publish_trades_mirror_for_timeout_test(&mut state, pool).await;
    super::trade_events::tests::publish_cursors(pool).await;
    super::owned_items::test_support::publish(
        pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through,
                                        folded_block, folded_at, full_history, chain_id)
         VALUES ('sales', 'matic', 1, 100, 100, 100, timezone('UTC', now()), true, 137)",
    )
    .execute(pool)
    .await
    .unwrap();

    assert!(super::bids::book_here(&state));
    let app = market_router(state);
    for lock in [
        "LOCK TABLE shop.trades_mirror IN ACCESS EXCLUSIVE MODE",
        "LOCK TABLE shop.chain_cursor IN ACCESS EXCLUSIVE MODE",
    ] {
        assert_trades_readiness_timeout(pool, app.clone(), "/v1/bids?network=MATIC", lock).await;
    }
    own.drop().await;
}

/// Polygon's legacy bids on a node that walks the nft and sales indexes come
/// from `shop.nft_bid` with the subgraph's wire shape and statuses (a bid
/// another acceptance dropped reads `cancelled`), behind the sales index's
/// and the nft index's envelopes. A bid the fold left without a seller is
/// served with the token's owner at the bid once the nft walk's log reaches
/// its block and holds the contract's whole history; until then any read
/// whose scope holds it fails closed, even with both cursors fresh and the
/// sales one ahead, and a read whose filters leave it out answers. Bids on
/// an asset outside the walked catalogue are out of every scope: they
/// neither fail a read nor appear in a page or a total.
#[tokio::test]
async fn polygon_bids_come_from_the_bid_book_and_never_without_their_seller() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_with_the_bid_book(&url).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    assert!(super::bids::book_here(&state));
    let pool = state.pool.clone();
    let c = contract_of(&tag(), 5);
    const CARL: &str = "0xdddddddddddddddddddddddddddddddddddddddd";
    let catalogue = |contract: String| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
                 SELECT 'matic', $1, 137, 'Pirates', $2, $2, 'urn:decentraland:matic:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now())",
            )
            .bind(contract)
            .bind(CREATOR)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    catalogue(c.clone()).await;
    // Bids on an ERC721 the catalogue does not hold, which the bid contract
    // takes and the nft walk never reads: one the fold left without a
    // seller, below the nft walk, and an acceptance with its seller.
    let stray = contract_of(&tag(), 6);
    for (bidder, seller, status, block) in [
        (CARL, None, "open", 20i64),
        (WALLET_B, Some(WALLET_A), "accepted", 21),
    ] {
        sqlx::query(
            "INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status, \
                 created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at) \
             VALUES ('matic', $1, 1, $2, '0x' || lpad(to_hex($5), 64, '0'), $3, 1000, $6, $4, $5, 0, $5, $5, 0, $5)",
        )
        .bind(&stray)
        .bind(bidder)
        .bind(seller)
        .bind(status)
        .bind(block)
        .bind(chrono::Utc::now().timestamp() + 86_400)
        .execute(&pool)
        .await
        .unwrap();
    }
    let now_s = chrono::Utc::now().timestamp();
    let bid = |token: i64,
               bidder: &'static str,
               seller: Option<&'static str>,
               status: &'static str,
               price: i64,
               block: i64,
               expires: i64| {
        let (pool, c) = (pool.clone(), c.clone());
        async move {
            sqlx::query(
                "INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status, \
                     created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at) \
                 VALUES ('matic', $1, $2, $3, '0x' || lpad(to_hex($2 * 100 + $6), 64, '0'), $4, $5, $7, $8, $6, 0, $6, $6 + 1, 0, $6 + 1)",
            )
            .bind(&c)
            .bind(token)
            .bind(bidder)
            .bind(seller)
            .bind(price)
            .bind(block)
            .bind(expires)
            .bind(status)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let later = now_s + 86_400;
    bid(1, WALLET_B, Some(WALLET_A), "open", 100, 10, later).await;
    bid(2, WALLET_B, Some(WALLET_A), "accepted", 200, 11, later).await;
    bid(3, WALLET_B, Some(WALLET_A), "cancelled", 300, 12, later).await;
    bid(4, WALLET_B, Some(WALLET_A), "invalidated", 400, 13, later).await;
    bid(5, WALLET_B, Some(WALLET_A), "open", 500, 14, now_s - 10).await;
    // The fold met these before the nft walk reached them.
    bid(6, CARL, None, "open", 600, 50, later).await;
    bid(7, CARL, None, "open", 700, 150, later).await;
    for (token, block) in [(6, 40), (7, 140)] {
        sqlx::query(
            "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address) \
             VALUES ('matic', $1, 0, $1, 'transfer', $2, $2, $3, '0x0000000000000000000000000000000000000000', $4)",
        )
        .bind(block)
        .bind(&c)
        .bind(token)
        .bind(CREATOR)
        .execute(&pool)
        .await
        .unwrap();
    }
    let set_cursor = |indexer: &'static str, last: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id) \
                 VALUES ($1, 'matic', 1, $2, '0x' || repeat('0', 64), $2, $2, timezone('UTC', now()), true, 137) \
                 ON CONFLICT (indexer, network) DO UPDATE SET last_block = $2, fold_through = $2, folded_block = $2, folded_at = EXCLUDED.folded_at, full_history = true, chain_id = 137",
            )
            .bind(indexer)
            .bind(last)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let app = || market_router(state.clone());
    let ids = |body: &Value| -> Vec<(String, String, String)> {
        body["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["tokenId"].as_str().unwrap().to_string(),
                    b["status"].as_str().unwrap().to_string(),
                    b["seller"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let polygon = "/v1/bids?network=MATIC&sortBy=most_expensive";
    let (status, body) = get(app(), polygon).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "{body}"
    );
    set_cursor("sales", 200).await;
    let (status, body) = get(app(), polygon).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    // Both fresh, the sales walk ahead: bid 7 (block 150) has no seller yet.
    set_cursor("nft", 100).await;
    let (status, body) = get(app(), polygon).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "an unresolved seller in scope fails the read closed: {body}"
    );
    let (status, body) = get(app(), &format!("{polygon}&seller={CREATOR}")).await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "a seller filter cannot tell whether bid 7 is its: {body}"
    );
    let (status, body) = get(app(), &format!("{polygon}&bidder={WALLET_B}")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "bid 7 is out of this scope, as is the stray acceptance: {body}"
    );
    assert_eq!(
        ids(&body),
        vec![
            ("4".into(), "cancelled".into(), WALLET_A.into()),
            ("3".into(), "cancelled".into(), WALLET_A.into()),
            ("2".into(), "sold".into(), WALLET_A.into()),
            ("1".into(), "open".into(), WALLET_A.into()),
        ],
        "the expired bid is left out: {body}"
    );
    assert_eq!(body["data"]["total"], 4, "{body}");
    let first = &body["data"]["results"][3];
    assert_eq!(
        (
            first["id"].as_str().map(str::to_string),
            first["bidAddress"].as_str(),
            first["blockchainId"].as_str().map(str::to_string),
            first["blockNumber"].as_str(),
            first["fingerprint"].as_str(),
            first["price"].as_str(),
            first["createdAt"].as_i64(),
            first["updatedAt"].as_i64(),
            first["expiresAt"].as_i64(),
            first["chainId"].as_i64(),
        ),
        (
            Some(format!("{c}-1-{WALLET_B}")),
            Some(super::sales_index::BID_V2_MATIC),
            Some(format!("0x{:064x}", 110)),
            Some("11"),
            Some(""),
            Some("100"),
            Some(10_000),
            Some(11_000),
            Some(later * 1000),
            Some(137),
        ),
        "{body}"
    );
    // The nft walk reaches block 150: bid 7's seller is the owner at its block.
    // The stray bid without a seller does not fail the read.
    set_cursor("nft", 200).await;
    let (status, body) = get(app(), polygon).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body)[..2].to_vec(),
        vec![
            ("7".into(), "open".into(), CREATOR.into()),
            ("6".into(), "open".into(), CREATOR.into()),
        ],
        "{body}"
    );
    let (_, body) = get(app(), &format!("{polygon}&seller={CREATOR}&status=open")).await;
    assert_eq!(body["data"]["total"], 2, "{body}");
    let (_, body) = get(app(), "/v1/bids?network=MATIC&status=cancelled").await;
    assert_eq!(
        body["data"]["total"], 2,
        "a dropped bid counts as cancelled: {body}"
    );
    let (_, body) = get(app(), "/v1/bids?network=MATIC&status=sold").await;
    assert_eq!(
        ids(&body),
        vec![("2".into(), "sold".into(), WALLET_A.into())],
        "the stray acceptance is neither listed nor counted: {body}"
    );
    assert_eq!(body["data"]["total"], 1, "{body}");
    sqlx::query(
        "INSERT INTO shop.collection_projection (network, owned_at, projected_through) \
         VALUES ('matic', timezone('UTC', now()), 200)",
    )
    .execute(&pool)
    .await
    .unwrap();
    set_cursor("collections", 200).await;
    let sold = "/v1/bids?network=MATIC&status=sold";
    let (status, before_hand_back) = get(app(), sold).await;
    assert_eq!(status, StatusCode::OK, "{before_hand_back}");
    assert_eq!(before_hand_back["data"]["total"], 1, "{before_hand_back}");
    assert!(
        super::collections_projection::hand_back(&pool, super::chain_walk::ChainNet::Matic)
            .await
            .unwrap()
    );
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-mirror", "{body}");
    // Repopulating the catalogue is insufficient before the mirror publishes.
    catalogue(c.clone()).await;
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "collections-mirror", "{body}");
    publish_bid_collections(&pool, 137).await;
    let (status, after_hand_back) = get(app(), sold).await;
    assert_eq!(status, StatusCode::OK, "{after_hand_back}");
    assert_eq!(after_hand_back, before_hand_back);

    // An nft rewind the sales fold has not rechecked yet: the stored seller
    // of an open bid created past it is set aside and read again from the
    // rewound log, as the next fold will; an acceptance's seller stands.
    bid(8, WALLET_B, Some(WALLET_A), "open", 800, 60, later).await;
    bid(9, WALLET_B, Some(WALLET_A), "accepted", 900, 61, later).await;
    set_cursor("sales", 200).await;
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address) \
         VALUES ('matic', 55, 0, 55, 'transfer', $1, $1, 8, '0x0000000000000000000000000000000000000000', $2)",
    )
    .bind(&c)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ('matic', 50)")
        .execute(&pool)
        .await
        .unwrap();
    for (token, seller) in [(8, CREATOR), (9, WALLET_A)] {
        let (status, body) = get(
            app(),
            &format!("/v1/bids?network=MATIC&contractAddress={c}&tokenId={token}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["data"]["results"][0]["seller"], seller,
            "{token}: {body}"
        );
    }
    for (seller, total) in [(CREATOR, 1), (WALLET_A, 0)] {
        let (status, body) = get(
            app(),
            &format!("/v1/bids?network=MATIC&contractAddress={c}&tokenId=8&seller={seller}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["total"], total, "{body}");
    }
    sqlx::query("DELETE FROM shop.nft_bid WHERE network = 'matic' AND token_id IN (8, 9)")
        .execute(&pool)
        .await
        .unwrap();
    // The delete changed the book; its fold is published again.
    set_cursor("sales", 200).await;
    let (status, body) = get(app(), "/v1/bids?network=MATIC").await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(6)),
        "{body}"
    );
    // The book is read only at the sales walk's published fold. A walk that
    // advanced without folding leaves it at the published 200, still read; a
    // fold committed through 210 whose publication stalls (the walk reads
    // the head first) is not read until it is published.
    sqlx::query("UPDATE shop.chain_cursor SET last_block = 210 WHERE indexer = 'sales' AND network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::OK, "the walk advanced unfolded: {body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    sqlx::query(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, \
             token_id, bid_id, buyer, seller, price, expires_at, tx_hash) \
         VALUES ('matic', 10, 0, 10, 'bid_created', $1, $2, 1, $3, $4, NULL, 100, $6, '0x' || repeat('1', 64)), \
                ('matic', 210, 0, 210, 'bid_accepted', $1, $2, 1, $3, $4, $5, 100, NULL, '0x' || repeat('2', 64))",
    )
    .bind(super::sales_index::BID_V2_MATIC)
    .bind(&c)
    .bind(format!("0x{:064x}", 110))
    .bind(WALLET_B)
    .bind(WALLET_A)
    .bind(later)
    .execute(&pool)
    .await
    .unwrap();
    let ix = super::sales_index::SalesIndex::for_chain(137).unwrap();
    let owner = super::chain_walk::test_owner(&pool, &ix, &state.settings.market.indexes).await;
    super::sales_index::fold(&pool, Some(200), &owner)
        .await
        .unwrap();
    // Simulate a delayed head RPC by stopping before the publication steps.
    let (status, body) = get(app(), sold).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "a fold through 210 committed while 200 is published: {body}"
    );
    super::chain_walk::record_fold(&pool, &owner, 210)
        .await
        .unwrap();
    assert!(
        super::chain_walk::mark_folded(&pool, &ix, &owner, 210)
            .await
            .unwrap()
    );
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::OK, "published at 210: {body}");
    assert_eq!(
        ids(&body),
        vec![
            ("2".into(), "sold".into(), WALLET_A.into()),
            ("1".into(), "sold".into(), WALLET_A.into()),
        ],
        "{body}"
    );
    assert_eq!(body["data"]["total"], 2, "{body}");
    // A contract added to the walk late, its backfill done through block 40
    // of the 99 below its walk: the log holds a transfer at 35 but not yet
    // the one at 60, so the owner before a bid at 70 is not known.
    let late = contract_of(&tag(), 7);
    catalogue(late.clone()).await;
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block, backfilled_to_block) \
         VALUES ('matic', $1, 100, 10, 40)",
    )
    .bind(&late)
    .execute(&pool)
    .await
    .unwrap();
    let transfer = |block: i64, to: &'static str| {
        let (pool, late) = (pool.clone(), late.clone());
        async move {
            sqlx::query(
                "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address) \
                 VALUES ('matic', $1, 0, $1, 'transfer', $2, $2, 1, '0x0000000000000000000000000000000000000000', $3)",
            )
            .bind(block)
            .bind(late)
            .bind(to)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    transfer(35, WALLET_A).await;
    sqlx::query(
        "INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status, \
             created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at) \
         VALUES ('matic', $1, 1, $2, '0x' || lpad(to_hex(70), 64, '0'), NULL, 1000, $3, 'open', 70, 0, 70, 70, 0, 70)",
    )
    .bind(&late)
    .bind(CARL)
    .bind(later)
    .execute(&pool)
    .await
    .unwrap();
    set_cursor("sales", 210).await;
    let of_late =
        |seller: &str| format!("/v1/bids?network=MATIC&contractAddress={late}&seller={seller}");
    let (status, body) = get(app(), &of_late(WALLET_A)).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "the transfer at 35 is not the owner before the bid while the backfill is owed: {body}"
    );
    transfer(60, CREATOR).await;
    sqlx::query("UPDATE shop.nft_contract SET backfilled_to_block = 99 WHERE network = 'matic' AND contract_address = $1")
        .bind(&late)
        .execute(&pool)
        .await
        .unwrap();
    let (status, body) = get(app(), &of_late(WALLET_A)).await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(0)),
        "{body}"
    );
    let (status, body) = get(app(), &of_late(CREATOR)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![("1".into(), "open".into(), CREATOR.into())],
        "{body}"
    );
    // An old sales writer running after an upgraded writer commits the
    // same bid fold. The schema records its writes as pending. Its raw walk
    // leaves the existing publication readable until it changes the book.
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = 220 WHERE indexer = 'sales' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    sqlx::query(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, \
             token_id, bid_id, buyer, price, expires_at, tx_hash) \
         VALUES ('matic', 50, 0, 50, 'bid_created', $1, $2, 6, $3, $4, 600, $5, '0x' || repeat('3', 64)), \
                ('matic', 220, 0, 220, 'bid_cancelled', $1, $2, 6, $3, $4, NULL, NULL, '0x' || repeat('4', 64))",
    )
    .bind(super::sales_index::BID_V2_MATIC)
    .bind(&c)
    .bind(format!("0x{:064x}", 650))
    .bind(CARL)
    .bind(later)
    .execute(&pool)
    .await
    .unwrap();
    let legacy_owner =
        super::chain_walk::test_owner(&pool, &ix, &state.settings.market.indexes).await;
    let mut tx = pool.begin().await.unwrap();
    super::sales_index::fold_in(&mut tx, Some(210), &legacy_owner)
        .await
        .unwrap();
    legacy_owner.check(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    let cancelled =
        format!("/v1/bids?network=MATIC&contractAddress={c}&tokenId=6&status=cancelled");
    let (status, body) = get(app(), &cancelled).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "sales-index", "{body}");

    super::chain_walk::record_fold(&pool, &legacy_owner, 220)
        .await
        .unwrap();
    assert!(
        super::chain_walk::mark_folded(&pool, &ix, &legacy_owner, 220)
            .await
            .unwrap()
    );
    let (status, body) = get(app(), &cancelled).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        ids(&body),
        vec![("6".into(), "cancelled".into(), CREATOR.into())]
    );
    assert_eq!(body["data"]["total"], 1, "{body}");

    let (status, body) = get(app(), &format!("{sold}&sortBy=recently_updated&limit=1")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["results"][0]["tokenId"], "1", "{body}");
    assert_eq!(body["data"]["total"], 2, "{body}");

    // ERC721BidV2 price and expiry are full-width on chain. The SQL window
    // and final merge must rank the same bid first for every requested limit.
    const WIDE_PRICE: &str = "340282366920938463463374607431768211456";
    sqlx::query(
        "UPDATE shop.nft_bid SET price = $2::numeric, expires_at = $3 \
         WHERE network = 'matic' AND contract_address = $1 AND token_id = 1",
    )
    .bind(&c)
    .bind(WIDE_PRICE)
    .bind(i64::MAX)
    .execute(&pool)
    .await
    .unwrap();
    // A fold can write a bid at the same height as the current publication.
    // A matching height is insufficient until the writer republishes it.
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "sales-index", "{body}");
    assert!(
        super::chain_walk::mark_folded(&pool, &ix, &legacy_owner, 220)
            .await
            .unwrap()
    );
    for limit in [1, 2] {
        let url = format!("/v1/bids?network=MATIC&status=sold&sortBy=most_expensive&limit={limit}");
        let (status, body) = get(app(), &url).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["total"], 2, "{body}");
        let results = body["data"]["results"].as_array().unwrap();
        assert_eq!(results.len(), limit);
        assert_eq!(results[0]["tokenId"], "1", "{body}");
        assert_eq!(results[0]["price"], WIDE_PRICE, "{body}");
        assert_eq!(results[0]["expiresAt"], i64::MAX, "{body}");
    }
    sqlx::raw_sql(
        "ALTER TABLE shop.bid_seller_recheck RENAME TO saved_bid_seller_recheck;
         CREATE FUNCTION shop.bid_snapshot_error() RETURNS bigint LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private fixture detail' USING ERRCODE = '57014'; END;
         $$;
         CREATE VIEW shop.bid_seller_recheck AS
           SELECT 'matic'::text AS network, shop.bid_snapshot_error() AS from_block;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("statement bound"), "{body}");
    assert!(!message.contains("private fixture detail"), "{body}");

    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION shop.bid_snapshot_error() RETURNS bigint LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private fixture detail'; END;
         $$;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), sold).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["message"], "database error", "{body}");

    own.drop().await;
}

/// On the Sepolia/Amoy pair a walking node with the sales index serves
/// Polygon's legacy bids from the book, never from the subgraph: before
/// publication the read names the sales index; after it, only bids on the
/// collections the nft index walks on Amoy (of that chain and verified on
/// it), with Amoy's `chainId` and bid contract.
#[tokio::test]
async fn amoy_bids_come_from_the_bid_book_of_the_served_catalogue() {
    use super::chain_walk::ChainNet;
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some(own) = super::tests::support::OwnDb::create("amoy_bids").await else {
        return;
    };
    publish_bid_collections(&own.pool, 80_002).await;
    let mut settings = super::owned_items::test_support::walking(market_settings(&url, &url, true));
    settings.eth_network = "sepolia".into();
    settings.market.indexes.chain_id_ethereum = ChainNet::Ethereum.testnet_chain_id();
    settings.market.indexes.chain_id_matic = ChainNet::Matic.testnet_chain_id();
    settings.market.indexes.sales_enabled = true;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(super::bids::book_here(&state));
    let pool = own.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let app = || market_router(state.clone());
    let uri = "/v1/bids?network=MATIC";
    let (status, body) = get(app(), uri).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "{body}"
    );
    for indexer in ["sales", "nft"] {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ($1, 'matic', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 80002)",
        )
        .bind(indexer)
        .execute(&pool)
        .await
        .unwrap();
    }
    let t = tag();
    let (verified, unverified) = (contract_of(&t, 1), contract_of(&t, 2));
    for (contract, checked, bid) in [(&verified, true, 10i64), (&unverified, false, 11)] {
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified) \
             SELECT 'matic', $1, 80002, 'Pirates', $2, $2, 'urn:decentraland:amoy:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now()), $3",
        )
        .bind(contract)
        .bind(CREATOR)
        .bind(checked)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status, \
                 created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at) \
             VALUES ('matic', $1, 1, $2, '0x' || lpad(to_hex($5), 64, '0'), $3, 100, $4, 'open', 10, 0, 10, 10, 0, 10)",
        )
        .bind(contract)
        .bind(WALLET_B)
        .bind(WALLET_A)
        .bind(chrono::Utc::now().timestamp() + 86_400)
        .bind(bid)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) \
         WHERE indexer = 'sales' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let results = body["data"]["results"].as_array().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|b| (
                b["contractAddress"].as_str().unwrap().to_string(),
                b["chainId"].as_i64(),
                b["bidAddress"].as_str().map(str::to_string),
            ))
            .collect::<Vec<_>>(),
        vec![(
            verified.clone(),
            Some(80_002),
            super::sales_index::SalesIndex::for_chain(80_002).map(|i| i.bid_contract().to_string()),
        )],
        "only the verified Amoy collection, on Amoy: {body}"
    );
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert!(
        !up.requests.lock().unwrap().iter().any(|e| e == "bids"),
        "no Polygon bid read asks the subgraph: {:?}",
        up.requests.lock().unwrap()
    );
    // Sepolia's legacy bids come from the book too, on Sepolia's chain and
    // bid contract, beside Amoy's, with no subgraph read.
    let sepolia = super::nft_index::deployments::Deployments::for_chain(
        ChainNet::Ethereum,
        ChainNet::Ethereum.testnet_chain_id(),
    )
    .and_then(|d| d.land)
    .unwrap();
    let v1 = contract_of(&t, 3);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,folded_block,folded_at,full_replay_started)
         VALUES ('ethereum-sepolia','{land}','{estate}',100,100,timezone('UTC',now()),true);
         INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id)
         VALUES ('sales', 'ethereum', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 11155111),
                ('nft', 'ethereum', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 11155111);
         INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified)
         VALUES ('ethereum', '{v1}', 11155111, 'Halloween', '{CREATOR}', '{CREATOR}', 'urn:decentraland:sepolia:collections-v1:halloween', true, true, false, 1, 1, 1, timezone('UTC', now()), true);
         INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status,
             created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at)
         VALUES ('ethereum', '{v1}', 1, '{WALLET_B}', '0x' || lpad(to_hex(12), 64, '0'), '{WALLET_A}', 100, {expires}, 'open', 10, 0, 10, 10, 0, 10)",
        land = sepolia.land_registry.to_lowercase(),
        estate = sepolia.estate_registry.to_lowercase(),
        expires = chrono::Utc::now().timestamp() + 86_400,
    )))
    .execute(&pool)
    .await
    .unwrap();
    publish_bids(&pool, "ethereum").await;
    // Ethereum's collection membership comes from the mirror's complete pass.
    mirror_passes(&pool, "ethereum", Some(11155111)).await;
    let (status, body) = get(app(), "/v1/bids").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut chains: Vec<(String, Option<i64>, Option<String>)> = body["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b["network"].as_str().unwrap().to_string(),
                b["chainId"].as_i64(),
                b["bidAddress"].as_str().map(str::to_string),
            )
        })
        .collect();
    chains.sort();
    assert_eq!(
        chains,
        vec![
            (
                "ETHEREUM".to_string(),
                Some(11_155_111),
                Some("0x2c2835b95852fd975e087b3b25297322728792e2".to_string())
            ),
            (
                "MATIC".to_string(),
                Some(80_002),
                super::sales_index::SalesIndex::for_chain(80_002)
                    .map(|i| i.bid_contract().to_string())
            ),
        ],
        "{body}"
    );
    assert!(
        !up.requests.lock().unwrap().iter().any(|e| e == "bids"),
        "no bid read asks the subgraph: {:?}",
        up.requests.lock().unwrap()
    );
    let networks = |body: &Value| -> Vec<String> {
        let mut out: Vec<String> = body["data"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["network"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    };
    // The networks' pages merge on full-width prices: a Sepolia bid above
    // u128, expiring at the decoder's ceiling, ranks first at every limit.
    const WIDE_PRICE: &str = "340282366920938463463374607431768211456";
    sqlx::query(
        "UPDATE shop.nft_bid SET price = $1::numeric, expires_at = $2 \
         WHERE network = 'ethereum' AND contract_address = $3",
    )
    .bind(WIDE_PRICE)
    .bind(i64::MAX)
    .bind(&v1)
    .execute(&pool)
    .await
    .unwrap();
    publish_bids(&pool, "ethereum").await;
    for limit in [1, 2] {
        let url = format!("/v1/bids?sortBy=most_expensive&limit={limit}");
        let (status, body) = get(app(), &url).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["total"], 2, "{body}");
        let results = body["data"]["results"].as_array().unwrap();
        assert_eq!(results.len(), limit, "{body}");
        assert_eq!(
            (results[0]["network"].as_str(), results[0]["price"].as_str()),
            (Some("ETHEREUM"), Some(WIDE_PRICE)),
            "{body}"
        );
    }
    // A rolling upgrade: an older sales writer folds an acceptance into the
    // Amoy book at 210 and stamps nothing. The read of both networks fails
    // closed on the sales index rather than serve it under the publication
    // at 200, and serves it once a fold is published again.
    sqlx::query(
        "UPDATE shop.nft_bid SET status = 'accepted', updated_block = 210, updated_at = 210 \
         WHERE network = 'matic' AND contract_address = $1",
    )
    .bind(&verified)
    .execute(&pool)
    .await
    .unwrap();
    let open = "/v1/bids?status=open";
    let (status, body) = get(app(), open).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "{body}"
    );
    publish_bids(&pool, "matic").await;
    let (status, body) = get(app(), open).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(networks(&body), vec!["ETHEREUM".to_string()], "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    // Polygon's catalogue is handed back to the mirror: its rows and its
    // pass clear together while the nft and sales indexes stay ready. The
    // read of both networks names the missing source; it does not answer
    // Sepolia's bids alone with Amoy's left out of the page and the total.
    sqlx::query("DELETE FROM shop.collections WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE shop.mirror_state SET last_complete_pass_at = NULL \
         WHERE mirror = 'collections' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), "/v1/bids").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("collections-mirror")),
        "{body}"
    );
    sqlx::query(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified) \
         SELECT 'matic', $1, 80002, 'Pirates', $2, $2, 'urn:decentraland:amoy:collections-v2:' || $1, true, true, false, 1, 1, 1, timezone('UTC', now()), true",
    )
    .bind(&verified)
    .bind(CREATOR)
    .execute(&pool)
    .await
    .unwrap();
    publish_bid_collections(&pool, 80_002).await;
    let (status, body) = get(app(), "/v1/bids").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        networks(&body),
        vec!["ETHEREUM".to_string(), "MATIC".to_string()],
        "{body}"
    );
    assert_eq!(body["data"]["total"], 2, "{body}");
    own.drop().await;
}

#[tokio::test]
async fn mirrored_land_and_estate_bids_use_the_land_owner_without_an_nft_publication() {
    let graph = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&graph).await else {
        return;
    };
    let pool = &own.pool;
    use crate::land_authz::LAND_MAINNET;

    super::trade_events::tests::publish_cursors(pool).await;
    sqlx::query(
        "INSERT INTO land_authz.index_cursor (network, land_registry, estate_registry, last_block, \
                                             folded_block, folded_at, full_replay_started) \
         VALUES ($1, $2, $3, 100, 100, timezone('UTC', now()), true)",
    )
    .bind(LAND_MAINNET.network)
    .bind(LAND_MAINNET.land_registry)
    .bind(LAND_MAINNET.estate_registry)
    .execute(pool)
    .await
    .unwrap();
    let graph_backed = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&graph, &graph, true),
    ));
    graph_backed
        .test_allow_loopback
        .store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&graph_backed));
    let apps = [market_router(state), market_router(graph_backed)];
    for (contract, token, owner, x, y) in [
        (
            LAND_MAINNET.land_registry,
            77i64,
            WALLET_A,
            Some(0),
            Some(77),
        ),
        (LAND_MAINNET.estate_registry, 500, WALLET_B, None, None),
    ] {
        sqlx::query(
            "INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
             VALUES ($1, $2::bigint, $3, $4, $5, 100, 0)",
        )
        .bind(contract)
        .bind(token)
        .bind(x)
        .bind(y)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
        // A row under the LAND registry must not displace the LAND owner.
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                                   transferred_block, transferred_log, transferred_at) \
             VALUES ('ethereum', $1, $2::bigint, $3, 10, 10, 100, 0, 100)",
        )
        .bind(contract)
        .bind(token)
        .bind(CREATOR)
        .execute(pool)
        .await
        .unwrap();
        let (trade, _) = insert_trade_on(
            pool,
            "ETHEREUM",
            1,
            "bid",
            CREATOR,
            Asset {
                asset_type: 1,
                contract: "0x2222222222222222222222222222222222222222".into(),
                value: "100".into(),
            },
            Asset {
                asset_type: 3,
                contract: contract.into(),
                value: token.to_string(),
            },
        )
        .await;
        // An itemId filter selects the mirror leg, whose LAND dependency
        // does not extend to the native book's sales and transfer logs.
        let url =
            format!("/v1/bids?network=ETHEREUM&contractAddress={contract}&itemId=0&seller={owner}");
        sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now()) - interval '2 hours'")
            .execute(pool)
            .await
            .unwrap();
        for app in &apps {
            let (status, body) = get(app.clone(), &url).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
            assert_eq!(body["source"], "land-authz-index", "{body}");
        }
        sqlx::query("UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now())")
            .execute(pool)
            .await
            .unwrap();
        for app in &apps {
            let (status, body) = get(app.clone(), &url).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["data"]["total"], 1, "{body}");
            assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
            assert_eq!(body["data"]["results"][0]["seller"], owner, "{body}");
        }
    }

    let land = LAND_MAINNET.land_registry;
    let url =
        format!("/v1/bids?network=ETHEREUM&contractAddress={land}&itemId=0&seller={WALLET_A}");
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE shop.projection_write IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let (status, body) = get(apps[0].clone(), &url).await;
    lock.rollback().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["seller"], WALLET_A, "{body}");

    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE land_authz.index_cursor IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let (status, body) = get(apps[1].clone(), &url).await;
    lock.rollback().await.unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "land-authz-index", "{body}");

    // A graph-backed reader can be configured for a different LAND chain
    // from the chain its local trade mirror serves.
    let sepolia = crate::land_authz::LAND_SEPOLIA;
    sqlx::query(
        "UPDATE land_authz.index_cursor SET network = $1, land_registry = $2, estate_registry = $3, \
             folded_at = timezone('UTC', now())",
    )
    .bind(sepolia.network)
    .bind(sepolia.land_registry)
    .bind(sepolia.estate_registry)
    .execute(pool)
    .await
    .unwrap();
    let wrong_land_settings = Settings {
        eth_network: "sepolia".into(),
        eth_collections_subgraph_url: Some(graph),
        data_writes_enabled: true,
        ..Settings::for_tests()
    };
    wrong_land_settings.check_writer_pair().unwrap();
    let wrong_land = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        wrong_land_settings,
    ));
    wrong_land
        .test_allow_loopback
        .store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&wrong_land));
    let app = market_router(wrong_land);
    let (status, body) = get(app.clone(), &url).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "land-authz-index", "{body}");
    let (status, body) = get(app, &format!("{url}&tokenId=78")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 0, "{body}");
    own.drop().await;
}

#[tokio::test]
async fn a_mirrored_ethereum_nft_bid_read_skips_the_land_cursor() {
    let graph = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&graph).await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let contract = contract_of(&tag(), 1);
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                               transferred_block, transferred_log, transferred_at) \
         VALUES ('ethereum', $1, 1, $2, 10, 10, 100, 0, 100)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, \
                                      fold_through, folded_block, folded_at, full_history, chain_id) \
         VALUES ('nft', 'ethereum', 1, 100, 100, 100, timezone('UTC', now()), true, 1)",
    )
    .execute(pool)
    .await
    .unwrap();
    let (trade, _) = insert_trade_on(
        pool,
        "ETHEREUM",
        1,
        "bid",
        CREATOR,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "100".into(),
        },
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: "1".into(),
        },
    )
    .await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE land_authz.index_cursor IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let (status, body) = get(
        market_router(state),
        &format!("/v1/bids?network=ETHEREUM&contractAddress={contract}&itemId=0&seller={WALLET_A}"),
    )
    .await;
    lock.rollback().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
    assert_eq!(body["data"]["results"][0]["seller"], WALLET_A, "{body}");
    own.drop().await;
}

#[tokio::test]
async fn a_mirrored_token_bid_waits_for_its_sellers_nft_publication() {
    let graph = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&graph).await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let c = contract_of(&tag(), 1);
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                               transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', $1, 1, $2, 10, 10, 100, 0, 100)",
    )
    .bind(&c)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    for indexer in ["nft", "sales"] {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, \
                                          fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ($1, 'matic', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 137)",
        )
        .bind(indexer)
        .execute(pool)
        .await
        .unwrap();
    }
    let (trade, _) = insert_trade(
        pool,
        "bid",
        CREATOR,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "100".into(),
        },
        Asset {
            asset_type: 3,
            contract: c.clone(),
            value: "1".into(),
        },
    )
    .await;
    let url = |seller| format!("/v1/bids?network=MATIC&contractAddress={c}&seller={seller}");
    let app = market_router(state);
    let (status, body) = get(app.clone(), &url(WALLET_A)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
    let (status, body) = get(app.clone(), &url(WALLET_B)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 0, "{body}");

    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = 201 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), &url(WALLET_A)).await;
    assert_eq!(status, StatusCode::OK, "raw advance: {body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    let publish = || {
        sqlx::query(
            "UPDATE shop.chain_cursor SET fold_through = last_block, folded_block = last_block, \
                 folded_at = timezone('UTC', now()) WHERE indexer = 'nft' AND network = 'matic'",
        )
        .execute(pool)
    };
    publish().await.unwrap();
    sqlx::query("UPDATE shop.nft SET owner = $2 WHERE network = 'matic' AND contract_address = $1 AND token_id = 1")
        .bind(&c)
        .bind(WALLET_B)
        .execute(pool)
        .await
        .unwrap();

    // Both seller scopes wait for the NFT publication, even when the
    // pending owner would remove the only bid from the previous seller.
    let recorder = dcl_metrics::Registry::new(&[super::bids::FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder();
    let handle = recorder.handle();
    let recording = dcl_metrics::set_default_local_recorder(&recorder);
    for seller in [WALLET_A, WALLET_B] {
        let (status, body) = get(app.clone(), &url(seller)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["source"], "nft-index", "{body}");
    }
    drop(recording);
    let metrics = handle.render();
    assert!(
        metrics.contains("catalyst_shop_bid_nft_unavailable_reads_total{network=\"matic\"} 2"),
        "{metrics}"
    );
    publish().await.unwrap();
    let (status, body) = get(app.clone(), &url(WALLET_A)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 0, "{body}");
    let (status, body) = get(app.clone(), &url(WALLET_B)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
    assert_eq!(body["data"]["results"][0]["seller"], WALLET_B, "{body}");
    // Token 1 derives item 0. The itemId filter skips the legacy book,
    // but it still matches this ERC721 bid and needs its seller's NFT fold.
    let item = format!("{}&itemId=0", url(WALLET_B));
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '2 hours' \
         WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), &item).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "nft-index", "{body}");

    sqlx::query(
        "UPDATE shop.chain_cursor SET chain_id = 80002 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    publish().await.unwrap();
    let (status, body) = get(app.clone(), &item).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "nft-index", "{body}");
    sqlx::query(
        "UPDATE shop.chain_cursor SET chain_id = 137 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    publish().await.unwrap();
    let (status, body) = get(app, &item).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["seller"], WALLET_B, "{body}");

    own.drop().await;
}

/// The Ethereum side of the mirrored token-bid gates. `itemId=0` skips the
/// legacy book, so only the mirror leg and its ownership proofs are in play:
/// a collection token's seller needs the nft fold fresh and published on the
/// read's snapshot, and a LAND token's (from `land_authz.token_right`) the
/// land-authz index ready there, each failing closed only for the bids in
/// the read's scope that depend on it.
#[tokio::test]
async fn a_mirrored_ethereum_bid_waits_for_its_sellers_fresh_published_owner() {
    let graph = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&graph).await else {
        return;
    };
    let pool = &own.pool;
    super::trade_events::tests::publish_cursors(pool).await;
    let c = contract_of(&tag(), 1);
    let land = crate::land_authz::LAND_REGISTRY_MAINNET.to_lowercase();
    let estate = crate::land_authz::ESTATE_REGISTRY_MAINNET.to_lowercase();
    const CARL: &str = "0xdddddddddddddddddddddddddddddddddddddddd";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,last_block_hash,folded_block,folded_at,full_replay_started)
         VALUES ('ethereum-mainnet','{land}','{estate}',100,'0x' || repeat('a', 64),100,timezone('UTC',now()),true);
         INSERT INTO land_authz.token_right (token_address, token_id, owner, updated_block, updated_log)
         VALUES ('{land}', 5, '{CARL}', 40, 0);
         INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id)
         VALUES ('nft', 'ethereum', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 1);
         INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum', '{c}', 1, '{WALLET_A}', 10, 10, 100, 0, 100);"
    )))
    .execute(pool)
    .await
    .unwrap();
    let mana = || Asset {
        asset_type: 1,
        contract: "0x2222222222222222222222222222222222222222".into(),
        value: "100".into(),
    };
    let token = |contract: &str, id: &str| Asset {
        asset_type: 3,
        contract: contract.to_string(),
        value: id.into(),
    };
    let (trade, _) =
        insert_trade_on(pool, "ETHEREUM", 1, "bid", CREATOR, mana(), token(&c, "1")).await;
    let (land_trade, _) = insert_trade_on(
        pool,
        "ETHEREUM",
        1,
        "bid",
        CREATOR,
        mana(),
        token(&land, "5"),
    )
    .await;
    // Fixtures written since the last publication are pending writes.
    let publish = || {
        sqlx::query(
            "UPDATE shop.chain_cursor SET fold_through = last_block, folded_block = last_block, \
                 folded_at = timezone('UTC', now()) WHERE indexer = 'nft' AND network = 'ethereum'",
        )
        .execute(pool)
    };
    publish().await.unwrap();
    let url = |seller: &str| {
        format!("/v1/bids?network=ETHEREUM&itemId=0&contractAddress={c}&seller={seller}")
    };
    let land_url = format!("/v1/bids?network=ETHEREUM&itemId=0&contractAddress={land}");
    let app = market_router(state);
    let served = |body: &Value, total: i64, trade: &str, seller: &str| {
        assert_eq!(body["data"]["total"], total, "{body}");
        if total > 0 {
            assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
            assert_eq!(body["data"]["results"][0]["seller"], seller, "{body}");
        }
    };
    let (status, body) = get(app.clone(), &url(WALLET_A)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 1, &trade, WALLET_A);
    let (status, body) = get(app.clone(), &land_url).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 1, &land_trade, CARL);

    // A pending owner correction at the published height (Auditor 2's
    // fd1de28f9 finding, on Ethereum): both seller scopes wait.
    sqlx::query("UPDATE shop.nft SET owner = $2 WHERE network = 'ethereum' AND contract_address = $1 AND token_id = 1")
        .bind(&c)
        .bind(WALLET_B)
        .execute(pool)
        .await
        .unwrap();
    for seller in [WALLET_A, WALLET_B] {
        let (status, body) = get(app.clone(), &url(seller)).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
            "{body}"
        );
    }
    publish().await.unwrap();
    let (status, body) = get(app.clone(), &url(WALLET_A)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 0, "", "");
    let (status, body) = get(app.clone(), &url(WALLET_B)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 1, &trade, WALLET_B);

    // An expired nft publication with nothing pending (Auditor 2's
    // a050cacf5 finding, on Ethereum).
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '2 hours' \
         WHERE indexer = 'nft' AND network = 'ethereum'",
    )
    .execute(pool)
    .await
    .unwrap();
    let (status, body) = get(app.clone(), &url(WALLET_B)).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index")),
        "{body}"
    );
    publish().await.unwrap();
    let (status, body) = get(app.clone(), &url(WALLET_B)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 1, &trade, WALLET_B);

    // The LAND bid's seller is the land-authz fold's: a stale land index, or
    // one with an event past its fold, fails it closed, while the collection
    // bid's page, which does not depend on it, keeps answering.
    for unready in [
        "UPDATE land_authz.index_cursor SET folded_at = timezone('UTC', now()) - interval '2 hours'",
        // The walk recorded a transfer at 150 and has not folded it yet.
        "INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account) \
         VALUES (150, 0, 150, (SELECT land_registry FROM land_authz.index_cursor), 'transfer', 5, '0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee'); \
         UPDATE land_authz.index_cursor SET last_block = 150",
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(unready.to_string()))
            .execute(pool)
            .await
            .unwrap();
        let (status, body) = get(app.clone(), &land_url).await;
        assert_eq!(
            (status, body["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
            "{unready}: {body}"
        );
        let (status, body) = get(app.clone(), &url(WALLET_B)).await;
        assert_eq!(status, StatusCode::OK, "{unready}: {body}");
        served(&body, 1, &trade, WALLET_B);
        sqlx::raw_sql(
            "DELETE FROM land_authz.authz_event WHERE block_number = 150; \
             UPDATE land_authz.index_cursor SET last_block = 100, folded_at = timezone('UTC', now())",
        )
        .execute(pool)
        .await
        .unwrap();
    }
    let (status, body) = get(app, &land_url).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    served(&body, 1, &land_trade, CARL);
    own.drop().await;
}

#[tokio::test]
async fn item_only_bids_on_a_walker_do_not_require_an_ethereum_graph() {
    let Some(own) = super::tests::support::OwnDb::create("item_only_bids").await else {
        return;
    };
    let url = serve_empty_graph().await;
    let mut settings = super::owned_items::test_support::walking(market_settings(&url, &url, true));
    settings.eth_collections_subgraph_url = None;
    settings.market.indexes.sales_enabled = true;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(super::bids::book_here(&state));
    super::trade_events::tests::publish_cursors(&own.pool).await;
    let (trade, _) = insert_trade(
        &own.pool,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 4,
            contract: contract_of(&tag(), 2),
            value: "3".into(),
        },
    )
    .await;
    let (status, body) = get(market_router(state), "/v1/bids?itemId=3").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
    own.drop().await;
}

/// A mirror bid on an item takes its seller (the item's creator) only from
/// an item of the trade's chain, verified there on a testnet: an item row of
/// another chain under the same network, contract and id names no seller.
/// On a node that does not walk the indexes the readiness and the rows are
/// one short snapshot read beside the subgraph.
#[tokio::test]
async fn an_item_bid_takes_its_creator_from_an_item_of_its_chain() {
    let Some(own) = super::tests::support::OwnDb::create("item_bid_creator").await else {
        return;
    };
    let url = serve_empty_graph().await;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&state));
    let pool = own.pool.clone();
    super::trade_events::tests::publish_cursors(&pool).await;
    let c = contract_of(&tag(), 1);
    insert_trade(
        &pool,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 4,
            contract: c.clone(),
            value: "3".into(),
        },
    )
    .await;
    let mut sellers = Vec::new();
    for chain in [80_002, 137] {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, \
                 price, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 3, $2, 'wearable_v2', 'urn:decentraland:matic:collections-v2:' || $1 || ':3', $3, 'common', 1, 1, 0, 0, 'Hat', 'hat', 1, 1, 1, timezone('UTC', now())) \
             ON CONFLICT (network, contract_address, item_id) DO UPDATE SET chain_id = EXCLUDED.chain_id",
        )
        .bind(&c)
        .bind(chain)
        .bind(CREATOR)
        .execute(&pool)
        .await
        .unwrap();
        let (status, body) = get(
            market_router(state.clone()),
            &format!("/v1/bids?bidder={WALLET_B}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sellers.push(
            body["data"]["results"][0]["seller"]
                .as_str()
                .map(str::to_string),
        );
    }
    assert_eq!(
        sellers,
        vec![Some(String::new()), Some(CREATOR.to_string())],
        "an Amoy item row names no seller for a chain-137 bid; the chain-137 row does"
    );
    own.drop().await;
}

/// Publishes the bid book of `network` as written so far, after a test's
/// fixtures: the sales publication set again where it stands, which
/// acknowledges the book writes pending since (`shop.projection_write`).
async fn publish_bids(pool: &PgPool, network: &str) {
    sqlx::query(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) \
         WHERE indexer = 'sales' AND network = $1 AND folded_block IS NOT NULL",
    )
    .bind(network)
    .execute(pool)
    .await
    .unwrap();
}

/// Ethereum's legacy bids on a walking node come from `shop.nft_bid` too,
/// never from the subgraph, once the sales walk's bid history is complete:
/// a v1 collection's and the registries' bids, with the subgraph's wire
/// (fingerprint, bid contract, chain). A LAND or estate seller comes from
/// the land-authz log; one past its published block fails the read closed
/// with that index's envelope. A bid outside the catalogue is out of scope.
#[tokio::test]
async fn ethereum_bids_come_from_the_bid_book_with_land_sellers_from_the_land_index() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_with_the_bid_book(&url).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    assert!(super::bids::book_here(&state));
    let pool = state.pool.clone();
    let land = crate::land_authz::LAND_REGISTRY_MAINNET.to_lowercase();
    let estate = crate::land_authz::ESTATE_REGISTRY_MAINNET.to_lowercase();
    let t = tag();
    let (wearables, stray) = (contract_of(&t, 1), contract_of(&t, 2));
    const CARL: &str = "0xdddddddddddddddddddddddddddddddddddddddd";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.index_cursor(network,land_registry,estate_registry,last_block,last_block_hash,folded_block,folded_at,full_replay_started)
         VALUES ('ethereum-mainnet','{land}','{estate}',100,'0x' || repeat('a', 64),100,timezone('UTC',now()),true);
         INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id)
         VALUES ('sales', 'ethereum', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 1),
                ('nft', 'ethereum', 1, 200, '0x' || repeat('0', 64), 200, 200, timezone('UTC', now()), true, 1);
         -- The sales walk, ahead at 200, hashed block 100 as the land walk did.
         INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         VALUES ('sales', 'ethereum', 100, '0x' || repeat('a', 64), 100);
         INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at)
         VALUES ('ethereum', '{wearables}', 1, 'Halloween', '{CREATOR}', '{CREATOR}', 'urn:decentraland:ethereum:collections-v1:halloween', true, true, false, 1, 1, 1, timezone('UTC', now()));
         INSERT INTO land_authz.authz_event (block_number, log_index, block_time, token_address, kind, token_id, account)
         VALUES (40, 0, 40, '{land}', 'transfer', 5, '{CARL}')"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let later = chrono::Utc::now().timestamp() + 86_400;
    let bid = |contract: String,
               token: i64,
               seller: Option<&'static str>,
               block: i64,
               fingerprint: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status, \
                     created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at, fingerprint) \
                 VALUES ('ethereum', $1, $2, $3, '0x' || lpad(to_hex($2 * 1000 + $5), 64, '0'), $4, 100, $6, 'open', $5, 0, $5, $5, 0, $5, $7)",
            )
            .bind(contract)
            .bind(token)
            .bind(WALLET_B)
            .bind(seller)
            .bind(block)
            .bind(later)
            .bind(fingerprint)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    bid(wearables.clone(), 1, Some(WALLET_A), 10, Some("0xabcd")).await;
    bid(land.clone(), 5, None, 50, None).await;
    bid(stray.clone(), 1, None, 60, Some("0x")).await;
    publish_bids(&pool, "ethereum").await;
    // Ethereum's collection membership comes from the mirror's complete pass.
    mirror_passes(&pool, "ethereum", Some(1)).await;
    let app = || market_router(state.clone());
    let uri = "/v1/bids?network=ETHEREUM";
    // The walk passed bids before it kept their lifecycle: not read yet.
    let (status, body) = get(app(), uri).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("sales-index")),
        "{body}"
    );
    sqlx::query(
        "INSERT INTO shop.worker_progress (worker, scope, position, ceiling, key_position, key_ceiling) \
         VALUES ('ethereum_bid_history', 1, 100, 100, ARRAY[NULL, '0'], ARRAY['200', '0x' || repeat('0', 64)])",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), uri).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    type Row = (String, String, String, Option<String>, Option<i64>);
    let mut results: Vec<Row> = body["data"]["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b["contractAddress"].as_str().unwrap().to_string(),
                b["seller"].as_str().unwrap().to_string(),
                b["fingerprint"].as_str().unwrap().to_string(),
                b["bidAddress"].as_str().map(str::to_string),
                b["chainId"].as_i64(),
            )
        })
        .collect();
    results.sort();
    let bid_contract = Some(super::ethereum_sales::ERC721_BID.to_string());
    let mut expected = vec![
        (
            wearables.clone(),
            WALLET_A.to_string(),
            "0xabcd".to_string(),
            bid_contract.clone(),
            Some(1),
        ),
        (
            land.clone(),
            CARL.to_string(),
            "0x".to_string(),
            bid_contract.clone(),
            Some(1),
        ),
    ];
    expected.sort();
    assert_eq!(results, expected, "{body}");
    assert_eq!(
        body["data"]["total"], 2,
        "the stray bid is out of scope: {body}"
    );
    let (_, body) = get(app(), &format!("{uri}&seller={CARL}")).await;
    assert_eq!(body["data"]["total"], 1, "{body}");
    let names = super::nft_index::DCL_REGISTRAR;
    // The two branches split at the transfer, before either bid. One bid
    // has no stored seller and the other has the seller inferred by the fold.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         VALUES ('sales', 'ethereum', 39, '0x' || repeat('9', 64), 39),
                ('nft', 'ethereum', 39, '0x' || repeat('9', 64), 39),
                ('sales', 'ethereum', 40, '0x' || repeat('3', 64), 40),
                ('nft', 'ethereum', 40, '0x' || repeat('4', 64), 40),
                ('sales', 'ethereum', 50, '0x' || repeat('c', 64), 50);
         UPDATE shop.chain_cursor SET last_block_hash = '0x' || repeat('b', 64)
         WHERE indexer = 'nft' AND network = 'ethereum';
         INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter,
                                     contract_address, token_id, from_address, to_address)
         VALUES ('ethereum', 40, 1, 40, 'transfer', '{wearables}', '{wearables}', 88, '{CREATOR}', '{CARL}'),
                ('ethereum', 40, 2, 40, 'transfer', '{names}', '{names}', 89, '{CREATOR}', '{CARL}')"
    )))
    .execute(&pool)
    .await
    .unwrap();
    bid(wearables.clone(), 88, None, 50, None).await;
    bid(names.to_string(), 89, Some(CARL), 50, None).await;
    bid(wearables.clone(), 90, Some(CARL), 50, None).await;
    sqlx::query(
        "UPDATE shop.nft_bid SET status = 'accepted' WHERE network = 'ethereum' AND token_id = 90",
    )
    .execute(&pool)
    .await
    .unwrap();
    publish_bids(&pool, "ethereum").await;

    for (contract, token) in [(wearables.as_str(), 88), (names, 89)] {
        for seller in [CARL, WALLET_A] {
            let scoped =
                format!("{uri}&contractAddress={contract}&tokenId={token}&seller={seller}");
            let (status, body) = get(app(), &scoped).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{scoped}: {body}");
            assert_eq!(body["source"], "nft-index", "{scoped}: {body}");
        }
    }
    let sold = format!("{uri}&contractAddress={wearables}&tokenId=90&status=sold&seller={CARL}");
    let (status, body) = get(app(), &sold).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["seller"], CARL, "{body}");

    // The NFT walk rewinds and rejoins at the creation block. Its repair
    // marker protects the stored seller until the sales fold rechecks it.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.chain_checkpoint SET block_hash = '0x' || repeat('3', 64)
         WHERE indexer = 'nft' AND network = 'ethereum' AND block_number = 40;
         INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         VALUES ('nft', 'ethereum', 50, '0x' || repeat('c', 64), 50);
         UPDATE shop.chain_cursor SET last_block_hash = '0x' || repeat('d', 64)
         WHERE indexer = 'nft' AND network = 'ethereum';
         UPDATE shop.nft_event SET to_address = '{WALLET_A}'
         WHERE network = 'ethereum' AND block_number = 40 AND token_id IN (88, 89);
         INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ('ethereum', 39)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    for (contract, token) in [(wearables.as_str(), 88), (names, 89)] {
        for (seller, total) in [(WALLET_A, 1), (CARL, 0)] {
            let scoped =
                format!("{uri}&contractAddress={contract}&tokenId={token}&seller={seller}");
            let (status, body) = get(app(), &scoped).await;
            assert_eq!(status, StatusCode::OK, "{scoped}: {body}");
            assert_eq!(body["data"]["total"], total, "{scoped}: {body}");
            if total == 1 {
                assert_eq!(body["data"]["results"][0]["seller"], WALLET_A, "{body}");
            }
        }
    }
    sqlx::raw_sql(
        "DELETE FROM shop.nft_bid WHERE network = 'ethereum' AND token_id IN (88, 89, 90);
         DELETE FROM shop.bid_seller_recheck WHERE network = 'ethereum' AND from_block = 39;
         UPDATE shop.chain_cursor SET last_block_hash = '0x' || repeat('0', 64)
         WHERE indexer = 'nft' AND network = 'ethereum'",
    )
    .execute(&pool)
    .await
    .unwrap();
    publish_bids(&pool, "ethereum").await;

    // The native bid uses the transfer before creation. A mirrored bid on
    // the same parcel uses its current LAND owner, even while an unrelated
    // NFT ownership write awaits publication.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO land_authz.token_right (token_address, token_id, x, y, owner, updated_block, updated_log) \
         VALUES ('{land}', 5, 0, 5, '{WALLET_A}', 90, 1);
         INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at,
                               transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum', '{wearables}', 1, '{CREATOR}', 80, 80, 90, 0, 90)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    let (mirror_bid, _) = insert_trade_on(
        &pool,
        "ETHEREUM",
        1,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "100".into(),
        },
        Asset {
            asset_type: 3,
            contract: land.clone(),
            value: "5".into(),
        },
    )
    .await;
    let (status, body) = get(app(), &format!("{uri}&contractAddress={land}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 2, "{body}");
    let rows = body["data"]["results"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["tradeId"] == mirror_bid && row["seller"] == WALLET_A),
        "{body}"
    );
    assert!(
        rows.iter()
            .any(|row| row["tradeId"].is_null() && row["seller"] == CARL),
        "{body}"
    );
    // A fork: the sales walk holds block 100 on another branch than the land
    // walk, so the parcel's transfer at 40 may not be on the bid's branch.
    // The bid's seller is not read from it, and the read fails closed.
    let sales_branch = |hash: char| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE shop.chain_checkpoint SET block_hash = '0x' || repeat($1, 64) \
                 WHERE indexer = 'sales' AND network = 'ethereum' AND block_number = 100",
            )
            .bind(hash.to_string())
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    sales_branch('b').await;
    let (status, body) = get(app(), uri).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "{body}"
    );
    let (status, body) = get(app(), &format!("{uri}&seller={CARL}")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    // A read whose scope holds no LAND bid lacking a seller still serves.
    let (status, body) = get(app(), &format!("{uri}&contractAddress={wearables}")).await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(1)),
        "{body}"
    );
    // The land walk rewinds onto the sales branch: both hash 100 alike again.
    sqlx::query(
        "UPDATE land_authz.index_cursor SET last_block_hash = '0x' || repeat('b', 64) \
         WHERE network = 'ethereum-mainnet'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, body) = get(app(), &format!("{uri}&seller={CARL}")).await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(1)),
        "{body}"
    );
    // The land walk moves ahead of every block the sales walk hashed. Its
    // checkpoint at 100 still matches the sales walk, so the bid at 50 is
    // still read; without it, nothing proves the land log.
    let land_walk = |last: i64, checkpoint: Option<i64>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE land_authz.index_cursor SET last_block = $1, \
                   last_block_hash = '0x' || repeat(CASE WHEN $1 = 100 THEN 'b' ELSE 'e' END, 64), \
                   checkpoint_block = $2, checkpoint_hash = CASE WHEN $2 IS NULL THEN NULL ELSE '0x' || repeat('b', 64) END \
                 WHERE network = 'ethereum-mainnet'",
            )
            .bind(last)
            .bind(checkpoint)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    land_walk(210, Some(100)).await;
    let (status, body) = get(app(), &format!("{uri}&seller={CARL}")).await;
    assert_eq!(
        (status, body["data"]["total"].as_i64()),
        (StatusCode::OK, Some(1)),
        "{body}"
    );
    land_walk(210, None).await;
    let (status, body) = get(app(), uri).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "{body}"
    );
    land_walk(100, None).await;
    // A parcel bid past the land index's published block.
    bid(land.clone(), 7, None, 150, None).await;
    publish_bids(&pool, "ethereum").await;
    let (status, body) = get(app(), uri).await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("land-authz-index")),
        "{body}"
    );
    assert!(
        !up.requests.lock().unwrap().iter().any(|e| e == "bids"),
        "no Ethereum bid read asks the subgraph: {:?}",
        up.requests.lock().unwrap()
    );
    own.drop().await;
}

#[tokio::test]
async fn an_amoy_item_bid_requires_a_verified_amoy_creator() {
    // The served chain pair is process-wide. Install the testnet pair in
    // an isolated test process so concurrent mainnet tests keep their pair.
    const CHILD: &str = "CATALYST_AMOY_ITEM_BID_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::an_amoy_item_bid_requires_a_verified_amoy_creator"
                )
                .trim_start_matches(concat!(env!("CARGO_CRATE_NAME"), "::")),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let Some(own) = super::tests::support::OwnDb::create("amoy_item_bid").await else {
        return;
    };
    let url = serve_empty_graph().await;
    let mut settings = market_settings(&url, &url, true);
    settings.eth_network = "sepolia".into();
    settings.market.indexes.chain_id_ethereum = 11_155_111;
    settings.market.indexes.chain_id_matic = 80_002;
    super::catalog::install_served_chains(&settings.market.indexes);
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&state));

    super::trade_events::tests::publish_cursors(&own.pool).await;
    sqlx::query(
        "UPDATE shop.chain_cursor SET chain_id = CASE network WHEN 'ethereum' THEN 11155111 ELSE 80002 END, \
             sepolia_trade_v1 = network = 'ethereum' \
         WHERE indexer = 'trade_events'",
    )
    .execute(&own.pool)
    .await
    .unwrap();
    let contract = contract_of(&tag(), 1);
    let (trade, _) = insert_trade_on(
        &own.pool,
        "MATIC",
        80_002,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: "3".into(),
        },
    )
    .await;
    let url = format!("/v1/bids?network=MATIC&bidder={WALLET_B}");
    // This adversarial row carries a verification flag on the wrong chain.
    // Each negative fixture isolates one half of the seller join.
    for (chain, verified, seller, total) in [
        (137, true, "", 0),
        (80_002, false, "", 0),
        (80_002, true, CREATOR, 1),
    ] {
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, \
                 price, name, category, created_at, updated_at, reviewed_at, mirrored_at, testnet_verified) \
             VALUES ('matic', $1, 3, $2, 'wearable_v2', 'urn:decentraland:amoy:collections-v2:' || $1 || ':3', $3, \
                 'common', 1, 1, 0, 0, 'Hat', 'hat', 1, 1, 1, timezone('UTC', now()), $4) \
             ON CONFLICT (network, contract_address, item_id) DO UPDATE SET chain_id = EXCLUDED.chain_id, \
                 testnet_verified = EXCLUDED.testnet_verified",
        )
        .bind(&contract)
        .bind(chain)
        .bind(CREATOR)
        .bind(verified)
        .execute(&own.pool)
        .await
        .unwrap();
        let (status, body) = get(market_router(state.clone()), &url).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");
        assert_eq!(body["data"]["results"][0]["chainId"], 80_002, "{body}");
        assert_eq!(body["data"]["results"][0]["seller"], seller, "{body}");

        let (status, body) = get(
            market_router(state.clone()),
            &format!("{url}&seller={CREATOR}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["total"], total, "{body}");
        assert_eq!(body["data"]["results"].as_array().unwrap().len(), total);
    }
    own.drop().await;
}

#[tokio::test]
async fn graph_bids_filter_both_expiry_units_before_paging_and_counting() {
    let Some(own) = super::tests::support::OwnDb::create("graph_bid_expiry").await else {
        return;
    };
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::bids::book_here(&state));
    super::trade_events::tests::publish_cursors(&own.pool).await;

    let now = chrono::Utc::now().timestamp();
    let future = now + 3600;
    let past = now - 3600;
    let expiry = [
        ("future-seconds", future, 10),
        ("future-millis", future * 1000 + 123, 13),
        ("past-seconds", past, 10),
        ("past-millis", past * 1000 + 456, 13),
    ];
    let contract = contract_of(&tag(), 1);
    graph.set(
        "bids",
        expiry
            .into_iter()
            .enumerate()
            .map(|(position, (id, expires, digits))| {
                let expires = expires.to_string();
                assert_eq!(expires.len(), digits);
                json!({
                    "id": id, "bidder": WALLET_B, "seller": WALLET_A, "nftAddress": contract,
                    "tokenId": "1", "price": "100", "status": "open", "expiresAt": expires,
                    "createdAt": (now - 10 + position as i64).to_string(),
                    "updatedAt": "1", "blockNumber": "1", "blockchainId": "0x01"
                })
            })
            .collect(),
    );
    let app = market_router(state);
    for (skip, id, expires) in [
        (0, Some("future-millis"), future * 1000 + 123),
        (1, Some("future-seconds"), future * 1000),
        (2, None, 0),
    ] {
        let (status, body) = get(
            app.clone(),
            &format!("/v1/bids?network=MATIC&status=open&seller={WALLET_A}&limit=1&offset={skip}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"]["total"], 2, "{body}");
        let rows = body["data"]["results"].as_array().unwrap();
        if let Some(id) = id {
            assert_eq!(rows.len(), 1, "{body}");
            assert_eq!(rows[0]["id"], id, "{body}");
            assert_eq!(rows[0]["expiresAt"], expires, "{body}");
        } else {
            assert!(rows.is_empty(), "{body}");
        }
    }
    own.drop().await;
}

#[tokio::test]
async fn a_graph_backed_bids_page_releases_its_local_snapshot_before_the_graph() {
    let Some(own) = super::tests::support::OwnDb::create("graph_bid_snapshot").await else {
        return;
    };
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(own.pool.connect_options().as_ref().clone())
        .await
        .unwrap();
    let state = Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&state));
    super::trade_events::tests::publish_cursors(&pool).await;
    let (trade, _) = insert_trade(
        &pool,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 4,
            contract: contract_of(&tag(), 2),
            value: "3".into(),
        },
    )
    .await;

    let uri = "/v1/bids?network=MATIC";
    let app = market_router(state);
    graph.pause.store(true, Ordering::SeqCst);
    let request = tokio::spawn(get(app.clone(), uri));
    tokio::time::timeout(Duration::from_secs(5), graph.arrived.notified())
        .await
        .expect("the page reached the legacy bids subgraph");
    let quarantine = tokio::time::timeout(
        Duration::from_secs(5),
        sqlx::query(
            "UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' \
             WHERE indexer = 'trade_events' AND network = 'matic'",
        )
        .execute(&pool),
    )
    .await;
    graph.release.notify_one();
    quarantine
        .expect("the only pool connection was released before awaiting the subgraph")
        .unwrap();

    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["total"], 1, "{body}");
    assert_eq!(body["data"]["results"][0]["tradeId"], trade, "{body}");

    let (status, body) = get(app, uri).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "trade-events-index", "{body}");
    pool.close().await;
    own.drop().await;
}

/// The bids of a node that walks the indexes read one snapshot: the trades
/// mirror's readiness and its bids are read on it, so a trade-events rewind
/// that lands between them neither drops nor keeps a bid against what the
/// check saw; the next read answers the envelope.
#[tokio::test]
async fn the_bids_legs_read_the_snapshot_their_readiness_checked() {
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&url).await else {
        return;
    };
    super::trade_events::tests::publish_cursors(&state.pool).await;
    let pool = state.pool.clone();
    // The token-bid leg can rely on an empty, published NFT projection.
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, \
                                      fold_through, folded_block, folded_at, full_history, chain_id) \
         VALUES ('nft', 'matic', 1, 200, 200, 200, timezone('UTC', now()), true, 137)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let c = contract_of(&tag(), 8);
    let (trade, _) = insert_trade(
        &pool,
        "bid",
        WALLET_B,
        Asset {
            asset_type: 1,
            contract: "0x2222222222222222222222222222222222222222".into(),
            value: "9000000000000000000".into(),
        },
        Asset {
            asset_type: 3,
            contract: c.clone(),
            value: "1".into(),
        },
    )
    .await;
    let f = super::bids::parse_filters(&[("network".to_string(), "MATIC".to_string())]).unwrap();
    let (mut tx, bounds, now) = match super::bids::bids_snapshot(&state, &[]).await {
        Ok(snapshot) => snapshot,
        Err(r) => panic!("the trades mirror is ready: {}", r.status()),
    };
    assert!(bounds.is_empty());
    sqlx::query(
        "UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' \
         WHERE indexer = 'trade_events' AND network = 'matic'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rows = super::bids::trades_rows(&mut tx, &state, &f, now, &bounds)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        rows.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(),
        vec![trade.as_str()],
        "the rows are the checked snapshot's"
    );
    let (status, body) = get(market_router(state.clone()), "/v1/bids?network=MATIC").await;
    assert_eq!(
        (status, body["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("trade-events-index")),
        "{body}"
    );
    own.drop().await;
}

/// A shallow NAME page reads the index on a walker whose Ethereum latest
/// sales are admitted, whatever its sort: the graph ranks the two names one
/// way by its own `soldAt`, the ledger the other, and each token shows one
/// soldAt across sorts. A failed admission check is the page's error with
/// no graph request; confirmed not admitted, the page reads the graph.
#[tokio::test]
async fn a_names_page_by_latest_sale_reads_the_admitted_index() {
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((mut state, own)) = state_over_own(&url, false).await else {
        return;
    };
    let settings = &mut Arc::get_mut(&mut state).unwrap().settings;
    settings.market.indexes.sales_enabled = true;
    settings.marketplace_subgraph_url = Some(url.clone());
    // A configured trades mirror that has not completed a pass.
    settings.trades_sync_upstream_url = Some("https://marketplace-api.example/v1/trades".into());
    let pool = &own.pool;
    let registrar = super::nft_index::DCL_REGISTRAR;
    let owner = "0x00000000000000000000000000000000000000aa";
    let name = |token: &str, label: &str, sold: &str| {
        json!({ "id": format!("{registrar}-{token}"), "tokenId": token, "contractAddress": registrar,
                "category": "ens", "image": "", "createdAt": "1", "updatedAt": "1", "soldAt": sold,
                "name": label, "owner": { "address": owner }, "ens": { "subdomain": label },
                "activeOrder": null })
    };
    // The graph sold alpha last; the ledger sold beta last.
    graph.set(
        "nfts",
        vec![name("1001", "alpha", "2000"), name("1002", "beta", "1000")],
    );
    let (_, deployment, _) = super::trade_events::deployments(1)[0];
    let height = deployment as i64 + 1;
    sqlx::query(
        "INSERT INTO shop.chain_cursor(indexer,network,chain_id,start_block,last_block,last_block_hash,
          full_history,fold_through,folded_block,folded_at,sale_input_version,sale_verified_through,sale_covered_rewinds)
         SELECT ix,'ethereum',1,1,$1,$2,true,$1,$1,timezone('UTC',now()),$3,$1,0
         FROM unnest(ARRAY['nft','sales','trade_events']) ix",
    )
    .bind(height)
    .bind(format!("0x{:064x}", 91))
    .bind(super::sale_history::VERSION)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.sale_publication(network,block_number,block_hash,input_version,input_epochs,
            input_revisions,late_collections,published_at,last_sale_through,generation,last_sale_generation)
         SELECT network,$1,$2,$3,array_agg(sale_input_epoch ORDER BY indexer),
                array_agg(sale_history_revision ORDER BY indexer),0,timezone('UTC',now()),$1,
                '00000000-0000-4000-8000-000000000001','00000000-0000-4000-8000-000000000001'
         FROM shop.chain_cursor WHERE indexer IN ('nft','sales','trade_events') GROUP BY network",
    )
    .bind(height)
    .bind(format!("0x{:064x}", 91))
    .bind(super::sale_fold::PUBLICATION_VERSION)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('ethereum', $1, 1001, $2, 'alpha', 1, 1, 1, 0, 1), ('ethereum', $1, 1002, $2, 'beta', 2, 2, 2, 0, 2); \
         ",
    )
    .bind(registrar)
    .bind(owner)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_last_sale (network, contract_address, token_id, sold_at, block_number) \
         VALUES ('ethereum', $1, 1001, 500, 1), ('ethereum', $1, 1002, 3000, 2)",
    )
    .bind(registrar)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET folded_at=timezone('UTC',now()) WHERE indexer='nft' AND network='ethereum'")
        .execute(pool).await.unwrap();
    let app = market_router(state.clone());
    let sold_at = |body: &Value, token: &str| {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["nft"]["tokenId"] == token)
            .and_then(|r| r["nft"]["soldAt"].as_i64())
    };
    let graph_reads = || {
        graph
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|e| *e == "nfts")
            .count()
    };
    let by_sale = "/v1/nfts?category=ens&sortBy=recently_sold&first=2";
    let browse = "/v1/nfts?category=ens&first=2";
    // Admitted: every shallow NAME page reads the index, so a token shows
    // the same soldAt whatever the sort.
    let (status, sorted) = get(app.clone(), by_sale).await;
    assert_eq!(status, StatusCode::OK, "{sorted}");
    assert_eq!(sorted["data"][0]["nft"]["tokenId"], "1002", "{sorted}");
    let (status, browsed) = get(app.clone(), browse).await;
    assert_eq!(status, StatusCode::OK, "{browsed}");
    for token in ["1001", "1002"] {
        assert_eq!(sold_at(&sorted, token), sold_at(&browsed, token), "{token}");
    }
    assert_eq!(sold_at(&browsed, "1002"), Some(3_000_000));
    assert_eq!(graph_reads(), 0);

    // An admitted page keeps the index path's rules: an order filter waits
    // for the trades mirror's pass, and the `first + skip` window is capped.
    let (status, body) = get(app.clone(), "/v1/nfts?category=ens&isOnSale=true&first=2").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["source"], "trades-mirror", "{body}");
    let (status, body) = get(app.clone(), "/v1/nfts?category=ens&first=1&skip=99999").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = get(app.clone(), "/v1/nfts?category=ens&first=1&skip=100000").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(graph_reads(), 0);

    // One clock: a page admitted at its request's clock keeps the latest
    // sales for its values and order, though a later clock finds the
    // publication past its freshness deadline (the sales inputs folded 31
    // minutes ago, the names index 29).
    let real = chrono::Utc::now();
    for (indexers, ago) in [(vec!["sales", "trade_events"], 31), (vec!["nft"], 29)] {
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_at = $1 WHERE network = 'ethereum' AND indexer = ANY($2)",
        )
        .bind((real - chrono::Duration::minutes(ago)).naive_utc())
        .bind(indexers)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE shop.sale_publication SET published_at = $1")
        .bind((real - chrono::Duration::minutes(31)).naive_utc())
        .execute(pool)
        .await
        .unwrap();
    let filters =
        super::nfts::parse_filters(&[("category".to_string(), "ens".to_string())]).unwrap();
    let super::nft_reads::NamesPage::Served(rows, _, _) = super::nft_reads::names_page_if_admitted(
        &state,
        &filters,
        2,
        0,
        real - chrono::Duration::minutes(2),
    )
    .await
    .unwrap() else {
        panic!("admitted at the request's clock");
    };
    let beta = rows.iter().find(|r| r.nft.token_id == "1002").unwrap();
    assert_eq!(beta.nft.sold_at, 3_000_000);
    sqlx::query("UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) WHERE network = 'ethereum'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.sale_publication SET published_at = timezone('UTC', now())")
        .execute(pool)
        .await
        .unwrap();

    // An admission check that cannot run is the page's error, never the graph.
    sqlx::query("ALTER TABLE shop.sale_publication RENAME TO sale_publication_hidden")
        .execute(pool)
        .await
        .unwrap();
    let (status, body) = get(app.clone(), by_sale).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(graph_reads(), 0, "no graph request on a failed check");
    sqlx::query("ALTER TABLE shop.sale_publication_hidden RENAME TO sale_publication")
        .execute(pool)
        .await
        .unwrap();

    // Confirmed not admitted: the graph, as before.
    sqlx::query("UPDATE shop.sale_publication SET last_sale_through = NULL")
        .execute(pool)
        .await
        .unwrap();
    let (status, body) = get(app, by_sale).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["nft"]["tokenId"], "1001", "{body}");
    assert_eq!(sold_at(&body, "1001"), Some(2_000_000));
    assert!(graph_reads() > 0);

    // Without the marketplace graph, a page not admitted names the index
    // source it waits for (the sales index here, the names index once its
    // fold is unpublished), never `marketplace-subgraph`.
    let reads_before = graph_reads();
    let mut unset = state.settings.clone();
    unset.marketplace_subgraph_url = None;
    let without_graph = market_router(Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        unset,
    )));
    for (sql, source) in [
        ("SELECT 1", "sales-index"),
        (
            "UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = 'nft' AND network = 'ethereum'",
            "nft-index",
        ),
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
        for uri in [by_sale, browse] {
            let (status, body) = get(without_graph.clone(), uri).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
            assert_eq!(body["source"], source, "{uri}: {body}");
        }
    }
    assert_eq!(graph_reads(), reads_before, "no graph to read");
    own.drop().await;
}

#[tokio::test]
async fn catalogue_statement_errors_use_the_read_bound() {
    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    for item in ["1", "2", "3"] {
        seed_item_row(pool, &contract, item, CREATOR).await;
    }
    sqlx::raw_sql(
        "UPDATE shop.items SET search_is_collection_approved=true, search_is_store_minter=(item_id<>3), price=1e18;
         INSERT INTO shop.mirror_state (mirror,network,source_url,last_complete_pass_at)
         SELECT m,n,'test',timezone('UTC',now())
         FROM unnest(ARRAY['collections','items']) m CROSS JOIN unnest(ARRAY['ethereum','matic']) n;
         INSERT INTO economy.price_snapshots (source,mana_usd,taken_at)
         VALUES ('coingecko',0.02,timezone('UTC',now()));
         INSERT INTO shop.item_neighbors_meta (id,built_at,algorithm,wallets,items,rows_written)
         VALUES (1,now(),'test',1,1,0);",
    )
    .execute(pool)
    .await
    .unwrap();
    let resale_token =
        ((alloy_primitives::U256::from(3u64) << 216u32) + alloy_primitives::U256::ONE).to_string();
    sqlx::query(
        "INSERT INTO shop.nft (network,contract_address,token_id,owner,item_id,
            minted_block,minted_at,transferred_block,transferred_log,transferred_at)
         VALUES ('matic',$1,$2::numeric,$3,3,1,1,1,0,1)",
    )
    .bind(&contract)
    .bind(&resale_token)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    let (resale, _) = insert_trade(
        pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: resale_token,
        },
        Asset {
            asset_type: 2,
            contract: listings::mana_token(137).unwrap().into(),
            value: "1000000000000000000".into(),
        },
    )
    .await;
    sqlx::query("INSERT INTO shop.picks (item_id,user_address,list_id) VALUES ($1,$2,$3::uuid)")
        .bind(format!("{contract}-2"))
        .bind(sf::address())
        .bind(lists::DEFAULT_LIST_ID)
        .execute(pool)
        .await
        .unwrap();
    super::owned_items::test_support::publish(
        pool,
        &super::chain_walk::ChainNet::ALL,
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
    insert_trade(
        pool,
        "public_item_order",
        CREATOR,
        Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: "2".into(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(137).unwrap().into(),
            value: "1000000000000000000".into(),
        },
    )
    .await;
    let now_s = chrono::Utc::now().timestamp();
    let sales: Vec<_> = (1..=6)
        .map(|block| {
            signal_sale(
                super::chain_walk::ChainNet::Matic,
                block,
                now_s - 30,
                "store",
                &contract,
                "2",
                "1000000000000000000",
            )
        })
        .collect();
    publish_sales(pool, &sales).await;
    let selling = with_sales(&state);
    let app = || market_router(selling.clone());
    let related_base = format!("/v3/catalog/related?contractAddress={contract}&itemId=1");
    let related = format!("{related_base}&listingType=primary");
    let related_secondary = format!("{related_base}&listingType=secondary");
    let v1_items = format!("/v1/items?contractAddress={contract}&itemId=2");
    let v1_trending = "/v1/trendings?size=1";
    let importable = format!("/v3/catalog/importable?seller={CREATOR}");
    let trades_routes = [
        related.as_str(),
        v1_items.as_str(),
        v1_trending,
        importable.as_str(),
        "/v3/catalog/shop?first=1",
        "/v3/catalog/legacy?first=1",
        "/v3/catalog/items?first=1",
        "/v3/catalog/unified?groupBy=item&first=1",
        "/v3/catalog/trending?first=1",
        "/v3/catalog/suggested?first=1",
    ];
    let creators = "/v3/catalog/creators?days=7";
    for uri in trades_routes.into_iter().chain([creators]) {
        let (code, body) = get(app(), uri).await;
        assert_eq!(code, StatusCode::OK, "{uri}: {body}");
    }
    let (code, body) = get(app(), &related).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["data"][0]["itemId"], "2", "{body}");
    assert_eq!(body["data"].as_array().unwrap().len(), 1, "{body}");
    let (code, secondary) = get(app(), &related_secondary).await;
    assert_eq!(code, StatusCode::OK, "{secondary}");
    let rows = secondary["data"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{secondary}");
    assert_eq!(rows[0]["itemId"], "3", "{secondary}");
    assert_eq!(rows[0]["tradeId"], resale, "{secondary}");
    assert_eq!(rows[0]["listingCount"], 1, "{secondary}");
    let (code, mixed) = get(app(), &related_base).await;
    assert_eq!(code, StatusCode::OK, "{mixed}");
    let rows = mixed["data"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{mixed}");
    assert!(rows.contains(&secondary["data"][0]), "{mixed}");
    assert!(rows.contains(&body["data"][0]), "{mixed}");
    sqlx::raw_sql(
        "CREATE FUNCTION shop.catalog_test_bound() RETURNS boolean LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private fixture detail' USING ERRCODE = '57014'; END;
         $$;
         ALTER TABLE shop.trades RENAME TO catalog_test_trades;
         CREATE VIEW shop.trades AS SELECT * FROM shop.catalog_test_trades WHERE shop.catalog_test_bound();",
    )
    .execute(pool)
    .await
    .unwrap();

    let expected_bytes =
        axum::body::to_bytes(super::nft_reads::timed_out().into_body(), usize::MAX)
            .await
            .unwrap();
    let expected: Value = serde_json::from_slice(&expected_bytes).unwrap();
    for uri in trades_routes {
        let (code, body) = get(app(), uri).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body, expected, "{uri}");
    }

    // The sales signal's statement bound answers as the catalogue's does;
    // the suggest tiebreak drops it and answers.
    sqlx::raw_sql(
        "DROP VIEW shop.trades;
         ALTER TABLE shop.catalog_test_trades RENAME TO trades;
         ALTER TABLE shop.sale_execution RENAME TO catalog_test_sale_execution;
         CREATE VIEW shop.sale_execution AS SELECT * FROM shop.catalog_test_sale_execution WHERE shop.catalog_test_bound();",
    )
    .execute(pool)
    .await
    .unwrap();
    selling.readers.clear();
    for uri in [
        v1_trending,
        "/v3/catalog/trending?first=1",
        "/v3/catalog/suggested?first=1",
        creators,
    ] {
        let (code, body) = get(app(), uri).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body, expected, "{uri}");
    }
    let (code, body) = get(app(), "/v3/catalog/suggest?search=item").await;
    assert_eq!(code, StatusCode::OK, "{body}");

    sqlx::raw_sql(
        "DROP VIEW shop.sale_execution;
         ALTER TABLE shop.catalog_test_sale_execution RENAME TO sale_execution;
         ALTER TABLE shop.picks RENAME TO catalog_test_picks;
         CREATE VIEW shop.picks AS SELECT * FROM shop.catalog_test_picks WHERE shop.catalog_test_bound();",
    )
    .execute(pool)
    .await
    .unwrap();
    let suggestions = "/v3/catalog/suggested";
    let signed = signed_headers("get", suggestions, "{}", true).await;
    assert_eq!(get(app(), suggestions).await.0, StatusCode::OK);
    let (code, body) = call(app(), "GET", suggestions, signed, None).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body, expected);
    let (code, body) = get(app(), &v1_items).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body, expected);

    sqlx::raw_sql(
        "DROP VIEW shop.picks;
         ALTER TABLE shop.catalog_test_picks RENAME TO picks;
         ALTER TABLE shop.items RENAME TO catalog_test_items;
         CREATE VIEW shop.items AS SELECT * FROM shop.catalog_test_items WHERE shop.catalog_test_bound();",
    )
    .execute(pool)
    .await
    .unwrap();
    selling.readers.clear();
    for uri in [related.as_str(), creators] {
        let (code, body) = get(app(), uri).await;
        assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {body}");
        assert_eq!(body, expected, "{uri}");
    }

    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION shop.catalog_test_bound() RETURNS boolean LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private fixture detail'; END;
         $$;",
    )
    .execute(pool)
    .await
    .unwrap();
    let (code, body) = get(app(), &related).await;
    assert_eq!(code, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, json!({"message":"database error","ok":false}));
    own.drop().await;
}

#[tokio::test]
async fn catalog_resales_read_the_published_legacy_book_and_v3_listings() {
    use super::chain_walk::ChainNet;

    let graph = FakeGraph::new();
    let url = serve_graph(graph.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    for id in ["1", "2", "3", "4"] {
        seed_item_row(pool, &contract, id, CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved = true,
         search_is_store_minter = item_id = 3,
         price = CASE WHEN item_id = 3 THEN 5000000000000000000 ELSE 100000000000000000000 END,
         first_listed_at = 1 WHERE contract_address=$1",
    )
    .bind(&contract)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at)
         SELECT m, n, 'test', timezone('UTC', now())
         FROM unnest(ARRAY['collections', 'items']) m CROSS JOIN unnest(ARRAY['ethereum', 'matic']) n",
    )
    .execute(pool)
    .await
    .unwrap();

    let token = |item: u64, serial: u64| {
        ((alloy_primitives::U256::from(item) << 216u32) | alloy_primitives::U256::from(serial))
            .to_string()
    };
    let venue = super::nft_index::deployments::Deployments::mainnet(ChainNet::Matic).markets[1].0;
    let clock = chrono::Utc::now().timestamp() as u128;
    for (item, serial, owner, price, expiry, status) in [
        (1, 1, WALLET_A, 20_i64, clock + 3600, "open"),
        (1, 2, WALLET_B, 1, clock + 3600, "open"),
        (1, 3, WALLET_A, 2, clock - 3600, "open"),
        (1, 4, WALLET_A, 3, clock + 3600, "cancelled"),
        (2, 1, WALLET_A, 40, (clock + 3600) * 1000, "open"),
        (2, 2, WALLET_A, 30, (clock + 3600) * 1000, "open"),
        (4, 1, WALLET_A, 1, (clock - 3600) * 1000, "open"),
    ] {
        let token = token(item, serial);
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id,
             minted_block, minted_at, transferred_block, transferred_log, transferred_at)
             VALUES ('matic', $1, $2::numeric, $3, $4, 1, 1, 1, 0, 1)",
        )
        .bind(&contract)
        .bind(&token)
        .bind(owner)
        .bind(item as i64)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address,
             token_id, seller, price, expires_at, status, created_block, created_log, created_at,
             updated_block, updated_log, updated_at)
             VALUES ('matic', $1, $2, $3, $2::numeric, $4, $5::bigint * 1000000000000000000::numeric,
             $6, $7, $5, 0, $5, $5, 0, $5)",
        )
        .bind(venue)
        .bind(&token)
        .bind(&contract)
        .bind(WALLET_A)
        .bind(price)
        .bind(super::nft_index::expires_ms(expiry))
        .bind(status)
        .execute(pool)
        .await
        .unwrap();
    }
    let v3_token = token(2, 3);
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id,
         minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('matic', $1, $2::numeric, $3, 2, 1, 1, 1, 0, 1)",
    )
    .bind(&contract)
    .bind(&v3_token)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO).await;
    super::trade_events::tests::publish_cursors(pool).await;
    insert_trade(
        pool,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: v3_token.clone(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(137).unwrap().to_owned(),
            value: "10000000000000000000".into(),
        },
    )
    .await;

    // An unrelated Ethereum publication is withheld. Contract scope comes
    // from admitted items, and every result comes from the scoped snapshot.
    sqlx::query("UPDATE shop.chain_cursor SET folded_at=NULL, folded_block=NULL WHERE network='ethereum' AND indexer IN ('nft','trade_events')")
        .execute(pool)
        .await
        .unwrap();
    let app = || market_router(state.clone());
    for version in [1, 2] {
        let uri = format!("/v{version}/catalog?contractAddress={contract}");
        let (code, page) = get(
            app(),
            &format!("{uri}&isOnSale=true&onlyListing=true&sortBy=cheapest"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 2, "{page}");
        let (first, next, count, minimum) = if version == 1 {
            ("1", "2", 2, "30000000000000000000")
        } else {
            ("2", "1", 3, "10000000000000000000")
        };
        assert_eq!(page["data"][0]["itemId"], first);
        assert_eq!(page["data"][1]["itemId"], next);
        let second_item = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["itemId"] == "2")
            .unwrap();
        assert_eq!(second_item["listings"], count);
        assert_eq!(second_item["minListingPrice"], minimum);
        assert_eq!(second_item["minPrice"], minimum);
        assert_eq!(second_item["maxListingPrice"], "40000000000000000000");
        assert_eq!(second_item["price"], "0");
        assert!(second_item.get("tradeId").is_none_or(Value::is_null));
        let (code, last) = get(
            app(),
            &format!("{uri}&isOnSale=true&onlyListing=true&first=1&skip=20"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{last}");
        assert_eq!(last["data"], json!([]));
        assert_eq!(last["total"], 2);
        let (code, inactive) = get(app(), &format!("{uri}&isOnSale=false")).await;
        assert_eq!(code, StatusCode::OK, "{inactive}");
        assert_eq!(inactive["total"], 1);
        assert_eq!(inactive["data"][0]["itemId"], "4");
        let (code, priced) = get(
            app(),
            &format!("{uri}&onlyListing=true&minPrice=25&maxPrice=35"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{priced}");
        assert_eq!(priced["total"], 1);
        assert_eq!(priced["data"][0]["listings"], 1);
        assert_eq!(priced["data"][0]["minListingPrice"], "30000000000000000000");
        let (code, recent) = get(
            app(),
            &format!("{uri}&onlyListing=true&sortBy=recently_listed"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{recent}");
        assert_eq!(recent["data"][0]["itemId"], "2");
        let (code, expensive) = get(
            app(),
            &format!("{uri}&onlyListing=true&sortBy=most_expensive"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{expensive}");
        assert_eq!(expensive["data"][0]["itemId"], "2");
    }
    let mut memo_settings = state.settings.clone();
    memo_settings.market.catalog_cache_ttl = Duration::from_secs(30);
    let memo = market_router(Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        memo_settings,
    )));
    let default_page = format!("/v1/catalog?contractAddress={contract}");
    let (code, cached) = get(memo.clone(), &default_page).await;
    assert_eq!(code, StatusCode::OK, "{cached}");
    let ids = cached["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["itemId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["3", "1", "2", "4"]);
    let (code, v2) = get(app(), &format!("/v2/catalog?contractAddress={contract}")).await;
    assert_eq!(code, StatusCode::OK, "{v2}");
    let ids = v2["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["itemId"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["3", "2", "1", "4"]);
    let (code, v2) = get(
        app(),
        &format!("/v2/catalog?contractAddress={contract}&sortBy=newest&first=1&skip=1"),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{v2}");
    assert_eq!(v2["total"], 4);
    assert_eq!(v2["data"][0]["itemId"], "2");
    assert_eq!(v2["data"][0]["listings"], 3);

    // Ordinary pagination retains its total but enriches only the chosen item.
    let ordinary = format!("/v1/catalog?contractAddress={contract}&sortBy=newest&first=1&skip=1");
    let (code, page) = get(app(), &ordinary).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 4);
    assert_eq!(page["data"][0]["itemId"], "2");
    assert_eq!(page["data"][0]["listings"], 2);

    for version in [1, 2] {
        let (code, page) = get(
            app(),
            &format!(
                "/v{version}/catalog?contractAddress={contract}&sortBy=newest&first=1&skip=12"
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 4);
        assert_eq!(page["data"], json!([]));
    }

    // Exact wire id and itemId scope intersect with concrete contracts.
    // A sibling on Ethereum does not introduce an Ethereum readiness dependency.
    let clone_to_eth = |id: i64| {
        sqlx::query(
            "INSERT INTO shop.items
             SELECT (jsonb_populate_record(NULL::shop.items,to_jsonb(i) || jsonb_build_object(
                        'network','ethereum','chain_id',1,'item_id',$2::bigint,'urn','urn:fixture:'||$2::text
                    ))).* FROM shop.items i
             WHERE network='matic' AND contract_address=$1 AND item_id=1"
        ).bind(&contract).bind(id).execute(pool)
    };
    clone_to_eth(999).await.unwrap();
    for filters in [
        format!("id={contract}-1"),
        format!("contractAddress={contract}&itemId=1"),
        format!("id={contract}-1&contractAddress={contract}&itemId=1"),
    ] {
        let (code, page) = get(app(), &format!("/v1/catalog?{filters}&onlyListing=true")).await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 1);
        assert_eq!(page["data"][0]["network"], "MATIC");
    }
    clone_to_eth(1).await.unwrap();
    let (code, page) = get(
        app(),
        &format!("/v1/catalog?id={contract}-1&onlyListing=true"),
    )
    .await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert_eq!(page["source"], "nft-index");
    for (skip, network) in [(0, "ETHEREUM"), (1, "MATIC")] {
        let (code, page) = get(
            app(),
            &format!("/v1/catalog?id={contract}-1&sortBy=newest&first=1&skip={skip}"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{page}");
        assert_eq!(page["total"], 2);
        assert_eq!(page["data"][0]["network"], network);
        assert_eq!(page["data"][0]["listings"], 0);
    }
    let (code, page) = get(app(), "/v2/catalog?id=x&isOnSale=true").await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["total"], 0);
    sqlx::query("DELETE FROM shop.items WHERE network='ethereum' AND contract_address=$1")
        .bind(&contract)
        .execute(pool)
        .await
        .unwrap();

    // A sell-out leaves the mint offer in the trade table. Only a priced,
    // available offer or a backed resale can satisfy a price filter.
    sqlx::query("UPDATE shop.items SET available=0 WHERE network='matic' AND contract_address=$1 AND item_id=4")
        .bind(&contract).execute(pool).await.unwrap();
    for item in ["2", "4"] {
        insert_trade(
            pool,
            "public_item_order",
            CREATOR,
            Asset {
                asset_type: 4,
                contract: contract.clone(),
                value: item.into(),
            },
            Asset {
                asset_type: 1,
                contract: listings::mana_token(137).unwrap().into(),
                value: "500000000000000000".into(),
            },
        )
        .await;
    }
    let v2_exact = |item: &str| format!("/v2/catalog?network=MATIC&id={contract}-{item}");
    let (code, sold_out) = get(app(), &format!("{}&maxPrice=6", v2_exact("4"))).await;
    assert_eq!(code, StatusCode::OK, "{sold_out}");
    assert_eq!(sold_out["total"], 0);
    let (code, resale) = get(app(), &format!("{}&minPrice=25&maxPrice=35", v2_exact("2"))).await;
    assert_eq!(code, StatusCode::OK, "{resale}");
    assert_eq!(resale["total"], 1);
    assert_eq!(resale["data"][0]["minPrice"], "30000000000000000000");
    let (code, no_offer) = get(
        app(),
        &format!("{}&onlyMinting=true&minPrice=3", v2_exact("2")),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{no_offer}");
    assert_eq!(no_offer["total"], 0);
    for suffix in ["", "&onlyMinting=true"] {
        let (code, offered) = get(app(), &format!("{}{suffix}", v2_exact("2"))).await;
        assert_eq!(code, StatusCode::OK, "{offered}");
        assert_eq!(offered["data"][0]["minPrice"], "500000000000000000");
    }
    // The v3 quote uses the published owner even when the book is withheld.
    let change_v3_owner = |owner: &'static str| {
        sqlx::query("UPDATE shop.nft SET owner=$1 WHERE network='matic' AND token_id=$2::numeric")
            .bind(owner)
            .bind(&v3_token)
            .execute(pool)
    };
    change_v3_owner(WALLET_B).await.unwrap();
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    let (code, page) = get(app(), &v2_exact("2")).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["data"][0]["listings"], 2);
    change_v3_owner(WALLET_A).await.unwrap();
    let (code, page) = get(app(), &v2_exact("2")).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["data"][0]["listings"], 0);
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    sqlx::query("DELETE FROM shop.legacy_order_cursor WHERE network='matic'")
        .execute(pool)
        .await
        .unwrap();
    let (code, page) = get(app(), &v2_exact("2")).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["data"][0]["listings"], 1);
    assert_eq!(page["data"][0]["minListingPrice"], "10000000000000000000");
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;

    let fold: chrono::NaiveDateTime = sqlx::query_scalar(
        "UPDATE shop.chain_cursor SET folded_at=timezone('UTC',now()) - interval '2 minutes'
         WHERE indexer='nft' AND network='matic' RETURNING folded_at",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let stamp_uri = format!("/v1/catalog?network=MATIC&id={contract}-2");
    for (reader, uri) in [
        (memo.clone(), stamp_uri.clone()),
        (app(), stamp_uri),
        (app(), v2_exact("2")),
    ] {
        let (code, page) = get(reader, &uri).await;
        assert_eq!(code, StatusCode::OK, "{page}");
        let at = chrono::DateTime::parse_from_rfc3339(page["as_of"].as_str().unwrap()).unwrap();
        assert_eq!(
            at.timestamp_millis(),
            fold.and_utc().timestamp_millis(),
            "{page}"
        );
    }
    let mint_path = format!("{}&onlyMinting=true&maxPrice=1", v2_exact("2"));
    sqlx::query("UPDATE shop.mirror_state SET last_complete_pass_at=NULL WHERE mirror='collections' AND network='matic'")
        .execute(pool).await.unwrap();
    let (code, page) = get(app(), &mint_path).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert_eq!(page["source"], "collections-mirror");
    let (code, page) = get(app(), &v2_exact("2")).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert!(
        page["data"][0].get("tradeId").is_none_or(Value::is_null),
        "{page}"
    );
    assert_eq!(page["data"][0]["listings"], 1, "{page}");
    assert_eq!(page["data"][0]["minListingPrice"], "10000000000000000000");
    let at = chrono::DateTime::parse_from_rfc3339(page["as_of"].as_str().unwrap()).unwrap();
    assert_eq!(
        at.timestamp_millis(),
        fold.and_utc().timestamp_millis(),
        "{page}"
    );
    let set_fold_at = |at: chrono::NaiveDateTime| {
        sqlx::query(
            "UPDATE shop.chain_cursor SET folded_at=$1 WHERE indexer='nft' AND network='matic'",
        )
        .bind(at)
        .execute(pool)
    };
    let stale = chrono::Utc::now() - super::chain_walk::READY_WINDOW - chrono::Duration::minutes(1);
    set_fold_at(stale.naive_utc()).await.unwrap();
    let (code, page) = get(app(), &v2_exact("2")).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["data"][0]["listings"], 0, "{page}");
    let (code, page) = get(app(), &format!("{}&onlyListing=true", v2_exact("2"))).await;
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{page}");
    assert_eq!(page["source"], "nft-index");
    set_fold_at(fold).await.unwrap();
    sqlx::query("UPDATE shop.mirror_state SET last_complete_pass_at=timezone('UTC',now()) WHERE mirror='collections' AND network='matic'")
        .execute(pool).await.unwrap();
    let (code, page) = get(app(), &mint_path).await;
    assert_eq!(code, StatusCode::OK, "{page}");
    assert_eq!(page["data"][0]["price"], "500000000000000000");

    sqlx::query("UPDATE shop.nft SET owner=$1 WHERE network='matic' AND token_id=$2::numeric")
        .bind(WALLET_B)
        .bind(token(1, 1))
        .execute(pool)
        .await
        .unwrap();
    let (code, fallback) = get(memo.clone(), &default_page).await;
    assert_eq!(code, StatusCode::OK, "{fallback}");
    assert!(
        fallback["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["listings"] == 0)
    );
    let uri = format!("/v1/catalog?contractAddress={contract}&onlyListing=true");
    let (code, unavailable) = get(app(), &uri).await;
    assert_eq!(
        (code, unavailable["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index"))
    );
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    let (code, reduced) = get(app(), &uri).await;
    assert_eq!(code, StatusCode::OK, "{reduced}");
    assert_eq!(reduced["total"], 1);
    assert_eq!(reduced["data"][0]["itemId"], "2");
    let (code, republished) = get(memo, &default_page).await;
    assert_eq!(code, StatusCode::OK, "{republished}");
    let entry = republished["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["itemId"] == "1")
        .unwrap();
    assert_eq!(entry["listings"], 0);
    super::trade_events::tests::publish_cursors(pool).await;
    let mut mirror_settings = state.settings.clone();
    mirror_settings.market.indexes.nft_enabled = false;
    let mirror = || {
        market_router(Arc::new(super::MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            mirror_settings.clone(),
        )))
    };
    for route in ["v1", "v2"] {
        let (code, browse) = get(mirror(), &format!("/{route}/catalog?id={contract}-1")).await;
        assert_eq!(code, StatusCode::OK, "{browse}");
        assert_eq!(browse["total"], 1);
        let (code, unavailable) = get(
            mirror(),
            &format!("/{route}/catalog?contractAddress={contract}&onlyListing=true"),
        )
        .await;
        assert_eq!(
            (code, unavailable["source"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some("nft-index"))
        );
        let (code, minted) = get(
            mirror(),
            &format!("/{route}/catalog?network=MATIC&contractAddress={contract}&onlyMinting=true"),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{minted}");
        let items = minted["data"].as_array().unwrap();
        let ids: Vec<_> = items
            .iter()
            .map(|item| item["itemId"].as_str().unwrap())
            .collect();
        let expected: &[&str] = if route == "v1" { &["3"] } else { &["2", "3"] };
        assert_eq!(ids, expected, "{minted}");
        assert!(items.iter().all(|item| item["listings"] == 0));
    }
    own.drop().await;
}

#[tokio::test]
async fn catalog_serves_the_verified_amoy_rows_with_their_chain_id() {
    use super::chain_walk::ChainNet;

    // Install the process-wide served pair without changing the mainnet tests.
    const CHILD: &str = "CATALYST_AMOY_CATALOG_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::catalog_serves_the_verified_amoy_rows_with_their_chain_id"
                )
                .trim_start_matches(concat!(env!("CARGO_CRATE_NAME"), "::")),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove("ETH_NETWORK")
            .env_remove("POLYGON_CHAIN_ID")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    let token = (alloy_primitives::U256::from(1u64) << 216u32 | alloy_primitives::U256::from(1u64))
        .to_string();
    for item in ["1", "3"] {
        seed_item_row(pool, &contract, item, CREATOR).await;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.items SET search_is_collection_approved=true, search_is_store_minter=(item_id=3);
         INSERT INTO shop.mirror_state (mirror,network,source_url,last_complete_pass_at)
         SELECT m,n,'test',timezone('UTC',now())
         FROM unnest(ARRAY['collections','items']) m CROSS JOIN unnest(ARRAY['ethereum','matic']) n;
         INSERT INTO shop.nft (network,contract_address,token_id,owner,item_id,
           minted_block,minted_at,transferred_block,transferred_log,transferred_at)
         VALUES ('matic','{contract}',{token},'{WALLET_A}',1,1,1,1,0,1);
         INSERT INTO shop.legacy_order (network,marketplace_address,order_id,
           contract_address,token_id,seller,price,expires_at,status,created_block,
           created_log,created_at,updated_block,updated_log,updated_at)
         VALUES ('matic','{CREATOR}','legacy-1','{contract}',{token},'{WALLET_A}',20,
           4102444800000,'open',1,0,1,1,0,1),
                ('matic','{CREATOR}','legacy-sold','{contract}',{token},'{WALLET_A}',20,
           0,'sold',1,0,1,2,0,2),
                ('matic','{CREATOR}','legacy-cancelled','{contract}',{token},'{WALLET_A}',20,
           0,'cancelled',1,0,1,3,0,3)"
    ))).execute(pool).await.unwrap();
    super::owned_items::test_support::publish(pool, &[ChainNet::Matic], false, Duration::ZERO)
        .await;
    super::trade_events::tests::publish_cursors(pool).await;
    let mut settings = state.settings.clone();
    settings.eth_network = "sepolia".into();
    settings.market.indexes.chain_id_ethereum = 11_155_111;
    settings.market.indexes.chain_id_matic = 80_002;
    super::catalog::install_served_chains(&settings.market.indexes);
    let testnet = market_router(Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    )));
    for statement in [
        "UPDATE shop.mirror_state SET chain_id=CASE network WHEN 'matic' THEN 80002 ELSE 11155111 END, marks_item_rows=true",
        "UPDATE shop.items SET chain_id=80002,testnet_verified=(item_id<>3) WHERE network='matic'",
        "UPDATE shop.collections SET chain_id=80002,testnet_verified=true WHERE network='matic'",
        "UPDATE shop.chain_cursor SET chain_id=CASE network WHEN 'matic' THEN 80002 ELSE 11155111 END,
          sepolia_trade_v1=(network='ethereum' AND indexer='trade_events')",
    ] {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
    let (trade, _) = insert_trade_on(
        pool,
        "MATIC",
        80_002,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: token.clone(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(80_002).unwrap().to_owned(),
            value: "1000".into(),
        },
    )
    .await;
    let orders = format!("/v1/orders?network=MATIC&contractAddress={contract}");
    for watched in [true, false, true] {
        let watch = if watched {
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block)
             VALUES ('matic', $1, 1)"
        } else {
            "DELETE FROM shop.nft_contract WHERE network = 'matic' AND contract_address = $1"
        };
        assert_eq!(
            sqlx::query(watch)
                .bind(&contract)
                .execute(pool)
                .await
                .unwrap()
                .rows_affected(),
            1
        );
        let (code, page) = get(testnet.clone(), &format!("{orders}&status=open")).await;
        assert_eq!(code, StatusCode::OK, "{page}");
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), if watched { 2 } else { 0 }, "{page}");
        assert_eq!(page["total"], if watched { "2" } else { "0" }, "{page}");
        if watched {
            assert!(rows.iter().any(|row| row["id"] == "legacy-1"), "{page}");
            assert!(rows.iter().any(|row| row["id"] == trade), "{page}");
        }
        for (route, count) in [("v1", 1), ("v2", 2)] {
            let path = format!(
                "/{route}/catalog?network=MATIC&contractAddress={contract}&onlyListing=true"
            );
            let (code, listings) = get(testnet.clone(), &path).await;
            assert_eq!(code, StatusCode::OK, "{listings}");
            assert_eq!(listings["total"], usize::from(watched), "{listings}");
            if watched {
                assert_eq!(listings["data"][0]["chainId"], 80_002, "{listings}");
                assert_eq!(listings["data"][0]["listings"], count, "{listings}");
            } else {
                assert_eq!(listings["data"], json!([]), "{listings}");
            }
        }
        if !watched {
            for (status, id) in [
                ("transferred", "legacy-1"),
                ("sold", "legacy-sold"),
                ("cancelled", "legacy-cancelled"),
            ] {
                let (code, page) = get(testnet.clone(), &format!("{orders}&status={status}")).await;
                assert_eq!(code, StatusCode::OK, "{page}");
                assert_eq!(page["total"], "1", "{page}");
                assert_eq!(page["data"].as_array().unwrap().len(), 1, "{page}");
                assert_eq!(page["data"][0]["id"], id, "{page}");
                assert_eq!(page["data"][0]["status"], status, "{page}");
            }
        }
    }
    for route in ["v1", "v2"] {
        let path = format!("/{route}/catalog?network=MATIC&contractAddress={contract}");
        let (code, mint) = get(testnet.clone(), &format!("{path}&onlyMinting=true")).await;
        assert_eq!(code, StatusCode::OK, "{mint}");
        assert_eq!(mint["total"], 0, "the unverified item cannot mint");
    }

    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter,
                                     contract_address, token_id, from_address, to_address)
         VALUES ('matic', 101, 0, 101, 'transfer', $1, $1, $2::numeric, $3, $4)",
    )
    .bind(&contract)
    .bind(&token)
    .bind(WALLET_A)
    .bind(WALLET_B)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = 101 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    for fill_tail in [false, true] {
        if fill_tail {
            // Push the token's transfer outside the bounded event probe.
            // The fallback must still reject it in both the page and total.
            sqlx::query(
                "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind,
                                            emitter, contract_address, token_id)
                 SELECT 'matic', 102, log, 102, 'order_cancelled', $1, $1, 0
                 FROM generate_series(0, 2047) log",
            )
            .bind(&contract)
            .execute(pool)
            .await
            .unwrap();
            sqlx::query(
                "UPDATE shop.chain_cursor SET last_block = 102
                 WHERE indexer = 'nft' AND network = 'matic'",
            )
            .execute(pool)
            .await
            .unwrap();
        }
        for route in ["v1", "v2"] {
            let path = format!(
                "/{route}/catalog?network=MATIC&contractAddress={contract}&onlyListing=true"
            );
            let (code, page) = get(testnet.clone(), &path).await;
            assert_eq!(code, StatusCode::OK, "{page}");
            assert_eq!(page["total"], 0, "{page}");
            assert_eq!(page["data"], json!([]), "{page}");
        }
    }
    own.drop().await;
}

/// `items` of `contract` on Polygon by [`CREATOR`], approved, behind fresh
/// mirror passes, nft publication and trade cursors, with a MANA spot at 0.02
/// for the credit routes.
async fn served_items_market(pool: &PgPool, contract: &str, items: &[&str]) {
    for item in items {
        seed_item_row(pool, contract, item, CREATOR).await;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE shop.items SET search_is_collection_approved = true WHERE contract_address = '{contract}';
         INSERT INTO shop.mirror_state (mirror,network,source_url,last_complete_pass_at)
         SELECT m,n,'test',timezone('UTC',now())
         FROM unnest(ARRAY['collections','items']) m CROSS JOIN unnest(ARRAY['ethereum','matic']) n;
         INSERT INTO economy.price_snapshots (source, mana_usd, taken_at)
         VALUES ('coingecko', 0.02, timezone('UTC', now()))"
    )))
    .execute(pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(
        pool,
        &[super::chain_walk::ChainNet::Matic],
        false,
        Duration::ZERO,
    )
    .await;
    super::trade_events::tests::publish_cursors(pool).await;
}

/// On the Sepolia/Amoy pair `/v3/catalog/items` and `/v1/items` serve only the
/// catalogue rows of the served chain that are proven there, in the page and
/// in the total: the rows of a short page, and the count a full page runs. A
/// row left on Polygon mainnet (its proof flag set, so only its chain refuses
/// it) and an Amoy row not yet verified are in neither, and each row served
/// names its own chain.
#[tokio::test]
async fn item_routes_serve_only_the_proven_rows_of_the_served_chain() {
    // Install the process-wide served pair without changing the mainnet tests.
    const CHILD: &str = "CATALYST_AMOY_ITEMS_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::item_routes_serve_only_the_proven_rows_of_the_served_chain"
                )
                .trim_start_matches(concat!(env!("CARGO_CRATE_NAME"), "::")),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove("ETH_NETWORK")
            .env_remove("POLYGON_CHAIN_ID")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        return;
    }
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    served_items_market(pool, &contract, &["1", "2", "3", "4"]).await;
    let mut settings = state.settings.clone();
    settings.eth_network = "sepolia".into();
    settings.market.indexes.chain_id_ethereum = 11_155_111;
    settings.market.indexes.chain_id_matic = 80_002;
    super::catalog::install_served_chains(&settings.market.indexes);
    let testnet = market_router(Arc::new(super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    )));
    for statement in [
        "UPDATE shop.mirror_state SET chain_id=CASE network WHEN 'matic' THEN 80002 ELSE 11155111 END, marks_item_rows=true",
        // 1 and 4 proven on Amoy, 2 on Amoy unproven, 3 left on Polygon mainnet.
        "UPDATE shop.items SET chain_id = CASE WHEN item_id = 3 THEN 137 ELSE 80002 END, testnet_verified = (item_id <> 2)",
        "UPDATE shop.collections SET chain_id=80002,testnet_verified=true WHERE network='matic'",
        "UPDATE shop.chain_cursor SET chain_id=CASE network WHEN 'matic' THEN 80002 ELSE 11155111 END,
          sepolia_trade_v1=(network='ethereum' AND indexer='trade_events')",
    ] {
        sqlx::query(statement).execute(pool).await.unwrap();
    }
    let urns: String = (1..=4)
        .map(|item| format!("&urn=urn:decentraland:matic:collections-v2:{contract}:{item}"))
        .collect();
    for route in ["/v3/catalog/items", "/v1/items"] {
        for (query, page) in [
            // A short page: its rows are the total.
            (format!("creator={CREATOR}&first=10"), vec!["1", "4"]),
            // A full page and the page past it: the count statement.
            (format!("creator={CREATOR}&first=1"), vec!["1"]),
            (format!("creator={CREATOR}&first=1&skip=1"), vec!["4"]),
            (format!("network=MATIC{urns}&first=1&skip=2"), vec![]),
        ] {
            let uri = format!("{route}?{query}");
            let (code, body) = get(testnet.clone(), &uri).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["total"], 2, "{uri}: {body}");
            let rows = body["data"].as_array().unwrap();
            let ids: Vec<&str> = rows
                .iter()
                .map(|row| row["itemId"].as_str().unwrap())
                .collect();
            assert_eq!(ids, page, "{uri}: {body}");
            assert!(
                rows.iter().all(|row| row["chainId"] == 80_002),
                "{uri}: {body}"
            );
        }
    }

    // A search reads an item's collection name only from a served collection: on
    // the item's chain and proven there. Every item below is a proven Amoy row.
    // `named`'s collection is served, `retained`'s is left on Polygon mainnet
    // and `unproven`'s is an Amoy one not yet verified; one item of `retained`
    // matches by its own name.
    let t = tag();
    let (named, retained, unproven) = (contract_of(&t, 2), contract_of(&t, 3), contract_of(&t, 4));
    for (c, item) in [
        (&named, "1"),
        (&retained, "1"),
        (&retained, "2"),
        (&unproven, "1"),
    ] {
        seed_item_row(pool, c, item, CREATOR).await;
    }
    sqlx::query(
        "UPDATE shop.items SET chain_id = 80002, testnet_verified = true, search_is_collection_approved = true,
           name = CASE WHEN contract_address = $2 AND item_id = 2 THEN 'Gala hat' ELSE 'Item' END
         WHERE contract_address = ANY($1)",
    )
    .bind(vec![named.clone(), retained.clone(), unproven.clone()])
    .bind(&retained)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.collections c SET name = v.name, chain_id = v.chain, testnet_verified = v.proven
         FROM (VALUES ($1, 'Alpha Gala', 80002, true), ($2, 'Beta Gala', 137, true),
                      ($3, 'Gamma Gala', 80002, false)) AS v(contract, name, chain, proven)
         WHERE c.network = 'matic' AND c.contract_address = v.contract",
    )
    .bind(&named)
    .bind(&retained)
    .bind(&unproven)
    .execute(pool)
    .await
    .unwrap();
    let expected = [format!("{named}-1"), format!("{retained}-2")];
    for route in ["/v3/catalog/items", "/v1/items"] {
        let mut paged = Vec::new();
        for query in [
            "search=gala&first=10",
            // A full page and the page past it: the count statement.
            "search=gala&first=1",
            "search=gala&first=1&skip=1",
        ] {
            let uri = format!("{route}?{query}");
            let (code, body) = get(testnet.clone(), &uri).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["total"], 2, "{uri}: {body}");
            let mut ids: Vec<String> = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap().to_string())
                .collect();
            if query.contains("first=1&") || query.ends_with("first=1") {
                assert_eq!(ids.len(), 1, "{uri}: {body}");
                paged.append(&mut ids);
            } else {
                ids.sort();
                let mut all = expected.to_vec();
                all.sort();
                assert_eq!(ids, all, "{uri}: {body}");
            }
        }
        paged.sort();
        let mut all = expected.to_vec();
        all.sort();
        assert_eq!(paged, all, "{route}: the two one-row pages");
    }
    own.drop().await;
}

/// `/v3/catalog/items` carries an item's cheapest open item order at the value
/// its credit price comes from, whatever the orders' ids or payments; `/v1/items`
/// keeps the newest by id. Of a 5 USD order and a newer 9 USD one the credit
/// catalogue carries the 5, then a 100 MANA one (2 USD at the 0.02 spot) over
/// both. Both routes repair a thumbnail stored as a bare Polygon collection URN,
/// as the catalog does, and keep a canonical one byte for byte, a port included.
#[tokio::test]
async fn the_credit_catalogue_carries_the_cheapest_offer_and_items_repair_l2_thumbnails() {
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    let _spot = crate::price::test_support::SNAPSHOTS.lock().await;
    served_items_market(pool, &contract, &["1", "2", "3"]).await;
    let usd = "5000000000000000000";
    let offers = vec![
        item_listing(pool, "MATIC", 137, &contract, "1", usd).await,
        item_listing(pool, "MATIC", 137, &contract, "1", usd).await,
    ];
    // The newer by id asks 9 USD.
    let newer: String = sqlx::query_scalar(
        "WITH newer AS (SELECT max(id::text) AS id FROM shop.trades WHERE id::text = ANY($1))
         UPDATE shop.trade_assets_erc20 e SET amount = 9000000000000000000
         FROM shop.trade_assets a, newer
         WHERE e.asset_id = a.id AND a.direction = 'received' AND a.trade_id::text = newer.id
         RETURNING newer.id",
    )
    .bind(&offers)
    .fetch_one(pool)
    .await
    .unwrap();
    let older = offers.iter().find(|id| **id != newer).unwrap().clone();
    let app = || market_router(state.clone());
    let item = |route: &str, item: &str| {
        let uri = format!("{route}?contractAddress={contract}&itemId={item}");
        let app = app();
        async move {
            let (code, body) = get(app, &uri).await;
            assert_eq!(code, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["total"], 1, "{uri}: {body}");
            body["data"][0].clone()
        }
    };
    let row = item("/v3/catalog/items", "1").await;
    assert_eq!(
        (
            row["tradeId"].as_str(),
            row["price"].as_str(),
            &row["priceCredits"]
        ),
        (Some(older.as_str()), Some(usd), &json!(50)),
        "{row}"
    );
    let row = item("/v1/items", "1").await;
    assert_eq!(row["tradeId"].as_str(), Some(newer.as_str()), "{row}");
    let (mana, _) = insert_trade_on(
        pool,
        "MATIC",
        137,
        "public_item_order",
        CREATOR,
        Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: "1".into(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(137).unwrap().into(),
            value: "100000000000000000000".into(),
        },
    )
    .await;
    let row = item("/v3/catalog/items", "1").await;
    assert_eq!(
        (row["tradeId"].as_str(), &row["priceCredits"]),
        (Some(mana.as_str()), &json!(20)),
        "{row}"
    );

    // Item 2's thumbnail is a bare Polygon URN behind a host with a port; item
    // 3's is already canonical behind the same host.
    let bare = contract.trim_start_matches("0x");
    let contents = "https://peer.example:443/lambdas/collections/contents";
    let canonical =
        format!("{contents}/urn:decentraland:matic:collections-v2:{contract}:3/thumbnail");
    for (item, image) in [
        (
            "2",
            format!("{contents}/urn:decentraland:polygon:collections-v2:{bare}/thumbnail"),
        ),
        ("3", canonical.clone()),
    ] {
        sqlx::query(
            "UPDATE shop.items SET image = $3 WHERE contract_address = $1 AND item_id = $2::numeric",
        )
        .bind(&contract)
        .bind(item)
        .bind(image)
        .execute(pool)
        .await
        .unwrap();
    }
    let repaired = format!("{contents}/urn:decentraland:matic:collections-v2:0x{bare}:2/thumbnail");
    for route in ["/v3/catalog/items", "/v1/items"] {
        for (item_id, thumbnail) in [("2", &repaired), ("3", &canonical)] {
            let row = item(route, item_id).await;
            assert_eq!(
                row["thumbnail"].as_str(),
                Some(thumbnail.as_str()),
                "{route}: {row}"
            );
            assert_eq!(row["chainId"], 137, "{route}: {row}");
        }
    }
    own.drop().await;
}

#[tokio::test]
async fn catalog_ethereum_resales_resolve_v1_issues_on_the_served_chain() {
    use super::chain_walk::ChainNet;

    let graph = FakeGraph::new();
    let url = serve_graph(graph).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = &state.pool;
    let contract = contract_of(&tag(), 1);
    seed_item_row(pool, &contract, "42", CREATOR).await;
    seed_item_row(pool, &contract, "0", CREATOR).await;
    sqlx::query(
        "UPDATE shop.collections SET network='ethereum', chain_id=1, urn='urn:decentraland:ethereum:collections-v1:test'
         WHERE contract_address=$1",
    )
    .bind(&contract)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.items SET network='ethereum', chain_id=1, item_type='wearable_v1',
         urn='urn:decentraland:ethereum:collections-v1:test:' || CASE WHEN item_id=42 THEN 'hat' ELSE 'shoes' END,
         search_is_collection_approved=true WHERE contract_address=$1",
    )
    .bind(&contract)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at)
         SELECT m, n, 'test', timezone('UTC', now())
         FROM unnest(ARRAY['collections','items']) m CROSS JOIN unnest(ARRAY['ethereum','matic']) n",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.nft (network, contract_address, token_id, owner, wearable_id,
         minted_block, minted_at, transferred_block, transferred_log, transferred_at)
         VALUES ('ethereum',$1,7,$2,'hat',1,1,1,0,1),('ethereum',$1,8,$2,'hat',1,1,1,0,1)",
    )
    .bind(&contract)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO shop.legacy_order (network, marketplace_address, order_id, contract_address,
         token_id, seller, price, expires_at, status, created_block, created_log, created_at,
         updated_block, updated_log, updated_at)
         VALUES ('ethereum',$1,'legacy',$2,7,$3,4000000000000000000,4102444800000,'open',1,0,1,1,0,1)",
    )
    .bind(super::nft_index::deployments::Deployments::mainnet(ChainNet::Ethereum).markets[0].0)
    .bind(&contract)
    .bind(WALLET_A)
    .execute(pool)
    .await
    .unwrap();
    super::owned_items::test_support::publish(pool, &[ChainNet::Ethereum], false, Duration::ZERO)
        .await;
    super::trade_events::tests::publish_cursors(pool).await;
    insert_trade_on(
        pool,
        "ETHEREUM",
        1,
        "public_nft_order",
        WALLET_A,
        Asset {
            asset_type: 3,
            contract: contract.clone(),
            value: "8".into(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(1).unwrap().to_owned(),
            value: "2000000000000000000".into(),
        },
    )
    .await;

    for version in [1, 2] {
        let (code, data) = get(
            market_router(state.clone()),
            &format!("/v{version}/catalog?contractAddress={contract}&network=ETHEREUM&isOnSale=true&onlyListing=true"),
        ).await;
        assert_eq!(code, StatusCode::OK, "{data}");
        assert_eq!(data["total"], 1, "{data}");
        assert_eq!(data["data"][0]["itemId"], "42");
        assert_eq!(data["data"][0]["listings"], version);
    }
    // The first-wear lookup attributes the v1 tokens alike: the hat (item
    // 42, tokens 7 and 8) is buyable, the shoes (item 0) are not, also once
    // only the v3 resale of token 8 is left open.
    let on_sale = |wearable: &'static str| {
        let state = state.clone();
        async move {
            super::catalog::on_sale_item(
                &state,
                &format!("urn:decentraland:ethereum:collections-v1:test:{wearable}"),
            )
            .await
            .unwrap()
            .map(|item| item.item_id)
        }
    };
    assert_eq!(
        (on_sale("hat").await, on_sale("shoes").await),
        (Some("42".to_string()), None)
    );
    // A page by the hat's URN, in its `mainnet` spelling too, reads both of
    // its orders as the page by its ID does, naming its network as the
    // first-wear lookup does or naming none: like an ID, a URN narrows the
    // networks that must be ready to its items', and only Ethereum is
    // published here.
    for version in [1, 2] {
        for scope in ["&network=ETHEREUM", ""] {
            let by_id = get(
                market_router(state.clone()),
                &format!("/v{version}/catalog?id={contract}-42{scope}&isOnSale=true"),
            )
            .await;
            assert_eq!(by_id.1["total"], 1, "{}", by_id.1);
            for network in ["ethereum", "mainnet"] {
                let (code, data) = get(
                    market_router(state.clone()),
                    &format!(
                        "/v{version}/catalog?urn=urn:decentraland:{network}:collections-v1:test:hat{scope}&isOnSale=true"
                    ),
                )
                .await;
                assert_eq!(
                    code,
                    StatusCode::OK,
                    "v{version} {network} {scope:?}: {data}"
                );
                assert_eq!(
                    data["data"], by_id.1["data"],
                    "v{version} {network} {scope:?}"
                );
            }
        }
    }
    // A URN no item holds narrows to no network: an empty page, as for an
    // unknown ID, not the unpublished Polygon index's 503.
    for version in [1, 2] {
        let (code, data) = get(
            market_router(state.clone()),
            &format!(
                "/v{version}/catalog?urn=urn:decentraland:ethereum:collections-v1:test:nothing&isOnSale=true"
            ),
        )
        .await;
        assert_eq!(code, StatusCode::OK, "v{version}: {data}");
        assert_eq!(
            (&data["total"], &data["data"]),
            (&json!(0), &json!([])),
            "v{version}"
        );
    }
    sqlx::query("DELETE FROM shop.legacy_order WHERE order_id = 'legacy'")
        .execute(pool)
        .await
        .unwrap();
    republish_nft(pool).await;
    assert_eq!(
        (on_sale("hat").await, on_sale("shoes").await),
        (Some("42".to_string()), None),
        "the v3 resale of token 8 alone"
    );
    for relation in ["shop.items", "shop.collections"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {relation} SET chain_id=11155111 WHERE contract_address=$1"
        )))
        .bind(&contract)
        .execute(pool)
        .await
        .unwrap();
        for version in [1, 2] {
            let (code, data) = get(
                market_router(state.clone()),
                &format!(
                    "/v{version}/catalog?contractAddress={contract}&network=ETHEREUM&isOnSale=true"
                ),
            )
            .await;
            assert_eq!(code, StatusCode::OK, "{data}");
            assert_eq!(data["data"], json!([]));
            assert_eq!(data["total"], 0);
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {relation} SET chain_id=1 WHERE contract_address=$1"
        )))
        .bind(&contract)
        .execute(pool)
        .await
        .unwrap();
    }
    own.drop().await;
}

/// On a node that reads its legacy orders and bids from the subgraphs, the
/// requests of one 30 s expiry window share their memoized pages and counts,
/// and `/v1/orders/open-by-items` asks each network once per 5,000 rows
/// instead of twice per contract. An order past its expiry inside the window
/// is still left out.
#[tokio::test]
async fn subgraph_order_readers_bound_their_upstream_requests() {
    let Some(own) = super::tests::support::OwnDb::create("subgraph_bounds").await else {
        return;
    };
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let state = Arc::new(super::MarketplaceState::new(
        own.pool.clone(),
        crate::http::Outbound::for_tests(),
        market_settings(&url, &url, true),
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    assert!(!super::owned_items::walks_here(&state));
    super::trade_events::tests::publish_cursors(&own.pool).await;
    // Both calls of each pair below land in one expiry window, and the order
    // that expired a millisecond ago is past that window's start.
    let now_ms = loop {
        let now_ms = chrono::Utc::now().timestamp_millis();
        if (50..25_000).contains(&now_ms.rem_euclid(30_000)) {
            break now_ms;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let contract = |i: usize| format!("0x{i:040x}");
    let token = (alloy_primitives::U256::from(1) << 216usize) + alloy_primitives::U256::from(7);
    let order = |id: &str, expires_at: i64| json!({ "id": id, "marketplaceAddress": "0x8e5660b4ab70168b5a6feea0e0315cb49c8cd539", "nftAddress": contract(1), "tokenId": token.to_string(), "owner": WALLET_A, "buyer": null, "price": "1000000000000000000", "status": "open", "expiresAt": expires_at.to_string(), "createdAt": "1700000000", "updatedAt": "1700000000", "nft": { "issuedId": "7" } });
    up.set(
        "orders",
        vec![
            order("open", now_ms + 86_400_000),
            order("expired", now_ms - 1),
        ],
    );
    let app = || market_router(state.clone());
    let upstream = || std::mem::take(&mut *up.requests.lock().unwrap()).len();
    let ids = |body: &Value| -> Vec<String> {
        body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect()
    };
    for uri in ["/v1/orders?status=open", "/v1/orders", "/v1/bids"] {
        let (status, first) = get(app(), uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {first}");
        assert_eq!(upstream(), 4, "{uri}: a page and a count on each network");
        let (_, again) = get(app(), uri).await;
        assert_eq!(upstream(), 0, "{uri}: answered from the memo");
        assert_eq!(first, again, "{uri}");
        if uri != "/v1/bids" {
            assert_eq!(ids(&first), ["open", "open"], "{uri}: one per network");
        }
    }
    let items = |n: usize| {
        (1..=n)
            .map(|i| format!("item={}-1", contract(i)))
            .collect::<Vec<_>>()
            .join("&")
    };
    let by_items = format!("/v1/orders/open-by-items?{}", items(200));
    let (status, first) = get(app(), &by_items).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(ids(&first), ["open", "open"]);
    assert_eq!(upstream(), 40, "200 contracts of 500 rows: 20 per network");
    let (_, again) = get(app(), &by_items).await;
    assert_eq!(upstream(), 0, "answered from the memo");
    assert_eq!(first, again);
    let (status, small) = get(app(), &format!("{by_items}&perContract=25")).await;
    assert_eq!(status, StatusCode::OK, "{small}");
    assert_eq!(ids(&small), ["open", "open"]);
    assert_eq!(upstream(), 2, "5,000 rows: one request per network");
    own.drop().await;
}

#[path = "trade_listing_checks/fixture_routes.rs"]
mod fixture_routes;
