//! The CreditUsed usage index (`usage.rs`) against a JSON-RPC stub of the
//! collections chain, on a database of its own (`tests::OwnDatabase`: the
//! expiry sweep and the reconciler walk every row): the bounded first pass,
//! the resume of a fresh index from the cursor alone, the fold that debits
//! each used credit once (a released and an expired pledge too), the
//! refused debit, the replay, the manager and chain guards, the
//! read-only pass, the expiry sweep held by the index, the authorize lane
//! over a ready and a stale index and the reconciler's CreditUsed pass. The
//! old test's `sql_capture` lock count is not carried (no capture hook).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]

use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::errors::ApiError;
use super::store::Credits;
use super::tests::{
    MockPayments, OwnDatabase, app, assert_reconciles, available, call, scratch_wallet,
    seed_wallet, send, signed_headers,
};
use super::{RawSettings, Settings, SharedState, State};
use crate::http::Outbound;

/// A Polygon JSON-RPC stub: `eth_chainId`, `eth_getBlockByNumber` (the
/// `finalized` tag, `latest`, a number; block `n` is `t_base + 2n`) and
/// `eth_getLogs` refusing a window wider than `limit` blocks the way
/// rpc.decentraland.org does ("range N exceeds limit of L").
struct ChainStub {
    chain_id: i64,
    head: u64,
    finalized: u64,
    limit: u64,
    t_base: i64,
    logs: Vec<Value>,
    get_logs: usize,
}

type SharedChain = Arc<std::sync::Mutex<ChainStub>>;

async fn chain_rpc(
    axum::extract::State(chain): axum::extract::State<SharedChain>,
    axum::Json(req): axum::Json<Value>,
) -> axum::Json<Value> {
    let mut c = chain.lock().unwrap();
    let hex = |n: u64| format!("0x{n:x}");
    let parse =
        |v: &Value| u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
    let result = match req["method"].as_str().unwrap() {
        "eth_chainId" => json!(hex(c.chain_id as u64)),
        "eth_getBlockByNumber" => {
            let n = match req["params"][0].as_str().unwrap() {
                "finalized" => c.finalized,
                "latest" => c.head,
                _ => parse(&req["params"][0]),
            };
            json!({ "number": hex(n), "hash": format!("0x{n:064x}"), "timestamp": hex((c.t_base + 2 * n as i64) as u64) })
        }
        "eth_getLogs" => {
            c.get_logs += 1;
            let (from, to) = (
                parse(&req["params"][0]["fromBlock"]),
                parse(&req["params"][0]["toBlock"]),
            );
            if to - from + 1 > c.limit {
                return axum::Json(
                    json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32602, "message": format!("range {} exceeds limit of {}", to - from + 1, c.limit) } }),
                );
            }
            let address = req["params"][0]["address"][0].as_str().unwrap().to_string();
            json!(
                c.logs
                    .iter()
                    .filter(|l| l["address"] == address.as_str()
                        && (from..=to).contains(&parse(&l["blockNumber"])))
                    .cloned()
                    .collect::<Vec<_>>()
            )
        }
        other => panic!("unexpected {other}"),
    };
    axum::Json(json!({ "jsonrpc": "2.0", "id": 1, "result": result }))
}

fn word(n: u128) -> String {
    format!("{n:064x}")
}

/// A CreditUsed log of `contract` at `block`: the credit's value, a far
/// expiry, `salt`, and the consumed `value`.
fn credit_used_log(
    contract: &str,
    block: u64,
    index: u64,
    sender: &str,
    salt: &str,
    credit_value: u128,
    used: u128,
) -> Value {
    json!({
        "address": contract,
        "topics": [super::usage::CREDIT_USED_TOPIC, format!("0x{:0>64}", sender.trim_start_matches("0x")), format!("0x{}", word(block as u128 * 1000 + index as u128))],
        "data": format!("0x{}{}{}{}", word(credit_value), word(4_070_908_800), salt.trim_start_matches("0x"), word(used)),
        "blockNumber": format!("0x{block:x}"),
        "logIndex": format!("0x{index:x}"),
        "transactionHash": format!("0x{:064x}", block as u128 * 100 + index as u128),
        "blockTimestamp": null,
        "removed": false
    })
}

pub(super) fn salt() -> String {
    format!("0x{}", uuid::Uuid::new_v4().simple().to_string().repeat(2))
}

pub(super) fn usage_settings(
    rpc: &str,
    chain_id: i64,
    contract: &str,
    budget: usize,
) -> super::usage::Settings {
    super::usage::Settings {
        enabled: true,
        rpc_url: Some(rpc.to_string()),
        chain_id,
        contract: Some(contract.to_string()),
        start_block: 1000,
        requests_per_pass: budget,
        ..super::usage::Settings::default()
    }
}

pub(super) async fn authorization(
    pool: &PgPool,
    id: &str,
    addr: &str,
    usd_cents: i64,
    status: &str,
    expires: chrono::NaiveDateTime,
) {
    sqlx::query("INSERT INTO credits.authorizations (id, address, usd_cents, amount_wei, status, expires_at) VALUES ($1, $2, $3, 1, $4, $5)")
        .bind(id)
        .bind(addr)
        .bind(usd_cents)
        .bind(status)
        .bind(expires)
        .execute(pool)
        .await
        .unwrap();
}

async fn balance_is(pool: &PgPool, addr: &str, want: &str) -> bool {
    sqlx::query_scalar("SELECT available = $2::numeric FROM credits.wallets WHERE address = $1")
        .bind(addr)
        .bind(want)
        .fetch_one(pool)
        .await
        .unwrap()
}

pub(super) async fn auth_status(pool: &PgPool, id: &str) -> String {
    sqlx::query_scalar("SELECT status FROM credits.authorizations WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_usage_index_resumes_after_a_kill_folds_each_credit_once_and_gates_the_authorize_lane()
{
    let Some(db) = OwnDatabase::create("usage").await else {
        return;
    };
    let pool = db.pool.clone();
    let chain_id: i64 = 137;
    let contract = format!("0x{}", &uuid::Uuid::new_v4().simple().to_string()[..32]) + "00000000";
    let (w1, w2) = (scratch_wallet(), scratch_wallet());
    seed_wallet(&pool, &w1.address, "0", "200").await;
    seed_wallet(&pool, &w2.address, "0", "1").await;
    let later = super::store::now() + chrono::Duration::minutes(10);
    let (s1, s2, s3, s4, s5, foreign) = (salt(), salt(), salt(), salt(), salt(), salt());
    authorization(&pool, &s1, &w1.address, 500, "authorized", later).await;
    authorization(&pool, &s2, &w1.address, 300, "released", later).await;
    authorization(&pool, &s3, &w1.address, 200, "authorized", later).await;
    authorization(&pool, &s4, &w1.address, 200, "authorized", later).await;
    authorization(&pool, &s5, &w2.address, 500, "released", later).await;
    let t_base = chrono::Utc::now().timestamp() - 20_000;
    let chain: SharedChain = Arc::new(std::sync::Mutex::new(ChainStub {
        chain_id,
        head: 6_000,
        finalized: 5_990,
        limit: 1_000,
        t_base,
        logs: vec![
            credit_used_log(
                &contract,
                1_500,
                3,
                &w1.address,
                &s1,
                10u128.pow(19),
                10u128.pow(19),
            ),
            credit_used_log(
                &contract,
                1_600,
                0,
                &w1.address,
                &foreign,
                10u128.pow(19),
                10u128.pow(18),
            ),
            credit_used_log(
                &contract,
                2_600,
                1,
                &w1.address,
                &s2,
                6 * 10u128.pow(18),
                6 * 10u128.pow(18),
            ),
            credit_used_log(
                &contract,
                3_700,
                2,
                &w1.address,
                &s4,
                4 * 10u128.pow(18),
                10u128.pow(18),
            ),
            credit_used_log(
                &contract,
                3_800,
                0,
                &w1.address,
                &s4,
                4 * 10u128.pow(18),
                3 * 10u128.pow(18),
            ),
            credit_used_log(
                &contract,
                4_900,
                5,
                &w2.address,
                &s5,
                10u128.pow(19),
                10u128.pow(19),
            ),
            credit_used_log(
                "0x000000000000000000000000000000000000dead",
                2_000,
                0,
                &w1.address,
                &s3,
                1,
                1,
            ),
        ],
        get_logs: 0,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = format!("http://{}", listener.local_addr().unwrap());
    let stub = axum::Router::new()
        .route("/", axum::routing::post(chain_rpc))
        .with_state(chain.clone());
    tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
    let credits = || Credits::new(pool.clone()).with_usage_index(chain_id);
    let usages = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.usages WHERE chain_id = 137")
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    // A bounded first pass: the endpoint refuses the 4,991-block window and
    // names its limit, then two 1,000-block windows; the budget pauses it.
    let first = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        usage_settings(&rpc, chain_id, &contract, 3),
    );
    let out = first.run_pass(None, true).await.unwrap();
    assert!(out.paused && !out.published, "{out:?}");
    assert_eq!(
        (out.requests, out.indexed_to, out.usages_written),
        (3, 2_999, 3),
        "{out:?}"
    );
    assert_eq!(usages().await, 3);
    assert!(first.ready_at(chrono::Utc::now()).await.is_none());
    assert_eq!(
        auth_status(&pool, &s1).await,
        "authorized",
        "a paused pass folds nothing"
    );

    // The kill -9 shape: a new index; only the cursor row survives.
    drop(first);
    let index = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        usage_settings(&rpc, chain_id, &contract, 50),
    );
    let out = index.run_pass(None, true).await.unwrap();
    assert!(!out.paused && out.published, "{out:?}");
    assert_eq!(
        (out.indexed_to, out.usages_written, out.consumed, out.failed),
        (5_990, 3, 4, 1),
        "{out:?}: three purchases and s4's second use, a remainder"
    );
    assert_eq!(
        usages().await,
        6,
        "every log once: the resumed window re-read nothing, the other manager's log is not ours"
    );
    for (salt, want) in [
        (&s1, "consumed"),
        (&s2, "consumed"),
        (&s3, "authorized"),
        (&s4, "consumed"),
        (&s5, "released"),
    ] {
        assert_eq!(auth_status(&pool, salt).await, want, "{salt}");
    }
    assert!(
        balance_is(&pool, &w1.address, "100").await,
        "200 - 50 - 30 (a released pledge used on chain) - 20 (the purchase; s4's second use is a remainder on a pre-protocol row without a rate: settled at zero): {}",
        available(&pool, &w1.address).await
    );
    let settlements: Vec<(String, String)> = sqlx::query_as("SELECT authorization_id, kind FROM credits.usage_settlements ORDER BY block_number, log_index").fetch_all(&pool).await.unwrap();
    assert_eq!(
        settlements,
        vec![
            (s1.clone(), "purchase".into()),
            (s2.clone(), "purchase".into()),
            (s4.clone(), "purchase".into()),
            (s4.clone(), "remainder".into())
        ],
        "one settlement row per log of ours; the refused debit has none"
    );
    assert!(
        balance_is(&pool, &w2.address, "1").await,
        "a 50-credit debit the 1-credit balance cannot cover moves nothing"
    );
    let spends: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.ledger WHERE kind = 'spend' AND tx_ref LIKE 'credit-used:%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(spends, 3);
    assert_reconciles(&pool, &w1.address, "after the fold").await;
    assert!(
        index.ready_at(chrono::Utc::now()).await.is_some(),
        "folded at the finalized block, just now"
    );

    // An idle pass re-publishes and moves nothing.
    let out = index.run_pass(None, true).await.unwrap();
    assert!(
        out.published && out.usages_written == 0 && out.consumed == 0,
        "{out:?}"
    );
    assert!(balance_is(&pool, &w1.address, "100").await);

    // The replay (CREDITS_USAGE_REPLAY_FROM_BLOCK = the start): the lane
    // closes, the rebuild re-reads the log and arrives at the same rows.
    let replay = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        super::usage::Settings {
            replay_from_block: Some(1000),
            ..usage_settings(&rpc, chain_id, &contract, 50)
        },
    );
    super::usage::begin_replay(&pool, &replay.settings, &contract, 1000)
        .await
        .unwrap();
    assert!(
        replay.ready_at(chrono::Utc::now()).await.is_none(),
        "a rewound index is not trusted"
    );
    let out = replay.run_pass(None, true).await.unwrap();
    assert!(
        out.published && out.usages_written == 0 && out.consumed == 0 && out.failed == 1,
        "{out:?}"
    );
    assert_eq!(usages().await, 6);
    assert!(balance_is(&pool, &w1.address, "100").await);

    // Another manager on the same chain is refused until replayed.
    let other = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        usage_settings(
            &rpc,
            chain_id,
            "0x00000000000000000000000000000000000000aa",
            50,
        ),
    );
    let err = other.run_pass(None, true).await.unwrap_err().to_string();
    assert!(err.contains("CREDITS_USAGE_REPLAY_FROM_BLOCK"), "{err}");
    // An endpoint serving another chain is refused before any log is read.
    let wrong = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        super::usage::Settings {
            chain_id: 80_002,
            ..usage_settings(&rpc, chain_id, &contract, 50)
        },
    );
    let err = wrong.run_pass(None, true).await.unwrap_err().to_string();
    assert!(err.contains("serves chain 137"), "{err}");
    // With OPS_WRITES_ENABLED off the pass indexes but never folds or publishes.
    chain.lock().unwrap().finalized = 6_000;
    let read_only = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        usage_settings(&rpc, chain_id, &contract, 50),
    );
    let out = read_only.run_pass(None, false).await.unwrap();
    assert!(!out.published && out.indexed_to == 6_000, "{out:?}");

    // The expiry sweep waits for the index: s3's pledge expired an hour ago
    // by the clock, but the chain has been read only to about 2.2 h ago.
    sqlx::query("UPDATE credits.authorizations SET expires_at = $2 WHERE id = $1")
        .bind(&s3)
        .bind(super::store::now() - chrono::Duration::hours(1))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(credits().expire_stale_authorizations().await.unwrap(), 0);
    assert_eq!(
        auth_status(&pool, &s3).await,
        "authorized",
        "the index has not read past its expiry"
    );
    let blocked = credits()
        .spend(&w1.address, "90", "checkout:held", None)
        .await
        .expect_err("the held pledge still counts against the balance");
    assert!(matches!(blocked, ApiError::PaymentRequired(_)));
    chain.lock().unwrap().finalized = 9_990;
    chain.lock().unwrap().head = 10_000;
    let out = index.run_pass(None, true).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(
        credits().expire_stale_authorizations().await.unwrap(),
        1,
        "folded past the expiry: now it may lapse"
    );
    assert_eq!(auth_status(&pool, &s3).await, "expired");
    assert_eq!(
        Credits::new(pool.clone())
            .expire_stale_authorizations()
            .await
            .unwrap(),
        0,
        "without an index no pledge is released"
    );

    // The authorize lane over the ready index, then the reconciler's CreditUsed pass.
    let signer_key = "0x4c0883a69102937d6231471b5dbb6204fe512961708279f2e3e8a5d4b8e3e3e3";
    let mut settings = Settings::parse(RawSettings {
        writes_enabled: true,
        credits_onchain_authorize_enabled: true,
        credits_signer_key: Some(signer_key.into()),
        credits_manager_contract: Some(contract.clone()),
        mana_price_max_staleness_secs: 3600,
        ..RawSettings::default()
    })
    .unwrap();
    settings.usage = usage_settings(&rpc, chain_id, &contract, 50);
    let collection = "0xeede64bfaf8055492aa500846ec7c6e6a9f533d5";
    let market = super::tests::FakeMarket::default()
        .with_item(collection, "7", "2000000000000000000", true)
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
    let lane = app(state.clone());
    let (status, v) = call(
        &lane,
        &w1,
        "post",
        "/credits/credits/authorize",
        &[],
        Some(json!({ "usdPriceCents": 100, "contractAddress": collection, "itemId": "7" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["credit"]["contract"], contract.as_str());
    assert_eq!(
        v["maxCreditedValue"], "2040000000000000000",
        "1.00 USD at 0.5 USD/MANA is 2 MANA; 1.02 buffer, no headroom"
    );
    let (status, _, v) = send(
        &lane,
        "GET",
        "/credits/usage-index/status",
        HeaderMap::new(),
        None,
    )
    .await;
    assert_eq!(
        (
            status,
            v["ready"].as_bool(),
            v["cursor"]["foldedBlock"].as_i64()
        ),
        (StatusCode::OK, Some(true), Some(9_990)),
        "{v}"
    );
    let report = state.reconcile_report().await.unwrap();
    assert_eq!(report.credit_usage_index, "ready");
    let unpaid: Vec<&str> = report
        .credit_usages_reconciled
        .iter()
        .filter(|d| !d.consumed)
        .map(|d| d.credit_id.as_str())
        .collect();
    assert_eq!(
        unpaid,
        [s5.as_str()],
        "the used credit the wallet could not cover is listed, retried and still refused"
    );
    assert!(!report.ok);

    // A stale fold closes the lane again: 503 naming the source, nothing reserved.
    sqlx::query("UPDATE credits.usage_index_cursor SET folded_at = folded_at - interval '11 minutes' WHERE chain_id = 137").execute(&pool).await.unwrap();
    let (status, headers, v) = {
        let headers = signed_headers(&w1, "post", "/credits/credits/authorize").await;
        send(
            &lane,
            "POST",
            "/credits/credits/authorize",
            headers,
            Some(json!({ "usdPriceCents": 100, "contractAddress": collection, "itemId": "7" })),
        )
        .await
    };
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{v}");
    assert_eq!(
        (v["source"].as_str(), v["configure"].as_str()),
        (
            Some("credits-usage-index"),
            Some("CREDITS_USAGE_INDEX_ENABLED")
        )
    );
    assert_eq!(headers.get("retry-after").unwrap(), "60");
    let pledges: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.authorizations WHERE address = $1 AND contract IS NOT NULL",
    )
    .bind(&w1.address)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(pledges, 1, "the stale lane reserved nothing new");

    // A new manager on the chain: a partial replay is still refused and leaves the
    // cursor alone; a full one (CREDITS_USAGE_REPLAY_FROM_BLOCK = the start, as the
    // refusal says) rebinds the cursor and indexes the new manager from the start.
    let new_manager = "0x00000000000000000000000000000000000000bb";
    let partial = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        super::usage::Settings {
            replay_from_block: Some(5_000),
            ..usage_settings(&rpc, chain_id, new_manager, 50)
        },
    );
    let err = partial.run_pass(None, true).await.unwrap_err().to_string();
    assert!(
        err.contains("CREDITS_USAGE_REPLAY_FROM_BLOCK=1000"),
        "{err}"
    );
    let before = super::usage::cursor(&pool, chain_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (before.contract.as_str(), before.last_block),
        (contract.as_str(), 9_990),
        "the refused replay rewound nothing"
    );
    let rebound = super::usage::UsageIndex::new(
        credits(),
        Outbound::for_tests(),
        super::usage::Settings {
            replay_from_block: Some(1000),
            ..usage_settings(&rpc, chain_id, new_manager, 50)
        },
    );
    let settlements = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM credits.usage_settlements")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let settled = settlements().await;
    // A rewind whose write fails is not consumed: the same index retries it.
    sqlx::query(
        "CREATE FUNCTION credits.refuse_cursor_update() RETURNS trigger LANGUAGE plpgsql \
         AS $$ BEGIN RAISE EXCEPTION 'cursor write refused by the test'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER refuse_cursor_update BEFORE UPDATE ON credits.usage_index_cursor \
         FOR EACH ROW EXECUTE FUNCTION credits.refuse_cursor_update()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let err = format!("{:#}", rebound.run_pass(None, true).await.unwrap_err());
    assert!(err.contains("cursor write refused by the test"), "{err}");
    let kept = super::usage::cursor(&pool, chain_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (kept.contract.as_str(), kept.last_block),
        (contract.as_str(), 9_990),
        "the failed rewind changed nothing"
    );
    sqlx::query("DROP TRIGGER refuse_cursor_update ON credits.usage_index_cursor")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DROP FUNCTION credits.refuse_cursor_update()")
        .execute(&pool)
        .await
        .unwrap();
    let out = rebound.run_pass(None, true).await.unwrap();
    assert!(out.published && out.indexed_to == 9_990, "{out:?}");
    assert_eq!(
        (out.usages_written, out.consumed, out.failed),
        (0, 0, 0),
        "{out:?}: the new manager has no log, and the old one's are not folded as its own"
    );
    let after = super::usage::cursor(&pool, chain_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.contract, new_manager);
    assert_eq!(usages().await, 6, "the old manager's rows are kept");
    assert_eq!(settlements().await, settled, "and nothing new settles");

    // The rewind itself. A manager switch starts the new log exactly at its start,
    // even when the old cursor stood before it; a same-manager rewind never moves
    // the cursor forward; a partial rewind leaves another manager's cursor alone.
    let at = |start_block: u64, manager: &str| super::usage::Settings {
        start_block,
        ..usage_settings(&rpc, chain_id, manager, 50)
    };
    let row = || async {
        super::usage::cursor(&pool, chain_id)
            .await
            .unwrap()
            .unwrap()
    };
    sqlx::query(
        "UPDATE credits.usage_index_cursor SET contract = $2, last_block = 2000, \
         folded_block = NULL, folded_block_time = NULL, folded_at = NULL WHERE chain_id = $1",
    )
    .bind(chain_id)
    .bind(&contract)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        super::usage::begin_replay(&pool, &at(5_000, new_manager), new_manager, 5_000)
            .await
            .unwrap()
    );
    let r = row().await;
    assert_eq!(
        (r.contract.as_str(), r.last_block, r.folded_block),
        (new_manager, 4_999, None)
    );
    assert!(
        super::usage::begin_replay(&pool, &at(5_000, new_manager), new_manager, 7_000)
            .await
            .unwrap()
    );
    assert_eq!(
        row().await.last_block,
        4_999,
        "a later rewind on the same manager skips no block"
    );
    sqlx::query("UPDATE credits.usage_index_cursor SET last_block = 9000 WHERE chain_id = $1")
        .bind(chain_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        super::usage::begin_replay(&pool, &at(5_000, new_manager), new_manager, 7_000)
            .await
            .unwrap()
    );
    assert_eq!(
        row().await.last_block,
        6_999,
        "a same-manager rewind goes back to the block asked"
    );
    assert!(
        !super::usage::begin_replay(&pool, &at(5_000, &contract), &contract, 8_000)
            .await
            .unwrap()
    );
    let r = row().await;
    assert_eq!(
        (r.contract.as_str(), r.last_block),
        (new_manager, 6_999),
        "a partial rewind for another manager writes nothing"
    );

    // After the switch, the new manager's fold never releases a credit signed for the
    // old one: it could have been used on a chain nothing reads any more.
    sqlx::query(
        "UPDATE credits.usage_index_cursor SET folded_block = last_block, \
         folded_block_time = timezone('UTC', now()), folded_at = timezone('UTC', now()) WHERE chain_id = $1",
    )
    .bind(chain_id)
    .execute(&pool)
    .await
    .unwrap();
    let old_pledge: String = sqlx::query_scalar(
        "UPDATE credits.authorizations SET expires_at = timezone('UTC', now()) - interval '1 hour' \
         WHERE address = $1 AND contract = $2 AND status = 'authorized' RETURNING id",
    )
    .bind(&w1.address)
    .bind(&contract)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(credits().expire_stale_authorizations().await.unwrap(), 0);
    assert_eq!(
        auth_status(&pool, &old_pledge).await,
        "authorized",
        "the old manager's pledge stays held"
    );
    sqlx::query("UPDATE credits.authorizations SET contract = $2 WHERE id = $1")
        .bind(&old_pledge)
        .bind(new_manager)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        credits().expire_stale_authorizations().await.unwrap(),
        1,
        "the same pledge on the indexed manager lapses once folded past its expiry"
    );
    assert_eq!(auth_status(&pool, &old_pledge).await, "expired");

    db.drop().await;
}

/// Records that the CreditUsed index of chain 137 has folded past now, so a
/// sweep bound to it (`Credits::with_usage_index(137)`) lapses every pledge
/// already past its expiry. It writes the database's one cursor row of that
/// chain (a manager's row already there keeps its contract): only on a
/// database of the test's own.
pub(super) async fn index_folded_past_now(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO credits.usage_index_cursor \
             (chain_id, contract, last_block, folded_block, folded_block_time, folded_at, full_replay_started) \
         VALUES (137, $1, 100, 100, timezone('UTC', now()) + interval '1 hour', timezone('UTC', now()), true) \
         ON CONFLICT (chain_id) DO UPDATE SET folded_block_time = EXCLUDED.folded_block_time",
    )
    .bind(format!("0x{}", "c".repeat(40)))
    .execute(pool)
    .await
    .unwrap();
}

/// The cursor row of a CreditUsed index of `contract` on chain 137 that has
/// folded through block 1,000 of [`used_credit_index`]'s chain, whose time it
/// carries.
async fn folded_through_block_1000(pool: &PgPool, contract: &str) {
    sqlx::query(
        "INSERT INTO credits.usage_index_cursor \
             (chain_id, contract, last_block, folded_block, folded_block_time, folded_at, full_replay_started) \
         VALUES (137, $1, 1000, 1000, $2, $2, true)",
    )
    .bind(contract)
    .bind(super::store::now() - chrono::Duration::seconds(18_000))
    .execute(pool)
    .await
    .unwrap();
}

/// A pledge stays held until the CreditUsed index has read past its expiry;
/// with no index it is never released by the clock. The credit here was
/// signed while the index ran and used on chain shortly before it expired;
/// the node then runs without the index. The maintenance tick keeps the
/// pledge, so its cents stay unspendable, and once the index is back its fold
/// debits the use in full.
#[tokio::test]
async fn a_pledge_signed_under_the_index_stays_held_while_the_node_runs_without_it() {
    let Some(db) = OwnDatabase::create("usage_unindexed").await else {
        return;
    };
    let pool = db.pool.clone();
    let buyer = scratch_wallet();
    seed_wallet(&pool, &buyer.address, "0", "100").await;
    let pledge = salt();
    let expired = super::store::now() - chrono::Duration::minutes(1);
    authorization(&pool, &pledge, &buyer.address, 1_000, "authorized", expired).await;
    // Its use sits at block 1,500; the index had folded through block 1,000.
    let index = one_used_credit_index(&pool, &buyer.address, &pledge).await;
    folded_through_block_1000(&pool, index.settings.contract.as_deref().unwrap()).await;

    let unindexed = Credits::new(pool.clone());
    super::maintenance::run_once(&unindexed).await.unwrap();
    assert_eq!(unindexed.expire_stale_authorizations().await.unwrap(), 0);
    assert_eq!(
        auth_status(&pool, &pledge).await,
        "authorized",
        "past its expiry by the clock, but nothing has read the chain past it"
    );
    let held = unindexed.spendable(&buyer.address).await.unwrap();
    assert_eq!((held.held_cents, held.spendable_cents()), (1_000, 0));

    let out = index.run_pass(None, true).await.unwrap();
    assert!(
        out.published && out.consumed == 1 && out.failed == 0,
        "{out:?}"
    );
    assert_eq!(auth_status(&pool, &pledge).await, "consumed");
    assert!(
        balance_is(&pool, &buyer.address, "0").await,
        "the use is debited in full: {}",
        available(&pool, &buyer.address).await
    );
    let unpaid: i64 = sqlx::query_scalar("SELECT count(*) FROM credits.alerts WHERE kind = $1")
        .bind(super::alerts::UNPAID_CONSUMPTION)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(unpaid, 0);
    db.drop().await;
}

/// The bound the sweep reads moves only with a published fold. A pass with
/// operator-plane writes off reads a use but neither folds nor publishes, a
/// stop block short of the finalized block folds without publishing, and a
/// replay clears the published fold: in each case a pledge past its expiry
/// stays held. A complete pass then publishes, and the pledge lapses.
#[tokio::test]
async fn only_a_published_fold_moves_the_expiry_bound() {
    let Some(db) = OwnDatabase::create("usage_bound").await else {
        return;
    };
    let pool = db.pool.clone();
    let buyer = scratch_wallet();
    seed_wallet(&pool, &buyer.address, "0", "150").await;
    let (used, unused) = (salt(), salt());
    // Both expire between the chain times of blocks 1,500 and 1,800.
    let expiry = super::store::now() - chrono::Duration::seconds(16_700);
    authorization(&pool, &used, &buyer.address, 1_000, "authorized", expiry).await;
    authorization(&pool, &unused, &buyer.address, 500, "authorized", expiry).await;
    let index = one_used_credit_index(&pool, &buyer.address, &used).await;
    folded_through_block_1000(&pool, index.settings.contract.as_deref().unwrap()).await;
    let sweep = || async {
        Credits::new(pool.clone())
            .with_usage_index(137)
            .expire_stale_authorizations()
            .await
            .unwrap()
    };
    let folded = || async {
        super::usage::cursor(&pool, 137)
            .await
            .unwrap()
            .unwrap()
            .folded_block
    };

    let out = index.run_pass(None, false).await.unwrap();
    assert!(
        !out.published && out.indexed_to == 1_990 && out.consumed == 0,
        "{out:?}"
    );
    assert_eq!(folded().await, Some(1_000), "writes off: nothing folded");
    assert_eq!(sweep().await, 0, "the use is read, not folded: both held");

    let stopped = super::usage::UsageIndex::new(
        Credits::new(pool.clone()).with_usage_index(137),
        Outbound::for_tests(),
        super::usage::Settings {
            stop_block: Some(1_800),
            ..index.settings.clone()
        },
    );
    let out = stopped.run_pass(None, true).await.unwrap();
    assert!(!out.published && out.consumed == 1, "{out:?}");
    assert_eq!(auth_status(&pool, &used).await, "consumed");
    assert_eq!(
        folded().await,
        Some(1_000),
        "a stop block publishes nothing"
    );
    assert_eq!(sweep().await, 0);
    assert_eq!(auth_status(&pool, &unused).await, "authorized");

    super::usage::begin_replay(
        &pool,
        &index.settings,
        index.settings.contract.as_deref().unwrap(),
        1_000,
    )
    .await
    .unwrap();
    assert_eq!(folded().await, None);
    assert_eq!(sweep().await, 0, "a replay holds every pledge");
    assert_eq!(auth_status(&pool, &unused).await, "authorized");

    let out = index.run_pass(None, true).await.unwrap();
    assert!(out.published, "{out:?}");
    assert_eq!(sweep().await, 1, "folded past its expiry: now it lapses");
    assert_eq!(auth_status(&pool, &unused).await, "expired");
    assert_eq!(auth_status(&pool, &used).await, "consumed");
    db.drop().await;
}

#[test]
fn the_tick_and_the_sweep_share_one_expiry_bound() {
    assert!(super::maintenance::TICK_SQL.contains(&super::usage::expiry_bound_sql("$1", "$4")));
}

/// `cargo test --lib credits::tests::live -- --ignored`: the CreditUsed
/// index over the last 50,000 Polygon blocks of the production manager
/// through rpc.decentraland.org/polygon (10,000-block windows), killed after
/// its first window and resumed by a fresh index: no duplicate, published.
#[tokio::test]
#[ignore = "reads rpc.decentraland.org/polygon"]
async fn live_usage_index_over_the_production_manager() {
    let Some(db) = OwnDatabase::create("usagelive").await else {
        return;
    };
    let http = Outbound::new(crate::http::HttpClientCfg::default()).unwrap();
    let rpc = "https://rpc.decentraland.org/polygon";
    let contract = "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5";
    let probe = super::usage::Rpc::at(&http, rpc);
    let finalized = super::usage::finalized(&probe).await.unwrap();
    let settings = |budget: usize| super::usage::Settings {
        enabled: true,
        rpc_url: Some(rpc.to_string()),
        chain_id: 137,
        contract: Some(contract.to_string()),
        start_block: finalized.number - 50_000,
        requests_per_pass: budget,
        ..super::usage::Settings::default()
    };
    let credits = Credits::new(db.pool.clone()).with_usage_index(137);
    let first = super::usage::UsageIndex::new(credits.clone(), http.clone(), settings(1));
    let started = std::time::Instant::now();
    let out = first.run_pass(None, true).await.unwrap();
    eprintln!(
        "pass 1 (killed after one request): {out:?} in {:?}",
        started.elapsed()
    );
    drop(first);
    let index = super::usage::UsageIndex::new(credits, http, settings(20));
    let started = std::time::Instant::now();
    let out = index.run_pass(None, true).await.unwrap();
    let (rows, distinct): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT (block_number, log_index)) FROM credits.usages",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    eprintln!(
        "pass 2 (resumed): {out:?} in {:?}; {rows} CreditUsed logs, {distinct} distinct",
        started.elapsed()
    );
    assert!(out.published && rows == distinct, "{out:?}");
    assert!(index.ready_at(chrono::Utc::now()).await.is_some());
    db.drop().await;
}

/// The job's pass (`UsageIndex::gated_pass`) folds into the ledger, so it writes only while
/// OPS_WRITES_ENABLED is on: with the switch off it indexes the log and neither folds nor
/// publishes, and the authorize lane stays closed; the switch on folds the same usage and
/// publishes.
#[tokio::test]
async fn the_usage_pass_folds_and_publishes_only_while_the_switch_lets_it() {
    use crate::shared::writes::PassGate;
    let Some(db) = OwnDatabase::create("usage_hold").await else {
        return;
    };
    let pool = db.pool.clone();
    let chain_id: i64 = 137;
    let contract = format!("0x{}", &uuid::Uuid::new_v4().simple().to_string()[..32]) + "00000000";
    let wallet = scratch_wallet();
    seed_wallet(&pool, &wallet.address, "0", "100").await;
    let pledge = salt();
    let later = super::store::now() + chrono::Duration::minutes(10);
    authorization(&pool, &pledge, &wallet.address, 500, "authorized", later).await;
    let chain: SharedChain = Arc::new(std::sync::Mutex::new(ChainStub {
        chain_id,
        head: 2_000,
        finalized: 1_990,
        limit: 1_000,
        t_base: chrono::Utc::now().timestamp() - 20_000,
        logs: vec![credit_used_log(
            &contract,
            1_500,
            0,
            &wallet.address,
            &pledge,
            10u128.pow(19),
            10u128.pow(19),
        )],
        get_logs: 0,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = format!("http://{}", listener.local_addr().unwrap());
    let stub = axum::Router::new()
        .route("/", axum::routing::post(chain_rpc))
        .with_state(chain.clone());
    tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
    let index = Arc::new(super::usage::UsageIndex::new(
        Credits::new(pool.clone()).with_usage_index(chain_id),
        Outbound::for_tests(),
        usage_settings(&rpc, chain_id, &contract, 50),
    ));
    let gate = Arc::new(PassGate::new(super::usage::JOB_NAME));

    let out = index.gated_pass(None, &gate, false).await.unwrap();
    assert!(
        !out.published && out.indexed_to == 1_990,
        "switch off: {out:?}"
    );
    assert_eq!(out.consumed, 0, "switch off: {out:?}");
    assert_eq!(
        auth_status(&pool, &pledge).await,
        "authorized",
        "off: the used credit is indexed, not folded"
    );
    assert!(index.ready_at(chrono::Utc::now()).await.is_none());

    let out = index.gated_pass(None, &gate, true).await.unwrap();
    assert!(out.published && out.consumed == 1, "switch on: {out:?}");
    assert_eq!(auth_status(&pool, &pledge).await, "consumed");
    assert!(index.ready_at(chrono::Utc::now()).await.is_some());

    // A skipped fold says why in the job's report.
    let jobs = crate::jobs::Jobs::new();
    {
        let (index, gate) = (index.clone(), gate.clone());
        jobs.spawn("usage-switch-off", move |ctx| async move {
            index.gated_pass(Some(&ctx), &gate, false).await.map(|_| ())
        });
    }
    let done = |r: &crate::jobs::JobReport| {
        matches!(
            r.state,
            crate::jobs::JobState::Finished | crate::jobs::JobState::Failed
        )
    };
    let mut reports = jobs.report();
    for _ in 0..200 {
        if reports.iter().all(done) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        reports = jobs.report();
    }
    assert!(
        reports
            .iter()
            .all(|r| matches!(r.state, crate::jobs::JobState::Finished)),
        "the pass finishes"
    );
    let progress = |name: &str| {
        reports
            .iter()
            .find(|r| r.name == name)
            .and_then(|r| r.progress.clone())
            .unwrap_or_default()
    };
    let off = progress("usage-switch-off");
    assert!(
        off.contains("not folded, not published") && off.contains("OPS_WRITES_ENABLED=false"),
        "{off}"
    );
    db.drop().await;
}

/// A usage index over a chain stub holding one CreditUsed log of `pledge`
/// (10 MANA at block 1_500), for `wallet`.
pub(super) async fn one_used_credit_index(
    pool: &PgPool,
    wallet: &str,
    pledge: &str,
) -> super::usage::UsageIndex {
    used_credit_index(pool, wallet, pledge, 10u128.pow(19)).await
}

/// [`one_used_credit_index`] with `used` wei consumed.
pub(super) async fn used_credit_index(
    pool: &PgPool,
    wallet: &str,
    pledge: &str,
    used: u128,
) -> super::usage::UsageIndex {
    let chain_id: i64 = 137;
    let contract = format!("0x{}", &uuid::Uuid::new_v4().simple().to_string()[..32]) + "00000000";
    let chain: SharedChain = Arc::new(std::sync::Mutex::new(ChainStub {
        chain_id,
        head: 2_000,
        finalized: 1_990,
        limit: 1_000,
        t_base: chrono::Utc::now().timestamp() - 20_000,
        logs: vec![credit_used_log(
            &contract,
            1_500,
            0,
            wallet,
            pledge,
            10u128.pow(19),
            used,
        )],
        get_logs: 0,
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rpc = format!("http://{}", listener.local_addr().unwrap());
    let stub = axum::Router::new()
        .route("/", axum::routing::post(chain_rpc))
        .with_state(chain);
    tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });
    super::usage::UsageIndex::new(
        Credits::new(pool.clone()).with_usage_index(chain_id),
        Outbound::for_tests(),
        usage_settings(&rpc, chain_id, &contract, 50),
    )
}

async fn credit_used_spends(pool: &PgPool, pledge: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM credits.ledger WHERE kind = 'spend' AND tx_ref = $1")
        .bind(format!("credit-used:{pledge}"))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A used credit's own pledge does not count against its debit: a 60-credit
/// pledge on a 100-credit wallet settles in one pass and leaves 40, and a
/// second pass moves nothing.
#[tokio::test]
async fn a_used_credit_above_half_the_balance_debits_once_in_one_pass() {
    let Some(db) = OwnDatabase::create("usage_own_pledge").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    seed_wallet(&pool, &wallet.address, "0", "100").await;
    let pledge = salt();
    let later = super::store::now() + chrono::Duration::minutes(10);
    authorization(&pool, &pledge, &wallet.address, 600, "authorized", later).await;
    let index = one_used_credit_index(&pool, &wallet.address, &pledge).await;

    let out = index.run_pass(None, true).await.unwrap();
    assert!(
        out.published && out.consumed == 1 && out.failed == 0,
        "{out:?}"
    );
    assert_eq!(auth_status(&pool, &pledge).await, "consumed");
    assert!(balance_is(&pool, &wallet.address, "40").await);
    assert_eq!(credit_used_spends(&pool, &pledge).await, 1);

    let again = index.run_pass(None, true).await.unwrap();
    assert!(
        again.published && again.consumed == 0 && again.failed == 0,
        "{again:?}"
    );
    assert_eq!(auth_status(&pool, &pledge).await, "consumed");
    assert!(
        balance_is(&pool, &wallet.address, "40").await,
        "the second pass debits nothing"
    );
    assert_eq!(credit_used_spends(&pool, &pledge).await, 1);
    db.drop().await;
}

/// A job context under a lease another process has since claimed: what a
/// pass still running after its lease moved holds.
pub(super) async fn superseded_ctx(
    pool: &PgPool,
    name: &'static str,
) -> (crate::jobs::Jobs, crate::jobs::JobContext) {
    let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
    let jobs = crate::jobs::Jobs::with_leases(
        pool.clone(),
        crate::jobs::LeaseSettings {
            namespace: namespace.clone(),
            ..Default::default()
        },
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    jobs.spawn_leased(name, move |ctx: crate::jobs::JobContext| {
        let tx = tx.clone();
        async move {
            let _ = tx.send(ctx.clone());
            ctx.cancel.cancelled().await;
            Ok(())
        }
    });
    let ctx = rx.recv().await.expect("the leased body ran");
    let claimed = sqlx::query(
        "UPDATE ops.job_lease_fence SET generation = generation + 1 WHERE namespace = $1 AND name = $2",
    )
    .bind(&namespace)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(claimed.rows_affected(), 1);
    (jobs, ctx)
}

/// A pass still running after another process took its lease commits no
/// window, settles no usage and publishes no fold, and a window read on top
/// of a block the cursor left is refused.
#[tokio::test]
async fn a_stale_usage_pass_commits_no_window() {
    let Some(db) = OwnDatabase::create("usage_stale").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    seed_wallet(&pool, &wallet.address, "0", "100").await;
    let pledge = salt();
    let later = super::store::now() + chrono::Duration::minutes(10);
    authorization(&pool, &pledge, &wallet.address, 600, "authorized", later).await;
    let index = one_used_credit_index(&pool, &wallet.address, &pledge).await;
    let cursor = async || -> Option<(String, i64)> {
        sqlx::query_as(
            "SELECT contract, last_block FROM credits.usage_index_cursor WHERE chain_id = 137",
        )
        .fetch_optional(&pool)
        .await
        .unwrap()
    };

    let (jobs, stale) = superseded_ctx(&pool, "credits-usage-index").await;
    let refused = format!(
        "{:#}",
        index.run_pass(Some(&stale), true).await.unwrap_err()
    );
    assert!(refused.contains("was taken again"), "{refused}");
    let (contract, standing) = cursor().await.expect("the pass created its cursor");
    assert!(standing < 1_500, "no window was committed: {standing}");
    assert_eq!(auth_status(&pool, &pledge).await, "authorized");
    assert_eq!(credit_used_spends(&pool, &pledge).await, 0);

    // A window read on top of another block than the cursor's.
    let mut conn = pool.acquire().await.unwrap();
    assert!(matches!(
        super::usage::set_cursor(&mut conn, 137, &contract, standing + 7, standing + 9).await,
        Err(sqlx::Error::RowNotFound)
    ));
    drop(conn);
    assert_eq!(cursor().await, Some((contract, standing)));

    // The log is indexed but not settled (the operator plane's writes held):
    // the cursor stands at the target with an unsettled usage behind it.
    let out = index.run_pass(None, false).await.unwrap();
    assert!(!out.published && out.consumed == 0, "{out:?}");
    let (_, caught_up) = cursor().await.unwrap();
    assert!(
        caught_up >= 1_500,
        "the log's block is indexed: {caught_up}"
    );

    // A stale pass with nothing to index goes straight to the fold: it
    // settles nothing and publishes nothing.
    let refused = format!(
        "{:#}",
        index.run_pass(Some(&stale), true).await.unwrap_err()
    );
    assert!(refused.contains("was taken again"), "{refused}");
    assert_eq!(auth_status(&pool, &pledge).await, "authorized");
    assert_eq!(credit_used_spends(&pool, &pledge).await, 0);
    assert!(balance_is(&pool, &wallet.address, "100").await);
    let folded: Option<i64> = sqlx::query_scalar(
        "SELECT folded_block FROM credits.usage_index_cursor WHERE chain_id = 137",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(folded, None, "nothing was published");

    let out = index.run_pass(None, true).await.unwrap();
    assert!(out.published && out.consumed == 1, "{out:?}");
    assert_eq!(auth_status(&pool, &pledge).await, "consumed");

    // With every log settled, the stale pass still publishes nothing.
    let refused = format!(
        "{:#}",
        index.run_pass(Some(&stale), true).await.unwrap_err()
    );
    assert!(refused.contains("was taken again"), "{refused}");
    jobs.shutdown(std::time::Duration::from_secs(5)).await;
    db.drop().await;
}

/// Another live pledge still counts against the debit: with 50 credits held
/// by a second `authorized` pledge, a 60-credit used credit on a 100-credit
/// wallet is refused, and its authorization stays `authorized`.
#[tokio::test]
async fn a_used_credit_another_pledge_leaves_uncovered_keeps_its_authorization() {
    let Some(db) = OwnDatabase::create("usage_other_pledge").await else {
        return;
    };
    let pool = db.pool.clone();
    let wallet = scratch_wallet();
    seed_wallet(&pool, &wallet.address, "0", "100").await;
    let (pledge, other) = (salt(), salt());
    let later = super::store::now() + chrono::Duration::minutes(10);
    authorization(&pool, &pledge, &wallet.address, 600, "authorized", later).await;
    authorization(&pool, &other, &wallet.address, 500, "authorized", later).await;
    let index = one_used_credit_index(&pool, &wallet.address, &pledge).await;

    let out = index.run_pass(None, true).await.unwrap();
    assert!(
        out.published && out.consumed == 0 && out.failed == 1,
        "{out:?}"
    );
    assert_eq!(
        auth_status(&pool, &pledge).await,
        "authorized",
        "the refused debit rolls the early flip back"
    );
    assert_eq!(auth_status(&pool, &other).await, "authorized");
    assert!(balance_is(&pool, &wallet.address, "100").await);
    assert_eq!(credit_used_spends(&pool, &pledge).await, 0);
    let settlements: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM credits.usage_settlements WHERE authorization_id = $1",
    )
    .bind(&pledge)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(settlements, 0);
    db.drop().await;
}

/// `serve` runs the CreditUsed index through `State::spawn_jobs`, beside the other credits
/// writers; `catalyst index` builds no credits state.
#[tokio::test]
async fn the_credits_jobs_carry_the_usage_index_when_it_is_configured() {
    let Some(db) = OwnDatabase::create("usage_jobs").await else {
        return;
    };
    let names = |enabled: bool| {
        let pool = db.pool.clone();
        async move {
            let mut settings = Settings::parse(RawSettings::default()).unwrap();
            settings.usage = super::usage::Settings {
                enabled,
                ..usage_settings(
                    "http://127.0.0.1:9",
                    137,
                    "0x00000000000000000000000000000000000000aa",
                    1,
                )
            };
            let state: SharedState = Arc::new(State::with_sources(
                pool,
                Outbound::for_tests(),
                settings,
                Arc::new(super::tests::FakeMarket::default()),
                Arc::new(MockPayments::default()),
                None,
            ));
            let jobs = crate::jobs::Jobs::new();
            state.spawn_jobs(&jobs).await;
            let names: Vec<String> = jobs.report().into_iter().map(|j| j.name).collect();
            jobs.shutdown(std::time::Duration::from_secs(5)).await;
            names
        }
    };
    let on = names(true).await;
    assert!(on.iter().any(|n| n == super::usage::JOB_NAME), "{on:?}");
    let off = names(false).await;
    assert!(!off.iter().any(|n| n == super::usage::JOB_NAME), "{off:?}");
    db.drop().await;
}
