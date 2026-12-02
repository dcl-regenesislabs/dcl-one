//! One per-serve subscription for committed world/scene authority hints.
//! The callbacks only queue bounded local work; periodic domain recovery is required.
use std::sync::Arc;

use sqlx::PgPool;

use crate::{comms, jobs, worlds};

pub(super) fn spawn(
    jobs: &jobs::Jobs,
    pool: &PgPool,
    comms: &Arc<comms::gatekeeper::CommsState>,
    host: Option<Arc<worlds::scene_state::SceneHostState>>,
) {
    if !comms.livekit.configured && host.is_none() {
        return;
    }
    // A listener owns one checkout for its lifetime. Pool-one installations use
    // mandatory polling so the subscription cannot occupy their only SQL slot.
    if pool.options().get_max_connections() < 2 {
        tracing::info!(
            "authority subscription disabled for a single-connection pool; periodic recovery remains active"
        );
        return;
    }
    let (pool, comms) = (pool.clone(), comms.clone());
    jobs.spawn("world-authority-listener", move |ctx| async move {
        let wake = |payload: String| {
            comms.authority_changed(&payload);
            if let Some(host) = &host {
                host.authority_changed();
            }
            std::future::ready(())
        };
        tokio::select! {
            _ = ctx.cancel.cancelled() => {},
            _ = comms::gatekeeper::streaming::listen_authority_changes(&pool, wake) => {},
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use comms::interfaces::test_support::{StubDirectory, StubPolicy, StubScenes};
    use std::time::Duration;

    fn node(pool: PgPool) -> Arc<comms::gatekeeper::CommsState> {
        let mut settings = comms::gatekeeper::Settings::for_tests();
        settings.livekit.configured = true;
        Arc::new(comms::gatekeeper::CommsState::new(
            pool,
            crate::http::Outbound::for_tests(),
            settings,
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(StubScenes::default()),
            Arc::new(comms::presence::Presence::new()),
            Arc::new(StubDirectory::default()),
        ))
    }

    #[tokio::test]
    async fn fleet_disabled_single_slot_startup_leaves_sql_available() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let comms = node(pool.clone());
        let jobs = jobs::Jobs::new().with_fleet_jobs(false);
        spawn(&jobs, &pool, &comms, None);
        assert!(
            !jobs
                .report()
                .iter()
                .any(|job| job.name == "world-authority-listener")
        );
        let value: i32 = tokio::time::timeout(
            Duration::from_secs(1),
            sqlx::query_scalar("SELECT 1").fetch_one(&pool),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(value, 1, "mandatory polling retains the only SQL slot");
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[tokio::test]
    async fn fleet_disabled_startup_listens_with_a_spare_slot_and_releases_it_on_shutdown() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let comms = node(pool.clone());
        let jobs = jobs::Jobs::new().with_fleet_jobs(false);
        spawn(&jobs, &pool, &comms, None);
        tokio::time::timeout(Duration::from_secs(5),async {
            loop {
                let listening:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND state='idle' AND query LIKE 'LISTEN%' AND query LIKE '%world_authority%')")
                    .fetch_one(&pool).await.unwrap();
                if listening { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("the non-leased listener subscribes even when fleet jobs stand down");
        assert!(
            jobs.report()
                .iter()
                .any(|job| job.name == "world-authority-listener"
                    && matches!(job.state, jobs::JobState::Running))
        );
        sqlx::query("SELECT pg_notify('world_authority','world:listener-test.dcl.eth')")
            .execute(&pool)
            .await
            .unwrap();
        assert!(jobs.shutdown(Duration::from_secs(2)).await.is_empty());
        let first = pool.acquire().await.unwrap();
        let second = tokio::time::timeout(Duration::from_secs(1), pool.acquire())
            .await
            .unwrap()
            .unwrap();
        drop((first, second));
    }
}
