//! The MLS delivery service (`/mls/*`, every route signed by the caller's
//! wallet): key packages are published and claimed once each, groups carry
//! only routing metadata and an authorization roster, commits advance the
//! epoch one at a time on the group's epoch-author catalyst, and application
//! ciphertexts are appended to a group's history. Commit, welcome and
//! ciphertext bytes live in the ONE blob store under their CID; the wire
//! still names them by sha256 (`commit_hash`, `ciphertext_hash`).
//!
//! A community-scoped group can only be created with the platform service
//! token (a wallet signature proves no community membership).
//!
//! The service is social's (private messaging; the `social.mls_*` tables),
//! so it stays here when the gatekeeper it shipped in moved to
//! `comms::gatekeeper`, and it owns its state ([`MessagingState`]): the ONE
//! pool, the ONE blob store, the EIP-1654 validator, the platform service
//! token and this catalyst's federation identity (the epoch author). From
//! the gatekeeper it takes the route contract only: `ApiError` and its
//! `forbidden`, `service_unavailable` and `unauthorized` constructors; the
//! caller is the wallet signer the social verifier accepts, never a scene
//! signer.
//! [`router`] keeps the body limit, NUL guard and CORS. `serve` merges
//! it into the `/comms-gatekeeper` nest, so the routes answer exactly as
//! when they were part of that router.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::shared::routing::{erase, get, post};
use crate::storage::gc;
use axum::body::Bytes;
use axum::extract::{Extension, OriginalUri, Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::Engine;
use chrono::NaiveDateTime;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};

use crate::Address;
use crate::auth::eip1654::Eip1654Validator;
use crate::auth::request::{RequestAuthError, RequestParts};
use crate::comms::gatekeeper::errors::{ApiError, forbidden, service_unavailable, unauthorized};
use crate::mls;
use crate::shared::fleet_limit::{FleetLimiter, FleetReceipt};
use crate::shared::now_utc;
use crate::shared::signed_fetch::SignedPath;

/// The settings `serve` resolves from `Config`.
#[derive(Clone, Default)]
pub struct Settings {
    /// `FED_PEER_ID`: this catalyst's federation identity, the epoch author
    /// of the MLS groups created here; unset falls back to the id
    /// `social.fed_instance_identity` minted at schema apply.
    pub fed_peer_id: Option<String>,
    /// `COMMS_GATEKEEPER_AUTH_TOKEN`: the platform service token, the only
    /// proof of community membership a community-scoped group accepts.
    pub gatekeeper_auth_token: Option<String>,
}

/// Masks the service token.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("fed_peer_id", &self.fed_peer_id)
            .field(
                "gatekeeper_auth_token",
                &self.gatekeeper_auth_token.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

/// What the MLS routes read.
pub struct MessagingState {
    pub pool: PgPool,
    /// The ONE blob store: commit, welcome and ciphertext bytes under their
    /// CID.
    pub storage: Arc<crate::storage::Storage>,
    /// Contract-wallet (EIP-1654) signature check for signed-fetch chains;
    /// `None` refuses such chains.
    pub eip1654: Option<Arc<dyn Eip1654Validator>>,
    pub settings: Settings,
    /// `FED_PEER_ID`, else the persisted instance id, read once.
    peer_id: tokio::sync::OnceCell<String>,
}

pub type SharedState = Arc<MessagingState>;

impl MessagingState {
    pub fn new(
        pool: PgPool,
        storage: Arc<crate::storage::Storage>,
        eip1654: Option<Arc<dyn Eip1654Validator>>,
        settings: Settings,
    ) -> Self {
        Self {
            pool,
            storage,
            eip1654,
            settings,
            peer_id: tokio::sync::OnceCell::new(),
        }
    }

    /// This catalyst's federation identity (the MLS epoch author).
    pub async fn peer_id(&self) -> Result<String, sqlx::Error> {
        self.peer_id
            .get_or_try_init(|| async {
                match self.settings.fed_peer_id.clone() {
                    Some(id) => Ok(id),
                    None => {
                        sqlx::query_scalar("SELECT peer_id FROM social.fed_instance_identity")
                            .fetch_one(&self.pool)
                            .await
                    }
                }
            })
            .await
            .cloned()
    }
}

/// MLS routes with the body limit, NUL guard and CORS. Signatures and
/// community-scoped service credentials are enforced by their handlers.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/mls/key-packages", post(publish_key_packages))
        .route("/mls/key-packages/{owner}", get(claim_key_package))
        .route("/mls/key-packages/{owner}/count", get(key_package_count))
        .route("/mls/groups", post(create_group))
        .route(
            "/mls/groups/{group_id}/commits",
            get(fetch_commits).post(erase(submit_commit)),
        )
        .route(
            "/mls/groups/{group_id}/messages",
            get(fetch_history).post(erase(send_message)),
        )
        .route("/mls/blobs/{hash}", get(fetch_blob))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024))
        .layer(axum::middleware::from_fn(
            crate::shared::nul_guard::nul_guard_middleware,
        ))
        .layer(axum::middleware::from_fn(
            crate::shared::cors::cors_middleware,
        ))
        .with_state(state)
}

const MAX_OPAQUE_BYTES: usize = 256 * 1024;
const MAX_KEY_PACKAGES: usize = 100;
const MAX_COMMITS_PAGE: i64 = 500;
/// Blob bytes (in KiB) a signer may store through group creates, commits and
/// messages: 16 MiB per hour, one budget for the node.
static BLOB_BUDGET: LazyLock<FleetLimiter> = LazyLock::new(|| {
    FleetLimiter::new("social.mls_blob_kib", 16 * 1024, Duration::from_secs(3600))
});

/// Spends the signer's blob budget for `bytes` before anything is stored;
/// the receipt can refund that spend when the write does not land.
async fn spend_blob_budget(
    pool: &PgPool,
    signer: &str,
    bytes: usize,
) -> Result<FleetReceipt<'static>, ApiError> {
    let kib = u32::try_from(bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    BLOB_BUDGET.reserve(pool, signer, kib).await.map_err(|_| {
        ApiError::labeled(
            429,
            "rate limit exceeded",
            "message store budget exhausted for this wallet; retry later",
        )
    })
}

fn opaque(bytes: Vec<u8>, what: &str) -> Result<Vec<u8>, ApiError> {
    if bytes.is_empty() || bytes.len() > MAX_OPAQUE_BYTES {
        return Err(ApiError::bad_request(format!("{what} length out of range")));
    }
    Ok(bytes)
}

/// A current roster member of group `$g`; in a community-bound group also a
/// member of the community who is not banned from it, and in a `dm` one
/// whom the other party has not blocked (nor blocked them).
macro_rules! member_exists {
    ($g:literal, $m:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM social.mls_group_members gm \
             JOIN social.mls_groups gg ON gg.group_id = gm.group_id \
             WHERE gm.group_id = ",
            $g,
            " AND gm.member = ",
            $m,
            " AND gm.removed_epoch IS NULL \
               AND (gg.community_id IS NULL OR (\
                 EXISTS (SELECT 1 FROM social.community_members cm \
                         WHERE cm.community_id = gg.community_id AND cm.member_address = ",
            $m,
            ") \
                 AND NOT EXISTS (SELECT 1 FROM social.community_bans cb \
                         WHERE cb.community_id = gg.community_id AND cb.banned_address = ",
            $m,
            " AND cb.active))) \
               AND (gg.group_kind <> 'dm' OR NOT EXISTS (\
                 SELECT 1 FROM social.mls_group_members o JOIN social.blocks b \
                   ON (b.blocker_address = ",
            $m,
            " AND b.blocked_address = o.member) \
                   OR (b.blocker_address = o.member AND b.blocked_address = ",
            $m,
            ") \
                 WHERE o.group_id = gm.group_id AND o.member <> ",
            $m,
            ")))"
        )
    };
}
const MEMBER_EXISTS: &str = member_exists!("$1", "$2");

/// Key-package claims per claimer (sized for opening a large channel) and,
/// per owner and (claimer, owner) pair for packages that could have committed.
/// One claimer cannot spend an owner's whole budget. Each is one budget for
/// the node.
static CLAIMS_BY_CLAIMER: LazyLock<FleetLimiter> = LazyLock::new(|| {
    FleetLimiter::new("social.mls_claims_claimer", 500, Duration::from_secs(3600))
});
static CLAIMS_OF_OWNER: LazyLock<FleetLimiter> =
    LazyLock::new(|| FleetLimiter::new("social.mls_claims_owner", 60, Duration::from_secs(3600)));
// Pair keys grow as claimers x owners. A larger map keeps more pairs exact.
static CLAIMS_OF_PAIR: LazyLock<FleetLimiter> = LazyLock::new(|| {
    FleetLimiter::new("social.mls_claims_pair", 10, Duration::from_secs(3600))
        .with_max_buckets(200_000)
});

fn claim_pair(claimer: &str, owner: &str) -> String {
    format!("{claimer}:{owner}")
}

struct ClaimBudget {
    owner: FleetReceipt<'static>,
    pair: FleetReceipt<'static>,
}

impl ClaimBudget {
    /// Spends both budgets on the claim's own connection, before its
    /// transaction: the claim waits for no second connection, and a rolled
    /// back claim keeps its charge until [`Self::refund`].
    async fn reserve(
        conn: &mut sqlx::PgConnection,
        claimer: &str,
        owner: &str,
    ) -> Result<Self, ApiError> {
        let owner_spend = CLAIMS_OF_OWNER
            .reserve_on(conn, owner, 1)
            .await
            .map_err(|_| claim_rate_limited())?;
        match CLAIMS_OF_PAIR
            .reserve_on(conn, &claim_pair(claimer, owner), 1)
            .await
        {
            Ok(pair) => Ok(Self {
                owner: owner_spend,
                pair,
            }),
            Err(_) => {
                owner_spend.refund_on(conn).await;
                Err(claim_rate_limited())
            }
        }
    }

    /// Gives both spends back on the claim's connection, once its
    /// transaction has ended.
    async fn refund(self, conn: &mut sqlx::PgConnection) {
        self.pair.refund_on(conn).await;
        self.owner.refund_on(conn).await;
    }

    /// Gives both spends back when the claim's connection may be lost: the
    /// process's own tier now, the shared one in a task on the pool.
    fn refund_in_background(self, pool: &PgPool) {
        self.pair.refund_in_background(pool);
        self.owner.refund_in_background(pool);
    }
}

/// Owners with a claim in flight on this node. One claim per owner runs at a
/// time through the database outcome. A concurrent claim for that owner is
/// refused at once instead of queueing on a pooled connection.
static CLAIMS_IN_FLIGHT: LazyLock<parking_lot::Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

struct ClaimSlot(String);

impl ClaimSlot {
    fn take(owner: &str) -> Option<Self> {
        let mut owners = CLAIMS_IN_FLIGHT.lock();
        owners
            .insert(owner.to_string())
            .then(|| Self(owner.to_string()))
    }
}

impl Drop for ClaimSlot {
    fn drop(&mut self) {
        let mut owners = CLAIMS_IN_FLIGHT.lock();
        owners.remove(&self.0);
    }
}

fn claim_rate_limited() -> ApiError {
    ApiError::labeled(
        429,
        "rate limit exceeded",
        "too many key package claims; retry later",
    )
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode_b64(value: &str, what: &str) -> Result<Vec<u8>, ApiError> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|_| ApiError::bad_request(format!("{what} is not valid base64")))
}

fn b64_field(v: &Value, key: &str) -> Result<Vec<u8>, ApiError> {
    let s = v
        .get(key)
        .and_then(|x| x.as_str())
        .ok_or_else(|| ApiError::bad_request(format!("missing base64 field `{key}`")))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|_| ApiError::bad_request(format!("field `{key}` is not valid base64")))?;
    if bytes.is_empty() || bytes.len() > MAX_OPAQUE_BYTES {
        return Err(ApiError::bad_request(format!(
            "field `{key}` length out of range"
        )));
    }
    Ok(bytes)
}

/// The wallet that signed the request, under the social verifier (current
/// payload only; a scene-signed request is refused); see [`auth_refusal`].
async fn auth(
    state: &MessagingState,
    headers: &HeaderMap,
    method: &str,
    path: &SignedPath,
) -> Result<String, ApiError> {
    let parts = RequestParts::from_headers(method, path.clone(), headers);
    crate::request_auth::require(
        &parts,
        &crate::request_auth::options(state.eip1654.as_ref()),
    )
    .await
    .map(|verified| Address::from_verified(&verified).into_string())
    .map_err(auth_refusal)
}

/// The answer to a refused signed request: the verifier's 400 or 401 with
/// its message, logged at debug; a contract-wallet check that could not run is
/// 503 with a fixed message, its detail kept in the log; one the client
/// source's budget refused is 429.
fn auth_refusal(e: RequestAuthError) -> ApiError {
    match e.status() {
        400 => {
            tracing::debug!(error = %e, "signed-fetch rejected");
            ApiError::bad_request(e.to_string())
        }
        429 => ApiError::http(429, e.to_string()),
        503 => {
            tracing::warn!(error = %e, "signed-fetch validation unavailable");
            service_unavailable("Signature validation unavailable")
        }
        _ => {
            tracing::debug!(error = %e, "signed-fetch rejected");
            unauthorized(format!("invalid identity: {e}"))
        }
    }
}

fn authorized_community_binding(
    state: &MessagingState,
    headers: &HeaderMap,
    requested: Option<&str>,
) -> Result<Option<uuid::Uuid>, ApiError> {
    let Some(requested) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let presented_service_token = crate::auth::admin_bearer::matches(
        state.settings.gatekeeper_auth_token.as_deref(),
        headers,
    );
    if !presented_service_token {
        return Err(forbidden(
            "a wallet signature cannot prove community membership; community-scoped groups may only be created with the platform service token",
        ));
    }
    uuid::Uuid::parse_str(requested)
        .map(Some)
        .map_err(|_| ApiError::bad_request("community_id must be a uuid"))
}

/// The blob budget a request spent, and whether any of its blobs was created.
struct BlobSpend {
    receipt: Option<FleetReceipt<'static>>,
    wrote: bool,
}

impl BlobSpend {
    /// Gives the budget back unless a blob was created: a write that loses
    /// its race after creating one keeps its budget spent. The shared part
    /// is refunded in a task: the request may still hold its transaction
    /// and the store lock here, its answer does not wait for the store, and
    /// a client that disconnects does not lose the refund.
    fn refund_unwritten(&mut self, pool: &PgPool) {
        if !self.wrote
            && let Some(receipt) = self.receipt.take()
        {
            receipt.refund_in_background(pool);
        }
    }
}

/// Stores the bytes under their CID for a row the caller writes and commits
/// on `tx` (under the store lock's shared side, [`gc::store_for_row`]),
/// marking `spend` when this call created the blob. A failed store refunds
/// `spend` (unless an earlier blob was created), so a retry is not charged twice.
async fn store_blob(
    tx: &mut sqlx::PgConnection,
    state: &MessagingState,
    bytes: Vec<u8>,
    spend: &mut BlobSpend,
) -> Result<String, ApiError> {
    let stored = store_blob_bytes(tx, state, bytes, &mut spend.wrote).await;
    if stored.is_err() {
        spend.refund_unwritten(&state.pool);
    }
    stored
}

async fn store_blob_bytes(
    tx: &mut sqlx::PgConnection,
    state: &MessagingState,
    bytes: Vec<u8>,
    wrote: &mut bool,
) -> Result<String, ApiError> {
    let storage = &state.storage;
    let bytes = Bytes::from(bytes);
    let cid = {
        let body = bytes.clone();
        tokio::task::spawn_blocking(move || crate::auth::hash::hash_bytes_v1(&body))
            .await
            .map_err(|e| ApiError::internal(format!("mls blob hash task: {e}")))?
    };
    match gc::store_for_row(tx, storage, &cid, bytes).await {
        Ok(created) => *wrote |= created,
        Err(gc::GcError::LockTimeout) => {
            return Err(service_unavailable(
                "The message store is being collected; retry shortly",
            ));
        }
        Err(e) => {
            tracing::error!(error = %e, "mls blob store failed");
            return Err(service_unavailable("The message store is unavailable"));
        }
    }
    Ok(cid)
}

async fn load_blob(state: &MessagingState, cid: &str) -> Result<Bytes, ApiError> {
    match state.storage.retrieve(cid).await {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => {
            tracing::error!(cid, "an mls row names a blob the store does not hold");
            Err(service_unavailable("The message store is unavailable"))
        }
        Err(e) => {
            tracing::error!(error = %e, "mls blob read failed");
            Err(service_unavailable("The message store is unavailable"))
        }
    }
}

pub async fn publish_key_packages(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let signer = auth(
        &state,
        &headers,
        "post",
        &SignedPath::at(&uri, "/mls/key-packages"),
    )
    .await?;
    let payload: Value =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let arr = payload
        .get("key_packages")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ApiError::bad_request("missing `key_packages` array"))?;
    if arr.is_empty() || arr.len() > MAX_KEY_PACKAGES {
        return Err(ApiError::bad_request(
            "`key_packages` must contain 1..=100 entries",
        ));
    }
    let mut refs: Vec<String> = Vec::new();
    let mut ciphersuites: Vec<i32> = Vec::new();
    let mut packages: Vec<Vec<u8>> = Vec::new();
    for entry in arr {
        let s = entry.as_str().ok_or_else(|| {
            ApiError::bad_request("`key_packages` entries must be base64 strings")
        })?;
        let bytes = decode_b64(s, "key package")?;
        if bytes.is_empty() || bytes.len() > MAX_OPAQUE_BYTES {
            return Err(ApiError::bad_request("key package length out of range"));
        }
        let parsed =
            mls::parse_key_package(&bytes).map_err(|e| ApiError::bad_request(e.to_string()))?;
        let cred = String::from_utf8_lossy(&parsed.credential_identity)
            .trim()
            .to_lowercase();
        if cred != signer && cred != signer.trim_start_matches("0x") {
            return Err(forbidden(
                "key package credential identity does not match the authenticated wallet",
            ));
        }
        refs.push(parsed.ref_hash);
        ciphersuites.push(parsed.ciphersuite_id as i32);
        packages.push(bytes);
    }
    sqlx::query(
        "INSERT INTO social.mls_key_packages (owner, ref_hash, ciphersuite, key_package, created_at) \
         SELECT $1, k.ref_hash, k.ciphersuite, k.key_package, $5 \
         FROM unnest($2::text[], $3::int4[], $4::bytea[]) AS k(ref_hash, ciphersuite, key_package) \
         ON CONFLICT (ref_hash) DO NOTHING",
    )
    .bind(&signer)
    .bind(&refs)
    .bind(&ciphersuites)
    .bind(&packages)
    .bind(now_utc())
    .execute(&state.pool)
    .await?;
    Ok(Json(json!({ "published": refs.len(), "refs": refs })))
}

/// `GET /mls/key-packages/{owner}` consumes the package it returns: a
/// social write behind the social switch.
pub async fn claim_key_package(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    switch: Option<Extension<crate::comms::writes::Switch>>,
    Path(owner): Path<String>,
) -> Result<Response, ApiError> {
    let owner = owner.to_lowercase();
    if !crate::auth::is_eth_address(&owner) {
        return Err(ApiError::bad_request("owner must be an eth address"));
    }
    let claimer = auth(
        &state,
        &headers,
        "get",
        &SignedPath::at(&uri, format!("/mls/key-packages/{owner}")),
    )
    .await?;
    if !crate::comms::writes::side_writes_on(switch) {
        return Ok(crate::writes::disabled_response());
    }
    if !CLAIMS_BY_CLAIMER.allow(&state.pool, &claimer).await {
        return Err(claim_rate_limited());
    }
    let row = claim_from_stock(
        &state.pool,
        claimer,
        owner.clone(),
        #[cfg(test)]
        None,
    )
    .await?;
    match row {
        Some((ref_hash, kp, cs)) => Ok(Json(
            json!({ "owner": owner, "ref": ref_hash, "ciphersuite": cs, "key_package": b64(&kp) }),
        )
        .into_response()),
        None => Err(ApiError::labeled(
            404,
            "no key package available",
            format!("no key package available for {owner}"),
        )),
    }
}

type ClaimedPackage = (String, Vec<u8>, i32);

/// A PostgreSQL rejection of COMMIT that proves the transaction aborted.
/// Transport failures and unknown-outcome SQLSTATEs keep both charges.
fn definite_commit_rollback(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|db| db.code())
        .is_some_and(|code| {
            code.starts_with("23") || matches!(code.as_ref(), "40001" | "40P01" | "P0001")
        })
}

#[cfg(test)]
enum ClaimProbe {
    BeforeTask(ClaimPause),
    AfterCommit(ClaimPause),
    LoseCommitReply,
}

#[cfg(test)]
struct ClaimPause {
    reached: tokio::sync::oneshot::Sender<()>,
    resume: tokio::sync::oneshot::Receiver<()>,
}

#[cfg(test)]
impl ClaimPause {
    async fn wait(self) {
        let _ = self.reached.send(());
        let _ = self.resume.await;
    }
}

async fn claim_from_stock(
    pool: &PgPool,
    claimer: String,
    owner: String,
    #[cfg(test)] mut probe: Option<ClaimProbe>,
) -> Result<Option<ClaimedPackage>, ApiError> {
    let slot = ClaimSlot::take(&owner).ok_or_else(claim_rate_limited)?;
    // Keep the immediate refusal even when the pool is busy. The task
    // still reserves both budgets after checkout, on the connection it
    // checked out, because overflow is shared.
    if CLAIMS_OF_OWNER.is_rate_limited(&owner)
        || CLAIMS_OF_PAIR.is_rate_limited(&claim_pair(&claimer, &owner))
    {
        return Err(claim_rate_limited());
    }
    let mut conn = pool.acquire().await?;
    #[cfg(test)]
    if let Some(ClaimProbe::BeforeTask(pause)) =
        probe.take_if(|p| matches!(p, ClaimProbe::BeforeTask(_)))
    {
        pause.wait().await;
    }

    // The checked-out connection bounds the number of tasks. A cancelled
    // HTTP request drops only the join handle, so the task still owns the
    // slot and reservations until the database operation finishes.
    let pool = pool.clone();
    crate::shared::task::spawn_with(async move {
        let _slot = slot;
        let charge = ClaimBudget::reserve(&mut conn, &claimer, &owner).await?;
        let mut tx = match conn.begin().await {
            Ok(tx) => tx,
            Err(error) => {
                charge.refund_in_background(&pool);
                return Err(error.into());
            }
        };
        // A block either way answers as an empty stock.
        let row = sqlx::query_as(
            "UPDATE social.mls_key_packages SET consumed_at = $2 \
             WHERE id = ( \
                SELECT id FROM social.mls_key_packages \
                WHERE owner = $1 AND consumed_at IS NULL \
                  AND NOT EXISTS (SELECT 1 FROM social.blocks \
                         WHERE (blocker_address = $1 AND blocked_address = $3) \
                            OR (blocker_address = $3 AND blocked_address = $1)) \
                ORDER BY created_at ASC LIMIT 1 FOR UPDATE SKIP LOCKED \
             ) RETURNING ref_hash, key_package, ciphersuite",
        )
        .bind(&owner)
        .bind(now_utc())
        .bind(&claimer)
        .fetch_optional(&mut *tx)
        .await;
        let package = match row {
            Ok(Some(row)) => row,
            Ok(None) => {
                let ended = tx.rollback().await;
                charge.refund(&mut conn).await;
                ended?;
                return Ok(None);
            }
            Err(error) => {
                // No COMMIT was sent. Even if the connection disappeared,
                // the explicit transaction cannot consume the package. The
                // connection may be lost, so the refund runs in a task on the
                // pool; this task does not wait for it.
                let _ = tx.rollback().await;
                charge.refund_in_background(&pool);
                return Err(error.into());
            }
        };
        let committed = tx.commit().await;
        #[cfg(test)]
        let committed = match (committed, probe) {
            (Ok(()), Some(ClaimProbe::AfterCommit(pause))) => {
                pause.wait().await;
                Ok(())
            }
            // The package really committed. Simulate losing only the
            // acknowledgement before the worker classifies the outcome.
            (Ok(()), Some(ClaimProbe::LoseCommitReply)) => {
                Err(sqlx::Error::Io(std::io::ErrorKind::ConnectionReset.into()))
            }
            (result, _) => result,
        };
        if let Err(error) = committed {
            if definite_commit_rollback(&error) {
                charge.refund(&mut conn).await;
            }
            return Err(error.into());
        }
        Ok(Some(package))
    })
    .await
    .map_err(|error| {
        tracing::error!(%error, "mls key package claim task failed");
        ApiError::internal("Internal Server Error")
    })?
}

pub async fn key_package_count(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(owner): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let owner = owner.to_lowercase();
    if !crate::auth::is_eth_address(&owner) {
        return Err(ApiError::bad_request("owner must be an eth address"));
    }
    let caller = auth(
        &state,
        &headers,
        "get",
        &SignedPath::at(&uri, format!("/mls/key-packages/{owner}/count")),
    )
    .await?;
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM social.mls_key_packages WHERE owner = $1 AND consumed_at IS NULL \
           AND NOT EXISTS (SELECT 1 FROM social.blocks \
                 WHERE (blocker_address = $1 AND blocked_address = $2) \
                    OR (blocker_address = $2 AND blocked_address = $1))",
    )
    .bind(&owner)
    .bind(&caller)
    .fetch_one(&state.pool)
    .await?;
    Ok(Json(json!({ "owner": owner, "available": n })))
}

#[derive(Debug, Deserialize)]
pub struct CreateGroupBody {
    pub group_id: String,
    pub group_kind: String,
    #[serde(default)]
    pub community_id: Option<String>,
    pub initial_members: Vec<String>,
    #[serde(default)]
    pub initial_commit: Option<String>,
    #[serde(default)]
    pub welcome: Option<String>,
}

pub async fn create_group(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let creator = auth(
        &state,
        &headers,
        "post",
        &SignedPath::at(&uri, "/mls/groups"),
    )
    .await?;
    let b: CreateGroupBody =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let group_id = b.group_id.to_lowercase();
    if group_id.is_empty() || hex::decode(&group_id).is_err() {
        return Err(ApiError::bad_request("group_id must be hex"));
    }
    if b.group_kind != "dm" && b.group_kind != "channel" {
        return Err(ApiError::bad_request(
            "group_kind must be 'dm' or 'channel'",
        ));
    }
    let members: Vec<String> = b.initial_members.iter().map(|m| m.to_lowercase()).collect();
    if members.iter().any(|m| !crate::auth::is_eth_address(m)) {
        return Err(ApiError::bad_request(
            "initial_members must be eth addresses",
        ));
    }
    if !members.contains(&creator) {
        return Err(forbidden("creator must be among initial_members"));
    }
    if b.group_kind == "dm" && members.len() != 2 {
        return Err(ApiError::bad_request(
            "a 'dm' group must have exactly two members",
        ));
    }
    let community_id = authorized_community_binding(&state, &headers, b.community_id.as_deref())?;
    let epoch_author = state.peer_id().await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM social.mls_groups WHERE group_id = $1)")
            .bind(&group_id)
            .fetch_one(&state.pool)
            .await?;
    if exists {
        return Err(ApiError::http(409, "group already exists"));
    }
    let mut spend = BlobSpend {
        receipt: None,
        wrote: false,
    };
    // The budget is spent before the transaction opens, so the spend never
    // waits for a second connection while this request holds one.
    let initial = match &b.initial_commit {
        Some(c) => {
            let commit_bytes = opaque(decode_b64(c, "initial_commit")?, "initial_commit")?;
            let routing = mls::parse_commit_routing(&commit_bytes)
                .map_err(|e| ApiError::bad_request(e.to_string()))?;
            check_commit_routing(&routing, &group_id, 0)?;
            let welcome_bytes = b
                .welcome
                .as_deref()
                .map(|w| decode_b64(w, "welcome").and_then(|w| opaque(w, "welcome")))
                .transpose()?;
            spend.receipt = Some(
                spend_blob_budget(
                    &state.pool,
                    &creator,
                    commit_bytes.len() + welcome_bytes.as_ref().map_or(0, Vec::len),
                )
                .await?,
            );
            Some((commit_bytes, welcome_bytes))
        }
        None => None,
    };
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => {
            spend.refund_unwritten(&state.pool);
            return Err(error.into());
        }
    };
    let initial = match initial {
        Some((commit_bytes, welcome_bytes)) => {
            let commit_hash = mls::content_hash(&commit_bytes);
            let commit_cid = store_blob(&mut tx, &state, commit_bytes, &mut spend).await?;
            let welcome_cid = match welcome_bytes {
                Some(w) => Some(store_blob(&mut tx, &state, w, &mut spend).await?),
                None => None,
            };
            Some((commit_cid, welcome_cid, commit_hash))
        }
        None => None,
    };
    let (commit_cid, welcome_cid, commit_hash) = match initial {
        Some((c, w, h)) => (Some(c), w, Some(h)),
        None => (None, None, None),
    };
    let now = now_utc();
    let created: bool = sqlx::query_scalar(
        "WITH g AS ( \
            INSERT INTO social.mls_groups \
                (group_id, creator, group_kind, community_id, epoch_author, current_epoch, last_commit_hash, ciphersuite, created_at, updated_at) \
            VALUES ($1, $2, $3, $4, $5, CASE WHEN $8::text IS NULL THEN 0 ELSE 1 END, $10, $6, $12, $12) ON CONFLICT (group_id) DO NOTHING \
            RETURNING group_id \
         ), m AS ( \
            INSERT INTO social.mls_group_members (group_id, member, added_epoch) \
            SELECT g.group_id, x.member, 0 FROM g, unnest($7::text[]) AS x(member) \
            ON CONFLICT DO NOTHING \
         ), c AS ( \
            INSERT INTO social.mls_commits \
                (group_id, epoch, commit_cid, welcome_cid, committer, commit_hash, signed_at, received_at) \
            SELECT g.group_id, 1, $8, $9, $2, $10, $11, $12 FROM g WHERE $8::text IS NOT NULL \
            ON CONFLICT DO NOTHING \
         ) \
         SELECT EXISTS (SELECT 1 FROM g)",
    )
    .bind(&group_id)
    .bind(&creator)
    .bind(&b.group_kind)
    .bind(community_id)
    .bind(&epoch_author)
    .bind(mls::PINNED_CIPHERSUITE_ID as i32)
    .bind(&members)
    .bind(&commit_cid)
    .bind(&welcome_cid)
    .bind(&commit_hash)
    .bind(chrono::Utc::now().timestamp())
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if !created {
        spend.refund_unwritten(&state.pool);
        return Err(ApiError::http(409, "group already exists"));
    }
    // An initial commit moves the group from epoch 0 to 1.
    Ok(Json(json!({
        "group_id": group_id,
        "group_kind": b.group_kind,
        "epoch_author": epoch_author,
        "current_epoch": i64::from(commit_cid.is_some()),
        "ciphersuite": mls::PINNED_CIPHERSUITE_ID,
        "members": members,
    })))
}

#[derive(Debug, Deserialize)]
pub struct CommitBody {
    pub epoch: i64,
    pub commit: String,
    #[serde(default)]
    pub welcome: Option<String>,
    #[serde(default)]
    pub added_members: Vec<String>,
    #[serde(default)]
    pub removed_members: Vec<String>,
}

/// Advances the epoch by exactly one, on the group's epoch-author catalyst
/// only, for a current member; the guard re-reads the group row under
/// `FOR UPDATE` so two concurrent commits cannot both land.
pub async fn submit_commit(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(group_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let group_id = group_id.to_lowercase();
    let signer = auth(
        &state,
        &headers,
        "post",
        &SignedPath::at(&uri, format!("/mls/groups/{group_id}/commits")),
    )
    .await?;
    let b: CommitBody =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let (epoch_author, current_epoch, is_member, group_kind, community_id, creator): (
        String,
        i64,
        bool,
        String,
        Option<uuid::Uuid>,
        String,
    ) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT g.epoch_author, g.current_epoch, {MEMBER_EXISTS}, g.group_kind, g.community_id, g.creator \
         FROM social.mls_groups g WHERE g.group_id = $1"
    )))
    .bind(&group_id)
    .bind(&signer)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("group not found"))?;
    if !is_member {
        return Err(forbidden("only group members may submit commits"));
    }
    if epoch_author != state.peer_id().await? {
        return Err(ApiError::labeled(
            409,
            "wrong epoch author",
            format!(
                "submit epoch-advancing commits to the group's epoch-author catalyst ({epoch_author})"
            ),
        ));
    }
    if b.epoch != current_epoch + 1 {
        return Err(ApiError::labeled(
            409,
            "epoch conflict",
            format!(
                "commit epoch must be current_epoch + 1 (current_epoch={current_epoch}, submitted_epoch={})",
                b.epoch
            ),
        ));
    }
    let commit_bytes = decode_b64(&b.commit, "commit")?;
    if commit_bytes.len() > MAX_OPAQUE_BYTES {
        return Err(ApiError::bad_request("commit too large"));
    }
    let routing = mls::parse_commit_routing(&commit_bytes)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    check_commit_routing(&routing, &group_id, current_epoch)?;
    let welcome_bytes = b
        .welcome
        .as_deref()
        .map(|w| decode_b64(w, "welcome").and_then(|w| opaque(w, "welcome")))
        .transpose()?;
    let mut added: Vec<String> = b
        .added_members
        .iter()
        .map(|m| m.to_lowercase())
        .filter(|m| crate::auth::is_eth_address(m))
        .collect();
    added.sort();
    added.dedup();
    let mut removed: Vec<String> = b.removed_members.iter().map(|m| m.to_lowercase()).collect();
    removed.sort();
    removed.dedup();
    let group = GroupShape {
        id: &group_id,
        kind: &group_kind,
        community: community_id,
        creator: &creator,
    };
    check_roster_change(&state.pool, &group, &signer, &added, &removed).await?;
    let mut spend = BlobSpend {
        receipt: Some(
            spend_blob_budget(
                &state.pool,
                &signer,
                commit_bytes.len() + welcome_bytes.as_ref().map_or(0, Vec::len),
            )
            .await?,
        ),
        wrote: false,
    };
    let commit_hash = mls::content_hash(&commit_bytes);
    let mut tx = state.pool.begin().await?;
    let commit_cid = store_blob(&mut tx, &state, commit_bytes, &mut spend).await?;
    let welcome_cid = match welcome_bytes {
        Some(w) => Some(store_blob(&mut tx, &state, w, &mut spend).await?),
        None => None,
    };
    let now = now_utc();
    let locked: i64 = sqlx::query_scalar(
        "WITH g AS ( \
            SELECT current_epoch FROM social.mls_groups WHERE group_id = $1 FOR UPDATE \
         ), ok AS ( \
            SELECT current_epoch FROM g WHERE current_epoch + 1 = $2 \
         ), c AS ( \
            INSERT INTO social.mls_commits \
                (group_id, epoch, commit_cid, welcome_cid, committer, commit_hash, signed_at, received_at) \
            SELECT $1, $2, $3, $4, $5, $6, $7, $10 FROM ok \
         ), u AS ( \
            UPDATE social.mls_groups SET current_epoch = $2, last_commit_hash = $6, updated_at = $10 \
            FROM ok WHERE social.mls_groups.group_id = $1 \
         ), a AS ( \
            INSERT INTO social.mls_group_members (group_id, member, added_epoch) \
            SELECT $1, x.member, $2 FROM ok, unnest($8::text[]) AS x(member) \
            ON CONFLICT (group_id, member) DO UPDATE SET removed_epoch = NULL, added_epoch = EXCLUDED.added_epoch \
         ), r AS ( \
            UPDATE social.mls_group_members SET removed_epoch = $2 \
            FROM ok WHERE group_id = $1 AND member = ANY($9::text[]) AND removed_epoch IS NULL \
         ) \
         SELECT current_epoch FROM g",
    )
    .bind(&group_id)
    .bind(b.epoch)
    .bind(&commit_cid)
    .bind(&welcome_cid)
    .bind(&signer)
    .bind(&commit_hash)
    .bind(chrono::Utc::now().timestamp())
    .bind(&added)
    .bind(&removed)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if b.epoch != locked + 1 {
        spend.refund_unwritten(&state.pool);
        return Err(ApiError::http(409, "epoch advanced concurrently; retry"));
    }
    Ok(Json(
        json!({ "group_id": group_id, "epoch": b.epoch, "commit_hash": commit_hash }),
    ))
}

/// A commit is sent in the epoch it advances from, to the group it names.
fn check_commit_routing(
    routing: &mls::MessageRouting,
    group_id: &str,
    epoch: i64,
) -> Result<(), ApiError> {
    if !routing.group_id_hex.eq_ignore_ascii_case(group_id)
        || i64::try_from(routing.epoch).ok() != Some(epoch)
    {
        return Err(ApiError::bad_request(format!(
            "commit routing does not match the group and epoch (expected epoch {epoch})"
        )));
    }
    Ok(())
}

struct GroupShape<'a> {
    id: &'a str,
    kind: &'a str,
    community: Option<uuid::Uuid>,
    creator: &'a str,
}

/// The commit itself may be encrypted, so the server cannot read its
/// proposals: these rules bind the delivery roster it enforces (who may fetch,
/// send and commit), not the MLS group state the members compute.
///
/// The roster a commit declares stays within the group's rules: a `dm` keeps
/// its original pair, a community-bound group admits only members who are
/// not banned, and others are removed only by the group's creator (or a
/// community owner or moderator); anyone may remove themselves, and a
/// wallet no longer entitled to a community-bound group may be removed by
/// any member.
async fn check_roster_change(
    pool: &PgPool,
    group: &GroupShape<'_>,
    signer: &str,
    added: &[String],
    removed: &[String],
) -> Result<(), ApiError> {
    if !added.is_empty() {
        let admitted: i64 = if group.kind == "dm" {
            sqlx::query_scalar(
                "SELECT count(DISTINCT member) FROM social.mls_group_members \
                 WHERE group_id = $1 AND member = ANY($2)",
            )
            .bind(group.id)
            .bind(added)
            .fetch_one(pool)
            .await?
        } else if let Some(community) = group.community {
            entitled_count(pool, community, added).await?
        } else {
            crate::casts::len_i64(added.len())
        };
        if admitted != crate::casts::len_i64(added.len()) {
            return Err(forbidden(if group.kind == "dm" {
                "a 'dm' group keeps its two members"
            } else {
                "only members of the community who are not banned may be added"
            }));
        }
    }
    let others: Vec<String> = removed.iter().filter(|m| *m != signer).cloned().collect();
    if others.is_empty() || (group.kind != "dm" && signer == group.creator) {
        return Ok(());
    }
    if group.kind != "dm"
        && let Some(community) = group.community
    {
        let manager: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM social.community_members \
             WHERE community_id = $1 AND member_address = $2 AND role IN ('owner', 'moderator', 'mod'))",
        )
        .bind(community)
        .bind(signer)
        .fetch_one(pool)
        .await?;
        if manager || entitled_count(pool, community, &others).await? == 0 {
            return Ok(());
        }
    }
    Err(forbidden(
        "only the group's creator or a community manager may remove other members",
    ))
}

/// How many of `wallets` are members of `community` and not banned from it.
async fn entitled_count(
    pool: &PgPool,
    community: uuid::Uuid,
    wallets: &[String],
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(DISTINCT cm.member_address) FROM social.community_members cm \
         WHERE cm.community_id = $1 AND cm.member_address = ANY($2) \
           AND NOT EXISTS (SELECT 1 FROM social.community_bans cb \
                 WHERE cb.community_id = cm.community_id AND cb.banned_address = cm.member_address AND cb.active)",
    )
    .bind(community)
    .bind(wallets)
    .fetch_one(pool)
    .await
}

#[derive(Debug, Deserialize)]
pub struct CommitsQuery {
    #[serde(default)]
    pub from: i64,
}

pub async fn fetch_commits(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(group_id): Path<String>,
    Query(q): Query<CommitsQuery>,
) -> Result<Json<Value>, ApiError> {
    let group_id = group_id.to_lowercase();
    let signer = auth(
        &state,
        &headers,
        "get",
        &SignedPath::at(&uri, format!("/mls/groups/{group_id}/commits")),
    )
    .await?;
    type Row = (
        bool,
        Option<i64>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i64>,
    );
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT m.ok, c.epoch, c.commit_cid, c.welcome_cid, c.commit_hash, c.signed_at \
         FROM (SELECT {MEMBER_EXISTS} AS ok) m \
         LEFT JOIN LATERAL ( \
            SELECT epoch, commit_cid, welcome_cid, commit_hash, signed_at \
            FROM social.mls_commits WHERE m.ok AND group_id = $1 AND epoch >= $3 \
            ORDER BY epoch ASC LIMIT $4 \
         ) c ON true ORDER BY c.epoch ASC"
    )))
    .bind(&group_id)
    .bind(&signer)
    .bind(q.from)
    .bind(MAX_COMMITS_PAGE)
    .fetch_all(&state.pool)
    .await?;
    if !rows.first().is_some_and(|row| row.0) {
        return Err(forbidden("only group members may fetch commits"));
    }
    let mut commits = Vec::with_capacity(rows.len());
    for (_, epoch, commit_cid, welcome_cid, hash, signed_at) in rows {
        let (Some(epoch), Some(commit_cid), Some(hash), Some(signed_at)) =
            (epoch, commit_cid, hash, signed_at)
        else {
            continue;
        };
        let commit = load_blob(&state, &commit_cid).await?;
        let welcome = match welcome_cid {
            Some(cid) => Some(b64(&load_blob(&state, &cid).await?)),
            None => None,
        };
        commits.push(json!({ "epoch": epoch, "commit": b64(&commit), "welcome": welcome, "commit_hash": hash, "signed_at": signed_at }));
    }
    Ok(Json(json!({ "group_id": group_id, "commits": commits })))
}

pub async fn send_message(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(group_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let group_id = group_id.to_lowercase();
    let signer = auth(
        &state,
        &headers,
        "post",
        &SignedPath::at(&uri, format!("/mls/groups/{group_id}/messages")),
    )
    .await?;
    let row: Option<(i64, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT g.current_epoch, {MEMBER_EXISTS} FROM social.mls_groups g WHERE g.group_id = $1"
    )))
    .bind(&group_id)
    .bind(&signer)
    .fetch_optional(&state.pool)
    .await?;
    let Some((current_epoch, is_member)) = row else {
        return Err(ApiError::not_found("group not found"));
    };
    if !is_member {
        return Err(forbidden("only group members may send messages"));
    }
    let payload: Value =
        serde_json::from_slice(&body).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let ciphertext = b64_field(&payload, "ciphertext")?;
    let routing = mls::parse_message_routing(&ciphertext)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if routing.group_id_hex.to_lowercase() != group_id {
        return Err(ApiError::bad_request(
            "ciphertext group_id does not match the URL group",
        ));
    }
    let message_epoch = i64::try_from(routing.epoch)
        .map_err(|_| ApiError::bad_request("message epoch is out of range"))?;
    if message_epoch > current_epoch {
        return Err(ApiError::labeled(
            409,
            "epoch ahead",
            format!(
                "message epoch is ahead of the group's current epoch; submit the commit first (current_epoch={current_epoch}, message_epoch={})",
                routing.epoch
            ),
        ));
    }
    let ciphertext_hash = mls::content_hash(&ciphertext);
    let now = chrono::Utc::now().timestamp();
    let signature_hash = mls::content_hash(
        format!("{group_id}:{}:{signer}:{ciphertext_hash}", routing.epoch).as_bytes(),
    );
    let mut spend = BlobSpend {
        receipt: Some(spend_blob_budget(&state.pool, &signer, ciphertext.len()).await?),
        wrote: false,
    };
    let mut tx = state.pool.begin().await?;
    let ciphertext_cid = store_blob(&mut tx, &state, ciphertext, &mut spend).await?;
    let inserted = sqlx::query(
        "INSERT INTO social.mls_message_refs \
            (signature_hash, group_id, author, epoch, ciphertext_hash, ciphertext_cid, signed_at, received_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (signature_hash) DO NOTHING",
    )
    .bind(&signature_hash)
    .bind(&group_id)
    .bind(&signer)
    .bind(message_epoch)
    .bind(&ciphertext_hash)
    .bind(&ciphertext_cid)
    .bind(now)
    .bind(now_utc())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if inserted == 0 {
        spend.refund_unwritten(&state.pool);
    }
    Ok(Json(json!({
        "group_id": group_id,
        "epoch": routing.epoch,
        "ciphertext_hash": ciphertext_hash,
        "signature_hash": signature_hash,
        "signed_at": now,
    })))
}

#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// The old `extract(epoch FROM received_at)::bigint < before` (whole seconds,
/// rounded) as a bound the history index can serve: `received_at <
/// before - 0.5 s`. `None` (no or an out-of-range `before`) is unbounded.
fn history_bound(before: Option<i64>) -> Option<NaiveDateTime> {
    let before = before?;
    let at = chrono::DateTime::from_timestamp(before, 0)?.naive_utc();
    at.checked_sub_signed(chrono::TimeDelta::milliseconds(500))
}

pub async fn fetch_history(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(group_id): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let group_id = group_id.to_lowercase();
    let signer = auth(
        &state,
        &headers,
        "get",
        &SignedPath::at(&uri, format!("/mls/groups/{group_id}/messages")),
    )
    .await?;
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    type Row = (
        bool,
        Option<String>,
        Option<String>,
        Option<i64>,
        Option<i64>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT m.ok, r.signature_hash, r.author, r.epoch, r.signed_at, r.ciphertext_cid \
         FROM (SELECT {MEMBER_EXISTS} AS ok) m \
         LEFT JOIN LATERAL ( \
            SELECT signature_hash, author, epoch, signed_at, received_at, ciphertext_cid \
            FROM social.mls_message_refs \
            WHERE m.ok AND group_id = $1 AND ($3::timestamp IS NULL OR received_at < $3) \
            ORDER BY received_at DESC LIMIT $4 \
         ) r ON true ORDER BY r.received_at DESC"
    )))
    .bind(&group_id)
    .bind(&signer)
    .bind(history_bound(q.before))
    .bind(limit)
    .fetch_all(&state.pool)
    .await?;
    if !rows.first().is_some_and(|row| row.0) {
        return Err(forbidden("only group members may fetch history"));
    }
    let mut messages = Vec::with_capacity(rows.len());
    for (_, sig, author, epoch, signed_at, cid) in rows {
        let (Some(sig), Some(author), Some(epoch), Some(signed_at), Some(cid)) =
            (sig, author, epoch, signed_at, cid)
        else {
            continue;
        };
        let ciphertext = load_blob(&state, &cid).await?;
        messages.push(json!({ "signature_hash": sig, "author": author, "epoch": epoch, "signed_at": signed_at, "ciphertext": b64(&ciphertext) }));
    }
    Ok(Json(json!({ "group_id": group_id, "messages": messages })))
}

pub async fn fetch_blob(
    State(state): State<SharedState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Path(hash): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let hash = hash.to_lowercase();
    let signer = auth(
        &state,
        &headers,
        "get",
        &SignedPath::at(&uri, format!("/mls/blobs/{hash}")),
    )
    .await?;
    let (allowed, cid): (bool, Option<String>) = sqlx::query_as(concat!(
        "SELECT EXISTS (SELECT 1 FROM social.mls_message_refs r \
                        WHERE r.ciphertext_hash = $1 AND ",
        member_exists!("r.group_id", "$2"),
        "), (SELECT ciphertext_cid FROM social.mls_message_refs WHERE ciphertext_hash = $1 LIMIT 1)",
    ))
    .bind(&hash)
    .bind(&signer)
    .fetch_one(&state.pool)
    .await?;
    if !allowed {
        return Err(forbidden("not authorized for this blob"));
    }
    match cid {
        Some(cid) => Ok(Json(
            json!({ "hash": hash, "ciphertext": b64(&load_blob(&state, &cid).await?) }),
        )),
        None => Err(ApiError::not_found("blob not found")),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use openmls::prelude::*;
    use openmls_basic_credential::SignatureKeyPair;
    use openmls_rust_crypto::OpenMlsRustCrypto;
    use tls_codec::Serialize as _;
    use tower::ServiceExt;

    use super::*;
    use crate::comms::gatekeeper::{self as gatekeeper, CommsState};
    use crate::comms::interfaces::test_support::{StubPolicy, StubScenes};
    use crate::http::Outbound;
    use crate::shared::test_keys::{address_of, random_key, signed};

    async fn claim_fixture(pool: &PgPool) -> (String, String) {
        let claimer = address_of(&random_key());
        let owner = address_of(&random_key());
        sqlx::query(
            "INSERT INTO social.mls_key_packages (owner, ref_hash, ciphersuite, key_package) \
             VALUES ($1, $1, 1, decode('01', 'hex'))",
        )
        .bind(&owner)
        .execute(pool)
        .await
        .unwrap();
        drop(CLAIMS_OF_OWNER.reserve(pool, &owner, 59).await.unwrap());
        drop(
            CLAIMS_OF_PAIR
                .reserve(pool, &claim_pair(&claimer, &owner), 9)
                .await
                .unwrap(),
        );
        (claimer, owner)
    }

    async fn assert_claim(pool: &PgPool, claimer: &str, owner: &str, available: i64, spent: bool) {
        let stock: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.mls_key_packages WHERE owner = $1 AND consumed_at IS NULL",
        )
        .bind(owner)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(stock, available);
        assert_eq!(CLAIMS_OF_OWNER.is_rate_limited(owner), spent);
        assert_eq!(
            CLAIMS_OF_PAIR.is_rate_limited(&claim_pair(claimer, owner)),
            spent
        );
    }

    #[tokio::test]
    async fn claim_cancellation_keeps_the_slot_only_while_the_database_task_owns_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("SKIP: MLS cancellation needs CATALYST_TEST_DATABASE_URL");
            return;
        };
        let (claimer, owner) = claim_fixture(&pool).await;
        for after_commit in [false, true] {
            let (reached, checkpoint) = tokio::sync::oneshot::channel();
            let (release, resume) = tokio::sync::oneshot::channel();
            let pause = ClaimPause { reached, resume };
            let probe = if after_commit {
                ClaimProbe::AfterCommit(pause)
            } else {
                ClaimProbe::BeforeTask(pause)
            };
            let request = tokio::spawn({
                let (pool, claimer, owner) = (pool.clone(), claimer.clone(), owner.clone());
                async move { claim_from_stock(&pool, claimer, owner, Some(probe)).await }
            });
            tokio::time::timeout(Duration::from_secs(5), checkpoint)
                .await
                .unwrap()
                .unwrap();
            assert!(ClaimSlot::take(&owner).is_none());
            request.abort();
            assert!(matches!(request.await, Err(error) if error.is_cancelled()));
            if after_commit {
                assert!(ClaimSlot::take(&owner).is_none());
                assert_claim(&pool, &claimer, &owner, 0, true).await;
                release.send(()).unwrap();
                tokio::time::timeout(Duration::from_secs(5), async {
                    while ClaimSlot::take(&owner).is_none() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
            } else {
                assert!(ClaimSlot::take(&owner).is_some());
                assert_claim(&pool, &claimer, &owner, 1, false).await;
            }
        }
    }

    #[tokio::test]
    async fn claim_refunds_empty_stock_and_definite_rollback_but_keeps_an_unknown_commit() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("SKIP: MLS commit outcomes need CATALYST_TEST_DATABASE_URL");
            return;
        };
        let (claimer, owner) = claim_fixture(&pool).await;
        sqlx::raw_sql(
            "CREATE FUNCTION social.test_reject_claim() RETURNS trigger LANGUAGE plpgsql AS $$
                 BEGIN
                     IF NEW.ciphersuite = 1 THEN
                         RAISE EXCEPTION 'forced constraint rejection' USING ERRCODE = '23514';
                     END IF;
                     RAISE EXCEPTION 'forced procedural rejection';
                 END;
             $$;
             CREATE CONSTRAINT TRIGGER test_reject_claim AFTER UPDATE
                 ON social.mls_key_packages DEFERRABLE INITIALLY DEFERRED
                 FOR EACH ROW WHEN (NEW.consumed_at IS NOT NULL)
                 EXECUTE FUNCTION social.test_reject_claim();",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(
            claim_from_stock(&pool, claimer.clone(), owner.clone(), None)
                .await
                .is_err()
        );
        assert_claim(&pool, &claimer, &owner, 1, false).await;

        sqlx::query("UPDATE social.mls_key_packages SET ciphersuite = 2 WHERE owner = $1")
            .bind(&owner)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            claim_from_stock(&pool, claimer.clone(), owner.clone(), None)
                .await
                .is_err()
        );
        assert_claim(&pool, &claimer, &owner, 1, false).await;

        sqlx::query("DROP TRIGGER test_reject_claim ON social.mls_key_packages")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            claim_from_stock(
                &pool,
                claimer.clone(),
                owner.clone(),
                Some(ClaimProbe::LoseCommitReply)
            )
            .await
            .is_err()
        );
        assert_claim(&pool, &claimer, &owner, 0, true).await;
        assert!(ClaimSlot::take(&owner).is_some());

        let (claimer, owner) = claim_fixture(&pool).await;
        sqlx::query("DELETE FROM social.mls_key_packages WHERE owner = $1")
            .bind(&owner)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            claim_from_stock(&pool, claimer.clone(), owner.clone(), None)
                .await
                .unwrap()
                .is_none()
        );
        assert_claim(&pool, &claimer, &owner, 0, false).await;
    }

    #[tokio::test]
    async fn losing_the_connection_during_update_refunds_the_claim() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            eprintln!("SKIP: MLS connection loss needs CATALYST_TEST_DATABASE_URL");
            return;
        };
        let (claimer, owner) = claim_fixture(&pool).await;
        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE social.mls_key_packages IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let claim = tokio::spawn({
            let (pool, claimer, owner) = (pool.clone(), claimer.clone(), owner.clone());
            async move { claim_from_stock(&pool, claimer, owner, None).await }
        });
        let backend = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting: Option<i32> = sqlx::query_scalar(
                    "SELECT pid FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock' \
                       AND query LIKE 'UPDATE social.mls_key_packages SET consumed_at%'",
                )
                .fetch_optional(&pool)
                .await
                .unwrap();
                if let Some(pid) = waiting {
                    break pid;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("claim reached UPDATE");
        let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 5000)")
            .bind(backend)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(terminated);
        assert_eq!(claim.await.unwrap().unwrap_err().code, 500);
        blocker.rollback().await.unwrap();
        assert_claim(&pool, &claimer, &owner, 1, false).await;
    }

    #[tokio::test]
    async fn an_exhausted_pair_is_refused_before_checkout_on_a_busy_pool() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            eprintln!("SKIP: MLS checkout refusal needs CATALYST_TEST_DATABASE_URL");
            return;
        };
        let (claimer, owner) = claim_fixture(&pool).await;
        assert!(
            CLAIMS_OF_PAIR
                .allow(&pool, &claim_pair(&claimer, &owner))
                .await
        );
        let held = pool.acquire().await.unwrap();
        let refusal = tokio::time::timeout(
            Duration::from_secs(1),
            claim_from_stock(&pool, claimer, owner.clone(), None),
        )
        .await
        .expect("refused without a connection")
        .unwrap_err();
        assert_eq!(refusal.code, 429);
        assert!(!CLAIMS_OF_OWNER.is_rate_limited(&owner));
        drop(held);
    }

    struct Member {
        key: String,
        address: String,
        provider: OpenMlsRustCrypto,
        signer: SignatureKeyPair,
        credential: CredentialWithKey,
    }

    fn member() -> Member {
        member_with(|address| address.as_bytes().to_vec())
    }

    fn member_with(identity: impl Fn(&str) -> Vec<u8>) -> Member {
        let key = random_key();
        let address = address_of(&key);
        let provider = OpenMlsRustCrypto::default();
        let signer = SignatureKeyPair::new(mls::PINNED_CIPHERSUITE.signature_algorithm()).unwrap();
        signer.store(provider.storage()).unwrap();
        let credential = CredentialWithKey {
            credential: BasicCredential::new(identity(&address)).into(),
            signature_key: signer.public().into(),
        };
        Member {
            key,
            address,
            provider,
            signer,
            credential,
        }
    }

    fn key_package(m: &Member) -> Vec<u8> {
        let bundle = KeyPackage::builder()
            .build(
                mls::PINNED_CIPHERSUITE,
                &m.provider,
                &m.signer,
                m.credential.clone(),
            )
            .unwrap();
        MlsMessageOut::from(bundle.key_package().clone())
            .tls_serialize_detached()
            .unwrap()
    }

    async fn app(peer: &str, pool: sqlx::PgPool, dir: &std::path::Path) -> axum::Router {
        app_with(peer, pool, dir, true).await
    }

    /// The gatekeeper router with these routes behind the social gate, as
    /// `serve` mounts them.
    async fn app_with(
        peer: &str,
        pool: sqlx::PgPool,
        dir: &std::path::Path,
        writes: bool,
    ) -> axum::Router {
        let storage = Arc::new(crate::storage::Storage::from_config(dir).await.unwrap());
        let messaging = Arc::new(MessagingState::new(
            pool.clone(),
            storage,
            None,
            Settings {
                fed_peer_id: Some(peer.to_string()),
                gatekeeper_auth_token: Some("svc".into()),
            },
        ));
        let comms = Arc::new(CommsState::new(
            pool,
            Outbound::for_tests(),
            gatekeeper::Settings {
                gatekeeper_auth_token: Some("svc".into()),
                ..gatekeeper::Settings::for_tests()
            },
            None,
            None,
            Arc::new(StubPolicy::default()),
            Arc::new(StubScenes::default()),
            Arc::new(crate::comms::presence::Presence::new()),
            Arc::new(catalyst_comms::interfaces::test_support::StubDirectory::default()),
        ));
        crate::writes::guard(
            gatekeeper::router(comms.clone()).merge(router(messaging)),
            writes,
        )
    }

    /// A claim consumes the package it returns: off it answers the social
    /// 503 and consumes nothing.
    #[tokio::test]
    async fn a_key_package_claim_is_a_social_write() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("mls-claim-gate-{}", uuid::Uuid::new_v4().simple()));
        let alice = member();
        let bob = member();
        let claim_path = format!("/mls/key-packages/{}", bob.address);
        let off = app_with("peer-off", pool.clone(), &dir, false).await;
        let (status, body) = call(&off, &alice.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["message"], crate::writes::DISABLED_MESSAGE);
        let on = app_with("peer-on", pool.clone(), &dir, true).await;
        let (status, _) = call(&on, &alice.key, "GET", &claim_path, None, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "on, the claim reaches the store"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn call(
        app: &axum::Router,
        key: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
        bearer: Option<&str>,
    ) -> (StatusCode, Value) {
        call_with_metadata(app, key, method, path, "{}", body, bearer).await
    }

    async fn call_with_metadata(
        app: &axum::Router,
        key: &str,
        method: &str,
        path: &str,
        metadata: &str,
        body: Option<Value>,
        bearer: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("content-type", "application/json");
        let signed_path = path.split('?').next().unwrap_or(path);
        for (k, v) in signed(key, &method.to_ascii_lowercase(), signed_path, metadata)
            .await
            .iter()
        {
            req = req.header(k, v);
        }
        if let Some(token) = bearer {
            req = req.header("authorization", format!("Bearer {token}"));
        }
        let body = body
            .map(|b| Body::from(b.to_string()))
            .unwrap_or_else(Body::empty);
        let resp = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// A store nothing listens on: every spend falls back to the process's
    /// own budget, so a limit's local tier is tested without a database.
    fn unreachable_store() -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(20))
            .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
            .unwrap()
    }

    #[tokio::test]
    async fn the_blob_budget_refuses_a_wallet_past_its_hourly_bytes() {
        let pool = match crate::db::scratch::pool(2).await {
            Some(pool) => pool,
            None => unreachable_store(),
        };
        let (heavy, light) = (address_of(&random_key()), address_of(&random_key()));
        let spend = |signer: String| {
            let pool = pool.clone();
            async move { spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES).await }
        };
        let refund = spend(heavy.clone()).await.unwrap();
        for _ in 0..63 {
            drop(spend(heavy.clone()).await.unwrap());
        }
        refund.refund(&pool).await;
        drop(spend(heavy.clone()).await.unwrap());
        assert_eq!(spend(heavy.clone()).await.unwrap_err().code, 429);
        drop(spend(light).await.unwrap());
    }

    /// A store refused on the store lock (the collector holds it) answers
    /// 503 and gives the budget back, so the retry is not charged twice.
    #[tokio::test]
    async fn a_blob_store_refused_on_the_store_lock_refunds_its_budget() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("mls-refund-{}", uuid::Uuid::new_v4().simple()));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let state = MessagingState::new(pool.clone(), storage, None, Settings::default());
        let signer = address_of(&random_key());
        for _ in 0..63 {
            drop(
                spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES)
                    .await
                    .unwrap(),
            );
        }
        let mut spend = BlobSpend {
            receipt: Some(
                spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES)
                    .await
                    .unwrap(),
            ),
            wrote: false,
        };
        let charged = blob_bucket(&pool, &signer).await;
        let collector = gc::lock_store_exclusive(&pool).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        let refused = store_blob(&mut tx, &state, vec![7; MAX_OPAQUE_BYTES], &mut spend)
            .await
            .unwrap_err();
        assert_eq!(refused.code, 503);
        drop(tx);
        collector.rollback().await.unwrap();
        // The shared part of the refund runs in a task of its own.
        tokio::time::timeout(Duration::from_secs(5), async {
            while blob_bucket(&pool, &signer).await >= charged {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the shared refund landed");
        drop(
            spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES)
                .await
                .expect("the refused store gave its budget back"),
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the signer's shared blob bucket is full again.
    async fn blob_bucket(pool: &PgPool, signer: &str) -> chrono::NaiveDateTime {
        bucket(pool, "social.mls_blob_kib", signer).await
    }

    async fn bucket(pool: &PgPool, scope: &str, key: &str) -> chrono::NaiveDateTime {
        sqlx::query_scalar("SELECT full_at FROM ops.rate_limit_buckets WHERE scope=$1 AND key=$2")
            .bind(scope)
            .bind(key)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn one_claimer_cannot_spend_an_owners_whole_claim_budget() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            eprintln!("SKIP: MLS claim budgets need CATALYST_TEST_DATABASE_URL");
            return;
        };
        let mut conn = pool.acquire().await.unwrap();
        let owner = address_of(&random_key());
        let (heavy, other) = (address_of(&random_key()), address_of(&random_key()));
        for _ in 0..10 {
            drop(
                ClaimBudget::reserve(&mut conn, &heavy, &owner)
                    .await
                    .unwrap(),
            );
        }
        assert!(
            ClaimBudget::reserve(&mut conn, &heavy, &owner)
                .await
                .is_err()
        );
        ClaimBudget::reserve(&mut conn, &other, &owner)
            .await
            .unwrap()
            .refund(&mut conn)
            .await;
    }

    /// Two processes over one database give a wallet one budget between
    /// them. This process spends through the limits the routes use; the
    /// peer limiters stand for another process's, under the scope names the
    /// documentation gives, so a limit that named another scope would not
    /// share with them.
    #[tokio::test]
    async fn two_processes_share_one_claim_budget_and_one_blob_budget() {
        let Some(pool) = crate::db::scratch::pool(2).await else {
            eprintln!("SKIP: shared MLS budgets need CATALYST_TEST_DATABASE_URL");
            return;
        };
        let hour = Duration::from_secs(3600);
        let mut conn = pool.acquire().await.unwrap();

        let owner = address_of(&random_key());
        let (claimer, other) = (address_of(&random_key()), address_of(&random_key()));
        let peer_owner = FleetLimiter::new("social.mls_claims_owner", 60, hour);
        drop(peer_owner.reserve(&pool, &owner, 59).await.unwrap());
        let last = ClaimBudget::reserve(&mut conn, &claimer, &owner)
            .await
            .expect("the owner's sixtieth claim of the hour");
        assert!(
            ClaimBudget::reserve(&mut conn, &other, &owner)
                .await
                .is_err(),
            "the peer's 59 and this process's one are the owner's 60"
        );
        let charged = bucket(&pool, "social.mls_claims_owner", &owner).await;
        last.refund(&mut conn).await;
        assert!(bucket(&pool, "social.mls_claims_owner", &owner).await < charged);
        assert!(
            peer_owner.allow(&pool, &owner).await,
            "the refund reached the peer"
        );

        let owner = address_of(&random_key());
        let pair = claim_pair(&claimer, &owner);
        let peer_pair = FleetLimiter::new("social.mls_claims_pair", 10, hour);
        drop(peer_pair.reserve(&pool, &pair, 10).await.unwrap());
        assert!(
            ClaimBudget::reserve(&mut conn, &claimer, &owner)
                .await
                .is_err(),
            "the peer spent the pair's ten"
        );
        let owner_charged: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM ops.rate_limit_buckets \
             WHERE scope = 'social.mls_claims_owner' AND key = $1 \
               AND full_at > timezone('UTC', clock_timestamp()))",
        )
        .bind(&owner)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            !owner_charged,
            "a claim the pair refuses gives the owner's spend back"
        );

        let peer_claimer = FleetLimiter::new("social.mls_claims_claimer", 500, hour);
        drop(peer_claimer.reserve(&pool, &claimer, 500).await.unwrap());
        assert!(!CLAIMS_BY_CLAIMER.allow(&pool, &claimer).await);

        let signer = address_of(&random_key());
        let blob_kib = u32::try_from(MAX_OPAQUE_BYTES / 1024).unwrap();
        let peer_blobs = FleetLimiter::new("social.mls_blob_kib", 16 * 1024, hour);
        drop(
            peer_blobs
                .reserve(&pool, &signer, 63 * blob_kib)
                .await
                .unwrap(),
        );
        let last = spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES)
            .await
            .expect("the last 256 KiB of the hour's 16 MiB");
        assert_eq!(
            spend_blob_budget(&pool, &signer, MAX_OPAQUE_BYTES)
                .await
                .unwrap_err()
                .code,
            429
        );
        last.refund(&pool).await;
        assert!(
            peer_blobs.reserve(&pool, &signer, blob_kib).await.is_ok(),
            "the refund reached the peer"
        );
    }

    /// Unset `FED_PEER_ID` falls back to the id schema apply minted (the old
    /// 0009 migration's fix: never the literal "local" every instance shared).
    #[tokio::test]
    async fn the_epoch_author_defaults_to_the_persisted_instance_id() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "mls-epoch-author-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let state = MessagingState::new(pool.clone(), storage.clone(), None, Settings::default());
        let persisted: String =
            sqlx::query_scalar("SELECT peer_id FROM social.fed_instance_identity")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(persisted.starts_with("instance-"), "{persisted}");
        assert_eq!(state.peer_id().await.unwrap(), persisted);
        let named = MessagingState::new(
            pool,
            storage,
            None,
            Settings {
                fed_peer_id: Some("peer.example".into()),
                ..Settings::default()
            },
        );
        assert_eq!(named.peer_id().await.unwrap(), "peer.example");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mls_router_keeps_handler_auth_and_invalid_owner_precedence() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(20))
            .connect_lazy("postgres://postgres@127.0.0.1:1/postgres")
            .unwrap();
        let dir = std::env::temp_dir().join(format!("mls-route-auth-{}", uuid::Uuid::new_v4()));
        let app = app_with("fixture", pool.clone(), &dir, true).await;
        // These malformed owners previously hit an incidental substring token gate.
        for owner in ["voice-chat", "private-messages-privacy", "not-an-address"] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("/mls/key-packages/{owner}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        for path in [
            "/mls/key-packages/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "/mls/blobs/voice-chat",
        ] {
            let response = app
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            // An unsigned request has no chain: the verifier's 400.
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        let response = app
            .clone()
            .oneshot(
                Request::post("/mls/groups")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let off = app_with("fixture", pool, &dir, false).await;
        let (status, _) = call(
            &off,
            &random_key(),
            "GET",
            "/mls/key-packages/0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn community_binding_still_requires_its_own_platform_credential() {
        let pool = PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        let dir = std::env::temp_dir().join(format!("mls-community-auth-{}", uuid::Uuid::new_v4()));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let state = MessagingState::new(
            pool,
            storage,
            None,
            Settings {
                gatekeeper_auth_token: Some("svc".into()),
                ..Settings::default()
            },
        );
        let id = uuid::Uuid::new_v4().to_string();
        let mut headers = HeaderMap::new();
        assert_eq!(
            authorized_community_binding(&state, &headers, None).unwrap(),
            None
        );
        assert_eq!(
            authorized_community_binding(&state, &headers, Some(&id))
                .unwrap_err()
                .code,
            403
        );
        headers.insert("authorization", "Bearer wrong".parse().unwrap());
        assert_eq!(
            authorized_community_binding(&state, &headers, Some(&id))
                .unwrap_err()
                .code,
            403
        );
        headers.insert("authorization", "Bearer svc".parse().unwrap());
        assert_eq!(
            authorized_community_binding(&state, &headers, Some(&id)).unwrap(),
            Some(uuid::Uuid::parse_str(&id).unwrap())
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The MLS caller is the wallet itself: scene metadata and a re-spelled
    /// `signer` key are refused under either payload shape; wallet metadata
    /// is served as the wallet, signed over the current payload only.
    #[tokio::test]
    async fn auth_serves_the_wallet_and_refuses_scene_metadata() {
        use crate::shared::test_keys::{KEY, SHAPES, Shape, signed_as};

        let pool = PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        let dir = std::env::temp_dir().join(format!("mls-auth-{}", uuid::Uuid::new_v4()));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let state = MessagingState::new(pool, storage, None, Settings::default());
        const PATH: &str = "/mls/key-packages";
        let path = SignedPath::local(PATH);
        for shape in SHAPES {
            for metadata in [
                r#"{"signer":"decentraland-kernel-scene","sceneId":"x","parcel":"0,0"}"#,
                r#"{"Signer":"decentraland-kernel-scene"}"#,
            ] {
                let headers = signed_as(KEY, shape, "post", PATH, metadata, metadata).await;
                let err = auth(&state, &headers, "post", &path).await.unwrap_err();
                assert_eq!(err.code, 400, "{shape:?} {metadata}: {err}");
                assert!(err.message.starts_with("Invalid metadata content"), "{err}");
            }
            for metadata in ["{}", r#"{"signer":"dcl:explorer"}"#] {
                let headers = signed_as(KEY, shape, "post", PATH, metadata, metadata).await;
                assert_eq!(
                    auth(&state, &headers, "post", &path).await.unwrap(),
                    address_of(KEY),
                    "{shape:?} {metadata}"
                );
            }
        }
        // Mixed-case metadata: the legacy payload lowercases it, so only the current one verifies.
        let metadata = r#"{"signer":"dcl:explorer","Intent":"Join"}"#;
        let legacy = signed_as(KEY, Shape::Legacy, "post", PATH, metadata, metadata).await;
        let err = auth(&state, &legacy, "post", &path).await.unwrap_err();
        assert_eq!(err.code, 401, "{err}");
        let current = signed_as(KEY, Shape::V6, "post", PATH, metadata, metadata).await;
        assert_eq!(
            auth(&state, &current, "post", &path).await.unwrap(),
            address_of(KEY)
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A contract-wallet check that could not run is an outage, not an
    /// invalid identity, and its detail never reaches the client.
    #[test]
    fn auth_refusal_reports_an_unrun_contract_wallet_check_as_503() {
        let err = auth_refusal(RequestAuthError::Unavailable);
        assert_eq!(err.code, 503);
        assert_eq!(err.message, "Signature validation unavailable");
        let err = auth_refusal(RequestAuthError::Unauthorized(
            "Invalid signature: x".into(),
        ));
        assert_eq!(
            (err.code, err.message.as_str()),
            (401, "invalid identity: Invalid signature: x")
        );
        let err = auth_refusal(RequestAuthError::Malformed("Invalid Auth Chain".into()));
        assert_eq!(
            (err.code, err.message.as_str()),
            (400, "Invalid Auth Chain")
        );
    }

    #[test]
    fn history_bound_is_the_old_rounded_seconds_comparison() {
        assert_eq!(history_bound(None), None);
        assert_eq!(
            history_bound(Some(i64::MAX)),
            None,
            "the old default (no bound)"
        );
        let bound = history_bound(Some(1_700_000_000)).unwrap();
        assert_eq!(bound.and_utc().timestamp_millis(), 1_700_000_000_000 - 500);
    }

    /// Alice publishes key packages (only under her own identity), Bob claims
    /// one exactly once, Alice creates the DM, commits Bob in on this
    /// epoch-author node (another node refuses the commit), sends a real
    /// ciphertext; Bob reads the commits, the history and the blob, an
    /// outsider reads nothing; a community channel needs the service token.
    #[tokio::test]
    async fn key_packages_name_their_publisher_and_skip_blocked_claimers() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("mls-kp-{}", uuid::Uuid::new_v4().simple()));
        let here = app("peer-kp", pool.clone(), &dir).await;
        let anonymous = member_with(|_| Vec::new());
        let (status, _) = call(
            &here,
            &anonymous.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(&key_package(&anonymous))] })),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "an empty credential identity"
        );

        let (owner, friend, blocked) = (member(), member(), member());
        let packages: Vec<String> = (0..2).map(|_| b64(&key_package(&owner))).collect();
        let (status, body) = call(
            &here,
            &owner.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": packages })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sqlx::query("INSERT INTO social.blocks (blocker_address, blocked_address) VALUES ($1, $2)")
            .bind(&owner.address)
            .bind(&blocked.address)
            .execute(&pool)
            .await
            .unwrap();
        let claim_path = format!("/mls/key-packages/{}", owner.address);
        let count_path = format!("{claim_path}/count");
        let (_, count) = call(&here, &blocked.key, "GET", &count_path, None, None).await;
        assert_eq!(count["available"], 0, "a blocked wallet sees no stock");
        // Refused claims never spend the owner's budget (60 an hour) or the pair's (10).
        for _ in 0..61 {
            let (status, _) = call(&here, &blocked.key, "GET", &claim_path, None, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "a blocked claimer");
        }
        sqlx::query(
            "DELETE FROM social.blocks WHERE blocker_address = $1 AND blocked_address = $2",
        )
        .bind(&owner.address)
        .bind(&blocked.address)
        .execute(&pool)
        .await
        .unwrap();
        let (status, _) = call(&here, &blocked.key, "GET", &claim_path, None, None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the pair budget is untouched once unblocked"
        );
        let held = ClaimSlot::take(&owner.address).unwrap();
        let (status, _) = call(&here, &friend.key, "GET", &claim_path, None, None).await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "a concurrent claim is refused, not queued"
        );
        drop(held);
        let (status, _) = call(&here, &friend.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        // An empty stock answers 404 and spends nothing either.
        for _ in 0..10 {
            let (status, _) = call(&here, &friend.key, "GET", &claim_path, None, None).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "the stock is empty");
        }
        let (status, body) = call(
            &here,
            &owner.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(&key_package(&owner))] })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _) = call(&here, &friend.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::OK, "only handed-out packages count");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The MLS routes act for the wallet itself: a request signed with a
    /// scene's metadata is refused as the gatekeeper's other wallet routes
    /// refuse it, and stores nothing under the wallet.
    #[tokio::test]
    async fn key_packages_refuse_a_scene_signed_request() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("mls-kp-scene-{}", uuid::Uuid::new_v4().simple()));
        let here = app("peer-kp-scene", pool.clone(), &dir).await;
        let (owner, claimer) = (member(), member());
        let scene = r#"{"signer":"decentraland-kernel-scene","sceneId":"x","parcel":"0,0"}"#;
        let (status, body) = call_with_metadata(
            &here,
            &owner.key,
            "POST",
            "/mls/key-packages",
            scene,
            Some(json!({ "key_packages": [b64(&key_package(&owner))] })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let claim_path = format!("/mls/key-packages/{}", owner.address);
        let (status, _) = call(&here, &claimer.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "nothing was stored");

        let (status, body) = call(
            &here,
            &owner.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(&key_package(&owner))] })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["published"], 1, "{body}");
        let (status, _) = call(&here, &claimer.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::OK, "the wallet's own package is served");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_claim_slot_is_held_until_dropped() {
        let owner = address_of(&random_key());
        let first = ClaimSlot::take(&owner).unwrap();
        assert!(ClaimSlot::take(&owner).is_none());
        drop(first);
        assert!(ClaimSlot::take(&owner).is_some());
    }

    #[tokio::test]
    async fn a_community_channel_admits_only_entitled_members() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("mls-community-{}", uuid::Uuid::new_v4().simple()));
        let here = app("peer-community", pool.clone(), &dir).await;
        let (owner, member, banned, outsider) = (member(), member(), member(), member());
        let community = uuid::Uuid::new_v4();
        sqlx::query("INSERT INTO social.communities (id, name, description, owner_address, private, unlisted) VALUES ($1, 'MLS', 'd', $2, FALSE, FALSE)")
            .bind(community)
            .bind(&owner.address)
            .execute(&pool)
            .await
            .unwrap();
        for (wallet, role) in [
            (&owner.address, "owner"),
            (&member.address, "member"),
            (&banned.address, "member"),
        ] {
            sqlx::query("INSERT INTO social.community_members (community_id, member_address, role) VALUES ($1, $2, $3)")
                .bind(community)
                .bind(wallet)
                .bind(role)
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut group = MlsGroup::new(
            &owner.provider,
            &owner.signer,
            &MlsGroupCreateConfig::builder()
                .ciphersuite(mls::PINNED_CIPHERSUITE)
                .build(),
            owner.credential.clone(),
        )
        .unwrap();
        let group_id = hex::encode(group.group_id().as_slice());
        let (status, body) = call(
            &here,
            &owner.key,
            "POST",
            "/mls/groups",
            Some(json!({ "group_id": group_id, "group_kind": "channel", "community_id": community.to_string(), "initial_members": [owner.address, member.address, banned.address] })),
            Some("svc"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        sqlx::query("INSERT INTO social.community_bans (community_id, banned_address, banned_by) VALUES ($1, $2, $3)")
            .bind(community)
            .bind(&banned.address)
            .bind(&owner.address)
            .execute(&pool)
            .await
            .unwrap();
        let commits_path = format!("/mls/groups/{group_id}/commits");
        let (status, _) = call(&here, &banned.key, "GET", &commits_path, None, None).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a banned wallet loses access"
        );

        // The service reads only the routing of the bytes it relays.
        let commit = b64(&group
            .create_message(&owner.provider, &owner.signer, b"routing only")
            .unwrap()
            .tls_serialize_detached()
            .unwrap());
        let submit = |key: &str, change: Value| {
            let mut body = json!({ "epoch": 1, "commit": commit });
            body.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let (here, key) = (here.clone(), key.to_string());
            let path = commits_path.clone();
            async move { call(&here, &key, "POST", &path, Some(body), None).await.0 }
        };
        assert_eq!(
            submit(&member.key, json!({ "added_members": [outsider.address] })).await,
            StatusCode::FORBIDDEN,
            "a wallet outside the community"
        );
        assert_eq!(
            submit(&member.key, json!({ "removed_members": [owner.address] })).await,
            StatusCode::FORBIDDEN,
            "a plain member cannot remove others from the delivery roster"
        );
        assert_eq!(
            submit(&owner.key, json!({ "removed_members": [member.address] })).await,
            StatusCode::OK,
            "the creator may"
        );
        let ciphertext = group
            .create_message(&owner.provider, &owner.signer, b"after the ban")
            .unwrap()
            .tls_serialize_detached()
            .unwrap();
        let (status, sent) = call(
            &here,
            &owner.key,
            "POST",
            &format!("/mls/groups/{group_id}/messages"),
            Some(json!({ "ciphertext": b64(&ciphertext) })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{sent}");
        let blob_path = format!("/mls/blobs/{}", sent["ciphertext_hash"].as_str().unwrap());
        let (status, _) = call(&here, &banned.key, "GET", &blob_path, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a banned wallet's blob read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_group_created_with_its_first_commit_takes_the_next_one() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("mls-initial-{}", uuid::Uuid::new_v4().simple()));
        let here = app("peer-initial", pool.clone(), &dir).await;
        let (alice, bob) = (member(), member());
        let bob_kp = KeyPackage::builder()
            .build(
                mls::PINNED_CIPHERSUITE,
                &bob.provider,
                &bob.signer,
                bob.credential.clone(),
            )
            .unwrap()
            .key_package()
            .clone();
        let mut group = MlsGroup::new(
            &alice.provider,
            &alice.signer,
            &MlsGroupCreateConfig::builder()
                .ciphersuite(mls::PINNED_CIPHERSUITE)
                .build(),
            alice.credential.clone(),
        )
        .unwrap();
        let group_id = hex::encode(group.group_id().as_slice());
        let (commit, welcome, _) = group
            .add_members(&alice.provider, &alice.signer, &[bob_kp])
            .unwrap();
        let (status, created) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(json!({
                "group_id": group_id,
                "group_kind": "dm",
                "initial_members": [alice.address, bob.address],
                "initial_commit": b64(&commit.tls_serialize_detached().unwrap()),
                "welcome": b64(&welcome.tls_serialize_detached().unwrap()),
            })),
            None,
        )
        .await;
        assert_eq!(
            (status, created["current_epoch"].as_i64()),
            (StatusCode::OK, Some(1)),
            "{created}"
        );
        group.merge_pending_commit(&alice.provider).unwrap();
        // The service reads only the routing of the bytes it relays.
        let next = group
            .create_message(&alice.provider, &alice.signer, b"routing only")
            .unwrap()
            .tls_serialize_detached()
            .unwrap();
        let (status, body) = call(
            &here,
            &alice.key,
            "POST",
            &format!("/mls/groups/{group_id}/commits"),
            Some(json!({ "epoch": 2, "commit": b64(&next) })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, commits) = call(
            &here,
            &bob.key,
            "GET",
            &format!("/mls/groups/{group_id}/commits"),
            None,
            None,
        )
        .await;
        let epochs: Vec<i64> = commits["commits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["epoch"].as_i64().unwrap())
            .collect();
        assert_eq!(epochs, [1, 2]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_dm_group_round_trips_key_packages_commits_and_messages() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let dir = std::env::temp_dir().join(format!(
            "catalyst-mls-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let here = app("peer-here", pool.clone(), &dir).await;
        let there = app("peer-there", pool.clone(), &dir).await;
        let alice = member();
        let bob = member();
        let outsider = random_key();

        let (status, _) = call(
            &here,
            &bob.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(&key_package(&alice))] })),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a key package is published only by the wallet it names"
        );
        let (status, _) = call(
            &here,
            &bob.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(b"garbage")] })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, body) = call(
            &here,
            &bob.key,
            "POST",
            "/mls/key-packages",
            Some(json!({ "key_packages": [b64(&key_package(&bob))] })),
            None,
        )
        .await;
        assert_eq!(
            (status, body["published"].as_i64()),
            (StatusCode::OK, Some(1)),
            "{body}"
        );
        let count_path = format!("/mls/key-packages/{}/count", bob.address);
        let (_, body) = call(&here, &alice.key, "GET", &count_path, None, None).await;
        assert_eq!(body["available"], 1);
        let claim_path = format!("/mls/key-packages/{}", bob.address);
        let (status, claimed) = call(&here, &alice.key, "GET", &claim_path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&here, &alice.key, "GET", &claim_path, None, None).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "a key package is claimed once"
        );

        let bob_kp_bytes = base64::engine::general_purpose::STANDARD
            .decode(claimed["key_package"].as_str().unwrap())
            .unwrap();
        let (msg, _) = MlsMessageIn::tls_deserialize_bytes(&bob_kp_bytes).unwrap();
        let MlsMessageBodyIn::KeyPackage(kp_in) = msg.extract() else {
            panic!("a key package")
        };
        let bob_kp = kp_in
            .validate(alice.provider.crypto(), ProtocolVersion::Mls10)
            .unwrap();
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(mls::PINNED_CIPHERSUITE)
            .use_ratchet_tree_extension(true)
            .build();
        let mut group = MlsGroup::new(
            &alice.provider,
            &alice.signer,
            &config,
            alice.credential.clone(),
        )
        .unwrap();
        let group_id = hex::encode(group.group_id().as_slice());

        let dm = |members: Vec<&str>| json!({ "group_id": group_id, "group_kind": "dm", "initial_members": members });
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(dm(vec![&bob.address, &address_of(&outsider)])),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "the creator must be a member"
        );
        let (status, created) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(dm(vec![&alice.address, &bob.address])),
            None,
        )
        .await;
        assert_eq!(
            (status, created["epoch_author"].as_str()),
            (StatusCode::OK, Some("peer-here")),
            "{created}"
        );
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(dm(vec![&alice.address, &bob.address])),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        let channel = json!({ "group_id": "ab".repeat(16), "group_kind": "channel", "community_id": uuid::Uuid::new_v4().to_string(), "initial_members": [alice.address] });
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(channel.clone()),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "a wallet signature proves no community membership"
        );
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            "/mls/groups",
            Some(channel),
            Some("svc"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (commit, welcome, _) = group
            .add_members(&alice.provider, &alice.signer, &[bob_kp])
            .unwrap();
        let commit_body = |epoch: i64| json!({ "epoch": epoch, "commit": b64(&commit.tls_serialize_detached().unwrap()), "welcome": b64(&welcome.tls_serialize_detached().unwrap()), "added_members": [bob.address] });
        let commits_path = format!("/mls/groups/{group_id}/commits");
        let (status, body) = call(
            &there,
            &alice.key,
            "POST",
            &commits_path,
            Some(commit_body(1)),
            None,
        )
        .await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::CONFLICT, Some("wrong epoch author"))
        );
        let (status, body) = call(
            &here,
            &alice.key,
            "POST",
            &commits_path,
            Some(commit_body(2)),
            None,
        )
        .await;
        assert_eq!(
            (status, body["error"].as_str()),
            (StatusCode::CONFLICT, Some("epoch conflict"))
        );
        let (status, _) = call(
            &here,
            &outsider,
            "POST",
            &commits_path,
            Some(commit_body(1)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = call(
            &here,
            &alice.key,
            "POST",
            &commits_path,
            Some(commit_body(1)),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        group.merge_pending_commit(&alice.provider).unwrap();
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            &commits_path,
            Some(json!({ "epoch": 2, "commit": b64(&commit.tls_serialize_detached().unwrap()) })),
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a commit routed from another epoch"
        );
        // The service reads only the routing of the bytes it relays.
        let replayed = b64(&group
            .create_message(&alice.provider, &alice.signer, b"routing only")
            .unwrap()
            .tls_serialize_detached()
            .unwrap());
        for (change, what) in [
            (
                json!({ "added_members": [address_of(&outsider)] }),
                "a dm keeps its pair",
            ),
            (
                json!({ "removed_members": [bob.address] }),
                "a dm member cannot remove the other from the delivery roster",
            ),
        ] {
            let mut body = json!({ "epoch": 2, "commit": replayed });
            body.as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            let (status, _) =
                call(&here, &alice.key, "POST", &commits_path, Some(body), None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
        }

        let ciphertext = group
            .create_message(&alice.provider, &alice.signer, b"hello bob")
            .unwrap()
            .tls_serialize_detached()
            .unwrap();
        let messages_path = format!("/mls/groups/{group_id}/messages");
        let (status, sent) = call(
            &here,
            &alice.key,
            "POST",
            &messages_path,
            Some(json!({ "ciphertext": b64(&ciphertext) })),
            None,
        )
        .await;
        assert_eq!(
            (status, sent["epoch"].as_i64()),
            (StatusCode::OK, Some(1)),
            "{sent}"
        );
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            &format!("/mls/groups/{}/messages", "cd".repeat(16)),
            Some(json!({ "ciphertext": b64(&ciphertext) })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, commits) = call(&here, &bob.key, "GET", &commits_path, None, None).await;
        assert_eq!(status, StatusCode::OK, "the commit added bob to the roster");
        assert_eq!(
            commits["commits"][0]["commit"],
            b64(&commit.tls_serialize_detached().unwrap())
        );
        assert_eq!(
            commits["commits"][0]["welcome"],
            b64(&welcome.tls_serialize_detached().unwrap())
        );
        let (status, history) = call(&here, &bob.key, "GET", &messages_path, None, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(history["messages"][0]["ciphertext"], b64(&ciphertext));
        assert_eq!(history["messages"][0]["author"], alice.address);
        let (_, older) = call(
            &here,
            &bob.key,
            "GET",
            &format!("{messages_path}?before=1000"),
            None,
            None,
        )
        .await;
        assert_eq!(older["messages"], json!([]));
        let blob_path = format!("/mls/blobs/{}", sent["ciphertext_hash"].as_str().unwrap());
        let (status, blob) = call(&here, &bob.key, "GET", &blob_path, None, None).await;
        assert_eq!(
            (status, &blob["ciphertext"]),
            (StatusCode::OK, &json!(b64(&ciphertext)))
        );
        for path in [&commits_path, &messages_path, &blob_path] {
            let (status, _) = call(&here, &outsider, "GET", path, None, None).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
        let cid: String = sqlx::query_scalar(
            "SELECT ciphertext_cid FROM social.mls_message_refs WHERE group_id = $1",
        )
        .bind(&group_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            cid.starts_with("baf"),
            "the ciphertext is in the blob store, the row keeps its CID"
        );
        sqlx::query("INSERT INTO social.blocks (blocker_address, blocked_address) VALUES ($1, $2)")
            .bind(&bob.address)
            .bind(&alice.address)
            .execute(&pool)
            .await
            .unwrap();
        let (status, _) = call(
            &here,
            &alice.key,
            "POST",
            &messages_path,
            Some(json!({ "ciphertext": b64(&ciphertext) })),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a block closes the dm");
        let (status, _) = call(&here, &bob.key, "GET", &blob_path, None, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "for both parties");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
