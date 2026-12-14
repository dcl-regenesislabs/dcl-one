//! The moderation authority every read that hands out bytes consults
//! ([`super::Storage`]). Content loads and edits it; the store owns it so the
//! routes serving blobs by hash cannot forget it.

use std::collections::{HashMap, HashSet};

use parking_lot::RwLock;
use sqlx::Connection as _;
use std::time::Duration;

/// Entity and content ids this node refuses to serve, on every route that
/// hands out bytes from the ONE store (`/contents/{hash}` here and under the
/// worlds nest, the builder's `/contents/{hash}`) and in every read of
/// active entities: content's active-entity and pointer-changes reads, the
/// read-through's answer, the shop's lambdas and explorer reads
/// (`MarketplaceState::with_denylist`) and the worlds' preview wearables.
/// Its parts are kept apart so no source can
/// lift another's entry: the camera reel's withheld photo blobs
/// ([`Self::add`]/[`Self::remove`]: the builder and camera-reel states hold
/// the same `Arc`, and the camera reel refills it at boot from
/// `camera_reel.withheld_blobs` and on every rejection, un-rejection and
/// delete, `camera_reel::State::load_withheld`) and the operator's durable
/// list (`content.denylist`, `content::denylist`: [`Self::set_operator`] at boot and
/// on every reload pass and after a console edit). A third part holds the remote lists
/// (`DENYLIST_URLS`, Decentraland's moderation list on a mirror:
/// `content::denylist`), one set per URL, replaced by each successful fetch
/// of that URL or load of its stored list (`content.denylist_remote`) and
/// never written to the operator's table. A local
/// deploy naming a listed id is refused (`content::denylist::refusal`).
#[derive(Default)]
pub struct Denylist {
    authority: std::sync::OnceLock<sqlx::PgPool>,
    #[cfg(any(test, feature = "test-support"))]
    authority_statements: std::sync::atomic::AtomicUsize,
    pub operator_reload: tokio::sync::Mutex<Option<(i64, usize)>>,
    pub camera_reload: tokio::sync::Mutex<()>,
    ids: RwLock<HashSet<String>>,
    operator: RwLock<OperatorIds>,
    remote: RwLock<HashMap<String, HashSet<String>>>,
}

#[derive(Default)]
struct OperatorIds {
    exact: HashSet<String>,
    /// The same ids lowercased: a pointer is compared case-insensitively.
    lowered: HashSet<String>,
}

impl Denylist {
    #[cfg(any(test, feature = "test-support"))]
    pub fn authority_statement_count(&self) -> usize {
        self.authority_statements
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Bind the shared SQL authority before serving requests. Remote lists remain
    /// independently sourced; local snapshots still serve metadata projections.
    pub fn bind_authority(&self, pool: sqlx::PgPool) {
        let _ = self.authority.set(pool);
    }

    /// The SQL statement is the moderation read boundary. A failed authority read
    /// must never be treated as permission to hand out bytes or redirect to them.
    pub async fn contains_authoritative(&self, id: &str) -> sqlx::Result<bool> {
        self.contains_any_authoritative(&[id], &[]).await
    }

    pub(crate) async fn contains_any_authoritative(
        &self,
        ids: &[&str],
        pointers: &[&str],
    ) -> sqlx::Result<bool> {
        let Some(pool) = self.authority.get() else {
            return Ok(ids.iter().any(|id| self.contains(id))
                || pointers
                    .iter()
                    .any(|pointer| self.denies_pointer(&pointer.to_lowercase())));
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut tx = pool.begin().await?;
            let denied = self
                .contains_in_transaction(&mut tx, ids, pointers, false)
                .await?;
            tx.commit().await?;
            Ok(denied)
        })
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
    }

    /// Reuse the caller's transaction. Outside a transaction, scope the timeout
    /// in one outer transaction on this same connection; never acquire another.
    pub async fn contains_authoritative_on(
        &self,
        conn: &mut sqlx::PgConnection,
        id: &str,
    ) -> sqlx::Result<bool> {
        if self.authority.get().is_none() {
            return Ok(self.contains(id));
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            if conn.is_in_transaction() {
                self.contains_in_transaction(conn, &[id], &[], true).await
            } else {
                let mut tx = conn.begin().await?;
                let denied = self
                    .contains_in_transaction(&mut tx, &[id], &[], false)
                    .await?;
                tx.commit().await?;
                Ok(denied)
            }
        })
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
    }

    async fn contains_in_transaction(
        &self,
        conn: &mut sqlx::PgConnection,
        ids: &[&str],
        pointers: &[&str],
        restore: bool,
    ) -> sqlx::Result<bool> {
        // The server must finish even if a request drops its future. Keep any
        // tighter caller budget; SET LOCAL disappears with commit/rollback.
        let previous: String = sqlx::query_scalar(
            "WITH prior AS MATERIALIZED (SELECT current_setting('statement_timeout') AS value)
             SELECT value, set_config('statement_timeout',
                 CASE WHEN value::interval = interval '0' THEN '2000ms'
                      ELSE LEAST(EXTRACT(EPOCH FROM value::interval) * 1000, 2000)::bigint::text || 'ms' END,
                 true) FROM prior",
        ).fetch_one(&mut *conn).await?;
        #[cfg(any(test, feature = "test-support"))]
        self.authority_statements
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let denied: bool = if pointers.is_empty() {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM content.denylist WHERE id = ANY($1))
                     OR EXISTS (SELECT 1 FROM camera_reel.withheld_blobs WHERE hash = ANY($1))",
            )
            .bind(ids)
            .fetch_one(&mut *conn)
            .await?
        } else {
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM content.denylist WHERE id = ANY($1))
                     OR EXISTS (SELECT 1 FROM camera_reel.withheld_blobs WHERE hash = ANY($1))
                     OR EXISTS (SELECT 1 FROM content.denylist WHERE lower(id) = ANY($2))",
            )
            .bind(ids)
            .bind(
                pointers
                    .iter()
                    .map(|pointer| pointer.to_lowercase())
                    .collect::<Vec<_>>(),
            )
            .fetch_one(&mut *conn)
            .await?
        };
        if restore {
            sqlx::query("SELECT set_config('statement_timeout', $1, true)")
                .bind(previous)
                .execute(conn)
                .await?;
        }
        Ok(denied
            || self
                .remote
                .read()
                .values()
                .any(|remote| ids.iter().any(|id| remote.contains(*id))))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.read().contains(id)
            || self.operator.read().exact.contains(id)
            || self.remote.read().values().any(|ids| ids.contains(id))
    }

    /// Whether the operator listed this (lowercased) pointer.
    pub fn denies_pointer(&self, pointer: &str) -> bool {
        let operator = self.operator.read();
        operator.lowered.contains(pointer) || operator.exact.contains(pointer)
    }

    /// Replace the camera overlay, including hashes released on another process.
    pub fn set_camera(&self, ids: impl IntoIterator<Item = String>) {
        *self.ids.write() = ids.into_iter().collect();
    }

    pub fn update_camera(&self, touched: &[String], withheld: Vec<String>) {
        let mut ids = self.ids.write();
        for hash in touched {
            ids.remove(hash);
        }
        ids.extend(withheld);
    }

    pub fn camera_len(&self) -> usize {
        self.ids.read().len()
    }

    /// The camera reel's half: withholds one blob.
    pub fn add(&self, id: &str) -> bool {
        self.ids.write().insert(id.to_string())
    }

    /// The camera reel's half: releases one blob (never an operator entry).
    pub fn remove(&self, id: &str) -> bool {
        self.ids.write().remove(id)
    }

    /// The camera reel's and the operator's halves, sorted and deduplicated
    /// (the remote lists are not this node's: [`Self::remote_len`]).
    pub fn list(&self) -> Vec<String> {
        let mut v: Vec<String> = self.ids.read().iter().cloned().collect();
        v.extend(self.operator.read().exact.iter().cloned());
        v.sort();
        v.dedup();
        v
    }

    /// The operator's half, sorted.
    pub fn operator_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = self.operator.read().exact.iter().cloned().collect();
        v.sort();
        v
    }

    /// Replaces the operator's half with `ids` (the table, loaded).
    pub fn set_operator(&self, ids: impl IntoIterator<Item = String>) {
        let exact: HashSet<String> = ids.into_iter().collect();
        let lowered = exact.iter().map(|id| id.to_lowercase()).collect();
        let previous =
            std::mem::replace(&mut *self.operator.write(), OperatorIds { exact, lowered });
        drop(previous);
    }

    pub fn operator_insert(&self, id: &str) -> bool {
        let mut operator = self.operator.write();
        operator.lowered.insert(id.to_lowercase());
        operator.exact.insert(id.to_string())
    }

    pub fn operator_remove(&self, id: &str) -> bool {
        let mut operator = self.operator.write();
        let removed = operator.exact.remove(id);
        if removed {
            let lowered = id.to_lowercase();
            if !operator
                .exact
                .iter()
                .any(|other| other.to_lowercase() == lowered)
            {
                operator.lowered.remove(&lowered);
            }
        }
        removed
    }

    /// Replaces the ids fetched from `source` (one remote list URL). The set
    /// is built before the write lock is taken and the old one dropped after
    /// it is released, so a read waits only for the swap.
    pub fn set_remote(&self, source: &str, ids: impl IntoIterator<Item = String>) {
        let ids: HashSet<String> = ids.into_iter().collect();
        let previous = self.remote.write().insert(source.to_string(), ids);
        drop(previous);
    }

    /// Distinct ids across the remote lists.
    pub fn remote_len(&self) -> usize {
        let remote = self.remote.read();
        let mut all: HashSet<&str> = HashSet::new();
        for ids in remote.values() {
            all.extend(ids.iter().map(String::as_str));
        }
        all.len()
    }
}
