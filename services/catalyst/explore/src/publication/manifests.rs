//! The asset-bundle manifests of held entities, kept as rows of
//! `ops.asset_bundle_manifests` ([`PgManifests`]) instead of files on the
//! bundle mount: one row per `manifest/<entityId>_<platform>.json` with the
//! producer's bytes, their SHA-256 and a generation drawn from
//! `ops.file_publication_generation` on every write, so a value never
//! returns. The files a manifest lists stay on the mount under
//! [`super::PublishedStore`]; a `manifest/…` file on a mount is not read.
//!
//! Writers are ordered by generation. A writer reads the row's generation
//! before it fetches ([`Manifests::generation`]) and offers its bytes with it
//! ([`Manifests::put`]), one statement that writes only while the row is
//! still the one read: no row when none was read, the same generation
//! otherwise. Retiring a manifest ([`Manifests::retire`]) leaves a tombstone
//! (no body, a new generation) for [`TOMBSTONE_RETENTION`], so a fetch that
//! started before the retirement is refused on every replica, and one that
//! started after it, at the tombstone's generation, brings the key back. A
//! key with no row gets no tombstone.
//!
//! A row also lists the shared bundles its manifest names (`assets`, each
//! `<version>/assets/<file>`). A denied entity's tombstone keeps its list for
//! as long as it is kept, and each shared bundle on it that no live row lists
//! is retired ([`Manifests::unlisted`], decided again under the bundle's
//! ledger hold). A writer locks the ledger rows of the shared bundles its
//! publication relied on (`FOR SHARE`) in the transaction of its write, so a
//! retirement of one either sees the new row or finishes first and refuses
//! the write ([`Put::Unpublished`]). An offer of the bytes and list the row
//! read already holds is kept without a transaction. Every write sets the
//! list; a live row with none (only one written by hand) reads as listing
//! every bundle until
//! [`Manifests::fill_list`] sets it from its body.

use std::time::Duration;

use anyhow::{Context, Result};
use sha2::{Digest as _, Sha256};

/// The largest manifest body a row holds (the table's check): the bound the
/// conversion job reads a manifest to.
pub const MAX_MANIFEST_BYTES: usize = 4 << 20;

/// How long a retired manifest's tombstone is kept: far past any manifest
/// fetch and publication. A writer still holding an older generation when it
/// goes finds no row and is refused all the same.
pub const TOMBSTONE_RETENTION: Duration = Duration::from_secs(7 * 24 * 3600);

/// Tombstones one sweep statement deletes at most.
const TOMBSTONE_SWEEP_BATCH: i64 = 1000;

/// How long a manifest write waits for a retirement holding a shared bundle
/// it relied on.
const RELIED_LOCK_WAIT: Duration = Duration::from_secs(5);

/// What [`Manifests::put`] did with the offered bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    /// The row now holds the offered bytes.
    Written,
    /// The row already held these very bytes; nothing was written.
    Kept,
    /// The row changed since its generation was read (retired, written by
    /// another writer, or swept); nothing was written.
    Overtaken,
    /// The body is empty or larger than [`MAX_MANIFEST_BYTES`]; nothing was
    /// written.
    Unfit,
    /// A shared bundle the publication relied on is no longer published (a
    /// denial retired it meanwhile); nothing was written.
    Unpublished,
    /// The operator's denylist (`content.denylist`) names the entity, read
    /// by the write statement itself; nothing was written.
    Denied,
}

/// The shared bundles of a manifest offered to [`Manifests::put`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Assets<'a> {
    /// `<version>/assets/<file>` for every file the manifest lists: what the
    /// row records.
    pub listed: &'a [String],
    /// The ones of `listed` the publication found or placed there, which
    /// must still be published when the row is written.
    pub relied: &'a [String],
}

/// The stored manifests.
#[async_trait::async_trait]
pub trait Manifests: Send + Sync + std::fmt::Debug {
    /// The generation of `key`'s row, tombstone included, read without its
    /// body; `None`: no row.
    async fn generation(&self, key: &str) -> Result<Option<i64>>;
    /// The stored body of `key`; `None` for no row, for a tombstone and
    /// for a body that no longer hashes to its row's digest (reported, never
    /// served).
    async fn body(&self, key: &str) -> Result<Option<Vec<u8>>>;
    /// Stores `body` as `key`, the manifest of `entity` listing `assets`,
    /// only while the row is the one `read` (what [`Self::generation`]
    /// answered before the fetch), every relied bundle is still published
    /// and `content.denylist` does not name `entity` ([`Put::Denied`]): one
    /// conditional statement, in a transaction that holds the relied
    /// bundles' ledger rows. A row still at `read` that holds
    /// these bytes and a list answers [`Put::Kept`] with no transaction.
    async fn put(
        &self,
        key: &str,
        entity: &str,
        body: &[u8],
        read: Option<i64>,
        assets: Assets<'_>,
    ) -> Result<Put>;
    /// Leaves `key`'s live row a tombstone under a new generation, keeping
    /// its list of shared bundles, and answers that list; `None` when there
    /// is no row or it is one already.
    async fn retire(&self, key: &str) -> Result<Option<Vec<String>>>;
    /// The ones of `assets` (shared bundle keys) no live row lists.
    async fn unlisted(&self, assets: &[String]) -> Result<Vec<String>>;
    /// A read, run when awaited, of whether a live row lists the shared
    /// bundle `asset`: the check a retirement asks under the bundle's hold.
    fn listed_check(&self, asset: &str) -> super::KeptCheck;
    /// At most `limit` tombstones after `after` in key order that still list
    /// shared bundles (a denial's), each with its list.
    async fn denied_lists(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Vec<String>)>>;
    /// Deletes the tombstones older than `older_than`; answers how many.
    async fn sweep_tombstones(&self, older_than: Duration) -> Result<u64>;
    /// Whether a live row has no list of shared bundles: such a row reads as
    /// listing every one, so no denial's bundle is retired while it stands.
    async fn lists_missing(&self) -> Result<bool>;
    /// Live rows with no list after `after` in key order, each with its
    /// generation and body: at most `limit` rows, and past the first, none
    /// that brings their bodies over `bytes`.
    async fn without_list(
        &self,
        after: Option<&str>,
        limit: usize,
        bytes: usize,
    ) -> Result<Vec<(String, i64, Vec<u8>)>>;
    /// Sets the list of `key`'s live row while it is still at `generation`
    /// with none; whether it did.
    async fn fill_list(&self, key: &str, generation: i64, assets: &[String]) -> Result<bool>;
}

/// The production store: `ops.asset_bundle_manifests`.
#[derive(Clone, Debug)]
pub struct PgManifests {
    pool: sqlx::PgPool,
}

impl PgManifests {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait::async_trait]
impl Manifests for PgManifests {
    async fn generation(&self, key: &str) -> Result<Option<i64>> {
        sqlx::query_scalar("SELECT generation FROM ops.asset_bundle_manifests WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .with_context(|| format!("reading the manifest row of {key}"))
    }

    async fn body(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let row: Option<(Option<Vec<u8>>, Option<Vec<u8>>)> =
            sqlx::query_as("SELECT body, sha256 FROM ops.asset_bundle_manifests WHERE key = $1")
                .bind(key)
                .fetch_optional(&self.pool)
                .await
                .with_context(|| format!("reading the stored manifest {key}"))?;
        let Some((Some(body), sha256)) = row else {
            return Ok(None);
        };
        if sha256.as_deref() != Some(Sha256::digest(&body).as_slice()) {
            tracing::error!(
                key,
                "a stored manifest does not hash to its row's digest; not served"
            );
            return Ok(None);
        }
        Ok(Some(body))
    }

    async fn put(
        &self,
        key: &str,
        entity: &str,
        body: &[u8],
        read: Option<i64>,
        assets: Assets<'_>,
    ) -> Result<Put> {
        if body.is_empty() || body.len() > MAX_MANIFEST_BYTES {
            return Ok(Put::Unfit);
        }
        let sha256: [u8; 32] = Sha256::digest(body).into();
        if let Some(read) = read {
            // The row read already holds these bytes and their list: nothing to write or lock.
            let same: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM ops.asset_bundle_manifests \
                 WHERE key = $1 AND generation = $2 AND sha256 = $3 AND assets IS NOT NULL)",
            )
            .bind(key)
            .bind(read)
            .bind(sha256.as_slice())
            .fetch_one(&self.pool)
            .await
            .with_context(|| format!("reading the manifest row of {key}"))?;
            if same {
                return Ok(Put::Kept);
            }
        }
        let mut relied = assets.relied.to_vec();
        relied.sort_unstable();
        relied.dedup();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("opening a manifest write")?;
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(format!("{}ms", RELIED_LOCK_WAIT.as_millis()))
            .execute(&mut *tx)
            .await?;
        if !relied.is_empty() {
            // Waits for a retirement holding one; a row it deleted is skipped.
            let held: Vec<String> = sqlx::query_scalar(
                "SELECT key FROM ops.file_publications \
                 WHERE namespace = $1 AND key = ANY($2) AND sha256 IS NOT NULL \
                 ORDER BY key FOR SHARE",
            )
            .bind(super::ASSET_BUNDLES)
            .bind(&relied)
            .fetch_all(&mut *tx)
            .await
            .with_context(|| format!("holding the shared bundles of the manifest {key}"))?;
            if held.len() < relied.len() {
                return Ok(Put::Unpublished);
            }
        }
        // Offered only while the row read still stands: with none read, the
        // insert conflicts with any row since; with one read, a swept row
        // offers nothing and another generation updates nothing. Nor while
        // the operator's denylist names the entity. `same` and `denied` are
        // read from the statement's snapshot, before its own write.
        let (written, same, denied): (Option<i64>, Option<bool>, bool) = sqlx::query_as(
            "WITH denied AS ( \
               SELECT EXISTS (SELECT 1 FROM content.denylist WHERE id = $2) AS denied), \
             written AS ( \
               INSERT INTO ops.asset_bundle_manifests AS m \
                 (key, entity_id, body, sha256, generation, assets) \
               SELECT $1, $2, $3, $4, nextval('ops.file_publication_generation'), $6 \
               WHERE NOT (SELECT denied FROM denied) \
                 AND ($5::bigint IS NULL \
                  OR EXISTS (SELECT 1 FROM ops.asset_bundle_manifests \
                             WHERE key = $1 AND generation = $5)) \
               ON CONFLICT (key) DO UPDATE \
                 SET entity_id = EXCLUDED.entity_id, body = EXCLUDED.body, \
                     sha256 = EXCLUDED.sha256, generation = EXCLUDED.generation, \
                     assets = EXCLUDED.assets, published_at = now(), retired_at = NULL \
                 WHERE m.generation = $5 \
                   AND (m.sha256 IS DISTINCT FROM EXCLUDED.sha256 OR m.assets IS NULL) \
               RETURNING m.generation) \
             SELECT (SELECT generation FROM written), \
                    (SELECT sha256 = $4 FROM ops.asset_bundle_manifests WHERE key = $1), \
                    (SELECT denied FROM denied)",
        )
        .bind(key)
        .bind(entity)
        .bind(body)
        .bind(sha256.as_slice())
        .bind(read)
        .bind(assets.listed)
        .fetch_one(&mut *tx)
        .await
        .with_context(|| format!("storing the manifest {key}"))?;
        tx.commit()
            .await
            .with_context(|| format!("committing the manifest {key}"))?;
        Ok(match (written, same, denied) {
            (Some(_), _, _) => Put::Written,
            (None, _, true) => Put::Denied,
            (None, Some(true), _) => Put::Kept,
            (None, _, _) => Put::Overtaken,
        })
    }

    async fn retire(&self, key: &str) -> Result<Option<Vec<String>>> {
        let retired: Option<Option<Vec<String>>> = sqlx::query_scalar(
            "UPDATE ops.asset_bundle_manifests \
             SET body = NULL, sha256 = NULL, retired_at = now(), \
                 generation = nextval('ops.file_publication_generation') \
             WHERE key = $1 AND retired_at IS NULL \
             RETURNING assets",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await
        .with_context(|| format!("retiring the manifest {key}"))?;
        Ok(retired.map(Option::unwrap_or_default))
    }

    async fn unlisted(&self, assets: &[String]) -> Result<Vec<String>> {
        // One probe of `asset_bundle_manifests_assets_idx` per bundle.
        sqlx::query_scalar(
            "SELECT DISTINCT a FROM unnest($1::text[]) AS a \
             WHERE NOT EXISTS (SELECT 1 FROM ops.asset_bundle_manifests m \
                               WHERE m.retired_at IS NULL AND m.assets @> ARRAY[a]) \
               AND NOT EXISTS (SELECT 1 FROM ops.asset_bundle_manifests m \
                               WHERE m.retired_at IS NULL AND m.assets IS NULL)",
        )
        .bind(assets)
        .fetch_all(&self.pool)
        .await
        .context("reading which shared bundles no live manifest lists")
    }

    fn listed_check(&self, asset: &str) -> super::KeptCheck {
        let (pool, asset) = (self.pool.clone(), asset.to_string());
        Box::pin(async move {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM ops.asset_bundle_manifests \
                                WHERE retired_at IS NULL \
                                  AND (assets @> ARRAY[$1] OR assets IS NULL))",
            )
            .bind(&asset)
            .fetch_one(&pool)
            .await
            .with_context(|| format!("reading whether a live manifest lists {asset}"))
        })
    }

    async fn denied_lists(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Vec<String>)>> {
        sqlx::query_as(
            "SELECT key, assets FROM ops.asset_bundle_manifests \
             WHERE retired_at IS NOT NULL AND assets IS NOT NULL \
               AND ($1::text IS NULL OR key > $1) \
             ORDER BY key LIMIT $2",
        )
        .bind(after)
        .bind(i64::try_from(limit).context("a batch too large")?)
        .fetch_all(&self.pool)
        .await
        .context("reading the denied manifests' shared bundles")
    }

    async fn sweep_tombstones(&self, older_than: Duration) -> Result<u64> {
        let mut deleted = 0;
        loop {
            let batch = sqlx::query(
                "DELETE FROM ops.asset_bundle_manifests WHERE key IN ( \
                   SELECT key FROM ops.asset_bundle_manifests \
                   WHERE retired_at IS NOT NULL \
                     AND retired_at < now() - make_interval(secs => $1) \
                   ORDER BY retired_at LIMIT $2 FOR UPDATE SKIP LOCKED)",
            )
            .bind(older_than.as_secs_f64())
            .bind(TOMBSTONE_SWEEP_BATCH)
            .execute(&self.pool)
            .await
            .context("sweeping the manifest tombstones")?
            .rows_affected();
            deleted += batch;
            if batch < TOMBSTONE_SWEEP_BATCH as u64 {
                return Ok(deleted);
            }
        }
    }

    async fn lists_missing(&self) -> Result<bool> {
        // One probe of `asset_bundle_manifests_unlisted_idx`.
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ops.asset_bundle_manifests \
                            WHERE retired_at IS NULL AND assets IS NULL)",
        )
        .fetch_one(&self.pool)
        .await
        .context("reading whether a live manifest has no list")
    }

    async fn without_list(
        &self,
        after: Option<&str>,
        limit: usize,
        bytes: usize,
    ) -> Result<Vec<(String, i64, Vec<u8>)>> {
        // `octet_length` reads a stored body's size without its bytes.
        sqlx::query_as(
            "SELECT key, generation, body FROM ( \
               SELECT key, generation, body, \
                      sum(octet_length(body)) OVER (ORDER BY key) - octet_length(body) AS before \
               FROM (SELECT key, generation, body FROM ops.asset_bundle_manifests \
                     WHERE retired_at IS NULL AND assets IS NULL \
                       AND ($1::text IS NULL OR key > $1) \
                     ORDER BY key LIMIT $2) rows) sized \
             WHERE before = 0 OR before + octet_length(body) <= $3 \
             ORDER BY key",
        )
        .bind(after)
        .bind(i64::try_from(limit).context("a batch too large")?)
        .bind(i64::try_from(bytes).context("a batch too large")?)
        .fetch_all(&self.pool)
        .await
        .context("reading the live manifests without a list")
    }

    async fn fill_list(&self, key: &str, generation: i64, assets: &[String]) -> Result<bool> {
        // Narrows what the row reads as listing: no ledger row to hold, no new generation.
        Ok(sqlx::query(
            "UPDATE ops.asset_bundle_manifests SET assets = $3 \
             WHERE key = $1 AND generation = $2 AND retired_at IS NULL AND assets IS NULL",
        )
        .bind(key)
        .bind(generation)
        .bind(assets)
        .execute(&self.pool)
        .await
        .with_context(|| format!("filling the list of the manifest {key}"))?
        .rows_affected()
            == 1)
    }
}

/// A process-local [`Manifests`] for tests, with [`PgManifests`]'s rules.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct MemoryManifests {
    rows: std::sync::Arc<parking_lot::Mutex<std::collections::HashMap<String, MemoryRow>>>,
    generation: std::sync::atomic::AtomicI64,
    writes: std::sync::atomic::AtomicUsize,
    /// The ledger whose rows a write holds, as `FOR SHARE` does.
    ledger: std::sync::OnceLock<std::sync::Arc<dyn super::Ledger>>,
}

#[cfg(test)]
#[derive(Debug)]
struct MemoryRow {
    entity: String,
    body: Option<Vec<u8>>,
    generation: i64,
    retired: Option<std::time::Instant>,
    assets: Option<Vec<String>>,
}

#[cfg(test)]
impl MemoryManifests {
    pub(crate) fn shared() -> std::sync::Arc<Self> {
        std::sync::Arc::default()
    }

    fn next(&self) -> i64 {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    /// Holds the shared bundles a write relied on in `ledger`, a
    /// [`super::MemoryLedger`]; the first one given stays.
    pub(crate) fn use_ledger(&self, ledger: &std::sync::Arc<dyn super::Ledger>) {
        let _ = self.ledger.set(ledger.clone());
    }

    /// Drops the list of `key`'s tombstone, as the holding sweep does for an
    /// entity merely not held.
    pub(crate) fn drop_list(&self, key: &str) {
        if let Some(row) = self
            .rows
            .lock()
            .get_mut(key)
            .filter(|row| row.retired.is_some())
        {
            row.assets = None;
        }
    }

    /// The list `key`'s row keeps, live or tombstone.
    pub(crate) fn list(&self, key: &str) -> Option<Vec<String>> {
        self.rows.lock().get(key)?.assets.clone()
    }

    /// How many rows were written or retired so far.
    pub(crate) fn writes(&self) -> usize {
        self.writes.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Whether `key` has a row, live or tombstone.
    pub(crate) fn has_row(&self, key: &str) -> bool {
        self.rows.lock().contains_key(key)
    }

    /// The live rows in key order, each key with its stored entity id.
    pub(crate) fn live_rows(&self) -> Vec<(String, String)> {
        let rows = self.rows.lock();
        let mut live: Vec<(String, String)> = rows
            .iter()
            .filter(|(_, row)| row.retired.is_none())
            .map(|(key, row)| (key.clone(), row.entity.clone()))
            .collect();
        live.sort_unstable();
        live
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl Manifests for MemoryManifests {
    async fn generation(&self, key: &str) -> Result<Option<i64>> {
        Ok(self.rows.lock().get(key).map(|row| row.generation))
    }

    async fn body(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.rows.lock().get(key).and_then(|row| row.body.clone()))
    }

    async fn put(
        &self,
        key: &str,
        entity: &str,
        body: &[u8],
        read: Option<i64>,
        assets: Assets<'_>,
    ) -> Result<Put> {
        if body.is_empty() || body.len() > MAX_MANIFEST_BYTES {
            return Ok(Put::Unfit);
        }
        if read.is_some()
            && self.rows.lock().get(key).is_some_and(|row| {
                Some(row.generation) == read
                    && row.body.as_deref() == Some(body)
                    && row.assets.is_some()
            })
        {
            return Ok(Put::Kept);
        }
        let _held = match self.ledger.get().and_then(|ledger| ledger.memory()) {
            Some(ledger) => {
                let (held, present) = ledger
                    .hold_present(super::ASSET_BUNDLES, assets.relied)
                    .await;
                if !present {
                    return Ok(Put::Unpublished);
                }
                held
            }
            None => Vec::new(),
        };
        let mut rows = self.rows.lock();
        let current = rows.get(key);
        if current.is_some_and(|row| row.body.as_deref() == Some(body) && row.assets.is_some()) {
            return Ok(Put::Kept);
        }
        if current.map(|row| row.generation) != read {
            return Ok(Put::Overtaken);
        }
        let generation = self.next();
        rows.insert(
            key.to_string(),
            MemoryRow {
                entity: entity.to_string(),
                body: Some(body.to_vec()),
                generation,
                retired: None,
                assets: Some(assets.listed.to_vec()),
            },
        );
        Ok(Put::Written)
    }

    async fn retire(&self, key: &str) -> Result<Option<Vec<String>>> {
        let mut rows = self.rows.lock();
        let Some(row) = rows.get_mut(key).filter(|row| row.retired.is_none()) else {
            return Ok(None);
        };
        row.body = None;
        row.retired = Some(std::time::Instant::now());
        row.generation = self.next();
        Ok(Some(row.assets.clone().unwrap_or_default()))
    }

    async fn unlisted(&self, assets: &[String]) -> Result<Vec<String>> {
        let rows = self.rows.lock();
        let mut unlisted: Vec<String> = assets
            .iter()
            .filter(|asset| {
                !rows.values().any(|row| {
                    row.retired.is_none()
                        && row
                            .assets
                            .as_ref()
                            .is_none_or(|listed| listed.contains(asset))
                })
            })
            .cloned()
            .collect();
        unlisted.sort_unstable();
        unlisted.dedup();
        Ok(unlisted)
    }

    fn listed_check(&self, asset: &str) -> super::KeptCheck {
        let (rows, asset) = (self.rows.clone(), asset.to_string());
        Box::pin(async move {
            Ok(rows.lock().values().any(|row| {
                row.retired.is_none() && row.assets.as_ref().is_none_or(|l| l.contains(&asset))
            }))
        })
    }

    async fn denied_lists(
        &self,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, Vec<String>)>> {
        let rows = self.rows.lock();
        let mut lists: Vec<(String, Vec<String>)> = rows
            .iter()
            .filter(|(key, row)| {
                row.retired.is_some() && after.is_none_or(|after| key.as_str() > after)
            })
            .filter_map(|(key, row)| Some((key.clone(), row.assets.clone()?)))
            .collect();
        lists.sort_unstable();
        lists.truncate(limit);
        Ok(lists)
    }

    async fn sweep_tombstones(&self, older_than: Duration) -> Result<u64> {
        let mut rows = self.rows.lock();
        let before = rows.len();
        rows.retain(|_, row| row.retired.is_none_or(|at| at.elapsed() < older_than));
        Ok((before - rows.len()) as u64)
    }

    async fn lists_missing(&self) -> Result<bool> {
        Ok(self
            .rows
            .lock()
            .values()
            .any(|row| row.retired.is_none() && row.assets.is_none()))
    }

    async fn without_list(
        &self,
        after: Option<&str>,
        limit: usize,
        bytes: usize,
    ) -> Result<Vec<(String, i64, Vec<u8>)>> {
        let rows = self.rows.lock();
        let mut found: Vec<(String, i64, Vec<u8>)> = rows
            .iter()
            .filter(|(key, row)| {
                row.retired.is_none()
                    && row.assets.is_none()
                    && after.is_none_or(|after| key.as_str() > after)
            })
            .filter_map(|(key, row)| Some((key.clone(), row.generation, row.body.clone()?)))
            .collect();
        found.sort_unstable();
        found.truncate(limit);
        let mut total = 0;
        found.retain(|(_, _, body)| {
            let kept = total == 0 || total + body.len() <= bytes;
            total += body.len();
            kept
        });
        Ok(found)
    }

    async fn fill_list(&self, key: &str, generation: i64, assets: &[String]) -> Result<bool> {
        let mut rows = self.rows.lock();
        let Some(row) = rows.get_mut(key).filter(|row| {
            row.generation == generation && row.retired.is_none() && row.assets.is_none()
        }) else {
            return Ok(false);
        };
        row.assets = Some(assets.to_vec());
        Ok(true)
    }
}

/// Manifests whose database is unreachable: every call fails.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct DownManifests;

#[cfg(test)]
#[async_trait::async_trait]
impl Manifests for DownManifests {
    async fn generation(&self, _key: &str) -> Result<Option<i64>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn body(&self, _key: &str) -> Result<Option<Vec<u8>>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn put(&self, _: &str, _: &str, _: &[u8], _: Option<i64>, _: Assets<'_>) -> Result<Put> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn retire(&self, _key: &str) -> Result<Option<Vec<String>>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn unlisted(&self, _assets: &[String]) -> Result<Vec<String>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    fn listed_check(&self, _asset: &str) -> super::KeptCheck {
        Box::pin(async { anyhow::bail!("the manifest table is unreachable") })
    }

    async fn denied_lists(&self, _: Option<&str>, _: usize) -> Result<Vec<(String, Vec<String>)>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn sweep_tombstones(&self, _older_than: Duration) -> Result<u64> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn lists_missing(&self) -> Result<bool> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn without_list(
        &self,
        _: Option<&str>,
        _: usize,
        _: usize,
    ) -> Result<Vec<(String, i64, Vec<u8>)>> {
        anyhow::bail!("the manifest table is unreachable")
    }

    async fn fill_list(&self, _: &str, _: i64, _: &[String]) -> Result<bool> {
        anyhow::bail!("the manifest table is unreachable")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const KEY: &str = "manifest/bafk_mac.json";

    async fn body_of(manifests: &dyn Manifests, key: &str) -> Option<Vec<u8>> {
        manifests.body(key).await.unwrap()
    }

    /// The ordering any [`Manifests`] keeps, with `a` and `b` standing for
    /// two replicas: a write offered with a generation that is no longer the
    /// row's is refused, unless the row already holds those bytes; a
    /// retirement leaves a tombstone that refuses every generation read
    /// before it and is revived only at its own; a key with no row gets no
    /// tombstone; old tombstones are swept, young ones and live rows are not,
    /// and a writer that read a swept tombstone is refused.
    async fn ordering_contract(a: &dyn Manifests, b: &dyn Manifests) {
        let before = a.generation(KEY).await.unwrap();
        assert_eq!(before, None);
        assert_eq!(
            b.put(KEY, "bafk", b"one", None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        assert_eq!(
            a.put(KEY, "bafk", b"other", before, Assets::default())
                .await
                .unwrap(),
            Put::Overtaken,
            "a first write that lost to another replica's"
        );
        assert_eq!(
            a.put(KEY, "bafk", b"one", before, Assets::default())
                .await
                .unwrap(),
            Put::Kept,
            "another writer's identical copy"
        );
        assert_eq!(body_of(a, KEY).await.unwrap(), b"one");

        // A newer copy replaces at the read generation, once.
        let read = a.generation(KEY).await.unwrap();
        assert!(read.is_some());
        assert_eq!(
            a.put(KEY, "bafk", b"two", read, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        assert_eq!(
            b.put(KEY, "bafk", b"three", read, Assets::default())
                .await
                .unwrap(),
            Put::Overtaken
        );
        assert_eq!(body_of(b, KEY).await.unwrap(), b"two");

        // A refresh that read the row before its retirement does not bring it back.
        let refreshing = a.generation(KEY).await.unwrap();
        assert!(b.retire(KEY).await.unwrap().is_some());
        assert!(
            !b.retire(KEY).await.unwrap().is_some(),
            "a tombstone is not written again"
        );
        let tombstone = a.generation(KEY).await.unwrap();
        assert!(tombstone.is_some() && tombstone != refreshing);
        assert_eq!(body_of(a, KEY).await, None);
        for stale in [refreshing, None] {
            assert_eq!(
                a.put(KEY, "bafk", b"delayed", stale, Assets::default())
                    .await
                    .unwrap(),
                Put::Overtaken,
                "{stale:?}"
            );
        }
        assert_eq!(body_of(a, KEY).await, None);
        assert_eq!(a.generation(KEY).await.unwrap(), tombstone);

        // One that read the tombstone revives the key.
        assert_eq!(
            a.put(KEY, "bafk", b"fresh", tombstone, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        assert_eq!(body_of(b, KEY).await.unwrap(), b"fresh");
        assert_eq!(
            b.put(KEY, "bafk", b"again", tombstone, Assets::default())
                .await
                .unwrap(),
            Put::Overtaken,
            "the tombstone's generation is spent"
        );

        // A key with no row gets no tombstone, so a first write still lands.
        let first = "manifest/bafkfirst_mac.json";
        assert!(!b.retire(first).await.unwrap().is_some());
        assert_eq!(a.generation(first).await.unwrap(), None);
        assert_eq!(
            a.put(first, "bafkfirst", b"late", None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );

        // Tombstones: a young one stays, an old one goes; live rows stay.
        assert!(b.retire(first).await.unwrap().is_some());
        let swept_at = a.generation(first).await.unwrap();
        assert_eq!(a.sweep_tombstones(TOMBSTONE_RETENTION).await.unwrap(), 0);
        assert!(a.generation(first).await.unwrap().is_some());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!(
            a.sweep_tombstones(Duration::from_millis(10)).await.unwrap(),
            1
        );
        assert_eq!(a.generation(first).await.unwrap(), None);
        assert_eq!(body_of(a, KEY).await.unwrap(), b"fresh");
        assert_eq!(
            b.put(first, "bafkfirst", b"stale", swept_at, Assets::default())
                .await
                .unwrap(),
            Put::Overtaken,
            "a writer that read the swept tombstone"
        );
        assert_eq!(a.generation(first).await.unwrap(), None);
    }

    /// A body of exactly [`MAX_MANIFEST_BYTES`] is stored; an empty one and
    /// one a byte larger are refused before any statement.
    async fn size_contract(manifests: &dyn Manifests) {
        let key = "manifest/bafksize_mac.json";
        let largest = vec![b'x'; MAX_MANIFEST_BYTES];
        assert_eq!(
            manifests
                .put(key, "bafksize", &largest, None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        let read = manifests.generation(key).await.unwrap();
        let mut larger = largest.clone();
        larger.push(b'x');
        for unfit in [&larger[..], b""] {
            assert_eq!(
                manifests
                    .put(key, "bafksize", unfit, read, Assets::default())
                    .await
                    .unwrap(),
                Put::Unfit
            );
        }
        assert_eq!(manifests.generation(key).await.unwrap(), read);
        assert_eq!(
            body_of(manifests, key).await.unwrap().len(),
            MAX_MANIFEST_BYTES
        );
    }

    #[tokio::test]
    async fn the_memory_manifests_keep_the_ordering_and_size_contracts() {
        let manifests = MemoryManifests::shared();
        ordering_contract(&*manifests, &*manifests).await;
        size_contract(&*manifests).await;
    }

    #[tokio::test]
    async fn manifests_whose_database_is_down_fail_every_call() {
        let down = DownManifests;
        assert!(down.generation(KEY).await.is_err());
        assert!(down.body(KEY).await.is_err());
        assert!(
            down.put(KEY, "bafk", b"one", None, Assets::default())
                .await
                .is_err()
        );
        assert!(down.retire(KEY).await.is_err());
        assert!(down.sweep_tombstones(Duration::ZERO).await.is_err());
    }

    /// Two pools standing for two replicas on one database.
    async fn two_replicas() -> Option<(sqlx::PgPool, PgManifests, PgManifests)> {
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            crate::publication::no_test_database();
            return None;
        };
        let other = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        Some((
            pool.clone(),
            PgManifests::new(pool),
            PgManifests::new(other),
        ))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_postgres_manifests_keep_the_ordering_and_size_contracts_across_two_pools() {
        let Some((pool, a, b)) = two_replicas().await else {
            return;
        };
        ordering_contract(&a, &b).await;
        size_contract(&a).await;
        let (entity, generation): (String, i64) = sqlx::query_as(
            "SELECT entity_id, generation FROM ops.asset_bundle_manifests WHERE key = $1",
        )
        .bind(KEY)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(entity, "bafk");
        assert!(generation >= 1);

        // The table's own bound, whatever the writer checked.
        let refused = sqlx::query(
            "INSERT INTO ops.asset_bundle_manifests (key, entity_id, body, sha256, generation) \
             VALUES ('manifest/bafkhuge_mac.json', 'bafkhuge', $1, decode(repeat('ab', 32), 'hex'), 1)",
        )
        .bind(vec![b'x'; MAX_MANIFEST_BYTES + 1])
        .execute(&pool)
        .await
        .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("asset_bundle_manifests_body_check"),
            "{refused}"
        );
    }

    /// A write for an entity the operator's denylist names stores nothing,
    /// as a new row or over the row read before it: the statement reads the
    /// list itself, so a denial committed after the writer last asked its
    /// own copy of the list still refuses it.
    #[tokio::test]
    async fn a_write_for_a_denied_entity_is_refused_by_its_statement() {
        let Some((pool, a, _)) = two_replicas().await else {
            return;
        };
        let (kept, new) = ("manifest/bafkkept_mac.json", "manifest/bafknew_mac.json");
        assert_eq!(
            a.put(kept, "bafkkept", b"one", None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        let read = a.generation(kept).await.unwrap();
        sqlx::query(
            "INSERT INTO content.denylist (id, added_by) VALUES ('bafkkept', 'test'), ('bafknew', 'test')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            a.put(kept, "bafkkept", b"two", read, Assets::default())
                .await
                .unwrap(),
            Put::Denied
        );
        assert_eq!(body_of(&a, kept).await.as_deref(), Some(&b"one"[..]));
        assert_eq!(a.generation(kept).await.unwrap(), read);
        assert_eq!(
            a.put(new, "bafknew", b"one", None, Assets::default())
                .await
                .unwrap(),
            Put::Denied
        );
        assert_eq!(a.generation(new).await.unwrap(), None);
    }

    /// A stored body that no longer hashes to its row's digest is not
    /// served: the read answers none, as for a manifest that fails its check.
    #[tokio::test]
    async fn a_stored_body_that_differs_from_its_digest_is_not_read() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            crate::publication::no_test_database();
            return;
        };
        let manifests = PgManifests::new(pool.clone());
        let key = "manifest/bafkdigest_mac.json";
        assert_eq!(
            manifests
                .put(key, "bafkdigest", b"{}", None, Assets::default())
                .await
                .unwrap(),
            Put::Written
        );
        assert_eq!(
            manifests.body(key).await.unwrap().as_deref(),
            Some(&b"{}"[..])
        );
        sqlx::query("UPDATE ops.asset_bundle_manifests SET body = '\\x7b207d' WHERE key = $1")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(manifests.body(key).await.unwrap(), None);
        assert!(manifests.generation(key).await.unwrap().is_some());
    }

    /// A refresh offering the bytes the row read already holds, with its
    /// list, answers `Kept` without a transaction: a retirement holding a
    /// bundle it relied on does not hold it up, while a real write waits.
    #[tokio::test]
    async fn a_same_bytes_refresh_takes_no_lock() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            crate::publication::no_test_database();
            return;
        };
        let manifests = PgManifests::new(pool.clone());
        let (key, bundle) = ("manifest/bafksame_mac.json", "v49/assets/same_mac");
        sqlx::query(
            "INSERT INTO ops.file_publications (namespace, key, sha256, size) \
             VALUES ($1, $2, decode(repeat('ab', 32), 'hex'), 1)",
        )
        .bind(super::super::ASSET_BUNDLES)
        .bind(bundle)
        .execute(&pool)
        .await
        .unwrap();
        let listed = vec![bundle.to_string()];
        let assets = Assets {
            listed: &listed,
            relied: &listed,
        };
        assert_eq!(
            manifests
                .put(key, "bafksame", b"{}", None, assets)
                .await
                .unwrap(),
            Put::Written
        );
        let read = manifests.generation(key).await.unwrap();

        let mut retirement = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT 1 FROM ops.file_publications WHERE namespace = $1 AND key = $2 FOR UPDATE",
        )
        .bind(super::super::ASSET_BUNDLES)
        .bind(bundle)
        .execute(&mut *retirement)
        .await
        .unwrap();
        let kept = tokio::time::timeout(
            Duration::from_secs(1),
            manifests.put(key, "bafksame", b"{}", read, assets),
        )
        .await
        .expect("a same-bytes refresh does not wait for the hold");
        assert_eq!(kept.unwrap(), Put::Kept);
        let written = tokio::time::timeout(
            Duration::from_millis(500),
            manifests.put(key, "bafksame", b"{ }", read, assets),
        )
        .await;
        assert!(written.is_err(), "a real write waits for the hold");
        retirement.rollback().await.unwrap();
        assert_eq!(manifests.generation(key).await.unwrap(), read);
    }

    /// Writers on two pools that read the same generation and offer
    /// different bytes at once: exactly one writes each round, on a first
    /// write, on a live row and on a tombstone.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn of_two_writers_at_one_generation_exactly_one_writes() {
        let Some((_pool, a, b)) = two_replicas().await else {
            return;
        };
        let (a, b) = (Arc::new(a), Arc::new(b));
        let key = "manifest/bafkrace_mac.json";
        for round in 0..30 {
            if round % 3 == 2 {
                assert!(a.retire(key).await.unwrap().is_some());
            }
            let read = a.generation(key).await.unwrap();
            assert_eq!(b.generation(key).await.unwrap(), read);
            let offer = |manifests: Arc<PgManifests>, tag: &'static str| {
                tokio::spawn(async move {
                    let body = format!("{tag}-{round}");
                    manifests
                        .put(key, "bafkrace", body.as_bytes(), read, Assets::default())
                        .await
                        .unwrap()
                })
            };
            let (first, second) = (offer(a.clone(), "a"), offer(b.clone(), "b"));
            let mut puts = [first.await.unwrap(), second.await.unwrap()];
            puts.sort_by_key(|put| *put != Put::Written);
            assert_eq!(puts, [Put::Written, Put::Overtaken], "round {round}");
            let stored = String::from_utf8(a.body(key).await.unwrap().unwrap()).unwrap();
            assert!(stored.ends_with(&format!("-{round}")), "{stored}");
        }
    }
}
