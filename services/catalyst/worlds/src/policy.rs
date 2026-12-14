//! The permission core: one place that answers "may WHO do WHAT in WHICH
//! world or scene" from the shared SQL (`worlds.*`, `social.scene_admins`,
//! `social.scene_bans`, `social.user_bans`, `social.community_*`) and the
//! name/LAND authority (the marketplace subgraph readers, the old squid
//! `ens`/`nft` lookups).
//! This is the local call the comms gatekeeper, the deploy/permission/settings
//! routes and the storage routes make where the old services made HTTP round
//! trips: comms → worlds `GET /world/{name}/permissions` (+ `/permissions/
//! {perm}/parcels`), worlds → comms `/worlds/{w}/parcels/{p}/users/{a}/ban-
//! status` and `/users/{a}/bans`, world-storage → worlds `/permissions` and
//! → lambdas `/users/{a}/parcels/{x}/{y}/permissions`.
//!
//! Every answer is a [`PermissionDecision`]-shaped value: a yes with its
//! reason, a no, or "could not tell" (a database or authority fault), never
//! a bare `bool` that a fault could flatten into a permit or a denial. The
//! current time is always the caller's parameter.
//!
//! # Decision table
//!
//! Scopes. `owner`: the NAME owner of a world. `deployer`/`streamer`: an
//! address holding a `deployment`/`streaming` grant, world-wide or scoped to
//! parcels covering the footprint in question. `visitor`: an address the
//! world's access setting admits. `operator`: a LAND owner/operator on a
//! Genesis parcel (the LAND authority used by comms administration and storage).
//!
//! | question | order of evidence | answer |
//! |---|---|---|
//! | [`Policy::is_owner`] (world, actor): the owner question of every mutation (publish, permission and settings edits, unpublish, storage clears) | 1. personal world (`<addr>.dcl.eth`, only when the personal-worlds policy is enabled): the label is the owner. 2. the name authority: `owned_names(actor)` contains the label right now (the old deploy's `resolve_name_owner_id` through squid); an ENS world (`ALLOW_ENS_DOMAINS`): the ENS registry's holder ([`crate::ens`]). 3. no names reader: refused for a DCL NAME world (the stored `worlds.owner` may name a former holder). | 1: compare; 2: `Allowed` / refused, a reader fault is undetermined (503 on the routes, 403 fail-closed on a publish); 3: refused |
//! | [`Policy::can_deploy`] (world, actor, footprint) | 1. personal world: the actor is its owner and the realm cap admits it (a world already published here is always admitted; otherwise the count of personal worlds published here, mirrored copies excluded, must be below the cap). 2. else the name authority names the actor as the label's holder; **no names reader denies outright** (the old squid-less node denied every non-personal publish). 3. else a `deployment` grant covering the footprint **and** every parcel of every already-deployed scene it overlaps. | 1/2: `Deploy::Owner` (replaces every overlapping scene, and the publish rewrites `worlds.owner` from this answer, so a NAME transfer flips ownership on the new holder's next publish); 3: `Deploy::Scoped(overlapping ids)` (may replace exactly those); a lookup fault is undetermined (the old route rendered it 403 "could not verify", fail-closed) |
//! | [`Policy::can_stream`] (world, actor, parcels) | the owner, else a `streaming` grant covering the parcels (world-wide when none are given) | `Allowed` / refused |
//! | [`Policy::can_access`] (world, actor, secret, scene) | 1. `worlds.blocked_wallets` or an in-force `social.user_bans` row (address or recorded device) → banned from the platform. 2. a `social.scene_bans` row for the resolved scene → banned from the world. 3. the access setting: `unrestricted` → allowed; `allow-list` → the actor holds an `access` grant, else is a member of a listed active community (`social.community_members`, not banned); `shared-secret` → bcrypt-verify the presented secret; `nft-ownership` → refused (the old code never checked ownership). 4. only when the setting refuses: the current holder ([`Policy::current_owner`]: the personal rule, else the name authority by name, memoized briefly and waited on at most 3 s; `worlds.owner` only without a reader) → allowed. An authority fault there is undetermined for the stored `worlds.owner` and for a connected client admitted as owner ([`Policy::readmit`]), and the setting's refusal for anyone else. An unknown world is unrestricted with no owner (the old lookup's default). | [`Access`] |
//! | [`Policy::is_admin`] (scene, actor) | 1. an active `social.scene_admins` row keyed by the scene's place (`SceneRef::place`: the world scene's identity or the Genesis base parcel, which a redeploy of the same place keeps; comms' write). 2. world scene: the world's owner ([`Policy::is_owner`], never the stored `worlds.owner`). Genesis scene: LAND ownership at any of its parcels (directly or through the estate) from the land-authz index. | `Allowed` / refused; an index fault or an index without a fresh published fold is undetermined (503); no index attached refuses non-admins (the old degrade) |
//! | [`Policy::may_manage_land_storage`] (parcel, actor): the storage routes' Genesis cell | never a scene admin: the LAND manager document of `parcel` ([`LandOperatorsReader`], the lambdas `/parcels/{x}/{y}/operators` comms reads for its protected set): owner (the estate's owner when the parcel sits in one), operator, updateOperator, an updateManager or an approvedForAll operator (the old world-storage `has_any()` matrix), from the land-authz index when attached (undetermined until it has a fresh published fold), else `COMMS_LAND_OPERATORS_URL`; with no document source, LAND ownership at `parcel`. | `Allowed` / refused; a source fault is undetermined; no source configured refuses |
//! | [`Policy::is_banned`] (actor, scene, device, now) | worlds `blocked_wallets`, then the comms-owned `BanStatus` answer for platform/device and scene bans | the first [`Ban`] in that order, or none |
//! | [`Policy::protected_addresses`] (world, parcels) | the current holder ([`Policy::current_owner`]) plus every `deployment`/`streaming` grantee whose grant is world-wide or touches one of the parcels | the set (the old extra addresses; the name authority's owner is covered by `is_owner` on the target) |
//!
//! Left to the routes: rate limiting of shared-secret attempts, the world
//! capacity check (presence), the external wallet denylist, the EIP-712
//! signed-fetch verification (`src/auth`, `shared::signed_fetch`) that
//! produces the actor, and every HTTP status/message.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::NaiveDateTime;
use sqlx::PgPool;
use sqlx::Row;

use crate::chain_index::ChainIndex;
use crate::chain_index::names::{NameAuthority, NamesError, Observation, Purpose};
use crate::comms::gatekeeper::moderation::{BanStatus, Moderation};
use crate::comms::world_identity::{Parcel, ParcelSet, SceneId, WorldName};
use crate::ens::EnsResolver;
use crate::http::Outbound;
use crate::land_authz::{self, LandAuthzState};
use crate::shared::cache::{Coalesce, TtlMap};
use crate::shared::identity::{
    Address, AuthorityNotEstablished, COMMUNITY_MEMBERSHIP_SQL, PermissionDecision,
};

// The access vocabulary `Policy` returns and reads lives in `comms::access`.
pub use crate::comms::access::{
    Access, AccessGrant, AccessType, Ban, LandOperators, SceneRef, WorldAdmission, world_blocked,
};

/// The permission-relevant columns of one `worlds.worlds` row.
#[derive(Debug, Clone)]
pub struct WorldRow {
    /// The stored spelling.
    pub name: String,
    pub owner: Option<Address>,
    pub access_type: AccessType,
    pub access_secret_hash: Option<String>,
    pub access_nft: Option<String>,
    /// The operator disable.
    pub blocked_since: Option<NaiveDateTime>,
    /// The stored owner's `worlds.quota_blocks.created_at` (admission reads
    /// the live holder's through [`Policy::quota_blocked_since`]).
    pub quota_blocked_since: Option<NaiveDateTime>,
    /// A world an owner's quota block refuses (DCL NAME or ENS, local).
    pub quota_blockable: bool,
    pub mirror_source: Option<String>,
}

/// A scene's size cap (WCS `MAX_SCENE_SIZE`, 500 MiB).
pub const MAX_SCENE_SIZE_BYTES: i64 = 500 * 1024 * 1024;
/// `ENS_MAX_SIZE`'s default (36 MiB), as the old service's.
pub const DEFAULT_ENS_MAX_SIZE_BYTES: i64 = 36 * 1024 * 1024;
pub const DEFAULT_PERSONAL_WORLD_MAX_SIZE_BYTES: i64 = 50 * 1024 * 1024;
/// Default parcel allowance for a world scene, configurable with `MAX_PARCELS`.
pub const DEFAULT_MAX_PARCELS: u32 = 90_000;
/// How long admission waits on the name authority before deciding without it.
pub const ADMISSION_OWNER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// The name authority's own budget for one owner lookup, shorter than an
/// admission's [`ADMISSION_OWNER_TIMEOUT`] by 100 ms: a lookup started when
/// its admission starts times out, and its fault is filed, before that
/// admission's deadline cancels it.
pub const ADMISSION_LOOKUP_BUDGET: std::time::Duration = std::time::Duration::from_millis(2_900);
const _: () = assert!(
    ADMISSION_LOOKUP_BUDGET.as_millis() < ADMISSION_OWNER_TIMEOUT.as_millis(),
    "a lookup's budget ends before its admission's deadline"
);
/// How long admission reuses an authority answer, a fault included.
pub const ADMISSION_OWNER_MEMO: std::time::Duration = std::time::Duration::from_secs(5);
const ADMISSION_OWNER_MAX_ENTRIES: usize = 20_000;

/// A NAME owner lookup and the publication it was read under (`None` for a
/// source without publications, a personal world or an ENS world).
type OwnerLookup = futures::future::BoxFuture<
    'static,
    (
        Result<Option<Address>, AuthorityNotEstablished>,
        Option<Observation>,
    ),
>;

/// The limits a publish to one world is held to: its
/// `worlds.world_limit_overrides` row over the node defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldLimits {
    pub max_parcels: u32,
    pub max_size_bytes: i64,
    /// The size is fixed: an override row or the ENS cap (no owner allowance applies).
    pub size_overridden: bool,
}

pub const NOT_OWNER_MSG: &str = "signer does not own this world";
pub const NOT_OWNER_OR_ADMIN_MSG: &str = "signer is not an owner or admin of this scene";
pub const NO_NAME_AUTHORITY_MSG: &str = "NAME-ownership verification is unavailable";

/// `worlds.world_permissions.permission`, the old wire spellings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    Deployment,
    Streaming,
    Access,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deployment => "deployment",
            Self::Streaming => "streaming",
            Self::Access => "access",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "deployment" => Some(Self::Deployment),
            "streaming" => Some(Self::Streaming),
            "access" => Some(Self::Access),
            _ => None,
        }
    }

    /// The two grants the parcel-scoped routes accept (`access` is world-wide only).
    pub fn supports_parcels(self) -> bool {
        matches!(self, Self::Deployment | Self::Streaming)
    }
}

/// The personal-worlds policy (`WORLDS_PERSONAL_WORLDS_MAX`,
/// `WORLDS_PERSONAL_WORLD_MAX_SIZE_BYTES`): `<address>.dcl.eth` is owned by
/// its address while the realm hosts fewer than `max_worlds` of them. Off
/// (`max_worlds == 0`), a personal name is an ordinary NAME nobody owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonalWorldsPolicy {
    pub max_worlds: u64,
    pub max_size_bytes: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PersonalWorldDeny {
    Disabled,
    RealmFull { max_worlds: u64 },
}

impl PersonalWorldsPolicy {
    pub fn new(max_worlds: u64, max_size_bytes: u64, world_size_cap: i64) -> anyhow::Result<Self> {
        if max_size_bytes == 0 || max_size_bytes > world_size_cap.max(0).unsigned_abs() {
            anyhow::bail!(
                "WORLDS_PERSONAL_WORLD_MAX_SIZE_BYTES must be between 1 and {world_size_cap}, got {max_size_bytes}"
            );
        }
        Ok(Self {
            max_worlds,
            // At most the cap, an `i64`.
            max_size_bytes: crate::shared::casts::saturating_i64(max_size_bytes),
        })
    }

    pub fn disabled() -> Self {
        Self {
            max_worlds: 0,
            max_size_bytes: DEFAULT_PERSONAL_WORLD_MAX_SIZE_BYTES,
        }
    }

    pub fn enabled(&self) -> bool {
        self.max_worlds > 0
    }

    pub fn owner_of(&self, world: &WorldName) -> Option<Address> {
        if self.enabled() {
            world.personal_owner()
        } else {
            None
        }
    }

    pub fn size_cap_for(&self, world: &WorldName, world_size_cap: i64) -> i64 {
        if self.owner_of(world).is_some() {
            self.max_size_bytes
        } else {
            world_size_cap
        }
    }

    /// `already_deployed`: the world already holds a scene here (always
    /// admitted); `hosted`: how many personal worlds this realm hosts.
    pub fn admit(&self, already_deployed: bool, hosted: u64) -> Result<(), PersonalWorldDeny> {
        if !self.enabled() {
            return Err(PersonalWorldDeny::Disabled);
        }
        if already_deployed {
            return Ok(());
        }
        if hosted >= self.max_worlds {
            return Err(PersonalWorldDeny::RealmFull {
                max_worlds: self.max_worlds,
            });
        }
        Ok(())
    }
}

/// What a publish may replace once authorized (the old `SceneReplacement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deploy {
    /// The NAME owner (or the personal world's owner): every overlapping
    /// scene is replaced.
    Owner,
    /// A grantee whose deployment grant covers the footprint and the full
    /// footprint of these overlapping scenes: exactly they may be replaced.
    Scoped(Vec<SceneId>),
}

/// `COMMS_LAND_OPERATORS_URL` behind the guarded client, memoized per
/// parcel for [`LAND_OPERATORS_TTL`] (the old external.rs cached the
/// decision, the old lambdas the document, both for a minute).
pub struct LandOperatorsReader {
    http: Outbound,
    base: String,
    cache: TtlMap<String, Arc<Option<LandOperators>>>,
}

pub const LAND_OPERATORS_TTL: std::time::Duration = std::time::Duration::from_secs(60);

impl LandOperatorsReader {
    pub fn new(http: Outbound, base_url: &str) -> Self {
        Self {
            http,
            base: base_url.trim_end_matches('/').to_string(),
            cache: TtlMap::bounded(LAND_OPERATORS_TTL, 50_000),
        }
    }

    /// The document, `None` for a parcel the lambdas do not know (404).
    /// Upstream's `getLandOperators` re-throws on a transport error and on
    /// any other non-2xx, so a fault is an error, never "nobody manages it".
    pub async fn fetch(&self, parcel: Parcel) -> Result<Arc<Option<LandOperators>>, String> {
        let url = format!("{}/parcels/{}/{}/operators", self.base, parcel.x, parcel.y);
        self.cache
            .get_or_fetch(parcel.canonical(), || async move {
                let resp = self
                    .http
                    .get(&url)
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                    .map_err(|e| format!("LAND operators request failed: {e}"))?;
                if resp.status().as_u16() == 404 {
                    return Ok(Arc::new(None));
                }
                if !resp.status().is_success() {
                    return Err(format!(
                        "LAND operators answered HTTP {}",
                        resp.status().as_u16()
                    ));
                }
                resp.json::<LandOperators>()
                    .await
                    .map(|ops| Arc::new(Some(ops)))
                    .map_err(|e| format!("LAND operators bad body: {e}"))
            })
            .await
    }
}

fn store_unavailable(store: &'static str, e: &sqlx::Error) -> AuthorityNotEstablished {
    AuthorityNotEstablished::store_unavailable(store, e)
}

/// An admission memo entry: the holder or the fault, and the publication
/// it was read under (`None` for a source without publications).
type MemoizedOwner = (Result<Option<Address>, String>, Option<Observation>);

/// `lookup`, waited on at most [`ADMISSION_LOOKUP_BUDGET`] in a task of its
/// own (a caller that stops waiting leaves it to finish): the answer or the
/// fault as the admission memo keeps it, with the lookup's observation, and
/// whether the fault is the index not being current for an authorization
/// (a pass between walking and publishing it), which the memo does not keep.
///
/// The budget is the source's own, never a caller's time left: a caller
/// with less time bounds the wait by its own deadline, which cancels it
/// before it files anything. A timeout the memo keeps is then the source's
/// over its full budget, and never one caller's short one, which would
/// refuse the world to every caller for [`ADMISSION_OWNER_MEMO`]. The
/// budget is shorter than an admission's deadline, so the admission that
/// starts a lookup outlasts it and files its timeout: with equal lengths,
/// the deadline, set first, would end first, and the timeout would be
/// filed only when both fell in the same timer tick.
async fn timed_owner_lookup(lookup: OwnerLookup) -> (MemoizedOwner, bool) {
    let lookup = tokio::spawn(lookup);
    match tokio::time::timeout(ADMISSION_LOOKUP_BUDGET, lookup).await {
        Ok(Ok((answer, observed))) => {
            let not_current = matches!(
                answer,
                Err(AuthorityNotEstablished::UndeterminedStoreUnavailable {
                    store: NAMES_NOT_CURRENT,
                    ..
                })
            );
            (
                (
                    answer.map_err(|e| match e {
                        AuthorityNotEstablished::UndeterminedStoreUnavailable {
                            reason_for_operators,
                            ..
                        } => reason_for_operators,
                        other => other.to_string(),
                    }),
                    observed,
                ),
                not_current,
            )
        }
        Ok(Err(join)) => ((Err(format!("owner lookup failed: {join}")), None), false),
        Err(_) => ((Err("owner lookup timed out".to_string()), None), false),
    }
}

/// The bare label the NAME source is asked about for `world`: a DCL NAME
/// world's one label (lowercase alphanumerics under a single `.dcl.eth`).
/// `None` for any other world, which no DCL NAME owns. The one place a world
/// becomes a label: no source strips a suffix again.
fn dcl_label(world: &WorldName) -> Option<&str> {
    world.owner_label().filter(|_| world.is_dcl_world_name())
}

/// A NAME source's owner answer as the owner questions take it.
fn owner_answer(
    answer: Result<crate::chain_index::names::Answer<Option<String>>, NamesError>,
) -> (
    Result<Option<Address>, AuthorityNotEstablished>,
    Option<Observation>,
) {
    match answer {
        Ok(answer) => (
            answer
                .value
                .map(|owner| {
                    Address::parse(&owner)
                        .map_err(|e| reader_unavailable("DCL NAME source", &e.to_string()))
                })
                .transpose(),
            answer.observation,
        ),
        Err(e) => (Err(names_unavailable(&e)), None),
    }
}

/// The NAME source could not answer: undetermined, never "nobody holds it".
fn names_unavailable(e: &NamesError) -> AuthorityNotEstablished {
    match e {
        NamesError::NotEstablished(_) => reader_unavailable(NAMES_NOT_CURRENT, &e.to_string()),
        // A transient database fault is answered as the index not being
        // current: refused, and retryable. The client gets a fixed reason;
        // the fault itself is for the log.
        NamesError::Transient(fault) => {
            tracing::warn!(error = %fault, "DCL NAME read hit a transient fault; refused as retryable");
            reader_unavailable(NAMES_NOT_CURRENT, NAMES_READ_INTERRUPTED)
        }
        // Not transient: refused like any undetermined owner, not retried.
        NamesError::Ambiguous(_) => reader_unavailable(NAMES_AMBIGUOUS, &e.to_string()),
        NamesError::Failed(_) => reader_unavailable("DCL NAME source", &e.to_string()),
    }
}

/// The store a refusal names when the NAME source cannot establish an owner
/// now (the index not current for an authorization, or a transient database
/// fault reading it): undetermined, and short-lived.
const NAMES_NOT_CURRENT: &str = "DCL NAME source (not established)";

/// The reason a refusal gives for a transient fault reading the names index.
const NAMES_READ_INTERRUPTED: &str = "the ethereum nft index could not be read just now: NAME ownership cannot be established; retry shortly";

/// The store a refusal names when two holders claim the NAME's label once
/// lowercased: undetermined until a transfer resolves it, not by waiting.
const NAMES_AMBIGUOUS: &str = "DCL NAME source (ambiguous label)";

/// The names index's reason when `why` is its transient "cannot establish an
/// owner now" ([`NAMES_NOT_CURRENT`]); `None` for every other refusal, an
/// ambiguous label ([`NAMES_AMBIGUOUS`]) included. A write answers this
/// case as the names index being unavailable, a retryable 503, not as a
/// denial.
pub fn names_not_current(why: &AuthorityNotEstablished) -> Option<&str> {
    match why {
        AuthorityNotEstablished::UndeterminedStoreUnavailable {
            store: NAMES_NOT_CURRENT,
            reason_for_operators,
        } => Some(reason_for_operators),
        _ => None,
    }
}

fn reader_unavailable(store: &'static str, reason: &str) -> AuthorityNotEstablished {
    AuthorityNotEstablished::UndeterminedStoreUnavailable {
        store,
        reason_for_operators: reason.to_string(),
    }
}

pub struct Policy {
    pool: PgPool,
    personal_worlds: PersonalWorldsPolicy,
    bans: Arc<dyn BanStatus>,
    /// The marketplace subgraph reader the NAME cache [`Policy::note_owner`]
    /// seeds when the NAME source is that subgraph; no LAND reads.
    marketplace: Option<Arc<ChainIndex>>,
    /// The node's DCL NAME source ([`Policy::with_name_authority`]); `None`
    /// refuses every NAME ownership question the row itself cannot answer.
    /// Every read here is an authorization.
    name_authority: Option<Arc<dyn NameAuthority>>,
    /// The LAND manager document reader (`COMMS_LAND_OPERATORS_URL`), read
    /// only without an attached `land_authz` index; `None` admits no LAND
    /// operator there.
    land_operators: Option<Arc<LandOperatorsReader>>,
    /// The LAND authorization index (`land_authz`): the only LAND authority
    /// when attached, undetermined until its fold is published; `None`
    /// leaves the manager document reader above as the only source.
    land_authz: Option<Arc<LandAuthzState>>,
    /// `MAX_PARCELS`: a scene's parcel cap where no override row says otherwise.
    max_parcels: u32,
    /// `ALLOW_ENS_DOMAINS`: the ENS owner reader; `None` leaves ENS worlds unowned.
    ens: Option<Arc<EnsResolver>>,
    /// `ENS_MAX_SIZE`: an ENS world's size cap.
    ens_max_size_bytes: i64,
    /// World key -> the authority's admission-time answer or fault, and the
    /// publication it was read under (a hit is served only while that
    /// publication stands and is current), single-flight.
    admission_owners: TtlMap<String, MemoizedOwner>,
    /// `(world key, the publication its memo entry was read under)` -> the
    /// re-read in flight once that publication no longer stands: the
    /// admissions holding the same obsolete entry share it.
    admission_refreshes: Coalesce<(String, Observation), MemoizedOwner>,
    /// A publication -> whether it still stands and is current, the check in
    /// flight: concurrent memo hits under one publication share one read.
    /// Nothing is kept past the check, so a withdrawal is seen by the next
    /// check; a hit that joins a check already in flight takes its answer
    /// (at most one check's duration behind its own).
    admission_checks: Coalesce<Observation, bool>,
    /// The DAO name deny list and `BLOCKED_WORLD_NAMES`, which
    /// [`AccessPolicy::world_admission`](crate::comms::interfaces::AccessPolicy::world_admission)
    /// applies (upstream `isWorldValid`'s `checkNameDenyList`). ONE list, with ONE memo, shared
    /// with the world reads and the deploy core ([`Policy::names`]), as upstream shares one
    /// `nameDenyListChecker`.
    names: Arc<crate::core::names::NameDenyList>,
}

impl Policy {
    /// A `social.scene_bans` row bans `address` from the scene `place_id`.
    pub async fn is_scene_banned(
        &self,
        place_id: &str,
        address: &Address,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM social.scene_bans WHERE place_id = $1 AND banned_address = $2)")
            .bind(place_id)
            .bind(address)
            .fetch_one(&self.pool)
            .await
    }

    pub fn new(
        pool: PgPool,
        personal_worlds: PersonalWorldsPolicy,
        marketplace: Option<Arc<ChainIndex>>,
    ) -> Self {
        Self {
            bans: Arc::new(Moderation::new(pool.clone())),
            pool,
            personal_worlds,
            marketplace,
            name_authority: None,
            land_operators: None,
            land_authz: None,
            max_parcels: DEFAULT_MAX_PARCELS,
            ens: None,
            ens_max_size_bytes: DEFAULT_ENS_MAX_SIZE_BYTES,
            admission_owners: TtlMap::bounded(ADMISSION_OWNER_MEMO, ADMISSION_OWNER_MAX_ENTRIES),
            admission_refreshes: Coalesce::new(),
            admission_checks: Coalesce::new(),
            names: Arc::default(),
        }
    }

    /// The name deny list this policy and its other consumers share (an empty
    /// `BLOCKED_WORLD_NAMES` until set).
    pub fn with_name_deny_list(mut self, names: Arc<crate::core::names::NameDenyList>) -> Self {
        self.names = names;
        self
    }

    /// The shared name deny list: `CoreState` reads this one instance.
    pub fn names(&self) -> &Arc<crate::core::names::NameDenyList> {
        &self.names
    }

    /// The node's DCL NAME source (selected once, by the shop).
    pub fn with_name_authority(mut self, authority: Option<Arc<dyn NameAuthority>>) -> Self {
        self.name_authority = authority;
        self
    }

    /// The test policies' NAME source: their marketplace reader's subgraph,
    /// when it names one (a testnet node's selection).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_subgraph_names(mut self) -> Self {
        self.name_authority = self
            .marketplace
            .clone()
            .filter(|m| m.settings.marketplace_subgraph_url.is_some())
            .map(|m| {
                Arc::new(crate::chain_index::names::SubgraphNames(m)) as Arc<dyn NameAuthority>
            });
        self
    }

    /// Turns on ENS worlds with their owner reader and size cap.
    pub fn with_ens(mut self, ens: Option<Arc<EnsResolver>>, max_size_bytes: i64) -> Self {
        self.ens = ens;
        self.ens_max_size_bytes = max_size_bytes;
        self
    }

    /// Whether ENS (`*.eth`) worlds are published and owned here.
    pub fn ens_enabled(&self) -> bool {
        self.ens.is_some()
    }

    /// Whether any authority can name an owner of `world`: a `.dcl.eth`
    /// label, or an ENS name while ENS worlds are enabled.
    pub(crate) fn ownable(&self, world: &WorldName) -> bool {
        world.owner_label().is_some()
            || (world.is_ens_world() && self.ens_enabled() && crate::ens::resolvable(world.key()))
    }

    /// Whether `world`'s owner comes from a live authority. Without one the
    /// reads use `worlds.owner` and [`Self::is_owner`] refuses DCL NAME worlds.
    pub(crate) fn has_live_authority(&self, world: &WorldName) -> bool {
        world.is_ens_world() || self.names_reader().is_some()
    }

    pub fn with_max_parcels(mut self, max_parcels: u32) -> Self {
        self.max_parcels = max_parcels;
        self
    }

    pub fn with_ban_status(mut self, bans: Arc<dyn BanStatus>) -> Self {
        self.bans = bans;
        self
    }

    pub fn with_land_operators(mut self, reader: Option<LandOperatorsReader>) -> Self {
        self.land_operators = reader.map(Arc::new);
        self
    }

    pub fn with_land_authz(mut self, land: Option<Arc<LandAuthzState>>) -> Self {
        self.land_authz = land;
        self
    }

    /// Configured chain identity for storage's ownership-history checks.
    pub fn land_authz_settings(&self) -> Option<&crate::land_authz::Settings> {
        self.land_authz.as_ref().map(|land| &land.settings)
    }

    /// The LAND manager document reader, when `COMMS_LAND_OPERATORS_URL` is set.
    pub fn land_operators_reader(&self) -> Option<&Arc<LandOperatorsReader>> {
        self.land_operators.as_ref()
    }

    /// The LAND manager document of a Genesis parcel (the shape of
    /// `/lambdas/parcels/{x}/{y}/operators`). With a `land_authz` index
    /// attached, its published fold is the only authority: before it has a
    /// fresh one the answer is undetermined
    /// ([`AuthorityNotEstablished::land_index_not_ready`]), and
    /// `COMMS_LAND_OPERATORS_URL` does not stand in. Only a policy built
    /// without the index reads that URL. `Ok(None)` means no source can
    /// answer (no index attached, no URL), which every caller treats as "no
    /// LAND evidence", never as an empty document; `Ok(Some(None))` is a
    /// parcel the source does not know.
    pub async fn land_document(
        &self,
        parcel: Parcel,
    ) -> Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished> {
        if let Some(land) = self.land_authz.as_ref() {
            let Some(mut snapshot) = land.ready_snapshot().await else {
                return Err(AuthorityNotEstablished::land_index_not_ready());
            };
            let rights = land
                .store()
                .rights_on(&mut snapshot.tx, parcel.x, parcel.y)
                .await
                .map_err(|e| store_unavailable("land_authz store", &e))?;
            // The deploy column: a parcel's cleared update-operator leg (the
            // zero address lamb2's `/operators` answers) falls back to its
            // estate's, so storage management and the comms protected set
            // keep the estate's update operator, as `can_deploy` does.
            return Ok(Some(Arc::new(rights.map(|r| LandOperators {
                owner: r.subject.owner,
                operator: r.subject.operator,
                update_operator: r.subject.deploy_update_operator,
                update_managers: r.operators.update_managers,
                approved_for_all: r.operators.approved_for_all,
            }))));
        }
        match self.land_operators.as_ref() {
            Some(reader) => reader
                .fetch(parcel)
                .await
                .map(Some)
                .map_err(|e| reader_unavailable("LAND operators reader", &e)),
            None => Ok(None),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn personal_worlds(&self) -> &PersonalWorldsPolicy {
        &self.personal_worlds
    }

    /// The size cap a publish to `world` must stay under.
    pub fn world_size_cap(&self, world: &WorldName) -> i64 {
        if world.is_ens_world() {
            return self.ens_max_size_bytes;
        }
        self.personal_worlds
            .size_cap_for(world, MAX_SCENE_SIZE_BYTES)
    }

    /// The parcel and size caps of a publish to `world`, the ones
    /// `GET /world/{name}/limits` reports. An override's size replaces the
    /// personal-world cap too: the operator set it for that world. An ENS
    /// world's size is `ENS_MAX_SIZE` whatever an override says (the upstream
    /// checks ENS before its whitelist).
    pub async fn world_limits(&self, world: &WorldName) -> Result<WorldLimits, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.world_limits_on(&mut conn, world).await
    }

    pub async fn world_limits_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
    ) -> Result<WorldLimits, sqlx::Error> {
        let row: Option<(Option<i32>, Option<i64>)> = sqlx::query_as(
            "SELECT max_parcels, max_size_bytes FROM worlds.world_limit_overrides WHERE world_name = $1",
        )
        .bind(world.key())
        .fetch_optional(&mut *conn)
        .await?;
        let (parcels, mut size) = row.unwrap_or_default();
        if world.is_ens_world() {
            size = None;
        }
        Ok(WorldLimits {
            max_parcels: parcels.map_or(self.max_parcels, |n| {
                u32::try_from(n).unwrap_or_else(|_| {
                    tracing::warn!(world = %world.key(), parcels = n, "negative stored parcel limit; admitting none");
                    0
                })
            }),
            max_size_bytes: size.unwrap_or_else(|| self.world_size_cap(world)),
            size_overridden: size.is_some() || world.is_ens_world(),
        })
    }

    pub async fn world(&self, world: &WorldName) -> Result<Option<WorldRow>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.world_on(&mut conn, world).await
    }

    pub async fn world_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
    ) -> Result<Option<WorldRow>, sqlx::Error> {
        let row = sqlx::query(concat!(
            "SELECT w.name, w.owner, w.access_type, w.access_secret_hash, w.access_nft, w.blocked_since, \
                    q.created_at AS quota_blocked_since, w.mirror_source, ",
            crate::core::quota::quota_blockable_world!(),
            " AS quota_blockable \
             FROM worlds.worlds w LEFT JOIN worlds.quota_blocks q ON q.wallet = w.owner AND ",
            crate::core::quota::quota_blockable_world!(),
            " WHERE w.name = $1"
        ))
        .bind(world.key())
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|r| WorldRow {
            name: r.get("name"),
            owner: r
                .get::<Option<String>, _>("owner")
                .and_then(|o| Address::parse(&o).ok()),
            access_type: AccessType::parse(&r.get::<String, _>("access_type"))
                .unwrap_or(AccessType::Unrestricted),
            access_secret_hash: r.get("access_secret_hash"),
            access_nft: r.get("access_nft"),
            blocked_since: r.get("blocked_since"),
            quota_blocked_since: r.get("quota_blocked_since"),
            quota_blockable: r.get("quota_blockable"),
            mirror_source: r.get("mirror_source"),
        }))
    }

    /// `world`'s quota block as admission applies it; `None` without a row.
    pub async fn quota_blocked_since(
        &self,
        world: &WorldName,
    ) -> Result<Option<NaiveDateTime>, sqlx::Error> {
        Ok(match self.world(world).await? {
            Some(row) => self.live_quota_block(world, &row).await,
            None => None,
        })
    }

    /// The block of `world`'s live holder when the authority names one other
    /// than the stored owner; else (or on a fault) the stored owner's.
    async fn live_quota_block(&self, world: &WorldName, row: &WorldRow) -> Option<NaiveDateTime> {
        let stored = row.quota_blocked_since;
        if !row.quota_blockable || !self.ownable(world) || !self.has_live_authority(world) {
            return stored;
        }
        let holder = match self.admission_owner(world, Some(row)).await {
            Ok(Some(holder)) if Some(&holder) != row.owner.as_ref() => holder,
            _ => return stored,
        };
        sqlx::query_scalar("SELECT created_at FROM worlds.quota_blocks WHERE wallet = $1")
            .bind(&holder)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(%world, error = %e, "live holder's quota block unread; stored owner's used");
                stored
            })
    }

    /// The owner the row names without the name authority: the personal
    /// world's address or `worlds.owner`.
    fn stored_owner(&self, world: &WorldName, row: Option<&WorldRow>) -> Option<Address> {
        if !self.ownable(world) {
            return None;
        }
        self.personal_worlds
            .owner_of(world)
            .or_else(|| row.and_then(|r| r.owner.clone()))
    }

    /// The DCL NAME labels `actor` holds now; `Ok(None)` without a names reader.
    pub async fn held_name_labels(
        &self,
        actor: &Address,
    ) -> Result<Option<Vec<String>>, AuthorityNotEstablished> {
        self.held_name_labels_using(None, actor).await
    }

    /// [`Self::held_name_labels`], read on `conn` when given: a session the
    /// caller holds (a partial upload's), never a second pool connection.
    pub async fn held_name_labels_using(
        &self,
        conn: Option<&mut sqlx::PgConnection>,
        actor: &Address,
    ) -> Result<Option<Vec<String>>, AuthorityNotEstablished> {
        let Some(names) = self.names_reader() else {
            return Ok(None);
        };
        let answer = match conn {
            Some(conn) => {
                names
                    .owned_names_on(conn, actor.as_str(), Purpose::Authorize)
                    .await
            }
            None => names.owned_names(actor.as_str(), Purpose::Authorize).await,
        };
        answer
            .map(|answer| Some(answer.value.iter().map(|n| n.name.to_lowercase()).collect()))
            .map_err(|e| names_unavailable(&e))
    }

    /// The node's DCL NAME source, when one is selected.
    fn names_reader(&self) -> Option<&Arc<dyn NameAuthority>> {
        self.name_authority.as_ref()
    }

    /// The name authority's answer: does `actor` hold `world`'s label now?
    async fn authority_owns(&self, world: &WorldName, actor: &Address) -> PermissionDecision {
        self.authority_owns_using(None, world, actor).await
    }

    /// [`Self::authority_owns`], the NAME read on `conn` when given.
    async fn authority_owns_using(
        &self,
        conn: Option<&mut sqlx::PgConnection>,
        world: &WorldName,
        actor: &Address,
    ) -> PermissionDecision {
        if world.is_ens_world() {
            return match self.live_name_owner(world).await {
                Ok(Some(owner)) if owner == *actor => PermissionDecision::Allowed,
                Ok(_) => PermissionDecision::refused(NOT_OWNER_MSG),
                Err(e) => PermissionDecision::Refused(e),
            };
        }
        let Some(label) = dcl_label(world) else {
            return PermissionDecision::refused(NOT_OWNER_MSG);
        };
        let Some(names) = self.names_reader() else {
            return PermissionDecision::refused(NO_NAME_AUTHORITY_MSG);
        };
        // The label's one holder, not "the actor's list holds the label":
        // two holders of one label after lowercasing establish nobody.
        let answer = match conn {
            Some(conn) => names.name_owner_on(conn, label, Purpose::Authorize).await,
            None => names.name_owner(label, Purpose::Authorize).await,
        };
        match answer {
            Ok(answer) if answer.value.as_deref() == Some(actor.as_str()) => {
                PermissionDecision::Allowed
            }
            Ok(_) => PermissionDecision::refused(NOT_OWNER_MSG),
            Err(e) => PermissionDecision::Refused(names_unavailable(&e)),
        }
    }

    /// The NAME's current holder by the same authority as [`Self::is_owner`]:
    /// the personal world's address, the ENS registry for an ENS world, else
    /// the names reader; no reader or a reader fault is undetermined,
    /// `Ok(None)` when nobody holds it (or no authority can own the name).
    pub async fn live_name_owner(
        &self,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        self.name_owner_lookup(world).await.0
    }

    /// [`Self::live_name_owner`], a DCL NAME read on `conn` when given.
    pub async fn live_name_owner_using(
        &self,
        conn: Option<&mut sqlx::PgConnection>,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        let Some(conn) = conn else {
            return self.live_name_owner(world).await;
        };
        // Personal and ENS worlds read no database.
        if self.personal_worlds.owner_of(world).is_some() || world.is_ens_world() {
            return self.live_name_owner(world).await;
        }
        let Some(label) = dcl_label(world) else {
            return Ok(None);
        };
        let Some(names) = self.names_reader() else {
            return Err(reader_unavailable("DCL NAME source", NO_NAME_AUTHORITY_MSG));
        };
        owner_answer(names.name_owner_on(conn, label, Purpose::Authorize).await).0
    }

    /// Inside the transaction on `conn` that writes a publish of `world`,
    /// after it took the world's locks: the NAME source's publication held
    /// until that transaction ends ([`NameAuthority::hold_publication_on`]),
    /// then `holder` confirmed as the NAME's holder under it. The publish
    /// was authorized before that transaction began, so a fold withdrawn or
    /// a holder replaced since then refuses the write, and no withdrawal or
    /// refold commits until the write has. Personal and ENS worlds, and a
    /// source without publications (the subgraph), have nothing to hold.
    pub async fn confirm_name_holder_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
        holder: &Address,
    ) -> Result<(), AuthorityNotEstablished> {
        if self.personal_worlds.owner_of(world).is_some() || world.is_ens_world() {
            return Ok(());
        }
        let (Some(label), Some(names)) = (dcl_label(world), self.names_reader()) else {
            return Ok(());
        };
        if !names.observes() {
            return Ok(());
        }
        names
            .hold_publication_on(conn)
            .await
            .map_err(|e| names_unavailable(&e))?;
        match owner_answer(names.name_owner_on(conn, label, Purpose::Authorize).await).0? {
            Some(owner) if owner == *holder => Ok(()),
            _ => Err(AuthorityNotEstablished::RefusedLacksAuthority {
                detail: format!("{holder} no longer holds the NAME of {world}"),
            }),
        }
    }

    /// [`Self::live_name_owner`] as a future that owns what it needs, so a
    /// caller that stops waiting leaves it to finish and fill the memo.
    fn name_owner_lookup(&self, world: &WorldName) -> OwnerLookup {
        use futures::FutureExt;
        let ready = |answer| futures::future::ready((answer, None)).boxed();
        if let Some(owner) = self.personal_worlds.owner_of(world) {
            return ready(Ok(Some(owner)));
        }
        if world.is_ens_world() {
            let Some(ens) = self.ens.clone() else {
                return ready(Ok(None));
            };
            let world = world.clone();
            return async move {
                (
                    ens.owner(&world)
                        .await
                        .map_err(|e| reader_unavailable("ENS owner reader", &e)),
                    None,
                )
            }
            .boxed();
        }
        // A label no NAME can have is never looked up.
        let Some(label) = dcl_label(world).map(str::to_string) else {
            return ready(Ok(None));
        };
        let Some(names) = self.names_reader().cloned() else {
            return ready(Err(reader_unavailable(
                "DCL NAME source",
                NO_NAME_AUTHORITY_MSG,
            )));
        };
        async move { owner_answer(names.name_owner(&label, Purpose::Authorize).await) }.boxed()
    }

    /// [`Self::current_owner`] for admission: the memo's answer, filled here
    /// or joined in flight, shared by every caller for
    /// [`ADMISSION_OWNER_MEMO`], a fault included except the source's "not
    /// established now" (the index between walking and publishing a pass),
    /// which the next caller reads again. The exact entry returned is
    /// validated: one read under a publication is served only while that
    /// publication stands and is current enough to authorize; otherwise the
    /// owner is read again and filed over it (a slot another caller waits on
    /// is never dropped). Concurrent validations of one publication share
    /// one check, and concurrent re-reads of one world over one obsolete
    /// entry share one read; neither keeps its answer past the read. The
    /// wait, the validation and any re-read share one
    /// [`ADMISSION_OWNER_TIMEOUT`] deadline.
    async fn admission_owner(
        &self,
        world: &WorldName,
        row: Option<&WorldRow>,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        let personal = self.personal_worlds.owner_of(world).is_some();
        if personal || !self.ownable(world) || !self.has_live_authority(world) {
            return self.owner_from(None, world, row).await;
        }
        let key = world.key().to_string();
        let deadline = tokio::time::Instant::now() + ADMISSION_OWNER_TIMEOUT;
        let answer = tokio::time::timeout_at(deadline, async {
            let lookup = self.name_owner_lookup(world);
            // A refusal for an index that is not current is not kept: the
            // pass publishes within moments, and the next caller reads again.
            let entry = match self
                .admission_owners
                .get_or_fetch(key.clone(), || async move {
                    match timed_owner_lookup(lookup).await {
                        (entry, false) => Ok(entry),
                        (entry, true) => Err(entry),
                    }
                })
                .await
            {
                Ok(entry) | Err(entry) => entry,
            };
            let Some(observed) = entry.1 else {
                return entry;
            };
            if self.publication_stands(observed).await {
                return entry;
            }
            // A re-read joined from another admission is served only as the
            // memo serves one: while the publication it was read under
            // stands (a newer one may have come while it was in flight). A
            // joined failure is read again rather than spread, as the shop's
            // joined reads are: the leader's fault or timeout does not deny a
            // joiner that has time of its own left. A source that fails fast
            // is then read once per joiner too, each read bounded and its
            // fault filed for the callers after; a lookup is never aborted,
            // so those reads outlive callers that gave up on them. The
            // re-read runs under its leader's deadline, which cancels it
            // before it files anything when the leader runs out of time.
            self.admission_refreshes
                .run_accepting(
                    (key.clone(), observed),
                    || async {
                        let (fresh, not_current) =
                            timed_owner_lookup(self.name_owner_lookup(world)).await;
                        if !not_current {
                            self.admission_owners.insert(key.clone(), fresh.clone());
                        }
                        fresh
                    },
                    |(answer, read_under)| async move {
                        match (answer, read_under) {
                            (Err(_), _) => false,
                            (Ok(_), Some(read_under)) => self.publication_stands(read_under).await,
                            (Ok(_), None) => true,
                        }
                    },
                )
                .await
        })
        .await
        .unwrap_or_else(|_| (Err("owner lookup timed out".to_string()), None));
        answer
            .0
            .map_err(|e| reader_unavailable("name authority", &e))
    }

    /// Whether an answer read under `observed` may still authorize: the
    /// publication stands and is current. Concurrent checks of one
    /// publication share one read (a caller joining one in flight takes its
    /// answer), and none is kept past it.
    async fn publication_stands(&self, observed: Observation) -> bool {
        let Some(names) = self.names_reader() else {
            return false;
        };
        self.admission_checks
            .run(observed, || async move {
                names
                    .still_current(&observed, Purpose::Authorize)
                    .await
                    .unwrap_or(false)
            })
            .await
    }

    /// Records `owner` as `world`'s holder, an answer the caller just proved,
    /// in every memo the owner questions read. Not for a DCL NAME when the
    /// source reads publications (the nft index): the note carries no
    /// observation, and a memo there serves only an answer filed under the
    /// publication it was read under, so the next read asks the index.
    pub fn note_owner(&self, world: &WorldName, owner: Option<&Address>) {
        if world.personal_owner().is_some() || !self.ownable(world) {
            return;
        }
        if world.is_ens_world() {
            self.admission_owners
                .insert(world.key().to_string(), (Ok(owner.cloned()), None));
            if let Some(ens) = self.ens.as_ref() {
                ens.note_owner(world, owner);
            }
            return;
        }
        if self.names_reader().is_none_or(|names| names.observes()) {
            return;
        }
        self.admission_owners
            .insert(world.key().to_string(), (Ok(owner.cloned()), None));
        if let (Some(label), Some(market)) = (world.owner_label(), self.marketplace.as_ref()) {
            market.graph.name_owner.insert(
                label.to_lowercase(),
                Arc::new(owner.map(|o| o.as_str().to_string())),
            );
        }
    }

    /// The live holders of many worlds at once for the background reconcile,
    /// batched and outside every memo: world key -> holder, or the fault.
    /// Personal worlds and names no live authority can own are left out.
    pub(crate) async fn reconcile_owners(
        &self,
        worlds: &[WorldName],
    ) -> std::collections::HashMap<String, Result<Option<Address>, String>> {
        let mut out = std::collections::HashMap::new();
        let mut dcl: Vec<(&WorldName, String)> = Vec::new();
        let mut ens: Vec<String> = Vec::new();
        for world in worlds {
            if world.personal_owner().is_some()
                || !self.ownable(world)
                || !self.has_live_authority(world)
            {
                continue;
            }
            if world.is_ens_world() {
                ens.push(world.key().to_string());
            } else if let Some(label) = dcl_label(world) {
                dcl.push((world, label.to_string()));
            }
        }
        if let (Some(resolver), false) = (self.ens.as_ref(), ens.is_empty()) {
            out.extend(resolver.owners_uncached(&ens).await);
        }
        if let (Some(names), false) = (self.names_reader(), dcl.is_empty()) {
            let labels: Vec<String> = dcl.iter().map(|(_, l)| l.clone()).collect();
            let answer = names.name_owners(&labels, Purpose::Authorize).await;
            for (world, label) in dcl {
                // A label the source left out (two holders) is unknown, and an
                // unavailable source is a fault: never a confirmed absence a
                // reconcile would revoke on.
                let owner = match &answer {
                    Ok(answer) => match answer.value.get(&label) {
                        Some(Some(owner)) => {
                            Address::parse(owner).map(Some).map_err(|e| e.to_string())
                        }
                        Some(None) => Ok(None),
                        None => Err(format!("the DCL NAME {label} has no established holder")),
                    },
                    Err(e) => Err(e.to_string()),
                };
                out.insert(world.key().to_string(), owner);
            }
        }
        out
    }

    /// Whether `actor` owns `world` (see the decision table): the answer
    /// every mutation and scene-admin check takes. Never `worlds.owner`: a
    /// transferred NAME refuses its previous holder at once (the reader
    /// memoizes for `marketplace::graph::OWNED_TTL`), and without a reader a
    /// DCL NAME world has no owner here.
    pub async fn is_owner(&self, world: &WorldName, actor: &Address) -> PermissionDecision {
        if !self.ownable(world) {
            return PermissionDecision::refused(NOT_OWNER_MSG);
        }
        if let Some(owner) = self.personal_worlds.owner_of(world) {
            return if owner == *actor {
                PermissionDecision::Allowed
            } else {
                PermissionDecision::refused(NOT_OWNER_MSG)
            };
        }
        if self.has_live_authority(world) {
            return self.authority_owns(world, actor).await;
        }
        tracing::warn!(world = %world, "no marketplace names reader; NAME ownership denied (fail-closed)");
        PermissionDecision::refused(NO_NAME_AUTHORITY_MSG)
    }

    /// Whether a scene `signer` signed could have been published to `world`
    /// here: the authority half of [`Self::can_deploy`] a read-through copy
    /// is held to. The personal world's own address (whatever this realm's
    /// personal-worlds cap), else the NAME holder the names reader names; no
    /// reader refuses (fail-closed) and a reader fault is undetermined. So a
    /// read-through fills only DCL-NAME and personal worlds whose scenes the
    /// NAME holder (the address) signed, and an ENS world is never asked for
    /// (`WorldName::is_dcl_world_name`). A grantee's scene is refused here (the
    /// grants of a world this node does not hold live upstream); the mirror's
    /// `Signatures::upstream_grant` may still take it on the upstream's word
    /// under `WORLDS_READ_THROUGH_TRUST_UPSTREAM_GRANTS`.
    pub async fn may_have_published(
        &self,
        world: &WorldName,
        signer: &Address,
    ) -> PermissionDecision {
        if let Some(owner) = world.personal_owner() {
            return if owner == *signer {
                PermissionDecision::Allowed
            } else {
                PermissionDecision::refused(NOT_OWNER_MSG)
            };
        }
        if world.is_ens_world() {
            return PermissionDecision::refused(NOT_OWNER_MSG);
        }
        self.authority_owns(world, signer).await
    }

    /// The holder every owner read reports (GET /permissions, limits): the
    /// personal world's address, else the live authority by name
    /// ([`Self::live_name_owner`]), else, only without a names reader, the
    /// stored `worlds.owner`. A stale row never answers while an authority is
    /// configured; a fault is undetermined. Admission reads the same answer
    /// through a bounded memo ([`Self::admission_owner`]).
    pub async fn current_owner(
        &self,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        if self.has_live_authority(world) || !self.ownable(world) {
            return self.owner_from(None, world, None).await;
        }
        let mut conn = self
            .pool
            .acquire()
            .await
            .map_err(|e| store_unavailable("worlds.worlds", &e))?;
        self.current_owner_on(&mut conn, world).await
    }

    pub async fn current_owner_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        let row = if self.has_live_authority(world) || !self.ownable(world) {
            None
        } else {
            self.world_on(&mut *conn, world)
                .await
                .map_err(|e| store_unavailable("worlds.worlds", &e))?
        };
        self.owner_from(Some(conn), world, row.as_ref()).await
    }

    /// [`Self::current_owner`] over an already read row, a live NAME read on
    /// `conn` when given.
    async fn owner_from(
        &self,
        conn: Option<&mut sqlx::PgConnection>,
        world: &WorldName,
        row: Option<&WorldRow>,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        if let Some(owner) = self.personal_worlds.owner_of(world) {
            return Ok(Some(owner));
        }
        if !self.ownable(world) {
            return Ok(None);
        }
        if self.has_live_authority(world) {
            return self.live_name_owner_using(conn, world).await;
        }
        Ok(row.and_then(|r| r.owner.clone()))
    }

    /// The admission-time owner check over [`Self::admission_owner`].
    async fn admission_owner_decision(
        &self,
        world: &WorldName,
        row: Option<&WorldRow>,
        actor: &Address,
    ) -> PermissionDecision {
        match self.admission_owner(world, row).await {
            Ok(Some(owner)) if owner == *actor => PermissionDecision::Allowed,
            Ok(Some(_)) => PermissionDecision::refused(NOT_OWNER_MSG),
            Ok(None) if self.ownable(world) && !self.has_live_authority(world) => {
                tracing::warn!(world = %world, "no marketplace names reader; NAME ownership denied (fail-closed)");
                PermissionDecision::refused(NO_NAME_AUTHORITY_MSG)
            }
            Ok(None) => PermissionDecision::refused(NOT_OWNER_MSG),
            Err(e) => PermissionDecision::Refused(e),
        }
    }

    /// Whether `actor` holds `permission` world-wide (no parcel scoping).
    pub async fn has_world_wide_permission(
        &self,
        world: &WorldName,
        permission: Permission,
        actor: &Address,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM worlds.world_permissions wp \
               WHERE wp.world_name = $1 AND wp.permission = $2 AND wp.address = $3 \
                 AND NOT EXISTS (SELECT 1 FROM worlds.world_permission_parcels wpp \
                                  WHERE (wpp.world_name, wpp.permission, wpp.address) = (wp.world_name, wp.permission, wp.address)))",
        )
        .bind(world.key())
        .bind(permission.as_str())
        .bind(actor)
        .fetch_one(&self.pool)
        .await
    }

    /// Whether `actor` belongs to a community on `world`'s allow-list
    /// ([`COMMUNITY_MEMBERSHIP_SQL`]).
    pub async fn is_listed_community_member(
        &self,
        world: &WorldName,
        actor: &Address,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM {COMMUNITY_MEMBERSHIP_SQL} AND c.id IN \
               (SELECT community_id FROM worlds.world_access_communities WHERE world_name = $1))"
        )))
        .bind(world.key())
        .bind(actor)
        .fetch_one(&self.pool)
        .await
    }

    /// The ids among `communities` `actor` is a member of, by the same rule.
    pub async fn member_communities(
        &self,
        actor: &Address,
        communities: &[uuid::Uuid],
    ) -> Result<BTreeSet<uuid::Uuid>, sqlx::Error> {
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT c.id FROM {COMMUNITY_MEMBERSHIP_SQL} AND c.id = ANY($1)"
        )))
        .bind(communities)
        .bind(actor)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// Whether `actor` holds `permission` covering every parcel of `required`:
    /// world-wide, or parcel-scoped over the full set (an empty set is
    /// covered by any grant). Both sides canonical `x,y`.
    pub async fn has_permission_covering(
        &self,
        world: &WorldName,
        permission: Permission,
        actor: &Address,
        required: &ParcelSet,
    ) -> Result<bool, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.has_permission_covering_on(&mut conn, world, permission, actor, required)
            .await
    }

    pub async fn has_permission_covering_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
        permission: Permission,
        actor: &Address,
        required: &ParcelSet,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM worlds.world_permissions wp \
               LEFT JOIN worlds.world_permission_parcels wpp \
                 ON (wpp.world_name, wpp.permission, wpp.address) = (wp.world_name, wp.permission, wp.address) \
               WHERE wp.world_name = $1 AND wp.permission = $2 AND wp.address = $3 \
               GROUP BY wp.world_name, wp.permission, wp.address \
               HAVING count(wpp.parcel) = 0 \
                   OR count(DISTINCT wpp.parcel) FILTER (WHERE wpp.parcel = ANY($4::text[])) = cardinality($4::text[]))",
        )
        .bind(world.key())
        .bind(permission.as_str())
        .bind(actor)
        .bind(required.canonical())
        .fetch_one(&mut *conn)
        .await
    }

    /// The deployed scenes of `world` whose footprint overlaps `parcels`.
    pub async fn overlapping_scenes(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<Vec<(SceneId, ParcelSet)>, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.overlapping_scenes_on(&mut conn, world, parcels).await
    }

    pub async fn overlapping_scenes_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<Vec<(SceneId, ParcelSet)>, sqlx::Error> {
        if parcels.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT entity_id, parcels FROM worlds.world_scenes \
             WHERE world_name = $1 AND parcels && $2::text[] ORDER BY entity_id",
        )
        .bind(world.key())
        .bind(parcels.canonical())
        .fetch_all(&mut *conn)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                let stored: Vec<String> = r.get("parcels");
                let footprint = stored
                    .iter()
                    .filter_map(|p| Parcel::parse(p).ok())
                    .collect();
                (
                    SceneId::from_stored(r.get::<String, _>("entity_id")),
                    footprint,
                )
            })
            .collect())
    }

    /// Whether `actor` may publish `parcels` to `world`, and what the publish
    /// may replace.
    pub async fn can_deploy(
        &self,
        world: &WorldName,
        actor: &Address,
        parcels: &ParcelSet,
    ) -> Result<Deploy, AuthorityNotEstablished> {
        self.can_deploy_using(None, world, actor, parcels).await
    }

    pub async fn can_deploy_on(
        &self,
        conn: &mut sqlx::PgConnection,
        world: &WorldName,
        actor: &Address,
        parcels: &ParcelSet,
    ) -> Result<Deploy, AuthorityNotEstablished> {
        self.can_deploy_using(Some(conn), world, actor, parcels)
            .await
    }

    async fn can_deploy_using(
        &self,
        mut conn: Option<&mut sqlx::PgConnection>,
        world: &WorldName,
        actor: &Address,
        parcels: &ParcelSet,
    ) -> Result<Deploy, AuthorityNotEstablished> {
        if let Some(owner) = world.personal_owner() {
            let mut acquired;
            let conn: &mut sqlx::PgConnection = match conn.as_deref_mut() {
                Some(conn) => conn,
                None => {
                    acquired = self
                        .pool
                        .acquire()
                        .await
                        .map_err(|e| store_unavailable("worlds.world_scenes", &e))?;
                    &mut acquired
                }
            };

            let (already, hosted): (bool, i64) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM worlds.world_scenes WHERE world_name = $1 AND mirror_source IS NULL), \
                        (SELECT count(DISTINCT world_name) FROM worlds.world_scenes \
                          WHERE world_name ~ '^0x[0-9a-f]{40}\\.dcl\\.eth$' AND mirror_source IS NULL)",
            )
            .bind(world.key())
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| AuthorityNotEstablished::UndeterminedStoreUnavailable { store: "worlds.world_scenes", reason_for_operators: e.to_string() })?;
            return match self.personal_worlds.admit(already, hosted.max(0).unsigned_abs()) {
                Ok(()) if owner == *actor => Ok(Deploy::Owner),
                Ok(()) => Err(AuthorityNotEstablished::RefusedLacksAuthority {
                    detail: format!("The signer {actor} is not authorized to deploy to the world {world}"),
                }),
                Err(PersonalWorldDeny::Disabled) => Err(AuthorityNotEstablished::RefusedLacksAuthority {
                    detail: "Not authorized: personal test worlds are not enabled on this realm (deploy denied)".to_string(),
                }),
                Err(PersonalWorldDeny::RealmFull { max_worlds }) => Err(AuthorityNotEstablished::RefusedLacksAuthority {
                    detail: format!(
                        "Not authorized: this realm already hosts its maximum of {max_worlds} personal test worlds (deploy denied)"
                    ),
                }),
            };
        }
        if !self.has_live_authority(world) {
            tracing::warn!(world = %world, signer = %actor, "deploy denied: no marketplace names reader, cannot resolve NAME ownership (fail-closed)");
            return Err(AuthorityNotEstablished::RefusedLacksAuthority {
                detail: format!("Not authorized: {NO_NAME_AUTHORITY_MSG} (deploy denied)"),
            });
        }
        match self
            .authority_owns_using(conn.as_deref_mut(), world, actor)
            .await
        {
            PermissionDecision::Allowed => return Ok(Deploy::Owner),
            PermissionDecision::Refused(AuthorityNotEstablished::RefusedLacksAuthority {
                ..
            }) => {}
            PermissionDecision::Refused(undetermined) => return Err(undetermined),
        }
        let mut acquired;
        let conn: &mut sqlx::PgConnection = match conn {
            Some(conn) => conn,
            None => {
                acquired = self
                    .pool
                    .acquire()
                    .await
                    .map_err(|e| store_unavailable("worlds.world_scenes", &e))?;
                &mut acquired
            }
        };
        let overlapping = self
            .overlapping_scenes_on(&mut *conn, world, parcels)
            .await
            .map_err(|e| AuthorityNotEstablished::UndeterminedStoreUnavailable {
                store: "worlds.world_scenes",
                reason_for_operators: e.to_string(),
            })?;
        let mut required = parcels.clone();
        for (_, footprint) in &overlapping {
            required.extend(footprint.iter().copied());
        }
        let covered = self
            .has_permission_covering_on(&mut *conn, world, Permission::Deployment, actor, &required)
            .await
            .map_err(|e| store_unavailable("worlds.world_permissions", &e))?;
        if !covered {
            return Err(AuthorityNotEstablished::RefusedLacksAuthority {
                detail: format!(
                    "The signer {actor} is not authorized to deploy to the world {world}"
                ),
            });
        }
        Ok(Deploy::Scoped(
            overlapping.into_iter().map(|(id, _)| id).collect(),
        ))
    }

    /// The owner, or a `streaming` grant covering `parcels` (world-wide when
    /// `None`).
    pub async fn can_stream(
        &self,
        world: &WorldName,
        actor: &Address,
        parcels: Option<&ParcelSet>,
    ) -> PermissionDecision {
        match self.is_owner(world, actor).await {
            PermissionDecision::Allowed => return PermissionDecision::Allowed,
            PermissionDecision::Refused(AuthorityNotEstablished::RefusedLacksAuthority {
                ..
            }) => {}
            undetermined => return undetermined,
        }
        let granted = match parcels {
            Some(p) if !p.is_empty() => {
                self.has_permission_covering(world, Permission::Streaming, actor, p)
                    .await
            }
            _ => {
                self.has_world_wide_permission(world, Permission::Streaming, actor)
                    .await
            }
        };
        match granted {
            Ok(true) => PermissionDecision::Allowed,
            Ok(false) => PermissionDecision::refused(
                "signer holds no streaming permission covering these parcels",
            ),
            Err(e) => PermissionDecision::undetermined("worlds.world_permissions", &e),
        }
    }

    /// Whether `actor` may enter `world` (a scene room when `scene` is
    /// given; the world lobby otherwise). `device_id` widens the platform
    /// ban to the caller's device, as the comms gate does.
    pub async fn can_access(
        &self,
        world: &WorldName,
        actor: &Address,
        secret: Option<&str>,
        scene: Option<&SceneId>,
        device_id: Option<&str>,
        now: NaiveDateTime,
    ) -> Result<Access, AuthorityNotEstablished> {
        self.readmit(world, actor, secret, scene, device_id, None, now)
            .await
    }

    /// [`Policy::can_access`] for a connected client admitted with `prior`:
    /// an authority fault is also undetermined when `prior` is the owner grant.
    #[allow(
        clippy::too_many_arguments,
        reason = "can_access plus the connected client's prior grant"
    )]
    pub async fn readmit(
        &self,
        world: &WorldName,
        actor: &Address,
        secret: Option<&str>,
        scene: Option<&SceneId>,
        device_id: Option<&str>,
        prior: Option<AccessGrant>,
        now: NaiveDateTime,
    ) -> Result<Access, AuthorityNotEstablished> {
        // A world scene's stable keys are read below; this is its entity-id alias.
        let alias = scene.map(crate::comms::access::SceneBanKey::scene);
        if let Some(ban) = self
            .is_banned(actor, alias.as_ref(), device_id, now)
            .await?
        {
            return Ok(Access::Banned(ban));
        }
        let selected = match scene {
            Some(scene) => crate::rooms::world_scene(&self.pool, world, scene).await,
            None => crate::rooms::world_active_scene(&self.pool, world).await,
        }
        .map_err(|e| AuthorityNotEstablished::UndeterminedStoreUnavailable {
            store: "worlds.world_scenes",
            reason_for_operators: e.to_string(),
        })?;
        let mut keys = vec![world.key().to_owned()];
        if let Some(selected) = selected {
            keys.push(
                crate::comms::access::SceneBanKey::world(world, selected.base)
                    .as_str()
                    .to_owned(),
            );
            // The lobby also observes a legacy ban on the active deployment.
            if scene.is_none() {
                keys.push(selected.scene_id.as_str().to_owned());
            }
        }
        if let Some(scene) = scene
            && let Some(retired) = crate::rooms::replaced_world_scene(&self.pool, world, scene)
                .await
                .map_err(|e| AuthorityNotEstablished::UndeterminedStoreUnavailable {
                    store: "worlds.retired_world_scenes",
                    reason_for_operators: e.to_string(),
                })?
        {
            keys.extend(
                retired
                    .ban_keys(world)
                    .iter()
                    .map(|key| key.as_str().to_owned()),
            );
        }
        for key in keys {
            if self
                .is_scene_banned(&key, actor)
                .await
                .map_err(|e| store_unavailable("social.scene_bans", &e))?
            {
                return Ok(Access::Banned(Ban::Scene));
            }
        }
        let row = self
            .world(world)
            .await
            .map_err(|e| store_unavailable("worlds.worlds", &e))?;
        // The owner is asked only when the setting refuses; a fault then is
        // undetermined for the stored or previously admitted owner, the setting's refusal otherwise.
        let by_setting = self
            .setting_access(world, row.as_ref(), actor, secret)
            .await?;
        if matches!(by_setting, Access::Allowed(_)) {
            return Ok(by_setting);
        }
        match self
            .admission_owner_decision(world, row.as_ref(), actor)
            .await
        {
            PermissionDecision::Allowed => Ok(Access::Allowed(AccessGrant::Owner)),
            PermissionDecision::Refused(AuthorityNotEstablished::RefusedLacksAuthority {
                ..
            }) => Ok(by_setting),
            PermissionDecision::Refused(undetermined)
                if prior == Some(AccessGrant::Owner)
                    || row.as_ref().and_then(|r| r.owner.as_ref()) == Some(actor) =>
            {
                Err(undetermined)
            }
            PermissionDecision::Refused(_) => Ok(by_setting),
        }
    }

    /// What the world's access setting alone answers for `actor`.
    async fn setting_access(
        &self,
        world: &WorldName,
        row: Option<&WorldRow>,
        actor: &Address,
        secret: Option<&str>,
    ) -> Result<Access, AuthorityNotEstablished> {
        let access_type = row
            .map(|r| r.access_type)
            .unwrap_or(AccessType::Unrestricted);
        Ok(match access_type {
            AccessType::Unrestricted => Access::Allowed(AccessGrant::Unrestricted),
            AccessType::NftOwnership => Access::NotAllowed,
            AccessType::AllowList => {
                let listed = self
                    .has_world_wide_permission(world, Permission::Access, actor)
                    .await
                    .map_err(|e| store_unavailable("worlds.world_permissions", &e))?;
                if listed {
                    Access::Allowed(AccessGrant::AllowListed)
                } else if self
                    .is_listed_community_member(world, actor)
                    .await
                    .map_err(|e| store_unavailable("social.community_members", &e))?
                {
                    Access::Allowed(AccessGrant::Community)
                } else {
                    Access::NotAllowed
                }
            }
            AccessType::SharedSecret => {
                let hash = row.and_then(|r| r.access_secret_hash.clone());
                let verified = match (hash, secret) {
                    // bcrypt is CPU-bound: keep it off the async workers.
                    (Some(hash), Some(secret)) => {
                        let secret = secret.to_string();
                        tokio::task::spawn_blocking(move || {
                            bcrypt::verify(secret, &hash).unwrap_or(false)
                        })
                        .await
                        .unwrap_or(false)
                    }
                    _ => false,
                };
                if verified {
                    Access::Allowed(AccessGrant::SharedSecret)
                } else {
                    Access::InvalidSecret
                }
            }
        })
    }

    /// Worlds owns the operator block list; comms owns platform/device/scene bans.
    pub async fn is_blocked(&self, actor: &Address) -> Result<bool, AuthorityNotEstablished> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM worlds.blocked_wallets WHERE wallet = $1)")
            .bind(actor)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| store_unavailable("worlds.blocked_wallets", &e))
    }

    /// Full permission answer: operator block first, then comms-owned platform/scene bans.
    pub async fn is_banned(
        &self,
        actor: &Address,
        scene: Option<&crate::comms::access::SceneBanKey>,
        device_id: Option<&str>,
        now: NaiveDateTime,
    ) -> Result<Option<Ban>, AuthorityNotEstablished> {
        if self.is_blocked(actor).await? {
            return Ok(Some(Ban::Blocked));
        }
        self.bans.ban(actor, scene, device_id, now).await
    }

    /// An explicit scene admin, else the owner of the world (world scene) or
    /// of the LAND (Genesis scene).
    pub async fn is_admin(&self, scene: &SceneRef<'_>, actor: &Address) -> PermissionDecision {
        let explicit: Result<Option<bool>, sqlx::Error> = sqlx::query_scalar(
            "SELECT active FROM social.scene_admins WHERE place_id = $1 AND admin_address = $2",
        )
        .bind(scene.place())
        .bind(actor)
        .fetch_optional(&self.pool)
        .await;
        match explicit {
            Ok(Some(true)) => return PermissionDecision::Allowed,
            Ok(_) => {}
            Err(e) => return PermissionDecision::undetermined("social.scene_admins", &e),
        }
        match scene {
            SceneRef::World { world, .. } => match self.is_owner(world, actor).await {
                PermissionDecision::Allowed => PermissionDecision::Allowed,
                PermissionDecision::Refused(AuthorityNotEstablished::RefusedLacksAuthority {
                    ..
                }) => PermissionDecision::refused(NOT_OWNER_OR_ADMIN_MSG),
                undetermined => undetermined,
            },
            SceneRef::Genesis { parcels, .. } => {
                let coords: Vec<(i32, i32)> = parcels.iter().map(|p| (p.x, p.y)).collect();
                self.owns_land_at(&coords, actor).await
            }
        }
    }

    /// LAND ownership at any of `coords`, directly or through the estate,
    /// from the land-authz index: undetermined
    /// ([`AuthorityNotEstablished::land_index_not_ready`]) while
    /// it has no fresh published fold, refused with no index attached. No
    /// subgraph stands in.
    async fn owns_land_at(&self, coords: &[(i32, i32)], actor: &Address) -> PermissionDecision {
        if coords.is_empty() {
            return PermissionDecision::refused(NOT_OWNER_OR_ADMIN_MSG);
        }
        let Some(land) = self.land_authz.as_ref() else {
            tracing::warn!(
                "scene authz: no LAND rights source attached; refusing without LAND ownership evidence"
            );
            return PermissionDecision::refused(NOT_OWNER_OR_ADMIN_MSG);
        };
        match land_authz::owns_land_at(land, actor.as_str(), coords).await {
            Ok(true) => PermissionDecision::Allowed,
            Ok(false) => PermissionDecision::refused(NOT_OWNER_OR_ADMIN_MSG),
            Err(land_authz::Unavailable::NotReady) => {
                PermissionDecision::Refused(AuthorityNotEstablished::land_index_not_ready())
            }
            Err(e) => {
                PermissionDecision::Refused(reader_unavailable("land_authz store", &e.to_string()))
            }
        }
    }

    /// Whether `actor` may manage the storage of the Genesis scene standing
    /// on `parcel`: LAND authority at that parcel only (the old world-storage
    /// lambdas matrix): owner, operator, updateOperator, updateManager or
    /// approvedForAll in its manager document ([`Self::land_document`]: an
    /// attached index that is not ready leaves it undetermined); with no
    /// document source, LAND ownership there. Scene admins get nothing here.
    pub async fn may_manage_land_storage(
        &self,
        parcel: Parcel,
        actor: &Address,
    ) -> PermissionDecision {
        match self.land_document(parcel).await {
            Ok(None) => self.owns_land_at(&[(parcel.x, parcel.y)], actor).await,
            Ok(Some(ops)) if ops.as_ref().as_ref().is_some_and(|o| o.manages(actor)) => {
                PermissionDecision::Allowed
            }
            Ok(Some(_)) => PermissionDecision::refused(NOT_OWNER_OR_ADMIN_MSG),
            Err(e) => PermissionDecision::Refused(e),
        }
    }

    /// The addresses a world's other permission surfaces protect from a scene
    /// ban: the current holder ([`Self::current_owner`]) and every deployment/streaming grantee whose
    /// grant is world-wide or touches one of `parcels` (the old
    /// `/permissions/{perm}/parcels` listing plus the document's owner).
    pub async fn protected_addresses(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        let row = self
            .world(world)
            .await
            .map_err(|e| store_unavailable("worlds.worlds", &e))?;
        let mut out = BTreeSet::new();
        match self.admission_owner(world, row.as_ref()).await {
            Ok(owner) => out.extend(owner),
            // Undetermined protects the stored owner too: no ban or kick on a fault.
            Err(e) => {
                tracing::warn!(%world, error = %e, "world owner undetermined; stored owner protected");
                out.extend(self.stored_owner(world, row.as_ref()));
            }
        }
        out.extend(self.world_grantees(world, parcels).await?);
        Ok(out)
    }

    /// The deployment/streaming grantees of `world` whose grant is
    /// world-wide or touches `parcels`, without the owner.
    pub async fn world_grantees(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        let grantees: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT wp.address FROM worlds.world_permissions wp \
             WHERE wp.world_name = $1 AND wp.permission IN ('deployment', 'streaming') \
               AND (NOT EXISTS (SELECT 1 FROM worlds.world_permission_parcels wpp \
                                 WHERE (wpp.world_name, wpp.permission, wpp.address) = (wp.world_name, wp.permission, wp.address)) \
                    OR EXISTS (SELECT 1 FROM worlds.world_permission_parcels wpp \
                                WHERE (wpp.world_name, wpp.permission, wpp.address) = (wp.world_name, wp.permission, wp.address) \
                                  AND wpp.parcel = ANY($2::text[])))",
        )
        .bind(world.key())
        .bind(parcels.canonical())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| store_unavailable("worlds.world_permissions", &e))?;
        Ok(grantees
            .iter()
            .filter_map(|a| Address::parse(a).ok())
            .collect())
    }
}

/// The questions comms asks the permission core (the archipelago ban check),
/// each answered by the inherent method of the same name.
#[async_trait::async_trait]
impl crate::comms::interfaces::AccessPolicy for Policy {
    async fn access_type(
        &self,
        world: &WorldName,
    ) -> Result<Option<AccessType>, AuthorityNotEstablished> {
        Policy::world(self, world)
            .await
            .map(|row| row.map(|row| row.access_type))
            .map_err(|e| store_unavailable("worlds.worlds", &e))
    }

    async fn world_admission(
        &self,
        world: &WorldName,
        now: NaiveDateTime,
    ) -> Result<WorldAdmission, AuthorityNotEstablished> {
        let row = Policy::world(self, world)
            .await
            .map_err(|e| store_unavailable("worlds.worlds", &e))?;
        Ok(match row {
            None => WorldAdmission::Unknown,
            // Upstream `isWorldValid` asks the name deny list before the row; both answer the
            // same invalid world, and the list never faults, so the order changes no answer.
            Some(_)
                if !self
                    .names
                    .check_name_deny_list(&self.pool, world.key())
                    .await =>
            {
                WorldAdmission::Unknown
            }
            Some(row) => {
                let quota = self.live_quota_block(world, &row).await;
                if world_blocked(row.blocked_since, quota, now) {
                    WorldAdmission::Blocked
                } else {
                    WorldAdmission::Open(row.access_type)
                }
            }
        })
    }

    async fn world_owner(
        &self,
        world: &WorldName,
    ) -> Result<Option<Address>, AuthorityNotEstablished> {
        let row = if self.has_live_authority(world) {
            None
        } else {
            Policy::world(self, world)
                .await
                .map_err(|e| store_unavailable("worlds.worlds", &e))?
        };
        self.admission_owner(world, row.as_ref()).await
    }

    async fn land_document(
        &self,
        parcel: Parcel,
    ) -> Result<Option<Arc<Option<LandOperators>>>, AuthorityNotEstablished> {
        Policy::land_document(self, parcel).await
    }

    async fn can_access(
        &self,
        world: &WorldName,
        actor: &Address,
        secret: Option<&str>,
        scene: Option<&SceneId>,
        device_id: Option<&str>,
        now: NaiveDateTime,
    ) -> Result<Access, AuthorityNotEstablished> {
        Policy::can_access(self, world, actor, secret, scene, device_id, now).await
    }

    async fn is_blocked(&self, actor: &Address) -> Result<bool, AuthorityNotEstablished> {
        Policy::is_blocked(self, actor).await
    }

    async fn is_admin(&self, scene: &SceneRef<'_>, actor: &Address) -> PermissionDecision {
        Policy::is_admin(self, scene, actor).await
    }

    async fn protected_addresses(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        Policy::protected_addresses(self, world, parcels).await
    }

    async fn world_grantees(
        &self,
        world: &WorldName,
        parcels: &ParcelSet,
    ) -> Result<BTreeSet<Address>, AuthorityNotEstablished> {
        Policy::world_grantees(self, world, parcels).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain_index::graph::test_support::{Names, index_with_names};
    use crate::comms::access::SceneBanKey;
    use uuid::Uuid;

    const ADDR: &str = "0x4d02aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa7bf2";
    const CAP: i64 = 300 * 1024 * 1024;

    fn policy(max_worlds: u64) -> PersonalWorldsPolicy {
        PersonalWorldsPolicy::new(max_worlds, 1024, CAP).unwrap()
    }

    #[test]
    fn the_policy_is_off_unless_the_operator_sets_a_cap() {
        let mine = WorldName::parse(&format!("{ADDR}.dcl.eth")).unwrap();
        let off = policy(0);
        assert!(!off.enabled());
        assert_eq!(off.owner_of(&mine), None);
        assert_eq!(off.size_cap_for(&mine, CAP), CAP);
        assert_eq!(off.admit(false, 0), Err(PersonalWorldDeny::Disabled));
        let on = policy(1);
        assert_eq!(on.owner_of(&mine), Some(Address::parse(ADDR).unwrap()));
        assert_eq!(
            on.owner_of(&WorldName::parse("boedo.dcl.eth").unwrap()),
            None
        );
        assert_eq!(on.size_cap_for(&mine, CAP), 1024);
        assert!(PersonalWorldsPolicy::new(1, 0, CAP).is_err());
        assert!(PersonalWorldsPolicy::new(1, CAP as u64 + 1, CAP).is_err());
        assert!(PersonalWorldsPolicy::new(1, CAP as u64, CAP).is_ok());
    }

    #[test]
    fn the_realm_cap_counts_only_new_personal_worlds() {
        let on = policy(1);
        assert_eq!(on.admit(false, 0), Ok(()));
        assert_eq!(
            on.admit(false, 1),
            Err(PersonalWorldDeny::RealmFull { max_worlds: 1 })
        );
        assert_eq!(on.admit(true, 1), Ok(()));
        assert_eq!(policy(2).admit(false, 1), Ok(()));
    }

    #[test]
    fn grant_and_access_spellings_are_the_old_wire_values() {
        for p in [
            Permission::Deployment,
            Permission::Streaming,
            Permission::Access,
        ] {
            assert_eq!(Permission::parse(p.as_str()), Some(p));
        }
        assert!(
            Permission::Deployment.supports_parcels() && !Permission::Access.supports_parcels()
        );
        assert_eq!(Permission::parse("owner"), None);
        for a in [
            AccessType::Unrestricted,
            AccessType::SharedSecret,
            AccessType::NftOwnership,
            AccessType::AllowList,
        ] {
            assert_eq!(AccessType::parse(a.as_str()), Some(a));
        }
    }

    fn wallet() -> Address {
        Address::parse(&format!("0x00000000{}", Uuid::new_v4().simple())).unwrap()
    }

    fn world_name() -> WorldName {
        WorldName::parse(&format!(
            "W{}.dcl.eth",
            &Uuid::new_v4().simple().to_string()[..10]
        ))
        .unwrap()
    }

    fn now() -> NaiveDateTime {
        chrono::Utc::now().naive_utc()
    }

    async fn scratch() -> Option<Policy> {
        let pool = crate::db::scratch::pool(4).await?;
        Some(Policy::new(pool, PersonalWorldsPolicy::disabled(), None))
    }

    #[tokio::test]
    async fn world_owner_seam_reports_store_fault_instead_of_unknown_owner() {
        use crate::comms::interfaces::AccessPolicy;
        let pool = PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        pool.close().await;
        let p = Policy::new(pool, policy(1), None);
        let world = WorldName::parse(&format!("{ADDR}.dcl.eth")).unwrap();
        assert!(matches!(
            p.world_owner(&world).await,
            Err(AuthorityNotEstablished::UndeterminedStoreUnavailable {
                store: "worlds.worlds",
                ..
            })
        ));
    }

    #[tokio::test]
    async fn world_owner_seam_reports_the_live_holder_and_a_fault_never_the_stored_one() {
        use crate::comms::interfaces::AccessPolicy;
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let p = Policy::new(pool, policy(1), None);
        let personal = wallet();
        let world = WorldName::parse(&format!("{}.dcl.eth", personal.as_str())).unwrap();
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(personal));

        let Some((p, names, _)) = scratch_with_names().await else {
            return;
        };
        let (world, stored, holder) = (world_name(), wallet(), wallet());
        seed_world(&p, &world, Some(&stored), AccessType::Unrestricted, None).await;
        names.set(&holder, world.label());
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(holder));

        let Some(down) = scratch_with_names_down().await else {
            return;
        };
        let world = world_name();
        seed_world(&down, &world, Some(&stored), AccessType::Unrestricted, None).await;
        assert!(down.world_owner(&world).await.is_err());
    }

    #[tokio::test]
    async fn ban_boundary_uses_blocklist_first_then_the_injected_comms_answer() {
        use crate::comms::gatekeeper::moderation::test_support::StubBanStatus;
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let actor = wallet();
        let scene = SceneId::parse("test-scene").unwrap();
        let p = Policy::new(pool.clone(), PersonalWorldsPolicy::disabled(), None)
            .with_ban_status(Arc::new(StubBanStatus(Ok(Some(Ban::Platform)))));
        assert_eq!(
            p.is_banned(
                &actor,
                Some(&SceneBanKey::scene(&scene)),
                Some("device"),
                now()
            )
            .await
            .unwrap(),
            Some(Ban::Platform)
        );
        // Raw provider failure cannot override the definite blocked-wallet result.
        let p = p.with_ban_status(Arc::new(StubBanStatus(Err(
            AuthorityNotEstablished::store_unavailable(
                "social.user_bans",
                &sqlx::Error::PoolClosed,
            ),
        ))));
        assert!(
            p.is_banned(&actor, Some(&SceneBanKey::scene(&scene)), None, now())
                .await
                .is_err()
        );
        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(&actor)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            p.is_banned(&actor, Some(&SceneBanKey::scene(&scene)), None, now())
                .await
                .unwrap(),
            Some(Ban::Blocked)
        );
    }

    /// A policy with the loopback name authority and its registry.
    async fn scratch_with_names() -> Option<(Policy, Names, Arc<ChainIndex>)> {
        let pool = crate::db::scratch::pool(4).await?;
        let (market, names) = index_with_names().await;
        Some((
            Policy::new(pool, PersonalWorldsPolicy::disabled(), Some(market.clone()))
                .with_subgraph_names(),
            names,
            market,
        ))
    }

    async fn seed_world(
        p: &Policy,
        world: &WorldName,
        owner: Option<&Address>,
        access: AccessType,
        secret_hash: Option<&str>,
    ) {
        sqlx::query(
            "INSERT INTO worlds.worlds (name, owner, access_type, access_secret_hash, access_nft) \
             VALUES ($1, $2, $3, $4, CASE WHEN $3 = 'nft-ownership' THEN 'urn:x' END)",
        )
        .bind(world.key())
        .bind(owner)
        .bind(access.as_str())
        .bind(secret_hash)
        .execute(p.pool())
        .await
        .unwrap();
    }

    async fn seed_scene(p: &Policy, world: &WorldName, id: &str, parcels: &[&str]) {
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size) \
             VALUES ($1, $2, '[]'::json, '{}'::jsonb, $3, $4, 1)",
        )
        .bind(world.key())
        .bind(id)
        .bind(crate::ZERO_ADDRESS)
        .bind(parcels.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        .execute(p.pool())
        .await
        .unwrap();
    }

    async fn grant(
        p: &Policy,
        world: &WorldName,
        permission: Permission,
        who: &Address,
        parcels: &[&str],
    ) {
        sqlx::query("INSERT INTO worlds.world_permissions (world_name, permission, address) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(world.key())
            .bind(permission.as_str())
            .bind(who)
            .execute(p.pool())
            .await
            .unwrap();
        for parcel in parcels {
            sqlx::query("INSERT INTO worlds.world_permission_parcels (world_name, permission, address, parcel) VALUES ($1, $2, $3, $4)")
                .bind(world.key())
                .bind(permission.as_str())
                .bind(who)
                .bind(parcel)
                .execute(p.pool())
                .await
                .unwrap();
        }
    }

    fn parcels(raw: &[&str]) -> ParcelSet {
        ParcelSet::parse(raw).unwrap()
    }

    #[tokio::test]
    async fn the_name_holder_deploys_unrestricted_and_a_stranger_is_refused() {
        let Some((p, names, _)) = scratch_with_names().await else {
            return;
        };
        let (world, owner, stranger) = (world_name(), wallet(), wallet());
        names.set(&owner, world.label());
        seed_world(&p, &world, Some(&owner), AccessType::Unrestricted, None).await;
        seed_scene(&p, &world, "bafyA", &["0,0", "0,1"]).await;
        assert_eq!(
            p.can_deploy(&world, &owner, &parcels(&["0,1"]))
                .await
                .unwrap(),
            Deploy::Owner
        );
        assert!(p.is_owner(&world, &owner).await.is_allowed());
        let err = p
            .can_deploy(&world, &stranger, &parcels(&["0,1"]))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert_eq!(
            p.is_owner(&world, &stranger)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        // A NAME nobody holds: refused, not undetermined.
        let unknown = world_name();
        assert_eq!(
            p.is_owner(&unknown, &stranger)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
    }

    #[tokio::test]
    async fn a_name_without_the_dcl_eth_suffix_has_no_owner() {
        let Some((p, names, _)) = scratch_with_names().await else {
            return;
        };
        let holder = wallet();
        let label = format!("n{}", &Uuid::new_v4().simple().to_string()[..10]);
        names.set(&holder, &label);
        for bare in [label.clone(), format!("{label}.eth")] {
            let world = WorldName::parse(&bare).unwrap();
            seed_world(&p, &world, Some(&holder), AccessType::AllowList, None).await;
            assert_eq!(
                p.is_owner(&world, &holder)
                    .await
                    .into_result()
                    .unwrap_err()
                    .http_status(),
                403,
                "{bare}"
            );
            assert!(
                p.can_deploy(&world, &holder, &parcels(&["0,0"]))
                    .await
                    .is_err(),
                "{bare}"
            );
            assert_eq!(
                p.can_access(&world, &holder, None, None, None, now())
                    .await
                    .unwrap(),
                Access::NotAllowed,
                "{bare}: the stored owner is no owner"
            );
        }
        let dcl = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        assert!(p.is_owner(&dcl, &holder).await.is_allowed());
    }

    #[tokio::test]
    async fn world_admission_refuses_a_blocked_world() {
        use crate::comms::interfaces::AccessPolicy;
        let Some(p) = scratch().await else {
            return;
        };
        let world = world_name();
        assert_eq!(
            p.world_admission(&world, now()).await.unwrap(),
            WorldAdmission::Unknown
        );
        seed_world(&p, &world, None, AccessType::AllowList, None).await;
        assert_eq!(
            p.world_admission(&world, now()).await.unwrap(),
            WorldAdmission::Open(AccessType::AllowList)
        );
        sqlx::query("UPDATE worlds.worlds SET blocked_since = $2 WHERE name = $1")
            .bind(world.key())
            .bind(now() - chrono::TimeDelta::days(1))
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(
            p.world_admission(&world, now()).await.unwrap(),
            WorldAdmission::Blocked
        );
    }

    /// Upstream `isWorldValid` (`logic/worlds/component.ts:71-74`): a name the DAO
    /// `banned-names` list holds, compared without its `.dcl`/`.eth` and case, or a
    /// `BLOCKED_WORLD_NAMES` entry, compared as a whole name, is an invalid world.
    #[tokio::test]
    async fn world_admission_refuses_a_deny_listed_name() {
        use crate::comms::interfaces::AccessPolicy;
        let Some(p) = scratch().await else {
            return;
        };
        let label = format!("d{}", &Uuid::new_v4().simple().to_string()[..10]);
        let listed = WorldName::parse(&format!("{label}.dcl.eth")).unwrap();
        let (blocked, open) = (world_name(), world_name());
        let p = p.with_name_deny_list(Arc::new(crate::core::names::NameDenyList::new(&format!(
            " {} ,",
            blocked.key().to_uppercase()
        ))));
        for world in [&listed, &blocked, &open] {
            seed_world(&p, world, None, AccessType::Unrestricted, None).await;
        }
        crate::explore::api::lists::set_local(
            p.pool(),
            crate::core::names::BANNED_NAMES_LIST,
            &label,
            true,
        )
        .await
        .unwrap();
        for name in [
            listed.key().to_string(),
            format!("{}.dcl.eth", label.to_uppercase()),
            blocked.key().to_string(),
        ] {
            let world = WorldName::parse(&name).unwrap();
            assert_eq!(
                p.world_admission(&world, now()).await.unwrap(),
                WorldAdmission::Unknown,
                "{name}"
            );
        }
        assert_eq!(
            p.world_admission(&open, now()).await.unwrap(),
            WorldAdmission::Open(AccessType::Unrestricted)
        );
    }

    #[tokio::test]
    async fn world_admission_refuses_a_quota_blocked_owner_only_after_two_days() {
        use crate::comms::interfaces::AccessPolicy;
        let Some(p) = scratch().await else {
            return;
        };
        let _quota = crate::core::quota::test_support::QUOTA_DB.lock().await;
        let (world, owner) = (world_name(), wallet());
        seed_world(&p, &world, Some(&owner), AccessType::Unrestricted, None).await;
        let block = |age: chrono::TimeDelta| {
            sqlx::query(
                "INSERT INTO worlds.quota_blocks (wallet, created_at, updated_at) VALUES ($1, $2, $2) \
                 ON CONFLICT (wallet) DO UPDATE SET created_at = EXCLUDED.created_at",
            )
            .bind(&owner)
            .bind(now() - age)
            .execute(p.pool())
        };
        block(chrono::TimeDelta::hours(47)).await.unwrap();
        assert_eq!(
            p.world_admission(&world, now()).await.unwrap(),
            WorldAdmission::Open(AccessType::Unrestricted)
        );
        block(chrono::TimeDelta::hours(49)).await.unwrap();
        assert_eq!(
            p.world_admission(&world, now()).await.unwrap(),
            WorldAdmission::Blocked
        );
    }

    /// `worlds.owner` is a cache of the authority's answer, not the authority:
    /// once the NAME moves, the stored owner loses every mutation, owner-level
    /// admission and ban protection, and the new holder gains them.
    #[tokio::test]
    async fn a_transferred_name_refuses_its_previous_holder() {
        let Some((p, names, market)) = scratch_with_names().await else {
            return;
        };
        let (world, old, new) = (world_name(), wallet(), wallet());
        names.set(&old, world.label());
        seed_world(&p, &world, Some(&old), AccessType::AllowList, None).await;
        seed_scene(&p, &world, "bafyT", &["0,0"]).await;
        assert!(p.is_owner(&world, &old).await.is_allowed());
        names.forget(&old);
        names.set(&new, world.label());
        market.graph.names.clear();
        market.graph.name_owner.clear();
        assert_eq!(
            p.can_deploy(&world, &old, &parcels(&["0,0"]))
                .await
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.is_owner(&world, &old)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.can_stream(&world, &old, None)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.can_deploy(&world, &new, &parcels(&["0,0"]))
                .await
                .unwrap(),
            Deploy::Owner
        );
        assert!(p.is_owner(&world, &new).await.is_allowed());
        market.graph.name_owner.clear();
        assert_eq!(
            p.can_access(&world, &old, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed,
            "the stale worlds.owner admits nobody"
        );
        assert_eq!(
            p.can_access(&world, &new, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Owner)
        );
        let protected = p
            .protected_addresses(&world, &parcels(&["0,0"]))
            .await
            .unwrap();
        assert!(protected.contains(&new) && !protected.contains(&old));
    }

    /// A policy whose names subgraph refuses every connection.
    async fn scratch_with_names_down() -> Option<Policy> {
        let pool = crate::db::scratch::pool(4).await?;
        let settings = crate::chain_index::IndexSettings {
            marketplace_subgraph_url: Some("http://127.0.0.1:1/subgraph".to_string()),
            eth_network: "mainnet".to_string(),
            ..Default::default()
        };
        let index = ChainIndex::new(crate::http::Outbound::for_tests(), settings);
        index.allow_loopback_for_tests();
        Some(
            Policy::new(
                pool,
                PersonalWorldsPolicy::disabled(),
                Some(Arc::new(index)),
            )
            .with_subgraph_names(),
        )
    }

    /// With the authority down nobody is admitted as owner: the access
    /// setting still decides, and only its refusal of the stored owner is
    /// undetermined; anyone else gets the setting's refusal.
    #[tokio::test]
    async fn an_authority_fault_denies_owner_entry_but_not_the_access_setting() {
        let Some(p) = scratch_with_names_down().await else {
            return;
        };
        let (open, listed_world, owner, listed) = (world_name(), world_name(), wallet(), wallet());
        let (secret_world, stranger) = (world_name(), wallet());
        seed_world(&p, &open, Some(&owner), AccessType::Unrestricted, None).await;
        seed_world(&p, &listed_world, Some(&owner), AccessType::AllowList, None).await;
        seed_world(
            &p,
            &secret_world,
            Some(&owner),
            AccessType::SharedSecret,
            Some("$2b$04$unmatchableunmatchableunmatchableunmatchableunmat"),
        )
        .await;
        grant(&p, &listed_world, Permission::Access, &listed, &[]).await;
        assert_eq!(
            p.can_access(&listed_world, &stranger, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed
        );
        assert_eq!(
            p.can_access(&secret_world, &stranger, None, None, None, now())
                .await
                .unwrap(),
            Access::InvalidSecret
        );
        assert!(
            p.can_access(&secret_world, &owner, None, None, None, now())
                .await
                .is_err()
        );
        assert!(
            p.current_owner(&listed_world).await.is_err(),
            "never the stored owner"
        );
        assert_eq!(
            p.can_access(&open, &owner, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Unrestricted)
        );
        assert_eq!(
            p.can_access(&listed_world, &listed, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::AllowListed)
        );
        assert_eq!(
            p.can_access(&listed_world, &owner, None, None, None, now())
                .await
                .unwrap_err()
                .http_status(),
            503
        );
        assert_eq!(
            p.is_owner(&listed_world, &owner)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            503
        );
        assert!(
            p.protected_addresses(&listed_world, &parcels(&["0,0"]))
                .await
                .unwrap()
                .contains(&owner),
            "no ban or kick of the stored owner on a fault"
        );
        assert!(
            !p.world_grantees(&listed_world, &parcels(&["0,0"]))
                .await
                .unwrap()
                .contains(&owner),
            "the grantee set never falls back to the stored owner"
        );
    }

    /// A new holder connected as owner before it published (so `worlds.owner`
    /// still names the previous holder) is undetermined on a fault, not refused.
    #[tokio::test]
    async fn an_authority_fault_leaves_a_client_admitted_as_owner_undetermined() {
        let Some(p) = scratch_with_names_down().await else {
            return;
        };
        let (world, previous, holder) = (world_name(), wallet(), wallet());
        seed_world(&p, &world, Some(&previous), AccessType::AllowList, None).await;
        assert_eq!(
            p.can_access(&world, &holder, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed,
            "a first entry is not carried"
        );
        assert_eq!(
            p.readmit(
                &world,
                &holder,
                None,
                None,
                None,
                Some(AccessGrant::AllowListed),
                now()
            )
            .await
            .unwrap(),
            Access::NotAllowed
        );
        assert_eq!(
            p.readmit(
                &world,
                &holder,
                None,
                None,
                None,
                Some(AccessGrant::Owner),
                now()
            )
            .await
            .unwrap_err()
            .http_status(),
            503
        );
    }

    async fn scratch_with_ens() -> Option<(Policy, crate::ens::test_support::FakeEns)> {
        let pool = crate::db::scratch::pool(4).await?;
        let (resolver, ens) = crate::ens::test_support::resolver().await;
        Some((
            Policy::new(pool, PersonalWorldsPolicy::disabled(), None)
                .with_ens(Some(resolver), 4096),
            ens,
        ))
    }

    fn ens_world() -> WorldName {
        WorldName::parse(&format!(
            "e{}.eth",
            &Uuid::new_v4().simple().to_string()[..10]
        ))
        .unwrap()
    }

    #[tokio::test]
    async fn an_ens_world_is_owned_by_its_registry_holder() {
        let Some((p, ens)) = scratch_with_ens().await else {
            return;
        };
        let (world, owner, stranger) = (ens_world(), wallet(), wallet());
        ens.register(world.key(), &owner);
        assert!(p.is_owner(&world, &owner).await.is_allowed());
        assert_eq!(
            p.is_owner(&world, &stranger)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.can_deploy(&world, &owner, &parcels(&["0,0"]))
                .await
                .unwrap(),
            Deploy::Owner
        );
        seed_world(&p, &world, Some(&stranger), AccessType::AllowList, None).await;
        assert_eq!(
            p.can_access(&world, &owner, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Owner)
        );
        assert_eq!(
            p.can_access(&world, &stranger, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed,
            "the stored owner is not the holder"
        );
        assert_eq!(p.current_owner(&world).await.unwrap(), Some(owner.clone()));
        let limits = p.world_limits(&world).await.unwrap();
        assert_eq!(
            (limits.max_size_bytes, limits.size_overridden),
            (4096, true)
        );
        sqlx::query(
            "INSERT INTO worlds.world_limit_overrides (world_name, max_size_bytes) VALUES ($1, 99)",
        )
        .bind(world.key())
        .execute(p.pool())
        .await
        .unwrap();
        assert_eq!(
            p.world_limits(&world).await.unwrap().max_size_bytes,
            4096,
            "ENS_MAX_SIZE wins over an override, as upstream"
        );
        assert_eq!(
            p.may_have_published(&world, &owner)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403,
            "read-through never fills an ENS world"
        );

        let wrapped = ens_world();
        ens.wrap(wrapped.key(), &owner);
        assert!(p.is_owner(&wrapped, &owner).await.is_allowed());

        let down = ens_world();
        ens.set_down(true);
        assert_eq!(
            p.is_owner(&down, &owner)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            503
        );
        assert!(
            p.can_deploy(&down, &owner, &parcels(&["0,0"]))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn without_allow_ens_domains_an_ens_world_has_no_owner() {
        let Some((p, names, _)) = scratch_with_names().await else {
            return;
        };
        let (world, holder) = (ens_world(), wallet());
        names.set(&holder, world.key());
        seed_world(&p, &world, Some(&holder), AccessType::AllowList, None).await;
        assert!(!p.ens_enabled());
        assert_eq!(p.live_name_owner(&world).await.unwrap(), None);
        assert_eq!(
            p.is_owner(&world, &holder)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.can_access(&world, &holder, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed
        );
    }

    /// A hanging authority is never asked for an open world, and bounds a
    /// burst of refused admissions to one lookup and one wait: the burst
    /// shares one authority call, waits out the lookup's budget and files
    /// the timeout in the admission memo, and the next admission is refused
    /// from that entry without a lookup of its own. The proofs are the
    /// authority's call count, the memo's entry and its age, and the budget
    /// as a lower bound, never an upper bound on a runner's speed.
    #[tokio::test]
    async fn a_hanging_authority_delays_admission_once_and_briefly() {
        use std::sync::atomic::Ordering;
        let Some((p, ens)) = scratch_with_ens().await else {
            return;
        };
        let p = Arc::new(p);
        let (open, listed, stranger) = (ens_world(), ens_world(), wallet());
        seed_world(&p, &open, None, AccessType::Unrestricted, None).await;
        // The stored owner's refusal is the one that waits on the authority.
        seed_world(&p, &listed, Some(&stranger), AccessType::AllowList, None).await;
        ens.hang.store(true, Ordering::Relaxed);
        assert_eq!(
            p.can_access(&open, &stranger, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Unrestricted)
        );
        assert_eq!(ens.requests.load(Ordering::Relaxed), 0, "not asked");

        let started = std::time::Instant::now();
        let burst: Vec<_> = (0..16)
            .map(|_| {
                let (p, listed, stranger) = (p.clone(), listed.clone(), stranger.clone());
                tokio::spawn(async move {
                    p.can_access(&listed, &stranger, None, None, None, now())
                        .await
                })
            })
            .collect();
        for joined in futures::future::join_all(burst).await {
            assert_eq!(joined.unwrap().unwrap_err().http_status(), 503);
        }
        let waited = started.elapsed();
        assert!(
            waited >= ADMISSION_LOOKUP_BUDGET,
            "the burst waits out the timeout: {waited:?}"
        );
        assert_eq!(
            ens.requests.load(Ordering::Relaxed),
            1,
            "the burst shares one authority call"
        );
        let key = listed.key().to_string();
        assert!(
            matches!(p.admission_owners.get_fresh(&key), Some((Err(_), None))),
            "the burst files the timeout in the admission memo"
        );
        // The authority's call count can't show a second lookup: the ENS
        // resolver joins its own call, still hanging. The entry's age can: it
        // is aged 2 s, fresh for the memo's 5 s, and a lookup by the next
        // admission would file a new one.
        let aged = std::time::Duration::from_secs(2);
        p.admission_owners.backdate(&key, aged);
        assert_eq!(
            p.can_access(&listed, &stranger, None, None, None, now())
                .await
                .unwrap_err()
                .http_status(),
            503
        );
        assert!(
            p.admission_owners.get_fresh(&key).is_some()
                && p.admission_owners.get_within(&key, aged).is_none(),
            "the next refusal is the memo's entry, not a lookup of its own"
        );
        assert_eq!(ens.requests.load(Ordering::Relaxed), 1);
    }

    /// An unheld name's "nobody" is memoized like a holder; a name that fails
    /// validation is never looked up.
    #[tokio::test]
    async fn current_owner_memoizes_nobody_and_skips_invalid_names() {
        let Some((p, _names, market)) = scratch_with_names().await else {
            return;
        };
        let unheld = world_name();
        assert_eq!(p.current_owner(&unheld).await.unwrap(), None);
        let label = unheld.owner_label().unwrap().to_lowercase();
        assert_eq!(
            market.graph.name_owner.get_fresh(&label).as_deref(),
            Some(&None)
        );
        let invalid = WorldName::parse("foo-bar.dcl.eth").unwrap();
        assert_eq!(p.current_owner(&invalid).await.unwrap(), None);
        assert_eq!(
            market.graph.name_owner.len(),
            1,
            "no lookup for an invalid name"
        );

        let Some((p, ens)) = scratch_with_ens().await else {
            return;
        };
        let rewritten = WorldName::parse("xn--caf-dma.eth").unwrap();
        ens.register(rewritten.key(), &wallet());
        assert_eq!(p.current_owner(&rewritten).await.unwrap(), None);
        assert!(ens.calls.lock().unwrap().is_empty());
    }

    /// Without a names reader every non-personal publish is refused (the old
    /// squid-less node's rule) and so is every owner mutation: the stored
    /// column may name a former holder.
    #[tokio::test]
    async fn without_a_names_reader_publishes_and_owner_mutations_fail_closed() {
        let Some(p) = scratch().await else { return };
        let (world, owner, stranger) = (world_name(), wallet(), wallet());
        seed_world(&p, &world, Some(&owner), AccessType::Unrestricted, None).await;
        let err = p
            .can_deploy(&world, &owner, &parcels(&["0,0"]))
            .await
            .unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert!(err.to_string().contains(NO_NAME_AUTHORITY_MSG), "{err}");
        let err = p.is_owner(&world, &owner).await.into_result().unwrap_err();
        assert_eq!(err.http_status(), 403);
        assert!(err.to_string().contains(NO_NAME_AUTHORITY_MSG), "{err}");
        assert_eq!(
            p.is_owner(&world, &stranger)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(
            p.is_owner(&world_name(), &stranger)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
    }

    /// A NAME source that reads publications, as the nft index does: one
    /// holder per label, read under a publication the test publishes, or
    /// holds (a pass walked a transfer it has not folded, so nothing is
    /// authorized); `ambiguous` labels have two holders. Every read counted.
    #[derive(Default)]
    struct Indexed {
        holders: std::sync::Mutex<std::collections::HashMap<String, String>>,
        ambiguous: std::sync::Mutex<std::collections::HashSet<String>>,
        block: std::sync::atomic::AtomicI64,
        held: std::sync::atomic::AtomicBool,
        reads: std::sync::atomic::AtomicUsize,
        /// Every label an owner read was asked about, as asked.
        asked: std::sync::Mutex<Vec<String>>,
        /// While set, an owner read that has read its answer waits on it
        /// before returning (`entered` tells the test it got there).
        pause: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
        entered: tokio::sync::Notify,
        /// A validation that never answers.
        stall: std::sync::atomic::AtomicBool,
        /// How many validations (`still_current`) were asked.
        checks: std::sync::atomic::AtomicUsize,
        /// While set, a validation waits on it before answering
        /// (`check_entered` tells the test it got there).
        check_pause: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
        check_entered: tokio::sync::Notify,
        /// While set, an owner read fails once past its pause (a source
        /// going down mid-read).
        fail_after_pause: std::sync::atomic::AtomicBool,
        /// How long an owner read and a validation take, in milliseconds.
        read_ms: std::sync::atomic::AtomicU64,
        check_ms: std::sync::atomic::AtomicU64,
    }

    impl Indexed {
        /// A pass folds `label`'s holder and publishes.
        fn publish(&self, label: &str, holder: Option<&Address>) {
            use std::sync::atomic::Ordering::SeqCst;
            let mut holders = self.holders.lock().unwrap();
            match holder {
                Some(h) => holders.insert(label.to_string(), h.as_str().to_string()),
                None => holders.remove(label),
            };
            self.block.fetch_add(1, SeqCst);
            self.held.store(false, SeqCst);
        }

        /// A pass walked past the publication and has not folded yet.
        fn hold(&self) {
            self.held.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn check(&self) -> Result<Observation, NamesError> {
            use std::sync::atomic::Ordering::SeqCst;
            if self.held.load(SeqCst) {
                return Err(NamesError::NotEstablished("walked, not folded".into()));
            }
            self.reads.fetch_add(1, SeqCst);
            let block = self.block.load(SeqCst);
            Ok(Observation {
                folded_block: block,
                folded_at_us: block,
            })
        }

        fn holder(&self, label: &str) -> Result<Option<String>, NamesError> {
            if self.ambiguous.lock().unwrap().contains(label) {
                return Err(NamesError::Ambiguous(format!("{label}: two holders")));
            }
            Ok(self.holders.lock().unwrap().get(label).cloned())
        }
    }

    #[async_trait::async_trait]
    impl NameAuthority for Indexed {
        async fn owned_names(
            &self,
            owner: &str,
            _: Purpose,
        ) -> Result<
            crate::chain_index::names::Answer<Arc<Vec<crate::chain_index::names::OwnedName>>>,
            NamesError,
        > {
            let observation = self.check()?;
            let names = self
                .holders
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, h)| h.as_str() == owner)
                .map(|(label, _)| crate::chain_index::names::OwnedName {
                    name: label.clone(),
                    contract_address: "0x2a187453064356c898cae034eaed119e1663acb8".into(),
                    token_id: "1".into(),
                    price: None,
                })
                .collect();
            Ok(crate::chain_index::names::Answer {
                value: Arc::new(names),
                observation: Some(observation),
            })
        }

        async fn name_owner(
            &self,
            label: &str,
            _: Purpose,
        ) -> Result<crate::chain_index::names::Answer<Option<String>>, NamesError> {
            self.asked.lock().unwrap().push(label.to_string());
            let observation = self.check()?;
            let answer = crate::chain_index::names::Answer {
                value: self.holder(label)?,
                observation: Some(observation),
            };
            let took = self.read_ms.load(std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(took)).await;
            let pause = self.pause.lock().unwrap().clone();
            if let Some(pause) = pause {
                self.entered.notify_one();
                pause.notified().await;
            }
            if self
                .fail_after_pause
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                return Err(NamesError::Failed("the test source went down".into()));
            }
            Ok(answer)
        }

        async fn name_owners(
            &self,
            labels: &[String],
            _: Purpose,
        ) -> Result<
            crate::chain_index::names::Answer<std::collections::HashMap<String, Option<String>>>,
            NamesError,
        > {
            let observation = self.check()?;
            Ok(crate::chain_index::names::Answer {
                value: labels
                    .iter()
                    .filter_map(|l| self.holder(l).ok().map(|h| (l.clone(), h)))
                    .collect(),
                observation: Some(observation),
            })
        }

        async fn still_current(&self, o: &Observation, _: Purpose) -> Result<bool, NamesError> {
            use std::sync::atomic::Ordering::SeqCst;
            self.checks.fetch_add(1, SeqCst);
            if self.stall.load(SeqCst) {
                std::future::pending::<()>().await;
            }
            let took = self.check_ms.load(SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(took)).await;
            let pause = self.check_pause.lock().unwrap().clone();
            if let Some(pause) = pause {
                self.check_entered.notify_one();
                pause.notified().await;
            }
            Ok(!self.held.load(SeqCst) && o.folded_block == self.block.load(SeqCst))
        }

        fn observes(&self) -> bool {
            true
        }
    }

    /// A policy over [`Indexed`] alone: no database (an owner question about
    /// a DCL NAME world never reads `worlds.owner`) and no subgraph reader
    /// at all, so nothing but the index can answer.
    fn indexed_policy() -> (Policy, Arc<Indexed>) {
        let pool = PgPool::connect_lazy("postgres://postgres@127.0.0.1:1/postgres").unwrap();
        let indexed = Arc::new(Indexed::default());
        let p = Policy::new(pool, PersonalWorldsPolicy::disabled(), None)
            .with_name_authority(Some(indexed.clone() as Arc<dyn NameAuthority>));
        (p, indexed)
    }

    /// The admission memo serves an indexed holder only under the
    /// publication it was read under: warmed with A, a pass that walked the
    /// transfer and has not folded it grants neither A nor B, and the
    /// published fold grants B. A note of the holder seeds nothing for an
    /// indexed NAME, and a hit under a standing publication reads nothing.
    /// No subgraph reader exists, so none is asked.
    #[tokio::test]
    async fn an_indexed_holder_is_admitted_only_under_its_publication() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let (world, a, b) = (world_name(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_lowercase();
        indexed.publish(&label, Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a.clone()));
        assert!(p.is_owner(&world, &a).await.into_result().is_ok());
        let reads = indexed.reads();
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a.clone()));
        assert_eq!(indexed.reads(), reads, "a hit under the same publication");

        indexed.hold();
        assert!(
            p.world_owner(&world).await.is_err(),
            "the warm A is not served"
        );
        for actor in [&a, &b] {
            let err = p.is_owner(&world, actor).await.into_result().unwrap_err();
            assert_eq!(err.http_status(), 503, "{actor}: {err}");
        }
        p.note_owner(&world, Some(&a));
        assert!(
            p.world_owner(&world).await.is_err(),
            "a note seeds nothing for an indexed NAME"
        );

        indexed.publish(&label, Some(&b));
        assert!(p.is_owner(&world, &b).await.into_result().is_ok());
        assert_eq!(
            p.is_owner(&world, &a)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        // The held fold's refusal was not kept: admission reads the
        // published B at once.
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(b.clone()));
    }

    /// A world name is parsed into its NAME label once: a repeated suffix is
    /// no DCL NAME world (nobody owns it, and its inner label is never
    /// asked), while one suffix in any case is the NAME's world.
    #[tokio::test]
    async fn a_repeated_suffix_names_no_world_owner() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let holder = wallet();
        indexed.publish("alice", Some(&holder));
        let doubled = WorldName::parse("alice.dcl.eth.dcl.eth").unwrap();
        assert_eq!(
            p.is_owner(&doubled, &holder)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        assert_eq!(p.current_owner(&doubled).await.unwrap(), None);
        assert_eq!(p.world_owner(&doubled).await.unwrap(), None);
        assert!(
            indexed.asked.lock().unwrap().is_empty(),
            "no label is asked for a name no NAME can own"
        );
        let mixed = WorldName::parse("Alice.DCL.eth").unwrap();
        assert!(p.is_owner(&mixed, &holder).await.into_result().is_ok());
        assert_eq!(p.current_owner(&mixed).await.unwrap(), Some(holder));
        assert!(
            indexed.asked.lock().unwrap().iter().all(|l| l == "alice"),
            "{:?}",
            indexed.asked.lock().unwrap()
        );
    }

    /// A caller that joins a lookup in flight validates the answer it gets:
    /// the leader read A under the first publication, B was published while
    /// it was in flight, and both the leader and a caller that arrived after
    /// B are answered B, never the filled A.
    #[tokio::test]
    async fn a_joined_admission_read_is_validated_before_it_is_served() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let p = Arc::new(p);
        let (world, a, b) = (world_name(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_string();
        indexed.publish(&label, Some(&a));
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.pause.lock().unwrap() = Some(pause.clone());
        let leader = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        indexed.entered.notified().await;
        indexed.publish(&label, Some(&b));
        let waiter = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        // The waiter joins the leader's slot before the leader finishes.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        *indexed.pause.lock().unwrap() = None;
        pause.notify_waiters();
        assert_eq!(waiter.await.unwrap().unwrap(), Some(b.clone()));
        assert_eq!(leader.await.unwrap().unwrap(), Some(b));
    }

    /// A failed re-read is not spread to the admissions that joined it: the
    /// source goes down during the re-read, its own caller gets the fault,
    /// and a joiner reads again and is answered the new holder.
    #[tokio::test]
    async fn a_joined_refresh_failure_is_read_again() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let p = Arc::new(p);
        let (world, a, b) = (world_name(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_string();
        indexed.publish(&label, Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        indexed.publish(&label, Some(&b));
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.pause.lock().unwrap() = Some(pause.clone());
        indexed
            .fail_after_pause
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let leader = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        indexed.entered.notified().await;
        let follower = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        p.admission_refreshes.until(|c| c.joins() >= 1).await;
        *indexed.pause.lock().unwrap() = None;
        pause.notify_waiters();
        assert!(leader.await.unwrap().is_err(), "the re-read's own caller");
        assert_eq!(follower.await.unwrap().unwrap(), Some(b));
    }

    /// After a publication, the admissions that hold the world's obsolete
    /// entry share one re-read (#2219): with the re-read held in flight,
    /// eight concurrent admissions ask the source once, and every one of
    /// them is answered the new holder, which the memo then serves.
    #[tokio::test]
    async fn admissions_after_a_publication_share_one_refresh() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let p = Arc::new(p);
        let (world, a, b) = (world_name(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_string();
        indexed.publish(&label, Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        indexed.publish(&label, Some(&b));
        let asked = || indexed.asked.lock().unwrap().len();
        let before = asked();
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.pause.lock().unwrap() = Some(pause.clone());
        let admissions: Vec<_> = (0..8)
            .map(|_| {
                let (p, world) = (p.clone(), world.clone());
                tokio::spawn(async move { p.world_owner(&world).await })
            })
            .collect();
        indexed.entered.notified().await;
        p.admission_refreshes.until(|c| c.joins() >= 7).await;
        *indexed.pause.lock().unwrap() = None;
        pause.notify_waiters();
        for admission in admissions {
            assert_eq!(admission.await.unwrap().unwrap(), Some(b.clone()));
        }
        assert_eq!(p.admission_refreshes.joins(), 7);
        assert_eq!(asked() - before, 1, "one re-read for every admission");
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(b));
        assert_eq!(asked() - before, 1, "the memo serves the re-read");
    }

    /// A re-read joined from another admission is served only while the
    /// publication it was read under stands: the re-read reads B under the
    /// second publication and is held there, a third publishes C, and an
    /// admission that joined the re-read meanwhile reads again and is
    /// answered C. The re-read's own caller is answered B, as before.
    #[tokio::test]
    async fn a_joined_refresh_is_validated_before_it_is_served() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let p = Arc::new(p);
        let (world, a, b, c) = (world_name(), wallet(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_string();
        indexed.publish(&label, Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        indexed.publish(&label, Some(&b));
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.pause.lock().unwrap() = Some(pause.clone());
        let leader = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        indexed.entered.notified().await;
        indexed.publish(&label, Some(&c));
        let follower = tokio::spawn({
            let (p, world) = (p.clone(), world.clone());
            async move { p.world_owner(&world).await }
        });
        p.admission_refreshes.until(|c| c.joins() >= 1).await;
        *indexed.pause.lock().unwrap() = None;
        pause.notify_waiters();
        assert_eq!(leader.await.unwrap().unwrap(), Some(b));
        assert_eq!(follower.await.unwrap().unwrap(), Some(c.clone()));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(c));
    }

    /// Concurrent memo hits under one publication share one validation, and
    /// none outlives it: a hit after it validates again.
    #[tokio::test]
    async fn hits_under_one_publication_share_one_validation() {
        use crate::comms::interfaces::AccessPolicy;
        use std::sync::atomic::Ordering::SeqCst;
        let (p, indexed) = indexed_policy();
        let p = Arc::new(p);
        let (world, a) = (world_name(), wallet());
        indexed.publish(world.owner_label().unwrap(), Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a.clone()));
        let checks = indexed.checks.load(SeqCst);
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.check_pause.lock().unwrap() = Some(pause.clone());
        let hits: Vec<_> = (0..8)
            .map(|_| {
                let (p, world) = (p.clone(), world.clone());
                tokio::spawn(async move { p.world_owner(&world).await })
            })
            .collect();
        indexed.check_entered.notified().await;
        p.admission_checks.until(|c| c.joins() >= 7).await;
        *indexed.check_pause.lock().unwrap() = None;
        pause.notify_waiters();
        for hit in hits {
            assert_eq!(hit.await.unwrap().unwrap(), Some(a.clone()));
        }
        assert_eq!(p.admission_checks.joins(), 7);
        assert_eq!(indexed.checks.load(SeqCst) - checks, 1);
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        assert_eq!(
            indexed.checks.load(SeqCst) - checks,
            2,
            "nothing is kept past the check"
        );
    }

    /// The validation of a warm hit is under the admission deadline: a
    /// source whose validation never answers is a fault within
    /// [`ADMISSION_OWNER_TIMEOUT`], never a hang.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_validation_is_a_fault_within_the_deadline() {
        use crate::comms::interfaces::AccessPolicy;
        let (p, indexed) = indexed_policy();
        let (world, a) = (world_name(), wallet());
        indexed.publish(world.owner_label().unwrap(), Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        indexed
            .stall
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let started = tokio::time::Instant::now();
        assert!(p.world_owner(&world).await.is_err());
        assert!(started.elapsed() <= ADMISSION_OWNER_TIMEOUT);
    }

    /// A caller that takes over a cold fill files no timeout of its own
    /// either: the first caller is cancelled while it holds the world's
    /// empty slot, before its lookup's budget ends, the caller waiting on it
    /// takes the fill over with 200 ms of its deadline left, and the source
    /// answers in 300 ms. That caller is refused, and the next admission
    /// reads the holder at once.
    #[tokio::test(start_paused = true)]
    async fn a_caller_taking_over_a_fill_does_not_file_its_timeout() {
        use crate::comms::interfaces::AccessPolicy;
        use std::sync::atomic::Ordering::SeqCst;
        let (p, indexed) = indexed_policy();
        let (world, a) = (world_name(), wallet());
        indexed.publish(world.owner_label().unwrap(), Some(&a));
        let pause = Arc::new(tokio::sync::Notify::new());
        *indexed.pause.lock().unwrap() = Some(pause.clone());
        let waiting = tokio::sync::Notify::new();
        let cancel_the_first = async {
            indexed.entered.notified().await;
            waiting.notify_one();
            tokio::time::sleep(ADMISSION_OWNER_TIMEOUT - std::time::Duration::from_millis(200))
                .await;
            indexed.read_ms.store(300, SeqCst);
            *indexed.pause.lock().unwrap() = None;
        };
        let first = async {
            tokio::select! {
                answer = p.world_owner(&world) => panic!("the first caller answered: {answer:?}"),
                () = cancel_the_first => {}
            }
        };
        let taking_over = async {
            waiting.notified().await;
            p.world_owner(&world).await
        };
        let ((), taking_over) = tokio::join!(first, taking_over);
        // The first caller's lookup, left to finish on its own.
        pause.notify_waiters();
        assert!(taking_over.is_err(), "out of time");
        indexed.read_ms.store(0, SeqCst);
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
    }

    /// A re-read whose caller runs out of time files nothing: the validation
    /// takes all but 100 ms of the admission deadline, the source answers
    /// the re-read in 200 ms, and that caller is refused. Its timeout is not
    /// filed over the world's entry, so the next admission reads again and
    /// is answered the new holder at once rather than refused for
    /// [`ADMISSION_OWNER_MEMO`].
    #[tokio::test(start_paused = true)]
    async fn a_short_caller_does_not_file_its_timeout() {
        use crate::comms::interfaces::AccessPolicy;
        use std::sync::atomic::Ordering::SeqCst;
        let (p, indexed) = indexed_policy();
        let (world, a, b) = (world_name(), wallet(), wallet());
        let label = world.owner_label().unwrap().to_string();
        indexed.publish(&label, Some(&a));
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(a));
        indexed.publish(&label, Some(&b));
        let validation = ADMISSION_OWNER_TIMEOUT - std::time::Duration::from_millis(100);
        let validation = u64::try_from(validation.as_millis()).unwrap();
        indexed.check_ms.store(validation, SeqCst);
        indexed.read_ms.store(200, SeqCst);
        assert!(p.world_owner(&world).await.is_err(), "out of time");
        indexed.check_ms.store(0, SeqCst);
        indexed.read_ms.store(0, SeqCst);
        assert_eq!(p.world_owner(&world).await.unwrap(), Some(b));
    }

    /// The reconcile revokes on a confirmed absence only: a label with two
    /// holders and a source that cannot answer are faults, never "nobody".
    #[tokio::test]
    async fn the_reconcile_never_reads_unknown_as_missing() {
        let (p, indexed) = indexed_policy();
        let (held, unheld, ambiguous) = (world_name(), world_name(), world_name());
        let label = |w: &WorldName| w.owner_label().unwrap().to_lowercase();
        let holder = wallet();
        indexed.publish(&label(&held), Some(&holder));
        indexed.ambiguous.lock().unwrap().insert(label(&ambiguous));
        let worlds = [held.clone(), unheld.clone(), ambiguous.clone()];
        let owners = p.reconcile_owners(&worlds).await;
        assert_eq!(owners[held.key()], Ok(Some(holder)));
        assert_eq!(owners[unheld.key()], Ok(None));
        assert!(owners[ambiguous.key()].is_err(), "{owners:?}");

        indexed.hold();
        let owners = p.reconcile_owners(&worlds).await;
        assert_eq!(owners.len(), 3);
        assert!(owners.values().all(Result::is_err), "{owners:?}");
    }

    #[tokio::test]
    async fn a_scoped_deployer_must_cover_the_footprint_of_every_overlapping_scene() {
        let Some((p, names, _)) = scratch_with_names().await else {
            return;
        };
        let (world, owner, deployer) = (world_name(), wallet(), wallet());
        names.set(&owner, world.label());
        seed_world(&p, &world, Some(&owner), AccessType::Unrestricted, None).await;
        seed_scene(&p, &world, "bafyBig", &["0,0", "0,1", "1,1"]).await;
        seed_scene(&p, &world, "bafyFar", &["5,5"]).await;
        grant(
            &p,
            &world,
            Permission::Deployment,
            &deployer,
            &["0,0", "0,1"],
        )
        .await;
        // Deploying onto 0,0 overlaps bafyBig, whose footprint reaches 1,1:
        // the grant does not cover 1,1.
        assert_eq!(
            p.can_deploy(&world, &deployer, &parcels(&["0,0"]))
                .await
                .unwrap_err()
                .http_status(),
            403
        );
        assert!(
            !p.has_permission_covering(
                &world,
                Permission::Deployment,
                &deployer,
                &parcels(&["0,0", "1,1"])
            )
            .await
            .unwrap()
        );
        assert!(
            p.has_permission_covering(
                &world,
                Permission::Deployment,
                &deployer,
                &parcels(&["0,1"])
            )
            .await
            .unwrap()
        );
        assert!(
            !p.has_world_wide_permission(&world, Permission::Deployment, &deployer)
                .await
                .unwrap()
        );
        // Widen the grant: now the overlapping scene is exactly what may be replaced.
        grant(&p, &world, Permission::Deployment, &deployer, &["1,1"]).await;
        assert_eq!(
            p.can_deploy(&world, &deployer, &parcels(&["0,0"]))
                .await
                .unwrap(),
            Deploy::Scoped(vec![SceneId::parse("bafyBig").unwrap()])
        );
        // A free parcel needs only itself.
        assert_eq!(
            p.can_deploy(&world, &deployer, &parcels(&["0,1"]))
                .await
                .unwrap(),
            Deploy::Scoped(vec![SceneId::parse("bafyBig").unwrap()])
        );
        assert_eq!(
            p.can_deploy(&world, &deployer, &parcels(&["9,9"]))
                .await
                .unwrap_err()
                .http_status(),
            403
        );
        // A world-wide grant covers anything.
        let wide = wallet();
        grant(&p, &world, Permission::Deployment, &wide, &[]).await;
        assert_eq!(
            p.can_deploy(&world, &wide, &parcels(&["5,5", "9,9"]))
                .await
                .unwrap(),
            Deploy::Scoped(vec![SceneId::parse("bafyFar").unwrap()])
        );
        assert!(
            p.has_world_wide_permission(&world, Permission::Deployment, &wide)
                .await
                .unwrap()
        );
        // Streaming is its own grant.
        assert_eq!(
            p.can_stream(&world, &wide, None)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        grant(&p, &world, Permission::Streaming, &wide, &[]).await;
        assert!(
            p.can_stream(&world, &wide, Some(&parcels(&["5,5"])))
                .await
                .is_allowed()
        );
        assert!(p.can_stream(&world, &owner, None).await.is_allowed());
    }

    #[tokio::test]
    async fn access_follows_the_old_mint_order() {
        let Some(p) = scratch().await else { return };
        let (world, owner, visitor) = (world_name(), wallet(), wallet());
        let hash = bcrypt::hash("open sesame", 4).unwrap();
        seed_world(
            &p,
            &world,
            Some(&owner),
            AccessType::SharedSecret,
            Some(&hash),
        )
        .await;
        seed_scene(&p, &world, "bafyS", &["0,0"]).await;
        let scene = SceneId::parse("bafyS").unwrap();
        assert_eq!(
            p.can_access(&world, &owner, None, Some(&scene), None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Owner)
        );
        assert_eq!(
            p.can_access(&world, &visitor, None, Some(&scene), None, now())
                .await
                .unwrap(),
            Access::InvalidSecret
        );
        assert_eq!(
            p.can_access(&world, &visitor, Some("wrong"), None, None, now())
                .await
                .unwrap(),
            Access::InvalidSecret
        );
        assert_eq!(
            p.can_access(&world, &visitor, Some("open sesame"), None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::SharedSecret)
        );
        // A scene ban outranks the secret; a platform ban outranks the scene ban.
        sqlx::query("INSERT INTO social.scene_bans (place_id, banned_address, banned_by) VALUES ($1, $2, $3)")
            .bind(scene.as_str())
            .bind(&visitor)
            .bind(&owner)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(
            p.can_access(
                &world,
                &visitor,
                Some("open sesame"),
                Some(&scene),
                None,
                now()
            )
            .await
            .unwrap(),
            Access::Banned(Ban::Scene)
        );
        assert_eq!(
            p.can_access(&world, &visitor, Some("open sesame"), None, None, now())
                .await
                .unwrap(),
            Access::Banned(Ban::Scene),
            "the lobby also enforces the active scene ban"
        );
        sqlx::query("INSERT INTO social.user_bans (banned_address, banned_by, reason, expires_at) VALUES ($1, 'mod', 'r', $2)")
            .bind(&visitor)
            .bind(now() + chrono::Duration::hours(1))
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(
            p.is_banned(&visitor, Some(&SceneBanKey::scene(&scene)), None, now())
                .await
                .unwrap(),
            Some(Ban::Platform)
        );
        assert_eq!(
            p.is_banned(
                &visitor,
                Some(&SceneBanKey::scene(&scene)),
                None,
                now() + chrono::Duration::hours(2)
            )
            .await
            .unwrap(),
            Some(Ban::Scene),
            "expired at the caller's now"
        );
        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(&visitor)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(
            p.can_access(&world, &visitor, Some("open sesame"), None, None, now())
                .await
                .unwrap(),
            Access::Banned(Ban::Blocked)
        );
        // The owner is banned too when blocked: bans come first.
        sqlx::query("INSERT INTO worlds.blocked_wallets (wallet) VALUES ($1)")
            .bind(&owner)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(
            p.can_access(&world, &owner, None, None, None, now())
                .await
                .unwrap(),
            Access::Banned(Ban::Blocked)
        );
    }

    #[tokio::test]
    async fn allow_list_nft_and_unknown_worlds() {
        let Some(p) = scratch().await else { return };
        let (world, listed, other) = (world_name(), wallet(), wallet());
        seed_world(&p, &world, None, AccessType::AllowList, None).await;
        grant(&p, &world, Permission::Access, &listed, &[]).await;
        assert_eq!(
            p.can_access(&world, &listed, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::AllowListed)
        );
        assert_eq!(
            p.can_access(&world, &other, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed
        );
        let nft = world_name();
        seed_world(&p, &nft, None, AccessType::NftOwnership, None).await;
        assert_eq!(
            p.can_access(&nft, &listed, None, None, None, now())
                .await
                .unwrap(),
            Access::NotAllowed
        );
        let unknown = world_name();
        assert_eq!(
            p.can_access(&unknown, &other, None, None, None, now())
                .await
                .unwrap(),
            Access::Allowed(AccessGrant::Unrestricted)
        );
        assert_eq!(p.stored_owner(&unknown, None), None);
    }

    async fn seed_community(p: &Policy, world: &WorldName, members: &[&Address]) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO social.communities (id, name, owner_address) VALUES ($1, 'c', $2)",
        )
        .bind(id)
        .bind(wallet())
        .execute(p.pool())
        .await
        .unwrap();
        for m in members {
            sqlx::query("INSERT INTO social.community_members (community_id, member_address, role) VALUES ($1, $2, 'member')")
                .bind(id)
                .bind(m)
                .execute(p.pool())
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO worlds.world_access_communities (world_name, community_id) VALUES ($1, $2)")
            .bind(world.key())
            .bind(id)
            .execute(p.pool())
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn allow_list_admits_members_of_listed_communities() {
        let Some(p) = scratch().await else { return };
        let (world, member, both, stranger) = (world_name(), wallet(), wallet(), wallet());
        seed_world(&p, &world, None, AccessType::AllowList, None).await;
        grant(&p, &world, Permission::Access, &both, &[]).await;
        let community = seed_community(&p, &world, &[&member, &both]).await;
        let access = async |who: &Address| {
            p.can_access(&world, who, None, None, None, now())
                .await
                .unwrap()
        };
        assert_eq!(
            access(&member).await,
            Access::Allowed(AccessGrant::Community)
        );
        assert_eq!(
            access(&both).await,
            Access::Allowed(AccessGrant::AllowListed),
            "one grant: the wallet's"
        );
        assert_eq!(access(&stranger).await, Access::NotAllowed);
        assert_eq!(
            p.member_communities(&member, &[community, Uuid::new_v4()])
                .await
                .unwrap(),
            BTreeSet::from([community])
        );
        // A banned, suspended or deleted community admits nobody.
        sqlx::query("INSERT INTO social.community_bans (community_id, banned_address, banned_by) VALUES ($1, $2, 'mod')")
            .bind(community)
            .bind(&member)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(access(&member).await, Access::NotAllowed, "banned");
        let other = wallet();
        let suspended = seed_community(&p, &world, &[&other]).await;
        assert_eq!(
            access(&other).await,
            Access::Allowed(AccessGrant::Community)
        );
        sqlx::query("UPDATE social.communities SET suspended = TRUE, suspended_at = now(), suspended_by = 'mod' WHERE id = $1")
            .bind(suspended)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(access(&other).await, Access::NotAllowed, "suspended");
        let deleted = seed_community(&p, &world, &[&stranger]).await;
        sqlx::query("UPDATE social.communities SET active = FALSE WHERE id = $1")
            .bind(deleted)
            .execute(p.pool())
            .await
            .unwrap();
        assert_eq!(access(&stranger).await, Access::NotAllowed, "deleted");
        assert!(
            p.member_communities(&stranger, &[deleted])
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn personal_worlds_are_owned_by_their_address_under_the_cap() {
        let Some(pool) = crate::db::scratch::pool(4).await else {
            return;
        };
        let p = Policy::new(pool, policy(1), None);
        let (me, other) = (wallet(), wallet());
        let mine = WorldName::personal(&me);
        assert_eq!(
            p.can_deploy(&mine, &me, &parcels(&["0,0"])).await.unwrap(),
            Deploy::Owner
        );
        assert_eq!(
            p.can_deploy(&mine, &other, &parcels(&["0,0"]))
                .await
                .unwrap_err()
                .http_status(),
            403
        );
        assert!(p.is_owner(&mine, &me).await.is_allowed());
        assert_eq!(p.world_size_cap(&mine), 1024);
        // A personal world this realm only mirrors does not count against its cap.
        let mirrored = WorldName::personal(&wallet());
        seed_world(&p, &mirrored, None, AccessType::Unrestricted, None).await;
        sqlx::query(
            "INSERT INTO worlds.world_scenes (world_name, entity_id, deployment_auth_chain, entity, deployer, parcels, size, mirror_source) \
             VALUES ($1, 'bafyMirroredPersonal', '[]'::json, '{}'::jsonb, $2, ARRAY['0,0'], 1, 'https://upstream.example')",
        )
        .bind(mirrored.key())
        .bind(crate::ZERO_ADDRESS)
        .execute(p.pool())
        .await
        .unwrap();
        assert_eq!(
            p.can_deploy(&mine, &me, &parcels(&["0,0"])).await.unwrap(),
            Deploy::Owner,
            "a mirrored copy is not hosted here"
        );
        // Someone else's personal world fills the realm; mine, once deployed, stays admitted.
        seed_world(
            &p,
            &WorldName::personal(&other),
            Some(&other),
            AccessType::Unrestricted,
            None,
        )
        .await;
        seed_scene(&p, &WorldName::personal(&other), "bafyO", &["0,0"]).await;
        let err = p
            .can_deploy(&mine, &me, &parcels(&["0,0"]))
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("maximum of 1 personal test worlds"),
            "{err}"
        );
        seed_world(&p, &mine, Some(&me), AccessType::Unrestricted, None).await;
        seed_scene(&p, &mine, "bafyM", &["0,0"]).await;
        assert_eq!(
            p.can_deploy(&mine, &me, &parcels(&["0,0"])).await.unwrap(),
            Deploy::Owner
        );
        // Disabled: a personal name is nobody's.
        let off = Policy::new(p.pool().clone(), PersonalWorldsPolicy::disabled(), None);
        let err = off
            .can_deploy(&WorldName::personal(&wallet()), &me, &parcels(&["0,0"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not enabled"), "{err}");
    }

    #[tokio::test]
    async fn scene_admins_and_protected_addresses() {
        let Some(p) = scratch().await else { return };
        let (world, owner, admin, deployer, streamer, nobody) = (
            world_name(),
            wallet(),
            wallet(),
            wallet(),
            wallet(),
            wallet(),
        );
        seed_world(&p, &world, Some(&owner), AccessType::Unrestricted, None).await;
        seed_scene(&p, &world, "bafyAdm", &["0,0"]).await;
        let place = uuid::Uuid::new_v4().to_string();
        sqlx::query("INSERT INTO social.scene_admins (place_id, admin_address, added_by) VALUES ($1, $2, $3)")
            .bind(&place)
            .bind(&admin)
            .bind(&owner)
            .execute(p.pool())
            .await
            .unwrap();
        let sref = SceneRef::World {
            world: &world,
            place: &place,
        };
        assert!(p.is_admin(&sref, &admin).await.is_allowed());
        assert_eq!(
            p.is_admin(&sref, &owner)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403,
            "no names reader: the stored owner is not an admin"
        );
        assert_eq!(
            p.is_admin(&sref, &nobody)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403
        );
        let footprint = parcels(&["10,20"]);
        let gref = SceneRef::Genesis {
            place: "10,20",
            parcels: &footprint,
        };
        assert_eq!(
            p.is_admin(&gref, &nobody)
                .await
                .into_result()
                .unwrap_err()
                .http_status(),
            403,
            "no LAND reader: non-admins refused"
        );
        grant(&p, &world, Permission::Deployment, &deployer, &["3,3"]).await;
        grant(&p, &world, Permission::Streaming, &streamer, &[]).await;
        let protected = p
            .protected_addresses(&world, &parcels(&["0,0"]))
            .await
            .unwrap();
        assert!(
            protected.contains(&owner)
                && protected.contains(&streamer)
                && !protected.contains(&deployer)
        );
        let protected = p
            .protected_addresses(&world, &parcels(&["3,3"]))
            .await
            .unwrap();
        assert!(protected.contains(&deployer));
        assert_eq!(
            p.world_grantees(&world, &parcels(&["0,0"])).await.unwrap(),
            BTreeSet::from([streamer.clone()]),
            "grantees only, never the owner"
        );
        assert_eq!(
            p.world_grantees(&world, &parcels(&["3,3"])).await.unwrap(),
            BTreeSet::from([streamer, deployer])
        );
        // An owner change writes no grant: the admin stays.
        sqlx::query("UPDATE worlds.worlds SET owner = $2 WHERE name = $1")
            .bind(world.key())
            .bind(&nobody)
            .execute(p.pool())
            .await
            .unwrap();
        assert!(p.is_admin(&sref, &admin).await.is_allowed());
    }
}
