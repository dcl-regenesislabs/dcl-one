//! Two OS processes publishing and retiring the same keys over one directory
//! and one database. The test binary runs itself as the second process,
//! killed when the parent ends.

use super::tests::{bytes, names, recorded};
use super::*;
use crate::filecache::tests::tempdir;

/// Set in the child process: the publication root, the database URL and the
/// files it writes when it starts and when it is done.
const CHILD_ROOT: &str = "PUBLICATION_TWO_PROCESS_ROOT";
const CHILD_URL: &str = "PUBLICATION_TWO_PROCESS_URL";
const CHILD_STARTED: &str = "PUBLICATION_TWO_PROCESS_STARTED";
const CHILD_DONE: &str = "PUBLICATION_TWO_PROCESS_DONE";
const TEST: &str = "publication::two_process::two_processes_publish_and_retire_one_tree_and_agree";

const KEYS: [&str; 6] = ["v1/a", "v1/b", "v1/c/d", "v1/e", "LOD/1/f", "v1/g/h"];
const ROUNDS: usize = 80;
/// How long the child may run before it is killed.
const CHILD_DEADLINE: Duration = Duration::from_secs(300);

/// `ROUNDS` publications and retirements chosen by `seed`; only [`Busy`] is
/// an expected refusal.
async fn churn(store: PublishedStore, mut seed: u64) {
    for _ in 0..ROUNDS {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let key = KEYS[(seed >> 8) as usize % KEYS.len()];
        let body = if seed & 1 == 0 { b"one" } else { b"two" };
        let done = match (seed >> 24) % 3 {
            0 | 1 => store.publish(key, bytes(body)).await.map(drop),
            _ => store.retire(key).await.map(drop),
        };
        match done {
            Ok(()) => {}
            Err(e) if e.is::<Busy>() => {}
            Err(e) => panic!("{e:#}"),
        }
    }
}

/// Two churns at once on one store.
async fn churn_twice(store: &PublishedStore, seed: u64) {
    let a = tokio::spawn(churn(store.clone(), seed));
    let b = tokio::spawn(churn(store.clone(), seed.rotate_left(17) | 1));
    a.await.unwrap();
    b.await.unwrap();
}

/// The child's side, when this process is the child.
async fn as_child() -> bool {
    let (Ok(root), Ok(url), Ok(started), Ok(done)) = (
        std::env::var(CHILD_ROOT),
        std::env::var(CHILD_URL),
        std::env::var(CHILD_STARTED),
        std::env::var(CHILD_DONE),
    ) else {
        return false;
    };
    let pool = crate::db::connect_pool(
        &url,
        &crate::db::PoolSettings {
            max_connections: 8,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    let store = PublishedStore::open(root.into(), ASSET_BUNDLES, ledger).unwrap();
    std::fs::write(started, b"started").unwrap();
    churn_twice(&store, 0x2545_f491_4f6c_dd1d).await;
    std::fs::write(done, b"done").unwrap();
    true
}

/// The second process, killed when dropped.
struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The parent's side over `url` and `pool`; the child is killed when this
/// ends, however it ends.
async fn as_parent(url: String, pool: sqlx::PgPool) {
    let dir = tempdir("publication-two-process");
    let root = dir.0.join("pub");
    std::fs::create_dir_all(&root).unwrap();
    let (started, done) = (dir.0.join("child-started"), dir.0.join("child-done"));
    let (out, err) = (dir.0.join("child-stdout"), dir.0.join("child-stderr"));
    let mut child = Child(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([TEST, "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD_ROOT, &root)
            .env(CHILD_URL, &url)
            .env(CHILD_STARTED, &started)
            .env(CHILD_DONE, &done)
            .stdout(std::fs::File::create(&out).unwrap())
            .stderr(std::fs::File::create(&err).unwrap())
            .spawn()
            .unwrap(),
    );
    let output = || {
        format!(
            "{}\n{}",
            std::fs::read_to_string(&out).unwrap_or_default(),
            std::fs::read_to_string(&err).unwrap_or_default()
        )
    };

    let ledger: Arc<dyn Ledger> = Arc::new(PgLedger::new(pool));
    let store = PublishedStore::open(root.clone(), ASSET_BUNDLES, ledger.clone()).unwrap();
    for _ in 0..600 {
        if started.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        started.exists(),
        "the child process never started: {}",
        output()
    );
    churn_twice(&store, 0x9e37_79b9_7f4a_7c15).await;

    let deadline = std::time::Instant::now() + CHILD_DEADLINE;
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the child process did not end: {}",
            output()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(status.success(), "{}", output());
    assert!(output().contains("1 passed"), "{}", output());
    assert!(done.exists(), "the child process did not finish its work");

    for key in KEYS {
        match (store.read(key).await.unwrap(), recorded(&ledger, key).await) {
            (Some(body), Some(record)) => assert_eq!(Record::of(&body), record, "{key}"),
            (None, None) => {}
            other => panic!("{key}: file and row disagree: {other:?}"),
        }
    }
    assert!(names(&root.join(STAGING_DIR)).is_empty());
}

/// Two processes, each with its own pool and two writers, publish and retire
/// the same keys on one directory and one database; at the end every file
/// agrees with its row and nothing is left staged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_processes_publish_and_retire_one_tree_and_agree() {
    if as_child().await {
        return;
    }
    let Some(db) = crate::db::scratch::OwnedDatabase::new(
        "pub_two_process",
        crate::db::scratch::Schema::Full,
        8,
    )
    .await
    else {
        crate::publication::no_test_database();
        return;
    };
    // In a task of its own, so a failure still drops the database.
    let ran = tokio::spawn(as_parent(db.url.clone(), db.pool.clone())).await;
    db.drop().await;
    if let Err(failed) = ran {
        std::panic::resume_unwind(failed.into_panic());
    }
}
