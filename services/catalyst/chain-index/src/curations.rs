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
//! transaction. A read answers each collection on its own: its curations
//! once every such event of it is resolved, unknown until then
//! ([`curations`], [`latest_curations`]).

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

/// The curations of the collections in `$2`, at or below block `$3`, by the
/// rules above (`$1` is [`rescue_start`]), and the collections whose
/// curations are unknown: those with an event that can be one (a
/// candidate) without a resolved transaction, as rows with `unknown` set.
/// The other collections' curations follow, each collection's newest first
/// in the subgraph's order. Every row, and the one row there is when no
/// collection has any, carries `walked`: the chain the collections index
/// walks on `matic`. One statement, so all of it sees one snapshot.
const CURATIONS_SQL: &str = "\
    WITH candidates AS ( \
        SELECT e.block_number, e.log_index, e.contract_address, e.block_time, e.flag AS is_approved \
        FROM shop.collection_event e \
        WHERE e.network = 'matic' AND e.kind = 'set_approved' AND e.block_number < $1 \
          AND e.contract_address = ANY($2) AND e.block_number <= $3 \
        UNION ALL \
        SELECT r.block_number, r.log_index, r.contract_address, r.block_time, true \
        FROM ( \
            SELECT e.block_number, e.log_index, e.contract_address, e.block_time, e.kind, e.content_hash, \
                   lag(e.content_hash) OVER item AS previous_hash, \
                   count(*) FILTER (WHERE e.kind = 'add_item') \
                       OVER (item ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS added \
            FROM shop.collection_event e \
            WHERE e.network = 'matic' AND e.kind IN ('add_item', 'rescue_item') \
              AND e.contract_address = ANY($2) AND e.block_number <= $3 \
            WINDOW item AS (PARTITION BY e.contract_address, e.item_id ORDER BY e.block_number, e.log_index) \
        ) r \
        WHERE r.kind = 'rescue_item' \
          AND (r.block_number = $1 \
               OR (r.block_number > $1 AND r.added > 0 \
                   AND r.previous_hash IS DISTINCT FROM r.content_hash)) \
    ), \
    joined AS ( \
        SELECT c.*, x.tx_hash, x.curator, x.resolved \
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
    ORDER BY r.contract_address, r.block_time DESC, r.id COLLATE \"C\" DESC";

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
///   curation by the rules above has no resolved transaction (the gate is
///   still reading it, or the walk has not read it with its hash): its
///   curator is unknown, so no list of its curations is known complete. A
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
    let rows = sqlx::query(CURATIONS_SQL)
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

    #[test]
    fn the_rescue_start_is_the_subgraphs_per_chain() {
        assert_eq!(rescue_start(137), 20_841_775);
        assert_eq!(rescue_start(80_002), 5_706_678);
        assert_eq!(rescue_start(1), i64::from(i32::MAX));
    }
}
