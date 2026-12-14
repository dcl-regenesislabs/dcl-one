//! The gatekeeper's moderator list over social's dapps flags, wired as `serve` wires them.

use std::sync::Arc;

use axum::Json;
use axum::routing::get;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::comms::gatekeeper::{CommsState, Settings as GatekeeperSettings};
use crate::content::{ContentState, Settings as ContentSettings};
use crate::http::Outbound;
use crate::shared::identity::Address;
use crate::storage::Storage;

const ENV_WALLET: &str = "0x00000000000000000000000000000000000000e1";
const FLAG_WALLET: &str = "0x00000000000000000000000000000000000000f1";

/// A fresh database holds no dapps document, so the env list applies; the
/// first successful refresh replaces it with the flag's list and sets the
/// refresh gauge.
#[tokio::test]
async fn the_env_list_applies_until_the_first_dapps_document_then_the_flag_decides() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!(
        "catalyst-platform-moderators-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());

    let served: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({
        "flags": { "dapps-platform_user_moderators": true },
        "variants": { "dapps-platform_user_moderators": {
            "name": "list", "enabled": true,
            "payload": { "type": "string", "value": FLAG_WALLET }
        } }
    })));
    let reply = served.clone();
    let stub = axum::Router::new().route(
        "/dapps.json",
        get(move || {
            let reply = reply.clone();
            async move { Json(reply.lock().clone()) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });

    let content = Arc::new(ContentState::new(
        pool.clone(),
        ContentSettings::for_tests(),
        storage.clone(),
    ));
    let mut api_settings =
        crate::explore::api::Settings::for_tests(crate::explore::api::Sources::defaults());
    api_settings.mirrors_enabled = false;
    api_settings.ab_cdn_enabled = false;
    api_settings.ab_cdn_cache_dir = dir.join("ab-cdn");
    let api =
        crate::explore::api::State::new(api_settings, pool.clone(), Outbound::for_tests(), content)
            .await
            .unwrap();

    let mut follower_settings = crate::social::communities::Settings::for_tests();
    follower_settings.features.base_url.clear();
    let follower = Arc::new(crate::social::communities::State::new(
        pool.clone(),
        storage.clone(),
        follower_settings,
        None,
        &Outbound::for_tests(),
        crate::social::communities::State::explore_for_tests(&pool),
    ));
    follower.load_flags().await.unwrap();
    let mut settings = crate::social::communities::Settings::for_tests();
    settings.features.base_url = format!("http://{addr}");
    let communities = Arc::new(crate::social::communities::State::new(
        pool.clone(),
        storage,
        settings,
        None,
        &Outbound::for_tests(),
        crate::social::communities::State::explore_for_tests(&pool),
    ));
    let gatekeeper = CommsState::new(
        pool.clone(),
        Outbound::for_tests(),
        GatekeeperSettings {
            moderator_addresses: vec![Address::parse(ENV_WALLET).unwrap()],
            ..GatekeeperSettings::for_tests()
        },
        None,
        None,
        Arc::new(crate::worlds::policy::Policy::new(
            pool.clone(),
            crate::worlds::policy::PersonalWorldsPolicy::disabled(),
            None,
        )),
        Arc::new(crate::worlds::rooms::SceneResolver::new(pool.clone())),
        Arc::new(crate::comms::presence::Presence::new()),
        Arc::new(crate::comms::interfaces::test_support::StubDirectory::default()),
    );
    let listed = |gatekeeper: &CommsState| -> Vec<String> {
        gatekeeper
            .platform_moderators()
            .iter()
            .map(|a| a.as_str().to_string())
            .collect()
    };

    communities.load_flags().await.unwrap();
    assert!(communities.flags_configured());
    gatekeeper.set_platform_moderator_flags(communities.flags.clone());
    assert_eq!(
        listed(&gatekeeper),
        [ENV_WALLET],
        "a fresh database: the env list"
    );

    let recorder = crate::comms::metrics::prometheus_builder()
        .unwrap()
        .build_recorder();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    communities.refresh_flags(&api).await.unwrap();
    assert_eq!(
        listed(&gatekeeper),
        [FLAG_WALLET],
        "the fetched flag decides"
    );
    assert!(
        recorder
            .handle()
            .render()
            .contains("social_dapps_flags_last_refresh_timestamp_seconds"),
        "a successful refresh sets the gauge"
    );

    *served.lock() = json!({
        "flags": { "dapps-platform_user_moderators": true },
        "variants": { "dapps-platform_user_moderators": {
            "name": "list", "enabled": true,
            "payload": { "type": "string", "value": ENV_WALLET }
        } }
    });
    communities.refresh_flags(&api).await.unwrap();
    assert_eq!(listed(&gatekeeper), [ENV_WALLET], "a later refresh applies");

    let jobs = crate::jobs::Jobs::new();
    follower.spawn_flags_jobs_every(
        &jobs,
        api.clone(),
        std::time::Duration::from_secs(60),
        std::time::Duration::from_millis(20),
    );
    assert!(
        !jobs
            .report()
            .iter()
            .any(|job| job.name == "social-dapps-flags")
    );
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        while !follower.feature_enabled("platform_user_moderators") {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the reader should follow the published document");
    jobs.shutdown(std::time::Duration::from_secs(1)).await;
    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two processes over one database: the leased fetch runs in one of them, so
/// the flags service gets one request per interval, and the other follows the
/// stored document through its reload.
#[tokio::test]
async fn two_processes_fetch_the_dapps_document_once_per_interval_and_both_hold_it() {
    use std::time::{Duration, Instant};

    use crate::jobs::{JobState, Jobs, LeaseSettings};

    let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
        return;
    };
    let dir = std::env::temp_dir().join(format!(
        "catalyst-dapps-flags-fleet-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    let fetches = Arc::new(Mutex::new(Vec::new()));
    let counted = fetches.clone();
    let stub = axum::Router::new().route(
        "/dapps.json",
        get(move || {
            counted.lock().push(Instant::now());
            async move {
                Json(json!({
                    "flags": { "dapps-platform_user_moderators": true },
                    "variants": {}
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, stub).await.unwrap() });

    let content = Arc::new(ContentState::new(
        pool.clone(),
        ContentSettings::for_tests(),
        storage.clone(),
    ));
    let mut api_settings =
        crate::explore::api::Settings::for_tests(crate::explore::api::Sources::defaults());
    api_settings.mirrors_enabled = false;
    api_settings.ab_cdn_enabled = false;
    api_settings.ab_cdn_cache_dir = dir.join("ab-cdn");
    let api =
        crate::explore::api::State::new(api_settings, pool.clone(), Outbound::for_tests(), content)
            .await
            .unwrap();

    let leases = LeaseSettings {
        namespace: format!("test-{}", uuid::Uuid::new_v4().simple()),
        poll: Duration::from_millis(100),
        // Beyond the test: no lease statement times out on a loaded runner.
        keepalive: Duration::from_secs(300),
    };
    const FETCH_EVERY: Duration = Duration::from_millis(400);
    let mut processes = Vec::new();
    for _ in 0..2 {
        let mut settings = crate::social::communities::Settings::for_tests();
        settings.features.base_url = format!("http://{addr}");
        let communities = Arc::new(crate::social::communities::State::new(
            pool.clone(),
            storage.clone(),
            settings,
            None,
            &Outbound::for_tests(),
            crate::social::communities::State::explore_for_tests(&pool),
        ));
        communities.load_flags().await.unwrap();
        assert!(!communities.flags.is_sourced(), "no document is stored yet");
        processes.push((communities, Jobs::with_leases(pool.clone(), leases.clone())));
    }
    // Both processes have read the empty store before either fetcher can fill it.
    for (communities, jobs) in &processes {
        communities.spawn_flags_jobs_every(
            jobs,
            api.clone(),
            FETCH_EVERY,
            Duration::from_millis(100),
        );
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while fetches.lock().is_empty() || processes.iter().any(|(c, _)| !c.flags.is_sourced()) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "both processes hold the fetched document"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    for (communities, _) in &processes {
        assert!(
            communities
                .flags
                .enabled("dapps", "platform_user_moderators")
        );
    }
    // Wait for completed passes, whose duration includes database and HTTP work.
    // A loaded runner can spend longer than FETCH_EVERY in a single pass.
    while !processes.iter().any(|(_, jobs)| {
        jobs.report().iter().any(|job| {
            job.name == "social-dapps-flags" && job.passes >= 3 && job.last_error.is_none()
        })
    }) || !processes.iter().any(|(_, jobs)| {
        jobs.report()
            .iter()
            .any(|job| job.name == "social-dapps-flags" && job.state == JobState::Standby)
    }) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "one fetcher completed three passes"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let times = fetches.lock();
        assert!(times.len() >= 3);
        assert!(
            times
                .windows(2)
                .all(|pair| pair[1].duration_since(pair[0]) >= FETCH_EVERY),
            "consecutive upstream requests must respect the fetch interval"
        );
    }
    let standing_by = processes
        .iter()
        .filter(|(_, jobs)| {
            jobs.report().iter().any(|job| {
                job.name == "social-dapps-flags"
                    && job.state == JobState::Standby
                    && job.passes == 0
            })
        })
        .count();
    assert_eq!(standing_by, 1, "one process fetches, the other stands by");

    // The holder stops; the other process takes the lease and fetches at once
    // rather than a whole interval later.
    let holder = processes
        .iter()
        .position(|(_, jobs)| {
            jobs.report()
                .iter()
                .any(|job| job.name == "social-dapps-flags" && job.state != JobState::Standby)
        })
        .unwrap();
    let (_, stopped) = processes.remove(holder);
    stopped.shutdown(Duration::from_secs(5)).await;
    drop(stopped);
    let (communities, jobs) = processes.pop().unwrap();
    jobs.shutdown(Duration::from_secs(5)).await;
    let jobs = Jobs::with_leases(pool.clone(), leases.clone());
    let before = fetches.lock().len();
    communities.spawn_flags_jobs_every(
        &jobs,
        api.clone(),
        Duration::from_secs(3600),
        Duration::from_secs(3600),
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while fetches.lock().len() == before {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the process that takes the lease fetches without waiting an interval"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let processes = [(communities, jobs)];

    for (_, jobs) in &processes {
        jobs.shutdown(Duration::from_secs(5)).await;
    }
    server.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
