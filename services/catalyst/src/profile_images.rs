//! Profile picture drawing in a process of its own, with a listener for its
//! metrics and health checks: the worker of the profile image jobs
//! (`social::profile_images::worker`). It needs what `serve` has no use for,
//! the avatar renderer and a GPU or a software Vulkan, and seconds per
//! avatar, so it runs beside `serve` on the same database and blob store.
//!
//! The listener (`PROFILE_IMAGES_METRICS_BIND`) answers `/metrics` and the
//! process's health check, `/health`: 200 once the worker's loop has reached
//! the database, 503 with the reason before that, while the database is
//! unreachable and after a renderer that could not start, until one starts
//! again. `/health/ready` answers the same, and `/health/live` answers
//! `alive` while the process is up, for deployments that probe those paths.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Context;
use tokio_util::sync::CancellationToken;

use crate::content::sync::dao::{self, DaoSource};
use crate::content::sync::worker::own_urls;
use crate::social::profile_images::cache::ImageCache;
use crate::social::profile_images::peers::Peers;
use crate::social::profile_images::render::{AvatarRenderer, RenderSettings};
use crate::social::profile_images::worker::{self, Worker, WorkerSettings};
use crate::social::profile_images::{self, jobs};
use crate::{config::Config, content, db, http, storage};

pub async fn run(mut config: Config) -> anyhow::Result<()> {
    config.node.init_tracing();
    tracing::info!("{}", catalyst_config::posture::startup_line(&config));
    config.resolve_secret_files()?;
    // Loopback by default. A cluster that probes or scrapes the worker from
    // outside its pod sets another address, as for Pulse and the message
    // router, and restricts access to it.
    let metrics_bind: SocketAddr = config
        .node
        .profile_images_metrics_bind
        .parse()
        .with_context(|| {
            format!(
                "PROFILE_IMAGES_METRICS_BIND `{}`",
                config.node.profile_images_metrics_bind
            )
        })?;
    let health = Arc::new(worker::Health::default());
    registry()?.listen_with(
        dcl_metrics::PrometheusBuilder::new(),
        metrics_bind,
        health_routes(health.clone()),
    )?;
    tracing::info!(%metrics_bind, "profile-images /metrics and /health listening");

    let content_public_url = content::Settings::from_config(&config).content_public_url;
    let raw = crate::settings::profile_images_raw(&config, content_public_url);
    let render = RenderSettings::parse(&raw).context("PROFILE_IMAGES_* configuration")?;
    let settings =
        profile_images::Settings::parse(raw).context("PROFILE_IMAGES_* configuration")?;

    let pool = db::connect_pool(
        &config.node.database_url,
        &db::PoolSettings {
            max_connections: config.node.pg_pool_size,
            ..Default::default()
        },
    )
    .await
    .context("connecting the profile-images worker to DATABASE_URL")?;
    db::bootstrap(&pool).await?;
    let storage = open_store(&config).await?;
    let cache = ImageCache::new(
        pool.clone(),
        storage.clone(),
        settings.cache_ttl_seconds,
        settings.cache_max_bytes,
    );
    let worker_settings = WorkerSettings {
        batch: render.batch,
        poll: WorkerSettings::POLL,
        max_attempts: WorkerSettings::MAX_ATTEMPTS,
        stop_grace: WorkerSettings::STOP_GRACE,
        fault_pause: WorkerSettings::FAULT_PAUSE,
    };
    tracing::info!(
        batch = worker_settings.batch,
        renderer = %render.bin,
        "profile-images worker started"
    );
    let renderer = AvatarRenderer::new(render, settings.content_public_url.clone());
    let mut worker = Worker::new(
        pool.clone(),
        storage,
        cache,
        Arc::new(renderer),
        worker_settings,
    )
    .with_health(health);
    let mut refresh = None;
    if settings.origin_url.is_some() {
        match sync_sources(&config)? {
            Some(sources) => {
                let http = content::sync::sync_http_client(&config)
                    .context("building the sync HTTP client")?;
                // SYNC_SOURCE, sync's peers when it reads no DAO list or
                // fails to read it at start.
                let peers = Peers::new(http.clone(), sources.clone());
                if let Some(dao) = dao_source(&config)? {
                    // Sync reads the DAO list's catalysts in place of
                    // SYNC_SOURCE; the read-through still reads SYNC_SOURCE.
                    let fixed = if config.content.read_through_enabled {
                        sources
                    } else {
                        Vec::new()
                    };
                    with_dao(&peers, &dao, &http, &fixed).await;
                    refresh = Some((peers.clone(), dao, http, fixed));
                }
                tracing::info!(
                    sources = ?peers.sources(),
                    "profiles the sync sources hold are left to PROFILE_IMAGES_ORIGIN_URL"
                );
                worker = worker.with_peers(peers);
            }
            None => tracing::warn!(
                "PROFILE_IMAGES_ORIGIN_URL is set, but this node takes no profile from SYNC_SOURCE (sync and the read-through are off, or it names no peer): every profile is drawn here"
            ),
        }
    }
    let worker = Arc::new(worker);

    let cancel = CancellationToken::new();
    if let Some((peers, dao, http, fixed)) = refresh {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(dao::REFRESH) => {}
                }
                with_dao(&peers, &dao, &http, &fixed).await;
            }
        });
    }
    let running = tokio::spawn(worker.run(cancel.clone()));
    crate::serve::shutdown_signal().await;
    cancel.cancel();
    running
        .await
        .context("the profile-images worker panicked")?;
    pool.close().await;
    Ok(())
}

/// The blob store from the storage settings `serve` opens it from, so the pictures land in the
/// content tree `serve` reads and its collector keeps by their rows.
async fn open_store(config: &Config) -> anyhow::Result<Arc<storage::Storage>> {
    Ok(Arc::new(
        crate::settings::open_storage(&config.node.storage).await?,
    ))
}

/// The peers a worker with an origin asks before it draws: `SYNC_SOURCE`, read
/// as sync and the read-through read it (this node's own URLs refused). `None`
/// when it names none, or when neither sync nor the read-through is on: then
/// no profile came from it, and its loopback default names no real peer.
fn sync_sources(config: &Config) -> anyhow::Result<Option<Vec<String>>> {
    if !config.node.sync_enabled && !config.content.read_through_enabled {
        return Ok(None);
    }
    match content::sync::parse_sync_sources(&config.content.sync_source, &own_urls(config)) {
        Ok(sources) => Ok(Some(sources)),
        Err(content::sync::SyncConfigError::NoSources) => Ok(None),
        Err(e) => Err(anyhow::anyhow!("SYNC_SOURCE: {e}")),
    }
}

/// Sync's DAO catalyst list, resolved as sync resolves it, when sync runs.
fn dao_source(config: &Config) -> anyhow::Result<Option<DaoSource>> {
    if !config.node.sync_enabled {
        return Ok(None);
    }
    content::sync::worker::dao_source(config, own_urls(config))
}

/// Sets the peers to the DAO list's catalysts and `fixed` (the read-through's
/// `SYNC_SOURCE`, when it runs). A failed read keeps the current ones, as sync
/// keeps its set.
async fn with_dao(
    peers: &Peers,
    dao: &DaoSource,
    http: &http::CheckedRedirectClient,
    fixed: &[String],
) {
    match dao.peers(http).await {
        Ok(listed) => peers.set_sources(listed.into_iter().chain(fixed.iter().cloned()).collect()),
        Err(e) => tracing::warn!(
            error = %e,
            sources = ?peers.sources(),
            "reading the DAO catalyst list failed: the sync sources asked stay as they were"
        ),
    }
}

/// Queues every active profile that has no job, a page of pointers at a time,
/// so a node that held profiles before the jobs existed gets their pictures
/// drawn. A profile that has a job keeps it: the command can be stopped and
/// run again. Answers how many profiles it went over.
pub async fn backfill(
    pool: &sqlx::PgPool,
    since: Option<chrono::NaiveDateTime>,
    page: i64,
) -> anyhow::Result<i64> {
    let mut after = String::new();
    let mut seen = 0;
    loop {
        let (count, last) = jobs::backfill_page(pool, &after, since, page.max(1)).await?;
        seen += count;
        let Some(last) = last else {
            return Ok(seen);
        };
        after = last;
    }
}

/// The worker's families: it runs no leased job and serves no HTTP but its
/// own listener's.
fn registry() -> anyhow::Result<dcl_metrics::Registry> {
    dcl_metrics::Registry::new(&[worker::FAMILIES])
}

/// The routes beside `/metrics`: `/health` while the worker can draw, with
/// `/health/ready` the same check and `/health/live` while the process answers.
fn health_routes(health: Arc<worker::Health>) -> axum::Router {
    use crate::shared::routing::get;
    let ready = get(move || {
        let readiness = health.readiness();
        async move {
            let code = if readiness.is_ready() {
                axum::http::StatusCode::OK
            } else {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            };
            (code, readiness.label())
        }
    });
    axum::Router::new()
        .route("/health", ready.clone())
        .route("/health/ready", ready)
        .route("/health/live", get(|| async { "alive" }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use crate::config::Config;
    use crate::social::profile_images::worker::Health;

    #[test]
    fn the_sync_sources_are_asked_only_on_a_node_that_takes_profiles_from_them() {
        let sources = |env: &[(&str, &str)]| {
            let mut env = env.to_vec();
            env.push(("DATABASE_URL", "postgres:///catalyst"));
            super::sync_sources(&Config::parse_env_for_tests(env).unwrap()).unwrap()
        };
        // SYNC_SOURCE's loopback default, with sync and the read-through off.
        assert_eq!(sources(&[]), None);
        assert_eq!(
            sources(&[("SYNC_SOURCE", "https://peer.example/content")]),
            None
        );
        let peer = Some(vec!["https://peer.example/content".to_string()]);
        for on in [("SYNC_ENABLED", "true"), ("READ_THROUGH_ENABLED", "true")] {
            assert_eq!(
                sources(&[on, ("SYNC_SOURCE", "https://peer.example/content")]),
                peer,
                "{on:?}"
            );
        }
        assert_eq!(
            sources(&[("SYNC_ENABLED", "true"), ("SYNC_SOURCE", "")]),
            None
        );
    }

    async fn ask(app: &axum::Router, path: &str) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    /// `/health` and its alias `/health/ready` give the same answer.
    async fn ready(app: &axum::Router) -> (StatusCode, String) {
        let answer = ask(app, "/health").await;
        assert_eq!(ask(app, "/health/ready").await, answer);
        answer
    }

    #[tokio::test]
    async fn the_worker_is_alive_at_once_and_healthy_only_while_it_can_draw() {
        let health = Arc::new(Health::default());
        let app = super::health_routes(health.clone());
        assert_eq!(
            ask(&app, "/health/live").await,
            (StatusCode::OK, "alive".into())
        );
        assert_eq!(
            ready(&app).await,
            (StatusCode::SERVICE_UNAVAILABLE, "starting".into())
        );
        health.database(true);
        assert_eq!(ready(&app).await, (StatusCode::OK, "ready".into()));
        health.renderer(false);
        assert_eq!(
            ready(&app).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "the avatar renderer cannot start".into()
            )
        );
        health.renderer(true);
        health.database(false);
        assert_eq!(
            ready(&app).await,
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "the database is unreachable".into()
            )
        );
        assert_eq!(ask(&app, "/health/live").await.0, StatusCode::OK);
    }

    /// With the content tree moved by `STORAGE_CONTENT_DIR`, the worker stores pictures in the
    /// tree `serve` reads, not under `STORAGE_ROOT_FOLDER`.
    #[tokio::test]
    async fn the_worker_opens_the_content_tree_serve_opens() {
        let base = std::env::temp_dir().join(format!(
            "catalyst-profile-images-store-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("root");
        let content = base.join("content");
        let config = crate::config::Config::parse_for_tests(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--storage-root-folder",
            root.to_str().unwrap(),
            "--storage-content-dir",
            content.to_str().unwrap(),
        ])
        .unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres:///catalyst")
            .unwrap();
        let worker = super::open_store(&config).await.unwrap();
        let serve = crate::settings::open_node_storage(&config.node.storage, &pool)
            .await
            .unwrap();
        assert_eq!(worker.root(), content);
        assert_eq!(worker.root(), serve.root());
        assert!(!root.join("contents").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_worker_registry_declares_its_families() {
        let recorder = super::registry()
            .unwrap()
            .build_recorder(dcl_metrics::PrometheusBuilder::new())
            .unwrap();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        dcl_metrics::counter!("profile_images_jobs_total", "outcome" => "done").increment(1);
        dcl_metrics::gauge!("profile_images_renderers").set(1.0);
        let rendered = recorder.handle().render();
        for line in [
            "# HELP profile_images_jobs_total Profile image jobs the worker finished, by outcome",
            "profile_images_renderers 1",
        ] {
            assert!(rendered.contains(line), "missing {line}:\n{rendered}");
        }
    }
}
