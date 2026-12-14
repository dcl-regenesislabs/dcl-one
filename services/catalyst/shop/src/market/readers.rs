//! The reader kind of the stage-5 sources: one bounded subgraph call
//! (`first` capped, `skip` capped at the graph's own 5,000) memoized under
//! the route's freshness budget. A page past the graph's skip window is read
//! by keyset: after the first 6,000 rows (`skip` 0..=5,000 in pages of
//! 1,000), each further page asks for the rows at or past the last sort value
//! (`<field>_lte` descending, `_gte` ascending) and skips the ties already
//! read (the graph orders ties by id), up to [`DEEP_WINDOW`] rows. There is
//! no table; a reader whose subgraph is not configured answers the
//! unavailable envelope through [`require_collections`] /
//! [`require_marketplace`], never an empty page.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::shared::cache::TtlMap;

use super::graph::{self, Network};
use super::{MarketplaceState, Source, unavailable};

/// An error answer a memoized read hands to every request that waited on it
/// ([`TtlMap::get_or_fetch_shared`]), each request answering its own copy:
/// the leader's status, version, headers and extensions, and its body's
/// bytes, so the copies and the leader's own answer are what the leader's
/// answer was. A body that is not read whole, past [`SHARED_BODY_MAX`]
/// (error envelopes are small) or cut off by its stream, is not shared: the
/// answer is the plain 500.
#[derive(Clone, Debug)]
struct SharedResponse {
    parts: axum::http::response::Parts,
    body: bytes::Bytes,
}

/// The largest error body a [`SharedResponse`] keeps.
pub(crate) const SHARED_BODY_MAX: usize = 64 * 1024;

impl SharedResponse {
    async fn read(response: Response) -> Self {
        let (parts, body) = response.into_parts();
        match axum::body::to_bytes(body, SHARED_BODY_MAX).await {
            Ok(body) => Self { parts, body },
            Err(error) => {
                let error = error.into_inner();
                if error.is::<http_body_util::LengthLimitError>() {
                    tracing::error!(%error, status = %parts.status, "an error answer too large to share");
                } else {
                    tracing::error!(%error, status = %parts.status, "an error answer whose body could not be read");
                }
                Box::pin(Self::read(super::internal_server_error())).await
            }
        }
    }

    /// `result`'s error as a [`SharedResponse`].
    async fn of<T>(result: Result<T, Response>) -> Result<T, Self> {
        match result {
            Ok(value) => Ok(value),
            Err(response) => Err(Self::read(response).await),
        }
    }
}

impl IntoResponse for SharedResponse {
    fn into_response(self) -> Response {
        Response::from_parts(self.parts, axum::body::Body::from(self.body))
    }
}

/// Index snapshot SQL errors use the statement-bound 503 (counted as the
/// read request's cut) or a sanitized 500.
pub(super) fn index_read_error(e: impl Into<std::sync::Arc<sqlx::Error>>) -> Response {
    let e = e.into();
    if crate::db::read_scope::observe(&e) {
        super::nft_reads::timed_out()
    } else {
        super::wire::ApiError::from(e).into_response()
    }
}

/// Adapt an indexed query that also returns marketplace parameter or internal errors.
pub(super) fn index_api_error(error: super::wire::ApiError) -> Response {
    match error {
        super::wire::ApiError::Database(e) => index_read_error(e),
        e => e.into_response(),
    }
}

pub(super) fn index_source_error(e: super::owned_items::ReadError) -> Response {
    match e {
        super::owned_items::ReadError::Db(e) => index_read_error(e),
        super::owned_items::ReadError::NotReady(source, why) => unavailable(source, &why),
    }
}

/// Require the LAND publication for the served registries on the book's snapshot.
pub(super) async fn require_land_on(
    conn: &mut sqlx::PgConnection,
    state: &MarketplaceState,
    chain_id: i64,
) -> Result<crate::land_authz::indexer::Cursor, Response> {
    let unavailable = super::nft_reads::land_unavailable;
    let served = super::nft_index::deployments::Deployments::for_chain(
        super::chain_walk::ChainNet::Ethereum,
        chain_id,
    )
    .and_then(|deployments| deployments.land);
    let land = state
        .land_network()
        .filter(|land| Some(*land) == served)
        .ok_or_else(unavailable)?;
    let observed = crate::land_authz::indexer::cursor_observed(conn, land.network)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "cannot read the land-authz index for the marketplace book");
            unavailable()
        })?;
    observed
        .filter(|observed| {
            crate::land_authz::indexer::observation_ready(
                observed,
                land.land_registry,
                land.estate_registry,
            )
        })
        .map(|observed| observed.cursor)
        .ok_or_else(unavailable)
}

/// The freshness budgets the route table names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ttl {
    S30,
    S60,
    M5,
    M10,
    M15,
}

impl Ttl {
    pub fn duration(self) -> Duration {
        match self {
            Ttl::S30 => Duration::from_secs(30),
            Ttl::S60 => Duration::from_secs(60),
            Ttl::M5 => Duration::from_secs(300),
            Ttl::M10 => Duration::from_secs(600),
            Ttl::M15 => Duration::from_secs(900),
        }
    }
}

const MAX_ENTRIES: usize = 4_096;

pub struct Caches {
    s30: TtlMap<String, Arc<Value>>,
    s60: TtlMap<String, Arc<Value>>,
    m5: TtlMap<String, Arc<Value>>,
    m10: TtlMap<String, Arc<Value>>,
    m15: TtlMap<String, Arc<Value>>,
    /// Briefly shares a completed ranked profile page with overlapping callers.
    pub(super) ranked_profiles: super::search::RankedProfilePages,
    /// At most one ranked profile SQL read per node, including distinct pages.
    pub(super) ranked_profile_reader: Arc<tokio::sync::Mutex<()>>,
    /// Wake queued callers when their ranked page may now be in the memo.
    pub(super) ranked_profile_ready: tokio::sync::watch::Sender<()>,
    /// The last good answer of the keys served while they refresh ([`Caches::keep`]), apart from
    /// the bounded maps, whose eviction would drop an expired one first.
    kept: parking_lot::Mutex<HashMap<String, Kept>>,
    /// The background refreshes of kept keys ([`Caches::claim_refresh`]): running, or cooling
    /// down after one that did not fill its key.
    refreshes: parking_lot::Mutex<HashMap<String, Refresh>>,
}

/// A key's background refresh.
enum Refresh {
    /// One runs; no other starts.
    Running,
    /// The last one ended without filling the key (failed, refused, filed under another key, or
    /// panicked or cancelled): none starts until the cooldown has passed since it ended, plus the
    /// age a test adds ([`Caches::age_refresh_cooldown`]).
    Cooling { ended: Instant, aged: Duration },
}

/// Where a key's background refresh stands ([`Caches::refresh_state`]).
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshState {
    Running,
    Cooling,
}

/// A kept answer: when it was read, plus the age a test adds to it ([`Caches::backdate_kept`]),
/// which never moves an `Instant` back past the clock's start.
struct Kept {
    at: Instant,
    aged: Duration,
    value: Arc<Value>,
}

impl Kept {
    fn age(&self) -> Duration {
        self.at.elapsed() + self.aged
    }
}

impl Default for Caches {
    fn default() -> Self {
        Self {
            s30: TtlMap::bounded(Ttl::S30.duration(), MAX_ENTRIES),
            s60: TtlMap::bounded(Ttl::S60.duration(), MAX_ENTRIES),
            m5: TtlMap::bounded(Ttl::M5.duration(), MAX_ENTRIES),
            m10: TtlMap::bounded(Ttl::M10.duration(), MAX_ENTRIES),
            m15: TtlMap::bounded(Ttl::M15.duration(), MAX_ENTRIES),
            ranked_profile_reader: Arc::default(),
            ranked_profile_ready: tokio::sync::watch::Sender::new(()),
            ranked_profiles: TtlMap::bounded(Duration::from_secs(2), 64),
            kept: parking_lot::Mutex::default(),
            refreshes: parking_lot::Mutex::default(),
        }
    }
}

impl Caches {
    fn map(&self, ttl: Ttl) -> &TtlMap<String, Arc<Value>> {
        match ttl {
            Ttl::S30 => &self.s30,
            Ttl::S60 => &self.s60,
            Ttl::M5 => &self.m5,
            Ttl::M10 => &self.m10,
            Ttl::M15 => &self.m15,
        }
    }

    /// `key`'s answer under `ttl` while it is fresh.
    pub fn fresh(&self, ttl: Ttl, key: &str) -> Option<Arc<Value>> {
        self.map(ttl).get_fresh(&key.to_string())
    }

    /// Keeps `value` as `key`'s last good answer, for [`Caches::kept_within`], aged from the read
    /// that produced it: keeping the very answer already kept (a cache hit handing it out again)
    /// leaves its age alone, and only a new answer starts it over.
    pub fn keep(&self, key: &str, value: Arc<Value>) {
        let mut kept = self.kept.lock();
        if kept
            .get(key)
            .is_some_and(|held| Arc::ptr_eq(&held.value, &value))
        {
            return;
        }
        let fresh = Kept {
            at: Instant::now(),
            aged: Duration::ZERO,
            value,
        };
        kept.insert(key.to_string(), fresh);
    }

    /// Ages `key`'s kept answer by `by`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn backdate_kept(&self, key: &str, by: Duration) {
        if let Some(held) = self.kept.lock().get_mut(key) {
            held.aged += by;
        }
    }

    /// `key`'s last good answer while it was kept less than `max_age` ago.
    pub fn kept_within(&self, key: &str, max_age: Duration) -> Option<Arc<Value>> {
        self.kept
            .lock()
            .get(key)
            .filter(|held| held.age() < max_age)
            .map(|held| Arc::clone(&held.value))
    }

    /// Claims `key`'s background refresh: `false` while one runs, or while `cooldown` has not
    /// passed since one ended without filling the key. The claimer runs the refresh and ends it
    /// with [`Caches::end_refresh`] on every outcome.
    pub fn claim_refresh(&self, key: &str, cooldown: Duration) -> bool {
        let mut refreshes = self.refreshes.lock();
        let free = match refreshes.get(key) {
            None => true,
            Some(Refresh::Running) => false,
            Some(Refresh::Cooling { ended, aged }) => ended.elapsed() + *aged >= cooldown,
        };
        if free {
            refreshes.insert(key.to_string(), Refresh::Running);
        }
        free
    }

    /// Ends `key`'s background refresh: one that `filled` the key frees it, any other starts its
    /// cooldown.
    pub fn end_refresh(&self, key: &str, filled: bool) {
        let mut refreshes = self.refreshes.lock();
        if filled {
            refreshes.remove(key);
        } else {
            let cooling = Refresh::Cooling {
                ended: Instant::now(),
                aged: Duration::ZERO,
            };
            refreshes.insert(key.to_string(), cooling);
        }
    }

    /// Where `key`'s background refresh stands: `None` when none runs or cools down.
    #[cfg(any(test, feature = "test-support"))]
    pub fn refresh_state(&self, key: &str) -> Option<RefreshState> {
        self.refreshes.lock().get(key).map(|r| match r {
            Refresh::Running => RefreshState::Running,
            Refresh::Cooling { .. } => RefreshState::Cooling,
        })
    }

    /// Ages `key`'s refresh cooldown by `by`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn age_refresh_cooldown(&self, key: &str, by: Duration) {
        if let Some(Refresh::Cooling { aged, .. }) = self.refreshes.lock().get_mut(key) {
            *aged += by;
        }
    }

    /// Drops `key`'s answer under `ttl`, as an eviction would, without moving the clock (a
    /// backdate of minutes can pass the clock's start on a host just booted).
    #[cfg(any(test, feature = "test-support"))]
    pub fn forget(&self, ttl: Ttl, key: &str) {
        self.map(ttl).remove(&key.to_string());
    }

    /// Whether `key` holds a fresh answer under `ttl`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn holds(&self, ttl: Ttl, key: &str) -> bool {
        self.map(ttl).get_fresh(&key.to_string()).is_some()
    }

    /// Drops every answer under `ttl`, as their expiry would.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forget_all(&self, ttl: Ttl) {
        self.map(ttl).clear();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear(&self) {
        for m in [&self.s30, &self.s60, &self.m5, &self.m10, &self.m15] {
            m.clear();
        }
        self.ranked_profiles.clear();
        self.kept.lock().clear();
        self.refreshes.lock().clear();
    }
}

/// The graph's own `skip` ceiling; a page past it is read by keyset.
pub const GRAPH_MAX_SKIP: i64 = 5_000;
/// The deepest row a reader page reaches (`first + skip`): 25 pages of
/// 1,000 per network, one upstream round trip each, memoized like any page.
pub const DEEP_WINDOW: i64 = 25_000;
/// The list routes' page cap on a reader.
pub const READER_MAX_FIRST: i64 = 100;

/// Memoized under `ttl` by `key` (the route and its normalized query), one
/// upstream call per key per budget; concurrent misses wait for the leader.
pub async fn cached<F, Fut>(
    state: &MarketplaceState,
    ttl: Ttl,
    key: String,
    fetch: F,
) -> Result<Arc<Value>, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    memoized(state, ttl, key, fetch).await
}

/// [`cached`] for a fetch whose failure is the route's own answer. A failure
/// is not kept: the requests that waited on the fetch receive it
/// ([`TtlMap::get_or_fetch_shared`]), and a later request fetches anew. A
/// fetch whose error is a `Response` goes through [`memoized_response`].
pub async fn memoized<F, Fut, E>(
    state: &MarketplaceState,
    ttl: Ttl,
    key: String,
    fetch: F,
) -> Result<Arc<Value>, E>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Value, E>>,
    E: Clone + Send + Sync + 'static,
{
    state
        .readers
        .map(ttl)
        .get_or_fetch_shared(key, || async { fetch().await.map(Arc::new) })
        .await
}

/// [`memoized`] for a fetch that reads through what the caller holds (its
/// catalogue read), which only the fetching request keeps
/// ([`TtlMap::get_or_fetch_holding_shared`]): a request that waits on
/// another's fetch drops it first, and receives that fetch's failure.
/// `Ok(None)`: the fetch it waited on ended with no outcome (its request
/// went away), and the caller, its read gone, opens a new one and asks again.
pub async fn memoized_holding<G, F, E>(
    state: &MarketplaceState,
    ttl: Ttl,
    key: String,
    held: &mut Option<G>,
    fetch: F,
) -> Result<Option<Arc<Value>>, E>
where
    F: AsyncFnOnce(&mut G) -> Result<Value, E>,
    E: Clone + Send + Sync + 'static,
{
    state
        .readers
        .map(ttl)
        .get_or_fetch_holding_shared(key, held, async move |g: &mut G| {
            fetch(g).await.map(Arc::new)
        })
        .await
}

/// [`TtlMap::get_or_fetch_shared`] for a fetch whose error is an answer: the
/// requests that waited on a failed fetch answer copies of its error answer
/// ([`SharedResponse`]), as its leader does.
pub(crate) async fn shared_response<K, V, F, Fut>(
    map: &TtlMap<K, V>,
    key: K,
    fetch: F,
) -> Result<V, Response>
where
    K: Eq + std::hash::Hash + Clone + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<V, Response>>,
{
    map.get_or_fetch_shared(key, || async { SharedResponse::of(fetch().await).await })
        .await
        .map_err(IntoResponse::into_response)
}

/// [`shared_response`] for a fetch that reads through what the caller holds
/// ([`TtlMap::get_or_fetch_holding_shared`]).
pub(crate) async fn shared_response_holding<K, V, G, F>(
    map: &TtlMap<K, V>,
    key: K,
    held: &mut Option<G>,
    fetch: F,
) -> Result<Option<V>, Response>
where
    K: Eq + std::hash::Hash + Clone + Send + Sync + 'static,
    V: Clone + Send + Sync + 'static,
    F: AsyncFnOnce(&mut G) -> Result<V, Response>,
{
    map.get_or_fetch_holding_shared(key, held, async move |g: &mut G| {
        SharedResponse::of(fetch(g).await).await
    })
    .await
    .map_err(IntoResponse::into_response)
}

/// [`memoized`] for a fetch whose error is an answer ([`shared_response`]).
pub(crate) async fn memoized_response<F, Fut>(
    state: &MarketplaceState,
    ttl: Ttl,
    key: String,
    fetch: F,
) -> Result<Arc<Value>, Response>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Value, Response>>,
{
    shared_response(state.readers.map(ttl), key, || async {
        fetch().await.map(Arc::new)
    })
    .await
}

/// [`memoized_holding`] for a fetch whose error is an answer
/// ([`shared_response_holding`]).
pub(crate) async fn memoized_holding_response<G, F>(
    state: &MarketplaceState,
    ttl: Ttl,
    key: String,
    held: &mut Option<G>,
    fetch: F,
) -> Result<Option<Arc<Value>>, Response>
where
    F: AsyncFnOnce(&mut G) -> Result<Value, Response>,
{
    shared_response_holding(state.readers.map(ttl), key, held, async move |g: &mut G| {
        fetch(g).await.map(Arc::new)
    })
    .await
}

/// The collections subgraph of `network`, or the envelope naming its variable.
pub fn require_collections(state: &MarketplaceState, network: Network) -> Result<&str, Response> {
    network.url(&state.index).ok_or_else(|| {
        unavailable(
            Source::CollectionsSubgraph(network),
            &format!(
                "the {} collections subgraph reader is not configured on this node",
                network.db_name()
            ),
        )
    })
}

/// Both collections subgraphs, for a route without a network filter: it
/// answers for the whole marketplace, so one missing subgraph is the
/// envelope naming its variable (matic first, the L2 holds the catalogue),
/// never a page that silently omits a network (an eth-only node once
/// presented empty wardrobes and a near-empty marketplace as complete).
pub fn require_both_collections(
    state: &MarketplaceState,
) -> Result<Vec<(Network, &str)>, Response> {
    for network in [Network::Matic, Network::Ethereum] {
        if network.url(&state.index).is_none() {
            return Err(unavailable(
                Source::CollectionsSubgraph(network),
                &format!(
                    "the {} collections subgraph reader is not configured on this node, and a route without a network filter answers for both networks",
                    network.db_name()
                ),
            ));
        }
    }
    Ok([Network::Ethereum, Network::Matic]
        .into_iter()
        .filter_map(|n| n.url(&state.index).map(|u| (n, u)))
        .collect())
}

/// The readers a request needs: the named network's, or both.
pub fn require_networks(
    state: &MarketplaceState,
    network: Option<Network>,
) -> Result<Vec<(Network, &str)>, Response> {
    match network {
        Some(n) => Ok(vec![(n, require_collections(state, n)?)]),
        None => require_both_collections(state),
    }
}

pub fn require_marketplace(state: &MarketplaceState) -> Result<&str, Response> {
    state
        .settings
        .marketplace_subgraph_url
        .as_deref()
        .ok_or_else(|| unavailable(Source::MarketplaceSubgraph, "the marketplace subgraph reader (LAND, estates, names) is not configured on this node"))
}

/// A reader that failed upstream: the lambdas' 503, never a 200 with nothing in it.
pub fn upstream_failed(route: &str, err: &str) -> Response {
    tracing::warn!(route, error = %err, "marketplace reader failed");
    super::service_unavailable("upstream reader unavailable")
}

/// One GraphQL document against `url`; the body's `data` on success.
pub async fn query(
    state: &MarketplaceState,
    url: &str,
    document: &str,
    variables: Value,
) -> Result<Value, String> {
    graph::graph_query(&state.index, url, document, variables).await
}

/// The rows under `field` of a subgraph answer, as owned values.
pub fn rows(data: &Value, field: &str) -> Vec<Value> {
    data.get(field)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn str_of(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub fn opt_str_of(v: &Value, key: &str) -> Option<String> {
    match v.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

pub fn int_of(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        _ => 0,
    }
}

pub fn opt_int_of(v: &Value, key: &str) -> Option<i64> {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().parse().ok(),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

pub fn bool_of(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true",
        _ => false,
    }
}

pub fn opt_bool_of(v: &Value, key: &str) -> Option<bool> {
    match v.get(key) {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

pub fn strings_of(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The nested object at `path` (`a/b`), when present and not null.
pub fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for part in path.split('/') {
        cur = cur.get(part)?;
        if cur.is_null() {
            return None;
        }
    }
    Some(cur)
}

/// Requests inside one window of this length send the same expiry filter,
/// so they share its memoized pages and count: [`Ttl::S30`] in milliseconds.
const UNEXPIRED_WINDOW_MS: i64 = 30_000;

/// Compare the two raw expiry encodings on the Graph before paging.
/// Nest the OR under AND so it can share a query with field filters and
/// the count cursor. The boundary matches the wire's unit conversion.
/// The filter's instant is the start of `now_ms`'s [`UNEXPIRED_WINDOW_MS`]
/// window, so its rows and count include what expired between that start and
/// `now_ms`; the caller drops those rows with [`unexpired_at`].
pub(super) fn graph_unexpired(field: &str, now_ms: i64) -> Value {
    let now_ms = now_ms - now_ms.rem_euclid(UNEXPIRED_WINDOW_MS);
    let threshold = super::nft_index::LEGACY_EXPIRY_UNIT_THRESHOLD.to_string();
    let gt = format!("{field}_gt");
    json!([{ "or": [
        { (&gt): now_ms.div_euclid(1_000).to_string(), (format!("{field}_lt")): threshold },
        { (&gt): now_ms.to_string(), (format!("{field}_gte")): threshold },
    ] }])
}

/// Whether a wire expiry in milliseconds, converted from either raw encoding,
/// is past `now_ms`: [`graph_unexpired`]'s comparison at the exact instant.
pub(super) fn unexpired_at(expires_at_ms: i64, now_ms: i64) -> bool {
    expires_at_ms > now_ms
}

/// The subgraph's unix seconds as the wire's milliseconds.
pub fn seconds_to_ms(seconds: i64) -> i64 {
    seconds.saturating_mul(1000)
}

/// A `first`/`skip` pair inside the reader bounds, or `None` when the page
/// is past the graph's cap (the caller answers the deferred envelope).
pub fn reader_page(
    first: Option<i64>,
    skip: Option<i64>,
    default_first: i64,
) -> Option<(i64, i64)> {
    let first = first.unwrap_or(default_first).clamp(0, READER_MAX_FIRST);
    let skip = skip.unwrap_or(0).max(0);
    (skip <= GRAPH_MAX_SKIP).then_some((first, skip))
}

/// A list route's page, deep pages included: `first` capped at
/// [`READER_MAX_FIRST`], a window past [`DEEP_WINDOW`] refused with 400 (the
/// nft index path's rule for its own window).
pub fn deep_page(
    first: Option<i64>,
    skip: Option<i64>,
    default_first: i64,
) -> Result<(i64, i64), Response> {
    let first = first.unwrap_or(default_first).clamp(0, READER_MAX_FIRST);
    let skip = skip.unwrap_or(0).max(0);
    check_window(first, skip).map(|_| (first, skip))
}

/// 400 unless `first + skip` is inside [`DEEP_WINDOW`].
pub fn check_window(first: i64, skip: i64) -> Result<(), Response> {
    if first.saturating_add(skip) > DEEP_WINDOW {
        return Err(super::wire::ApiError::bad_request(format!(
            "first + skip may not exceed {DEEP_WINDOW}"
        ))
        .into_response());
    }
    Ok(())
}

/// The count a page's total reports: capped at the graph's window for a
/// page inside it, at [`DEEP_WINDOW`] for a deeper one.
pub fn count_cap(first: i64, skip: i64) -> i64 {
    if first + skip > GRAPH_MAX_SKIP {
        DEEP_WINDOW
    } else {
        GRAPH_MAX_SKIP
    }
}

/// The envelope for a page a reader cannot serve (past the graph's cap or a
/// shape only an indexer answers).
pub fn deferred(label: &'static str, message: &str) -> Response {
    unavailable(Source::Deferred(label), message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protocol_error() -> sqlx::Error {
        sqlx::Error::Protocol("unexpected message".into())
    }

    /// A database error a reader returns answers the sanitized 500 and logs
    /// the error once, whether it arrives bare, in the marketplace's
    /// `ApiError` or in the index check's `ReadError`.
    #[tokio::test]
    async fn a_database_error_answers_the_500_and_logs_it_in_every_wrapper() {
        use crate::market::tests::support::{Logs, status_and_json};
        use axum::http::StatusCode;
        use serde_json::json;
        let logs = Logs::capture();
        let answers: [fn() -> Response; 4] = [
            || index_read_error(protocol_error()),
            || index_api_error(super::super::wire::ApiError::from(protocol_error())),
            || index_source_error(super::super::owned_items::ReadError::from(protocol_error())),
            || super::super::wire::ApiError::from(protocol_error()).into_response(),
        ];
        for answer in answers {
            assert_eq!(
                status_and_json(answer()).await,
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "ok": false, "message": "database error" })
                )
            );
            let logged = logs.take();
            assert_eq!(logged.lines().count(), 1, "{logged}");
            assert!(
                logged.contains(
                    "marketplace query failed error=encountered unexpected or invalid data: unexpected message"
                ),
                "{logged}"
            );
        }
    }

    /// A failure handed to more than one request answers and logs, for each
    /// copy, what the original does; the copies share one database error.
    #[tokio::test]
    async fn a_cloned_failure_answers_and_logs_as_the_original() {
        use super::super::owned_items::ReadError;
        use super::super::wire::ApiError;
        use crate::market::tests::support::{Logs, status_and_json};
        let logs = Logs::capture();
        let api = ApiError::from(protocol_error());
        let copy = api.clone();
        let (ApiError::Database(a), ApiError::Database(b)) = (&api, &copy) else {
            panic!("a database error stays one");
        };
        assert!(std::sync::Arc::ptr_eq(a, b), "the copy shares the error");
        assert_eq!(
            format!("{copy:?}"),
            r#"Database(Protocol("unexpected message"))"#
        );
        let original = status_and_json(api.into_response()).await;
        let original_log = logs.take();
        assert_eq!(status_and_json(copy.into_response()).await, original);
        assert_eq!(logs.take(), original_log);

        let read = ReadError::from(protocol_error());
        let copy = read.clone();
        let original = status_and_json(index_source_error(read)).await;
        let original_log = logs.take();
        assert_eq!(status_and_json(index_source_error(copy)).await, original);
        assert_eq!(logs.take(), original_log);
        assert!(
            original_log.contains("marketplace query failed"),
            "{original_log}"
        );
    }

    /// What a client receives of an answer: its status, version, every
    /// header in order, and its body's bytes.
    async fn on_the_wire(
        response: Response,
    ) -> (
        axum::http::StatusCode,
        axum::http::Version,
        Vec<(String, Vec<u8>)>,
        bytes::Bytes,
    ) {
        let (parts, body) = response.into_parts();
        let headers = parts
            .headers
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
            .collect();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, parts.version, headers, body)
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Marker(u32);

    /// An answer with a bit of everything a response carries: a status, a
    /// version, a header with two values, an extension and a JSON body.
    fn teapot() -> Response {
        use axum::http::{HeaderValue, StatusCode, Version, header};
        let mut response =
            axum::Json(serde_json::json!({ "ok": false, "message": "short" })).into_response();
        *response.status_mut() = StatusCode::IM_A_TEAPOT;
        *response.version_mut() = Version::HTTP_10;
        let headers = response.headers_mut();
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        headers.append(header::VARY, HeaderValue::from_static("origin"));
        headers.append(header::VARY, HeaderValue::from_static("accept-encoding"));
        response.extensions_mut().insert(Marker(7));
        response
    }

    /// A shared error answer is the answer it was read from: the leader's own
    /// answer and each copy keep its status, version, headers (every value,
    /// in order), extensions and body.
    #[tokio::test]
    async fn a_shared_answer_is_the_answer_it_was_read_from() {
        let shared = SharedResponse::read(teapot()).await;
        let expected = on_the_wire(teapot()).await;
        for copy in [shared.clone(), shared.clone(), shared] {
            let response = copy.into_response();
            assert_eq!(response.extensions().get::<Marker>(), Some(&Marker(7)));
            assert_eq!(on_the_wire(response).await, expected);
        }
        assert_eq!(SharedResponse::of(Ok::<_, Response>(5)).await.unwrap(), 5);
    }

    /// The five switched sites answer, shared, what they answered before:
    /// each error answer their fetches build comes back from a
    /// [`SharedResponse`] unchanged.
    #[tokio::test]
    async fn every_switched_sites_error_answer_is_shared_unchanged() {
        use super::super::wire::ApiError;
        /// A site's error answer, named, and how the site builds it.
        type Answer = (&'static str, fn() -> Response);
        let _quiet = crate::market::tests::support::Logs::capture();
        let answers: [Answer; 9] = [
            ("sales analytics: an expired publication", || {
                super::super::sale_reads::ensure_fresh(chrono::DateTime::<chrono::Utc>::MIN_UTC)
                    .unwrap_err()
            }),
            ("sales analytics: busy", || {
                unavailable(Source::SalesIndex, "sales analytics is busy")
            }),
            ("sales analytics: a database error", || {
                ApiError::internal("database error").into_response()
            }),
            (
                "sales analytics, catalogue pages, creators: the statement bound",
                super::super::nft_reads::timed_out,
            ),
            ("creators: a database error", || {
                index_read_error(protocol_error())
            }),
            ("creators: a failed read", || {
                upstream_failed("/v3/catalog/creators", "unexpected message")
            }),
            ("catalogue pages: a failed query", || {
                ApiError::bad_request("Couldn't fetch the catalog with the filters provided")
                    .into_response()
            }),
            (
                "lambdas catalogue, owned items: a failed read",
                super::super::lambdas_internal_error,
            ),
            (
                "the size cap's fallback",
                super::super::internal_server_error,
            ),
        ];
        for (site, answer) in answers {
            let shared = SharedResponse::read(answer()).await;
            assert_eq!(
                on_the_wire(shared.into_response()).await,
                on_the_wire(answer()).await,
                "{site}"
            );
        }
    }

    async fn never_fetched() -> Result<Value, Response> {
        unreachable!("a waiter takes the leader's failure")
    }

    /// Through the memo the sites share by, the request that led a failed
    /// fetch answers its own error unchanged, and so does each request that
    /// waited on it: the plain form (`memoized_response`) and the holding one
    /// (`memoized_holding_response`), which the sites answer through.
    #[tokio::test(flavor = "current_thread")]
    async fn a_failed_memoized_fetch_answers_its_leader_and_waiters_unchanged() {
        let state = crate::market::tests::support::state_without_db();
        let expected = on_the_wire(teapot()).await;
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let (lead, wait, ()) = tokio::join!(
            memoized_response(&state, Ttl::M5, "teapot".into(), || async {
                released.await.unwrap();
                Err::<Value, _>(teapot())
            }),
            memoized_response(&state, Ttl::M5, "teapot".into(), never_fetched),
            async { release.send(()).unwrap() },
        );
        for answer in [lead, wait] {
            let response = answer.unwrap_err();
            assert_eq!(response.extensions().get::<Marker>(), Some(&Marker(7)));
            assert_eq!(on_the_wire(response).await, expected);
        }

        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let (mut lead_held, mut wait_held) = (Some(()), Some(()));
        let (lead, wait, ()) = tokio::join!(
            memoized_holding_response(
                &state,
                Ttl::M5,
                "teapot-held".into(),
                &mut lead_held,
                async |(): &mut ()| {
                    released.await.unwrap();
                    Err::<Value, _>(teapot())
                },
            ),
            memoized_holding_response(
                &state,
                Ttl::M5,
                "teapot-held".into(),
                &mut wait_held,
                async |(): &mut ()| -> Result<Value, Response> {
                    unreachable!("a waiter takes the leader's failure")
                },
            ),
            async { release.send(()).unwrap() },
        );
        assert_eq!(
            (lead_held, wait_held),
            (Some(()), None),
            "the waiter let go"
        );
        for answer in [lead, wait] {
            let response = answer.unwrap_err();
            assert_eq!(on_the_wire(response).await, expected);
        }
    }

    /// An error answer whose body is over [`SHARED_BODY_MAX`] is not shared:
    /// the leader and its waiters answer the plain 500, with one error line.
    /// A body of exactly the cap is kept.
    #[tokio::test]
    async fn an_error_answer_over_the_cap_is_shared_as_the_plain_500() {
        let logs = crate::market::tests::support::Logs::capture();
        let sized = |len: usize| {
            let mut response = axum::body::Body::from(vec![b'x'; len]).into_response();
            *response.status_mut() = axum::http::StatusCode::BAD_GATEWAY;
            response
        };
        let kept = SharedResponse::read(sized(SHARED_BODY_MAX)).await;
        assert_eq!(
            on_the_wire(kept.into_response()).await,
            on_the_wire(sized(SHARED_BODY_MAX)).await
        );
        assert_eq!(logs.take(), "");

        let over = SharedResponse::read(sized(SHARED_BODY_MAX + 1)).await;
        assert_eq!(
            on_the_wire(over.into_response()).await,
            on_the_wire(super::super::internal_server_error()).await
        );
        let logged = logs.take();
        assert_eq!(logged.lines().count(), 1, "{logged}");
        assert!(
            logged.contains("an error answer too large to share")
                && logged.contains("status=502 Bad Gateway"),
            "{logged}"
        );
    }

    /// An error answer whose body stream fails is not shared either, and its
    /// line says the body could not be read, not that it was too large.
    #[tokio::test(flavor = "current_thread")]
    async fn an_error_answer_whose_body_fails_is_the_plain_500_and_not_too_large() {
        let logs = crate::market::tests::support::Logs::capture();
        let chunks = [
            Ok(bytes::Bytes::from_static(b"{\"error\":")),
            Err(std::io::Error::other("connection reset")),
        ];
        let mut response =
            axum::body::Body::from_stream(futures::stream::iter(chunks)).into_response();
        *response.status_mut() = axum::http::StatusCode::BAD_GATEWAY;
        let shared = SharedResponse::read(response).await;
        assert_eq!(
            on_the_wire(shared.into_response()).await,
            on_the_wire(super::super::internal_server_error()).await
        );
        let logged = logs.take();
        assert_eq!(logged.lines().count(), 1, "{logged}");
        assert!(
            logged.contains("an error answer whose body could not be read")
                && logged.contains("connection reset")
                && logged.contains("status=502 Bad Gateway"),
            "{logged}"
        );
        assert!(!logged.contains("too large"), "{logged}");
    }

    #[test]
    fn reader_pages_stay_inside_the_graph_bounds() {
        assert_eq!(reader_page(None, None, 20), Some((20, 0)));
        assert_eq!(reader_page(Some(500), Some(10), 20), Some((100, 10)));
        assert_eq!(reader_page(Some(-3), Some(-1), 20), Some((0, 0)));
        assert_eq!(reader_page(Some(10), Some(5_000), 20), Some((10, 5_000)));
        assert_eq!(reader_page(Some(10), Some(5_001), 20), None);
    }

    #[test]
    fn value_readers_tolerate_the_graphs_stringly_numbers() {
        let v = serde_json::json!({ "a": "12", "b": 7, "c": null, "d": "true", "e": ["x", 1, "y"], "n": { "m": { "k": "v" } } });
        assert_eq!(int_of(&v, "a"), 12);
        assert_eq!(int_of(&v, "b"), 7);
        assert_eq!(int_of(&v, "c"), 0);
        assert_eq!(opt_int_of(&v, "c"), None);
        assert!(bool_of(&v, "d"));
        assert_eq!(opt_bool_of(&v, "d"), None);
        assert_eq!(strings_of(&v, "e"), vec!["x", "y"]);
        assert_eq!(at(&v, "n/m/k").and_then(Value::as_str), Some("v"));
        assert_eq!(at(&v, "n/c"), None);
        assert_eq!(str_of(&v, "b"), "7");
        assert_eq!(seconds_to_ms(1_700_000_000), 1_700_000_000_000);
    }

    #[tokio::test]
    async fn the_memo_answers_the_second_call_from_the_first() {
        let state = crate::market::tests::support::state_without_db();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        for _ in 0..2 {
            let v = cached(&state, Ttl::M5, "k".into(), || async {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(serde_json::json!(1))
            })
            .await
            .unwrap();
            assert_eq!(*v, serde_json::json!(1));
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(require_marketplace(&state).is_err());
        assert!(require_both_collections(&state).is_err());
    }

    #[tokio::test]
    async fn a_route_without_a_network_filter_needs_both_subgraphs() {
        let eth_only =
            crate::market::tests::support::state_without_db_settings(crate::market::Settings {
                eth_collections_subgraph_url: Some("https://subgraph.example/eth".into()),
                ..crate::market::Settings::for_tests()
            });
        let err = require_both_collections(&eth_only).unwrap_err();
        assert_eq!(
            err.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "matic is missing: the eth-only node does not answer for the whole marketplace"
        );
        assert!(
            require_networks(&eth_only, Some(Network::Ethereum)).is_ok(),
            "the named network alone is enough"
        );
        assert!(require_networks(&eth_only, Some(Network::Matic)).is_err());
        assert!(require_networks(&eth_only, None).is_err());
        let both =
            crate::market::tests::support::state_without_db_settings(crate::market::Settings {
                eth_collections_subgraph_url: Some("https://subgraph.example/eth".into()),
                matic_collections_subgraph_url: Some("https://subgraph.example/matic".into()),
                ..crate::market::Settings::for_tests()
            });
        assert_eq!(require_both_collections(&both).unwrap().len(), 2);
    }
}

/// A `first`/`skip` page of one subgraph entity. `order_by` and `direction`
/// are interpolated into the document and must come from code, never from a
/// request; the filter travels as a variable.
#[derive(Clone)]
pub struct GraphPage<'a> {
    pub entity: &'a str,
    pub filter_type: &'a str,
    pub fields: &'a str,
    pub where_: Value,
    pub order_by: &'a str,
    pub direction: &'a str,
    pub first: i64,
    pub skip: i64,
}

pub fn page_document(p: &GraphPage<'_>) -> String {
    format!(
        "query Page($first: Int!, $skip: Int!, $where: {filter}) {{ {entity}(first: $first, skip: $skip, orderBy: {order_by}, orderDirection: {direction}, where: $where) {{ {fields} }} }}",
        filter = p.filter_type,
        entity = p.entity,
        order_by = p.order_by,
        direction = p.direction,
        fields = p.fields,
    )
}

/// The page's rows, memoized under `ttl` by network, document and filter.
pub async fn page(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    ttl: Ttl,
    p: &GraphPage<'_>,
) -> Result<Vec<Value>, String> {
    let document = page_document(p);
    let key = format!(
        "page:{}:{}:{}:{}:{}",
        network.db_name(),
        document,
        p.where_,
        p.first,
        p.skip
    );
    let entity = p.entity.to_string();
    let vars = json!({ "first": p.first, "skip": p.skip, "where": p.where_ });
    let data = cached(state, ttl, key, || async {
        query(state, url, &document, vars).await
    })
    .await?;
    Ok(rows(&data, &entity))
}

/// The first `want` rows of `p`'s order (its `first`/`skip` ignored): what one
/// network contributes to a page merged across sources, which needs every
/// source's top `first + skip` rows. The graph refuses a `first` above
/// [`super::graph::THE_GRAPH_PAGE_SIZE`] and a `skip` above [`GRAPH_MAX_SKIP`],
/// so the window is read in pages of at most 1000 (six at most for the
/// 6,000 rows `skip` reaches), then by keyset on the sort field past them
/// (see the module doc), each page memoized like any page, stopping at a
/// short one.
pub async fn top_rows(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    ttl: Ttl,
    p: &GraphPage<'_>,
    want: i64,
) -> Result<Vec<Value>, String> {
    read_top(state, network, url, ttl, p, want.min(DEEP_WINDOW)).await
}

async fn read_top(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    ttl: Ttl,
    p: &GraphPage<'_>,
    want: i64,
) -> Result<Vec<Value>, String> {
    let size = super::graph::THE_GRAPH_PAGE_SIZE;
    let mut out: Vec<Value> = Vec::new();
    let mut skip = 0;
    let mut exhausted = false;
    while skip < want && skip <= GRAPH_MAX_SKIP {
        let first = (want - skip).min(size);
        let got = page(
            state,
            network,
            url,
            ttl,
            &GraphPage {
                first,
                skip,
                ..p.clone()
            },
        )
        .await?;
        let n = super::casts::len_i64(got.len());
        out.extend(got);
        if n < first {
            exhausted = true;
            break;
        }
        skip += first;
    }
    while !exhausted && super::casts::len_i64(out.len()) < want {
        let Some(cursor) = out.last().and_then(|r| r.get(p.order_by)).cloned() else {
            return Err(format!("a keyset page needs `{}` in every row", p.order_by));
        };
        let ties = super::casts::len_i64(
            out.iter()
                .rev()
                .take_while(|r| r.get(p.order_by) == Some(&cursor))
                .count(),
        );
        if ties > GRAPH_MAX_SKIP {
            return Err(format!(
                "more than {GRAPH_MAX_SKIP} rows share one `{}`",
                p.order_by
            ));
        }
        let first = (want - super::casts::len_i64(out.len())).min(size);
        let where_ = keyset_where(&p.where_, p.order_by, p.direction, &cursor);
        let got = page(
            state,
            network,
            url,
            ttl,
            &GraphPage {
                first,
                skip: ties,
                where_,
                ..p.clone()
            },
        )
        .await?;
        let n = super::casts::len_i64(got.len());
        out.extend(got);
        exhausted = n < first;
    }
    Ok(out)
}

fn as_number(v: &Value) -> Option<i128> {
    v.as_i64()
        .map(i128::from)
        .or_else(|| v.as_str().and_then(|s| s.parse::<i128>().ok()))
}

/// `where_` bounded at the cursor: rows at or past it in `direction`, the
/// tighter of the cursor and a bound the filter already sets on the field.
pub fn keyset_where(where_: &Value, field: &str, direction: &str, cursor: &Value) -> Value {
    let mut w = where_.clone();
    let (key, keep_existing): (String, fn(i128, i128) -> bool) = if direction == "asc" {
        (format!("{field}_gte"), |existing, cursor| existing > cursor)
    } else {
        (format!("{field}_lte"), |existing, cursor| existing < cursor)
    };
    let tighter = match (w.get(&key).and_then(as_number), as_number(cursor)) {
        (Some(existing), Some(c)) => keep_existing(existing, c),
        _ => false,
    };
    if !tighter {
        w[key] = cursor.clone();
    }
    w
}

/// One source's rows of a page over `sources` sources: with one source the
/// graph pages it itself (`first`, `skip`) and the caller skips nothing;
/// with several each gives its top `first + skip` rows ([`top_rows`]) and
/// the caller skips `skip` of the merge. Returns the rows and the offset the
/// caller applies after merging.
#[allow(
    clippy::too_many_arguments,
    reason = "the subgraph source, its cache TTL and the merge window"
)]
pub async fn source_rows(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    ttl: Ttl,
    p: &GraphPage<'_>,
    first: i64,
    skip: i64,
    sources: usize,
) -> Result<(Vec<Value>, i64), String> {
    if sources == 1 && skip <= GRAPH_MAX_SKIP {
        Ok((
            page(
                state,
                network,
                url,
                ttl,
                &GraphPage {
                    first,
                    skip,
                    ..p.clone()
                },
            )
            .await?,
            0,
        ))
    } else {
        Ok((
            top_rows(state, network, url, ttl, p, first + skip).await?,
            skip,
        ))
    }
}

/// How many entities match `where_`: id-keyset pages of 1000, at most
/// [`GRAPH_MAX_SKIP`] rows, so a bigger set answers the cap. Memoized 5 min.
pub async fn count_capped(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    entity: &str,
    filter_type: &str,
    where_: Value,
) -> Result<i64, String> {
    count_to(
        state,
        network,
        url,
        entity,
        filter_type,
        where_,
        GRAPH_MAX_SKIP,
    )
    .await
}

/// As [`count_capped`], up to `cap` rows (a deep page's total).
pub async fn count_to(
    state: &MarketplaceState,
    network: Network,
    url: &str,
    entity: &str,
    filter_type: &str,
    where_: Value,
    cap: i64,
) -> Result<i64, String> {
    let key = format!("count:{}:{entity}:{cap}:{where_}", network.db_name());
    let document = format!(
        "query Count($first: Int!, $where: {filter_type}) {{ {entity}(first: $first, orderBy: id, orderDirection: asc, where: $where) {{ id }} }}"
    );
    let value = cached(state, Ttl::M5, key, || async {
        let mut total: i64 = 0;
        let mut last_id: Option<String> = None;
        let page_size = super::graph::THE_GRAPH_PAGE_SIZE;
        while total < cap {
            let mut w = where_.clone();
            if let Some(id) = &last_id {
                w["id_gt"] = Value::String(id.clone());
            }
            let data = query(
                state,
                url,
                &document,
                json!({ "first": page_size, "where": w }),
            )
            .await?;
            let ids = rows(&data, entity);
            let n = super::casts::len_i64(ids.len());
            total += n;
            last_id = ids.last().map(|r| str_of(r, "id"));
            if n < page_size {
                break;
            }
        }
        Ok(Value::from(total.min(cap)))
    })
    .await?;
    Ok(value.as_i64().unwrap_or(0))
}

/// `first`/`skip` clamped to the reader budget, or `None` when the page lies
/// past what a subgraph serves (the caller answers the deferred envelope).
pub fn reader_window(
    first: Option<i64>,
    skip: Option<i64>,
    default_first: i64,
) -> Option<(i64, i64)> {
    reader_page(first, skip, default_first)
}

/// The unix milliseconds the readers compare an expiry against.
pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod kept_tests {
    use super::*;

    #[test]
    fn a_kept_answer_ages_from_its_read_not_from_its_reuse() {
        let caches = Caches::default();
        const KEY: &str = "kept";
        let hour = Duration::from_secs(3600);
        let read = Arc::new(json!(["read at 12:00"]));
        caches.keep(KEY, Arc::clone(&read));
        caches.backdate_kept(KEY, Duration::from_secs(50 * 60));
        caches.keep(KEY, Arc::clone(&read));
        assert_eq!(caches.kept_within(KEY, hour), Some(Arc::clone(&read)));
        caches.backdate_kept(KEY, Duration::from_secs(11 * 60));
        assert_eq!(
            caches.kept_within(KEY, hour),
            None,
            "reusing the read at 12:50 did not extend it past 13:00"
        );
        let again = Arc::new(json!(["read at 13:01"]));
        caches.keep(KEY, Arc::clone(&again));
        assert_eq!(caches.kept_within(KEY, hour), Some(again));
    }
}
