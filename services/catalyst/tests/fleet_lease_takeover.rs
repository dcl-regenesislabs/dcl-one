//! Two `catalyst index` processes over one database: the fleet-wide jobs run
//! in one of them at a time, and a takeover claims each lease's fencing
//! generation again. What a stale pass may write after a takeover
//! is covered where the pass is controlled: `catalyst-jobs`'
//! `a_pass_whose_lease_session_died_mid_pass_writes_nothing_after_the_takeover`
//! and each job's own stale-fence test.
#![cfg(unix)]
use std::{collections::BTreeMap, process::Stdio, time::Duration};

type Leases = BTreeMap<String, Lease>;

use catalyst::db::scratch::{OwnedDatabase, Schema};
use sqlx::PgPool;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
};

const NAMESPACE: &str = "takeover-test";

async fn start(url: &str) -> Child {
    let mut child = Command::new(env!("CARGO_BIN_EXE_catalyst"))
        .arg("index")
        .env_clear()
        .env("DATABASE_URL", url)
        .env("INDEX_METRICS_BIND", "127.0.0.1:0")
        .env("PG_POOL_SIZE", "2")
        .env("JOB_LEASE_NAMESPACE", NAMESPACE)
        .env("JOB_LEASE_KEEPALIVE_MS", "3000")
        .env("JOB_LEASE_POLL_MS", "3000")
        .env("RUST_LOG", "info")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if line.contains("index worker started") {
                return;
            }
        }
        panic!("index process exited before startup");
    })
    .await
    .expect("index process startup timeout");
    // Keep draining, so the process never blocks on a full pipe.
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    child
}

/// One row of `ops.job_lease_fence` with the backend that holds the lease's
/// advisory lock now (`None` between a job's passes or while nobody holds it).
#[derive(Debug, Clone, PartialEq)]
struct Lease {
    generation: i64,
    claimed_by: i32,
    held_by: Option<i32>,
}

async fn leases(pool: &PgPool) -> Leases {
    sqlx::query_as::<_, (String, i64, i32, Option<i32>)>(
        "SELECT f.name, f.generation, f.backend_pid, l.pid \
         FROM ops.job_lease_fence f \
         LEFT JOIN pg_locks l ON l.locktype = 'advisory' AND l.granted AND l.objsubid = 2 \
              AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
              AND l.classid = hashtext(f.namespace)::oid AND l.objid = f.name_hash::oid \
         WHERE f.namespace = $1",
    )
    .bind(NAMESPACE)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|(name, generation, claimed_by, held_by)| {
        (
            name,
            Lease {
                generation,
                claimed_by,
                held_by,
            },
        )
    })
    .collect()
}

/// Polls until `settled` accepts what the leases show.
async fn settle(pool: &PgPool, what: &str, settled: impl Fn(&Leases) -> bool) -> Leases {
    let mut seen = Leases::new();
    for _ in 0..600 {
        seen = leases(pool).await;
        if settled(&seen) {
            return seen;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}: {seen:?}");
}

/// Every lease in `before` was claimed again, by one session that is none of
/// `gone`, and that session holds whatever is held.
fn taken_over(before: &Leases, gone: &[i32]) -> impl Fn(&Leases) -> bool {
    move |seen| {
        let claimants: std::collections::BTreeSet<i32> =
            seen.values().map(|lease| lease.claimed_by).collect();
        claimants.len() == 1
            && !gone.contains(claimants.first().unwrap())
            && seen
                .values()
                .all(|lease| lease.held_by.is_none_or(|pid| claimants.contains(&pid)))
            && before.iter().all(|(name, old)| {
                seen.get(name)
                    .is_some_and(|new| new.generation > old.generation)
            })
    }
}

#[tokio::test]
async fn two_index_processes_hand_the_fleet_jobs_over_with_a_new_claim() {
    let Some(db) = OwnedDatabase::new("lease-takeover", Schema::Full, 2).await else {
        return;
    };
    let mut first = start(&db.url).await;
    let alone = settle(&db.pool, "the first process to hold a lease", |seen| {
        seen.values().any(|lease| lease.held_by.is_some())
    })
    .await;
    let first_session = alone.values().next().unwrap().claimed_by;

    // A second process stands by: for two of its polls, every claim and
    // every held lock stays the first process's session.
    let mut second = start(&db.url).await;
    for _ in 0..80 {
        let seen = leases(&db.pool).await;
        assert!(
            seen.values().all(|lease| lease.claimed_by == first_session
                && lease.held_by.is_none_or(|pid| pid == first_session)),
            "the standby took a lease: {seen:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // The first process dies without releasing anything.
    let before = leases(&db.pool).await;
    first.kill().await.unwrap();
    let taken = settle(
        &db.pool,
        "the second process to claim every lease",
        taken_over(&before, &[first_session]),
    )
    .await;
    let second_session = taken.values().next().unwrap().claimed_by;

    // The holder loses only its lease session: it notices, stands by and
    // claims every lease again on a new session.
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(second_session)
        .execute(&db.pool)
        .await
        .unwrap();
    settle(
        &db.pool,
        "the leases to be claimed again",
        taken_over(&taken, &[first_session, second_session]),
    )
    .await;
    assert!(second.try_wait().unwrap().is_none(), "the process survives");

    second.kill().await.unwrap();
    db.drop().await;
}
