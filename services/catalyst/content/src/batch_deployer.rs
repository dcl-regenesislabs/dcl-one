//! Fan-out for the entities a snapshot or a pointer-changes page announces:
//! skip what the database already holds, bound the
//! queue, and run each remaining entity through
//! [`super::deploy_remote_entity::deploy_entity_streaming`] in its own task.
//! An entity that fails is recorded in `content.failed_deployments`; one that
//! can be neither deployed nor recorded is counted lost, and the caller must not
//! advance its cursor past it.

use crate::shared::casts::ApproxF64;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use super::deploy_remote_entity::{CurrentDownloadPeers, DownloadPeers};
use super::failed_deployments_store::LiveFailedDeploymentsStore;
use super::sync::metrics::{self, Skip, SyncSource};
use super::sync_deployer::{LiveSyncDeployer, deployed_entity_ids, is_entity_deployed};
use super::sync_types::{
    DeploymentContext, FailedDeployment, SyncDeployment, SyncError, Timestamp,
};
use super::wire_types::TimeRange;
use crate::storage::Storage;

/// Draining (`on_idle`) only proves the queue emptied, not that every entity in it was deployed, so
/// callers create one of these per snapshot or per pointer-changes run and refuse to advance their
/// sync cursor while `acknowledged < scheduled`.
///
/// "Acknowledged" means durably accounted for: deployed, or recorded in `failed_deployments` where
/// the retry loop owns it. An entity that fails BOTH is never acknowledged -- the silent-loss case
/// the sync frontier must not advance past.
#[derive(Debug, Default)]
pub struct DeploymentReport {
    scheduled: std::sync::atomic::AtomicU64,
    acknowledged: std::sync::atomic::AtomicU64,
    lost: std::sync::atomic::AtomicU64,
    /// The `remote_server` and `source` its entities are counted under; none in tests.
    source: Option<SyncSource>,
}

impl DeploymentReport {
    pub fn new(source: SyncSource) -> Self {
        Self {
            source: Some(source),
            ..Self::default()
        }
    }

    /// An entity read from the source and handed to the deployer.
    pub fn record_streamed(&self, entity_type: &str) {
        if let Some(source) = &self.source {
            source.streamed(entity_type);
        }
    }

    /// An entity the deployer skipped: accounted for without a deployment.
    pub fn record_skipped(&self) {
        if let Some(source) = &self.source {
            source.processed();
        }
    }

    pub fn scheduled(&self) -> u64 {
        self.scheduled.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn acknowledged(&self) -> u64 {
        self.acknowledged.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Entities of THIS report dropped with no durable record anywhere. Attributed per report so a
    /// loss in one stream does not force every concurrent pass to hold back, the way comparing the
    /// deployer's global counter did: during the straggler retry that global check ran concurrently
    /// with live streams, and any loss anywhere marked every snapshot in the pass failed forever.
    pub fn lost(&self) -> u64 {
        self.lost.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Counted on the same code paths that bump the deployers' global `lost` counters, which
    /// remain as process-wide metrics only.
    pub fn record_lost(&self) {
        self.lost.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Counted when an entity is handed to the deployer, before any await: a synchronous
    /// completion acknowledging first would let acknowledged briefly exceed scheduled and
    /// make an incomplete run look complete.
    pub fn record_scheduled(&self) {
        self.scheduled
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn record_acknowledged(&self) {
        self.acknowledged
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(source) = &self.source {
            source.processed();
        }
    }

    /// Only meaningful after the deployer has drained (`on_idle`), like upstream's post-drain
    /// processed-marker re-check.
    pub fn is_complete(&self) -> bool {
        self.acknowledged() >= self.scheduled()
    }
}

#[derive(Debug, Clone)]
pub struct BatchDeployerConfig {
    /// The old `CONCURRENT_SYNC_DOWNLOADS`.
    pub content_download_concurrency: usize,
    pub ignored_types: HashSet<String>,
    pub profile_max_age_ms: i64,
    pub max_queue_depth: usize,
}

impl Default for BatchDeployerConfig {
    fn default() -> Self {
        Self {
            content_download_concurrency: 200,
            ignored_types: HashSet::new(),
            profile_max_age_ms: 31_536_000_000,
            max_queue_depth: 1000,
        }
    }
}

/// One "Sync progress" line per [`SUMMARY_EVERY`] in place of a line per entity: a bootstrap
/// is hundreds of thousands of deployments, and journald's rate limit dropped the per-entity
/// lines wholesale (22k in one burst), so the per-entity outcome is `debug` and the summary
/// carries the totals, what is in flight and the rate since the previous summary. Whichever
/// completion crosses the boundary writes it, elapsed-gated the way the pointer-changes
/// heartbeat is.
struct SyncProgress {
    synced: AtomicU64,
    failed: AtomicU64,
    clock: parking_lot::Mutex<SummaryClock>,
}

const SUMMARY_EVERY: Duration = Duration::from_secs(60);

/// When a summary is due and the rate it reports; pure, so the gate is testable without
/// waiting a minute.
#[derive(Debug, Clone, Copy)]
struct SummaryClock {
    last_at: Instant,
    last_synced: u64,
}

impl SummaryClock {
    fn new(now: Instant) -> Self {
        Self {
            last_at: now,
            last_synced: 0,
        }
    }

    /// `Some(entities per second since the last summary)` once `every` has elapsed, resetting
    /// the clock; `None` before then.
    fn tick(&mut self, now: Instant, synced_total: u64, every: Duration) -> Option<f64> {
        let elapsed = now.saturating_duration_since(self.last_at);
        if elapsed < every {
            return None;
        }
        let rate =
            synced_total.saturating_sub(self.last_synced).approx_f64() / elapsed.as_secs_f64();
        self.last_at = now;
        self.last_synced = synced_total;
        Some(rate)
    }
}

impl SyncProgress {
    fn new() -> Self {
        Self {
            synced: AtomicU64::new(0),
            failed: AtomicU64::new(0),
            clock: parking_lot::Mutex::new(SummaryClock::new(Instant::now())),
        }
    }

    fn maybe_summarize(&self, in_flight: usize, lost: u64, flush_backlog: usize) {
        let Some(mut clock) = self.clock.try_lock() else {
            return;
        };
        let synced_total = self.synced.load(Ordering::Relaxed);
        if let Some(rate) = clock.tick(Instant::now(), synced_total, SUMMARY_EVERY) {
            info!(
                synced_total,
                failed_total = self.failed.load(Ordering::Relaxed),
                lost,
                in_flight,
                flush_backlog,
                entities_per_sec = (rate * 10.0).round() / 10.0,
                "Sync progress"
            );
        }
    }
}

/// An entity's queue slot: released, then `on_idle` woken, even when its task panics. An
/// entity whose outcome was never acknowledged is counted lost, so the sync frontier holds.
struct InFlight {
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    idle_notify: Arc<tokio::sync::Notify>,
    lost: Arc<AtomicU64>,
    report: Option<Arc<DeploymentReport>>,
    acknowledged: bool,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if !self.acknowledged {
            self.lost.fetch_add(1, Ordering::SeqCst);
            if let Some(report) = &self.report {
                report.record_lost();
            }
        }
        drop(self.permit.take());
        self.idle_notify.notify_waiters();
    }
}

pub struct BatchDeployer {
    config: BatchDeployerConfig,
    http_client: crate::http::CheckedRedirectClient,
    storage: Arc<Storage>,
    pool: sqlx::PgPool,
    deployer: Arc<LiveSyncDeployer>,
    failed_store: Arc<LiveFailedDeploymentsStore>,

    content_semaphore: Arc<Semaphore>,
    /// One permit per entity from scheduling to its outcome, `queue_depth` of them: taken
    /// before the task is spawned and dropped once the outcome is recorded, so "in flight" is
    /// the permits out and no scheduler can read a stale count and overshoot the depth, which
    /// the atomic's check-then-add let every concurrent caller do at once.
    queue: Arc<Semaphore>,
    queue_depth: usize,
    idle_notify: Arc<tokio::sync::Notify>,
    servers: CurrentDownloadPeers,
    cancel: CancellationToken,
    lost: Arc<AtomicU64>,
    progress: Arc<SyncProgress>,
}

impl BatchDeployer {
    /// `pool` answers the "already deployed" probe, asked for every record in scope.
    pub fn new(
        config: BatchDeployerConfig,
        http_client: crate::http::CheckedRedirectClient,
        storage: Arc<Storage>,
        pool: sqlx::PgPool,
        deployer: Arc<LiveSyncDeployer>,
        failed_store: Arc<LiveFailedDeploymentsStore>,
    ) -> Self {
        let content_concurrency = config.content_download_concurrency;
        let queue_depth = config.max_queue_depth.max(1);
        BatchDeployer {
            config,
            http_client,
            storage,
            pool,
            deployer,
            failed_store,
            content_semaphore: Arc::new(Semaphore::new(content_concurrency)),
            queue: Arc::new(Semaphore::new(queue_depth)),
            queue_depth,
            idle_notify: Arc::new(tokio::sync::Notify::new()),
            servers: Default::default(),
            cancel: CancellationToken::new(),
            lost: Arc::new(AtomicU64::new(0)),
            progress: Arc::new(SyncProgress::new()),
        }
    }

    /// Entities dropped with no durable record anywhere (both writes failed), including those lost
    /// by a failed batch flush inside the underlying deployer. Callers snapshot this before a phase
    /// and compare after draining -- any growth means the sync frontier must not advance, because
    /// nothing will re-deliver those entities.
    pub fn lost_count(&self) -> u64 {
        self.lost.load(Ordering::SeqCst) + self.deployer.lost_count()
    }

    /// Entities scheduled whose outcome is not yet recorded.
    pub fn in_flight(&self) -> usize {
        self.queue_depth - self.queue.available_permits()
    }

    /// Replaces the eligible peers, including for deployments already queued.
    pub(crate) async fn set_peers(&self, servers: Vec<String>) {
        *self.servers.write().await = servers;
    }

    pub(crate) fn cancel_pending(&self) {
        self.queue.close();
        self.cancel.cancel();
    }

    /// Ignored types and profiles older than `profile_max_age_ms` are never deployed.
    fn out_of_scope(&self, entity: &SyncDeployment, now_ms: i64) -> Option<Skip> {
        if self.config.ignored_types.contains(&entity.entity_type) {
            Some(Skip::IgnoredType)
        } else if entity.entity_type == "profile"
            && entity.entity_timestamp < now_ms - self.config.profile_max_age_ms
        {
            Some(Skip::OldProfile)
        } else {
            None
        }
    }

    pub async fn schedule_entity_deployment(
        &self,
        entity: SyncDeployment,
        advertising_peers: &[String],
        report: Option<&Arc<DeploymentReport>>,
    ) -> Result<(), SyncError> {
        if let Some(skip) = self.out_of_scope(&entity, chrono::Utc::now().timestamp_millis()) {
            skipped(&entity, skip, report);
            return Ok(());
        }
        let deployed =
            is_entity_deployed(&self.pool, &entity.entity_id, entity.entity_timestamp).await?;
        crate::series::deployed_entity_checked(deployed, 1);
        if deployed {
            skipped(&entity, Skip::AlreadyDeployed, report);
            return Ok(());
        }
        self.schedule_undeployed(entity, advertising_peers, report)
            .await
    }

    /// The records of `records` that [`Self::schedule_entity_deployment`] would not skip, with
    /// one database probe for the whole batch instead of a pooled round trip each: per-record
    /// probes from a snapshot pass held most of the pool while the flushes waited.
    /// On Err `records` holds every in-scope record, unprobed.
    pub async fn retain_undeployed(
        &self,
        records: &mut Vec<SyncDeployment>,
        report: Option<&Arc<DeploymentReport>>,
    ) -> Result<(), SyncError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        records.retain(|entity| match self.out_of_scope(entity, now_ms) {
            Some(skip) => {
                skipped(entity, skip, report);
                false
            }
            None => true,
        });
        if records.is_empty() {
            return Ok(());
        }
        let probes: Vec<(&str, Timestamp)> = records
            .iter()
            .map(|e| (e.entity_id.as_str(), e.entity_timestamp))
            .collect();
        let deployed = deployed_entity_ids(&self.pool, &probes).await?;
        let checked = records.len();
        records.retain(|e| {
            let known = deployed.contains(&e.entity_id);
            if known {
                skipped(e, Skip::AlreadyDeployed, report);
            }
            !known
        });
        crate::series::deployed_entity_checked(true, checked - records.len());
        crate::series::deployed_entity_checked(false, records.len());
        Ok(())
    }

    /// Schedules `entity` with no already-deployed probe: the caller ran
    /// [`Self::retain_undeployed`] over it.
    pub async fn schedule_undeployed(
        &self,
        entity: SyncDeployment,
        advertising_peers: &[String],
        report: Option<&Arc<DeploymentReport>>,
    ) -> Result<(), SyncError> {
        let slot = self
            .queue
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| SyncError::Stopped)?;

        let http_client = self.http_client.clone();
        let storage = self.storage.clone();
        let deployer = self.deployer.clone();
        let failed_store = self.failed_store.clone();
        let content_semaphore = self.content_semaphore.clone();
        let queue = self.queue.clone();
        let queue_depth = self.queue_depth;
        let idle_notify = self.idle_notify.clone();
        let lost = self.lost.clone();
        let progress = self.progress.clone();
        let servers = DownloadPeers::current(advertising_peers, self.servers.clone());
        let report = report.cloned();

        if let Some(report) = &report {
            report.record_scheduled();
        }

        let pending = metrics::InFlight::deployment(&entity.entity_type);
        let mut slot = InFlight {
            permit: Some(slot),
            idle_notify,
            lost: lost.clone(),
            report: report.clone(),
            acknowledged: false,
        };
        let task = async move {
            let result = super::deploy_remote_entity::deploy_entity_streaming(
                super::deploy_remote_entity::ContentSource {
                    client: &http_client,
                    storage,
                    servers,
                    content_semaphore,
                },
                deployer.as_ref(),
                super::deploy_remote_entity::RemoteDeployment {
                    entity_id: &entity.entity_id,
                    entity_type: &entity.entity_type,
                    auth_chain: &entity.auth_chain,
                    context: DeploymentContext::Synced,
                    report: report.as_ref(),
                    retry_state: None,
                    discard_overtaken: false,
                },
            )
            .await;

            let acknowledged = match result {
                Ok(()) => {
                    progress.synced.fetch_add(1, Ordering::Relaxed);
                    debug!(
                        entity_id = %entity.entity_id,
                        entity_type = %entity.entity_type,
                        "Synced deployment successful"
                    );
                    true
                }
                Err(e) => {
                    progress.failed.fetch_add(1, Ordering::Relaxed);
                    warn!(
                        entity_id = %entity.entity_id,
                        entity_type = %entity.entity_type,
                        error = %e,
                        "Entity deployment failed"
                    );
                    match failed_store
                        .report_failure(FailedDeployment {
                            entity_type: entity.entity_type.clone(),
                            entity_id: entity.entity_id.clone(),
                            reason: e.failure_reason(),
                            auth_chain: entity.auth_chain.clone(),
                            error_description: e.to_string(),
                            failure_timestamp: chrono::Utc::now().timestamp_millis(),
                            snapshot_hash: None,
                            retry_count: 0,
                            next_retry_at: 0,
                        })
                        .await
                    {
                        Ok(()) => true,
                        Err(record_err) => {
                            error!(
                                entity_id = %entity.entity_id,
                                error = %record_err,
                                "Failed deployment could not be recorded in failed_deployments; \
                                 holding the sync frontier back"
                            );
                            false
                        }
                    }
                }
            };

            if acknowledged && let Some(report) = &report {
                report.record_acknowledged();
            }

            slot.acknowledged = acknowledged;
            drop((slot, pending));
            progress.maybe_summarize(
                queue_depth - queue.available_permits(),
                lost.load(Ordering::SeqCst) + deployer.lost_count(),
                deployer.flush_backlog(),
            );
        };
        tokio::spawn(self.cancel.clone().run_until_cancelled_owned(task));

        Ok(())
    }

    /// Waits for every scheduled entity to finish, then flushes the batching deployer.
    pub async fn on_idle(&self) -> Result<(), SyncError> {
        loop {
            let notified = self.idle_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.queue.available_permits() == self.queue_depth {
                self.deployer.flush().await?;
                return Ok(());
            }
            notified.await;
        }
    }

    pub async fn prepare_for_deployments_in(
        &self,
        _time_ranges: &[TimeRange],
    ) -> Result<(), SyncError> {
        Ok(())
    }
}

/// A skipped entity counts as processed, as upstream acknowledged an ignored one at once.
fn skipped(entity: &SyncDeployment, skip: Skip, report: Option<&Arc<DeploymentReport>>) {
    metrics::skipped(&entity.entity_type, skip);
    if let Some(report) = report {
        report.record_skipped();
    }
}

#[allow(
    clippy::cast_possible_wrap,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::hash_bytes_v1;
    use crate::sync_test_support::{
        signed_chain, signed_chain_behind_contract, spawn_content_server, temp_storage, test_pool,
        unique,
    };
    use futures::FutureExt;

    #[test]
    fn the_summary_is_due_once_per_interval_and_reports_the_rate_since_the_last() {
        let t0 = Instant::now();
        let every = Duration::from_secs(60);
        let mut clock = SummaryClock::new(t0);
        assert_eq!(clock.tick(t0 + Duration::from_secs(30), 10, every), None);
        let rate = clock
            .tick(t0 + Duration::from_secs(60), 120, every)
            .unwrap();
        assert!((rate - 2.0).abs() < 1e-9, "{rate}");
        assert_eq!(clock.tick(t0 + Duration::from_secs(90), 200, every), None);
        let rate = clock
            .tick(t0 + Duration::from_secs(150), 200, every)
            .unwrap();
        assert!((rate - 80.0 / 90.0).abs() < 1e-9, "{rate}");
        assert_eq!(
            clock.tick(t0 + Duration::from_secs(210), 100, every),
            Some(0.0),
            "a counter that went backwards never yields a negative rate"
        );
    }

    #[test]
    fn a_report_is_complete_only_once_everything_scheduled_is_acknowledged() {
        let report = DeploymentReport::default();
        assert!(report.is_complete(), "nothing scheduled, nothing owed");
        report.record_scheduled();
        report.record_scheduled();
        assert!(!report.is_complete());
        report.record_acknowledged();
        report.record_lost();
        assert!(!report.is_complete());
        assert_eq!(
            (report.scheduled(), report.acknowledged(), report.lost()),
            (2, 1, 1)
        );
        report.record_acknowledged();
        assert!(report.is_complete());
    }

    async fn cleanup(pool: &sqlx::PgPool, prefix: &str) {
        let like = format!("{prefix}%");
        for sql in [
            "DELETE FROM content.content_files WHERE deployment IN (SELECT id FROM content.deployments WHERE entity_id LIKE $1)",
            "DELETE FROM content.active_pointers WHERE pointer LIKE $1",
            "DELETE FROM content.deployments WHERE entity_id LIKE $1",
            "DELETE FROM content.failed_deployments WHERE entity_id LIKE $1",
        ] {
            sqlx::query(sql).bind(&like).execute(pool).await.unwrap();
        }
    }

    /// The peer serves one entity file whose id is its real CID. Announced with a chain signed
    /// for something else it becomes a failed_deployments row with the verification reason;
    /// announced again with its own chain it becomes a deployment row, and the transaction that
    /// writes it clears the failure record. The report accounts for both.
    #[tokio::test]
    async fn announced_entities_land_as_rows_or_as_recorded_failures() {
        let Some(pool) = test_pool(3).await else {
            return;
        };
        let prefix = unique();
        let pointer = format!("{prefix}:0,0");
        let body = serde_json::to_vec(&serde_json::json!({
            "version": "v3", "type": "scene", "pointers": [pointer], "timestamp": 1_000,
            "content": [], "metadata": {"p": prefix}
        }))
        .unwrap();
        let entity_id = hash_bytes_v1(&body);
        let (base, server) = spawn_content_server(body, None).await;
        let (storage, tmp) = temp_storage("batch").await;
        let deployer = Arc::new(LiveSyncDeployer::new(
            pool.clone(),
            storage.clone(),
            2,
            crate::sync_deployer::SyncValidation::AuthChainOnly,
        ));
        let batch = BatchDeployer::new(
            BatchDeployerConfig {
                ignored_types: HashSet::from(["outfits".to_string()]),
                ..Default::default()
            },
            crate::sync::test_sync_client(reqwest::Client::new()),
            storage,
            pool.clone(),
            deployer,
            Arc::new(LiveFailedDeploymentsStore::new(pool.clone())),
        );
        batch.set_peers(vec![base.clone()]).await;
        let (_metrics, handle) = crate::sync::metrics::local_recorder();
        let report = Arc::new(DeploymentReport::new(
            crate::sync::metrics::SyncSource::pointer_changes(&base),
        ));
        let announce = |id: String, entity_type: String, chain_for: String| async move {
            SyncDeployment {
                entity_id: id,
                entity_type,
                pointers: vec![],
                auth_chain: signed_chain(&chain_for).await,
                entity_timestamp: 1_000,
                local_timestamp: None,
            }
        };

        let forged = format!("{prefix}-forged");
        batch
            .schedule_entity_deployment(
                announce(entity_id.clone(), "scene".into(), forged.clone()).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        batch
            .schedule_entity_deployment(
                announce(
                    format!("{prefix}-ignored"),
                    "outfits".into(),
                    forged.clone(),
                )
                .await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        batch.on_idle().await.unwrap();
        let recorded = || async {
            sqlx::query_as::<_, (String, String)>(
                "SELECT reason, error_description FROM content.failed_deployments \
                 WHERE entity_id = $1",
            )
            .bind(&entity_id)
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let failed = recorded().await;
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, "Deployment rejected");
        assert!(
            failed[0].1.contains("auth chain verification failed"),
            "{}",
            failed[0].1
        );
        assert_eq!(
            (report.scheduled(), report.acknowledged(), report.lost()),
            (1, 1, 0)
        );

        batch
            .schedule_entity_deployment(
                announce(entity_id.clone(), "scene".into(), entity_id.clone()).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        batch.on_idle().await.unwrap();

        assert_eq!(batch.in_flight(), 0);
        assert_eq!(
            (report.scheduled(), report.acknowledged(), report.lost()),
            (2, 2, 0)
        );
        assert!(report.is_complete());
        assert_eq!(batch.lost_count(), 0);
        assert!(is_entity_deployed(&pool, &entity_id, 1_000).await.unwrap());
        assert!(recorded().await.is_empty(), "the write cleared the record");

        batch
            .schedule_entity_deployment(
                announce(entity_id.clone(), "scene".into(), entity_id.clone()).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        assert_eq!(
            report.scheduled(),
            2,
            "a deployed entity is skipped by the database probe"
        );
        // Processed: the recorded failure, the ignored type, the deployment and the skip.
        let origin = crate::sync::metrics::remote_server(&base);
        let rendered = handle.render();
        for (series, value) in [
            (
                format!(
                    "dcl_entities_deployments_processed_total{{remote_server=\"{origin}\",source=\"pointer-changes\"}}"
                ),
                4.0,
            ),
            ("dcl_ignored_sync_deployments".into(), 2.0),
            ("entity_already_stored{entityType=\"scene\"}".into(), 1.0),
            ("entity_download_success{entityType=\"scene\"}".into(), 2.0),
            (
                "entity_deployment_success{entityType=\"scene\"}".into(),
                1.0,
            ),
            (
                "entity_deployment_failure{entityType=\"scene\",retryable=\"true\"}".into(),
                1.0,
            ),
            (
                "dcl_deployment_time_count{entity_type=\"scene\",failed=\"true\"}".into(),
                1.0,
            ),
            (
                "dcl_pending_deployment_gauge{entity_type=\"scene\"}".into(),
                0.0,
            ),
            (
                "dcl_pending_download_gauge{entity_type=\"scene\"}".into(),
                0.0,
            ),
            ("download_queue_pending".into(), 0.0),
        ] {
            let got = crate::sync::metrics::sample(&rendered, &series);
            assert_eq!(got, Some(value), "{series}:\n{rendered}");
        }
        let bytes = format!("dcl_content_download_bytes_total{{remote_server=\"{origin}\"}}");
        assert!(
            crate::sync::metrics::sample(&rendered, &bytes).is_some_and(|b| b > 0.0),
            "{bytes}:\n{rendered}"
        );

        // One check per record of a batch: the deployed one hits, the others miss.
        let checks = |rendered: &str, hit| {
            crate::series::test_support::sample(
                rendered,
                crate::series::DEPLOYED_ENTITY_CHECKS.descriptor.name,
                &[("hit", hit)],
            )
            .unwrap_or(0.0)
        };
        let before = [checks(&rendered, "true"), checks(&rendered, "false")];
        let mut records = vec![
            announce(entity_id.clone(), "scene".into(), entity_id.clone()).await,
            announce(format!("{prefix}-new"), "scene".into(), entity_id.clone()).await,
            announce(format!("{prefix}-other"), "scene".into(), entity_id.clone()).await,
        ];
        batch.retain_undeployed(&mut records, None).await.unwrap();
        assert_eq!(records.len(), 2, "the deployed record is dropped");
        let rendered = handle.render();
        assert_eq!(
            [checks(&rendered, "true"), checks(&rendered, "false")],
            [before[0] + 1.0, before[1] + 2.0],
            "{rendered}"
        );

        server.abort();
        sqlx::query("DELETE FROM content.failed_deployments WHERE entity_id = $1")
            .bind(&entity_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM content.deployments WHERE entity_id = $1")
            .bind(&entity_id)
            .execute(&pool)
            .await
            .unwrap();
        cleanup(&pool, &prefix).await;
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        pool.close().await;
    }

    /// A scene row of `entity_id` at entity timestamp 1 s, committed the way a writer other
    /// than this deployer commits it: a local deploy, another process, an older binary.
    async fn insert_deployment(pool: &sqlx::PgPool, entity_id: &str, pointer: &str) {
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
                entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain)
             VALUES ('0x0000000000000000000000000000000000000001', 'v3', 'scene', $1, '{}',
                     to_timestamp(1), ARRAY[$2], now(), '[]')",
        )
        .bind(entity_id)
        .bind(pointer)
        .execute(pool)
        .await
        .unwrap();
    }

    /// A scene announced at entity timestamp 1 s.
    async fn announced_scene(entity_id: &str) -> SyncDeployment {
        SyncDeployment {
            entity_id: entity_id.to_string(),
            entity_type: "scene".into(),
            pointers: vec![],
            auth_chain: signed_chain(entity_id).await,
            entity_timestamp: 1_000,
            local_timestamp: None,
        }
    }

    /// A deployer whose peer answers every file with a body no announced id hashes to, so
    /// whatever is scheduled ends as a recorded failure.
    async fn probing_deployer(pool: &sqlx::PgPool) -> (BatchDeployer, String, Cleanup) {
        let (base, server) = spawn_content_server(b"not an entity".to_vec(), None).await;
        let (storage, tmp) = temp_storage("probe").await;
        let deployer = Arc::new(LiveSyncDeployer::new(
            pool.clone(),
            storage.clone(),
            2,
            crate::sync_deployer::SyncValidation::AuthChainOnly,
        ));
        let batch = BatchDeployer::new(
            BatchDeployerConfig::default(),
            crate::sync::test_sync_client(reqwest::Client::new()),
            storage,
            pool.clone(),
            deployer,
            Arc::new(LiveFailedDeploymentsStore::new(pool.clone())),
        );
        batch.set_peers(vec![base.clone()]).await;
        (batch, base, Cleanup { server, tmp })
    }

    struct Cleanup {
        server: tokio::task::JoinHandle<()>,
        tmp: std::path::PathBuf,
    }

    impl Cleanup {
        async fn run(self, pool: &sqlx::PgPool, prefix: &str) {
            self.server.abort();
            cleanup(pool, prefix).await;
            let _ = tokio::fs::remove_dir_all(&self.tmp).await;
        }
    }

    /// The probe's counter by its `hit` label, and `entity_already_stored` for scenes.
    fn probe_counts(handle: &dcl_metrics::PrometheusHandle) -> [f64; 3] {
        let rendered = handle.render();
        let checks = |hit| {
            crate::series::test_support::sample(
                &rendered,
                crate::series::DEPLOYED_ENTITY_CHECKS.descriptor.name,
                &[("hit", hit)],
            )
            .unwrap_or(0.0)
        };
        let stored =
            crate::sync::metrics::sample(&rendered, "entity_already_stored{entityType=\"scene\"}")
                .unwrap_or(0.0);
        [checks("true"), checks("false"), stored]
    }

    /// With no filter in front of the probe, a deployer built over a table that already holds
    /// an entity skips it on both paths: one record at a time it counts it already stored and
    /// schedules nothing; in a batch it drops it. A new entity goes on through both, and each
    /// record counts one probe, `hit` as the table answers.
    #[tokio::test]
    async fn an_entity_already_deployed_is_skipped_without_a_seed() {
        let Some(pool) = test_pool(3).await else {
            return;
        };
        let prefix = unique();
        let stored = format!("{prefix}-stored");
        let new = format!("{prefix}-new");
        insert_deployment(&pool, &stored, &format!("{prefix}:0,0")).await;
        let (batch, base, cleanup) = probing_deployer(&pool).await;
        let (_metrics, handle) = crate::sync::metrics::local_recorder();
        let report = Arc::new(DeploymentReport::new(SyncSource::pointer_changes(&base)));

        batch
            .schedule_entity_deployment(
                announced_scene(&stored).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        assert_eq!(report.scheduled(), 0, "the stored entity is not scheduled");
        assert_eq!(probe_counts(&handle), [1.0, 0.0, 1.0]);

        let mut records = vec![announced_scene(&stored).await, announced_scene(&new).await];
        batch.retain_undeployed(&mut records, None).await.unwrap();
        let kept: Vec<&str> = records.iter().map(|r| r.entity_id.as_str()).collect();
        assert_eq!(kept, [new.as_str()], "the batch drops the stored entity");
        assert_eq!(probe_counts(&handle), [2.0, 1.0, 2.0]);

        batch
            .schedule_entity_deployment(
                announced_scene(&new).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        assert_eq!(report.scheduled(), 1, "the new entity is scheduled");
        assert_eq!(probe_counts(&handle), [2.0, 2.0, 2.0]);
        batch.on_idle().await.unwrap();

        cleanup.run(&pool, &prefix).await;
        pool.close().await;
    }

    /// A row another writer commits after the deployer was built, and after the deployer
    /// already answered "not deployed" for it, is skipped the next time it is announced, on
    /// both paths: every probe reads the table, nothing remembers an earlier answer.
    #[tokio::test]
    async fn a_row_committed_after_the_deployer_started_is_skipped() {
        let Some(pool) = test_pool(3).await else {
            return;
        };
        let prefix = unique();
        let late = format!("{prefix}-late");
        let (batch, base, cleanup) = probing_deployer(&pool).await;
        let (_metrics, handle) = crate::sync::metrics::local_recorder();
        let report = Arc::new(DeploymentReport::new(SyncSource::pointer_changes(&base)));

        let mut records = vec![announced_scene(&late).await];
        batch.retain_undeployed(&mut records, None).await.unwrap();
        assert_eq!(records.len(), 1, "not in the table yet");

        insert_deployment(&pool, &late, &format!("{prefix}:0,0")).await;

        batch.retain_undeployed(&mut records, None).await.unwrap();
        assert!(
            records.is_empty(),
            "the batch drops the row committed since"
        );
        batch
            .schedule_entity_deployment(
                announced_scene(&late).await,
                std::slice::from_ref(&base),
                Some(&report),
            )
            .await
            .unwrap();
        assert_eq!(report.scheduled(), 0, "the record is not scheduled");
        assert_eq!(probe_counts(&handle), [2.0, 1.0, 2.0]);

        cleanup.run(&pool, &prefix).await;
        pool.close().await;
    }

    /// The address of the sync tests' signing key.
    const TEST_SIGNER: &str = "0xf39fd6e51aad88f6f4ce6ab8827279cfffb92266";
    const CONTRACT_SIGNER: &str = "0x0000000000000000000000000000000000000002";

    enum Chain {
        Signed,
        BehindContract,
    }

    struct SyncOutcome {
        deployed: bool,
        active: Option<String>,
        failure: Option<(i32, String)>,
        /// The retry worker would pick the failure up now.
        due: bool,
        /// The retry cycle run after the sync, if any.
        retried: Option<crate::sync::retry_failed::RetryStats>,
    }

    /// A contract wallet that refuses today; at a past block it accepts, or cannot answer.
    struct WalletAtBlock {
        answers_at_block: bool,
    }

    #[async_trait::async_trait]
    impl crate::auth::Eip1654Validator for WalletAtBlock {
        async fn validate_signature(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
        ) -> Result<bool, crate::auth::AuthError> {
            Ok(false)
        }

        async fn validate_signature_at_block(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
            block: u64,
        ) -> Result<bool, crate::auth::AuthError> {
            use crate::validator::fake_chain::{GENESIS, INTERVAL};
            // The last block strictly before the entity's exact second.
            assert_eq!(block, ((1_700_000_000 - 1 - GENESIS) / INTERVAL) as u64);
            if self.answers_at_block {
                Ok(true)
            } else {
                Err(crate::auth::AuthError::Eip1654ValidationFailed(
                    "missing trie node".to_string(),
                ))
            }
        }
    }

    /// Syncs one outfits entity on `owner`'s pointer, signed as `chain` says, through a
    /// deployer with the content validator attached and `eip1654` as its contract-wallet
    /// validator. The chain answers block lookups only.
    async fn sync_outfits(
        owner: &str,
        chain: Chain,
        eip1654: Option<Arc<dyn crate::auth::Eip1654Validator>>,
    ) -> Option<SyncOutcome> {
        let blocks =
            crate::validator::fake_chain::serve(|q, _| panic!("unexpected question {q:?}")).await;
        let entity = serde_json::json!({
            "version": "v3", "type": "outfits", "pointers": [format!("{owner}:outfits")],
            "timestamp": 1_700_000_000_000i64, "content": [],
            "metadata": {"outfits": [], "namesForExtraSlots": [], "tag": unique()}
        });
        sync_one(entity, chain, eip1654, over(&blocks)).await
    }

    /// The one content file an entity of these tests may name, already in the store.
    const MODEL: &[u8] = b"glTF";

    /// Syncs `entity` (its first pointer the one checked), signed as `chain` says, through a
    /// deployer with the content validator over `settings` attached. The peer serves only
    /// the entity file; [`MODEL`] is already stored.
    async fn sync_one(
        entity: serde_json::Value,
        chain: Chain,
        eip1654: Option<Arc<dyn crate::auth::Eip1654Validator>>,
        settings: crate::validator::Settings,
    ) -> Option<SyncOutcome> {
        sync_then_retry(entity, chain, eip1654, settings, false, None).await
    }

    /// [`sync_one`], then with `retry` one retry cycle over the failures. Each case has its
    /// own database: pointers can overlap, and a retry cycle walks every due record.
    async fn sync_then_retry(
        entity: serde_json::Value,
        chain: Chain,
        eip1654: Option<Arc<dyn crate::auth::Eip1654Validator>>,
        settings: crate::validator::Settings,
        retry: bool,
        settled: Option<&tokio::sync::Barrier>,
    ) -> Option<SyncOutcome> {
        let database =
            crate::db::scratch::OwnedDatabase::new("sync", crate::db::scratch::Schema::Full, 3)
                .await?;
        let pool = database.pool.clone();
        let pointer = entity["pointers"][0].as_str().unwrap().to_string();
        let entity_type = entity["type"].as_str().unwrap().to_string();
        let timestamp = entity["timestamp"].as_i64().unwrap();
        let body = serde_json::to_vec(&entity).unwrap();
        let entity_id = hash_bytes_v1(&body);
        let auth_chain = match chain {
            Chain::Signed => signed_chain(&entity_id).await,
            Chain::BehindContract => {
                signed_chain_behind_contract(&entity_id, "2099-01-01T00:00:00.000Z").await
            }
        };
        let (base, server) = spawn_content_server(body, None).await;
        let (storage, tmp) = temp_storage("validated").await;
        storage
            .store(&hash_bytes_v1(MODEL), MODEL.into())
            .await
            .unwrap();
        let deployer = Arc::new(LiveSyncDeployer::new(
            pool.clone(),
            storage.clone(),
            2,
            crate::sync_deployer::SyncValidation::Content(Arc::new(
                crate::validator::Sources::new(
                    storage.clone(),
                    crate::http::Outbound::for_tests(),
                    eip1654,
                    settings,
                ),
            )),
        ));
        let failed_store = Arc::new(LiveFailedDeploymentsStore::new(pool.clone()));
        let batch = BatchDeployer::new(
            BatchDeployerConfig::default(),
            crate::sync::test_sync_client(reqwest::Client::new()),
            storage.clone(),
            pool.clone(),
            deployer.clone(),
            failed_store.clone(),
        );
        batch.set_peers(vec![base.clone()]).await;
        batch
            .schedule_entity_deployment(
                SyncDeployment {
                    entity_id: entity_id.clone(),
                    entity_type,
                    pointers: vec![],
                    auth_chain,
                    entity_timestamp: timestamp,
                    local_timestamp: None,
                },
                std::slice::from_ref(&base),
                None,
            )
            .await
            .unwrap();
        batch.on_idle().await.unwrap();
        let retried = if retry {
            let worker = crate::sync::retry_failed::RetryFailedDeployments::new(
                Default::default(),
                crate::sync::test_sync_client(reqwest::Client::new()),
                storage,
                deployer.clone(),
                failed_store,
                Arc::new(tokio::sync::RwLock::new(vec![base.clone()])),
            );
            let stats = worker.execute_retry_cycle().await.unwrap();
            deployer.flush().await.unwrap();
            Some(stats)
        } else {
            None
        };

        if let Some(settled) = settled {
            settled.wait().await;
        }

        let outcome = SyncOutcome {
            deployed: is_entity_deployed(&pool, &entity_id, 0).await.unwrap(),
            active: sqlx::query_scalar(
                "SELECT entity_id FROM content.active_pointers WHERE pointer = $1",
            )
            .bind(&pointer)
            .fetch_optional(&pool)
            .await
            .unwrap(),
            failure: sqlx::query_as(
                "SELECT retry_count, error_description FROM content.failed_deployments \
                 WHERE entity_id = $1",
            )
            .bind(&entity_id)
            .fetch_optional(&pool)
            .await
            .unwrap(),
            due: LiveFailedDeploymentsStore::new(pool.clone())
                .select_due(chrono::Utc::now().timestamp_millis(), 10, None, 10_000)
                .await
                .unwrap()
                .failures
                .iter()
                .any(|f| f.entity_id == entity_id),
            retried,
        };
        let active_is_this = outcome.active.as_deref() == Some(entity_id.as_str());

        server.abort();
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        database.drop().await;
        Some(SyncOutcome {
            active: active_is_this.then_some(entity_id),
            ..outcome
        })
    }

    #[tokio::test]
    async fn a_synced_entity_refused_by_its_access_rule_is_a_failed_deployment_never_active() {
        let other = format!("0x{}", "ab".repeat(20));
        let Some(outcome) = sync_outfits(&other, Chain::Signed, None).await else {
            return;
        };
        assert!(!outcome.deployed);
        assert_eq!(outcome.active, None);
        assert!(!outcome.due, "a refusal is never retried");
        let (retry_count, description) = outcome.failure.expect("recorded as failed");
        assert_eq!(retry_count, 0);
        assert!(
            description.starts_with("Deployment rejected:")
                && description.contains("You can only alter your own outfits"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn a_valid_synced_entity_is_deployed_and_active() {
        let Some(outcome) = sync_outfits(TEST_SIGNER, Chain::Signed, None).await else {
            return;
        };
        assert!(outcome.deployed);
        assert!(outcome.active.is_some());
        assert!(outcome.failure.is_none());
    }

    #[tokio::test]
    async fn a_contract_wallet_link_without_an_eip1654_validator_is_retried_not_accepted() {
        let Some(outcome) = sync_outfits(CONTRACT_SIGNER, Chain::BehindContract, None).await else {
            return;
        };
        assert!(!outcome.deployed);
        assert_eq!(outcome.active, None);
        let (retry_count, description) = outcome.failure.expect("queued for a retry");
        assert_eq!(retry_count, 0);
        assert!(
            description.starts_with("Validation undecided:"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn a_contract_wallet_valid_at_the_entity_block_is_accepted_though_it_refuses_today() {
        let wallet = Arc::new(WalletAtBlock {
            answers_at_block: true,
        });
        let Some(outcome) =
            sync_outfits(CONTRACT_SIGNER, Chain::BehindContract, Some(wallet)).await
        else {
            return;
        };
        assert!(outcome.deployed);
        assert!(outcome.active.is_some());
        assert!(outcome.failure.is_none());
    }

    #[tokio::test]
    async fn concurrent_sync_cases_with_the_same_pointer_keep_their_own_active_entity() {
        let blocks =
            crate::validator::fake_chain::serve(|q, _| panic!("unexpected question {q:?}")).await;
        let entity = || {
            serde_json::json!({
                "version": "v3", "type": "outfits",
                "pointers": [format!("{CONTRACT_SIGNER}:outfits")],
                "timestamp": 1_700_000_000_000i64, "content": [],
                "metadata": {"outfits": [], "namesForExtraSlots": [], "tag": unique()}
            })
        };
        let wallet = Arc::new(WalletAtBlock {
            answers_at_block: true,
        });
        // Observe only after both deployments settle: a shared pointer cannot name both entities.
        let settled = tokio::sync::Barrier::new(2);
        let (first, second) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(
                sync_then_retry(
                    entity(),
                    Chain::BehindContract,
                    Some(wallet.clone()),
                    over(&blocks),
                    false,
                    Some(&settled),
                ),
                sync_then_retry(
                    entity(),
                    Chain::BehindContract,
                    Some(wallet),
                    over(&blocks),
                    false,
                    Some(&settled),
                ),
            )
        })
        .await
        .expect("both sync cases returned");
        let (Some(first), Some(second)) = (first, second) else {
            return;
        };
        for outcome in [&first, &second] {
            assert!(outcome.deployed);
            assert!(
                outcome.active.is_some(),
                "each case keeps its own active entity"
            );
            assert!(outcome.failure.is_none());
        }
    }

    #[tokio::test]
    async fn a_contract_wallet_the_rpc_cannot_judge_at_the_entity_block_is_retried() {
        let wallet = Arc::new(WalletAtBlock {
            answers_at_block: false,
        });
        let Some(outcome) =
            sync_outfits(CONTRACT_SIGNER, Chain::BehindContract, Some(wallet)).await
        else {
            return;
        };
        assert!(!outcome.deployed);
        let (_, description) = outcome.failure.expect("queued for a retry");
        assert!(
            description.starts_with("Validation undecided:"),
            "{description}"
        );
    }

    /// A contract wallet whose call fails at latest and that refuses at past blocks.
    struct FailsLatestRefusesAtBlock;

    #[async_trait::async_trait]
    impl crate::auth::Eip1654Validator for FailsLatestRefusesAtBlock {
        async fn validate_signature(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
        ) -> Result<bool, crate::auth::AuthError> {
            Err(crate::auth::AuthError::Eip1654ValidationFailed(
                "timeout".to_string(),
            ))
        }

        async fn validate_signature_at_block(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
            _block: u64,
        ) -> Result<bool, crate::auth::AuthError> {
            Ok(false)
        }
    }

    /// A synced contract wallet whose call fails at latest and that is refused at the entity
    /// block is undecided and retried, never refused for good.
    #[tokio::test]
    async fn a_contract_wallet_failing_at_latest_and_refused_at_the_entity_block_is_retried() {
        let Some(outcome) = sync_outfits(
            CONTRACT_SIGNER,
            Chain::BehindContract,
            Some(Arc::new(FailsLatestRefusesAtBlock)),
        )
        .await
        else {
            return;
        };
        assert!(!outcome.deployed);
        assert_eq!(outcome.active, None);
        let (retry_count, description) = outcome.failure.expect("queued for a retry");
        assert_eq!(retry_count, 0);
        assert!(
            description.starts_with("Validation undecided:"),
            "{description}"
        );
        assert!(outcome.due, "the retry worker picks it up");
    }

    /// A contract wallet whose every answer panics.
    struct PanickingWallet;

    #[async_trait::async_trait]
    impl crate::auth::Eip1654Validator for PanickingWallet {
        async fn validate_signature(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
        ) -> Result<bool, crate::auth::AuthError> {
            panic!("contract wallet check panicked")
        }

        async fn validate_signature_at_block(
            &self,
            _contract_address: &str,
            _hash: &[u8],
            _signature: &[u8],
            _block: u64,
        ) -> Result<bool, crate::auth::AuthError> {
            panic!("contract wallet check panicked")
        }
    }

    /// A deploy task that panics still lets `on_idle` return, and its entity is a recorded
    /// failure, retried like any other.
    #[tokio::test]
    async fn a_deploy_task_that_panics_is_recorded_as_failed_and_on_idle_returns() {
        let synced = tokio::time::timeout(
            Duration::from_secs(60),
            sync_outfits(
                CONTRACT_SIGNER,
                Chain::BehindContract,
                Some(Arc::new(PanickingWallet)),
            ),
        )
        .await
        .expect("on_idle returned");
        let Some(outcome) = synced else {
            return;
        };
        assert!(!outcome.deployed);
        assert_eq!(outcome.active, None);
        assert!(outcome.due, "retried");
        let (retry_count, description) = outcome.failure.expect("recorded as failed");
        assert_eq!(retry_count, 0);
        assert!(
            description.contains("the deployment panicked: contract wallet check panicked"),
            "{description}"
        );
    }

    /// The retry worker records a deploy that panics again as a spent attempt with a backoff,
    /// and its cycle returns.
    #[tokio::test]
    async fn a_retry_that_panics_spends_an_attempt_and_backs_off() {
        let blocks =
            crate::validator::fake_chain::serve(|q, _| panic!("unexpected question {q:?}")).await;
        let entity = serde_json::json!({
            "version": "v3", "type": "outfits",
            "pointers": [format!("{CONTRACT_SIGNER}:outfits")],
            "timestamp": 1_700_000_000_000i64, "content": [],
            "metadata": {"outfits": [], "namesForExtraSlots": [], "tag": unique()}
        });
        let synced = tokio::time::timeout(
            Duration::from_secs(60),
            sync_then_retry(
                entity,
                Chain::BehindContract,
                Some(Arc::new(PanickingWallet)),
                over(&blocks),
                true,
                None,
            ),
        )
        .await
        .expect("the retry cycle returned");
        let Some(outcome) = synced else {
            return;
        };
        let stats = outcome.retried.expect("a retry cycle ran");
        assert_eq!((stats.succeeded, stats.still_failing), (0, 1));
        assert!(!outcome.deployed);
        assert!(!outcome.due, "backed off");
        let (retry_count, description) = outcome.failure.expect("still recorded");
        assert_eq!(retry_count, 1, "the attempt counts toward the cap");
        assert!(
            description.contains("the deployment panicked: contract wallet check panicked"),
            "{description}"
        );
    }

    fn in_flight(
        queue: &Arc<tokio::sync::Semaphore>,
        report: &Arc<DeploymentReport>,
    ) -> (InFlight, Arc<tokio::sync::Notify>, Arc<AtomicU64>) {
        let idle_notify = Arc::new(tokio::sync::Notify::new());
        let lost = Arc::new(AtomicU64::new(0));
        let slot = InFlight {
            permit: Some(queue.clone().try_acquire_owned().unwrap()),
            idle_notify: idle_notify.clone(),
            lost: lost.clone(),
            report: Some(report.clone()),
            acknowledged: false,
        };
        (slot, idle_notify, lost)
    }

    /// A slot dropped before its outcome was acknowledged (its task unwound) counts the entity
    /// lost, releases the queue and wakes `on_idle`.
    #[test]
    fn an_unacknowledged_slot_counts_lost_releases_the_queue_and_wakes_the_idle_waiter() {
        let queue = Arc::new(tokio::sync::Semaphore::new(1));
        let report = Arc::new(DeploymentReport::default());
        let (slot, idle_notify, lost) = in_flight(&queue, &report);
        let woken = idle_notify.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();
        assert_eq!(queue.available_permits(), 0);

        drop(slot);

        assert_eq!(lost.load(Ordering::SeqCst), 1);
        assert_eq!(report.lost(), 1);
        assert_eq!(queue.available_permits(), 1);
        assert!(woken.now_or_never().is_some(), "on_idle woken");
    }

    #[test]
    fn an_acknowledged_slot_counts_nothing_lost() {
        let queue = Arc::new(tokio::sync::Semaphore::new(1));
        let report = Arc::new(DeploymentReport::default());
        let (mut slot, idle_notify, lost) = in_flight(&queue, &report);
        let woken = idle_notify.notified();
        tokio::pin!(woken);
        woken.as_mut().enable();

        slot.acknowledged = true;
        drop(slot);

        assert_eq!((lost.load(Ordering::SeqCst), report.lost()), (0, 0));
        assert_eq!(queue.available_permits(), 1);
        assert!(woken.now_or_never().is_some(), "on_idle woken");
    }

    /// Mainnet contracts over `chain` on both layers.
    fn over(chain: &crate::validator::fake_chain::FakeChain) -> crate::validator::Settings {
        crate::validator::Settings {
            eth_network: "mainnet".into(),
            l1_rpc_url: Some(chain.url.clone()),
            l2_rpc_url: Some(chain.url.clone()),
            ..Default::default()
        }
    }

    /// A day ago: well inside the fake chain, well before its head.
    fn a_day_ago() -> i64 {
        chrono::Utc::now().timestamp_millis() - 86_400_000
    }

    /// A scene on one parcel no other test uses.
    fn scene_at(timestamp: i64) -> (serde_json::Value, (i64, i64)) {
        let n = u64::from_str_radix(&unique()[..8], 16).unwrap();
        let parcel = (100 + (n % 50) as i64, -100 - ((n >> 8) % 50) as i64);
        let pointer = format!("{},{}", parcel.0, parcel.1);
        let entity = serde_json::json!({
            "version": "v3", "type": "scene", "pointers": [pointer], "timestamp": timestamp,
            "content": [],
            "metadata": {"main": "bin/index.js", "scene": {"base": pointer, "parcels": [pointer]}, "tag": unique()}
        });
        (entity, parcel)
    }

    /// The LAND the test signer held up to `held_until` (a block), nothing after.
    fn land_held_until(
        parcel: (i64, i64),
        held_until: Option<u64>,
    ) -> impl Fn(&crate::validator::fake_chain::Query, u64) -> crate::validator::fake_chain::Reply
    + Send
    + Sync
    + 'static {
        use crate::validator::fake_chain::{Query, Reply};
        move |q, block| match q {
            Query::Land { sender, x, y, .. } => Reply::Yes(
                sender.to_string().to_lowercase() == TEST_SIGNER
                    && (*x, *y) == parcel
                    && held_until.is_some_and(|b| block <= b),
            ),
            other => panic!("unexpected question {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_synced_scene_is_judged_by_the_land_its_signer_held_at_the_entity_block() {
        use crate::validator::fake_chain::{self, at_deployment};
        let timestamp = a_day_ago();

        let (entity, parcel) = scene_at(timestamp);
        let chain =
            fake_chain::serve(land_held_until(parcel, Some(at_deployment(timestamp)))).await;
        let Some(sold_since) = sync_one(entity, Chain::Signed, None, over(&chain)).await else {
            return;
        };
        assert!(sold_since.deployed, "held then, sold since");
        assert!(sold_since.active.is_some());
        assert!(sold_since.failure.is_none());
        assert!(
            chain
                .calls()
                .iter()
                .filter_map(|c| c.strip_prefix("eth_call@"))
                .all(|b| b.parse::<u64>().unwrap() <= at_deployment(timestamp)),
            "never asked about today: {:?}",
            chain.calls()
        );

        let (entity, parcel) = scene_at(timestamp);
        let chain = fake_chain::serve(land_held_until(parcel, None)).await;
        let never = sync_one(entity, Chain::Signed, None, over(&chain))
            .await
            .unwrap();
        assert!(!never.deployed);
        assert_eq!(never.active, None);
        let (_, description) = never.failure.expect("recorded as failed");
        assert!(
            description.starts_with("Deployment rejected:")
                && description.contains("does not have access to the following parcel"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn the_check_after_the_download_reuses_the_access_the_check_before_it_passed() {
        use crate::validator::fake_chain::{self, at_deployment};
        let Some(pool) = test_pool(1).await else {
            return;
        };
        let timestamp = a_day_ago();
        let (entity, parcel) = scene_at(timestamp);
        let chain =
            fake_chain::serve(land_held_until(parcel, Some(at_deployment(timestamp)))).await;
        let (storage, tmp) = temp_storage("access-passed").await;
        let deployer = LiveSyncDeployer::new(
            pool.clone(),
            storage.clone(),
            1,
            crate::sync_deployer::SyncValidation::Content(Arc::new(
                crate::validator::Sources::new(
                    storage,
                    crate::http::Outbound::for_tests(),
                    None,
                    over(&chain),
                ),
            )),
        );
        let body = serde_json::to_vec(&entity).unwrap();
        let id = hash_bytes_v1(&body);
        let auth = signed_chain(&id).await;
        let eth_calls = || {
            chain
                .calls()
                .iter()
                .filter(|c| c.starts_with("eth_call"))
                .count()
        };
        let verify = |content| deployer.verify_entity(&body, &id, &auth, content);

        verify(crate::validator::SyncedContent::Pending)
            .await
            .unwrap();
        let asked = eth_calls();
        assert!(asked > 0);
        verify(crate::validator::SyncedContent::Fetched)
            .await
            .unwrap();
        assert_eq!(eth_calls(), asked, "the access already passed");
        verify(crate::validator::SyncedContent::Fetched)
            .await
            .unwrap();
        assert!(eth_calls() > asked, "taken once: a later check asks again");
        let _ = tokio::fs::remove_dir_all(&tmp).await;
        pool.close().await;
    }

    #[tokio::test]
    async fn a_synced_collection_item_is_judged_by_the_collection_at_the_entity_block() {
        use crate::validator::fake_chain::{self, Query, Reply, at_deployment};
        let timestamp = a_day_ago();
        let item = |collection: &str| {
            let pointer = format!("urn:decentraland:matic:collections-v2:{collection}:3");
            serde_json::json!({
                "version": "v3", "type": "wearable", "pointers": [pointer], "timestamp": timestamp,
                "content": [{"file": "male/hat.glb", "hash": hash_bytes_v1(MODEL)}],
                "metadata": {
                    "id": pointer, "name": "hat", "description": "",
                    "i18n": [{"code": "en", "text": "Hat"}],
                    "thumbnail": "thumbnail.png", "image": "image.png",
                    "collectionAddress": collection, "rarity": "epic",
                    "data": {
                        "replaces": [], "hides": [], "tags": ["hat"], "category": "hat",
                        "representations": [{
                            "bodyShapes": ["urn:decentraland:off-chain:base-avatars:BaseMale"],
                            "mainFile": "male/hat.glb", "contents": ["male/hat.glb"],
                            "overrideHides": [], "overrideReplaces": []
                        }]
                    },
                    "tag": unique()
                }
            })
        };
        let editor_until = |until: Option<u64>| {
            move |q: &Query, block: u64| match q {
                Query::Wearable { sender, .. } => Reply::Yes(
                    sender.to_string().to_lowercase() == TEST_SIGNER
                        && until.is_some_and(|b| block <= b),
                ),
                other => panic!("unexpected question {other:?}"),
            }
        };

        let collection = format!("0x{}", &unique().repeat(2)[..40]);
        let chain = fake_chain::serve(editor_until(Some(at_deployment(timestamp)))).await;
        let Some(then) = sync_one(item(&collection), Chain::Signed, None, over(&chain)).await
        else {
            return;
        };
        assert!(then.deployed, "an editor then, approved since");
        assert!(then.failure.is_none());

        let collection = format!("0x{}", &unique().repeat(2)[..40]);
        let chain = fake_chain::serve(editor_until(None)).await;
        let never = sync_one(item(&collection), Chain::Signed, None, over(&chain))
            .await
            .unwrap();
        assert!(!never.deployed);
        let (_, description) = never.failure.expect("recorded as failed");
        assert!(
            description.starts_with("Deployment rejected:")
                && description.contains("does not have access to the following item"),
            "{description}"
        );
    }

    #[tokio::test]
    async fn a_synced_entity_a_pruned_rpc_cannot_judge_is_undecided_and_retried() {
        use crate::validator::fake_chain::{self, Reply};
        let (entity, _) = scene_at(a_day_ago());
        let pruned = fake_chain::serve(|_, _| Reply::Fail).await;
        let Some(outcome) = sync_one(entity, Chain::Signed, None, over(&pruned)).await else {
            return;
        };
        assert!(!outcome.deployed);
        let (retry_count, description) = outcome.failure.expect("queued for a retry");
        assert_eq!(retry_count, 0);
        // The RPC's error is logged; the public record carries the fixed sentence.
        assert!(
            description.starts_with("Validation undecided:")
                && description.ends_with(crate::validator::checker::PARCEL_ACCESS_UNDECIDED)
                && !description.contains("missing trie node"),
            "{description}"
        );
        assert!(outcome.due, "the retry worker picks it up");
    }
}
