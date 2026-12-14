// from: marketplace-server src/logic/catalog/creator-profiles.ts (the creator search), src/logic/catalog/collection-search.ts, src/ports/search-suggest/component.ts, src/controllers/handlers/creator-search-handler.ts, src/controllers/handlers/search-suggest-handler.ts
//! The shop's search dropdown: `/v3/catalog/creators/search` (creators whose
//! profile name or one of their NAMEs matches every term of the query) and
//! `/v3/catalog/suggest` (the items the grid would show for the query, the
//! matching collections and creators, with creator names resolved, in one
//! answer).
//!
//! Upstream matches over precomputed word tables with pg_trgm's
//! `word_similarity`; v2 defers pg_trgm until measured, so a name matches
//! when every normalized query
//! term is inside it, and ranks in the same tiers: a name that IS the query
//! (its words in any order, or run together as a NAME is), then one that
//! starts with it, then any other match. The creator directory (approved
//! creators with their item and collection counts, the active profile's name
//! and face, their NAMEs) is one statement cached for 15 minutes: creators
//! number in the thousands and a dropdown asks on every keystroke. Each read
//! applies the content denylist to the cached profiles, so a new listing does
//! not wait for the next refresh.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;

use crate::content::Denylist;
use crate::content::queries::non_denylisted;

use super::catalog::escape_like;
use super::catalogue::{self, CatalogueRead, Purpose};
use super::items::{self, CreditCatalogItem};
use super::mirrors::Mirror;
use super::readers::{Ttl, memoized_holding};
use super::wire::{ApiError, Params};
use super::{MarketplaceState, SharedState};

/// Words a query drops, but only when it has anything else to search for:
/// "atari x rtfkt" is a search for atari and rtfkt.
const STOPWORDS: &[&str] = &[
    "the", "a", "an", "of", "and", "x", "de", "la", "el", "los", "las", "y",
];
const MAX_TERMS: usize = 6;
pub const CREATOR_SEARCH_DEFAULT_LIMIT: i64 = 4;
pub const CREATOR_SEARCH_MAX_LIMIT: i64 = 10;
/// NAMEs kept per creator: enough to be found by, bounded for the whales.
const CREATOR_MAX_NAMES: usize = 10;
pub const COLLECTION_SUGGEST_DEFAULT_LIMIT: i64 = 4;
pub const COLLECTION_SUGGEST_MAX_LIMIT: i64 = 10;
/// The window the collections' sales tiebreak counts over.
pub(super) const COLLECTION_SALES_WINDOW_DAYS: i64 = 90;
pub const SUGGEST_ITEMS_DEFAULT_LIMIT: i64 = 5;
pub const SUGGEST_SECTION_MAX_LIMIT: i64 = 10;
const SUGGEST_CACHE: &str = "public,max-age=60,s-maxage=60";

fn words(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The query as matched: one term per whitespace-separated word collapsed to
/// its letters and digits ("t-shirt" is tshirt), de-duplicated, stopwords
/// dropped when anything else remains, at most six.
pub fn query_terms(search: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in search.split_whitespace() {
        let term: String = words(word).concat();
        if !term.is_empty() && !terms.contains(&term) {
            terms.push(term);
        }
    }
    let kept: Vec<String> = terms
        .iter()
        .filter(|t| !STOPWORDS.contains(&t.as_str()))
        .cloned()
        .collect();
    let mut out = if kept.is_empty() { terms } else { kept };
    out.truncate(MAX_TERMS);
    out
}

/// A string in the shapes a query is compared against.
#[derive(Debug, Clone, PartialEq)]
struct Forms {
    phrase: String,
    sorted: String,
    compact: String,
}

fn forms(value: &str) -> Forms {
    let w = words(value);
    let mut sorted = w.clone();
    sorted.sort();
    Forms {
        phrase: w.join(" "),
        sorted: sorted.join(" "),
        compact: w.concat(),
    }
}

/// How a name answers the query, higher first: 2 it IS the query, 1 it
/// starts with it, 0 every term is inside it; `None` when a term is missing.
fn name_tier(name: &Forms, query: &Forms, terms: &[String]) -> Option<u8> {
    if terms.is_empty() || name.compact.is_empty() {
        return None;
    }
    if !terms
        .iter()
        .all(|t| name.phrase.contains(t.as_str()) || name.compact.contains(t.as_str()))
    {
        return None;
    }
    if name.sorted == query.sorted || name.compact == query.compact {
        return Some(2);
    }
    if name.phrase.starts_with(&query.phrase) || name.compact.starts_with(&query.compact) {
        return Some(1);
    }
    Some(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CreatorEntry {
    pub address: String,
    /// The active profile's entity, which the content denylist can withhold.
    #[serde(default)]
    pub entity_id: Option<String>,
    pub name: Option<String>,
    pub face: Option<String>,
    /// Whether the creator holds a NAME spelled as the profile name, as
    /// `/lambdas/profiles` sets `hasClaimedName`, from the NFT index.
    #[serde(default)]
    pub claimed: bool,
    pub names: Vec<String>,
    pub items: i64,
    pub collections: i64,
}

impl CreatorEntry {
    /// What to call the creator: the profile name, else the first NAME.
    pub fn display_name(&self) -> Option<String> {
        self.name.clone().or_else(|| self.names.first().cloned())
    }

    /// The entry without its profile's name, face and claim when the content
    /// denylist lists the profile's entity, as `/lambdas/profiles` then has no
    /// profile to answer. The NAMEs stay: they come from the NFT index.
    fn without_denylisted_profile(mut self, denylist: &Denylist) -> Self {
        if self
            .entity_id
            .as_deref()
            .is_some_and(|id| !non_denylisted(id, denylist))
        {
            self.name = None;
            self.face = None;
            self.claimed = false;
        }
        self
    }
}

/// A creator's profile as a feed carries it inline (`creatorProfile`), so a
/// card names its creator without asking `/lambdas/profiles`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct CreatorProfile {
    /// The active profile's name; empty without one.
    pub name: String,
    pub face: Option<String>,
    pub claimed: bool,
}

/// The bounded seek of a page's profiles ([`ranked_profiles`]).
const RANKED_PROFILES_SQL: &str = include_str!("ranked_profiles.sql");

/// How long a page's profile seek waits for its page ([`ranked_profiles`]).
const DIRECTORY_WAIT: Duration = Duration::from_millis(500);
/// How old a kept directory a page still serves when its profile seek fails.
const DIRECTORY_STALE_FOR: Duration = Duration::from_secs(3600);

/// [`ranked_profiles`]' answers, by `caller` ([`Caller`]) and by what
/// answered: `directory` (the fresh directory), `seek` (the bounded seek, or
/// the same page another caller's seek just read), `kept` (the kept
/// directory) or `none` (the page answers without inline profiles).
const RANKED_PROFILES: dcl_metrics::CounterFamily<2> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_ranked_profiles_total",
    "Creator profile reads for a ranked or feed page, by caller and by what answered.",
    Some(dcl_metrics::Unit::Count),
    &["caller", "answer"],
);
/// The seeks of [`ranked_profiles`] that did not answer, by `caller` and
/// `reason` ([`SeekFailure`]).
const RANKED_PROFILE_SEEK_FAILURES: dcl_metrics::CounterFamily<2> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_ranked_profile_seek_failures_total",
    "Creator profile seeks that did not answer, by caller and reason.",
    Some(dcl_metrics::Unit::Count),
    &["caller", "reason"],
);
/// [`creator_directory`]'s answers, by what answered: `fresh` (the memo), `kept` (the kept
/// directory, while one background refresh reads it anew) or `computed` (none kept within
/// [`DIRECTORY_STALE_FOR`]: this request read it, or waited on the request that did).
const CREATOR_DIRECTORY: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_creator_directory_total",
    "Creator directory reads for creator search and suggest, by what answered.",
    Some(dcl_metrics::Unit::Count),
    &["answer"],
);
/// Background directory refreshes, from the claim to their end, by [`RefreshOutcome`].
const DIRECTORY_REFRESH_SECONDS: dcl_metrics::HistogramFamily<1> =
    dcl_metrics::HistogramFamily::new(
        "catalyst_shop_creator_directory_refresh_seconds",
        "Duration of a background creator directory refresh, by outcome.",
        Some(dcl_metrics::Unit::Seconds),
        &["outcome"],
        &[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0],
    );
/// The serve process's creator profile and directory series.
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    RANKED_PROFILES.descriptor,
    RANKED_PROFILE_SEEK_FAILURES.descriptor,
    CREATOR_DIRECTORY.descriptor,
    DIRECTORY_REFRESH_SECONDS.descriptor,
];

/// Who asks [`ranked_profiles`] for a page's profiles: its series' `caller`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Caller {
    /// The top-creators rail.
    Creators,
    /// The grouped unified feed.
    Unified,
    /// The trending rail.
    Trending,
}

impl Caller {
    fn label(self) -> &'static str {
        match self {
            Self::Creators => "creators",
            Self::Unified => "unified",
            Self::Trending => "trending",
        }
    }
}

/// Why a page's profile seek did not answer: its series' `reason`.
#[derive(Debug)]
enum SeekFailure {
    /// Its [`DIRECTORY_WAIT`] ran out in a phase ([`Phase`]).
    Deadline(Phase),
    /// The catalogue's sources changed since the page was read: a handover.
    SourcesChanged,
    /// The catalogue refuses a profile read
    /// ([`catalogue::ProfileCatalogueUnavailable`]).
    Unavailable,
    /// Anything else, with its cause.
    Error(anyhow::Error),
}

impl SeekFailure {
    /// The failure behind `error`, by its type, never by its text.
    /// A deadline in the query phase is the read request's cut, counted
    /// ([`crate::db::read_scope`]): either the statement bound
    /// (`limit_statement_to`) cancelled the query, or the client-side
    /// deadline at the same instant fired first.
    fn of(error: anyhow::Error) -> Self {
        if let Some(SeekDeadline(phase)) = error.downcast_ref() {
            if *phase == Phase::Query {
                crate::db::read_scope::count_cut();
            }
            Self::Deadline(*phase)
        } else if error
            .downcast_ref::<sqlx::Error>()
            .is_some_and(crate::db::read_scope::observe)
        {
            // Only the exchange sets a statement timeout.
            Self::Deadline(Phase::Query)
        } else if error.is::<SourcesChanged>() {
            Self::SourcesChanged
        } else if error.is::<catalogue::ProfileCatalogueUnavailable>() {
            Self::Unavailable
        } else {
            Self::Error(error)
        }
    }

    fn reason(&self) -> &'static str {
        match self {
            Self::Deadline(Phase::ReaderWait) => "reader_wait",
            Self::Deadline(Phase::Pool) => "pool",
            Self::Deadline(Phase::Query) => "query",
            Self::SourcesChanged => "sources_changed",
            Self::Unavailable => "unavailable",
            Self::Error(_) => "error",
        }
    }

    /// Counts it. Only an unexpected error is logged as a warning: the
    /// others are what load and handovers do, and the counter carries them.
    fn record(&self, caller: Caller) {
        RANKED_PROFILE_SEEK_FAILURES
            .handle([caller.label(), self.reason()])
            .increment(1);
        match self {
            Self::Error(error) => tracing::warn!(
                caller = caller.label(),
                error = %format!("{error:#}"),
                "ranked creator profiles unavailable"
            ),
            other => tracing::debug!(
                caller = caller.label(),
                reason = other.reason(),
                "ranked creator profiles unavailable"
            ),
        }
    }
}

/// Where a seek's [`DIRECTORY_WAIT`] ran out. Each points to its own fix:
/// a reader of the feeds' own for the first, a larger pool for the second,
/// the query or its plan for the third.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Waiting for the node's single profile reader, behind other pages.
    ReaderWait,
    /// Waiting for a pool connection.
    Pool,
    /// The exchange: admission, the statement timeout, the query and its
    /// rollback.
    Query,
}

/// The seek ran out of its [`DIRECTORY_WAIT`] in its [`Phase`].
#[derive(Debug, thiserror::Error)]
#[error("profile seek deadline expired: {0:?}")]
struct SeekDeadline(Phase);

/// The catalogue's sources are no longer the page's.
#[derive(Debug, thiserror::Error)]
#[error("catalogue sources changed")]
struct SourcesChanged;

/// The inline profiles of `rows` ([`inline_profile`]), with their faces warmed.
fn profiles_of(
    state: &MarketplaceState,
    rows: &[RankedProfile],
) -> HashMap<String, CreatorProfile> {
    let mut profiles = HashMap::with_capacity(rows.len());
    let mut entities = Vec::new();
    for row in rows {
        let profile = inline_profile(
            &row.entity_id,
            &state.denylist,
            row.name.as_deref(),
            || {
                entities.push(row.entity_id.clone());
                face_url(state, &row.entity_id, row.face.as_deref())
            },
            row.claimed,
        );
        profiles.insert(row.address.clone(), profile);
    }
    state.warm_faces(entities);
    profiles
}

/// The profile of each of `addresses` (lowercase) the directory holds with an active profile,
/// after the content denylist. A creator with none is left out, so the card asks
/// `/lambdas/profiles` and shows a profile deployed since the directory was read; a denylisted
/// profile still answers empty.
pub fn creator_profiles(
    directory: &Value,
    addresses: &HashSet<String>,
    denylist: &Denylist,
) -> HashMap<String, CreatorProfile> {
    if addresses.is_empty() {
        return HashMap::new();
    }
    directory
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| {
            e.get("address")
                .and_then(Value::as_str)
                .is_some_and(|a| addresses.contains(a))
        })
        .filter_map(|e| CreatorEntry::deserialize(e).ok())
        .filter_map(|c| {
            let profile = inline_profile(
                c.entity_id.as_deref()?,
                denylist,
                c.name.as_deref(),
                || c.face,
                c.claimed,
            );
            Some((c.address, profile))
        })
        .collect()
}

/// A denied profile stays present with empty display fields. Resolve its face
/// only when it may be shown, including for rows reused from either cache.
fn inline_profile(
    entity: &str,
    denylist: &Denylist,
    name: Option<&str>,
    face: impl FnOnce() -> Option<String>,
    claimed: bool,
) -> CreatorProfile {
    if non_denylisted(entity, denylist) {
        CreatorProfile {
            name: name.unwrap_or_default().into(),
            face: face(),
            claimed,
        }
    } else {
        CreatorProfile {
            name: String::new(),
            face: None,
            claimed: false,
        }
    }
}

#[derive(sqlx::FromRow)]
struct RankedProfile {
    address: String,
    entity_id: String,
    name: Option<String>,
    face: Option<String>,
    claimed: bool,
}

pub(super) struct RankedProfilePage {
    rows: Vec<RankedProfile>,
    stamp: catalogue::Stamp,
}

pub(super) type RankedProfilePages =
    crate::shared::cache::TtlMap<(String, Vec<String>), Arc<RankedProfilePage>>;

/// Profiles for the addresses of a page: the creators ranking's, or the
/// creators of a feed's rows. The fresh directory when creator search filled
/// it; else one bounded seek of the page (`ranked_profiles.sql`, at most
/// [`DIRECTORY_WAIT`], one reader per node, a stalled connection discarded);
/// else the kept directory; else `None`, and the page answers without inline
/// profiles. Concurrent reads of the same source and page share the raw rows.
/// Apply the denylist on every response, even when the previous caller filled
/// the page. Each answer for a nonempty page counts once in
/// `catalyst_shop_ranked_profiles_total`, by `caller` and what answered, and a
/// seek that did not answer in `catalyst_shop_ranked_profile_seek_failures_total`.
pub(super) async fn ranked_profiles(
    state: &SharedState,
    caller: Caller,
    sources: &str,
    addresses: &[String],
) -> Option<HashMap<String, CreatorProfile>> {
    if addresses.is_empty() {
        return Some(HashMap::new());
    }
    let answered = |answer: &'static str| {
        RANKED_PROFILES
            .handle([caller.label(), answer])
            .increment(1);
    };
    let key = directory_key(sources);
    let from_directory = |directory: Arc<Value>| {
        let wanted = addresses.iter().cloned().collect();
        creator_profiles(&directory, &wanted, &state.denylist)
    };
    if let Some(directory) = state.readers.fresh(Ttl::M15, &key) {
        answered("directory");
        return Some(from_directory(directory));
    }
    match seek_ranked_page(state, sources, addresses).await {
        Ok(page) => {
            page.stamp.note(state);
            answered("seek");
            return Some(profiles_of(state, &page.rows));
        }
        Err(error) => SeekFailure::of(error).record(caller),
    }
    let kept = state
        .readers
        .kept_within(&key, DIRECTORY_STALE_FOR)
        .map(from_directory);
    answered(if kept.is_some() { "kept" } else { "none" });
    kept
}

async fn seek_ranked_page(
    state: &SharedState,
    sources: &str,
    addresses: &[String],
) -> anyhow::Result<Arc<RankedProfilePage>> {
    let deadline = tokio::time::Instant::now() + DIRECTORY_WAIT;
    let key = (sources.to_owned(), addresses.to_vec());
    let mut ready = state.readers.ranked_profile_ready.subscribe();
    let cached = || state.readers.ranked_profiles.get_fresh(&key);
    // Keep our place in the reader queue while other pages publish. If our
    // own page appears, use it immediately even while another reader runs.
    let wait_for_page = async {
        loop {
            if let Some(page) = cached() {
                return page;
            }
            ready.changed().await.expect("the state owns the sender");
        }
    };
    let reader = tokio::select! {
        biased;
        page = wait_for_page => return Ok(page),
        () = tokio::time::sleep_until(deadline) => {
            return Err(SeekDeadline(Phase::ReaderWait).into());
        }
        reader = Arc::clone(&state.readers.ranked_profile_reader).lock_owned() => reader,
    };
    if let Some(page) = cached() {
        return Ok(page);
    }
    let state = Arc::clone(state);
    // Whether the task holds its connection yet. The wait on the task below
    // can expire at the same instant as the task's own waits; it then counts
    // in the phase the task reached.
    let connected = Arc::new(AtomicBool::new(false));
    let in_query = Arc::clone(&connected);
    let task = crate::db::read_scope::spawn(async move {
        let _reader = reader;
        let mut connection = match tokio::time::timeout_at(deadline, state.pool.acquire()).await {
            Ok(Ok(connection)) => connection,
            Ok(Err(sqlx::Error::PoolTimedOut)) | Err(_) => {
                return Err(SeekDeadline(Phase::Pool).into());
            }
            Ok(Err(error)) => return Err(error.into()),
        };
        in_query.store(true, Ordering::Relaxed);
        let exchange = async {
            use sqlx::Connection;
            let mut tx = connection
                .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .await?;
            let (sources, stamp) = catalogue::profile_preflight(&state, &mut tx, deadline).await?;
            anyhow::ensure!(sources == key.0, SourcesChanged);
            catalogue::limit_statement_to(&mut tx, deadline).await?;
            let rows = sqlx::query_as(RANKED_PROFILES_SQL)
                .bind(&key.1)
                .fetch_all(&mut *tx)
                .await?;
            let page = Arc::new(RankedProfilePage { rows, stamp });
            tx.rollback().await?;
            anyhow::ensure!(
                tokio::time::Instant::now() < deadline,
                SeekDeadline(Phase::Query)
            );
            Ok::<_, anyhow::Error>(page)
        };
        let exchanged = tokio::time::timeout_at(deadline, exchange)
            .await
            .unwrap_or_else(|_| Err(SeekDeadline(Phase::Query).into()));
        let page = match exchanged {
            Ok(page) => page,
            Err(error) => {
                // A server-side timeout cannot end a stalled network reply.
                // Discard the socket and free its pool slot without awaiting cleanup.
                drop(connection.detach());
                return Err(error);
            }
        };
        state.readers.ranked_profiles.insert(key, Arc::clone(&page));
        state.readers.ranked_profile_ready.send_replace(());
        Ok::<_, anyhow::Error>(page)
    });
    match tokio::time::timeout_at(deadline, task).await {
        Ok(joined) => joined?,
        Err(_) => {
            let phase = if connected.load(Ordering::Relaxed) {
                Phase::Query
            } else {
                Phase::Pool
            };
            Err(SeekDeadline(phase).into())
        }
    }
}

/// A creator the dropdown can offer.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct CreatorSearchHit {
    pub address: String,
    pub name: String,
    pub face: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub items: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub collections: i64,
}

/// Every approved creator with its catalogue counts, active profile and
/// NAMEs. Each creator's two NAME probes (`claimed`, `names`) read
/// `nft_named_owner_idx`, the holder's NAMEs only, not every NFT it holds:
/// both repeat that index's `ens_subdomain IS NOT NULL`. `claimed` compares
/// the profile name as deployed, untrimmed, as `/lambdas/profiles` does.
///
/// `content.deployments.entity_metadata` is `json`, kept as text: each `->`
/// on it detoasts and parses the whole document again (a few KB per profile,
/// and some far larger). The lateral `p` takes the first avatar once per row,
/// and its `OFFSET 0` keeps the planner from pulling the subquery up, which
/// would inline `p.avatar` back into each of its three uses. The rows are the
/// ones the statement gave when each use read `entity_metadata` itself
/// (asserted against that statement in `directory_refresh_tests`, which also
/// pins the plan's one read per row).
const CREATOR_DIRECTORY_SQL: &str = "WITH creators AS ( \
       SELECT lower(creator) AS address, count(*)::int8 AS items, count(DISTINCT contract_address)::int8 AS collections \
       FROM shop.items WHERE search_is_collection_approved = true AND creator IS NOT NULL GROUP BY 1 \
     ) \
     SELECT c.address, c.items, c.collections, d.entity_id, \
            NULLIF(trim(p.avatar->>'name'), '') AS name, \
            p.avatar->'avatar'->'snapshots'->>'face256' AS face, \
            EXISTS (SELECT 1 FROM shop.nft n WHERE n.owner = c.address AND n.ens_subdomain IS NOT NULL \
                    AND n.ens_subdomain = p.avatar->>'name') AS claimed, \
            COALESCE((SELECT array_agg(n.ens_subdomain ORDER BY n.minted_block, n.ens_subdomain) FROM shop.nft n \
                      WHERE n.owner = c.address AND n.ens_subdomain IS NOT NULL), '{}') AS names \
     FROM creators c \
     LEFT JOIN content.active_pointers ap ON ap.pointer = c.address \
     LEFT JOIN content.deployments d ON d.entity_id = ap.entity_id \
     LEFT JOIN LATERAL (SELECT d.entity_metadata->'v'->'avatars'->0 AS avatar OFFSET 0) p ON true";

/// The creator's face: the CDN's or this node's `/profile-images` for the
/// active profile; one it never uploaded only where something derives it.
fn face_url(state: &MarketplaceState, entity_id: &str, face: Option<&str>) -> Option<String> {
    let face = match face.filter(|f| !f.is_empty()) {
        Some(face) => face,
        None if state.derives_faces() => "",
        None => return None,
    };
    let mut metadata = json!({ "avatars": [{ "avatar": { "snapshots": { "face256": face } } }] });
    super::profiles::rewrite_snapshot_urls(
        entity_id,
        &mut metadata,
        state.settings.profile_cdn_base_url.as_deref(),
        &state.settings.profile_images_public_url,
    );
    metadata["avatars"][0]["avatar"]["snapshots"]["face256"]
        .as_str()
        .map(str::to_string)
}

/// The cached directory ([`directory_value`]), after the content denylist.
pub async fn creator_directory(
    state: &SharedState,
    held: &mut Option<CatalogueRead>,
) -> Result<Option<Vec<CreatorEntry>>, ApiError> {
    let Some(value) = directory_value(state, held).await? else {
        return Ok(None);
    };
    let entries: Vec<CreatorEntry> = serde_json::from_value(Arc::unwrap_or_clone(value))
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(Some(
        entries
            .into_iter()
            .map(|c| c.without_denylisted_profile(&state.denylist))
            .collect(),
    ))
}

/// The creator directory's memo key prefix, under [`Ttl::M15`].
pub(crate) const CREATOR_DIRECTORY_KEY: &str = "search:creator-directory";

/// The directory's memo key for the catalogue `sources` it was read from
/// ([`CatalogueRead::sources`]). A display aggregate: within one source it
/// keeps its stated staleness ([`Ttl::M15`], kept up to
/// [`DIRECTORY_STALE_FOR`]); an ownership change, a hand-back included,
/// files it anew.
pub(crate) fn directory_key(sources: &str) -> String {
    format!("{CREATOR_DIRECTORY_KEY}:{sources}")
}

/// How long a directory key whose background refresh did not fill it waits
/// before another starts: a refresh that keeps failing does not run the
/// query again on every request for the rest of the hour.
const DIRECTORY_REFRESH_COOLDOWN: Duration = Duration::from_secs(60);

/// The route of a background directory refresh's read scope: its statements
/// are bounded by [`crate::db::read_scope::STATEMENT_BOUND`], as a read
/// route's are, and a cut counts under this route.
pub(crate) const DIRECTORY_REFRESH_ROUTE: &str = "creator-directory refresh";

/// The directory filed under the sources of the request's read:
/// - fresh ([`Ttl::M15`]): the memo answers;
/// - past that, but kept less than [`DIRECTORY_STALE_FOR`] ago: the kept
///   directory answers at once, the request keeps its read, and one
///   background refresh reads the directory anew ([`refresh_in_background`]);
/// - else this request reads it, as [`compute_directory`] says.
///
/// Each answer counts once in `catalyst_shop_creator_directory_total`.
async fn directory_value(
    state: &SharedState,
    held: &mut Option<CatalogueRead>,
) -> Result<Option<Arc<Value>>, ApiError> {
    let key = directory_key(&held.as_ref().expect("a request holds its read").sources());
    let answered = |answer: &'static str| CREATOR_DIRECTORY.handle([answer]).increment(1);
    if let Some(directory) = state.readers.fresh(Ttl::M15, &key) {
        answered("fresh");
        return Ok(Some(directory));
    }
    if let Some(directory) = state.readers.kept_within(&key, DIRECTORY_STALE_FOR) {
        refresh_in_background(state, &key);
        answered("kept");
        return Ok(Some(directory));
    }
    let directory = compute_directory(state, &key, held)
        .await
        .map_err(ApiError::Internal)?;
    if directory.is_some() {
        answered("computed");
    }
    Ok(directory)
}

/// Reads the directory under `key` through the memo, and keeps it. The memo
/// holds the read only in the caller that computes it: one that waits on
/// another's computation drops it first (`held` becomes `None`), and
/// receives that computation's failure. `Ok(None)`: that computation ended
/// with no outcome (its caller went away), and the caller opens a new read
/// and asks again.
async fn compute_directory(
    state: &MarketplaceState,
    key: &str,
    held: &mut Option<CatalogueRead>,
) -> Result<Option<Arc<Value>>, String> {
    memoized_holding(
        state,
        Ttl::M15,
        key.to_owned(),
        held,
        async |read: &mut CatalogueRead| {
            let rows = crate::db::read_scope::named(
                "search.creator_directory",
                sqlx::query(CREATOR_DIRECTORY_SQL).fetch_all(&mut *read.tx),
            )
            .await
            .map_err(|e| e.to_string())?;
            let entries: Vec<CreatorEntry> = rows
                .iter()
                .map(|r| {
                    let entity_id: Option<String> = r.get("entity_id");
                    let face: Option<String> = r.get("face");
                    let mut names: Vec<String> = r.get("names");
                    names.truncate(CREATOR_MAX_NAMES);
                    CreatorEntry {
                        address: r.get("address"),
                        name: r.get("name"),
                        face: entity_id
                            .as_deref()
                            .and_then(|id| face_url(state, id, face.as_deref())),
                        entity_id,
                        claimed: r.get("claimed"),
                        names,
                        items: r.get("items"),
                        collections: r.get("collections"),
                    }
                })
                .collect();
            state.warm_faces(
                rows.iter()
                    .filter_map(|r| r.get::<Option<String>, _>("entity_id")),
            );
            serde_json::to_value(entries).map_err(|e| e.to_string())
        },
    )
    .await
    .inspect(|directory| {
        if let Some(directory) = directory {
            state.readers.keep(key, Arc::clone(directory));
        }
    })
}

/// Starts one background refresh of the directory `key`, unless one runs or
/// the key cools down ([`DIRECTORY_REFRESH_COOLDOWN`]). The refresh outlives
/// the request and inherits nothing from it: it opens a catalogue read of its
/// own, holds it only for the fetch, and runs in a read scope of its own
/// ([`DIRECTORY_REFRESH_ROUTE`]) with no deadline, so each of its statements
/// gets the whole [`crate::db::read_scope::STATEMENT_BOUND`], however long
/// the pool or the gate took before it. The request id goes to its log lines
/// only.
fn refresh_in_background(state: &SharedState, key: &str) {
    if !state.readers.claim_refresh(key, DIRECTORY_REFRESH_COOLDOWN) {
        return;
    }
    let claim = RefreshClaim {
        state: Arc::clone(state),
        key: key.to_owned(),
        started: Instant::now(),
        outcome: None,
    };
    let request_id = crate::db::read_scope::current()
        .map(|scope| scope.request_id().to_owned())
        .unwrap_or_default();
    let scope = crate::db::read_scope::ReadScope::new(DIRECTORY_REFRESH_ROUTE, request_id, None);
    tokio::spawn(crate::db::read_scope::scope(scope, claim.run()));
}

/// How a background directory refresh ended: its
/// `catalyst_shop_creator_directory_refresh_seconds` `outcome`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshOutcome {
    /// It filled the key that started it.
    Filled,
    /// Its read reported other sources: it filed the directory under theirs.
    Elsewhere,
    /// The catalogue gate refused a source of its read.
    Refused,
    /// Its read could not be opened (a pool acquire, `BEGIN`, a failed or cut
    /// gate statement), its query failed, or the computation it waited on
    /// ended with no outcome.
    Failed,
    /// It ended with no outcome: it panicked, or its task was cancelled.
    Aborted,
}

impl RefreshOutcome {
    fn label(self) -> &'static str {
        match self {
            Self::Filled => "filled",
            Self::Elsewhere => "elsewhere",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::Aborted => "aborted",
        }
    }

    /// The outcome of a read the catalogue did not open: [`Self::Refused`]
    /// when its gate refused a source, [`Self::Failed`] when the read itself
    /// failed (`refused: None`). On a route those answer 503 and 500 today;
    /// the outcome follows the refusal, not the status a route makes of it.
    fn of_refusal(refusal: &catalogue::Refusal) -> Self {
        if refusal.refused.is_some() {
            Self::Refused
        } else {
            Self::Failed
        }
    }
}

/// A claimed background refresh of one directory key
/// ([`super::readers::Caches::claim_refresh`]). Dropping it ends the refresh
/// on every path, a panic or a cancelled task included: only
/// [`RefreshOutcome::Filled`] frees the key, any other outcome starts its
/// cooldown. Each refresh counts once, with its duration, by outcome.
struct RefreshClaim {
    state: SharedState,
    key: String,
    started: Instant,
    outcome: Option<RefreshOutcome>,
}

impl RefreshClaim {
    async fn run(mut self) {
        self.outcome = Some(self.refresh().await);
    }

    async fn refresh(&self) -> RefreshOutcome {
        let read = match catalogue::preflight_checked(
            &self.state,
            Purpose::Describe,
            &[Mirror::Items],
            None,
        )
        .await
        {
            Ok(read) => read,
            Err(refusal) => {
                let outcome = RefreshOutcome::of_refusal(&refusal);
                tracing::warn!(
                    key = %self.key,
                    outcome = outcome.label(),
                    refused = ?refusal.refused,
                    "creator directory refresh could not open its read"
                );
                return outcome;
            }
        };
        let key = directory_key(&read.sources());
        let mut held = Some(read);
        match compute_directory(&self.state, &key, &mut held).await {
            Ok(Some(_)) if key == self.key => RefreshOutcome::Filled,
            Ok(Some(_)) => RefreshOutcome::Elsewhere,
            Ok(None) => RefreshOutcome::Failed,
            Err(error) => {
                tracing::warn!(key = %self.key, %error, "creator directory refresh failed");
                RefreshOutcome::Failed
            }
        }
    }
}

impl Drop for RefreshClaim {
    fn drop(&mut self) {
        let outcome = self.outcome.unwrap_or(RefreshOutcome::Aborted);
        DIRECTORY_REFRESH_SECONDS
            .handle([outcome.label()])
            .record(self.started.elapsed().as_secs_f64());
        self.state
            .readers
            .end_refresh(&self.key, outcome == RefreshOutcome::Filled);
    }
}

/// Creators whose profile name or a NAME matches every term, best first:
/// the tier, then how much they have published (a tie goes to the one with
/// a shop to browse), then name and address so pages are stable.
pub fn rank_creators(
    directory: &[CreatorEntry],
    search: &str,
    first: usize,
) -> Vec<CreatorSearchHit> {
    let terms = query_terms(search);
    let query = forms(&terms.join(" "));
    let mut hits: Vec<(u8, &CreatorEntry)> = directory
        .iter()
        .filter_map(|c| {
            let tier = c
                .name
                .iter()
                .chain(c.names.iter())
                .filter_map(|n| name_tier(&forms(n), &query, &terms))
                .max()?;
            Some((tier, c))
        })
        .collect();
    hits.sort_by(|(ta, a), (tb, b)| {
        tb.cmp(ta)
            .then(b.items.cmp(&a.items))
            .then(b.collections.cmp(&a.collections))
            .then(a.display_name().cmp(&b.display_name()))
            .then(a.address.cmp(&b.address))
    });
    hits.into_iter()
        .take(first)
        .map(|(_, c)| CreatorSearchHit {
            address: c.address.clone(),
            name: c.display_name().unwrap_or_else(|| c.address.clone()),
            face: c.face.clone(),
            items: c.items,
            collections: c.collections,
        })
        .collect()
}

fn clamp(value: Option<f64>, default: i64, max: i64) -> usize {
    super::casts::page(
        value
            .filter(|v| v.is_finite())
            .map(super::casts::f64_to_i64)
            .unwrap_or(default)
            .clamp(1, max),
    )
}

/// `GET /v3/catalog/creators/search?search=&first=`: nothing typed is nobody
/// suggested, not an error.
pub async fn get_creator_search(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let p = Params::new(&pairs);
    let search = p.get_string("search", None).unwrap_or_default();
    let first = clamp(
        p.get_number("first", None),
        CREATOR_SEARCH_DEFAULT_LIMIT,
        CREATOR_SEARCH_MAX_LIMIT,
    );
    // The directory memo holds the read only in the request that computes
    // it; one that waits drops it first, and starts again if that failed.
    let directory = loop {
        let read =
            match catalogue::preflight(&state, Purpose::Describe, &[Mirror::Items], None).await {
                Ok(read) => read,
                Err(envelope) => return envelope,
            };
        let stamp = read.stamp();
        if query_terms(&search).is_empty() {
            stamp.note(&state);
            return (
                [(CACHE_CONTROL, SUGGEST_CACHE)],
                Json(json!({ "data": [] })),
            )
                .into_response();
        }
        match creator_directory(&state, &mut Some(read)).await {
            Ok(Some(directory)) => {
                stamp.note(&state);
                break directory;
            }
            Ok(None) => continue,
            Err(e) => return e.into_response(),
        }
    };
    (
        [(CACHE_CONTROL, SUGGEST_CACHE)],
        Json(json!({ "data": rank_creators(&directory, &search, first) })),
    )
        .into_response()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "market/"))]
pub struct SuggestedCollection {
    /// `ethereum` or `matic`: the sales tiebreak counts a collection's own
    /// network's sales, as the two networks' contracts can share an address.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub network: String,
    #[cfg_attr(feature = "ts", ts(rename = "contractAddress"))]
    pub contract_address: String,
    pub name: String,
    pub creator: String,
    #[cfg_attr(feature = "ts", ts(rename = "creatorName"))]
    pub creator_name: Option<String>,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub items: i64,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub sales: i64,
}

/// Approved collections with at least one approved item whose name holds
/// every term (the bounded ILIKE pre-filter), each with its name tier, not
/// yet ranked and with no sales ([`rank_collections`] adds them).
pub async fn collection_hits(
    conn: &mut sqlx::PgConnection,
    search: &str,
    directory: &[CreatorEntry],
) -> Result<Vec<(u8, SuggestedCollection)>, ApiError> {
    let terms = query_terms(search);
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let patterns: Vec<String> = terms
        .iter()
        .map(|t| format!("%{}%", escape_like(t)))
        .collect();
    let rows = sqlx::query(
        "SELECT c.network, c.contract_address, c.name, lower(c.creator) AS creator, count(*)::int8 AS items \
         FROM shop.collections c \
         JOIN shop.items i ON i.network = c.network AND i.contract_address = c.contract_address AND i.search_is_collection_approved = true \
         WHERE c.is_approved = true \
           AND (SELECT bool_and(regexp_replace(lower(c.name), '[^[:alnum:]]+', '', 'g') LIKE p OR lower(c.name) LIKE p) FROM unnest($1::text[]) AS p) \
         GROUP BY c.network, c.contract_address, c.name, c.creator",
    )
    .bind(&patterns)
    .fetch_all(&mut *conn)
    .await?;
    let query = forms(&terms.join(" "));
    let hits: Vec<(u8, SuggestedCollection)> = rows
        .iter()
        .filter_map(|r| {
            let name: String = r.get("name");
            let tier = name_tier(&forms(&name), &query, &terms)?;
            let contract: String = r.get("contract_address");
            let creator: String = r.get("creator");
            Some((
                tier,
                SuggestedCollection {
                    sales: 0,
                    creator_name: directory
                        .iter()
                        .find(|c| c.address == creator)
                        .and_then(CreatorEntry::display_name),
                    network: r.get("network"),
                    contract_address: contract,
                    name,
                    creator,
                    items: r.get("items"),
                },
            ))
        })
        .collect();
    Ok(hits)
}

/// The first `first` of `hits` with their `sales` in the window, ranked in
/// the name tiers, then by approved items, then by sales, then name and
/// address.
pub fn rank_collections(
    mut hits: Vec<(u8, SuggestedCollection)>,
    first: usize,
    sales: &HashMap<(String, String), i64>,
) -> Vec<SuggestedCollection> {
    for (_, hit) in &mut hits {
        let key = (hit.network.clone(), hit.contract_address.clone());
        hit.sales = sales.get(&key).copied().unwrap_or(0);
    }
    hits.sort_by(|(ta, a), (tb, b)| {
        tb.cmp(ta)
            .then(b.items.cmp(&a.items))
            .then(b.sales.cmp(&a.sales))
            .then(a.name.cmp(&b.name))
            .then(a.contract_address.cmp(&b.contract_address))
            .then(a.network.cmp(&b.network))
    });
    hits.into_iter().take(first).map(|(_, c)| c).collect()
}

/// Sales per collection, by network and contract, in the window, from the
/// sales signal on `read`;
/// an unavailable signal costs the tiebreak, not the answer. The window
/// starts at midnight UTC [`COLLECTION_SALES_WINDOW_DAYS`] ago, taken once
/// for the request ([`collection_sales_since`]).
async fn collection_sales(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
) -> HashMap<(String, String), i64> {
    let from = super::items::midnight_days_ago(COLLECTION_SALES_WINDOW_DAYS);
    collection_sales_since(state, read, from).await
}

/// [`collection_sales`] for the sales after `from` (unix seconds), read on
/// `read`'s own snapshot every time. Nothing is memoized, so the counts are
/// exactly what that snapshot's sales publications and catalogue hold: the
/// read of both networks' whole 90 days costs about 19 ms at the past
/// year's volume (about 40 ms in its busiest 90 days), and the suggest runs
/// it only when it shows a collection. The sales publications are checked
/// first, so a withdrawn or stale publication drops the tiebreak, and the
/// same `from` bounds the read. A dropped tiebreak is logged unless its
/// refusal was expected or already logged ([`dropped_tiebreak`]). It reads
/// under a savepoint, so a failed read leaves the snapshot usable.
pub(super) async fn collection_sales_since(
    state: &MarketplaceState,
    read: &mut CatalogueRead,
    from: i64,
) -> HashMap<(String, String), i64> {
    let mut out = HashMap::new();
    let mut savepoint = match sqlx::Connection::begin(&mut *read.tx).await {
        Ok(savepoint) => savepoint,
        Err(error) => {
            tracing::warn!(%error, "dropped the suggest's sales tiebreak: no savepoint");
            return out;
        }
    };
    let published = match super::trending_sales::published(state, &mut savepoint).await {
        Ok(published) => published,
        Err(refusal) => {
            let _ = savepoint.rollback().await;
            note_dropped_tiebreak("publications", refusal).await;
            return out;
        }
    };
    match published.sales_since(&mut savepoint, from).await {
        Ok(sales) => {
            for sale in sales {
                *out.entry((sale.network, sale.contract_address))
                    .or_default() += 1;
            }
            let _ = savepoint.commit().await;
        }
        Err(refusal) => {
            let _ = savepoint.rollback().await;
            note_dropped_tiebreak("sales", refusal).await;
        }
    }
    out
}

/// Logs a dropped suggest tiebreak at `stage`, unless [`dropped_tiebreak`]
/// finds the sales history merely unavailable.
async fn note_dropped_tiebreak(stage: &'static str, refusal: Response) {
    if let Some((status, source)) = dropped_tiebreak(refusal).await {
        tracing::warn!(
            stage,
            %status,
            source = source.as_deref().unwrap_or(""),
            "dropped the suggest's sales tiebreak"
        );
    }
}

/// The status and source of a refusal that dropped the suggest tiebreak and
/// deserves a log. `None` for the expected `503 sales-index` (a history
/// withdrawn, stale or not yet published, which the strict readers report)
/// and for a `500`, which was logged where it was built
/// (`readers::index_read_error`, `trending_sales`' publication error). A
/// statement timeout or any other refusal is `Some`.
pub(super) async fn dropped_tiebreak(
    refusal: Response,
) -> Option<(axum::http::StatusCode, Option<String>)> {
    let status = refusal.status();
    let source = axum::body::to_bytes(refusal.into_body(), 64 * 1024)
        .await
        .ok()
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
        .and_then(|body| body.get("source")?.as_str().map(str::to_string));
    let expected = status == axum::http::StatusCode::INTERNAL_SERVER_ERROR
        || (status == axum::http::StatusCode::SERVICE_UNAVAILABLE
            && source.as_deref() == Some(super::Source::SalesIndex.name()));
    (!expected).then_some((status, source))
}

/// [`collection_sales`] on a node without the mainnet sales index: from the
/// subgraph reader's sales, an external call made with no connection held;
/// an unreachable reader costs the tiebreak, not the answer.
async fn subgraph_collection_sales(state: &MarketplaceState) -> HashMap<(String, String), i64> {
    let mut out = HashMap::new();
    if let Ok(sales) =
        super::trending_sales::subgraph_sales(state, COLLECTION_SALES_WINDOW_DAYS).await
    {
        for sale in sales {
            if !sale.contract_address.is_empty() {
                *out.entry((sale.network, sale.contract_address))
                    .or_default() += 1;
            }
        }
    }
    out
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedCatalogItem {
    #[serde(flatten)]
    pub item: CreditCatalogItem,
    pub creator_name: Option<String>,
}

/// `GET /v3/catalog/suggest?search=&items=&collections=&creators=`: the
/// items the grid shows for the query (its first rows and its total, so "See
/// all (N)" is that number), the matching collections and creators, run in
/// parallel over one creator directory.
pub async fn get_search_suggest(
    State(state): State<SharedState>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let p = Params::new(&pairs);
    let search = p.get_string("search", None).unwrap_or_default();
    let items_first = clamp(
        p.get_number("items", None),
        SUGGEST_ITEMS_DEFAULT_LIMIT,
        SUGGEST_SECTION_MAX_LIMIT,
    );
    let collections_first = clamp(
        p.get_number("collections", None),
        COLLECTION_SUGGEST_DEFAULT_LIMIT,
        SUGGEST_SECTION_MAX_LIMIT,
    );
    let creators_first = clamp(
        p.get_number("creators", None),
        CREATOR_SEARCH_DEFAULT_LIMIT,
        SUGGEST_SECTION_MAX_LIMIT,
    );
    let empty = json!({ "items": { "data": [], "total": 0 }, "collections": { "data": [] }, "creators": { "data": [] } });
    if query_terms(&search).is_empty() {
        return ([(CACHE_CONTROL, SUGGEST_CACHE)], Json(empty)).into_response();
    }
    // Pool work first: the read below holds its connection.
    let rate = match items::mana_usd_rate(&state).await {
        Ok(rate) => rate,
        Err(envelope) => return envelope,
    };
    // Without the mainnet sales index the tiebreak is the subgraph reader's:
    // the gate first, on a short read, so a refusal answers without waiting
    // on the call, which runs with no connection held.
    let fetched = if super::trending_sales::native(&state) {
        None
    } else {
        if let Err(envelope) = items::priced_preflight(&state, None).await {
            return envelope;
        }
        Some(subgraph_collection_sales(&state).await)
    };
    // One snapshot answers the items and the collections (the items carry
    // prices); it is opened again, so its readiness is checked again. The
    // creator directory (a display aggregate of stated staleness, filed under
    // the sources that serve each network) holds the read only in the
    // request that computes it: a request that waited on another's opens a
    // new read from the same sources.
    let (directory, mut read) = loop {
        let read = match items::priced_preflight(&state, None).await {
            Ok(read) => read,
            Err(envelope) => return envelope,
        };
        let sources = read.sources();
        let mut held = Some(read);
        let directory = match creator_directory(&state, &mut held).await {
            Ok(Some(directory)) => directory,
            Ok(None) => continue,
            Err(e) => return e.into_response(),
        };
        let read = match held {
            Some(read) => read,
            None => match items::priced_preflight(&state, None).await {
                Ok(read) if read.sources() == sources => read,
                Ok(_) => continue,
                Err(envelope) => return envelope,
            },
        };
        break (directory, read);
    };
    read.note(&state);
    let item_pairs = vec![
        ("search".to_string(), search.clone()),
        ("first".to_string(), items_first.to_string()),
    ];
    let items_page = items::catalog_items_page(&state, &mut read, &item_pairs, rate).await;
    // On the native signal the sales are read only for collections the
    // answer shows, so a query that matches none reads no sales. The
    // subgraph's were fetched above, before the read opened.
    let collections = match collection_hits(&mut read.tx, &search, &directory).await {
        Ok(hits) if hits.is_empty() || collections_first == 0 => Ok(Vec::new()),
        Ok(hits) => {
            let sales = match fetched {
                Some(sales) => sales,
                None => collection_sales(&state, &mut read).await,
            };
            Ok(rank_collections(hits, collections_first, &sales))
        }
        Err(e) => Err(e),
    };
    let (item_rows, total) = match items_page {
        Ok(page) => page,
        Err(r) => return r,
    };
    let collections = match collections {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let names: HashMap<&str, Option<String>> = directory
        .iter()
        .map(|c| (c.address.as_str(), c.display_name()))
        .collect();
    let items: Vec<SuggestedCatalogItem> = item_rows
        .into_iter()
        .map(|item| {
            let creator_name = names
                .get(item.item.creator.to_lowercase().as_str())
                .cloned()
                .flatten();
            SuggestedCatalogItem { item, creator_name }
        })
        .collect();
    let body = json!({
        "items": { "data": items, "total": total },
        "collections": { "data": collections },
        "creators": { "data": rank_creators(&directory, &search, creators_first) },
    });
    ([(CACHE_CONTROL, SUGGEST_CACHE)], Json(body)).into_response()
}

#[cfg(test)]
mod directory_refresh_tests;
#[cfg(test)]
mod directory_tests;
#[cfg(test)]
mod ranked_profile_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn creator(address: &str, name: Option<&str>, names: &[&str], items: i64) -> CreatorEntry {
        CreatorEntry {
            address: address.into(),
            entity_id: None,
            name: name.map(str::to_string),
            face: None,
            claimed: false,
            names: names.iter().map(|n| n.to_string()).collect(),
            items,
            collections: 1,
        }
    }

    #[test]
    fn a_feed_takes_the_profiles_of_its_creators_only() {
        let mut quack = creator("0xaa", Some("Quack"), &["quack"], 3);
        quack.entity_id = Some("bafyquack".into());
        quack.face = Some("https://cdn.example/entities/bafy/face.png".into());
        quack.claimed = true;
        let mut unnamed = creator("0xee", None, &[], 1);
        unnamed.entity_id = Some("bafyunnamed".into());
        let directory = serde_json::to_value(vec![
            quack,
            creator("0xbb", None, &[], 1),
            creator("0xdd", Some("Dee"), &[], 1),
            unnamed,
        ])
        .unwrap();
        let wanted: HashSet<String> = ["0xaa", "0xbb", "0xcc", "0xee"].map(String::from).into();
        let profiles = creator_profiles(&directory, &wanted, &Denylist::default());
        assert_eq!(profiles.len(), 2, "{profiles:?}");
        assert_eq!(
            profiles["0xaa"],
            CreatorProfile {
                name: "Quack".into(),
                face: Some("https://cdn.example/entities/bafy/face.png".into()),
                claimed: true
            }
        );
        assert!(
            !profiles.contains_key("0xbb"),
            "a creator with no profile carries none, so the card asks for it"
        );
        assert_eq!(
            profiles["0xee"],
            CreatorProfile {
                name: String::new(),
                face: None,
                claimed: false
            },
            "a profile with no name is still a profile"
        );
    }

    #[test]
    fn the_query_is_normalized_term_by_term() {
        assert_eq!(query_terms("Atari x RTFKT"), vec!["atari", "rtfkt"]);
        assert_eq!(
            query_terms("x"),
            vec!["x"],
            "a stopword alone is still a query"
        );
        assert_eq!(
            query_terms("T-Shirt t-shirt  o'brien"),
            vec!["tshirt", "obrien"]
        );
        assert_eq!(query_terms("a b c d e f g h").len(), MAX_TERMS);
        assert!(query_terms(" -- ").is_empty());
    }

    #[test]
    fn a_name_is_ranked_exact_then_prefix_then_partial() {
        let terms = query_terms("hat");
        let q = forms(&terms.join(" "));
        assert_eq!(name_tier(&forms("HAT"), &q, &terms), Some(2));
        assert_eq!(name_tier(&forms("Hat Pirate"), &q, &terms), Some(1));
        assert_eq!(
            name_tier(&forms("Hatch"), &q, &terms),
            Some(1),
            "a dropdown answers while the name is being typed"
        );
        assert_eq!(name_tier(&forms("Pirate Hat"), &q, &terms), Some(0));
        assert_eq!(name_tier(&forms("Treasure"), &q, &terms), None);
        let terms = query_terms("pirate hat");
        let q = forms(&terms.join(" "));
        assert_eq!(
            name_tier(&forms("Hat, Pirate"), &q, &terms),
            Some(2),
            "its words in any order"
        );
        assert_eq!(
            name_tier(&forms("Pirate Captain"), &q, &terms),
            None,
            "every term must match"
        );
        let terms = query_terms("star ducks");
        assert_eq!(
            name_tier(&forms("STARDUCKS"), &forms(&terms.join(" ")), &terms),
            Some(2),
            "a NAME is the words run together"
        );
    }

    #[test]
    fn creators_match_by_profile_name_or_name_and_rank_by_tier_then_catalogue() {
        let directory = vec![
            creator("0x01", Some("Duck Maker"), &[], 50),
            creator("0x02", None, &["starducks"], 5),
            creator("0x03", Some("Ducks"), &["quack"], 1),
            creator("0x04", Some("Other"), &["duckling"], 80),
            creator("0x05", Some("Nobody"), &[], 99),
        ];
        let hits = rank_creators(&directory, "ducks", 10);
        let order: Vec<&str> = hits.iter().map(|h| h.address.as_str()).collect();
        assert_eq!(
            order,
            vec!["0x03", "0x02"],
            "exact over partial; 'Duck Maker' and 'duckling' lack the term: {hits:?}"
        );
        assert_eq!(hits[1].name, "starducks", "no profile name: the first NAME");
        let hits = rank_creators(&directory, "duck", 10);
        assert_eq!(
            hits.iter().map(|h| h.address.as_str()).collect::<Vec<_>>(),
            vec!["0x04", "0x01", "0x03", "0x02"],
            "{hits:?}"
        );
        assert_eq!(rank_creators(&directory, "duck", 2).len(), 2);
    }

    #[tokio::test]
    async fn an_empty_query_suggests_nothing_without_a_lookup() {
        use tower::ServiceExt;
        let state = crate::market::tests::support::state_without_db_settings(
            crate::market::Settings::for_tests(),
        );
        let app = crate::market::market_router(state);
        let req = axum::http::Request::builder()
            .uri("/v3/catalog/suggest?search=%20--%20")
            .body(axum::body::Body::empty())
            .unwrap();
        let res = app.oneshot(req).await.unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        assert_eq!(res.headers()[CACHE_CONTROL], SUGGEST_CACHE);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(res.into_body(), 1 << 16)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            body,
            json!({ "items": { "data": [], "total": 0 }, "collections": { "data": [] }, "creators": { "data": [] } })
        );
    }

    #[tokio::test]
    async fn the_directory_reads_the_active_profile_and_the_catalogue_counts() {
        use crate::market::tests::support::state_with_db;
        let Some(state) = state_with_db(crate::market::Settings::for_tests()).await else {
            return;
        };
        let pool = state.pool.clone();
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let creator = format!("0x{tag}00000000");
        let contract = format!("0x{tag}eeeeeeee");
        let entity = format!("bafy{tag}");
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, \
                name, category, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ('matic', $1, 0, 137, 'wearable_v2', $3, $2, 'common', 0, 10, 10, 0, 'Quackers Hat', 'hat', true, 1, 1, 1, timezone('UTC', now()))",
        )
        .bind(&contract)
        .bind(&creator)
        .bind(format!("urn:decentraland:matic:collections-v2:{contract}:0"))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ($1, 'v3', 'profile', $2, $3::json, now(), ARRAY[$1], now(), '[]'::json)",
        )
        .bind(&creator)
        .bind(&entity)
        .bind(json!({ "v": { "avatars": [{ "name": "Quackmaster", "avatar": { "snapshots": { "face256": "bafyface" } } }] } }).to_string())
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO content.active_pointers (pointer, entity_id, entity_type) VALUES ($1, $2, 'profile')").bind(&creator).bind(&entity).execute(&pool).await.unwrap();
        let names = format!("0x{tag}dddddddd");
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, ens_subdomain, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
             VALUES ('ethereum', $1, 1, $2, 'Quackmaster', 1, 1, 1, 0, 1)",
        )
        .bind(&names)
        .bind(&creator)
        .execute(&pool)
        .await
        .unwrap();
        let directory = creator_directory(
            &state,
            &mut Some(crate::market::catalogue::begin_unchecked(&state).await),
        )
        .await
        .unwrap()
        .expect("this request computed the directory");
        let entry = directory
            .iter()
            .find(|c| c.address == creator)
            .expect("the creator is in the directory");
        assert_eq!(
            (
                entry.name.as_deref(),
                entry.items,
                entry.collections,
                entry.claimed
            ),
            (Some("Quackmaster"), 1, 1, true)
        );
        let snapshot = serde_json::to_value(&directory).unwrap();
        let wanted = HashSet::from([creator.clone()]);
        let profiles = creator_profiles(&snapshot, &wanted, &state.denylist);
        assert_eq!(profiles[&creator].name, "Quackmaster");
        assert!(profiles[&creator].claimed);
        assert!(
            entry
                .face
                .as_deref()
                .is_some_and(|f| f.ends_with(&format!("profile-images/entities/{entity}/face.png"))),
            "{entry:?}"
        );
        let page_addresses = [creator.clone(), contract.clone()];
        let page = sqlx::query(RANKED_PROFILES_SQL)
            .bind(&page_addresses[..])
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].get::<String, _>("address"), entry.address);
        assert_eq!(page[0].get::<Option<String>, _>("name"), entry.name);
        assert_eq!(page[0].get::<bool, _>("claimed"), entry.claimed);
        assert_eq!(page[0].get::<String, _>("entity_id"), entity);
        assert_eq!(face_url(&state, &entity, page[0].get("face")), entry.face);
        let hits = rank_creators(&directory, "quackmas", 4);
        assert_eq!(
            hits.first().map(|h| h.address.as_str()),
            Some(creator.as_str())
        );
        // A denylisted profile entity leaves the cached directory's reads at
        // once, as /lambdas/profiles leaves it out; the NAMEs stay.
        let listed = "https://registry.example/denylist";
        state.denylist.set_remote(listed, [entity.clone()]);
        let directory = creator_directory(
            &state,
            &mut Some(crate::market::catalogue::begin_unchecked(&state).await),
        )
        .await
        .unwrap()
        .expect("this request computed the directory");
        let entry = directory.iter().find(|c| c.address == creator).unwrap();
        assert_eq!(
            (entry.name.as_deref(), entry.face.as_deref(), entry.claimed),
            (None, None, false)
        );
        assert_eq!(entry.display_name().as_deref(), Some("Quackmaster"));
        let profiles = creator_profiles(&snapshot, &wanted, &state.denylist);
        assert_eq!(
            profiles[&creator],
            CreatorProfile {
                name: String::new(),
                face: None,
                claimed: false
            }
        );
        sqlx::query(
            "UPDATE shop.items SET search_is_collection_approved=false WHERE lower(creator)=$1",
        )
        .bind(&creator)
        .execute(&pool)
        .await
        .unwrap();
        let withdrawn = sqlx::query(RANKED_PROFILES_SQL)
            .bind(std::slice::from_ref(&creator))
            .fetch_all(&pool)
            .await
            .unwrap();
        assert!(
            withdrawn.is_empty(),
            "a withdrawn creator has no directory profile"
        );
        state.denylist.set_remote(listed, Vec::<String>::new());
        sqlx::query("DELETE FROM shop.nft WHERE contract_address = $1")
            .bind(&names)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM content.active_pointers WHERE pointer = $1")
            .bind(&creator)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM content.deployments WHERE entity_id = $1")
            .bind(&entity)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM shop.items WHERE contract_address = $1")
            .bind(&contract)
            .execute(&pool)
            .await
            .unwrap();
    }
}
