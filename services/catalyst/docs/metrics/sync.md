# Sync metrics

`catalyst serve` exports the series that the content network's dashboards and alerts read for peer
sync on its process scrape
([shared service metrics ADR](../../../../docs/adr/2026-11-24-shared-service-metrics.md)). They keep
the legacy name, type, label names, label values and buckets of these pinned sources, except where
a family serve already declares measures the same thing:

- `decentraland/snapshots-fetcher@53e9c07a`, `src/metrics.ts`;
- `decentraland/deployments-to-sqs@8afab047`, `src/metrics.ts`;
- `decentraland/catalyst@6c56f8a3`, `src/metrics.ts` (its sync series only).

The families are declared in `content/src/sync/metrics.rs`
(`catalyst_content::sync::metrics::FAMILIES`). `src/serve_lifecycle.rs` composes that list into
the serve registry, which applies the declared buckets. A family is absent from the scrape until its
first observation. Paths below are relative to `services/catalyst`.

## Families serve already declares

No family that serve already declares measures the same thing as one of the legacy sync series, so
none is reported as "replaced by". These sync families sit beside them and measure something else:

| Family | Why it does not replace a legacy series |
| --- | --- |
| `content_failed_deployments_undecided` (`content/src/metrics.rs`) | Counts only the records awaiting a validation verdict. `dcl_content_server_failed_deployments` counts every row. |
| `content_sync_last_heartbeat_timestamp_seconds` (`content/src/metrics.rs`) | Time of the last persisted heartbeat. `dcl_content_server_sync_state` is the bootstrapping or syncing state. |
| `content_sync_oversized_pointer_changes_total`, `content_sync_manifest_rejections_total` (`content/src/metrics.rs`) | Rejected peer input. No legacy series counted it. |
| `content_sync_scene_parcels_differ_total` (`content/src/metrics.rs`) | Synced scenes whose parcels differ from their pointers. No legacy series counted it. |
| `content_deleter_checked_total{source}`, `content_deleter_superseded_total{source}`, `content_deleter_pending_rows`, `content_deleter_pending_oldest_age_seconds` (`content/src/metrics.rs`) | The deleter drain ([DATABASE.md](../../../../DATABASE.md#the-deleter-queue)): rows whose chains it checked and rows it superseded, by `source` (`queue`, or `older_rows` for the one-time repair of the rows a database held before the queue), and the queue's depth and oldest entry. The two gauges are set by the process that drains the queue and are `NaN` in any other. No legacy series counted these: the legacy content server has no deleter queue. |
| `dcl_job_runs_total`, `dcl_job_duration_seconds`, `dcl_job_in_progress`, `dcl_job_last_success_timestamp_seconds`, `dcl_job_leases_held`, `dcl_job_lease_session_faults_total` (`jobs/src/instrumentation.rs`) | Periodic passes and leases of supervised jobs. `dcl_job_lease_session_faults_total{reason}` counts lease sessions found on another backend (`backend_changed`: a pooler in transaction mode) or without a lock they took (`lock_missing`); either loses every lease of the process. A steady-state `/pointer-changes` stream is a task inside the leased `sync` job, so `dcl_deployments_stream_reconnection_count` and `dcl_deployments_stream_failure_count` count per-peer stream runs that these families do not see. |

## Labels

- `remote_server` is the origin of the peer URL that was asked, for example `https://peer.example`
  for `https://peer.example/content`. It is empty for snapshot entities, because a snapshot has no
  single origin. A download that follows a redirect is still counted under the peer that was asked,
  not under the redirect target. The target is chosen by the peer and is not bounded.
- `entity_type` and `entityType` are one of `scene`, `profile`, `wearable`, `store`, `emote` or
  `outfits` (`content/src/series.rs` `ENTITY_TYPES`, shared with the content server's series). Any other value from a peer is reported as `unknown` in `entity_type`, as the content
  server's own series do (`content.md`), and as `other` in `entityType`, as deployments-to-sqs did.

## snapshots-fetcher

| Legacy series | Type and labels | dcl-one | Observed at | Notes |
| --- | --- | --- | --- | --- |
| `dcl_content_download_bytes_total` | counter `remote_server` | emitted | `deploy_remote_entity::fetch_verified`, `sync::snapshots::download_snapshot_file` | Decoded bytes of a body that arrived whole. |
| `dcl_content_download_duration_seconds` | histogram `remote_server`, buckets 0.01–60 | emitted | same | One observation per request, whether it succeeds or fails. Read-through probes are included, 404s too. |
| `dcl_content_download_errors_total` | counter `remote_server` | emitted | same | Request error, non-2xx status (404 included), unreadable or truncated body. A read-through probe (`read_through`, `Requester::ReadThrough`) that a source answers 404 is not counted, because any client can ask for a hash no source has. Its other failures are counted, and so are the content-file downloads of an entity the read-through deploys. |
| `dcl_content_download_hash_errors_total` | counter `remote_server` | emitted | same | Whole body that does not hash to its name. |
| `dcl_corrupt_entity_files_evicted_total` | counter | emitted | `deploy_remote_entity::evict_corrupt_entity_file_locked` | Stored entity file removed after it failed its hash check. |
| `dcl_entities_deployments_processed_total` | counter `remote_server`, `source` | emitted | `batch_deployer::DeploymentReport::record_acknowledged`, `batch_deployer::skipped` | Deployed, recorded in `content.failed_deployments`, or skipped. |
| `dcl_entities_deployments_streamed_total` | counter `remote_server`, `source` | emitted | `sync::snapshots::schedule_records`, `sync::pointer_changes::deploy_entities_from_pointer_changes` | Entities handed to the deployer, after the type and genesis filters. |
| `dcl_catalysts_pointer_changes_response_time_seconds` | histogram `remote_server`, buckets 0.01–60 | emitted | `sync::pointer_changes::fetch_page` | Each page request, answered or not. Covers bootstrap passes and the steady-state stream. |
| `dcl_deployments_stream_reconnection_count` | counter `remote_server` | emitted | `sync::orchestrator::start_steady_state_sync` | Each start of a steady-state stream run. |
| `dcl_deployments_stream_failure_count` | counter `remote_server` | emitted | same | Each steady-state stream run that ends in an error. |
| `dcl_content_download_job_succeed_retries` | histogram, buckets 1–30 | emitted | `deploy_remote_entity::download_file`, `download_snapshot_file` | Request number (1-based) that stored the file. |
| `dcl_available_servers_histogram` | histogram, buckets 1–15 | emitted | same | Candidate peers, observed once per job for a file not already stored. |
| `dcl_bootstrapping_servers` | gauge `from` (`snapshots`, `pointer-changes`) | emitted | `sync::orchestrator::report_phases` | Peers in each bootstrap phase. Set to 0 when the orchestrator stops. |
| `dcl_syncing_servers` | gauge | emitted | same | Peers in steady state. |
| `dcl_processed_snapshots_total` | counter `state` (`stream_end`, `saved`, `incomplete`) | emitted | `sync::snapshots::deploy_entities_from_snapshot`, `sync::orchestrator::bootstrap_from_snapshots` | `saved` counts snapshots marked processed after they were streamed. It does not count snapshots retired without streaming because they were replaced. |

## Content server (sync series)

| Legacy series | Type and labels | dcl-one | Observed at | Notes |
| --- | --- | --- | --- | --- |
| `dcl_ignored_sync_deployments` | counter | emitted | `batch_deployer::skipped` | Covers a type outside `SYNC_ENTITY_TYPES`, a profile older than `SYNC_PROFILE_MAX_AGE_DAYS`, and an entity that is already deployed. |
| `dcl_pending_download_gauge` | gauge `entity_type` | emitted | `deploy_remote_entity::deploy_entity_streaming` | Entities whose entity and content files are downloading, during sync, retries and read-through. |
| `dcl_pending_deployment_gauge` | gauge `entity_type` | emitted | `batch_deployer::BatchDeployer::schedule_undeployed` | Entities that hold a slot in the sync queue, from scheduling until their outcome is recorded. |
| `dcl_deployment_time` | histogram `entity_type`, `failed`, prom-client default buckets | emitted | `deploy_remote_entity::deploy_entity_streaming` | Validation and hand-off to the batch writer. The database write happens in a later flush. |
| `dcl_content_server_sync_state` | gauge | emitted | `src/serve_lifecycle.rs` `register_metrics`, `SyncStatus::set_state` | Every serve process reports 0 from startup, as the legacy content server did. `Syncing` is 1. `Bootstrapping`, `PartiallySynced` (profiles still bootstrapping) and `Failed` are 0. A node serving unsynced (`SERVE_UNSYNCED`) reports 1. A process that does not hold the `sync` lease reports the state it mirrors from the leader (`sync::status_mirror::pull`), so a former leader reports its successor's state from its next pull. A leader that takes the lease starts at 0. |
| `dcl_content_server_failed_deployments` | gauge | emitted | `sync::retry_failed::RetryFailedDeployments::export_failed_deployments`, `execute_retry_cycle` | Rows in `content.failed_deployments`. The retry worker counts them when it starts, before it waits for bootstrap, then once per retry cycle (`retry_delay_ms`, 15 minutes by default). The legacy content server also updated it on every change. When the worker stops (its lease moved or the process stops), it sets 0, so only the process that retries reports the rows. A worker that lost the lease mid-cycle and stops after this process took the lease back leaves the newer worker's count alone. Absent on a process that never ran the retry worker, and while it is off. |

## deployments-to-sqs

dcl-one has no SNS or SQS stage. In this table, a deployment is a sync deployment: an entity that a
peer announced, downloaded with its content files, and then validated and handed to the batch writer.

| Legacy series | Type and labels | dcl-one | Observed at | Notes |
| --- | --- | --- | --- | --- |
| `test_ping_counter` | counter `pathname` | not applicable | — | Counted calls to that service's own `/ping` route. |
| `sns_publish_success` | counter `type` | not applicable | — | No SNS publisher. |
| `sns_publish_failure` | counter `type` | not applicable | — | No SNS publisher. |
| `entity_download_success` | counter `entityType` | emitted | `deploy_remote_entity::deploy_entity_streaming` | Entity file and every required content file stored. Covers sync, retries and read-through. |
| `entity_download_failure` | counter `entityType`, `retryable` | emitted | same | `retryable` is always `true`: every failure is recorded for the retry worker, or asked again on the next read-through miss. Discards of overtaken entities are not counted. |
| `schedule_entity_deployment_attempt` | counter `entityType` | emitted | with `dcl_entities_deployments_streamed_total` | Each entity handed to the sync deployer. |
| `entity_already_stored` | counter `entityType` | emitted | `batch_deployer::skipped` | Skipped because it is already deployed: `content.deployments` holds the entity at its timestamp or later. Every record in scope is probed. Until the deployed-id filter was removed, only the filter's matches were; the count is the same for the same traffic, plus the entities another writer committed after the filter was filled. |
| `entity_deployment_success` | counter `entityType` | emitted | `deploy_remote_entity::deploy_entity_streaming` | Validated and handed to the batch writer, after a successful download. |
| `entity_deployment_failure` | counter `entityType`, `retryable` | emitted | same | Validation or hand-off failed after a successful download. Download failures are not counted here. `retryable` is always `true`. |
| `download_queue_size` | gauge | not applicable | — | Each entity starts as soon as it is scheduled. A full queue blocks the scheduler instead of holding jobs, so no job waits unstarted. |
| `download_queue_pending` | gauge | emitted | `batch_deployer::BatchDeployer::schedule_undeployed` | Sum of `dcl_pending_deployment_gauge`. A value at the queue depth (1000) means the queue is saturated. |
| `entity_deployment_queue_failure` | counter `entityType` | not applicable | — | The sync queue has no timeout, so a job is never rejected after it is scheduled. |
| `entity_skipped_old` | counter `entityType` | emitted | `batch_deployer::skipped` | Profiles older than `SYNC_PROFILE_MAX_AGE_DAYS`. The age limit applies only to profiles. |
| `entity_skipped_invalid_id` | counter `entityType` | not applicable | — | Sync has no step that skips an entity id. An id the store refuses fails its download and is recorded as a failed deployment. |
