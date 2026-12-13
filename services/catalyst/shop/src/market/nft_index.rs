//! The `nft` index: the ERC-721 `Transfer` logs of every collection the
//! collections mirror knows (Polygon v2 collections, Ethereum v1 ones and
//! their v1 `Issue` logs, which carry the wearable id a v1 token id does
//! not), the DCLRegistrar's names and `NameRegistered` subdomains, the
//! legacy Marketplace orders (`OrderCreated`/`OrderSuccessful`/
//! `OrderCancelled`, both chains) and the LAND and Estate registries'
//! `CreateEstate` and `Update` data (names and descriptions). LAND and estate
//! ownership and estate membership are land_authz's facts
//! (`land_authz.token_right`, `estate_land`) and the readers join them.
//!
//! Identity is (network, contract, token) throughout; a v2 token id decodes
//! to its item as `token >> 216` (the collection's `blockchainId`) and its
//! issue as the low 216 bits. The log (`shop.nft_event`) is keyed by
//! the chain's position, appended with its cursor advance
//! (`chain_walk::run_pass`), and folded into `shop.nft` (owner = the
//! latest transfer's `to`, the mint the first), `nft_order` (the latest
//! legacy order event per token), `legacy_order` (every legacy order,
//! `legacy_orders`) and `land_data` (the latest parcel Update or latest
//! valid estate document). The LAND fold reads the window.
//! The other folds read each touched key's whole history. `since = None` rebuilds.
//!
//! The address set grows with the mirror. A collection enters the walk at
//! the first window whose end its `created_at` may precede (an upper bound
//! on the window's time from an exact anchor, `chain_walk::time_at_most`);
//! one the mirror reports only after the walk passed its creation gets a
//! backfill lane (`nft_contract.backfill_from_block`), walked before the
//! main range and refolded whole when it completes. While a backfill is
//! owed the walk holds its fold (`ChainIndex::holds_fold`), so the standing
//! publication, which never held that collection, keeps serving while it is
//! within `READY_WINDOW`; past it the close's fold or the next lanes withdraw
//! it. A lane
//! window that writes rows clears the publish marker in its transaction, as
//! does a fold that still owes a backfill: a network publishes only with no
//! backfill owed.

pub(crate) mod deployments;

/// The paired Ethereum and Polygon catalogue served by this database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Catalogue {
    Mainnet,
    Testnet,
}

impl Catalogue {
    pub fn from_land(land: crate::land_authz::LandNetwork) -> Self {
        if land == crate::land_authz::LAND_SEPOLIA {
            Self::Testnet
        } else {
            Self::Mainnet
        }
    }

    pub fn chain_id(self, net: ChainNet) -> i64 {
        match self {
            Self::Mainnet => net.chain_id(),
            Self::Testnet => net.testnet_chain_id(),
        }
    }

    pub fn registrar(self) -> &'static str {
        match self {
            Self::Mainnet => DCL_REGISTRAR,
            Self::Testnet => deployments::REGISTRAR_SEPOLIA,
        }
    }
}

mod estate_repair;

use deployments::Deployments;

use crate::market::chain_walk::{topic_address, topic_u256};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use alloy_sol_types::{SolType, sol_data};
use anyhow::Context;
use futures::TryStreamExt;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::{PgConnection, PgPool, Row};

use super::casts::{self, RowCount};
use super::chain_walk::{self, ChainIndex, ChainNet, INDEXER_NFT, LogGroup};
use crate::chain_index::rpc::RpcLog;
use crate::land_authz::events::{TOPIC_CREATE_ESTATE, parse_estate_data};
use crate::land_authz::{ESTATE_REGISTRY_MAINNET, ESTATE_REGISTRY_SEPOLIA};

pub const TOPIC_TRANSFER: &str =
    "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
/// `Issue(address indexed _beneficiary, uint256 indexed _tokenId, bytes32 indexed _wearableIdKey, string _wearableId, uint256 _issuedId)` (v1 collections).
pub const TOPIC_ISSUE_V1: &str =
    "0xdb78fb3a605c85b40cf64f4ddff503d984ed442e5ae01282bd60137db494f80b";
/// `NameRegistered(address indexed _caller, address indexed _beneficiary, bytes32 indexed _labelHash, string _subdomain, uint256 _createdDate)`.
pub const TOPIC_NAME_REGISTERED: &str =
    "0x570313dae523ecb48b1176a4b60272e5ea7ec637f5b2d09983cbc4bf25e7e9e3";
/// `OrderCreated(bytes32 id, uint256 indexed assetId, address indexed seller, address nftAddress, uint256 priceInWei, uint256 expiresAt)`.
pub const TOPIC_ORDER_CREATED: &str =
    "0x84c66c3f7ba4b390e20e8e8233e2a516f3ce34a72749e4f12bd010dfba238039";
/// `OrderSuccessful(bytes32 id, uint256 indexed assetId, address indexed seller, address nftAddress, uint256 totalPrice, address indexed buyer)`.
pub const TOPIC_ORDER_SUCCESSFUL: &str =
    "0x695ec315e8a642a74d450a4505eeea53df699b47a7378c7d752e97d5b16eb9bb";
/// `OrderCancelled(bytes32 id, uint256 indexed assetId, address indexed seller, address nftAddress)`.
pub const TOPIC_ORDER_CANCELLED: &str =
    "0x0325426328de5b91ae4ad8462ad4076de4bcaf4551e81556185cacde5a425c6b";
/// `Update(uint256 indexed assetId, address indexed holder, address indexed operator, string data)` (LAND and Estate registries).
pub const TOPIC_LAND_UPDATE: &str =
    "0x47c705b9219229ad762fca605f08fb024a3415d0ae78af5d319820c72e510414";

pub const KIND_TRANSFER: &str = "transfer";
pub const KIND_ISSUE_V1: &str = "issue_v1";
pub const KIND_NAME_REGISTERED: &str = "name_registered";
pub const KIND_ORDER_CREATED: &str = "order_created";
pub const KIND_ORDER_SUCCESSFUL: &str = "order_successful";
pub const KIND_ORDER_CANCELLED: &str = "order_cancelled";
pub const KIND_LAND_DATA: &str = "land_data";

pub const DCL_REGISTRAR: &str = "0x2a187453064356c898cae034eaed119e1663acb8";
pub const ZERO_ADDRESS: &str = "0x0000000000000000000000000000000000000000";

fn collection_topics(net: ChainNet) -> serde_json::Value {
    match net {
        ChainNet::Ethereum => json!([[
            TOPIC_TRANSFER,
            TOPIC_ISSUE_V1,
            TOPIC_NAME_REGISTERED,
            TOPIC_ORDER_CREATED,
            TOPIC_ORDER_SUCCESSFUL,
            TOPIC_ORDER_CANCELLED
        ]]),
        ChainNet::Matic => json!([[
            TOPIC_TRANSFER,
            TOPIC_ORDER_CREATED,
            TOPIC_ORDER_SUCCESSFUL,
            TOPIC_ORDER_CANCELLED
        ]]),
    }
}

/// One row of `shop.nft_event`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NftEvent {
    pub block_number: i64,
    pub log_index: i32,
    pub block_time: i64,
    pub kind: &'static str,
    pub emitter: String,
    pub contract_address: String,
    pub token_id: String,
    pub from_address: Option<String>,
    pub to_address: Option<String>,
    pub amount: Option<String>,
    pub expires_at: Option<i64>,
    pub detail: Option<String>,
    /// The log's transaction: NULL on an `order_successful` indexed before
    /// 0040 and on another kind's row indexed before the walk recorded it,
    /// until a replay of the log fills it ([`insert_events`]).
    pub tx_hash: Option<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("log at block {block} index {index} ({what}): {why}")]
pub struct DecodeError {
    pub block: i64,
    pub index: i32,
    pub what: &'static str,
    pub why: String,
}

pub(super) const LEGACY_EXPIRY_UNIT_THRESHOLD: i64 = 100_000_000_000;

/// A legacy order's `expiresAt`: the Ethereum Marketplace took seconds
/// from some clients and milliseconds from others; below 10^11 is seconds.
pub fn expires_ms(raw: u128) -> i64 {
    let v = i64::try_from(raw).unwrap_or(i64::MAX);
    if v < LEGACY_EXPIRY_UNIT_THRESHOLD {
        v.saturating_mul(1000)
    } else {
        v
    }
}

/// One log as a row; `Ok(None)` for a topic this index does not model.
pub fn decode_log(log: &RpcLog, block_time: i64) -> Result<Option<NftEvent>, DecodeError> {
    let (block, index) = chain_walk::log_position(log);
    // A missing index (`log_position`'s `i64::MAX`) reads -1.
    let index = i32::try_from(index).unwrap_or(-1);
    let err = |what: &'static str, why: String| DecodeError {
        block,
        index,
        what,
        why,
    };
    let Some(topic0) = log.topics.first().map(|t| t.to_ascii_lowercase()) else {
        return Ok(None);
    };
    let emitter = log.address.to_ascii_lowercase();
    let data =
        hex::decode(log.data.trim_start_matches("0x")).map_err(|e| err("data", e.to_string()))?;
    let topic = |i: usize, what: &'static str| {
        log.topics
            .get(i)
            .ok_or_else(|| err(what, format!("needs topic {i}")))
    };
    let base = |kind: &'static str, contract: String, token: String| NftEvent {
        block_number: block,
        log_index: index,
        block_time,
        kind,
        emitter: emitter.clone(),
        contract_address: contract,
        token_id: token,
        from_address: None,
        to_address: None,
        amount: None,
        expires_at: None,
        detail: None,
        tx_hash: log
            .transaction_hash
            .as_ref()
            .filter(|h| !h.is_empty())
            .map(|h| h.to_ascii_lowercase()),
    };
    let event = match topic0.as_str() {
        TOPIC_TRANSFER => {
            let from = topic_address(topic(1, "Transfer from")?)
                .ok_or_else(|| err("Transfer", "bad from".into()))?;
            let to = topic_address(topic(2, "Transfer to")?)
                .ok_or_else(|| err("Transfer", "bad to".into()))?;
            // The standard form indexes the token id; some v1 collections
            // (and ERC-20s, never in this address set) carry it in the data.
            let token = match log.topics.get(3) {
                Some(t) => topic_u256(t),
                None => <sol_data::Uint<256>>::abi_decode(&data)
                    .ok()
                    .map(|v| v.to_string()),
            }
            .ok_or_else(|| err("Transfer", "no token id".into()))?;
            NftEvent {
                from_address: Some(from),
                to_address: Some(to),
                ..base(KIND_TRANSFER, emitter.clone(), token)
            }
        }
        TOPIC_ISSUE_V1 => {
            let token = topic_u256(topic(2, "Issue tokenId")?)
                .ok_or_else(|| err("Issue", "bad token id".into()))?;
            let (wearable, issued) =
                <(sol_data::String, sol_data::Uint<256>)>::abi_decode_params(&data)
                    .map_err(|e| err("Issue", e.to_string()))?;
            NftEvent {
                to_address: topic_address(topic(1, "Issue beneficiary")?),
                amount: Some(issued.to_string()),
                detail: Some(wearable.trim_end_matches('\0').to_string()),
                ..base(KIND_ISSUE_V1, emitter.clone(), token)
            }
        }
        TOPIC_NAME_REGISTERED => {
            let token = topic_u256(topic(3, "NameRegistered labelHash")?)
                .ok_or_else(|| err("NameRegistered", "bad label".into()))?;
            let (subdomain, _created) =
                <(sol_data::String, sol_data::Uint<256>)>::abi_decode_params(&data)
                    .map_err(|e| err("NameRegistered", e.to_string()))?;
            NftEvent {
                to_address: topic_address(topic(2, "NameRegistered beneficiary")?),
                detail: Some(subdomain.trim_end_matches('\0').to_string()),
                ..base(KIND_NAME_REGISTERED, emitter.clone(), token)
            }
        }
        TOPIC_ORDER_CREATED => {
            let token = topic_u256(topic(1, "OrderCreated assetId")?)
                .ok_or_else(|| err("OrderCreated", "bad asset".into()))?;
            let seller = topic_address(topic(2, "OrderCreated seller")?);
            let (id, nft, price, expires) = <(
                sol_data::FixedBytes<32>,
                sol_data::Address,
                sol_data::Uint<256>,
                sol_data::Uint<256>,
            )>::abi_decode_params(&data)
            .map_err(|e| err("OrderCreated", e.to_string()))?;
            NftEvent {
                from_address: seller,
                amount: Some(price.to_string()),
                expires_at: Some(expires_ms(expires.try_into().unwrap_or(u128::MAX))),
                detail: Some(format!("{id:#x}")),
                ..base(KIND_ORDER_CREATED, format!("{nft:#x}"), token)
            }
        }
        TOPIC_ORDER_SUCCESSFUL => {
            let token = topic_u256(topic(1, "OrderSuccessful assetId")?)
                .ok_or_else(|| err("OrderSuccessful", "bad asset".into()))?;
            let seller = topic_address(topic(2, "OrderSuccessful seller")?);
            let buyer = topic_address(topic(3, "OrderSuccessful buyer")?);
            let (id, nft, price) = <(
                sol_data::FixedBytes<32>,
                sol_data::Address,
                sol_data::Uint<256>,
            )>::abi_decode_params(&data)
            .map_err(|e| err("OrderSuccessful", e.to_string()))?;
            NftEvent {
                from_address: seller,
                to_address: buyer,
                amount: Some(price.to_string()),
                detail: Some(format!("{id:#x}")),
                ..base(KIND_ORDER_SUCCESSFUL, format!("{nft:#x}"), token)
            }
        }
        TOPIC_ORDER_CANCELLED => {
            let token = topic_u256(topic(1, "OrderCancelled assetId")?)
                .ok_or_else(|| err("OrderCancelled", "bad asset".into()))?;
            let seller = topic_address(topic(2, "OrderCancelled seller")?);
            let (id, nft) =
                <(sol_data::FixedBytes<32>, sol_data::Address)>::abi_decode_params(&data)
                    .map_err(|e| err("OrderCancelled", e.to_string()))?;
            NftEvent {
                from_address: seller,
                detail: Some(format!("{id:#x}")),
                ..base(KIND_ORDER_CANCELLED, format!("{nft:#x}"), token)
            }
        }
        TOPIC_LAND_UPDATE | TOPIC_CREATE_ESTATE => {
            let (event, id_topic) = if topic0 == TOPIC_CREATE_ESTATE {
                ("CreateEstate", 2)
            } else {
                ("Update", 1)
            };
            let token = topic_u256(topic(id_topic, event)?)
                .ok_or_else(|| err(event, "bad asset".into()))?;
            let (raw,) = <(sol_data::String,)>::abi_decode_params(&data)
                .map_err(|e| err(event, e.to_string()))?;
            NftEvent {
                to_address: if topic0 == TOPIC_CREATE_ESTATE {
                    Some(
                        topic_address(topic(1, "CreateEstate owner")?)
                            .ok_or_else(|| err(event, "bad owner".into()))?,
                    )
                } else {
                    None
                },
                detail: Some(raw.replace('\0', "")),
                ..base(KIND_LAND_DATA, emitter.clone(), token)
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// The LAND registry's parcel data CSV (`0,"name","description",...`): the version
/// must be `0` (squid `buildData`), fields may be quoted with `""` escapes.
pub fn parse_land_data(raw: &str) -> Option<(Option<String>, Option<String>)> {
    let csv = raw.replace('\0', "");
    if !csv.starts_with('0') {
        return None;
    }
    let mut fields: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = csv.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => fields.push(std::mem::take(&mut cur)),
            (c, _) => cur.push(c),
        }
    }
    fields.push(cur);
    if fields.first().map(|f| f.trim()) != Some("0") {
        return None;
    }
    let field = |i: usize| {
        fields
            .get(i)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    Some((field(1), field(2)))
}

/// Replays fill missing transaction hashes and incomplete successful order
/// details. Another kind's row gains a hash only from the same log: the same
/// emitter, token, parties and payload at its position.
pub async fn insert_events(
    conn: &mut PgConnection,
    net: ChainNet,
    rows: &[NftEvent],
) -> Result<usize, sqlx::Error> {
    let mut written = 0;
    for chunk in rows.chunks(1_000) {
        let r = sqlx::query(
            "INSERT INTO shop.nft_event \
                 (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, from_address, to_address, amount, expires_at, detail, tx_hash) \
             SELECT $1, b, i, t, k, em, c, tok::numeric, f, tt, a::numeric, x, d, h \
             FROM UNNEST($2::bigint[], $3::int[], $4::bigint[], $5::text[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[], $11::text[], $12::bigint[], $13::text[], $14::text[]) \
                  AS u(b, i, t, k, em, c, tok, f, tt, a, x, d, h) \
             ON CONFLICT (network, block_number, log_index) DO UPDATE SET
                 tx_hash = EXCLUDED.tx_hash,
                 from_address = CASE WHEN EXCLUDED.kind = 'order_successful' THEN COALESCE(shop.nft_event.from_address, EXCLUDED.from_address) ELSE shop.nft_event.from_address END,
                 to_address = CASE WHEN EXCLUDED.kind = 'order_successful' THEN COALESCE(shop.nft_event.to_address, EXCLUDED.to_address) ELSE shop.nft_event.to_address END,
                 block_time = CASE WHEN EXCLUDED.kind = 'order_successful' AND shop.nft_event.block_time = 0 THEN EXCLUDED.block_time ELSE shop.nft_event.block_time END
             WHERE shop.nft_event.kind = EXCLUDED.kind AND EXCLUDED.tx_hash IS NOT NULL
               AND ((EXCLUDED.kind <> 'order_successful' AND shop.nft_event.tx_hash IS NULL
                 AND (shop.nft_event.emitter, shop.nft_event.contract_address, shop.nft_event.token_id)
                     = (EXCLUDED.emitter, EXCLUDED.contract_address, EXCLUDED.token_id)
                 AND shop.nft_event.from_address IS NOT DISTINCT FROM EXCLUDED.from_address
                 AND shop.nft_event.to_address IS NOT DISTINCT FROM EXCLUDED.to_address
                 AND shop.nft_event.amount IS NOT DISTINCT FROM EXCLUDED.amount
                 AND shop.nft_event.expires_at IS NOT DISTINCT FROM EXCLUDED.expires_at
                 AND shop.nft_event.detail IS NOT DISTINCT FROM EXCLUDED.detail)
                 OR (EXCLUDED.kind = 'order_successful'
               AND (shop.nft_event.emitter,shop.nft_event.contract_address,shop.nft_event.token_id)
                   = (EXCLUDED.emitter,EXCLUDED.contract_address,EXCLUDED.token_id)
               AND (shop.nft_event.tx_hash IS NULL OR shop.nft_event.tx_hash = EXCLUDED.tx_hash)
               AND (shop.nft_event.tx_hash IS NULL
                 OR (shop.nft_event.from_address IS NULL AND EXCLUDED.from_address IS NOT NULL)
                 OR (shop.nft_event.to_address IS NULL AND EXCLUDED.to_address IS NOT NULL)
                 OR (shop.nft_event.block_time = 0 AND EXCLUDED.block_time > 0))))",
        )
        .bind(net.db_name())
        .bind(chain_walk::event_column(chunk, |r| r.block_number))
        .bind(chain_walk::event_column(chunk, |r| r.log_index))
        .bind(chain_walk::event_column(chunk, |r| r.block_time))
        .bind(chain_walk::event_column(chunk, |r| r.kind))
        .bind(chain_walk::event_column(chunk, |r| r.emitter.as_str()))
        .bind(chain_walk::event_column(chunk, |r| r.contract_address.as_str()))
        .bind(chain_walk::event_column(chunk, |r| r.token_id.as_str()))
        .bind(chain_walk::event_column(chunk, |r| r.from_address.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.to_address.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.amount.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.expires_at))
        .bind(chain_walk::event_column(chunk, |r| r.detail.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.tx_hash.as_deref()))
        .execute(&mut *conn)
        .await?;
        written += r.rows_usize();
    }
    Ok(written)
}

use crate::shared::collections::ITEM_SHIFT as TWO_POW_216;

/// The time the legacy book lane may spend before the NFT walk.
const LEGACY_BOOK_REBUILD_PER_PASS: std::time::Duration = std::time::Duration::from_secs(120);

/// The keys a fold past `$2` touches, counted before the fold decides its
/// join strategy (`NESTED_LOOP_TOUCHED_MAX`). The same two arms as the
/// fold's `touched`. With no ownership keys, check the network's last
/// primary key instead of estimating the cost of finding a later event
/// from the two networks' shared block histogram.
const COUNT_TOUCHED_SQL: &str = "
SELECT count(*), CASE WHEN count(*) > 0 THEN true ELSE COALESCE((
    SELECT max(block_number) FROM shop.nft_event WHERE network = $1
) > $2, false) END FROM (
    SELECT contract_address, token_id FROM shop.nft_event
    WHERE network = $1 AND block_number > $2
      AND kind IN ('transfer', 'issue_v1', 'name_registered', 'order_successful')
    UNION
    SELECT contract_address, token_id FROM shop.nft_event
    WHERE network = $1 AND contract_address = ANY($3)
      AND kind IN ('transfer', 'issue_v1', 'name_registered', 'order_successful')
) touched";

/// Up to this many touched keys a fold reads each key's history through
/// `nft_event_token_idx` (nested loops, hash and merge joins off for the
/// transaction). The planner cannot see that: `block_number > $2` is
/// estimated from one histogram over both chains' block numbers, so a pass
/// touching four ethereum keys is estimated at ~200 k and merge-joined
/// against the network's whole token index (1.0-1.4 s per pass on the deployed host;
/// 3 ms with nested loops). Past the threshold the estimate is roughly
/// right and the merge plan wins (2.8 k keys: 1.2 s against 1.7 s), and a
/// rebuild (`since` -1) never counts: it folds everything.
const NESTED_LOOP_TOUCHED_MAX: i64 = 1000;

/// The ownership fold of the touched keys: the transfer, issue, name and
/// sale legs of every token an event past `$2` (or of a contract in `$3`)
/// touched, each read over the token's whole history. The two arms of
/// `touched` are a UNION, not one `OR`: an `OR` across the two indexed
/// columns leaves the primary key only `network = $1` to seek on and filters
/// the network's whole history for every pass (514 k rows and 175 ms on
/// the deployed host for a pass touching four keys); the arms seek `(network,
/// block_number)` and `(network, contract_address)` respectively. A stored
/// row the fold would leave as it is gets no update (`IS DISTINCT FROM` over
/// every column of the SET list), so a rebuild rewrites only the rows whose
/// result changed and fires no row trigger nor transition table for the rest.
const FOLD_NFT_SQL: &str = "
WITH touched AS (
    SELECT contract_address, token_id FROM shop.nft_event
    WHERE network = $1 AND block_number > $2
      AND kind IN ('transfer', 'issue_v1', 'name_registered', 'order_successful')
    UNION
    SELECT contract_address, token_id FROM shop.nft_event
    WHERE network = $1 AND contract_address = ANY($3)
      AND kind IN ('transfer', 'issue_v1', 'name_registered', 'order_successful')
),
latest_transfer AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id) e.contract_address, e.token_id, e.to_address, e.block_number, e.log_index, e.block_time
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'transfer'
    ORDER BY e.contract_address, e.token_id, e.block_number DESC, e.log_index DESC
),
first_transfer AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id) e.contract_address, e.token_id, e.block_number, e.block_time
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'transfer'
    ORDER BY e.contract_address, e.token_id, e.block_number ASC, e.log_index ASC
),
issue AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id) e.contract_address, e.token_id, e.detail AS wearable_id, e.amount AS issued_id
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'issue_v1'
    ORDER BY e.contract_address, e.token_id, e.block_number DESC, e.log_index DESC
),
name AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id) e.contract_address, e.token_id, e.detail AS subdomain
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'name_registered'
    ORDER BY e.contract_address, e.token_id, e.block_number DESC, e.log_index DESC
),
sold AS (
    SELECT e.contract_address, e.token_id, max(e.block_time) AS sold_at
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'order_successful'
    GROUP BY e.contract_address, e.token_id
)
INSERT INTO shop.nft
    (network, contract_address, token_id, owner, item_id, issued_id, wearable_id, ens_subdomain,
     minted_block, minted_at, transferred_block, transferred_log, transferred_at, sold_at)
SELECT $1, lt.contract_address, lt.token_id, NULLIF(lt.to_address, $4),
       CASE WHEN $1 = 'matic' THEN div(lt.token_id, $5::numeric) END,
       CASE WHEN $1 = 'matic' THEN mod(lt.token_id, $5::numeric) ELSE i.issued_id END,
       i.wearable_id, n.subdomain, ft.block_number, ft.block_time, lt.block_number, lt.log_index, lt.block_time, s.sold_at
FROM latest_transfer lt
JOIN first_transfer ft ON (ft.contract_address, ft.token_id) = (lt.contract_address, lt.token_id)
LEFT JOIN issue i ON (i.contract_address, i.token_id) = (lt.contract_address, lt.token_id)
LEFT JOIN name n ON (n.contract_address, n.token_id) = (lt.contract_address, lt.token_id)
LEFT JOIN sold s ON (s.contract_address, s.token_id) = (lt.contract_address, lt.token_id)
ON CONFLICT (network, contract_address, token_id) DO UPDATE SET
    owner = EXCLUDED.owner, item_id = EXCLUDED.item_id, issued_id = EXCLUDED.issued_id,
    wearable_id = EXCLUDED.wearable_id, ens_subdomain = EXCLUDED.ens_subdomain,
    minted_block = EXCLUDED.minted_block, minted_at = EXCLUDED.minted_at,
    transferred_block = EXCLUDED.transferred_block, transferred_log = EXCLUDED.transferred_log,
    transferred_at = EXCLUDED.transferred_at, sold_at = EXCLUDED.sold_at
-- Keep both comparison tuples in the same order as every column in SET.
WHERE (nft.owner, nft.item_id, nft.issued_id, nft.wearable_id, nft.ens_subdomain, nft.minted_block, nft.minted_at,
       nft.transferred_block, nft.transferred_log, nft.transferred_at, nft.sold_at)
    IS DISTINCT FROM (EXCLUDED.owner, EXCLUDED.item_id, EXCLUDED.issued_id, EXCLUDED.wearable_id, EXCLUDED.ens_subdomain,
       EXCLUDED.minted_block, EXCLUDED.minted_at, EXCLUDED.transferred_block, EXCLUDED.transferred_log,
       EXCLUDED.transferred_at, EXCLUDED.sold_at)";

/// The legacy order fold: the latest order event per touched token decides
/// the status; the order it names supplies the listing's price, expiry and
/// creation time. An unchanged row is not updated, as in [`FOLD_NFT_SQL`].
const FOLD_ORDER_SQL: &str = "
WITH touched AS (
    SELECT DISTINCT contract_address, token_id FROM shop.nft_event
    WHERE network = $1 AND block_number > $2 AND kind IN ('order_created', 'order_successful', 'order_cancelled')
),
latest AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id) e.*
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind IN ('order_created', 'order_successful', 'order_cancelled')
    ORDER BY e.contract_address, e.token_id, e.block_number DESC, e.log_index DESC
),
created AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id, e.detail) e.contract_address, e.token_id, e.detail, e.amount, e.expires_at, e.block_time
    FROM shop.nft_event e JOIN touched t ON (t.contract_address, t.token_id) = (e.contract_address, e.token_id)
    WHERE e.network = $1 AND e.kind = 'order_created'
    ORDER BY e.contract_address, e.token_id, e.detail, e.block_number DESC, e.log_index DESC
)
INSERT INTO shop.nft_order
    (network, contract_address, token_id, order_id, marketplace_address, status, seller, buyer, price, expires_at,
     created_at, updated_at, updated_block, updated_log)
SELECT $1, l.contract_address, l.token_id, l.detail, l.emitter,
       CASE l.kind WHEN 'order_created' THEN 'open' WHEN 'order_successful' THEN 'sold' ELSE 'cancelled' END,
       COALESCE(l.from_address, $3), CASE WHEN l.kind = 'order_successful' THEN l.to_address END,
       COALESCE(c.amount, l.amount, 0), COALESCE(c.expires_at, l.expires_at, 0),
       COALESCE(c.block_time, l.block_time), l.block_time, l.block_number, l.log_index
FROM latest l
LEFT JOIN created c ON (c.contract_address, c.token_id, c.detail) = (l.contract_address, l.token_id, l.detail)
ON CONFLICT (network, contract_address, token_id) DO UPDATE SET
    order_id = EXCLUDED.order_id, marketplace_address = EXCLUDED.marketplace_address, status = EXCLUDED.status,
    seller = EXCLUDED.seller, buyer = EXCLUDED.buyer, price = EXCLUDED.price, expires_at = EXCLUDED.expires_at,
    created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at,
    updated_block = EXCLUDED.updated_block, updated_log = EXCLUDED.updated_log
-- Keep both comparison tuples in the same order as every column in SET.
WHERE (nft_order.order_id, nft_order.marketplace_address, nft_order.status, nft_order.seller, nft_order.buyer,
       nft_order.price, nft_order.expires_at, nft_order.created_at, nft_order.updated_at, nft_order.updated_block,
       nft_order.updated_log)
    IS DISTINCT FROM (EXCLUDED.order_id, EXCLUDED.marketplace_address, EXCLUDED.status, EXCLUDED.seller, EXCLUDED.buyer,
       EXCLUDED.price, EXCLUDED.expires_at, EXCLUDED.created_at, EXCLUDED.updated_at, EXCLUDED.updated_block,
       EXCLUDED.updated_log)";

/// Predicate on one `shop.nft_contract` row with a backfill still outstanding.
pub(super) const BACKFILL_PENDING_SQL: &str = "backfill_from_block IS NOT NULL AND COALESCE(backfilled_to_block, backfill_from_block - 1) < walked_from_block - 1";

fn backfills_owed_sql() -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM shop.nft_contract WHERE network = $1 AND {BACKFILL_PENDING_SQL}"
    ))
}

/// Clears `net`'s publish marker on `conn`, with the rows that are not yet a
/// complete index.
async fn withdraw_publication(conn: &mut PgConnection, net: ChainNet) -> sqlx::Result<()> {
    sqlx::query("UPDATE shop.chain_cursor SET folded_block = NULL, folded_at = NULL WHERE indexer = $1 AND network = $2")
        .bind(INDEXER_NFT)
        .bind(net.db_name())
        .execute(conn)
        .await?;
    Ok(())
}

/// The rows each fold inserted or changed; a row it already held as folded
/// is not counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoldCounts {
    pub nfts: u64,
    pub orders: u64,
    /// The rows of `shop.legacy_order` written (`legacy_orders`).
    pub legacy_orders: u64,
    pub land_data: u64,
    /// The contracts whose backfill the lane still owes, counted in the
    /// fold's transaction.
    pub backfills_owed: i64,
}

/// The fold transaction's settings.
///
/// A job, not a request (the land_authz fold's reasons): the rebuild after a
/// catch-up folds millions of rows.
///
/// Every statement in it is planned for its own values. `block_number > $2`
/// is one block's keys in a steady pass and a network's whole history in a
/// rebuild. A generic plan cannot see `$2`, and a statement prepared on a
/// pooled connection may switch to one after its fifth execution there. The
/// pre-count planned generically read all of `shop.nft_event`: 17.5 s on the
/// deployed host, against 0.1 ms planned for its values (`METRICS.md` "NFT
/// fold custom plans").
///
/// A setting rather than unnamed statements: it covers the statements the
/// legacy order and land data folds run in this transaction too, and it also
/// holds where the session's own `plan_cache_mode` forces generic plans,
/// which an unnamed statement would follow.
async fn fold_settings(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("SELECT set_config('statement_timeout', '3600s', true), set_config('plan_cache_mode', 'force_custom_plan', true)")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The three folds of `net` in one transaction: the keys an event past
/// `since` touched (`None`: every key) and every token of a contract whose
/// backfill completed since (`refold_owed`, cleared here), each over its
/// whole history; `land_data` reads only the window. While a contract
/// still owes its backfill the fold is unpublishable, and the same
/// transaction clears the network's publish marker, so no reader takes
/// these rows for a complete index. The close holds such a fold
/// (`ChainIndex::holds_fold`); the clear covers a fold run past that hold.
pub async fn fold(
    pool: &PgPool,
    net: ChainNet,
    since: Option<i64>,
    owner: &chain_walk::Owner,
) -> anyhow::Result<FoldCounts> {
    let mut tx = pool.begin().await?;
    fold_settings(&mut tx).await?;
    let range = chain_walk::EventLog::Nfts.prepare(&mut tx, since).await?;
    owner.check(&mut tx).await?;
    let contracts: Vec<String> = sqlx::query_scalar("SELECT contract_address FROM shop.nft_contract WHERE network = $1 AND refold_owed FOR UPDATE")
        .bind(net.db_name())
        .fetch_all(&mut *tx)
        .await?;
    let plan = range.plan(async |since| {
        let (touched, events): (i64, bool) = sqlx::query_as(COUNT_TOUCHED_SQL)
            .bind(net.db_name())
            .bind(since)
            .bind(&contracts)
            .fetch_one(&mut *tx)
            .await?;
        if touched <= NESTED_LOOP_TOUCHED_MAX {
            sqlx::query("SELECT set_config('enable_mergejoin', 'off', true), set_config('enable_hashjoin', 'off', true)")
                .execute(&mut *tx)
                .await?;
        }
        Ok(events || !contracts.is_empty())
    }).await?;
    let since = range.since();
    let (nfts, orders) = if plan == chain_walk::FoldPlan::Idle {
        (0, 0)
    } else {
        let nfts = sqlx::query(FOLD_NFT_SQL)
            .bind(net.db_name())
            .bind(since)
            .bind(&contracts)
            .bind(ZERO_ADDRESS)
            .bind(TWO_POW_216)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let orders = sqlx::query(FOLD_ORDER_SQL)
            .bind(net.db_name())
            .bind(since)
            .bind(ZERO_ADDRESS)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        (nfts, orders)
    };
    // The book consumes its own repair queue and can lag the NFT marker.
    let legacy_orders = super::legacy_orders::fold(&mut tx, net, since).await?;
    let land_data = if net == ChainNet::Ethereum && plan != chain_walk::FoldPlan::Idle {
        fold_land_data(&mut tx, since).await?
    } else {
        0
    };
    if !contracts.is_empty() {
        sqlx::query("UPDATE shop.nft_contract SET refold_owed = false WHERE network = $1 AND contract_address = ANY($2)")
            .bind(net.db_name())
            .bind(&contracts)
            .execute(&mut *tx)
            .await?;
    }
    let backfills_owed: i64 = sqlx::query_scalar(backfills_owed_sql())
        .bind(net.db_name())
        .fetch_one(&mut *tx)
        .await?;
    if backfills_owed > 0 {
        withdraw_publication(&mut tx, net).await?;
    }
    tx.commit().await?;
    Ok(FoldCounts {
        nfts,
        orders,
        legacy_orders,
        land_data,
        backfills_owed,
    })
}

/// Materialized so the per-token order does not shape the window's scan.
pub(super) const LAND_DATA_SQL: &str = "WITH w AS MATERIALIZED (\
    SELECT contract_address, token_id, detail, block_number, log_index, block_time FROM shop.nft_event \
    WHERE network = 'ethereum' AND kind = 'land_data' AND block_number > $1 AND ($2::text IS NULL OR contract_address = $2) \
      AND (to_address IS NULL OR contract_address <> $3 OR block_number > COALESCE((SELECT ceiling FROM shop.worker_progress \
           WHERE worker='nft_estate_creations' AND scope=1 AND position < ceiling), -1))) \
SELECT w.contract_address, w.token_id::text AS token_id, w.detail, w.block_number, w.log_index, w.block_time \
FROM w ORDER BY w.contract_address, w.token_id, w.block_number DESC, w.log_index DESC";

/// The latest parcel Update or valid estate document per touched token, parsed in Rust (the CSV
/// has quoting SQL would re-implement badly) and upserted, with its log's time and the block that
/// time is for (`updated_time`, `updated_time_block`). A row already holding
/// those values is not updated.
async fn fold_land_data(conn: &mut PgConnection, since: i64) -> anyhow::Result<u64> {
    fold_registry_data(conn, since, None).await
}

async fn fold_registry_data(
    conn: &mut PgConnection,
    since: i64,
    registry: Option<&str>,
) -> anyhow::Result<u64> {
    // The cross-chain `block_number` misestimate (see `NESTED_LOOP_TOUCHED_MAX`) makes custom plans scan the table.
    if since >= 0 {
        sqlx::query("SET LOCAL enable_seqscan = off")
            .execute(&mut *conn)
            .await?;
    }
    let mut rows = sqlx::query(LAND_DATA_SQL)
        .bind(since)
        .bind(registry)
        .bind(ESTATE_REGISTRY_MAINNET)
        .fetch(&mut *conn);
    type Columns = (
        Vec<String>,
        Vec<String>,
        Vec<Option<String>>,
        Vec<Option<String>>,
        Vec<i64>,
        Vec<i32>,
        Vec<i64>,
    );
    let mut cols: Columns = Default::default();
    while let Some(r) = rows.try_next().await? {
        let contract: String = r.get("contract_address");
        let token: String = r.get("token_id");
        // Newest first within each token. Rejected estate documents leave the last valid one in force.
        if cols.0.last() == Some(&contract) && cols.1.last() == Some(&token) {
            continue;
        }
        let raw = r.get::<Option<&str>, _>("detail");
        let (name, description) = if matches!(
            contract.as_str(),
            ESTATE_REGISTRY_MAINNET | ESTATE_REGISTRY_SEPOLIA
        ) {
            let Some(fields) = raw.and_then(parse_estate_data) else {
                continue;
            };
            fields
        } else {
            // A malformed parcel Update clears both fields at its own position.
            raw.and_then(parse_land_data).unwrap_or_default()
        };
        cols.0.push(contract);
        cols.1.push(token);
        cols.2.push(name);
        cols.3.push(description);
        cols.4.push(r.get("block_number"));
        cols.5.push(r.get("log_index"));
        cols.6.push(r.get("block_time"));
    }
    drop(rows);
    let mut written = 0;
    for start in (0..cols.0.len()).step_by(1_000) {
        let end = (start + 1_000).min(cols.0.len());
        // Keep both comparison tuples in the same order as every column in SET.
        written += sqlx::query(
            "INSERT INTO shop.land_data (token_address, token_id, name, description, updated_block, updated_log, updated_time, updated_time_block) \
             SELECT a, t::numeric, n, d, b, l, bt, b FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::bigint[], $6::int[], $7::bigint[]) AS u(a, t, n, d, b, l, bt) \
             ON CONFLICT (token_address, token_id) DO UPDATE SET name = EXCLUDED.name, description = EXCLUDED.description, \
                 updated_block = EXCLUDED.updated_block, updated_log = EXCLUDED.updated_log, \
                 updated_time = EXCLUDED.updated_time, updated_time_block = EXCLUDED.updated_time_block \
             WHERE (land_data.name, land_data.description, land_data.updated_block, land_data.updated_log, \
                    land_data.updated_time, land_data.updated_time_block) \
                 IS DISTINCT FROM (EXCLUDED.name, EXCLUDED.description, EXCLUDED.updated_block, EXCLUDED.updated_log, \
                    EXCLUDED.updated_time, EXCLUDED.updated_time_block)",
        )
        .bind(&cols.0[start..end])
        .bind(&cols.1[start..end])
        .bind(&cols.2[start..end])
        .bind(&cols.3[start..end])
        .bind(&cols.4[start..end])
        .bind(&cols.5[start..end])
        .bind(&cols.6[start..end])
        .execute(&mut *conn)
        .await?
        .rows_affected();
    }
    Ok(written)
}

/// Fills the stored time of every LAND and estate name that lacks its
/// position's: the rows written before the columns existed, and those an
/// older binary folded during a rollout. One statement, run once per index
/// (at each lease acquisition, and after an attempt is cut short) after its
/// first Ethereum fold commits ([`NftIndex`]'s `fold`), rather than in
/// step 0135, so the table's exclusive lock never covers the log's read
/// (about 2.3 s cold on the dev database). It takes row locks only, which the
/// map's reads do not wait for, and no cursor lock: the names authorization's
/// publication hold (`chain_index::names::hold_index_publication`) waits for
/// that row. The same index's later folds and rewinds run after it, in the
/// same pass loop. A row another process's fold moves or deletes while it runs is
/// re-read and skipped: a moved row no longer joins the log the statement
/// read. A row whose log has no positive time keeps what it has, and the
/// reader takes the log, until a run after the log's time is set fills it: a
/// row the fold stored with time `0` is matched as well as one whose stored
/// time is for another block. A lease handover inside a fill that changes
/// rows can deadlock it with the new holder's fold: PostgreSQL aborts one of
/// them after `deadlock_timeout`, a fill runs again after the next fold and a
/// fold's attempt is retried, so nothing is lost. Returns the rows filled.
pub(super) async fn fill_land_data_times(pool: &PgPool) -> anyhow::Result<u64> {
    Ok(sqlx::query(FILL_LAND_DATA_TIMES_SQL)
        .execute(pool)
        .await?
        .rows_affected())
}

/// [`fill_land_data_times`]'s statement.
const FILL_LAND_DATA_TIMES_SQL: &str = "UPDATE shop.land_data d \
    SET updated_time = e.block_time, updated_time_block = d.updated_block \
    FROM shop.nft_event e \
    WHERE e.network = 'ethereum' AND e.block_number = d.updated_block AND e.log_index = d.updated_log \
      AND e.block_time > 0 \
      AND (d.updated_time_block IS DISTINCT FROM d.updated_block OR d.updated_time <= 0)";

/// A catalogue collection the walk may take in.
#[derive(Clone, Debug)]
struct Collection {
    address: String,
    created_at: i64,
}

/// A walked contract (`shop.nft_contract`).
#[derive(Clone, Debug, sqlx::FromRow)]
pub struct WalkedContract {
    pub contract_address: String,
    pub walked_from_block: i64,
    pub backfill_from_block: Option<i64>,
    pub backfilled_to_block: Option<i64>,
}

impl WalkedContract {
    fn overlaps(&self, from: u64, to: u64) -> bool {
        let (from, to) = (
            i64::try_from(from).unwrap_or(i64::MAX),
            i64::try_from(to).unwrap_or(i64::MAX),
        );
        self.walked_from_block <= to
            || self
                .backfill_from_block
                .zip(self.backfilled_to_block)
                .is_some_and(|(first, last)| first <= to && last >= from)
    }

    /// The range the backfill lane still owes, if any.
    pub fn owed(&self) -> Option<(i64, i64)> {
        let from = self.backfill_from_block?;
        let next = self.backfilled_to_block.map_or(from, |b| b + 1);
        (next < self.walked_from_block).then_some((next, self.walked_from_block - 1))
    }
}

/// One network's side of the walk. `pending` carries the contracts a
/// window's groups took in for the first time to the `write` of the same
/// window (the same transaction records them).
pub struct NftIndex {
    pub net: ChainNet,
    deployments: Deployments,
    check_catalogue: bool,
    pending: Mutex<Vec<(String, i64, Option<i64>)>>,
    collections: Mutex<Option<Vec<Collection>>>,
    walked: Mutex<Option<HashMap<String, WalkedContract>>>,
    /// The cursor's start: nothing before it is the walk's (a bounded
    /// window's history, or none at all for a full one).
    walk_start: Mutex<Option<u64>>,
    legacy_book_lane: super::legacy_orders::RebuildLane,
    /// Whether this index has run [`fill_land_data_times`]: once per index,
    /// after its first Ethereum fold. A new index (at each lease acquisition,
    /// and after an attempt is cut short) runs it again; with nothing left to
    /// fill it reads the table once and writes nothing.
    land_data_times_filled: AtomicBool,
}

impl NftIndex {
    pub fn new(net: ChainNet) -> Self {
        Self::with_deployments(net, Deployments::mainnet(net))
    }

    pub fn for_chain(net: ChainNet, chain_id: i64) -> Option<Self> {
        Some(Self::with_deployments(
            net,
            Deployments::for_chain(net, chain_id)?,
        ))
    }

    fn with_deployments(net: ChainNet, deployments: Deployments) -> Self {
        Self {
            net,
            deployments,
            check_catalogue: false,
            pending: Mutex::new(Vec::new()),
            collections: Mutex::new(None),
            walked: Mutex::new(None),
            walk_start: Mutex::new(None),
            legacy_book_lane: super::legacy_orders::RebuildLane::default(),
            land_data_times_filled: AtomicBool::new(false),
        }
    }

    /// A scheduled pass checks the catalogue again when it loads its set.
    pub(super) fn with_catalogue_gate(mut self) -> Self {
        self.check_catalogue = true;
        self
    }

    /// The catalogue rows and previously walked contracts of this network
    /// on one checked snapshot, read once per pass.
    async fn load(
        &self,
        pool: &PgPool,
    ) -> anyhow::Result<(Vec<Collection>, HashMap<String, WalkedContract>)> {
        if let (Some(c), Some(w)) = (self.collections.lock().clone(), self.walked.lock().clone()) {
            return Ok((c, w));
        }
        let mut tx =
            catalogue_snapshot(pool, self.net, self.chain_id(), self.check_catalogue).await?;
        let rows = sqlx::query("SELECT contract_address, created_at FROM shop.collections WHERE network = $1 AND chain_id = $2 AND ($3 OR testnet_verified) ORDER BY created_at, contract_address")
            .bind(self.net.db_name())
            .bind(casts::to_i32(self.deployments.chain_id)?)
            .bind(self.deployments.chain_id == self.net.chain_id())
            .fetch_all(&mut *tx)
            .await?;
        let collections: Vec<Collection> = rows
            .iter()
            .map(|r| Collection {
                address: r.get("contract_address"),
                created_at: r.get("created_at"),
            })
            .collect();
        let walked = sqlx::query_as::<_, WalkedContract>(
            "SELECT contract_address, walked_from_block, backfill_from_block, backfilled_to_block
             FROM shop.nft_contract WHERE network = $1",
        )
        .bind(self.net.db_name())
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .map(|row| (row.contract_address.clone(), row))
        .collect::<HashMap<_, _>>();
        let start = chain_walk::cursor(&mut *tx, INDEXER_NFT, self.net)
            .await?
            .map_or(self.deployments.start, |c| {
                casts::to_u64(c.start_block).unwrap_or(0)
            });
        tx.commit().await?;
        *self.walk_start.lock() = Some(start);
        *self.collections.lock() = Some(collections.clone());
        *self.walked.lock() = Some(walked.clone());
        Ok((collections, walked))
    }

    /// Forget the per-pass caches (a new pass rereads the catalogue).
    pub fn reset(&self) {
        *self.collections.lock() = None;
        *self.walked.lock() = None;
        *self.walk_start.lock() = None;
        self.pending.lock().clear();
    }
}

/// Why an NFT or sales walk cannot read this network's catalogue. A
/// projection that stands survives a catch-up close that clears the
/// cursor's fold marker. A rewind clears its projection height.
pub(super) async fn catalogue_wait<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    net: ChainNet,
    chain_id: i64,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CASE
           WHEN p.owned_at IS NOT NULL THEN CASE
             WHEN p.projected_through <= c.last_block AND c.chain_id = $2 AND c.full_history
               AND c.quarantined_at IS NULL AND c.diverged_at IS NULL
             THEN NULL ELSE 'waiting for the collections projection to stand' END
           WHEN m.last_complete_pass_at IS NOT NULL
             AND (m.chain_id = $2 OR ($3 AND m.chain_id IS NULL AND m.pass_block_hash IS NULL))
           THEN NULL ELSE 'waiting for the collections mirror''s first complete pass' END
         FROM (SELECT $1::text AS network) AS n
         LEFT JOIN shop.collection_projection p USING (network)
         LEFT JOIN shop.chain_cursor c ON c.network = n.network AND c.indexer = 'collections'
         LEFT JOIN shop.mirror_state m ON m.network = n.network AND m.mirror = 'collections'",
    )
    .bind(net.db_name())
    .bind(chain_id)
    .bind(chain_id == net.chain_id())
    .fetch_one(executor)
    .await
}

/// A scheduled walk reads its gate and address rows in the same snapshot.
/// A hand-back between the preliminary job gate and this read must wait for
/// the mirror even when the old gate admitted the pass.
pub(super) async fn catalogue_snapshot(
    pool: &PgPool,
    net: ChainNet,
    chain_id: i64,
    check_catalogue: bool,
) -> anyhow::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = crate::chain_index::catalogue::read_snapshot(pool).await?;
    if check_catalogue && let Some(why) = catalogue_wait(&mut *tx, net, chain_id).await? {
        anyhow::bail!("{} walk catalogue: {why}", net.db_name());
    }
    Ok(tx)
}

#[cfg(test)]
pub(super) async fn mirror_complete(pool: &PgPool, net: ChainNet, chain_id: i64) -> bool {
    catalogue_wait(pool, net, chain_id)
        .await
        .is_ok_and(|why| why.is_none())
}

#[async_trait::async_trait]
impl ChainIndex for NftIndex {
    fn cursor_only_publication(&self) -> bool {
        true
    }

    fn indexer(&self) -> &'static str {
        INDEXER_NFT
    }

    fn abandon(&self) {
        self.reset();
    }

    fn begin_pass(&self) {
        self.reset();
    }

    /// A walk that owes a backfill, or whose legacy order book has a rebuild
    /// open, runs its lanes, alone: a shared pass skips them.
    async fn walks_alone(&self, pool: &PgPool) -> anyhow::Result<bool> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS (SELECT 1 FROM shop.nft_contract WHERE network = $1 AND {BACKFILL_PENDING_SQL}) \
                 OR EXISTS (SELECT 1 FROM shop.legacy_order_rebuild WHERE network = $1)"
        )))
        .bind(self.net.db_name())
        .fetch_one(pool)
        .await?)
    }

    /// A walk that owes a backfill leaves its fold to the pass whose lanes
    /// complete it.
    async fn holds_fold(&self, pool: &PgPool) -> anyhow::Result<bool> {
        let owed: i64 = sqlx::query_scalar(backfills_owed_sql())
            .bind(self.net.db_name())
            .fetch_one(pool)
            .await?;
        Ok(owed > 0)
    }

    fn net(&self) -> ChainNet {
        self.net
    }

    fn chain_id(&self) -> i64 {
        self.deployments.chain_id
    }

    fn start_block(&self) -> u64 {
        self.deployments.start
    }

    async fn groups(
        &self,
        pool: &PgPool,
        from: u64,
        to: u64,
        anchor: (u64, i64),
    ) -> anyhow::Result<Vec<LogGroup>> {
        let (collections, walked) = self.load(pool).await?;
        let walk_start = self.walk_start.lock().unwrap_or(self.deployments.start);
        let bound = chain_walk::time_at_most(self.net, anchor, to);
        let before_from = chain_walk::time_at_most(self.net, anchor, from.saturating_sub(1));
        let mut addresses: Vec<String> = self
            .deployments
            .fixed_contracts()
            .into_iter()
            .filter(|(_, deployed)| *deployed <= to)
            .map(|(a, _)| a.to_string())
            .collect();
        // The catalogue may shrink during a rebuild or hand-back. Once
        // the walk records a contract, keep reading it until the NFT walk
        // itself rewinds past its admission. Historical source comparisons
        // also need the backfill prefix that the walk read before admission.
        addresses.extend(
            walked
                .values()
                .filter(|row| row.overlaps(from, to))
                .map(|row| row.contract_address.clone()),
        );
        let mut pending = Vec::new();
        for c in &collections {
            if walked.contains_key(&c.address) {
                addresses.push(c.address.clone());
            } else if c.created_at <= bound {
                addresses.push(c.address.clone());
                // Taken in only now: when it may predate this window, the
                // blocks since the walk's start before it are owed by the
                // backfill lane (the first window of a walk owes nothing).
                let backfill = (c.created_at <= before_from && from > walk_start)
                    .then(|| {
                        casts::to_i64(
                            chain_walk::block_at_or_before(self.net, anchor, c.created_at)
                                .max(walk_start)
                                .min(from - 1),
                        )
                    })
                    .transpose()?;
                pending.push((c.address.clone(), casts::to_i64(from)?, backfill));
            }
        }
        addresses.sort();
        addresses.dedup();
        *self.pending.lock() = pending;
        let mut groups = vec![LogGroup {
            addresses,
            topics: collection_topics(self.net),
        }];
        if let Some(registries) = self.deployments.land {
            groups.push(LogGroup {
                addresses: vec![registries.land_registry.to_string()],
                topics: json!([[TOPIC_LAND_UPDATE]]),
            });
            groups.push(LogGroup {
                addresses: vec![registries.estate_registry.to_string()],
                topics: json!([[TOPIC_CREATE_ESTATE, TOPIC_LAND_UPDATE]]),
            });
        }
        Ok(groups)
    }

    async fn write(
        &self,
        conn: &mut PgConnection,
        logs: &[RpcLog],
        times: &HashMap<i64, i64>,
    ) -> anyhow::Result<usize> {
        let mut rows = Vec::with_capacity(logs.len());
        for log in logs {
            let block = chain_walk::log_position(log).0;
            match decode_log(log, times.get(&block).copied().unwrap_or(0)) {
                Ok(Some(row)) => rows.push(row),
                Ok(None) => {}
                // A contract of the set emitting a shape outside the model
                // (a non-standard token) is logged and skipped, never a
                // stalled walk; a malformed standard log is the same data.
                Err(e) => {
                    tracing::warn!(error = %e, network = self.net.db_name(), "nft index: skipping a log it cannot decode")
                }
            }
        }
        let written = insert_events(conn, self.net, &rows).await?;
        let pending = std::mem::take(&mut *self.pending.lock());
        if !pending.is_empty() {
            let (addrs, froms, backfills): (Vec<String>, Vec<i64>, Vec<Option<i64>>) = pending
                .iter()
                .cloned()
                .fold((vec![], vec![], vec![]), |mut acc, (a, f, b)| {
                    acc.0.push(a);
                    acc.1.push(f);
                    acc.2.push(b);
                    acc
                });
            sqlx::query(
                "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block) \
                 SELECT $1, a, f, b FROM UNNEST($2::text[], $3::bigint[], $4::bigint[]) AS u(a, f, b) \
                 ON CONFLICT (network, contract_address) DO NOTHING",
            )
            .bind(self.net.db_name())
            .bind(&addrs)
            .bind(&froms)
            .bind(&backfills)
            .execute(&mut *conn)
            .await?;
            if let Some(w) = self.walked.lock().as_mut() {
                for (address, walked_from_block, backfill_from_block) in pending {
                    let key = address.clone();
                    w.entry(key).or_insert(WalkedContract {
                        contract_address: address,
                        walked_from_block,
                        backfill_from_block,
                        backfilled_to_block: None,
                    });
                }
            }
        }
        Ok(written)
    }

    async fn record_coverage(
        &self,
        conn: &mut PgConnection,
        previous: (i64, Option<&str>),
        end: &crate::chain_index::rpc::BlockHeader,
    ) -> anyhow::Result<()> {
        if self.chain_id() == ChainNet::Ethereum.chain_id() {
            estate_repair::record(
                conn,
                previous,
                (casts::to_i64(end.number)?, Some(&end.hash)),
            )
            .await?;
        }
        Ok(())
    }

    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        // The deleted rows' tokens are refolded from what remains; a token
        // whose only transfers were reorged out loses its row.
        let gone: Vec<(String, String)> = sqlx::query_as(
            "DELETE FROM shop.nft_event WHERE network = $1 AND block_number > $2 RETURNING contract_address, token_id::text",
        )
        .bind(self.net.db_name())
        .bind(to)
        .fetch_all(&mut *conn)
        .await?;
        let (contracts, tokens): (Vec<String>, Vec<String>) = gone.into_iter().unzip();
        sqlx::query(
            "DELETE FROM shop.nft n USING UNNEST($2::text[], $3::text[]) AS g(c, t) \
             WHERE n.network = $1 AND n.contract_address = g.c AND n.token_id = g.t::numeric",
        )
        .bind(self.net.db_name())
        .bind(&contracts)
        .bind(&tokens)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "DELETE FROM shop.nft_order o USING UNNEST($2::text[], $3::text[]) AS g(c, t) \
             WHERE o.network = $1 AND o.contract_address = g.c AND o.token_id = g.t::numeric",
        )
        .bind(self.net.db_name())
        .bind(&contracts)
        .bind(&tokens)
        .execute(&mut *conn)
        .await?;
        super::legacy_orders::rewind(&mut *conn, self.net, to, &contracts, &tokens).await?;
        // LAND data is keyed by (token_address, token_id) and folded only for
        // keys with a remaining document: a key whose documents were all reorged
        // out would otherwise keep a row past the cursor. The rebuild below
        // restores the rows of every key that still has one.
        if self.net == ChainNet::Ethereum {
            if self.chain_id() == ChainNet::Ethereum.chain_id() {
                estate_repair::rewind(conn, to).await?;
            }
            sqlx::query(
                "DELETE FROM shop.land_data l USING UNNEST($1::text[], $2::text[]) AS g(c, t) \
                 WHERE l.token_address = g.c AND l.token_id = g.t::numeric",
            )
            .bind(&contracts)
            .bind(&tokens)
            .execute(&mut *conn)
            .await?;
        }
        // Contracts taken in past the rewind are taken in again.
        sqlx::query("DELETE FROM shop.nft_contract WHERE network = $1 AND walked_from_block > $2")
            .bind(self.net.db_name())
            .bind(to)
            .execute(&mut *conn)
            .await?;
        // The bids fold inferred sellers from these transfers: it infers
        // again the seller of every bid created past the rewind. Every
        // network's sales walk folds bids.
        sqlx::query("INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ($1, $2)")
            .bind(self.net.db_name())
            .bind(to)
            .execute(&mut *conn)
            .await?;
        // The cleared marker makes the next fold a rebuild, which also
        // restores the deleted keys' rows from their remaining history.
        Ok(())
    }

    async fn fold(
        &self,
        pool: &PgPool,
        since: Option<i64>,
        _upto: i64,
        owner: &chain_walk::Owner,
    ) -> anyhow::Result<bool> {
        let counts = fold(pool, self.net, since, owner).await?;
        tracing::info!(
            network = self.net.db_name(),
            nfts = counts.nfts,
            orders = counts.orders,
            legacy_orders = counts.legacy_orders,
            land_data = counts.land_data,
            "nft index: folded"
        );
        if self.net == ChainNet::Ethereum && !self.land_data_times_filled.load(Ordering::Relaxed) {
            // The fold has committed: a failure here leaves it published and
            // is retried after the next fold.
            match fill_land_data_times(pool).await {
                Ok(filled) => {
                    self.land_data_times_filled.store(true, Ordering::Relaxed);
                    tracing::info!(filled, "nft index: land name times filled");
                }
                Err(error) => {
                    tracing::warn!(%error, "nft index: land name times not filled; retried after the next fold");
                }
            }
        }
        Ok(counts.backfills_owed == 0)
    }

    async fn after_publish(
        &self,
        pool: &PgPool,
        source: &dyn chain_walk::LogSource,
        owner: &chain_walk::Owner,
        window_blocks: u64,
        remaining: usize,
    ) -> anyhow::Result<usize> {
        if self.chain_id() == ChainNet::Ethereum.chain_id() {
            estate_repair::step(pool, source, owner, window_blocks, remaining).await
        } else {
            Ok(0)
        }
    }

    async fn lanes(
        &self,
        pool: &PgPool,
        owner: &chain_walk::Owner,
        reader: &mut chain_walk::Backfill<'_>,
    ) -> anyhow::Result<()> {
        // The private legacy order build spends a bounded share of this
        // pass. A restart resumes at the last committed step.
        let deadline = std::time::Instant::now() + LEGACY_BOOK_REBUILD_PER_PASS;
        if let Err(error) = super::legacy_orders::run_rebuild(
            pool,
            self.net,
            owner,
            deadline,
            &self.legacy_book_lane,
        )
        .await
        {
            tracing::warn!(network = self.net.db_name(), %error, "legacy order book: rebuild batch deferred");
        }
        let owed: Vec<WalkedContract> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT contract_address, walked_from_block, backfill_from_block, backfilled_to_block FROM shop.nft_contract \
             WHERE network = $1 AND {BACKFILL_PENDING_SQL} ORDER BY walked_from_block, contract_address"
        )))
        .bind(self.net.db_name())
        .fetch_all(pool)
        .await?;
        // A pass the lanes pause never closes: the hold's limit is kept here
        // too, before the loop, so a lane that keeps failing cannot outlast it.
        // A pass that completes the backfill republishes at its close.
        if !owed.is_empty()
            && chain_walk::standing_publication(pool, INDEXER_NFT, self.net).await? == Some(false)
        {
            let mut tx = pool.begin().await?;
            owner.check(&mut tx).await?;
            withdraw_publication(&mut tx, self.net).await?;
            tx.commit().await?;
            chain_walk::FOLD_HOLDS
                .handle([INDEXER_NFT, self.net.db_name(), "expired"])
                .increment(1);
            tracing::warn!(
                network = self.net.db_name(),
                "nft index: a backfill is owed past the ready window; the publication is withdrawn"
            );
        }
        for contract in owed {
            let Some((mut next, last)) = contract.owed() else {
                continue;
            };
            let group = [LogGroup {
                addresses: vec![contract.contract_address.clone()],
                topics: collection_topics(self.net),
            }];
            while next <= last {
                let to = (next + 10_000 - 1).min(last);
                let Some((w, times)) = reader
                    .read(casts::to_u64(next)?, casts::to_u64(to)?, &group)
                    .await
                    .with_context(|| {
                        format!("backfill of {} [{next}, {to}]", contract.contract_address)
                    })?
                else {
                    return Ok(());
                };
                let mut rows = Vec::new();
                for log in &w.logs {
                    if let Ok(Some(row)) = decode_log(
                        log,
                        times
                            .get(&chain_walk::log_position(log).0)
                            .copied()
                            .unwrap_or(0),
                    ) {
                        rows.push(row);
                    }
                }
                let mut tx = pool.begin().await?;
                // Late rows near the head below the producers' cursors are read again.
                let blocks = rows.iter().map(|r| r.block_number);
                if let (Some(first), Some(last)) = (blocks.clone().min(), blocks.max()) {
                    super::notice_cursor::replay(&mut tx, INDEXER_NFT, self.net, first - 1, last)
                        .await?;
                }
                owner.check(&mut tx).await?;
                // Rows below the published block would read as published
                // before their fold: withdraw it in this transaction.
                let withdraws = insert_events(&mut tx, self.net, &rows).await? > 0;
                if withdraws {
                    withdraw_publication(&mut tx, self.net).await?;
                }
                sqlx::query(
                    "UPDATE shop.nft_contract SET backfilled_to_block = $3, refold_owed = ($3 >= walked_from_block - 1) \
                     WHERE network = $1 AND contract_address = $2",
                )
                .bind(self.net.db_name())
                .bind(&contract.contract_address)
                .bind(casts::to_i64(w.reached)?)
                .execute(&mut *tx)
                .await?;
                tx.commit().await?;
                if withdraws {
                    chain_walk::BACKFILL_WITHDRAWALS
                        .handle([self.net.db_name()])
                        .increment(1);
                }
                next = casts::to_i64(w.reached)? + 1;
            }
            tracing::info!(network = self.net.db_name(), contract = %contract.contract_address, "nft index: backfill complete; its tokens are refolded at the next fold");
        }
        Ok(())
    }
}

/// The index's state for the operator status route and the tests.
pub async fn status(pool: &PgPool, settings: &chain_walk::IndexSettings) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for net in ChainNet::ALL {
        let c = crate::db::read_scope::named(
            "indexes.status",
            chain_walk::cursor(pool, INDEXER_NFT, net),
        )
        .await
        .ok()
        .flatten();
        let owed: i64 = crate::db::read_scope::named(
            "indexes.status",
            sqlx::query_scalar(backfills_owed_sql())
                .bind(net.db_name())
                .fetch_one(pool),
        )
        .await
        .unwrap_or(0);
        out.insert(net.db_name().to_string(), json!(c.map(|c| json!({
            "lastBlock": c.last_block, "foldedBlock": c.folded_block, "fullHistory": c.full_history,
            "ready": chain_walk::fresh_fold_on(&c, settings.chain_id(net), chrono::Utc::now()).is_some(), "reorgRewinds": c.reorg_rewinds, "divergedAt": c.diverged_at, "backfillsOwed": owed,
        }))));
    }
    serde_json::Value::Object(out)
}

/// The set of networks the nft index may answer for at `now`.
pub async fn ready_networks(
    pool: &PgPool,
    now: chrono::DateTime<chrono::Utc>,
) -> HashSet<ChainNet> {
    let mut out = HashSet::new();
    for net in ChainNet::ALL {
        if chain_walk::ready_cursor(pool, INDEXER_NFT, net, now)
            .await
            .is_some()
        {
            out.insert(net);
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::land_authz::LAND_REGISTRY_MAINNET;
    use alloy_primitives::{Address, FixedBytes, U256, keccak256};
    use alloy_sol_types::SolValue;
    use std::str::FromStr;

    #[test]
    fn the_topics_are_the_keccak_of_their_signatures() {
        for (sig, topic) in [
            ("Transfer(address,address,uint256)", TOPIC_TRANSFER),
            (
                "Issue(address,uint256,bytes32,string,uint256)",
                TOPIC_ISSUE_V1,
            ),
            (
                "NameRegistered(address,address,bytes32,string,uint256)",
                TOPIC_NAME_REGISTERED,
            ),
            (
                "OrderCreated(bytes32,uint256,address,address,uint256,uint256)",
                TOPIC_ORDER_CREATED,
            ),
            (
                "OrderSuccessful(bytes32,uint256,address,address,uint256,address)",
                TOPIC_ORDER_SUCCESSFUL,
            ),
            (
                "OrderCancelled(bytes32,uint256,address,address)",
                TOPIC_ORDER_CANCELLED,
            ),
            ("Update(uint256,address,address,string)", TOPIC_LAND_UPDATE),
        ] {
            assert_eq!(format!("{:#x}", keccak256(sig)), topic, "{sig}");
        }
        assert_eq!(U256::from(1u8) << 216, U256::from_str(TWO_POW_216).unwrap());
    }

    #[tokio::test]
    async fn order_and_land_events_each_wake_a_fold_without_ownership_keys() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let eth = ChainNet::Ethereum;
        let matic = ChainNet::Matic;
        let eth_owner =
            chain_walk::test_owner(&pool, &NftIndex::new(eth), &Default::default()).await;
        let matic_owner =
            chain_walk::test_owner(&pool, &NftIndex::new(matic), &Default::default()).await;
        let ethereum = (eth, &eth_owner);
        let polygon = (matic, &matic_owner);
        for ((net, owner), block, kind, detail, expected) in [
            (ethereum, 1_i64, "order_created", "order-1", (0, 1, 0)),
            (ethereum, 2, "land_data", "0,Parcel,Description", (0, 0, 1)),
            (polygon, 3, "order_created", "order-2", (0, 1, 0)),
        ] {
            sqlx::query(
                "INSERT INTO shop.nft_event
                   (network, block_number, log_index, block_time, kind, emitter, contract_address, token_id, detail)
                 VALUES ($1, $2, 0, 100, $3, $4, $4, 1, $5)",
            )
            .bind(net.db_name())
            .bind(block)
            .bind(kind)
            .bind(LAND_REGISTRY_MAINNET)
            .bind(detail)
            .execute(&pool)
            .await
            .unwrap();
            let counts = fold(&pool, net, Some(block - 1), owner).await.unwrap();
            assert_eq!(
                (counts.nfts, counts.orders, counts.land_data),
                expected,
                "{net:?} {kind}"
            );
        }
        // The newer Polygon order must leave the Ethereum fold idle.
        chain_walk::assert_idle_without_output(
            &pool,
            "LOCK TABLE shop.nft, shop.nft_order, shop.land_data IN ACCESS EXCLUSIVE MODE",
            fold(&pool, eth, Some(2), &eth_owner),
        )
        .await;
    }

    #[tokio::test]
    async fn idle_nft_fold_avoids_output_locks_and_rejects_a_stale_owner() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        for net in [ChainNet::Matic, ChainNet::Ethereum] {
            let ix = NftIndex::new(net);
            let settings = chain_walk::IndexSettings::default();
            let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
            chain_walk::assert_idle_without_output(
                &pool,
                "LOCK TABLE shop.nft, shop.nft_order, shop.land_data IN ACCESS EXCLUSIVE MODE",
                fold(&pool, net, Some(0), &owner),
            )
            .await;
            let successor = chain_walk::test_owner(&pool, &ix, &settings).await;
            assert!(fold(&pool, net, Some(0), &owner).await.is_err());
            assert_eq!(
                fold(&pool, net, None, &successor).await.unwrap(),
                FoldCounts::default()
            );
        }
    }

    /// The fold's statements bounded by `block_number > since`, each with the
    /// arguments of a steady pass at block 987654321.
    fn bounded_fold_statements() -> [(&'static str, &'static str, &'static str); 5] {
        [
            (
                "count_touched",
                COUNT_TOUCHED_SQL,
                "('matic', 987654321, '{}')",
            ),
            (
                "fold_nft",
                FOLD_NFT_SQL,
                "('matic', 987654321, '{}', '0x00', '1')",
            ),
            ("fold_order", FOLD_ORDER_SQL, "('matic', 987654321, '0x00')"),
            (
                "fold_legacy_order",
                super::super::legacy_orders::FOLD_SQL,
                "('matic', 987654321, '0x00')",
            ),
            ("fold_land_data", LAND_DATA_SQL, "(987654321, NULL, '0x00')"),
        ]
    }

    /// Every bounded statement's plan as prepared statements run it, as text.
    async fn prepared_plans(conn: &mut PgConnection) -> Vec<(&'static str, String)> {
        let mut plans = Vec::new();
        for (name, _, args) in bounded_fold_statements() {
            let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (FORMAT JSON) EXECUTE {name}{args}"
            )))
            .fetch_one(&mut *conn)
            .await
            .unwrap();
            plans.push((name, plan.to_string()));
        }
        plans
    }

    /// A connection whose prepared statements run generic plans (what a
    /// statement may switch to after its fifth execution on a pooled
    /// connection) still plans each bounded fold statement for its values
    /// inside the fold's transaction: the plan shows the bound as the constant
    /// it was given, not as `$n`. A bound-parameter EXPLAIN always plans for
    /// the values, so the statements are prepared and run with EXECUTE, as
    /// sqlx runs them.
    #[tokio::test]
    async fn the_fold_plans_its_bounded_statements_for_their_values() {
        use sqlx::Connection;
        const VALUE: &str = "block_number > '987654321'::bigint";
        let Some(pool) = crate::db::scratch::pool(1).await else {
            return;
        };
        let mut conn = pool.acquire().await.unwrap().detach();
        sqlx::raw_sql("SET plan_cache_mode = force_generic_plan")
            .execute(&mut conn)
            .await
            .unwrap();
        for (name, sql, _) in bounded_fold_statements() {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("PREPARE {name} AS {sql}")))
                .execute(&mut conn)
                .await
                .unwrap();
        }
        for (name, plan) in prepared_plans(&mut conn).await {
            assert!(
                plan.contains("block_number > $") && !plan.contains(VALUE),
                "{name}: outside the fold the session's generic plan runs: {plan}"
            );
        }
        let mut tx = conn.begin().await.unwrap();
        fold_settings(&mut tx).await.unwrap();
        for (name, plan) in prepared_plans(&mut tx).await {
            assert!(
                plan.contains(VALUE) && !plan.contains("block_number > $"),
                "{name}: the fold plans it for its values: {plan}"
            );
        }
        tx.rollback().await.unwrap();
        conn.close().await.unwrap();
    }

    pub(crate) fn topic_word(v: U256) -> String {
        format!("0x{:064x}", v)
    }

    pub(crate) fn topic_addr(a: &str) -> String {
        format!("0x{:0>64}", a.trim_start_matches("0x"))
    }

    pub(crate) fn log(
        address: &str,
        topics: Vec<String>,
        data: Vec<u8>,
        block: u64,
        index: u64,
    ) -> RpcLog {
        RpcLog {
            address: address.to_string(),
            topics,
            data: format!("0x{}", hex::encode(data)),
            block_number: format!("0x{block:x}"),
            log_index: format!("0x{index:x}"),
            block_timestamp: Some(format!("0x{:x}", 1_600_000_000 + block)),
            block_hash: None,
            transaction_hash: None,
        }
    }

    pub(crate) fn transfer_log(
        contract: &str,
        from: &str,
        to: &str,
        token: U256,
        block: u64,
        index: u64,
    ) -> RpcLog {
        log(
            contract,
            vec![
                TOPIC_TRANSFER.into(),
                topic_addr(from),
                topic_addr(to),
                topic_word(token),
            ],
            vec![],
            block,
            index,
        )
    }

    #[test]
    fn a_transfer_decodes_with_the_token_in_a_topic_or_in_the_data() {
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000a1";
        let mut minted = transfer_log(c, ZERO_ADDRESS, a, U256::from(5u8), 10, 1);
        minted.transaction_hash = Some(format!("0x{}", "CD".repeat(32)));
        let ev = decode_log(&minted, 7).unwrap().unwrap();
        assert_eq!(
            (
                ev.kind,
                ev.token_id.as_str(),
                ev.to_address.as_deref(),
                ev.from_address.as_deref(),
                ev.tx_hash
            ),
            (
                KIND_TRANSFER,
                "5",
                Some(a),
                Some(ZERO_ADDRESS),
                Some(format!("0x{}", "cd".repeat(32)))
            )
        );
        let mut legacy = log(
            c,
            vec![
                TOPIC_TRANSFER.into(),
                topic_addr(a),
                topic_addr(ZERO_ADDRESS),
            ],
            U256::from(9u8).abi_encode(),
            11,
            0,
        );
        legacy.transaction_hash = Some(String::new());
        let ev = decode_log(&legacy, 7).unwrap().unwrap();
        assert_eq!(
            (ev.token_id.as_str(), ev.tx_hash),
            ("9", None),
            "an empty hash is none"
        );
    }

    #[test]
    fn issue_name_orders_and_land_data_decode() {
        let c = "0x00000000000000000000000000000000000000c1";
        let a = "0x00000000000000000000000000000000000000a1";
        let issue = log(
            c,
            vec![
                TOPIC_ISSUE_V1.into(),
                topic_addr(a),
                topic_word(U256::ZERO),
                topic_word(U256::from(3u8)),
            ],
            ("razor_blade_upper_body".to_string(), U256::from(1u8)).abi_encode_params(),
            20,
            0,
        );
        let ev = decode_log(&issue, 1).unwrap().unwrap();
        assert_eq!(
            (
                ev.kind,
                ev.token_id.as_str(),
                ev.detail.as_deref(),
                ev.amount.as_deref()
            ),
            (
                KIND_ISSUE_V1,
                "0",
                Some("razor_blade_upper_body"),
                Some("1")
            )
        );
        let label = keccak256("pixelgolf");
        let name = log(
            DCL_REGISTRAR,
            vec![
                TOPIC_NAME_REGISTERED.into(),
                topic_addr(a),
                topic_addr(a),
                format!("{label:#x}"),
            ],
            ("pixelgolf".to_string(), U256::from(1u8)).abi_encode_params(),
            21,
            0,
        );
        let ev = decode_log(&name, 1).unwrap().unwrap();
        assert_eq!(
            (
                ev.contract_address.as_str(),
                ev.token_id.clone(),
                ev.detail.as_deref()
            ),
            (
                DCL_REGISTRAR,
                U256::from_be_bytes(label.0).to_string(),
                Some("pixelgolf")
            )
        );
        let market = Deployments::mainnet(ChainNet::Ethereum).markets[0].0;
        let nft = Address::from_str(LAND_REGISTRY_MAINNET).unwrap();
        let id = FixedBytes::<32>::repeat_byte(0x42);
        let created = log(
            market,
            vec![
                TOPIC_ORDER_CREATED.into(),
                topic_word(U256::from(77u8)),
                topic_addr(a),
            ],
            (id, nft, U256::from(10u8), U256::from(1_600_000_000u64)).abi_encode_params(),
            22,
            3,
        );
        let ev = decode_log(&created, 1).unwrap().unwrap();
        assert_eq!(
            (
                ev.kind,
                ev.emitter.as_str(),
                ev.contract_address.as_str(),
                ev.token_id.as_str()
            ),
            (KIND_ORDER_CREATED, market, LAND_REGISTRY_MAINNET, "77")
        );
        assert_eq!(
            (
                ev.amount.as_deref(),
                ev.expires_at,
                ev.from_address.as_deref()
            ),
            (Some("10"), Some(1_600_000_000_000), Some(a))
        );
        assert_eq!(
            ev.detail.as_deref(),
            Some(format!("0x{}", "42".repeat(32)).as_str())
        );
        let mut sold = log(
            market,
            vec![
                TOPIC_ORDER_SUCCESSFUL.into(),
                topic_word(U256::from(77u8)),
                topic_addr(a),
                topic_addr(c),
            ],
            (id, nft, U256::from(10u8)).abi_encode_params(),
            23,
            0,
        );
        sold.transaction_hash = Some(format!("0x{}", "AB".repeat(32)));
        let ev = decode_log(&sold, 1).unwrap().unwrap();
        assert_eq!(
            (ev.kind, ev.to_address.as_deref(), ev.tx_hash),
            (
                KIND_ORDER_SUCCESSFUL,
                Some(c),
                Some(format!("0x{}", "ab".repeat(32)))
            )
        );
        let cancelled = log(
            market,
            vec![
                TOPIC_ORDER_CANCELLED.into(),
                topic_word(U256::from(77u8)),
                topic_addr(a),
            ],
            (id, nft).abi_encode_params(),
            24,
            0,
        );
        assert_eq!(
            decode_log(&cancelled, 1).unwrap().unwrap().kind,
            KIND_ORDER_CANCELLED
        );
        let update = log(
            ESTATE_REGISTRY_MAINNET,
            vec![
                TOPIC_LAND_UPDATE.into(),
                topic_word(U256::from(5750u32)),
                topic_addr(a),
                topic_addr(a),
            ],
            ("0,\"1x2 Estate\",\"\"".to_string(),).abi_encode_params(),
            25,
            0,
        );
        let ev = decode_log(&update, 1).unwrap().unwrap();
        assert_eq!(
            (ev.kind, ev.contract_address.as_str(), ev.token_id.as_str()),
            (KIND_LAND_DATA, ESTATE_REGISTRY_MAINNET, "5750")
        );
        assert_eq!(
            parse_estate_data(ev.detail.as_deref().unwrap()),
            Some((Some("1x2 Estate".to_string()), Some(String::new())))
        );
    }

    /// `land_data` is folded only past the marker, so backfill must never write Updates below it.
    #[test]
    fn backfill_topics_leave_out_land_updates() {
        for net in [ChainNet::Ethereum, ChainNet::Matic] {
            assert!(
                !collection_topics(net)
                    .to_string()
                    .contains(TOPIC_LAND_UPDATE)
            );
        }
    }

    #[test]
    fn land_data_is_the_version_zero_csv() {
        assert_eq!(
            parse_land_data("0,\"Fashion Street, Estate\",\"say \"\"hi\"\"\""),
            Some((
                Some("Fashion Street, Estate".into()),
                Some("say \"hi\"".into())
            ))
        );
        assert_eq!(
            parse_land_data("0,P3P3V3RS3"),
            Some((Some("P3P3V3RS3".into()), None))
        );
        assert_eq!(parse_land_data("1,\"x\""), None);
        assert_eq!(parse_land_data("0"), Some((None, None)));
    }

    #[test]
    fn legacy_expiries_normalize_to_milliseconds() {
        assert_eq!(expires_ms(1_600_000_000), 1_600_000_000_000);
        assert_eq!(expires_ms(1_600_000_000_000), 1_600_000_000_000);
        assert_eq!(expires_ms(u128::MAX), i64::MAX);
    }

    #[test]
    fn an_owed_backfill_is_the_range_below_the_walk() {
        let w = |b: Option<i64>, done: Option<i64>| WalkedContract {
            contract_address: "0x".into(),
            walked_from_block: 100,
            backfill_from_block: b,
            backfilled_to_block: done,
        };
        assert_eq!(w(None, None).owed(), None);
        assert_eq!(w(Some(40), None).owed(), Some((40, 99)));
        assert_eq!(w(Some(40), Some(60)).owed(), Some((61, 99)));
        assert_eq!(w(Some(40), Some(99)).owed(), None);
    }
}
