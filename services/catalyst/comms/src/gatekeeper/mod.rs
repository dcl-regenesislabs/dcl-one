//! The comms gatekeeper (the old `catalyrst-comms`, upstream
//! comms-gatekeeper), a service inside `catalyst serve`, through local calls
//! and shared SQL over the ONE pool. Eight submodules: `admission` (LiveKit
//! admission for scenes and worlds, the world mints, the Pulse relay
//! authority and the island feed), `moderation` (scene admins and bans,
//! platform bans and warnings), `voice` (private-message and
//! voice tokens, community voice rooms), `streaming` (a place's RTMP ingress
//! credential), `webhook` (the LiveKit webhook that drives presence),
//! `events` (the participant events handed to worlds), `revocation` (the
//! one entry point that evicts revoked participants from the live rooms) and
//! `reports` (the player report intake `serve` nests at `/report-user`).
//!
//! What it needs from the crates above it comes in through
//! [`crate::interfaces`]: world access, the protected wallets of a world
//! place and scene ownership from the worlds permission core
//! ([`AccessPolicy`], worlds' `Policy`, ONE instance shared with the worlds
//! routes and the scene host, where the old gatekeeper fetched the worlds
//! service's `/permissions` document over HTTP), and a world's scenes and
//! the world mints' rooms from the ONE room resolver ([`SceneIdentity`],
//! worlds' `rooms::SceneResolver`). What it offers them: the webhook's
//! participant events ([`events::RoomEventSink`], which worlds' core
//! implements), the one revocation entry point ([`CommsState::revoke`],
//! onto which worlds' core maps its permission and block revocations), the
//! social RPC's voice runtime ([`voice::rooms::VoiceRooms`],
//! implemented by [`CommsState`]) and a scene's live participants
//! (`CommsState::live_participants`, which `serve` hands Explore). Social's MLS delivery service
//! (`social::messaging`, on its own state) is mounted beside these routes
//! with its own signed-fetch and community-binding authorization.
//!
//! External runtimes stay separate processes: LiveKit's media server is
//! reached over the network (token minting works offline against the
//! configured key/secret; anything that calls its API degrades to a logged
//! best-effort side effect or an explicit 503), the LAND operators come from
//! a configured upstream through the guarded client, and nothing here can
//! take the process down. The Pulse application relay's room authority
//! (`admission::relay_authority`, `POST /internal/pulse/room-authority/v1`)
//! answers over the same permission core with the frames and the claim and
//! proof types of `protocol::room_authority`. The community-chat message
//! router (`catalyst-message-router`, its own process) fetches its join token
//! from `message_router` (`POST /internal/message-router/token/v1`, contract
//! in `shared::message_router`), so it never holds the LiveKit secret.
//! `/scene-stream-access`
//! mints a place's RTMP ingress credential (`streaming`); the Cast 2.0
//! routes (`/cast/*`, `streaming::cast`) hand out stream links and the
//! streamer, watcher and presentation-bot tokens over the same credential.
//! `/scene-screens` keeps what an admin put on each Admin Tools screen of a
//! scene, for the clients that start it later (`moderation::screens`).
//!
//! The island feed (`admission::cluster`: Pulse's cluster changes turned
//! into island credentials, the realm-lane fence of configured legacy owners) backs
//! `/island-refresh` (`admission::island_refresh`) and the relay authority's
//! island rooms. It arrives over `bus`, `serve`'s one NATS link, which the
//! state owns and the `/ws` connector shares ([`CommsState::bus`]). The
//! connector is part of the gatekeeper's process: it announces each session
//! by call ([`CommsState::announce_session`]) and the island subscriber hands
//! its sockets their islands by call (`admission::cluster::sockets`); neither
//! crosses the broker. The participant removal of the connector's kicks is
//! this state's too ([`CommsState::kick_island_participant`],
//! `admission::island_kick`), so the LiveKit secret has one holder and every
//! island token comes from the island feed. Not carried: the Prometheus
//! `/metrics` route (the cluster series record into the `metrics` facade).

pub mod admission;
pub mod auth;
pub mod bus;
pub mod errors;
pub mod events;
pub use crate::shared::livekit;
pub mod message_router;
pub mod moderation;
pub(crate) mod removal;
pub mod removed_places;
pub mod reports;
pub mod revocation;
pub(crate) mod room_metadata;
pub mod streaming;
pub mod voice;
pub mod webhook;

#[cfg(test)]
mod tests;

use parking_lot::Mutex;
use std::sync::{Arc, Weak};
use std::time::Duration;

use crate::shared::routing::{delete, erase, get, patch, post, put};
use anyhow::{Context, anyhow};
use axum::Router;
use sqlx::PgPool;

use crate::Address;
use crate::auth::eip1654::Eip1654Validator;
use crate::http::Outbound;
use crate::interfaces::{AccessPolicy, SceneIdentity};
use crate::jobs::{Jobs, PeriodicCfg};
use crate::shared::cors;
use crate::shared::nul_guard;
use events::RoomEventSink;

pub use errors::ApiError;
pub use moderation::store::Moderation;
pub use revocation::RoomRevocation;
pub use voice::db::{VoiceDb, VoiceDbConfig};

/// The raw settings as `Config` (or the process environment) carries them,
/// before resolution. `Settings::resolve` turns them into the checked shape.
#[derive(Debug, Clone, Default)]
pub struct RawSettings {
    /// `LIVEKIT_HOST`: both the signaling URL and the API base derive from it.
    pub livekit_host: String,
    /// `LIVEKIT_API_HOST`: the API base this process calls when it differs.
    pub livekit_api_host: Option<String>,
    /// `LIVEKIT_LIVE_PARTICIPANTS_API_URL`: operator declaration of a live
    /// participant reader. Default unknown; changing endpoint requires new evidence.
    pub livekit_live_participants_api_url: Option<String>,
    /// `LIVEKIT_WS_URL`: the client-facing signaling URL when it differs.
    pub livekit_ws_url: Option<String>,
    pub livekit_api_key: String,
    pub livekit_api_secret: String,
    /// `LIVEKIT_ALLOW_DEV_CREDS`: boot on devkey/devsecret (tokens parse
    /// locally, no real SFU accepts them).
    pub livekit_allow_dev_creds: bool,
    /// `PRIVATE_MESSAGES_ROOM_ID` (default `private-messages`).
    pub private_messages_room_id: String,
    /// `AUTHORITATIVE_SERVER_ADDRESS`: the one wallet that may mint the host
    /// token and read `/v1/scene-rooms`; unset refuses the mint and makes the reads 503.
    pub authoritative_server_address: Option<String>,
    /// `MODERATOR_TOKEN`: the bearer of the user-moderation routes.
    pub moderator_token: Option<String>,
    /// `PLATFORM_USER_MODERATORS`: comma/space-separated moderator wallets,
    /// read only while no `platform_user_moderators` flag document is held.
    pub moderator_addresses: String,
    /// `COMMS_GATEKEEPER_AUTH_TOKEN`: the platform service token in front of
    /// the voice routes and the world ban-status route; unset answers 503.
    pub gatekeeper_auth_token: Option<String>,
    /// `COMMS_LAND_OPERATORS_URL`: a lambdas base whose
    /// `/parcels/{x}/{y}/operators` protects LAND owners/operators from scene
    /// bans (the old `LAMBDAS_URL`), read only when the permission core has
    /// no land-authz index attached (`catalyst serve` always attaches it);
    /// unset there protects none (the old degraded mode without a places
    /// database).
    pub land_operators_url: Option<String>,
    /// `LEASE_AUTHORIZATIONS_URL`: the linker-server lease document; unset
    /// lists no lease holder.
    pub lease_authorizations_url: Option<String>,
    /// Whether lease entries marked `onlyDev` count (only on a Sepolia `ETH_NETWORK`).
    pub lease_dev_entries: bool,
    /// `VOICE_CHAT_CONNECTION_INTERRUPTED_TTL` (ms, default 300000).
    pub voice_connection_interrupted_ttl_ms: i64,
    /// `VOICE_CHAT_INITIAL_CONNECTION_TTL` (ms, default 300000).
    pub voice_initial_connection_ttl_ms: i64,
    /// `COMMUNITY_VOICE_CHAT_NO_MODERATOR_TTL` (ms, default 300000).
    pub community_voice_no_moderator_ttl_ms: i64,
    /// `VOICE_CHAT_EXPIRED_BATCH_SIZE` (default 50).
    pub voice_expired_batch_size: i64,
    /// `REPORT_EVIDENCE_DAILY_MIB` (default 2048): the node-wide bound of
    /// the player report intake.
    pub report_evidence_daily_mib: u32,
    /// `CAST2_URL`: the Cast 2.0 web app the stream and watcher links name;
    /// empty uses upstream's default.
    pub cast2_url: String,
    /// `COMMIT_HASH` for `/status`.
    pub commit_hash: Option<String>,
    /// `ALLOW_LOCAL_PREVIEW`: a local preview scene (a `b64-` id or a
    /// `preview`/`localpreview` realm) gets a Genesis scene token without a
    /// deployed scene behind it.
    pub allow_local_preview: bool,
    /// `REALM_NAME`: this node's Genesis City realm name (default `main`).
    pub realm_name: Option<String>,
}

const BAN_REMOVAL_JOB: &str = "comms-livekit-ban-removal";
const STREAMING_CLEANUP_JOB: &str = "comms-streaming-cleanup";
const PLACE_REMOVAL_JOB: &str = "comms-place-removal";
const VOICE_EXPIRATION_JOB: &str = "comms-voice-expiration";

const WEBHOOK_COMPACTION_JOB: &str = "comms-webhook-compaction";

/// Every serve can compact shared webhook receipts. The other cleanup leases
/// also need a replica configured to perform their media operations.
pub fn standby_cleanup_jobs(media_cleanup: bool) -> &'static [&'static str] {
    if media_cleanup {
        &[
            WEBHOOK_COMPACTION_JOB,
            BAN_REMOVAL_JOB,
            STREAMING_CLEANUP_JOB,
            PLACE_REMOVAL_JOB,
            VOICE_EXPIRATION_JOB,
        ]
    } else {
        &[WEBHOOK_COMPACTION_JOB]
    }
}

impl RawSettings {
    /// The old binary's defaults for everything but the credentials.
    pub fn defaults() -> Self {
        Self {
            livekit_host: "livekit.local".to_string(),
            private_messages_room_id: "private-messages".to_string(),
            voice_connection_interrupted_ttl_ms: 300_000,
            voice_initial_connection_ttl_ms: 300_000,
            community_voice_no_moderator_ttl_ms: 300_000,
            voice_expired_batch_size: 50,
            report_evidence_daily_mib: 2048,
            ..Default::default()
        }
    }
}

pub use crate::shared::livekit::LiveKit;

#[derive(Clone)]
pub struct Settings {
    pub livekit: LiveKit,
    /// Resolved endpoint-specific live-reader capability; never inferred from a hostname.
    pub livekit_live_participants_api_url: Option<String>,
    pub private_messages_room_id: String,
    pub authoritative_server_address: Option<Address>,
    pub moderator_token: Option<String>,
    pub moderator_addresses: Vec<Address>,
    pub gatekeeper_auth_token: Option<String>,
    /// Read by `serve` into the permission core's `LandOperatorsReader`
    /// (the ONE reader comms and the storage routes share).
    pub land_operators_url: Option<String>,
    /// The lease document [`admission::scene::get_lease_holders_for_parcels`] reads;
    /// `None` lists no lease holder and fetches nothing.
    pub lease_authorizations_url: Option<String>,
    /// Whether lease entries marked `onlyDev` count; false on a production node.
    pub lease_dev_entries: bool,
    pub voice: VoiceDbConfig,
    /// Declared evidence bytes the player report intake accepts in 24 hours
    /// from all wallets and addresses ([`reports`]). The value is the
    /// operator's policy, not a measurement.
    pub report_evidence_daily_bytes: i64,
    /// The Cast 2.0 web app base of the stream links, no trailing slash.
    pub cast2_url: String,
    pub commit_hash: Option<String>,
    /// Local preview scenes skip the Genesis deployment check (`ALLOW_LOCAL_PREVIEW`).
    pub allow_local_preview: bool,
    /// This node's Genesis City realm name: never read as a world's label.
    pub realm_name: String,
}

/// Masks the moderator and gatekeeper tokens (the LiveKit secret is masked
/// by [`LiveKit`]'s own `Debug`).
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("livekit", &self.livekit)
            .field("private_messages_room_id", &self.private_messages_room_id)
            .field(
                "authoritative_server_address",
                &self.authoritative_server_address,
            )
            .field(
                "moderator_token",
                &self.moderator_token.as_ref().map(|_| "<set>"),
            )
            .field("moderator_addresses", &self.moderator_addresses)
            .field(
                "gatekeeper_auth_token",
                &self.gatekeeper_auth_token.as_ref().map(|_| "<set>"),
            )
            .field("land_operators_url", &self.land_operators_url)
            .field("lease_authorizations_url", &self.lease_authorizations_url)
            .field("lease_dev_entries", &self.lease_dev_entries)
            .field("voice", &self.voice)
            .field(
                "report_evidence_daily_bytes",
                &self.report_evidence_daily_bytes,
            )
            .field("cast2_url", &self.cast2_url)
            .field("commit_hash", &self.commit_hash)
            .field("allow_local_preview", &self.allow_local_preview)
            .finish()
    }
}

fn parse_moderator_addresses(raw: &str) -> Vec<Address> {
    raw.split([',', ' ', '\n'])
        .filter_map(|s| Address::parse(s).ok())
        .collect()
}

/// A configured upstream: http(s) and, so the guarded client can reach it, a
/// public host (a loopback test stub is admitted by the client's own
/// `allowing_private_hosts`, never by this check).
fn upstream_url(var: &str, raw: Option<&str>) -> anyhow::Result<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let trimmed = raw.trim_end_matches('/');
    let parsed = url::Url::parse(trimmed).with_context(|| format!("{var} is not a URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(anyhow!("{var} must be an http(s) URL"));
    }
    Ok(Some(trimmed.to_string()))
}

impl Settings {
    fn declares_live_participant_reads(&self, livekit: &LiveKit) -> bool {
        livekit.configured
            && self
                .livekit_live_participants_api_url
                .as_deref()
                .is_some_and(|endpoint| {
                    endpoint.trim_end_matches('/') == livekit.api_url.trim_end_matches('/')
                })
    }

    /// Require the operator's endpoint-bound declaration before durable webhook
    /// admission is enabled. This does not inspect the remote server's mode.
    pub fn validate_webhook_startup(&self, social_writes_enabled: bool) -> anyhow::Result<()> {
        if social_writes_enabled
            && self.livekit.configured
            && !self.declares_live_participant_reads(&self.livekit)
        {
            return Err(anyhow!(
                "durable LiveKit webhook admission requires LIVEKIT_LIVE_PARTICIPANTS_API_URL to match the resolved RoomService API URL (LIVEKIT_API_HOST or LIVEKIT_HOST); verify api.enable_psrpc_for_get_list_participants=true on the self-hosted LiveKit deployment before declaring that endpoint (URL equality does not verify its mode)"
            ));
        }
        Ok(())
    }

    /// Checks the credentials the way the old binary did at startup: unset or
    /// placeholder LiveKit credentials refuse to start unless the dev opt-in
    /// is set; a non-wallet authoritative address is refused.
    pub fn resolve(raw: RawSettings) -> anyhow::Result<Self> {
        let (api_key, api_secret, configured) = match livekit::resolve_creds(
            raw.livekit_api_key.clone(),
            raw.livekit_api_secret.clone(),
            raw.livekit_allow_dev_creds,
        ) {
            livekit::ResolvedCreds::Configured {
                api_key,
                api_secret,
            } => (api_key, api_secret, true),
            livekit::ResolvedCreds::DevFallback => {
                tracing::warn!(
                    "LIVEKIT_API_KEY / LIVEKIT_API_SECRET unset or still the devkey/devsecret placeholders; \
                         running on the dev defaults: tokens parse locally but no real LiveKit cluster accepts them"
                );
                (
                    livekit::DEV_API_KEY.to_string(),
                    livekit::DEV_API_SECRET.to_string(),
                    false,
                )
            }
            livekit::ResolvedCreds::Unconfigured => {
                return Err(anyhow!(
                    "LIVEKIT_API_KEY / LIVEKIT_API_SECRET are unset or still the devkey/devsecret placeholders; \
                         set real credentials, or set LIVEKIT_ALLOW_DEV_CREDS=true to run with the dev defaults"
                ));
            }
        };
        let endpoints = livekit::resolve_endpoints(
            &raw.livekit_host,
            raw.livekit_api_host.as_deref(),
            raw.livekit_ws_url.as_deref(),
        );
        let authoritative_server_address = match raw
            .authoritative_server_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => {
                Some(Address::parse(s).map_err(|e| anyhow!("AUTHORITATIVE_SERVER_ADDRESS: {e}"))?)
            }
            None => None,
        };
        let moderator_token = raw.moderator_token.filter(|s| !s.is_empty());
        let moderator_addresses = parse_moderator_addresses(&raw.moderator_addresses);
        let gatekeeper_auth_token = raw.gatekeeper_auth_token.filter(|s| !s.is_empty());
        if authoritative_server_address.is_none() {
            tracing::warn!(
                "AUTHORITATIVE_SERVER_ADDRESS unset; POST /get-server-scene-adapter refuses every caller and GET /v1/scene-rooms answers 503"
            );
        }
        let realm_name = raw
            .realm_name
            .unwrap_or_else(|| crate::world_identity::GENESIS_CITY_REALM.to_string());
        if admission::scene_rooms::genesis_room_realm(&realm_name).is_none() {
            tracing::warn!(
                realm_name,
                "REALM_NAME cannot name a Genesis City room; GET /v1/scene-rooms/main/... answers 503 genesis-not-hosted"
            );
        }
        if moderator_token.is_none() && moderator_addresses.is_empty() {
            tracing::warn!(
                "neither MODERATOR_TOKEN nor PLATFORM_USER_MODERATORS set; until a platform_user_moderators flag document is held, the user-moderation routes reject every caller"
            );
        }
        if gatekeeper_auth_token.is_none() {
            tracing::warn!(
                "COMMS_GATEKEEPER_AUTH_TOKEN unset; every bearer-gated route (voice, private-messages privacy, world ban status) answers 503"
            );
        }
        let land_operators_url = upstream_url(
            "COMMS_LAND_OPERATORS_URL",
            raw.land_operators_url.as_deref(),
        )?;
        let lease_authorizations_url = upstream_url(
            "LEASE_AUTHORIZATIONS_URL",
            raw.lease_authorizations_url.as_deref(),
        )?;
        let livekit_live_participants_api_url = upstream_url(
            "LIVEKIT_LIVE_PARTICIPANTS_API_URL",
            raw.livekit_live_participants_api_url.as_deref(),
        )?;
        Ok(Self {
            livekit_live_participants_api_url,
            livekit: LiveKit {
                api_key,
                api_secret,
                client_url: endpoints.client_url,
                api_url: endpoints.api_url,
                configured,
            },
            private_messages_room_id: if raw.private_messages_room_id.is_empty() {
                "private-messages".to_string()
            } else {
                raw.private_messages_room_id
            },
            authoritative_server_address,
            moderator_token,
            moderator_addresses,
            gatekeeper_auth_token,
            land_operators_url,
            lease_authorizations_url,
            lease_dev_entries: raw.lease_dev_entries,
            voice: VoiceDbConfig {
                connection_interrupted_ttl_ms: raw.voice_connection_interrupted_ttl_ms,
                initial_connection_ttl_ms: raw.voice_initial_connection_ttl_ms,
                community_no_moderator_ttl_ms: raw.community_voice_no_moderator_ttl_ms,
                expired_batch_size: raw.voice_expired_batch_size,
            },
            report_evidence_daily_bytes: i64::from(raw.report_evidence_daily_mib) * 1024 * 1024,
            cast2_url: match raw.cast2_url.trim().trim_end_matches('/') {
                "" => streaming::cast::DEFAULT_CAST2_URL.to_string(),
                url => url.to_string(),
            },
            commit_hash: raw.commit_hash,
            allow_local_preview: raw.allow_local_preview,
            realm_name,
        })
    }

    /// Dev credentials, LiveKit "configured" so the room-call paths run
    /// against a stub, every gate unset unless a test sets it.
    pub fn for_tests() -> Self {
        Self {
            livekit_live_participants_api_url: None,
            livekit: LiveKit {
                api_key: livekit::DEV_API_KEY.to_string(),
                api_secret: livekit::DEV_API_SECRET.to_string(),
                client_url: "wss://livekit.local".to_string(),
                api_url: "http://127.0.0.1:1".to_string(),
                configured: true,
            },
            private_messages_room_id: "private-messages".to_string(),
            authoritative_server_address: None,
            moderator_token: None,
            moderator_addresses: Vec::new(),
            gatekeeper_auth_token: None,
            land_operators_url: None,
            lease_authorizations_url: None,
            lease_dev_entries: false,
            voice: VoiceDbConfig::default(),
            report_evidence_daily_bytes: i64::from(
                RawSettings::defaults().report_evidence_daily_mib,
            ) * 1024
                * 1024,
            cast2_url: streaming::cast::DEFAULT_CAST2_URL.to_string(),
            commit_hash: None,
            allow_local_preview: false,
            realm_name: crate::world_identity::GENESIS_CITY_REALM.to_string(),
        }
    }
}

/// The dapps flag whose variant payload lists the moderator wallets.
pub const PLATFORM_USER_MODERATORS_FLAG: &str = "platform_user_moderators";

crate::shared::send_sync_once! {
    pub struct CommsState {
        pub deny_list: Arc<crate::deny_list::DenyList>,
        pub pool: PgPool,
        /// The guarded client: the LAND operators and the lease authorizations
        /// (user-influenced URLs).
        pub http: Outbound,
        pub settings: Settings,
        pub livekit: LiveKit,
        pub moderation: Moderation,
        pub bans: Arc<dyn moderation::BanStatus>,
        pub social: Arc<dyn crate::interfaces::SocialDirectory>,
        metadata_cursor: Mutex<Option<String>>,
        authority_hints: streaming::AuthorityHints,
        pub voice_db: VoiceDb,
        /// The marketplace readers (ENS names, world-name ownership); `None`
        /// answers empty names and refuses non-admin world moderation.
        pub marketplace: Option<Arc<crate::chain_index::ChainIndex>>,
        /// Shop's source-complete names owner reader for moderation writes.
        pub name_owners: Option<Arc<dyn crate::interfaces::NameOwnerReader>>,
        /// The node's DCL NAME source, for the display names of the scene's
        /// participants (`scene_policy::names_for`); `None` answers empty names.
        pub name_authority: Option<Arc<dyn crate::chain_index::names::NameAuthority>>,
        /// The worlds permission core: world access, protected wallets and
        /// scene ownership; `serve` hands in the ONE instance the worlds routes
        /// share.
        pub policy: Arc<dyn AccessPolicy>,
        /// The ONE room resolver: a world's deployed scenes and the world
        /// mints' rooms.
        pub scenes: Arc<dyn SceneIdentity>,
        /// The live world presence the LiveKit webhook feeds and the world
        /// mints' capacity check reads; `serve` shares it with worlds.
        pub presence: Arc<crate::presence::Presence>,
        /// Contract-wallet (EIP-1654) signature check for signed-fetch chains;
        /// `None` refuses such chains.
        pub eip1654: Option<Arc<dyn Eip1654Validator>>,
        pub caches: admission::scene::SceneCaches,
        /// Content's moderation denylist: a listed Genesis scene gets no scene token.
        pub content_denylist: Arc<crate::content::Denylist>,
        /// Where the LiveKit webhook's participant events are also handed.
        pub room_events: Option<Arc<dyn RoomEventSink>>,
        /// Where every verified participant event is stored before it is acknowledged.
        pub room_event_store: Option<Arc<dyn events::RoomEventStore>>,
        webhooks: webhook::WebhookCoordinator,
        /// The Pulse room authority, mounted when `PULSE_ROOM_AUTHORITY_KEY` is set.
        pub relay_authority: Option<Arc<admission::relay_authority::RelayAuthority>>,
        /// The message router's token route, mounted when `MESSAGE_ROUTER_KEY` is set.
        pub message_router: Option<Arc<message_router::MessageRouterAuthority>>,
        /// The world comms mints' throttle and capacity (`admission::world_mint`).
        pub world_mint: admission::world_mint::MintState,
        pub(crate) world_access_cursor: parking_lot::Mutex<Option<String>>,
        /// The island feed's settings (`admission::cluster`); the subscriber starts with
        /// [`Self::start_island_feed`].
        pub cluster: admission::cluster::ClusterConfig,
        /// `serve`'s one NATS link (`NATS_URL`), whether or not the island subscriber runs: the
        /// subscriber and the `/ws` connector both use it, and whichever starts first dials it.
        pub bus: Arc<dyn bus::NatsBus>,
        /// The realm-lane fence, with a v4 audience: `/island-refresh`, the
        /// relay authority's island rooms and the subscriber's fenced path.
        assignments: Option<Arc<admission::cluster::fence::PgAssignmentFence>>,
        /// The island subscriber [`Self::start_island_feed`] started. Weak: its job owns it, and it
        /// holds this state through its gateway.
        island_feed: Mutex<Weak<admission::cluster::subscriber::ClusterSubscriber>>,
        pub(crate) island_safety: admission::cluster::safety::SafetyStore,
        /// The dapps flags document whose `platform_user_moderators` variant
        /// lists the moderator wallets; `serve` attaches it once.
        platform_moderator_flags: std::sync::OnceLock<Arc<crate::shared::feature_flags::Snapshot>>,
        /// The listed rooms the destinations feed's live rosters read (`live_participants`);
        /// `None` keeps a failed listing.
        listed_rooms:
            crate::shared::cache::TtlMap<(), Option<Arc<std::collections::HashSet<String>>>>,
        /// The last listing failed: the next failure is not warned again.
        listing_failing: std::sync::atomic::AtomicBool,
    }
}

pub type SharedState = Arc<CommsState>;

impl CommsState {
    #[allow(
        clippy::too_many_arguments,
        reason = "the state takes each shared service it wires"
    )]
    pub fn new(
        pool: PgPool,
        http: Outbound,
        settings: Settings,
        marketplace: Option<Arc<crate::chain_index::ChainIndex>>,
        eip1654: Option<Arc<dyn Eip1654Validator>>,
        policy: Arc<dyn AccessPolicy>,
        scenes: Arc<dyn SceneIdentity>,
        presence: Arc<crate::presence::Presence>,
        social: Arc<dyn crate::interfaces::SocialDirectory>,
    ) -> Self {
        Self {
            deny_list: crate::deny_list::DenyList::new(None, http.clone()),
            moderation: Moderation::with_social(pool.clone(), social.clone()),
            bans: Arc::new(Moderation::new(pool.clone())),
            social,
            metadata_cursor: Mutex::new(None),
            authority_hints: streaming::AuthorityHints::default(),
            voice_db: VoiceDb::new(pool.clone(), settings.voice),
            livekit: settings.livekit.clone(),
            policy,
            scenes,
            presence,
            island_safety: admission::cluster::safety::SafetyStore::new(pool.clone()),
            pool,
            http,
            settings,
            marketplace,
            name_owners: None,
            name_authority: None,
            eip1654,
            caches: admission::scene::SceneCaches::default(),
            content_denylist: Arc::default(),
            room_events: None,
            room_event_store: None,
            webhooks: webhook::WebhookCoordinator::default(),
            relay_authority: None,
            message_router: None,
            world_mint: admission::world_mint::MintState::default(),
            world_access_cursor: parking_lot::Mutex::new(None),
            cluster: admission::cluster::ClusterConfig::default(),
            bus: Arc::new(bus::DisabledBus),
            assignments: None,
            island_feed: Mutex::new(Weak::new()),
            platform_moderator_flags: std::sync::OnceLock::new(),
            listed_rooms: crate::shared::cache::TtlMap::bounded(
                admission::handlers::LISTED_ROOMS_TTL,
                1,
            ),
            listing_failing: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// A committed authority hint from serve's subscription. No external or SQL
    /// work happens here; the existing fleet lease admits key rechecks.
    pub fn authority_changed(&self, payload: &str) {
        self.authority_hints.changed(payload);
    }

    /// Attaches the refreshed dapps flags document the moderator gate reads (once).
    pub fn set_platform_moderator_flags(&self, flags: Arc<crate::shared::feature_flags::Snapshot>) {
        let _ = self.platform_moderator_flags.set(flags);
    }

    /// The wallets the moderator gate admits, read on every check: the
    /// `platform_user_moderators` flag once a flags document is held (none
    /// while the flag or its variant is off), `PLATFORM_USER_MODERATORS`
    /// before that (`FF_URL` unset, or never fetched and none stored).
    /// A failed refresh keeps the last document with no age limit, so a
    /// revocation waits for the next successful refresh. Social's
    /// `social_dapps_flags_last_refresh_timestamp_seconds` shows its age; it
    /// exists only once a document is stored, so a staleness alert must also
    /// fire while it is absent.
    pub fn platform_moderators(&self) -> std::borrow::Cow<'_, [Address]> {
        let held = self
            .platform_moderator_flags
            .get()
            .map(|flags| flags.held());
        let Some((doc, true)) = held else {
            return std::borrow::Cow::Borrowed(&self.settings.moderator_addresses);
        };
        crate::shared::feature_flags::enabled_variant_values(
            &doc,
            "dapps",
            PLATFORM_USER_MODERATORS_FLAG,
        )
        .unwrap_or_default()
        .iter()
        .filter_map(|value| Address::parse(value).ok())
        .collect::<Vec<_>>()
        .into()
    }

    pub fn with_ban_status(mut self, bans: Arc<dyn moderation::BanStatus>) -> Self {
        self.bans = bans;
        self
    }

    pub fn with_name_owner_reader(
        mut self,
        reader: Arc<dyn crate::interfaces::NameOwnerReader>,
    ) -> Self {
        self.name_owners = Some(reader);
        self
    }

    /// The node's DCL NAME source (selected once, by the shop).
    pub fn with_name_authority(
        mut self,
        authority: Option<Arc<dyn crate::chain_index::names::NameAuthority>>,
    ) -> Self {
        self.name_authority = authority;
        self
    }

    /// Content's denylist, shared with the content reads.
    pub fn with_content_denylist(mut self, denylist: Arc<crate::content::Denylist>) -> Self {
        self.content_denylist = denylist;
        self
    }

    /// The configured external wallet deny list (DENY_LIST_URL).
    pub fn with_deny_list_url(mut self, url: Option<String>) -> Self {
        self.deny_list = crate::deny_list::DenyList::new(url, self.http.clone());
        self
    }

    /// The island feed's settings, the NATS link of `NATS_URL` and, with a
    /// v4 audience, the realm-lane fence. Before
    /// [`Self::with_room_authority_key`], whose island rooms read the fence.
    pub fn with_cluster(self, config: admission::cluster::ClusterConfig) -> anyhow::Result<Self> {
        self.with_cluster_inner(config, true)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_cluster_for_test(
        self,
        config: admission::cluster::ClusterConfig,
    ) -> anyhow::Result<Self> {
        self.with_cluster_inner(config, false)
    }
    fn with_cluster_inner(
        mut self,
        config: admission::cluster::ClusterConfig,
        generation_required: bool,
    ) -> anyhow::Result<Self> {
        let config = config.normalized();
        anyhow::ensure!(
            !generation_required
                || config.nats_url.is_none()
                || config.control_v4_audience.is_some(),
            "configured island credentials require a deployment audience and fenced Pulse generation"
        );
        self.island_safety = admission::cluster::safety::SafetyStore::new(self.pool.clone());
        self.assignments = admission::cluster::fence_for(self.pool.clone(), &config)?;
        #[cfg(any(test, feature = "test-support"))]
        if !generation_required {
            self.island_safety =
                admission::cluster::safety::SafetyStore::unfenced_test(self.pool.clone());
            self.assignments = config
                .control_v4_audience
                .clone()
                .map(|audience| {
                    admission::cluster::fence::PgAssignmentFence::unfenced_test_with_limit(
                        self.pool.clone(),
                        audience,
                        config.peer_state_max,
                    )
                    .map(Arc::new)
                })
                .transpose()
                .map_err(|error| anyhow::anyhow!("fixture fence: {error}"))?;
        }
        self.bus = match config.nats_url.clone() {
            Some(url) => Arc::new(bus::BrokerBus::new(Some(url), "catalyst-comms")),
            None => {
                tracing::warn!(
                    "NATS_URL is unset \u{2014} no island assignment can reach a client: the \
                     island subscriber mints from Pulse's cluster feed, and the /ws connector \
                     computes nothing itself"
                );
                Arc::new(bus::DisabledBus)
            }
        };
        self.cluster = config;
        Ok(self)
    }

    /// Replaces the NATS link: a test's in-process bus.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_bus(mut self, bus: Arc<dyn bus::NatsBus>) -> Self {
        self.bus = bus;
        self
    }

    pub fn assignment_reader(
        &self,
    ) -> Option<Arc<dyn admission::cluster::fence::RealmAssignmentReader>> {
        self.assignments
            .clone()
            .map(|f| f as Arc<dyn admission::cluster::fence::RealmAssignmentReader>)
    }

    pub fn with_room_event_sink(mut self, sink: Arc<dyn RoomEventSink>) -> Self {
        self.room_events = Some(sink);
        self
    }

    pub fn with_room_event_store(mut self, store: Arc<dyn events::RoomEventStore>) -> Self {
        self.room_event_store = Some(store);
        self
    }

    /// Mounts the message router's token route with `MESSAGE_ROUTER_KEY` (32 base64url bytes,
    /// distinct from the LiveKit secret) for `<identity_prefix>-<replica>` on the private
    /// messages room; `None` leaves the route unmounted and community chat unrouted. With a key,
    /// `MESSAGE_ROUTER_IDENTITY_PREFIX` is required: the Explorer trusts a relayed author only
    /// from the identity its network names, so a default could leave a node's community chat
    /// silently undelivered.
    pub fn with_message_router_key(
        mut self,
        encoded_key: Option<&str>,
        identity_prefix: Option<&str>,
    ) -> anyhow::Result<Self> {
        let Some(encoded) = encoded_key.map(str::trim).filter(|k| !k.is_empty()) else {
            tracing::info!(
                "MESSAGE_ROUTER_KEY unset; the message router's token route is not mounted (community chat is not routed)"
            );
            return Ok(self);
        };
        let identity_prefix = identity_prefix
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "MESSAGE_ROUTER_IDENTITY_PREFIX is required with MESSAGE_ROUTER_KEY: the identity \
                     prefix the node's Explorers address (message-router-prd on decentraland.org, \
                     message-router-dev elsewhere)"
                )
            })?;
        let authority = message_router::MessageRouterAuthority::new(
            encoded,
            identity_prefix,
            &self.settings.private_messages_room_id,
            self.livekit.clone(),
            self.pool.clone(),
        )
        .map_err(|e| anyhow!("MESSAGE_ROUTER_KEY: {e}"))?;
        self.message_router = Some(Arc::new(authority));
        tracing::info!(
            endpoint = crate::shared::message_router::TOKEN_PATH,
            identity_prefix,
            "message router token route mounted"
        );
        Ok(self)
    }

    /// Mounts the Pulse room authority with `PULSE_ROOM_AUTHORITY_KEY` (32
    /// base64url bytes, distinct from the LiveKit secret); `None` leaves the
    /// route unmounted and the application relay unusable.
    pub fn with_room_authority_key(self, encoded_key: Option<&str>) -> anyhow::Result<Self> {
        self.with_room_authority_key_inner(encoded_key, true)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_room_authority_key_for_test(
        self,
        encoded_key: Option<&str>,
    ) -> anyhow::Result<Self> {
        self.with_room_authority_key_inner(encoded_key, false)
    }
    fn with_room_authority_key_inner(
        mut self,
        encoded_key: Option<&str>,
        generation_required: bool,
    ) -> anyhow::Result<Self> {
        let Some(encoded) = encoded_key.map(str::trim).filter(|k| !k.is_empty()) else {
            tracing::info!(
                "PULSE_ROOM_AUTHORITY_KEY unset; the Pulse room authority is not mounted (application relay off)"
            );
            return Ok(self);
        };
        let service_key = admission::relay_authority::parse_service_key(
            encoded,
            self.livekit.api_secret.as_bytes(),
        )?;
        let policy = Arc::new(
            admission::relay_authority::policy::CurrentRoomPolicy::new(
                self.scenes.clone(),
                self.policy.clone(),
                self.bans.clone(),
                self.settings.authoritative_server_address.clone(),
            )
            .with_assignments(self.assignment_reader())
            .with_local_preview(self.settings.allow_local_preview),
        );
        let authority = if generation_required {
            let audience = self.cluster.control_v4_audience.clone().ok_or_else(|| {
                anyhow!("room authority requires a deployment audience and fenced Pulse generation")
            })?;
            admission::relay_authority::RelayAuthority::new_with_generation(
                policy,
                self.livekit.api_key.clone(),
                self.livekit.api_secret.as_bytes().to_vec(),
                service_key,
                self.pool.clone(),
                audience,
            )
        } else {
            #[cfg(any(test, feature = "test-support"))]
            {
                admission::relay_authority::RelayAuthority::unfenced_test(
                    policy,
                    self.livekit.api_key.clone(),
                    self.livekit.api_secret.as_bytes().to_vec(),
                    service_key,
                )
            }
            #[cfg(not(any(test, feature = "test-support")))]
            {
                return Err(anyhow!("unfenced room authority is unavailable"));
            }
        }
        .map_err(|e| anyhow!("PULSE_ROOM_AUTHORITY_KEY: {e}"))?;
        self.relay_authority = Some(Arc::new(authority));
        tracing::info!(
            endpoint = crate::protocol::room_authority::AUTHORITY_PATH,
            "Pulse room authority mounted"
        );
        Ok(self)
    }

    /// `MAX_USERS_PER_WORLD` for the world comms mints (100 by default).
    pub fn with_max_users_per_world(mut self, max: i64) -> Self {
        self.world_mint.max_users_per_world = max.max(1);
        self
    }

    /// `SHARED_SECRET_MAX_ATTEMPTS_PER_MINUTE` for the world comms mints (3 by default).
    pub fn with_shared_secret_max_attempts(mut self, max: u32) -> Self {
        self.world_mint.max_secret_attempts = max.max(1);
        self
    }

    pub fn eip1654(&self) -> Option<&dyn Eip1654Validator> {
        self.eip1654.as_deref()
    }

    /// Every serving replica recovers presence, webhook work and room metadata
    /// independently of fleet leases. World room events feed each replica's online view.
    pub fn spawn_presence_recovery(self: &Arc<Self>, jobs: &Jobs) {
        use crate::protocol::bus::room_events::{RoomEvent, SUBJECT};
        let presence = self.presence.clone();
        let events = self.bus.subscribe(
            SUBJECT,
            None,
            Arc::new(move |_, payload| {
                if let Ok(event) = RoomEvent::decode(payload) {
                    presence.apply_room_event(&event);
                }
            }),
        );
        self.presence.spawn_recovery(self.clone(), events, jobs);
        webhook::spawn_recovery(self, jobs);
        room_metadata::spawn_recovery(self, jobs);
    }

    /// Admission evidence requires the live room reader, not the provider's
    /// persisted inventory. The operator declaration is bound to the API URL;
    /// matching it does not remotely verify the server configuration.
    pub(crate) fn require_live_participant_reads(&self) -> Result<(), errors::ApiError> {
        if !self.settings.declares_live_participant_reads(&self.livekit) {
            return Err(errors::ApiError::http(
                503,
                "Live participant observation capability is unknown",
            ));
        }
        Ok(())
    }

    /// Moves rooms LiveKit lists but no node answers for onto a live node. A LiveKit node killed
    /// before its rooms close leaves them in the shared store, and only a join or `CreateRoom`
    /// re-homes one; a join never comes while admission waits on the room's roster. A name-only
    /// `CreateRoom` keeps a live room's SID, metadata and timeouts. Rooms still unsettled after
    /// `limit` count as failed.
    pub(crate) async fn rehome_rooms(&self, rooms: Vec<livekit::OccupancyRoom>, limit: Duration) {
        let total = rooms.len();
        let settled = std::sync::atomic::AtomicUsize::new(0);
        let count_many = |result: &'static str, rooms: usize| {
            settled.fetch_add(rooms, std::sync::atomic::Ordering::Relaxed);
            crate::metrics::declarations::PRESENCE_REHOMED_ROOMS
                .handle([result])
                .increment(rooms as u64);
        };
        if tokio::time::timeout(limit, self.rehome_listed(rooms, &count_many))
            .await
            .is_err()
        {
            let rooms = total - settled.load(std::sync::atomic::Ordering::Relaxed);
            tracing::warn!(rooms, "re-homing LiveKit rooms ran out of time");
            count_many("failed", rooms);
        }
    }

    async fn rehome_listed(
        &self,
        rooms: Vec<livekit::OccupancyRoom>,
        count_many: &impl Fn(&'static str, usize),
    ) {
        use futures::StreamExt;
        let count = |result| count_many(result, 1);
        if rooms.is_empty() {
            return;
        }
        let service = self.room_service();
        // A room that closed after it was listed answers the same 503; re-creating it would
        // bring back a room LiveKit or a cleanup just ended.
        let listed = match service.occupancy_rooms().await {
            Ok(listed) => listed,
            Err(error) => {
                tracing::warn!(%error, "listing LiveKit rooms before re-homing them");
                count_many("failed", rooms.len());
                return;
            }
        };
        let (rooms, gone): (Vec<_>, Vec<_>) =
            rooms.into_iter().partition(|room| listed.contains(room));
        count_many("not_listed", gone.len());
        futures::stream::iter(rooms)
            .for_each_concurrent(3, |room| {
                let service = &service;
                async move {
                    let name = room.name.as_str();
                    match service.create_or_get_room_info(name).await {
                        Ok(info) if info["sid"].as_str() == Some(room.sid.as_str()) => {
                            count("ok");
                            tracing::info!(room = name, "re-homed a LiveKit room no node answered for");
                        }
                        // The room closed after the second listing and LiveKit made a new one.
                        Ok(info) => {
                            count("sid_changed");
                            tracing::warn!(room = name, old = room.sid, new = info["sid"].as_str(), "re-homing created a new LiveKit room");
                        }
                        Err(error) => {
                            count("failed");
                            tracing::warn!(room = name, %error, "re-homing a LiveKit room no node answered for");
                        }
                    }
                }
            })
            .await;
    }

    /// RoomService uses the shared unguarded client for the operator's LiveKit API host.
    pub fn room_service(&self) -> livekit::RoomServiceClient<'_> {
        livekit::RoomServiceClient::new(
            self.http.raw(),
            &self.livekit.api_url,
            &self.livekit.api_key,
            &self.livekit.api_secret,
        )
    }

    pub fn ingress(&self) -> livekit::IngressClient<'_> {
        livekit::IngressClient::new(
            self.http.raw(),
            &self.livekit.api_url,
            &self.livekit.api_key,
            &self.livekit.api_secret,
        )
    }

    /// The `comms-voice-expiration` job: the bounded private-call and
    /// community-room sweeps once a minute, LiveKit rooms torn down after
    /// the rows.
    pub fn spawn_jobs(self: &Arc<Self>, jobs: &Jobs) {
        // Every serve dials the existing link for read-only island validation.
        // Connector ownership is assigned separately from cleanup leases.
        self.bus.connect();
        streaming::spawn_jobs(self, jobs);
        removal::spawn_jobs(self, jobs);
        let state = self.clone();
        jobs.spawn_periodic_leased(
            PLACE_REMOVAL_JOB,
            PeriodicCfg::every(Duration::from_secs(60))
                .with_error_backoff(Duration::from_secs(600)),
            move |ctx| {
                let state = state.clone();
                async move { moderation::maintenance::drain_removed_places(&state, &ctx.cancel).await }
            },
        );
        let state = self.clone();
        jobs.spawn_periodic_leased(
            "comms-room-maintenance",
            PeriodicCfg::every(Duration::from_secs(60)),
            move |ctx| {
                let state = state.clone();
                async move {
                    if ctx.cancel.is_cancelled() {
                        return Ok(());
                    }
                    revocation::sweep(&state).await
                }
            },
        );
        let pool = self.pool.clone();
        jobs.spawn_periodic_leased(
            "comms-secret-attempts-sweep",
            PeriodicCfg::every(Duration::from_secs(300))
                .with_error_backoff(Duration::from_secs(600)),
            move |_ctx| {
                let pool = pool.clone();
                async move {
                    admission::world_mint::sweep_secret_attempts(
                        &pool,
                        chrono::Utc::now().naive_utc(),
                    )
                    .await
                }
            },
        );
        let state = self.clone();
        jobs.spawn_periodic_leased(
            VOICE_EXPIRATION_JOB,
            PeriodicCfg::every(Duration::from_secs(60))
                .with_error_backoff(Duration::from_secs(600)),
            move |_ctx| {
                let state = state.clone();
                async move { voice::expire_voice_chats(&state).await }
            },
        );
    }

    /// Starts the island subscriber (`comms-cluster-subscriber`) with `sockets`, the `/ws`
    /// connector's, attached: what it mints from Pulse's cluster feed reaches them by call, and
    /// [`Self::announce_session`] reaches it. `serve` calls this once the connector is built, in
    /// the primary only: the one process that holds the sockets. Without `NATS_URL` the
    /// subscriber stays idle and no island is minted.
    pub fn start_island_feed(
        self: &Arc<Self>,
        jobs: &Jobs,
        sockets: Arc<dyn admission::cluster::sockets::IslandSockets>,
    ) {
        let gateway = Arc::new(admission::cluster::gateway::StateGateway::new(self.clone()));
        self.start_island_feed_through(jobs, sockets, gateway);
    }

    /// [`Self::start_island_feed`] under the lease `role`: the subscriber runs, and `term`
    /// admits sockets, only while this process holds it.
    pub fn start_island_feed_leased(
        self: &Arc<Self>,
        jobs: &Jobs,
        sockets: Arc<dyn admission::cluster::sockets::IslandSockets>,
        role: &'static str,
        term: Arc<dyn admission::cluster::ConnectorTerm>,
    ) {
        let gateway: Arc<dyn admission::cluster::subscriber::ClusterGateway> =
            Arc::new(admission::cluster::gateway::StateGateway::new(self.clone()));
        self.start_island_feed_leased_through(jobs, sockets, gateway, role, term);
    }

    pub(crate) fn start_island_feed_leased_through(
        self: &Arc<Self>,
        jobs: &Jobs,
        sockets: Arc<dyn admission::cluster::sockets::IslandSockets>,
        gateway: Arc<dyn admission::cluster::subscriber::ClusterGateway>,
        role: &'static str,
        term: Arc<dyn admission::cluster::ConnectorTerm>,
    ) {
        let runtime = admission::cluster::ClusterRuntime::with_gateway(
            self.bus.clone(),
            gateway,
            self.cluster.clone(),
            self.assignments.clone(),
        );
        runtime.subscriber.attach_sockets(sockets);
        runtime.start_leased(jobs, role, term);
        *self.island_feed.lock() = Arc::downgrade(&runtime.subscriber);
    }

    /// [`Self::start_island_feed`] minting through `gateway` in place of this state's ban store
    /// and LiveKit API: how a test drives a whole announce-to-island round in process.
    pub(crate) fn start_island_feed_through(
        self: &Arc<Self>,
        jobs: &Jobs,
        sockets: Arc<dyn admission::cluster::sockets::IslandSockets>,
        gateway: Arc<dyn admission::cluster::subscriber::ClusterGateway>,
    ) {
        let runtime = admission::cluster::ClusterRuntime::with_gateway(
            self.bus.clone(),
            gateway,
            self.cluster.clone(),
            self.assignments.clone(),
        );
        runtime.subscriber.attach_sockets(sockets);
        runtime.start(jobs);
        *self.island_feed.lock() = Arc::downgrade(&runtime.subscriber);
    }

    /// The connector's announcement that `session` of `wallet` holds a live socket: the running
    /// island subscriber asks Pulse for its current island and mints it. Without one (not
    /// started, idle without `NATS_URL`, or stopped) it does nothing.
    pub fn announce_session(&self, wallet: &str, session: &str) {
        let subscriber = self.island_feed.lock().upgrade();
        if let Some(subscriber) = subscriber {
            subscriber.announce_connect(wallet, session);
        }
    }

    /// The existing island subscriber authority, without extending its process lifetime.
    #[cfg(any(test, feature = "test-support"))]
    pub fn island_subscriber(&self) -> Weak<admission::cluster::subscriber::ClusterSubscriber> {
        self.island_feed.lock().clone()
    }

    /// A test-owned subscriber can exercise final delivery checks without spawning service jobs.
    #[cfg(any(test, feature = "test-support"))]
    pub fn attach_island_subscriber_for_tests(
        &self,
        subscriber: &Arc<admission::cluster::subscriber::ClusterSubscriber>,
    ) {
        *self.island_feed.lock() = Arc::downgrade(subscriber);
    }
}

/// Upstream's `tokenAuthMiddleware` paths: every voice route and the DM
/// privacy patch carry the platform service token.
pub(crate) fn is_bearer_gated_path(path: &str) -> bool {
    path.contains("voice-chat") || path.contains("private-messages-privacy")
}

pub(crate) async fn service_token_layer(
    axum::extract::State(state): axum::extract::State<SharedState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if is_bearer_gated_path(req.uri().path())
        && let Err(why) = auth::require_service_token(
            state.settings.gatekeeper_auth_token.as_deref(),
            req.headers(),
        )
    {
        return auth::service_token_error(why).into_response();
    }
    next.run(req).await
}

/// The gatekeeper routes at their old paths (the old gateway served them
/// under `/comms-gatekeeper`; `serve` nests this router there beside
/// social's MLS routes, behind the social writes switch).
pub fn router(state: SharedState) -> Router {
    room_authority_router(&state)
        .route(
            admission::avatar_policy::PATH,
            post(admission::avatar_policy::authorize)
                .layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/ping", get(admission::handlers::ping))
        .route("/status", get(admission::handlers::status))
        .route(
            "/get-scene-adapter",
            post(admission::handlers::get_scene_adapter),
        )
        .route(
            "/get-server-scene-adapter",
            post(admission::handlers::get_server_scene_adapter),
        )
        .route(
            "/scene-participants",
            get(admission::handlers::list_participants),
        )
        .route(
            admission::scene_rooms::LIST_PATH,
            get(admission::scene_rooms::list),
        )
        .route(
            admission::scene_rooms::MEMBER_PATH,
            get(admission::scene_rooms::get),
        )
        .route(
            "/scene-admin",
            get(moderation::handlers::list_admins)
                .post(erase(moderation::handlers::add_admin))
                .delete(erase(moderation::handlers::remove_admin)),
        )
        .route(
            "/scene-bans",
            get(moderation::handlers::list_bans)
                .post(erase(moderation::handlers::ban_user))
                .delete(erase(moderation::handlers::unban_user)),
        )
        .route(
            moderation::screens::PATH,
            get(moderation::screens::list).put(erase(moderation::screens::put)),
        )
        .route(
            "/scene-bans/addresses",
            get(moderation::handlers::list_ban_addresses),
        )
        .route(
            moderation::handlers::WORLD_BAN_STATUS_PATH,
            get(moderation::handlers::world_ban_check),
        )
        .route(
            "/users/{address}/bans",
            get(moderation::handlers::get_user_ban_status)
                .post(erase(moderation::handlers::post_user_ban))
                .delete(erase(moderation::handlers::delete_user_ban)),
        )
        .route(
            "/users/{address}/warnings",
            get(moderation::handlers::get_user_warnings)
                .post(erase(moderation::handlers::post_user_warning)),
        )
        .route("/bans", get(moderation::handlers::list_all_bans))
        .route("/livekit-webhook", post(webhook::livekit_webhook))
        .route(
            "/private-messages/token",
            get(voice::private_messages_token),
        )
        .route(
            "/users/{address}/private-messages-privacy",
            patch(voice::patch_private_messages_privacy),
        )
        .route(
            "/private-voice-chat",
            post(voice::create_private_voice_chat),
        )
        .route(
            "/private-voice-chat/{id}",
            delete(voice::end_private_voice_chat),
        )
        .route(
            "/users/{address}/voice-chat-status",
            get(voice::get_voice_chat_status),
        )
        .route(
            "/users/{address}/community-voice-chat-status",
            get(voice::check_user_community_status),
        )
        .route(
            "/community-voice-chat",
            post(voice::community_voice_chat_create_or_join),
        )
        .route(
            "/community-voice-chat/status",
            post(voice::community_voice_chat_bulk_status),
        )
        .route(
            "/community-voice-chat/active",
            get(voice::community_voice_chat_active),
        )
        .route(
            "/community-voice-chat/{id}/status",
            get(voice::community_voice_chat_status),
        )
        .route(
            "/community-voice-chat/{id}",
            delete(voice::community_voice_chat_end),
        )
        .route(
            "/community-voice-chat/{id}/users/{address}/speak-request",
            post(voice::community_request_to_speak)
                .delete(erase(voice::community_reject_speak_request)),
        )
        .route(
            "/community-voice-chat/{id}/users/{address}/speaker",
            post(voice::community_promote_speaker).delete(erase(voice::community_demote_speaker)),
        )
        .route(
            "/community-voice-chat/{id}/users/{address}/mute",
            patch(voice::community_mute_speaker),
        )
        .route(
            "/community-voice-chat/{id}/users/{address}",
            delete(voice::community_kick_player),
        )
        .route(
            streaming::PATH,
            get(streaming::scene_stream_access)
                .post(erase(streaming::scene_stream_access))
                .put(erase(streaming::scene_stream_access))
                .delete(erase(streaming::scene_stream_access)),
        )
        .route(
            "/cast/streamer-token",
            post(streaming::cast::streamer_token),
        )
        .route("/cast/watcher-token", post(streaming::cast::watcher_token))
        .route(
            "/cast/generate-stream-link",
            get(streaming::cast::generate_stream_link),
        )
        .route(
            "/cast/stream-info/{streaming_key}",
            get(streaming::cast::stream_info),
        )
        .route(
            "/cast/presentation-bot-token",
            post(streaming::cast::presentation_bot_token),
        )
        .route("/cast/presenters", get(streaming::cast::list_presenters))
        .route(
            "/cast/presenters/{participant_identity}",
            put(streaming::cast::promote_presenter)
                .delete(erase(streaming::cast::demote_presenter)),
        )
        .route(
            admission::island_refresh::ISLAND_REFRESH_PATH,
            post(admission::island_refresh::refresh).layer(axum::extract::DefaultBodyLimit::max(0)),
        )
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            service_token_layer,
        ))
        .layer(axum::middleware::from_fn(nul_guard::nul_guard_middleware))
        .layer(axum::middleware::from_fn(cors::cors_middleware))
        .with_state(state)
}

/// `POST /livekit-webhook` alone, with the gatekeeper router's body cap and
/// guards; `serve` mounts it at the root and under `/worlds-content-server`,
/// where WCS received the same webhook.
pub fn webhook_router(state: SharedState) -> Router {
    Router::new()
        .route("/livekit-webhook", post(webhook::livekit_webhook))
        .layer(axum::extract::DefaultBodyLimit::max(512 * 1024))
        .layer(axum::middleware::from_fn(nul_guard::nul_guard_middleware))
        .layer(axum::middleware::from_fn(cors::cors_middleware))
        .with_state(state)
}

/// The Pulse room authority alone (`POST /internal/pulse/room-authority/v1`,
/// the exact path `PULSE_ROOM_AUTHORITY_URL` names), empty when no service
/// key is configured; `serve` merges it at the root beside the nested
/// copy.
pub fn room_authority_router<S: Clone + Send + Sync + 'static>(state: &CommsState) -> Router<S> {
    match state.relay_authority.as_ref() {
        Some(authority) => admission::relay_authority::router(authority.clone()),
        None => Router::new(),
    }
}

/// The message router's token route alone (`POST /internal/message-router/token/v1`), empty
/// when no `MESSAGE_ROUTER_KEY` is configured; `serve` merges it at the root.
pub fn message_router_token_router<S: Clone + Send + Sync + 'static>(
    state: &CommsState,
) -> Router<S> {
    message_router::router(state.message_router.clone())
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn bearer_gated_paths_match_upstream_token_auth_middleware() {
        for p in [
            "/community-voice-chat",
            "/community-voice-chat/status",
            "/community-voice-chat/active",
            "/community-voice-chat/abc/users/0x1/mute",
            "/private-voice-chat",
            "/private-voice-chat/id123",
            "/users/0xabc/voice-chat-status",
            "/users/0xabc/community-voice-chat-status",
            "/users/0xabc/private-messages-privacy",
        ] {
            assert!(is_bearer_gated_path(p), "{p}");
        }
        for p in [
            "/private-messages/token",
            "/get-scene-adapter",
            "/scene-participants",
            "/scene-bans",
            "/ping",
        ] {
            assert!(!is_bearer_gated_path(p), "{p}");
        }
    }

    #[test]
    fn real_creds_configure_livekit_and_placeholders_need_the_opt_in() {
        let mut raw = RawSettings::defaults();
        raw.livekit_api_key = "APIabc".into();
        raw.livekit_api_secret = "supersecret".into();
        let s = Settings::resolve(raw.clone()).unwrap();
        assert!(s.livekit.configured);
        assert_eq!(
            (s.livekit.client_url.as_str(), s.livekit.api_url.as_str()),
            ("wss://livekit.local", "https://livekit.local")
        );
        for (k, s) in [
            ("devkey", "devsecret"),
            ("DevKey", "DEVSECRET"),
            ("devkey", "supersecret"),
            ("APIabc", "devsecret"),
            ("", ""),
        ] {
            let mut raw = raw.clone();
            raw.livekit_api_key = k.into();
            raw.livekit_api_secret = s.into();
            assert!(
                Settings::resolve(raw.clone()).is_err(),
                "({k:?}, {s:?}) must refuse to boot without LIVEKIT_ALLOW_DEV_CREDS"
            );
            raw.livekit_allow_dev_creds = true;
            let resolved = Settings::resolve(raw).unwrap();
            assert!(!resolved.livekit.configured);
            assert_eq!(
                (
                    resolved.livekit.api_key.as_str(),
                    resolved.livekit.api_secret.as_str()
                ),
                ("devkey", "devsecret")
            );
        }
    }

    /// The refusal names a value the flag's clap `bool` parser takes
    /// (`[possible values: true, false]`): `=1` exited the next boot with
    /// "invalid value '1'".
    #[test]
    fn the_missing_credentials_refusal_suggests_a_value_the_flag_parses() {
        let mut raw = RawSettings::defaults();
        raw.livekit_api_key = "".into();
        raw.livekit_api_secret = "".into();
        let message = Settings::resolve(raw).unwrap_err().to_string();
        let suggested = message
            .split("LIVEKIT_ALLOW_DEV_CREDS=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .expect("the refusal names the opt-in with a value");
        assert!(suggested.parse::<bool>().is_ok(), "{message}");
        assert!(!message.contains("LIVEKIT_ALLOW_DEV_CREDS=1"), "{message}");
    }

    #[test]
    fn endpoints_moderators_and_upstreams_resolve() {
        let mut raw = RawSettings::defaults();
        raw.livekit_allow_dev_creds = true;
        raw.livekit_api_host = Some("http://livekit-api.internal:7880".into());
        raw.livekit_ws_url = Some("wss://livekit.example.com".into());
        raw.moderator_addresses = "0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA, not-an-address\n0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        raw.authoritative_server_address =
            Some("0xCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC".into());
        raw.private_messages_room_id = String::new();
        let s = Settings::resolve(raw.clone()).unwrap();
        assert_eq!(s.livekit.client_url, "wss://livekit.example.com");
        assert_eq!(s.livekit.api_url, "http://livekit-api.internal:7880");
        assert_eq!(s.moderator_addresses.len(), 2);
        assert_eq!(
            s.moderator_addresses[0].as_str(),
            "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            s.authoritative_server_address.as_ref().unwrap().as_str(),
            "0xcccccccccccccccccccccccccccccccccccccccc"
        );
        assert_eq!(s.private_messages_room_id, "private-messages");
        assert_eq!(s.voice.expired_batch_size, 50);
        assert_eq!(s.report_evidence_daily_bytes, 2048 * 1024 * 1024);
        raw.authoritative_server_address = Some("nope".into());
        assert!(Settings::resolve(raw.clone()).is_err());
        raw.authoritative_server_address = None;
        raw.land_operators_url = Some("ftp://x".into());
        assert!(Settings::resolve(raw).is_err());
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::*;

    #[test]
    fn debug_output_never_carries_the_livekit_secret_or_the_tokens() {
        let mut s = Settings::for_tests();
        s.livekit.api_secret = "livekit-secret-0xabab".into();
        s.moderator_token = Some("mod-0xabab".into());
        s.gatekeeper_auth_token = Some("gk-0xabab".into());
        let shown = format!("{s:?}");
        assert!(!shown.contains("abab"), "{shown}");
        assert!(shown.contains("api_secret: \"<set>\""), "{shown}");
    }
}
