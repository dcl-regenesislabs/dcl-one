//! Sync state in the database: the global `sync_frontier` and `sync_heartbeat`
//! system properties, the per-peer cursors (`content.server_sync_cursors`)
//! and the processed-snapshot marks. Every write to the frontier and the
//! cursors is GREATEST-monotonic, so a stale offer can never rewind a
//! persisted resume point. The gauges the status routes read are the shared
//! [`SyncStatus`], updated on the same calls that persist.

use crate::shared::casts::ApproxF64;
use std::collections::HashSet;
use std::sync::Arc;

use sqlx::PgPool;

use super::{SyncError, SyncStatus, Timestamp};

pub struct LiveDeploymentRepository {
    pool: PgPool,
    status: Arc<SyncStatus>,
}

impl LiveDeploymentRepository {
    pub fn new(pool: PgPool, status: Arc<SyncStatus>) -> Self {
        Self { pool, status }
    }

    pub async fn is_entity_deployed(
        &self,
        entity_id: &str,
        timestamp_ms: Timestamp,
    ) -> Result<bool, SyncError> {
        crate::sync_deployer::is_entity_deployed(&self.pool, entity_id, timestamp_ms).await
    }

    /// The persisted global frontier, for tests: nothing in the node reads it back (a peer resumes
    /// from its own cursor, and the in-memory copy follows the writes).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn get_sync_frontier(&self) -> Result<Timestamp, SyncError> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT value FROM content.system_properties WHERE key = 'sync_frontier'",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))?;
        let ts = row.and_then(|v| v.parse::<Timestamp>().ok()).unwrap_or(0);
        if ts > 0 {
            self.status.set_sync_frontier_ms(ts);
        }
        Ok(ts)
    }

    pub async fn set_sync_frontier(&self, timestamp: Timestamp) -> Result<(), SyncError> {
        sqlx::query(
            "INSERT INTO content.system_properties (key, value) VALUES ('sync_frontier', $1)
             ON CONFLICT (key) DO UPDATE SET value = $1",
        )
        .bind(timestamp.to_string())
        .execute(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))?;
        self.status.set_sync_frontier_ms(timestamp);
        Ok(())
    }

    /// Raises the persisted frontier and never lowers it: a stale offer can never rewind it.
    pub async fn advance_sync_frontier(&self, timestamp: Timestamp) -> Result<(), SyncError> {
        sqlx::query(crate::system_properties::RAISE_PROPERTY_SQL)
            .bind(super::status_mirror::FRONTIER_KEY)
            .bind(timestamp.to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| SyncError::Storage(e.to_string()))?;
        self.status.advance_sync_frontier_ms(timestamp);
        Ok(())
    }

    /// The server's own persisted resume point, or None when the server has never had a
    /// confirmed durable point.
    pub async fn get_server_sync_cursor(
        &self,
        server_url: &str,
    ) -> Result<Option<Timestamp>, SyncError> {
        sqlx::query_scalar(
            "SELECT cursor_ms FROM content.server_sync_cursors WHERE server_url = $1",
        )
        .bind(server_url)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))
    }

    /// GREATEST-monotonic advance of one server's own cursor, the per-server counterpart of
    /// `advance_sync_frontier`: a stale offer can never rewind the server's persisted resume
    /// point.
    pub async fn advance_server_sync_cursor(
        &self,
        server_url: &str,
        timestamp: Timestamp,
    ) -> Result<(), SyncError> {
        sqlx::query(ADVANCE_SERVER_SYNC_CURSOR_SQL)
            .bind(server_url)
            .bind(timestamp)
            .execute(&self.pool)
            .await
            .map_err(|e| SyncError::Storage(e.to_string()))?;
        Ok(())
    }

    pub async fn set_sync_heartbeat(&self, timestamp: Timestamp) -> Result<(), SyncError> {
        sqlx::query(
            "INSERT INTO content.system_properties (key, value) VALUES ('sync_heartbeat', $1)
             ON CONFLICT (key) DO UPDATE SET value = $1",
        )
        .bind(timestamp.to_string())
        .execute(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))?;
        crate::metrics::SYNC_HEARTBEAT
            .handle([])
            .set(timestamp.approx_f64() / 1000.);
        self.status.set_heartbeat_ms(timestamp);
        Ok(())
    }

    /// The whole-table deleter repair: each active row takes as its deleter
    /// its nearest newer row of the same type on any of its pointers, by
    /// (entity_timestamp, lower(entity_id)), whatever that row's status (the
    /// rule of the sync flush and the local deploy: a pointer never moves back
    /// to an older entity).
    /// An unpublished local scene is a link of the chain like any other (its
    /// parcels stay empty); a row the repair gives a deleter gives up its
    /// pointers, and the snapshot windows that may still list it are marked for
    /// regeneration, in the same transaction.
    ///
    /// Compiled for tests only (`test-support`): no production path runs it.
    /// The deleter drain ([`super::deleter_drain`]) applies the same rule to the
    /// queued rows and, once per database, to the rows held before the queue.
    /// It is the rule the drain is tested against, and how a test settles its
    /// fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn resolve_deleter_deployments(&self) -> Result<(), SyncError> {
        let start = std::time::Instant::now();
        let storage = |e: sqlx::Error| SyncError::Storage(e.to_string());
        let mut tx = self.pool.begin().await.map_err(storage)?;
        // Waits out a window write in progress, so its row takes the mark below.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(crate::snapshot_gen::SNAPSHOT_ROWS_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let (superseded, cleared, outdated): (i64, i64, i64) = sqlx::query_as(
            r#"
            WITH pointer_successors AS (
                SELECT id AS older_id, active,
                       lead(id) OVER (
                           PARTITION BY entity_type, pointer
                           ORDER BY entity_timestamp, lower(entity_id)
                       ) AS newer_id
                FROM (
                    SELECT DISTINCT id, entity_type, entity_timestamp, entity_id,
                           deleter_deployment IS NULL AS active,
                           unnest(entity_pointers) AS pointer
                    FROM content.deployments d
                ) pointers
                WHERE pointer IS NOT NULL
            ), successors AS (
                SELECT DISTINCT ON (p.older_id) p.older_id, newer.id AS newer_id
                FROM pointer_successors p
                JOIN content.deployments newer ON newer.id = p.newer_id
                WHERE p.active
                ORDER BY p.older_id, newer.entity_timestamp, lower(newer.entity_id)
            ), superseded AS (
                UPDATE content.deployments older
                SET deleter_deployment = successors.newer_id
                FROM successors
                WHERE older.id = successors.older_id
                  AND older.deleter_deployment IS NULL
                RETURNING older.entity_id, older.entity_timestamp
            ), cleared AS (
                DELETE FROM content.active_pointers ap
                USING superseded s
                WHERE ap.entity_id = s.entity_id
                RETURNING ap.pointer
            ), outdated AS (
                -- a marked window is regenerated at the generator's next tick
                UPDATE content.snapshots sn
                SET outdated = true
                WHERE EXISTS (
                    SELECT 1 FROM superseded s
                    WHERE s.entity_timestamp BETWEEN sn.init_timestamp AND sn.end_timestamp)
                RETURNING 1
            )
            SELECT (SELECT count(*) FROM superseded), (SELECT count(*) FROM cleared),
                   (SELECT count(*) FROM outdated)
            "#,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if superseded > 0 {
            // A window pass that read before this commit marks the row it writes.
            sqlx::query(
                "INSERT INTO content.system_properties (key, value) VALUES ($1, '1')
                 ON CONFLICT (key) DO UPDATE
                 SET value = (content.system_properties.value::bigint + 1)::text",
            )
            .bind(crate::snapshot_gen::DELETER_REPAIR_RUNS_KEY)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        }
        // Only ever raised: an older binary never lowers what a newer one recorded.
        sqlx::query(crate::system_properties::RAISE_PROPERTY_SQL)
            .bind(super::deleter_drain::DELETER_REPAIR_KEY)
            .bind(super::deleter_drain::DELETER_REPAIR_VERSION.to_string())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        tx.commit().await.map_err(storage)?;

        tracing::info!(
            rows_affected = superseded,
            pointers_cleared = cleared,
            snapshots_outdated = outdated,
            elapsed_ms = crate::shared::casts::millis(start.elapsed()),
            "Resolved deleter_deployment"
        );
        Ok(())
    }
}

/// GREATEST-monotonic upsert of one server's own cursor: the per-server resume state has the
/// same never-rewinds guarantee as the global frontier.
const ADVANCE_SERVER_SYNC_CURSOR_SQL: &str = "INSERT INTO content.server_sync_cursors (server_url, cursor_ms, updated_at) VALUES ($1, $2, timezone('UTC', now())) ON CONFLICT (server_url) DO UPDATE SET cursor_ms = GREATEST(content.server_sync_cursors.cursor_ms, EXCLUDED.cursor_ms), updated_at = timezone('UTC', now())";

pub struct LiveProcessedSnapshotStore {
    pool: PgPool,
}

const PROCESSED_SNAPSHOT_LOOKUP_CHUNK_SIZE: usize = 1000;

impl LiveProcessedSnapshotStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn filter_processed(
        &self,
        hashes: &[String],
        entity_types: Option<&[String]>,
    ) -> Result<HashSet<String>, SyncError> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT hash FROM content.processed_snapshots
             WHERE hash = ANY($1) AND (entity_types IS NULL OR entity_types @> $2::text[])",
        )
        .bind(hashes)
        .bind(entity_types)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))?;
        Ok(rows.into_iter().collect())
    }

    /// Port of upstream's `filterProcessedSnapshotsInChunks`. Serial rather than concurrent on
    /// purpose: the point is to bound the load one decision pass puts on storage, and issuing every
    /// chunk at once would keep the peak it is meant to remove.
    pub async fn filter_processed_in_chunks(
        &self,
        hashes: impl IntoIterator<Item = String>,
        entity_types: Option<&HashSet<String>>,
    ) -> Result<HashSet<String>, SyncError> {
        let entity_types = entity_types.map(|types| types.iter().cloned().collect::<Vec<_>>());
        let mut processed = HashSet::new();
        let mut chunk: Vec<String> = Vec::with_capacity(PROCESSED_SNAPSHOT_LOOKUP_CHUNK_SIZE);
        for hash in hashes {
            chunk.push(hash);
            if chunk.len() == PROCESSED_SNAPSHOT_LOOKUP_CHUNK_SIZE {
                processed.extend(
                    self.filter_processed(&chunk, entity_types.as_deref())
                        .await?,
                );
                chunk.clear();
            }
        }
        if !chunk.is_empty() {
            processed.extend(
                self.filter_processed(&chunk, entity_types.as_deref())
                    .await?,
            );
        }
        Ok(processed)
    }

    /// The subset of `hashes` this node generated itself: rows of its own
    /// `content.snapshots` (upstream's `snapshotStorage.has`). A peer
    /// advertising one serves exactly the entities this node already holds
    /// active, so the bootstrap pass skips it without downloading. The table
    /// holds one row per generation window (tens of rows), so the probe is a
    /// scan of it, not an index.
    pub async fn own_snapshot_hashes(
        &self,
        hashes: &[String],
    ) -> Result<HashSet<String>, SyncError> {
        if hashes.is_empty() {
            return Ok(HashSet::new());
        }
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT DISTINCT hash FROM content.snapshots WHERE hash = ANY($1)")
                .bind(hashes)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| SyncError::Storage(e.to_string()))?;
        Ok(rows.into_iter().collect())
    }

    /// Record coverage per hash. NULL means every entity type, while an empty
    /// legacy receipt has no known coverage. Concurrent passes can only add coverage.
    pub async fn mark_processed_many(
        &self,
        hashes: &[String],
        entity_types: Option<&HashSet<String>>,
    ) -> Result<(), SyncError> {
        if hashes.is_empty() {
            return Ok(());
        }
        let entity_types = entity_types.map(|types| types.iter().cloned().collect::<Vec<_>>());
        sqlx::query(
            "INSERT INTO content.processed_snapshots AS saved (hash, process_time, entity_types)
             SELECT DISTINCT h, timezone('UTC', now()), $2::text[] FROM unnest($1::text[]) AS h
             ON CONFLICT (hash) DO UPDATE SET
                 process_time = EXCLUDED.process_time,
                 entity_types = CASE WHEN EXCLUDED.entity_types IS NULL THEN NULL
                     ELSE ARRAY(SELECT DISTINCT t FROM unnest(saved.entity_types || EXCLUDED.entity_types) AS t ORDER BY t)
                 END
             WHERE saved.entity_types IS NOT NULL
               AND (EXCLUDED.entity_types IS NULL OR NOT saved.entity_types @> EXCLUDED.entity_types)",
        )
        .bind(hashes)
        .bind(entity_types)
        .execute(&self.pool)
        .await
        .map_err(|e| SyncError::Storage(e.to_string()))?;
        Ok(())
    }
}

#[allow(
    clippy::cast_sign_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_test_support::{test_pool, unique};

    #[test]
    fn server_sync_cursor_upsert_is_greatest_monotonic() {
        assert!(
            ADVANCE_SERVER_SYNC_CURSOR_SQL
                .contains("GREATEST(content.server_sync_cursors.cursor_ms, EXCLUDED.cursor_ms)")
        );
        assert!(ADVANCE_SERVER_SYNC_CURSOR_SQL.contains("ON CONFLICT (server_url) DO UPDATE"));
    }

    /// A database of its own for a test that rewrites the whole table (the repair) or a
    /// node-wide key (the sync frontier), with the admin pool that drops it.
    async fn repair_database() -> Option<(PgPool, PgPool, String)> {
        let base_url = std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
        let opts: sqlx::postgres::PgConnectOptions = base_url.parse().unwrap();
        let admin = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("catalyst_test_repair_{}", &unique()[..12]);
        crate::db::scratch::create_database_with_schema(&admin, &name).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(6)
            .connect_with(opts.database(&name))
            .await
            .unwrap();
        Some((admin, pool, name))
    }

    async fn drop_repair_database(admin: PgPool, pool: PgPool, name: &str) {
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{name}\" WITH (FORCE)"
        )))
        .execute(&admin)
        .await
        .unwrap();
    }

    /// The frontier goes through the shared raise: an older offer leaves the row as it is, a
    /// newer one raises it, and the status follows the row.
    #[tokio::test]
    async fn the_sync_frontier_is_only_ever_raised() {
        let Some((admin, pool, name)) = repair_database().await else {
            return;
        };
        let repo = LiveDeploymentRepository::new(pool.clone(), Arc::new(SyncStatus::default()));
        let row = || async {
            sqlx::query_scalar::<_, String>(
                "SELECT value FROM content.system_properties WHERE key = $1",
            )
            .bind(super::super::status_mirror::FRONTIER_KEY)
            .fetch_optional(&pool)
            .await
            .unwrap()
        };
        let at: Timestamp = 1_700_000_000_000;
        repo.advance_sync_frontier(at).await.unwrap();
        assert_eq!(row().await.as_deref(), Some("1700000000000"));
        repo.advance_sync_frontier(at - 1).await.unwrap();
        assert_eq!(
            row().await.as_deref(),
            Some("1700000000000"),
            "an older offer never lowers the frontier"
        );
        repo.advance_sync_frontier(at + 1).await.unwrap();
        assert_eq!(row().await.as_deref(), Some("1700000000001"));
        assert_eq!(repo.get_sync_frontier().await.unwrap(), at + 1);
        drop_repair_database(admin, pool, &name).await;
    }

    async fn insert_scene(pool: &PgPool, id: &str, ts: f64, pointer: &str) {
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id,
                 entity_timestamp, entity_pointers, local_timestamp, auth_chain)
             VALUES ('0xabc', 'v3', 'scene', $1, to_timestamp($2 / 1000.0), ARRAY[$3],
                     timezone('UTC', now()), '[]')",
        )
        .bind(id)
        .bind(ts)
        .bind(pointer)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn deleters(pool: &PgPool) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT o.entity_id, d.entity_id FROM content.deployments o
             LEFT JOIN content.deployments d ON d.id = o.deleter_deployment ORDER BY o.entity_id",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// The repair's version marker only rises: a newer version recorded on the
    /// database survives a run of this one, and counts as done.
    #[tokio::test]
    async fn the_deleter_repair_marker_is_never_lowered() {
        use super::super::deleter_drain::{
            DELETER_REPAIR_KEY, DELETER_REPAIR_VERSION, repair_done,
        };
        let Some((admin, pool, name)) = repair_database().await else {
            return;
        };
        let repo = LiveDeploymentRepository::new(pool.clone(), Arc::new(SyncStatus::default()));
        let marker = || async {
            sqlx::query_scalar::<_, String>(
                "SELECT value FROM content.system_properties WHERE key = $1",
            )
            .bind(DELETER_REPAIR_KEY)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        // A database stamped before the deleter queue: no marker yet.
        sqlx::query("DELETE FROM content.system_properties WHERE key = $1")
            .bind(DELETER_REPAIR_KEY)
            .execute(&pool)
            .await
            .unwrap();
        assert!(!repair_done(&pool).await.unwrap());
        repo.resolve_deleter_deployments().await.unwrap();
        assert_eq!(marker().await, DELETER_REPAIR_VERSION.to_string());

        let newer = (DELETER_REPAIR_VERSION + 1).to_string();
        sqlx::query("UPDATE content.system_properties SET value = $2 WHERE key = $1")
            .bind(DELETER_REPAIR_KEY)
            .bind(&newer)
            .execute(&pool)
            .await
            .unwrap();
        repo.resolve_deleter_deployments().await.unwrap();
        assert_eq!(marker().await, newer);
        assert!(repair_done(&pool).await.unwrap());

        drop_repair_database(admin, pool, &name).await;
    }

    /// The whole-table repair walks each pointer's chain of rows; an
    /// unpublished local scene is a link of it like any other, so the peer scene
    /// older than it gains the tombstone as its deleter.
    #[tokio::test]
    async fn the_deleter_repair_keeps_unpublished_local_scenes_in_the_chain() {
        let Some((admin, pool, name)) = repair_database().await else {
            return;
        };
        for (id, ts) in [
            ("bafypeer", 1_000.0),
            ("bafylocal", 2_000.0),
            ("bafyold", 500.0),
        ] {
            insert_scene(&pool, id, ts, "0,0").await;
        }
        sqlx::query(
            "INSERT INTO content.local_entities (entity_id, signer, tombstoned_at)
             VALUES ('bafylocal', '0xabc', timezone('UTC', now()))",
        )
        .execute(&pool)
        .await
        .unwrap();

        LiveDeploymentRepository::new(pool.clone(), Arc::new(SyncStatus::default()))
            .resolve_deleter_deployments()
            .await
            .unwrap();
        assert_eq!(
            deleters(&pool).await,
            vec![
                ("bafylocal".into(), None),
                ("bafyold".into(), Some("bafypeer".into())),
                ("bafypeer".into(), Some("bafylocal".into())),
            ]
        );

        drop_repair_database(admin, pool, &name).await;
    }

    /// A row the repair gives a deleter gives up its pointers: on 0,0 the scene an
    /// unpublished local scene had superseded but that still holds the parcel goes,
    /// leaving it empty; on 0,1 the newest scene keeps the parcel.
    #[tokio::test]
    async fn the_deleter_repair_clears_the_pointers_of_rows_it_supersedes() {
        let Some((admin, pool, name)) = repair_database().await else {
            return;
        };
        for (id, ts, pointer) in [
            ("bafyold", 500.0, "0,0"),
            ("bafypeer", 1_000.0, "0,0"),
            ("bafylocal", 2_000.0, "0,0"),
            ("bafymid", 1_500.0, "0,1"),
            ("bafynewest", 3_000.0, "0,1"),
        ] {
            insert_scene(&pool, id, ts, pointer).await;
        }
        for sql in [
            "INSERT INTO content.local_entities (entity_id, signer, tombstoned_at)
             VALUES ('bafylocal', '0xabc', timezone('UTC', now()))",
            "UPDATE content.deployments o SET deleter_deployment = d.id
             FROM content.deployments d
             WHERE o.entity_id = 'bafyold' AND d.entity_id = 'bafypeer'",
            "INSERT INTO content.active_pointers (pointer, entity_id, entity_type)
             VALUES ('0,0', 'bafypeer', 'scene'), ('0,1', 'bafynewest', 'scene')",
        ] {
            sqlx::query(sql).execute(&pool).await.unwrap();
        }

        LiveDeploymentRepository::new(pool.clone(), Arc::new(SyncStatus::default()))
            .resolve_deleter_deployments()
            .await
            .unwrap();
        assert_eq!(
            deleters(&pool).await,
            vec![
                ("bafylocal".into(), None),
                ("bafymid".into(), Some("bafynewest".into())),
                ("bafynewest".into(), None),
                ("bafyold".into(), Some("bafypeer".into())),
                ("bafypeer".into(), Some("bafylocal".into())),
            ]
        );
        let active: Vec<(String, String)> = sqlx::query_as(
            "SELECT pointer, entity_id FROM content.active_pointers ORDER BY pointer",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(active, vec![("0,1".into(), "bafynewest".into())]);

        drop_repair_database(admin, pool, &name).await;
    }

    #[tokio::test]
    async fn processed_marks_round_trip_in_chunks() {
        let Some(pool) = test_pool(2).await else {
            return;
        };
        let store = LiveProcessedSnapshotStore::new(pool.clone());
        let tag = unique();
        let hashes: Vec<String> = (0..2_005).map(|i| format!("snap-{tag}-{i}")).collect();
        store
            .mark_processed_many(&hashes[..1_500], None)
            .await
            .unwrap();
        store
            .mark_processed_many(&hashes[1_500..1_501], None)
            .await
            .unwrap();
        store
            .mark_processed_many(&hashes[1_500..1_501], None)
            .await
            .unwrap();

        let processed = store
            .filter_processed_in_chunks(hashes.iter().cloned(), None)
            .await
            .unwrap();
        assert_eq!(processed.len(), 1_501);
        assert!(processed.contains(&hashes[0]) && processed.contains(&hashes[1_500]));
        assert!(!processed.contains(&hashes[1_501]));

        sqlx::query("DELETE FROM content.processed_snapshots WHERE hash LIKE $1")
            .bind(format!("snap-{tag}-%"))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn snapshot_receipts_skip_only_covered_entity_types() {
        let Some(pool) = test_pool(2).await else {
            return;
        };
        let store = LiveProcessedSnapshotStore::new(pool.clone());
        let hash = format!("snap-scope-{}", unique());
        let hashes = std::slice::from_ref(&hash);
        let scene = HashSet::from(["scene".to_string()]);
        let profile = HashSet::from(["profile".to_string()]);
        let widened = HashSet::from(["scene".to_string(), "profile".to_string()]);
        sqlx::query(
            "INSERT INTO content.processed_snapshots (hash, process_time) VALUES ($1, now())",
        )
        .bind(&hash)
        .execute(&pool)
        .await
        .unwrap();

        let covered = |scope| store.filter_processed_in_chunks(hashes.iter().cloned(), scope);
        assert!(covered(Some(&scene)).await.unwrap().is_empty());
        assert!(covered(None).await.unwrap().is_empty());

        store
            .mark_processed_many(hashes, Some(&scene))
            .await
            .unwrap();
        assert!(covered(Some(&scene)).await.unwrap().contains(&hash));
        assert!(covered(Some(&widened)).await.unwrap().is_empty());
        assert!(covered(None).await.unwrap().is_empty());

        store
            .mark_processed_many(hashes, Some(&profile))
            .await
            .unwrap();
        assert!(covered(Some(&widened)).await.unwrap().contains(&hash));
        assert!(covered(None).await.unwrap().is_empty());

        store.mark_processed_many(hashes, None).await.unwrap();
        store
            .mark_processed_many(hashes, Some(&scene))
            .await
            .unwrap();
        assert!(covered(Some(&widened)).await.unwrap().contains(&hash));
        assert!(covered(None).await.unwrap().contains(&hash));

        sqlx::query("DELETE FROM content.processed_snapshots WHERE hash = $1")
            .bind(&hash)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// The own-snapshot probe answers exactly the advertised hashes that are
    /// rows of this node's content.snapshots, whatever their window.
    #[tokio::test]
    async fn own_snapshot_hashes_are_the_rows_of_content_snapshots() {
        let Some(pool) = test_pool(2).await else {
            return;
        };
        let store = LiveProcessedSnapshotStore::new(pool.clone());
        let tag = unique();
        let ours = [format!("bafy-own-{tag}-a"), format!("bafy-own-{tag}-b")];
        let offset: i64 = sqlx::query_scalar("SELECT (random() * 1e9)::bigint")
            .fetch_one(&pool)
            .await
            .unwrap();
        for (i, hash) in ours.iter().enumerate() {
            sqlx::query(
                "INSERT INTO content.snapshots
                     (hash, init_timestamp, end_timestamp, replaced_hashes, number_of_entities, generation_time)
                 VALUES ($1, to_timestamp(4102444800 + $2 + $3 * 86400) AT TIME ZONE 'UTC',
                         to_timestamp(4102444800 + $2 + ($3 + 1) * 86400) AT TIME ZONE 'UTC',
                         '{}', 0, timezone('UTC', now()))",
            )
            .bind(hash)
            .bind(offset.approx_f64())
            .bind(i.approx_f64())
            .execute(&pool)
            .await
            .unwrap();
        }
        let advertised = vec![ours[0].clone(), format!("bafy-peer-{tag}"), ours[1].clone()];
        let own = store.own_snapshot_hashes(&advertised).await.unwrap();
        assert_eq!(own, ours.iter().cloned().collect::<HashSet<_>>());
        assert!(store.own_snapshot_hashes(&[]).await.unwrap().is_empty());

        sqlx::query("DELETE FROM content.snapshots WHERE hash LIKE $1")
            .bind(format!("bafy-own-{tag}-%"))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_heartbeat_and_frontier_feed_the_shared_status() {
        let Some(pool) = test_pool(2).await else {
            return;
        };
        let status = Arc::new(SyncStatus::default());
        let repo = LiveDeploymentRepository::new(pool.clone(), status.clone());
        let server = format!("https://{}.example/content", unique());

        repo.set_sync_heartbeat(4_242).await.unwrap();
        assert_eq!(status.heartbeat_ms(), Some(4_242));

        repo.advance_server_sync_cursor(&server, 7).await.unwrap();
        repo.advance_server_sync_cursor(&server, 5).await.unwrap();
        assert_eq!(repo.get_server_sync_cursor(&server).await.unwrap(), Some(7));

        sqlx::query("DELETE FROM content.server_sync_cursors WHERE server_url = $1")
            .bind(&server)
            .execute(&pool)
            .await
            .unwrap();
    }
}
