//! The published curation committee index: the `MemberSet` logs the shop's
//! committee walk keeps in `shop.committee_event`, folded at the block its
//! cursor published. A read answers `None` while there is no current
//! publication for the chain asked for, under the readiness rule the
//! `published` module states, the same one the registry index uses. The
//! builder decides the curation committee from it.

use sqlx::PgExecutor;
use sqlx::types::Json;

use crate::published::published;

/// The committee walk's name in `shop.chain_cursor`.
pub const INDEXER: &str = "committee";

/// Polygon mainnet's `OldCommittee` and `Committee` (`matic` in the shop's
/// `evm/addresses.json`), in deployment order and lowercased as
/// `shop.committee_event.contract_address` stores them.
pub const POLYGON_CONTRACTS: &[&str] = &[
    "0x71d9350ef44e1e451f00e447c0dff2d1fb75510a",
    "0xaeec95a8aa671a6d3fec56594827d7804964fa70",
];

/// Amoy's single `Committee` (`amoy` in that same `evm/addresses.json`).
pub const AMOY_CONTRACTS: &[&str] = &["0x53c9c388000b6fc91b91fb466742d0e869785c3b"];

/// The committee contracts of the Polygon chain `chain_id`; empty for a
/// chain with no committee.
pub fn contracts(chain_id: i64) -> &'static [&'static str] {
    match chain_id {
        137 => POLYGON_CONTRACTS,
        80_002 => AMOY_CONTRACTS,
        _ => &[],
    }
}

/// The wallets on the committee at the published block, lowercased and
/// ordered by address: those whose newest `MemberSet` at or before that
/// block, across that chain's own [`contracts`], set them. `None` without a
/// current publication on `chain_id`.
pub async fn members(
    db: impl PgExecutor<'_>,
    chain_id: i64,
) -> anyhow::Result<Option<Vec<String>>> {
    let result = sqlx::query_scalar::<_, Option<Json<Vec<String>>>>(concat!(
        published!(),
        ", latest AS (
           SELECT DISTINCT ON (e.member) e.member, e.is_member
           FROM shop.committee_event e CROSS JOIN published p
           WHERE e.network = 'matic' AND e.block_number <= p.folded_block
             AND e.contract_address = ANY($3)
           ORDER BY e.member, e.block_number DESC, e.log_index DESC
         )
         SELECT CASE WHEN EXISTS (SELECT 1 FROM published)
           THEN coalesce(jsonb_agg(member ORDER BY member) FILTER (WHERE is_member), '[]'::jsonb)
         END
         FROM latest"
    ))
    .bind(INDEXER)
    .bind(chain_id)
    .bind(contracts(chain_id))
    .fetch_one(db)
    .await?;
    Ok(result.map(|rows| rows.0))
}
