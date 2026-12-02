//! The curation console's under-review listing, read from the L1/L2
//! collections subgraphs (`marketplace::graph`, the ONE guarded client with
//! its retry ladder and body cap) in the squid's `ReviewRow` shape, and the
//! committee member row (its committee is [`crate::committee`]'s). The
//! listing merges both networks' rows, so a node that does not read both
//! collections subgraphs lists nothing.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{Value, json};

use crate::chain_index::ChainIndex;
use crate::chain_index::graph::{THE_GRAPH_PAGE_SIZE, graph_query};

use chrono::{DateTime, Utc};

use super::http::{ApiError, iso_timestamp_opt};

/// A full subgraph page, the length a walk reads as "there may be more".
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "THE_GRAPH_PAGE_SIZE is the constant 1000"
)]
const PAGE_SIZE: usize = THE_GRAPH_PAGE_SIZE as usize;

/// Collection/item sync status served on curation and on-chain rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "builder/", rename_all = "snake_case")
)]
pub enum CollectionStatus {
    Synced,
    UnderReview,
    Unsynced,
}

/// The only collection type this reader serves (third-party collections are
/// not indexed by the collections subgraphs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "builder/", rename_all = "snake_case")
)]
pub enum CollectionType {
    Standard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(
    feature = "ts",
    derive(ts_rs::TS),
    ts(export, export_to = "builder/", rename_all = "snake_case")
)]
pub enum CurationStatus {
    Approved,
    Rejected,
}

/// Member of the curation committee (`GET /v1/collections/curation`).
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "builder/"))]
pub struct CommitteeMemberOut {
    pub address: String,
    pub name: String,
}

/// Latest curation attached to a collection under review.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "builder/"))]
pub struct ReviewCurationOut {
    pub assignee: String,
    pub collection_id: String,
    #[serde(serialize_with = "iso_timestamp_opt")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub created_at: Option<DateTime<Utc>>,
    pub id: String,
    pub status: CurationStatus,
    #[serde(serialize_with = "iso_timestamp_opt")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub updated_at: Option<DateTime<Utc>>,
}

/// Row of the `collections` list in `GET /v1/collections/curation`.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export, export_to = "builder/"))]
pub struct ReviewRowOut {
    #[serde(serialize_with = "iso_timestamp_opt")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub created_at: Option<DateTime<Utc>>,
    pub curation: Option<ReviewCurationOut>,
    pub has_reviews: bool,
    pub id: String,
    pub is_approved: bool,
    pub is_programmatic: bool,
    pub item_count: i32,
    pub name: String,
    pub owner: Option<String>,
    #[serde(serialize_with = "iso_timestamp_opt")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub reviewed_at: Option<DateTime<Utc>>,
    pub status: CollectionStatus,
    #[serde(rename = "type")]
    pub kind: CollectionType,
}

const MAX_REVIEW_ROWS: usize = 1000;
/// Collections per `collection_in` chunk of the latest-curation lookup.
const CURATION_CHUNK: usize = 100;
/// The largest `skip` The Graph serves, which bounds every paged read here.
const MAX_SKIP: usize = 5_000;
pub const MARKETPLACE_DOWN: &str = "marketplace data unavailable";

/// The two collections subgraphs, with the squid's `Network` spelling the
/// old rows carried.
#[derive(Clone, Copy)]
struct Reader {
    url_of: fn(&ChainIndex) -> Option<&str>,
}

const READERS: [Reader; 2] = [
    Reader {
        url_of: |s| s.settings.eth_collections_subgraph_url.as_deref(),
    },
    Reader {
        url_of: |s| s.settings.matic_collections_subgraph_url.as_deref(),
    },
];

/// Whether `market` reads both collections subgraphs. The curation queue
/// merges both networks' rows, so a node with one reader (an operator
/// blanked the other URL) would answer the other network's rows as missing:
/// it answers no queue at all instead.
pub fn configured(market: Option<&ChainIndex>) -> bool {
    market.is_some_and(|m| READERS.iter().all(|r| (r.url_of)(m).is_some()))
}

fn upstream(e: String) -> ApiError {
    tracing::warn!(error = %e, "collections subgraph read failed");
    ApiError::bad_gateway(MARKETPLACE_DOWN)
}

#[derive(Debug)]
struct DbCollection {
    id: String,
    creator: Option<String>,
    name: Option<String>,
    items_count: Option<i32>,
    is_completed: Option<bool>,
    is_approved: Option<bool>,
    created_at: Option<i64>,
    reviewed_at: Option<i64>,
}

#[derive(Debug)]
struct DbReviewRow {
    id: String,
    name: Option<String>,
    creator: Option<String>,
    items_count: Option<i32>,
    is_completed: Option<bool>,
    is_approved: Option<bool>,
    created_at: Option<i64>,
    reviewed_at: Option<i64>,
    cur_id: Option<String>,
    cur_is_approved: Option<bool>,
    cur_curator: Option<String>,
    cur_timestamp: Option<i64>,
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn opt_int(v: &Value, key: &str) -> Option<i64> {
    match v.get(key)? {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

fn parse_collection(v: &Value) -> Option<DbCollection> {
    Some(DbCollection {
        id: v.get("id")?.as_str()?.to_string(),
        creator: opt_str(v, "creator"),
        name: opt_str(v, "name"),
        items_count: opt_int(v, "itemsCount").and_then(|n| i32::try_from(n).ok()),
        is_completed: opt_bool(v, "isCompleted"),
        is_approved: opt_bool(v, "isApproved"),
        created_at: opt_int(v, "createdAt"),
        reviewed_at: opt_int(v, "reviewedAt"),
    })
}

const UNDER_REVIEW_QUERY: &str = "query underReview($first: Int!, $skip: Int!) {\
  collections(first: $first, skip: $skip, where: { isCompleted: true, isApproved: false }, orderBy: createdAt, orderDirection: desc) {\
    id name creator itemsCount isCompleted isApproved createdAt reviewedAt\
  }\
}";

const LATEST_CURATIONS_QUERY: &str = "query latestCurations($ids: [String!]!, $first: Int!, $skip: Int!) {\
  curations(first: $first, skip: $skip, where: { collection_in: $ids }, orderBy: timestamp, orderDirection: desc) {\
    id isApproved timestamp curator { id } collection { id }\
  }\
}";

/// `data[key]` as the array the query asked for: a missing or non-array
/// field is an upstream failure, never an empty list, so a queue built from
/// it is known.
fn required_list<'a>(data: &'a Value, key: &str) -> Result<&'a Vec<Value>, ApiError> {
    data.get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| upstream(format!("the collections subgraph answered no `{key}` list")))
}

impl From<&crate::committee::Member> for CommitteeMemberOut {
    fn from(member: &crate::committee::Member) -> Self {
        Self {
            address: member.address.clone(),
            name: short_address(&member.address),
        }
    }
}

/// The completed, unapproved collections, newest first and at most
/// [`MAX_REVIEW_ROWS`] of them, each with its latest curation. Both reads
/// page the subgraph: the collections until that bound, each chunk's
/// curations until every collection of the chunk has one. Neither asks past
/// [`MAX_SKIP`], so a collection whose latest curation lies beyond its
/// chunk's first [`MAX_SKIP`] curations reads as never reviewed.
pub async fn collections_under_review(market: &ChainIndex) -> Result<Vec<ReviewRowOut>, ApiError> {
    let mut rows: Vec<DbReviewRow> = Vec::new();
    for reader in &READERS {
        let Some(url) = (reader.url_of)(market) else {
            continue;
        };
        let mut collections: Vec<DbCollection> = Vec::new();
        let mut read = 0;
        let mut more = false;
        while read < MAX_REVIEW_ROWS.min(MAX_SKIP) {
            let data = graph_query(
                market,
                url,
                UNDER_REVIEW_QUERY,
                json!({ "first": THE_GRAPH_PAGE_SIZE, "skip": read }),
            )
            .await
            .map_err(upstream)?;
            let page = required_list(&data, "collections")?;
            let full = page.len() == PAGE_SIZE;
            read += page.len();
            for v in page {
                collections.push(parse_collection(v).ok_or_else(|| {
                    upstream("the collections subgraph answered a collection without its id".into())
                })?);
            }
            more = full;
            if !full {
                break;
            }
        }
        if more {
            tracing::warn!(
                read,
                bound = MAX_REVIEW_ROWS.min(MAX_SKIP),
                "builder curation queue: the under-review listing stopped at its bound; older collections are left out"
            );
        }
        let ids: Vec<&str> = collections.iter().map(|c| c.id.as_str()).collect();
        let mut latest: BTreeMap<String, Value> = BTreeMap::new();
        for chunk in ids.chunks(CURATION_CHUNK) {
            let mut skip = 0;
            let mut named: BTreeSet<&str> = BTreeSet::new();
            while named.len() < chunk.len() && skip < MAX_SKIP {
                let data = graph_query(
                    market,
                    url,
                    LATEST_CURATIONS_QUERY,
                    json!({ "ids": chunk, "first": THE_GRAPH_PAGE_SIZE, "skip": skip }),
                )
                .await
                .map_err(upstream)?;
                let page = required_list(&data, "curations")?;
                let full = page.len() == PAGE_SIZE;
                skip += page.len();
                for cur in page {
                    let collection = cur
                        .get("collection")
                        .and_then(|c| c.get("id"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            upstream(
                                "the collections subgraph answered a curation without its collection id"
                                    .into(),
                            )
                        })?;
                    if let Some(id) = chunk.iter().find(|id| **id == collection) {
                        named.insert(id);
                    }
                    latest
                        .entry(collection.to_string())
                        .or_insert_with(|| cur.clone());
                }
                if !full {
                    break;
                }
            }
            if named.len() < chunk.len() && skip >= MAX_SKIP {
                tracing::warn!(
                    unnamed = chunk.len() - named.len(),
                    skip,
                    "builder curation queue: a chunk's curations passed the subgraph's skip bound; those collections read as never reviewed"
                );
            }
        }
        for c in collections {
            let cur = latest.get(&c.id);
            rows.push(DbReviewRow {
                cur_id: cur.and_then(|cur| opt_str(cur, "id")),
                cur_is_approved: cur.and_then(|cur| opt_bool(cur, "isApproved")),
                cur_curator: cur
                    .and_then(|cur| cur.get("curator"))
                    .and_then(|c| opt_str(c, "id")),
                cur_timestamp: cur.and_then(|cur| opt_int(cur, "timestamp")),
                id: c.id,
                name: c.name,
                creator: c.creator,
                items_count: c.items_count,
                is_completed: c.is_completed,
                is_approved: c.is_approved,
                created_at: c.created_at,
                reviewed_at: c.reviewed_at,
            });
        }
    }
    rows.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    if rows.len() > MAX_REVIEW_ROWS {
        tracing::warn!(
            read = rows.len(),
            bound = MAX_REVIEW_ROWS,
            "builder curation queue: the readers answered more collections than the queue holds; the oldest are left out"
        );
    }
    rows.truncate(MAX_REVIEW_ROWS);
    Ok(rows.into_iter().map(review_row_out).collect())
}

fn to_time(secs: Option<i64>) -> Option<DateTime<Utc>> {
    secs.filter(|s| *s > 0)
        .and_then(|s| DateTime::from_timestamp(s, 0))
}

fn status_of(is_published: bool, is_approved: bool) -> CollectionStatus {
    if is_approved {
        CollectionStatus::Synced
    } else if is_published {
        CollectionStatus::UnderReview
    } else {
        CollectionStatus::Unsynced
    }
}

fn short_address(addr: &str) -> String {
    if addr.len() >= 10 {
        format!("{}\u{2026}{}", &addr[..6], &addr[addr.len() - 4..])
    } else {
        addr.to_string()
    }
}

fn review_row_out(r: DbReviewRow) -> ReviewRowOut {
    let collection_id = r.id.clone();
    let is_completed = r.is_completed.unwrap_or(false);
    let is_approved = r.is_approved.unwrap_or(false);

    let curator = r
        .cur_curator
        .as_deref()
        .map(|c| c.split('-').next().unwrap_or(c).trim().to_ascii_lowercase());

    let curation = match (r.cur_id.as_ref(), curator) {
        (Some(cid), Some(addr)) => Some(ReviewCurationOut {
            assignee: addr,
            collection_id,
            created_at: to_time(r.cur_timestamp),
            id: cid.clone(),
            status: if r.cur_is_approved.unwrap_or(false) {
                CurationStatus::Approved
            } else {
                CurationStatus::Rejected
            },
            updated_at: to_time(r.cur_timestamp),
        }),
        _ => None,
    };

    ReviewRowOut {
        created_at: to_time(r.created_at),
        curation,
        has_reviews: r.cur_id.is_some(),
        id: r.id,
        is_approved,
        is_programmatic: false,
        item_count: r.items_count.unwrap_or(0),
        name: r.name.unwrap_or_default(),
        owner: r.creator,
        reviewed_at: to_time(r.reviewed_at),
        status: status_of(is_completed, is_approved),
        kind: CollectionType::Standard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_review_row(with_curation: bool) -> DbReviewRow {
        DbReviewRow {
            id: "0xc0ffee".into(),
            name: Some("Hats".into()),
            creator: Some("0xcreator".into()),
            items_count: Some(3),
            is_completed: Some(true),
            is_approved: Some(false),
            created_at: Some(1_700_000_000),
            reviewed_at: None,
            cur_id: with_curation.then(|| "cur-1".into()),
            cur_is_approved: with_curation.then_some(false),
            cur_curator: with_curation.then(|| "0xCurator-0".into()),
            cur_timestamp: with_curation.then_some(1_700_000_200),
        }
    }

    fn iso_of(secs: Option<i64>) -> Value {
        match secs {
            Some(1_700_000_000) => json!("2023-11-14T22:13:20.000Z"),
            Some(1_700_000_100) => json!("2023-11-14T22:15:00.000Z"),
            Some(1_700_000_200) => json!("2023-11-14T22:16:40.000Z"),
            None => Value::Null,
            Some(other) => panic!("no fixture date for {other}"),
        }
    }

    #[test]
    fn review_row_wire_bytes_match_the_old_json_macro() {
        let r = db_review_row(true);
        let old = json!({
            "id": r.id,
            "name": r.name.clone().unwrap_or_default(),
            "type": "standard",
            "is_programmatic": false,
            "status": "under_review",
            "is_approved": false,
            "has_reviews": true,
            "item_count": r.items_count.unwrap_or(0),
            "owner": r.creator,
            "created_at": iso_of(r.created_at),
            "reviewed_at": iso_of(r.reviewed_at),
            "curation": {
                "id": "cur-1",
                "collection_id": r.id,
                "assignee": "0xcurator",
                "status": "rejected",
                "created_at": iso_of(r.cur_timestamp),
                "updated_at": iso_of(r.cur_timestamp),
            },
        });
        assert_eq!(
            serde_json::to_value(review_row_out(db_review_row(true))).unwrap(),
            old
        );

        let no_curation = serde_json::to_value(review_row_out(db_review_row(false))).unwrap();
        assert_eq!(no_curation["curation"], Value::Null);
        assert_eq!(no_curation["has_reviews"], json!(false));
    }

    #[test]
    fn committee_member_wire_bytes_match_the_old_json_macro() {
        let member = CommitteeMemberOut {
            address: "0xabcdef0123456789abcdef0123456789abcdef01".into(),
            name: short_address("0xabcdef0123456789abcdef0123456789abcdef01"),
        };
        let old = json!({
            "address": "0xabcdef0123456789abcdef0123456789abcdef01",
            "name": "0xabcd\u{2026}ef01",
        });
        assert_eq!(serde_json::to_value(&member).unwrap(), old);
        let from_reader = CommitteeMemberOut::from(&crate::committee::Member {
            id: "0xabcdef0123456789abcdef0123456789abcdef01".into(),
            address: "0xabcdef0123456789abcdef0123456789abcdef01".into(),
        });
        assert_eq!(serde_json::to_value(&from_reader).unwrap(), old);
    }

    #[test]
    fn subgraph_rows_parse_into_the_squid_shapes() {
        let c = parse_collection(&json!({ "id": "0xc0ffee", "owner": "0xo", "creator": "0xc", "name": "Hats", "urn": "urn:x", "itemsCount": 3,
                     "isCompleted": true, "isApproved": false, "createdAt": "1700000000", "updatedAt": 1700000100, "reviewedAt": "0" }))
        .unwrap();
        assert_eq!(
            (c.items_count, c.is_completed, c.created_at, c.reviewed_at),
            (Some(3), Some(true), Some(1_700_000_000), Some(0))
        );
        assert!(parse_collection(&json!({ "name": "no id" })).is_none());
    }

    /// A Polygon collections subgraph with `collections` collections under
    /// review, where the first collection of every `collection_in` chunk
    /// carries a full page of curations and each of the others one older.
    async fn under_review_subgraph(
        collections: usize,
        curations_honour_skip: bool,
    ) -> std::sync::Arc<ChainIndex> {
        let answer = move |axum::Json(body): axum::Json<Value>| async move {
            let read = |key: &str| {
                body["variables"][key]
                    .as_u64()
                    .map_or(0, crate::shared::casts::to_usize)
            };
            let (first, skip) = (read("first"), read("skip"));
            if body["query"]
                .as_str()
                .is_some_and(|q| q.contains("underReview"))
            {
                let page: Vec<Value> = (0..collections)
                    .skip(skip)
                    .take(first)
                    .map(|n| {
                        json!({
                            "id": format!("0xc{n:04}"), "name": format!("Collection {n}"),
                            "creator": "0xcreator", "itemsCount": 1,
                            "isCompleted": true, "isApproved": false,
                            "createdAt": (2_000_000 - n).to_string(), "reviewedAt": "0",
                        })
                    })
                    .collect();
                return axum::Json(json!({ "data": { "collections": page } }));
            }
            let ids: Vec<String> = body["variables"]["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|id| id.as_str().unwrap().to_string())
                .collect();
            let mut rows: Vec<Value> = Vec::new();
            for (n, id) in ids.iter().enumerate() {
                let count = if n == 0 { PAGE_SIZE } else { 1 };
                for k in 0..count {
                    let timestamp = if n == 0 { 1_000_000 - k } else { 1_000 - n };
                    rows.push(json!({
                        "id": format!("cur-{id}-{k}"), "isApproved": false,
                        "timestamp": timestamp.to_string(),
                        "curator": { "id": "0xcurator" }, "collection": { "id": id },
                    }));
                }
            }
            let from = if curations_honour_skip { skip } else { 0 };
            let page: Vec<Value> = rows.into_iter().skip(from).take(first).collect();
            axum::Json(json!({ "data": { "curations": page } }))
        };
        let app = axum::Router::new().route("/subgraph", axum::routing::post(answer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let index = crate::tests::support::market_without_db(crate::chain_index::IndexSettings {
            matic_collections_subgraph_url: Some(format!("http://{addr}/subgraph")),
            ..crate::chain_index::IndexSettings::for_tests()
        });
        index.allow_loopback_for_tests();
        index
    }

    #[tokio::test]
    async fn the_queue_names_the_latest_curation_of_a_collection_past_the_first_page() {
        let market = under_review_subgraph(150, true).await;
        let rows = collections_under_review(&market).await.unwrap();
        assert_eq!(rows.len(), 150);
        let without: Vec<&str> = rows
            .iter()
            .filter(|row| row.curation.is_none())
            .map(|row| row.id.as_str())
            .collect();
        assert!(
            without.is_empty(),
            "collections read as unreviewed: {without:?}"
        );
    }

    #[tokio::test]
    async fn the_queue_stops_paging_a_subgraph_that_answers_one_page_forever() {
        let market = under_review_subgraph(150, false).await;
        let rows = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            collections_under_review(&market),
        )
        .await
        .expect("the paged reads are bounded")
        .unwrap();
        assert_eq!(rows.len(), 150);
        assert!(rows.iter().any(|row| row.curation.is_some()));
    }

    #[tokio::test]
    async fn the_curation_queue_needs_both_collections_readers() {
        let market = crate::tests::support::market_without_db(
            crate::chain_index::IndexSettings::for_tests(),
        );
        assert!(!configured(Some(&market)));
        assert!(!configured(None));
        for (eth, matic) in [(true, false), (false, true)] {
            let one = crate::tests::support::market_without_db(crate::chain_index::IndexSettings {
                eth_collections_subgraph_url: eth.then(|| "https://eth.invalid".to_string()),
                matic_collections_subgraph_url: matic.then(|| "https://matic.invalid".to_string()),
                ..crate::chain_index::IndexSettings::for_tests()
            });
            assert!(
                !configured(Some(&one)),
                "one reader of two: eth {eth}, matic {matic}"
            );
        }
        let both = crate::tests::support::market_without_db(crate::chain_index::IndexSettings {
            eth_collections_subgraph_url: Some("https://eth.invalid".to_string()),
            matic_collections_subgraph_url: Some("https://matic.invalid".to_string()),
            ..crate::chain_index::IndexSettings::for_tests()
        });
        assert!(configured(Some(&both)));
        assert!(collections_under_review(&market).await.unwrap().is_empty());
    }
}
