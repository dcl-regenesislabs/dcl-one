//! Two Shop instances on one database and one chain per network, sharing the
//! relayer key and the credits revoker key, run the relayer's money paths at
//! the same time: NAME buys and transfers, relayed meta-transactions and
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
use crate::evm::fake_chain::{CallAnswer, FakeChain, signed};
use crate::test_db::OwnDatabase;

const POLYGON: u64 = 137;
const ETHEREUM: u64 = 1;
const REVOKED_MANAGER: &str = "0x00000000000000000000000000000000000000c1";

const NAME_BUYS: u64 = 2;
const NAME_TRANSFERS: u64 = 3;
const RELAYS: usize = 4;
const REVOCATIONS: u64 = 4;

/// The settle rounds after the concurrent run; each ages dead looks past the
/// ten minutes a release waits for, so a few rounds settle any dead send.
const SETTLE_ROUNDS: usize = 12;

/// The first settle rounds run while no block is final, so nothing that
/// waits for finality may be released.
const UNFINAL_ROUNDS: usize = 3;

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

/// A broker reconcile pass of the NAMEs chain signer, with the pass clock
/// past the settle grace so every row is due.
async fn reconcile(state: &SharedState) {
    use crate::checkout::reconcile::{reconcile_name_transfers_once, reconcile_once};
    let clock = now() + chrono::Duration::minutes(3);
    let ethereum = state.eth_signer.as_ref().unwrap();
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

async fn ledgers(pool: &PgPool, users: &[PrivateKeySigner]) -> Ledgers {
    let mut out = Ledgers::default();
    for table in ["shop.broker_purchases", "shop.name_transfers"] {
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

/// A transaction recorded and never sent, as its row stores it.
struct Recorded {
    table: &'static str,
    key: &'static str,
    chain: Arc<FakeChain>,
    hash: String,
    from: Address,
    nonce: u64,
}

impl Recorded {
    async fn read(
        pool: &PgPool,
        table: &'static str,
        key: &'static str,
        chain: &Arc<FakeChain>,
    ) -> Self {
        let (status, hash, raw): (String, Option<String>, Option<String>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT status, tx_hash, signed_tx FROM {table} WHERE idempotency_key = $1"
            )))
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(status, "sent", "{key} is recorded before its send");
        let hash = hash.unwrap_or_else(|| panic!("{key} recorded no hash"));
        let raw = raw.unwrap_or_else(|| panic!("{key} recorded no bytes"));
        let (own, from, nonce) = signed(&raw).unwrap_or_else(|| panic!("{key}'s bytes decode"));
        assert_eq!(
            format!("{own:#x}"),
            hash.to_lowercase(),
            "{key}'s bytes hash to its hash"
        );
        Self {
            table,
            key,
            chain: chain.clone(),
            hash,
            from,
            nonce,
        }
    }

    /// Another transaction holds this one's nonce on its chain.
    fn displaced(&self) -> bool {
        self.chain
            .holder(self.from, self.nonce)
            .is_some_and(|holder| format!("{holder:#x}") != self.hash.to_lowercase())
    }

    fn mined(&self) -> bool {
        self.chain
            .mined()
            .iter()
            .any(|tx| format!("{:#x}", tx.hash) == self.hash.to_lowercase())
    }

    /// Whether its key's row still holds it, and whether the row released it
    /// as dead.
    async fn state(&self, pool: &PgPool) -> (bool, bool) {
        let (final_hash, released): (Option<String>, Option<Vec<String>>) =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT tx_hash, released_tx_hashes FROM {} WHERE idempotency_key = $1",
                self.table
            )))
            .bind(self.key)
            .fetch_one(pool)
            .await
            .unwrap();
        (
            final_hash.as_deref() == Some(self.hash.as_str()),
            released.unwrap_or_default().contains(&self.hash),
        )
    }
}

/// The recorded transactions signed at one nonce of one wallet on one
/// chain, by the nonces their rows actually store: at most one of each
/// group can ever mine.
fn shared_nonces(recorded: &[Recorded]) -> Vec<Vec<&Recorded>> {
    let mut groups: Vec<Vec<&Recorded>> = Vec::new();
    for one in recorded {
        match groups.iter_mut().find(|group| {
            let first = group[0];
            Arc::ptr_eq(&first.chain, &one.chain)
                && first.from == one.from
                && first.nonce == one.nonce
        }) {
            Some(group) => group.push(one),
            None => groups.push(vec![one]),
        }
    }
    groups.retain(|group| group.len() > 1);
    groups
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
        "/v1/broker/names/buy" => "shop.broker_purchases",
        _ => "shop.name_transfers",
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
    let users: Vec<PrivateKeySigner> = (0..RELAYS).map(|_| PrivateKeySigner::random()).collect();
    let find = |key: &str| ops.iter().find(|op| op.key == key).unwrap().clone();

    // Instance A stops in the middle of a send: the NAME transfer is
    // recorded, its send never reaches the node, and the process is gone.
    ethereum.stall_next_sends(1);
    let stopped = {
        let (op, on) = (find("transfer-2"), a.clone());
        tokio::spawn(async move { op.post(&on).await })
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while ethereum.stalled() == 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "the send never stalled"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stopped.abort();
    let _ = stopped.await;
    // A send that finishes on its own after its caller stops learns here
    // that the node never took it.
    ethereum.lose_stalled();
    // A NAME buy and a NAME transfer are recorded, and their sends lost.
    ethereum.drop_next_sends(1);
    find("name-twina").post(&a).await;
    ethereum.drop_next_sends(1);
    find("transfer-1").post(&a).await;
    assert!(
        polygon.mined().is_empty() && ethereum.mined().is_empty(),
        "nothing reached either node yet"
    );
    let recorded = [
        Recorded::read(&db.pool, "shop.name_transfers", "transfer-2", &ethereum).await,
        Recorded::read(&db.pool, "shop.broker_purchases", "name-twina", &ethereum).await,
        Recorded::read(&db.pool, "shop.name_transfers", "transfer-1", &ethereum).await,
    ];
    // Whether two of them share a nonce depends on how the signer picks
    // one for a send after a lost one; the checks below follow the nonces
    // the rows store.
    let shared = shared_nonces(&recorded);
    // Another holder of the relayer key (a stray signer, an instance on an
    // older build) takes the NAME transfer's nonce, so at least one recorded
    // send loses its nonce whatever the signer's nonce choice: it must wait
    // for finality and then be released, never sent beside the outside one.
    let forced = recorded
        .iter()
        .find(|one| one.key == "transfer-1")
        .expect("the NAME transfer is recorded");

    // Both instances take every request at once, beside overlapping passes.
    // The first two NAME sends the node takes lose their answers (no relay
    // goes to Ethereum, whose client could not tell a lost answer from a
    // lost send).
    ethereum.lose_next_answers(2);
    for chain in [&polygon, &ethereum] {
        chain.hold_mining(true);
    }
    let outside = ethereum.take_outside(forced.from, forced.nonce);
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

    // Mining has been held since the storm began, so the transactions that
    // took recorded sends' nonces (the outside one, and on a signer that
    // reuses a lost send's nonce, the storm's) are pending, and the node does
    // not know the recorded ones. Re-sending those beside them would reuse
    // the nonces, so the retries and passes look them up and leave them
    // alone. A recorded send above a free nonce is not even looked up: the
    // node counts nothing past a free nonce, so it cannot show who holds
    // the recorded one. The clients retry their recorded sends oldest nonce
    // first (only a retry re-sends a NAME buy), so every nonce below a
    // recorded send is held when its turn comes.
    let mut oldest_first: Vec<&Recorded> = recorded.iter().collect();
    oldest_first.sort_by_key(|one| one.nonce);
    for one in oldest_first {
        find(one.key).post(&b).await;
    }
    let mut tasks = JoinSet::new();
    passes(&mut tasks, &a, &b);
    join(tasks).await;
    assert!(
        polygon.unmined() + ethereum.unmined() > 0,
        "mining was held but nothing waited for it"
    );
    assert!(
        forced.displaced(),
        "the outside transaction holds the nonce"
    );
    for one in recorded.iter().filter(|one| one.displaced()) {
        assert!(
            one.chain.unknown_while_held(&one.hash),
            "no pass looked up {} while another transaction held its nonce",
            one.key
        );
    }
    for chain in [&polygon, &ethereum] {
        chain.hold_mining(false);
    }

    // Retries and passes until every row is final; a dead send's second
    // look comes an hour later each round.
    let mut finality_checked = false;
    for round in 0..SETTLE_ROUNDS {
        if round == UNFINAL_ROUNDS {
            // Until now no nonce was final, so no recorded send may have been
            // released as dead, though two of them hold one nonce of one
            // wallet and cannot both have mined.
            for one in &recorded {
                let (_, released) = one.state(&db.pool).await;
                assert!(
                    !released,
                    "{} was released before its nonce was final",
                    one.key
                );
            }
            assert!(
                forced.displaced() && !forced.mined(),
                "{} waits for finality behind the outside transaction",
                forced.key
            );
            for group in &shared {
                let keys: Vec<_> = group.iter().map(|one| one.key).collect();
                assert!(
                    group.iter().filter(|one| one.mined()).count() <= 1,
                    "{keys:?} share a nonce and more than one mined"
                );
                assert!(
                    group.iter().any(|one| !one.mined() && one.displaced()),
                    "{keys:?} share a nonce, yet none waits for finality"
                );
            }
            for chain in [&polygon, &ethereum] {
                chain.lag_finality(0);
            }
            finality_checked = true;
        }
        // The finality check runs even when every row settled before it,
        // as when no recorded send lost its nonce.
        if finality_checked && ledgers(&db.pool, &users).await.unsettled.is_empty() {
            break;
        }
        age_dead_looks(&db.pool).await;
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
    let mut mined = mined_hashes(&polygon, &ethereum);
    assert!(
        mined.remove(&format!("{outside:#x}")),
        "the outside transaction mined"
    );
    assert_eq!(
        mined, held_set,
        "besides the outside transaction, the chains mined exactly the transactions the rows hold"
    );
    let operations = NAME_BUYS + NAME_TRANSFERS + RELAYS as u64 + REVOCATIONS;
    assert_eq!(
        mined.len() as u64,
        operations,
        "one mined effect per operation leg"
    );
    // Each transaction recorded but never sent went out later from its
    // recorded bytes if its nonce was still free, and was released as dead
    // and replaced if another transaction took it, as the outside one did.
    assert!(
        forced.displaced(),
        "the outside transaction keeps the nonce"
    );
    for one in &recorded {
        let state = one.state(&db.pool).await;
        let expected = if one.displaced() {
            (false, true)
        } else {
            assert!(one.mined(), "{} holds its nonce but never mined", one.key);
            (true, false)
        };
        assert_eq!(
            state, expected,
            "{} (nonce {}): (row holds it, released)",
            one.key, one.nonce
        );
    }
    // Recorded sends that share a nonce: at most one mined (none, when a
    // later send took the nonce first), and the others were released.
    for group in &shared {
        let keys: Vec<_> = group.iter().map(|one| one.key).collect();
        assert!(
            group.iter().filter(|one| one.mined()).count() <= 1,
            "{keys:?} share a nonce and more than one mined"
        );
    }

    a.state.pool.close().await;
    b.state.pool.close().await;
    db.drop().await;
}
