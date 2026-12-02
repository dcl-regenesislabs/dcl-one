//! Two Shop instances on one database and one chain per network, sharing the
//! relayer key and the credits revoker key, run the relayer's money paths at
//! the same time: broker buys (buy and forward legs), NAME buys and
//! transfers, escrow releases and reclaims, relayed meta-transactions and
//! credit revocations. One instance stops in the middle of a recorded send,
//! sends are lost before the node takes them, and answers are lost after it
//! took them. Overlapping reconcile and revocation passes from both
//! instances, and client retries, then settle everything: first while the
//! chains' last blocks are not final and, for one round, while nothing
//! mines, then on final blocks.
//!
//! The fake chains ([`FakeChain`]) decode every transaction they are sent and
//! report any two different ones for one (sender, nonce). At the end every
//! ledger row is final, and the set of mined transactions is exactly the set
//! of hashes the rows hold: nothing sent twice, nothing lost.

use std::collections::BTreeSet;

use tokio::task::JoinSet;

use super::*;
use crate::credits::Credits;
use crate::credits::settlement::Revoker;
use crate::evm::chain::ChainComponent;
use crate::evm::fake_chain::{CallAnswer, ChainTx, FakeChain};
use crate::test_db::OwnDatabase;

const POLYGON: u64 = 137;
const ETHEREUM: u64 = 1;
const REVOKED_MANAGER: &str = "0x00000000000000000000000000000000000000c1";

const BROKER_BUYS: u64 = 4;
const NAME_BUYS: u64 = 2;
const NAME_TRANSFERS: u64 = 3;
const RELEASES: u64 = 3;
const RECLAIMS: u64 = 2;
const RELAYS: usize = 4;
const REVOCATIONS: u64 = 4;

/// The settle rounds after the concurrent run; each ages dead looks past the
/// ten minutes a release waits for, so a few rounds settle any dead send.
const SETTLE_ROUNDS: usize = 12;

/// The first settle rounds run while no block is final, so nothing that
/// waits for finality may be released; the round [`HELD_ROUND`] also mines
/// nothing until its passes are done.
const UNFINAL_ROUNDS: usize = 3;
const HELD_ROUND: usize = 1;

/// More blocks than the run mines: no block is final while it applies.
const NO_FINALITY: u64 = 1_000;

/// One simulated process: its own pool, state, signers and revoker.
#[derive(Clone)]
struct Instance {
    state: SharedState,
    app: axum::Router,
    revoker: Arc<Revoker>,
}

async fn instance(
    db: &OwnDatabase,
    polygon_url: &str,
    ethereum_url: &str,
    relayer_key: &str,
    revoker_key: &str,
) -> Instance {
    let pool = db.another_pool(10).await;
    let settings = Settings {
        polygon_rpc_url: Some(polygon_url.into()),
        eth_rpc_url: Some(ethereum_url.into()),
        meta_tx_broadcast_enabled: true,
        relayer_private_key: Some(relayer_key.into()),
        admin_token: Some(ADMIN.into()),
        landiler_escrow_address: Some(ESCROW.into()),
        ..Settings::for_tests()
    };
    let state = state(pool.clone(), settings);
    let chain = Arc::new(ChainComponent::new(
        Outbound::for_tests(),
        polygon_url,
        Duration::from_secs(5),
    ));
    let revoker = Revoker::new(Credits::new(pool), chain, revoker_key, POLYGON as i64)
        .expect("revoker builds");
    Instance {
        app: router(state.clone()),
        state,
        revoker: Arc::new(revoker),
    }
}

/// Polygon's contract reads: a Decentraland collection's proxy code and
/// beacon, the meta-transaction nonce and domain separator; anything else
/// reverts.
fn polygon_calls(method: &str, params: &Value) -> CallAnswer {
    match method {
        "eth_getCode" => Some(Ok(json!(collection_proxy_code()))),
        "eth_getStorageAt" => Some(Ok(json!(format!(
            "0x{}{}",
            "0".repeat(24),
            "ddb3781fff645325c8896aa1f067baa381607ecc"
        )))),
        "eth_call" => {
            let call = &params[0];
            let data = call
                .get("input")
                .or_else(|| call.get("data"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let bytes = hex::decode(data.trim_start_matches("0x")).unwrap_or_default();
            let selector = bytes.get(0..4).unwrap_or_default();
            if selector == <chain_abi::getNonceCall as SolCall>::SELECTOR {
                Some(Ok(json!(format!("0x{}", "0".repeat(64)))))
            } else if selector == <chain_abi::domainSeparatorCall as SolCall>::SELECTOR {
                Some(Ok(json!(format!(
                    "0x{}",
                    hex::encode(TEST_DOMAIN_SEPARATOR)
                ))))
            } else {
                Some(Err("execution reverted".into()))
            }
        }
        _ => None,
    }
}

/// Ethereum's contract reads all revert: no NAME is registered.
fn ethereum_calls(method: &str, _params: &Value) -> CallAnswer {
    (method == "eth_call").then(|| Err("execution reverted".into()))
}

/// A store buy mints one token of [`COLLECTION`] to its sender (the
/// relayer), numbered by its block so every mint is a different token.
fn mint_logs(tx: &ChainTx) -> Vec<Value> {
    let store = crate::evm::contracts_addrs::DclContracts::for_chain(POLYGON)
        .unwrap()
        .collection_store;
    if tx.to != Some(store) {
        return Vec::new();
    }
    vec![json!({
        "address": COLLECTION,
        "topics": [
            format!("{:#x}", alloy_primitives::keccak256("Transfer(address,address,uint256)")),
            format!("0x{}", "0".repeat(64)),
            format!("0x{:0>64}", hex::encode(tx.from)),
            format!("0x{:064x}", tx.block.unwrap_or_default()),
        ],
        "data": "0x",
    })]
}

/// A request carrying an idempotency key, retried until its row is final.
#[derive(Clone, Debug)]
struct Keyed {
    path: &'static str,
    key: String,
    body: Value,
}

impl Keyed {
    async fn post(&self, on: &Instance) {
        let _ = keyed_post(&on.app, self.path, &self.key, &self.body).await;
    }
}

/// A relayed meta-transaction of its own user, retried until it relays.
async fn relay(on: &Instance, user: &PrivateKeySigner) {
    let from = format!("{:#x}", user.address());
    let calldata = signed_split_calldata(user, FS);
    let _ = send(
        &on.app,
        "POST",
        "/v1/transactions",
        Some(tx_body(&from, COLLECTION, &calldata)),
        &[],
    )
    .await;
}

/// A broker reconcile pass of both signers, with the pass clock past the
/// settle grace so every row is due.
async fn reconcile(state: &SharedState) {
    use crate::checkout::reconcile::{
        reconcile_escrow_actions_once, reconcile_name_transfers_once, reconcile_once,
    };
    let clock = now() + chrono::Duration::minutes(3);
    let polygon = state.transaction.direct_signer().unwrap();
    let ethereum = state.eth_signer.as_ref().unwrap();
    reconcile_once(state, polygon, clock).await.unwrap();
    reconcile_escrow_actions_once(state, polygon, clock)
        .await
        .unwrap();
    reconcile_once(state, ethereum, clock).await.unwrap();
    reconcile_name_transfers_once(state, ethereum, clock)
        .await
        .unwrap();
}

/// Moves every first dead look an hour into the past, as if the next look
/// came that much later.
async fn age_dead_looks(pool: &PgPool) {
    for table in [
        "shop.broker_purchases",
        "shop.escrow_actions",
        "shop.name_transfers",
        "credits.revocations",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET dead_seen_at = dead_seen_at - interval '1 hour' \
             WHERE dead_seen_at IS NOT NULL"
        )))
        .execute(pool)
        .await
        .unwrap();
    }
}

/// What the ledgers hold: the rows not yet final, and the transaction
/// hashes of the final ones.
#[derive(Debug, Default)]
struct Ledgers {
    unsettled: Vec<String>,
    hashes: Vec<String>,
}

/// A broker purchase's key, mode, status and leg hashes.
type BuyRow = (String, String, String, Option<String>, Option<String>);

async fn ledgers(pool: &PgPool, users: &[PrivateKeySigner]) -> Ledgers {
    let mut out = Ledgers::default();
    let buys: Vec<BuyRow> = sqlx::query_as(
        "SELECT idempotency_key, mode, status, tx_hash, forward_tx_hash \
         FROM shop.broker_purchases ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for (key, mode, status, tx, forward) in buys {
        let has_forward = mode == "primary";
        match (status.as_str(), tx, forward) {
            ("confirmed", Some(tx), Some(forward)) if has_forward => {
                out.hashes.extend([tx, forward]);
            }
            ("confirmed", Some(tx), None) if !has_forward => out.hashes.push(tx),
            (status, ..) => out.unsettled.push(format!("broker {key}: {status}")),
        }
    }
    for table in ["shop.escrow_actions", "shop.name_transfers"] {
        let rows: Vec<(Option<String>, String, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT idempotency_key, status, tx_hash FROM {table} ORDER BY id"
            )))
            .fetch_all(pool)
            .await
            .unwrap();
        for (key, status, tx) in rows {
            match (status.as_str(), tx) {
                ("confirmed", Some(tx)) => out.hashes.push(tx),
                (status, _) => out.unsettled.push(format!("{table} {key:?}: {status}")),
            }
        }
    }
    let revocations: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "SELECT credit_hash, status, tx_hash FROM credits.revocations ORDER BY credit_hash",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    for (credit, status, tx) in revocations {
        match (status.as_str(), tx) {
            ("confirmed", Some(tx)) => out.hashes.push(tx),
            (status, _) => out.unsettled.push(format!("revocation {credit}: {status}")),
        }
    }
    for user in users {
        let relayed: Vec<String> = sqlx::query_scalar(
            "SELECT tx_hash FROM economy.transactions \
             WHERE user_address = $1 AND tx_hash IS NOT NULL",
        )
        .bind(format!("{:#x}", user.address()))
        .fetch_all(pool)
        .await
        .unwrap();
        if relayed.is_empty() {
            out.unsettled
                .push(format!("relay of {:#x}: not relayed", user.address()));
        }
        out.hashes.extend(relayed);
    }
    out
}

/// The hash `key`'s row recorded for a send that did not reach the node.
async fn recorded_unsent(pool: &PgPool, table: &str, key: &str) -> String {
    let (status, hash): (String, Option<String>) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT status, tx_hash FROM {table} WHERE idempotency_key = $1"
    )))
    .bind(key)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(status, "sent", "{key} is recorded before its send");
    hash.unwrap_or_else(|| panic!("{key} recorded no hash"))
}

async fn relayed(pool: &PgPool, user: &PrivateKeySigner) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM economy.transactions \
         WHERE user_address = $1 AND tx_hash IS NOT NULL)",
    )
    .bind(format!("{:#x}", user.address()))
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn keyed_final(pool: &PgPool, op: &Keyed) -> bool {
    let table = match op.path {
        "/v1/broker/buy" | "/v1/broker/names/buy" => "shop.broker_purchases",
        "/v1/broker/names/transfer" => "shop.name_transfers",
        _ => "shop.escrow_actions",
    };
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 FROM {table} WHERE idempotency_key = $1 AND status = 'confirmed')"
    )))
    .bind(&op.key)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Every pass both instances run in one round, side by side.
fn passes(tasks: &mut JoinSet<()>, a: &Instance, b: &Instance) {
    for on in [a, b] {
        let state = on.state.clone();
        tasks.spawn(async move { reconcile(&state).await });
        let revoker = on.revoker.clone();
        tasks.spawn(async move {
            revoker.run_pass(None).await.expect("revocation pass");
        });
    }
}

/// For each transaction recorded and never sent: whether its key's row
/// still holds it, and whether the row released it as dead.
async fn unsent_states(pool: &PgPool, unsent: &[(&str, &str, String)]) -> Vec<(bool, bool)> {
    let mut states = Vec::new();
    for (table, key, hash) in unsent {
        let (final_hash, released): (Option<String>, Option<Vec<String>>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT tx_hash, released_tx_hashes FROM {table} WHERE idempotency_key = $1"
            )))
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap();
        states.push((
            final_hash.as_deref() == Some(hash.as_str()),
            released.unwrap_or_default().contains(hash),
        ));
    }
    states
}

/// The hashes both chains mined.
fn mined_hashes(polygon: &FakeChain, ethereum: &FakeChain) -> BTreeSet<String> {
    polygon
        .mined()
        .iter()
        .chain(ethereum.mined().iter())
        .map(|tx| format!("{:#x}", tx.hash))
        .collect()
}

async fn join(mut tasks: JoinSet<()>) {
    while let Some(done) = tasks.join_next().await {
        done.expect("a task of the run panicked");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_instances_send_every_money_operation_once() {
    let Some(db) = OwnDatabase::create("relayer_instances").await else {
        return;
    };
    let (polygon, polygon_url) = FakeChain::new(POLYGON)
        .with_calls(polygon_calls)
        .with_logs(mint_logs)
        .spawn()
        .await;
    let (ethereum, ethereum_url) = FakeChain::new(ETHEREUM)
        .with_calls(ethereum_calls)
        .spawn()
        .await;
    let relayer_key = hex::encode(PrivateKeySigner::random().to_bytes());
    let revoker_key = hex::encode(PrivateKeySigner::random().to_bytes());
    // Each instance calls the chains on its own path, so the chains can tell
    // which one sent what.
    let a = instance(
        &db,
        &format!("{polygon_url}/a"),
        &format!("{ethereum_url}/a"),
        &relayer_key,
        &revoker_key,
    )
    .await;
    let b = instance(
        &db,
        &format!("{polygon_url}/b"),
        &format!("{ethereum_url}/b"),
        &relayer_key,
        &revoker_key,
    )
    .await;
    for chain in [&polygon, &ethereum] {
        chain.lag_finality(NO_FINALITY);
    }

    seed_collection(&db.pool, COLLECTION).await;
    let creator = format!("{:#x}", PrivateKeySigner::random().address());
    for item in 1..=BROKER_BUYS {
        seed_item(&db.pool, COLLECTION, item, "wearable_v2", &creator).await;
    }
    for n in 1..=REVOCATIONS {
        sqlx::query(
            "INSERT INTO credits.revocations (credit_hash, authorization_id, chain_id, contract, reason) \
             VALUES ($1, 'auth', $2, $3, 'consumed')",
        )
        .bind(format!("0x{n:064x}"))
        .bind(POLYGON as i64)
        .bind(REVOKED_MANAGER)
        .execute(&db.pool)
        .await
        .unwrap();
    }

    let mut ops = Vec::new();
    for item in 1..=BROKER_BUYS {
        ops.push(Keyed {
            path: "/v1/broker/buy",
            key: format!("buy-{item}"),
            body: json!({ "collection": COLLECTION, "priceWei": "1000000000000000000", "escrowAddress": ESCROW, "buyerAddress": BUYER, "mode": "primary", "itemId": item.to_string() }),
        });
    }
    for n in 0..NAME_BUYS {
        let name = format!("twin{}", char::from(b'a' + n as u8));
        ops.push(Keyed {
            path: "/v1/broker/names/buy",
            key: format!("name-{name}"),
            body: json!({ "mode": "mint", "name": name, "buyerAddress": BUYER }),
        });
    }
    for token in 1..=NAME_TRANSFERS {
        ops.push(Keyed {
            path: "/v1/broker/names/transfer",
            key: format!("transfer-{token}"),
            body: json!({ "tokenId": (300 + token).to_string(), "toAddress": BUYER }),
        });
    }
    for token in 1..=RELEASES {
        ops.push(Keyed {
            path: "/v1/escrow/release",
            key: format!("release-{token}"),
            body: json!({ "collection": COLLECTION, "tokenId": (100 + token).to_string(), "buyer": BUYER }),
        });
    }
    for token in 1..=RECLAIMS {
        ops.push(Keyed {
            path: "/v1/escrow/reclaim",
            key: format!("reclaim-{token}"),
            body: json!({ "collection": COLLECTION, "tokenId": (200 + token).to_string() }),
        });
    }
    let users: Vec<PrivateKeySigner> = (0..RELAYS).map(|_| PrivateKeySigner::random()).collect();
    let find = |key: &str| ops.iter().find(|op| op.key == key).unwrap().clone();

    // Instance A stops in the middle of a send: the release is recorded, its
    // send never reaches the node, and the process is gone.
    polygon.stall_next_sends(1);
    let stopped = {
        let (op, on) = (find("release-1"), a.clone());
        tokio::spawn(async move { op.post(&on).await })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while polygon.stalled() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the send never stalled"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stopped.abort();
    let _ = stopped.await;
    // A broker buy and a NAME transfer are recorded, and their sends lost.
    polygon.drop_next_sends(1);
    find("buy-1").post(&a).await;
    ethereum.drop_next_sends(1);
    find("transfer-1").post(&a).await;
    assert!(
        polygon.mined().is_empty() && ethereum.mined().is_empty(),
        "nothing reached either node yet"
    );
    let unsent = [
        ("shop.escrow_actions", "release-1"),
        ("shop.broker_purchases", "buy-1"),
        ("shop.name_transfers", "transfer-1"),
    ];
    let mut recorded = Vec::new();
    for (table, key) in unsent {
        recorded.push((table, key, recorded_unsent(&db.pool, table, key).await));
    }

    // Both instances take every request at once, beside overlapping passes.
    // The first two NAME sends the node takes lose their answers (no relay
    // goes to Ethereum, whose client could not tell a lost answer from a
    // lost send).
    ethereum.lose_next_answers(2);
    let mut tasks = JoinSet::new();
    for op in &ops {
        for on in [&a, &b] {
            let (op, on) = (op.clone(), on.clone());
            tasks.spawn(async move { op.post(&on).await });
        }
    }
    for (n, user) in users.iter().enumerate() {
        let (user, on) = (user.clone(), if n % 2 == 0 { a.clone() } else { b.clone() });
        tasks.spawn(async move { relay(&on, &user).await });
    }
    passes(&mut tasks, &a, &b);
    passes(&mut tasks, &a, &b);
    join(tasks).await;

    // Retries and passes until every row is final; a dead send's second
    // look comes an hour later each round.
    let mut finality_checked = false;
    for round in 0..SETTLE_ROUNDS {
        if round == UNFINAL_ROUNDS {
            // Until now no nonce was final, so no recorded send may have been
            // released as dead, though two of them hold one nonce of one
            // wallet and cannot both have mined.
            let states = unsent_states(&db.pool, &recorded).await;
            assert!(
                states.iter().all(|(_, released)| !released),
                "a send was released before its nonce was final: {states:?}"
            );
            assert!(
                recorded
                    .iter()
                    .any(|(.., hash)| !mined_hashes(&polygon, &ethereum).contains(hash)),
                "no recorded send is left waiting for finality: {states:?}"
            );
            for chain in [&polygon, &ethereum] {
                chain.lag_finality(0);
            }
            finality_checked = true;
        }
        if ledgers(&db.pool, &users).await.unsettled.is_empty() {
            break;
        }
        age_dead_looks(&db.pool).await;
        let held = round == HELD_ROUND;
        for chain in [&polygon, &ethereum] {
            chain.hold_mining(held);
        }
        let on = if round % 2 == 0 { &a } else { &b };
        let mut tasks = JoinSet::new();
        for op in &ops {
            if !keyed_final(&db.pool, op).await {
                let (op, on) = (op.clone(), on.clone());
                tasks.spawn(async move { op.post(&on).await });
            }
        }
        for user in &users {
            if !relayed(&db.pool, user).await {
                let (user, on) = (user.clone(), on.clone());
                tasks.spawn(async move { relay(&on, &user).await });
            }
        }
        passes(&mut tasks, &a, &b);
        join(tasks).await;
        if held {
            // The passes now find transactions the node knows but has not mined.
            let mut tasks = JoinSet::new();
            passes(&mut tasks, &a, &b);
            join(tasks).await;
            for chain in [&polygon, &ethereum] {
                chain.hold_mining(false);
            }
        }
    }
    assert!(
        finality_checked,
        "the run settled before any block was final"
    );

    let mut violations = polygon.violations();
    violations.extend(ethereum.violations());
    assert!(
        violations.is_empty(),
        "two transactions sent for one nonce: {violations:#?}"
    );
    let ledgers = ledgers(&db.pool, &users).await;
    assert!(
        ledgers.unsettled.is_empty(),
        "rows left unsettled: {:#?}",
        ledgers.unsettled
    );
    for caller in ["a", "b"] {
        assert!(
            polygon.accepted_from(caller) + ethereum.accepted_from(caller) > 0,
            "instance {caller} sent nothing the chains took"
        );
    }
    assert_eq!(ethereum.lost(), 2, "two answers were lost");
    let held: Vec<String> = ledgers.hashes.iter().map(|h| h.to_lowercase()).collect();
    let held_set: BTreeSet<String> = held.iter().cloned().collect();
    assert_eq!(
        held.len(),
        held_set.len(),
        "a hash held by two rows: {held:#?}"
    );
    let mined = mined_hashes(&polygon, &ethereum);
    assert_eq!(
        mined, held_set,
        "the chains mined exactly the transactions the rows hold"
    );
    let operations = BROKER_BUYS * 2
        + NAME_BUYS
        + NAME_TRANSFERS
        + RELEASES
        + RECLAIMS
        + RELAYS as u64
        + REVOCATIONS;
    assert_eq!(
        mined.len() as u64,
        operations,
        "one mined effect per operation leg"
    );
    // Each transaction recorded but never sent either went out later from
    // its recorded bytes or was released as dead and replaced.
    let states = unsent_states(&db.pool, &recorded).await;
    assert!(
        states.iter().all(|(holds, released)| holds ^ released),
        "a recorded send is neither its key's final transaction nor released: {states:?}"
    );

    a.state.pool.close().await;
    b.state.pool.close().await;
    db.drop().await;
}
