//! The worlds service's comms mints: `POST /worlds/{name}/comms` (the world
//! lobby), `POST /worlds/{name}/scenes/{id}/comms` (a scene deployed in the
//! world) and `POST /get-comms-adapter/world-{name}` (the lobby by room id),
//! at the root and under `/worlds-content-server`, answering in the worlds
//! envelope (`crate::worlds_envelope`) with the reason in `error` where WCS's
//! comms handlers put it there. `worlds::core` assigns them to
//! comms, which owns the LiveKit transport: the room is the worlds service's
//! contract (`rooms`: the lobby `world-<key>`, a scene
//! `w1:<base36 key length>:<key><scene id>`, resolved by `SceneIdentity`),
//! the decision the ONE permission core's (`AccessPolicy::world_admission`:
//! an unknown world or one blocked past its grace is 404;
//! `AccessPolicy::is_banned`, `AccessPolicy::can_access`). Capacity counts
//! observed participants and unexpired player reservations together
//! (`MAX_USERS_PER_WORLD`, 100). A
//! shared-secret world's wrong secrets are throttled per world and caller
//! (`SHARED_SECRET_MAX_ATTEMPTS_PER_MINUTE`, 3) in Postgres, so every replica
//! shares one count. The old explorer-api shim proxied the two `/worlds/...`
//! paths here; they are these routes now. The old service's external wallet
//! denylist is checked through the shared DENY_LIST_URL reader, alongside
//! the operator's block list, platform and scene bans.

use crate::shared::routing::post;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{HeaderMap, Uri, header::CONTENT_LENGTH};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;

use crate::access::{Access, AccessGrant, AccessType, Ban, WorldAdmission};
use crate::gatekeeper::SharedState;
use crate::gatekeeper::livekit::{AccessToken, build_adapter_url, join_grants};
use crate::rooms::{ResolveError, RoomRequest, WORLD_ROOM_PREFIX};
use crate::shared::identity::Address;
use crate::shared::signed_fetch::SignedPath;
use crate::signed_fetch::{EXPLORER_METADATA_KEYS, map_auth_error_api, require_verified};
use crate::world_identity::{SceneId, WorldName};
use crate::worlds_envelope::ApiError;

pub const DEFAULT_SHARED_SECRET_MAX_ATTEMPTS: u32 = 3;
pub const RATE_LIMIT_WINDOW_SECONDS: u64 = 60;
pub const DEFAULT_MAX_USERS_PER_WORLD: i64 = 100;

/// The mints' settings: the shared-secret throttle and the capacity.
pub struct MintState {
    pub(crate) max_secret_attempts: u32,
    pub(crate) max_users_per_world: i64,
}

impl Default for MintState {
    fn default() -> Self {
        Self {
            max_secret_attempts: DEFAULT_SHARED_SECRET_MAX_ATTEMPTS,
            max_users_per_world: DEFAULT_MAX_USERS_PER_WORLD,
        }
    }
}

fn window_start_cutoff(now: NaiveDateTime) -> NaiveDateTime {
    now - chrono::TimeDelta::seconds(i64::try_from(RATE_LIMIT_WINDOW_SECONDS).unwrap_or(i64::MAX))
}

/// One shared caller budget across world mint, adapter and scene-host entry points.
pub struct SecretThrottle<'a> {
    pub pool: &'a PgPool,
    pub world: &'a str,
    pub subject: &'a str,
    pub max_attempts: u32,
}

/// The exact database window charged by a reservation. Consumed by settlement.
pub struct SecretReservation {
    window: NaiveDateTime,
}

impl SecretThrottle<'_> {
    fn subject_key(&self) -> String {
        crate::shared::client_ip::source_key(self.subject).to_lowercase()
    }

    pub async fn reserve(
        &self,
        now: NaiveDateTime,
    ) -> Result<Option<SecretReservation>, sqlx::Error> {
        let window: Option<NaiveDateTime> = sqlx::query_scalar(
            "INSERT INTO social.world_secret_attempts AS a (world_name, subject, attempts, window_start) \
             VALUES ($1, $2, 1, $3) ON CONFLICT (world_name, subject) DO UPDATE SET \
             attempts = CASE WHEN a.window_start <= $4 THEN 1 ELSE a.attempts + 1 END, \
             window_start = CASE WHEN a.window_start <= $4 THEN $3 ELSE a.window_start END \
             WHERE a.window_start <= $4 OR a.attempts < $5 RETURNING window_start")
            .bind(self.world).bind(self.subject_key()).bind(now).bind(window_start_cutoff(now))
            .bind(i32::try_from(self.max_attempts.max(1)).unwrap_or(i32::MAX)).fetch_optional(self.pool).await?;
        Ok(window.map(|window| SecretReservation { window }))
    }

    pub async fn settle(&self, invalid_secret: bool, reservation: SecretReservation) {
        if invalid_secret {
            return;
        }
        let result = super::functions::bounded(async {
            let functions = super::functions::installed(self.pool).await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT social.{}($1,$2,$3)",
                functions.refund
            )))
            .bind(self.world)
            .bind(self.subject_key())
            .bind(reservation.window)
            .execute(self.pool)
            .await
        })
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, world=self.world, "world secret reservation refund failed; charge expires with its window");
        }
    }

    /// Whether the caller has used up the window's attempts, without charging one: upstream's
    /// `isRateLimited`, asked before anything else on a shared-secret world. A read fault is an
    /// error, as every other throttle fault here is (upstream lets it through).
    pub async fn is_limited(&self, now: NaiveDateTime) -> Result<bool, sqlx::Error> {
        let limited = super::functions::bounded(
            sqlx::query_scalar::<_, bool>(
                "SELECT attempts >= $3 FROM social.world_secret_attempts \
                 WHERE world_name = $1 AND subject = $2 AND window_start > $4",
            )
            .bind(self.world)
            .bind(self.subject_key())
            .bind(i32::try_from(self.max_attempts.max(1)).unwrap_or(i32::MAX))
            .bind(window_start_cutoff(now))
            .fetch_optional(self.pool),
        )
        .await?;
        Ok(limited.unwrap_or(false))
    }

    /// A right secret forgets the caller's earlier failures in this world, as
    /// upstream's `clearAttempts` does after a successful handshake.
    pub async fn clear(&self) {
        let result = super::functions::bounded(
            sqlx::query(
                "DELETE FROM social.world_secret_attempts WHERE world_name = $1 AND subject = $2",
            )
            .bind(self.world)
            .bind(self.subject_key())
            .execute(self.pool),
        )
        .await;
        if let Err(error) = result {
            tracing::warn!(%error, world=self.world, "world secret attempts clear failed; they expire with their window");
        }
    }
}

/// The expiry sweep deletes this many rows per statement.
const SWEEP_BATCH: i64 = 1000;
/// The expiry sweep stops after this time. The next run continues.
const SWEEP_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

/// Drops expired throttle windows (the `comms-secret-attempts-sweep` job).
/// The sweep deletes in short batches. It continues while a batch is full,
/// so a backlog drains in one run. It stops when a batch is short or when
/// the time budget is used.
pub async fn sweep_secret_attempts(pool: &PgPool, now: NaiveDateTime) -> anyhow::Result<()> {
    let cutoff = window_start_cutoff(now);
    let started = std::time::Instant::now();
    loop {
        let removed = sqlx::query("DELETE FROM social.world_secret_attempts WHERE (world_name,subject) IN (SELECT world_name,subject FROM social.world_secret_attempts WHERE window_start <= $1 ORDER BY window_start LIMIT $2 FOR UPDATE SKIP LOCKED)")
            .bind(cutoff)
            .bind(SWEEP_BATCH)
            .execute(pool)
            .await?
            .rows_affected();
        if removed < SWEEP_BATCH as u64 || started.elapsed() >= SWEEP_BUDGET {
            break;
        }
    }
    let cleanup = async {
        loop {
            let removed = sqlx::query("DELETE FROM social.pulse_world_password_admissions WHERE (world_name,wallet,session) IN (SELECT world_name,wallet,session FROM social.pulse_world_password_admissions WHERE expires_at <= $1 ORDER BY expires_at LIMIT $2 FOR UPDATE SKIP LOCKED)")
                .bind(now.and_utc())
                .bind(SWEEP_BATCH)
                .execute(pool)
                .await?
                .rows_affected();
            if removed < SWEEP_BATCH as u64 {
                return Ok::<_, sqlx::Error>(());
            }
        }
    };
    match tokio::time::timeout(SWEEP_BUDGET, cleanup).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "expired World password admission cleanup failed"),
        Err(_) => tracing::warn!("expired World password admission cleanup timed out"),
    }
    Ok(())
}

fn too_many_attempts() -> ApiError {
    ApiError::too_many(
        "Too many shared-secret attempts. Try again later.",
        RATE_LIMIT_WINDOW_SECONDS,
    )
}

/// The world mints' `InvalidWorldError`; `comms-adapter-handler` words its 404 apart.
fn invalid_world(world_name: &str, adapter: bool) -> ApiError {
    ApiError::not_found(if adapter {
        format!("World \"{world_name}\" was not found.")
    } else {
        format!("World \"{world_name}\" is invalid or blocked.")
    })
}

/// `logic/comms/errors.ts` texts.
const PLATFORM_BANNED: &str = "Access denied, platform-banned user.";
pub(crate) const DENY_LISTED: &str = "Access denied, deny-listed wallet.";

fn not_allowed(world_name: &str) -> String {
    format!("You are not allowed to access world \"{world_name}\".")
}

/// Stamp authorization after any already-started access edit commits. A short
/// shared row lock orders this clock read against the edit's exclusive row lock;
/// no network or policy calls run while the lock is held.
pub(crate) async fn authorization_started(
    pool: &PgPool,
    world: &WorldName,
) -> Result<NaiveDateTime, sqlx::Error> {
    super::functions::bounded(async {
        let functions = super::functions::installed(pool).await?;
        let started: Option<NaiveDateTime> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT social.{}($1)",
            functions.stamp
        )))
        .bind(world.key())
        .fetch_one(pool)
        .await?;
        started.ok_or(sqlx::Error::RowNotFound)
    })
    .await
}

pub(crate) const AUTHORIZATION_FIELD: &str = "worldAuthorization";
pub(crate) const AUTHORIZATION_ATTRIBUTE: &str = "dcl.worldAuthorization";

fn authorization_mac(
    secret: &str,
    world: &WorldName,
    identity: &str,
    room: &str,
    at: i64,
) -> hmac::Hmac<sha2::Sha256> {
    use hmac::Mac;
    let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(secret.as_bytes())
        .expect("HMAC accepts any key size");
    mac.update(b"dcl-world-authorization-v1\0");
    mac.update(
        serde_json::json!([world.key(), identity, room, at])
            .to_string()
            .as_bytes(),
    );
    mac
}

/// An independent signature is necessary: LiveKit participant attributes can be
/// changed by clients and are also copied into refreshed connection tokens.
pub(crate) fn authorization_proof(
    secret: &str,
    world: &WorldName,
    identity: &str,
    room: &str,
    started: NaiveDateTime,
) -> serde_json::Value {
    use hmac::Mac;
    let at = started.and_utc().timestamp_micros();
    let signature = hex::encode(
        authorization_mac(secret, world, identity, room, at)
            .finalize()
            .into_bytes(),
    );
    serde_json::json!({"at": at, "signature": signature})
}

pub(crate) fn authorized_after(
    secret: &str,
    world: &WorldName,
    identity: &str,
    room: &str,
    metadata: Option<&str>,
    cutoff: NaiveDateTime,
) -> bool {
    use hmac::Mac;
    let Some(proof) = metadata
        .filter(|raw| raw.len() <= 16_384)
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|value| value.get(AUTHORIZATION_FIELD).cloned())
    else {
        return false;
    };
    let Some(at) = proof.get("at").and_then(|value| value.as_i64()) else {
        return false;
    };
    let Some(signature) = proof
        .get("signature")
        .and_then(|value| value.as_str())
        .and_then(|value| hex::decode(value).ok())
    else {
        return false;
    };
    at > cutoff.and_utc().timestamp_micros()
        && authorization_mac(secret, world, identity, room, at)
            .verify_slice(&signature)
            .is_ok()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "worlds/"))]
pub struct CommsAdapterResponse {
    pub fixed_adapter: String,
}

/// The three mints, behind the NUL guard and CORS like the other worlds
/// routers: the handshake carries `x-identity-*` headers, so a browser
/// explorer sends a preflight first.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route("/worlds/{world_name}/comms", post(world_comms))
        .route(
            "/worlds/{world_name}/scenes/{scene_id}/comms",
            post(world_scene_comms),
        )
        .route("/get-comms-adapter/{room_id}", post(get_comms_adapter))
        .layer(axum::middleware::from_fn(
            crate::shared::nul_guard::nul_guard_middleware,
        ))
        .layer(axum::middleware::from_fn(
            crate::shared::cors::cors_middleware,
        ))
        .with_state(state)
}

async fn world_comms(
    State(state): State<SharedState>,
    Path(world_name): Path<String>,
    OriginalUri(original): OriginalUri,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = SignedPath::from_uris(&original, &uri);
    answer(
        mint(&state, &world_name, None, &path, &headers, false).await,
        WORLD_ROUTE_REASONS,
    )
}

async fn get_comms_adapter(
    State(state): State<SharedState>,
    Path(room_id): Path<String>,
    OriginalUri(original): OriginalUri,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = SignedPath::from_uris(&original, &uri);
    answer(
        mint(&state, &room_id, None, &path, &headers, true).await,
        ADAPTER_ROUTE_REASONS,
    )
}

async fn world_scene_comms(
    State(state): State<SharedState>,
    Path((world_name, scene_id)): Path<(String, String)>,
    OriginalUri(original): OriginalUri,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = SignedPath::from_uris(&original, &uri);
    answer(
        mint(&state, &world_name, Some(&scene_id), &path, &headers, false).await,
        WORLD_ROUTE_REASONS,
    )
}

/// Statuses WCS's `world-comms-handler` answers as `{error: <reason>}`.
const WORLD_ROUTE_REASONS: &[u16] = &[401, 403, 404, 429, 503];
/// `comms-adapter-handler` throws http-commons errors except its 429.
const ADAPTER_ROUTE_REASONS: &[u16] = &[429];

/// The mint's answer: the listed statuses carry the reason in `error` (and in
/// `message`); a signed-fetch refusal keeps the middleware's own body.
fn answer(result: Result<Json<CommsAdapterResponse>, ApiError>, reasons: &[u16]) -> Response {
    let error = match result {
        Ok(json) => return json.into_response(),
        Err(error) => error,
    };
    let reason = (!matches!(error, ApiError::Internal(_) | ApiError::SignedFetch { .. })
        && reasons.contains(&error.status()))
    .then(|| error.public_message());
    let mut response = error.into_response();
    if let Some(reason) = reason {
        response.headers_mut().remove(CONTENT_LENGTH);
        *response.body_mut() =
            axum::body::Body::from(json!({ "error": reason, "message": reason }).to_string());
    }
    response
}

impl super::world_capacity::CapacityError {
    fn refusal(self, world_name: &str, unavailable_message: &str) -> ApiError {
        match self {
            Self::Full => ApiError::service_unavailable(format!(
                "World \"{world_name}\" has reached its maximum capacity."
            )),
            Self::PendingLimit => {
                ApiError::too_many("Too many pending World admissions. Try again later.", 1)
            }
            Self::Unavailable(error) => {
                tracing::error!(%error, "world capacity unavailable");
                ApiError::service_unavailable(unavailable_message)
            }
            Self::Signing(error) => {
                tracing::error!(%error, "failed to sign world admission token");
                ApiError::http(500, "Internal Server Error")
            }
        }
    }

    fn world_error(self, world_name: &str) -> ApiError {
        self.refusal(world_name, WORLD_AUTHORITY_UNAVAILABLE)
    }

    pub(super) fn scene_adapter_error(
        self,
        world_name: &str,
    ) -> crate::gatekeeper::errors::ApiError {
        use crate::gatekeeper::errors::ApiError as SceneError;

        match self.refusal(world_name, "World capacity unavailable") {
            ApiError::TooManyRequests {
                message,
                retry_after,
            } => SceneError::too_many(message, retry_after),
            error => SceneError::http(error.status(), error.public_message()),
        }
    }
}

const WORLD_AUTHORITY_UNAVAILABLE: &str = "World access could not be decided; retry shortly.";

fn undetermined(e: impl std::fmt::Display) -> ApiError {
    tracing::error!(error = %e, "world comms mint: access could not be decided");
    ApiError::service_unavailable(WORLD_AUTHORITY_UNAVAILABLE)
}

fn require_explorer_handshake(metadata: &serde_json::Value) -> Result<(), ApiError> {
    if metadata.get("signer").and_then(|v| v.as_str()) != Some("dcl:explorer")
        || metadata.get("intent").and_then(|v| v.as_str()) != Some("dcl:explorer:comms-handshake")
    {
        return Err(ApiError::bad_request("Access denied, invalid metadata"));
    }
    Ok(())
}

/// The caller's access to `world` (and `scene` in it). Bans and owner or grantee access are
/// established without bcrypt; only a caller who needs the secret takes one of the shared
/// source-IP attempts, and a full budget answers 429.
async fn decide_access(
    state: &SharedState,
    world: &WorldName,
    identity: &Address,
    secret: Option<&str>,
    scene: Option<&SceneId>,
    attempts: &SecretThrottle<'_>,
    now: NaiveDateTime,
) -> Result<Access, ApiError> {
    let mut access = state
        .policy
        .can_access(world, identity, None, scene, None, now)
        .await;
    if matches!(access, Ok(Access::InvalidSecret)) || (access.is_err() && secret.is_some()) {
        let reservation = attempts
            .reserve(now)
            .await
            .map_err(undetermined)?
            .ok_or_else(too_many_attempts)?;
        access = state
            .policy
            .can_access(world, identity, secret, scene, None, now)
            .await;
        attempts
            .settle(matches!(access, Ok(Access::InvalidSecret)), reservation)
            .await;
    }
    access.map_err(undetermined)
}

/// The answer to a refused access; an admitted one is whether the shared secret admitted it.
fn refusal(access: Access, world_name: &str, explorer_handshake: bool) -> Result<bool, ApiError> {
    match access {
        Access::Allowed(grant) => Ok(grant == AccessGrant::SharedSecret),
        Access::Banned(Ban::Scene) => Err(ApiError::unauthorized(format!(
            "You are banned from world \"{world_name}\"."
        ))),
        Access::Banned(_) => Err(ApiError::unauthorized(PLATFORM_BANNED)),
        // `world-comms-handler` answers a refused secret 403, `comms-adapter-handler` 401.
        Access::InvalidSecret if explorer_handshake => {
            Err(ApiError::unauthorized(not_allowed(world_name)))
        }
        Access::InvalidSecret => Err(ApiError::forbidden(not_allowed(world_name))),
        Access::NotAllowed => Err(ApiError::unauthorized(not_allowed(world_name))),
    }
}

/// `target` is the world name on the two `/worlds/...` routes and the room
/// id (`world-<name>`) on `/get-comms-adapter`, whose prefix is checked after
/// the signed fetch and the handshake metadata, as upstream checks it. Then,
/// in upstream's order: the shared-secret throttle, platform ban, deny list, the
/// world (a name that cannot be a world is an unknown one), the world's access,
/// the scene and its bans, capacity.
async fn mint(
    state: &SharedState,
    target: &str,
    scene_id: Option<&str>,
    path: &SignedPath,
    headers: &HeaderMap,
    explorer_handshake: bool,
) -> Result<Json<CommsAdapterResponse>, ApiError> {
    let auth = require_verified(
        headers,
        "post",
        path,
        EXPLORER_METADATA_KEYS,
        state.eip1654(),
    )
    .await
    .map_err(map_auth_error_api)?;
    let world_name = if explorer_handshake {
        require_explorer_handshake(&auth.metadata)?;
        target
            .strip_prefix(WORLD_ROOM_PREFIX)
            .ok_or_else(|| ApiError::bad_request("Invalid room id requested."))?
    } else {
        target
    };
    let identity = auth.signer.clone();
    let secret = auth.secret();
    let now = chrono::Utc::now().naive_utc();

    let world = WorldName::parse(world_name)
        .ok()
        .filter(|world| world.display() == world_name);
    let mut admission = match &world {
        Some(world) => Some(
            state
                .policy
                .world_admission(world, now)
                .await
                .map_err(undetermined)?,
        ),
        None => None,
    };
    // A world published here advertises its `/about` realm name without
    // `.dcl.eth` (`WORLDS_REALM_NAME_STRIP_ENS`), and an explorer builds the
    // scene-room mint from that name: a bare label no world is stored under
    // names the `.dcl.eth` world.
    let mut world = world;
    if matches!(admission, Some(WorldAdmission::Unknown))
        && !crate::world_identity::is_world_realm_name(world_name)
        && let Ok(suffixed) = WorldName::parse(&format!("{world_name}.dcl.eth"))
    {
        let found = state
            .policy
            .world_admission(&suffixed, now)
            .await
            .map_err(undetermined)?;
        if !matches!(found, WorldAdmission::Unknown) {
            world = Some(suffixed);
            admission = Some(found);
        }
    }
    let ip = crate::shared::client_ip::client_ip(headers);
    let subject = if ip.is_empty() {
        identity.as_str().to_string()
    } else {
        crate::shared::client_ip::source_key(&ip)
    };
    let attempts = SecretThrottle {
        pool: &state.pool,
        world: world.as_ref().map_or("", WorldName::key),
        subject: &subject,
        max_attempts: state.world_mint.max_secret_attempts,
    };
    // Upstream's first check on a shared-secret world: a caller out of attempts gets 429 before
    // any ban, owner or access is looked at. It charges nothing.
    if matches!(
        admission,
        Some(WorldAdmission::Open(AccessType::SharedSecret))
    ) && attempts.is_limited(now).await.map_err(undetermined)?
    {
        return Err(too_many_attempts());
    }

    match crate::gatekeeper::moderation::admission_ban(
        state.policy.as_ref(),
        state.bans.as_ref(),
        &identity,
        None,
        None,
        now,
    )
    .await
    .map_err(undetermined)?
    {
        Some(Ban::Blocked | Ban::Platform) => {
            return Err(ApiError::unauthorized(PLATFORM_BANNED));
        }
        Some(Ban::Scene) | None => {}
    }
    if state.deny_list.is_denied(identity.as_str()).await {
        return Err(ApiError::unauthorized(DENY_LISTED));
    }
    let Some(world) = world.as_ref() else {
        return Err(invalid_world(world_name, explorer_handshake));
    };
    if !matches!(admission, Some(WorldAdmission::Open(_))) {
        return Err(invalid_world(world_name, explorer_handshake));
    }

    let scene_not_found = || {
        ApiError::not_found(format!(
            "Scene \"{}\" not found in world \"{world_name}\".",
            scene_id.unwrap_or_default()
        ))
    };
    // A scene that is not in the world is answered after the world's access, as upstream asks
    // the owner and the access setting before it looks the scene up: a caller without access
    // learns nothing about the world's scenes.
    let missing_scene = || async {
        let access = decide_access(
            state,
            world,
            &identity,
            secret.as_deref(),
            None,
            &attempts,
            now,
        )
        .await;
        match access {
            Err(error) => error,
            Ok(Access::Allowed(_) | Access::Banned(Ban::Scene)) => scene_not_found(),
            Ok(refused) => refusal(refused, world_name, explorer_handshake)
                .err()
                .unwrap_or_else(scene_not_found),
        }
    };
    let scene = match scene_id {
        Some(id) => match SceneId::parse(id).ok().filter(|scene| scene.as_str() == id) {
            Some(scene) => Some(scene),
            None => return Err(missing_scene().await),
        },
        None => None,
    };
    let request = match &scene {
        Some(scene) => RoomRequest::WorldScene { world, scene },
        None => RoomRequest::WorldLobby { world },
    };
    let resolved = match state.scenes.resolve(request).await {
        Ok(r) => r,
        Err(ResolveError::SceneNotInWorld { .. }) => return Err(missing_scene().await),
        // The lobby: the row vanished since `world_admission`, still an unknown world.
        Err(ResolveError::UnresolvedRoom(_)) if scene_id.is_none() => {
            return Err(invalid_world(world_name, explorer_handshake));
        }
        Err(ResolveError::UnresolvedRoom(_)) => {
            return Err(ApiError::not_found(format!(
                "The comms room of scene \"{}\" in world \"{world_name}\" could not be resolved.",
                scene_id.unwrap_or_default()
            )));
        }
        Err(e) => return Err(undetermined(e)),
    };

    let started = authorization_started(&state.pool, world)
        .await
        .map_err(undetermined)?;

    let access = decide_access(
        state,
        world,
        &identity,
        secret.as_deref(),
        resolved.scene_id.as_ref(),
        &attempts,
        now,
    )
    .await?;
    let by_secret = refusal(access, world_name, explorer_handshake)?;

    let proof = authorization_proof(
        &state.livekit.api_secret,
        world,
        identity.as_str(),
        &resolved.room,
        started,
    );
    let token = AccessToken::new(
        &state.livekit.api_key,
        &state.livekit.api_secret,
        identity.as_str(),
        join_grants(resolved.room),
    )
    .with_attribute(
        AUTHORIZATION_ATTRIBUTE,
        json!({AUTHORIZATION_FIELD: proof}).to_string(),
    );
    let token = super::world_capacity::mint(state, world, scene_id.is_some(), token)
        .await
        .map_err(|error| error.world_error(world_name))?;
    if by_secret {
        attempts.clear().await;
        if let Some((session, expires_ms)) = auth.avatar_session
            && let Some(expires) = chrono::DateTime::from_timestamp_millis(expires_ms)
        {
            let result =
                super::functions::bounded(super::avatar_policy::record_password_admission(
                    &state.pool,
                    world,
                    &identity,
                    &session,
                    started,
                    expires,
                ))
                .await;
            if let Err(error) = result {
                tracing::warn!(%error, "could not record Pulse password admission");
            }
        }
    }
    Ok(Json(CommsAdapterResponse {
        fixed_adapter: build_adapter_url(&state.livekit.client_url, &token),
    }))
}

#[cfg(test)]
mod policy_boundary_tests {
    use super::*;
    use crate::access::AccessType;
    use crate::interfaces::{AccessPolicy, test_support::StubPolicy};
    use crate::shared::identity::AuthorityNotEstablished;

    #[tokio::test]
    async fn access_setting_distinguishes_unknown_and_shared_secret_worlds() {
        let world = WorldName::parse("example.dcl.eth").unwrap();
        assert_eq!(
            StubPolicy::default().access_type(&world).await.unwrap(),
            None
        );
        let policy = StubPolicy {
            access_type: Ok(Some(AccessType::SharedSecret)),
            ..Default::default()
        };
        assert_eq!(
            policy.access_type(&world).await.unwrap(),
            Some(AccessType::SharedSecret)
        );
    }

    #[tokio::test]
    async fn access_authority_fault_keeps_retryable_503() {
        let policy = StubPolicy {
            access_type: Err(AuthorityNotEstablished::UndeterminedStoreUnavailable {
                store: "worlds.worlds",
                reason_for_operators: "unavailable".into(),
            }),
            ..Default::default()
        };
        let world = WorldName::parse("example.dcl.eth").unwrap();
        let error = policy
            .access_type(&world)
            .await
            .map_err(undetermined)
            .unwrap_err();
        assert_eq!(error.status(), 503);
        assert!(!error.public_message().contains("unavailable"));
    }
}

#[cfg(test)]
mod throttle_tests {
    use super::*;

    #[test]
    fn authorization_proof_is_bound_to_world_wallet_room_and_cutoff() {
        let world = WorldName::parse("proof.dcl.eth").unwrap();
        let other = WorldName::parse("other.dcl.eth").unwrap();
        let cutoff = chrono::Utc::now().naive_utc();
        let proof = authorization_proof(
            "key",
            &world,
            "wallet",
            "room",
            cutoff + chrono::Duration::microseconds(1),
        );
        let metadata = serde_json::json!({AUTHORIZATION_FIELD: proof}).to_string();
        assert!(
            serde_json::from_str::<serde_json::Value>(&metadata)
                .unwrap()
                .get("worldAuthorization")
                .is_some()
        );
        assert!(authorized_after(
            "key",
            &world,
            "wallet",
            "room",
            Some(&metadata),
            cutoff
        ));
        assert!(!authorized_after(
            "key",
            &world,
            "wallet",
            "room",
            Some(&metadata),
            cutoff + chrono::Duration::microseconds(1)
        ));
        for (secret, world, identity, room) in [
            ("wrong", &world, "wallet", "room"),
            ("key", &other, "wallet", "room"),
            ("key", &world, "other", "room"),
            ("key", &world, "wallet", "other"),
        ] {
            assert!(!authorized_after(
                secret,
                world,
                identity,
                room,
                Some(&metadata),
                cutoff
            ));
        }
        let mut tampered = serde_json::from_str::<serde_json::Value>(&metadata).unwrap();
        tampered[AUTHORIZATION_FIELD]["at"] =
            serde_json::json!(cutoff.and_utc().timestamp_micros() + 2);
        for metadata in [
            None,
            Some("{}"),
            Some("not-json"),
            Some(tampered.to_string().as_str()),
        ] {
            assert!(!authorized_after(
                "key", &world, "wallet", "room", metadata, cutoff
            ));
        }
    }

    #[tokio::test]
    async fn the_sweep_drains_a_backlog_larger_than_one_batch() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let world = format!("sweep-{}.dcl.eth", uuid::Uuid::new_v4());
        let now = chrono::Utc::now().naive_utc();
        let expired = window_start_cutoff(now) - chrono::TimeDelta::seconds(1);
        sqlx::query("INSERT INTO social.world_secret_attempts(world_name,subject,attempts,window_start) SELECT $1,'expired-'||n,1,$2 FROM generate_series(1,$3) AS n")
            .bind(&world).bind(expired).bind(SWEEP_BATCH * 2 + 1).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO social.world_secret_attempts(world_name,subject,attempts,window_start) VALUES($1,'live',1,$2)")
            .bind(&world).bind(now).execute(&pool).await.unwrap();
        sweep_secret_attempts(&pool, now).await.unwrap();
        let left: Vec<String> = sqlx::query_scalar(
            "SELECT subject FROM social.world_secret_attempts WHERE world_name=$1",
        )
        .bind(&world)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(left, vec!["live".to_string()]);
    }

    #[tokio::test]
    async fn authorization_stamp_waits_for_an_inflight_world_edit() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        // Resolve the installed function names outside the stamp's own bound.
        crate::gatekeeper::admission::functions::installed(&pool)
            .await
            .unwrap();
        let label = format!("stamp-{}", uuid::Uuid::new_v4());
        let stamp_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(
                pool.connect_options()
                    .as_ref()
                    .clone()
                    .application_name(&label),
            )
            .await
            .unwrap();
        sqlx::query("SELECT 1").execute(&stamp_pool).await.unwrap();
        let world = WorldName::parse(&format!("stamp-{}.dcl.eth", uuid::Uuid::new_v4())).unwrap();
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(world.key())
            .execute(&pool)
            .await
            .unwrap();
        // The stamp's lock wait gives up after its function-local lock timeout
        // (55P03), which refuses the mint. A host stall longer than that
        // between the observed wait and the edit's commit is therefore a
        // refused stamp, never an early one: only that refusal reruns the
        // scenario, and every accepted stamp must follow the edit.
        let mut refusals = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let mut edit = pool.begin().await.unwrap();
            sqlx::query("SELECT name FROM worlds.worlds WHERE name=$1 FOR UPDATE")
                .bind(world.key())
                .fetch_one(&mut *edit)
                .await
                .unwrap();
            let (stamp_pool, stamped) = (stamp_pool.clone(), world.clone());
            let stamp =
                tokio::spawn(async move { authorization_started(&stamp_pool, &stamped).await });
            // A time inside the edit at which the stamp is observed blocked on
            // the edit's row lock. The bound only ends a hang.
            let cutoff = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                loop {
                    let waiting: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                         WHERE application_name=$1 AND wait_event_type='Lock')",
                    )
                    .bind(&label)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    if waiting {
                        let now: NaiveDateTime =
                            sqlx::query_scalar("SELECT timezone('UTC',clock_timestamp())")
                                .fetch_one(&mut *edit)
                                .await
                                .unwrap();
                        return Some(now);
                    }
                    if stamp.is_finished() {
                        return None;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
                }
            })
            .await
            .expect("the stamp reaches the edit's row lock");
            edit.commit().await.unwrap();
            match stamp.await.unwrap() {
                Ok(stamped) => {
                    let cutoff = cutoff.expect("stamp must wait for the accepted edit");
                    assert!(stamped >= cutoff, "{stamped} precedes the edit at {cutoff}");
                    return;
                }
                Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03") => {
                    let elapsed = started.elapsed();
                    eprintln!(
                        "stamp gave up at its lock timeout after {elapsed:?}; rerunning the edit"
                    );
                    refusals.push((elapsed, error.to_string()));
                }
                Err(error) => panic!("stamp failed: {error}"),
            }
        }
        let elapsed: Vec<_> = refusals.iter().map(|(elapsed, _)| *elapsed).collect();
        let last = refusals.last().map_or("", |(_, error)| error.as_str());
        panic!(
            "every stamp gave up at its lock timeout ({} attempts, elapsed {elapsed:?}); last: {last}",
            refusals.len()
        );
    }

    /// Concurrent attempts each reserve atomically: only `max` get past the throttle.
    #[tokio::test]
    async fn concurrent_attempts_reserve_one_count_each() {
        let Some(pool) = crate::db::scratch::pool(12).await else {
            return;
        };
        let world = format!("throttle-{}.dcl.eth", uuid::Uuid::new_v4().simple());
        let now = chrono::Utc::now().naive_utc();
        let attempts = SecretThrottle {
            pool: &pool,
            world: &world,
            subject: "203.0.113.7",
            max_attempts: 3,
        };
        let results = futures::future::join_all((0..10).map(|_| attempts.reserve(now))).await;
        assert_eq!(
            results
                .iter()
                .filter(|r| r.as_ref().unwrap().is_none())
                .count(),
            7
        );
        for reservation in results.into_iter().filter_map(Result::unwrap) {
            attempts.settle(false, reservation).await;
        }
        assert!(attempts.reserve(now).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn refunds_preserve_other_failures_and_replacement_windows() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let world = format!("refund-{}.dcl.eth", uuid::Uuid::new_v4());
        let now = chrono::Utc::now().naive_utc();
        let throttle = SecretThrottle {
            pool: &pool,
            world: &world,
            subject: "203.0.113.9",
            max_attempts: 3,
        };
        let failed = throttle.reserve(now).await.unwrap().unwrap();
        let success = throttle
            .reserve(now - chrono::Duration::seconds(1))
            .await
            .unwrap()
            .unwrap();
        throttle.settle(true, failed).await;
        throttle.settle(false, success).await;
        let count: i32 = sqlx::query_scalar(
            "SELECT attempts FROM social.world_secret_attempts WHERE world_name=$1",
        )
        .bind(&world)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1);
        let old = throttle.reserve(now).await.unwrap().unwrap();
        let replacement = throttle
            .reserve(now + chrono::Duration::seconds(61))
            .await
            .unwrap()
            .unwrap();
        throttle.settle(false, old).await;
        let count: i32 = sqlx::query_scalar(
            "SELECT attempts FROM social.world_secret_attempts WHERE world_name=$1",
        )
        .bind(&world)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1);
        throttle.settle(false, replacement).await;
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.world_secret_attempts WHERE world_name=$1",
        )
        .bind(&world)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn database_wait_deadlines_refuse_stamps_and_retain_unsettled_charges() {
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let world =
            WorldName::parse(&format!("deadline-{}.dcl.eth", uuid::Uuid::new_v4())).unwrap();
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(world.key())
            .execute(&pool)
            .await
            .unwrap();
        let throttle = SecretThrottle {
            pool: &pool,
            world: world.key(),
            subject: "caller",
            max_attempts: 3,
        };
        let reservation = throttle
            .reserve(chrono::Utc::now().naive_utc())
            .await
            .unwrap()
            .unwrap();
        crate::gatekeeper::admission::functions::installed(&pool)
            .await
            .unwrap();
        let held = pool.acquire().await.unwrap();
        let error = authorization_started(&pool, &world).await.unwrap_err();
        assert!(
            matches!(error, sqlx::Error::Io(ref error) if error.kind() == std::io::ErrorKind::TimedOut)
        );
        throttle.settle(false, reservation).await;
        drop(held);
        let count: i32 = sqlx::query_scalar(
            "SELECT attempts FROM social.world_secret_attempts WHERE world_name=$1",
        )
        .bind(world.key())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 1);
        assert!(authorization_started(&pool, &world).await.is_ok());
    }

    #[tokio::test]
    async fn stable_ban_upgrade_consolidates_active_retired_and_existing_keys() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let world = format!("migration-{}.dcl.eth", uuid::Uuid::new_v4());
        let key = format!("{world}:1,2");
        sqlx::query("INSERT INTO worlds.worlds(name) VALUES($1)")
            .bind(&world)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO worlds.world_scenes(world_name,entity_id,deployment_auth_chain,entity,deployer,parcels,size) VALUES($1,'active','[]','{}','owner',ARRAY['01, 002'],1)").bind(&world).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO worlds.retired_world_scenes(world_name,entity_id,entity,parcels) VALUES($1,'retired','{}',ARRAY['1,2'])").bind(&world).execute(&pool).await.unwrap();
        for (id, age) in [("active", 1), ("retired", 2), (key.as_str(), 3)] {
            sqlx::query("INSERT INTO social.scene_bans(place_id,banned_address,banned_by,banned_at) VALUES($1,'wallet',$1,timezone('UTC',now())-$2*interval '1 second')").bind(id).bind(age).execute(&pool).await.unwrap();
        }
        let migration = include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/releases/world-scene-ban-keys.sql"
        ));
        for _ in 0..2 {
            sqlx::raw_sql(migration).execute(&pool).await.unwrap();
        }
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT place_id,banned_by FROM social.scene_bans WHERE banned_address='wallet'",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows, vec![(key.clone(), "active".into())]);
        sqlx::query("DELETE FROM social.scene_bans WHERE place_id=$1")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.scene_bans WHERE banned_address='wallet'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(count, 0, "unban must not leave an effective legacy alias");
    }

    #[tokio::test]
    async fn capacity_refusals_preserve_each_route_envelope_and_retry_header() {
        use super::super::world_capacity::CapacityError;
        use axum::http::{StatusCode, header::RETRY_AFTER};

        let world = "example.dcl.eth";
        let full = || CapacityError::Full;
        let pending = || CapacityError::PendingLimit;
        let unavailable = || CapacityError::Unavailable(anyhow::anyhow!("database detail"));
        let signing = || CapacityError::Signing(anyhow::anyhow!("signing detail"));
        for (refusal, status, message, scene_message) in [
            (
                full as fn() -> CapacityError,
                StatusCode::SERVICE_UNAVAILABLE,
                "World \"example.dcl.eth\" has reached its maximum capacity.",
                None,
            ),
            (
                pending,
                StatusCode::TOO_MANY_REQUESTS,
                "Too many pending World admissions. Try again later.",
                None,
            ),
            (
                unavailable,
                StatusCode::SERVICE_UNAVAILABLE,
                "World access could not be decided; retry shortly.",
                Some("World capacity unavailable"),
            ),
            (
                signing,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                None,
            ),
        ] {
            let scene_body = json!({ "error": scene_message.unwrap_or(message) });
            let world_body = if status == StatusCode::INTERNAL_SERVER_ERROR {
                scene_body.clone()
            } else {
                json!({ "error": message, "message": message })
            };
            let alias_body = if status == StatusCode::SERVICE_UNAVAILABLE {
                json!({ "error": "Service Unavailable", "message": message })
            } else {
                world_body.clone()
            };
            for (response, expected) in [
                (
                    refusal().scene_adapter_error(world).into_response(),
                    scene_body,
                ),
                (
                    answer(Err(refusal().world_error(world)), WORLD_ROUTE_REASONS),
                    world_body,
                ),
                (
                    answer(Err(refusal().world_error(world)), ADAPTER_ROUTE_REASONS),
                    alias_body,
                ),
            ] {
                assert_eq!(response.status(), status);
                assert_eq!(
                    response
                        .headers()
                        .get(RETRY_AFTER)
                        .map(|value| value.to_str().unwrap()),
                    (status != StatusCode::INTERNAL_SERVER_ERROR).then_some("1")
                );
                let bytes = axum::body::to_bytes(response.into_body(), 1024)
                    .await
                    .unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                    expected
                );
            }
        }
    }

    #[tokio::test]
    async fn mint_refusals_carry_the_reason_in_error() {
        let body = |response: Response| async move {
            let bytes = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        let response = answer(Err(ApiError::unauthorized("nope")), WORLD_ROUTE_REASONS);
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(
            body(response).await,
            json!({ "error": "nope", "message": "nope" })
        );
        let response = answer(Err(too_many_attempts()), ADAPTER_ROUTE_REASONS);
        assert_eq!(response.headers()["retry-after"], "60");
        assert_eq!(
            body(response).await["error"],
            "Too many shared-secret attempts. Try again later."
        );
        let response = answer(Err(ApiError::unauthorized("nope")), ADAPTER_ROUTE_REASONS);
        assert_eq!(body(response).await["error"], "Not Authorized");
    }
}
