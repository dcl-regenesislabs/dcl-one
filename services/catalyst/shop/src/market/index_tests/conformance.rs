//! Conformance for event projections. Each seed drives the real job to the
//! same canonical tip by two routes. Compare durable rows as well as the
//! public answer so a hidden orphan cannot pass just by folding away.

use super::replay::{Replay, versions::fixture_settings};
use super::*;
use crate::chain_index::{committee_index::members, rpc::RpcLog};
use crate::market::{
    committee_index::{AMOY, CommitteeIndex, MEMBER_SET, POLYGON},
    mana_transfers::{self, ManaTransfersIndex},
};
use rand::{RngExt, SeedableRng, rngs::StdRng};

/// Implement one adapter per event family. Each generated log must produce
/// one row, use a single ABI data word and support same-block writes. Read
/// from the published consumer, returning None while coverage is unavailable.
trait Fixture: ChainIndex {
    fn malformed_data_error(&self) -> &'static str;
    fn event(&self, block: u64, index: u64, value: u8) -> RpcLog;
    async fn rows(&self, db: &PgPool) -> Vec<Value>;
    async fn answer(&self, db: &PgPool, job: &Replay<'_>) -> Option<Value>;
}

impl Fixture for CommitteeIndex {
    fn malformed_data_error(&self) -> &'static str {
        "invalid MemberSet value"
    }
    fn event(&self, block: u64, index: u64, value: u8) -> RpcLog {
        let mut word = vec![0; 32];
        word[31] = value & 1;
        let member = [ALICE, BOB, CARL][usize::from(value / 2) % 3];
        log_at(
            self.contracts[usize::from(value) % self.contracts.len()],
            vec![MEMBER_SET.into(), topic_addr(member)],
            word,
            block,
            index,
        )
    }

    async fn rows(&self, db: &PgPool) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT to_jsonb(e) FROM shop.committee_event e ORDER BY block_number, log_index",
        )
        .fetch_all(db)
        .await
        .unwrap()
    }

    async fn answer(&self, db: &PgPool, _: &Replay<'_>) -> Option<Value> {
        members(db, self.chain_id())
            .await
            .unwrap()
            .map(|v| json!(v))
    }
}

impl Fixture for ManaTransfersIndex {
    fn malformed_data_error(&self) -> &'static str {
        "invalid MANA amount width"
    }
    fn event(&self, block: u64, index: u64, value: u8) -> RpcLog {
        let mut word = vec![0; 32];
        word[31] = value;
        log_at(
            &mana_transfers::contract(self.net),
            vec![
                mana_transfers::TRANSFER.into(),
                topic_addr(ALICE),
                topic_addr(BOB),
            ],
            word,
            block,
            index,
        )
    }

    async fn rows(&self, db: &PgPool) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT to_jsonb(e) FROM shop.mana_transfer e ORDER BY block_number, log_index",
        )
        .fetch_all(db)
        .await
        .unwrap()
    }

    async fn answer(&self, db: &PgPool, job: &Replay<'_>) -> Option<Value> {
        let state = state_over(db.clone(), &job.url, job.settings.clone(), false);
        let app = crate::market::market_router(state);
        let path = format!(
            "/v1/mana/transfers?network={}&address={ALICE}&limit=200",
            self.net.db_name()
        );
        let (status, body) = get_json(&app, &path).await;
        match status {
            StatusCode::OK => Some(body),
            StatusCode::SERVICE_UNAVAILABLE => None,
            other => panic!("unexpected history response {other}: {body}"),
        }
    }
}

fn suffix(ix: &impl Fixture, rng: &mut StdRng, from: u64, tip: u64) -> Vec<RpcLog> {
    let mut logs = Vec::new();
    for block in from..=tip {
        for index in 0..rng.random_range(0..=3_u64) {
            logs.push(ix.event(block, index, rng.random()));
        }
    }
    logs
}

/// A missing publication cannot spin this test indefinitely. One paid
/// window per pass must advance at least one block on the healthy fixture.
async fn catch_up(job: &Replay<'_>, tip: u64) {
    let mut previous = job.cursor().await.last_block;
    while previous < tip as i64 {
        let pass = job.run().await.unwrap();
        assert!(pass.indexed_to > previous && pass.indexed_to <= tip as i64);
        previous = pass.indexed_to;
    }
    job.assert_published(tip).await;
}

#[allow(
    clippy::print_stderr,
    reason = "report the seed for release verification"
)]
async fn exercise(ix: &impl Fixture, seed: u64) {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    eprintln!("{} chain {} seed {seed}", ix.indexer(), ix.chain_id());
    let mut rng = StdRng::seed_from_u64(seed);
    let start = ix.start_block();
    let width = rng.random_range(2..=5_u64);
    let second = start + width;
    let fork = second + rng.random_range(width..=2 * width);
    let tip = fork + rng.random_range(2..=8_u64);
    let mut logs = vec![
        ix.event(start, 0, 1),
        ix.event(second, 0, 0),
        ix.event(second, 1, 1),
    ];
    logs.extend(suffix(ix, &mut rng, second + 1, tip - 1));
    logs.push(ix.event(tip, 0, 0));
    let mut replacement = suffix(ix, &mut rng, fork, tip - 1);
    replacement.push(ix.event(tip, 0, 1));
    let settings = |budget, window| fixture_settings(ix.chain_id(), budget, window);
    let mut job = Replay::new(&db.pool, ix, tip, logs.clone(), settings(1, width)).await;
    assert!(job.run().await.unwrap().paused);
    let prefix = job.cursor().await;
    assert_eq!(prefix.last_block, second as i64 - 1);
    let rows = ix.rows(&db.pool).await;
    assert_eq!(rows.len(), 1);

    // A restarted owner sees a different chain, then a malformed second
    // event. Neither can advance the prefix or expose half a batch.
    job.holdings = Default::default();
    job.chain.chain_id.store(42, Ordering::SeqCst);
    assert!(job.run().await.unwrap_err().is::<chain_walk::WrongChain>());
    assert_eq!(job.cursor().await, prefix);
    job.chain
        .chain_id
        .store(ix.chain_id() as u64, Ordering::SeqCst);
    job.chain.logs.lock()[2]["data"] = json!("0x01");
    let error = job.run().await.unwrap_err();
    assert!(
        error
            .chain()
            .any(|cause| cause.to_string() == ix.malformed_data_error()),
        "unexpected failure: {error:#}"
    );
    let failed = job.cursor().await;
    assert_eq!(failed.last_block, prefix.last_block);
    assert_eq!(failed.last_block_hash, prefix.last_block_hash);
    assert_eq!(ix.rows(&db.pool).await, rows);
    assert_eq!(ix.answer(&db.pool, &job).await, None);

    // Endpoint delivers an overlapping duplicate and reversed log order.
    let mut noisy: Vec<_> = logs.iter().rev().map(log_json).collect();
    noisy.push(log_json(&logs[1]));
    *job.chain.logs.lock() = noisy;
    job.chain.strip_timestamps.store(true, Ordering::SeqCst);
    catch_up(&job, tip).await;
    let original = ix.rows(&db.pool).await;
    assert_eq!(original.len(), logs.len());
    let before = ix.answer(&db.pool, &job).await.unwrap();
    let idle = job.run().await.unwrap();
    assert!(idle.published && idle.blocks() == 0 && idle.rows_written == 0);
    assert_eq!(ix.rows(&db.pool).await, original);
    assert_eq!(ix.answer(&db.pool, &job).await.unwrap(), before);

    chain_walk::test_owner(&db.pool, ix, &job.settings).await;
    let fenced_at = job.cursor().await;
    assert!(fenced(&job.run().await.unwrap_err()));
    assert_eq!(job.cursor().await, fenced_at);
    job.holdings = Default::default();
    job.chain.fork(fork, 0xab, replacement.clone());
    let rewind = job.run().await.unwrap();
    assert!(rewind.reorg_rewound_to.unwrap() < fork as i64);
    assert_eq!(ix.answer(&db.pool, &job).await, None);
    catch_up(&job, tip).await;
    let recovered = ix.rows(&db.pool).await;
    let answer = ix.answer(&db.pool, &job).await.unwrap();
    assert_ne!(recovered, original);
    assert_ne!(answer, before);
    db.drop().await;

    // A single unperturbed window on the replacement branch is the oracle.
    let db = ScratchDb::create().await.unwrap();
    let clean = Replay::new(&db.pool, ix, tip, logs, settings(100, tip - start + 1)).await;
    clean.chain.fork(fork, 0xab, replacement);
    assert!(clean.run().await.unwrap().published);
    clean.assert_published(tip).await;
    assert_eq!(ix.rows(&db.pool).await, recovered, "seed {seed}");
    assert_eq!(
        ix.answer(&db.pool, &clean).await.unwrap(),
        answer,
        "seed {seed}"
    );
    db.drop().await;
}

async fn conformance(ix: impl Fixture) {
    for seed in [7, 137, 80_002] {
        exercise(&ix, seed).await;
    }
}

#[tokio::test]
async fn committee_polygon() {
    conformance(POLYGON).await;
}

#[tokio::test]
async fn committee_amoy() {
    conformance(AMOY).await;
}

#[tokio::test]
async fn mana_ethereum() {
    conformance(ManaTransfersIndex {
        net: ChainNet::Ethereum,
    })
    .await;
}

#[tokio::test]
async fn mana_polygon() {
    conformance(ManaTransfersIndex {
        net: ChainNet::Matic,
    })
    .await;
}
