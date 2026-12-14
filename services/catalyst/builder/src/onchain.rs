//! The curation console's under-review listing: the completed, unapproved
//! Polygon collections of the shop's catalogue (`shop.collections`, read by
//! shared SQL and never written here), each with the newest committee
//! curation the collections index has settled
//! ([`crate::chain_index::curations`]), and the committee member row (its
//! committee is [`crate::committee`]'s). The listing is read only where that
//! index serves the catalogue, at its published fold and in one snapshot, so
//! the rows and their curations are one answer.

use serde::Serialize;
use sqlx::PgPool;

use chrono::{DateTime, Utc};

use crate::chain_index::catalogue::read_snapshot;
use crate::chain_index::curations::{self, CurationsError, Newest};
use crate::chain_state;

use super::http::iso_timestamp_opt;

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
/// not in the Polygon catalogue).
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

pub(crate) const MAX_REVIEW_ROWS: i64 = 1000;

/// How many of the collections a request lists without a curation its one
/// warning names.
const FIRST_UNSETTLED_LOGGED: usize = 5;

/// The catalogue's collections under review, newest first, ties by contract
/// address, at most [`MAX_REVIEW_ROWS`] of them.
const QUEUE_SQL: &str = "SELECT contract_address, name, creator, items_count, created_at, reviewed_at \
     FROM shop.collections WHERE network = 'matic' AND is_completed AND NOT is_approved \
     ORDER BY created_at DESC, contract_address COLLATE \"C\" LIMIT $1";

#[derive(Debug, sqlx::FromRow)]
struct QueueRow {
    contract_address: String,
    name: String,
    creator: String,
    items_count: i32,
    created_at: i64,
    reviewed_at: i64,
}

impl From<&crate::committee::Member> for CommitteeMemberOut {
    fn from(member: &crate::committee::Member) -> Self {
        Self {
            address: member.address.clone(),
            name: short_address(&member.address),
        }
    }
}

/// The queue `GET /v1/collections/curation` lists, or `None` when this node
/// cannot list it: the collections mirror serves the Polygon catalogue, the
/// collections index cannot describe it for the node's chain, or the read
/// failed. Every row is a collection the catalogue holds completed and
/// unapproved, with the newest curation the index settled at its published
/// fold; one whose curations are not all settled is listed without a
/// curation, as one never curated is, and one warning per request names
/// how many.
///
/// The index's curation history is repaired collection by collection, so a
/// collection the repair has not finished reads unknown and is listed
/// without a curation rather than with a wrong one
/// ([`curations::RepairCounts`]).
pub async fn collections_under_review(
    pool: &PgPool,
    clock: &chain_state::Clock,
    chain_id: i64,
) -> Option<Vec<ReviewRowOut>> {
    match queue(pool, clock, chain_id).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %error,
                "builder curation queue: the catalogue read failed; answering the committee alone"
            );
            None
        }
    }
}

async fn queue(
    pool: &PgPool,
    clock: &chain_state::Clock,
    chain_id: i64,
) -> Result<Option<Vec<ReviewRowOut>>, CurationsError> {
    let mut tx = read_snapshot(pool).await?;
    let Some(through) = chain_state::index_fold(&mut tx, clock, chain_id).await else {
        return Ok(None);
    };
    let rows: Vec<QueueRow> = sqlx::query_as(QUEUE_SQL)
        .bind(MAX_REVIEW_ROWS)
        .fetch_all(&mut *tx)
        .await?;
    if rows.len() == usize::try_from(MAX_REVIEW_ROWS).unwrap_or(usize::MAX) {
        tracing::warn!(
            bound = MAX_REVIEW_ROWS,
            "builder curation queue: the backlog fills the listing bound; the collections waiting \
             longest are left out"
        );
    }
    let asked: Vec<String> = rows.iter().map(|r| r.contract_address.clone()).collect();
    let mut latest = curations::latest_curations(&mut tx, chain_id, &asked, through).await?;
    let mut unsettled: Vec<String> = Vec::new();
    let listed: Vec<ReviewRowOut> = rows
        .into_iter()
        .map(|row| {
            let newest = latest.remove(&row.contract_address);
            if matches!(newest, Some(Newest::Unknown)) {
                unsettled.push(row.contract_address.clone());
            }
            review_row_out(row, newest)
        })
        .collect();
    if !unsettled.is_empty() {
        tracing::warn!(
            collections = unsettled.len(),
            first = ?&unsettled[..unsettled.len().min(FIRST_UNSETTLED_LOGGED)],
            "builder curation queue: the collections index has not settled every curation of these \
             collections; they are listed without one"
        );
    }
    Ok(Some(listed))
}

fn to_time(secs: i64) -> Option<DateTime<Utc>> {
    (secs > 0)
        .then_some(secs)
        .and_then(|secs| DateTime::from_timestamp(secs, 0))
}

fn short_address(addr: &str) -> String {
    if addr.len() >= 10 {
        format!("{}\u{2026}{}", &addr[..6], &addr[addr.len() - 4..])
    } else {
        addr.to_string()
    }
}

fn review_row_out(row: QueueRow, newest: Option<Newest>) -> ReviewRowOut {
    let curated = match newest {
        Some(Newest::Curated(curation)) => Some(curation),
        Some(Newest::Uncurated | Newest::Unknown) | None => None,
    };
    let curation = curated.map(|curation| ReviewCurationOut {
        assignee: curation.curator.to_ascii_lowercase(),
        collection_id: row.contract_address.clone(),
        created_at: to_time(curation.timestamp),
        id: curation.id,
        status: if curation.is_approved {
            CurationStatus::Approved
        } else {
            CurationStatus::Rejected
        },
        updated_at: to_time(curation.timestamp),
    });

    ReviewRowOut {
        created_at: to_time(row.created_at),
        has_reviews: curation.is_some(),
        curation,
        id: row.contract_address,
        is_approved: false,
        is_programmatic: false,
        item_count: row.items_count,
        name: row.name,
        owner: Some(row.creator),
        reviewed_at: to_time(row.reviewed_at),
        status: CollectionStatus::UnderReview,
        kind: CollectionType::Standard,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn queue_row() -> QueueRow {
        QueueRow {
            contract_address: "0xc0ffee".into(),
            name: "Hats".into(),
            creator: "0xcreator".into(),
            items_count: 3,
            created_at: 1_700_000_000,
            reviewed_at: 0,
        }
    }

    fn curation() -> Newest {
        Newest::Curated(curations::Curation {
            id: "cur-1".into(),
            collection: "0xc0ffee".into(),
            curator: "0xCurator".into(),
            is_approved: false,
            timestamp: 1_700_000_200,
        })
    }

    #[test]
    fn review_row_wire_bytes_match_the_old_json_macro() {
        let old = json!({
            "id": "0xc0ffee",
            "name": "Hats",
            "type": "standard",
            "is_programmatic": false,
            "status": "under_review",
            "is_approved": false,
            "has_reviews": true,
            "item_count": 3,
            "owner": "0xcreator",
            "created_at": "2023-11-14T22:13:20.000Z",
            "reviewed_at": Value::Null,
            "curation": {
                "id": "cur-1",
                "collection_id": "0xc0ffee",
                "assignee": "0xcurator",
                "status": "rejected",
                "created_at": "2023-11-14T22:16:40.000Z",
                "updated_at": "2023-11-14T22:16:40.000Z",
            },
        });
        assert_eq!(
            serde_json::to_value(review_row_out(queue_row(), Some(curation()))).unwrap(),
            old
        );

        for unreviewed in [Some(Newest::Uncurated), Some(Newest::Unknown), None] {
            let row = serde_json::to_value(review_row_out(queue_row(), unreviewed)).unwrap();
            assert_eq!(row["curation"], Value::Null);
            assert_eq!(row["has_reviews"], json!(false));
        }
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
}
