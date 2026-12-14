//! A collection's publication fee paid with credits, through the routers as
//! `serve` mounts them over a database of the test's own: the authorization
//! a creator gets for their draft, every refusal before anything is reserved
//! or signed, the relay's acceptance of exactly the authorized call, and the
//! ledger line's settlement and expiry.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]

use std::sync::{Arc, Mutex};

use alloy::signers::local::PrivateKeySigner;
use alloy_primitives::{Address, B256, U256};
use alloy_sol_types::SolCall;
use async_trait::async_trait;
use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::digest::{CreditIdentity, ExternalCallIdentity, parse_bytes32, recover_credit_signer};
use super::errors::ApiError;
use super::publication::{PublicationItem, PublicationQuote, Publications, createCollectionCall};
use super::settlement::{FixedGate, IssuanceGate};
use super::tests::{
    FakeMarket, MockPayments, OwnDatabase, Wallet, app, available, call, scratch_wallet,
    seed_wallet, send, signed_headers,
};
use super::{RawSettings, Settings, SharedState, State};
use crate::guards::relay::guard_meta_transaction;
use crate::http::Outbound;
use crate::policy_entry::{DCL_ONE_AMOY_MANAGER, DCL_ONE_POLYGON_MANAGER, credits_abi};
use crate::shared::signed_fetch::Signer;
use crate::types::EvmAddress;

const LEGACY: &str = "/credits/credits/authorize-publication";
const CANONICAL: &str = "/shop-api/v1/credit-authorizations/publication";
const COLLECTION_MANAGER: &str = "0x9d32aac179153a991e832550d9f96441ea27763a";
const AMOY_COLLECTION_MANAGER: &str = "0x5309ae874fc4eb21adcd63f8b6c3f766cc3b1849";
const COLLECTION_STORE: &str = "0x214ffc0f0103735728dc66b61a22e4f163e275ae";
const FEE_CENTS: i64 = 2_005;
const CHARGED_CENTS: i64 = 2_010;
/// What the collection manager pulls for that fee at the rarities contract's
/// own price: 20.05 USD of MANA at the same 0.5 USD/MANA the shop quotes.
const SETTLES_WEI: &str = "40100000000000000000";

/// The contract a draft deploys at, as the builder derives it from the
/// publication's own arguments: one collection per set of arguments.
fn collection_of(data: &[u8]) -> EvmAddress {
    let digest = alloy_primitives::keccak256(data);
    EvmAddress::parse(&format!("0x{}", hex::encode(&digest[12..]))).unwrap()
}

/// A purchase credit's life.
const CREDIT_TTL_SECS: i64 = 300;
/// A publication credit's default life, which is the window it takes a call in.
const PUBLICATION_TTL_SECS: i64 = 1800;
/// The window the creators app signs its call for.
const APP_CALL_SECS: u64 = 900;
/// An item the lane's market sells, for a purchase credit beside the fee's.
const STORE_COLLECTION: &str = "0xeede64bfaf8055492aa500846ec7c6e6a9f533d5";

/// The shared upstream manager the mainnet mirror posture defaults to.
const SHARED_MANAGER: &str = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";

fn manager() -> String {
    format!("{DCL_ONE_POLYGON_MANAGER:#x}")
}

fn fresh_key() -> (String, Address) {
    let signer = PrivateKeySigner::random();
    (hex::encode(signer.to_bytes()), signer.address())
}

/// The builder's answer: `creator`'s draft costs [`FEE_CENTS`]; any other
/// signer is refused.
struct OneDraft {
    creator: String,
    asked: Mutex<Vec<Vec<u8>>>,
    /// What the collection manager pulls in MANA for the draft.
    settles: Mutex<String>,
}

#[async_trait]
impl Publications for OneDraft {
    async fn quote(&self, signer: &Signer, data: &[u8]) -> Result<PublicationQuote, ApiError> {
        self.asked.lock().unwrap().push(data.to_vec());
        if signer.as_str() != self.creator {
            return Err(ApiError::forbidden(
                "The publication names another wallet as its creator",
            ));
        }
        Ok(PublicationQuote {
            contract: collection_of(data),
            usd_cents: FEE_CENTS,
            mana_wei: self.settles.lock().unwrap().clone(),
        })
    }
}

/// A manager that allows no publication while it issues purchase credits.
struct PurchasesOnly;

#[async_trait]
impl IssuanceGate for PurchasesOnly {
    async fn check(&self, _manager: Address, _signer: Address) -> Result<(), String> {
        Ok(())
    }

    async fn check_publication(
        &self,
        _manager: Address,
        _signer: Address,
        collection_manager: Address,
    ) -> Result<(), String> {
        Err(format!(
            "the manager does not allow createCollection on {collection_manager:#x} as a custom external call"
        ))
    }
}

struct Lane {
    _db: OwnDatabase,
    pool: PgPool,
    state: SharedState,
    app: Router,
    creator: Wallet,
    signer: Address,
    co_signer: Address,
    quotes: Arc<OneDraft>,
}

#[derive(Default)]
struct Without {
    co_signer: bool,
    builder: bool,
    writes: bool,
    publication_grants: bool,
    /// `CREDITS_PUBLICATION_TTL_SECONDS` shorter than the window the app
    /// signs its call for, so no call of that app fits inside a credit.
    enough_credit_life: bool,
    /// `CREDITS_MANAGER_CONTRACT` left on the shared upstream manager the
    /// mainnet mirror posture defaults to, which issues nothing of ours.
    own_manager: bool,
}

async fn lane(without: Without) -> Option<Lane> {
    let db = OwnDatabase::create("publication").await?;
    let pool = db.pool.clone();
    let (signer_key, signer) = fresh_key();
    let (co_signer_key, co_signer) = fresh_key();
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: !without.writes,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key),
        credits_external_call_signer_key: (!without.co_signer).then_some(co_signer_key),
        credits_manager_contract: Some(if without.own_manager {
            SHARED_MANAGER.to_string()
        } else {
            manager()
        }),
        mana_price_max_staleness_secs: 3600,
        credit_ttl_seconds: CREDIT_TTL_SECS as u64,
        credit_publication_ttl_seconds: if without.enough_credit_life {
            APP_CALL_SECS - 1
        } else {
            PUBLICATION_TTL_SECS as u64
        },
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = super::usage::Settings {
        enabled: true,
        rpc_url: Some("http://127.0.0.1:9/".into()),
        chain_id: 137,
        contract: Some(manager()),
        ..super::usage::Settings::default()
    };
    sqlx::query("INSERT INTO credits.usage_index_cursor (chain_id, contract, last_block, folded_block, folded_at) VALUES (137, $1, 100, 100, timezone('UTC', now()))")
        .bind(manager())
        .execute(&pool)
        .await
        .unwrap();
    let gate: Arc<dyn IssuanceGate> = if without.publication_grants {
        Arc::new(PurchasesOnly)
    } else {
        Arc::new(FixedGate(Ok(())))
    };
    let state: SharedState = Arc::new(
        State::with_sources(
            pool.clone(),
            Outbound::for_tests(),
            settings,
            Arc::new(
                FakeMarket::default()
                    .with_item(STORE_COLLECTION, "200", "4000000000000000000", true)
                    .with_mana_usd("0.5"),
            ),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(gate),
    );
    let creator = scratch_wallet();
    let quotes = Arc::new(OneDraft {
        creator: creator.address.clone(),
        asked: Mutex::default(),
        settles: Mutex::new(SETTLES_WEI.to_string()),
    });
    if !without.builder {
        assert!(state.attach_publications(quotes.clone()));
    }
    seed_wallet(&pool, &creator.address, "0", "3000").await;
    let app = app(state.clone()).nest("/shop-api", super::shop_router(state.clone()));
    Some(Lane {
        _db: db,
        pool,
        state,
        app,
        creator,
        signer,
        co_signer,
        quotes,
    })
}

fn create_collection(creator: &str, name: &str) -> Vec<u8> {
    createCollectionCall {
        forwarder: Address::repeat_byte(0xf0),
        factory: Address::repeat_byte(0xfa),
        salt: B256::repeat_byte(3),
        name: name.into(),
        symbol: "DCL-PBL".into(),
        baseURI: "https://peer.decentraland.org/lambdas/collections/standard/erc721/".into(),
        creator: creator.parse().unwrap(),
        items: vec![PublicationItem {
            rarity: "common".into(),
            price: U256::ZERO,
            beneficiary: Address::ZERO,
            metadata: "1:w:Hat::hat:BaseMale".into(),
        }],
    }
    .abi_encode()[4..]
        .to_vec()
}

/// The window the app signs its call for, inside the credit's life.
fn in_fifteen_minutes() -> u64 {
    chrono::Utc::now().timestamp() as u64 + APP_CALL_SECS
}

fn body(creator: &str) -> Value {
    json!({
        "usdPriceCents": FEE_CENTS,
        "chainId": 137,
        "creditsManagerAddress": manager(),
        "externalCall": {
            "target": COLLECTION_MANAGER,
            "selector": "0x35a629c2",
            "data": format!("0x{}", hex::encode(create_collection(creator, "Publication"))),
            "expiresAt": in_fifteen_minutes(),
            "salt": format!("0x{}", "07".repeat(32)),
        },
    })
}

fn with(mut body: Value, path: &[&str], value: Value) -> Value {
    let (last, parents) = path.split_last().unwrap();
    let mut at = &mut body;
    for key in parents {
        at = &mut at[*key];
    }
    at[*last] = value;
    body
}

async fn authorizations(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.authorizations")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The `externalCall` of `body` as `useCredits` carries it, for `sender` on
/// `chain_id` and `manager`.
fn sent_call(body: &Value, sender: &str, chain_id: u64, manager: Address) -> ExternalCallIdentity {
    let call = &body["externalCall"];
    let bytes = |key: &str| hex::decode(&call[key].as_str().unwrap()[2..]).unwrap();
    ExternalCallIdentity {
        sender: sender.parse().unwrap(),
        chain_id,
        manager,
        target: Address::from_slice(&bytes("target")),
        selector: bytes("selector").try_into().unwrap(),
        data: bytes("data"),
        expires_at: U256::from(call["expiresAt"].as_u64().unwrap()),
        salt: B256::from_slice(&bytes("salt")),
    }
}

#[tokio::test]
async fn a_creator_gets_one_credit_and_a_co_signature_for_the_fee_of_their_draft() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let request = body(&lane.creator.address);
    let headers = signed_headers(&lane.creator, "post", LEGACY).await;
    let (status, _, v) = send(
        &lane.app,
        "POST",
        LEGACY,
        headers.clone(),
        Some(request.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");

    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["credit", "externalCallSignature", "oracleRate", "usdCents"],
        "credits-server's answer"
    );
    assert_eq!(v["usdCents"], CHARGED_CENTS, "rounded up to whole credits");
    assert_eq!(v["oracleRate"], "500000000000000000");
    assert_eq!(
        v["credit"]["amount"], "40902000000000000000",
        "20.05 USD at 0.5 USD/MANA is 40.1 MANA, plus the 2% buffer"
    );
    assert_eq!(v["credit"]["availableAmount"], v["credit"]["amount"]);
    assert_eq!(v["credit"]["contract"], manager());
    let expires = v["credit"]["expiresAt"].as_u64().unwrap();
    let now = chrono::Utc::now().timestamp() as u64;
    assert!(
        (now + 1790..=now + 1800).contains(&expires),
        "1800 s: {expires}"
    );

    let salt = parse_bytes32(v["credit"]["id"].as_str().unwrap()).unwrap();
    let credit = CreditIdentity {
        sender: lane.creator.address.parse().unwrap(),
        chain_id: 137,
        manager: DCL_ONE_POLYGON_MANAGER,
        value: U256::from_str_radix(v["credit"]["amount"].as_str().unwrap(), 10).unwrap(),
        expires_at: expires,
        salt,
    };
    assert_eq!(
        recover_credit_signer(
            credit.credit_hash(),
            v["credit"]["signature"].as_str().unwrap()
        ),
        Some(lane.signer),
        "the credit is the configured signer's"
    );
    let sent = sent_call(
        &request,
        &lane.creator.address,
        137,
        DCL_ONE_POLYGON_MANAGER,
    );
    assert_eq!(
        recover_credit_signer(sent.hash(), v["externalCallSignature"].as_str().unwrap()),
        Some(lane.co_signer),
        "the call is co-signed by the configured external-call signer"
    );
    assert_eq!(
        lane.quotes.asked.lock().unwrap().as_slice(),
        std::slice::from_ref(&sent.data),
        "the builder priced the call's own arguments"
    );

    let row: (String, i64, i64, String, String, String) = sqlx::query_as(
        "SELECT a.status, a.usd_cents, a.quoted_cents, a.request_digest, l.sale_kind || '/' || l.asset_kind, l.asset_contract \
         FROM credits.authorizations a JOIN credits.authorization_lines l ON l.authorization_id = a.id WHERE a.id = $1",
    )
    .bind(v["credit"]["id"].as_str().unwrap())
    .fetch_one(&lane.pool)
    .await
    .unwrap();
    assert_eq!(
        row,
        (
            "authorized".to_string(),
            CHARGED_CENTS,
            FEE_CENTS,
            format!("{:#x}", sent.hash()),
            "publication_fee/collection".to_string(),
            collection_of(&sent.data).to_string()
        )
    );

    let (status, _, again) = send(
        &lane.app,
        "POST",
        LEGACY,
        headers.clone(),
        Some(request.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again, v, "the same signed request replays its credit");
    assert_eq!(authorizations(&lane.pool).await, 1);

    let request_again = request.clone();
    let retried = with(
        request,
        &["externalCall", "salt"],
        json!(format!("0x{}", "09".repeat(32))),
    );
    let (status, canonical) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(retried.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{canonical}");
    assert_eq!(
        (
            canonical["credit"]["id"].clone(),
            authorizations(&lane.pool).await
        ),
        (v["credit"]["id"].clone(), 1),
        "a retry for the same collection holds the fee once"
    );
    let again_sent = sent_call(
        &retried,
        &lane.creator.address,
        137,
        DCL_ONE_POLYGON_MANAGER,
    );
    assert_eq!(
        recover_credit_signer(
            again_sent.hash(),
            canonical["externalCallSignature"].as_str().unwrap()
        ),
        Some(lane.co_signer),
        "and the retry's own call is co-signed"
    );
    let digest: String =
        sqlx::query_scalar("SELECT request_digest FROM credits.authorizations WHERE id = $1")
            .bind(v["credit"]["id"].as_str().unwrap())
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(
        digest,
        format!("{:#x}", again_sent.hash()),
        "the pledge now answers for the call the relay will carry"
    );

    let (status, _, replayed) = send(&lane.app, "POST", LEGACY, headers, Some(request_again)).await;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(
        (
            replayed["credit"]["id"].clone(),
            authorizations(&lane.pool).await
        ),
        (v["credit"]["id"].clone(), 1),
        "the earlier signed request, replayed after the pledge moved on, gets its credit"
    );
    assert_eq!(
        recover_credit_signer(
            sent.hash(),
            replayed["externalCallSignature"].as_str().unwrap()
        ),
        Some(lane.co_signer),
        "co-signed for its own call again"
    );
    let bound: String =
        sqlx::query_scalar("SELECT request_digest FROM credits.authorizations WHERE id = $1")
            .bind(v["credit"]["id"].as_str().unwrap())
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(
        bound,
        format!("{:#x}", again_sent.hash()),
        "and the pledge stays on the newer call, which the relay still carries"
    );
    assert!(
        relay(
            &lane.pool,
            137,
            DCL_ONE_POLYGON_MANAGER,
            &relayed(&lane.creator.address, &canonical, &again_sent)
        )
        .await,
        "the relay takes the newer call after the earlier request was replayed"
    );
}

/// Two first requests for one draft, signed apart and arriving together,
/// reserve one pledge: the second takes what the first left under the
/// wallet's lock.
#[tokio::test]
async fn two_first_requests_for_one_draft_hold_the_fee_once() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let request = body(&lane.creator.address);
    let other = with(
        request.clone(),
        &["externalCall", "salt"],
        json!(format!("0x{}", "11".repeat(32))),
    );
    let (first, second) = tokio::join!(
        call(&lane.app, &lane.creator, "post", LEGACY, &[], Some(request)),
        call(
            &lane.app,
            &lane.creator,
            "post",
            CANONICAL,
            &[],
            Some(other)
        )
    );
    assert_eq!(
        (first.0, second.0),
        (StatusCode::OK, StatusCode::OK),
        "{first:?} {second:?}"
    );
    assert_eq!(
        (
            first.1["credit"]["id"].clone(),
            authorizations(&lane.pool).await
        ),
        (second.1["credit"]["id"].clone(), 1),
        "one pledge, one credit"
    );
}

/// A live pledge whose credit no longer answers for the request, or that
/// ends before the call it would co-sign, is retired and a fresh one
/// reserved. Its credit can still be spent until it expires, so the retired
/// pledge keeps holding its charge until the sweep reads that expiry.
#[tokio::test]
async fn a_pledge_that_no_longer_fits_the_call_is_replaced() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let held = first["credit"]["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE id = $1")
        .bind(&held)
        .bind(chrono::Utc::now().naive_utc() + chrono::Duration::seconds(30))
        .execute(&lane.pool)
        .await
        .unwrap();

    let (status, fresh) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_ne!(
        fresh["credit"]["id"], first["credit"]["id"],
        "a pledge ending before the call is not taken"
    );
    let given_up: String =
        sqlx::query_scalar("SELECT status FROM credits.authorizations WHERE id = $1")
            .bind(&held)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(given_up, "retired", "and it is given up");
    assert_eq!(authorizations(&lane.pool).await, 2);
    let spendable = crate::credits::Credits::spendable_on(&lane.pool, &lane.creator.address)
        .await
        .unwrap();
    assert_eq!(
        (spendable.held_cents, spendable.live),
        (2 * CHARGED_CENTS, 2),
        "the retired pledge still holds its charge: its credit can be spent until it expires"
    );
}

/// The MANA a pledge holds moves with the oracle, but the fee in credits does
/// not: the pledge a wallet already holds is taken at its own value, so a
/// wallet with a little over one fee is not refused its own retry.
#[tokio::test]
async fn a_pledge_whose_rate_moved_is_still_taken_and_locks_nobody_out() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let held = first["credit"]["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE credits.authorizations SET amount_wei = amount_wei * 2 WHERE id = $1")
        .bind(&held)
        .execute(&lane.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE credits.wallets SET available = 250 WHERE address = $1")
        .bind(&lane.creator.address)
        .execute(&lane.pool)
        .await
        .unwrap();

    let (status, again) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(with(
            body(&lane.creator.address),
            &["externalCall", "salt"],
            json!(format!("0x{}", "0b".repeat(32))),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        (
            again["credit"]["id"].clone(),
            authorizations(&lane.pool).await
        ),
        (first["credit"]["id"].clone(), 1),
        "the pledge it already holds"
    );
    let doubled = (U256::from_str_radix(first["credit"]["amount"].as_str().unwrap(), 10).unwrap()
        * U256::from(2))
    .to_string();
    assert_eq!(
        again["credit"]["amount"].as_str(),
        Some(doubled.as_str()),
        "answered at the value the pledge holds"
    );
}

/// A pledge holding less MANA than this call settles cannot pay the fee: the
/// relay would revert on chain. It is retired, keeping its hold, and a fresh
/// pledge sized for the call is answered instead.
#[tokio::test]
async fn a_pledge_below_what_the_call_settles_is_replaced() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let held = first["credit"]["id"].as_str().unwrap().to_string();
    sqlx::query("UPDATE credits.authorizations SET amount_wei = amount_wei / 2 WHERE id = $1")
        .bind(&held)
        .execute(&lane.pool)
        .await
        .unwrap();

    let (status, fresh) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(with(
            body(&lane.creator.address),
            &["externalCall", "salt"],
            json!(format!("0x{}", "0c".repeat(32))),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_ne!(
        fresh["credit"]["id"], first["credit"]["id"],
        "an undersized pledge is not taken"
    );
    assert_eq!(
        fresh["credit"]["amount"], first["credit"]["amount"],
        "the fresh credit carries what the call settles"
    );
    let given_up: String =
        sqlx::query_scalar("SELECT status FROM credits.authorizations WHERE id = $1")
            .bind(&held)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(given_up, "retired", "and it is given up");
    let spendable = crate::credits::Credits::spendable_on(&lane.pool, &lane.creator.address)
        .await
        .unwrap();
    assert_eq!(
        (spendable.held_cents, spendable.live),
        (2 * CHARGED_CENTS, 2),
        "the retired pledge still holds its charge"
    );
}

/// A pledge whose credit is already on its way to the chain is left exactly
/// as it is: the next request is refused rather than given a second credit,
/// and neither the submitted pledge's binding nor its hold moves, so the
/// relay still carries the call that was sent.
#[tokio::test]
async fn a_pledge_already_in_flight_is_neither_rebound_nor_given_up() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let sent = first["credit"]["id"].as_str().unwrap().to_string();
    let bound: String =
        sqlx::query_scalar("SELECT request_digest FROM credits.authorizations WHERE id = $1")
            .bind(&sent)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    sqlx::query("UPDATE credits.authorizations SET submitted_tx_hash = $2 WHERE id = $1")
        .bind(&sent)
        .bind(format!("0x{}", "ab".repeat(32)))
        .execute(&lane.pool)
        .await
        .unwrap();

    let (status, next) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(with(
            body(&lane.creator.address),
            &["externalCall", "salt"],
            json!(format!("0x{}", "0c".repeat(32))),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{next}");
    assert!(
        next["error"]
            .as_str()
            .unwrap()
            .contains("already on its way to the chain"),
        "the creator is told to wait for it: {next}"
    );
    assert_eq!(
        authorizations(&lane.pool).await,
        1,
        "and no second credit is signed for the draft"
    );
    let (state, digest): (String, String) =
        sqlx::query_as("SELECT status, request_digest FROM credits.authorizations WHERE id = $1")
            .bind(&sent)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(
        (state.as_str(), digest.as_str()),
        ("authorized", bound.as_str()),
        "and it keeps both its hold and the call it answers for"
    );
    let spendable = crate::credits::Credits::spendable_on(&lane.pool, &lane.creator.address)
        .await
        .unwrap();
    assert_eq!((spendable.held_cents, spendable.live), (CHARGED_CENTS, 1));
}

/// The app and the node must name the same CreditsManager: one that names
/// another is told credits cannot pay here, naming the setting, so the app
/// offers MANA instead of showing a refusal it cannot explain.
#[tokio::test]
async fn a_request_naming_another_credits_manager_is_answered_as_unavailable() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, v) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(with(
            body(&lane.creator.address),
            &["creditsManagerAddress"],
            json!(SHARED_MANAGER),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(v["configure"].as_str(), Some("CREDITS_MANAGER_CONTRACT"));
    assert_eq!(authorizations(&lane.pool).await, 0, "nothing is reserved");
}

/// A credit covers what the collection manager actually pulls: the fee in
/// MANA at the rarities contract's own price, not the shop's MANA/USD rate,
/// which prices the same fee differently.
#[tokio::test]
async fn a_credit_is_sized_at_the_price_the_publication_settles_at() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    *lane.quotes.settles.lock().unwrap() = "30000000000000000000".to_string();

    let (status, v) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        v["credit"]["amount"], "30600000000000000000",
        "30 MANA plus the 2% buffer, not the 40.1 MANA the shop's rate prices 20.05 USD at"
    );
    assert_eq!(
        v["usdCents"], CHARGED_CENTS,
        "the fee in credits is the quote's, whatever the MANA costs"
    );
}

/// A publication that costs more MANA than its quote allows a credit to
/// carry is not signed for: the two prices have moved apart, and the node
/// says to try again rather than sign a credit the quote cannot justify.
#[tokio::test]
async fn a_publication_costing_more_than_its_quote_allows_is_not_signed_for() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    *lane.quotes.settles.lock().unwrap() = "41000000000000000000".to_string();

    let (status, v) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(authorizations(&lane.pool).await, 0, "nothing is reserved");
}

/// A draft edited between two attempts deploys at another address, so it is
/// another publication: the pledge of the first attempt is not taken for it
/// and keeps its hold until it expires.
#[tokio::test]
async fn a_draft_edited_between_attempts_holds_a_pledge_for_each_address() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");

    let edited = with(
        body(&lane.creator.address),
        &["externalCall", "data"],
        json!(format!(
            "0x{}",
            hex::encode(create_collection(
                &lane.creator.address,
                "Publication, renamed"
            ))
        )),
    );
    let (status, again) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(edited),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_ne!(
        again["credit"]["id"], first["credit"]["id"],
        "the edited draft publishes another collection"
    );
    let spendable = crate::credits::Credits::spendable_on(&lane.pool, &lane.creator.address)
        .await
        .unwrap();
    assert_eq!(
        (spendable.held_cents, spendable.live),
        (2 * CHARGED_CENTS, 2),
        "both pledges hold until the first expires"
    );
}

/// The node's clock and the device's need not agree: a retry signed while the
/// device runs behind the node still takes the pledge and binds it to the call
/// it carries, which the relay then accepts.
#[tokio::test]
async fn a_retry_signed_behind_the_nodes_clock_still_binds_its_call() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let held = first["credit"]["id"].as_str().unwrap().to_string();
    sqlx::query(
        "UPDATE credits.authorizations SET created_at = created_at + interval '30 seconds' WHERE id = $1",
    )
    .bind(&held)
    .execute(&lane.pool)
    .await
    .unwrap();

    let retried = with(
        body(&lane.creator.address),
        &["externalCall", "salt"],
        json!(format!("0x{}", "0d".repeat(32))),
    );
    let (status, again) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(retried.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        again["credit"]["id"], first["credit"]["id"],
        "the pledge it already holds"
    );
    let sent = sent_call(
        &retried,
        &lane.creator.address,
        137,
        DCL_ONE_POLYGON_MANAGER,
    );
    let bound: String =
        sqlx::query_scalar("SELECT request_digest FROM credits.authorizations WHERE id = $1")
            .bind(&held)
            .fetch_one(&lane.pool)
            .await
            .unwrap();
    assert_eq!(
        bound,
        format!("{:#x}", sent.hash()),
        "bound to the call the retry carries"
    );
    assert!(
        relay(
            &lane.pool,
            137,
            DCL_ONE_POLYGON_MANAGER,
            &relayed(&lane.creator.address, &again, &sent)
        )
        .await,
        "and the relay takes that call"
    );
}

/// The window a co-signed call may live in: the credit's own life, and not a
/// second more, so no co-signature outlives the credit it is issued with.
#[tokio::test]
async fn a_call_at_the_edge_of_the_window_is_taken_and_one_past_it_is_not() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let at = |now: i64, seconds: i64| {
        with(
            body(&lane.creator.address),
            &["externalCall", "expiresAt"],
            json!(now + seconds),
        )
    };
    // The node reads its clock after the test does: only an answer given
    // within the same second shows where the edge is. A discarded answer may
    // have reserved a pledge, so the kept one is measured against its own
    // count.
    let (past, before) = loop {
        let before = authorizations(&lane.pool).await;
        let now = chrono::Utc::now().timestamp();
        let answer = call(
            &lane.app,
            &lane.creator,
            "post",
            LEGACY,
            &[],
            Some(at(now, PUBLICATION_TTL_SECS + 1)),
        )
        .await;
        if chrono::Utc::now().timestamp() == now {
            break (answer, before);
        }
    };
    assert_eq!(
        (past.0, past.1["error"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("The external call outlives the credit it is co-signed with")
        ),
        "{}",
        past.1
    );
    assert_eq!(authorizations(&lane.pool).await, before);
    let (status, taken) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(at(chrono::Utc::now().timestamp(), PUBLICATION_TTL_SECS)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "at the edge: {taken}");
}

/// A publication credit lives `CREDITS_PUBLICATION_TTL_SECONDS`, a purchase
/// credit on the same node still `CREDITS_TTL_SECONDS`.
#[tokio::test]
async fn a_publication_credit_outlives_a_purchase_credit() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, fee) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{fee}");
    let (status, purchase) = call(
        &lane.app,
        &lane.creator,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(json!({ "usdPriceCents": 200, "contractAddress": STORE_COLLECTION, "itemId": "200" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{purchase}");
    let now = chrono::Utc::now().timestamp();
    let expires = |v: &Value| v["credit"]["expiresAt"].as_i64().unwrap();
    assert!(
        (now + PUBLICATION_TTL_SECS - 10..=now + PUBLICATION_TTL_SECS).contains(&expires(&fee)),
        "{fee}"
    );
    assert!(
        (now + CREDIT_TTL_SECS - 10..=now + CREDIT_TTL_SECS).contains(&expires(&purchase)),
        "{purchase}"
    );
}

/// Every retry within the app's window, each with a fresh call, takes the
/// pledge the first attempt reserved: the fee is held once.
#[tokio::test]
async fn a_retry_within_the_apps_window_holds_the_fee_once() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let (status, first) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    sqlx::query(
        "UPDATE credits.authorizations SET created_at = created_at - interval '14 minutes 50 seconds', \
           expires_at = expires_at - interval '14 minutes 50 seconds' WHERE id = $1",
    )
    .bind(first["credit"]["id"].as_str().unwrap())
    .execute(&lane.pool)
    .await
    .unwrap();

    let retried = with(
        body(&lane.creator.address),
        &["externalCall", "salt"],
        json!(format!("0x{}", "0e".repeat(32))),
    );
    let (status, again) = call(
        &lane.app,
        &lane.creator,
        "post",
        CANONICAL,
        &[],
        Some(retried),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(
        again["credit"]["id"], first["credit"]["id"],
        "the same pledge"
    );
    assert_eq!(authorizations(&lane.pool).await, 1);
    let spendable = crate::credits::Credits::spendable_on(&lane.pool, &lane.creator.address)
        .await
        .unwrap();
    assert_eq!(
        (spendable.held_cents, spendable.live),
        (CHARGED_CENTS, 1),
        "one hold"
    );
}

#[tokio::test]
async fn a_request_the_rules_refuse_reserves_and_signs_nothing() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let own = || body(&lane.creator.address);
    let refusals = [
        (
            "another fee",
            with(own(), &["usdPriceCents"], json!(FEE_CENTS - 5)),
            409,
            "Price changed",
        ),
        (
            "another chain",
            with(own(), &["chainId"], json!(80_002)),
            400,
            "Unsupported chain",
        ),
        (
            "another target",
            with(own(), &["externalCall", "target"], json!(COLLECTION_STORE)),
            400,
            "Invalid external call target: must be CollectionManager",
        ),
        (
            "another selector",
            with(own(), &["externalCall", "selector"], json!("0xa9059cbb")),
            400,
            "Invalid function selector: must be createCollection",
        ),
        (
            "an expired call",
            with(own(), &["externalCall", "expiresAt"], json!(1)),
            400,
            "The external call has expired",
        ),
        (
            "an expiry in milliseconds",
            with(
                own(),
                &["externalCall", "expiresAt"],
                json!(chrono::Utc::now().timestamp_millis()),
            ),
            400,
            "The external call outlives the credit it is co-signed with",
        ),
        (
            "a property the schema lacks",
            with(own(), &["operationId"], json!("x")),
            400,
            "",
        ),
        (
            "a salt that is not 32 bytes",
            with(own(), &["externalCall", "salt"], json!("0x07")),
            400,
            "\"externalCall.salt\" must be 32 bytes of hex",
        ),
    ];
    for (case, request, status, error) in refusals {
        let (answered, v) =
            call(&lane.app, &lane.creator, "post", LEGACY, &[], Some(request)).await;
        assert_eq!(answered.as_u16(), status, "{case}: {v}");
        if !error.is_empty() {
            assert_eq!(v["error"], error, "{case}");
        }
        assert!(v.get("credit").is_none() && v.get("externalCallSignature").is_none());
    }
    let (_, v) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(with(own(), &["usdPriceCents"], json!(FEE_CENTS - 5))),
    )
    .await;
    assert_eq!(
        v["lines"][0],
        json!({ "index": 0, "quotedCents": FEE_CENTS, "requestedCents": FEE_CENTS - 5 })
    );

    let stranger = scratch_wallet();
    seed_wallet(&lane.pool, &stranger.address, "0", "1000").await;
    let (status, v) = call(
        &lane.app,
        &stranger,
        "post",
        LEGACY,
        &[],
        Some(body(&lane.creator.address)),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "someone else's draft: {v}");

    let (status, _, v) = send(&lane.app, "POST", LEGACY, Default::default(), Some(own())).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unsigned: {v}");

    let broke = scratch_wallet();
    seed_wallet(&lane.pool, &broke.address, "0", "200").await;
    let poor = Arc::new(
        State::with_sources(
            lane.pool.clone(),
            Outbound::for_tests(),
            lane.state.settings.clone(),
            Arc::new(FakeMarket::default().with_mana_usd("0.5")),
            Arc::new(MockPayments::default()),
            None,
        )
        .with_gate(Arc::new(FixedGate(Ok(())))),
    );
    poor.attach_publications(Arc::new(OneDraft {
        creator: broke.address.clone(),
        asked: Mutex::default(),
        settles: Mutex::new(SETTLES_WEI.to_string()),
    }));
    let (status, v) = call(
        &app(poor),
        &broke,
        "post",
        LEGACY,
        &[],
        Some(body(&broke.address)),
    )
    .await;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{v}");
    assert_eq!(
        (v["balanceCents"].as_i64(), v["requiredCents"].as_i64()),
        (Some(2_000), Some(CHARGED_CENTS)),
        "200 credits are 20.00 USD, a cent short of the charge"
    );

    assert_eq!(
        authorizations(&lane.pool).await,
        0,
        "no refusal reserved anything"
    );
    assert_eq!(available(&lane.pool, &lane.creator.address).await, "3000");
}

#[tokio::test]
async fn a_wallet_holds_at_most_ten_live_credits() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let draft = |n: usize| {
        with(
            body(&lane.creator.address),
            &["externalCall", "data"],
            json!(format!(
                "0x{}",
                hex::encode(create_collection(
                    &lane.creator.address,
                    &format!("Publication {n}")
                ))
            )),
        )
    };
    for n in 0..10 {
        let (status, v) = call(
            &lane.app,
            &lane.creator,
            "post",
            LEGACY,
            &[],
            Some(draft(n)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{n}: {v}");
    }
    let eleventh = draft(10);
    let (status, v) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(eleventh),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{v}");
    assert!(v.get("credit").is_none());
    assert_eq!(authorizations(&lane.pool).await, 10);
}

#[tokio::test]
async fn a_node_that_cannot_co_sign_or_settle_a_publication_answers_unavailable() {
    for (case, without, configure) in [
        (
            "no external-call signer key",
            Without {
                co_signer: true,
                ..Without::default()
            },
            Some("CREDITS_EXTERNAL_CALL_SIGNER_KEY_FILE"),
        ),
        (
            "no builder",
            Without {
                builder: true,
                ..Without::default()
            },
            None,
        ),
        (
            "a manager without the publication grants",
            Without {
                publication_grants: true,
                ..Without::default()
            },
            Some("CREDITS_MANAGER_CONTRACT"),
        ),
        (
            "the shared upstream manager, which the mirror posture defaults to",
            Without {
                own_manager: true,
                ..Without::default()
            },
            Some("CREDITS_MANAGER_CONTRACT"),
        ),
        (
            "writes closed",
            Without {
                writes: true,
                ..Without::default()
            },
            None,
        ),
        (
            "credits that outlive no call the app signs",
            Without {
                enough_credit_life: true,
                ..Without::default()
            },
            Some("CREDITS_PUBLICATION_TTL_SECONDS"),
        ),
    ] {
        let Some(lane) = lane(without).await else {
            return;
        };
        let (status, v) = call(
            &lane.app,
            &lane.creator,
            "post",
            LEGACY,
            &[],
            Some(body(&lane.creator.address)),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{case}: {v}");
        assert_eq!(v["configure"].as_str(), configure, "{case}: {v}");
        assert!(
            v.get("credit").is_none() && v.get("externalCallSignature").is_none(),
            "{case}"
        );
        assert_eq!(authorizations(&lane.pool).await, 0, "{case}");
        if case == "writes closed" {
            let (closed, _, purchase) = send(
                &lane.app,
                "POST",
                "/credits/credits/authorize",
                Default::default(),
                Some(json!({})),
            )
            .await;
            assert_eq!(
                (closed, &purchase),
                (status, &v),
                "the purchase authorization's answer with writes closed"
            );
        }
    }
}

/// `useCredits` as the creators app sends it for `authorization`, relayed
/// as `sender`'s meta-transaction.
fn relayed(sender: &str, authorization: &Value, sent: &ExternalCallIdentity) -> UseCredits {
    let credit = &authorization["credit"];
    let value = U256::from_str_radix(credit["amount"].as_str().unwrap(), 10).unwrap();
    UseCredits {
        sender: sender.to_string(),
        args: credits_abi::UseCreditsArgs {
            credits: vec![credits_abi::Credit {
                value,
                expiresAt: U256::from(credit["expiresAt"].as_u64().unwrap()),
                salt: parse_bytes32(credit["id"].as_str().unwrap()).unwrap(),
            }],
            creditsSignatures: vec![Default::default()],
            externalCall: credits_abi::ExternalCall {
                target: sent.target,
                selector: sent.selector.into(),
                data: sent.data.clone().into(),
                expiresAt: sent.expires_at,
                salt: sent.salt,
            },
            customExternalCallSignature: Default::default(),
            maxUncreditedValue: U256::ZERO,
            maxCreditedValue: value,
        },
    }
}

#[derive(Clone)]
struct UseCredits {
    sender: String,
    args: credits_abi::UseCreditsArgs,
}

impl UseCredits {
    fn calldata(&self) -> String {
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
        format!("0x{}", hex::encode(meta.abi_encode()))
    }

    fn with(&self, change: impl FnOnce(&mut credits_abi::UseCreditsArgs)) -> Self {
        let mut changed = self.clone();
        change(&mut changed.args);
        changed
    }
}

async fn relay(pool: &PgPool, chain_id: u64, manager: Address, call: &UseCredits) -> bool {
    guard_meta_transaction(
        pool,
        chain_id,
        &call.sender,
        &format!("{manager:#x}"),
        &call.calldata(),
    )
    .await
    .is_ok()
}

#[tokio::test]
async fn the_relay_accepts_exactly_the_authorized_publication() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let creator = lane.creator.address.clone();
    let request = body(&creator);
    let (status, authorization) = call(
        &lane.app,
        &lane.creator,
        "post",
        LEGACY,
        &[],
        Some(request.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{authorization}");
    let sent = sent_call(&request, &creator, 137, DCL_ONE_POLYGON_MANAGER);
    let own = relayed(&creator, &authorization, &sent);
    assert!(
        relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, &own).await,
        "the authorized call"
    );

    let stranger = scratch_wallet().address;
    let refused = [
        (
            "another selector",
            own.with(|a| a.externalCall.selector = [0xa9, 0x05, 0x9c, 0xbb].into()),
        ),
        (
            "another target",
            own.with(|a| a.externalCall.target = COLLECTION_STORE.parse().unwrap()),
        ),
        (
            "another collection",
            own.with(|a| a.externalCall.data = create_collection(&creator, "Another").into()),
        ),
        (
            "another creator",
            own.with(|a| a.externalCall.data = create_collection(&stranger, "Publication").into()),
        ),
        (
            "another call salt",
            own.with(|a| a.externalCall.salt = B256::repeat_byte(8)),
        ),
        (
            "another call expiry",
            own.with(|a| a.externalCall.expiresAt += U256::from(1)),
        ),
        (
            "another credit value",
            own.with(|a| {
                a.credits[0].value += U256::from(1);
                a.maxCreditedValue += U256::from(1);
            }),
        ),
        (
            "another credit expiry",
            own.with(|a| a.credits[0].expiresAt += U256::from(60)),
        ),
        (
            "another credit",
            own.with(|a| a.credits[0].salt = B256::repeat_byte(9)),
        ),
        (
            "a second credit",
            own.with(|a| a.credits.push(a.credits[0].clone())),
        ),
        (
            "MANA of the sender's beside the credit",
            own.with(|a| a.maxUncreditedValue = U256::from(1)),
        ),
        (
            "more credited than the credit",
            own.with(|a| a.maxCreditedValue += U256::from(1)),
        ),
        (
            "another sender",
            UseCredits {
                sender: stranger.clone(),
                ..own.clone()
            },
        ),
    ];
    for (case, call) in &refused {
        assert!(
            !relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, call).await,
            "{case}"
        );
    }
    assert!(
        !relay(
            &lane.pool,
            137,
            "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5"
                .parse()
                .unwrap(),
            &own
        )
        .await,
        "the shared manager"
    );
    assert!(
        !relay(&lane.pool, 80_002, DCL_ONE_AMOY_MANAGER, &own).await,
        "another chain, where the target is no collection manager"
    );
    let on_amoy = own.with(|a| a.externalCall.target = AMOY_COLLECTION_MANAGER.parse().unwrap());
    assert!(
        !relay(&lane.pool, 80_002, DCL_ONE_AMOY_MANAGER, &on_amoy).await,
        "another chain's collection manager and credits manager"
    );

    let id = authorization["credit"]["id"].as_str().unwrap();
    for status in ["retired", "consumed", "released", "expired"] {
        sqlx::query("UPDATE credits.authorizations SET status = $2 WHERE id = $1")
            .bind(id)
            .bind(status)
            .execute(&lane.pool)
            .await
            .unwrap();
        assert!(
            !relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, &own).await,
            "a {status} authorization"
        );
    }
    sqlx::query("UPDATE credits.authorizations SET status = 'authorized' WHERE id = $1")
        .bind(id)
        .execute(&lane.pool)
        .await
        .unwrap();
    assert!(relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, &own).await);
    sqlx::query("UPDATE credits.authorizations SET address = $2 WHERE id = $1")
        .bind(id)
        .bind(&stranger)
        .execute(&lane.pool)
        .await
        .unwrap();
    assert!(
        !relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, &own).await,
        "an authorization issued to another wallet"
    );
    sqlx::query("UPDATE credits.authorizations SET address = $2 WHERE id = $1")
        .bind(id)
        .bind(&creator)
        .execute(&lane.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE credits.authorization_lines SET sale_kind = 'primary_mint' WHERE authorization_id = $1")
        .bind(id)
        .execute(&lane.pool)
        .await
        .unwrap();
    assert!(
        !relay(&lane.pool, 137, DCL_ONE_POLYGON_MANAGER, &own).await,
        "a credit issued for a purchase"
    );
}

#[tokio::test]
async fn a_publication_credit_settles_and_expires_as_a_purchase_credit_does() {
    let Some(lane) = lane(Without::default()).await else {
        return;
    };
    let authorize = |salt: u8| {
        let request = with(
            body(&lane.creator.address),
            &["externalCall", "salt"],
            json!(format!("0x{}", hex::encode([salt; 32]))),
        );
        let (app, creator) = (&lane.app, &lane.creator);
        async move {
            let (status, v) = call(app, creator, "post", LEGACY, &[], Some(request)).await;
            assert_eq!(status, StatusCode::OK, "{v}");
            v["credit"]["id"].as_str().unwrap().to_string()
        }
    };
    let status_of = |id: String| {
        let pool = &lane.pool;
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT status FROM credits.authorizations WHERE id = $1",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
        }
    };

    let used = authorize(1).await;
    sqlx::query(
        "INSERT INTO credits.usages (chain_id, block_number, log_index, contract, tx_hash, sender, credit_id, salt, \
           credit_value, credit_expires_at, value_wei) \
         SELECT chain_id, 1, 1, contract, $2, address, credit_hash, id, amount_wei, extract(epoch FROM expires_at), amount_wei \
         FROM credits.authorizations WHERE id = $1",
    )
    .bind(&used)
    .bind(format!("0x{}", "12".repeat(32)))
    .execute(&lane.pool)
    .await
    .unwrap();
    let settled = super::settlement::settle(&lane.state.credits, 137, &manager(), 0, 1)
        .await
        .unwrap();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(status_of(used).await, "consumed");
    assert_eq!(
        available(&lane.pool, &lane.creator.address).await,
        "2799",
        "3000 credits less the 201 the fee was charged"
    );

    let lapsed = authorize(2).await;
    sqlx::query("UPDATE credits.authorizations SET expires_at = timezone('UTC', now()) - interval '1 hour' WHERE id = $1")
        .bind(&lapsed)
        .execute(&lane.pool)
        .await
        .unwrap();
    assert_eq!(
        lane.state
            .credits
            .expire_stale_authorizations()
            .await
            .unwrap(),
        0,
        "held until the index has read past its expiry"
    );
    super::usage_tests::index_folded_past_now(&lane.pool).await;
    assert_eq!(
        lane.state
            .credits
            .expire_stale_authorizations()
            .await
            .unwrap(),
        1
    );
    assert_eq!(status_of(lapsed).await, "expired");
    assert_eq!(available(&lane.pool, &lane.creator.address).await, "2799");
}
