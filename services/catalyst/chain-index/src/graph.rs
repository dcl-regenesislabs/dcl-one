//! The subgraph readers: ENS names, LAND parcels and their owners from the
//! marketplace subgraph, and the collections subgraph client the builder's
//! catalogue reads. Wearable and emote ownership is the shop's, read from
//! its `nft` index (`shop::market::owned_items`). Every call goes through
//! the shared client with the SSRF guard, the retry ladder for 429/5xx and
//! an 8 MiB body cap; answers are memoized per owner for [`OWNED_TTL`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::http::{
    RetryDecision, is_transient_status, parse_retry_after, read_body_capped, retry_with_backoff,
};
use crate::shared::cache::TtlMap;
use crate::shared::identity::is_valid_eth_address;

use super::ChainIndex;

pub const THE_GRAPH_PAGE_SIZE: i64 = 1000;
/// Pages walked per owner before the name reads (comms admission, the
/// worlds NAME owner, the profiles' claimed names) and the parcel lookups are cut off.
const MAX_PAGES: usize = 10;
/// Pages walked for the lambdas `/names` and `/lands` lists, which lamb2
/// walks to the end (`fetchAllNFTs`): a guard against a subgraph that never
/// answers a short page, not a cut-off: its 100,000 rows are more than the
/// 90,601 parcels LAND has. Each page is one sequential GraphQL request of
/// 1000 rows per uncached owner, so only those routes walk this far;
/// admission, ownership checks and profiles keep [`MAX_PAGES`].
pub(crate) const FULL_WALK_PAGES: usize = 100;
const BODY_CAP: usize = 8 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const RETRY_ATTEMPTS: u32 = 3;
const RETRY_BASE_MS: u64 = 500;
pub const OWNED_TTL: Duration = Duration::from_secs(30);
/// How long after its fetch the lambdas `/users/{a}/names` route still
/// answers an owner's names when the subgraph fails: lamb2's `maxAge +
/// maxStaleAge` (`elements-fetcher.ts`, `ELEMENTS_CACHE_DEFAULTS`).
pub const NAMES_STALE_MAX_AGE: Duration = Duration::from_secs(120);
const OWNED_CACHE_MAX_ENTRIES: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Network {
    Ethereum,
    Matic,
}

impl Network {
    pub fn url(self, state: &ChainIndex) -> Option<&str> {
        match self {
            Network::Ethereum => state.settings.eth_collections_subgraph_url.as_deref(),
            Network::Matic => state.settings.matic_collections_subgraph_url.as_deref(),
        }
    }

    /// The mirrors' `network` column and the subgraphs' spelling.
    pub fn db_name(self) -> &'static str {
        match self {
            Network::Ethereum => "ethereum",
            Network::Matic => "matic",
        }
    }

    pub fn parse_db(s: &str) -> Option<Self> {
        match s {
            "ethereum" | "mainnet" | "ETHEREUM" => Some(Network::Ethereum),
            "matic" | "polygon" | "MATIC" | "POLYGON" => Some(Network::Matic),
            _ => None,
        }
    }

    /// The collections subgraph a URN's third segment names; `None` for
    /// off-chain and third-party URNs, which no subgraph indexes.
    pub fn of_urn(urn: &str) -> Option<Self> {
        match urn.split(':').nth(2) {
            Some("ethereum") | Some("mainnet") => Some(Network::Ethereum),
            Some("matic") | Some("polygon") => Some(Network::Matic),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct OwnedName {
    pub name: String,
    #[serde(rename = "contractAddress")]
    pub contract_address: String,
    #[serde(rename = "tokenId")]
    pub token_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<String>,
}

/// One parcel or estate NFT the owner holds, as the marketplace subgraph
/// indexes it: the columns the old `/lambdas/users/{a}/lands` row projected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedLand {
    pub contract_address: String,
    pub token_id: String,
    pub category: String,
    pub name: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    /// `Some` when the LAND carries a data record, holding its description
    /// (`None` for a null one, answered `null` as lamb2's `fetch-lands.ts`
    /// passes it through); `None` without a record (no key).
    pub description: Option<Option<String>>,
    pub price: Option<String>,
    /// The subgraph's `nft.image` (the map service's PNG), which lamb2's
    /// `/lands` answers as is; `None` on the index path, which synthesizes it.
    pub image: Option<String>,
    pub transferred_at: i64,
}

pub struct Caches {
    /// `owner` -> the complete ENS names read within [`MAX_PAGES`].
    pub names: TtlMap<String, Arc<Vec<OwnedName>>>,
    /// `owner` -> every ENS name the owner holds ([`FULL_WALK_PAGES`]).
    all_names: TtlMap<String, Arc<Vec<OwnedName>>>,
    /// lowercased DCL name -> its holder.
    pub name_owner: TtlMap<String, Arc<Option<String>>>,
    /// `owner` -> the parcels and estates the owner holds, newest transfer first.
    lands: TtlMap<String, Arc<Vec<OwnedLand>>>,
}

impl Caches {
    /// Ages `owner`'s names and lands entries by `by`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn backdate_owner_for_tests(&self, owner: &str, by: Duration) {
        let owner = owner.to_lowercase();
        self.names.backdate(&owner, by);
        self.all_names.backdate(&owner, by);
        self.lands.backdate(&owner, by);
    }
}

impl Default for Caches {
    fn default() -> Self {
        Self {
            names: TtlMap::bounded(OWNED_TTL, OWNED_CACHE_MAX_ENTRIES),
            all_names: TtlMap::bounded(OWNED_TTL, OWNED_CACHE_MAX_ENTRIES),
            name_owner: TtlMap::bounded(OWNED_TTL, OWNED_CACHE_MAX_ENTRIES),
            lands: TtlMap::bounded(OWNED_TTL, OWNED_CACHE_MAX_ENTRIES),
        }
    }
}

/// `urn:decentraland:mainnet:...` and `urn:decentraland:ethereum:...` name the
/// same L1 item; the subgraphs spell it `ethereum`, so that is the canonical
/// form here (the squid spelled it `mainnet`, and the old code normalized the
/// other way).
pub fn normalize_urn(urn: &str) -> String {
    urn.replacen(":mainnet:", ":ethereum:", 1)
}

/// POST one GraphQL document; transient answers (429, 5xx, a dropped
/// connection) retry on the shared ladder, anything else is the error text.
pub async fn graph_query(
    state: &ChainIndex,
    url: &str,
    query: &str,
    variables: Value,
) -> Result<Value, String> {
    graph_query_classified(state, url, query, variables)
        .await
        .map_err(|e| e.to_string())
}

#[derive(Debug, thiserror::Error)]
pub enum GraphQueryError {
    #[error("{0}")]
    Transient(String),
    #[error("{0}")]
    Invalid(String),
    /// The subgraph answered, with GraphQL `errors`: it refused the query
    /// (a block it does not serve, say), as opposed to not answering.
    #[error("{0}")]
    Refused(String),
}

/// Retains the transport/response distinction for durable retry queues.
pub async fn graph_query_classified(
    state: &ChainIndex,
    url: &str,
    query: &str,
    variables: Value,
) -> Result<Value, GraphQueryError> {
    if !state.upstream_allowed(url) {
        return Err(GraphQueryError::Invalid(
            "subgraph URL is not a publicly routable http(s) endpoint".into(),
        ));
    }
    let client = &state.http;
    let body = json!({ "query": query, "variables": variables });
    let label = url_label(url);
    let label = label.as_str();
    let outcome = retry_with_backoff("subgraph", RETRY_ATTEMPTS, RETRY_BASE_MS, || {
        let body = body.clone();
        async move {
            let timer = AttemptTimer::start(label);
            let (attempt, kind) = graph_attempt(client, url, &body).await;
            drop(timer);
            if !matches!(attempt, Ok(RetryDecision::Done(_))) {
                subgraph_error(label, kind);
            }
            attempt
        }
    })
    .await
    .map_err(|e| {
        if e.downcast_ref::<reqwest::Error>().is_some() {
            // Interrupted response bodies are retryable after headers were received.
            GraphQueryError::Transient(e.to_string())
        } else {
            GraphQueryError::Invalid(e.to_string())
        }
    })?;
    let body = outcome
        .ok_or_else(|| GraphQueryError::Transient("subgraph unavailable after retries".into()))?;
    // As `@dcl/thegraph-component` 0.1.2: any `errors` key, even `[]`, fails
    // the answer.
    if let Some(errors) = body.get("errors") {
        let errors = errors.to_string();
        let kind = if errors.contains("Failed to decode `block.number`") {
            "invalid_block"
        } else if errors.contains("Unexpected `") {
            "syntax_error"
        } else {
            "unknown"
        };
        subgraph_error(label, kind);
        return Err(GraphQueryError::Refused(format!(
            "subgraph errors: {errors}"
        )));
    }
    let data = body.get("data").filter(|d| has_data(d)).cloned();
    match &data {
        Some(_) => SUBGRAPH_OK
            .handle_owned([label.to_owned().into()])
            .increment(1),
        None => subgraph_error(label, "unknown"),
    }
    data.ok_or_else(|| GraphQueryError::Invalid(format!("subgraph response without data: {body}")))
}

/// The subgraph series lamb2 and the content server exported
/// (`@dcl/thegraph-component` 0.1.2), labelled by the configured subgraph URL
/// without any key it may carry ([`url_label`]):
/// every attempt's duration, each valid answer, and each failed attempt or
/// invalid answer by `kind` (`timeout`, `rate_limited` for an HTTP 429,
/// `invalid_block`, `syntax_error`, `unknown`). The in-flight gauge counts
/// the attempts awaiting their answer, under the same label.
const SUBGRAPH_OK: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "subgraph_ok_total",
    "Subgraph request counter",
    None,
    &["url"],
);
const SUBGRAPH_ERRORS: dcl_metrics::CounterFamily<2> = dcl_metrics::CounterFamily::new(
    "subgraph_errors_total",
    "Subgraph error counter",
    None,
    &["url", "kind"],
);
const SUBGRAPH_DURATION: dcl_metrics::HistogramFamily<1> = dcl_metrics::HistogramFamily::new(
    "subgraph_query_duration_seconds",
    "Request duration in seconds.",
    Some(dcl_metrics::Unit::Seconds),
    &["url"],
    &[0.1, 0.3, 0.5, 1., 2., 5., 10., 20., 30., 60.],
);
const SUBGRAPH_IN_FLIGHT: dcl_metrics::GaugeFamily<1> = dcl_metrics::GaugeFamily::new(
    "dcl_subgraph_requests_in_flight",
    "Subgraph requests awaiting their answer.",
    None,
    &["url"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    SUBGRAPH_OK.descriptor,
    SUBGRAPH_ERRORS.descriptor,
    SUBGRAPH_DURATION.descriptor,
    SUBGRAPH_IN_FLIGHT.descriptor,
];

/// Whether `data` holds an answer, as 0.1.2 judged it (`!data ||
/// Object.keys(data).length === 0` fails): `null`, `{}`, `[]`, `""`, a number
/// or a boolean does not.
fn has_data(data: &Value) -> bool {
    match data {
        Value::Object(fields) => !fields.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::String(text) => !text.is_empty(),
        _ => false,
    }
}

/// The `url` label of a subgraph URL, without the places a URL can carry a
/// secret, so no key reaches a scrape: userinfo (`user:token@`), the query
/// string and the fragment are dropped, and the path segment after `/api/`,
/// where a gateway URL carries its API key (`/api/<key>/subgraphs/id/<id>`),
/// reads `[redacted]`. A keyless gateway URL (`/api/subgraphs/...`,
/// `/api/deployments/...`) keeps its path.
fn url_label(url: &str) -> String {
    let url = &url[..url.find(['?', '#']).unwrap_or(url.len())];
    let authority = url.find("://").map_or(0, |scheme| scheme + 3);
    let path = url[authority..]
        .find('/')
        .map_or(url.len(), |at| authority + at);
    let host = url[authority..path]
        .rfind('@')
        .map_or(authority, |at| authority + at + 1);
    let label = format!("{}{}", &url[..authority], &url[host..]);
    let path = path - (host - authority);
    let Some(api) = label[path..].find("/api/") else {
        return label;
    };
    let key = path + api + "/api/".len();
    match label[key..].find('/') {
        Some(end) if !matches!(&label[key..key + end], "" | "subgraphs" | "deployments") => {
            format!("{}[redacted]{}", &label[..key], &label[key + end..])
        }
        _ => label,
    }
}

/// Counts an attempt in flight while it lives and records its duration when
/// dropped, so an attempt whose caller stops waiting is timed and released
/// too, as 0.1.2 timed every attempt in a `finally`.
struct AttemptTimer<'a> {
    url: &'a str,
    started: std::time::Instant,
}

impl<'a> AttemptTimer<'a> {
    fn start(url: &'a str) -> Self {
        SUBGRAPH_IN_FLIGHT
            .handle_owned([url.to_owned().into()])
            .increment(1.0);
        Self {
            url,
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for AttemptTimer<'_> {
    fn drop(&mut self) {
        SUBGRAPH_IN_FLIGHT
            .handle_owned([self.url.to_owned().into()])
            .decrement(1.0);
        SUBGRAPH_DURATION
            .handle_owned([self.url.to_owned().into()])
            .record(self.started.elapsed().as_secs_f64());
    }
}

fn subgraph_error(url: &str, kind: &'static str) {
    SUBGRAPH_ERRORS
        .handle_owned([url.to_owned().into(), kind.into()])
        .increment(1);
}

/// One subgraph request, and the `subgraph_errors_total` kind of one that
/// brought no answer: `timeout`, `rate_limited` (HTTP 429) or `unknown`.
async fn graph_attempt(
    client: &crate::http::Outbound,
    url: &str,
    body: &Value,
) -> (anyhow::Result<RetryDecision<Value>>, &'static str) {
    let kind = |timed_out| if timed_out { "timeout" } else { "unknown" };
    let resp = match client
        .post(url)
        .timeout(REQUEST_TIMEOUT)
        .json(body)
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(e) if e.is_connect() || e.is_timeout() || e.is_request() => {
            tracing::debug!(error = %e, "subgraph request failed; retrying");
            let retry = RetryDecision::Retry {
                after: None,
                rate_limited: false,
            };
            return (Ok(retry), kind(e.is_timeout()));
        }
        Err(e) => {
            return (
                Err(anyhow::anyhow!("subgraph request failed: {e}")),
                "unknown",
            );
        }
    };
    let status = resp.status();
    if is_transient_status(status) {
        let after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);
        let rate_limited = status == reqwest::StatusCode::TOO_MANY_REQUESTS;
        let retry = RetryDecision::Retry {
            after,
            rate_limited,
        };
        return (
            Ok(retry),
            if rate_limited {
                "rate_limited"
            } else {
                "unknown"
            },
        );
    }
    if !status.is_success() {
        return (
            Err(anyhow::anyhow!("subgraph returned HTTP {status}")),
            "unknown",
        );
    }
    let parsed = async {
        let bytes = read_body_capped(resp, BODY_CAP).await?;
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|e| anyhow::anyhow!("failed to parse subgraph response: {e}"))
    };
    match parsed.await {
        Ok(parsed) => (Ok(RetryDecision::Done(parsed)), "unknown"),
        Err(e) => {
            let timed_out = e
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout);
            (Err(e), kind(timed_out))
        }
    }
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn last_id(data: &Value) -> Option<String> {
    data.get("nfts")?
        .as_array()?
        .last()?
        .get("id")?
        .as_str()
        .map(str::to_string)
}

/// A short NFT page proves completion. A full page needs a usable continuation.
fn next_nft_cursor(data: &Value, previous: &str) -> Result<Option<String>, String> {
    let rows = data
        .get("nfts")
        .and_then(Value::as_array)
        .ok_or("subgraph response without nfts")?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "THE_GRAPH_PAGE_SIZE is the constant 1000"
    )]
    let page = THE_GRAPH_PAGE_SIZE as usize;
    match rows.len().cmp(&page) {
        std::cmp::Ordering::Less => Ok(None),
        std::cmp::Ordering::Greater => Err("subgraph returned more NFTs than requested".into()),
        std::cmp::Ordering::Equal => last_id(data)
            .filter(|id| id.as_str() > previous)
            .map(Some)
            .ok_or_else(|| "NFT cursor is missing or does not advance".into()),
    }
}

/// Whether a collections subgraph is configured: the lambdas catalogue
/// falls back to it (never ownership).
pub fn any_collections_reader(state: &ChainIndex) -> bool {
    state.settings.eth_collections_subgraph_url.is_some()
        || state.settings.matic_collections_subgraph_url.is_some()
}

const QUERY_NAMES: &str = r#"
query names($owner: String!, $idFrom: ID!, $first: Int!) {
  nfts(where: { owner: $owner, category: ens, id_gt: $idFrom }, orderBy: id, orderDirection: asc, first: $first) {
    id
    name
    contractAddress
    tokenId
    activeOrder { price }
  }
}"#;

pub(crate) fn parse_names(data: &Value) -> Vec<OwnedName> {
    data.get("nfts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|nft| {
            let name = nft.get("name").and_then(Value::as_str)?;
            Some(OwnedName {
                name: name.to_string(),
                contract_address: str_of(nft, "contractAddress"),
                token_id: str_of(nft, "tokenId"),
                price: nft
                    .get("activeOrder")
                    .filter(|o| !o.is_null())
                    .map(|o| str_of(o, "price"))
                    .filter(|p| !p.is_empty()),
            })
        })
        .collect()
}

/// The ENS names the owner holds, in subgraph id order. An incomplete walk at
/// [`MAX_PAGES`] returns an error. `Ok(empty)` when no marketplace subgraph is configured.
pub async fn owned_names(state: &ChainIndex, owner: &str) -> Result<Arc<Vec<OwnedName>>, String> {
    walk_names(state, &state.graph.names, owner, MAX_PAGES).await
}

/// Every ENS name the owner holds, for the lambdas `/names` list, which
/// lamb2 walks to the end ([`FULL_WALK_PAGES`]).
pub async fn all_owned_names(
    state: &ChainIndex,
    owner: &str,
) -> Result<Arc<Vec<OwnedName>>, String> {
    walk_names(state, &state.graph.all_names, owner, FULL_WALK_PAGES).await
}

async fn walk_names(
    state: &ChainIndex,
    cache: &TtlMap<String, Arc<Vec<OwnedName>>>,
    owner: &str,
    max_pages: usize,
) -> Result<Arc<Vec<OwnedName>>, String> {
    let owner = owner.to_lowercase();
    cache
        .get_or_fetch(owner.clone(), || async move {
            let Some(url) = state.settings.marketplace_subgraph_url.as_deref() else {
                return Ok(Arc::new(Vec::new()));
            };
            if !is_valid_eth_address(&owner) {
                return Ok(Arc::new(Vec::new()));
            }
            let mut out = Vec::new();
            let mut id_from = String::new();
            for _ in 0..max_pages {
                let data = graph_query(
                    state,
                    url,
                    QUERY_NAMES,
                    json!({ "owner": owner, "idFrom": id_from, "first": THE_GRAPH_PAGE_SIZE }),
                )
                .await?;
                let next = next_nft_cursor(&data, &id_from)?;
                out.extend(parse_names(&data));
                match next {
                    Some(id) => id_from = id,
                    None => return Ok(Arc::new(out)),
                }
            }
            Err(format!("no terminal NFT page after {max_pages} pages"))
        })
        .await
}

/// Whether [`all_owned_names`] would answer from its memo, without a subgraph call.
pub fn all_owned_names_memoized(state: &ChainIndex, owner: &str) -> bool {
    state
        .graph
        .all_names
        .get_fresh(&owner.to_lowercase())
        .is_some()
}

/// [`all_owned_names`] for the lambdas `/users/{a}/names` list alone: when the
/// subgraph fails, the last good list fetched within
/// [`NAMES_STALE_MAX_AGE`], as lamb2 serves its stale entry. Never for an
/// ownership decision (worlds' NAME owner, comms admission, profiles), which
/// reads [`owned_names`] and fails on an outage.
pub async fn owned_names_or_stale(
    state: &ChainIndex,
    owner: &str,
) -> Result<Arc<Vec<OwnedName>>, String> {
    all_owned_names(state, owner).await.or_else(|err| {
        state
            .graph
            .all_names
            .get_within(&owner.to_lowercase(), NAMES_STALE_MAX_AGE)
            .ok_or(err)
    })
}

/// The ENS name's holder: `searchText` is the subgraph's lowercased name, so
/// the match is case-insensitive like the old `lower(name) = lower($1)`.
const QUERY_NAME_OWNER: &str = r#"
query nameOwner($name: String!) {
  nfts(where: { category: ens, searchText: $name }, orderBy: id, orderDirection: asc, first: 1) {
    id
    owner { id }
  }
}"#;

pub(crate) fn parse_name_owner(data: &Value) -> Option<String> {
    data.pointer("/nfts/0/owner/id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

/// Who holds the DCL name (`.dcl.eth` already stripped); `Ok(None)` when
/// nobody does or no marketplace subgraph is configured.
pub async fn name_owner(state: &ChainIndex, name: &str) -> Result<Option<String>, String> {
    let name = name.to_lowercase();
    let Some(url) = state.settings.marketplace_subgraph_url.as_deref() else {
        return Ok(None);
    };
    state
        .graph
        .name_owner
        .get_or_fetch(name.clone(), || async move {
            let data = graph_query(state, url, QUERY_NAME_OWNER, json!({ "name": name })).await?;
            Ok::<_, String>(Arc::new(parse_name_owner(&data)))
        })
        .await
        .map(|a| (*a).clone())
}

const QUERY_NAME_OWNERS: &str = r#"
query nameOwners($names: [String!]!, $idFrom: ID!, $first: Int!) {
  nfts(where: { category: ens, searchText_in: $names, id_gt: $idFrom }, orderBy: id, orderDirection: asc, first: $first) {
    id
    searchText
    owner { id }
  }
}"#;

/// DCL names asked about in one subgraph query by [`name_owners`].
const NAMES_PER_QUERY: usize = 100;

/// [`name_owner`] for many names at once, uncached (the background reconcile):
/// each lowercased name maps to its first holder by id, `None` when nobody holds it.
pub async fn name_owners(
    state: &ChainIndex,
    names: &[String],
) -> Result<HashMap<String, Option<String>>, String> {
    let mut names: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    names.sort_unstable();
    names.dedup();
    let mut out: HashMap<String, Option<String>> =
        names.iter().map(|n| (n.clone(), None)).collect();
    let Some(url) = state.settings.marketplace_subgraph_url.as_deref() else {
        return Ok(out);
    };
    for chunk in names.chunks(NAMES_PER_QUERY) {
        let mut id_from = String::new();
        for page in 1..=MAX_PAGES {
            let data = graph_query(
                state,
                url,
                QUERY_NAME_OWNERS,
                json!({ "names": chunk, "idFrom": id_from, "first": THE_GRAPH_PAGE_SIZE }),
            )
            .await?;
            let next = next_nft_cursor(&data, &id_from)?;
            for nft in data
                .get("nfts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let (Some(name), Some(owner)) = (
                    nft.get("searchText").and_then(Value::as_str),
                    nft.pointer("/owner/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty()),
                ) else {
                    return Err("name owner row without name or holder".into());
                };
                if let Some(slot @ None) = out.get_mut(&name.to_lowercase()) {
                    *slot = Some(owner.to_lowercase());
                }
            }
            let Some(next) = next else {
                break;
            };
            if page == MAX_PAGES {
                return Err(format!(
                    "no terminal NAME owner page after {MAX_PAGES} pages"
                ));
            }
            id_from = next;
        }
    }
    Ok(out)
}

const QUERY_OWNED_LANDS: &str = r#"
query ownedLands($owner: String!, $idFrom: ID!, $first: Int!) {
  nfts(where: { owner: $owner, category_in: [parcel, estate], id_gt: $idFrom }, orderBy: id, orderDirection: asc, first: $first) {
    id
    name
    contractAddress
    tokenId
    category
    searchParcelX
    searchParcelY
    transferredAt
    parcel { data { description } }
    estate { data { description } }
    activeOrder { price }
    image
  }
}"#;

pub(crate) fn parse_owned_lands(data: &Value) -> Vec<OwnedLand> {
    let coord = |nft: &Value, key: &str| {
        nft.get(key)
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i32>().ok())
    };
    let data_of = |nft: &Value, leg: &str| {
        nft.get(leg)
            .filter(|l| !l.is_null())
            .and_then(|l| l.get("data"))
            .filter(|d| !d.is_null())
            .map(|d| {
                d.get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
    };
    data.get("nfts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|nft| {
            let category = str_of(nft, "category");
            OwnedLand {
                contract_address: str_of(nft, "contractAddress").to_lowercase(),
                token_id: str_of(nft, "tokenId"),
                description: data_of(nft, &category),
                name: nft.get("name").and_then(Value::as_str).map(str::to_string),
                x: coord(nft, "searchParcelX"),
                y: coord(nft, "searchParcelY"),
                price: nft
                    .get("activeOrder")
                    .filter(|o| !o.is_null())
                    .map(|o| str_of(o, "price"))
                    .filter(|p| !p.is_empty()),
                image: nft
                    .get("image")
                    .and_then(Value::as_str)
                    .filter(|i| !i.is_empty())
                    .map(str::to_string),
                transferred_at: nft
                    .get("transferredAt")
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0),
                category,
            }
        })
        .collect()
}

/// The parcels and estates `owner` holds, newest transfer first (the old
/// `transferred_at DESC`), walked in id pages to the end ([`FULL_WALK_PAGES`]).
/// `Ok(empty)` when no marketplace subgraph is configured.
pub async fn owned_lands(state: &ChainIndex, owner: &str) -> Result<Arc<Vec<OwnedLand>>, String> {
    let owner = owner.to_lowercase();
    state
        .graph
        .lands
        .get_or_fetch(owner.clone(), || async move {
            let Some(url) = state.settings.marketplace_subgraph_url.as_deref() else {
                return Ok(Arc::new(Vec::new()));
            };
            if !is_valid_eth_address(&owner) {
                return Ok(Arc::new(Vec::new()));
            }
            let mut out = Vec::new();
            let mut id_from = String::new();
            for page in 1..=FULL_WALK_PAGES {
                let data = graph_query(
                    state,
                    url,
                    QUERY_OWNED_LANDS,
                    json!({ "owner": owner, "idFrom": id_from, "first": THE_GRAPH_PAGE_SIZE }),
                )
                .await?;
                let next = next_nft_cursor(&data, &id_from)?;
                out.extend(parse_owned_lands(&data));
                let Some(next) = next else {
                    break;
                };
                if page == FULL_WALK_PAGES {
                    return Err(format!(
                        "no terminal LAND NFT page after {FULL_WALK_PAGES} pages"
                    ));
                }
                id_from = next;
            }
            out.sort_by(|a, b| {
                b.transferred_at
                    .cmp(&a.transferred_at)
                    .then_with(|| a.contract_address.cmp(&b.contract_address))
                    .then_with(|| a.token_id.cmp(&b.token_id))
            });
            Ok::<_, String>(Arc::new(out))
        })
        .await
}

/// [`owned_lands`] for the lambdas `/users/{a}/lands` list: when the
/// subgraph fails, the last good list whatever its age. lamb2's lands cache
/// (`createLegacyElementsFetcherComponent`) stores the stale value again on
/// a failed refresh, so it answers it for as long as the outage lasts.
pub async fn owned_lands_or_stale(
    state: &ChainIndex,
    owner: &str,
) -> Result<Arc<Vec<OwnedLand>>, String> {
    owned_lands(state, owner).await.or_else(|err| {
        state
            .graph
            .lands
            .get_stale(&owner.to_lowercase())
            .ok_or(err)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "gateway-key-0123456789abcdef";

    async fn index_over(app: axum::Router) -> (ChainIndex, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let index = ChainIndex::new(
            crate::http::Outbound::for_tests(),
            super::super::IndexSettings::for_tests(),
        );
        index.allow_loopback_for_tests();
        (
            index,
            format!("http://{addr}/api/{KEY}/subgraphs/id/collections"),
        )
    }

    #[tokio::test]
    async fn a_failed_subgraph_read_never_names_its_url() {
        let path = format!("/api/{KEY}/subgraphs/id/collections");
        let looping = axum::Router::new().route(
            &path,
            axum::routing::post({
                let path = path.clone();
                move || async move {
                    (
                        axum::http::StatusCode::TEMPORARY_REDIRECT,
                        [(axum::http::header::LOCATION, path)],
                    )
                }
            }),
        );
        let (index, url) = index_over(looping).await;
        let error = graph_query(&index, &url, "{ rarities { id } }", json!({}))
            .await
            .unwrap_err();
        assert!(!error.contains(KEY), "{error}");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let error = graph_query(
            &index,
            &format!("http://127.0.0.1:{port}{path}"),
            "{ rarities { id } }",
            json!({}),
        )
        .await
        .unwrap_err();
        assert!(!error.contains(KEY), "{error}");
        let broken = axum::Router::new().route(&path, axum::routing::post(|| async { "not json" }));
        let (index, url) = index_over(broken).await;
        let error = graph_query(&index, &url, "{ rarities { id } }", json!({}))
            .await
            .unwrap_err();
        assert!(!error.contains(KEY), "{error}");
    }

    #[test]
    fn name_owner_is_the_first_ens_holder_lowercased() {
        assert_eq!(
            parse_name_owner(&json!({ "nfts": [{ "id": "ens-1", "owner": { "id": "0xABCD" } }] }))
                .as_deref(),
            Some("0xabcd")
        );
        assert_eq!(parse_name_owner(&json!({ "nfts": [] })), None);
        assert_eq!(
            parse_name_owner(&json!({ "nfts": [{ "id": "ens-1", "owner": { "id": "" } }] })),
            None
        );
    }

    #[test]
    fn owned_lands_carry_the_old_row_columns() {
        let data = json!({ "nfts": [
            { "id": "parcel-0xF87E-5", "name": null, "contractAddress": "0xF87E", "tokenId": "5", "category": "parcel", "searchParcelX": "15", "searchParcelY": "-73",
              "transferredAt": "1693411667", "parcel": { "data": null }, "estate": null, "activeOrder": null },
            { "id": "estate-0x959e-9", "name": "Home", "contractAddress": "0x959e", "tokenId": "9", "category": "estate", "searchParcelX": null, "searchParcelY": null,
              "transferredAt": "1700000000", "parcel": null, "estate": { "data": { "description": "" } }, "activeOrder": { "price": "1000" },
              "image": "https://api.decentraland.org/v1/estates/9/map.png" },
            { "id": "parcel-0xF87E-6", "name": null, "contractAddress": "0xF87E", "tokenId": "6", "category": "parcel", "searchParcelX": "15", "searchParcelY": "-72",
              "transferredAt": "1693411667", "parcel": { "data": { "description": null } }, "estate": null, "activeOrder": null }
        ] });
        let lands = parse_owned_lands(&data);
        assert_eq!(
            lands[0],
            OwnedLand {
                contract_address: "0xf87e".into(),
                token_id: "5".into(),
                category: "parcel".into(),
                name: None,
                x: Some(15),
                y: Some(-73),
                description: None,
                price: None,
                image: None,
                transferred_at: 1693411667
            }
        );
        assert_eq!(
            lands[1],
            OwnedLand {
                contract_address: "0x959e".into(),
                token_id: "9".into(),
                category: "estate".into(),
                name: Some("Home".into()),
                x: None,
                y: None,
                description: Some(Some(String::new())),
                price: Some("1000".into()),
                image: Some("https://api.decentraland.org/v1/estates/9/map.png".into()),
                transferred_at: 1700000000
            }
        );
        assert_eq!(
            lands[2].description,
            Some(None),
            "a null description stays null"
        );
    }

    #[test]
    fn network_of_urn_follows_the_third_segment() {
        assert_eq!(
            Network::of_urn("urn:decentraland:ethereum:collections-v1:x:y"),
            Some(Network::Ethereum)
        );
        assert_eq!(
            Network::of_urn("urn:decentraland:mainnet:collections-v1:x:y"),
            Some(Network::Ethereum)
        );
        assert_eq!(
            Network::of_urn("urn:decentraland:matic:collections-v2:0xabc:1"),
            Some(Network::Matic)
        );
        assert_eq!(
            Network::of_urn("urn:decentraland:off-chain:base-avatars:eyes_00"),
            None
        );
        assert_eq!(
            Network::of_urn("urn:decentraland:matic:collections-thirdparty:tp:c:i"),
            Some(Network::Matic)
        );
        assert_eq!(Network::of_urn("nope"), None);
    }

    #[test]
    fn normalize_urn_maps_mainnet_to_ethereum() {
        assert_eq!(
            normalize_urn("urn:decentraland:mainnet:collections-v1:0xabc:hat"),
            "urn:decentraland:ethereum:collections-v1:0xabc:hat"
        );
        assert!(normalize_urn("a:ethereum:b").contains(":ethereum:"));
    }

    #[test]
    fn names_parse_the_active_order_price_when_present() {
        let data = json!({ "nfts": [
            { "id": "1", "name": "alice", "contractAddress": "0xens", "tokenId": "11", "activeOrder": { "price": "1000" } },
            { "id": "2", "name": "bob", "contractAddress": "0xens", "tokenId": "22", "activeOrder": null },
            { "id": "3", "contractAddress": "0xens", "tokenId": "33" }
        ]});
        let names = parse_names(&data);
        assert_eq!(names.len(), 2, "a row without a name is dropped");
        assert_eq!(names[0].price.as_deref(), Some("1000"));
        assert_eq!(names[1].price, None);
        assert_eq!(
            serde_json::to_value(&names[1]).unwrap(),
            json!({ "name": "bob", "contractAddress": "0xens", "tokenId": "22" })
        );
    }

    #[tokio::test]
    async fn unsafe_subgraph_urls_are_refused_before_any_request() {
        let state = ChainIndex::new(
            crate::http::Outbound::for_tests(),
            crate::IndexSettings::default(),
        );
        let err = graph_query(&state, "http://127.0.0.1:1/graphql", "{ x }", json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("not a publicly routable"), "{err}");
    }

    fn subgraph_recorder() -> dcl_metrics::PrometheusRecorder {
        dcl_metrics::Registry::new(&[FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder()
    }

    /// A subgraph whose paths answer each failure the series classify:
    /// `/flaky` a 503 on its first call then data, `/limited` a 429 to retry
    /// at once, `/stall` never.
    async fn failing_subgraph() -> String {
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicBool, Ordering};
        let answer = |body: Value| axum::routing::post(move || async move { axum::Json(body) });
        let failed_once = Arc::new(AtomicBool::new(false));
        let app = axum::Router::new()
            .route(
                "/syntax",
                answer(json!({ "errors": [{ "message": "Unexpected `}`" }] })),
            )
            .route(
                "/block",
                answer(
                    json!({ "errors": [{ "message": "Failed to decode `block.number` value" }] }),
                ),
            )
            .route("/null-data", answer(json!({ "data": null })))
            .route("/empty-data", answer(json!({ "data": {} })))
            .route(
                "/empty-errors",
                answer(json!({ "errors": [], "data": { "nfts": [] } })),
            )
            .route(
                "/flaky",
                axum::routing::post(move || async move {
                    if failed_once.swap(true, Ordering::Relaxed) {
                        axum::Json(json!({ "data": { "nfts": [] } })).into_response()
                    } else {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
                    }
                }),
            )
            .route(
                "/limited",
                axum::routing::post(|| async {
                    (
                        axum::http::StatusCode::TOO_MANY_REQUESTS,
                        [(axum::http::header::RETRY_AFTER, "0")],
                    )
                }),
            )
            .route(
                "/stall",
                axum::routing::post(std::future::pending::<axum::Json<Value>>),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        base
    }

    fn assert_rendered(rendered: &str, lines: &[String]) {
        for line in lines {
            assert!(rendered.contains(line), "missing {line}:\n{rendered}");
        }
    }

    /// The legacy subgraph series: a valid answer counts in `subgraph_ok_total`,
    /// each invalid answer in `subgraph_errors_total{kind}` as 0.1.2 classified
    /// it (`errors: []` and `data: {}` included), and each attempt in the
    /// duration histogram with its declared buckets, labelled by URL. A 503
    /// counts `unknown` and a duration for its attempt, then the retry's.
    #[tokio::test(flavor = "current_thread")]
    async fn subgraph_queries_record_the_legacy_series() {
        let recorder = subgraph_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (index, _) = test_support::index_with_names().await;
        let good = index.settings.marketplace_subgraph_url.clone().unwrap();
        graph_query(&index, &good, "{ nfts { id } }", json!({}))
            .await
            .unwrap();
        let base = failing_subgraph().await;
        for (path, kind) in [
            ("syntax", "syntax_error"),
            ("block", "invalid_block"),
            ("null-data", "unknown"),
            ("empty-data", "unknown"),
            ("empty-errors", "unknown"),
        ] {
            let url = format!("{base}/{path}");
            graph_query(&index, &url, "{ nfts { id } }", json!({}))
                .await
                .unwrap_err();
            assert_rendered(
                &handle.render(),
                &[
                    format!("subgraph_errors_total{{url=\"{url}\",kind=\"{kind}\"}} 1"),
                    format!("subgraph_query_duration_seconds_count{{url=\"{url}\"}} 1"),
                ],
            );
        }
        let flaky = format!("{base}/flaky");
        graph_query(&index, &flaky, "{ nfts { id } }", json!({}))
            .await
            .unwrap();
        let rendered = handle.render();
        assert_rendered(
            &rendered,
            &[
                format!("subgraph_ok_total{{url=\"{good}\"}} 1"),
                format!("subgraph_query_duration_seconds_count{{url=\"{good}\"}} 1"),
                format!("subgraph_query_duration_seconds_bucket{{url=\"{good}\",le=\"60\"}} 1"),
                format!("subgraph_errors_total{{url=\"{flaky}\",kind=\"unknown\"}} 1"),
                format!("subgraph_ok_total{{url=\"{flaky}\"}} 1"),
                format!("subgraph_query_duration_seconds_count{{url=\"{flaky}\"}} 2"),
            ],
        );
        assert!(
            !rendered.contains(&format!("subgraph_ok_total{{url=\"{base}/empty")),
            "{rendered}"
        );
    }

    /// Every attempt that times out counts `kind="timeout"` and its duration.
    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn timed_out_attempts_count_as_timeouts() {
        let recorder = subgraph_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (index, _) = test_support::index_with_names().await;
        let stall = format!("{}/stall", failing_subgraph().await);
        graph_query(&index, &stall, "{ nfts { id } }", json!({}))
            .await
            .unwrap_err();
        assert_rendered(
            &handle.render(),
            &[
                format!(
                    "subgraph_errors_total{{url=\"{stall}\",kind=\"timeout\"}} {RETRY_ATTEMPTS}"
                ),
                format!(
                    "subgraph_query_duration_seconds_count{{url=\"{stall}\"}} {RETRY_ATTEMPTS}"
                ),
            ],
        );
    }

    /// Every attempt the subgraph answers 429 counts `kind="rate_limited"`,
    /// through the longer ladder a rate limit gets.
    #[tokio::test(flavor = "current_thread")]
    async fn rate_limited_attempts_count_as_rate_limited() {
        let recorder = subgraph_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (index, _) = test_support::index_with_names().await;
        let limited = format!("{}/limited", failing_subgraph().await);
        graph_query(&index, &limited, "{ nfts { id } }", json!({}))
            .await
            .unwrap_err();
        let rendered = handle.render();
        assert_rendered(
            &rendered,
            &[
                format!("subgraph_errors_total{{url=\"{limited}\",kind=\"rate_limited\"}} 5"),
                format!("subgraph_query_duration_seconds_count{{url=\"{limited}\"}} 5"),
                format!("dcl_subgraph_requests_in_flight{{url=\"{limited}\"}} 0"),
            ],
        );
        assert!(!rendered.contains("kind=\"unknown\""), "{rendered}");
    }

    /// A query its caller stops waiting for still records the attempt's
    /// duration, and no error: the attempt has no outcome. The gauge counts
    /// it while it waits and releases it with the caller.
    #[tokio::test(flavor = "current_thread")]
    async fn an_abandoned_attempt_records_its_duration() {
        let recorder = subgraph_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (index, _) = test_support::index_with_names().await;
        let stall = format!("{}/stall", failing_subgraph().await);
        let in_flight = |n| format!("dcl_subgraph_requests_in_flight{{url=\"{stall}\"}} {n}");
        let mut query = Box::pin(graph_query(&index, &stall, "{ nfts { id } }", json!({})));
        tokio::time::timeout(Duration::from_millis(200), &mut query)
            .await
            .unwrap_err();
        assert_rendered(&handle.render(), &[in_flight(1)]);
        drop(query);
        let rendered = handle.render();
        assert_rendered(
            &rendered,
            &[
                format!("subgraph_query_duration_seconds_count{{url=\"{stall}\"}} 1"),
                in_flight(0),
            ],
        );
        assert!(!rendered.contains("subgraph_errors_total{"), "{rendered}");
    }

    /// A subgraph that never answers a short page costs the lambdas `/names`
    /// and `/lands` walks [`FULL_WALK_PAGES`] requests each, then they fail;
    /// an owner whose rows end is read in one request per page.
    #[tokio::test]
    async fn the_full_walks_stop_at_their_page_cap() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        async fn walks(full_pages: usize) -> (ChainIndex, Arc<AtomicUsize>) {
            let requests = Arc::new(AtomicUsize::new(0));
            let counted = requests.clone();
            let app = axum::Router::new().route(
                "/subgraph",
                axum::routing::post(move |axum::Json(body): axum::Json<Value>| async move {
                    counted.fetch_add(1, Ordering::SeqCst);
                    let from = body["variables"]["idFrom"].as_str().unwrap_or("");
                    let page: usize = from.get(..4).map_or(0, |p| p.parse().unwrap());
                    let rows = if page < full_pages { 1000 } else { 3 };
                    let nfts: Vec<Value> = (0..rows)
                        .map(
                            |row| json!({ "id": format!("{:04}-{row:04}", page + 1), "name": "n" }),
                        )
                        .collect();
                    axum::Json(json!({ "data": { "nfts": nfts } }))
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/subgraph", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let index = ChainIndex::new(
                crate::http::Outbound::for_tests(),
                super::super::IndexSettings {
                    marketplace_subgraph_url: Some(url),
                    ..super::super::IndexSettings::for_tests()
                },
            );
            index.allow_loopback_for_tests();
            (index, requests)
        }
        let owner = "0x00000000000000000000000000000000000000aa";
        let (index, requests) = walks(12).await;
        assert_eq!(all_owned_names(&index, owner).await.unwrap().len(), 12_003);
        assert_eq!(requests.swap(0, Ordering::SeqCst), 13);
        assert_eq!(owned_lands(&index, owner).await.unwrap().len(), 12_003);
        assert_eq!(requests.swap(0, Ordering::SeqCst), 13);
        let (index, requests) = walks(usize::MAX).await;
        all_owned_names(&index, owner).await.unwrap_err();
        assert_eq!(requests.swap(0, Ordering::SeqCst), FULL_WALK_PAGES);
        owned_lands(&index, owner).await.unwrap_err();
        assert_eq!(requests.swap(0, Ordering::SeqCst), FULL_WALK_PAGES);
    }

    #[test]
    fn the_url_label_drops_every_place_a_key_can_hide() {
        for (url, label) in [
            (
                "https://gateway.thegraph.com/api/example-key-123/subgraphs/id/Qm1",
                "https://gateway.thegraph.com/api/[redacted]/subgraphs/id/Qm1",
            ),
            (
                "https://api.studio.thegraph.com/query/1/names/v1",
                "https://api.studio.thegraph.com/query/1/names/v1",
            ),
            ("http://api/api/", "http://api/api/"),
            (
                "https://gateway.thegraph.com/api/subgraphs/id/Qm1",
                "https://gateway.thegraph.com/api/subgraphs/id/Qm1",
            ),
            ("http://127.0.0.1:1/subgraph", "http://127.0.0.1:1/subgraph"),
            (
                "https://api.example.com/subgraphs/name/x?api-key=example-key-123",
                "https://api.example.com/subgraphs/name/x",
            ),
            (
                "https://api.example.com/subgraphs/name/x#example-key-123",
                "https://api.example.com/subgraphs/name/x",
            ),
            (
                "https://user:example-key-123@api.example.com/subgraphs/name/x",
                "https://api.example.com/subgraphs/name/x",
            ),
            (
                "https://example-key-123@api.example.com",
                "https://api.example.com",
            ),
            (
                "https://user:example-key-123@gateway.example.com/api/example-key-123/subgraphs/id/Qm1?token=example-key-123",
                "https://gateway.example.com/api/[redacted]/subgraphs/id/Qm1",
            ),
        ] {
            assert_eq!(url_label(url), label);
        }
    }

    /// A keyed URL's series carry the redacted label and never the key.
    #[tokio::test(flavor = "current_thread")]
    async fn a_keyed_subgraph_url_never_shows_its_key() {
        let recorder = subgraph_recorder();
        let handle = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (index, _) = test_support::index_with_names().await;
        let app = axum::Router::new().route(
            "/api/{key}/subgraphs/id/names",
            axum::routing::post(|| async { axum::Json(json!({ "data": { "nfts": [] } })) }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let keyed = format!(
            "http://{}/api/example-key-123/subgraphs/id/names",
            listener.local_addr().unwrap()
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        graph_query(&index, &keyed, "{ nfts { id } }", json!({}))
            .await
            .unwrap();
        let rendered = handle.render();
        let redacted = keyed.replace("example-key-123", "[redacted]");
        assert_rendered(
            &rendered,
            &[format!("subgraph_ok_total{{url=\"{redacted}\"}} 1")],
        );
        assert!(!rendered.contains("example-key-123"), "{rendered}");
    }

    #[tokio::test]
    async fn name_owners_answers_many_names_in_one_query_without_caching() {
        let (index, names) = test_support::index_with_names().await;
        let holder =
            crate::shared::identity::Address::parse("0x00000000000000000000000000000000000000aa")
                .unwrap();
        names.set(&holder, "Alpha");
        let asked = ["alpha".to_string(), "BETA".to_string()];
        let owners = name_owners(&index, &asked).await.unwrap();
        assert_eq!(owners.len(), 2);
        assert_eq!(owners["alpha"].as_deref(), Some(holder.as_str()));
        assert_eq!(owners["beta"], None);
        assert!(
            index.graph.name_owner.is_empty(),
            "the admission memo is untouched"
        );
    }
}

/// A loopback marketplace subgraph answering the `names` query from a
/// mutable registry: the name authority of the worlds tests (the old tests
/// seeded squid's `ens`/`nft` tables).
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::unwrap_used, reason = "test support")]
pub mod test_support {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use crate::http::Outbound;
    use crate::shared::identity::Address;
    use crate::{ChainIndex, IndexSettings};
    use axum::Router;
    use axum::extract::State;
    use axum::response::IntoResponse;
    use axum::routing::post;
    use serde_json::{Value, json};

    /// Owner address -> labels.
    #[derive(Clone, Default)]
    pub struct Names(Arc<Mutex<HashMap<String, Vec<String>>>>);

    impl Names {
        pub fn set(&self, owner: &Address, label: &str) {
            self.0
                .lock()
                .unwrap()
                .entry(owner.as_str().to_string())
                .or_default()
                .push(label.to_string());
        }
        /// Makes `owner` the label's only holder.
        pub fn transfer(&self, owner: &Address, label: &str) {
            for labels in self.0.lock().unwrap().values_mut() {
                labels.retain(|l| !l.eq_ignore_ascii_case(label));
            }
            self.set(owner, label);
        }

        #[cfg(test)]
        fn holders(&self, label: &str) -> Vec<String> {
            let mut holders: Vec<String> = self
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, labels)| labels.iter().any(|l| l.eq_ignore_ascii_case(label)))
                .map(|(owner, _)| owner.clone())
                .collect();
            holders.sort();
            holders
        }
        pub fn forget(&self, owner: &Address) {
            self.0.lock().unwrap().remove(owner.as_str());
        }
    }

    async fn answer(
        State(names): State<Names>,
        axum::Json(body): axum::Json<Value>,
    ) -> axum::response::Response {
        let query = body["query"].as_str().unwrap_or("");
        let nfts: Vec<Value> = if query.contains("nameOwners(") {
            if !body["variables"]["idFrom"]
                .as_str()
                .unwrap_or("")
                .is_empty()
            {
                return axum::Json(json!({ "data": { "nfts": [] } })).into_response();
            }
            let wanted: Vec<String> = body["variables"]["names"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect();
            let registry = names.0.lock().unwrap();
            let mut out: Vec<Value> = registry
                .iter()
                .flat_map(|(owner, labels)| {
                    labels
                        .iter()
                        .map(|l| l.to_lowercase())
                        .filter(|l| wanted.contains(l))
                        .map(move |l| json!({ "id": format!("0xname-{l}-{owner}"), "searchText": l, "owner": { "id": owner } }))
                })
                .collect();
            out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
            out
        } else if query.contains("nameOwner(") {
            let name = body["variables"]["name"]
                .as_str()
                .unwrap_or("")
                .to_lowercase();
            let registry = names.0.lock().unwrap();
            let mut owners: Vec<&String> = registry
                .iter()
                .filter(|(_, labels)| labels.iter().any(|l| l.eq_ignore_ascii_case(&name)))
                .map(|(owner, _)| owner)
                .collect();
            owners.sort();
            owners
                .first()
                .map(|owner| {
                    vec![json!({ "id": format!("0xname-{name}"), "owner": { "id": owner } })]
                })
                .unwrap_or_default()
        } else if query.contains("names(") {
            let owner = body["variables"]["owner"]
                .as_str()
                .unwrap_or("")
                .to_lowercase();
            names
                .0
                .lock()
                .unwrap()
                .get(&owner)
                .map(|labels| {
                    labels
                        .iter()
                        .enumerate()
                        .map(|(i, l)| json!({ "id": format!("0xname-{owner}-{i}"), "name": l, "contractAddress": "0xregistrar", "tokenId": i.to_string(), "activeOrder": null }))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        axum::Json(json!({ "data": { "nfts": nfts } })).into_response()
    }

    pub async fn fake_names_subgraph(names: Names) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        serve_names(listener, names)
    }

    fn serve_names(listener: tokio::net::TcpListener, names: Names) -> String {
        let app = Router::new()
            .route("/subgraph", post(answer))
            .with_state(names);
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}/subgraph")
    }

    /// A chain index whose only reader is the fake, plus its registry.
    pub async fn index_with_names() -> (Arc<ChainIndex>, Names) {
        let names = Names::default();
        let subgraph = fake_names_subgraph(names.clone()).await;
        (names_index(subgraph), names)
    }

    /// A chain index reading `names`, built from a synchronous caller inside
    /// a Tokio runtime.
    pub fn index_reading(names: Names) -> Arc<ChainIndex> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let listener = tokio::net::TcpListener::from_std(listener).unwrap();
        names_index(serve_names(listener, names))
    }

    fn names_index(subgraph: String) -> Arc<ChainIndex> {
        let settings = IndexSettings {
            marketplace_subgraph_url: Some(subgraph),
            eth_network: "mainnet".to_string(),
            ..IndexSettings::default()
        };
        let index = ChainIndex::new(Outbound::for_tests(), settings);
        index.allow_loopback_for_tests();
        Arc::new(index)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn address(byte: char) -> Address {
            Address::parse(&format!("0x{}", byte.to_string().repeat(40))).unwrap()
        }

        #[test]
        fn transfer_leaves_the_new_owner_as_the_only_holder() {
            let names = Names::default();
            let (previous, current) = (address('a'), address('b'));
            names.set(&previous, "label");
            names.set(&previous, "kept");
            names.transfer(&current, "LABEL");
            assert_eq!(names.holders("label"), vec![current.as_str().to_string()]);
            assert_eq!(names.holders("kept"), vec![previous.as_str().to_string()]);
        }

        #[test]
        fn set_adds_a_holder() {
            let names = Names::default();
            names.set(&address('a'), "label");
            names.set(&address('b'), "label");
            assert_eq!(names.holders("label").len(), 2);
        }
    }
}
