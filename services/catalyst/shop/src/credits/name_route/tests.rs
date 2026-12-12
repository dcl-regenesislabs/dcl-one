//! A NAME paid with credits, through the routers as `serve` mounts them over a
//! database of the test's own: the NAME credit, the route the node checks and
//! co-signs over Across's recorded answer (made out to this node's executor and
//! the signer), the relay's acceptance of that call exactly once, and every
//! refusal before anything is stored or signed.

use std::sync::{Arc, Mutex};

use alloy::signers::local::PrivateKeySigner;
use alloy_primitives::{Address, B256, U256, address};
use alloy_sol_types::SolCall;
use async_trait::async_trait;
use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::across::{Quote, QuoteRequest, Quotes};
use super::route::{self, POLYGON_TO_ETHEREUM, Pins, SwapAndDepositData};
use super::route_tests::{RATE_AT_QUOTE, rebound};
use super::{Availability, NameHolders, NameRoutes, Settings as RouteSettings, TEST_EXECUTOR};
use crate::credits::digest::{ExternalCallIdentity, parse_bytes32};
use crate::credits::settlement::{FixedGate, IssuanceGate};
use crate::credits::tests::{
    FakeMarket, MockPayments, OwnDatabase, Wallet, app, call, scratch_wallet, seed_wallet, send,
    signed_headers,
};
use crate::credits::{RawSettings, Settings, SharedState, State};
use crate::guards::relay::guard_meta_transaction;
use crate::http::Outbound;
use crate::policy_entry::{DCL_ONE_POLYGON_MANAGER, EXECUTOR_EXECUTE_SELECTOR, credits_abi};

const NAME: &str = "dclonefixture1";
const RECOVERY: Address = address!("0x00000000000000000000000000000000000000ee");
/// 100 MANA at 0.05 USD: 5 USD, 50 credits.
const NAME_CENTS: i64 = 500;
const LEGACY: &str = "/credits/credits-name-route";
const CANONICAL: &str = "/shop-api/v1/names/credit-route";

fn manager() -> String {
    format!("{DCL_ONE_POLYGON_MANAGER:#x}")
}

fn now_s() -> u64 {
    u64::try_from(chrono::Utc::now().timestamp()).unwrap()
}

/// Across, answering with its recorded route made out to the request.
#[derive(Default)]
struct Recorded {
    asked: Mutex<Vec<QuoteRequest>>,
    /// Applied to the route before it is answered.
    change: Mutex<Option<fn(&mut SwapAndDepositData)>>,
    /// Seconds from now the quote expires at.
    expires_in: Mutex<Option<u64>>,
    down: Mutex<bool>,
}

#[async_trait]
impl Quotes for Recorded {
    async fn swap_approval(&self, pins: &Pins, request: &QuoteRequest) -> Result<Quote, String> {
        self.asked.lock().unwrap().push(request.clone());
        if *self.down.lock().unwrap() {
            return Err("Across answered 500".to_string());
        }
        let change = *self.change.lock().unwrap();
        let fill_deadline = u32::try_from(now_s() + 6 * 3600).unwrap();
        let data = rebound(
            request.executor,
            request.recovery,
            &request.name,
            request.beneficiary,
            fill_deadline,
            |swap| {
                if let Some(change) = change {
                    change(swap);
                }
            },
        );
        Ok(Quote {
            id: "n8vjs-test".to_string(),
            to: pins.periphery,
            chain_id: pins.origin_chain_id,
            data,
            expires_at: Some(now_s() + self.expires_in.lock().unwrap().unwrap_or(300)),
            expected_fill_time: 7,
        })
    }
}

/// The names index: the labels in it are held, any case.
#[derive(Default)]
struct Held(Mutex<Vec<String>>, Mutex<bool>);

#[async_trait]
impl NameHolders for Held {
    async fn is_held(&self, label: &str) -> Result<bool, String> {
        if *self.1.lock().unwrap() {
            return Err("the names index is stale".to_string());
        }
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|held| held.eq_ignore_ascii_case(label)))
    }
}

/// A manager that issues purchase credits and allows no NAME route.
struct NoNameRoutes;

#[async_trait]
impl IssuanceGate for NoNameRoutes {
    async fn check(&self, _manager: Address, _signer: Address) -> Result<(), String> {
        Ok(())
    }

    async fn check_publication(&self, _: Address, _: Address, _: Address) -> Result<(), String> {
        Ok(())
    }

    async fn check_name_route(
        &self,
        _: Address,
        _: Address,
        executor: Address,
        _: Address,
    ) -> Result<(), String> {
        Err(format!(
            "the manager does not allow execute on the NAME executor {executor:#x}"
        ))
    }
}

fn settings(
    recovery: Option<Address>,
    co_signer_key: Option<String>,
    signer_key: String,
) -> Settings {
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key),
        credits_external_call_signer_key: co_signer_key,
        credits_manager_contract: Some(manager()),
        name_route_recovery: recovery.map(|r| format!("{r:#x}")),
        name_route_across_api_url: super::across::DEFAULT_API_URL.to_string(),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = crate::credits::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(manager()),
        ..crate::credits::usage::Settings::default()
    };
    settings
}

fn key() -> (String, Address) {
    let signer = PrivateKeySigner::random();
    (hex::encode(signer.to_bytes()), signer.address())
}

struct Lane {
    _db: OwnDatabase,
    pool: PgPool,
    app: Router,
    buyer: Wallet,
    co_signer: Address,
    across: Arc<Recorded>,
    held: Arc<Held>,
}

#[derive(Default)]
struct Without {
    recovery: bool,
    name_route_grant: bool,
}

async fn lane(without: Without) -> Option<Lane> {
    let db = OwnDatabase::create("name_route").await?;
    let pool = db.pool.clone();
    let (signer_key, _) = key();
    let (co_signer_key, co_signer) = key();
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(manager())
        .execute(&pool)
        .await
        .unwrap();
    let across = Arc::new(Recorded::default());
    let held = Arc::new(Held::default());
    let gate: Arc<dyn IssuanceGate> = if without.name_route_grant {
        Arc::new(NoNameRoutes)
    } else {
        Arc::new(FixedGate(Ok(())))
    };
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings(
                (!without.recovery).then_some(RECOVERY),
                Some(co_signer_key),
                signer_key,
            ),
            Arc::new(FakeMarket::default().with_mana_usd("0.05")),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(gate)
        .with_name_route_quotes(across.clone())
        .with_name_holders(held.clone()),
    );
    let buyer = scratch_wallet();
    seed_wallet(&pool, &buyer.address, "0", "3000").await;
    let app = app(state.clone()).nest("/shop-api", crate::credits::shop_router(state));
    Some(Lane {
        _db: db,
        pool,
        app,
        buyer,
        co_signer,
        across,
        held,
    })
}

async fn route(lane: &Lane, path: &str, query: &str) -> (StatusCode, Value) {
    let headers = signed_headers(&lane.buyer, "get", path).await;
    let (status, _, body) = send(&lane.app, "GET", &format!("{path}?{query}"), headers, None).await;
    (status, body)
}

async fn name_credit(lane: &Lane, name: &str) -> (StatusCode, Value) {
    call(
        &lane.app,
        &lane.buyer,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(json!({ "usdPriceCents": NAME_CENTS, "name": name })),
    )
    .await
}

async fn authorizations(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.authorizations")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.name_routes")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The external call a route answer names, as the manager hashes it.
fn sent(sender: Address, answer: &Value) -> ExternalCallIdentity {
    let call = &answer["externalCall"];
    let bytes =
        |field: &str| hex::decode(call[field].as_str().unwrap().trim_start_matches("0x")).unwrap();
    ExternalCallIdentity {
        sender,
        chain_id: 137,
        manager: DCL_ONE_POLYGON_MANAGER,
        target: call["target"].as_str().unwrap().parse().unwrap(),
        selector: bytes("selector").try_into().unwrap(),
        data: bytes("data"),
        expires_at: U256::from(call["expiresAt"].as_u64().unwrap()),
        salt: parse_bytes32(call["salt"].as_str().unwrap()).unwrap(),
    }
}

#[derive(Clone)]
struct UseCredits {
    sender: String,
    args: credits_abi::UseCreditsArgs,
}

impl UseCredits {
    fn new(sender: &str, credit: &Value, call: &ExternalCallIdentity) -> Self {
        let credit = &credit["credit"];
        let value = U256::from_str_radix(credit["amount"].as_str().unwrap(), 10).unwrap();
        Self {
            sender: sender.to_string(),
            args: credits_abi::UseCreditsArgs {
                credits: vec![credits_abi::Credit {
                    value,
                    expiresAt: U256::from(credit["expiresAt"].as_u64().unwrap()),
                    salt: parse_bytes32(credit["id"].as_str().unwrap()).unwrap(),
                }],
                creditsSignatures: vec![Default::default()],
                externalCall: credits_abi::ExternalCall {
                    target: call.target,
                    selector: call.selector.into(),
                    data: call.data.clone().into(),
                    expiresAt: call.expires_at,
                    salt: call.salt,
                },
                customExternalCallSignature: Default::default(),
                maxUncreditedValue: U256::ZERO,
                maxCreditedValue: value.min(route::NAME_PRICE_WEI),
            },
        }
    }

    fn with(&self, change: impl FnOnce(&mut credits_abi::UseCreditsArgs)) -> Self {
        let mut changed = self.clone();
        change(&mut changed.args);
        changed
    }

    async fn relayed(&self, pool: &PgPool) -> Result<(), String> {
        let inner = credits_abi::useCreditsCall {
            _args: self.args.clone(),
        }
        .abi_encode();
        let meta = crate::evm::abi::executeMetaTransactionCall {
            userAddress: self.sender.parse().unwrap(),
            functionSignature: inner.into(),
            sigR: B256::ZERO,
            sigS: B256::ZERO,
            sigV: 27,
        };
        guard_meta_transaction(
            pool,
            137,
            &self.sender,
            &manager(),
            &format!("0x{}", hex::encode(meta.abi_encode())),
        )
        .await
        .map_err(|e| e.to_string())
    }
}

#[tokio::test]
async fn a_name_credit_pays_through_a_route_the_node_checked_signed_and_relays_once() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, credit) = name_credit(&lane, NAME).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a NAME credit is issued while NAME routes are on: {credit}"
    );
    assert_eq!(credit["usdCents"], NAME_CENTS);
    let line: (String, String, i64) = sqlx::query_as(
        "SELECT sale_kind, registered_name, asset_chain_id FROM credits.authorization_lines",
    )
    .fetch_one(&lane.pool)
    .await
    .unwrap();
    assert_eq!(
        line,
        ("primary_name_registration".to_string(), NAME.to_string(), 1),
        "the credit's one line is the NAME"
    );

    let (status, answer) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let buyer: Address = lane.buyer.address.parse().unwrap();
    let asked = lane.across.asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        vec![QuoteRequest {
            executor: TEST_EXECUTOR,
            recovery: RECOVERY,
            name: NAME.to_string(),
            beneficiary: buyer,
        }],
        "one quote, for this node's executor, recovery address, the NAME and the signer"
    );
    assert_eq!(
        answer["externalCall"]["target"],
        format!("{TEST_EXECUTOR:#x}")
    );
    assert_eq!(
        answer["externalCall"]["selector"],
        format!("0x{}", hex::encode(EXECUTOR_EXECUTE_SELECTOR))
    );
    assert_eq!(answer["provider"], "across");
    assert_eq!(answer["fromChainId"], "137");
    assert_eq!(answer["toChainId"], "1");
    assert_eq!(answer["quoteId"], "n8vjs-test");
    let call = sent(buyer, &answer);
    assert_eq!(
        call.salt[..16],
        route::binding(NAME, buyer)[..],
        "the salt's first half binds the NAME and the beneficiary"
    );
    let expires = u64::try_from(call.expires_at).unwrap();
    assert!(
        (now_s() + 290..=now_s() + 300).contains(&expires),
        "the quote's expiry, under the route's TTL"
    );
    let signature: alloy_primitives::Signature = answer["customExternalCallSignature"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        signature
            .recover_address_from_msg(call.hash().as_slice())
            .unwrap(),
        lane.co_signer,
        "co-signed by the external-call signer over the manager's own hash"
    );
    let (hash, sender, name, relayed): (String, String, String, Option<chrono::NaiveDateTime>) =
        sqlx::query_as("SELECT call_hash, sender, name, relayed_at FROM credits.name_routes")
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(
        (hash, sender, name.as_str(), relayed),
        (
            crate::credits::digest::bytes32_hex(call.hash()),
            lane.buyer.address.clone(),
            NAME,
            None
        )
    );

    let relay = UseCredits::new(&lane.buyer.address, &credit, &call);
    for (refused, why) in [
        (
            relay.with(|a| a.maxUncreditedValue = U256::from(1u8)),
            "MANA beyond what the credit leaves of the NAME price",
        ),
        (
            relay.with(|a| a.maxCreditedValue = a.credits[0].value + U256::from(1u8)),
            "more credit than the credit holds",
        ),
        (
            relay.with(|a| {
                a.credits.push(a.credits[0].clone());
                a.creditsSignatures.push(Default::default());
            }),
            "a second credit",
        ),
        (
            relay.with(|a| a.externalCall.expiresAt += U256::from(1u8)),
            "a call that is not the signed one",
        ),
        (
            relay.with(|a| a.credits[0].salt = B256::repeat_byte(7)),
            "a credit this node did not issue",
        ),
        (
            relay.with(|a| a.credits[0].value += U256::from(1u8)),
            "a credit worth other than what was authorized",
        ),
        (
            relay.with(|a| a.credits[0].expiresAt += U256::from(1u8)),
            "a credit expiring other than when it was authorized",
        ),
    ] {
        let result = refused.relayed(&lane.pool).await;
        assert!(result.is_err(), "{why} is refused");
    }
    let mut other = relay.clone();
    other.sender = scratch_wallet().address;
    assert!(
        other.relayed(&lane.pool).await.is_err(),
        "another sender's relay is refused"
    );

    // The credit's authorization as issued: still authorized, the sender's, on this chain and manager.
    let id = credit["credit"]["id"].as_str().unwrap();
    for (change, why) in [
        (
            "UPDATE credits.authorizations SET status = 'consumed' WHERE id = $1",
            "a credit no longer authorized",
        ),
        (
            "UPDATE credits.authorizations SET address = '0x00000000000000000000000000000000000000ee' WHERE id = $1",
            "another account's credit",
        ),
        (
            "UPDATE credits.authorizations SET contract = '0x0000000000000000000000000000000000000c0d' WHERE id = $1",
            "a credit on another manager",
        ),
        (
            "UPDATE credits.authorizations SET chain_id = 80002 WHERE id = $1",
            "a credit on another chain",
        ),
    ] {
        let issued: (String, String, String, i64) = sqlx::query_as(
            "SELECT status, address, contract, chain_id FROM credits.authorizations WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&lane.pool)
        .await
        .unwrap();
        sqlx::query(change)
            .bind(id)
            .execute(&lane.pool)
            .await
            .unwrap();
        assert!(relay.relayed(&lane.pool).await.is_err(), "{why} is refused");
        sqlx::query(
            "UPDATE credits.authorizations SET status = $2, address = $3, contract = $4, chain_id = $5 \
             WHERE id = $1",
        )
        .bind(id)
        .bind(&issued.0)
        .bind(&issued.1)
        .bind(&issued.2)
        .bind(issued.3)
        .execute(&lane.pool)
        .await
        .unwrap();
    }

    // An authorization past its expiry, even when the relayed credit names that expiry.
    let issued_expiry: chrono::NaiveDateTime =
        sqlx::query_scalar("SELECT expires_at FROM credits.authorizations WHERE id = $1")
            .bind(id)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    let past = now_s() - 60;
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE id = $1")
        .bind(id)
        .bind(
            chrono::DateTime::from_timestamp(i64::try_from(past).unwrap(), 0)
                .unwrap()
                .naive_utc(),
        )
        .execute(&lane.pool)
        .await
        .unwrap();
    assert!(
        relay
            .with(|a| a.credits[0].expiresAt = U256::from(past))
            .relayed(&lane.pool)
            .await
            .is_err(),
        "an expired credit is refused"
    );
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE id = $1")
        .bind(id)
        .bind(issued_expiry)
        .execute(&lane.pool)
        .await
        .unwrap();

    // A line naming the NAME covers the route only as a NAME registration.
    for kind in ["primary_mint", "primary_name_registration"] {
        sqlx::query(
            "UPDATE credits.authorization_lines SET sale_kind = $2 WHERE authorization_id = $1",
        )
        .bind(id)
        .bind(kind)
        .execute(&lane.pool)
        .await
        .unwrap();
        if kind == "primary_mint" {
            assert!(
                relay.relayed(&lane.pool).await.is_err(),
                "a credit whose line is not a NAME registration is refused"
            );
        }
    }

    relay.relayed(&lane.pool).await.unwrap();
    let relayed: Option<chrono::NaiveDateTime> =
        sqlx::query_scalar("SELECT relayed_at FROM credits.name_routes")
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert!(relayed.is_some(), "the route is marked relayed");
    let again = relay.relayed(&lane.pool).await.unwrap_err();
    assert!(
        again.contains("NAME executor"),
        "a route relays once: {again}"
    );

    // The canonical path answers the same route shape, for a new quote.
    let (status, answer) = route(
        &lane,
        CANONICAL,
        &format!("name={NAME}&chainId=137&provider=across"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_ne!(
        sent(buyer, &answer).salt,
        call.salt,
        "every route has its own salt"
    );
    assert_eq!(stored(&lane.pool).await, 2);
}

#[tokio::test]
async fn a_route_expires_within_its_ttl_whatever_the_quote_says() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    *lane.across.expires_in.lock().unwrap() = Some(3_600);
    let (status, answer) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let expires = answer["externalCall"]["expiresAt"].as_u64().unwrap();
    assert!(
        (now_s() + super::ROUTE_TTL_SECS - 10..=now_s() + super::ROUTE_TTL_SECS).contains(&expires),
        "a quote valid for an hour makes a route valid for the TTL: {expires}"
    );
}

#[tokio::test]
async fn a_route_for_another_name_than_the_credit_is_not_relayed() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, credit) = name_credit(&lane, "othername").await;
    assert_eq!(status, StatusCode::OK, "{credit}");
    let (status, answer) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let buyer: Address = lane.buyer.address.parse().unwrap();
    let relay = UseCredits::new(&lane.buyer.address, &credit, &sent(buyer, &answer));
    assert!(
        relay.relayed(&lane.pool).await.is_err(),
        "a credit for another NAME pays no route"
    );
    let relayed: Option<chrono::NaiveDateTime> =
        sqlx::query_scalar("SELECT relayed_at FROM credits.name_routes")
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(relayed, None, "the refused relay left the route unspent");
}

#[tokio::test]
async fn an_expired_route_is_not_relayed_and_the_tick_purges_it_a_day_later() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (_, credit) = name_credit(&lane, NAME).await;
    let (status, answer) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let buyer: Address = lane.buyer.address.parse().unwrap();
    sqlx::query(
        "UPDATE credits.name_routes SET expires_at = timezone('UTC', now()) - interval '1 second'",
    )
    .execute(&lane.pool)
    .await
    .unwrap();
    let relay = UseCredits::new(&lane.buyer.address, &credit, &sent(buyer, &answer));
    assert!(
        relay.relayed(&lane.pool).await.is_err(),
        "an expired route is refused"
    );

    let credits = crate::credits::store::Credits::new(lane.pool.clone());
    crate::credits::maintenance::run_once(&credits)
        .await
        .unwrap();
    assert_eq!(
        stored(&lane.pool).await,
        1,
        "kept for a day past its expiry"
    );
    sqlx::query(
        "UPDATE credits.name_routes SET expires_at = timezone('UTC', now()) - interval '25 hours'",
    )
    .execute(&lane.pool)
    .await
    .unwrap();
    crate::credits::maintenance::run_once(&credits)
        .await
        .unwrap();
    assert_eq!(stored(&lane.pool).await, 0, "purged a day past its expiry");
}

#[tokio::test]
async fn a_route_is_refused_before_anything_is_quoted_stored_or_signed() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    for (query, expected, why) in [
        (
            format!("name={NAME}&chainId=137&provider=axelar"),
            StatusCode::BAD_REQUEST,
            "another provider",
        ),
        (format!("name={NAME}"), StatusCode::BAD_REQUEST, "no chain"),
        (
            format!("name={NAME}&chainId=1"),
            StatusCode::BAD_REQUEST,
            "Ethereum as the origin",
        ),
        (
            "name=a&chainId=137".to_string(),
            StatusCode::BAD_REQUEST,
            "a one-letter NAME",
        ),
        (
            "name=no%20space&chainId=137".to_string(),
            StatusCode::BAD_REQUEST,
            "a NAME with a space",
        ),
        (
            "name=%C3%B1and%C3%BA&chainId=137".to_string(),
            StatusCode::BAD_REQUEST,
            "a non-ASCII NAME",
        ),
    ] {
        let (status, v) = route(&lane, LEGACY, &query).await;
        assert_eq!(status, expected, "{why}: {v}");
    }
    let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=80002")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("NAMES_DISABLED")),
        "{v}"
    );

    lane.held.0.lock().unwrap().push(NAME.to_uppercase());
    let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a held NAME, any case: {v}"
    );
    let (status, v) = name_credit(&lane, NAME).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "no credit for a held NAME: {v}"
    );
    lane.held.0.lock().unwrap().clear();

    *lane.held.1.lock().unwrap() = true;
    let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("ROUTE_UNAVAILABLE")),
        "{v}"
    );
    *lane.held.1.lock().unwrap() = false;

    assert!(
        lane.across.asked.lock().unwrap().is_empty(),
        "nothing was quoted"
    );
    assert_eq!(stored(&lane.pool).await, 0, "nothing was stored");
    assert_eq!(authorizations(&lane.pool).await, 0, "nothing was pledged");
}

#[tokio::test]
async fn a_route_that_fails_a_check_is_answered_unavailable_and_never_signed() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    type Case = (fn(&mut SwapAndDepositData), &'static str, &'static str);
    let cases: [Case; 3] = [
        (
            |swap| swap.swapTokenAmount += alloy_primitives::uint!(40_000_000_000_000_000_000_U256),
            "ROUTE_COST_TOO_HIGH",
            "an overhead over the cap",
        ),
        (
            |swap| swap.depositData.depositor = Address::repeat_byte(9),
            "ROUTE_UNAVAILABLE",
            "another depositor",
        ),
        (
            |swap| {
                swap.depositData.outputAmount = U256::from(1u8);
                swap.minExpectedInputTokenAmount = U256::from(1u8);
            },
            "ROUTE_UNAVAILABLE",
            "a deposit worth nothing at the feed",
        ),
    ];
    for (change, code, why) in cases {
        *lane.across.change.lock().unwrap() = Some(change);
        let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
        assert_eq!(
            (status, v["code"].as_str()),
            (StatusCode::SERVICE_UNAVAILABLE, Some(code)),
            "{why}: {v}"
        );
    }
    *lane.across.change.lock().unwrap() = None;
    *lane.across.expires_in.lock().unwrap() = Some(30);
    let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("ROUTE_UNAVAILABLE")),
        "a quote about to expire: {v}"
    );
    *lane.across.expires_in.lock().unwrap() = None;
    *lane.across.down.lock().unwrap() = true;
    let (status, v) = route(&lane, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        (status, v["code"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("ROUTE_UNAVAILABLE")),
        "Across down: {v}"
    );
    assert_eq!(stored(&lane.pool).await, 0, "no refused route was stored");
}

#[tokio::test]
async fn without_a_recovery_address_or_the_managers_grant_no_route_and_no_name_credit() {
    let Some(off) = lane(Without {
        recovery: true,
        ..Without::default()
    })
    .await
    else {
        return;
    };
    let (status, v) = route(&off, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        (status, v["source"].as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some(super::SOURCE)),
        "{v}"
    );
    let (status, v) = name_credit(&off, NAME).await;
    assert_eq!(
        (status, v["source"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some(crate::credits::batch::NAME_EXECUTOR_SOURCE)
        ),
        "{v}"
    );
    assert_eq!(authorizations(&off.pool).await, 0, "nothing was pledged");

    let Some(ungranted) = lane(Without {
        name_route_grant: true,
        ..Without::default()
    })
    .await
    else {
        return;
    };
    let (status, v) = route(&ungranted, LEGACY, &format!("name={NAME}&chainId=137")).await;
    assert_eq!(
        (status, v["source"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some(crate::credits::settlement::GATE_SOURCE)
        ),
        "{v}"
    );
    assert!(ungranted.across.asked.lock().unwrap().is_empty());
}

#[test]
fn routes_are_off_until_fully_configured() {
    let (signer_key, _) = key();
    let (co_signer_key, _) = key();
    let quotes: Arc<dyn Quotes> = Arc::new(Recorded::default());
    let on = |settings: &Settings| {
        matches!(
            NameRoutes::configured(settings, quotes.clone()),
            Availability::On(_)
        )
    };
    let full = settings(
        Some(RECOVERY),
        Some(co_signer_key.clone()),
        signer_key.clone(),
    );
    match NameRoutes::configured(&full, quotes.clone()) {
        Availability::On(routes) => {
            assert_eq!(
                (routes.executor, routes.manager, routes.recovery),
                (TEST_EXECUTOR, DCL_ONE_POLYGON_MANAGER, RECOVERY)
            );
            assert_eq!(routes.tag, route::integrator_tag([0xdc, 0x1d]));
        }
        Availability::Off(why) => panic!("{why}"),
    }
    assert!(
        !on(&settings(
            None,
            Some(co_signer_key.clone()),
            signer_key.clone()
        )),
        "no recovery address"
    );
    assert!(
        !on(&settings(Some(RECOVERY), None, signer_key.clone())),
        "no external-call signer"
    );
    let mut amoy = full.clone();
    amoy.usage.chain_id = 80002;
    assert!(!on(&amoy), "Polygon only");
    let mut shared = full.clone();
    shared.credits_manager_contract =
        Some("0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5".to_string());
    assert!(!on(&shared), "a shared upstream manager");
    let mut closed = full;
    closed.credits_onchain_authorize_enabled = false;
    assert!(!on(&closed), "authorization off");
}

#[test]
fn the_executor_comes_from_the_registry_beside_dcl_ones_manager() {
    assert_eq!(
        super::registry_executor(137, DCL_ONE_POLYGON_MANAGER),
        Some(TEST_EXECUTOR)
    );
    assert_eq!(
        super::registry_executor(137, address!("0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5")),
        None,
        "never paired with another manager"
    );
    assert_eq!(super::registry_executor(1, DCL_ONE_POLYGON_MANAGER), None);
    for upstream in crate::policy_entry::passthrough_executors(crate::types::ChainId::POLYGON) {
        assert!(
            !super::registry_executors(137).contains(upstream),
            "never a shared upstream executor"
        );
    }
}

#[test]
fn the_settings_refuse_what_could_overpay_or_leak() {
    let url = super::across::DEFAULT_API_URL;
    let ok = RouteSettings::parse(
        Some("0x00000000000000000000000000000000000000EE"),
        "https://app.across.to/api/",
        "0xdc1d",
        40,
        1000,
    )
    .unwrap();
    assert_eq!(ok.recovery, Some(RECOVERY));
    assert_eq!(
        ok.across_api_url.as_deref(),
        Some("https://app.across.to/api")
    );
    assert_eq!(ok.integrator_id, [0xdc, 0x1d]);
    assert_eq!(RouteSettings::default().recovery, None);
    assert_eq!(
        RouteSettings::default().across_api_url,
        None,
        "no Across outside the mirror posture"
    );
    for (recovery, url, id, overhead, bps, why) in [
        (
            Some("0x0000000000000000000000000000000000000000"),
            url,
            "0xdc1d",
            40,
            1000,
            "the zero address",
        ),
        (Some("nope"), url, "0xdc1d", 40, 1000, "not an address"),
        (
            None,
            "http://app.across.to/api",
            "0xdc1d",
            40,
            1000,
            "plain http",
        ),
        (
            None,
            "https://127.0.0.1/api",
            "0xdc1d",
            40,
            1000,
            "a private host",
        ),
        (None, url, "dc1d", 40, 1000, "no 0x"),
        (None, url, "0xdc1d00", 40, 1000, "three bytes"),
        (None, url, "0xdc1d", 0, 1000, "no overhead"),
        (None, url, "0xdc1d", 100, 1000, "a second NAME's worth"),
        (None, url, "0xdc1d", 40, 5001, "over half the NAME"),
    ] {
        assert!(
            RouteSettings::parse(recovery, url, id, overhead, bps).is_err(),
            "{why}"
        );
    }
}

#[test]
fn only_dcl_ones_executor_decodes_as_a_name_route() {
    use crate::types::{ChainId, CustomEffect, ExternalCall};
    let effect = |target: Address, selector: [u8; 4]| {
        let data = credits_abi::useCreditsCall {
            _args: credits_abi::UseCreditsArgs {
                credits: vec![],
                creditsSignatures: vec![],
                externalCall: credits_abi::ExternalCall {
                    target,
                    selector: selector.into(),
                    data: vec![1, 2, 3].into(),
                    expiresAt: U256::ZERO,
                    salt: B256::ZERO,
                },
                customExternalCallSignature: Default::default(),
                maxUncreditedValue: U256::ZERO,
                maxCreditedValue: U256::ZERO,
            },
        }
        .abi_encode();
        match crate::policy_entry::decode_use_credits(&data, ChainId::POLYGON)
            .unwrap()
            .call
        {
            ExternalCall::Custom { effect, .. } => effect,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        effect(TEST_EXECUTOR, EXECUTOR_EXECUTE_SELECTOR),
        CustomEffect::NameRoute
    );
    assert_eq!(
        effect(TEST_EXECUTOR, [0, 0, 0, 1]),
        CustomEffect::Opaque,
        "another function"
    );
    let upstream = crate::policy_entry::passthrough_executors(ChainId::POLYGON)[1];
    assert_eq!(
        effect(upstream, EXECUTOR_EXECUTE_SELECTOR),
        CustomEffect::Opaque,
        "upstream's executor"
    );
    assert_eq!(POLYGON_TO_ETHEREUM.origin_chain_id, 137);
}

/// The Shop's pin of a NAME route (`checkName`, library/shop) is tested
/// against this vector: a route this node builds for a NAME and a buyer.
const SIGNED_ROUTE: &str = concat!(
    env!("DCL_ONE_ROOT"),
    "/services/catalyst/tests/fixtures/shop/across-name-route/signed-route.json"
);

#[test]
fn the_shops_route_vector_is_the_one_this_node_builds() {
    let name = "DclOne1";
    let beneficiary = address!("0x00000000000000000000000000000000000000be");
    let quotes: Arc<dyn Quotes> = Arc::new(Recorded::default());
    let (signer_key, _) = key();
    let (co_signer_key, _) = key();
    let Availability::On(routes) = NameRoutes::configured(
        &settings(Some(RECOVERY), Some(co_signer_key), signer_key),
        quotes,
    ) else {
        panic!("the routes are configured");
    };
    let expires_at = 1_797_100_700u64;
    let quote = Quote {
        id: "fixture".to_string(),
        to: POLYGON_TO_ETHEREUM.periphery,
        chain_id: 137,
        data: rebound(
            routes.executor,
            routes.recovery,
            name,
            beneficiary,
            1_797_120_000,
            |_| {},
        ),
        expires_at: Some(expires_at),
        expected_fill_time: 7,
    };
    // The fee buffer `issue` would sign: the one the route's own check answers.
    let terms = route::Terms {
        executor: routes.executor,
        recovery: routes.recovery,
        name: name.to_string(),
        beneficiary,
        max_overhead_wei: routes.max_overhead_wei,
        min_output_amount: route::min_output_amount(RATE_AT_QUOTE, 8, 6, routes.rate_tolerance_bps)
            .unwrap(),
        expires_at,
        tag: routes.tag,
    };
    let checked = route::check(&routes.pins, &terms, quote.to, quote.chain_id, &quote.data)
        .expect("the vector's route passes the node's checks");
    assert!(
        checked.fee_buffer_wei > route::MIN_FEE_BUFFER_WEI,
        "the recorded route needs more than the floor"
    );
    let call = super::signed_call(
        &routes,
        beneficiary,
        name,
        &quote,
        checked.fee_buffer_wei,
        expires_at,
        [0x11; 16],
    );
    let vector = json!({
        "about": "A NAME route as dcl-one's node builds it (services/catalyst/shop/src/credits/name_route), for the Shop's checkName pin. Regenerate with NAME_ROUTE_WRITE_FIXTURE=1.",
        "name": name,
        "beneficiary": format!("{beneficiary:#x}"),
        "chainId": 137,
        "creditsManager": format!("{DCL_ONE_POLYGON_MANAGER:#x}"),
        "executor": format!("{TEST_EXECUTOR:#x}"),
        "binding": format!("0x{}", hex::encode(route::binding(name, beneficiary))),
        "externalCall": super::answer(&routes, &call, "0x", &quote)["externalCall"],
        "callHash": crate::credits::digest::bytes32_hex(call.hash()),
    });
    let text = serde_json::to_string_pretty(&vector).unwrap() + "\n";
    if std::env::var_os("NAME_ROUTE_WRITE_FIXTURE").is_some() {
        std::fs::write(SIGNED_ROUTE, &text).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(SIGNED_ROUTE).unwrap_or_default(),
        text,
        "the Shop's vector drifted from the node: regenerate it with NAME_ROUTE_WRITE_FIXTURE=1"
    );
}
