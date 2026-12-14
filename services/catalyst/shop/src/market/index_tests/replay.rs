//! Run the same canonical history through a fresh and a recovering job.
//! The real job owns the cursor, transactions, rewinds and publication.
//! Each comparison uses a separate scratch database.

use super::*;
use crate::chain_index::{committee_index::members, rpc::RpcLog};
use crate::market::committee_index::{AMOY, CommitteeIndex, MEMBER_SET, POLYGON};

pub(super) struct Replay<'a> {
    index: &'a dyn ChainIndex,
    pool: &'a PgPool,
    pub(super) chain: Arc<FakeChain>,
    pub(super) url: String,
    http: crate::http::Outbound,
    pub(super) settings: IndexSettings,
    pub(super) holdings: chain_walk::Holdings,
}

impl<'a> Replay<'a> {
    pub(super) async fn new(
        pool: &'a PgPool,
        index: &'a dyn ChainIndex,
        through: u64,
        logs: Vec<RpcLog>,
        settings: IndexSettings,
    ) -> Self {
        let lag = index.net().confirmations();
        let chain = FakeChain::new(through + lag, logs, 10_000, 1000);
        chain
            .chain_id
            .store(index.chain_id() as u64, Ordering::SeqCst);
        chain.finalized_lag.store(lag, Ordering::SeqCst);
        let url = serve(chain.clone()).await;
        Self {
            index,
            pool,
            chain,
            url,
            http: crate::http::Outbound::for_tests(),
            settings,
            holdings: Default::default(),
        }
    }

    pub(super) async fn run(&self) -> anyhow::Result<PassOutcome> {
        let source = chain_walk::RpcSource::new(Rpc::at(&self.http, &self.url));
        chain_walk::job_pass(
            self.pool,
            &source,
            self.index,
            &self.settings,
            &self.holdings,
            None,
            None,
            &|_| {},
        )
        .await
    }

    pub(super) async fn cursor(&self) -> chain_walk::Cursor {
        chain_walk::cursor(self.pool, self.index.indexer(), self.index.net())
            .await
            .unwrap()
            .unwrap()
    }

    pub(super) async fn assert_published(&self, block: u64) {
        let c = self.cursor().await;
        assert_eq!(c.chain_id, Some(self.index.chain_id()));
        assert_eq!(c.last_block, block as i64);
        assert_eq!(c.last_block_hash, Some(self.chain.hash_of(block)));
        assert_eq!(c.fold_through, Some(c.last_block));
        assert_eq!(c.folded_block, Some(c.last_block));
        assert!(c.full_history && c.folded_at.is_some());
    }
}

fn member_set(address: &str, member: &str, set: bool, block: u64, index: u64) -> RpcLog {
    let mut data = vec![0; 32];
    data[31] = u8::from(set);
    log_at(
        address,
        vec![MEMBER_SET.into(), topic_addr(member)],
        data,
        block,
        index,
    )
}

type Event = (i64, i32, i64, String, String, bool);

async fn events(pool: &PgPool) -> Vec<Event> {
    sqlx::query_as(
        "SELECT block_number, log_index, block_time, contract_address, member, is_member
         FROM shop.committee_event ORDER BY block_number, log_index",
    )
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn committee_replay(ix: CommitteeIndex, other: i64) {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let id = ix.chain_id();
    let s = ix.start_block();
    let first = ix.contracts[0];
    let last = *ix.contracts.last().unwrap();
    let history = || {
        vec![
            member_set(first, ALICE, true, s + 2, 0),
            member_set(first, BOB, true, s + 4, 0),
            member_set(last, ALICE, false, s + 4, 1),
        ]
    };
    let settings = |budget, window| IndexSettings {
        chain_id_matic: id,
        chain_id_ethereum: if id == 137 { 1 } else { 11_155_111 },
        ..index_settings(budget, window)
    };
    let clean = Replay::new(&db.pool, &ix, s + 7, history(), settings(100, 8)).await;
    assert!(clean.run().await.unwrap().published);
    clean.assert_published(s + 7).await;
    let expected = events(&db.pool).await;
    let row = |block, index, contract: &str, member: &str, set| {
        (
            block as i64,
            index,
            time_of(block),
            contract.to_owned(),
            member.to_owned(),
            set,
        )
    };
    assert_eq!(
        expected,
        [
            row(s + 2, 0, first, ALICE, true),
            row(s + 4, 0, first, BOB, true),
            row(s + 4, 1, last, ALICE, false),
        ]
    );
    assert_eq!(members(&db.pool, id).await.unwrap(), Some(vec![BOB.into()]));
    assert_eq!(members(&db.pool, other).await.unwrap(), None);
    db.drop().await;

    let db = ScratchDb::create().await.unwrap();
    let mut replay = Replay::new(&db.pool, &ix, s + 1, history(), settings(1, 2)).await;
    assert_eq!(members(&db.pool, id).await.unwrap(), None);
    assert!(replay.run().await.unwrap().published);
    assert_eq!(members(&db.pool, id).await.unwrap(), Some(vec![]));

    // A committed grant ahead of the publication stays invisible during an interrupted catch-up.
    *replay.chain.head.lock() += 6;
    let partial = replay.run().await.unwrap();
    assert!(partial.paused && !partial.published);
    assert_eq!(events(&db.pool).await, expected[..1]);
    assert_eq!(members(&db.pool, id).await.unwrap(), Some(vec![]));
    replay.holdings = Default::default();
    replay.chain.chain_id.store(other as u64, Ordering::SeqCst);
    let error = replay.run().await.unwrap_err();
    let wrong = error.downcast_ref::<chain_walk::WrongChain>().unwrap();
    assert_eq!((wrong.served, wrong.expected), (other, id));
    replay.chain.chain_id.store(id as u64, Ordering::SeqCst);

    // A malformed second event cannot leave the first one committed.
    replay.chain.logs.lock()[2]["data"] = json!("0x01");
    assert!(replay.run().await.is_err());
    assert_eq!(replay.cursor().await.last_block, (s + 3) as i64);
    assert_eq!(events(&db.pool).await, expected[..1]);
    assert_eq!(members(&db.pool, id).await.unwrap(), Some(vec![]));

    *replay.chain.logs.lock() = history().iter().map(log_json).collect();
    replay.chain.strip_timestamps.store(true, Ordering::SeqCst);
    assert!(replay.run().await.unwrap().paused);
    assert!(replay.run().await.unwrap().published);
    replay.assert_published(s + 7).await;
    assert_eq!(events(&db.pool).await, expected);
    assert_eq!(members(&db.pool, id).await.unwrap(), Some(vec![BOB.into()]));

    // Replacing the suffix withdraws publication until the new fork is complete.
    let replacement = || vec![member_set(last, CARL, true, s + 4, 0)];
    replay.chain.fork(s + 4, 0xab, replacement());
    let rewind = replay.run().await.unwrap();
    assert_eq!(rewind.reorg_rewound_to, Some((s + 3) as i64));
    assert_eq!(events(&db.pool).await, expected[..1]);
    assert_eq!(members(&db.pool, id).await.unwrap(), None);
    assert!(replay.run().await.unwrap().paused);
    assert_eq!(members(&db.pool, id).await.unwrap(), None);
    assert!(replay.run().await.unwrap().published);
    replay.assert_published(s + 7).await;
    let recovered = events(&db.pool).await;
    let recovered_members = members(&db.pool, id).await.unwrap();
    assert_eq!(recovered_members, Some(vec![ALICE.into(), CARL.into()]));
    db.drop().await;

    // Start a fresh job on the replacement fork. Equal membership alone
    // would miss extra rows, incorrect times or a different log position.
    let db = ScratchDb::create().await.unwrap();
    let clean = Replay::new(&db.pool, &ix, s + 7, history(), settings(100, 8)).await;
    clean.chain.fork(s + 4, 0xab, replacement());
    assert!(clean.run().await.unwrap().published);
    clean.assert_published(s + 7).await;
    assert_eq!(members(&db.pool, id).await.unwrap(), recovered_members);
    let canonical = events(&db.pool).await;
    assert_eq!(
        canonical,
        [
            row(s + 2, 0, first, ALICE, true),
            row(s + 4, 0, last, CARL, true),
        ]
    );
    assert_eq!(recovered, canonical);
    db.drop().await;
}

#[tokio::test]
async fn checkpoint_retention_counts_only_proven_points_before_appending() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let start = POLYGON.start_block();
    let kept = chain_walk::CHECKPOINTS_KEPT as u64;
    let tip = start + kept + 5;
    let replay = Replay::new(&db.pool, &POLYGON, tip, vec![], index_settings(100, 100)).await;
    assert!(replay.run().await.unwrap().published);

    // Seed a long canonical prefix plus stale points both at and beyond
    // the incoming height. Leave the real checkpoint at tip in place.
    let point = |n| (n as i64, replay.chain.hash_of(n), time_of(n));
    let mut points: Vec<_> = (start..tip).map(point).collect();
    for n in [tip + 1, tip + 2] {
        points.push((n as i64, replay.chain.hash_of(n + 1), time_of(n + 1)));
    }
    sqlx::QueryBuilder::new(
        "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) ",
    )
    .push_values(&points, |mut row, (number, hash, time)| {
        row.push_bind("committee").push_bind("matic").push_bind(number).push_bind(hash).push_bind(time);
    })
    .push(" ON CONFLICT DO NOTHING")
    .build()
    .execute(&db.pool)
    .await
    .unwrap();
    *replay.chain.head.lock() += 1;
    assert!(replay.run().await.unwrap().published);
    let actual: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT block_number, block_hash, block_time FROM shop.chain_checkpoint
         WHERE indexer = 'committee' AND network = 'matic' ORDER BY block_number",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        actual,
        (tip + 2 - kept..=tip + 1).map(point).collect::<Vec<_>>()
    );
    db.drop().await;
}

/// A failed append must preserve the entire checkpoint set and cursor.
/// The next successful attempt replaces the stale suffix even when there
/// are too few earlier points for a retention cutoff.
#[tokio::test]
async fn checkpoint_append_failure_rolls_back_pruning_and_cursor_progress() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let tip = POLYGON.start_block() + 1;
    let replay = Replay::new(&db.pool, &POLYGON, tip, vec![], index_settings(100, 100)).await;
    assert!(replay.run().await.unwrap().published);
    sqlx::query(
        "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time)
         SELECT indexer, network, block_number + 2, block_hash, block_time
         FROM shop.chain_checkpoint WHERE indexer = 'committee' AND network = 'matic'",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let heights = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT block_number FROM shop.chain_checkpoint
             WHERE indexer = 'committee' AND network = 'matic' ORDER BY block_number",
        )
        .fetch_all(&db.pool)
    };
    sqlx::query(
        "ALTER TABLE shop.chain_checkpoint ADD CONSTRAINT reject_append CHECK (false) NOT VALID",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    *replay.chain.head.lock() += 1;
    let error = replay.run().await.unwrap_err();
    assert!(format!("{error:#}").contains("reject_append"));
    replay.assert_published(tip).await;
    assert_eq!(heights().await.unwrap(), [tip as i64, tip as i64 + 2]);

    sqlx::query("ALTER TABLE shop.chain_checkpoint DROP CONSTRAINT reject_append")
        .execute(&db.pool)
        .await
        .unwrap();
    assert!(replay.run().await.unwrap().published);
    replay.assert_published(tip + 1).await;
    assert_eq!(heights().await.unwrap(), [tip as i64, tip as i64 + 1]);
    db.drop().await;
}

/// An idle pass renews the publication under the same owner without even
/// issuing a fold marker update. A successor must still fence that idle pass.
#[tokio::test]
async fn idle_committee_renews_publication_without_rewriting_fold_progress() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let block = POLYGON.start_block();
    let replay = Replay::new(&db.pool, &POLYGON, block, vec![], index_settings(100, 100)).await;
    assert!(replay.run().await.unwrap().published);
    replay.assert_published(block).await;
    sqlx::raw_sql(
        "UPDATE shop.chain_cursor SET folded_at = timezone('UTC', now()) - interval '1 day'
         WHERE indexer = 'committee' AND network = 'matic';
         CREATE FUNCTION public.reject_fold_update() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'unexpected fold marker update'; END $$;
         CREATE TRIGGER reject_fold_update BEFORE UPDATE OF fold_through ON shop.chain_cursor
         FOR EACH STATEMENT EXECUTE FUNCTION public.reject_fold_update()",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let stale = replay.cursor().await;
    assert_eq!(members(&db.pool, POLYGON.chain_id()).await.unwrap(), None);
    let idle = replay.run().await.unwrap();
    assert!(idle.folded && idle.published && idle.blocks() == 0);
    let fresh = replay.cursor().await;
    assert_eq!(fresh.owner_generation, stale.owner_generation);
    assert_eq!(fresh.fold_through, stale.fold_through);
    assert!(fresh.folded_at > stale.folded_at);
    assert_eq!(
        members(&db.pool, POLYGON.chain_id()).await.unwrap(),
        Some(vec![])
    );

    let successor = chain_walk::test_owner(&db.pool, &POLYGON, &replay.settings).await;
    assert_ne!(successor.generation, fresh.owner_generation);
    let before = replay.cursor().await;
    assert!(fenced(&replay.run().await.unwrap_err()));
    assert_eq!(replay.cursor().await, before);
    db.drop().await;
}

#[tokio::test]
async fn cursor_only_publication_fences_stale_owners_and_rejects_ineligible_rows() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    assert!(POLYGON.cursor_only_publication());
    let block = POLYGON.start_block();
    let replay = Replay::new(&db.pool, &POLYGON, block, vec![], index_settings(100, 100)).await;
    assert!(replay.run().await.unwrap().published);
    let block = block as i64;
    let old = chain_walk::test_owner(&db.pool, &POLYGON, &replay.settings).await;
    chain_walk::unpublish(&db.pool, &old, block).await.unwrap();
    let current = chain_walk::test_owner(&db.pool, &POLYGON, &replay.settings).await;
    let before = replay.cursor().await;
    assert_eq!(before.folded_block, None);
    let mut wrong = current.clone();
    wrong.chain_id = AMOY.chain_id();
    for owner in [&old, &wrong] {
        let err = chain_walk::mark_folded(&db.pool, &POLYGON, owner, block)
            .await
            .unwrap_err();
        assert!(fenced(&err), "{err:#}");
    }
    assert!(
        !chain_walk::mark_folded(&db.pool, &POLYGON, &current, block - 1)
            .await
            .unwrap()
    );
    assert_eq!(replay.cursor().await, before);
    let set_evidence = async |whole: bool, hashed: bool, folded: i64| {
        sqlx::query("UPDATE shop.chain_cursor SET full_history = $1, last_block_hash = $2, fold_through = $3 WHERE indexer = 'committee'")
            .bind(whole)
            .bind(before.last_block_hash.as_deref().filter(|_| hashed))
            .bind(folded)
            .execute(&db.pool)
            .await
            .unwrap();
    };
    for (whole, hashed, folded) in [
        (false, true, block),
        (true, false, block),
        (true, true, block - 1),
    ] {
        set_evidence(whole, hashed, folded).await;
        let ineligible = replay.cursor().await;
        assert!(
            !chain_walk::mark_folded(&db.pool, &POLYGON, &current, block)
                .await
                .unwrap()
        );
        assert_eq!(replay.cursor().await, ineligible);
    }
    set_evidence(true, true, block).await;
    assert!(
        chain_walk::mark_folded(&db.pool, &POLYGON, &current, block)
            .await
            .unwrap()
    );
    replay.assert_published(POLYGON.start_block()).await;

    chain_walk::unpublish(&db.pool, &current, block)
        .await
        .unwrap();
    sqlx::query("UPDATE shop.chain_cursor SET quarantine_reason = 'test', quarantined_at = now() WHERE indexer = 'committee'")
        .execute(&db.pool).await.unwrap();
    let quarantined = replay.cursor().await;
    let err = chain_walk::mark_folded(&db.pool, &POLYGON, &current, block)
        .await
        .unwrap_err();
    assert!(fenced(&err), "{err:#}");
    assert_eq!(replay.cursor().await, quarantined);
    db.drop().await;
}

/// The fold marker write must never become visible under a stale owner,
/// a different chain binding or a quarantine.
#[tokio::test]
async fn recording_new_fold_progress_requires_the_current_owner_and_chain() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let settings = index_settings(100, 100);
    let old = chain_walk::test_owner(&db.pool, &POLYGON, &settings).await;
    let current = chain_walk::test_owner(&db.pool, &POLYGON, &settings).await;
    let block = POLYGON.start_block() as i64;
    sqlx::query("UPDATE shop.chain_cursor SET last_block = $1 WHERE indexer = 'committee'")
        .bind(block)
        .execute(&db.pool)
        .await
        .unwrap();
    let cursor = || chain_walk::cursor(&db.pool, POLYGON.indexer(), POLYGON.net());
    let mut wrong = current.clone();
    wrong.chain_id = AMOY.chain_id();
    for owner in [&old, &wrong] {
        assert!(fenced(
            &chain_walk::record_fold(&db.pool, owner, block)
                .await
                .unwrap_err()
        ));
        assert_eq!(cursor().await.unwrap().unwrap().fold_through, None);
    }
    chain_walk::record_fold(&db.pool, &current, block - 1)
        .await
        .unwrap();
    assert_eq!(cursor().await.unwrap().unwrap().fold_through, None);
    sqlx::query("UPDATE shop.chain_cursor SET quarantine_reason = 'test', quarantined_at = now() WHERE indexer = 'committee'")
        .execute(&db.pool).await.unwrap();
    assert!(fenced(
        &chain_walk::record_fold(&db.pool, &current, block)
            .await
            .unwrap_err()
    ));
    assert_eq!(cursor().await.unwrap().unwrap().fold_through, None);
    db.drop().await;
}

#[tokio::test]
async fn polygon_committee_replay_matches_a_single_window() {
    committee_replay(POLYGON, AMOY.chain_id()).await;
}

#[tokio::test]
async fn amoy_committee_replay_matches_a_single_window() {
    committee_replay(AMOY, POLYGON.chain_id()).await;
}

/// The counters are scoped to this scratch database. Both samples omit the
/// counters query itself. Use a quiet cluster. Other databases share
/// the pg_stat_statements entry limit and eviction can lower either sum.
pub(super) async fn sql_cost(pool: &PgPool) -> (i64, i64) {
    sqlx::query_as(
        "SELECT coalesce(sum(calls), 0)::bigint, coalesce(sum(wal_bytes), 0)::bigint
         FROM public.pg_stat_statements
         WHERE dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
         AND toplevel AND query NOT LIKE '%pg_stat_statements%'",
    )
    .fetch_one(pool)
    .await
    .expect("preload pg_stat_statements on the benchmark cluster")
}

impl Replay<'_> {
    /// Time only the job pass, from chain verification to publication.
    /// Include the loopback server in elapsed time and count its HTTP sends.
    async fn measure(&self, sample: usize, workload: &str) -> PassOutcome {
        let (calls, wal) = sql_cost(self.pool).await;
        let requests = self.chain.requests.load(Ordering::SeqCst);
        let start = std::time::Instant::now();
        let out = self.run().await.unwrap();
        let elapsed = start.elapsed();
        let requests = self.chain.requests.load(Ordering::SeqCst) - requests;
        let (after_calls, after_wal) = sql_cost(self.pool).await;
        assert!(out.published, "{out:?}");
        assert_eq!(out.requests, requests);
        assert!(after_calls > calls && after_wal >= wal);
        println!(
            "{}",
            json!({
                "indexer": self.index.indexer(),
                "chain": self.index.chain_id(),
                "sample": sample,
                "workload": workload,
                "elapsed_us": elapsed.as_micros(),
                "blocks": out.blocks(),
                "blocks_per_s": out.blocks() as f64 / elapsed.as_secs_f64(),
                "logs": out.logs,
                "logs_per_s": out.logs as f64 / elapsed.as_secs_f64(),
                "events_written": out.rows_written,
                "http_requests": requests,
                "sql_calls": after_calls - calls,
                "sql_wal_bytes": after_wal - wal,
            })
        );
        out
    }
}

/// Each workload covers successive ranges of the same shape on a fresh database.
/// The first sample includes first acquisition and binding. Later samples
/// reuse the owner, connection pool and HTTP client. Every pass runs against
/// a loopback server holding only the current range.
#[tokio::test]
#[ignore = "requires a quiet PostgreSQL scratch cluster with pg_stat_statements preloaded and a superuser to install it"]
async fn benchmark_committee_replay() {
    for workload in [History::Dense, History::Empty] {
        measure_committee(workload).await;
    }
}

enum History {
    Dense,
    Empty,
}

pub(super) const WIDTH: u64 = 4096;
pub(super) const STRIDE: usize = 4;

/// Both the direct pass and leased supervisor exercise the same two emitters.
pub(super) fn dense_logs(from: u64, through: u64) -> Vec<Value> {
    (from..=through)
        .step_by(STRIDE)
        .map(|height| {
            let set = !(height - from).is_multiple_of(2 * STRIDE as u64);
            log_json(&member_set(
                POLYGON.contracts[usize::from(set)],
                ALICE,
                set,
                height,
                0,
            ))
        })
        .collect()
}

async fn measure_committee(history: History) {
    let db = ScratchDb::create()
        .await
        .expect("set CATALYST_TEST_DATABASE_URL");
    sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA public")
        .execute(&db.pool)
        .await
        .unwrap();
    let (advance_label, idle_label, per_pass, expected_members) = match history {
        History::Dense => (
            "advance",
            "idle",
            WIDTH as usize / STRIDE,
            vec![ALICE.to_owned()],
        ),
        History::Empty => ("empty_advance", "empty_idle", 0, vec![]),
    };
    let ix = POLYGON;
    let mut from = ix.start_block();
    let replay = Replay::new(&db.pool, &ix, from, vec![], index_settings(100, 1024)).await;
    for sample in 0..11 {
        let through = from + WIDTH - 1;
        *replay.chain.head.lock() = through + ix.net().confirmations();
        if matches!(history, History::Dense) {
            *replay.chain.logs.lock() = dense_logs(from, through);
        }
        let out = replay.measure(sample, advance_label).await;
        assert_eq!(out.blocks(), WIDTH as i64);
        assert_eq!((out.logs, out.rows_written), (per_pass, per_pass));
        replay.assert_published(through).await;
        assert_eq!(
            members(&db.pool, ix.chain_id()).await.unwrap().unwrap(),
            expected_members
        );
        let idle = replay.measure(sample, idle_label).await;
        assert_eq!((idle.blocks(), idle.logs, idle.rows_written), (0, 0, 0));
        replay.assert_published(through).await;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.committee_event")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(count, ((sample + 1) * per_pass) as i64);
        from = through + 1;
    }
    db.drop().await;
}

#[path = "version_checks.rs"]
mod versions;
