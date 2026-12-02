//! The root probe on an actual serve replica and its configured service checks.
#[path = "support/nats_broker.rs"]
mod nats_broker;

use std::{process::Stdio, time::Duration};

use catalyst::db::scratch::{OwnedDatabase, Schema};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::process::{Child, Command};

fn serve_command(db: &OwnedDatabase, root: &std::path::Path) -> (Command, String) {
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_catalyst"));
    cmd.arg("serve")
        .env_clear()
        .current_dir(root)
        .env("DATABASE_URL", &db.url)
        .env("HTTP_SERVER_HOST", "127.0.0.1")
        .env("HTTP_SERVER_PORT", port.to_string())
        .env("SERVE_METRICS_BIND", "127.0.0.1:0")
        .env("FLEET_JOBS_ENABLED", "false")
        .env("LIVEKIT_ALLOW_DEV_CREDS", "true")
        .env("ENCRYPTION_KEY", "07".repeat(32))
        .env("SESSION_SECRET", uuid::Uuid::new_v4().simple().to_string())
        .env("SERVE_UNSYNCED", "true")
        .env("AB_CDN_CACHE_DIR", root.join("cdn"))
        .env("STORAGE_ROOT_FOLDER", root.join("content"))
        .env("BVIMPOSTERS_STORE_ROOT", root.join("imposters"))
        .env("PROFILE_IMAGES_CACHE_DIR", root.join("profiles"))
        .kill_on_drop(true)
        .stdout(Stdio::null());
    // Winsock loads its provider catalogue relative to SystemRoot.
    #[cfg(windows)]
    cmd.env("SystemRoot", std::env::var_os("SystemRoot").unwrap());
    cmd.env("TEMP", root).env("TMP", root).env("TMPDIR", root);
    (cmd, format!("http://127.0.0.1:{port}"))
}

async fn wait_for(
    child: &mut Child,
    client: &reqwest::Client,
    url: &str,
    content_status: Option<&str>,
) -> Value {
    tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            assert!(
                child.try_wait().unwrap().is_none(),
                "serve exited before {url} reported content {content_status:?}"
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
    .expect("timed out waiting for serve readiness")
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
    for standalone in [true, false] {
        let (mut cmd, base) = serve_command(&db, &root);
        let url = format!("{base}/health");
        cmd.env("SERVE_STANDALONE", "true")
            .env("SERVE_UNSYNCED", standalone.to_string());
        if !standalone {
            cmd.env("COMMS_FIXED_ADAPTER", "archipelago:ws://127.0.0.1/ws");
        }
        let mut child = cmd.spawn().unwrap();
        let mut expected = json!({
            "status": "pass",
            "details": {
                "server": {"required": true, "status": "pass"},
                "postgres": {"required": false, "status": "pass"},
                "social-rpc": {"required": true, "status": "pass"}
            }
        });
        if !standalone {
            expected["details"]["comms"] = json!({"required": false, "status": "fail"});
            expected["details"]["content"] = json!({"required": false, "status": "fail"});
            assert_eq!(
                wait_for(&mut child, &client, &url, Some("fail")).await,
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
            wait_for(&mut child, &client, &url, (!standalone).then_some("pass")).await,
            expected
        );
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
    let start = |primary: bool| {
        let path = root.join(if primary { "primary" } else { "standby" });
        std::fs::create_dir_all(&path).unwrap();
        let (mut cmd, url) = serve_command(&db, &path);
        cmd.env("FLEET_JOBS_ENABLED", primary.to_string())
            .env("COMMS_CLEANUP_STANDBY", (!primary).to_string())
            .env("JOBS_FIRST_PASS_NOW", (!primary).to_string())
            .env("NATS_URL", &nats_url)
            .env("ARCHIPELAGO_CONTROL_V4_AUDIENCE", "cleanup-fixture")
            .env("JOB_LEASE_NAMESPACE", db.name())
            .env("LIVEKIT_HOST", "http://127.0.0.1:1")
            .env("LIVEKIT_API_KEY", "cleanup-fixture")
            .env("LIVEKIT_API_SECRET", "cleanup-test-secret");
        (cmd.spawn().unwrap(), url)
    };
    let jobs = [
        "comms-place-maintenance",
        "comms-livekit-ban-removal",
        "comms-voice-expiration",
        "comms-streaming-cleanup",
    ];
    let holder = || async {
        sqlx::query_scalar::<_, i32>(
            "SELECT pid FROM pg_locks WHERE locktype='advisory' AND granted AND objsubid=2
             AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
             AND classid=hashtext($1)::oid AND objid IN (SELECT hashtext(job)::oid FROM unnest($2::text[]) job)
             GROUP BY pid HAVING count(*)=4",
        ).bind(db.name()).bind(&jobs[..]).fetch_optional(&db.pool).await.unwrap()
    };
    let (mut primary, primary_url) = start(true);
    wait_for(
        &mut primary,
        &client,
        &format!("{primary_url}/health"),
        None,
    )
    .await;
    let original = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(pid) = holder().await {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("primary holds the four cleanup leases");
    let (mut standby, standby_url) = start(false);
    wait_for(
        &mut standby,
        &client,
        &format!("{standby_url}/health"),
        None,
    )
    .await;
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
            assert!(standby.try_wait().unwrap().is_none(), "standby exited");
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
    .expect("standby took the cleanup leases and completed the same event");
    eprintln!(
        "successor held the four leases in {:?} and completed place removal {event} in {:?}",
        acquired_after.unwrap(),
        completed_after.unwrap()
    );
    assert_eq!(
        ws(&standby_url).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_locks WHERE pid=$1 AND locktype='advisory' AND granted AND classid=hashtext($2)::oid")
        .bind(successor).bind(db.name()).fetch_one(&db.pool).await.unwrap();
    assert_eq!(held, 4, "only the cleanup leases run on the standby");
    standby.kill().await.unwrap();
    db.drop().await;
    std::fs::remove_dir_all(root).unwrap();
}
