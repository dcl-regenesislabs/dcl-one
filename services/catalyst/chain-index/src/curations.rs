//! The committee curations of the Polygon collections, as the collections
//! subgraph records them (`Curation`), read from the collections index's log
//! (`shop.collection_event`) and the transactions behind it
//! (`shop.collection_event_tx`).
//!
//! The subgraph records a curation for a committee transaction in two ways:
//!
//! - a `SetApproved` before the block where item rescues started
//!   ([`rescue_start`]), approved or not as the event sets it;
//! - from that block on, a `RescueItem` of new content: the item exists (an
//!   earlier `AddItem` created it; a rescue alone creates nothing) and its
//!   content hash, as its last earlier `AddItem` or `RescueItem` left it,
//!   differs from the event's. Every `RescueItem` at that exact block
//!   counts. Either one is an approval.
//!
//! The transaction must call the committee ([`curator_of`]). The curator is
//! its sender for a direct `manageCollection`, else the meta-transaction's
//! signer. The id is `collection-txHash-logIndex`, and the time is the block's.
//!
//! The walk keeps each `SetApproved` and `RescueItem` log's transaction hash
//! with the event, and the collections gate resolves the curator from the
//! transaction ([`committee_call`]): an event is settled once its transaction
//! names a curator, or is proven to call no committee function (`strict`). A
//! committee call the rule names no curator for, or an answer that proves
//! nothing, leaves it unsettled; so does a NULL curator resolved before the
//! strict rule, until the gate checks it again. A read answers each
//! collection on its own: its curations once every such event of it is
//! settled, unknown until then ([`curations`], [`latest_curations`]).

use std::collections::HashMap;

use sqlx::{PgConnection, Row};

/// The block where the subgraph switched from `SetApproved` to `RescueItem`
/// curations on Polygon (137) and Amoy (80002). On any other chain it never
/// switches: `i32::MAX`, as the subgraph defaults.
pub fn rescue_start(chain_id: i64) -> i64 {
    match chain_id {
        137 => 20_841_775,
        80_002 => 5_706_678,
        _ => i64::from(i32::MAX),
    }
}

/// The committee calls a curation's transaction may make, by selector:
/// `forwardMetaTx`, `sponsoredCallV2`, `manageCollection` and
/// `executeMetaTransaction`.
pub const COMMITTEE_SELECTORS: [&str; 4] = ["0x07bd3522", "0xad718d2a", "0x81c9308e", "0x0c53c51c"];

/// `manageCollection(address,address,address,bytes[])`: the committee member
/// sends it directly.
const MANAGE_COLLECTION: &str = "0x81c9308e";

/// `executeMetaTransaction(address,bytes,bytes32,bytes32,uint8)`, whose first
/// argument is the signer, as it appears in the input's hex.
const EXECUTE_META_TRANSACTION: &str = "0c53c51c";

/// The curator the subgraph names for a curation in a transaction sent by
/// `from` with `input`, both hex. `None` when the input calls none of the
/// [`COMMITTEE_SELECTORS`] (no curation), or when the subgraph's rule would
/// not yield an address.
///
/// A direct `manageCollection` names its sender. Any other committee call
/// names the 20 bytes the subgraph reads 32 hex digits after the first
/// `0c53c51c` in the input: `executeMetaTransaction`'s signer, also inside a
/// forwarded or sponsored call. The subgraph takes those 40 digits even when
/// the marker is missing (from index 31); this does the same.
pub fn curator_of(from: &str, input: &str) -> Option<String> {
    let input = input.to_ascii_lowercase();
    if !COMMITTEE_SELECTORS.iter().any(|s| input.starts_with(s)) {
        return None;
    }
    let curator = if input.starts_with(MANAGE_COLLECTION) {
        from.to_ascii_lowercase()
    } else {
        let start = input
            .find(EXECUTE_META_TRANSACTION)
            .map_or(31, |at| at + 32);
        format!("0x{}", input.get(start..start + 40)?)
    };
    is_address(&curator).then_some(curator)
}

/// What a transaction is to the committee rule, read strictly: unlike
/// [`curator_of`], which reads every non-curator alike, it tells a call of
/// no committee function from one whose curator the rule cannot read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Committee {
    /// It calls none of the [`COMMITTEE_SELECTORS`]: no curation.
    NotCalled,
    /// A committee call, and the curator the rule names.
    Curator(String),
    /// A committee call the rule names no curator for.
    Undecodable,
}

/// [`Committee`] for a transaction sent by `from` with `input`, or `None`
/// when either is not well-formed (`from` an address, `input` `0x` and
/// whole bytes of hex, either case): an answer that proves nothing.
pub fn committee_call(from: &str, input: &str) -> Option<Committee> {
    let from = from.to_ascii_lowercase();
    let input = input.to_ascii_lowercase();
    let digits = input.strip_prefix("0x")?;
    if !is_address(&from) || digits.len() % 2 != 0 || !digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    if !COMMITTEE_SELECTORS.iter().any(|s| input.starts_with(s)) {
        return Some(Committee::NotCalled);
    }
    Some(curator_of(&from, &input).map_or(Committee::Undecodable, Committee::Curator))
}

fn is_address(s: &str) -> bool {
    s.len() == 42
        && s.starts_with("0x")
        && s[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The kinds whose transactions the walk keeps and the gate resolves.
pub const TX_KINDS: [&str; 2] = ["set_approved", "rescue_item"];

/// One collection's newest curation, in the subgraph's terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Curation {
    /// `collection-txHash-logIndex`.
    pub id: String,
    pub collection: String,
    pub curator: String,
    pub is_approved: bool,
    /// The block's time, in seconds.
    pub timestamp: i64,
}

/// The events that can be a curation by the rules above, as the CTE
/// `candidates`, each with what it carries: `start` is the placeholder of
/// [`rescue_start`], `through` that of the highest block, and `filter`
/// narrows them (for example to a list of collections). The read
/// ([`curations`]) and the repair ([`rowless_candidates`],
/// [`repair_counts`]) take them from here alone.
fn candidates_cte(start: &str, through: &str, filter: &str) -> String {
    format!(
        "candidates AS ( \
            SELECT e.block_number, e.log_index, e.contract_address, e.block_time, e.flag AS is_approved, \
                   e.kind, e.item_id::text AS item_id, e.flag, e.content_hash, e.metadata \
            FROM shop.collection_event e \
            WHERE e.network = 'matic' AND e.kind = 'set_approved' AND e.block_number < {start} \
              AND e.block_number <= {through} {filter} \
            UNION ALL \
            SELECT r.block_number, r.log_index, r.contract_address, r.block_time, true, \
                   r.kind, r.item_id::text, r.flag, r.content_hash, r.metadata \
            FROM ( \
                SELECT e.block_number, e.log_index, e.contract_address, e.block_time, e.kind, e.item_id, \
                       e.flag, e.content_hash, e.metadata, \
                       lag(e.content_hash) OVER item AS previous_hash, \
                       count(*) FILTER (WHERE e.kind = 'add_item') \
                           OVER (item ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS added \
                FROM shop.collection_event e \
                WHERE e.network = 'matic' AND e.kind IN ('add_item', 'rescue_item') \
                  AND e.block_number <= {through} {filter} \
                WINDOW item AS (PARTITION BY e.contract_address, e.item_id ORDER BY e.block_number, e.log_index) \
            ) r \
            WHERE r.kind = 'rescue_item' \
              AND (r.block_number = {start} \
                   OR (r.block_number > {start} AND r.added > 0 \
                       AND r.previous_hash IS DISTINCT FROM r.content_hash)) \
        )"
    )
}

/// A candidate event with no `collection_event_tx` row: what the repair of
/// pre-upgrade history confirms. Its fields are the stored event's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub block_number: i64,
    pub log_index: i32,
    pub collection: String,
    pub block_time: i64,
    pub kind: String,
    pub item_id: Option<String>,
    pub flag: Option<bool>,
    pub content_hash: Option<String>,
    pub metadata: Option<String>,
}

// A rescue only depends on earlier events of its own item. Replaying a whole
// collection therefore also covers inserts, edits and rewinds before a rescue.
fn live_debt(filter: &str) -> String {
    let candidates = candidates_cte("$1", "$2", filter);
    format!(
        "WITH {candidates}
        SELECT c.contract_address, c.block_number, c.log_index,
               CASE WHEN x.network IS NULL THEN 'rowless'
                    WHEN NOT x.resolved THEN 'unresolved' ELSE 'unchecked' END AS reason
        FROM candidates c LEFT JOIN shop.collection_event_tx x
          ON x.network = 'matic' AND (x.block_number, x.log_index) = (c.block_number, c.log_index)
        WHERE {SETTLED} IS NOT TRUE"
    )
}

const READY: &str = "EXISTS (SELECT FROM shop.curation_repair_projection WHERE rescue_start = $1)";
// A receipt writer records positions without taking a lock on the event.
const EVENTS: &str = "events AS NOT MATERIALIZED (SELECT * FROM shop.collection_event)";
const DIRTY_COLLECTIONS: &str = "dirty AS MATERIALIZED (
    SELECT contract_address FROM shop.curation_repair_dirty
    UNION
    SELECT e.contract_address FROM (SELECT DISTINCT block_number, log_index
        FROM shop.curation_repair_dirty_receipt) r
    CROSS JOIN LATERAL (SELECT contract_address FROM events e
        WHERE e.network = 'matic' AND (e.block_number, e.log_index) = (r.block_number, r.log_index)
        LIMIT 1) e)";
static ALL_DEBT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| live_debt(""));
static DIRTY_DEBT: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let collection = live_debt("AND e.contract_address = d.contract_address");
    format!(
        "SELECT live.* FROM dirty d
             CROSS JOIN LATERAL ({collection} OFFSET 0) live"
    )
});

// Each reader sees the publication, source changes and the corresponding dirty
// marks in one statement, even on an autocommit connection. Declare the event
// source and full replay before coverage so planned and prepared reads lock
// both source relations before the marker, in source-truncation order. A
// change in PostgreSQL lock acquisition order could deadlock with TRUNCATE.
static DEBT_CTE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "{EVENTS}, history AS NOT MATERIALIZED ({all}),
        coverage AS MATERIALIZED (SELECT {READY} AS ready), {DIRTY_COLLECTIONS}, debt AS (
        SELECT p.* FROM shop.curation_repair_debt p
        WHERE (SELECT ready FROM coverage) AND p.block_number <= $2
          AND NOT EXISTS (SELECT FROM dirty d WHERE d.contract_address = p.contract_address)
        UNION ALL SELECT * FROM ({dirty}) changed WHERE (SELECT ready FROM coverage)
        UNION ALL SELECT * FROM history WHERE NOT (SELECT ready FROM coverage))",
        dirty = DIRTY_DEBT.as_str(),
        all = ALL_DEBT.as_str()
    )
});

/// Publish all heights in the status job's repeatable-read transaction.
/// The publisher consumes only the marks in its snapshot. A concurrent
/// writer inserts its own mark, even for the same key.
pub async fn refresh_repair_debt(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    chain_id: i64,
    deadline: std::time::Instant,
) -> sqlx::Result<()> {
    use crate::shared::postgres::bound_statement as bound;
    let start = rescue_start(chain_id);
    bound(tx, deadline).await?;
    // Source truncation takes its source lock before truncating the marker.
    // Take both source locks first, even when the publication is already clean.
    sqlx::query("LOCK TABLE shop.collection_event, shop.collection_event_tx IN ACCESS SHARE MODE")
        .execute(&mut **tx)
        .await?;
    bound(tx, deadline).await?;
    let (ready, dirty): (bool, bool) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {READY}, EXISTS (SELECT FROM shop.curation_repair_dirty)
          OR EXISTS (SELECT FROM shop.curation_repair_dirty_receipt)"
    )))
    .bind(start)
    .fetch_one(&mut **tx)
    .await?;
    if ready && !dirty {
        return Ok(());
    }
    let (clear, source) = if ready {
        (
            format!(
                "WITH {EVENTS}, {DIRTY_COLLECTIONS} DELETE FROM shop.curation_repair_debt p USING dirty d
                  WHERE p.contract_address = d.contract_address"
            ),
            format!("WITH {EVENTS}, {DIRTY_COLLECTIONS} {}", DIRTY_DEBT.as_str()),
        )
    } else {
        (
            "DELETE FROM shop.curation_repair_debt".to_owned(),
            ALL_DEBT.to_string(),
        )
    };
    bound(tx, deadline).await?;
    sqlx::query(sqlx::AssertSqlSafe(clear))
        .execute(&mut **tx)
        .await?;
    bound(tx, deadline).await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.curation_repair_debt (contract_address, block_number, log_index, reason) {source}
         ON CONFLICT (contract_address, block_number, log_index) DO UPDATE SET reason = EXCLUDED.reason"
    ))).bind(start).bind(i64::MAX).execute(&mut **tx).await?;
    bound(tx, deadline).await?;
    sqlx::query("DELETE FROM shop.curation_repair_dirty")
        .execute(&mut **tx)
        .await?;
    bound(tx, deadline).await?;
    sqlx::query("DELETE FROM shop.curation_repair_dirty_receipt")
        .execute(&mut **tx)
        .await?;
    if !ready {
        bound(tx, deadline).await?;
        sqlx::query("INSERT INTO shop.curation_repair_projection (singleton, rescue_start) VALUES (true, $1)
             ON CONFLICT (singleton) DO UPDATE SET rescue_start = EXCLUDED.rescue_start")
            .bind(start).execute(&mut **tx).await?;
    }
    Ok(())
}

static ROWLESS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!("WITH {}, page AS MATERIALIZED (
        SELECT block_number, log_index FROM debt WHERE reason = 'rowless'
        ORDER BY block_number, log_index LIMIT $3)
        SELECT e.block_number, e.log_index, e.contract_address, e.block_time, e.kind, e.item_id::text,
               e.flag, e.content_hash, e.metadata
        FROM page CROSS JOIN LATERAL (
            SELECT e.* FROM shop.collection_event e WHERE e.network = 'matic'
              AND (e.block_number, e.log_index) = (page.block_number, page.log_index) LIMIT 1
        ) e ORDER BY page.block_number, page.log_index", DEBT_CTE.as_str())
});

/// The candidates of chain `chain_id`'s Polygon catalogue at or below block
/// `through` that have no row yet, oldest first, at most `limit`.
pub async fn rowless_candidates(
    conn: &mut PgConnection,
    chain_id: i64,
    through: i64,
    limit: i64,
) -> sqlx::Result<Vec<Candidate>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(ROWLESS_SQL.as_str()))
        .bind(rescue_start(chain_id))
        .bind(through)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await?;
    rows.iter()
        .map(|r| {
            Ok(Candidate {
                block_number: r.try_get("block_number")?,
                log_index: r.try_get("log_index")?,
                collection: r.try_get("contract_address")?,
                block_time: r.try_get("block_time")?,
                kind: r.try_get("kind")?,
                item_id: r.try_get("item_id")?,
                flag: r.try_get("flag")?,
                content_hash: r.try_get("content_hash")?,
                metadata: r.try_get("metadata")?,
            })
        })
        .collect()
}

/// How far the curation history is from complete, at or below a block: the
/// candidates with no row, those with a row not resolved yet, those resolved
/// with a NULL curator before the strict rule and not checked again yet, and
/// the collections any of them leaves unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairCounts {
    pub rowless: i64,
    pub unresolved: i64,
    pub unchecked: i64,
    pub unknown_collections: i64,
}

impl RepairCounts {
    /// Whether every candidate is settled: none row-less, unresolved or
    /// unchecked. The posture that drops the collections subgraph URLs must
    /// refuse while it is false; the Builder's queue needs no such bound,
    /// because [`latest_curations`] answers each collection on its own and
    /// the queue lists an unknown one without a curation. Each of the three
    /// leaves its collection unknown there — a row-less candidate joins to
    /// no row, and an unresolved or unchecked one is not settled — so a
    /// repair still running costs that collection its curation and never
    /// names a curator the repair has not proven. Decide it on
    /// counts read live
    /// ([`repair_counts`]), or on the repair's status summary only while it
    /// is fresh and counted on the current walk: a stale, foreign or absent
    /// summary never satisfies it.
    pub fn complete(&self) -> bool {
        self.rowless == 0 && self.unresolved == 0 && self.unchecked == 0
    }
}

/// A row's settlement in the read: resolved with a curator, or with a NULL
/// curator proven under the strict rule. A row resolved NULL before it (not
/// `strict`) is unsettled until the gate checks it again.
const SETTLED: &str = "(x.resolved AND (x.curator IS NOT NULL OR x.strict))";

static COUNTS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "WITH {} SELECT count(*) FILTER (WHERE reason = 'rowless') AS rowless,
        count(*) FILTER (WHERE reason = 'unresolved') AS unresolved,
        count(*) FILTER (WHERE reason = 'unchecked') AS unchecked,
        count(DISTINCT contract_address) AS unknown_collections FROM debt",
        DEBT_CTE.as_str()
    )
});

/// [`RepairCounts`] of chain `chain_id`'s Polygon catalogue at or below
/// block `through`.
pub async fn repair_counts(
    conn: &mut PgConnection,
    chain_id: i64,
    through: i64,
) -> sqlx::Result<RepairCounts> {
    let row = sqlx::query(sqlx::AssertSqlSafe(COUNTS_SQL.as_str()))
        .bind(rescue_start(chain_id))
        .bind(through)
        .fetch_one(&mut *conn)
        .await?;
    Ok(RepairCounts {
        rowless: row.try_get("rowless")?,
        unresolved: row.try_get("unresolved")?,
        unchecked: row.try_get("unchecked")?,
        unknown_collections: row.try_get("unknown_collections")?,
    })
}

/// The curations of the collections in `$2`, at or below block `$3`, by the
/// rules above (`$1` is [`rescue_start`]), and the collections whose
/// curations are unknown: those with an event that can be one (a
/// candidate) without a settled transaction ([`SETTLED`]), as rows with
/// `unknown` set.
/// The other collections' curations follow, each collection's newest first
/// in the subgraph's order. Every row, and the one row there is when no
/// collection has any, carries `walked`: the chain the collections index
/// walks on `matic`. One statement, so all of it sees one snapshot.
static CURATIONS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "WITH {}, \
    joined AS ( \
        SELECT c.*, x.tx_hash, x.curator, {SETTLED} AS resolved \
        FROM candidates c \
        LEFT JOIN shop.collection_event_tx x \
          ON x.network = 'matic' AND x.block_number = c.block_number AND x.log_index = c.log_index \
    ), \
    unknown AS (SELECT DISTINCT contract_address FROM joined WHERE resolved IS NOT TRUE), \
    answers AS ( \
        SELECT u.contract_address, true AS unknown, NULL::text AS id, NULL::varchar AS curator, \
               NULL::boolean AS is_approved, NULL::bigint AS block_time \
        FROM unknown u \
        UNION ALL \
        SELECT v.contract_address, false, v.contract_address || '-' || v.tx_hash || '-' || v.log_index, \
               v.curator, v.is_approved, v.block_time \
        FROM joined v \
        WHERE v.resolved AND v.curator IS NOT NULL \
          AND v.contract_address NOT IN (SELECT contract_address FROM unknown) \
    ) \
    SELECT (SELECT c.chain_id FROM shop.chain_cursor c \
            WHERE c.indexer = 'collections' AND c.network = 'matic') AS walked, r.* \
    FROM (SELECT 1) one \
    LEFT JOIN answers r ON true \
    ORDER BY r.contract_address, r.block_time DESC, r.id COLLATE \"C\" DESC",
        candidates_cte("$1", "$3", "AND e.contract_address = ANY($2)")
    )
});

/// Why a curations read gave no answer.
#[derive(Debug, thiserror::Error)]
pub enum CurationsError {
    /// The caller named another chain than the one the collections index
    /// walks on `matic` (or it walks none): its events would be read with
    /// the wrong rescue start.
    #[error("the collections index walks chain {walked:?} on matic, not the {asked} asked for")]
    Chain { asked: i64, walked: Option<i64> },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// The curations of each of `collections` on the Polygon catalogue of chain
/// `chain_id`, at or below block `through`, the collections index's
/// published fold. `chain_id` is the chain the node's `matic` network walks
/// (137, or 80002 on a testnet node): it picks the rescue start, and a
/// chain the collections index does not walk there is refused
/// ([`CurationsError::Chain`]). Every requested collection has an entry,
/// under the caller's own spelling (an address is matched lowercased):
///
/// - `None` while one of its events at or below `through` that can be a
///   curation by the rules above has no settled transaction (the gate is
///   still reading it, cannot read its curator, has not checked a NULL
///   curator resolved before the strict rule, or the walk has not read it
///   with its hash): its curator is unknown, so no list of its curations is
///   known complete. A
///   `SetApproved` past the rescue start, or a `RescueItem` that changes
///   nothing, never makes it unknown, and another collection's never does.
/// - Otherwise its curations, newest first, as the subgraph orders a
///   collection's curations: by time, then by id, descending and byte by
///   byte. A curation's `collection` is lowercase.
///
/// One statement, the chain check included, so every answer sees one
/// snapshot; `through` is the caller's, read in the snapshot it publishes. Its cost grows with the
/// requested collections' item histories: on a production-shaped history,
/// the Builder queue's few hundred collections read in a few milliseconds,
/// and every Polygon collection in under 100.
pub async fn curations(
    conn: &mut PgConnection,
    chain_id: i64,
    collections: &[String],
    through: i64,
) -> Result<HashMap<String, Option<Vec<Curation>>>, CurationsError> {
    let lowered: Vec<String> = collections.iter().map(|c| c.to_ascii_lowercase()).collect();
    let rows = sqlx::query(sqlx::AssertSqlSafe(CURATIONS_SQL.as_str()))
        .bind(rescue_start(chain_id))
        .bind(&lowered)
        .bind(through)
        .fetch_all(&mut *conn)
        .await?;
    let walked: Option<i64> = match rows.first() {
        Some(row) => row.try_get("walked")?,
        None => None,
    };
    if walked != Some(chain_id) {
        return Err(CurationsError::Chain {
            asked: chain_id,
            walked,
        });
    }
    let mut by: HashMap<String, Option<Vec<Curation>>> = lowered
        .iter()
        .map(|c| (c.clone(), Some(Vec::new())))
        .collect();
    for row in &rows {
        let Some(collection) = row.try_get::<Option<String>, _>("contract_address")? else {
            continue;
        };
        if row.try_get::<bool, _>("unknown")? {
            by.insert(collection, None);
            continue;
        }
        let curation = Curation {
            id: row.try_get("id")?,
            collection: collection.clone(),
            curator: row.try_get("curator")?,
            is_approved: row
                .try_get::<Option<bool>, _>("is_approved")?
                .unwrap_or(false),
            timestamp: row.try_get("block_time")?,
        };
        if let Some(Some(list)) = by.get_mut(&collection) {
            list.push(curation);
        }
    }
    Ok(collections
        .iter()
        .zip(&lowered)
        .map(|(asked, lower)| (asked.clone(), by.get(lower).cloned().flatten()))
        .collect())
}

/// One collection's newest curation, as the index knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Newest {
    /// A curation of it is not resolved yet ([`curations`]' `None`).
    Unknown,
    /// It has no curation.
    Uncurated,
    Curated(Curation),
}

/// The newest of each collection's [`curations`]: what the Builder's queue
/// shows. Every requested collection has an entry, each on its own.
pub async fn latest_curations(
    conn: &mut PgConnection,
    chain_id: i64,
    collections: &[String],
    through: i64,
) -> Result<HashMap<String, Newest>, CurationsError> {
    Ok(curations(conn, chain_id, collections, through)
        .await?
        .into_iter()
        .map(|(collection, list)| {
            let newest = match list {
                None => Newest::Unknown,
                Some(list) => list
                    .into_iter()
                    .next()
                    .map_or(Newest::Uncurated, Newest::Curated),
            };
            (collection, newest)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENDER: &str = "0xd9030810ecb1db2d614fe0981369c87f41d4c419";
    const SIGNER: &str = "9990a41efb8a6176199ee2676cf08f5424adf0fd";

    /// `executeMetaTransaction(signer, ...)`'s calldata prefix.
    fn meta(selector_prefix: &str) -> String {
        format!("{selector_prefix}0c53c51c000000000000000000000000{SIGNER}00000000")
    }

    #[test]
    fn a_direct_manage_collection_names_its_sender() {
        let input = format!("0x81c9308e{}", "00".repeat(96));
        assert_eq!(
            curator_of(&SENDER.to_uppercase().replace("0X", "0x"), &input),
            Some(SENDER.to_string())
        );
    }

    #[test]
    fn a_meta_transaction_names_its_signer_however_it_is_relayed() {
        for prefix in [
            "0x",
            "0x07bd3522000000000000000000000000aeec95a8aa671a6d3fec56594827d7804964fa70",
            "0xad718d2a0000000000000000000000000000000000000000000000000000000000000040",
        ] {
            assert_eq!(
                curator_of(SENDER, &meta(prefix)),
                Some(format!("0x{SIGNER}")),
                "{prefix}"
            );
        }
    }

    #[test]
    fn a_call_that_is_not_the_committees_is_no_curation() {
        assert_eq!(curator_of(SENDER, "0xa9059cbb00"), None);
        assert_eq!(curator_of(SENDER, "0x"), None);
        assert_eq!(curator_of(SENDER, ""), None);
    }

    /// Without the marker the subgraph still reads 40 digits from index 31;
    /// an input too short for them gives no curator.
    #[test]
    fn a_committee_call_without_the_marker_reads_where_the_subgraph_reads() {
        let digits: String = (0..80)
            .map(|i| char::from(b"0123456789abcdef"[i % 16]))
            .collect();
        let input = format!("0x07bd3522{digits}");
        assert_eq!(
            curator_of(SENDER, &input),
            Some(format!("0x{}", &input[31..71]))
        );
        assert_eq!(curator_of(SENDER, "0x07bd35220000"), None);
    }

    /// Read strictly, a call of no committee function, a committee call and
    /// one whose curator the rule cannot read are three things; an answer
    /// that is not well-formed is none of them.
    #[test]
    fn the_strict_reading_tells_no_call_from_an_unreadable_one() {
        let manage = format!("0x81c9308e{}", "00".repeat(96));
        assert_eq!(
            committee_call(SENDER, "0xa9059cbb00"),
            Some(Committee::NotCalled)
        );
        assert_eq!(committee_call(SENDER, "0x"), Some(Committee::NotCalled));
        assert_eq!(
            committee_call(
                &SENDER.to_uppercase().replace("0X", "0x"),
                &manage.to_uppercase().replace("0X", "0x")
            ),
            Some(Committee::Curator(SENDER.to_string()))
        );
        assert_eq!(
            committee_call(SENDER, &meta("0x")),
            Some(Committee::Curator(format!("0x{SIGNER}")))
        );
        assert_eq!(
            committee_call(SENDER, "0x0c53c51c00"),
            Some(Committee::Undecodable)
        );
        assert_eq!(committee_call("0x12", &manage), None);
        assert_eq!(committee_call(SENDER, "0xzz"), None);
        assert_eq!(committee_call(SENDER, "0xa9059cbb0"), None);
        assert_eq!(committee_call(SENDER, ""), None);
    }

    #[test]
    fn the_rescue_start_is_the_subgraphs_per_chain() {
        assert_eq!(rescue_start(137), 20_841_775);
        assert_eq!(rescue_start(80_002), 5_706_678);
        assert_eq!(rescue_start(1), i64::from(i32::MAX));
    }
}
