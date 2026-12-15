//! The root probe on an actual serve replica and its configured service checks.
#[path = "support/nats_broker.rs"]
mod nats_broker;

use std::{path::Path, time::Duration};

use catalyst::db::scratch::{OwnedDatabase, Schema};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::process::{Child, Command};

pub(crate) fn serve_command(db: &OwnedDatabase, root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_catalyst"));
    cmd.arg("serve")
        .env_clear()
        .current_dir(root)
        .env("DATABASE_URL", &db.url)
        .env("HTTP_SERVER_HOST", "127.0.0.1")
        .env("SERVE_METRICS_BIND", "127.0.0.1:0")
        .env("FLEET_JOBS_ENABLED", "false")
        .env("LIVEKIT_ALLOW_DEV_CREDS", "true")
        .env("ENCRYPTION_KEY", "07".repeat(32))
        .env("SESSION_SECRET", uuid::Uuid::new_v4().simple().to_string())
        .env("SERVE_UNSYNCED", "true")
        .env("AB_CDN_CACHE_DIR", root.join("cdn"))
        .env("STORAGE_ROOT_FOLDER", root.join("content"))
        .env("BVIMPOSTERS_STORE_ROOT", root.join("imposters"))
        .env("PROFILE_IMAGES_CACHE_DIR", root.join("profiles"));
    // Winsock loads its provider catalogue relative to SystemRoot.
    #[cfg(windows)]
    cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    cmd.env("TEMP", root).env("TMP", root).env("TMPDIR", root);
    cmd
}

async fn wait_for(
    child: &mut Child,
    client: &reqwest::Client,
    url: &str,
    log: &Path,
    content_status: Option<&str>,
) -> Value {
    tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "serve exited before {url} reported content {content_status:?}: {}",
                crate::serve::tail(log)
            );
            if let Ok(resp) = client.get(url).send().await
                && resp.status() != StatusCode::SERVICE_UNAVAILABLE
            {
                assert_eq!(resp.status(), StatusCode::OK);
                let report: Value = resp.json().await.unwrap();
                if report["details"]["content"]["status"].as_str() == content_status {
                    return report;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "timed out waiting for serve readiness: {}",
            crate::serve::tail(log)
        )
    })
}

#[tokio::test]
async fn node_readiness_uses_the_configured_services_on_a_real_replica() {
    let Some(db) = OwnedDatabase::new("readiness", Schema::Full, 2).await else {
        return;
    };
    let root = std::env::temp_dir().join(format!("catalyst-readiness-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let log = root.join("serve.log");
    for standalone in [true, false] {
        let mut cmd = serve_command(&db, &root);
        cmd.env("SERVE_STANDALONE", "true")
            .env("FLEET_API_PROCESSES", "3")
            .env("SERVE_UNSYNCED", standalone.to_string());
        if !standalone {
            cmd.env("COMMS_FIXED_ADAPTER", "archipelago:ws://127.0.0.1/ws");
        }
        let role = if standalone { "standalone" } else { "synced" };
        let (mut child, base) =
            crate::serve::start(cmd, role, &log, crate::serve::free_port()).await;
        let url = format!("{base}/health");
        let mut expected = json!({
            "status": "pass",
            "apiProcesses": 3,
            "details": {
                "server": {"required": true, "status": "pass"},
                "postgres": {"required": false, "status": "pass"},
                "social-rpc": {"required": true, "status": "pass"},
                "storage": {"required": false, "status": "pass"}
            }
        });
        if !standalone {
            expected["details"]["comms"] = json!({"required": false, "status": "fail"});
            expected["details"]["content"] = json!({"required": false, "status": "fail"});
            assert_eq!(
                wait_for(&mut child, &client, &url, &log, Some("fail")).await,
                expected
            );
            let sync = catalyst::content::SyncStatus::default();
            sync.set_state(catalyst::content::SyncState::Syncing);
            catalyst::content::sync::status_mirror::publish(&db.pool, &sync, "test-leader")
                .await
                .unwrap();
            expected["details"]["content"] = json!({"required": false, "status": "pass"});
        }
        assert_eq!(
            wait_for(
                &mut child,
                &client,
                &url,
                &log,
                (!standalone).then_some("pass")
            )
            .await,
            expected
        );
        child.kill().await.unwrap();
    }
    db.drop().await;
    std::fs::remove_dir_all(root).unwrap();
}

/// The Cast presenter keeps its sessions in one process's memory, so only the
/// primary mounts its routes; an API replica has none.
#[tokio::test]
async fn only_the_primary_serves_the_cast_presenter() {
    let Some(db) = OwnedDatabase::new("cast_primary", Schema::Full, 2).await else {
        return;
    };
    let root = std::env::temp_dir().join(format!("catalyst-cast-{}", uuid::Uuid::new_v4()));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    for primary in [true, false] {
        let role = if primary { "primary" } else { "replica" };
        let path = root.join(role);
        std::fs::create_dir_all(&path).unwrap();
        let mut cmd = serve_command(&db, &path);
        cmd.env("SERVE_STANDALONE", "true")
            .env("FLEET_JOBS_ENABLED", primary.to_string())
            .env("JOB_LEASE_NAMESPACE", db.name());
        let (mut child, base) = crate::serve::start(
            cmd,
            role,
            &path.join("serve.log"),
            crate::serve::free_port(),
        )
        .await;
        let status = client
            .post(format!("{base}/cast-presenter-service/presentations"))
            .send()
            .await
            .unwrap()
            .status();
        if primary {
            // The handler answers: this node has no Cast presenter configured.
            assert_eq!(
                status,
                StatusCode::SERVICE_UNAVAILABLE,
                "the primary has the route"
            );
        } else {
            assert_eq!(status, StatusCode::NOT_FOUND, "a replica has no such route");
        }
        child.kill().await.unwrap();
    }
    db.drop().await;
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn api_standby_finishes_a_persisted_place_removal_after_primary_loss() {
    let broker = std::env::var("PULSE_NATS_SERVER_BIN")
        .ok()
        .map(|binary| nats_broker::Broker::start(&binary, None));
    let nats_url = broker
        .as_ref()
        .map(nats_broker::Broker::url)
        .or_else(|| std::env::var("PULSE_NATS_TEST_URL").ok());
    let Some(nats_url) = nats_url else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "provide an isolated NATS broker"
        );
        return;
    };
    let Some(db) = OwnedDatabase::new("cleanup_standby", Schema::Full, 4).await else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "set CATALYST_TEST_DATABASE_URL"
        );
        return;
    };
    let root = std::env::temp_dir().join(format!("cleanup-{}", uuid::Uuid::new_v4()));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let start = async |role: &str| {
        let primary = role == "primary";
        let path = root.join(role);
        std::fs::create_dir_all(&path).unwrap();
        let mut cmd = serve_command(&db, &path);
        cmd.env("FLEET_JOBS_ENABLED", primary.to_string())
            .env("COMMS_CLEANUP_STANDBY", (role == "standby").to_string())
            .env("JOBS_FIRST_PASS_NOW", (!primary).to_string())
            .env("NATS_URL", &nats_url)
            .env("ARCHIPELAGO_CONTROL_V4_AUDIENCE", "cleanup-fixture")
            .env("JOB_LEASE_NAMESPACE", db.name())
            .env("LIVEKIT_HOST", "http://127.0.0.1:1")
            .env("LIVEKIT_LIVE_PARTICIPANTS_API_URL", "http://127.0.0.1:1")
            .env("LIVEKIT_API_KEY", "cleanup-fixture")
            .env("LIVEKIT_API_SECRET", "cleanup-test-secret");
        let log = path.join("serve.log");
        let (child, url) = crate::serve::start(cmd, role, &log, crate::serve::free_port()).await;
        (child, url, log)
    };
    let jobs = [
        "comms-place-removal",
        "comms-livekit-ban-removal",
        "comms-voice-expiration",
        "comms-streaming-cleanup",
        "comms-webhook-compaction",
    ];
    let holder = || async {
        sqlx::query_scalar::<_, i32>(
            "SELECT pid FROM pg_locks WHERE locktype='advisory' AND granted AND objsubid=2
             AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
             AND classid=hashtext($1)::oid AND objid IN (SELECT hashtext(job)::oid FROM unnest($2::text[]) job)
             GROUP BY pid HAVING count(*)=cardinality($2::text[])",
        ).bind(db.name()).bind(&jobs[..]).fetch_optional(&db.pool).await.unwrap()
    };
    let (mut primary, primary_url, primary_log) = start("primary").await;
    let original = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(pid) = holder().await {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "primary holds all cleanup leases: {}",
            crate::serve::tail(&primary_log)
        )
    });
    // A primary running bundled maintenance needs this lock even when a
    // newer worker owns the place-removal lease.
    let mut bundled = db.pool.begin().await.unwrap();
    let available: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_xact_lock(hashtext($1), hashtext('comms-place-maintenance'))",
    )
    .bind(db.name())
    .fetch_one(&mut *bundled)
    .await
    .unwrap();
    assert!(
        available,
        "the bundled primary can still run its room sweep"
    );
    let (mut standby, standby_url, standby_log) = start("standby").await;
    let ws = |base: &str| client.get(format!("{base}/ws")).send();
    assert_ne!(
        ws(&primary_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ws(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(holder().await, Some(original));

    // The trigger captures an imported disabled place. Hold its old grant so the
    // pending event is committed and observable when the primary exits.
    sqlx::query("INSERT INTO social.scene_admins (place_id,admin_address,added_by) VALUES ('8,9','standby-test','owner')")
        .execute(&db.pool).await.unwrap();
    let mut guard = db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM social.scene_admins WHERE place_id='8,9' FOR UPDATE")
        .execute(&mut *guard)
        .await
        .unwrap();
    sqlx::query("INSERT INTO explore.place (id,base_position,disabled,raw) VALUES ('standby-place','8,9',true,'{}')")
        .execute(&db.pool).await.unwrap();
    let event: uuid::Uuid = sqlx::query_scalar("SELECT event_id FROM explore.place_removal_pending WHERE place_id='standby-place' AND cleaned_at IS NULL")
        .fetch_one(&db.pool).await.unwrap();
    let started = tokio::time::Instant::now();
    primary.kill().await.unwrap();
    guard.commit().await.unwrap();
    let mut acquired_after = None;
    let mut completed_after = None;
    let successor = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            assert!(
                standby.try_wait().unwrap().is_none(),
                "standby exited: {}",
                crate::serve::tail(&standby_log)
            );
            let completed: bool = sqlx::query_scalar(
                "SELECT NOT active AND removed_at IS NOT NULL AND NOT EXISTS
                 (SELECT 1 FROM explore.place_removal_pending WHERE event_id=$1)
                 FROM social.scene_admins WHERE place_id='8,9' AND admin_address='standby-test'",
            )
            .bind(event)
            .fetch_one(&db.pool)
            .await
            .unwrap();
            if completed {
                completed_after.get_or_insert_with(|| started.elapsed());
            }
            if let Some(pid) = holder().await
                && pid != original
            {
                acquired_after.get_or_insert_with(|| started.elapsed());
                if completed {
                    break pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "standby took the cleanup leases and completed the same event: {}",
            crate::serve::tail(&standby_log)
        )
    });
    eprintln!(
        "successor held the cleanup leases in {:?} and completed place removal {event} in {:?}",
        acquired_after.unwrap(),
        completed_after.unwrap()
    );
    assert_eq!(
        ws(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_locks WHERE pid=$1 AND locktype='advisory' AND granted AND classid=hashtext($2)::oid")
        .bind(successor).bind(db.name()).fetch_one(&db.pool).await.unwrap();
    assert_eq!(
        held,
        i64::try_from(jobs.len()).unwrap(),
        "only the cleanup leases run on the standby"
    );
    bundled.rollback().await.unwrap();
    standby.kill().await.unwrap();
    let (mut api, _, api_log) = start("api").await;
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let locks: Vec<bool> = sqlx::query_scalar("SELECT objid=hashtext('comms-webhook-compaction')::oid FROM pg_locks WHERE locktype='advisory' AND granted AND classid=hashtext($1)::oid AND objsubid=2 AND database=(SELECT oid FROM pg_database WHERE datname=current_database())")
                .bind(db.name()).fetch_all(&db.pool).await.unwrap();
            if !locks.is_empty() {
                assert_eq!(locks, [true], "plain API replica owns only webhook compaction");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.unwrap_or_else(|_| panic!("plain API replica acquires webhook compaction: {}", crate::serve::tail(&api_log)));
    api.kill().await.unwrap();
    db.drop().await;
    std::fs::remove_dir_all(root).unwrap();
}

/// Every general fleet job lease moves to a fleet-jobs standby when the
/// primary's process ends, and the standby stays out of the connector role.
#[tokio::test]
async fn fleet_jobs_standby_takes_the_general_leases_after_primary_loss() {
    let broker = std::env::var("PULSE_NATS_SERVER_BIN")
        .ok()
        .map(|binary| nats_broker::Broker::start(&binary, None));
    let nats_url = broker
        .as_ref()
        .map(nats_broker::Broker::url)
        .or_else(|| std::env::var("PULSE_NATS_TEST_URL").ok());
    let Some(nats_url) = nats_url else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "provide an isolated NATS broker"
        );
        return;
    };
    let Some(db) = OwnedDatabase::new("jobs_standby", Schema::Full, 4).await else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "set CATALYST_TEST_DATABASE_URL"
        );
        return;
    };
    let root = std::env::temp_dir().join(format!("jobs-standby-{}", uuid::Uuid::new_v4()));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let start = async |role: &str| {
        let primary = role == "primary";
        let path = root.join(role);
        std::fs::create_dir_all(&path).unwrap();
        let mut cmd = serve_command(&db, &path);
        cmd.env("FLEET_JOBS_ENABLED", primary.to_string())
            .env("FLEET_JOBS_STANDBY", (!primary).to_string())
            .env("JOBS_FIRST_PASS_NOW", "true")
            .env("NATS_URL", &nats_url)
            .env("ARCHIPELAGO_CONTROL_V4_AUDIENCE", "jobs-standby-fixture")
            .env("LIVEKIT_HOST", "http://127.0.0.1:1")
            .env("LIVEKIT_LIVE_PARTICIPANTS_API_URL", "http://127.0.0.1:1")
            .env("LIVEKIT_API_KEY", "jobs-standby-fixture")
            .env("LIVEKIT_API_SECRET", "jobs-standby-test-secret")
            .env("JOB_LEASE_NAMESPACE", db.name())
            .env("JOB_LEASE_KEEPALIVE_MS", "3000")
            .env("JOB_LEASE_POLL_MS", "3000");
        let log = path.join("serve.log");
        let (child, url) = crate::serve::start(cmd, role, &log, crate::serve::free_port()).await;
        (child, url, log)
    };
    // SQL-only jobs that no cleanup standby list names and whose pass cannot
    // fail in this fixture, so their lease stays where it was first taken.
    let jobs = ["fleet-rate-limit-sweep", "storage-staging-sweep"];
    // The backend holding both leases, and their generations in job name order.
    let holder = || async {
        sqlx::query_as::<_, (i32, Vec<i64>)>(
            "SELECT l.pid, array_agg(f.generation ORDER BY f.name) FROM pg_locks l
             JOIN ops.job_lease_fence f ON f.namespace=$1 AND hashtext(f.name)::oid=l.objid
             WHERE l.locktype='advisory' AND l.granted AND l.objsubid=2
               AND l.database=(SELECT oid FROM pg_database WHERE datname=current_database())
               AND l.classid=hashtext($1)::oid AND f.name=ANY($2)
             GROUP BY l.pid HAVING count(*)=cardinality($2::text[])",
        )
        .bind(db.name())
        .bind(&jobs[..])
        .fetch_optional(&db.pool)
        .await
        .unwrap()
    };
    let leases = |pid: i32| {
        let pool = db.pool.clone();
        let namespace = db.name().to_owned();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT objid::bigint FROM pg_locks WHERE pid=$1 AND locktype='advisory' AND granted
                 AND objsubid=2 AND classid=hashtext($2)::oid",
            )
            .bind(pid)
            .bind(namespace)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let (mut primary, primary_url, primary_log) = start("primary").await;
    let (original, generations) = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(held) = holder().await {
                break held;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the primary holds the general leases: {}",
            crate::serve::tail(&primary_log)
        )
    });
    let (mut standby, standby_url, standby_log) = start("standby").await;
    let ws = |base: &str| client.get(format!("{base}/ws")).send();
    let cast = |base: &str| {
        client
            .post(format!("{base}/cast-presenter-service/presentations"))
            .send()
    };
    assert_ne!(
        ws(&primary_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        ws(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        cast(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    // The standby polls for the leases the primary holds and takes none of these.
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(holder().await, Some((original, generations.clone())));
    // By lock key: every lease the primary holds once it has run for a while.
    let on_primary = leases(original).await;
    assert!(on_primary.len() > jobs.len());

    let started = tokio::time::Instant::now();
    primary.kill().await.unwrap();
    // Work only the successor can do: a spent bucket that is full again.
    sqlx::query(
        "INSERT INTO ops.rate_limit_buckets (scope, key, full_at)
         VALUES ('jobs-standby-test', 'k', timezone('UTC', clock_timestamp()) - interval '1 minute')",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let successor = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            assert!(
                standby.try_wait().unwrap().is_none(),
                "standby exited: {}",
                crate::serve::tail(&standby_log)
            );
            let swept: bool = sqlx::query_scalar(
                "SELECT NOT EXISTS (SELECT 1 FROM ops.rate_limit_buckets WHERE scope='jobs-standby-test')",
            )
            .fetch_one(&db.pool)
            .await
            .unwrap();
            if swept
                && let Some((pid, _)) = holder().await
                && pid != original
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the standby took the general leases and swept the bucket: {}",
            crate::serve::tail(&standby_log)
        )
    });
    eprintln!(
        "the standby held the general leases and swept the bucket in {:?}",
        started.elapsed()
    );
    // The advisory locks are visible before the fence updates commit.
    let mut last = None;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            assert!(
                standby.try_wait().unwrap().is_none(),
                "standby exited: {}",
                crate::serve::tail(&standby_log)
            );
            last = holder().await;
            if let Some((pid, ref claimed)) = last
                && pid == successor
                && claimed.iter().zip(&generations).all(|(new, old)| new > old)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "standby PID {successor} failed to advance both fences past {generations:?}, \
             last (PID, generations) was {last:?}"
        )
    });
    // Every lease the primary held, not only the cleanup leases, is taken here.
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let held = leases(successor).await;
            if on_primary.iter().all(|lease| held.contains(lease)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the standby holds every lease the primary held: {}",
            crate::serve::tail(&standby_log)
        )
    });
    assert_eq!(
        ws(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    standby.kill().await.unwrap();
    db.drop().await;
    let _ = std::fs::remove_dir_all(root);
}

/// With a leased connector role the primary admits sockets only while it holds the lease:
/// losing the lease session closes them with 1012, and it admits again once it has the lease
/// back, under a later fence generation. `/health` stays ready throughout.
#[tokio::test]
async fn a_leased_connector_role_closes_its_sockets_when_the_lease_is_lost() {
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::{Error, Message, protocol::frame::coding::CloseCode};

    let broker = std::env::var("PULSE_NATS_SERVER_BIN")
        .ok()
        .map(|binary| nats_broker::Broker::start(&binary, None));
    let nats_url = broker
        .as_ref()
        .map(nats_broker::Broker::url)
        .or_else(|| std::env::var("PULSE_NATS_TEST_URL").ok());
    let Some(nats_url) = nats_url else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "provide an isolated NATS broker"
        );
        return;
    };
    let Some(db) = OwnedDatabase::new("connector_role", Schema::Full, 4).await else {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "set CATALYST_TEST_DATABASE_URL"
        );
        return;
    };
    let root = std::env::temp_dir().join(format!("connector-role-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let mut cmd = serve_command(&db, &root);
    cmd.env("FLEET_JOBS_ENABLED", "true")
        .env("CONNECTOR_ROLE_LEASED", "true")
        .env("NATS_URL", &nats_url)
        .env("ARCHIPELAGO_CONTROL_V4_AUDIENCE", "connector-role-fixture")
        .env("JOB_LEASE_NAMESPACE", db.name())
        .env("JOB_LEASE_KEEPALIVE_MS", "3000")
        .env("JOB_LEASE_POLL_MS", "3000");
    let log = root.join("serve.log");
    let (mut serve, url) =
        crate::serve::start(cmd, "connector", &log, crate::serve::free_port()).await;

    // The backend holding the role's lease, and the generation it claimed.
    let holder = || async {
        sqlx::query_as::<_, (i32, i64)>(
            "SELECT l.pid, f.generation FROM pg_locks l
             JOIN ops.job_lease_fence f ON f.namespace=$1 AND hashtext(f.name)::oid=l.objid
             WHERE l.locktype='advisory' AND l.granted AND l.objsubid=2
               AND l.database=(SELECT oid FROM pg_database WHERE datname=current_database())
               AND l.classid=hashtext($1)::oid AND f.name='comms-connector-primary'",
        )
        .bind(db.name())
        .fetch_optional(&db.pool)
        .await
        .unwrap()
    };
    let ws_url = format!("{}/ws", url.replacen("http", "ws", 1));
    // A socket once the role admits one; an upgrade refused meanwhile is a 503.
    let admitted = || async {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match tokio_tungstenite::connect_async(&ws_url).await {
                    Ok((socket, _)) => break socket,
                    Err(Error::Http(response)) => {
                        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                    }
                    Err(error) => panic!("upgrade failed: {error}"),
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("the role admits a socket")
    };
    let mut socket = admitted().await;
    let (pid, generation) = holder().await.expect("the primary holds the role's lease");

    let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(killed);
    let close = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Close(frame))) => break frame,
                Some(Ok(_)) => {}
                other => panic!("the socket ended without a close frame: {other:?}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "the socket is closed when the lease is lost: {}",
            crate::serve::tail(&log)
        )
    });
    assert_eq!(
        close.map(|frame| frame.code),
        Some(CloseCode::Restart),
        "1012"
    );
    assert_eq!(
        client
            .get(format!("{url}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK,
        "the listener stays ready between terms"
    );

    let _socket = admitted().await;
    let (next_pid, next_generation) = holder().await.unwrap_or_else(|| {
        panic!(
            "the primary holds the lease again: {}",
            crate::serve::tail(&log)
        )
    });
    assert_ne!(next_pid, pid);
    assert!(next_generation > generation);
    assert!(
        serve.try_wait().unwrap().is_none(),
        "serve is still running: {}",
        crate::serve::tail(&log)
    );

    serve.kill().await.unwrap();
    db.drop().await;
    let _ = std::fs::remove_dir_all(root);
}
