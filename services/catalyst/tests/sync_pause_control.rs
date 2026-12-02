//! Durable pause from an API-only process stops a worker in another process.
//! The child invokes the authenticated production admin router with operator
//! data writes disabled; the parent runs the actual sync orchestrator and peer.
//! Requires CATALYST_TEST_DATABASE_URL.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::extract::Query;
use axum::routing::get;
use axum::{Json, Router};
use catalyst::content::batch_deployer::{BatchDeployer, BatchDeployerConfig};
use catalyst::content::bloom_filter::BloomFilter;
use catalyst::content::failed_deployments_store::LiveFailedDeploymentsStore;
use catalyst::content::sync::orchestrator::{
    SyncControl, SyncDependencies, SyncOrchestratorConfig,
};
use catalyst::content::sync::{
    LiveDeploymentRepository, LiveProcessedSnapshotStore, SyncOrchestrator, SyncState, SyncStatus,
};
use catalyst::content::sync_deployer::{DEFAULT_FLUSH_CONCURRENCY, LiveSyncDeployer};
use catalyst::storage::Storage;
use serde_json::json;

use crate::db;

const POLL_MS: u64 = 100;

/// A peer with nothing to offer: an empty snapshot list and an empty
/// pointer-changes page, every `/pointer-changes` call counted.
async fn spawn_idle_peer() -> (String, tokio::task::JoinHandle<()>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route("/snapshots", get(|| async { Json(json!([])) }))
        .route("/pointer-changes", {
            let calls = calls.clone();
            get(move |Query(_q): Query<HashMap<String, String>>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "deltas": [], "pagination": { "moreData": false } }))
                }
            })
        });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let http = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (url, http, calls)
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test]
async fn a_pause_stops_a_running_pointer_changes_stream_at_its_next_poll() {
    let Some(db) = db::scratch_database().await else {
        return;
    };
    let pool = db.pool.clone();
    let (peer_url, peer_http, calls) = spawn_idle_peer().await;
    let temp = std::env::temp_dir().join(format!("sync-pause-{}", uuid::Uuid::new_v4()));

    let storage = Arc::new(Storage::from_config(&temp).await.unwrap());
    let status = Arc::new(SyncStatus::default());
    let repo = Arc::new(LiveDeploymentRepository::new(pool.clone(), status.clone()));
    let client = catalyst::content::sync::test_sync_client(reqwest::Client::new());
    let mut bloom = BloomFilter::with_capacity(1_000);
    repo.seed_deployed_entity_ids(&mut bloom).await.unwrap();
    let deployer = Arc::new(BatchDeployer::new(
        BatchDeployerConfig::default(),
        client.clone(),
        storage.clone(),
        pool.clone(),
        Arc::new(LiveSyncDeployer::new(
            pool.clone(),
            storage.clone(),
            DEFAULT_FLUSH_CONCURRENCY,
            catalyst::content::sync_deployer::SyncValidation::AuthChainOnly,
        )),
        Arc::new(LiveFailedDeploymentsStore::new(pool.clone())),
        bloom,
    ));
    let now = chrono::Utc::now().timestamp_millis();
    let orchestrator = SyncOrchestrator::new(
        SyncOrchestratorConfig {
            from_timestamp: now,
            pointer_changes_wait_time_ms: POLL_MS,
            syncing_reconnect_time_ms: 50,
            phased_sync: false,
            ..Default::default()
        },
        SyncDependencies {
            http_client: client,
            storage,
            deployer,
            processed_store: Arc::new(LiveProcessedSnapshotStore::new(pool.clone())),
            deployment_repo: repo.clone(),
            status,
            control: SyncControl::durable(pool.clone()),
        },
    );
    let handle = orchestrator
        .sync_with_servers([peer_url.clone()].into_iter().collect())
        .await
        .unwrap();
    wait_until("the steady state", || {
        orchestrator.state() == SyncState::Syncing
    })
    .await;
    let polls = calls.clone();
    wait_until("three steady-state polls", || {
        polls.load(Ordering::SeqCst) >= 3
    })
    .await;

    api_only_process(&pool, "pause").await;
    // The poll in flight (at most one) lands; then the stream must be parked.
    tokio::time::sleep(Duration::from_millis(POLL_MS * 3)).await;
    let at_pause = calls.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(POLL_MS * 8)).await;
    let while_paused = calls.load(Ordering::SeqCst) - at_pause;
    let cursor_while_paused = repo.get_server_sync_cursor(&peer_url).await.unwrap();

    api_only_process(&pool, "resume").await;
    let polls = calls.clone();
    let resumed_from = at_pause;
    wait_until("polls after the resume", || {
        polls.load(Ordering::SeqCst) >= resumed_from + 3
    })
    .await;

    orchestrator.stop().await;
    drop(handle);
    peer_http.abort();
    db.teardown().await;
    let _ = std::fs::remove_dir_all(temp);

    assert_eq!(
        while_paused, 0,
        "a paused node makes no peer fetch over eight poll intervals"
    );
    assert!(
        cursor_while_paused.is_none_or(|c| c >= now),
        "a cursor the stream confirmed lands before it parks: {cursor_while_paused:?}"
    );
}

async fn api_only_process(pool: &sqlx::PgPool, action: &str) {
    let output = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sync_pause_control::api_only_child_control",
            "--nocapture",
        ])
        .env(
            "DCL_TEST_CONTROL_DATABASE",
            pool.connect_options().get_database().unwrap(),
        )
        .env("DCL_TEST_CONTROL_ACTION", action)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "API-only process: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn api_only_child_control() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use catalyst::ops::admin::{self, RawSettings, Settings, SharedState, State};
    use tower::ServiceExt;
    let Ok(database) = std::env::var("DCL_TEST_CONTROL_DATABASE") else {
        return;
    };
    let options: sqlx::postgres::PgConnectOptions = std::env::var("CATALYST_TEST_DATABASE_URL")
        .unwrap()
        .parse()
        .unwrap();
    let pool = sqlx::PgPool::connect_with(options.database(&database))
        .await
        .unwrap();
    let action = std::env::var("DCL_TEST_CONTROL_ACTION").unwrap();
    assert!(["pause", "resume"].contains(&action.as_str()));
    let temp = std::env::temp_dir().join(format!("api-only-sync-control-{}", uuid::Uuid::new_v4()));
    let storage = Arc::new(Storage::from_config(&temp).await.unwrap());
    let content = Arc::new(catalyst::content::ContentState::new(
        pool.clone(),
        catalyst::content::Settings::for_tests(),
        storage,
    ));
    let address = "0x00000000000000000000000000000000000000aa";
    let settings = Settings::parse(RawSettings {
        session_secret: Some("operator-test-secret-at-least-thirty-two-bytes".into()),
        admin_addresses: address.into(),
        session_ttl_secs: 0,
        cookie_insecure: true,
        eth_network: "mainnet".into(),
        writes_enabled: false,
    });
    let cookie = format!(
        "cat_admin={}",
        admin::session::mint(&settings, address).unwrap()
    );
    let jobs = Arc::new(catalyst::jobs::Jobs::new().with_fleet_jobs(false));
    let state = SharedState::from(State::new(
        pool.clone(),
        settings,
        content,
        jobs.clone(),
        None,
    ));
    let response = admin::router(state)
        .oneshot(
            Request::post(format!("/admin/api/content/sync/{action}"))
                .header("Host", "ops.example.org")
                .header("Cookie", cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(body["body"]["workerConfiguredLocally"], false);
    assert_eq!(body["body"]["queued"], true);
    jobs.shutdown(Duration::from_secs(1)).await;
    pool.close().await;
    let _ = std::fs::remove_dir_all(temp);
}
