//! The old crate's contract tests over the module as `serve` mounts it
//! (nested under `/credits`), driven with a fake catalogue/order book/oracle
//! (`FakeMarket`) and fake MANA payment verifications (`MockPayments`). DB-backed tests
//! use the process's scratch database (`CATALYST_TEST_DATABASE_URL`,
//! `db::scratch`), rows scoped by random wallets and uuid-suffixed keys,
//! deleted at the end; without the variable they skip. The old
//! `sql_capture` statement budgets are not carried (no capture hook in v2);
//! the observable results they guarded are.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use alloy::signers::{Signer as _, local::PrivateKeySigner};
use alloy_primitives::Address;
use async_trait::async_trait;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

use super::admin_store::{GrantRequest, PackSpec};
use super::authorize::{NewAuthorization, NewGroup, ReserveRefusal};
use super::errors::ApiError;
use super::mana_payments::{ManaPaymentVerification, ManaPayments};
use super::packs::{Charge, MarkPaidOutcome, PackRow, ReversalOutcome};
use super::pricing::{ItemInfo, ListingRow, MARKETPLACE_V2_POLYGON, Market, TradeLookup};
use super::store::Credits;
use super::{RawSettings, Settings, SharedState, State, router};
use crate::auth::{AuthLink, AuthLinkType};
use crate::http::Outbound;
use crate::shared::signed_fetch::{
    AUTH_CHAIN_HEADER_PREFIX, AUTH_METADATA_HEADER, AUTH_TIMESTAMP_HEADER, build_payload_v6,
};

use crate::types::{ManaWei, UsdCents};

const COLLECTION: &str = "0xeede64bfaf8055492aa500846ec7c6e6a9f533d5";

/// The creator the fake catalogue's items carry.
const CREATOR: &str = "0x00000000000000000000000000000000000000c1";

/// `4 << 216`: the token id a collections-v2 NFT minted from item 4 carries.
const ITEM_TOKEN_ID: &str = "421249166674228746791672110734681729275580381602196445017243910144";

/// A catalogue of `(collection, item_id) -> item`, an order book, a trade
/// book and a fixed MANA/USD spot; every read counted.
#[derive(Default)]
pub(crate) struct FakeMarket {
    pub items: HashMap<(String, String), ItemInfo>,
    pub orders: Vec<ListingRow>,
    pub trades: HashMap<String, TradeLookup>,
    pub mana_usd: Option<String>,
    /// The creator coupon every trade is priced with, when set.
    pub coupon: Option<crate::types::TradeCoupon>,
    pub item_reads: AtomicUsize,
    pub order_reads: AtomicUsize,
    pub oracle_reads: AtomicUsize,
}

impl FakeMarket {
    pub(super) fn with_item(
        mut self,
        collection: &str,
        item_id: &str,
        price_wei: &str,
        store_mintable: bool,
    ) -> Self {
        self.items.insert(
            (collection.to_string(), item_id.to_string()),
            ItemInfo {
                item_id: item_id.to_string(),
                urn: format!("urn:decentraland:matic:collections-v2:{collection}:{item_id}"),
                category: "wearable".to_string(),
                price_wei: price_wei.to_string(),
                contract_address: collection.to_string(),
                store_mintable,
                creator: CREATOR.to_string(),
                chain_id: 137,
            },
        );
        self
    }

    fn with_listing(mut self, collection: &str, price_wei: &str) -> Self {
        self.orders.push(ListingRow {
            contract_address: collection.to_string(),
            marketplace_address: MARKETPLACE_V2_POLYGON.to_string(),
            status: "open".to_string(),
            expires_at_ms: 0,
            token_id: Some(ITEM_TOKEN_ID.to_string()),
            trade_id: None,
            price_wei: price_wei.to_string(),
            seller: "0x5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e".to_string(),
            payee: None,
        });
        self
    }

    pub(super) fn with_mana_usd(mut self, usd: &str) -> Self {
        self.mana_usd = Some(usd.to_string());
        self
    }

    fn with_trade(mut self, id: &str, trade: Value) -> Self {
        self.trades.insert(id.to_string(), TradeLookup::Open(trade));
        self
    }

    fn with_coupon(mut self, discount_ppm: u32) -> Self {
        self.coupon = Some(crate::types::TradeCoupon {
            contract: crate::types::EvmAddress::parse("0xc914507fe297b2dddd1232ac3a8903f1c125e794")
                .unwrap(),
            discount_ppm,
        });
        self
    }
}

#[async_trait]
impl Market for FakeMarket {
    async fn items(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<Result<ItemInfo, ApiError>>, ApiError> {
        self.item_reads.fetch_add(1, Ordering::SeqCst);
        Ok(pairs
            .iter()
            .map(|(c, i)| {
                self.items
                    .get(&(c.to_ascii_lowercase(), i.clone()))
                    .cloned()
                    .ok_or_else(|| ApiError::not_found("item not found in catalog"))
            })
            .collect())
    }

    async fn open_orders(
        &self,
        _pairs: &[(String, String)],
        _per_contract: usize,
    ) -> Result<Vec<ListingRow>, ApiError> {
        self.order_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.orders.clone())
    }

    async fn trade(&self, trade_id: &str) -> Result<TradeLookup, ApiError> {
        Ok(self
            .trades
            .get(trade_id)
            .cloned()
            .unwrap_or(TradeLookup::NotFound))
    }

    async fn trade_coupon(
        &self,
        _trade: &crate::types::SignedTrade,
        _trade_type: &str,
    ) -> Result<Option<crate::types::TradeCoupon>, ApiError> {
        Ok(self.coupon)
    }

    async fn mana_usd(&self) -> Result<String, ApiError> {
        self.oracle_reads.fetch_add(1, Ordering::SeqCst);
        self.mana_usd
            .clone()
            .ok_or_else(|| ApiError::service_unavailable("no MANA price on this node"))
    }
}

/// The economy's MANA payment verification with one answer per known
/// top-up transaction; any other hash is refused as the economy refuses it.
#[derive(Default)]
pub(crate) struct MockPayments {
    pub verifications: HashMap<String, ManaPaymentVerification>,
}

#[async_trait]
impl ManaPayments for MockPayments {
    async fn verify_mana_payment(
        &self,
        tx_hash: &str,
    ) -> Result<ManaPaymentVerification, ApiError> {
        self.verifications
            .get(tx_hash)
            .cloned()
            .ok_or_else(|| ApiError::bad_request("economy rejected the txHash"))
    }
}

fn lazy_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://nobody:nowhere@127.0.0.1:1/never")
        .expect("lazy pool")
}

async fn pool() -> Option<PgPool> {
    crate::db::scratch::pool(8).await
}

pub(super) use crate::test_db::OwnDatabase;

struct StateCfg {
    mock_card: bool,
    fulfillment_mode: &'static str,
    stripe_webhook_secret: Option<&'static str>,
    stripe_secret_key: Option<&'static str>,
    onchain_authorize_enabled: bool,
    admin_token: Option<&'static str>,
    writes_enabled: bool,
    daily_studio_deposit_limit_cents: Option<i64>,
    studio_grant_max_cents: Option<i64>,
    revenue_events: Option<Arc<dyn super::events::RevenueEvents>>,
    eip1654: Option<Arc<dyn crate::auth::eip1654::Eip1654Validator>>,
    require_bound_body: bool,
}

impl Default for StateCfg {
    fn default() -> Self {
        Self {
            mock_card: false,
            fulfillment_mode: "secondary",
            stripe_webhook_secret: None,
            stripe_secret_key: None,
            onchain_authorize_enabled: false,
            admin_token: None,
            writes_enabled: true,
            daily_studio_deposit_limit_cents: None,
            studio_grant_max_cents: None,
            revenue_events: None,
            eip1654: None,
            require_bound_body: false,
        }
    }
}

fn state_with(
    pool: PgPool,
    cfg: StateCfg,
    market: FakeMarket,
    payments: MockPayments,
) -> SharedState {
    let settings = Settings::parse(RawSettings {
        writes_enabled: cfg.writes_enabled,
        mock_card: cfg.mock_card,
        // The mock card runs only on Amoy (Settings::parse); the HTTP routes under test do not read the chain.
        usage_chain_id: if cfg.mock_card {
            super::usage::CHAIN_AMOY
        } else {
            super::usage::CHAIN_POLYGON
        },
        checkout_fulfillment_mode: cfg.fulfillment_mode.to_string(),
        stripe_webhook_secret: cfg.stripe_webhook_secret.map(str::to_string),
        stripe_secret_key: cfg.stripe_secret_key.map(str::to_string),
        credits_onchain_authorize_enabled: cfg.onchain_authorize_enabled,
        admin_token: cfg.admin_token.map(str::to_string),
        daily_studio_deposit_limit_cents: cfg.daily_studio_deposit_limit_cents,
        studio_grant_max_cents: cfg.studio_grant_max_cents,
        admin_writes_require_bound_body: cfg.require_bound_body,
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    // Card purchases open, as a node with `dapps-shop-credits-card` on: a test of the switch itself sets its own.
    let state = Arc::new(
        State::with_sources(
            pool,
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(payments),
            cfg.eip1654,
        )
        .with_dapps_flags(crate::market::features::DappsFlags::for_tests(&[(
            crate::market::features::CREDITS_CARD,
            true,
        )])),
    );
    if let Some(events) = cfg.revenue_events {
        state.attach_revenue_events(events);
    }
    state
}

fn test_state(pool: PgPool, cfg: StateCfg) -> SharedState {
    state_with(pool, cfg, FakeMarket::default(), MockPayments::default())
}

#[derive(Clone)]
pub(super) struct Wallet {
    signer: PrivateKeySigner,
    pub(super) address: String,
}

pub(super) fn scratch_wallet() -> Wallet {
    let signer = PrivateKeySigner::random();
    let address = format!("{:#x}", signer.address());
    Wallet { signer, address }
}

pub(super) async fn signed_headers(w: &Wallet, method: &str, path: &str) -> HeaderMap {
    signed_headers_with(w, method, path, "{}").await
}

/// [`signed_headers`] with `metadata` signed into the payload.
pub(super) async fn signed_headers_with(
    w: &Wallet,
    method: &str,
    path: &str,
    metadata: &'static str,
) -> HeaderMap {
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let payload = build_payload_v6(method, path, &timestamp, metadata);
    let signature = w
        .signer
        .sign_message(payload.as_bytes())
        .await
        .unwrap()
        .to_string();
    let chain = [
        AuthLink {
            link_type: AuthLinkType::SIGNER,
            payload: w.address.clone(),
            signature: None,
        },
        AuthLink {
            link_type: AuthLinkType::EcdsaSignedEntity,
            payload,
            signature: Some(signature),
        },
    ];
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTH_TIMESTAMP_HEADER,
        HeaderValue::from_str(&timestamp).unwrap(),
    );
    headers.insert(AUTH_METADATA_HEADER, HeaderValue::from_static(metadata));
    for (i, link) in chain.iter().enumerate() {
        headers.insert(
            axum::http::HeaderName::from_bytes(format!("{AUTH_CHAIN_HEADER_PREFIX}{i}").as_bytes())
                .unwrap(),
            HeaderValue::from_str(&serde_json::to_string(link).unwrap()).unwrap(),
        );
    }
    headers
}

pub(super) fn app(state: SharedState) -> Router {
    Router::new().nest("/credits", router(state))
}

pub(super) async fn send(
    app: &Router,
    method: &str,
    path: &str,
    headers: HeaderMap,
    body: Option<Value>,
) -> (StatusCode, HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(path);
    for (k, v) in headers.iter() {
        req = req.header(k, v);
    }
    let req = match body {
        Some(v) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => req.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, headers, body)
}

/// A signed web3 session's metadata, as the web Shop signs it (`walletKind`).
const WEB3: &str = r#"{"walletKind":"web3"}"#;

/// [`call`] with `metadata` signed into the request.
async fn call_signed(
    app: &Router,
    w: &Wallet,
    path: &str,
    metadata: &'static str,
    body: Value,
) -> (StatusCode, Value) {
    let headers = signed_headers_with(w, "post", path, metadata).await;
    let (status, _, body) = send(app, "POST", path, headers, Some(body)).await;
    (status, body)
}

/// A signed call over the PUBLIC path (`/credits/...`), the way the explorer signs it.
pub(super) async fn call(
    app: &Router,
    w: &Wallet,
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut headers = signed_headers(w, method, path).await;
    for (k, v) in extra {
        headers.insert(
            axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    let (status, _, body) = send(app, &method.to_uppercase(), path, headers, body).await;
    (status, body)
}

fn adr44() -> Value {
    json!({ "error": "Invalid Auth Chain", "message": "This endpoint requires a signed fetch request. See ADR-44." })
}

pub(super) async fn seed_wallet(pool: &PgPool, addr: &str, earned: &str, paid: &str) {
    sqlx::query(
        "INSERT INTO credits.wallets (address, available, earned_available, has_started_program) \
         VALUES ($1, $2::numeric + $3::numeric, $2::numeric, FALSE)",
    )
    .bind(addr)
    .bind(earned)
    .bind(paid)
    .execute(pool)
    .await
    .unwrap();
    for (kind, bucket, amt) in [("claim", "earned", earned), ("grant", "paid", paid)] {
        sqlx::query(
            "INSERT INTO credits.ledger (address, kind, amount, bucket, captcha_ok) \
             SELECT $1, $2, $3::numeric, $4, FALSE WHERE $3::numeric > 0",
        )
        .bind(addr)
        .bind(kind)
        .bind(amt)
        .bind(bucket)
        .execute(pool)
        .await
        .unwrap();
    }
}

async fn seed_paid_credits(pool: &PgPool, addr: &str, amount: &str) {
    sqlx::query("INSERT INTO credits.wallets (address, available, has_started_program) VALUES ($1, $2::numeric, FALSE)")
        .bind(addr)
        .bind(amount)
        .execute(pool)
        .await
        .unwrap();
}

/// Balance as exact NUMERIC text -- never f64.
pub(super) async fn available(pool: &PgPool, addr: &str) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT COALESCE((SELECT available::text FROM credits.wallets WHERE address = $1), '0')",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) async fn balances(pool: &PgPool, addr: &str) -> (String, String) {
    sqlx::query_as(
        "SELECT available::text, earned_available::text FROM credits.wallets WHERE address = $1",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `true` when the signed ledger sum equals the balance, for BOTH the total
/// and the earned bucket -- evaluated by PostgreSQL in NUMERIC.
async fn ledger_matches_balance(pool: &PgPool, addr: &str) -> (bool, String, String) {
    sqlx::query_as(
        "WITH l AS ( \
             SELECT COALESCE(SUM(CASE \
                        WHEN kind IN ('grant','refund','purchase','claim') THEN amount \
                        WHEN kind IN ('spend','consume','expire') THEN -amount \
                        ELSE 0 END), 0) AS total, \
                    COALESCE(SUM(CASE \
                        WHEN bucket <> 'earned' THEN 0 \
                        WHEN kind IN ('grant','refund','purchase','claim') THEN amount \
                        WHEN kind IN ('spend','consume','expire') THEN -amount \
                        ELSE 0 END), 0) AS earned \
             FROM credits.ledger WHERE address = $1 \
         ), u AS ( \
             SELECT COALESCE((SELECT available FROM credits.wallets WHERE address = $1), 0) AS av, \
                    COALESCE((SELECT earned_available FROM credits.wallets WHERE address = $1), 0) AS ea \
         ) \
         SELECT (l.total = u.av AND l.earned = u.ea), (l.total - u.av)::text, (l.earned - u.ea)::text \
         FROM l, u",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(super) async fn assert_reconciles(pool: &PgPool, addr: &str, ctx: &str) {
    let (ok, total_drift, earned_drift) = ledger_matches_balance(pool, addr).await;
    assert!(
        ok,
        "{ctx}: ledger replay must reproduce the balance (total drift {total_drift}, earned drift {earned_drift})"
    );
}

async fn ledger_kinds(pool: &PgPool, addr: &str) -> Vec<(String, String, String)> {
    sqlx::query_as::<_, (String, String, String)>(
        "SELECT kind, bucket, amount::text FROM credits.ledger WHERE address = $1 ORDER BY id",
    )
    .bind(addr)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn ledger(pool: &PgPool, addr: &str, kind: &str) -> Vec<(String, String)> {
    sqlx::query_as::<_, (String, String)>("SELECT bucket, amount::text FROM credits.ledger WHERE address = $1 AND kind = $2 ORDER BY bucket")
        .bind(addr)
        .bind(kind)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// The write switch gates the settlement pass. Unpaid orders remain pending
/// until Stripe confirms their expiry.
#[tokio::test]
async fn the_settlement_pass_skips_while_the_switch_is_off() {
    use crate::shared::writes::PassGate;
    let Some(own) = OwnDatabase::create("settle_hold").await else {
        return;
    };
    let wallet = scratch_wallet();
    sqlx::query(
        "INSERT INTO credits.purchases (address, sku, credits, amount_cents, currency, stripe_checkout_session, method, status, created_at) \
         VALUES ($1, 'test-pack', 10, 100, 'usd', 'cs_stale', 'card', 'pending', timezone('UTC', now()) - interval '27 hours')",
    )
    .bind(&wallet.address)
    .execute(&own.pool)
    .await
    .unwrap();
    let status = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM credits.purchases WHERE stripe_checkout_session = 'cs_stale'",
        )
        .fetch_one(&own.pool)
        .await
        .unwrap()
    };
    let credits = Credits::new(own.pool.clone());
    let gate = PassGate::new("credits-settlement");
    let ran = super::settlement::settlement_pass(&credits, None, &gate, false, None)
        .await
        .unwrap();
    assert!(!ran);
    assert_eq!(status().await, "pending", "off: order remains pending");
    let ran = super::settlement::settlement_pass(&credits, None, &gate, true, None)
        .await
        .unwrap();
    assert!(ran);
    assert_eq!(
        status().await,
        "pending",
        "age alone never retires a checkout"
    );
    own.drop().await;
}

async fn seed_paid_purchase(pool: &PgPool, addr: &str, pi: &str, credits: &str, amount_cents: i64) {
    sqlx::query(
        "INSERT INTO credits.purchases (address, sku, credits, amount_cents, currency, stripe_payment_intent, method, status) \
         VALUES ($1, 'test-pack', $2::numeric, $3, 'usd', $4, 'card', 'paid')",
    )
    .bind(addr)
    .bind(credits)
    .bind(amount_cents)
    .bind(pi)
    .execute(pool)
    .await
    .unwrap();
}

/// With one reader connection, its first release is the boundary between
/// autocommit statements. The count and page must both precede the purchase.
#[tokio::test]
async fn credit_order_history_counts_the_snapshot_that_supplies_its_page() {
    let Some(db) = crate::test_db::OwnDatabase::create("order_history_snapshot").await else {
        return;
    };
    let address = scratch_wallet().address;
    let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_release({
            let armed = armed.clone();
            let writer = db.pool.clone();
            let address = address.clone();
            move |_, _| {
                let (armed, writer, address) = (armed.clone(), writer.clone(), address.clone());
                Box::pin(async move {
                    if armed.swap(false, Ordering::SeqCst) {
                        seed_paid_purchase(&writer, &address, "pi_history_snapshot", "10", 100)
                            .await;
                    }
                    Ok(true)
                })
            }
        })
        .connect_with((*db.pool.connect_options()).clone())
        .await
        .unwrap();
    armed.store(true, Ordering::SeqCst);
    let credits = Credits::new(reader.clone());
    let before = credits
        .credit_orders_history(&address, 10, 0, 10, 0)
        .await
        .unwrap();
    assert_eq!((before.total, before.orders.len()), (0, 0));
    let after = credits
        .credit_orders_history(&address, 10, 0, 10, 0)
        .await
        .unwrap();
    assert_eq!((after.total, after.orders.len()), (1, 1));
    reader.close().await;
    db.drop().await;
}

async fn purchase_revoked(pool: &PgPool, pi: &str) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT revoked_credits::text FROM credits.purchases WHERE stripe_payment_intent = $1",
    )
    .bind(pi)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn cleanup(pool: &PgPool, addr: &str) {
    for sql in [
        "DELETE FROM credits.authorizations WHERE address = $1",
        "DELETE FROM credits.captcha_challenges WHERE address = $1",
        "DELETE FROM credits.ledger WHERE address = $1",
        "DELETE FROM credits.wallet_flags WHERE address = $1",
        "DELETE FROM credits.purchases WHERE address = $1",
        "DELETE FROM credits.idempotency WHERE address = $1",
        "DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1",
        "DELETE FROM credits.wallets WHERE address = $1",
    ] {
        sqlx::query(sql).bind(addr).execute(pool).await.unwrap();
    }
}

pub(super) fn unique(tag: &str) -> String {
    format!("{tag}-{}", uuid::Uuid::new_v4().simple())
}

#[tokio::test]
async fn spend_debits_earned_first_and_refund_restores_split() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    seed_wallet(&pool, &addr, "20", "15").await;
    let credits = Credits::new(pool.clone());

    credits
        .spend(&addr, "25", "test:bucket-spend", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("10".to_string(), "0".to_string())
    );
    assert_eq!(
        ledger(&pool, &addr, "spend").await,
        vec![
            ("earned".to_string(), "20".to_string()),
            ("paid".to_string(), "5".to_string())
        ]
    );

    credits
        .refund(&addr, "25", "test:bucket-spend", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("35".to_string(), "20".to_string())
    );
    assert_eq!(
        ledger(&pool, &addr, "refund").await,
        vec![
            ("earned".to_string(), "20".to_string()),
            ("paid".to_string(), "5".to_string())
        ]
    );

    let second = credits
        .refund(&addr, "25", "test:bucket-spend", None)
        .await
        .unwrap();
    assert_eq!(second.applied.parse::<f64>().unwrap(), 0.0);
    assert_eq!(
        balances(&pool, &addr).await,
        ("35".to_string(), "20".to_string())
    );
    assert_eq!(
        ledger(&pool, &addr, "refund").await.len(),
        2,
        "a refund past the window writes no row"
    );
    assert_reconciles(&pool, &addr, "after the round trip").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn partial_refund_does_not_over_restore_earned() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    seed_wallet(&pool, &addr, "20", "15").await;
    let credits = Credits::new(pool.clone());

    credits
        .spend(&addr, "25", "test:bucket-partial", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("10".to_string(), "0".to_string())
    );

    credits
        .refund(&addr, "3", "test:bucket-partial", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("13".to_string(), "3".to_string())
    );

    credits
        .refund(&addr, "22", "test:bucket-partial", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("35".to_string(), "20".to_string())
    );

    let sums: Vec<(String, String)> = sqlx::query_as(
        "SELECT bucket, SUM(amount)::text FROM credits.ledger WHERE address = $1 AND kind = 'refund' GROUP BY bucket ORDER BY bucket",
    )
    .bind(&addr)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        sums,
        vec![
            ("earned".to_string(), "20".to_string()),
            ("paid".to_string(), "5".to_string())
        ]
    );

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn expired_history_wallet_refunds_normally() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    seed_wallet(&pool, &addr, "0", "15").await;
    for (kind, amt) in [("claim", "20"), ("expire", "20")] {
        sqlx::query("INSERT INTO credits.ledger (address, kind, amount, tx_ref, bucket, captcha_ok) VALUES ($1, $2, $3::numeric, 'season-expiry', 'earned', FALSE)")
            .bind(&addr)
            .bind(kind)
            .bind(amt)
            .execute(&pool)
            .await
            .unwrap();
    }
    let credits = Credits::new(pool.clone());

    let outcome = credits
        .refund(&addr, "5", "test:bucket-no-spend", None)
        .await
        .unwrap();
    assert_eq!(
        outcome.applied.parse::<f64>().unwrap(),
        0.0,
        "a refund is bounded by what was spent under its tx_ref"
    );
    assert_eq!(
        balances(&pool, &addr).await,
        ("15".to_string(), "0".to_string())
    );
    assert!(ledger(&pool, &addr, "refund").await.is_empty());

    credits
        .spend(&addr, "5", "test:bucket-historic-spend", None)
        .await
        .unwrap();
    let outcome = credits
        .refund(&addr, "5", "test:bucket-historic-spend", None)
        .await
        .unwrap();
    assert_eq!(outcome.applied.parse::<f64>().unwrap(), 5.0);
    assert_eq!(
        balances(&pool, &addr).await,
        ("15".to_string(), "0".to_string())
    );
    assert_eq!(
        ledger(&pool, &addr, "refund").await,
        vec![("paid".to_string(), "5".to_string())]
    );

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn refund_rejects_invalid_amounts() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    for bad in ["-5", "NaN", "1e400", "0"] {
        let err = credits
            .refund(&addr, bad, "test:bucket-bad-amount", None)
            .await
            .expect_err("invalid refund amount must be rejected");
        assert_eq!(err.status().as_u16(), 400, "for amount {bad:?}");
    }
}

#[tokio::test]
async fn dispute_revokes_granted_credits_instead_of_paying_the_buyer_twice() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_dispute");
    let credits = Credits::new(pool.clone());

    seed_paid_purchase(&pool, &addr, &pi, "100", 1000).await;
    credits
        .admin_grant_credits(GrantRequest {
            address: &addr,
            amount: "100",
            kind: "purchase",
            reason: Some("stripe purchase"),
            actor: Some("stripe"),
            idempotency_key: None,
            detail: &json!({}),
            studio_name: None,
        })
        .await
        .unwrap();
    assert_eq!(available(&pool, &addr).await, "100");

    let outcome = credits
        .record_full_reversal(&pi, "disputed", &unique("evt_dispute"))
        .await
        .unwrap();
    match outcome {
        ReversalOutcome::Reversed {
            charged_back,
            removed,
            has_shortfall,
            ..
        } => {
            assert_eq!(charged_back.parse::<f64>().unwrap(), 100.0);
            assert_eq!(removed.parse::<f64>().unwrap(), 100.0);
            assert!(!has_shortfall, "the buyer had not spent anything");
        }
        other => panic!("expected a reversal, got {other:?}"),
    }
    assert!(
        !wallet_blocked(&pool, &addr).await,
        "a fully covered reversal leaves the wallet usable"
    );
    let detail: Value = sqlx::query_scalar("SELECT detail FROM ops.admin_audit WHERE domain = 'credits' AND action = 'revoke' AND target = $1")
        .bind(&addr)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(detail["blocked"], json!(false));

    assert_eq!(
        available(&pool, &addr).await.parse::<f64>().unwrap(),
        0.0,
        "a chargeback must REMOVE the granted credits, never add them"
    );
    let rows = ledger_kinds(&pool, &addr).await;
    assert!(
        !rows.iter().any(|(kind, _, _)| kind == "refund"),
        "a fiat reversal is not a credits refund: {rows:?}"
    );
    assert!(
        rows.iter().any(|(kind, _, _)| kind == "consume"),
        "the reversal must appear as a debit row: {rows:?}"
    );
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM ops.admin_audit WHERE domain = 'credits' AND action = 'revoke' AND target = $1")
        .bind(&addr)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audited, 1, "the reversal is audited");
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.ledger l JOIN ops.admin_audit a ON a.id = l.admin_audit_id WHERE l.address = $1 AND l.kind = 'consume'",
    )
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, 1, "the consume row names its audit row");
    assert_reconciles(&pool, &addr, "after dispute").await;

    cleanup(&pool, &addr).await;
}

async fn wallet_blocked(pool: &PgPool, addr: &str) -> bool {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT is_blocked_for_claiming FROM credits.wallets WHERE address = $1), false)",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn charge_refund_revokes_and_reports_the_unrecoverable_shortfall() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_short");
    let credits = Credits::new(pool.clone());

    seed_paid_purchase(&pool, &addr, &pi, "100", 1000).await;
    credits
        .admin_grant_credits(GrantRequest {
            address: &addr,
            amount: "100",
            kind: "purchase",
            reason: None,
            actor: Some("stripe"),
            idempotency_key: None,
            detail: &json!({}),
            studio_name: None,
        })
        .await
        .unwrap();
    credits
        .spend(&addr, "70", "checkout:formal-shortfall", None)
        .await
        .unwrap();
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 30.0);

    let outcome = credits
        .record_charge_refund(&pi, 1000, &unique("evt_short"))
        .await
        .unwrap();
    match outcome {
        ReversalOutcome::Reversed {
            charged_back,
            removed,
            shortfall,
            has_shortfall,
            ..
        } => {
            assert_eq!(charged_back.parse::<f64>().unwrap(), 100.0);
            assert_eq!(removed.parse::<f64>().unwrap(), 30.0);
            assert_eq!(shortfall.parse::<f64>().unwrap(), 70.0);
            assert!(has_shortfall);
        }
        other => panic!("expected a reversal, got {other:?}"),
    }
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 0.0);
    assert_reconciles(&pool, &addr, "after partial-clawback reversal").await;
    assert!(
        wallet_blocked(&pool, &addr).await,
        "an uncovered reversal blocks the wallet"
    );
    credits
        .admin_grant_credits(GrantRequest {
            address: &addr,
            amount: "5",
            kind: "grant",
            reason: None,
            actor: Some("test"),
            idempotency_key: None,
            detail: &json!({}),
            studio_name: None,
        })
        .await
        .unwrap();
    let err = credits
        .spend(&addr, "1", "checkout:after-shortfall", None)
        .await
        .unwrap_err();
    assert!(matches!(err, ApiError::Forbidden(_)), "got {err:?}");

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn revoke_debits_the_paid_bucket_first() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_paidfirst");
    let credits = Credits::new(pool.clone());

    seed_wallet(&pool, &addr, "40", "60").await;
    seed_paid_purchase(&pool, &addr, &pi, "50", 500).await;

    credits
        .record_full_reversal(&pi, "disputed", &unique("evt_pf"))
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("50".to_string(), "40".to_string()),
        "a chargeback takes PAID credits back first"
    );

    let debits: Vec<(String, String)> = sqlx::query_as("SELECT bucket, amount::text FROM credits.ledger WHERE address = $1 AND kind = 'consume' ORDER BY id")
        .bind(&addr)
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(debits, vec![("paid".to_string(), "50".to_string())]);

    let pi2 = unique("pi_paidfirst2");
    seed_paid_purchase(&pool, &addr, &pi2, "30", 300).await;
    credits
        .record_full_reversal(&pi2, "disputed", &unique("evt_pf2"))
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("20".to_string(), "20".to_string()),
        "paid 10 absorbed first, the remaining 20 came out of earned"
    );
    assert_reconciles(&pool, &addr, "after paid-first revocations").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn revoke_without_a_wallet_row_is_still_audited_as_a_total_loss() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_nowallet");
    let credits = Credits::new(pool.clone());

    seed_paid_purchase(&pool, &addr, &pi, "100", 1000).await;
    assert_eq!(available(&pool, &addr).await, "0");

    let outcome = credits
        .record_full_reversal(&pi, "disputed", &unique("evt_nw"))
        .await
        .unwrap();
    match outcome {
        ReversalOutcome::Reversed {
            removed,
            shortfall,
            has_shortfall,
            ..
        } => {
            assert_eq!(removed.parse::<f64>().unwrap(), 0.0);
            assert_eq!(shortfall.parse::<f64>().unwrap(), 100.0);
            assert!(has_shortfall, "nothing could be clawed back at all");
        }
        other => panic!("expected a reversal, got {other:?}"),
    }

    let audits: Vec<(String, Value)> =
        sqlx::query_as("SELECT action, detail FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 AND action = 'revoke' ORDER BY id")
            .bind(&addr)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        audits.len(),
        1,
        "the no-wallet chargeback must leave exactly one audit row: {audits:?}"
    );
    let (_, detail) = &audits[0];
    assert_eq!(detail["amount"], json!("0"), "nothing was removed");
    assert_eq!(detail["removed"], json!("0"));
    assert_eq!(detail["shortfall"], json!("100"));
    assert_eq!(detail["chargedBack"], json!("100"));
    assert_eq!(
        detail["walletRow"],
        json!("missing"),
        "finance must be able to tell this apart from a partial clawback"
    );

    assert!(ledger_kinds(&pool, &addr).await.is_empty());
    assert_reconciles(&pool, &addr, "after a no-wallet chargeback").await;
    assert!(
        wallet_blocked(&pool, &addr).await,
        "a chargeback with no wallet row blocks the address"
    );

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn refund_under_a_tx_ref_with_no_spend_applies_nothing() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "0", "15").await;

    let outcome = credits
        .refund(&addr, "1000000", "evt_1Abc_stripe_event_id", None)
        .await
        .unwrap();
    assert_eq!(
        outcome.applied.parse::<f64>().unwrap(),
        0.0,
        "an unmatched tx_ref must not mint credits"
    );
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 15.0);
    assert_reconciles(&pool, &addr, "after unmatched refund").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn pack_reversal_is_bounded_by_the_purchase_across_replays() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_bound");
    let credits = Credits::new(pool.clone());

    seed_paid_purchase(&pool, &addr, &pi, "100", 1000).await;
    credits
        .admin_grant_credits(GrantRequest {
            address: &addr,
            amount: "100",
            kind: "purchase",
            reason: None,
            actor: Some("stripe"),
            idempotency_key: None,
            detail: &json!({}),
            studio_name: None,
        })
        .await
        .unwrap();

    credits
        .record_charge_refund(&pi, 300, &unique("evt_b1"))
        .await
        .unwrap();
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 70.0);

    assert!(matches!(
        credits
            .record_charge_refund(&pi, 300, &unique("evt_b1r"))
            .await
            .unwrap(),
        ReversalOutcome::NothingToReverse
    ));
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 70.0);

    credits
        .record_charge_refund(&pi, 1000, &unique("evt_b2"))
        .await
        .unwrap();
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 0.0);
    assert_eq!(
        purchase_revoked(&pool, &pi).await.parse::<f64>().unwrap(),
        100.0,
        "a fully reversed purchase lands on exactly its granted credits"
    );

    let after = credits
        .record_full_reversal(&pi, "disputed", &unique("evt_b3"))
        .await
        .unwrap();
    assert!(
        matches!(after, ReversalOutcome::NoPaidPurchase),
        "a fully-refunded purchase is no longer 'paid': {after:?}"
    );
    assert_eq!(
        purchase_revoked(&pool, &pi).await.parse::<f64>().unwrap(),
        100.0
    );
    assert_reconciles(&pool, &addr, "after bounded reversals").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn over_revocation_is_rejected_by_the_database() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let pi = unique("pi_check");
    seed_paid_purchase(&pool, &addr, &pi, "100", 1000).await;

    let err = sqlx::query("UPDATE credits.purchases SET revoked_credits = 100.0000001 WHERE stripe_payment_intent = $1")
        .bind(&pi)
        .execute(&pool)
        .await
        .expect_err("revoking more than the purchase granted must be rejected");
    assert!(
        err.to_string().contains("purchases_revoked_bound_check"),
        "expected the revocation bound to fire, got: {err}"
    );

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn spend_rejects_non_positive_amounts_and_never_mints() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "20", "80").await;

    for bad in [
        "-5",
        "-0.000001",
        "-1e-9",
        "-1e400",
        "NaN",
        "Infinity",
        "1e400",
        "abc",
        "",
    ] {
        let err = credits
            .spend(&addr, bad, "checkout:formal-guard", None)
            .await
            .expect_err("spend must reject");
        assert_eq!(err.status().as_u16(), 400, "for amount {bad:?}");
        assert_eq!(
            available(&pool, &addr).await.parse::<f64>().unwrap(),
            100.0,
            "rejected spend {bad:?} must not move the balance"
        );
    }
    assert_reconciles(&pool, &addr, "after rejected spends").await;

    for bad in ["-5", "0"] {
        assert_eq!(
            credits
                .admin_revoke_credits(&addr, bad, None, Some("t"), &json!({}))
                .await
                .expect_err("admin revoke must reject")
                .status()
                .as_u16(),
            400
        );
        assert_eq!(
            credits
                .admin_grant_credits(GrantRequest {
                    address: &addr,
                    amount: bad,
                    kind: "grant",
                    reason: None,
                    actor: Some("t"),
                    idempotency_key: None,
                    detail: &json!({}),
                    studio_name: None,
                })
                .await
                .expect_err("admin grant must reject")
                .status()
                .as_u16(),
            400
        );
    }
    assert_eq!(available(&pool, &addr).await.parse::<f64>().unwrap(), 100.0);

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn zero_spend_is_a_no_op_not_an_error() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "20", "80").await;
    let ledger_before = ledger_kinds(&pool, &addr).await;

    for zero in ["0", "0.00", "0e10", "-0", "+0", ".0"] {
        let outcome = credits
            .spend(&addr, zero, "checkout:formal-zero", None)
            .await
            .unwrap_or_else(|e| panic!("zero spend {zero:?} must succeed, got {e:?}"));
        assert!(!outcome.replayed);
        assert_eq!(outcome.applied.parse::<f64>().unwrap(), 0.0);
        assert_eq!(outcome.available, "100");
        assert_eq!(available(&pool, &addr).await, "100");
    }
    assert_eq!(
        ledger_kinds(&pool, &addr).await,
        ledger_before,
        "a zero spend must write NO ledger row"
    );
    assert_reconciles(&pool, &addr, "after zero spends").await;

    let fresh = scratch_wallet().address;
    let outcome = credits
        .spend(&fresh, "0", "checkout:formal-zero-fresh", None)
        .await
        .expect("a zero spend needs no wallet row");
    assert_eq!(outcome.available, "0");
    assert!(ledger_kinds(&pool, &fresh).await.is_empty());

    let key = unique("t:zero");
    credits
        .spend(&addr, "0", "checkout:formal-zero", Some(&key))
        .await
        .unwrap();
    let real = credits
        .spend(&addr, "25", "checkout:formal-zero", Some(&key))
        .await
        .expect("a zero spend must not consume the key for a later real spend");
    assert_eq!(real.applied, "25");
    assert_eq!(available(&pool, &addr).await, "75");
    assert_reconciles(&pool, &addr, "after zero-then-real spend").await;

    cleanup(&pool, &addr).await;
    cleanup(&pool, &fresh).await;
}

#[tokio::test]
async fn sub_f64_amounts_keep_ledger_and_balance_in_lockstep() {
    let Some(pool) = pool().await else { return };
    let credits = Credits::new(pool.clone());
    let dust = format!("0.{}1", "0".repeat(399));
    assert_eq!(
        dust.parse::<f64>().unwrap(),
        0.0,
        "the witness must be invisible to f64"
    );

    let addr = scratch_wallet().address;
    seed_wallet(&pool, &addr, "20", "15").await;
    credits
        .spend(&addr, &dust, "checkout:formal-dust", None)
        .await
        .unwrap();
    assert_reconciles(&pool, &addr, "after sub-f64 spend").await;
    let spends: Vec<(String, String)> = sqlx::query_as(
        "SELECT bucket, amount::text FROM credits.ledger WHERE address = $1 AND kind = 'spend'",
    )
    .bind(&addr)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(spends.len(), 1, "exactly one debit row: {spends:?}");
    assert_eq!(spends[0].0, "earned", "the debit came out of earned");

    credits
        .refund(&addr, &dust, "checkout:formal-dust", None)
        .await
        .unwrap();
    assert_reconciles(&pool, &addr, "after sub-f64 refund").await;

    credits
        .admin_revoke_credits(&addr, &dust, None, Some("t"), &json!({}))
        .await
        .unwrap();
    assert_reconciles(&pool, &addr, "after sub-f64 revoke").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn clamped_origin_is_recorded_as_an_adjustment_row_and_the_walk_is_batched() {
    let Some(db) = OwnDatabase::create("realign").await else {
        return;
    };
    let pool = db.pool.clone();
    let credits = Credits::new(pool.clone());

    let addrs: Vec<String> = (0..3).map(|_| scratch_wallet().address).collect();
    for (i, addr) in addrs.iter().enumerate() {
        sqlx::query("INSERT INTO credits.wallets (address, available, earned_available, has_started_program) VALUES ($1, $2, $3, FALSE)")
            .bind(addr)
            .bind(10 + i as i32)
            .bind(10 + i as i32)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO credits.ledger (address, kind, amount, bucket, captcha_ok) VALUES ($1, 'claim', $2, 'earned', FALSE)")
            .bind(addr)
            .bind(50 + i as i32)
            .execute(&pool)
            .await
            .unwrap();
        let (ok, _, _) = ledger_matches_balance(&pool, addr).await;
        assert!(!ok, "wallet {addr} must start out divergent");
    }
    let report = credits.reconcile().await.unwrap();
    assert!(!report.ok);
    assert_eq!(report.ledger_balance_mismatches.len(), 3);
    assert_eq!(report.earned_balance_mismatches.len(), 3);

    let applied = credits
        .realign_ledger_to_balances_in_batches("test: batched walk", 1)
        .await
        .unwrap();
    for addr in &addrs {
        assert!(
            applied.iter().any(|a| &a.address == addr),
            "batching must not skip {addr}: {applied:?}"
        );
        assert_reconciles(&pool, addr, "after batched realignment").await;
    }
    let adjustments: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT kind, bucket, amount::text FROM credits.ledger WHERE address = $1 AND tx_ref = $2 ORDER BY id",
    )
    .bind(&addrs[0])
    .bind(super::reconcile::REALIGN_TX_REF)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        adjustments,
        vec![("consume".into(), "earned".into(), "40".into())],
        "earned ledger sum 50 vs stored 10 -> a -40 earned adjustment"
    );
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM ops.admin_audit WHERE domain = 'credits' AND action = 'ledger_realign'").fetch_one(&pool).await.unwrap();
    assert_eq!(audited, 3, "one audit row per adjustment");

    let second = credits
        .realign_ledger_to_balances("test: rerun")
        .await
        .unwrap();
    assert!(
        second.is_empty(),
        "realignment must be idempotent: {second:?}"
    );
    let report = credits.reconcile().await.unwrap();
    assert!(report.ok, "{report:?}");

    db.drop().await;
}

#[tokio::test]
async fn refund_restores_earned_first_by_design() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "20", "15").await;

    credits
        .spend(&addr, "25", "checkout:formal-earned-first", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("10".to_string(), "0".to_string())
    );
    credits
        .refund(&addr, "5", "checkout:formal-earned-first", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("15".to_string(), "5".to_string()),
        "earned-first restore mirrors the earned-first debit rule"
    );
    credits
        .refund(&addr, "20", "checkout:formal-earned-first", None)
        .await
        .unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("35".to_string(), "20".to_string()),
        "spend then full refund is the identity"
    );
    assert_reconciles(&pool, &addr, "after earned-first round trip").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn cumulative_refund_never_exceeds_cumulative_spend_in_any_order() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "0", "1000").await;
    let tx_ref = unique("checkout:formal-window");

    let early = credits
        .refund(&addr, "100", &tx_ref, Some(&unique("t:w1")))
        .await
        .unwrap();
    assert_eq!(
        early.applied, "0",
        "a refund with no spend to refund must apply nothing"
    );
    assert_eq!(available(&pool, &addr).await, "1000");

    credits.spend(&addr, "50", &tx_ref, None).await.unwrap();
    assert_eq!(available(&pool, &addr).await, "950");

    let honest = credits
        .refund(&addr, "50", &tx_ref, Some(&unique("t:w2")))
        .await
        .unwrap();
    assert_eq!(honest.applied, "50");
    assert_eq!(
        available(&pool, &addr).await,
        "1000",
        "the early refund must not have consumed the window"
    );

    let over = credits
        .refund(&addr, "50", &tx_ref, Some(&unique("t:w3")))
        .await
        .unwrap();
    assert_eq!(over.applied, "0");
    assert_eq!(available(&pool, &addr).await, "1000");
    assert_reconciles(&pool, &addr, "after the refund-window round trip").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn concurrent_refunds_under_one_tx_ref_cannot_double_pay() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_wallet(&pool, &addr, "0", "100").await;
    let tx_ref = unique("checkout:formal-race");

    credits.spend(&addr, "100", &tx_ref, None).await.unwrap();
    assert_eq!(available(&pool, &addr).await, "0");

    let (c1, c2) = (credits.clone(), credits.clone());
    let (a1, a2) = (addr.clone(), addr.clone());
    let (t1, t2) = (tx_ref.clone(), tx_ref.clone());
    let (k1, k2) = (unique("reversal"), unique("admin:refund"));
    let (r1, r2) = tokio::join!(
        tokio::spawn(async move { c1.refund(&a1, "100", &t1, Some(&k1)).await }),
        tokio::spawn(async move { c2.refund(&a2, "100", &t2, Some(&k2)).await }),
    );
    r1.unwrap().unwrap();
    r2.unwrap().unwrap();

    assert_eq!(
        available(&pool, &addr).await,
        "100",
        "two concurrent refunds of one 100-credit spend must not pay out twice"
    );
    assert_reconciles(&pool, &addr, "after concurrent refunds").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn conversion_floors_and_the_quote_covers_the_grant() {
    let Some(pool) = pool().await else { return };
    use super::handlers::topup::{credits_for_wei, quote_wei};

    assert_eq!(
        credits_for_wei(&pool, "100000000000000000000", "0.25")
            .await
            .unwrap(),
        "250"
    );
    assert_eq!(
        credits_for_wei(&pool, "3999900000000000000", "0.25")
            .await
            .unwrap(),
        "9"
    );
    assert_eq!(credits_for_wei(&pool, "1", "0.25").await.unwrap(), "0");
    assert_eq!(credits_for_wei(&pool, "0", "0.25").await.unwrap(), "0");

    assert_eq!(
        quote_wei(&pool, 250, "0.25").await.unwrap(),
        "102000000000000000000"
    );
    for (credits, usd) in [
        (1i64, "0.25"),
        (7, "0.333333"),
        (250, "0.25"),
        (99_999, "0.17"),
    ] {
        let wei = quote_wei(&pool, credits, usd).await.unwrap();
        let granted: i64 = credits_for_wei(&pool, &wei, usd)
            .await
            .unwrap()
            .parse()
            .unwrap();
        assert!(
            granted >= credits,
            "quote {wei} wei for {credits} credits at {usd} grants only {granted}"
        );
    }
    let wei = quote_wei(&pool, 250, "0.25").await.unwrap();
    let granted: i64 = credits_for_wei(&pool, &wei, "0.245250")
        .await
        .unwrap()
        .parse()
        .unwrap();
    assert!(granted >= 250, "granted {granted} after 1.9% drift");
}

#[tokio::test]
async fn double_post_grants_once_and_replays_original_amounts() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let tx_hash = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let idem = format!("mana-topup:{tx_hash}");
    let credits = Credits::new(pool.clone());
    let detail = json!({ "source": "mana-topup", "txHash": tx_hash });
    let grant = |amount: &'static str| GrantRequest {
        address: &addr,
        amount,
        kind: "purchase",
        reason: Some("MANA top-up"),
        actor: Some("mana-topup"),
        idempotency_key: Some(&idem),
        detail: &detail,
        studio_name: None,
    };

    let first = credits.admin_grant_credits(grant("250")).await.unwrap();
    assert!(!first.replayed);
    assert_eq!(first.applied, "250");

    let prior = credits
        .find_grant_by_idempotency_key(&idem)
        .await
        .unwrap()
        .expect("committed grant visible");
    assert_eq!(prior.address, addr);
    assert_eq!(prior.amount, "250");
    assert_eq!(prior.available, first.available);

    let second = credits.admin_grant_credits(grant("250")).await.unwrap();
    assert!(second.replayed);
    assert_eq!(second.applied, "250");
    assert_eq!(second.available, first.available);

    let ledger_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.ledger WHERE address = $1 AND kind = 'purchase'",
    )
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ledger_rows, 1);

    assert!(
        credits.admin_grant_credits(grant("251")).await.is_err(),
        "drifted amount under a used key must not grant"
    );
    assert_eq!(available(&pool, &addr).await, "250");

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn an_operator_grant_notifies_once_and_a_purchase_never() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let idem = unique("grant");
    let credits = Credits::new(pool.clone())
        .with_shop_base_url("https://example.org/shop/")
        .with_notifications_cdn_url("https://cdn.example.org/");
    let detail = json!({});
    let grant = |amount: &'static str, kind: &'static str, keyed: bool| GrantRequest {
        address: &addr,
        amount,
        kind,
        reason: None,
        actor: Some("ops"),
        idempotency_key: keyed.then_some(idem.as_str()),
        detail: &detail,
        studio_name: None,
    };
    assert!(
        !credits
            .admin_grant_credits(grant("1250", "grant", true))
            .await
            .unwrap()
            .replayed
    );
    assert!(
        credits
            .admin_grant_credits(grant("1250", "grant", true))
            .await
            .unwrap()
            .replayed
    );
    credits
        .admin_grant_credits(grant("2.5", "grant", false))
        .await
        .unwrap();
    credits
        .admin_grant_credits(grant("9", "purchase", false))
        .await
        .unwrap();
    credits
        .admin_grant_credits(GrantRequest {
            studio_name: Some(" Acme Studio "),
            ..grant("30", "grant", false)
        })
        .await
        .unwrap();

    let metadata: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT metadata FROM social.notifications WHERE address = $1 AND type = 'credits_on_demand_granted' ORDER BY (metadata->>'usdCents')::int DESC",
    )
    .bind(&addr)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        metadata,
        vec![
            json!({
                "creditsGranted": 1250, "denomination": "USD", "usdCents": 12500,
                "image": "https://cdn.example.org/credits/notification-icon.png",
                "title": "Credits added to your account",
                "description": "You received 1,250 Credits. They never expire: spend them in the Shop.",
                "link": "https://example.org/shop",
            }),
            json!({
                "creditsGranted": 30, "denomination": "USD", "usdCents": 300,
                "studioName": "Acme Studio",
                "image": "https://cdn.example.org/credits/notification-icon.png",
                "title": "A gift from Acme Studio",
                "description": "Acme Studio gifted you 30 Credits. They never expire: spend them in the Shop.",
                "link": "https://example.org/shop",
            }),
            json!({
                "creditsGranted": 2.5, "denomination": "USD", "usdCents": 25,
                "image": "https://cdn.example.org/credits/notification-icon.png",
                "title": "Credits added to your account",
                "description": "You received 2.5 Credits. They never expire: spend them in the Shop.",
                "link": "https://example.org/shop",
            }),
        ],
        "the replay and the purchase add nothing"
    );
    sqlx::query("DELETE FROM social.notifications WHERE address = $1")
        .bind(&addr)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn mana_topup_route_verifies_through_the_economy_and_grants_once() {
    let Some(pool) = pool().await else { return };
    let wallet = scratch_wallet();
    let tx_hash = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let pending = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let shallow = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let cheaper_then = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let unpriced = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    // Rates recorded at fixed past instants no other test writes near; each
    // test transfer is mined 10 s after one of them.
    let snapshot_at = |ts: i64| chrono::DateTime::from_timestamp(ts, 0).unwrap().naive_utc();
    let (at_quarter, at_fifth, at_nothing) = (978_307_200_i64, 978_393_600_i64, 1_009_843_200_i64);
    for (ts, rate) in [(at_quarter, "0.25"), (at_fifth, "0.20")] {
        sqlx::query("INSERT INTO economy.price_snapshots (source, mana_usd, taken_at) VALUES ('coingecko', $1::numeric, $2)")
            .bind(rate)
            .bind(snapshot_at(ts))
            .execute(&pool)
            .await
            .unwrap();
    }
    let block = |ts: i64, confirmations: u64| super::mana_payments::TransferBlock {
        number: 1_000,
        timestamp: ts + 10,
        confirmations,
    };
    let payment = |block: super::mana_payments::TransferBlock| ManaPaymentVerification::Confirmed {
        from: wallet.address.clone(),
        to: "0x1111111111111111111111111111111111111111".into(),
        value_wei: "100000000000000000000".into(),
        block,
    };
    let mut payments = MockPayments::default();
    for (hash, b) in [
        (&tx_hash, block(at_quarter, 64)),
        (&shallow, block(at_quarter, 3)),
        (&cheaper_then, block(at_fifth, 64)),
        (&unpriced, block(at_nothing, 64)),
    ] {
        payments.verifications.insert(hash.clone(), payment(b));
    }
    payments
        .verifications
        .insert(pending.clone(), ManaPaymentVerification::Pending);
    let state = state_with(
        pool.clone(),
        StateCfg::default(),
        FakeMarket::default().with_mana_usd("0.25"),
        payments,
    );
    let app = app(state);

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": pending })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["status"], "pending");

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": shallow })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "too few confirmations: {body}"
    );

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": unpriced })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "an old transfer with no recorded rate: {body}"
    );

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": cheaper_then })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["creditsGranted"], "200",
        "priced at the rate when it was mined, below today's"
    );
    cleanup(&pool, &wallet.address).await;

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": tx_hash.to_uppercase().replace("0X", "0x") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["creditsGranted"], "250");
    assert_eq!(body["available"], "250");
    assert_eq!(body["txHash"], tx_hash);

    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": tx_hash })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["creditsGranted"], "250",
        "a replay serves the original grant"
    );
    assert_eq!(available(&pool, &wallet.address).await, "250");

    let stranger = scratch_wallet();
    let (status, _) = call(
        &app,
        &stranger,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": tx_hash })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "another wallet cannot claim the same transaction"
    );

    let (status, body) = send(
        &app,
        "GET",
        "/credits/topup/mana/quote?credits=250",
        HeaderMap::new(),
        None,
    )
    .await
    .pipe(|(s, _, b)| (s, b));
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["weiSuggested"], "102000000000000000000");
    assert_eq!(body["manaUsd"], "0.25");

    cleanup(&pool, &wallet.address).await;
    sqlx::query("DELETE FROM economy.price_snapshots WHERE taken_at = ANY($1)")
        .bind(vec![snapshot_at(at_quarter), snapshot_at(at_fifth)])
        .execute(&pool)
        .await
        .unwrap();
}

trait Pipe: Sized {
    fn pipe<T>(self, f: impl FnOnce(Self) -> T) -> T {
        f(self)
    }
}

impl<T> Pipe for T {}

#[tokio::test]
async fn progress_keeps_missing_rows_and_balances_in_one_query() {
    let Some(pool) = pool().await else { return };
    let credits = Credits::new(pool.clone());
    let missing = scratch_wallet().address;
    let program = scratch_wallet().address;
    let credit = scratch_wallet().address;
    let both = scratch_wallet().address;
    let flagged = scratch_wallet().address;
    credits.mark_started(&program).await.unwrap();
    sqlx::query("INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'test')")
        .bind(&flagged)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO credits.wallets (address, available, earned_available, is_blocked_for_claiming, has_started_program) VALUES ($1, 12.5, 2.5, TRUE, FALSE), ($2, 10, 4, FALSE, FALSE)")
        .bind(&credit)
        .bind(&both)
        .execute(&pool)
        .await
        .unwrap();
    for (address, started, values) in [
        (&missing, false, None),
        (&program, true, Some((0, 0, false))),
        (&credit, false, Some((125, 25, true))),
        (&both, false, Some((100, 40, false))),
        (&flagged, false, Some((0, 0, true))),
    ] {
        let (actual_started, actual_credits) = credits.user_progress(address).await.unwrap();
        assert_eq!(actual_started, started, "{address}");
        assert_eq!(
            actual_credits.map(|c| (c.available_cents, c.earned_cents, c.is_blocked_for_claiming)),
            values,
            "{address}: integer cents at the peg"
        );
    }
    for a in [&missing, &program, &credit, &both, &flagged] {
        cleanup(&pool, a).await;
    }
}

fn future() -> chrono::NaiveDateTime {
    super::store::now() + chrono::Duration::minutes(10)
}

fn na<'a>(
    id: &'a str,
    addr: &'a str,
    usd_cents: i64,
    expires: chrono::NaiveDateTime,
) -> NewAuthorization<'a> {
    NewAuthorization {
        id,
        address: addr,
        usd_cents,
        amount_wei: "1000000000000000000",
        trade_id: Some("trade-x"),
        contract_address: None,
        item_id: None,
        source: None,
        expires_at: expires,
    }
}

async fn authorized_sum_cents(pool: &PgPool, addr: &str) -> i64 {
    sqlx::query_scalar("SELECT COALESCE(SUM(usd_cents), 0)::bigint FROM credits.authorizations WHERE address = $1 AND status IN ('authorized', 'retired')")
        .bind(addr)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn authorized_count(pool: &PgPool, addr: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.authorizations WHERE address = $1 AND status IN ('authorized', 'retired')").bind(addr).fetch_one(pool).await.unwrap()
}

#[tokio::test]
async fn sequential_reservations_never_over_pledge_the_balance() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_paid_credits(&pool, &addr, "100").await;

    credits
        .reserve_authorization(
            &na(&format!("{addr}-a"), &addr, 600, future()),
            &unique("k1"),
        )
        .await
        .expect("first $6 reservation fits in 100 credits ($10)");
    let over = credits
        .reserve_authorization(
            &na(&format!("{addr}-b"), &addr, 600, future()),
            &unique("k2"),
        )
        .await
        .expect_err("second $6 overshoots the remaining $4");
    assert!(matches!(over, ApiError::PaymentRequired(_)), "got {over:?}");
    credits
        .reserve_authorization(
            &na(&format!("{addr}-c"), &addr, 400, future()),
            &unique("k3"),
        )
        .await
        .expect("the remaining $4 is still reservable");
    let broke = credits
        .reserve_authorization(&na(&format!("{addr}-d"), &addr, 1, future()), &unique("k4"))
        .await
        .expect_err("nothing left, not even a cent");
    assert!(
        matches!(broke, ApiError::PaymentRequired(_)),
        "got {broke:?}"
    );

    assert_eq!(
        authorized_sum_cents(&pool, &addr).await,
        1000,
        "pledged total equals the balance and never exceeds it"
    );
    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn concurrent_full_balance_reservations_admit_exactly_one() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    seed_paid_credits(&pool, &addr, "100").await;

    let mut handles = Vec::new();
    for i in 0..8 {
        let credits = Credits::new(pool.clone());
        let addr = addr.clone();
        handles.push(tokio::spawn(async move {
            let id = format!("{addr}-c{i}");
            let key = format!("{addr}:c{i}");
            credits
                .reserve_authorization(&na(&id, &addr, 1000, future()), &key)
                .await
                .is_ok()
        }));
    }
    let mut wins = 0;
    for h in handles {
        if h.await.unwrap() {
            wins += 1;
        }
    }
    assert_eq!(wins, 1, "exactly one concurrent full-balance claim may win");
    assert_eq!(authorized_count(&pool, &addr).await, 1);
    assert_eq!(authorized_sum_cents(&pool, &addr).await, 1000);
    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn replay_cancel_and_expiry_of_reservations() {
    // Its own database: the expiry sweep walks every wallet, and a neighbour's stale
    // authorization on the shared one would be counted in this test's sweep.
    let Some(db) = OwnDatabase::create("expiry").await else {
        return;
    };
    let pool = db.pool.clone();
    let addr = scratch_wallet().address;
    let credits = Credits::new(pool.clone());
    seed_paid_credits(&pool, &addr, "100").await;

    let key = unique("same");
    let id_first = format!("{addr}-first");
    let first = credits
        .reserve_authorization(&na(&id_first, &addr, 500, future()), &key)
        .await
        .unwrap();
    assert!(!first.replayed);
    let second = credits
        .reserve_authorization(&na(&format!("{addr}-second"), &addr, 500, future()), &key)
        .await
        .unwrap();
    assert!(second.replayed, "same key must replay");
    assert_eq!(second.id, id_first, "replay returns the ORIGINAL id");
    assert_eq!(authorized_count(&pool, &addr).await, 1);

    // a cancel retires the pledge but frees no budget: the signed credit
    // stays spendable on chain until it expires
    credits
        .reserve_authorization(
            &na(&format!("{addr}-full"), &addr, 500, future()),
            &unique("k"),
        )
        .await
        .expect("the rest of the balance");
    let broke = credits
        .reserve_authorization(&na(&format!("{addr}-x"), &addr, 1, future()), &unique("k"))
        .await
        .expect_err("no budget left");
    assert!(matches!(broke, ApiError::PaymentRequired(_)));
    let retired = credits
        .retire_intents(std::slice::from_ref(&id_first), &addr)
        .await
        .unwrap();
    assert_eq!(
        (retired.retired, retired.ids.as_slice()),
        (1, std::slice::from_ref(&id_first))
    );
    assert_eq!(
        credits
            .get_authorization(&id_first)
            .await
            .unwrap()
            .unwrap()
            .status,
        "retired"
    );
    let still = credits
        .reserve_authorization(
            &na(&format!("{addr}-again"), &addr, 500, future()),
            &unique("k"),
        )
        .await
        .expect_err("a retired pledge still counts until the chain has been read past its expiry");
    assert!(matches!(still, ApiError::PaymentRequired(_)), "{still:?}");
    assert_eq!(
        authorized_sum_cents(&pool, &addr).await,
        1000,
        "authorized and retired pledges both count"
    );
    assert_eq!(credits.spendable(&addr).await.unwrap().spendable_cents(), 0);

    // a live reservation blocks a spend of the pledged balance
    let blocked = credits
        .spend(&addr, "1", "checkout:blocked", None)
        .await
        .expect_err("balance pledged to a live authorization is unspendable");
    assert!(matches!(blocked, ApiError::PaymentRequired(_)));

    // the expiry sweep frees stale ones once the CreditUsed index has read
    // past them: the retired one to 'released', the live one to 'expired'
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE address = $1")
        .bind(&addr)
        .bind(super::store::now() - chrono::Duration::minutes(1))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        credits.expire_stale_authorizations().await.unwrap(),
        0,
        "with no index nothing has read the chain past them"
    );
    super::usage_tests::index_folded_past_now(&pool).await;
    let credits = credits.with_usage_index(137);
    assert_eq!(credits.expire_stale_authorizations().await.unwrap(), 2);
    assert_eq!(authorized_count(&pool, &addr).await, 0);
    assert_eq!(
        credits
            .get_authorization(&id_first)
            .await
            .unwrap()
            .unwrap()
            .status,
        "released"
    );
    assert_eq!(
        credits
            .get_authorization(&format!("{addr}-full"))
            .await
            .unwrap()
            .unwrap()
            .status,
        "expired"
    );
    credits
        .reserve_authorization(
            &na(&format!("{addr}-again"), &addr, 500, future()),
            &unique("k"),
        )
        .await
        .expect("swept pledges free the budget");
    credits
        .spend(&addr, "1", "checkout:freed", None)
        .await
        .expect("the rest is spendable again");

    db.drop().await;
}

#[tokio::test]
async fn priced_authorization_derives_the_wei_from_the_oracle() {
    let Some(pool) = pool().await else { return };
    let credits = Credits::new(pool.clone());
    let addr = scratch_wallet().address;
    seed_paid_credits(&pool, &addr, "100").await;
    let expires = future();
    let priced = |id: String, cents: i64| {
        NewAuthorization {
            amount_wei: "",
            source: Some("qc"),
            ..na("", "", cents, expires)
        }
        .with_id_and_address(id, &addr)
    };

    let key = unique("qc-auth");
    let (first, rate) = credits
        .reserve_authorization_priced(&priced(format!("{addr}-a"), 600), "0.5", &key)
        .await
        .unwrap();
    assert!(!first.replayed);
    assert_eq!(first.usd_cents, 600);
    assert_eq!(
        first.amount_wei, "12000000000000000000",
        "6.00 USD at 0.5 USD/MANA is 12 MANA"
    );
    assert_eq!(rate, "500000000000000000");

    let (replay, rate) = credits
        .reserve_authorization_priced(&priced(format!("{addr}-b"), 900), "0.25", &key)
        .await
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.id, format!("{addr}-a"));
    assert_eq!(replay.amount_wei, "12000000000000000000");
    assert_eq!(rate, "250000000000000000");

    let err = credits
        .reserve_authorization_priced(&priced(format!("{addr}-c"), 401), "0.5", &unique("c"))
        .await
        .expect_err("over budget");
    assert!(matches!(err, ApiError::PaymentRequired(_)), "{err:?}");
    let (third, _) = credits
        .reserve_authorization_priced(&priced(format!("{addr}-d"), 399), "0.5", &unique("d"))
        .await
        .unwrap();
    assert_eq!(third.amount_wei, "7980000000000000000");

    let stranger = scratch_wallet().address;
    let err = credits
        .reserve_authorization_priced(
            &priced(format!("{stranger}-e"), 1)
                .with_id_and_address(format!("{stranger}-e"), &stranger),
            "0.5",
            &unique("e"),
        )
        .await
        .expect_err("no wallet");
    assert!(matches!(err, ApiError::PaymentRequired(_)), "{err:?}");

    let given = credits
        .reserve_authorization(
            &NewAuthorization {
                amount_wei: "123",
                ..na(&format!("{addr}-f"), &addr, 1, expires)
            },
            &unique("f"),
        )
        .await
        .unwrap();
    assert_eq!(
        given.amount_wei, "123",
        "the given-wei path keeps the caller's amount verbatim"
    );
    assert_eq!(authorized_count(&pool, &addr).await, 3);

    cleanup(&pool, &addr).await;
}

#[test]
fn the_default_settings_sign_the_buffered_quote_and_an_explicit_headroom_is_kept() {
    let defaults = Settings::parse(RawSettings::default()).unwrap();
    assert_eq!(
        (defaults.credit_cap_headroom_pct, defaults.credit_buffer_bps),
        (100, 200)
    );
    let explicit = Settings::parse(RawSettings {
        credit_cap_headroom_pct: 150,
        ..RawSettings::default()
    })
    .unwrap();
    assert_eq!(explicit.credit_cap_headroom_pct, 150);

    // 4 MANA quoted at 0.5 USD/MANA ($2): what each configuration signs.
    let rate = crate::types::ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let signed = |buffer_bps, headroom_pct| {
        crate::types::CreditSizing::new(rate, buffer_bps, headroom_pct)
            .unwrap()
            .cap(UsdCents::new(200))
            .unwrap()
            .get()
            .to_string()
    };
    assert_eq!(
        signed(defaults.credit_buffer_bps, defaults.credit_cap_headroom_pct),
        "4080000000000000000",
        "1.02x by default"
    );
    assert_eq!(
        signed(200, 150),
        "6120000000000000000",
        "1.53x with headroom 150"
    );
    assert_eq!(
        signed(1_000, 100),
        "4400000000000000000",
        "1.10x with the largest buffer, no headroom"
    );
    assert_eq!(
        signed(1_000, 150),
        "6600000000000000000",
        "1.65x with both at their maximum"
    );
}

#[tokio::test]
async fn a_five_dollar_pack_signs_the_mana_of_five_hundred_cents_on_the_authorize_lane() {
    let Some(db) = OwnDatabase::create("peg").await else {
        return;
    };
    let pool = db.pool.clone();
    let contract = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5".to_string();
    let signer_key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3";
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        // Parsed as Amoy, where the mock card may run; the lane below is then pointed at 137 by hand.
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key.into()),
        credits_manager_contract: Some(contract.clone()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(contract.clone()),
        ..super::usage::Settings::default()
    };
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
    // The rounding-vectors.json oracle case: 30000000 at 8 decimals is 0.30 USD/MANA.
    let vectors: Value = serde_json::from_str(
        &std::fs::read_to_string(format!(
            "{}/../tests/fixtures/shop/rounding-vectors.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap(),
    )
    .unwrap();
    let case = &vectors["usdCentsToManaWei"]["cases"][0];
    assert_eq!(
        (
            case["cents"].as_i64(),
            case["rate"].as_str(),
            case["decimals"].as_u64(),
            case["bufferBps"].as_u64()
        ),
        (Some(200), Some("30000000"), Some(8), Some(200))
    );
    let rate = alloy_primitives::U256::from(30_000_000u64);
    let vector_wei = |cents: i64, buffer_bps: u32| {
        ManaWei::from_usd_cents(UsdCents::new(cents), rate, 8, buffer_bps)
            .unwrap()
            .get()
            .to_string()
    };
    assert_eq!(
        vector_wei(200, 200),
        case["manaWei"].as_str().unwrap(),
        "the fixture's buffered cap"
    );
    let market = FakeMarket::default()
        .with_item(COLLECTION, "200", "4000000000000000000", true)
        .with_item(COLLECTION, "95", "1900000000000000000", true)
        .with_item(COLLECTION, "201", "4020000000000000000", true)
        .with_item(COLLECTION, "1", "20000000000000000", true)
        .with_mana_usd("0.5");
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(())))),
    );
    let lane = app(state);
    let wallet = scratch_wallet();

    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        "/credits/packs/credits_usd_5/mock-purchase",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["creditsGranted"], "50", "the $5 pack is 50 credits");
    assert_eq!(available(&pool, &wallet.address).await, "50");

    // The rule derives every line from the catalogue: store items priced
    // in MANA at 0.5 USD/MANA (200, 95, 201 and 1 cents); the client's
    // usdPriceCents must be the server's quote.
    let authorize = |cents: i64, item: &'static str| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(lane, wallet, "post", "/credits/credits/authorize", &[], Some(json!({ "usdPriceCents": cents, "contractAddress": COLLECTION, "itemId": item }))).await
        }
    };
    let rate = crate::types::ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let sizing = crate::types::CreditSizing::new(rate, 200, 100).unwrap();
    let cap = |quoted: i64| sizing.cap(UsdCents::new(quoted)).unwrap().get().to_string();
    let (status, v) = authorize(200, "200").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["usdCents"], 200);
    assert_eq!(v["oracleRate"], "500000000000000000");
    assert_eq!(
        v["credit"]["amount"],
        cap(200),
        "the signed value is the quoted MANA need plus the oracle buffer, times the headroom"
    );
    assert_eq!(
        v["credit"]["amount"], "4080000000000000000",
        "4 MANA * 1.02, no headroom"
    );
    assert_eq!(v["maxCreditedValue"], v["credit"]["amount"]);
    assert_eq!(v["credit"]["availableAmount"], v["credit"]["amount"]);
    assert_eq!(v["credit"]["contract"], contract.as_str());
    let expires = v["credit"]["expiresAt"].as_i64().unwrap();
    let now = chrono::Utc::now().timestamp();
    assert!(
        (now + 290..=now + 300).contains(&expires),
        "unix seconds, 300 s TTL: {expires} vs {now}"
    );

    let (status, v) = authorize(95, "95").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v["usdCents"], 100,
        "a price rounds up to whole credits before it is pledged"
    );
    assert_eq!(
        v["credit"]["amount"],
        cap(95),
        "the cap follows the quote, not the rounded charge"
    );

    let (status, v) = authorize(200, "95").await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the client's price is not the catalogue's: {v}"
    );
    assert_eq!(v["error"], "Price changed");
    assert_eq!(
        v["lines"][0],
        json!({ "index": 0, "quotedCents": 95, "requestedCents": 200 })
    );

    let (status, v) = authorize(201, "201").await;
    assert_eq!(
        status,
        StatusCode::PAYMENT_REQUIRED,
        "201 cents is 21 credits; 20 remain: {v}"
    );
    assert_eq!(
        (
            v["error"].as_str(),
            v["balanceCents"].as_i64(),
            v["requiredCents"].as_i64()
        ),
        (Some("Insufficient credits"), Some(200), Some(210))
    );
    let (status, v) = authorize(200, "200").await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, v) = authorize(1, "1").await;
    assert_eq!(
        status,
        StatusCode::PAYMENT_REQUIRED,
        "the pack is fully pledged: {v}"
    );
    assert_eq!(v["balanceCents"], 0);

    let (pledged_cents, signed_wei): (i64, String) = sqlx::query_as(
        "SELECT SUM(usd_cents)::bigint, SUM(amount_wei)::text FROM credits.authorizations WHERE address = $1 AND status = 'authorized'",
    )
    .bind(&wallet.address)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pledged_cents, 500, "a $5 pack pledges $5");
    let signed = alloy_primitives::U256::from_str_radix(&signed_wei, 10).unwrap();
    let parse = |s: String| alloy_primitives::U256::from_str_radix(&s, 10).unwrap();
    assert_eq!(
        signed,
        parse(cap(200)) * alloy_primitives::U256::from(2) + parse(cap(95))
    );
    assert!(
        signed < ManaWei::from_mana(11).get(),
        "$4.95 at 0.5 USD/MANA is 9.9 MANA, ~10.1 with the buffer, not the 153 the 100-cent peg signed: {signed}"
    );
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.authorization_lines l JOIN credits.authorizations a ON a.id = l.authorization_id WHERE a.address = $1 AND l.sale_kind = 'primary_mint' AND l.asset_kind = 'wearable'").bind(&wallet.address).fetch_one(&pool).await.unwrap();
    assert_eq!(
        lines, 3,
        "each credit records the rule's derivation of its line"
    );

    let spend = Credits::new(pool.clone())
        .spend(&wallet.address, "1", "checkout:held", None)
        .await
        .expect_err("the pledged pack is held at ten cents a credit");
    assert!(matches!(spend, ApiError::PaymentRequired(_)), "{spend:?}");

    // The balance route: the pledges are on hold, the spendable balance is what is left.
    let (status, v) = call(
        &lane,
        &wallet,
        "get",
        &format!("/credits/users/{}/credits", wallet.address),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        (
            v["usd"]["balanceCents"].as_i64(),
            v["usd"]["credits"].as_i64()
        ),
        (Some(0), Some(0))
    );
    assert_eq!(
        (
            v["usd"]["held"]["cents"].as_i64(),
            v["usd"]["held"]["credits"].as_i64()
        ),
        (Some(500), Some(50))
    );
    assert_eq!(v["usd"]["held"]["purchases"].as_array().unwrap().len(), 3);
    assert_eq!(
        v["usd"]["held"]["purchases"][0]["contractAddress"],
        COLLECTION
    );
    db.drop().await;
}

/// The tests' MANA/USD feed: a rate (or a refusal) per marketplace, and the
/// marketplaces it was asked about.
#[derive(Default)]
struct FakeFeed {
    answers: std::sync::Mutex<HashMap<Address, Result<String, String>>>,
    asked: std::sync::Mutex<Vec<(u64, Address)>>,
}

impl FakeFeed {
    fn answer(&self, marketplace: Address, answer: Result<&str, &str>) {
        self.answers.lock().unwrap().insert(
            marketplace,
            answer.map(str::to_string).map_err(str::to_string),
        );
    }

    fn asked(&self) -> Vec<(u64, Address)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl super::feed::MarketplaceFeed for FakeFeed {
    async fn read(
        &self,
        chain_id: u64,
        marketplace: Address,
    ) -> Result<super::feed::FeedReading, String> {
        self.asked.lock().unwrap().push((chain_id, marketplace));
        let answer = self
            .answers
            .lock()
            .unwrap()
            .get(&marketplace)
            .cloned()
            .unwrap_or_else(|| Err("no feed for this marketplace".to_string()))?;
        Ok(super::feed::FeedReading {
            rate: crate::types::ManaUsdRate::parse_usd_per_mana(&answer).unwrap(),
            aggregator: Address::repeat_byte(0xa1),
            tolerance_secs: 3_600,
            updated_at_s: chrono::Utc::now().timestamp(),
            block: 1,
            block_hash: alloy_primitives::B256::ZERO,
            block_time_s: chrono::Utc::now().timestamp(),
        })
    }
}

#[test]
fn the_feed_age_limit_is_a_positive_comparable_number_of_seconds() {
    let with = |secs: u64| {
        Settings::parse(RawSettings {
            credits_usd_pegged_feed_max_age_secs: secs,
            ..RawSettings::default()
        })
    };
    assert_eq!(
        Settings::parse(RawSettings::default())
            .unwrap()
            .credits_usd_pegged_feed_max_age_secs,
        3_600
    );
    assert!(with(0).is_err(), "0 would refuse every USD-pegged credit");
    assert!(with(1).is_ok());
    assert!(with(i64::MAX as u64).is_ok());
    assert!(
        with(i64::MAX as u64 + 1).is_err(),
        "past i64::MAX the limit cannot be compared with a timestamp"
    );
}

#[tokio::test]
async fn a_usd_pegged_credit_is_sized_at_its_listed_marketplaces_feed_within_the_quotes_cap() {
    let Some(db) = OwnDatabase::create("feed").await else {
        return;
    };
    let pool = db.pool.clone();
    let manager = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5".to_string();
    let signer_key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3";
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key.into()),
        credits_manager_contract: Some(manager.clone()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(manager.clone()),
        ..super::usage::Settings::default()
    };
    // The index has folded no block time yet: no expiry can be confirmed.
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(&manager)
        .execute(&pool)
        .await
        .unwrap();
    // Polygon's V3 marketplace and its first off-chain marketplace (both
    // allowed by the CreditsManager), a contract it does not allow, and
    // Amoy's V3 deployment named on a Polygon trade.
    const LISTED: &str = "0xe38ef22abe871513555cba89adfe45ab4f548ada";
    const FIRST_OFFCHAIN: &str = "0x540fb08edb56aae562864b390542c97f562825ba";
    const UNLISTED: &str = "0x00000000000000000000000000000000000000e1";
    const AMOY_V3: &str = "0x36fd1434a6c4b8ade80c9847c1d15033ce34488c";
    const MANA_POLYGON: &str = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
    let marketplace = Address::from_str(LISTED).unwrap();
    let trade = |contract: &str, received: Value| {
        json!({ "id": "x", "signer": CREATOR, "signature": "0x00", "type": "public_item_order", "network": "MATIC", "chainId": 137, "contract": contract,
                "checks": { "uses": 1, "expiration": 4102444800000i64, "effective": 0, "salt": "0x", "contractSignatureIndex": 0, "signerSignatureIndex": 0 },
                "sent": [{ "assetType": 4, "contractAddress": COLLECTION, "itemId": "4" }], "received": [received] })
    };
    // $2.00 pegged (USD wei), and 4 MANA.
    let usd_two = json!({ "assetType": 2, "contractAddress": MANA_POLYGON, "amount": "2000000000000000000", "beneficiary": CREATOR });
    let mana_four = json!({ "assetType": 1, "contractAddress": MANA_POLYGON, "amount": "4000000000000000000", "beneficiary": CREATOR });
    let market = FakeMarket::default()
        .with_item(COLLECTION, "4", "4000000000000000000", true)
        .with_trade("be6e", trade(LISTED, usd_two.clone()))
        .with_trade("0bad", trade(UNLISTED, usd_two.clone()))
        .with_trade("0bad-1", trade(UNLISTED, mana_four))
        .with_trade("a0e1", trade(AMOY_V3, usd_two.clone()))
        .with_trade("f1a5", trade(FIRST_OFFCHAIN, usd_two))
        .with_mana_usd("0.5");
    let feed = Arc::new(FakeFeed::default());
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(()))))
        .with_feed(feed.clone()),
    );
    let lane = app(state.clone());
    let funded = || async {
        let wallet = scratch_wallet();
        let (status, v) = call(
            &lane,
            &wallet,
            "post",
            "/credits/packs/credits_usd_5/mock-purchase",
            &[],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        wallet
    };
    let wallet = funded().await;
    let authorize = |body: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize",
                &[],
                Some(body),
            )
            .await
        }
    };
    let pegged = json!({ "usdPriceCents": 200, "tradeId": "be6e" });
    let rows = |address: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (String, String, String, i16, i64)>(
                "SELECT id, status, oracle_rate::text, oracle_decimals, usd_cents FROM credits.authorizations WHERE address = $1 ORDER BY created_at",
            )
            .bind(address)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let held = |address: String| {
        let state = state.clone();
        async move { state.credits.spendable(&address).await.unwrap().held_cents }
    };
    feed.answer(marketplace, Ok("0.5"));

    // A trade on a marketplace this node does not list, or on a listed one
    // of another chain, is refused by the rule: no feed read, nothing signed
    // or reserved, whether it is USD-pegged or priced in MANA.
    for (trade_id, what) in [
        ("0bad", "an unknown contract"),
        ("0bad-1", "an unknown contract, MANA-priced"),
        ("a0e1", "the Amoy marketplace on a Polygon trade"),
    ] {
        let (status, v) = authorize(json!({ "usdPriceCents": 200, "tradeId": trade_id })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {v}");
        assert_eq!(v["refusal"], "unlisted_marketplace", "{what}: {v}");
    }
    assert!(feed.asked().is_empty(), "no feed was read");
    assert!(rows(wallet.address.clone()).await.is_empty());

    // No feed answer: refused before anything is signed or reserved.
    feed.answer(marketplace, Err("the round is stale"));
    let (status, v) = authorize(pegged.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["source"], super::feed::SOURCE, "{v}");
    assert!(
        rows(wallet.address.clone()).await.is_empty(),
        "nothing reserved: {v}"
    );
    assert_eq!(available(&pool, &wallet.address).await, "50");
    assert_eq!(
        feed.asked(),
        vec![(137, marketplace)],
        "the listed marketplace is read"
    );

    // The feed answers 0.495 while the snapshot says 0.50: the $2 trade needs
    // 4.0404 MANA, under the 4.08 its quote allows; the credit is held to
    // that reference rather than the 4.12 the buffered need would be.
    feed.answer(marketplace, Ok("0.495"));
    let (status, v) = authorize(pegged.clone()).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["credit"]["amount"], "4080000000000000000", "{v}");
    assert_eq!(
        v["maxCreditedValue"], v["credit"]["amount"],
        "the spend limit is the signed value"
    );
    assert_eq!(
        v["usdCents"], 200,
        "the debit is the quoted cents, whatever the rate"
    );
    assert_eq!(v["oracleRate"], "495000000000000000");
    let first = rows(wallet.address.clone()).await;
    assert_eq!(first.len(), 1);
    assert_eq!(
        (first[0].2.as_str(), first[0].3, first[0].4),
        ("495000000000000000", 18, 200),
        "the row records the feed rate a remainder is priced at"
    );
    assert_eq!(
        super::settlement::remainder_credits(
            "1010000000000000000",
            Some(&first[0].2),
            Some(first[0].3)
        ),
        Some(5),
        "1.01 MANA at 0.495 is 50 cents, 5 credits (at the 0.50 snapshot it would be 6)"
    );

    // At 0.45 the trade needs 4.44 MANA, above the 4.08 the quote allows:
    // refused, not signed short and not signed larger.
    feed.answer(marketplace, Ok("0.45"));
    let (status, v) = authorize(pegged.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(
        (&v["source"], &v["configure"]),
        (
            &json!(super::feed::DIVERGED_SOURCE),
            &json!(super::feed::DIVERGED_CONFIGURE)
        ),
        "a feed that answered but diverged is told apart from one that could not be read: {v}"
    );
    assert_eq!(
        rows(wallet.address.clone()).await.len(),
        1,
        "nothing more reserved"
    );

    // The buyer cancels the first credit (say its purchase reverted). Its
    // signature can still be used until it expires, so its reservation stays.
    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        "/credits/credits/authorize/cancel",
        &[],
        Some(json!({ "salts": [first[0].0] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        held(wallet.address.clone()).await,
        200,
        "a retired credit is still held"
    );

    // A new authorization needs balance of its own: 400 of the 500 cents
    // are held after it, so a third is refused.
    feed.answer(marketplace, Ok("0.5"));
    let (status, v) = authorize(pegged.clone()).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v["credit"]["amount"], "4080000000000000000",
        "4 MANA at 0.50, times 1.02"
    );
    assert_eq!(held(wallet.address.clone()).await, 400);
    let reads = feed.asked().len();
    let (status, v) = authorize(pegged.clone()).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{v}");
    assert_eq!(held(wallet.address.clone()).await, 400);
    assert_eq!(
        feed.asked().len(),
        reads,
        "a wallet without the balance is refused before the feed is read"
    );

    // Past the retired credit's expiry by the clock, but the index has not
    // read the chain that far: the reservation is kept.
    sqlx::query("UPDATE credits.authorizations SET expires_at = timezone('UTC', now()) - interval '1 minute' WHERE id = $1")
        .bind(&first[0].0)
        .execute(&pool)
        .await
        .unwrap();
    state.credits.expire_stale_authorizations().await.unwrap();
    assert_eq!(rows(wallet.address.clone()).await[0].1, "retired");
    assert_eq!(
        held(wallet.address.clone()).await,
        400,
        "the clock alone never releases a credit"
    );
    // Once the index has folded a block past the expiry, it is released.
    sqlx::query("UPDATE credits.usage_index_cursor SET folded_block_time = timezone('UTC', now()) WHERE chain_id = 137")
        .execute(&pool)
        .await
        .unwrap();
    state.credits.expire_stale_authorizations().await.unwrap();
    assert_eq!(rows(wallet.address.clone()).await[0].1, "released");
    assert_eq!(held(wallet.address.clone()).await, 200);

    // A retry of the same signed request while the feed is down answers the
    // credit already reserved: same salt, value and signature, one reservation.
    let other = funded().await;
    let headers = signed_headers(&other, "post", "/credits/credits/authorize").await;
    let send_as = |headers: HeaderMap| {
        let lane = &lane;
        let pegged = pegged.clone();
        async move {
            send(
                lane,
                "POST",
                "/credits/credits/authorize",
                headers,
                Some(pegged),
            )
            .await
        }
    };
    let (status, _, original) = send_as(headers.clone()).await;
    assert_eq!(status, StatusCode::OK, "{original}");
    feed.answer(marketplace, Err("the endpoint is down"));
    let asked = feed.asked().len();
    let (status, _, replayed) = send_as(headers).await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(
        replayed["credit"], original["credit"],
        "the same credit, signature included"
    );
    assert_eq!(feed.asked().len(), asked, "a replay never reads the feed");
    assert_eq!(
        rows(other.address.clone()).await.len(),
        1,
        "one reservation"
    );
    // Another wallet sending the same lines cannot reach that row.
    let third = funded().await;
    let (status, _, v) =
        send_as(signed_headers(&third, "post", "/credits/credits/authorize").await).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(rows(third.address.clone()).await.is_empty());

    // A group with no USD-pegged line never reads the feed and records the
    // quote rate.
    feed.answer(marketplace, Ok("0.5"));
    let asked = feed.asked().len();
    let (status, v) = call(
        &lane,
        &third,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(json!({ "usdPriceCents": 200, "contractAddress": COLLECTION, "itemId": "4" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(feed.asked().len(), asked);
    assert_eq!(v["oracleRate"], "500000000000000000");

    // A mirrored trade on the first off-chain marketplace is one the
    // CreditsManager accepts: not refused as unlisted, and sized at that
    // marketplace's own feed (here unreadable, so a 503 with nothing held).
    let (status, v) = call(
        &lane,
        &third,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(json!({ "usdPriceCents": 200, "tradeId": "f1a5" })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["source"], super::feed::SOURCE, "{v}");
    assert_eq!(
        feed.asked().last(),
        Some(&(137, Address::from_str(FIRST_OFFCHAIN).unwrap())),
        "read at the marketplace that settles it"
    );

    db.drop().await;
}

/// The crafted-API suite for the authorize lane (SHOP.md backend 3; the
/// relay's is `economy::tests`, the NAME broker's beside it):
/// a signed credit is never issued against a resale, whoever signed the
/// listing, nor against a LAND token, nor for a batch that hides a resale
/// beside an item order; the line's kind comes from the decoded trade and
/// the mirror, never from the request. Eligible primaries still pledge.
#[tokio::test]
async fn the_authorize_lane_refuses_every_resale_spelling_and_pledges_primaries_only() {
    let Some(db) = OwnDatabase::create("rule").await else {
        return;
    };
    let pool = db.pool.clone();
    let contract = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5".to_string();
    let signer_key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3";
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        // Parsed as Amoy, where the mock card may run; the lane below is then pointed at 137 by hand.
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key.into()),
        credits_manager_contract: Some(contract.clone()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(contract.clone()),
        ..super::usage::Settings::default()
    };
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();
    const MARKETPLACE_V3: &str = "0x540fb08edb56aae562864b390542c97f562825ba";
    const LAND_REGISTRY: &str = "0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d";
    const STRANGER: &str = "0x00000000000000000000000000000000000000d1";
    const MANA_POLYGON: &str = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
    let mana = |amount_wei: &str| json!({ "assetType": 1, "contractAddress": MANA_POLYGON, "amount": amount_wei, "beneficiary": CREATOR });
    let trade = |signer: &str, chain_id: u64, sent: Value, amount_wei: &str| {
        json!({ "id": "x", "signer": signer, "signature": "0x00", "type": if sent["tokenId"].is_string() { "public_nft_order" } else { "public_item_order" }, "network": "MATIC", "chainId": chain_id, "contract": MARKETPLACE_V3,
                "checks": { "uses": 1, "expiration": 4102444800000i64, "effective": 0, "salt": "0x", "contractSignatureIndex": 0, "signerSignatureIndex": 0 },
                "sent": [sent], "received": [mana(amount_wei)] })
    };
    let token = |contract: &str, token_id: &str| json!({ "assetType": 3, "contractAddress": contract, "tokenId": token_id });
    let item =
        |item_id: &str| json!({ "assetType": 4, "contractAddress": COLLECTION, "itemId": item_id });
    let market = FakeMarket::default()
        .with_item(COLLECTION, "4", "4000000000000000000", true)
        .with_item(COLLECTION, "5", "2000000000000000000", true)
        .with_trade(
            "de5a1e",
            trade(
                STRANGER,
                137,
                token(COLLECTION, ITEM_TOKEN_ID),
                "4000000000000000000",
            ),
        )
        .with_trade(
            "c0de-de5a1e",
            trade(
                CREATOR,
                137,
                token(COLLECTION, ITEM_TOKEN_ID),
                "4000000000000000000",
            ),
        )
        .with_trade(
            "1a4d",
            trade(
                STRANGER,
                137,
                token(LAND_REGISTRY, "1"),
                "4000000000000000000",
            ),
        )
        .with_trade(
            "0de4",
            trade(CREATOR, 137, item("4"), "4000000000000000000"),
        )
        .with_trade(
            "0de4-b",
            trade(CREATOR, 137, item("5"), "2000000000000000000"),
        )
        .with_trade(
            "11-0de4",
            trade(CREATOR, 1, item("4"), "4000000000000000000"),
        )
        .with_mana_usd("0.5");
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(())))),
    );
    let lane = app(state);
    let wallet = scratch_wallet();
    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        "/credits/packs/credits_usd_5/mock-purchase",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let single = |body: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize",
                &[],
                Some(body),
            )
            .await
        }
    };
    let batch = |items: Vec<Value>| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize/batch",
                &[],
                Some(json!({ "items": items })),
            )
            .await
        }
    };
    let authorizations = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.authorizations WHERE address = $1",
        )
        .bind(&wallet.address)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let refused = |status: StatusCode, v: &Value, index: i64, what: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {v}");
        assert_eq!(
            (
                v["ok"].as_bool(),
                v["refusal"].as_str(),
                v["index"].as_i64()
            ),
            (Some(false), Some("credits_not_allowed"), Some(index)),
            "{what}: {v}"
        );
        assert!(
            v["error"].as_str().unwrap().contains("MANA only"),
            "{what}: the buyer is told the line is MANA only: {v}"
        );
    };

    let (status, v) = single(json!({ "usdPriceCents": 200, "tradeId": "de5a1e" })).await;
    refused(status, &v, 0, "an ERC-721 resale trade");
    let (status, v) = single(json!({ "usdPriceCents": 200, "tradeId": "c0de-de5a1e" })).await;
    refused(
        status,
        &v,
        0,
        "the creator reselling a token already minted",
    );
    let (status, v) = single(json!({ "usdPriceCents": 200, "tradeId": "1a4d" })).await;
    refused(status, &v, 0, "a LAND token");
    let (status, v) = batch(vec![
        json!({ "usdPriceCents": 200, "tradeId": "0de4" }),
        json!({ "usdPriceCents": 200, "tradeId": "de5a1e" }),
    ])
    .await;
    refused(
        status,
        &v,
        1,
        "a crafted batch: a resale hidden behind an item order",
    );
    assert!(v["error"].as_str().unwrap().starts_with("items[1]:"), "{v}");
    let (status, v) = single(json!({ "usdPriceCents": 200, "tradeId": "11-0de4" })).await;
    assert_eq!(
        (status, v["refusal"].as_str()),
        (StatusCode::BAD_REQUEST, Some("chain")),
        "a trade on another chain never gets a Polygon credit: {v}"
    );
    let (status, v) = single(json!({ "usdPriceCents": 200, "name": "nacho" })).await;
    assert_eq!(
        (status, v["source"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some(super::batch::NAME_EXECUTOR_SOURCE)
        ),
        "a NAME with credits is unavailable, never quietly MANA: {v}"
    );
    assert_eq!(
        authorizations().await,
        0,
        "no refused line reserved anything"
    );
    assert_eq!(
        available(&pool, &wallet.address).await,
        "50",
        "the pack is untouched"
    );

    let (status, v) =
        single(json!({ "usdPriceCents": 200, "contractAddress": COLLECTION, "itemId": "4" })).await;
    assert_eq!(status, StatusCode::OK, "a store mint pledges: {v}");
    assert_eq!(v["usdCents"], 200);
    let (status, v) = batch(vec![
        json!({ "usdPriceCents": 200, "tradeId": "0de4" }),
        json!({ "usdPriceCents": 100, "tradeId": "0de4-b" }),
    ])
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "two creator item orders on one marketplace are one credit: {v}"
    );
    assert_eq!(v["usdCents"], 300, "{v}");
    assert_eq!(authorizations().await, 2);
    let kinds: Vec<(String, String)> = sqlx::query_as("SELECT DISTINCT l.sale_kind, l.asset_kind FROM credits.authorization_lines l JOIN credits.authorizations a ON a.id = l.authorization_id WHERE a.address = $1").bind(&wallet.address).fetch_all(&pool).await.unwrap();
    assert_eq!(
        kinds,
        vec![("primary_mint".to_string(), "wearable".to_string())],
        "every recorded line is the rule's primary derivation"
    );
    db.drop().await;
}

/// Every credits<->cents conversion reads the shop peg: `pricing::CREDIT_USD`
/// is the same string, and the rounding directions (ceil for a charge, floor
/// for a balance) match upstream's `Math.ceil`/`Math.floor(cents / 10)`.
#[test]
fn usd_cents_conversions_follow_the_shop_peg() {
    assert_eq!(UsdCents::CENTS_PER_CREDIT, 10);
    assert_eq!(super::pricing::CREDIT_USD, UsdCents::CREDIT_USD);
    assert_eq!(UsdCents::from_credits(50), Some(UsdCents::new(500)));
    assert_eq!(UsdCents::new(500).credits_floor(), 50);
    assert_eq!(UsdCents::new(501).credits_floor(), 50);
    assert_eq!(UsdCents::new(501).credits_ceil(), 51);
    assert_eq!(UsdCents::new(0).charge_for_quote(), None);
    assert_eq!(
        UsdCents::new(501).charge_for_quote(),
        Some(UsdCents::new(510)),
        "a charge rounds up to the next whole credit"
    );
}

impl<'a> NewAuthorization<'a> {
    fn with_id_and_address(self, _id: String, _addr: &'a str) -> Self {
        // leaked so the borrowed struct outlives the closure; test-only
        let id: &'a str = Box::leak(_id.into_boxed_str());
        NewAuthorization {
            id,
            address: _addr,
            ..self
        }
    }
}

#[tokio::test]
async fn authorize_route_refuses_while_the_flag_is_off_or_unconfigured() {
    let wallet = scratch_wallet();
    let body = json!({ "usdPriceCents": 500, "tradeId": "t1" });
    let off = app(test_state(lazy_pool(), StateCfg::default()));
    let (status, v) = call(
        &off,
        &wallet,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(body.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("CREDITS_ONCHAIN_AUTHORIZE_ENABLED")
    );

    let on = app(test_state(
        lazy_pool(),
        StateCfg {
            onchain_authorize_enabled: true,
            ..StateCfg::default()
        },
    ));
    let (status, v) = call(
        &on,
        &wallet,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert!(v["message"].as_str().unwrap().contains("signer key"));
}

#[tokio::test]
async fn cancel_releases_only_the_signers_authorized_intents() {
    let Some(pool) = pool().await else { return };
    let wallet = scratch_wallet();
    let id = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let state = test_state(pool.clone(), StateCfg::default());
    state
        .credits
        .insert_authorization(&na(&id, &wallet.address, 500, future()))
        .await
        .unwrap();
    let app = app(state.clone());

    let stranger = scratch_wallet();
    let (status, v) = call(
        &app,
        &stranger,
        "post",
        "/credits/credits/authorize/cancel",
        &[],
        Some(json!({ "salts": [id] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        state
            .credits
            .get_authorization(&id)
            .await
            .unwrap()
            .unwrap()
            .status,
        "authorized",
        "another signer cannot release it"
    );

    let (status, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/credits/authorize/cancel",
        &[],
        Some(json!({ "salts": [id] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (v["released"].as_i64(), v["retired"].as_i64()),
        (Some(1), Some(1)),
        "{v}"
    );
    let row = state.credits.get_authorization(&id).await.unwrap().unwrap();
    assert_eq!(
        row.status, "retired",
        "a cancel retires the pledge; the sweep releases it once the chain has been read past its expiry"
    );
    assert_eq!(
        v["spendableAtSeconds"].as_i64(),
        Some(super::history::releases_at_seconds(row.expires_at))
    );
    let (status, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/credits/authorize/cancel",
        &[],
        Some(json!({ "salts": [id] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        v,
        json!({ "released": 0, "retired": 0, "spendableAtSeconds": null }),
        "a second cancel finds nothing authorized"
    );
    let (status, v) = call(&app, &wallet, "post", "/credits/credits/authorize/submitted", &[], Some(json!({ "salts": [id], "txHash": "0xd4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4" }))).await;
    assert_eq!(
        (status, v["recorded"].as_i64()),
        (StatusCode::OK, Some(1)),
        "{v}"
    );
    assert_eq!(
        state
            .credits
            .get_authorization(&id)
            .await
            .unwrap()
            .unwrap()
            .submitted_tx_hash
            .as_deref(),
        Some("0xd4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4")
    );
    let (status, v) = call(&app, &stranger, "post", "/credits/credits/authorize/submitted", &[], Some(json!({ "salts": [id], "txHash": "0xd4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4" }))).await;
    assert_eq!(
        (status, v["recorded"].as_i64()),
        (StatusCode::OK, Some(0)),
        "another signer stamps nothing"
    );
    let (status, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/credits/authorize/submitted",
        &[],
        Some(json!({ "salts": [id], "txHash": "0xdeadbeef" })),
    )
    .await;
    assert_eq!(
        (status, v["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("A \"txHash\" bytes32 hex string is required")
        )
    );

    cleanup(&pool, &wallet.address).await;
}

#[tokio::test]
async fn every_signed_route_answers_the_adr44_envelope_unauthenticated() {
    let app = app(test_state(lazy_pool(), StateCfg::default()));
    for (method, path) in [
        (
            "GET",
            "/credits/users/0x8d6f63e382d73cf53858864f673f39e9ff915a1e/credits",
        ),
        (
            "GET",
            "/credits/users/0x8d6f63e382d73cf53858864f673f39e9ff915a1e/progress",
        ),
        (
            "GET",
            "/credits/wallet/0x8d6f63e382d73cf53858864f673f39e9ff915a1e/balance",
        ),
        ("POST", "/credits/credits/checkout"),
        ("GET", "/credits/credits/orders/ord_x"),
        ("POST", "/credits/credits/authorize"),
        ("POST", "/credits/credits/authorize/cancel"),
        ("GET", "/credits/captcha"),
    ] {
        let (status, _, body) = send(&app, method, path, HeaderMap::new(), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {path}: {body}");
        assert_eq!(body, adr44(), "{method} {path}");
    }
}

#[tokio::test]
async fn signer_mismatch_is_a_403_and_a_signed_wallet_reads_its_credits() {
    let Some(pool) = pool().await else { return };
    let wallet = scratch_wallet();
    let other = "0x0000000000000000000000000000000000000009";
    sqlx::query("INSERT INTO credits.wallets (address, available, earned_available, has_started_program) VALUES ($1, 7.5, 2.5, FALSE)")
        .bind(&wallet.address)
        .execute(&pool)
        .await
        .unwrap();
    let app = app(test_state(pool.clone(), StateCfg::default()));

    let (status, body) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/users/{other}/credits"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["ok"], false);

    let (status, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/users/{}/credits", wallet.address),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v["totalCredits"], 0,
        "no season (MANA) credits: upstream's legacy fields are zero"
    );
    assert_eq!(v["totals"]["nonExpiring"], 0);
    assert_eq!(v["usd"]["credits"], 7);
    assert_eq!(
        v["usd"]["balanceCents"], 75,
        "7.5 credits at ten cents, spendable"
    );
    assert!(v["usd"].get("held").is_none(), "nothing pledged");
    assert!(v["credits"].as_array().unwrap().is_empty());

    // A signature over the route-local path verifies only when the proxy says
    // the client asked for it (a prefix-stripping host).
    let local = format!("/users/{}/progress", wallet.address);
    let route_signed = signed_headers(&wallet, "get", &local).await;
    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/users/{}/progress", wallet.address),
        route_signed.clone(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let mut proxied = route_signed;
    proxied.insert("x-original-path", local.parse().unwrap());
    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/users/{}/progress", wallet.address),
        proxied,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    // Progress reports seasonal MANA; paid USD remains in /users/:address/credits.usd.
    assert_eq!(v["credits"]["available"], 0.0);
    assert!(v["credits"].get("earned").is_none());
    assert!(v["credits"].get("paid").is_none());
    assert_eq!(v["user"]["hasStartedProgram"], false);

    let (status, _) = call(&app, &wallet, "post", "/credits/users", &[], None).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "enrollment requires a confirmed notification email"
    );
    sqlx::query("INSERT INTO social.subscriptions(address,email) VALUES($1,'test@example.org') ON CONFLICT(address) DO UPDATE SET email=excluded.email").bind(&wallet.address).execute(&pool).await.unwrap();
    let (status, v) = call(&app, &wallet, "post", "/credits/users", &[], None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (_, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/users/{}/progress", wallet.address),
        &[],
        None,
    )
    .await;
    assert_eq!(v["user"]["hasStartedProgram"], true);

    let (status, v) = call(
        &app,
        &wallet,
        "get",
        &format!(
            "/credits/wallet/{}/balance",
            wallet.address.to_uppercase().replace("0X", "0x")
        ),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v, json!({ "address": wallet.address, "available": "7.5" }));

    cleanup(&pool, &wallet.address).await;
}

#[tokio::test]
async fn pack_listings_serve_the_seeded_tiers_in_both_shapes() {
    let Some(pool) = pool().await else { return };
    let app = app(test_state(pool.clone(), StateCfg::default()));
    let (status, _, v) = send(
        &app,
        "GET",
        "/credits/credits/packs",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let packs = v["packs"].as_array().expect("packs array");
    assert!(packs.len() >= 4, "the four seeded tiers: {v}");
    for p in packs {
        for key in ["id", "usd", "credits", "recommended", "order"] {
            assert!(p.get(key).is_some(), "pack missing {key}: {p}");
        }
    }
    assert!(
        packs
            .iter()
            .any(|p| p["id"] == "credits_usd_5" && p["usd"] == 5.0 && p["credits"] == 50)
    );
    let (status, _, v) = send(&app, "GET", "/credits/packs", HeaderMap::new(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        v.as_array()
            .unwrap()
            .iter()
            .any(|p| p["sku"] == "credits_usd_50"
                && p["priceCents"] == 5000
                && p["credits"] == "500")
    );
    let (status, _, v) = send(&app, "GET", "/credits/seasons", HeaderMap::new(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(v.get("currentSeason").is_some() && v.get("lastSeason").is_some());
}

#[tokio::test]
async fn mock_topup_is_gated_validated_capped_and_idempotent() {
    let wallet = scratch_wallet();
    let off = app(test_state(lazy_pool(), StateCfg::default()));
    let (status, _) = call(
        &off,
        &wallet,
        "post",
        "/credits/topup/mock-card",
        &[],
        Some(json!({ "credits": "5" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_IMPLEMENTED,
        "mock_card off must refuse"
    );

    let Some(pool) = pool().await else { return };
    let on = app(test_state(
        pool.clone(),
        StateCfg {
            mock_card: true,
            ..StateCfg::default()
        },
    ));
    for bad in ["abc", "", "  ", "0", "0.000", "-5", "1e3", "1.2.3"] {
        let (status, v) = call(
            &on,
            &wallet,
            "post",
            "/credits/topup/mock-card",
            &[],
            Some(json!({ "credits": bad })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}: {v}");
    }
    for over in ["10000.01", "10001", "999999"] {
        let (status, v) = call(
            &on,
            &wallet,
            "post",
            "/credits/topup/mock-card",
            &[],
            Some(json!({ "credits": over })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{over:?}: {v}");
        assert!(v["message"].as_str().unwrap().contains("capped at 10000"));
    }

    let headers = signed_headers(&wallet, "post", "/credits/topup/mock-card").await;
    let (status, _, v) = send(
        &on,
        "POST",
        "/credits/topup/mock-card",
        headers.clone(),
        Some(json!({ "credits": "10000" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "creditsGranted": "10000", "available": "10000", "mock": true })
    );
    let (status, _, rv) = send(
        &on,
        "POST",
        "/credits/topup/mock-card",
        headers,
        Some(json!({ "credits": "10000" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rv}");
    assert_eq!(rv["creditsGranted"], "10000");
    assert_eq!(
        available(&pool, &wallet.address).await,
        "10000",
        "the same signed timestamp replays, never grants twice"
    );
    let purchases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.ledger WHERE address = $1 AND kind = 'purchase'",
    )
    .bind(&wallet.address)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(purchases, 1);

    let (status, v) = call(
        &on,
        &wallet,
        "post",
        "/credits/packs/credits_usd_5/mock-purchase",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "creditsGranted": "50", "available": "10050", "mock": true })
    );

    cleanup(&pool, &wallet.address).await;
}

pub(super) const WEBHOOK_SECRET: &str = "whsec_query_counts";

fn stripe_headers(body: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        "stripe-signature",
        super::stripe::sign_for_tests(
            WEBHOOK_SECRET,
            chrono::Utc::now().timestamp(),
            body.as_bytes(),
        )
        .parse()
        .unwrap(),
    );
    headers
}

pub(super) async fn deliver(app: &Router, body: &str) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method("POST")
        .uri("/credits/stripe/webhook");
    for (k, v) in stripe_headers(body).iter() {
        req = req.header(k, v);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 1 << 16).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// `dapps-shop-credits-card` (`market::features::CREDITS_CARD`) gates the three routes that start or reopen a card
/// payment, at both mounts, right after the signature: off, they answer the coded 403 before the provider or the
/// order is read (this state has neither, so a route the switch lets through answers 501, 503 or 404). It is on or off
/// for everyone: a variant naming one wallet changes nothing. The webhook is never gated, and the credits read tells
/// the pages which it is.
#[tokio::test]
async fn the_card_switch_gates_starting_and_reopening_a_card_payment_and_nothing_else() {
    use crate::market::features::{CREDITS_CARD, CardAccess, DappsFlags};
    let Some(pool) = pool().await else { return };
    let mut state = test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            ..StateCfg::default()
        },
    );
    let flags = DappsFlags::for_tests(&[]);
    Arc::get_mut(&mut state).unwrap().dapps_flags = Some(flags.clone());
    let api = app(state.clone()).nest("/shop-api", super::shop_router(state.clone()));
    let (wallet, other) = (scratch_wallet(), scratch_wallet());
    let routes = [
        (
            "/credits/packs/credits_usd_5/intent",
            None,
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            "/shop-api/v1/packs/credits_usd_5/payment-intents",
            None,
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            "/credits/credits/checkout",
            Some(json!({"packId":"credits_usd_5"})),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (
            "/shop-api/v1/pack-orders",
            Some(json!({"packId":"credits_usd_5"})),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
    ];
    let expect = async |w: &Wallet, open: bool, case: &str| {
        for (path, body, past) in &routes {
            let (status, out) = call(&api, w, "post", path, &[], body.clone()).await;
            if open {
                assert_eq!(status, *past, "{case} {path}: {out}");
            } else {
                assert_eq!(status, StatusCode::FORBIDDEN, "{case} {path}: {out}");
                assert_eq!(out["code"], "CARD_PURCHASES_PAUSED", "{case} {path}");
            }
        }
        // Resuming is gated only where it would hand back a payable session
        // (`a_paused_switch_refuses_reopening_…`): an unknown order is not found either way.
        for path in [
            "/credits/credits/orders/ord_none/resume",
            "/shop-api/v1/pack-orders/ord_none/resume",
        ] {
            let (status, out) = call(&api, w, "post", path, &[], None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{case} {path}: {out}");
        }
        let read = format!("/credits/users/{}/credits", w.address);
        let (status, out) = call(&api, w, "get", &read, &[], None).await;
        assert_eq!(status, StatusCode::OK, "{case}: {out}");
        assert_eq!(
            out["cardPurchases"],
            if open { "open" } else { "paused" },
            "{case}"
        );
    };

    // Off: the flag unset, then anything but `true`.
    expect(&wallet, false, "unset").await;
    flags.set_for_tests(CREDITS_CARD, false);
    expect(&wallet, false, "false").await;

    // On for every wallet.
    flags.set_for_tests(CREDITS_CARD, true);
    expect(&wallet, true, "on").await;
    expect(&other, true, "on").await;

    // A variant that names one wallet changes nothing: the other still gets in.
    flags.set_variant_object_for_tests(
        CREDITS_CARD,
        true,
        json!({ "enabled": true, "payload": { "type": "string", "value": wallet.address.clone() } }),
    );
    expect(&wallet, true, "variant").await;
    expect(&other, true, "variant, the wallet it does not name").await;

    // Off again with a payment under way: the webhook still credits it.
    flags.set_for_tests(CREDITS_CARD, false);
    expect(&wallet, false, "off again").await;
    expect(&other, false, "off again").await;
    let pack = PackRow {
        sku: "card-switch".into(),
        title: "Card switch".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_card_switch");
    state
        .credits
        .insert_pending_purchase(&wallet.address, &pack, &pi)
        .await
        .unwrap();
    let paid = json!({ "id": unique("evt_card_switch"), "type": "payment_intent.succeeded", "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string();
    let (status, out) = deliver(&api, &paid).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &wallet.address).await, "50");

    // A node without the market's flags holds none: paused.
    let mut bare = test_state(pool.clone(), StateCfg::default());
    Arc::get_mut(&mut bare).unwrap().dapps_flags = None;
    assert_eq!(bare.card_purchases(), CardAccess::Paused);
}

#[tokio::test]
async fn webhook_purchase_and_refund_each_run_in_one_transaction() {
    let Some(pool) = pool().await else { return };
    let state = test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            ..StateCfg::default()
        },
    );
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "qc-pack".into(),
        title: "QC".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_qc");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let app = app(state.clone());

    // An unsigned or badly signed delivery touches no row.
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/stripe/webhook",
        HeaderMap::new(),
        Some(json!({ "id": "evt_x", "type": "payment_intent.succeeded" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let mut forged = HeaderMap::new();
    forged.insert("stripe-signature", "t=1,v1=00".parse().unwrap());
    let (status, _, _) = send(
        &app,
        "POST",
        "/credits/stripe/webhook",
        forged,
        Some(json!({ "id": "evt_x", "type": "payment_intent.succeeded" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let evt = unique("evt_qc_paid");
    let paid = json!({ "id": evt, "type": "payment_intent.succeeded", "data": { "object": { "id": pi, "amount": 500, "currency": "usd", "metadata": { "sku": "qc-pack", "credits": "999999" } } } }).to_string();
    let (status, out) = deliver(&app, &paid).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["detail"], "processed");
    assert_eq!(
        available(&pool, &addr).await,
        "50",
        "granted from the purchase row, never the metadata"
    );
    let (status, event_id): (String, Option<String>) = sqlx::query_as(
        "SELECT status, stripe_event_id FROM credits.purchases WHERE stripe_payment_intent = $1",
    )
    .bind(&pi)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(status, "paid");
    assert_eq!(event_id.as_deref(), Some(evt.as_str()));
    let processed: bool = sqlx::query_scalar(
        "SELECT processed_at IS NOT NULL FROM credits.stripe_events WHERE event_id = $1",
    )
    .bind(&evt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(processed);
    let (ledger, audit): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM credits.ledger WHERE address = $1 AND kind = 'purchase'), \
                (SELECT count(*) FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 AND action = 'grant' AND actor = 'stripe')",
    )
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((ledger, audit), (1, 1));

    let (_, out) = deliver(&app, &paid).await;
    assert_eq!(out["detail"], "already processed");
    assert_eq!(available(&pool, &addr).await, "50", "no double grant");

    let refund = |evt: &str, cents: i64| {
        json!({ "id": evt, "type": "charge.refunded", "data": { "object": { "payment_intent": pi, "amount_refunded": cents } } }).to_string()
    };
    let (_, out) = deliver(&app, &refund(&unique("evt_qc_ref1"), 250)).await;
    assert_eq!(out["detail"], "processed");
    let is_25: bool = sqlx::query_scalar(
        "SELECT available = 25::numeric FROM credits.wallets WHERE address = $1",
    )
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(is_25);
    let (refunded, revoked): (i64, bool) = sqlx::query_as("SELECT refunded_cents, revoked_credits = 25 FROM credits.purchases WHERE stripe_payment_intent = $1").bind(&pi).fetch_one(&pool).await.unwrap();
    assert_eq!(refunded, 250);
    assert!(revoked);

    let (_, out) = deliver(&app, &refund(&unique("evt_qc_ref2"), 250)).await;
    assert_eq!(out["detail"], "processed");
    let still_25: bool = sqlx::query_scalar(
        "SELECT available = 25::numeric FROM credits.wallets WHERE address = $1",
    )
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(still_25, "a repeated cumulative total reverses nothing");

    let dispute = json!({ "id": unique("evt_qc_disp"), "type": "charge.dispute.created", "data": { "object": { "payment_intent": pi } } }).to_string();
    let (_, out) = deliver(&app, &dispute).await;
    assert_eq!(out["detail"], "processed");
    let zero: bool =
        sqlx::query_scalar("SELECT available = 0::numeric FROM credits.wallets WHERE address = $1")
            .bind(&addr)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(zero);
    let status: String =
        sqlx::query_scalar("SELECT status FROM credits.purchases WHERE stripe_payment_intent = $1")
            .bind(&pi)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "disputed");
    assert_reconciles(&pool, &addr, "after the webhook sequence").await;

    // The order flow: a checkout session completes.
    let order_wallet = scratch_wallet();
    let order_id = unique("ord");
    let session = unique("cs");
    state
        .credits
        .insert_pending_order(
            &order_id,
            &order_wallet.address,
            &pack.order(1).unwrap(),
            &session,
        )
        .await
        .unwrap();
    let (status, v) = call(
        &app,
        &order_wallet,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "status": "processing", "creditsGranted": 0, "newBalance": 0, "error": "" })
    );
    let completed = json!({ "id": unique("evt_qc_sess"), "type": "checkout.session.completed", "data": { "object": { "id": session, "payment_status": "paid", "amount_total": 500, "currency": "usd", "metadata": { "orderId": order_id } } } }).to_string();
    let (_, out) = deliver(&app, &completed).await;
    assert_eq!(out["detail"], "processed");
    let (status, v) = call(
        &app,
        &order_wallet,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "status": "credited", "creditsGranted": 50, "newBalance": 50, "error": "" })
    );
    let stranger = scratch_wallet();
    let (status, _) = call(
        &app,
        &stranger,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an order is only visible to its own signer"
    );

    // Three of the pack in one checkout: the row holds the totals, so the
    // webhook checks 3 x 500 cents and grants 3 x 50 credits; a charge of one
    // pack's price is a mismatch that grants nothing.
    let multi_wallet = scratch_wallet();
    let multi_order = unique("ord");
    let multi_session = unique("cs");
    state
        .credits
        .insert_pending_order(
            &multi_order,
            &multi_wallet.address,
            &pack.order(3).unwrap().from_source(Some("builder")),
            &multi_session,
        )
        .await
        .unwrap();
    let (quantity, source): (i32, Option<String>) =
        sqlx::query_as("SELECT quantity, source FROM credits.purchases WHERE order_id = $1")
            .bind(&multi_order)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (quantity, source.as_deref()),
        (3, Some("builder")),
        "the order keeps the surface that opened it"
    );
    let underpaid = json!({ "id": unique("evt_qc_multi_under"), "type": "checkout.session.completed", "data": { "object": { "id": multi_session, "payment_status": "paid", "amount_total": 500, "currency": "usd", "metadata": { "orderId": multi_order } } } }).to_string();
    deliver(&app, &underpaid).await;
    let (_, v) = call(
        &app,
        &multi_wallet,
        "get",
        &format!("/credits/credits/orders/{multi_order}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        v["status"], "processing",
        "one pack's price does not pay for three: {v}"
    );
    let paid = json!({ "id": unique("evt_qc_multi"), "type": "checkout.session.completed", "data": { "object": { "id": multi_session, "payment_status": "paid", "amount_total": 1500, "currency": "usd", "metadata": { "orderId": multi_order } } } }).to_string();
    let (_, out) = deliver(&app, &paid).await;
    assert_eq!(out["detail"], "processed");
    let (_, v) = call(
        &app,
        &multi_wallet,
        "get",
        &format!("/credits/credits/orders/{multi_order}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        v,
        json!({ "status": "credited", "creditsGranted": 150, "newBalance": 150, "error": "" })
    );

    cleanup(&pool, &addr).await;
    cleanup(&pool, &order_wallet.address).await;
    cleanup(&pool, &multi_wallet.address).await;
    sqlx::query("DELETE FROM credits.stripe_events WHERE event_id LIKE 'evt_qc_%'")
        .execute(&pool)
        .await
        .unwrap();
}

/// A Checkout Session event as Stripe signs it; `payment_status: None`
/// leaves the field out.
fn session_event(
    event_id: &str,
    kind: &str,
    session: &str,
    payment_status: Option<&str>,
    amount_total: i64,
    currency: &str,
) -> String {
    let mut object = json!({
        "id": session,
        "amount_total": amount_total,
        "currency": currency,
        "payment_intent": format!("pi_{session}"),
    });
    if let Some(payment_status) = payment_status {
        object["payment_status"] = json!(payment_status);
    }
    json!({ "id": event_id, "type": kind, "data": { "object": object } }).to_string()
}

/// One pack order of 50 credits for 500 USD cents, opened as a Checkout Session.
pub(super) async fn session_order_fixture(state: &SharedState, address: &str) -> (String, String) {
    let pack = PackRow {
        sku: "settle-pack".into(),
        title: "Settle".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let order_id = unique("ord");
    let session = unique("cs");
    state
        .credits
        .insert_pending_order(&order_id, address, &pack.order(1).unwrap(), &session)
        .await
        .unwrap();
    (order_id, session)
}

async fn session_order_row(
    pool: &PgPool,
    session: &str,
) -> (String, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT status, failure_reason, stripe_payment_intent FROM credits.purchases WHERE stripe_checkout_session = $1",
    )
    .bind(session)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn purchase_grants(pool: &PgPool, addr: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM credits.ledger WHERE address = $1 AND kind = 'purchase'",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn delete_events(pool: &PgPool, prefix: &str) {
    sqlx::query("DELETE FROM credits.stripe_events WHERE event_id LIKE $1")
        .bind(format!("{prefix}-%"))
        .execute(pool)
        .await
        .unwrap();
}

/// The Stripe webhook queues the purchase feed in its transaction: a pack
/// credited once (a redelivery adds nothing), a refund clawing part of it
/// back, and a chargeback that matches no paid purchase.
#[tokio::test]
async fn the_webhook_queues_the_purchase_feed_in_its_transaction() {
    use super::alerts;
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "feed-pack".into(),
        title: "Feed".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_feed");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let app = app(state.clone());
    let feed = async |kind: &str, key: &str| -> Vec<Value> {
        sqlx::query_scalar::<_, sqlx::types::Json<Value>>(
            "SELECT payload FROM credits.alerts WHERE kind = $1 AND dedupe_key = $2",
        )
        .bind(kind)
        .bind(key)
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|payload| payload.0)
        .collect()
    };

    let paid = json!({ "id": unique("evt_feed_paid"), "type": "payment_intent.succeeded", "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string();
    for _ in 0..2 {
        let (status, out) = deliver(&app, &paid).await;
        assert_eq!(status, StatusCode::OK, "{out}");
    }
    let credited = feed(alerts::PACK_CREDITED, &format!("pack:{pi}")).await;
    assert_eq!(credited.len(), 1, "{credited:?}");
    assert_eq!(credited[0]["address"], addr.as_str());
    assert_eq!(credited[0]["packId"], "feed-pack");
    assert_eq!(credited[0]["chargedCents"], 500);
    assert_eq!(credited[0]["quantity"], 1);

    let refund_evt = unique("evt_feed_refund");
    let refund = json!({ "id": refund_evt, "type": "charge.refunded", "data": { "object": { "payment_intent": pi, "amount_refunded": 250 } } }).to_string();
    assert_eq!(deliver(&app, &refund).await.0, StatusCode::OK);
    let reversed = feed(alerts::PACK_REVERSED, &format!("stripe:{refund_evt}:{pi}")).await;
    assert_eq!(reversed.len(), 1, "{reversed:?}");
    assert!(
        reversed[0]["chargedBack"]
            .as_str()
            .unwrap()
            .starts_with("25"),
        "{reversed:?}"
    );
    assert_eq!(reversed[0]["packId"], "feed-pack");
    assert_eq!(reversed[0]["reason"], "refund");
    assert_eq!(reversed[0]["hasShortfall"], false);

    let (ghost, dispute_evt) = (unique("pi_ghost"), unique("evt_feed_dispute"));
    let dispute = json!({ "id": dispute_evt, "type": "charge.dispute.created", "data": { "object": { "payment_intent": ghost, "status": "needs_response" } } }).to_string();
    assert_eq!(deliver(&app, &dispute).await.0, StatusCode::OK);
    let unmatched = feed(
        alerts::REVERSAL_UNMATCHED,
        &format!("stripe:{dispute_evt}:{ghost}"),
    )
    .await;
    assert_eq!(unmatched.len(), 1, "{unmatched:?}");
    assert_eq!(unmatched[0]["reason"], "chargeback");

    for key in [
        format!("pack:{pi}"),
        format!("stripe:{refund_evt}:{pi}"),
        format!("stripe:{dispute_evt}:{ghost}"),
    ] {
        sqlx::query("DELETE FROM credits.alerts WHERE dedupe_key = $1")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
    sqlx::query("DELETE FROM credits.purchases WHERE stripe_payment_intent = $1")
        .bind(&pi)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &addr).await;
}

pub(super) fn webhook_state(pool: &PgPool) -> SharedState {
    test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            ..StateCfg::default()
        },
    )
}

#[test]
fn only_a_paid_session_is_settled() {
    use super::handlers::stripe::session_payment_settled;
    assert!(session_payment_settled(
        &json!({ "payment_status": "paid" })
    ));
    for unsettled in [
        json!({ "payment_status": "unpaid" }),
        json!({ "payment_status": "no_payment_required" }),
        json!({ "payment_status": "PAID" }),
        json!({ "payment_status": null }),
        json!({ "payment_status": true }),
        json!({}),
    ] {
        assert!(!session_payment_settled(&unsettled), "{unsettled}");
    }
}

#[tokio::test]
async fn an_unpaid_checkout_completion_grants_nothing_until_the_payment_settles() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    let (order_id, session) = session_order_fixture(&state, &addr).await;
    let completed = "checkout.session.completed";
    let succeeded = "checkout.session.async_payment_succeeded";

    // A delayed method completes the session before any money arrives;
    // a missing status or one that needs no payment is no payment either.
    for (payment_status, amount_total) in [
        (Some("unpaid"), 500),
        (None, 500),
        (Some("no_payment_required"), 0),
        (Some("no_payment_required"), 500),
    ] {
        let event = session_event(
            &unique("evt_unpaid"),
            completed,
            &session,
            payment_status,
            amount_total,
            "usd",
        );
        let (status, out) = deliver(&app, &event).await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["detail"], "processed");
        assert_eq!(
            available(&pool, &addr).await,
            "0",
            "payment_status {payment_status:?} grants nothing"
        );
    }
    assert_eq!(purchase_grants(&pool, &addr).await, 0);
    let expected_payment_intent = format!("pi_{session}");
    assert_eq!(
        session_order_row(&pool, &session).await,
        (
            "pending".to_string(),
            None,
            Some(expected_payment_intent.clone())
        ),
        "the unpaid completion marks the order processing"
    );
    let (_, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        v,
        json!({ "status": "processing", "creditsGranted": 0, "newBalance": 0, "error": "" })
    );

    // A forged settlement is refused before any row moves.
    let forged_body = session_event(
        &unique("evt_unpaid"),
        succeeded,
        &session,
        Some("paid"),
        500,
        "usd",
    );
    let mut forged = HeaderMap::new();
    forged.insert(
        "stripe-signature",
        super::stripe::sign_for_tests(
            "whsec_not_ours",
            chrono::Utc::now().timestamp(),
            forged_body.as_bytes(),
        )
        .parse()
        .unwrap(),
    );
    let (status, _, _) = send(
        &app,
        "POST",
        "/credits/stripe/webhook",
        forged,
        Some(serde_json::from_str(&forged_body).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(available(&pool, &addr).await, "0");

    // Settled in another currency: 500 minor units of it are not $5.00.
    let (_, out) = deliver(
        &app,
        &session_event(
            &unique("evt_unpaid"),
            succeeded,
            &session,
            Some("paid"),
            500,
            "eur",
        ),
    )
    .await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "0");
    assert_eq!(session_order_row(&pool, &session).await.0, "pending");

    // The delayed payment settles: credited once, from the order row.
    let settled_id = unique("evt_unpaid");
    let settled = session_event(&settled_id, succeeded, &session, Some("paid"), 500, "usd");
    let (status, out) = deliver(&app, &settled).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "50");
    assert_eq!(purchase_grants(&pool, &addr).await, 1);
    let (status, _, payment_intent) = session_order_row(&pool, &session).await;
    assert_eq!(status, "paid");
    assert_eq!(
        payment_intent.as_deref(),
        Some(expected_payment_intent.as_str()),
        "a later refund or dispute finds the purchase by its payment intent"
    );
    let paid_by: Option<String> = sqlx::query_scalar(
        "SELECT stripe_event_id FROM credits.purchases WHERE stripe_checkout_session = $1",
    )
    .bind(&session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(paid_by.as_deref(), Some(settled_id.as_str()));

    // Replays and a second settled event for the same session add nothing.
    let (_, out) = deliver(&app, &settled).await;
    assert_eq!(out["detail"], "already processed");
    let (_, out) = deliver(
        &app,
        &session_event(
            &unique("evt_unpaid"),
            completed,
            &session,
            Some("paid"),
            500,
            "usd",
        ),
    )
    .await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "50");
    assert_eq!(purchase_grants(&pool, &addr).await, 1);
    let (_, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        v,
        json!({ "status": "credited", "creditsGranted": 50, "newBalance": 50, "error": "" })
    );
    assert_reconciles(&pool, &addr, "after a delayed payment settled").await;
    assert_purchases_match_grants(&pool, &addr).await;

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_unpaid").await;
}

#[tokio::test]
async fn a_failed_delayed_payment_leaves_no_credits() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    let (order_id, session) = session_order_fixture(&state, &addr).await;

    let completed = session_event(
        &unique("evt_asyncfail"),
        "checkout.session.completed",
        &session,
        Some("unpaid"),
        500,
        "usd",
    );
    deliver(&app, &completed).await;
    let failed = json!({
        "id": unique("evt_asyncfail"),
        "type": "checkout.session.async_payment_failed",
        "data": { "object": {
            "id": session,
            "payment_status": "unpaid",
            "amount_total": 500,
            "currency": "usd",
            "last_payment_error": { "message": "insufficient funds" },
        } },
    })
    .to_string();
    let (status, out) = deliver(&app, &failed).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["detail"], "processed");

    let (status, failure_reason, _) = session_order_row(&pool, &session).await;
    assert_eq!(status, "failed");
    assert_eq!(failure_reason.as_deref(), Some("insufficient funds"));
    assert_eq!(available(&pool, &addr).await, "0");
    assert_eq!(purchase_grants(&pool, &addr).await, 0);

    // A completion delivered late, or a contradicting settlement, cannot
    // resurrect a failed order.
    for (kind, payment_status) in [
        ("checkout.session.completed", "unpaid"),
        ("checkout.session.async_payment_succeeded", "paid"),
    ] {
        let event = session_event(
            &unique("evt_asyncfail"),
            kind,
            &session,
            Some(payment_status),
            500,
            "usd",
        );
        let (_, out) = deliver(&app, &event).await;
        assert_eq!(out["detail"], "processed");
    }
    assert_eq!(session_order_row(&pool, &session).await.0, "failed");
    assert_eq!(available(&pool, &addr).await, "0");
    assert_eq!(purchase_grants(&pool, &addr).await, 0);
    let (_, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/credits/orders/{order_id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(v["status"], "failed", "{v}");
    assert_eq!(v["creditsGranted"], 0, "{v}");
    assert_reconciles(&pool, &addr, "after a delayed payment failed").await;
    assert_purchases_match_grants(&pool, &addr).await;

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_asyncfail").await;
}

#[tokio::test]
async fn a_settlement_delivered_before_the_completion_credits_once() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let (_, session) = session_order_fixture(&state, &addr).await;

    // Stripe does not order deliveries: the settlement can land first.
    let succeeded = session_event(
        &unique("evt_order"),
        "checkout.session.async_payment_succeeded",
        &session,
        Some("paid"),
        500,
        "usd",
    );
    let (_, out) = deliver(&app, &succeeded).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "50");

    let completed = session_event(
        &unique("evt_order"),
        "checkout.session.completed",
        &session,
        Some("unpaid"),
        500,
        "usd",
    );
    let (_, out) = deliver(&app, &completed).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(session_order_row(&pool, &session).await.0, "paid");
    assert_eq!(available(&pool, &addr).await, "50");

    // A failure delivered late conflicts with the settled payment: it is
    // logged for verification, never acted on by revoking the credits.
    let (_, out) = deliver(&app, &async_payment_failed(&unique("evt_order"), &session)).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(session_order_row(&pool, &session).await.0, "paid");
    assert_eq!(available(&pool, &addr).await, "50");
    assert_eq!(purchase_grants(&pool, &addr).await, 1);
    assert_reconciles(&pool, &addr, "after an out-of-order settlement").await;
    assert_purchases_match_grants(&pool, &addr).await;

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_order").await;
}

fn async_payment_failed(event_id: &str, session: &str) -> String {
    json!({
        "id": event_id,
        "type": "checkout.session.async_payment_failed",
        "data": { "object": { "id": session, "payment_status": "unpaid" } },
    })
    .to_string()
}

#[tokio::test]
async fn an_old_checkout_stays_pending_and_a_late_settlement_still_credits() {
    // Settlement reads every order, so this runs on a database of its own.
    let Some(own) = OwnDatabase::create("processing").await else {
        return;
    };
    let pool = own.pool.clone();
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    // Its bank debit is in flight when settlement runs.
    let (processing_order, processing) = session_order_fixture(&state, &addr).await;
    // Nothing heard from Stripe before settlement; then its payment settles.
    let (_, unseen) = session_order_fixture(&state, &addr).await;
    // Its completion arrives after settlement; then its debit fails.
    let (_, late) = session_order_fixture(&state, &addr).await;
    let event = |kind: &str, session: &str, payment_status: &str| {
        session_event(
            &unique("evt_proc"),
            kind,
            session,
            Some(payment_status),
            500,
            "usd",
        )
    };

    deliver(
        &app,
        &event("checkout.session.completed", &processing, "unpaid"),
    )
    .await;
    sqlx::query(
        "UPDATE credits.purchases SET created_at = created_at - interval '27 hours' WHERE address = $1",
    )
    .bind(&addr)
    .execute(&pool)
    .await
    .unwrap();
    let gate = crate::shared::writes::PassGate::new("credits-settlement");
    super::settlement::settlement_pass(&state.credits, None, &gate, true, None)
        .await
        .unwrap();
    for session in [&processing, &unseen, &late] {
        assert_eq!(session_order_row(&pool, session).await.0, "pending");
    }

    // The buyer's cancel cannot retire it either: the money is on its way.
    let (status, v) = call(
        &app,
        &wallet,
        "post",
        &format!("/credits/credits/orders/{processing_order}/cancel"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "processing", "{v}");

    deliver(
        &app,
        &event(
            "checkout.session.async_payment_succeeded",
            &processing,
            "paid",
        ),
    )
    .await;
    assert_eq!(session_order_row(&pool, &processing).await.0, "paid");
    assert_eq!(available(&pool, &addr).await, "50");

    // A verified settlement (signed, paid, the order's currency and
    // amount) recovers an order whose completion had not arrived.
    deliver(&app, &event("checkout.session.completed", &unseen, "paid")).await;
    let (status, failure_reason, _) = session_order_row(&pool, &unseen).await;
    assert_eq!(
        (status.as_str(), failure_reason),
        ("paid", None),
        "the money arrived, so the pending order is credited"
    );
    assert_eq!(available(&pool, &addr).await, "100");

    // A completion after settlement shows the payment is in flight after
    // all; when it fails, the order fails and grants nothing.
    deliver(&app, &event("checkout.session.completed", &late, "unpaid")).await;
    assert_eq!(
        session_order_row(&pool, &late).await,
        ("pending".to_string(), None, Some(format!("pi_{late}")))
    );
    deliver(&app, &async_payment_failed(&unique("evt_proc"), &late)).await;
    assert_eq!(session_order_row(&pool, &late).await.0, "failed");
    assert_eq!(available(&pool, &addr).await, "100");
    assert_eq!(purchase_grants(&pool, &addr).await, 2);
    assert_reconciles(&pool, &addr, "after settlement and late settlements").await;
    assert_purchases_match_grants(&pool, &addr).await;

    own.drop().await;
}

#[tokio::test]
async fn a_payment_intent_in_another_currency_grants_nothing() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "settle-pack".into(),
        title: "Settle".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_ccy");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let succeeded = |currency: &str| {
        json!({
            "id": unique("evt_pi_ccy"),
            "type": "payment_intent.succeeded",
            "data": { "object": { "id": pi, "amount": 500, "currency": currency } },
        })
        .to_string()
    };

    let (_, out) = deliver(&app, &succeeded("jpy")).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "0");
    let status: String =
        sqlx::query_scalar("SELECT status FROM credits.purchases WHERE stripe_payment_intent = $1")
            .bind(&pi)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status, "pending");

    let (_, out) = deliver(&app, &succeeded("USD")).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(available(&pool, &addr).await, "50");
    assert_eq!(purchase_grants(&pool, &addr).await, 1);

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_pi_ccy").await;
}

fn refund_event(event_id: &str, payment_intent: &str, cumulative_cents: i64) -> String {
    json!({
        "id": event_id,
        "type": "charge.refunded",
        "data": { "object": { "payment_intent": payment_intent, "amount_refunded": cumulative_cents } },
    })
    .to_string()
}

fn dispute_event(event_id: &str, payment_intent: &str) -> String {
    json!({
        "id": event_id,
        "type": "charge.dispute.created",
        "data": { "object": { "payment_intent": payment_intent } },
    })
    .to_string()
}

async fn delete_reversals(pool: &PgPool, payment_intents: &[String]) {
    sqlx::query("DELETE FROM credits.payment_reversals WHERE payment_intent = ANY($1)")
        .bind(payment_intents)
        .execute(pool)
        .await
        .unwrap();
}

/// The wallet's balance equals `credits`, compared in NUMERIC (a partial
/// reversal leaves a fraction's trailing zeros in the text form).
async fn balance_is(pool: &PgPool, addr: &str, credits: &str) -> bool {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT available FROM credits.wallets WHERE address = $1), 0) = $2::numeric",
    )
    .bind(addr)
    .bind(credits)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// One delayed-payment order whose session already completed unpaid; its
/// PaymentIntent is `pi_<session>`.
async fn processing_order(app: &Router, state: &SharedState, addr: &str, tag: &str) -> String {
    let (_, session) = session_order_fixture(state, addr).await;
    let (_, out) = deliver(
        app,
        &session_event(
            &unique(tag),
            "checkout.session.completed",
            &session,
            Some("unpaid"),
            500,
            "usd",
        ),
    )
    .await;
    assert_eq!(out["detail"], "processed");
    session
}

#[tokio::test]
async fn a_reversal_delivered_before_the_settlement_is_applied_with_the_grant() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let succeeded = |session: &str| {
        session_event(
            &unique("evt_early"),
            "checkout.session.async_payment_succeeded",
            session,
            Some("paid"),
            500,
            "usd",
        )
    };

    let mut reversed = Vec::new();

    // Full refund, then the delayed settlement: the grant and the refund land
    // in one transaction, so nothing is ever spendable.
    let full = scratch_wallet().address;
    let session = processing_order(&app, &state, &full, "evt_early").await;
    let pi = format!("pi_{session}");
    reversed.push(pi.clone());
    let (_, out) = deliver(&app, &refund_event(&unique("evt_early"), &pi, 500)).await;
    assert_eq!(out["detail"], "processed");
    assert!(balance_is(&pool, &full, "0").await);
    let settled = succeeded(&session);
    let (status, out) = deliver(&app, &settled).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(
        balance_is(&pool, &full, "0").await,
        "a refunded payment grants nothing spendable"
    );
    let (status, refunded, revoked_all): (String, i64, bool) = sqlx::query_as(
        "SELECT status, refunded_cents, revoked_credits = credits FROM credits.purchases WHERE stripe_checkout_session = $1",
    )
    .bind(&session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (status.as_str(), refunded, revoked_all),
        ("refunded", 500, true)
    );
    // Replays, in any order, change nothing.
    let (_, out) = deliver(&app, &settled).await;
    assert_eq!(out["detail"], "already processed");
    deliver(&app, &refund_event(&unique("evt_early"), &pi, 500)).await;
    deliver(&app, &succeeded(&session)).await;
    assert!(balance_is(&pool, &full, "0").await);
    assert_eq!(purchase_grants(&pool, &full).await, 1);

    // Partial refund first: only the net is credited, and a later refund
    // takes only the increment.
    let partial = scratch_wallet().address;
    let session = processing_order(&app, &state, &partial, "evt_early").await;
    let pi = format!("pi_{session}");
    reversed.push(pi.clone());
    let first_refund = refund_event(&unique("evt_early"), &pi, 250);
    deliver(&app, &first_refund).await;
    deliver(&app, &succeeded(&session)).await;
    assert!(
        balance_is(&pool, &partial, "25").await,
        "half refunded before the grant: half the credits"
    );
    let (_, out) = deliver(&app, &first_refund).await;
    assert_eq!(out["detail"], "already processed");
    deliver(&app, &refund_event(&unique("evt_early"), &pi, 250)).await;
    assert!(
        balance_is(&pool, &partial, "25").await,
        "the same cumulative again reverses nothing"
    );
    deliver(&app, &refund_event(&unique("evt_early"), &pi, 500)).await;
    assert!(balance_is(&pool, &partial, "0").await);

    // A dispute first: the whole purchase is reversed with the grant.
    let disputed = scratch_wallet().address;
    let session = processing_order(&app, &state, &disputed, "evt_early").await;
    let pi = format!("pi_{session}");
    reversed.push(pi.clone());
    deliver(&app, &dispute_event(&unique("evt_early"), &pi)).await;
    deliver(&app, &succeeded(&session)).await;
    assert!(balance_is(&pool, &disputed, "0").await);
    assert_eq!(session_order_row(&pool, &session).await.0, "disputed");

    // The PaymentIntent flow takes the same path.
    let intent = scratch_wallet().address;
    let pack = PackRow {
        sku: "settle-pack".into(),
        title: "Settle".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let intent_pi = unique("pi_early");
    reversed.push(intent_pi.clone());
    state
        .credits
        .insert_pending_purchase(&intent, &pack, &intent_pi)
        .await
        .unwrap();
    deliver(&app, &refund_event(&unique("evt_early"), &intent_pi, 500)).await;
    deliver(
        &app,
        &json!({ "id": unique("evt_early"), "type": "payment_intent.succeeded", "data": { "object": { "id": intent_pi, "amount": 500, "currency": "usd" } } }).to_string(),
    )
    .await;
    assert!(balance_is(&pool, &intent, "0").await);

    // A wallet whose payment was never reversed keeps its credits.
    let untouched = scratch_wallet().address;
    let session = processing_order(&app, &state, &untouched, "evt_early").await;
    deliver(&app, &succeeded(&session)).await;
    assert!(balance_is(&pool, &untouched, "50").await);

    for addr in [&full, &partial, &disputed, &intent, &untouched] {
        assert_reconciles(&pool, addr, "after reversals delivered early").await;
        assert_purchases_match_grants(&pool, addr).await;
        cleanup(&pool, addr).await;
    }
    delete_reversals(&pool, &reversed).await;
    delete_events(&pool, "evt_early").await;
}

#[tokio::test]
async fn a_settlement_and_a_reversal_delivered_together_converge() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let mut wallets = Vec::new();
    let mut reversed = Vec::new();
    for (round, refunded_cents, expected) in [
        (0, 500, "0"),
        (1, 250, "25"),
        (2, 500, "0"),
        (3, 250, "25"),
        (4, 500, "0"),
        (5, 250, "25"),
        (6, 500, "0"),
        (7, 250, "25"),
    ] {
        let addr = scratch_wallet().address;
        // Half the orders have their PaymentIntent linked by an unpaid
        // completion; the other half meet it first in the settlement.
        let session = if round % 4 < 2 {
            processing_order(&app, &state, &addr, "evt_race").await
        } else {
            session_order_fixture(&state, &addr).await.1
        };
        let pi = format!("pi_{session}");
        reversed.push(pi.clone());
        let settled = session_event(
            &unique("evt_race"),
            "checkout.session.async_payment_succeeded",
            &session,
            Some("paid"),
            500,
            "usd",
        );
        let refund = refund_event(&unique("evt_race"), &pi, refunded_cents);
        let ((a, _), (b, _)) = if round % 2 == 0 {
            tokio::join!(deliver(&app, &settled), deliver(&app, &refund))
        } else {
            let (b, a) = tokio::join!(deliver(&app, &refund), deliver(&app, &settled));
            (a, b)
        };
        assert_eq!((a, b), (StatusCode::OK, StatusCode::OK));
        assert!(
            balance_is(&pool, &addr, expected).await,
            "round {round}: {} instead of {expected}",
            available(&pool, &addr).await
        );
        assert_eq!(purchase_grants(&pool, &addr).await, 1);
        wallets.push(addr);
    }
    for addr in &wallets {
        assert_reconciles(&pool, addr, "after racing settlement and reversal").await;
        assert_purchases_match_grants(&pool, addr).await;
        cleanup(&pool, addr).await;
    }
    delete_reversals(&pool, &reversed).await;
    delete_events(&pool, "evt_race").await;
}

/// The interleavings a race only hits by luck, held open on purpose: an
/// uncommitted reversal makes the settlement wait for it, and an
/// uncommitted grant makes the reversal wait, so neither misses the other
/// even when the PaymentIntent is not yet linked to the order.
#[tokio::test]
async fn an_event_in_flight_holds_the_other_until_it_commits() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let hold = std::time::Duration::from_millis(300);
    let settlement = |session: &str| {
        session_event(
            &unique("evt_inflight"),
            "checkout.session.async_payment_succeeded",
            session,
            Some("paid"),
            500,
            "usd",
        )
    };

    // A refund still in flight when the settlement arrives.
    let refunded = scratch_wallet().address;
    let (_, session) = session_order_fixture(&state, &refunded).await;
    let refunded_pi = format!("pi_{session}");
    let mut refund_tx = pool.begin().await.unwrap();
    state
        .credits
        .record_charge_refund_in_tx(&mut refund_tx, &refunded_pi, 500, "evt_inflight-refund")
        .await
        .unwrap();
    let settle = {
        let (app, body) = (app.clone(), settlement(&session));
        tokio::spawn(async move { deliver(&app, &body).await })
    };
    tokio::time::sleep(hold).await;
    assert!(
        !settle.is_finished(),
        "the settlement waits for the reversal"
    );
    refund_tx.commit().await.unwrap();
    let (status, out) = settle.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(
        balance_is(&pool, &refunded, "0").await,
        "{} credited for refunded money",
        available(&pool, &refunded).await
    );

    // A grant still in flight when the refund arrives.
    let granted = scratch_wallet().address;
    let (_, session) = session_order_fixture(&state, &granted).await;
    let granted_pi = format!("pi_{session}");
    let mut grant_tx = pool.begin().await.unwrap();
    let outcome = state
        .credits
        .mark_order_paid_by_session_in_tx(
            &mut grant_tx,
            &session,
            "evt_inflight-grant",
            Charge {
                cents: 500,
                currency: "usd",
            },
            Some(&granted_pi),
        )
        .await
        .unwrap();
    let MarkPaidOutcome::Granted(purchase) = outcome else {
        panic!("{outcome:?}");
    };
    state
        .credits
        .admin_grant_credits_in_tx(
            &mut grant_tx,
            GrantRequest {
                address: &purchase.address,
                amount: &purchase.credits,
                kind: "purchase",
                reason: Some("stripe checkout purchase"),
                actor: Some("stripe"),
                idempotency_key: Some("evt_inflight-grant"),
                detail: &json!({}),
                studio_name: None,
            },
        )
        .await
        .unwrap();
    let refund = {
        let (app, body) = (
            app.clone(),
            refund_event(&unique("evt_inflight"), &granted_pi, 500),
        );
        tokio::spawn(async move { deliver(&app, &body).await })
    };
    tokio::time::sleep(hold).await;
    assert!(!refund.is_finished(), "the reversal waits for the grant");
    assert!(
        state
            .credits
            .apply_recorded_reversals_in_tx(&mut grant_tx, &granted_pi, "evt_inflight-grant")
            .await
            .unwrap()
            .is_none(),
        "nothing recorded yet"
    );
    grant_tx.commit().await.unwrap();
    let (status, out) = refund.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(
        balance_is(&pool, &granted, "0").await,
        "{} left after the refund",
        available(&pool, &granted).await
    );

    for addr in [&refunded, &granted] {
        assert_reconciles(&pool, addr, "after events held in flight").await;
        assert_purchases_match_grants(&pool, addr).await;
        cleanup(&pool, addr).await;
    }
    delete_reversals(&pool, &[refunded_pi, granted_pi]).await;
    delete_events(&pool, "evt_inflight").await;
}

/// The reconciler's paid-purchases-equal-purchase-grants invariant, for one wallet.
async fn assert_purchases_match_grants(pool: &PgPool, addr: &str) {
    let (equal, paid, granted): (bool, String, String) = sqlx::query_as(
        "WITH s AS ( \
             SELECT COALESCE((SELECT SUM(credits) FROM credits.purchases \
                              WHERE address = $1 AND status IN ('paid','refunded','disputed')), 0) AS paid, \
                    COALESCE((SELECT SUM(amount) FROM credits.ledger \
                              WHERE address = $1 AND kind = 'purchase'), 0) AS granted \
         ) SELECT paid = granted, paid::text, granted::text FROM s",
    )
    .bind(addr)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        equal,
        "paid purchases ({paid}) must equal the purchase grants ({granted})"
    );
}

#[tokio::test]
async fn a_delayed_payment_settled_by_its_payment_intent_credits_once() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;

    // When a bank debit clears, Stripe sends both `payment_intent.succeeded`
    // and `checkout.session.async_payment_succeeded`, in either order. The
    // unpaid completion recorded the payment intent on the order, so either
    // one finds it; whichever lands first credits it, and the other adds
    // nothing.
    for intent_first in [true, false] {
        let (_, session) = session_order_fixture(&state, &addr).await;
        let (status, out) = deliver(
            &app,
            &session_event(
                &unique("evt_pi_settle"),
                "checkout.session.completed",
                &session,
                Some("unpaid"),
                500,
                "usd",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{out}");
        let before = purchase_grants(&pool, &addr).await;

        let intent_succeeded = json!({
            "id": unique("evt_pi_settle"),
            "type": "payment_intent.succeeded",
            "data": { "object": { "id": format!("pi_{session}"), "amount": 500, "currency": "usd" } },
        })
        .to_string();
        let session_succeeded = session_event(
            &unique("evt_pi_settle"),
            "checkout.session.async_payment_succeeded",
            &session,
            Some("paid"),
            500,
            "usd",
        );
        let (first, second) = if intent_first {
            (intent_succeeded, session_succeeded)
        } else {
            (session_succeeded, intent_succeeded)
        };
        for (n, event) in [first, second].into_iter().enumerate() {
            let (status, out) = deliver(&app, &event).await;
            assert_eq!(status, StatusCode::OK, "{out}");
            assert_eq!(out["detail"], "processed");
            assert_eq!(
                purchase_grants(&pool, &addr).await,
                before + 1,
                "intent first: {intent_first}, after event {n}"
            );
        }
        assert_eq!(session_order_row(&pool, &session).await.0, "paid");
    }
    assert_eq!(available(&pool, &addr).await, "100");
    assert_purchases_match_grants(&pool, &addr).await;
}

#[tokio::test]
async fn a_charge_must_name_its_currency_and_match_it() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let (_, session) = session_order_fixture(&state, &addr).await;

    // Without a currency the amount means nothing: refused, and the claim
    // rolls back so Stripe's retry is processed in full.
    let no_currency_pi = unique("evt_noccy");
    let no_currency_session = unique("evt_noccy");
    for (event_id, body) in [
        (
            &no_currency_pi,
            json!({ "id": no_currency_pi, "type": "payment_intent.succeeded", "data": { "object": { "id": unique("pi_noccy"), "amount": 500 } } }),
        ),
        (
            &no_currency_session,
            json!({ "id": no_currency_session, "type": "checkout.session.async_payment_succeeded", "data": { "object": { "id": session, "payment_status": "paid", "amount_total": 500 } } }),
        ),
    ] {
        let (status, out) = deliver(&app, &body.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{out}");
        let claimed: i64 =
            sqlx::query_scalar("SELECT count(*) FROM credits.stripe_events WHERE event_id = $1")
                .bind(event_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(claimed, 0, "a refused delivery leaves no claim");
    }
    assert_eq!(session_order_row(&pool, &session).await.0, "pending");

    // The flip reports why it refused, and changes nothing.
    let mut tx = pool.begin().await.unwrap();
    let outcome = state
        .credits
        .mark_order_paid_by_session_in_tx(
            &mut tx,
            &session,
            "evt_direct",
            Charge {
                cents: 500,
                currency: "eur",
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        matches!(&outcome, MarkPaidOutcome::CurrencyMismatch { expected, charged } if expected == "usd" && charged == "eur"),
        "{outcome:?}"
    );
    let outcome = state
        .credits
        .mark_order_paid_by_session_in_tx(
            &mut tx,
            &session,
            "evt_direct",
            Charge {
                cents: 400,
                currency: "usd",
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        matches!(
            outcome,
            MarkPaidOutcome::AmountMismatch {
                expected_cents: 500,
                charged_cents: 400
            }
        ),
        "{outcome:?}"
    );
    tx.rollback().await.unwrap();
    assert_eq!(session_order_row(&pool, &session).await.0, "pending");
    assert_eq!(available(&pool, &addr).await, "0");
    assert_purchases_match_grants(&pool, &addr).await;

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_noccy").await;
}

fn market_for_checkout() -> FakeMarket {
    FakeMarket::default()
        .with_item(COLLECTION, "1", "2500000000000000000", true)
        .with_item(COLLECTION, "4", "2500000000000000000", true)
        .with_mana_usd("0.5")
}

/// A line priced from a trade that pays the buyer is refused, whoever signed it.
#[tokio::test]
async fn a_trade_paying_the_buyer_is_refused() {
    let Some(pool) = pool().await else { return };
    let buyer = scratch_wallet();
    let mut pays_buyer = trade_book_row("a1-be5e", 4, "1");
    pays_buyer["received"][0]["beneficiary"] =
        json!(buyer.address.to_ascii_uppercase().replace("0X", "0x"));
    let state = state_with(
        pool.clone(),
        StateCfg::default(),
        market_for_checkout()
            .with_trade("a1-be5e", pays_buyer)
            .with_trade("a2-0e5e", trade_book_row("a2-0e5e", 4, "1")),
        MockPayments::default(),
    );
    let info = state
        .pricing
        .fetch_items_batch(&[(COLLECTION.to_string(), "1".to_string())])
        .await
        .unwrap()
        .pop()
        .unwrap()
        .unwrap();
    let basis = |trade_id: &str| super::pricing::ChargeBasis {
        info: info.clone(),
        basis_wei: "5000000000000000000".into(),
        kind: super::pricing::BasisKind::Trade {
            trade_id: trade_id.into(),
        },
    };
    let session = crate::types::Session::Web3 {
        wallet: crate::types::EvmAddress::parse(&buyer.address.to_ascii_lowercase()).unwrap(),
    };
    let refused = super::handlers::prices::rule_line(&state, session, &basis("a1-be5e")).await;
    assert!(
        matches!(refused, Err(ApiError::Forbidden(ref m)) if m.contains("own wallet")),
        "a trade paying the buyer is refused"
    );
    let other = super::handlers::prices::rule_line(&state, session, &basis("a2-0e5e")).await;
    assert!(
        !matches!(other, Err(ApiError::Forbidden(ref m)) if m.contains("own wallet")),
        "a trade paying someone else is not refused as self-dealing"
    );
}

/// An operator's recovery of a top-up (any case in the key) is booked as a
/// purchase under the claim's own key, so the claim replays it.
#[tokio::test]
async fn a_recovered_top_up_is_a_purchase_the_claim_replays() {
    let Some(pool) = pool().await else { return };
    let wallet = scratch_wallet();
    let state = test_state(
        pool.clone(),
        StateCfg {
            admin_token: Some("s3cret"),
            ..StateCfg::default()
        },
    );
    let app = app(state);
    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer s3cret".parse().unwrap());
    let hash = format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2));
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/credits/grant",
        bearer.clone(),
        Some(json!({ "address": wallet.address, "amount": "40", "idempotencyKey": format!("MANA-TOPUP:{}", hash.to_uppercase().replace("0X", "0x")) })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let kinds = ledger_kinds(&pool, &wallet.address).await;
    assert!(
        kinds.iter().any(|(kind, _, _)| kind == "purchase"),
        "booked as a purchase: {kinds:?}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/credits/grant",
        bearer,
        Some(json!({ "address": wallet.address, "amount": "40", "idempotencyKey": "mana-topup:0x12" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a malformed hash is refused: {v}"
    );
    let (status, body) = call(
        &app,
        &wallet,
        "post",
        "/credits/topup/mana",
        &[],
        Some(json!({ "txHash": hash })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["creditsGranted"], "40",
        "the claim replays the recovery"
    );
    assert_eq!(available(&pool, &wallet.address).await, "40");
    cleanup(&pool, &wallet.address).await;
}

async fn quote(app: &Router, body: Value) -> Value {
    let (status, _, v) = send(
        app,
        "POST",
        "/credits/prices/quote",
        HeaderMap::new(),
        Some(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn quotes_price_store_mints_only_and_memoise_the_misses() {
    let Some(pool) = pool().await else { return };
    let body = json!({ "items": [{ "itemId": "4", "collection": COLLECTION }], "amounts": ["1000000000000000000", "abc", "500000000000000000"] });

    let mint = app(state_with(
        pool.clone(),
        StateCfg::default(),
        FakeMarket::default()
            .with_item(COLLECTION, "4", "2500000000000000000", true)
            .with_mana_usd("0.5"),
        MockPayments::default(),
    ));
    let v = quote(&mint, body.clone()).await;
    assert_eq!(
        v["items"][0]["credits"], "13",
        "the store mint: 2.5 MANA at 0.5 USD is 13 credits: {v}"
    );
    assert_eq!(v["amounts"], json!(["5", null, "3"]));
    let again = quote(&mint, body.clone()).await;
    assert_eq!(again, v, "cached items and repriced amounts are stable");

    // The legacy modes priced the cheapest resale listing; a listing is never a credit price now.
    for legacy_mode in ["secondary", "auto"] {
        let listed_only = FakeMarket::default()
            .with_item(COLLECTION, "4", "2500000000000000000", false)
            .with_listing(COLLECTION, "1000000000000000000")
            .with_mana_usd("0.5");
        let app_listed = app(state_with(
            pool.clone(),
            StateCfg {
                fulfillment_mode: legacy_mode,
                ..StateCfg::default()
            },
            listed_only,
            MockPayments::default(),
        ));
        let v = quote(&app_listed, body.clone()).await;
        assert!(
            v["items"][0]["credits"].is_null(),
            "{legacy_mode}: an item sold only from resale listings has no credit price: {v}"
        );
        let undercut = FakeMarket::default()
            .with_item(COLLECTION, "4", "2500000000000000000", true)
            .with_listing(COLLECTION, "1000000000000000000")
            .with_mana_usd("0.5");
        let app_undercut = app(state_with(
            pool.clone(),
            StateCfg {
                fulfillment_mode: legacy_mode,
                ..StateCfg::default()
            },
            undercut,
            MockPayments::default(),
        ));
        let v = quote(
            &app_undercut,
            json!({ "items": [{ "itemId": "4", "collection": COLLECTION }] }),
        )
        .await;
        assert_eq!(
            v["items"][0]["credits"], "13",
            "{legacy_mode}: the 1 MANA listing never undercuts the mint's credit price: {v}"
        );
    }

    let (status, _, v) = send(
        &mint,
        "POST",
        "/credits/prices/quote",
        HeaderMap::new(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let no_oracle = app(state_with(
        pool.clone(),
        StateCfg::default(),
        FakeMarket::default().with_item(COLLECTION, "4", "1", true),
        MockPayments::default(),
    ));
    let (status, _, v) = send(
        &no_oracle,
        "POST",
        "/credits/prices/quote",
        HeaderMap::new(),
        Some(json!({ "amounts": ["1"] })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "no MANA price is a 503, never a quote: {v}"
    );
}

/// A trade-book row as the trades read serializes it: an ERC-721 order (3)
/// over `ITEM_TOKEN_ID`, or the creator's item order (4) over item `value`.
fn trade_book_row(id: &str, sent_type: u64, value: &str) -> Value {
    let (kind, key) = if sent_type == 3 {
        ("public_nft_order", "tokenId")
    } else {
        ("public_item_order", "itemId")
    };
    json!({
        "id": id, "signer": CREATOR, "signature": "0x00", "type": kind, "network": "MATIC", "chainId": 137, "contract": "0x540fb08edb56aae562864b390542c97f562825ba",
        "checks": { "uses": 1, "expiration": 4102444800000i64, "effective": 0, "salt": "0x", "contractSignatureIndex": 0, "signerSignatureIndex": 0 },
        "sent": [{ "assetType": sent_type, "contractAddress": COLLECTION, key: value, "extra": "0x" }],
        "received": [{ "assetType": 2, "contractAddress": "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4", "amount": "5000000000000000000", "beneficiary": CREATOR, "extra": "0x" }],
        "createdAt": 0,
    })
}

#[tokio::test]
async fn pack_display_is_cached_but_purchase_admission_reads_current_terms() {
    let Some(pool) = pool().await else { return };
    let credits = Credits::new(pool.clone());
    let sku = unique("qc");
    let detail = json!({ "actor": "qc" });
    let mut spec = PackSpec {
        sku: &sku,
        title: "qc",
        credits: "10",
        price_cents: 100,
        currency: "usd",
        active: true,
        sort_order: 999,
    };
    credits
        .admin_create_pack(spec, "token:qc", &detail)
        .await
        .unwrap();
    assert!(matches!(
        credits.admin_create_pack(spec, "token:qc", &detail).await,
        Err(ApiError::Conflict(_))
    ));

    let listed = credits.list_active_packs().await.unwrap();
    assert!(listed.iter().any(|p| p.sku == sku));
    let pack = credits.get_pack(&sku).await.unwrap().expect("active pack");
    assert_eq!((pack.credits.as_str(), pack.price_cents), ("10", 100));

    sqlx::query("UPDATE credits.packs SET credits = 11 WHERE sku = $1")
        .bind(&sku)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        credits.get_pack(&sku).await.unwrap().unwrap().credits,
        "11",
        "purchase admission reads a direct SQL edit without waiting for display expiry"
    );

    assert_eq!(
        credits
            .list_active_packs()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.sku == sku)
            .unwrap()
            .credits,
        "10",
        "the display memo remains independent of admission"
    );

    spec.active = false;
    credits
        .admin_update_pack(spec, "token:qc", &detail)
        .await
        .unwrap();
    assert!(
        credits.get_pack(&sku).await.unwrap().is_none(),
        "an admin write invalidates the memo; deactivated packs are not served"
    );
    assert!(
        credits
            .admin_list_packs()
            .await
            .unwrap()
            .iter()
            .any(|p| p.sku == sku && !p.active)
    );

    credits
        .admin_delete_pack(&sku, "token:qc", &detail)
        .await
        .unwrap();
    assert!(matches!(
        credits.admin_delete_pack(&sku, "token:qc", &detail).await,
        Err(ApiError::NotFound(_))
    ));
    let audits: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id",
    )
    .bind(&sku)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(audits, ["pack.create", "pack.update", "pack.delete"]);
    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&sku)
        .execute(&pool)
        .await
        .unwrap();
}

/// `GET /captcha` writes a challenge: off it answers the credits 503 and
/// writes nothing.
#[tokio::test]
async fn captcha_generate_waits_for_the_credits_switch() {
    let Some(db) = OwnDatabase::create("captcha_write_guards").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    super::goals::tests::seed_http_claim(&pool, &wallet.address).await;
    let (w, p) = (&wallet, &pool);
    let challenges = move || async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM credits.captcha_challenges WHERE address = $1",
        )
        .bind(&w.address)
        .fetch_one(p)
        .await
        .unwrap()
    };
    let get = move |app: Router| async move {
        let headers = signed_headers(w, "get", "/credits/captcha").await;
        let mut req = Request::builder().method("GET").uri("/credits/captcha");
        for (k, v) in headers.iter() {
            req = req.header(k, v);
        }
        let resp = app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
        let status = resp.status();
        let body = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, body)
    };
    let off = app(test_state(
        pool.clone(),
        StateCfg {
            writes_enabled: false,
            ..StateCfg::default()
        },
    ));
    let (status, body) = get(off).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["message"], crate::shared::writes::WRITES_DISABLED_MESSAGE);
    assert_eq!(challenges().await, 0);
    let on = app(test_state(pool.clone(), StateCfg::default()));
    let (status, _) = get(on).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(challenges().await, 1);
    db.drop().await;
}

#[tokio::test]
async fn captcha_generate_reuses_the_prior_challenge_and_claim_reads_the_block_flag() {
    let Some(db) = OwnDatabase::create("captcha_goals").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    super::goals::tests::seed_http_claim(&pool, &addr).await;
    let state = test_state(pool.clone(), StateCfg::default());
    let app = app(state.clone());

    let seed_id: i64 = sqlx::query_scalar("INSERT INTO credits.captcha_challenges (address, answer_x, generated_at, expires_at) VALUES ($1, 10, timezone('UTC',now())-interval '2 seconds', $2) RETURNING id")
        .bind(&addr)
        .bind(future())
        .fetch_one(&pool)
        .await
        .unwrap();
    let headers = signed_headers(&wallet, "get", "/credits/captcha").await;
    let resp = app
        .clone()
        .oneshot({
            let mut req = Request::builder().method("GET").uri("/credits/captcha");
            for (k, v) in headers.iter() {
                req = req.header(k, v);
            }
            req.body(Body::empty()).unwrap()
        })
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    let png = to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
    let seeded_consumed: bool = sqlx::query_scalar(
        "SELECT consumed_at IS NOT NULL FROM credits.captcha_challenges WHERE id = $1",
    )
    .bind(seed_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !seeded_consumed,
        "the source refreshes the prior open challenge"
    );
    let open_count: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.captcha_challenges WHERE address = $1 AND consumed_at IS NULL").bind(&addr).fetch_one(&pool).await.unwrap();
    assert_eq!(open_count, 1);

    let seed_challenge = |pool: PgPool, addr: String| async move {
        sqlx::query("INSERT INTO credits.captcha_challenges (address, answer_x, generated_at, expires_at) VALUES ($1, 10, timezone('UTC',now())-interval '2 seconds', $2)").bind(&addr).bind(future()).execute(&pool).await.unwrap();
    };
    sqlx::query("UPDATE credits.captcha_challenges SET consumed_at = $2 WHERE address = $1")
        .bind(&addr)
        .bind(super::store::now())
        .execute(&pool)
        .await
        .unwrap();
    seed_challenge(pool.clone(), addr.clone()).await;

    state
        .credits
        .admin_set_blocked(&addr, true, Some("qc"), Some("token:qc"), &json!({}))
        .await
        .unwrap();
    seed_challenge(pool.clone(), addr.clone()).await;
    let (_, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 10.0 })),
    )
    .await;
    assert_eq!(v["ok"], false);
    assert_eq!(v["isBlockedForClaiming"], true);
    state
        .credits
        .admin_set_blocked(&addr, false, Some("qc"), Some("token:qc"), &json!({}))
        .await
        .unwrap();

    seed_challenge(pool.clone(), addr.clone()).await;
    let (_, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 99.0 })),
    )
    .await;
    assert_eq!(v["ok"], false, "a wrong slider answer is rejected");

    seed_challenge(pool.clone(), addr.clone()).await;
    let (status, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 10.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["credits_granted"], 1.0);
    let (status, _) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({"x":10.0})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "claimed rewards cannot be claimed again"
    );

    db.drop().await;
}

#[tokio::test]
async fn the_hcaptcha_provider_verifies_through_the_guarded_client() {
    use axum::extract::Form;
    use axum::routing::post;
    const SECRET: &str = "test-secret";
    const GOOD_TOKEN: &str = "valid-token";
    async fn siteverify(Form(form): Form<HashMap<String, String>>) -> axum::Json<Value> {
        if form.get("secret").map(String::as_str) != Some(SECRET) {
            return axum::Json(
                json!({ "success": false, "error-codes": ["invalid-input-secret"] }),
            );
        }
        axum::Json(
            json!({ "success": form.get("response").map(String::as_str) == Some(GOOD_TOKEN) }),
        )
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/siteverify", post(siteverify)),
        )
        .await
        .unwrap()
    });
    let client = Outbound::for_tests().allowing_private_hosts();
    let provider = super::captcha::CaptchaProvider::new(
        SECRET.to_string(),
        format!("http://{addr}/siteverify"),
        client.clone(),
    );
    assert!(provider.verify(GOOD_TOKEN, None).await.unwrap());
    assert!(
        !provider
            .verify("wrong-token", Some("1.2.3.4"))
            .await
            .unwrap()
    );
    let bad = super::captcha::CaptchaProvider::new(
        "bad-secret".to_string(),
        format!("http://{addr}/siteverify"),
        client.clone(),
    );
    assert!(!bad.verify(GOOD_TOKEN, None).await.unwrap());
    let unreachable = super::captcha::CaptchaProvider::new(
        SECRET.to_string(),
        "http://127.0.0.1:1/siteverify".to_string(),
        client,
    );
    assert!(unreachable.verify(GOOD_TOKEN, None).await.is_err());
    let production = Outbound::new(crate::http::HttpClientCfg::default()).unwrap();
    let guarded = super::captcha::CaptchaProvider::new(
        SECRET.to_string(),
        format!("http://{addr}/siteverify"),
        production,
    );
    assert!(
        guarded.verify(GOOD_TOKEN, None).await.is_err(),
        "the production client refuses a loopback verify URL"
    );
}

#[tokio::test]
async fn admin_routes_fail_closed_without_the_bearer_and_audit_with_it() {
    let Some(pool) = pool().await else { return };
    let unset = app(test_state(pool.clone(), StateCfg::default()));
    let (status, _, v) = send(
        &unset,
        "GET",
        "/credits/admin/packs",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        v["error"],
        "admin controls are disabled (CATALYRST_CREDITS_ADMIN_TOKEN unset)"
    );

    let state = test_state(
        pool.clone(),
        StateCfg {
            admin_token: Some("s3cret"),
            ..StateCfg::default()
        },
    );
    let app = app(state.clone());
    let mut wrong = HeaderMap::new();
    wrong.insert(header::AUTHORIZATION, "Bearer nope".parse().unwrap());
    let (status, _, v) = send(
        &app,
        "GET",
        "/credits/admin/ledger?address=0x0000000000000000000000000000000000000001",
        wrong,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(v["error"], "invalid admin token");

    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer s3cret".parse().unwrap());
    let addr = scratch_wallet().address;
    let (status, _, v) = send(&app, "POST", "/credits/admin/credits/grant", bearer.clone(), Some(json!({ "address": addr.to_uppercase().replace("0X", "0x"), "amount": "12.5", "reason": "qc", "idempotencyKey": unique("g") }))).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "address": addr, "applied": "12.5", "available": "12.5", "replayed": false })
    );
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/credits/revoke",
        bearer.clone(),
        Some(json!({ "address": addr, "amount": "20" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["applied"], "12.5", "a revoke floors at zero");
    assert_eq!(v["available"], "0");
    let (status, _, v) = send(
        &app,
        "POST",
        &format!("/credits/admin/users/{addr}/block"),
        bearer.clone(),
        Some(json!({ "blocked": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/admin/ledger?address={addr}"),
        bearer.clone(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(v[0]["kind"], "consume");
    assert_eq!(v[1]["kind"], "grant");
    let (status, _, v) = send(
        &app,
        "GET",
        "/credits/admin/reconcile",
        bearer.clone(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["creditUsageIndex"], "unavailable");
    assert!(
        v.get("escrowHoldings").is_none() && v.get("checkoutFulfillmentMismatches").is_none(),
        "the report asserts no retired cart or escrow invariant: {v}"
    );
    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/admin/purchases?address={addr}"),
        bearer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v, json!([]));

    let audits: Vec<(String, String)> = sqlx::query_as("SELECT action, actor FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id").bind(&addr).fetch_all(&pool).await.unwrap();
    assert_eq!(
        audits,
        vec![
            (
                "grant".to_string(),
                "token:CATALYRST_CREDITS_ADMIN_TOKEN".to_string()
            ),
            (
                "revoke".to_string(),
                "token:CATALYRST_CREDITS_ADMIN_TOKEN".to_string()
            ),
            (
                "user.block".to_string(),
                "token:CATALYRST_CREDITS_ADMIN_TOKEN".to_string()
            ),
        ]
    );
    let linked: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.ledger l JOIN ops.admin_audit a ON a.id = l.admin_audit_id WHERE l.address = $1").bind(&addr).fetch_one(&pool).await.unwrap();
    assert_eq!(linked, 2, "every operator ledger row names its audit row");
    assert_reconciles(&pool, &addr, "after the operator sequence").await;

    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn the_write_gate_refuses_every_credits_write_and_serves_reads_and_quotes() {
    let Some(pool) = pool().await else { return };
    let wallet = scratch_wallet();
    let app = app(state_with(
        pool.clone(),
        StateCfg {
            writes_enabled: false,
            mock_card: true,
            ..StateCfg::default()
        },
        FakeMarket::default().with_mana_usd("0.5"),
        MockPayments::default(),
    ));

    for (method, path, body) in [
        ("post", "/credits/users", None),
        (
            "post",
            "/credits/topup/mock-card",
            Some(json!({ "credits": "5" })),
        ),
        ("post", "/credits/captcha", Some(json!({ "x": 1 }))),
    ] {
        let (status, v) = call(&app, &wallet, method, path, &[], body).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}: {v}"
        );
        assert!(
            v["message"]
                .as_str()
                .unwrap()
                .contains("OPS_WRITES_ENABLED=false")
        );
    }
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/stripe/webhook",
        HeaderMap::new(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/credits/grant",
        HeaderMap::new(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");

    let (status, _, v) = send(&app, "GET", "/credits/packs", HeaderMap::new(), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let (status, v) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/users/{}/credits", wallet.address),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a signed read serves: {v}");
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/prices/quote",
        HeaderMap::new(),
        Some(json!({ "amounts": ["1000000000000000000"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a quote is a read: {v}");
    assert_eq!(v["amounts"], json!(["5"]));
}

/// The fake catalogue and spot, with the trade book and the creator coupons
/// read from the database as the node reads them (`pricing::LocalMarket`).
struct DbTrades {
    fake: FakeMarket,
    local: super::pricing::LocalMarket,
}

#[async_trait]
impl Market for DbTrades {
    async fn items(
        &self,
        pairs: &[(String, String)],
    ) -> Result<Vec<Result<ItemInfo, ApiError>>, ApiError> {
        self.fake.items(pairs).await
    }

    async fn open_orders(
        &self,
        pairs: &[(String, String)],
        per_contract: usize,
    ) -> Result<Vec<ListingRow>, ApiError> {
        self.fake.open_orders(pairs, per_contract).await
    }

    async fn trade(&self, trade_id: &str) -> Result<TradeLookup, ApiError> {
        self.local.trade(trade_id).await
    }

    async fn trade_coupon(
        &self,
        trade: &crate::types::SignedTrade,
        trade_type: &str,
    ) -> Result<Option<crate::types::TradeCoupon>, ApiError> {
        self.local.trade_coupon(trade, trade_type).await
    }

    async fn mana_usd(&self) -> Result<String, ApiError> {
        self.fake.mana_usd().await
    }
}

/// A primary trade with the creator's live coupon: the price its purchase
/// offer quotes for credits (USD first, less the coupon) is the price the
/// authorize lane reserves and signs, over the same server-chosen coupon,
/// with the coupon's settlement call and the cap of the discounted quote.
/// The undiscounted price, and the discounted one once the coupon is
/// cancelled, are refused as changed.
#[tokio::test]
async fn a_discounted_purchase_offer_authorizes_its_discounted_credits_price() {
    use crate::mana::venues::Book;
    use crate::policy::{Authoritative, CartLine, Quote};
    use crate::types::{
        AssetId, ChainId, EvmAddress, ManaUsdRate, PaymentMethod, Session, SettlementCall,
    };
    let Some(db) = OwnDatabase::create("coupon").await else {
        return;
    };
    let pool = db.pool.clone();
    let contract = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5".to_string();
    let signer_key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3";
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key.into()),
        credits_manager_contract: Some(contract.clone()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(contract.clone()),
        ..super::usage::Settings::default()
    };
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(&contract)
        .execute(&pool)
        .await
        .unwrap();

    // A $2 USD-pegged item order of CREATOR's, and CREATOR's live 25% coupon
    // on its collection against the manager paired with the venue.
    let chain = Book::production(|_| None)
        .chain(ChainId::POLYGON)
        .unwrap()
        .clone();
    let venue = chain.latest_marketplace().unwrap().address;
    let mana = chain.mana;
    sqlx::query("INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at) VALUES ('items','matic','fixture',now()), ('collections','matic','fixture',now()) ON CONFLICT (mirror,network) DO UPDATE SET last_complete_pass_at = now()")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO shop.collections (network,contract_address,chain_id,name,creator,owner,urn,is_completed,is_approved,is_editable,created_at,updated_at,reviewed_at,mirrored_at) VALUES ('matic',$1,137,'Coupon fixture',$2,$2,'urn:coupon-credits',true,true,false,0,0,0,now())")
        .bind(COLLECTION).bind(CREATOR).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO shop.items (network,contract_address,item_id,chain_id,item_type,urn,creator,rarity,total_supply,max_supply,available,price,name,category,search_is_store_minter,search_is_collection_approved,created_at,updated_at,reviewed_at,mirrored_at) VALUES ('matic',$1,0,137,'wearable_v2','urn:coupon-credits:0',$2,'common',0,10,10,0,'Hat','hat',false,true,0,0,0,now())")
        .bind(COLLECTION).bind(CREATOR).execute(&pool).await.unwrap();
    let trade = crate::market::listings::test_support::parse(&format!(
        r#"{{"signer":"{CREATOR}","signature":"0x{sig}","type":"public_item_order","network":"MATIC","chainId":137,
          "checks":{{"uses":10,"expiration":4102444800000,"effective":0,"salt":"0x{salt}","contractSignatureIndex":0,"signerSignatureIndex":0,"allowedRoot":"0x","externalChecks":[]}},
          "sent":[{{"assetType":4,"contractAddress":"{COLLECTION}","itemId":"0","extra":"0x"}}],
          "received":[{{"assetType":2,"contractAddress":"{mana:#x}","amount":"2000000000000000000","extra":"0x","beneficiary":"{CREATOR}"}}]}}"#,
        sig = "11".repeat(65),
        salt = uuid::Uuid::new_v4().simple(),
    ));
    let trade_id =
        crate::market::listings::insert_trade(&pool, &trade, "MATIC", &format!("{venue:#x}"))
            .await
            .unwrap();
    let coupon_id: String = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.coupons (network, chain_id, signer, signature, hashed_signature, state_key, coupon_manager, coupon_address, checks, \
            discount_type, discount_ppm, root, collections, effective_since, expires_at) \
         VALUES ('MATIC', 137, $1, $2, $2, $2, '0x655fdfa91d69ea49f4ce1a8f7f7e2622c8630813', '0xc914507fe297b2dddd1232ac3a8903f1c125e794', \
            '{{\"uses\": 10, \"expiration\": 4102444800000, \"effective\": 0, \"salt\": \"0x02\", \"contractSignatureIndex\": 0, \"signerSignatureIndex\": 0, \"allowedRoot\": \"0x\", \"externalChecks\": []}}'::jsonb, \
            1, 250000, '0x{root}', ARRAY[$3], timezone('UTC', now()) - interval '1 day', timezone('UTC', now()) + interval '1 day') RETURNING id::text",
        root = "00".repeat(32)
    )))
    .bind(CREATOR)
    .bind(format!("0x{}", "22".repeat(65)))
    .bind(COLLECTION)
    .fetch_one(&pool)
    .await
    .unwrap();

    // What purchase-offers quotes for credits: the server-resolved coupon,
    // the USD price less it.
    let wallet = scratch_wallet();
    let buyer = EvmAddress::parse(&wallet.address).unwrap();
    let session = Session::Web3 { wallet: buyer };
    let rate = ManaUsdRate::parse_usd_per_mana("0.5").unwrap();
    let asset = AssetId::item(
        ChainId::POLYGON,
        EvmAddress::parse(COLLECTION).unwrap(),
        alloy_primitives::U256::ZERO,
    );
    let resolved =
        crate::mana::facts::resolve_trade(&pool, chain.clone(), session, asset, &trade_id)
            .await
            .unwrap();
    let offer_line = Authoritative::derive(resolved.facts.clone()).unwrap();
    let offered =
        match crate::policy::quote(&offer_line, PaymentMethod::Credits, Some(&rate)).unwrap() {
            Quote::Credits { quoted } => quoted.get(),
            other => panic!("not a credits quote: {other:?}"),
        };
    assert_eq!(offered, 150, "200 cents less the 25% coupon");
    let key = |line: &Authoritative| {
        crate::policy::partition(
            &[CartLine {
                line: line.clone(),
                method: PaymentMethod::Credits,
            }],
            Some(&rate),
        )
        .unwrap()
        .remove(0)
        .key
    };
    assert_eq!(key(&offer_line).call, SettlementCall::AcceptWithCoupon);

    // The venue's feed answers the snapshot's rate. The credit is sized at
    // it after the coupon: without the coupon the need would be 4 MANA,
    // above the 3.06 reference, and the authorization a 503.
    let feed = Arc::new(FakeFeed::default());
    feed.answer(venue, Ok("0.5"));
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(DbTrades {
                fake: FakeMarket::default()
                    .with_item(COLLECTION, "0", "0", false)
                    .with_mana_usd("0.5"),
                local: super::pricing::LocalMarket {
                    pool: pool.clone(),
                    market: None,
                    price: None,
                    max_staleness_secs: 3600,
                },
            }),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(()))))
        .with_feed(feed.clone()),
    );

    // The authorize lane derives the same line: the coupon's call, and the
    // offer's settlement key.
    let line = |cents: i64| super::batch::ValidatedLine {
        quoted_cents: cents,
        charged_cents: cents,
        trade_id: Some(trade_id.clone()),
        contract_address: None,
        item_id: None,
        registered_name: None,
        credits_cents: None,
    };
    let derived =
        super::batch::derive_line(&state, ChainId::POLYGON, session, rate, 0, &line(offered))
            .await
            .unwrap();
    assert_eq!(derived.quoted.get(), 150);
    assert_eq!(
        key(&derived.line),
        key(&offer_line),
        "the authorized line settles as the offer does"
    );

    let lane = app(state.clone());
    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        "/credits/packs/credits_usd_5/mock-purchase",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let authorize = |cents: i64| {
        let lane = &lane;
        let wallet = &wallet;
        let trade_id = trade_id.clone();
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize/batch",
                &[],
                Some(json!({ "items": [{ "usdPriceCents": cents, "tradeId": trade_id }] })),
            )
            .await
        }
    };

    let (status, v) = authorize(200).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the list price is not the offer's: {v}"
    );
    let (status, v) = authorize(offered).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the offer's discounted price authorizes: {v}"
    );
    assert_eq!(v["usdCents"], 150, "{v}");
    let sizing = crate::types::CreditSizing::new(
        rate,
        state.settings.credit_buffer_bps,
        state.settings.credit_cap_headroom_pct,
    )
    .unwrap();
    assert_eq!(
        v["maxCreditedValue"].as_str(),
        Some(
            sizing
                .cap(crate::types::UsdCents::new(150))
                .unwrap()
                .get()
                .to_string()
                .as_str()
        ),
        "the cap is the discounted quote's: {v}"
    );
    assert_eq!(
        feed.asked(),
        vec![(137, venue)],
        "sized at the venue's own feed"
    );
    let reserved: Vec<(i64, i64)> = sqlx::query_as("SELECT l.quoted_cents::bigint, l.charged_cents::bigint FROM credits.authorization_lines l JOIN credits.authorizations a ON a.id = l.authorization_id WHERE a.address = $1")
        .bind(&wallet.address).fetch_all(&pool).await.unwrap();
    assert_eq!(
        reserved,
        vec![(150, 150)],
        "the reservation is the discounted price"
    );

    // A coupon cancelled since the offer is a changed price.
    sqlx::query("INSERT INTO shop.coupon_state (coupon_id, cancelled) VALUES ($1::uuid, true) ON CONFLICT (coupon_id) DO UPDATE SET cancelled = true")
        .bind(&coupon_id).execute(&pool).await.unwrap();
    let (status, v) = authorize(offered).await;
    assert_eq!(status, StatusCode::CONFLICT, "the discount ended: {v}");
    db.drop().await;
}

#[tokio::test]
async fn pricing_memoizes_the_spot_but_never_the_marketplace_feed() {
    // The feed is one slot the refresher keeps current; a second memo here would
    // answer a rate the quote and the catalog have since dropped.
    let market = Arc::new(FakeMarket::default().with_mana_usd("0.5"));
    let pricing = super::pricing::Pricing::new(market.clone(), 0);
    crate::mana::feed_rate::tests::wired(Some(crate::mana::feed_rate::tests::reading(
        "0.5",
        chrono::Utc::now().timestamp(),
    )));
    pricing.fetch_mana_usd().await.unwrap();
    pricing.fetch_mana_usd().await.unwrap();
    assert_eq!(
        market.oracle_reads.load(Ordering::SeqCst),
        2,
        "the feed's slot is asked each time"
    );
    crate::mana::feed_rate::with_test_slot(None);
    pricing.fetch_mana_usd().await.unwrap();
    pricing.fetch_mana_usd().await.unwrap();
    assert_eq!(
        market.oracle_reads.load(Ordering::SeqCst),
        3,
        "the spot keeps its 20 s memo"
    );
}

async fn open_challenge(pool: &PgPool, addr: &str) {
    sqlx::query(
        "INSERT INTO credits.captcha_challenges (address, answer_x, generated_at, expires_at) VALUES ($1, 10, timezone('UTC',now())-interval '2 seconds', $2)",
    )
    .bind(addr)
    .bind(future())
    .execute(pool)
    .await
    .unwrap();
}

async fn flag_count(pool: &PgPool, addr: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.wallet_flags WHERE address = $1")
        .bind(addr)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_multi_accounting_flag_blocks_the_claim_but_not_the_spend_or_the_reservation() {
    let Some(db) = OwnDatabase::create("flag_goals").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    seed_wallet(&pool, &addr, "20", "15").await;
    super::goals::tests::seed_http_claim(&pool, &addr).await;
    sqlx::query(
        "INSERT INTO credits.wallet_flags (address, source, ip) \
         VALUES ($1, 'explorer_anon_multi_accounting', '1.2.3.4')",
    )
    .bind(&addr)
    .execute(&pool)
    .await
    .unwrap();
    let credits = Credits::new(pool.clone());

    credits
        .spend(&addr, "1", "test:flagged-spend", None)
        .await
        .expect("a flag never holds the credits a wallet has");
    assert_eq!(
        balances(&pool, &addr).await,
        ("34".to_string(), "19".to_string())
    );
    credits
        .reserve_authorization(&na("flagged", &addr, 100, future()), &unique("k"))
        .await
        .expect("a flagged wallet still reserves within its balance");
    assert!(
        credits
            .user_credits(&addr)
            .await
            .unwrap()
            .unwrap()
            .is_blocked_for_claiming,
        "the balance report shows the flag as the claim block"
    );

    let app = app(test_state(pool.clone(), StateCfg::default()));
    open_challenge(&pool, &addr).await;
    let (_, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 10.0 })),
    )
    .await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["isBlockedForClaiming"], true);
    db.drop().await;
}

#[tokio::test]
async fn the_admin_flag_blocks_the_claim_until_the_unblock_or_the_unflag() {
    let Some(db) = OwnDatabase::create("admin_flag_goals").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    let addr = wallet.address.clone();
    super::goals::tests::seed_http_claim(&pool, &addr).await;
    let state = test_state(
        pool.clone(),
        StateCfg {
            admin_token: Some("s3cret"),
            ..StateCfg::default()
        },
    );
    let app = app(state.clone());
    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer s3cret".parse().unwrap());
    let linked = [scratch_wallet().address, scratch_wallet().address];
    let cluster = json!({
        "addresses": [linked[0], linked[1], addr.to_uppercase().replace("0X", "0x")],
        "source": "explorer_ip_multi_accounting",
        "ip": "203.0.113.9",
    });
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/flags",
        bearer.clone(),
        Some(cluster.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["flagged"].as_array().unwrap().len(), 3);
    assert!(
        v["flagged"].as_array().unwrap().contains(&json!(addr)),
        "lower-cased: {v}"
    );
    assert_eq!(
        flag_count(&pool, &addr).await,
        1,
        "the wallet is flagged with its cluster"
    );
    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/admin/flags?address={addr}"),
        bearer.clone(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["source"], "explorer_ip_multi_accounting");
    assert_eq!(v[0]["ip"], "203.0.113.9");
    assert_eq!(v[0]["linkedAddresses"].as_array().unwrap().len(), 3);
    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/flags",
        bearer.clone(),
        Some(json!({ "addresses": [], "source": "x" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");

    open_challenge(&pool, &addr).await;
    let (_, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 10.0 })),
    )
    .await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(v["isBlockedForClaiming"], true);

    state
        .credits
        .admin_set_blocked(
            &addr,
            false,
            Some("support"),
            Some("token:support"),
            &json!({}),
        )
        .await
        .unwrap();
    assert_eq!(
        flag_count(&pool, &addr).await,
        0,
        "the unblock deleted the wallet's flag"
    );
    open_challenge(&pool, &addr).await;
    let (status, v) = call(
        &app,
        &wallet,
        "post",
        "/credits/captcha",
        &[],
        Some(json!({ "x": 10.0 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "the claim is allowed again: {v}");
    assert_eq!(v["isBlockedForClaiming"], false);

    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/flags",
        bearer.clone(),
        Some(cluster),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(flag_count(&pool, &addr).await, 1);
    for address in linked.iter().chain([&addr]) {
        let (status, _, v) = send(
            &app,
            "DELETE",
            &format!("/credits/admin/flags/{address}"),
            bearer.clone(),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["deleted"], true);
    }
    assert_eq!(
        flag_count(&pool, &addr).await,
        0,
        "the unflag deleted the flag"
    );
    let (status, _, v) = send(
        &app,
        "DELETE",
        &format!("/credits/admin/flags/{addr}"),
        bearer,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v["deleted"], false,
        "an unflag of an unflagged wallet is idempotent"
    );
    db.drop().await;
}

async fn wait_until<F, Fut>(what: &str, mut probe: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut delay = std::time::Duration::from_millis(10);
    while !probe().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what}: not within 10 s"
        );
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(std::time::Duration::from_millis(500));
    }
}

/// `wallet_flags.rs`: a flag notified on the channel is applied and audited
/// under the channel's actor, a payload the admin would refuse is skipped without
/// ending the listener, and an unflag releases the one wallet it names.
#[tokio::test]
async fn a_flag_notified_on_the_wallet_flags_channel_is_applied_and_its_unflag_releases_it() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    // Sequence increments survive rollback, so only the first flag write aborts.
    sqlx::raw_sql(
        "CREATE SEQUENCE credits.flag_test_attempt;
         CREATE FUNCTION credits.abort_first_flag() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF nextval('credits.flag_test_attempt') = 1 THEN
                 RAISE EXCEPTION 'retry the flag' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
         END $$;
         CREATE TRIGGER abort_first_flag BEFORE INSERT ON credits.wallet_flags
             FOR EACH ROW EXECUTE FUNCTION credits.abort_first_flag()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let credits = Credits::new(pool.clone());
    let addr = scratch_wallet().address;
    let other = scratch_wallet().address;
    let listener = super::wallet_flags::subscribe(&pool).await.unwrap();
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = tokio::spawn({
        let credits = credits.clone();
        let cancel = cancel.clone();
        async move { super::wallet_flags::run(&credits, listener, cancel).await }
    });
    let notify = |payload: Value| {
        let pool = pool.clone();
        async move {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(super::wallet_flags::CHANNEL)
                .bind(payload.to_string())
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    notify(json!({
        "action": "flag",
        "addresses": [addr, other.to_uppercase().replace("0X", "0x")],
        "source": "explorer_anon_multi_accounting",
        "ip": "203.0.113.9",
    }))
    .await;
    wait_until("the notified flag is applied", || async {
        flag_count(&pool, &addr).await == 1 && flag_count(&pool, &other).await == 1
    })
    .await;
    let (source, ip, linked): (String, Option<String>, Vec<String>) = sqlx::query_as(
        "SELECT source, ip, linked_addresses FROM credits.wallet_flags WHERE address = $1",
    )
    .bind(&other)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, "explorer_anon_multi_accounting");
    assert_eq!(ip.as_deref(), Some("203.0.113.9"));
    assert_eq!(linked.len(), 2);
    assert!(linked.contains(&addr) && linked.contains(&other));
    let audited: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ops.admin_audit WHERE action = 'user.flag' AND actor = $1 AND target = $2",
    )
    .bind(super::wallet_flags::ACTOR)
    .bind(&addr)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audited, 1);
    notify(json!({ "action": "flag", "addresses": [], "source": "x" })).await;
    notify(json!({ "action": "unflag", "address": addr.to_uppercase().replace("0X", "0x") })).await;
    wait_until("the notified unflag is applied", || async {
        flag_count(&pool, &addr).await == 0
    })
    .await;
    assert_eq!(
        flag_count(&pool, &other).await,
        1,
        "the unflag names one wallet"
    );
    cancel.cancel();
    task.await.unwrap().unwrap();
    sqlx::query("DELETE FROM credits.wallet_flags WHERE address = ANY($1)")
        .bind(vec![addr, other])
        .execute(&pool)
        .await
        .unwrap();
}

/// A listener whose lease another process took is still subscribed. The flag
/// it receives after the takeover is refused and unaudited, so it
/// cannot put a flag back after the unflag the new holder applied.
#[tokio::test]
async fn a_wallet_flags_listener_that_lost_its_lease_applies_nothing() {
    let Some(pool) = pool().await else { return };
    let credits = Credits::new(pool.clone());
    let addr = scratch_wallet().address;
    let fence =
        crate::market::mirrors::tests::superseded_fence(&pool, "credits-wallet-flags").await;
    let flag = json!({
        "action": "flag",
        "addresses": [addr],
        "source": "explorer_anon_multi_accounting",
    })
    .to_string();

    let refused = super::wallet_flags::apply_fenced(&credits, &flag, Some(&fence))
        .await
        .unwrap_err();
    assert!(matches!(refused, ApiError::Conflict(_)), "{refused:?}");
    let unflag = json!({ "action": "unflag", "address": addr }).to_string();
    let refused = super::wallet_flags::apply_fenced(&credits, &unflag, Some(&fence))
        .await
        .unwrap_err();
    assert!(matches!(refused, ApiError::Conflict(_)), "{refused:?}");

    assert_eq!(flag_count(&pool, &addr).await, 0);
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ops.admin_audit WHERE actor = $1 AND target = $2")
            .bind(super::wallet_flags::ACTOR)
            .bind(&addr)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audited, 0);
}

#[tokio::test]
async fn a_wallet_flags_listener_returns_to_standby_and_resumes_after_a_refused_write() {
    use crate::db::scratch::{OwnedDatabase, Schema};
    use crate::jobs::{JobState, Jobs, LeaseSettings, Leases};
    use std::time::Duration;

    const JOB: &str = "credits-wallet-flags";
    let Some(db) = OwnedDatabase::new("wallet_flags_lease", Schema::Full, 8).await else {
        return;
    };
    let settings = LeaseSettings {
        poll: Duration::from_millis(100),
        // The notification must reach the listener before the keeper detects the lost session.
        keepalive: Duration::from_secs(300),
        ..Default::default()
    };
    let jobs = Jobs::with_leases(db.pool.clone(), settings.clone());
    super::wallet_flags::spawn(&jobs, Credits::new(db.pool.clone()), true);

    let addr = scratch_wallet().address;
    let flag = json!({"action": "flag", "addresses": [addr], "source": "test"}).to_string();
    let unflag = json!({"action": "unflag", "address": addr}).to_string();
    let notify = |payload| {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(super::wallet_flags::CHANNEL)
            .bind(payload)
            .execute(&db.pool)
    };
    wait_until(
        "the first listener has subscribed and applied a flag",
        || async {
            notify(flag.as_str()).await.unwrap();
            flag_count(&db.pool, &addr).await == 1
        },
    )
    .await;

    let pid = jobs.leases().unwrap().backend_pid().await.unwrap();
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 5000)")
        .bind(pid)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(terminated);
    let successor = Arc::new(Leases::new(db.pool.clone(), settings));
    let held = successor
        .try_acquire(JOB)
        .await
        .unwrap()
        .expect("lease is free");
    notify(unflag.as_str()).await.unwrap();
    wait_until("the refused listener returns to standby", || async {
        let job = jobs
            .report()
            .into_iter()
            .find(|job| job.name == JOB)
            .unwrap();
        assert_ne!(
            job.state,
            JobState::Finished,
            "the listener must compete again"
        );
        job.state == JobState::Standby
    })
    .await;
    assert_eq!(flag_count(&db.pool, &addr).await, 1);

    held.release().await;
    wait_until(
        "the same process reacquires the lease and applies an unflag",
        || async {
            notify(unflag.as_str()).await.unwrap();
            flag_count(&db.pool, &addr).await == 0
        },
    )
    .await;
    assert!(jobs.shutdown(Duration::from_secs(5)).await.is_empty());
    drop(successor);
    db.drop().await;
}

#[tokio::test]
async fn a_blocked_wallet_refuses_a_spend_but_its_settlement_debit_lands() {
    let Some(pool) = pool().await else { return };
    let addr = scratch_wallet().address;
    seed_wallet(&pool, &addr, "20", "15").await;
    let credits = Credits::new(pool.clone());
    credits
        .admin_set_blocked(&addr, true, Some("qc"), Some("token:qc"), &json!({}))
        .await
        .unwrap();
    assert!(matches!(
        credits.spend(&addr, "5", "test:blocked-spend", None).await,
        Err(ApiError::Forbidden(_))
    ));
    let mut tx = pool.begin().await.unwrap();
    credits
        .settle_in_tx(
            &mut tx,
            &addr,
            "5",
            "credit-used:blocked",
            Some("credit-used:blocked"),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        balances(&pool, &addr).await,
        ("30".to_string(), "15".to_string()),
        "the credit used on chain is debited from the earned bucket, block or not"
    );
    cleanup(&pool, &addr).await;
}

/// The authorize lane over `pool` with `market` as its catalogue and feed: the
/// operation id tests build two over one database, the second with the
/// catalogue or the feed gone, to show an operation is recovered without them.
async fn opid_lane(pool: &PgPool, contract: &str, market: FakeMarket) -> Router {
    opid_lane_with(pool, contract, market, None).await
}

/// [`opid_lane`] under a trial (`CREDITS_TRIAL_MODE`) whose buyers are `trial`.
async fn opid_lane_with(
    pool: &PgPool,
    contract: &str,
    market: FakeMarket,
    trial: Option<super::trial::TrialBuyers>,
) -> Router {
    opid_lane_flagged(pool, contract, market, trial, split_on()).await
}

/// The market's flags with the Credits + MANA split on: a node that takes a Credits part.
fn split_on() -> Arc<crate::market::features::DappsFlags> {
    crate::market::features::DappsFlags::for_tests(&[(
        crate::market::features::CREDITS_MANA_SPLIT,
        true,
    )])
}

/// [`opid_lane_with`] over the given `dapps` flags.
async fn opid_lane_flagged(
    pool: &PgPool,
    contract: &str,
    market: FakeMarket,
    trial: Option<super::trial::TrialBuyers>,
    flags: Arc<crate::market::features::DappsFlags>,
) -> Router {
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(
            "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3".into(),
        ),
        credits_manager_contract: Some(contract.to_string()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(contract.to_string()),
        ..super::usage::Settings::default()
    };
    settings.trial = trial;
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(()))))
        .with_dapps_flags(flags),
    );
    app(state)
}

const OPID_MANAGER: &str = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";

/// A database with the usage index ready and a funded wallet, and the full
/// catalogue's lane over it.
async fn opid_setup(name: &str) -> Option<(OwnDatabase, Router, Wallet)> {
    let db = OwnDatabase::create(name).await?;
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(OPID_MANAGER)
        .execute(&db.pool)
        .await
        .unwrap();
    let market = FakeMarket::default()
        .with_item(COLLECTION, "200", "4000000000000000000", true)
        .with_item(COLLECTION, "95", "1900000000000000000", true)
        .with_mana_usd("0.5");
    let lane = opid_lane(&db.pool, OPID_MANAGER, market).await;
    let wallet = scratch_wallet();
    // Enough for every pledge the tests make (each is 200 cents at most).
    seed_paid_credits(&db.pool, &wallet.address, "200").await;
    Some((db, lane, wallet))
}

fn opid_item(cents: i64, item: &str, op: Option<&str>) -> Value {
    let mut body = json!({ "usdPriceCents": cents, "contractAddress": COLLECTION, "itemId": item });
    if let Some(op) = op {
        body["operationId"] = json!(op);
    }
    body
}

async fn rows_of(pool: &PgPool, addr: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.authorizations WHERE address = $1")
        .bind(addr)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A purchase that names itself (`operationId`) is authorized once: a retry
/// signed again replays its credit, two at once pledge once, and the same id
/// with other lines is refused without a pledge. Without an id, each signed
/// request is its own (the key holds its timestamp), as before.
#[tokio::test]
async fn an_operation_id_replays_its_credit_across_signatures_and_refuses_other_lines() {
    let Some((db, lane, wallet)) = opid_setup("opid").await else {
        return;
    };
    let pool = db.pool.clone();
    let authorize = |body: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize",
                &[],
                Some(body),
            )
            .await
        }
    };
    let op = "0b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";

    let (status, first) = authorize(opid_item(200, "200", Some(op))).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(authorized_count(&pool, &wallet.address).await, 1);
    // Signed again (a later timestamp, as after a restart): the same credit.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, again) = authorize(opid_item(200, "200", Some(&op.to_ascii_uppercase()))).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        again["credit"], first["credit"],
        "a retry replays the operation's credit"
    );
    assert_eq!(
        authorized_count(&pool, &wallet.address).await,
        1,
        "and pledges nothing more"
    );

    // The same operation asking for other lines is refused, and pledges nothing.
    let (status, other) = authorize(opid_item(95, "95", Some(op))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{other}");
    assert_eq!(other["code"], "operation_reused", "{other}");
    assert_eq!(authorized_count(&pool, &wallet.address).await, 1);

    // Two requests of one operation at once pledge once.
    let op2 = "1b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    let (a, b) = tokio::join!(
        authorize(opid_item(200, "200", Some(op2))),
        authorize(opid_item(200, "200", Some(op2)))
    );
    assert_eq!(
        (a.0, b.0),
        (StatusCode::OK, StatusCode::OK),
        "{} {}",
        a.1,
        b.1
    );
    assert_eq!(a.1["credit"], b.1["credit"]);
    assert_ne!(
        a.1["credit"], first["credit"],
        "another operation, another credit"
    );
    assert_eq!(authorized_count(&pool, &wallet.address).await, 2);

    // A malformed id is refused before anything is read or pledged.
    let (status, bad) = authorize(opid_item(200, "200", Some("op-1"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    assert_eq!(authorized_count(&pool, &wallet.address).await, 2);

    // Without an id, each signed request is its own, as before.
    let (status, _) = authorize(opid_item(200, "200", None)).await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, _) = authorize(opid_item(200, "200", None)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(authorized_count(&pool, &wallet.address).await, 4);

    db.drop().await;
}

/// A request of one line of one unit may pay part of the price with credits
/// (`creditsCents`) and the rest with MANA, on either route. The price check
/// stays on the whole quote; the Credits part alone is reserved, recorded and
/// echoed; the credit is that part's share of the whole price's cap; an
/// operation binds the part. Every refusal comes before a reservation.
#[tokio::test]
async fn a_credits_part_of_one_line_reserves_the_part_and_signs_its_share() {
    let Some((db, lane, wallet)) = opid_setup("credits-part").await else {
        return;
    };
    let pool = db.pool.clone();
    let post = |w: &'static str, body: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move { call_signed(lane, wallet, w, WEB3, body).await }
    };
    const SINGLE: &str = "/credits/credits/authorize";
    const BATCH: &str = "/credits/credits/authorize/batch";
    let part = |cents: i64, item: &str, leg: Value| {
        let mut body = opid_item(cents, item, None);
        body["creditsCents"] = leg;
        body
    };
    // Item 200 is 4 MANA at 0.5 USD/MANA, a 200-cent quote: a part's credit is
    // its share of those 4 MANA, with no buffer and no headroom.
    let share = |leg: u64| {
        (alloy_primitives::U256::from(4_000_000_000_000_000_000u64)
            * alloy_primitives::U256::from(leg)
            / alloy_primitives::U256::from(200u64))
        .to_string()
    };

    let mut two_units = part(200, "200", json!(120));
    two_units["quantity"] = json!(2);
    for (body, why) in [
        (part(200, "200", json!(200)), "the whole price"),
        (part(200, "200", json!(210)), "above the price"),
        (part(200, "200", json!(125)), "not whole credits"),
        (part(200, "200", json!(0)), "nothing"),
        (part(200, "200", json!(-10)), "negative"),
        (part(200, "200", json!("120")), "not a number"),
        (two_units, "two units"),
        (
            json!({ "usdPriceCents": 500, "name": "mauri", "creditsCents": 100 }),
            "a NAME registration",
        ),
    ] {
        let (status, v) = post(SINGLE, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {v}");
        assert!(
            v["error"].as_str().unwrap().contains("\"creditsCents\""),
            "{why}: the message names the field: {v}"
        );
    }
    for (items, index) in [
        (
            json!([part(200, "200", json!(120)), opid_item(95, "95", None)]),
            0,
        ),
        (
            json!([opid_item(95, "95", None), part(200, "200", json!(120))]),
            1,
        ),
    ] {
        let (status, v) = post(BATCH, json!({ "items": items })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(
            v["error"],
            format!("items[{index}]: {}", super::batch::CREDITS_CENTS_ALONE),
            "a Credits part beside another line"
        );
    }
    let (status, v) = post(SINGLE, part(210, "200", json!(120))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        v["error"], "Price changed",
        "the whole price is still checked"
    );
    let poor = scratch_wallet();
    seed_paid_credits(&pool, &poor.address, "5").await;
    let (status, v) = call_signed(&lane, &poor, SINGLE, WEB3, part(200, "200", json!(120))).await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{v}");
    assert_eq!(
        (v["balanceCents"].as_i64(), v["requiredCents"].as_i64()),
        (Some(50), Some(120)),
        "the balance is checked against the part"
    );
    let (status, _) = call_signed(&lane, &poor, SINGLE, WEB3, part(200, "200", json!(50))).await;
    assert_eq!(status, StatusCode::OK, "a part the balance covers");
    assert_eq!(
        authorized_count(&pool, &wallet.address).await,
        0,
        "no refused request reserved anything"
    );

    // The single route: the part is reserved and echoed, the credit is its share.
    let (status, v) = post(SINGLE, part(200, "200", json!(120))).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["usdCents"], 120);
    assert_eq!(
        v["credit"]["amount"],
        share(120),
        "floor(4 MANA * 120 / 200): 2.4 MANA, the buyer's MANA the other 1.6"
    );
    assert_eq!(v["maxCreditedValue"], v["credit"]["amount"]);
    assert_eq!(authorized_sum_cents(&pool, &wallet.address).await, 120);
    let salt = v["credit"]["id"].as_str().unwrap().to_string();
    let (quoted, charged): (Option<i64>, i64) =
        sqlx::query_as("SELECT quoted_cents, usd_cents FROM credits.authorizations WHERE id = $1")
            .bind(&salt)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (quoted, charged),
        (Some(200), 120),
        "the quote checked, the part charged"
    );
    let line: (i64, i64) = sqlx::query_as(
        "SELECT quoted_cents, charged_cents FROM credits.authorization_lines WHERE authorization_id = $1",
    )
    .bind(&salt)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        line,
        (120, 120),
        "the line is its Credits part, quoted and charged"
    );

    // The batch route with one line, as the in-world Shop authorizes: the
    // operation binds the part; a retry replays one credit, another part is
    // refused without a reservation.
    let op = "2b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    let body = json!({ "operationId": op, "items": [part(200, "200", json!(80))] });
    let (status, first) = post(BATCH, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(
        (
            first["usdCents"].as_i64(),
            first["lines"][0]["usdCents"].as_i64()
        ),
        (Some(80), Some(80))
    );
    assert_eq!(first["credit"]["amount"], share(80));
    assert_eq!(authorized_sum_cents(&pool, &wallet.address).await, 200);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, again) = post(BATCH, body).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        again["credit"], first["credit"],
        "a retry replays the operation's credit"
    );
    assert_eq!(authorized_count(&pool, &wallet.address).await, 2);
    for other in [
        json!({ "operationId": op, "items": [part(200, "200", json!(90))] }),
        json!({ "operationId": op, "items": [opid_item(200, "200", None)] }),
    ] {
        let (status, v) = post(BATCH, other).await;
        assert_eq!(status, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["code"], "operation_reused", "{v}");
    }
    assert_eq!(
        (
            authorized_count(&pool, &wallet.address).await,
            authorized_sum_cents(&pool, &wallet.address).await
        ),
        (2, 200),
        "the refused operations reserved nothing"
    );

    db.drop().await;
}

/// A Credits part is judged on the session the signed metadata states, as
/// the quote that offered it was: a signed web2 session, or none stated, is
/// refused on both routes with nothing reserved; a signed web3 wallet is
/// authorized. A whole-price credit needs no metadata, as before.
#[tokio::test]
async fn a_credits_part_needs_a_signed_web3_session_on_both_routes() {
    let Some((db, lane, wallet)) = opid_setup("part-session").await else {
        return;
    };
    let pool = db.pool.clone();
    const SINGLE: &str = "/credits/credits/authorize";
    const BATCH: &str = "/credits/credits/authorize/batch";
    let part = json!({ "usdPriceCents": 200, "contractAddress": COLLECTION, "itemId": "200", "creditsCents": 120 });
    let bodies = [
        (SINGLE, part.clone()),
        (BATCH, json!({ "items": [part.clone()] })),
    ];
    for (metadata, why) in [
        (r#"{"walletKind":"web2"}"#, "a signed web2 session"),
        ("{}", "no stated session"),
    ] {
        for (route, body) in bodies.clone() {
            let (status, v) = call_signed(&lane, &wallet, route, metadata, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{why} on {route}: {v}");
            assert_eq!(
                v["refusal"], "mana_remainder_not_allowed",
                "{why} on {route}: {v}"
            );
        }
    }
    assert_eq!(
        authorized_count(&pool, &wallet.address).await,
        0,
        "no refused session reserved anything"
    );
    for (route, body) in bodies {
        let (status, v) = call_signed(&lane, &wallet, route, WEB3, body).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "a signed web3 wallet on {route}: {v}"
        );
        assert_eq!(v["usdCents"], 120);
    }
    assert_eq!(authorized_count(&pool, &wallet.address).await, 2);
    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        SINGLE,
        &[],
        Some(opid_item(200, "200", None)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a whole price needs no metadata: {v}"
    );

    db.drop().await;
}

/// The Credits + MANA split's rollout (`dapps-shop-credits-mana-split`) is read
/// on the shared authorization path. Off, a request with `creditsCents` is a
/// 400 on either route before anything else, a replay of an operation it
/// authorized while on included, and nothing new is reserved; a whole price
/// authorizes, and a credit issued while it was on is still cancelled. On, a
/// Credits part authorizes on both routes.
#[tokio::test]
async fn a_credits_part_follows_its_rollout_on_both_routes_and_a_whole_price_never_does() {
    let Some(db) = OwnDatabase::create("split-rollout").await else {
        return;
    };
    let pool = db.pool.clone();
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(OPID_MANAGER)
        .execute(&pool)
        .await
        .unwrap();
    let market = FakeMarket::default()
        .with_item(COLLECTION, "200", "4000000000000000000", true)
        .with_mana_usd("0.5");
    let flags = crate::market::features::DappsFlags::for_tests(&[]);
    let lane = opid_lane_flagged(&pool, OPID_MANAGER, market, None, flags.clone()).await;
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "200").await;
    const SINGLE: &str = "/credits/credits/authorize";
    const BATCH: &str = "/credits/credits/authorize/batch";
    let split = crate::market::features::CREDITS_MANA_SPLIT;
    const OP_A: &str = "5a1e0d2c-7b44-4c1e-9a43-0e6f1c2b3a01";
    const OP_B: &str = "5a1e0d2c-7b44-4c1e-9a43-0e6f1c2b3a02";
    let part = |op: &str| {
        let mut body = opid_item(200, "200", Some(op));
        body["creditsCents"] = json!(120);
        body
    };
    let refused = |status: StatusCode, v: &Value, why: &str| {
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {v}");
        assert_eq!(v["code"], "credits_mana_split_off", "{why}: {v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap()
                .contains("dapps-shop-credits-mana-split"),
            "{why}: {v}"
        );
    };

    // Off from the start (absent reads off): no Credits part on either route, nothing reserved.
    let (status, v) = call_signed(&lane, &wallet, SINGLE, WEB3, part(OP_A)).await;
    refused(status, &v, "single, off");
    let (status, v) = call_signed(
        &lane,
        &wallet,
        BATCH,
        WEB3,
        json!({ "items": [part(OP_B)] }),
    )
    .await;
    refused(status, &v, "batch, off");
    assert_eq!(v["index"], 0);
    assert_eq!(rows_of(&pool, &wallet.address).await, 0);

    // On: both routes authorize the part.
    flags.set_for_tests(split, true);
    let (status, v) = call_signed(&lane, &wallet, SINGLE, WEB3, part(OP_A)).await;
    assert_eq!(status, StatusCode::OK, "single, on: {v}");
    assert_eq!(v["usdCents"], 120);
    let issued = v["credit"]["id"].as_str().unwrap().to_string();
    let (status, v) = call_signed(
        &lane,
        &wallet,
        BATCH,
        WEB3,
        json!({ "items": [part(OP_B)] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "batch, on: {v}");
    assert_eq!(rows_of(&pool, &wallet.address).await, 2);

    // Off again: a replay of the operation it authorized is refused before it is recovered, and nothing new is
    // reserved; a whole price authorizes on both routes.
    flags.set_for_tests(split, false);
    let (status, v) = call_signed(&lane, &wallet, SINGLE, WEB3, part(OP_A)).await;
    refused(status, &v, "a replay, off");
    let (status, v) = call_signed(
        &lane,
        &wallet,
        BATCH,
        WEB3,
        json!({ "items": [part(OP_B)] }),
    )
    .await;
    refused(status, &v, "a batch replay, off");
    assert_eq!(rows_of(&pool, &wallet.address).await, 2);
    let (status, v) = call_signed(&lane, &wallet, SINGLE, WEB3, opid_item(200, "200", None)).await;
    assert_eq!(status, StatusCode::OK, "a whole price, off: {v}");
    let (status, v) = call_signed(
        &lane,
        &wallet,
        BATCH,
        "{}",
        json!({ "items": [opid_item(200, "200", None)] }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a whole price on the batch route, off: {v}"
    );
    assert_eq!(rows_of(&pool, &wallet.address).await, 4);

    // A credit issued while it was on is still cancelled.
    let (status, v) = call(
        &lane,
        &wallet,
        "post",
        "/credits/credits/authorize/cancel",
        &[],
        Some(json!({ "salts": [issued] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["released"].as_i64(), Some(1), "{v}");

    db.drop().await;
}

/// A USD-pegged trade has no Credits part: its MANA is only fixed when the
/// marketplace reads its feed at settlement. Refused with the rule's reason,
/// before the feed is read and before anything is reserved; its whole price
/// still authorizes.
#[tokio::test]
async fn a_credits_part_of_a_usd_pegged_trade_is_refused_before_the_feed_or_a_reservation() {
    let Some(db) = OwnDatabase::create("feed-part").await else {
        return;
    };
    let pool = db.pool.clone();
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(OPID_MANAGER)
        .execute(&pool)
        .await
        .unwrap();
    const LISTED: &str = "0xe38ef22abe871513555cba89adfe45ab4f548ada";
    const MANA_POLYGON: &str = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
    // $2.00 pegged (USD wei) on Polygon's V3 marketplace.
    let trade = json!({ "id": "x", "signer": CREATOR, "signature": "0x00", "type": "public_item_order", "network": "MATIC", "chainId": 137, "contract": LISTED,
        "checks": { "uses": 1, "expiration": 4102444800000i64, "effective": 0, "salt": "0x", "contractSignatureIndex": 0, "signerSignatureIndex": 0 },
        "sent": [{ "assetType": 4, "contractAddress": COLLECTION, "itemId": "4" }],
        "received": [{ "assetType": 2, "contractAddress": MANA_POLYGON, "amount": "2000000000000000000", "beneficiary": CREATOR }] });
    let market = FakeMarket::default()
        .with_item(COLLECTION, "4", "4000000000000000000", true)
        .with_trade("be6e", trade)
        .with_mana_usd("0.5");
    let feed = Arc::new(FakeFeed::default());
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        mock_card: true,
        usage_chain_id: super::usage::CHAIN_AMOY,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(
            "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3".into(),
        ),
        credits_manager_contract: Some(OPID_MANAGER.to_string()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(OPID_MANAGER.to_string()),
        ..super::usage::Settings::default()
    };
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(market),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(super::settlement::FixedGate(Ok(()))))
        .with_feed(feed.clone())
        .with_dapps_flags(split_on()),
    );
    let lane = app(state);
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "50").await;
    feed.answer(Address::from_str(LISTED).unwrap(), Ok("0.55"));
    let authorize = |body: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move { call_signed(lane, wallet, "/credits/credits/authorize", WEB3, body).await }
    };

    let (status, v) =
        authorize(json!({ "usdPriceCents": 200, "tradeId": "be6e", "creditsCents": 80 })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["refusal"], "partial_credit_unavailable", "{v}");
    assert!(feed.asked().is_empty(), "the feed was not read");
    assert_eq!(
        authorized_count(&pool, &wallet.address).await,
        0,
        "nothing reserved"
    );
    let (status, whole) = authorize(json!({ "usdPriceCents": 200, "tradeId": "be6e" })).await;
    assert_eq!(status, StatusCode::OK, "{whole}");
    assert_eq!(authorized_sum_cents(&pool, &wallet.address).await, 200);

    db.drop().await;
}

/// The split vector through the route: a listing of 101 MANA wei with a 10%
/// coupon moves 91; quoted 30 cents, a 10-cent part. The credit signs 30 wei
/// (floor(91 * 10 / 30)), the buyer's MANA is the other 61, the 10 cents are
/// what is reserved, and none of it moves with the node's buffer or headroom.
/// A listing paid in another ERC-20 than the chain's MANA is refused before
/// anything is reserved.
#[tokio::test]
async fn the_split_vector_reserves_its_part_and_signs_the_same_credit_at_any_sizing() {
    let Some(db) = OwnDatabase::create("split-vector").await else {
        return;
    };
    let pool = db.pool.clone();
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(OPID_MANAGER)
        .execute(&pool)
        .await
        .unwrap();
    const LISTED: &str = "0xe38ef22abe871513555cba89adfe45ab4f548ada";
    const MANA_POLYGON: &str = "0xa1c57f48f0deb89f569dfbe6e2b7f46d33606fd4";
    let trade = |token: &str| {
        json!({ "id": "x", "signer": CREATOR, "signature": "0x00", "type": "public_item_order", "network": "MATIC", "chainId": 137, "contract": LISTED,
            "checks": { "uses": 1, "expiration": 4102444800000i64, "effective": 0, "salt": "0x", "contractSignatureIndex": 0, "signerSignatureIndex": 0 },
            "sent": [{ "assetType": 4, "contractAddress": COLLECTION, "itemId": "4" }],
            "received": [{ "assetType": 1, "contractAddress": token, "amount": "101", "beneficiary": CREATOR }] })
    };
    let lane = |buffer_bps: u32, headroom_pct: u32| {
        // 3.2e15 USD a MANA: 101 wei is 33 cents rounded up, 30 after the coupon.
        let market = FakeMarket::default()
            .with_item(COLLECTION, "4", "4000000000000000000", true)
            .with_trade("5b1a", trade(MANA_POLYGON))
            .with_trade("0e20", trade("0x00000000000000000000000000000000000000e2"))
            .with_coupon(100_000)
            .with_mana_usd("3200000000000000");
        let mut settings = Settings::parse(RawSettings {
            writes_enabled: true,
            mock_card: true,
            usage_chain_id: super::usage::CHAIN_AMOY,
            credits_onchain_authorize_enabled: true,
            credits_signer_key: Some(
                "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3".into(),
            ),
            credits_manager_contract: Some(OPID_MANAGER.to_string()),
            mana_price_max_staleness_secs: 3600,
            ..RawSettings::default()
        })
        .unwrap();
        settings.usage = super::usage::Settings {
            enabled: true,
            rpc_url: Some("http://127.0.0.1:9/".into()),
            chain_id: 137,
            contract: Some(OPID_MANAGER.to_string()),
            ..super::usage::Settings::default()
        };
        settings.credit_buffer_bps = buffer_bps;
        settings.credit_cap_headroom_pct = headroom_pct;
        app(Arc::new(
            State::with_sources(
                pool.clone(),
                Outbound::for_tests(),
                settings,
                Arc::new(market),
                Arc::new(MockPayments::default()),
                None,
            )
            .with_gate(Arc::new(super::settlement::FixedGate(Ok(()))))
            .with_dapps_flags(split_on()),
        ))
    };
    let part = json!({ "usdPriceCents": 30, "tradeId": "5b1a", "creditsCents": 10 });

    for (buffer, headroom) in [(200, 100), (1_000, 150)] {
        let lane = lane(buffer, headroom);
        let wallet = scratch_wallet();
        seed_paid_credits(&pool, &wallet.address, "50").await;
        let (status, v) = call_signed(
            &lane,
            &wallet,
            "/credits/credits/authorize",
            WEB3,
            json!({ "usdPriceCents": 30, "tradeId": "0e20", "creditsCents": 10 }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["refusal"], "partial_credit_unavailable", "{v}");
        assert_eq!(
            authorized_count(&pool, &wallet.address).await,
            0,
            "nothing reserved for another ERC-20"
        );

        let (status, v) = call_signed(
            &lane,
            &wallet,
            "/credits/credits/authorize",
            WEB3,
            part.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{buffer} bps, {headroom}%: {v}");
        assert_eq!(
            v["credit"]["amount"], "30",
            "floor(91 * 10 / 30), with no buffer or headroom"
        );
        assert_eq!(v["maxCreditedValue"], "30");
        assert_eq!(v["usdCents"], 10, "the part is what is charged");
        assert_eq!(
            authorized_sum_cents(&pool, &wallet.address).await,
            10,
            "and what is reserved"
        );
    }

    db.drop().await;
}

/// An operation is recovered from what it reserved, whatever the catalogue,
/// the feed or the credit's own expiry say now: a lane over the same database
/// with neither (it can issue nothing new) still hands back the original
/// credit, unrenewed, also once it has expired or been released, and still
/// refuses other lines as a reused operation.
#[tokio::test]
async fn an_operation_is_recovered_whatever_the_catalogue_the_feed_or_its_expiry_say_now() {
    let Some((db, lane, wallet)) = opid_setup("opid-recover").await else {
        return;
    };
    let pool = db.pool.clone();
    let op = "2b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    let authorize = |lane: &Router, body: Value| {
        let lane = lane.clone();
        let wallet = &wallet;
        async move {
            call(
                &lane,
                wallet,
                "post",
                "/credits/credits/authorize",
                &[],
                Some(body),
            )
            .await
        }
    };
    let (status, first) = authorize(&lane, opid_item(200, "200", Some(op))).await;
    assert_eq!(status, StatusCode::OK, "{first}");

    // The catalogue and the feed are gone: nothing new can be issued here...
    let bare = opid_lane(&pool, OPID_MANAGER, FakeMarket::default()).await;
    let fresh = "3b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    let (status, refused) = authorize(&bare, opid_item(200, "200", Some(fresh))).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "a new operation needs the catalogue and the feed: {refused}"
    );
    // ...but the operation already reserved is handed back, and other lines are still a reused operation.
    let (status, again) = authorize(&bare, opid_item(200, "200", Some(op))).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["credit"], first["credit"]);
    let (status, other) = authorize(&bare, opid_item(95, "95", Some(op))).await;
    assert_eq!(status, StatusCode::CONFLICT, "{other}");
    assert_eq!(other["code"], "operation_reused", "{other}");
    assert_eq!(rows_of(&pool, &wallet.address).await, 1);

    // Expired, swept and then released: still the same credit, as it was stored, never renewed.
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE address = $1")
        .bind(&wallet.address)
        .bind(super::store::now() - chrono::Duration::minutes(1))
        .execute(&pool)
        .await
        .unwrap();
    super::usage_tests::index_folded_past_now(&pool).await;
    let credits = Credits::new(pool.clone()).with_usage_index(137);
    assert_eq!(credits.expire_stale_authorizations().await.unwrap(), 1);
    let stored = |status: &'static str| {
        let pool = pool.clone();
        let addr = wallet.address.clone();
        async move {
            let (id, amount, expires): (String, String, chrono::NaiveDateTime) = sqlx::query_as(
                "SELECT id, amount_wei::text, expires_at FROM credits.authorizations WHERE address = $1 AND status = $2",
            )
            .bind(&addr)
            .bind(status)
            .fetch_one(&pool)
            .await
            .unwrap();
            (id, amount, expires.and_utc().timestamp())
        }
    };
    for status_now in ["expired", "released"] {
        if status_now == "released" {
            sqlx::query("UPDATE credits.authorizations SET status = 'released' WHERE address = $1")
                .bind(&wallet.address)
                .execute(&pool)
                .await
                .unwrap();
        }
        let (id, amount, expires) = stored(status_now).await;
        let (status, replay) = authorize(&bare, opid_item(200, "200", Some(op))).await;
        assert_eq!(status, StatusCode::OK, "{status_now}: {replay}");
        assert_eq!(
            replay["credit"]["id"],
            id.as_str(),
            "{status_now}: the original credit"
        );
        assert_eq!(replay["credit"]["id"], first["credit"]["id"]);
        assert_eq!(replay["credit"]["amount"], amount.as_str(), "{status_now}");
        assert_eq!(
            replay["credit"]["expiresAt"], expires,
            "{status_now}: never renewed"
        );
        assert_eq!(
            rows_of(&pool, &wallet.address).await,
            1,
            "{status_now}: no other row"
        );
    }

    db.drop().await;
}

/// The batch lane names its operation the same way: a retry replays the
/// group's credit, other lines are a reused operation.
#[tokio::test]
async fn the_batch_lane_replays_an_operation_and_refuses_other_lines() {
    let Some((db, lane, wallet)) = opid_setup("opid-batch").await else {
        return;
    };
    let pool = db.pool.clone();
    let op = "4b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    let batch = |items: Value| {
        let lane = &lane;
        let wallet = &wallet;
        async move {
            call(
                lane,
                wallet,
                "post",
                "/credits/credits/authorize/batch",
                &[],
                Some(json!({ "operationId": op, "items": items })),
            )
            .await
        }
    };
    let one = json!([{ "usdPriceCents": 200, "contractAddress": COLLECTION, "itemId": "200" }]);
    let (status, first) = batch(one.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, again) = batch(one).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["credit"], first["credit"]);
    let (status, other) = batch(json!([
        { "usdPriceCents": 200, "contractAddress": COLLECTION, "itemId": "200" },
        { "usdPriceCents": 95, "contractAddress": COLLECTION, "itemId": "95" }
    ]))
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{other}");
    assert_eq!(other["code"], "operation_reused", "{other}");
    assert_eq!(rows_of(&pool, &wallet.address).await, 1);

    db.drop().await;
}

/// The reservation itself, under the wallet's row lock, takes one set of lines
/// per operation key, also when two requests with different lines both got
/// past the lookup that found nothing: one reserves, the other is refused.
#[tokio::test]
async fn a_reservation_under_one_operation_key_takes_one_set_of_lines() {
    let Some(db) = OwnDatabase::create("opid-reserve").await else {
        return;
    };
    let pool = db.pool.clone();
    let addr = scratch_wallet().address;
    seed_paid_credits(&pool, &addr, "100").await;
    let credits = Credits::new(pool.clone());
    let key = unique("authz-op:test");
    let hex64 = |c: char| format!("0x{}", c.to_string().repeat(64));
    let (id_a, id_b) = (hex64('a'), hex64('b'));
    let (digest_a, digest_b) = ("a".repeat(64), "b".repeat(64));
    fn group<'a>(id: &'a str, address: &'a str) -> NewGroup<'a> {
        NewGroup {
            id,
            address,
            chain_id: 137,
            contract: OPID_MANAGER,
            credit_hash: id,
            quoted_cents: 200,
            charged_cents: 200,
            amount_wei: "1",
            oracle_rate: "1",
            oracle_decimals: 8,
            source: None,
            expires_at: future(),
            lines: &[],
        }
    }
    let (ga, gb) = (group(&id_a, &addr), group(&id_b, &addr));
    let (a, b) = tokio::join!(
        credits.reserve_credit_group(&ga, &key, Some(&digest_a), None),
        credits.reserve_credit_group(&gb, &key, Some(&digest_b), None)
    );
    let outcomes = [a.unwrap(), b.unwrap()];
    assert_eq!(
        outcomes
            .iter()
            .filter(|o| matches!(o, Ok(r) if !r.replayed))
            .count(),
        1,
        "{outcomes:?}"
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|o| matches!(o, Err(ReserveRefusal::OperationReused)))
            .count(),
        1,
        "{outcomes:?}"
    );
    assert_eq!(rows_of(&pool, &addr).await, 1);
    // Whichever won, its own lines replay it and the other lines are refused.
    let won_a = outcomes[0].is_ok();
    let (won, won_digest, lost, lost_digest) = if won_a {
        (&ga, &digest_a, &gb, &digest_b)
    } else {
        (&gb, &digest_b, &ga, &digest_a)
    };
    let replay = credits
        .reserve_credit_group(won, &key, Some(won_digest), None)
        .await
        .unwrap()
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(replay.id, won.id);
    let refused = credits
        .reserve_credit_group(lost, &key, Some(lost_digest), None)
        .await
        .unwrap();
    assert!(
        matches!(refused, Err(ReserveRefusal::OperationReused)),
        "{refused:?}"
    );
    assert_eq!(rows_of(&pool, &addr).await, 1);

    db.drop().await;
}

/// The ledger for `addr`'s Stripe purchases, compared in NUMERIC: the Credits
/// purchases granted, and the Credits Stripe reversals took back.
async fn assert_stripe_ledger(pool: &PgPool, addr: &str, granted: &str, reversed: &str, ctx: &str) {
    let (matches, actual_granted, actual_reversed): (bool, String, String) = sqlx::query_as(
        "WITH s AS ( \
             SELECT COALESCE(SUM(amount) FILTER (WHERE kind = 'purchase'), 0) AS granted, \
                    COALESCE(SUM(amount) FILTER (WHERE kind = 'consume' AND tx_ref LIKE 'stripe:%'), 0) AS reversed \
             FROM credits.ledger WHERE address = $1 \
         ) SELECT granted = $2::numeric AND reversed = $3::numeric, granted::text, reversed::text FROM s",
    )
    .bind(addr)
    .bind(granted)
    .bind(reversed)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(
        matches,
        "{ctx}: granted {actual_granted} and reversed {actual_reversed}, expected {granted} and {reversed}"
    );
}

/// Retires a session order as an older node or the buyer's cancel
/// does, before Stripe has said anything about its payment.
async fn abandon_order(pool: &PgPool, session: &str) {
    assert!(
        Credits::mark_order_status_by_session_on(pool, session, "abandoned", None)
            .await
            .unwrap()
    );
}

/// The states a card order can be in when a refund for its charge arrives
/// before anything credited it.
#[derive(Clone, Copy, Debug)]
enum Uncredited {
    /// Still pending, its payment intent not recorded yet.
    Pending,
    /// Retired by an older node or a cancel, its payment intent not recorded.
    Abandoned,
    /// Completed unpaid: pending, with its payment intent recorded.
    Processing,
}

#[tokio::test]
async fn a_refund_before_an_uncredited_order_is_credited_is_applied_with_its_grant() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let mut reversed = Vec::new();

    for shape in [
        Uncredited::Pending,
        Uncredited::Abandoned,
        Uncredited::Processing,
    ] {
        let ctx = format!("{shape:?}");
        let addr = scratch_wallet().address;
        let session = match shape {
            Uncredited::Processing => {
                processing_order(&app, &state, &addr, "evt_early_refund").await
            }
            _ => session_order_fixture(&state, &addr).await.1,
        };
        let payment_intent = format!("pi_{session}");
        reversed.push(payment_intent.clone());
        let before = match shape {
            Uncredited::Pending => ("pending".to_string(), None, None),
            Uncredited::Abandoned => {
                abandon_order(&pool, &session).await;
                ("abandoned".to_string(), None, None)
            }
            Uncredited::Processing => ("pending".to_string(), None, Some(payment_intent.clone())),
        };
        assert_eq!(session_order_row(&pool, &session).await, before, "{ctx}");

        // The refund is kept against its payment intent, with nothing to revoke yet.
        let refund = refund_event(&unique("evt_early_refund"), &payment_intent, 500);
        let (status, out) = deliver(&app, &refund).await;
        assert_eq!(status, StatusCode::OK, "{ctx}: {out}");
        assert_eq!(out["detail"], "processed", "{ctx}");
        let kept: (i64, bool) = sqlx::query_as(
            "SELECT refunded_cents, disputed FROM credits.payment_reversals WHERE payment_intent = $1",
        )
        .bind(&payment_intent)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(kept, (500, false), "{ctx}");
        assert_stripe_ledger(&pool, &addr, "0", "0", &ctx).await;

        // The intent's success credits only an order that already holds the
        // intent; the paid completion credits the others. Either way the
        // recorded refund is applied in the grant's transaction, so the
        // Credits are never spendable.
        let intent_succeeded = json!({
            "id": unique("evt_early_refund"),
            "type": "payment_intent.succeeded",
            "data": { "object": { "id": payment_intent, "amount": 500, "currency": "usd" } },
        })
        .to_string();
        let (status, out) = deliver(&app, &intent_succeeded).await;
        assert_eq!(status, StatusCode::OK, "{ctx}: {out}");
        let completed = session_event(
            &unique("evt_early_refund"),
            "checkout.session.completed",
            &session,
            Some("paid"),
            500,
            "usd",
        );
        if !matches!(shape, Uncredited::Processing) {
            assert_stripe_ledger(&pool, &addr, "0", "0", &ctx).await;
            let (status, out) = deliver(&app, &completed).await;
            assert_eq!(status, StatusCode::OK, "{ctx}: {out}");
        }
        assert!(
            balance_is(&pool, &addr, "0").await,
            "{ctx}: {}",
            available(&pool, &addr).await
        );
        assert_stripe_ledger(&pool, &addr, "50", "50", &ctx).await;
        let (status, _, recorded_intent) = session_order_row(&pool, &session).await;
        assert_eq!(status, "refunded", "{ctx}");
        assert_eq!(
            recorded_intent.as_deref(),
            Some(payment_intent.as_str()),
            "{ctx}"
        );

        // Replays, and the session's other success events, change nothing.
        let async_succeeded = session_event(
            &unique("evt_early_refund"),
            "checkout.session.async_payment_succeeded",
            &session,
            Some("paid"),
            500,
            "usd",
        );
        for event in [&refund, &completed, &intent_succeeded, &async_succeeded] {
            let (status, out) = deliver(&app, event).await;
            assert_eq!(status, StatusCode::OK, "{ctx}: {out}");
        }
        assert!(balance_is(&pool, &addr, "0").await, "{ctx}");
        assert_stripe_ledger(&pool, &addr, "50", "50", &ctx).await;
        assert_eq!(purchase_grants(&pool, &addr).await, 1, "{ctx}");
        assert_reconciles(&pool, &addr, &ctx).await;
        assert_purchases_match_grants(&pool, &addr).await;
        cleanup(&pool, &addr).await;
    }
    delete_reversals(&pool, &reversed).await;
    delete_events(&pool, "evt_early_refund").await;
}

#[tokio::test]
async fn a_delayed_payment_failure_closes_an_abandoned_order_for_good() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;

    // An older node retired the order; the unpaid completion's first delivery
    // failed (Stripe retries it), so the payment's failure lands first.
    let (_, session) = session_order_fixture(&state, &addr).await;
    abandon_order(&pool, &session).await;
    let failure = session_event(
        &unique("evt_closed"),
        "checkout.session.async_payment_failed",
        &session,
        Some("unpaid"),
        500,
        "usd",
    );
    let (status, out) = deliver(&app, &failure).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(session_order_row(&pool, &session).await.0, "failed");

    // The retried completion cannot mark it processing again: no outcome is
    // left that could ever settle it.
    let retried = session_event(
        &unique("evt_closed"),
        "checkout.session.completed",
        &session,
        Some("unpaid"),
        500,
        "usd",
    );
    let (status, out) = deliver(&app, &retried).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (status, _, payment_intent) = session_order_row(&pool, &session).await;
    assert_eq!((status.as_str(), payment_intent), ("failed", None));
    assert_eq!(purchase_grants(&pool, &addr).await, 0);

    // A failure never degrades a credited order.
    let (_, paid) = session_order_fixture(&state, &addr).await;
    let (status, out) = deliver(
        &app,
        &session_event(
            &unique("evt_closed"),
            "checkout.session.completed",
            &paid,
            Some("paid"),
            500,
            "usd",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let (status, out) = deliver(
        &app,
        &session_event(
            &unique("evt_closed"),
            "checkout.session.async_payment_failed",
            &paid,
            Some("unpaid"),
            500,
            "usd",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(session_order_row(&pool, &paid).await.0, "paid");
    assert!(balance_is(&pool, &addr, "50").await);
    assert_purchases_match_grants(&pool, &addr).await;
    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_closed").await;
}

/// The audited detail of each purchase grant to `addr`, oldest first (its
/// `reason` included).
async fn purchase_grant_details(pool: &PgPool, addr: &str) -> Vec<Value> {
    sqlx::query_scalar(
        "SELECT a.detail FROM credits.ledger l JOIN ops.admin_audit a ON a.id = l.admin_audit_id \
         WHERE l.address = $1 AND l.kind = 'purchase' ORDER BY l.id",
    )
    .bind(addr)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn payment_intent_succeeded(event_id: &str, payment_intent: &str, amount: i64) -> String {
    json!({
        "id": event_id,
        "type": "payment_intent.succeeded",
        "data": { "object": { "id": payment_intent, "amount": amount, "currency": "usd" } },
    })
    .to_string()
}

async fn order_of_session(pool: &PgPool, session: &str) -> String {
    sqlx::query_scalar("SELECT order_id FROM credits.purchases WHERE stripe_checkout_session = $1")
        .bind(session)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_delayed_payment_credited_by_its_payment_intent_records_the_checkout_purchase() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let charge = Charge {
        cents: 500,
        currency: "usd",
    };

    // The debit clears, and `payment_intent.succeeded` lands before the
    // session's own settled event.
    let session = processing_order(&app, &state, &addr, "evt_pi_first").await;
    let order_id = order_of_session(&pool, &session).await;
    let pi = format!("pi_{session}");
    let (status, out) = deliver(
        &app,
        &payment_intent_succeeded(&unique("evt_pi_first"), &pi, 500),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(balance_is(&pool, &addr, "50").await);
    let details = purchase_grant_details(&pool, &addr).await;
    assert_eq!(details.len(), 1, "{details:?}");
    let detail = &details[0];
    assert_eq!(detail["reason"], "stripe checkout purchase", "{detail}");
    assert_eq!(detail["checkoutSession"], session.as_str(), "{detail}");
    assert_eq!(detail["orderId"], order_id.as_str(), "{detail}");
    assert_eq!(detail["paymentIntent"], pi.as_str(), "{detail}");
    assert_eq!(detail["sku"], "settle-pack", "{detail}");

    // The session's settled event then finds the order credited.
    let (status, out) = deliver(
        &app,
        &session_event(
            &unique("evt_pi_first"),
            "checkout.session.async_payment_succeeded",
            &session,
            Some("paid"),
            500,
            "usd",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(balance_is(&pool, &addr, "50").await);
    assert_eq!(purchase_grants(&pool, &addr).await, 1);

    // The flip tells a purchase an earlier event credited from a key no
    // purchase has.
    let mut tx = pool.begin().await.unwrap();
    let outcome = state
        .credits
        .mark_purchase_paid_in_tx(&mut tx, &pi, "evt_pi_first-again", charge)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, MarkPaidOutcome::NotSettleable { status } if status == "paid"),
        "{outcome:?}"
    );
    let outcome = state
        .credits
        .mark_purchase_paid_in_tx(&mut tx, &unique("pi_unknown"), "evt_pi_first-none", charge)
        .await
        .unwrap();
    assert!(
        matches!(outcome, MarkPaidOutcome::NoPurchase),
        "{outcome:?}"
    );
    tx.rollback().await.unwrap();

    // A payment-intent purchase keeps its own reason, with no session or order.
    let pack = PackRow {
        sku: "settle-pack".into(),
        title: "Settle".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let direct = unique("pi_direct");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &direct)
        .await
        .unwrap();
    let (status, out) = deliver(
        &app,
        &payment_intent_succeeded(&unique("evt_pi_first"), &direct, 500),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let details = purchase_grant_details(&pool, &addr).await;
    assert_eq!(details.len(), 2, "{details:?}");
    let detail = &details[1];
    assert_eq!(detail["reason"], "stripe purchase", "{detail}");
    assert_eq!(detail["paymentIntent"], direct.as_str(), "{detail}");
    assert_eq!(detail["sku"], "settle-pack", "{detail}");
    assert!(
        detail.get("checkoutSession").is_none() && detail.get("orderId").is_none(),
        "{detail}"
    );
    assert!(balance_is(&pool, &addr, "100").await);
    assert_reconciles(&pool, &addr, "after both settlement paths").await;
    assert_purchases_match_grants(&pool, &addr).await;

    cleanup(&pool, &addr).await;
    delete_events(&pool, "evt_pi_first").await;
}

/// Until a backend of `pool` waits on a lock `holder` (a backend pid) holds.
async fn wait_until_blocked_by(pool: &PgPool, holder: i32) {
    for _ in 0..500 {
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
        )
        .bind(holder)
        .fetch_one(pool)
        .await
        .unwrap();
        if blocked {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("nothing waited on backend {holder}");
}

#[tokio::test]
async fn a_settled_session_naming_no_payment_intent_applies_the_reversals_of_the_one_its_order_holds()
 {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let mut reversed = Vec::new();

    // A full refund lands while the order is processing; the session's
    // settled event then names no payment intent.
    let refunded = scratch_wallet().address;
    let session = processing_order(&app, &state, &refunded, "evt_stored_pi").await;
    let pi = format!("pi_{session}");
    reversed.push(pi.clone());
    let (_, out) = deliver(&app, &refund_event(&unique("evt_stored_pi"), &pi, 500)).await;
    assert_eq!(out["detail"], "processed");
    let mut settled: Value = serde_json::from_str(&session_event(
        &unique("evt_stored_pi"),
        "checkout.session.async_payment_succeeded",
        &session,
        Some("paid"),
        500,
        "usd",
    ))
    .unwrap();
    settled["data"]["object"]["payment_intent"] = Value::Null;
    let (status, out) = deliver(&app, &settled.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(
        balance_is(&pool, &refunded, "0").await,
        "{} credited for refunded money",
        available(&pool, &refunded).await
    );
    assert_eq!(session_order_row(&pool, &session).await.0, "refunded");
    assert_stripe_ledger(
        &pool,
        &refunded,
        "50",
        "50",
        "refund before a settlement naming no intent",
    )
    .await;

    // A refund arriving while such a grant holds the order row: its own
    // apply waits on that row, and finds the purchase paid once it commits.
    let in_flight = scratch_wallet().address;
    let session = processing_order(&app, &state, &in_flight, "evt_stored_pi").await;
    let pi = format!("pi_{session}");
    reversed.push(pi.clone());
    let mut grant_tx = pool.begin().await.unwrap();
    let grant_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *grant_tx)
        .await
        .unwrap();
    let outcome = state
        .credits
        .mark_order_paid_by_session_in_tx(
            &mut grant_tx,
            &session,
            "evt_stored_pi-grant",
            Charge {
                cents: 500,
                currency: "usd",
            },
            None,
        )
        .await
        .unwrap();
    let MarkPaidOutcome::Granted(purchase) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(purchase.payment_intent.as_deref(), Some(pi.as_str()));
    state
        .credits
        .admin_grant_credits_in_tx(
            &mut grant_tx,
            GrantRequest {
                address: &purchase.address,
                amount: &purchase.credits,
                kind: "purchase",
                reason: Some("stripe checkout purchase"),
                actor: Some("stripe"),
                idempotency_key: Some("evt_stored_pi-grant"),
                detail: &json!({}),
                studio_name: None,
            },
        )
        .await
        .unwrap();
    let refund = {
        let (app, body) = (
            app.clone(),
            refund_event(&unique("evt_stored_pi"), &pi, 500),
        );
        tokio::spawn(async move { deliver(&app, &body).await })
    };
    wait_until_blocked_by(&pool, grant_pid).await;
    assert!(
        state
            .credits
            .apply_recorded_reversals_in_tx(&mut grant_tx, &pi, "evt_stored_pi-grant")
            .await
            .unwrap()
            .is_none(),
        "the waiting refund is not committed yet"
    );
    grant_tx.commit().await.unwrap();
    let (status, out) = refund.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{out}");
    assert!(
        balance_is(&pool, &in_flight, "0").await,
        "{} credited for refunded money",
        available(&pool, &in_flight).await
    );
    assert_eq!(session_order_row(&pool, &session).await.0, "refunded");
    assert_stripe_ledger(&pool, &in_flight, "50", "50", "refund waiting on the grant").await;

    cleanup(&pool, &refunded).await;
    cleanup(&pool, &in_flight).await;
    delete_reversals(&pool, &reversed).await;
    delete_events(&pool, "evt_stored_pi").await;
    sqlx::query("DELETE FROM credits.stripe_events WHERE event_id = 'evt_stored_pi-grant'")
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_processing_order_nothing_moves_is_reported_daily_and_left_as_it_is() {
    // The report counts every order, so this runs on a database of its own.
    let Some(own) = OwnDatabase::create("stale_processing").await else {
        return;
    };
    let pool = own.pool.clone();
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let settled = |session: &str, amount: i64| {
        session_event(
            &unique("evt_stale"),
            "checkout.session.async_payment_succeeded",
            session,
            Some("paid"),
            amount,
            "usd",
        )
    };

    // Processing, and its settled payment did not match its amount.
    let mismatched = processing_order(&app, &state, &addr, "evt_stale").await;
    let (_, out) = deliver(&app, &settled(&mismatched, 400)).await;
    assert_eq!(out["detail"], "processed");
    assert_eq!(session_order_row(&pool, &mismatched).await.0, "pending");
    // Processing, its outcome never delivered.
    let lost = processing_order(&app, &state, &addr, "evt_stale").await;
    // Processing, but recent: its debit may still be on its way.
    let recent = processing_order(&app, &state, &addr, "evt_stale").await;
    // Not processing: no payment intent yet, and credited.
    let (_, unseen) = session_order_fixture(&state, &addr).await;
    let credited = processing_order(&app, &state, &addr, "evt_stale").await;
    deliver(&app, &settled(&credited, 500)).await;
    assert_eq!(session_order_row(&pool, &credited).await.0, "paid");

    let aged = vec![
        mismatched.clone(),
        lost.clone(),
        unseen.clone(),
        credited.clone(),
    ];
    sqlx::query(
        "UPDATE credits.purchases SET created_at = created_at - interval '31 days' WHERE stripe_checkout_session = ANY($1)",
    )
    .bind(&aged)
    .execute(&pool)
    .await
    .unwrap();
    let stale = state
        .credits
        .stale_processing_orders(super::orders::REPORT_PROCESSING_AFTER)
        .await
        .unwrap();
    assert_eq!(
        stale,
        super::orders::StaleProcessing {
            count: 2,
            oldest_order: Some(order_of_session(&pool, &mismatched).await),
        }
    );

    // The job reports once, then not again within a day.
    let report = super::settlement::StaleProcessingReport::default();
    let every = super::settlement::REPORT_STALE_PROCESSING_EVERY;
    assert_eq!(report.run(&state.credits, every).await, Some(stale.clone()));
    assert_eq!(report.run(&state.credits, every).await, None);
    assert_eq!(
        report.run(&state.credits, std::time::Duration::ZERO).await,
        Some(stale)
    );

    // Reporting and settlement leave every uncertain checkout reserved.
    let gate = crate::shared::writes::PassGate::new("credits-settlement");
    super::settlement::settlement_pass(&state.credits, None, &gate, true, None)
        .await
        .unwrap();
    for session in [&mismatched, &lost, &recent, &unseen] {
        assert_eq!(session_order_row(&pool, session).await.0, "pending");
    }

    own.drop().await;
}

/// The daily report runs after settlement and respects the write switch.
#[tokio::test]
async fn the_stale_processing_report_runs_once_and_waits_for_the_switch() {
    use super::settlement::{
        REPORT_STALE_PROCESSING_EVERY, StaleProcessingReport, settlement_job_pass,
    };
    use crate::shared::writes::PassGate;
    let Some(own) = OwnDatabase::create("stale_report_pass").await else {
        return;
    };
    let wallet = scratch_wallet();
    sqlx::query(
        "INSERT INTO credits.purchases (order_id, address, sku, credits, amount_cents, currency, stripe_checkout_session, stripe_payment_intent, method, status, created_at) \
         VALUES ('ord-stuck', $1, 'test-pack', 10, 100, 'usd', 'cs_stuck', 'pi_stuck', 'card', 'pending', timezone('UTC', now()) - interval '31 days')",
    )
    .bind(&wallet.address)
    .execute(&own.pool)
    .await
    .unwrap();
    let credits = Credits::new(own.pool.clone());
    let gate = PassGate::new("credits-settlement");
    let every = REPORT_STALE_PROCESSING_EVERY;

    // The switch off: no pass, and no report yet.
    let report = StaleProcessingReport::default();
    let ran = settlement_job_pass(&credits, None, &gate, false, None, &report)
        .await
        .unwrap();
    assert!(!ran);
    assert!(
        report.run(&credits, every).await.is_some(),
        "the skipped pass did not report"
    );

    let report = StaleProcessingReport::default();
    assert!(
        settlement_job_pass(&credits, None, &gate, true, None, &report)
            .await
            .unwrap()
    );
    assert_eq!(
        report.run(&credits, every).await,
        None,
        "the enabled pass already reported today"
    );
    own.drop().await;
}

/// `w`'s request as the explorer signs it after a login: `w` (the root) signs a fresh
/// ephemeral key, and that key signs the request.
async fn signed_through_ephemeral(w: &Wallet, method: &str, path: &str) -> HeaderMap {
    let ephemeral = PrivateKeySigner::random();
    let login = format!(
        "Decentraland Login\nEphemeral address: {:#x}\nExpiration: 2099-01-01T00:00:00.000Z",
        ephemeral.address()
    );
    let login_signature = w
        .signer
        .sign_message(login.as_bytes())
        .await
        .unwrap()
        .to_string();
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let payload = build_payload_v6(method, path, &timestamp, "{}");
    let signature = ephemeral
        .sign_message(payload.as_bytes())
        .await
        .unwrap()
        .to_string();
    let chain = [
        AuthLink {
            link_type: AuthLinkType::SIGNER,
            payload: w.address.clone(),
            signature: None,
        },
        AuthLink {
            link_type: AuthLinkType::EcdsaEphemeral,
            payload: login,
            signature: Some(login_signature),
        },
        AuthLink {
            link_type: AuthLinkType::EcdsaSignedEntity,
            payload,
            signature: Some(signature),
        },
    ];
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTH_TIMESTAMP_HEADER,
        HeaderValue::from_str(&timestamp).unwrap(),
    );
    headers.insert(AUTH_METADATA_HEADER, HeaderValue::from_static("{}"));
    for (i, link) in chain.iter().enumerate() {
        headers.insert(
            axum::http::HeaderName::from_bytes(format!("{AUTH_CHAIN_HEADER_PREFIX}{i}").as_bytes())
                .unwrap(),
            HeaderValue::from_str(&serde_json::to_string(link).unwrap()).unwrap(),
        );
    }
    headers
}

/// A trial authorizes new credits only for its buyers, judged on the root signer of the auth
/// chain: a buyer on the list gets one (through a fresh ephemeral key too); taken off the list,
/// the same buyer still recovers the operation it already has (same credit, nothing pledged) and
/// the same id with other lines is still 409, but a new operation, a request with no id or a
/// batch is refused with nothing pledged or signed. An empty list admits no one.
#[tokio::test]
async fn a_trial_authorizes_new_credits_only_for_its_buyers_and_keeps_their_recovery() {
    let Some((db, _open_lane, wallet)) = opid_setup("trial_buyers").await else {
        return;
    };
    let pool = db.pool.clone();
    let market = || {
        FakeMarket::default()
            .with_item(COLLECTION, "200", "4000000000000000000", true)
            .with_item(COLLECTION, "95", "1900000000000000000", true)
            .with_mana_usd("0.5")
    };
    let listed =
        super::trial::TrialBuyers::parse(Some(&wallet.address.to_uppercase().replace("0X", "0x")))
            .unwrap();
    let on_list = opid_lane_with(&pool, OPID_MANAGER, market(), Some(listed)).await;
    let off_list = opid_lane_with(
        &pool,
        OPID_MANAGER,
        market(),
        Some(
            super::trial::TrialBuyers::parse(Some("0x00000000000000000000000000000000000000aa"))
                .unwrap(),
        ),
    )
    .await;
    let nobody = opid_lane_with(
        &pool,
        OPID_MANAGER,
        market(),
        Some(super::trial::TrialBuyers::default()),
    )
    .await;
    let path = "/credits/credits/authorize";
    let op = "2b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";

    // On the list, through a fresh ephemeral key: the root signer is the buyer.
    let headers = signed_through_ephemeral(&wallet, "post", path).await;
    let (status, _, first) = send(
        &on_list,
        "POST",
        path,
        headers,
        Some(opid_item(200, "200", Some(op))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(authorized_count(&pool, &wallet.address).await, 1);

    // Taken off the list: the operation it has is recovered, the same credit, nothing new.
    let (status, again) = call(
        &off_list,
        &wallet,
        "post",
        path,
        &[],
        Some(opid_item(200, "200", Some(op))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        again["credit"], first["credit"],
        "the operation's own credit"
    );
    assert_eq!(authorized_count(&pool, &wallet.address).await, 1);
    // The same id with other lines is still a reused operation, not a trial refusal.
    let (status, other) = call(
        &off_list,
        &wallet,
        "post",
        path,
        &[],
        Some(opid_item(95, "95", Some(op))),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{other}");
    assert_eq!(other["code"], "operation_reused", "{other}");

    // Anything new is refused before a pledge or a signature.
    let fresh = "3b9e5c3a-7f1d-4c2b-9a8e-1d2c3b4a5f60";
    for (lane, body, at) in [
        (&off_list, opid_item(200, "200", Some(fresh)), path),
        (&off_list, opid_item(200, "200", None), path),
        (
            &off_list,
            json!({ "operationId": fresh, "items": [opid_item(200, "200", None)] }),
            "/credits/credits/authorize/batch",
        ),
        (&nobody, opid_item(200, "200", Some(fresh)), path),
    ] {
        let (status, refused) = call(lane, &wallet, "post", at, &[], Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{at}: {refused}");
        assert_eq!(refused["code"], "not_a_trial_buyer", "{refused}");
        assert!(refused.get("credit").is_none(), "{refused}");
    }
    assert_eq!(
        authorized_count(&pool, &wallet.address).await,
        1,
        "no refused request pledged anything"
    );
    assert_eq!(rows_of(&pool, &wallet.address).await, 1);
}

/// CREDITS_TRIAL_MODE starts only closed and able to write: OPS_WRITES_ENABLED, no card rail, no
/// mock card, a revoker, and buyers that are all addresses. An empty list is a trial that issues nothing; outside a trial the list is
/// ignored. The refusals name variables, never values.
#[test]
fn a_trial_starts_only_closed() {
    const A: &str = "0x00000000000000000000000000000000000000aa";
    let trial = || RawSettings {
        trial_mode: true,
        writes_enabled: true,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(
            "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3".into(),
        ),
        credits_manager_contract: Some("0xe21289022b9324f9b9145a91ee59297ceb040c06".into()),
        usage_index_enabled: true,
        usage_rpc_url: Some("https://polygon-rpc.example.org".into()),
        credits_revoker_key: Some(
            "0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d".into(),
        ),
        trial_buyers: Some(A.into()),
        ..RawSettings::default()
    };
    let started = Settings::parse(trial()).unwrap();
    assert!(started.trial.as_ref().is_some_and(|t| t.admits(A)));

    for (needs, open) in [
        (
            "OPS_WRITES_ENABLED",
            RawSettings {
                writes_enabled: false,
                ..trial()
            },
        ),
        (
            "STRIPE_SECRET_KEY",
            RawSettings {
                stripe_secret_key: Some("sk_test_LEAKED".into()),
                ..trial()
            },
        ),
        (
            "STRIPE_WEBHOOK_SECRET",
            RawSettings {
                stripe_webhook_secret: Some("whsec_LEAKED".into()),
                ..trial()
            },
        ),
        (
            "CREDITS_ONCHAIN_AUTHORIZE_ENABLED",
            RawSettings {
                credits_onchain_authorize_enabled: false,
                ..trial()
            },
        ),
        (
            "CREDITS_SIGNER_KEY_FILE",
            RawSettings {
                credits_signer_key: None,
                ..trial()
            },
        ),
        (
            "CREDITS_MANAGER_CONTRACT",
            RawSettings {
                credits_manager_contract: None,
                ..trial()
            },
        ),
        (
            "CREDITS_USAGE_INDEX_ENABLED",
            RawSettings {
                usage_index_enabled: false,
                ..trial()
            },
        ),
        (
            "CREDITS_MOCK_CARD",
            RawSettings {
                mock_card: true,
                usage_chain_id: super::usage::CHAIN_AMOY,
                ..trial()
            },
        ),
        (
            "CREDITS_REVOKER_KEY_FILE",
            RawSettings {
                credits_revoker_key: None,
                ..trial()
            },
        ),
        (
            "valid CREDITS_REVOKER_KEY_FILE",
            RawSettings {
                credits_revoker_key: Some("0xnot-a-key-LEAKED".into()),
                ..trial()
            },
        ),
        (
            "valid CREDITS_REVOKER_KEY_FILE",
            RawSettings {
                credits_revoker_key: Some(format!("0x{}", "0".repeat(64))),
                ..trial()
            },
        ),
        (
            "valid CREDITS_REVOKER_KEY_FILE",
            RawSettings {
                credits_revoker_key: Some(
                    "0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141".into(),
                ),
                ..trial()
            },
        ),
        (
            "CREDITS_TRIAL_BUYERS",
            RawSettings {
                trial_buyers: Some(format!("{A},0xnot-LEAKED")),
                ..trial()
            },
        ),
    ] {
        let why = Settings::parse(open)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            why.contains(needs) && !why.contains("LEAKED"),
            "{needs}: {why}"
        );
    }

    let empty = Settings::parse(RawSettings {
        trial_buyers: None,
        ..trial()
    })
    .unwrap();
    assert!(
        empty
            .trial
            .as_ref()
            .is_some_and(|t| t.is_empty() && !t.admits(A))
    );
    let off = Settings::parse(RawSettings {
        trial_mode: false,
        ..trial()
    })
    .unwrap();
    assert!(off.trial.is_none(), "outside a trial the list is ignored");
}

/// Under a trial the MANA top-up and its quote refuse before any work: an unsigned POST gets the
/// trial's 403, not the signed-fetch refusal. Outside a trial the quote answers as before.
#[tokio::test]
async fn a_trial_refuses_mana_top_ups_before_any_work() {
    let Some((db, open_lane, _wallet)) = opid_setup("trial_topup").await else {
        return;
    };
    let market = FakeMarket::default().with_mana_usd("0.5");
    let trial_lane = opid_lane_with(
        &db.pool,
        OPID_MANAGER,
        market,
        Some(super::trial::TrialBuyers::default()),
    )
    .await;
    let (status, _, body) = send(
        &trial_lane,
        "GET",
        "/credits/topup/mana/quote?credits=10",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, _, body) = send(
        &trial_lane,
        "POST",
        "/credits/topup/mana",
        HeaderMap::new(),
        Some(json!({ "txHash": format!("0x{}", "ab".repeat(32)) })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.to_string().contains("CREDITS_TRIAL_MODE"), "{body}");

    let (status, _, body) = send(
        &open_lane,
        "GET",
        "/credits/topup/mana/quote?credits=10",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_ne!(status, StatusCode::FORBIDDEN, "{body}");
}

#[test]
fn only_a_live_secret_key_serves_live_events() {
    use super::handlers::stripe::is_live_key;
    assert!(is_live_key("sk_live_x"));
    assert!(is_live_key("rk_live_x"));
    for key in ["sk_test_x", "rk_test_x", "sk", ""] {
        assert!(!is_live_key(key), "{key:?}");
    }
}

/// Delivers a `payment_intent.succeeded` in the given mode for a fresh 50-credit purchase, then answers the
/// status, whether its id was claimed, and the buyer's balance.
async fn deliver_in_mode(
    pool: &PgPool,
    secret_key: Option<&'static str>,
    livemode: bool,
) -> (StatusCode, i64, String) {
    let state = test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            stripe_secret_key: secret_key,
            ..StateCfg::default()
        },
    );
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "mode-pack".into(),
        title: "Mode".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_mode");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let evt = unique("evt_mode");
    let body = json!({ "id": evt, "type": "payment_intent.succeeded", "livemode": livemode, "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string();
    let (status, _) = deliver(&app, &body).await;
    let claimed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM credits.stripe_events WHERE event_id = $1")
            .bind(&evt)
            .fetch_one(pool)
            .await
            .unwrap();
    (status, claimed, available(pool, &addr).await)
}

/// A live key serves live events only and a test key test events only; the other mode is refused before
/// its id is claimed, so it grants nothing.
#[tokio::test]
async fn a_webhook_event_from_the_other_stripe_mode_is_refused_unclaimed() {
    let Some(pool) = pool().await else { return };
    let refused = (StatusCode::BAD_REQUEST, 0, "0".to_string());
    let processed = (StatusCode::OK, 1, "50".to_string());
    for (key, livemode, expected) in [
        (Some("sk_live_x"), true, &processed),
        (Some("sk_live_x"), false, &refused),
        (Some("sk_test_x"), false, &processed),
        (Some("sk_test_x"), true, &refused),
    ] {
        assert_eq!(
            &deliver_in_mode(&pool, key, livemode).await,
            expected,
            "key {key:?}, livemode {livemode}"
        );
    }
}

/// A node with the webhook secret and no secret key (settling payments already started) has no mode to
/// compare: the signed event of either mode is processed, so refunds and disputes still revoke.
#[tokio::test]
async fn a_webhook_without_a_secret_key_processes_events_of_either_mode() {
    let Some(pool) = pool().await else { return };
    for livemode in [true, false] {
        assert_eq!(
            deliver_in_mode(&pool, None, livemode).await,
            (StatusCode::OK, 1, "50".to_string()),
            "livemode {livemode}"
        );
    }
}

/// A refused event leaves its id unclaimed, so the same id redelivered to a correctly configured node
/// still processes.
#[tokio::test]
async fn a_refused_mode_leaves_the_event_id_for_a_redelivery() {
    let Some(pool) = pool().await else { return };
    let state = test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            stripe_secret_key: Some("sk_test_x"),
            ..StateCfg::default()
        },
    );
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "mode-pack".into(),
        title: "Mode".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_mode");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let evt = unique("evt_mode");
    let paid = |livemode: bool| {
        json!({ "id": evt, "type": "payment_intent.succeeded", "livemode": livemode, "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string()
    };

    let (status, out) = deliver(&app, &paid(true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{out}");
    let (status, out) = deliver(&app, &paid(false)).await;
    assert_eq!(
        (status, out["detail"].as_str()),
        (StatusCode::OK, Some("processed"))
    );
    assert_eq!(available(&pool, &addr).await, "50");
}

/// A dispute opened as an inquiry withdraws no funds and revokes nothing; once it escalates
/// (`charge.dispute.funds_withdrawn`) the pack is revoked.
#[tokio::test]
async fn a_dispute_inquiry_revokes_nothing_until_funds_are_withdrawn() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pack = PackRow {
        sku: "inquiry-pack".into(),
        title: "Inquiry".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let pi = unique("pi_inquiry");
    state
        .credits
        .insert_pending_purchase(&addr, &pack, &pi)
        .await
        .unwrap();
    let paid = json!({ "id": unique("evt_inq_paid"), "type": "payment_intent.succeeded", "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string();
    let (status, out) = deliver(&app, &paid).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(available(&pool, &addr).await, "50");

    let dispute = |kind: &str, status: &str| {
        json!({ "id": unique("evt_inq"), "type": kind, "data": { "object": { "id": "dp_1", "payment_intent": pi, "status": status, "amount": 500 } } }).to_string()
    };
    let (status, out) = deliver(
        &app,
        &dispute("charge.dispute.created", "warning_needs_response"),
    )
    .await;
    assert_eq!(
        (status, out["detail"].as_str()),
        (StatusCode::OK, Some("processed"))
    );
    assert_eq!(
        available(&pool, &addr).await,
        "50",
        "an inquiry revokes nothing"
    );
    let recorded: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.payment_reversals WHERE payment_intent = $1",
    )
    .bind(&pi)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(recorded, 0, "nothing for a later grant to replay");

    let (status, _) = deliver(
        &app,
        &dispute("charge.dispute.funds_withdrawn", "needs_response"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(available(&pool, &addr).await, "0");
}

/// A stub of Stripe's checkout session endpoints. `expire` answers `expire_status`, with an expired unpaid
/// session on 200; a read answers `session`. Both are counted.
pub(super) async fn stub_stripe(
    expire_status: StatusCode,
    session: Value,
) -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let expired = Arc::new(AtomicUsize::new(0));
    let read = Arc::new(AtomicUsize::new(0));
    let (expire_count, read_count) = (expired.clone(), read.clone());
    let app = Router::new()
        .route(
            "/v1/checkout/sessions/{id}/expire",
            axum::routing::post(
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let count = expire_count.clone();
                    async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        (
                            expire_status,
                            axum::Json(
                                json!({ "id": id, "status": "expired", "payment_status": "unpaid" }),
                            ),
                        )
                    }
                },
            ),
        )
        .route(
            "/v1/checkout/sessions/{id}",
            axum::routing::get(
                move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let count = read_count.clone();
                    let mut session = session.clone();
                    async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        session["id"] = json!(id);
                        axum::Json(session)
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, expired, read)
}

/// Lands on `cancel-return` for a session order (pending, or retired first) against a stubbed Stripe, and
/// answers the order's status and the expire and read counts.
async fn cancel_return_with(
    pool: &PgPool,
    expire_status: StatusCode,
    session_at_stripe: Value,
    retire_first: bool,
) -> (String, usize, usize) {
    let (stripe_url, expired, read) = stub_stripe(expire_status, session_at_stripe).await;
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        usage_chain_id: super::usage::CHAIN_POLYGON,
        checkout_fulfillment_mode: "secondary".into(),
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.stripe_secret_key = Some("sk_test_stub".into());
    settings.stripe_api_base = stripe_url;
    let state: SharedState = Arc::new(State::with_sources(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Arc::new(FakeMarket::default()),
        Arc::new(MockPayments::default()),
        None,
    ));
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let (order_id, session) = session_order_fixture(&state, &addr).await;
    if retire_first {
        state
            .credits
            .mark_order_status_by_session(&session, "abandoned", Some("cancelled by the buyer"))
            .await
            .unwrap();
    }

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/credits/credits/orders/{order_id}/cancel-return"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        resp.status().is_success() || resp.status().is_redirection(),
        "{}",
        resp.status()
    );
    (
        session_order_row(pool, &session).await.0,
        expired.load(Ordering::SeqCst),
        read.load(Ordering::SeqCst),
    )
}

/// Stripe's cancel landing expires the open session before the order is retired, so the hosted page the buyer
/// left can no longer be paid.
#[tokio::test]
async fn the_cancel_return_expires_the_checkout_session() {
    let Some(pool) = pool().await else { return };
    let open = json!({ "status": "open", "payment_status": "unpaid", "url": "https://checkout.example/x" });
    assert_eq!(
        cancel_return_with(&pool, StatusCode::OK, open, false).await,
        ("abandoned".to_string(), 1, 0)
    );
}

/// A session Stripe will not expire (400: already closed) is read back: a paid or complete one leaves the
/// order to the webhook, an expired unpaid one retires it.
#[tokio::test]
async fn the_cancel_return_reads_back_a_session_stripe_did_not_expire() {
    let Some(pool) = pool().await else { return };
    for (session, status) in [
        (
            json!({ "status": "complete", "payment_status": "paid" }),
            "pending",
        ),
        (
            json!({ "status": "complete", "payment_status": "unpaid" }),
            "pending",
        ),
        (
            json!({ "status": "expired", "payment_status": "unpaid" }),
            "abandoned",
        ),
    ] {
        assert_eq!(
            cancel_return_with(&pool, StatusCode::BAD_REQUEST, session.clone(), false).await,
            (status.to_string(), 1, 1),
            "{session}"
        );
    }
}

/// A failed expire (a 5xx, or one replayed under the same idempotency key) still reads the session back, so
/// a closed unpaid session retires the order and an open one keeps it.
#[tokio::test]
async fn the_cancel_return_reads_back_after_a_failed_expire() {
    let Some(pool) = pool().await else { return };
    for (session, status) in [
        (
            json!({ "status": "expired", "payment_status": "unpaid" }),
            "abandoned",
        ),
        (
            json!({ "status": "open", "payment_status": "unpaid", "url": "https://checkout.example/x" }),
            "pending",
        ),
    ] {
        assert_eq!(
            cancel_return_with(
                &pool,
                StatusCode::INTERNAL_SERVER_ERROR,
                session.clone(),
                false
            )
            .await,
            (status.to_string(), 1, 1),
            "{session}"
        );
    }
}

/// An order that is no longer pending costs no Stripe call.
#[tokio::test]
async fn the_cancel_return_calls_stripe_only_for_a_pending_order() {
    let Some(pool) = pool().await else { return };
    let open = json!({ "status": "open", "payment_status": "unpaid", "url": "https://checkout.example/x" });
    assert_eq!(
        cancel_return_with(&pool, StatusCode::OK, open, true).await,
        ("abandoned".to_string(), 0, 0)
    );
}

/// An authorization of `address` under `salt` with its charged total and state; `lines` line rows, each charged
/// `cents_per_line` (none: a single-line credit keeps its line on the authorization row).
async fn authorization_fixture(
    pool: &PgPool,
    salt: &str,
    address: &str,
    usd_cents: i64,
    status: &str,
    lines: i32,
    cents_per_line: i64,
) {
    sqlx::query(
        "INSERT INTO credits.authorizations (id, address, usd_cents, amount_wei, status, expires_at) \
         VALUES ($1, $2, $3, 1, $4, $5)",
    )
    .bind(salt)
    .bind(address)
    .bind(usd_cents)
    .bind(status)
    .bind(super::store::now() + chrono::Duration::hours(1))
    .execute(pool)
    .await
    .unwrap();
    for position in 0..lines {
        sqlx::query(
            "INSERT INTO credits.authorization_lines (authorization_id, position, quoted_cents, charged_cents, \
                 sale_kind, asset_kind, asset_chain_id, asset_contract) \
             VALUES ($1, $2, $3, $3, 'primary_mint', 'wearable', 137, '0x00000000000000000000000000000000000c0de1')",
        )
        .bind(salt)
        .bind(position)
        .bind(cents_per_line)
        .execute(pool)
        .await
        .unwrap();
    }
}

/// `GET /credits/authorize/{salt}` answers what the signer's credit debits, as credits-server answers it: the
/// charged total, how many lines settle under it (a single-line credit is one) and its state. Another wallet's
/// salt is the same 404 as an unknown one; a salt that is not a bytes32 is a 400; the canonical
/// `/shop-api/v1/credit-authorizations/{salt}` answers the same.
#[tokio::test]
async fn the_charge_lookup_answers_what_the_signers_credit_debits() {
    let Some(pool) = pool().await else { return };
    let state = test_state(pool.clone(), StateCfg::default());
    let app = app(state.clone());
    let canonical = Router::new().nest("/shop-api", super::shop_router(state.clone()));
    let buyer = scratch_wallet();
    let other = scratch_wallet();
    let group = format!("0x{}", super::handlers::random_32_hex());
    let single = format!("0x{}", super::handlers::random_32_hex());
    authorization_fixture(&pool, &group, &buyer.address, 2500, "authorized", 2, 1250).await;
    authorization_fixture(&pool, &single, &buyer.address, 700, "consumed", 0, 0).await;

    let upper = format!("0x{}", group[2..].to_ascii_uppercase());
    let (status, v) = call(
        &app,
        &buyer,
        "get",
        &format!("/credits/credits/authorize/{upper}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "salt": group, "usdCents": 2500, "lines": 2, "status": "pending" }),
        "either case, answered lowercase"
    );
    let (status, v) = call(
        &canonical,
        &buyer,
        "get",
        &format!("/shop-api/v1/credit-authorizations/{single}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "salt": single, "usdCents": 700, "lines": 1, "status": "settled" })
    );
    // A buyer's cancel keeps a signed credit spendable until it expires: it still debits.
    let cancelled = format!("0x{}", super::handlers::random_32_hex());
    authorization_fixture(&pool, &cancelled, &buyer.address, 500, "retired", 0, 0).await;
    let (status, v) = call(
        &app,
        &buyer,
        "get",
        &format!("/credits/credits/authorize/{cancelled}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "salt": cancelled, "usdCents": 500, "lines": 1, "status": "pending" })
    );

    let (status, v) = call(
        &app,
        &other,
        "get",
        &format!("/credits/credits/authorize/{group}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "another wallet's credit: {v}"
    );
    let unknown = format!("0x{}", super::handlers::random_32_hex());
    let (status, _) = call(
        &app,
        &buyer,
        "get",
        &format!("/credits/credits/authorize/{unknown}"),
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, v) = call(
        &app,
        &buyer,
        "get",
        "/credits/credits/authorize/0x1234",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");

    let (status, headers, _) = send(
        &app,
        "GET",
        &format!("/credits/credits/authorize/{group}"),
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unsigned: the ADR-44 refusal"
    );
    assert!(headers.get(axum::http::header::RETRY_AFTER).is_none());
}

/// A wallet asks the charge of its credits at most `LOOKUPS_PER_MINUTE` times a minute, as credits-server's lookup
/// limiter allows: past it, credits-server's 429 with `Retry-After` and the seconds in the body. Another wallet
/// keeps its own budget.
#[tokio::test]
async fn the_charge_lookup_is_limited_per_wallet() {
    let Some(pool) = pool().await else { return };
    let state = test_state(pool.clone(), StateCfg::default());
    let app = app(state.clone());
    let buyer = scratch_wallet();
    let salt = format!("0x{}", super::handlers::random_32_hex());
    let path = format!("/credits/credits/authorize/{salt}");
    let limit = super::handlers::charge::LOOKUPS_PER_MINUTE;
    let mut answered = 0;
    let (headers, body) = loop {
        let (status, headers, body) = send(
            &app,
            "GET",
            &path,
            signed_headers(&buyer, "get", &path).await,
            None,
        )
        .await;
        if status == StatusCode::TOO_MANY_REQUESTS {
            break (headers, body);
        }
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        answered += 1;
        assert!(answered <= 2 * limit, "the wallet's budget trips");
    };
    assert!(answered >= limit, "{answered}");
    assert_eq!(headers[axum::http::header::RETRY_AFTER], "1");
    assert_eq!(
        body,
        json!({ "error": "Too many requests. Slow down and try again shortly.", "retryAfterSeconds": 1 })
    );
    let other = scratch_wallet();
    let (status, _) = call(&app, &other, "get", &path, &[], None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another wallet's own budget");
}

/// The cancel landing sends the buyer back to the surface that opened the
/// checkout, with `order=<id>&canceled=1` (the query the apps read), as
/// credits-server does: a builder order to the builder's cancel page, any
/// other or an unknown order to the Shop's.
#[tokio::test]
async fn the_cancel_return_sends_the_buyer_back_to_the_order_surface() {
    let Some(pool) = pool().await else { return };
    let settings = Settings::parse(RawSettings {
        writes_enabled: true,
        usage_chain_id: super::usage::CHAIN_POLYGON,
        checkout_fulfillment_mode: "secondary".into(),
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        checkout_success_url: "https://shop/credits".into(),
        checkout_cancel_url: "https://shop/credits".into(),
        checkout_success_url_builder: Some("https://builder/ok".into()),
        checkout_cancel_url_builder: Some("https://builder/no".into()),
        ..RawSettings::default()
    })
    .unwrap();
    let state: SharedState = Arc::new(State::with_sources(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Arc::new(FakeMarket::default()),
        Arc::new(MockPayments::default()),
        None,
    ));
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let (shop_order, _) = session_order_fixture(&state, &addr).await;
    let pack = PackRow {
        sku: "settle-pack".into(),
        title: "Settle".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let builder_order = unique("ord");
    state
        .credits
        .insert_pending_order(
            &builder_order,
            &addr,
            &pack.order(1).unwrap().from_source(Some("builder")),
            &unique("cs"),
        )
        .await
        .unwrap();
    let landing = |order: String| {
        let app = app.clone();
        async move {
            let resp = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/credits/credits/orders/{order}/cancel-return"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(resp.status().is_redirection(), "{}", resp.status());
            resp.headers()[axum::http::header::LOCATION]
                .to_str()
                .unwrap()
                .to_string()
        }
    };
    assert_eq!(
        landing(builder_order.clone()).await,
        format!("https://builder/no?order={builder_order}&canceled=1")
    );
    assert_eq!(
        landing(shop_order.clone()).await,
        format!("https://shop/credits?order={shop_order}&canceled=1")
    );
    assert_eq!(
        landing("ord_unknown".into()).await,
        "https://shop/credits?order=ord_unknown&canceled=1"
    );
}

/// The next `data:` event of a server-sent event body, skipping comments
/// (the heartbeat); `None` after `wait`.
async fn next_sse_event(
    body: &mut (impl futures::Stream<Item = Result<axum::body::Bytes, axum::Error>> + Unpin),
    buffer: &mut String,
    wait: std::time::Duration,
) -> Option<Value> {
    use futures::StreamExt;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if let Some(end) = buffer.find("\n\n") {
            let block: String = buffer.drain(..end + 2).collect();
            let data: String = block
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            if data.is_empty() {
                continue;
            }
            return Some(serde_json::from_str(&data).unwrap());
        }
        let chunk = tokio::time::timeout_at(deadline, body.next())
            .await
            .ok()??;
        buffer.push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
    }
}

/// The balance stream answers its signer alone, with credits-server's
/// refusals; it sends what `GET /users/{address}/credits` answers at once,
/// then again when the wallet's row changes in the database, whoever wrote
/// it; another wallet's change sends nothing; a flag reaches the open stream
/// and refuses a new one.
#[tokio::test]
async fn the_balance_stream_follows_the_signers_balance() {
    let Some(pool) = pool().await else { return };
    let state = test_state(pool.clone(), StateCfg::default());
    let app = app(state.clone());
    let wallet = scratch_wallet();
    let other = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    seed_paid_credits(&pool, &other.address, "10").await;
    let path = format!("/credits/users/{}/credits/stream", wallet.address);

    let (status, _, v) = send(
        &app,
        "GET",
        &path,
        signed_headers(&other, "get", &path).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(
        v,
        json!({ "error": "Address does not match the signed fetch authentication" })
    );
    let malformed = "/credits/users/0x12/credits/stream";
    let (status, _, v) = send(
        &app,
        "GET",
        malformed,
        signed_headers(&wallet, "get", malformed).await,
        None,
    )
    .await;
    assert_eq!(
        (status, v),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid address" })
        )
    );
    let (status, _, _) = send(&app, "GET", &path, HeaderMap::new(), None).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unsigned: the ADR-44 refusal"
    );

    let mut request = Request::builder().uri(&path);
    for (k, v) in signed_headers(&wallet, "get", &path).await.iter() {
        request = request.header(k, v);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let mut body = response.into_body().into_data_stream();
    let mut buffer = String::new();
    let wait = std::time::Duration::from_secs(10);
    let first = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the balance at once");
    let (_, read) = call(
        &app,
        &wallet,
        "get",
        &format!("/credits/users/{}/credits", wallet.address),
        &[],
        None,
    )
    .await;
    assert_eq!(first, read, "what GET /users/{{address}}/credits answers");

    sqlx::query("UPDATE credits.wallets SET available = available + 5 WHERE address = $1")
        .bind(&wallet.address)
        .execute(&pool)
        .await
        .unwrap();
    let changed = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the changed balance");
    assert_eq!(
        changed["usd"]["balanceCents"].as_i64().unwrap()
            - first["usd"]["balanceCents"].as_i64().unwrap(),
        50,
        "{changed}"
    );

    sqlx::query("UPDATE credits.wallets SET available = available + 5 WHERE address = $1")
        .bind(&other.address)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        next_sse_event(
            &mut body,
            &mut buffer,
            std::time::Duration::from_millis(800)
        )
        .await,
        None,
        "another wallet's change sends nothing"
    );

    sqlx::query("INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'test')")
        .bind(&wallet.address)
        .execute(&pool)
        .await
        .unwrap();
    let flagged = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the flag reaches the open stream");
    assert_eq!(flagged["isBlockedForClaiming"], true, "{flagged}");
    let (status, _, v) = send(
        &app,
        "GET",
        &path,
        signed_headers(&wallet, "get", &path).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(
        (v["ok"].clone(), v["isBlockedForClaiming"].clone()),
        (json!(false), json!(true))
    );

    sqlx::query("DELETE FROM credits.wallet_flags WHERE address = $1")
        .bind(&wallet.address)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &wallet.address).await;
    cleanup(&pool, &other.address).await;
}

/// The database announces a wallet's address on `credits_balance` when its
/// wallet row, the status of one of its credits or its flag changes; another
/// change to a credit announces nothing.
#[tokio::test]
async fn a_balance_change_is_announced_on_its_channel() {
    let Some(db) = OwnDatabase::create("balance_channel").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut listener = sqlx::postgres::PgListener::connect_with(&pool)
        .await
        .unwrap();
    listener.listen(super::stream::CHANNEL).await.unwrap();
    let wallet = scratch_wallet().address;
    let salt = format!("0x{}", super::handlers::random_32_hex());
    let mut heard = async |what: &str| -> Option<String> {
        loop {
            let n = tokio::time::timeout(std::time::Duration::from_secs(3), listener.recv())
                .await
                .ok()?
                .unwrap();
            // Other tests write wallets too: only this wallet's counts.
            if n.payload() == wallet {
                return Some(what.to_string());
            }
        }
    };

    seed_paid_credits(&pool, &wallet, "10").await;
    assert_eq!(
        heard("insert").await.as_deref(),
        Some("insert"),
        "a new wallet row"
    );
    sqlx::query("UPDATE credits.wallets SET available = available + 1 WHERE address = $1")
        .bind(&wallet)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        heard("update").await.as_deref(),
        Some("update"),
        "a balance change"
    );
    authorization_fixture(&pool, &salt, &wallet, 500, "authorized", 0, 0).await;
    assert_eq!(
        heard("pledge").await.as_deref(),
        Some("pledge"),
        "a new pledge"
    );
    sqlx::query("UPDATE credits.authorizations SET status = 'retired' WHERE id = $1")
        .bind(&salt)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        heard("status").await.as_deref(),
        Some("status"),
        "a pledge's status"
    );
    sqlx::query("UPDATE credits.authorizations SET submitted_tx_hash = $2 WHERE id = $1")
        .bind(&salt)
        .bind(format!("0x{}", "ab".repeat(32)))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(heard("other").await, None, "another column of a credit");
    sqlx::query("INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'test')")
        .bind(&wallet)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(heard("flag").await.as_deref(), Some("flag"), "a flag");
    // A re-flag is the admin's upsert: an UPDATE, not an INSERT.
    sqlx::query(
        "INSERT INTO credits.wallet_flags (address, source) VALUES ($1, 'other') \
         ON CONFLICT (address) DO UPDATE SET source = EXCLUDED.source",
    )
    .bind(&wallet)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        heard("reflag").await.as_deref(),
        Some("reflag"),
        "a re-flag"
    );
    sqlx::query("DELETE FROM credits.wallet_flags WHERE address = $1")
        .bind(&wallet)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        heard("unflag").await.as_deref(),
        Some("unflag"),
        "an unflag"
    );
    let (goal_salt, goal_hash, goal_contract) = goal_credit_fixture(&pool, &wallet).await;
    assert_eq!(
        heard("granted").await.as_deref(),
        Some("granted"),
        "a goal credit granted"
    );
    sqlx::query(
        "UPDATE credits.goal_grants SET claimed_at = timezone('UTC', now()) WHERE salt = $1",
    )
    .bind(&goal_salt)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        heard("claimed").await.as_deref(),
        Some("claimed"),
        "a goal credit claimed"
    );
    sqlx::query(
        "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, credit_value, credit_expires_at, value_wei) \
         VALUES (137, 1, 0, $1, $2, $3, $4, $5, 1, 0, 1)",
    )
    .bind(&goal_contract)
    .bind(format!("0x{}", "cd".repeat(32)))
    .bind(&wallet)
    .bind(&goal_hash)
    .bind(&goal_salt)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        heard("used").await.as_deref(),
        Some("used"),
        "its use on chain, by sender"
    );
    sqlx::query("DELETE FROM credits.authorizations WHERE id = $1")
        .bind(&salt)
        .execute(&pool)
        .await
        .unwrap();
    // The listener holds one of the pool's connections, which closing the pool waits for.
    drop(heard);
    drop(listener);
    db.drop().await;
}

/// A signed request to open `wallet`'s balance stream on `app`: the data
/// stream of its body.
async fn open_balance_stream(
    app: &Router,
    wallet: &Wallet,
) -> (StatusCode, axum::body::BodyDataStream) {
    let path = format!("/credits/users/{}/credits/stream", wallet.address);
    let mut request = Request::builder().uri(&path);
    for (k, v) in signed_headers(wallet, "get", &path).await.iter() {
        request = request.header(k, v);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    (response.status(), response.into_body().into_data_stream())
}

/// A state over `pool` whose balance streams read again every 200 ms.
fn fast_refresh_state(pool: PgPool) -> SharedState {
    let mut state = test_state(pool, StateCfg::default());
    Arc::get_mut(&mut state)
        .expect("an unshared state")
        .balance_changes =
        super::stream::BalanceChanges::with_refresh(std::time::Duration::from_millis(200));
    state
}

/// Season 1's photo goal completed by `wallet` (which must hold a wallet row)
/// and its goal credit of 10 MANA, unclaimed, expiring in eight seconds:
/// `(salt, credit hash, contract)`.
async fn goal_credit_fixture(pool: &PgPool, wallet: &str) -> (String, String, String) {
    sqlx::raw_sql(
        "INSERT INTO credits.seasons (id, name, start_date, end_date, max_mana_wei) \
             VALUES (1, 'Test', timezone('UTC', now()) - interval '1 day', timezone('UTC', now()) + interval '21 days', 1000000000000000000000000); \
         INSERT INTO credits.season_goals (season_id, goal_id, title, thumbnail, total_steps, reward_wei, start_week, end_week) \
             VALUES (1, 'take-photo', 'Take a photo', 'photo.png', 1, 10000000000000000000, 1, 20);",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credits.goal_progress (address, season_id, week_id, goal_id, title, thumbnail, total_steps, reward_wei, completed_steps, completed_at) \
         VALUES ($1, 1, 1, 'take-photo', 'Take a photo', 'photo.png', 1, 10000000000000000000, 1, timezone('UTC', now()))",
    )
    .bind(wallet)
    .execute(pool)
    .await
    .unwrap();
    let (salt, hash, contract) = (
        format!("0x{}", super::handlers::random_32_hex()),
        format!("0x{}", super::handlers::random_32_hex()),
        scratch_wallet().address,
    );
    // Expires in a few seconds: long enough for the claim and the use below.
    sqlx::query(
        "INSERT INTO credits.goal_grants (address, season_id, week_id, goal_id, salt, chain_id, contract, credit_hash, amount_wei, signature, created_at, expires_at) \
         VALUES ($1, 1, 1, 'take-photo', $2, 137, $3, $4, 10000000000000000000, 'sig', timezone('UTC', now()), timezone('UTC', now()) + interval '8 seconds')",
    )
    .bind(wallet)
    .bind(&salt)
    .bind(&contract)
    .bind(&hash)
    .execute(pool)
    .await
    .unwrap();

    (salt, hash, contract)
}

/// What reaches an open stream with no write to the wallet's row: a goal
/// credit claimed, its use on chain, and its expiry, which only the clock
/// changes.
#[tokio::test]
async fn the_balance_stream_follows_goal_credits_their_use_and_their_expiry() {
    let Some(db) = OwnDatabase::create("stream_goals").await else {
        return;
    };
    let pool = db.pool.clone();
    let app = app(fast_refresh_state(pool.clone()));
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (salt, hash, contract) = goal_credit_fixture(&pool, &wallet.address).await;

    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    let wait = std::time::Duration::from_secs(10);
    let first = next_sse_event(&mut body, &mut buffer, wait).await.unwrap();
    assert_eq!(
        first["totalCredits"].as_f64(),
        Some(0.0),
        "an unclaimed goal credit counts nothing: {first}"
    );

    sqlx::query(
        "UPDATE credits.goal_grants SET claimed_at = timezone('UTC', now()) WHERE salt = $1",
    )
    .bind(&salt)
    .execute(&pool)
    .await
    .unwrap();
    let claimed = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the claim");
    assert_eq!(
        claimed["totalCredits"].as_f64(),
        Some(1e19),
        "in wei: {claimed}"
    );

    sqlx::query(
        "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, credit_value, credit_expires_at, value_wei) \
         VALUES (137, 1, 0, $1, $2, $3, $4, $5, 1, 0, 4000000000000000000)",
    )
    .bind(&contract)
    .bind(format!("0x{}", "cd".repeat(32)))
    .bind(&wallet.address)
    .bind(&hash)
    .bind(&salt)
    .execute(&pool)
    .await
    .unwrap();
    let used = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the use on chain");
    assert_eq!(used["totalCredits"].as_f64(), Some(6e18), "{used}");

    let expired = next_sse_event(&mut body, &mut buffer, std::time::Duration::from_secs(20))
        .await
        .expect("the expiry");
    assert_eq!(expired["totalCredits"].as_f64(), Some(0.0), "{expired}");
    db.drop().await;
}

/// The stream's listener holds its own connection: on a request pool of one
/// connection, a balance read still answers while a stream is open and after
/// it closes.
#[tokio::test]
async fn the_balance_streams_listener_leaves_the_request_pool_alone() {
    let Some(scratch) = pool().await else { return };
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(3))
        .connect_with((*scratch.connect_options()).clone())
        .await
        .unwrap();
    let app = app(test_state(one.clone(), StateCfg::default()));
    let wallet = scratch_wallet();
    seed_paid_credits(&scratch, &wallet.address, "10").await;
    let read = format!("/credits/users/{}/credits", wallet.address);

    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    next_sse_event(&mut body, &mut buffer, std::time::Duration::from_secs(10))
        .await
        .expect("the first balance");
    // Long enough for the listener to have connected.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let (status, v) = call(&app, &wallet, "get", &read, &[], None).await;
    assert_eq!(status, StatusCode::OK, "a read with the stream open: {v}");
    drop(body);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let (status, v) = call(&app, &wallet, "get", &read, &[], None).await;
    assert_eq!(status, StatusCode::OK, "a read after it closed: {v}");
    one.close().await;
    cleanup(&scratch, &wallet.address).await;
}

/// A read that fails is retried: the stream sends the balance once the
/// database answers again, with no further write to prompt it.
#[tokio::test]
async fn a_balance_stream_retries_a_failed_read() {
    let Some(db) = OwnDatabase::create("stream_retry").await else {
        return;
    };
    let pool = db.pool.clone();
    let app = app(fast_refresh_state(pool.clone()));
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    let first = next_sse_event(&mut body, &mut buffer, std::time::Duration::from_secs(10))
        .await
        .unwrap();
    // Every read fails while the pledges' table is away.
    sqlx::raw_sql("ALTER TABLE credits.authorizations RENAME TO authorizations_away")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE credits.wallets SET available = available + 5 WHERE address = $1")
        .bind(&wallet.address)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        next_sse_event(
            &mut body,
            &mut buffer,
            std::time::Duration::from_millis(700)
        )
        .await,
        None,
        "nothing to send while the read fails"
    );
    sqlx::raw_sql("ALTER TABLE credits.authorizations_away RENAME TO authorizations")
        .execute(&pool)
        .await
        .unwrap();
    let recovered = next_sse_event(&mut body, &mut buffer, std::time::Duration::from_secs(10))
        .await
        .expect("the retry sends the balance");
    assert_eq!(
        recovered["usd"]["balanceCents"].as_i64().unwrap()
            - first["usd"]["balanceCents"].as_i64().unwrap(),
        50
    );
    db.drop().await;
}

/// The operator bearer the studio tests send.
pub(super) fn admin_bearer() -> HeaderMap {
    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer s3cret".parse().unwrap());
    bearer
}

/// A studio state whose grants may each give up to `grant_max_cents`
/// (`None` refuses them), with room for any day's deposits.
pub(super) fn grant_state(pool: PgPool, grant_max_cents: Option<i64>) -> SharedState {
    grant_state_with(pool, grant_max_cents, None)
}

/// [`grant_state`] with `CREDITS_ADMIN_WRITES_REQUIRE_BOUND_BODY` set to `required`.
pub(super) fn grant_state_bound(
    pool: PgPool,
    grant_max_cents: Option<i64>,
    required: bool,
) -> SharedState {
    test_state(
        pool,
        StateCfg {
            admin_token: Some("s3cret"),
            daily_studio_deposit_limit_cents: Some(i64::MAX / 2),
            studio_grant_max_cents: grant_max_cents,
            require_bound_body: required,
            ..StateCfg::default()
        },
    )
}

/// [`grant_state`] with `eip1654` answering contract wallets.
pub(super) fn grant_state_with(
    pool: PgPool,
    grant_max_cents: Option<i64>,
    eip1654: Option<Arc<dyn crate::auth::eip1654::Eip1654Validator>>,
) -> SharedState {
    test_state(
        pool,
        StateCfg {
            admin_token: Some("s3cret"),
            daily_studio_deposit_limit_cents: Some(i64::MAX / 2),
            studio_grant_max_cents: grant_max_cents,
            eip1654,
            ..StateCfg::default()
        },
    )
}

fn studio_state(pool: PgPool, daily_limit_cents: Option<i64>) -> SharedState {
    test_state(
        pool,
        StateCfg {
            admin_token: Some("s3cret"),
            daily_studio_deposit_limit_cents: daily_limit_cents,
            ..StateCfg::default()
        },
    )
}

/// Creates a studio over the admin route and answers its id.
pub(super) async fn create_test_studio(app: &Router, name: &str) -> String {
    let (status, _, v) = send(
        app,
        "POST",
        "/credits/admin/studios",
        admin_bearer(),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    v["studio"]["id"].as_str().unwrap().to_string()
}

/// A studio's life over the operator routes, with credits-server's codes.
#[tokio::test]
async fn a_studio_is_created_listed_renamed_and_paused() {
    let Some(pool) = pool().await else { return };
    let app = app(studio_state(pool.clone(), None));
    let name = unique("Studio");

    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/studios",
        HeaderMap::new(),
        Some(json!({ "name": name })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "no bearer and no admin wallet, no studio: {v}"
    );

    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/studios",
        admin_bearer(),
        Some(json!({ "name": format!("  {name}  ") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let studio = &v["studio"];
    let id = studio["id"].as_str().unwrap().to_string();
    assert_eq!(studio["name"], name.as_str(), "trimmed");
    assert_eq!(studio["status"], "active");
    assert_eq!(studio["createdBy"], "token:CATALYRST_CREDITS_ADMIN_TOKEN");
    assert_eq!(
        (
            studio["balanceCents"].as_i64(),
            studio["operatorCount"].as_i64()
        ),
        (Some(0), Some(0))
    );
    assert!(
        studio["createdAt"].as_i64().unwrap() > 1_700_000_000_000,
        "epoch milliseconds"
    );

    let (status, _, v) = send(
        &app,
        "POST",
        "/credits/admin/studios",
        admin_bearer(),
        Some(json!({ "name": name.to_uppercase() })),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("STUDIO_NAME_TAKEN")),
        "a name differing only in case: {v}"
    );
    for (body, why) in [
        (json!({ "name": "two\nlines" }), "a line break"),
        (json!({ "name": "zero\u{200B}width" }), "a format character"),
        (json!({}), "no name"),
        (json!([name]), "not an object"),
    ] {
        let (status, _, v) = send(
            &app,
            "POST",
            "/credits/admin/studios",
            admin_bearer(),
            Some(body),
        )
        .await;
        assert_eq!(
            (status, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("INVALID_REQUEST")),
            "{why}: {v}"
        );
    }

    let (status, _, v) = send(&app, "GET", "/credits/admin/studios", admin_bearer(), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(
        v["studios"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == id.as_str()),
        "{v}"
    );

    let path = format!("/credits/admin/studios/{id}");
    let (status, _, v) = send(
        &app,
        "PATCH",
        &path,
        admin_bearer(),
        Some(json!({ "status": "paused", "name": format!("{name} Two") })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        (v["studio"]["status"].as_str(), v["studio"]["name"].as_str()),
        (Some("paused"), Some(format!("{name} Two").as_str()))
    );
    for (body, message) in [
        (json!({}), "Nothing to update"),
        (
            json!({ "status": "closed" }),
            "\"status\" must be \"active\" or \"paused\"",
        ),
        (json!({ "name": null }), "\"name\" is required"),
    ] {
        let (status, _, v) = send(&app, "PATCH", &path, admin_bearer(), Some(body)).await;
        assert_eq!(
            (status, v["error"].as_str(), v["code"].as_str()),
            (
                StatusCode::BAD_REQUEST,
                Some(message),
                Some("INVALID_REQUEST")
            ),
            "{v}"
        );
    }

    let (status, _, v) = send(&app, "GET", &path, admin_bearer(), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["studio"]["status"], "paused");
    assert_eq!(v["page"], json!({ "limit": 50, "offset": 0, "total": 0 }));
    assert_eq!(v["grantLimits"], json!({ "maxGrantCents": null }));

    let unknown = format!("/credits/admin/studios/{}", uuid::Uuid::new_v4());
    let (status, _, v) = send(&app, "GET", &unknown, admin_bearer(), None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("STUDIO_NOT_FOUND")),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "PATCH",
        &unknown,
        admin_bearer(),
        Some(json!({ "status": "active" })),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("STUDIO_NOT_FOUND")),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "GET",
        "/credits/admin/studios/not-a-uuid",
        admin_bearer(),
        None,
    )
    .await;
    assert_eq!(
        (status, v["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Invalid studio id")),
        "{v}"
    );

    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(actions, ["studio.create", "studio.update"]);
    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
}

/// An operator is added once (in any case) and removed once; an unknown
/// studio and an unknown operator are told apart.
#[tokio::test]
async fn a_studio_operator_is_added_once_and_removed_once() {
    let Some(pool) = pool().await else { return };
    let app = app(studio_state(pool.clone(), None));
    let id = create_test_studio(&app, &unique("Operators")).await;
    let wallet = scratch_wallet();
    let operators = format!("/credits/admin/studios/{id}/operators");

    let (status, _, v) = send(
        &app,
        "POST",
        &operators,
        admin_bearer(),
        Some(json!({ "address": wallet.address.to_uppercase().replace("0X", "0x") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    assert_eq!(
        v,
        json!({ "studioId": id, "address": wallet.address, "added": true })
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &operators,
        admin_bearer(),
        Some(json!({ "address": wallet.address })),
    )
    .await;
    assert_eq!(
        (status, v["added"].as_bool()),
        (StatusCode::OK, Some(false)),
        "already an operator: {v}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &operators,
        admin_bearer(),
        Some(json!({ "address": "0x12" })),
    )
    .await;
    assert_eq!(
        (status, v["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("\"address\" must be a wallet address")
        ),
        "{v}"
    );
    let unknown = uuid::Uuid::new_v4();
    let (status, _, v) = send(
        &app,
        "POST",
        &format!("/credits/admin/studios/{unknown}/operators"),
        admin_bearer(),
        Some(json!({ "address": wallet.address })),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("STUDIO_NOT_FOUND")),
        "{v}"
    );

    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/admin/studios/{id}"),
        admin_bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["studio"]["operatorCount"], 1);
    assert_eq!(v["operators"][0]["address"], wallet.address.as_str());
    assert_eq!(
        v["operators"][0]["addedBy"],
        "token:CATALYRST_CREDITS_ADMIN_TOKEN"
    );

    let one = format!("{operators}/{}", wallet.address);
    let (status, _, v) = send(&app, "DELETE", &one, admin_bearer(), None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v,
        json!({ "studioId": id, "address": wallet.address, "removed": true })
    );
    let (status, _, v) = send(&app, "DELETE", &one, admin_bearer(), None).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("OPERATOR_NOT_FOUND")),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "DELETE",
        &format!(
            "/credits/admin/studios/{unknown}/operators/{}",
            wallet.address
        ),
        admin_bearer(),
        None,
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("STUDIO_NOT_FOUND")),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "DELETE",
        &format!("{operators}/nope"),
        admin_bearer(),
        None,
    )
    .await;
    assert_eq!(
        (status, v["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("Invalid wallet address")),
        "{v}"
    );

    let actions: Vec<String> = sqlx::query_scalar(
        "SELECT action FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        actions,
        [
            "studio.create",
            "studio.operator.add",
            "studio.operator.remove"
        ],
        "a no-op is not audited"
    );
    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
}

/// A studio's budget: a deposit, its replay, the day's ceiling over every
/// studio, an adjustment either way never below zero, and new budget refused
/// while no ceiling is set. Its own database: the ceiling sums every studio.
#[tokio::test]
async fn a_studio_budget_stays_within_its_balance_and_the_days_ceiling() {
    let Some(db) = OwnDatabase::create("studio_budget").await else {
        return;
    };
    clear_of_utc_midnight(&db.pool).await;
    // $12.00 of new budget a day.
    let unset = app(studio_state(db.pool.clone(), None));
    let app = app(studio_state(db.pool.clone(), Some(1200)));
    let id = create_test_studio(&app, "Acme").await;
    let other = create_test_studio(&app, "Other").await;
    let budget = format!("/credits/admin/studios/{id}/budget");
    let change = |kind: &str, credits: i64, note: Option<&str>, key: &str| json!({ "kind": kind, "credits": credits, "note": note, "idempotencyKey": key });

    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 100, None, "deposit-0001")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let first = v["entryId"].as_str().unwrap().to_string();
    assert_eq!(
        v,
        json!({ "entryId": first, "studioId": id, "kind": "deposit", "usdCents": 1000, "balanceCents": 1000, "replayed": false })
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 100, None, "deposit-0001")),
    )
    .await;
    assert_eq!(
        (status, v["entryId"].as_str(), v["replayed"].as_bool()),
        (StatusCode::OK, Some(first.as_str()), Some(true)),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 101, None, "deposit-0001")),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("IDEMPOTENCY_KEY_REUSED")),
        "{v}"
    );

    // The ceiling counts every studio's new budget.
    let (status, _, v) = send(
        &app,
        "POST",
        &format!("/credits/admin/studios/{other}/budget"),
        admin_bearer(),
        Some(change("deposit", 30, None, "deposit-0002")),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "DAILY_DEPOSIT_LIMIT_EXCEEDED");
    assert_eq!(
        v["error"],
        "Daily studio deposit limit exceeded: $10.00 already added today, $3.00 requested, limit $12.00"
    );

    for (body, message) in [
        (
            change("deposit", -5, None, "deposit-0003"),
            "A deposit must be positive; use an adjustment to take budget away",
        ),
        (
            change("adjustment", -50, None, "adjust-0001"),
            "An adjustment needs a \"note\" saying why",
        ),
        (
            change("adjustment", -50, Some("  "), "adjust-0001"),
            "An adjustment needs a \"note\" saying why",
        ),
        (
            change("refund", 5, None, "refund-0001"),
            "\"kind\" must be \"deposit\" or \"adjustment\"",
        ),
    ] {
        let (status, _, v) = send(&app, "POST", &budget, admin_bearer(), Some(body)).await;
        assert_eq!(
            (status, v["error"].as_str()),
            (StatusCode::BAD_REQUEST, Some(message)),
            "{v}"
        );
    }
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 5, None, "short")),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("INVALID_REQUEST")),
        "a short key: {v}"
    );

    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("adjustment", -50, Some("overpaid"), "adjust-0001")),
    )
    .await;
    assert_eq!(
        (status, v["balanceCents"].as_i64()),
        (StatusCode::CREATED, Some(500)),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("adjustment", -60, Some("too far"), "adjust-0002")),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("STUDIO_BUDGET_EXCEEDED")),
        "{v}"
    );
    // An upward adjustment is new budget: exactly up to the ceiling.
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("adjustment", 20, Some("bonus"), "adjust-0003")),
    )
    .await;
    assert_eq!(
        (status, v["balanceCents"].as_i64()),
        (StatusCode::CREATED, Some(700)),
        "{v}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 1, None, "deposit-0004")),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "the day is spent: {v}"
    );

    let (status, _, v) = send(
        &app,
        "GET",
        &format!("/credits/admin/studios/{id}?limit=2"),
        admin_bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["page"], json!({ "limit": 2, "offset": 0, "total": 3 }));
    let entries = v["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| (e["kind"].as_str().unwrap(), e["usdCents"].as_i64().unwrap()))
            .collect::<Vec<_>>(),
        [("adjustment", 200), ("adjustment", -500)],
        "newest first"
    );
    assert_eq!(entries[1]["note"], "overpaid");
    assert_eq!(
        (
            entries[0]["creditId"].clone(),
            entries[0]["recipient"].clone()
        ),
        (Value::Null, Value::Null)
    );
    let studio = &v["studio"];
    assert_eq!(
        (
            studio["balanceCents"].as_i64(),
            studio["depositedCents"].as_i64(),
            studio["grantedCents"].as_i64(),
            studio["grantCount"].as_i64()
        ),
        (Some(700), Some(1000), Some(0), Some(0))
    );

    // Without a ceiling new budget is refused; a replay and a reduction are not.
    let (status, _, v) = send(
        &unset,
        "POST",
        &format!("/credits/admin/studios/{other}/budget"),
        admin_bearer(),
        Some(change("deposit", 1, None, "deposit-0005")),
    )
    .await;
    assert_eq!(
        (status, v["code"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("DEPOSITS_NOT_CONFIGURED")
        ),
        "{v}"
    );
    let (status, _, v) = send(
        &unset,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("deposit", 100, None, "deposit-0001")),
    )
    .await;
    assert_eq!(
        (status, v["replayed"].as_bool(), v["balanceCents"].as_i64()),
        (StatusCode::OK, Some(true), Some(700)),
        "{v}"
    );
    let (status, _, v) = send(
        &unset,
        "POST",
        &budget,
        admin_bearer(),
        Some(change("adjustment", -10, Some("fee"), "adjust-0004")),
    )
    .await;
    assert_eq!(
        (status, v["balanceCents"].as_i64()),
        (StatusCode::CREATED, Some(600)),
        "{v}"
    );

    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM ops.admin_audit WHERE domain = 'credits' AND action = 'studio.budget' AND target = $1")
        .bind(&id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        audited, 4,
        "one row per written entry, none for a replay or a refusal"
    );
    db.drop().await;
}

/// Waits out the database clock's last two minutes of a UTC day, so a test
/// of the day's deposit ceiling runs within one day.
async fn clear_of_utc_midnight(pool: &PgPool) {
    let left: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM date_trunc('day', timezone('UTC', clock_timestamp())) \
             + interval '1 day' - timezone('UTC', clock_timestamp()))::float8",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    if left < 120.0 {
        tokio::time::sleep(std::time::Duration::from_secs_f64(left + 1.0)).await;
    }
}

/// Two deposits that each fit the day's ceiling but not together: the
/// deposits lock lets exactly one through, across studios, round after round,
/// even with every connection defaulting to REPEATABLE READ (the budget
/// transaction pins its own level; inherited, a waiter's snapshot would
/// predate the deposit it waited for).
#[tokio::test]
async fn concurrent_studio_deposits_never_pass_the_days_ceiling_together() {
    let Some(db) = OwnDatabase::create("studio_ceiling").await else {
        return;
    };
    clear_of_utc_midnight(&db.pool).await;
    sqlx::raw_sql(
        "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET default_transaction_isolation = %L', \
         current_database(), 'repeatable read'); END $$",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with((*db.pool.connect_options()).clone())
        .await
        .unwrap();
    let level: String = sqlx::query_scalar("SHOW transaction_isolation")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(level, "repeatable read");
    let setup = app(studio_state(pool.clone(), Some(1_000_000)));
    let a = create_test_studio(&setup, "A").await;
    let b = create_test_studio(&setup, "B").await;
    for round in 0..5_i64 {
        // Room for one more 600-cent deposit this round, not two.
        let app = app(studio_state(pool.clone(), Some(600 * round + 1000)));
        let deposit = |studio: &str, key: String| {
            let app = app.clone();
            let path = format!("/credits/admin/studios/{studio}/budget");
            let body = json!({ "kind": "deposit", "credits": 60, "idempotencyKey": key });
            async move { send(&app, "POST", &path, admin_bearer(), Some(body)).await }
        };
        let ((sa, _, va), (sb, _, vb)) = tokio::join!(
            deposit(&a, format!("race-a-{round:04}")),
            deposit(&b, format!("race-b-{round:04}"))
        );
        let mut statuses = [sa, sb];
        statuses.sort();
        assert_eq!(
            statuses,
            [StatusCode::CREATED, StatusCode::TOO_MANY_REQUESTS],
            "round {round}: {va} {vb}"
        );
    }
    let inflow: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(usd_cents), 0)::bigint FROM credits.studio_budget_entries",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inflow, 5 * 600);
    pool.close().await;
    db.drop().await;
}

/// A studio's page reads one snapshot: while deposits commit, its balance,
/// its entries and their total always agree.
#[tokio::test]
async fn a_studio_page_agrees_with_itself_while_deposits_commit() {
    let Some(db) = OwnDatabase::create("studio_page").await else {
        return;
    };
    let state = studio_state(db.pool.clone(), Some(1_000_000));
    let id = create_test_studio(&app(state.clone()), "Page").await;
    let writer = {
        let state = state.clone();
        let id = id.clone();
        tokio::spawn(async move {
            for n in 0..40 {
                state
                    .credits
                    .record_studio_budget_change(super::studios::BudgetChangeRequest {
                        studio_id: &id,
                        kind: "deposit",
                        usd_cents: 10,
                        note: None,
                        idempotency_key: &format!("page-{n:04}"),
                        daily_deposit_limit_cents: Some(1_000_000),
                        actor: "token:test",
                    })
                    .await
                    .unwrap();
            }
        })
    };
    let mut reads = 0;
    while reads == 0 || !writer.is_finished() {
        let page = state
            .credits
            .studio_detail(&id, 200, 0)
            .await
            .unwrap()
            .unwrap();
        let sum: i64 = page.entries.iter().map(|e| e.usd_cents).sum();
        assert_eq!(
            (
                page.studio.balance_cents,
                page.studio.deposited_cents,
                page.total
            ),
            (sum, sum, page.entries.len() as i64),
            "read {reads}"
        );
        reads += 1;
    }
    writer.await.unwrap();
    let page = state
        .credits
        .studio_detail(&id, 200, 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((page.studio.balance_cents, page.total), (400, 40));
    db.drop().await;
}

/// The ops dashboard's wallets, as credits-server's read and read-write
/// admins: a write admin's signed change names its address as the actor, and
/// it reads too; a read admin reads but changes nothing; a signature binds
/// its method; anyone else gets the gate's 401. The bearer keeps working.
#[tokio::test]
async fn studio_admins_sign_with_their_wallets() {
    let Some(pool) = pool().await else { return };
    let writer = scratch_wallet();
    let reader = scratch_wallet();
    let stranger = scratch_wallet();
    let settings = Settings::parse(RawSettings {
        writes_enabled: true,
        usage_chain_id: super::usage::CHAIN_POLYGON,
        checkout_fulfillment_mode: "secondary".into(),
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        admin_token: Some("s3cret".into()),
        read_admin_addresses: reader.address.clone(),
        write_admin_addresses: format!(" {} ,", writer.address.to_uppercase().replace("0X", "0x")),
        ..RawSettings::default()
    })
    .unwrap();
    let state: SharedState = Arc::new(State::with_sources(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Arc::new(FakeMarket::default()),
        Arc::new(MockPayments::default()),
        None,
    ));
    let app = app(state.clone());
    let canonical = Router::new().nest("/shop-api", super::shop_router(state));

    let (status, v) = call(
        &app,
        &writer,
        "post",
        "/credits/admin/studios",
        &[],
        Some(json!({ "name": unique("Signed") })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let id = v["studio"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        v["studio"]["createdBy"],
        writer.address.as_str(),
        "the signer is the actor"
    );
    let path = format!("/credits/admin/studios/{id}");

    let (status, v) = call(&app, &reader, "get", &path, &[], None).await;
    assert_eq!(status, StatusCode::OK, "a read admin reads: {v}");
    let (status, v) = call(
        &canonical,
        &writer,
        "get",
        &format!("/shop-api/admin/studios/{id}"),
        &[],
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a write admin reads, on the canonical path too: {v}"
    );
    let (status, v) = call(
        &app,
        &reader,
        "patch",
        &path,
        &[],
        Some(json!({ "status": "paused" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a read admin changes nothing: {v}"
    );
    let (status, v) = call(&app, &stranger, "get", "/credits/admin/studios", &[], None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    let (status, _, v) = send(
        &app,
        "PATCH",
        &path,
        signed_headers(&writer, "get", &path).await,
        Some(json!({ "status": "paused" })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a signature binds its method: {v}"
    );

    let operator = scratch_wallet();
    let (status, v) = call(
        &app,
        &writer,
        "post",
        &format!("{path}/operators"),
        &[],
        Some(json!({ "address": operator.address })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let mut bearer = HeaderMap::new();
    bearer.insert(header::AUTHORIZATION, "Bearer s3cret".parse().unwrap());
    let (status, _, v) = send(
        &app,
        "PATCH",
        &path,
        bearer,
        Some(json!({ "status": "paused" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "the bearer still works: {v}");

    let actors: Vec<(String, String)> = sqlx::query_as(
        "SELECT action, actor FROM ops.admin_audit WHERE domain = 'credits' AND target = $1 ORDER BY id",
    )
    .bind(&id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        actors,
        [
            ("studio.create".to_string(), writer.address.clone()),
            ("studio.operator.add".to_string(), writer.address.clone()),
            (
                "studio.update".to_string(),
                "token:CATALYRST_CREDITS_ADMIN_TOKEN".to_string()
            ),
        ]
    );
    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
}

#[test]
fn a_bad_write_admin_address_fails_startup() {
    let err = Settings::parse(RawSettings {
        write_admin_addresses: "0x12".to_string(),
        ..RawSettings::default()
    })
    .err()
    .expect("refused");
    assert!(
        err.to_string().contains("CREDITS_WRITE_ADMIN_ADDRESSES"),
        "{err}"
    );
}

/// A shared cache within its acceptance TTL after a contract wallet's owner
/// was removed: the cached answer still accepts; the contract itself (the
/// fresh path) refuses.
pub(super) struct RevokedContract;

/// The contract asked directly: it refuses.
struct ContractRefuses;

#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for RevokedContract {
    fn fresh_validator(&self) -> Option<&dyn crate::auth::eip1654::Eip1654Validator> {
        Some(&ContractRefuses)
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

#[async_trait::async_trait]
impl crate::auth::eip1654::Eip1654Validator for ContractRefuses {
    fn fresh_validator(&self) -> Option<&dyn crate::auth::eip1654::Eip1654Validator> {
        Some(self)
    }

    async fn validate_signature(
        &self,
        _contract_address: &str,
        _hash: &[u8],
        _signature: &[u8],
    ) -> Result<bool, crate::auth::AuthError> {
        Ok(false)
    }
}

/// A contract wallet's chain for `method path`: SIGNER (the contract), its
/// EIP-1654 ephemeral delegation, and the request payload the ephemeral key
/// signs.
pub(super) async fn contract_wallet_headers(contract: &str, method: &str, path: &str) -> HeaderMap {
    let ephemeral = PrivateKeySigner::random();
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let expiration =
        (chrono::Utc::now() + chrono::Duration::hours(1)).format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let payload = build_payload_v6(method, path, &timestamp, "{}");
    let signature = ephemeral
        .sign_message(payload.as_bytes())
        .await
        .unwrap()
        .to_string();
    let links = [
        json!({ "type": "SIGNER", "payload": contract, "signature": "" }),
        json!({ "type": "ECDSA_EIP_1654_EPHEMERAL",
            "payload": format!("Decentraland Login\nEphemeral address: {:#x}\nExpiration: {expiration}", ephemeral.address()),
            "signature": format!("0x{}", "11".repeat(65)) }),
        json!({ "type": "ECDSA_SIGNED_ENTITY", "payload": payload, "signature": signature }),
    ];
    let mut headers = HeaderMap::new();
    for (index, link) in links.iter().enumerate() {
        headers.insert(
            axum::http::HeaderName::try_from(format!("x-identity-auth-chain-{index}")).unwrap(),
            link.to_string().parse().unwrap(),
        );
    }
    headers.insert("x-identity-timestamp", timestamp.parse().unwrap());
    headers.insert("x-identity-metadata", "{}".parse().unwrap());
    headers
}

/// A studio change asks the contract itself, so a contract wallet whose owner
/// was removed stops changing studios at once while a read keeps the cached
/// answer. The proxy's `x-original-path` counts only when it is the route
/// (the credits host signs credits-server's own path); a signature over
/// another path that merely ends with it opens nothing, on either mount.
#[tokio::test]
async fn studio_admin_writes_ask_the_contract_and_bind_their_route() {
    let Some(pool) = pool().await else { return };
    let contract = format!("0x{:0>40}", "c0de5");
    let wallet = scratch_wallet();
    let settings = Settings::parse(RawSettings {
        writes_enabled: true,
        usage_chain_id: super::usage::CHAIN_POLYGON,
        checkout_fulfillment_mode: "secondary".into(),
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        write_admin_addresses: format!("{contract},{}", wallet.address),
        ..RawSettings::default()
    })
    .unwrap();
    let state: SharedState = Arc::new(State::with_sources(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Arc::new(FakeMarket::default()),
        Arc::new(MockPayments::default()),
        Some(Arc::new(RevokedContract)),
    ));
    let app = app(state.clone());
    let canonical = Router::new().nest("/shop-api", super::shop_router(state));
    let list = "/credits/admin/studios";

    let (status, _, v) = send(
        &app,
        "GET",
        list,
        contract_wallet_headers(&contract, "get", list).await,
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a read keeps the cached answer: {v}"
    );
    let (status, _, v) = send(
        &app,
        "POST",
        list,
        contract_wallet_headers(&contract, "post", list).await,
        Some(json!({ "name": unique("Revoked") })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a write asks the contract: {v}"
    );

    let mut proxied = signed_headers(&wallet, "post", "/admin/studios").await;
    proxied.insert("x-original-path", "/admin/studios".parse().unwrap());
    let (status, _, v) = send(
        &app,
        "POST",
        list,
        proxied,
        Some(json!({ "name": unique("Proxied") })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "the credits host's own path: {v}"
    );
    let id = v["studio"]["id"].as_str().unwrap().to_string();

    for (router, path) in [(&app, list), (&canonical, "/shop-api/admin/studios")] {
        let mut foreign = signed_headers(&wallet, "post", "/elsewhere/admin/studios").await;
        foreign.insert(
            "x-original-path",
            "/elsewhere/admin/studios".parse().unwrap(),
        );
        let (status, _, v) = send(
            router,
            "POST",
            path,
            foreign,
            Some(json!({ "name": unique("Foreign") })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {v}");
    }

    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
}

/// A wallet's studio write may commit to its body: the signed `bodySha256`
/// must be the SHA-256 of the exact bytes sent, or the write is refused before
/// anything is written. With `CREDITS_ADMIN_WRITES_REQUIRE_BOUND_BODY` a write
/// that signs no hash is refused too; off, it is accepted as credits-server
/// accepted it. The bearer signs nothing and is unaffected.
#[tokio::test]
async fn a_wallet_studio_write_is_bound_to_its_body() {
    let Some(pool) = pool().await else { return };
    let writer = scratch_wallet();
    let state_requiring = |required: bool| -> SharedState {
        let settings = Settings::parse(RawSettings {
            writes_enabled: true,
            usage_chain_id: super::usage::CHAIN_POLYGON,
            checkout_fulfillment_mode: "secondary".into(),
            marketplace_markup_bps: 0,
            mana_price_max_staleness_secs: 3600,
            admin_token: Some("s3cret".into()),
            write_admin_addresses: writer.address.clone(),
            admin_writes_require_bound_body: required,
            ..RawSettings::default()
        })
        .unwrap();
        Arc::new(State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(FakeMarket::default()),
            Arc::new(MockPayments::default()),
            None,
        ))
    };
    let path = "/credits/admin/studios";
    let sha = |body: &Value| {
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
            body.to_string().as_bytes(),
        ))
    };
    let bound = |hash: String| -> &'static str {
        Box::leak(json!({ "bodySha256": hash }).to_string().into_boxed_str())
    };
    let created = |v: &Value| v["studio"]["id"].as_str().map(str::to_string);
    let mut ids = Vec::new();

    for required in [true, false] {
        let app = app(state_requiring(required));
        let body = json!({ "name": unique("Bound") });
        let headers = signed_headers_with(&writer, "post", path, bound(sha(&body))).await;
        let (status, _, v) = send(&app, "POST", path, headers, Some(body)).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "a body matching its signed hash (required: {required}): {v}"
        );
        ids.extend(created(&v));

        let signed_for = json!({ "name": unique("Signed") });
        let swapped_name = unique("Swapped");
        let headers = signed_headers_with(&writer, "post", path, bound(sha(&signed_for))).await;
        let (status, _, v) = send(
            &app,
            "POST",
            path,
            headers,
            Some(json!({ "name": swapped_name })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "another body than the one signed (required: {required}): {v}"
        );
        let written: i64 =
            sqlx::query_scalar("SELECT count(*) FROM credits.studios WHERE name = $1")
                .bind(&swapped_name)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(written, 0, "refused before anything is written");

        let unbound = json!({ "name": unique("Unbound") });
        let headers = signed_headers(&writer, "post", path).await;
        let (status, _, v) = send(&app, "POST", path, headers, Some(unbound)).await;
        let expected = if required {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::CREATED
        };
        assert_eq!(
            status, expected,
            "a write that signs no hash (required: {required}): {v}"
        );
        ids.extend(created(&v));

        let (status, _, v) = send(
            &app,
            "POST",
            path,
            admin_bearer(),
            Some(json!({ "name": unique("Bearer") })),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "the bearer signs nothing (required: {required}): {v}"
        );
        ids.extend(created(&v));
    }
    for id in ids {
        sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
    }
}

/// [`signed_headers_with`] over the legacy payload (everything folded to
/// lowercase), signing `signed` and sending `sent` as the metadata: two
/// spellings the legacy signature treats as the same.
async fn legacy_signed_headers(
    w: &Wallet,
    method: &str,
    path: &str,
    signed: &str,
    sent: &'static str,
) -> HeaderMap {
    let timestamp = chrono::Utc::now().timestamp_millis().to_string();
    let payload =
        crate::shared::signed_fetch::build_legacy_payload(method, path, &timestamp, signed);
    let signature = w
        .signer
        .sign_message(payload.as_bytes())
        .await
        .unwrap()
        .to_string();
    let chain = [
        AuthLink {
            link_type: AuthLinkType::SIGNER,
            payload: w.address.clone(),
            signature: None,
        },
        AuthLink {
            link_type: AuthLinkType::EcdsaSignedEntity,
            payload,
            signature: Some(signature),
        },
    ];
    let mut headers = HeaderMap::new();
    headers.insert(
        AUTH_TIMESTAMP_HEADER,
        HeaderValue::from_str(&timestamp).unwrap(),
    );
    headers.insert(AUTH_METADATA_HEADER, HeaderValue::from_static(sent));
    for (i, link) in chain.iter().enumerate() {
        headers.insert(
            axum::http::HeaderName::from_bytes(format!("{AUTH_CHAIN_HEADER_PREFIX}{i}").as_bytes())
                .unwrap(),
            HeaderValue::from_str(&serde_json::to_string(link).unwrap()).unwrap(),
        );
    }
    headers
}

/// A signed body hash holds in either signature format and in any casing of
/// its key, while the unbound compatibility branch is on: a legacy signature
/// over `bodySha256` sent as `BODYSHA256` with another body is refused, as is
/// a metadata that spells the key twice, with nothing written; a DELETE's
/// signed hash commits to the bytes it sends, so the operator stays.
#[tokio::test]
async fn a_studio_write_keeps_its_body_binding_in_every_spelling() {
    let Some(pool) = pool().await else { return };
    let writer = scratch_wallet();
    let settings = Settings::parse(RawSettings {
        writes_enabled: true,
        usage_chain_id: super::usage::CHAIN_POLYGON,
        checkout_fulfillment_mode: "secondary".into(),
        marketplace_markup_bps: 0,
        mana_price_max_staleness_secs: 3600,
        admin_token: Some("s3cret".into()),
        write_admin_addresses: writer.address.clone(),
        admin_writes_require_bound_body: false,
        ..RawSettings::default()
    })
    .unwrap();
    let app = app(Arc::new(State::with_sources(
        pool.clone(),
        Outbound::for_tests(),
        settings,
        Arc::new(FakeMarket::default()),
        Arc::new(MockPayments::default()),
        None,
    )));
    let path = "/credits/admin/studios";
    let sha = |bytes: &[u8]| hex::encode(<sha2::Sha256 as sha2::Digest>::digest(bytes));
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let written = async |name: &str| -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM credits.studios WHERE name = $1")
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let signed_for = json!({ "name": unique("Signed") });
    let hash = sha(signed_for.to_string().as_bytes());

    // Legacy, the key recased in the header: another body is refused.
    let swapped = unique("Swapped");
    let signed = json!({ "bodySha256": hash }).to_string();
    let sent = leak(json!({ "BODYSHA256": hash }).to_string());
    let headers = legacy_signed_headers(&writer, "post", path, &signed, sent).await;
    let (status, _, v) = send(
        &app,
        "POST",
        path,
        headers,
        Some(json!({ "name": swapped })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "a recased key still binds: {v}"
    );
    assert_eq!(written(&swapped).await, 0);
    // Legacy, the key as signed: another body is refused, the signed one written.
    let sent = leak(signed.clone());
    let headers = legacy_signed_headers(&writer, "post", path, &signed, sent).await;
    let (status, _, v) = send(
        &app,
        "POST",
        path,
        headers,
        Some(json!({ "name": swapped })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    let headers = legacy_signed_headers(&writer, "post", path, &signed, sent).await;
    let (status, _, v) = send(&app, "POST", path, headers, Some(signed_for.clone())).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "the signed body, legacy format: {v}"
    );
    let id = v["studio"]["id"].as_str().unwrap().to_string();
    // Two spellings of the key: refused, whatever they hold.
    let both = leak(json!({ "bodySha256": hash, "BodySha256": hash }).to_string());
    let headers = signed_headers_with(&writer, "post", path, both).await;
    let (status, _, v) = send(
        &app,
        "POST",
        path,
        headers,
        Some(json!({ "name": swapped })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "an ambiguous key: {v}");
    assert_eq!(written(&swapped).await, 0);

    // A DELETE signed for an empty body but sending one keeps its operator.
    let operator = scratch_wallet().address;
    let operators = format!("/credits/admin/studios/{id}/operators");
    let (status, _, v) = send(
        &app,
        "POST",
        &operators,
        admin_bearer(),
        Some(json!({ "address": operator })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{v}");
    let one = format!("{operators}/{operator}");
    let empty = leak(json!({ "bodySha256": sha(b"") }).to_string());
    let headers = signed_headers_with(&writer, "delete", &one, empty).await;
    let (status, _, v) = send(
        &app,
        "DELETE",
        &one,
        headers,
        Some(json!({ "anything": 1 })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "the bytes sent are what the hash binds: {v}"
    );
    let still: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.studio_operators WHERE studio_id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(still, 1, "the operator stays");
    let headers = signed_headers_with(&writer, "delete", &one, empty).await;
    let (status, _, v) = send(&app, "DELETE", &one, headers, None).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "an empty DELETE matching its hash: {v}"
    );

    sqlx::query("DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM credits.studios WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
}

/// A paid pack is reported once, after the webhook's commit, with what the
/// buyer paid and got (`stripe_credit_granted`, credits-server's payload): a
/// mismatched charge, a redelivery and the purchase's other settled event
/// report nothing.
#[tokio::test]
async fn a_granted_pack_is_reported_once() {
    let Some(pool) = pool().await else { return };
    let mut captured = super::events::capture::events();
    let state = test_state(
        pool.clone(),
        StateCfg {
            stripe_webhook_secret: Some(WEBHOOK_SECRET),
            revenue_events: Some(captured.events.clone()),
            ..StateCfg::default()
        },
    );
    let app = app(state.clone());
    let wallet = scratch_wallet();
    let pack = PackRow {
        sku: "events-pack".into(),
        title: "Events".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    let (order_id, session, payment_intent) = (unique("ord"), unique("cs"), unique("pi"));
    state
        .credits
        .insert_pending_order(
            &order_id,
            &wallet.address,
            &pack.order(3).unwrap(),
            &session,
        )
        .await
        .unwrap();
    let session_event = |id: &str, amount: i64| {
        json!({ "id": id, "type": "checkout.session.completed", "data": { "object": {
            "id": session, "payment_status": "paid", "amount_total": amount, "currency": "usd",
            "payment_intent": payment_intent, "metadata": { "orderId": order_id } } } })
        .to_string()
    };
    let quiet = std::time::Duration::from_millis(400);

    deliver(&app, &session_event(&unique("evt"), 500)).await;
    assert_eq!(
        captured.next(quiet).await,
        None,
        "a mismatched charge grants and reports nothing"
    );

    let paid = session_event(&unique("evt"), 1500);
    let (_, out) = deliver(&app, &paid).await;
    assert_eq!(out["detail"], "processed");
    let posted = captured
        .next(std::time::Duration::from_secs(5))
        .await
        .expect("the grant is reported");
    assert_eq!(posted["event"], "stripe_credit_granted");
    let mut body = posted["body"].clone();
    body.as_object_mut().unwrap().remove("env");
    assert_eq!(
        body,
        json!({ "orderId": order_id, "userAddress": wallet.address, "amount": 150, "chargedCents": 1500,
                "packId": "events-pack", "quantity": 3, "usdTopUpId": null })
    );

    let (_, out) = deliver(&app, &paid).await;
    assert_eq!(out["detail"], "already processed");
    let intent =
        json!({ "id": unique("evt"), "type": "payment_intent.succeeded", "data": { "object": {
        "id": payment_intent, "amount": 1500, "currency": "usd" } } })
        .to_string();
    deliver(&app, &intent).await;
    assert_eq!(
        captured.next(quiet).await,
        None,
        "the purchase is reported once"
    );
    cleanup(&pool, &wallet.address).await;
}

/// A credit's first settlement is reported once, after its commit
/// (`usd_purchase_settled`, credits-server's payload): the charge, the MANA
/// that moved, the transaction and whether the backstop recovered a
/// released credit. A later use of the same credit reports nothing.
#[tokio::test]
async fn a_settled_purchase_is_reported_once() {
    let Some(db) = OwnDatabase::create("settled_once").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut captured = super::events::capture::events();
    let credits = Credits::new(pool.clone());
    credits.attach_revenue_events(captured.events.clone());
    let buyer = scratch_wallet();
    seed_paid_credits(&pool, &buyer.address, "100").await;
    let contract = scratch_wallet().address;
    let (live, released) = (
        format!("0x{}", super::handlers::random_32_hex()),
        format!("0x{}", super::handlers::random_32_hex()),
    );
    authorization_fixture(&pool, &live, &buyer.address, 700, "authorized", 0, 0).await;
    authorization_fixture(&pool, &released, &buyer.address, 200, "released", 0, 0).await;
    let tx_hash = |n: u8| format!("0x{}", format!("{n:02x}").repeat(32));
    for (block, salt, wei) in [
        (1_i64, &live, "1000000000000000000"),
        (2, &released, "2000000000000000000"),
        (3, &live, "5"),
    ] {
        sqlx::query(
            "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
                 credit_value, credit_expires_at, value_wei) \
             VALUES (137, $1, 0, $2, $3, $4, $5, $5, 1, 0, $6::numeric)",
        )
        .bind(block)
        .bind(&contract)
        .bind(tx_hash(block as u8))
        .bind(&buyer.address)
        .bind(salt)
        .bind(wei)
        .execute(&pool)
        .await
        .unwrap();
    }
    let diffs = super::settlement::settle(&credits, 137, &contract, -1, 10)
        .await
        .unwrap();
    assert_eq!(diffs.iter().filter(|d| d.consumed).count(), 3, "{diffs:?}");

    let mut reported = Vec::new();
    while let Some(posted) = captured.next(std::time::Duration::from_secs(5)).await {
        assert_eq!(posted["event"], "usd_purchase_settled");
        let mut body = posted["body"].clone();
        body.as_object_mut().unwrap().remove("env");
        reported.push(body);
        if reported.len() == 2 {
            break;
        }
    }
    reported.sort_by_key(|b| b["usdCents"].as_i64());
    assert_eq!(
        reported,
        [
            json!({ "salt": released, "userAddress": buyer.address, "usdCents": 200,
                    "manaSettledWei": "2000000000000000000", "tradeId": null, "txHash": tx_hash(2), "recovered": true }),
            json!({ "salt": live, "userAddress": buyer.address, "usdCents": 700,
                    "manaSettledWei": "1000000000000000000", "tradeId": null, "txHash": tx_hash(1), "recovered": false }),
        ]
    );
    assert_eq!(
        captured.next(std::time::Duration::from_millis(400)).await,
        None,
        "a remainder is not a new purchase"
    );
    db.drop().await;
}

/// Each balance frame is one snapshot: while pledges are committed, the
/// spendable balance and the hold always add up to the wallet's funds.
#[tokio::test]
async fn a_balance_frame_is_one_snapshot_while_pledges_commit() {
    let Some(db) = OwnDatabase::create("stream_snapshot").await else {
        return;
    };
    let pool = db.pool.clone();
    let state = test_state(pool.clone(), StateCfg::default());
    let wallet = scratch_wallet().address;
    seed_paid_credits(&pool, &wallet, "1000").await;
    let writer = {
        let pool = pool.clone();
        let wallet = wallet.clone();
        tokio::spawn(async move {
            for _ in 0..60 {
                let salt = format!("0x{}", super::handlers::random_32_hex());
                authorization_fixture(&pool, &salt, &wallet, 10, "authorized", 0, 0).await;
            }
        })
    };
    let mut frames = 0;
    while frames == 0 || !writer.is_finished() {
        let body = super::handlers::users::user_credits_body(&state, &wallet, None)
            .await
            .unwrap();
        let held = body.usd.held.as_ref().map_or(0, |h| h.cents);
        assert_eq!(body.usd.balance_cents + held, 10_000, "frame {frames}");
        frames += 1;
    }
    writer.await.unwrap();
    db.drop().await;
}

/// A wallet holds at most its share of open streams: past it, 429 with
/// `Retry-After`; a closed stream gives its slot back.
#[tokio::test]
async fn a_wallets_open_balance_streams_are_capped() {
    let Some(pool) = pool().await else { return };
    let mut state = test_state(pool.clone(), StateCfg::default());
    Arc::get_mut(&mut state)
        .expect("an unshared state")
        .balance_changes =
        super::stream::BalanceChanges::with_limits(super::stream::REFRESH, 1, 100);
    let app = app(state);
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (status, first) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let path = format!("/credits/users/{}/credits/stream", wallet.address);
    let (status, headers, v) = send(
        &app,
        "GET",
        &path,
        signed_headers(&wallet, "get", &path).await,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(
        v,
        json!({ "error": "Too many open balance streams for this wallet" })
    );
    assert!(headers.get(header::RETRY_AFTER).is_some());
    drop(first);
    let (status, _) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK, "the closed stream's slot is free");
    cleanup(&pool, &wallet.address).await;
}

/// A new stream's first balance read waits for a read permit like every
/// other, so a burst of (re)connections queues there, not in the pool.
#[tokio::test]
async fn an_opening_balance_stream_waits_for_a_read_permit() {
    let Some(pool) = pool().await else { return };
    let state = test_state(pool.clone(), StateCfg::default());
    let app = app(state.clone());
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let address = wallet.address.clone();
    let held = state.balance_changes.hold_reads();
    let opening = tokio::spawn(async move { open_balance_stream(&app, &wallet).await.0 });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(
        !opening.is_finished(),
        "it waits for a permit before its first read"
    );
    drop(held);
    let status = tokio::time::timeout(std::time::Duration::from_secs(10), opening)
        .await
        .expect("it opens once a permit is free")
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    cleanup(&pool, &address).await;
}

/// A TCP proxy to `target` that can stall the connections it holds: their
/// sockets stay open and nothing passes either way, while connections opened
/// afterwards pass, until [`StallProxy::resume`] lets them pass again or
/// [`StallProxy::release`] closes them. It can also stall the next connection
/// for good (until released) as soon as its client sends `LISTEN`, so the
/// server's acknowledgement never arrives.
struct StallProxy {
    port: u16,
    stall: Arc<tokio::sync::watch::Sender<u64>>,
    resume: Arc<tokio::sync::watch::Sender<u64>>,
    release: Arc<tokio::sync::watch::Sender<u64>>,
    hold_next_listen: Arc<std::sync::atomic::AtomicBool>,
    accepted: Arc<AtomicUsize>,
    open: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
}

/// One connection the proxy holds, counted while it lives.
struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl StallProxy {
    async fn start(target: String) -> Self {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let signal = || Arc::new(tokio::sync::watch::channel(0_u64).0);
        let proxy = Self {
            port,
            stall: signal(),
            resume: signal(),
            release: signal(),
            hold_next_listen: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            accepted: Arc::new(AtomicUsize::new(0)),
            open: Arc::new(AtomicUsize::new(0)),
            peak: Arc::new(AtomicUsize::new(0)),
        };
        let (stall, resume, release) = (
            proxy.stall.clone(),
            proxy.resume.clone(),
            proxy.release.clone(),
        );
        let hold_next_listen = proxy.hold_next_listen.clone();
        let (accepted, open, peak) = (
            proxy.accepted.clone(),
            proxy.open.clone(),
            proxy.peak.clone(),
        );
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                accepted.fetch_add(1, Ordering::SeqCst);
                peak.fetch_max(open.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                let held = Held(open.clone());
                let mut stalled = stall.subscribe();
                let mut seen = *stalled.borrow_and_update();
                let mut resumed = resume.subscribe();
                resumed.borrow_and_update();
                let mut released = release.subscribe();
                released.borrow_and_update();
                let hold_listen = hold_next_listen.swap(false, Ordering::SeqCst);
                let target = target.clone();
                tokio::spawn(async move {
                    let _held = held;
                    let Ok(mut server) = tokio::net::TcpStream::connect(target).await else {
                        return;
                    };
                    let (mut from_client, mut to_client) = client.split();
                    let (mut from_server, mut to_server) = server.split();
                    let (mut up, mut down) = ([0_u8; 8192], [0_u8; 8192]);
                    loop {
                        let stall_now = async {
                            loop {
                                if *stalled.borrow_and_update() > seen {
                                    return;
                                }
                                if stalled.changed().await.is_err() {
                                    std::future::pending::<()>().await;
                                }
                            }
                        };
                        tokio::select! {
                            read = from_client.read(&mut up) => {
                                let n = match read { Ok(0) | Err(_) => return, Ok(n) => n };
                                if hold_listen && up[..n].windows(6).any(|w| w == b"LISTEN") {
                                    let _ = released.changed().await;
                                    return;
                                }
                                if to_server.write_all(&up[..n]).await.is_err() {
                                    return;
                                }
                            }
                            read = from_server.read(&mut down) => {
                                let n = match read { Ok(0) | Err(_) => return, Ok(n) => n };
                                if to_client.write_all(&down[..n]).await.is_err() {
                                    return;
                                }
                            }
                            () = stall_now => {
                                // Open and silent: a half-open connection.
                                tokio::select! {
                                    _ = released.changed() => return,
                                    _ = resumed.changed() => {}
                                }
                                // Stalls sent while it was stalled are over.
                                seen = *stalled.borrow_and_update();
                            }
                        }
                    }
                });
            }
        });
        proxy
    }

    /// Stalls every connection open now.
    fn stall(&self) {
        self.stall.send_modify(|generation| *generation += 1);
    }

    /// Lets every stalled connection pass again.
    fn resume(&self) {
        self.resume.send_modify(|generation| *generation += 1);
    }

    /// Closes every stalled connection.
    fn release(&self) {
        self.release.send_modify(|generation| *generation += 1);
    }

    /// Stalls the next connection when its client sends `LISTEN`.
    fn hold_next_listen(&self) {
        self.hold_next_listen.store(true, Ordering::SeqCst);
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn open(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    fn peak(&self) -> usize {
        self.peak.load(Ordering::SeqCst)
    }
}

/// A state whose balance listener connects through `proxy`, pings after
/// 300ms and gives up a registration after 2s, and whose streams refresh only
/// hourly: a change reaches an open
/// stream only by notification.
fn stalling_state(pool: &PgPool, proxy: &StallProxy) -> SharedState {
    let options = (*pool.connect_options()).clone();
    let mut state = test_state(pool.clone(), StateCfg::default());
    Arc::get_mut(&mut state)
        .expect("an unshared state")
        .balance_changes =
        super::stream::BalanceChanges::with_limits(std::time::Duration::from_secs(3600), 8, 100)
            .listening_at(
                options
                    .host("127.0.0.1")
                    .port(proxy.port)
                    .ssl_mode(sqlx::postgres::PgSslMode::Disable),
                std::time::Duration::from_millis(300),
                std::time::Duration::from_secs(2),
            );
    state
}

/// The listener's connection goes half-open (nothing answers, nothing
/// closes): its ping times out and it listens again on a new connection,
/// though the old one never returns, and a change reaches the open stream
/// again (the refresh is an hour away, so only a notification delivers it).
#[tokio::test]
async fn the_balance_listener_recovers_from_a_stalled_connection() {
    let Some(pool) = pool().await else { return };
    let options = (*pool.connect_options()).clone();
    let proxy = StallProxy::start(format!("{}:{}", options.get_host(), options.get_port())).await;
    let app = app(stalling_state(&pool, &proxy));
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    let wait = std::time::Duration::from_secs(15);
    next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the first balance");
    let add = async |credits: &str| {
        sqlx::query(
            "UPDATE credits.wallets SET available = available + $2::numeric WHERE address = $1",
        )
        .bind(&wallet.address)
        .bind(credits)
        .execute(&pool)
        .await
        .unwrap();
    };
    // Once listening, a change arrives by notification.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    add("1").await;
    let heard = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("heard while connected");
    proxy.stall();
    // The ping times out after the idle wait; the listener reconnects on a new
    // connection (about a second of backoff).
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    add("2").await;
    let again = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("heard again after the stalled connection");
    assert_eq!(
        again["usd"]["balanceCents"].as_i64().unwrap()
            - heard["usd"]["balanceCents"].as_i64().unwrap(),
        20
    );
    cleanup(&pool, &wallet.address).await;
}

/// Adds `credits` to a wallet's available balance with a direct write.
async fn add_available(pool: &PgPool, address: &str, credits: &str) {
    sqlx::query(
        "UPDATE credits.wallets SET available = available + $2::numeric WHERE address = $1",
    )
    .bind(address)
    .bind(credits)
    .execute(pool)
    .await
    .unwrap();
}

/// Waits up to 15 seconds for `holds`.
async fn eventually(what: &str, holds: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    while !holds() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Stall after stall, the listener replaces its connection only while fewer
/// than its cap are open: the stalled ones it gave up never pile up, and at
/// the cap it makes no attempt. Once they answer again, their cleanup ends
/// and they close (none is kept idle to fill the cap); the listener listens
/// again, and a change reaches the open stream by notification (the refresh
/// is an hour away).
#[tokio::test]
async fn the_balance_listener_caps_its_stalled_connections() {
    let Some(pool) = pool().await else { return };
    let options = (*pool.connect_options()).clone();
    let proxy = StallProxy::start(format!("{}:{}", options.get_host(), options.get_port())).await;
    let app = app(stalling_state(&pool, &proxy));
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    let wait = std::time::Duration::from_secs(15);
    let first = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the first balance");
    let cap = super::stream::MAX_LISTENER_CONNECTIONS;
    for _ in 0..cap + 2 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        proxy.stall();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    assert_eq!(proxy.peak(), cap, "the stalled connections never pile up");
    assert_eq!(proxy.open(), cap);
    let accepted = proxy.accepted();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(proxy.accepted(), accepted, "no attempt at the cap");

    proxy.resume();
    eventually("a connection once the stalled ones close", || {
        proxy.accepted() > accepted
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    add_available(&pool, &wallet.address, "2").await;
    let heard = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("heard once listening again");
    assert_eq!(
        heard["usd"]["balanceCents"].as_i64().unwrap()
            - first["usd"]["balanceCents"].as_i64().unwrap(),
        20
    );
    assert_eq!(proxy.open(), 1, "only the live connection is open");
    cleanup(&pool, &wallet.address).await;
}

/// The listener's first connection never sees its `LISTEN` acknowledged: the
/// registration's deadline gives it up, the next connection listens, and a
/// change reaches the open stream by notification.
#[tokio::test]
async fn the_balance_listener_gives_up_an_unanswered_listen() {
    let Some(pool) = pool().await else { return };
    let options = (*pool.connect_options()).clone();
    let proxy = StallProxy::start(format!("{}:{}", options.get_host(), options.get_port())).await;
    proxy.hold_next_listen();
    let app = app(stalling_state(&pool, &proxy));
    let wallet = scratch_wallet();
    seed_paid_credits(&pool, &wallet.address, "10").await;
    let (status, mut body) = open_balance_stream(&app, &wallet).await;
    assert_eq!(status, StatusCode::OK);
    let mut buffer = String::new();
    let wait = std::time::Duration::from_secs(15);
    let first = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("the first balance");
    eventually("a second connection after the unanswered LISTEN", || {
        proxy.accepted() >= 2
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    add_available(&pool, &wallet.address, "1").await;
    let heard = next_sse_event(&mut body, &mut buffer, wait)
        .await
        .expect("heard on the second connection");
    assert_eq!(
        heard["usd"]["balanceCents"].as_i64().unwrap()
            - first["usd"]["balanceCents"].as_i64().unwrap(),
        10
    );
    proxy.release();
    cleanup(&pool, &wallet.address).await;
}

/// A real grouped reservation (its first line's trade copied onto the
/// credit) settles as one event per line, as credits-server reported one per
/// intent: each line's cents, its own trade and its share of the MANA.
#[tokio::test]
async fn a_grouped_purchase_is_reported_per_line() {
    let Some(db) = OwnDatabase::create("grouped_settled").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut captured = super::events::capture::events();
    let credits = Credits::new(pool.clone());
    credits.attach_revenue_events(captured.events.clone());
    let buyer = scratch_wallet().address;
    seed_paid_credits(&pool, &buyer, "100").await;
    let manager = scratch_wallet().address;
    let salt = format!("0x{}", super::handlers::random_32_hex());
    let line = |cents: i64, trade: &str, item: &str| super::authorize::GroupLine {
        quoted_cents: cents,
        charged_cents: cents,
        sale_kind: "primary_mint",
        asset_kind: "wearable",
        asset_chain_id: 137,
        asset_contract: "0x00000000000000000000000000000000000c0de1".into(),
        asset_item_id: Some(item.into()),
        asset_token_id: None,
        trade_id: Some(trade.into()),
        contract_address: None,
        item_id: None,
        registered_name: None,
    };
    let lines = [line(300, "trade-a", "1"), line(200, "trade-b", "2")];
    let reserved = credits
        .reserve_credit_group(
            &super::authorize::NewGroup {
                id: &salt,
                address: &buyer,
                chain_id: 137,
                contract: &manager,
                credit_hash: &salt,
                quoted_cents: 500,
                charged_cents: 500,
                amount_wei: "1",
                oracle_rate: "1",
                oracle_decimals: 8,
                source: None,
                expires_at: future(),
                lines: &lines,
            },
            &unique("authz-group"),
            None,
            None,
        )
        .await
        .unwrap();
    assert!(reserved.is_ok(), "{reserved:?}");
    let parent: Option<String> =
        sqlx::query_scalar("SELECT trade_id FROM credits.authorizations WHERE id = $1")
            .bind(&salt)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        parent.as_deref(),
        Some("trade-a"),
        "the reservation copies the first line's trade"
    );
    sqlx::query(
        "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
             credit_value, credit_expires_at, value_wei) VALUES (137, 1, 0, $1, $2, $3, $4, $4, 1, 0, 1001)",
    )
    .bind(&manager)
    .bind(format!("0x{}", "ee".repeat(32)))
    .bind(&buyer)
    .bind(&salt)
    .execute(&pool)
    .await
    .unwrap();
    super::settlement::settle(&credits, 137, &manager, -1, 10)
        .await
        .unwrap();

    let mut reported = Vec::new();
    while reported.len() < 2 {
        let posted = captured
            .next(std::time::Duration::from_secs(5))
            .await
            .expect("one event per line");
        reported.push((
            posted["body"]["usdCents"].as_i64().unwrap(),
            posted["body"]["tradeId"].as_str().unwrap().to_string(),
            posted["body"]["manaSettledWei"]
                .as_str()
                .unwrap()
                .to_string(),
            posted["body"]["salt"].as_str().unwrap().to_string(),
        ));
    }
    reported.sort();
    assert_eq!(
        reported,
        [
            (200, "trade-b".to_string(), "400".to_string(), salt.clone()),
            (300, "trade-a".to_string(), "601".to_string(), salt.clone()),
        ]
    );
    assert_eq!(
        captured.next(std::time::Duration::from_millis(400)).await,
        None
    );
    db.drop().await;
}

/// Waits until `waiting` sessions of the current database wait on a lock.
async fn until_lock_waiters(pool: &PgPool, waiting: i64) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let now: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if now >= waiting {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{waiting} sessions wait for the lock"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// Two passes settling different logs of one credit at once (the operator's
/// full fold and the index's), in both orders: each waits for the credit's
/// lock in turn (Postgres grants a row lock in the order it was asked for),
/// and reads what the one before it committed. Block 1 first: block 1 is the
/// purchase and block 2, counting it, a remainder. Block 2 first: block 2 is
/// deferred behind block 1, which is the purchase; a pass over both then
/// settles block 2 as a remainder. One purchase debit and one event, with
/// block 1's transaction, either way.
#[tokio::test]
async fn overlapping_folds_settle_one_purchase_per_credit() {
    let Some(db) = OwnDatabase::create("settle_overlap").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut captured = super::events::capture::events();
    let credits = Credits::new(pool.clone());
    credits.attach_revenue_events(captured.events.clone());
    let tx = |block: i64| format!("0x{}", format!("{block:02x}").repeat(32));
    for (round, first) in [(0_i64, 1_i64), (1, 2)] {
        let buyer = scratch_wallet().address;
        seed_paid_credits(&pool, &buyer, "100").await;
        let manager = scratch_wallet().address;
        let salt = format!("0x{}", super::handlers::random_32_hex());
        authorization_fixture(&pool, &salt, &buyer, 700, "authorized", 0, 0).await;
        for block in [1_i64, 2] {
            sqlx::query(
                "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
                     credit_value, credit_expires_at, value_wei) VALUES (137, $1, 0, $2, $3, $4, $5, $5, 1, 0, 5)",
            )
            .bind(10 * round + block)
            .bind(&manager)
            .bind(tx(10 * round + block))
            .bind(&buyer)
            .bind(&salt)
            .execute(&pool)
            .await
            .unwrap();
        }
        // The window of one block of this round.
        let pass = |block: i64| {
            let credits = credits.clone();
            let manager = manager.clone();
            let at = 10 * round + block;
            tokio::spawn(async move {
                super::settlement::settle(&credits, 137, &manager, at - 1, at).await
            })
        };
        let mut holder = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM credits.authorizations WHERE id = $1 FOR UPDATE")
            .bind(&salt)
            .execute(&mut *holder)
            .await
            .unwrap();
        let earlier = pass(first);
        until_lock_waiters(&pool, 1).await;
        let later = pass(3 - first);
        until_lock_waiters(&pool, 2).await;
        holder.commit().await.unwrap();
        earlier.await.unwrap().unwrap();
        later.await.unwrap().unwrap();
        super::settlement::settle(&credits, 137, &manager, 10 * round, 10 * round + 2)
            .await
            .unwrap();

        let settled: Vec<(i64, String)> = sqlx::query_as(
            "SELECT block_number - $2, kind FROM credits.usage_settlements WHERE authorization_id = $1 ORDER BY block_number",
        )
        .bind(&salt)
        .bind(10 * round)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            settled,
            [(1, "purchase".to_string()), (2, "remainder".to_string())],
            "block {first} first: the first use is the purchase"
        );
        assert_eq!(
            available(&pool, &buyer).await,
            "30",
            "one purchase debit of 70 credits"
        );
        let posted = captured
            .next(std::time::Duration::from_secs(5))
            .await
            .expect("the purchase");
        assert_eq!(posted["body"]["salt"], salt.as_str());
        assert_eq!(
            posted["body"]["txHash"],
            tx(10 * round + 1),
            "the first use's transaction"
        );
        assert_eq!(
            captured.next(std::time::Duration::from_millis(300)).await,
            None,
            "reported once"
        );
    }
    db.drop().await;
}

/// A credit's purchase is its first use, whichever pass reaches a later one
/// first: a pass over the later log alone leaves it for later, and the pass
/// over both settles the first as the purchase (its transaction and MANA in
/// the event) and the second as a remainder priced at the credit's rate.
#[tokio::test]
async fn a_later_use_never_settles_as_the_purchase() {
    let Some(db) = OwnDatabase::create("settle_order").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut captured = super::events::capture::events();
    let credits = Credits::new(pool.clone());
    credits.attach_revenue_events(captured.events.clone());
    let buyer = scratch_wallet().address;
    seed_paid_credits(&pool, &buyer, "100").await;
    let manager = scratch_wallet().address;
    let salt = format!("0x{}", super::handlers::random_32_hex());
    authorization_fixture(&pool, &salt, &buyer, 700, "authorized", 0, 0).await;
    // 0.30 USD per MANA.
    sqlx::query("UPDATE credits.authorizations SET oracle_rate = 300000000000000000, oracle_decimals = 18 WHERE id = $1")
        .bind(&salt)
        .execute(&pool)
        .await
        .unwrap();
    let tx = |n: u8| format!("0x{}", format!("{n:02x}").repeat(32));
    for (block, wei) in [(1_i64, "1000000000000000000"), (2, "3000000000000000000")] {
        sqlx::query(
            "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
                 credit_value, credit_expires_at, value_wei) VALUES (137, $1, 0, $2, $3, $4, $5, $5, 1, 0, $6::numeric)",
        )
        .bind(block)
        .bind(&manager)
        .bind(tx(block as u8))
        .bind(&buyer)
        .bind(&salt)
        .bind(wei)
        .execute(&pool)
        .await
        .unwrap();
    }

    let later = super::settlement::settle(&credits, 137, &manager, 1, 2)
        .await
        .unwrap();
    assert_eq!(
        later
            .iter()
            .map(|d| (d.kind.as_str(), d.consumed))
            .collect::<Vec<_>>(),
        [("deferred", false)],
        "the later log waits for the first"
    );
    assert_eq!(available(&pool, &buyer).await, "100", "nothing debited yet");

    super::settlement::settle(&credits, 137, &manager, -1, 2)
        .await
        .unwrap();
    let settled: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT block_number, kind, debited_credits::text FROM credits.usage_settlements \
         WHERE authorization_id = $1 ORDER BY block_number",
    )
    .bind(&salt)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        settled,
        [
            (1, "purchase".to_string(), "70".to_string()),
            (2, "remainder".to_string(), "9".to_string())
        ],
        "the purchase's 700 cents, then 3 MANA at 0.30 USD"
    );
    assert_eq!(available(&pool, &buyer).await, "21");
    let posted = captured
        .next(std::time::Duration::from_secs(5))
        .await
        .expect("the purchase");
    assert_eq!(posted["body"]["txHash"], tx(1));
    assert_eq!(posted["body"]["manaSettledWei"], "1000000000000000000");
    assert_eq!(
        captured.next(std::time::Duration::from_millis(400)).await,
        None,
        "the remainder is not a purchase"
    );
    db.drop().await;
}

/// A purchase whose debit the ledger already holds (one recorded, and
/// reported, before this node kept settlement rows) settles without debiting
/// or reporting it again.
#[tokio::test]
async fn a_purchase_the_ledger_already_holds_is_not_reported_again() {
    let Some(db) = OwnDatabase::create("settle_replayed").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut captured = super::events::capture::events();
    let credits = Credits::new(pool.clone());
    credits.attach_revenue_events(captured.events.clone());
    let buyer = scratch_wallet().address;
    seed_paid_credits(&pool, &buyer, "100").await;
    let manager = scratch_wallet().address;
    let salt = format!("0x{}", super::handlers::random_32_hex());
    // Debited under the settlement's own key before the credit's settlement row.
    let key = format!("credit-used:{salt}");
    credits.spend(&buyer, "70", &key, Some(&key)).await.unwrap();
    authorization_fixture(&pool, &salt, &buyer, 700, "authorized", 0, 0).await;
    sqlx::query(
        "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
             credit_value, credit_expires_at, value_wei) VALUES (137, 1, 0, $1, $2, $3, $4, $4, 1, 0, 5)",
    )
    .bind(&manager)
    .bind(format!("0x{}", "01".repeat(32)))
    .bind(&buyer)
    .bind(&salt)
    .execute(&pool)
    .await
    .unwrap();
    let diffs = super::settlement::settle(&credits, 137, &manager, -1, 1)
        .await
        .unwrap();
    assert_eq!(
        diffs
            .iter()
            .map(|d| (d.kind.as_str(), d.consumed, d.replayed))
            .collect::<Vec<_>>(),
        [("purchase", true, true)]
    );
    assert_eq!(available(&pool, &buyer).await, "30", "debited once");
    assert_eq!(
        captured.next(std::time::Duration::from_millis(400)).await,
        None,
        "already reported with the purchase"
    );
    db.drop().await;
}

#[tokio::test]
async fn replica_pack_purchases_use_fresh_offers_and_settle_original_terms() {
    let Some(db) =
        crate::db::scratch::OwnedDatabase::new("fresh_pack", crate::db::scratch::Schema::Full, 5)
            .await
    else {
        return;
    };
    let replica_pool = PgPool::connect(&db.url).await.unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<HashMap<String, String>>::new()));
    let intent_seen = seen.clone();
    let checkout_seen = seen.clone();
    let stripe = Router::new()
        .route(
            "/v1/payment_intents",
            axum::routing::post(move |body: String| {
                let seen = intent_seen.clone();
                async move {
                    let fields = url::form_urlencoded::parse(body.as_bytes())
                        .into_owned()
                        .collect();
                    seen.lock().unwrap().push(fields);
                    axum::Json(json!({"id":"pi_fresh_offer", "client_secret":"secret_stub"}))
                }
            }),
        )
        .route(
            "/v1/checkout/sessions",
            axum::routing::post(move |body: String| {
                let seen = checkout_seen.clone();
                async move {
                    let fields = url::form_urlencoded::parse(body.as_bytes())
                        .into_owned()
                        .collect();
                    seen.lock().unwrap().push(fields);
                    axum::Json(json!({"id":"cs_fresh_offer", "url":"https://example.com/checkout"}))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stripe_url = format!("http://{}", listener.local_addr().unwrap());
    let stripe_task = tokio::spawn(async move { axum::serve(listener, stripe).await.unwrap() });
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        new_account_card_age_days: 0,
        mock_card: true,
        usage_chain_id: super::usage::CHAIN_AMOY,
        stripe_webhook_secret: Some(WEBHOOK_SECRET.into()),
        checkout_success_url: "https://example.com/success".into(),
        checkout_cancel_url: "https://example.com/cancel".into(),
        ..RawSettings::default()
    })
    .unwrap();
    settings.stripe_secret_key = Some("sk_test_stub".into());
    settings.stripe_api_base = stripe_url;
    let replica: SharedState = Arc::new(
        State::with_sources(
            replica_pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(FakeMarket::default()),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_dapps_flags(crate::market::features::DappsFlags::for_tests(&[(
            crate::market::features::CREDITS_CARD,
            true,
        )])),
    );
    let operator = Credits::new(db.pool.clone());
    let spec = |credits, price_cents, currency, active| PackSpec {
        sku: "fresh-offer",
        title: "Fresh",
        credits,
        price_cents,
        currency,
        active,
        sort_order: 0,
    };
    operator
        .admin_create_pack(spec("10", 100, "usd", true), "operator", &json!({}))
        .await
        .unwrap();
    replica.credits.list_active_packs().await.unwrap();
    operator
        .admin_update_pack(spec("25", 250, "eur", true), "operator", &json!({}))
        .await
        .unwrap();
    let app = app(replica.clone());
    let wallet = scratch_wallet();
    let (status, intent) = call(
        &app,
        &wallet,
        "post",
        "/credits/packs/fresh-offer/intent",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{intent}");
    assert_eq!(intent["priceCents"], 250);
    assert_eq!(intent["currency"], "eur");
    assert_eq!(intent["credits"], "25");
    let unix_now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let asked_from = unix_now();
    let (status, checkout) = call(
        &app,
        &wallet,
        "post",
        "/credits/credits/checkout",
        &[],
        Some(json!({"packId":"fresh-offer"})),
    )
    .await;
    let asked_by = unix_now();
    assert_eq!(status, StatusCode::OK, "{checkout}");
    let (status, mock) = call(
        &app,
        &wallet,
        "post",
        "/credits/packs/fresh-offer/mock-purchase",
        &[],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mock}");
    assert_eq!(mock["creditsGranted"], "25");
    {
        let sent = seen.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["amount"], "250");
        assert_eq!(sent[0]["currency"], "eur");
        assert_eq!(sent[0]["metadata[credits]"], "25");
        assert_eq!(sent[1]["line_items[0][price_data][unit_amount]"], "250");
        assert_eq!(sent[1]["line_items[0][price_data][currency]"], "eur");
        let expires_at: u64 = sent[1]["expires_at"].parse().unwrap();
        let ttl = super::stripe::CHECKOUT_SESSION_TTL_SECS;
        assert!(
            (asked_from + ttl..=asked_by + ttl).contains(&expires_at),
            "the session expires one TTL after the order asked for it: {expires_at}"
        );
    }
    let terms: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT credits::text, amount_cents, currency FROM credits.purchases WHERE address = $1",
    )
    .bind(&wallet.address)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        terms,
        vec![
            ("25".into(), 250, "eur".into()),
            ("25".into(), 250, "eur".into()),
        ]
    );
    operator
        .admin_update_pack(spec("40", 400, "usd", false), "operator", &json!({}))
        .await
        .unwrap();
    let fresh_wallet = scratch_wallet();
    for (path, body, expected) in [
        (
            "/credits/packs/fresh-offer/intent",
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            "/credits/credits/checkout",
            Some(json!({"packId":"fresh-offer"})),
            StatusCode::BAD_REQUEST,
        ),
        (
            "/credits/packs/fresh-offer/mock-purchase",
            None,
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, response) = call(&app, &fresh_wallet, "post", path, &[], body).await;
        assert_eq!(status, expected, "{path}: {response}");
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        2,
        "deactivation reaches no provider"
    );
    assert_eq!(
        replica
            .credits
            .list_active_packs()
            .await
            .unwrap()
            .into_iter()
            .find(|p| p.sku == "fresh-offer")
            .unwrap()
            .price_cents,
        100,
        "display cache still holds old offer; admission did not use it"
    );
    let mut paid: Value = serde_json::from_str(&payment_intent_succeeded(
        "evt_fresh_offer",
        "pi_fresh_offer",
        250,
    ))
    .unwrap();
    paid["data"]["object"]["currency"] = json!("eur");
    let (status, result) = deliver(&app, &paid.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let paid = session_event(
        "evt_fresh_checkout",
        "checkout.session.completed",
        "cs_fresh_offer",
        Some("paid"),
        250,
        "eur",
    );
    let (status, result) = deliver(&app, &paid).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(
        balance_is(&db.pool, &wallet.address, "75").await,
        "25 mock + two admitted 25-credit offers"
    );
    stripe_task.abort();
    replica_pool.close().await;
    db.drop().await;
}

#[tokio::test]
async fn pack_authority_lock_timeout_releases_backend_and_restores_pool_limits() {
    let Some(db) =
        crate::db::scratch::OwnedDatabase::new("pack_timeout", crate::db::scratch::Schema::Full, 2)
            .await
    else {
        return;
    };
    let reader = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url)
        .await
        .unwrap();
    sqlx::query("SET statement_timeout = '60s'")
        .execute(&reader)
        .await
        .unwrap();
    sqlx::query("SET lock_timeout = '7s'")
        .execute(&reader)
        .await
        .unwrap();
    let settings_sql = "SELECT pg_backend_pid(), current_setting('statement_timeout'), \
                        current_setting('lock_timeout')";
    let before: (i32, String, String) = sqlx::query_as(settings_sql)
        .fetch_one(&reader)
        .await
        .unwrap();
    let mut blocker = db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE credits.packs IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let credits = Credits::new(reader.clone());
    let started = std::time::Instant::now();
    let error = credits.get_pack("locked-offer").await.unwrap_err();
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    // The table remains locked. Reusing this exact backend proves the cancelled
    // SELECT ended server-side and its transaction was rolled back.
    let after: (i32, String, String) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        sqlx::query_as(settings_sql).fetch_one(&reader),
    )
    .await
    .expect("pack read must free its backend before the table lock is released")
    .unwrap();
    assert_eq!(after, before);
    // A single pg_stat_activity read has intermittently shown an open
    // transaction after the settings check. Keep the table locked while
    // waiting for this backend to be idle, including after a rollback.
    wait_until("pack authority backend must be idle", || async {
        sqlx::query_scalar(
            "SELECT state = 'idle' AND backend_xid IS NULL FROM pg_stat_activity WHERE pid = $1",
        )
        .bind(before.0)
        .fetch_one(&db.pool)
        .await
        .unwrap()
    })
    .await;
    blocker.rollback().await.unwrap();
    assert!(credits.get_pack("missing-offer").await.unwrap().is_none());
    let after_success: (i32, String, String) = sqlx::query_as(settings_sql)
        .fetch_one(&reader)
        .await
        .unwrap();
    assert_eq!(after_success, before);
    reader.close().await;
    db.drop().await;
}

/// Every node attaches the maintenance tick (authorization expiry, captcha
/// cleanup); no job drains the retired fulfilment outbox or releases escrow
/// leases.
#[tokio::test]
async fn credits_attach_the_maintenance_tick_and_no_fulfilment_or_escrow_job() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let state = test_state(pool, StateCfg::default());
    let jobs = crate::jobs::Jobs::new();
    state.spawn_jobs(&jobs).await;
    let names: Vec<String> = jobs.report().into_iter().map(|j| j.name).collect();
    assert!(
        names.iter().any(|n| n == super::maintenance::JOB_NAME),
        "{names:?}"
    );
    for retired in ["credits-fulfillment", "credits-escrow-release"] {
        assert!(names.iter().all(|n| n != retired), "{retired}: {names:?}");
    }
    jobs.shutdown(std::time::Duration::from_secs(5)).await;
}

mod card_admission_tests {
    use super::super::card_admission::{ProfileHistory, Reservation};
    use super::*;
    use chrono::{Duration, NaiveDateTime};

    fn card_app(state: SharedState) -> Router {
        app(state.clone()).nest("/shop-api", super::super::shop_router(state))
    }

    struct Profile(Option<NaiveDateTime>);
    #[async_trait]
    impl ProfileHistory for Profile {
        async fn first_profile_at(&self, _: &str) -> Option<NaiveDateTime> {
            self.0
        }
    }

    fn settings() -> Settings {
        Settings::parse(RawSettings::default()).unwrap()
    }
    fn pack(cents: i64) -> super::super::packs::PackRow {
        super::super::packs::PackRow {
            sku: "admission".into(),
            title: "Admission".into(),
            credits: "100".into(),
            price_cents: cents,
            currency: "usd".into(),
            sort_order: 1,
        }
    }
    async fn reserve(
        credits: &Credits,
        address: &str,
        cents: i64,
        key: &str,
        checkout: bool,
        profile: Option<NaiveDateTime>,
        cfg: &Settings,
    ) -> Result<Reservation, ApiError> {
        credits
            .reserve_card(
                address,
                &pack(cents).order(1).unwrap(),
                super::super::card_admission::CardRequest {
                    key,
                    order_id: checkout.then_some(key),
                    provider_params: Some("test=reservation"),
                },
                cfg,
                profile,
            )
            .await
    }

    #[tokio::test]
    async fn card_dispute_guard_distinguishes_wins_inquiries_and_wallets() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_disputes",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let credits = Credits::new(db.pool.clone());
        let addr = scratch_wallet().address;
        let other = scratch_wallet().address;
        let cfg = settings();
        let mut seq = 0;
        for (status, reversed, identity, won, allowed) in [
            ("paid", false, Some("dp_inquiry"), false, true),
            ("disputed", false, None, false, false),
            ("disputed", true, Some("dp_open"), false, false),
            ("paid", true, Some("dp_lost"), false, false),
            ("disputed", true, None, true, true),
            ("disputed", true, Some("dp_won"), true, true),
        ] {
            sqlx::query("DELETE FROM credits.purchases WHERE address = $1")
                .bind(&addr)
                .execute(&db.pool)
                .await
                .unwrap();
            seq += 1;
            let pi = format!("pi_admission_{seq}");
            sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,stripe_payment_intent) VALUES ($1,'test',50,500,'usd',$2,$3)")
                .bind(&addr).bind(status).bind(&pi).execute(&db.pool).await.unwrap();
            sqlx::query("INSERT INTO credits.payment_reversals(payment_intent,disputed,dispute_id) VALUES ($1,$2,$3)")
                .bind(&pi).bind(reversed).bind(identity).execute(&db.pool).await.unwrap();
            if won {
                sqlx::query("INSERT INTO credits.dispute_wins(payment_intent,dispute_id,event_id) VALUES ($1,$2,'evt_stub')")
                    .bind(&pi).bind(identity.unwrap_or("dp_legacy_won")).execute(&db.pool).await.unwrap();
            }
            let result = reserve(
                &credits,
                &addr,
                500,
                &format!("request_{seq}"),
                true,
                None,
                &cfg,
            )
            .await;
            assert_eq!(
                result.is_ok(),
                allowed,
                "{status}, {reversed}, {identity:?}, {won}: {}",
                result.err().map(|e| e.to_string()).unwrap_or_default()
            );
            assert!(
                reserve(
                    &credits,
                    &other,
                    0,
                    &format!("other_{seq}"),
                    false,
                    None,
                    &cfg
                )
                .await
                .is_ok()
            );
        }
        sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,stripe_payment_intent) VALUES ($1,'test',50,500,'usd','disputed','pi_second_open')")
            .bind(&addr).execute(&db.pool).await.unwrap();
        assert!(matches!(
            reserve(&credits, &addr, 500, "two_disputes", true, None, &cfg).await,
            Err(ApiError::Forbidden(_))
        ));
        // A win for an earlier identity does not clear a newer dispute.
        sqlx::query("DELETE FROM credits.purchases WHERE stripe_payment_intent = 'pi_second_open'")
            .execute(&db.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE credits.payment_reversals SET dispute_id = 'dp_new' WHERE payment_intent = 'pi_admission_6'").execute(&db.pool).await.unwrap();
        assert!(matches!(
            reserve(&credits, &addr, 500, "new_dispute", true, None, &cfg).await,
            Err(ApiError::Forbidden(_))
        ));
        db.drop().await;
    }

    #[tokio::test]
    async fn card_limits_reserve_parallel_purchases_once_and_reuse_requests() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_parallel",
            crate::db::scratch::Schema::Full,
            8,
        )
        .await
        else {
            return;
        };
        let options: sqlx::postgres::PgConnectOptions = db.url.parse().unwrap();
        let reservation_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.options([("default_transaction_isolation", "repeatable read")]))
            .await
            .unwrap();
        let credits = Credits::new(reservation_pool.clone());
        let addr = scratch_wallet().address;
        let cfg = settings();
        let mut held = db.pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 7316))")
            .bind(&addr)
            .execute(&mut *held)
            .await
            .unwrap();
        let first = {
            let (credits, addr, cfg) = (credits.clone(), addr.clone(), cfg.clone());
            tokio::spawn(async move {
                reserve(&credits, &addr, 2000, "parallel_checkout", true, None, &cfg).await
            })
        };
        let second = {
            let (credits, addr, cfg) = (credits.clone(), addr.clone(), cfg.clone());
            tokio::spawn(async move {
                reserve(&credits, &addr, 2000, "parallel_intent", false, None, &cfg).await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(
            !first.is_finished() && !second.is_finished(),
            "parallel admission waits for the wallet's in-flight reservation"
        );
        held.commit().await.unwrap();
        let (one, two) = tokio::join!(first, second);
        let (one, two) = (one.unwrap(), two.unwrap());
        assert_eq!(usize::from(one.is_ok()) + usize::from(two.is_ok()), 1);
        let (key, checkout, original) = if let Ok(r) = one {
            ("parallel_checkout", true, r.id)
        } else {
            ("parallel_intent", false, two.unwrap().id)
        };
        let retry = reserve(&credits, &addr, 2000, key, checkout, None, &cfg)
            .await
            .unwrap();
        assert_eq!(retry.id, original);
        assert!(matches!(
            reserve(&credits, &addr, 1001, "too_much", true, None, &cfg).await,
            Err(ApiError::NewAccountCardLimit {
                remaining: 1000,
                ..
            })
        ));
        credits.begin_card_provider_attempt(original).await.unwrap();
        credits
            .retire_card_failure(original, &ApiError::bad_gateway("timeout"))
            .await
            .unwrap();
        assert!(
            reserve(&credits, &addr, 1001, "still_held", true, None, &cfg)
                .await
                .is_err()
        );
        credits.begin_card_provider_attempt(original).await.unwrap();
        credits
            .retire_card_failure(original, &ApiError::CardProviderRejected)
            .await
            .unwrap();
        assert!(
            reserve(
                &credits,
                &addr,
                3000,
                "after_uncertain_failure",
                true,
                None,
                &cfg
            )
            .await
            .is_err()
        );
        let fresh_addr = scratch_wallet().address;
        let fresh = reserve(
            &credits,
            &fresh_addr,
            3000,
            "fresh_failure",
            false,
            None,
            &cfg,
        )
        .await
        .unwrap();
        credits.begin_card_provider_attempt(fresh.id).await.unwrap();
        credits
            .retire_card_failure(fresh.id, &ApiError::CardProviderRejected)
            .await
            .unwrap();
        assert!(
            reserve(
                &credits,
                &fresh_addr,
                3000,
                "after_fresh_failure",
                false,
                None,
                &cfg
            )
            .await
            .is_ok()
        );
        reservation_pool.close().await;
        db.drop().await;
    }

    #[tokio::test]
    async fn card_limits_use_age_and_rolling_paid_and_pending_spend() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_windows",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let credits = Credits::new(db.pool.clone());
        let cfg = settings();
        let now = super::super::store::now();
        for (profile, expected) in [
            (None, false),
            (Some(now - Duration::days(2)), false),
            (Some(now - Duration::days(8)), true),
        ] {
            let addr = scratch_wallet().address;
            assert_eq!(
                reserve(&credits, &addr, 5000, &unique("age"), true, profile, &cfg)
                    .await
                    .is_ok(),
                expected
            );
        }
        for source in ["enrolment", "paid"] {
            let addr = scratch_wallet().address;
            if source == "enrolment" {
                sqlx::query("INSERT INTO credits.wallets(address,created_at,enrolled_at) VALUES ($1,timezone('UTC',now())-interval '8 days',timezone('UTC',now())-interval '8 days')").bind(&addr).execute(&db.pool).await.unwrap();
            } else {
                sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,paid_at) VALUES ($1,'old',50,500,'usd','paid',timezone('UTC',now())-interval '8 days')").bind(&addr).execute(&db.pool).await.unwrap();
            }
            assert!(
                reserve(
                    &credits,
                    &addr,
                    5000,
                    &unique("established"),
                    true,
                    Some(now),
                    &cfg
                )
                .await
                .is_ok()
            );
        }
        for (status, checkout, age, expected_remaining) in [
            ("paid", true, "23 hours", 1000),
            ("refunded", true, "23 hours", 1000),
            ("paid", true, "25 hours", 3000),
            ("paid", true, "8 days", 3000),
            ("pending", true, "23 hours", 1000),
            ("pending", true, "25 hours", 1000),
            ("pending", false, "25 hours", 1000),
            ("pending", false, "8 days", 1000),
            ("failed", false, "1 hour", 3000),
            ("abandoned", false, "1 hour", 3000),
        ] {
            let addr = scratch_wallet().address;
            sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,card_checkout,created_at,updated_at) VALUES ($1,'recent',50,2000,'usd',$2,$3,timezone('UTC',now())- $4::interval,timezone('UTC',now())- $4::interval)")
                .bind(&addr).bind(status).bind(checkout).bind(age).execute(&db.pool).await.unwrap();
            // Keep the first paid evidence recent while testing updated_at windows.
            sqlx::query("UPDATE credits.purchases SET created_at=timezone('UTC',now()) WHERE address=$1 AND status IN ('paid','refunded')").bind(&addr).execute(&db.pool).await.unwrap();
            assert!(
                matches!(reserve(&credits,&addr,5000,&unique("window"),true,None,&cfg).await,Err(ApiError::NewAccountCardLimit{remaining,..}) if remaining==expected_remaining),
                "{status} {checkout} {age}"
            );
        }
        let addr = scratch_wallet().address;
        sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,updated_at) VALUES ($1,'weekly',50,9000,'usd','refunded',timezone('UTC',now())-interval '2 days')").bind(&addr).execute(&db.pool).await.unwrap();
        assert!(matches!(
            reserve(&credits, &addr, 1001, "weekly", true, None, &cfg).await,
            Err(ApiError::NewAccountCardLimit {
                remaining: 1000,
                ..
            })
        ));
        let mut disabled = settings();
        disabled.new_account_card_age_days = 0;
        assert!(
            reserve(&credits, &addr, 5000, "disabled", true, None, &disabled)
                .await
                .is_ok()
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn card_delayed_hosted_payments_keep_both_limits_until_terminal_outcome() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_delayed",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let state = webhook_state(&db.pool);
        let api = card_app(state.clone());
        for weekly in [false, true] {
            let address = scratch_wallet().address;
            let cents = if weekly { 2000 } else { 3000 };
            if weekly {
                sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,updated_at) VALUES($1,'earlier',100,8000,'usd','paid',timezone('UTC',now())-interval '2 days')")
                    .bind(&address).execute(&db.pool).await.unwrap();
            }
            let r = reserve(
                &state.credits,
                &address,
                cents,
                &unique("delayed"),
                true,
                None,
                &settings(),
            )
            .await
            .unwrap();
            let session = unique("cs_delayed");
            state
                .credits
                .attach_card_provider(r.id, &session, true)
                .await
                .unwrap();
            sqlx::query("UPDATE credits.purchases SET created_at=timezone('UTC',now())-interval '27 hours' WHERE id=$1")
                .bind(r.id).execute(&db.pool).await.unwrap();
            let gate = crate::shared::writes::PassGate::new("credits-settlement");
            super::super::settlement::settlement_pass(&state.credits, None, &gate, true, None)
                .await
                .unwrap();
            // Completion can be delayed too: age alone never releases the hold.
            for observed in [false, true] {
                if observed {
                    let event = session_event(
                        &unique("evt_unpaid"),
                        "checkout.session.completed",
                        &session,
                        Some("unpaid"),
                        cents,
                        "usd",
                    );
                    assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
                }
                assert_eq!(session_order_row(&db.pool, &session).await.0, "pending");
                assert!(
                    matches!(
                        reserve(
                            &state.credits,
                            &address,
                            1,
                            &unique("excess"),
                            true,
                            None,
                            &settings()
                        )
                        .await,
                        Err(ApiError::NewAccountCardLimit { remaining: 0, .. })
                    ),
                    "weekly={weekly} observed={observed}"
                );
            }
            let event = session_event(
                &unique("evt_delayed_paid"),
                "checkout.session.async_payment_succeeded",
                &session,
                Some("paid"),
                cents,
                "usd",
            );
            for _ in 0..2 {
                assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
            }
            let duplicate = session_event(
                &unique("evt_delayed_duplicate"),
                "checkout.session.async_payment_succeeded",
                &session,
                Some("paid"),
                cents,
                "usd",
            );
            assert_eq!(deliver(&api, &duplicate).await.0, StatusCode::OK);
            assert_eq!(available(&db.pool, &address).await, "100");
            assert_eq!(purchase_grants(&db.pool, &address).await, 1);
            assert!(matches!(
                reserve(
                    &state.credits,
                    &address,
                    1,
                    &unique("still_spent"),
                    true,
                    None,
                    &settings()
                )
                .await,
                Err(ApiError::NewAccountCardLimit { remaining: 0, .. })
            ));
        }
        let address = scratch_wallet().address;
        let r = reserve(
            &state.credits,
            &address,
            3000,
            "confirmed_expiry",
            true,
            None,
            &settings(),
        )
        .await
        .unwrap();
        state
            .credits
            .attach_card_provider(r.id, "cs_confirmed_expiry", true)
            .await
            .unwrap();
        for _ in 0..2 {
            let event = session_event(
                &unique("evt_expiry"),
                "checkout.session.expired",
                "cs_confirmed_expiry",
                Some("unpaid"),
                3000,
                "usd",
            );
            assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
        }
        assert!(
            reserve(
                &state.credits,
                &address,
                3000,
                "after_expiry",
                true,
                None,
                &settings()
            )
            .await
            .is_ok()
        );
        assert_eq!(purchase_grants(&db.pool, &address).await, 0);
        db.drop().await;
    }

    #[tokio::test]
    async fn card_cancellation_requires_confirmed_expiry_before_releasing_allowance() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_cancel_proof",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        for route in ["cancel", "cancel-return", "resume"] {
            for (case, expiry_status, session_state, retires) in [
                (
                    "processing",
                    StatusCode::BAD_REQUEST,
                    json!({"status":"complete","payment_status":"unpaid","payment_intent":"pi_processing"}),
                    false,
                ),
                (
                    "expiry_error",
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"status":"complete","payment_status":"unpaid"}),
                    false,
                ),
                (
                    "missing_expiry",
                    StatusCode::NOT_FOUND,
                    json!({"status":"complete","payment_status":"unpaid"}),
                    false,
                ),
                (
                    "open_without_url",
                    StatusCode::BAD_REQUEST,
                    json!({"status":"open","payment_status":"unpaid"}),
                    false,
                ),
                ("unknown", StatusCode::BAD_REQUEST, json!({}), false),
                (
                    "paid",
                    StatusCode::BAD_REQUEST,
                    json!({"status":"complete","payment_status":"paid"}),
                    false,
                ),
                ("no_provider", StatusCode::BAD_REQUEST, json!({}), false),
                (
                    "expired",
                    StatusCode::BAD_REQUEST,
                    json!({"status":"expired","payment_status":"unpaid"}),
                    true,
                ),
                (
                    "fresh_expiry",
                    StatusCode::OK,
                    json!({"status":"expired","payment_status":"unpaid"}),
                    true,
                ),
            ] {
                let key = unique("cancel_proof");
                let session = unique("cs_cancel_proof");
                let mut session_state = session_state;
                if case == "processing" {
                    session_state["payment_intent"] = json!(format!("pi_{session}"));
                }
                let mut state = webhook_state(&db.pool);
                let (url, expired, read) = stub_stripe(expiry_status, session_state).await;
                Arc::get_mut(&mut state).unwrap().stripe = (case != "no_provider").then(|| {
                    super::super::stripe::StripeClient::new(
                        "test".into(),
                        url,
                        Outbound::for_tests(),
                    )
                });
                let api = card_app(state.clone());
                let wallet = scratch_wallet();
                let r = reserve(
                    &state.credits,
                    &wallet.address,
                    3000,
                    &key,
                    true,
                    None,
                    &settings(),
                )
                .await
                .unwrap();
                state
                    .credits
                    .attach_card_provider(r.id, &session, true)
                    .await
                    .unwrap();
                assert!(
                    session_order_row(&db.pool, &session).await.2.is_none(),
                    "completion webhook has not arrived"
                );
                for attempt in 0..2 {
                    let path = format!("/credits/credits/orders/{key}/{route}");
                    if route == "cancel-return" {
                        let out = api
                            .clone()
                            .oneshot(Request::builder().uri(&path).body(Body::empty()).unwrap())
                            .await
                            .unwrap();
                        assert!(out.status().is_success() || out.status().is_redirection());
                    } else {
                        let (status, _) = call(&api, &wallet, "post", &path, &[], None).await;
                        if route == "cancel" {
                            assert_eq!(status, StatusCode::OK, "{case}");
                        }
                    }
                    assert_eq!(
                        session_order_row(&db.pool, &session).await.0,
                        if retires { "abandoned" } else { "pending" },
                        "{route} {case} attempt={attempt}"
                    );
                    if !retires {
                        assert!(
                            matches!(
                                reserve(
                                    &state.credits,
                                    &wallet.address,
                                    1,
                                    &unique("excess_cancel"),
                                    true,
                                    None,
                                    &settings()
                                )
                                .await,
                                Err(ApiError::NewAccountCardLimit { remaining: 0, .. })
                            ),
                            "{route} {case}"
                        );
                    }
                }
                if retires {
                    assert_eq!(
                        read.load(Ordering::SeqCst),
                        usize::from(route == "resume" || case == "expired")
                    );
                    assert_eq!(
                        expired.load(Ordering::SeqCst),
                        usize::from(route != "resume")
                    );
                    assert!(
                        reserve(
                            &state.credits,
                            &wallet.address,
                            3000,
                            &unique("after_confirmed_expiry"),
                            true,
                            None,
                            &settings()
                        )
                        .await
                        .is_ok()
                    );
                } else {
                    if case == "no_provider" {
                        assert_eq!(
                            (expired.load(Ordering::SeqCst), read.load(Ordering::SeqCst)),
                            (0, 0)
                        );
                    } else if route == "cancel" {
                        assert_eq!(
                            read.load(Ordering::SeqCst),
                            2,
                            "inconclusive expiry must read back"
                        );
                    }
                    let paid = session_event(
                        &unique("evt_cancel_paid"),
                        "checkout.session.async_payment_succeeded",
                        &session,
                        Some("paid"),
                        3000,
                        "usd",
                    );
                    for _ in 0..2 {
                        assert_eq!(deliver(&api, &paid).await.0, StatusCode::OK);
                    }
                    let another = session_event(
                        &unique("evt_cancel_paid_again"),
                        "checkout.session.async_payment_succeeded",
                        &session,
                        Some("paid"),
                        3000,
                        "usd",
                    );
                    assert_eq!(deliver(&api, &another).await.0, StatusCode::OK);
                    assert_eq!(available(&db.pool, &wallet.address).await, "100");
                    assert_eq!(purchase_grants(&db.pool, &wallet.address).await, 1);
                }
            }
        }
        db.drop().await;
    }

    #[tokio::test]
    async fn card_verified_legacy_wins_clear_only_the_matching_imported_identity() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_legacy_win",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let state = webhook_state(&db.pool);
        let api = card_app(state.clone());
        let address = scratch_wallet().address;
        sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,stripe_payment_intent,refunded_cents,revoked_credits,paid_at) VALUES($1,'legacy',100,1000,'usd','refunded','pi_legacy_win',1000,100,timezone('UTC',now())-interval '8 days')")
            .bind(&address).execute(&db.pool).await.unwrap();
        let mut tx = db.pool.begin().await.unwrap();
        sqlx::raw_sql("CREATE TEMP TABLE stage(payment_intent_id text,dispute_id text,outcome text,inquiry boolean,updated_at timestamptz) ON COMMIT DROP; INSERT INTO stage VALUES('pi_legacy_win','dp_real_first','lost',false,now()),('pi_legacy_win','dp_real_second','lost',false,now())")
            .execute(&mut *tx).await.unwrap();
        sqlx::raw_sql(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/tooling/migration/sources/credits-server/card_dispute.load.sql"
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        for (identity, allowed) in [
            ("dp_unrelated", false),
            ("dp_real_first", false),
            ("dp_real_second", true),
        ] {
            let event = json!({"id":unique("evt_legacy_win"),"type":"charge.dispute.closed","data":{"object":{"id":identity,"payment_intent":"pi_legacy_win","status":"won","amount":500,"currency":"usd"}}}).to_string();
            assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
            assert_eq!(
                reserve(
                    &state.credits,
                    &address,
                    500,
                    &unique("after_legacy_win"),
                    false,
                    None,
                    &settings()
                )
                .await
                .is_ok(),
                allowed
            );
        }
        let effects:(i64,i64) = sqlx::query_as("SELECT (SELECT count(*) FROM credits.ledger),(SELECT count(*) FROM credits.dispute_revocations)")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(effects, (0, 0));
        db.drop().await;
    }

    #[tokio::test]
    async fn a_paused_switch_refuses_reopening_a_payable_checkout_but_answers_a_paid_or_ended_one()
    {
        use crate::market::features::{CREDITS_CARD, DappsFlags};
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_resume_paused",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        // Stripe: each new session gets its own id, and a read answers what the test last set for it.
        let sessions = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let (created, read) = (sessions.clone(), sessions.clone());
        let stripe = Router::new()
            .route(
                "/v1/checkout/sessions",
                axum::routing::post(move || {
                    let created = created.clone();
                    async move {
                        let mut all = created.lock().unwrap();
                        let id = format!("cs_resume_{}", all.len());
                        all.push(json!({"id": id, "status": "open", "payment_status": "unpaid", "url": "https://example.com/pay"}));
                        axum::Json(json!({"id": id, "url": "https://example.com/pay"}))
                    }
                }),
            )
            .route(
                "/v1/checkout/sessions/{id}",
                axum::routing::get(move |axum::extract::Path(id): axum::extract::Path<String>| {
                    let read = read.clone();
                    async move {
                        let all = read.lock().unwrap();
                        axum::Json(all.iter().find(|s| s["id"] == id.as_str()).unwrap().clone())
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, stripe).await.unwrap() });
        let mut state = webhook_state(&db.pool);
        let flags = DappsFlags::for_tests(&[(CREDITS_CARD, true)]);
        let mutable = Arc::get_mut(&mut state).unwrap();
        mutable.card_profiles = Arc::new(Profile(None));
        mutable.settings.checkout_success_url = "https://example.com/success".into();
        mutable.settings.checkout_cancel_url = "https://example.com/cancel".into();
        mutable.stripe = Some(super::super::stripe::StripeClient::new(
            "placeholder".into(),
            base,
            Outbound::for_tests(),
        ));
        mutable.dapps_flags = Some(flags.clone());
        let api = card_app(state.clone());
        let wallet = scratch_wallet();

        // Three checkouts while the switch is on: one gets paid, one expires unpaid, one stays open.
        let mut orders = Vec::new();
        for metadata in [r#"{"n":0}"#, r#"{"n":1}"#, r#"{"n":2}"#] {
            let path = "/shop-api/v1/pack-orders";
            let headers = signed_headers_with(&wallet, "post", path, metadata).await;
            let body = Some(json!({"packId":"credits_usd_5","source":"website"}));
            let (status, _, out) = send(&api, "POST", path, headers, body).await;
            assert_eq!(status, StatusCode::OK, "{out}");
            orders.push(out["orderId"].as_str().unwrap().to_owned());
        }
        assert_eq!(sessions.lock().unwrap().len(), 3);
        let paid = json!({"id":"evt_resume_paid","type":"checkout.session.completed","data":{"object":{"id":"cs_resume_0","payment_intent":"pi_resume_0","payment_status":"paid","amount_total":500,"currency":"usd"}}}).to_string();
        assert_eq!(deliver(&api, &paid).await.0, StatusCode::OK);
        sessions.lock().unwrap()[1] =
            json!({"id": "cs_resume_1", "status": "expired", "payment_status": "unpaid"});

        let resume = async |order: &str| {
            let path = format!("/shop-api/v1/pack-orders/{order}/resume");
            let headers = signed_headers(&wallet, "post", &path).await;
            let (status, _, out) = send(&api, "POST", &path, headers, None).await;
            (status, out)
        };

        // Paused: a paid order and an ended one answer what they are, the ended one retired; only the payable
        // session is refused.
        flags.set_for_tests(CREDITS_CARD, false);
        let (status, out) = resume(&orders[0]).await;
        assert_eq!(status, StatusCode::CONFLICT, "paid: {out}");
        assert_eq!(out["status"], "credited");
        let (status, out) = resume(&orders[1]).await;
        assert_eq!(status, StatusCode::CONFLICT, "expired: {out}");
        assert_eq!(out["status"], "abandoned");
        let retired: String =
            sqlx::query_scalar("SELECT status FROM credits.purchases WHERE order_id = $1")
                .bind(&orders[1])
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(retired, "abandoned");
        let (status, out) = resume(&orders[2]).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "payable: {out}");
        assert_eq!(out["code"], "CARD_PURCHASES_PAUSED");

        // On again, the same session is handed back.
        flags.set_for_tests(CREDITS_CARD, true);
        let (status, out) = resume(&orders[2]).await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert_eq!(out["url"], "https://example.com/pay");
        server.abort();
    }

    #[tokio::test]
    async fn card_checkout_retry_keeps_the_session_and_counts_one_purchase() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_retry",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let seen = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let captured = seen.clone();
        let stripe = Router::new().route(
            "/v1/checkout/sessions",
            axum::routing::post(move |headers: HeaderMap, body: String| {
                let captured = captured.clone();
                async move {
                    let mut calls = captured.lock().unwrap();
                    let key = headers["Idempotency-Key"].to_str().unwrap().to_owned();
                    let mismatch = calls
                        .iter()
                        .any(|(old_key, old_body)| old_key == &key && old_body != &body);
                    calls.push((key, body));
                    if mismatch {
                        (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({"error":{"type":"idempotency_error"}})),
                        )
                    } else {
                        (
                            StatusCode::OK,
                            axum::Json(
                                json!({"id":"cs_retry_stub","url":"https://example.com/checkout"}),
                            ),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, stripe).await.unwrap() });
        let mut state = webhook_state(&db.pool);
        let mutable = Arc::get_mut(&mut state).unwrap();
        mutable.card_profiles = Arc::new(Profile(None));
        mutable.settings.checkout_success_url = "https://example.com/success".into();
        mutable.settings.checkout_cancel_url = "https://example.com/cancel".into();
        mutable.stripe = Some(super::super::stripe::StripeClient::new(
            "placeholder".into(),
            base,
            Outbound::for_tests(),
        ));
        let api = card_app(state.clone());
        let wallet = scratch_wallet();
        let path = "/shop-api/v1/pack-orders";
        let headers = signed_headers(&wallet, "post", path).await;
        let body = Some(json!({"packId":"credits_usd_5","source":"website"}));
        let (status, _, one) = send(&api, "POST", path, headers.clone(), body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{one}");
        // Both calls fall in the same second, so a replay that rebuilt the form, or only its
        // `expires_at`, would match the first call by chance. Move the saved expiry to a sentinel,
        // in the saved form and in what Stripe holds under the key: only a replay that sends the
        // saved form as it is matches it.
        let saved: String =
            sqlx::query_scalar("SELECT card_provider_params FROM credits.purchases")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        let expires_at: u64 = saved
            .split('&')
            .find_map(|pair| pair.strip_prefix("expires_at="))
            .expect("the saved form carries its expiry")
            .parse()
            .unwrap();
        let sentinel = saved.replace(
            &format!("expires_at={expires_at}"),
            &format!("expires_at={}", expires_at - 7),
        );
        assert_ne!(sentinel, saved);
        sqlx::query("UPDATE credits.purchases SET card_provider_params = $1")
            .bind(&sentinel)
            .execute(&db.pool)
            .await
            .unwrap();
        {
            let mut calls = seen.lock().unwrap();
            assert_eq!(calls[0].1, saved, "the first call sends the form it saves");
            calls[0].1 = sentinel.clone();
        }
        sqlx::query("UPDATE credits.packs SET title='Renamed pack' WHERE sku='credits_usd_5'")
            .execute(&db.pool)
            .await
            .unwrap();
        let changed = Some(json!({"packId":"credits_usd_5","source":"client"}));
        let (status, _, two) = send(&api, "POST", path, headers, changed).await;
        assert_eq!(status, StatusCode::OK, "{two}");
        assert_eq!(one, two);
        {
            let calls = seen.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(
                calls[0], calls[1],
                "Stripe receives identical parameters and key"
            );
            assert_eq!(
                calls[1].1, sentinel,
                "the replay sends the saved form, byte for byte"
            );
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.purchases")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
        // A rejected retry cannot release an already chargeable checkout.
        let id: i64 = sqlx::query_scalar("SELECT id FROM credits.purchases")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        state
            .credits
            .retire_card_failure(id, &ApiError::CardProviderRejected)
            .await
            .unwrap();
        assert!(matches!(
            reserve(
                &state.credits,
                &wallet.address,
                2501,
                "still_counted",
                true,
                None,
                &settings()
            )
            .await,
            Err(ApiError::NewAccountCardLimit {
                remaining: 2500,
                ..
            })
        ));
        let event = json!({"id":"evt_saved_checkout","type":"checkout.session.completed","data":{"object":{"id":"cs_retry_stub","payment_intent":"pi_retry_stub","payment_status":"paid","amount_total":500,"currency":"usd"}}}).to_string();
        assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
        let status: String = sqlx::query_scalar("SELECT status FROM credits.purchases")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(status, "paid");
        server.abort();
        db.drop().await;
    }

    #[tokio::test]
    async fn card_age_uses_first_enrollment_instead_of_wallet_creation() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_enrolled",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let state = webhook_state(&db.pool);
        for writer in ["store", "goals"] {
            let address = scratch_wallet().address;
            sqlx::query("INSERT INTO credits.wallets(address,has_started_program,created_at) VALUES($1,false,timezone('UTC',now())-interval '8 days')").bind(&address).execute(&db.pool).await.unwrap();
            sqlx::query(
                "INSERT INTO social.subscriptions(address,email) VALUES($1,'buyer@example.org')",
            )
            .bind(&address)
            .execute(&db.pool)
            .await
            .unwrap();
            if writer == "store" {
                state.credits.mark_started(&address).await.unwrap();
            } else {
                super::super::goals::enroll(&state, &address).await.unwrap();
            }
            assert!(
                matches!(
                    reserve(
                        &state.credits,
                        &address,
                        5000,
                        &unique("new_enrollment"),
                        true,
                        None,
                        &settings()
                    )
                    .await,
                    Err(ApiError::NewAccountCardLimit { .. })
                ),
                "{writer}"
            );
            sqlx::query("UPDATE credits.wallets SET enrolled_at=timezone('UTC',now())-interval '8 days' WHERE address=$1").bind(&address).execute(&db.pool).await.unwrap();
            if writer == "store" {
                state.credits.mark_started(&address).await.unwrap();
            } else {
                super::super::goals::enroll(&state, &address).await.unwrap();
            }
            assert!(
                reserve(
                    &state.credits,
                    &address,
                    5000,
                    &unique("old_enrollment"),
                    true,
                    None,
                    &settings()
                )
                .await
                .is_ok()
            );
        }
        let unknown = scratch_wallet().address;
        sqlx::query("INSERT INTO credits.wallets(address,created_at) VALUES($1,timezone('UTC',now())-interval '8 days')").bind(&unknown).execute(&db.pool).await.unwrap();
        assert!(
            reserve(
                &state.credits,
                &unknown,
                5000,
                "unknown_enrollment",
                true,
                None,
                &settings()
            )
            .await
            .is_err()
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn card_retryable_failures_stay_reserved_and_settle_but_cancellation_releases() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_failure_events",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let state = webhook_state(&db.pool);
        let api = card_app(state.clone());
        let address = scratch_wallet().address;
        let r = reserve(
            &state.credits,
            &address,
            2000,
            "failed_attempt",
            false,
            None,
            &settings(),
        )
        .await
        .unwrap();
        state
            .credits
            .attach_card_provider(r.id, "pi_attempt", false)
            .await
            .unwrap();
        // An old reservation is not evidence of an old payment.
        sqlx::query("UPDATE credits.purchases SET created_at=timezone('UTC',now())-interval '8 days' WHERE id=$1").bind(r.id).execute(&db.pool).await.unwrap();
        for (id, kind) in [
            ("evt_attempt_failed", "payment_intent.payment_failed"),
            ("evt_attempt_paid", "payment_intent.succeeded"),
            ("evt_delayed_failure", "payment_intent.payment_failed"),
        ] {
            let event=json!({"id":id,"type":kind,"data":{"object":{"id":"pi_attempt","amount":2000,"currency":"usd"}}}).to_string();
            assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
            assert!(matches!(
                reserve(
                    &state.credits,
                    &address,
                    1001,
                    &unique("held_failure"),
                    false,
                    None,
                    &settings()
                )
                .await,
                Err(ApiError::NewAccountCardLimit {
                    remaining: 1000,
                    ..
                })
            ));
        }
        let paid: (String,bool) = sqlx::query_as("SELECT status,paid_at > timezone('UTC',now())-interval '1 minute' FROM credits.purchases WHERE id=$1").bind(r.id).fetch_one(&db.pool).await.unwrap();
        assert_eq!(paid, ("paid".into(), true));
        let other = scratch_wallet().address;
        let r = reserve(
            &state.credits,
            &other,
            3000,
            "canceled_attempt",
            false,
            None,
            &settings(),
        )
        .await
        .unwrap();
        state
            .credits
            .attach_card_provider(r.id, "pi_cancel", false)
            .await
            .unwrap();
        for id in ["evt_cancel_once", "evt_cancel_twice"] {
            let event=json!({"id":id,"type":"payment_intent.canceled","data":{"object":{"id":"pi_cancel","status":"canceled"}}}).to_string();
            assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
        }
        assert!(
            reserve(
                &state.credits,
                &other,
                3000,
                "after_canceled",
                false,
                None,
                &settings()
            )
            .await
            .is_ok()
        );
        db.drop().await;
    }

    #[tokio::test]
    async fn card_imported_disputes_block_without_reversing_money_again() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_imported",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let state = webhook_state(&db.pool);
        let api = card_app(state.clone());
        for (outcome, inquiry, allowed) in [
            ("lost", false, false),
            ("charge_refunded", false, false),
            ("unexpected", false, false),
            ("won", false, true),
            ("lost", true, true),
        ] {
            let address = scratch_wallet().address;
            let pi = unique("pi_import");
            sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status,stripe_payment_intent,refunded_cents,revoked_credits,paid_at) VALUES($1,'imported',50,500,'usd','refunded',$2,500,50,timezone('UTC',now())-interval '8 days')").bind(&address).bind(&pi).execute(&db.pool).await.unwrap();
            let mut tx = db.pool.begin().await.unwrap();
            sqlx::raw_sql("CREATE TEMP TABLE stage(payment_intent_id text,dispute_id text,outcome text,inquiry boolean,updated_at timestamptz) ON COMMIT DROP").execute(&mut *tx).await.unwrap();
            sqlx::query("INSERT INTO stage VALUES($1,$2,$3,$4,now())")
                .bind(&pi)
                .bind(format!("dp_{pi}"))
                .bind(outcome)
                .bind(inquiry)
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::raw_sql(include_str!(concat!(
                env!("DCL_ONE_ROOT"),
                "/tooling/migration/sources/credits-server/card_dispute.load.sql"
            )))
            .execute(&mut *tx)
            .await
            .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                reserve(
                    &state.credits,
                    &address,
                    500,
                    &unique("import_request"),
                    false,
                    None,
                    &settings()
                )
                .await
                .is_ok(),
                allowed,
                "{outcome} inquiry={inquiry}"
            );
            if !allowed || outcome == "won" {
                if outcome == "won" {
                    sqlx::query("UPDATE credits.purchases SET status='paid', refunded_cents=0, revoked_credits=0 WHERE stripe_payment_intent=$1").bind(&pi).execute(&db.pool).await.unwrap();
                }
                let event=json!({"id":unique("evt_import"),"type":"charge.dispute.funds_withdrawn","data":{"object":{"id":format!("dp_{pi}"),"payment_intent":pi,"status":"lost","amount":500,"currency":"usd"}}}).to_string();
                assert_eq!(deliver(&api, &event).await.0, StatusCode::OK);
                let count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM credits.ledger WHERE address=$1")
                        .bind(&address)
                        .fetch_one(&db.pool)
                        .await
                        .unwrap();
                assert_eq!(count, 0, "imported reversal never debits again");
                if outcome == "won" {
                    let status: String = sqlx::query_scalar(
                        "SELECT status FROM credits.purchases WHERE stripe_payment_intent=$1",
                    )
                    .bind(&pi)
                    .fetch_one(&db.pool)
                    .await
                    .unwrap();
                    assert_eq!(
                        status, "paid",
                        "a delayed withdrawal cannot undo an imported win"
                    );
                    assert!(
                        reserve(
                            &state.credits,
                            &address,
                            500,
                            &unique("after_imported_win"),
                            false,
                            None,
                            &settings()
                        )
                        .await
                        .is_ok()
                    );
                }
            }
        }
        db.drop().await;
    }

    #[tokio::test]
    async fn card_admission_covers_both_handlers_and_all_aliases_before_stripe() {
        let Some(db) = crate::db::scratch::OwnedDatabase::new(
            "card_routes",
            crate::db::scratch::Schema::Full,
            5,
        )
        .await
        else {
            return;
        };
        let mut state = webhook_state(&db.pool);
        let state_mut = Arc::get_mut(&mut state).unwrap();
        state_mut.card_profiles = Arc::new(Profile(None));
        state_mut.stripe = Some(super::super::stripe::StripeClient::new(
            "placeholder".into(),
            "http://127.0.0.1:1".into(),
            Outbound::for_tests(),
        ));
        state_mut.settings.checkout_success_url = "https://example.com/success".into();
        state_mut.settings.checkout_cancel_url = "https://example.com/cancel".into();
        let api = card_app(state.clone());
        let wallet = scratch_wallet();
        for (path, body) in [
            (
                "/credits/credits/checkout",
                Some(json!({"packId":"credits_usd_50"})),
            ),
            (
                "/shop-api/v1/pack-orders",
                Some(json!({"packId":"credits_usd_50"})),
            ),
            ("/credits/packs/credits_usd_50/intent", None),
            ("/shop-api/v1/packs/credits_usd_50/payment-intents", None),
        ] {
            let (status, out) = call(&api, &wallet, "post", path, &[], body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {out}");
            assert_eq!(out["code"], "NEW_ACCOUNT_CARD_LIMIT");
            assert_eq!(out["dailyLimitUsdCents"], 3000);
            assert_eq!(out["weeklyLimitUsdCents"], 10000);
            assert_eq!(out["remainingUsdCents"], 3000);
        }
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.purchases")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        sqlx::query("INSERT INTO credits.purchases(address,sku,credits,amount_cents,currency,status) VALUES ($1,'dispute',50,500,'usd','disputed')").bind(&wallet.address).execute(&db.pool).await.unwrap();
        for (path, body) in [
            (
                "/credits/credits/checkout",
                Some(json!({"packId":"credits_usd_5"})),
            ),
            (
                "/shop-api/v1/pack-orders",
                Some(json!({"packId":"credits_usd_5"})),
            ),
            ("/credits/packs/credits_usd_5/intent", None),
            ("/shop-api/v1/packs/credits_usd_5/payment-intents", None),
        ] {
            let (status, out) = call(&api, &wallet, "post", path, &[], body).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {out}");
            assert!(out["message"].as_str().unwrap().contains("dispute"));
        }
        db.drop().await;
    }
}
