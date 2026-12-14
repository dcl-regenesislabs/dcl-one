//! `POST /internal/multiplayer/v1/credentials` (channels contract "Credentials endpoint"). The caller
//! names no scene: its projected service account token is resolved by a TokenReview to a pod,
//! and the controller mints only for the scene written on that pod, after checking the pod is
//! one it created, not terminating, still specified with the digest-pinned images recorded on it
//! at creation (whatever the controller's images are now, so a pod outlives any number of
//! rotations; the runtime's `imageID` of a multi-architecture image names the platform manifest,
//! so the spec is compared) and on the engine incarnation the caller names, and that the entity
//! is still the active one. A pod stamped `failed-at` is refused as `terminating`: it is kept
//! only to hold the failure cooldown.
//!
//! Trust: the pod object is the anchor, and the scene namespace's admission policy is a deploy
//! prerequisite of this endpoint (a `ValidatingAdmissionPolicy` shipped with the cluster
//! manifests, beside the RBAC and network policies that let only scene pods reach the mint port):
//! it lets only the controller's service account create or change pods, admits only images from
//! the allowed repositories pinned by digest and recorded in the image annotations, refuses on
//! UPDATE any change of an image or a `multiplayer.decentraland.org/` annotation other than
//! `room-empty-since` and the one-time `failed-at`, and refuses ephemeral containers. So a pod
//! whose spec holds exactly the `engine` container and the `supervisor` sidecar on the
//! digest-pinned images recorded on it is one the controller created as it is; any other shape
//! is refused. Without that policy this check proves nothing.
//!
//! The scene must be active at its base and held at exactly the pod's recorded parcels (its
//! footprint on the content server, never the metadata's list); otherwise `not-assigned`.
//!
//! A realm dropped from the allow list or added to the deny list is refused as `not-assigned`
//! (the controller stops its pods on its next pass). A scene with nothing active at its base
//! parcel is `upstream-unavailable`, never `superseded`: a content server that lost its view must
//! not end the scene.
//!
//! Errors not spelled out by the contract: a missing bearer or a token that does not resolve to a
//! pod of the scene service account in the scene namespace is 401 `unauthenticated` (checked
//! before the body); a pod that is gone, has another UID, lacks the `managed-by` label or an
//! assignment is 403 `not-assigned`; a gatekeeper that refuses the room adapter is 403
//! `adapter-refused` (fatal: a refusal is configuration, never an outage); a body over 4 KiB is
//! 413 `payload-too-large`, a body that is not `application/json` 415 `unsupported-media-type`;
//! an unknown or repeated `want` or a missing `engineAddress` is 400 `bad-request`; a failing
//! cluster API is 503 `upstream-unavailable`. Every answer is `Cache-Control: no-store`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use k8s_openapi::api::authentication::v1::{TokenReview, TokenReviewSpec};
use k8s_openapi::api::core::v1::Pod;
use kube::api::{Api, PostParams};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::assignment::{Assignment, GenesisRoomRealm, LABEL_MANAGED_BY, MANAGED_BY};
use crate::config::pinned_image;
use crate::content::{Activity, ContentClient};
use crate::controller::Target;
use crate::gatekeeper::{Gatekeeper, GatekeeperError};
use crate::guards::Realms;
use crate::metrics;
use crate::pods::{self, ENGINE, MINT_AUDIENCE, Pods, SUPERVISOR};
use crate::shared::authoritative_delegation::{
    DelegationScope, is_claim_parcel, is_claim_scene_id, is_claim_world, mint_credits_envelope,
    mint_envelope,
};
use crate::shared::limits::{RateLimitDenial, RateLimiter};

pub const PATH: &str = "/internal/multiplayer/v1/credentials";
pub const MAX_REQUEST_BYTES: usize = 4 * 1024;
pub const POD_NAME_KEY: &str = "authentication.kubernetes.io/pod-name";
pub const POD_UID_KEY: &str = "authentication.kubernetes.io/pod-uid";
/// Per pod: a bucket of 12 requests, one more every 5 s.
pub const BUCKET: u32 = 12;
pub const REFILL: Duration = Duration::from_secs(5);
pub const STORAGE_INTERVAL: Duration = Duration::from_secs(30);
pub const CREDITS_INTERVAL: Duration = Duration::from_secs(25);
/// A renewal asked sooner than its interval reuses a delegation with more than this left.
pub const REUSE_MIN_LEFT: chrono::Duration = chrono::Duration::minutes(5);
/// `Retry-After` on a 503, in seconds: the supervisor's backoff starts at 1 s.
pub const UPSTREAM_RETRY_AFTER: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum Kind {
    #[serde(rename = "room-adapter")]
    RoomAdapter,
    #[serde(rename = "storage-delegation")]
    StorageDelegation,
    #[serde(rename = "credits-delegation")]
    CreditsDelegation,
    #[serde(rename = "pulse-grant")]
    PulseGrant,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::RoomAdapter => "room-adapter",
            Kind::StorageDelegation => "storage-delegation",
            Kind::CreditsDelegation => "credits-delegation",
            Kind::PulseGrant => "pulse-grant",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MintRequest {
    pub v: u32,
    pub want: Vec<Kind>,
    pub engine_address: Option<String>,
    pub engine_start: i32,
}

/// A refusal: the contract's status and code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    BadRequest,
    PayloadTooLarge,
    UnsupportedMediaType,
    Unauthenticated,
    NotAssigned,
    /// A container image is not pinned by digest or differs from the one recorded at creation.
    ImageNotPinned,
    Terminating,
    /// Carries the engine container's restart count, the `engineStart` the pod should send.
    StaleEngine(i32),
    Superseded,
    /// The gatekeeper refused the room adapter (a 4xx): fatal, unlike an outage.
    AdapterRefused,
    RateLimited(u64),
    /// The Pulse grant could not be signed.
    Internal,
    Upstream,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Refusal::BadRequest => "bad-request",
            Refusal::PayloadTooLarge => "payload-too-large",
            Refusal::UnsupportedMediaType => "unsupported-media-type",
            Refusal::Unauthenticated => "unauthenticated",
            Refusal::NotAssigned => "not-assigned",
            Refusal::ImageNotPinned => "image-not-pinned",
            Refusal::Terminating => "terminating",
            Refusal::StaleEngine(_) => "stale-engine",
            Refusal::Superseded => "superseded",
            Refusal::AdapterRefused => "adapter-refused",
            Refusal::RateLimited(_) => "rate-limited",
            Refusal::Internal => "internal-error",
            Refusal::Upstream => "upstream-unavailable",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Refusal::BadRequest => StatusCode::BAD_REQUEST,
            Refusal::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Refusal::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Refusal::Unauthenticated => StatusCode::UNAUTHORIZED,
            Refusal::NotAssigned | Refusal::ImageNotPinned | Refusal::AdapterRefused => {
                StatusCode::FORBIDDEN
            }
            Refusal::Terminating | Refusal::StaleEngine(_) | Refusal::Superseded => {
                StatusCode::CONFLICT
            }
            Refusal::RateLimited(_) => StatusCode::TOO_MANY_REQUESTS,
            Refusal::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            Refusal::Upstream => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        metrics::refusal(self.code());
        let body = match self {
            Refusal::StaleEngine(expected) => {
                json!({ "error": self.code(), "expectedEngineStart": expected })
            }
            _ => json!({ "error": self.code() }),
        };
        let mut response = no_store((self.status(), axum::Json(body)).into_response());
        let headers = response.headers_mut();
        match self {
            Refusal::RateLimited(secs) => {
                headers.insert(
                    header::RETRY_AFTER,
                    HeaderValue::from_str(&secs.max(1).to_string())
                        .unwrap_or(HeaderValue::from_static("5")),
                );
            }
            Refusal::Upstream => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(UPSTREAM_RETRY_AFTER));
            }
            Refusal::Unauthenticated => {
                headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            _ => {}
        }
        response
    }
}

/// Every mint answer carries credentials or reveals a pod's state: never stored.
fn no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// The last storage or credits delegation minted for a pod. It holds an ephemeral key: never
/// logged and never `Debug`.
struct Minted {
    envelope: String,
    /// The credits assignment the claim names; empty for storage.
    assignment: String,
    at: DateTime<Utc>,
    expires: DateTime<Utc>,
}

pub struct Minter {
    pub pods: Pods,
    pub realms: Realms,
    pub reviews: Api<TokenReview>,
    pub namespace: String,
    pub service_account: String,
    pub content: ContentClient,
    pub gatekeeper: Gatekeeper,
    pub key: Arc<dcl_auth::Wallet>,
    pub storage_ttl: Duration,
    pub credits_ttl: Duration,
    /// The node's realm, which names Genesis City's rooms.
    pub genesis: GenesisRoomRealm,
    bucket: RateLimiter,
    minted: Mutex<HashMap<(String, Kind), Minted>>,
    review_slots: tokio::sync::Semaphore,
    /// TokenReviews per caller address, charged before a slot is taken.
    peer_reviews: RateLimiter,
    /// `sha256(token)` to the pod it resolved to, and until when.
    reviewed: Mutex<HashMap<[u8; 32], (String, String, std::time::Instant)>>,
}

/// TokenReviews in flight at once, and how long one waits for a slot.
pub const REVIEW_CONCURRENCY: usize = 8;
pub const REVIEW_WAIT: Duration = Duration::from_secs(5);
/// How long a resolved token is trusted without another review; the token itself lives
/// 10 minutes and the pod is read on every request.
pub const REVIEW_CACHE_TTL: Duration = Duration::from_secs(30);
pub const REVIEW_CACHE_MAX: usize = 4096;
/// TokenReviews one caller address may cause: 6 a minute. A scene pod needs one per token
/// rotation and cache expiry; a flood of junk tokens from one address cannot hold the slots.
pub const PEER_REVIEWS: u32 = 6;
pub const PEER_REVIEW_WINDOW: Duration = Duration::from_secs(60);
/// A projected service account token is about 1 KiB; anything far longer is not one.
pub const MAX_TOKEN_BYTES: usize = 4096;

impl Minter {
    #[expect(
        clippy::too_many_arguments,
        reason = "one constructor for the endpoint's fixed collaborators"
    )]
    pub fn new(
        client: kube::Client,
        realms: Realms,
        namespace: &str,
        service_account: &str,
        content: ContentClient,
        gatekeeper: Gatekeeper,
        key: Arc<dcl_auth::Wallet>,
        storage_ttl: Duration,
        credits_ttl: Duration,
    ) -> Self {
        Self {
            pods: Pods::new(client.clone(), namespace),
            realms,
            reviews: Api::all(client),
            namespace: namespace.to_owned(),
            service_account: service_account.to_owned(),
            content,
            gatekeeper,
            key,
            storage_ttl,
            credits_ttl,
            genesis: GenesisRoomRealm::default(),
            bucket: RateLimiter::new(BUCKET, REFILL * BUCKET),
            minted: Mutex::default(),
            review_slots: tokio::sync::Semaphore::new(REVIEW_CONCURRENCY),
            peer_reviews: RateLimiter::new(PEER_REVIEWS, PEER_REVIEW_WINDOW),
            reviewed: Mutex::default(),
        }
    }

    /// The node's realm, which names Genesis City's rooms; `main` unless set.
    pub fn with_genesis_room_realm(mut self, genesis: GenesisRoomRealm) -> Self {
        self.genesis = genesis;
        self
    }

    /// The realm the adapter fetch signs, which the gatekeeper names the room with: a world's
    /// name, or for Genesis City the node's realm.
    fn adapter_realm(&self, assignment: &Assignment) -> String {
        assignment
            .world()
            .unwrap_or_else(|| self.genesis.as_str().to_owned())
    }

    /// A token's pod, from the cache or a TokenReview: at most [`PEER_REVIEWS`] reviews per
    /// caller address a minute, [`REVIEW_CONCURRENCY`] at once, and a resolved token reused for
    /// [`REVIEW_CACHE_TTL`].
    async fn resolve(
        &self,
        token: &str,
        peer: Option<std::net::IpAddr>,
    ) -> Result<(String, String), Refusal> {
        use sha2::Digest;
        let key: [u8; 32] = sha2::Sha256::digest(token.as_bytes()).into();
        let now = std::time::Instant::now();
        if let Some((name, uid, until)) = self.reviewed.lock().get(&key)
            && *until > now
        {
            metrics::token_review("cache");
            return Ok((name.clone(), uid.clone()));
        }
        if let Some(peer) = peer
            && let Err(denial) = self.peer_reviews.reserve(&peer.to_string(), 1)
        {
            metrics::token_review("peer_limited");
            return Err(Refusal::RateLimited(match denial {
                RateLimitDenial::RetryAfter(d) => d.as_secs().max(1),
                RateLimitDenial::CostExceedsCapacity => PEER_REVIEW_WINDOW.as_secs(),
            }));
        }
        let _slot = tokio::time::timeout(REVIEW_WAIT, self.review_slots.acquire())
            .await
            .map_err(|_| Refusal::Upstream)?
            .map_err(|_| Refusal::Upstream)?;
        let (name, uid) = self.review(token).await?;
        metrics::token_review("review");
        let mut reviewed = self.reviewed.lock();
        reviewed.retain(|_, (_, _, until)| *until > now);
        if reviewed.len() < REVIEW_CACHE_MAX {
            reviewed.insert(key, (name.clone(), uid.clone(), now + REVIEW_CACHE_TTL));
        }
        Ok((name, uid))
    }

    /// Served with `into_make_service_with_connect_info::<SocketAddr>()`, so the review limit
    /// knows the caller's address.
    pub fn router(self: Arc<Self>) -> axum::Router {
        axum::Router::new()
            .route(PATH, axum::routing::post(handle))
            .with_state(self)
    }

    /// The pod a token belongs to: `(name, uid)`.
    pub async fn review(&self, token: &str) -> Result<(String, String), Refusal> {
        let review = TokenReview {
            spec: TokenReviewSpec {
                token: Some(token.to_owned()),
                audiences: Some(vec![MINT_AUDIENCE.to_owned()]),
            },
            ..Default::default()
        };
        let answer = self
            .reviews
            .create(&PostParams::default(), &review)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "TokenReview failed");
                Refusal::Upstream
            })?;
        let status = answer.status.ok_or(Refusal::Unauthenticated)?;
        if status.authenticated != Some(true)
            || !status
                .audiences
                .unwrap_or_default()
                .iter()
                .any(|a| a == MINT_AUDIENCE)
        {
            return Err(Refusal::Unauthenticated);
        }
        let user = status.user.ok_or(Refusal::Unauthenticated)?;
        let expected = format!(
            "system:serviceaccount:{}:{}",
            self.namespace, self.service_account
        );
        if user.username.as_deref() != Some(expected.as_str()) {
            return Err(Refusal::Unauthenticated);
        }
        let extra = user.extra.unwrap_or_default();
        let one = |key: &str| match extra.get(key).map(Vec::as_slice) {
            Some([value]) if !value.is_empty() => Ok(value.clone()),
            _ => Err(Refusal::Unauthenticated),
        };
        Ok((one(POD_NAME_KEY)?, one(POD_UID_KEY)?))
    }

    /// Every check on the pod object; the scene comes from it alone.
    pub fn authorize(
        &self,
        pod: Option<&Pod>,
        uid: &str,
        engine_start: i32,
    ) -> Result<Assignment, Refusal> {
        let pod = pod.ok_or(Refusal::NotAssigned)?;
        let managed = pod
            .metadata
            .labels
            .as_ref()
            .and_then(|l| l.get(LABEL_MANAGED_BY))
            .is_some_and(|v| v == MANAGED_BY);
        if pod.metadata.namespace.as_deref() != Some(self.namespace.as_str())
            || pod.metadata.uid.as_deref() != Some(uid)
            || !managed
        {
            return Err(Refusal::NotAssigned);
        }
        let assignment = pods::assignment_of(pod).ok_or(Refusal::NotAssigned)?;
        if self.realms.check(&assignment.location()).is_err() {
            return Err(Refusal::NotAssigned);
        }
        // A room named with a realm name the node no longer has: refused here; the controller
        // keeps or stops the pod per `decide_renamed`.
        let canonical = Target::of(
            &assignment.location(),
            &assignment.entity_hash,
            &self.genesis,
        )
        .map(|t| t.room);
        if canonical.as_deref() != Some(assignment.room.as_str()) {
            return Err(Refusal::NotAssigned);
        }
        if pod.metadata.deletion_timestamp.is_some() || pods::failed_at(pod).is_some() {
            return Err(Refusal::Terminating);
        }
        if !as_created(pod) || !images_as_recorded(pod) {
            return Err(Refusal::ImageNotPinned);
        }
        let restarts = pods::container_status(pod, ENGINE).map_or(0, |c| c.restart_count);
        if engine_start != restarts {
            return Err(Refusal::StaleEngine(restarts));
        }
        Ok(assignment)
    }

    /// For storage and credits: the delegation to hand back without minting, or a refusal, or
    /// `None` to mint a fresh one.
    fn reuse(
        &self,
        uid: &str,
        kind: Kind,
        assignment: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, Refusal> {
        let interval = match kind {
            Kind::StorageDelegation => STORAGE_INTERVAL,
            Kind::CreditsDelegation => CREDITS_INTERVAL,
            _ => return Ok(None),
        };
        let interval = chrono::Duration::from_std(interval).unwrap_or(chrono::Duration::MAX);
        let minted = self.minted.lock();
        let Some(last) = minted.get(&(uid.to_owned(), kind)) else {
            return Ok(None);
        };
        // a claim names one assignment: another engine start gets its own
        if kind == Kind::CreditsDelegation && last.assignment != assignment {
            return Ok(None);
        }
        if now - last.at >= interval {
            return Ok(None);
        }
        if last.expires - now > REUSE_MIN_LEFT {
            return Ok(Some(last.envelope.clone()));
        }
        let wait = (last.at + interval - now).num_seconds().max(1);
        Err(Refusal::RateLimited(u64::try_from(wait).unwrap_or(1)))
    }

    fn remember(
        &self,
        uid: &str,
        kind: Kind,
        envelope: &str,
        assignment: &str,
        now: DateTime<Utc>,
        ttl: Duration,
    ) {
        let mut minted = self.minted.lock();
        minted.retain(|_, m| m.expires > now);
        minted.insert(
            (uid.to_owned(), kind),
            Minted {
                envelope: envelope.to_owned(),
                assignment: assignment.to_owned(),
                at: now,
                expires: now + chrono::Duration::from_std(ttl).unwrap_or(chrono::Duration::MAX),
            },
        );
    }

    async fn mint(
        &self,
        token: &str,
        peer: Option<std::net::IpAddr>,
        request: MintRequest,
    ) -> Result<Value, Refusal> {
        let (name, uid) = self.resolve(token, peer).await?;
        if let Err(denial) = self.bucket.reserve(&uid, 1) {
            let secs = match denial {
                RateLimitDenial::RetryAfter(d) => d.as_secs().max(1),
                RateLimitDenial::CostExceedsCapacity => REFILL.as_secs(),
            };
            return Err(Refusal::RateLimited(secs));
        }
        let pod = self.pods.get(&name).await.map_err(|error| {
            tracing::warn!(%error, "reading the caller's pod");
            Refusal::Upstream
        })?;
        let assignment = self.authorize(pod.as_ref(), &uid, request.engine_start)?;
        let scope = DelegationScope {
            world: assignment.location(),
            scene_id: assignment.entity_hash.clone(),
            parcel: assignment.base_parcel.to_string(),
        };
        if !is_claim_world(&scope.world)
            || !is_claim_scene_id(&scope.scene_id)
            || !is_claim_parcel(&scope.parcel)
        {
            return Err(Refusal::NotAssigned);
        }
        let now = Utc::now();
        let credits_assignment = format!("{}:{}", assignment.execution_id, request.engine_start);
        let mut reused = HashMap::new();
        for kind in &request.want {
            if let Some(envelope) = self.reuse(&uid, *kind, &credits_assignment, now)? {
                reused.insert(*kind, envelope);
            }
        }
        match self
            .content
            .activity(
                &assignment.location(),
                &assignment.entity_hash,
                assignment.base_parcel,
            )
            .await
        {
            // Minted only over the parcels the server holds the scene at: a pod given other
            // parcels (or a base outside them) is not the scene's.
            Ok(Activity::Active { footprint }) => {
                let mut held = footprint;
                let mut given = assignment.parcels.clone();
                held.sort();
                given.sort();
                given.dedup();
                if held != given {
                    return Err(Refusal::NotAssigned);
                }
            }
            Ok(Activity::Misplaced) => return Err(Refusal::NotAssigned),
            Ok(Activity::Superseded { .. }) => return Err(Refusal::Superseded),
            Ok(Activity::Vacant) => {
                tracing::warn!(
                    scene = assignment.entity_hash,
                    "nothing is active at the scene's base parcel; not minting"
                );
                return Err(Refusal::Upstream);
            }
            Err(error) => {
                tracing::warn!(%error, "re-checking the entity before minting");
                return Err(Refusal::Upstream);
            }
        }
        let mut out = Map::new();
        out.insert("v".into(), json!(1));
        out.insert("sceneId".into(), json!(assignment.entity_hash));
        for kind in &request.want {
            let minted = self
                .mint_one(*kind, &assignment, &scope, &uid, &request, &reused, now)
                .await;
            metrics::mint(kind.label(), minted.is_ok());
            let (field, value) = minted?;
            out.insert(field.into(), value);
        }
        let kinds: Vec<&str> = request.want.iter().map(|k| k.label()).collect();
        tracing::info!(pod_uid = uid, ?kinds, "minted");
        Ok(Value::Object(out))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the request's pieces, checked once in `mint`"
    )]
    async fn mint_one(
        &self,
        kind: Kind,
        assignment: &Assignment,
        scope: &DelegationScope,
        uid: &str,
        request: &MintRequest,
        reused: &HashMap<Kind, String>,
        now: DateTime<Utc>,
    ) -> Result<(&'static str, Value), Refusal> {
        let credits_assignment = format!("{}:{}", assignment.execution_id, request.engine_start);
        let delegation = |ttl: Duration, credits: bool| -> Result<String, Refusal> {
            if let Some(envelope) = reused.get(&kind) {
                return Ok(envelope.clone());
            }
            let (envelope, bound) = if credits {
                (
                    mint_credits_envelope(&self.key, scope, &credits_assignment, ttl, now),
                    credits_assignment.as_str(),
                )
            } else {
                (mint_envelope(&self.key, scope, ttl, now), "")
            };
            let envelope = envelope.map_err(|_| Refusal::Upstream)?;
            self.remember(uid, kind, &envelope, bound, now, ttl);
            Ok(envelope)
        };
        Ok(match kind {
            Kind::RoomAdapter => {
                let adapter = self
                    .gatekeeper
                    .server_adapter(&self.adapter_realm(assignment), &assignment.entity_hash)
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "minting the room adapter");
                        match error {
                            GatekeeperError::Refused(_) => {
                                metrics::read_failure("adapter_refused");
                                Refusal::AdapterRefused
                            }
                            GatekeeperError::Unavailable(_) => {
                                metrics::read_failure("adapter");
                                Refusal::Upstream
                            }
                        }
                    })?;
                ("roomAdapter", json!(adapter))
            }
            Kind::StorageDelegation => (
                "storageDelegation",
                json!(delegation(self.storage_ttl, false)?),
            ),
            Kind::CreditsDelegation => (
                "creditsDelegation",
                json!({
                    "assignment": credits_assignment.as_str(),
                    "delegation": delegation(self.credits_ttl, true)?,
                }),
            ),
            Kind::PulseGrant => {
                let session = request.engine_address.as_deref().unwrap_or_default();
                let grant = crate::grant::sign(
                    &self.key,
                    &assignment.realm,
                    &assignment.entity_hash,
                    session,
                    &assignment.parcels,
                    now,
                )
                .map_err(|error| {
                    tracing::error!(%error, "signing the Pulse grant");
                    Refusal::Internal
                })?;
                ("pulseGrant", json!(grant))
            }
        })
    }
}

/// Exactly the `engine` container and the `supervisor` native sidecar, and no ephemeral
/// container.
pub fn as_created(pod: &Pod) -> bool {
    let Some(spec) = pod.spec.as_ref() else {
        return false;
    };
    let names = |c: &[k8s_openapi::api::core::v1::Container]| {
        c.iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    };
    let init = spec.init_containers.as_deref().unwrap_or_default();
    names(&spec.containers) == [ENGINE]
        && names(init) == [SUPERVISOR]
        && init[0].restart_policy.as_deref() == Some("Always")
        && spec.ephemeral_containers.as_ref().is_none_or(Vec::is_empty)
}

/// The pod's engine and supervisor images are pinned by digest and still the ones recorded on it
/// at creation.
pub fn images_as_recorded(pod: &Pod) -> bool {
    let Some((engine, supervisor)) = pods::recorded_images(pod) else {
        return false;
    };
    pinned_image(engine).is_ok()
        && pinned_image(supervisor).is_ok()
        && pods::container_image(pod, ENGINE) == Some(engine)
        && pods::container_image(pod, SUPERVISOR) == Some(supervisor)
}

/// The request body, or `bad-request`.
pub fn parse_request(body: &[u8]) -> Result<MintRequest, Refusal> {
    if body.len() > MAX_REQUEST_BYTES {
        return Err(Refusal::PayloadTooLarge);
    }
    let request: MintRequest = serde_json::from_slice(body).map_err(|_| Refusal::BadRequest)?;
    let mut seen = std::collections::HashSet::new();
    if request.v != 1
        || request.want.is_empty()
        || !request.want.iter().all(|k| seen.insert(*k))
        || request.engine_start < 0
    {
        return Err(Refusal::BadRequest);
    }
    if request.want.contains(&Kind::PulseGrant)
        && request
            .engine_address
            .as_deref()
            .and_then(crate::grant::session_address)
            .is_none()
    {
        return Err(Refusal::BadRequest);
    }
    Ok(request)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= MAX_TOKEN_BYTES)
}

/// `application/json`, with or without parameters.
fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
}

async fn handle(State(minter): State<Arc<Minter>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Some(token) = bearer(&parts.headers) else {
        return Refusal::Unauthenticated.into_response();
    };
    if !is_json(&parts.headers) {
        return Refusal::UnsupportedMediaType.into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(Body::new(body), MAX_REQUEST_BYTES).await else {
        return Refusal::PayloadTooLarge.into_response();
    };
    let parsed = match parse_request(&bytes) {
        Ok(parsed) => parsed,
        Err(refusal) => return refusal.into_response(),
    };
    let peer = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0.ip());
    match minter.mint(token, peer, parsed).await {
        Ok(body) => no_store((StatusCode::OK, axum::Json(body)).into_response()),
        Err(refusal) => refusal.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_strictly() {
        let ok = parse_request(
            br#"{"v":1,"want":["room-adapter","pulse-grant"],"engineAddress":"0x0000000000000000000000000000000000000001","engineStart":0}"#,
        )
        .unwrap();
        assert_eq!(ok.want, [Kind::RoomAdapter, Kind::PulseGrant]);
        for bad in [
            &br#"{"v":2,"want":["room-adapter"],"engineStart":0}"#[..],
            br#"{"v":1,"want":[],"engineStart":0}"#,
            br#"{"v":1,"want":["room-adapter","room-adapter"],"engineStart":0}"#,
            br#"{"v":1,"want":["scene"],"engineStart":0}"#,
            br#"{"v":1,"want":["pulse-grant"],"engineStart":0}"#,
            br#"{"v":1,"want":["pulse-grant"],"engineAddress":"0x12","engineStart":0}"#,
            br#"{"v":1,"want":["room-adapter"],"engineStart":-1}"#,
            b"not json",
        ] {
            assert_eq!(
                parse_request(bad).unwrap_err(),
                Refusal::BadRequest,
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let mut big = br#"{"v":1,"want":["room-adapter"],"engineStart":0,"x":""#.to_vec();
        big.resize(MAX_REQUEST_BYTES + 1, b'a');
        assert_eq!(parse_request(&big).unwrap_err(), Refusal::PayloadTooLarge);
    }

    #[test]
    fn refusals_carry_the_contract_status() {
        for (r, s, c) in [
            (Refusal::BadRequest, 400, "bad-request"),
            (Refusal::PayloadTooLarge, 413, "payload-too-large"),
            (Refusal::UnsupportedMediaType, 415, "unsupported-media-type"),
            (Refusal::Unauthenticated, 401, "unauthenticated"),
            (Refusal::NotAssigned, 403, "not-assigned"),
            (Refusal::ImageNotPinned, 403, "image-not-pinned"),
            (Refusal::AdapterRefused, 403, "adapter-refused"),
            (Refusal::Terminating, 409, "terminating"),
            (Refusal::StaleEngine(2), 409, "stale-engine"),
            (Refusal::Superseded, 409, "superseded"),
            (Refusal::RateLimited(3), 429, "rate-limited"),
            (Refusal::Internal, 500, "internal-error"),
            (Refusal::Upstream, 503, "upstream-unavailable"),
        ] {
            assert_eq!((r.status().as_u16(), r.code()), (s, c));
            assert_eq!(
                r.into_response().headers()[header::CACHE_CONTROL],
                "no-store"
            );
        }
        let response = Refusal::RateLimited(7).into_response();
        assert_eq!(response.headers()[header::RETRY_AFTER], "7");
        let response = Refusal::Upstream.into_response();
        assert_eq!(response.headers()[header::RETRY_AFTER], "5");
        let response = Refusal::Unauthenticated.into_response();
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
}
