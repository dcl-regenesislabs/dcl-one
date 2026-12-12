// from: rentals-graph@ddb42672:subgraph.template.yaml and src/handlers/rentals.ts (which events, what each one means for a listing), rentals-contract@b51989f0:contracts/Rentals.sol (_rent, claim, bumpAssetIndex: what emits them), signatures-server (the rentals-subgraph status sync the old crate configured and never ran: open -> executed | cancelled | claimed)
//! The `rentals` chain index: the Rentals contract's logs on Ethereum
//! (`shop.rental_event`), walked by `chain_walk` from its deployment block,
//! and folded into the status of every rentals listing this node stores
//! (`signatures.rentals.status`, `started_at`, `rented_days`,
//! `rental_listings.tenant`), the sync the old signatures-server did from
//! the rentals subgraph:
//!
//! - `executed` when an `AssetRented` carries the listing's own signature
//!   (its tenant, start and days come from that event);
//! - `claimed` when the lessor's `AssetClaimed` follows that rent;
//! - `cancelled` (reason `nonce`) when a signed nonce moved: the contract
//!   index (`ContractIndexUpdated`), the lessor's signer index
//!   (`SignerIndexUpdated`) or the lessor's index over the asset
//!   (`AssetIndexUpdated`, which `bumpAssetIndex` and every rent emit)
//!   above the one the listing signed; a rent of the same listing wins over
//!   the index bump it emits;
//! - `open` otherwise, except that a listing cancelled for another reason
//!   (a transfer, a dissolved estate, expiry: [`super::status`], or an
//!   unknown one) stays cancelled unless a rent of it appears.
//!
//! Readers trust the statuses only while the cursor is published
//! (`chain_walk::is_ready`); before that a listing is `open` as posted, and
//! the rent quote (`shop::mana`) checks the nonces on chain instead.

use crate::market::chain_walk::{topic_address, topic_u256};
use std::collections::HashMap;

use alloy_primitives::Address;
use alloy_sol_types::{SolType, sol_data};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};

use crate::chain_index::rpc::RpcLog;
use crate::market::chain_walk::{self, ChainIndex, ChainNet, LogGroup};

pub const INDEXER_RENTALS: &str = "rentals";

/// The Rentals proxy on Ethereum mainnet and the block the pinned subgraph
/// starts from (`rentals-graph@ddb42672:config/mainnet.json`).
pub const RENTALS_MAINNET: &str = "0x3a1469499d0be105d4f77045ca403a5f6dc2f3f5";
pub const RENTALS_MAINNET_START_BLOCK: u64 = 16_070_889;

const RENTALS_SEPOLIA: &str = "0xe70db6319e9cee3f604909bdade58d1f5c1cf702";
const RENTALS_SEPOLIA_START_BLOCK: u64 = 3_831_254;
pub(crate) const INDEXER_RENTALS_SEPOLIA: &str = "rentals_sepolia";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RentalsChain {
    Mainnet,
    Sepolia,
}

impl RentalsChain {
    pub(crate) fn from_id(chain_id: i64) -> Option<Self> {
        match chain_id {
            1 => Some(Self::Mainnet),
            11_155_111 => Some(Self::Sepolia),
            _ => None,
        }
    }

    pub(crate) fn land(self) -> crate::land_authz::LandNetwork {
        match self {
            Self::Mainnet => crate::land_authz::LAND_MAINNET,
            Self::Sepolia => crate::land_authz::LAND_SEPOLIA,
        }
    }

    pub(crate) fn from_land_network(network: &str) -> Option<Self> {
        match network {
            "ethereum" | "ethereum-mainnet" => Some(Self::Mainnet),
            "ethereum-sepolia" => Some(Self::Sepolia),
            _ => None,
        }
    }

    pub(crate) fn id(self) -> i64 {
        match self {
            Self::Mainnet => 1,
            Self::Sepolia => 11_155_111,
        }
    }

    pub(crate) fn indexer(self) -> &'static str {
        match self {
            Self::Mainnet => INDEXER_RENTALS,
            Self::Sepolia => INDEXER_RENTALS_SEPOLIA,
        }
    }

    pub(crate) fn event_network(self) -> &'static str {
        match self {
            Self::Mainnet => "ethereum",
            Self::Sepolia => "sepolia",
        }
    }

    pub(crate) fn venue(self) -> &'static str {
        match self {
            Self::Mainnet => RENTALS_MAINNET,
            Self::Sepolia => RENTALS_SEPOLIA,
        }
    }

    pub(crate) fn registries(self) -> [&'static str; 2] {
        use crate::land_authz::{
            ESTATE_REGISTRY_MAINNET, ESTATE_REGISTRY_SEPOLIA, LAND_REGISTRY_MAINNET,
            LAND_REGISTRY_SEPOLIA,
        };
        match self {
            Self::Mainnet => [LAND_REGISTRY_MAINNET, ESTATE_REGISTRY_MAINNET],
            Self::Sepolia => [LAND_REGISTRY_SEPOLIA, ESTATE_REGISTRY_SEPOLIA],
        }
    }
}

/// `AssetRented(address indexed _contractAddress, uint256 indexed _tokenId, address _lessor, address _tenant, address _operator, uint256 _rentalDays, uint256 _pricePerDay, bool _isExtension, address _sender, bytes _signature)`.
pub const TOPIC_ASSET_RENTED: &str =
    "0xfe3b2e4cd1e8ad8d90abfd715fe3d39a303e0a6e9adde116d5d10bebfa678d80";
/// `AssetClaimed(address indexed _contractAddress, uint256 indexed _tokenId, address _sender)`.
pub const TOPIC_ASSET_CLAIMED: &str =
    "0x64fcb03e7c10d3b0ae8a1bac00b1e9e9cdf6b593ef0e757797d21977f80183a4";
/// `AssetIndexUpdated(address indexed _signer, address indexed _contractAddress, uint256 indexed _tokenId, uint256 _newIndex, address _sender)`.
pub const TOPIC_ASSET_INDEX_UPDATED: &str =
    "0x03b0084eb3c564c3928723736eeb4c38263fdce62f06c45eaa69df01c0415148";
/// `SignerIndexUpdated(address indexed _signer, uint256 _newIndex, address _sender)`.
pub const TOPIC_SIGNER_INDEX_UPDATED: &str =
    "0xbcdee0760cae1a36f3773c7f12f98aa0afbafa4099c256eeb87d796f2afb7d44";
/// `ContractIndexUpdated(uint256 _newIndex, address _sender)`.
pub const TOPIC_CONTRACT_INDEX_UPDATED: &str =
    "0xa6957d63c6c422962352065c3196f36c268eda93a702712ccf4c3d810da755b3";

pub const ALL_TOPICS: [&str; 5] = [
    TOPIC_ASSET_RENTED,
    TOPIC_ASSET_CLAIMED,
    TOPIC_ASSET_INDEX_UPDATED,
    TOPIC_SIGNER_INDEX_UPDATED,
    TOPIC_CONTRACT_INDEX_UPDATED,
];

pub const KIND_RENTED: &str = "rented";
pub const KIND_CLAIMED: &str = "claimed";
pub const KIND_ASSET_INDEX: &str = "asset_index_updated";
pub const KIND_SIGNER_INDEX: &str = "signer_index_updated";
pub const KIND_CONTRACT_INDEX: &str = "contract_index_updated";

/// One row of `shop.rental_event`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RentalEvent {
    pub block_number: i64,
    pub log_index: i32,
    pub block_time: i64,
    pub rentals_address: String,
    pub kind: &'static str,
    pub contract_address: Option<String>,
    pub token_id: Option<String>,
    /// The lessor of a rent, the signer of an index bump.
    pub signer: Option<String>,
    pub tenant: Option<String>,
    pub operator: Option<String>,
    pub rental_days: Option<i32>,
    pub price_per_day: Option<String>,
    pub is_extension: Option<bool>,
    pub sender: Option<String>,
    /// The listing signature a rent consumed, lowercase `0x` hex.
    pub signature: Option<String>,
    pub new_index: Option<String>,
    pub tx_hash: String,
}

#[derive(Debug, thiserror::Error)]
#[error("rentals log at block {block} index {index} ({what}): {why}")]
pub struct DecodeError {
    pub block: i64,
    pub index: i32,
    pub what: &'static str,
    pub why: String,
}

fn lower(a: Address) -> String {
    format!("{a:#x}")
}

/// One log as a row; `Ok(None)` for a topic this index does not model.
pub fn decode_log(log: &RpcLog, block_time: i64) -> Result<Option<RentalEvent>, DecodeError> {
    let (block, log_index) = chain_walk::log_position(log);
    let index = i32::try_from(log_index).map_err(|_| DecodeError {
        block,
        index: i32::MAX,
        what: "logIndex",
        why: format!("log index {log_index} does not fit its column"),
    })?;
    let err = |what: &'static str, why: String| DecodeError {
        block,
        index,
        what,
        why,
    };
    let Some(topic0) = log.topics.first().map(|t| t.to_ascii_lowercase()) else {
        return Ok(None);
    };
    let data =
        hex::decode(log.data.trim_start_matches("0x")).map_err(|e| err("data", e.to_string()))?;
    let topic = |i: usize, what: &'static str| {
        log.topics
            .get(i)
            .ok_or_else(|| err(what, format!("needs topic {i}")))
    };
    let base = |kind: &'static str| RentalEvent {
        block_number: block,
        log_index: index,
        block_time,
        rentals_address: log.address.to_ascii_lowercase(),
        kind,
        contract_address: None,
        token_id: None,
        signer: None,
        tenant: None,
        operator: None,
        rental_days: None,
        price_per_day: None,
        is_extension: None,
        sender: None,
        signature: None,
        new_index: None,
        tx_hash: log
            .transaction_hash
            .clone()
            .unwrap_or_default()
            .to_ascii_lowercase(),
    };
    let event = match topic0.as_str() {
        TOPIC_ASSET_RENTED => {
            let contract = topic_address(topic(1, "AssetRented contract")?)
                .ok_or_else(|| err("AssetRented", "bad contract".into()))?;
            let token = topic_u256(topic(2, "AssetRented tokenId")?)
                .ok_or_else(|| err("AssetRented", "bad token id".into()))?;
            type Data = (
                sol_data::Address,
                sol_data::Address,
                sol_data::Address,
                sol_data::Uint<256>,
                sol_data::Uint<256>,
                sol_data::Bool,
                sol_data::Address,
                sol_data::Bytes,
            );
            let (lessor, tenant, operator, days, price, is_extension, sender, signature) =
                <Data>::abi_decode_params(&data).map_err(|e| err("AssetRented", e.to_string()))?;
            RentalEvent {
                contract_address: Some(contract),
                token_id: Some(token),
                signer: Some(lower(lessor)),
                tenant: Some(lower(tenant)),
                operator: Some(lower(operator)),
                rental_days: Some(i32::try_from(days).unwrap_or(i32::MAX)),
                price_per_day: Some(price.to_string()),
                is_extension: Some(is_extension),
                sender: Some(lower(sender)),
                signature: Some(format!("0x{}", hex::encode(signature))),
                ..base(KIND_RENTED)
            }
        }
        TOPIC_ASSET_CLAIMED => {
            let contract = topic_address(topic(1, "AssetClaimed contract")?)
                .ok_or_else(|| err("AssetClaimed", "bad contract".into()))?;
            let token = topic_u256(topic(2, "AssetClaimed tokenId")?)
                .ok_or_else(|| err("AssetClaimed", "bad token id".into()))?;
            let (sender,) = <(sol_data::Address,)>::abi_decode_params(&data)
                .map_err(|e| err("AssetClaimed", e.to_string()))?;
            RentalEvent {
                contract_address: Some(contract),
                token_id: Some(token),
                sender: Some(lower(sender)),
                ..base(KIND_CLAIMED)
            }
        }
        TOPIC_ASSET_INDEX_UPDATED => {
            let signer = topic_address(topic(1, "AssetIndexUpdated signer")?)
                .ok_or_else(|| err("AssetIndexUpdated", "bad signer".into()))?;
            let contract = topic_address(topic(2, "AssetIndexUpdated contract")?)
                .ok_or_else(|| err("AssetIndexUpdated", "bad contract".into()))?;
            let token = topic_u256(topic(3, "AssetIndexUpdated tokenId")?)
                .ok_or_else(|| err("AssetIndexUpdated", "bad token id".into()))?;
            let (new_index, sender) =
                <(sol_data::Uint<256>, sol_data::Address)>::abi_decode_params(&data)
                    .map_err(|e| err("AssetIndexUpdated", e.to_string()))?;
            RentalEvent {
                contract_address: Some(contract),
                token_id: Some(token),
                signer: Some(signer),
                new_index: Some(new_index.to_string()),
                sender: Some(lower(sender)),
                ..base(KIND_ASSET_INDEX)
            }
        }
        TOPIC_SIGNER_INDEX_UPDATED => {
            let signer = topic_address(topic(1, "SignerIndexUpdated signer")?)
                .ok_or_else(|| err("SignerIndexUpdated", "bad signer".into()))?;
            let (new_index, sender) =
                <(sol_data::Uint<256>, sol_data::Address)>::abi_decode_params(&data)
                    .map_err(|e| err("SignerIndexUpdated", e.to_string()))?;
            RentalEvent {
                signer: Some(signer),
                new_index: Some(new_index.to_string()),
                sender: Some(lower(sender)),
                ..base(KIND_SIGNER_INDEX)
            }
        }
        TOPIC_CONTRACT_INDEX_UPDATED => {
            let (new_index, sender) =
                <(sol_data::Uint<256>, sol_data::Address)>::abi_decode_params(&data)
                    .map_err(|e| err("ContractIndexUpdated", e.to_string()))?;
            RentalEvent {
                new_index: Some(new_index.to_string()),
                sender: Some(lower(sender)),
                ..base(KIND_CONTRACT_INDEX)
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// Appends a window's rows (`ON CONFLICT (network, block_number, log_index) DO NOTHING`).
pub(super) async fn insert_events(
    conn: &mut PgConnection,
    chain: RentalsChain,
    rows: &[RentalEvent],
) -> Result<usize, sqlx::Error> {
    let mut written = 0;
    for chunk in rows.chunks(1_000) {
        let r = sqlx::query(
            "INSERT INTO shop.rental_event \
                 (network, block_number, log_index, block_time, rentals_address, kind, contract_address, token_id, signer, tenant, operator, \
                  rental_days, price_per_day, is_extension, sender, signature, new_index, tx_hash) \
             SELECT $1, b, i, t, ra, k, c, tok::numeric, s, te, o, d, p::numeric, x, se, sg, n::numeric, h \
             FROM UNNEST($2::bigint[], $3::int[], $4::bigint[], $5::text[], $6::text[], $7::text[], $8::text[], $9::text[], $10::text[], $11::text[], \
                         $12::int[], $13::text[], $14::boolean[], $15::text[], $16::text[], $17::text[], $18::text[]) \
                  AS u(b, i, t, ra, k, c, tok, s, te, o, d, p, x, se, sg, n, h) \
             ON CONFLICT (network, block_number, log_index) DO NOTHING",
        )
        .bind(chain.event_network())
        .bind(chunk.iter().map(|r| r.block_number).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.log_index).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.block_time).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.rentals_address.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.kind.to_string()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.contract_address.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.token_id.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.signer.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.tenant.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.operator.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.rental_days).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.price_per_day.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.is_extension).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.sender.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.signature.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.new_index.clone()).collect::<Vec<_>>())
        .bind(chunk.iter().map(|r| r.tx_hash.clone()).collect::<Vec<_>>())
        .execute(&mut *conn)
        .await?;
        written += usize::try_from(r.rows_affected()).unwrap_or(usize::MAX);
    }
    Ok(written)
}

/// The verdict of every touched listing of the venue: the listings whose
/// asset, lessor or contract index saw an event past `$1` (every listing of
/// the venue when `$1 < 0`, the rebuild, which also revisits closed rows so
/// a reorg's rewind restores what the remaining log says). An incremental
/// fold also revisits a cancelled listing whose own rent is past `$1`: a
/// rent indexed after an expiry or transfer cancellation still executes it.
/// The fold reads the distinct signatures of the venue's rents past `$1`
/// once (`new_rent`) and joins the venue's listings to them. On the
/// measured data both custom and generic plans chose a hash join, so the
/// leg cost one read of the range's rents and one pass over the venue's
/// listings, with no event lookup per cancelled listing. No test pins
/// that plan. `new_rent` is empty and its
/// rents are never read for a rebuild or a one-listing read; the
/// one-listing read probes `rental_event_signature_idx` for its own
/// signature instead. `$2` is the Rentals address, lowercase; the nonces
/// are `[contract, signer, asset]`.
/// `$3`, when set, narrows it to one listing (the refresh route).
const VERDICT_SQL: &str = "
WITH visible_events AS NOT MATERIALIZED (
    SELECT * FROM shop.rental_event WHERE block_number <= $5
), new_rent AS (
    SELECT DISTINCT e.signature FROM visible_events e
    WHERE $3::uuid IS NULL AND $1 >= 0 AND e.kind = 'rented'
      AND e.network = $4 AND e.rentals_address = $2 AND e.block_number > $1
),
listing AS (
    SELECT r.id, r.contract_address, r.token_id, lower(r.signature) AS signature, r.status::text AS status,
           r.cancel_reason,
           r.nonces[1]::numeric AS contract_nonce, r.nonces[2]::numeric AS signer_nonce, r.nonces[3]::numeric AS asset_nonce,
           l.lessor, l.tenant
    FROM signatures.rentals r JOIN signatures.rental_listings l ON l.id = r.id
    LEFT JOIN new_rent nr ON nr.signature = lower(r.signature)
    WHERE upper(r.network) = 'ETHEREUM' AND r.rental_contract_address = $2 AND r.chain_id = $6
      AND ($1 < 0 OR r.status IN ('open', 'executed')
           OR (r.status = 'cancelled' AND CASE WHEN $3::uuid IS NULL
               THEN nr.signature IS NOT NULL
               ELSE EXISTS (
                   SELECT 1 FROM visible_events e WHERE e.signature = lower(r.signature) AND e.kind = 'rented'
                     AND e.network = $4 AND e.rentals_address = $2 AND e.block_number > $1) END))
      AND ($3::uuid IS NULL OR r.id = $3)
),
touched AS (
    SELECT l.* FROM listing l
    WHERE $1 < 0
       OR EXISTS (SELECT 1 FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.block_number > $1
                    AND e.contract_address = l.contract_address AND e.token_id = l.token_id)
       OR EXISTS (SELECT 1 FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.block_number > $1
                    AND e.kind = 'signer_index_updated' AND e.signer = l.lessor)
       OR EXISTS (SELECT 1 FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.block_number > $1
                    AND e.kind = 'contract_index_updated')
)
SELECT t.id, t.status, t.cancel_reason, rented.block_time AS rented_at, rented.tenant AS rented_tenant, rented.rental_days,
       (rented.block_number IS NOT NULL AND EXISTS (
            SELECT 1 FROM visible_events c WHERE c.network = $4 AND c.rentals_address = $2 AND c.kind = 'claimed'
              AND c.contract_address = t.contract_address AND c.token_id = t.token_id
              AND (c.block_number, c.log_index) > (rented.block_number, rented.log_index))) AS claimed,
       (COALESCE((SELECT max(e.new_index) FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.kind = 'contract_index_updated'), 0) > t.contract_nonce
        OR COALESCE((SELECT max(e.new_index) FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.kind = 'signer_index_updated' AND e.signer = t.lessor), 0) > t.signer_nonce
        OR COALESCE((SELECT max(e.new_index) FROM visible_events e WHERE e.network = $4 AND e.rentals_address = $2 AND e.kind = 'asset_index_updated'
                       AND e.signer = t.lessor AND e.contract_address = t.contract_address AND e.token_id = t.token_id), 0) > t.asset_nonce) AS invalidated
FROM touched t
LEFT JOIN LATERAL (
    SELECT e.block_number, e.log_index, e.block_time, e.tenant, e.rental_days FROM visible_events e
    WHERE e.network = $4 AND e.rentals_address = $2 AND e.kind = 'rented' AND e.signature = t.signature
      AND e.contract_address = t.contract_address AND e.token_id = t.token_id
    ORDER BY e.block_number, e.log_index LIMIT 1
) rented ON true";

/// The reason the fold stores on the listings it cancels.
pub const CANCEL_NONCE: &str = "nonce";

/// One listing's new state, as the fold writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub id: uuid::Uuid,
    pub status: &'static str,
    pub started_at: Option<i64>,
    pub tenant: Option<String>,
    pub rented_days: Option<i32>,
}

impl Verdict {
    /// `nonce` on a cancellation, NULL on every other status.
    pub fn cancel_reason(&self) -> Option<&'static str> {
        (self.status == "cancelled").then_some(CANCEL_NONCE)
    }
}

pub fn verdict(rented_at: Option<i64>, claimed: bool, invalidated: bool) -> &'static str {
    match (rented_at, claimed, invalidated) {
        (Some(_), true, _) => "claimed",
        (Some(_), false, _) => "executed",
        (None, _, true) => "cancelled",
        (None, _, false) => "open",
    }
}

/// Whether the fold may write `status` over the stored one: a listing
/// cancelled for any reason but a nonce move (`cancel_reason`, NULL when
/// unknown) stays cancelled until a rent of it appears; the nonce verdict
/// knows nothing of transfers, dissolved estates or expiry.
pub fn fold_may_write(current: &str, cancel_reason: Option<&str>, status: &str) -> bool {
    status != current
        && !(current == "cancelled" && cancel_reason != Some(CANCEL_NONCE) && status == "open")
}

/// The verdicts of the touched listings that differ from what is stored
/// (only `listing`'s when set).
pub(super) async fn changed_verdicts(
    conn: &mut PgConnection,
    chain: RentalsChain,
    venue: &str,
    since: i64,
    listing: Option<(uuid::Uuid, i64)>,
) -> Result<Vec<Verdict>, sqlx::Error> {
    let rows = sqlx::query(VERDICT_SQL)
        .bind(since)
        .bind(venue)
        .bind(listing.map(|(id, _)| id))
        .bind(chain.event_network())
        .bind(listing.map_or(i64::MAX, |(_, published)| published))
        .bind(chain.id())
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let rented_at: Option<i64> = r.get("rented_at");
            let status = verdict(rented_at, r.get("claimed"), r.get("invalidated"));
            let current: String = r.get("status");
            let reason: Option<String> = r.get("cancel_reason");
            let tenant: Option<String> = r.get("rented_tenant");
            let rented_days: Option<i32> = r.get("rental_days");
            fold_may_write(&current, reason.as_deref(), status).then(|| Verdict {
                id: r.get("id"),
                status,
                started_at: rented_at,
                tenant,
                rented_days,
            })
        })
        .collect())
}

/// Writes the verdicts: the rental's status and cancel reason, start and
/// days, the listing's tenant; `now` stamps `updated_at`.
///
/// The verdicts that close or execute a listing land first, then the
/// reopenings (a rebuild after a reorg removed a nonce move or a rent). A
/// listing reopens only while no other listing of its asset is open (the
/// one-open-per-asset `rentals_open_asset_key`), and of several reopenings
/// of one asset only the newest listing does. One that may not reopen keeps
/// its stored status and reason: a nonce cancellation stays `cancelled`
/// with `nonce`, still the true cause, so a later rebuild reopens it if the
/// asset's open listing has closed by then. A nonce cancellation past its
/// `expiration` at `now` is not reopened either and gives its place to the
/// asset's newest unexpired one: the `rental-listing-status` job would
/// close it again as `expired`.
///
/// A `cancelled` verdict leaves a listing that is already cancelled: the
/// verdicts were read before this write, and a cancellation the
/// `rental-listing-status` job committed in between keeps its own reason
/// (the nonce one would make it reopenable). A rent or a claim still moves
/// it.
pub async fn apply_verdicts(
    conn: &mut PgConnection,
    verdicts: &[Verdict],
    now: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    let (opening, closing): (Vec<&Verdict>, Vec<&Verdict>) =
        verdicts.iter().partition(|v| v.status == "open");
    // The reopenings go last, so a listing the closing writes close frees
    // its asset for them.
    if closing.is_empty() {
        return reopen(conn, &opening, now).await;
    }
    let ids: Vec<uuid::Uuid> = closing.iter().map(|v| v.id).collect();
    let statuses: Vec<&str> = closing.iter().map(|v| v.status).collect();
    let started: Vec<Option<i64>> = closing.iter().map(|v| v.started_at).collect();
    let days: Vec<Option<i32>> = closing.iter().map(|v| v.rented_days).collect();
    let tenants: Vec<Option<String>> = closing.iter().map(|v| v.tenant.clone()).collect();
    let reasons: Vec<Option<&str>> = closing.iter().map(|v| v.cancel_reason()).collect();
    let updated = sqlx::query(
        "UPDATE signatures.rentals r SET status = u.status::signatures.rental_status, cancel_reason = u.reason, \
             started_at = COALESCE(to_timestamp(u.started_at) AT TIME ZONE 'UTC', r.started_at), \
             rented_days = COALESCE(u.days, r.rented_days), updated_at = $6 \
         FROM UNNEST($1::uuid[], $2::text[], $3::bigint[], $4::int[], $5::text[], $7::text[]) AS u(id, status, started_at, days, tenant, reason) \
         WHERE r.id = u.id AND NOT (r.status = 'cancelled' AND u.status = 'cancelled')",
    )
    .bind(&ids)
    .bind(&statuses)
    .bind(&started)
    .bind(&days)
    .bind(&tenants)
    .bind(now)
    .bind(&reasons)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    sqlx::query(
        "UPDATE signatures.rental_listings l SET tenant = u.tenant \
         FROM UNNEST($1::uuid[], $2::text[]) AS u(id, tenant) WHERE l.id = u.id AND u.tenant IS NOT NULL",
    )
    .bind(&ids)
    .bind(&tenants)
    .execute(&mut *conn)
    .await?;
    Ok(updated + reopen(conn, &opening, now).await?)
}

/// The reopenings of [`apply_verdicts`]: per asset the newest listing that
/// is not a cancellation past its expiration at `now` (the job's expiry
/// test, `expiration < now`), and only while no other listing of the asset
/// is open.
async fn reopen(
    conn: &mut PgConnection,
    opening: &[&Verdict],
    now: NaiveDateTime,
) -> Result<u64, sqlx::Error> {
    if opening.is_empty() {
        return Ok(0);
    }
    let ids: Vec<uuid::Uuid> = opening.iter().map(|v| v.id).collect();
    Ok(sqlx::query(
        "UPDATE signatures.rentals r SET status = 'open', cancel_reason = NULL, updated_at = $2 \
         FROM (SELECT DISTINCT ON (x.contract_address, x.token_id) x.id \
               FROM signatures.rentals x \
               WHERE x.id = ANY($1) AND (x.status <> 'cancelled' OR x.expiration >= $2) \
               ORDER BY x.contract_address, x.token_id, x.created_at DESC, x.id DESC) pick \
         WHERE r.id = pick.id \
           AND NOT EXISTS (SELECT 1 FROM signatures.rentals o \
                           WHERE o.contract_address = r.contract_address AND o.token_id = r.token_id \
                             AND o.status = 'open' AND o.id <> r.id)",
    )
    .bind(&ids)
    .bind(now)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// Whether the venue's log holds an event past `since`. With `since >= 0`
/// every arm of [`VERDICT_SQL`]'s `touched` needs one (its network, its
/// venue, `block_number > since`; a fold reads the whole log, `$5` unbounded),
/// so without one the verdict query returns no row and the fold skips it. It
/// reads the `rental_event` primary key's range past `since`, the venue as a
/// filter, and stops at the first match.
async fn has_events_since(
    conn: &mut PgConnection,
    chain: RentalsChain,
    venue: &str,
    since: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.rental_event \
         WHERE network = $1 AND rentals_address = $2 AND block_number > $3)",
    )
    .bind(chain.event_network())
    .bind(venue)
    .bind(since)
    .fetch_one(&mut *conn)
    .await
}

/// Plans every later statement of the transaction for its own values
/// (`plan_cache_mode = force_custom_plan`). sqlx keeps prepared statements
/// per connection, and after the fifth execution PostgreSQL may run one
/// with a generic plan, which cannot see the bounds: the [`has_events_since`]
/// probe then reads all of `shop.rental_event` instead of the range past
/// `since`, the verdict query probes the event log for every rentals row of
/// the venue, and the one-listing fold scans the venue's rentals instead of
/// reading its one row. A setting rather than unnamed statements: it also
/// holds where the session's own `plan_cache_mode` forces generic plans.
async fn plan_for_values(conn: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query("SET LOCAL plan_cache_mode = force_custom_plan")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The fold: the touched listings' verdicts written in one transaction. An
/// incremental fold with no event of the venue past `since` reads no
/// listing; a rebuild (`since` < 0, including a Sepolia owner generation's
/// first fold) always runs the verdict query.
pub(super) async fn fold(
    pool: &PgPool,
    chain: RentalsChain,
    venue: &str,
    since: Option<i64>,
    now: DateTime<Utc>,
    owner: &chain_walk::Owner,
) -> anyhow::Result<u64> {
    let mut tx = pool.begin().await?;
    plan_for_values(&mut tx).await?;
    // A previous writer could have advanced the Sepolia event log without
    // folding listings. Reconcile its stored history on the first fold
    // of each new owner generation, including after a rollback/re-upgrade.
    let new_generation = if chain == RentalsChain::Sepolia {
        let previous: Option<i64> = sqlx::query_scalar(
            "SELECT position FROM shop.worker_progress
            WHERE worker='rental_listing_generation' AND scope=$1",
        )
        .bind(chain.id())
        .fetch_optional(&mut *tx)
        .await?;
        previous != Some(owner.generation)
    } else {
        false
    };
    let since = if new_generation {
        -1
    } else {
        since.unwrap_or(-1)
    };
    sqlx::query("SET LOCAL statement_timeout = '600s'")
        .execute(&mut *tx)
        .await?;
    chain_walk::analyze_if_stale(&mut tx, "shop", "rental_event", since < 0).await?;
    let written = if since < 0 || has_events_since(&mut tx, chain, venue, since).await? {
        let verdicts = changed_verdicts(&mut tx, chain, venue, since, None).await?;
        apply_verdicts(&mut tx, &verdicts, now.naive_utc()).await?
    } else {
        0
    };
    if new_generation {
        sqlx::query("INSERT INTO shop.worker_progress(worker,scope,position,ceiling)
            VALUES ('rental_listing_generation',$1,$2,$2) ON CONFLICT(worker,scope) DO UPDATE SET
            position=EXCLUDED.position,ceiling=EXCLUDED.ceiling WHERE shop.worker_progress.position<>EXCLUDED.position")
            .bind(chain.id()).bind(owner.generation).execute(&mut *tx).await?;
    }
    owner.check(&mut tx).await?;
    tx.commit().await?;
    Ok(written)
}

/// The fold of one listing (the refresh route) over every indexed event of
/// `venue`, as an incremental fold sees it: only an `open` or `executed`
/// listing moves. Run only while the index is [`ready`].
pub(super) async fn fold_listing(
    pool: &PgPool,
    chain: RentalsChain,
    venue: &str,
    listing: uuid::Uuid,
    now: DateTime<Utc>,
) -> Result<Option<u64>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    plan_for_values(&mut tx).await?;
    let cursor = lock_cursor(&mut tx, chain).await?;
    let Some(published) = cursor
        .filter(|cursor| chain_walk::fresh_fold_on(cursor, chain.id(), now).is_some())
        .and_then(|cursor| cursor.folded_block)
    else {
        tx.rollback().await?;
        return Ok(None);
    };
    // Keep the publication row locked while deriving and writing the verdict.
    // A rewind cannot withdraw this evidence between the read and commit.
    let verdicts = changed_verdicts(&mut tx, chain, venue, 0, Some((listing, published))).await?;
    let written = apply_verdicts(&mut tx, &verdicts, now.naive_utc()).await?;
    tx.commit().await?;
    Ok(Some(written))
}

/// Lock and read the Rentals publication row for a decision that writes from
/// its event log. Keep the lock until the caller commits the dependent write.
pub(super) async fn lock_cursor(
    conn: &mut PgConnection,
    chain: RentalsChain,
) -> Result<Option<chain_walk::Cursor>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {} FROM shop.chain_cursor WHERE indexer=$1 AND network=$2 FOR SHARE",
        chain_walk::CURSOR_COLUMNS
    )))
    .bind(chain.indexer())
    .bind(ChainNet::Ethereum.db_name())
    .fetch_optional(&mut *conn)
    .await
}

/// Each venue has its own event history. The served catalogue also derives listing statuses.
pub struct RentalsIndex {
    pub venue: String,
    pub start: u64,
    chain: RentalsChain,
    fold_listings: bool,
}

impl RentalsIndex {
    pub fn mainnet() -> Self {
        Self::at(RENTALS_MAINNET, RENTALS_MAINNET_START_BLOCK)
    }

    pub fn sepolia(fold_listings: bool) -> Self {
        Self {
            fold_listings,
            venue: RENTALS_SEPOLIA.to_string(),
            start: RENTALS_SEPOLIA_START_BLOCK,
            chain: RentalsChain::Sepolia,
        }
    }

    pub fn at(venue: &str, start: u64) -> Self {
        Self {
            venue: venue.to_ascii_lowercase(),
            start,
            chain: RentalsChain::Mainnet,
            fold_listings: true,
        }
    }
}

#[async_trait::async_trait]
impl ChainIndex for RentalsIndex {
    fn indexer(&self) -> &'static str {
        self.chain.indexer()
    }

    fn net(&self) -> ChainNet {
        ChainNet::Ethereum
    }

    fn chain_id(&self) -> i64 {
        self.chain.id()
    }

    fn start_block(&self) -> u64 {
        self.start
    }

    async fn groups(
        &self,
        _pool: &PgPool,
        _from: u64,
        _to: u64,
        _anchor: (u64, i64),
    ) -> anyhow::Result<Vec<LogGroup>> {
        Ok(vec![LogGroup {
            addresses: vec![self.venue.clone()],
            topics: json!([ALL_TOPICS]),
        }])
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
            if let Some(row) = decode_log(log, times.get(&block).copied().unwrap_or(0))? {
                rows.push(row);
            }
        }
        Ok(insert_events(conn, self.chain, &rows).await?)
    }

    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        // The cursor's cleared fold marker makes the next fold a rebuild,
        // which revisits every listing of the venue from the remaining log.
        sqlx::query("DELETE FROM shop.rental_event WHERE network = $1 AND rentals_address = $2 AND block_number > $3")
            .bind(self.chain.event_network())
            .bind(&self.venue)
            .bind(to)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    async fn fold(
        &self,
        pool: &PgPool,
        since: Option<i64>,
        _upto: i64,
        owner: &chain_walk::Owner,
    ) -> anyhow::Result<bool> {
        if self.fold_listings {
            let written = fold(pool, self.chain, &self.venue, since, Utc::now(), owner).await?;
            tracing::info!(venue = %self.venue, listings = written, "rentals index: folded");
        }
        Ok(true)
    }
}

/// The latest rent and the publication that vouches for it, from one SQL snapshot.
pub(super) struct RentEvidence {
    pub(super) cursor: Option<chain_walk::Cursor>,
    pub(super) published_through: Option<i64>,
    pub(super) has_unpublished_rent: bool,
    pub(super) rent_block: Option<i64>,
    pub(super) rent_time: Option<i64>,
    pub(super) signer: Option<String>,
    pub(super) observed_ends_at: Option<i64>,
}

impl RentEvidence {
    pub(super) fn coverage(
        &self,
        transfer_block: Option<i64>,
        observed_block: Option<i64>,
        transferred_at: i64,
    ) -> RentCoverage {
        let Some(head) = self.published_through else {
            return RentCoverage::Pending;
        };
        let Some(required_through) = transfer_block.or(observed_block) else {
            return RentCoverage::Pending;
        };
        if head < required_through {
            return RentCoverage::Pending;
        }
        if self.has_unpublished_rent {
            return RentCoverage::Pending;
        }
        let covered = match transfer_block {
            Some(block) => self
                .rent_block
                .is_some_and(|rent| (block..=head).contains(&rent)),
            // Graph readers have no transfer block. Their snapshot block
            // proves the owner and the transfer time they report.
            None => {
                self.rent_block.is_some_and(|rent| rent <= head)
                    && self.rent_time.is_some_and(|time| time >= transferred_at)
            }
        };
        if covered {
            RentCoverage::Covered
        } else {
            RentCoverage::NoCoveringRent
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RentCoverage {
    Pending,
    NoCoveringRent,
    Covered,
}

pub(super) async fn rent_evidence(
    pool: &PgPool,
    chain: RentalsChain,
    venue: &str,
    contract_address: &str,
    token_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<RentEvidence> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let evidence = published_rent(&mut tx, chain, venue, contract_address, token_id, now).await?;
    tx.commit().await?;
    Ok(evidence)
}

pub(super) async fn published_rent(
    conn: &mut PgConnection,
    chain: RentalsChain,
    venue: &str,
    contract_address: &str,
    token_id: &str,
    now: DateTime<Utc>,
) -> sqlx::Result<RentEvidence> {
    let cursor = chain_walk::cursor(&mut *conn, chain.indexer(), ChainNet::Ethereum).await?;
    let head = cursor
        .as_ref()
        .filter(|c| chain_walk::fresh_fold_on(c, chain.id(), now).is_some())
        .and_then(|c| c.folded_block);
    let mut evidence =
        rent_evidence_at(conn, chain, venue, contract_address, token_id, head).await?;
    evidence.cursor = cursor;
    Ok(evidence)
}

pub(super) async fn rent_evidence_at(
    conn: &mut PgConnection,
    chain: RentalsChain,
    venue: &str,
    contract_address: &str,
    token_id: &str,
    published_through: Option<i64>,
) -> sqlx::Result<RentEvidence> {
    #[derive(sqlx::FromRow)]
    struct EvidenceRows {
        has_unpublished_rent: bool,
        rent_block: Option<i64>,
        rent_time: Option<i64>,
        signer: Option<String>,
        observed_ends_at: Option<i64>,
    }
    let rows = sqlx::query_as::<_, EvidenceRows>(
        "SELECT EXISTS (
                    SELECT 1 FROM shop.rental_event pending
                    WHERE pending.network=$1 AND pending.rentals_address=$2
                      AND pending.contract_address=$3 AND pending.token_id=$4::numeric
                      AND pending.kind='rented'
                      AND ($5::bigint IS NULL OR pending.block_number > $5::bigint)
                ) AS has_unpublished_rent,
                r.block_number AS rent_block, r.block_time AS rent_time, r.signer,
                observed.ends_at AS observed_ends_at
         FROM (VALUES (1)) AS anchor(n)
         LEFT JOIN LATERAL (
             SELECT block_number, block_time, signer
             FROM shop.rental_event WHERE network=$1 AND rentals_address=$2
               AND contract_address=$3 AND token_id=$4::numeric AND kind='rented'
               AND $5::bigint IS NOT NULL AND block_number <= $5::bigint
             ORDER BY block_number DESC, log_index DESC LIMIT 1
         ) r ON true
         LEFT JOIN LATERAL (
             SELECT block_time + rental_days::bigint * 86400 AS ends_at
             FROM shop.rental_event WHERE network=$1 AND rentals_address=$2
               AND contract_address=$3 AND token_id=$4::numeric AND kind='rented'
             ORDER BY block_number DESC, log_index DESC LIMIT 1
         ) observed ON true",
    )
    .bind(chain.event_network())
    .bind(venue.to_ascii_lowercase())
    .bind(contract_address.to_ascii_lowercase())
    .bind(token_id)
    .bind(published_through)
    .fetch_one(&mut *conn)
    .await?;
    Ok(RentEvidence {
        cursor: None,
        published_through,
        has_unpublished_rent: rows.has_unpublished_rent,
        rent_block: rows.rent_block,
        rent_time: rows.rent_time,
        signer: rows.signer,
        observed_ends_at: rows.observed_ends_at,
    })
}

/// A direct LAND owner can already have rented out the token beyond the LAND
/// fold. Only use observed events to refuse a new listing. No Rentals cursor
/// is needed to accept one. The caller holds the observed LAND revision.
pub(super) async fn observed_running_rent(
    conn: &mut PgConnection,
    chain: RentalsChain,
    contract: &str,
    token_id: &str,
    transfer_block: i64,
    now: DateTime<Utc>,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "WITH transfer AS (
            SELECT block_number, log_index FROM land_authz.authz_event
            WHERE token_address=$1 AND token_id=$2::numeric AND kind='transfer' AND block_number=$3
            ORDER BY log_index DESC LIMIT 1
        ), events AS (
            SELECT r.kind, r.is_extension, r.block_time, r.rental_days, r.block_number, r.log_index
            FROM shop.rental_event r, transfer t
            WHERE r.network=$6 AND r.rentals_address=$4 AND r.contract_address=$1
              AND r.token_id=$2::numeric AND r.kind IN ('rented','claimed')
              AND (r.block_number,r.log_index) >= (t.block_number,t.log_index)
        ), period AS (
            SELECT kind,block_time,block_number,log_index FROM events
            WHERE kind='claimed' OR is_extension IS NOT TRUE
            ORDER BY block_number DESC,log_index DESC LIMIT 1
        )
        SELECT EXISTS (
            SELECT 1 FROM period p WHERE p.kind='rented'
              AND p.block_time + 86400 * (
                  SELECT sum(e.rental_days) FROM events e WHERE e.kind='rented'
                    AND (e.block_number,e.log_index) >= (p.block_number,p.log_index)
              ) > $5
        )",
    )
    .bind(contract.to_ascii_lowercase())
    .bind(token_id)
    .bind(transfer_block)
    .bind(chain.venue())
    .bind(now.timestamp())
    .bind(chain.event_network())
    .fetch_one(conn)
    .await
}

/// Whether the statuses may be trusted at `now` (the cursor is published).
pub async fn ready(pool: &PgPool, now: DateTime<Utc>) -> bool {
    ready_on(pool, RentalsChain::Mainnet, now).await
}

pub(super) async fn ready_on(pool: &PgPool, chain: RentalsChain, now: DateTime<Utc>) -> bool {
    chain_walk::cursor(pool, chain.indexer(), ChainNet::Ethereum)
        .await
        .ok()
        .flatten()
        .and_then(|c| chain_walk::fresh_fold_on(&c, chain.id(), now))
        .is_some()
}

/// The index's state for the status route and the tests.
pub async fn status(pool: &PgPool) -> Value {
    async fn cursor_status(
        pool: &PgPool,
        chain: RentalsChain,
        now: DateTime<Utc>,
    ) -> Option<Value> {
        let c = chain_walk::cursor(pool, chain.indexer(), ChainNet::Ethereum)
            .await
            .ok()
            .flatten()?;
        Some(json!({
            "lastBlock": c.last_block, "foldedBlock": c.folded_block, "fullHistory": c.full_history,
            "ready": chain_walk::fresh_fold_on(&c, chain.id(), now).is_some(), "reorgRewinds": c.reorg_rewinds,
            "divergedAt": c.diverged_at,
        }))
    }
    let now = Utc::now();
    let (ethereum, sepolia) = tokio::join!(
        cursor_status(pool, RentalsChain::Mainnet, now),
        cursor_status(pool, RentalsChain::Sepolia, now),
    );
    json!({
        "ethereum": ethereum,
        "sepolia": sepolia,
        "venue": RENTALS_MAINNET,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use alloy_primitives::{U256, keccak256};
    use alloy_sol_types::SolValue;

    #[test]
    fn graph_custody_requires_a_published_rent_covering_the_reported_transfer_time() {
        let mut rent = RentEvidence {
            cursor: None,
            published_through: Some(12),
            has_unpublished_rent: false,
            rent_block: Some(12),
            rent_time: Some(120),
            signer: Some("lessor".into()),
            observed_ends_at: Some(200),
        };
        assert_eq!(
            rent.coverage(None, Some(12), 130),
            RentCoverage::NoCoveringRent
        );
        assert_eq!(rent.coverage(None, Some(12), 120), RentCoverage::Covered);
        rent.published_through = Some(11);
        assert_eq!(rent.coverage(None, Some(12), 120), RentCoverage::Pending);
        rent.published_through = Some(12);
        rent.has_unpublished_rent = true;
        assert_eq!(rent.coverage(None, Some(12), 120), RentCoverage::Pending);
        rent.has_unpublished_rent = false;
        rent.rent_block = None;
        assert_eq!(
            rent.coverage(Some(12), Some(12), 120),
            RentCoverage::NoCoveringRent
        );
        rent.published_through = None;
        assert_eq!(
            rent.coverage(Some(12), Some(12), 120),
            RentCoverage::Pending
        );
    }

    /// A fold at the present time by the projection's owner, claimed as a
    /// process without leases claims it.
    async fn fold_as_owner(pool: &PgPool, venue: &str, since: Option<i64>) -> anyhow::Result<u64> {
        let owner = chain_walk::test_owner(
            pool,
            &RentalsIndex::mainnet(),
            &chain_walk::IndexSettings::default(),
        )
        .await;
        fold(
            pool,
            RentalsChain::Mainnet,
            venue,
            since,
            Utc::now(),
            &owner,
        )
        .await
    }

    #[test]
    fn the_topics_are_the_keccak_of_the_pinned_abis_events() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tests/fixtures/shop/rentals-graph@ddb426725/source/abis/Rentals.json"
        );
        let abi: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let signature = |name: &str| -> String {
            let e = abi
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["type"] == "event" && e["name"] == name)
                .unwrap();
            let args: Vec<&str> = e["inputs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["type"].as_str().unwrap())
                .collect();
            format!("{name}({})", args.join(","))
        };
        for (name, topic) in [
            ("AssetRented", TOPIC_ASSET_RENTED),
            ("AssetClaimed", TOPIC_ASSET_CLAIMED),
            ("AssetIndexUpdated", TOPIC_ASSET_INDEX_UPDATED),
            ("SignerIndexUpdated", TOPIC_SIGNER_INDEX_UPDATED),
            ("ContractIndexUpdated", TOPIC_CONTRACT_INDEX_UPDATED),
        ] {
            assert_eq!(
                format!("{:#x}", keccak256(signature(name))),
                topic,
                "{name}"
            );
        }
        let mainnet: Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../tests/fixtures/shop/rentals-graph@ddb426725/source/config/mainnet.json"
            ))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mainnet["address"], RENTALS_MAINNET);
        assert_eq!(mainnet["start_block"], RENTALS_MAINNET_START_BLOCK);
    }

    pub(crate) fn topic_word(v: U256) -> String {
        format!("0x{v:064x}")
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
            block_timestamp: Some(format!("0x{:x}", 1_700_000_000 + block)),
            block_hash: None,
            transaction_hash: Some(format!("0x{:064x}", block * 1000 + index)),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "fixture: one argument per Rented log field"
    )]
    pub(crate) fn rented_log(
        contract: &str,
        token: U256,
        lessor: &str,
        tenant: &str,
        days: u64,
        price: U256,
        signature: &[u8],
        block: u64,
        index: u64,
    ) -> RpcLog {
        let data = (
            lessor.parse::<Address>().unwrap(),
            tenant.parse::<Address>().unwrap(),
            tenant.parse::<Address>().unwrap(),
            U256::from(days),
            price,
            false,
            tenant.parse::<Address>().unwrap(),
            alloy_primitives::Bytes::copy_from_slice(signature),
        )
            .abi_encode_params();
        log(
            RENTALS_MAINNET,
            vec![
                TOPIC_ASSET_RENTED.into(),
                topic_addr(contract),
                topic_word(token),
            ],
            data,
            block,
            index,
        )
    }

    pub(crate) fn claimed_log(
        contract: &str,
        token: U256,
        sender: &str,
        block: u64,
        index: u64,
    ) -> RpcLog {
        let data = (sender.parse::<Address>().unwrap(),).abi_encode_params();
        log(
            RENTALS_MAINNET,
            vec![
                TOPIC_ASSET_CLAIMED.into(),
                topic_addr(contract),
                topic_word(token),
            ],
            data,
            block,
            index,
        )
    }

    pub(crate) fn asset_index_log(
        signer: &str,
        contract: &str,
        token: U256,
        new_index: u64,
        block: u64,
        index: u64,
    ) -> RpcLog {
        let data = (U256::from(new_index), signer.parse::<Address>().unwrap()).abi_encode_params();
        log(
            RENTALS_MAINNET,
            vec![
                TOPIC_ASSET_INDEX_UPDATED.into(),
                topic_addr(signer),
                topic_addr(contract),
                topic_word(token),
            ],
            data,
            block,
            index,
        )
    }

    pub(crate) fn signer_index_log(signer: &str, new_index: u64, block: u64, index: u64) -> RpcLog {
        let data = (U256::from(new_index), signer.parse::<Address>().unwrap()).abi_encode_params();
        log(
            RENTALS_MAINNET,
            vec![TOPIC_SIGNER_INDEX_UPDATED.into(), topic_addr(signer)],
            data,
            block,
            index,
        )
    }

    pub(crate) fn contract_index_log(new_index: u64, block: u64, index: u64) -> RpcLog {
        let data = (U256::from(new_index), Address::repeat_byte(0x01)).abi_encode_params();
        log(
            RENTALS_MAINNET,
            vec![TOPIC_CONTRACT_INDEX_UPDATED.into()],
            data,
            block,
            index,
        )
    }

    const LAND: &str = "0xf87e31492faf9a91b02ee0deaad50d51d56d5d4d";
    const LESSOR: &str = "0x00000000000000000000000000000000000000a1";
    const TENANT: &str = "0x00000000000000000000000000000000000000b2";

    #[test]
    fn every_event_decodes_and_an_unknown_topic_is_skipped() {
        let sig = [0xabu8; 65];
        let ev = decode_log(
            &rented_log(
                LAND,
                U256::from(42u8),
                LESSOR,
                TENANT,
                30,
                U256::from(5u8),
                &sig,
                10,
                1,
            ),
            77,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                ev.kind,
                ev.contract_address.as_deref(),
                ev.token_id.as_deref()
            ),
            (KIND_RENTED, Some(LAND), Some("42"))
        );
        assert_eq!(
            (
                ev.signer.as_deref(),
                ev.tenant.as_deref(),
                ev.rental_days,
                ev.price_per_day.as_deref()
            ),
            (Some(LESSOR), Some(TENANT), Some(30), Some("5"))
        );
        assert_eq!(
            ev.signature.as_deref(),
            Some(format!("0x{}", "ab".repeat(65)).as_str())
        );
        assert_eq!(
            (ev.is_extension, ev.block_time, ev.rentals_address.as_str()),
            (Some(false), 77, RENTALS_MAINNET)
        );
        let ev = decode_log(&claimed_log(LAND, U256::from(42u8), LESSOR, 11, 0), 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            (ev.kind, ev.sender.as_deref()),
            (KIND_CLAIMED, Some(LESSOR))
        );
        let ev = decode_log(
            &asset_index_log(LESSOR, LAND, U256::from(42u8), 3, 12, 0),
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (
                ev.kind,
                ev.signer.as_deref(),
                ev.new_index.as_deref(),
                ev.token_id.as_deref()
            ),
            (KIND_ASSET_INDEX, Some(LESSOR), Some("3"), Some("42"))
        );
        let ev = decode_log(&signer_index_log(LESSOR, 2, 13, 0), 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            (ev.kind, ev.new_index.as_deref(), ev.contract_address),
            (KIND_SIGNER_INDEX, Some("2"), None)
        );
        let ev = decode_log(&contract_index_log(1, 14, 0), 1)
            .unwrap()
            .unwrap();
        assert_eq!(
            (ev.kind, ev.new_index.as_deref()),
            (KIND_CONTRACT_INDEX, Some("1"))
        );
        assert!(
            decode_log(
                &log(
                    RENTALS_MAINNET,
                    vec![format!("0x{}", "00".repeat(32))],
                    vec![],
                    1,
                    0
                ),
                1
            )
            .unwrap()
            .is_none()
        );
        assert!(
            decode_log(
                &log(
                    RENTALS_MAINNET,
                    vec![TOPIC_ASSET_CLAIMED.into(), topic_addr(LAND)],
                    vec![],
                    1,
                    0
                ),
                1
            )
            .is_err(),
            "a truncated log is an error"
        );
    }

    #[test]
    fn the_verdict_order_is_rent_over_bump_then_claim() {
        assert_eq!(verdict(None, false, false), "open");
        assert_eq!(verdict(None, false, true), "cancelled");
        assert_eq!(
            verdict(Some(1), false, true),
            "executed",
            "the rent's own index bump does not cancel it"
        );
        assert_eq!(verdict(Some(1), true, true), "claimed");
        assert_eq!(
            verdict(None, true, false),
            "open",
            "a claim of an earlier rent says nothing about a new listing"
        );
    }

    pub(crate) async fn seed_listing(
        pool: &PgPool,
        contract: &str,
        token: &str,
        nonces: [&str; 3],
        signature: &str,
        lessor: &str,
        venue: &str,
    ) -> uuid::Uuid {
        sqlx::query("INSERT INTO signatures.rental_assets (contract_address, token_id, nft_id, network, chain_id, category, search_text, nft_created_at, nft_updated_at, fetched_at) VALUES ($1, $2::numeric, $3, 'ETHEREUM', 1, 'parcel', 'p', timezone('UTC', now()), timezone('UTC', now()), timezone('UTC', now())) ON CONFLICT DO NOTHING")
            .bind(contract)
            .bind(token)
            .bind(format!("{contract}-{token}"))
            .execute(pool)
            .await
            .unwrap();
        let id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO signatures.rentals (contract_address, token_id, network, chain_id, expiration, nonces, signature, rental_contract_address, status) \
             VALUES ($1, $2::numeric, 'ETHEREUM', 1, timezone('UTC', now()) + interval '30 days', $3, $4, $5, 'open') RETURNING id",
        )
        .bind(contract)
        .bind(token)
        .bind(nonces.iter().map(|n| n.to_string()).collect::<Vec<_>>())
        .bind(signature)
        .bind(venue)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO signatures.rental_listings (id, lessor) VALUES ($1, $2)")
            .bind(id)
            .bind(lessor)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO signatures.rental_periods (rental_id, min_days, max_days, price_per_day) VALUES ($1, 1, 30, 5)").bind(id).execute(pool).await.unwrap();
        id
    }

    pub(crate) async fn status_of(
        pool: &PgPool,
        id: uuid::Uuid,
    ) -> (String, Option<String>, Option<i32>, bool) {
        let r = sqlx::query("SELECT r.status::text AS status, l.tenant, r.rented_days, r.started_at IS NOT NULL AS started FROM signatures.rentals r JOIN signatures.rental_listings l ON l.id = r.id WHERE r.id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap();
        (
            r.get("status"),
            r.get("tenant"),
            r.get("rented_days"),
            r.get("started"),
        )
    }

    /// Four listings of one venue: rented by its own signature (executed,
    /// then claimed), killed by an asset bump, killed by a signer bump, and
    /// one untouched; an incremental fold only revisits what moved; the
    /// rebuild revisits closed rows too.
    #[tokio::test]
    async fn the_fold_moves_listings_through_executed_claimed_and_cancelled() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let sig = |n: u8| format!("0x{}", hex::encode([n; 65]));
        let lessor_a = format!("0x{}a1", &tag[..38]);
        let lessor_b = format!("0x{}b1", &tag[..38]);
        // A venue of its own: the rebuild below revisits every listing of
        // the venue, and sibling tests leave mainnet listings in this database.
        let venue = format!("0x{}", &tag[24..64]);
        let at_venue = |mut e: RentalEvent| {
            e.rentals_address = venue.clone();
            e
        };
        let rented = seed_listing(
            &pool,
            &land,
            "1",
            ["0", "0", "0"],
            &sig(1),
            &lessor_a,
            &venue,
        )
        .await;
        let bumped = seed_listing(
            &pool,
            &land,
            "2",
            ["0", "0", "0"],
            &sig(2),
            &lessor_a,
            &venue,
        )
        .await;
        let signer_bumped = seed_listing(
            &pool,
            &land,
            "3",
            ["0", "0", "0"],
            &sig(3),
            &lessor_b,
            &venue,
        )
        .await;
        let untouched = seed_listing(
            &pool,
            &land,
            "4",
            ["0", "0", "0"],
            &sig(4),
            &lessor_a,
            &venue,
        )
        .await;

        let mut conn = pool.acquire().await.unwrap();
        let rows: Vec<RentalEvent> = [
            rented_log(
                &land,
                U256::from(1u8),
                &lessor_a,
                TENANT,
                7,
                U256::from(5u8),
                &[1u8; 65],
                100,
                0,
            ),
            asset_index_log(&lessor_a, &land, U256::from(1u8), 1, 100, 1),
            asset_index_log(TENANT, &land, U256::from(1u8), 1, 100, 2),
            asset_index_log(&lessor_a, &land, U256::from(2u8), 1, 101, 0),
            signer_index_log(&lessor_b, 1, 102, 0),
        ]
        .iter()
        .map(|l| at_venue(decode_log(l, 1_700_000_000).unwrap().unwrap()))
        .collect();
        insert_events(&mut conn, RentalsChain::Mainnet, &rows)
            .await
            .unwrap();
        drop(conn);
        let owner = chain_walk::test_owner(
            &pool,
            &RentalsIndex::mainnet(),
            &chain_walk::IndexSettings::default(),
        )
        .await;

        assert_eq!(
            fold(
                &pool,
                RentalsChain::Mainnet,
                &venue,
                Some(99),
                Utc::now(),
                &owner
            )
            .await
            .unwrap(),
            3
        );
        assert_eq!(
            status_of(&pool, rented).await,
            ("executed".into(), Some(TENANT.into()), Some(7), true)
        );
        assert_eq!(status_of(&pool, bumped).await.0, "cancelled");
        assert_eq!(status_of(&pool, signer_bumped).await.0, "cancelled");
        assert_eq!(status_of(&pool, untouched).await.0, "open");

        let mut conn = pool.acquire().await.unwrap();
        let claim = at_venue(
            decode_log(
                &claimed_log(&land, U256::from(1u8), &lessor_a, 110, 0),
                1_700_000_010,
            )
            .unwrap()
            .unwrap(),
        );
        insert_events(&mut conn, RentalsChain::Mainnet, &[claim])
            .await
            .unwrap();
        drop(conn);
        assert_eq!(
            fold(
                &pool,
                RentalsChain::Mainnet,
                &venue,
                Some(102),
                Utc::now(),
                &owner
            )
            .await
            .unwrap(),
            1,
            "only the claimed one moves"
        );
        assert_eq!(status_of(&pool, rented).await.0, "claimed");
        assert_eq!(
            fold(
                &pool,
                RentalsChain::Mainnet,
                &venue,
                Some(110),
                Utc::now(),
                &owner
            )
            .await
            .unwrap(),
            0,
            "nothing new past the fold's block"
        );

        // A reorg rewind: the rent and the claim vanish; the rebuild reopens
        // the listing (the venue's other listings' verdicts still hold).
        sqlx::query("DELETE FROM shop.rental_event WHERE network = 'ethereum' AND contract_address = $1 AND token_id = 1").bind(&land).execute(&pool).await.unwrap();
        assert_eq!(
            fold(
                &pool,
                RentalsChain::Mainnet,
                &venue,
                None,
                Utc::now(),
                &owner
            )
            .await
            .unwrap(),
            1
        );
        assert_eq!(status_of(&pool, rented).await.0, "open");
        assert_eq!(status_of(&pool, bumped).await.0, "cancelled");

        sqlx::query("DELETE FROM shop.rental_event WHERE network = 'ethereum' AND (contract_address = $1 OR signer IN ($2, $3))").bind(&land).bind(&lessor_a).bind(&lessor_b).execute(&pool).await.unwrap();
        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// A rebuild that would reopen a nonce cancellation while the lessor has
    /// posted another open listing of the asset (the one-open-per-asset
    /// index) keeps the old one cancelled and completes the fold: the other
    /// listings of the venue still take their verdicts. Of two reopenings of
    /// one asset, only the newest listing opens.
    #[tokio::test]
    async fn a_rebuild_never_reopens_a_second_open_listing_of_an_asset() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        let seed = |token: &'static str, n: u8| {
            let (pool, land, lessor, venue, sig) = (
                pool.clone(),
                land.clone(),
                lessor.clone(),
                venue.clone(),
                sig(n),
            );
            async move {
                seed_listing(&pool, &land, token, ["0", "0", "0"], &sig, &lessor, &venue).await
            }
        };
        let at_venue = |l: RpcLog| {
            let mut e = decode_log(&l, 1_700_000_000).unwrap().unwrap();
            e.rentals_address = venue.clone();
            e
        };
        let state = |id: uuid::Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>)>(
                    "SELECT status::text, cancel_reason FROM signatures.rentals WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let nonce = || ("cancelled".to_string(), Some(CANCEL_NONCE.to_string()));

        // Token 1: the bump cancels the old listing, then a new one opens.
        // Token 2: two listings cancelled by two bumps (the second posted
        // between them), so a rebuild without the bumps would reopen both.
        // Token 3: a listing an unrelated rent executes in the same fold.
        let old = seed("1", 1).await;
        let first = seed("2", 2).await;
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[
                at_venue(asset_index_log(
                    &lessor,
                    &land,
                    U256::from(1u8),
                    1,
                    9_200,
                    0,
                )),
                at_venue(asset_index_log(
                    &lessor,
                    &land,
                    U256::from(2u8),
                    1,
                    9_200,
                    1,
                )),
            ],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(fold_as_owner(&pool, &venue, Some(9_199)).await.unwrap(), 2);
        let new = seed("1", 3).await;
        let second = seed("2", 4).await;
        let rented = seed("3", 5).await;
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[at_venue(asset_index_log(
                &lessor,
                &land,
                U256::from(2u8),
                2,
                9_201,
                0,
            ))],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(fold_as_owner(&pool, &venue, Some(9_200)).await.unwrap(), 1);
        assert_eq!(state(second).await, nonce());

        // The reorg removes every bump and lands a rent of token 3.
        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[at_venue(rented_log(
                &land,
                U256::from(3u8),
                &lessor,
                TENANT,
                7,
                U256::from(5u8),
                &hex::decode(&sig(5)[2..]).unwrap(),
                9_202,
                0,
            ))],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(
            fold_as_owner(&pool, &venue, None).await.unwrap(),
            2,
            "the rent and one reopening"
        );
        assert_eq!(
            state(old).await,
            nonce(),
            "token 1 already has an open listing"
        );
        assert_eq!(state(new).await, ("open".into(), None));
        assert_eq!(
            state(second).await,
            ("open".into(), None),
            "the newest reopens"
        );
        assert_eq!(state(first).await, nonce());
        assert_eq!(state(rented).await, ("executed".into(), None));

        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// A rebuild that no longer sees the nonce move leaves an expired nonce
    /// cancellation as it is, and reopens the asset's newest unexpired one.
    #[tokio::test]
    async fn a_rebuild_never_reopens_an_expired_nonce_cancellation() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        // `alone` is its asset's only listing; `older` and `newer` share one.
        let mut ids = Vec::new();
        for (n, token) in [(1u8, "1"), (2, "2"), (3, "2")] {
            let id = seed_listing(
                &pool,
                &land,
                token,
                ["0", "0", "0"],
                &sig(n),
                &lessor,
                &venue,
            )
            .await;
            sqlx::query(
                "UPDATE signatures.rentals SET status = 'cancelled', cancel_reason = 'nonce' WHERE id = $1",
            )
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
            ids.push(id);
        }
        let [alone, older, newer] = ids[..] else {
            unreachable!()
        };
        sqlx::query(
            "UPDATE signatures.rentals SET expiration = timezone('UTC', now()) - interval '1 minute' WHERE id = ANY($1)",
        )
        .bind([alone, newer])
        .execute(&pool)
        .await
        .unwrap();
        let state_of = |id: uuid::Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>)>(
                    "SELECT status::text, cancel_reason FROM signatures.rentals WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        // No event of the venue remains: every verdict is `open`.
        assert_eq!(fold_as_owner(&pool, &venue, None).await.unwrap(), 1);
        let nonce = ("cancelled".to_string(), Some(CANCEL_NONCE.to_string()));
        assert_eq!(state_of(alone).await, nonce);
        assert_eq!(state_of(newer).await, nonce);
        assert_eq!(state_of(older).await, ("open".into(), None));

        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// An incremental fold executes a cancelled listing whose rent is in its
    /// block range, and leaves the cancelled listings with no rent or with a
    /// rent before the range as they are.
    #[tokio::test]
    async fn an_incremental_fold_revisits_only_the_cancellations_rented_in_its_range() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        let stamp = chrono::DateTime::from_timestamp(1_700_000_000, 0)
            .unwrap()
            .naive_utc();
        let mut ids = Vec::new();
        for (n, reason) in [(1u8, Some("expired")), (2, Some("transferred")), (3, None)] {
            let id = seed_listing(
                &pool,
                &land,
                &n.to_string(),
                ["0", "0", "0"],
                &sig(n),
                &lessor,
                &venue,
            )
            .await;
            sqlx::query(
                "UPDATE signatures.rentals SET status = 'cancelled', cancel_reason = $2, updated_at = $3 WHERE id = $1",
            )
            .bind(id)
            .bind(reason)
            .bind(stamp)
            .execute(&pool)
            .await
            .unwrap();
            ids.push(id);
        }
        let [rented_in_range, never_rented, rented_before] = ids[..] else {
            unreachable!()
        };
        let rent = |n: u8, block: u64| {
            let log = rented_log(
                &land,
                U256::from(n),
                &lessor,
                TENANT,
                7,
                U256::from(5u8),
                &hex::decode(&sig(n)[2..]).unwrap(),
                block,
                0,
            );
            let mut e = decode_log(&log, 1_700_000_000).unwrap().unwrap();
            e.rentals_address = venue.clone();
            e
        };
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[rent(3, 9_300), rent(1, 9_320)],
        )
        .await
        .unwrap();
        drop(conn);
        let state_of = |id: uuid::Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>, NaiveDateTime)>(
                    "SELECT status::text, cancel_reason, updated_at FROM signatures.rentals WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

        assert_eq!(fold_as_owner(&pool, &venue, Some(9_310)).await.unwrap(), 1);
        let (status, reason, updated_at) = state_of(rented_in_range).await;
        assert_eq!((status.as_str(), reason), ("executed", None));
        assert!(updated_at > stamp);
        assert_eq!(
            state_of(never_rented).await,
            ("cancelled".into(), Some("transferred".into()), stamp)
        );
        assert_eq!(
            state_of(rented_before).await,
            ("cancelled".into(), None, stamp)
        );

        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// Two `rented` rows of one signature in a fold's range give its
    /// cancelled listing one verdict, not one per row.
    #[tokio::test]
    async fn an_incremental_fold_gives_a_twice_rented_signature_one_verdict() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let sig = format!("0x{tag}{tag}01");
        let id = seed_listing(&pool, &land, "1", ["0", "0", "0"], &sig, &lessor, &venue).await;
        sqlx::query("UPDATE signatures.rentals SET status = 'cancelled', cancel_reason = 'expired' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        let rent = |block: u64| {
            let log = rented_log(
                &land,
                U256::from(1u8),
                &lessor,
                TENANT,
                7,
                U256::from(5u8),
                &hex::decode(&sig[2..]).unwrap(),
                block,
                0,
            );
            let mut e = decode_log(&log, 1_700_000_000).unwrap().unwrap();
            e.rentals_address = venue.clone();
            e
        };
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[rent(9_320), rent(9_330)],
        )
        .await
        .unwrap();
        let verdicts = changed_verdicts(&mut conn, RentalsChain::Mainnet, &venue, 9_310, None)
            .await
            .unwrap();
        drop(conn);
        assert_eq!(
            verdicts
                .iter()
                .map(|v| (v.id, v.status))
                .collect::<Vec<_>>(),
            vec![(id, "executed")]
        );

        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    #[test]
    fn the_fold_reopens_only_a_nonce_cancellation() {
        assert!(fold_may_write("cancelled", Some(CANCEL_NONCE), "open"));
        for reason in [
            None,
            Some("transferred"),
            Some("dissolved"),
            Some("expired"),
        ] {
            assert!(!fold_may_write("cancelled", reason, "open"), "{reason:?}");
            assert!(
                fold_may_write("cancelled", reason, "executed"),
                "a rent wins: {reason:?}"
            );
        }
        assert!(!fold_may_write("open", None, "open"));
        assert!(fold_may_write("executed", None, "open"));
    }

    /// A rebuild reopens a listing whose nonce bump a reorg removed, and
    /// keeps the ones cancelled for a transfer, a dissolved estate, expiry
    /// or an unknown reason; a rent of one of them still executes it.
    #[tokio::test]
    async fn a_rebuild_keeps_the_cancellations_that_are_not_a_nonce_move() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        // Signatures of this test alone: the column is unique across the shared database.
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        let mut ids = Vec::new();
        for n in 1..=5u8 {
            ids.push(
                seed_listing(
                    &pool,
                    &land,
                    &n.to_string(),
                    ["0", "0", "0"],
                    &sig(n),
                    &lessor,
                    &venue,
                )
                .await,
            );
        }
        let [bumped, transferred, dissolved, expired, unknown] = ids[..] else {
            unreachable!()
        };
        let at_venue = |l: RpcLog| {
            let mut e = decode_log(&l, 1_700_000_000).unwrap().unwrap();
            e.rentals_address = venue.clone();
            e
        };
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[at_venue(asset_index_log(
                &lessor,
                &land,
                U256::from(1u8),
                1,
                // Blocks apart from the sibling test's: the log's key is
                // the chain position, shared across venues.
                9_100,
                0,
            ))],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(fold_as_owner(&pool, &venue, Some(9_099)).await.unwrap(), 1);
        let reason_of = |id: uuid::Uuid| {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (String, Option<String>)>(
                    "SELECT status::text, cancel_reason FROM signatures.rentals WHERE id = $1",
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        assert_eq!(
            reason_of(bumped).await,
            ("cancelled".into(), Some(CANCEL_NONCE.into()))
        );
        for (id, reason) in [
            (transferred, Some("transferred")),
            (dissolved, Some("dissolved")),
            (expired, Some("expired")),
            (unknown, None),
        ] {
            sqlx::query(
                "UPDATE signatures.rentals SET status = 'cancelled', cancel_reason = $2 WHERE id = $1",
            )
            .bind(id)
            .bind(reason)
            .execute(&pool)
            .await
            .unwrap();
        }

        // The reorg removes the bump; the rebuild reopens only that one.
        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(fold_as_owner(&pool, &venue, None).await.unwrap(), 1);
        assert_eq!(reason_of(bumped).await, ("open".into(), None));
        for (id, reason) in [
            (transferred, Some("transferred")),
            (dissolved, Some("dissolved")),
            (expired, Some("expired")),
            (unknown, None),
        ] {
            assert_eq!(
                reason_of(id).await,
                ("cancelled".into(), reason.map(String::from))
            );
        }

        // A rent of a transfer-cancelled listing is the chain's truth, on an
        // incremental fold too.
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[at_venue(rented_log(
                &land,
                U256::from(2u8),
                &lessor,
                TENANT,
                7,
                U256::from(5u8),
                &hex::decode(&sig(2)[2..]).unwrap(),
                9_120,
                0,
            ))],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(fold_as_owner(&pool, &venue, Some(9_110)).await.unwrap(), 1);
        assert_eq!(reason_of(transferred).await, ("executed".into(), None));

        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM signatures.rental_assets WHERE contract_address = $1")
            .bind(&land)
            .execute(&pool)
            .await
            .unwrap();
    }

    /// An idle Sepolia fold leaves the current generation unlocked. A new
    /// owner records its generation and fences the previous owner.
    #[tokio::test]
    async fn sepolia_records_progress_once_per_owner_and_still_fences_idle_folds() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let index = RentalsIndex::sepolia(true);
        let settings = chain_walk::IndexSettings::default();
        let chain = RentalsChain::Sepolia;
        let first = chain_walk::test_owner(&pool, &index, &settings).await;
        let run = |owner| fold(&pool, chain, &index.venue, Some(0), Utc::now(), owner);
        assert_eq!(run(&first).await.unwrap(), 0);

        let mut lock = pool.begin().await.unwrap();
        let recorded: i64 = sqlx::query_scalar(
            "SELECT position FROM shop.worker_progress
             WHERE worker='rental_listing_generation' AND scope=$1 FOR UPDATE",
        )
        .bind(chain.id())
        .fetch_one(&mut *lock)
        .await
        .unwrap();
        assert_eq!(recorded, first.generation);
        let idle = tokio::time::timeout(std::time::Duration::from_secs(5), run(&first)).await;
        lock.rollback().await.unwrap();
        assert!(
            matches!(idle, Ok(Ok(0))),
            "idle pass waited on progress: {idle:?}"
        );

        let next = chain_walk::test_owner(&pool, &index, &settings).await;
        assert!(run(&first).await.is_err());
        assert_eq!(run(&next).await.unwrap(), 0);
        let updated: i64 = sqlx::query_scalar(
            "SELECT position FROM shop.worker_progress
             WHERE worker='rental_listing_generation' AND scope=$1",
        )
        .bind(chain.id())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(updated, next.generation);
    }

    /// An incremental fold with no event of its venue past `since` does not
    /// read the listings: it completes while another transaction holds
    /// `signatures.rental_listings` in ACCESS EXCLUSIVE mode, which the
    /// verdict query would wait on even when it touches no row. An event of
    /// another venue past `since` does not wake it. A new event of the venue
    /// still takes its verdict, and a rebuild (`since` < 0) still revisits
    /// every listing with no new event.
    #[tokio::test]
    async fn an_idle_fold_reads_no_listing_and_a_rebuild_still_does() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let other_venue = format!("0x{}", &tag[..40]);
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        let listing =
            seed_listing(&pool, &land, "1", ["0", "0", "0"], &sig(1), &lessor, &venue).await;
        let at = |l: RpcLog, venue: &str| {
            let mut e = decode_log(&l, 1_700_000_000).unwrap().unwrap();
            e.rentals_address = venue.to_string();
            e
        };
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[
                at(
                    asset_index_log(&lessor, &land, U256::from(1u8), 1, 9_300, 0),
                    &venue,
                ),
                at(contract_index_log(1, 9_400, 0), &other_venue),
            ],
        )
        .await
        .unwrap();
        drop(conn);
        let owner = chain_walk::test_owner(
            &pool,
            &RentalsIndex::mainnet(),
            &chain_walk::IndexSettings::default(),
        )
        .await;
        let fold_since = |since: Option<i64>| {
            fold(
                &pool,
                RentalsChain::Mainnet,
                &venue,
                since,
                Utc::now(),
                &owner,
            )
        };
        assert_eq!(fold_since(Some(9_299)).await.unwrap(), 1);
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");

        let mut locker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE signatures.rental_listings IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *locker)
            .await
            .unwrap();
        let idle =
            tokio::time::timeout(std::time::Duration::from_secs(10), fold_since(Some(9_300))).await;
        locker.rollback().await.unwrap();
        assert!(
            matches!(idle, Ok(Ok(0))),
            "an idle fold read the listings (it waited on their lock): {idle:?}"
        );
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");

        // A reorg removes the bump: an incremental fold past it sees nothing
        // new, the rebuild reopens the listing from the remaining log.
        sqlx::query(
            "DELETE FROM shop.rental_event WHERE network = 'ethereum' AND rentals_address = $1",
        )
        .bind(&venue)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(fold_since(Some(9_300)).await.unwrap(), 0);
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");
        assert_eq!(fold_since(None).await.unwrap(), 1);
        assert_eq!(status_of(&pool, listing).await.0, "open");

        // A new event of the venue past `since` still takes its verdict.
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            RentalsChain::Mainnet,
            &[at(
                asset_index_log(&lessor, &land, U256::from(1u8), 2, 9_500, 0),
                &venue,
            )],
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(fold_since(Some(9_400)).await.unwrap(), 1);
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");
    }

    /// The fold and the one-listing fold run in a transaction that plans
    /// every statement for its own values (`plan_cache_mode` forced custom),
    /// so a pooled connection that kept their prepared statements past the
    /// fifth execution never runs them generically. A trigger refuses each
    /// listing write of a transaction without that setting.
    #[tokio::test]
    async fn the_folds_plan_each_statement_for_its_own_values() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let tag = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let land = format!("0x{}{}", &tag[..24], "0000000000000000");
        let lessor = format!("0x{}a1", &tag[..38]);
        let venue = format!("0x{}", &tag[24..64]);
        let sig = |n: u8| format!("0x{tag}{tag}{n:02x}");
        let listing =
            seed_listing(&pool, &land, "1", ["0", "0", "0"], &sig(1), &lessor, &venue).await;
        let mut conn = pool.acquire().await.unwrap();
        let mut bump = decode_log(
            &asset_index_log(&lessor, &land, U256::from(1u8), 1, 9_300, 0),
            1_700_000_000,
        )
        .unwrap()
        .unwrap();
        bump.rentals_address = venue.clone();
        insert_events(&mut conn, RentalsChain::Mainnet, &[bump])
            .await
            .unwrap();
        drop(conn);
        sqlx::raw_sql(
            "CREATE FUNCTION public.rentals_custom_plans() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN
                 IF current_setting('plan_cache_mode') <> 'force_custom_plan' THEN
                     RAISE EXCEPTION 'listing written with plan_cache_mode = %',
                         current_setting('plan_cache_mode');
                 END IF;
                 RETURN NEW;
             END $$;
             CREATE TRIGGER rentals_custom_plans BEFORE UPDATE ON signatures.rentals
                 FOR EACH ROW EXECUTE FUNCTION public.rentals_custom_plans();",
        )
        .execute(&pool)
        .await
        .unwrap();

        // The index's fold.
        let folded = fold_as_owner(&pool, &venue, Some(9_299)).await;
        assert!(matches!(folded, Ok(1)), "the fold: {folded:?}");
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");

        // The refresh route's fold of one listing, at a fresh publication,
        // after the listing is reopened outside both.
        sqlx::raw_sql(
            "ALTER TABLE signatures.rentals DISABLE TRIGGER rentals_custom_plans;
             UPDATE signatures.rentals SET status = 'open', cancel_reason = NULL;
             ALTER TABLE signatures.rentals ENABLE TRIGGER rentals_custom_plans;",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, folded_block, folded_at, full_history, chain_id) \
             VALUES ($1, 'ethereum', 0, 10000, 10000, timezone('UTC', now()), true, 1) \
             ON CONFLICT (indexer, network) DO UPDATE SET last_block = 10000, folded_block = 10000, \
                 folded_at = timezone('UTC', now()), full_history = true, chain_id = 1, quarantined_at = NULL",
        )
        .bind(RentalsChain::Mainnet.indexer())
        .execute(&pool)
        .await
        .unwrap();
        let refreshed =
            fold_listing(&pool, RentalsChain::Mainnet, &venue, listing, Utc::now()).await;
        assert!(
            matches!(refreshed, Ok(Some(1))),
            "the one-listing fold: {refreshed:?}"
        );
        assert_eq!(status_of(&pool, listing).await.0, "cancelled");
    }
}
