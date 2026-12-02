//! Retained process observations for the operator console. Neither a heartbeat nor
//! the observed advisory lock grants permission to run a job.

use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::jobs::{JobState, Jobs, PeriodicCfg};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_JOBS: usize = 512;
const MAX_ROWS: usize = 4096;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseSample {
    namespace: String,
    backend_pid: i32,
    backend_started_at: Option<String>,
    acquisition: u64,
    namespace_hash: i32,
    name_hash: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobSample {
    pub name: String,
    pub state: String,
    uptime_secs: u64,
    pub progress: Option<String>,
    pub last_error: Option<String>,
    passes: u64,
    fleet_wide: bool,
    lease_enabled: bool,
    lease: Option<LeaseSample>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetJob {
    #[serde(flatten)]
    pub job: JobSample,
    pub process_id: Uuid,
    pub process_label: String,
    pub sampled_at: NaiveDateTime,
    pub stale: bool,
    pub lease_observation: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FleetReport {
    pub jobs: Vec<FleetJob>,
    pub truncated: bool,
    pub observed_at: NaiveDateTime,
    pub sync_intent: crate::content::operator_control::SyncIntent,
    pub snapshot_intent: crate::content::operator_control::SnapshotIntent,
    pub cache_epoch: i64,
    /// Latest attempt and success are diagnostics, not permission to clean up.
    pub worlds_cleanup: Option<serde_json::Value>,
}

fn bounded_text(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// One stable random identity per publisher lifetime, including API-only replicas.
pub fn spawn(jobs: &Arc<Jobs>, pool: PgPool) {
    let process_id = Uuid::new_v4();
    let label = crate::content::sync::status_mirror::holder_id();
    let registry = jobs.clone();
    jobs.spawn_periodic(
        "process-jobs-publish",
        PeriodicCfg::every(Duration::from_secs(5)),
        move |_| {
            let (registry, pool, label) = (registry.clone(), pool.clone(), label.clone());
            async move {
                publish(&pool, &registry, process_id, &label)
                    .await
                    .map_err(Into::into)
            }
        },
    );
}

pub async fn publish(
    pool: &PgPool,
    jobs: &Jobs,
    process_id: Uuid,
    label: &str,
) -> sqlx::Result<()> {
    let leases = jobs.leases();
    let held = leases.map(|l| l.observations()).unwrap_or_default();
    let reports = jobs.report();
    let mut samples: Vec<_> = reports
        .into_iter()
        .map(|j| {
            let lease = held.iter().find(|h| h.name == j.name).map(|h| LeaseSample {
                namespace: bounded_text(
                    &leases
                        .expect("a held lease has a registry")
                        .settings()
                        .namespace,
                    128,
                ),
                backend_pid: h.backend_pid,
                backend_started_at: h.backend_started_at.clone(),
                acquisition: h.acquisition,
                namespace_hash: h.namespace_hash,
                name_hash: h.name_hash,
            });
            JobSample {
                name: bounded_text(&j.name, 128),
                state: match j.state {
                    JobState::Running => "running",
                    JobState::Standby => "standby",
                    JobState::StoodDown => "stood-down",
                    JobState::Finished => "finished",
                    JobState::Failed => "failed",
                }
                .into(),
                uptime_secs: j.started_at.elapsed().as_secs(),
                progress: j.progress.map(|s| bounded_text(&s, 384)),
                last_error: j.last_error.map(|s| bounded_text(&s, 384)),
                passes: j.passes,
                fleet_wide: j.fleet_wide || lease.is_some(),
                lease_enabled: leases.is_some(),
                lease,
            }
        })
        .collect();
    for lease in &held {
        if !samples.iter().any(|j| {
            j.lease
                .as_ref()
                .is_some_and(|sample| sample.acquisition == lease.acquisition)
        }) {
            samples.push(JobSample {
                name: bounded_text(&lease.name, 128),
                state: "unregistered".into(),
                uptime_secs: 0,
                progress: Some("lease sampled without a matching registry entry".into()),
                last_error: None,
                passes: 0,
                fleet_wide: true,
                lease_enabled: true,
                lease: Some(LeaseSample {
                    namespace: bounded_text(
                        &leases
                            .expect("a held lease has a registry")
                            .settings()
                            .namespace,
                        128,
                    ),
                    backend_pid: lease.backend_pid,
                    backend_started_at: lease.backend_started_at.clone(),
                    acquisition: lease.acquisition,
                    namespace_hash: lease.namespace_hash,
                    name_hash: lease.name_hash,
                }),
            });
        }
    }
    samples.sort_by(|a, b| a.name.cmp(&b.name));
    let truncated = samples.len() > MAX_JOBS;
    samples.truncate(MAX_JOBS);
    tokio::time::timeout(TIMEOUT, async {
        let mut tx = pool.begin().await?;
        sqlx::query("INSERT INTO ops.process_jobs (process_id, process_label, sampled_at, jobs, truncated) \
            VALUES ($1, $2, timezone('UTC', clock_timestamp()), $3, $4) \
            ON CONFLICT (process_id) DO UPDATE SET process_label=EXCLUDED.process_label, \
            sampled_at=EXCLUDED.sampled_at, jobs=EXCLUDED.jobs, truncated=EXCLUDED.truncated")
            .bind(process_id).bind(bounded_text(label, 256)).bind(sqlx::types::Json(samples)).bind(truncated)
            .execute(&mut *tx).await?;
        sqlx::query("DELETE FROM ops.process_jobs WHERE process_id IN \
            (SELECT process_id FROM ops.process_jobs WHERE sampled_at < timezone('UTC', clock_timestamp()) - interval '24 hours' \
             ORDER BY sampled_at LIMIT 128)").execute(&mut *tx).await?;
        tx.commit().await
    }).await.unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

#[derive(sqlx::FromRow)]
struct Row {
    process_id: Uuid,
    process_label: String,
    sampled_at: NaiveDateTime,
    observed_at: NaiveDateTime,
    stale: bool,
    truncated: bool,
    job: sqlx::types::Json<JobSample>,
    lease_observation: String,
}

/// Bounded current observations; unavailable SQL is an error, never an empty fleet.
pub async fn read(pool: &PgPool) -> sqlx::Result<FleetReport> {
    tokio::time::timeout(TIMEOUT, async {
        let rows: Vec<Row> = sqlx::query_as(
            "WITH instant AS (SELECT timezone('UTC', clock_timestamp()) AS at), \
             processes AS (SELECT p.*, count(*) OVER () > 128 AS process_truncated \
                 FROM ops.process_jobs p ORDER BY sampled_at DESC, process_id LIMIT 128) \
             SELECT p.process_id, p.process_label, p.sampled_at, instant.at AS observed_at, \
                    p.sampled_at < instant.at - interval '30 seconds' AS stale, \
                    p.truncated OR p.process_truncated AS truncated, j.job, \
                    CASE WHEN j.job->'lease' IS NULL OR j.job->'lease' = 'null'::jsonb THEN \
                        CASE WHEN (j.job->>'fleetWide')::boolean AND (j.job->>'leaseEnabled')::boolean THEN 'unknown' ELSE 'not-leased' END \
                    WHEN j.job->'lease'->>'backendStartedAt' IS NULL THEN 'unknown' \
                    WHEN EXISTS (SELECT 1 FROM pg_stat_activity a WHERE a.pid=(j.job->'lease'->>'backendPid')::int \
                        AND a.backend_start IS NULL) THEN 'unknown' \
                    WHEN EXISTS (SELECT 1 FROM pg_locks l JOIN pg_stat_activity a ON a.pid=l.pid \
                        WHERE l.locktype='advisory' AND l.granted AND l.objsubid=2 \
                        AND l.database=(SELECT oid FROM pg_database WHERE datname=current_database()) \
                        AND l.pid=(j.job->'lease'->>'backendPid')::int \
                        AND a.backend_start::text=j.job->'lease'->>'backendStartedAt' \
                        AND l.classid::bigint=((j.job->'lease'->>'namespaceHash')::bigint & 4294967295) \
                        AND l.objid::bigint=((j.job->'lease'->>'nameHash')::bigint & 4294967295)) THEN 'held' \
                    ELSE 'not-held' END AS lease_observation \
             FROM processes p CROSS JOIN instant CROSS JOIN LATERAL jsonb_array_elements(p.jobs) j(job) \
             ORDER BY p.process_id, j.job->>'name' LIMIT 4097"
        ).fetch_all(pool).await?;
        let observed_at = match rows.first() {
            Some(row) => row.observed_at,
            None => sqlx::query_scalar("SELECT timezone('UTC', clock_timestamp())").fetch_one(pool).await?,
        };
        // Processes with no jobs still carry retention and truncation metadata.
        let process_truncated: bool = sqlx::query_scalar(
            "SELECT count(*) > 128 OR COALESCE(bool_or(truncated), false) \
             FROM (SELECT truncated FROM ops.process_jobs \
                   ORDER BY sampled_at DESC, process_id LIMIT 129) p",
        ).fetch_one(pool).await?;
        let truncated = process_truncated || rows.len() > MAX_ROWS || rows.iter().any(|r| r.truncated);
        let jobs = rows.into_iter().take(MAX_ROWS).map(|row| FleetJob {
            job: row.job.0, process_id: row.process_id, process_label: row.process_label,
            sampled_at: row.sampled_at, stale: row.stale, lease_observation: row.lease_observation,
        }).collect();
        let sync_intent = crate::content::operator_control::read_sync(pool).await?;
        let snapshot_intent = crate::content::operator_control::read_snapshot(pool).await?;
        let cache_epoch = crate::content::operator_control::read_cache_epoch(pool).await?;
        let worlds_cleanup = sqlx::query_scalar("SELECT to_jsonb(c) FROM worlds.partial_upload_cleanup c WHERE singleton")
            .fetch_optional(pool).await?;
        Ok(FleetReport { jobs, truncated, observed_at, sync_intent, snapshot_intent, cache_epoch, worlds_cleanup })
    }).await.unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::LeaseSettings;

    #[tokio::test]
    async fn process_and_job_bounds_report_truncation_and_pending_generations() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        for _ in 0..129 {
            sqlx::query("INSERT INTO ops.process_jobs(process_id, process_label, sampled_at, jobs, truncated) VALUES ($1, 'test', timezone('UTC', clock_timestamp()), '[]', false)")
                .bind(Uuid::new_v4()).execute(&pool).await.unwrap();
        }
        let empty = read(&pool).await.unwrap();
        assert!(empty.jobs.is_empty());
        assert!(empty.truncated);
        sqlx::query("DELETE FROM ops.process_jobs")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO ops.process_jobs(process_id, process_label, sampled_at, jobs, truncated) VALUES ($1, 'test', timezone('UTC', clock_timestamp()), '[]', true)")
            .bind(Uuid::new_v4()).execute(&pool).await.unwrap();
        let empty_sample = read(&pool).await.unwrap();
        assert!(empty_sample.jobs.is_empty());
        assert!(empty_sample.truncated);
        sqlx::query("DELETE FROM ops.process_jobs")
            .execute(&pool)
            .await
            .unwrap();
        let sample = serde_json::json!({"name": "job", "state": "running", "uptimeSecs": 0,
            "progress": null, "lastError": null, "passes": 0, "fleetWide": false,
            "leaseEnabled": false, "lease": null});
        for _ in 0..129 {
            sqlx::query("INSERT INTO ops.process_jobs(process_id, process_label, sampled_at, jobs, truncated) VALUES ($1, 'test', timezone('UTC', clock_timestamp()), $2, false)")
                .bind(Uuid::new_v4()).bind(serde_json::json!([sample])).execute(&pool).await.unwrap();
        }
        let report = read(&pool).await.unwrap();
        assert_eq!(report.jobs.len(), 128);
        assert!(report.truncated);
        sqlx::query("DELETE FROM ops.process_jobs")
            .execute(&pool)
            .await
            .unwrap();
        for _ in 0..9 {
            sqlx::query("INSERT INTO ops.process_jobs(process_id, process_label, sampled_at, jobs, truncated) VALUES ($1, 'test', timezone('UTC', clock_timestamp()), $2, false)")
                .bind(Uuid::new_v4()).bind(serde_json::Value::Array(vec![sample.clone(); 512])).execute(&pool).await.unwrap();
        }
        crate::content::operator_control::request_snapshot(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        let report = read(&pool).await.unwrap();
        assert_eq!(report.jobs.len(), MAX_ROWS);
        assert!(report.truncated);
        assert_eq!(report.snapshot_intent.requested_generation, 1);
        assert_eq!(report.snapshot_intent.completed_generation, 0);
        assert!(report.worlds_cleanup.is_none());
    }

    #[tokio::test]
    async fn replicas_report_processes_staleness_and_actual_lease_loss() {
        let Some(pool) = crate::db::scratch::isolated_pool(6).await else {
            return;
        };
        let other = PgPool::connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let a = Jobs::with_leases(
            pool.clone(),
            LeaseSettings {
                namespace: format!("jobs-test-{}", Uuid::new_v4()),
                ..Default::default()
            },
        );
        let b = Jobs::new().with_fleet_jobs(false);
        b.spawn_leased("standby-job", |_| async {
            panic!("API replica must stand down")
        });
        let lease = a
            .leases()
            .unwrap()
            .try_acquire(&format!("manual-{}", "x".repeat(300)))
            .await
            .unwrap()
            .unwrap();
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        publish(&pool, &a, first, "same-label").await.unwrap();
        publish(&other, &b, second, "same-label").await.unwrap();
        let left = read(&pool).await.unwrap();
        let right = read(&other).await.unwrap();
        assert_eq!(left.jobs.len(), right.jobs.len());
        assert!(left.jobs.iter().any(|j| j.process_id == first));
        assert!(left.jobs.iter().any(|j| j.process_id == second));
        let manual = left
            .jobs
            .iter()
            .find(|j| j.job.name.starts_with("manual-"))
            .unwrap();
        assert_eq!(manual.lease_observation, "held");
        assert_eq!(manual.job.state, "unregistered");
        let pid = manual.job.lease.as_ref().unwrap().backend_pid;
        // A recycled PID must not attribute a different session's lock to this sample.
        sqlx::query("UPDATE ops.process_jobs SET jobs=(SELECT jsonb_agg(CASE WHEN j->>'name' LIKE 'manual-%' \
            THEN jsonb_set(j, '{lease,backendStartedAt}', '\"1970-01-01 00:00:00+00\"') ELSE j END) \
            FROM jsonb_array_elements(jobs) j) WHERE process_id=$1")
            .bind(first).execute(&pool).await.unwrap();
        assert_eq!(
            read(&other)
                .await
                .unwrap()
                .jobs
                .iter()
                .find(|j| j.job.name.starts_with("manual-"))
                .unwrap()
                .lease_observation,
            "not-held"
        );
        publish(&pool, &a, first, "same-label").await.unwrap();
        // Wait for exit: the zero-timeout form only confirms delivery of the signal.
        let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 3000)")
            .bind(pid)
            .fetch_one(&other)
            .await
            .unwrap();
        assert!(
            terminated,
            "the sampled lease backend must exit before observing lock loss"
        );
        let after = read(&other).await.unwrap();
        let manual = after
            .jobs
            .iter()
            .find(|j| j.job.name.starts_with("manual-"))
            .unwrap();
        assert!(
            !manual.stale,
            "the fresh heartbeat does not grant ownership"
        );
        assert_eq!(manual.lease_observation, "not-held");
        sqlx::query("UPDATE ops.process_jobs SET sampled_at=timezone('UTC', clock_timestamp())-interval '31 seconds' WHERE process_id=$1")
            .bind(first).execute(&pool).await.unwrap();
        assert!(
            read(&other)
                .await
                .unwrap()
                .jobs
                .iter()
                .filter(|j| j.process_id == first)
                .all(|j| j.stale)
        );
        sqlx::query("UPDATE ops.process_jobs SET sampled_at=timezone('UTC', clock_timestamp())-interval '25 hours' WHERE process_id=$1")
            .bind(first).execute(&pool).await.unwrap();
        publish(&other, &b, second, "same-label").await.unwrap();
        assert!(
            read(&pool)
                .await
                .unwrap()
                .jobs
                .iter()
                .all(|j| j.process_id != first)
        );
        drop(lease);
        a.shutdown(Duration::from_secs(2)).await;
        b.shutdown(Duration::from_secs(2)).await;
        other.close().await;
        assert!(read(&other).await.is_err());
    }

    #[tokio::test]
    async fn additive_upgrade_creates_registry_without_discarding_existing_observations() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        sqlx::query("DROP TABLE ops.process_jobs")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        let jobs = Jobs::new();
        jobs.spawn("sample", |_| async { Ok(()) });
        let id = Uuid::new_v4();
        publish(&pool, &jobs, id, "fixture").await.unwrap();
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        assert!(
            read(&pool)
                .await
                .unwrap()
                .jobs
                .iter()
                .any(|j| j.process_id == id)
        );
        jobs.shutdown(Duration::from_secs(1)).await;
    }
}
