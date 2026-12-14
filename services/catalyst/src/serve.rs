//! `catalyst serve`: builds every domain's state and router and runs the HTTP server.
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;

use crate::config::Config;
use crate::content::sync::{SyncSettings, worker};
use crate::social::{badges, communities};
use crate::{
    builder, camera_reel, comms, content, db, explore, http, jobs, land_authz, ops, presence,
    price, shop, storage, worlds,
};

#[path = "serve_adapters.rs"]
mod adapters;
#[path = "serve_authority.rs"]
mod authority;
#[path = "serve_health.rs"]
mod health;
#[path = "serve_lifecycle.rs"]
mod lifecycle;
#[path = "serve_routes.rs"]
mod routes;
#[path = "serve_settings.rs"]
mod settings;
#[path = "serve_states.rs"]
mod states;

#[cfg(test)]
use lifecycle::register_metrics;
pub(crate) use lifecycle::shutdown_signal;
use lifecycle::{install_metrics, run_http};
#[cfg(test)]
pub(crate) use routes::live_presence_routes;
#[cfg(test)]
use routes::registry_profiles;
#[cfg(test)]
use routes::shop_routes;
use routes::{Routes, build_routes};
use settings::*;
use states::*;

#[cfg(test)]
mod worlds_comms_tests {
    use super::worlds_comms_online;
    use crate::shared::livekit::LiveKit;

    fn livekit(configured: bool, client_url: &str) -> LiveKit {
        LiveKit {
            api_key: "key".into(),
            api_secret: "secret".into(),
            client_url: client_url.into(),
            api_url: "https://livekit.example.org".into(),
            configured,
        }
    }

    #[test]
    fn worlds_comms_need_real_credentials_and_a_signaling_url() {
        assert!(worlds_comms_online(&livekit(
            true,
            "wss://livekit.example.org"
        )));
        assert!(
            !worlds_comms_online(&livekit(false, "wss://livekit.example.org")),
            "dev credentials"
        );
        assert!(!worlds_comms_online(&livekit(true, "")), "no signaling URL");
    }
}

#[cfg(test)]
mod webhook_startup_tests {
    #[tokio::test]
    async fn serve_refuses_an_unknown_live_reader_before_database_connection() {
        // Serve installs process-global tracing and metrics. Isolate its real
        // startup path from the other tests' registries.
        const CHILD: &str = "CATALYST_WEBHOOK_STARTUP_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "serve::webhook_startup_tests::serve_refuses_an_unknown_live_reader_before_database_connection",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let bind = listener.local_addr().unwrap().to_string();
        drop(listener);
        let config = crate::config::Config::parse_env_for_tests([
            ("DATABASE_URL", "not-a-postgres-url"),
            ("SERVE_STANDALONE", "true"),
            ("SERVE_METRICS_BIND", bind.as_str()),
            ("LIVEKIT_API_KEY", "APItest"),
            ("LIVEKIT_API_SECRET", "test-secret"),
            ("SOCIAL_WRITES_ENABLED", "true"),
        ])
        .unwrap();
        let error = format!("{:#}", super::serve(config).await.unwrap_err());
        assert!(
            error.contains("LIVEKIT_LIVE_PARTICIPANTS_API_URL"),
            "{error}"
        );
        assert!(!error.contains("DATABASE_URL"), "{error}");
    }
}

#[cfg(test)]
mod metrics_tests {
    #[tokio::test]
    async fn serve_exporter_scrapes_and_rejects_duplicate_startup() {
        // A process-global recorder needs a dedicated child process, so this
        // fixture cannot alter the recorder observed by other root tests.
        const CHILD: &str = "CATALYST_SERVE_METRICS_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "serve::metrics_tests::serve_exporter_scrapes_and_rejects_duplicate_startup",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let bind = reserved.local_addr().unwrap();
        drop(reserved);
        super::install_metrics(&bind.to_string()).unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        let response = client
            .get(format!("http://{bind}/metrics"))
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        let rendered = response.text().await.unwrap();
        for sample in ["comms_nats_connected 0", "comms_cluster_work_running 0"] {
            assert!(rendered.contains(sample), "missing {sample}: {rendered}");
        }
        for path in ["/", "/metrics/", "/social-rpc/metrics", "/custom"] {
            let response = client
                .get(format!("http://{bind}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(
            client
                .post(format!("http://{bind}/metrics"))
                .send()
                .await
                .unwrap()
                .status(),
            reqwest::StatusCode::METHOD_NOT_ALLOWED
        );
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let failed_bind = reserved.local_addr().unwrap();
        drop(reserved);
        assert!(super::install_metrics(&failed_bind.to_string()).is_err());
        // Duplicate rejection releases its unspawned HTTP listener. Dependency
        // upkeep lasts until this isolated child's runtime exits; no retry is supported.
        let _reused = std::net::TcpListener::bind(failed_bind).unwrap();
    }

    #[test]
    fn serve_registers_health_and_work_before_events() {
        let recorder = crate::comms::metrics::prometheus_builder()
            .unwrap()
            .build_recorder();
        let handle = recorder.handle();
        dcl_metrics::with_local_recorder(&recorder, super::register_metrics);
        let rendered = handle.render();
        for sample in [
            "comms_nats_connected 0",
            "comms_cluster_events_received_total 0",
            "comms_cluster_work_running 0",
            "comms_cluster_work_queued 0",
            "comms_cluster_work_rejected_total{reason=\"wallet_full\"} 0",
            "worlds_allowance_read_failures_total 0",
            "worlds_access_log_rows_dropped_total{reason=\"queue_closed\"} 0",
            "worlds_access_log_rows_dropped_total{reason=\"insert_error\"} 0",
            "dcl_content_server_sync_state 0",
        ] {
            assert!(rendered.contains(sample), "missing {sample}: {rendered}");
        }
    }
}

pub async fn serve(mut config: Config) -> anyhow::Result<()> {
    config.validate_serve_messaging()?;
    config.node.init_tracing();
    install_metrics(&config.node.serve_metrics_bind)?;
    shop::market::lambdas_metrics::record_build_info(&config.commit_hash().unwrap_or_default());
    tracing::info!("{}", catalyst_config::posture::startup_line(&config));
    if let Some(line) = catalyst_config::posture::subgraph_fallbacks_line(&config) {
        tracing::info!("{line}");
    }
    if let Ok(Some(warning)) = catalyst_config::posture::worlds_names_reader(&config) {
        tracing::warn!("{warning}");
    }
    if let Some(warning) = catalyst_config::posture::unchecked_profile_items(&config) {
        tracing::warn!("{warning}");
    }
    config.resolve_secret_files()?;
    let comms_settings = comms_settings(&config)?;
    config.content.eth_rpc_url()?;
    let sync_settings = SyncSettings::from_config(&config)?;
    let pool = db::connect_pool(
        &config.node.database_url,
        &db::PoolSettings {
            max_connections: config.node.pg_pool_size,
            ..Default::default()
        },
    )
    .await
    .context("connecting to DATABASE_URL")?;
    if db::sessions_read_only(&pool)
        .await
        .context("reading whether DATABASE_URL is writable")?
    {
        anyhow::bail!(
            "DATABASE_URL opens read-only sessions (transaction_read_only = on: a standby, or \
             default_transaction_read_only set): serve writes blob pins, job leases and other \
             rows, so it needs a writable primary"
        );
    }
    db::bootstrap(&pool).await?;
    crate::settings::warn_over_pg_budget(&config, &pool, config.node.serve_pg_connections()).await;
    let self_hosts = content::own_hosts(&config);
    let market_settings = crate::settings::market_settings(&config, &self_hosts)?;
    worlds::rooms::ensure_world_scene_ban_release(&pool).await?;
    worlds::rooms::ensure_scene_admin_place_release(&pool).await?;
    worlds::rooms::ensure_genesis_scene_ban_release(&pool).await?;
    if config.writes.social_writes_enabled {
        comms::gatekeeper::streaming::backfill_admin_place_keys(&pool).await?;
    }

    let storage = Arc::new(crate::settings::open_node_storage(&config.node.storage, &pool).await?);
    if let Some(badges) = crate::config::Config::non_empty(&config.social.badges_assets_dir) {
        crate::settings::refuse_tree_overlap(
            storage.layout(),
            "BADGES_ASSETS_DIR",
            std::path::Path::new(&badges),
        )?;
    }
    if crate::settings::report_evidence_is_public(
        storage.layout(),
        config.writes.social_writes_enabled,
    ) {
        tracing::warn!(
            "STORAGE_REPORT_EVIDENCE_DIR is unset: player-report evidence is stored in the \
             content tree, which /contents serves to anyone with its hash"
        );
    }

    // ONE SyncStatus: the orchestrator writes it, /about and /status read it.
    let sync_status = Arc::new(content::SyncStatus::default());
    let content = Arc::new(content::ContentState::with_sync(
        pool.clone(),
        content::Settings::from_config(&config),
        storage.clone(),
        sync_status.clone(),
    ));
    let statistics_settings = comms::stats::http::Settings {
        commit_hash: Some(config.commit_hash().unwrap_or_default()),
        content_url: stats_content_url(
            config.node.content_url.as_deref(),
            &content.settings.content_public_url,
        ),
    };

    // ONE outbound client: every mirror and upstream reader goes through the
    // guard; peer sync (`content::sync::sync_http_client`) and the RPC
    // validator have their own.
    let http_client = http::Outbound::new(http::HttpClientCfg::serve(
        config.content.connections_max_idle,
    ))
    .context("building the HTTP client")?;

    // Before any limiter that reads the process-wide count is built. The
    // content and worlds settings read the count from `config` instead.
    crate::shared::fleet_share::set_api_processes(config.node.fleet_api_processes);
    if config.node.fleet_api_processes > 1 {
        tracing::info!(
            processes = config.node.fleet_api_processes,
            "FLEET_API_PROCESSES: per-identity limits kept in process memory are divided by it"
        );
    }

    // Fleet-wide jobs run in one process at a time through leases in the
    // database. An API replica can opt into the durable Comms cleanup leases.
    if !config.node.job_leases_enabled {
        tracing::info!("JOB_LEASES_ENABLED=false: fleet jobs run unconditionally in this process");
    }
    if config.node.fleet_jobs_standby {
        tracing::info!(
            comms_cleanup_standby = config.node.comms_cleanup_standby,
            "FLEET_JOBS_STANDBY=true: this API replica contends for every fleet job lease and runs the jobs it holds"
        );
    } else if !config.node.fleet_jobs_enabled {
        tracing::info!(
            comms_cleanup_standby = config.node.comms_cleanup_standby,
            "general fleet jobs stand down on this API replica"
        );
    }
    let jobs = crate::settings::jobs_from_config(&config, &pool, config.node.runs_fleet_jobs())?
        .with_standby_jobs(comms::gatekeeper::standby_cleanup_jobs(
            config.node.comms_cleanup_standby,
        ));
    let jobs = Arc::new(jobs);
    ops::admin::fleet_jobs::spawn(&jobs, pool.clone());
    content::operator_control::spawn_cache_refresh(&jobs, content.clone());
    // Every process mirrors the sync leader's state from the database into its
    // own SyncStatus; the leader (the process holding the `sync` lease) writes it.
    content::sync::status_mirror::spawn_mirror(&jobs, pool.clone(), sync_status.clone());

    // The snapshot generator: the time-windowed files /snapshots lists, so
    // another catalyst can name this node in its SYNC_SOURCE. With the sync
    // worker attached it waits for Syncing; SNAPSHOT_GENERATION_INTERVAL_HOURS=0
    // turns the local worker off; fleet regeneration requests can still be queued.
    let snapshot_gen = content::snapshot_gen::Settings::from_hours(
        config.content.snapshot_generation_interval_hours,
    )
    .map(|settings| {
        content::snapshot_gen::SnapshotGenerator::new(
            content.clone(),
            sync_settings.is_some(),
            settings,
        )
    });
    match &snapshot_gen {
        Some(generator) => generator.spawn_job(&jobs),
        None => tracing::info!(
            "SNAPSHOT_GENERATION_INTERVAL_HOURS=0: no snapshot generation; /snapshots serves what content.snapshots holds"
        ),
    }

    // The explore, explorer-boot, worlds and marketplace domains: every one
    // over the same pool, client and storage; each mirror runs only when its
    // upstream is configured, and every upstream is checked at startup to be
    // a public endpoint that is not this node.
    let local_urls: Vec<String> = [
        config.node.public_url.clone(),
        config.node.content_url.clone(),
        Some(format!("http://{}", config.node.bind_addr())),
    ]
    .into_iter()
    .flatten()
    .collect();
    let local: Vec<&str> = local_urls.iter().map(String::as_str).collect();

    // ONE EIP-1654 validator (contract-wallet signatures): explore, the
    // social routes and the social socket share it. Each check that reaches
    // the RPC spends the client source's budget (`shared::eip1654_budget`,
    // whose layer `serve_routes::build_routes` adds).
    let eip1654: Option<Arc<dyn crate::auth::eip1654::Eip1654Validator>> = config
        .content
        .eth_rpc_url()?
        .map(|url| {
            // The shared client's settings without redirects: one would hand the check
            // to another node.
            let client = http::HttpClientCfg {
                max_redirects: None,
                ..http::HttpClientCfg::serve(config.content.connections_max_idle)
            }
            .build()
            .context("building the EIP-1654 RPC client")?;
            anyhow::Ok(crate::shared::eip1654_budget::cached_budgeted_validator(
                url, client,
            ))
        })
        .transpose()?;

    // The content validator of the local write path (src/content/validator):
    // the old catalyrst-validator rules over the ONE store and client, the
    // shared EIP-1654 validator and the chain access checks over ETH_RPC_URL
    // and RPC_ENDPOINT_POLYGON.
    let validator_settings = content::validator::Settings::parse(
        config.validator.ignore_blockchain_access_checks,
        config.writes.content_writes(),
        config.validator.additional_decentraland_address.as_deref(),
        &config.node.eth_network,
        config.content.eth_rpc_url()?,
        config.economy.rpc_endpoint_polygon.as_deref(),
    )
    .context("content validator configuration")?;
    // Sync and the read-through validate every entity a peer serves.
    let judges_peer_entities = sync_settings.is_some() || config.content.read_through_enabled;
    if judges_peer_entities {
        validator_settings
            .require_chain_for_peer_entities()
            .context("content validator configuration")?;
    }
    let content_validator = Arc::new(content::validator::Sources::new(
        storage.clone(),
        http_client.clone(),
        eip1654.clone(),
        validator_settings,
    ));
    if (config.writes.content_writes() || judges_peer_entities)
        && !config.validator.ignore_blockchain_access_checks
    {
        content_validator
            .verify_chain_ids()
            .await
            .context("deploy access check RPCs")?;
    }

    // READ_THROUGH_ENABLED: a local miss (entities, content files, profiles) is
    // filled from SYNC_SOURCE, verified and stored as a synced deployment; a
    // world not held is mirrored on first read when the worlds mirror is on.
    let sync_http =
        content::sync::sync_http_client(&config).context("building the sync HTTP client")?;
    let read_through = content::read_through::ReadThrough::from_config(
        &config,
        &local_urls,
        pool.clone(),
        storage.clone(),
        sync_http.clone(),
        content_validator.clone(),
    )?
    .map(Arc::new);
    if let Some(read_through) = &read_through {
        content.attach_read_through(read_through.clone());
    }
    let source =
        |enabled: bool, url: &str, var: &str| -> anyhow::Result<Option<explore::MirrorSource>> {
            Ok(if enabled {
                Some(explore::MirrorSource::checked(url, &local).context(var.to_string())?)
            } else {
                None
            })
        };
    if config.explore.events_mirror_adopt && config.explore.events_mirror_upstream {
        anyhow::bail!(
            "EVENTS_MIRROR_ADOPT adopts the mirrored events once the mirror is off: unset EVENTS_MIRROR_UPSTREAM first"
        );
    }
    let configured_public_base =
        explore::Settings::configured_public_base_for(config.node.public_url.as_deref());
    if config
        .node
        .public_url
        .as_deref()
        .is_none_or(|u| u.trim().is_empty())
    {
        tracing::warn!(
            own_url = %config.node.own_url(),
            "PUBLIC_URL is unset. Place report uploads and default links for profiles, maps, LAND, notification icons and Credits email images use the bind address, which remote clients may not reach"
        );
    } else if configured_public_base.is_none() {
        tracing::warn!(
            "PUBLIC_URL is invalid. Events avatar redirects will use the request host without a path prefix"
        );
    }
    // An `Err` is the mirror refusal `serve_preflight` already returned, as with `worlds_names_reader`.
    if let Ok(Some(warning)) = catalyst_config::posture::unscored_votes(&config) {
        tracing::warn!("{warning}");
    }
    if let Some(warning) = catalyst_config::posture::unmirrored_world_manifest(&config) {
        tracing::warn!("{warning}");
    }
    let explore_settings = explore::Settings {
        content_public_url: content.settings.content_public_url.clone(),
        asset_rewrite_base: explore::Settings::asset_rewrite_base_for(
            config.node.public_url.as_deref(),
        ),
        configured_public_base,
        events_admin_token: config.explore.catalyrst_events_admin_token.clone(),
        events_slack_webhook: config.explore.events_slack_webhook.clone(),
        events_upcoming_summaries_enabled: config.explore.events_upcoming_summaries_enabled,
        places_upstream: source(
            config.explore.places_mirror_upstream,
            &config.explore.places_upstream_url,
            "PLACES_UPSTREAM_URL",
        )?,
        places_interval: Duration::from_secs(config.explore.places_mirror_interval_secs.max(1)),
        worlds_upstream: source(
            config.explore.worlds_mirror_upstream,
            &config.explore.worlds_upstream_url,
            "WORLDS_UPSTREAM_URL",
        )?,
        worlds_interval: Duration::from_secs(config.explore.worlds_mirror_interval_secs.max(1)),
        events_upstream: source(
            config.explore.events_mirror_upstream,
            &config.explore.events_upstream_url,
            "EVENTS_UPSTREAM_URL",
        )?,
        events_interval: Duration::from_secs(config.explore.events_mirror_interval_secs.max(1)),
        events_adopt: config.explore.events_mirror_adopt,
        places_derive: Some(explore::places::derive::DeriveScope::resolve(
            config.explore.places_derive_from_content,
            config.explore.places_mirror_upstream,
        )),
        places_derive_interval: Duration::from_secs(
            config.explore.places_derive_interval_secs.max(5),
        ),
        user_writes_enabled: config.writes.data_writes_enabled,
        operator_writes_enabled: config.ops.ops_writes_enabled,
        places_admin_token: config.explore.places_admin_auth_token.clone(),
        data_team_token: config.explore.data_team_auth_token.clone(),
        places_admin_addresses: config
            .explore
            .places_admin_addresses
            .iter()
            .map(|a| a.trim().to_lowercase())
            .filter(|a| !a.is_empty())
            .collect(),
        places_base_url: config.explore.places_base_url.trim().to_string(),
        places_moderation_webhook: config.explore.places_moderation_webhook.clone(),
        places_ingestion_webhook: config.explore.places_ingestion_webhook.clone(),
        snapshot_score_url: Some(config.explore.snapshot_score_url.trim().to_string())
            .filter(|u| !u.is_empty()),
        events_base_url: config
            .explore
            .events_base_url
            .trim_end_matches('/')
            .to_string(),
        jump_in_site_url: config
            .explore
            .jump_in_site_url
            .trim()
            .trim_end_matches('/')
            .to_string(),
        events_asset_base_url: explore::Settings::events_asset_base_for(&config.node.own_url()),
        public_url: config.node.own_url().trim_end_matches('/').to_string(),
        trusted_proxy_cidrs: config.node.http_trusted_proxy_cidrs.clone(),
        realm_name: config
            .node
            .realm_name
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .unwrap_or("main")
            .to_string(),
    };
    let explore_cors = explore::cors::Policy::upstream_with(&config.explore.explore_cors_origins)
        .map_err(|e| anyhow::anyhow!("EXPLORE_CORS_ORIGINS: {e}"))?;
    let explore = Arc::new(
        explore::ExploreState::new(pool.clone(), explore_settings, eip1654.clone())
            .with_storage(storage.clone())
            .with_outbound(http_client.clone())
            .with_read_through(read_through.clone())
            .with_cors(explore_cors),
    );
    explore.spawn_jobs(&jobs, http_client.clone());

    // The explorer-api readers and mirrors, the asset-bundle CDN read-through
    // cache (`/ab-cdn`, the old catalyrst-ab-cdn serving half) and the map
    // metadata routes (the old catalyrst-map JSON documents).
    let api_sources = explore::api::Sources::from_config(&config);
    let mut api_settings = explore::api::Settings::from_config(&config, api_sources);
    api_settings.ab_cdn_enabled = config.ab_cdn.ab_cdn_enabled;
    if let Some(u) = Config::non_empty(&config.ab_cdn.map_image_base_url) {
        api_settings.map_image_base_url = u.trim_end_matches('/').to_string();
    }
    api_settings.map_external_base_url = Config::non_empty(&config.ab_cdn.map_external_base_url)
        .map(|u| u.trim_end_matches('/').to_string());
    api_settings.satellite_upstream =
        Config::non_empty(&config.explore.satellite_mirror_upstream_url)
            .map(|u| u.trim_end_matches('/').to_string());
    api_settings.satellite_interval =
        Duration::from_secs(config.explore.satellite_mirror_interval_secs.max(60));
    api_settings.satellite_allow_private = config.explore.satellite_mirror_allow_private_upstream;
    api_settings.satellite_source_budget_bytes =
        config.explore.satellite_source_budget_mb.max(1) << 20;
    api_settings.satellite_output_entries = config.explore.satellite_output_entries.max(1);
    let loopback = explore::api::loopback_upstreams()?;
    api_settings.loopback_upstreams = loopback;
    if loopback {
        tracing::warn!(
            "{}: explorer-API upstreams may be loopback addresses (test build)",
            explore::api::LOOPBACK_UPSTREAMS_ENV
        );
    }
    let explorer_api = explore::api::State::new(
        api_settings,
        pool.clone(),
        explore::api::loopback_outbound(http_client.clone(), loopback),
        content.clone(),
    )
    .await
    .context("starting the explorer-api readers and mirrors")?;
    explorer_api.attach_eip1654(eip1654.clone());
    // An island's /about advertises its own minimap once the grid it draws is loaded.
    let grid = Arc::downgrade(&explorer_api);
    content.attach_parcel_grid(Arc::new(move || {
        grid.upgrade().is_some_and(|api| api.map.is_ready())
    }));

    // The /about comms block (the old COMMS_WS_CONNECTOR_URL/COMMS_STATS_URL
    // probes): archipelago's core status as a module call, advertised when
    // COMMS_FIXED_ADAPTER is set.
    let about_comms = content::about_comms::Settings::resolve(content::about_comms::RawSettings {
        protocol: &config.about_comms.comms_protocol,
        fixed_adapter: config.explore.comms_fixed_adapter.as_deref(),
        version: config.about_comms.comms_version.as_deref(),
        commit_hash: config.about_comms.comms_commit_hash.as_deref(),
        max_users: config.about_comms.max_users,
        offline_when_unreachable: config.about_comms.comms_offline_when_unreachable,
        v4_control_url: config.about_comms.comms_v4_control_url.as_deref(),
        v4_control_audience: config.about_comms.comms_v4_control_audience.as_deref(),
        v4_pulse_native_endpoint: config.about_comms.comms_v4_pulse_native_endpoint.as_deref(),
        v4_pulse_webtransport_url: config
            .about_comms
            .comms_v4_pulse_webtransport_url
            .as_deref(),
        v4_pulse_certificate_hash: config
            .about_comms
            .comms_v4_pulse_certificate_hash
            .as_deref(),
        v4_pulse_audience: config.about_comms.comms_v4_pulse_audience.as_deref(),
        v4_island_refresh_url: config.about_comms.comms_v4_island_refresh_url.as_deref(),
    });
    // Built before worlds so both /about routes share one SFU probe.
    let about_comms =
        about_comms.map(|settings| Arc::new(content::about_comms::AboutCommsState::new(settings)));

    let mut worlds_settings = worlds::Settings::from_config(&config)
        .with_global_scenes_urn(config.worlds_content.global_scenes_urn.as_deref());
    worlds_settings.realm_name_strip_ens = config.worlds_content.worlds_realm_name_strip_ens;
    worlds_settings.map_estate_view_url = config.map_urls().estate_view;
    worlds_settings.livekit_client_url = comms_settings.livekit.client_url.clone();
    worlds_settings.comms_online = worlds_comms_online(&comms_settings.livekit);
    if let Some(about) = &about_comms {
        worlds_settings.sfu = about.sfu.clone();
    }
    // Worlds' visitors use this node's content unless CONTENT_URL points elsewhere.
    if Config::non_empty(&config.node.content_url).is_none() {
        worlds_settings.content_readiness =
            worlds::about::ContentReadiness::local(sync_status.clone());
    }
    let worlds_mirror = worlds::MirrorSettings::from_config(&config, &local_urls)?;
    // The live world presence: ONE map the gatekeeper's LiveKit webhook
    // feeds, read by its world mints, its own routes, worlds' status and the
    // presence archive.
    let live_presence = Arc::new(comms::presence::Presence::new());
    let worlds = Arc::new(
        worlds::WorldsState::new(
            pool.clone(),
            storage.clone(),
            worlds_settings,
            worlds_mirror,
            http_client.clone(),
        )
        .with_presence(live_presence.clone()),
    );
    worlds.spawn_jobs(&jobs);

    // The market half of the data plane (README, "Data sources"): the marketplace surface over the subgraph readers and the
    // collections/items mirrors, the LAND authorization index, the economy
    // relay, the MANA spot archive, the rentals store and the presence
    // archive, every one over the same pool, client and job lifecycle. The
    // local writes among them sit behind DATA_WRITES_ENABLED
    // (`shop::market::DataWrites`, the social switch's twin).
    shop::market::catalog::install_served_chains(&market_settings.market.indexes);
    let market = Arc::new(
        shop::market::MarketplaceState::new(
            pool.clone(),
            http_client.clone(),
            market_settings,
        )
        .with_eip1654(eip1654.clone())
        .with_read_through(read_through.clone())
        .with_denylist(storage.denylist().clone())
        .with_feature_flags(shop::market::features::Source {
            url: config.shop.shop_feature_flags_url.clone(),
            origin: if config.shop.shop_feature_flags_origin.is_empty() {
                // The service answers by Referer: an origin it cannot name asks for no site, and every flag reads off.
                match url::Url::parse(&config.shop.shop_base_url).map(|u| u.origin()) {
                    Ok(origin) if origin.is_tuple() => origin.ascii_serialization(),
                    _ => {
                        tracing::warn!(
                            shop_base_url = %config.shop.shop_base_url,
                            "SHOP_FEATURE_FLAGS_ORIGIN is empty and SHOP_BASE_URL names no origin: the dapps flags are asked for no site, so they read off"
                        );
                        String::new()
                    }
                }
            } else {
                config.shop.shop_feature_flags_origin.clone()
            },
            refresh: Duration::from_secs(config.shop.shop_feature_flags_refresh_secs),
        }),
    );
    market.spawn_api_jobs(&jobs);

    let land_settings = crate::settings::land_settings(&config)?;
    let land = Arc::new(land_authz::LandAuthzState::new(
        pool.clone(),
        http_client.clone(),
        land_settings,
    ));
    explore.places.set_land_authz(land.clone());
    explorer_api.attach_land_authz(land.clone());
    explorer_api.attach_land_market(Arc::new(adapters::ShopLandMarket(market.clone())));
    // Its jobs start once the tile grid's sources are attached, so the first
    // build does not record them as missing.
    explorer_api.spawn_jobs(&jobs);

    // The content server's local write path (src/content/{create_entity,
    // unpublish_scene,land_publish}): the write deployer over the ONE pool
    // and store with the validator above, the LAND index (the unpublish
    // route's parcel check), the shared EIP-1654 validator and the durable
    // operator denylist (content.denylist, loaded now and reloaded every
    // 60 s), behind CONTENT_WRITES_ENABLED. With CONTENT_FORWARD_UPSTREAM_URL
    // every local deploy is also queued for that catalyst and sent on by the
    // `content-forward` job (src/content/forward.rs).
    let content_forwarder = forwarder(
        "CONTENT_FORWARD_UPSTREAM_URL",
        config.writes.content_forward_upstream_url.as_deref(),
        content::forward::CONTENT_LANE,
        &config,
        &pool,
        &storage,
        &self_hosts,
        &jobs,
    )?;
    let deployer = content::write_deployer::WriteDeployer::new(
        pool.clone(),
        storage.clone(),
        eip1654.clone(),
        content_validator.clone(),
    )
    .with_land_authz(Some(land.clone()))
    .with_denylist(content.denylist.clone())
    .with_forwarder(content_forwarder);
    content.attach_writes(config.writes.content_writes(), Arc::new(deployer));
    // Locally published entities are handed to the asset-bundle function
    // (`abgen-conversion` job, src/abgen.rs) while ABGEN_LAMBDA_FUNCTION is set.
    crate::abgen::start(
        &config,
        &pool,
        &jobs,
        worlds.names.clone(),
        content.denylist.clone(),
        explorer_api.ab_cdn.published.clone(),
    )?;
    // Spool directories of POST /entities requests a crashed process left;
    // older than any live request, so a running replica's are never touched.
    {
        let spool_root = content.spool_root.clone();
        let stale_after = catalyst_storage::gc::orphan_age_floor(
            config.worlds.multipart_upload_timeout_ms,
            config.worlds.deployment_processing_timeout_ms,
        );
        tokio::spawn(async move {
            content::create_entity::reclaim_stale_spool(&spool_root, stale_after).await;
        });
    }
    spawn_staging_sweep(&jobs, storage.clone());
    spawn_rate_limit_sweep(&jobs, pool.clone());
    spawn_handoff_pin_sweep(&jobs, pool.clone());
    // Expired partial uploads (content::partial_deployments) are reclaimed
    // only where they can be made: a node taking local writes.
    if config.writes.content_writes() {
        content::partial_deployments::spawn(
            &jobs,
            pool.clone(),
            storage.clone(),
            content::partial_deployments::Limits::from_config(&config),
        );
    }
    let denylisted = content
        .load_denylist()
        .await
        .context("loading content.denylist")?;
    content.spawn_jobs(&jobs);
    // The remote moderation lists (DENYLIST_URLS; Decentraland's on a
    // mirror): the lists the node stored are loaded before the routes
    // serve, into the same projection. A URL with no stored list yet (the
    // node's first start with it) is fetched once here, for this process
    // only; the leased job stores it. A failure is logged, never fatal.
    let denylist_urls = config.content.denylist_urls()?;
    if !denylist_urls.is_empty() {
        let unstored = match content.load_remote_denylist(&denylist_urls).await {
            Ok((_, unstored)) => unstored,
            Err(error) => {
                tracing::warn!(%error, "stored remote denylists not loaded at boot; fetching them");
                denylist_urls.clone()
            }
        };
        let (remote, errors) = content
            .reload_remote_denylist(&http_client, &unstored)
            .await;
        for error in &errors {
            tracing::warn!(%error, "remote denylist fetch failed at boot");
        }
        tracing::info!(
            urls = denylist_urls.len(),
            remote,
            "remote denylists loaded"
        );
    }
    content.spawn_remote_denylist(&jobs, http_client.clone(), denylist_urls);
    let gateway_cap = content::create_entity::gateway_cap_warning(&content.settings);
    for warning in config
        .content
        .upload_limit_warnings()
        .into_iter()
        .chain(gateway_cap)
    {
        tracing::warn!("{warning}");
    }
    if config.writes.content_writes() {
        tracing::warn!(
            denylisted,
            "CONTENT_WRITES_ENABLED=true: this node is the authority for local deployments and unpublishes"
        );
    } else if config.writes.read_only {
        tracing::info!(
            denylisted,
            "READ_ONLY=true: POST /entities and DELETE /scenes/{{coord}} answer 404, whatever CONTENT_WRITES_ENABLED says"
        );
    } else {
        tracing::info!(
            denylisted,
            "CONTENT_WRITES_ENABLED=false: POST /entities and DELETE /scenes/{{coord}} answer 503"
        );
    }
    // The content history prune (src/content/history_prune.rs): behind
    // CONTENT_HISTORY_PRUNE_ENABLED; it logs once why it is not running.
    content::history_prune::spawn(
        &jobs,
        pool.clone(),
        storage.clone(),
        content::history_prune::PruneOptions::from_config(&config),
    );

    if config.shop.credits_trial_mode {
        shop::credits::trial::refuse_a_shared_key(
            config.shop.credits_revoker_key.as_deref(),
            config.economy.relayer_private_key.as_deref(),
        )?;
    }
    let economy_settings = shop::evm::Settings {
        min_sale_value_in_wei: config.economy.min_sale_value_in_wei.clone(),
        max_transactions_per_day: config.economy.max_transactions_per_day,
        max_relayed_transactions_per_day: config.economy.max_relayed_transactions_per_day,
        contract_addresses_url: Config::non_empty(&config.economy.contract_addresses_url),
        contract_addresses_chain_key: config.economy.contract_addresses_chain_key.clone(),
        collections_chain_id: config.economy.collections_chain_id,
        collections_fetch_interval: Duration::from_millis(
            config.economy.collections_fetch_interval_ms,
        ),
        polygon_rpc_url: Config::non_empty(&config.economy.rpc_endpoint_polygon),
        max_gas_price_allowed_in_wei: config.economy.max_gas_price_allowed_in_wei,
        trusted_proxy_cidrs: config.node.http_trusted_proxy_cidrs.clone(),
        rate_limit_max_requests: config.economy.rate_limit_max_requests,
        rate_limit_window: Duration::from_millis(config.economy.rate_limit_window_ms.get()),
        max_gas_limit: config.economy.max_gas_limit,
        relayer_max_fee_per_gas_wei: config.economy.relayer_max_fee_per_gas_wei,
        trial_mode: config.shop.credits_trial_mode,
        // The same list, parsed the same way, as the credits lane's (credits::Settings::parse).
        trial_buyers: config
            .shop
            .credits_trial_mode
            .then(|| {
                shop::credits::trial::TrialBuyers::parse(
                    config.shop.credits_trial_buyers.as_deref(),
                )
            })
            .transpose()?,
        trial_relay_all_wallets: config.shop.credits_trial_relay_all_wallets,
        oz_relayer_url: Config::non_empty(&config.economy.oz_relayer_url),
        oz_relayer_id: Config::non_empty(&config.economy.oz_relayer_id),
        oz_relayer_api_key: Config::non_empty(&config.economy.oz_relayer_api_key),
        oz_relayer_speed: config.economy.oz_relayer_speed.clone(),
        oz_max_status_checks: config.economy.oz_max_status_checks,
        oz_sleep_between_checks: Duration::from_millis(
            config.economy.oz_sleep_time_between_checks_ms,
        ),
        oz_accounts_first_wait: shop::evm::relayer::ACCOUNTS_FIRST_WAIT,
        meta_tx_broadcast_enabled: config.economy.meta_tx_broadcast_enabled,
        relayer_private_key: Config::non_empty(&config.economy.relayer_private_key),
        transactions_upstream_url: Config::non_empty(&config.economy.transactions_upstream_url),
        transactions_upstream_timeout: Duration::from_millis(
            config.economy.transactions_upstream_timeout_ms,
        ),
        admin_token: Config::non_empty(&config.economy.catalyrst_economy_admin_token),
        names_chain_id: config.economy.names_chain_id,
        eth_rpc_url: config.content.eth_rpc_url()?,
        names_signer_enabled: config.economy.names_signer_enabled,
        names_max_price_wei: Config::non_empty(&config.economy.names_max_price_wei)
            .map(|s| alloy_primitives::U256::from_str_radix(s.trim(), 10))
            .transpose()
            .context("NAMES_MAX_PRICE_WEI")?,
        receipt_poll_interval: Duration::from_millis(config.economy.receipt_poll_interval_ms),
        receipt_timeout: Duration::from_millis(config.economy.receipt_timeout_ms),
        broker_reconcile_interval: Duration::from_millis(
            config.economy.broker_reconcile_interval_ms,
        ),
        mana_usd_aggregator: Config::non_empty(&config.economy.mana_usd_aggregator_address)
            .map(|s| s.trim().parse())
            .transpose()
            .context("MANA_USD_AGGREGATOR_ADDRESS")?
            .unwrap_or(shop::evm::oracle::MANA_USD_AGGREGATOR_POLYGON),
        usd_pegged_oracle_max_age_secs: config.economy.usd_pegged_oracle_max_age_secs,
        usd_pegged_slippage_bps: config.economy.usd_pegged_slippage_bps,
        data_writes_enabled: config.writes.data_writes_enabled,
        ops_writes_enabled: config.ops.ops_writes_enabled,
    };
    // Names the variable, never echoes a value.
    economy_settings
        .validate()
        .context("economy configuration")?;
    let economy_state = Arc::new(
        shop::evm::State::new(pool.clone(), http_client.clone(), economy_settings)
            .context("provisioning the economy relayers")?
            .with_flags(market.dapps_flags()),
    );
    shop::evm::spawn_jobs(&economy_state, &jobs);
    shop::checkout::spawn_jobs(&economy_state, &jobs);

    let price = Arc::new(price::State::new(
        pool.clone(),
        http_client.clone(),
        price::Settings::resolve(
            price::RawSettings {
                poll_enabled: config.price.price_poll_enabled,
                coingecko_url: config.price.coingecko_url.clone(),
                poll_interval_secs: config.price.price_poll_interval_secs,
                fallback_sources: config.price.price_fallback_sources.clone(),
                admin_token: Config::non_empty(&config.price.price_admin_token),
                writes_enabled: config.writes.data_writes_enabled,
            },
            &self_hosts,
        )
        .context("PRICE_* / COINGECKO_URL configuration")?,
    ));
    price.spawn_jobs(&jobs);

    let signatures = Arc::new(shop::rentals::State::new(
        pool.clone(),
        Some(market.clone()),
        shop::rentals::Settings {
            writes_enabled: config.writes.data_writes_enabled,
        },
        eip1654.clone(),
    ));

    tracing::info!(
        mirrors = config.marketplace.marketplace_mirrors_enabled,
        collections_networks = market.settings.collection_networks().len(),
        marketplace_subgraph = market.settings.marketplace_subgraph_url.is_some(),
        trade_rpc_chains = market.settings.market.trade_rpc_urls.iter().count(),
        market_admin = market.settings.market.admin_token.is_some(),
        land_index = land.settings.is_configured(),
        relay_mode = economy_state.settings.relay_mode(),
        economy_admin = economy_state.settings.admin_token.is_some(),
        price_poll = config.price.price_poll_enabled,
        rentals_reader = signatures.reader_configured(),
        "data-plane routes (market half)"
    );
    if config.writes.data_writes_enabled {
        tracing::warn!(
            "DATA_WRITES_ENABLED=true: this node is the authority for signed trades, lists, relays, rentals and the presence archive"
        );
    } else {
        tracing::info!(
            "DATA_WRITES_ENABLED=false: data-plane routes serve reads; every write answers 503"
        );
    }

    let builder = Arc::new(
        builder::State::new(
            pool.clone(),
            storage.clone(),
            content.denylist.clone(),
            http_client.clone(),
            builder::guarded_client()?,
            Some(market.index.clone()),
            eip1654.clone(),
            sync_status.clone(),
            builder_settings(&config)?,
        )
        .context("builder state")?,
    );
    let public_url = config
        .node
        .public_url
        .clone()
        .unwrap_or_else(|| format!("http://{}", config.node.bind_addr()));
    let camera_reel = Arc::new(camera_reel::State::new(
        pool.clone(),
        storage.clone(),
        camera_reel::Settings {
            api_url: Config::non_empty(&Some(config.create.camera_reel_api_url.clone()))
                .unwrap_or_else(|| {
                    format!("{}/camera-reel-service", public_url.trim_end_matches('/'))
                }),
            bucket_url: Config::non_empty(&config.create.camera_reel_bucket_url),
            max_images_per_user: config.create.camera_reel_max_images_per_user,
            admin_token: Config::non_empty(&config.create.catalyrst_camera_reel_admin_token),
            writes_enabled: config.create.create_writes_enabled,
            places_cache_ttl_seconds: config.create.camera_reel_places_cache_ttl_seconds,
            places_cache_max_size: config.create.camera_reel_places_cache_max_size,
        },
        eip1654.clone(),
    ));
    let withheld = camera_reel
        .load_withheld()
        .await
        .context("loading camera_reel.withheld_blobs")?;
    let camera_projection = camera_reel.clone();
    jobs.spawn_periodic(
        "camera-withheld-reload",
        jobs::PeriodicCfg::every(Duration::from_secs(5)).after_first_interval(),
        move |_ctx| {
            let state = camera_projection.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(5), state.load_withheld())
                    .await
                    .context("camera moderation reload timed out")??;
                Ok(())
            }
        },
    );
    camera_reel.spawn_ranking_job(&jobs);
    builder.spawn_jobs(&jobs);
    camera_reel::events::spawn_retention_job(&camera_reel, &jobs);
    tracing::info!(
        builder = %builder.sources_label(),
        camera_reel_api_url = %camera_reel.settings.api_url,
        camera_reel_admin = camera_reel.settings.admin_token.is_some(),
        withheld_blobs = withheld,
        "creator routes"
    );
    if !config
        .marketplace
        .marketplace_third_party_registry_index_enabled
    {
        tracing::warn!(
            "builder third parties: the registry is read from the shop's published index, and \
             this node does not run it; the third-party routes answer 503 unless another node \
             publishes it on this database \
             (MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED=true)"
        );
    }
    let committee_chain = market
        .settings
        .market
        .indexes
        .chain_id(shop::market::chain_walk::ChainNet::Matic);
    if let Some(gap) = committee_index_gap(
        market.settings.market.indexes.committee_enabled,
        market.walks_committee(),
        committee_chain,
        builder.settings.network.chain_id,
    ) {
        tracing::warn!(
            committee_index_chain_id = committee_chain,
            builder_chain_id = builder.settings.network.chain_id,
            "builder committee: the curation committee is read from the shop's published \
             committee index, and {gap}, as this process is configured; the walk itself runs \
             under `catalyst index`. Every committee decision answers 503 unless some node \
             publishes the index on this database"
        );
    }
    if config.create.create_writes_enabled {
        tracing::warn!("CREATE_WRITES_ENABLED=true: this node is the authority for creator writes");
    } else {
        tracing::info!(
            "CREATE_WRITES_ENABLED=false: creator routes serve reads; every write answers 503"
        );
    }

    // The operator plane and the remaining services (the old
    // catalyrst-credits, -rpc and -bvimposters units): every one over the
    // same pool, client, blob store, validator and job lifecycle. The credits
    // ledger is local authority behind OPS_WRITES_ENABLED (the social
    // switch's twin).
    // One analytics client: Social posts under `ANALYTICS_CONTEXT`, the
    // credits revenue events under credits-server's context.
    let analytics = social_analytics(&config, &http_client)?;
    let stage5_ops = ops_states(
        &config,
        &pool,
        &http_client,
        &jobs,
        OpsSources {
            market: &market,
            price: &price,
            economy: &economy_state,
            eip1654: eip1654.clone(),
            public_url: &public_url,
            analytics: analytics.as_ref(),
        },
    )
    .await?;
    stage5_ops
        .credits
        .attach_publications(Arc::new(adapters::BuilderPublications(builder.clone())));
    stage5_ops
        .credits
        .credits
        .attach_scene_evidence(Arc::new(adapters::SceneRewardEvidence {
            land: land.clone(),
            names: market.authorizing_names.clone(),
            world_names: worlds.names.clone(),
            denylist: content.denylist.clone(),
        }));

    // The worlds permission core: ONE instance for the worlds product
    // surface, the storage routes, the scene host, archipelago's ban check
    // and comms (the local call that replaced the old permission-document
    // HTTP hops). Its name authority is the marketplace reader.
    let personal_worlds = worlds::policy::PersonalWorldsPolicy::new(
        config.worlds.worlds_personal_worlds_max,
        config.worlds.worlds_personal_world_max_size_bytes,
        worlds::policy::MAX_SCENE_SIZE_BYTES,
    )
    .context("WORLDS_PERSONAL_WORLDS_MAX / WORLDS_PERSONAL_WORLD_MAX_SIZE_BYTES")?;
    // The permission core below always attaches the land-authz index, whose
    // published fold is then the only LAND authority: neither variable is
    // read any more, so a deployment still setting one is told so.
    if comms_settings.land_operators_url.is_some() {
        tracing::warn!(
            "COMMS_LAND_OPERATORS_URL is set but not read: LAND rights come from the land-authz index alone"
        );
    }
    if std::env::var_os("LAND_SUBGRAPH_URL").is_some() {
        tracing::warn!(
            "LAND_SUBGRAPH_URL is set but not read: LAND rights come from the land-authz index alone"
        );
    }
    let land_operators = comms_settings
        .land_operators_url
        .as_deref()
        .map(|url| worlds::policy::LandOperatorsReader::new(http_client.clone(), url));
    let ens = if config.worlds.allow_ens_domains {
        let rpc = config.content.eth_rpc_url().context("ETH_RPC_URL")?;
        Some(Arc::new(worlds::ens::EnsResolver::configured(
            http_client.clone(),
            rpc.as_deref(),
            &config.node.eth_network,
        )?))
    } else {
        None
    };
    let ban_status: Arc<dyn comms::gatekeeper::moderation::BanStatus> =
        Arc::new(comms::gatekeeper::moderation::Moderation::new(pool.clone()));
    let policy = Arc::new(
        worlds::policy::Policy::new(pool.clone(), personal_worlds, Some(market.index.clone()))
            .with_ban_status(ban_status.clone())
            .with_land_operators(land_operators)
            .with_land_authz(Some(land.clone()))
            .with_max_parcels(config.worlds.max_parcels)
            .with_ens(ens, i64::from(config.worlds.ens_max_size) * 1024 * 1024)
            .with_name_deny_list(worlds.names.clone())
            .with_name_authority(market.authorizing_names.clone()),
    );
    worlds.attach_policy(policy.clone());
    // A world read-through holds each mirrored scene's signer to this policy and shares the
    // content read-through's download bound.
    if let Some(read_through) = &read_through {
        worlds.attach_read_through(worlds::WorldReadThrough {
            fills: content::read_through::Fills::new(
                content::read_through::MAX_CONCURRENT_FILLS,
                content::read_through::DEFAULT_WAIT,
            ),
            downloads: read_through.downloads().clone(),
            policy: policy.clone(),
        });
    }
    let stage5 = worlds_states(
        &config,
        &pool,
        &storage,
        &http_client,
        &policy,
        eip1654.clone(),
        &local_urls,
        &jobs,
        live_presence.clone(),
    )
    .await?;
    // One process holds every connector socket: the primary mounts /ws, /ws/v4
    // and the routes that read them, and runs the island subscriber that mints
    // for them; an API replica keeps the feed job (/core-status, /about).
    let primary = config.node.connector_primary();
    if primary {
        tracing::info!(
            "FLEET_JOBS_ENABLED=true: this process serves /ws, /ws/v4, the socket-reading connector routes and /cast-presenter-service and runs the island subscriber; run exactly one such process per node"
        );
    } else {
        tracing::info!(
            "FLEET_JOBS_ENABLED=false: this process serves no /ws, /ws/v4, socket-reading connector route or /cast-presenter-service and mints no island; the primary serves them"
        );
    }
    // The gatekeeper's room events feed the worlds access log. The badge
    // and Credits stores enqueue their own facts before webhook acknowledgement.
    let presence_badges = config.writes.social_writes_enabled;
    let room_event_sinks: Vec<Arc<dyn comms::gatekeeper::events::RoomEventSink>> =
        vec![stage5.core.clone()];
    let presence_badge_settings = {
        let social = &config.social;
        let ms = badges::presence::secs_to_ms;
        badges::presence::Settings {
            check_after_ms: ms(social.badges_presence_open_visit_check_after_seconds),
            max_age_ms: ms(social.badges_presence_open_visit_max_age_seconds),
            applied_events_ttl_ms: ms(social.badges_presence_applied_events_ttl_seconds),
            absent_expire_ms: ms(social.badges_presence_absent_expire_after_seconds),
            lookahead_ms: ms(social.badges_presence_early_join_lookahead_seconds),
            sweep_batch: i64::from(social.badges_presence_sweep_batch_size),
            prune_batch: i64::from(social.badges_presence_prune_batch_size),
            sweep_interval: Duration::from_secs(social.badges_presence_sweep_interval_seconds),
            grant_notifications: social.badges_presence_grant_notifications,
            sweeper_enabled: social.badges_presence_sweeper_enabled,
            ..badges::presence::Settings::default()
        }
    };
    let presence_badge_store = presence_badges.then(|| {
        Arc::new(badges::presence::EventSink::new(
            pool.clone(),
            presence_badge_settings.clone(),
        )) as Arc<dyn comms::gatekeeper::events::RoomEventStore>
    });
    let room_event_store = if stage5_ops.credits.settings.writes_enabled {
        let roster = live_presence.clone();
        let events_mirror = explore
            .settings
            .events_upstream
            .as_ref()
            .map(|source| source.base().to_owned());
        shop::credits::goals::rooms::spawn(
            &stage5_ops.credits,
            &jobs,
            events_mirror.clone(),
            move |room, sid, wallet| {
                roster
                    .session_observed_at(room, sid, wallet)
                    .map(|at| at.naive_utc())
            },
        );
        Some(Arc::new(adapters::CreditsRoomEvents {
            credits: stage5_ops.credits.clone(),
            events_mirror,
            badges: presence_badge_store,
        })
            as Arc<dyn comms::gatekeeper::events::RoomEventStore>)
    } else {
        presence_badge_store
    };
    // One referral state: comms credits `/ws` logins to it, social serves it.
    let referral = Arc::new(communities::referral::Referral::new(
        pool.clone(),
        http_client.clone(),
        referral_settings(&config),
    ));
    // `client-login` sits behind the social writes switch; so does this credit.
    let logins: Arc<dyn comms::interfaces::LoginRecorder> = if config.writes.social_writes_enabled {
        referral.clone()
    } else {
        Arc::new(comms::interfaces::NoLoginRecorder)
    };
    let comms_stage = comms_states(
        &config,
        &pool,
        &http_client,
        &market,
        comms_settings,
        &policy,
        ban_status.clone(),
        Arc::new(comms::gatekeeper::events::RoomEventFanout::new(
            room_event_sinks,
        )),
        room_event_store,
        live_presence.clone(),
        eip1654.clone(),
        content.denylist.clone(),
        logins,
        primary,
        &jobs,
    )
    .await?;

    match about_comms {
        Some(about) => {
            about.attach_core(comms_stage.archipelago.statistics.clone());
            about.spawn_jobs(&jobs, http_client.raw().clone());
            tracing::info!(adapter = %about.settings.fixed_adapter, sfu_probe = %about.sfu.target(), "/about advertises comms");
            content.attach_about_comms(about);
        }
        None => tracing::info!("COMMS_FIXED_ADAPTER unset: /about carries no comms block"),
    }

    let outfits = shop::outfits::State::new(
        pool.clone(),
        storage.clone(),
        shop::outfits::Settings {
            creators: shop::outfits::Settings::creators_override(&config.shop.shop_outfit_creators),
            writes_enabled: config.writes.data_writes_enabled,
        },
        eip1654.clone(),
    )
    .with_flags(market.clone());
    let outfits = Arc::new(outfits);
    let mana = Arc::new(
        shop::mana::State::new(
            pool.clone(),
            http_client.clone(),
            market.clone(),
            signatures.clone(),
            shop::mana::Settings {
                writes_enabled: config.writes.data_writes_enabled,
                track_interval: Duration::from_secs(
                    config
                        .marketplace
                        .marketplace_executions_track_interval_secs
                        .max(1),
                ),
                collections_chain_id: config.economy.collections_chain_id,
            },
            eip1654.clone(),
        )
        .context("the Shop's MANA settlement venues")?,
    );
    shop::mana::spawn_jobs(&mana, &jobs);
    // The Shop prices at the settlement chain's newest marketplace's own feed
    // (`shop::mana::feed_rate`), read in the background; without an endpoint or a
    // marketplace on that chain it keeps the spot.
    let settlement = mana.settings.collections_chain_id;
    match shop::mana::feed_rate::settlement_venue(&mana.venues, settlement) {
        Some((url, marketplace)) => shop::mana::feed_rate::install(
            &jobs,
            Arc::new(
                shop::credits::feed::ChainFeed::new(
                    Arc::new(shop::evm::chain::ChainComponent::new(
                        http_client.clone(),
                        &url,
                        shop::evm::chain::DEFAULT_RPC_TIMEOUT,
                    )),
                    config.shop.credits_usd_pegged_feed_max_age_secs,
                )
                .reading_past_tolerance(),
            ),
            settlement,
            marketplace,
            config.shop.credits_usd_pegged_feed_max_age_secs,
        ),
        None => tracing::info!(
            chain_id = settlement,
            "shop MANA/USD: no endpoint or marketplace for the settlement chain; the Shop prices at the market spot"
        ),
    }
    let social = social_states(
        &config,
        &pool,
        &storage,
        &http_client,
        &content,
        &market,
        comms_stage.gatekeeper.clone(),
        eip1654,
        &explore,
        analytics,
        referral,
    )?;
    social
        .rpc
        .start_topology(&jobs, comms_stage.archipelago.feed.topology.clone());
    social
        .rpc
        .start_fanout(&jobs, comms_stage.gatekeeper.bus.clone());
    market.attach_profile_images(Arc::new(adapters::ShopProfileFaces(
        social.profile_images.clone(),
    )));
    let subscriptions = Arc::new(shop::subscriptions::State::new(
        pool.clone(),
        Arc::new(adapters::ShopMailer(social.notifications.email.clone())),
        shop::subscriptions::Settings {
            shop_base_url: config.shop.shop_base_url.clone(),
            delivery_interval: Duration::from_secs(config.shop.shop_notify_delivery_interval_secs),
            skip_delivery: config.shop.shop_notify_skip_delivery,
            watch_interval: Duration::from_secs(config.shop.shop_notify_watch_interval_secs),
            writes_enabled: config.writes.data_writes_enabled,
        },
        outfits.eip1654.clone(),
    ));
    subscriptions.spawn_jobs(&jobs);
    stage5_ops.credits.credits.spawn_packs_reload(&jobs);
    stage5_ops.credits.start_receipts(
        shop::credits::receipts::Sender {
            mailer: Arc::new(adapters::ShopMailer(social.notifications.email.clone())),
            names: Some(market.clone()),
            links: shop::credits::receipts::Links::new(
                &config.shop.shop_base_url,
                &config.shop_email_assets_url(),
                &config.social.account_base_url,
            ),
        },
        Duration::from_secs(config.shop.shop_notify_delivery_interval_secs),
        &jobs,
    );
    shop::coupons::favorites::spawn_job(&market, config.shop.shop_base_url.clone(), &jobs);
    explore
        .live
        .set_participants(Arc::new(adapters::CommsParticipants(
            comms_stage.gatekeeper.clone(),
        )));
    social
        .communities
        .set_voice_eviction(comms_stage.gatekeeper.clone());
    // The shop selected the node's DCL NAME source once; without one that
    // may authorize, a community creation or ownership transfer answers 503.
    if let Some(names) = market.authorizing_names.clone() {
        social.communities.set_name_authority(names);
    }
    // First-wear notices name items as the shop's catalogue reads them.
    social
        .notifications
        .set_item_source(Arc::new(adapters::ShopBuyableItems(market.clone())));
    if social.notifications.settings.first_wear_enabled
        && !shop::market::owned_items::walks_here(&market)
    {
        tracing::warn!(
            "FIRST_WEAR_ENABLED on a node that does not walk the nft index (MARKETPLACE_NFT_INDEX_ENABLED): it cannot read listings, so every first wear completes without a notice"
        );
    }
    social
        .communities
        .set_explorer_flags(explorer_api.flags.clone());
    social.communities.load_flags().await?;
    if let Err(error) = social
        .communities
        .refresh_flags_at_start(&explorer_api)
        .await
    {
        tracing::warn!(%error,"initial DAPPS flags refresh failed; retaining the stored document");
    }
    social
        .communities
        .spawn_flags_job(&jobs, explorer_api.clone());
    if social.communities.flags_configured() {
        comms_stage
            .gatekeeper
            .set_platform_moderator_flags(social.communities.flags.clone());
    }
    communities::ranking::spawn_jobs(&social.communities, &jobs);
    communities::compliance::spawn_job(&social.communities, &jobs);
    // A permission, access-setting or block edit reaches the running rooms
    // at once: the host's sockets and comms' LiveKit participants.
    if let Some(host) = &stage5.scene_host {
        stage5.core.add_revocation_sink(host.clone());
    }
    stage5
        .core
        .add_revocation_sink(Arc::new(worlds::core::CommsRoomRevocations(
            comms_stage.gatekeeper.clone(),
        )));
    // The Registry's world manifest of a world held here comes from the worlds core.
    explorer_api.attach_world_layouts(Arc::new(adapters::WorldsLayouts(stage5.core.clone())));
    // A community exit re-decides admission to the worlds listing it.
    social
        .communities
        .set_world_access_revocation(Arc::new(WorldsCommunityAccess(stage5.core.clone())));
    // The presence archive reads archipelago, comms and the worlds core as
    // module calls (the old ARCHIPELAGO_URL / COMMS_URL / WORLDS_SERVER_URL hops).
    let presence = Arc::new(presence::PresenceState::new(
        pool.clone(),
        presence::Settings::from_switches(
            config.presence.presence_collector_enabled,
            config.writes.data_writes_enabled,
        )
        .with_knobs(
            config.presence.presence_snapshot_interval_secs,
            Some(&config.presence.presence_genesis_realm),
            config.presence.presence_retention_days,
        ),
        presence::sources::ModuleSources::new(
            comms_stage.archipelago.statistics.clone(),
            Arc::new(comms::stats::content::Content {
                pool: pool.clone(),
                denylist: content.denylist.clone(),
            }),
            statistics_settings.content_url.clone(),
            comms_stage.gatekeeper.clone(),
            stage5.core.clone(),
        ),
    ));
    presence.spawn_jobs(&jobs);
    social.notifications.spawn_jobs(&jobs);
    let catalog = social.badges.clone();
    jobs.spawn("badges-catalog-check", move |ctx| async move {
        tokio::select! {
            _ = ctx.cancel.cancelled() => Ok(()),
            checked = catalog.badges.warn_ahead_of_code() => {
                checked.map(drop).context("badge catalog check failed")
            }
        }
    });
    comms_stage.gatekeeper.spawn_jobs(&jobs);
    authority::spawn(
        &jobs,
        &pool,
        &comms_stage.gatekeeper,
        stage5.scene_host.clone(),
    );
    social.media.spawn_jobs(&jobs);
    social.profile_images.spawn_jobs(&jobs);
    social.rpc.spawn_jobs(&jobs);
    social.segment_webhooks.spawn_jobs(&jobs);
    if presence_badges {
        badges::presence::spawn_jobs(
            pool.clone(),
            social.badges.badges.asset_base_url().to_owned(),
            live_presence.clone(),
            presence_badge_settings,
            &jobs,
        );
    }
    if config.writes.social_writes_enabled {
        badges::jobs::spawn(&social.badges, &jobs);
        let communities = social.communities.clone();
        jobs.spawn_periodic_leased(
            "social-referral-rewards",
            jobs::PeriodicCfg::every(Duration::from_secs(60)),
            move |_ctx| {
                let communities = communities.clone();
                async move {
                    communities
                        .referral
                        .drain_pending_rewards()
                        .await
                        .map_err(|error| {
                            anyhow::anyhow!("referral reward drain failed: {error:?}")
                        })?;
                    Ok(())
                }
            },
        );
    }
    communities::fed::spawn_job(&social.communities, &jobs);
    // Copies of the upstream public communities; not local authority, so
    // not behind SOCIAL_WRITES_ENABLED (the explore mirrors' rule). A join or
    // leave is a local membership; every other write on them answers 409
    // naming the upstream (communities::mirror::refuse_mirrored_writes).
    if let Some(upstream) = source(
        config.social.communities_mirror_upstream,
        &config.social.communities_upstream_url,
        "COMMUNITIES_UPSTREAM_URL",
    )? {
        let thumbnail_base =
            explore::MirrorSource::checked(&config.social.communities_mirror_thumbnail_url, &local)
                .context("COMMUNITIES_MIRROR_THUMBNAIL_URL")?;
        social.communities.set_mirror_source(upstream.base());
        communities::mirror::spawn_job(
            social.communities.clone(),
            http_client.clone(),
            communities::mirror::MirrorConfig {
                source: upstream,
                thumbnail_base,
                interval: Duration::from_secs(
                    config.social.communities_mirror_interval_secs.max(1),
                ),
            },
            &jobs,
        );
    }
    if config.writes.social_writes_enabled {
        tracing::warn!("SOCIAL_WRITES_ENABLED=true: this node is the authority for social writes");
    } else {
        tracing::info!(
            "SOCIAL_WRITES_ENABLED=false: social routes serve reads; every write answers 503"
        );
    }
    if config.worlds.worlds_writes_enabled {
        tracing::warn!(
            "WORLDS_WRITES_ENABLED=true: this node is the authority for world publishes, permissions and storage"
        );
    } else {
        tracing::info!(
            "WORLDS_WRITES_ENABLED=false: worlds routes serve reads; every write answers 503"
        );
    }

    // The local sync observation goes to the operator console; durable controls
    // remain available even when this process runs no worker.
    let sync_control = match &sync_settings {
        Some(settings) => Some(
            worker::start(
                settings,
                if config.node.opens_sync_pool() {
                    db::connect_pool(
                        &config.node.database_url,
                        &db::PoolSettings {
                            max_connections: config.node.sync_pool_size(),
                            ..Default::default()
                        },
                    )
                    .await
                    .context("connecting the sync pool to DATABASE_URL")?
                } else {
                    // The sync job stands down on a plain API replica, so it gets
                    // no pool of its own.
                    pool.clone()
                },
                storage.clone(),
                sync_status,
                sync_http.clone(),
                content::sync_deployer::SyncValidation::Content(content_validator.clone()),
                &jobs,
            )
            .await
            .context("starting the sync worker")?
            .control,
        ),
        None if config.node.serve_unsynced => {
            tracing::warn!(
                "--serve-unsynced: reporting Syncing with no sync worker attached; \
                 development only, never a readiness signal"
            );
            worker::serve_unsynced(&config, &sync_status);
            worker::spawn_deleter_drain(&jobs, pool.clone());
            None
        }
        None => {
            tracing::info!(
                "SYNC_ENABLED=false: no sync worker; the node reports the sync leader's state from the database, Bootstrapping until one has written it"
            );
            worker::spawn_deleter_drain(&jobs, pool.clone());
            None
        }
    };
    // With sync off the read-through's undecided rows still need the retry and prune loops.
    if sync_settings.is_none()
        && let Some(read_through) = &read_through
    {
        worker::start_failed_deployments(
            &worker::FailedDeploymentSettings::from_config(&config),
            read_through.sources().to_vec(),
            pool.clone(),
            storage.clone(),
            sync_http.clone(),
            content::sync_deployer::SyncValidation::Content(content_validator.clone()),
            &jobs,
        );
    }

    // The operator console (the old catalyrst-live /admin API): SIWE sign-in
    // over ADMIN_ADDRESSES + SESSION_SECRET, the sync controls, the cache
    // flush, the failed-deployments re-arm/purge, the job/cache/sync/mirror
    // reports and the ops.admin_audit log.
    let abgen = Config::non_empty(&config.admin.abgen_admin_url)
        .map(|url| {
            ops::admin::console::Abgen::parse(
                &url,
                Config::non_empty(&config.admin.ab_registry_admin_token),
                &http_client,
            )
        })
        .transpose()
        .context("ABGEN_ADMIN_URL")?;
    let ops_admin = ops::admin::SharedState::from(
        ops::admin::State::new(
            pool.clone(),
            ops::admin::Settings::parse(ops::admin::RawSettings {
                session_secret: Config::non_empty(&config.admin.session_secret),
                admin_addresses: config.admin.admin_addresses.clone(),
                session_ttl_secs: config.admin.admin_session_ttl_secs,
                cookie_insecure: config.admin.admin_cookie_insecure,
                eth_network: config.node.eth_network.clone(),
                writes_enabled: config.ops.ops_writes_enabled,
            }),
            content.clone(),
            jobs.clone(),
            sync_control,
        )
        // The console's /admin/api/<family>/* calls into these modules in
        // this process (the old console proxied to each over loopback HTTP).
        .with_domains(ops::admin::console::Domains {
            credits: Some(stage5_ops.credits.clone()),
            price: Some(price.clone()),
            comms: Some(comms_stage.gatekeeper.clone()),
            social_rpc: Some(social.rpc.clone()),
            communities: Some(social.communities.clone()),
            notifications: Some(social.notifications.clone()),
            badges: Some(social.badges.clone()),
            worlds: Some(stage5.core.clone()),
            scene_host: stage5.scene_host.clone(),
            camera_reel: Some(camera_reel.clone()),
            builder: Some(builder.clone()),
            rpc: Some(stage5_ops.rpc.clone()),
            explorer_api: Some(explorer_api.clone()),
            explore: Some(explore.clone()),
            abgen,
            social_writes_enabled: config.writes.social_writes_enabled,
            worlds_writes_enabled: stage5.writes_enabled,
        }),
    );
    tracing::info!(
        console = ops_admin.settings.admin_enabled(),
        sync_control = ops_admin.sync_control.is_some(),
        credits_admin = stage5_ops.credits.settings.admin_token.is_some(),
        stripe = stage5_ops.credits.settings.stripe_secret_key.is_some(),
        rpc_networks = stage5_ops.rpc.upstreams_snapshot().len(),
        rpc_admin = stage5_ops.rpc.settings.admin_token.is_some(),
        imposters_bake = stage5_ops.imposters.settings.bake.is_some(),
        abgen_admin = ops_admin.domains.abgen.is_some(),
        "operator-plane routes"
    );
    if config.ops.ops_writes_enabled {
        tracing::warn!(
            "OPS_WRITES_ENABLED=true: this node is the authority for the credits ledger and the operator console's writes"
        );
    } else {
        tracing::info!(
            "OPS_WRITES_ENABLED=false: operator-plane routes serve reads; every write answers 503"
        );
    }
    let addr = config.node.bind_addr();
    let connector_lifecycle = comms_stage.archipelago.clone();
    let app = build_routes(
        &config,
        statistics_settings,
        primary,
        Routes {
            content,
            market,
            stage5_ops,
            economy_state,
            signatures,
            outfits,
            subscriptions,
            mana,
            land,
            price,
            presence,
            explore,
            worlds,
            stage5: &stage5,
            live_presence,
            explorer_api,
            archipelago_state: comms_stage.archipelago,
            gatekeeper: &comms_stage.gatekeeper,
            social: &social,
            builder,
            camera_reel,
            scene_proxy: Arc::new(crate::scene_proxy::SceneProxy::new(
                config.node.scene_proxy_hosts.clone(),
                http_client.clone(),
            )),
            ops_admin,
            abgen_status: crate::abgen::status_router(&config, &pool),
            snapshot_gen,
        },
    );
    jobs.verify_lease_names().await?;
    run_http(addr, app, connector_lifecycle, &jobs).await
}

/// Shared rate limit buckets that are full again, deleted by one process.
fn spawn_rate_limit_sweep(jobs: &jobs::Jobs, pool: sqlx::PgPool) {
    use crate::shared::fleet_limit;
    jobs.spawn_periodic_leased_with_delay(
        fleet_limit::SWEEP_JOB,
        jobs::PeriodicCfg::every(fleet_limit::SWEEP_INTERVAL),
        move |_ctx| {
            let pool = pool.clone();
            async move {
                let deleted = fleet_limit::sweep(&pool).await?;
                Ok(if deleted == 0 {
                    Duration::from_secs(30)
                } else {
                    fleet_limit::SWEEP_INTERVAL
                })
            }
        },
    );
}

/// Expired handoff pins of the blob routes, deleted by one process; a full batch runs again
/// at once, up to `MAX_BATCHES` a pass.
fn spawn_handoff_pin_sweep(jobs: &jobs::Jobs, pool: sqlx::PgPool) {
    use storage::gc::handoff;
    const MAX_BATCHES: usize = 20;
    jobs.spawn_periodic_leased(
        handoff::SWEEP_JOB,
        jobs::PeriodicCfg::every(handoff::SWEEP_INTERVAL),
        move |_ctx| {
            let pool = pool.clone();
            async move {
                for _ in 0..MAX_BATCHES {
                    if handoff::sweep(&pool).await? < handoff::SWEEP_BATCH.unsigned_abs() {
                        break;
                    }
                }
                Ok(())
            }
        },
    );
}

/// Staging files of blob writers that died before their rename, swept by one
/// process per store on every CID tree it binds (the content and item-files
/// trees): every pod sharing the store would otherwise list all of its shards.
fn spawn_staging_sweep(jobs: &jobs::Jobs, storage: Arc<storage::Storage>) {
    jobs.spawn_periodic_leased(
        storage::STAGING_SWEEP_JOB,
        jobs::PeriodicCfg::every(storage::STAGING_SWEEP_INTERVAL),
        move |_ctx| {
            let storage = storage.clone();
            async move {
                for tree in storage.cid_trees() {
                    tree.sweep_stale_staging().await;
                }
                Ok(())
            }
        },
    );
}

#[cfg(test)]
mod staging_sweep_tests {
    use super::*;

    /// `serve` registers the sweep under its lease name, and without leases
    /// (a single-process setup) the job runs a pass at once.
    #[tokio::test]
    async fn serve_registers_the_leased_staging_sweep() {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-staging-sweep-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(storage::Storage::from_config(&dir).await.unwrap());
        let aged = |path: &std::path::Path| {
            std::fs::File::create(path)
                .unwrap()
                .set_modified(std::time::SystemTime::now() - Duration::from_secs(2 * 3600))
                .unwrap();
        };
        // In each tree the store binds: an abandoned staging file under the exact name its
        // writer generates, with the owner file its crashed writer left unlocked, beside a legacy
        // staging file without an owner and an aged unknown pair, which the sweep keeps.
        let (stale, kept): (Vec<_>, Vec<_>) = storage
            .cid_trees()
            .map(|tree| {
                let id = "bafkreie4eisvkzyjuqrcendydk6vikqs2vco5lmib4nlzsxtjzofiqy2pa";
                let target = storage::resolve_file_path(tree.root(), id).unwrap();
                let shard = target.parent().unwrap().to_path_buf();
                std::fs::create_dir_all(&shard).unwrap();
                let staging = tree.staging_path(&target, "content");
                let name = staging.file_name().unwrap().to_str().unwrap();
                let stem = name.strip_suffix(".tmp").unwrap();
                let owner = shard.join(format!("{stem}{}", storage::STAGING_OWNER_SUFFIX));
                let kept = [
                    shard.join("bafkreiabandoned.0123.tmp"),
                    shard.join(format!("{id}.4242.0.tmp")),
                    shard.join("junk.own"),
                    shard.join("junk.tmp"),
                ];
                for path in [&staging, &owner].into_iter().chain(&kept) {
                    aged(path);
                }
                ([staging, owner], kept)
            })
            .unzip();
        assert_eq!(stale.len(), 2, "the content and item-files trees");
        let jobs = jobs::Jobs::new();
        spawn_staging_sweep(&jobs, storage);

        let report = jobs.report();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].name, "storage-staging-sweep");
        assert!(
            crate::shared::test_wait::until(async || jobs.report()[0].passes >= 1).await,
            "the sweep never ran a pass"
        );
        for path in stale.iter().flatten() {
            assert!(!path.exists(), "{} was not swept", path.display());
        }
        for path in kept.iter().flatten() {
            assert!(path.exists(), "{} was swept", path.display());
        }
        jobs.shutdown(Duration::from_secs(1)).await;
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}

/// What keeps this node's committee index from answering the builder's
/// committee decisions, if anything does: the walk is off, it has no
/// JSON-RPC endpoint for its Polygon chain, or it walks another chain than
/// the builder reads. In each case every committee decision answers 503
/// unless another node publishes the index on this database.
fn committee_index_gap(
    enabled: bool,
    walks: bool,
    index_chain: i64,
    builder_chain: i64,
) -> Option<&'static str> {
    match (enabled, walks, index_chain == builder_chain) {
        (false, ..) => Some("this node does not run it (MARKETPLACE_COMMITTEE_INDEX_ENABLED=true)"),
        (true, false, _) => Some(
            "this node runs it with no JSON-RPC endpoint for its Polygon chain (TRADE_RPC_URLS, \
             or RPC_ENDPOINT_POLYGON where that is the chain ETH_NETWORK pairs), so the walk \
             stays off",
        ),
        (true, true, false) => Some(
            "this node walks it on another chain than the builder reads \
             (MARKETPLACE_INDEX_CHAIN_ID_MATIC against the Polygon chain ETH_NETWORK pairs)",
        ),
        (true, true, true) => None,
    }
}

#[cfg(test)]
mod committee_index_gap_tests {
    use super::committee_index_gap;

    /// A node that walks the committee on the chain the builder reads has
    /// no gap; each of the three ways the index cannot answer names itself.
    #[test]
    fn every_way_the_committee_index_cannot_answer_is_named() {
        assert_eq!(committee_index_gap(true, true, 137, 137), None);
        let named = |gap: Option<&str>, word: &str| gap.is_some_and(|g| g.contains(word));
        assert!(named(
            committee_index_gap(false, false, 137, 137),
            "MARKETPLACE_COMMITTEE_INDEX_ENABLED"
        ));
        assert!(named(
            committee_index_gap(true, false, 137, 137),
            "no JSON-RPC endpoint"
        ));
        assert!(named(
            committee_index_gap(true, true, 137, 80_002),
            "another chain"
        ));
    }
}

/// The base of `/hot-scenes` thumbnails, the server the scenes are read from, as
/// upstream Stats uses one URL for both. Trailing slashes are stripped from
/// `CONTENT_URL` and this node's own `/content/` alike, as upstream does since
/// archipelago-workers#141, so `{base}/contents/{hash}` never holds `//` (the nested
/// `/content` route does not match it). Unlike upstream, whitespace is trimmed and
/// an all-slash `CONTENT_URL` falls back to this node's `/content`.
fn stats_content_url(configured: Option<&str>, content_public_url: &str) -> String {
    let strip = |url: &str| {
        url.trim()
            .trim_end_matches(|c: char| c == '/' || c.is_whitespace())
            .to_string()
    };
    configured
        .map(strip)
        .filter(|url| !url.is_empty())
        .unwrap_or_else(|| strip(content_public_url))
}

#[cfg(test)]
mod stats_content_url_tests {
    use super::stats_content_url;

    #[test]
    fn trailing_slashes_are_stripped_from_the_node_default_and_the_operator_value() {
        assert_eq!(
            stats_content_url(None, "https://node.example/content/"),
            "https://node.example/content"
        );
        assert_eq!(
            stats_content_url(Some("  "), "https://node.example/content/"),
            "https://node.example/content"
        );
        assert_eq!(
            stats_content_url(Some("/"), "https://node.example/content/"),
            "https://node.example/content"
        );
        assert_eq!(
            stats_content_url(
                Some("https://cdn.example/content/"),
                "https://node.example/content/"
            ),
            "https://cdn.example/content"
        );
        assert_eq!(
            stats_content_url(
                Some("https://cdn.example/content/// "),
                "https://node.example/content/"
            ),
            "https://cdn.example/content"
        );
        assert_eq!(
            stats_content_url(
                Some("https://cdn.example/content/ /"),
                "https://node.example/"
            ),
            "https://cdn.example/content"
        );
        assert_eq!(
            stats_content_url(
                Some("https://cdn.example/content"),
                "https://node.example/content/"
            ),
            "https://cdn.example/content"
        );
    }
}

#[cfg(test)]
mod shop_cors_mount_tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::shop_routes;
    use crate::http::Outbound;
    use crate::shared::notifications::SendFailure;
    use crate::shop;

    struct UnconfiguredMailer;

    #[async_trait::async_trait]
    impl shop::subscriptions::AvailabilityMailer for UnconfiguredMailer {
        fn is_configured(&self) -> bool {
            false
        }
        async fn send_html(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &serde_json::Value,
        ) -> Result<Option<String>, SendFailure> {
            Err(SendFailure::NotConfigured)
        }
    }

    /// The Shop mounts as `serve` composes them, with data writes off, over a
    /// pool that never connects.
    async fn app(files: &std::path::Path) -> axum::Router {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(500))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nowhere")
            .unwrap();
        let http = Outbound::for_tests();
        let market = Arc::new(shop::market::MarketplaceState::new(
            pool.clone(),
            http.clone(),
            shop::market::Settings::for_tests(),
        ));
        let credits = Arc::new(shop::credits::State::new(
            pool.clone(),
            http.clone(),
            shop::credits::Settings::for_tests(),
            shop::credits::Sources {
                market: None,
                price: None,
                economy: None,
            },
            None,
        ));
        let mut economy_settings = shop::evm::Settings::for_tests();
        economy_settings.data_writes_enabled = false;
        let economy =
            Arc::new(shop::evm::State::new(pool.clone(), http.clone(), economy_settings).unwrap());
        let signatures = Arc::new(shop::rentals::State::new(
            pool.clone(),
            Some(market.clone()),
            shop::rentals::Settings {
                writes_enabled: false,
            },
            None,
        ));
        let storage = crate::storage::Storage::from_config(files).await.unwrap();
        let outfits = Arc::new(shop::outfits::State::new(
            pool.clone(),
            Arc::new(storage),
            shop::outfits::Settings {
                creators: Some(Vec::new()),
                writes_enabled: false,
            },
            None,
        ));
        let subscriptions = Arc::new(shop::subscriptions::State::new(
            pool.clone(),
            Arc::new(UnconfiguredMailer),
            shop::subscriptions::Settings {
                shop_base_url: String::new(),
                delivery_interval: std::time::Duration::from_secs(60),
                skip_delivery: false,
                watch_interval: std::time::Duration::from_secs(60),
                writes_enabled: false,
            },
            None,
        ));
        let mana = Arc::new(
            shop::mana::State::new(
                pool,
                http,
                market.clone(),
                signatures.clone(),
                shop::mana::Settings::default(),
                None,
            )
            .unwrap(),
        );
        shop_routes(shop::States {
            campaign_images: Arc::new(shop::campaigns::images::ImageState {
                market: market.clone(),
                storage: outfits.storage.clone(),
            }),
            market,
            credits,
            economy,
            signatures,
            outfits,
            subscriptions,
            mana,
        })
    }

    /// At every mount, a signed preflight answers 204 and a write refused
    /// while data writes are off answers 503; both carry the allow-origin and
    /// credentials for a Decentraland origin and neither does for any other.
    #[tokio::test]
    async fn the_signed_routes_answer_cors_at_their_serve_mounts() {
        let files = std::env::temp_dir().join(format!(
            "catalyst-shop-cors-mount-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let app = app(&files).await;
        let requested =
            "content-type,x-identity-auth-chain-0,x-identity-metadata,x-identity-timestamp";
        for path in [
            "/v1/transactions",
            "/transactions-api/v1/transactions",
            "/shop-api/v1/outfits",
            "/shop-api/v1/notify-requests",
            "/v1/rentals-listings",
            "/signatures-api/v1/rentals-listings",
            "/shop-api/v1/rentals-listings",
        ] {
            for (origin, listed) in [
                ("https://decentraland.org", true),
                ("https://example.com", false),
            ] {
                for (method, status) in [
                    ("OPTIONS", StatusCode::NO_CONTENT),
                    ("POST", StatusCode::SERVICE_UNAVAILABLE),
                ] {
                    let request = Request::builder()
                        .method(method)
                        .uri(path)
                        .header("origin", origin)
                        .header("access-control-request-method", "POST")
                        .header("access-control-request-headers", requested)
                        .body(Body::empty())
                        .unwrap();
                    let response = app.clone().oneshot(request).await.unwrap();
                    let at = format!("{method} {path} {origin}");
                    assert_eq!(response.status(), status, "{at}");
                    let h = response.headers();
                    assert_eq!(
                        h.get("access-control-allow-origin")
                            .map(|v| v.to_str().unwrap()),
                        listed.then_some(origin),
                        "{at}"
                    );
                    assert_eq!(
                        h.contains_key("access-control-allow-credentials"),
                        listed,
                        "{at}"
                    );
                    if method == "OPTIONS" {
                        assert_eq!(
                            h.get("access-control-allow-headers")
                                .map(|v| v.to_str().unwrap()),
                            listed.then_some(requested),
                            "{at}"
                        );
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&files);
    }
}

#[cfg(test)]
mod registry_mount_tests {
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::registry_profiles;
    use crate::content::{ContentState, Settings as ContentSettings};
    use crate::http::Outbound;

    /// Both halves of `/asset-bundle-registry` as `serve` composes them:
    /// building the app panics on an overlapping route, and each half still
    /// answers its own paths.
    #[tokio::test]
    async fn the_registry_prefix_serves_profiles_and_gateway_reads_together() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let files = std::env::temp_dir().join(format!(
            "catalyst-registry-mount-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(crate::storage::Storage::from_config(&files).await.unwrap());
        let content = Arc::new(ContentState::new(
            pool.clone(),
            ContentSettings::for_tests(),
            storage,
        ));
        let sources = crate::explore::api::Sources {
            registry: String::new(),
            ..crate::explore::api::Sources::defaults()
        };
        let mut settings = crate::explore::api::Settings::for_tests(sources);
        settings.mirrors_enabled = false;
        settings.ab_cdn_enabled = false;
        settings.ab_cdn_cache_dir = files.join("ab-cdn");
        let api =
            crate::explore::api::State::new(settings, pool.clone(), Outbound::for_tests(), content)
                .await
                .unwrap();
        let market = Arc::new(crate::shop::market::MarketplaceState::new(
            pool,
            Outbound::for_tests(),
            crate::shop::market::Settings::for_tests(),
        ));
        // `serve` merges both halves into an app with a fallback of its own
        // (the content 404); the Registry prefix keeps the gateway's.
        let app = axum::Router::new()
            .fallback(|| async { (StatusCode::IM_A_TEAPOT, "app fallback") })
            .merge(registry_profiles(market))
            .merge(crate::explore::api::router(api));
        for (method, path, body, expected) in [
            (
                "POST",
                "/asset-bundle-registry/profiles",
                r#"{"ids":[]}"#,
                json!([]),
            ),
            (
                "POST",
                "/asset-bundle-registry/profiles/metadata",
                r#"{"ids":[]}"#,
                json!([]),
            ),
            (
                "POST",
                "/asset-bundle-registry/entities/active",
                r#"{"pointers":["0,0"]}"#,
                json!([]),
            ),
            (
                "POST",
                "/asset-bundle-registry/entities/versions",
                r#"{"pointers":["0,0"]}"#,
                json!([]),
            ),
            (
                "GET",
                "/asset-bundle-registry/health",
                "",
                json!({"status": "ok"}),
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{method} {path}");
            let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                expected,
                "{method} {path}"
            );
        }
        // The gateway half's status-check probes, and the Registry's own CORS
        // preflight on a route of each half.
        for (path, expected) in [
            ("/asset-bundle-registry/health/live", "alive"),
            (
                "/asset-bundle-registry/health/ready",
                crate::shared::health::SERVER_PASS,
            ),
            (
                "/asset-bundle-registry/health/startup",
                crate::shared::health::SERVER_PASS,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            assert_eq!(body.as_ref(), expected.as_bytes(), "{path}");
        }
        for path in [
            "/asset-bundle-registry/profiles/metadata",
            "/asset-bundle-registry/entities/active",
            // A path neither half routes: the gateway half's fallback.
            "/asset-bundle-registry/nope",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("OPTIONS")
                        .uri(path)
                        .header("origin", "https://example.org")
                        .header("access-control-request-method", "POST")
                        .header("access-control-request-headers", "content-type")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT, "{path}");
            let headers = response.headers();
            assert_eq!(headers["access-control-allow-origin"], "*", "{path}");
            assert_eq!(
                headers["access-control-allow-methods"], "GET,HEAD,OPTIONS,DELETE,POST,PUT",
                "{path}"
            );
            assert_eq!(
                headers["access-control-allow-headers"], "content-type",
                "{path}"
            );
            assert_eq!(headers["access-control-max-age"], "86400", "{path}");
        }
        for (path, status, body, origin) in [
            (
                "/asset-bundle-registry/nope",
                StatusCode::NOT_FOUND,
                "Not found",
                Some("*"),
            ),
            ("/nope", StatusCode::IM_A_TEAPOT, "app fallback", None),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(path)
                        .header("origin", "https://example.org")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{path}");
            assert_eq!(
                response
                    .headers()
                    .get("access-control-allow-origin")
                    .map(|value| value.to_str().unwrap()),
                origin,
                "{path}"
            );
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            assert_eq!(bytes.as_ref(), body.as_bytes(), "{path}");
        }
        let _ = std::fs::remove_dir_all(&files);
    }
}

#[cfg(test)]
mod referral_settings_tests {
    use super::{referral_settings, social_analytics};
    use crate::config::Config;

    /// The boot path's provider setup with `ENV` set and nothing else: the
    /// node starts, without analytics.
    #[test]
    fn env_alone_boots_without_analytics() {
        let http = crate::http::Outbound::for_tests();
        for env in ["prd", "production", ""] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("ENV", env),
            ])
            .unwrap();
            assert!(social_analytics(&config, &http).unwrap().is_none(), "{env}");
        }
        let config = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("ENV", "prd"),
            ("ANALYTICS_CONTEXT", "fixture"),
            ("ANALYTICS_API_URL", "https://analytics.example.org"),
            ("ANALYTICS_API_TOKEN", "fixture"),
        ])
        .unwrap();
        assert!(social_analytics(&config, &http).unwrap().is_some());
    }

    /// `HTTP_TRUSTED_PROXY_CIDRS` through `referral_settings` into the real
    /// referral route behind a real socket: a configured proxy's `X-Real-IP`
    /// is the stored client IP, any other peer is stored as itself.
    #[tokio::test]
    async fn configured_proxies_reach_the_referral_client_ip_path() {
        use crate::social::communities;
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        for (cidrs, expected) in [
            ("127.0.0.1/32", "198.51.100.7"),
            ("192.0.2.0/24", "127.0.0.1"),
        ] {
            let config = Config::parse_env_for_tests([
                ("DATABASE_URL", "postgres:///catalyst"),
                ("HTTP_TRUSTED_PROXY_CIDRS", cidrs),
            ])
            .unwrap();
            let dir =
                std::env::temp_dir().join(format!("catalyst-referral-ip-{}", uuid::Uuid::new_v4()));
            let storage =
                std::sync::Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
            let state = std::sync::Arc::new(communities::State::new(
                pool.clone(),
                storage,
                communities::Settings {
                    referral: communities::referral::Settings {
                        suspicious_window_ms: 0.0,
                        ..referral_settings(&config)
                    },
                    ..communities::Settings::for_tests()
                },
                None,
                &crate::http::Outbound::for_tests(),
                communities::State::explore_for_tests(&pool),
            ));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!(
                "http://{}/v1/referral-progress",
                listener.local_addr().unwrap()
            );
            let app = communities::router(state);
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await
                .unwrap()
            });
            let (referrer, invited) = (
                alloy::signers::local::PrivateKeySigner::random(),
                alloy::signers::local::PrivateKeySigner::random(),
            );
            let mut request = crate::http::Outbound::for_tests()
                .post(&endpoint)
                .header("x-real-ip", "198.51.100.7")
                .json(&serde_json::json!({ "referrer": format!("{:#x}", referrer.address()) }));
            let headers = crate::shared::signed_fetch::test_support::signed_headers_by(
                &invited,
                "post",
                "/v1/referral-progress",
                "{}",
                true,
                &chrono::Utc::now().timestamp_millis().to_string(),
            )
            .await;
            for (name, value) in &headers {
                request = request.header(name.as_str(), value.to_str().unwrap());
            }
            let response = request.send().await.unwrap();
            assert_eq!(
                response.status(),
                axum::http::StatusCode::NO_CONTENT,
                "{cidrs}"
            );
            let stored: String = sqlx::query_scalar(
                "SELECT invited_user_ip FROM social.referral_progress WHERE invited_user = $1",
            )
            .bind(format!("{:#x}", invited.address()))
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(stored, expected, "{cidrs}");
            server.abort();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn referral_quotas_trust_exactly_the_configured_proxy_networks() {
        let parse = |vars: &[(&str, &str)]| {
            Config::parse_env_for_tests(
                [("DATABASE_URL", "postgres:///catalyst")]
                    .iter()
                    .chain(vars)
                    .copied(),
            )
            .unwrap()
        };
        assert!(
            referral_settings(&parse(&[]))
                .trusted_proxy_cidrs
                .is_empty(),
            "no proxy is trusted unless configured"
        );
        let config = parse(&[("HTTP_TRUSTED_PROXY_CIDRS", "10.0.0.0/8,2001:db8::/32")]);
        let trusted = referral_settings(&config).trusted_proxy_cidrs;
        assert_eq!(trusted, config.node.http_trusted_proxy_cidrs);
        assert_eq!(
            trusted.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["10.0.0.0/8", "2001:db8::/32"]
        );
    }
}

#[cfg(test)]
mod name_source_wiring_tests {
    use crate::config::Config;
    use crate::worlds::policy::{PersonalWorldsPolicy, Policy};

    /// A `serve` that neither walks the nft index nor reads the subgraph,
    /// with chain checks skipped so it starts (personal worlds only), over a
    /// database another process published a NAME into: the Admin Toolkit's
    /// lookup reads that publication, and the worlds policy, built from the
    /// source `serve` hands it, owns no DCL NAME world with it.
    #[tokio::test]
    async fn a_shared_database_reader_serves_lookups_and_authorizes_no_world() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let config = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("WORLDS_WRITES_ENABLED", "true"),
            ("MARKETPLACE_NFT_INDEX_ENABLED", "false"),
            ("MARKETPLACE_SUBGRAPH_URL", ""),
            ("IGNORE_BLOCKCHAIN_ACCESS_CHECKS", "true"),
        ])
        .unwrap();
        assert!(
            catalyst_config::posture::worlds_names_reader(&config)
                .unwrap()
                .is_some(),
            "starts with the personal-worlds warning"
        );
        let label = format!("w{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let holder = crate::shared::identity::Address::parse(&format!(
            "0x{}",
            &uuid::Uuid::new_v4().simple().to_string().repeat(2)[..40]
        ))
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, folded_block, folded_at, full_history, chain_id) \
             VALUES ('nft', 'ethereum', 1, 100, 100, timezone('UTC', now()), true, 1) \
             ON CONFLICT (indexer, network) DO UPDATE SET last_block = 100, folded_block = 100, \
                 folded_at = EXCLUDED.folded_at, full_history = true, chain_id = 1, quarantined_at = NULL",
        )
        .execute(&pool)
        .await
        .unwrap();
        let token =
            i64::from_str_radix(&uuid::Uuid::new_v4().simple().to_string()[..12], 16).unwrap();
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('ethereum', $1, $2, $3, $4, 1, 1, 1, 0, 1)",
        )
        .bind(crate::shop::market::nft_index::DCL_REGISTRAR)
        .bind(token)
        .bind(holder.as_str())
        .bind(&label)
        .execute(&pool)
        .await
        .unwrap();

        let market = crate::shop::market::MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            crate::settings::market_settings(&config, &[]).unwrap(),
        );
        assert_eq!(
            market.name_owner(&label).await.unwrap(),
            Some(holder.clone())
        );
        assert!(market.authorizing_names.is_none());
        // As `serve` builds it.
        let policy = Policy::new(
            pool.clone(),
            PersonalWorldsPolicy::disabled(),
            Some(market.index.clone()),
        )
        .with_name_authority(market.authorizing_names.clone());
        let world =
            crate::comms::world_identity::WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let refused = policy
            .is_owner(&world, &holder)
            .await
            .into_result()
            .unwrap_err();
        assert_eq!(refused.http_status(), 403, "{refused}");
        sqlx::query("DELETE FROM shop.nft WHERE contract_address = $1 AND token_id = $2")
            .bind(crate::shop::market::nft_index::DCL_REGISTRAR)
            .bind(token)
            .execute(&pool)
            .await
            .unwrap();
    }
}
