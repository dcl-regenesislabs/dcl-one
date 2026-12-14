//! Partial (multi-request) publishes: `POST /entities` with `partial=true`,
//! worlds-content-server's `docs/partial-deployment-contract.md`. The signed
//! entity id keys the upload; every batch is authenticated like a publish
//! (the auth chain over the entity id) and serialized per entity across replicas on one pooled session.
//! Staging steps commit independently while that session remains held. A batch
//! carrying the manifest passes the staging checks (everything but
//! completeness and size, the permission included unless the upload's own
//! signer resumes it); a batch without it is accepted only from the
//! upload's own signer, whose manifest is read back from the store. Files
//! go to the ONE blob store once admitted; the batch that completes the
//! content runs the full publish checks and the publish transaction, which
//! consumes the upload and records the completion receipt. Answers: `202
//! {missing}` while files are outstanding, `200 {creationTimestamp,
//! message}` on publication, on a replayed completion (the original signer,
//! `COMPLETED_UPLOAD_TTL`) and for any batch of a live entity, 429 with
//! `Retry-After` when a staging budget is full, 400 when it can never fit.
//!
//! Staging state lives in `worlds.pending_scenes` / `pending_scene_files`
//! (no world row until publication); the blob collector keeps every file a
//! pending upload names, and [`delete_expired_uploads`] (the leased
//! `worlds-partial-upload-cleanup` job and `/gc`) reclaims expired ones.

use crate::shared::casts::{ApproxF64, len_i64, saturating_i64};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant, SystemTime};

use axum::Json;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::Value;
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgConnection, PgPool};

use crate::shared::identity::Address;

use super::deploy::{
    self, Check, DeploySuccess, Uploads, deployment_message, err_one, failed, internal,
    parse_entity, raw_strings, read_entity_file,
};
use super::metrics as worlds_metrics;
use super::store::{PARTIAL_UPLOAD_EXPIRED, PartialCompletion};
use super::upload_limits;
use super::{CoreState, SharedState};
use catalyst_storage::upload_spool::SpooledFile;

pub const QUERY_WITHOUT_FIELD_MESSAGE: &str =
    "The 'partial=true' query parameter requires the 'partial=true' form field";
const OWNERSHIP_MESSAGE: &str = "This upload was started by another account.";
const NOT_FOUND_MESSAGE: &str = "Upload no longer exists; resend its manifest.";
const TOO_BIG_MESSAGE: &str = "The deployment is too big.";
pub(super) const NEWER_SCENE_MESSAGE: &str =
    "a newer scene is already deployed on one or more of these parcels.";
const PERSONAL_FIRST_MESSAGE: &str = "Partial uploads to a personal world start once it is published here; publish it in a single request first.";

/// The staging limits (worlds-content-server's `.env.default` names and defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartialUploadLimits {
    /// `PENDING_DEPLOYMENT_TTL`: an upload's fixed lifetime from its first batch, ms.
    pub pending_deployment_ttl_ms: u64,
    /// `PARTIAL_UPLOAD_CLEANUP_INTERVAL_MS`.
    pub cleanup_interval_ms: u64,
    /// `MAX_PENDING_DEPLOYMENTS_PER_DEPLOYER`, expired uploads awaiting cleanup included.
    pub max_pending_per_deployer: u64,
    /// `MAX_PENDING_DEPLOYMENTS_PER_WORLD`, live uploads only.
    pub max_pending_per_world: u64,
    /// `PENDING_BYTES_PER_WORLD_FACTOR` times the world's scene size cap.
    pub pending_bytes_per_world_factor: u64,
    /// `MAX_PENDING_BYTES_PER_DEPLOYER`.
    pub max_pending_bytes_per_deployer: u64,
    /// `MAX_PENDING_BYTES_PER_SOURCE`: the live uploads one client source started.
    pub max_pending_bytes_per_source: u64,
    /// `MAX_PENDING_BYTES`.
    pub max_pending_bytes: u64,
    /// `MAX_PARTIAL_UPLOAD_BYTES_PER_MINUTE`.
    pub max_bytes_per_minute: u64,
    /// `COMPLETED_UPLOAD_TTL`, ms.
    pub completed_upload_ttl_ms: u64,
}

impl Default for PartialUploadLimits {
    fn default() -> Self {
        Self {
            pending_deployment_ttl_ms: 3_600_000,
            cleanup_interval_ms: 300_000,
            max_pending_per_deployer: 10,
            max_pending_per_world: 4,
            pending_bytes_per_world_factor: 2,
            max_pending_bytes_per_deployer: 1_073_741_824,
            max_pending_bytes_per_source: 4_294_967_296,
            max_pending_bytes: 53_687_091_200,
            max_bytes_per_minute: 536_870_912,
            completed_upload_ttl_ms: 86_400_000,
        }
    }
}

impl PartialUploadLimits {
    /// Every knob positive; a world-size scene fits the deployer budget, which fits the node's.
    pub fn validate(self, world_size_cap: i64) -> anyhow::Result<Self> {
        for (name, value) in [
            ("PENDING_DEPLOYMENT_TTL", self.pending_deployment_ttl_ms),
            (
                "PARTIAL_UPLOAD_CLEANUP_INTERVAL_MS",
                self.cleanup_interval_ms,
            ),
            (
                "MAX_PENDING_DEPLOYMENTS_PER_DEPLOYER",
                self.max_pending_per_deployer,
            ),
            (
                "MAX_PENDING_DEPLOYMENTS_PER_WORLD",
                self.max_pending_per_world,
            ),
            (
                "PENDING_BYTES_PER_WORLD_FACTOR",
                self.pending_bytes_per_world_factor,
            ),
            (
                "MAX_PARTIAL_UPLOAD_BYTES_PER_MINUTE",
                self.max_bytes_per_minute,
            ),
            ("COMPLETED_UPLOAD_TTL", self.completed_upload_ttl_ms),
        ] {
            if value == 0 {
                anyhow::bail!("{name} must be a positive integer, got {value}");
            }
        }
        if self.max_pending_bytes_per_deployer < world_size_cap.max(0).unsigned_abs() {
            anyhow::bail!(
                "MAX_PENDING_BYTES_PER_DEPLOYER ({}) must fit one world-size scene ({world_size_cap} bytes)",
                self.max_pending_bytes_per_deployer
            );
        }
        if self.max_pending_bytes_per_source < self.max_pending_bytes_per_deployer {
            anyhow::bail!(
                "MAX_PENDING_BYTES_PER_SOURCE ({}) must be at least MAX_PENDING_BYTES_PER_DEPLOYER ({})",
                self.max_pending_bytes_per_source,
                self.max_pending_bytes_per_deployer
            );
        }
        if self.max_pending_bytes < self.max_pending_bytes_per_deployer {
            anyhow::bail!(
                "MAX_PENDING_BYTES ({}) must be at least MAX_PENDING_BYTES_PER_DEPLOYER ({})",
                self.max_pending_bytes,
                self.max_pending_bytes_per_deployer
            );
        }
        if i64::try_from(self.max_pending_bytes).is_err() {
            anyhow::bail!("MAX_PENDING_BYTES is too large");
        }
        Ok(self)
    }

    fn ttl_ms(&self) -> i64 {
        saturating_i64(self.pending_deployment_ttl_ms)
    }
}

/// `MAX_CONCURRENT_UPLOADS` capped to three quarters of `PG_POOL_SIZE` (at least one).
pub fn uploads_within_pool(max_concurrent_uploads: u64, pool_size: u32) -> u64 {
    max_concurrent_uploads.min((u64::from(pool_size) * 3 / 4).max(1))
}

/// The in-process locks serializing the batches of one entity; an entry lives while it is held or awaited.
static ENTITY_LOCKS: LazyLock<parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Default::default);

struct EntityGuard {
    key: String,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for EntityGuard {
    fn drop(&mut self) {
        let mut locks = ENTITY_LOCKS.lock();
        // The map's and this guard's references only: nobody waits for it.
        if locks
            .get(&self.key)
            .is_some_and(|lock| Arc::strong_count(lock) <= 2)
        {
            locks.remove(&self.key);
        }
    }
}

#[cfg(test)]
tokio::task_local! {
    /// Tests: the replica a request runs on, each with its own in-process locks.
    pub(super) static REPLICA: &'static str;
    /// Pauses this request after upsert returns a row, before reservation starts.
    pub(super) static AFTER_UPSERT: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    /// Pauses after stored-file progress commits and before the pending/completion decision.
    pub(super) static AFTER_STORED: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    /// Pauses after reservation reads the owner, before charging and taking its transaction locks.
    pub(super) static AFTER_OWNER_LOOKUP: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    /// Signals that this request reached its completing publish.
    pub(super) static PUBLISH_REACHED: Arc<tokio::sync::Notify>;
    /// A different session owns this entity; this attempt released its checkout.
    pub(super) static ENTITY_LOCK_BUSY: Arc<tokio::sync::Notify>;
    /// Pauses after acquisition while the session is still owned by its drop guard.
    static ENTITY_LOCK_ACQUIRED: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    /// Pauses release with the session still inside its drop guard.
    static ENTITY_UNLOCKING: (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
}

async fn lock_entity(entity_id: &str) -> EntityGuard {
    #[cfg(test)]
    let key = REPLICA
        .try_with(|replica| format!("{replica}/{entity_id}"))
        .unwrap_or_else(|_| entity_id.to_string());
    #[cfg(not(test))]
    let key = entity_id.to_string();
    let lock = ENTITY_LOCKS.lock().entry(key.clone()).or_default().clone();
    EntityGuard {
        key,
        _guard: lock.lock_owned().await,
    }
}

/// Owns a pooled session until its entity lock is certainly released. Unknown lock state
/// (including a cancelled lock statement or unlock) closes the session instead of pooling it.
struct SessionEntityGuard {
    conn: Option<PoolConnection<sqlx::Postgres>>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    key: String,
}

impl SessionEntityGuard {
    async fn acquire(
        pool: &PgPool,
        slots: &Arc<tokio::sync::Semaphore>,
        entity_id: &str,
    ) -> Result<Self, sqlx::Error> {
        let key = format!("worlds-partial-entity:{entity_id}");
        let mut pause = Duration::from_millis(20);
        // Both permit and entity-lock waits remain inside the request's existing
        // deployment-processing timeout; cancellation drops any held resources.
        loop {
            let permit = slots
                .clone()
                .acquire_owned()
                .await
                .expect("partial session budget is never closed");
            let mut guard = Self {
                conn: Some(pool.acquire().await?),
                permit: Some(permit),
                key: key.clone(),
            };
            let taken: bool =
                sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
                    .bind(&guard.key)
                    .fetch_one(&mut **guard.conn.as_mut().expect("owned session"))
                    .await?;
            if taken {
                #[cfg(test)]
                if let Ok((reached, resume)) = ENTITY_LOCK_ACQUIRED.try_with(Clone::clone) {
                    reached.notify_one();
                    resume.notified().await;
                }
                return Ok(guard);
            }
            // A waiter never holds a checkout while sleeping behind another replica.
            drop(guard.conn.take());
            drop(guard.permit.take());
            #[cfg(test)]
            let _ = ENTITY_LOCK_BUSY.try_with(|busy| busy.notify_one());
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(Duration::from_millis(500));
        }
    }

    async fn release(&mut self) {
        let Some(conn) = self.conn.as_mut() else {
            return;
        };
        #[cfg(test)]
        if let Ok((reached, resume)) = ENTITY_UNLOCKING.try_with(Clone::clone) {
            reached.notify_one();
            resume.notified().await;
        }
        // Keep ownership in the close-on-drop guard across this await.
        let unlocked: Result<bool, _> =
            sqlx::query_scalar("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                .bind(&self.key)
                .fetch_one(&mut **conn)
                .await;
        if !matches!(&unlocked, Ok(true)) {
            tracing::warn!(key = %self.key, ?unlocked, "closing partial upload session after uncertain unlock");
            conn.close_on_drop();
        }
        drop(self.conn.take());
        drop(self.permit.take());
    }
}

impl Drop for SessionEntityGuard {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.as_mut() {
            conn.close_on_drop();
        }
    }
}

/// `202` of a batch that left files outstanding.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct PartialDeployPending {
    /// The content hashes still to send, in the manifest's order.
    pub missing: Vec<String>,
}

/// One expired-upload cleanup run, as `/gc` reports it under `expiredUploads`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct ExpiredUploadsCleanup {
    /// `success`, `deferred` (publishes kept the store lock busy) or `error` (an upload failed).
    #[cfg_attr(feature = "ts", ts(type = "\"success\" | \"deferred\" | \"error\""))]
    pub outcome: &'static str,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub removed: u64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub failed: u64,
}

/// Whether the request's query string carries `partial=true`.
pub fn query_declares_partial(uri: &Uri) -> bool {
    uri.query().is_some_and(|q| {
        url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "partial" && v == "true")
    })
}

const CLEANUP_CLOCK_TIMEOUT: Duration = Duration::from_secs(3);

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn naive(ms: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .naive_utc()
}

fn millis(t: NaiveDateTime) -> i64 {
    t.and_utc().timestamp_millis()
}

fn expired() -> Response {
    err_one(PARTIAL_UPLOAD_EXPIRED)
}

/// The blob collector's fixed references (global scenes) as this node configures them.
fn pins(state: &CoreState) -> catalyst_storage::gc::Pins<'_> {
    catalyst_storage::gc::Pins::new(&state.storage, &state.settings.global_scenes_urn)
}

/// A database failure while staging; the `partial upload` span of [`stage`] names the entity.
fn db_error(error: impl std::fmt::Display) -> Response {
    internal(format!(
        "partial upload: failed to stage the deployment: {error}"
    ))
    .into_response()
}

/// 429 for a staging budget other uploads or traffic filled; `reason` is the metric label.
fn throttled(reason: &'static str, message: String, retry_after: i64) -> Response {
    worlds_metrics::partial_throttled(reason);
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::RETRY_AFTER, retry_after.to_string())],
        Json(super::upload_limits::DeployRejection {
            error: "Too Many Requests".to_string(),
            message,
        }),
    )
        .into_response()
}

/// Estimate from the database clock and the last cleanup attempt, on the
/// request's existing connection. A running or unobserved cleanup uses its full
/// interval; a finished attempt uses the runner's interval, including failures.
/// The hint does not promise that the next attempt will reclaim the upload.
async fn retry_after(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    limits: &PartialUploadLimits,
    oldest: Option<NaiveDateTime>,
) -> Result<i64, Response> {
    let observation = tokio::time::timeout(
        CLEANUP_CLOCK_TIMEOUT,
        async {
        sqlx::raw_sql("SET LOCAL statement_timeout = '2000ms'; SET LOCAL lock_timeout = '1000ms'; SET LOCAL idle_in_transaction_session_timeout = '3000ms'")
            .execute(&mut **tx).await?;
        sqlx::query_as::<_, (NaiveDateTime, Option<NaiveDateTime>, i64)>(
            "SELECT timezone('UTC', clock_timestamp()), c.finished_at, COALESCE(c.interval_ms, $1) \
             FROM (VALUES (true)) AS key(singleton) \
             LEFT JOIN worlds.partial_upload_cleanup c USING (singleton)",
        )
        .bind(saturating_i64(limits.cleanup_interval_ms))
        .fetch_one(&mut **tx).await
        },
    )
    .await;
    Ok(match observation {
        Ok(Ok((now, finished, interval))) => {
            retry_after_at(limits, oldest, now, finished, interval)
        }
        _ => {
            // Without database time, wait the full configured expiry plus cleanup
            // interval. This bounded estimate needs neither another connection nor
            // a successful diagnostic query to preserve the 429 decision.
            limits
                .ttl_ms()
                .max(0)
                .saturating_add(saturating_i64(limits.cleanup_interval_ms))
                .saturating_add(999)
                .saturating_div(1000)
                .max(1)
        }
    })
}

fn retry_after_at(
    limits: &PartialUploadLimits,
    oldest: Option<NaiveDateTime>,
    now: NaiveDateTime,
    finished: Option<NaiveDateTime>,
    interval: i64,
) -> i64 {
    let now = millis(now);
    let until_expiry = oldest.map_or(0, |t| {
        millis(t)
            .saturating_add(limits.ttl_ms())
            .saturating_sub(now)
    });
    let until_cleanup = finished.map_or(interval, |last| {
        millis(last).saturating_add(interval).saturating_sub(now)
    });
    let wait = if until_expiry > 0 {
        until_expiry
    } else {
        until_cleanup
    };
    (wait.saturating_add(999) / 1000).max(1)
}

async fn lock_key(conn: &mut PgConnection, key: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(conn)
        .await?;
    Ok(())
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct PendingRow {
    deployer: String,
    created_at: NaiveDateTime,
    initialized: bool,
}

impl PendingRow {
    fn expired(&self, limits: &PartialUploadLimits) -> bool {
        now_ms() >= millis(self.created_at) + limits.ttl_ms()
    }
}

const PENDING_COLUMNS: &str = "deployer, created_at, initialized";

/// The live upload of `entity_id` (instance clock), without renewing it.
async fn live_upload(
    conn: &mut PgConnection,
    limits: &PartialUploadLimits,
    entity_id: &str,
) -> Result<Option<PendingRow>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PENDING_COLUMNS} FROM worlds.pending_scenes WHERE entity_id = $1 AND created_at > $2"
    )))
    .bind(entity_id)
    .bind(naive(now_ms() - limits.ttl_ms()))
    .fetch_optional(&mut *conn)
    .await
}

/// A file an upload names: its size, whether this node holds it for the upload and whether
/// its bytes count toward the staging budgets.
struct Receipt {
    hash: String,
    size: i64,
    stored: bool,
    charged: bool,
}

/// The answer for a batch of an entity already published: the completion receipt of its
/// original signer, else the live scene for any signer.
async fn replay(
    state: &CoreState,
    conn: &mut PgConnection,
    entity_id: &str,
    signer: &Address,
) -> Result<Option<Response>, sqlx::Error> {
    let limits = &state.settings.partial_uploads;
    let completed: Option<(String, Vec<String>, i64)> = sqlx::query_as(
        "SELECT world_name, parcels, creation_timestamp FROM worlds.completed_scene_uploads \
         WHERE entity_id = $1 AND deployer = $2 AND completed_at >= $3",
    )
    .bind(entity_id)
    .bind(signer.as_str())
    .bind(naive(
        now_ms() - saturating_i64(limits.completed_upload_ttl_ms),
    ))
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((world_name, parcels, creation_timestamp)) = completed {
        return Ok(Some(success(
            state,
            creation_timestamp,
            &world_name,
            &parcels,
        )));
    }
    Ok(find_publication(state, &mut *conn, entity_id)
        .await?
        .map(|(created_ms, world_name, parcels)| success(state, created_ms, &world_name, &parcels)))
}

/// The scene of `entity_id` published here (not mirrored): its creation time (ms), world and scene parcels.
async fn find_publication(
    _state: &CoreState,
    conn: &mut PgConnection,
    entity_id: &str,
) -> Result<Option<(i64, String, Vec<String>)>, sqlx::Error> {
    let row: Option<(String, Value, Vec<String>, i64)> = sqlx::query_as(
        "SELECT world_name, entity, parcels, (extract(epoch FROM created_at) * 1000)::bigint \
         FROM worlds.world_scenes WHERE entity_id = $1 AND mirror_source IS NULL \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|(world_name, entity, parcels, created_ms)| {
        let name = entity
            .pointer("/metadata/worldConfiguration/name")
            .and_then(Value::as_str)
            .map_or(world_name, str::to_string);
        let scene_parcels = raw_strings(entity.pointer("/metadata/scene/parcels"));
        let scene_parcels = if scene_parcels.is_empty() {
            parcels
        } else {
            scene_parcels
        };
        (created_ms, name, scene_parcels)
    }))
}

fn success(
    state: &CoreState,
    creation_timestamp: i64,
    world: &str,
    parcels: &[String],
) -> Response {
    (
        StatusCode::OK,
        Json(DeploySuccess {
            creation_timestamp,
            message: deployment_message(&state.settings.public_url, world, parcels),
        }),
    )
        .into_response()
}

/// One partial batch, authenticated by the caller.
pub(super) async fn stage(
    state: &SharedState,
    headers: &HeaderMap,
    entity_id: &str,
    chain: &Value,
    signer: &Address,
    files: &[SpooledFile],
    now_ms: i64,
) -> Response {
    // Every log line of the batch, the one 500 line of `rejection` included, names the entity.
    let span = tracing::error_span!("partial upload", entity_id = %entity_id);
    match tracing::Instrument::instrument(
        stage_batch(state, headers, entity_id, chain, signer, files, now_ms),
        span,
    )
    .await
    {
        Ok(resp) | Err(resp) => resp,
    }
}

async fn stage_batch(
    state: &SharedState,
    headers: &HeaderMap,
    entity_id: &str,
    chain: &Value,
    signer: &Address,
    files: &[SpooledFile],
    now_ms: i64,
) -> Result<Response, Response> {
    let _local = lock_entity(entity_id).await;
    let mut session = SessionEntityGuard::acquire(&state.pool, &state.partial_sessions, entity_id)
        .await
        .map_err(db_error)?;
    let response = stage_batch_on(
        state,
        &mut session,
        headers,
        entity_id,
        chain,
        signer,
        files,
        now_ms,
    )
    .await;
    session.release().await;
    response
}

#[allow(clippy::too_many_arguments, reason = "one caller")]
async fn stage_batch_on(
    state: &SharedState,
    session: &mut SessionEntityGuard,
    headers: &HeaderMap,
    entity_id: &str,
    chain: &Value,
    signer: &Address,
    files: &[SpooledFile],
    now_ms: i64,
) -> Result<Response, Response> {
    let limits = state.settings.partial_uploads;
    let uploads = Uploads::new(files);

    let conn = &mut **session.conn.as_mut().expect("entity session held");

    let pending = live_upload(&mut *conn, &limits, entity_id)
        .await
        .map_err(db_error)?;
    if let Some(resp) = replay(state, &mut *conn, entity_id, signer)
        .await
        .map_err(db_error)?
    {
        return Ok(resp);
    }
    let own_upload = pending.as_ref().filter(|p| p.deployer == signer.as_str());

    let entity = match uploads.by_name.get(entity_id) {
        Some(file) => read_entity_file(file).await?,
        None => {
            // Only the upload's own signer resumes without the manifest: anyone can sign an id.
            let stored = match own_upload {
                Some(_) => state
                    .storage
                    .retrieve_on(&mut *conn, entity_id)
                    .await
                    .map_err(db_error)?,
                None => None,
            };
            match stored {
                Some(bytes) => parse_entity(&bytes)?,
                None => {
                    return Err(err_one(format!(
                        "The first partial request for an entity must include the entity file \"{entity_id}\"."
                    )));
                }
            }
        }
    };

    // One admission instant, the first batch's arrival, anchors freshness and the lifetime.
    let admitted_ms = pending.as_ref().map_or(now_ms, |p| millis(p.created_at));
    let staged = deploy::validate(
        state,
        Some(&mut *conn),
        &entity,
        signer,
        entity_id,
        &uploads,
        admitted_ms,
        Check::Stage {
            permission: own_upload.is_none(),
        },
    )
    .await
    .map_err(IntoResponse::into_response)?;
    let parcels = staged.parcels.canonical();
    if pending.is_none() {
        if state
            .policy
            .personal_worlds()
            .owner_of(&staged.world)
            .is_some()
        {
            // Staging is outside the personal-world realm cap, so only a world published here stages.
            let hosted: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM worlds.worlds WHERE name = $1 AND mirror_source IS NULL)",
            )
            .bind(staged.world.key())
            .fetch_one(&mut *conn)
            .await
            .map_err(db_error)?;
            if !hosted {
                return Err(err_one(PERSONAL_FIRST_MESSAGE));
            }
        }
        deploy::refuse_if_newer_scene_on(&mut *conn, &staged.world, &parcels, entity_id, &entity)
            .await?;
    }

    let mut content: Vec<String> = Vec::new();
    for item in entity["content"].as_array().into_iter().flatten() {
        if let Some(hash) = item["hash"].as_str()
            && !content.iter().any(|h| h == hash)
        {
            content.push(hash.to_string());
        }
    }

    // Storage is inventoried once, on the upload's first stored batch.
    let mut receipts: Vec<Receipt> = Vec::new();
    if !pending.as_ref().is_some_and(|p| p.initialized) {
        worlds_metrics::partial_metadata_checks(content.len());
        let mut in_storage = Vec::new();
        for hash in &content {
            if let Some(info) = state
                .storage
                .file_info_on(&mut *conn, hash)
                .await
                .map_err(db_error)?
            {
                in_storage.push((hash.clone(), saturating_i64(info.size)));
            }
        }
        let keys: Vec<String> = in_storage.iter().map(|(h, _)| h.clone()).collect();
        // Stored content is free only when published content keeps it.
        let published = catalyst_storage::gc::published_among_on(&mut *conn, pins(state), &keys)
            .await
            .map_err(db_error)?;
        receipts.extend(in_storage.into_iter().map(|(hash, size)| Receipt {
            charged: !published.contains(&hash),
            hash,
            size,
            stored: true,
        }));
    }
    let stored = match pending {
        Some(_) => progress(&mut *conn, entity_id).await.map_err(db_error)?,
        None => HashMap::new(),
    };
    // A file already held, before the upload or from an earlier batch, is not stored again.
    let to_store: Vec<&SpooledFile> = uploads
        .order
        .iter()
        .filter(|h| !stored.contains_key(*h) && !receipts.iter().any(|r| &r.hash == *h))
        .filter_map(|h| uploads.by_name.get(h))
        .collect();
    let incoming: i64 = files.iter().map(|f| len_i64(f.len())).sum();
    receipts.extend(to_store.iter().map(|f| Receipt {
        hash: f.hash.clone(),
        size: len_i64(f.len()),
        stored: false,
        charged: true,
    }));
    let known: i64 = receipts
        .iter()
        .filter(|r| r.hash != entity_id)
        .map(|r| r.size)
        .sum();
    if known > staged.max_size_bytes {
        return Err(failed(TOO_BIG_MESSAGE).into_response());
    }

    let (upload, created) = match upsert(
        state,
        &mut *conn,
        &limits,
        UpsertInput {
            entity_id,
            world_name: staged.world.key(),
            parcels: &parcels,
            entity: &entity,
            deployer: signer.as_str(),
            admitted_ms,
            resumes: pending.is_some(),
            source: client_source(headers),
        },
    )
    .await?
    {
        Upsert::Row(upload, created) => (upload, created),
        Upsert::Vanished => {
            return replay(state, &mut *conn, entity_id, signer)
                .await
                .map_err(db_error)?
                .ok_or_else(expired);
        }
    };
    #[cfg(test)]
    if let Ok((reached, resume)) = AFTER_UPSERT.try_with(Clone::clone) {
        reached.notify_one();
        resume.notified().await;
    }
    match reserve(
        state,
        &mut *conn,
        &limits,
        entity_id,
        &receipts,
        staged.max_size_bytes,
        // Never budget the world below this scene's own cap.
        staged.world_size_cap.max(staged.max_size_bytes),
        incoming,
    )
    .await
    {
        Ok(Reservation::Reserved) => {}
        Ok(Reservation::Vanished) => {
            return replay(state, &mut *conn, entity_id, signer)
                .await
                .map_err(db_error)?
                .ok_or_else(|| err_one(NOT_FOUND_MESSAGE));
        }
        Err(resp) => {
            // An upload this batch created and could not admit must not keep holding a slot.
            if created {
                discard_unadmitted(&mut *conn, entity_id).await;
            }
            return Err(resp);
        }
    }
    if created {
        worlds_metrics::partial_started();
    }
    // Re-checked right before storing on this instance's clock; cleanup and publication use the database's.
    if upload.expired(&limits) {
        return Err(expired());
    }

    for file in &to_store {
        if let Err(e) = state.storage.store_file(&file.hash, &file.path).await {
            return Err(super::deploy::store_failed(
                "partial upload: failed to persist deployment content",
                &file.hash,
                e,
            ));
        }
    }
    let hashes: Vec<String> = to_store.iter().map(|f| f.hash.clone()).collect();
    let Some((batches, progress)) = record_stored(&mut *conn, entity_id, &hashes)
        .await
        .map_err(db_error)?
    else {
        // Completed or reclaimed since this batch was admitted.
        return match replay(state, &mut *conn, entity_id, signer)
            .await
            .map_err(db_error)?
        {
            Some(resp) => Ok(resp),
            None => Err(expired()),
        };
    };
    #[cfg(test)]
    if let Ok((reached, resume)) = AFTER_STORED.try_with(Clone::clone) {
        reached.notify_one();
        resume.notified().await;
    }
    let missing: Vec<String> = content
        .iter()
        .filter(|h| !progress.contains_key(*h))
        .cloned()
        .collect();
    worlds_metrics::partial_batch(missing.is_empty());
    if !missing.is_empty() {
        return Ok((StatusCode::ACCEPTED, Json(PartialDeployPending { missing })).into_response());
    }

    // The receipts hold every size; the collector keeps a pending upload's files.
    let created_ms = millis(upload.created_at);
    let validated = deploy::validate(
        state,
        Some(&mut *conn),
        &entity,
        signer,
        entity_id,
        &Uploads::new(&[]),
        created_ms,
        Check::Complete(&progress),
    )
    .await
    .map_err(IntoResponse::into_response)?;
    let scene_parcels = raw_strings(entity.pointer("/metadata/scene/parcels"));
    let completion = PartialCompletion {
        ttl_ms: limits.pending_deployment_ttl_ms,
        world_name: &validated.world_name,
        scene_parcels: &scene_parcels,
    };
    #[cfg(test)]
    let _ = PUBLISH_REACHED.try_with(|reached| reached.notify_one());
    let deployed = match deploy::persist_publish_on(
        state,
        &mut *conn,
        entity_id,
        &entity,
        signer,
        chain,
        &validated,
        Some(&completion),
    )
    .await
    {
        Ok(created) => created,
        Err(resp) => {
            // A publish of the same entity that won the race answers for this one.
            if resp.status() == StatusCode::BAD_REQUEST
                && let Some((created, world, parcels)) =
                    find_publication(state, &mut *conn, entity_id)
                        .await
                        .map_err(db_error)?
            {
                return Ok(success(state, created, &world, &parcels));
            }
            // A file found stored when the upload began may have been collected since: ask for it again.
            if matches!(
                resp.status(),
                StatusCode::BAD_REQUEST | StatusCode::SERVICE_UNAVAILABLE
            ) {
                // Only for an upload still live: an expired one is answered as such.
                if let Some(missing) = vanished(state, &mut *conn, entity_id, &content).await?
                    && !missing.is_empty()
                {
                    return Ok(
                        (StatusCode::ACCEPTED, Json(PartialDeployPending { missing }))
                            .into_response(),
                    );
                }
            }
            return Err(resp);
        }
    };
    session.release().await;
    let creation_timestamp = deploy::finish_publish(
        state, headers, entity_id, signer, &validated, true, deployed,
    )
    .await;
    worlds_metrics::partial_completed(
        Duration::from_millis((now_ms - created_ms).max(0).unsigned_abs()),
        batches,
    );
    Ok(success(
        state,
        creation_timestamp,
        &validated.world_name,
        &scene_parcels,
    ))
}

struct UpsertInput<'a> {
    entity_id: &'a str,
    world_name: &'a str,
    parcels: &'a [String],
    entity: &'a Value,
    deployer: &'a str,
    admitted_ms: i64,
    /// The caller saw the upload live; gone now, it expired.
    resumes: bool,
    /// The client source key a new upload is charged to.
    source: Option<String>,
}

fn client_source(headers: &HeaderMap) -> Option<String> {
    let ip = crate::shared::client_ip::client_ip(headers);
    (!ip.is_empty()).then(|| crate::shared::client_ip::source_key(&ip))
}

/// The content files the store no longer holds, marked outstanding again; `None` once the
/// upload is expired or gone (database clock).
async fn vanished(
    state: &CoreState,
    conn: &mut PgConnection,
    entity_id: &str,
    content: &[String],
) -> Result<Option<Vec<String>>, Response> {
    let keys: Vec<&str> = content.iter().map(String::as_str).collect();
    let present = state
        .storage
        .exist_multiple(&keys)
        .await
        .map_err(db_error)?;
    let missing: Vec<String> = content
        .iter()
        .filter(|h| !present.get(h.as_str()).copied().unwrap_or(false))
        .cloned()
        .collect();
    let mut tx = conn.begin().await.map_err(db_error)?;
    // Held to commit, so the cleanup cannot reclaim the upload in between.
    let live: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM worlds.pending_scenes WHERE entity_id = $1 \
           AND created_at > timezone('UTC', now()) - make_interval(secs => $2::float8 / 1000) \
         FOR SHARE",
    )
    .bind(entity_id)
    .bind(
        state
            .settings
            .partial_uploads
            .pending_deployment_ttl_ms
            .approx_f64(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if live.is_none() {
        return Ok(None);
    }
    if !missing.is_empty() {
        sqlx::query(
            "UPDATE worlds.pending_scene_files SET stored = false, written = false \
             WHERE entity_id = $1 AND hash = ANY($2::text[])",
        )
        .bind(entity_id)
        .bind(&missing)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(Some(missing))
}

/// Creates or resumes the upload under the per-account and per-world upload caps; whether
/// this call created it.
enum Upsert {
    Row(PendingRow, bool),
    Vanished,
}

async fn upsert(
    _state: &CoreState,
    conn: &mut PgConnection,
    limits: &PartialUploadLimits,
    input: UpsertInput<'_>,
) -> Result<Upsert, Response> {
    let mut tx = conn.begin().await.map_err(db_error)?;
    let deployer = input.deployer;
    lock_key(&mut tx, &format!("worlds-partial-deployer:{deployer}"))
        .await
        .map_err(db_error)?;
    let existing: Option<PendingRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PENDING_COLUMNS} FROM worlds.pending_scenes WHERE entity_id = $1"
    )))
    .bind(input.entity_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if let Some(existing) = existing {
        if existing.expired(limits) {
            return Err(expired());
        }
        // Reservations are charged to the upload's creator, so nobody else adds batches to it.
        if existing.deployer != deployer {
            return Err(err_one(OWNERSHIP_MESSAGE));
        }
        return Ok(Upsert::Row(existing, false));
    }
    if input.resumes {
        return Ok(Upsert::Vanished);
    }
    if now_ms() >= input.admitted_ms + limits.ttl_ms() {
        return Err(expired());
    }
    let (count, oldest): (i64, Option<NaiveDateTime>) = sqlx::query_as(
        "SELECT count(*), min(created_at) FROM worlds.pending_scenes WHERE deployer = $1",
    )
    .bind(deployer)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let max = saturating_i64(limits.max_pending_per_deployer);
    if count >= max {
        return Err(throttled(
            "uploads_per_account",
            format!(
                "Too many partial uploads in progress for this account: {count} of the {max} allowed. Complete an upload or wait for expired uploads to be cleaned up."
            ),
            retry_after(&mut tx, limits, oldest).await?,
        ));
    }
    // Always after the deployer lock, so two deployers of one world cannot both take its last slot.
    lock_key(
        &mut tx,
        &format!("worlds-partial-world:{}", input.world_name),
    )
    .await
    .map_err(db_error)?;
    let (world_count, world_oldest, own_count, own_oldest): (
        i64,
        Option<NaiveDateTime>,
        i64,
        Option<NaiveDateTime>,
    ) = sqlx::query_as(
        "SELECT count(*), min(created_at), count(*) FILTER (WHERE deployer = $2), \
                min(created_at) FILTER (WHERE deployer = $2) \
         FROM worlds.pending_scenes WHERE world_name = $1 AND created_at > $3",
    )
    .bind(input.world_name)
    .bind(deployer)
    .bind(naive(now_ms() - limits.ttl_ms()))
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let world_max = saturating_i64(limits.max_pending_per_world);
    if world_count >= world_max {
        return Err(throttled(
            "uploads_per_world",
            format!(
                "Too many partial uploads in progress for this world: {world_count} of the {world_max} allowed. Complete an upload or wait for one to expire."
            ),
            retry_after(&mut tx, limits, world_oldest).await?,
        ));
    }
    // One account keeps a slot of the world free for its other deployers.
    let own_max = (world_max - 1).max(1);
    if own_count >= own_max {
        return Err(throttled(
            "uploads_per_world",
            format!(
                "Too many partial uploads in progress for this account in this world: {own_count} of the {own_max} allowed. Complete an upload or wait for one to expire."
            ),
            retry_after(&mut tx, limits, own_oldest).await?,
        ));
    }
    let row: PendingRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO worlds.pending_scenes (entity_id, world_name, parcels, entity, deployer, created_at, source) \
         VALUES ($1, $2, $3::text[], $4, $5, $6, $7) RETURNING {PENDING_COLUMNS}"
    )))
    .bind(input.entity_id)
    .bind(input.world_name)
    .bind(input.parcels)
    .bind(input.entity)
    .bind(deployer)
    .bind(naive(input.admitted_ms))
    .bind(&input.source)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Upsert::Row(row, true))
}

#[derive(sqlx::FromRow)]
struct BudgetTotals {
    account: i64,
    total: i64,
    own: i64,
    account_oldest: Option<NaiveDateTime>,
    oldest: Option<NaiveDateTime>,
    scene: i64,
    own_content: i64,
    world: i64,
    world_oldest: Option<NaiveDateTime>,
    source: i64,
    source_oldest: Option<NaiveDateTime>,
}

enum Reservation {
    Reserved,
    Vanished,
}

/// Charges the batch's bytes against the per-minute rate, then its receipts against the
/// scene cap and the account, world, source and node staging budgets, atomically.
#[allow(clippy::too_many_arguments, reason = "each limit is a distinct budget")]
async fn reserve(
    state: &CoreState,
    conn: &mut PgConnection,
    limits: &PartialUploadLimits,
    entity_id: &str,
    receipts: &[Receipt],
    max_scene_bytes: i64,
    world_scene_cap: i64,
    incoming: i64,
) -> Result<Reservation, Response> {
    let owner: Option<(String, String, NaiveDateTime, Option<String>)> = sqlx::query_as(
        "SELECT deployer, world_name, created_at, source FROM worlds.pending_scenes WHERE entity_id = $1",
    )
    .bind(entity_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_error)?;
    let Some((deployer, world_name, created_at, source)) = owner else {
        return Ok(Reservation::Vanished);
    };
    let live = || now_ms() < millis(created_at) + limits.ttl_ms();
    if !live() {
        return Err(expired());
    }
    #[cfg(test)]
    if let Ok((reached, resume)) = AFTER_OWNER_LOOKUP.try_with(Clone::clone) {
        reached.notify_one();
        resume.notified().await;
    }
    // Committed on its own: a rejected batch was still received, so repeating it cannot escape the rate.
    let (rate_bytes, rate_retry): (i64, i32) = sqlx::query_as(
        "INSERT INTO worlds.partial_upload_rates AS r (deployer, window_started, bytes) \
         VALUES ($1, timezone('UTC', now()), $2) \
         ON CONFLICT (deployer) DO UPDATE SET \
           bytes = CASE WHEN r.window_started < timezone('UTC', now()) - interval '1 minute' \
             THEN EXCLUDED.bytes ELSE r.bytes + EXCLUDED.bytes END, \
           window_started = CASE WHEN r.window_started < timezone('UTC', now()) - interval '1 minute' \
             THEN timezone('UTC', now()) ELSE r.window_started END \
         RETURNING bytes, GREATEST(1, CEIL(EXTRACT(EPOCH FROM \
           window_started + interval '1 minute' - timezone('UTC', now()))))::int",
    )
    .bind(&deployer)
    .bind(incoming)
    .fetch_one(&mut *conn)
    .await
    .map_err(db_error)?;
    let per_minute = saturating_i64(limits.max_bytes_per_minute);
    if incoming > per_minute {
        return Err(err_one(format!(
            "This batch is {}, above the partial upload limit of {} per minute. Send smaller batches.",
            upload_limits::format_bytes(incoming.max(0).unsigned_abs()),
            upload_limits::format_bytes(per_minute.max(0).unsigned_abs())
        )));
    }
    if rate_bytes > per_minute {
        return Err(throttled(
            "bytes_per_minute",
            format!(
                "This account sent {} of partial uploads this minute, above the limit of {} per minute. Retry in {rate_retry} s.",
                upload_limits::format_bytes(rate_bytes.max(0).unsigned_abs()),
                upload_limits::format_bytes(per_minute.max(0).unsigned_abs())
            ),
            i64::from(rate_retry),
        ));
    }

    let mut tx = conn.begin().await.map_err(db_error)?;
    // The upload's row names its content now: a file still present under the shared lock stays.
    catalyst_storage::gc::lock_store_shared(&mut tx)
        .await
        .map_err(db_error)?;
    let found: Vec<&str> = receipts
        .iter()
        .filter(|r| r.stored)
        .map(|r| r.hash.as_str())
        .collect();
    let present = state
        .storage
        .exist_multiple(&found)
        .await
        .map_err(db_error)?;
    let receipts: Vec<Receipt> = receipts
        .iter()
        .map(|r| Receipt {
            hash: r.hash.clone(),
            size: r.size,
            stored: r.stored && present.get(r.hash.as_str()).copied().unwrap_or(false),
            charged: r.charged,
        })
        .collect();
    // One short node-wide critical section makes the aggregate budgets atomic; no storage I/O under it.
    lock_key(&mut tx, "worlds-partial-budget")
        .await
        .map_err(db_error)?;
    // Publish can consume the upload without the budget lock. Keep its parent
    // through receipt writes; KEY SHARE still permits record_stored's non-key UPDATE.
    let pending: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM worlds.pending_scenes WHERE entity_id = $1 FOR KEY SHARE",
    )
    .bind(entity_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    if pending.is_none() {
        return Ok(Reservation::Vanished);
    }
    if !live() {
        return Err(expired());
    }
    if !receipts.is_empty() {
        let hashes: Vec<&str> = receipts.iter().map(|r| r.hash.as_str()).collect();
        let sizes: Vec<i64> = receipts.iter().map(|r| r.size).collect();
        let stored: Vec<bool> = receipts.iter().map(|r| r.stored).collect();
        let charged: Vec<bool> = receipts.iter().map(|r| r.charged).collect();
        sqlx::query(
            "INSERT INTO worlds.pending_scene_files AS f (entity_id, hash, size, stored, charged) \
             SELECT $1, r.hash, r.size, r.stored, r.charged \
             FROM unnest($2::text[], $3::bigint[], $4::bool[], $5::bool[]) AS r(hash, size, stored, charged) \
             ON CONFLICT (entity_id, hash) DO UPDATE SET size = GREATEST(f.size, EXCLUDED.size), \
               stored = f.stored OR EXCLUDED.stored, charged = f.charged OR EXCLUDED.charged",
        )
        .bind(entity_id)
        .bind(&hashes)
        .bind(&sizes)
        .bind(&stored)
        .bind(&charged)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    }
    sqlx::query(
        "UPDATE worlds.pending_scenes SET reserved_bytes = (SELECT COALESCE(sum(size) FILTER (WHERE charged), 0) \
           FROM worlds.pending_scene_files WHERE entity_id = $1) WHERE entity_id = $1",
    )
    .bind(entity_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    let t: BudgetTotals = sqlx::query_as(
        "SELECT COALESCE(sum(reserved_bytes) FILTER (WHERE deployer = $2), 0)::bigint AS account, \
           COALESCE(sum(reserved_bytes), 0)::bigint AS total, \
           COALESCE(sum(reserved_bytes) FILTER (WHERE entity_id = $1), 0)::bigint AS own, \
           min(created_at) FILTER (WHERE deployer = $2 AND reserved_bytes > 0) AS account_oldest, \
           min(created_at) FILTER (WHERE reserved_bytes > 0) AS oldest, \
           (SELECT COALESCE(sum(size), 0)::bigint FROM worlds.pending_scene_files \
              WHERE entity_id = $1 AND hash <> $1) AS scene, \
           (SELECT COALESCE(sum(size), 0)::bigint FROM worlds.pending_scene_files \
              WHERE entity_id = $1 AND hash <> $1 AND charged) AS own_content, \
           (SELECT COALESCE(sum(f.size), 0)::bigint FROM worlds.pending_scene_files f \
              JOIN worlds.pending_scenes p USING (entity_id) \
              WHERE p.world_name = $3 AND p.created_at > $4 AND f.charged AND f.hash <> f.entity_id) AS world, \
           (SELECT min(p.created_at) FROM worlds.pending_scenes p WHERE p.world_name = $3 \
              AND p.created_at > $4 AND EXISTS (SELECT 1 FROM worlds.pending_scene_files f \
                WHERE f.entity_id = p.entity_id AND f.charged AND f.hash <> f.entity_id)) AS world_oldest, \
           COALESCE(sum(reserved_bytes) FILTER (WHERE source = $5 AND created_at > $4), 0)::bigint AS source, \
           min(created_at) FILTER (WHERE source = $5 AND created_at > $4 AND reserved_bytes > 0) AS source_oldest \
         FROM worlds.pending_scenes",
    )
    .bind(entity_id)
    .bind(&deployer)
    .bind(&world_name)
    .bind(naive(now_ms() - limits.ttl_ms()))
    .bind(&source)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let source_bytes = saturating_i64(limits.max_pending_bytes_per_source);
    let account_bytes = saturating_i64(limits.max_pending_bytes_per_deployer);
    let world_bytes =
        world_scene_cap.saturating_mul(saturating_i64(limits.pending_bytes_per_world_factor));
    let node_bytes = saturating_i64(limits.max_pending_bytes);
    if t.scene > max_scene_bytes {
        return Err(failed(TOO_BIG_MESSAGE).into_response());
    }
    // Over a budget on its own, an upload can never be admitted.
    if t.own > account_bytes {
        return Err(err_one(format!(
            "This upload needs {} of staging, above the per-account partial upload limit of {}. Reduce its size.",
            upload_limits::format_bytes(t.own.max(0).unsigned_abs()),
            upload_limits::format_bytes(account_bytes.max(0).unsigned_abs())
        )));
    }
    if t.own_content > world_bytes {
        return Err(err_one(format!(
            "This upload needs {} of staging, above the per-world partial upload limit of {}. Reduce its size.",
            upload_limits::format_bytes(t.own_content.max(0).unsigned_abs()),
            upload_limits::format_bytes(world_bytes.max(0).unsigned_abs())
        )));
    }
    if t.account > account_bytes {
        return Err(throttled(
            "bytes_per_account",
            format!(
                "This batch would stage {} for this account, above its limit of {}. Complete an upload or wait for expired uploads to be cleaned up.",
                upload_limits::format_bytes(t.account.max(0).unsigned_abs()),
                upload_limits::format_bytes(account_bytes.max(0).unsigned_abs())
            ),
            retry_after(&mut tx, limits, t.account_oldest).await?,
        ));
    }
    if t.world > world_bytes {
        return Err(throttled(
            "bytes_per_world",
            format!(
                "This batch would stage {} for this world, above its limit of {}. Complete an upload or wait for one to expire.",
                upload_limits::format_bytes(t.world.max(0).unsigned_abs()),
                upload_limits::format_bytes(world_bytes.max(0).unsigned_abs())
            ),
            retry_after(&mut tx, limits, t.world_oldest).await?,
        ));
    }
    if source.is_some() && t.source > source_bytes {
        return Err(throttled(
            "bytes_per_source",
            format!(
                "This batch would stage {} for uploads from this source, above its limit of {}. Complete an upload or wait for one to expire.",
                upload_limits::format_bytes(t.source.max(0).unsigned_abs()),
                upload_limits::format_bytes(source_bytes.max(0).unsigned_abs())
            ),
            retry_after(&mut tx, limits, t.source_oldest).await?,
        ));
    }
    if t.total > node_bytes {
        return Err(throttled(
            "bytes_per_server",
            format!(
                "This batch would stage {} on the server, above its limit of {}. Retry later.",
                upload_limits::format_bytes(t.total.max(0).unsigned_abs()),
                upload_limits::format_bytes(node_bytes.max(0).unsigned_abs())
            ),
            retry_after(&mut tx, limits, t.oldest).await?,
        ));
    }
    tx.commit().await.map_err(db_error)?;
    worlds_metrics::partial_reserved_bytes(t.total);
    Ok(Reservation::Reserved)
}

/// Drops a new upload whose first batch was refused before anything was charged to it.
async fn discard_unadmitted(conn: &mut PgConnection, entity_id: &str) {
    if let Err(error) = sqlx::query(
        "DELETE FROM worlds.pending_scenes p WHERE entity_id = $1 AND reserved_bytes = 0 \
         AND NOT EXISTS (SELECT 1 FROM worlds.pending_scene_files f WHERE f.entity_id = p.entity_id)",
    )
    .bind(entity_id)
    .execute(&mut *conn)
    .await
    {
        tracing::warn!(%error, entity_id, "partial upload: could not discard an unadmitted upload");
    }
}

/// Marks the batch's files stored by this upload and counts it; the upload's stored batches
/// so far and its stored files with their sizes, `None` once its row is gone.
async fn record_stored(
    conn: &mut PgConnection,
    entity_id: &str,
    hashes: &[String],
) -> Result<Option<(i32, HashMap<String, i64>)>, sqlx::Error> {
    let mut tx = conn.begin().await?;
    // A publish on another replica deletes the row and, by cascade, its files. The row lock makes
    // that delete wait for this commit: the files read below are never the empty set of a consumed
    // upload, and the delete cannot hold the row while it waits for a file row locked here.
    let pending: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM worlds.pending_scenes WHERE entity_id = $1 FOR KEY SHARE",
    )
    .bind(entity_id)
    .fetch_optional(&mut *tx)
    .await?;
    if pending.is_none() {
        return Ok(None);
    }
    sqlx::query(
        "UPDATE worlds.pending_scene_files SET stored = true, written = true \
         WHERE entity_id = $1 AND hash = ANY($2::text[])",
    )
    .bind(entity_id)
    .bind(hashes)
    .execute(&mut *tx)
    .await?;
    let batches: i32 = sqlx::query_scalar(
        "UPDATE worlds.pending_scenes SET batches = batches + 1, initialized = true \
         WHERE entity_id = $1 RETURNING batches",
    )
    .bind(entity_id)
    .fetch_one(&mut *tx)
    .await?;
    let stored = progress(&mut *tx, entity_id).await?;
    tx.commit().await?;
    Ok(Some((batches, stored)))
}

/// The upload's stored files and their sizes.
async fn progress<'e>(
    db: impl sqlx::PgExecutor<'e>,
    entity_id: &str,
) -> Result<HashMap<String, i64>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT hash, size FROM worlds.pending_scene_files WHERE entity_id = $1 AND stored",
    )
    .bind(entity_id)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Expired uploads fetched per cleanup query.
const CLEANUP_PAGE: i64 = 100;

/// Expired uploads reclaimed under one hold of the exclusive store lock.
const RECLAIM_BATCH: usize = 20;

#[derive(Debug, thiserror::Error)]
enum ReclaimError {
    #[error("publishes kept the store lock busy")]
    Deferred,
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Authority(String),
}

async fn start_cleanup_attempt(pool: &PgPool, interval_ms: u64) -> anyhow::Result<i64> {
    Ok(tokio::time::timeout(
        CLEANUP_CLOCK_TIMEOUT,
        sqlx::query_scalar(
            "INSERT INTO worlds.partial_upload_cleanup \
                (singleton, attempt, started_at, outcome, interval_ms) \
             VALUES (true, 1, timezone('UTC', clock_timestamp()), 'running', $1) \
             ON CONFLICT (singleton) DO UPDATE \
             SET attempt = worlds.partial_upload_cleanup.attempt + 1, \
                 started_at = timezone('UTC', clock_timestamp()), finished_at = NULL, \
                 outcome = 'running', interval_ms = EXCLUDED.interval_ms \
             RETURNING attempt",
        )
        .bind(saturating_i64(interval_ms))
        .fetch_one(pool),
    )
    .await??)
}

async fn finish_cleanup_attempt(pool: &PgPool, attempt: i64, outcome: &str) -> anyhow::Result<()> {
    let rows = tokio::time::timeout(
        CLEANUP_CLOCK_TIMEOUT,
        sqlx::query(
            "UPDATE worlds.partial_upload_cleanup \
             SET finished_at = CASE WHEN attempt = $1 THEN timezone('UTC', clock_timestamp()) \
                                    ELSE finished_at END, \
                 outcome = CASE WHEN attempt = $1 THEN $2 ELSE outcome END, \
                 last_success_at = CASE WHEN $2 = 'success' \
                     THEN GREATEST(last_success_at, timezone('UTC', clock_timestamp())) \
                     ELSE last_success_at END \
             WHERE singleton AND attempt >= $1",
        )
        .bind(attempt)
        .bind(outcome)
        .execute(pool),
    )
    .await??
    .rows_affected();
    anyhow::ensure!(rows == 1, "partial upload cleanup attempt disappeared");
    Ok(())
}

/// Reclaims every upload expired (database clock) when the run starts: the files it stored
/// that nothing else names are unlinked under the exclusive store lock, then its row and
/// charges go. Overlapping runs are safe (each upload is reclaimed once, under that lock); a
/// busy store lock defers the rest to the next run.
pub async fn delete_expired_uploads(state: &CoreState) -> ExpiredUploadsCleanup {
    let started = Instant::now();
    let limits = state.settings.partial_uploads;
    let attempt = start_cleanup_attempt(&state.pool, limits.cleanup_interval_ms).await;
    if let Err(error) = &attempt {
        tracing::warn!(%error, "partial upload cleanup: recording attempt failed");
    }
    let result = run_cleanup(state, &limits).await;
    let mut report = match result {
        Ok(report) => report,
        Err(error) => {
            tracing::error!(%error, "partial upload cleanup failed");
            ExpiredUploadsCleanup {
                outcome: "error",
                removed: 0,
                failed: 0,
            }
        }
    };
    if let Err(error) = prune_and_report(&state.pool, &limits).await {
        tracing::warn!(%error, "partial upload cleanup: pruning or reporting failed");
        report.outcome = "error";
    }
    match attempt {
        Ok(attempt) => {
            if let Err(error) = finish_cleanup_attempt(&state.pool, attempt, report.outcome).await {
                tracing::warn!(%error, "partial upload cleanup: recording outcome failed");
                report.outcome = "error";
            }
        }
        Err(_) => report.outcome = "error",
    }
    worlds_metrics::partial_cleanup_run(report.outcome, started.elapsed());
    tracing::info!(?report, "expired partial uploads cleaned");
    report
}

async fn run_cleanup(
    state: &CoreState,
    limits: &PartialUploadLimits,
) -> anyhow::Result<ExpiredUploadsCleanup> {
    let ttl = limits.pending_deployment_ttl_ms.approx_f64();
    let mut report = ExpiredUploadsCleanup {
        outcome: "success",
        removed: 0,
        failed: 0,
    };
    let mut fixed: Option<HashSet<String>> = None;
    let mut after: Option<(NaiveDateTime, String)> = None;
    loop {
        let page: Vec<(String, NaiveDateTime)> = sqlx::query_as(
            "SELECT entity_id, created_at FROM worlds.pending_scenes \
             WHERE created_at <= timezone('UTC', now()) - make_interval(secs => $1::float8 / 1000) \
               AND ($2::timestamp IS NULL OR (created_at, entity_id) > ($2::timestamp, $3::text)) \
             ORDER BY created_at, entity_id LIMIT $4",
        )
        .bind(ttl)
        .bind(after.as_ref().map(|(t, _)| *t))
        .bind(after.as_ref().map(|(_, id)| id.clone()))
        .bind(CLEANUP_PAGE)
        .fetch_all(&state.pool)
        .await?;
        let Some(last) = page.last() else { break };
        after = Some((last.1, last.0.clone()));
        let fixed_refs = match &mut fixed {
            Some(fixed) => &*fixed,
            slot @ None => {
                let mut conn = state.pool.acquire().await?;
                slot.insert(catalyst_storage::gc::fixed_references(&mut conn, pins(state)).await?)
            }
        };
        for batch in page.chunks(RECLAIM_BATCH) {
            let ids: Vec<String> = batch.iter().map(|(id, _)| id.clone()).collect();
            match reclaim(state, limits, fixed_refs, &ids).await {
                Ok((removed, failed)) => {
                    for _ in 0..removed {
                        worlds_metrics::partial_expired_reclaimed();
                    }
                    for _ in 0..failed {
                        worlds_metrics::partial_cleanup_failed();
                    }
                    report.removed += removed;
                    report.failed += failed;
                }
                Err(ReclaimError::Deferred) => {
                    tracing::warn!(
                        uploads = ids.len(),
                        "deferred expired upload cleanup: the store lock is busy"
                    );
                    report.outcome = if report.failed > 0 {
                        "error"
                    } else {
                        "deferred"
                    };
                    return Ok(report);
                }
                Err(ReclaimError::Failed(error) | ReclaimError::Authority(error)) => {
                    report.failed += ids.len() as u64;
                    for _ in &ids {
                        worlds_metrics::partial_cleanup_failed();
                    }
                    tracing::error!(?ids, %error, "failed to reclaim expired uploads");
                }
            }
        }
        if (len_i64(page.len())) < CLEANUP_PAGE {
            break;
        }
    }
    if report.failed > 0 {
        report.outcome = "error";
    }
    Ok(report)
}

/// Whether the stored file at `key` is at least `floor` old: absent, withheld, without a
/// modification time or modified in the future is not. One stat through the store's handle.
async fn aged(
    state: &CoreState,
    key: &str,
    floor: Duration,
    conn: Option<&mut PgConnection>,
) -> Result<bool, ReclaimError> {
    let info = match conn {
        Some(conn) => state.storage.file_info_on(conn, key).await,
        None => state.storage.file_info(key).await,
    }
    .map_err(|e| match e {
        catalyst_storage::StorageError::Authority(error) => {
            ReclaimError::Authority(error.to_string())
        }
        other => ReclaimError::Failed(other.to_string()),
    })?;
    Ok(is_aged(info.and_then(|info| info.modified), floor))
}

fn is_aged(modified: Option<SystemTime>, floor: Duration) -> bool {
    modified
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age >= floor)
}

/// A batch of expired uploads under one store lock: `(reclaimed, failed)`, an upload failing
/// when a file it stored could not be unlinked (left to the collector). The hold ends as a
/// collector hold does ([`catalyst_storage::gc::hold_spent`]); an upload with a file it did not
/// reach keeps its row for the next run.
async fn reclaim(
    state: &CoreState,
    limits: &PartialUploadLimits,
    fixed: &HashSet<String>,
    entity_ids: &[String],
) -> Result<(u64, u64), ReclaimError> {
    let failed = |e: &dyn std::fmt::Display| ReclaimError::Failed(e.to_string());
    // Only what each upload stored itself: an inventoried file belongs to whoever stored it.
    let written: Vec<(String, String)> = sqlx::query_as(
        "SELECT entity_id, hash FROM worlds.pending_scene_files \
         WHERE entity_id = ANY($1::text[]) AND written",
    )
    .bind(entity_ids)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| failed(&e))?;
    // The collector's age floor: a younger file may belong to a writer still committing.
    let upload_limits = &state.settings.upload_limits;
    let floor = catalyst_storage::gc::orphan_age_floor(
        upload_limits.multipart_upload_timeout_ms,
        upload_limits.deployment_processing_timeout_ms,
    );
    // Candidates are found before the lock; under it only references, a re-stat and unlinks remain.
    let mut candidates: Vec<(String, String)> = Vec::new();
    for (entity_id, key) in written {
        if !fixed.contains(&key) && aged(state, &key, floor, None).await? {
            candidates.push((entity_id, key));
        }
    }
    let mut lock = match catalyst_storage::gc::lock_store_exclusive(&state.pool).await {
        Ok(lock) => lock,
        Err(catalyst_storage::gc::GcError::LockTimeout) => return Err(ReclaimError::Deferred),
        Err(e) => return Err(failed(&e)),
    };
    let started = Instant::now();
    let delete = |ids: Vec<String>| {
        sqlx::query_scalar::<_, String>(
            "DELETE FROM worlds.pending_scenes WHERE entity_id = ANY($1::text[]) \
               AND created_at <= timezone('UTC', now()) - make_interval(secs => $2::float8 / 1000) \
             RETURNING entity_id",
        )
        .bind(ids)
        .bind(limits.pending_deployment_ttl_ms.approx_f64())
    };
    sqlx::query("SAVEPOINT reclaim")
        .execute(&mut *lock)
        .await
        .map_err(|e| failed(&e))?;
    // Deleted first, in the lock's transaction, so the reference check below no longer counts them.
    let gone: Vec<String> = delete(entity_ids.to_vec())
        .fetch_all(&mut *lock)
        .await
        .map_err(|e| failed(&e))?;
    let gone: HashSet<String> = gone.into_iter().collect();
    candidates.retain(|(entity_id, _)| gone.contains(entity_id));
    let mut keys: Vec<String> = candidates.iter().map(|(_, k)| k.clone()).collect();
    keys.sort();
    keys.dedup();
    // Only the references to this tree's copies keep them: an item-files row names its own copy.
    let referenced =
        catalyst_storage::gc::referenced_rows_among_in(&mut lock, state.storage.namespace(), &keys)
            .await
            .map_err(|e| failed(&e))?;
    let mut unlinked: HashMap<String, bool> = HashMap::new();
    let mut broken: HashSet<String> = HashSet::new();
    let mut unreached: HashSet<String> = HashSet::new();
    for (entity_id, key) in &candidates {
        if !unlinked.contains_key(key) && catalyst_storage::gc::hold_spent(started, unlinked.len())
        {
            unreached.insert(entity_id.clone());
            continue;
        }
        if referenced.contains(key) {
            continue;
        }
        let ok = match unlinked.get(key) {
            Some(ok) => *ok,
            None => {
                // Stored again since the scan, it is young again: keep it.
                let ok = match aged(state, key, floor, Some(&mut *lock)).await {
                    Err(error @ ReclaimError::Authority(_)) => return Err(error),
                    Ok(false) => true,
                    Ok(true) => match state.storage.delete_strict(key).await {
                        Ok(()) => true,
                        Err(error) => {
                            tracing::warn!(%error, key, "expired upload cleanup: could not unlink a file");
                            false
                        }
                    },
                    Err(error) => {
                        tracing::warn!(%error, key, "expired upload cleanup: could not stat a file");
                        false
                    }
                };
                unlinked.insert(key.clone(), ok);
                ok
            }
        };
        if !ok {
            broken.insert(entity_id.clone());
        }
    }
    unreached.retain(|id| !broken.contains(id));
    if !unreached.is_empty() {
        sqlx::query("ROLLBACK TO SAVEPOINT reclaim")
            .execute(&mut *lock)
            .await
            .map_err(|e| failed(&e))?;
        let reached: Vec<String> = gone
            .iter()
            .filter(|id| !unreached.contains(*id))
            .cloned()
            .collect();
        delete(reached)
            .fetch_all(&mut *lock)
            .await
            .map_err(|e| failed(&e))?;
    }
    lock.commit().await.map_err(|e| failed(&e))?;
    let failed_count = broken.len() as u64;
    Ok((
        gone.len() as u64 - failed_count - unreached.len() as u64,
        failed_count,
    ))
}

/// Prunes completion receipts and rate windows and refreshes the staging gauges.
async fn prune_and_report(pool: &PgPool, limits: &PartialUploadLimits) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM worlds.completed_scene_uploads WHERE completed_at < $1")
        .bind(naive(
            now_ms() - saturating_i64(limits.completed_upload_ttl_ms),
        ))
        .execute(pool)
        .await?;
    sqlx::query(
        "DELETE FROM worlds.partial_upload_rates \
         WHERE window_started < timezone('UTC', now()) - interval '1 minute'",
    )
    .execute(pool)
    .await?;
    let cutoff = naive(now_ms() - limits.ttl_ms());
    let (charged, expired_bytes): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(sum(f.size) FILTER (WHERE f.charged), 0)::bigint, \
                COALESCE(sum(f.size) FILTER (WHERE f.charged AND p.created_at <= $1), 0)::bigint \
         FROM worlds.pending_scene_files f JOIN worlds.pending_scenes p USING (entity_id)",
    )
    .bind(cutoff)
    .fetch_one(pool)
    .await?;
    let (live, expired): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE created_at > $1), count(*) FILTER (WHERE created_at <= $1) \
         FROM worlds.pending_scenes",
    )
    .bind(cutoff)
    .fetch_one(pool)
    .await?;
    worlds_metrics::partial_snapshot(charged, expired_bytes, live, expired);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_flag_is_read_from_the_query_string() {
        let uri = |s: &str| s.parse::<Uri>().unwrap();
        assert!(query_declares_partial(&uri("/entities?partial=true")));
        assert!(query_declares_partial(&uri("/entities?a=1&partial=true")));
        assert!(!query_declares_partial(&uri("/entities?partial=false")));
        assert!(!query_declares_partial(&uri("/entities")));
    }

    /// The reclaim's age check reads the stored file's time from the store's handle: absent,
    /// timeless or future is never old enough to unlink.
    #[test]
    fn only_a_file_modified_at_least_the_floor_ago_is_aged() {
        let floor = Duration::from_secs(3600);
        let now = SystemTime::now();
        assert!(is_aged(Some(now - 2 * floor), floor));
        assert!(!is_aged(Some(now), floor));
        assert!(!is_aged(Some(now + floor), floor), "a future time is young");
        assert!(!is_aged(None, floor), "absent or without a time");
    }

    #[test]
    fn limits_require_a_world_size_scene_to_fit() {
        let limits = PartialUploadLimits::default();
        assert!(limits.validate(300 * 1024 * 1024).is_ok());
        assert!(
            PartialUploadLimits {
                max_pending_bytes_per_deployer: 1,
                ..limits
            }
            .validate(300 * 1024 * 1024)
            .is_err()
        );
        assert!(
            PartialUploadLimits {
                max_pending_bytes: limits.max_pending_bytes_per_deployer - 1,
                ..limits
            }
            .validate(1)
            .is_err()
        );
        assert!(
            PartialUploadLimits {
                max_pending_per_world: 0,
                ..limits
            }
            .validate(1)
            .is_err()
        );
    }

    #[test]
    fn uploads_leave_a_quarter_of_the_pool() {
        assert_eq!(uploads_within_pool(40, 60), 40);
        assert_eq!(uploads_within_pool(46, 60), 45);
        // The dev and image-smoke pools start with the default.
        assert_eq!(uploads_within_pool(40, 12), 9);
        assert_eq!(uploads_within_pool(40, 8), 6);
        assert_eq!(uploads_within_pool(40, 1), 1);
    }

    #[tokio::test]
    async fn batches_of_one_entity_wait_for_each_other_and_leave_no_entry() {
        let id = format!("entity-lock-{}", uuid::Uuid::new_v4().simple());
        let held = lock_entity(&id).await;
        let waiter = lock_entity(&id);
        tokio::pin!(waiter);
        assert!(
            futures::poll!(&mut waiter).is_pending(),
            "the second batch waits"
        );
        let other = lock_entity("another entity").await;
        drop(other);
        drop(held);
        drop(waiter.await);
        assert!(!ENTITY_LOCKS.lock().contains_key(&id));
    }

    #[test]
    fn a_source_budget_must_fit_one_account() {
        let limits = PartialUploadLimits::default();
        assert!(
            PartialUploadLimits {
                max_pending_bytes_per_source: limits.max_pending_bytes_per_deployer - 1,
                ..limits
            }
            .validate(1)
            .is_err()
        );
    }

    #[test]
    fn retry_after_is_at_least_a_second_and_points_at_the_oldest_expiry() {
        let limits = PartialUploadLimits::default();
        let now = naive(now_ms());
        let soon = naive(millis(now) - limits.ttl_ms() + 10_000);
        let interval = saturating_i64(limits.cleanup_interval_ms);
        assert_eq!(retry_after_at(&limits, Some(soon), now, None, interval), 10);
        assert_eq!(
            retry_after_at(&limits, Some(naive(0)), now, Some(naive(0)), interval),
            1
        );
    }

    #[tokio::test]
    async fn blocked_cleanup_clock_returns_429_and_releases_the_upload_session() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let request_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let mut locked = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE worlds.partial_upload_cleanup IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *locked)
            .await
            .unwrap();
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let mut session = SessionEntityGuard::acquire(&request_pool, &slots, "retry-clock-test")
            .await
            .unwrap();
        let started = Instant::now();
        let response = {
            let mut tx = session.conn.as_mut().unwrap().begin().await.unwrap();
            let hint = retry_after(&mut tx, &PartialUploadLimits::default(), None)
                .await
                .unwrap();
            throttled("uploads_per_account", "capacity full".into(), hint)
        };
        // This drains the rollback queued by the quota path before unlocking.
        session.release().await;
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(slots.available_permits(), 1);
        let released: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock(hashtextextended($1, 0))")
                .bind("worlds-partial-entity:retry-clock-test")
                .fetch_one(&mut *locked)
                .await
                .unwrap();
        assert!(released);
        sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
            .bind("worlds-partial-entity:retry-clock-test")
            .execute(&mut *locked)
            .await
            .unwrap();
        // The lock on the diagnostic table is still held throughout response and release.
        let _: i32 = sqlx::query_scalar("SELECT 1")
            .fetch_one(&request_pool)
            .await
            .unwrap();
        locked.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn unavailable_cleanup_clock_preserves_429_on_the_held_connection() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        sqlx::query("DROP TABLE worlds.partial_upload_cleanup")
            .execute(&pool)
            .await
            .unwrap();
        let limits = PartialUploadLimits::default();
        let mut conn = pool.acquire().await.unwrap();
        let hint = retry_after(&mut conn.begin().await.unwrap(), &limits, None)
            .await
            .unwrap();
        assert_eq!(
            hint,
            limits
                .ttl_ms()
                .max(0)
                .saturating_add(saturating_i64(limits.cleanup_interval_ms))
                .saturating_add(999)
                / 1000
        );
        let response = throttled("uploads_per_account", "capacity full".into(), hint);
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response.headers()[axum::http::header::RETRY_AFTER],
            hint.to_string()
        );
    }

    #[tokio::test]
    async fn retry_hints_share_the_cleanup_clock_across_pools_and_restart() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let options = (*pool.connect_options()).clone();
        let replica = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .unwrap();
        let limits = PartialUploadLimits {
            cleanup_interval_ms: 3_600_000,
            ..Default::default()
        };
        let mut conn = replica.acquire().await.unwrap();
        assert_eq!(
            retry_after(&mut conn.begin().await.unwrap(), &limits, None)
                .await
                .unwrap(),
            3600
        );
        let attempt = start_cleanup_attempt(&pool, 300_000).await.unwrap();
        assert_eq!(
            retry_after(&mut conn.begin().await.unwrap(), &limits, None)
                .await
                .unwrap(),
            300
        );
        finish_cleanup_attempt(&pool, attempt, "error")
            .await
            .unwrap();
        sqlx::query(
            "UPDATE worlds.partial_upload_cleanup \
             SET finished_at = timezone('UTC', clock_timestamp()) - interval '60 seconds'",
        )
        .execute(&pool)
        .await
        .unwrap();
        // A quota rejection can calculate the hint while retaining the only
        // checkout and its transaction; no second connection is required.
        let mut tx = conn.begin().await.unwrap();
        let hint = retry_after(&mut tx, &limits, None).await.unwrap();
        assert!((239..=240).contains(&hint), "{hint}");
        tx.rollback().await.unwrap();
        drop(conn);
        replica.close().await;
        pool.close().await;

        let restarted = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let hint_after = retry_after(&mut restarted.begin().await.unwrap(), &limits, None)
            .await
            .unwrap();
        assert!((hint - 1..=hint).contains(&hint_after), "{hint_after}");
        let success: Option<NaiveDateTime> = sqlx::query_scalar(
            "SELECT last_success_at FROM worlds.partial_upload_cleanup WHERE singleton",
        )
        .fetch_one(&restarted)
        .await
        .unwrap();
        assert!(
            success.is_none(),
            "a failed attempt is not a successful cleanup"
        );
    }

    #[tokio::test]
    async fn old_cleanup_completion_cannot_replace_a_newer_attempts_outcome() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let first = start_cleanup_attempt(&pool, 1000).await.unwrap();
        let second = start_cleanup_attempt(&pool, 2000).await.unwrap();
        assert!(second > first);
        finish_cleanup_attempt(&pool, second, "error")
            .await
            .unwrap();
        let read = || {
            sqlx::query_as::<
                _,
                (
                    i64,
                    String,
                    Option<NaiveDateTime>,
                    Option<NaiveDateTime>,
                    i64,
                ),
            >(
                "SELECT attempt, outcome, finished_at, last_success_at, interval_ms \
                 FROM worlds.partial_upload_cleanup WHERE singleton",
            )
            .fetch_one(&pool)
        };
        let failed = read().await.unwrap();
        assert_eq!(
            (failed.0, failed.1.as_str(), failed.4),
            (second, "error", 2000)
        );
        assert!(failed.2.is_some());
        assert!(failed.3.is_none());
        finish_cleanup_attempt(&pool, first, "success")
            .await
            .unwrap();
        let late = read().await.unwrap();
        assert_eq!(
            (late.0, late.1.as_str(), late.2, late.4),
            (second, "error", failed.2, 2000)
        );
        assert!(late.3.is_some(), "the older run did finish successfully");

        let third = start_cleanup_attempt(&pool, 3000).await.unwrap();
        finish_cleanup_attempt(&pool, third, "deferred")
            .await
            .unwrap();
        let deferred = read().await.unwrap();
        assert_eq!(deferred.1, "deferred");
        assert_eq!(deferred.3, late.3);
        let fourth = start_cleanup_attempt(&pool, 4000).await.unwrap();
        finish_cleanup_attempt(&pool, fourth, "success")
            .await
            .unwrap();
        let success = read().await.unwrap();
        assert_eq!(success.1, "success");
        assert!(success.3 >= late.3);
    }

    #[tokio::test]
    async fn additive_migration_installs_cleanup_observation_without_resetting_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        // This isolated fixture represents a stamped database predating the
        // new observation table; existing upload rows are not changed.
        sqlx::query("DROP TABLE worlds.partial_upload_cleanup")
            .execute(&pool)
            .await
            .unwrap();
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        let attempt = start_cleanup_attempt(&pool, 300_000).await.unwrap();
        finish_cleanup_attempt(&pool, attempt, "success")
            .await
            .unwrap();
        let before: serde_json::Value = sqlx::query_scalar(
            "SELECT to_jsonb(c) FROM worlds.partial_upload_cleanup c WHERE singleton",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        crate::db::schema_migrate::migrate(&pool, crate::db::SCHEMA_SQL, crate::db::MIGRATIONS_SQL)
            .await
            .unwrap();
        let after: serde_json::Value = sqlx::query_scalar(
            "SELECT to_jsonb(c) FROM worlds.partial_upload_cleanup c WHERE singleton",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after, before);
    }
}

#[cfg(test)]
mod session_guard_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_acquisition_closes_a_session_that_acquired_the_lock() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let id = format!("acquisition-cancel-{}", uuid::Uuid::new_v4());
        let original_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&pool)
            .await
            .unwrap();
        let reached = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let mut acquiring = Box::pin(ENTITY_LOCK_ACQUIRED.scope(
            (reached.clone(), resume),
            SessionEntityGuard::acquire(&pool, &slots, &id),
        ));
        tokio::select! {
            _ = reached.notified() => {},
            _ = &mut acquiring => panic!("acquisition escaped the cancellation point"),
        }
        drop(acquiring);
        let mut retry = tokio::time::timeout(
            Duration::from_secs(5),
            SessionEntityGuard::acquire(&pool, &slots, &id),
        )
        .await
        .expect("cancelled acquisition must recover pool capacity")
        .unwrap();
        let retry_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut **retry.conn.as_mut().unwrap())
            .await
            .unwrap();
        assert_ne!(
            retry_pid, original_pid,
            "an uncertain acquisition must close its session"
        );
        retry.release().await;
    }

    #[tokio::test]
    async fn cancelled_release_does_not_return_a_locked_session_to_the_pool() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let id = format!("release-cancel-{}", uuid::Uuid::new_v4());
        let mut guard = SessionEntityGuard::acquire(&pool, &slots, &id)
            .await
            .unwrap();
        let original_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut **guard.conn.as_mut().unwrap())
            .await
            .unwrap();
        let reached = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let mut releasing = Box::pin(ENTITY_UNLOCKING.scope(
            (reached.clone(), resume),
            async move {
                guard.release().await;
            },
        ));
        tokio::select! {
            _ = reached.notified() => {},
            _ = &mut releasing => panic!("release escaped the cancellation point"),
        }
        drop(releasing);
        let mut retry = tokio::time::timeout(
            Duration::from_secs(5),
            SessionEntityGuard::acquire(&pool, &slots, &id),
        )
        .await
        .expect("cancelled release must recover pool capacity")
        .unwrap();
        let retry_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut **retry.conn.as_mut().unwrap())
            .await
            .unwrap();
        assert_ne!(
            retry_pid, original_pid,
            "the held session must be closed instead of pooled"
        );
        retry.release().await;
    }
    #[tokio::test]
    async fn session_budget_waiters_leave_pool_capacity_for_other_queries() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let a = format!("budget-a-{}", uuid::Uuid::new_v4());
        let b = format!("budget-b-{}", uuid::Uuid::new_v4());
        let mut first = SessionEntityGuard::acquire(&pool, &slots, &a)
            .await
            .unwrap();
        let waiting = SessionEntityGuard::acquire(&pool, &slots, &b);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("a second session owner must wait for the permit"),
            probes = tokio::time::timeout(Duration::from_secs(5), async {
                let a = pool.acquire().await.unwrap();
                let b = pool.acquire().await.unwrap();
                let mut c = pool.acquire().await.unwrap();
                let answer: i32 = sqlx::query_scalar("SELECT 7").fetch_one(&mut *c).await.unwrap();
                assert_eq!(answer, 7);
                (a, b, c)
            }) => { drop(probes.expect("a permit waiter must not check out a pool connection")); },
        }
        first.release().await;
        let mut next = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("unlock must release the session permit")
            .unwrap();
        next.release().await;
    }

    #[tokio::test]
    async fn a_busy_entity_returns_its_session_permit_before_retrying() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            return;
        };
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let id = format!("busy-permit-{}", uuid::Uuid::new_v4());
        let key = format!("worlds-partial-entity:{id}");
        let mut blocker = pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
            .bind(&key)
            .execute(&mut *blocker)
            .await
            .unwrap();
        let busy = Arc::new(tokio::sync::Notify::new());
        let (guard, ()) = tokio::join!(
            ENTITY_LOCK_BUSY.scope(
                busy.clone(),
                SessionEntityGuard::acquire(&pool, &slots, &id)
            ),
            async {
                busy.notified().await;
                let permit =
                    tokio::time::timeout(Duration::from_secs(5), slots.clone().acquire_owned())
                        .await
                        .expect("a failed entity attempt must return its permit")
                        .unwrap();
                let conn = tokio::time::timeout(Duration::from_secs(5), pool.acquire())
                    .await
                    .expect("a failed entity attempt must return its checkout")
                    .unwrap();
                drop(conn);
                sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
                    .bind(&key)
                    .execute(&mut *blocker)
                    .await
                    .unwrap();
                drop(permit);
            },
        );
        let mut guard = guard.unwrap();
        guard.release().await;
    }
}
