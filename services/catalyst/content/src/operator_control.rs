//! Durable operator intent. Mutations borrow the caller's transaction so the
//! console can commit its audit entry with the requested change.

use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};
use std::time::Duration;

use serde::Serialize;
use sqlx::{PgConnection, PgPool};

pub const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SyncIntent {
    pub paused: bool,
    pub revision: i64,
    pub force_generation: i64,
}

#[derive(Clone, Copy)]
pub enum SyncAction {
    Pause,
    Resume,
    Force,
}

/// SQL bounds also release the server if the client deadline drops its future.
async fn read_bounded<T: Send>(
    pool: &PgPool,
    read: impl for<'a> FnOnce(&'a mut PgConnection) -> futures::future::BoxFuture<'a, sqlx::Result<T>>,
) -> sqlx::Result<T> {
    tokio::time::timeout(TIMEOUT, async {
        let mut tx = pool.begin().await?;
        sqlx::raw_sql("SET LOCAL statement_timeout = '2000ms'; SET LOCAL lock_timeout = '1000ms'; SET LOCAL idle_in_transaction_session_timeout = '3000ms'")
            .execute(&mut *tx).await?;
        let value = read(&mut tx).await?;
        tx.commit().await?;
        Ok(value)
    }).await.unwrap_or(Err(sqlx::Error::PoolTimedOut))
}

pub async fn read_sync(pool: &PgPool) -> sqlx::Result<SyncIntent> {
    read_bounded(pool, |conn| {
        Box::pin(sqlx::query_as(
        "SELECT paused, revision, force_generation FROM content.sync_control WHERE singleton",
    ).fetch_one(conn))
    })
    .await
}

pub async fn edit_sync(conn: &mut PgConnection, action: SyncAction) -> sqlx::Result<SyncIntent> {
    sqlx::query_as(
        "UPDATE content.sync_control SET paused = $1, revision = revision + 1,
         force_generation = force_generation + $2, updated_at = timezone('UTC', clock_timestamp())
         WHERE singleton RETURNING paused, revision, force_generation",
    )
    .bind(matches!(action, SyncAction::Pause))
    .bind(i64::from(matches!(action, SyncAction::Force)))
    .fetch_one(conn)
    .await
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotIntent {
    pub requested_generation: i64,
    pub completed_generation: i64,
}

pub async fn read_snapshot(pool: &PgPool) -> sqlx::Result<SnapshotIntent> {
    read_bounded(pool, |conn| Box::pin(sqlx::query_as(
        "SELECT requested_generation, completed_generation FROM content.snapshot_control WHERE singleton",
    ).fetch_one(conn))).await
}

pub async fn request_snapshot(conn: &mut PgConnection) -> sqlx::Result<SnapshotIntent> {
    sqlx::query_as(
        "UPDATE content.snapshot_control SET requested_generation = requested_generation + 1,
         updated_at = timezone('UTC', clock_timestamp()) WHERE singleton
         RETURNING requested_generation, completed_generation",
    )
    .fetch_one(conn)
    .await
}

pub(crate) async fn complete_snapshot(
    conn: &mut PgConnection,
    generation: i64,
) -> sqlx::Result<()> {
    sqlx::query_scalar::<_, i64>(
        "UPDATE content.snapshot_control SET completed_generation = GREATEST(completed_generation, $1),
         updated_at = timezone('UTC', clock_timestamp()) WHERE singleton
         RETURNING completed_generation",
    ).bind(generation).fetch_one(conn).await?;
    Ok(())
}

pub async fn read_cache_epoch(pool: &PgPool) -> sqlx::Result<i64> {
    read_bounded(pool, |conn| {
        Box::pin(
            sqlx::query_scalar(
                "SELECT epoch FROM content.deployment_cache_control WHERE singleton",
            )
            .fetch_one(conn),
        )
    })
    .await
}

pub async fn flush_cache(conn: &mut PgConnection) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "UPDATE content.deployment_cache_control SET epoch = epoch + 1 WHERE singleton RETURNING epoch",
    ).fetch_one(conn).await
}

/// Monotonic process observation; public cache hits never acquire a connection.
#[derive(Default)]
pub struct CacheEpoch(AtomicI64);

impl CacheEpoch {
    pub fn observe(&self, epoch: i64) {
        self.0.fetch_max(epoch, Ordering::SeqCst);
    }

    pub(crate) fn key(&self, key: &str) -> String {
        format!("{}:{key}", self.0.load(Ordering::SeqCst))
    }

    pub async fn refresh(&self, pool: &PgPool) -> sqlx::Result<()> {
        self.observe(read_cache_epoch(pool).await?);
        Ok(())
    }
}

/// Every serve refreshes, including replicas with fleet work disabled. Errors
/// retain the observation; the response memo's independent five-second TTL holds.
pub fn spawn_cache_refresh(jobs: &crate::jobs::Jobs, content: Arc<crate::ContentState>) {
    jobs.spawn_periodic(
        "content-cache-epoch",
        crate::jobs::PeriodicCfg::every(Duration::from_secs(1)),
        move |_| {
            let content = content.clone();
            async move {
                content
                    .cache_epoch
                    .refresh(&content.pool)
                    .await
                    .map_err(Into::into)
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::SyncControl;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    async fn other_pool(pool: &PgPool) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn warm_public_memos_survive_exhausted_pool_and_refresh_failure() {
        use axum::{
            body::{Body, to_bytes},
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let node = crate::tests::support::TestNode::with_pool_settings(
            "warm-cache-pool",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        node.state.sync.set_state(crate::SyncState::Syncing);
        sqlx::query("INSERT INTO content.snapshots (hash, init_timestamp, end_timestamp, replaced_hashes, number_of_entities, generation_time) VALUES ('cache-test-snapshot', '2020-01-01', '2020-01-02', '{}', 1, '2020-01-03')")
            .execute(&pool).await.unwrap();
        let routes = [
            "/content/deployments",
            "/content/pointer-changes",
            "/content/snapshots",
            "/content/entities/active/scenes",
        ];
        // Exercise the memoized history/list handlers through their router.
        let mut expected = Vec::new();
        for path in &routes[..] {
            let response = node
                .router()
                .oneshot(Request::get(*path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            expected.push(to_bytes(response.into_body(), 1 << 20).await.unwrap());
        }
        let held = pool.acquire().await.unwrap();
        let refresh = tokio::spawn({
            let state = node.state.clone();
            async move { state.cache_epoch.refresh(&state.pool).await }
        });
        for (path, expected) in routes[..].iter().zip(&expected) {
            let response = tokio::time::timeout(
                Duration::from_millis(200),
                node.router()
                    .oneshot(Request::get(*path).body(Body::empty()).unwrap()),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                &to_bytes(response.into_body(), 1 << 20).await.unwrap(),
                expected
            );
        }
        assert!(refresh.await.unwrap().is_err());
        // Still inside the independent five-second payload TTL after failed refresh.
        let response = node
            .router()
            .oneshot(Request::get(routes[0]).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        drop(held);
    }

    #[tokio::test]
    async fn api_only_cache_refresh_observes_remote_flush_and_never_regresses() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let node = crate::tests::support::TestNode::with_pool_settings(
            "api-only-cache-refresh",
            pool.clone(),
            crate::Settings::for_tests(),
        )
        .await;
        let jobs = crate::jobs::Jobs::new().with_fleet_jobs(false);
        spawn_cache_refresh(&jobs, node.state.clone());
        let epoch = flush_cache(&mut pool.acquire().await.unwrap())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while node.state.cache_epoch.key("key") != format!("{epoch}:key") {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        node.state.cache_epoch.observe(epoch - 1);
        assert_eq!(node.state.cache_epoch.key("key"), format!("{epoch}:key"));
        jobs.shutdown(Duration::from_secs(2)).await;
    }

    #[tokio::test]
    async fn pause_survives_a_new_control_and_force_releases_independent_waiters() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let replica = other_pool(&pool).await;
        let mut conn = replica.acquire().await.unwrap();
        let pause = edit_sync(&mut conn, SyncAction::Pause).await.unwrap();
        drop(conn);
        let first = SyncControl::durable(pool.clone());
        let restarted = SyncControl::durable(other_pool(&pool).await);
        assert!(first.read().await.unwrap().paused);
        assert_eq!(restarted.read().await.unwrap(), pause);
        let cancel = CancellationToken::new();
        assert!(
            tokio::time::timeout(Duration::from_millis(30), first.wait_while_paused(&cancel))
                .await
                .is_err()
        );
        let mut conn = replica.acquire().await.unwrap();
        let force = edit_sync(&mut conn, SyncAction::Force).await.unwrap();
        assert_eq!(force.force_generation, pause.force_generation + 1);
        assert!(!force.paused);
        for control in [&first, &restarted] {
            assert!(
                !tokio::time::timeout(Duration::from_secs(2), control.wait_while_paused(&cancel))
                    .await
                    .unwrap()
            );
            assert_eq!(control.observed_revision(), Some(force.revision));
        }
        let mut tx = replica.begin().await.unwrap();
        edit_sync(&mut tx, SyncAction::Pause).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(read_sync(&pool).await.unwrap(), force);
    }

    #[tokio::test]
    async fn absent_or_blocked_authority_never_becomes_running_and_cancel_still_wins() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let control = SyncControl::durable(pool.clone());
        assert!(!control.read().await.unwrap().paused);
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE content.sync_control IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let started = std::time::Instant::now();
        assert!(control.read().await.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(control.is_paused());
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                control.wait_while_paused(&cancel)
            )
            .await
            .unwrap()
        );
        lock.rollback().await.unwrap();
        sqlx::query("DELETE FROM content.sync_control")
            .execute(&pool)
            .await
            .unwrap();
        assert!(control.read().await.is_err());
        assert!(SyncControl::durable(pool.clone()).read().await.is_err());
        assert!(
            read_sync(&pool).await.is_err(),
            "construction never reseeds missing authority"
        );
    }

    #[tokio::test]
    async fn snapshot_completion_cannot_consume_a_later_request_or_survive_lease_loss() {
        let Some(pool) = crate::db::scratch::isolated_pool(5).await else {
            return;
        };
        let replica = other_pool(&pool).await;
        let mut conn = replica.acquire().await.unwrap();
        let first = request_snapshot(&mut conn).await.unwrap();
        let second = request_snapshot(&mut conn).await.unwrap();
        complete_snapshot(&mut conn, first.requested_generation)
            .await
            .unwrap();
        let state = read_snapshot(&pool).await.unwrap();
        assert_eq!(state.requested_generation, second.requested_generation);
        assert_eq!(state.completed_generation, first.requested_generation);
        let jobs =
            crate::jobs::Jobs::with_leases(pool.clone(), crate::jobs::LeaseSettings::default());
        let guard = jobs
            .leases()
            .unwrap()
            .try_acquire("snapshot-generation-test")
            .await
            .unwrap()
            .unwrap();
        let pid = jobs.leases().unwrap().backend_pid().await.unwrap();
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .execute(&mut *conn)
            .await
            .unwrap();
        let generation = second.requested_generation;
        assert!(
            guard
                .with_connection(move |conn| Box::pin(complete_snapshot(conn, generation)))
                .await
                .is_err()
        );
        assert_eq!(read_snapshot(&pool).await.unwrap(), state);
        complete_snapshot(&mut conn, generation).await.unwrap();
        assert_eq!(
            read_snapshot(&pool).await.unwrap().completed_generation,
            generation
        );
        drop(guard);
        assert!(jobs.shutdown(Duration::from_secs(3)).await.is_empty());
    }

    #[tokio::test]
    async fn a_flush_on_another_pool_prevents_old_fills_from_becoming_current() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let replica = other_pool(&pool).await;
        let memo = Arc::new(crate::shared::cache::TtlMap::<String, String>::bounded(
            Duration::from_secs(60),
            8,
        ));
        let epoch = CacheEpoch::default();
        epoch.refresh(&pool).await.unwrap();
        let old_key = epoch.key("snapshots");
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let old = tokio::spawn({
            let memo = memo.clone();
            async move {
                memo.get_or_fetch(old_key, || async move {
                    started_tx.send(()).unwrap();
                    release_rx.await.unwrap();
                    Ok::<_, ()>("old".to_string())
                })
                .await
                .unwrap()
            }
        });
        started_rx.await.unwrap();
        let mut conn = replica.acquire().await.unwrap();
        flush_cache(&mut conn).await.unwrap();
        epoch.refresh(&pool).await.unwrap();
        let current_key = epoch.key("snapshots");
        memo.get_or_fetch(current_key.clone(), || async { Ok::<_, ()>("new".into()) })
            .await
            .unwrap();
        release_tx.send(()).unwrap();
        assert_eq!(
            old.await.unwrap(),
            "old",
            "already admitted callers may finish"
        );
        assert_eq!(memo.get_fresh(&current_key).as_deref(), Some("new"));
        epoch.observe(0);
        assert_eq!(epoch.key("snapshots"), current_key);
        let restarted = CacheEpoch::default();
        restarted.refresh(&replica).await.unwrap();
        assert_eq!(restarted.key("snapshots"), current_key);
    }

    #[tokio::test]
    async fn additive_upgrade_installs_controls_once_and_preserves_intent() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        sqlx::query("DROP TABLE content.sync_control, content.snapshot_control, content.deployment_cache_control")
            .execute(&pool).await.unwrap();
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let paused = edit_sync(&mut conn, SyncAction::Pause).await.unwrap();
        let snapshot = request_snapshot(&mut conn).await.unwrap();
        let epoch = flush_cache(&mut conn).await.unwrap();
        drop(conn);
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(read_sync(&pool).await.unwrap(), paused);
        assert_eq!(read_snapshot(&pool).await.unwrap(), snapshot);
        assert_eq!(read_cache_epoch(&pool).await.unwrap(), epoch);
    }
}
