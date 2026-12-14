//! The community and friendship REST surface unity-explorer calls as
//! `social-api` (`/v1/communities`, `/v2/communities`, members, roles, bans,
//! requests, invites, posts, places, the active voice-chat listing, mutes,
//! friends and their plaintext messages, referral progress, the operator
//! admin and moderation listings), over `social.*` and the ONE pool, blob
//! store and outbound client.
//!
//! Authorization is the old service's, route for route: the ADR-44 signed
//! fetch (`auth`), the membership tier and capability matrix
//! (`crate::identity`, read through `standing`), the ban semantics
//! (a banned wallet has no member row; a re-ban reactivates), the admin
//! bearer and the global-moderator allow-list. The federation envelopes each
//! write route also accepts, the federation log and its content routes are
//! `fed` (over `crate::fed`). A member who leaves, is banned or is kicked from a
//! private community leaves its voice room ([`State::evict_from_private_community_voice`]
//! through the [`VoiceEviction`] the comms module attaches in `main`). The
//! `onlyOnline` member filter reads the wallet topology (Pulse islands and World
//! rooms) the social RPC's connectivity stream reads, attached in `serve`
//! ([`State::set_topology`]).
//!
//! Mount it twice: at the root (the old `social-api.decentraland.org` host
//! paths) and nested under `/social-api` (the gateway prefix); the
//! signed-fetch check accepts a signature over either path.

pub mod auth;
pub mod copies;
pub mod cors;
pub mod dto;
pub mod features;
pub mod fed;
pub mod friendship;
pub mod http;
pub mod mirror;
pub mod profiles;
pub mod queries;
pub mod ranking;
pub mod standing;
pub mod thumbnail;
pub mod validate;

pub mod admin;
#[allow(
    clippy::module_inception,
    reason = "named after v1 rest/handlers/communities.rs, the file its `from:` header maps"
)]
mod communities;
pub mod compliance;
mod friends;
mod members;
mod mutes;
mod places;
mod posts;
pub mod referral;
mod referral_slack;
mod requests;
pub(crate) mod voice;
mod write_support;

#[cfg(test)]
pub(crate) mod test_names;
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "test fixtures use small literal values"
)]
#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::shared::routing::{erase, get, post};
use axum::Router;
use axum::extract::{DefaultBodyLimit, OriginalUri};
use axum::http::HeaderMap;
use sqlx::PgPool;

use crate::auth::eip1654::Eip1654Validator;
use crate::shared::fleet_limit::FleetLimiter;
use crate::storage::Storage;
use crate::{Address, CommunityId};

use auth::SignedPath;
use http::CommError;
use profiles::ProfilesCache;

/// The old `catalyrst-communities` service's settings. `main.rs` fills it
/// from `Config`; every field maps to one env name (in the doc of each).
#[derive(Clone, Debug)]
pub struct Settings {
    pub http_max_request_body_bytes: usize,
    /// `COMMUNITIES_ADMIN_TOKEN` (the old service's `API_ADMIN_TOKEN`):
    /// bearer of the admin listing/suspend routes, the managed-communities
    /// and member-communities-by-ids lookups and the privacy bypass of the
    /// members listing. Unset refuses them all.
    pub admin_token: Option<String>,
    /// `COMMUNITIES_GLOBAL_MODERATORS`: comma-separated wallets allowed on
    /// `GET /v1/moderation/communities`.
    pub global_moderators: Vec<Address>,
    pub features: features::Settings,
    pub compliance: compliance::Settings,
    /// `RESTRICTED_NAMES`: comma-separated community names refused on
    /// create/rename, compared through `validate::fold_name_for_comparison`
    /// (stored here already folded).
    pub restricted_names: Vec<String>,
    /// `COMMUNITIES_CDN_URL` (the old `CDN_URL`), default `PUBLIC_URL`: the
    /// base of `thumbnailUrl`; this node serves the thumbnail at
    /// `/social/communities/{id}/raw-thumbnail.png` under it. Emitted URLs
    /// carry `?v=<hash>`, so a caching CDN must key on `v` only and strip
    /// other query parameters.
    pub cdn_url: String,
    /// Where profile pictures are served (`profiles::FaceUrls`).
    pub faces: profiles::FaceUrls,
    /// `COMMUNITIES_PLACES_OWNERSHIP_CHECK` (default true: upstream's
    /// `validateOwnership` always asks the places API, `PLACES_API_URL` being
    /// required): places added to a community must be owned by the caller
    /// according to the mirrored places catalogue (`explore.place_indexed`, a
    /// module read instead of the old HTTP hop to the places API).
    pub places_ownership_check: bool,
    /// `COMMUNITIES_MIRROR_INTERVAL_SECS` (3600): a copy is stale after
    /// twice it (`as_of::stale_after`).
    pub mirror_interval: std::time::Duration,
    pub referral: referral::Settings,
}

impl Settings {
    /// Folds the restricted names the way the comparison does.
    pub fn restricted_names_from(raw: &str) -> Vec<String> {
        raw.split(',')
            .map(validate::fold_name_for_comparison)
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// Lowercases and validates the moderator list; a malformed entry is
    /// dropped with a warning rather than silently matching nothing.
    pub fn global_moderators_from(raw: &str) -> Vec<Address> {
        raw.split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|s| match Address::parse(s) {
                Ok(a) => Some(a),
                Err(e) => {
                    tracing::warn!(entry = %s, error = %e, "COMMUNITIES_GLOBAL_MODERATORS: dropping a malformed address");
                    None
                }
            })
            .collect()
    }

    pub fn for_tests() -> Self {
        Self {
            http_max_request_body_bytes: 1024 * 1024,
            admin_token: None,
            global_moderators: Vec::new(),
            features: features::Settings::default(),
            compliance: compliance::Settings::default(),
            restricted_names: Vec::new(),
            cdn_url: "http://cdn.test".to_string(),
            faces: profiles::FaceUrls::new(None, "http://127.0.0.1:9/profile-images/", false),
            places_ownership_check: true,
            mirror_interval: std::time::Duration::from_secs(3600),
            referral: referral::Settings::for_tests(),
        }
    }
}

pub struct State {
    pub pool: PgPool,
    pub storage: Arc<Storage>,
    pub settings: Settings,
    /// Contract-wallet (EIP-1654) signature check for signed-fetch chains;
    /// `None` reads such chains as unverifiable.
    pub eip1654: Option<Arc<dyn Eip1654Validator>>,
    pub profiles: ProfilesCache,
    pub referral: Arc<referral::Referral>,
    /// The wallet topology (Pulse islands and World rooms), attached with the
    /// social RPC's (`serve`): who `onlyOnline` counts as online. Unattached, no one is.
    pub topology: std::sync::OnceLock<Arc<crate::comms::topology::Topology>>,
    /// One DAPPS document shared by moderator, compliance and referral decisions.
    pub flags: Arc<crate::explore::api::feature_flags::Snapshot>,
    analytics: std::sync::OnceLock<crate::analytics::Analytics>,
    compliance: std::sync::OnceLock<Result<compliance::Adapter, String>>,
    /// `POST /v1/friends/{peer}/messages`: 60 sends per signer per minute,
    /// the old service's `RateLimiter::new(60, 60s)`, one budget for the
    /// node. Each admitted send charges the shared bucket in the database;
    /// a signer past this process's own budget gets 429 without that write.
    pub dm_limiter: FleetLimiter,
    /// The comms module's voice-room kick, attached once comms is up.
    pub voice: std::sync::OnceLock<Arc<dyn VoiceEviction>>,
    /// The worlds module's re-admission on a membership exit, attached in `serve`.
    pub worlds: std::sync::OnceLock<Arc<dyn WorldAccessRevocation>>,
    /// The social RPC's fan-out, attached in `serve`: membership changes and
    /// deletions reach the open community-member connectivity streams.
    pub updates: std::sync::OnceLock<crate::rpc::pubsub::PubSub>,
    /// The node's DCL NAME source, attached by `serve`. Profile claims are
    /// user-authored and cannot establish NAME ownership.
    pub name_authority: std::sync::OnceLock<Arc<dyn crate::chain_index::names::NameAuthority>>,
    /// Explore's explorer-flags document, attached once explore is up: the official wallets
    /// (`features::official_wallets`). Unattached, no post is official.
    pub explorer_flags: std::sync::OnceLock<Arc<crate::explore::api::feature_flags::Snapshot>>,
    /// The communities mirror's upstream, set when its job is attached: the
    /// listing then answers that mirror's copy ([`copies`]).
    pub mirror_source: std::sync::OnceLock<String>,
    pub pass_markers: copies::Markers,
    pub sources: copies::Sources,
    /// The node's ONE explore state (`serve` builds it on the same pool): the
    /// community places read its destinations in process.
    pub explore: crate::explore::SharedState,
}

/// Removes a wallet from a community's voice room (the old gatekeeper's
/// `DELETE /community-voice-chat/{id}/users/{address}`).
pub trait VoiceEviction: Send + Sync {
    fn presence_config(&self) -> crate::comms::gatekeeper::voice::db::VoiceDbConfig {
        Default::default()
    }
    fn evict<'a>(
        &'a self,
        community_id: CommunityId,
        target: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<(), String>>;
}

/// The gatekeeper's eviction (upstream #482): the same removal as its
/// `DELETE /community-voice-chat/{id}/users/{address}`.
impl VoiceEviction for crate::comms::gatekeeper::CommsState {
    fn presence_config(&self) -> crate::comms::gatekeeper::voice::db::VoiceDbConfig {
        crate::comms::gatekeeper::voice::rooms::VoiceRooms::presence_config(self)
    }
    fn evict<'a>(
        &'a self,
        community_id: CommunityId,
        target: &'a str,
    ) -> futures::future::BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if !self.livekit.configured {
                return Err("LiveKit is not configured".to_string());
            }
            crate::comms::gatekeeper::voice::kick_from_community_room(
                self,
                community_id,
                &target.to_lowercase(),
            )
            .await
            .map_err(|e| format!("{e:?}"))
        })
    }
}

/// Re-decides world admission when a community membership ends: worlds
/// whose allow-list names the community kick wallets it no longer admits.
/// Both return at once; the re-decision runs detached from the caller.
pub trait WorldAccessRevocation: Send + Sync {
    fn member_removed(&self, community_id: CommunityId, member: &Address);
    /// Deleted, suspended or deactivated: it admits nobody.
    fn community_closed(&self, community_id: CommunityId);
}

pub type SharedState = Arc<State>;

const DM_SENDS_PER_MINUTE: u32 = 60;

impl State {
    /// `http` is the process's outbound client.
    pub fn new(
        pool: PgPool,
        storage: Arc<Storage>,
        settings: Settings,
        eip1654: Option<Arc<dyn Eip1654Validator>>,
        http: &crate::http::Outbound,
        explore: crate::explore::SharedState,
    ) -> Self {
        let referral = Arc::new(referral::Referral::new(
            pool.clone(),
            http.clone(),
            settings.referral.clone(),
        ));
        Self::with_referral(pool, storage, settings, eip1654, explore, referral)
    }

    /// As [`State::new`] over the process's one `referral`, which comms also
    /// credits logins to.
    pub fn with_referral(
        pool: PgPool,
        storage: Arc<Storage>,
        settings: Settings,
        eip1654: Option<Arc<dyn Eip1654Validator>>,
        explore: crate::explore::SharedState,
        referral: Arc<referral::Referral>,
    ) -> Self {
        let profiles = ProfilesCache::new(pool.clone(), settings.faces.clone());
        let dm_limiter = FleetLimiter::new(
            "social.dm_sends",
            DM_SENDS_PER_MINUTE,
            std::time::Duration::from_secs(60),
        );
        Self {
            pool,
            storage,
            settings,
            eip1654,
            profiles,
            referral,
            topology: std::sync::OnceLock::new(),
            flags: Arc::new(crate::explore::api::feature_flags::Snapshot::empty()),
            analytics: std::sync::OnceLock::new(),
            compliance: std::sync::OnceLock::new(),
            dm_limiter,
            voice: std::sync::OnceLock::new(),
            worlds: std::sync::OnceLock::new(),
            updates: std::sync::OnceLock::new(),
            name_authority: std::sync::OnceLock::new(),
            explorer_flags: std::sync::OnceLock::new(),
            mirror_source: std::sync::OnceLock::new(),
            pass_markers: copies::Markers::new(copies::MARKER_TTL),
            sources: copies::Sources::bounded(copies::MARKER_TTL, copies::SOURCES_CAP),
            explore,
        }
    }

    /// An explore state on `pool` for the tests' communities state: its
    /// catalogue reads only, never `spawn_jobs`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn explore_for_tests(pool: &PgPool) -> crate::explore::SharedState {
        Arc::new(crate::explore::ExploreState::new(
            pool.clone(),
            crate::explore::Settings::for_tests(),
            None,
        ))
    }

    /// One configured analytics adapter shared with voice through this State.
    pub fn set_analytics(&self, analytics: crate::analytics::Analytics) {
        let _ = self.analytics.set(analytics);
    }

    pub(crate) fn fire_analytics(&self, event: &str, properties: serde_json::Value) {
        if let Some(analytics) = self.analytics.get() {
            analytics.fire_event(event, properties);
        }
    }

    /// Records the communities mirror's upstream (once).
    pub fn set_mirror_source(&self, base: &str) {
        let _ = self.mirror_source.set(base.to_string());
    }

    pub async fn require_signer(
        &self,
        headers: &HeaderMap,
        method: &str,
        path: &SignedPath,
    ) -> Result<Address, CommError> {
        Ok(auth::require_signer(headers, method, path, self.eip1654.as_ref()).await?)
    }

    pub async fn optional_signer(
        &self,
        headers: &HeaderMap,
        method: &str,
        path: &SignedPath,
    ) -> Option<Address> {
        auth::try_extract_signer(headers, method, path, self.eip1654.as_ref()).await
    }

    pub fn admin_bearer(&self, headers: &HeaderMap) -> bool {
        auth::admin_bearer_matches(self.settings.admin_token.as_deref(), headers)
    }

    pub fn is_global_moderator(&self, address: &Address) -> bool {
        self.settings.global_moderators.iter().any(|m| m == address)
            || self
                .flags
                .variant_values("dapps", features::GLOBAL_MODERATORS)
                .is_some_and(|values| values.iter().any(|value| value == address.as_str()))
    }

    pub fn thumbnail_url(&self, id: CommunityId) -> String {
        thumbnail_url(&self.settings.cdn_url, &id.to_string())
    }

    /// The thumbnail URL versioned by the stored hash (bare when none).
    pub fn versioned_thumbnail_url(&self, id: CommunityId, hash: Option<&str>) -> String {
        versioned_thumbnail_url(&self.settings.cdn_url, &id.to_string(), hash)
    }

    /// Attaches the comms module's voice-room kick (once).
    pub fn set_voice_eviction(&self, voice: Arc<dyn VoiceEviction>) {
        let _ = self.voice.set(voice);
    }

    pub(crate) fn voice_presence_config(
        &self,
    ) -> crate::comms::gatekeeper::voice::db::VoiceDbConfig {
        self.voice
            .get()
            .map(|voice| voice.presence_config())
            .unwrap_or_default()
    }

    /// Attaches the node's DCL NAME source (selected once, by the shop).
    pub fn set_name_authority(&self, names: Arc<dyn crate::chain_index::names::NameAuthority>) {
        let _ = self.name_authority.set(names);
    }

    /// Attaches explore's explorer-flags document, which names the official wallets (once).
    pub fn set_explorer_flags(&self, flags: Arc<crate::explore::api::feature_flags::Snapshot>) {
        let _ = self.explorer_flags.set(flags);
    }

    /// Whether `wallet` holds a DCL NAME now: the authorization of creating
    /// a community (directly or federated) and of receiving its ownership.
    /// A source that cannot establish it refuses (503), never "holds none".
    pub(crate) async fn has_owned_name(&self, wallet: &Address) -> Result<bool, CommError> {
        use crate::chain_index::names::{NamesError, Purpose};
        let names = self.name_authority.get().ok_or_else(|| {
            CommError::Status(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "no DCL NAME source on this node".into(),
            )
        })?;
        match names.owned_names(wallet.as_str(), Purpose::Authorize).await {
            Ok(answer) => Ok(!answer.value.is_empty()),
            Err(NamesError::NotEstablished(message)) => {
                tracing::warn!(%message, %wallet, "NAME ownership not established");
                Err(CommError::Status(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    message,
                ))
            }
            // A transient database fault: retryable, as the index not being
            // current is. The fault itself is for the log.
            Err(NamesError::Transient(fault)) => {
                tracing::warn!(%fault, %wallet, "NAME ownership read hit a transient fault");
                Err(CommError::Status(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "the DCL NAME source could not be read just now; retry shortly".into(),
                ))
            }
            Err(error) => {
                tracing::error!(%error, %wallet, "NAME ownership lookup failed");
                Err(CommError::Internal)
            }
        }
    }

    /// Attaches the worlds module's re-admission (once).
    pub fn set_world_access_revocation(&self, worlds: Arc<dyn WorldAccessRevocation>) {
        let _ = self.worlds.set(worlds);
    }

    /// Attaches the wallet topology (once).
    pub fn set_topology(&self, topology: Arc<crate::comms::topology::Topology>) {
        let _ = self.topology.set(topology);
    }

    /// The wallets online now, lowercased: the topology's current snapshot
    /// (shared, not copied), none when it is unattached or has expired.
    pub fn online_wallets(&self) -> Arc<std::collections::BTreeSet<String>> {
        self.topology
            .get()
            .map(|t| t.snapshot().wallets)
            .unwrap_or_default()
    }

    /// Attaches the social RPC's fan-out (once).
    pub fn set_updates(&self, updates: crate::rpc::pubsub::PubSub) {
        let _ = self.updates.set(updates);
    }

    /// A join or removal reaches the affected member as a membership change.
    /// Co-members on open connectivity streams see the corresponding roster change
    /// when membership and topology agree with it.
    pub async fn member_status_changed(
        &self,
        community_id: CommunityId,
        member: &Address,
        online: bool,
    ) {
        use crate::rpc::proto::v2::ConnectivityStatus;
        if let Some(updates) = self.updates.get() {
            let status = if online {
                ConnectivityStatus::Online
            } else {
                ConnectivityStatus::Offline
            };
            updates
                .community_member_status(
                    &self.pool,
                    community_id.as_uuid(),
                    member.as_str(),
                    status,
                )
                .await;
        }
    }

    /// A deleted community: its members on open streams hear it went
    /// OFFLINE (upstream's `COMMUNITY_DELETED_UPDATES_CHANNEL`).
    pub async fn community_deleted_update(&self, community_id: CommunityId) {
        if let Some(updates) = self.updates.get() {
            updates
                .community_deleted(&self.pool, community_id.as_uuid())
                .await;
        }
    }

    /// A wallet left, was kicked or was banned: worlds re-decide its admission.
    pub fn member_removed_from_worlds(&self, community_id: CommunityId, member: &Address) {
        if let Some(worlds) = self.worlds.get() {
            worlds.member_removed(community_id, member);
        }
    }

    /// A deleted, suspended or deactivated community stops admitting anyone
    /// to the worlds listing it.
    pub fn community_closed_to_worlds(&self, community_id: CommunityId) {
        if let Some(worlds) = self.worlds.get() {
            worlds.community_closed(community_id);
        }
    }

    /// A leave, ban or kick removes the wallet's seat in a private community's
    /// voice room. A failure is logged and never fails the membership request.
    pub async fn evict_from_private_community_voice(
        &self,
        community_id: CommunityId,
        target: &Address,
    ) {
        match queries::is_private(&self.pool, community_id).await {
            Ok(Some(true)) => match self.voice.get() {
                Some(voice) => match voice.evict(community_id, target.as_str()).await {
                    Ok(()) => {
                        tracing::info!(%community_id, %target, "kicked user from private community voice chat")
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, %community_id, %target, "failed to kick user from community voice chat")
                    }
                },
                None => {
                    tracing::warn!(%community_id, %target, room = %crate::comms::rooms::community_voice_chat_room_name(&community_id), "no voice transport attached; the private community voice seat stays")
                }
            },
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, %community_id, %target, "privacy lookup for voice eviction failed; skipping kick")
            }
        }
    }

    /// Writes a community notification whose metadata is the community's
    /// id, name and thumbnail URL (upstream's `buildThumbnailUrl`) plus
    /// `extra`; a community that cannot be read is logged and skipped.
    pub(crate) async fn notify_community_event(
        &self,
        kind: &'static str,
        key: String,
        community_id: CommunityId,
        extra: serde_json::Value,
        audience: crate::notifications::community::Audience<'_>,
    ) {
        let row: Option<(String, Option<String>)> = match sqlx::query_as(
            "SELECT c.name, t.thumbnail_hash FROM social.communities c \
             LEFT JOIN social.community_thumbnails t ON t.community_id = c.id WHERE c.id = $1",
        )
        .bind(community_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(row) => row,
            Err(error) => {
                tracing::warn!(%error, %community_id, kind, "community notification: name lookup failed");
                None
            }
        };
        let Some((name, hash)) = row else {
            return;
        };
        let mut metadata = serde_json::json!({
            "communityId": community_id.as_uuid(),
            "communityName": name,
            "thumbnailUrl": self.versioned_thumbnail_url(community_id, hash.as_deref()),
        });
        if let (Some(m), serde_json::Value::Object(extra)) = (metadata.as_object_mut(), extra) {
            m.extend(extra);
        }
        let event = crate::notifications::community::CommunityEvent {
            kind,
            key,
            community_id,
            metadata,
        };
        crate::notifications::community::notify(&self.pool, event, audience).await;
    }

    /// The old `PLACES_API_URL` `/api/destinations` ownership check as a
    /// read of the catalogue identity and its authoritative ownership: every distinct
    /// id (a place UUID or world name) must belong to the caller. Genesis ownership
    /// is resolved from LAND state rather than creator-authored metadata.
    pub async fn validate_places_ownership(
        &self,
        place_ids: &[String],
        signer: &Address,
    ) -> Result<(), CommError> {
        if place_ids.is_empty() || !self.settings.places_ownership_check {
            return Ok(());
        }
        let mut seen = std::collections::HashSet::with_capacity(place_ids.len());
        let unique: Vec<String> = place_ids
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .cloned()
            .collect();
        if !self
            .explore
            .places
            .owns_places(&unique, signer.as_str())
            .await
            .map_err(|error| {
                tracing::error!(?error, "places ownership validation failed");
                CommError::status(
                    axum::http::StatusCode::BAD_GATEWAY,
                    "failed to validate place ownership",
                )
            })?
        {
            return Err(CommError::not_authorized(format!(
                "The user {} doesn't own all the places",
                signer
            )));
        }
        Ok(())
    }
}

pub fn thumbnail_url(cdn: &str, id: &str) -> String {
    format!(
        "{}/social/communities/{}/raw-thumbnail.png",
        cdn.trim_end_matches('/'),
        id
    )
}

/// The query parameter that versions a thumbnail URL by its content hash.
pub const THUMBNAIL_VERSION_PARAM: &str = "v";

/// `thumbnail_url` plus `?v=<hash>`, so an update changes the URL; a hash
/// that is not URL-safe leaves it bare.
pub fn versioned_thumbnail_url(cdn: &str, id: &str, hash: Option<&str>) -> String {
    let url = thumbnail_url(cdn, id);
    match hash {
        Some(h) if !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric()) => {
            format!("{url}?{THUMBNAIL_VERSION_PARAM}={h}")
        }
        _ => url,
    }
}

/// The request's own path (the gateway prefix included when nested) beside
/// the route-local one the old service verified against.
pub(crate) fn signed_path(original: &OriginalUri, local: impl Into<String>) -> SignedPath {
    SignedPath::new(original.0.path().to_string(), local)
}

/// The route table of the old `catalyrst-communities` service (its
/// `openapi.rs`); an envelope body on a write route takes the federated
/// branch (`fed::envelopes`). Mount with
/// `.merge(router(state.clone())).nest("/social-api", router(state))`.
pub fn router(state: SharedState) -> Router {
    Router::new()
        .route(
            "/v1/communities",
            get(communities::get_communities).post(erase(communities::create_community)),
        )
        .route("/v2/communities", get(communities::get_communities_v2))
        .route(
            "/social/communities/{id}/raw-thumbnail.png",
            get(communities::get_raw_thumbnail),
        )
        .route(
            "/v1/communities/{id}",
            get(communities::get_community)
                .put(erase(communities::update_community))
                .patch(erase(communities::update_community_partially))
                .delete(erase(communities::delete_community)),
        )
        .route("/v2/communities/{id}", get(communities::get_community_v2))
        .route(
            "/v1/communities/{id}/members",
            get(members::get_members).post(erase(members::add_member)),
        )
        .route("/v2/communities/{id}/members", get(members::get_members_v2))
        .route(
            "/v1/communities/{id}/members/{address}",
            crate::shared::routing::delete(members::remove_member)
                .patch(erase(members::update_member_role)),
        )
        .route(
            "/v1/communities/{id}/members/{address}/bans",
            post(members::ban_member).delete(erase(members::unban_member)),
        )
        .route("/v1/communities/{id}/bans", get(members::get_bans))
        .route("/v2/communities/{id}/bans", get(members::get_bans_v2))
        .route(
            "/v1/communities/{id}/places",
            get(places::get_places).post(erase(places::add_places)),
        )
        .route(
            "/v1/communities/{id}/places/{placeId}",
            crate::shared::routing::delete(places::remove_place),
        )
        .route(
            "/v1/communities/{id}/posts",
            get(posts::get_posts).post(erase(posts::create_post)),
        )
        .route("/v2/communities/{id}/posts", get(posts::get_posts_v2))
        .route(
            "/v1/communities/{id}/posts/{postId}",
            crate::shared::routing::delete(posts::delete_post).patch(erase(posts::edit_post)),
        )
        .route(
            "/v1/communities/{id}/posts/{postId}/like",
            post(posts::like_post).delete(erase(posts::unlike_post)),
        )
        .route(
            "/v1/communities/{id}/requests",
            get(requests::get_community_requests).post(erase(requests::create_request)),
        )
        .route(
            "/v2/communities/{id}/requests",
            get(requests::get_community_requests_v2),
        )
        .route(
            "/v1/communities/{id}/requests/{requestId}",
            crate::shared::routing::patch(requests::update_request_status),
        )
        .route(
            "/v1/communities/{id}/managed",
            get(members::get_managed_communities),
        )
        .route(
            "/v1/members/{address}/communities",
            get(members::get_member_communities).post(erase(members::member_communities_by_ids)),
        )
        .route(
            "/v1/members/{address}/requests",
            get(requests::get_member_requests),
        )
        .route(
            "/v2/members/{address}/requests",
            get(requests::get_member_requests_v2),
        )
        .route("/v1/members/{address}/invites", get(requests::get_invites))
        .route(
            "/v1/community-voice-chats/active",
            get(voice::get_active_voice_chats),
        )
        .route(
            "/v1/referral-progress",
            get(referral::get_referral_progress)
                .post(erase(referral::create_referral))
                .patch(erase(referral::update_referral_signed_up)),
        )
        .route("/v1/referral-email", post(referral::add_referral_email))
        .route("/v1/client-login", post(referral::client_login))
        .route(
            "/v1/moderation/communities",
            get(admin::get_moderation_communities),
        )
        .route("/v1/admin/communities", get(admin::list_communities))
        .route(
            "/v1/admin/communities/{id}/suspend",
            post(admin::suspend_community),
        )
        .route(
            "/v1/admin/communities/{id}/unsuspend",
            post(admin::unsuspend_community),
        )
        .route(
            "/v1/mutes",
            get(mutes::get_mutes)
                .post(erase(mutes::add_mute))
                .delete(erase(mutes::remove_mute)),
        )
        .route("/v1/friends", get(friends::list_friends))
        .route(
            "/v1/friends/{peer}/messages",
            get(friends::get_messages).post(erase(friends::send_message)),
        )
        .route("/federation/communities/snapshot", get(fed::snapshot))
        .route("/federation/communities/changes", get(fed::changes))
        .route(
            "/federation/communities/content",
            post(fed::put_content).layer(DefaultBodyLimit::max(fed::MAX_CONTENT_BYTES)),
        )
        .route("/federation/communities/content/gc", post(fed::gc_content))
        .route(
            "/federation/communities/content/{hash}",
            get(fed::get_content),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            fed::envelopes,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            mirror::refuse_mirrored_writes,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            copies::gate,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::gateway_preauth,
        ))
        .layer(DefaultBodyLimit::max(1024 * 1024))
        .layer(axum::middleware::from_fn(cors::social_api_cors))
        .with_state(state)
}
