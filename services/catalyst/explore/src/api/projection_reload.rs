//! Local projection followers share a short-lived observation when their five-second probes
//! coincide. Each job retains its own deadline and retries, including when a sibling is blocked.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use chrono::NaiveDateTime;
use sqlx::PgPool;
use tokio::sync::Mutex;
use tokio::time::Instant;

#[cfg(test)]
use super::denylist;
use super::{Shared, feature_flags};
use crate::jobs::Jobs;

pub(super) const RELOAD_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const RELOAD_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy)]
enum Projection {
    Flags,
    Satellite,
    Manifest,
    Denylist,
}

type ManifestHead = (String, i32, i32, i32, NaiveDateTime);

#[derive(sqlx::FromRow)]
struct Heads {
    flags: i64,
    satellite: i64,
    denylist: i64,
    manifest: Option<ManifestHead>,
}

impl Heads {
    async fn read(pool: &PgPool) -> sqlx::Result<Self> {
        sqlx::query_as(
            "SELECT COALESCE(max(revision) FILTER (WHERE name = 'flags'), 0) AS flags,
                    COALESCE(max(revision) FILTER (WHERE name = 'satellite'), 0) AS satellite,
                    COALESCE(max(revision) FILTER (WHERE name = 'explorer-denylist'), 0) AS denylist,
                    (SELECT ROW(blob_cid, occupied_count, roads_count, empty_count, fetched_at)
                     FROM explore.world_manifest WHERE id = 1) AS manifest
             FROM meta.projection_revisions WHERE name IN ('flags','satellite','explorer-denylist')",
        )
        .fetch_one(pool)
        .await
    }

    async fn installed(&self, state: &Shared, projection: Projection) -> bool {
        match projection {
            Projection::Flags => {
                state
                    .flags
                    .lock_reload()
                    .await
                    .as_ref()
                    .is_some_and(|(app, revision)| {
                        app == &state.settings.feature_flags_app && *revision == self.flags
                    })
            }
            Projection::Satellite => state.satellite.has_revision(self.satellite).await,
            Projection::Denylist => state.denylist.has_revision(self.denylist).await,
            Projection::Manifest => match (state.world_manifest.snapshot(), &self.manifest) {
                (Some(held), Some((cid, occupied, roads, empty, fetched_at))) => {
                    held.cid == *cid
                        && held.counts.occupied == *occupied
                        && held.counts.roads == *roads
                        && held.counts.empty == *empty
                        && held.fetched_at == *fetched_at
                }
                (None, None) => true,
                _ => false,
            },
        }
    }
}

#[derive(Default)]
struct Batch {
    // A failed combined read also gets shared. Each follower then probes its own tables.
    last: Mutex<Option<(Instant, Option<Arc<Heads>>)>>,
}

impl Batch {
    async fn observe(&self, pool: &PgPool, window: Duration) -> Option<Arc<Heads>> {
        let mut last = self.last.lock().await;
        if let Some((finished, heads)) = last.as_ref()
            && finished.elapsed() < window
        {
            return heads.clone();
        }
        // Leave most of the per-job deadline available for an independent query if a
        // table referenced by the shared statement is locked.
        let was_failing = matches!(last.as_ref(), Some((_, None)));
        let heads = match tokio::time::timeout(Duration::from_millis(500), Heads::read(pool)).await
        {
            Ok(Ok(heads)) => Some(Arc::new(heads)),
            Ok(Err(error)) => {
                if !was_failing {
                    tracing::warn!(%error, "Explorer followers falling back to independent reads");
                }
                None
            }
            Err(_) => {
                if !was_failing {
                    tracing::warn!(
                        "Explorer projection observation timed out; using independent reads"
                    );
                }
                None
            }
        };
        *last = Some((Instant::now(), heads.clone()));
        heads
    }

    async fn follow(
        &self,
        state: &Shared,
        projection: Projection,
        window: Duration,
    ) -> anyhow::Result<()> {
        if let Some(heads) = self.observe(&state.pool, window).await
            && heads.installed(state, projection).await
        {
            return Ok(());
        }
        // Hints can predate an admin or mirror publication. Load the current authority
        // under the domain's own lock rather than installing data or a stamp from the hint.
        match projection {
            Projection::Flags => Ok(feature_flags::reload(
                &state.flags,
                &state.pool,
                &state.settings.feature_flags_app,
            )
            .await?),
            Projection::Satellite => state.satellite.load(&state.pool).await,
            Projection::Manifest => {
                state
                    .world_manifest
                    .load(&state.pool, &state.content.storage)
                    .await
            }
            Projection::Denylist => state
                .denylist
                .reload(&state.pool)
                .await
                .context("reloading the denylist"),
        }
    }
}

pub(super) fn spawn(state: &Shared, jobs: &Jobs, every: Duration, timeout: Duration) {
    let start = if jobs.first_pass_now() {
        Instant::now()
    } else {
        Instant::now() + every
    };
    let batch = Arc::new(Batch::default());
    // Share closely scheduled probes, without reusing a result for another full polling cycle.
    let window = Duration::from_millis(250).min(every / 2);
    for (projection, name) in [
        (Projection::Flags, "explorer-flags-reload"),
        (Projection::Satellite, "explorer-satellite-reload"),
        (Projection::Manifest, "explorer-manifest-reload"),
        (Projection::Denylist, "explorer-denylist-reload"),
    ] {
        let (state, batch) = (state.clone(), batch.clone());
        jobs.spawn_periodic_at(name, start, every, move |_| {
            let (state, batch) = (state.clone(), batch.clone());
            async move {
                tokio::time::timeout(timeout, batch.follow(&state, projection, window))
                    .await
                    .context("Explorer projection reload timed out")?
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::api::{
        Settings, Sources,
        tests::{node_with_db_state, scratch_database},
    };

    #[tokio::test]
    async fn four_unchanged_projections_share_one_database_observation() {
        let Some(db) = scratch_database().await else {
            return;
        };
        let checkouts = Arc::new(AtomicUsize::new(0));
        let track = checkouts.clone();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .before_acquire(move |_, _| {
                track.fetch_add(1, Ordering::Relaxed);
                Box::pin(async { Ok(true) })
            })
            .connect_with((*db.pool.connect_options()).clone())
            .await
            .unwrap();
        let state =
            node_with_db_state(Settings::for_tests(Sources::defaults()), pool.clone()).await;
        let batch = Batch::default();
        let window = Duration::from_secs(1);
        let before = checkouts.load(Ordering::Relaxed);
        tokio::try_join!(
            batch.follow(&state, Projection::Flags, window),
            batch.follow(&state, Projection::Satellite, window),
            batch.follow(&state, Projection::Manifest, window),
            batch.follow(&state, Projection::Denylist, window),
        )
        .unwrap();
        assert_eq!(checkouts.load(Ordering::Relaxed) - before, 1);
        // A refresh after the observation can supersede it. A stale hint never installs
        // an older revision or restamps the newer snapshot.
        denylist::set_local(&db.pool, "0xupdated", true)
            .await
            .unwrap();
        state.denylist.reload(&pool).await.unwrap();
        batch
            .follow(&state, Projection::Denylist, window)
            .await
            .unwrap();
        assert!(state.denylist.contains("0xupdated"));
        pool.close().await;
        db.teardown().await;
    }

    #[tokio::test]
    async fn a_locked_manifest_keeps_the_denylist_follower_independent() {
        let Some(db) = scratch_database().await else {
            return;
        };
        let pool = db.second_pool().await;
        let state =
            node_with_db_state(Settings::for_tests(Sources::defaults()), pool.clone()).await;
        let mut blocker = db.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE explore.world_manifest IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        denylist::set_local(&db.pool, "0xblocked", true)
            .await
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(4),
            Batch::default().follow(&state, Projection::Denylist, Duration::from_millis(250)),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(state.denylist.contains("0xblocked"));
        blocker.rollback().await.unwrap();
        pool.close().await;
        db.teardown().await;
    }
}
