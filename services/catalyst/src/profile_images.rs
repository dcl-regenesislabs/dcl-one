//! Profile picture drawing in a process of its own, with a private metrics
//! listener: the worker of the profile image jobs
//! (`social::profile_images::worker`). It needs what `serve` has no use for,
//! the avatar renderer and a GPU or a software Vulkan, and seconds per
//! avatar, so it runs beside `serve` on the same database and blob store.

use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use tokio_util::sync::CancellationToken;

use crate::social::profile_images::cache::ImageCache;
use crate::social::profile_images::render::{AvatarRenderer, RenderSettings};
use crate::social::profile_images::worker::{self, Worker, WorkerSettings};
use crate::social::profile_images::{self, jobs};
use crate::{config::Config, content, db, storage};

pub async fn run(mut config: Config) -> anyhow::Result<()> {
    config.node.init_tracing();
    tracing::info!("{}", catalyst_config::posture::startup_line(&config));
    config.resolve_secret_files()?;
    let metrics_bind = dcl_metrics::loopback_bind(
        "PROFILE_IMAGES_METRICS_BIND",
        &config.node.profile_images_metrics_bind,
    )?;
    registry()?.listen(dcl_metrics::PrometheusBuilder::new(), metrics_bind)?;
    tracing::info!(%metrics_bind, "profile-images /metrics listening");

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
    let storage = Arc::new(
        storage::Storage::from_config(Path::new(&config.node.storage_root_folder))
            .await
            .with_context(|| {
                format!(
                    "opening STORAGE_ROOT_FOLDER {}",
                    config.node.storage_root_folder
                )
            })?,
    );
    let cache = ImageCache::new(
        pool.clone(),
        storage.clone(),
        settings.cache_ttl_seconds,
        settings.cache_max_bytes,
    );
    let worker_settings = WorkerSettings {
        ceiling: render.max_concurrent,
        batch: render.batch,
        poll: WorkerSettings::POLL,
        max_attempts: WorkerSettings::MAX_ATTEMPTS,
        stop_grace: WorkerSettings::STOP_GRACE,
    };
    tracing::info!(
        renderers = worker_settings.ceiling,
        batch = worker_settings.batch,
        renderer = %render.bin,
        "profile-images worker started"
    );
    let renderer = AvatarRenderer::new(render, settings.content_public_url.clone());
    let worker = Arc::new(Worker::new(
        pool.clone(),
        storage,
        cache,
        Arc::new(renderer),
        worker_settings,
    ));

    let cancel = CancellationToken::new();
    let running = tokio::spawn(worker.run(cancel.clone()));
    crate::serve::shutdown_signal().await;
    cancel.cancel();
    running
        .await
        .context("the profile-images worker panicked")?;
    pool.close().await;
    Ok(())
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

/// The worker's families: it runs no leased job and serves no HTTP.
fn registry() -> anyhow::Result<dcl_metrics::Registry> {
    dcl_metrics::Registry::new(&[worker::FAMILIES])
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_worker_registry_declares_its_families() {
        let recorder = super::registry()
            .unwrap()
            .build_recorder(dcl_metrics::PrometheusBuilder::new())
            .unwrap();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        dcl_metrics::counter!("profile_images_jobs_total", "outcome" => "done").increment(1);
        dcl_metrics::gauge!("profile_images_renderers", "slot" => "shared").set(2.0);
        let rendered = recorder.handle().render();
        for line in [
            "# HELP profile_images_jobs_total Profile image jobs the worker finished, by outcome.",
            "profile_images_renderers{slot=\"shared\"} 2",
        ] {
            assert!(rendered.contains(line), "missing {line}:\n{rendered}");
        }
    }
}
