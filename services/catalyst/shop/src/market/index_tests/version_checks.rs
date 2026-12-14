//! The same fixture runs inside each revision's Shop test binary. Every
//! phase starts a new process, so only PostgreSQL carries state across it.
use super::*;
use std::path::Path;

const WORKER: &str = "market::index_tests::replay::versions::run_version_phase";

async fn snapshot(replay: &Replay<'_>) -> Value {
    let cursor = replay.cursor().await;
    let id = replay.index.chain_id();
    let published = members(replay.pool, id).await.unwrap();
    let checkpoints: Vec<(i64, String)> = sqlx::query_as(
        "SELECT block_number, block_hash FROM shop.chain_checkpoint WHERE indexer = 'committee' AND network = 'matic' ORDER BY block_number",
    ).fetch_all(replay.pool).await.unwrap();
    json!({
        "chain": cursor.chain_id, "block": cursor.last_block,
        "hash": cursor.last_block_hash, "full": cursor.full_history,
        "fold": cursor.fold_through, "published": cursor.folded_block,
        "available": cursor.folded_at.is_some(), "members": published,
        "events": events(replay.pool).await, "checkpoints": checkpoints,
        "rewinds": cursor.reorg_rewinds, "quarantined": cursor.quarantine_reason,
    })
}

#[tokio::test]
#[ignore = "child of compare_index_versions on a private scratch database"]
#[allow(
    clippy::print_stdout,
    reason = "versioned result for the parent test process"
)]
async fn run_version_phase() {
    let phase = std::env::var("INDEX_TEST_PHASE").unwrap();
    let name = std::env::var("INDEX_TEST_SCRATCH").unwrap();
    assert!(
        name.starts_with("catalyst_test_lib_")
            && name.contains("_mkt_")
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    );
    let mut url = url::Url::parse(&std::env::var("CATALYST_TEST_DATABASE_URL").unwrap()).unwrap();
    url.set_path(&name);
    let pool = crate::db::connect_pool(
        url.as_str(),
        &crate::db::PoolSettings {
            max_connections: 4,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT current_database()")
            .fetch_one(&pool)
            .await
            .unwrap(),
        name
    );
    let ix = match std::env::var("INDEX_TEST_CHAIN").unwrap().as_str() {
        "137" => POLYGON,
        "80002" => AMOY,
        _ => panic!("unknown fixture chain"),
    };
    let id = ix.chain_id();
    let s = ix.start_block();
    let first = ix.contracts[0];
    let last = *ix.contracts.last().unwrap();
    let logs = vec![
        member_set(first, ALICE, true, s + 2, 0),
        member_set(first, BOB, true, s + 4, 0),
        member_set(last, ALICE, false, s + 4, 1),
    ];
    let tip = match phase.as_str() {
        "prefix" => s + 1,
        "replace" => s + 7,
        "resume" => s + 9,
        _ => panic!("invalid phase"),
    };
    let settings = IndexSettings {
        chain_id_matic: id,
        chain_id_ethereum: if id == 137 { 1 } else { 11_155_111 },
        ..index_settings(1, 2)
    };
    let replay = Replay::new(&pool, &ix, tip, logs, settings).await;
    let fork = || {
        replay.chain.fork(
            s + 4,
            0xab,
            vec![
                member_set(last, CARL, true, s + 4, 0),
                member_set(first, ALICE, false, s + 8, 0),
            ],
        )
    };
    let prior = chain_walk::cursor(&pool, ix.indexer(), ix.net())
        .await
        .unwrap();
    let mut states = Vec::new();
    if phase == "prefix" {
        assert!(prior.is_none());
        assert!(replay.run().await.unwrap().published);
        states.push(snapshot(&replay).await);
        *replay.chain.head.lock() += 6;
        assert!(replay.run().await.unwrap().paused);
        assert_eq!(replay.cursor().await.last_block, (s + 3) as i64);
        assert_eq!(members(&pool, id).await.unwrap(), Some(vec![]));
    } else {
        let previous = prior.unwrap();
        assert_eq!(previous.last_block, (s + 3) as i64);
        assert_eq!(previous.last_block_hash, Some(replay.chain.hash_of(s + 3)));
        if phase == "resume" {
            fork();
            assert_eq!(members(&pool, id).await.unwrap(), None);
        }
        let first_pass = replay.run().await.unwrap();
        assert_eq!(first_pass.from_block, (s + 4) as i64);
        assert!(first_pass.paused);
        assert!(replay.cursor().await.owner_generation > previous.owner_generation);
        states.push(snapshot(&replay).await);
        if phase == "replace" {
            assert!(replay.run().await.unwrap().published);
            replay.assert_published(s + 7).await;
            assert_eq!(
                members(&pool, id).await.unwrap(),
                Some(vec![BOB.to_string()])
            );
            states.push(snapshot(&replay).await);
            fork();
            assert_eq!(
                replay.run().await.unwrap().reorg_rewound_to,
                Some((s + 3) as i64)
            );
            assert_eq!(members(&pool, id).await.unwrap(), None);
        } else {
            assert!(replay.run().await.unwrap().paused);
            assert!(replay.run().await.unwrap().published);
            replay.assert_published(s + 9).await;
            assert_eq!(
                members(&pool, id).await.unwrap(),
                Some(vec![CARL.to_string()])
            );
        }
    }
    states.push(snapshot(&replay).await);
    println!("\nINDEX_REPLAY_V1 {}", Value::Array(states));
    pool.close().await;
}

async fn exercise(chain: i64, builds: [&Path; 3]) -> Vec<Value> {
    let db = ScratchDb::create()
        .await
        .expect("set CATALYST_TEST_DATABASE_URL to a disposable cluster");
    let mut trace = Vec::new();
    for (phase, binary) in ["prefix", "replace", "resume"].into_iter().zip(builds) {
        let output = tokio::process::Command::new(binary)
            .args(["--exact", WORKER, "--ignored", "--nocapture"])
            .env("INDEX_TEST_PHASE", phase)
            .env("INDEX_TEST_SCRATCH", db.db.name())
            .env("INDEX_TEST_CHAIN", chain.to_string())
            .kill_on_drop(true)
            .output()
            .await
            .unwrap();
        let log = String::from_utf8(output.stdout).unwrap();
        if !output.status.success() {
            db.drop().await;
            panic!(
                "phase {phase} failed for {chain} in {binary:?}: {log} {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let record = log
            .lines()
            .find_map(|l| l.strip_prefix("INDEX_REPLAY_V1 "))
            .expect("missing version fixture output");
        trace.push(serde_json::from_str(record).unwrap());
    }
    db.drop().await;
    trace
}

#[tokio::test]
#[ignore = "requires two independently built Shop test executables"]
async fn compare_index_versions() {
    let old = std::path::PathBuf::from(
        std::env::var_os("INDEX_BASELINE_TEST_BINARY").expect("missing baseline"),
    )
    .canonicalize()
    .unwrap();
    let new = std::env::current_exe().unwrap().canonicalize().unwrap();
    assert_ne!(old, new, "need independent builds");
    for chain in [137, 80002] {
        let reference = exercise(chain, [&old; 3]).await;
        assert_eq!(
            exercise(chain, [&new; 3]).await,
            reference,
            "candidate differs on {chain}"
        );
        assert_eq!(
            exercise(chain, [&old, &new, &old]).await,
            reference,
            "handoff differs on {chain}"
        );
    }
}
